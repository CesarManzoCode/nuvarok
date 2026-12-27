//! IOMMU: aislamiento del DMA y remapeo de interrupciones.
//!
//! Aquí está lo que no depende del fabricante: qué función ve la IOMMU con
//! qué identificador, la memoria que el firmware pide conservar, la cuenta de
//! fallos por aparato y las formas comunes (`Dominio`, `TablaInterrupciones`)
//! que usan las fijaciones, las entregas y las interrupciones. Cada fabricante
//! va en su módulo: `amd` (AMD-Vi, tabla IVRS) y `vtd` (Intel VT-d, tabla
//! DMAR). Una máquina tiene uno de los dos: lo dice la tabla ACPI presente, y
//! cada función de aquí lleva el pedido al que está encendido.
//!
//! En los dos, al arrancar todo aparato queda bloqueado salvo para la memoria
//! que el firmware declara; pasa a traducir por un dominio cuando se entrega y
//! su dueño lo pide, y vuelve a lo de arranque cuando se suelta.

pub mod amd;
pub mod vtd;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::aparatos_acpi::InfoAparatoAcpi;
use comun::llamadas::Error;

pub use self::amd::tablas::{ESCRIBIR, LEER};
use super::msi::Mensaje;
use super::pci::{Direccion, Funcion};
use crate::memoria::{DirFisica, PAGINA, fisica, fisica_a_virtual};

/// Memoria que el firmware necesita que un aparato siga alcanzando.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangoFirmware {
    pub inicio: u64,
    pub largo: u64,
    /// `LEER | ESCRIBIR`.
    pub permisos: u64,
}

// --- Dominios ----------------------------------------------------------------------------

/// Un dominio de traducción: el espacio de direcciones de bus de un aparato.
#[derive(Clone)]
pub enum Dominio {
    Amd(Arc<amd::Dominio>),
    Intel(Arc<vtd::Dominio>),
}

impl Dominio {
    /// Dominio vacío para la función `f`, que la IOMMU debe cubrir.
    pub fn para(f: &Funcion) -> Result<Dominio, Error> {
        if vtd::activa() { vtd::dominio_para(f).map(Dominio::Intel) } else { amd::Dominio::nuevo().map(Dominio::Amd) }
    }

    /// Número con el que la IOMMU lo nombra en sus fallos.
    pub fn numero(&self) -> u16 {
        match self {
            Dominio::Amd(d) => d.numero,
            Dominio::Intel(d) => d.numero,
        }
    }

    /// Bits de dirección de bus que puede traducir.
    pub fn bits_bus(&self) -> u32 {
        match self {
            Dominio::Amd(_) => amd::tablas::BITS_BUS,
            Dominio::Intel(d) => d.bits_bus,
        }
    }

    /// Mapea `paginas` seguidas desde `bus` con `permisos`. Si algo falla,
    /// deshace. `Hardware`: la unidad no confirmó y lo mapeado puede seguir
    /// alcanzable.
    pub fn mapear(&self, bus: u64, paginas: &[DirFisica], permisos: u64) -> Result<(), Error> {
        match self {
            Dominio::Amd(d) => d.mapear(bus, paginas, permisos),
            Dominio::Intel(d) => d.mapear(bus, paginas, permisos),
        }
    }

    /// Quita el mapeo e invalida. Con error, las páginas pueden seguir
    /// alcanzables: no se sueltan.
    pub fn desmapear(&self, bus: u64, largo: u64) -> Result<(), Error> {
        match self {
            Dominio::Amd(d) => d.desmapear(bus, largo),
            Dominio::Intel(d) => d.desmapear(bus, largo),
        }
    }
}

/// Mapea un rango del firmware uno a uno en `d`.
pub fn mapear_identidad(d: &Dominio, r: &RangoFirmware) -> Result<(), Error> {
    match d {
        Dominio::Amd(d) => amd::mapear_identidad(d, r),
        Dominio::Intel(d) => d.mapear_identidad(r),
    }
}

