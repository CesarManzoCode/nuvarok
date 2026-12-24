//! Grupos: árbol de hasta 8 niveles que reúne procesos para contarlos y
//! limitarlos juntos (memoria, hilos, manijas, procesos, tiempo de CPU) y
//! para repartir la CPU entre ellos (peso y cuota).
//!
//! Todo se cuenta de forma jerárquica: cargar algo a un grupo lo carga a él y
//! a todos sus ancestros, y el límite de cualquiera de ellos lo detiene. Las
//! cuentas son atómicas y no toman candados (salvo la cuota de CPU, que tiene
//! un candado hoja propio), así que se pueden cargar desde cualquier lugar.
//!
//! - **Memoria:** `cargar_memoria` falla con `SinMemoria` si algún grupo de
//!   la cadena pasaría su límite duro; pasar el blando activa
//!   `PRESION_MEMORIA` en ese grupo (y bajar de él la limpia). Lo que está en
//!   un respaldo no es memoria del grupo: se cuenta aparte (`guardada`), sin
//!   límite.
//! - **Peso de CPU:** multiplica el peso de cada hilo del grupo por
//!   `peso / 1024` en cada nivel de la cadena.
//! - **Cuota de CPU:** partes por mil de una CPU en cada periodo de 100 ms.
//!   Cuando un grupo la gasta, sus hilos dejan de correr código de usuario
//!   hasta el periodo siguiente (se detienen al volver a usuario) y se cuenta
//!   una limitación.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use comun::llamadas::{Error, InfoGrupo, TipoObjeto, derechos, limite, senales};

use super::espera::{ColaEspera, Interrumpible};
use super::proceso::Proceso;
use crate::avisos::CanalesExcepcion;
use crate::objetos::{self, Objeto, Senales};
use crate::sinc::Candado;

/// Niveles máximos del árbol de grupos (el raíz es el nivel 1).
pub const PROFUNDIDAD_MAXIMA: u8 = 8;
/// Periodo de la cuota de CPU.
pub const PERIODO_CUOTA_NS: u64 = 100_000_000;
/// Peso por omisión de un grupo.
pub const PESO_POR_OMISION: u64 = 1024;
/// Rango del peso de un grupo.
pub const PESO_MINIMO_GRUPO: u64 = 1;
pub const PESO_MAXIMO_GRUPO: u64 = 10_000;
/// Cuota máxima: todas las CPU posibles.
pub const CUOTA_MAXIMA_PERMIL: u64 = crate::cpu::MAX_CPUS as u64 * 1000;

const SIN_LIMITE: u64 = u64::MAX;

/// Derechos de una manija nueva de grupo.
const DERECHOS_GRUPO: u32 = derechos::DUPLICAR
    | derechos::TRANSFERIR
    | derechos::ESPERAR
    | derechos::LEER_PROPIEDADES
    | derechos::ESCRIBIR_PROPIEDADES
    | derechos::ADMINISTRAR;

struct Cuota {
    inicio_ns: u64,
    consumido_ns: u64,
    /// Ya se contó la limitación de este periodo.
    contada: bool,
}

pub struct Grupo {
    id: u64,
    padre: Option<Arc<Grupo>>,
    profundidad: u8,
    senales: Senales,
    canales: CanalesExcepcion,

    memoria_blando: AtomicU64,
    memoria_duro: AtomicU64,
    max_hilos: AtomicU64,
    max_manijas: AtomicU64,
    max_procesos: AtomicU64,
    cuota_permil: AtomicU64,
    peso: AtomicU64,

    memoria: AtomicU64,
    memoria_maxima: AtomicU64,
    /// Bytes de páginas anónimas que están en un respaldo.
    guardada: AtomicU64,
    hilos: AtomicU64,
    manijas: AtomicU64,
    procesos: AtomicU64,
    tiempo_cpu_ns: AtomicU64,
    limitaciones: AtomicU64,

    cuota: Candado<Cuota>,
    /// Instante (ns) hasta el que el grupo está limitado; 0 si no lo está.
    limitado_hasta: AtomicI64,
    espera_cuota: ColaEspera,

    hijos: Candado<Vec<Weak<Grupo>>>,
    lista_procesos: Candado<Vec<Weak<Proceso>>>,
    terminado: AtomicBool,
    codigo_terminacion: AtomicI64,
}

