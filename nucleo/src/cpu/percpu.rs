//! Datos por CPU.
//!
//! Cada CPU tiene su `DatosCpu`, al que apunta `GS_BASE` mientras corre el
//! núcleo (en usuario está en `KERNEL_GS_BASE` y `swapgs` los intercambia).
//! Los primeros campos tienen desplazamientos fijos porque los lee el
//! ensamblador de las entradas (zona protegida, ver la declaración `cpu`):
//!
//! | Desplazamiento | Campo |
//! |---|---|
//! | 0  | puntero a sí mismo (`gs:[0]`) |
//! | 8  | tope de la pila del núcleo del hilo actual (`syscall` la toma de aquí) |
//! | 16 | rsp de usuario guardado por `syscall` |
//! | 24 | puntero opaco al hilo actual (lo interpreta `tareas`) |
//! | 32 | índice de la CPU (u32) |
//!
//! La CPU de arranque usa un `DatosCpu` estático; las demás, uno reservado en
//! el montón por `smp` antes de arrancarlas. Además, `TSC_AUX` de cada CPU
//! vale su índice: las entradas que no pueden confiar en GS (NMI, machine
//! check, doble fallo, depuración) lo leen con `rdtscp` y buscan su
//! `DatosCpu` en la tabla `TODAS`. Sin `rdtscp`, las blindadas toman el
//! índice de la GDT.

use core::arch::asm;
use core::mem::offset_of;
use core::ops::Deref;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use super::gdt::TablasCpu;

/// Máximo de CPU que maneja el núcleo.
pub const MAX_CPUS: usize = 256;

/// Cantidad de pilas IST: 1 doble fallo, 2 NMI, 3 machine check, 4 depuración.
pub const CANTIDAD_IST: usize = 4;

/// Datos propios de una CPU. Todos los campos aceptan el valor 0 (todo en
/// ceros es un `DatosCpu` válido y vacío), lo que permite reservarlo con
/// `alloc_zeroed`.
///
/// Ocupa páginas enteras: con las tablas separadas (`entradas_blindadas`) se
/// ve desde la tabla de usuario, y ahí no debe asomar nada ajeno.
#[repr(C, align(4096))]
pub struct DatosCpu {
    /// 0: dirección de este mismo `DatosCpu`.
    pub(super) propio: AtomicU64,
    /// 8: tope de la pila del núcleo del hilo actual.
    pub(super) pila_nucleo: AtomicU64,
    /// 16: rsp de usuario guardado por la entrada de `syscall`.
    pub(super) rsp_usuario: AtomicU64,
    /// 24: hilo actual (opaco; lo maneja `tareas`).
    hilo_actual: AtomicPtr<()>,
    /// 32: índice de la CPU (0 = la de arranque).
    pub(super) indice: AtomicU32,
    /// ID del APIC local.
    pub(super) id_apic: AtomicU32,
    /// UID ACPI del procesador (para las NMI locales de la MADT).
    pub(super) uid_acpi: AtomicU32,
    /// Profundidad de interrupciones y excepciones en curso en esta CPU.
    pub(super) anidamiento: AtomicU32,
    /// Interrupciones de vectores 0x20 en adelante atendidas por esta CPU.
    pub(super) interrupciones_atendidas: AtomicU64,
    /// Valor actual de IA32_SPEC_CTRL en esta CPU.
    pub(super) spec_ctrl: AtomicU64,
    /// La CPU terminó de arrancar y atiende interrupciones y llamadas remotas.
    pub(super) en_linea: AtomicBool,
    /// Hay que replanificar al volver a usuario o en el próximo punto de
    /// preferencia (lo pone la IPI 0xF0; lo consume `tareas`).
    reprogramar_pendiente: AtomicBool,
    /// El mapa de puertos del TSS está abierto (ver `gdt::puertos_cerrados`).
    pub(super) mapa_puertos_abierto: AtomicBool,
    /// La casilla de llamada remota de esta CPU está en uso (ver `ipi`).
    pub(super) llamada_en_curso: AtomicBool,
    /// Topes de las pilas IST (índice 0 = IST1).
    pub(super) pilas_ist: [AtomicU64; CANTIDAD_IST],
    /// La pila sombra del núcleo está encendida en esta CPU (S_CET.SH_STK_EN).
    /// La leen el cambio de hilo y las entradas en ensamblador (`DESPL_PILA_SOMBRA`).
    pub(super) pila_sombra_encendida: AtomicBool,
    /// Tabla de pilas sombra de las IST (`IA32_INTERRUPT_SSP_TABLE_ADDR`):
    /// la entrada n es el testigo del supervisor de la pila sombra de ISTn.
    pub(super) isst: TablaIsst,
    /// Lo que se escribe en CR3 al entrar al núcleo desde usuario y al volver,
    /// con las tablas separadas (`memoria::pcid` los pone en cada carga).
    pub(super) cr3_nucleo: AtomicU64,
    pub(super) cr3_usuario: AtomicU64,
    /// Pila donde caen las interrupciones de usuario con las tablas separadas,
    /// antes de pasar a la del hilo.
    pub(super) pila_entrada: PilaEntrada,
    /// GDT y TSS propios.
    pub(super) tablas: TablasCpu,
}

