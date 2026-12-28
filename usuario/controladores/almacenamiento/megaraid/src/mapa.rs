//! El mapa de RAID de las Fusion: dónde está cada bloque de un volumen, para
//! mandar la orden derecho al disco (la vía rápida) sin que la calcule el
//! firmware. Con el mapa se sabe también qué región se aparta.
//!
//! Lo escribe el firmware, así que nada de él se usa sin comprobar: ante
//! cualquier duda la orden va por el firmware, que sabe hacerla siempre.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use lsi::memoria::{le16, le32, poner16};

use crate::chip::Modelo;

const NADIE: u16 = 0xffff;
const NVME: u8 = 5;
/// Lo que un NVMe admite con lista de tramos; de ahí en adelante pide la suya.
const MAX_NVME: u32 = 4 * 4096;
/// Un espejo más grande lo escribe mejor el firmware.
const MAX_ESPEJO: u32 = 32 * 1024;
const OPTIMO: u8 = 3;
/// Protección que calcula la controladora (PI).
const PROTEGIDO: u32 = 8;
/// Órdenes de más en un disco para leer del otro.
const VENTAJA: u16 = 4;
const MAX_DISCOS: usize = 512;

const BYTES_VOLUMEN: usize = 2528;
const BYTES_CONJUNTO: usize = 64;
const BYTES_DISCO: usize = 8;
const BRAZOS: usize = 0x80;
const TRECHOS: usize = 0xa0;
const BYTES_TRECHO: usize = 296;
const MAX_TRECHOS: u8 = 8;
const MAX_BRAZOS: usize = 32;

/// Candados de región.
const LECTURA_COMPARTIDA: u8 = 1;
const EXCLUSIVO: u8 = 3;

/// Cómo viene el mapa, según el firmware.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Forma {
    /// Hasta 64 volúmenes.
    Antigua,
    /// Hasta 256.
    Extendida,
    /// Con una tabla que dice dónde está cada parte; lleva sus bytes.
    Dinamica(usize),
}

