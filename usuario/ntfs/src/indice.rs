//! Nodos de un índice de NTFS (raíz en `$INDEX_ROOT`, bloques `INDX` en
//! `$INDEX_ALLOCATION`): lectura de entradas, inserción y borrado dentro de un
//! nodo y comparación de claves según la colación del índice.
//!
//! Un nodo es un encabezado de índice (desplazamiento de la primera entrada,
//! tamaño total, tamaño asignado, banderas) y una serie de entradas que acaba
//! en una entrada «última» sin clave. Una entrada con la bandera de subnodo
//! termina con el VCN del bloque que tiene las claves menores que la suya; la
//! última puede tener subnodo con las claves mayores que todas las demás.

use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::bytes::*;
use crate::formato::*;
use crate::texto;

pub const ENT_SUBNODO: u16 = 0x0001;
pub const ENT_ULTIMA: u16 = 0x0002;

/// Desplazamiento del encabezado de índice en el valor de `$INDEX_ROOT`.
pub const CAB_RAIZ: usize = 0x10;
/// Desplazamiento del encabezado de índice en un bloque `INDX`.
pub const CAB_BLOQUE: usize = 0x18;

/// Una entrada ya medida dentro de un nodo.
#[derive(Clone, Copy, Debug)]
pub struct Entrada {
    pub off: usize,
    pub largo: usize,
    pub banderas: u16,
    /// Los primeros ocho bytes (referencia de archivo en un índice de nombres).
    pub ref_: u64,
    pub clave_largo: usize,
    pub sub: Option<u64>,
}

impl Entrada {
    pub fn es_ultima(&self) -> bool {
        self.banderas & ENT_ULTIMA != 0
    }
}

pub fn analizar_entrada(buf: &[u8], off: usize, fin: usize) -> Result<Entrada, Dano> {
    if off + 0x10 > fin || fin > buf.len() {
        return Err(dano("entrada de índice: no cabe su encabezado en el nodo", fin as u64, (off + 0x10) as u64));
    }
    let largo = l16(buf, off + 8) as usize;
    let banderas = l16(buf, off + 0xC);
    if largo < 0x10 || largo % 8 != 0 || off + largo > fin {
        return Err(dano("entrada de índice: largo inválido o fuera del nodo", (fin - off) as u64, largo as u64));
    }
    let clave_largo = l16(buf, off + 0xA) as usize;
    let sub = if banderas & ENT_SUBNODO != 0 {
        if largo < 0x18 {
            return Err(dano("entrada de índice: con subnodo pero sin sitio para el VCN", 0x18, largo as u64));
        }
        Some(l64(buf, off + largo - 8))
    } else {
        None
    };
    if banderas & ENT_ULTIMA == 0 {
        let hasta = 0x10 + clave_largo + if sub.is_some() { 8 } else { 0 };
        if hasta > largo {
            return Err(dano("entrada de índice: la clave no cabe en la entrada", largo as u64, hasta as u64));
        }
    }
    Ok(Entrada { off, largo, banderas, ref_: l64(buf, off), clave_largo, sub })
}

/// Un nodo de índice en memoria.
#[derive(Clone, Debug)]
pub struct NodoIndice {
    /// Raíz: el valor de `$INDEX_ROOT`. Bloque: los bytes del `INDX` ya sin fixups.
    pub buf: Vec<u8>,
    /// Dónde está el encabezado de índice.
    pub cab: usize,
    /// VCN del bloque, `None` para la raíz.
    pub vcn: Option<u64>,
}

impl NodoIndice {
    pub fn inicio(&self) -> usize {
        self.cab + l32(&self.buf, self.cab) as usize
    }

    pub fn fin(&self) -> usize {
        self.cab + l32(&self.buf, self.cab + 4) as usize
    }

    pub fn es_hoja(&self) -> bool {
        l32(&self.buf, self.cab + 0xC) & 1 == 0
    }

    pub fn poner_hoja(&mut self, hoja: bool) {
        let b = l32(&self.buf, self.cab + 0xC);
        e32(&mut self.buf, self.cab + 0xC, if hoja { b & !1 } else { b | 1 });
    }

    pub fn es_raiz(&self) -> bool {
        self.vcn.is_none()
    }

    /// Comprueba que el encabezado cabe y que las entradas llegan a una última.
    pub fn validar(&self) -> Result<(), Dano> {
        let ini = self.inicio();
        let fin = self.fin();
        if ini < self.cab + 0x10 || fin < ini || fin > self.buf.len() {
            return Err(dano("nodo de índice: los límites de las entradas salen del nodo", self.buf.len() as u64, fin as u64));
        }
        if !self.es_raiz() {
            let asig = self.cab + l32(&self.buf, self.cab + 8) as usize;
            if asig > self.buf.len() || fin > asig {
                return Err(dano("nodo de índice: el tamaño en uso pasa del asignado", asig as u64, fin as u64));
            }
        }
        self.entradas().map(|_| ())
    }

