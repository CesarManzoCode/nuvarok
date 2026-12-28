//! Módulo de los Ethernet Realtek 8169/8110, 8168/8111, 8411 y 810x. Aquí se
//! elige quién maneja el chip y se une con la familia `red`:
//!
//! - El RTL8168h/8111h (`10ec:8168`, XID 540 y 541) lo maneja `rtl8168.rs`, el
//!   camino probado en máquina real.
//! - Las demás versiones las maneja el crate `realtek`, con su tabla
//!   (`versiones.rs`), sus ajustes del MAC (`mac.rs`) y del PHY (`phys.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod mac;
mod phys;
mod rtl8168;
mod versiones;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Novedades, Reanudacion, Red, Trama,
};
use controlador::modulo::AparatoModulo;
use controlador::pci::Registros;
use controlador::{Avisos, Contexto, Fallo, Regla};

use rtl8168::Rtl8168;

controlador::modulo! {
    nombre: "ctl-red-rtl8168",
    familia: Red,
    reglas: &[
        Regla::pci(rtl8168::FABRICANTE, rtl8168::DISPOSITIVO),
        Regla::pci(0x10ec, 0x8169),
        Regla::pci(0x10ec, 0x8167),
        Regla::pci(0x10ec, 0x8161),
        Regla::pci(0x10ec, 0x8136),
        Regla::pci(0x10ec, 0x8129),
        Regla::pci(0x10ec, 0x2502),
        Regla::pci(0x10ec, 0x2600),
        Regla::pci(0x0001, 0x8168),
        Regla::pci(0x10ff, 0x8168),
        Regla::pci(0x1186, 0x4300),
        Regla::pci(0x1186, 0x4302),
        Regla::pci(0x1259, 0xc107),
        Regla::pci(0x16ec, 0x0116),
        Regla::pci(0x1737, 0x1032),
    ],
    firmware: &[
        "rtl_nic/rtl8105e-1.fw",
        "rtl_nic/rtl8106e-1.fw",
        "rtl_nic/rtl8106e-2.fw",
        "rtl_nic/rtl8107e-2.fw",
        "rtl_nic/rtl8168d-1.fw",
        "rtl_nic/rtl8168d-2.fw",
        "rtl_nic/rtl8168e-1.fw",
        "rtl_nic/rtl8168e-2.fw",
        "rtl_nic/rtl8168e-3.fw",
        "rtl_nic/rtl8168f-1.fw",
        "rtl_nic/rtl8168f-2.fw",
        "rtl_nic/rtl8168fp-3.fw",
        "rtl_nic/rtl8168g-2.fw",
        "rtl_nic/rtl8168g-3.fw",
        "rtl_nic/rtl8168h-2.fw",
        "rtl_nic/rtl8402-1.fw",
        "rtl_nic/rtl8411-1.fw",
        "rtl_nic/rtl8411-2.fw",
    ],
    iniciar: iniciar,
}

/// El aviso de la interrupción, el único que usa.
const AVISO_IRQ: u32 = 0;

struct Modulo {
    chip: Rtl8168,
    avisos: Avisos,
}

/// El 8116AF, con fibra, se presenta como un 8168fp y usa un serdes que este
/// módulo no maneja.
fn es_8116_de_fibra(aparato: &biblioteca::Aparato) -> bool {
    let Ok((_, r)) = Registros::primero(aparato, 0x100) else { return false };
    let v = r.leer32(realtek::hw::TX_CONFIG);
    if v == u32::MAX || !matches!(realtek::version::xid(v) & 0x7cf, 0x54a | 0x54b) {
        return false;
    }
    let hw = realtek::Hw::nuevo(r, versiones::FP, 0);
    hw.mac_leer(0xdc00) & 0x78 == 0x30 && hw.mac_leer(0xd006) & 0xff == 0
}

/// Los bits de versión, leyendo `TxConfig` sin tocar nada.
fn leer_xid(aparato: &biblioteca::Aparato) -> Option<u32> {
    let (_, r) = Registros::primero(aparato, 0x100).ok()?;
    let v = r.leer32(realtek::hw::TX_CONFIG);
    (v != u32::MAX).then(|| realtek::version::xid(v))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { nombre, aparato, identidad, dato, avisos, firmware, diario, recursos, datos, memorias } = contexto;
    let aparato = aparato.pci()?;
    let ids = aparato.config_leer(0, 4).map_err(|e| Fallo::sistema("leer los identificadores del aparato", e))? as u32;
    let (fabricante, dispositivo) = (ids as u16, (ids >> 16) as u16);
    // Ese par de identificadores lo comparten otros aparatos de Linksys.
    if fabricante == 0x1737 && aparato.config_leer(0x2e, 2).ok() != Some(0x0024) {
        return Err(Fallo::no_soportado("este aparato de Linksys, que no es su tarjeta Realtek"));
    }
    let probado = (fabricante, dispositivo) == (rtl8168::FABRICANTE, rtl8168::DISPOSITIVO)
        && leer_xid(&aparato).is_none_or(|x| matches!(x & 0x7cf, 0x540 | 0x541));
    if probado {
        let chip = Rtl8168::iniciar(aparato, avisos.puerto(), avisos.clave(AVISO_IRQ)?)?;
        return Ok(Box::new(Modulo { chip, avisos }));
    }
    if es_8116_de_fibra(&aparato) {
        return Err(Fallo::no_soportado("el RTL8116AF (con fibra SFP): su serdes no está manejado"));
    }
    let tabla = if dispositivo == 0x8136 { versiones::CIEN_MEGAS } else { versiones::GIGABIT };
    let contexto = Contexto { nombre, aparato: AparatoModulo::Pci(aparato), identidad, dato, avisos, firmware, diario, recursos, datos, memorias };
    realtek::iniciar(contexto, tabla, &[])
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.chip.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.chip.diario.clone()
    }

    fn ausente(&self) -> bool {
        self.chip.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.chip.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(self.chip.reanudar(self.avisos.puerto())?)
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.chip.mac
    }

    fn chip(&self) -> String {
        String::from(self.chip.version.nombre)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.chip.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.chip.revisar_enlace()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let (tramas, enlace) = self.chip.atender_interrupcion();
        Novedades { tramas: tramas.into_iter().map(Trama::from).collect(), enlace }
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if !envio.es_simple() {
            return Err(ErrorTx::NoSoportado);
        }
        self.chip.enviar(envio.datos)
    }

    fn contadores(&self) -> Contadores {
        let c = &self.chip.contadores;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: u64::from(c.rx_errores) + u64::from(c.rx_fragmentadas),
            rx_perdidas: u64::from(c.rx_fifo),
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: u64::from(c.tx_llenos),
            interrupciones: c.interrupciones,
            otros: Vec::new(),
        }
    }
}
