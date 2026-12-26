//! Los Bluetooth de Intel: de Wilkins Peak a Blazar y Scorpius. Los de ROM
//! reciben un parche `.bseq`; los demás arrancan en un cargador que solo acepta
//! firmware firmado (`.sfi`) y después se ajustan con `.ddc`. Por USB y, desde
//! BlazarI, por PCIe.

#![no_std]
#![no_main]

extern crate alloc;

mod carga;
mod chip;
mod pcie;
mod reglas;
mod version;

use alloc::boxed::Box;
use alloc::format;

use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::vigilado::{Vigia, Vigilado, Vigilia};
use bluetooth_transporte::Adaptador;
use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth, TipoHci};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-bluetooth-intel",
    familia: Bluetooth,
    reglas: crate::reglas::LISTA,
    firmware: &["intel/ibt-*"],
    iniciar: iniciar,
}

/// El suceso de excepción: el firmware dice que falló antes de reiniciarse.
fn vigia() -> Vigia {
    Box::new(|p| match (p.tipo, p.datos.as_slice()) {
        // Tras el código de fabricante, el volcado son campos con su clase.
        (TipoHci::Evento, [0xff, _, 0x87, 0x80, 0x03, clase, _, valor, ..]) if *clase == 1 => {
            let que = match valor {
                0 => "del sistema",
                1 => "fatal",
                2 => "de depuración",
                0xde => "de prueba",
                _ => "sin clase conocida",
            };
            Vigilia::Averia(format!("el firmware Intel avisó de una excepción {que}: {:02x?}", p.datos))
        }
        (TipoHci::Evento, [0xff, _, 0x87, 0x80, 0x03, ..]) => Vigilia::Consumir,
        _ => Vigilia::Pasa,
    })
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, dato, .. } = contexto;
    match aparato {
        AparatoModulo::Usb(aparato) => {
            let reiniciar_antes = dato == reglas::CON_REINICIO_PREVIO;
            let adaptador = Adaptador::nuevo(
                Vigilado::nuevo(Usb::abrir(aparato, avisos)?, vigia()),
                diario,
                Box::new(move |e: &mut Vigilado<Usb>, d: &mut Diario| chip::preparar(e, d, &firmware, reiniciar_antes)),
            )?;
            Ok(Box::new(adaptador))
        }
        AparatoModulo::Pci(aparato) => {
            let adaptador = Adaptador::nuevo(
                Vigilado::nuevo(pcie::Pcie::abrir(aparato, avisos, u16::try_from(dato).unwrap_or(0))?, vigia()),
                diario,
                Box::new(move |e: &mut Vigilado<pcie::Pcie>, d: &mut Diario| chip::preparar(e, d, &firmware, false)),
            )?;
            Ok(Box::new(adaptador))
        }
        otro => Err(Fallo::no_soportado(&format!("un Intel colgado de {}", otro.bus()))),
    }
}
