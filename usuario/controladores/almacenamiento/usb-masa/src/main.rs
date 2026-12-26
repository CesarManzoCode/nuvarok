//! Módulo de almacenamiento USB por Bulk-Only, CBI y CB: memorias, discos,
//! lectores de tarjetas, disqueteras y unidades ópticas. Las unidades, los
//! puentes ATA y Bulk-Only están en `usb-almacen`.
//!
//! La interfaz SCSI por Bulk-Only (8/6/50) la toma antes la clase interna del
//! servicio `usb`; aquí llegan las que ella no toma (I-104).

#![no_std]
#![no_main]

extern crate alloc;

mod cbi;
mod modo;
mod modo_tabla;

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, tipo};
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use scsi::Traslado;
use usb_almacen::bot::Bot;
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
    // Puentes SCM/Shuttle eUSCSI: modo de varios objetivos.
    let euscsi = matches!(
        (vid, pid, revision),
        (0x03f3, 0x0001, _)
            | (0x04e6, 0x0002 | 0x000b | 0x000c, 0x0100)
            | (0x04e6, 0x000f, _)
            | (0x050d, 0x0115, 0x0133)
            | (0x06ca, 0x2003, 0x0100)
            | (0x07af, 0x0004, 0x0100..=0x0133)
            | (0x07af, 0x0005, 0x0100)
            | (0x084b, 0xa001, _)
            | (0x085a, 0x0026 | 0x0028, 0x0100..=0x0133)
            | (0x1645, 0x0007, 0x0100..=0x0133)
            | (0x1822, 0x0001, _)
            | (0x2027, 0xa001, _)
    );
    let pedido = if euscsi {
        Some(Pedido { tipo: tipo::FABRICANTE | tipo::INTERFAZ, pedido: 0x0c, valor: 1, indice: 0 })
    } else if vid == 0x12d1 && matches!(pid, 0x1001 | 0x1003 | 0x1004 | 0x1401..=0x143f) && revision == 0 {
        // Huawei E220 y los suyos: varios puertos (SET_FEATURE del aparato).
        Some(Pedido { tipo: tipo::ESTANDAR | tipo::APARATO, pedido: 3, valor: 1, indice: 0 })
    } else {
        None
    };
    if let Some(p) = pedido
        && let Err(f) = usb.control_salida(p, &[], 5000)
    {
        diario.avisar(format!("la preparación propia de {:04x}:{:04x} (interfaz {}) falló: {}", vid, pid, interfaz.numero, f));
    }
}

/// El lector UCR-61S2B enseña sus cuatro ranuras tras una orden propia.
fn inicio_de_lector(t: &mut Bot, vid: u16, pid: u16, revision: u16, diario: &mut Diario) {
    if vid == 0x1019 && pid == 0x0c55 && revision <= 0x0110 {
        let orden = b"\xec\x0a\x06\x00$PCCHIPS";
        if let Err(f) = t.ejecutar(0, orden, Traslado::Ninguno, 5000) {
            diario.avisar(format!("la orden de inicio del lector UCR-61S2B falló: {}", f));
        }
    }
}

