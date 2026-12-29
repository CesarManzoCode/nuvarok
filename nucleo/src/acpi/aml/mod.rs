//! Intérprete AML de ACPI.
//!
//! Carga la DSDT y las SSDT, arma el espacio de nombres y ejecuta los métodos
//! del firmware. Se escribió desde la especificación ACPI 6.x (capítulo 5 para
//! los objetos y las regiones, capítulos 19 y 20 para el lenguaje y su
//! codificación), sin tomar código de nadie.
//!
//! Forma general:
//! - El código AML se interpreta directamente sobre los bytes de la tabla: cada
//!   término se decodifica y se ejecuta en el mismo paso. Los cuerpos de `If`,
//!   `While` y de los métodos se saltan con su largo de paquete.
//! - Un solo hilo ejecuta AML a la vez: todo el estado vive detrás de un
//!   `Cerrojo` y nadie más lo toca. Una evaluación que espera a un
//!   controlador de modo usuario (o a otra evaluación) suelta el cerrojo
//!   mientras tanto y sigue después en su propia pila
//!   (`Interprete::ceder`); toda espera así tiene plazo. Por eso los objetos internos usan `Rc` y
//!   `RefCell`; lo que sale del intérprete es siempre un `Valor` propio, sin
//!   nada compartido.
//! - Cada evaluación corre en una pila propia de 256 KiB, no en la del hilo que
//!   llama (16 KiB): el AML anida llamadas y expresiones, y cada nivel se
//!   comprueba contra el espacio que queda en esa pila.
//! - Todo error vuelve como `ErrorAml` con la ruta del método y el
//!   desplazamiento en la tabla donde ocurrió; nunca hay pánico por culpa del
//!   firmware.
//!
//! Orden de uso: `iniciar()` una vez, después de `acpi::iniciar`, de la memoria
//! y del reloj. Nunca se llama desde una interrupción.

macro_rules! fallo {
    ($clase:ident, $($argumentos:tt)*) => {
        $crate::acpi::aml::ErrorAml::nuevo(
            $crate::acpi::aml::ClaseErrorAml::$clase,
            ::alloc::format!($($argumentos)*),
        )
    };
}

mod analisis;
mod aparatos;
mod ayudantes;
mod carga;
mod errores;
mod espacio;
mod interprete;
mod nombres;
mod objetos;
mod operaciones;
mod pila;
pub mod procesador;
pub mod recursos;
mod regiones;
mod terminos;
mod valor;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub use aparatos::{
    aparatos, aparatos_con_id, dsm, funciones_dsm, lpi, recurso_energia, resolver_desde, ruta_aparato, usuarios_de_recurso,
};
pub use ayudantes::{
    ControlOsc, Cpc, EntradaCpc, EstadoC, PuenteRaiz, RutaPci, al_despertar, cppc, estado_reposo, estados_c,
    modo_interrupciones_apic, osc_pcie, preparar_reposo, puentes_raiz, ruta_de_procesador, rutas_pci,
};
pub use errores::{ClaseErrorAml, ErrorAml, Ubicacion};
pub use objetos::TipoObjeto;
pub use regiones::{AccesoRegion, AccesoServido, ManejadorRegion, RespuestaServida, ServidorEspacio, espacios};
pub use valor::{Valor, deserializar_argumentos};

use crate::sinc::{Candado, Cerrojo};
use interprete::Interprete;

// --- Límites -----------------------------------------------------------------------

