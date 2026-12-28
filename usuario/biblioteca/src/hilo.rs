//! Hilos: creación, unión, sueño y almacenamiento local de hilo.
//!
//! # Pila y bloque del hilo
//! Cada hilo creado con `crear` corre en una región mapeada así:
//!
//! ```text
//! base                      base + 4096                              base + total
//! | página de guarda (sin   | pila (crece hacia abajo) ... | bloque  |
//! |  permisos)              |                              | del hilo|
//! ```
//!
//! Debajo de la pila hay una página sin permisos: desbordarla provoca una
//! excepción en lugar de pisar memoria vecina. En la cima está el `Bloque` del
//! hilo, adonde apunta su base de FS (`fs:[0]` es la dirección del propio
//! bloque, como en la convención de los sistemas x86-64). La base de FS se fija
//! con la propiedad `BASE_FS` del hilo, porque `wrfsbase` no está garantizado.
//!
//! El hilo principal usa un bloque estático que `entrada` instala al arrancar.
//!
//! En un programa que arrancó el cargador dinámico (`dinamico`), el bloque
//! del hilo principal va en el puntero de hilo que preparó el cargador, y en
//! cada hilo nuevo se reservan bajo el bloque los bloques de TLS de todos los
//! módulos (convención de TLS de x86-64: el puntero de hilo apunta al bloque,
//! `fs:[0]` lo contiene y los datos locales de cada módulo quedan debajo):
//!
//! ```text
//! | guarda | pila ... | TLS de los módulos | bloque | (resto de la alineación)
//! ```
//!
//! # Almacenamiento local
//! `Local<T>` da un valor de `T` por hilo, creado la primera vez que el hilo
//! lo usa y destruido cuando el hilo termina. Cada hilo dispone de `RANURAS`
//! valores locales distintos.
//!
//! Los hilos que no crea esta biblioteca no tienen bloque y no pueden usar
//! `Mutex`, `Local` ni `crear`.
//!
//! # Programas de varios procesos
//! Un programa con huésped puede tener más procesos que comparten su zona
//! anfitriona y su tabla de manijas (`Proceso::crear_huesped`). Todos ven el
//! mismo código, las mismas variables y las mismas manijas, así que todo lo de
//! la biblioteca (`Mutex`, `Local`, el asignador) vale entre ellos. `crear`
//! pone el hilo siempre en el primero; `crear_en`, en el que se le diga.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::arch::asm;
use core::mem;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use comun::llamadas::{Error, Llamada, PLAZO_INFINITO, mapeo, propiedad, senales};

use crate::avisos;
use crate::compartido::estaticos;
use crate::dinamico;
use crate::llamada::{self, Bruta};
use crate::manija::{Hilo, Proceso};
use crate::memoria::{self, TAMANO_PAGINA};
use crate::panico;
use crate::sinc::Mutex;
use crate::tiempo::{Duracion, Instante};

/// Cantidad de valores locales por hilo.
pub const RANURAS: usize = 32;
/// Pila que usa `lanzar` si no se pide otra.
pub const PILA_PREDETERMINADA: usize = 256 * 1024;
/// Pila más chica que se concede (incluye el bloque del hilo).
pub const PILA_MINIMA: usize = 16 * 1024;

/// Tamaño de la página de guarda bajo la pila.
const GUARDA: usize = TAMANO_PAGINA;

/// Datos propios de cada hilo; su dirección es la base de FS.
#[repr(C)]
pub(crate) struct Bloque {
    /// Dirección de este mismo bloque: `fs:[0]`. Debe ser el primer campo.
    propio: AtomicUsize,
    /// Manija (en este proceso) del propio hilo, 0 si todavía no se pidió.
    manija: AtomicU32,
    /// `true` mientras el hilo atiende un pánico.
    en_panico: AtomicBool,
    /// Pila alterna de avisos del hilo (ver `avisos`).
    pub(crate) pila_avisos_base: AtomicUsize,
    pub(crate) pila_avisos_largo: AtomicUsize,
    /// Identificador del hilo (0 mientras no se pida).
    id: AtomicU64,
    /// Valores de `Local`.
    ranuras: [AtomicUsize; RANURAS],
}

