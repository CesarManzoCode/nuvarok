//! Hilos: lo que corre. Cada hilo tiene su pila del núcleo de 32 KiB con
//! página de guarda, su contexto del núcleo, su estado vectorial, sus bases
//! FS y GS de usuario, sus datos de planificación, su estado de avisos y de
//! huésped y sus tiempos.
//!
//! # Estados internos
//! `NUEVO` (creado, sin arrancar) → `BLOQUEADO`/`LISTO`/`CORRIENDO` → `MUERTO`.
//! Los cambia el planificador; `estado()` los traduce a los de la interfaz
//! (`estado_hilo`), donde además aparecen `SUSPENDIDO` y `EN_EXCEPCION`
//! cuando el hilo está detenido con su marco publicado.
//!
//! # Referencias
//! Un hilo arrancado se sostiene a sí mismo con una referencia fuerte (la
//! "referencia de planificación") desde que arranca hasta que el recolector
//! lo suelta después de su muerte. Las colas del planificador guardan
//! punteros crudos sin cuenta, válidos mientras esa referencia existe.
//!
//! # Muerte en dos pasos
//! El hilo que muere no puede liberar la pila en la que corre: cambia a otro
//! hilo, que lo entrega al recolector (un hilo del núcleo), y este suelta la
//! referencia de planificación; con la última referencia se liberan la pila
//! y el área vectorial.
//!
//! # Suspensión y detención
//! `HiloSuspender` da un objeto `Suspension`: mientras exista alguno, el hilo
//! no vuelve a usuario. Se detiene al volver a usuario (las esperas en curso
//! no se interrumpen), publica su marco (para leerlo y escribirlo con
//! `HiloLeerEstado`/`HiloEscribirEstado`), activa `SUSPENDIDO` y espera. Lo
//! mismo, con `EN_EXCEPCION`, hace `avisos` mientras una excepción espera
//! respuesta de un depurador (`detenido_en_excepcion`).

use alloc::string::String;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::arranque::disposicion::{USUARIO_FIN, USUARIO_INICIO};
use comun::llamadas::{
    Error, InfoHilo, PLAZO_INFINITO, RegistrosDepuracion, RegistrosGenerales, TipoObjeto, derechos, estado_hilo,
    senales,
};

use super::cola::Entidad;
use super::espera::{ColaEspera, Interrumpible};
use super::herencia::EstadoHerencia;
use super::prioridad::{Efectivos, Parametros, Prioridad};
use super::proceso::{self, Proceso};
use crate::avisos::huesped::EstadoHuespedHilo;
use crate::avisos::{CanalesExcepcion, EstadoAvisos};
use crate::cpu::contexto::ContextoNucleo;
use crate::cpu::fpu::AreaVectorial;
use crate::cpu::interrupciones::VECTOR_REVISAR;
use crate::cpu::{MAX_CPUS, MarcoInterrupcion, percpu};
use crate::memoria::nodos::{Politica, PoliticaAtomica};
use crate::memoria::zona_nucleo::{self, PilaNucleo};
use crate::objetos::{self, Objeto, Senales};
use crate::reloj::temporizadores::Temporizador;
use crate::sinc::Candado;

/// Páginas de la pila del núcleo de cada hilo (32 KiB): la llamada más honda
/// y las interrupciones que se anidan encima caben con margen (E-431).
pub const PAGINAS_PILA: usize = 8;
/// Páginas de la pila del hilo «arranque» (64 KiB, como la pila inicial que da
/// el cargador): inicia las piezas una dentro de otra, y el compilador junta
/// sus variables en un solo marco (E-431).
pub const PAGINAS_PILA_INICIO: usize = 16;

/// Estados internos de un hilo.
pub mod estado {
    pub const NUEVO: u8 = 0;
    pub const LISTO: u8 = 1;
    pub const CORRIENDO: u8 = 2;
    pub const BLOQUEADO: u8 = 3;
    pub const MUERTO: u8 = 4;
}

/// CPU "ninguna" en los campos de CPU.
pub(super) const NINGUNA_CPU: u32 = u32::MAX;

/// Derechos de una manija nueva de hilo.
const DERECHOS_HILO: u32 = derechos::DUPLICAR
    | derechos::TRANSFERIR
    | derechos::LEER
    | derechos::ESCRIBIR
    | derechos::ESPERAR
    | derechos::LEER_PROPIEDADES
    | derechos::ESCRIBIR_PROPIEDADES
    | derechos::ADMINISTRAR
    | derechos::DEPURAR
    | derechos::AVISAR;

/// Hilos que existen sin haber muerto (para `tareas::cantidad_hilos`).
pub(super) static HILOS_VIVOS: AtomicU32 = AtomicU32::new(0);

/// Parámetros de planificación protegidos por `Hilo::planif`.
pub(super) struct Planif {
    pub base: Parametros,
    /// Prioridad donada por herencia (la mayor de los que esperan por él).
    pub donada: Option<Prioridad>,
}

impl Planif {
    pub(super) fn efectivos(&self, factor_grupo: u64) -> Efectivos {
        Efectivos::calcular(&self.base, factor_grupo, self.donada)
    }
}

/// Cómo empieza un hilo.
pub(super) enum Arranque {
    Usuario(RegistrosGenerales),
    Nucleo { funcion: fn(usize), dato: usize },
}

