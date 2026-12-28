//! La tabla de descubrimiento: la que la propia gráfica deja al final de su
//! memoria de video y que dice qué bloques tiene, en qué versión y dónde están
//! sus registros. Se valida entera (firmas y sumas) antes de usarla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::registros::{BLOQUES, Mmio};
use crate::interfaz::RegistrosAbsolutos as _;
use super::Mapa;
use crate::interfaz::{Bloque, Falla, R, Registros};

/// Dónde queda desde el final de la memoria de video, y cuánto se lee.
const DESDE_EL_FINAL: u64 = 64 << 10;
pub const LARGO: usize = 10 << 10;
/// Palabra absoluta con la memoria de video en MiB (RCC_CONFIG_MEMSIZE). Es la
/// única dirección que se usa antes de tener la tabla.
const TAMANO_VIDEO: u32 = 0xde3;
const FIRMA_BINARIO: u32 = 0x2821_1407;
const FIRMA_TABLA_IP: u32 = 0x5344_5049;
/// Desde dónde se suma el binario: después de su propia suma.
const INICIO_SUMA: usize = 10;

/// El identificador de hardware de cada bloque que usa el manejador.
const IDENTIFICADORES: [(u16, Bloque); BLOQUES] = [
    (11, Bloque::Gc),
    (34, Bloque::Mmhub),
    (35, Bloque::Athub),
    (41, Bloque::Hdp),
    (40, Bloque::Osssys),
    (42, Bloque::Sdma0),
    (255, Bloque::Mp0),
    (1, Bloque::Mp1),
    (271, Bloque::Dmu),
    (108, Bloque::Nbif),
    (6, Bloque::Clka),
    (47, Bloque::Clkb),
    (3, Bloque::Thm),
    (4, Bloque::Smuio),
    (46, Bloque::Df),
    (5, Bloque::Fuse),
];

/// Un bloque de la gráfica según la tabla.
pub struct Ip {
    pub identificador: u16,
    pub instancia: u8,
    pub version: (u8, u8, u8),
    pub bases: Vec<u32>,
}

pub struct Tabla {
    pub ips: Vec<Ip>,
    /// La tabla cruda, por si otra parte quiere una de sus otras tablas (GC).
    pub crudo: Vec<u8>,
    /// Memoria de video en bytes.
    pub video: u64,
    /// De dónde se leyó.
    pub origen: String,
}

impl Tabla {
    /// Lee la tabla del final de la memoria de video: por el BAR 0 si llega, o
    /// palabra a palabra por el índice MM.
    pub fn leer(regs: &Mmio, bar0: &Mapa) -> R<Tabla> {
        let mib = regs.leer_absoluto(TAMANO_VIDEO);
        if mib == 0 || mib == u32::MAX {
            return Err(Falla::nueva(format!("RCC_CONFIG_MEMSIZE ({:#x}) = {:#x}: la gráfica no dice cuánta memoria de video tiene", TAMANO_VIDEO, mib)));
        }
        let video = u64::from(mib) << 20;
        if video < DESDE_EL_FINAL {
            return Err(Falla::nueva(format!("memoria de video de {} MiB: no cabe la tabla de descubrimiento", mib)));
        }
        let posicion = video - DESDE_EL_FINAL;
        let mut crudo = alloc::vec![0u8; LARGO];
        let origen = if posicion + LARGO as u64 <= bar0.largo() as u64 {
            bar0.copiar_desde(posicion as usize, &mut crudo);
            format!("BAR 0 en {:#x}", posicion)
        } else {
            for (i, trozo) in crudo.chunks_mut(4).enumerate() {
                let palabra = regs.leer_video_por_indice(posicion + i as u64 * 4);
                trozo.copy_from_slice(&palabra.to_le_bytes()[..trozo.len()]);
            }
            format!("índice MM en {:#x} (fuera del BAR 0 de {} MiB)", posicion, bar0.largo() >> 20)
        };
        let ips = analizar(&crudo)?;
        Ok(Tabla { ips, crudo, video, origen })
    }

    /// La primera instancia de un bloque.
    pub fn ip(&self, bloque: Bloque) -> Option<&Ip> {
        let identificador = IDENTIFICADORES.iter().find(|(_, b)| *b == bloque)?.0;
        self.ips.iter().find(|i| i.identificador == identificador && i.instancia == 0)
    }

