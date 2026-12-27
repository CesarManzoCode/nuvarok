//! Lo que la gráfica avisa por interrupción: fin de trabajos, accesos a memoria
//! que fallaron, órdenes rechazadas y sucesos de la pantalla.
//!
//! Un acceso de cliente que falla detiene a su motor hasta que se le da página
//! (E-206). Por eso los avisos se atienden también mientras se espera un trabajo.

use super::concentrador::{FalloMemoria, GENERAL, GRAFICO};
use super::espacios::Espacios;
use super::interrupciones::{self as i, Entrada, Interrupciones};
use crate::interfaz::{Motor, Registros};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// Fallos distintos que se recuerdan; los repetidos solo se cuentan.
const FALLOS_GUARDADOS: usize = 32;

/// Lo que una interrupción le dice al servicio.
#[derive(Clone, Debug)]
pub enum Evento {
    /// Terminó al menos un trabajo de este motor.
    Valla(Motor),
    /// Una dirección que nadie mapeó o un permiso que no se dio. Los avisos
    /// repetidos del mismo acceso se cuentan y no se entregan.
    FalloMemoria(FalloMemoria),
    /// El procesador de órdenes rechazó algo de un trabajo.
    OrdenRechazada(String),
    /// Del motor de pantalla: fuente y datos, para quien maneje la pantalla.
    Pantalla(Entrada),
    Otro(Entrada),
}

pub struct Sucesos {
    regs: Rc<dyn Registros>,
    pub interrupciones: Interrupciones,
    espacios: Rc<Espacios>,
    avisos: [Cell<u64>; 3],
    fallos: RefCell<Vec<FalloMemoria>>,
    rechazos: Cell<u64>,
    /// Lo que se sacó del anillo mientras se esperaba un trabajo; se entrega en
    /// la siguiente interrupción.
    pendientes: RefCell<Vec<Evento>>,
}

impl Sucesos {
    pub fn nuevo(regs: Rc<dyn Registros>, interrupciones: Interrupciones, espacios: Rc<Espacios>) -> Sucesos {
        Sucesos {
            regs,
            interrupciones,
            espacios,
            avisos: Default::default(),
            fallos: RefCell::new(Vec::new()),
            rechazos: Cell::new(0),
            pendientes: RefCell::new(Vec::new()),
        }
    }

    /// Avisos de fin de trabajo que dio un motor.
    pub fn avisos(&self, motor: Motor) -> u64 {
        self.avisos[motor as usize].get()
    }

    pub fn rechazos(&self) -> u64 {
        self.rechazos.get()
    }

    /// Últimos fallos de memoria distintos.
    pub fn fallos(&self) -> Vec<FalloMemoria> {
        self.fallos.borrow().clone()
    }

    /// Entrega y olvida los fallos ya atendidos de un VMID.
    pub fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        self.fallos.borrow_mut().extract_if(.., |f| f.vmid == vmid).collect()
    }

    /// Todo lo que haya, también lo apartado antes.
    pub fn entregar(&self) -> Vec<Evento> {
        let mut eventos = self.pendientes.take();
        eventos.extend(self.atender());
        eventos
    }

    /// Atiende lo que haya y guarda para `entregar` lo que el servicio tiene que
    /// ver. Sin avisos nuevos solo lee una palabra de memoria.
    pub fn apartar(&self) {
        let eventos = self.atender();
        self.pendientes.borrow_mut().extend(eventos.into_iter().filter(|e| !matches!(e, Evento::Valla(_))));
    }

    fn atender(&self) -> Vec<Evento> {
        let mut eventos = Vec::new();
        self.interrupciones.atender(&*self.regs, |e| {
            let evento = match (e.cliente, e.fuente) {
                (i::CLIENTE_CP, i::CP_FIN_DE_TRABAJO) => {
                    // Bits 2 y 3: qué microprocesador; el 0 es el de gráficos.
                    self.valla(if e.anillo >> 2 & 3 == 0 { Motor::Graficos } else { Motor::Computo })
                }
                (i::CLIENTE_SDMA0, i::SDMA_AVISO) => self.valla(Motor::Copias),
                (i::CLIENTE_CP, i::CP_ORDEN_DESCONOCIDA | i::CP_REGISTRO_PRIVILEGIADO | i::CP_INSTRUCCION_PRIVILEGIADA) => {
                    self.rechazos.set(self.rechazos.get() + 1);
                    let que = match e.fuente {
                        i::CP_ORDEN_DESCONOCIDA => "una orden desconocida",
                        i::CP_REGISTRO_PRIVILEGIADO => "un registro privilegiado",
                        _ => "una instrucción privilegiada",
                    };
                    Evento::OrdenRechazada(format!(
                        "el CP rechazó {que}: anillo {:#x}, VMID {}, datos {:x?}",
                        e.anillo, e.vmid, e.datos
                    ))
                }
                (i::CLIENTE_MMHUB | i::CLIENTE_GFXHUB, _) => match self.fallo(&e) {
                    Some(f) => Evento::FalloMemoria(f),
                    None => return,
                },
                (i::CLIENTE_PANTALLA, _) => Evento::Pantalla(e),
                _ => Evento::Otro(e),
            };
            eventos.push(evento);
        });
        eventos
    }

    fn valla(&self, motor: Motor) -> Evento {
        let avisos = &self.avisos[motor as usize];
        avisos.set(avisos.get() + 1);
        Evento::Valla(motor)
    }

    /// Anota el fallo y le da página al acceso. `None` si ya estaba anotado.
    fn fallo(&self, e: &Entrada) -> Option<FalloMemoria> {
        let grafico = e.cliente == i::CLIENTE_GFXHUB;
        let estado = if grafico { GRAFICO } else { GENERAL }.tomar_estado_fallo(&*self.regs);
        let mut f = FalloMemoria {
            grafico,
            direccion: u64::from(e.datos[0]) << 12 | u64::from(e.datos[1] & 0xf) << 44,
            vmid: e.vmid.into(),
            cliente: estado >> 9 & 0x1ff,
            escritura: e.datos[1] & 0x20 != 0,
            ejecucion: e.datos[1] & 0x10 != 0,
            reintenta: e.datos[1] & 0x80 != 0,
            estado,
            sin_pagina: None,
            veces: 1,
        };
        // El contexto 0 es del manejador: ahí un fallo es un error suyo y no se tapa.
        if f.vmid != 0 {
            f.sin_pagina = self.espacios.desviar(f.vmid, f.direccion, f.escritura, f.ejecucion).err().map(|e| e.texto);
        }
        self.recordar(&f).then_some(f)
    }

    /// Verdadero si es un fallo que no estaba.
    fn recordar(&self, f: &FalloMemoria) -> bool {
        let mut fallos = self.fallos.borrow_mut();
        let igual = |v: &&mut FalloMemoria| (v.grafico, v.vmid, v.direccion) == (f.grafico, f.vmid, f.direccion);
        if let Some(v) = fallos.iter_mut().find(igual) {
            v.veces += 1;
            return false;
        }
        if fallos.len() == FALLOS_GUARDADOS {
            fallos.remove(0);
        }
        fallos.push(f.clone());
        true
    }
}