impl Bloque {
    const fn nuevo() -> Bloque {
        Bloque {
            propio: AtomicUsize::new(0),
            manija: AtomicU32::new(0),
            en_panico: AtomicBool::new(false),
            pila_avisos_base: AtomicUsize::new(0),
            pila_avisos_largo: AtomicUsize::new(0),
            id: AtomicU64::new(0),
            ranuras: [const { AtomicUsize::new(0) }; RANURAS],
        }
    }
}

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// Bloque del hilo principal (sin cargador dinámico).
    bloque_principal: Bloque,
    /// `true` cuando el hilo principal ya instaló su bloque (y, por tanto,
    /// todos los hilos de la biblioteca tienen el suyo).
    bloque_listo: AtomicBool,
    /// Manija del proceso propio (0 = todavía no se pidió).
    proceso: AtomicU32,
    /// Próxima ranura libre de `Local`.
    proxima_ranura: Mutex<usize>,
    /// Destructor (dirección de una `unsafe fn(usize)`) de cada ranura, 0 si no tiene.
    destructores: [AtomicUsize; RANURAS],
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios {
            bloque_principal: Bloque::nuevo(),
            bloque_listo: AtomicBool::new(false),
            proceso: AtomicU32::new(0),
            proxima_ranura: Mutex::new(0),
            destructores: [const { AtomicUsize::new(0) }; RANURAS],
        }
    }
}

#[inline(always)]
fn propios() -> &'static Propios {
    &estaticos().hilo
}

/// Hilos que creó esta copia de la biblioteca: su código corre en ellos hasta
/// su última instrucción. Es de cada copia, no de `compartido`: así un módulo
/// sabe si alguna vez corrió un hilo suyo.
static HILOS_CREADOS: AtomicUsize = AtomicUsize::new(0);

/// Cuántos hilos creó esta copia de la biblioteca desde que arrancó.
pub fn creados() -> &'static AtomicUsize {
    &HILOS_CREADOS
}

/// `true` si algo del proceso puede volver a llamar a código que esté en el
/// rango de direcciones dado: un destructor de `Local`, el manejador de avisos
/// o una función de `panico::al_morir`.
pub fn hay_llamadas_a(inicio: usize, fin: usize) -> bool {
    propios().destructores.iter().any(|d| (inicio..fin).contains(&d.load(Ordering::Acquire)))
        || avisos::registrado_en(inicio, fin)
        || panico::registrado_en(inicio, fin)
}

// El bloque cabe en lo que el cargador dinámico deja sobre el puntero de hilo.
const _: () = assert!(mem::size_of::<Bloque>() <= dinamico::RESERVA);

/// Instala el bloque del hilo principal: calcula su dirección, fija la base de
/// FS con la propiedad `BASE_FS` y deja el bloque listo para `fs:[0]`. Lo llama
/// la entrada del programa antes de que nada use `Mutex` o `Local`.
pub(crate) fn iniciar_principal() -> Result<(), Error> {
    if propios().bloque_listo.load(Ordering::Acquire) {
        return Ok(());
    }
    let manija = llamada::hilo_actual()?;
    // Con cargador dinámico, el bloque va en el puntero de hilo que él
    // preparó (los bloques de TLS de los módulos quedan debajo); si no, en el
    // bloque estático.
    let bloque: &Bloque = match dinamico::tp_principal() {
        Some(tp) => {
            // SEGURIDAD: el cargador dinámico deja `RESERVA_BLOQUE_HILO` bytes
            // en cero desde `tp`, alineados a 64, para el bloque del hilo
            // principal (cabe: ver la comprobación al compilar de abajo); el
            // hilo principal es el único que corre todavía y el bloque vive
            // todo el proceso.
            unsafe {
                ptr::write(tp as *mut Bloque, Bloque::nuevo());
                &*(tp as *const Bloque)
            }
        }
        None => &propios().bloque_principal,
    };
    let direccion = bloque as *const Bloque as usize;
    bloque.propio.store(direccion, Ordering::Relaxed);
    bloque.manija.store(manija, Ordering::Relaxed);
    let base = (direccion as u64).to_ne_bytes();
    if let Err(e) = llamada::objeto_escribir_propiedad(manija, propiedad::BASE_FS, &base) {
        bloque.manija.store(0, Ordering::Relaxed);
        let _ = llamada::manija_cerrar(manija);
        return Err(e);
    }
    propios().bloque_listo.store(true, Ordering::Release);
    // Se pide ya, desde el hilo principal: si el programa llega a tener varios
    // procesos, el propio es el primero y no el que antes cree un hilo. Si
    // falla, `crear` lo vuelve a pedir y devuelve el error.
    let _ = proceso_propio();
    Ok(())
}

