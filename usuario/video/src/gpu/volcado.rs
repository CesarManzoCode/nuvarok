//! Estado de un motor en texto, para que un anillo colgado diga por qué.

use super::anillo::AnilloMotor;
use super::computo::{self, Lugar};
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
                ("CPF_OCUPADO", CP_CPF_OCUPADO),
                ("CPF_ATASCO", CP_CPF_ATASCO),
                ("CPC_ESTADO", CP_CPC_ESTADO),
                ("CPC_OCUPADO", CP_CPC_OCUPADO),
                ("CPC_ATASCO", CP_CPC_ATASCO),
                ("CPG_TRADUCCION", CPG_TRADUCCION_ESTADO),
                ("CPG_ERROR", CPG_TRADUCCION_ERROR),
                ("CPC_TRADUCCION", CPC_TRADUCCION_ESTADO),
                ("CPC_ERROR", CPC_TRADUCCION_ERROR),
                ("CPF_TRADUCCION", CPF_TRADUCCION_ESTADO),
                ("PFP_INSTRUCCION", PFP_INSTRUCCION),
                ("ME_INSTRUCCION", ME_INSTRUCCION),
                ("MEC_INSTRUCCION", MEC_INSTRUCCION),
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
            s += &format!(" {}", computo::estado_tuberias(regs));
            // La cola que esté puesta; si ninguna, la primera.
            let puesta = |l: &Lugar| {
                l.elegir(regs);
                COLA_ACTIVA.leer(regs) & 1 != 0
            };
            let todas = (0..computo::TUBERIAS).flat_map(|tuberia| (0..computo::COLAS).map(move |cola| Lugar { tuberia, cola }));
            let lugar = { todas }.find(puesta).unwrap_or_default();
            lugar.elegir(regs);
            s += &format!(" TUBERIA={} COLA={}", lugar.tuberia, lugar.cola);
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
                    ("COLA_ESTADO", COLA_ESTADO),
                    ("COLA_ESTADO1", COLA_ESTADO1),
                    ("TUBERIA_ESTADO", TUBERIA_ESTADO),
                    ("EOP_CONTROL", COLA_EOP_CONTROL),
                    ("EOP_LECTURA", COLA_EOP_LECTURA),
                    ("EOP_ESCRITURA", COLA_EOP_ESCRITURA),
                    ("EOP_SUCESOS", COLA_EOP_SUCESOS),
                    ("EOP_ESCRITURA_MEMORIA", COLA_EOP_ESCRITURA_MEMORIA),
                    ("CABECERA1", MEC_CABECERAS),
                    ("CABECERA2", MEC_CABECERAS),
                    ("CABECERA3", MEC_CABECERAS),
                    ("CABECERA4", MEC_CABECERAS),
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
