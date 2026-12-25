//! Interrupciones entre procesadores: llamada remota, reprogramar y parada.
//!
//! # Llamada remota
//! Cada CPU tiene una casilla de petición propia (función, dato, CPU destino
//! que faltan y cuenta de pendientes); no hay memoria dinámica en el camino.
//! La CPU que llama llena su casilla, marca su bit en `REMITENTES_ACTIVOS` y
//! envía la IPI 0xF2 a cada destino. Cada destino recorre los remitentes
//! activos, se quita de los destinos de cada casilla (un solo intento gana),
//! ejecuta la función y descuenta un pendiente. La casilla se reutiliza solo
//! cuando no quedan pendientes.
//!
//! Bloqueo mutuo: dos CPU que se llaman a la vez con interrupciones apagadas
//! se esperarían para siempre; por eso, mientras espera, cada CPU atiende las
//! peticiones que le llegaron. Las funciones remotas corren con
//! interrupciones apagadas y no pueden hacer otra llamada remota (lo detecta
//! `llamada_en_curso`).
//!
//! # Parada (pánico)
//! `parar_las_demas` envía 0xF3 a todas; las que no se detienen en 100 ms
//! reciben una NMI, y `fallos::nmi` debe llamar a `detener_esta_cpu` si
//! `parada_solicitada()` (I-008, sección 11).
//!
//! # Pausa (depurador del núcleo)
//! `pausar_las_demas` detiene a las demás CPU de forma reanudable: marca la
//! pausa y le manda una NMI a cada una (entra aunque tengan las interrupciones
//! apagadas). `fallos::nmi` reconoce la NMI con `tomar_pausa_pedida` y la CPU
//! gira dentro del manejador (`depurador::en_pausa`) hasta que
//! `reanudar_las_demas` quita la marca.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use super::apic;
use super::idt::{VECTOR_LLAMADA_REMOTA, VECTOR_PARADA, VECTOR_REPROGRAMAR};
use super::percpu::{self, MAX_CPUS, MascaraCpus, PorCpu};
use super::registros;
use crate::sinc::Vigilancia;

/// Petición de llamada remota de una CPU.
#[repr(align(64))]
struct Peticion {
    /// `fn(usize)` guardada como dirección.
    funcion: AtomicUsize,
    dato: AtomicUsize,
    /// CPU que todavía no tomaron la petición.
    destinos: MascaraCpus,
    /// CPU que todavía no terminaron la función.
    pendientes: AtomicU32,
}

impl Peticion {
    const VACIA: Peticion = Peticion {
        funcion: AtomicUsize::new(0),
        dato: AtomicUsize::new(0),
        destinos: MascaraCpus::vacia(),
        pendientes: AtomicU32::new(0),
    };
}

static PETICIONES: PorCpu<Peticion> = PorCpu([const { Peticion::VACIA }; MAX_CPUS]);

/// CPU cuya casilla puede tener destinos sin atender.
static REMITENTES_ACTIVOS: MascaraCpus = MascaraCpus::vacia();

/// Se pidió detener todas las CPU (pánico).
static PARADA_SOLICITADA: AtomicBool = AtomicBool::new(false);

/// Las demás CPU deben quedarse en pausa (depurador del núcleo).
static PAUSA_ACTIVA: AtomicBool = AtomicBool::new(false);
/// A esta CPU se le mandó la NMI de pausa y todavía no la atendió.
static PAUSA_PEDIDA: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);
/// Esta CPU está girando en pausa.
static EN_PAUSA: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);