/// Llama a `f` con el bloque del hilo actual; `None` si todavía no hay bloques.
pub(crate) fn con_bloque<R>(f: impl FnOnce(&Bloque) -> R) -> Option<R> {
    if !propios().bloque_listo.load(Ordering::Acquire) {
        return None;
    }
    let direccion: usize;
    // SEGURIDAD: con `bloque_listo` encendido, la base de FS de todo hilo de la
    // biblioteca apunta a su `Bloque` y `fs:[0]` lo contiene a sí mismo; la
    // lectura solo toca memoria.
    unsafe {
        asm!(
            "mov {}, qword ptr fs:[0]",
            out(reg) direccion,
            options(nostack, readonly, preserves_flags),
        );
    }
    if direccion == 0 {
        return None;
    }
    // SEGURIDAD: el bloque vive hasta que el hilo termina y solo se usa dentro
    // de esta llamada, en el propio hilo; sus campos son atómicos.
    Some(f(unsafe { &*(direccion as *const Bloque) }))
}

/// Manija (en este proceso) del hilo actual, la que `Mutex` pasa como dueño al
/// núcleo. 0 si no se puede obtener. La primera vez pide una al núcleo; se
/// cierra cuando el hilo termina.
pub(crate) fn manija_propia() -> Bruta {
    con_bloque(|bloque| {
        let manija = bloque.manija.load(Ordering::Relaxed);
        if manija != 0 {
            return manija;
        }
        match llamada::hilo_actual() {
            Ok(nueva) => {
                bloque.manija.store(nueva, Ordering::Relaxed);
                nueva
            }
            Err(_) => 0,
        }
    })
    .unwrap_or(0)
}

/// Marca que el hilo atiende un pánico. `Some(true)` si ya lo estaba (pánico
/// dentro del pánico); `None` si no hay bloque.
pub(crate) fn marcar_panico() -> Option<bool> {
    con_bloque(|bloque| bloque.en_panico.swap(true, Ordering::Relaxed))
}

/// Identificador del hilo actual.
pub fn id() -> Result<u64, Error> {
    let conocido = con_bloque(|bloque| bloque.id.load(Ordering::Relaxed)).unwrap_or(0);
    if conocido != 0 {
        return Ok(conocido);
    }
    let manija = manija_propia();
    if manija == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    let mut bytes = [0u8; 8];
    let n = llamada::objeto_leer_propiedad(manija, propiedad::ID, &mut bytes)?;
    if n != bytes.len() {
        return Err(Error::FormatoInvalido);
    }
    let valor = u64::from_ne_bytes(bytes);
    let _ = con_bloque(|bloque| bloque.id.store(valor, Ordering::Relaxed));
    Ok(valor)
}

// ---------------------------------------------------------------------------
// Sueño y cesión
// ---------------------------------------------------------------------------

/// Duerme el hilo durante `duracion`.
pub fn dormir(duracion: Duracion) {
    dormir_hasta(Instante::ahora().mas(duracion));
}

/// Duerme el hilo hasta el instante. Los avisos no lo despiertan antes de tiempo.
pub fn dormir_hasta(plazo: Instante) {
    while !plazo.vencido() {
        match llamada::dormir(plazo.plazo()) {
            Ok(()) | Err(Error::PlazoVencido) => return,
            Err(Error::Interrumpido) => {}
            // Un error distinto no se arregla reintentando.
            Err(_) => return,
        }
    }
}

/// Duerme `ns` nanosegundos.
pub fn dormir_ns(ns: u64) {
    dormir(Duracion::desde_ns(ns));
}

