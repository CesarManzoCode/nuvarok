//! Procesador de órdenes de cómputo (MEC): una cola del manejador en ME1 (la 0 de
//! la tubería 0 mientras responda) puesta directamente por registros. La cola de
//! administración (KIQ) no se usa: sirve para que el microcódigo reparta colas
//! entre muchos dueños, y aquí la única cola es del manejador.

use crate::gpu::anillo::{AnilloMotor, CAMPANA_COMPUTO, CAMPANA_ULTIMA_COMPUTO, LARGO};
use crate::gpu::registros::*;
use crate::interfaz::{Anillo, Bufer, R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Tuberías de ME1 y colas de cada una.
pub const TUBERIAS: u32 = 4;
pub const COLAS: u32 = 8;

/// Dónde está la cola del manejador, dentro de ME1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lugar {
    pub tuberia: u32,
    pub cola: u32,
}

impl Lugar {
    /// Hace que los registros con copia por cola atiendan a esta, con VMID 0.
    pub fn elegir(self, regs: &dyn Registros) {
        GRBM_COLA.escribir(regs, 1 << 2 | self.tuberia | self.cola << 8);
    }

    pub fn otra_tuberia(self) -> Lugar {
        Lugar { tuberia: (self.tuberia + 1) % TUBERIAS, ..self }
    }
}

/// En qué va cada tubería y qué tiene pendiente el buscador de órdenes (CPF).
pub fn estado_tuberias(regs: &dyn Registros) -> String {
    let v: Vec<u32> = (0..TUBERIAS)
        .map(|tuberia| {
            Lugar { tuberia, cola: 0 }.elegir(regs);
            TUBERIA_ESTADO.leer(regs)
        })
        .collect();
    GRBM_COLA.escribir(regs, 0);
    format!("tuberías {v:x?}, CPF {:#x} ocupado {:#x}", CP_CPF_ESTADO.leer(regs), CP_CPF_OCUPADO.leer(regs))
}

/// Memoria que necesita: el descriptor de la cola (MQD) y el anillo de fines
/// de trabajo (EOP).
pub const LARGO_FIJO: usize = 8192;
const EOP: usize = 4096;
const EOP_LARGO: u32 = 4096;
/// Máscaras de unidades de cómputo y de RB, detrás de los 512 campos del MQD.
const MASCARA_CU: usize = 514 * 4;
const PLAZO_SACAR_US: u64 = 100_000;
/// Para la primera valla de la cola: si no llega en esto, no llega (E-216).
const PLAZO_RESPUESTA_US: u64 = 250_000;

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
/// Al conectar la cola se lee su descriptor de memoria (bit 0).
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
        COLA_EOP_ESCRITURA.escribir(regs, 0);
        COLA_EOP_SUCESOS.escribir(regs, 0);
        COLA_EOP_ESCRITURA_MEMORIA.escribir(regs, 0);
        // Lo último antes de activar: que el lector de fines de trabajo empiece
        // desde el principio, con sus punteros ya puestos.
        COLA_EOP_LECTURA.escribir(regs, 1 << 31);
        COLA_ACTIVA.escribir(regs, 1);
    }
}

fn soltar_mec(regs: &dyn Registros) {
    MEC_CONTROL.escribir(regs, 0);
    regs.pausa_us(50);
}

/// Deja entrar las campanas del CP, también las de gráficos (E-199).
pub fn abrir_campanas(regs: &dyn Registros) {
    MEC_ESTADO_COLAS.cambiar(regs, 1 << 1, 1 << 1);
}

/// Con `detenido`, la cola se pone con el procesador parado y se suelta después;
/// si no, se suelta antes.
pub fn arrancar(regs: &dyn Registros, anillo: &AnilloMotor, fijo: &dyn Bufer, lugar: Lugar, detenido: bool) -> R<String> {
    anillo.vaciar();
    if !detenido {
        soltar_mec(regs);
    }
    MEC_SONDEO.cambiar(regs, 1 << 31, 0);
    MEC_CAMPANA_DESDE.escribir(regs, 0);
    MEC_CAMPANA_HASTA.escribir(regs, CAMPANA_ULTIMA_COMPUTO << 2);

    let valores = Cola {
        mqd: fijo.direccion(),
        eop: fijo.direccion() + EOP as u64,
        anillo: anillo.direccion(),
        lectura: anillo.direccion_lectura(),
        escritura: anillo.direccion_escritura(),
    };
    lugar.elegir(regs);
    let turno = COLA_TURNO.leer(regs);
    let sacada = sacar_cola(regs);
    if sacada.is_ok() {
        valores.escribir_mqd(regs, fijo, turno);
        valores.poner(regs, turno);
    }
    let activa = COLA_ACTIVA.leer(regs);
    GRBM_COLA.escribir(regs, 0);
    if detenido {
        soltar_mec(regs);
    }
    // Aunque la cola no haya quedado: gráficos también las necesita.
    abrir_campanas(regs);
    sacada?;

    // Fin de trabajo, y órdenes o registros que un cliente no puede usar.
    const AVISOS: u32 = 1 << 26 | 1 << 24 | 1 << 23;
    MEC_INTERRUPCIONES.mas(lugar.tuberia).cambiar(regs, AVISOS, AVISOS);

    let valla = anillo.enviar_directo(Vec::new())?;
    anillo.esperar(valla, PLAZO_RESPUESTA_US)?;
    let Lugar { tuberia, cola } = lugar;
    Ok(format!("cola de cómputo en marcha (tubería {tuberia}, cola {cola}, activa {activa:#x}, valla {})", valla.0))
}

/// Con la cola ya seleccionada, la saca del MEC si estaba puesta y dice cómo
/// salió. Primero se le deja terminar; si no la suelta, se le quita su trabajo de
/// los sombreadores, y al final se apaga a mano. Solo es error que siga activa.
fn sacar_cola(regs: &dyn Registros) -> R<&'static str> {
    const TERMINAR: u32 = 1;
    const DESCARTAR: u32 = 2;
    if COLA_ACTIVA.leer(regs) & 1 == 0 {
        return Ok("no estaba puesta");
    }
    let salir = |como| {
        COLA_SACAR.escribir(regs, como);
        if como == DESCARTAR {
            SPI_COLA_REINICIO.escribir(regs, 1);
        }
        COLA_ACTIVA.esperar(regs, "salida de la cola de cómputo", 1, 0, PLAZO_SACAR_US)
    };
    let r = if salir(TERMINAR).is_ok() {
        Ok("salió sola")
    } else if let Err(e) = salir(DESCARTAR) {
        COLA_ACTIVA.escribir(regs, 0);
        if COLA_ACTIVA.leer(regs) & 1 == 0 { Ok("se apagó a mano") } else { Err(e) }
    } else {
        Ok("salió descartando su trabajo")
    };
    COLA_SACAR.escribir(regs, 0);
    r
}

/// Saca la cola y deja sus registros como si nunca hubiera estado. Dice cómo salió.
pub fn parar(regs: &dyn Registros, lugar: Lugar) -> R<&'static str> {
    lugar.elegir(regs);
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
