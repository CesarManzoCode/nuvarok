//! Memoria: física, tablas de páginas, PCID, TLB, montón, zona virtual del
//! núcleo y protección de la imagen (primera mitad); objetos de memoria,
//! espacios de usuario, fallos de página, paginadores y presión de memoria
//! (segunda mitad). Declaración: `docs/declaraciones/memoria.md`; principios
//! tomados de I-009.
//!
//! # Orden de iniciación (CPU de arranque)
//! 1. `fijar_mapa_directo(info)`: lo primero de todo; desde ahí funciona
//!    `fisica_a_virtual` (el registro y la consola la usan muy temprano).
//! 2. `iniciar(info)`: antes que cualquier pieza que reserve memoria. Al volver
//!    funcionan `fisica`, `paginas`, `monton` (y con él `alloc`), `zona_nucleo`,
//!    `tlb` y `pcid`, y la imagen del núcleo cumple W^X.
//! 3. `por_cpu_listo()`: en cuanto `cpu::percpu` esté iniciado en la CPU de
//!    arranque. Hasta entonces la memoria usa siempre las estructuras de la CPU 0.
//! 4. `iniciar_cpu()`: en cada CPU secundaria, al arrancar, ya con la tabla
//!    maestra cargada en CR3 (`paginas::raiz_nucleo()`).
//! 5. `retener_rango(...)` por cada dato del arranque que siga en uso (ELF del
//!    núcleo, programas del paquete) y después `liberar_datos_arranque()`. Tras
//!    eso no se vuelve a leer `InfoArranque`.
//! 6. `presion::iniciar()`: cuando `tareas` ya puede crear hilos del núcleo
//!    (arranca el hilo de recuperación de páginas).

pub mod arbol;
pub mod espacio;
pub mod fallo;
pub mod fisica;
pub mod monton;
pub mod nodos;
pub mod objeto;
pub mod paginador;
pub mod paginas;
pub mod pcid;
pub mod presion;
pub mod proteccion;
pub mod respaldo;
pub mod tlb;
pub mod zona_nucleo;

pub use espacio::Espacio;
pub use objeto::{Fijacion, ObjetoMemoria};
pub use paginador::Paginador;
pub use respaldo::Respaldo;

use core::cell::UnsafeCell;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::arranque::{disposicion, FIRMA_INFO, InfoArranque, MAX_REGIONES, RegionMemoria, TipoRegion, VERSION_INFO};
use comun::llamadas::Error;

/// Tamaño de página base (4 KiB).
pub const PAGINA: u64 = comun::arranque::PAGINA;
/// `PAGINA` como `usize`, para aritmética de punteros.
pub const PAGINA_USIZE: usize = PAGINA as usize;
/// Bits del desplazamiento dentro de una página.
pub const BITS_PAGINA: u32 = 12;
/// Límite de la zona `Dma32`: lo que está por debajo lo puede direccionar un
/// aparato de 32 bits.
pub const LIMITE_DMA32: u64 = 1 << 32;
/// Memoria baja: nunca se entrega (trampolín de las CPU secundarias, BIOS).
pub const MEMORIA_BAJA: u64 = 1 << 20;
/// Mayor dirección física que admite x86_64 (52 bits).
pub const LIMITE_FISICO: u64 = 1 << 52;

// ---------------------------------------------------------------------------
// Tipos de dirección
// ---------------------------------------------------------------------------

/// Dirección física.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DirFisica(pub u64);

/// Dirección virtual.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DirVirtual(pub u64);

/// Número de marco físico (dirección física / 4096).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NumeroMarco(pub u64);

/// Redondea `valor` hacia abajo a un múltiplo de `alineacion` (potencia de 2).
#[inline]
pub const fn alinear_abajo(valor: u64, alineacion: u64) -> u64 {
    debug_assert!(alineacion.is_power_of_two());
    valor & !(alineacion - 1)
}

/// Redondea `valor` hacia arriba a un múltiplo de `alineacion` (potencia de
/// 2); `None` si se pasa de `u64`.
#[inline]
pub const fn alinear_arriba(valor: u64, alineacion: u64) -> Option<u64> {
    debug_assert!(alineacion.is_power_of_two());
    match valor.checked_add(alineacion - 1) {
        Some(v) => Some(v & !(alineacion - 1)),
        None => None,
    }
}

