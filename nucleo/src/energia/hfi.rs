//! Interfaz de realimentación del hardware de Intel (HFI, la parte de Thread
//! Director que habla de los núcleos): el procesador escribe en memoria cuánto
//! rinde ahora cada CPU, y el planificador lo usa como su capacidad.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 4.
//!
//! La tabla es una por paquete: marca de tiempo (8 bytes), cabecera y una fila
//! por CPU, cada una de tantos bytes como capacidades hay, redondeado a 8. El
//! procesador no la vuelve a escribir hasta que se borra el bit 26 del estado
//! térmico del paquete. Sus páginas no se liberan nunca: hay procesadores que
//! siguen usando la primera dirección que se les dio.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::cpu::caracteristicas;
use crate::cpu::msr;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::cpuid;
use crate::memoria::fisica::{self, Zona};
use crate::memoria::{DirFisica, fisica_a_virtual};
use crate::sinc::Una;
use crate::tareas::topologia;

const HFI_TABLA: u32 = 0x17D0;
const HFI_CONFIGURACION: u32 = 0x17D1;
const TERMICO_INTERRUPCION_PAQUETE: u32 = 0x1B2;
const AVISAR_TABLA: u64 = 1 << 25;
/// En el estado térmico del paquete: hay tabla nueva.
const TABLA_NUEVA: u64 = 1 << 26;

struct Tabla {
    paquete: u32,
    fisica: DirFisica,
    /// Marca de tiempo de la última copia leída.
    vista: AtomicU64,
    leyendo: AtomicBool,
}

struct Formato {
    /// Bytes de la cabecera y de cada fila.
    fila: usize,
    bytes: usize,
}

static FORMATO: Una<Formato> = Una::new();
static TABLAS: Una<Vec<Tabla>> = Una::new();
/// Fila de cada CPU, más 1 (0: sin registrar).
static FILAS: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);

/// Reserva las tablas si el procesador es híbrido y tiene HFI. Desde un hilo,
/// con todas las CPU en línea.
pub(super) fn iniciar() {
    let c = caracteristicas::caracteristicas();
    if c.hoja_maxima < 7 {
        return;
    }
    let hoja = cpuid(6, 0);
    let hibrido = cpuid(7, 0).edx & (1 << 15) != 0;
    // EAX bit 19: HFI; EDX bit 0: la tabla trae rendimiento.
    if !hibrido || hoja.eax & (1 << 19) == 0 || hoja.edx & 1 == 0 {
        return;
    }
    let fila = ((hoja.edx & 0xFF).count_ones() as usize).div_ceil(8) * 8;
    let paginas = ((hoja.edx >> 8) & 0xF) as usize + 1;
    let mut tablas: Vec<Tabla> = Vec::new();
    for cpu in 0..percpu::cantidad() {
        let Some(lugar) = topologia::de(cpu) else { continue };
        if tablas.iter().any(|t| t.paquete == lugar.paquete) {
            continue;
        }
        let dir = match fisica::reservar_contiguas(paginas, Zona::Normal, 4096) {
            Ok(dir) => dir,
            Err(e) => {
                crate::aviso!("energía: sin memoria para la tabla de HFI ({e:?}); la capacidad de cada núcleo queda fija");
                return;
            }
        };
        // SEGURIDAD: son páginas recién reservadas, dentro del mapa directo.
        unsafe { core::ptr::write_bytes(fisica_a_virtual(dir), 0, paginas * 4096) };
        tablas.push(Tabla {
            paquete: lugar.paquete,
            fisica: dir,
            vista: AtomicU64::new(0),
            leyendo: AtomicBool::new(false),
        });
    }
    let _ = FORMATO.iniciar(Formato { fila, bytes: paginas * 4096 });
    let _ = TABLAS.iniciar(tablas);
}

fn tabla_de(cpu: usize) -> Option<&'static Tabla> {
    let paquete = topologia::de(cpu)?.paquete;
    TABLAS.intentar_obtener()?.iter().find(|t| t.paquete == paquete)
}

/// Apunta la fila de esta CPU y enciende la tabla de su paquete, al arrancar y
/// tras S3. Con el vector térmico ya puesto.
pub(super) fn iniciar_en_esta_cpu() {
    let cpu = percpu::indice();
    let Some(tabla) = tabla_de(cpu) else { return };
    FILAS.0[cpu].store(u64::from(cpuid(6, 0).edx >> 16) + 1, Ordering::Release);
    // SEGURIDAD: CPUID anuncia HFI; la tabla son páginas propias que no se
    // liberan, alineadas y del tamaño pedido. Los registros son del paquete y
    // repetir la misma escritura desde otra CPU no cambia nada.
    let bien = unsafe {
        msr::escribir_aqui(HFI_TABLA, tabla.fisica.0 | 1)
            && msr::leer_aqui(HFI_CONFIGURACION).is_some_and(|v| v & 1 != 0 || msr::escribir_aqui(HFI_CONFIGURACION, v | 1))
            && msr::leer_aqui(TERMICO_INTERRUPCION_PAQUETE)
                .is_some_and(|v| msr::escribir_aqui(TERMICO_INTERRUPCION_PAQUETE, v | AVISAR_TABLA))
    };
    if !bien {
        crate::aviso!("energía: la CPU {cpu} no pudo encender HFI; su capacidad queda fija");
    }
}

/// Hubo un aviso térmico con `estado` del paquete: si hay tabla nueva, publica
/// las capacidades. Desde la interrupción.
pub(super) fn atender(estado: u64) {
    if estado & TABLA_NUEVA == 0 {
        return;
    }
    let (Some(formato), Some(tabla)) = (FORMATO.intentar_obtener(), tabla_de(percpu::indice())) else { return };
    // El aviso llega a todas las CPU del paquete: con una que lo atienda basta.
    if tabla.leyendo.swap(true, Ordering::Acquire) {
        return;
    }
    // Otra CPU pudo atenderla entre la lectura de `estado` y este momento.
    let sigue = msr::leer_aqui(super::termico::ESTADO_PAQUETE).is_some_and(|v| v & TABLA_NUEVA != 0);
    if sigue {
        let base = fisica_a_virtual(tabla.fisica) as *const u8;
        // SEGURIDAD: la tabla está en el mapa directo y empieza con la marca.
        let marca = unsafe { core::ptr::read_volatile(base as *const u64) };
        if tabla.vista.swap(marca, Ordering::Relaxed) != marca {
            publicar(tabla.paquete, formato, base);
        }
        super::termico::limpiar_estado_paquete(TABLA_NUEVA);
    }
    tabla.leyendo.store(false, Ordering::Release);
}

fn publicar(paquete: u32, formato: &Formato, base: *const u8) {
    /// Lo más que cabe en el campo de rendimiento.
    const RENDIMIENTO_MAXIMO: u32 = 255;
    for cpu in 0..percpu::cantidad() {
        let fila = FILAS.0[cpu].load(Ordering::Acquire);
        if fila == 0 || topologia::de(cpu).is_none_or(|l| l.paquete != paquete) {
            continue;
        }
        let lugar = 8 + formato.fila + (fila as usize - 1) * formato.fila;
        if lugar >= formato.bytes {
            continue;
        }
        // SEGURIDAD: `lugar` está dentro de la tabla; el rendimiento es el
        // primer byte de la fila.
        let rendimiento = u32::from(unsafe { core::ptr::read_volatile(base.add(lugar)) });
        topologia::fijar_capacidad(cpu, rendimiento * 1024 / RENDIMIENTO_MAXIMO);
    }
}