/// Marco publicado de un hilo detenido.
struct Detencion {
    marco: *mut MarcoInterrupcion,
    en_excepcion: bool,
}

// SEGURIDAD: el marco publicado vive en la pila del núcleo del propio hilo
// mientras está publicado; solo se toca con el candado de la detención y con
// el hilo fuera de la CPU (ver `con_detenido`).
unsafe impl Send for Detencion {}

/// Estado de un hilo detenido, para leerlo o cambiarlo.
pub struct EstadoDetenido<'a> {
    pub marco: &'a mut MarcoInterrupcion,
    pub fs_base: &'a AtomicU64,
    pub gs_base: &'a AtomicU64,
    pub area: &'a mut AreaVectorial,
    pub depuracion: &'a Candado<Option<RegistrosDepuracion>>,
    pub en_excepcion: bool,
}

pub struct Hilo {
    id: u64,
    nombre: String,
    proceso: Arc<Proceso>,
    senales: Senales,
    del_nucleo: bool,

    // Planificación.
    estado: AtomicU8,
    pub(super) en_cola: AtomicBool,
    pub(super) en_cpu: AtomicBool,
    cpu: AtomicU32,
    pub(super) migrar: AtomicBool,
    pub(super) planif: Candado<Planif>,
    entidad: UnsafeCell<Entidad>,
    prioridad: AtomicU64,
    /// De qué nodos sale la memoria que pide este hilo.
    politica: PoliticaAtomica,
    afinidad: [AtomicU64; MAX_CPUS / 64],
    contexto: UnsafeCell<ContextoNucleo>,
    pila: PilaNucleo,
    area: UnsafeCell<AreaVectorial>,
    pub(super) ultima_cpu_vectorial: AtomicU32,
    fs_base: AtomicU64,
    gs_base: AtomicU64,

    // Esperas.
    pub(super) motivo: AtomicU32,
    pub(super) temporizador: Temporizador,
    herencia: UnsafeCell<EstadoHerencia>,

    // Vida.
    arranque: Candado<Option<Arranque>>,
    contado: AtomicBool,
    terminar: AtomicBool,
    suspensiones: AtomicU32,
    detencion: Candado<Option<Detencion>>,
    reanudar: ColaEspera,
    depuracion: Candado<Option<RegistrosDepuracion>>,
    pub(super) usa_depuracion: AtomicBool,
    /// Un depurador cambió el estado guardado mientras estaba detenido.
    estado_tocado: AtomicBool,
    pub(super) siguiente_muerto: AtomicPtr<Hilo>,

    // Tiempos (ciclos del TSC).
    usuario: AtomicU64,
    nucleo: AtomicU64,
    huesped_ciclos: AtomicU64,
    pub(super) cambios: AtomicU64,

    avisos: EstadoAvisos,
    huesped: EstadoHuespedHilo,
    canales: CanalesExcepcion,
    /// Pila sombra de usuario y estado CET de usuario (`U_CET`, `PL3_SSP`).
    cet: super::pila_sombra::CetHilo,
}

// SEGURIDAD: los campos en `UnsafeCell` tienen dueño definido: `entidad` la
// toca solo quien tiene el candado de la cola del hilo (ver `cola`);
// `contexto` solo el planificador al cambiar de hilo (con interrupciones
// apagadas, sin que el hilo corra en otra CPU: lo garantiza `en_cpu`);
// `area` el propio hilo en su CPU, el cambio de hilo o un depurador con el
// hilo detenido y fuera de la CPU; `herencia` solo con el candado global de
// herencia. Todo lo demás es atómico o va con candado.
unsafe impl Sync for Hilo {}
// SEGURIDAD: igual que arriba; nada del hilo está ligado a una CPU.
unsafe impl Send for Hilo {}

impl Hilo {
    /// Hilo nuevo (sin arrancar) del proceso `proceso`.
    pub fn nuevo(proceso: &Arc<Proceso>, nombre: &str) -> Result<Arc<Hilo>, Error> {
        Hilo::construir(proceso, nombre, proceso.es_del_nucleo(), PAGINAS_PILA)
    }

