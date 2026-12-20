//! Servicios de ejecución de UEFI: mapa virtual de sus regiones en la zona
//! EFI de la mitad alta y `SetVirtualAddressMap`.
//!
//! # Dónde quedan
//! Cada región con `EFI_MEMORY_RUNTIME` va a `ZONA_EFI_INICIO + (física −
//! base)`, con `base` la menor dirección física de esas regiones bajada a
//! 1 GiB. Es un solo desplazamiento para todas: las regiones conservan entre
//! sí la distancia y la alineación que tenían en la memoria física, que es lo
//! que supone el firmware que reubica una imagen con un solo delta aunque su
//! código y sus datos estén en descriptores distintos.
//!
//! # Permisos (W^X)
//! - MMIO de ejecución: lectura y escritura, sin ejecución y sin caché.
//! - Páginas que describe la tabla de atributos de memoria del firmware
//!   (EFI_MEMORY_ATTRIBUTES_TABLE), si la publica: `EFI_MEMORY_RO` quita la
//!   escritura y `EFI_MEMORY_XP` la ejecución. Una entrada sin ninguno de los
//!   dos (pediría W+X) se trata por su tipo.
//! - Lo demás, por el tipo del descriptor: código de ejecución R+X; datos y
//!   cualquier otro tipo, RW sin ejecución.
//! - Caché normal si el descriptor admite `EFI_MEMORY_WB`; si no, sin caché.
//!
//! Sin la tabla de atributos, una imagen de ejecución entera (con sus datos)
//! viene como código y queda R+X: si el firmware escribe en sus datos durante
//! una llamada, la llamada termina en un fallo de página que el núcleo muestra.
//!
//! # Cuándo
//! Después de `ExitBootServices`, con las interrupciones apagadas y las tablas
//! del firmware todavía en CR3 (la identidad que exige `SetVirtualAddressMap`).
//! Primero se valida y se mapea; solo si todo eso salió bien se llama al
//! firmware, que convierte sus punteros internos a las direcciones nuevas.

use crate::fallo::{Causa, Fallo};
use crate::memoria::Mapa;
use crate::paginas::{Constructor, Permisos, GIB};
use crate::uefi::*;
use comun::arranque::disposicion::{ZONA_EFI_FIN, ZONA_EFI_INICIO};
use core::mem::size_of;

const PASO: &str = "Servicios de ejecución de UEFI";
/// Entradas por tabla de páginas.
const ENTRADAS: u64 = 512;
/// Tablas de holgura en la cota de `paginas_de_tablas`.
const HOLGURA_TABLAS: usize = 8;
/// Tope del tamaño de la tabla de atributos de memoria que se acepta.
const MAXIMO_TABLA_ATRIBUTOS: u64 = 1 << 20;
/// Tamaño mínimo de la cabecera de los servicios de ejecución para llegar a
/// `SetVirtualAddressMap`.
const MINIMO_SERVICIOS: u32 = 64;

/// ¿Tiene el descriptor EFI_MEMORY_RUNTIME y al menos una página?
fn es_de_ejecucion(d: &Descriptor) -> bool {
    d.atributos & ATRIBUTO_EJECUCION != 0 && d.paginas != 0
}

/// Fin (exclusivo) de un descriptor, o `None` si se pasa de 64 bits.
fn fin_de(d: &Descriptor) -> Option<u64> {
    d.paginas.checked_mul(PAGINA).and_then(|bytes| d.fisica.checked_add(bytes))
}

/// Cota de páginas de tablas (directorios y tablas de páginas) para mapear
/// en la zona EFI todas las regiones de ejecución de `mapa`. Las tablas de
/// tercer nivel de la zona ya existen (mitad alta completa).
pub fn paginas_de_tablas(mapa: &Mapa) -> usize {
    let mut tablas = HOLGURA_TABLAS as u64;
    for i in 0..mapa.cantidad() {
        let d = mapa.descriptor(i);
        if es_de_ejecucion(&d) {
            tablas += d.paginas.div_ceil(ENTRADAS) + 1;
            tablas += d.paginas.div_ceil(ENTRADAS * ENTRADAS) + 1;
        }
    }
    tablas as usize
}

