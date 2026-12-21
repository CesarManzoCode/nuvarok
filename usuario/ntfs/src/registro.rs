//! Registros de la MFT: matriz de actualización (fixups), encabezado y
//! atributos, leídos a un modelo en memoria (`Atributo`) y armados de vuelta.
//!
//! Un registro de archivo mide `tam_registro` bytes (1024 o 4096). Cada sector
//! de 512 bytes termina con una copia del número de actualización, y los dos
//! bytes originales están en la matriz del encabezado; así una escritura a
//! medias se nota al leer.

use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::*;
use crate::ejecuciones::{self, Ejecucion};
use crate::formato::*;

/// Datos de un atributo no residente (la lista de ejecuciones y los tres
/// tamaños; en un atributo comprimido o disperso, también el tamaño comprimido).
#[derive(Clone, Debug, Default)]
pub struct NoRes {
    pub runs: Vec<Ejecucion>,
    pub asignado: u64,
    pub real: u64,
    pub inicializado: u64,
    pub comprimido: u64,
    /// Logaritmo de la unidad de compresión, en clústeres (4 = 16 clústeres).
    pub unidad: u16,
}

#[derive(Clone, Debug)]
pub enum Datos {
    Res(Vec<u8>),
    No(NoRes),
}

/// Un atributo completo de un archivo (todas sus partes ya juntas).
#[derive(Clone, Debug)]
pub struct Atributo {
    pub tipo: u32,
    pub nombre: Vec<u16>,
    pub banderas: u16,
    pub id: u16,
    /// Byte de «indexado» de un atributo residente.
    pub indexado: u8,
    pub datos: Datos,
}

impl Atributo {
    pub fn residente(tipo: u32, nombre: &[u16], valor: Vec<u8>) -> Atributo {
        Atributo { tipo, nombre: nombre.to_vec(), banderas: 0, id: 0, indexado: 0, datos: Datos::Res(valor) }
    }

    pub fn es_residente(&self) -> bool {
        matches!(self.datos, Datos::Res(_))
    }

    /// El tamaño de los datos: el del valor, o el tamaño real si no es residente.
    pub fn tam(&self) -> u64 {
        match &self.datos {
            Datos::Res(v) => v.len() as u64,
            Datos::No(n) => n.real,
        }
    }

    pub fn valor(&self) -> Option<&Vec<u8>> {
        match &self.datos {
            Datos::Res(v) => Some(v),
            Datos::No(_) => None,
        }
    }

    pub fn valor_mut(&mut self) -> Option<&mut Vec<u8>> {
        match &mut self.datos {
            Datos::Res(v) => Some(v),
            Datos::No(_) => None,
        }
    }

    pub fn no_res(&self) -> Option<&NoRes> {
        match &self.datos {
            Datos::No(n) => Some(n),
            Datos::Res(_) => None,
        }
    }

    pub fn no_res_mut(&mut self) -> Option<&mut NoRes> {
        match &mut self.datos {
            Datos::No(n) => Some(n),
            Datos::Res(_) => None,
        }
    }
}

/// Un trozo de atributo tal como está en un registro (un atributo no
/// residente muy fragmentado se reparte en varios).
#[derive(Clone, Debug)]
pub struct Pieza {
    pub atributo: Atributo,
    pub vcn_ini: u64,
}

/// Encabezado de un registro de la MFT.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cabecera {
    pub lsn: u64,
    pub secuencia: u16,
    pub enlaces: u16,
    pub desp_atributos: u16,
    pub banderas: u16,
    pub usado: u32,
    /// Referencia al registro base (0 si este es el base).
    pub base: u64,
    pub siguiente_id: u16,
}

/// Quita la matriz de actualización: comprueba que cada sector termine con el
/// número de actualización y pone de vuelta los bytes originales.
pub fn quitar_fixups(buf: &mut [u8], desp_usa: usize, cant_usa: usize) -> Result<(), Dano> {
    quitar_fixups_desde(buf, desp_usa, cant_usa, 0x28)
}