    pub(super) fn construir(proceso: &Arc<Proceso>, nombre: &str, del_nucleo: bool, paginas_pila: usize) -> Result<Arc<Hilo>, Error> {
        let nombre = proceso::copiar_nombre(nombre)?;
        if proceso.esta_terminado() {
            return Err(Error::EstadoIncorrecto);
        }
        let pila = zona_nucleo::reservar_pila(paginas_pila)?;
        let area = AreaVectorial::nueva()?;
        proceso.grupo().cargar_hilo()?;
        HILOS_VIVOS.fetch_add(1, Ordering::Relaxed);
        let base = Parametros::POR_DEFECTO;
        let factor = proceso.grupo().factor_peso();
        let efectivos = Efectivos::calcular(&base, factor, None);
        let todas = percpu::MascaraCpus::vacia();
        for cpu in 0..MAX_CPUS {
            todas.poner(cpu);
        }
        let hilo = Arc::new(Hilo {
            id: objetos::nuevo_id(),
            nombre,
            proceso: proceso.clone(),
            senales: Senales::new(0),
            del_nucleo,
            estado: AtomicU8::new(estado::NUEVO),
            en_cola: AtomicBool::new(false),
            en_cpu: AtomicBool::new(false),
            cpu: AtomicU32::new(percpu::indice() as u32),
            migrar: AtomicBool::new(false),
            planif: Candado::new(Planif { base, donada: None }),
            entidad: UnsafeCell::new(Entidad::nueva(efectivos)),
            prioridad: AtomicU64::new(efectivos.prioridad.codificar()),
            politica: PoliticaAtomica::nueva(),
            afinidad: todas.instantanea().map(AtomicU64::new),
            contexto: UnsafeCell::new(ContextoNucleo::default()),
            pila,
            area: UnsafeCell::new(area),
            ultima_cpu_vectorial: AtomicU32::new(NINGUNA_CPU),
            fs_base: AtomicU64::new(0),
            gs_base: AtomicU64::new(0),
            motivo: AtomicU32::new(0),
            temporizador: Temporizador::new(),
            herencia: UnsafeCell::new(EstadoHerencia::nuevo()),
            arranque: Candado::new(None),
            contado: AtomicBool::new(true),
            terminar: AtomicBool::new(false),
            suspensiones: AtomicU32::new(0),
            detencion: Candado::new(None),
            reanudar: ColaEspera::nueva(),
            depuracion: Candado::new(None),
            usa_depuracion: AtomicBool::new(false),
            estado_tocado: AtomicBool::new(false),
            siguiente_muerto: AtomicPtr::new(ptr::null_mut()),
            usuario: AtomicU64::new(0),
            nucleo: AtomicU64::new(0),
            huesped_ciclos: AtomicU64::new(0),
            cambios: AtomicU64::new(0),
            avisos: EstadoAvisos::nuevo(),
            huesped: EstadoHuespedHilo::nuevo(),
            canales: CanalesExcepcion::nuevo(),
            cet: super::pila_sombra::CetHilo::nuevo(),
        });
        proceso.agregar_hilo(&hilo)?;
        anotar(&hilo);
        Ok(hilo)
    }

    // --- Datos ------------------------------------------------------------

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    pub fn proceso(&self) -> &Arc<Proceso> {
        &self.proceso
    }

    pub fn senales(&self) -> &Senales {
        &self.senales
    }

    pub fn avisos(&self) -> &EstadoAvisos {
        &self.avisos
    }

    pub fn huesped(&self) -> &EstadoHuespedHilo {
        &self.huesped
    }

    pub fn canales_excepcion(&self) -> &CanalesExcepcion {
        &self.canales
    }

    pub fn es_del_nucleo(&self) -> bool {
        self.del_nucleo
    }

    /// Estado para la interfaz (`comun::llamadas::estado_hilo`).
    pub fn estado(&self) -> u32 {
        match self.estado.load(Ordering::Acquire) {
            estado::NUEVO => estado_hilo::NUEVO,
            estado::MUERTO => estado_hilo::TERMINADO,
            interno => {
                if let Some(en_excepcion) = self.detencion.lock().as_ref().map(|d| d.en_excepcion) {
                    return if en_excepcion { estado_hilo::EN_EXCEPCION } else { estado_hilo::SUSPENDIDO };
                }
                match interno {
                    estado::LISTO => estado_hilo::LISTO,
                    estado::CORRIENDO => estado_hilo::CORRIENDO,
                    _ => estado_hilo::BLOQUEADO,
                }
            }
        }
    }

    /// Como `estado`, sin esperar ningún candado: `DebeEsperar` si el de la
    /// detención del hilo está tomado en este instante.
    fn estado_sin_esperar(&self) -> Result<u32, Error> {
        match self.estado.load(Ordering::Acquire) {
            estado::NUEVO => Ok(estado_hilo::NUEVO),
            estado::MUERTO => Ok(estado_hilo::TERMINADO),
            interno => {
                let detencion = self.detencion.try_lock().ok_or(Error::DebeEsperar)?;
                if let Some(d) = detencion.as_ref() {
                    return Ok(if d.en_excepcion { estado_hilo::EN_EXCEPCION } else { estado_hilo::SUSPENDIDO });
                }
                Ok(match interno {
                    estado::LISTO => estado_hilo::LISTO,
                    estado::CORRIENDO => estado_hilo::CORRIENDO,
                    _ => estado_hilo::BLOQUEADO,
                })
            }
        }
    }

    pub(super) fn estado_interno(&self) -> u8 {
        self.estado.load(Ordering::Acquire)
    }

    pub(super) fn fijar_estado(&self, nuevo: u8) {
        self.estado.store(nuevo, Ordering::Release);
    }