/// Tabla de atributos de memoria del firmware, ya validada.
#[derive(Clone, Copy)]
struct TablaAtributos {
    /// Dirección física del primer descriptor.
    entradas: u64,
    cantidad: u64,
    tam_descriptor: u64,
}

impl TablaAtributos {
    fn entrada(&self, indice: u64) -> Descriptor {
        debug_assert!(indice < self.cantidad);
        // SEGURIDAD: `leer_tabla_atributos` comprobó que las `cantidad`
        // entradas de `tam_descriptor >= 40` bytes caben en la tabla, que sigue
        // en memoria del firmware mapeada en identidad; la lectura no exige
        // alineación.
        unsafe { ((self.entradas + indice * self.tam_descriptor) as *const Descriptor).read_unaligned() }
    }

    /// Entrada que contiene la página física `fisica`.
    fn buscar(&self, fisica: u64) -> Option<Descriptor> {
        (0..self.cantidad)
            .map(|i| self.entrada(i))
            .find(|e| fisica >= e.fisica && fisica - e.fisica < e.paginas * PAGINA)
    }
}

/// Lo que dejó listo `preparar`.
pub struct ServiciosListos {
    /// Dirección virtual nueva de la tabla del sistema.
    pub sistema_virtual: u64,
    /// Menor dirección física de la zona (múltiplo de 1 GiB).
    pub base_fisica: u64,
    pub regiones: usize,
    pub paginas: u64,
    pub con_tabla_atributos: bool,
}

impl ServiciosListos {
    /// Dirección virtual en la zona EFI de una dirección física de ejecución.
    pub fn virtual_de(&self, fisica: u64) -> u64 {
        ZONA_EFI_INICIO + (fisica - self.base_fisica)
    }
}

/// Lo que se averigua antes de mapear.
struct Plan {
    base_fisica: u64,
    sistema_fisica: u64,
    fijar_mapa_virtual: FijarMapaVirtual,
    atributos: Option<TablaAtributos>,
}

impl Plan {
    fn virtual_de(&self, fisica: u64) -> u64 {
        ZONA_EFI_INICIO + (fisica - self.base_fisica)
    }
}

/// Mapea las regiones de servicios de ejecución en la zona EFI de `tablas` y
/// llama a `SetVirtualAddressMap` con ellas. Si algo falla, no se llama al
/// firmware (o el firmware rechazó el mapa) y el núcleo sigue sin servicios de
/// ejecución; lo que se haya mapeado queda sin uso.
///
/// Deja en `mapa` solo los descriptores de ejecución: se llama cuando el mapa
/// ya se tradujo a regiones.
///
/// # Seguridad
/// Después de `ExitBootServices`, con las interrupciones apagadas y las tablas
/// de páginas del firmware cargadas (identidad); `sistema` es la tabla del
/// sistema que recibió `efi_main`, `atributos_fisica` la dirección de la tabla
/// de atributos de memoria leída de la tabla de configuración (0 si no hay) y
/// `mapa` el mapa del último `GetMemoryMap`.
pub unsafe fn preparar(
    sistema: *mut TablaSistema,
    atributos_fisica: u64,
    mapa: &mut Mapa,
    tablas: &mut Constructor,
) -> Result<ServiciosListos, Fallo> {
    // SEGURIDAD: lo garantiza quien llama.
    let plan = unsafe { planear(sistema, atributos_fisica, mapa)? };
    let (regiones, paginas) = mapear(&plan, mapa, tablas)?;

    let descriptores = mapa.quedarse_con_ejecucion(|fisica| plan.virtual_de(fisica));
    debug_assert!(descriptores == regiones);
    // SEGURIDAD: `fijar_mapa_virtual` cae en código de ejecución del firmware
    // (comprobado en `planear`); se llama una sola vez, en modo físico, con un
    // mapa propio de `tamano` bytes con descriptores del tamaño y la versión que
    // dio `GetMemoryMap`.
    let estado = unsafe {
        (plan.fijar_mapa_virtual)(mapa.info.tamano, mapa.info.tam_descriptor, mapa.info.version, mapa.puntero())
    };
    if estado != EXITO {
        return Err(Fallo::nuevo(PASO, Causa::UefiEn("SetVirtualAddressMap", estado)));
    }
    Ok(ServiciosListos {
        sistema_virtual: plan.virtual_de(plan.sistema_fisica),
        base_fisica: plan.base_fisica,
        regiones,
        paginas,
        con_tabla_atributos: plan.atributos.is_some(),
    })
}

