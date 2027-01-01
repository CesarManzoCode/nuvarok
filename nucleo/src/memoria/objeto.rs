//! Objetos de memoria (estilo VMO, I-009 sección 6).
//!
//! Un `ObjetoMemoria` es un conjunto de páginas con tamaño, independiente de
//! dónde se mapea. Clases:
//! - **Anónima:** páginas en cero por demanda. Puede ser hija copia al
//!   escribir de otra. Sus páginas frías pueden salir a un respaldo (ver
//!   `respaldo`, que cuenta la vida de una página guardada).
//! - **Paginada:** el contenido lo provee un `Paginador` de modo usuario
//!   (peticiones por un puerto; ver `paginador`).
//! - **Física:** un rango físico fijo (MMIO o framebuffer), con su caché.
//! - **Contigua:** marcos físicamente contiguos para DMA, reservados al crear.
//! - **Rebanada:** una vista de un rango de otra (comparte sus páginas).
//!
//! # Páginas
//! Las páginas de las clases anónima y paginada viven en un `ArbolPaginas`
//! indexado por número de página (ver `arbol` por qué no un `BTreeMap`). Cada
//! entrada lleva el marco y el estado de la página (`entrada::*`). Los marcos
//! están en estado `ObjetoMemoria`; `Marco::referencias` cuenta cuántos
//! objetos tienen el marco en su árbol (más de uno solo con copia al
//! escribir), `Marco::dueno` apunta al objeto que lo creó o se lo apropió y
//! `Marco::desplazamiento` es su página dentro de ese objeto.
//!
//! # Copia al escribir sin cadenas de sombra
//! Clonar copia al escribir reparte los marcos presentes: padre e hijo marcan
//! la entrada `COPIAR` y el marco suma una referencia; los mapeos del padre
//! pasan a solo lectura. Al escribir en una entrada `COPIAR`: si el marco
//! tiene una sola referencia, el objeto se lo apropia (sin copiar); si no, lo
//! copia. No hay cadenas: un hijo solo apunta a un padre cuando el padre es
//! paginado (sus páginas ausentes vienen del paginador), y ese padre es
//! siempre la raíz paginada (un clon de un clon apunta directo a ella). Las
//! páginas fijadas no se comparten: el clon recibe una copia.
//!
//! # Mapeos
//! Cada objeto raíz guarda la lista de sus mapeos (zona, región y rango) para
//! quitar o restringir las entradas de las tablas cuando una página cambia de
//! marco, se descarta, se recupera o pasa a copia al escribir.
//!
//! # Orden de candados
//! región (`Zona::regiones`) → objeto hijo → objeto padre (raíz paginada) →
//! registro de objetos con páginas guardadas → tablas de una zona
//! (`Zona::tablas`) → candados giratorios (central del respaldo, listas de
//! recuperación, puerto, grupo, memoria física). Nunca se copia memoria de
//! usuario ni se espera al paginador o a un respaldo con el cerrojo de un
//! objeto tomado, y nunca se recupera memoria (que toma cerrojos de otros
//! objetos) con uno tomado.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Cache, Error, PLAZO_INFINITO, Paquete, TipoObjeto, derechos, paquete};

use super::arbol::{ArbolPaginas, MAX_PAGINAS};
use super::espacio::{AccionTablas, Zona};
use super::fisica::{self, EstadoMarco};
use super::nodos::{self, Politica, PoliticaAtomica};
use super::paginador::Paginador;
use super::presion::Entrada;
use super::respaldo::{Lugar, Paciencia, SinCarga};
use super::{DirFisica, PAGINA, PAGINA_USIZE, esta_en_mapa_directo, fisica_a_virtual, presion, respaldo, toca_mapa_directo};
use crate::objetos::{Objeto, Puerto, Senales};
use crate::sinc::{Cerrojo, Una};
use crate::tareas::Grupo;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Bits de una entrada del árbol de páginas de un objeto.
pub(super) mod entrada {
    /// Hay un marco (bits de `DIRECCION`).
    pub const PRESENTE: u64 = 1 << 0;
    /// El marco se comparte con otro objeto: escribir exige apropiarlo o copiarlo.
    pub const COPIAR: u64 = 1 << 1;
    /// Paginada: modificada desde la última escritura de vuelta.
    pub const SUCIA: u64 = 1 << 2;
    /// Paginada: informada en `ConsultarSucias`; se mapea sin escritura hasta `Escrito`.
    pub const ESCRIBIENDO: u64 = 1 << 3;
    /// Paginada: pedida al paginador, todavía sin marco. Con `GUARDADA`:
    /// pedida al respaldo (el marco donde llega ya está cargado al grupo).
    pub const PEDIDA: u64 = 1 << 4;
    /// Bloqueada con `OperacionMemoria::Bloquear` (suma una fijación al marco).
    pub const BLOQUEADA: u64 = 1 << 5;
    /// El paginador falló el rango (`Fallar`), o una anónima no se pudo traer
    /// de su respaldo; el error va en `ERROR`.
    pub const FALLIDA: u64 = 1 << 6;
    /// Código de `Error` de una página `FALLIDA`.
    pub const ERROR: u64 = 0xff << 52;
    pub const DESPLAZAMIENTO_ERROR: u32 = 52;
    /// Anónima con `PRESENTE`: fuera de todas las tablas mientras un respaldo
    /// la guarda; el número del vuelo va en `VUELO`. Usarla lo quita.
    pub const GUARDANDO: u64 = 1 << 7;
    /// Anónima sin marco: su contenido está en un respaldo, en el `Lugar` que
    /// dicen los bits de `DIRECCION`.
    pub const GUARDADA: u64 = 1 << 8;
    /// Paginada, con `PEDIDA`: nadie la tocó, se pidió por adelantado. Si el
    /// paginador falla el rango vuelve a estar ausente, y quien la toque la pide.
    pub const ADELANTADA: u64 = 1 << 9;
    /// Número del vuelo de una página `GUARDANDO`.
    pub const VUELO: u64 = 0xfff << 52;
    pub const DESPLAZAMIENTO_VUELO: u32 = 52;
    /// Dirección del marco.
    pub const DIRECCION: u64 = 0x000f_ffff_ffff_f000;
}

use entrada::{ADELANTADA, BLOQUEADA, COPIAR, DIRECCION, ESCRIBIENDO, FALLIDA, GUARDADA, GUARDANDO, PEDIDA, PRESENTE, SUCIA, VUELO};

/// Páginas de cada pedido al paginador (lectura adelantada).
const RAFAGA_PAGINADOR: u64 = 16;
/// Páginas que se piden como mucho en un fallo, en pedidos de
/// `RAFAGA_PAGINADOR`, cuando los fallos van en secuencia.
const VENTANA_PAGINADOR: u64 = 64;
/// Páginas de la ventana alineada que un fallo puede dejar instalada (ver
/// `ObjetoMemoria::resolver_e_instalar`).
pub(super) const VECINAS: u64 = 16;
/// Páginas entre dos puntos de preferencia en operaciones largas.
const PAGINAS_POR_TRAMO: u64 = 64;

/// Punto de preferencia, solo si se puede ceder (interrupciones habilitadas).
pub(super) fn preferencia() {
    if crate::cpu::registros::interrupciones_habilitadas() {
        crate::tareas::planificador::punto_de_preferencia();
    }
}

/// Exclusión del respaldo del proceso actual, para la memoria que crea.
fn exclusion_actual() -> Option<Arc<AtomicBool>> {
    crate::tareas::proceso_actual().map(|p| p.espacio().exclusion().clone())
}

/// Grupo del proceso actual, al que se carga la memoria de lo que crea.
pub(super) fn grupo_actual() -> Option<Arc<Grupo>> {
    crate::tareas::proceso_actual().map(|p| p.grupo().clone())
}

// ---------------------------------------------------------------------------
// Marcos
// ---------------------------------------------------------------------------

fn marco_de(dir: DirFisica) -> &'static fisica::Marco {
    fisica::marco(dir).unwrap_or_else(|| panic!("memoria: {dir:?} en un objeto de memoria no es RAM administrada"))
}

/// Reserva un marco para un objeto (sin contenido definido), en estado `ObjetoMemoria`.
fn reservar_marco(emergencia: bool) -> Result<DirFisica, Error> {
    let dir = if emergencia { fisica::reservar_pagina_emergencia() } else { fisica::reservar_pagina() };
    marcar_de_objeto(dir)
}

/// Como `reservar_marco`, del nodo que digan la política del objeto o, si no
/// tiene, la del hilo que la pide. `turno`: qué página es, para repartir las
/// intercaladas.
fn reservar_marco_con(politica: &PoliticaAtomica, turno: u64, emergencia: bool) -> Result<DirFisica, Error> {
    if !nodos::varios() {
        return reservar_marco(emergencia);
    }
    let mut elegida = politica.leer();
    if elegida == Politica::Cercana {
        elegida = crate::tareas::politica_de_memoria();
    }
    match fisica::reservar_pagina_con(elegida, turno) {
        // La reserva de emergencia no mira nodos: es para poder avanzar.
        Err(_) if emergencia => reservar_marco(true),
        dir => marcar_de_objeto(dir),
    }
}

fn marcar_de_objeto(dir: Result<DirFisica, Error>) -> Result<DirFisica, Error> {
    let dir = dir.inspect_err(|_| presion::despertar())?;
    fisica::cambiar_estado(dir, 1, EstadoMarco::ObjetoMemoria);
    Ok(dir)
}

fn llenar_cero(dir: DirFisica) {
    // SEGURIDAD: `dir` es un marco de RAM del mapa directo, recién reservado
    // por quien llama o del árbol de un objeto cuyo cerrojo está tomado (una
    // página fijada que se limpia); ninguna referencia de Rust apunta a su
    // contenido, y lo que un programa o un aparato lean a la vez no es
    // memoria del núcleo.
    unsafe { core::ptr::write_bytes(fisica_a_virtual(dir), 0, PAGINA_USIZE) };
}

fn copiar_marco(destino: DirFisica, origen: DirFisica) {
    // SEGURIDAD: los dos son marcos de RAM del mapa directo, distintos; el
    // destino es nuevo y nadie más lo ve; el origen está vivo (lo tiene un
    // árbol cuyo cerrojo está tomado) y solo se lee.
    unsafe { core::ptr::copy_nonoverlapping(fisica_a_virtual(origen), fisica_a_virtual(destino), PAGINA_USIZE) };
}

/// Devuelve un marco de objeto al asignador. Nadie lo tiene en su árbol ni
/// en las tablas (los mapeos ya se quitaron y vaciaron) y no está en ninguna lista.
fn liberar_marco(dir: DirFisica) {
    let marco = marco_de(dir);
    assert!(
        marco.banderas().load(Ordering::Acquire) & fisica::banderas::EN_LISTA == 0,
        "memoria: se liberó el marco {dir:?} de un objeto mientras seguía en una lista de recuperación"
    );
    fisica::liberar_pagina(dir);
}

/// Suelta una referencia a un marco; el que queda sin ninguna se libera.
pub(super) fn soltar_marco(dir: DirFisica) {
    if marco_de(dir).soltar_referencia() == 0 {
        liberar_marco(dir);
    }
}

fn entrada_fallida(error: Error) -> u64 {
    FALLIDA | ((error as i64 as u64) << entrada::DESPLAZAMIENTO_ERROR)
}

fn error_de(e: u64) -> Error {
    let codigo = ((e & entrada::ERROR) >> entrada::DESPLAZAMIENTO_ERROR) as i64;
    Error::desde_codigo(-codigo).unwrap_or(Error::Hardware)
}

/// Página física de solo lectura llena de ceros: se mapea para lecturas de
/// páginas anónimas ausentes, así leer no gasta memoria.
static PAGINA_CERO: AtomicU64 = AtomicU64::new(0);

pub(super) fn pagina_cero() -> Result<DirFisica, Error> {
    let actual = PAGINA_CERO.load(Ordering::Acquire);
    if actual != 0 {
        return Ok(DirFisica(actual));
    }
    let nueva = fisica::reservar_pagina_cero()?;
    match PAGINA_CERO.compare_exchange(0, nueva.0, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Ok(nueva),
        Err(otra) => {
            fisica::liberar_pagina(nueva);
            Ok(DirFisica(otra))
        }
    }
}

fn es_pagina_cero(dir: DirFisica) -> bool {
    dir.0 != 0 && dir.0 == PAGINA_CERO.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Tipos
// ---------------------------------------------------------------------------

/// Clase de un objeto de memoria (no cambia en su vida).
enum Clase {
    Anonima,
    Paginada(Paginado),
    Fisica { base: DirFisica, paginas: u64, solo_lectura: bool },
    Contigua { base: DirFisica, paginas: u64 },
    Rebanada { raiz: Arc<ObjetoMemoria>, base: u64, paginas: u64 },
}

/// Datos fijos de una memoria paginada.
struct Paginado {
    paginador: Arc<Paginador>,
    puerto: Arc<Puerto>,
    clave: u64,
}

/// Un mapeo de un objeto raíz en una zona de un espacio.
pub(super) struct Mapeo {
    pub(super) zona: Weak<Zona>,
    pub(super) id_region: u64,
    /// Dirección virtual donde está `pagina`.
    pub(super) inicio: u64,
    /// Primera página del objeto que cubre.
    pub(super) pagina: u64,
    pub(super) paginas: u64,
}

/// Estado mutable de un objeto, bajo su cerrojo.
struct Estado {
    paginas: ArbolPaginas,
    /// Bytes (múltiplo de página).
    tamano: u64,
    cache: Cache,
    mapeos: Vec<Mapeo>,
    /// Raíz paginada y página base, si este objeto es clon de una memoria paginada.
    padre: Option<(Arc<ObjetoMemoria>, u64)>,
    /// Páginas con `BLOQUEADA`.
    bloqueadas: u64,
    /// Páginas fijadas por `Fijacion` vivas.
    fijadas: u64,
    /// Bytes cargados al grupo.
    cargado: u64,
    /// Páginas con `GUARDADA`.
    guardadas: u64,
    /// Alguna vez se mapeó la página cero para este objeto.
    cero_mapeada: bool,
    /// Paginada: página donde terminó lo último que se pidió, y cuántas se
    /// pidieron. Un fallo justo ahí es una lectura en secuencia.
    fin_pedido: u64,
    ventana_pedido: u64,
}

impl Estado {
    fn nuevo(paginas: u64, cache: Cache) -> Estado {
        Estado {
            paginas: ArbolPaginas::nuevo(paginas),
            tamano: paginas * PAGINA,
            cache,
            mapeos: Vec::new(),
            padre: None,
            bloqueadas: 0,
            fijadas: 0,
            cargado: 0,
            guardadas: 0,
            cero_mapeada: false,
            fin_pedido: 0,
            ventana_pedido: 0,
        }
    }
}

/// Tipo de acceso a una página.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Acceso {
    Leer,
    Escribir,
}

/// Página resuelta: el marco y si se puede mapear con escritura sin volver a fallar.
#[derive(Clone, Copy)]
pub(super) struct PaginaLista {
    pub(super) fisica: DirFisica,
    pub(super) escribible: bool,
}

/// Qué hay que esperar para volver a intentar una página.
pub(super) enum Espera {
    /// Que a esa memoria le lleguen páginas (de su paginador o de un respaldo)
    /// después de la generación dada.
    Paginas(Arc<ObjetoMemoria>, u64),
    /// Que termine un pedido a un respaldo (la tabla está llena) después del
    /// avance dado.
    Vuelo(u64),
}