/// Ejecuta `funcion(dato)` en cada CPU en línea de `mascara`. En esta misma
/// CPU se llama directo. Las CPU de la máscara que no están en línea se
/// ignoran. Si `esperar`, vuelve cuando todas terminaron; si no, vuelve en
/// cuanto envió las IPI (la próxima llamada desde esta CPU espera a que
/// terminen antes de reusar la casilla).
///
/// La función corre con interrupciones apagadas y no debe hacer otra llamada
/// remota ni tomar un candado que quien llama tenga.
pub fn llamar_en(mascara: &MascaraCpus, funcion: fn(usize), dato: usize, esperar: bool) {
    let interrupciones = registros::apagar_interrupciones();
    let datos = percpu::actual();
    assert!(
        !datos.llamada_en_curso.swap(true, Ordering::Acquire),
        "ipi: llamada remota desde dentro de otra llamada remota en la misma CPU"
    );
    let yo = datos.indice();
    let peticion = &PETICIONES.0[yo];

    // La casilla se reusa solo cuando la petición anterior terminó.
    esperar_peticion(peticion);
    REMITENTES_ACTIVOS.quitar(yo);

    let destinos = MascaraCpus::vacia();
    for cpu in mascara.iterar() {
        if cpu != yo && percpu::de(cpu).is_some_and(percpu::DatosCpu::en_linea) {
            destinos.poner(cpu);
        }
    }
    let cantidad = destinos.cantidad() as u32;

    if cantidad > 0 {
        peticion.funcion.store(funcion as usize, Ordering::Relaxed);
        peticion.dato.store(dato, Ordering::Relaxed);
        peticion.pendientes.store(cantidad, Ordering::Relaxed);
        // Publicar los destinos (liberar) después de función, dato y cuenta.
        for cpu in destinos.iterar() {
            peticion.destinos.poner(cpu);
        }
        REMITENTES_ACTIVOS.poner(yo);
        for cpu in destinos.iterar() {
            if let Some(destino) = percpu::de(cpu) {
                apic::enviar_ipi(destino.id_apic(), VECTOR_LLAMADA_REMOTA);
                crate::medicion::traza::registrar(crate::medicion::traza::categoria::IPIS, crate::medicion::traza::tipo::IPI_ENVIADA, u64::from(VECTOR_LLAMADA_REMOTA), cpu as u32);
            }
        }
        crate::medicion::contar_n(crate::medicion::Contador::Ipis, u64::from(cantidad));
    }

    if mascara.contiene(yo) {
        funcion(dato);
    }

    if esperar && cantidad > 0 {
        esperar_peticion(peticion);
        REMITENTES_ACTIVOS.quitar(yo);
    }
    datos.llamada_en_curso.store(false, Ordering::Release);
    registros::restaurar_interrupciones(interrupciones);
}

/// `llamar_en` con todas las CPU en línea (incluida esta).
pub fn llamar_en_todas(funcion: fn(usize), dato: usize, esperar: bool) {
    llamar_en(&MascaraCpus::en_linea(), funcion, dato, esperar);
}

/// Espera a que no queden pendientes en la petición, atendiendo mientras
/// tanto las peticiones que llegan a esta CPU.
fn esperar_peticion(peticion: &Peticion) {
    let mut vigilancia = Vigilancia::nueva();
    while peticion.pendientes.load(Ordering::Acquire) != 0 {
        atender_llamadas();
        if vigilancia.vuelta() {
            for cpu in peticion.destinos.iterar() {
                crate::error!("ipi: la CPU {} no tomó una llamada remota en 5 s", cpu);
            }
            panic!("ipi: una llamada remota no terminó en 5 s (CPU trabada con interrupciones apagadas)");
        }
    }
}

/// Atiende las peticiones dirigidas a esta CPU. La llama la IPI 0xF2 y la
/// espera de `llamar_en`; corre con interrupciones apagadas.
pub(super) fn atender_llamadas() {
    let yo = percpu::indice();
    for remitente in REMITENTES_ACTIVOS.iterar() {
        let peticion = &PETICIONES.0[remitente];
        if !peticion.destinos.quitar_si_estaba(yo) {
            continue;
        }
        let direccion = peticion.funcion.load(Ordering::Relaxed);
        let dato = peticion.dato.load(Ordering::Relaxed);
        // SEGURIDAD: la dirección la escribió `llamar_en` desde una `fn(usize)`
        // antes de publicar el destino que esta CPU acaba de tomar (con
        // adquirir), y no cambia hasta que esta CPU descuente su pendiente.
        let funcion = unsafe { core::mem::transmute::<usize, fn(usize)>(direccion) };
        funcion(dato);
        peticion.pendientes.fetch_sub(1, Ordering::Release);
    }
}

/// Atiende desde fuera de la IPI las llamadas remotas dirigidas a esta CPU.
/// La usa el depurador del núcleo mientras una CPU espera detenida con las
/// interrupciones apagadas (una parada por el transporte de modo usuario):
/// así una invalidación de TLB u otra llamada remota que le pidan las CPU que
/// siguen corriendo no las deja esperando. Se llama con interrupciones apagadas.
pub fn atender_llamadas_pendientes() {
    atender_llamadas();
}

/// Si esta CPU está dentro de un `llamar_en` (no puede empezar otro).
pub fn llamada_en_curso_aqui() -> bool {
    percpu::actual().llamada_en_curso.load(Ordering::Acquire)
}

/// Pide a la CPU `cpu_indice` que replanifique: marca su bandera y, si es otra
/// CPU, le envía la IPI 0xF0 (que también la despierta de `hlt`).
pub fn reprogramar(cpu_indice: usize) {
    let Some(datos) = percpu::de(cpu_indice) else {
        return;
    };
    datos.reprogramar_pendiente().store(true, Ordering::Release);
    if cpu_indice != percpu::indice() && datos.en_linea() {
        apic::enviar_ipi(datos.id_apic(), VECTOR_REPROGRAMAR);
        crate::medicion::contar(crate::medicion::Contador::Ipis);
        crate::medicion::traza::registrar(crate::medicion::traza::categoria::IPIS, crate::medicion::traza::tipo::IPI_ENVIADA, u64::from(VECTOR_REPROGRAMAR), cpu_indice as u32);
    }
}

