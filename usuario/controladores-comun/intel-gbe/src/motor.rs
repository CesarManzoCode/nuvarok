//! El controlador entero sobre una `Variante`: arranque, anillos, envío,
//! recepción, filtros, VLAN, tramas grandes, contadores, cuelgue de envío,
//! despertar por red, dormir y retirada.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, Reanudacion,
    SumaEnvio,
};
use controlador::modulo::Diario;
use controlador::pci::capacidades::{Capacidades as CapacidadesPci, id};
use controlador::pci::dma::Dma;
use controlador::pci::Vectores;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};

use crate::anillos::{ColaRx, ColaTx, DESCRIPTORES, Encargo, Formato, Recogido, Trocear};
use crate::regs::{self as r, Regs};
use crate::tramas;

/// Cómo reparte sus causas entre vectores MSI-X.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msix {
    Ninguno,
    /// 82574: `IVAR` propio y causas en `IMS`.
    E82574,
    E82575,
    E82576,
    /// 82580, I350, I354, I210 e I225/I226.
    Moderno,
}

/// Lo que distingue a un chip para el motor.
#[derive(Clone, Debug)]
pub struct Rasgos {
    pub nombre: &'static str,
    /// Se puede pedir que deje de usar el bus antes de reiniciarlo.
    pub pcie: bool,
    pub rx: Formato,
    pub tx_avanzado: bool,
    /// Pares de colas que el chip sabe usar (como mucho 4 aquí).
    pub colas: u16,
    pub msix: Msix,
    pub mtu_maximo: u16,
    /// Entradas de `RAL`/`RAH` y registros de `MTA`.
    pub rar: usize,
    pub mta: usize,
    pub velocidades: u32,
    pub tso: bool,
    pub suma: bool,
    pub vlan: bool,
    pub despierta: bool,
    pub tipg: Option<u32>,
    /// El valor de `MRQC` para RSS y el bit de `RETA` donde va la cola.
    pub mrqc: u32,
    pub reta_bit: u32,
    /// Las colas están en 0xC000/0xE000 desde la primera (I225/I226). En los
    /// demás las cuatro primeras van en 0x2800/0x3800.
    pub colas_c000: bool,
    /// Bits de `Link Control` de PCIe que se apagan por errata (1 L0s, 2 L1).
    pub sin_aspm: u16,
    /// I219: hay que vaciar los anillos antes de reiniciar o se cuelga.
    pub vaciar_anillos: bool,
    pub trocear: Trocear,
}

/// Lo que cada módulo escribe: el PHY, el enlace y la NVM de su chip.
pub trait Variante: Send + 'static {
    fn rasgos(&self) -> &Rasgos;

    /// El chip está recién reiniciado: deja el PHY o el SerDes pidiendo enlace.
    fn preparar(&mut self, aparato: &Aparato, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo>;

    fn reiniciar(&mut self, aparato: &Aparato, regs: &Regs, diario: &mut Diario) -> Result<(), Fallo> {
        let _ = aparato;
        reiniciar_mac(regs, self.rasgos().pcie, diario)
    }

    fn enlace(&mut self, regs: &Regs) -> EstadoEnlace {
        estado_de_status(regs.leer(r::STATUS))
    }

    /// El enlace cambió: lo que el MAC tenga que ajustar.
    fn cambio(&mut self, _regs: &Regs, _enlace: EstadoEnlace, _diario: &mut Diario) {}

    /// Qué pausas se acordaron: atender las que llegan y mandar las propias.
    fn pausas(&mut self, _regs: &Regs) -> (bool, bool) {
        (false, false)
    }

    /// Umbrales alto y bajo del búfer de recepción y duración de la pausa,
    /// para una trama de `marco` bytes. El de fábrica sale de `PBA`.
    fn umbrales(&mut self, regs: &Regs, marco: u32) -> (u32, u32, u16) {
        let bufer = (regs.leer(r::PBA) & 0xffff) * 1024;
        let alto = (bufer / 10 * 9).min(bufer.saturating_sub(marco)) & !7;
        (alto, alto.saturating_sub(8), 0x0680)
    }

    /// Lo que el chip pide ajustar al cambiar el tamaño de trama.
    fn marco(&mut self, _regs: &Regs, _mtu: u16) -> Result<(), Fallo> {
        Ok(())
    }

    fn negociar(&mut self, regs: &Regs, como: Negociar) -> Result<(), Fallo>;

    /// La MAC leída de la NVM, si el chip no la dejó en `RAL0`.
    fn mac_nvm(&mut self, aparato: &Aparato, regs: &Regs) -> Result<[u8; 6], Fallo>;

    /// Antes de dormir, con lo que se pidió para despertar (el MAC ya armado).
    fn dormir(&mut self, _regs: &Regs, _despertar: Despertar) -> Result<(), Fallo> {
        Ok(())
    }

    /// Lo propio del chip, en líneas.
    fn describir(&self, regs: &Regs) -> String;
}

/// El enlace como lo dice `STATUS`.
pub fn estado_de_status(s: u32) -> EstadoEnlace {
    if s == u32::MAX || s & r::STATUS_LU == 0 {
        return EstadoEnlace::default();
    }
    let velocidad = match (s & r::STATUS_VELOCIDAD) >> 6 {
        0 => 10,
        1 => 100,
        _ => 1000,
    };
    EstadoEnlace { arriba: true, velocidad, duplex: if s & r::STATUS_FD != 0 { 2 } else { 1 } }
}

