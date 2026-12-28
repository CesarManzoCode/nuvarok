//! Colas del procesador de cómputo y del gráfico: su descriptor en memoria
//! (MQD), que el motor carga y guarda, y sus registros (HQD).

use super::acceso::Acceso;
use super::gfx;
use super::perfil::Gen;
use super::tablas::gc;
use crate::gpu::anillo::{AnilloMotor, LARGO};
use crate::gpu::registros::{limpiar, poner32};
use crate::interfaz::{Bufer, R};

pub const LARGO_MQD: usize = 4096;
pub const LARGO_EOP: usize = 2048;
const PLAZO_SACAR_US: u64 = 100_000;
const CAMPANA_ACTIVA: u32 = 1 << 30;

/// Dónde están las piezas de una cola en memoria.
#[derive(Clone, Copy)]
pub struct Cola {
    pub mqd: u64,
    pub eop: u64,
    pub anillo: u64,
    pub largo: usize,
    pub lectura: u64,
    pub escritura: u64,
    /// En palabras de 32 bits.
    pub campana: u32,
}

impl Cola {
    pub fn de(anillo: &AnilloMotor, campana: u32, mqd: u64, eop: u64) -> Cola {
        Cola {
            mqd,
            eop,
            anillo: anillo.direccion(),
            largo: LARGO,
            lectura: anillo.direccion_lectura(),
            escritura: anillo.direccion_escritura(),
            campana,
        }
    }

    /// Logaritmo del largo en palabras, menos uno.
    fn orden(&self) -> u32 {
        (self.largo / 4).ilog2() - 1
    }
}

/// Un MQD a medio escribir: campos por número de palabra.
struct Mqd<'a> {
    memoria: &'a dyn Bufer,
    desde: usize,
}

impl Mqd<'_> {
    fn poner(&self, palabra: usize, valor: u32) {
        poner32(self.memoria, self.desde + palabra * 4, valor);
    }

    fn par(&self, palabra: usize, valor: u64) {
        self.poner(palabra, valor as u32);
        self.poner(palabra + 1, (valor >> 32) as u32);
    }
}

/// Para quién es una cola de cómputo.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Uso {
    Trabajos,
    /// Del procesador que reparte las colas.
    Mes,
}

/// Valores que van igual al descriptor y a los registros.
struct Valores {
    control: u32,
    persistente: u32,
    eop_control: u32,
    mqd_control: u32,
    ib_control: u32,
    turno: u32,
}

impl Valores {
    fn de(cola: &Cola, gen_: Gen, uso: Uso) -> Valores {
        // Los de reinicio del registro con lo que se cambia: largo de la cola,
        // sin orden entre despachos, con privilegio y del manejador.
        let base = 0x0030_8509 & !(0x3f | 0x3f00) | cola.orden() | 1 << 28 | 1 << 30 | 1 << 31;
        // El MES no publica por dónde va leyendo; las demás, cada 1024 palabras.
        let control = base | if uso == Uso::Mes { 1 << 27 } else { 9 << 8 };
        // Palabras del descriptor que se cargan al conectar la cola.
        let precarga = if gen_ <= Gen::G103 { 0x53 } else { 0x55 };
        Valores {
            control,
            persistente: 0x0be0_5501 & !0x3_ff00 | precarga << 8,
            eop_control: (LARGO_EOP / 4).ilog2() - 1,
            mqd_control: 0x100,
            ib_control: 0x0030_0000,
            turno: if uso == Uso::Mes { 0 } else { 1 | 1 << 4 | 1 << 8 },
        }
    }
}

