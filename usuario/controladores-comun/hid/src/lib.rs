//! HID para los controladores de entrada: el descriptor de informes, los usos,
//! la lectura y el armado de informes, las fuerzas (PID) y el controlador que lo
//! junta sobre cualquier transporte (`Transporte`).
//!
//! Un módulo HID solo abre su aparato, saca el descriptor de informes y llama a
//! `ControladorHid::arrancar`. Todo lo que el aparato mande se interpreta por lo
//! que declara su descriptor, no por su marca.
//!
//! Los que no se entienden por su descriptor (mandos con protocolo propio,
//! receptores) implementan `Protocolo` y corren en `Dispositivo`, igual por USB
//! (`usb::Usb`) que por Bluetooth (`bluetooth::Bluetooth`).
//!
//! Lo que llega del aparato es **dato sin confianza**: largos y posiciones se
//! comprueban y el análisis tiene topes.

#![no_std]

extern crate alloc;

pub mod bluetooth;
pub mod controlador_hid;
pub mod descriptor;
pub mod dispositivo;
pub mod fuerza;
pub mod i2c;
pub mod informe;
pub mod interprete;
pub mod luces;
pub mod mapacalor;
pub mod rarezas;
pub mod usb;
pub mod usos;

pub use controlador_hid::{ControladorHid, Llegada, Transporte};
pub use descriptor::{Campo, Coleccion, Descriptor, TipoInforme};
pub use dispositivo::{Dispositivo, Previo, Protocolo};
pub use interprete::Datos;
pub use rarezas::Validez;

/// El transporte y la identidad de un aparato que llega por USB o publicado por
/// Bluetooth, para los módulos con protocolo propio.
pub fn abrir(
    aparato: controlador::AparatoModulo,
    avisos: controlador::Avisos,
) -> Result<(alloc::boxed::Box<dyn Transporte>, Datos), controlador::Fallo> {
    use alloc::boxed::Box;
    match aparato {
        controlador::AparatoModulo::Otro { bus, conexion } if bus == "bluetooth" => {
            let canal = conexion
                .downcast::<biblioteca::Canal>()
                .map_err(|_| controlador::Fallo::protocolo("el aparato Bluetooth no llegó con su canal"))?;
            let b = bluetooth::Bluetooth::abrir(*canal, avisos)?;
            let datos = b.datos();
            Ok((Box::new(b), datos))
        }
        otro => {
            let u = usb::Usb::abrir(otro.usb()?, avisos)?;
            let datos = u.datos();
            Ok((Box::new(u), datos))
        }
    }
}
