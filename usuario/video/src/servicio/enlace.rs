//! El punto de unión con las partes de la pantalla y del motor gráfico: las
//! únicas llamadas a `pantalla` y a `gpu` del servicio están aquí.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::aceleracion::Anillos;
use crate::atom::{Atom, TipoConector};
use crate::dibujo::Grafica;
use crate::edid::Edid;
use crate::gpu::gart::Gart;
use crate::gpu::{Evento, FalloMemoria, Gpu};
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
pub struct Motores {
    gpu: Gpu,
    regs: Rc<dyn Registros>,
    /// Fallos de memoria que la interrupción trajo y nadie recogió.
    fallos: RefCell<Vec<FalloMemoria>>,
    /// Lo que la interrupción trajo y va al informe.
    avisos: RefCell<Vec<String>>,
}

/// Cuántos fallos sin recoger se guardan.
const MAX_FALLOS: usize = 64;

impl Motores {
    pub fn iniciar(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo, microcodigo: &[Microcodigo], gart: Rc<Gart>) -> R<Motores> {
        let gpu = Gpu::iniciar(regs.clone(), gart, mem, microcodigo)?;
        Ok(Motores { gpu, regs, fallos: RefCell::new(Vec::new()), avisos: RefCell::new(Vec::new()) })
    }

    /// Resultado de cada etapa del arranque del motor.
    pub fn etapas(&self) -> Vec<(String, R<String>)> {
        self.gpu.etapas()
    }

    /// Atiende el anillo de interrupciones.
    pub fn interrupcion(&self) {
        for evento in self.gpu.interrupcion(&*self.regs) {
            match evento {
                Evento::FalloMemoria(f) => {
                    self.avisos.borrow_mut().push(f.texto());
                    let mut fallos = self.fallos.borrow_mut();
                    if fallos.len() == MAX_FALLOS {
                        fallos.remove(0);
                    }
                    fallos.push(f);
                }
                Evento::OrdenRechazada(t) => self.avisos.borrow_mut().push(t),
                Evento::Valla(_) | Evento::Pantalla(_) | Evento::Otro(_) => {}
            }
        }
    }

    pub fn tomar_avisos(&self) -> Vec<String> {
        core::mem::take(&mut *self.avisos.borrow_mut())
    }

    /// Recupera los anillos colgados; dice lo que hubo que hacer.
    pub fn vigilar(&self, ahora_us: u64) -> Vec<String> {
        self.gpu.vigilar(ahora_us)
    }

    pub fn suspender(&self) -> R<()> {
        self.gpu.suspender()
    }

    pub fn reanudar(&self) -> R<()> {
        self.gpu.reanudar()
    }

    pub fn informe(&self) -> String {
        self.gpu.informe()
    }

    pub fn probar(&self, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
        crate::gpu::probar(&self.gpu, mem)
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
        self.gpu.anillo(motor)
    }
}

impl Grafica for Motores {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        self.gpu.anillo(motor)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        self.gpu.espacio_nuevo()
    }

    fn fallo_de(&self, vmid: u32) -> Option<String> {
        // Primero lo que la gráfica ya registró y todavía no se atendió.
        self.interrupcion();
        let mut fallos = self.fallos.borrow_mut();
        let i = fallos.iter().position(|f| f.vmid == vmid)?;
        Some(fallos.remove(i).texto())
    }

    fn reiniciar(&self, motor: Motor) -> R<Vec<Motor>> {
        let hecho = self.gpu.recuperar(motor)?;
        self.avisos.borrow_mut().push(hecho);
        // Gráficos y cómputo comparten el motor y caen juntos.
        Ok(match motor {
            Motor::Copias => alloc::vec![Motor::Copias],
            Motor::Graficos | Motor::Computo => alloc::vec![Motor::Graficos, Motor::Computo],
        })
    }
}

/// Lo que se dice cuando falta una parte que no arrancó.
pub fn falta(que: &str) -> Falla {
    Falla::nueva(alloc::format!("{} no está en marcha (ver el informe)", que))
}