/// Escribe el descriptor de una cola de cómputo en `memoria`, desde `desde`.
pub fn escribir_mqd_computo(memoria: &dyn Bufer, desde: usize, cola: &Cola, gen_: Gen, uso: Uso) {
    limpiar(memoria, desde, LARGO_MQD);
    let m = Mqd { memoria, desde };
    let v = Valores::de(cola, gen_, uso);
    m.poner(0, 0xc031_0800);
    m.poner(11, 1);
    // Todas las unidades, en cada motor de sombreado.
    for i in [23, 24, 26, 27] {
        m.poner(i, u32::MAX);
    }
    m.poner(32, if gen_ <= Gen::G103 { 3 } else { 7 });
    m.par(128, cola.mqd);
    m.poner(130, 1);
    m.poner(132, v.persistente);
    m.poner(135, v.turno);
    m.par(136, cola.anillo >> 8);
    m.par(139, cola.lectura & 0xffff_ffff_fffc);
    m.par(141, cola.escritura & 0xffff_ffff_fff8);
    m.poner(143, cola.campana << 2 | CAMPANA_ACTIVA);
    m.poner(145, v.control);
    m.poner(149, v.ib_control);
    m.poner(162, v.mqd_control);
    m.par(165, cola.eop >> 8);
    m.poner(167, v.eop_control);
    if gen_ == Gen::G12 && uso == Uso::Mes {
        // Que el MES se entere de las campanas de colas sin conectar.
        m.poner(184, 1 << 15);
    }
}

/// Escribe el descriptor de una cola gráfica (RDNA 3 y 4).
pub fn escribir_mqd_grafico(memoria: &dyn Bufer, desde: usize, cola: &Cola, gen_: Gen) {
    /// CP_GFX_HQD_CNTL al salir de reinicio.
    let base = if gen_ == Gen::G12 { 0x00f0_0000 } else { 0x00a0_0000 };
    limpiar(memoria, desde, LARGO_MQD);
    let m = Mqd { memoria, desde };
    m.par(128, cola.mqd);
    m.poner(130, 1);
    m.poner(135, 0xa01);
    m.par(136, cola.anillo >> 8);
    m.par(139, cola.lectura & 0xffff_ffff_fffc);
    m.par(141, cola.escritura & 0xffff_ffff_fffc);
    m.poner(143, cola.campana << 2 | CAMPANA_ACTIVA);
    m.poner(145, base | cola.orden() | (cola.orden() - 2) << 8 | 1 << 29);
    m.poner(162, 1 << 8);
}

/// Pone una cola de cómputo a mano en los registros de la elegida con
/// `Acceso::elegir`, con el orden que pide el procesador.
fn conectar(a: &Acceso, cola: &Cola, uso: Uso) {
    let v = Valores::de(cola, a.gen_, uso);
    a.escribir(gc::CP_HQD_PQ_DOORBELL_CONTROL, 0);
    if uso == Uso::Trabajos {
        // La del MES toma sus fines de trabajo del descriptor.
        a.par(gc::CP_HQD_EOP_BASE_ADDR, gc::CP_HQD_EOP_BASE_ADDR_HI, cola.eop >> 8);
        a.escribir(gc::CP_HQD_EOP_CONTROL, v.eop_control);
    }
    a.par(gc::CP_MQD_BASE_ADDR, gc::CP_MQD_BASE_ADDR_HI, cola.mqd);
    a.escribir(gc::CP_MQD_CONTROL, if uso == Uso::Mes { 0 } else { v.mqd_control });
    a.par(gc::CP_HQD_PQ_BASE, gc::CP_HQD_PQ_BASE_HI, cola.anillo >> 8);
    a.par(gc::CP_HQD_PQ_RPTR_REPORT_ADDR, gc::CP_HQD_PQ_RPTR_REPORT_ADDR_HI, cola.lectura & 0xffff_ffff_fffc);
    a.escribir(gc::CP_HQD_PQ_CONTROL, v.control);
    a.par(gc::CP_HQD_PQ_WPTR_POLL_ADDR, gc::CP_HQD_PQ_WPTR_POLL_ADDR_HI, cola.escritura & 0xffff_ffff_fff8);
    a.escribir(gc::CP_HQD_PQ_DOORBELL_CONTROL, cola.campana << 2 | CAMPANA_ACTIVA);
    if uso == Uso::Trabajos {
        a.escribir(gc::CP_HQD_PQ_WPTR_LO, 0);
        a.escribir(gc::CP_HQD_PQ_WPTR_HI, 0);
    }
    a.escribir(gc::CP_HQD_VMID, 0);
    a.escribir(gc::CP_HQD_PERSISTENT_STATE, v.persistente);
    a.escribir(gc::CP_HQD_ACTIVE, 1);
}

