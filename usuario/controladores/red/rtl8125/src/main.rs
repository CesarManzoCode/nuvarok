//! Módulo de los Ethernet Realtek de 2,5 a 10 Gbit/s: 8125A/B/BP/CP/D/K,
//! 9151A, 8126A y 8127A. El controlador es el del crate `realtek`; aquí están la
//! tabla de versiones (`versiones.rs`), el MAC (`mac.rs`) y el PHY (`phys.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod mac;
mod phys;
mod versiones;

use alloc::boxed::Box;

use controlador::familias::red::{ControladorRed, Red};
use controlador::modulo::AparatoModulo;
use controlador::pci::Registros;
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-red-rtl8125",
    familia: Red,
    reglas: &[
        Regla::pci(0x10ec, 0x8125),
        Regla::pci(0x10ec, 0x8126),
        Regla::pci(0x10ec, 0x8127),
        Regla::pci(0x10ec, 0x8162),
        Regla::pci(0x10ec, 0x3000),
        Regla::pci(0x10ec, 0x5000),
        Regla::pci(0x10ec, 0x0e10),
        Regla::pci(0x10ec, 0x9151),
    ],
    firmware: &[
        "rtl_nic/rtl8125a-3.fw",
        "rtl_nic/rtl8125b-2.fw",
        "rtl_nic/rtl8125bp-2.fw",
        "rtl_nic/rtl8125cp-1.fw",
        "rtl_nic/rtl8125d-1.fw",
        "rtl_nic/rtl8125d-2.fw",
        "rtl_nic/rtl8125k-1.fw",
        "rtl_nic/rtl8126a-2.fw",
        "rtl_nic/rtl8126a-3.fw",
        "rtl_nic/rtl8127a-1.fw",
        "rtl_nic/rtl9151a-1.fw",
    ],
    iniciar: iniciar,
}

/// El 8127 con caja SFP (ATF) usa un serdes que este módulo no maneja.
fn es_8127_de_fibra(aparato: &biblioteca::Aparato) -> bool {
    let Ok((_, r)) = Registros::primero(aparato, 0x100) else { return false };
    let v = r.leer32(realtek::hw::TX_CONFIG);
    if v == u32::MAX || realtek::version::xid(v) & 0x7cf != 0x6c9 {
        return false;
    }
    realtek::Hw::nuevo(r, &versiones::V80, 0).mac_leer(0xd006) & 0xff == 0x07
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { nombre, aparato, identidad, dato, avisos, firmware, diario, recursos, datos, memorias } = contexto;
    let aparato = aparato.pci()?;
    if es_8127_de_fibra(&aparato) {
        return Err(Fallo::no_soportado("el RTL8127ATF (con fibra SFP): su serdes no está manejado"));
    }
    let contexto = Contexto { nombre, aparato: AparatoModulo::Pci(aparato), identidad, dato, avisos, firmware, diario, recursos, datos, memorias };
    realtek::iniciar(contexto, versiones::TABLA, versiones::EXTENDIDAS)
}