impl DirFisica {
    /// Indica si la dirección es múltiplo de `alineacion` (potencia de 2).
    #[inline]
    pub const fn esta_alineada(self, alineacion: u64) -> bool {
        self.0 & (alineacion - 1) == 0
    }
    #[inline]
    pub const fn alinear_abajo(self, alineacion: u64) -> DirFisica {
        DirFisica(alinear_abajo(self.0, alineacion))
    }
    #[inline]
    pub const fn alinear_arriba(self, alineacion: u64) -> Option<DirFisica> {
        match alinear_arriba(self.0, alineacion) {
            Some(v) => Some(DirFisica(v)),
            None => None,
        }
    }
    /// Marco que contiene esta dirección.
    #[inline]
    pub const fn marco(self) -> NumeroMarco {
        NumeroMarco(self.0 >> BITS_PAGINA)
    }
    /// Desplazamiento dentro de su página.
    #[inline]
    pub const fn desplazamiento_en_pagina(self) -> u64 {
        self.0 & (PAGINA - 1)
    }
    /// Dirección `bytes` más adelante; `None` si se pasa de `u64`.
    #[inline]
    pub const fn sumar(self, bytes: u64) -> Option<DirFisica> {
        match self.0.checked_add(bytes) {
            Some(v) => Some(DirFisica(v)),
            None => None,
        }
    }
    /// Indica si cabe en las direcciones físicas de x86_64.
    #[inline]
    pub const fn es_valida(self) -> bool {
        self.0 < LIMITE_FISICO
    }
}

impl DirVirtual {
    #[inline]
    pub const fn esta_alineada(self, alineacion: u64) -> bool {
        self.0 & (alineacion - 1) == 0
    }
    #[inline]
    pub const fn alinear_abajo(self, alineacion: u64) -> DirVirtual {
        DirVirtual(alinear_abajo(self.0, alineacion))
    }
    #[inline]
    pub const fn alinear_arriba(self, alineacion: u64) -> Option<DirVirtual> {
        match alinear_arriba(self.0, alineacion) {
            Some(v) => Some(DirVirtual(v)),
            None => None,
        }
    }
    #[inline]
    pub const fn desplazamiento_en_pagina(self) -> u64 {
        self.0 & (PAGINA - 1)
    }
    #[inline]
    pub const fn sumar(self, bytes: u64) -> Option<DirVirtual> {
        match self.0.checked_add(bytes) {
            Some(v) => Some(DirVirtual(v)),
            None => None,
        }
    }
    /// Indica si la dirección es canónica (bits 63..48 copia del bit 47).
    #[inline]
    pub const fn es_canonica(self) -> bool {
        let alto = self.0 >> 47;
        alto == 0 || alto == 0x1_ffff
    }
    /// Indica si está en la mitad alta (la del núcleo).
    #[inline]
    pub const fn es_del_nucleo(self) -> bool {
        self.0 >= disposicion::MITAD_ALTA
    }
    /// Índice de la entrada en la tabla del nivel `nivel` (3 = PML4, 2 = PDPT,
    /// 1 = PD, 0 = PT).
    #[inline]
    pub const fn indice(self, nivel: u32) -> usize {
        ((self.0 >> (BITS_PAGINA + 9 * nivel)) & 0x1ff) as usize
    }
    #[inline]
    pub fn desde_puntero<T>(puntero: *const T) -> DirVirtual {
        DirVirtual(puntero as u64)
    }
    #[inline]
    pub fn como_puntero<T>(self) -> *mut T {
        self.0 as *mut T
    }
}

impl NumeroMarco {
    #[inline]
    pub const fn direccion(self) -> DirFisica {
        DirFisica(self.0 << BITS_PAGINA)
    }
}

impl From<NumeroMarco> for DirFisica {
    fn from(marco: NumeroMarco) -> DirFisica {
        marco.direccion()
    }
}

impl From<DirFisica> for NumeroMarco {
    fn from(dir: DirFisica) -> NumeroMarco {
        dir.marco()
    }
}

impl fmt::Debug for DirFisica {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fís {:#x}", self.0)
    }
}

impl fmt::Debug for DirVirtual {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "virt {:#x}", self.0)
    }
}