impl Espera {
    /// Espera sin cerrojos. La del paginador siempre se interrumpe con un
    /// aviso. La del respaldo, solo si fue un acceso del programa
    /// (`de_usuario`), que se repite solo: una llamada a medias sobre memoria
    /// normal del programa no tiene por qué fallar porque llegó un aviso, así
    /// que ahí solo la corta la terminación.
    pub(super) fn esperar(self, de_usuario: bool) -> Result<(), Error> {
        let modo = |siempre: bool| if siempre || de_usuario { Interrumpible::Si } else { Interrumpible::SoloTerminar };
        match self {
            Espera::Paginas(objeto, generacion) => objeto.esperar_paginas(generacion, modo(objeto.es_paginada())),
            Espera::Vuelo(visto) => respaldo::esperar_avance(visto, PLAZO_INFINITO, modo(false)),
        }
    }
}

/// Por qué no se pudo resolver una página.
pub(super) enum Falta {
    /// Hay que esperar y volver a intentar.
    Esperar(Espera),
    /// No hubo memoria (o el grupo llegó a su límite duro).
    Memoria(Error),
    /// La página está fuera del tamaño del objeto.
    Fuera,
    /// El paginador o el respaldo no pudo proveerla.
    Paginador(Error),
}

/// Por qué un recorrido suelta el cerrojo a medio camino.
enum Pausa {
    Esperar(Espera),
    Memoria(Error),
}

impl Falta {
    /// Error para una operación del núcleo (no para un fallo de página).
    fn como_error(&self) -> Error {
        match self {
            Falta::Esperar(_) => Error::DebeEsperar,
            Falta::Memoria(e) | Falta::Paginador(e) => *e,
            Falta::Fuera => Error::FueraDeRango,
        }
    }
}

/// Resultado de compartir una página de una raíz paginada con un hijo.
enum Compartido {
    /// El marco de la raíz, con una referencia ya sumada para el hijo.
    Marco(DirFisica),
    /// Marco nuevo con una copia (la página de la raíz estaba fijada).
    Copia(DirFisica),
    /// La raíz no llega a esa página: el hijo la ve en cero.
    Ausente,
}

/// Qué hacer con las páginas fijadas al quitar un rango.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fijadas {
    Fallar,
    PonerCero,
}

/// Resultado de intentar recuperar una página (para `presion`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Recuperacion {
    Recuperada,
    /// Usada o no recuperable ahora: pasa a la lista activa.
    Activa,
    /// El marco ya no es de este objeto: sale de las listas.
    Ajena,
}

/// Resultado de intentar sacar una página anónima a un respaldo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Salida {
    /// Empezó a guardarse.
    Pedida,
    /// Se usó desde la última mirada.
    EnUso,
    /// No puede salir ahora: fijada, bloqueada, compartida, de un proceso
    /// excluido, o ya no es de este objeto.
    NoSale,
    /// No hay respaldo, ranura o vuelo para ella.
    SinLugar,
}

/// Registro de un mapeo vivo: mientras exista, la memoria cuenta ese mapeo
/// (para `PAGINADOR_CERRADA`). Lo guarda la región.
pub(super) struct RegistroMapeo {
    raiz: Arc<ObjetoMemoria>,
    id: u64,
}

