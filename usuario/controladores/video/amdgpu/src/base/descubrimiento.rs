//! La tabla de descubrimiento: la que la propia gráfica deja al final de su
//! memoria de video y que dice qué bloques tiene, en qué versión y dónde están
//! sus registros. Se valida entera (firmas y sumas) antes de usarla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;

use super::registros::{BLOQUES, Mmio};
use crate::interfaz::RegistrosAbsolutos as _;
use super::Mapa;
use crate::interfaz::{Bloque, Falla, R, Registros};

/// Dónde queda desde el final de la memoria de video, y cuánto se lee.
const DESDE_EL_FINAL: u64 = 64 << 10;
pub const LARGO: usize = 10 << 10;
/// Palabra absoluta con la memoria de video en MiB (RCC_CONFIG_MEMSIZE). Es la
/// única dirección que se usa antes de tener la tabla.
pub const TAMANO_VIDEO: u32 = 0xde3;
const FIRMA_BINARIO: u32 = 0x2821_1407;
const FIRMA_TABLA_IP: u32 = 0x5344_5049;
/// «HARV»: la tabla de bloques que vienen apagados de fábrica.
const FIRMA_COSECHA: u32 = 0x5652_4148;
/// Cuántas entradas tiene, como mucho.
const MAX_COSECHA: usize = 32;
/// Palabra absoluta donde el firmware de la tarjeta dice que terminó
/// (MP0_SMN_C2PMSG_33, bit 31), y lo más que tarda.
const LISTO: u32 = 0x1_6061;
const PLAZO_LISTO_US: u64 = 2_000_000;
/// Palabras absolutas donde el firmware dice dónde dejó la tabla cuando no
/// está en su lugar de siempre (DRIVER_SCRATCH_0 a 2: posición y tamaño).
const DONDE_BAJO: u32 = 0x94;
const DONDE_ALTO: u32 = 0x95;
const DONDE_LARGO: u32 = 0x96;
/// Lo más que se acepta que mida la zona.
const LARGO_MAXIMO: usize = 1 << 20;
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
    (12, Bloque::Vcn),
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

    /// Lee la tabla en cualquier gráfica que la traiga: espera a que el firmware
    /// de la tarjeta termine, la busca en su lugar y, si no está, donde él diga.
    pub fn leer_general(regs: &Mmio, bar0: &Mapa) -> R<Tabla> {
        let hasta = regs.ahora_ns().saturating_add(PLAZO_LISTO_US * 1000);
        while regs.leer_absoluto(LISTO) >> 31 == 0 {
            if regs.ahora_ns() > hasta {
                nv::eprintln!("video: el firmware de la tarjeta no avisó que terminó en 2 s; se sigue");
                break;
            }
            regs.dormir_us(1000);
        }
        let video = memoria_de_video(regs)?;
        let posicion = video.saturating_sub(DESDE_EL_FINAL);
        let (mut crudo, mut origen) = copiar(regs, bar0, posicion, LARGO);
        if u32_en(&crudo, 0)? != FIRMA_BINARIO {
            let largo = regs.leer_absoluto(DONDE_LARGO) as usize;
            if largo >= LARGO && largo <= LARGO_MAXIMO {
                let donde = u64::from(regs.leer_absoluto(DONDE_ALTO)) << 32 | u64::from(regs.leer_absoluto(DONDE_BAJO));
                if donde.checked_add(largo as u64).is_none_or(|fin| fin > video) {
                    return Err(Falla::nueva(format!("el firmware dice que la tabla de descubrimiento está en {:#x} y mide {:#x}: no cabe en la memoria de video", donde, largo)));
                }
                (crudo, origen) = copiar(regs, bar0, donde, largo);
                origen.push_str(", donde dijo el firmware");
            }
        }
        let ips = analizar(&crudo)?;
        Ok(Tabla { ips, crudo, video, origen })
    }

    /// Una instancia de un bloque por su identificador de hardware.
    pub fn por_identificador(&self, identificador: u16, instancia: u8) -> Option<&Ip> {
        self.ips.iter().find(|i| i.identificador == identificador && i.instancia == instancia)
    }

    /// Si esa instancia viene apagada de fábrica.
    pub fn cosechado(&self, identificador: u16, instancia: u8) -> bool {
        let Some(posicion) = posicion_de(&self.crudo, 2) else { return false };
        if u32_en(&self.crudo, posicion).ok() != Some(FIRMA_COSECHA) {
            return false;
        }
        (0..MAX_COSECHA)
            .map_while(|i| self.crudo.get(posicion + 8 + i * 4..posicion + 12 + i * 4))
            .take_while(|e| e[0] != 0 || e[1] != 0)
            .any(|e| u16::from_le_bytes([e[0], e[1]]) == identificador && e[2] == instancia)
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

/// El aparato sigue ahí: uno desconectado contesta todo unos.
pub fn contesta(regs: &Mmio) -> bool {
    regs.leer_absoluto(TAMANO_VIDEO) != u32::MAX
}

/// Memoria de video en bytes, según RCC_CONFIG_MEMSIZE.
pub fn memoria_de_video(regs: &Mmio) -> R<u64> {
    let mib = regs.leer_absoluto(TAMANO_VIDEO);
    if mib == 0 || mib == u32::MAX || u64::from(mib) << 20 < DESDE_EL_FINAL {
        return Err(Falla::nueva(format!(
            "RCC_CONFIG_MEMSIZE ({:#x}) = {:#x}: la gráfica no dice cuánta memoria de video tiene; si la guarda en la del sistema, su sitio solo está en ACPI y no se sabe leer",
            TAMANO_VIDEO, mib
        )));
    }
    Ok(u64::from(mib) << 20)
}

/// Copia un tramo de la memoria de video: por el BAR 0 si llega, o palabra a
/// palabra por el índice MM.
fn copiar(regs: &Mmio, bar0: &Mapa, posicion: u64, largo: usize) -> (Vec<u8>, String) {
    let mut crudo = alloc::vec![0u8; largo];
    if posicion + largo as u64 <= bar0.largo() as u64 {
        bar0.copiar_desde(posicion as usize, &mut crudo);
        return (crudo, format!("BAR 0 en {:#x}", posicion));
    }
    for (i, trozo) in crudo.chunks_mut(4).enumerate() {
        let palabra = regs.leer_video_por_indice(posicion + i as u64 * 4);
        trozo.copy_from_slice(&palabra.to_le_bytes()[..trozo.len()]);
    }
    (crudo, format!("índice MM en {:#x} (fuera de los {} MiB mapeados del BAR 0)", posicion, bar0.largo() >> 20))
}

/// Dónde empieza la lista de tablas del binario: la versión 2 lleva antes
/// cuántas son.
fn lista_de_tablas(d: &[u8]) -> R<usize> {
    match u16_en(d, 4)? {
        0 | 1 => Ok(12),
        2 => Ok(16),
        v => Err(Falla::nueva(format!("tabla de descubrimiento: el binario es de la versión {} y se conocen hasta la 2", v))),
    }
}

/// Posición de la tabla `numero` del binario (0 bloques, 2 cosecha).
pub(crate) fn posicion_de(d: &[u8], numero: usize) -> Option<usize> {
    let lista = lista_de_tablas(d).ok()?;
    if lista == 16 && numero >= usize::from(u16_en(d, 12).ok()?) {
        return None;
    }
    let posicion = usize::from(u16_en(d, lista + numero * 8).ok()?);
    (posicion != 0).then_some(posicion)
}

pub(crate) fn u16_en(d: &[u8], p: usize) -> R<u16> {
    let b = d.get(p..p + 2).ok_or_else(|| fuera(p))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub(crate) fn u32_en(d: &[u8], p: usize) -> R<u32> {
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
    let lista = lista_de_tablas(d)?;
    let posicion = usize::from(u16_en(d, lista)?);
    let suma_tabla = u16_en(d, lista + 2)?;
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
