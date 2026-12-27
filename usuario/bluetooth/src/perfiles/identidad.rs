//! Quién es esta máquina para los demás: el registro Device ID (DI 1.3) para
//! BR/EDR y el servicio Device Information con su «PnP ID» para LE.
//!
//! Nuvarok no tiene identificador de fabricante asignado: se da 0xFFFF, el que
//! la lista de Bluetooth reserva para pruebas y sin asignar.

use alloc::vec::Vec;

use bluetooth_pila::datos::Uuid;
use bluetooth_pila::gatt::{Caracteristica, Servicio, propiedad};
use bluetooth_pila::sdp::{ATRIBUTO_CLASES, Elemento, Registro};

use crate::perfil::{Contexto, Perfil};

const FABRICANTE: u16 = 0xffff;
const PRODUCTO: u16 = 0x0001;
const VERSION: u16 = 0x0100;
/// El número de fabricante es de la lista de Bluetooth.
const LISTA_BLUETOOTH: u8 = 0x01;

pub struct Identidad;

fn registro() -> Registro {
    let mut r = Registro::default();
    r.0.insert(ATRIBUTO_CLASES, Elemento::Secuencia(Vec::from([Elemento::Uuid(Uuid::de16(0x1200))])));
    // SpecificationID, VendorID, ProductID, Version, PrimaryRecord y VendorIDSource.
    r.0.insert(0x0200, Elemento::u16(0x0103));
    r.0.insert(0x0201, Elemento::u16(FABRICANTE));
    r.0.insert(0x0202, Elemento::u16(PRODUCTO));
    r.0.insert(0x0203, Elemento::u16(VERSION));
    r.0.insert(0x0204, Elemento::Booleano(true));
    r.0.insert(0x0205, Elemento::u16(LISTA_BLUETOOTH.into()));
    r
}

fn informacion() -> Servicio {
    let mut pnp = Vec::from([LISTA_BLUETOOTH]);
    for n in [FABRICANTE, PRODUCTO, VERSION] {
        pnp.extend_from_slice(&n.to_le_bytes());
    }
    Servicio {
        uuid: Uuid::de16(0x180a),
        caracteristicas: Vec::from([Caracteristica::nueva(Uuid::de16(0x2a50), propiedad::LEER, &pnp)]),
    }
}

impl Perfil for Identidad {
    fn nombre(&self) -> &'static str {
        "identidad"
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        ctx.pila.publicar(registro());
        ctx.pila.ofrecer_gatt(informacion());
    }
}
