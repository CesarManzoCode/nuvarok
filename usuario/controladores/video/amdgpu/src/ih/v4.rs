//! Manejador de interrupciones (IH): el aparato deja una entrada de 32 bytes
//! por suceso en un anillo de memoria del sistema y avisa con un solo MSI.

use crate::gpu::registros::*;
use crate::interfaz::{Bufer, Clase, Falla, MemoriaVideo, R, Registros};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::Cell;
use core::sync::atomic::{Ordering, fence};

const LARGO: usize = 256 << 10;
const ENTRADA: u32 = 32;
const MASCARA: u32 = LARGO as u32 - 1;
/// Tope por llamada: una fuente que no para no puede retener al servicio.
const MAXIMO_POR_VEZ: usize = LARGO / ENTRADA as usize;

// Clientes que atiende esta parte.
pub const CLIENTE_PANTALLA: u8 = 0x04;
pub const CLIENTE_SDMA0: u8 = 0x08;
pub const CLIENTE_MMHUB: u8 = 0x12;
pub const CLIENTE_CP: u8 = 0x14;
pub const CLIENTE_GFXHUB: u8 = 0x1b;

// Fuentes del CP.
pub const CP_FIN_DE_TRABAJO: u8 = 181;
pub const CP_ORDEN_DESCONOCIDA: u8 = 183;
pub const CP_REGISTRO_PRIVILEGIADO: u8 = 184;
pub const CP_INSTRUCCION_PRIVILEGIADA: u8 = 185;
pub const SDMA_AVISO: u8 = 224;

// Bits de IH_RB_CNTL.
const ENCENDIDO: u32 = 1 | 1 << 17;
const DESBORDE_LIMPIAR: u32 = 1 << 31;
const BITS: u32 = 0x3e | 1 << 8 | 1 << 16 | 1 << 20 | 1 << 21 | 1 << 22 | 0xf << 24 | 7 << 28 | DESBORDE_LIMPIAR;
const MARCA_DE_TIEMPO: u32 = 1 << 7;
const ESPACIO_BUS: u32 = 1 << 28;
const ESPACIO_GRAFICA: u32 = 4 << 28;
const DESBORDE: u32 = 1;

/// Una entrada del anillo, ya separada en campos.
#[derive(Clone, Copy, Debug)]
pub struct Entrada {
    pub cliente: u8,
    pub fuente: u8,
    pub anillo: u8,
    pub vmid: u8,
    /// Reloj de la gráfica al ocurrir.
    pub marca: u64,
    pub proceso: u16,
    pub datos: [u32; 4],
}

pub struct Interrupciones {
    regs: Rc<dyn Registros>,
    anillo: Box<dyn Bufer>,
    /// Dónde escribe el aparato hasta dónde llegó.
    escritura: Box<dyn Bufer>,
    lectura: Cell<u32>,
    recibidas: Cell<u64>,
    desbordes: Cell<u64>,
}

impl Interrupciones {
    pub fn nuevo(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo) -> R<Interrupciones> {
        Ok(Interrupciones {
            regs,
            anillo: mem.reservar(Clase::Sistema, LARGO, 4096)?,
            escritura: mem.reservar(Clase::Sistema, 4096, 4096)?,
            lectura: Cell::new(0),
            recibidas: Cell::new(0),
            desbordes: Cell::new(0),
        })
    }

    pub fn encender(&self) -> R<()> {
        let regs = &*self.regs;
        self.apagar();
        limpiar(&*self.anillo, 0, LARGO);
        limpiar(&*self.escritura, 0, 8);
        self.lectura.set(0);

        // Por bus si el anillo es contiguo ahí, como lo usa el manejador de
        // AMD; si no, por la GART.
        let (direccion, puntero, espacio) = match (self.anillo.direccion_bus(), self.escritura.direccion_bus()) {
            (Some(a), Some(e)) => (a, e, ESPACIO_BUS),
            _ => (self.anillo.direccion(), self.escritura.direccion(), ESPACIO_GRAFICA),
        };
        INTERRUPCION_PAGINA.escribir(regs, (puntero >> 8) as u32);
        INTERRUPCION_CONTROL.cambiar(regs, INTERRUPCION_LECTURA_O_SIN_ESPIONAJE, 0);
        IH_AJUSTES.cambiar(regs, 1 << 4, if espacio == ESPACIO_BUS { 1 << 4 } else { 0 });

        IH_BASE.escribir(regs, (direccion >> 8) as u32);
        IH_BASE_ALTA.escribir(regs, (direccion >> 40) as u32 & 0xff);
        let control = ((LARGO / 4).ilog2() << 1) | 1 << 8 | 1 << 16 | 1 << 20 | 1 << 21 | espacio | DESBORDE_LIMPIAR;
        IH_CONTROL.cambiar(regs, BITS | MARCA_DE_TIEMPO, control | MARCA_DE_TIEMPO);
        IH_CONTROL.cambiar(regs, DESBORDE_LIMPIAR, 0);
        IH_ESCRITURA_DIR_BAJA.escribir(regs, puntero as u32);
        IH_ESCRITURA_DIR_ALTA.escribir(regs, (puntero >> 32) as u32 & 0xffff);
        IH_ESCRITURA.escribir(regs, 0);
        IH_LECTURA.escribir(regs, 0);
        // El puntero de lectura va por registro: una campana menos que repartir.
        IH_CAMPANA.cambiar(regs, 1 << 28, 0);
        RANGO_CAMPANA_IH.cambiar(regs, RANGO_CAMPANA_MASCARA, 0);

        IH_CONTROL.cambiar(regs, ENCENDIDO, ENCENDIDO);
        let v = IH_CONTROL.leer(regs);
        if v & ENCENDIDO != ENCENDIDO {
            return Err(Falla::nueva(format!("interrupciones: el control no aceptó el encendido (quedó {v:#x})")));
        }
        Ok(())
    }

