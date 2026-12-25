//! Registro de eventos de la IOMMU: fallos de DMA y de interrupciones,
//! errores de tablas y de comandos.
//!
//! Cada evento va al registro del núcleo con el aparato (dirección PCI), el
//! dominio y la dirección; `anotar_fallo` pone el límite por aparato.

use core::ptr::read_volatile;

use super::super::anotar_fallo;
use super::unidad::{Unidad, estado, registro};
use crate::aparatos::pci::Direccion;

/// Entradas del anillo de eventos.
const ENTRADAS: u64 = 256;
/// Cada cuánto se revisa el registro si la unidad no tiene interrupción.
pub(super) const PERIODO_SONDEO_NS: i64 = 250_000_000;

mod codigo {
    pub const ENTRADA_INVALIDA: u32 = 0x1;
    pub const FALLO_PAGINA: u32 = 0x2;
    pub const ERROR_TABLA_APARATOS: u32 = 0x3;
    pub const ERROR_TABLA_PAGINAS: u32 = 0x4;
    pub const COMANDO_INVALIDO: u32 = 0x5;
    pub const ERROR_COMANDO: u32 = 0x6;
    pub const VENCIO_IOTLB: u32 = 0x7;
    pub const PEDIDO_INVALIDO: u32 = 0x8;
}

/// Lee y registra todos los eventos pendientes de la unidad. Se llama desde
/// su interrupción o desde el sondeo periódico.
pub(super) fn procesar(u: &Unidad) {
    let estado_unidad = u.leer(registro::ESTADO);
    if estado_unidad & estado::INTERRUPCION_EVENTOS != 0 {
        u.escribir(registro::ESTADO, estado::INTERRUPCION_EVENTOS);
    }
    {
        let ev = u.eventos.lock();
        let mut cabeza = (u.leer(registro::EVENTOS_CABEZA) >> 4) % ENTRADAS;
        let cola = (u.leer(registro::EVENTOS_COLA) >> 4) % ENTRADAS;
        while cabeza != cola {
            let base = ev.anillo + cabeza * 16;
            let mut w = [0u32; 4];
            for (i, palabra) in w.iter_mut().enumerate() {
                // SEGURIDAD: la entrada está dentro de la página del anillo de
                // eventos (índice menor que 256), en el mapa directo; la unidad
                // ya la escribió (está antes de la cola).
                *palabra = unsafe { read_volatile((base + 4 * i as u64) as *const u32) };
            }
            informar(u, w);
            cabeza = (cabeza + 1) % ENTRADAS;
        }
        u.escribir(registro::EVENTOS_CABEZA, cabeza << 4);
    }
    if estado_unidad & estado::DESBORDE_EVENTOS != 0 {
        crate::error!(
            "iommu: el registro de eventos de la unidad {:04x}:{:#06x} se desbordó; se perdieron eventos y se reinicia",
            u.segmento,
            u.id_aparato
        );
        u.reiniciar_eventos();
    }
}

fn informar(u: &Unidad, w: [u32; 4]) {
    let tipo = w[1] >> 28;
    let id = w[0] as u16;
    let d = Direccion::desde_id(u.segmento, id);
    let direccion = u64::from(w[2]) | (u64::from(w[3]) << 32);
    let Some(omision) = anotar_fallo(d) else {
        return;
    };
    match tipo {
        codigo::FALLO_PAGINA => {
            let dominio = w[1] & 0xFFFF;
            let banderas = (w[1] >> 16) & 0xFFF;
            let es_interrupcion = banderas & (1 << 3) != 0;
            let presente = banderas & (1 << 4) != 0;
            let escritura = banderas & (1 << 5) != 0;
            let permiso = banderas & (1 << 6) != 0;
            if es_interrupcion {
                crate::error!(
                    "iommu: {} envió una interrupción que su tabla de remapeo no permite (dirección del mensaje {:#x}, dominio {}){}",
                    d,
                    direccion,
                    dominio,
                    omision
                );
            } else {
                crate::error!(
                    "iommu: fallo de DMA de {}: {} en la dirección de bus {:#x}, dominio {}, página {}{}{}",
                    d,
                    if escritura { "escritura" } else { "lectura" },
                    direccion,
                    dominio,
                    if presente { "presente" } else { "no mapeada" },
                    if permiso { ", sin permiso" } else { "" },
                    omision
                );
            }
        }
        codigo::ENTRADA_INVALIDA => crate::error!(
            "iommu: la entrada de {} en la tabla de aparatos es inválida (dirección {:#x}){}",
            d,
            direccion,
            omision
        ),
        codigo::ERROR_TABLA_APARATOS => crate::error!(
            "iommu: error de hardware al leer la entrada de {} en la tabla de aparatos ({:#x}){}",
            d,
            direccion,
            omision
        ),
        codigo::ERROR_TABLA_PAGINAS => crate::error!(
            "iommu: error de hardware al leer una tabla de páginas de {} ({:#x}){}",
            d,
            direccion,
            omision
        ),
        codigo::COMANDO_INVALIDO => crate::error!(
            "iommu: la unidad {:04x}:{:#06x} rechazó el comando en {:#x} por inválido",
            u.segmento,
            u.id_aparato,
            direccion
        ),
        codigo::ERROR_COMANDO => crate::error!(
            "iommu: error de hardware de la unidad {:04x}:{:#06x} al leer el comando en {:#x}",
            u.segmento,
            u.id_aparato,
            direccion
        ),
        codigo::VENCIO_IOTLB => crate::error!(
            "iommu: venció la invalidación del IOTLB de {} ({:#x}){}",
            d,
            direccion,
            omision
        ),
        codigo::PEDIDO_INVALIDO => crate::error!(
            "iommu: pedido inválido de {} en {:#x} (palabra {:#010x}){}",
            d,
            direccion,
            w[1],
            omision
        ),
        _ => crate::error!(
            "iommu: evento {:#x} de la unidad {:04x}:{:#06x}: {:08x} {:08x} {:08x} {:08x}",
            tipo,
            u.segmento,
            u.id_aparato,
            w[0],
            w[1],
            w[2],
            w[3]
        ),
    }
}
