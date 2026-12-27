//! Búsqueda, validación e índice de las tablas ACPI.
//!
//! Partiendo del RSDP que entrega el cargador se valida la raíz (XSDT, o RSDT
//! si no hay XSDT utilizable), se mapea cada tabla que lista, y se arma un
//! índice fijo (sin memoria dinámica). Una tabla con suma de verificación mala
//! se registra con `aviso!` y se usa igual si su largo es coherente. Además se
//! localizan la DSDT y el FACS a partir de la FADT.

use core::slice;

use comun::llamadas::{Cache, Error};

use super::fadt::{self, Fadt};
use crate::memoria::zona_nucleo::mapear_mmio;
use crate::memoria::{DirFisica, esta_en_mapa_directo, fisica_a_virtual};
use crate::sinc::Una;

/// Largo de la cabecera común de toda tabla ACPI.
pub const LARGO_CABECERA: usize = 36;
/// Máximo de tablas que registra el índice (sin contar la DSDT, que se agrega aparte).
const MAX_TABLAS: usize = 128;
/// Una tabla más larga que esto se considera corrupta.
const MAX_LARGO_TABLA: usize = 64 << 20;
/// Largo mínimo y máximo aceptados para el FACS.
const MIN_LARGO_FACS: usize = 24;
const MAX_LARGO_FACS: usize = 4096;

const FIRMA_RSDP: [u8; 8] = *b"RSD PTR ";

#[derive(Clone, Copy)]
struct EntradaTabla {
    firma: [u8; 4],
    fisica: u64,
    datos: &'static [u8],
}

impl EntradaTabla {
    const VACIA: EntradaTabla = EntradaTabla {
        firma: [0; 4],
        fisica: 0,
        datos: &[],
    };
}

/// Ubicación mapeada del FACS (la única tabla que el sistema escribe).
#[derive(Clone, Copy)]
pub(crate) struct RegionFacs {
    pub fisica: u64,
    pub direccion_virtual: usize,
    pub largo: usize,
}

struct Indice {
    cantidad: usize,
    entradas: [EntradaTabla; MAX_TABLAS + 1],
    facs: Option<RegionFacs>,
}

static INDICE: Una<Indice> = Una::new();

// --- Lectura de campos --------------------------------------------------------

/// Lee un byte; 0 si está fuera de la tabla (las tablas viejas son más cortas).
pub(crate) fn leer_u8(datos: &[u8], desplazamiento: usize) -> u8 {
    datos.get(desplazamiento).copied().unwrap_or(0)
}

/// Lee un `u16` little endian; 0 si no cabe en la tabla.
pub(crate) fn leer_u16(datos: &[u8], desplazamiento: usize) -> u16 {
    match datos.get(desplazamiento..desplazamiento.saturating_add(2)) {
        Some(b) => u16::from_le_bytes([b[0], b[1]]),
        None => 0,
    }
}