/// `true` si `[base, fin)` toca los registros de alguna unidad encendida.
pub fn toca_registros(base: u64, fin: u64) -> bool {
    amd::toca_registros(base, fin) || vtd::toca_registros(base, fin)
}

/// Pone a la función en `dominio`, o la vuelve a lo de arranque (`None`), e
/// invalida lo que la unidad tenía guardado de ella.
pub fn poner_dominio(f: &Funcion, dominio: Option<&Dominio>) -> Result<(), Error> {
    if vtd::activa() {
        return match dominio {
            Some(Dominio::Amd(_)) => Err(Error::ArgumentoInvalido),
            Some(Dominio::Intel(d)) => vtd::poner_dominio(f, Some(d)),
            None => vtd::poner_dominio(f, None),
        };
    }
    match dominio {
        Some(Dominio::Intel(_)) => Err(Error::ArgumentoInvalido),
        Some(Dominio::Amd(d)) => amd::poner_dominio(f, Some(&**d)),
        None => amd::poner_dominio(f, None),
    }
}

/// La IOMMU traduce a la función.
pub fn cubre(f: &Funcion) -> bool {
    if vtd::activa() { vtd::cubre(f) } else { amd::cubre(f) }
}

/// Memoria del firmware que la función debe seguir alcanzando cuando se entrega.
pub fn rangos_firmware(f: &Funcion) -> Vec<RangoFirmware> {
    if vtd::activa() { vtd::rangos_firmware(f) } else { amd::rangos_firmware(f) }
}

/// Índice de la unidad `indice` si está encendida (`InfoAparato::iommu` - 1).
pub fn unidad(indice: usize) -> Option<usize> {
    if vtd::activa() { vtd::unidad(indice).map(|u| u.indice) } else { amd::unidad(indice).map(|u| u.indice) }
}

// --- Interrupciones -----------------------------------------------------------------------

/// Entradas de remapeo de los mensajes de una función.
pub enum TablaInterrupciones {
    Amd(amd::TablaInterrupciones),
    Intel(vtd::TramoInterrupciones),
}

impl TablaInterrupciones {
    /// Al menos `entradas` entradas para la función `f`, todas cerradas.
    pub fn nueva(f: &Funcion, entradas: u16) -> Result<TablaInterrupciones, Error> {
        if vtd::activa() {
            vtd::TramoInterrupciones::nuevo(f, entradas).map(TablaInterrupciones::Intel)
        } else {
            amd::TablaInterrupciones::nueva(entradas).map(TablaInterrupciones::Amd)
        }
    }

    /// Dirige la entrada `indice` al `vector` del APIC `destino`. Vale después
    /// de `invalidar_interrupciones`.
    pub fn fijar(&self, indice: u16, vector: u8, destino: u32) -> Result<(), Error> {
        match self {
            TablaInterrupciones::Amd(t) => t.fijar(indice, vector, destino),
            TablaInterrupciones::Intel(t) => t.fijar(indice, vector, destino),
        }
    }

    /// Cierra la entrada `indice`.
    pub fn limpiar(&self, indice: u16) -> Result<(), Error> {
        match self {
            TablaInterrupciones::Amd(t) => t.limpiar(indice),
            TablaInterrupciones::Intel(t) => t.limpiar(indice),
        }
    }

    /// Mensaje que el aparato debe enviar para usar la entrada `indice`. Con
    /// varios mensajes MSI se pide el de la entrada 0: el aparato suma el
    /// número de mensaje al dato.
    pub fn mensaje(&self, indice: u16) -> Mensaje {
        match self {
            TablaInterrupciones::Amd(_) => Mensaje::remapeado(indice),
            TablaInterrupciones::Intel(t) => t.mensaje(indice),
        }
    }
}