/// Cede el procesador a otro hilo listo.
pub fn ceder() {
    // `HiloCeder` no tiene error posible que el llamador pueda atender.
    let _ = llamada::hilo_ceder();
}

// ---------------------------------------------------------------------------
// Creación y unión
// ---------------------------------------------------------------------------

const CORRIENDO: u32 = 0;
const DESPRENDIDO: u32 = 1;
const TERMINADO: u32 = 2;

/// Lo que comparten el hilo y quien lo creó.
struct Compartido {
    situacion: AtomicU32,
    codigo: AtomicI64,
    /// Manija en bruto del espacio propio, para liberar la pila.
    espacio: Bruta,
    /// Región mapeada del hilo (guarda, pila y bloque).
    base: usize,
    largo: usize,
}

/// Lo que recibe la entrada del hilo.
struct Lanzamiento {
    cierre: Box<dyn FnOnce() -> i64 + Send>,
    compartido: Arc<Compartido>,
}

/// Manija del proceso propio (se pide una vez y se conserva); en un programa
/// de varios procesos, la del primero.
pub(crate) fn proceso_propio() -> Result<Bruta, Error> {
    let guardada = &propios().proceso;
    let conocida = guardada.load(Ordering::Acquire);
    if conocida != 0 {
        return Ok(conocida);
    }
    let nueva = llamada::proceso_actual()?;
    match guardada.compare_exchange(0, nueva, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Ok(nueva),
        Err(otra) => {
            // Otro hilo se adelantó: la manija sobrante se cierra.
            let _ = llamada::manija_cerrar(nueva);
            Ok(otra)
        }
    }
}

/// Un hilo creado con `crear` o `crear_en`. Si se suelta sin `unir`, el hilo sigue corriendo
/// desprendido y su pila se libera cuando termina.
pub struct HiloUnido {
    hilo: Hilo,
    compartido: Arc<Compartido>,
    unido: bool,
}

/// Crea y arranca un hilo que ejecuta `cierre`; el valor que devuelve es el
/// código que entrega `unir`. `pila_bytes` es el tamaño de la pila, bloque del
/// hilo incluido (mínimo `PILA_MINIMA`), y se redondea a páginas.
pub fn crear(
    nombre: &str,
    pila_bytes: usize,
    cierre: Box<dyn FnOnce() -> i64 + Send>,
) -> Result<HiloUnido, Error> {
    iniciar_principal()?;
    crear_con(proceso_propio()?, nombre, pila_bytes, false, cierre)
}

/// Como `crear`, pero el hilo corre en `proceso`, que tiene que compartir con
/// este la zona anfitriona y la tabla de manijas (`Proceso::crear_huesped`).
/// `primero` arranca con él el proceso (`ProcesoIniciar`); los demás hilos se
/// crean después.
///
/// La pila y el bloque van en la zona compartida, por el espacio del primer
/// proceso: desprendido, el hilo libera su pila aunque el suyo sea el último
/// hilo de su proceso, porque la zona no depende de ese proceso. Su manija
/// propia sale de la tabla compartida, así que no se repite en ningún otro
/// hilo del programa y sirve como dueño de un `Mutex` en todos sus procesos.
///
/// A un hilo desprendido cuyo proceso se termina desde fuera nadie le libera
/// la pila, y lo que tuviera tomado queda tomado: los procesos de un programa
/// se terminan haciendo que sus hilos salgan.
pub fn crear_en(
    proceso: &Proceso,
    nombre: &str,
    pila_bytes: usize,
    primero: bool,
    cierre: Box<dyn FnOnce() -> i64 + Send>,
) -> Result<HiloUnido, Error> {
    iniciar_principal()?;
    crear_con(proceso.en_bruto(), nombre, pila_bytes, primero, cierre)
}

