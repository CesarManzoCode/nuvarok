//! IDT y despacho de interrupciones y excepciones.
//!
//! Una sola IDT de 256 puertas, compartida por todas las CPU. Todas son
//! puertas de interrupción (apagan IF al entrar). Pilas IST: 1 doble fallo,
//! 2 NMI, 3 machine check, 4 depuración. La puerta de #BP (3) tiene DPL 3 para
//! que `int3` funcione en usuario.
//!
//! Vectores (contrato de la declaración `nucleo`):
//!
//! | Vector | Uso |
//! |---|---|
//! | 0x00..=0x1F | excepciones del procesador |
//! | 0x20..=0x2F | PIC 8259 reubicado y enmascarado (no deberían llegar) |
//! | 0x30..=0xDF | aparatos: `reservar_vector` y `registrar` |
//! | 0xE0 | temporizador del APIC → `reloj::temporizadores::interrupcion` |
//! | 0xF0 | reprogramar: solo marca `reprogramar_pendiente` |
//! | 0xF1 | vaciar TLB: lo registra `memoria` con `registrar` |
//! | 0xF2 | llamada remota (`ipi`) |
//! | 0xF3 | parada: la CPU se detiene para siempre (pánico) |
//! | 0xF4 | revisar al volver: no hace nada; fuerza el paso por `tareas::al_volver_a_usuario` |
//! | 0xF5 | errores de PCIe (MSI/MSI-X de AER de los puertos raíz) → `aparatos::errores_pcie::interrupcion` |
//! | 0xF6 | machine check: umbral de errores corregidos y errores diferidos (LVT extendida del APIC) → `errores::interrupcion` |
//! | 0xFE | error del APIC: se registra |
//! | 0xFF | espurio: sin EOI |

use core::arch::asm;
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::apic;
use super::entradas::{self, MarcoInterrupcion, TAMANO_TROZO};
use super::gdt::SELECTOR_CODIGO_NUCLEO;
use super::ipi;
use super::percpu;
use super::registros;
use crate::sinc::Candado;
use comun::llamadas::Error;

pub const VECTOR_PIC_INICIO: u8 = 0x20;
pub const VECTOR_PIC_FIN: u8 = 0x2F;
pub const VECTOR_APARATOS_INICIO: u8 = 0x30;
pub const VECTOR_APARATOS_FIN: u8 = 0xDF;
pub const VECTOR_TEMPORIZADOR: u8 = 0xE0;
pub const VECTOR_REPROGRAMAR: u8 = 0xF0;
pub const VECTOR_TLB: u8 = 0xF1;
pub const VECTOR_LLAMADA_REMOTA: u8 = 0xF2;
pub const VECTOR_PARADA: u8 = 0xF3;
pub const VECTOR_REVISAR: u8 = 0xF4;
/// Interrupción de AER de los puertos raíz PCIe.
pub const VECTOR_ERRORES_PCIE: u8 = 0xF5;
/// Umbral de errores corregidos y errores diferidos de machine check.
pub const VECTOR_ERRORES_MCA: u8 = 0xF6;
pub const VECTOR_ERROR_APIC: u8 = 0xFE;
pub const VECTOR_ESPURIO: u8 = 0xFF;

/// Excepciones del procesador.
pub const EXCEPCION_DEPURACION: u64 = 1;
pub const EXCEPCION_NMI: u64 = 2;
pub const EXCEPCION_PUNTO_RUPTURA: u64 = 3;
pub const EXCEPCION_DOBLE_FALLO: u64 = 8;
pub const EXCEPCION_FALLO_PAGINA: u64 = 14;
pub const EXCEPCION_MACHINE_CHECK: u64 = 18;

/// Manejador de un vector registrado: recibe el marco y el dato del registro.
/// Corre con interrupciones apagadas y debe ser corto; el EOI lo hace el
/// despacho después.
pub type ManejadorInterrupcion = fn(&mut MarcoInterrupcion, usize);

// --- La tabla ----------------------------------------------------------------------

