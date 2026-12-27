//! Biblioteca nativa de Nuvarok para programas de modo usuario.
//!
//! Es la capa fina sobre la interfaz del núcleo (`comun::llamadas`): no es la
//! personalidad Linux ni una biblioteca estándar. Los programas la usan así:
//!
//! ```ignore
//! use biblioteca as nv;
//! ```
//!
//! y ven la interfaz del núcleo como `nv::interfaz` (`nv::interfaz::Error`,
//! `nv::interfaz::senales`, `nv::interfaz::derechos`…).
//!
//! # Módulos
//! - `acpi`: aparatos que solo describe ACPI: valores, recursos, métodos,
//!   energía, pines y espacios que atiende un controlador.
//! - `llamada`: `syscall0` … `syscall6` y una función tipada por cada llamada.
//! - `manija`: `Manija` con dueño y un tipo envoltorio por tipo de objeto.
//! - `entrada`: `programa!`, `Inicio` y el arranque del programa.
//! - `dinamico`: lo que entrega el cargador dinámico (finalizadores y TLS).
//! - `energia`: eventos de energía repartidos entre los hilos de un proceso
//!   (una central y un oyente por manejador de aparatos).
//! - `memoria`: asignador global, `mapear`, `desmapear`, `proteger`.
//! - `sinc`: `Mutex`, `Condvar`, `Una`, `Semaforo` sobre futex.
//! - `hilo`: crear y unir hilos, dormir, ceder, almacenamiento local.
//! - `tiempo`: relojes sin entrar al núcleo, instantes, duraciones y calendario.
//! - `avisos`: manejador de avisos asíncronos, máscaras y envío.
//! - `medir`: anotar en la grabación de mediciones (opción de arranque `medir`).
//! - `estadisticas`: recorrer y leer el árbol de estadísticas del núcleo.
//! - `consola`: `escribir`, `print!`, `println!`, `eprint!`, `eprintln!`, colores.
//! - `canal`, `puerto`: mensajes con manijas, llamadas con respuesta y paquetes.
//! - `compartido`: los estáticos de la biblioteca, uno solo por proceso aunque
//!   haya módulos de controlador con su copia.
//! - `lanzar`: arranca otro programa desde su ELF en memoria, con mensaje
//!   inicial (también uno que pide el cargador dinámico como intérprete).
//!
//! El manejador de pánico (en `panico`) imprime el pánico completo en rojo y
//! termina el proceso con código -1.

#![no_std]

extern crate alloc;

/// La interfaz estable con el núcleo (`comun::llamadas`): números de llamada,
/// errores, señales, derechos y estructuras.
pub use comun::llamadas as interfaz;
/// Formato del volcado de memoria de un fallo del núcleo (`comun::volcado`).
pub use comun::volcado;

pub mod acpi;
pub mod anfitrion;
pub mod avisos;
pub mod canal;
pub mod compartido;
pub mod consola;
pub mod dinamico;
pub mod energia;
pub mod entrada;
pub mod estadisticas;
pub mod hilo;
pub mod lanzar;
pub mod llamada;
pub mod manija;
pub mod medir;
pub mod memoria;
pub mod panico;
pub mod puerto;
pub mod sinc;
pub mod tiempo;

pub use acpi::AparatoAcpi;
pub use comun::llamadas::Error;
pub use entrada::Inicio;
pub use manija::{
    Aparato, Canal, Contadores, DominioDma, EntregaAcpi, Espacio, Evento, Excepcion, Fijacion, Grupo, Hilo,
    Manija, MaquinaVirtual, Memoria, Paginador, ParEventos, ProcesadorVirtual, Proceso, Puerto,
    Recurso, Respaldo, Suspension, Temporizador, TransporteDepuracion, VariableEfi,
};