/// Lee un `u32` little endian; 0 si no cabe en la tabla.
pub(crate) fn leer_u32(datos: &[u8], desplazamiento: usize) -> u32 {
    match datos.get(desplazamiento..desplazamiento.saturating_add(4)) {
        Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

/// Lee un `u64` little endian; 0 si no cabe en la tabla.
pub(crate) fn leer_u64(datos: &[u8], desplazamiento: usize) -> u64 {
    match datos.get(desplazamiento..desplazamiento.saturating_add(8)) {
        Some(b) => u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        None => 0,
    }
}

/// Suma de todos los bytes módulo 256; una estructura válida suma 0.
pub(crate) fn suma(datos: &[u8]) -> u8 {
    datos.iter().fold(0u8, |acumulado, &b| acumulado.wrapping_add(b))
}

/// Firma como texto, para los mensajes.
pub(crate) fn firma_texto(firma: &[u8; 4]) -> &str {
    core::str::from_utf8(firma).unwrap_or("????")
}

// --- Mapeo ---------------------------------------------------------------------

/// Devuelve una dirección virtual del núcleo para `largo` bytes desde la
/// dirección física `fisica`. Con caché normal y dentro del mapa directo usa el
/// mapa directo; en cualquier otro caso mapea la zona del núcleo (el mapeo
/// nunca se deshace: las tablas y los registros viven hasta el apagado).
pub(crate) fn mapear(fisica: u64, largo: usize, cache: Cache) -> Result<usize, Error> {
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let largo64 = largo as u64;
    if fisica.checked_add(largo64).is_none() {
        return Err(Error::FueraDeRango);
    }
    if cache == Cache::Normal && esta_en_mapa_directo(DirFisica(fisica), largo64) {
        return Ok(fisica_a_virtual(DirFisica(fisica)) as usize);
    }
    let pagina = fisica & !0xFFF;
    let desplazamiento = fisica - pagina;
    let total = (desplazamiento + largo64 + 0xFFF) & !0xFFF;
    let base = mapear_mmio(DirFisica(pagina), total, cache)?;
    Ok(base.0 as usize + desplazamiento as usize)
}

/// Convierte una región ya mapeada en una rebanada de solo lectura.
fn rebanada(direccion_virtual: usize, largo: usize) -> &'static [u8] {
    // SEGURIDAD: la región fue mapeada por `mapear` con al menos `largo` bytes
    // legibles, el mapeo no se deshace nunca y las tablas ACPI no cambian
    // mientras el sistema está encendido (el único que las escribe es el FACS,
    // que no pasa por aquí).
    unsafe { slice::from_raw_parts(direccion_virtual as *const u8, largo) }
}

// --- RSDP ----------------------------------------------------------------------

/// Resultado de validar el RSDP: direcciones físicas de las tablas raíz.
struct Raices {
    xsdt: Option<u64>,
    rsdt: Option<u64>,
}

fn leer_rsdp(rsdp_fisica: u64) -> Result<Raices, Error> {
    let base = mapear(rsdp_fisica, 20, Cache::Normal)?;
    let basico = rebanada(base, 20);
    if basico[0..8] != FIRMA_RSDP {
        crate::error!("ACPI: el RSDP en {:#x} no tiene la firma \"RSD PTR \"", rsdp_fisica);
        return Err(Error::FormatoInvalido);
    }
    if suma(basico) != 0 {
        crate::error!("ACPI: el RSDP en {:#x} tiene la suma de verificación de 20 bytes mala", rsdp_fisica);
        return Err(Error::FormatoInvalido);
    }
    let revision = basico[15];
    let rsdt = leer_u32(basico, 16) as u64;
    let rsdt = if rsdt != 0 { Some(rsdt) } else { None };

    if revision < 2 {
        return Ok(Raices { xsdt: None, rsdt });
    }

    // Revisión 2 o posterior: estructura extendida de 36 bytes como mínimo.
    let base_ext = mapear(rsdp_fisica, 36, Cache::Normal)?;
    let basico_ext = rebanada(base_ext, 36);
    let largo = leer_u32(basico_ext, 20) as usize;
    if !(36..=1024).contains(&largo) {
        crate::aviso!("ACPI: el RSDP declara un largo de {} bytes; se ignora la parte extendida", largo);
        return Ok(Raices { xsdt: None, rsdt });
    }
    let completo = if largo > 36 {
        rebanada(mapear(rsdp_fisica, largo, Cache::Normal)?, largo)
    } else {
        basico_ext
    };
    if suma(completo) != 0 {
        crate::aviso!("ACPI: el RSDP tiene la suma de verificación extendida mala; se usa la RSDT");
        return Ok(Raices { xsdt: None, rsdt });
    }
    let xsdt = leer_u64(completo, 24);
    let xsdt = if xsdt != 0 { Some(xsdt) } else { None };
    Ok(Raices { xsdt, rsdt })
}

// --- Tablas --------------------------------------------------------------------

/// Mapea y valida una tabla. Una suma mala solo se avisa.
fn cargar_tabla(fisica: u64) -> Result<EntradaTabla, Error> {
    let cabecera = rebanada(mapear(fisica, LARGO_CABECERA, Cache::Normal)?, LARGO_CABECERA);
    let largo = leer_u32(cabecera, 4) as usize;
    if !(LARGO_CABECERA..=MAX_LARGO_TABLA).contains(&largo) {
        crate::aviso!("ACPI: la tabla en {:#x} declara un largo imposible ({} bytes); se ignora", fisica, largo);
        return Err(Error::FormatoInvalido);
    }
    let firma = [cabecera[0], cabecera[1], cabecera[2], cabecera[3]];
    if !firma.iter().all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') {
        crate::aviso!("ACPI: la tabla en {:#x} tiene una firma no válida; se ignora", fisica);
        return Err(Error::FormatoInvalido);
    }
    let datos = if largo == LARGO_CABECERA {
        cabecera
    } else {
        rebanada(mapear(fisica, largo, Cache::Normal)?, largo)
    };
    if suma(datos) != 0 {
        crate::aviso!(
            "ACPI: la tabla {} en {:#x} tiene la suma de verificación mala; se usa igual",
            firma_texto(&firma),
            fisica
        );
    }
    Ok(EntradaTabla { firma, fisica, datos })
}

