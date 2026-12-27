//! Lo que un disco SATA tras un HBA SAS necesita para hablar SCSI: las
//! respuestas de reconocimiento, a qué orden ATA va cada CDB y qué sentido
//! corresponde a lo que contesta.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use ata::identificar::{self, Identificacion, orden};
use controlador::familias::almacenamiento::RegistrosAta;

/// `(clave, asc, ascq)`.
pub type Clave = (u8, u8, u8);

pub const ORDEN_INVALIDA: Clave = (0x05, 0x20, 0x00);
pub const CAMPO_INVALIDO: Clave = (0x05, 0x24, 0x00);
const FUERA_DE_RANGO: Clave = (0x05, 0x21, 0x00);

/// Lo que se sabe de un disco por su IDENTIFY.
pub struct Disco {
    pub id: Identificacion,
    pub nombre_mundial: Option<[u8; 8]>,
    datos: Vec<u8>,
}

impl Disco {
    pub fn de(datos: &[u8]) -> Option<Disco> {
        let id = identificar::interpretar_cualquiera(datos).ok()?;
        // Palabras 108 a 111; la 87 dice si valen.
        let wwn = (identificar::palabra(datos, 87) & 0x0100 != 0).then(|| {
            let mut w = [0u8; 8];
            for (i, par) in w.chunks_exact_mut(2).enumerate() {
                par.copy_from_slice(&identificar::palabra(datos, 108 + i).to_be_bytes());
            }
            w
        });
        Some(Disco { id, nombre_mundial: wwn.filter(|w| w.iter().any(|&b| b != 0)), datos: datos.get(..512)?.to_vec() })
    }

    /// Órdenes en cola a la vez.
    pub fn profundidad(&self) -> u32 {
        if self.id.ncq { self.id.profundidad.clamp(1, 32) } else { 1 }
    }

    /// Sectores por orden.
    pub fn maximo_sectores(&self) -> u32 {
        if self.id.lba48 { 0xffff } else { 256 }
    }
}

fn texto(destino: &mut [u8], t: &str) {
    destino.fill(b' ');
    for (d, o) in destino.iter_mut().zip(t.bytes()) {
        *d = o;
    }
}

fn vpd(pagina: u8, cuerpo: &[u8]) -> Vec<u8> {
    let mut v = vec![0, pagina];
    v.extend_from_slice(&(cuerpo.len() as u16).to_be_bytes());
    v.extend_from_slice(cuerpo);
    v
}

fn pagina_vpd(d: &Disco, pagina: u8) -> Option<Vec<u8>> {
    Some(match pagina {
        0x00 => vpd(0, &[0x00, 0x80, 0x83, 0x89, 0xb1, 0xb2]),
        0x80 => vpd(0x80, d.id.serie.as_bytes()),
        0x83 => {
            let mut c = Vec::new();
            if let Some(w) = d.nombre_mundial {
                // Binario, de la unidad, NAA.
                c.extend_from_slice(&[0x01, 0x03, 0x00, 8]);
                c.extend_from_slice(&w);
            }
            vpd(0x83, &c)
        }
        0x89 => {
            let mut c = vec![0u8; 568];
            c.get_mut(56..568)?.copy_from_slice(&d.datos);
            vpd(0x89, &c)
        }
        0xb1 => {
            let mut c = [0u8; 60];
            c[..2].copy_from_slice(&(d.id.rotacion as u16).to_be_bytes());
            vpd(0xb1, &c)
        }
        // Se descarta con WRITE SAME (16), que va a TRIM.
        0xb2 => {
            let banderas = if d.id.trim { 0x40 | u8::from(d.id.recorte_da_ceros) << 2 } else { 0 };
            vpd(0xb2, &[0, banderas, 0, 0])
        }
        _ => return None,
    })
}

fn inquiry(d: &Disco) -> Vec<u8> {
    let mut v = vec![0u8; 36];
    v[2] = 6;
    v[3] = 2;
    v[4] = 31;
    v[7] = 0x02;
    texto(&mut v[8..16], "ATA");
    texto(&mut v[16..32], &d.id.modelo);
    let f: &String = &d.id.firmware;
    texto(&mut v[32..36], f.get(f.len().saturating_sub(4)..).unwrap_or(f));
    v
}

fn capacidad(d: &Disco, larga: bool) -> Vec<u8> {
    let ultimo = d.id.sectores.saturating_sub(1);
    let tamano = d.id.tamano_logico;
    if !larga {
        let mut v = u32::try_from(ultimo).unwrap_or(u32::MAX).to_be_bytes().to_vec();
        v.extend_from_slice(&tamano.to_be_bytes());
        return v;
    }
    let mut v = vec![0u8; 32];
    v[..8].copy_from_slice(&ultimo.to_be_bytes());
    v[8..12].copy_from_slice(&tamano.to_be_bytes());
    let por_fisico = (d.id.tamano_fisico / tamano.max(1)).max(1);
    v[13] = por_fisico.trailing_zeros() as u8 & 0x0f;
    let mut alineacion = (d.id.alineacion % por_fisico.max(1)) as u16 & 0x3fff;
    if d.id.trim {
        alineacion |= 0x8000 | u16::from(d.id.recorte_da_ceros) << 14;
    }
    v[14..16].copy_from_slice(&alineacion.to_be_bytes());
    v
}

