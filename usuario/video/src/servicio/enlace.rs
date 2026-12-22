//! El punto de unión con las partes de la pantalla y del motor gráfico: lo
//! que el servicio les pide y en qué forma.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::aceleracion::Anillos;
use crate::atom::{Atom, TipoConector};
use crate::dibujo::Grafica;
use crate::edid::Edid;
use crate::gpu::Gpu;
use crate::interfaz::{Anillo, EspacioGpu, Falla, MemoriaVideo, Modo, Motor, R, Registros, Superficie};
use crate::pantalla::{Cuadro as Recorte, Curva, ImagenCursor, MotorPantalla, Plano, SalidaActiva};
use crate::protocolo::{CuerpoPlano, ENTRADAS_GAMA, tipo_conector};

/// Lo más que se espera un cuadro: más que el período del modo más lento.
const PLAZO_CUADRO_US: u64 = 100_000;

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

pub struct Pantalla(MotorPantalla);

impl Pantalla {
    pub fn tomar(regs: &dyn Registros, atom: &mut Atom) -> R<Pantalla> {
        Ok(Pantalla(MotorPantalla::tomar(regs, atom)?))
    }

    pub fn conectores(&self, regs: &dyn Registros) -> Vec<Conector> {
        self.0.conectores(regs).iter().map(|c| Conector { tipo: tipo(c.tipo), conectado: c.presente }).collect()
    }

    pub fn leer_edid(&self, regs: &dyn Registros, conector: usize) -> R<Vec<u8>> {
        self.0.leer_edid(regs, conector)
    }

    pub fn estado_actual(&self) -> Option<(Modo, Superficie)> {
        self.0.estado_actual()
    }

    pub fn modo_actual(&self) -> Option<Modo> {
        self.0.modo_actual()
    }

    /// Enciende de nuevo la salida si no se ve nada en ella; dice qué hizo.
    pub fn asegurar_imagen(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<Option<String>> {
        self.0.asegurar_imagen(regs, atom)
    }

    /// La salida encendida ahora (la del firmware o la del último modo fijado).
    pub fn salida_actual(&self) -> Option<SalidaActiva> {
        self.0.salidas().first().copied()
    }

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

    /// Espera a que el último cambio de superficie haya entrado: hasta
    /// entonces la anterior se sigue leyendo y no se puede soltar.
    pub fn terminar_cambio(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        if self.0.cambio_pendiente(regs, salida)? {
            self.esperar_vsync(regs, salida)?;
        }
        if self.0.cambio_pendiente(regs, salida)? {
            return Err(Falla::nueva("el cambio de superficie no entró en dos cuadros"));
        }
        Ok(())
    }

    /// Cambia la superficie; con `en_vsync` vuelve cuando ya está en pantalla.
    pub fn cambiar_superficie(&mut self, regs: &dyn Registros, salida: &SalidaActiva, s: &Superficie, en_vsync: bool) -> R<()> {
        self.0.cambiar_superficie(regs, salida, s, en_vsync)?;
        if en_vsync {
            self.esperar_vsync(regs, salida)?;
            self.terminar_cambio(regs, salida)?;
        }
        Ok(())
    }

    /// Pone la superficie entera encima de la imagen, o quita el segundo plano.
    pub fn plano(&mut self, regs: &dyn Registros, salida: &SalidaActiva, plano: Option<(&Superficie, &CuerpoPlano)>) -> R<()> {
        let plano = plano.map(|(s, c)| Plano {
            superficie: *s,
            origen: Recorte { x: 0, y: 0, ancho: s.ancho, alto: s.alto },
            x: c.x,
            y: c.y,
            ancho: c.ancho,
            alto: c.alto,
            alfa: c.alfa.min(255) as u8,
        });
        self.0.plano(regs, salida, plano.as_ref())
    }

    /// La imagen del cursor (ARGB, de 64, 128 o 256 puntos de paso) y el punto
    /// que señala; `None` lo quita.
    pub fn cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, forma: Option<(&Superficie, (u32, u32))>) -> R<()> {
        let imagen =
            forma.map(|(s, punta)| ImagenCursor { direccion: s.direccion, ancho: s.ancho, alto: s.alto, paso: s.paso / 4, punta });
        self.0.cursor(regs, salida, imagen.as_ref())
    }

    pub fn mover_cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, x: i32, y: i32) -> R<()> {
        self.0.mover_cursor(regs, salida, x, y)
    }

    pub fn gama(&mut self, regs: &dyn Registros, salida: &SalidaActiva, tabla: Option<&[[u16; 3]; ENTRADAS_GAMA]>) -> R<()> {
        let curva = tabla.map(|t| Curva {
            rojo: t.iter().map(|e| e[0]).collect(),
            verde: t.iter().map(|e| e[1]).collect(),
            azul: t.iter().map(|e| e[2]).collect(),
        });
        self.0.gama(regs, salida, curva.as_ref())
    }

    pub fn esperar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        self.0.esperar_vsync(regs, salida, PLAZO_CUADRO_US)
    }

    /// Pide o deja de pedir una interrupción por cuadro.
    pub fn avisar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva, si: bool) -> R<()> {
        self.0.avisar_vsync(regs, salida, si)
    }

    /// Atiende una interrupción de pantalla: las salidas que empezaron un
    /// blanqueo.
    pub fn atender_vsync(&self, regs: &dyn Registros) -> Vec<SalidaActiva> {
        self.0.atender_vsync(regs)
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

    pub fn probar(&mut self, regs: &dyn Registros, atom: &mut Atom, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
        crate::pantalla::probar(regs, atom, &mut self.0, mem)
    }
}

/// La gráfica como la ve `dibujo`, anotando si recuperó un motor: lo que la
/// aceleración tuviera pendiente en él se perdió.
pub struct Vigilada<'a> {
    pub gpu: &'a Gpu,
    pub recuperado: &'a Cell<bool>,
}

impl Grafica for Vigilada<'_> {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        self.gpu.anillo(motor)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        self.gpu.espacio_nuevo()
    }

    fn fallos_de(&self, vmid: u32) -> Vec<String> {
        Grafica::fallos_de(self.gpu, vmid)
    }

    fn recuperar(&self, motor: Motor) -> R<String> {
        self.recuperado.set(true);
        self.gpu.recuperar(motor)
    }
}

impl Anillos for Gpu {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        Gpu::anillo(self, motor)
    }
}

/// Sin motor gráfico la aceleración va toda por el procesador.
pub struct SinMotores;

impl Anillos for SinMotores {
    fn anillo(&self, _motor: Motor) -> Option<&dyn Anillo> {
        None
    }
}

/// Lo que se dice cuando falta una parte que no arrancó.
pub fn falta(que: &str) -> Falla {
    Falla::nueva(alloc::format!("{} no está en marcha (ver el informe)", que))
}
