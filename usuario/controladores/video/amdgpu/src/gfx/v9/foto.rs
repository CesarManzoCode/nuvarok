//! Lo que el motor gráfico tenía puesto cuando trabajaba. El reinicio devuelve
//! registros a su valor de fábrica, también los que puso el firmware de la
//! máquina y este manejador no conoce: se guardan aquí y se reponen (E-210).

use super::computo::{Lugar, TUBERIAS};
use crate::gpu::registros::*;
use crate::interfaz::Registros;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Configuración: se repone si cambió.
const CONFIGURACION: &[(&str, Reg)] = &[
    ("RLC_CGTT_MGCG_OVERRIDE", RLC_RELOJ_FINO),
    ("RLC_CGCG_CGLS_CTRL_3D", RLC_RELOJ_GRUESO_3D),
    ("RLC_MEM_SLP_CNTL", RLC_SUENO_MEMORIA),
    ("RLC_PG_CNTL", RLC_APAGADO),
    ("RLC_CLK_CNTL", RLC_RELOJ),
    ("CP_MEM_SLP_CNTL", CP_SUENO_MEMORIA),
    ("CP_PWR_CNTL", CP_ENERGIA),
    ("CP_DEBUG", CP_AJUSTES),
    ("CP_CPF_DEBUG", CPF_AJUSTES),
    ("CP_CPC_MGCG_SYNC_CNTL", CPC_SINCRONIA_RELOJ),
    ("CPG_UTCL1_CNTL", CPG_TRADUCCION_CONTROL),
    ("CPC_UTCL1_CNTL", CPC_TRADUCCION_CONTROL),
    ("CPF_UTCL1_CNTL", CPF_TRADUCCION_CONTROL),
    ("CP_MEC1_PRGRM_CNTR_START", MEC_INICIO),
    ("CP_MEC1_INTR_ROUTINE_START", MEC_INICIO_INTERRUPCION),
    ("CP_MEC1_F32_INT_DIS", MEC_INTERRUPCIONES_NEGADAS),
    ("CP_IQ_WAIT_TIME1", CP_ESPERAS1),
    ("CP_IQ_WAIT_TIME2", CP_ESPERAS2),
    ("CP_ME1_PIPE_PRIORITY_CNTS", MEC_PRIORIDAD_CUENTAS),
    ("CP_ME1_PIPE0_PRIORITY", MEC_PRIORIDAD),
    ("SPI_ARB_PRIORITY", SPI_PRIORIDAD),
    ("SPI_WCL_PIPE_PERCENT_CS0", SPI_REPARTO_COMPUTO),
    ("SPI_WCL_PIPE_PERCENT_CS1", SPI_REPARTO_COMPUTO.mas(1)),
    ("SPI_WCL_PIPE_PERCENT_CS2", SPI_REPARTO_COMPUTO.mas(2)),
    ("SPI_WCL_PIPE_PERCENT_CS3", SPI_REPARTO_COMPUTO.mas(3)),
    ("CGTT_CPF_CLK_CTRL", CPF_RELOJ),
    ("CGTT_CPC_CLK_CTRL", CPC_RELOJ),
    ("SPI_CONFIG_CNTL", SPI_AJUSTES),
    ("SPI_CONFIG_CNTL_1", SPI_AJUSTES1),
    ("SPI_CONFIG_CNTL_2", SPI_AJUSTES2),
    ("SQ_CONFIG", SQ_AJUSTES),
    ("TCP_ADDR_CONFIG", TCP_AJUSTES),
    ("CP_ROQ_THRESHOLDS", CP_UMBRALES_BUSQUEDA),
    ("CP_MEQ_STQ_THRESHOLD", CP_UMBRALES_ORDENES),
    ("CP_ROQ1_THRESHOLDS", CP_UMBRALES_BUSQUEDA1),
    ("CP_ROQ2_THRESHOLDS", CP_UMBRALES_BUSQUEDA2),
    ("CP_STQ_THRESHOLDS", CP_UMBRALES_ESTADO),
    ("CP_QUEUE_THRESHOLDS", CP_UMBRALES_COLAS),
    ("CP_MEQ_THRESHOLDS", CP_UMBRALES_ME),
    ("CP_PQ_WPTR_POLL_CNTL1", MEC_SONDEO_COLAS),
];

/// Configuración con copia por tubería del cómputo: también se repone.
const POR_TUBERIA: &[(&str, Reg)] =
    &[("CP_HPD_ROQ_OFFSETS", TUBERIA_REPARTO_COLA), ("CP_HPD_UTCL1_CNTL", TUBERIA_TRADUCCION)];

