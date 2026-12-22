//! El punto de unión con las partes de la pantalla y del motor gráfico: las
//! únicas llamadas a `pantalla` y a `gpu` del servicio están aquí.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::aceleracion::Anillos;
use crate::atom::{Atom, TipoConector};
use crate::dibujo::Grafica;
use crate::edid::Edid;
use crate::gpu::Gpu;
use crate::gpu::gart::Gart;
use crate::interfaz::{Anillo, EspacioGpu, Falla, MemoriaVideo, Microcodigo, Modo, Motor, R, Registros, Superficie};
use crate::pantalla::{MotorPantalla, SalidaActiva};
use crate::protocolo::tipo_conector;

/// Un conector como lo ve el servicio.
#[derive(Clone, Copy, Debug)]
pub struct Conector {
    /// `protocolo::tipo_conector`.
    pub tipo: u32,
    pub conectado: bool,
}

fn tipo(t: TipoConector) -> u32 {
    match t {
        TipoConector::Hdmi => tipo_conector::HDMI,
        TipoConector::DisplayPort | TipoConector::UsbC => tipo_conector::DISPLAYPORT,
        TipoConector::DviI | TipoConector::DviD => tipo_conector::DVI,
        TipoConector::Lvds | TipoConector::Edp => tipo_conector::PANEL,
        TipoConector::Vga => tipo_conector::VGA,
        TipoConector::Otro(_) => tipo_conector::OTRO,
    }
}

/// Plano de encima: superficie, posición, tamaño en pantalla y opacidad.
pub type Plano<'a> = (&'a Superficie, i32, i32, u32, u32, u8);

pub struct Pantalla(MotorPantalla);

impl Pantalla {
    pub fn tomar(regs: &dyn Registros, atom: &mut Atom) -> R<Pantalla> {
        Ok(Pantalla(MotorPantalla::tomar(regs, atom)?))
    }

    pub fn conectores(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<Vec<Conector>> {
        Ok(self.0.conectores(regs, atom)?.iter().map(|c| Conector { tipo: tipo(c.tipo), conectado: c.conectado }).collect())
    }

    pub fn leer_edid(&mut self, regs: &dyn Registros, atom: &mut Atom, conector: usize) -> R<Vec<u8>> {
        self.0.leer_edid(regs, atom, conector)
    }

    pub fn estado_actual(&self) -> Option<(Modo, Superficie)> {
        self.0.estado_actual()
    }

    /// La salida encendida ahora (la del firmware o la del último modo fijado).
    pub fn salida_actual(&self) -> Option<SalidaActiva> {
        self.0.salida_actual()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fijar_modo(
        &mut self,
        regs: &dyn Registros,
        atom: &mut Atom,
        conector: usize,
        modo: &Modo,
        superficie: &Superficie,
        monitor: Option<&Edid>,
    ) -> R<SalidaActiva> {
        self.0.fijar_modo(regs, atom, conector, modo, superficie, monitor)
    }

    pub fn cambiar_superficie(&mut self, regs: &dyn Registros, salida: &SalidaActiva, s: &Superficie, en_vsync: bool) -> R<()> {
        self.0.cambiar_superficie(regs, salida, s, en_vsync)
    }

    pub fn plano(&mut self, regs: &dyn Registros, salida: &SalidaActiva, plano: Option<Plano<'_>>) -> R<()> {
        self.0.plano(regs, salida, plano)
    }

    pub fn cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, forma: Option<&Superficie>, punto: (u32, u32)) -> R<()> {
        self.0.cursor(regs, salida, forma, punto.0, punto.1)
    }

    pub fn mover_cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, x: i32, y: i32) -> R<()> {
        self.0.mover_cursor(regs, salida, x, y)
    }

    pub fn gama(&mut self, regs: &dyn Registros, salida: &SalidaActiva, tabla: Option<&[[u16; 3]; 256]>) -> R<()> {
        self.0.gama(regs, salida, tabla)
    }

    pub fn esperar_vsync(&mut self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        self.0.esperar_vsync(regs, salida)
    }

    pub fn apagar(&mut self, regs: &dyn Registros, atom: &mut Atom, salida: &SalidaActiva) -> R<()> {
        self.0.apagar(regs, atom, salida)
    }

    pub fn restaurar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<()> {
        self.0.restaurar(regs, atom)
    }

    pub fn informe(&self, regs: &dyn Registros) -> String {
        self.0.informe(regs)
    }

    pub fn probar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> Vec<(String, R<String>)> {
        crate::pantalla::probar(&mut self.0, regs, atom)
    }
}

/// El motor gráfico, con las vistas que piden la aceleración y el dibujo.
pub struct Motores(pub Gpu);

impl Motores {
    pub fn iniciar(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo, microcodigo: &[Microcodigo], gart: Rc<Gart>) -> R<Motores> {
        Ok(Motores(Gpu::iniciar(regs, mem, microcodigo, gart)?))
    }

    pub fn interrupcion(&mut self, regs: &dyn Registros) {
        self.0.interrupcion(regs);
    }

    pub fn suspender(&mut self) -> R<()> {
        self.0.suspender()
    }

    pub fn reanudar(&mut self) -> R<()> {
        self.0.reanudar()
    }

    pub fn informe(&self) -> String {
        self.0.informe()
    }

    pub fn probar(&mut self, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
        crate::gpu::probar(&mut self.0, mem)
    }
}

/// Sin motor gráfico la aceleración va toda por el procesador.
pub struct SinMotores;

impl Anillos for SinMotores {
    fn anillo(&self, _motor: Motor) -> Option<&dyn Anillo> {
        None
    }
}

impl Anillos for Motores {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        self.0.anillo(motor)
    }
}

impl Grafica for Motores {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        self.0.anillo(motor)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        self.0.espacio_nuevo()
    }

    fn fallo_de(&self, vmid: u32) -> Option<String> {
        self.0.fallo_de(vmid)
    }

    fn reiniciar(&self, motor: Motor) -> R<Vec<Motor>> {
        self.0.reiniciar(motor)
    }
}

/// Lo que se dice cuando falta una parte que no arrancó.
pub fn falta(que: &str) -> Falla {
    Falla::nueva(alloc::format!("{} no está en marcha (ver el informe)", que))
}
