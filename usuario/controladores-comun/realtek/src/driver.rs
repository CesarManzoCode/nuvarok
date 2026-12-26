//! El controlador: arranque, envío, recepción, interrupciones, filtros y
//! recuperación. El enlace está en `enlace`; el ahorro de energía, el despertar
//! y la suspensión, en `energia`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::avisos::Avisos;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::Comun;
use controlador::familias::Reanudacion;
use controlador::familias::red::{
    velocidades,
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, SumaEnvio,
};
use controlador::modulo::{Contexto, Diario};
use controlador::pci::{Coherente, Dma, Registros, Vectores};

use crate::anillos::{ColaEnvio, ColaRx, ErroresRx, FormaRx, Opciones};
use crate::firmware::Programa;
use crate::hw::{self, Hw};
use crate::phy::{self, Phy};
use crate::tramas::{crc_ethernet, doblar, sumar, sumar_aqui};
use crate::version::{self, Arranque, Entrada, FormatoRss, Gen, Version};

/// Los avisos 0..32 son los vectores; este, «queda recepción por recoger».
const AVISO_SEGUIR: u32 = 40;
const TANDA: usize = 256;
/// Colas de recepción cuando el chip reparte (potencia de 2).
const COLAS_RSS: usize = 4;
/// Segundos sin que avance el envío para darlo por colgado.
const PLAZO_COLGADO: u32 = 5;
const MAXIMO_GRANDE: u32 = 64_000;

const INT_RX_OK: u32 = 0x0001;
const INT_RX_ERR: u32 = 0x0002;
const INT_TX_OK: u32 = 0x0004;
const INT_TX_ERR: u32 = 0x0008;
const INT_RX_DESBORDE: u32 = 0x0010;
const INT_ENLACE: u32 = 0x0020;
const INT_RX_FIFO: u32 = 0x0040;
const INT_SISTEMA: u32 = 0x8000;
const INT_TODAS: u32 = INT_RX_OK | INT_RX_ERR | INT_TX_OK | INT_TX_ERR | INT_RX_DESBORDE | INT_ENLACE | INT_RX_FIFO | INT_SISTEMA;

const ACEPTA_TODO: u32 = 0x01;
const ACEPTA_MIA: u32 = 0x02;
const ACEPTA_MULTI: u32 = 0x04;
const ACEPTA_DIFUSION: u32 = 0x08;

#[derive(Default)]
pub(crate) struct Cuenta {
    pub interrupciones: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub rx_vlan_ajena: u64,
    pub llenos: u64,
    pub reinicios: u64,
    pub errores_sistema: u64,
}

pub struct Realtek {
    pub(crate) hw: Hw,
    pub(crate) aparato: Aparato,
    avisos: Avisos,
    dma: Dma,
    /// `None` con el aparato suspendido sin interrupción.
    pub(crate) vectores: Option<Vectores>,
    pub(crate) diario: Diario,
    pub(crate) programa: Option<Programa>,
    envio: ColaEnvio,
    rx: Vec<ColaRx>,
    /// Donde el chip vuelca sus contadores.
    conteo: Coherente,
    pub(crate) mac: [u8; 6],
    pub(crate) enlace: EstadoEnlace,
    pub(crate) mtu: u16,
    filtro: Filtro,
    vlans: Option<Vec<u16>>,
    pub(crate) negociar: Negociar,
    pub(crate) despertar: Despertar,
    pub(crate) ausente: bool,
    pub(crate) suspendido: bool,
    pub(crate) cuenta: Cuenta,
    errores_rx: ErroresRx,
    /// Segundos con envíos sin avanzar y lo enviado la última vez que se miró.
    parado: (u32, u64),
    rss_clave: [u8; 40],
}

/// Cuántos descriptores y de qué tamaño para un MTU.
fn medidas_rx(mtu: u16) -> (usize, usize) {
    // Cabecera, etiqueta de VLAN y CRC.
    let tam = (usize::from(mtu) + 14 + 4 + 4).next_multiple_of(2048).min(0x3ff8);
    (if tam <= 4096 { 256 } else { 96 }, tam)
}

fn colas_rx(dma: &Dma, forma: FormaRx, colas: usize, mtu: u16) -> Result<Vec<ColaRx>, Fallo> {
    let (cuantos, tam) = medidas_rx(mtu);
    (0..colas).map(|_| ColaRx::nueva(dma, forma, cuantos, tam)).collect()
}