/// Profundidad máxima de llamadas entre métodos.
pub const MAX_PROFUNDIDAD_LLAMADAS: usize = 64;
/// Vueltas máximas de un `While`.
pub const MAX_VUELTAS_WHILE: u64 = 0xFFFF_FFFF;
/// Tiempo máximo que puede durar un `While`, en ns.
pub const MAX_DURACION_WHILE_NS: i64 = 30_000_000_000;
/// Tamaño máximo de un búfer o de una cadena creados por AML.
pub const MAX_BUFER: usize = 4 << 20;
/// Cantidad máxima de elementos de un paquete.
pub const MAX_ELEMENTOS_PAQUETE: usize = 1 << 16;
/// Anidamiento máximo de paquetes y de referencias.
pub const MAX_ANIDAMIENTO: usize = 64;
/// Espera máxima de un `Sleep` o un `Stall`, en ms.
pub const MAX_ESPERA_MS: u64 = 2000;
/// Espera máxima por el candado global del firmware cuando el AML pide esperar
/// para siempre, en ms.
pub const MAX_ESPERA_CANDADO_GLOBAL_MS: u64 = 30_000;
/// Tamaño de la pila propia del intérprete.
pub const TAMANO_PILA: usize = 256 * 1024;
/// Espacio de la pila que se guarda para interrupciones y para las funciones
/// hoja (registro, acceso a regiones): por debajo de esto el intérprete
/// devuelve error en vez de seguir anidando.
pub const MARGEN_PILA: usize = 32 * 1024;
/// Evaluaciones que pueden esperar algo de afuera a la vez, cada una con su pila.
pub const MAX_CEDIDOS: usize = 8;
/// Cada cuánto mira una evaluación que espera a otra.
const PASO_CESION_NS: u64 = 1_000_000;
/// Cuánto espera una evaluación un método, un mutex o el candado global que
/// tiene otra. Más que eso es un abrazo mortal: falla la que espera.
pub const PLAZO_OTRA_EVALUACION_NS: u64 = 5_000_000_000;
/// Notificaciones guardadas sin leer; las más viejas se descartan.
pub const MAX_NOTIFICACIONES: usize = 256;

// --- Estado global -----------------------------------------------------------------

/// El intérprete. Orden de candados: este cerrojo antes que `NOTIFICACIONES`
/// y antes que el registro.
static INTERPRETE: Cerrojo<Option<Interprete>> = Cerrojo::new(None);

/// Cola de `Notify` del firmware que todavía nadie leyó.
static NOTIFICACIONES: Candado<VecDeque<Notificacion>> = Candado::new(VecDeque::new());

/// Un `Notify(objeto, valor)` ejecutado por el firmware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notificacion {
    /// Ruta absoluta del objeto notificado (`\_SB_.PCI0.GPP0`).
    pub ruta: String,
    /// Valor de la notificación (0x80 en adelante: propio del tipo de aparato).
    pub valor: u8,
}

/// Ejecuta `f` con el intérprete tomado y sobre su propia pila.
fn con_interprete<R>(f: impl FnOnce(&mut Interprete) -> Result<R, ErrorAml>) -> Result<R, ErrorAml> {
    let mut guarda = INTERPRETE.lock();
    let Some(interprete) = &mut *guarda else {
        return Err(fallo!(NoIniciado, "el intérprete AML no está iniciado"));
    };
    interprete.en_su_pila(f)
}

/// Encola una notificación del firmware. Si la cola está llena se descarta la
/// más vieja y se avisa.
fn encolar_notificacion(notificacion: Notificacion) {
    let descartada = {
        let mut cola = NOTIFICACIONES.lock();
        let descartada = if cola.len() >= MAX_NOTIFICACIONES { cola.pop_front() } else { None };
        cola.push_back(notificacion);
        descartada
    };
    if let Some(vieja) = descartada {
        crate::aviso!(
            "AML: la cola de notificaciones está llena; se descarta Notify({}, {:#x})",
            vieja.ruta,
            vieja.valor
        );
    }
}

// --- Interfaz pública ----------------------------------------------------------------

/// Inicia el intérprete: carga la DSDT y todas las SSDT (y PSDT), ejecuta los
/// `_REG` de los espacios que el núcleo atiende y después `\_INI`, `\_SB._INI`
/// y los `_INI` de los aparatos presentes según `_STA`, en el orden de la
/// especificación (6.5.1).
///
/// Falla si no hay DSDT o si no hay memoria para la pila del intérprete. Los
/// errores de una tabla o de un `_INI` se registran y no detienen el resto.
pub fn iniciar() -> Result<(), ErrorAml> {
    let mut guarda = INTERPRETE.lock();
    if guarda.is_some() {
        return Err(fallo!(YaExiste, "el intérprete AML ya está iniciado"));
    }
    let mut interprete = Interprete::nuevo()?;
    let resultado = interprete.en_su_pila(|i| {
        i.cargar_tablas()?;
        i.inicializar_objetos();
        Ok(())
    });
    match resultado {
        Ok(()) => {
            interprete.publicado = true;
            *guarda = Some(interprete);
            Ok(())
        }
        Err(e) => {
            crate::error!("AML: no se pudo iniciar el intérprete: {}", e);
            Err(e)
        }
    }
}