impl Forma {
    pub fn largo(self) -> usize {
        match self {
            Forma::Antigua => 10408 + 64 * BYTES_VOLUMEN,
            Forma::Extendida => 18728 + 256 * BYTES_VOLUMEN,
            Forma::Dinamica(largo) => largo,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Tabla {
    desde: usize,
    cuantas: usize,
}

pub struct Mapa {
    b: Vec<u8>,
    discos: Tabla,
    destinos: Tabla,
    /// Los números de volumen van en dos bytes.
    anchos: bool,
    conjuntos: Tabla,
    volumenes: Tabla,
    plazo: u8,
}

/// Una lectura o escritura SCSI.
#[derive(Clone, Copy)]
pub struct Traslado {
    pub lba: u64,
    pub bloques: u32,
    pub leer: bool,
}

/// Lo que el mapa dice de una orden a un volumen.
#[derive(Clone, Copy, Default)]
pub struct Camino {
    pub destino: u16,
    pub secuencia: u16,
    pub plazo: u16,
    pub region: u64,
    pub region_largo: u32,
    pub candado: u8,
    /// Trecho (bits 5 a 7) y brazo (0 a 4).
    pub brazo: u8,
    /// El volumen no necesita candado de región.
    pub sin_candado: bool,
    /// Procesador de la controladora que la atiende.
    pub procesador: u16,
    /// La escritura directa no pasa por la caché.
    pub sin_cache: bool,
    pub rapida: Option<Rapida>,
}

/// Por dónde va una orden derecho al disco.
#[derive(Clone, Copy)]
pub struct Rapida {
    pub asa: u16,
    pub disco: u16,
    pub bloque: u64,
    pub lun: [u8; 8],
    /// La otra copia: de dónde se puede leer también.
    pub copia: Option<(u16, u16)>,
    /// La otra copia de una escritura: va en una segunda petición.
    pub espejo: Option<u16>,
}

struct Lugar {
    asa: u16,
    disco: u16,
    interfaz: u8,
    bloque: u64,
    brazo: u8,
    copia: Option<(u16, u16, u8)>,
}

/// Un volumen dentro del mapa: exactamente `BYTES_VOLUMEN`.
struct Volumen<'a>(&'a [u8]);

impl Volumen<'_> {
    fn u8(&self, d: usize) -> u8 {
        self.0.get(d).copied().unwrap_or(0)
    }

    fn u64(&self, d: usize) -> u64 {
        lsi::memoria::le64(self.0, d)
    }

    fn puede(&self, bit: u32) -> bool {
        le32(self.0, 0) >> bit & 1 != 0
    }

    fn trechos(&self) -> u8 {
        self.u8(0x10)
    }

    fn nivel(&self) -> u8 {
        self.u8(0x11)
    }

    fn corrimiento(&self) -> u8 {
        self.u8(0x12)
    }

    fn brazos(&self) -> u8 {
        self.u8(0x13)
    }

    fn brazos_de_datos(&self) -> u8 {
        self.u8(0x14)
    }

    /// `(trecho, bloque)` de una fila cuando el volumen tiene varios trechos.
    fn trecho(&self, fila: u64) -> Option<(u8, u64)> {
        for t in 0..self.trechos().min(MAX_TRECHOS) {
            let base = TRECHOS + usize::from(t) * BYTES_TRECHO;
            for q in 0..(le32(self.0, base + 32) as usize).min(8) {
                let d = base + 40 + q * 32;
                let (primera, ultima, dentro) = (self.u64(d), self.u64(d + 8), self.u64(d + 16));
                let paso = u64::from(le32(self.0, d + 24));
                if paso == 0 {
                    return None;
                }
                if fila >= primera && fila <= ultima && (fila - primera) % paso == 0 {
                    let en_trecho = ((fila - primera) / paso).checked_add(dentro)?;
                    return Some((t, correr(en_trecho, self.corrimiento())?));
                }
            }
        }
        None
    }

    /// Qué procesador de la controladora pide el volumen en el byte `d`.
    fn procesador(&self, d: usize) -> u16 {
        match (self.u8(d) >> 1 & 1, self.u8(d) >> 2 & 1) {
            (1, 1) => 0xf,
            (0, 1) => 1,
            _ => 0,
        }
    }
}

fn correr(v: u64, bits: u8) -> Option<u64> {
    v.checked_mul(1u64.checked_shl(u32::from(bits))?)
}

impl Mapa {
    pub fn leer(forma: Forma, b: Vec<u8>) -> Result<Mapa, Fallo> {
        let mal = |que: &str| Err(Fallo::protocolo(format!("el mapa de RAID {}", que)));
        let mut m = Mapa {
            b,
            discos: Tabla::default(),
            destinos: Tabla::default(),
            anchos: false,
            conjuntos: Tabla::default(),
            volumenes: Tabla::default(),
            plazo: 0,
        };
        match forma {
            Forma::Antigua => {
                let volumenes = le32(&m.b, 24) as usize;
                if volumenes > 64 {
                    return mal("trae más de 64 volúmenes");
                }
                if le32(&m.b, 0) as usize != 10408 + volumenes * BYTES_VOLUMEN {
                    return mal("no mide lo que dice");
                }
                m.destinos = Tabla { desde: 32, cuantas: 128 };
                m.plazo = m.b[160];
                m.conjuntos = Tabla { desde: 168, cuantas: 128 };
                m.discos = Tabla { desde: 8360, cuantas: 256 };
                m.volumenes = Tabla { desde: 10408, cuantas: volumenes };
            }
            Forma::Extendida => {
                let volumenes = usize::from(le16(&m.b, 32));
                if volumenes > 256 {
                    return mal("trae más de 256 volúmenes");
                }
                m.plazo = m.b[24];
                m.discos = Tabla { desde: 40, cuantas: 256 };
                m.destinos = Tabla { desde: 2088, cuantas: 256 };
                m.conjuntos = Tabla { desde: 2344, cuantas: 256 };
                m.volumenes = Tabla { desde: 18728, cuantas: volumenes };
            }
            Forma::Dinamica(_) => {
                let volumenes = usize::from(le16(&m.b, 44));
                m.plazo = m.b.get(36).copied().unwrap_or(0);
                m.anchos = true;
                let tabla = le32(&m.b, 4) as usize;
                let datos = tabla.saturating_add(le32(&m.b, 8) as usize);
                for i in 0..(le32(&m.b, 12) as usize).min(16) {
                    let d = tabla.saturating_add(i * 16);
                    if d.saturating_add(16) > m.b.len() {
                        return mal("tiene su tabla fuera");
                    }
                    let parte = Tabla { desde: datos.saturating_add(le32(&m.b, d + 4) as usize), cuantas: le32(&m.b, d + 12) as usize };
                    match le32(&m.b, d) {
                        0 => m.discos = parte,
                        1 => m.destinos = parte,
                        2 => m.conjuntos = parte,
                        3 => m.volumenes = parte,
                        _ => {}
                    }
                }
                if m.volumenes.cuantas < volumenes {
                    return mal("trae menos volúmenes de los que dice");
                }
                m.volumenes.cuantas = volumenes;
            }
        }
        let paso_destinos = if m.anchos { 2 } else { 1 };
        let partes = [(m.discos, BYTES_DISCO), (m.destinos, paso_destinos), (m.conjuntos, BYTES_CONJUNTO), (m.volumenes, BYTES_VOLUMEN)];
        if partes.iter().any(|(t, paso)| t.cuantas.saturating_mul(*paso).saturating_add(t.desde) > m.b.len()) {
            return mal("tiene una parte fuera");
        }
        Ok(m)
    }