    /// Pasa de `antes` a `despues` si estaba en `antes`.
    pub(super) fn cambiar_estado(&self, antes: u8, despues: u8) -> bool {
        self.estado.compare_exchange(antes, despues, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// CPU en la que corre ahora, si corre.
    pub fn cpu_actual(&self) -> Option<u32> {
        (self.estado.load(Ordering::Acquire) == estado::CORRIENDO).then(|| self.cpu.load(Ordering::Acquire))
    }

    /// Última CPU asignada (corriendo, en cola o la última en que corrió).
    pub(super) fn cpu(&self) -> usize {
        self.cpu.load(Ordering::Acquire) as usize
    }

    pub(super) fn fijar_cpu(&self, cpu: usize) {
        self.cpu.store(cpu as u32, Ordering::Release);
    }

    /// Prioridad efectiva vigente.
    pub fn prioridad(&self) -> Prioridad {
        Prioridad::decodificar(self.prioridad.load(Ordering::Acquire))
    }

    pub(super) fn publicar_prioridad(&self, p: Prioridad) {
        self.prioridad.store(p.codificar(), Ordering::Release);
    }

    /// CPU en las que puede correr.
    pub fn afinidad(&self) -> Afinidad<'_> {
        Afinidad(&self.afinidad)
    }

    /// De qué nodos de memoria sale lo que pide este hilo.
    pub fn politica(&self) -> Politica {
        self.politica.leer()
    }

    pub fn fijar_politica(&self, politica: Politica) {
        self.politica.poner(politica);
    }

    /// Reemplaza la afinidad (con `planif` tomado).
    pub(super) fn guardar_afinidad(&self, palabras: &[u64; MAX_CPUS / 64]) {
        for (a, &p) in self.afinidad.iter().zip(palabras) {
            a.store(p, Ordering::Release);
        }
    }

    /// Datos de cola del hilo (ver `cola` y `arbol`). Solo calcula la
    /// dirección: no la desreferencia.
    #[inline]
    pub(super) fn entidad(hilo: *const Hilo) -> *mut Entidad {
        let campo = hilo
            .cast::<u8>()
            .wrapping_add(core::mem::offset_of!(Hilo, entidad))
            .cast::<UnsafeCell<Entidad>>();
        UnsafeCell::raw_get(campo)
    }

    /// Contexto del núcleo guardado (solo el planificador).
    pub(super) fn contexto(&self) -> *mut ContextoNucleo {
        self.contexto.get()
    }

    /// Estado de herencia (solo con el candado global de herencia).
    pub(super) fn herencia(&self) -> *mut EstadoHerencia {
        self.herencia.get()
    }

    /// Área vectorial del hilo.
    ///
    /// # Seguridad
    /// Solo la puede usar el propio hilo con interrupciones apagadas (y
    /// sabiendo que, mientras corre, el estado vivo está en los registros:
    /// ver `tareas::con_area_vectorial`), el planificador al cambiar de hilo,
    /// o quien tiene al hilo detenido y fuera de la CPU (`con_detenido`).
    /// Nunca dos a la vez.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn area_vectorial(&self) -> &mut AreaVectorial {
        // SEGURIDAD: lo exige la función.
        unsafe { &mut *self.area.get() }
    }

    pub(super) fn fs_base(&self) -> &AtomicU64 {
        &self.fs_base
    }

    pub(super) fn gs_base(&self) -> &AtomicU64 {
        &self.gs_base
    }

    pub(super) fn tope_pila(&self) -> u64 {
        self.pila.tope().0
    }

    /// La pila del núcleo del hilo (con su pila sombra y su canario).
    pub fn pila_nucleo(&self) -> &PilaNucleo {
        &self.pila
    }

    /// Estado de la pila sombra de usuario del hilo.
    pub fn cet(&self) -> &super::pila_sombra::CetHilo {
        &self.cet
    }

    /// Registros de depuración del hilo (`None` = no usa).
    pub(super) fn depuracion(&self) -> &Candado<Option<RegistrosDepuracion>> {
        &self.depuracion
    }

    // --- Tiempos ------------------------------------------------------------

    pub(super) fn cobrar_usuario(&self, ciclos: u64) {
        self.usuario.fetch_add(ciclos, Ordering::Relaxed);
    }

    pub(super) fn cobrar_nucleo(&self, ciclos: u64) {
        self.nucleo.fetch_add(ciclos, Ordering::Relaxed);
    }

    pub(super) fn cobrar_huesped(&self, ciclos: u64) {
        self.huesped_ciclos.fetch_add(ciclos, Ordering::Relaxed);
    }

    /// Ciclos del TSC en usuario, núcleo y huésped.
    pub(super) fn ciclos(&self) -> (u64, u64, u64) {
        (
            self.usuario.load(Ordering::Relaxed),
            self.nucleo.load(Ordering::Relaxed),
            self.huesped_ciclos.load(Ordering::Relaxed),
        )
    }

    pub fn info(&self) -> InfoHilo {
        let (usuario, nucleo, huesped) = self.ciclos();
        let base = self.planif.lock().base;
        InfoHilo {
            id: self.id,
            estado: self.estado(),
            cpu: self.cpu.load(Ordering::Acquire),
            tiempo_usuario_ns: crate::reloj::tsc_a_ns(usuario),
            tiempo_huesped_ns: crate::reloj::tsc_a_ns(huesped),
            tiempo_nucleo_ns: crate::reloj::tsc_a_ns(nucleo),
            cambios_contexto: self.cambios.load(Ordering::Relaxed),
            clase: base.clase.a_interfaz(),
            valor_prioridad: base.valor,
        }
    }

