//! Módulo de los Attansic/Atheros L1 (Gigabit), L2 (100 Mb) y L1E/L2E. Los tres
//! comparten MAC, PHY, filtros y reinicio; cada uno pone sus anillos (`l1`,
//! `l2`, `l1e`). Fuentes: investigación I-080.

#![no_std]
#![no_main]

extern crate alloc;

mod l1;
mod l1e;
mod l2;
mod regs;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red, Trama,
};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades as Pci, Dma, Registros, Vectores};
use controlador::{Avisos, Con, Contexto, Fallo, Regla, espera};
use ethernet_comun::mii::{self, Mdio};
use ethernet_comun::{Vigia, cabeceras, energia, mac};

use regs::*;

controlador::modulo! {
    nombre: "ctl-red-atl1",
    familia: Red,
    reglas: &[
        Regla::pci(0x1969, 0x1048).dato(L1),
        Regla::pci(0x1969, 0x2048).dato(L2),
        Regla::pci(0x1969, 0x1026).dato(L1E),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const L1: u64 = 1;
const L2: u64 = 2;
const L1E: u64 = 3;

/// Lo que cambia de un chip a otro.
pub trait Motor: Send {
    fn nombre(&self) -> &'static str;
    fn gigabit(&self) -> bool;
    fn capacidades(&self) -> Capacidades;
    /// Máscara de interrupciones en marcha.
    fn mascara(&self) -> u32;
    /// Bits de `ISR` que obligan a reiniciar.
    fn errores(&self) -> u32;
    /// Valor de `ISR` que vuelve a dejar pasar interrupciones.
    fn rearme(&self) -> u32 {
        0
    }
    /// Lo que acompaña a la orden de reinicio.
    fn modo_reinicio(&self) -> u32 {
        0
    }
    fn preparar_phy(&self, regs: &Registros, phy: &mut Phy<'_>) -> Result<(), Fallo>;
    /// Con el chip recién reiniciado: anillos, umbrales y motores de DMA.
    fn programar(&mut self, regs: &Registros, aparato: &Aparato, mtu: usize) -> Result<(), Fallo>;
    /// Los bits de `MAC_CTRL` propios del chip según el enlace.
    fn mac_propio(&self, enlace: EstadoEnlace) -> u32;
    fn cambiar_mtu(&mut self, dma: &Dma, mtu: usize) -> Result<(), Fallo>;
    /// Envíos sin terminar y un valor que cambia cuando la cola avanza.
    fn pendientes(&self) -> (usize, usize);
    fn recoger_envios(&mut self, regs: &Registros);
    fn enviar(&mut self, regs: &Registros, envio: &Envio<'_>, mtu: usize) -> Result<(), ErrorTx>;
    /// Entrega las recibidas; `true` si quedaron por recoger.
    fn recibir(&mut self, regs: &Registros, mtu: usize, tramas: &mut Vec<Trama>, errores: &mut u64) -> bool;
    fn sumar_estadisticas(&mut self, regs: &Registros);
    fn reportar(&self, contadores: &mut Contadores);
    /// Deja el chip esperando el paquete mágico o apagado.
    fn dormir(&mut self, regs: &Registros, despertar: Despertar, enlace: EstadoEnlace) -> Result<(), Fallo>;
}

struct Atl1 {
    regs: Registros,
    motor: Box<dyn Motor>,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    dma: Dma,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    mtu: usize,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    negociar: Negociar,
    despertar: Despertar,
    vigia: Vigia,
    contadores: Contadores,
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(aparato, avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    let revision = Pci::de(&aparato).leer8(8)?;
    Pci::de(&aparato).despertar()?;
    let regs = Registros::bar(&aparato, 0, 0x1900)?;
    if regs.ausente(MAC_CTRL) {
        return Err(Fallo::ausente("leer MAC_CTRL al arrancar"));
    }
    let dma = Dma::nuevo(&aparato, 64)?;
    // Los anillos comparten los 32 bits altos de su dirección.
    let dma32 = Dma::nuevo(&aparato, 32)?;
    let motor: Box<dyn Motor> = match dato {
        L1 => Box::new(l1::L1::nuevo(&dma, &dma32)?),
        L2 => Box::new(l2::L2::nuevo(&dma32)?),
        L1E => Box::new(l1e::L1e::nuevo(&dma32, &regs, revision)?),
        _ => return Err(Fallo::no_soportado("manejar este aparato con el módulo atl1")),
    };
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut chip = Atl1 {
        regs,
        motor,
        vectores: Some(vectores),
        aparato,
        avisos,
        diario: Diario::nuevo("atl1"),
        dma,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        mtu: 1500,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlan: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        vigia: Vigia::default(),
        contadores: Contadores::default(),
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    chip.mac = leer_mac(&chip.regs);
    if !mac::valida(&chip.mac) {
        chip.mac = mac::al_azar();
        diario.avisar(format!("el BIOS no dejó una MAC en el chip: se usa {}", mac::texto(&chip.mac)));
    }
    diario.anotar(format!("{} rev {:#x}: MAC {}", chip.motor.nombre(), revision, mac::texto(&chip.mac)));
    chip.diario = diario;
    chip.parar()?;
    chip.iniciar_phy()?;
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    chip.diario.anotar("anillos programados e interrupciones habilitadas");
    Ok(Box::new(chip))
}

impl Atl1 {
    fn parar(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(IMR, 0);
        r.cambiar32(MAC_CTRL, MAC_TX_EN | MAC_RX_EN, 0);
        r.escribir32(MASTER_CTRL, self.motor.modo_reinicio() | MASTER_SOFT_RST);
        r.asentar(MASTER_CTRL);
        espera::pausa_ms(1);
        espera::bits("que el chip quede quieto tras el reinicio", 20_000, u32::MAX, 0, || r.leer32(IDLE_STATUS))?;
        Ok(())
    }

    fn iniciar_phy(&mut self) -> Result<(), Fallo> {
        let mut phy = Phy(&self.regs);
        self.motor.preparar_phy(&self.regs, &mut phy)?;
        mii::negociar(&mut phy, self.negociar, self.motor.gigabit())?;
        phy.escribir(mii::BMCR, mii::BMCR_REINICIO | mii::BMCR_AUTONEGOCIAR | mii::BMCR_RENEGOCIAR)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.parar()?;
        self.vigia.reiniciar();
        self.regs.escribir32(ISR, u32::MAX);
        poner_mac(&self.regs, self.mac);
        self.motor.programar(&self.regs, &self.aparato, self.mtu)?;
        self.aplicar_mac_ctrl();
        self.regs.escribir32(ISR, 0x3fff_ffff);
        self.regs.escribir32(ISR, 0);
        self.regs.escribir32(IMR, self.motor.mascara());
        self.regs.asentar(IMR);
        Ok(())
    }

    /// Escribe el filtro y `MAC_CTRL` enteros desde lo que se quiere.
    fn aplicar_mac_ctrl(&self) {
        let r = &self.regs;
        let mut tabla = [0u32; 2];
        for g in &self.filtro.grupos {
            let h = mac::crc_be(g);
            tabla[(h >> 31) as usize] |= 1 << ((h >> 26) & 31);
        }
        r.escribir32(RX_HASH_TABLE, tabla[0]);
        r.escribir32(RX_HASH_TABLE + 4, tabla[1]);
        let mut c = MAC_BC_EN | MAC_ADD_CRC | MAC_PAD | MAC_TX_FLOW | MAC_RX_FLOW | 7 << MAC_PRMLEN_SHIFT;
        c |= self.motor.mac_propio(self.enlace);
        if self.filtro.promiscuo || !self.filtro.direcciones.is_empty() {
            c |= MAC_PROMIS;
        }
        if self.filtro.todos_los_grupos {
            c |= MAC_MC_ALL;
        }
        if self.vlan.is_some() {
            c |= MAC_RMV_VLAN;
        }
        if self.enlace.arriba {
            c |= MAC_TX_EN | MAC_RX_EN;
            if self.enlace.duplex == 2 {
                c |= MAC_DUPLX;
            }
        }
        r.escribir32(MAC_CTRL, c);
    }

    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let nuevo = match leer_enlace(&self.regs) {
            Ok(e) => e,
            Err(f) => {
                self.diario.anotar(format!("leer el enlace: {}", f));
                return None;
            }
        };
        if nuevo == self.enlace {
            return None;
        }
        self.enlace = nuevo;
        self.diario.anotar(nuevo.texto());
        if nuevo.arriba {
            self.aplicar_mac_ctrl();
        } else if let Err(f) = self.arrancar() {
            self.diario.avisar(format!("reiniciar al caer el enlace: {}", f));
        }
        Some(nuevo)
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.tx_errores += self.motor.pendientes().0 as u64;
        self.diario.avisar(format!("{}: se reinicia el chip", motivo));
        if let Err(f) = self.arrancar() {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
    }
}

impl Drop for Atl1 {
    fn drop(&mut self) {
        if !self.ausente {
            let _ = self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Comun for Atl1 {
    fn describir(&self) -> String {
        format!(
            "{}\nMAC {}; {}; MTU {}\ninterrupción {}; MAC_CTRL {:#010x}, ISR {:#010x}, IDLE {:#x}\nenvíos en cola {}; reinicios {}\n",
            self.motor.nombre(),
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.regs.leer32(MAC_CTRL),
            self.regs.leer32(ISR),
            self.regs.leer32(IDLE_STATUS),
            self.motor.pendientes().0,
            self.reinicios,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.suspendido = true;
        if self.ausente {
            return notas;
        }
        if let Err(f) = self.parar() {
            notas.push(format!("parar antes de dormir: {}", f));
        }
        let _ = self.aparato.bus_maestro(false);
        if let Err(f) = self.motor.dormir(&self.regs, self.despertar, self.enlace) {
            notas.push(format!("preparar el chip para dormir: {}", f));
        }
        if self.despertar.magico || self.despertar.enlace {
            match energia::pme(&Pci::de(&self.aparato), true) {
                Ok(()) => notas.push(String::from("despertar por red armado")),
                Err(f) => notas.push(format!("despertar por red: {}", f)),
            }
        }
        notas.push(String::from("colas paradas y bus maestro apagado"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.motor.pendientes().0;
        Pci::de(&self.aparato).despertar()?;
        if self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let _ = energia::pme(&Pci::de(&self.aparato), false);
        self.vectores = None;
        self.vectores = Some(pedir_vectores(&self.aparato, &self.avisos)?);
        self.enlace = EstadoEnlace::default();
        self.regs.escribir32(WOL_CTRL, 0);
        self.parar()?;
        self.iniciar_phy()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        self.arrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip reiniciado y vuelto a programar")] })
    }
}

impl ControladorRed for Atl1 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.motor.nombre())
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        self.motor.sumar_estadisticas(&self.regs);
        self.motor.recoger_envios(&self.regs);
        let (pendientes, marca) = self.motor.pendientes();
        if self.enlace.arriba && self.vigia.colgado(pendientes, marca) {
            self.reiniciar("la cola de envío no avanza hace 5 s");
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        let estado = self.regs.leer32(ISR);
        if estado == u32::MAX && self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            return novedades;
        }
        self.contadores.interrupciones += 1;
        if estado & ISR_GPHY != 0 {
            let _ = Phy(&self.regs).leer(PHY_ISR);
        }
        self.regs.escribir32(ISR, (estado & !ISR_DIS_INT) | ISR_DIS_INT);
        if estado & ISR_GPHY != 0 {
            novedades.enlace = self.mirar_enlace();
        }
        if estado & ISR_SMB != 0 {
            self.motor.sumar_estadisticas(&self.regs);
        }
        self.motor.recoger_envios(&self.regs);
        let quedan = self.motor.recibir(&self.regs, self.mtu, &mut novedades.tramas, &mut self.contadores.rx_errores);
        if let Some(lista) = &self.vlan {
            novedades.tramas.retain(|t| t.vlan.is_none_or(|v| lista.contains(&(v & 0xfff))));
        }
        for t in &novedades.tramas {
            self.contadores.rx_tramas += 1;
            self.contadores.rx_bytes += t.datos.len() as u64;
        }
        if estado & self.motor.errores() != 0 {
            self.reiniciar(&format!("error del chip (ISR {:#010x})", estado));
        }
        self.regs.escribir32(ISR, self.motor.rearme());
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
        if quedan {
            let _ = self.avisos.avisar(0, [0; 4]);
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if envio.cola != 0 || !cabeceras::envio_coherente(envio) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 0xffff } else { self.mtu + 18 };
        if n < 14 || n > maximo {
            return Err(ErrorTx::Medida);
        }
        self.motor.recoger_envios(&self.regs);
        self.motor.enviar(&self.regs, envio, self.mtu)?;
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += n as u64;
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        self.motor.capacidades()
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        self.motor.reportar(&mut c);
        c.otros.push((String::from("reinicios"), self.reinicios));
        c
    }

    fn fijar_mac(&mut self, m: [u8; 6]) -> Result<(), Fallo> {
        if !mac::valida(&m) {
            return Err(Fallo::no_soportado("usar como propia una dirección de grupo o vacía"));
        }
        self.mac = m;
        poner_mac(&self.regs, m);
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let mtu = usize::from(mtu);
        if !(68..=usize::from(self.motor.capacidades().mtu_maximo)).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        self.parar()?;
        self.motor.cambiar_mtu(&self.dma, mtu)?;
        self.mtu = mtu;
        self.arrancar()
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.aplicar_mac_ctrl();
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(|v| v.to_vec());
        self.aplicar_mac_ctrl();
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(&self.regs), como, self.motor.gigabit())?;
        self.negociar = como;
        Ok(())
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        let cap = self.motor.capacidades();
        if que.enlace && !cap.despierta_enlace || que.magico && !cap.despierta_magico {
            return Err(Fallo::no_soportado("ese modo de despertar en este chip"));
        }
        self.despertar = que;
        Ok(())
    }
}