/// Igual que `quitar_fixups`, con el menor desplazamiento permitido para la
/// matriz (las páginas de reinicio del diario la ponen en 0x1E).
pub fn quitar_fixups_desde(buf: &mut [u8], desp_usa: usize, cant_usa: usize, minimo: usize) -> Result<(), Dano> {
    let sectores = buf.len() / TAM_SECTOR_PROTEGIDO;
    if cant_usa != sectores + 1 {
        return Err(dano("matriz de actualización: cantidad de entradas distinta de sectores + 1", (sectores + 1) as u64, cant_usa as u64));
    }
    if desp_usa < minimo || desp_usa + 2 * cant_usa > buf.len() {
        return Err(dano("matriz de actualización: sale del registro", (buf.len() - 2 * cant_usa) as u64, desp_usa as u64));
    }
    let usn = l16(buf, desp_usa);
    for i in 1..cant_usa {
        let fin = i * TAM_SECTOR_PROTEGIDO - 2;
        let v = l16(buf, fin);
        if v != usn {
            return Err(dano("matriz de actualización: el sector no termina con el número de actualización (escritura a medias)", usn as u64, v as u64));
        }
        let orig = [buf[desp_usa + 2 * i], buf[desp_usa + 2 * i + 1]];
        buf[fin] = orig[0];
        buf[fin + 1] = orig[1];
    }
    Ok(())
}

/// Pone la matriz de actualización: guarda los dos últimos bytes de cada sector
/// en la matriz y los reemplaza por un número de actualización nuevo.
pub fn poner_fixups(buf: &mut [u8], desp_usa: usize, cant_usa: usize) {
    let mut usn = l16(buf, desp_usa).wrapping_add(1);
    if usn == 0 || usn == 0xFFFF {
        usn = 1;
    }
    e16(buf, desp_usa, usn);
    for i in 1..cant_usa {
        let fin = i * TAM_SECTOR_PROTEGIDO - 2;
        if fin + 2 > buf.len() || desp_usa + 2 * i + 2 > buf.len() {
            break;
        }
        buf[desp_usa + 2 * i] = buf[fin];
        buf[desp_usa + 2 * i + 1] = buf[fin + 1];
        e16(buf, fin, usn);
    }
}

/// Lee el encabezado y los atributos de un registro ya sin fixups.
pub fn analizar(buf: &[u8]) -> Result<(Cabecera, Vec<Pieza>), Dano> {
    if buf.len() < 0x40 {
        return Err(dano("registro MFT: más corto que su encabezado", 0x40, buf.len() as u64));
    }
    if &buf[0..4] != b"FILE" {
        return Err(dano("registro MFT: la firma no es «FILE»", u32::from_le_bytes(*b"FILE") as u64, l32(buf, 0) as u64));
    }
    let cab = Cabecera {
        lsn: l64(buf, 8),
        secuencia: l16(buf, 0x10),
        enlaces: l16(buf, 0x12),
        desp_atributos: l16(buf, 0x14),
        banderas: l16(buf, 0x16),
        usado: l32(buf, 0x18),
        base: l64(buf, 0x20),
        siguiente_id: l16(buf, 0x28),
    };
    let desp = cab.desp_atributos as usize;
    if desp < 0x30 || desp % 8 != 0 || desp + 8 > buf.len() {
        return Err(dano("registro MFT: el primer atributo está fuera del registro", 0x38, desp as u64));
    }
    let limite = cab.usado as usize;
    if limite < desp + 4 || limite > buf.len() {
        return Err(dano("registro MFT: los bytes en uso no caben en el registro", buf.len() as u64, limite as u64));
    }
    let mut piezas = Vec::new();
    let mut off = desp;
    loop {
        if off + 4 > limite {
            return Err(dano("registro MFT: falta la marca de fin de atributos", limite as u64, off as u64));
        }
        let tipo = l32(buf, off);
        if tipo == FIN_DE_ATRIBUTOS {
            break;
        }
        let largo = l32(buf, off + 4) as usize;
        if largo < 0x18 || largo % 8 != 0 || off + largo > limite {
            return Err(dano("registro MFT: largo de atributo inválido", (limite - off) as u64, largo as u64));
        }
        let a = &buf[off..off + largo];
        let no_res = a[8] != 0;
        let nlen = a[9] as usize;
        let noff = l16(a, 10) as usize;
        let banderas = l16(a, 12);
        let id = l16(a, 14);
        let nombre = if nlen > 0 {
            if noff < 0x10 || noff + nlen * 2 > largo {
                return Err(dano("registro MFT: el nombre de un atributo sale del atributo", largo as u64, (noff + nlen * 2) as u64));
            }
            unidades(a, noff, nlen)
        } else {
            Vec::new()
        };
        if !no_res {
            let vlen = l32(a, 0x10) as usize;
            let voff = l16(a, 0x14) as usize;
            if voff < 0x18 || voff + vlen > largo {
                return Err(dano("registro MFT: el valor de un atributo residente sale del atributo", largo as u64, (voff + vlen) as u64));
            }
            piezas.push(Pieza {
                atributo: Atributo { tipo, nombre, banderas, id, indexado: a[0x16], datos: Datos::Res(a[voff..voff + vlen].to_vec()) },
                vcn_ini: 0,
            });
        } else {
            if largo < 0x40 {
                return Err(dano("registro MFT: atributo no residente más corto que su encabezado", 0x40, largo as u64));
            }
            let vini = l64(a, 0x10);
            let roff = l16(a, 0x20) as usize;
            if roff < 0x40 || roff > largo {
                return Err(dano("registro MFT: la lista de ejecuciones sale del atributo", largo as u64, roff as u64));
            }
            let comprimido = if roff >= 0x48 { l64(a, 0x40) } else { 0 };
            let runs = ejecuciones::decodificar(&a[roff..], vini)
                .map_err(|t| dano(t, 0, off as u64))?;
            piezas.push(Pieza {
                atributo: Atributo {
                    tipo,
                    nombre,
                    banderas,
                    id,
                    indexado: 0,
                    datos: Datos::No(NoRes {
                        runs,
                        asignado: l64(a, 0x28),
                        real: l64(a, 0x30),
                        inicializado: l64(a, 0x38),
                        comprimido,
                        unidad: l16(a, 0x22),
                    }),
                },
                vcn_ini: vini,
            });
        }
        off += largo;
    }
    Ok((cab, piezas))
}