    /// Lo mismo que `info`, pero sin esperar ningún candado: si el de la
    /// planificación o el de la detención del hilo está tomado en este
    /// instante, `DebeEsperar` (quien llama puede volver a pedirlo). Lo usan
    /// las estadísticas del núcleo, que no pueden trabar a nadie.
    pub fn info_sin_esperar(&self) -> Result<InfoHilo, Error> {
        let (usuario, nucleo, huesped) = self.ciclos();
        let base = self.planif.try_lock().ok_or(Error::DebeEsperar)?.base;
        Ok(InfoHilo {
            id: self.id,
            estado: self.estado_sin_esperar()?,
            cpu: self.cpu.load(Ordering::Acquire),
            tiempo_usuario_ns: crate::reloj::tsc_a_ns(usuario),
            tiempo_huesped_ns: crate::reloj::tsc_a_ns(huesped),
            tiempo_nucleo_ns: crate::reloj::tsc_a_ns(nucleo),
            cambios_contexto: self.cambios.load(Ordering::Relaxed),
            clase: base.clase.a_interfaz(),
            valor_prioridad: base.valor,
        })
    }

    // --- Arranque ----------------------------------------------------------

    /// Arranca un hilo de usuario en `entrada` con la pila `pila` y los
    /// argumentos en `rdi` y `rsi` (convención "Arranque de hilos y
    /// programas" de `comun::llamadas`).
    pub fn iniciar_usuario(self: &Arc<Self>, entrada: u64, pila: u64, arg0: u64, arg1: u64) -> Result<(), Error> {
        self.iniciar_usuario_con(entrada, pila, arg0, arg1, false)
    }

    /// Como `iniciar_usuario`, para el primer hilo del proceso (`ProcesoIniciar`).
    pub fn iniciar_primero(self: &Arc<Self>, entrada: u64, pila: u64, arg0: u64, arg1: u64) -> Result<(), Error> {
        self.iniciar_usuario_con(entrada, pila, arg0, arg1, true)
    }

    fn iniciar_usuario_con(self: &Arc<Self>, entrada: u64, pila: u64, arg0: u64, arg1: u64, primero: bool) -> Result<(), Error> {
        if self.del_nucleo {
            return Err(Error::EstadoIncorrecto);
        }
        if !(USUARIO_INICIO..USUARIO_FIN).contains(&entrada) {
            return Err(Error::DireccionInvalida);
        }
        let tope = pila & !15;
        if tope <= USUARIO_INICIO + 8 || tope > USUARIO_FIN {
            return Err(Error::DireccionInvalida);
        }
        let rsp = tope - 8;
        let regs = RegistrosGenerales {
            rip: entrada,
            rsp,
            rdi: arg0,
            rsi: arg1,
            rflags: crate::cpu::interrupciones::banderas_seguras(0),
            ..RegistrosGenerales::default()
        };
        if self.proceso.esta_terminado() {
            // Su espacio ya no tiene memoria: el error es este, no el de escribir.
            return Err(Error::EstadoIncorrecto);
        }
        // El valor de retorno falso: 0 en [rsp], escrito antes de arrancar.
        self.proceso.espacio().escribir(rsp, &0u64.to_ne_bytes())?;
        // Su pila sombra de usuario, si está elegida (I-022).
        let creada = self.cet.crear(self.proceso.espacio(), self.proceso.grupo().clone())?;
        self.arrancar(Arranque::Usuario(regs), primero).inspect_err(|_| {
            // Si no arrancó, la pila sombra que se acaba de crear no queda
            // mapeada: la zona anfitriona puede vivir más que este proceso.
            if creada {
                self.cet.soltar(self.proceso.espacio());
            }
        })
    }

    /// Arranca un hilo del núcleo que corre `funcion(dato)`.
    pub(super) fn iniciar_nucleo(self: &Arc<Self>, funcion: fn(usize), dato: usize) -> Result<(), Error> {
        self.arrancar(Arranque::Nucleo { funcion, dato }, false)
    }

    fn arrancar(self: &Arc<Self>, arranque: Arranque, primero: bool) -> Result<(), Error> {
        let mut ranura = self.arranque.lock();
        if self.estado_interno() != estado::NUEVO || ranura.is_some() {
            return Err(Error::EstadoIncorrecto);
        }
        self.proceso.arrancar_hilo(primero)?;
        let mut arranque = arranque;
        if let Arranque::Usuario(regs) = &mut arranque {
            // Las bases que se fijaron antes de arrancar (`con_bases_sin_arrancar`)
            // son las que el hilo ve en su primera instrucción.
            regs.fs_base = self.fs_base.load(Ordering::Acquire);
            regs.gs_base = self.gs_base.load(Ordering::Acquire);
        }
        *ranura = Some(arranque);
        drop(ranura);
        // SEGURIDAD: la pila es propia del hilo, mapeada y sin usar; el hilo
        // no corrió nunca, así que nadie más toca su contexto.
        unsafe {
            *self.contexto.get() =
                ContextoNucleo::nuevo(self.tope_pila(), self.pila.token_sombra(), inicio_hilo, Arc::as_ptr(self) as usize);
        }
        // Desde aquí corre: la señal se pone antes de entregarlo al
        // planificador, para que una suspensión o el fin la cambien después.
        self.senales.cambiar(0, senales::CORRIENDO);
        super::planificador::poner_en_marcha(self);
        Ok(())
    }

    /// Prepara un hilo del núcleo que el planificador corre sin cola (el
    /// inactivo de cada CPU): su forma de arranque y su contexto.
    pub(super) fn preparar_sin_cola(self: &Arc<Self>, funcion: fn(usize), dato: usize) {
        *self.arranque.lock() = Some(Arranque::Nucleo { funcion, dato });
        // SEGURIDAD: pila propia sin usar; el hilo no corrió nunca.
        unsafe {
            *self.contexto.get() =
                ContextoNucleo::nuevo(self.tope_pila(), self.pila.token_sombra(), inicio_hilo, Arc::as_ptr(self) as usize);
        }
        self.fijar_estado(estado::LISTO);
    }