/// Para restaurar una imagen de hibernación: llama a `SetVirtualAddressMap`
/// con el mismo mapa virtual que calcula `preparar` (sin armar tablas: las
/// del núcleo restaurado ya mapean la zona EFI). Devuelve la dirección
/// virtual de la tabla del sistema, que debe ser la que tenía el núcleo; o el
/// estado de UEFI del rechazo (`Err(Ok(estado))`) o el fallo de la
/// validación (`Err(Err(fallo))`), y en ese caso los servicios no valen.
///
/// # Seguridad
/// La de `preparar`.
pub unsafe fn fijar_mismo_mapa(sistema: *mut TablaSistema, mapa: &mut Mapa) -> Result<u64, Result<Estado, Fallo>> {
    // SEGURIDAD: lo garantiza quien llama.
    let plan = unsafe { planear(sistema, 0, mapa) }.map_err(Err)?;
    mapa.quedarse_con_ejecucion(|fisica| plan.virtual_de(fisica));
    // SEGURIDAD: como en `preparar`.
    let estado = unsafe {
        (plan.fijar_mapa_virtual)(mapa.info.tamano, mapa.info.tam_descriptor, mapa.info.version, mapa.puntero())
    };
    if estado != EXITO {
        return Err(Ok(estado));
    }
    Ok(plan.virtual_de(plan.sistema_fisica))
}

/// ¿Está `[inicio, inicio + largo)` dentro de un solo descriptor de ejecución
/// del tipo pedido (cualquiera si `tipo` es `None`)?
fn dentro_de_ejecucion(mapa: &Mapa, inicio: u64, largo: u64, tipo: Option<u32>) -> bool {
    let Some(fin) = inicio.checked_add(largo) else {
        return false;
    };
    (0..mapa.cantidad()).map(|i| mapa.descriptor(i)).any(|d| {
        es_de_ejecucion(&d)
            && tipo.is_none_or(|t| d.tipo == t)
            && fin_de(&d).is_some_and(|fin_d| inicio >= d.fisica && fin <= fin_d)
    })
}