impl fmt::Debug for NumeroMarco {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "marco {:#x}", self.0)
    }
}

// ---------------------------------------------------------------------------
// Mapa directo
// ---------------------------------------------------------------------------

/// Base virtual del mapa directo (aleatoria, la eligió el cargador).
static BASE_MAPA_DIRECTO: AtomicU64 = AtomicU64::new(0);

/// Fija la base del mapa directo con la que dejó el cargador. Es lo primero
/// que se llama en el núcleo; `iniciar` la vuelve a fijar con el mismo valor.
pub fn fijar_mapa_directo(info: &InfoArranque) {
    let base = info.mapa_directo;
    assert!(
        base >= disposicion::MAPA_DIRECTO_MIN
            && base % (1 << 30) == 0
            && (base - disposicion::MAPA_DIRECTO_MIN) / (1 << 30) < disposicion::MAPA_DIRECTO_POSICIONES,
        "memoria: el cargador entregó una base de mapa directo inválida ({base:#x})"
    );
    BASE_MAPA_DIRECTO.store(base, Ordering::Release);
}

/// Base virtual del mapa directo.
#[inline]
pub fn base_mapa_directo() -> u64 {
    BASE_MAPA_DIRECTO.load(Ordering::Relaxed)
}

/// Dirección virtual de `dir` en el mapa directo. Solo es válida para leer o
/// escribir si `esta_en_mapa_directo(dir, largo)`.
#[inline]
pub fn fisica_a_virtual(dir: DirFisica) -> *mut u8 {
    debug_assert!(dir.0 < disposicion::MAPA_DIRECTO_MAX, "memoria: {dir:?} fuera del mapa directo");
    (base_mapa_directo() + dir.0) as *mut u8
}

/// Dirección física de un puntero que está dentro del mapa directo.
#[inline]
pub fn virtual_a_fisica_directa(puntero: *const u8) -> DirFisica {
    let base = base_mapa_directo();
    let v = puntero as u64;
    assert!(
        v >= base && v - base < disposicion::MAPA_DIRECTO_MAX,
        "memoria: {v:#x} no está en el mapa directo (base {base:#x})"
    );
    DirFisica(v - base)
}

/// Indica si una dirección virtual cae en la ventana del mapa directo.
#[inline]
pub fn es_del_mapa_directo(dir: DirVirtual) -> bool {
    let base = base_mapa_directo();
    base != 0 && dir.0 >= base && dir.0 - base < disposicion::MAPA_DIRECTO_MAX
}

// ---------------------------------------------------------------------------
// Mapa físico normalizado
// ---------------------------------------------------------------------------

/// Celda escrita una sola vez durante la iniciación y leída sin candado después.
pub(crate) struct EscrituraUnica<T> {
    valor: UnsafeCell<T>,
    publicado: AtomicBool,
}

// SEGURIDAD: el valor solo se escribe antes de `publicar`, desde la CPU de
// arranque y sin lectores (lo exige `escribir`); después de publicar solo hay
// referencias compartidas. Con `T: Send + Sync` compartirlas entre CPU es válido.
unsafe impl<T: Send + Sync> Sync for EscrituraUnica<T> {}

impl<T> EscrituraUnica<T> {
    pub(crate) const fn new(valor: T) -> EscrituraUnica<T> {
        EscrituraUnica { valor: UnsafeCell::new(valor), publicado: AtomicBool::new(false) }
    }

    /// Acceso de escritura durante la iniciación.
    ///
    /// # Seguridad
    /// Solo en la CPU de arranque, antes de `publicar`, y sin ninguna otra
    /// referencia viva al valor.
    #[allow(clippy::mut_from_ref)]
    pub(crate) unsafe fn escribir(&self) -> &mut T {
        assert!(!self.publicado.load(Ordering::Acquire), "memoria: escritura de un valor ya publicado");
        // SEGURIDAD: lo garantiza quien llama (ver `# Seguridad`).
        unsafe { &mut *self.valor.get() }
    }

    /// Lectura durante la iniciación, antes de publicar.
    ///
    /// # Seguridad
    /// Solo en la CPU de arranque, antes de `publicar`, sin ninguna referencia
    /// mutable viva al valor mientras dure la devuelta.
    pub(crate) unsafe fn leer_antes_de_publicar(&self) -> &T {
        // SEGURIDAD: lo garantiza quien llama (ver `# Seguridad`).
        unsafe { &*self.valor.get() }
    }

