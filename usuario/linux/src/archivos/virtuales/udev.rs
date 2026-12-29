//! `/run/udev`: la base que lee `libudev` cuando enumera por `/sys`. Aquí no
//! hay demonio (ni `control` ni avisos de cambios): los aparatos se ven ya
//! preparados, con las propiedades y etiquetas que les tocan.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Una;
use biblioteca::tiempo::Instante;
use comun::archivos::TipoNodo;

use super::aparatos::{self, Disp, TARJETA};
use super::vivos;
use super::motor::{Carpeta, NodoV, magia};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

/// Cuándo se dieron por preparados, en microsegundos.
static PREPARADOS: Una<i64> = Una::new();

fn cuando() -> i64 {
    if let Some(&us) = PREPARADOS.obtener() {
        return us;
    }
    // Si otro hilo ganó, vale el suyo.
    let _ = PREPARADOS.iniciar(Instante::ahora().como_ns() / 1000);
    PREPARADOS.obtener().copied().unwrap_or(0)
}

/// Como nombra `libudev` a un aparato en su base.
fn identificador(d: &Disp) -> String {
    match d.numero {
        Some((mayor, menor, bloques)) => format!("{}{mayor}:{menor}", if bloques { 'b' } else { 'c' }),
        None => format!("+{}:{}", d.clase, d.nombre()),
    }
}

fn es_tarjeta(d: &Disp) -> bool {
    d.ruta == TARJETA
}

fn ficha(tarjeta: bool) -> String {
    let mut t = format!("I:{}\n", cuando());
    if tarjeta {
        // Los servidores de sonido no toman una tarjeta sin esto.
        t.push_str("E:SOUND_INITIALIZED=1\nG:seat\nQ:seat\n");
    }
    t.push_str("V:1\n");
    t
}

/// Los de la base: nombre y si es la tarjeta.
fn todos() -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = aparatos::fijos().iter().map(|d| (identificador(d), es_tarjeta(d))).collect();
    for i in aparatos::interfaces(None) {
        // Las interfaces de red van por su número.
        if let Some(n) = crate::red::proc_net(None, &format!("sys/{i}/ifindex")) {
            v.push((format!("n{}", n.trim_end()), false));
        }
    }
    v
}

struct Datos;

impl Carpeta for Datos {
    fn listar(&self, _h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let propios = todos().into_iter().map(|(n, _)| n);
        Ok(propios.chain(vivos::fichas().into_keys()).map(|n| (n.into_bytes(), TipoNodo::Archivo)).collect())
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        if let Some((_, tarjeta)) = todos().into_iter().find(|(n, _)| n.as_bytes() == nombre) {
            return Ok(NodoV::fijo(0o644, ficha(tarjeta)));
        }
        let (_, propiedades) = vivos::fichas().into_iter().find(|(n, _)| n.as_bytes() == nombre).ok_or(Errno::ENOENT)?;
        let mut t = format!("I:{}\n", cuando());
        for (clave, valor) in propiedades {
            t.push_str(&format!("E:{clave}={valor}\n"));
        }
        t.push_str("V:1\n");
        Ok(NodoV::fijo(0o644, t))
    }
}

fn carpeta(entradas: impl IntoIterator<Item = (String, NodoV)>) -> NodoV {
    let m: BTreeMap<Vec<u8>, NodoV> = entradas.into_iter().map(|(n, v)| (n.into_bytes(), v)).collect();
    NodoV::carpeta(m, 0o755)
}

pub fn raiz() -> NodoV {
    // `tags/<etiqueta>/<aparato>`: por ahí enumera quien busca por etiqueta.
    let asiento = aparatos::fijos()
        .iter()
        .filter(|d| es_tarjeta(d))
        .map(|d| (identificador(d), NodoV::fijo(0o444, "")))
        .collect::<Vec<_>>();
    carpeta([
        (String::from("data"), NodoV::carpeta(Datos, 0o755)),
        (String::from("tags"), carpeta([(String::from("seat"), carpeta(asiento))])),
    ])
    .en_volumen(magia::TMPFS)
}
