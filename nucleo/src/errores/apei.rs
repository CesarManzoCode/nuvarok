//! Errores de hardware que atiende primero el firmware y cuenta por ACPI (APEI):
//! las fuentes genéricas de la HEST, y lo que la BERT guardó de un fallo que
//! acabó en reinicio. Datos en I-061 (ACPI 6.5, cap. 18, y UEFI, apéndice N).
//!
//! Cada fuente genérica (tipos 9 y 10) tiene un registro que dice dónde está su
//! bloque de estado. El hilo «errores» los mira cada `periodo_ns`: sirve para
//! todas las formas de aviso (SCI, NMI, CMCI, línea), solo que las que no son
//! por sondeo se ven con ese retraso.
//!
//! El bloque: bits de estado (0 no corregido, 1 corregido, 2 y 3 varios), dónde
//! empieza y cuánto mide lo crudo, cuánto miden las entradas, gravedad; después,
//! las entradas, cada una con su GUID y sus datos. Poner a 0 los bits de estado
//! lo reconoce; el tipo 10 pide además escribir en su registro de acuse.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use comun::llamadas::Cache;

use crate::acpi::fadt::DireccionGenerica;
use crate::acpi::tablas::{leer_u8, leer_u16, leer_u32, leer_u64, mapear, tabla};
use crate::reloj::Temporizador;
use crate::sinc::Candado;

const CABECERA_BLOQUE: usize = 20;
/// Bloque más grande que se acepta: lo normal son 4 KiB.
const MAXIMO_BLOQUE: usize = 1 << 20;
/// Cada fuente ocupa memoria mapeada para siempre: tope contra tablas dañadas.
const MAXIMO_FUENTES: usize = 256;
const PERIODO_NORMAL_NS: i64 = 5_000_000_000;
const PERIODO_MINIMO_NS: i64 = 1_000_000_000;
const HOLGURA_NS: u64 = 500_000_000;

/// GUID de las secciones que se interpretan, en el orden de la memoria.
const SECCION_MEMORIA: [u8; 16] =
    [0x14, 0x11, 0xBC, 0xA5, 0x64, 0x6F, 0xDE, 0x4E, 0xB8, 0x63, 0x3E, 0x83, 0xED, 0x7C, 0x83, 0xB1];
const SECCION_PCIE: [u8; 16] =
    [0x54, 0xE9, 0x95, 0xD9, 0xC1, 0xBB, 0x0F, 0x43, 0xAD, 0x91, 0xB4, 0x4D, 0xCB, 0x3C, 0x6F, 0x35];
const SECCION_PROCESADOR: [u8; 16] =
    [0xAD, 0xCC, 0x76, 0x98, 0xB4, 0x47, 0xDB, 0x4B, 0xB6, 0x5E, 0x16, 0xF1, 0x93, 0xC4, 0xF3, 0xDB];
const SECCION_X86: [u8; 16] =
    [0xB0, 0xA0, 0x3E, 0xDC, 0x44, 0xA1, 0x97, 0x47, 0xB9, 0x5B, 0x53, 0xFA, 0x24, 0x2B, 0x6E, 0x1D];

struct Fuente {
    id: u16,
    /// Registro con la dirección del bloque de estado.
    estado: DireccionGenerica,
    largo: usize,
    /// Dirección física que se mapeó y dónde quedó.
    mapeado: Option<(u64, usize)>,
    /// Registro de acuse (tipo 10), lo que se conserva y lo que se pone.
    acuse: Option<(DireccionGenerica, u64, u64)>,
}

static FUENTES: Candado<Vec<Fuente>> = Candado::new(Vec::new());
static CORREGIDOS_DEL_FIRMWARE: AtomicBool = AtomicBool::new(false);
static PERIODO: AtomicI64 = AtomicI64::new(PERIODO_NORMAL_NS);
static SONDEO: Temporizador = Temporizador::new();
static POR_MIRAR: AtomicBool = AtomicBool::new(false);

/// La HEST deja los errores corregidos del procesador al firmware.
pub(super) fn corregidos_del_firmware() -> bool {
    CORREGIDOS_DEL_FIRMWARE.load(Ordering::Relaxed)
}

/// Largo de una estructura de la HEST. `None` si no se conoce su tipo.
fn largo_de(t: &[u8], o: usize) -> Option<usize> {
    Some(match leer_u16(t, o) {
        0 => 40 + 28 * usize::from(*t.get(o + 32)?),
        1 | 11 => 48 + 28 * usize::from(*t.get(o + 44)?),
        2 => 20,
        6 => 48,
        7 => 44,
        8 => 56,
        9 => 64,
        10 => 92,
        _ => return None,
    })
}