/// Estado: solo se compara, para que un fallo diga en qué se distingue de
/// cuando trabajaba. Lo del microcódigo lo pone el PSP.
const ESTADO: &[(&str, Reg)] = &[
    ("CPC_IC_BASE", MEC_CODIGO_BASE),
    ("CPC_IC_BASE_ALTA", MEC_CODIGO_BASE_ALTA),
    ("CPC_IC_BASE_CNTL", MEC_CODIGO_CONTROL),
    ("GRBM_ESTADO", GRBM_ESTADO),
    ("GRBM_ESTADO2", GRBM_ESTADO2),
    ("CPC_ESTADO", CP_CPC_ESTADO),
    ("CPC_OCUPADO", CP_CPC_OCUPADO),
    ("CPC_ATASCO", CP_CPC_ATASCO),
    ("MEC_INSTRUCCION", MEC_INSTRUCCION),
    ("RLC_ESTADO", RLC_ESTADO),
    ("RLC_GPM", RLC_ESTADO_GPM),
    ("TUBERIA_ESTADO", TUBERIA_ESTADO),
    ("COLA_ACTIVA", COLA_ACTIVA),
    ("COLA_ESTADO", COLA_ESTADO),
    ("COLA_ESTADO1", COLA_ESTADO1),
    ("EOP_CONTROL", COLA_EOP_CONTROL),
    ("EOP_LECTURA", COLA_EOP_LECTURA),
    ("EOP_ESCRITURA", COLA_EOP_ESCRITURA),
    ("EOP_SUCESOS", COLA_EOP_SUCESOS),
    ("EOP_ESCRITURA_MEMORIA", COLA_EOP_ESCRITURA_MEMORIA),
];

pub struct Foto {
    configuracion: Vec<u32>,
    tuberias: Vec<Vec<u32>>,
    estado: Vec<u32>,
}

/// Lee una lista; lo que tenga copia por tubería o por cola, de la que se pide.
fn leer(regs: &dyn Registros, lista: &[(&str, Reg)], lugar: Lugar) -> Vec<u32> {
    lugar.elegir(regs);
    let v = lista.iter().map(|(_, r)| r.leer(regs)).collect();
    GRBM_COLA.escribir(regs, 0);
    v
}

/// Pone el valor de antes en los que cambiaron.
fn poner(regs: &dyn Registros, lista: &[(&str, Reg)], tuberia: u32, distintos: &[(usize, u32, u32)]) {
    Lugar { tuberia, cola: 0 }.elegir(regs);
    for &(i, antes, ahora) in distintos {
        // Todo en unos: el registro no contestó, o solo lo ve el PSP.
        if antes != u32::MAX && ahora != u32::MAX {
            lista[i].1.escribir(regs, antes);
        }
    }
    GRBM_COLA.escribir(regs, 0);
}

/// Los que cambiaron: índice, valor de antes y valor de ahora.
fn cambios(antes: &[u32], ahora: &[u32]) -> Vec<(usize, u32, u32)> {
    antes.iter().zip(ahora).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (&a, &b))| (i, a, b)).collect()
}

fn texto(lista: &[(&str, Reg)], cambios: &[(usize, u32, u32)]) -> String {
    let v: Vec<String> = cambios.iter().map(|&(i, a, b)| format!("{} {a:#x}→{b:#x}", lista[i].0)).collect();
    if v.is_empty() { String::from("nada") } else { v.join(", ") }
}

impl Foto {
    /// Se toma con el motor trabajando y su cola de cómputo en `lugar`.
    pub fn tomar(regs: &dyn Registros, lugar: Lugar) -> Foto {
        Foto {
            configuracion: leer(regs, CONFIGURACION, Lugar::default()),
            tuberias: (0..TUBERIAS).map(|tuberia| leer(regs, POR_TUBERIA, Lugar { tuberia, cola: 0 })).collect(),
            estado: leer(regs, ESTADO, lugar),
        }
    }

    /// Repone la configuración que cambió y dice cuál fue.
    pub fn reponer(&self, regs: &dyn Registros) -> String {
        let distintos = cambios(&self.configuracion, &leer(regs, CONFIGURACION, Lugar::default()));
        poner(regs, CONFIGURACION, 0, &distintos);
        let mut s = texto(CONFIGURACION, &distintos);
        for (t, antes) in (0..).zip(&self.tuberias) {
            let distintos = cambios(antes, &leer(regs, POR_TUBERIA, Lugar { tuberia: t, cola: 0 }));
            if !distintos.is_empty() {
                poner(regs, POR_TUBERIA, t, &distintos);
                s += &format!(", en la tubería {t}: {}", texto(POR_TUBERIA, &distintos));
            }
        }
        s
    }

    /// En qué se distingue el motor, con su cola de cómputo en `lugar`, de cuando
    /// se tomó la foto.
    pub fn comparar(&self, regs: &dyn Registros, lugar: Lugar) -> String {
        let configuracion = cambios(&self.configuracion, &leer(regs, CONFIGURACION, Lugar::default()));
        let estado = cambios(&self.estado, &leer(regs, ESTADO, lugar));
        format!("configuración: {}; estado: {}", texto(CONFIGURACION, &configuracion), texto(ESTADO, &estado))
    }
}