// ---------------------------------------------------------------------------
// Armado
// ---------------------------------------------------------------------------

/// Tamaño de un atributo residente con un valor de `vlen` bytes.
pub fn tam_residente(a: &Atributo, vlen: usize) -> usize {
    let voff = alinear8(0x18 + a.nombre.len() * 2);
    alinear8(voff + vlen)
}

/// Largo del encabezado fijo de un atributo no residente.
pub fn cabecera_no_residente(a: &Atributo) -> usize {
    if a.banderas & (ATR_COMPRIMIDO | ATR_DISPERSO) != 0 { 0x48 } else { 0x40 }
}

/// Tamaño de un atributo no residente con `bytes_runs` bytes de pares de mapeo.
pub fn tam_no_residente(a: &Atributo, bytes_runs: usize) -> usize {
    let h = cabecera_no_residente(a);
    alinear8(alinear8(h + a.nombre.len() * 2) + bytes_runs)
}

/// El tamaño que ocupa el atributo entero en un registro.
pub fn tam_atributo(a: &Atributo) -> usize {
    match &a.datos {
        Datos::Res(v) => tam_residente(a, v.len()),
        Datos::No(n) => tam_no_residente(a, ejecuciones::tam_codificado(&n.runs)),
    }
}

pub fn serializar_residente(a: &Atributo, valor: &[u8]) -> Vec<u8> {
    let total = tam_residente(a, valor.len());
    let mut v = vec![0u8; total];
    let voff = alinear8(0x18 + a.nombre.len() * 2);
    e32(&mut v, 0, a.tipo);
    e32(&mut v, 4, total as u32);
    v[8] = 0;
    v[9] = a.nombre.len() as u8;
    e16(&mut v, 10, 0x18);
    e16(&mut v, 12, a.banderas);
    e16(&mut v, 14, a.id);
    e32(&mut v, 0x10, valor.len() as u32);
    e16(&mut v, 0x14, voff as u16);
    v[0x16] = a.indexado;
    for (i, u) in a.nombre.iter().enumerate() {
        e16(&mut v, 0x18 + 2 * i, *u);
    }
    v[voff..voff + valor.len()].copy_from_slice(valor);
    v
}

