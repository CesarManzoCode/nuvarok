//! Paquetes del motor de copias (SDMA 4 a 7). El motor va en orden, así que
//! entre tareas no hace falta nada.

use super::Ordenes;
use super::plan::Tarea;
use crate::motor::paquetes::{copiar, rellenar};
use crate::motor::perfil::Gen;

const OP_COPIA: u32 = 1;
const SUBOP_VENTANA: u32 = 4 << 8;
/// Copia por ventanas con elementos de 4 bytes (logaritmo en los bits 29-31).
const ELEMENTO_4_BYTES: u32 = 2 << 29;
const OP_VALLA: u32 = 5;
/// La marca va sin pasar por cachés (tipo de memoria 3), desde RDNA 1.
const SIN_CACHE: u32 = 3 << 16;
const OP_LLENAR: u32 = 11;
/// El relleno escribe palabras de 4 bytes (bits 30-31).
const LLENAR_DE_A_4: u32 = 2 << 30;
/// Máximo de bytes por paquete de copia o relleno, múltiplo de 256.
const BYTES_POR_PAQUETE: u64 = 0x3f_ff00;
/// El IB del motor es múltiplo de 8 palabras; el hueco se llena con NOP.
pub const RELLENO_IB: usize = 8;
pub const NOP: u32 = 0;

fn direccion(o: &mut Ordenes, d: u64) {
    o.poner(&[d as u32, (d >> 32) as u32]);
}

fn llenar_tramo(o: &mut Ordenes, gen_: Option<Gen>, mut destino: u64, mut bytes: u64, valor: u32) {
    while bytes > 0 {
        let n = bytes.min(BYTES_POR_PAQUETE);
        if gen_ == Some(Gen::G12) {
            rellenar(&mut o.palabras, Gen::G12, destino, valor, n as u32);
        } else {
            o.poner(&[OP_LLENAR | LLENAR_DE_A_4]);
            direccion(o, destino);
            o.poner(&[valor, (n - 1) as u32]);
        }
        o.fin_de_grupo();
        destino += n;
        bytes -= n;
    }
}

fn copiar_tramo(o: &mut Ordenes, gen_: Option<Gen>, mut origen: u64, mut destino: u64, mut bytes: u64) {
    while bytes > 0 {
        let n = bytes.min(BYTES_POR_PAQUETE);
        if gen_ == Some(Gen::G12) {
            copiar(&mut o.palabras, Gen::G12, origen, destino, n as u32);
        } else {
            o.poner(&[OP_COPIA, (n - 1) as u32, 0]);
            direccion(o, origen);
            direccion(o, destino);
        }
        o.fin_de_grupo();
        origen += n;
        destino += n;
        bytes -= n;
    }
}

/// Los paquetes de una tarea de solo copiar o llenar.
pub(crate) fn codificar(o: &mut Ordenes, gen_: Option<Gen>, tarea: &Tarea) {
    match *tarea {
        Tarea::Llenar { ref destino, ancho, alto, valor } => {
            let fila = u64::from(ancho) * 4;
            if fila == u64::from(destino.paso) {
                llenar_tramo(o, gen_, destino.gpu, fila * u64::from(alto), valor);
            } else {
                for y in 0..u64::from(alto) {
                    llenar_tramo(o, gen_, destino.gpu + y * u64::from(destino.paso), fila, valor);
                }
            }
        }
        Tarea::Copiar { ref origen, ref destino, ancho, alto } => {
            let fila = u64::from(ancho) * 4;
            if fila == u64::from(origen.paso) && fila == u64::from(destino.paso) {
                copiar_tramo(o, gen_, origen.gpu, destino.gpu, fila * u64::from(alto));
                return;
            }
            // Las direcciones ya apuntan a la esquina, así que la ventana
            // empieza en (0, 0); pasos en píxeles y tamaños, menos uno.
            // RDNA 4 corrió el paso, para medidas mayores.
            let corrimiento = if gen_ == Some(Gen::G12) { 16 } else { 13 };
            o.poner(&[OP_COPIA | SUBOP_VENTANA | ELEMENTO_4_BYTES]);
            for plano in [origen, destino] {
                let paso = plano.paso / 4;
                direccion(o, plano.gpu);
                o.poner(&[0, (paso - 1) << corrimiento, paso * alto - 1]);
            }
            o.poner(&[(ancho - 1) | (alto - 1) << 16, 0]);
            o.fin_de_grupo();
        }
        Tarea::Componer { .. } | Tarea::Nv12 { .. } => {}
    }
}

/// Escribe `valor` en `donde` cuando el motor llega aquí.
pub(crate) fn marca(o: &mut Ordenes, gen_: Option<Gen>, donde: u64, valor: u32) {
    let forma = if gen_.is_some_and(|g| g != Gen::G9) { SIN_CACHE } else { 0 };
    o.poner(&[OP_VALLA | forma]);
    direccion(o, donde);
    o.poner(&[valor]);
    o.fin_de_grupo();
}