    pub(crate) fn publicar(&self) {
        self.publicado.store(true, Ordering::Release);
    }

    pub(crate) fn leer(&self) -> Option<&T> {
        if self.publicado.load(Ordering::Acquire) {
            // SEGURIDAD: publicado: ya nadie escribe y el valor vive en un estático.
            Some(unsafe { &*self.valor.get() })
        } else {
            None
        }
    }
}

/// Copia propia, ordenada y sin traslapes del mapa de memoria del cargador.
pub struct MapaFisico {
    regiones: [RegionMemoria; MAX_REGIONES],
    cantidad: usize,
}

impl MapaFisico {
    const fn vacio() -> MapaFisico {
        MapaFisico { regiones: [RegionMemoria::VACIA; MAX_REGIONES], cantidad: 0 }
    }

    /// Regiones ordenadas por dirección, sin traslapes.
    pub fn regiones(&self) -> &[RegionMemoria] {
        &self.regiones[..self.cantidad]
    }

    /// Tipo de la región que contiene `dir`, si hay una.
    pub fn tipo_de(&self, dir: DirFisica) -> Option<TipoRegion> {
        let regiones = self.regiones();
        let i = regiones.partition_point(|r| r.inicio <= dir.0);
        if i == 0 {
            return None;
        }
        let r = &regiones[i - 1];
        (dir.0 < r.fin()).then_some(r.tipo)
    }
}

static MAPA: EscrituraUnica<MapaFisico> = EscrituraUnica::new(MapaFisico::vacio());

/// El mapa físico normalizado; `None` antes de `iniciar`.
pub fn mapa() -> Option<&'static MapaFisico> {
    MAPA.leer()
}

/// Tipos que el cargador incluyó en el mapa directo (todo lo que es RAM).
pub const fn tipo_en_mapa_directo(tipo: TipoRegion) -> bool {
    !matches!(tipo, TipoRegion::Mmio | TipoRegion::Pantalla | TipoRegion::Reservada)
}

/// Tipos que pueden llegar a ser memoria libre.
const fn tipo_liberable(tipo: TipoRegion) -> bool {
    matches!(
        tipo,
        TipoRegion::Libre | TipoRegion::Recuperable | TipoRegion::DatosArranque | TipoRegion::AcpiRecuperable
    )
}

/// Cuál de dos regiones traslapadas se queda con el traslape: la de mayor valor.
const fn restrictividad(tipo: TipoRegion) -> u8 {
    match tipo {
        TipoRegion::Libre => 0,
        TipoRegion::Recuperable => 1,
        TipoRegion::AcpiRecuperable => 2,
        TipoRegion::DatosArranque => 3,
        _ => 4,
    }
}

/// Indica si todo `[dir, dir + largo)` está en el mapa directo (largo 0 se
/// trata como 1 byte).
pub fn esta_en_mapa_directo(dir: DirFisica, largo: u64) -> bool {
    let Some(mapa) = mapa() else {
        return false;
    };
    let Some(fin) = dir.0.checked_add(largo.max(1)) else {
        return false;
    };
    let mut cursor = dir.0;
    for r in mapa.regiones() {
        if r.fin() <= cursor {
            continue;
        }
        if r.inicio > cursor || !tipo_en_mapa_directo(r.tipo) {
            return false;
        }
        cursor = r.fin();
        if cursor >= fin {
            return true;
        }
    }
    false
}

/// Indica si alguna parte de `[dir, dir + largo)` está en el mapa directo.
pub fn toca_mapa_directo(dir: DirFisica, largo: u64) -> bool {
    let Some(mapa) = mapa() else {
        return false;
    };
    let fin = dir.0.saturating_add(largo.max(1));
    mapa.regiones()
        .iter()
        .any(|r| tipo_en_mapa_directo(r.tipo) && r.inicio < fin && dir.0 < r.fin())
}