/// Reinicio del MAC, común a la familia.
pub fn reiniciar_mac(regs: &Regs, pcie: bool, diario: &mut Diario) -> Result<(), Fallo> {
    regs.escribir(r::IMC, u32::MAX);
    regs.escribir(r::RCTL, 0);
    regs.escribir(r::TCTL, r::TCTL_PSP);
    regs.asentar();
    espera::pausa_ms(10);
    if pcie {
        regs.cambiar(r::CTRL, 0, r::CTRL_GIO_MAESTRO_APAGAR);
        if let Err(f) = regs.esperar("que el chip deje de usar el bus", 100_000, r::STATUS, r::STATUS_GIO_MAESTRO, 0) {
            diario.anotar(format!("se reinicia igual: {}", f));
        }
    }
    regs.cambiar(r::CTRL, 0, r::CTRL_RST);
    espera::pausa_ms(10);
    regs.esperar("que el chip termine de reiniciarse (CTRL.RST)", 200_000, r::CTRL, r::CTRL_RST, 0)?;
    if pcie && let Err(f) = regs.esperar("que el chip lea su NVM (EECD.AUTO_RD)", 200_000, r::EECD, r::EECD_AUTO_RD, r::EECD_AUTO_RD) {
        diario.anotar(format!("tras el reinicio: {}", f));
    }
    espera::pausa_ms(10);
    regs.escribir(r::IMC, u32::MAX);
    let _ = regs.leer(r::ICR);
    Ok(())
}

/// I219: si el chip dice que tiene descriptores a medias, se le hace consumir
/// uno de envío y se le vacía la recepción; sin esto el reinicio lo cuelga.
/// `prestado`: el anillo programado no es `cola` y hay que ponerla.
fn vaciar_i219(aparato: &Aparato, regs: &Regs, cola: &mut ColaTx, prestado: bool) {
    const FEXTNVM11_SIN_MULR: u32 = 1 << 13;
    // Palabra 0xE4 de la configuración PCI, bit 8: hace falta vaciar.
    let hace_falta = || CapacidadesPci::de(aparato).leer16(0xe4).is_ok_and(|v| v != u16::MAX && v & 0x100 != 0);
    regs.cambiar(r::FEXTNVM11, 0, FEXTNVM11_SIN_MULR);
    if regs.leer(0x3808) == 0 || !hace_falta() {
        return;
    }
    if prestado {
        regs.cambiar(r::TCTL, r::TCTL_EN, 0);
        let bus = cola.bus();
        regs.escribir(0x3800, bus as u32);
        regs.escribir(0x3804, (bus >> 32) as u32);
        regs.escribir(0x3808, ColaRx::bytes_anillo());
        regs.escribir(0x3810, 0);
        regs.escribir(0x3818, 0);
    }
    regs.cambiar(r::TCTL, 0, r::TCTL_EN);
    let punta = cola.falso(regs.leer(0x3818));
    regs.escribir(0x3818, punta);
    regs.asentar();
    espera::pausa_us(250);
    if !hace_falta() {
        return;
    }
    regs.cambiar(r::RCTL, r::RCTL_EN, 0);
    regs.asentar();
    espera::pausa_us(150);
    // PTHRESH 0x1F, HTHRESH 1 y granularidad en descriptores.
    regs.cambiar(0x2828, 0x3fff, 0x1f | (1 << 8) | 0x0100_0000);
    regs.cambiar(r::RCTL, 0, r::RCTL_EN);
    regs.asentar();
    espera::pausa_us(150);
    regs.cambiar(r::RCTL, r::RCTL_EN, 0);
}

fn valida(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6]
}

/// El aviso que el motor se manda cuando le queda por recoger.
const AVISO_SIGUE: u32 = 200;
/// Tramas por atención.
const TOPE: usize = 256;
/// Sondeos de un segundo sin avanzar, con enlace, para dar el envío por colgado.
const COLGADO: u32 = 5;

/// Causas MSI-X del 82574 (dos colas de cada sentido y «lo demás»).
const CAUSAS_82574: u32 = 0x01f0_0000;

const CAUSAS: u32 = r::ICR_TXDW | r::ICR_LSC | r::ICR_RXSEQ | r::ICR_RXDMT0 | r::ICR_RXO | r::ICR_RXT0;

/// Los contadores que se borran al leerlos.
const ESTADISTICAS: [(usize, &str); 18] = [
    (0x4000, "errores de CRC"),
    (0x4004, "errores de alineación"),
    (0x400c, "errores de recepción"),
    (0x4040, "errores de largo"),
    (0x40a4, "tramas cortas"),
    (0x40ac, "tramas demasiado largas"),
    (0x4010, "perdidas por FIFO llena"),
    (0x40a0, "sin búfer de recepción"),
    (0x4018, "colisiones excesivas"),
    (0x4020, "colisiones tardías"),
    (0x4028, "colisiones"),
    (0x4048, "pausas recibidas"),
    (0x4078, "difusión recibida"),
    (0x407c, "multidifusión recibida"),
    (0x40f8, "envíos partidos por el chip"),
    (0x4074, "tramas buenas recibidas"),
    (0x4080, "tramas buenas enviadas"),
    (0x4008, "errores de símbolo"),
];

pub struct Motor<V: Variante> {
    regs: Regs,
    vectores: Vectores,
    rx: Vec<ColaRx>,
    tx: Vec<ColaTx>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    var: V,
    rasgos: Rasgos,
    mac: [u8; 6],
    mac_propia: Option<[u8; 6]>,
    filtro: Filtro,
    vlans: Option<Vec<u16>>,
    mtu: u16,
    como: Negociar,
    despertar: Despertar,
    enlace: EstadoEnlace,
    estadisticas: [u64; ESTADISTICAS.len()],
    bytes_rx: u64,
    bytes_tx: u64,
    cuenta: Recogido,
    tx_descartadas: u64,
    interrupciones: u64,
    reinicios: u64,
    quietos: u32,
    suspendido: bool,
    ausente: bool,
}

