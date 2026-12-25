//! Fallos de una unidad: DMA que las tablas no permiten e interrupciones que
//! el remapeo rechaza (especificación, 7 y 11.4.7).
//!
//! La unidad guarda cada fallo en uno de sus registros de 16 bytes y avisa con
//! un mensaje propio, que no pasa por el remapeo. Mientras quede uno sin
//! limpiar no avisa otra vez: por eso se leen todos y, si siguen llegando, se
//! vuelve a mirar con el temporizador.

use core::sync::atomic::Ordering;

use super::super::super::msi::Mensaje;
use super::super::super::pci::Direccion;
use super::super::anotar_fallo;
use super::registros::{self as r, fallos};
use super::unidad::Unidad;
use crate::cpu::{MarcoInterrupcion, idt};

/// Cada cuánto se mira una unidad sin interrupción, o que no se vació.
const PERIODO_NS: i64 = 250_000_000;
/// Vueltas a los registros en una atención.
const VUELTAS: usize = 4;

/// Atiende los fallos pendientes. No toma el candado de la cola: se llama
/// también al recuperarla.
pub(super) fn procesar(u: &Unidad) {
    let quedan = {
        let _fallos = u.fallos.lock();
        (0..VUELTAS).all(|_| vuelta(u))
    };
    if quedan || u.vector_fallos.load(Ordering::Relaxed) == 0 {
        let plazo = crate::reloj::monotonico().saturating_add(PERIODO_NS);
        u.sondeo.armar(plazo, 50_000_000, sondear, u.indice);
    }
}

fn sondear(indice: usize) {
    if let Some(u) = super::unidad(indice) {
        procesar(u);
    }
}

fn atender(_marco: &mut MarcoInterrupcion, indice: usize) {
    sondear(indice);
}

/// Lee una vez los registros con fallo. `true` si había alguno.
fn vuelta(u: &Unidad) -> bool {
    let estado = u.leer32(r::FALLOS_ESTADO);
    if estado == u32::MAX || estado & (fallos::PENDIENTE | fallos::DESBORDE) == 0 {
        return false;
    }
    let base = ((u.cap >> 24) & 0x3FF) * 16;
    let cantidad = ((u.cap >> 40) & 0xFF) + 1;
    let primero = u64::from((estado >> 8) & 0xFF);
    for i in 0..cantidad {
        let registro = base + 16 * ((primero + i) % cantidad);
        let alto = u.leer64(registro + 8);
        if alto >> 63 == 0 {
            break;
        }
        let bajo = u.leer64(registro);
        // Se limpia escribiendo un uno en el bit F.
        u.escribir32(registro + 12, 1 << 31);
        informar(u, bajo, alto);
    }
    if estado & fallos::DESBORDE != 0 {
        u.escribir32(r::FALLOS_ESTADO, fallos::DESBORDE);
        crate::error!("iommu: la unidad {} tuvo más fallos de los que puede guardar; se perdieron algunos", u.indice + 1);
    }
    true
}

fn informar(u: &Unidad, bajo: u64, alto: u64) {
    let d = Direccion::desde_id(u.segmento, alto as u16);
    let Some(omision) = anotar_fallo(d) else {
        return;
    };
    let causa = (alto >> 32) as u8;
    if (0x20..=0x2F).contains(&causa) {
        crate::error!(
            "iommu: {} envió una interrupción que el remapeo no permite: {} (causa {:#04x}, entrada {}, unidad {}){}",
            d,
            texto(causa),
            causa,
            bajo >> 48,
            u.indice + 1,
            omision
        );
        return;
    }
    // Tipo de pedido: T1 en el bit 126 y T2 en el 92.
    let pedido = match (alto >> 62 & 1, alto >> 28 & 1) {
        (0, 0) => "escritura",
        (0, _) => "pedido de página",
        (_, 0) => "lectura",
        _ => "operación atómica",
    };
    crate::error!(
        "iommu: fallo de DMA de {}: {} en la dirección de bus {:#x}: {} (causa {:#04x}, unidad {}, registro {:016x}{:016x}){}",
        d,
        pedido,
        bajo & !0xFFF,
        texto(causa),
        causa,
        u.indice + 1,
        alto,
        bajo,
        omision
    );
}