    pub fn version(&self, bloque: Bloque) -> Option<(u8, u8, u8)> {
        self.ip(bloque).map(|i| i.version)
    }

    pub fn bases(&self) -> [Vec<u32>; BLOQUES] {
        let mut bases: [Vec<u32>; BLOQUES] = Default::default();
        for (_, bloque) in IDENTIFICADORES {
            if let Some(ip) = self.ip(bloque) {
                bases[bloque as usize] = ip.bases.clone();
            }
        }
        bases
    }
}

fn u16_en(d: &[u8], p: usize) -> R<u16> {
    let b = d.get(p..p + 2).ok_or_else(|| fuera(p))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_en(d: &[u8], p: usize) -> R<u32> {
    let b = d.get(p..p + 4).ok_or_else(|| fuera(p))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn fuera(p: usize) -> Falla {
    Falla::nueva(format!("tabla de descubrimiento: se sale de sus {} bytes en {:#x}", LARGO, p))
}

fn suma(d: &[u8]) -> u16 {
    d.iter().fold(0u16, |s, &b| s.wrapping_add(u16::from(b)))
}

/// Valida el binario y devuelve los bloques.
pub fn analizar(d: &[u8]) -> R<Vec<Ip>> {
    let firma = u32_en(d, 0)?;
    if firma != FIRMA_BINARIO {
        return Err(Falla::nueva(format!(
            "tabla de descubrimiento: firma {:#010x}, se esperaba {:#010x}; primeros bytes {:02x?}",
            firma,
            FIRMA_BINARIO,
            &d[..16.min(d.len())]
        )));
    }
    let esperada = u16_en(d, 8)?;
    let largo = usize::from(u16_en(d, 10)?);
    let cubierto = d.get(INICIO_SUMA..largo).ok_or_else(|| fuera(largo))?;
    if suma(cubierto) != esperada {
        return Err(Falla::nueva(format!("tabla de descubrimiento: la suma del binario es {:#06x} y dice {:#06x}", suma(cubierto), esperada)));
    }
    // La primera de las tablas es la de bloques.
    let posicion = usize::from(u16_en(d, 12)?);
    let suma_tabla = u16_en(d, 14)?;
    let firma = u32_en(d, posicion)?;
    if firma != FIRMA_TABLA_IP {
        return Err(Falla::nueva(format!("tabla de bloques en {:#x}: firma {:#010x}, se esperaba {:#010x}", posicion, firma, FIRMA_TABLA_IP)));
    }
    let version = u16_en(d, posicion + 4)?;
    let tamano = usize::from(u16_en(d, posicion + 6)?);
    let cubierto = d.get(posicion..posicion + tamano).ok_or_else(|| fuera(posicion + tamano))?;
    if suma(cubierto) != suma_tabla {
        return Err(Falla::nueva(format!("tabla de bloques: su suma es {:#06x} y dice {:#06x}", suma(cubierto), suma_tabla)));
    }
    let troqueles = u16_en(d, posicion + 12)?;
    if troqueles == 0 || troqueles > 16 {
        return Err(Falla::nueva(format!("tabla de bloques versión {}: {} troqueles", version, troqueles)));
    }
    // Desde la versión 4, una bandera al final de la cabecera dice si las
    // bases son de 64 bits.
    let bases64 = version >= 4 && d.get(posicion + 14 + 16 * 4).is_some_and(|b| b & 1 != 0);
    let mut ips = Vec::new();
    for t in 0..usize::from(troqueles) {
        let desplazamiento = usize::from(u16_en(d, posicion + 14 + t * 4 + 2)?);
        let cantidad = u16_en(d, desplazamiento + 2)?;
        let mut p = desplazamiento + 4;
        for _ in 0..cantidad {
            let cabecera = d.get(p..p + 8).ok_or_else(|| fuera(p))?;
            let identificador = u16::from_le_bytes([cabecera[0], cabecera[1]]);
            let instancia = cabecera[2];
            let n = usize::from(cabecera[3]);
            let version_ip = (cabecera[4], cabecera[5], cabecera[6]);
            p += 8;
            let paso = if bases64 { 8 } else { 4 };
            let mut bases = Vec::with_capacity(n);
            for i in 0..n {
                bases.push(u32_en(d, p + i * paso)?);
            }
            p += n * paso;
            ips.push(Ip { identificador, instancia, version: version_ip, bases });
        }
    }
    Ok(ips)
}