    pub fn cuantos(&self) -> usize {
        self.volumenes.cuantas
    }

    /// La lista con que se le dice al firmware qué mapa se tiene: volumen y
    /// número de secuencia de cada uno.
    pub fn sincronia(&self) -> Vec<u8> {
        let mut lista = alloc::vec![0u8; self.volumenes.cuantas * 4];
        for (i, e) in lista.chunks_exact_mut(4).enumerate() {
            let d = self.volumenes.desde + i * BYTES_VOLUMEN;
            e[0] = le16(&self.b, d + 0x18) as u8;
            poner16(e, 2, le16(&self.b, d + 0x1e));
        }
        lista
    }

    fn volumen(&self, id: u16) -> Option<Volumen<'_>> {
        let i = usize::from(id);
        if i >= self.destinos.cuantas {
            return None;
        }
        let ld = if self.anchos { usize::from(le16(&self.b, self.destinos.desde + i * 2)) } else { usize::from(self.b[self.destinos.desde + i]) };
        if ld >= self.volumenes.cuantas {
            return None;
        }
        let desde = self.volumenes.desde + ld * BYTES_VOLUMEN;
        let v = Volumen(self.b.get(desde..desde + BYTES_VOLUMEN)?);
        // El volumen se nombra a sí mismo: si no coincide, el mapa no es de fiar.
        (le16(v.0, 0x18) == id).then_some(v)
    }

    /// `(asa, interfaz)` de un disco.
    pub fn disco(&self, disco: u16) -> Option<(u16, u8)> {
        let i = usize::from(disco);
        if disco == NADIE || i >= self.discos.cuantas {
            return None;
        }
        let d = self.discos.desde + i * BYTES_DISCO;
        let asa = le16(&self.b, d);
        (asa != NADIE && asa != 0).then(|| (asa, self.b[d + 3]))
    }

    fn del_conjunto(&self, conjunto: u16, brazo: usize) -> Option<u16> {
        if usize::from(conjunto) >= self.conjuntos.cuantas || brazo >= MAX_BRAZOS {
            return None;
        }
        Some(le16(&self.b, self.conjuntos.desde + usize::from(conjunto) * BYTES_CONJUNTO + brazo * 2)).filter(|d| *d != NADIE)
    }