/// Causa de un fallo (especificación, tabla de causas del capítulo 7).
fn texto(causa: u8) -> &'static str {
    match causa {
        0x01 | 0x39 => "su bus no tiene tabla de contexto",
        0x02 | 0x41 => "está bloqueado (contexto no presente)",
        0x03 | 0x43 => "su contexto está mal programado",
        0x04 | 0x84 => "dirección mayor de lo que la unidad o sus tablas cubren",
        0x05 | 0x85 => "página no mapeada o sin permiso de escritura",
        0x06 | 0x86 => "página no mapeada o sin permiso de lectura",
        0x07 | 0x78 => "error al leer su tabla de páginas",
        0x08 | 0x38 => "error al leer la tabla raíz",
        0x09 | 0x40 => "error al leer la tabla de contexto",
        0x0A | 0x3A => "bits reservados en la tabla raíz",
        0x0B | 0x42 => "bits reservados en su contexto",
        0x0C | 0x7A => "bits reservados en su tabla de páginas",
        0x0D => "pidió una traducción (ATS) y no lo tiene permitido",
        0x0E | 0x87 => "la traducción cae en el rango de las interrupciones",
        0x20 => "bits reservados en el mensaje",
        0x21 => "entrada fuera de la tabla",
        0x22 => "entrada cerrada",
        0x23 => "error al leer la tabla de remapeo",
        0x24 => "bits reservados en la entrada",
        0x25 => "mensaje de formato compatible, cerrado",
        0x26 => "la entrada es de otro aparato",
        0x27 | 0x28 => "descriptor de interrupción directa inválido",
        0x29 => "escritura inválida al rango de las interrupciones",
        0x2A => "la unidad exige destinos de 32 bits",
        0x2B => "la unidad exige el remapeo encendido",
        0x30 => "dirección de la tabla raíz inválida",
        0x31 => "pedido con PASID en modo heredado",
        0x32 => "pedido de página en modo heredado",
        0x33 => "la unidad bloquea todo el DMA",
        0x34 => "pidió ejecutar",
        0x44 => "pidió una traducción (ATS) y su contexto no lo permite",
        0x45 => "pedido con PASID y su contexto no lo permite",
        0x46 | 0x89 => "PASID fuera de rango",
        0x47 => "pedido de página y su contexto no lo permite",
        0x48 => "usó el PASID reservado para lo que no lleva",
        0x49 => "pedido traducido con PASID, no permitido",
        0x50..=0x52 => "directorio de PASID ilegible, no presente o con bits reservados",
        0x58..=0x5B => "entrada de PASID ilegible, no presente o mal programada",
        0x5C => "la unidad no admite pedidos de ejecución",
        0x5D => "pedido de supervisor no permitido",
        0x60 | 0xA0..=0xA5 => "tabla de permisos del anfitrión",
        0x70..=0x77 => "tabla de primer nivel no mapeada o ilegible",
        0x79 => "página no mapeada",
        0x7B => "error en la raíz de su tabla de páginas",
        0x7C | 0x7D | 0x90 | 0x91 => "no se pudieron actualizar los bits de uso de la tabla",
        0x80 => "dirección no canónica",
        0x81 => "página de supervisor",
        0x83 => "dirección física mayor de la que alcanza la máquina",
        _ => "causa desconocida",
    }
}

/// Enciende el aviso de fallos con un vector propio o, si no hay, el sondeo.
/// Al volver de suspender reutiliza el vector.
pub(super) fn encender(u: &Unidad) {
    if u.vector_fallos.load(Ordering::Relaxed) == 0 {
        match idt::reservar_vector() {
            Ok(vector) => match idt::registrar(vector, atender, u.indice) {
                Ok(()) => u.vector_fallos.store(vector, Ordering::Relaxed),
                Err(e) => {
                    crate::error!("iommu: no se pudo registrar el vector {:#04x} de fallos ({:?})", vector, e);
                    idt::liberar_vector(vector);
                }
            },
            Err(e) => crate::error!("iommu: sin vector para los fallos de la unidad {} ({:?})", u.indice + 1, e),
        }
    }
    let vector = u.vector_fallos.load(Ordering::Relaxed);
    if vector == 0 {
        u.escribir32(r::FALLOS_CONTROL, r::FALLOS_ENMASCARADOS);
        crate::aviso!("iommu: los fallos de la unidad {} se revisan cada {} ms", u.indice + 1, PERIODO_NS / 1_000_000);
    } else {
        let destino = crate::cpu::percpu::de(0).map_or_else(crate::cpu::apic::id_local, |c| c.id_apic());
        // Con más de 8 bits, los altos del destino van en la mitad alta.
        let m = Mensaje::directo(destino & 0xFF, vector);
        u.escribir32(r::FALLOS_DATO, u32::from(vector));
        u.escribir32(r::FALLOS_DIRECCION, m.direccion as u32);
        u.escribir32(r::FALLOS_DIRECCION_ALTA, destino & !0xFF);
        u.escribir32(r::FALLOS_CONTROL, 0);
        // La escritura de arriba tiene que haber llegado.
        let _ = u.leer32(r::FALLOS_CONTROL);
    }
    // Lo que quedó registrado de antes.
    procesar(u);
}