    /// Toma la forma de arrancar (una sola vez, al empezar a correr).
    fn tomar_arranque(&self) -> Arranque {
        self.arranque.lock().take().expect("tareas: un hilo empezó a correr sin forma de arranque")
    }

    // --- Terminación -----------------------------------------------------------

    /// Indica si se pidió que el hilo termine.
    pub fn terminacion_pedida(&self) -> bool {
        self.terminar.load(Ordering::Acquire)
    }

    /// Pide que el hilo termine: muere al volver a usuario o al despertar de
    /// una espera interrumpible.
    pub(super) fn pedir_terminar(&self) {
        self.terminar.store(true, Ordering::Release);
        self.reanudar.despertar_todos();
        super::planificador::despertar(&self.como_arc());
        self.revisar_si_corre();
    }

    /// Si el hilo corre en otra CPU, le manda la IPI de revisión para que
    /// pase por la vuelta a usuario.
    pub(super) fn revisar_si_corre(&self) {
        if self.estado_interno() != estado::CORRIENDO {
            return;
        }
        let cpu = self.cpu();
        if cpu == percpu::indice() {
            return;
        }
        if let Some(datos) = percpu::de(cpu) {
            crate::cpu::apic::enviar_ipi(datos.id_apic(), VECTOR_REVISAR);
        }
    }

    /// Una referencia nueva a este hilo.
    pub(super) fn como_arc(&self) -> Arc<Hilo> {
        // SEGURIDAD: todo `Hilo` vive dentro de un `Arc` (solo lo crea
        // `construir`), y `&self` prueba que esa asignación tiene al menos
        // una referencia fuerte viva mientras dura el préstamo.
        unsafe {
            Arc::increment_strong_count(ptr::from_ref(self));
            Arc::from_raw(ptr::from_ref(self))
        }
    }

    /// Descarta un hilo que nunca arrancó.
    pub(super) fn descartado(&self) {
        if self.cambiar_estado(estado::NUEVO, estado::MUERTO) {
            self.soltar_cuenta();
            self.senales.cambiar(senales::CORRIENDO, senales::TERMINADO);
        }
    }

    /// Descuenta el hilo de su grupo y de los vivos (una sola vez).
    pub(super) fn soltar_cuenta(&self) {
        if self.contado.swap(false, Ordering::AcqRel) {
            self.proceso.grupo().descargar_hilo();
            HILOS_VIVOS.fetch_sub(1, Ordering::Relaxed);
        }
    }

    // --- Prioridad y afinidad ----------------------------------------------------

    /// Cambia la clase y la prioridad del hilo.
    pub fn fijar_parametros(&self, parametros: Parametros) {
        super::planificador::cambiar_parametros(self, parametros);
    }

    /// Cambia las CPU permitidas. Falla con `ArgumentoInvalido` si la
    /// máscara no tiene ninguna CPU en línea.
    pub fn fijar_afinidad(&self, palabras: &[u64; MAX_CPUS / 64]) -> Result<(), Error> {
        super::planificador::fijar_afinidad(self, palabras)
    }

    // --- Suspensión y detención ---------------------------------------------------

    /// Suspende el hilo mientras exista el objeto devuelto.
    pub fn suspender(self: &Arc<Self>) -> Result<Arc<Suspension>, Error> {
        if self.estado_interno() == estado::MUERTO || self.del_nucleo {
            return Err(Error::EstadoIncorrecto);
        }
        let suspension = Arc::new(Suspension {
            id: objetos::nuevo_id(),
            senales: Senales::new(0),
            hilo: self.clone(),
            soltada: AtomicBool::new(false),
        });
        if self.suspensiones.fetch_add(1, Ordering::AcqRel) == 0 {
            self.revisar_si_corre();
        }
        Ok(suspension)
    }