    /// Todas las entradas, la última incluida.
    pub fn entradas(&self) -> Result<Vec<Entrada>, Dano> {
        let mut v = Vec::new();
        let fin = self.fin();
        let mut off = self.inicio();
        loop {
            let e = analizar_entrada(&self.buf, off, fin)?;
            v.push(e);
            if e.es_ultima() {
                return Ok(v);
            }
            off += e.largo;
            if v.len() > 1 << 20 {
                return Err(dano("nodo de índice: demasiadas entradas", 1 << 20, v.len() as u64));
            }
        }
    }

    pub fn clave(&self, e: &Entrada) -> &[u8] {
        &self.buf[e.off + 0x10..e.off + 0x10 + e.clave_largo]
    }

    pub fn bytes_entrada(&self, e: &Entrada) -> &[u8] {
        &self.buf[e.off..e.off + e.largo]
    }

    fn poner_tamanos(&mut self, fin: usize) {
        e32(&mut self.buf, self.cab + 4, (fin - self.cab) as u32);
        if self.es_raiz() {
            e32(&mut self.buf, self.cab + 8, (fin - self.cab) as u32);
        }
    }

    /// Inserta `e` (una entrada completa) en `off`, si el nodo no pasa de `limite`
    /// bytes de fin de entradas.
    pub fn insertar(&mut self, off: usize, e: &[u8], limite: usize) -> bool {
        let fin = self.fin();
        if fin + e.len() > limite || off > fin {
            return false;
        }
        if self.es_raiz() {
            self.buf.splice(off..off, e.iter().copied());
        } else {
            if fin + e.len() > self.buf.len() {
                return false;
            }
            self.buf.copy_within(off..fin, off + e.len());
            self.buf[off..off + e.len()].copy_from_slice(e);
        }
        self.poner_tamanos(fin + e.len());
        true
    }

    /// Quita `largo` bytes de entrada en `off`.
    pub fn quitar(&mut self, off: usize, largo: usize) {
        let fin = self.fin();
        if off + largo > fin {
            return;
        }
        if self.es_raiz() {
            self.buf.drain(off..off + largo);
        } else {
            self.buf.copy_within(off + largo..fin, off);
            self.buf[fin - largo..fin].fill(0);
        }
        self.poner_tamanos(fin - largo);
    }

    /// Reemplaza el VCN de subnodo de la entrada en `off` (que ya tiene subnodo).
    pub fn poner_subnodo(&mut self, e: &Entrada, sub: u64) {
        if e.banderas & ENT_SUBNODO != 0 {
            e64(&mut self.buf, e.off + e.largo - 8, sub);
        }
    }
}

/// La entrada «última», con subnodo o sin él.
pub fn entrada_ultima(sub: Option<u64>) -> Vec<u8> {
    let largo = if sub.is_some() { 0x18 } else { 0x10 };
    let mut v = vec![0u8; largo];
    e16(&mut v, 8, largo as u16);
    e16(&mut v, 0xC, ENT_ULTIMA | if sub.is_some() { ENT_SUBNODO } else { 0 });
    if let Some(s) = sub {
        e64(&mut v, 0x10, s);
    }
    v
}

/// Una entrada de índice de nombres: referencia de archivo y su `$FILE_NAME`.
pub fn entrada_nombre(referencia: u64, clave: &[u8]) -> Vec<u8> {
    let largo = alinear8(0x10 + clave.len());
    let mut v = vec![0u8; largo];
    e64(&mut v, 0, referencia);
    e16(&mut v, 8, largo as u16);
    e16(&mut v, 0xA, clave.len() as u16);
    v[0x10..0x10 + clave.len()].copy_from_slice(clave);
    v
}

/// Una entrada de índice de vista (con clave y datos), como las de `$SDH`,
/// `$SII`, `$O` y `$R`.
pub fn entrada_vista(clave: &[u8], datos: &[u8]) -> Vec<u8> {
    let desp_datos = (0x10 + clave.len() + 3) & !3;
    let largo = alinear8(desp_datos + datos.len());
    let mut v = vec![0u8; largo];
    e16(&mut v, 0, desp_datos as u16);
    e16(&mut v, 2, datos.len() as u16);
    e16(&mut v, 8, largo as u16);
    e16(&mut v, 0xA, clave.len() as u16);
    v[0x10..0x10 + clave.len()].copy_from_slice(clave);
    v[desp_datos..desp_datos + datos.len()].copy_from_slice(datos);
    v
}

/// La misma entrada con el VCN de subnodo puesto (lo agrega o lo reemplaza).
pub fn con_subnodo(entrada: &[u8], sub: u64) -> Vec<u8> {
    let banderas = l16(entrada, 0xC);
    let mut v = entrada.to_vec();
    if banderas & ENT_SUBNODO != 0 {
        let n = v.len();
        e64(&mut v, n - 8, sub);
    } else {
        v.extend_from_slice(&sub.to_le_bytes());
        let n = v.len();
        e16(&mut v, 8, n as u16);
        e16(&mut v, 0xC, banderas | ENT_SUBNODO);
    }
    v
}