/// Los mensajes de la función pasan por el remapeo.
pub fn remapea(f: &Funcion) -> bool {
    if vtd::activa() { vtd::remapea(f) } else { amd::remapea(f) }
}

/// Pone en uso la tabla de la función.
pub fn poner_interrupciones(f: &Funcion, tabla: &TablaInterrupciones) -> Result<(), Error> {
    match tabla {
        TablaInterrupciones::Amd(t) => amd::poner_interrupciones(f, Some(t)),
        TablaInterrupciones::Intel(t) => t.invalidar(),
    }
}

/// Saca la tabla de la función: sus mensajes se descartan. Si vuelve bien, la
/// tabla ya no se usa y se puede soltar.
pub fn quitar_interrupciones(f: &Funcion, tabla: &TablaInterrupciones) -> Result<(), Error> {
    match tabla {
        TablaInterrupciones::Amd(_) => amd::poner_interrupciones(f, None),
        TablaInterrupciones::Intel(t) => t.cerrar(),
    }
}

/// Invalida lo que la unidad guardó de la tabla de la función.
pub fn invalidar_interrupciones(f: &Funcion, tabla: &TablaInterrupciones) -> Result<(), Error> {
    match tabla {
        TablaInterrupciones::Amd(_) => amd::invalidar_interrupciones(f),
        TablaInterrupciones::Intel(t) => t.invalidar(),
    }
}

// --- Arranque, suspensión y apagado ---------------------------------------------------------

/// Lo que `preparar` deja listo para `iniciar`.
pub(super) enum Preparacion {
    Amd(amd::Preparacion),
    Intel(vtd::Preparacion),
}

/// Lee la tabla ACPI de la IOMMU, prepara las unidades y anota en cada función
/// su unidad y el identificador con que la IOMMU la ve. `None` si no hay IOMMU
/// utilizable.
pub(super) fn preparar(funciones: &mut [Funcion]) -> Option<Preparacion> {
    if crate::acpi::otras::ivrs().is_some() {
        return amd::preparar(funciones).map(Preparacion::Amd);
    }
    if let Some(tabla) = crate::acpi::otras::dmar() {
        return vtd::preparar(tabla, funciones).map(Preparacion::Intel);
    }
    crate::aviso!("iommu: no hay tabla IVRS ni DMAR; los aparatos hacen DMA sin traducción y sin aislamiento");
    None
}

/// Llena las tablas y enciende las unidades.
pub(super) fn iniciar(p: Preparacion) {
    match p {
        Preparacion::Amd(p) => amd::iniciar(p),
        Preparacion::Intel(p) => vtd::iniciar(p),
    }
}

/// Al despertar de S3 o volver de una imagen, antes de reponer los IOAPIC: en
/// Intel sus entradas nombran la tabla de remapeo y no sirven sin ella. En AMD
/// no hace nada (`None`): sus unidades vuelven con `reencender`.
pub fn reponer_antes_de_ioapics() -> Option<Result<usize, Error>> {
    vtd::activa().then(vtd::reencender)
}

/// Vuelve a encender las unidades de AMD que el firmware apagó. Devuelve
/// cuántas.
pub fn reencender() -> Result<usize, Error> {
    amd::reencender()
}

/// Deja las unidades de Intel como las espera el firmware antes de reiniciar o
/// apagar. Corre con las demás CPU detenidas: no toma candados ni escribe en
/// el registro. En AMD no hace nada.
pub fn apagar_para_salir() {
    vtd::apagar();
}

// --- Aparatos que aparecen y se van ----------------------------------------------------------

/// Anota en una función que apareció en marcha su unidad y su identificador, y
/// la deja como a las del arranque: bloqueada salvo para la memoria del
/// firmware. `ancestros` son sus puentes, del más cercano a la raíz. Se llama
/// antes de publicarla; `comparte_solicitante` lo pone quien lleva la lista,
/// con `mismo_solicitante`.
pub fn agregar_funcion(f: &mut Funcion, ancestros: &[&Funcion]) -> Result<(), Error> {
    if vtd::activa() { vtd::agregar_funcion(f, ancestros) } else { amd::agregar_funcion(f, ancestros) }
}