/// Palabras de la pila de entrada: caben de sobra el marco del procesador, el
/// código, el vector y dos registros.
const PALABRAS_ENTRADA: usize = 32;

#[repr(C, align(16))]
pub(super) struct PilaEntrada([AtomicU64; PALABRAS_ENTRADA]);

/// Tabla de pilas sombra de las IST: 8 entradas de 8 bytes (la 0 sin uso).
#[repr(C, align(64))]
pub struct TablaIsst(pub [AtomicU64; 8]);

// Desplazamientos que usa el ensamblador: si cambian, el ensamblador está mal.
pub(super) const DESPL_PROPIO: usize = 0;
pub(super) const DESPL_PILA_NUCLEO: usize = 8;
pub(super) const DESPL_RSP_USUARIO: usize = 16;
pub(super) const DESPL_HILO_ACTUAL: usize = 24;
pub(super) const DESPL_INDICE: usize = 32;
const _: () = {
    assert!(offset_of!(DatosCpu, propio) == DESPL_PROPIO);
    assert!(offset_of!(DatosCpu, pila_nucleo) == DESPL_PILA_NUCLEO);
    assert!(offset_of!(DatosCpu, rsp_usuario) == DESPL_RSP_USUARIO);
    assert!(offset_of!(DatosCpu, hilo_actual) == DESPL_HILO_ACTUAL);
    assert!(offset_of!(DatosCpu, indice) == DESPL_INDICE);
};

/// Desplazamiento del byte «pila sombra encendida» (para el ensamblador).
pub(super) const DESPL_PILA_SOMBRA: usize = offset_of!(DatosCpu, pila_sombra_encendida);
/// Desplazamiento de la tabla de pilas sombra de las IST.
pub(super) const DESPL_ISST: usize = offset_of!(DatosCpu, isst);

/// Desplazamientos que usan `entradas_blindadas`.
pub(super) const DESPL_SPEC_CTRL: usize = offset_of!(DatosCpu, spec_ctrl);
pub(super) const DESPL_CR3_NUCLEO: usize = offset_of!(DatosCpu, cr3_nucleo);
pub(super) const DESPL_CR3_USUARIO: usize = offset_of!(DatosCpu, cr3_usuario);
pub(super) const DESPL_TOPE_ENTRADA: usize = offset_of!(DatosCpu, pila_entrada) + size_of::<PilaEntrada>();
const _: () = assert!(DESPL_TOPE_ENTRADA % 16 == 0);

/// Desplazamiento del TSS dentro de `DatosCpu` (para la entrada de NMI).
pub(super) const DESPL_TSS: usize = offset_of!(DatosCpu, tablas) + TablasCpu::DESPL_TSS;

// SEGURIDAD: todos los campos son atómicos salvo `tablas`, cuyas celdas solo
// escribe la CPU dueña (o la CPU de arranque antes de publicar el `DatosCpu`
// a la CPU nueva); el hardware lee el TSS y la GDT de su propia CPU.
unsafe impl Sync for DatosCpu {}