/// Indica si se pidió detener todas las CPU.
pub fn parada_solicitada() -> bool {
    PARADA_SOLICITADA.load(Ordering::Acquire)
}

/// Detiene esta CPU para siempre, con interrupciones apagadas.
pub fn detener_esta_cpu() -> ! {
    registros::deshabilitar_interrupciones();
    // En operación VMX la CPU no atendería el INIT de un reinicio.
    crate::virtualizacion::apagar_cpu();
    percpu::actual().en_linea.store(false, Ordering::Release);
    loop {
        registros::detener();
    }
}

/// Detiene las demás CPU (pánico): IPI de parada y, a las que no se detienen
/// en 100 ms, NMI. Devuelve cuántas siguen en línea después de otros 100 ms.
pub fn parar_las_demas() -> usize {
    PARADA_SOLICITADA.store(true, Ordering::Release);
    crate::virtualizacion::apagar_cpu();
    if !apic::esta_listo() {
        return 0;
    }
    let yo = percpu::indice();
    let otras_en_linea = || percpu::todas().filter(|d| d.indice() != yo && d.en_linea()).count();
    if otras_en_linea() == 0 {
        return 0;
    }
    apic::enviar_ipi_todas_excepto_yo(VECTOR_PARADA);
    esperar_hasta(100_000_000, || otras_en_linea() == 0);
    for datos in percpu::todas().filter(|d| d.indice() != yo && d.en_linea()) {
        apic::enviar_nmi(datos.id_apic());
    }
    esperar_hasta(100_000_000, || otras_en_linea() == 0);
    otras_en_linea()
}

/// Pausa a las demás CPU en línea (depurador del núcleo): NMI a cada una y
/// espera hasta 100 ms a que todas giren en pausa. Devuelve cuántas no
/// llegaron a la pausa (siguen corriendo).
pub fn pausar_las_demas() -> usize {
    PAUSA_ACTIVA.store(true, Ordering::Release);
    if !apic::esta_listo() {
        return 0;
    }
    let yo = percpu::indice();
    let otras = || percpu::todas().filter(|d| d.indice() != yo && d.en_linea());
    for datos in otras() {
        PAUSA_PEDIDA.0[datos.indice()].store(true, Ordering::Release);
        apic::enviar_nmi(datos.id_apic());
    }
    let sin_pausa = || otras().filter(|d| !EN_PAUSA.0[d.indice()].load(Ordering::Acquire)).count();
    esperar_hasta(100_000_000, || sin_pausa() == 0);
    sin_pausa()
}

/// Termina la pausa: las CPU que giran en ella vuelven a lo que hacían.
/// Espera hasta 100 ms a que salgan, para que una pausa nueva no las
/// encuentre todavía dentro de la anterior.
pub fn reanudar_las_demas() {
    PAUSA_ACTIVA.store(false, Ordering::Release);
    let yo = percpu::indice();
    esperar_hasta(100_000_000, || {
        percpu::todas().all(|d| d.indice() == yo || !EN_PAUSA.0[d.indice()].load(Ordering::Acquire))
    });
}

/// Si la pausa sigue en pie.
pub fn pausa_activa() -> bool {
    PAUSA_ACTIVA.load(Ordering::Acquire)
}

/// Consume la marca de NMI de pausa de esta CPU. `true` si la NMI era de
/// pausa (aunque la pausa ya haya terminado: entonces no hay nada que hacer).
pub fn tomar_pausa_pedida() -> bool {
    PAUSA_PEDIDA.actual().swap(false, Ordering::AcqRel)
}

/// Marca si esta CPU está girando en pausa.
pub fn marcar_en_pausa(en_pausa: bool) {
    EN_PAUSA.actual().store(en_pausa, Ordering::Release);
}

/// Si la CPU `cpu` está girando en pausa.
pub fn esta_en_pausa(cpu: usize) -> bool {
    EN_PAUSA.de(cpu).is_some_and(|marca| marca.load(Ordering::Acquire))
}

/// Espera hasta que `listo()` o hasta `ns`, medido con el TSC (sin depender
/// del reloj, que puede estar roto en un pánico).
fn esperar_hasta(ns: u64, listo: impl Fn() -> bool) {
    let frecuencia = match crate::reloj::frecuencia_tsc() {
        0 => 3_000_000_000,
        f => f,
    };
    let ciclos = (u128::from(ns) * u128::from(frecuencia) / 1_000_000_000) as u64;
    let inicio = registros::leer_tsc();
    while !listo() && registros::leer_tsc().wrapping_sub(inicio) < ciclos {
        registros::pausa();
    }
}