    fn soltar_suspension(&self) {
        if self.suspensiones.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.reanudar.despertar_todos();
        }
    }

    pub(crate) fn suspendido(&self) -> bool {
        self.suspensiones.load(Ordering::Acquire) > 0
    }

    /// Detiene al hilo actual en la vuelta a usuario mientras esté
    /// suspendido. Se llama con interrupciones apagadas y vuelve con ellas
    /// apagadas.
    pub(super) fn detener_suspendido(&self, marco: &mut MarcoInterrupcion) {
        self.publicar_detencion(marco, false);
        // SEGURIDAD: hilo actual; la espera duerme con interrupciones habilitadas.
        unsafe { crate::cpu::registros::habilitar_interrupciones() };
        // La espera solo se corta por terminación; `soltar_suspension`
        // despierta la cola cuando la cuenta llega a 0.
        let _ = self.reanudar.esperar_mientras(
            || self.suspendido() && !self.terminacion_pedida(),
            PLAZO_INFINITO,
            Interrumpible::SoloTerminar,
        );
        crate::cpu::registros::deshabilitar_interrupciones();
        self.retirar_detencion();
    }

    fn publicar_detencion(&self, marco: &mut MarcoInterrupcion, en_excepcion: bool) {
        *self.detencion.lock() = Some(Detencion { marco: ptr::from_mut(marco), en_excepcion });
        self.senales.cambiar(senales::CORRIENDO, senales::SUSPENDIDO);
    }

    /// Retira el marco publicado. Espera a que termine el depurador que lo
    /// esté usando y, si cambió el estado guardado, lo vuelve a cargar en la
    /// CPU (el hilo pudo volver a ella antes de que el depurador terminara).
    fn retirar_detencion(&self) {
        *self.detencion.lock() = None;
        if self.estado_tocado.swap(false, Ordering::AcqRel) {
            super::planificador::recargar_estado_usuario(self);
        }
        self.senales.cambiar(senales::SUSPENDIDO, senales::CORRIENDO);
    }

    /// Corre `f` con las bases de FS y GS de este hilo si todavía no arrancó
    /// (`None` si ya arrancó). Lo que se fije aquí es lo que el hilo tiene al
    /// arrancar: `arrancar` las lee con el mismo candado.
    pub fn con_bases_sin_arrancar<R>(&self, f: impl FnOnce(&AtomicU64, &AtomicU64) -> R) -> Option<R> {
        let ranura = self.arranque.lock();
        if self.estado_interno() != estado::NUEVO || ranura.is_some() {
            return None;
        }
        Some(f(&self.fs_base, &self.gs_base))
    }

    /// Corre `f` con el estado de este hilo detenido (suspendido o en una
    /// excepción). Falla con `EstadoIncorrecto` si no lo está. Espera a que
    /// el hilo termine de salir de la CPU. `f` corre con un candado tomado:
    /// no puede tocar memoria de usuario ni dormir.
    pub fn con_detenido<R>(&self, f: impl FnOnce(&mut EstadoDetenido<'_>) -> R) -> Result<R, Error> {
        if ptr::eq(self, super::hilo_actual_crudo()) {
            return Err(Error::EstadoIncorrecto);
        }
        loop {
            let detencion = self.detencion.lock();
            let Some(d) = detencion.as_ref() else {
                return Err(Error::EstadoIncorrecto);
            };
            if self.en_cpu.load(Ordering::Acquire) {
                drop(detencion);
                crate::cpu::registros::pausa();
                continue;
            }
            // SEGURIDAD: el marco publicado está en la pila del hilo, que no
            // corre (`en_cpu` en falso) y no puede retirarlo sin este
            // candado; el área tampoco la toca nadie más: el hilo está fuera
            // de la CPU y sigue detenido mientras dure el candado.
            let mut estado = unsafe {
                EstadoDetenido {
                    marco: &mut *d.marco,
                    fs_base: &self.fs_base,
                    gs_base: &self.gs_base,
                    area: &mut *self.area.get(),
                    depuracion: &self.depuracion,
                    en_excepcion: d.en_excepcion,
                }
            };
            let resultado = f(&mut estado);
            // El estado guardado pudo cambiar: que el hilo lo recargue.
            self.estado_tocado.store(true, Ordering::Release);
            self.ultima_cpu_vectorial.store(NINGUNA_CPU, Ordering::Release);
            self.usa_depuracion.store(self.depuracion.lock().is_some(), Ordering::Release);
            return Ok(resultado);
        }
    }

    /// Corre `f` (que espera la respuesta de un depurador) con el marco del
    /// hilo actual publicado como detenido en una excepción. Lo usa `avisos`
    /// al ofrecer una excepción a un canal; `f` corre con interrupciones
    /// habilitadas y puede dormir.
    pub(crate) fn detenido_en_excepcion<R>(&self, marco: &mut MarcoInterrupcion, f: impl FnOnce() -> R) -> R {
        self.publicar_detencion(marco, true);
        let resultado = f();
        self.retirar_detencion();
        resultado
    }

    /// Termina de morir el hilo actual (ver `tareas::salir`).
    pub(super) fn preparar_muerte(&self) {
        // Su pila sombra de usuario sale del espacio (ya no vuelve a usuario).
        // Si el proceso entero termina, sale con el espacio.
        self.cet.soltar(self.proceso.espacio());
        super::herencia::soltar_todo(self);
        self.soltar_cuenta();
        self.senales.cambiar(senales::CORRIENDO | senales::SUSPENDIDO, senales::TERMINADO);
        self.proceso.hilo_murio(self);
    }
}

/// Vista de la afinidad de un hilo.
pub struct Afinidad<'a>(&'a [AtomicU64; MAX_CPUS / 64]);

impl Afinidad<'_> {
    pub fn contiene(&self, cpu: usize) -> bool {
        cpu < MAX_CPUS && self.0[cpu / 64].load(Ordering::Acquire) & (1 << (cpu % 64)) != 0
    }

    /// CPU permitidas y en línea, en orden.
    pub fn en_linea(&self) -> impl Iterator<Item = usize> + '_ {
        (0..percpu::cantidad()).filter(|&cpu| self.contiene(cpu))
    }

    pub fn palabras(&self) -> [u64; MAX_CPUS / 64] {
        core::array::from_fn(|i| self.0[i].load(Ordering::Acquire))
    }
}