fn modo(d: &Disco, largo10: bool, pagina: u8) -> Option<Vec<u8>> {
    let mut paginas = Vec::new();
    if matches!(pagina, 0x08 | 0x3f) {
        let mut p = [0u8; 20];
        p[0] = 0x08;
        p[1] = 0x12;
        p[2] = u8::from(d.id.cache_escritura) << 2 | u8::from(!d.id.cache_lectura);
        paginas.extend_from_slice(&p);
    } else {
        return None;
    }
    // DPOFUA.
    let propio = 0x10;
    let mut v = if largo10 {
        let n = (6 + paginas.len()) as u16;
        let mut v = n.to_be_bytes().to_vec();
        v.extend_from_slice(&[0, propio, 0, 0, 0, 0]);
        v
    } else {
        vec![(3 + paginas.len()) as u8, 0, propio, 0]
    };
    v.extend_from_slice(&paginas);
    Some(v)
}

/// Las órdenes de reconocimiento, que se contestan sin ir al disco. `None`: la
/// orden no es de reconocimiento.
pub fn contestar(d: &Disco, cdb: &[u8]) -> Option<Result<Vec<u8>, Clave>> {
    let b = |i: usize| cdb.get(i).copied().unwrap_or(0);
    Some(match b(0) {
        0x00 => Ok(Vec::new()),
        0x12 if b(1) & 1 == 0 => Ok(inquiry(d)),
        0x12 => pagina_vpd(d, b(2)).ok_or(CAMPO_INVALIDO),
        0x25 => Ok(capacidad(d, false)),
        0x9e if b(1) & 0x1f == 0x10 => Ok(capacidad(d, true)),
        0x1a => modo(d, false, b(2) & 0x3f).ok_or(CAMPO_INVALIDO),
        0x5a => modo(d, true, b(2) & 0x3f).ok_or(CAMPO_INVALIDO),
        _ => return None,
    })
}

/// Cómo viaja una orden ATA.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Modo {
    SinDatos,
    Pio,
    Dma,
    Ncq,
}

impl Modo {
    /// El campo ATAP del mensaje.
    pub fn atap(self) -> u32 {
        match self {
            Modo::SinDatos => 0x04,
            Modo::Pio => 0x05,
            Modo::Dma => 0x06,
            Modo::Ncq => 0x07,
        }
    }
}

/// La orden ATA que hace lo de un CDB.
pub enum Ata {
    /// Una FIS con los datos del pedido. Con `etiqueta` puesta por el envío
    /// cuando es NCQ.
    Fis { fis: [u8; 20], modo: Modo, registros: bool },
    Ncq { orden: u8, lba: u64, sectores: u32, forzar: bool },
    /// TRIM con la lista que arma el controlador.
    Recortar { lba: u64, sectores: u32 },
    /// Ya está hecha.
    Nada,
}

fn entero(cdb: &[u8], d: usize, n: usize) -> u64 {
    cdb.get(d..d + n).map_or(0, |s| s.iter().fold(0, |a, &b| a << 8 | u64::from(b)))
}

