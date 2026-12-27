//! Cambiadores de medios (SMC): el brazo que lleva cartuchos entre ranuras,
//! boca de entrada y salida y unidades.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::{Ejecutor, cdb};

use crate::{ordenar, preguntar};

const PLAZO_MOVER_MS: u32 = 10 * 60 * 1000;
const PLAZO_INVENTARIO_MS: u32 = 60 * 60 * 1000;
/// Elementos que se piden de una vez.
const TANDA: u16 = 300;
/// Página de modo con la asignación de direcciones de los elementos.
const DIRECCIONES: u8 = 0x1d;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoElemento {
    Brazo = 1,
    Ranura = 2,
    Boca = 3,
    Unidad = 4,
}

#[derive(Clone, Debug)]
pub struct Elemento {
    pub tipo: TipoElemento,
    pub direccion: u16,
    pub lleno: bool,
    /// El elemento tiene un problema (bit «except»), con su ASC y ASCQ.
    pub falla: Option<(u8, u8)>,
    /// De dónde vino lo que tiene.
    pub origen: Option<u16>,
    /// La etiqueta de barras del cartucho.
    pub etiqueta: String,
}

pub struct Cambiador<E: Ejecutor> {
    ej: E,
    /// (primera dirección, cuántos) de cada tipo, en el orden del enum.
    rangos: [(u16, u16); 4],
}

impl<E: Ejecutor> Cambiador<E> {
    pub fn nuevo(mut ej: E) -> Result<Cambiador<E>, FalloOrden> {
        let b = preguntar(&mut ej, "direcciones del cambiador", &cdb::modo6(DIRECCIONES, 0, cdb::Valores::Actuales, true, 255), 255)?;
        let desde = 4 + b.get(3).map_or(0, |d| usize::from(*d));
        let p = b
            .get(desde..desde + 18)
            .filter(|p| p[0] & 0x3f == DIRECCIONES)
            .ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "el cambiador no dijo sus direcciones"))?;
        let par = |d: usize| (u16::from_be_bytes([p[d], p[d + 1]]), u16::from_be_bytes([p[d + 2], p[d + 3]]));
        let rangos = [par(2), par(6), par(10), par(14)];
        Ok(Cambiador { ej, rangos })
    }

    pub fn rango(&self, tipo: TipoElemento) -> (u16, u16) {
        self.rangos[tipo as usize - 1]
    }

    /// El brazo recorre todo y vuelve a mirar qué hay en cada lugar.
    pub fn inventariar(&mut self) -> Result<(), FalloOrden> {
        ordenar(&mut self.ej, "INITIALIZE ELEMENT STATUS", &[0x07, 0, 0, 0, 0, 0], PLAZO_INVENTARIO_MS)
    }

    pub fn elementos(&mut self, tipo: TipoElemento) -> Result<Vec<Elemento>, FalloOrden> {
        let (primero, cuantos) = self.rango(tipo);
        if cuantos == 0 {
            return Ok(Vec::new());
        }
        let mut lista = Vec::new();
        let mut hechos = 0;
        while hechos < cuantos {
            let tanda = (cuantos - hechos).min(TANDA);
            // Cabeceras y, por elemento, 16 bytes más 36 de etiqueta y margen.
            let largo = 16 + usize::from(tanda) * 100;
            let l = (largo as u32).to_be_bytes();
            let [a, b] = primero.wrapping_add(hechos).to_be_bytes();
            let [c, d] = tanda.to_be_bytes();
            // Con 0x10, las etiquetas de barras.
            let orden = [0xb8, 0x10 | tipo as u8, a, b, c, d, 0, l[1], l[2], l[3], 0, 0];
            let datos = preguntar(&mut self.ej, "READ ELEMENT STATUS", &orden, largo)?;
            lista.extend(leer_elementos(&datos, tipo));
            hechos += tanda;
        }
        Ok(lista)
    }

    /// Lleva lo que hay en `desde` a `hasta` con el primer brazo.
    pub fn mover(&mut self, desde: u16, hasta: u16) -> Result<(), FalloOrden> {
        let [ta, tb] = self.rango(TipoElemento::Brazo).0.to_be_bytes();
        let [a, b] = desde.to_be_bytes();
        let [c, d] = hasta.to_be_bytes();
        let orden = [0xa5, 0, ta, tb, a, b, c, d, 0, 0, 0, 0];
        ordenar(&mut self.ej, &format!("moviendo de {} a {}", desde, hasta), &orden, PLAZO_MOVER_MS)
    }

    /// Pone en `destino` lo de `desde` y lo que había en `destino` en `otro`.
    pub fn intercambiar(&mut self, desde: u16, destino: u16, otro: u16) -> Result<(), FalloOrden> {
        let [ta, tb] = self.rango(TipoElemento::Brazo).0.to_be_bytes();
        let [a, b] = desde.to_be_bytes();
        let [c, d] = destino.to_be_bytes();
        let [e, f] = otro.to_be_bytes();
        let orden = [0xa6, 0, ta, tb, a, b, c, d, e, f, 0, 0];
        ordenar(&mut self.ej, "intercambiando cartuchos", &orden, PLAZO_MOVER_MS)
    }

    /// Lleva el brazo frente a un elemento.
    pub fn colocar(&mut self, direccion: u16) -> Result<(), FalloOrden> {
        let [ta, tb] = self.rango(TipoElemento::Brazo).0.to_be_bytes();
        let [a, b] = direccion.to_be_bytes();
        ordenar(&mut self.ej, "colocando el brazo", &[0x2b, 0, ta, tb, a, b, 0, 0, 0, 0], PLAZO_MOVER_MS)
    }
}

/// La respuesta de READ ELEMENT STATUS: una cabecera y páginas de descriptores.
fn leer_elementos(b: &[u8], tipo: TipoElemento) -> Vec<Elemento> {
    let mut lista = Vec::new();
    let mut d = 8;
    while d + 8 <= b.len() {
        let con_etiqueta = b[d + 1] & 0x80 != 0;
        let largo = usize::from(u16::from_be_bytes([b[d + 2], b[d + 3]]));
        let bytes = usize::from(b[d + 5]) << 16 | usize::from(b[d + 6]) << 8 | usize::from(b[d + 7]);
        let fin = b.len().min(d + 8 + bytes);
        if largo < 12 {
            break;
        }
        for e in b.get(d + 8..fin).unwrap_or(&[]).chunks_exact(largo) {
            let etiqueta = if con_etiqueta {
                let t = e.get(12..44).unwrap_or(&[]);
                String::from_utf8_lossy(t).trim_matches(|c: char| c == ' ' || c == '\0').into()
            } else {
                String::new()
            };
            lista.push(Elemento {
                tipo,
                direccion: u16::from_be_bytes([e[0], e[1]]),
                lleno: e[2] & 0x01 != 0,
                falla: (e[2] & 0x04 != 0).then_some((e[4], e[5])),
                origen: (e[9] & 0x80 != 0).then(|| u16::from_be_bytes([e[10], e[11]])),
                etiqueta,
            });
        }
        d += 8 + bytes;
    }
    lista
}