/// Deja bloqueado el identificador de una función que se fue, ya soltada por
/// su dueño, y olvida lo que la unidad guardó de ella. El aparato puede no
/// estar: no se toca su configuración.
pub fn quitar_funcion(f: &Funcion) -> Result<(), Error> {
    if vtd::activa() { vtd::quitar_funcion(f) } else { amd::quitar_funcion(f) }
}

/// Cómo ve la IOMMU a un aparato que solo existe en ACPI: una función sin
/// configuración, con su identificador y su unidad, que sirve para `cubre`,
/// `poner_dominio`, `rangos_firmware` y `Dominio::para`, y nada más. `None`: no
/// hay IOMMU o ninguna tabla lo nombra. Puede evaluar AML.
pub fn funcion_acpi(info: &InfoAparatoAcpi) -> Option<Box<Funcion>> {
    let direccion = if vtd::activa() { vtd::direccion_acpi(info.ruta()) } else { amd::direccion_acpi(info) }?;
    let mut f = Box::new(Funcion::nueva(direccion));
    if vtd::activa() {
        vtd::anotar_acpi(&mut f);
    } else {
        amd::agregar_funcion(&mut f, &[]).ok()?;
    }
    Some(f)
}

/// Hay una IOMMU encendida.
pub fn activa() -> bool {
    vtd::activa() || amd::activa()
}

// --- Identificadores ------------------------------------------------------------------------

/// Identificadores con los que la IOMMU puede ver los pedidos de la función.
fn ids(f: &Funcion) -> Vec<u16> {
    let propio = f.direccion.id_aparato();
    let mut v = Vec::with_capacity(2);
    v.push(propio);
    if f.id_solicitante != propio {
        v.push(f.id_solicitante);
    }
    v
}

/// La IOMMU no distingue a las dos funciones.
pub fn mismo_solicitante(f: &Funcion, g: &Funcion) -> bool {
    g.direccion.segmento == f.direccion.segmento
        && (g.id_solicitante == f.id_solicitante || g.direccion.id_aparato() == f.id_solicitante)
}

/// Anota qué funciones comparten identificador con otra.
fn anotar_compartidos(funciones: &mut [Funcion]) {
    for i in 0..funciones.len() {
        let comparte = funciones.iter().enumerate().any(|(j, g)| j != i && mismo_solicitante(&funciones[i], g));
        funciones[i].fijar_comparte(comparte);
    }
}

/// Puentes de los que cuelga la función `i`, del más cercano a la raíz.
fn ancestros(funciones: &[Funcion], i: usize) -> impl Iterator<Item = &Funcion> {
    core::iter::successors(funciones[i].padre, |&p| funciones[p].padre).map(|p| &funciones[p])
}

/// Identificador que impone la topología: detrás de un puente PCIe a PCI los
/// pedidos llegan con el bus secundario del puente y aparato 0; detrás de un
/// puente PCI convencional, con el del puente. Vale el más cercano a la raíz.
fn alias_por_topologia<'a>(ancestros: impl Iterator<Item = &'a Funcion>) -> Option<u16> {
    const PCIE_A_PCI: u8 = 0x7;
    let mut alias = None;
    for puente in ancestros {
        if puente.caps.pcie.is_some() && puente.caps.tipo_puerto == PCIE_A_PCI {
            if let Some((secundario, _)) = puente.buses_puente() {
                alias = Some(u16::from(secundario) << 8);
            }
        } else if puente.caps.pcie.is_none() {
            alias = Some(puente.direccion.id_aparato());
        }
    }
    alias
}

// --- Fallos ----------------------------------------------------------------------------------