fn crear_con(
    proceso: Bruta,
    nombre: &str,
    pila_bytes: usize,
    primero: bool,
    cierre: Box<dyn FnOnce() -> i64 + Send>,
) -> Result<HiloUnido, Error> {
    let util = pila_bytes
        .max(PILA_MINIMA)
        .checked_next_multiple_of(TAMANO_PAGINA)
        .ok_or(Error::FueraDeRango)?;
    // Con cargador dinámico, bajo el bloque van los bloques de TLS de los
    // módulos y el bloque se alinea a lo que pide el TLS.
    let (tls_tamano, tls_alineacion) = dinamico::tls();
    let tamano_bloque = mem::size_of::<Bloque>().next_multiple_of(64);
    let extra = tls_tamano
        .checked_add(tamano_bloque)
        .and_then(|n| n.checked_add(tls_alineacion))
        .and_then(|n| n.checked_next_multiple_of(TAMANO_PAGINA))
        .ok_or(Error::FueraDeRango)?;
    let total = util
        .checked_add(GUARDA)
        .and_then(|n| n.checked_add(extra))
        .ok_or(Error::FueraDeRango)?;

    let region = memoria::mapear_anonima(total, mapeo::LEER | mapeo::ESCRIBIR)?;
    let base = region.direccion();
    // SEGURIDAD: la guarda es la primera página de la región recién mapeada y
    // nadie la usa; quitarle los permisos no invalida ninguna referencia.
    unsafe { memoria::proteger(base, GUARDA, 0)? };

    let bloque = (base + total - tamano_bloque) & !(tls_alineacion - 1);
    let tope_pila = bloque - tls_tamano;
    // SEGURIDAD: `[tope_pila, bloque + 8)` está dentro de la región recién
    // mapeada (se reservó `extra` para el TLS, el bloque y la alineación), en
    // cero, y nadie más la conoce; `bloque` está alineado a `tls_alineacion`.
    unsafe { dinamico::tls_iniciar(bloque) };
    let contenido = Bloque::nuevo();
    contenido.propio.store(bloque, Ordering::Relaxed);
    // SEGURIDAD: `bloque` está dentro de la región recién mapeada con lectura y
    // escritura, alineado a 64 (al menos), con `tamano_bloque` bytes hasta el
    // final de la región, y ningún otro código lo conoce todavía.
    unsafe { ptr::write(bloque as *mut Bloque, contenido) };

    // SEGURIDAD: la manija que devuelve `hilo_crear` es nueva y nadie más la cierra.
    let hilo = unsafe { Hilo::desde_bruto(llamada::hilo_crear(proceso, nombre)?) };
    hilo.fijar_base_fs(bloque as u64)?;

    let compartido = Arc::new(Compartido {
        situacion: AtomicU32::new(CORRIENDO),
        codigo: AtomicI64::new(0),
        espacio: memoria::espacio_bruto(),
        base,
        largo: total,
    });
    let lanzamiento = Box::into_raw(Box::new(Lanzamiento {
        cierre,
        compartido: Arc::clone(&compartido),
    }));
    let entrada = entrada_hilo as *const () as u64;
    let inicio = if primero {
        llamada::proceso_iniciar(proceso, hilo.en_bruto(), entrada, tope_pila as u64, lanzamiento as u64, 0)
    } else {
        // SEGURIDAD: `entrada_hilo` es una `extern "C" fn(u64, u64) -> !` de este
        // programa; la pila termina justo bajo el TLS y el bloque del hilo y es de
        // uso exclusivo suyo; `arg0` es el puntero que `entrada_hilo` reconstruye.
        unsafe { hilo.iniciar(entrada, tope_pila as u64, lanzamiento as u64, 0) }
    };
    if let Err(e) = inicio {
        // SEGURIDAD: el hilo no arrancó, así que nadie más tiene `lanzamiento`,
        // que salió de `Box::into_raw` arriba.
        drop(unsafe { Box::from_raw(lanzamiento) });
        return Err(e);
    }
    HILOS_CREADOS.fetch_add(1, Ordering::Release);
    // El hilo corre: su región pasa a ser suya y la liberan quien lo una o él mismo.
    let _ = region.into_raw();
    Ok(HiloUnido {
        hilo,
        compartido,
        unido: false,
    })
}

/// Crea un hilo con la pila predeterminada.
pub fn lanzar(
    nombre: &str,
    cierre: impl FnOnce() -> i64 + Send + 'static,
) -> Result<HiloUnido, Error> {
    crear(nombre, PILA_PREDETERMINADA, Box::new(cierre))
}

impl HiloUnido {
    /// La manija del hilo.
    pub fn hilo(&self) -> &Hilo {
        &self.hilo
    }