/// En su propia página: con las tablas separadas se ve desde la de usuario.
#[repr(C, align(4096))]
struct Idt(UnsafeCell<[[u64; 2]; 256]>);

// SEGURIDAD: la CPU de arranque escribe la IDT una sola vez (`construir`)
// antes de que ninguna CPU la cargue; después solo la lee el procesador.
unsafe impl Sync for Idt {}

static IDT: Idt = Idt(UnsafeCell::new([[0; 2]; 256]));

/// Bytes de la IDT.
pub(super) const TAMANO: u64 = size_of::<Idt>() as u64;

/// Dirección virtual de la IDT.
pub(super) fn direccion() -> u64 {
    IDT.0.get() as u64
}

#[repr(C, packed)]
struct DescriptorTabla {
    limite: u16,
    base: u64,
}

/// Pila IST de cada vector (0 = sin IST).
const fn ist_de(vector: usize) -> u64 {
    match vector {
        8 => 1,
        2 => 2,
        18 => 3,
        1 => 4,
        _ => 0,
    }
}

/// Llena las 256 puertas.
///
/// # Seguridad
/// Una sola vez, en la CPU de arranque, antes de cualquier `cargar`.
pub(super) unsafe fn construir() {
    let base = if super::mitigaciones::plan().entradas_blindadas() {
        super::entradas_blindadas::preparar();
        (&raw const super::entradas_blindadas::nuvarok_blindada_vectores) as u64
    } else {
        (&raw const entradas::nuvarok_cpu_vectores) as u64
    };
    // SEGURIDAD: por contrato nadie lee la IDT todavía.
    let tabla = unsafe { &mut *IDT.0.get() };
    for (vector, puerta) in tabla.iter_mut().enumerate() {
        let destino = base + TAMANO_TROZO * vector as u64;
        let dpl: u64 = if vector as u64 == EXCEPCION_PUNTO_RUPTURA { 3 } else { 0 };
        // Presente, DPL, tipo 0xE (puerta de interrupción de 64 bits).
        let tipo = 0x80 | (dpl << 5) | 0xE;
        puerta[0] = (destino & 0xFFFF)
            | (u64::from(SELECTOR_CODIGO_NUCLEO) << 16)
            | (ist_de(vector) << 32)
            | (tipo << 40)
            | (((destino >> 16) & 0xFFFF) << 48);
        puerta[1] = destino >> 32;
    }
}

/// Carga la IDT en esta CPU.
///
/// # Seguridad
/// `construir` ya se hizo; GS, TSC_AUX y el TSS de esta CPU ya están cargados
/// (las entradas los usan desde la primera interrupción).
pub(super) unsafe fn cargar() {
    let descriptor = DescriptorTabla { limite: (256 * 16 - 1) as u16, base: IDT.0.get() as u64 };
    // SEGURIDAD: la IDT está completa y vive para siempre.
    unsafe { asm!("lidt [{}]", in(reg) ptr::from_ref(&descriptor), options(readonly, nostack, preserves_flags)) };
}

// --- Despacho ------------------------------------------------------------------------

/// Destino de la entrada común: todos los vectores salvo los paranoicos, y la
/// depuración que viene de usuario (E-281).
pub(super) extern "C" fn despachar_interrupcion(marco: &mut MarcoInterrupcion) {
    if marco.es_usuario() {
        // Antes de que el manejador habilite interrupciones (la puerta las apagó).
        crate::tareas::entrada_desde_usuario();
    }
    match marco.vector {
        EXCEPCION_FALLO_PAGINA => crate::memoria::fallo::fallo_de_pagina(marco),
        0..=31 => crate::fallos::excepcion(marco),
        vector => {
            let datos = percpu::actual();
            datos.anidamiento.fetch_add(1, Ordering::Relaxed);
            let desde = crate::medicion::muestreo::ahora();
            atender_interrupcion(marco, vector as u8, datos);
            crate::medicion::muestreo::contar(comun::medicion::cuenta::VECTORES + vector as usize, desde);
            datos.anidamiento.fetch_sub(1, Ordering::Relaxed);
            if vector == u64::from(VECTOR_REVISAR) && marco.es_usuario() {
                // Lo que un machine check dejó para este hilo: necesita dormir.
                crate::fallos::memoria_danada(marco);
            }
        }
    }
    if marco.es_usuario() {
        entradas::preparar_vuelta_usuario(marco);
    }
}

