//! Procesador de órdenes de cómputo (MEC): una cola del manejador (ME1,
//! tubería 0, cola 0) puesta directamente por registros. La cola de
//! administración (KIQ) no se usa: sirve para que el microcódigo reparta colas
//! entre muchos dueños, y aquí la única cola es del manejador.

use super::anillo::{AnilloMotor, CAMPANA_COMPUTO, CAMPANA_ULTIMA_COMPUTO, LARGO};
use super::grafico::anillo_responde;
use super::registros::*;
use crate::interfaz::{Bufer, R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// ME1, tubería 0, VMID 0, cola 0.
const COLA: u32 = 1 << 2;
/// Memoria que necesita: el descriptor de la cola (MQD) y el anillo de fines
/// de trabajo (EOP).
pub const LARGO_FIJO: usize = 8192;
const EOP: usize = 4096;
const EOP_LARGO: u32 = 4096;
/// Máscaras de unidades de cómputo y de RB, detrás de los 512 campos del MQD.
const MASCARA_CU: usize = 514 * 4;
const PLAZO_SACAR_US: u64 = 100_000;

/// Los valores de una cola, para el MQD y para los registros.
struct Cola {
    mqd: u64,
    eop: u64,
    anillo: u64,
    lectura: u64,
    escritura: u64,
}

// Valores de reinicio de los registros de la cola con lo que se cambia.
/// Tamaño de anillo, aviso de lectura cada 1024 palabras, cola del manejador
/// con privilegio, sin repartir trabajos fuera de orden.
const CONTROL: u32 = (0x0030_8509 & !0x3f & !0x3f00) | ((LARGO / 4).ilog2() - 1) | 9 << 8 | 1 << 30 | 1 << 31;
const PERSISTENTE: u32 = 0x0be0_5301;
const IB_CONTROL: u32 = 0x0030_0000;
const MQD_CONTROL: u32 = 0x100;
const EOP_CONTROL: u32 = (EOP_LARGO / 4).ilog2() - 1;
const CAMPANA: u32 = CAMPANA_COMPUTO << 2 | CP_CAMPANA_ACTIVA;

impl Cola {
    /// El descriptor que el MEC guarda y repone por su cuenta (campos por palabra).
    fn escribir_mqd(&self, regs: &dyn Registros, fijo: &dyn Bufer, turno: u32) {
        limpiar(fijo, 0, LARGO_FIJO);
        let par = |v: u64| [v as u32, (v >> 32) as u32];
        let mut campos = Vec::from([(0, 0xc031_0800), (11, 1), (32, 3)]);
        // Todas las unidades de cómputo, en cada motor de sombreado.
        campos.extend([23, 24, 26, 27, 39, 40, 41, 42].map(|i| (i, u32::MAX)));
        let mut dos = |i: usize, v: u64| campos.extend([(i, par(v)[0]), (i + 1, par(v)[1])]);
        dos(126, self.mqd + MASCARA_CU as u64);
        dos(128, self.mqd);
        dos(136, self.anillo >> 8);
        dos(139, self.lectura);
        dos(141, self.escritura);
        dos(165, self.eop >> 8);
        campos.extend([
            (130, 1),
            (132, PERSISTENTE),
            (135, turno),
            (143, CAMPANA),
            (145, CONTROL),
            (149, IB_CONTROL),
            (162, MQD_CONTROL),
            (167, EOP_CONTROL),
        ]);
        for (i, v) in campos {
            poner32(fijo, i * 4, v);
        }
        poner32(fijo, MASCARA_CU, u32::MAX);
        poner32(fijo, MASCARA_CU + 4, u32::MAX);
        vaciar_hdp(regs);
    }

    fn poner(&self, regs: &dyn Registros, turno: u32) {
        let par = |baja: Reg, alta: Reg, v: u64| {
            baja.escribir(regs, v as u32);
            alta.escribir(regs, (v >> 32) as u32);
        };
        par(COLA_EOP_BASE, COLA_EOP_BASE_ALTA, self.eop >> 8);
        COLA_EOP_CONTROL.escribir(regs, EOP_CONTROL);
        COLA_VMID.escribir(regs, 0);
        par(COLA_MQD_BASE, COLA_MQD_BASE_ALTA, self.mqd);
        COLA_MQD_CONTROL.escribir(regs, MQD_CONTROL);
        par(COLA_BASE, COLA_BASE_ALTA, self.anillo >> 8);
        COLA_CONTROL.escribir(regs, CONTROL);
        COLA_LECTURA.escribir(regs, 0);
        par(COLA_LECTURA_DIR_BAJA, COLA_LECTURA_DIR_ALTA, self.lectura);
        par(COLA_ESCRITURA_DIR_BAJA, COLA_ESCRITURA_DIR_ALTA, self.escritura);
        COLA_IB_CONTROL.escribir(regs, IB_CONTROL);
        COLA_TURNO.escribir(regs, turno);
        COLA_CAMPANA.escribir(regs, CAMPANA);
        COLA_ESCRITURA.escribir(regs, 0);
        COLA_ESCRITURA_ALTA.escribir(regs, 0);
        COLA_PERSISTENTE.escribir(regs, PERSISTENTE);
        // Que el lector de fines de trabajo empiece desde el principio.
        COLA_EOP_LECTURA.escribir(regs, 1 << 31);
        COLA_EOP_ESCRITURA.escribir(regs, 0);
        COLA_EOP_SUCESOS.escribir(regs, 0);
        COLA_EOP_ESCRITURA_MEMORIA.escribir(regs, 0);
        COLA_ACTIVA.escribir(regs, 1);
    }
}

pub fn arrancar(regs: &dyn Registros, anillo: &AnilloMotor, fijo: &dyn Bufer) -> R<String> {
    anillo.vaciar();
    MEC_CONTROL.escribir(regs, 0);
    regs.pausa_us(50);
    MEC_SONDEO.cambiar(regs, 1 << 31, 0);
    MEC_CAMPANA_DESDE.escribir(regs, 0);
    MEC_CAMPANA_HASTA.escribir(regs, CAMPANA_ULTIMA_COMPUTO << 2);

    let cola = Cola {
        mqd: fijo.direccion(),
        eop: fijo.direccion() + EOP as u64,
        anillo: anillo.direccion(),
        lectura: anillo.direccion_lectura(),
        escritura: anillo.direccion_escritura(),
    };
    GRBM_COLA.escribir(regs, COLA);
    let turno = COLA_TURNO.leer(regs);
    let sacada = sacar_cola(regs);
    if sacada.is_ok() {
        cola.escribir_mqd(regs, fijo, turno);
        cola.poner(regs, turno);
    }
    let activa = COLA_ACTIVA.leer(regs);
    GRBM_COLA.escribir(regs, 0);
    sacada?;
    MEC_ESTADO_COLAS.cambiar(regs, 1 << 1, 1 << 1);

    // Fin de trabajo, y órdenes o registros que un cliente no puede usar.
    const AVISOS: u32 = 1 << 26 | 1 << 24 | 1 << 23;
    MEC_INTERRUPCIONES.cambiar(regs, AVISOS, AVISOS);

    let valla = anillo.enviar_directo(Vec::new())?;
    anillo_responde(anillo, valla)?;
    Ok(format!("cola de cómputo en marcha (activa {activa:#x}, valla {})", valla.0))
}

/// Con la cola ya seleccionada, la saca del MEC si estaba puesta. Si el MEC no
/// la suelta, se apaga a mano; solo es error que siga activa.
fn sacar_cola(regs: &dyn Registros) -> R<()> {
    if COLA_ACTIVA.leer(regs) & 1 == 0 {
        return Ok(());
    }
    COLA_SACAR.escribir(regs, 1);
    let r = COLA_ACTIVA.esperar(regs, "salida de la cola de cómputo", 1, 0, PLAZO_SACAR_US);
    if r.is_err() {
        COLA_ACTIVA.escribir(regs, 0);
    }
    COLA_SACAR.escribir(regs, 0);
    if COLA_ACTIVA.leer(regs) & 1 == 0 { Ok(()) } else { r.map(|_| ()) }
}

/// Saca la cola y deja sus registros como si nunca hubiera estado.
pub fn parar(regs: &dyn Registros) -> R<()> {
    GRBM_COLA.escribir(regs, COLA);
    let r = sacar_cola(regs);
    COLA_IQ_RELOJ.escribir(regs, 0);
    COLA_IB_CONTROL.escribir(regs, 0);
    COLA_PERSISTENTE.escribir(regs, 0);
    COLA_CAMPANA.escribir(regs, 1 << 30);
    COLA_CAMPANA.escribir(regs, 0);
    COLA_LECTURA.escribir(regs, 0);
    COLA_ESCRITURA_ALTA.escribir(regs, 0);
    COLA_ESCRITURA.escribir(regs, 0);
    GRBM_COLA.escribir(regs, 0);
    r
}