    /// Dónde cae el bloque `resto` de una franja. Anota en el camino el brazo
    /// y, si falta el disco, el candado que hace falta para reconstruir.
    fn lugar(&self, m: Modelo, v: &Volumen, franja: u64, resto: u64, c: &mut Camino) -> Option<Lugar> {
        let datos = u64::from(v.brazos_de_datos());
        let fila = franja / datos;
        let mut brazo = if v.nivel() == 6 {
            let brazos = u64::from(v.brazos());
            if brazos == 0 {
                return None;
            }
            // Los datos siguen a Q, que se corre un brazo por fila.
            let q = brazos - 1 - fila % brazos;
            ((q + 1 + franja % datos) % brazos) as usize
        } else {
            let vuelta = u64::from(v.u8(0x1c));
            if vuelta == 0 || vuelta > MAX_BRAZOS as u64 {
                return None;
            }
            usize::from(v.u8(BRAZOS + (franja % vuelta) as usize))
        };
        let (trecho, bloque) = if v.trechos() == 1 { (0, correr(fila, v.corrimiento())?) } else { v.trecho(fila)? };
        let base = TRECHOS + usize::from(trecho) * BYTES_TRECHO;
        let conjunto = le16(v.0, base + 24);
        let bloque = bloque.checked_add(resto)?.checked_add(v.u64(base + 8))?;
        let mut disco = self.del_conjunto(conjunto, brazo);
        let mut copia = None;
        if v.nivel() == 1 {
            let otro = self.del_conjunto(conjunto, brazo + 1);
            if disco.is_none() {
                disco = otro;
                brazo += 1;
            } else {
                copia = otro.and_then(|d| self.disco(d).map(|(asa, interfaz)| (d, asa, interfaz)));
            }
        }
        if disco.is_none() && v.nivel() >= 5 && (m == Modelo::Thunderbolt || m == Modelo::Invader && v.u8(0x1d) != 0) {
            c.candado = EXCLUSIVO;
        }
        c.brazo = trecho << 5 | (brazo as u8 & 0x1f);
        let disco = disco?;
        let (asa, interfaz) = self.disco(disco)?;
        Some(Lugar { asa, disco, interfaz, bloque, brazo: brazo as u8, copia })
    }

