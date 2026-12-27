//! Módulo de almacenamiento USB por Bulk-Only, CBI y CB: memorias, discos,
//! lectores de tarjetas, disqueteras y unidades ópticas. Las unidades, los
//! puentes ATA y Bulk-Only están en `usb-almacen`.
//!
//! De la interfaz SCSI por Bulk-Only (8/6/50), las memorias las toma antes la clase
//! interna del servicio `usb`; aquí llega lo que ella deja (`clases/masa.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod cbi;
mod modo;

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, tipo};
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use scsi::Traslado;
use usb_almacen::bot::Bot;
use usb_almacen::modo::{Preparacion, preparacion};
use usb_almacen::modo_tabla;
use usb_almacen::{Almacen, Rarezas, Transporte};

/// Clase, subclase y protocolo con que arrancan los que hay que cambiar de modo.
const CLASE: u8 = 8;

const REGLAS_MODO: usize = modo_tabla::TABLA.len();

/// La regla de la clase y una por cada aparato que hay que cambiar de modo.
const fn reglas() -> [Regla; REGLAS_MODO + 1] {
    let mut r = [Regla::usb_clase(CLASE); REGLAS_MODO + 1];
    let mut i = 0;
    while i < REGLAS_MODO {
        let fila = &modo_tabla::TABLA[i];
        r[i + 1] = Regla::usb(fila.0, fila.1).interfaz_usb(CLASE, 6, 0x50);
        i += 1;
    }
    r
}

controlador::modulo! {
    nombre: "ctl-almacenamiento-usb-masa",
    familia: Almacenamiento,
    reglas: &reglas(),
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, mut diario, .. } = contexto;
    let mut usb = aparato.usb()?;
    let interfaces = usb.interfaces();
    let Some(interfaz) = interfaces.first().cloned() else {
        return Err(Fallo::protocolo("el aparato USB no trae ninguna interfaz"));
    };
    if interfaz.clase != CLASE {
        return Err(Fallo::no_soportado(&format!("la interfaz es de clase {:#04x}, no de almacenamiento", interfaz.clase)));
    }
    let (vid, pid, revision) = (usb.fabricante(), usb.producto(), usb.version());
    let rarezas = Rarezas::de(vid, pid, revision);
    usb.alternar(interfaz.numero, interfaz.alternativa)?;

    // Primero, el que todavía es un disco de instalación: se le cambia el modo y
    // vuelve a aparecer como otro.
    if modo::cambiar(&*usb, &interfaz, &mut diario)? {
        let t = Bot::nuevo(usb, &interfaz, rarezas)?;
        return Ok(Box::new(Almacen::nuevo(t, nombre, rarezas, diario, true)?));
    }
    preparar(&*usb, &interfaz, &mut diario);

    match interfaz.protocolo {
        0x50 => {
            let mut t = Bot::nuevo(usb, &interfaz, rarezas)?;
            inicio_de_lector(&mut t, vid, pid, revision, &mut diario);
            armar(t, &interfaz, nombre, rarezas, diario)
        }
        0x00 | 0x01 => armar(cbi::Cbi::nuevo(usb, &interfaz)?, &interfaz, nombre, rarezas, diario),
        0x62 => Err(Fallo::no_soportado("UAS lo maneja el módulo ctl-almacenamiento-usb-uas")),
        p => Err(Fallo::no_soportado(&format!("el protocolo de almacenamiento {:#04x} (propio de un fabricante)", p))),
    }
}

/// Pone las unidades sobre el transporte, con las formas de orden de la subclase.
fn armar<T: Transporte + 'static>(
    t: T,
    interfaz: &Interfaz,
    nombre: alloc::string::String,
    rarezas: Rarezas,
    diario: Diario,
) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    match interfaz.subclase {
        // SCSI transparente y RBC: las órdenes van tal cual.
        0x01 | 0x06 => Ok(Box::new(Almacen::nuevo(t, nombre, rarezas, diario, false)?)),
        // MMC por ATAPI, QIC, UFI y SFF-8070: órdenes de 12 bytes.
        0x02..=0x05 => Ok(Box::new(Almacen::nuevo(cbi::Doce(t), nombre, rarezas, diario, false)?)),
        s => Err(Fallo::no_soportado(&format!("la subclase de almacenamiento {:#04x}", s))),
    }
}

/// Lo que algunos puentes piden antes de la primera orden.
fn preparar(usb: &dyn AparatoUsb, interfaz: &Interfaz, diario: &mut Diario) {
    let (vid, pid, revision) = (usb.fabricante(), usb.producto(), usb.version());
    let pedido = match preparacion(vid, pid, revision) {
        Some(Preparacion::Euscsi) => Some(Pedido { tipo: tipo::FABRICANTE | tipo::INTERFAZ, pedido: 0x0c, valor: 1, indice: 0 }),
        // SET_FEATURE del aparato.
        Some(Preparacion::PuertosHuawei) => Some(Pedido { tipo: tipo::ESTANDAR | tipo::APARATO, pedido: 3, valor: 1, indice: 0 }),
        _ => None,
    };
    if let Some(p) = pedido
        && let Err(f) = usb.control_salida(p, &[], 5000)
    {
        diario.avisar(format!("la preparación propia de {:04x}:{:04x} (interfaz {}) falló: {}", vid, pid, interfaz.numero, f));
    }
}

/// El lector UCR-61S2B enseña sus cuatro ranuras tras una orden propia.
fn inicio_de_lector(t: &mut Bot, vid: u16, pid: u16, revision: u16, diario: &mut Diario) {
    if preparacion(vid, pid, revision) == Some(Preparacion::LectorUcr) {
        let orden = b"\xec\x0a\x06\x00$PCCHIPS";
        if let Err(f) = t.ejecutar(0, orden, Traslado::Ninguno, 5000) {
            diario.avisar(format!("la orden de inicio del lector UCR-61S2B falló: {}", f));
        }
    }
}