    pub fn apagar(&self) {
        let regs = &*self.regs;
        IH_CONTROL.cambiar(regs, ENCENDIDO, 0);
        IH_LECTURA.escribir(regs, 0);
        IH_ESCRITURA.escribir(regs, 0);
        self.lectura.set(0);
    }

    /// Entrega cada entrada pendiente a `atender` y le devuelve el sitio al
    /// aparato (que con eso vuelve a poder avisar).
    pub fn atender(&self, regs: &dyn Registros, mut atender: impl FnMut(Entrada)) {
        let mut quedan = MAXIMO_POR_VEZ;
        loop {
            let hasta = self.hasta_donde(regs);
            let mut lectura = self.lectura.get();
            if lectura == hasta || quedan == 0 {
                break;
            }
            // El puntero se lee antes que las entradas que anuncia.
            fence(Ordering::SeqCst);
            while lectura != hasta && quedan > 0 {
                atender(self.leer(lectura));
                lectura = (lectura + ENTRADA) & MASCARA;
                quedan -= 1;
                self.recibidas.set(self.recibidas.get() + 1);
            }
            self.lectura.set(lectura);
            IH_LECTURA.escribir(regs, lectura);
        }
    }

    fn hasta_donde(&self, regs: &dyn Registros) -> u32 {
        let mut v = sacar32(&*self.escritura, 0);
        if v & DESBORDE != 0 {
            // La copia en memoria puede ir atrasada: decide el registro.
            v = IH_ESCRITURA.leer(regs);
        }
        if v & DESBORDE != 0 {
            self.desbordes.set(self.desbordes.get() + 1);
            // Lo más viejo que sigue entero está justo después de lo último escrito.
            self.lectura.set((v & !DESBORDE).wrapping_add(ENTRADA) & MASCARA);
            IH_CONTROL.cambiar(regs, DESBORDE_LIMPIAR, DESBORDE_LIMPIAR);
            IH_CONTROL.cambiar(regs, DESBORDE_LIMPIAR, 0);
        }
        v & MASCARA & !(ENTRADA - 1)
    }

    fn leer(&self, desde: u32) -> Entrada {
        let p = |i: usize| sacar32(&*self.anillo, desde as usize + i * 4);
        let cabeza = p(0);
        Entrada {
            cliente: cabeza as u8,
            fuente: (cabeza >> 8) as u8,
            anillo: (cabeza >> 16) as u8,
            vmid: (cabeza >> 24) as u8 & 0xf,
            marca: u64::from(p(1)) | u64::from(p(2) & 0xffff) << 32,
            proceso: p(3) as u16,
            datos: [p(4), p(5), p(6), p(7)],
        }
    }

    pub fn recibidas(&self) -> u64 {
        self.recibidas.get()
    }

    pub fn informe(&self) -> String {
        let regs = &*self.regs;
        format!(
            "interrupciones: {} entradas, {} desbordes, control {:#x}, lectura {:#x}, escritura {:#x} (en memoria {:#x}), estado {:#x}",
            self.recibidas.get(),
            self.desbordes.get(),
            IH_CONTROL.leer(regs),
            self.lectura.get(),
            IH_ESCRITURA.leer(regs),
            sacar32(&*self.escritura, 0),
            IH_ESTADO.leer(regs)
        )
    }
}

impl Drop for Interrupciones {
    fn drop(&mut self) {
        self.apagar();
    }
}