impl Grupo {
    fn construir(padre: Option<Arc<Grupo>>, profundidad: u8) -> Grupo {
        Grupo {
            id: objetos::nuevo_id(),
            padre,
            profundidad,
            senales: Senales::new(0),
            canales: CanalesExcepcion::nuevo(),
            memoria_blando: AtomicU64::new(SIN_LIMITE),
            memoria_duro: AtomicU64::new(SIN_LIMITE),
            max_hilos: AtomicU64::new(SIN_LIMITE),
            max_manijas: AtomicU64::new(SIN_LIMITE),
            max_procesos: AtomicU64::new(SIN_LIMITE),
            cuota_permil: AtomicU64::new(0),
            peso: AtomicU64::new(PESO_POR_OMISION),
            memoria: AtomicU64::new(0),
            memoria_maxima: AtomicU64::new(0),
            guardada: AtomicU64::new(0),
            hilos: AtomicU64::new(0),
            manijas: AtomicU64::new(0),
            procesos: AtomicU64::new(0),
            tiempo_cpu_ns: AtomicU64::new(0),
            limitaciones: AtomicU64::new(0),
            cuota: Candado::new(Cuota { inicio_ns: 0, consumido_ns: 0, contada: false }),
            limitado_hasta: AtomicI64::new(0),
            espera_cuota: ColaEspera::nueva(),
            hijos: Candado::new(Vec::new()),
            lista_procesos: Candado::new(Vec::new()),
            terminado: AtomicBool::new(false),
            codigo_terminacion: AtomicI64::new(0),
        }
    }

    /// Grupo raíz (lo crea `tareas::iniciar`).
    pub(super) fn raiz() -> Arc<Grupo> {
        Arc::new(Grupo::construir(None, 1))
    }