/// # Seguridad
/// La de `preparar`.
unsafe fn planear(sistema: *mut TablaSistema, atributos_fisica: u64, mapa: &Mapa) -> Result<Plan, Fallo> {
    // Extensión de las regiones de ejecución.
    let mut menor = u64::MAX;
    let mut mayor = 0u64;
    for i in 0..mapa.cantidad() {
        let d = mapa.descriptor(i);
        if !es_de_ejecucion(&d) {
            continue;
        }
        let Some(fin) = fin_de(&d) else {
            return Err(Fallo::nuevo(
                PASO,
                Causa::MensajeNumero("una región de ejecución se pasa del espacio físico; empieza en", d.fisica),
            ));
        };
        if d.fisica % PAGINA != 0 {
            return Err(Fallo::nuevo(PASO, Causa::MensajeNumero("región de ejecución sin alinear a página", d.fisica)));
        }
        menor = menor.min(d.fisica);
        mayor = mayor.max(fin);
    }
    if menor == u64::MAX {
        return Err(Fallo::mensaje(PASO, "el firmware no declaró regiones de servicios de ejecución"));
    }
    let base_fisica = menor & !(GIB - 1);
    let extension = mayor - base_fisica;
    if extension > ZONA_EFI_FIN - ZONA_EFI_INICIO {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("las regiones de ejecución no caben en la zona EFI; bytes que abarcan", extension),
        ));
    }

    // Tabla del sistema y de servicios de ejecución: dentro de regiones de
    // ejecución, o no tendrían dirección virtual.
    if sistema.is_null() {
        return Err(Fallo::mensaje(PASO, "no hay tabla del sistema"));
    }
    // SEGURIDAD: la tabla del sistema es la que entregó el firmware; sigue en
    // memoria de ejecución, mapeada en identidad, y nadie la escribe ahora.
    let (firma, tamano_sistema, servicios) =
        unsafe { ((*sistema).cabecera.firma, (*sistema).cabecera.tamano, (*sistema).servicios_ejecucion) };
    if firma != FIRMA_TABLA_SISTEMA || (tamano_sistema as usize) < size_of::<TablaSistema>() {
        return Err(Fallo::mensaje(PASO, "la tabla del sistema perdió su firma o su tamaño"));
    }
    let sistema_fisica = sistema as u64;
    if !dentro_de_ejecucion(mapa, sistema_fisica, u64::from(tamano_sistema), None) {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("la tabla del sistema no está en memoria de servicios de ejecución", sistema_fisica),
        ));
    }
    if servicios.is_null() {
        return Err(Fallo::mensaje(PASO, "la tabla del sistema no tiene servicios de ejecución"));
    }
    let servicios_fisica = servicios as u64;
    // Se comprueba que la cabecera esté en memoria de ejecución antes de leerla.
    if !dentro_de_ejecucion(mapa, servicios_fisica, size_of::<CabeceraTabla>() as u64, None) {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("los servicios de ejecución no están en memoria de ejecución", servicios_fisica),
        ));
    }
    // SEGURIDAD: la cabecera está dentro de una región de ejecución (memoria
    // del firmware mapeada en identidad).
    let (firma, tamano_servicios) = unsafe { ((*servicios).cabecera.firma, (*servicios).cabecera.tamano) };
    if firma != FIRMA_SERVICIOS_EJECUCION || tamano_servicios < MINIMO_SERVICIOS {
        return Err(Fallo::mensaje(PASO, "la tabla de servicios de ejecución no tiene firma RUNTSERV o es corta"));
    }
    if !dentro_de_ejecucion(mapa, servicios_fisica, u64::from(tamano_servicios), None) {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("los servicios de ejecución se salen de su región", servicios_fisica),
        ));
    }
    // SEGURIDAD: la tabla entera está en una región de ejecución y mide al
    // menos hasta `fijar_mapa_virtual`.
    let direccion = unsafe { (*servicios).fijar_mapa_virtual };
    if !dentro_de_ejecucion(mapa, direccion as u64, 1, Some(MEM_EJECUCION_CODIGO)) {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("SetVirtualAddressMap no apunta a código de ejecución", direccion as u64),
        ));
    }
    // SEGURIDAD: `direccion` no es 0 (está dentro de una región de código de
    // ejecución) y es la entrada de `SetVirtualAddressMap` que publica el
    // firmware, con la firma de `FijarMapaVirtual`.
    let fijar_mapa_virtual = unsafe { core::mem::transmute::<usize, FijarMapaVirtual>(direccion) };

    let atributos = if atributos_fisica == 0 {
        None
    } else {
        // SEGURIDAD: lo garantiza quien llama.
        Some(unsafe { leer_tabla_atributos(atributos_fisica, mapa)? })
    };
    Ok(Plan { base_fisica, sistema_fisica, fijar_mapa_virtual, atributos })
}

