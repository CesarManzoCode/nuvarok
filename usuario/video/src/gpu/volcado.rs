//! Estado de un motor en texto, para que un anillo colgado diga por qué.

use super::anillo::AnilloMotor;
use super::concentrador::{GENERAL, GRAFICO};
use super::registros::*;
use crate::interfaz::{Anillo, Motor, Registros};
use alloc::format;
use alloc::string::String;

fn lista(regs: &dyn Registros, s: &mut String, nombres: &[(&str, Reg)]) {
    for (nombre, reg) in nombres {
        *s += &format!(" {nombre}={:#x}", reg.leer(regs));
    }
}

/// Selecciona la cola de cómputo del manejador (ME1, tubería 0, cola 0).
const COLA_COMPUTO: u32 = 1 << 2;

pub fn motor(regs: &dyn Registros, anillo: &AnilloMotor) -> String {
    let (escrito, leido) = anillo.punteros();
    let mut s = format!("Estado: {}; escrito {escrito:#x}, leído {leido:#x};", anillo.informe());
    if anillo.motor() == Motor::Copias {
        lista(
            regs,
            &mut s,
            &[
                ("SDMA_ESTADO", SDMA_ESTADO),
                ("ESTADO1", SDMA_ESTADO1),
                ("ESTADO2", SDMA_ESTADO2),
                ("PROCESADOR", SDMA_PROCESADOR),
                ("ANILLO_CONTROL", SDMA_ANILLO_CONTROL),
                ("LECTURA", SDMA_ANILLO_LECTURA),
                ("ESCRITURA", SDMA_ANILLO_ESCRITURA),
                ("CONTEXTO", SDMA_CONTEXTO),
                ("CAMPANA", SDMA_CAMPANA),
                ("IB_BASE", SDMA_IB_BASE_BAJA),
                ("IB_BASE_ALTA", SDMA_IB_BASE_ALTA),
                ("IB_LECTURA", SDMA_IB_LECTURA),
                ("IB_LARGO", SDMA_IB_LARGO),
            ],
        );
    } else {
        lista(
            regs,
            &mut s,
            &[
                ("GRBM_ESTADO", GRBM_ESTADO),
                ("GRBM_ESTADO2", GRBM_ESTADO2),
                ("GRBM_ESTADO_SE0", GRBM_ESTADO_SE0),
                ("CP_ESTADO", CP_ESTADO),
                ("CP_OCUPADO", CP_OCUPADO),
                ("CP_ATASCO1", CP_ATASCO1),
                ("CP_ATASCO2", CP_ATASCO2),
                ("CP_ATASCO3", CP_ATASCO3),
                ("CPF_ESTADO", CP_CPF_ESTADO),
                ("CPF_ATASCO", CP_CPF_ATASCO),
                ("CPC_ESTADO", CP_CPC_ESTADO),
                ("CPC_OCUPADO", CP_CPC_OCUPADO),
                ("CPC_ATASCO", CP_CPC_ATASCO),
                ("RLC_ESTADO", RLC_ESTADO),
                ("RLC_GPM", RLC_ESTADO_GPM),
            ],
        );
        if anillo.motor() == Motor::Graficos {
            lista(
                regs,
                &mut s,
                &[
                    ("CP_CONTROL", CP_CONTROL),
                    ("LECTURA", CP_ANILLO_LECTURA),
                    ("ESCRITURA", CP_ANILLO_ESCRITURA),
                    ("CAMPANA", CP_ANILLO_CAMPANA),
                    ("IB_BASE", CP_IB_BASE_BAJA),
                    ("IB_BASE_ALTA", CP_IB_BASE_ALTA),
                    ("IB_LARGO", CP_IB_LARGO),
                ],
            );
        } else {
            GRBM_COLA.escribir(regs, COLA_COMPUTO);
            lista(
                regs,
                &mut s,
                &[
                    ("MEC_CONTROL", MEC_CONTROL),
                    ("COLA_ACTIVA", COLA_ACTIVA),
                    ("LECTURA", COLA_LECTURA),
                    ("ESCRITURA", COLA_ESCRITURA),
                    ("CAMPANA", COLA_CAMPANA),
                    ("COLA_ERROR", COLA_ERROR),
                ],
            );
            GRBM_COLA.escribir(regs, 0);
        }
    }
    let palabra = if anillo.motor() == Motor::Copias { leido / 4 } else { leido };
    s += &format!("; anillo desde 8 palabras antes de lo leído: {:x?}", anillo.alrededor(palabra));
    let general = GENERAL.informe(regs);
    let grafico = GRAFICO.informe(regs);
    s + &format!("; {general}; {grafico}")
}