impl RegistroMapeo {
    pub(super) fn raiz(&self) -> &Arc<ObjetoMemoria> {
        &self.raiz
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for RegistroMapeo {
    fn drop(&mut self) {
        // Sin cerrojos: puede soltarse dentro de la destrucción de una zona,
        // con el cerrojo de otro objeto tomado. La entrada de `mapeos` que
        // quede apunta a una zona muerta y se limpia sola.
        self.raiz.mapeos_vivos.fetch_sub(1, Ordering::AcqRel);
        self.raiz.revisar_cerrada();
    }
}

/// Páginas fijadas para DMA. Mientras exista, sus marcos no se recuperan, no
/// se mueven ni se copian al escribir. Se sueltan al soltarla.
pub struct Fijacion {
    objeto: Arc<ObjetoMemoria>,
    paginas: Vec<DirFisica>,
}

impl Fijacion {
    /// Dirección física de cada página fijada, en orden.
    pub fn paginas(&self) -> &[DirFisica] {
        &self.paginas
    }

    pub fn objeto(&self) -> &Arc<ObjetoMemoria> {
        &self.objeto
    }
}

impl Drop for Fijacion {
    fn drop(&mut self) {
        let mut est = self.objeto.estado.lock();
        if self.objeto.marcos_propios() {
            for &dir in &self.paginas {
                if let Some(marco) = fisica::marco(dir) {
                    marco.soltar_fijacion();
                }
            }
        }
        est.fijadas -= self.paginas.len() as u64;
    }
}

// ---------------------------------------------------------------------------
// ObjetoMemoria
// ---------------------------------------------------------------------------

static SIGUIENTE_MAPEO: AtomicU64 = AtomicU64::new(1);

/// Objeto de memoria. Ver la documentación del módulo.
pub struct ObjetoMemoria {
    id: u64,
    senales: Senales,
    yo: Weak<ObjetoMemoria>,
    clase: Clase,
    redimensionable: bool,
    /// Grupo al que se carga la memoria (el del proceso que lo creó).
    grupo: Option<Arc<Grupo>>,
    estado: Cerrojo<Estado>,
    /// Copia de `Estado::tamano` para leer sin cerrojo.
    tamano: AtomicU64,
    /// Copia de `Estado::cache`.
    cache: AtomicU32,
    /// Identificador del objeto del que salió (clon o rebanada), 0 si ninguno.
    id_padre: u64,
    mapeos_vivos: AtomicU64,
    /// Clones y rebanadas que todavía dependen de esta raíz.
    dependientes: AtomicU64,
    sin_manijas: AtomicBool,
    cerrada_enviada: AtomicBool,
    /// Hilos que esperan páginas de esta memoria.
    cola: ColaEspera,
    /// Sube cada vez que llegan páginas, falla un rango o se cierra el paginador.
    generacion: AtomicU64,
    /// Sus páginas no salen a un respaldo (pila sombra). No se quita.
    no_sale: AtomicBool,
    /// Exclusión del proceso que la creó: su memoria no sale aunque no esté
    /// mapeada (`Espacio::exclusion`).
    exclusion: Option<Arc<AtomicBool>>,
    /// Ya está en el registro de `respaldo`.
    registrado: AtomicBool,
    /// Lo que el núcleo corre cuando el objeto desaparece (sin manijas,
    /// mapeos ni referencias del núcleo). Lo fija quien lo creó.
    al_desaparecer: Una<fn()>,
    /// De qué nodos de memoria salen sus páginas.
    politica: PoliticaAtomica,
}

fn cache_a_u32(cache: Cache) -> u32 {
    cache as u32
}

fn cache_de_u32(valor: u32) -> Cache {
    match valor {
        1 => Cache::SinCache,
        2 => Cache::CombinarEscrituras,
        3 => Cache::EscrituraDirecta,
        _ => Cache::Normal,
    }
}

/// Páginas que ocupan `bytes` (redondeo hacia arriba), con el límite de un objeto.
fn paginas_de(bytes: u64) -> Result<u64, Error> {
    let paginas = bytes.div_ceil(PAGINA);
    if paginas > MAX_PAGINAS {
        return Err(Error::FueraDeRango);
    }
    Ok(paginas)
}

impl ObjetoMemoria {
    fn construir(
        clase: Clase,
        paginas: u64,
        redimensionable: bool,
        cache: Cache,
        grupo: Option<Arc<Grupo>>,
        id_padre: u64,
        estado: Estado,
    ) -> Arc<ObjetoMemoria> {
        Self::construir_con(clase, paginas, redimensionable, cache, grupo, id_padre, estado, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn construir_con(
        clase: Clase,
        paginas: u64,
        redimensionable: bool,
        cache: Cache,
        grupo: Option<Arc<Grupo>>,
        id_padre: u64,
        estado: Estado,
        exclusion: Option<Arc<AtomicBool>>,
    ) -> Arc<ObjetoMemoria> {
        Arc::new_cyclic(|yo| ObjetoMemoria {
            id: crate::objetos::nuevo_id(),
            senales: Senales::new(0),
            yo: yo.clone(),
            clase,
            redimensionable,
            grupo,
            estado: Cerrojo::new(estado),
            tamano: AtomicU64::new(paginas * PAGINA),
            cache: AtomicU32::new(cache_a_u32(cache)),
            id_padre,
            mapeos_vivos: AtomicU64::new(0),
            dependientes: AtomicU64::new(0),
            sin_manijas: AtomicBool::new(false),
            cerrada_enviada: AtomicBool::new(false),
            cola: ColaEspera::nueva(),
            generacion: AtomicU64::new(0),
            no_sale: AtomicBool::new(false),
            exclusion,
            registrado: AtomicBool::new(false),
            al_desaparecer: Una::new(),
            politica: PoliticaAtomica::nueva(),
        })
    }

    /// Fija lo que el núcleo corre cuando este objeto desaparece: ya no le
    /// quedan manijas, mapeos ni referencias del núcleo. Una sola vez por
    /// objeto; `funcion` corre sin candados tomados de este objeto.
    pub fn al_desaparecer(&self, funcion: fn()) -> Result<(), Error> {
        self.al_desaparecer.iniciar(funcion).map_err(|_| Error::EstadoIncorrecto)
    }

    /// Memoria anónima de `tamano` bytes (redondeado a páginas), en cero por
    /// demanda, cargada al grupo del proceso actual.
    pub fn nueva_anonima(tamano: u64, redimensionable: bool) -> Result<Arc<ObjetoMemoria>, Error> {
        Self::nueva_anonima_con(tamano, redimensionable, grupo_actual(), exclusion_actual())
    }

    /// Como `nueva_anonima`, cargada a `grupo` (`None`: a ninguno). La usa
    /// quien arma memoria para otro proceso (`programas` con `ProcesoCargar`),
    /// para que la pague el grupo de ese proceso y no el de quien llama.
    pub fn nueva_anonima_de(
        tamano: u64,
        redimensionable: bool,
        grupo: Option<Arc<Grupo>>,
    ) -> Result<Arc<ObjetoMemoria>, Error> {
        Self::nueva_anonima_con(tamano, redimensionable, grupo, None)
    }

    fn nueva_anonima_con(
        tamano: u64,
        redimensionable: bool,
        grupo: Option<Arc<Grupo>>,
        exclusion: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<ObjetoMemoria>, Error> {
        let paginas = paginas_de(tamano)?;
        if let Some(g) = &grupo {
            presion::registrar_grupo(g)?;
        }
        let estado = Estado::nuevo(paginas, Cache::Normal);
        Ok(Self::construir_con(Clase::Anonima, paginas, redimensionable, Cache::Normal, grupo, 0, estado, exclusion))
    }

    /// Desde ahora sus páginas no salen a un respaldo (pila sombra: solo el
    /// procesador la escribe y un fallo a medio `call` no se puede demorar).
    pub(super) fn no_sacar(&self) {
        self.no_sale.store(true, Ordering::Release);
    }

    /// Memoria sobre el rango físico `[base, base + largo)` que no es RAM
    /// administrada (MMIO, framebuffer). Caché inicial: sin caché si no es
    /// RAM, normal si lo es. Para `MemoriaFisica` y la pieza de aparatos.
    ///
    /// Con `administrada` (protección `MEMORIA` levantada por el ancla) acepta
    /// también RAM administrada, si todo el rango está en el mapa directo: así
    /// `es_de_ram` vale para él y su caché no puede dejar de ser la normal. El
    /// objeto solo mira esos marcos: nunca los libera, los fija ni los carga a
    /// un grupo, y quien los tenga puede soltarlos y otro reusarlos.
    pub fn nueva_fisica(base: DirFisica, largo: u64, administrada: bool) -> Result<Arc<ObjetoMemoria>, Error> {
        if largo == 0 || !base.esta_alineada(PAGINA) {
            return Err(Error::ArgumentoInvalido);
        }
        let paginas = paginas_de(largo)?;
        let fin = base.sumar(paginas * PAGINA).ok_or(Error::FueraDeRango)?;
        if !DirFisica(fin.0 - 1).es_valida() {
            return Err(Error::FueraDeRango);
        }
        for p in 0..paginas {
            if p % (PAGINAS_POR_TRAMO * 64) == PAGINAS_POR_TRAMO * 64 - 1 {
                preferencia();
            }
            if fisica::marco(DirFisica(base.0 + p * PAGINA)).is_some() {
                if administrada && esta_en_mapa_directo(base, paginas * PAGINA) {
                    break;
                }
                crate::error!(
                    "memoria: se pidió memoria física sobre {:#x}..{:#x}, que incluye RAM administrada ({:#x})",
                    base.0,
                    fin.0,
                    base.0 + p * PAGINA
                );
                return Err(Error::ArgumentoInvalido);
            }
        }
        let cache = if toca_mapa_directo(base, paginas * PAGINA) { Cache::Normal } else { Cache::SinCache };
        Ok(Self::nueva_fisica_nucleo(base, paginas, cache, false))
    }

    /// Memoria física que arma el núcleo sobre marcos que sabe que no se
    /// reutilizan mientras exista (página de tiempo, datos retenidos del
    /// arranque). No comprueba si es RAM administrada.
    pub fn nueva_fisica_nucleo(base: DirFisica, paginas: u64, cache: Cache, solo_lectura: bool) -> Arc<ObjetoMemoria> {
        assert!(
            base.esta_alineada(PAGINA) && paginas > 0 && paginas <= MAX_PAGINAS,
            "memoria: memoria física del núcleo con base {base:?} y {paginas} páginas"
        );
        let mut estado = Estado::nuevo(0, cache);
        estado.tamano = paginas * PAGINA;
        Self::construir(Clase::Fisica { base, paginas, solo_lectura }, paginas, false, cache, None, 0, estado)
    }

    /// Memoria físicamente contigua de `largo` bytes, en cero, para DMA, en
    /// `zona` y por debajo de `tope` (`u64::MAX`: toda la zona).
    pub fn nueva_contigua(largo: u64, zona: fisica::Zona, tope: u64) -> Result<Arc<ObjetoMemoria>, Error> {
        if largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let paginas = paginas_de(largo)?;
        let cantidad = usize::try_from(paginas).map_err(|_| Error::FueraDeRango)?;
        let grupo = grupo_actual();
        if let Some(g) = &grupo {
            presion::registrar_grupo(g)?;
            g.cargar_memoria(paginas * PAGINA)?;
        }
        let base = match fisica::reservar_contiguas_bajo(cantidad, zona, PAGINA, tope) {
            Ok(b) => b,
            Err(e) => {
                if let Some(g) = &grupo {
                    g.descargar_memoria(paginas * PAGINA);
                }
                return Err(e);
            }
        };
        fisica::cambiar_estado(base, paginas, EstadoMarco::ObjetoMemoria);
        for p in 0..paginas {
            let dir = DirFisica(base.0 + p * PAGINA);
            llenar_cero(dir);
            preferencia();
        }
        let mut estado = Estado::nuevo(0, Cache::Normal);
        estado.tamano = paginas * PAGINA;
        estado.cargado = paginas * PAGINA;
        let objeto = Self::construir(Clase::Contigua { base, paginas }, paginas, false, Cache::Normal, grupo, 0, estado);
        let dueno = Arc::as_ptr(&objeto) as u64;
        for p in 0..paginas {
            let marco = marco_de(DirFisica(base.0 + p * PAGINA));
            marco.dueno().store(dueno, Ordering::Relaxed);
            marco.desplazamiento().store(p as u32, Ordering::Relaxed);
        }
        Ok(objeto)
    }

    /// Memoria paginada (la arma `paginador`).
    pub(super) fn nueva_paginada(
        paginador: Arc<Paginador>,
        puerto: Arc<Puerto>,
        clave: u64,
        tamano: u64,
        redimensionable: bool,
    ) -> Result<Arc<ObjetoMemoria>, Error> {
        let paginas = paginas_de(tamano)?;
        let grupo = grupo_actual();
        if let Some(g) = &grupo {
            presion::registrar_grupo(g)?;
        }
        let paginado = Paginado { paginador, puerto, clave };
        let estado = Estado::nuevo(paginas, Cache::Normal);
        Ok(Self::construir(Clase::Paginada(paginado), paginas, redimensionable, Cache::Normal, grupo, 0, estado))
    }

    fn arc(&self) -> Arc<ObjetoMemoria> {
        self.yo.upgrade().expect("memoria: objeto de memoria en uso sin referencias fuertes")
    }

    fn paginado(&self) -> Option<&Paginado> {
        match &self.clase {
            Clase::Paginada(p) => Some(p),
            _ => None,
        }
    }

    /// Indica si su contenido lo provee un paginador.
    pub fn es_paginada(&self) -> bool {
        matches!(self.clase, Clase::Paginada(_))
    }

    /// Indica si es una memoria anónima.
    pub fn es_anonima(&self) -> bool {
        matches!(self.clase, Clase::Anonima)
    }

    /// Indica si sus páginas son RAM normal (se pueden leer por el mapa directo).
    fn es_de_ram(&self) -> bool {
        match &self.clase {
            Clase::Fisica { base, paginas, .. } => esta_en_mapa_directo(*base, paginas * PAGINA),
            Clase::Rebanada { raiz, .. } => raiz.es_de_ram(),
            _ => true,
        }
    }

    /// Indica si los marcos de sus páginas son suyos (los de una memoria
    /// física nunca lo son).
    fn marcos_propios(&self) -> bool {
        !matches!(self.clase, Clase::Fisica { .. })
    }

    /// Paginador de una memoria paginada.
    pub fn paginador(&self) -> Option<&Arc<Paginador>> {
        self.paginado().map(|p| &p.paginador)
    }

    /// Tamaño en bytes.
    pub fn tamano(&self) -> u64 {
        match &self.clase {
            Clase::Rebanada { paginas, .. } => paginas * PAGINA,
            _ => self.tamano.load(Ordering::Acquire),
        }
    }

    /// Política de caché.
    pub fn cache(&self) -> Cache {
        match &self.clase {
            Clase::Rebanada { raiz, .. } => raiz.cache(),
            _ => cache_de_u32(self.cache.load(Ordering::Acquire)),
        }
    }

    /// De qué nodos de memoria salen sus páginas nuevas (la de una rebanada es
    /// la de su raíz).
    pub fn politica(&self) -> Politica {
        self.raiz_y_base().0.politica.leer()
    }

    /// Cambia de dónde salen las páginas nuevas. Las que ya tiene no se mueven.
    /// Solo para memoria que reserva sus páginas por demanda.
    pub fn fijar_politica(&self, politica: Politica) -> Result<(), Error> {
        let (raiz, _) = self.raiz_y_base();
        if !matches!(raiz.clase, Clase::Anonima | Clase::Paginada(_)) {
            return Err(Error::NoSoportado);
        }
        raiz.politica.poner(politica);
        Ok(())
    }

    /// Objeto que tiene las páginas y la página donde empieza este (las
    /// rebanadas reenvían a su raíz).
    pub(super) fn raiz_y_base(&self) -> (&ObjetoMemoria, u64) {
        match &self.clase {
            Clase::Rebanada { raiz, base, .. } => (raiz, *base),
            _ => (self, 0),
        }
    }

    /// Como `raiz_y_base`, con una referencia fuerte.
    pub(super) fn raiz_arc(&self) -> (Arc<ObjetoMemoria>, u64) {
        match &self.clase {
            Clase::Rebanada { raiz, base, .. } => (raiz.clone(), *base),
            _ => (self.arc(), 0),
        }
    }

    /// Valida `[desplazamiento, desplazamiento + largo)` dentro del tamaño y
    /// devuelve el rango de páginas de la raíz que toca.
    fn rango_en_raiz(&self, desplazamiento: u64, largo: u64) -> Result<(u64, u64), Error> {
        let fin = desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if fin > self.tamano() {
            return Err(Error::FueraDeRango);
        }
        let (_, base) = self.raiz_y_base();
        Ok((base + desplazamiento / PAGINA, base + fin.div_ceil(PAGINA)))
    }

    // --- Contabilidad -----------------------------------------------------

    fn cargar(&self, est: &mut Estado, bytes: u64) -> Result<(), Error> {
        if bytes == 0 {
            return Ok(());
        }
        if let Some(g) = &self.grupo {
            g.cargar_memoria(bytes)?;
        }
        est.cargado += bytes;
        Ok(())
    }

    fn descargar(&self, est: &mut Estado, bytes: u64) {
        let bytes = bytes.min(est.cargado);
        if bytes == 0 {
            return;
        }
        est.cargado -= bytes;
        if let Some(g) = &self.grupo {
            g.descargar_memoria(bytes);
        }
    }

    /// Guarda una entrada creando los nodos que falten (cargados al grupo).
    fn poner_entrada(&self, est: &mut Estado, pagina: u64, valor: u64, emergencia: bool) -> Result<u64, Error> {
        let falta = est.paginas.nodos_faltantes(pagina);
        self.cargar(est, falta * PAGINA)?;
        let antes = est.paginas.nodos();
        let resultado = est.paginas.poner(pagina, valor, emergencia);
        let creados = est.paginas.nodos() - antes;
        if creados < falta {
            self.descargar(est, (falta - creados) * PAGINA);
        }
        resultado
    }

    /// Quita una entrada y descarga los nodos liberados. Devuelve la anterior.
    fn quitar_entrada(&self, est: &mut Estado, pagina: u64) -> u64 {
        let (anterior, liberados) = est.paginas.quitar(pagina);
        self.descargar(est, liberados * PAGINA);
        anterior
    }

    fn podar(&self, est: &mut Estado, desde: u64, hasta: u64) {
        let liberados = est.paginas.podar(desde, hasta);
        self.descargar(est, liberados * PAGINA);
    }

    /// Anota que este objeto tiene `dir` como su página `pagina`.
    fn adoptar(&self, dir: DirFisica, pagina: u64) {
        let marco = marco_de(dir);
        marco.dueno().store(self as *const ObjetoMemoria as u64, Ordering::Release);
        marco.desplazamiento().store(pagina as u32, Ordering::Release);
    }

    fn es_dueno(&self, dir: DirFisica) -> bool {
        marco_de(dir).dueno().load(Ordering::Acquire) == self as *const ObjetoMemoria as u64
    }

    // --- Mapeos -----------------------------------------------------------

    /// Quita o restringe las entradas de las tablas de todos los mapeos que
    /// cubren las páginas `[desde, hasta)`, con el vaciado de TLB hecho al volver.
    fn actuar_en_mapeos(est: &mut Estado, desde: u64, hasta: u64, accion: AccionTablas) {
        let mut i = 0;
        while i < est.mapeos.len() {
            let m = &est.mapeos[i];
            // Primero si toca el rango: un objeto puede tener miles de mapeos.
            let a = desde.max(m.pagina);
            let b = hasta.min(m.pagina + m.paginas);
            if a < b {
                let Some(zona) = m.zona.upgrade() else {
                    est.mapeos.swap_remove(i);
                    continue;
                };
                let v0 = m.inicio + (a - m.pagina) * PAGINA;
                let v1 = m.inicio + (b - m.pagina) * PAGINA;
                zona.cambiar_entradas(v0, v1, accion);
            }
            i += 1;
        }
    }

    /// Registra un mapeo nuevo de esta raíz. La región guarda el registro.
    pub(super) fn registrar_mapeo(
        &self,
        zona: &Arc<Zona>,
        inicio: u64,
        pagina: u64,
        paginas: u64,
    ) -> Result<RegistroMapeo, Error> {
        assert!(
            !matches!(self.clase, Clase::Rebanada { .. }),
            "memoria: los mapeos se registran en la raíz, no en una rebanada"
        );
        let id = SIGUIENTE_MAPEO.fetch_add(1, Ordering::Relaxed);
        let mut est = self.estado.lock();
        est.mapeos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        est.mapeos.push(Mapeo { zona: Arc::downgrade(zona), id_region: id, inicio, pagina, paginas });
        self.mapeos_vivos.fetch_add(1, Ordering::AcqRel);
        Ok(RegistroMapeo { raiz: self.arc(), id })
    }

    /// Cambia el rango de un mapeo registrado (región partida o crecida).
    pub(super) fn actualizar_mapeo(&self, id: u64, inicio: u64, pagina: u64, paginas: u64) {
        let mut est = self.estado.lock();
        if let Some(m) = est.mapeos.iter_mut().find(|m| m.id_region == id) {
            m.inicio = inicio;
            m.pagina = pagina;
            m.paginas = paginas;
        }
    }

    /// Quita un mapeo registrado (la región se quitó de una zona viva).
    pub(super) fn quitar_mapeo(&self, id: u64) {
        let mut est = self.estado.lock();
        if let Some(i) = est.mapeos.iter().position(|m| m.id_region == id) {
            est.mapeos.swap_remove(i);
        }
    }

    /// Una rebanada o un clon que dependía de esta raíz desapareció.
    fn dependiente_soltado(&self) {
        self.dependientes.fetch_sub(1, Ordering::AcqRel);
        self.revisar_cerrada();
    }

    /// Envía `PAGINADOR_CERRADA` una sola vez cuando la memoria paginada ya
    /// no tiene manijas, mapeos ni dependientes. Sin cerrojos.
    fn revisar_cerrada(&self) {
        let Some(p) = self.paginado() else {
            return;
        };
        if !self.sin_manijas.load(Ordering::Acquire)
            || self.mapeos_vivos.load(Ordering::Acquire) != 0
            || self.dependientes.load(Ordering::Acquire) != 0
        {
            return;
        }
        if self.senales.manijas_abiertas() != 0 || self.cerrada_enviada.swap(true, Ordering::AcqRel) {
            return;
        }
        let paquete = Paquete {
            clave: p.clave,
            tipo: paquete::PAGINADOR_CERRADA,
            estado: 0,
            datos: [self.id, 0, 0, 0],
        };
        match p.puerto.encolar_usuario(paquete) {
            // Un paginador que ya cerró su puerto no necesita el aviso.
            Ok(()) | Err(Error::EstadoIncorrecto) => {}
            Err(e) => {
                crate::aviso!("memoria: no se pudo avisar al paginador que la memoria {} se cerró: {}", self.id, e.nombre());
            }
        }
    }

    // --- Paginador ----------------------------------------------------------

    /// Encola un paquete para el paginador. Se usa la cola que crece (siempre
    /// se llama desde un hilo); un puerto sin manijas es un paginador cerrado.
    fn encolar(&self, tipo: u32, desplazamiento: u64, largo: u64) -> Result<(), Error> {
        let p = self.paginado().expect("memoria: paquete de paginador para una memoria sin paginador");
        let paquete = Paquete { clave: p.clave, tipo, estado: 0, datos: [self.id, desplazamiento, largo, 0] };
        p.puerto.encolar_usuario(paquete).map_err(|e| if e == Error::EstadoIncorrecto { Error::ParCerrado } else { e })
    }

    /// Avisa que llegaron páginas o cambió algo que los que esperan deben ver
    /// (también que el paginador se cerró).
    pub(super) fn avanzar(&self) {
        self.generacion.fetch_add(1, Ordering::AcqRel);
        self.cola.despertar_todos();
    }

    /// Espera a que cambie la generación.
    fn esperar_paginas(&self, generacion: u64, modo: Interrumpible) -> Result<(), Error> {
        self.cola.esperar_mientras(
            || {
                self.generacion.load(Ordering::Acquire) == generacion
                    && !self.paginado().is_some_and(|p| p.paginador.esta_cerrado())
            },
            PLAZO_INFINITO,
            modo,
        )
    }

    /// La espera de la próxima llegada de páginas (con el cerrojo tomado).
    fn espera(&self) -> Falta {
        Falta::Esperar(Espera::Paginas(self.arc(), self.generacion.load(Ordering::Acquire)))
    }

    /// Marca con `marca` las páginas ausentes seguidas desde `desde` (hasta
    /// `hasta` como mucho) y las pide al paginador en un paquete. Devuelve
    /// dónde terminan. Si falla no deja ninguna marcada.
    fn pedir_tramo(&self, est: &mut Estado, desde: u64, hasta: u64, marca: u64) -> Result<u64, Falta> {
        let mut fin = desde;
        while fin < hasta && est.paginas.obtener(fin) == 0 {
            fin += 1;
        }
        if fin == desde {
            return Ok(fin);
        }
        for i in desde..fin {
            if let Err(e) = self.poner_entrada(est, i, marca, false) {
                for j in desde..i {
                    self.quitar_entrada(est, j);
                }
                return Err(Falta::Memoria(e));
            }
        }
        if let Err(e) = self.encolar(paquete::PAGINADOR_LEER, desde * PAGINA, (fin - desde) * PAGINA) {
            for j in desde..fin {
                self.quitar_entrada(est, j);
            }
            return Err(Falta::Paginador(e));
        }
        Ok(fin)
    }

    /// Pide al paginador las páginas desde `pagina`, que está ausente, y
    /// devuelve la espera. Si el fallo sigue justo donde terminó lo pedido
    /// antes, pide cada vez el doble, hasta `VENTANA_PAGINADOR`. Lo de más va
    /// en paquetes aparte: quien espera despierta con el primero, y un error
    /// más adelante no alcanza a lo que sí pidió.
    fn pedir(&self, est: &mut Estado, pagina: u64) -> Falta {
        let p = self.paginado().expect("memoria: petición a un paginador de una memoria sin paginador");
        if p.paginador.esta_cerrado() {
            return Falta::Paginador(Error::ParCerrado);
        }
        let total = est.tamano / PAGINA;
        let espera = self.espera();
        let mut fin = match self.pedir_tramo(est, pagina, total.min(pagina + RAFAGA_PAGINADOR), PEDIDA) {
            Ok(fin) => fin,
            Err(falta) => return falta,
        };
        let en_secuencia = pagina == est.fin_pedido && presion::nivel() == presion::Nivel::Normal;
        est.ventana_pedido =
            if en_secuencia { (est.ventana_pedido * 2).clamp(RAFAGA_PAGINADOR, VENTANA_PAGINADOR) } else { RAFAGA_PAGINADOR };
        let limite = total.min(pagina + est.ventana_pedido);
        while fin < limite {
            match self.pedir_tramo(est, fin, limite.min(fin + RAFAGA_PAGINADOR), PEDIDA | ADELANTADA) {
                Ok(hasta) if hasta > fin => fin = hasta,
                // Ya hay páginas ahí, o no se pudo: lo pide quien lo toque.
                _ => break,
            }
        }
        est.fin_pedido = fin;
        espera
    }

    /// Marca sucia una página paginada presente y avisa al paginador si
    /// estaba limpia (o en escritura de vuelta).
    fn ensuciar(&self, est: &mut Estado, pagina: u64, e: u64) -> u64 {
        if e & SUCIA != 0 {
            return e;
        }
        let nueva = (e | SUCIA) & !ESCRIBIENDO;
        est.paginas.reemplazar(pagina, nueva);
        if let Err(error) = self.encolar(paquete::PAGINADOR_ESCRIBIR, pagina * PAGINA, PAGINA) {
            crate::aviso!(
                "memoria: no se pudo avisar la primera escritura de la página {pagina} de {}: {}",
                self.id,
                error.nombre()
            );
        }
        nueva
    }

    // --- Listas y respaldo --------------------------------------------------

    /// Pone en las listas una página presente que es de este objeto.
    fn listar(&self, dir: DirFisica, donde: Entrada) {
        if !self.no_sale.load(Ordering::Acquire) {
            presion::agregar_pagina(dir, !self.es_paginada(), donde);
        }
    }

    fn contar_guardadas_en(&self, est: &mut Estado, cantidad: u64) {
        est.guardadas += cantidad;
        if let Some(g) = &self.grupo {
            g.sumar_guardada(cantidad * PAGINA);
        }
    }

    fn descontar_guardadas_en(&self, est: &mut Estado, cantidad: u64) {
        est.guardadas -= cantidad;
        if let Some(g) = &self.grupo {
            g.restar_guardada(cantidad * PAGINA);
        }
    }

    /// Una página que se estaba guardando se volvió a usar: su vuelo queda
    /// huérfano (lo descubre al terminar) y ella vuelve a las listas. Devuelve
    /// la entrada nueva.
    fn cancelar_guardado(&self, est: &mut Estado, pagina: u64, e: u64) -> u64 {
        let nueva = e & !(GUARDANDO | VUELO);
        est.paginas.reemplazar(pagina, nueva);
        self.listar(DirFisica(nueva & DIRECCION), Entrada::Activa);
        respaldo::contar_cancelada();
        nueva
    }

    /// La página guardada `e` ya no hace falta (otra entrada ocupó su lugar).
    fn olvidar_guardada(&self, est: &mut Estado, e: u64) {
        self.descontar_guardadas_en(est, 1);
        respaldo::soltar_referencia(Lugar::de_bits(e));
        if e & PEDIDA != 0 {
            self.descargar(est, PAGINA);
            self.avanzar();
        }
    }

    /// Pide a su respaldo la página guardada `e`: reserva el marco y lo carga
    /// al grupo. `forzada`: aunque pase el límite del grupo (es memoria que ya
    /// tenía y su respaldo se retira).
    fn pedir_guardada(&self, est: &mut Estado, pagina: u64, e: u64, emergencia: bool, forzada: bool, adelantada: bool) -> Result<(), Falta> {
        if forzada {
            if let Some(g) = &self.grupo {
                g.cargar_memoria_forzada(PAGINA);
            }
            est.cargado += PAGINA;
        } else {
            self.cargar(est, PAGINA).map_err(Falta::Memoria)?;
        }
        let marco = match reservar_marco_con(&self.politica, pagina, emergencia) {
            Ok(m) => m,
            Err(error) => {
                self.descargar(est, PAGINA);
                return Err(Falta::Memoria(error));
            }
        };
        match respaldo::pedir_carga(Lugar::de_bits(e), &self.yo, pagina, marco, adelantada) {
            Ok(()) => {
                est.paginas.reemplazar(pagina, e | PEDIDA);
                Ok(())
            }
            Err(motivo) => {
                fisica::liberar_pagina(marco);
                self.descargar(est, PAGINA);
                Err(match motivo {
                    SinCarga::Llena(visto) => Falta::Esperar(Espera::Vuelo(visto)),
                    SinCarga::Perdida => Falta::Paginador(Error::ParCerrado),
                })
            }
        }
    }

    /// Alguien tocó la página guardada `e`: la pide, con sus vecinas, y
    /// devuelve la espera.
    fn traer_tocada(&self, est: &mut Estado, pagina: u64, e: u64, emergencia: bool) -> Falta {
        if let Err(falta) = self.pedir_guardada(est, pagina, e, emergencia, false, false) {
            return falta;
        }
        let vecinas = respaldo::adelantada() + 1;
        let base = pagina - pagina % vecinas;
        let hasta = (base + vecinas).min(est.tamano / PAGINA);
        let mut p = base;
        while let Some((otra, e)) = est.paginas.siguiente(p, hasta) {
            p = otra + 1;
            if e & (GUARDADA | PEDIDA) != GUARDADA {
                continue;
            }
            // Adelantar no vale un aprieto: solo con memoria de sobra.
            if presion::nivel() != presion::Nivel::Normal || self.pedir_guardada(est, otra, e, false, false, true).is_err() {
                break;
            }
        }
        self.espera()
    }

    /// Indica si la página `pagina` (en `dir`) se usó desde la última vez que
    /// se miró, y limpia la marca.
    fn usada(est: &Estado, pagina: u64, dir: DirFisica) -> bool {
        let mut usada = false;
        for m in &est.mapeos {
            if pagina < m.pagina || pagina >= m.pagina + m.paginas {
                continue;
            }
            if let Some(zona) = m.zona.upgrade() {
                usada |= zona.limpiar_accedida(m.inicio + (pagina - m.pagina) * PAGINA, dir);
            }
        }
        usada
    }

    /// Su memoria no sale: es de un proceso excluido (la creó o la tiene
    /// mapeada) o de una pila sombra.
    fn excluida(&self, est: &Estado) -> bool {
        self.no_sale.load(Ordering::Acquire)
            || self.exclusion.as_ref().is_some_and(|x| x.load(Ordering::Acquire))
            || est.mapeos.iter().any(|m| m.zona.upgrade().is_some_and(|z| z.tiene_excluidos()))
    }

    /// Empieza a guardar la página `pagina`: la saca de todas las tablas, con
    /// el TLB vaciado, y publica el pedido. Con el cerrojo tomado (`est`).
    fn guardar_pagina(&self, est: &mut Estado, pagina: u64, dirigida: bool) -> Salida {
        let mut e = est.paginas.obtener(pagina);
        if e & PRESENTE == 0 || e & (GUARDANDO | BLOQUEADA) != 0 {
            return Salida::NoSale;
        }
        let dir = DirFisica(e & DIRECCION);
        let marco = marco_de(dir);
        if marco.esta_fijado() || marco.referencias().load(Ordering::Acquire) != 1 || self.excluida(est) {
            return Salida::NoSale;
        }
        if e & COPIAR != 0 {
            // Los demás que la compartían ya la soltaron.
            e &= !COPIAR;
            est.paginas.reemplazar(pagina, e);
            self.adoptar(dir, pagina);
            self.listar(dir, Entrada::Activa);
        }
        if Self::usada(est, pagina, dir) {
            return Salida::EnUso;
        }
        if !self.registrado.load(Ordering::Acquire) {
            if respaldo::registrar(&self.yo).is_err() {
                // Sin memoria para anotarlo: que la búsqueda siga con las
                // páginas de los objetos ya anotados, que son las que hacen lugar.
                return Salida::NoSale;
            }
            self.registrado.store(true, Ordering::Release);
        }
        let Some(vuelo) = respaldo::preparar_guardado(&self.yo, pagina, presion::fue_rechazada(dir), dirigida) else {
            return Salida::SinLugar;
        };
        presion::quitar_pagina(dir);
        est.paginas.reemplazar(pagina, e | GUARDANDO | (u64::from(vuelo) << entrada::DESPLAZAMIENTO_VUELO));
        Self::actuar_en_mapeos(est, pagina, pagina + 1, AccionTablas::Quitar);
        if !respaldo::publicar_guardado(vuelo) {
            est.paginas.reemplazar(pagina, e);
            return Salida::SinLugar;
        }
        Salida::Pedida
    }

    /// Intenta sacar el marco `dir`, que `presion` quitó de sus listas y cuyo
    /// dueño es este objeto. Si no sale vuelve a las listas.
    pub(super) fn intentar_guardar(&self, dir: DirFisica, dirigida: bool) -> Salida {
        if !self.es_anonima() {
            return Salida::NoSale;
        }
        let mut est = self.estado.lock();
        let pagina = u64::from(marco_de(dir).desplazamiento().load(Ordering::Acquire));
        let e = est.paginas.obtener(pagina);
        if e & PRESENTE == 0 || DirFisica(e & DIRECCION) != dir || !self.es_dueno(dir) || e & GUARDANDO != 0 {
            return Salida::NoSale;
        }
        let salida = self.guardar_pagina(&mut est, pagina, dirigida);
        match salida {
            Salida::Pedida => {}
            Salida::SinLugar => self.listar(dir, Entrada::Primera),
            // Una bloqueada no está en las listas hasta que se desbloquea.
            Salida::NoSale if e & BLOQUEADA != 0 => {}
            Salida::EnUso | Salida::NoSale => self.listar(dir, Entrada::Activa),
        }
        salida
    }

    /// Empieza a guardar hasta `maximo` páginas sin uso reciente de `[desde,
    /// hasta)` de esta raíz. Devuelve cuántas y si se acabó el lugar.
    pub(super) fn expulsar(&self, desde: u64, hasta: u64, maximo: u64) -> (u64, bool) {
        if !self.es_anonima() {
            return (0, false);
        }
        let mut pagina = desde;
        let mut pedidas = 0;
        while pedidas < maximo {
            {
                let mut est = self.estado.lock();
                for _ in 0..PAGINAS_POR_TRAMO {
                    let Some((p, _)) = est.paginas.siguiente(pagina, hasta) else {
                        return (pedidas, false);
                    };
                    pagina = p + 1;
                    match self.guardar_pagina(&mut est, p, true) {
                        Salida::Pedida => pedidas += 1,
                        Salida::SinLugar => {
                            // Si no se llegó a publicar, quedó fuera de las listas.
                            let e = est.paginas.obtener(p);
                            if e & PRESENTE != 0 {
                                self.listar(DirFisica(e & DIRECCION), Entrada::Activa);
                            }
                            return (pedidas, true);
                        }
                        Salida::EnUso | Salida::NoSale => {}
                    }
                    if pedidas >= maximo {
                        break;
                    }
                }
            }
            preferencia();
        }
        (pedidas, false)
    }

    /// El programa del respaldo va a copiar la página `pagina`: si sigue
    /// guardándose con el vuelo `vuelo`, devuelve su marco con una referencia
    /// de más (la suelta `soltar_marco`).
    pub(super) fn tomar_guardando(&self, pagina: u64, vuelo: u16) -> Option<DirFisica> {
        let est = self.estado.lock();
        let e = est.paginas.obtener(pagina);
        if !es_de_vuelo(e, vuelo) {
            return None;
        }
        let dir = DirFisica(e & DIRECCION);
        marco_de(dir).obtener_referencia();
        Some(dir)
    }

    /// Terminó el vuelo `vuelo` que guardaba `pagina`. Con `guardada` la
    /// entrada pasa a apuntar a `lugar` (se queda con esa referencia) y el
    /// marco se suelta; si no, o si ya no puede salir, la página vuelve a las
    /// listas. Devuelve si la entrada quedó apuntando a `lugar`.
    pub(super) fn terminar_guardado(&self, pagina: u64, vuelo: u16, lugar: Lugar, guardada: bool, rechazada: bool) -> bool {
        let mut est = self.estado.lock();
        let e = est.paginas.obtener(pagina);
        if !es_de_vuelo(e, vuelo) {
            return false;
        }
        let dir = DirFisica(e & DIRECCION);
        // Si su proceso quedó excluido mientras se guardaba, se queda: el hilo
        // que trae lo de los excluidos pudo pasar antes que este vuelo, y quien
        // atiende el respaldo no puede esperarse a sí mismo.
        if !guardada || self.excluida(&est) {
            est.paginas.reemplazar(pagina, e & !(GUARDANDO | VUELO));
            // Al segundo rechazo se olvida: el próximo intento va otra vez al
            // de mayor prioridad.
            presion::marcar_rechazada(dir, rechazada && !presion::fue_rechazada(dir));
            self.listar(dir, Entrada::Activa);
            return false;
        }
        est.paginas.reemplazar(pagina, GUARDADA | lugar.a_bits());
        self.contar_guardadas_en(&mut est, 1);
        self.descargar(&mut est, PAGINA);
        soltar_marco(dir);
        true
    }

    /// Terminó la carga de `pagina` desde `lugar` en `marco`. Devuelve si el
    /// marco quedó en el árbol; si no (falló o la página ya no hace falta), es
    /// de quien llama.
    pub(super) fn terminar_carga(&self, pagina: u64, lugar: Lugar, marco: DirFisica, adelantada: bool, resultado: Result<(), Error>) -> bool {
        let mut est = self.estado.lock();
        let e = est.paginas.obtener(pagina);
        if e & (PRESENTE | GUARDADA | PEDIDA) != GUARDADA | PEDIDA || Lugar::de_bits(e) != lugar {
            return false;
        }
        self.descontar_guardadas_en(&mut est, 1);
        let quedo = match resultado {
            Ok(()) => {
                marco_de(marco).obtener_referencia();
                self.adoptar(marco, pagina);
                est.paginas.reemplazar(pagina, marco.0 | PRESENTE);
                self.listar(marco, if adelantada { Entrada::Inactiva } else { Entrada::Activa });
                true
            }
            Err(error) => {
                est.paginas.reemplazar(pagina, entrada_fallida(error));
                self.descargar(&mut est, PAGINA);
                false
            }
        };
        respaldo::soltar_referencia(lugar);
        drop(est);
        self.avanzar();
        quedo
    }

    /// Pide de vuelta lo guardado en `[desde, hasta)` (solo de `almacen`, si
    /// se dice) sin esperar. Devuelve las páginas que siguen guardadas, con
    /// las recién pedidas, y qué impidió pedir más.
    pub(super) fn traer(&self, desde: u64, hasta: u64, almacen: Option<u8>, forzada: bool) -> (u64, Option<Falta>) {
        let mut pagina = desde;
        let mut faltan = 0;
        loop {
            {
                let mut est = self.estado.lock();
                if est.guardadas == 0 {
                    return (faltan, None);
                }
                for _ in 0..PAGINAS_POR_TRAMO {
                    let Some((p, e)) = est.paginas.siguiente(pagina, hasta) else {
                        return (faltan, None);
                    };
                    pagina = p + 1;
                    if e & GUARDADA == 0 || almacen.is_some_and(|a| a != Lugar::de_bits(e).almacen()) {
                        continue;
                    }
                    if e & PEDIDA == 0 {
                        match self.pedir_guardada(&mut est, p, e, false, forzada, false) {
                            Ok(()) => {}
                            // Su respaldo murió: el hilo la marca, no vuelve.
                            Err(Falta::Paginador(_)) => continue,
                            Err(falta) => return (faltan + 1, Some(falta)),
                        }
                    }
                    faltan += 1;
                }
            }
            preferencia();
        }
    }

    /// El respaldo `almacen` murió: sus páginas de este objeto quedan
    /// fallidas con `error` y los que esperaban se despiertan. Devuelve cuántas.
    pub(super) fn perder_guardadas(&self, almacen: u8, error: Error) -> u64 {
        let mut est = self.estado.lock();
        if est.guardadas == 0 {
            return 0;
        }
        let (mut perdidas, mut pedidas) = (0u64, 0u64);
        est.paginas.recorrer(0, u64::MAX, &mut |_, celda| {
            let e = celda.load(Ordering::Relaxed);
            if e & GUARDADA == 0 || Lugar::de_bits(e).almacen() != almacen {
                return;
            }
            celda.store(entrada_fallida(error), Ordering::Relaxed);
            respaldo::soltar_referencia(Lugar::de_bits(e));
            perdidas += 1;
            pedidas += u64::from(e & PEDIDA != 0);
            if perdidas % PAGINAS_POR_TRAMO == 0 {
                preferencia();
            }
        });
        self.descontar_guardadas_en(&mut est, perdidas);
        self.descargar(&mut est, pedidas * PAGINA);
        drop(est);
        if perdidas != 0 {
            self.avanzar();
        }
        perdidas
    }

    /// Páginas de `[desde, hasta)` guardadas en el respaldo `almacen`.
    pub(super) fn guardadas_en(&self, desde: u64, hasta: u64, almacen: u8) -> u64 {
        let est = self.estado.lock();
        let mut n = 0;
        if est.guardadas != 0 {
            est.paginas.recorrer(desde, hasta, &mut |_, celda| {
                let e = celda.load(Ordering::Relaxed);
                n += u64::from(e & GUARDADA != 0 && Lugar::de_bits(e).almacen() == almacen);
            });
        }
        n
    }

    // --- Resolución de páginas ---------------------------------------------

    /// Marco nuevo para `pagina` (en cero o copia de `origen`), cargado al
    /// grupo y guardado en el árbol con `bits` además de `PRESENTE`.
    fn nueva_pagina(
        &self,
        est: &mut Estado,
        pagina: u64,
        origen: Option<DirFisica>,
        bits: u64,
        emergencia: bool,
    ) -> Result<DirFisica, Error> {
        self.cargar(est, PAGINA)?;
        let dir = match reservar_marco_con(&self.politica, pagina, emergencia) {
            Ok(d) => d,
            Err(e) => {
                self.descargar(est, PAGINA);
                return Err(e);
            }
        };
        match origen {
            Some(o) => copiar_marco(dir, o),
            None => llenar_cero(dir),
        }
        let marco = marco_de(dir);
        marco.obtener_referencia();
        self.adoptar(dir, pagina);
        match self.poner_entrada(est, pagina, dir.0 | PRESENTE | bits, emergencia) {
            Ok(anterior) => assert!(
                anterior & PRESENTE == 0,
                "memoria: página {pagina} de {} reemplazada con un marco presente",
                self.id
            ),
            Err(e) => {
                marco.soltar_referencia();
                fisica::liberar_pagina(dir);
                self.descargar(est, PAGINA);
                return Err(e);
            }
        }
        self.listar(dir, Entrada::Activa);
        if est.cero_mapeada {
            Self::actuar_en_mapeos(est, pagina, pagina + 1, AccionTablas::Quitar);
        }
        presion::revisar();
        Ok(dir)
    }

    /// Rompe la copia al escribir de una entrada `COPIAR`: se apropia del
    /// marco si es el único que lo tiene, o lo copia. Devuelve la entrada nueva.
    fn romper_copia(&self, est: &mut Estado, pagina: u64, e: u64, emergencia: bool) -> Result<u64, Error> {
        let viejo = DirFisica(e & DIRECCION);
        let marco_viejo = marco_de(viejo);
        if marco_viejo.referencias().load(Ordering::Acquire) == 1 {
            let nueva = e & !COPIAR;
            est.paginas.reemplazar(pagina, nueva);
            self.adoptar(viejo, pagina);
            self.listar(viejo, Entrada::Activa);
            return Ok(nueva);
        }
        let dir = reservar_marco_con(&self.politica, pagina, emergencia)?;
        copiar_marco(dir, viejo);
        marco_de(dir).obtener_referencia();
        self.adoptar(dir, pagina);
        let nueva = dir.0 | (e & !(COPIAR | DIRECCION));
        est.paginas.reemplazar(pagina, nueva);
        // Los mapeos de este objeto que veían el marco compartido lo dejan.
        Self::actuar_en_mapeos(est, pagina, pagina + 1, AccionTablas::Quitar);
        if self.es_dueno(viejo) {
            presion::quitar_pagina(viejo);
        }
        self.listar(dir, Entrada::Activa);
        soltar_marco(viejo);
        presion::revisar();
        Ok(nueva)
    }

    /// Comparte con un hijo la página `pagina` de esta raíz paginada (la pide
    /// al paginador si falta).
    fn compartir_con_hijo(&self, pagina: u64, emergencia: bool) -> Result<Compartido, Falta> {
        let mut est = self.estado.lock();
        if pagina >= est.tamano / PAGINA {
            return Ok(Compartido::Ausente);
        }
        let lista = self.pagina_en(&mut *est, pagina, Acceso::Leer, false, emergencia)?;
        let e = est.paginas.obtener(pagina);
        let marco = marco_de(lista.fisica);
        if marco.esta_fijado() || e & BLOQUEADA != 0 {
            let copia = reservar_marco(emergencia).map_err(Falta::Memoria)?;
            copiar_marco(copia, lista.fisica);
            return Ok(Compartido::Copia(copia));
        }
        if e & COPIAR == 0 {
            est.paginas.reemplazar(pagina, e | COPIAR);
            Self::actuar_en_mapeos(&mut *est, pagina, pagina + 1, AccionTablas::SoloLectura);
        }
        marco.obtener_referencia();
        Ok(Compartido::Marco(lista.fisica))
    }

    /// Resuelve la página `pagina` de esta raíz para `acceso`. `completa`:
    /// la escritura cubrirá la página entera (no hace falta su contenido).
    /// Se llama con el cerrojo del objeto tomado (`est`).
    fn pagina_en(
        &self,
        est: &mut Estado,
        pagina: u64,
        acceso: Acceso,
        completa: bool,
        emergencia: bool,
    ) -> Result<PaginaLista, Falta> {
        if pagina >= est.tamano / PAGINA {
            return Err(Falta::Fuera);
        }
        match &self.clase {
            Clase::Fisica { base, .. } | Clase::Contigua { base, .. } => {
                return Ok(PaginaLista { fisica: DirFisica(base.0 + pagina * PAGINA), escribible: true });
            }
            Clase::Rebanada { .. } => panic!("memoria: se resolvió una página en una rebanada en vez de en su raíz"),
            Clase::Anonima | Clase::Paginada(_) => {}
        }
        let paginada = self.es_paginada();
        let mut e = est.paginas.obtener(pagina);

        if e & PRESENTE != 0 {
            if e & GUARDANDO != 0 {
                e = self.cancelar_guardado(est, pagina, e);
            }
            if acceso == Acceso::Leer {
                return Ok(lista_para_leer(e, paginada));
            }
            if e & COPIAR != 0 {
                e = self.romper_copia(est, pagina, e, emergencia).map_err(Falta::Memoria)?;
            }
            if paginada {
                e = self.ensuciar(est, pagina, e);
            }
            return Ok(PaginaLista { fisica: DirFisica(e & DIRECCION), escribible: true });
        }
        if !paginada && e & (GUARDADA | FALLIDA) != 0 && acceso == Acceso::Escribir && completa {
            // Lo que había ya no importa: ni se trae ni se lamenta.
            let dir = self.nueva_pagina(est, pagina, None, 0, emergencia).map_err(Falta::Memoria)?;
            if e & GUARDADA != 0 {
                self.olvidar_guardada(est, e);
            }
            return Ok(PaginaLista { fisica: dir, escribible: true });
        }
        if e & FALLIDA != 0 {
            return Err(Falta::Paginador(error_de(e)));
        }
        if e & GUARDADA != 0 {
            return Err(if e & PEDIDA != 0 { self.espera() } else { self.traer_tocada(est, pagina, e, emergencia) });
        }
        if e & PEDIDA != 0 {
            let p = self.paginado().expect("memoria: página pedida en una memoria sin paginador");
            if p.paginador.esta_cerrado() {
                return Err(Falta::Paginador(Error::ParCerrado));
            }
            return Err(self.espera());
        }

        // Ausente.
        if paginada {
            if acceso == Acceso::Escribir && completa {
                let dir = self.nueva_pagina(est, pagina, None, SUCIA, emergencia).map_err(Falta::Memoria)?;
                if let Err(error) = self.encolar(paquete::PAGINADOR_ESCRIBIR, pagina * PAGINA, PAGINA) {
                    crate::aviso!("memoria: no se pudo avisar la escritura de la página {pagina} de {}: {}", self.id, error.nombre());
                }
                return Ok(PaginaLista { fisica: dir, escribible: true });
            }
            return Err(self.pedir(est, pagina));
        }
        if let Some((padre, base)) = est.padre.clone() {
            match padre.compartir_con_hijo(base + pagina, emergencia)? {
                Compartido::Marco(dir) => {
                    if let Err(error) = self.cargar(est, PAGINA) {
                        marco_de(dir).soltar_referencia();
                        return Err(Falta::Memoria(error));
                    }
                    if let Err(error) = self.poner_entrada(est, pagina, dir.0 | PRESENTE | COPIAR, emergencia) {
                        marco_de(dir).soltar_referencia();
                        self.descargar(est, PAGINA);
                        return Err(Falta::Memoria(error));
                    }
                    let e = dir.0 | PRESENTE | COPIAR;
                    if acceso == Acceso::Leer {
                        return Ok(PaginaLista { fisica: dir, escribible: false });
                    }
                    let e = self.romper_copia(est, pagina, e, emergencia).map_err(Falta::Memoria)?;
                    return Ok(PaginaLista { fisica: DirFisica(e & DIRECCION), escribible: true });
                }
                Compartido::Copia(dir) => {
                    // El marco nuevo ya tiene la copia; se adopta como propio.
                    let resultado = self.cargar(est, PAGINA).and_then(|()| {
                        marco_de(dir).obtener_referencia();
                        self.adoptar(dir, pagina);
                        self.poner_entrada(est, pagina, dir.0 | PRESENTE, emergencia).map(|_| ())
                    });
                    if let Err(error) = resultado {
                        let marco = marco_de(dir);
                        if marco.referencias().load(Ordering::Acquire) != 0 {
                            marco.soltar_referencia();
                            self.descargar(est, PAGINA);
                        }
                        fisica::liberar_pagina(dir);
                        return Err(Falta::Memoria(error));
                    }
                    self.listar(dir, Entrada::Activa);
                    if est.cero_mapeada {
                        Self::actuar_en_mapeos(est, pagina, pagina + 1, AccionTablas::Quitar);
                    }
                    return Ok(PaginaLista { fisica: dir, escribible: true });
                }
                Compartido::Ausente => {}
            }
        }
        match acceso {
            Acceso::Leer => Ok(PaginaLista { fisica: pagina_cero().map_err(Falta::Memoria)?, escribible: false }),
            Acceso::Escribir => {
                let dir = self.nueva_pagina(est, pagina, None, 0, emergencia).map_err(Falta::Memoria)?;
                Ok(PaginaLista { fisica: dir, escribible: true })
            }
        }
    }

    /// Resuelve una página de esta raíz para un fallo o un llenado de mapeo e
    /// instala el resultado con `instalar` sin soltar el cerrojo del objeto
    /// (así el marco no puede desaparecer entre resolver e instalar).
    ///
    /// `instalar` recibe también, con su número de página, las de `vecinas`
    /// (`VECINAS` como mucho) que ya están en el objeto, para que tocarlas no
    /// cueste otro fallo. Aquí no se crea, se pide ni se cambia ninguna. Las
    /// que se comparten por copia al escribir van solo con `compartidas`:
    /// donde se puede escribir, instalarlas obligaría a quitarlas al copiarlas.
    pub(super) fn resolver_e_instalar(
        &self,
        pagina: u64,
        acceso: Acceso,
        emergencia: bool,
        vecinas: Range<u64>,
        compartidas: bool,
        instalar: &mut dyn FnMut(PaginaLista, &[(u64, PaginaLista)]) -> Result<(), Error>,
    ) -> Result<(), Falta> {
        let mut est = self.estado.lock();
        let lista = self.pagina_en(&mut *est, pagina, acceso, false, emergencia)?;
        if es_pagina_cero(lista.fisica) {
            est.cero_mapeada = true;
        }
        let mut cercanas = [(pagina, lista); VECINAS as usize];
        let mut cantidad = 0;
        self.vecinas_listas(&est, vecinas, compartidas, &mut |vecina, lista| {
            if vecina != pagina && cantidad < cercanas.len() {
                cercanas[cantidad] = (vecina, lista);
                cantidad += 1;
            }
        });
        instalar(lista, &cercanas[..cantidad]).map_err(Falta::Memoria)
    }

    /// Llama a `poner` con cada página de `vecinas` que se puede mapear para
    /// leer tal como está.
    fn vecinas_listas(&self, est: &Estado, vecinas: Range<u64>, compartidas: bool, poner: &mut dyn FnMut(u64, PaginaLista)) {
        let hasta = vecinas.end.min(est.tamano / PAGINA);
        match &self.clase {
            Clase::Fisica { base, .. } | Clase::Contigua { base, .. } => {
                for pagina in vecinas.start..hasta {
                    poner(pagina, PaginaLista { fisica: DirFisica(base.0 + pagina * PAGINA), escribible: true });
                }
            }
            Clase::Anonima | Clase::Paginada(_) => {
                let paginada = self.es_paginada();
                est.paginas.recorrer(vecinas.start, hasta, &mut |pagina, celda| {
                    let e = celda.load(Ordering::Relaxed);
                    // Una `GUARDANDO` está fuera de las tablas a propósito.
                    if e & (PRESENTE | GUARDANDO) == PRESENTE && (compartidas || e & COPIAR == 0) {
                        poner(pagina, lista_para_leer(e, paginada));
                    }
                });
            }
            Clase::Rebanada { .. } => {}
        }
    }

    /// Caché a usar en los mapeos.
    pub(super) fn cache_de_mapeo(&self) -> Cache {
        self.cache()
    }

    // --- Lectura y escritura desde el núcleo -------------------------------

    /// Lee `destino.len()` bytes desde `desplazamiento`. Puede esperar al
    /// paginador (interrumpible). No se llama con cerrojos de memoria tomados.
    pub fn leer(&self, desplazamiento: u64, destino: &mut [u8]) -> Result<(), Error> {
        let (inicio_pagina, _) = self.rango_en_raiz(desplazamiento, destino.len() as u64)?;
        let (raiz, base) = self.raiz_y_base();
        let inicio = base * PAGINA + desplazamiento;
        debug_assert_eq!(inicio / PAGINA, inicio_pagina);
        raiz.copiar_raiz(inicio, Copia::Leer(destino))
    }

    /// Escribe `origen` desde `desplazamiento` (copia al escribir, demanda y
    /// paginador como un acceso de programa).
    pub fn escribir(&self, desplazamiento: u64, origen: &[u8]) -> Result<(), Error> {
        self.rango_en_raiz(desplazamiento, origen.len() as u64)?;
        if let Clase::Fisica { solo_lectura: true, .. } = self.raiz_y_base().0.clase {
            return Err(Error::SinDerechos);
        }
        let (raiz, base) = self.raiz_y_base();
        raiz.copiar_raiz(base * PAGINA + desplazamiento, Copia::Escribir(origen))
    }

    fn copiar_raiz(&self, inicio: u64, mut copia: Copia<'_>) -> Result<(), Error> {
        let largo = copia.largo();
        if largo == 0 {
            return Ok(());
        }
        if !self.es_de_ram() {
            return Err(Error::NoSoportado);
        }
        let mut hecho = 0u64;
        let mut paciencia = Paciencia::nueva();
        while hecho < largo {
            let reserva = paciencia.usar_reserva();
            let pausa = {
                let mut est = self.estado.lock();
                let mut paginas_en_tramo = 0;
                let mut pausa = None;
                while hecho < largo && paginas_en_tramo < PAGINAS_POR_TRAMO {
                    let posicion = inicio + hecho;
                    let pagina = posicion / PAGINA;
                    let dentro = posicion % PAGINA;
                    let n = (PAGINA - dentro).min(largo - hecho);
                    let acceso = if copia.escribe() { Acceso::Escribir } else { Acceso::Leer };
                    let completa = dentro == 0 && n == PAGINA;
                    match self.pagina_en(&mut *est, pagina, acceso, completa, reserva) {
                        Ok(lista) => {
                            copia.mover(lista.fisica, dentro, hecho, n);
                            hecho += n;
                            paginas_en_tramo += 1;
                        }
                        Err(Falta::Esperar(e)) => {
                            pausa = Some(Pausa::Esperar(e));
                            break;
                        }
                        Err(Falta::Memoria(e)) => {
                            pausa = Some(Pausa::Memoria(e));
                            break;
                        }
                        Err(falta) => return Err(falta.como_error()),
                    }
                }
                pausa
            };
            atender_pausa(pausa, &mut paciencia)?;
        }
        Ok(())
    }

    // --- Operaciones sobre rangos ------------------------------------------

    /// Quita las páginas `[desde, hasta)` de esta raíz: las saca de las
    /// tablas, del árbol y de las listas, y libera los marcos que nadie más
    /// tiene. Las pedidas y fallidas se borran (quien espere vuelve a pedir) y
    /// las guardadas sueltan su ranura.
    /// Con `solo_limpias` deja las sucias y las que están en escritura de vuelta.
    fn quitar_paginas(&self, est: &mut Estado, desde: u64, hasta: u64, fijadas: Fijadas, solo_limpias: bool) -> Result<(), Error> {
        let afectada = |e: u64| e & PRESENTE != 0 && !(solo_limpias && e & (SUCIA | ESCRIBIENDO) != 0);
        if fijadas == Fijadas::Fallar {
            let mut hay_fijada = false;
            est.paginas.recorrer(desde, hasta, &mut |_, celda| {
                let e = celda.load(Ordering::Relaxed);
                if afectada(e) && (e & BLOQUEADA != 0 || marco_de(DirFisica(e & DIRECCION)).esta_fijado()) {
                    hay_fijada = true;
                }
            });
            if hay_fijada {
                return Err(Error::EstadoIncorrecto);
            }
        }
        // Primero las tablas (con su vaciado de TLB): después ningún mapeo
        // ve los marcos que se liberan abajo.
        Self::actuar_en_mapeos(est, desde, hasta, AccionTablas::Quitar);
        let yo = self as *const ObjetoMemoria as u64;
        let mut quitadas = 0u64;
        let (mut guardadas, mut pedidas) = (0u64, 0u64);
        let mut vistas = 0u64;
        est.paginas.recorrer(desde, hasta, &mut |_, celda| {
            vistas += 1;
            if vistas % PAGINAS_POR_TRAMO == 0 {
                preferencia();
            }
            let e = celda.load(Ordering::Relaxed);
            if e & PRESENTE == 0 {
                if e & GUARDADA != 0 {
                    respaldo::soltar_referencia(Lugar::de_bits(e));
                    guardadas += 1;
                    pedidas += u64::from(e & PEDIDA != 0);
                }
                if e & (FALLIDA | PEDIDA | GUARDADA) != 0 {
                    celda.store(0, Ordering::Relaxed);
                }
                return;
            }
            if !afectada(e) {
                return;
            }
            let dir = DirFisica(e & DIRECCION);
            let marco = marco_de(dir);
            if e & BLOQUEADA != 0 || marco.esta_fijado() {
                // Solo llega aquí con `Fijadas::PonerCero`: la página se queda
                // (un aparato o un bloqueo la usan) y se limpia.
                llenar_cero(dir);
                return;
            }
            celda.store(0, Ordering::Relaxed);
            quitadas += 1;
            if marco.dueno().load(Ordering::Acquire) == yo {
                presion::quitar_pagina(dir);
            }
            soltar_marco(dir);
        });
        self.descontar_guardadas_en(est, guardadas);
        self.descargar(est, (quitadas + pedidas) * PAGINA);
        self.podar(est, desde, hasta);
        if self.es_paginada() || pedidas != 0 {
            self.avanzar();
        }
        Ok(())
    }

    /// Ejecuta una operación de `MemoriaOperar` sobre `[desplazamiento,
    /// desplazamiento + largo)` de este objeto.
    pub fn operar(&self, operacion: comun::llamadas::OperacionMemoria, desplazamiento: u64, largo: u64) -> Result<(), Error> {
        use comun::llamadas::OperacionMemoria as Op;
        let (desde, hasta) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, base) = self.raiz_y_base();
        if desde >= hasta {
            return Ok(());
        }
        match operacion {
            Op::Cero => {
                let inicio = base * PAGINA + desplazamiento;
                raiz.operar_cero(inicio, largo)
            }
            otra => raiz.operar_paginas(otra, desde, hasta),
        }
    }

    fn operar_cero(&self, inicio: u64, largo: u64) -> Result<(), Error> {
        let fin = inicio + largo;
        let primera_completa = inicio.div_ceil(PAGINA);
        let ultima_completa = fin / PAGINA;
        let descartable = self.es_anonima() && self.estado.lock().padre.is_none();
        if !descartable || primera_completa >= ultima_completa {
            return self.copiar_raiz(inicio, Copia::Cero(largo));
        }
        if inicio < primera_completa * PAGINA {
            self.copiar_raiz(inicio, Copia::Cero(primera_completa * PAGINA - inicio))?;
        }
        {
            let mut est = self.estado.lock();
            self.quitar_paginas(&mut *est, primera_completa, ultima_completa, Fijadas::PonerCero, false)?;
        }
        if fin > ultima_completa * PAGINA {
            self.copiar_raiz(ultima_completa * PAGINA, Copia::Cero(fin - ultima_completa * PAGINA))?;
        }
        Ok(())
    }

    fn operar_paginas(&self, operacion: comun::llamadas::OperacionMemoria, desde: u64, hasta: u64) -> Result<(), Error> {
        use comun::llamadas::OperacionMemoria as Op;
        let por_arbol = matches!(self.clase, Clase::Anonima | Clase::Paginada(_));
        match operacion {
            Op::Confirmar => {
                if !por_arbol {
                    return Ok(());
                }
                let acceso = if self.es_paginada() { Acceso::Leer } else { Acceso::Escribir };
                self.recorrer_resolviendo(desde, hasta, acceso, &mut |_, _, _| Ok(()))
            }
            Op::Descartar => {
                if !por_arbol {
                    return Err(Error::NoSoportado);
                }
                let mut est = self.estado.lock();
                self.quitar_paginas(&mut *est, desde, hasta, Fijadas::Fallar, false)
            }
            Op::Bloquear => {
                if !por_arbol {
                    return Ok(());
                }
                self.recorrer_resolviendo(desde, hasta, Acceso::Leer, &mut |objeto, est, pagina| {
                    let mut e = est.paginas.obtener(pagina);
                    if e & BLOQUEADA != 0 || e & PRESENTE == 0 {
                        return Ok(());
                    }
                    if e & COPIAR != 0 {
                        e = objeto.romper_copia(est, pagina, e, false)?;
                    }
                    marco_de(DirFisica(e & DIRECCION)).fijar()?;
                    est.paginas.reemplazar(pagina, e | BLOQUEADA);
                    est.bloqueadas += 1;
                    if objeto.es_dueno(DirFisica(e & DIRECCION)) {
                        presion::quitar_pagina(DirFisica(e & DIRECCION));
                    }
                    Ok(())
                })
            }
            Op::Desbloquear => {
                if !por_arbol {
                    return Ok(());
                }
                let mut est = self.estado.lock();
                let mut sueltas = 0;
                est.paginas.recorrer(desde, hasta, &mut |_, celda| {
                    let e = celda.load(Ordering::Relaxed);
                    if e & BLOQUEADA != 0 && e & PRESENTE != 0 {
                        let dir = DirFisica(e & DIRECCION);
                        marco_de(dir).soltar_fijacion();
                        celda.store(e & !BLOQUEADA, Ordering::Relaxed);
                        sueltas += 1;
                        // Al bloquearla el objeto se la apropió.
                        self.listar(dir, Entrada::Activa);
                    }
                });
                est.bloqueadas -= sueltas;
                Ok(())
            }
            Op::Precargar => {
                if self.es_anonima() {
                    // Es una sugerencia: lo que no se pudo pedir se trae al tocarlo.
                    let _ = self.traer(desde, hasta, None, false);
                    return Ok(());
                }
                if !self.es_paginada() {
                    return Ok(());
                }
                let mut est = self.estado.lock();
                let mut pagina = desde;
                while pagina < hasta {
                    if est.paginas.obtener(pagina) == 0 {
                        match self.pedir(&mut *est, pagina) {
                            Falta::Esperar(_) => {}
                            otra => return Err(otra.como_error()),
                        }
                    }
                    pagina += 1;
                }
                Ok(())
            }
            Op::NoNecesario => {
                if !por_arbol {
                    return Ok(());
                }
                let est = self.estado.lock();
                let yo = self as *const ObjetoMemoria as u64;
                est.paginas.recorrer(desde, hasta, &mut |_, celda| {
                    let e = celda.load(Ordering::Relaxed);
                    if e & PRESENTE != 0 && e & (SUCIA | ESCRIBIENDO | BLOQUEADA) == 0 {
                        let dir = DirFisica(e & DIRECCION);
                        if marco_de(dir).dueno().load(Ordering::Acquire) == yo {
                            presion::marcar_no_necesaria(dir);
                        }
                    }
                });
                Ok(())
            }
            Op::VaciarCache => {
                if !self.es_de_ram() {
                    crate::cpu::registros::mfence();
                    return Ok(());
                }
                match &self.clase {
                    Clase::Fisica { base, .. } | Clase::Contigua { base, .. } => {
                        for p in desde..hasta {
                            vaciar_cache_marco(DirFisica(base.0 + p * PAGINA));
                        }
                    }
                    _ => {
                        let est = self.estado.lock();
                        est.paginas.recorrer(desde, hasta, &mut |_, celda| {
                            let e = celda.load(Ordering::Relaxed);
                            if e & PRESENTE != 0 {
                                vaciar_cache_marco(DirFisica(e & DIRECCION));
                            }
                        });
                    }
                }
                crate::cpu::registros::mfence();
                Ok(())
            }
            Op::Cero => unreachable!("memoria: `Cero` se atiende en `operar`"),
        }
    }

    /// Resuelve cada página de `[desde, hasta)` con `acceso` (esperando al
    /// paginador sin cerrojos) y llama a `f` con el cerrojo tomado.
    fn recorrer_resolviendo(
        &self,
        desde: u64,
        hasta: u64,
        acceso: Acceso,
        f: &mut dyn FnMut(&ObjetoMemoria, &mut Estado, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut pagina = desde;
        let mut paciencia = Paciencia::nueva();
        while pagina < hasta {
            let reserva = paciencia.usar_reserva();
            let pausa = {
                let mut est = self.estado.lock();
                let mut pausa = None;
                let tope = hasta.min(pagina + PAGINAS_POR_TRAMO);
                while pagina < tope {
                    match self.pagina_en(&mut *est, pagina, acceso, false, reserva) {
                        Ok(_) => {
                            f(self, &mut *est, pagina)?;
                            pagina += 1;
                        }
                        Err(Falta::Esperar(e)) => {
                            pausa = Some(Pausa::Esperar(e));
                            break;
                        }
                        Err(Falta::Memoria(e)) => {
                            pausa = Some(Pausa::Memoria(e));
                            break;
                        }
                        Err(falta) => return Err(falta.como_error()),
                    }
                }
                pausa
            };
            atender_pausa(pausa, &mut paciencia)?;
        }
        Ok(())
    }

    // --- Clones -------------------------------------------------------------

    /// Clon copia al escribir de `[desplazamiento, desplazamiento + largo)`:
    /// una memoria anónima nueva que ve el estado actual y después diverge.
    ///
    /// Lo que está en un respaldo no se trae: los dos apuntan a la misma ranura.
    pub fn clonar_copia(&self, desplazamiento: u64, largo: u64) -> Result<Arc<ObjetoMemoria>, Error> {
        let mut paciencia = Paciencia::nueva();
        loop {
            match self.intentar_clonar(desplazamiento, largo) {
                Err(Error::SinMemoria) => {
                    if !paciencia.esperar(false)? {
                        return Err(Error::SinMemoria);
                    }
                }
                otro => return otro,
            }
        }
    }

    fn intentar_clonar(&self, desplazamiento: u64, largo: u64) -> Result<Arc<ObjetoMemoria>, Error> {
        if desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let paginas = paginas_de(largo)?;
        let (desde, _) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, _) = self.raiz_arc();
        if !matches!(raiz.clase, Clase::Anonima | Clase::Paginada(_)) {
            return Err(Error::NoSoportado);
        }
        let grupo = grupo_actual();
        if let Some(g) = &grupo {
            presion::registrar_grupo(g)?;
        }
        let mut hijo = Estado::nuevo(paginas, Cache::Normal);
        let mut carga = Carga { grupo: grupo.as_ref(), bytes: 0 };
        let resultado = raiz.repartir_con_hijo(&mut hijo, &mut carga, desde, paginas);
        let hubo_copias = match resultado {
            Ok(hubo) => hubo,
            Err(e) => {
                liberar_arbol_hijo(&mut hijo, &mut carga);
                return Err(e);
            }
        };
        hijo.cargado = carga.bytes;
        let guardadas = hijo.guardadas;
        if let Some(g) = &grupo {
            g.sumar_guardada(guardadas * PAGINA);
        }
        // Un clon de una paginada (o de un clon suyo) mira la raíz paginada
        // para lo que no tenga; nunca forma cadenas.
        let padre_paginado = if raiz.es_paginada() {
            Some((raiz.clone(), desde))
        } else {
            raiz.estado.lock().padre.as_ref().map(|(p, b)| (p.clone(), b + desde))
        };
        if let Some((p, _)) = &padre_paginado {
            p.dependientes.fetch_add(1, Ordering::AcqRel);
        }
        hijo.padre = padre_paginado;
        let redimensionable = self.redimensionable;
        let clon = Self::construir_con(
            Clase::Anonima,
            paginas,
            redimensionable,
            Cache::Normal,
            grupo,
            raiz.id,
            hijo,
            exclusion_actual(),
        );
        if hubo_copias {
            // Se copiaron antes de que existiera su dueño: sin él, una que
            // entrara a las listas seguiría ahí después de liberada.
            let est = clon.estado.lock();
            est.paginas.recorrer(0, paginas, &mut |pagina, celda| {
                let e = celda.load(Ordering::Relaxed);
                if e & (PRESENTE | COPIAR) == PRESENTE {
                    clon.adoptar(DirFisica(e & DIRECCION), pagina);
                    clon.listar(DirFisica(e & DIRECCION), Entrada::Activa);
                }
            });
        }
        if guardadas != 0 {
            respaldo::registrar(&clon.yo)?;
            clon.registrado.store(true, Ordering::Release);
        }
        clon.politica.poner(self.politica.leer());
        Ok(clon)
    }

    /// Reparte con el árbol del hijo los marcos de `[desde, desde + paginas)`.
    /// Devuelve si alguno se copió (esos todavía no tienen dueño).
    fn repartir_con_hijo(&self, hijo: &mut Estado, carga: &mut Carga<'_>, desde: u64, paginas: u64) -> Result<bool, Error> {
        let mut est = self.estado.lock();
        let mut error = None;
        let mut hubo_compartidas = false;
        let mut hubo_copias = false;
        let hasta = desde + paginas;
        let mut vistas = 0u64;
        let anonima = self.es_anonima();
        est.paginas.recorrer(desde, hasta, &mut |pagina, celda| {
            if error.is_some() {
                return;
            }
            vistas += 1;
            if vistas % PAGINAS_POR_TRAMO == 0 {
                preferencia();
            }
            let mut e = celda.load(Ordering::Relaxed);
            let destino = pagina - desde;
            let faltan = hijo.paginas.nodos_faltantes(destino);
            if e & PRESENTE == 0 {
                // Lo ausente de una paginada se lo pide el clon a la raíz.
                if anonima && e & (GUARDADA | FALLIDA) != 0 {
                    error = repartir_sin_marco(hijo, carga, destino, faltan, e).err();
                }
                return;
            }
            if e & GUARDANDO != 0 {
                e &= !(GUARDANDO | VUELO);
                celda.store(e, Ordering::Relaxed);
                self.listar(DirFisica(e & DIRECCION), Entrada::Activa);
                respaldo::contar_cancelada();
            }
            let dir = DirFisica(e & DIRECCION);
            let marco = marco_de(dir);
            if let Err(x) = carga.sumar((faltan + 1) * PAGINA) {
                error = Some(x);
                return;
            }
            if marco.esta_fijado() || e & BLOQUEADA != 0 {
                let copia = match reservar_marco(false) {
                    Ok(c) => c,
                    Err(x) => {
                        error = Some(x);
                        return;
                    }
                };
                copiar_marco(copia, dir);
                marco_de(copia).obtener_referencia();
                if let Err(x) = hijo.paginas.poner(destino, copia.0 | PRESENTE, false) {
                    marco_de(copia).soltar_referencia();
                    fisica::liberar_pagina(copia);
                    error = Some(x);
                }
                hubo_copias = true;
                return;
            }
            marco.obtener_referencia();
            if let Err(x) = hijo.paginas.poner(destino, dir.0 | PRESENTE | COPIAR, false) {
                marco.soltar_referencia();
                error = Some(x);
                return;
            }
            celda.store(e | COPIAR, Ordering::Relaxed);
            hubo_compartidas = true;
        });
        if hubo_compartidas {
            Self::actuar_en_mapeos(&mut *est, desde, hasta, AccionTablas::SoloLectura);
        }
        match error {
            Some(e) => Err(e),
            None => Ok(hubo_copias),
        }
    }

    /// La dirección física de `[desplazamiento, desplazamiento + largo)` si el
    /// objeto (o la raíz de su rebanada) es memoria física, como los BAR de un
    /// aparato. `None` para lo demás.
    pub fn rango_fisico(&self, desplazamiento: u64, largo: u64) -> Option<u64> {
        let fin = desplazamiento.checked_add(largo)?;
        if largo == 0 || fin > self.tamano() {
            return None;
        }
        let (raiz, primera) = self.raiz_y_base();
        match raiz.clase {
            Clase::Fisica { base, .. } => Some(base.0 + primera * PAGINA + desplazamiento),
            _ => None,
        }
    }

    /// Rebanada de `[desplazamiento, desplazamiento + largo)`: comparte las páginas.
    pub fn rebanar(&self, desplazamiento: u64, largo: u64) -> Result<Arc<ObjetoMemoria>, Error> {
        if desplazamiento % PAGINA != 0 || largo % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let (desde, hasta) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, _) = self.raiz_arc();
        let paginas = hasta - desde;
        raiz.dependientes.fetch_add(1, Ordering::AcqRel);
        let cache = raiz.cache();
        let id_raiz = raiz.id;
        let estado = Estado::nuevo(0, cache);
        Ok(Self::construir(Clase::Rebanada { raiz, base: desde, paginas }, paginas, false, cache, None, id_raiz, estado))
    }

    // --- Tamaño y caché -----------------------------------------------------

    /// Cambia el tamaño (solo memorias anónimas o paginadas redimensionables).
    pub fn redimensionar(&self, tamano: u64) -> Result<(), Error> {
        if !self.redimensionable || !matches!(self.clase, Clase::Anonima | Clase::Paginada(_)) {
            return Err(Error::EstadoIncorrecto);
        }
        let nuevas = paginas_de(tamano)?;
        let mut est = self.estado.lock();
        let viejas = est.tamano / PAGINA;
        if nuevas > viejas {
            let faltan = est.paginas.nodos_para_crecer(nuevas);
            self.cargar(&mut *est, faltan * PAGINA)?;
            match est.paginas.crecer(nuevas, false) {
                Ok(creados) => {
                    if creados < faltan {
                        self.descargar(&mut *est, (faltan - creados) * PAGINA);
                    }
                }
                Err(e) => {
                    self.descargar(&mut *est, faltan * PAGINA);
                    return Err(e);
                }
            }
        } else if nuevas < viejas {
            self.quitar_paginas(&mut *est, nuevas, viejas, Fijadas::Fallar, false)?;
        }
        est.tamano = nuevas * PAGINA;
        self.tamano.store(est.tamano, Ordering::Release);
        drop(est);
        self.avanzar();
        Ok(())
    }

    /// Cambia la política de caché. Solo sin mapeos ni fijaciones, y la RAM
    /// solo admite `Normal` (el mapa directo la ve con caché normal).
    pub fn fijar_cache(&self, cache: Cache) -> Result<(), Error> {
        if matches!(self.clase, Clase::Rebanada { .. }) {
            return Err(Error::NoSoportado);
        }
        if cache != Cache::Normal && self.es_de_ram() {
            return Err(Error::ArgumentoInvalido);
        }
        let mut est = self.estado.lock();
        if self.mapeos_vivos.load(Ordering::Acquire) != 0 || est.fijadas != 0 || est.bloqueadas != 0 {
            return Err(Error::EstadoIncorrecto);
        }
        est.cache = cache;
        self.cache.store(cache_a_u32(cache), Ordering::Release);
        Ok(())
    }

    // --- Fijación para DMA --------------------------------------------------

    /// Fija las páginas de `[desplazamiento, desplazamiento + largo)` y
    /// devuelve sus marcos. Mientras la fijación exista no se recuperan, no se
    /// mueven ni se copian al escribir. Las páginas paginadas fijadas se
    /// marcan sucias (el aparato puede escribirlas).
    pub fn fijar(&self, desplazamiento: u64, largo: u64) -> Result<Fijacion, Error> {
        if largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let (desde, hasta) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, _) = self.raiz_arc();
        let cantidad = usize::try_from(hasta - desde).map_err(|_| Error::FueraDeRango)?;
        let mut paginas: Vec<DirFisica> = Vec::new();
        paginas.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        let resultado = match &raiz.clase {
            Clase::Fisica { .. } | Clase::Contigua { .. } => {
                let base = match &raiz.clase {
                    Clase::Fisica { base, .. } | Clase::Contigua { base, .. } => *base,
                    _ => unreachable!(),
                };
                let mut r = Ok(());
                let propios = raiz.marcos_propios();
                for p in desde..hasta {
                    let dir = DirFisica(base.0 + p * PAGINA);
                    // La memoria física no se mueve, y si es RAM administrada
                    // sus marcos son de otro: no se les cuenta nada.
                    if propios
                        && let Some(marco) = fisica::marco(dir)
                        && let Err(e) = marco.fijar()
                    {
                        r = Err(e);
                        break;
                    }
                    paginas.push(dir);
                }
                r
            }
            Clase::Anonima | Clase::Paginada(_) => {
                raiz.recorrer_resolviendo(desde, hasta, Acceso::Escribir, &mut |objeto, est, pagina| {
                    let mut e = est.paginas.obtener(pagina);
                    if e & COPIAR != 0 {
                        e = objeto.romper_copia(est, pagina, e, false)?;
                    }
                    let dir = DirFisica(e & DIRECCION);
                    marco_de(dir).fijar()?;
                    paginas.push(dir);
                    Ok(())
                })
            }
            Clase::Rebanada { .. } => unreachable!("memoria: la raíz de una rebanada no es una rebanada"),
        };
        let fijacion = Fijacion { objeto: raiz.clone(), paginas };
        // Se cuentan antes de revisar el resultado: si falló, soltar la
        // fijación parcial descuenta lo mismo.
        raiz.estado.lock().fijadas += fijacion.paginas.len() as u64;
        resultado.map(|()| fijacion)
    }

    /// Direcciones físicas de las páginas de `[desplazamiento,
    /// desplazamiento + largo)`. Solo para memorias cuyas páginas nunca se
    /// mueven (físicas y contiguas, o rebanadas de ellas); para las demás se
    /// usa `fijar`.
    pub fn paginas_fisicas(&self, desplazamiento: u64, largo: u64) -> Result<Vec<DirFisica>, Error> {
        let (desde, hasta) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, _) = self.raiz_y_base();
        let base = match &raiz.clase {
            Clase::Fisica { base, .. } | Clase::Contigua { base, .. } => *base,
            _ => return Err(Error::NoSoportado),
        };
        let cantidad = usize::try_from(hasta - desde).map_err(|_| Error::FueraDeRango)?;
        let mut v = Vec::new();
        v.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        v.extend((desde..hasta).map(|p| DirFisica(base.0 + p * PAGINA)));
        Ok(v)
    }

    // --- Servicio al paginador y a la recuperación -------------------------

    /// Saca hasta `destino.len()` páginas desde `desde` de esta memoria
    /// anónima (fuente de `PaginadorProveer`): las que estén se mueven (o se
    /// copian si están compartidas o fijadas) y las ausentes salen en cero.
    /// Cada marco devuelto tiene una referencia y no está en ningún árbol. Las
    /// que están en un respaldo se traen primero.
    pub(super) fn extraer_paginas(&self, desde: u64, destino: &mut [DirFisica]) -> Result<usize, Error> {
        let hasta = desde + destino.len() as u64;
        let mut est = loop {
            let mut est = self.estado.lock();
            if est.padre.is_some() {
                return Err(Error::ArgumentoInvalido);
            }
            let falta = (desde..hasta).find_map(|pagina| {
                (est.paginas.obtener(pagina) & (GUARDADA | FALLIDA | GUARDANDO) != 0)
                    .then(|| self.pagina_en(&mut est, pagina, Acceso::Leer, false, true).err())
                    .flatten()
            });
            match falta {
                None => break est,
                Some(Falta::Esperar(espera)) => {
                    drop(est);
                    espera.esperar(false)?;
                }
                Some(otra) => return Err(otra.como_error()),
            }
        };
        Self::actuar_en_mapeos(&mut *est, desde, hasta, AccionTablas::Quitar);
        let mut sacadas = 0usize;
        for pagina in desde..hasta {
            let e = est.paginas.obtener(pagina);
            let dir = if e & PRESENTE != 0 {
                let viejo = DirFisica(e & DIRECCION);
                let marco = marco_de(viejo);
                if e & (COPIAR | BLOQUEADA) != 0 || marco.esta_fijado() || marco.referencias().load(Ordering::Acquire) != 1 {
                    let copia = match reservar_marco(true) {
                        Ok(c) => c,
                        Err(e) => return if sacadas == 0 { Err(e) } else { Ok(sacadas) },
                    };
                    copiar_marco(copia, viejo);
                    marco_de(copia).obtener_referencia();
                    copia
                } else {
                    // Cambia de dueño: sale de las listas de las anónimas.
                    presion::quitar_pagina(viejo);
                    self.quitar_entrada(&mut *est, pagina);
                    self.descargar(&mut *est, PAGINA);
                    viejo
                }
            } else {
                let nuevo = match reservar_marco(true) {
                    Ok(c) => c,
                    Err(e) => return if sacadas == 0 { Err(e) } else { Ok(sacadas) },
                };
                llenar_cero(nuevo);
                marco_de(nuevo).obtener_referencia();
                nuevo
            };
            destino[sacadas] = dir;
            sacadas += 1;
        }
        Ok(sacadas)
    }

    /// Guarda en esta memoria paginada los marcos de `marcos` a partir de la
    /// página `desde` (los que ya estén se descartan) y despierta a los que
    /// esperan. Cada marco llega con una referencia, que pasa al árbol o se
    /// suelta. Devuelve las páginas guardadas.
    pub(super) fn recibir_paginas(&self, desde: u64, marcos: &[DirFisica]) -> Result<u64, Error> {
        let mut est = self.estado.lock();
        let mut guardadas = 0;
        let mut error = None;
        for (k, &dir) in marcos.iter().enumerate() {
            let pagina = desde + k as u64;
            let soltar = |dir: DirFisica| {
                soltar_marco(dir);
            };
            if error.is_some() || pagina >= est.tamano / PAGINA || est.paginas.obtener(pagina) & PRESENTE != 0 {
                soltar(dir);
                continue;
            }
            if let Err(x) = self.cargar(&mut *est, PAGINA) {
                soltar(dir);
                error = Some(x);
                continue;
            }
            self.adoptar(dir, pagina);
            match self.poner_entrada(&mut *est, pagina, dir.0 | PRESENTE, true) {
                Ok(_) => {
                    if est.cero_mapeada {
                        Self::actuar_en_mapeos(&mut *est, pagina, pagina + 1, AccionTablas::Quitar);
                    }
                    self.listar(dir, Entrada::Activa);
                    guardadas += 1;
                }
                Err(x) => {
                    self.descargar(&mut *est, PAGINA);
                    soltar(dir);
                    error = Some(x);
                }
            }
        }
        if error.is_some() && guardadas != 0 {
            // El paginador no se entera de que faltaron: las que quedaron
            // pedidas vuelven a estar ausentes, para que quien las espera las
            // pida de nuevo en vez de esperar algo que ya no viene.
            for pagina in desde..desde + marcos.len() as u64 {
                if est.paginas.obtener(pagina) & (PRESENTE | PEDIDA) == PEDIDA {
                    self.quitar_entrada(&mut *est, pagina);
                }
            }
        }
        drop(est);
        self.avanzar();
        presion::revisar();
        match error {
            Some(e) if guardadas == 0 => Err(e),
            _ => Ok(guardadas),
        }
    }

    /// `Fallar`: las páginas pedidas de `[desde, hasta)` quedan fallidas con
    /// `error` hasta que el paginador las provea o las invalide. Las que se
    /// pidieron por adelantado vuelven a estar ausentes.
    pub(super) fn fallar_paginas(&self, desde: u64, hasta: u64, error: Error) {
        let mut est = self.estado.lock();
        let marca = entrada_fallida(error);
        let mut hubo_adelantadas = false;
        est.paginas.recorrer(desde, hasta, &mut |_, celda| {
            let e = celda.load(Ordering::Relaxed);
            if e & PRESENTE == 0 && e & PEDIDA != 0 {
                let adelantada = e & ADELANTADA != 0;
                hubo_adelantadas |= adelantada;
                celda.store(if adelantada { 0 } else { marca }, Ordering::Relaxed);
            }
        });
        if hubo_adelantadas {
            self.podar(&mut *est, desde, hasta);
        }
        drop(est);
        self.avanzar();
    }

    /// `Escrito`: las páginas en escritura de vuelta de `[desde, hasta)`
    /// quedan limpias (las que se volvieron a escribir siguen sucias).
    pub(super) fn paginas_escritas(&self, desde: u64, hasta: u64) {
        let est = self.estado.lock();
        est.paginas.recorrer(desde, hasta, &mut |_, celda| {
            let e = celda.load(Ordering::Relaxed);
            if e & PRESENTE != 0 && e & ESCRIBIENDO != 0 && e & SUCIA == 0 {
                celda.store(e & !ESCRIBIENDO, Ordering::Relaxed);
            }
        });
    }

    /// `ConsultarSucias`: informa cada tramo sucio de `[desde, hasta)` con un
    /// paquete `PAGINADOR_SUCIAS`, lo pasa a escritura de vuelta y lo protege
    /// contra escritura (una escritura nueva lo vuelve a ensuciar). Un tramo
    /// cambia de estado solo después de encolar su paquete.
    pub(super) fn consultar_sucias(&self, desde: u64, hasta: u64) -> Result<(), Error> {
        let mut est = self.estado.lock();
        let mut tramos: Vec<(u64, u64)> = Vec::new();
        let mut sin_memoria = false;
        est.paginas.recorrer(desde, hasta, &mut |p, celda| {
            if celda.load(Ordering::Relaxed) & (PRESENTE | SUCIA) != PRESENTE | SUCIA || sin_memoria {
                return;
            }
            match tramos.last_mut() {
                Some((_, fin)) if *fin == p => *fin = p + 1,
                _ => {
                    if tramos.try_reserve(1).is_err() {
                        sin_memoria = true;
                        return;
                    }
                    tramos.push((p, p + 1));
                }
            }
        });
        for &(a, b) in &tramos {
            self.encolar(paquete::PAGINADOR_SUCIAS, a * PAGINA, (b - a) * PAGINA)?;
            est.paginas.recorrer(a, b, &mut |_, celda| {
                let e = celda.load(Ordering::Relaxed);
                celda.store((e & !SUCIA) | ESCRIBIENDO, Ordering::Relaxed);
            });
            Self::actuar_en_mapeos(&mut *est, a, b, AccionTablas::SoloLectura);
        }
        if sin_memoria { Err(Error::SinMemoria) } else { Ok(()) }
    }

    /// `Invalidar`: descarta las páginas limpias de `[desde, hasta)` y borra
    /// las fallidas.
    pub(super) fn invalidar_paginas(&self, desde: u64, hasta: u64) -> Result<(), Error> {
        let mut est = self.estado.lock();
        self.quitar_paginas(&mut *est, desde, hasta, Fijadas::Fallar, true)
    }

    /// Objeto dueño de un marco que está en las listas de recuperación, si
    /// todavía tiene referencias fuertes.
    ///
    /// # Seguridad
    /// `dueno` es `Marco::dueno` de un marco que está en una lista de
    /// recuperación, leído con el candado de las listas tomado y todavía
    /// tomado: el dueño solo saca sus marcos de las listas (con ese candado)
    /// antes de terminar su destrucción, así que el objeto sigue en memoria.
    pub(super) unsafe fn desde_dueno(dueno: u64) -> Option<Arc<ObjetoMemoria>> {
        if dueno == 0 {
            return None;
        }
        // SEGURIDAD: ver la sección de seguridad de la función.
        let objeto = unsafe { &*(dueno as *const ObjetoMemoria) };
        objeto.yo.upgrade()
    }

    /// Intenta recuperar el marco `dir`, que `presion` sacó de sus listas y
    /// cuyo dueño es este objeto. Si la página está en uso (o sucia, fijada,
    /// compartida) vuelve a la lista activa con el cerrojo tomado.
    pub(super) fn intentar_recuperar(&self, dir: DirFisica) -> Recuperacion {
        if !self.es_paginada() {
            return Recuperacion::Ajena;
        }
        let mut est = self.estado.lock();
        let marco = marco_de(dir);
        let pagina = u64::from(marco.desplazamiento().load(Ordering::Acquire));
        let mut e = est.paginas.obtener(pagina);
        if e & PRESENTE == 0 || DirFisica(e & DIRECCION) != dir || !self.es_dueno(dir) {
            return Recuperacion::Ajena;
        }
        if e & COPIAR != 0 && marco.referencias().load(Ordering::Acquire) == 1 {
            // Los clones que la compartían ya la soltaron.
            e &= !COPIAR;
            est.paginas.reemplazar(pagina, e);
        }
        let ocupada = e & (SUCIA | ESCRIBIENDO | BLOQUEADA | COPIAR) != 0
            || marco.esta_fijado()
            || marco.referencias().load(Ordering::Acquire) != 1;
        if ocupada || Self::usada(&est, pagina, dir) {
            self.listar(dir, Entrada::Activa);
            return Recuperacion::Activa;
        }
        // Pudo volver a las listas (al desbloquearla) antes de tomar el cerrojo.
        presion::quitar_pagina(dir);
        Self::actuar_en_mapeos(&mut *est, pagina, pagina + 1, AccionTablas::Quitar);
        self.quitar_entrada(&mut *est, pagina);
        self.descargar(&mut *est, PAGINA);
        if marco.soltar_referencia() == 0 {
            liberar_marco(dir);
        }
        Recuperacion::Recuperada
    }

    /// Páginas con marco entre las páginas `[desde, hasta)` de esta raíz.
    pub(super) fn residentes_en(&self, desde: u64, hasta: u64) -> u64 {
        match &self.clase {
            Clase::Fisica { paginas, .. } | Clase::Contigua { paginas, .. } => hasta.min(*paginas).saturating_sub(desde),
            Clase::Rebanada { raiz, base, .. } => raiz.residentes_en(base + desde, base + hasta),
            Clase::Anonima | Clase::Paginada(_) => {
                let est = self.estado.lock();
                let mut n = 0;
                est.paginas.recorrer(desde, hasta, &mut |_, c| {
                    if c.load(Ordering::Relaxed) & PRESENTE != 0 {
                        n += 1;
                    }
                });
                n
            }
        }
    }

    /// Bytes que ocupan las páginas de `[desplazamiento, desplazamiento + largo)`:
    /// con marco o guardadas en un respaldo. El objeto entero sale de sus cuentas,
    /// sin recorrerlo; ahí no van los marcos que otro objeto ya tiene cargados.
    pub fn ocupada(&self, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
        let (desde, hasta) = self.rango_en_raiz(desplazamiento, largo)?;
        let (raiz, _) = self.raiz_y_base();
        if !matches!(raiz.clase, Clase::Anonima | Clase::Paginada(_)) {
            return Ok(raiz.residentes_en(desde, hasta) * PAGINA);
        }
        let est = raiz.estado.lock();
        if desde == 0 && hasta * PAGINA >= est.tamano {
            return Ok(est.cargado.saturating_sub(est.paginas.nodos() * PAGINA) + est.guardadas * PAGINA);
        }
        let mut n = 0;
        est.paginas.recorrer(desde, hasta, &mut |_, c| {
            if c.load(Ordering::Relaxed) & (PRESENTE | GUARDADA) != 0 {
                n += 1;
            }
        });
        Ok(n * PAGINA)
    }
}

/// La página presente `e` para leerla: se mapea con escritura solo si escribir
/// en ella no exige nada antes (copiarla, o avisar al paginador).
fn lista_para_leer(e: u64, paginada: bool) -> PaginaLista {
    let escribible = e & COPIAR == 0 && !(paginada && e & SUCIA == 0);
    PaginaLista { fisica: DirFisica(e & DIRECCION), escribible }
}

/// Indica si `e` es de una página que guarda el vuelo `vuelo`.
fn es_de_vuelo(e: u64, vuelo: u16) -> bool {
    e & (PRESENTE | GUARDANDO) == PRESENTE | GUARDANDO && (e & VUELO) >> entrada::DESPLAZAMIENTO_VUELO == u64::from(vuelo)
}

/// Atiende, sin cerrojos, lo que detuvo un recorrido del núcleo. `Ok` si hay
/// que seguir.
fn atender_pausa(pausa: Option<Pausa>, paciencia: &mut Paciencia) -> Result<(), Error> {
    match pausa {
        Some(Pausa::Esperar(espera)) => espera.esperar(false),
        Some(Pausa::Memoria(error)) => if paciencia.esperar(false)? { Ok(()) } else { Err(error) },
        None => {
            preferencia();
            Ok(())
        }
    }
}

/// Carga acumulada mientras se arma el árbol de un clon todavía sin objeto.
struct Carga<'a> {
    grupo: Option<&'a Arc<Grupo>>,
    bytes: u64,
}