impl DatosCpu {
    /// Un `DatosCpu` vacío (todo en ceros).
    pub(super) const VACIO: DatosCpu = DatosCpu {
        propio: AtomicU64::new(0),
        pila_nucleo: AtomicU64::new(0),
        rsp_usuario: AtomicU64::new(0),
        hilo_actual: AtomicPtr::new(ptr::null_mut()),
        indice: AtomicU32::new(0),
        id_apic: AtomicU32::new(0),
        uid_acpi: AtomicU32::new(0),
        anidamiento: AtomicU32::new(0),
        interrupciones_atendidas: AtomicU64::new(0),
        spec_ctrl: AtomicU64::new(0),
        en_linea: AtomicBool::new(false),
        reprogramar_pendiente: AtomicBool::new(false),
        mapa_puertos_abierto: AtomicBool::new(false),
        llamada_en_curso: AtomicBool::new(false),
        pilas_ist: [const { AtomicU64::new(0) }; CANTIDAD_IST],
        pila_sombra_encendida: AtomicBool::new(false),
        isst: TablaIsst([const { AtomicU64::new(0) }; 8]),
        cr3_nucleo: AtomicU64::new(0),
        cr3_usuario: AtomicU64::new(0),
        pila_entrada: PilaEntrada([const { AtomicU64::new(0) }; PALABRAS_ENTRADA]),
        tablas: TablasCpu::VACIAS,
    };

    pub fn indice(&self) -> usize {
        self.indice.load(Ordering::Relaxed) as usize
    }

    pub fn id_apic(&self) -> u32 {
        self.id_apic.load(Ordering::Relaxed)
    }

    pub fn uid_acpi(&self) -> u32 {
        self.uid_acpi.load(Ordering::Relaxed)
    }

    pub fn en_linea(&self) -> bool {
        self.en_linea.load(Ordering::Acquire)
    }

    /// Bandera de reprogramación pendiente (la pone la IPI 0xF0; `tareas` la
    /// consume con `swap(false, ..)`).
    pub fn reprogramar_pendiente(&self) -> &AtomicBool {
        &self.reprogramar_pendiente
    }

    /// Puntero opaco al hilo actual. Lo escribe y lo interpreta `tareas`.
    pub fn hilo_actual(&self) -> &AtomicPtr<()> {
        &self.hilo_actual
    }

    /// Tope de la pila del núcleo del hilo actual.
    pub fn pila_nucleo(&self) -> u64 {
        self.pila_nucleo.load(Ordering::Relaxed)
    }

    /// Tope de la pila IST `indice` (0 = IST1 doble fallo, 1 = IST2 NMI,
    /// 2 = IST3 machine check, 3 = IST4 depuración), o 0 si no existe. Lo usa
    /// `fallos` para reconocer en qué pila está un marco al recorrer la cadena
    /// de llamadas.
    pub fn pila_ist(&self, indice: usize) -> u64 {
        self.pilas_ist.get(indice).map_or(0, |tope| tope.load(Ordering::Relaxed))
    }

    /// Profundidad de interrupciones en curso (0 = código normal).
    pub fn anidamiento(&self) -> u32 {
        self.anidamiento.load(Ordering::Relaxed)
    }

    pub fn interrupciones_atendidas(&self) -> u64 {
        self.interrupciones_atendidas.load(Ordering::Relaxed)
    }
}

/// `DatosCpu` de la CPU de arranque.
static DATOS_ARRANQUE: DatosCpu = DatosCpu::VACIO;

/// `DatosCpu` de cada CPU por índice; nulo si no existe. Las entradas
/// paranoicas lo indexan con `TSC_AUX` (zona protegida: es un arreglo de
/// punteros de 8 bytes).
pub(super) static TODAS: [AtomicPtr<DatosCpu>; MAX_CPUS] = [const { AtomicPtr::new(ptr::null_mut()) }; MAX_CPUS];

/// CPU en línea (índices `0..CANTIDAD`).
static CANTIDAD: AtomicUsize = AtomicUsize::new(0);

/// GS ya apunta a un `DatosCpu` en la CPU de arranque. Antes de eso, `actual`
/// no se puede usar (los candados registran la dueña como desconocida).
static GS_LISTO: AtomicBool = AtomicBool::new(false);

