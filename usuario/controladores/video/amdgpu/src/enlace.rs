//! El punto de unión con las partes de la pantalla y del motor gráfico: lo
//! que `controlador_video` les pide y en qué forma.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::gfx::v9::aceleracion::Anillos;
use controlador::familias::video::{EnPantalla, EstadoConector, FormaCursor, TipoConector, Zona2d};

use crate::atom::{Atom, TipoConector as TipoAtom};
use crate::gfx::v9::dibujo::Grafica;
use pantalla::edid::Edid;
use crate::gpu::Gpu;
use crate::interfaz::{Anillo, EspacioGpu, Falla, MemoriaVideo, Modo, Motor, R, Registros, Superficie};
use crate::dcn::v2_1::{Cuadro as Recorte, Curva, ImagenCursor, MotorPantalla, Plano, SalidaActiva};

/// Lo más que se espera un cuadro: más que el período del modo más lento.
const PLAZO_CUADRO_US: u64 = 100_000;

fn tipo(t: TipoAtom) -> TipoConector {
    match t {
        TipoAtom::Hdmi => TipoConector::Hdmi,
        TipoAtom::DisplayPort => TipoConector::DisplayPort,
        TipoAtom::UsbC => TipoConector::UsbC,
        TipoAtom::DviI | TipoAtom::DviD => TipoConector::Dvi,
        TipoAtom::Lvds => TipoConector::Lvds,
        TipoAtom::Edp => TipoConector::Edp,
        TipoAtom::Vga => TipoConector::Vga,
        TipoAtom::Otro(_) => TipoConector::Otro,
    }
}

pub struct Pantalla(MotorPantalla);

impl Pantalla {
    pub fn tomar(regs: &dyn Registros, atom: &mut Atom) -> R<Pantalla> {
        Ok(Pantalla(MotorPantalla::tomar(regs, atom)?))
    }

    pub fn conectores(&self, regs: &dyn Registros) -> Vec<EstadoConector> {
        self.0
            .conectores(regs)
            .iter()
            .map(|c| EstadoConector { id: c.conector as u32, tipo: tipo(c.tipo), conectado: c.presente, rama: None, brillo: false })
            .collect()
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

    /// Las salidas encendidas ahora (las del firmware o las de los modos fijados).
    pub fn salidas(&self) -> Vec<SalidaActiva> {
        self.0.salidas()
    }

    pub fn salidas_maximas(&self) -> usize {
        self.0.salidas_maximas()
    }

    pub fn imagen_de(&self, salida: &SalidaActiva) -> Option<Superficie> {
        self.0.imagen_de(salida)
    }

    pub fn modo_de(&self, salida: &SalidaActiva) -> R<Modo> {
        self.0.modo_de(salida)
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

    /// Pone una superficie encima de la imagen, o quita el segundo plano.
    pub fn plano(&mut self, regs: &dyn Registros, salida: &SalidaActiva, plano: Option<(&Superficie, Zona2d, EnPantalla, u8)>) -> R<()> {
        let plano = plano.map(|(s, z, d, alfa)| Plano {
            superficie: *s,
            origen: Recorte { x: z.x, y: z.y, ancho: z.ancho, alto: z.alto },
            x: d.x,
            y: d.y,
            ancho: d.ancho,
            alto: d.alto,
            alfa,
        });
        self.0.plano(regs, salida, plano.as_ref())
    }

    /// La imagen del cursor (ARGB, de 64, 128 o 256 puntos de paso) y el punto
    /// que señala; `None` lo quita.
    pub fn cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, forma: Option<(&Superficie, &FormaCursor)>) -> R<()> {
        let imagen = forma
            .map(|(s, f)| ImagenCursor { direccion: s.direccion, ancho: s.ancho, alto: s.alto, paso: s.paso / 4, punta: f.punta });
        self.0.cursor(regs, salida, imagen.as_ref())
    }

    pub fn mover_cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, x: i32, y: i32) -> R<()> {
        self.0.mover_cursor(regs, salida, x, y)
    }

    pub fn gama(&mut self, regs: &dyn Registros, salida: &SalidaActiva, curva: Option<&Curva>) -> R<()> {
        self.0.gama(regs, salida, curva)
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
        crate::dcn::v2_1::probar(regs, atom, &mut self.0, mem)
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
