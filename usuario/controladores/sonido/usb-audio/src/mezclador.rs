//! Los mandos de una ruta: volumen y silencio de las unidades de funciones,
//! selectores, cruces de los mezcladores y el sensor de los conectores.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::sonido::Sentido;

use crate::control::{Canal, Rango};
use crate::grafo::Ruta;
use crate::modelo::{Clase, Control, Version};

/// Mandos de una unidad de funciones (A.10).
const SILENCIO: u8 = 0x01;
const VOLUMEN: u8 = 0x02;
/// En 4.0 van corridos por el mando de puenteo (A.23.4).
const SILENCIO_4: u8 = 0x02;
const VOLUMEN_4: u8 = 0x03;
/// El mando del conector de un terminal (2.0) y el de inserción (3.0).
const CONECTOR: u8 = 0x02;
const INSERCION: u8 = 0x01;
/// El único mando de un selector y el de un mezclador desde 2.0.
const SELECTOR: u8 = 0x01;
const CRUCE: u8 = 0x01;

/// El recorrido en dB que se ofrece en una salida: más abajo no se oye.
const TRAMO: i32 = 60 * 256;
/// El valor que silencia del todo.
const MENOS_INFINITO: i16 = i16::MIN;

struct Mando {
    unidad: u16,
    canales: Vec<u8>,
}

struct Volumen {
    mando: Mando,
    rango: Rango,
}

/// Los mandos hallados en una ruta.
pub struct Mandos {
    sentido: Sentido,
    volumen: Option<Volumen>,
    silencio: Option<Mando>,
}

fn mando_silencio(v: Version) -> u8 {
    if v == Version::V4 { SILENCIO_4 } else { SILENCIO }
}

fn mando_volumen(v: Version) -> u8 {
    if v == Version::V4 { VOLUMEN_4 } else { VOLUMEN }
}

fn bits(v: Version, mandos: u32, mando: u8) -> (bool, bool) {
    if v == Version::V1 || v == Version::V4 {
        let si = mandos >> (mando - 1) & 1 != 0;
        (si, si)
    } else {
        let par = mandos >> (2 * u32::from(mando - 1)) & 3;
        (par & 1 != 0, par & 2 != 0)
    }
}

/// Los canales de una unidad que admiten escribir el mando: el maestro si lo
/// tiene, o cada uno.
fn canales_con(v: Version, tabla: &[u32], mando: u8) -> Vec<u8> {
    if tabla.first().is_some_and(|&m| bits(v, m, mando).1) {
        return Vec::from([0]);
    }
    (1..tabla.len().min(64)).filter(|&k| bits(v, tabla[k], mando).1).map(|k| k as u8).collect()
}

fn unidades<'a>(c: &'a Control, ruta: &'a Ruta) -> impl Iterator<Item = (u16, &'a Vec<u32>)> {
    ruta.camino.iter().filter_map(move |&id| match c.entidad(id).map(|e| &e.clase) {
        Some(Clase::Funciones { mandos, .. }) => Some((id, mandos)),
        _ => None,
    })
}

/// Busca los mandos. El volumen de una salida es el de la unidad más cercana al
/// conector; el de una entrada, el de la más cercana al micrófono.
pub fn buscar(canal: &Canal<'_>, c: &Control, ruta: &Ruta, avisos: &mut Vec<String>) -> Mandos {
    let v = canal.version;
    let mut lista: Vec<(u16, &Vec<u32>)> = unidades(c, ruta).collect();
    if ruta.sentido == Sentido::Entrada {
        lista.reverse();
    }
    let mut volumen = None;
    for &(unidad, tabla) in &lista {
        let mut canales = canales_con(v, tabla, mando_volumen(v));
        canales.retain(|&k| canal.de_unidad().escribible(mando_volumen(v), k, unidad));
        let Some(&primero) = canales.first() else { continue };
        match canal.de_unidad().rango(mando_volumen(v), primero, unidad) {
            // Un recorrido de menos de 1 dB no es un volumen.
            Ok(r) if i32::from(r.maximo) - i32::from(r.minimo) >= 256 => {
                volumen = Some(Volumen { mando: Mando { unidad, canales }, rango: r });
                break;
            }
            Ok(r) => avisos.push(format!("la unidad {} da un recorrido de volumen inservible ({} a {})", unidad, r.minimo, r.maximo)),
            Err(f) => avisos.push(format!("el rango de volumen de la unidad {}: {}", unidad, f)),
        }
    }
    let silencio = lista.iter().find_map(|&(unidad, tabla)| {
        let canales = canales_con(v, tabla, mando_silencio(v));
        (!canales.is_empty()).then_some(Mando { unidad, canales })
    });
    Mandos { sentido: ruta.sentido, volumen, silencio }
}