fn mac_valida(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

fn leer_mac(hw: &Hw) -> [u8; 6] {
    let mut mac = [0u8; 6];
    let v = hw.version.orden;
    // Desde el 8168evl la dirección de fábrica está en otro sitio.
    if v >= 61 {
        for (i, b) in mac.iter_mut().enumerate() {
            *b = hw.r.leer8(0x19e0 + i);
        }
    } else if v >= 35 && v <= 52 && v != 39 {
        let bajo = hw.eri_leer(0xe0).to_le_bytes();
        let alto = hw.eri_leer(0xe4).to_le_bytes();
        mac = [bajo[0], bajo[1], bajo[2], bajo[3], alto[0], alto[1]];
    }
    if !mac_valida(mac) {
        for (i, b) in mac.iter_mut().enumerate() {
            *b = hw.r.leer8(hw::IDR0 + i);
        }
    }
    mac
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos, version: &Version, diario: &mut Diario) -> Result<(Vectores, usize), Fallo> {
    if let Some(rss) = version.rss {
        let n = rss.bit_enlace + 1;
        match Vectores::pedir_de(aparato, avisos, 0, n, n, &[ModoInterrupcion::MsiX]) {
            Ok(v) => return Ok((v, COLAS_RSS)),
            Err(e) => diario.anotar(format!("sin varias colas: {}", e)),
        }
    }
    Ok((Vectores::pedir_de(aparato, avisos, 0, 1, 1, modos(version))?, 1))
}

/// Los modos de interrupción de una sola cola: hasta el 8168b, MSI no funciona.
pub(crate) fn modos(version: &Version) -> &'static [ModoInterrupcion] {
    if version.orden <= 17 {
        &[ModoInterrupcion::Linea]
    } else {
        &[ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea]
    }
}