/// La misma entrada sin subnodo.
pub fn sin_subnodo(entrada: &[u8]) -> Vec<u8> {
    let banderas = l16(entrada, 0xC);
    if banderas & ENT_SUBNODO == 0 {
        return entrada.to_vec();
    }
    let mut v = entrada[..entrada.len() - 8].to_vec();
    let n = v.len();
    e16(&mut v, 8, n as u16);
    e16(&mut v, 0xC, banderas & !ENT_SUBNODO);
    v
}

/// Un nodo vacío (solo la entrada última) para un bloque de `tam` bytes.
pub fn bloque_nuevo(tam: usize, vcn: u64, hoja: bool, sub_ultima: Option<u64>) -> NodoIndice {
    let cant_usa = tam / TAM_SECTOR_PROTEGIDO + 1;
    let ini_entradas = alinear8(0x28 + 2 * cant_usa);
    let mut buf = vec![0u8; tam];
    buf[0..4].copy_from_slice(b"INDX");
    e16(&mut buf, 4, 0x28);
    e16(&mut buf, 6, cant_usa as u16);
    e64(&mut buf, 0x10, vcn);
    let ult = entrada_ultima(sub_ultima);
    e32(&mut buf, CAB_BLOQUE, (ini_entradas - CAB_BLOQUE) as u32);
    e32(&mut buf, CAB_BLOQUE + 4, (ini_entradas - CAB_BLOQUE + ult.len()) as u32);
    e32(&mut buf, CAB_BLOQUE + 8, (tam - CAB_BLOQUE) as u32);
    e32(&mut buf, CAB_BLOQUE + 0xC, if hoja { 0 } else { 1 });
    buf[ini_entradas..ini_entradas + ult.len()].copy_from_slice(&ult);
    e16(&mut buf, 0x28, 1);
    NodoIndice { buf, cab: CAB_BLOQUE, vcn: Some(vcn) }
}

/// El valor de una `$INDEX_ROOT` vacía.
pub fn raiz_nueva(tipo_indexado: u32, colacion: u32, tam_bloque: u32, tam_cluster: u32) -> Vec<u8> {
    let ult = entrada_ultima(None);
    let mut v = vec![0u8; 0x20 + ult.len()];
    e32(&mut v, 0, tipo_indexado);
    e32(&mut v, 4, colacion);
    e32(&mut v, 8, tam_bloque);
    v[0xC] = if tam_bloque >= tam_cluster { (tam_bloque / tam_cluster) as u8 } else { (tam_bloque / 512) as u8 };
    e32(&mut v, CAB_RAIZ, 0x10);
    e32(&mut v, CAB_RAIZ + 4, 0x10 + ult.len() as u32);
    e32(&mut v, CAB_RAIZ + 8, 0x10 + ult.len() as u32);
    v[0x20..].copy_from_slice(&ult);
    v
}

/// Compara dos claves según la colación del índice.
pub fn comparar_claves(mayus: &[u16], colacion: u32, a: &[u8], b: &[u8], ignorar_mayusculas: bool) -> Ordering {
    match colacion {
        COLACION_NOMBRE => {
            let na = unidades(a, 0x42, *a.get(0x40).unwrap_or(&0) as usize);
            let nb = unidades(b, 0x42, *b.get(0x40).unwrap_or(&0) as usize);
            if ignorar_mayusculas {
                texto::comparar_sin_mayusculas(mayus, &na, &nb)
            } else {
                texto::comparar_nombres(mayus, &na, &nb)
            }
        }
        COLACION_ENTERO => l32(a, 0).cmp(&l32(b, 0)),
        COLACION_HASH_SEGURIDAD => (l32(a, 0), l32(a, 4)).cmp(&(l32(b, 0), l32(b, 4))),
        COLACION_ENTEROS => {
            let n = a.len().min(b.len()) / 4;
            for i in 0..n {
                let o = l32(a, 4 * i).cmp(&l32(b, 4 * i));
                if o != Ordering::Equal {
                    return o;
                }
            }
            a.len().cmp(&b.len())
        }
        _ => a.cmp(b),
    }
}

/// La clave de búsqueda de un nombre en un índice `$I30` (un `$FILE_NAME`
/// con solo el nombre).
pub fn clave_de_nombre(nombre: &[u16]) -> Vec<u8> {
    let mut v = vec![0u8; 0x42 + 2 * nombre.len()];
    v[0x40] = nombre.len() as u8;
    for (i, u) in nombre.iter().enumerate() {
        e16(&mut v, 0x42 + 2 * i, *u);
    }
    v
}
