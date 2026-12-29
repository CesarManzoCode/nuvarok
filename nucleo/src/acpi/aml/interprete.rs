//! Estado del intérprete, llamadas a métodos y lectura y escritura de objetos
//! con las reglas de `Store` y `CopyObject` (ACPI 6.x, 19.3.5).

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use super::analisis::{Codigo, Flujo, Marco};
use super::espacio::{EspacioNombres, IdNodo};
use super::nombres::{NombreAml, Segmento};
use super::objetos::{Dato, MutexAml, Nativo, Objeto, Referencia, prestar, prestar_mut};
use super::operaciones;
use super::pila::{self, PilaAml};
use super::regiones::{ManejadorRegion, Servidor};
use super::valor::Valor;
use super::{ErrorAml, MARGEN_PILA, MAX_CEDIDOS, PASO_CESION_NS, PLAZO_OTRA_EVALUACION_NS, MAX_ANIDAMIENTO, MAX_ESPERA_CANDADO_GLOBAL_MS, MAX_PROFUNDIDAD_LLAMADAS, TAMANO_PILA, TipoObjeto, Ubicacion};

/// Cadenas de `\_OSI` que se responden con verdadero: las de cada versión de
/// Windows, como hacen los sistemas grandes, porque el firmware moderno solo
/// habilita lo suyo cuando las ve; y las capacidades que el sistema ofrece.
const CADENAS_OSI: &[&[u8]] = &[
    b"Windows 2000",
    b"Windows 2001",
    b"Windows 2001 SP1",
    b"Windows 2001.1",
    b"Windows 2001 SP2",
    b"Windows 2001.1 SP1",
    b"Windows 2006",
    b"Windows 2006.1",
    b"Windows 2006 SP1",
    b"Windows 2006 SP2",
    b"Windows 2009",
    b"Windows 2012",
    b"Windows 2013",
    b"Windows 2015",
    b"Windows 2016",
    b"Windows 2017",
    b"Windows 2017.2",
    b"Windows 2018",
    b"Windows 2018.2",
    b"Windows 2019",
    b"Windows 2020",
    b"Windows 2021",
    b"Windows 2022",
    b"Module Device",
    b"Processor Device",
    b"3.0 Thermal Model",
    b"Extended Address Space Descriptor",
];

/// Valor de `\_REV`.
const REVISION_OS: u64 = 2;
/// Valor de `\_OS`.
const NOMBRE_OS: &[u8] = b"Microsoft Windows NT";
/// Cada cuánto se reintenta el candado global del firmware, en µs.
const PASO_CANDADO_GLOBAL_US: u64 = 50;
/// Bit GBL_RLS de PM1 control.
const PM1_GBL_RLS: u64 = 1 << 2;
/// Bit SLP_EN de PM1 control (nunca se escribe en 1 desde aquí).
const PM1_SLP_EN: u64 = 1 << 13;

/// Una tabla de definiciones cargada (DSDT, SSDT, PSDT o de `Load`).
pub(super) struct TablaAml {
    pub(super) firma: [u8; 4],
    /// Nombre para los mensajes: `DSDT`, `SSDT#2`, `Load#1`.
    pub(super) etiqueta: String,
    pub(super) codigo: Codigo,
    /// `false` después de `Unload`.
    pub(super) viva: bool,
}

/// Dónde se guarda un resultado (SuperName o Target).
pub(super) enum Destino {
    /// Target nulo: el resultado se descarta.
    Nada,
    /// El objeto `Debug`: el valor se registra.
    Depuracion,
    Local(usize),
    Arg(usize),
    Nodo(IdNodo),
    Referencia(Referencia),
}

/// Lo propio de una evaluación, guardado mientras otra usa el intérprete.
struct Contexto {
    pila: PilaAml,
    limite_pila: usize,
    profundidad: usize,
    mutex_tomados: Vec<IdNodo>,
    global_cuenta: u32,
    en_curso: Vec<IdNodo>,
    vence: i64,
}

pub(super) struct Interprete {
    pub(super) espacio: EspacioNombres,
    pub(super) tablas: Vec<TablaAml>,
    /// La DSDT es de revisión 1: los enteros son de 32 bits.
    pub(super) entero_32: bool,
    pila: PilaAml,
    limite_pila: usize,
    profundidad: usize,
    /// Páginas físicas mapeadas sin caché para regiones (página → dirección virtual).
    pub(super) paginas: BTreeMap<u64, usize>,
    pub(super) manejadores: BTreeMap<u8, Box<dyn ManejadorRegion>>,
    /// `_REG(espacio, 1)` ya ejecutados: (nodo del aparato, espacio).
    pub(super) reg_conectados: BTreeSet<(IdNodo, u8)>,
    /// Mutex tomados por la evaluación en curso.
    mutex_tomados: Vec<IdNodo>,
    /// Cuántos dueños tiene el candado global del firmware en esta evaluación.
    global_cuenta: u32,
    /// Cadenas de `\_OSI` ya registradas (para registrar cada una una sola vez).
    osi_vistas: BTreeSet<Vec<u8>>,
    /// Métodos en curso de esta evaluación, del de afuera al de adentro.
    en_curso: Vec<IdNodo>,
    /// Instante en que vence esta evaluación (0 = sin plazo propio).
    vence: i64,
    /// Ya está en `INTERPRETE`: se puede ceder.
    pub(super) publicado: bool,
    /// Evaluaciones que esperan algo de afuera con el intérprete suelto.
    cedidos: usize,
    /// Métodos en curso de esas evaluaciones: nadie más entra a ellos.
    metodos_cedidos: Vec<IdNodo>,
    /// Cuántas de ellas tienen el candado global del firmware.
    globales_cedidos: usize,
    pilas_libres: Vec<PilaAml>,
    /// Controladores de modo usuario que atienden espacios de regiones.
    pub(super) servidores: Vec<Servidor>,
}

// SEGURIDAD: el intérprete tiene grafos de `Rc` y `RefCell` que no son
// seguros entre hilos por separado, pero nunca salen de él: vive dentro del
// cerrojo `INTERPRETE`, toda función pública lo usa solo con el cerrojo
// tomado y devuelve datos propios (`Valor`, `String`, `Vec`) sin nada
// compartido. Así el grafo entero pasa de un hilo a otro como una unidad, con
// el cerrojo dando el orden entre accesos. Los manejadores son `Send` por su
// propio contrato y las tablas son `&'static [u8]`.
unsafe impl Send for Interprete {}