impl<V: Variante> Motor<V> {
    /// Toma el chip. `crear` mira el aparato y los registros y dice qué es.
    pub fn iniciar(
        contexto: Contexto,
        viejo: bool,
        crear: impl FnOnce(&Aparato, &Regs, &mut Diario) -> Result<V, Fallo>,
    ) -> Result<Box<dyn ControladorRed>, Fallo> {
        let Contexto { aparato, avisos, mut diario, .. } = contexto;
        let aparato = aparato.pci()?;
        CapacidadesPci::de(&aparato).despertar().con("poner el chip en D0")?;
        let regs = Regs::mapear(&aparato, viejo)?;
        let mut var = crear(&aparato, &regs, &mut diario)?;
        let rasgos = var.rasgos().clone();
        diario.anotar(format!("{}: STATUS {:#010x}, CTRL {:#010x}", rasgos.nombre, regs.leer(r::STATUS), regs.leer(r::CTRL)));
        if rasgos.vaciar_anillos {
            // Lo que haya dejado en marcha el firmware se vacía con un anillo propio.
            let dma = Dma::nuevo(&aparato, 64)?;
            let mut cola = ColaTx::nueva(&dma, 0)?;
            aparato.bus_maestro(true).con("encender el bus maestro")?;
            vaciar_i219(&aparato, &regs, &mut cola, true);
            aparato.bus_maestro(false).con("apagar el bus maestro")?;
        }
        var.reiniciar(&aparato, &regs, &mut diario)?;
        let mac = Self::leer_mac(&aparato, &regs, &mut var, &mut diario)?;

        let colas = rasgos.colas.clamp(1, 4);
        let mut vectores = None;
        if rasgos.msix != Msix::Ninguno {
            match Vectores::pedir_de(&aparato, &avisos, 0, u32::from(colas) + 1, 2, &[biblioteca::interfaz::ModoInterrupcion::MsiX]) {
                Ok(v) => vectores = Some(v),
                Err(f) => diario.anotar(format!("sin MSI-X, se prueba MSI o la línea: {}", f)),
            }
        }
        let vectores = match vectores {
            Some(v) => v,
            None => Vectores::pedir_de(
                &aparato,
                &avisos,
                0,
                1,
                1,
                &[biblioteca::interfaz::ModoInterrupcion::Msi, biblioteca::interfaz::ModoInterrupcion::Linea],
            )?,
        };
        // Con MSI-X, un vector por par de colas y uno para lo demás.
        let colas = if vectores.cantidad() > 1 { colas.min(vectores.cantidad() as u16 - 1) } else { colas };

        let dma = Dma::nuevo(&aparato, 64)?;
        let mut rx = Vec::new();
        let mut tx = Vec::new();
        for n in 0..colas {
            rx.push(ColaRx::nueva(&dma, rasgos.rx)?);
            // Solo el 82575 numera el contexto por cola.
            let indice = if rasgos.msix == Msix::E82575 { u32::from(n) } else { 0 };
            tx.push(ColaTx::nueva(&dma, indice)?);
        }
        diario.anotar(format!("{} pares de colas de {} descriptores; interrupción {} ({} vectores)", colas, DESCRIPTORES, vectores.nombre(), vectores.cantidad()));

        let mut m = Motor {
            regs,
            vectores,
            rx,
            tx,
            aparato,
            avisos,
            diario,
            var,
            rasgos,
            mac,
            mac_propia: None,
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlans: None,
            mtu: 1500,
            como: Negociar::Todo,
            despertar: Despertar::default(),
            enlace: EstadoEnlace::default(),
            estadisticas: [0; ESTADISTICAS.len()],
            bytes_rx: 0,
            bytes_tx: 0,
            cuenta: Recogido::default(),
            tx_descartadas: 0,
            interrupciones: 0,
            reinicios: 0,
            quietos: 0,
            suspendido: false,
            ausente: false,
        };
        m.aparato.bus_maestro(true).con("encender el bus maestro")?;
        m.programar()?;
        Ok(Box::new(m))
    }

    fn leer_mac(aparato: &Aparato, regs: &Regs, var: &mut V, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        let bajo = regs.leer(r::RAL0).to_le_bytes();
        let alto = regs.leer(r::RAH0);
        let a = alto.to_le_bytes();
        let mac = [bajo[0], bajo[1], bajo[2], bajo[3], a[0], a[1]];
        if alto & r::RAH_AV != 0 && valida(&mac) {
            return Ok(mac);
        }
        match var.mac_nvm(aparato, regs) {
            Ok(m) if valida(&m) => return Ok(m),
            Ok(m) => diario.avisar(format!("la NVM trae una MAC no válida: {:02x?}", m)),
            Err(f) => diario.avisar(format!("no se pudo leer la MAC de la NVM: {}", f)),
        }
        let mut m = [0u8; 6];
        biblioteca::llamada::azar_obtener(&mut m).map_err(|e| Fallo::sistema("pedir una MAC al azar", e))?;
        m[0] = m[0] & !1 | 2;
        diario.avisar(format!("el chip no trae MAC; se usa una local al azar {:02x?}", m));
        Ok(m)
    }

    fn msix(&self) -> bool {
        self.vectores.cantidad() > 1
    }

    fn base_rx(&self, n: usize) -> usize {
        if self.rasgos.colas_c000 { 0xc000 + 0x40 * n } else { 0x2800 + 0x100 * n }
    }

    fn base_tx(&self, n: usize) -> usize {
        if self.rasgos.colas_c000 { 0xe000 + 0x40 * n } else { 0x3800 + 0x100 * n }
    }

    /// Los bytes de la trama más larga en el cable.
    fn en_cable(&self) -> u32 {
        u32::from(self.mtu) + 14 + 4 + 4
    }

    /// Pone las pausas acordadas. Solo existen en dúplex completo.
    fn ajustar_flujo(&mut self) {
        let completo = self.enlace.arriba && self.enlace.duplex == 2;
        let (atender, mandar) = if completo { self.var.pausas(&self.regs) } else { (false, false) };
        let bits = (if atender { r::CTRL_RFCE } else { 0 }) | if mandar { r::CTRL_TFCE } else { 0 };
        self.regs.cambiar(r::CTRL, r::CTRL_RFCE | r::CTRL_TFCE, bits);
        let (alto, bajo) = if mandar {
            let marco = self.en_cable();
            let (alto, bajo, pausa) = self.var.umbrales(&self.regs, marco);
            self.regs.escribir(r::FCTTV, u32::from(pausa));
            (alto, bajo | r::FCRTL_XON)
        } else {
            (0, 0)
        };
        self.regs.escribir(r::FCRTL, bajo);
        self.regs.escribir(r::FCRTH, alto);
    }