impl Carga<'_> {
    fn sumar(&mut self, bytes: u64) -> Result<(), Error> {
        if let Some(g) = self.grupo {
            g.cargar_memoria(bytes)?;
        }
        self.bytes += bytes;
        Ok(())
    }

    fn devolver(&mut self) {
        if let Some(g) = self.grupo {
            if self.bytes != 0 {
                g.descargar_memoria(self.bytes);
            }
        }
        self.bytes = 0;
    }
}

/// Copia al árbol de un clon una entrada sin marco: guardada (comparte la
/// ranura; si estaba pedida, el clon la pide por su cuenta) o fallida.
fn repartir_sin_marco(hijo: &mut Estado, carga: &mut Carga<'_>, destino: u64, faltan: u64, e: u64) -> Result<(), Error> {
    carga.sumar(faltan * PAGINA)?;
    if e & GUARDADA != 0 {
        respaldo::sumar_referencia(Lugar::de_bits(e))?;
    }
    if let Err(error) = hijo.paginas.poner(destino, e & !PEDIDA, false) {
        if e & GUARDADA != 0 {
            respaldo::soltar_referencia(Lugar::de_bits(e));
        }
        return Err(error);
    }
    hijo.guardadas += u64::from(e & GUARDADA != 0);
    Ok(())
}