/// El `DatosCpu` de la CPU que ejecuta.
///
/// El hilo puede cambiar de CPU solo en un cambio de hilo, así que el
/// resultado vale hasta el próximo punto donde el hilo pueda ceder.
#[inline]
pub fn actual() -> &'static DatosCpu {
    let puntero: *const DatosCpu;
    // SEGURIDAD: en modo núcleo GS_BASE apunta al `DatosCpu` de esta CPU, cuyo
    // campo 0 es su propia dirección (lo escribe `cargar_en_esta_cpu` antes de
    // poner GS_BASE).
    unsafe {
        asm!("mov {}, qword ptr gs:[0]", out(reg) puntero, options(nostack, preserves_flags, readonly));
    }
    // SEGURIDAD: los `DatosCpu` nunca se liberan.
    unsafe { &*puntero }
}

/// Índice de la CPU que ejecuta.
#[inline]
pub fn indice() -> usize {
    let indice: u32;
    // SEGURIDAD: como en `actual`; el índice está en `gs:[32]`.
    unsafe {
        asm!("mov {:e}, dword ptr gs:[32]", out(reg) indice, options(nostack, preserves_flags, readonly));
    }
    indice as usize
}

/// Índice de la CPU para registrar la dueña de un candado, o `u32::MAX` si GS
/// aún no está listo (al principio del arranque).
#[inline]
/// GS ya apunta a los datos de la CPU (se puede usar `actual()`).
pub fn gs_listo() -> bool {
    GS_LISTO.load(Ordering::Relaxed)
}

pub fn id_para_candado() -> u32 {
    if GS_LISTO.load(Ordering::Relaxed) { indice() as u32 } else { u32::MAX }
}

/// Cantidad de CPU en línea.
pub fn cantidad() -> usize {
    CANTIDAD.load(Ordering::Acquire)
}

/// El `DatosCpu` de la CPU `indice`, si existe.
pub fn de(indice: usize) -> Option<&'static DatosCpu> {
    let puntero = TODAS.get(indice)?.load(Ordering::Acquire);
    // SEGURIDAD: los punteros de `TODAS` son `DatosCpu` que nunca se liberan.
    unsafe { puntero.as_ref() }
}

/// Todas las CPU en línea, por índice.
pub fn todas() -> impl Iterator<Item = &'static DatosCpu> {
    (0..cantidad()).filter_map(de)
}

/// Interrupciones atendidas por la CPU `indice` (0 si no existe).
pub fn interrupciones_atendidas(indice: usize) -> u64 {
    de(indice).map_or(0, DatosCpu::interrupciones_atendidas)
}

/// Prepara el `DatosCpu` estático de la CPU de arranque (índice 0) con sus
/// pilas IST estáticas, y lo devuelve.
///
/// # Seguridad
/// Se llama una sola vez, en la CPU de arranque, con interrupciones apagadas y
/// antes de cargar sus tablas.
pub(super) unsafe fn preparar_arranque(id_apic: u32, topes_ist: [u64; CANTIDAD_IST]) -> &'static DatosCpu {
    let datos = &DATOS_ARRANQUE;
    // SEGURIDAD: lo exige esta función.
    unsafe { preparar(datos, 0, id_apic, topes_ist) };
    datos.en_linea.store(true, Ordering::Release);
    TODAS[0].store(ptr::from_ref(datos).cast_mut(), Ordering::Release);
    CANTIDAD.store(1, Ordering::Release);
    datos
}

/// Llena los campos de un `DatosCpu` todavía no publicado y arma su GDT y TSS.
///
/// # Seguridad
/// Ninguna CPU tiene cargadas todavía las tablas de `datos`.
pub(super) unsafe fn preparar(datos: &'static DatosCpu, indice: usize, id_apic: u32, topes_ist: [u64; CANTIDAD_IST]) {
    datos.propio.store(ptr::from_ref(datos) as u64, Ordering::Relaxed);
    datos.indice.store(indice as u32, Ordering::Relaxed);
    datos.id_apic.store(id_apic, Ordering::Relaxed);
    for (pila, tope) in datos.pilas_ist.iter().zip(topes_ist) {
        pila.store(tope, Ordering::Relaxed);
    }
    super::pila_sombra::preparar_isst(datos, &topes_ist, super::smp::PAGINAS_IST);
    // SEGURIDAD: nadie usa todavía estas tablas (lo exige esta función).
    unsafe { datos.tablas.preparar(topes_ist, indice) };
}