    /// Apaga los estados de ahorro del enlace PCIe que el chip no aguanta.
    fn quitar_aspm(&mut self) {
        if self.rasgos.sin_aspm == 0 {
            return;
        }
        let c = CapacidadesPci::de(&self.aparato);
        let hecho = c.buscar(id::PCIE).and_then(|p| match p {
            Some(p) => c.leer16(p + 0x10).and_then(|v| c.escribir16(p + 0x10, v & !self.rasgos.sin_aspm)),
            None => Ok(()),
        });
        if let Err(f) = hecho {
            self.diario.avisar(format!("no se pudo apagar ASPM (errata del chip): {}", f));
        }
    }

    fn escribir_rar(&self, n: usize, mac: Option<[u8; 6]>) {
        let base = r::RAL0 + 8 * n;
        match mac {
            Some(m) => {
                self.regs.escribir(base, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
                self.regs.escribir(base + 4, u32::from(u16::from_le_bytes([m[4], m[5]])) | r::RAH_AV | self.fondo_rah());
            }
            None => {
                self.regs.escribir(base + 4, 0);
                self.regs.escribir(base, 0);
            }
        }
        self.regs.asentar();
    }

    /// 82575 en adelante: el bit 18 de `RAH` dice que la dirección es de la cola 0.
    fn fondo_rah(&self) -> u32 {
        if self.rasgos.tx_avanzado { 1 << 18 } else { 0 }
    }

    /// Escribe todo lo que un reinicio borra y echa a andar.
    fn programar(&mut self) -> Result<(), Fallo> {
        let ra = self.rasgos.clone();
        self.quitar_aspm();
        self.regs.cambiar(r::CTRL_EXT, 0, r::CTRL_EXT_DRV_LOAD);
        self.escribir_rar(0, Some(self.mac_propia.unwrap_or(self.mac)));
        for n in 0..128 {
            self.regs.escribir(r::VFTA + 4 * n, 0);
        }
        self.regs.escribir(r::FCAL, 0x00c2_8001);
        self.regs.escribir(r::FCAH, 0x0000_0100);
        self.regs.escribir(r::FCT, 0x8808);
        if let Some(t) = ra.tipg {
            self.regs.escribir(r::TIPG, t);
        }

        for n in 0..self.tx.len() {
            self.tx[n].vaciar();
            let base = self.base_tx(n);
            let bus = self.tx[n].bus();
            self.regs.escribir(base, bus as u32);
            self.regs.escribir(base + 4, (bus >> 32) as u32);
            self.regs.escribir(base + 8, ColaRx::bytes_anillo());
            self.regs.escribir(base + 0x10, 0);
            self.regs.escribir(base + 0x18, 0);
            if ra.tx_avanzado {
                self.regs.cambiar(base + 0x28, 0, 1 << 25);
                self.regs.esperar("que arranque la cola de envío (TXDCTL.ENABLE)", 100_000, base + 0x28, 1 << 25, 1 << 25)?;
            } else if ra.pcie {
                // El bit 22 tiene que estar puesto en los PCIe.
                self.regs.cambiar(base + 0x28, 0, 1 << 22);
            }
        }
        self.regs.escribir(r::TCTL, r::TCTL_EN | r::TCTL_PSP | r::TCTL_CT | r::TCTL_COLD | r::TCTL_RTLC);

        let mut csum = if ra.suma { r::RXCSUM_IPOFL | r::RXCSUM_TUOFL } else { 0 };
        if self.rx.len() > 1 {
            csum |= r::RXCSUM_PCSD;
        }
        self.regs.escribir(r::RXCSUM, csum);
        if ra.rx == Formato::Extendido {
            self.regs.cambiar(r::RFCTL, 0, r::RFCTL_EXTEN);
        }
        for n in 0..self.rx.len() {
            self.rx[n].vaciar();
            let base = self.base_rx(n);
            let bus = self.rx[n].bus();
            self.regs.escribir(base, bus as u32);
            self.regs.escribir(base + 4, (bus >> 32) as u32);
            self.regs.escribir(base + 8, ColaRx::bytes_anillo());
            if ra.tx_avanzado {
                // Búferes de 2 KiB, descriptor avanzado de un búfer; con varias colas, descartar la llena.
                let descartar = if self.rx.len() > 1 { 1 << 31 } else { 0 };
                self.regs.escribir(base + 0x0c, 2 | (1 << 25) | descartar);
                self.regs.cambiar(base + 0x28, 0, 1 << 25);
                self.regs.esperar("que arranque la cola de recepción (RXDCTL.ENABLE)", 100_000, base + 0x28, 1 << 25, 1 << 25)?;
            }
            self.regs.escribir(base + 0x10, 0);
            self.regs.escribir(base + 0x18, 0);
        }
        if self.rx.len() > 1 {
            self.programar_rss()?;
        }
        self.aplicar_vlan();
        self.aplicar_filtro();
        for n in 0..self.rx.len() {
            let base = self.base_rx(n);
            self.regs.escribir(base + 0x18, DESCRIPTORES as u32 - 1);
        }

        let Motor { var, aparato, regs, como, diario, .. } = self;
        var.preparar(aparato, regs, *como, diario)?;
        // El módulo SFP puede haber cambiado las velocidades posibles.
        self.rasgos.velocidades = self.var.rasgos().velocidades;
        self.programar_interrupciones();
        if let Err(f) = self.var.marco(&self.regs, self.mtu) {
            self.diario.avisar(format!("ajustar el chip a MTU {}: {}", self.mtu, f));
        }
        self.enlace = EstadoEnlace::default();
        let enlace = self.var.enlace(&self.regs);
        if enlace.arriba {
            self.var.cambio(&self.regs, enlace, &mut self.diario);
            self.enlace = enlace;
            self.ajustar_flujo();
        }
        self.quietos = 0;
        Ok(())
    }

    fn programar_rss(&mut self) -> Result<(), Fallo> {
        let mut clave = [0u8; 40];
        biblioteca::llamada::azar_obtener(&mut clave).map_err(|e| Fallo::sistema("pedir la clave de RSS", e))?;
        for (n, c) in clave.chunks_exact(4).enumerate() {
            self.regs.escribir(r::RSSRK + 4 * n, u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
        let colas = self.rx.len() as u32;
        for n in 0..32u32 {
            let mut v = 0;
            for b in 0..4u32 {
                v |= (((n * 4 + b) % colas) << self.rasgos.reta_bit) << (8 * b);
            }
            self.regs.escribir(r::RETA + 4 * n as usize, v);
        }
        // Repartir por IPv4 e IPv6, con y sin TCP.
        self.regs.escribir(r::MRQC, self.rasgos.mrqc | 0x0033_0000);
        Ok(())
    }

    fn mascara_vectores(&self) -> u32 {
        (1u32 << self.vectores.cantidad().min(31)) - 1
    }

    fn programar_interrupciones(&mut self) {
        let msix = self.msix();
        // Como mucho unas 20 000 interrupciones por segundo y por vector.
        if self.rasgos.tx_avanzado {
            for v in 0..self.vectores.cantidad() as usize {
                self.regs.escribir(r::EITR + 4 * v, 50 << 2);
            }
        } else {
            self.regs.escribir(r::ITR, 200);
        }
        if msix {
            let otro = self.tx.len() as u32;
            match self.rasgos.msix {
                Msix::E82574 => {
                    let mut ivar = 1u32 << 31;
                    for q in 0..self.tx.len() as u32 {
                        ivar |= (q | 8) << (4 * q);
                        ivar |= (q | 8) << (8 + 4 * q);
                    }
                    ivar |= (otro | 8) << 16;
                    self.regs.escribir(r::IVAR_82574, ivar);
                    self.regs.cambiar(r::CTRL_EXT, 0, r::CTRL_EXT_PBA_CLR);
                    self.regs.escribir(r::EIAC_82574, CAUSAS_82574 & !(1 << 24));
                }
                Msix::E82575 => {
                    self.regs.cambiar(r::CTRL_EXT, 0, r::CTRL_EXT_PBA_CLR | r::CTRL_EXT_EIAME);
                    for q in 0..self.tx.len() {
                        self.regs.escribir(r::MSIXBM + 4 * q, (1 << q) | (0x100 << q));
                    }
                    self.regs.escribir(r::MSIXBM + 4 * otro as usize, 1 << 31);
                }
                Msix::E82576 | Msix::Moderno => {
                    // NSICR, MSI-X, EIAME y PBA.
                    self.regs.escribir(r::GPIE, 1 | (1 << 4) | (1 << 30) | (1 << 31));
                    for q in 0..self.tx.len() {
                        let (registro, corrimiento) = if self.rasgos.msix == Msix::E82576 {
                            (r::IVAR0 + 4 * q, 0)
                        } else {
                            (r::IVAR0 + 4 * (q >> 1), (q & 1) * 16)
                        };
                        let v = q as u32 | 0x80;
                        self.regs.cambiar(registro, 0xffff << corrimiento, (v | (v << 8)) << corrimiento);
                    }
                    self.regs.escribir(r::IVAR_MISC, (otro | 0x80) << 8);
                }
                Msix::Ninguno => {}
            }
        }
        let _ = self.regs.leer(r::ICR);
        self.habilitar();
    }

    fn habilitar(&mut self) {
        if self.msix() {
            if self.rasgos.msix == Msix::E82574 {
                self.regs.escribir(r::IMS, CAUSAS_82574 | r::ICR_LSC);
            } else {
                // En el 82575 los bits son de causas; en los demás, de vectores.
                let (colas, m) = if self.rasgos.msix == Msix::E82575 {
                    let colas = (0..self.tx.len()).fold(0u32, |m, q| m | (1 << q) | (0x100 << q));
                    (colas, colas | (1 << 31))
                } else {
                    ((1u32 << self.tx.len()) - 1, self.mascara_vectores())
                };
                self.regs.escribir(r::EIAC, colas);
                self.regs.escribir(r::EIAM, colas);
                self.regs.escribir(r::EIMS, m);
                self.regs.escribir(r::IMS, r::ICR_LSC);
            }
        } else {
            self.regs.escribir(r::IMS, CAUSAS);
        }
        self.regs.asentar();
    }

    fn inhabilitar(&self) {
        self.regs.escribir(r::IMC, u32::MAX);
        if self.rasgos.tx_avanzado {
            self.regs.escribir(r::EIMC, u32::MAX);
        }
        self.regs.asentar();
    }

    /// Bytes de la trama más larga que se acepta, sin CRC y con dos etiquetas.
    fn maximo(&self) -> usize {
        usize::from(self.mtu) + 14 + 8
    }

    fn aplicar_filtro(&mut self) {
        let ra = &self.rasgos;
        let mut mta = [0u32; 128];
        let entradas = ra.mta.clamp(1, 128);
        let mascara = entradas * 32 - 1;
        let mut corrimiento = 0;
        while (mascara >> corrimiento) != 0xff && corrimiento < 8 {
            corrimiento += 1;
        }
        for g in &self.filtro.grupos {
            let h = ((usize::from(g[4]) >> (8 - corrimiento)) | (usize::from(g[5]) << corrimiento)) & mascara;
            mta[h >> 5] |= 1 << (h & 31);
        }
        for (n, v) in mta.iter().enumerate().take(entradas) {
            self.regs.escribir(r::MTA + 4 * n, *v);
        }
        let mut sobran = false;
        let mut otras = self.filtro.direcciones.iter();
        for n in 1..ra.rar.max(1) {
            self.escribir_rar(n, otras.next().copied());
        }
        sobran |= otras.next().is_some();

        let mut rctl = r::RCTL_EN | r::RCTL_BAM | r::RCTL_SECRC;
        let promiscuo = self.filtro.promiscuo;
        if self.filtro.todos_los_grupos || promiscuo {
            rctl |= r::RCTL_MPE;
        }
        if promiscuo || sobran {
            rctl |= r::RCTL_UPE;
        }
        if self.mtu > 1500 {
            rctl |= r::RCTL_LPE;
        }
        if self.vlans.is_some() && !promiscuo {
            rctl |= r::RCTL_VFE;
        }
        if self.rasgos.tx_avanzado {
            self.regs.escribir(r::RLPML, u32::from(self.mtu) + 14 + 4 + 4);
        }
        self.regs.escribir(r::RCTL, rctl);
        self.regs.asentar();
    }

    fn aplicar_vlan(&mut self) {
        let mut vfta = [0u32; 128];
        if let Some(lista) = &self.vlans {
            for &v in lista {
                let v = usize::from(v & 0x0fff);
                vfta[v >> 5] |= 1 << (v & 31);
            }
        }
        for (n, v) in vfta.iter().enumerate() {
            self.regs.escribir(r::VFTA + 4 * n, *v);
            // El I350 puede perder una escritura en la VFTA: se asegura.
            if self.regs.leer(r::VFTA + 4 * n) != *v {
                self.regs.escribir(r::VFTA + 4 * n, *v);
            }
        }
        if self.vlans.is_some() {
            self.regs.cambiar(r::CTRL, 0, r::CTRL_VME);
        } else {
            self.regs.cambiar(r::CTRL, r::CTRL_VME, 0);
        }
    }

    fn sumar_estadisticas(&mut self) {
        for (n, (registro, _)) in ESTADISTICAS.iter().enumerate() {
            self.estadisticas[n] = self.estadisticas[n].saturating_add(u64::from(self.regs.leer(*registro)));
        }
        // Los de bytes son de 64 bits: la parte baja primero; la alta los borra.
        for (registro, total) in [(0x4088, &mut self.bytes_rx), (0x4090, &mut self.bytes_tx)] {
            let bajo = u64::from(self.regs.leer(registro));
            let alto = u64::from(self.regs.leer(registro + 4));
            *total = total.saturating_add(bajo | (alto << 32));
        }
    }

    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let ahora = self.var.enlace(&self.regs);
        if ahora == self.enlace {
            return None;
        }
        self.enlace = ahora;
        self.var.cambio(&self.regs, ahora, &mut self.diario);
        self.ajustar_flujo();
        self.diario.anotar(ahora.texto());
        Some(ahora)
    }

    fn pendientes(&self) -> usize {
        self.tx.iter().map(ColaTx::pendientes).sum()
    }

    /// Reinicia el chip y lo vuelve a programar. Devuelve los envíos perdidos.
    fn retomar(&mut self) -> Result<usize, Fallo> {
        let perdidas = self.pendientes();
        self.inhabilitar();
        if self.rasgos.vaciar_anillos && let Some(c) = self.tx.first_mut() {
            vaciar_i219(&self.aparato, &self.regs, c, false);
        }
        let Motor { var, aparato, regs, diario, .. } = self;
        var.reiniciar(aparato, regs, diario)?;
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.programar()?;
        self.reinicios = self.reinicios.saturating_add(1);
        Ok(perdidas)
    }

    /// Deja la suma de L4 pedida: en `e` si el chip puede, o hecha aquí.
    fn pedir_suma(&self, datos: &mut [u8], s: SumaEnvio, e: &mut Encargo) -> Result<(), ErrorTx> {
        let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
        let tcp = s.protocolo == 6;
        let fija = desde + if tcp { 16 } else { 6 };
        let puede = self.rasgos.suma && desde >= 14 && lugar + 2 <= datos.len() && desde < datos.len() && (!self.rasgos.tx_avanzado || (lugar == fija && desde - 14 < 512));
        if puede {
            e.suma = Some((s.desde, s.lugar, tcp));
        } else if !tramas::completar_suma(datos, desde, lugar, s.protocolo == 17) {
            return Err(ErrorTx::NoSoportado);
        }
        Ok(())
    }
}

impl<V: Variante> Drop for Motor<V> {
    fn drop(&mut self) {
        if !self.ausente && !self.regs.ausente() {
            self.inhabilitar();
            if self.rasgos.vaciar_anillos && let Some(c) = self.tx.first_mut() {
                vaciar_i219(&self.aparato, &self.regs, c, false);
            }
            self.regs.escribir(r::RCTL, 0);
            self.regs.escribir(r::TCTL, r::TCTL_PSP);
            if self.rasgos.pcie {
                self.regs.cambiar(r::CTRL, 0, r::CTRL_GIO_MAESTRO_APAGAR);
                let _ = self.regs.esperar("dejar el bus", 50_000, r::STATUS, r::STATUS_GIO_MAESTRO, 0);
            }
            self.regs.cambiar(r::CTRL_EXT, r::CTRL_EXT_DRV_LOAD, 0);
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl<V: Variante> Comun for Motor<V> {
    fn describir(&self) -> String {
        let mut t = format!(
            "{}\nMAC {:02x?}, MTU {}, {} pares de colas, interrupción {} ({})\n{}\n",
            self.rasgos.nombre,
            self.mac_propia.unwrap_or(self.mac),
            self.mtu,
            self.tx.len(),
            self.vectores.nombre(),
            self.vectores.cantidad(),
            self.enlace.texto()
        );
        if !self.ausente && !self.suspendido {
            t.push_str(&format!(
                "CTRL {:#010x} STATUS {:#010x} CTRL_EXT {:#010x} RCTL {:#010x} TCTL {:#010x}\n",
                self.regs.leer(r::CTRL),
                self.regs.leer(r::STATUS),
                self.regs.leer(r::CTRL_EXT),
                self.regs.leer(r::RCTL),
                self.regs.leer(r::TCTL)
            ));
            t.push_str(&self.var.describir(&self.regs));
        }
        for ((_, nombre), v) in ESTADISTICAS.iter().zip(self.estadisticas) {
            if v != 0 {
                t.push_str(&format!("{}: {}\n", nombre, v));
            }
        }
        t.push_str(&format!("reinicios por envío colgado o al reanudar: {}\n", self.reinicios));
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.suspendido {
            notas.push(String::from("ya estaba quieto"));
            return notas;
        }
        self.suspendido = true;
        if self.ausente || self.regs.ausente() {
            self.ausente = true;
            notas.push(String::from("el chip ya no respondía"));
            return notas;
        }
        self.inhabilitar();
        self.regs.cambiar(r::RCTL, r::RCTL_EN, 0);
        let vacia = espera::hasta(50_000, || {
            self.tx.iter_mut().for_each(|c| {
                c.reclamar();
            });
            self.tx.iter().all(|c| c.pendientes() == 0)
        });
        notas.push(if vacia {
            String::from("avisos y recepción fuera; envío vacío")
        } else {
            format!("avisos y recepción fuera; quedaron {} descriptores sin enviar", self.pendientes())
        });
        self.regs.cambiar(r::TCTL, r::TCTL_EN, 0);
        self.regs.asentar();
        espera::pausa_ms(2);
        if self.rasgos.vaciar_anillos && let Some(c) = self.tx.first_mut() {
            vaciar_i219(&self.aparato, &self.regs, c, false);
            self.regs.cambiar(r::TCTL, r::TCTL_EN, 0);
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("no se pudo apagar el bus maestro: {:?}", e));
        }
        let d = self.despertar;
        self.regs.escribir(r::WUS, u32::MAX);
        if d.magico || d.enlace {
            let mut filtro = 0;
            if d.magico {
                filtro |= r::WUFC_MAG;
                // El receptor queda encendido para ver el paquete.
                self.regs.cambiar(r::RCTL, 0, r::RCTL_EN | r::RCTL_BAM);
            }
            if d.enlace {
                filtro |= r::WUFC_LNKC;
            }
            self.regs.escribir(r::WUFC, filtro);
            self.regs.escribir(r::WUC, r::WUC_APME | r::WUC_PME_EN);
            let c = CapacidadesPci::de(&self.aparato);
            let pme = c.buscar(id::ENERGIA).and_then(|p| match p {
                // PMCSR: PME_En (bit 8), y PME_Status (bit 15) se borra con un uno.
                Some(p) => c.leer16(p + 4).and_then(|v| c.escribir16(p + 4, v | 0x8100)),
                None => Err(Fallo::no_soportado("PME (sin capacidad de energía PCI)")),
            });
            match pme {
                Ok(()) => notas.push(format!("queda armado para despertar (WUFC = {:#x})", filtro)),
                Err(f) => notas.push(format!("no se pudo armar el PME: {}", f)),
            }
        } else {
            self.regs.escribir(r::WUFC, 0);
            self.regs.escribir(r::WUC, 0);
        }
        if let Err(f) = self.var.dormir(&self.regs, d) {
            notas.push(format!("el PHY no quedó armado: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.regs.ausente() {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar la Ethernet"));
        }
        CapacidadesPci::de(&self.aparato).despertar().con("poner el chip en D0 al reanudar")?;
        self.suspendido = false;
        self.regs.escribir(r::WUC, 0);
        self.regs.escribir(r::WUFC, 0);
        let mut re = Reanudacion::default();
        let conserva = self.tx.first().is_some_and(|c| self.regs.leer(self.base_tx(0)) == c.bus() as u32) && self.regs.leer(r::CTRL_EXT) & r::CTRL_EXT_DRV_LOAD != 0;
        if conserva {
            self.aparato.bus_maestro(true).con("encender el bus maestro")?;
            self.regs.cambiar(r::TCTL, 0, r::TCTL_EN);
            self.aplicar_filtro();
            self.habilitar();
            re.notas.push(String::from("el chip conservaba su programación"));
        } else {
            re.perdidas = self.retomar()?;
            re.retomado = true;
            re.notas.push(String::from("el chip había perdido su programación; se reinició"));
        }
        Ok(re)
    }
}

impl<V: Variante> ControladorRed for Motor<V> {
    fn mac(&self) -> [u8; 6] {
        self.mac_propia.unwrap_or(self.mac)
    }

    fn chip(&self) -> String {
        String::from(self.rasgos.nombre)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.ausente() {
            self.ausente = true;
            self.diario.avisar("el chip dejó de responder (STATUS = todo unos)");
            return None;
        }
        self.sumar_estadisticas();
        let mut cambio = self.mirar_enlace();
        let mut avanzo = false;
        for c in &mut self.tx {
            avanzo |= c.reclamar();
        }
        if !avanzo && self.enlace.arriba && self.pendientes() != 0 {
            self.quietos += 1;
        } else {
            self.quietos = 0;
        }
        if self.quietos >= COLGADO {
            self.diario.avisar(format!(
                "envío colgado: {} descriptores sin avanzar en {} s (STATUS {:#010x}, TDH {}, TDT {}); se reinicia",
                self.pendientes(),
                COLGADO,
                self.regs.leer(r::STATUS),
                self.regs.leer(self.base_tx(0) + 0x10),
                self.regs.leer(self.base_tx(0) + 0x18)
            ));
            self.quietos = 0;
            match self.retomar() {
                Ok(n) => {
                    self.tx_descartadas = self.tx_descartadas.saturating_add(n as u64);
                    cambio = Some(self.enlace);
                }
                Err(f) => {
                    self.diario.avisar(format!("no se pudo reiniciar el chip: {}", f));
                    self.ausente = true;
                }
            }
        }
        // Si una interrupción se perdió, lo recibido no espera a la siguiente.
        if self.rx.iter().any(ColaRx::hay) {
            let _ = self.avisos.avisar(AVISO_SIGUE, [0; 4]);
        }
        cambio
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendido || self.ausente {
            return n;
        }
        self.interrupciones = self.interrupciones.saturating_add(1);
        if self.vectores.es_linea() {
            self.inhabilitar();
        }
        let causa = self.regs.leer(r::ICR);
        if causa == u32::MAX && self.regs.ausente() {
            self.ausente = true;
            return n;
        }
        if causa & (r::ICR_LSC | r::ICR_RXSEQ) != 0 {
            n.enlace = self.mirar_enlace();
        }
        for c in &mut self.tx {
            c.reclamar();
        }
        let maximo = self.maximo();
        let cuantas = self.rx.len();
        for q in 0..cuantas {
            let quedan = TOPE.saturating_sub(n.tramas.len()) / (cuantas - q);
            if let Some(cola) = self.rx[q].recoger(q as u16, quedan, maximo, &mut n.tramas, &mut self.cuenta) {
                let base = self.base_rx(q);
                self.regs.escribir(base + 0x18, cola);
            }
        }
        if self.rx.iter().any(ColaRx::hay) {
            let _ = self.avisos.avisar(AVISO_SIGUE, [0; 4]);
        }
        self.habilitar();
        if numero < self.vectores.cantidad()
            && let Err(f) = self.vectores.confirmar(numero)
        {
            self.diario.anotar(format!("confirmar la interrupción {}: {}", numero, f));
        }
        n
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        let largo = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 65_535 + 18 } else { self.maximo() };
        if largo < 14 || largo > maximo {
            return Err(ErrorTx::Medida);
        }
        let mut e = Encargo::default();
        let mut copia: Vec<u8>;
        let mut datos = envio.datos;
        let cambia = envio.suma.is_some() || envio.vlan.is_some();
        if cambia {
            copia = envio.datos.to_vec();
            let mut suma = envio.suma;
            if let Some(mss) = envio.segmentar {
                let s = suma.ok_or(ErrorTx::NoSoportado)?;
                if !self.rasgos.tso || s.protocolo != 6 || mss == 0 || usize::from(mss) > usize::from(self.mtu) {
                    return Err(ErrorTx::NoSoportado);
                }
                let c = tramas::preparar_segmentado(&mut copia, usize::from(s.desde)).ok_or(ErrorTx::NoSoportado)?;
                let ip = u16::try_from(c.ip).map_err(|_| ErrorTx::NoSoportado)?;
                e.segmentar = Some((mss, c.mac as u8, ip, c.tcp as u8, c.ipv6));
                e.suma = Some((s.desde, s.desde.saturating_add(16), true));
                suma = None;
            }
            if let Some(s) = suma {
                self.pedir_suma(&mut copia, s, &mut e)?;
            }
            if let Some(v) = envio.vlan {
                if self.vlans.is_some() {
                    e.vlan = Some(v);
                } else if envio.segmentar.is_none() {
                    // Sin VLAN en el chip, va en los datos (y la suma, hecha aquí).
                    if let Some((desde, lugar, tcp)) = e.suma.take() {
                        tramas::completar_suma(&mut copia, usize::from(desde), usize::from(lugar), !tcp);
                    }
                    copia = tramas::poner_vlan(&copia, v);
                } else {
                    return Err(ErrorTx::NoSoportado);
                }
            }
            datos = &copia;
        } else if envio.segmentar.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let q = usize::from(envio.cola) % self.tx.len().max(1);
        let base = self.base_tx(q);
        let troceo = self.rasgos.trocear;
        let cola = &mut self.tx[q];
        let punta = match cola.poner(self.rasgos.tx_avanzado, datos, &e, troceo) {
            Some(p) => p,
            None => {
                cola.reclamar();
                cola.poner(self.rasgos.tx_avanzado, datos, &e, troceo).ok_or(ErrorTx::ColaLlena)?
            }
        };
        self.regs.escribir(base + 0x18, punta);
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let ra = &self.rasgos;
        Capacidades {
            mtu_maximo: ra.mtu_maximo,
            colas_envio: self.tx.len() as u16,
            colas_recepcion: self.rx.len() as u16,
            suma_envio: true,
            suma_recepcion: ra.suma,
            segmentacion: if ra.tso { 65_535 } else { 0 },
            vlan: ra.vlan,
            filtro: true,
            promiscuo: true,
            velocidades: ra.velocidades,
            despierta_magico: ra.despierta,
            despierta_enlace: ra.despierta,
        }
    }

    fn contadores(&self) -> Contadores {
        let e = &self.estadisticas;
        let de = |n: usize| e[n];
        Contadores {
            rx_tramas: de(15),
            rx_bytes: self.bytes_rx,
            rx_errores: (0..6).map(de).fold(self.cuenta.errores, u64::saturating_add),
            rx_perdidas: de(6).saturating_add(de(7)),
            tx_tramas: de(16),
            tx_bytes: self.bytes_tx,
            tx_errores: de(8).saturating_add(de(9)).saturating_add(self.tx_descartadas),
            interrupciones: self.interrupciones,
            otros: ESTADISTICAS.iter().zip(e).skip(10).filter(|(_, v)| **v != 0).map(|((_, n), v)| (String::from(*n), *v)).collect(),
        }
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !valida(&mac) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{:02x?} es de grupo o es cero", mac)));
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está dormido"));
        }
        self.mac_propia = Some(mac);
        self.escribir_rar(0, Some(mac));
        self.var.marco(&self.regs, self.mtu)?;
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=self.rasgos.mtu_maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("MTU {}: este chip admite de 68 a {}", mtu, self.rasgos.mtu_maximo)));
        }
        self.mtu = mtu;
        if !self.suspendido {
            self.aplicar_filtro();
            self.var.marco(&self.regs, mtu)?;
            self.ajustar_flujo();
        }
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        if !self.suspendido {
            self.aplicar_filtro();
        }
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        if !self.rasgos.vlan {
            return Err(Fallo::no_soportado("las VLAN en este chip"));
        }
        self.vlans = vlan.map(<[u16]>::to_vec);
        if !self.suspendido {
            self.aplicar_vlan();
            self.aplicar_filtro();
        }
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está dormido"));
        }
        self.var.negociar(&self.regs, como)?;
        self.como = como;
        Ok(())
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if !self.rasgos.despierta && (que.magico || que.enlace) {
            return Err(Fallo::no_soportado("despertar al equipo con este chip"));
        }
        self.despertar = que;
        Ok(())
    }
}