/// El valor más cercano que el aparato admite.
fn ajustar(r: Rango, db: i32) -> i16 {
    let (min, max, paso) = (i32::from(r.minimo), i32::from(r.maximo), i32::from(r.paso).max(1));
    let db = db.clamp(min, max.max(min));
    (min + (db - min) / paso * paso) as i16
}

impl Mandos {
    pub fn por_software(&self) -> bool {
        self.volumen.is_none()
    }

    /// Los extremos en 1/256 dB del tramo que se ofrece.
    fn tramo(&self, r: Rango) -> (i32, i32) {
        // -32768 es silencio total, no un nivel.
        let min = i32::from(r.minimo).max(i32::from(MENOS_INFINITO) + 1);
        let max = i32::from(r.maximo);
        match self.sentido {
            // Nunca ganancia en una salida.
            Sentido::Salida => {
                let tope = max.min(0).max(min);
                ((tope - TRAMO).max(min), tope)
            }
            Sentido::Entrada => (min, max),
        }
    }

    /// Con qué volumen conviene arrancar una entrada: 0 dB.
    pub fn inicial(&self) -> Option<u32> {
        let r = self.volumen.as_ref()?.rango;
        let (abajo, arriba) = self.tramo(r);
        (self.sentido == Sentido::Entrada && abajo < 0 && arriba > 0).then(|| (-abajo * 100 / (arriba - abajo)) as u32)
    }

    /// Pone volumen (0..=100) y silencio; devuelve las décimas de dB puestas.
    pub fn poner(&self, canal: &Canal<'_>, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let callar = silencio || (volumen == 0 && self.volumen.is_some());
        if let Some(m) = &self.silencio {
            for &k in &m.canales {
                canal.de_unidad().fijar(mando_silencio(canal.version), k, m.unidad, &[u8::from(callar)])?;
            }
        }
        let Some(v) = &self.volumen else { return Ok(None) };
        let (abajo, arriba) = self.tramo(v.rango);
        // Sin mando de silencio, se baja del todo.
        let db = if callar && self.silencio.is_none() {
            v.rango.minimo
        } else {
            ajustar(v.rango, abajo + (arriba - abajo) * volumen.min(100) as i32 / 100)
        };
        for &k in &v.mando.canales {
            canal.de_unidad().fijar(mando_volumen(canal.version), k, v.mando.unidad, &db.to_le_bytes())?;
        }
        Ok(Some(i32::from(db) * 10 / 256))
    }

    pub fn leer_db(&self, canal: &Canal<'_>) -> Option<i32> {
        let v = self.volumen.as_ref()?;
        let k = *v.mando.canales.first()?;
        canal.de_unidad().actual::<2>(mando_volumen(canal.version), k, v.mando.unidad).ok().map(|b| i32::from(i16::from_le_bytes(b)) * 10 / 256)
    }

    pub fn describir(&self) -> String {
        let v = match &self.volumen {
            Some(v) => format!(
                "volumen en la unidad {} ({} a {} dB)",
                v.mando.unidad,
                v.rango.minimo / 256,
                v.rango.maximo / 256
            ),
            None => String::from("sin volumen propio"),
        };
        match &self.silencio {
            Some(s) => format!("{}, silencio en la unidad {}", v, s.unidad),
            None => v,
        }
    }
}

/// Los canales que salen de una entidad.
fn canales_de(c: &Control, id: u16, hondo: u32) -> u8 {
    if hondo > 16 {
        return 0;
    }
    match c.entidad(id).map(|e| &e.clase) {
        Some(Clase::TerminalEntrada { canales, .. }) => *canales,
        Some(Clase::Mezclador { salidas, .. }) => *salidas,
        Some(Clase::Funciones { fuente, .. }) => canales_de(c, *fuente, hondo + 1),
        Some(Clase::Selector { fuentes } | Clase::Paso { fuentes }) => fuentes.first().map_or(0, |&f| canales_de(c, f, hondo + 1)),
        _ => 0,
    }
}

