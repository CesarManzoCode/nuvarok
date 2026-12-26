//! Lo que contesta un aparato SCSI sobre sí mismo.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::Rango;

use crate::{be16, be32, be64, byte};

/// Tipos de aparato de INQUIRY.
pub mod tipo {
    pub const DISCO: u8 = 0x00;
    pub const CINTA: u8 = 0x01;
    /// WORM, y magnetoóptico: se leen por sectores como un disco.
    pub const UNA_ESCRITURA: u8 = 0x04;
    pub const OPTICA: u8 = 0x05;
    pub const MAGNETOOPTICO: u8 = 0x07;
    pub const CAJA: u8 = 0x0d;
    /// Disco con el juego reducido de órdenes (RBC).
    pub const DISCO_SIMPLE: u8 = 0x0e;
    /// Unidad «bien conocida» de UFS.
    pub const CONOCIDA: u8 = 0x1e;
    pub const DESCONOCIDO: u8 = 0x1f;
}

/// Texto ASCII de largo fijo, sin los espacios de los lados ni lo que no se ve.
pub fn texto(b: &[u8]) -> String {
    let t: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { char::from(c) } else { ' ' }).collect();
    String::from(t.trim())
}

/// La respuesta normal de INQUIRY.
#[derive(Clone, Debug, Default)]
pub struct Inquiry {
    pub tipo: u8,
    /// 0: hay un aparato en ese LUN; 1: podría; 3: no existe.
    pub calificador: u8,
    pub removible: bool,
    /// Versión de SPC que dice cumplir (3 = SPC, 5 = SPC-3, 6 = SPC-4).
    pub version: u8,
    pub proteccion: bool,
    pub cola: bool,
    pub fabricante: String,
    pub modelo: String,
    pub revision: String,
}

impl Inquiry {
    pub fn leer(b: &[u8]) -> Option<Inquiry> {
        if b.len() < 5 {
            return None;
        }
        // Lo que venga detrás de lo que dice que vale es basura del búfer.
        let b = &b[..b.len().min(5 + usize::from(b[4]))];
        let campo = |desde: usize, hasta: usize| texto(b.get(desde..hasta.min(b.len())).unwrap_or(&[]));
        Some(Inquiry {
            tipo: b[0] & 0x1f,
            calificador: b[0] >> 5,
            removible: b[1] & 0x80 != 0,
            version: b[2],
            proteccion: byte(b, 5) & 1 != 0,
            cola: byte(b, 7) & 2 != 0,
            fabricante: campo(8, 16),
            modelo: campo(16, 32),
            revision: campo(32, 36),
        })
    }

    pub fn existe(&self) -> bool {
        self.calificador == 0 && self.tipo != tipo::DESCONOCIDO
    }
}

/// Páginas VPD.
pub mod vpd {
    pub const LISTA: u8 = 0x00;
    pub const SERIE: u8 = 0x80;
    pub const IDENTIFICACION: u8 = 0x83;
    pub const ATA: u8 = 0x89;
    pub const LIMITES: u8 = 0xb0;
    pub const CARACTERISTICAS: u8 = 0xb1;
    pub const APROVISIONAMIENTO: u8 = 0xb2;
}

/// El cuerpo de una página VPD, si de verdad es la `pagina` pedida: hay aparatos
/// que contestan su INQUIRY normal a cualquier cosa.
pub fn cuerpo_vpd(b: &[u8], pagina: u8) -> Option<&[u8]> {
    if b.len() < 4 || b[1] != pagina {
        return None;
    }
    let fin = b.len().min(4 + usize::from(be16(b, 2)));
    Some(&b[4..fin])
}

/// El mejor identificador único de la página 0x83: NAA, después EUI-64.
pub fn identificador(cuerpo: &[u8]) -> Option<Vec<u8>> {
    let mut mejor: Option<(u8, &[u8])> = None;
    let mut d = 0;
    while d + 4 <= cuerpo.len() {
        let largo = usize::from(cuerpo[d + 3]);
        let Some(valor) = cuerpo.get(d + 4..d + 4 + largo) else { break };
        // Asociado a la unidad lógica (y no al puerto) y en binario.
        let (de_la_unidad, binario) = (cuerpo[d + 1] & 0x30 == 0, cuerpo[d] & 0xf == 1);
        let puntos = match cuerpo[d + 1] & 0xf {
            3 => 2,
            2 => 1,
            _ => 0,
        };
        if de_la_unidad && binario && !valor.is_empty() && puntos > mejor.map_or(0, |m| m.0) {
            mejor = Some((puntos, valor));
        }
        d += 4 + largo;
    }
    mejor.map(|m| m.1.to_vec())
}

