//! HID++ de Logitech: los receptores Unifying, Bolt y Lightspeed y los
//! aparatos directos por Bluetooth. Batería, resolución, rueda de alta
//! resolución y botones de más. Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

mod hidpp;
mod sondeo;

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use hid::interprete::Interprete;
use hid::{Datos, Descriptor, Dispositivo, TipoInforme, Transporte};

use crate::hidpp::{CORTO, LARGO, Logitech};

const RECEPTOR: u64 = 1;
const DIRECTO: u64 = 2;

const MAYOR: usize = 64;

controlador::modulo! {
    nombre: "ctl-entrada-logitech",
    familia: Entrada,
    reglas: &[
        // Unifying.
        Regla::usb(0x046d, 0xc52b).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc532).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        // Bolt.
        Regla::usb(0x046d, 0xc548).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        // Lightspeed y PowerPlay.
        Regla::usb(0x046d, 0xc539).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc53a).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc53d).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc53f).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc541).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc545).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc547).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc54d).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::otro("bluetooth", "hid:046d:b*").dato(DIRECTO),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let (transporte, datos, descriptor): (Box<dyn Transporte>, Datos, Vec<u8>) = match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == "bluetooth" => {
            let canal = conexion
                .downcast::<biblioteca::Canal>()
                .map_err(|_| Fallo::protocolo("el aparato Bluetooth no llegó con su canal"))?;
            let b = hid::bluetooth::Bluetooth::abrir(*canal, avisos)?;
            let (datos, descriptor) = (b.datos(), b.descriptor_de_informes().into());
            (Box::new(b), datos, descriptor)
        }
        otro => {
            let usb = hid::usb::Usb::abrir(otro.usb()?, avisos)?;
            let (datos, descriptor) = (usb.datos(), usb.descriptor_de_informes()?);
            (Box::new(usb), datos, descriptor)
        }
    };
    let descriptor = Descriptor::analizar(&descriptor)?;
    let directo = dato == DIRECTO;
    let informe = if directo { LARGO } else { CORTO };
    if descriptor.largo(TipoInforme::Salida, informe).is_none() {
        return Err(Fallo::no_soportado("esta interfaz no habla HID++"));
    }
    // Los aparatos directos mandan además su entrada corriente.
    let interprete = directo.then(|| Interprete::nuevo(descriptor, datos.clone()));
    Dispositivo::arrancar(transporte, Logitech::nuevo(datos, interprete), MAYOR, diario)
}