    /// Lo que hay que decir de una lectura o escritura de `bytes`. `pares`: se
    /// pueden mandar dos peticiones por orden. `None`: el mapa no la explica.
    pub fn camino(&self, m: Modelo, id: u16, t: &Traslado, bytes: u32, pares: bool) -> Option<Camino> {
        let v = self.volumen(id)?;
        let datos = u64::from(v.brazos_de_datos());
        let corrimiento = v.corrimiento();
        // Con cero brazos de datos los trechos son desiguales.
        if datos == 0 || corrimiento > 24 || v.trechos() == 0 || v.trechos() > MAX_TRECHOS || t.bloques == 0 {
            return None;
        }
        let franja = 1u64 << corrimiento;
        let ultimo = t.lba.checked_add(u64::from(t.bloques) - 1)?;
        // Fuera del volumen no se calcula nada: caería en otro.
        if ultimo >= v.u64(0x08) {
            return None;
        }
        let (primera, final_) = (t.lba >> corrimiento, ultimo >> corrimiento);
        let (resto, resto_final) = (t.lba & (franja - 1), ultimo & (franja - 1));
        let (fila, fila_final) = (primera / datos, final_ / datos);

        // La región que se aparta: en una franja, lo justo; en una fila, la
        // franja entera; en varias, desde donde empieza hasta donde acaba.
        let mut region = correr(fila, corrimiento)?;
        let mut largo = franja;
        if fila == fila_final {
            if primera == final_ {
                region += resto;
                largo = u64::from(t.bloques);
            }
        } else {
            if primera == (fila + 1) * datos - 1 {
                region += resto;
                largo = franja - resto;
            }
            largo += (fila_final - fila - 1) * franja;
            largo += if final_ == fila_final * datos { resto_final + 1 } else { franja };
        }

        let al_leer = v.u8(0x1d);
        let al_escribir = v.u8(0x1b);
        let plazo = if v.u8(0x2c) != 0 { v.u8(0x2c) } else { self.plazo };
        let mut c = Camino {
            destino: id,
            secuencia: le16(v.0, 0x1e),
            plazo: u16::from(plazo),
            region,
            region_largo: u32::try_from(largo).ok()?,
            candado: match (m, t.leer) {
                (Modelo::Invader, true) => al_leer,
                (Modelo::Thunderbolt, true) => LECTURA_COMPARTIDA,
                (Modelo::Invader | Modelo::Thunderbolt, false) => al_escribir,
                _ => 0,
            },
            sin_candado: v.puede(26),
            ..Camino::default()
        };
        let (capaz, cruza) = if t.leer { (v.puede(21), v.puede(23)) } else { (v.puede(20), v.puede(22)) };
        let protegido = le32(v.0, 0) >> 4 & 0xf == PROTEGIDO;
        if v.puede(0) && capaz && (primera == final_ || cruza) {
            let lugar = self.lugar(m, &v, primera, resto, &mut c);
            if !protegido {
                c.rapida = lugar.and_then(|l| rapida(m, &v, &l, t.leer, bytes, pares));
            }
        } else if t.leer {
            for f in primera..=final_ {
                if self.lugar(m, &v, f, resto, &mut c).is_none() {
                    break;
                }
            }
        }
        // Afinidad: lectura y escritura directas, y luego las del firmware.
        c.procesador = v.procesador(0x38 + usize::from(!t.leer) + if c.rapida.is_some() { 0 } else { 2 });
        c.sin_cache = c.rapida.is_some() && !t.leer && v.nivel() <= 1 && v.puede(29);
        Some(c)
    }
}

fn rapida(m: Modelo, v: &Volumen, l: &Lugar, leer: bool, bytes: u32, pares: bool) -> Option<Rapida> {
    let cabe = |interfaz: u8| interfaz != NVME || bytes <= MAX_NVME;
    if !cabe(l.interfaz) || l.copia.is_some_and(|(_, _, i)| !cabe(i)) {
        return None;
    }
    let espejo = if v.nivel() == 1 && !leer {
        // Las dos copias o ninguna: si falta una, lo resuelve el firmware.
        if m != Modelo::Ventura || !pares || bytes > MAX_ESPEJO {
            return None;
        }
        Some(l.copia?.1)
    } else {
        None
    };
    let mut lun = [0u8; 8];
    lun.copy_from_slice(v.0.get(0x24..0x2c)?);
    let reparte = leer && v.nivel() == 1 && v.u8(0x1a) == OPTIMO && l.brazo % 2 == 0;
    let copia = if reparte { l.copia.map(|(disco, asa, _)| (disco, asa)) } else { None };
    Some(Rapida { asa: l.asa, disco: l.disco, bloque: l.bloque, lun, copia, espejo })
}

/// De qué copia se lee: la que tiene la cabeza más cerca, si no está mucho más
/// ocupada que la otra.
pub struct Reparto {
    en_curso: Vec<u16>,
    ultimo: Vec<u64>,
}

impl Reparto {
    pub fn nuevo() -> Reparto {
        Reparto { en_curso: alloc::vec![0; MAX_DISCOS], ultimo: alloc::vec![0; MAX_DISCOS] }
    }