/// Arma un atributo no residente con las ejecuciones `runs` (un trozo de la
/// lista completa) que cubren desde `vcn_ini`. Solo el primer trozo lleva los
/// tamaños.
pub fn serializar_no_residente(a: &Atributo, n: &NoRes, runs: &[Ejecucion], vcn_ini: u64, primera: bool) -> Vec<u8> {
    let h = cabecera_no_residente(a);
    let mut bytes = Vec::new();
    ejecuciones::codificar(runs, &mut bytes);
    let roff = alinear8(h + a.nombre.len() * 2);
    let total = alinear8(roff + bytes.len());
    let mut v = vec![0u8; total];
    e32(&mut v, 0, a.tipo);
    e32(&mut v, 4, total as u32);
    v[8] = 1;
    v[9] = a.nombre.len() as u8;
    e16(&mut v, 10, h as u16);
    e16(&mut v, 12, a.banderas);
    e16(&mut v, 14, a.id);
    let cubre = ejecuciones::clusteres(runs);
    e64(&mut v, 0x10, vcn_ini);
    e64(&mut v, 0x18, (vcn_ini + cubre).wrapping_sub(1));
    e16(&mut v, 0x20, roff as u16);
    e16(&mut v, 0x22, n.unidad);
    if primera {
        e64(&mut v, 0x28, n.asignado);
        e64(&mut v, 0x30, n.real);
        e64(&mut v, 0x38, n.inicializado);
        if h == 0x48 {
            e64(&mut v, 0x40, n.comprimido);
        }
    }
    for (i, u) in a.nombre.iter().enumerate() {
        e16(&mut v, h + 2 * i, *u);
    }
    v[roff..roff + bytes.len()].copy_from_slice(&bytes);
    v
}

/// Dónde empiezan los atributos de un registro de `tam` bytes y cuántos bytes
/// caben para atributos (sin la marca de fin).
pub fn espacio_atributos(tam: usize) -> (usize, usize) {
    let cant_usa = tam / TAM_SECTOR_PROTEGIDO + 1;
    let desp = alinear8(0x30 + 2 * cant_usa);
    (desp, tam - desp - 8)
}

/// Arma un registro de `tam` bytes con los atributos ya serializados en
/// `piezas` (en orden). `None` si no caben.
pub fn armar_registro(tam: usize, numero: u64, cab: &Cabecera, piezas: &[Vec<u8>]) -> Option<Vec<u8>> {
    let cant_usa = tam / TAM_SECTOR_PROTEGIDO + 1;
    let (desp, capacidad) = espacio_atributos(tam);
    let total: usize = piezas.iter().map(|p| p.len()).sum();
    if total > capacidad {
        return None;
    }
    let mut v = vec![0u8; tam];
    v[0..4].copy_from_slice(b"FILE");
    e16(&mut v, 4, 0x30);
    e16(&mut v, 6, cant_usa as u16);
    e64(&mut v, 8, cab.lsn);
    e16(&mut v, 0x10, cab.secuencia);
    e16(&mut v, 0x12, cab.enlaces);
    e16(&mut v, 0x14, desp as u16);
    e16(&mut v, 0x16, cab.banderas);
    let mut off = desp;
    for p in piezas {
        v[off..off + p.len()].copy_from_slice(p);
        off += p.len();
    }
    e32(&mut v, off, FIN_DE_ATRIBUTOS);
    e32(&mut v, 0x18, (off + 8) as u32);
    e32(&mut v, 0x1C, tam as u32);
    e64(&mut v, 0x20, cab.base);
    e16(&mut v, 0x28, cab.siguiente_id);
    e32(&mut v, 0x2C, numero as u32);
    e16(&mut v, 0x30, 1);
    poner_fixups(&mut v, 0x30, cant_usa);
    Some(v)
}

/// Un registro libre: con la firma y las marcas de sector, sin la bandera de en
/// uso, con la secuencia dada.
pub fn registro_libre(tam: usize, numero: u64, secuencia: u16) -> Vec<u8> {
    let cab = Cabecera { secuencia, banderas: 0, ..Cabecera::default() };
    armar_registro(tam, numero, &cab, &[]).unwrap_or_else(|| vec![0u8; tam])
}
