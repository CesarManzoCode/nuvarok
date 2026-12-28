//! La tarjeta de sonido de un aparato de Bluetooth (A2DP, HFP o LE Audio). El
//! servicio `bluetooth` habla con el aparato y codifica; aquí se mueve el PCM
//! entre él y el servicio `sonido` por el puente de `puente_bluetooth::sonido`.

#![no_std]
#![no_main]

extern crate alloc;

mod tarjeta;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-bluetooth",
    familia: Sonido,
    reglas: &[Regla::otro("bluetooth", "audio")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::no_soportado("lo entregado no es un aparato de Bluetooth"));
    };
    let canal = conexion
        .downcast::<biblioteca::Canal>()
        .map_err(|_| Fallo::protocolo("el aparato Bluetooth no llegó con su canal"))?;
    Ok(Componente::Tarjeta(Box::new(tarjeta::Tarjeta::armar(*canal, avisos, diario)?)))
}