    /// `true` si el hilo ya terminó de ejecutar su cierre.
    pub fn ha_terminado(&self) -> bool {
        self.compartido.situacion.load(Ordering::Acquire) == TERMINADO
    }

    /// Espera a que el hilo termine y devuelve su código; libera su pila.
    pub fn unir(mut self) -> Result<i64, Error> {
        self.esperar_fin()?;
        self.unido = true;
        let codigo = self.compartido.codigo.load(Ordering::Acquire);
        // SEGURIDAD: el hilo terminó (`TERMINADO` observado en el núcleo): ya no
        // usa su pila ni su bloque, y nadie más tiene punteros a la región.
        unsafe { memoria::desmapear(self.compartido.base, self.compartido.largo)? };
        Ok(codigo)
    }

    /// Deja que el hilo siga solo: al terminar libera su propia pila.
    pub fn desprender(self) {}

    /// Espera la señal `TERMINADO` del hilo.
    fn esperar_fin(&self) -> Result<(), Error> {
        loop {
            match self.hilo.esperar(senales::TERMINADO, PLAZO_INFINITO) {
                Ok(_) => return Ok(()),
                Err(Error::Interrumpido) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for HiloUnido {
    fn drop(&mut self) {
        if self.unido {
            return;
        }
        let anterior = self
            .compartido
            .situacion
            .swap(DESPRENDIDO, Ordering::AcqRel);
        if anterior == TERMINADO && self.esperar_fin().is_ok() {
            // El hilo llegó al final de su código antes del desprendimiento: la
            // pila la libera quien lo desprende, cuando el núcleo ya lo dio por terminado.
            // SEGURIDAD: el hilo terminó y nadie más usa su región.
            let _ = unsafe { memoria::desmapear(self.compartido.base, self.compartido.largo) };
        }
    }
}

/// Entrada de todo hilo creado con `crear` o `crear_en`.
extern "C" fn entrada_hilo(arg0: u64, _arg1: u64) -> ! {
    // SEGURIDAD: `arg0` es el puntero de `Box::into_raw` que `crear` pasó; el
    // núcleo arranca el hilo una sola vez, así que se reconstruye una sola vez.
    let lanzamiento = unsafe { Box::from_raw(arg0 as *mut Lanzamiento) };
    let Lanzamiento { cierre, compartido } = *lanzamiento;
    let codigo = cierre();
    terminar_hilo(compartido, codigo)
}

/// Número de la llamada que cierra el hilo.
const NUM_HILO_SALIR: u32 = Llamada::HiloSalir as u32;
/// Número de la llamada que desmapea.
const NUM_ESPACIO_DESMAPEAR: u64 = Llamada::EspacioDesmapear as u64;

/// Final de un hilo: destruye sus valores locales, publica su código y sale.
/// Si lo desprendieron, libera su propia pila en el mismo acto de salir.
fn terminar_hilo(compartido: Arc<Compartido>, codigo: i64) -> ! {
    avisos::liberar_pila_del_hilo();
    destruir_locales();
    compartido.codigo.store(codigo, Ordering::Release);
    let (espacio, base, largo) = (compartido.espacio, compartido.base, compartido.largo);
    let desprendido = compartido.situacion.swap(TERMINADO, Ordering::AcqRel) == DESPRENDIDO;
    drop(compartido);
    // Después de esto el hilo ya no usa `Mutex`, `Local` ni el asignador.
    let manija = con_bloque(|bloque| bloque.manija.swap(0, Ordering::Relaxed)).unwrap_or(0);
    if manija != 0 {
        let _ = llamada::manija_cerrar(manija);
    }
    if desprendido {
        salir_liberando_pila(espacio, base, largo)
    } else {
        llamada::hilo_salir()
    }
}

/// Desmapea la región del hilo y sale, sin tocar la pila entre las dos llamadas.
fn salir_liberando_pila(espacio: Bruta, base: usize, largo: usize) -> ! {
    // SEGURIDAD: la región es la del propio hilo, que la libera a sí mismo
    // porque lo desprendieron; entre `EspacioDesmapear` y `HiloSalir` solo se
    // usan registros (el núcleo cambia de pila en cada `syscall`), y `HiloSalir`
    // no vuelve. Con `noreturn` no se declara qué registros se destruyen.
    unsafe {
        asm!(
            "syscall",
            "mov eax, {salir}",
            "syscall",
            "ud2",
            salir = const NUM_HILO_SALIR,
            in("rax") NUM_ESPACIO_DESMAPEAR,
            in("rdi") espacio as u64,
            in("rsi") base as u64,
            in("rdx") largo as u64,
            options(noreturn, nostack),
        )
    }
}

// ---------------------------------------------------------------------------
// Almacenamiento local de hilo
// ---------------------------------------------------------------------------

/// Destruye el valor de tipo `T` cuya caja está en `puntero`.
///
/// # Seguridad
/// `puntero` debe venir de `Box::<T>::into_raw` y no usarse después.
unsafe fn destruir<T>(puntero: usize) {
    // SEGURIDAD: la exige quien llama.
    drop(unsafe { Box::from_raw(puntero as *mut T) });
}

/// Destruye los valores locales del hilo actual.
fn destruir_locales() {
    for indice in 0..RANURAS {
        let puntero =
            con_bloque(|bloque| bloque.ranuras[indice].swap(0, Ordering::Relaxed)).unwrap_or(0);
        if puntero == 0 {
            continue;
        }
        let destructor = propios().destructores[indice].load(Ordering::Acquire);
        if destructor == 0 {
            continue;
        }
        // SEGURIDAD: `destructor` se guardó en `Local::ranura` como la
        // dirección de `destruir::<T>` y `puntero` es la caja de ese mismo `T`.
        unsafe {
            let destructor: unsafe fn(usize) =
                mem::transmute::<usize, unsafe fn(usize)>(destructor);
            destructor(puntero);
        }
    }
}

/// Un valor de `T` por hilo, creado con `inicial` la primera vez que cada hilo
/// lo usa y destruido cuando el hilo termina. Se declara como `static`:
///
/// ```ignore
/// static CONTADOR: Local<core::cell::Cell<u32>> = Local::new(|| core::cell::Cell::new(0));
/// CONTADOR.con(|c| c.set(c.get() + 1));
/// ```
pub struct Local<T: 'static> {
    /// Ranura asignada más uno (0 = todavía sin ranura).
    ranura: AtomicUsize,
    inicial: fn() -> T,
}

impl<T: 'static> Local<T> {
    pub const fn new(inicial: fn() -> T) -> Local<T> {
        Local {
            ranura: AtomicUsize::new(0),
            inicial,
        }
    }

    /// Índice de la ranura de este `Local`, asignándola la primera vez.
    fn indice(&self) -> usize {
        let asignada = self.ranura.load(Ordering::Acquire);
        if asignada != 0 {
            return asignada - 1;
        }
        let mut proxima = propios().proxima_ranura.tomar();
        let asignada = self.ranura.load(Ordering::Acquire);
        if asignada != 0 {
            return asignada - 1;
        }
        let indice = *proxima;
        if indice >= RANURAS {
            panic!(
                "se agotaron las {} ranuras de almacenamiento local de hilo",
                RANURAS
            );
        }
        *proxima += 1;
        propios().destructores[indice].store(
            destruir::<T> as unsafe fn(usize) as usize,
            Ordering::Release,
        );
        self.ranura.store(indice + 1, Ordering::Release);
        indice
    }

    /// Llama a `f` con el valor de este hilo, creándolo si hace falta.
    pub fn con<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        let indice = self.indice();
        let existente = con_bloque(|bloque| bloque.ranuras[indice].load(Ordering::Relaxed))
            .expect("Local usado en un hilo sin bloque propio (no lo creó la biblioteca)");
        let puntero = if existente != 0 {
            existente
        } else {
            let nuevo = Box::into_raw(Box::new((self.inicial)())) as usize;
            let _ = con_bloque(|bloque| bloque.ranuras[indice].store(nuevo, Ordering::Relaxed));
            nuevo
        };
        // SEGURIDAD: `puntero` es la caja de un `T` de este `Local` y de este
        // hilo; solo se destruye al terminar el hilo, después de este uso.
        f(unsafe { &*(puntero as *const T) })
    }
}