/// Deja la ruta abierta: selectores hacia ella, cruces de los mezcladores, las
/// demás unidades de funciones a 0 dB y sin silencio.
pub fn preparar(canal: &Canal<'_>, c: &Control, ruta: &Ruta, mandos: &Mandos) -> Vec<String> {
    let v = canal.version;
    let mut avisos = Vec::new();
    for &id in &ruta.camino {
        let Some(siguiente) = ruta.fuente_de(id) else { continue };
        match c.entidad(id).map(|e| &e.clase) {
            Some(Clase::Selector { fuentes }) if fuentes.len() > 1 => {
                let Some(pin) = fuentes.iter().position(|&f| f == siguiente) else { continue };
                let mando = if v == Version::V1 { 0 } else { SELECTOR };
                if let Err(f) = canal.elegir(mando, id, pin as u8 + 1) {
                    avisos.push(format!("el selector {}: {}", id, f));
                }
            }
            Some(Clase::Mezclador { fuentes, salidas, controles }) => {
                // Los canales de entrada del pin de la ruta, cruzados con los
                // mismos de la salida.
                let antes: u32 = fuentes.iter().take_while(|&&f| f != siguiente).map(|&f| u32::from(canales_de(c, f, 0))).sum();
                let salidas = u32::from(*salidas);
                for k in 0..u32::from(canales_de(c, siguiente, 0)).min(salidas) {
                    let (u, s) = (antes + k, k);
                    let bit = (u * salidas + s) as usize;
                    // Solo los que se pueden programar.
                    if controles.get(bit / 8).is_none_or(|b| b & (0x80 >> (bit % 8)) == 0) {
                        continue;
                    }
                    let (mando, numero) = if v == Version::V1 { (u as u8 + 1, s as u8 + 1) } else { (CRUCE, bit as u8) };
                    if canal.actual::<2>(mando, numero, id).is_ok_and(|b| i16::from_le_bytes(b) == MENOS_INFINITO)
                        && let Err(f) = canal.fijar(mando, numero, id, &0i16.to_le_bytes())
                    {
                        avisos.push(format!("el mezclador {}: {}", id, f));
                    }
                }
            }
            _ => {}
        }
    }
    let propios = [mandos.volumen.as_ref().map(|x| x.mando.unidad), mandos.silencio.as_ref().map(|x| x.unidad)];
    for (id, tabla) in unidades(c, ruta) {
        if Some(id) != propios[1] {
            for k in canales_con(v, tabla, mando_silencio(v)) {
                if !canal.de_unidad().escribible(mando_silencio(v), k, id) {
                    continue;
                }
                if let Err(f) = canal.de_unidad().fijar(mando_silencio(v), k, id, &[0]) {
                    avisos.push(format!("quitar el silencio de la unidad {}: {}", id, f));
                }
            }
        }
        if Some(id) != propios[0] {
            for k in canales_con(v, tabla, mando_volumen(v)) {
                let (u, mando) = (canal.de_unidad(), mando_volumen(v));
                if !u.escribible(mando, k, id) {
                    continue;
                }
                let r = u.rango(mando, k, id).and_then(|r| u.fijar(mando, k, id, &ajustar(r, 0).to_le_bytes()));
                if let Err(f) = r {
                    avisos.push(format!("el volumen de la unidad {}: {}", id, f));
                }
            }
        }
    }
    avisos
}

/// Si el terminal tiene algo enchufado; `None` si no lo dice.
pub fn enchufado(canal: &Canal<'_>, c: &Control, terminal: u16) -> Option<bool> {
    if canal.version == Version::V4 {
        // El sensor está en los conectores del terminal.
        let mut hay = None;
        for &(_, conector) in c.conectores.iter().filter(|x| x.0 == terminal) {
            if let Ok(b) = canal.actual::<1>(INSERCION, 0, conector) {
                hay = Some(hay.unwrap_or(false) || b[0] != 0);
            }
        }
        return hay;
    }
    let controles = match c.entidad(terminal).map(|e| &e.clase) {
        Some(Clase::TerminalEntrada { controles, .. } | Clase::TerminalSalida { controles, .. }) => *controles,
        _ => return None,
    };
    match canal.version {
        Version::V1 | Version::V4 => None,
        // El bloque es `bNrChannels`, la disposición y el nombre.
        Version::V2 => (controles >> 2 & 1 != 0).then(|| canal.actual::<6>(CONECTOR, 0, terminal).ok()).flatten().map(|b| b[0] != 0),
        // `bSize` y el mapa de conectores insertados.
        Version::V3 => (controles & 1 != 0).then(|| canal.actual::<2>(INSERCION, 0, terminal).ok()).flatten().map(|b| b[1] != 0),
    }
}