/// Destino de la entrada paranoica: depuración del núcleo, NMI, doble fallo y
/// machine check. Corre en una pila IST, así que nunca cambia de hilo; si el marco es
/// de usuario y hace falta pasar por `tareas::al_volver_a_usuario` (un aviso
/// por la excepción), se envía a sí misma la IPI `VECTOR_REVISAR`, que entra
/// por el camino común en cuanto la IRETQ habilita las interrupciones.
pub(super) extern "C" fn despachar_paranoica(marco: &mut MarcoInterrupcion) {
    match marco.vector {
        EXCEPCION_NMI => crate::fallos::nmi(marco),
        EXCEPCION_MACHINE_CHECK => crate::fallos::machine_check(marco),
        _ => crate::fallos::excepcion(marco),
    }
    if marco.es_usuario() && marco.vector != EXCEPCION_NMI && apic::esta_listo() {
        apic::enviar_auto_ipi(VECTOR_REVISAR);
    }
}

fn atender_interrupcion(marco: &mut MarcoInterrupcion, vector: u8, datos: &percpu::DatosCpu) {
    if vector == VECTOR_ESPURIO {
        // El APIC no lo marcó en servicio: no lleva EOI.
        return;
    }
    datos.interrupciones_atendidas.fetch_add(1, Ordering::Relaxed);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::INTERRUPCIONES, crate::medicion::traza::tipo::INTERRUPCION, u64::from(vector), 0);
    if matches!(vector, VECTOR_REPROGRAMAR | VECTOR_LLAMADA_REMOTA | VECTOR_PARADA | VECTOR_REVISAR) {
        crate::medicion::traza::registrar(crate::medicion::traza::categoria::IPIS, crate::medicion::traza::tipo::IPI_RECIBIDA, u64::from(vector), 0);
    }
    match vector {
        VECTOR_TEMPORIZADOR => {
            crate::reloj::temporizadores::interrupcion();
            crate::medicion::muestreo::al_interrumpir(marco);
        }
        VECTOR_REPROGRAMAR => datos.reprogramar_pendiente().store(true, Ordering::Release),
        VECTOR_LLAMADA_REMOTA => ipi::atender_llamadas(),
        VECTOR_PARADA => {
            crate::fallos::registrar_parada(marco);
            ipi::detener_esta_cpu()
        }
        VECTOR_REVISAR => {}
        VECTOR_ERRORES_PCIE => crate::aparatos::errores_pcie::interrupcion(),
        VECTOR_ERRORES_MCA => crate::errores::interrupcion(),
        VECTOR_ERROR_APIC => {
            let estado = apic::leer_y_limpiar_error();
            crate::error!(
                "APIC: error local {:#010x} en la CPU {} ({})",
                estado,
                datos.indice(),
                apic::describir_error(estado)
            );
        }
        _ => {
            if !despachar_registrado(marco, vector) {
                crate::aviso!(
                    "cpu: interrupción del vector {:#04x} sin manejador en la CPU {} (rip {:#x})",
                    vector,
                    datos.indice(),
                    marco.rip
                );
                // Solo se hace EOI si el APIC la tiene en servicio: un EOI de
                // más terminaría otra interrupción que sí está en servicio.
                if apic::en_servicio(vector) {
                    apic::eoi();
                }
                return;
            }
        }
    }
    apic::eoi();
}

// --- Registro de manejadores ---------------------------------------------------------

/// Manejador registrado en un vector.
struct Ranura {
    registro: Candado<Option<(ManejadorInterrupcion, usize)>>,
    /// Ejecuciones en curso del manejador (para que `quitar` espere).
    en_curso: AtomicU32,
}