pub fn traducir(d: &Disco, cdb: &[u8]) -> Result<Ata, Clave> {
    let b = |i: usize| cdb.get(i).copied().unwrap_or(0);
    let op = b(0);
    let sin_datos = |o: u8| Ata::Fis { fis: identificar::fis_sin_datos(o), modo: Modo::SinDatos, registros: false };
    Ok(match op {
        0x28 | 0x2a | 0x88 | 0x8a | 0xa8 | 0xaa => {
            let (lba, sectores) = match op {
                0x28 | 0x2a => (entero(cdb, 2, 4), entero(cdb, 7, 2)),
                0xa8 | 0xaa => (entero(cdb, 2, 4), entero(cdb, 6, 4)),
                _ => (entero(cdb, 2, 8), entero(cdb, 10, 4)),
            };
            let escribe = matches!(op, 0x2a | 0x8a | 0xaa);
            let forzar = escribe && b(1) & 0x08 != 0;
            if sectores == 0 {
                return Ok(Ata::Nada);
            }
            if sectores > u64::from(d.maximo_sectores()) {
                return Err(CAMPO_INVALIDO);
            }
            if lba.checked_add(sectores).is_none_or(|f| f > d.id.sectores) {
                return Err(FUERA_DE_RANGO);
            }
            let sectores = sectores as u32;
            if d.id.ncq {
                let orden = if escribe { orden::ESCRIBIR_FPDMA } else { orden::LEER_FPDMA };
                Ata::Ncq { orden, lba, sectores, forzar }
            } else if d.id.lba48 {
                let o = match (escribe, forzar) {
                    (false, _) => orden::LEER_DMA_EXT,
                    (true, false) => orden::ESCRIBIR_DMA_EXT,
                    (true, true) => orden::ESCRIBIR_DMA_FUA_EXT,
                };
                Ata::Fis { fis: identificar::fis_registro(o, lba, sectores, false, 0, false), modo: Modo::Dma, registros: false }
            } else {
                let o = if escribe { orden::ESCRIBIR_DMA } else { orden::LEER_DMA };
                Ata::Fis { fis: ata::mas::fis_registro28(o, lba as u32, sectores), modo: Modo::Dma, registros: false }
            }
        }
        0x35 | 0x91 => sin_datos(if d.id.vaciar_ext { orden::VACIAR_CACHE_EXT } else { orden::VACIAR_CACHE }),
        // Parar: STANDBY IMMEDIATE. Arrancar: el disco gira solo al usarlo.
        0x1b if b(4) & 1 == 0 => sin_datos(0xe0),
        0x1b | 0x1e | 0x00 => Ata::Nada,
        // WRITE SAME con UNMAP.
        0x41 | 0x93 if b(1) & 0x08 != 0 && d.id.trim => {
            let (lba, sectores) = if op == 0x41 { (entero(cdb, 2, 4), entero(cdb, 7, 2)) } else { (entero(cdb, 2, 8), entero(cdb, 10, 4)) };
            if sectores == 0 || sectores > 0xffff {
                return Err(CAMPO_INVALIDO);
            }
            if lba.checked_add(sectores).is_none_or(|f| f > d.id.sectores) {
                return Err(FUERA_DE_RANGO);
            }
            Ata::Recortar { lba, sectores: sectores as u32 }
        }
        0x85 | 0xa1 => paso(cdb)?,
        _ => return Err(ORDEN_INVALIDA),
    })
}

/// ATA PASS-THROUGH (16) y (12).
fn paso(cdb: &[u8]) -> Result<Ata, Clave> {
    let b = |i: usize| cdb.get(i).copied().unwrap_or(0);
    let larga = b(0) == 0x85;
    if cdb.len() < if larga { 16 } else { 12 } {
        return Err(CAMPO_INVALIDO);
    }
    let modo = match b(1) >> 1 & 0x0f {
        3 => Modo::SinDatos,
        4 | 5 => Modo::Pio,
        6 => Modo::Dma,
        _ => return Err(CAMPO_INVALIDO),
    };
    let extendida = larga && b(1) & 1 != 0;
    let r = if larga {
        RegistrosAta {
            caracteristicas: u16::from(b(3)) << 8 | u16::from(b(4)),
            cuenta: u16::from(b(5)) << 8 | u16::from(b(6)),
            lba: u64::from(b(8)) | u64::from(b(10)) << 8 | u64::from(b(12)) << 16 | u64::from(b(7)) << 24 | u64::from(b(9)) << 32 | u64::from(b(11)) << 40,
            aparato: b(13),
            orden: b(14),
            auxiliar: 0,
        }
    } else {
        RegistrosAta {
            caracteristicas: u16::from(b(3)),
            cuenta: u16::from(b(4)),
            lba: u64::from(b(5)) | u64::from(b(6)) << 8 | u64::from(b(7)) << 16,
            aparato: b(8),
            orden: b(9),
            auxiliar: 0,
        }
    };
    Ok(Ata::Fis { fis: ata::mas::fis_de(&r, extendida), modo, registros: b(2) & 0x20 != 0 })
}

/// Sentido fijo que lleva de vuelta los registros (`ATA PASS-THROUGH
/// INFORMATION AVAILABLE`), de una FIS de dispositivo a anfitrión.
pub fn sentido_registros(fis: &[u8]) -> Vec<u8> {
    let b = |i: usize| fis.get(i).copied().unwrap_or(0);
    let mut s = vec![0u8; 18];
    s[0] = 0x70;
    s[2] = 0x01;
    s[3] = b(3);
    s[4] = b(2);
    s[5] = b(7);
    s[6] = b(12);
    s[7] = 10;
    s[13] = 0x1d;
    s[9] = b(4);
    s[10] = b(5);
    s[11] = b(6);
    s
}

/// El sentido de un fallo que dio el disco (registros de estado y error).
pub fn sentido_de_error(error: u8) -> Clave {
    if error & 0x80 != 0 {
        (0x0b, 0x47, 0x00)
    } else if error & 0x40 != 0 {
        (0x03, 0x11, 0x00)
    } else if error & 0x10 != 0 {
        FUERA_DE_RANGO
    } else {
        (0x0b, 0x00, 0x00)
    }
}