/// Evalúa el objeto `ruta` (absoluta; `\` al inicio es opcional, cada
/// segmento de 1 a 4 letras se completa con `_`). Si es un método lo ejecuta
/// con `argumentos`; si es un dato devuelve su valor; si es un campo lo lee;
/// cualquier otro objeto vuelve como `Valor::Referencia` con su ruta.
///
/// Si el objeto no existe devuelve `NoEncontrado` sin registrar nada; cualquier
/// otro error se registra completo.
pub fn evaluar(ruta: &str, argumentos: &[Valor]) -> Result<Valor, ErrorAml> {
    con_interprete(|i| i.evaluar_ruta(ruta, argumentos))
}

/// Igual que `evaluar`, pero con los argumentos y el resultado en el formato
/// serializado de `comun::llamadas::valor_acpi` (ver `valor`). Es lo que usa
/// la llamada `AcpiEvaluar`. Devuelve el resultado serializado.
pub fn evaluar_serializado(ruta: &str, argumentos: &[u8]) -> Result<Vec<u8>, ErrorAml> {
    let (argumentos, _) = deserializar_argumentos(argumentos)?;
    let resultado = evaluar(ruta, &argumentos)?;
    let mut salida = Vec::new();
    salida
        .try_reserve(resultado.largo_serializado())
        .map_err(|_| fallo!(SinMemoria, "no hay memoria para serializar el resultado de {}", ruta))?;
    resultado.serializar(&mut salida);
    Ok(salida)
}

/// Evalúa `nombre` dentro del aparato `ruta` (sin salir de él ni buscar hacia
/// arriba), con los argumentos y el resultado serializados y un plazo.
pub fn evaluar_en(ruta: &str, nombre: &str, argumentos: &[u8], plazo_ns: u64) -> Result<Vec<u8>, ErrorAml> {
    let (argumentos, _) = deserializar_argumentos(argumentos)?;
    let resultado = evaluar_valor_en(ruta, nombre, &argumentos, plazo_ns)?;
    let mut salida = Vec::new();
    salida
        .try_reserve(resultado.largo_serializado())
        .map_err(|_| fallo!(SinMemoria, "no hay memoria para serializar el resultado de {}.{}", ruta, nombre))?;
    resultado.serializar(&mut salida);
    Ok(salida)
}

/// Igual que `evaluar_en`, con valores.
pub fn evaluar_valor_en(ruta: &str, nombre: &str, argumentos: &[Valor], plazo_ns: u64) -> Result<Valor, ErrorAml> {
    con_interprete(|i| i.evaluar_relativo(ruta, nombre, argumentos, plazo_ns))
}

/// `true` si el aparato `ruta` tiene `nombre`.
pub fn existe_en(ruta: &str, nombre: &str) -> bool {
    con_interprete(|i| {
        let base = i.buscar_texto(ruta)?;
        Ok(i.relativo(base, nombre).is_ok())
    })
    .unwrap_or(false)
}

/// Cuántos argumentos toma `nombre` del aparato `ruta` (0 si no es un método),
/// o `None` si no lo tiene. No lo evalúa.
pub fn argumentos_en(ruta: &str, nombre: &str) -> Option<usize> {
    con_interprete(|i| i.argumentos_relativo(ruta, nombre)).ok()
}

/// Corre `f` sin ninguna evaluación de AML en curso y, si se pide, con el
/// candado global del firmware (transacciones de aparatos que también usa el AML).
pub fn en_exclusiva<R>(con_candado_global: bool, f: impl FnOnce() -> R) -> Result<R, ErrorAml> {
    con_interprete(|i| {
        if con_candado_global && !i.adquirir_global(0xFFFF)? {
            return Err(fallo!(TiempoAgotado, "el firmware no soltó el candado global"));
        }
        let resultado = f();
        if con_candado_global {
            i.liberar_global();
        }
        Ok(resultado)
    })
}

