//! HID++ de Logitech: los receptores Unifying, Bolt, Lightspeed y Nano y los
//! aparatos directos por Bluetooth o por cable. Emparejar, batería, resolución,
//! SmartShift, rueda de alta resolución y botones de más. Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

mod emparejar;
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
/// Aparato HID++ conectado por su cable.
const CABLE: u64 = 3;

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
        // Nano.
        Regla::usb(0x046d, 0xc518).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc51a).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc51b).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc521).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc525).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc526).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc52e).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc52f).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc531).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc534).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc535).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        Regla::usb(0x046d, 0xc537).interfaz_usb(3, 0, 0).dato(RECEPTOR),
        // Ratones y teclados HID++ 2.0 por cable (0xc07d a 0xc094 y 0xc32b a 0xc344).
        Regla::usb(0x046d, 0xc07d).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc07e).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc07f).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc080).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc081).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc082).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc083).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc084).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc085).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc086).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc087).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc088).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc089).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08a).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08b).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08c).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08d).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08e).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc08f).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc090).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc091).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc092).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc093).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc094).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc32b).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc32c).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc32d).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc32e).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc32f).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc330).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc331).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc332).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc333).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc334).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc335).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc336).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc337).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc338).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc339).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33a).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33b).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33c).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33d).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33e).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc33f).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc340).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc341).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc342).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc343).interfaz_usb(3, 0, 0).dato(CABLE),
        Regla::usb(0x046d, 0xc344).interfaz_usb(3, 0, 0).dato(CABLE),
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
    let directo = dato == DIRECTO || dato == CABLE;
    let informe = if directo { LARGO } else { CORTO };
    if descriptor.largo(TipoInforme::Salida, informe).is_none() {
        return Err(Fallo::no_soportado("esta interfaz no habla HID++"));
    }
    // Los aparatos directos mandan además su entrada corriente.
    let interprete = directo.then(|| Interprete::nuevo(descriptor, datos.clone()));
    Dispositivo::arrancar(transporte, Logitech::nuevo(datos, interprete), MAYOR, diario)
}