/// Publica el `DatosCpu` de una CPU secundaria en `TODAS` antes de arrancarla
/// (las entradas paranoicas lo buscan ahí desde su primera instrucción).
pub(super) fn publicar(datos: &'static DatosCpu) {
    TODAS[datos.indice()].store(ptr::from_ref(datos).cast_mut(), Ordering::Release);
}

/// Retira de `TODAS` una CPU que no arrancó.
pub(super) fn retirar(indice: usize) {
    TODAS[indice].store(ptr::null_mut(), Ordering::Release);
}

/// Suma una CPU en línea. Los índices se dan en orden, así que la nueva debe
/// tener el índice `cantidad()`.
pub(super) fn sumar_en_linea(datos: &'static DatosCpu) {
    assert!(
        datos.indice() == CANTIDAD.load(Ordering::Relaxed),
        "percpu: las CPU se ponen en línea en orden de índice"
    );
    CANTIDAD.fetch_add(1, Ordering::AcqRel);
}

/// Carga en esta CPU la GDT, los segmentos, el TSS, GS_BASE y TSC_AUX del
/// `DatosCpu` dado.
///
/// # Seguridad
/// Interrupciones apagadas; `datos` preparado con `preparar` y propio de esta
/// CPU (ninguna otra CPU lo carga).
pub(super) unsafe fn cargar_en_esta_cpu(datos: &'static DatosCpu) {
    // SEGURIDAD: lo exige esta función a quien la llama.
    unsafe { datos.tablas.cargar() };
    let direccion = ptr::from_ref(datos) as u64;
    // SEGURIDAD: GS_BASE apunta a un `DatosCpu` válido para siempre, con su
    // campo 0 ya escrito; KERNEL_GS_BASE (el GS de usuario) empieza en 0;
    // TSC_AUX lleva el índice para las entradas paranoicas.
    unsafe {
        super::registros::escribir_msr(super::registros::msr::GS_BASE, direccion);
        super::registros::escribir_msr(super::registros::msr::KERNEL_GS_BASE, 0);
        // Sin RDTSCP ni RDPID (antes de 2006) TSC_AUX no existe: las entradas
        // toman el índice del límite de un segmento (`entradas_blindadas`).
        if super::caracteristicas::caracteristicas().tiene_tsc_aux() {
            super::registros::escribir_msr(super::registros::msr::TSC_AUX, datos.indice() as u64);
        }
    }
    GS_LISTO.store(true, Ordering::Relaxed);
}

/// Fija el tope de la pila del núcleo del hilo que va a correr en esta CPU:
/// lo usan `syscall` (`gs:[8]`) y las interrupciones desde usuario (RSP0 del
/// TSS). `tareas` lo llama en cada cambio de hilo, con interrupciones apagadas.
pub fn fijar_pila_nucleo(tope: u64) {
    let datos = actual();
    datos.pila_nucleo.store(tope, Ordering::Relaxed);
    // Con las tablas separadas la pila del hilo no se ve al entrar.
    let rsp0 = if super::mitigaciones::plan().aislar { ptr::from_ref(datos) as u64 + DESPL_TOPE_ENTRADA as u64 } else { tope };
    datos.tablas.fijar_rsp0(rsp0);
}

/// Anota los CR3 del espacio recién cargado en esta CPU (`memoria::pcid`, con
/// las interrupciones apagadas). Devuelve el de usuario que había.
pub(crate) fn fijar_cr3(nucleo: u64, usuario: u64) -> u64 {
    let datos = actual();
    datos.cr3_nucleo.store(nucleo, Ordering::Relaxed);
    datos.cr3_usuario.swap(usuario, Ordering::Relaxed)
}