impl Objeto for Hilo {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Hilo
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.proceso.id()
    }

    fn al_cerrar_ultima_manija(&self) {
        // Un hilo que nunca arrancó y del que nadie tiene manija no puede
        // arrancar nunca: se descarta.
        if self.estado_interno() == estado::NUEVO && self.arranque.lock().is_none() && self.proceso.descartar_hilo(self) {
            self.descartado();
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        DERECHOS_HILO
    }
}

impl Drop for Hilo {
    fn drop(&mut self) {
        self.soltar_cuenta();
        borrar_anotacion(self);
    }
}

// --- Lista de todos los hilos (para el volcado de fallos) -----------------------------------

/// Direcciones de todos los hilos que existen. Solo la lee el volcado de
/// memoria de un fallo del núcleo (`fallos::volcado`), con las demás CPU
/// detenidas; un hilo sale de la lista en su `drop`, antes de liberarse.
static TODOS: Candado<alloc::vec::Vec<usize>> = Candado::new(alloc::vec::Vec::new());

fn anotar(hilo: &Arc<Hilo>) {
    let mut todos = TODOS.lock();
    // Si no hay memoria, el hilo existe igual; solo falta en el volcado.
    if todos.try_reserve(1).is_ok() {
        todos.push(Arc::as_ptr(hilo) as usize);
    }
}

fn borrar_anotacion(hilo: &Hilo) {
    let direccion = ptr::from_ref(hilo) as usize;
    let mut todos = TODOS.lock();
    if let Some(i) = todos.iter().position(|&d| d == direccion) {
        todos.swap_remove(i);
    }
}

/// Llama a `f` con cada hilo que existe, sin esperar el candado: si otra CPU
/// (detenida) lo tenía, devuelve `false` sin recorrer. Solo para el volcado
/// de un fallo del núcleo.
pub fn para_cada_hilo_en_fallo(mut f: impl FnMut(&Hilo)) -> bool {
    let Some(todos) = TODOS.try_lock() else {
        return false;
    };
    for &direccion in todos.iter() {
        // SEGURIDAD: mientras se tiene el candado ningún hilo de la lista
        // puede terminar su `drop` (sale de la lista antes de liberarse).
        f(unsafe { &*(direccion as *const Hilo) });
    }
    true
}

impl Hilo {
    /// Datos del hilo para el volcado de fallos: estado interno, última CPU,
    /// `rsp` guardado del núcleo (si no corre) y tope de su pila del núcleo.
    pub fn datos_volcado(&self) -> (u32, u32, u64, u64) {
        // SEGURIDAD: lectura de un campo `u64` del contexto; si el hilo
        // corre puede estar desactualizado, nunca inválido para leer.
        let rsp = unsafe { ptr::read_volatile(ptr::addr_of!((*self.contexto.get()).rsp)) };
        (u32::from(self.estado.load(Ordering::Relaxed)), self.cpu.load(Ordering::Relaxed), rsp, self.tope_pila())
    }
}

/// Entrada de todo hilo nuevo: termina el cambio de hilo y corre su forma de
/// arranque.
extern "C" fn inicio_hilo(dato: usize) -> ! {
    super::planificador::al_empezar_hilo();
    // SEGURIDAD: `dato` es el hilo actual, vivo por su referencia de
    // planificación mientras corre.
    let hilo = unsafe { &*(dato as *const Hilo) };
    match hilo.tomar_arranque() {
        Arranque::Nucleo { funcion, dato } => {
            // SEGURIDAD: hilo del núcleo recién arrancado, sin candados tomados.
            unsafe { crate::cpu::registros::habilitar_interrupciones() };
            funcion(dato);
            super::salir()
        }
        Arranque::Usuario(regs) => {
            let mut marco = MarcoInterrupcion::default();
            marco.desde_registros(&regs);
            hilo.fs_base.store(regs.fs_base, Ordering::Release);
            hilo.gs_base.store(regs.gs_base, Ordering::Release);
            // Pasa por la misma revisión que cualquier vuelta a usuario
            // (terminación, suspensión, avisos) antes de la primera instrucción.
            super::al_volver_a_usuario(&mut marco);
            crate::cpu::registros::deshabilitar_interrupciones();
            let registros = marco.a_registros(hilo.fs_base.load(Ordering::Acquire), hilo.gs_base.load(Ordering::Acquire));
            super::planificador::antes_de_entrar_usuario(&registros);
            // SEGURIDAD: el planificador fijó la pila del núcleo de este hilo
            // y cargó su espacio y su estado vectorial al cambiar a él; no
            // hay candados tomados y nada de esta pila debe sobrevivir.
            unsafe { crate::cpu::entrar_usuario(&registros) }
        }
    }
}

/// Objeto que mantiene suspendido a un hilo mientras exista.
pub struct Suspension {
    id: u64,
    senales: Senales,
    hilo: Arc<Hilo>,
    soltada: AtomicBool,
}

impl Suspension {
    pub fn hilo(&self) -> &Arc<Hilo> {
        &self.hilo
    }

    fn soltar(&self) {
        if !self.soltada.swap(true, Ordering::AcqRel) {
            self.hilo.soltar_suspension();
        }
    }
}

impl Objeto for Suspension {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Suspension
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.hilo.id
    }

    fn al_cerrar_ultima_manija(&self) {
        self.soltar();
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR | derechos::TRANSFERIR | derechos::ESPERAR
    }
}

impl Drop for Suspension {
    fn drop(&mut self) {
        self.soltar();
    }
}
