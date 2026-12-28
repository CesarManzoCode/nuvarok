//! Teclados, ratones, mandos y demás aparatos HID por Bluetooth que no tienen
//! módulo propio. El servicio `bluetooth` habla con ellos (HIDP o GATT) y los
//! publica; aquí se les pone el controlador HID común, que entiende cualquiera
//! por su descriptor.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::familias::entrada::ControladorEntrada;
use controlador::familias::entrada::Entrada;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use hid::{ControladorHid, Datos};

controlador::modulo! {
    nombre: "ctl-entrada-bluetooth",
    familia: Entrada,
    // Con comodín puntúa menos que las reglas de los módulos de una marca.
    reglas: &[Regla::otro("bluetooth", "hid:*")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::no_soportado("lo entregado no es un aparato de Bluetooth"));
    };
    let canal = conexion
        .downcast::<biblioteca::Canal>()
        .map_err(|_| Fallo::protocolo("el aparato Bluetooth no llegó con su canal"))?;
    let b = hid::bluetooth::Bluetooth::abrir(*canal, avisos)?;
    let (datos, descriptor): (Datos, Vec<u8>) = (b.datos(), b.descriptor_de_informes().into());
    ControladorHid::arrancar(b, &descriptor, datos, diario)
}
