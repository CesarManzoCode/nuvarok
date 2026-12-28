//! El programa del servicio `wifi`. Lo arranca `inicio` con estos canales en su
//! mensaje inicial (`papel::CANAL`): `wifi`, el del servicio (su primer cliente);
//! `administrador`; `catalogo`; y `red`, con quien ofrece sus interfaces. Sin los
//! tres últimos corre igual, con lo que pueda. Todo lo demás es `wifi::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use wifi::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    // La suscripción a los eventos de energía, si el mensaje trae el recurso.
    nv::energia::iniciar_desde(&mut inicio);
    let mut tomar = |nombre: &str, sin_el: &str| match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("wifi: el mensaje inicial no trae el canal «{}» (papel::CANAL): {}", nombre, sin_el);
            None
        }
    };
    let Some(canal) = tomar(NOMBRE_CANAL, "el servicio no arranca") else { return -(Error::NoEncontrado as i64) };
    let administrador = tomar(NOMBRE_CANAL_ADMINISTRADOR, "sin tarjetas");
    let catalogo = tomar(catalogo::NOMBRE_CANAL, "sin tarjetas").map(|c| Arc::new(catalogo::Cliente::nuevo(c)));
    let red = tomar(red::NOMBRE_CANAL, "las tarjetas no tendrán interfaz de red");
    let del_equipo = inicio.tomar_programas().into_iter().find(|p| p.nombre == wifi::del_equipo::ARCHIVO).map(|p| p.memoria);
    servir(canal, administrador, catalogo, red, del_equipo)
}
