//! Módulo genérico de la clase USB de Bluetooth (E0/01/01): sirve a todo
//! adaptador que hable HCI sin que haya que subirle nada. Los chips que
//! necesitan firmware tienen su propio módulo, cuyas reglas por fabricante y
//! producto pesan más que esta.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;

use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::{Adaptador, Preparado, reiniciar_y_leer_version};
use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-bluetooth-usb",
    familia: Bluetooth,
    reglas: &[
        // Un adaptador suelto dice su clase en el aparato; uno compuesto, en la
        // interfaz.
        Regla::usb_interfaz(0xe0, 0x01, 0x01),
        Regla::usb_aparato(0xe0, 0x01, 0x01),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let enlace = Usb::abrir(aparato.usb()?, avisos)?;
    let adaptador = Adaptador::nuevo(
        enlace,
        diario,
        Box::new(|enlace: &mut Usb, diario| {
            let v = reiniciar_y_leer_version(enlace)?;
            diario.anotar(format!(
                "HCI {} rev {:#06x}, LMP {} rev {:#06x}, fabricante {:#06x}",
                v.hci, v.revision, v.lmp, v.subversion, v.fabricante
            ));
            Ok(Preparado {
                chip: format!("Bluetooth {} (fabricante {:#06x})", v.bluetooth(), v.fabricante),
                ajustes: alloc::vec::Vec::new(),
            })
        }),
    )?;
    Ok(Box::new(adaptador))
}