    /// Elige y lo deja puesto en el camino. Devuelve el disco que se cuenta.
    pub fn elegir(&mut self, c: &mut Camino, t: &Traslado) -> Option<u16> {
        let r = c.rapida.as_mut()?;
        let (otro, asa) = r.copia?;
        let (a, b) = (usize::from(r.disco), usize::from(otro));
        if a >= MAX_DISCOS || b >= MAX_DISCOS {
            return None;
        }
        let mut usar_b = t.lba.abs_diff(self.ultimo[b]) < t.lba.abs_diff(self.ultimo[a]);
        let (mio, suyo) = if usar_b { (b, a) } else { (a, b) };
        if self.en_curso[mio] > self.en_curso[suyo].saturating_add(VENTAJA) {
            usar_b = !usar_b;
        }
        if usar_b {
            r.disco = otro;
            r.asa = asa;
            c.brazo ^= 1;
        }
        let i = if usar_b { b } else { a };
        self.ultimo[i] = t.lba.saturating_add(u64::from(t.bloques)) - 1;
        self.en_curso[i] = self.en_curso[i].saturating_add(1);
        Some(i as u16)
    }

    pub fn terminar(&mut self, disco: u16) {
        if let Some(n) = self.en_curso.get_mut(usize::from(disco)) {
            *n = n.saturating_sub(1);
        }
    }
}

/// Qué lee o escribe un CDB, si es una lectura o escritura corriente.
pub fn traslado(cdb: &[u8]) -> Option<Traslado> {
    let be = |d: usize, n: usize| cdb.get(d..d + n).map(|b| b.iter().fold(0u64, |v, x| v << 8 | u64::from(*x)));
    let leer = matches!(cdb.first()?, 0x08 | 0x28 | 0x88 | 0xa8);
    let (lba, bloques) = match cdb[0] {
        0x08 | 0x0a => (be(1, 3)? & 0x1f_ffff, if be(4, 1)? == 0 { 256 } else { be(4, 1)? }),
        0x28 | 0x2a => (be(2, 4)?, be(7, 2)?),
        0xa8 | 0xaa => (be(2, 4)?, be(6, 4)?),
        0x88 | 0x8a => (be(2, 8)?, be(10, 4)?),
        _ => return None,
    };
    Some(Traslado { lba, bloques: bloques as u32, leer })
}

/// El mismo CDB para el bloque del disco: de 10 bytes si cabe, que hay discos
/// que no admiten más, o de 16. Devuelve también su largo.
pub fn para_el_disco(cdb: &[u8], t: &Traslado, bloque: u64) -> Option<([u8; 16], u8)> {
    let en = |d: usize| cdb.get(d).copied().unwrap_or(0);
    // Marcas (FUA, DPO), grupo y control del original.
    let (marcas, grupo, control) = match cdb.len() {
        6 => (0, 0, en(5)),
        10 => (en(1), en(6), en(9)),
        12 => (en(1), en(10), en(11)),
        16 => (en(1), en(14), en(15)),
        _ => return None,
    };
    let mut nuevo = [0u8; 16];
    nuevo[1] = marcas;
    if let (Ok(b), Ok(n)) = (u32::try_from(bloque), u16::try_from(t.bloques)) {
        nuevo[0] = if t.leer { 0x28 } else { 0x2a };
        nuevo[2..6].copy_from_slice(&b.to_be_bytes());
        nuevo[6] = grupo;
        nuevo[7..9].copy_from_slice(&n.to_be_bytes());
        nuevo[9] = control;
        return Some((nuevo, 10));
    }
    nuevo[0] = if t.leer { 0x88 } else { 0x8a };
    nuevo[2..10].copy_from_slice(&bloque.to_be_bytes());
    nuevo[10..14].copy_from_slice(&t.bloques.to_be_bytes());
    nuevo[14] = grupo;
    nuevo[15] = control;
    Some((nuevo, 16))
}

/// Un disco sin RAID por la vía rápida.
#[derive(Clone, Copy)]
pub struct Suelto {
    pub asa: u16,
    /// `(secuencia, destino)`, si el firmware las lleva.
    pub secuencia: Option<(u16, u16)>,
}

/// Con qué va una petición de las Fusion.
#[derive(Clone, Copy)]
pub enum Via {
    /// La calcula el firmware.
    Firmware,
    Volumen(Camino, Traslado),
    Suelto(Suelto),
}

pub fn nvme_cabe(interfaz: u8, bytes: u32) -> bool {
    interfaz != NVME || bytes <= MAX_NVME
}