/// Lee la HEST. Va antes de configurar los bancos, que preguntan
/// `corregidos_del_firmware`.
pub(super) fn leer_hest() {
    let Some(t) = crate::acpi::otras::hest() else { return };
    if t.len() < 40 {
        return;
    }
    let mut fuentes = FUENTES.lock();
    let mut periodo = PERIODO_NORMAL_NS;
    let mut o = 40usize;
    for _ in 0..leer_u32(t, 36) {
        if o + 8 > t.len() {
            break;
        }
        let Some(largo) = largo_de(t, o).filter(|largo| o + largo <= t.len()) else {
            crate::aviso!("errores: la HEST tiene en {:#x} una estructura de tipo {} que no se puede leer", o, leer_u16(t, o));
            break;
        };
        let e = &t[o..o + largo];
        o += largo;
        match leer_u16(e, 0) {
            // Corregidos del procesador: bandera 0, primero el firmware; octeto
            // 7, habilitada.
            1 if e[6] & 1 != 0 && e[7] != 0 => CORREGIDOS_DEL_FIRMWARE.store(true, Ordering::Relaxed),
            tipo @ (9 | 10) if e[7] != 0 => {
                let Some(estado) = DireccionGenerica::desde_bytes(&e[20..32]) else { continue };
                let largo = leer_u32(e, 60) as usize;
                if !(CABECERA_BLOQUE..=MAXIMO_BLOQUE).contains(&largo) {
                    crate::aviso!("errores: la fuente {} de la HEST da un bloque de {} bytes; se omite", leer_u16(e, 2), largo);
                    continue;
                }
                if fuentes.len() == MAXIMO_FUENTES || fuentes.try_reserve(1).is_err() {
                    crate::aviso!("errores: no caben más fuentes de la HEST; se omiten las demás");
                    break;
                }
                // Aviso de tipo 0: por sondeo, con su periodo en ms.
                if e[32] == 0 {
                    let pedido = i64::from(leer_u32(e, 36)).saturating_mul(1_000_000);
                    periodo = periodo.min(pedido.max(PERIODO_MINIMO_NS));
                }
                let acuse = (tipo == 10)
                    .then(|| DireccionGenerica::desde_bytes(&e[64..76]))
                    .flatten()
                    .map(|registro| (registro, leer_u64(e, 76), leer_u64(e, 84)));
                fuentes.push(Fuente { id: leer_u16(e, 2), estado, largo, mapeado: None, acuse });
            }
            _ => {}
        }
    }
    PERIODO.store(periodo, Ordering::Relaxed);
    if !fuentes.is_empty() || corregidos_del_firmware() {
        crate::info!(
            "errores: el firmware atiende {} fuentes de errores propias, que se miran cada {} ms{}",
            fuentes.len(),
            periodo / 1_000_000,
            if corregidos_del_firmware() { ", y los errores corregidos del procesador" } else { "" }
        );
    }
}

/// Empieza a mirar las fuentes (con el hilo «errores» en marcha).
pub(super) fn vigilar() {
    if !FUENTES.lock().is_empty() {
        avisar(0);
    }
}

fn avisar(_dato: usize) {
    POR_MIRAR.store(true, Ordering::Release);
    super::despertar();
    let plazo = crate::reloj::monotonico().saturating_add(PERIODO.load(Ordering::Relaxed));
    SONDEO.armar(plazo, HOLGURA_NS, avisar, 0);
}

/// Copia un bloque de estado de la memoria del firmware. `None` si no tiene nada
/// o sus largos no cuadran.
fn copiar(base: usize, largo: usize) -> Option<Vec<u8>> {
    // SEGURIDAD: `base` son `largo` bytes mapeados del firmware, al menos los 20
    // de la cabecera; el firmware puede escribirlos a la vez, por eso volátil.
    let estado = unsafe { core::ptr::read_volatile(base as *const u32) };
    if estado & 0xF == 0 {
        return None;
    }
    let mut copia = Vec::new();
    copia.try_reserve_exact(largo).ok()?;
    for i in 0..largo {
        // SEGURIDAD: como arriba; `i < largo`.
        copia.push(unsafe { core::ptr::read_volatile((base + i) as *const u8) });
    }
    Some(copia)
}

/// Mira todas las fuentes si toca (hilo «errores»). Devuelve las páginas con
/// memoria perdida que dieron.
pub(super) fn mirar(paginas: &mut Vec<u64>) {
    if !POR_MIRAR.swap(false, Ordering::AcqRel) {
        return;
    }
    // Se sacan para no registrar ni mapear con el candado tomado.
    let mut fuentes = core::mem::take(&mut *FUENTES.lock());
    for f in fuentes.iter_mut() {
        mirar_una(f, paginas);
    }
    *FUENTES.lock() = fuentes;
}