impl Interprete {
    pub(super) fn nuevo() -> Result<Interprete, ErrorAml> {
        let mut interprete = Interprete {
            espacio: EspacioNombres::nuevo(),
            tablas: Vec::new(),
            entero_32: false,
            pila: PilaAml::nueva(TAMANO_PILA)?,
            limite_pila: 0,
            profundidad: 0,
            paginas: BTreeMap::new(),
            manejadores: BTreeMap::new(),
            reg_conectados: BTreeSet::new(),
            mutex_tomados: Vec::new(),
            global_cuenta: 0,
            osi_vistas: BTreeSet::new(),
            en_curso: Vec::new(),
            vence: 0,
            publicado: false,
            cedidos: 0,
            metodos_cedidos: Vec::new(),
            globales_cedidos: 0,
            pilas_libres: Vec::new(),
            servidores: Vec::new(),
        };
        interprete.crear_predefinidos()?;
        Ok(interprete)
    }

    /// Objetos que existen antes de cargar las tablas (ACPI 6.x, 5.3.1 y 5.7).
    fn crear_predefinidos(&mut self) -> Result<(), ErrorAml> {
        let raiz = self.espacio.raiz();
        let predefinidos: [(Segmento, Objeto); 9] = [
            (*b"_GPE", Objeto::Ambito),
            (*b"_PR_", Objeto::Ambito),
            (*b"_SB_", Objeto::Dispositivo),
            (*b"_SI_", Objeto::Ambito),
            (*b"_TZ_", Objeto::Ambito),
            (
                *b"_GL_",
                Objeto::Mutex(MutexAml {
                    cuenta: 0,
                    global: true,
                }),
            ),
            (
                *b"_OSI",
                Objeto::Nativo(Nativo {
                    argumentos: 1,
                    funcion: osi,
                }),
            ),
            (*b"_OS_", Objeto::Dato(Dato::cadena(NOMBRE_OS.to_vec()))),
            (*b"_REV", Objeto::Dato(Dato::Entero(REVISION_OS))),
        ];
        for (nombre, objeto) in predefinidos {
            self.espacio.crear(raiz, nombre, objeto, None)?;
        }
        Ok(())
    }

    // --- Pila y fin de evaluación ------------------------------------------------------

    /// Ejecuta `f` en la pila del intérprete y, al terminar, suelta lo que la
    /// evaluación haya dejado tomado.
    pub(super) fn en_su_pila<R>(&mut self, f: impl FnOnce(&mut Interprete) -> Result<R, ErrorAml>) -> Result<R, ErrorAml> {
        let tope = self.pila.tope();
        self.limite_pila = self.pila.base() + MARGEN_PILA;
        pila::ejecutar(tope, || {
            let resultado = f(self);
            self.terminar_evaluacion();
            resultado
        })
    }

    /// Error si queda menos de `MARGEN_PILA` en la pila del intérprete.
    pub(super) fn comprobar_pila(&self) -> Result<(), ErrorAml> {
        if pila::posicion_actual() < self.limite_pila {
            return Err(fallo!(Limite, "el anidamiento del AML agotó la pila del intérprete"));
        }
        Ok(())
    }

