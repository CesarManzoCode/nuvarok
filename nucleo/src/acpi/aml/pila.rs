//! Pila propia del intérprete.
//!
//! El AML anida llamadas y expresiones, y el intérprete las sigue con
//! recursión; la pila de un hilo del núcleo (16 KiB) no alcanza. Por eso cada
//! evaluación corre en una pila de `TAMANO_PILA` bytes que se reserva una vez
//! al iniciar. Como un solo hilo ejecuta AML a la vez (el cerrojo del
//! intérprete), basta una.
//!
//! La pila no tiene página de guarda: lo que impide desbordarla es la
//! comprobación de `posicion_actual()` contra el límite que hace el
//! intérprete en cada nivel de anidamiento, dejando `MARGEN_PILA` libres para
//! las funciones hoja y las interrupciones.

use alloc::vec::Vec;
use core::arch::asm;

use super::ErrorAml;

/// Memoria de la pila, alineada a 16 bytes.
pub(super) struct PilaAml {
    memoria: Vec<u128>,
}

impl PilaAml {
    pub(super) fn nueva(bytes: usize) -> Result<PilaAml, ErrorAml> {
        let cantidad = bytes / core::mem::size_of::<u128>();
        let mut memoria = Vec::new();
        memoria
            .try_reserve_exact(cantidad)
            .map_err(|_| fallo!(SinMemoria, "no hay memoria para la pila del intérprete ({} bytes)", bytes))?;
        memoria.resize(cantidad, 0);
        Ok(PilaAml { memoria })
    }

    /// Dirección más baja de la pila.
    pub(super) fn base(&self) -> usize {
        self.memoria.as_ptr() as usize
    }

    /// Dirección siguiente a la más alta (alineada a 16): donde empieza a crecer.
    pub(super) fn tope(&self) -> usize {
        self.base() + self.memoria.len() * core::mem::size_of::<u128>()
    }
}

/// Dirección aproximada del tope actual de la pila (la de una variable local).
#[inline(never)]
pub(super) fn posicion_actual() -> usize {
    let marcador = 0u8;
    core::hint::black_box(&marcador) as *const u8 as usize
}

/// Llama a `funcion(dato)` con la pila empezando en `tope` y vuelve a la pila
/// original.
///
/// # Seguridad
/// `tope` debe ser el final de una región escribible, alineado a 16 bytes, que
/// nadie más use mientras dura la llamada y con espacio suficiente para todo
/// lo que haga `funcion`.
unsafe fn llamar_con_pila(tope: usize, funcion: extern "C" fn(*mut u8), dato: *mut u8) {
    // SEGURIDAD: según el contrato de la función, `tope` es una pila válida y
    // libre. Se guarda rsp en r12 (preservado por la convención de llamadas,
    // así que `funcion` lo devuelve intacto), se cambia de pila, se llama con
    // rsp alineado a 16 antes del `call`, y se restaura rsp. r12 se declara
    // como salida para que el compilador no ponga ahí ninguna entrada y lo
    // dé por modificado; los registros que la llamada puede romper los cubre
    // `clobber_abi`.
    unsafe {
        asm!(
            "mov r12, rsp",
            "mov rsp, {tope}",
            "call {funcion}",
            "mov rsp, r12",
            tope = in(reg) tope,
            funcion = in(reg) funcion,
            in("rdi") dato,
            out("r12") _,
            clobber_abi("C"),
        );
    }
}

/// Ejecuta `f` en la pila que termina en `tope` y devuelve su resultado.
///
/// `tope` debe venir de `PilaAml::tope()` de una pila que solo usa quien tiene
/// el cerrojo del intérprete, y quien llama debe tenerlo.
pub(super) fn ejecutar<R>(tope: usize, f: impl FnOnce() -> R) -> R {
    let mut funcion = Some(f);
    let mut resultado: Option<R> = None;
    let mut cuerpo = || {
        if let Some(f) = funcion.take() {
            resultado = Some(f());
        }
    };
    let mut dinamico: &mut dyn FnMut() = &mut cuerpo;

    extern "C" fn trampolin(dato: *mut u8) {
        // SEGURIDAD: `dato` es la dirección de `dinamico`, que vive en el
        // marco de `ejecutar` durante toda la llamada y nadie más usa mientras tanto.
        let f = unsafe { &mut *dato.cast::<&mut dyn FnMut()>() };
        f();
    }

    // SEGURIDAD: `tope` es el final de la pila del intérprete (16 bytes de
    // alineación, memoria del montón escribible que vive mientras exista el
    // intérprete) y quien llama tiene el cerrojo, así que nadie más la usa.
    // El intérprete comprueba el espacio restante en cada nivel de
    // anidamiento, así que `f` no la desborda.
    unsafe { llamar_con_pila(tope, trampolin, (&raw mut dinamico).cast::<u8>()) };

    match resultado {
        Some(r) => r,
        None => panic!("AML: la función ejecutada en la pila del intérprete no terminó (invariante rota)"),
    }
}