/// Corre `f` sin ninguna evaluación de AML en curso, y solo si ninguna de las
/// que esperan algo tiene tomado el mutex `ruta`: `None` si está tomado.
pub fn con_mutex_libre<R>(ruta: &str, f: impl FnOnce() -> R) -> Result<Option<R>, ErrorAml> {
    con_interprete(|i| {
        let id = i.buscar_texto(ruta)?;
        let global = match i.espacio.objeto(id) {
            Some(objetos::Objeto::Mutex(m)) if m.cuenta == 0 => m.global,
            Some(objetos::Objeto::Mutex(_)) => return Ok(None),
            _ => return Err(fallo!(TipoInvalido, "{} no es un mutex", ruta)),
        };
        if global && !i.adquirir_global(0xFFFF)? {
            return Err(fallo!(TiempoAgotado, "el firmware no soltó el candado global"));
        }
        let resultado = f();
        if global {
            i.liberar_global();
        }
        Ok(Some(resultado))
    })
}

/// `true` si el objeto existe en el espacio de nombres.
pub fn existe(ruta: &str) -> bool {
    con_interprete(|i| Ok(i.buscar_texto(ruta).is_ok())).unwrap_or(false)
}

/// Recorre todo el espacio de nombres en orden (primero el padre, después los
/// hijos en el orden en que se definieron) con la ruta absoluta y el tipo de
/// cada objeto. `f` se llama sin el intérprete tomado: puede evaluar.
pub fn recorrer(mut f: impl FnMut(&str, TipoObjeto)) {
    let lista = match con_interprete(|i| Ok(i.listar())) {
        Ok(lista) => lista,
        Err(_) => return,
    };
    for (ruta, tipo) in &lista {
        f(ruta, *tipo);
    }
}

/// Saca y devuelve las notificaciones pendientes, de la más vieja a la más nueva.
pub fn notificaciones() -> Vec<Notificacion> {
    let mut cola = NOTIFICACIONES.lock();
    cola.drain(..).collect()
}

/// Instala el manejador de un espacio de regiones que el núcleo no atiende
/// por sí mismo (EmbeddedControl, SMBus, CMOS, GPIO…) y ejecuta `_REG(espacio, 1)`
/// en cada aparato que tenga regiones de ese espacio.
pub fn instalar_manejador(espacio: u8, manejador: Box<dyn ManejadorRegion>) -> Result<(), ErrorAml> {
    con_interprete(|i| i.instalar_manejador(espacio, manejador))
}

/// `true` si el núcleo ya atiende ese espacio.
pub fn tiene_manejador(espacio: u8) -> bool {
    con_interprete(|i| Ok(espacios::propio_del_nucleo(espacio) || i.manejadores.contains_key(&espacio))).unwrap_or(false)
}

/// Anota que `servidor` atiende `espacio` por el aparato `ruta`: le llegan
/// los accesos de los campos conectados a ese aparato y los de las regiones
/// declaradas dentro de él. Falta `conectar_servidor`.
pub fn agregar_servidor(id: u64, espacio: u8, ruta: &str, servidor: Arc<dyn ServidorEspacio>) -> Result<(), ErrorAml> {
    con_interprete(|i| i.agregar_servidor(id, espacio, ruta, servidor))
}

/// Ejecuta `_REG(espacio, 1)` en los aparatos que usan ese servidor. Fuera
/// del hilo del controlador: su `_REG` puede usar ya el bus.
pub fn conectar_servidor(id: u64) -> Result<(), ErrorAml> {
    con_interprete(|i| {
        i.conectar_servidor(id);
        Ok(())
    })
}

/// Quita un servidor y ejecuta `_REG(espacio, 0)` en quienes lo usaban.
pub fn quitar_servidor(id: u64) -> Result<(), ErrorAml> {
    con_interprete(|i| {
        i.quitar_servidor(id);
        Ok(())
    })
}
