//! Microcódigo del procesador: carga temprana en cada CPU.
//!
//! El archivo llega en el paquete de arranque, uno por fabricante y tal como
//! lo publica cada uno: `UCODE-INTEL.BIN` (actualizaciones de Intel una tras
//! otra) y `UCODE-AMD.BIN` (contenedores de AMD uno tras otro). `iniciar()`
//! corre antes de leer CPUID, porque una actualización puede agregar o quitar
//! características, y deja elegida la que le toca a este procesador;
//! `aplicar_en_esta_cpu()` la repite en cada CPU al encenderla y al despertar
//! de S3 (el procesador la pierde al apagarse).
//!
//! Antes de darle nada al procesador se comprueban la firma del modelo, la
//! plataforma, los largos y las sumas (I-061). La autenticidad la comprueba el
//! propio procesador: si la rechaza, la revisión no cambia y se dice.
//!
//! `microcodigo=no` deja la revisión que puso el BIOS.

use core::fmt;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use comun::arranque::{InfoArranque, MAX_PROGRAMAS};

use super::registros::{self, cpuid};
use crate::memoria::{DirFisica, fisica_a_virtual};

const ARCHIVO_INTEL: &[u8] = b"UCODE-INTEL.BIN";
const ARCHIVO_AMD: &[u8] = b"UCODE-AMD.BIN";

/// Revisión cargada: Intel en la mitad alta, AMD en la baja.
const MSR_REVISION: u32 = 0x8B;
const MSR_PLATAFORMA_INTEL: u32 = 0x17;
const MSR_CARGAR_INTEL: u32 = 0x79;
const MSR_CARGAR_AMD: u32 = 0xC001_0020;

const CABECERA_INTEL: usize = 48;
const TABLA_EXTENDIDA_INTEL: usize = 20;
const FIRMA_EXTENDIDA_INTEL: usize = 12;
/// Tamaños que valen cuando la cabecera de Intel los deja en 0.
const DATOS_INTEL_DEFECTO: usize = 2000;
const TOTAL_INTEL_DEFECTO: usize = 2048;

const MAGIA_AMD: u32 = 0x0041_4D44;
const SECCION_EQUIVALENCIAS_AMD: u32 = 0;
const SECCION_PARCHE_AMD: u32 = 1;
const CABECERA_PARCHE_AMD: usize = 64;
const EQUIVALENCIA_AMD: usize = 16;
/// Revisiones finales de la familia 10h: el fabricante pide no pisarlas.
const FINALES_AMD: [u32; 3] = [0x0100_0098, 0x0100_009F, 0x0100_00AF];

const NINGUNO: u8 = 0;
const INTEL: u8 = 1;
const AMD: u8 = 2;

static FABRICANTE: AtomicU8 = AtomicU8::new(NINGUNO);
/// Dirección virtual (mapa directo) de lo que se le da al procesador: los
/// datos en Intel, la cabecera del parche en AMD.
static DIRECCION: AtomicU64 = AtomicU64::new(0);
static REVISION: AtomicU32 = AtomicU32::new(0);
static FIRMA: AtomicU32 = AtomicU32::new(0);
/// Rango físico que hay que conservar.
static FISICA: AtomicU64 = AtomicU64::new(0);
static LARGO: AtomicUsize = AtomicUsize::new(0);
/// Revisión que dejó el BIOS en la CPU de arranque.
static REVISION_BIOS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Motivo {
    Truncado,
    Cabecera,
    Suma,
    TablaExtendida,
}

impl fmt::Display for Motivo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Motivo::Truncado => "el archivo está cortado",
            Motivo::Cabecera => "la cabecera no es la de un archivo de microcódigo",
            Motivo::Suma => "la suma de comprobación no da",
            Motivo::TablaExtendida => "la tabla extendida de firmas está dañada",
        })
    }
}

/// Lo elegido dentro del archivo.
#[derive(Clone, Copy)]
struct Eleccion {
    revision: u32,
    /// Desplazamiento de lo que se le da al procesador.
    entrega: usize,
    inicio: usize,
    largo: usize,
}