/// Arranca el chip que describa la tabla. `extendidas`: ver `identificar`.
pub fn iniciar(
    contexto: Contexto,
    tabla: &[Entrada],
    extendidas: &[(u32, &'static Version)],
) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let (bar, r) = Registros::primero(&aparato, 0x100)?;
    if r.leer32(hw::TX_CONFIG) == u32::MAX {
        return Err(Fallo::ausente("el chip Realtek (TxConfig se lee todo en unos)"));
    }
    let version = version::identificar(&r, tabla, extendidas).map_err(|(id, v2)| {
        Fallo::nuevo(
            Causa::NoSoportado,
            format!("versión de chip Realtek que no está en la tabla: XID {:03x}, segundo registro {:08x}", id, v2),
        )
    })?;
    if version.generacion == Gen::Multigiga && r.largo() < 0x6100 {
        return Err(Fallo::protocolo(format!("{}: el BAR {} mide {:#x} bytes y sus registros llegan a 0x6100", version.nombre, bar, r.largo())));
    }
    diario.anotar(format!("{} en el BAR {}", version.nombre, bar));
    let hw = Hw::nuevo(r, version, 0);
    aparato.bus_maestro(false).con("apagar el bus maestro")?;

    let programa = version.firmware.and_then(|nombre| match firmware.leer(nombre).and_then(|d| Programa::leer(nombre, &d).map_err(Fallo::from)) {
        Ok(p) => {
            diario.anotar(format!("firmware {} ({})", nombre, p.version));
            Some(p)
        }
        Err(e) => {
            diario.avisar(format!("sin el firmware {}: {}. El enlace puede quedar lento o inestable", nombre, e));
            None
        }
    });

    let (vectores, colas) = pedir_vectores(&aparato, &avisos, version, &mut diario)?;
    diario.anotar(format!("interrupciones por {}, {} cola(s) de recepción", vectores.nombre(), colas));

    let dma = Dma::nuevo(&aparato, 64)?;
    let forma = match version.rss {
        Some(rss) if colas > 1 => FormaRx::Rss(rss.formato),
        _ => FormaRx::Clasica,
    };
    let mtu = 1500;
    let rx = colas_rx(&dma, forma, colas, mtu)?;
    let envio = ColaEnvio::nueva(&dma)?;
    let conteo = dma.coherente(256)?;

    let mut rss_clave = [0u8; 40];
    nv::llamada::azar_obtener(&mut rss_clave).map_err(|e| Fallo::sistema("la clave de reparto", e))?;

    let mut chip = Realtek {
        hw,
        aparato,
        avisos,
        dma,
        vectores: Some(vectores),
        diario,
        programa,
        envio,
        rx,
        conteo,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        mtu,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlans: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        ausente: false,
        suspendido: false,
        cuenta: Cuenta::default(),
        errores_rx: ErroresRx::default(),
        parado: (0, 0),
        rss_clave,
    };
    chip.preparar_hardware();
    chip.detener();
    chip.mac = leer_mac(&chip.hw);
    if !mac_valida(chip.mac) {
        let mut mac = [0u8; 6];
        nv::llamada::azar_obtener(&mut mac).map_err(|e| Fallo::sistema("una dirección MAC al azar", e))?;
        mac[0] = (mac[0] & 0xfc) | 0x02;
        chip.diario.avisar("el chip no trae una dirección MAC válida: se usa una local al azar");
        chip.mac = mac;
    }
    chip.escribir_mac();
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.marcha();
    chip.ajustar_phy();
    chip.revisar_vencidas();
    Ok(Box::new(chip))
}

impl Realtek {
    fn v(&self) -> u8 {
        self.hw.version.orden
    }

    /// Espera hasta 100 ms a que salga lo que está en vuelo; cuántos quedaron.
    pub(crate) fn terminar_envios(&mut self) -> usize {
        controlador::espera::hasta(100_000, || {
            self.recoger_envios();
            self.envio.en_vuelo() == 0
        });
        self.envio.en_vuelo()
    }

    pub(crate) fn pedir_irq(&mut self, n: u32, modos: &[ModoInterrupcion]) -> Result<(), Fallo> {
        self.vectores = Some(Vectores::pedir_de(&self.aparato, &self.avisos, 0, n, n, modos)?);
        Ok(())
    }

    pub(crate) fn multicola(&self) -> bool {
        self.rx.len() > 1
    }

    pub(crate) fn revisar_vencidas(&mut self) {
        let (n, que) = self.hw.vencidas();
        if n != 0 {
            self.diario.anotar(format!("{} espera(s) vencida(s); la última: {}", n, que));
        }
    }

    pub(crate) fn escribir_mac(&self) {
        let m = self.mac;
        let bajo = u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
        let alto = u32::from(u16::from_le_bytes([m[4], m[5]]));
        let r = &self.hw.r;
        self.hw.abrir_config();
        r.escribir32(hw::IDR0 + 4, alto);
        r.asentar(hw::IDR0);
        r.escribir32(hw::IDR0, bajo);
        r.asentar(hw::IDR0);
        if self.v() == 34 {
            self.hw.eri_escribir(0xe0, 0xf, bajo);
            self.hw.eri_escribir(0xe4, 0xf, alto);
            self.hw.eri_escribir(0xf0, 0xf, bajo << 16);
            self.hw.eri_escribir(0xf4, 0xf, u32::from_le_bytes([m[2], m[3], m[4], m[5]]));
        }
        self.hw.cerrar_config();
    }

    // --- Interrupciones ---------------------------------------------------------

    pub(crate) fn apagar_irq(&self) {
        let r = &self.hw.r;
        if !self.hw.es_125() {
            r.escribir16(hw::INTR_MASK, 0);
            let v = r.leer16(hw::INTR_STATUS);
            r.escribir16(hw::INTR_STATUS, v);
            return;
        }
        r.escribir32(hw::INTR_MASK_125, 0);
        r.escribir32(hw::IMR_VEC_BORRAR, u32::MAX);
        let v = r.leer32(hw::INTR_STATUS_125);
        r.escribir32(hw::INTR_STATUS_125, v);
        r.escribir32(hw::ISR_VEC, u32::MAX);
    }

    fn mascara_vectores(&self) -> u32 {
        let Some(rss) = self.hw.version.rss else { return 0 };
        let mut m = 1u32 << rss.bit_enlace;
        for i in 0..self.rx.len() {
            m |= 1 << i;
        }
        if let Some(b) = rss.bit_envio {
            m |= 1 << b;
        }
        m
    }

    pub(crate) fn encender_irq(&self) {
        let r = &self.hw.r;
        if self.multicola() {
            r.escribir32(hw::IMR_VEC_PONER, self.mascara_vectores());
        } else if self.hw.es_125() {
            r.escribir32(hw::INTR_MASK_125, INT_TODAS);
        } else {
            r.escribir16(hw::INTR_MASK, INT_TODAS as u16);
        }
    }

    // --- Parar y arrancar -------------------------------------------------------

    /// Deja el chip sin interrupciones, sin recibir ni enviar, y reiniciado.
    pub(crate) fn detener(&mut self) {
        let v = self.v();
        self.apagar_irq();
        self.hw.r.cambiar32(hw::RX_CONFIG, 0x3f, 0);
        let hw = &self.hw;
        if v == 28 || v == 31 {
            hw.esperar("vaciar la cola de envío", 20_000, || hw.r.leer8(hw::TX_POLL) & 0x40 == 0);
        } else if (34..=38).contains(&v) {
            hw.r.escribir8(hw::CHIP_CMD, hw.r.leer8(hw::CHIP_CMD) | hw::CMD_PARAR);
            hw.esperar("vaciar la cola de envío", 40_000, || hw.r.leer32(hw::TX_CONFIG) & (1 << 11) != 0);
        } else if v >= 40 {
            self.cerrar_compuerta_rx();
        } else {
            hw.r.escribir8(hw::CHIP_CMD, hw.r.leer8(hw::CHIP_CMD) | hw::CMD_PARAR);
            controlador::espera::pausa_us(100);
        }
        self.hw.reiniciar();
    }

    /// El valor de `RxConfig` sin lo que se acepta.
    fn rx_config(&self) -> u32 {
        let v = self.v();
        const RAFAGA: u32 = 7 << 8;
        const UMBRAL: u32 = 7 << 13;
        const R128: u32 = 1 << 15;
        const VARIAS: u32 = 1 << 14;
        let mut c = match v {
            2..=6 | 10..=17 => UMBRAL | RAFAGA,
            18..=24 | 34..=36 | 38 => R128 | VARIAS | RAFAGA,
            40..=52 => R128 | VARIAS | RAFAGA | 1 << 11,
            61 => 8 << 27 | RAFAGA,
            62.. => 8 << 27 | RAFAGA | 1 << 11,
            _ => R128 | RAFAGA,
        };
        if self.hw.es_125() && self.vlans.is_some() {
            c |= 1 << 22 | 1 << 23;
        }
        if let Some(rss) = self.hw.version.rss
            && self.multicola()
            && rss.formato == FormatoRss::Largo
        {
            c |= 1 << 24;
        }
        c
    }

    /// Programa el chip entero y enciende envío, recepción e interrupciones.
    pub(crate) fn marcha(&mut self) {
        let v = self.v();
        self.envio.vaciar();
        for q in &mut self.rx {
            q.vaciar();
        }
        self.parado = (0, self.cuenta.tx_tramas);
        self.hw.abrir_config();
        self.aspm(false);
        let mut cp = self.hw.r.leer16(hw::C_PLUS_CMD) & (1 << 13 | 3);
        cp |= 1 << 5;
        if self.vlans.is_some() {
            cp |= 1 << 6;
        }
        if self.hw.version.generacion == Gen::Pci {
            cp |= 1 << 3 | 1 << 4;
            if v == 2 || v == 3 {
                cp |= 1 << 14;
            }
        }
        self.hw.r.escribir16(hw::C_PLUS_CMD, cp);
        let inactivo = self.mtu.saturating_add(14 + 0x20);
        if v == 46 || v == 48 {
            self.hw.mac_escribir(0xe048, inactivo);
        } else if v >= 61 {
            self.hw.r.escribir16(0x6048, inactivo);
        }
        match self.hw.version.generacion {
            Gen::Pci => self.arranque_pci(),
            Gen::Express => {
                // Umbral de envío temprano apagado.
                let max = if v >= 34 && v != 39 { 0x27 } else { (8064u16 >> 7) as u8 };
                self.hw.r.escribir8(hw::MAX_TX_PACKET, max);
                (self.hw.version.arranque)(&Arranque { hw: &self.hw, aparato: &self.aparato, mtu: self.mtu });
                self.hw.r.escribir16(hw::INTR_MITIGATE, 0);
            }
            Gen::Multigiga => self.arranque_multigiga(),
        }
        self.salida_l1(true);
        if self.enlace_pcie_con_aspm() {
            self.aspm(true);
        }
        self.hw.r.escribir16(hw::RX_MAX_SIZE, medidas_rx(self.mtu).1 as u16);
        let tx = self.envio.desc.bus();
        self.hw.r.escribir32(hw::TNPDS + 4, (tx >> 32) as u32);
        self.hw.r.escribir32(hw::TNPDS, tx as u32);
        for (i, q) in self.rx.iter().enumerate() {
            let base = q.desc.bus();
            let reg = if i == 0 { hw::RDSAR } else { 0x4000 + 8 * (i - 1) };
            self.hw.r.escribir32(reg + 4, (base >> 32) as u32);
            self.hw.r.escribir32(reg, base as u32);
        }
        if self.hw.es_125() {
            self.configurar_reparto();
        }
        self.hw.cerrar_config();
        self.configurar_jumbo();
        self.hw.r.asentar(hw::CHIP_CMD);
        self.hw.r.escribir8(hw::CHIP_CMD, hw::CMD_TX | hw::CMD_RX);
        self.hw.r.escribir32(hw::RX_CONFIG, self.rx_config());
        let auto_fifo = if (34..=52).contains(&v) && v != 39 { 1 << 7 } else { 0 };
        self.hw.r.escribir32(hw::TX_CONFIG, 7 << 8 | 3 << 24 | auto_fifo);
        self.aplicar_filtro();
        self.encender_irq();
    }

    fn arranque_pci(&mut self) {
        let v = self.v();
        let r = &self.hw.r;
        // Umbral de envío temprano: ninguno.
        r.escribir8(hw::MAX_TX_PACKET, 0x3f);
        if v == 5 || v == 6 {
            let mut magia = if v == 5 { 0x000f_ff00u32 } else { 0x00ff_ff00 };
            if r.leer8(hw::CONFIG2) & 0x01 != 0 {
                magia |= 0xff;
            }
            r.escribir32(0x7c, magia);
        }
        (self.hw.version.arranque)(&Arranque { hw: &self.hw, aparato: &self.aparato, mtu: self.mtu });
        self.hw.r.escribir16(hw::INTR_MITIGATE, 0);
    }

    fn arranque_multigiga(&mut self) {
        let v = self.v();
        let r = &self.hw.r;
        r.escribir8(hw::INT_CFG0_125, 0);
        let fin = match v {
            63 | 70 => 0x0a80,
            _ => 0x0b00,
        };
        let mut reg = 0x0a00;
        while reg < fin && reg + 4 <= r.largo() {
            r.escribir32(reg, 0);
            reg += 4;
        }
        if matches!(v, 63 | 70 | 80) {
            r.escribir16(hw::INT_CFG1_125, 0);
        }
        self.hw.mac_cambiar(0xea84, 0, 3);
        (self.hw.version.arranque)(&Arranque { hw: &self.hw, aparato: &self.aparato, mtu: self.mtu });
        if self.multicola() {
            self.hw.r.cambiar8(hw::INT_CFG0_125, 0, 1);
        }
    }

    /// El reparto de la recepción entre colas (o apagado).
    fn configurar_reparto(&self) {
        let Some(rss) = self.hw.version.rss else { return };
        let r = &self.hw.r;
        if r.largo() < 0x4804 {
            return;
        }
        if !self.multicola() {
            r.escribir32(0x4500, 0);
            r.escribir16(0x4800, 0);
            return;
        }
        let colas = self.rx.len().trailing_zeros();
        for (i, t) in self.rss_clave.chunks_exact(4).enumerate() {
            r.escribir32(0x4600 + 4 * i, u32::from_le_bytes([t[0], t[1], t[2], t[3]]));
        }
        for i in (0..128).step_by(4) {
            let n = self.rx.len();
            let e = [(i % n) as u8, ((i + 1) % n) as u8, ((i + 2) % n) as u8, ((i + 3) % n) as u8];
            r.escribir32(0x4700 + i, u32::from_le_bytes(e));
        }
        r.escribir16(0x4800, (colas << 2) as u16);
        if rss.formato == FormatoRss::Corto {
            r.cambiar8(hw::DESC_TIPO_125, 0, 0x02);
        }
        // IPv4, IPv6 (con extensiones), TCP y UDP; 128 entradas.
        r.escribir32(0x4500, 0x3f | 0x7 << 11 | 7 << 8 | colas << 16);
    }

    /// Las tramas grandes son de la MAC gigabit: las de solo 10/100 no las pasan.
    fn mtu_tope(&self) -> u16 {
        let version = self.hw.version;
        if version.admite & velocidades::G1 == 0 { 1500 } else { version.mtu_maximo.max(1500) }
    }

    fn configurar_jumbo(&mut self) {
        let v = self.v();
        let grande = self.mtu > 1500;
        let r = &self.hw.r;
        self.hw.abrir_config();
        match v {
            17 => self.hw.config_si(hw::CONFIG4, 0x01, grande),
            18..=26 => {
                self.hw.config_si(hw::CONFIG3, 0x04, grande);
                self.hw.config_si(hw::CONFIG4, 0x02, grande);
            }
            28 => self.hw.config_si(hw::CONFIG3, 0x04, grande),
            31..=33 => {
                r.escribir8(hw::MAX_TX_PACKET, if grande { 0x24 } else { 0x3f });
                self.hw.config_si(hw::CONFIG3, 0x04, grande);
                self.hw.config_si(hw::CONFIG4, 0x01, grande);
            }
            _ => {}
        }
        self.hw.cerrar_config();
        // Los de esta época no dan abasto con peticiones de lectura de 4 KiB.
        if (17..=26).contains(&v) {
            self.pedir_lectura(if grande { 2 } else { 5 });
        }
    }

    /// `codigo`: el campo MRRS de Device Control (2 = 512 B, 5 = 4096 B).
    fn pedir_lectura(&self, codigo: u16) {
        let caps = controlador::pci::Capacidades::de(&self.aparato);
        if let Ok(Some(c)) = caps.buscar(controlador::pci::capacidades::id::PCIE)
            && let Ok(v) = caps.leer16(c + 8)
        {
            let _ = caps.escribir16(c + 8, (v & !(7 << 12)) | codigo << 12);
        }
    }

    /// El ajuste del PHY y la negociación: al arrancar y tras dormir.
    pub(crate) fn ajustar_phy(&mut self) {
        let mut notas = Vec::new();
        if !phy::reiniciar(&self.hw) {
            notas.push(String::from("el PHY no salió del reinicio"));
        }
        self.hw.phy_escribir(0x1f, 0);
        {
            let mut p = Phy { hw: &self.hw, firmware: self.programa.as_ref(), notas: &mut notas };
            (self.hw.version.phy)(&mut p);
        }
        for n in notas {
            self.diario.anotar(n);
        }
        if self.v() <= 6 {
            self.hw.r.escribir8(0x82, 0x01);
        }
        phy::negociar(&self.hw, self.hw.version.admite, self.negociar);
    }

    pub(crate) fn reiniciar_chip(&mut self) {
        self.cuenta.reinicios = self.cuenta.reinicios.wrapping_add(1);
        self.detener();
        self.marcha();
    }

    // --- Recepción y filtros ----------------------------------------------------

    fn aplicar_filtro(&self) {
        let v = self.v();
        let f = &self.filtro;
        let mut acepta = ACEPTA_MIA | ACEPTA_DIFUSION;
        let mut mc = [0u32; 2];
        // Sin sitio para otras direcciones propias: con ellas se recibe todo.
        if f.promiscuo || !f.direcciones.is_empty() {
            acepta |= ACEPTA_TODO | ACEPTA_MULTI;
            mc = [u32::MAX; 2];
        } else if f.todos_los_grupos || (v == 35 && !f.grupos.is_empty()) {
            acepta |= ACEPTA_MULTI;
            mc = [u32::MAX; 2];
        } else if !f.grupos.is_empty() {
            acepta |= ACEPTA_MULTI;
            for g in &f.grupos {
                let bit = crc_ethernet(g) >> 26;
                mc[(bit >> 5) as usize & 1] |= 1 << (bit & 31);
            }
            if v > 6 {
                mc = [mc[1].swap_bytes(), mc[0].swap_bytes()];
            }
        }
        self.hw.r.escribir32(hw::MAR0 + 4, mc[1]);
        self.hw.r.escribir32(hw::MAR0, mc[0]);
        self.hw.r.cambiar32(hw::RX_CONFIG, 0x3f, acepta);
    }

    /// Recoge de todas las colas hasta `TANDA` tramas y avisa si queda más.
    fn recibir(&mut self, novedades: &mut Novedades) {
        let quitar = self.vlans.is_some();
        let por_cola = TANDA / self.rx.len().max(1);
        let mut queda = false;
        for (i, q) in self.rx.iter_mut().enumerate() {
            q.recoger(por_cola, quitar, i as u16, &mut self.errores_rx, &mut novedades.tramas);
            queda |= q.pendiente();
        }
        if let Some(vlans) = &self.vlans {
            let antes = novedades.tramas.len();
            novedades.tramas.retain(|t| t.vlan.is_none_or(|e| vlans.contains(&(e & 0x0fff))));
            self.cuenta.rx_vlan_ajena = self.cuenta.rx_vlan_ajena.wrapping_add((antes - novedades.tramas.len()) as u64);
        }
        for t in &novedades.tramas {
            self.cuenta.rx_tramas = self.cuenta.rx_tramas.wrapping_add(1);
            self.cuenta.rx_bytes = self.cuenta.rx_bytes.wrapping_add(t.datos.len() as u64);
        }
        if queda && self.avisos.avisar(AVISO_SEGUIR, [0; 4]).is_err() {
            self.diario.anotar("no se pudo avisar para seguir recibiendo");
        }
    }

    fn recoger_envios(&mut self) {
        let e = self.envio.recoger();
        self.cuenta.tx_tramas = self.cuenta.tx_tramas.wrapping_add(e.tramas);
        self.cuenta.tx_bytes = self.cuenta.tx_bytes.wrapping_add(e.bytes);
    }

    fn tocar_puerta(&self) {
        if self.hw.es_125() {
            self.hw.r.escribir16(hw::TX_POLL_125, 1);
        } else {
            self.hw.r.escribir8(hw::TX_POLL, 0x40);
        }
    }

    /// El envío grande: desde el 8168h, salvo el 8125A, y sin tramas grandes.
    fn segmenta(&self) -> u32 {
        if self.v() >= 46 && self.v() != 61 && self.mtu <= 1500 { MAXIMO_GRANDE } else { 0 }
    }

    fn descriptor_v1(&self) -> bool {
        matches!(self.v(), 2..=6 | 10..=17)
    }

    /// Los bits que piden al chip la suma; `None` si hay que hacerla aquí.
    fn suma_en_chip(&self, s: &SumaEnvio, largo: usize) -> Option<Opciones> {
        let v = self.v();
        let udp = s.protocolo == 17;
        if largo < 60 || (self.mtu > 1500 && v > 6) || (udp && (61..=63).contains(&v) && largo < 175) {
            return None;
        }
        if self.descriptor_v1() {
            (!s.ipv6).then(|| Opciones { uno: 1 << 18 | if udp { 1 << 17 } else { 1 << 16 }, dos: 0 })
        } else {
            let desde = u32::from(s.desde);
            (desde <= 0x3ff).then(|| Opciones {
                uno: 0,
                dos: if s.ipv6 { 1 << 28 } else { 1 << 29 } | if udp { 1 << 31 } else { 1 << 30 } | desde << 18,
            })
        }
    }

    fn preparar_envio(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        let datos = envio.datos;
        let segmentar = envio.segmentar.filter(|&m| usize::from(m) + 54 < datos.len());
        let maximo = match segmentar {
            Some(_) => self.segmenta() as usize,
            None => usize::from(self.mtu) + 14 + if envio.vlan.is_none() { 4 } else { 0 },
        };
        if maximo == 0 {
            return Err(ErrorTx::NoSoportado);
        }
        if datos.len() < 14 || datos.len() > maximo {
            return Err(ErrorTx::Medida);
        }
        let mut copia: Option<Vec<u8>> = None;
        let mut o = Opciones::default();
        if let Some(mss) = segmentar {
            let s = envio.suma.ok_or(ErrorTx::NoSoportado)?;
            if s.protocolo != 6 || mss == 0 || mss > 0x7ff {
                return Err(ErrorTx::NoSoportado);
            }
            if self.descriptor_v1() {
                o = Opciones::grande_v1(mss);
            } else {
                if s.desde > 0x7f {
                    return Err(ErrorTx::NoSoportado);
                }
                o.uno = if s.ipv6 { 1 << 25 } else { 1 << 26 } | u32::from(s.desde) << 18;
                o.dos = u32::from(mss) << 18;
                if s.ipv6 {
                    copia = Some(seudocabecera_sin_largo(datos, &s).ok_or(ErrorTx::Medida)?);
                }
            }
        } else if let Some(s) = envio.suma {
            match self.suma_en_chip(&s, datos.len()) {
                Some(bits) => o = bits,
                None => copia = Some(sumar_aqui(datos, &s).ok_or(ErrorTx::Medida)?),
            }
        }
        if let Some(e) = envio.vlan {
            o.dos |= 1 << 17 | u32::from(e.swap_bytes());
        }
        let mut largo = 60;
        if (61..=63).contains(&self.v()) {
            largo = largo.max(relleno_ptp(datos));
        }
        if copia.as_deref().unwrap_or(datos).len() < largo {
            let mut c = copia.unwrap_or_else(|| datos.to_vec());
            c.resize(largo, 0);
            copia = Some(c);
        }
        if !self.envio.poner(copia.as_deref().unwrap_or(datos), o) {
            self.cuenta.llenos = self.cuenta.llenos.wrapping_add(1);
            return Err(ErrorTx::ColaLlena);
        }
        Ok(())
    }

    /// Vuelca los contadores del chip; `false` si no contestó.
    fn volcar_contadores(&self) -> bool {
        if self.suspendido || self.ausente || self.hw.r.leer8(hw::CHIP_CMD) & hw::CMD_RX == 0 {
            return false;
        }
        let bus = self.conteo.bus();
        let r = &self.hw.r;
        r.escribir32(hw::CONTADORES_ALTO, (bus >> 32) as u32);
        r.asentar(hw::CONTADORES_ALTO);
        r.escribir32(hw::CONTADORES_BAJO, bus as u32);
        r.escribir32(hw::CONTADORES_BAJO, bus as u32 | 0x8);
        self.hw.esperar("volcado de contadores", 10_000, || r.leer32(hw::CONTADORES_BAJO) & 0x9 == 0)
    }
}

/// Los 8125A y 8125B se atoran con un PTP (UDP a 319 o 320) de menos de 47
/// bytes desde la cabecera UDP: hay que alargarlo hasta ahí. 0 si no es uno.
fn relleno_ptp(datos: &[u8]) -> usize {
    const MINIMO: usize = 47;
    let udp = || -> Option<usize> {
        let l3 = if datos.get(12..14)? == [0x81, 0x00] { 18 } else { 14 };
        let l4 = match datos.get(l3 - 2..l3)? {
            [0x08, 0x00] if *datos.get(l3 + 9)? == 17 => l3 + usize::from(*datos.get(l3)? & 0x0f) * 4,
            [0x86, 0xdd] if *datos.get(l3 + 6)? == 17 => l3 + 40,
            _ => return None,
        };
        let destino = datos.get(l4 + 2..l4 + 4)?;
        matches!(u16::from_be_bytes([destino[0], destino[1]]), 319 | 320).then_some(l4)
    };
    match udp() {
        Some(l4) if datos.len().saturating_sub(l4) < MINIMO => l4 + MINIMO,
        _ => 0,
    }
}

/// Para partir TCP sobre IPv6 el chip pide el largo 0 en la cabecera y en la
/// seudocabecera.
fn seudocabecera_sin_largo(datos: &[u8], s: &SumaEnvio) -> Option<Vec<u8>> {
    let l3 = if datos.get(12..14)? == [0x81, 0x00] { 18 } else { 14 };
    let mut c = datos.to_vec();
    let suma = doblar(sumar(6, c.get(l3 + 8..l3 + 40)?));
    c.get_mut(l3 + 4..l3 + 6)?.fill(0);
    let lugar = usize::from(s.lugar);
    c.get_mut(lugar..lugar.checked_add(2)?)?.copy_from_slice(&suma.to_be_bytes());
    Some(c)
}

impl Comun for Realtek {
    fn describir(&self) -> String {
        let (vencidas, ultima) = self.hw.vencidas();
        let mut t = format!(
            "{} (XID {:03x})\nMAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, MTU {}\n{}\n{} cola(s) de recepción, {} envío(s) en vuelo",
            self.hw.version.nombre,
            version::xid(self.hw.r.leer32(hw::TX_CONFIG)),
            self.mac[0],
            self.mac[1],
            self.mac[2],
            self.mac[3],
            self.mac[4],
            self.mac[5],
            self.mtu,
            self.enlace.texto(),
            self.rx.len(),
            self.envio.en_vuelo(),
        );
        match (self.hw.version.firmware, &self.programa) {
            (Some(_), Some(p)) => t.push_str(&format!("\nfirmware {} ({})", p.nombre, p.version)),
            (Some(n), None) => t.push_str(&format!("\nfalta el firmware {}", n)),
            _ => {}
        }
        if vencidas != 0 {
            t.push_str(&format!("\n{} espera(s) vencida(s); la última: {}", vencidas, ultima));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.dormir()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.despertar_chip()
    }
}

impl ControladorRed for Realtek {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.hw.version.nombre)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.hw.ausente() {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        // Un envío que no avanza con enlace es un chip colgado.
        self.recoger_envios();
        if self.envio.en_vuelo() != 0 && self.enlace.arriba && self.parado.1 == self.cuenta.tx_tramas {
            self.parado.0 += 1;
            if self.parado.0 >= PLAZO_COLGADO {
                self.diario.avisar(format!("el envío no avanza desde hace {} s: se reinicia el chip", PLAZO_COLGADO));
                self.reiniciar_chip();
            }
        } else {
            self.parado = (0, self.cuenta.tx_tramas);
        }
        self.leer_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        let multi = self.multicola();
        let es_vector = self.vectores.as_ref().is_some_and(|v| numero < v.cantidad());
        let estado = if multi {
            // Solo el vector que llegó (todos si no viene de una interrupción).
            let bits = if es_vector { 1u32 << numero.min(31) } else { u32::MAX };
            let estado = self.hw.r.leer32(hw::ISR_VEC) & bits;
            if estado == u32::MAX {
                self.ausente = true;
                return novedades;
            }
            self.hw.r.escribir32(hw::IMR_VEC_BORRAR, estado);
            self.hw.r.escribir32(hw::ISR_VEC, estado);
            let enlace = self.hw.version.rss.is_some_and(|r| estado & (1 << r.bit_enlace) != 0);
            if enlace { INT_ENLACE } else { 0 }
        } else if self.hw.es_125() {
            self.hw.r.escribir32(hw::INTR_MASK_125, 0);
            let e = self.hw.r.leer32(hw::INTR_STATUS_125);
            if e == u32::MAX {
                self.ausente = true;
                return novedades;
            }
            self.hw.r.escribir32(hw::INTR_STATUS_125, e);
            e
        } else {
            self.hw.r.escribir16(hw::INTR_MASK, 0);
            let e = self.hw.r.leer16(hw::INTR_STATUS);
            if e == u16::MAX {
                self.ausente = true;
                return novedades;
            }
            self.hw.r.escribir16(hw::INTR_STATUS, e);
            u32::from(e)
        };
        self.cuenta.interrupciones = self.cuenta.interrupciones.wrapping_add(1);
        self.recoger_envios();
        self.recibir(&mut novedades);
        // Los posteriores al 8169sc encienden este bit sin que pase nada.
        if estado & INT_SISTEMA != 0 && self.v() <= 6 {
            self.cuenta.errores_sistema = self.cuenta.errores_sistema.wrapping_add(1);
            self.reiniciar_chip();
        }
        if estado & INT_ENLACE != 0 {
            novedades.enlace = self.leer_enlace();
        }
        self.encender_irq();
        if es_vector && let Some(v) = &self.vectores {
            let _ = v.confirmar(numero);
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if envio.cola != 0 {
            return Err(ErrorTx::NoSoportado);
        }
        self.recoger_envios();
        self.preparar_envio(envio)?;
        self.tocar_puerta();
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: self.mtu_tope(),
            colas_envio: 1,
            colas_recepcion: self.rx.len() as u16,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: self.segmenta(),
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.hw.version.admite,
            despierta_magico: true,
            despierta_enlace: true,
        }
    }

    fn contadores(&self) -> Contadores {
        let c = &self.cuenta;
        let e = &self.errores_rx;
        let mut s = Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: e.errores,
            rx_perdidas: 0,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: 0,
            interrupciones: c.interrupciones,
            otros: vec![
                (String::from("rx CRC"), e.crc),
                (String::from("rx cortas"), e.cortas),
                (String::from("rx partidas"), e.partidas),
                (String::from("rx de otra VLAN"), c.rx_vlan_ajena),
                (String::from("cola de envío llena"), c.llenos),
                (String::from("reinicios del chip"), c.reinicios),
                (String::from("errores de sistema"), c.errores_sistema),
            ],
        };
        if self.volcar_contadores() {
            controlador::pci::dma::recoger();
            let t = &self.conteo;
            let dos = |d: usize| u64::from(t.leer32(d & !3) >> ((d & 2) * 8) & 0xffff);
            s.tx_errores = t.leer64(16);
            s.rx_perdidas = dos(28);
            s.otros.extend([
                (String::from("chip: tramas enviadas"), t.leer64(0)),
                (String::from("chip: tramas recibidas"), t.leer64(8)),
                (String::from("chip: errores de recepción"), u64::from(t.leer32(24))),
                (String::from("chip: errores de alineación"), dos(30)),
                (String::from("chip: una colisión"), u64::from(t.leer32(32))),
                (String::from("chip: varias colisiones"), u64::from(t.leer32(36))),
                (String::from("chip: envíos abortados"), dos(60)),
                (String::from("chip: envíos sin datos a tiempo"), dos(62)),
            ]);
        }
        s
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !mac_valida(mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "la dirección MAC es de grupo o ceros"));
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        self.mac = mac;
        self.escribir_mac();
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let tope = self.mtu_tope();
        if mtu < 68 || mtu > tope {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no cabe entre 68 y {}", mtu, tope)));
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        let forma = match self.hw.version.rss {
            Some(r) if self.multicola() => FormaRx::Rss(r.formato),
            _ => FormaRx::Clasica,
        };
        // Se reserva antes de parar: sin memoria, todo sigue como estaba.
        let nuevas = colas_rx(&self.dma, forma, self.rx.len(), mtu)?;
        self.detener();
        self.rx = nuevas;
        self.mtu = mtu;
        self.marcha();
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        if !self.suspendido {
            self.aplicar_filtro();
        }
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlans: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlans = vlans.map(<[u16]>::to_vec);
        if !self.suspendido {
            self.reiniciar_chip();
        }
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        self.cambiar_negociacion(como)
    }

    fn despertar_con(&mut self, con: Despertar) -> Result<(), Fallo> {
        self.despertar = con;
        Ok(())
    }
}

impl Drop for Realtek {
    fn drop(&mut self) {
        if !self.ausente && !self.suspendido && !self.hw.ausente() {
            self.detener();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}