    /// Grupo hijo de `padre`.
    pub fn nuevo(padre: &Arc<Grupo>) -> Result<Arc<Grupo>, Error> {
        if padre.profundidad >= PROFUNDIDAD_MAXIMA {
            return Err(Error::FueraDeRango);
        }
        if padre.terminado.load(Ordering::Acquire) {
            return Err(Error::EstadoIncorrecto);
        }
        let grupo = Arc::new(Grupo::construir(Some(padre.clone()), padre.profundidad + 1));
        let mut hijos = padre.hijos.lock();
        hijos.retain(|h| h.strong_count() > 0);
        hijos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        hijos.push(Arc::downgrade(&grupo));
        Ok(grupo)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn padre(&self) -> Option<&Arc<Grupo>> {
        self.padre.as_ref()
    }

    pub fn senales(&self) -> &Senales {
        &self.senales
    }

    pub fn canales_excepcion(&self) -> &CanalesExcepcion {
        &self.canales
    }

    /// Este grupo y sus ancestros, de adentro hacia afuera.
    pub fn cadena(&self) -> impl Iterator<Item = &Grupo> {
        let mut siguiente = Some(self);
        core::iter::from_fn(move || {
            let actual = siguiente?;
            siguiente = actual.padre.as_deref();
            Some(actual)
        })
    }

    // --- Memoria ------------------------------------------------------------

    /// Carga `bytes` de memoria a este grupo y a sus ancestros. Falla con
    /// `SinMemoria` (sin cargar nada) si alguno pasaría su límite duro.
    pub fn cargar_memoria(&self, bytes: u64) -> Result<(), Error> {
        if bytes == 0 {
            return Ok(());
        }
        let mut cargados = 0usize;
        let mut fallo = false;
        for g in self.cadena() {
            let anterior = g.memoria.fetch_add(bytes, Ordering::AcqRel);
            cargados += 1;
            let nuevo = anterior.saturating_add(bytes);
            if nuevo > g.memoria_duro.load(Ordering::Relaxed) || anterior.checked_add(bytes).is_none() {
                fallo = true;
                break;
            }
        }
        if fallo {
            for g in self.cadena().take(cargados) {
                g.memoria.fetch_sub(bytes, Ordering::AcqRel);
            }
            return Err(Error::SinMemoria);
        }
        self.anotar_carga();
        Ok(())
    }

    /// Después de cargar memoria: máximo visto y límite blando de la cadena.
    fn anotar_carga(&self) {
        for g in self.cadena() {
            let actual = g.memoria.load(Ordering::Relaxed);
            g.memoria_maxima.fetch_max(actual, Ordering::Relaxed);
            if actual > g.memoria_blando.load(Ordering::Relaxed) {
                g.senales.activar(senales::PRESION_MEMORIA);
            }
        }
    }

    /// Carga `bytes` aunque pasen el límite duro: es memoria que el grupo ya
    /// tenía y vuelve porque el respaldo que la guardaba se retira. Lo
    /// siguiente que pida el grupo sí choca con el límite.
    pub fn cargar_memoria_forzada(&self, bytes: u64) {
        for g in self.cadena() {
            g.memoria.fetch_add(bytes, Ordering::AcqRel);
        }
        self.anotar_carga();
    }

    /// El grupo más cercano de la cadena que no podría cargar `bytes` más.
    pub fn sin_lugar_para(self: &Arc<Self>, bytes: u64) -> Option<Arc<Grupo>> {
        let mut actual = Some(self);
        while let Some(g) = actual {
            if g.memoria().saturating_add(bytes) > g.limite_memoria_duro() {
                return Some(g.clone());
            }
            actual = g.padre.as_ref();
        }
        None
    }

    /// Cuenta `bytes` que pasaron a un respaldo.
    pub fn sumar_guardada(&self, bytes: u64) {
        if bytes != 0 {
            for g in self.cadena() {
                g.guardada.fetch_add(bytes, Ordering::Relaxed);
            }
        }
    }

    /// Descuenta `bytes` contados con `sumar_guardada`.
    pub fn restar_guardada(&self, bytes: u64) {
        if bytes != 0 {
            for g in self.cadena() {
                let anterior = g.guardada.fetch_sub(bytes, Ordering::Relaxed);
                assert!(anterior >= bytes, "tareas: se descontó de un grupo más memoria guardada que la contada");
            }
        }
    }

    /// Bytes del grupo (con sus descendientes) que están en un respaldo.
    pub fn memoria_guardada(&self) -> u64 {
        self.guardada.load(Ordering::Relaxed)
    }

    /// Descarga `bytes` de memoria cargados antes con `cargar_memoria`.
    pub fn descargar_memoria(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        for g in self.cadena() {
            let anterior = g.memoria.fetch_sub(bytes, Ordering::AcqRel);
            assert!(anterior >= bytes, "tareas: se descargó de un grupo más memoria que la cargada");
            if anterior - bytes <= g.memoria_blando.load(Ordering::Relaxed) {
                g.senales.limpiar(senales::PRESION_MEMORIA);
            }
        }
    }

    /// Bytes de memoria cargados a este grupo (con sus descendientes).
    pub fn memoria(&self) -> u64 {
        self.memoria.load(Ordering::Relaxed)
    }

    pub fn limite_memoria_blando(&self) -> u64 {
        self.memoria_blando.load(Ordering::Relaxed)
    }

    pub fn limite_memoria_duro(&self) -> u64 {
        self.memoria_duro.load(Ordering::Relaxed)
    }

    // --- Contadores con límite ---------------------------------------------

    fn cargar_contador(&self, cuenta: fn(&Grupo) -> (&AtomicU64, &AtomicU64), cantidad: u64) -> Result<(), Error> {
        if cantidad == 0 {
            return Ok(());
        }
        let mut cargados = 0usize;
        let mut fallo = false;
        for g in self.cadena() {
            let (valor, maximo) = cuenta(g);
            let anterior = valor.fetch_add(cantidad, Ordering::AcqRel);
            cargados += 1;
            if anterior.saturating_add(cantidad) > maximo.load(Ordering::Relaxed) {
                fallo = true;
                break;
            }
        }
        if fallo {
            for g in self.cadena().take(cargados) {
                cuenta(g).0.fetch_sub(cantidad, Ordering::AcqRel);
            }
            return Err(Error::SinRecursos);
        }
        Ok(())
    }

    fn descargar_contador(&self, cuenta: fn(&Grupo) -> (&AtomicU64, &AtomicU64), cantidad: u64) {
        for g in self.cadena() {
            let anterior = cuenta(g).0.fetch_sub(cantidad, Ordering::AcqRel);
            assert!(anterior >= cantidad, "tareas: se descargó de un grupo más de lo cargado");
        }
    }

    /// Carga manijas abiertas (lo llama `TablaManijas`).
    pub fn cargar_manijas(&self, cantidad: u64) -> Result<(), Error> {
        self.cargar_contador(|g| (&g.manijas, &g.max_manijas), cantidad)
    }

    pub fn descargar_manijas(&self, cantidad: u64) {
        self.descargar_contador(|g| (&g.manijas, &g.max_manijas), cantidad);
    }

    pub(super) fn cargar_hilo(&self) -> Result<(), Error> {
        self.cargar_contador(|g| (&g.hilos, &g.max_hilos), 1)
    }

    pub(super) fn descargar_hilo(&self) {
        self.descargar_contador(|g| (&g.hilos, &g.max_hilos), 1);
    }

    /// Agrega un proceso nuevo al grupo (cuenta y lista).
    pub(super) fn agregar_proceso(&self, proceso: &Arc<Proceso>) -> Result<(), Error> {
        if self.cadena().any(|g| g.terminado.load(Ordering::Acquire)) {
            return Err(Error::EstadoIncorrecto);
        }
        {
            let mut lista = self.lista_procesos.lock();
            lista.retain(|p| p.strong_count() > 0);
            lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            self.cargar_contador(|g| (&g.procesos, &g.max_procesos), 1)?;
            lista.push(Arc::downgrade(proceso));
        }
        Ok(())
    }

    /// Código de terminación si este grupo o un ancestro fue terminado (lo
    /// consulta un proceso recién dado de alta, por si la terminación llegó
    /// entre la comprobación y el alta).
    pub(super) fn codigo_si_terminado(&self) -> Option<i64> {
        self.cadena()
            .find(|g| g.terminado.load(Ordering::Acquire))
            .map(|g| g.codigo_terminacion.load(Ordering::Acquire))
    }

    /// Quita un proceso que terminó.
    pub(super) fn quitar_proceso(&self, proceso: &Proceso) {
        {
            let mut lista = self.lista_procesos.lock();
            lista.retain(|p| p.strong_count() > 0 && !core::ptr::eq(p.as_ptr(), proceso));
        }
        self.descargar_contador(|g| (&g.procesos, &g.max_procesos), 1);
        for g in self.cadena() {
            g.revisar_terminado();
        }
    }

    fn revisar_terminado(&self) {
        if self.terminado.load(Ordering::Acquire) && self.procesos.load(Ordering::Acquire) == 0 {
            self.senales.activar(senales::TERMINADO);
        }
    }

    // --- CPU ----------------------------------------------------------------

    /// Factor de peso de la cadena en punto fijo de 1024 (producto de
    /// `peso / 1024` de cada nivel).
    pub(super) fn factor_peso(&self) -> u64 {
        let mut factor: u64 = 1024;
        for g in self.cadena() {
            factor = (factor * g.peso.load(Ordering::Relaxed)) >> 10;
            factor = factor.clamp(1, 1 << 24);
        }
        factor
    }

    /// Cobra `delta_ns` de CPU a la cadena (lo llama el planificador con el
    /// candado de una cola tomado; la cuota usa un candado hoja).
    pub(super) fn cobrar_cpu(&self, delta_ns: u64, ahora_ns: u64) {
        for g in self.cadena() {
            g.tiempo_cpu_ns.fetch_add(delta_ns, Ordering::Relaxed);
            let permil = g.cuota_permil.load(Ordering::Relaxed);
            if permil == 0 {
                continue;
            }
            let disponible = permil.saturating_mul(PERIODO_CUOTA_NS / 1000);
            let mut cuota = g.cuota.lock();
            if ahora_ns >= cuota.inicio_ns.saturating_add(PERIODO_CUOTA_NS) {
                cuota.inicio_ns = ahora_ns;
                cuota.consumido_ns = 0;
                cuota.contada = false;
            }
            cuota.consumido_ns = cuota.consumido_ns.saturating_add(delta_ns);
            if cuota.consumido_ns >= disponible {
                let fin = cuota.inicio_ns.saturating_add(PERIODO_CUOTA_NS);
                g.limitado_hasta.store(i64::try_from(fin).unwrap_or(i64::MAX), Ordering::Release);
                if !cuota.contada {
                    cuota.contada = true;
                    g.limitaciones.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    /// Ns de cuota que le quedan a la cadena en el periodo, si alguna tiene.
    pub(super) fn cuota_restante(&self, ahora_ns: u64) -> Option<u64> {
        let mut restante: Option<u64> = None;
        for g in self.cadena() {
            let permil = g.cuota_permil.load(Ordering::Relaxed);
            if permil == 0 {
                continue;
            }
            let disponible = permil.saturating_mul(PERIODO_CUOTA_NS / 1000);
            let cuota = g.cuota.lock();
            let r = if ahora_ns >= cuota.inicio_ns.saturating_add(PERIODO_CUOTA_NS) {
                disponible
            } else {
                disponible.saturating_sub(cuota.consumido_ns)
            };
            restante = Some(restante.map_or(r, |x| x.min(r)));
        }
        restante
    }

    /// Grupo de la cadena que la limita ahora por su cuota (el que más
    /// tarda en liberarse) y hasta cuándo.
    fn limitante(&self, ahora: i64) -> Option<(&Grupo, i64)> {
        self.cadena()
            .map(|g| (g, g.limitado_hasta.load(Ordering::Acquire)))
            .filter(|&(_, hasta)| hasta > ahora)
            .max_by_key(|&(_, hasta)| hasta)
    }

    /// Indica si la cadena está limitada por su cuota en `ahora`.
    pub(crate) fn limitado(&self, ahora: i64) -> bool {
        self.limitante(ahora).is_some()
    }

    /// `limitado` en este instante. Solo lee el reloj si algún grupo de la
    /// cadena se quedó alguna vez sin cuota: corre en cada vuelta a usuario.
    pub(crate) fn limitado_ahora(&self) -> bool {
        self.cadena().any(|g| g.limitado_hasta.load(Ordering::Acquire) != 0)
            && self.limitado(crate::reloj::monotonico())
    }

    /// Detiene al hilo actual hasta que la cuota de su cadena vuelva a
    /// alcanzar (o se quite). Solo se interrumpe por terminación.
    pub(crate) fn esperar_cuota(&self) {
        loop {
            let ahora = crate::reloj::monotonico();
            let Some((grupo, hasta)) = self.limitante(ahora) else {
                return;
            };
            let resultado = grupo.espera_cuota.esperar_mientras(
                || grupo.limitado_hasta.load(Ordering::Acquire) > crate::reloj::monotonico(),
                hasta,
                Interrumpible::SoloTerminar,
            );
            match resultado {
                Ok(()) | Err(Error::PlazoVencido) => {}
                Err(_) => return,
            }
        }
    }

    // --- Límites --------------------------------------------------------------

    /// Fija un límite (`comun::llamadas::limite`). `u64::MAX` quita el límite
    /// de memoria, hilos, manijas y procesos; 0 quita la cuota de CPU.
    pub fn fijar_limite(&self, cual: u32, valor: u64) -> Result<(), Error> {
        match cual {
            limite::MEMORIA_BLANDO => {
                self.memoria_blando.store(valor, Ordering::Relaxed);
                if self.memoria() > valor {
                    self.senales.activar(senales::PRESION_MEMORIA);
                } else {
                    self.senales.limpiar(senales::PRESION_MEMORIA);
                }
            }
            limite::MEMORIA_DURO => self.memoria_duro.store(valor, Ordering::Relaxed),
            limite::HILOS => self.max_hilos.store(valor, Ordering::Relaxed),
            limite::MANIJAS => self.max_manijas.store(valor, Ordering::Relaxed),
            limite::PROCESOS => self.max_procesos.store(valor, Ordering::Relaxed),
            limite::CPU_CUOTA => {
                if valor > CUOTA_MAXIMA_PERMIL {
                    return Err(Error::FueraDeRango);
                }
                self.cuota_permil.store(valor, Ordering::Relaxed);
                if valor == 0 {
                    self.limitado_hasta.store(0, Ordering::Release);
                    self.espera_cuota.despertar_todos();
                }
            }
            limite::CPU_PESO => {
                if !(PESO_MINIMO_GRUPO..=PESO_MAXIMO_GRUPO).contains(&valor) {
                    return Err(Error::FueraDeRango);
                }
                self.peso.store(valor, Ordering::Relaxed);
                self.recalcular_pesos();
            }
            _ => return Err(Error::ArgumentoInvalido),
        }
        Ok(())
    }

    /// Vuelve a calcular la prioridad de todos los hilos de este grupo y sus
    /// descendientes (cambió un peso de la cadena).
    fn recalcular_pesos(&self) {
        for proceso in self.procesos_vivos() {
            // Orden: lista de hilos del proceso → `planif` → colas.
            proceso.para_cada_hilo(|hilo| super::planificador::recalcular(hilo));
        }
        for hijo in self.hijos_vivos() {
            hijo.recalcular_pesos();
        }
    }

    fn procesos_vivos(&self) -> Vec<Arc<Proceso>> {
        let lista = self.lista_procesos.lock();
        let mut vivos = Vec::new();
        if vivos.try_reserve(lista.len()).is_err() {
            return vivos;
        }
        vivos.extend(lista.iter().filter_map(Weak::upgrade));
        vivos
    }

    /// Los grupos hijos vivos, sin esperar ningún candado: si el de la lista
    /// de hijos está tomado, `DebeEsperar` (quien llama puede volver a pedirlo).
    pub fn hijos_sin_esperar(&self) -> Result<Vec<Arc<Grupo>>, Error> {
        super::copiar_sin_esperar(&self.hijos, |l| l.len(), |l, copia| copia.extend(l.iter().filter_map(Weak::upgrade)))
    }

    /// Los procesos vivos de este grupo (no los de sus descendientes), sin
    /// esperar ningún candado: si el de la lista de procesos está tomado,
    /// `DebeEsperar`.
    pub fn procesos_sin_esperar(&self) -> Result<Vec<Arc<Proceso>>, Error> {
        super::copiar_sin_esperar(&self.lista_procesos, |l| l.len(), |l, copia| copia.extend(l.iter().filter_map(Weak::upgrade)))
    }

    /// Manijas abiertas cargadas a este grupo (con las de sus descendientes).
    pub fn manijas_abiertas(&self) -> u64 {
        self.manijas.load(Ordering::Relaxed)
    }

    /// Se pidió terminar este grupo (o ya terminó): no acepta procesos nuevos.
    pub fn esta_terminado(&self) -> bool {
        self.terminado.load(Ordering::Acquire)
    }

    fn hijos_vivos(&self) -> Vec<Arc<Grupo>> {
        let lista = self.hijos.lock();
        let mut vivos = Vec::new();
        if vivos.try_reserve(lista.len()).is_err() {
            return vivos;
        }
        vivos.extend(lista.iter().filter_map(Weak::upgrade));
        vivos
    }

    /// Todos los procesos vivos del grupo y de sus descendientes, para
    /// recorrer toda la máquina (congelar para hibernar). Sin memoria para
    /// las listas devuelve `SinMemoria`: nunca una lista incompleta.
    pub fn procesos_de_todo(self: &Arc<Self>) -> Result<Vec<Arc<Proceso>>, Error> {
        let mut resultado: Vec<Arc<Proceso>> = Vec::new();
        let mut pendientes: Vec<Arc<Grupo>> = Vec::new();
        pendientes.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        pendientes.push(self.clone());
        while let Some(g) = pendientes.pop() {
            {
                let lista = g.lista_procesos.lock();
                resultado.try_reserve(lista.len()).map_err(|_| Error::SinMemoria)?;
                resultado.extend(lista.iter().filter_map(Weak::upgrade));
            }
            let hijos = g.hijos.lock();
            pendientes.try_reserve(hijos.len()).map_err(|_| Error::SinMemoria)?;
            pendientes.extend(hijos.iter().filter_map(Weak::upgrade));
        }
        Ok(resultado)
    }

    /// Termina todos los procesos del grupo y de sus descendientes; desde
    /// ahora no acepta procesos nuevos.
    pub fn terminar(&self, codigo: i64) {
        if !self.terminado.load(Ordering::Acquire) {
            self.codigo_terminacion.store(codigo, Ordering::Release);
        }
        self.terminado.store(true, Ordering::Release);
        for proceso in self.procesos_vivos() {
            proceso.terminar(codigo);
            super::planificador::punto_de_preferencia();
        }
        for hijo in self.hijos_vivos() {
            hijo.terminar(codigo);
        }
        self.revisar_terminado();
    }

    pub fn info(&self) -> InfoGrupo {
        InfoGrupo {
            id: self.id,
            procesos: u32::try_from(self.procesos.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
            hilos: u32::try_from(self.hilos.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
            memoria: self.memoria(),
            memoria_maxima: self.memoria_maxima.load(Ordering::Relaxed),
            tiempo_cpu_ns: self.tiempo_cpu_ns.load(Ordering::Relaxed),
            limitaciones_cpu: self.limitaciones.load(Ordering::Relaxed),
        }
    }
}

impl Objeto for Grupo {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Grupo
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.padre.as_ref().map_or(0, |p| p.id)
    }

    fn derechos_por_defecto(&self) -> u32 {
        DERECHOS_GRUPO
    }
}