/// Copia, alinea, ordena, resuelve traslapes y fusiona el mapa del cargador.
fn normalizar(mapa: &mut MapaFisico, info: &InfoArranque) {
    let entregadas = info.cantidad_regiones as usize;
    if entregadas > MAX_REGIONES {
        crate::aviso!("memoria: el cargador declaró {entregadas} regiones; se leen solo {MAX_REGIONES}");
    }
    let mut n = 0;
    for r in &info.regiones[..entregadas.min(MAX_REGIONES)] {
        if r.paginas == 0 {
            continue;
        }
        let Some(fin) = r.paginas.checked_mul(PAGINA).and_then(|b| r.inicio.checked_add(b)) else {
            crate::aviso!("memoria: región {:#x} de {} páginas se pasa del espacio físico; se ignora", r.inicio, r.paginas);
            continue;
        };
        // Lo que se puede liberar se recorta hacia dentro; lo reservado se
        // amplía hacia fuera (así nunca se entrega de más).
        let (a, b) = if tipo_liberable(r.tipo) {
            (alinear_arriba(r.inicio, PAGINA), Some(alinear_abajo(fin, PAGINA)))
        } else {
            (Some(alinear_abajo(r.inicio, PAGINA)), alinear_arriba(fin, PAGINA))
        };
        let (Some(a), Some(b)) = (a, b) else {
            continue;
        };
        if b <= a {
            continue;
        }
        let mut copia = *r;
        copia.inicio = a;
        copia.paginas = (b - a) / PAGINA;
        mapa.regiones[n] = copia;
        n += 1;
    }

    // Orden por dirección de inicio (inserción: son pocas y casi ordenadas).
    for i in 1..n {
        let mut j = i;
        while j > 0 && mapa.regiones[j - 1].inicio > mapa.regiones[j].inicio {
            mapa.regiones.swap(j - 1, j);
            j -= 1;
        }
    }

    // Traslapes y fusión, escribiendo en el mismo arreglo (salida <= i).
    let mut salida = 0usize;
    for i in 0..n {
        let mut actual = mapa.regiones[i];
        while salida > 0 {
            let mut previa = mapa.regiones[salida - 1];
            if actual.inicio >= previa.fin() {
                break;
            }
            crate::aviso!(
                "memoria: regiones traslapadas {:#x}..{:#x} ({:?}) y {:#x}..{:#x} ({:?}); gana la más restrictiva",
                previa.inicio,
                previa.fin(),
                previa.tipo,
                actual.inicio,
                actual.fin(),
                actual.tipo
            );
            if restrictividad(actual.tipo) >= restrictividad(previa.tipo) {
                previa.paginas = (actual.inicio - previa.inicio) / PAGINA;
                if previa.paginas == 0 {
                    salida -= 1;
                    continue;
                }
                mapa.regiones[salida - 1] = previa;
            } else if actual.fin() <= previa.fin() {
                actual.paginas = 0;
            } else {
                let fin = actual.fin();
                actual.inicio = previa.fin();
                actual.paginas = (fin - actual.inicio) / PAGINA;
            }
            break;
        }
        if actual.paginas == 0 {
            continue;
        }
        if salida > 0 {
            let previa = &mut mapa.regiones[salida - 1];
            if previa.fin() == actual.inicio
                && previa.tipo == actual.tipo
                && previa.atributos_efi == actual.atributos_efi
                && previa.tipo != TipoRegion::ServiciosEjecucion
            {
                previa.paginas += actual.paginas;
                continue;
            }
        }
        mapa.regiones[salida] = actual;
        salida += 1;
    }
    mapa.cantidad = salida;
}

// ---------------------------------------------------------------------------
// Por CPU
// ---------------------------------------------------------------------------

static POR_CPU_LISTO: AtomicBool = AtomicBool::new(false);

/// Avisa que `cpu::percpu` ya funciona: desde ahora cada CPU usa sus propias
/// listas de marcos, cargadores del montón y ranuras de PCID.
pub fn por_cpu_listo() {
    POR_CPU_LISTO.store(true, Ordering::Release);
}

/// Índice de la CPU actual para las estructuras por CPU de la memoria.
#[inline]
pub(crate) fn cpu_actual() -> usize {
    if POR_CPU_LISTO.load(Ordering::Acquire) {
        crate::cpu::percpu::indice()
    } else {
        0
    }
}