fn mirar_una(f: &mut Fuente, paginas: &mut Vec<u64>) {
    let fisica = match f.estado.leer() {
        Ok(fisica) if fisica != 0 => fisica,
        _ => return,
    };
    let base = match f.mapeado {
        Some((anterior, base)) if anterior == fisica => base,
        // El firmware lo movió: cada mapeo es para siempre, así que solo uno.
        Some(_) => return,
        None => match mapear(fisica, f.largo, Cache::Normal) {
            Ok(base) if base % 4 == 0 => {
                f.mapeado = Some((fisica, base));
                base
            }
            resultado => {
                crate::aviso!("errores: no se puede leer el bloque {:#x} de la fuente {} ({:?})", fisica, f.id, resultado);
                f.mapeado = Some((0, 0));
                return;
            }
        },
    };
    let Some(bloque) = copiar(base, f.largo) else { return };
    let mut texto = String::new();
    let _ = write!(texto, "fuente {} del firmware", f.id);
    let grave = describir(&bloque, &mut texto, paginas);
    // SEGURIDAD: la primera palabra del bloque mapeado; ponerla en 0 es el
    // reconocimiento que espera el firmware.
    unsafe { core::ptr::write_volatile(base as *mut u32, 0) };
    if let Some((registro, conservar, poner)) = &f.acuse {
        let resultado = registro.leer().and_then(|v| registro.escribir(v & conservar | poner));
        if let Err(e) = resultado {
            let _ = write!(texto, "; no se pudo acusar recibo ({e:?})");
        }
    }
    if grave {
        crate::error!("errores: {}", texto);
    } else {
        crate::aviso!("errores: {}", texto);
    }
}

fn gravedad(valor: u32) -> &'static str {
    match valor {
        0 => "no corregido, recuperable",
        1 => "fatal",
        2 => "corregido",
        _ => "informativo",
    }
}

/// Describe un bloque de estado. Devuelve si trae algo sin corregir.
fn describir(bloque: &[u8], texto: &mut String, paginas: &mut Vec<u64>) -> bool {
    let clase = leer_u32(bloque, 16);
    let _ = write!(texto, ": error {}", gravedad(clase));
    let fin = CABECERA_BLOQUE.saturating_add(leer_u32(bloque, 12) as usize).min(bloque.len());
    let mut o = CABECERA_BLOQUE;
    while o + 72 <= fin {
        let e = &bloque[o..fin];
        let propia = leer_u32(e, 16);
        // Desde la revisión 3 hay una fecha de 8 bytes antes de los datos.
        let cabecera: usize = if leer_u16(e, 20) >= 0x300 { 80 } else { 72 };
        let largo = leer_u32(e, 24) as usize;
        let Some(datos) = cabecera.checked_add(largo).and_then(|hasta| e.get(cabecera..hasta)) else {
            texto.push_str("; una entrada se sale del bloque");
            break;
        };
        seccion(&e[..16], propia, datos, texto, paginas);
        o += cabecera + largo;
    }
    clase < 2
}

fn seccion(guid: &[u8], clase: u32, datos: &[u8], texto: &mut String, paginas: &mut Vec<u64>) {
    let _ = write!(texto, "; {}", gravedad(clase));
    if guid == SECCION_MEMORIA && datos.len() >= 73 {
        texto.push_str(" en la memoria");
        let validos = leer_u64(datos, 0);
        if validos & (1 << 1) != 0 {
            let direccion = leer_u64(datos, 16);
            let _ = write!(texto, ", dirección {:#x}", direccion);
            if clase == 0 && paginas.try_reserve(1).is_ok() {
                paginas.push(direccion & !0xFFF);
            }
        }
        for (bit, nombre, lugar) in
            [(3, "nodo", 32), (4, "tarjeta", 34), (5, "módulo", 36), (6, "banco", 38), (7, "chip", 40), (8, "fila", 42), (9, "columna", 44)]
        {
            if validos & (1 << bit) != 0 {
                let _ = write!(texto, ", {} {}", nombre, leer_u16(datos, lugar));
            }
        }
        if validos & (1 << 14) != 0 {
            let _ = write!(texto, ", tipo {}", leer_u8(datos, 72));
        }
        return;
    }
    let nombre = if guid == SECCION_PCIE {
        " en PCIe"
    } else if guid == SECCION_PROCESADOR || guid == SECCION_X86 {
        " en el procesador"
    } else {
        " de otra clase"
    };
    let _ = write!(texto, "{nombre}, GUID (en bytes) {guid:02x?}, datos");
    for b in datos.iter().take(256) {
        let _ = write!(texto, " {b:02x}");
    }
    if datos.len() > 256 {
        let _ = write!(texto, " (y {} bytes más)", datos.len() - 256);
    }
}

/// Registra lo que la BERT guardó: un error que la vez anterior acabó en
/// reinicio antes de que el núcleo pudiera mostrarlo.
pub(super) fn informar_bert() {
    let Some(t) = tabla(*b"BERT", 0).filter(|t| t.len() >= 48) else { return };
    let (largo, fisica) = (leer_u32(t, 36) as usize, leer_u64(t, 40));
    if fisica == 0 || !(CABECERA_BLOQUE..=MAXIMO_BLOQUE).contains(&largo) {
        return;
    }
    let base = match mapear(fisica, largo, Cache::Normal) {
        Ok(base) if base % 4 == 0 => base,
        otro => {
            crate::aviso!("errores: no se puede leer la región de la BERT en {:#x} ({:?})", fisica, otro);
            return;
        }
    };
    let Some(region) = copiar(base, largo) else { return };
    let mut texto = String::from("antes de este arranque");
    // Aquellas páginas ya no tienen el dato dañado: no se apartan.
    describir(&region, &mut texto, &mut Vec::new());
    crate::error!("errores: {}", texto);
}