/// Saca la cola elegida si estaba puesta. Si no suelta por las buenas, descarta
/// su trabajo; solo es error que siga activa.
fn sacar(a: &Acceso) -> R<&'static str> {
    const TERMINAR: u32 = 1;
    const DESCARTAR: u32 = 2;
    if a.leer(gc::CP_HQD_ACTIVE) & 1 == 0 {
        return Ok("no estaba puesta");
    }
    let salir = |como| {
        a.escribir(gc::CP_HQD_DEQUEUE_REQUEST, como);
        if como == DESCARTAR {
            a.escribir(gc::SPI_COMPUTE_QUEUE_RESET, 1);
        }
        a.esperar("salida de la cola de cómputo", gc::CP_HQD_ACTIVE, 1, 0, PLAZO_SACAR_US)
    };
    let r = if salir(TERMINAR).is_ok() { Ok("salió sola") } else { salir(DESCARTAR).map(|_| "salió descartando su trabajo") };
    a.escribir(gc::CP_HQD_DEQUEUE_REQUEST, 0);
    a.escribir(gc::CP_HQD_PQ_RPTR, 0);
    a.escribir(gc::CP_HQD_PQ_WPTR_LO, 0);
    a.escribir(gc::CP_HQD_PQ_WPTR_HI, 0);
    r
}

/// La cola de trabajos en RDNA 1 y 2: la 0 de la tubería 0 de ME1, sin pasar
/// por la de administración (KIQ), que solo sirve para repartir entre dueños.
pub fn conectar_trabajos(a: &Acceso, cola: &Cola) -> R<()> {
    a.elegir(1, 0, 0, 0);
    let r = sacar(a).map(|_| {
        // El puntero de escritura llega por campana, no mirando la memoria.
        a.cambiar(gc::CP_PQ_WPTR_POLL_CNTL, 1 << 31, 0);
        gfx::abrir_campanas_computo(a);
        conectar(a, cola, Uso::Trabajos);
    });
    a.elegir(0, 0, 0, 0);
    // Aunque la cola no haya quedado: gráficos también las necesita.
    a.cambiar(gc::CP_PQ_STATUS, 1 << 1, 1 << 1);
    r
}

pub fn retirar_trabajos(a: &Acceso) -> R<&'static str> {
    a.elegir(1, 0, 0, 0);
    let r = sacar(a);
    a.escribir(gc::CP_HQD_PQ_DOORBELL_CONTROL, 0);
    a.elegir(0, 0, 0, 0);
    r
}

/// La cola de una tubería del MES, puesta a mano.
pub fn conectar_mes(a: &Acceso, tuberia: u32, cola: &Cola) {
    a.elegir(3, tuberia, 0, 0);
    conectar(a, cola, Uso::Mes);
    a.elegir(0, 0, 0, 0);
}

pub fn retirar_mes(a: &Acceso, tuberia: u32) -> R<()> {
    a.elegir(3, tuberia, 0, 0);
    let r = sacar(a);
    // Quita la campana y la que hubiera sonado sin atender.
    a.cambiar(gc::CP_HQD_PQ_DOORBELL_CONTROL, CAMPANA_ACTIVA | 1 << 31, 1 << 31);
    a.escribir(gc::CP_HQD_PQ_DOORBELL_CONTROL, 0);
    a.elegir(0, 0, 0, 0);
    r.map(|_| ())
}