/// Cantidad de CPU en marcha (1 antes de `por_cpu_listo`).
#[inline]
pub(crate) fn cpus_en_marcha() -> usize {
    if POR_CPU_LISTO.load(Ordering::Acquire) {
        crate::cpu::percpu::cantidad()
    } else {
        1
    }
}

// ---------------------------------------------------------------------------
// Iniciación
// ---------------------------------------------------------------------------

fn asegurar_nxe() {
    use crate::cpu::registros::{efer, escribir_msr, leer_msr, msr};
    let valor = leer_msr(msr::EFER);
    if valor & efer::NXE == 0 {
        crate::aviso!("memoria: EFER.NXE estaba apagado; se enciende");
        // SEGURIDAD: EFER existe en todo procesador de 64 bits; activar NXE
        // solo vuelve válido el bit 63 de las entradas, que las tablas ya usan.
        unsafe { escribir_msr(msr::EFER, valor | efer::NXE) };
    }
}

/// Consulta una característica de la CPU; `false` si aún no se detectaron.
pub(crate) fn cpu_tiene(consulta: impl FnOnce(&crate::cpu::caracteristicas::Caracteristicas) -> bool) -> bool {
    crate::cpu::caracteristicas::intentar_caracteristicas().is_some_and(consulta)
}

/// Inicia toda la memoria del núcleo en la CPU de arranque.
///
/// Normaliza el mapa del cargador, arma los metadatos por marco y el
/// asignador físico, copia las tablas del cargador a una tabla maestra propia
/// (con las 256 entradas de la mitad alta presentes), prepara PCID, la zona del
/// núcleo y el montón, y fuerza W^X.
/// Un error aquí es fatal para el arranque; se devuelve para que el
/// integrador lo muestre completo.
pub fn iniciar(info: &InfoArranque) -> Result<(), Error> {
    assert!(
        info.firma == FIRMA_INFO && info.version == VERSION_INFO,
        "memoria: InfoArranque con firma {:#x} y versión {} (se espera {:#x} y {})",
        info.firma,
        info.version,
        FIRMA_INFO,
        VERSION_INFO
    );
    fijar_mapa_directo(info);
    asegurar_nxe();

    {
        // SEGURIDAD: iniciación en la CPU de arranque, antes de publicar el
        // mapa; nadie más lo lee todavía.
        let mapa = unsafe { MAPA.escribir() };
        normalizar(mapa, info);
    }
    MAPA.publicar();
    let mapa = MAPA.leer().expect("memoria: el mapa recién publicado no se puede leer");

    fisica::iniciar(mapa, info).inspect_err(|e| crate::error!("memoria: no se pudo iniciar la memoria física: {}", e.nombre()))?;
    paginas::iniciar(DirFisica(info.tablas_paginas))
        .inspect_err(|e| crate::error!("memoria: no se pudo armar la tabla maestra: {}", e.nombre()))?;
    pcid::iniciar_cpu();
    zona_nucleo::iniciar().inspect_err(|e| crate::error!("memoria: no se pudo iniciar la zona del núcleo: {}", e.nombre()))?;
    let informe = proteccion::aplicar().inspect_err(|e| crate::error!("memoria: no se pudo aplicar W^X: {}", e.nombre()))?;

    let e = estadisticas();
    crate::info!(
        "memoria: {} MiB administrados, {} MiB libres, {} MiB por recuperar del arranque; {} regiones; PCID {}; W^X: {} correcciones",
        e.total >> 20,
        e.libre >> 20,
        e.recuperable >> 20,
        mapa.regiones().len(),
        if pcid::activo() { "sí" } else { "no" },
        informe.total_correcciones()
    );
    Ok(())
}

/// Prepara la memoria en una CPU secundaria (PCID y estado de TLB de esa CPU).
/// Se llama con la tabla maestra ya cargada en CR3.
pub fn iniciar_cpu() {
    asegurar_nxe();
    nodos::registrar_esta_cpu();
    pcid::iniciar_cpu();
}

/// Marca `[inicio, inicio + largo)` (dentro de regiones `DatosArranque` o
/// `Recuperable`) como todavía en uso, para que `liberar_datos_arranque` no lo
/// entregue. Se libera después con `liberar_rango_retenido`.
pub fn retener_rango(inicio: DirFisica, largo: u64) -> Result<(), Error> {
    fisica::retener_rango(inicio, largo)
}