/// Página 0xb0. Un 0 es «no lo dice».
#[derive(Clone, Copy, Debug, Default)]
pub struct LimitesBloque {
    pub granularidad_optima: u16,
    pub maximo: u32,
    pub optimo: u32,
    pub descarte_sectores: u32,
    pub descarte_rangos: u32,
    pub descarte_granularidad: u32,
    pub descarte_alineacion: u32,
    pub repetir: u64,
}

impl LimitesBloque {
    pub fn leer(cuerpo: &[u8]) -> LimitesBloque {
        // Los lugares de la norma cuentan desde la cabecera de 4 bytes.
        let alineacion = be32(cuerpo, 28);
        LimitesBloque {
            granularidad_optima: be16(cuerpo, 2),
            maximo: be32(cuerpo, 4),
            optimo: be32(cuerpo, 8),
            descarte_sectores: be32(cuerpo, 16),
            descarte_rangos: be32(cuerpo, 20),
            descarte_granularidad: be32(cuerpo, 24),
            descarte_alineacion: if alineacion >> 31 != 0 { alineacion & 0x7fff_ffff } else { 0 },
            repetir: be64(cuerpo, 32),
        }
    }
}

/// Página 0xb1: 0 no lo dice, 1 no rota, otro: vueltas por minuto.
pub fn rotacion(cuerpo: &[u8]) -> u32 {
    match be16(cuerpo, 0) {
        1 => 1,
        r @ 0x401..=0xfffe => u32::from(r),
        _ => 0,
    }
}

/// Página 0xb2: con qué órdenes se descarta.
#[derive(Clone, Copy, Debug, Default)]
pub struct Aprovisionamiento {
    pub descartar: bool,
    pub repetir16: bool,
    pub repetir10: bool,
    /// Lo descartado se lee en ceros.
    pub ceros: bool,
}

impl Aprovisionamiento {
    pub fn leer(cuerpo: &[u8]) -> Aprovisionamiento {
        let b = byte(cuerpo, 1);
        Aprovisionamiento { descartar: b & 0x80 != 0, repetir16: b & 0x40 != 0, repetir10: b & 0x20 != 0, ceros: b >> 2 & 1 != 0 }
    }
}

/// Lo que contesta READ CAPACITY.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capacidad {
    pub sectores: u64,
    pub tamano: u32,
    /// Sectores lógicos por físico, como exponente de dos.
    pub exponente_fisico: u8,
    pub alineacion: u16,
    /// Tipo de protección en uso: 0 no, 1 a 3.
    pub proteccion: u8,
    pub aprovisionada: bool,
    pub ceros: bool,
}

impl Capacidad {
    /// La de 10 bytes. `None` si llegó corta; con `sectores` = 2^32 el disco no
    /// entra y hay que pedir la de 16.
    pub fn leer10(b: &[u8]) -> Option<Capacidad> {
        (b.len() >= 8).then(|| Capacidad { sectores: u64::from(be32(b, 0)) + 1, tamano: be32(b, 4), ..Capacidad::default() })
    }

    pub fn leer16(b: &[u8]) -> Option<Capacidad> {
        (b.len() >= 12).then(|| Capacidad {
            sectores: be64(b, 0).saturating_add(1),
            tamano: be32(b, 8),
            exponente_fisico: byte(b, 13) & 0xf,
            alineacion: be16(b, 14) & 0x3fff,
            proteccion: if byte(b, 12) & 1 != 0 { (byte(b, 12) >> 1 & 7) + 1 } else { 0 },
            aprovisionada: byte(b, 14) & 0x80 != 0,
            ceros: byte(b, 14) & 0x40 != 0,
        })
    }
}

/// Páginas de modo.
pub mod pagina {
    pub const ERRORES: u8 = 0x01;
    pub const CACHE: u8 = 0x08;
    pub const CONTROL: u8 = 0x0a;
    pub const ENERGIA: u8 = 0x1a;
    pub const AVISOS: u8 = 0x1c;
    pub const TODAS: u8 = 0x3f;
}

/// La cabecera de MODE SENSE y dónde empiezan sus páginas.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modo {
    pub protegida: bool,
    pub fua: bool,
    paginas: usize,
    fin: usize,
}

impl Modo {
    pub fn leer6(b: &[u8]) -> Option<Modo> {
        (b.len() >= 4).then(|| Modo {
            protegida: b[2] & 0x80 != 0,
            fua: b[2] & 0x10 != 0,
            paginas: 4 + usize::from(b[3]),
            fin: b.len().min(1 + usize::from(b[0])),
        })
    }

