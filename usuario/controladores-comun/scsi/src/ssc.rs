//! Cintas (SSC): sus órdenes y sus respuestas. La cuenta de leer y escribir va en
//! bytes con bloques variables y en bloques con `fijo`.

use crate::cdb::Cdb;
use crate::{be16, be24, be32, be64, byte};

pub fn limites_bloque() -> Cdb {
    Cdb::de::<6>(0x05)
}

pub fn rebobinar(ya: bool) -> Cdb {
    Cdb::de::<6>(0x01).con(1, u8::from(ya))
}

/// `callar`: un bloque más corto que lo pedido no es un fallo. No va con `fijo`.
pub fn leer(fijo: bool, callar: bool, cuenta: u32) -> Cdb {
    Cdb::de::<6>(0x08).con(1, u8::from(callar && !fijo) << 1 | u8::from(fijo)).con24(2, cuenta)
}

pub fn escribir(fijo: bool, cuenta: u32) -> Cdb {
    Cdb::de::<6>(0x0a).con(1, u8::from(fijo)).con24(2, cuenta)
}

/// Escribe marcas de archivo; con 0 y sin `ya`, solo baja al medio lo guardado.
pub fn marcas(ya: bool, cuantas: u32) -> Cdb {
    Cdb::de::<6>(0x10).con(1, u8::from(ya)).con24(2, cuantas)
}

/// Qué se salta con `saltar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Salto {
    Bloques = 0,
    Marcas = 1,
    /// Al final de lo grabado; la cuenta no vale.
    FinDatos = 3,
}

/// Hacia adelante, o hacia atrás con `cuenta` negativa. Van 24 bits: `None` si no cabe.
pub fn saltar(que: Salto, cuenta: i32) -> Option<Cdb> {
    (-(1 << 23)..1 << 23).contains(&cuenta).then(|| Cdb::de::<6>(0x11).con(1, que as u8).con24(2, cuenta as u32 & 0xff_ffff))
}

/// A una posición de las de `posicion`; con `particion`, cambia antes a ella.
pub fn ir(ya: bool, bloque: u32, particion: Option<u8>) -> Cdb {
    Cdb::de::<10>(0x2b)
        .con(1, u8::from(particion.is_some()) << 1 | u8::from(ya))
        .con32(3, bloque)
        .con(8, particion.unwrap_or(0))
}

pub fn ir16(ya: bool, bloque: u64, particion: Option<u8>) -> Cdb {
    Cdb::de::<16>(0x92)
        .con(1, u8::from(particion.is_some()) << 1 | u8::from(ya))
        .con(3, particion.unwrap_or(0))
        .con64(4, bloque)
}

/// Contesta `LARGO_POSICION` bytes.
pub fn posicion() -> Cdb {
    Cdb::de::<10>(0x34)
}

/// Contesta `LARGO_POSICION_LARGA` bytes.
pub fn posicion_larga() -> Cdb {
    Cdb::de::<10>(0x34).con(1, 6)
}

pub const LARGO_POSICION: usize = 20;
pub const LARGO_POSICION_LARGA: usize = 32;

/// Borra desde donde está; `todo` llega hasta el final de la cinta y tarda horas.
pub fn borrar(ya: bool, todo: bool) -> Cdb {
    Cdb::de::<6>(0x19).con(1, u8::from(ya) << 1 | u8::from(todo))
}

/// FORMAT MEDIUM: deja la cinta en blanco con una sola partición o, con
/// `partes`, con las de la página de modo 0x11.
pub fn formatear(partes: bool) -> Cdb {
    Cdb::de::<6>(0x04).con(2, u8::from(partes))
}

pub fn cargar(ya: bool, cargar: bool, tensar: bool) -> Cdb {
    Cdb::de::<6>(0x1b).con(1, u8::from(ya)).con(4, u8::from(tensar) << 1 | u8::from(cargar))
}

/// Densidades que admite la unidad, o el medio puesto.
pub fn densidades(del_medio: bool, largo: u16) -> Cdb {
    Cdb::de::<10>(0x44).con(1, u8::from(del_medio)).con16(7, largo)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LimitesCinta {
    /// Bytes de un bloque, y de cuánto en cuánto (como exponente de dos).
    pub minimo: u16,
    pub maximo: u32,
    pub granularidad: u8,
}

pub fn leer_limites(b: &[u8]) -> Option<LimitesCinta> {
    (b.len() >= 6).then(|| LimitesCinta { minimo: be16(b, 4), maximo: be24(b, 1), granularidad: b[0] & 0x1f })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Posicion {
    pub comienzo: bool,
    pub fin: bool,
    pub particion: u32,
    /// `None` si la unidad no la sabe.
    pub bloque: Option<u64>,
    /// Marcas de archivo desde el comienzo; solo en la forma larga.
    pub archivo: Option<u64>,
}

pub fn leer_posicion(b: &[u8]) -> Option<Posicion> {
    (b.len() >= LARGO_POSICION).then(|| Posicion {
        comienzo: b[0] & 0x80 != 0,
        fin: b[0] & 0x40 != 0,
        particion: u32::from(b[1]),
        // Bit 2: no se sabe; bit 1: no cabe en 32 bits.
        bloque: (b[0] & 0x06 == 0).then(|| u64::from(be32(b, 4))),
        archivo: None,
    })
}

pub fn leer_posicion_larga(b: &[u8]) -> Option<Posicion> {
    (b.len() >= LARGO_POSICION_LARGA).then(|| Posicion {
        comienzo: byte(b, 0) & 0x80 != 0,
        fin: byte(b, 0) & 0x40 != 0,
        particion: be32(b, 4),
        bloque: (b[0] & 0x04 == 0).then(|| be64(b, 8)),
        archivo: (b[0] & 0x08 == 0).then(|| be64(b, 16)),
    })
}