    /// Suelta los mutex y el candado global que una evaluación dejó tomados.
    pub(super) fn terminar_evaluacion(&mut self) {
        let tomados = core::mem::take(&mut self.mutex_tomados);
        for id in tomados {
            if let Some(Objeto::Mutex(m)) = self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
                m.cuenta = 0;
            }
            crate::aviso!(
                "AML: el mutex {} quedó tomado al terminar la evaluación; se suelta",
                self.espacio.ruta(id)
            );
        }
        if self.global_cuenta > 0 {
            crate::aviso!("AML: el candado global del firmware quedó tomado al terminar la evaluación; se suelta");
            self.global_cuenta = 1;
            self.liberar_global();
        }
        self.profundidad = 0;
        self.en_curso.clear();
        self.vence = 0;
    }

    // --- Ceder el intérprete ------------------------------------------------------------

    /// `true` si esta evaluación puede dormir y dejarle el intérprete a otra:
    /// hay hilos, las interrupciones están habilitadas y no hay demasiadas
    /// evaluaciones a medias.
    pub(super) fn puede_ceder(&self) -> bool {
        self.publicado
            && self.cedidos < MAX_CEDIDOS
            && !crate::tareas::hilo_actual_crudo().is_null()
            && crate::cpu::registros::interrupciones_habilitadas()
    }

    /// Corre `espera` con el intérprete suelto: otra evaluación puede correr
    /// mientras tanto, con otra pila. Lo propio de esta (pila, profundidad,
    /// mutex, candado global, plazo) se guarda aparte y vuelve al terminar.
    ///
    /// Quien llama no tiene prestado ningún `RefCell` ni guarda referencias a
    /// nodos: después de ceder, cualquier objeto pudo cambiar o desaparecer.
    #[inline(never)]
    pub(super) fn ceder<R>(&mut self, espera: impl FnOnce() -> R) -> Result<R, ErrorAml> {
        if !self.puede_ceder() {
            return Err(fallo!(
                Limite,
                "el AML necesita esperar y no puede: {} evaluaciones a medias, o no hay hilos todavía",
                self.cedidos
            ));
        }
        let otra = match self.pilas_libres.pop() {
            Some(p) => p,
            None => PilaAml::nueva(TAMANO_PILA)?,
        };
        let mio = Contexto {
            pila: core::mem::replace(&mut self.pila, otra),
            limite_pila: core::mem::replace(&mut self.limite_pila, 0),
            profundidad: core::mem::replace(&mut self.profundidad, 0),
            mutex_tomados: core::mem::take(&mut self.mutex_tomados),
            global_cuenta: core::mem::replace(&mut self.global_cuenta, 0),
            en_curso: core::mem::take(&mut self.en_curso),
            vence: core::mem::replace(&mut self.vence, 0),
        };
        self.cedidos += 1;
        self.metodos_cedidos.extend_from_slice(&mio.en_curso);
        if mio.global_cuenta > 0 {
            self.globales_cedidos += 1;
        }

        // El compilador debe dar por leído y cambiado todo el intérprete aquí.
        let propio: *mut Interprete = self;
        let _ = core::hint::black_box(propio);
        // SEGURIDAD: este hilo tiene `INTERPRETE` por la guarda de
        // `con_interprete` (`publicado` lo asegura) y no toca `self` hasta
        // retomarlo; el estado queda como el de un intérprete sin evaluación.
        unsafe { super::INTERPRETE.soltar_prestado() };
        let resultado = espera();
        // SEGURIDAD: es el mismo hilo que lo soltó en la línea de arriba.
        unsafe { super::INTERPRETE.retomar_prestado() };
        let _ = core::hint::black_box(propio);

        if mio.global_cuenta > 0 {
            self.globales_cedidos = self.globales_cedidos.saturating_sub(1);
        }
        for id in &mio.en_curso {
            if let Some(i) = self.metodos_cedidos.iter().position(|m| m == id) {
                self.metodos_cedidos.swap_remove(i);
            }
        }
        self.cedidos = self.cedidos.saturating_sub(1);
        let prestada = core::mem::replace(&mut self.pila, mio.pila);
        if self.pilas_libres.is_empty() && self.pilas_libres.try_reserve(1).is_ok() {
            // Una de repuesto; las demás se devuelven a la memoria.
            self.pilas_libres.push(prestada);
        }
        self.limite_pila = mio.limite_pila;
        self.profundidad = mio.profundidad;
        self.mutex_tomados = mio.mutex_tomados;
        self.global_cuenta = mio.global_cuenta;
        self.en_curso = mio.en_curso;
        self.vence = mio.vence;
        Ok(resultado)
    }

    /// Cede en pasos cortos hasta que `listo` o hasta `plazo_ns`. `false` si venció.
    fn ceder_hasta(&mut self, plazo_ns: u64, listo: impl Fn(&Interprete) -> bool) -> Result<bool, ErrorAml> {
        let limite = crate::reloj::monotonico().saturating_add(i64::try_from(plazo_ns).unwrap_or(i64::MAX));
        loop {
            if listo(self) {
                return Ok(true);
            }
            if crate::reloj::monotonico() >= limite {
                return Ok(false);
            }
            self.comprobar_plazo()?;
            self.ceder(|| crate::tareas::espera::dormir_ns(PASO_CESION_NS))?;
        }
    }

    /// Pone el plazo de la evaluación que empieza (0 = ninguno).
    pub(super) fn fijar_plazo(&mut self, plazo_ns: u64) {
        self.vence = match plazo_ns {
            0 => 0,
            p => crate::reloj::monotonico().saturating_add(i64::try_from(p).unwrap_or(i64::MAX)).max(1),
        };
    }

    /// Error si venció el plazo de la evaluación.
    pub(super) fn comprobar_plazo(&self) -> Result<(), ErrorAml> {
        if self.vence != 0 && crate::reloj::monotonico() >= self.vence {
            return Err(fallo!(TiempoAgotado, "venció el plazo de la evaluación"));
        }
        Ok(())
    }

    /// Completa la ubicación de un error que todavía no la tiene.
    pub(super) fn ubicar(&self, mut error: ErrorAml, m: &Marco, desplazamiento: usize) -> ErrorAml {
        if error.ubicacion.is_none() {
            error.ubicacion = Some(Ubicacion {
                tabla: self
                    .tablas
                    .get(usize::from(m.tabla))
                    .map(|t| t.etiqueta.clone())
                    .unwrap_or_default(),
                desplazamiento,
                metodo: match m.metodo {
                    Some(id) => self.espacio.ruta(id),
                    None => String::from("(carga de la tabla)"),
                },
            });
        }
        error
    }

    /// Ones con el ancho de los enteros de esta DSDT.
    pub(super) fn ones(&self) -> u64 {
        if self.entero_32 { 0xFFFF_FFFF } else { u64::MAX }
    }

    /// Recorta un entero al ancho de esta DSDT.
    pub(super) fn recortar(&self, valor: u64) -> u64 {
        valor & self.ones()
    }

    /// Verdadero o falso de AML (Ones o 0).
    pub(super) fn logico(&self, valor: bool) -> Dato {
        Dato::Entero(if valor { self.ones() } else { 0 })
    }

    // --- Nombres ---------------------------------------------------------------------

    /// Busca un nombre desde el ámbito del marco y sigue los alias.
    pub(super) fn buscar(&self, ambito: IdNodo, nombre: &NombreAml) -> Option<IdNodo> {
        self.espacio
            .buscar(ambito, nombre)
            .and_then(|id| self.espacio.seguir_alias(id))
    }

    /// Hijo directo (sin búsqueda hacia arriba), siguiendo alias.
    pub(super) fn hijo(&self, id: IdNodo, nombre: &Segmento) -> Option<IdNodo> {
        self.espacio
            .hijo(id, nombre)
            .and_then(|h| self.espacio.seguir_alias(h))
    }

    /// Busca una ruta escrita como texto, siempre desde la raíz.
    pub(super) fn buscar_texto(&self, ruta: &str) -> Result<IdNodo, ErrorAml> {
        let mut nombre = NombreAml::desde_texto(ruta)?;
        if nombre.subir != 0 {
            return Err(fallo!(ArgumentoInvalido, "la ruta \"{}\" debe ser absoluta", ruta));
        }
        nombre.absoluto = true;
        self.buscar(self.espacio.raiz(), &nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "no existe {}", ruta))
    }

    /// Todos los objetos con su ruta y su tipo, sin la raíz.
    pub(super) fn listar(&self) -> Vec<(String, TipoObjeto)> {
        self.espacio
            .preorden()
            .into_iter()
            .skip(1)
            .filter_map(|id| {
                let tipo = self.espacio.objeto(id)?.tipo();
                Some((self.espacio.ruta(id), tipo))
            })
            .collect()
    }

    /// Tipo del objeto de un nodo (siguiendo alias).
    pub(super) fn tipo_nodo(&self, id: IdNodo) -> Result<TipoObjeto, ErrorAml> {
        self.espacio
            .seguir_alias(id)
            .and_then(|real| self.espacio.objeto(real))
            .map(|o| o.tipo())
            .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))
    }

    // --- Evaluación desde afuera ------------------------------------------------------

    /// Evalúa la ruta pedida desde afuera y entrega el resultado como `Valor`.
    pub(super) fn evaluar_ruta(&mut self, ruta: &str, argumentos: &[Valor]) -> Result<Valor, ErrorAml> {
        let id = self.buscar_texto(ruta)?;
        let resultado = (|| {
            let mut datos = Vec::new();
            for a in argumentos {
                datos.push(self.de_valor(a, 0)?);
            }
            let dato = self.evaluar_nodo(id, datos)?;
            self.a_valor(&dato, 0)
        })();
        if let Err(e) = &resultado {
            crate::error!("AML: falló la evaluación de {}: {}", self.espacio.ruta(id), e);
        }
        resultado
    }

    /// Evalúa un nodo: si es un método lo ejecuta; si no, devuelve su valor.
    pub(super) fn evaluar_nodo(&mut self, id: IdNodo, argumentos: Vec<Dato>) -> Result<Dato, ErrorAml> {
        let id = self
            .espacio
            .seguir_alias(id)
            .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))?;
        let esperados = match self.espacio.objeto(id) {
            Some(Objeto::Metodo(m)) => Some(usize::from(m.argumentos)),
            Some(Objeto::Nativo(n)) => Some(usize::from(n.argumentos)),
            Some(_) => None,
            None => return Err(fallo!(NoEncontrado, "el objeto ya no existe")),
        };
        match esperados {
            Some(esperados) => {
                let mut argumentos = argumentos;
                if argumentos.len() != esperados {
                    crate::aviso!(
                        "AML: {} espera {} argumentos y recibe {}; {}",
                        self.espacio.ruta(id),
                        esperados,
                        argumentos.len(),
                        if argumentos.len() > esperados {
                            "se ignoran los demás"
                        } else {
                            "los que faltan quedan sin iniciar"
                        }
                    );
                    argumentos.truncate(esperados);
                }
                self.invocar(id, argumentos)
            }
            None => {
                if !argumentos.is_empty() {
                    crate::aviso!(
                        "AML: {} no es un método; se ignoran sus argumentos",
                        self.espacio.ruta(id)
                    );
                }
                self.valor_nodo(id)
            }
        }
    }

    /// Evalúa el hijo `nombre` de `id` si existe (sin búsqueda hacia arriba).
    pub(super) fn evaluar_hijo(&mut self, id: IdNodo, nombre: &Segmento) -> Result<Option<Dato>, ErrorAml> {
        match self.hijo(id, nombre) {
            Some(h) => Ok(Some(self.evaluar_nodo(h, Vec::new())?)),
            None => Ok(None),
        }
    }

    /// Evalúa el hijo `nombre` de `id` como entero, si existe.
    pub(super) fn entero_hijo(&mut self, id: IdNodo, nombre: &Segmento) -> Result<Option<u64>, ErrorAml> {
        match self.evaluar_hijo(id, nombre)? {
            Some(dato) => Ok(Some(self.a_entero(dato)?)),
            None => Ok(None),
        }
    }

    /// Ejecuta un método desde la raíz de una evaluación (una llamada del
    /// núcleo, un `_INI`, un `_REG`), con los argumentos dados.
    /// Si ya hay un método en curso (un `_REG` que dispara un `Load`), no se
    /// suelta nada al terminar: lo hace la evaluación de afuera.
    pub(super) fn ejecutar_metodo(&mut self, id: IdNodo, argumentos: Vec<Dato>) -> Result<Dato, ErrorAml> {
        let es_raiz = self.profundidad == 0;
        let resultado = self.invocar(id, argumentos);
        if es_raiz {
            self.terminar_evaluacion();
        }
        resultado
    }

    /// `true` si no hay ningún método en curso.
    pub(super) fn sin_metodo_en_curso(&self) -> bool {
        self.profundidad == 0
    }

    /// El objeto `nombre` de adentro de `base`, sin buscar hacia arriba ni
    /// salir de ella.
    pub(super) fn relativo(&self, base: IdNodo, nombre: &str) -> Result<IdNodo, ErrorAml> {
        let n = NombreAml::desde_texto(nombre)?;
        if n.absoluto || n.subir != 0 || n.segmentos.is_empty() {
            return Err(fallo!(ArgumentoInvalido, "el nombre \"{}\" debe ser relativo al aparato", nombre));
        }
        n.segmentos
            .iter()
            .try_fold(base, |id, s| self.hijo(id, s))
            .ok_or_else(|| fallo!(NoEncontrado, "{} no tiene {}", self.espacio.ruta(base), nombre))
    }

    /// Cuántos argumentos toma `nombre` del aparato `ruta`: 0 si no es un método.
    pub(super) fn argumentos_relativo(&self, ruta: &str, nombre: &str) -> Result<usize, ErrorAml> {
        let id = self.relativo(self.buscar_texto(ruta)?, nombre)?;
        Ok(match self.espacio.objeto(id) {
            Some(Objeto::Metodo(m)) => usize::from(m.argumentos),
            Some(Objeto::Nativo(n)) => usize::from(n.argumentos),
            _ => 0,
        })
    }

    /// Evalúa `nombre` dentro del aparato `ruta`, con plazo.
    pub(super) fn evaluar_relativo(&mut self, ruta: &str, nombre: &str, argumentos: &[Valor], plazo_ns: u64) -> Result<Valor, ErrorAml> {
        let base = self.buscar_texto(ruta)?;
        let id = self.relativo(base, nombre)?;
        self.fijar_plazo(plazo_ns);
        let resultado = (|| {
            let mut datos = Vec::new();
            for a in argumentos {
                datos.push(self.de_valor(a, 0)?);
            }
            let dato = self.evaluar_nodo(id, datos)?;
            self.a_valor(&dato, 0)
        })();
        if let Err(e) = &resultado {
            crate::error!("AML: falló la evaluación de {}: {}", self.espacio.ruta(id), e);
        }
        resultado
    }

    // --- Llamadas ------------------------------------------------------------------

    /// Ejecuta un método con sus argumentos ya evaluados.
    pub(super) fn invocar(&mut self, id: IdNodo, argumentos: Vec<Dato>) -> Result<Dato, ErrorAml> {
        self.comprobar_pila()?;
        let metodo = match self.espacio.objeto(id) {
            Some(Objeto::Metodo(m)) => m.clone(),
            Some(Objeto::Nativo(n)) => {
                let nativo = *n;
                return (nativo.funcion)(self, &argumentos);
            }
            Some(otro) => {
                return Err(fallo!(
                    TipoInvalido,
                    "{} es un {}, no un método",
                    self.espacio.ruta(id),
                    otro.tipo().nombre()
                ));
            }
            None => return Err(fallo!(NoEncontrado, "el método ya no existe")),
        };
        if self.profundidad >= MAX_PROFUNDIDAD_LLAMADAS {
            return Err(fallo!(
                Limite,
                "más de {} llamadas anidadas al llamar a {}",
                MAX_PROFUNDIDAD_LLAMADAS,
                self.espacio.ruta(id)
            ));
        }
        if argumentos.len() > 7 {
            return Err(fallo!(ArgumentoInvalido, "un método de AML recibe como mucho 7 argumentos"));
        }
        self.comprobar_plazo()?;
        if self.metodos_cedidos.contains(&id) {
            // Otra evaluación está a medias dentro de este método: los nombres
            // que crea y sus datos son suyos hasta que termine.
            if !self.ceder_hasta(PLAZO_OTRA_EVALUACION_NS, |i| !i.metodos_cedidos.contains(&id))? {
                return Err(fallo!(
                    TiempoAgotado,
                    "otra evaluación sigue dentro de {} después de {} s",
                    self.espacio.ruta(id),
                    PLAZO_OTRA_EVALUACION_NS / 1_000_000_000
                ));
            }
            if !matches!(self.espacio.objeto(id), Some(Objeto::Metodo(_))) {
                return Err(fallo!(NoEncontrado, "el método ya no existe"));
            }
        }
        self.en_curso.push(id);
        self.profundidad += 1;
        let mut marco = Marco::metodo(metodo.codigo.clone(), metodo.tabla, metodo.inicio, id, argumentos);
        let resultado = self.ejecutar_lista(&mut marco, metodo.fin);
        // Los objetos que creó el método mueren con él (ACPI 6.x, 19.6.85).
        for creado in marco.creados.iter().rev() {
            self.espacio.quitar(*creado);
        }
        self.profundidad = self.profundidad.saturating_sub(1);
        self.en_curso.pop();
        match resultado? {
            Flujo::Retornar(dato) => Ok(dato),
            Flujo::Seguir => Ok(Dato::Ninguno),
            Flujo::Romper | Flujo::Continuar => Err(fallo!(
                Formato,
                "Break o Continue fuera de un While en {}",
                self.espacio.ruta(id)
            )),
        }
    }

    // --- Lectura de objetos -------------------------------------------------------------

    /// Valor de un nodo: los datos se devuelven (compartidos), los campos se
    /// leen, y cualquier otro objeto vuelve como referencia a sí mismo.
    pub(super) fn valor_nodo(&mut self, id: IdNodo) -> Result<Dato, ErrorAml> {
        enum Clase {
            Dato(Dato),
            Campo,
            CampoBufer(super::objetos::CampoBufer),
            Otro,
        }
        let id = self
            .espacio
            .seguir_alias(id)
            .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))?;
        let clase = match self.espacio.objeto(id) {
            Some(Objeto::Dato(d)) => Clase::Dato(d.clone()),
            Some(Objeto::Campo(_)) => Clase::Campo,
            Some(Objeto::CampoBufer(c)) => Clase::CampoBufer(c.clone()),
            Some(_) => Clase::Otro,
            None => return Err(fallo!(NoEncontrado, "el objeto ya no existe")),
        };
        match clase {
            Clase::Dato(d) => Ok(d),
            Clase::Campo => self.leer_campo(id),
            Clase::CampoBufer(c) => self.leer_campo_bufer(&c),
            Clase::Otro => Ok(Dato::Referencia(Referencia::Nodo(id))),
        }
    }

    /// Lee lo que señala una referencia.
    pub(super) fn leer_referencia(&mut self, referencia: &Referencia) -> Result<Dato, ErrorAml> {
        match referencia {
            Referencia::Nodo(id) => self.valor_nodo(*id),
            Referencia::Celda(c) => Ok(prestar(c)?.clone()),
            Referencia::Bufer(b, i) | Referencia::Cadena(b, i) => {
                let bytes = prestar(b)?;
                bytes
                    .get(*i)
                    .map(|&x| Dato::Entero(u64::from(x)))
                    .ok_or_else(|| fallo!(FueraDeRango, "índice {} fuera de un objeto de {} bytes", i, bytes.len()))
            }
            Referencia::Paquete(p, i) => {
                let elemento = {
                    let elementos = prestar(p)?;
                    elementos.get(*i).cloned().ok_or_else(|| {
                        fallo!(FueraDeRango, "índice {} fuera de un paquete de {} elementos", i, elementos.len())
                    })?
                };
                match elemento {
                    Dato::Nombre { nombre, ambito } => self.resolver_nombre(&nombre, ambito),
                    otro => Ok(otro),
                }
            }
        }
    }

    /// Resuelve un nombre guardado en un paquete: los datos y campos dan su
    /// valor, los demás objetos una referencia.
    pub(super) fn resolver_nombre(&mut self, nombre: &NombreAml, ambito: IdNodo) -> Result<Dato, ErrorAml> {
        let id = self
            .buscar(ambito, nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "no existe {} (nombre dentro de un paquete)", nombre.texto()))?;
        self.valor_nodo(id)
    }

    /// Sigue referencias y nombres hasta llegar a un dato (o a la referencia
    /// a un objeto que no tiene valor, como un aparato).
    pub(super) fn resolver(&mut self, dato: Dato) -> Result<Dato, ErrorAml> {
        let mut actual = dato;
        for _ in 0..MAX_ANIDAMIENTO {
            actual = match actual {
                Dato::Referencia(Referencia::Nodo(id)) => {
                    let tiene_valor = self
                        .espacio
                        .seguir_alias(id)
                        .and_then(|real| self.espacio.objeto(real))
                        .is_some_and(|o| o.tiene_valor());
                    if !tiene_valor {
                        return Ok(Dato::Referencia(Referencia::Nodo(id)));
                    }
                    self.valor_nodo(id)?
                }
                Dato::Referencia(r) => self.leer_referencia(&r)?,
                Dato::Nombre { nombre, ambito } => self.resolver_nombre(&nombre, ambito)?,
                otro => return Ok(otro),
            };
        }
        Err(fallo!(Limite, "cadena de referencias de más de {} saltos", MAX_ANIDAMIENTO))
    }

    pub(super) fn a_entero(&mut self, dato: Dato) -> Result<u64, ErrorAml> {
        let dato = self.resolver(dato)?;
        operaciones::entero_implicito(&dato, self.entero_32)
    }

    pub(super) fn a_bufer(&mut self, dato: Dato) -> Result<Vec<u8>, ErrorAml> {
        let dato = self.resolver(dato)?;
        operaciones::bufer_implicito(&dato, self.entero_32)
    }

    pub(super) fn a_cadena(&mut self, dato: Dato) -> Result<Vec<u8>, ErrorAml> {
        let dato = self.resolver(dato)?;
        operaciones::cadena_implicita(&dato, self.entero_32)
    }

    /// Lee un SuperName.
    pub(super) fn leer_destino(&mut self, m: &Marco, destino: &Destino) -> Result<Dato, ErrorAml> {
        match destino {
            Destino::Nada => Err(fallo!(TipoInvalido, "se quiso leer el destino nulo")),
            Destino::Depuracion => Err(fallo!(TipoInvalido, "se quiso leer el objeto Debug")),
            Destino::Local(i) => Ok(prestar(&m.locales[*i])?.clone()),
            Destino::Arg(i) => Ok(prestar(&m.args[*i])?.clone()),
            Destino::Nodo(id) => self.valor_nodo(*id),
            Destino::Referencia(r) => self.leer_referencia(r),
        }
    }

    /// La referencia que da `RefOf` sobre un SuperName.
    pub(super) fn referencia_de(&self, m: &Marco, destino: &Destino) -> Result<Referencia, ErrorAml> {
        match destino {
            Destino::Local(i) => Ok(Referencia::Celda(m.locales[*i].clone())),
            Destino::Arg(i) => Ok(Referencia::Celda(m.args[*i].clone())),
            Destino::Nodo(id) => Ok(Referencia::Nodo(*id)),
            Destino::Referencia(r) => Ok(r.clone()),
            Destino::Nada | Destino::Depuracion => {
                Err(fallo!(TipoInvalido, "no se puede tomar una referencia a este objeto"))
            }
        }
    }

    // --- Escritura de objetos -----------------------------------------------------------

    /// `Store`: guarda con las reglas de conversión implícita.
    pub(super) fn guardar(&mut self, m: &Marco, destino: &Destino, valor: Dato) -> Result<(), ErrorAml> {
        match destino {
            Destino::Nada => Ok(()),
            Destino::Depuracion => {
                self.registrar_depuracion(valor);
                Ok(())
            }
            Destino::Local(i) => {
                // Un local se reemplaza siempre, aunque guarde una referencia.
                let copia = valor.copia_profunda(0)?;
                *prestar_mut(&m.locales[*i])? = copia;
                Ok(())
            }
            Destino::Arg(i) => {
                // Un argumento que guarda una referencia se escribe a través de ella.
                let actual = prestar(&m.args[*i])?.clone();
                match actual {
                    Dato::Referencia(r @ (Referencia::Nodo(_) | Referencia::Celda(_))) => {
                        self.guardar_en_referencia(&r, valor)
                    }
                    _ => {
                        let copia = valor.copia_profunda(0)?;
                        *prestar_mut(&m.args[*i])? = copia;
                        Ok(())
                    }
                }
            }
            Destino::Nodo(id) => self.guardar_en_nodo(*id, valor),
            Destino::Referencia(r) => self.guardar_en_referencia(r, valor),
        }
    }

    /// `CopyObject`: reemplaza el objeto sin convertir (los campos se escriben).
    pub(super) fn copiar_objeto(&mut self, m: &Marco, destino: &Destino, valor: Dato) -> Result<(), ErrorAml> {
        match destino {
            Destino::Arg(i) => {
                let copia = valor.copia_profunda(0)?;
                *prestar_mut(&m.args[*i])? = copia;
                Ok(())
            }
            Destino::Nodo(id) => {
                let id = self
                    .espacio
                    .seguir_alias(*id)
                    .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))?;
                let tipo = self.tipo_nodo(id)?;
                match tipo {
                    TipoObjeto::CampoUnidad | TipoObjeto::CampoBufer => self.guardar_en_nodo(id, valor),
                    TipoObjeto::SinIniciar
                    | TipoObjeto::Entero
                    | TipoObjeto::Cadena
                    | TipoObjeto::Bufer
                    | TipoObjeto::Paquete
                    | TipoObjeto::Referencia
                    | TipoObjeto::TablaCargada => {
                        let copia = valor.copia_profunda(0)?;
                        self.fijar_dato(id, copia)
                    }
                    otro => Err(fallo!(
                        TipoInvalido,
                        "CopyObject no puede reemplazar {} ({})",
                        self.espacio.ruta(id),
                        otro.nombre()
                    )),
                }
            }
            otro => self.guardar(m, otro, valor),
        }
    }

    /// Reemplaza el dato de un nodo de datos.
    fn fijar_dato(&mut self, id: IdNodo, dato: Dato) -> Result<(), ErrorAml> {
        let nodo = self
            .espacio
            .nodo_mut(id)
            .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))?;
        nodo.objeto = Objeto::Dato(dato);
        Ok(())
    }

    /// Guarda en un objeto con nombre: un entero, una cadena o un búfer
    /// convierten el valor a su propio tipo; un campo se escribe; los demás
    /// datos se reemplazan por una copia.
    pub(super) fn guardar_en_nodo(&mut self, id: IdNodo, valor: Dato) -> Result<(), ErrorAml> {
        enum Clase {
            Entero,
            Cadena(super::objetos::Bytes),
            Bufer(super::objetos::Bytes),
            Reemplazar,
            Campo,
            CampoBufer(super::objetos::CampoBufer),
            Otro(TipoObjeto),
        }
        let id = self
            .espacio
            .seguir_alias(id)
            .ok_or_else(|| fallo!(NoEncontrado, "el objeto ya no existe"))?;
        let clase = match self.espacio.objeto(id) {
            Some(Objeto::Dato(Dato::Entero(_))) => Clase::Entero,
            Some(Objeto::Dato(Dato::Cadena(b))) => Clase::Cadena(b.clone()),
            Some(Objeto::Dato(Dato::Bufer(b))) => Clase::Bufer(b.clone()),
            Some(Objeto::Dato(_)) => Clase::Reemplazar,
            Some(Objeto::Campo(_)) => Clase::Campo,
            Some(Objeto::CampoBufer(c)) => Clase::CampoBufer(c.clone()),
            Some(otro) => Clase::Otro(otro.tipo()),
            None => return Err(fallo!(NoEncontrado, "el objeto ya no existe")),
        };
        match clase {
            Clase::Entero => {
                let v = self.a_entero(valor)?;
                self.fijar_dato(id, Dato::Entero(v))
            }
            Clase::Cadena(b) => {
                let nuevo = self.a_cadena(valor)?;
                *prestar_mut(&b)? = nuevo;
                Ok(())
            }
            Clase::Bufer(b) => {
                let nuevo = self.a_bufer(valor)?;
                let mut actual = prestar_mut(&b)?;
                if actual.is_empty() {
                    *actual = nuevo;
                } else {
                    // Se conserva el largo del búfer: lo que sobra del valor se
                    // corta y lo que falta queda en cero.
                    actual.fill(0);
                    let n = actual.len().min(nuevo.len());
                    actual[..n].copy_from_slice(&nuevo[..n]);
                }
                Ok(())
            }
            Clase::Reemplazar => {
                let valor = self.resolver(valor)?;
                let copia = valor.copia_profunda(0)?;
                self.fijar_dato(id, copia)
            }
            Clase::Campo => self.escribir_campo(id, valor),
            Clase::CampoBufer(c) => self.escribir_campo_bufer(&c, valor),
            Clase::Otro(tipo) => Err(fallo!(
                TipoInvalido,
                "no se puede guardar un valor en {} ({})",
                self.espacio.ruta(id),
                tipo.nombre()
            )),
        }
    }

    /// Guarda a través de una referencia.
    pub(super) fn guardar_en_referencia(&mut self, referencia: &Referencia, valor: Dato) -> Result<(), ErrorAml> {
        match referencia {
            Referencia::Nodo(id) => self.guardar_en_nodo(*id, valor),
            Referencia::Celda(c) => {
                let copia = valor.copia_profunda(0)?;
                *prestar_mut(c)? = copia;
                Ok(())
            }
            Referencia::Bufer(b, i) | Referencia::Cadena(b, i) => {
                let byte = self.a_entero(valor)? as u8;
                let mut bytes = prestar_mut(b)?;
                let largo = bytes.len();
                let ranura = bytes
                    .get_mut(*i)
                    .ok_or_else(|| fallo!(FueraDeRango, "índice {} fuera de un objeto de {} bytes", i, largo))?;
                *ranura = byte;
                Ok(())
            }
            Referencia::Paquete(p, i) => {
                let copia = valor.copia_profunda(0)?;
                let mut elementos = prestar_mut(p)?;
                let largo = elementos.len();
                let ranura = elementos
                    .get_mut(*i)
                    .ok_or_else(|| fallo!(FueraDeRango, "índice {} fuera de un paquete de {} elementos", i, largo))?;
                *ranura = copia;
                Ok(())
            }
        }
    }

    /// Registra un valor guardado en `Debug`.
    pub(super) fn registrar_depuracion(&mut self, valor: Dato) {
        match self.a_valor(&valor, 0) {
            Ok(v) => crate::info!("AML Debug: {}", v),
            Err(e) => crate::info!("AML Debug: ({}) {}", valor.nombre_tipo(), e),
        }
    }

    // --- Conversión con el exterior -------------------------------------------------------

    /// Copia un dato interno a un `Valor` propio.
    pub(super) fn a_valor(&mut self, dato: &Dato, profundidad: usize) -> Result<Valor, ErrorAml> {
        if profundidad > MAX_ANIDAMIENTO {
            return Err(fallo!(Limite, "valor anidado a más de {} niveles", MAX_ANIDAMIENTO));
        }
        Ok(match dato {
            Dato::Ninguno => Valor::Ninguno,
            Dato::Entero(v) => Valor::Entero(*v),
            Dato::Cadena(b) => Valor::Cadena(String::from_utf8_lossy(&prestar(b)?).into_owned()),
            Dato::Bufer(b) => Valor::Bufer(prestar(b)?.clone()),
            Dato::Paquete(p) => {
                let elementos = prestar(p)?.clone();
                let mut valores = Vec::new();
                valores
                    .try_reserve_exact(elementos.len())
                    .map_err(|_| fallo!(SinMemoria, "no hay memoria para copiar un paquete"))?;
                for e in &elementos {
                    valores.push(self.a_valor(e, profundidad + 1)?);
                }
                Valor::Paquete(valores)
            }
            Dato::Referencia(Referencia::Nodo(id)) => Valor::Referencia(self.espacio.ruta(*id)),
            Dato::Referencia(r) => {
                let leido = self.leer_referencia(r)?;
                self.a_valor(&leido, profundidad + 1)?
            }
            Dato::Nombre { nombre, ambito } => match self.buscar(*ambito, nombre) {
                Some(id) => Valor::Referencia(self.espacio.ruta(id)),
                None => Valor::Referencia(nombre.texto()),
            },
            Dato::Tabla(t) => Valor::Entero(u64::from(*t)),
        })
    }

    /// Convierte un `Valor` de afuera en un dato interno.
    pub(super) fn de_valor(&self, valor: &Valor, profundidad: usize) -> Result<Dato, ErrorAml> {
        if profundidad > MAX_ANIDAMIENTO {
            return Err(fallo!(Limite, "argumento anidado a más de {} niveles", MAX_ANIDAMIENTO));
        }
        Ok(match valor {
            Valor::Ninguno => Dato::Ninguno,
            Valor::Entero(v) => Dato::Entero(self.recortar(*v)),
            Valor::Cadena(s) => Dato::cadena(s.as_bytes().to_vec()),
            Valor::Bufer(b) => Dato::bufer(b.clone()),
            Valor::Paquete(elementos) => {
                let mut datos = Vec::new();
                for e in elementos {
                    datos.push(self.de_valor(e, profundidad + 1)?);
                }
                Dato::paquete(datos)
            }
            Valor::Referencia(ruta) => Dato::Referencia(Referencia::Nodo(self.buscar_texto(ruta)?)),
        })
    }

    // --- Mutex, eventos y candado global ----------------------------------------------------

    /// `Acquire`: devuelve `true` si quedó tomado y `false` si venció el plazo.
    /// Un mutex que ya tiene la evaluación en curso se vuelve a tomar.
    pub(super) fn adquirir_mutex(&mut self, id: IdNodo, plazo_ms: u16) -> Result<bool, ErrorAml> {
        let (cuenta, global) = match self.espacio.objeto(id) {
            Some(Objeto::Mutex(m)) => (m.cuenta, m.global),
            Some(otro) => {
                return Err(fallo!(
                    TipoInvalido,
                    "Acquire sobre {}, que es un {}",
                    self.espacio.ruta(id),
                    otro.tipo().nombre()
                ));
            }
            None => return Err(fallo!(NoEncontrado, "el mutex ya no existe")),
        };
        let mut cuenta = cuenta;
        if cuenta > 0 && !self.mutex_tomados.contains(&id) {
            // Lo tiene una evaluación que espera algo de afuera.
            let sin_plazo = plazo_ms == 0xFFFF;
            let plazo_ns = if sin_plazo { PLAZO_OTRA_EVALUACION_NS } else { u64::from(plazo_ms) * 1_000_000 };
            let libre = |i: &Interprete| !matches!(i.espacio.objeto(id), Some(Objeto::Mutex(m)) if m.cuenta > 0);
            if !self.ceder_hasta(plazo_ns, libre)? {
                if sin_plazo {
                    return Err(fallo!(
                        TiempoAgotado,
                        "otra evaluación no soltó el mutex {} en {} s",
                        self.espacio.ruta(id),
                        PLAZO_OTRA_EVALUACION_NS / 1_000_000_000
                    ));
                }
                return Ok(false);
            }
            cuenta = 0;
        }
        if cuenta == 0 && global && !self.adquirir_global(plazo_ms)? {
            return Ok(false);
        }
        if let Some(Objeto::Mutex(m)) = self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
            m.cuenta = m.cuenta.saturating_add(1);
        }
        if cuenta == 0 {
            self.mutex_tomados.push(id);
        }
        Ok(true)
    }

    /// `Release`.
    pub(super) fn liberar_mutex(&mut self, id: IdNodo) -> Result<(), ErrorAml> {
        let (cuenta, global) = match self.espacio.objeto(id) {
            Some(Objeto::Mutex(m)) => (m.cuenta, m.global),
            Some(otro) => {
                return Err(fallo!(
                    TipoInvalido,
                    "Release sobre {}, que es un {}",
                    self.espacio.ruta(id),
                    otro.tipo().nombre()
                ));
            }
            None => return Err(fallo!(NoEncontrado, "el mutex ya no existe")),
        };
        if cuenta == 0 || !self.mutex_tomados.contains(&id) {
            crate::aviso!(
                "AML: Release de {}, que esta evaluación no tenía tomado; se ignora",
                self.espacio.ruta(id)
            );
            return Ok(());
        }
        if let Some(Objeto::Mutex(m)) = self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
            m.cuenta -= 1;
        }
        if cuenta == 1 {
            self.mutex_tomados.retain(|&t| t != id);
            if global {
                self.liberar_global();
            }
        }
        Ok(())
    }

    /// `Signal`.
    pub(super) fn senalar_evento(&mut self, id: IdNodo) -> Result<(), ErrorAml> {
        match self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
            Some(Objeto::Evento(cuenta)) => {
                *cuenta = cuenta.saturating_add(1);
                Ok(())
            }
            _ => Err(fallo!(TipoInvalido, "Signal sobre algo que no es un evento")),
        }
    }

    /// `Reset`.
    pub(super) fn reiniciar_evento(&mut self, id: IdNodo) -> Result<(), ErrorAml> {
        match self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
            Some(Objeto::Evento(cuenta)) => {
                *cuenta = 0;
                Ok(())
            }
            _ => Err(fallo!(TipoInvalido, "Reset sobre algo que no es un evento")),
        }
    }

    /// Toma una señal pendiente del evento, si hay.
    fn tomar_senal(&mut self, id: IdNodo) -> Result<bool, ErrorAml> {
        match self.espacio.nodo_mut(id).map(|n| &mut n.objeto) {
            Some(Objeto::Evento(cuenta)) => {
                let habia = *cuenta > 0;
                *cuenta = cuenta.saturating_sub(1);
                Ok(habia)
            }
            _ => Err(fallo!(TipoInvalido, "Wait sobre algo que no es un evento")),
        }
    }

    /// `Wait`: `true` si el evento estaba señalado o lo señaló otra evaluación
    /// (de un GPE, de un controlador) mientras esta espera con el intérprete
    /// suelto. Antes de que haya hilos nadie más puede señalarlo.
    pub(super) fn esperar_evento(&mut self, id: IdNodo, plazo_ms: u64) -> Result<bool, ErrorAml> {
        if self.tomar_senal(id)? {
            return Ok(true);
        }
        let sin_plazo = plazo_ms >= 0xFFFF;
        if self.puede_ceder() {
            let plazo_ns = if sin_plazo { PLAZO_OTRA_EVALUACION_NS } else { plazo_ms.saturating_mul(1_000_000) };
            let senalado = |i: &Interprete| !matches!(i.espacio.objeto(id), Some(Objeto::Evento(0)));
            if self.ceder_hasta(plazo_ns, senalado)? {
                return self.tomar_senal(id);
            }
            if !sin_plazo {
                return Ok(false);
            }
        }
        if sin_plazo {
            return Err(fallo!(
                TiempoAgotado,
                "Wait sin plazo sobre {}, que nadie puede señalar",
                self.espacio.ruta(id)
            ));
        }
        crate::reloj::esperar_ns(plazo_ms.saturating_mul(1_000_000));
        Ok(false)
    }

    /// Toma el candado global del firmware (FACS), esperando hasta `plazo_ms`
    /// (0xFFFF: sin plazo, acotado a `MAX_ESPERA_CANDADO_GLOBAL_MS`).
    pub(super) fn adquirir_global(&mut self, plazo_ms: u16) -> Result<bool, ErrorAml> {
        if self.global_cuenta > 0 {
            self.global_cuenta += 1;
            return Ok(true);
        }
        if self.globales_cedidos > 0 {
            // Lo tiene otra evaluación del sistema, no el firmware.
            let sin_plazo = plazo_ms == 0xFFFF;
            let plazo_ns = if sin_plazo { PLAZO_OTRA_EVALUACION_NS } else { u64::from(plazo_ms) * 1_000_000 };
            if !self.ceder_hasta(plazo_ns, |i| i.globales_cedidos == 0)? {
                if sin_plazo {
                    return Err(fallo!(TiempoAgotado, "otra evaluación no soltó el candado global del firmware"));
                }
                return Ok(false);
            }
        }
        let Some(facs) = crate::acpi::otras::facs() else {
            // Sin FACS (o con hardware reducido) no hay nadie con quien compartirlo.
            self.global_cuenta = 1;
            return Ok(true);
        };
        let sin_plazo = plazo_ms == 0xFFFF;
        let limite_us = if sin_plazo {
            MAX_ESPERA_CANDADO_GLOBAL_MS * 1000
        } else {
            u64::from(plazo_ms) * 1000
        };
        let mut esperado_us = 0u64;
        loop {
            if facs.adquirir_candado_global() {
                self.global_cuenta = 1;
                return Ok(true);
            }
            if esperado_us >= limite_us {
                break;
            }
            crate::reloj::esperar_ns(PASO_CANDADO_GLOBAL_US * 1000);
            esperado_us += PASO_CANDADO_GLOBAL_US;
        }
        if sin_plazo {
            return Err(fallo!(
                TiempoAgotado,
                "el firmware no soltó el candado global en {} ms",
                MAX_ESPERA_CANDADO_GLOBAL_MS
            ));
        }
        Ok(false)
    }

    /// Suelta el candado global del firmware cuando su último dueño lo suelta.
    /// Si el firmware lo esperaba, se lo avisa con GBL_RLS en PM1 control.
    pub(super) fn liberar_global(&mut self) {
        if self.global_cuenta == 0 {
            return;
        }
        self.global_cuenta -= 1;
        if self.global_cuenta > 0 {
            return;
        }
        let Some(facs) = crate::acpi::otras::facs() else {
            return;
        };
        if !facs.liberar_candado_global() {
            return;
        }
        let Some(fadt) = crate::acpi::fadt::fadt() else {
            return;
        };
        for registro in [&fadt.pm1a_cnt_blk, &fadt.pm1b_cnt_blk].into_iter().flatten() {
            let resultado = registro
                .leer()
                .and_then(|actual| registro.escribir((actual | PM1_GBL_RLS) & !PM1_SLP_EN));
            if let Err(e) = resultado {
                crate::error!("AML: no se pudo avisar al firmware que se soltó el candado global ({:?})", e);
            }
        }
    }

    /// Registra una cadena de `\_OSI` la primera vez que el firmware la pregunta.
    fn registrar_osi(&mut self, cadena: &[u8], respuesta: bool) {
        if self.osi_vistas.insert(cadena.to_vec()) {
            crate::info!(
                "AML: _OSI(\"{}\") = {}",
                String::from_utf8_lossy(cadena),
                if respuesta { "verdadero" } else { "falso" }
            );
        }
    }
}

/// `\_OSI(cadena)`: verdadero para las cadenas de `CADENAS_OSI`.
fn osi(interprete: &mut Interprete, argumentos: &[Dato]) -> Result<Dato, ErrorAml> {
    let Some(argumento) = argumentos.first() else {
        return Err(fallo!(ArgumentoInvalido, "_OSI sin argumento"));
    };
    let argumento = interprete.resolver(argumento.clone())?;
    let cadena = match &argumento {
        Dato::Cadena(b) => prestar(b)?.clone(),
        otro => {
            return Err(fallo!(
                TipoInvalido,
                "_OSI recibe una cadena, no un {}",
                otro.nombre_tipo()
            ));
        }
    };
    let respuesta = CADENAS_OSI.iter().any(|c| *c == cadena.as_slice());
    interprete.registrar_osi(&cadena, respuesta);
    Ok(interprete.logico(respuesta))
}
