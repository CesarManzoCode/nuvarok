//! Lo que LVM2 pone al principio de un volumen físico: la etiqueta, la
//! cabecera del físico y las áreas de metadatos, cada una un anillo de texto
//! con una cabecera que dice dónde está la copia vigente.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::texto::{self, Seccion};
use crate::{ErrorVolumenes, InfoFisico};

const ETIQUETA: &[u8; 8] = b"LABELONE";
const TIPO_ETIQUETA: &[u8; 8] = b"LVM2 001";
const MAGIA_MDA: &[u8; 16] = b" LVM2 x[5A%r0N*>";
const SECTOR: usize = 512;
/// Byte de la primera área de metadatos (la de `pvcreate`).
const INICIO_MDA: u64 = 4096;
/// Donde empiezan los datos, como `pvcreate` por omisión.
pub const INICIO_DATOS: u64 = 1 << 20;

/// La suma de LVM2: CRC-32 reflejado, semilla propia y sin inversión final.
pub fn crc_lvm(inicial: u32, datos: &[u8]) -> u32 {
    let mut tabla = [0u32; 16];
    for (i, t) in tabla.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..4 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = inicial;
    for &b in datos {
        c ^= u32::from(b);
        c = (c >> 4) ^ tabla[(c & 15) as usize];
        c = (c >> 4) ^ tabla[(c & 15) as usize];
    }
    c
}

pub const SEMILLA: u32 = 0xF597_A6CF;