    pub fn leer10(b: &[u8]) -> Option<Modo> {
        (b.len() >= 8).then(|| Modo {
            protegida: b[3] & 0x80 != 0,
            fua: b[3] & 0x10 != 0,
            paginas: 8 + usize::from(be16(b, 6)),
            fin: b.len().min(2 + usize::from(be16(b, 0))),
        })
    }

    /// Una página entera, con sus dos bytes de cabecera.
    pub fn pagina<'a>(&self, b: &'a [u8], codigo: u8) -> Option<&'a [u8]> {
        let mut d = self.paginas;
        while d + 2 <= self.fin {
            // Con subpágina (bit 6) la cabecera es de 4 bytes y el largo de 16 bits.
            let largo = if b[d] & 0x40 != 0 { 4 + usize::from(be16(b, d + 2)) } else { 2 + usize::from(b[d + 1]) };
            let p = b.get(d..(d + largo).min(self.fin))?;
            if b[d] & 0x7f == codigo {
                return Some(p);
            }
            d += largo;
        }
        None
    }
}

/// La página de caché: si guarda escrituras y si adelanta lecturas.
pub fn cache(pagina: &[u8]) -> (bool, bool) {
    (byte(pagina, 2) & 4 != 0, byte(pagina, 2) & 1 == 0)
}

/// Páginas de registros (LOG SENSE).
pub mod registro {
    pub const LISTA: u8 = 0x00;
    pub const ERRORES_ESCRITURA: u8 = 0x02;
    pub const ERRORES_LECTURA: u8 = 0x03;
    pub const TEMPERATURA: u8 = 0x0d;
    pub const ARRANQUES: u8 = 0x0e;
    pub const ESTADO_SOLIDO: u8 = 0x11;
    pub const REVISION: u8 = 0x15;
    pub const ALERTAS_CINTA: u8 = 0x2e;
    pub const AVISOS: u8 = 0x2f;
}

/// Los parámetros de una página de registros: su código y su valor.
pub fn parametros(b: &[u8], pagina: u8) -> Vec<(u16, &[u8])> {
    let mut lista = Vec::new();
    if b.len() < 4 || b[0] & 0x3f != pagina {
        return lista;
    }
    let fin = b.len().min(4 + usize::from(be16(b, 2)));
    let mut d = 4;
    while d + 4 <= fin {
        let largo = usize::from(b[d + 3]);
        let Some(valor) = b.get(d + 4..d + 4 + largo) else { break };
        lista.push((be16(b, d), valor));
        d += 4 + largo;
    }
    lista
}

/// Un contador de largo variable, con el byte alto primero.
pub fn numero(valor: &[u8]) -> u64 {
    valor.iter().fold(0u64, |n, &x| n << 8 | u64::from(x))
}

/// Los LUN de REPORT LUNS, tal cual. El de los sencillos es `lun_simple`.
pub fn luns(b: &[u8]) -> Vec<u64> {
    let largo = usize::try_from(be32(b, 0)).unwrap_or(usize::MAX);
    let fin = b.len().min(largo.saturating_add(8));
    b.get(8..fin).unwrap_or(&[]).chunks_exact(8).map(|l| be64(l, 0)).collect()
}

/// El número de un LUN de un nivel, con direccionamiento de periférico o plano.
pub fn lun_simple(lun: u64) -> Option<u16> {
    let alto = (lun >> 48) as u16;
    if lun << 16 != 0 {
        return None;
    }
    match alto >> 14 {
        0 if alto >> 8 == 0 => Some(alto),
        1 => Some(alto & 0x3fff),
        _ => None,
    }
}

/// La lista de parámetros de UNMAP.
pub fn lista_descarte(rangos: &[(u64, u32)]) -> Vec<u8> {
    let largo = rangos.len() * 16;
    let mut b = Vec::with_capacity(8 + largo);
    b.extend_from_slice(&((largo + 6) as u16).to_be_bytes());
    b.extend_from_slice(&(largo as u16).to_be_bytes());
    b.extend_from_slice(&[0; 4]);
    for (lba, n) in rangos {
        b.extend_from_slice(&lba.to_be_bytes());
        b.extend_from_slice(&n.to_be_bytes());
        b.extend_from_slice(&[0; 4]);
    }
    b
}

/// Parte rangos en trozos de `maximo` sectores.
pub fn partir_rangos(rangos: &[Rango], maximo: u32) -> Vec<(u64, u32)> {
    let maximo = u64::from(maximo.max(1));
    let mut lista = Vec::new();
    for r in rangos {
        let (mut lba, mut queda) = (r.lba, r.sectores);
        while queda != 0 {
            let n = queda.min(maximo);
            lista.push((lba, n as u32));
            lba = lba.saturating_add(n);
            queda -= n;
        }
    }
    lista
}