/// Carga la tabla raíz (XSDT o RSDT) y devuelve las direcciones que lista.
fn cargar_raiz(fisica: u64, esperada: [u8; 4]) -> Result<EntradaTabla, Error> {
    let raiz = cargar_tabla(fisica)?;
    if raiz.firma != esperada {
        crate::aviso!(
            "ACPI: la tabla raíz en {:#x} tiene la firma {} en vez de {}",
            fisica,
            firma_texto(&raiz.firma),
            firma_texto(&esperada)
        );
        return Err(Error::FormatoInvalido);
    }
    Ok(raiz)
}

/// Mapea el FACS que indica la FADT.
fn cargar_facs(fisica: u64) -> Result<RegionFacs, Error> {
    let cabecera = mapear(fisica, 8, Cache::Normal)?;
    let inicio = rebanada(cabecera, 8);
    if &inicio[0..4] != b"FACS" {
        return Err(Error::FormatoInvalido);
    }
    let largo = leer_u32(inicio, 4) as usize;
    if !(MIN_LARGO_FACS..=MAX_LARGO_FACS).contains(&largo) {
        return Err(Error::FormatoInvalido);
    }
    // El FACS lo escribe el sistema (vector de reactivación y candado global),
    // por eso se mapea completo con caché normal escribible.
    let direccion_virtual = mapear(fisica, largo, Cache::Normal)?;
    Ok(RegionFacs {
        fisica,
        direccion_virtual,
        largo,
    })
}