/// Valida la tabla de atributos de memoria: versión, tamaño de descriptor,
/// tamaño total acotado y cada entrada alineada, no vacía y dentro de un
/// descriptor de ejecución del mapa. Una tabla mal formada es un fallo: sin
/// ella no se sabe qué páginas del firmware se escriben.
///
/// # Seguridad
/// `fisica` es la dirección que el firmware publicó en la tabla de
/// configuración, todavía mapeada en identidad.
unsafe fn leer_tabla_atributos(fisica: u64, mapa: &Mapa) -> Result<TablaAtributos, Fallo> {
    // SEGURIDAD: lo garantiza quien llama; la lectura no exige alineación.
    let cabecera = unsafe { (fisica as *const CabeceraAtributos).read_unaligned() };
    let cantidad = u64::from(cabecera.cantidad);
    let tam_descriptor = u64::from(cabecera.tam_descriptor);
    if cabecera.version == 0 {
        return Err(Fallo::mensaje(PASO, "la tabla de atributos de memoria tiene versión 0"));
    }
    if tam_descriptor < size_of::<Descriptor>() as u64 {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("la tabla de atributos de memoria trae descriptores cortos; bytes", tam_descriptor),
        ));
    }
    if cantidad * tam_descriptor > MAXIMO_TABLA_ATRIBUTOS {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("la tabla de atributos de memoria es demasiado grande; entradas", cantidad),
        ));
    }
    let tabla = TablaAtributos { entradas: fisica + size_of::<CabeceraAtributos>() as u64, cantidad, tam_descriptor };
    for i in 0..cantidad {
        let e = tabla.entrada(i);
        let valida = e.fisica % PAGINA == 0
            && e.paginas != 0
            && e.paginas.checked_mul(PAGINA).is_some()
            && dentro_de_ejecucion(mapa, e.fisica, e.paginas * PAGINA, None);
        if !valida {
            return Err(Fallo::nuevo(
                PASO,
                Causa::MensajeNumero(
                    "la tabla de atributos de memoria describe una región ajena; empieza en",
                    e.fisica,
                ),
            ));
        }
    }
    Ok(tabla)
}

/// Permisos por tipo de memoria de UEFI: código R+X, lo demás RW sin ejecución.
fn permisos_por_tipo(tipo: u32, sin_cache: bool) -> Permisos {
    let codigo = tipo == MEM_EJECUCION_CODIGO;
    Permisos { escribir: !codigo, ejecutar: codigo, combinar: false, sin_cache }
}

/// Permisos de la página física `fisica` del descriptor `d`.
fn permisos_de(plan: &Plan, d: &Descriptor, fisica: u64) -> Permisos {
    if matches!(d.tipo, MEM_MMIO | MEM_MMIO_PUERTOS) {
        return Permisos { escribir: true, ejecutar: false, combinar: false, sin_cache: true };
    }
    let sin_cache = d.atributos & ATRIBUTO_WB == 0;
    let Some(entrada) = plan.atributos.as_ref().and_then(|t| t.buscar(fisica)) else {
        return permisos_por_tipo(d.tipo, sin_cache);
    };
    let solo_lectura = entrada.atributos & ATRIBUTO_SOLO_LECTURA != 0;
    let sin_ejecucion = entrada.atributos & ATRIBUTO_SIN_EJECUCION != 0;
    if !solo_lectura && !sin_ejecucion {
        // Pediría escritura y ejecución a la vez: se trata por su tipo.
        return permisos_por_tipo(entrada.tipo, sin_cache);
    }
    Permisos { escribir: !solo_lectura, ejecutar: !sin_ejecucion, combinar: false, sin_cache }
}

/// Mapea cada página de cada descriptor de ejecución en la zona EFI.
/// Devuelve cuántos descriptores y páginas se mapearon.
fn mapear(plan: &Plan, mapa: &Mapa, tablas: &mut Constructor) -> Result<(usize, u64), Fallo> {
    let mut regiones = 0usize;
    let mut paginas = 0u64;
    for i in 0..mapa.cantidad() {
        let d = mapa.descriptor(i);
        if !es_de_ejecucion(&d) {
            continue;
        }
        for pagina in 0..d.paginas {
            let fisica = d.fisica + pagina * PAGINA;
            tablas
                .mapear_4_kib(plan.virtual_de(fisica), fisica, permisos_de(plan, &d, fisica))
                .map_err(|e| e.a_fallo(PASO))?;
        }
        regiones += 1;
        paginas += d.paginas;
    }
    Ok((regiones, paginas))
}
