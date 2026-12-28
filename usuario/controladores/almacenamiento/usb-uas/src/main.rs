//! Módulo de almacenamiento USB por UAS (USB Attached SCSI). Si el aparato o su
//! puente no pueden con UAS, lo maneja por Bulk-Only, que todos traen.
//!
//! La interfaz SCSI por Bulk-Only (8/6/50) la toma antes la clase interna del
//! servicio `usb`; aquí llega la que ella no toma (I-104).

#![no_std]
#![no_main]

extern crate alloc;

mod uas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::buses::usb::{AparatoUsb, Interfaz, Velocidad};
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use usb_almacen::bot::Bot;
use usb_almacen::{Almacen, Rarezas};

const PROTOCOLO_UAS: u8 = 0x62;
const PROTOCOLO_BOT: u8 = 0x50;

controlador::modulo! {
    nombre: "ctl-almacenamiento-usb-uas",
    familia: Almacenamiento,
    reglas: &[
        Regla::usb_interfaz(8, 6, PROTOCOLO_UAS).preferencia(10),
        // El que ofrece UAS arranca en Bulk-Only y lo tiene como alternativa.
        Regla::usb_interfaz(8, 6, PROTOCOLO_BOT).preferencia(10),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// Por qué no se usa UAS; `None` si se puede. Datos de los puentes: I-104.
fn impedimento(usb: &dyn AparatoUsb, alternativa: &Interfaz, rarezas: &mut Rarezas) -> Option<String> {
    let (vid, pid) = (usb.fabricante(), usb.producto());
    let (fabricante, producto, _) = usb.textos();
    if rarezas.sin_uas {
        return Some(String::from("el aparato está en la lista de los que no pueden"));
    }
    if vid == 0x0bda && pid == 0x9210 && fabricante == "HIKSEMI" && producto == "MD202" {
        return Some(String::from("esta caja con RTL9210 falla con UAS"));
    }
    if vid == 0x174c && matches!(pid, 0x5106 | 0x55aa) {
        // El byte 8 de la configuración es bMaxPower.
        let consumo = usb.descriptores().1.get(8).copied().unwrap_or(0);
        let estado = uas::tubos(usb, alternativa).ok().map(|t| t.corrientes_estado);
        if consumo == 0 {
            if producto.contains("ASMT135") {
                return Some(String::from("los ASMT135x hablan mal UAS"));
            }
        } else if usb.velocidad() < Velocidad::Super || estado == Some(32) {
            return Some(String::from("es un ASM1051, que habla mal UAS"));
        } else {
            rarezas.maximo_sectores = 240;
        }
    }
    None
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let mut usb = aparato.usb()?;
    let interfaces = usb.interfaces();
    let Some(primera) = interfaces.first().cloned() else {
        return Err(Fallo::protocolo("el aparato USB no trae ninguna interfaz"));
    };
    let mismas = || interfaces.iter().filter(|i| i.numero == primera.numero && i.clase == 8 && i.subclase == 6);
    let uas = mismas().find(|i| i.protocolo == PROTOCOLO_UAS).cloned();
    let bot = mismas().find(|i| i.protocolo == PROTOCOLO_BOT).cloned();
    let mut rarezas = Rarezas::de(usb.fabricante(), usb.producto(), usb.version());

    if let Some(a) = &uas {
        match impedimento(&*usb, a, &mut rarezas) {
            None => {
                usb.alternar(a.numero, a.alternativa)?;
                match uas::Uas::nuevo(usb, a, avisos) {
                    Ok(t) => return Ok(Box::new(Almacen::nuevo(t, nombre, rarezas, diario, false)?)),
                    Err((devuelto, f)) => {
                        usb = devuelto;
                        diario.avisar(format!("no se pudo usar UAS: {}", f));
                    }
                }
            }
            Some(por) => diario.anotar(format!("sin UAS: {}", por)),
        }
    }
    let Some(b) = bot else {
        return Err(Fallo::no_soportado("este aparato no trae UAS utilizable ni Bulk-Only"));
    };
    por_bulk(usb, &b, nombre, rarezas, diario)
}

fn por_bulk(
    mut usb: Box<dyn AparatoUsb>,
    b: &Interfaz,
    nombre: String,
    rarezas: Rarezas,
    diario: Diario,
) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    usb.alternar(b.numero, b.alternativa)?;
    let t = Bot::nuevo(usb, b, rarezas)?;
    Ok(Box::new(Almacen::nuevo(t, nombre, rarezas, diario, false)?))
}