/// Lee y valida todas las tablas a partir del RSDP.
///
/// Debe llamarse una sola vez, en la CPU de arranque, después de iniciar la
/// memoria (hace falta `mapear_mmio`). Falla si el RSDP no es válido o si
/// ninguna tabla raíz es utilizable; los problemas de tablas sueltas se avisan
/// y esas tablas se omiten.
pub fn iniciar(rsdp_fisica: u64) -> Result<(), Error> {
    if INDICE.intentar_obtener().is_some() {
        return Err(Error::YaExiste);
    }
    if rsdp_fisica == 0 {
        return Err(Error::NoEncontrado);
    }
    let raices = leer_rsdp(rsdp_fisica)?;

    // Primero la XSDT; si falta o no sirve, la RSDT.
    let mut raiz: Option<(EntradaTabla, usize)> = None;
    if let Some(x) = raices.xsdt {
        match cargar_raiz(x, *b"XSDT") {
            Ok(t) => raiz = Some((t, 8)),
            Err(e) => crate::aviso!("ACPI: la XSDT no sirve ({:?}); se intenta con la RSDT", e),
        }
    }
    if raiz.is_none() {
        if let Some(r) = raices.rsdt {
            match cargar_raiz(r, *b"RSDT") {
                Ok(t) => raiz = Some((t, 4)),
                Err(e) => crate::error!("ACPI: la RSDT no sirve ({:?})", e),
            }
        }
    }
    let (raiz, ancho_entrada) = raiz.ok_or(Error::FormatoInvalido)?;

    let mut indice = Indice {
        cantidad: 0,
        entradas: [EntradaTabla::VACIA; MAX_TABLAS + 1],
        facs: None,
    };

    let cuerpo = &raiz.datos[LARGO_CABECERA..];
    for entrada in cuerpo.chunks_exact(ancho_entrada) {
        let direccion = if ancho_entrada == 8 {
            leer_u64(entrada, 0)
        } else {
            leer_u32(entrada, 0) as u64
        };
        if direccion == 0 {
            continue;
        }
        if indice.cantidad == MAX_TABLAS {
            crate::aviso!("ACPI: hay más de {} tablas; se ignoran las demás", MAX_TABLAS);
            break;
        }
        match cargar_tabla(direccion) {
            Ok(tabla) => {
                indice.entradas[indice.cantidad] = tabla;
                indice.cantidad += 1;
            }
            Err(e) => crate::aviso!("ACPI: no se pudo cargar la tabla en {:#x} ({:?})", direccion, e),
        }
    }
    if indice.cantidad == 0 {
        return Err(Error::FormatoInvalido);
    }

    // FADT, y con ella DSDT y FACS.
    let fadt_bytes = indice.entradas[..indice.cantidad]
        .iter()
        .find(|e| e.firma == *b"FACP")
        .map(|e| e.datos);
    match fadt_bytes.and_then(Fadt::desde_tabla) {
        Some(f) => {
            if f.dsdt != 0 {
                match cargar_tabla(f.dsdt) {
                    Ok(t) if t.firma == *b"DSDT" => {
                        indice.entradas[indice.cantidad] = t;
                        indice.cantidad += 1;
                    }
                    Ok(_) => crate::aviso!("ACPI: la tabla en {:#x} que indica la FADT no es la DSDT", f.dsdt),
                    Err(e) => crate::aviso!("ACPI: no se pudo cargar la DSDT en {:#x} ({:?})", f.dsdt, e),
                }
            } else {
                crate::aviso!("ACPI: la FADT no indica DSDT");
            }
            if f.firmware_ctrl != 0 {
                match cargar_facs(f.firmware_ctrl) {
                    Ok(r) => indice.facs = Some(r),
                    Err(e) => crate::aviso!("ACPI: no se pudo cargar el FACS en {:#x} ({:?})", f.firmware_ctrl, e),
                }
            }
            fadt::registrar(f);
        }
        None => crate::aviso!("ACPI: no hay FADT utilizable"),
    }

    let _ = INDICE.iniciar(indice);
    Ok(())
}

// --- Consultas -----------------------------------------------------------------

/// La `indice`-ésima tabla con esa firma (completa, con su cabecera).
pub fn tabla(firma: [u8; 4], indice: usize) -> Option<&'static [u8]> {
    // No es de ACPI: las estructuras de SMBIOS, por el mismo camino.
    if &firma == b"_SM3" {
        return super::smbios::estructuras().filter(|_| indice == 0);
    }
    let tabla_indice = INDICE.intentar_obtener()?;
    tabla_indice.entradas[..tabla_indice.cantidad]
        .iter()
        .filter(|e| e.firma == firma)
        .nth(indice)
        .map(|e| e.datos)
}

/// Todas las tablas encontradas: (firma, dirección física, largo). Incluye la DSDT.
pub fn tablas() -> impl Iterator<Item = ([u8; 4], u64, usize)> {
    let entradas: &'static [EntradaTabla] = match INDICE.intentar_obtener() {
        Some(i) => &i.entradas[..i.cantidad],
        None => &[],
    };
    entradas.iter().map(|e| (e.firma, e.fisica, e.datos.len()))
}

/// La DSDT (con su cabecera), tomada de `X_DSDT` o de `DSDT` en la FADT.
pub fn dsdt() -> Option<&'static [u8]> {
    tabla(*b"DSDT", 0)
}

/// Dirección física de la DSDT, si se encontró.
pub fn dsdt_fisica() -> Option<u64> {
    tablas().find(|(firma, _, _)| *firma == *b"DSDT").map(|(_, fisica, _)| fisica)
}

/// Región mapeada del FACS, si existe y es válido.
pub(crate) fn region_facs() -> Option<RegionFacs> {
    INDICE.intentar_obtener()?.facs
}