/// Deshace el árbol de un clon que no llegó a crearse.
fn liberar_arbol_hijo(hijo: &mut Estado, carga: &mut Carga<'_>) {
    hijo.paginas.vaciar(&mut |_, e| {
        if e & PRESENTE != 0 {
            soltar_marco(DirFisica(e & DIRECCION));
        } else if e & GUARDADA != 0 {
            respaldo::soltar_referencia(Lugar::de_bits(e));
        }
    });
    carga.devolver();
}

/// Vacía de la caché de datos las líneas de un marco de RAM.
fn vaciar_cache_marco(dir: DirFisica) {
    let base = fisica_a_virtual(dir);
    let mut linea = 0usize;
    while linea < PAGINA_USIZE {
        // SEGURIDAD: `base + linea` está dentro de un marco de RAM del mapa
        // directo; `clflush` solo escribe de vuelta y descarta la línea, sin
        // cambiar su contenido.
        unsafe {
            core::arch::asm!("clflush [{}]", in(reg) base.add(linea), options(nostack, preserves_flags));
        }
        linea += 64;
    }
}

/// Operación de copia entre el núcleo y las páginas de un objeto.
enum Copia<'a> {
    Leer(&'a mut [u8]),
    Escribir(&'a [u8]),
    Cero(u64),
}

impl Copia<'_> {
    fn largo(&self) -> u64 {
        match self {
            Copia::Leer(d) => d.len() as u64,
            Copia::Escribir(o) => o.len() as u64,
            Copia::Cero(n) => *n,
        }
    }

    fn escribe(&self) -> bool {
        !matches!(self, Copia::Leer(_))
    }

    /// Copia `n` bytes entre el marco (desde `dentro`) y el búfer (desde `hecho`).
    fn mover(&mut self, marco: DirFisica, dentro: u64, hecho: u64, n: u64) {
        // SEGURIDAD (los tres casos): `marco` es una página de RAM del mapa
        // directo que el objeto tiene en su árbol (o la página cero, solo para
        // leer), viva mientras dure el cerrojo del objeto que tiene quien
        // llama; `dentro + n <= PAGINA` y `hecho + n` no pasa del largo del
        // búfer. Origen y destino no se solapan (uno es del núcleo, el otro un
        // marco de objeto).
        let pagina = fisica_a_virtual(marco);
        let (dentro, hecho, n) = (dentro as usize, hecho as usize, n as usize);
        match self {
            Copia::Leer(destino) => unsafe {
                core::ptr::copy_nonoverlapping(pagina.add(dentro), destino[hecho..hecho + n].as_mut_ptr(), n);
            },
            Copia::Escribir(origen) => unsafe {
                core::ptr::copy_nonoverlapping(origen[hecho..hecho + n].as_ptr(), pagina.add(dentro), n);
            },
            Copia::Cero(_) => unsafe {
                core::ptr::write_bytes(pagina.add(dentro), 0, n);
            },
        }
    }
}