fn u32_en(datos: &[u8], d: usize) -> Option<u32> {
    let b = datos.get(d..d.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u16_en(datos: &[u8], d: usize) -> Option<u16> {
    let b = datos.get(d..d.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

/// Suma de las palabras de 32 bits.
fn suma(datos: &[u8]) -> u32 {
    datos.chunks_exact(4).fold(0u32, |s, b| s.wrapping_add(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
}

/// La mejor actualización de Intel para `firma` y el bit de `plataforma`.
fn elegir_intel(archivo: &[u8], firma: u32, plataforma: u32, actual: u32) -> Result<Option<Eleccion>, Motivo> {
    let toca = |sig: u32, pf: u32| sig == firma && (pf & plataforma != 0 || pf == 0);
    let mut mejor: Option<Eleccion> = None;
    let mut inicio = 0usize;
    while archivo.len() - inicio >= CABECERA_INTEL {
        let resto = &archivo[inicio..];
        let campo = |d: usize| u32_en(resto, d).ok_or(Motivo::Truncado);
        if campo(0)? != 1 || campo(20)? != 1 {
            return Err(Motivo::Cabecera);
        }
        let (datos, total) = match campo(28)? as usize {
            0 => (DATOS_INTEL_DEFECTO, TOTAL_INTEL_DEFECTO),
            datos => (datos, campo(32)? as usize),
        };
        let fin_datos = datos.checked_add(CABECERA_INTEL).ok_or(Motivo::Cabecera)?;
        if datos % 4 != 0 || total % 4 != 0 || total < fin_datos {
            return Err(Motivo::Cabecera);
        }
        let entero = resto.get(..total).ok_or(Motivo::Truncado)?;

        let mut es_esta = toca(campo(12)?, campo(24)?);
        if total - fin_datos >= TABLA_EXTENDIDA_INTEL {
            let tabla = &entero[fin_datos..];
            let cuantas = u32_en(tabla, 0).ok_or(Motivo::TablaExtendida)? as usize;
            let largo = cuantas
                .checked_mul(FIRMA_EXTENDIDA_INTEL)
                .and_then(|n| n.checked_add(TABLA_EXTENDIDA_INTEL))
                .ok_or(Motivo::TablaExtendida)?;
            let tabla = tabla.get(..largo).ok_or(Motivo::TablaExtendida)?;
            if !es_esta {
                es_esta = tabla[TABLA_EXTENDIDA_INTEL..]
                    .chunks_exact(FIRMA_EXTENDIDA_INTEL)
                    .any(|f| matches!((u32_en(f, 0), u32_en(f, 4)), (Some(sig), Some(pf)) if toca(sig, pf)));
            }
            if es_esta && suma(tabla) != 0 {
                return Err(Motivo::TablaExtendida);
            }
        }
        let revision = campo(4)?;
        if es_esta && revision > mejor.map_or(actual, |m| m.revision) {
            if suma(&entero[..fin_datos]) != 0 {
                return Err(Motivo::Suma);
            }
            mejor = Some(Eleccion { revision, entrega: inicio + CABECERA_INTEL, inicio, largo: total });
        }
        inicio += total;
    }
    Ok(mejor)
}

/// El mejor parche de AMD para `firma` (CPUID 1 EAX).
fn elegir_amd(archivo: &[u8], firma: u32, actual: u32) -> Result<Option<Eleccion>, Motivo> {
    let mut mejor: Option<Eleccion> = None;
    // Identificador equivalente de este procesador en el contenedor actual.
    let mut equivalente: Option<u16> = None;
    let mut d = 0usize;
    while archivo.len() - d >= 8 {
        let tipo = u32_en(archivo, d).ok_or(Motivo::Truncado)?;
        if tipo == MAGIA_AMD {
            // Empieza otro contenedor, con su propia tabla de equivalencias.
            equivalente = None;
            d += 4;
            let seccion = u32_en(archivo, d).ok_or(Motivo::Truncado)?;
            if seccion != SECCION_EQUIVALENCIAS_AMD {
                return Err(Motivo::Cabecera);
            }
            let largo = u32_en(archivo, d + 4).ok_or(Motivo::Truncado)? as usize;
            d += 8;
            let fin = d.checked_add(largo).ok_or(Motivo::Cabecera)?;
            let tabla = archivo.get(d..fin).ok_or(Motivo::Truncado)?;
            for entrada in tabla.chunks_exact(EQUIVALENCIA_AMD) {
                match u32_en(entrada, 0) {
                    Some(0) | None => break,
                    Some(cpu) if cpu == firma => {
                        equivalente = u16_en(entrada, 12);
                        break;
                    }
                    Some(_) => {}
                }
            }
            d = fin;
            continue;
        }
        if tipo != SECCION_PARCHE_AMD || d == 0 {
            return Err(Motivo::Cabecera);
        }
        let largo = u32_en(archivo, d + 4).ok_or(Motivo::Truncado)? as usize;
        d += 8;
        let fin = d.checked_add(largo).ok_or(Motivo::Cabecera)?;
        let parche = archivo.get(d..fin).ok_or(Motivo::Truncado)?;
        if largo < CABECERA_PARCHE_AMD {
            return Err(Motivo::Cabecera);
        }
        let revision = u32_en(parche, 4).ok_or(Motivo::Truncado)?;
        if equivalente.is_some() && u16_en(parche, 24) == equivalente && revision > mejor.map_or(actual, |m| m.revision) {
            mejor = Some(Eleccion { revision, entrega: d, inicio: d, largo });
        }
        d = fin;
    }
    Ok(mejor)
}

fn fabricante() -> u8 {
    let r = cpuid(0, 0);
    match (r.ebx, r.edx, r.ecx) {
        (0x756E_6547, 0x4965_6E69, 0x6C65_746E) => INTEL,
        (0x6874_7541, 0x6974_6E65, 0x444D_4163) => AMD,
        _ => NINGUNO,
    }
}

/// Bajo un hipervisor el microcódigo lo pone el anfitrión.
fn bajo_hipervisor() -> bool {
    cpuid(1, 0).ecx & (1 << 31) != 0
}

fn leer_revision(fabricante: u8) -> u32 {
    match fabricante {
        INTEL => {
            // SEGURIDAD: escribir 0 en IA32_BIOS_SIGN_ID y ejecutar CPUID es
            // la forma documentada de leer la revisión.
            unsafe { registros::escribir_msr(MSR_REVISION, 0) };
            let _ = cpuid(1, 0);
            (registros::leer_msr(MSR_REVISION) >> 32) as u32
        }
        AMD => registros::leer_msr(MSR_REVISION) as u32,
        _ => 0,
    }
}

/// Revisión de microcódigo de esta CPU (0 si el fabricante no la publica).
pub fn revision_actual() -> u32 {
    if bajo_hipervisor() { 0 } else { leer_revision(fabricante()) }
}

/// Revisión que había puesto el BIOS en la CPU de arranque.
pub fn revision_del_bios() -> u32 {
    REVISION_BIOS.load(Ordering::Relaxed)
}

/// El archivo del paquete con ese nombre: dirección física y contenido.
fn archivo(info: &'static InfoArranque, nombre: &[u8]) -> Option<(u64, &'static [u8])> {
    let cuantos = (info.cantidad_programas as usize).min(MAX_PROGRAMAS);
    let p = info.programas[..cuantos].iter().find(|p| {
        let largo = p.nombre.iter().position(|&b| b == 0).unwrap_or(p.nombre.len());
        p.nombre[..largo].eq_ignore_ascii_case(nombre)
    })?;
    let largo = usize::try_from(p.tamano).ok()?;
    // SEGURIDAD: el cargador dejó el archivo entero en esa memoria, que está en
    // el mapa directo y no cambia hasta `liberar_datos_arranque`.
    let datos = unsafe { core::slice::from_raw_parts(fisica_a_virtual(DirFisica(p.fisica)).cast_const(), largo) };
    Some((p.fisica, datos))
}

/// Elige la actualización de este procesador y la carga en la CPU de arranque.
/// Va antes de `iniciar_bsp_temprano`, con el mapa directo, las opciones y el
/// registro listos.
pub fn iniciar(info: &'static InfoArranque) {
    let marca = fabricante();
    if marca == NINGUNO || bajo_hipervisor() {
        return;
    }
    let firma = cpuid(1, 0).eax;
    if marca == AMD && (firma >> 8) & 0xF != 0xF || marca == AMD && (firma >> 20) & 0xFF == 0 {
        // AMD no publica actualizaciones cargables antes de la familia 10h.
        return;
    }
    let actual = leer_revision(marca);
    REVISION_BIOS.store(actual, Ordering::Relaxed);
    if crate::opciones::opcion("microcodigo") == Some("no") {
        crate::aviso!("microcódigo: revisión {:#x} del BIOS; no se actualiza porque la opción «microcodigo=no» lo pide", actual);
        return;
    }
    let nombre = if marca == INTEL { ARCHIVO_INTEL } else { ARCHIVO_AMD };
    let texto = core::str::from_utf8(nombre).unwrap_or("?");
    let Some((fisica, datos)) = archivo(info, nombre) else {
        crate::info!("microcódigo: revisión {:#x} del BIOS; el paquete de arranque no trae «{}»", actual, texto);
        return;
    };
    let elegido = if marca == INTEL {
        // Bits 52:50 de IA32_PLATFORM_ID: qué bit de «plataformas» es el nuestro.
        let plataforma = 1u32 << ((registros::leer_msr(MSR_PLATAFORMA_INTEL) >> 50) & 7);
        elegir_intel(datos, firma, plataforma, actual)
    } else if FINALES_AMD.contains(&actual) {
        Ok(None)
    } else {
        elegir_amd(datos, firma, actual)
    };
    let e = match elegido {
        Ok(Some(e)) => e,
        Ok(None) => {
            crate::info!("microcódigo: revisión {:#x}; «{}» no trae una más nueva para este procesador ({:#x})", actual, texto, firma);
            return;
        }
        Err(motivo) => {
            crate::error!("microcódigo: «{}» no se usa: {}; queda la revisión {:#x} del BIOS", texto, motivo, actual);
            return;
        }
    };
    let virtual_ = datos.as_ptr() as u64 + e.entrega as u64;
    if marca == INTEL && virtual_ % 16 != 0 {
        crate::error!("microcódigo: la actualización {:#x} no está alineada a 16 bytes en «{}»; no se carga", e.revision, texto);
        return;
    }
    DIRECCION.store(virtual_, Ordering::Relaxed);
    REVISION.store(e.revision, Ordering::Relaxed);
    FIRMA.store(firma, Ordering::Relaxed);
    FISICA.store(fisica.wrapping_add(e.inicio as u64), Ordering::Relaxed);
    LARGO.store(e.largo, Ordering::Relaxed);
    FABRICANTE.store(marca, Ordering::Release);
    let nueva = aplicar();
    if nueva == e.revision {
        crate::info!("microcódigo: actualizado de {:#x} a {:#x}", actual, nueva);
    } else {
        crate::error!("microcódigo: el procesador rechazó la revisión {:#x}; sigue en {:#x}", e.revision, nueva);
        FABRICANTE.store(NINGUNO, Ordering::Release);
    }
}

/// Le da al procesador la actualización elegida; devuelve la revisión que queda.
fn aplicar() -> u32 {
    let marca = FABRICANTE.load(Ordering::Acquire);
    let actual = leer_revision(marca);
    let elegida = REVISION.load(Ordering::Relaxed);
    // En AMD cada hilo la recibe aunque su hermano ya la haya cargado.
    if actual > elegida || (marca == INTEL && actual == elegida) {
        return actual;
    }
    let msr = if marca == INTEL { MSR_CARGAR_INTEL } else { MSR_CARGAR_AMD };
    // Intel pide escribir antes las líneas modificadas en los modelos con
    // errata de WBINVD (Broadwell); hacerlo siempre no estorba.
    if marca == INTEL {
        registros::wbinvd();
    }
    // SEGURIDAD: la dirección es la de una actualización entera, con sus sumas
    // y su firma comprobadas, en memoria del mapa directo que se conserva.
    unsafe { registros::escribir_msr(msr, DIRECCION.load(Ordering::Relaxed)) };
    leer_revision(marca)
}

/// Repite la carga en esta CPU, al encenderla o al despertar de S3. Antes de
/// `activar_en_esta_cpu`, para que las protecciones nuevas ya existan.
pub(super) fn aplicar_en_esta_cpu() {
    if FABRICANTE.load(Ordering::Acquire) == NINGUNO {
        return;
    }
    let firma = cpuid(1, 0).eax;
    if firma != FIRMA.load(Ordering::Relaxed) {
        crate::aviso!("microcódigo: la CPU {} es {:#x}, distinta de la de arranque; queda con el microcódigo del BIOS", super::percpu::indice(), firma);
        return;
    }
    let elegida = REVISION.load(Ordering::Relaxed);
    let queda = aplicar();
    if queda < elegida {
        crate::error!("microcódigo: la CPU {} quedó en la revisión {:#x}, no en {:#x}", super::percpu::indice(), queda, elegida);
    }
}

/// Conserva la memoria de la actualización elegida (la pide `main` cuando el
/// asignador ya existe, antes de `liberar_datos_arranque`).
pub fn retener() {
    if FABRICANTE.load(Ordering::Acquire) == NINGUNO {
        return;
    }
    let inicio = FISICA.load(Ordering::Relaxed);
    let largo = LARGO.load(Ordering::Relaxed) as u64;
    if let Err(e) = crate::memoria::retener_rango(DirFisica(inicio), largo) {
        crate::error!("microcódigo: no se pudo conservar la actualización ({:?}); las demás CPU quedan con la del BIOS", e);
        FABRICANTE.store(NINGUNO, Ordering::Release);
    }
}
