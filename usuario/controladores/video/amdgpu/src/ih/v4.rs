//! Manejador de interrupciones (IH): el aparato deja una entrada de 32 bytes
//! por suceso en un anillo de memoria del sistema y avisa con un solo MSI.
//!
//! El anillo y sus entradas son iguales desde el OSSSYS 4.0 hasta el 7.0; de una
//! versión a otra cambian de sitio algunos registros y unos ajustes (`Ajustes`).

use crate::gpu::registros::*;
use crate::interfaz::{Bloque, Bufer, Clase, Falla, MemoriaVideo, R, Registros};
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

/// Dónde están los registros que cambian de sitio entre versiones.
#[derive(Clone, Copy, Debug)]
struct Lugares {
    base: Reg,
    base_alta: Reg,
    lectura: Reg,
    escritura: Reg,
}

const LUGARES_4: Lugares = Lugares { base: IH_BASE, base_alta: IH_BASE_ALTA, lectura: IH_LECTURA, escritura: IH_ESCRITURA };
/// Desde el OSSSYS 6.1 los punteros van delante de la base.
const LUGARES_6_1: Lugares = Lugares { base: IH_LECTURA, base_alta: IH_ESCRITURA, lectura: IH_BASE, escritura: IH_BASE_ALTA };

/// Lo que pide el manejador de las gráficas que no son Renoir ni sus hermanas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ajustes {
    version: (u8, u8),
    /// Los dos registros con que el puente del bus maneja las interrupciones
    /// y el que le dice al IH qué campanas son suyas, con los bits que lo
    /// apagan.
    control: Reg,
    pagina: Reg,
    rango: (Reg, u32),
}

impl Ajustes {
    /// `None` si esa versión del OSSSYS no se conoce.
    pub fn de(version: (u8, u8), control: Reg, pagina: Reg, rango: (Reg, u32)) -> Option<Ajustes> {
        let conocida = matches!(version, (4, 0..=3) | (5, 0 | 2) | (6, 0 | 1) | (7, 0));
        conocida.then_some(Ajustes { version, control, pagina, rango })
    }

    fn lugares(&self) -> Lugares {
        if self.version >= (6, 1) { LUGARES_6_1 } else { LUGARES_4 }
    }
}

const fn osssys(r: u32) -> Reg {
    Reg(Bloque::Osssys, 0, r)
}
/// IH_STORM_CLIENT_LIST_CNTL, que se mudó en el 6.1; bit 18: los fallos de
/// memoria se juntan en vez de avisar uno por uno.
const IH_TORMENTA: Reg = osssys(0xda);
const IH_TORMENTA_6_1: Reg = osssys(0xaa);
/// IH_INT_FLOOD_CNTL (bit 3, encendido) e IH_MSI_STORM_CTRL (retardo).
const IH_INUNDACION: Reg = osssys(0xd5);
const IH_RETARDO: Reg = osssys(0xf1);

pub struct Interrupciones {
    regs: Rc<dyn Registros>,
    ajustes: Option<Ajustes>,
    lugares: Lugares,
    anillo: Box<dyn Bufer>,
    /// Dónde escribe el aparato hasta dónde llegó.
    escritura: Box<dyn Bufer>,
    lectura: Cell<u32>,
    recibidas: Cell<u64>,
    desbordes: Cell<u64>,
}

impl Interrupciones {
    pub fn nuevo(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo) -> R<Interrupciones> {
        Self::con(regs, mem, None)
    }

    /// Con los ajustes de otra versión del manejador.
    pub fn con(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo, ajustes: Option<Ajustes>) -> R<Interrupciones> {
        Ok(Interrupciones {
            regs,
            ajustes,
            lugares: ajustes.map_or(LUGARES_4, |a| a.lugares()),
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
        if let Some(a) = &self.ajustes {
            return self.encender_general(a);
        }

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

    /// El anillo va por la GART en todas: así no depende de que sea contiguo.
    fn encender_general(&self, a: &Ajustes) -> R<()> {
        let regs = &*self.regs;
        let (direccion, puntero) = (self.anillo.direccion(), self.escritura.direccion());
        a.pagina.escribir(regs, (self.escritura.direccion_bus().unwrap_or(puntero) >> 8) as u32);
        a.control.cambiar(regs, INTERRUPCION_LECTURA_O_SIN_ESPIONAJE, 0);

        self.lugares.base.escribir(regs, (direccion >> 8) as u32);
        self.lugares.base_alta.escribir(regs, (direccion >> 40) as u32 & 0xff);
        let control = ((LARGO / 4).ilog2() << 1) | 1 << 8 | 1 << 16 | 1 << 20 | 1 << 21 | ESPACIO_GRAFICA | DESBORDE_LIMPIAR;
        // La marca de tiempo de la gráfica se elige aquí solo hasta el OSSSYS 5.
        let (cuales, marca) = if a.version.0 < 6 { (MARCA_DE_TIEMPO, MARCA_DE_TIEMPO) } else { (0, 0) };
        IH_CONTROL.cambiar(regs, BITS | cuales, control | marca);
        IH_CONTROL.cambiar(regs, DESBORDE_LIMPIAR, 0);
        IH_ESCRITURA_DIR_BAJA.escribir(regs, puntero as u32);
        IH_ESCRITURA_DIR_ALTA.escribir(regs, (puntero >> 32) as u32 & 0xffff);
        self.lugares.escritura.escribir(regs, 0);
        self.lugares.lectura.escribir(regs, 0);
        // El puntero de lectura va por registro: una campana menos que repartir.
        IH_CAMPANA.cambiar(regs, 1 << 28, 0);
        a.rango.0.cambiar(regs, a.rango.1, 0);

        if a.version.0 >= 6 {
            let tormenta = if a.version >= (6, 1) { IH_TORMENTA_6_1 } else { IH_TORMENTA };
            tormenta.cambiar(regs, 1 << 18, 1 << 18);
            IH_INUNDACION.cambiar(regs, 1 << 3, 1 << 3);
            IH_RETARDO.cambiar(regs, 0xfff, 3);
        }

        IH_CONTROL.cambiar(regs, ENCENDIDO, ENCENDIDO);
        let v = IH_CONTROL.leer(regs);
        if v & ENCENDIDO != ENCENDIDO {
            return Err(Falla::nueva(format!(
                "interrupciones (OSSSYS {}.{}): el control no aceptó el encendido (quedó {v:#x})",
                a.version.0, a.version.1
            )));
        }
        Ok(())
    }

    pub fn apagar(&self) {
        let regs = &*self.regs;
        IH_CONTROL.cambiar(regs, ENCENDIDO, 0);
        self.lugares.lectura.escribir(regs, 0);
        self.lugares.escritura.escribir(regs, 0);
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
            self.lugares.lectura.escribir(regs, lectura);
        }
    }

    fn hasta_donde(&self, regs: &dyn Registros) -> u32 {
        let mut v = sacar32(&*self.escritura, 0);
        if v & DESBORDE != 0 {
            // La copia en memoria puede ir atrasada: decide el registro.
            v = self.lugares.escritura.leer(regs);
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
            self.lugares.escritura.leer(regs),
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