/// La próxima vuelta a usuario en esta CPU vacía el PCID de usuario.
pub(crate) fn vaciar_usuario_al_volver() {
    actual().cr3_usuario.fetch_and(!(1 << 63), Ordering::Relaxed);
}

/// Datos de cada CPU de tipo `T`, indexados por índice de CPU. Se construye
/// con `PorCpu([const { X }; MAX_CPUS])`.
pub struct PorCpu<T>(pub [T; MAX_CPUS]);

impl<T> PorCpu<T> {
    /// El dato de la CPU que ejecuta.
    #[inline]
    pub fn actual(&self) -> &T {
        &self.0[indice()]
    }

    /// El dato de la CPU `indice`.
    #[inline]
    pub fn de(&self, indice: usize) -> Option<&T> {
        self.0.get(indice)
    }
}

/// Valor en su propia línea de caché. Para los `PorCpu` pequeños que cada CPU
/// escribe a cada rato: juntos, varias CPU se quitarían la misma línea.
#[repr(align(64))]
pub struct LineaPropia<T>(pub T);

impl<T> Deref for LineaPropia<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Conjunto de CPU (256 bits) con operaciones atómicas.
pub struct MascaraCpus {
    bits: [AtomicU64; MAX_CPUS / 64],
}

impl MascaraCpus {
    pub const fn vacia() -> MascaraCpus {
        MascaraCpus { bits: [const { AtomicU64::new(0) }; MAX_CPUS / 64] }
    }

    /// Todas las CPU en línea en este momento.
    pub fn en_linea() -> MascaraCpus {
        let mascara = MascaraCpus::vacia();
        for cpu in 0..cantidad() {
            mascara.poner(cpu);
        }
        mascara
    }

    /// Solo la CPU `indice`.
    pub fn solo(indice: usize) -> MascaraCpus {
        let mascara = MascaraCpus::vacia();
        mascara.poner(indice);
        mascara
    }

    #[inline]
    fn posicion(indice: usize) -> (usize, u64) {
        assert!(indice < MAX_CPUS, "MascaraCpus: índice de CPU fuera de rango");
        (indice / 64, 1u64 << (indice % 64))
    }

    #[inline]
    pub fn poner(&self, indice: usize) {
        let (palabra, bit) = Self::posicion(indice);
        self.bits[palabra].fetch_or(bit, Ordering::AcqRel);
    }

    #[inline]
    pub fn quitar(&self, indice: usize) {
        let (palabra, bit) = Self::posicion(indice);
        self.bits[palabra].fetch_and(!bit, Ordering::AcqRel);
    }

    /// Quita la CPU y dice si estaba (atómico: solo una CPU ve `true`).
    #[inline]
    pub fn quitar_si_estaba(&self, indice: usize) -> bool {
        let (palabra, bit) = Self::posicion(indice);
        self.bits[palabra].fetch_and(!bit, Ordering::AcqRel) & bit != 0
    }

    #[inline]
    pub fn contiene(&self, indice: usize) -> bool {
        let (palabra, bit) = Self::posicion(indice);
        self.bits[palabra].load(Ordering::Acquire) & bit != 0
    }

    pub fn esta_vacia(&self) -> bool {
        self.bits.iter().all(|p| p.load(Ordering::Acquire) == 0)
    }

    pub fn cantidad(&self) -> usize {
        self.bits.iter().map(|p| p.load(Ordering::Acquire).count_ones() as usize).sum()
    }

    pub fn vaciar(&self) {
        for palabra in &self.bits {
            palabra.store(0, Ordering::Release);
        }
    }

    /// Copia instantánea de los bits.
    pub fn instantanea(&self) -> [u64; MAX_CPUS / 64] {
        core::array::from_fn(|i| self.bits[i].load(Ordering::Acquire))
    }

    /// Recorre las CPU de una copia instantánea, en orden de índice.
    pub fn iterar(&self) -> impl Iterator<Item = usize> {
        let copia = self.instantanea();
        (0..MAX_CPUS).filter(move |&i| copia[i / 64] & (1u64 << (i % 64)) != 0)
    }
}

impl Default for MascaraCpus {
    fn default() -> MascaraCpus {
        MascaraCpus::vacia()
    }
}