impl Ranura {
    const VACIA: Ranura = Ranura { registro: Candado::new(None), en_curso: AtomicU32::new(0) };
}

static RANURAS: [Ranura; 256] = [const { Ranura::VACIA }; 256];

/// Vectores de aparatos reservados (bit por vector).
static RESERVADOS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn bit_reservado(vector: u8) -> (usize, u64) {
    (usize::from(vector) / 64, 1u64 << (vector % 64))
}

fn esta_reservado(vector: u8) -> bool {
    let (palabra, bit) = bit_reservado(vector);
    RESERVADOS[palabra].load(Ordering::Acquire) & bit != 0
}

/// Llama al manejador registrado. Devuelve `false` si no había ninguno.
fn despachar_registrado(marco: &mut MarcoInterrupcion, vector: u8) -> bool {
    let ranura = &RANURAS[usize::from(vector)];
    let registro = {
        let guarda = ranura.registro.lock();
        let registro = *guarda;
        if registro.is_some() {
            ranura.en_curso.fetch_add(1, Ordering::Acquire);
        }
        registro
    };
    match registro {
        Some((manejador, dato)) => {
            manejador(marco, dato);
            ranura.en_curso.fetch_sub(1, Ordering::Release);
            true
        }
        None => false,
    }
}

/// Reserva un vector libre de aparatos (0x30..=0xDF).
pub fn reservar_vector() -> Result<u8, Error> {
    for vector in VECTOR_APARATOS_INICIO..=VECTOR_APARATOS_FIN {
        let (palabra, bit) = bit_reservado(vector);
        if RESERVADOS[palabra].fetch_or(bit, Ordering::AcqRel) & bit == 0 {
            return Ok(vector);
        }
    }
    Err(Error::SinRecursos)
}

/// Libera un vector de aparatos: quita su manejador (esperando a que termine
/// si está corriendo en otra CPU) y lo deja libre para otra reserva.
/// No se llama desde el propio manejador del vector.
pub fn liberar_vector(vector: u8) {
    if !(VECTOR_APARATOS_INICIO..=VECTOR_APARATOS_FIN).contains(&vector) {
        crate::aviso!("cpu: liberar_vector({:#04x}) fuera del rango de aparatos; se ignora", vector);
        return;
    }
    let _ = quitar(vector);
    let (palabra, bit) = bit_reservado(vector);
    RESERVADOS[palabra].fetch_and(!bit, Ordering::AcqRel);
}

/// Registra el manejador de un vector: uno de aparatos ya reservado con
/// `reservar_vector`, o `VECTOR_TLB`.
pub fn registrar(vector: u8, manejador: ManejadorInterrupcion, dato: usize) -> Result<(), Error> {
    let es_aparato = (VECTOR_APARATOS_INICIO..=VECTOR_APARATOS_FIN).contains(&vector);
    if !es_aparato && vector != VECTOR_TLB {
        return Err(Error::ArgumentoInvalido);
    }
    if es_aparato && !esta_reservado(vector) {
        return Err(Error::EstadoIncorrecto);
    }
    let mut registro = RANURAS[usize::from(vector)].registro.lock();
    if registro.is_some() {
        return Err(Error::YaExiste);
    }
    *registro = Some((manejador, dato));
    Ok(())
}

/// Quita el manejador de un vector y espera a que terminen sus ejecuciones en
/// curso en otras CPU. Después de volver, el manejador ya no corre y su dato
/// se puede liberar. No se llama desde el propio manejador.
pub fn quitar(vector: u8) -> Result<(), Error> {
    let ranura = &RANURAS[usize::from(vector)];
    if ranura.registro.lock().take().is_none() {
        return Err(Error::NoEncontrado);
    }
    while ranura.en_curso.load(Ordering::Acquire) != 0 {
        registros::pausa();
    }
    Ok(())
}

/// Interrupciones atendidas por la CPU `cpu` (vectores 0x20 en adelante, sin
/// los espurios).
pub fn interrupciones_atendidas(cpu: usize) -> u64 {
    percpu::interrupciones_atendidas(cpu)
}