/// Fallos registrados por aparato y por segundo.
const LIMITE_REGISTRO: u32 = 8;
/// Fallos por segundo con los que se apaga el bus maestro del aparato.
const LIMITE_CORTE: u32 = 256;

/// Cuenta de fallos de aparatos que el núcleo no conoce.
static FALLOS_DESCONOCIDOS: AtomicU64 = AtomicU64::new(0);

/// Suma un fallo a la cuenta del segundo en curso y devuelve la cuenta.
fn contar(cuenta: &AtomicU64) -> u32 {
    let segundo = (crate::reloj::monotonico().max(0) as u64 / 1_000_000_000) & 0xFFFF_FFFF;
    let mut actual = cuenta.load(Ordering::Relaxed);
    loop {
        let n = if actual >> 32 == segundo { (actual as u32).saturating_add(1) } else { 1 };
        match cuenta.compare_exchange_weak(actual, (segundo << 32) | u64::from(n), Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => return n,
            Err(v) => actual = v,
        }
    }
}

/// Cuenta un fallo de la función `d`. Un aparato que falla mucho no inunda el
/// registro: de cada uno se registran los primeros `LIMITE_REGISTRO` de cada
/// segundo (`None`: no se registra), y si llega a `LIMITE_CORTE` se le apaga el
/// bus maestro hasta que su dueño lo vuelva a habilitar. Devuelve el texto que
/// va al final del mensaje.
fn anotar_fallo(d: Direccion) -> Option<&'static str> {
    let funcion = super::funcion_por_id(d.segmento, d.id_aparato());
    if let Some(f) = funcion {
        f.fallos_dma_total.fetch_add(1, Ordering::Relaxed);
    }
    let n = contar(funcion.map_or(&FALLOS_DESCONOCIDOS, |f| &f.fallos_dma));
    if n == LIMITE_CORTE
        && let Some(f) = funcion
    {
        f.apagar_bus_maestro();
        crate::error!(
            "iommu: {} llegó a {} fallos en un segundo; se le apagó el bus maestro (su dueño puede volver a habilitarlo)",
            d,
            LIMITE_CORTE
        );
    }
    match n {
        ..LIMITE_REGISTRO => Some(""),
        LIMITE_REGISTRO => Some(" (se omiten los siguientes de este segundo)"),
        _ => None,
    }
}

// --- Memoria de las tablas ---------------------------------------------------------------------

/// Página (o bloque de 2^`orden` páginas) del núcleo, en cero.
fn pagina_en_cero(orden: u32) -> Result<DirFisica, Error> {
    let p = fisica::reservar(orden, fisica::Zona::Normal)?;
    // SEGURIDAD: el bloque se acaba de reservar para el núcleo (nadie más lo
    // usa) y la RAM está entera en el mapa directo.
    unsafe { core::ptr::write_bytes(fisica_a_virtual(p), 0, (PAGINA << orden) as usize) };
    Ok(p)
}

/// Lleva a memoria lo escrito en `[virtual_, virtual_ + largo)`, para unidades
/// que no leen con coherencia de caché.
fn vaciar_cache(virtual_: u64, largo: u64) {
    let mut linea = virtual_ & !63;
    while linea < virtual_ + largo {
        // SEGURIDAD: `clflush` sobre memoria del mapa directo que el que llama
        // acaba de escribir; solo la escribe de vuelta y la descarta.
        unsafe { core::arch::asm!("clflush [{0}]", in(reg) linea, options(nostack, preserves_flags)) };
        linea += 64;
    }
    // SEGURIDAD: barrera de memoria sin efectos sobre el estado del programa.
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
}

// --- Funciones que llegan después del arranque -----------------------------------------------

/// Direcciones físicas de los registros de las unidades (inicio, último
/// byte): ahí no va ningún BAR.
pub(super) fn registros_fisicos() -> Vec<(u64, u64)> {
    let mut v = amd::registros_fisicos();
    v.extend(vtd::registros_fisicos());
    v
}
