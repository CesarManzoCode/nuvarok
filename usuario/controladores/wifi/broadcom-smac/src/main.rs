//! Módulo de las Wi-Fi de Broadcom con la radio gobernada por el equipo
//! (SoftMAC): las de `brcmsmac` (BCM4313, 43224, 43225) y las antiguas de fase
//! G, N y LP.
//!
//! Todavía no maneja la radio: la puesta en marcha de su capa física no está
//! escrita. Reconoce la tarjeta, lee lo que dice de sí misma, comprueba su
//! firmware y lo cuenta todo al fallar.

#![no_std]
#![no_main]

extern crate alloc;

mod firmware;
mod sonda;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

/// `dato` de cada regla: de quién es el firmware.
const PROPIO: u64 = 1;
const APARTE: u64 = 0;

const BRCM: u16 = 0x14e4;

controlador::modulo! {
    nombre: "ctl-wifi-broadcom-smac",
    familia: Wifi,
    reglas: &[
        Regla::pci(BRCM, 0x4727).dato(PROPIO),
        Regla::pci(BRCM, 0x4313).dato(PROPIO),
        Regla::pci(BRCM, 0x4353).dato(PROPIO),
        Regla::pci(BRCM, 0x0576).dato(PROPIO),
        Regla::pci(BRCM, 0x4357).dato(PROPIO),
        Regla::pci(BRCM, 43224).dato(PROPIO),
        Regla::pci(BRCM, 0x4301).dato(APARTE),
        Regla::pci(BRCM, 0x4306).dato(APARTE),
        Regla::pci(BRCM, 0x4307).dato(APARTE),
        Regla::pci(BRCM, 0x4311).dato(APARTE),
        Regla::pci(BRCM, 0x4312).dato(APARTE),
        Regla::pci(BRCM, 0x4315).dato(APARTE),
        Regla::pci(BRCM, 0x4318).dato(APARTE),
        Regla::pci(BRCM, 0x4319).dato(APARTE),
        Regla::pci(BRCM, 0x4320).dato(APARTE),
        Regla::pci(BRCM, 0x4321).dato(APARTE),
        Regla::pci(BRCM, 0x4322).dato(APARTE),
        Regla::pci(BRCM, 43222).dato(APARTE),
        Regla::pci(BRCM, 0x4324).dato(APARTE),
        Regla::pci(BRCM, 0x4325).dato(APARTE),
        Regla::pci(BRCM, 0x4328).dato(APARTE),
        Regla::pci(BRCM, 0x4329).dato(APARTE),
        Regla::pci(BRCM, 0x432b).dato(APARTE),
        Regla::pci(BRCM, 0x432c).dato(APARTE),
        Regla::pci(BRCM, 0x4350).dato(APARTE),
        Regla::pci(BRCM, 0x4351).dato(APARTE),
    ],
    firmware: &["brcm/bcm43xx-0.fw", "brcm/bcm43xx_hdr-0.fw", "b43/*.fw"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, firmware, mut diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("Broadcom SoftMAC solo va por PCI y PCIe"));
    };
    let visto = sonda::mirar(aparato, &mut diario)?;
    let nombres = if dato == PROPIO { firmware::de_brcmsmac() } else { firmware::de_b43(&visto) };
    let mut faltan: Vec<String> = Vec::new();
    for n in &nombres {
        if firmware.leer(n).is_err() {
            faltan.push(n.clone());
        }
    }
    let del_firmware = match (nombres.is_empty(), faltan.is_empty()) {
        (true, _) => String::from("no se sabe qué firmware pide esta revisión"),
        (false, true) => String::from("su firmware está"),
        (false, false) => format!("además falta el firmware: {}", faltan.join(", ")),
    };
    Err(Fallo::no_soportado(&format!(
        "{}: la puesta en marcha de la radio de este chip no está escrita; {del_firmware}",
        visto.contar()
    )))
}