/// La página física `pagina` tiene memoria dañada: si es de un objeto de memoria
/// no se vuelve a entregar cuando se suelte. Las demás se registran y siguen en
/// uso (ver «Lo que falta» de la declaración de los errores).
pub fn apartar_danada(pagina: u64) {
    match fisica::apartar(DirFisica(pagina & !(PAGINA - 1))) {
        Ok(true) => crate::aviso!("memoria: la página {:#x} está dañada y no se vuelve a entregar", pagina),
        Ok(false) => {}
        Err(estado) => crate::error!("memoria: la página {:#x} está dañada y no se puede apartar ({})", pagina, estado),
    }
}

/// Devuelve al asignador un rango antes retenido con `retener_rango`.
pub fn liberar_rango_retenido(inicio: DirFisica, largo: u64) -> Result<(), Error> {
    fisica::liberar_rango_retenido(inicio, largo)
}

/// Pasa a libres las regiones `Recuperable` y `DatosArranque`, salvo lo
/// retenido, y quita de la tabla maestra la mitad baja que heredó del
/// cargador (con su vaciado de TLB en todas las CPU). Desde aquí `InfoArranque`
/// y todo lo que apuntaba (fuera de lo retenido) dejan de ser legibles, y la
/// mitad baja de la maestra queda vacía. Devuelve los bytes liberados.
pub fn liberar_datos_arranque() -> u64 {
    let mut lote = tlb::LoteTlb::nuevo();
    paginas::limpiar_mitad_baja_maestra(&mut lote);
    lote.ejecutar_nucleo();
    let bytes = fisica::liberar_regiones(&[TipoRegion::Recuperable, TipoRegion::DatosArranque]);
    crate::info!("memoria: se liberaron {} KiB de datos del arranque", bytes >> 10);
    bytes
}

/// Pasa a libres las regiones `AcpiRecuperable` cuando `acpi` ya copió lo
/// que necesitaba de ellas. Devuelve los bytes liberados.
pub fn liberar_acpi_recuperable() -> u64 {
    let bytes = fisica::liberar_regiones(&[TipoRegion::AcpiRecuperable]);
    crate::info!("memoria: se liberaron {} KiB de tablas ACPI recuperables", bytes >> 10);
    bytes
}

// ---------------------------------------------------------------------------
// Estadísticas
// ---------------------------------------------------------------------------

/// Resumen de la memoria para mediciones. Todo en bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticasMemoria {
    /// RAM administrada (con metadatos por marco).
    pub total: u64,
    /// Libre para cualquier uso (zonas y listas por CPU; sin la reserva de emergencia).
    pub libre: u64,
    /// Usada por el núcleo: imagen, metadatos, reservas del núcleo, losas del
    /// montón, pilas y datos del arranque retenidos.
    pub nucleo: u64,
    /// Tablas de páginas.
    pub tablas_paginas: u64,
    /// Bytes entregados por el montón (objetos vivos, no páginas).
    pub monton_en_uso: u64,
    /// Datos del arranque y tablas ACPI que todavía se pueden liberar.
    pub recuperable: u64,
}

/// Estadísticas actuales de la memoria.
pub fn estadisticas() -> EstadisticasMemoria {
    EstadisticasMemoria { monton_en_uso: monton::estadisticas().bytes_en_uso, ..estadisticas_sin_esperar() }
}

/// Como `estadisticas`, pero sin tomar ningún candado: lee solo contadores
/// atómicos de la memoria física, y `monton_en_uso` queda en 0 porque
/// sumarlo toma los candados del montón de cada CPU, que otra CPU puede tener
/// tomados. Lo usan las estadísticas del núcleo.
pub fn estadisticas_sin_esperar() -> EstadisticasMemoria {
    use fisica::EstadoMarco as E;
    let f = fisica::estadisticas();
    let en = |e: E| f.por_estado[e as usize];
    EstadisticasMemoria {
        total: f.paginas_totales * PAGINA,
        libre: f.paginas_libres * PAGINA,
        nucleo: (en(E::Nucleo) + en(E::Monton) + en(E::Retenida)) * PAGINA,
        tablas_paginas: en(E::TablasPaginas) * PAGINA,
        monton_en_uso: 0,
        recuperable: en(E::Arranque) * PAGINA,
    }
}