impl Drop for ObjetoMemoria {
    fn drop(&mut self) {
        let mut est = self.estado.lock();
        let yo = self as *const ObjetoMemoria as u64;
        match &self.clase {
            Clase::Anonima | Clase::Paginada(_) => {
                let guardadas = est.guardadas;
                self.descontar_guardadas_en(&mut est, guardadas);
                let mut vistas = 0u64;
                est.paginas.vaciar(&mut |_, e| {
                    vistas += 1;
                    if vistas % 512 == 0 {
                        preferencia();
                    }
                    if e & PRESENTE == 0 {
                        if e & GUARDADA != 0 {
                            respaldo::soltar_referencia(Lugar::de_bits(e));
                        }
                        return;
                    }
                    let dir = DirFisica(e & DIRECCION);
                    let marco = marco_de(dir);
                    if marco.dueno().load(Ordering::Acquire) == yo {
                        presion::quitar_pagina(dir);
                    }
                    if e & BLOQUEADA != 0 {
                        marco.soltar_fijacion();
                    }
                    // Sin regiones no hay entradas de tablas que apunten aquí.
                    soltar_marco(dir);
                });
            }
            Clase::Contigua { base, paginas } => {
                let cantidad = usize::try_from(*paginas).expect("memoria: contigua con más páginas que `usize`");
                fisica::liberar_contiguas(*base, cantidad);
            }
            Clase::Rebanada { raiz, .. } => raiz.dependiente_soltado(),
            Clase::Fisica { .. } => {}
        }
        let cargado = est.cargado;
        self.descargar(&mut *est, cargado);
        let padre = est.padre.take();
        drop(est);
        if let Some((p, _)) = padre {
            p.dependiente_soltado();
        }
        if self.paginado().is_some() {
            // Si nadie lo avisó todavía (por ejemplo, el último que la tenía
            // era un clon), se avisa ahora: ya no queda nada.
            self.sin_manijas.store(true, Ordering::Release);
            self.mapeos_vivos.store(0, Ordering::Release);
            self.dependientes.store(0, Ordering::Release);
            self.revisar_cerrada();
        }
        if let Some(funcion) = self.al_desaparecer.intentar_obtener() {
            funcion();
        }
    }
}

impl Objeto for ObjetoMemoria {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Memoria
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.id_padre
    }

    fn al_cerrar_ultima_manija(&self) {
        self.sin_manijas.store(true, Ordering::Release);
        self.revisar_cerrada();
    }

    fn derechos_por_defecto(&self) -> u32 {
        let base = derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::MAPEAR
            | derechos::ESPERAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES;
        match self.raiz_y_base().0.clase {
            Clase::Fisica { solo_lectura: true, .. } => base,
            Clase::Fisica { .. } | Clase::Contigua { .. } => base | derechos::ESCRIBIR,
            _ => base | derechos::ESCRIBIR | derechos::EJECUTAR,
        }
    }
}