pub fn le32(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

pub fn le64(b: &[u8], p: usize) -> u64 {
    u64::from(le32(b, p)) | (u64::from(le32(b, p + 4)) << 32)
}

pub fn pon32(b: &mut [u8], p: usize, v: u32) {
    b[p..p + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn pon64(b: &mut [u8], p: usize, v: u64) {
    b[p..p + 8].copy_from_slice(&v.to_le_bytes());
}

/// Un aparato visto por bytes.
pub struct Medio<'a> {
    pub ap: Box<dyn AparatoBloques + 'a>,
}

fn aparato(que: &str, pos: u64, largo: usize, error: comun::bloques::ErrorBloques) -> ErrorVolumenes {
    ErrorVolumenes::Aparato { que: format!("{} {} bytes en el byte {}", que, largo, pos), error }
}

fn leer_en(ap: &mut dyn AparatoBloques, pos: u64, destino: &mut [u8]) -> Result<(), ErrorVolumenes> {
    if destino.is_empty() {
        return Ok(());
    }
    let tb = ap.tamano_bloque() as u64;
    let largo = destino.len();
    if pos % tb == 0 && largo as u64 % tb == 0 {
        return ap.leer(pos / tb, destino).map_err(|e| aparato("leer", pos, largo, e));
    }
    let desde = pos / tb;
    let hasta = (pos + largo as u64).div_ceil(tb);
    let mut v = vec![0u8; ((hasta - desde) * tb) as usize];
    ap.leer(desde, &mut v).map_err(|e| aparato("leer", pos, largo, e))?;
    let d = (pos - desde * tb) as usize;
    destino.copy_from_slice(&v[d..d + largo]);
    Ok(())
}

fn escribir_en(ap: &mut dyn AparatoBloques, pos: u64, origen: &[u8]) -> Result<(), ErrorVolumenes> {
    if origen.is_empty() {
        return Ok(());
    }
    let tb = ap.tamano_bloque() as u64;
    let largo = origen.len();
    if pos % tb == 0 && largo as u64 % tb == 0 {
        return ap.escribir(pos / tb, origen).map_err(|e| aparato("escribir", pos, largo, e));
    }
    let desde = pos / tb;
    let hasta = (pos + largo as u64).div_ceil(tb);
    let mut v = vec![0u8; ((hasta - desde) * tb) as usize];
    ap.leer(desde, &mut v).map_err(|e| aparato("leer para completar", pos, largo, e))?;
    let d = (pos - desde * tb) as usize;
    v[d..d + largo].copy_from_slice(origen);
    ap.escribir(desde, &v).map_err(|e| aparato("escribir", pos, largo, e))
}

impl<'a> Medio<'a> {
    pub fn bytes(&self) -> u64 {
        self.ap.cantidad_bloques() * self.ap.tamano_bloque() as u64
    }

    pub fn leer(&mut self, pos: u64, destino: &mut [u8]) -> Result<(), ErrorVolumenes> {
        leer_en(&mut *self.ap, pos, destino)
    }

    pub fn escribir(&mut self, pos: u64, origen: &[u8]) -> Result<(), ErrorVolumenes> {
        escribir_en(&mut *self.ap, pos, origen)
    }

    pub fn vaciar(&mut self) -> Result<(), ErrorVolumenes> {
        self.ap.vaciar().map_err(|e| ErrorVolumenes::Aparato { que: String::from("vaciar"), error: e })
    }
}

/// Una zona (byte, largo) del disco.
pub type Zona = (u64, u64);

/// La etiqueta y la cabecera de un volumen físico.
#[derive(Clone, Debug)]
pub struct Cabecera {
    /// 32 caracteres, sin guiones.
    pub uuid: [u8; 32],
    pub bytes: u64,
    pub datos: Vec<Zona>,
    pub areas: Vec<Zona>,
}

/// El identificador con guiones (6-4-4-4-4-4-6).
pub fn uuid_texto(u: &[u8]) -> String {
    let mut t = String::with_capacity(38);
    for (i, b) in u.iter().enumerate() {
        if matches!(i, 6 | 10 | 14 | 18 | 22 | 26) {
            t.push('-');
        }
        t.push(*b as char);
    }
    t
}

fn lista_zonas(s: &[u8], p: &mut usize) -> Result<Vec<Zona>, ErrorVolumenes> {
    let mut v = Vec::new();
    loop {
        if *p + 16 > s.len() {
            return Err(ErrorVolumenes::Formato(String::from("la cabecera del volumen físico no termina sus listas de zonas")));
        }
        let z = (le64(s, *p), le64(s, *p + 8));
        *p += 16;
        if z.0 == 0 {
            return Ok(v);
        }
        v.push(z);
    }
}

/// Lee la etiqueta en alguno de los cuatro primeros sectores. `None` si el
/// aparato no es un volumen físico.
pub fn leer_cabecera(ap: &mut dyn AparatoBloques) -> Result<Option<Cabecera>, ErrorVolumenes> {
    if ap.cantidad_bloques().saturating_mul(ap.tamano_bloque() as u64) < 4 * SECTOR as u64 {
        return Ok(None);
    }
    let mut v = [0u8; 4 * SECTOR];
    leer_en(ap, 0, &mut v)?;
    for n in 0..4 {
        let s = &v[n * SECTOR..(n + 1) * SECTOR];
        if &s[0..8] != ETIQUETA || &s[24..32] != TIPO_ETIQUETA {
            continue;
        }
        let guardada = le32(s, 16);
        let calculada = crc_lvm(SEMILLA, &s[20..]);
        if le64(s, 8) != n as u64 || guardada != calculada {
            return Err(ErrorVolumenes::Formato(format!(
                "etiqueta del sector {} dañada: dice sector {}, suma {:#010x} y da {:#010x}",
                n,
                le64(s, 8),
                guardada,
                calculada
            )));
        }
        let mut p = le32(s, 20) as usize;
        if p < 32 || p + 40 > SECTOR {
            return Err(ErrorVolumenes::Formato(format!("la etiqueta pone la cabecera del físico en el byte {}", p)));
        }
        let mut uuid = [0u8; 32];
        uuid.copy_from_slice(&s[p..p + 32]);
        let bytes = le64(s, p + 32);
        p += 40;
        let datos = lista_zonas(s, &mut p)?;
        let areas = lista_zonas(s, &mut p)?;
        return Ok(Some(Cabecera { uuid, bytes, datos, areas }));
    }
    Ok(None)
}

/// La cabecera de un físico recién preparado: un área de metadatos desde el
/// byte 4096 hasta donde empiezan los datos.
pub fn cabecera_nueva(uuid: [u8; 32], bytes: u64) -> Cabecera {
    Cabecera { uuid, bytes, datos: vec![(INICIO_DATOS, 0)], areas: vec![(INICIO_MDA, INICIO_DATOS - INICIO_MDA)] }
}

/// Escribe etiqueta (sector 1), cabecera y un área de metadatos vacía.
pub fn preparar(m: &mut Medio, c: &Cabecera) -> Result<(), ErrorVolumenes> {
    // Lo que hubiera antes en los primeros sectores deja de reconocerse.
    m.escribir(0, &[0u8; 4 * SECTOR])?;
    for &(pos, largo) in &c.areas {
        let mut a = Area { pos, largo, texto: None, ignorada: false };
        m.escribir(pos + SECTOR as u64, &[0u8; SECTOR])?;
        a.escribir_cabecera(m)?;
    }
    let mut s = [0u8; SECTOR];
    s[0..8].copy_from_slice(ETIQUETA);
    pon64(&mut s, 8, 1);
    pon32(&mut s, 20, 32);
    s[24..32].copy_from_slice(TIPO_ETIQUETA);
    s[32..64].copy_from_slice(&c.uuid);
    pon64(&mut s, 64, c.bytes);
    let mut p = 72;
    for lista in [&c.datos, &c.areas] {
        for &(o, l) in lista.iter() {
            pon64(&mut s, p, o);
            pon64(&mut s, p + 8, l);
            p += 16;
        }
        p += 16;
    }
    // Extensión de la cabecera: versión 2, «en uso», sin cargadores de arranque.
    pon32(&mut s, p, 2);
    pon32(&mut s, p + 4, 1);
    let suma = crc_lvm(SEMILLA, &s[20..]);
    pon32(&mut s, 16, suma);
    m.escribir(SECTOR as u64, &s)?;
    m.vaciar()
}

/// Dónde está la copia vigente del texto dentro de un área.
#[derive(Clone, Copy, Debug)]
pub struct Copia {
    pub desplazamiento: u64,
    pub largo: u64,
    pub suma: u32,
}

/// Un área de metadatos.
#[derive(Clone, Debug)]
pub struct Area {
    pub pos: u64,
    pub largo: u64,
    pub texto: Option<Copia>,
    /// `RAW_LOCN_IGNORED`: LVM2 pidió no usar esta área; se conserva así.
    pub ignorada: bool,
}

impl Area {
    /// Lee la cabecera. `Err` si está dañada.
    pub fn leer(m: &mut Medio, pos: u64, largo: u64) -> Result<Area, ErrorVolumenes> {
        let mut s = [0u8; SECTOR];
        m.leer(pos, &mut s)?;
        let mal = |que: String| ErrorVolumenes::Formato(format!("área de metadatos del byte {}: {}", pos, que));
        if &s[4..20] != MAGIA_MDA {
            return Err(mal(String::from("sin la marca de LVM2")));
        }
        let calculada = crc_lvm(SEMILLA, &s[4..]);
        if le32(&s, 0) != calculada {
            return Err(mal(format!("la cabecera suma {:#010x} y dice {:#010x}", calculada, le32(&s, 0))));
        }
        if le32(&s, 20) != 1 || le64(&s, 24) != pos {
            return Err(mal(format!("versión {} y comienzo {}", le32(&s, 20), le64(&s, 24))));
        }
        let dice = le64(&s, 32);
        if dice < 2048 || dice > largo.max(dice) || pos.saturating_add(dice) > m.bytes() {
            return Err(mal(format!("dice medir {} bytes", dice)));
        }
        let (o, l, suma, marcas) = (le64(&s, 40), le64(&s, 48), le32(&s, 56), le32(&s, 60));
        let texto = if o == 0 || l == 0 {
            None
        } else if o < SECTOR as u64 || o >= dice || l > dice - SECTOR as u64 {
            return Err(mal(format!("la copia vigente dice estar en {} y medir {}", o, l)));
        } else {
            Some(Copia { desplazamiento: o, largo: l, suma })
        };
        Ok(Area { pos, largo: dice, texto, ignorada: marcas & 1 != 0 })
    }

    /// El texto vigente, comprobado. `None` si el área está vacía.
    pub fn leer_texto(&self, m: &mut Medio) -> Result<Option<Vec<u8>>, ErrorVolumenes> {
        let Some(c) = self.texto.filter(|_| !self.ignorada) else { return Ok(None) };
        let mut v = vec![0u8; c.largo as usize];
        let primero = c.largo.min(self.largo - c.desplazamiento) as usize;
        m.leer(self.pos + c.desplazamiento, &mut v[..primero])?;
        m.leer(self.pos + SECTOR as u64, &mut v[primero..])?;
        let suma = crc_lvm(SEMILLA, &v);
        if suma != c.suma {
            return Err(ErrorVolumenes::Formato(format!(
                "área de metadatos del byte {}: el texto de {} bytes suma {:#010x} y la cabecera dice {:#010x}",
                self.pos, c.largo, suma, c.suma
            )));
        }
        Ok(Some(v))
    }

    fn escribir_cabecera(&mut self, m: &mut Medio) -> Result<(), ErrorVolumenes> {
        let mut s = [0u8; SECTOR];
        s[4..20].copy_from_slice(MAGIA_MDA);
        pon32(&mut s, 20, 1);
        pon64(&mut s, 24, self.pos);
        pon64(&mut s, 32, self.largo);
        if let Some(c) = self.texto {
            pon64(&mut s, 40, c.desplazamiento);
            pon64(&mut s, 48, c.largo);
            pon32(&mut s, 56, c.suma);
        }
        pon32(&mut s, 60, u32::from(self.ignorada));
        let suma = crc_lvm(SEMILLA, &s[4..]);
        pon32(&mut s, 0, suma);
        m.escribir(self.pos, &s)
    }

    /// Primer paso: escribe el texto nuevo (con su cero final) a continuación
    /// del vigente, sin pisarlo, y devuelve dónde quedó. La cabecera no cambia.
    pub fn escribir_texto(&self, m: &mut Medio, texto: &[u8]) -> Result<Copia, ErrorVolumenes> {
        let util = self.largo - SECTOR as u64;
        let redondo = |n: u64| n.div_ceil(SECTOR as u64) * SECTOR as u64;
        let largo = texto.len() as u64;
        // El límite de LVM2: caben dos copias, cada una empezando en sector.
        let maximo = (util / 2).saturating_sub(SECTOR as u64);
        let vigente = self.texto.map_or(0, |c| redondo(c.largo));
        if largo > maximo || redondo(largo) + vigente > util {
            return Err(ErrorVolumenes::SinEspacio(format!(
                "los metadatos miden {} bytes y el área de {} admite {} (ya guarda {})",
                largo, self.largo, maximo, vigente
            )));
        }
        // A continuación del último byte vigente, en el sector siguiente; si
        // queda menos de un sector, al principio del anillo.
        let sector = SECTOR as u64;
        let o = self.texto.map_or(sector, |c| {
            let fin = c.desplazamiento + c.largo;
            let ultimo = if fin > self.largo { fin - self.largo + sector - 1 } else { fin - 1 };
            let siguiente = redondo(ultimo + 1);
            if self.largo - ultimo < sector || siguiente > self.largo - sector { sector } else { siguiente }
        });
        let primero = largo.min(self.largo - o) as usize;
        m.escribir(self.pos + o, &texto[..primero])?;
        m.escribir(self.pos + SECTOR as u64, &texto[primero..])?;
        Ok(Copia { desplazamiento: o, largo, suma: crc_lvm(SEMILLA, texto) })
    }

    /// Segundo paso: la cabecera pasa a señalar la copia nueva.
    pub fn confirmar(&mut self, m: &mut Medio, copia: Option<Copia>) -> Result<(), ErrorVolumenes> {
        let antes = self.texto;
        self.texto = copia;
        let r = self.escribir_cabecera(m);
        if r.is_err() {
            self.texto = antes;
        }
        r
    }
}

/// El grupo de un texto: nombre y sección.
pub fn grupo_de(raiz: &Seccion) -> Option<(&str, &Seccion)> {
    raiz.secciones().find(|(_, s)| s.seccion("physical_volumes").is_some())
}

/// Si el aparato es un volumen físico, lo que dice de sí mismo y de su grupo.
pub fn reconocer(ap: &mut dyn AparatoBloques) -> Result<Option<InfoFisico>, ErrorVolumenes> {
    let Some(c) = leer_cabecera(ap)? else { return Ok(None) };
    let mut info = InfoFisico {
        uuid: uuid_texto(&c.uuid),
        bytes: c.bytes,
        inicio_datos: c.datos.first().map_or(0, |z| z.0),
        grupo: None,
        id_grupo: None,
        secuencia: 0,
    };
    let mut m = Medio { ap: Box::new(Prestado(ap)) };
    for &(pos, largo) in &c.areas {
        // Un área dañada no impide reconocer el físico: otra copia puede servir.
        let Ok(area) = Area::leer(&mut m, pos, largo) else { continue };
        let Ok(Some(t)) = area.leer_texto(&mut m) else { continue };
        let Ok(raiz) = texto::leer(&t) else { continue };
        if let Some((nombre, g)) = grupo_de(&raiz) {
            let secuencia = g.numero("seqno").unwrap_or(0);
            if secuencia >= info.secuencia {
                info.grupo = Some(String::from(nombre));
                info.id_grupo = g.cadena("id").map(String::from);
                info.secuencia = secuencia;
            }
        }
    }
    Ok(Some(info))
}

struct Prestado<'b>(&'b mut dyn AparatoBloques);

impl AparatoBloques for Prestado<'_> {
    fn tamano_bloque(&self) -> usize {
        self.0.tamano_bloque()
    }
    fn cantidad_bloques(&self) -> u64 {
        self.0.cantidad_bloques()
    }
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), comun::bloques::ErrorBloques> {
        self.0.leer(bloque, destino)
    }
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), comun::bloques::ErrorBloques> {
        self.0.escribir(bloque, origen)
    }
    fn vaciar(&mut self) -> Result<(), comun::bloques::ErrorBloques> {
        self.0.vaciar()
    }
}
