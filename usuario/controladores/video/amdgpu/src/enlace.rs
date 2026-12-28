//! El punto de unión con las partes de la pantalla y del motor gráfico: lo
//! que `controlador_video` les pide y en qué forma.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::gfx::v9::aceleracion::Anillos;
use controlador::familias::video::{Codificacion, EnPantalla, EstadoConector, FormaCursor, TipoConector, Zona2d};

use crate::atom::{Atom, TipoConector as TipoAtom};
use crate::gfx::v9::dibujo::{Forma, Grafica};
use pantalla::edid::Edid;
use crate::interfaz::{Anillo, EspacioGpu, Falla, MemoriaVideo, Modo, Motor, R, Registros, Superficie};
use crate::dcn::v2_1::firmware::LADO_CURSOR as LADO_FIRMWARE;
use crate::dcn::v2_1::{Colores, Cuadro as Recorte, Curva, ImagenCursor, MotorPantalla, Novedad, Plano, SalidaActiva};
use crate::motor::motores::Motores;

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

/// El motor de pantalla y si solo se usa la señal que dejó el firmware (cuando
/// el BIOS no trae las órdenes que se conocen o la pantalla no se deja tomar
/// entera). Lo último es el lado máximo del puntero, si lo dibuja la gráfica.
pub struct Pantalla(MotorPantalla, bool, Option<u32>);

impl Pantalla {
    pub fn tomar(regs: &dyn Registros, atom: &mut Atom) -> R<Pantalla> {
        Ok(Pantalla(MotorPantalla::tomar(regs, atom)?, false, Some(MotorPantalla::cursor_maximo(regs))))
    }

    /// Con la señal que dejó el firmware, sin poder cambiarla.
    pub fn tomar_del_firmware(regs: &dyn Registros, atom: &mut Atom) -> R<Pantalla> {
        let motor = MotorPantalla::tomar_del_firmware(regs, atom)?;
        let cursor = motor.admite_cursor().then_some(LADO_FIRMWARE);
        Ok(Pantalla(motor, true, cursor))
    }

    /// Para las demás gráficas: con el motor entero si su BIOS lo permite; si
    /// no, con la señal del firmware, y entonces dice por qué.
    pub fn tomar_general(regs: &dyn Registros, atom: &mut Atom) -> R<(Pantalla, Option<Falla>)> {
        // La DCE 12 no tiene otra forma de poner sus tiempos y su reloj.
        let tiempos = regs.generacion().version.0 == 12;
        match atom.enciende_pantallas(tiempos).and_then(|()| Pantalla::tomar(regs, atom)) {
            Ok(p) => Ok((p, None)),
            Err(motivo) => Ok((Pantalla::tomar_del_firmware(regs, atom)?, Some(motivo))),
        }
    }

    /// Lado máximo del puntero, si lo dibuja la gráfica.
    pub fn lado_cursor(&self) -> Option<u32> {
        self.2
    }

    /// Solo se usa la señal del firmware: sin otros modos, planos, curva de
    /// color ni sonido.
    pub fn solo_firmware(&self) -> bool {
        self.1
    }

    /// El modo de un conector que solo admite el que ya tiene.
    pub fn modo_unico(&self, conector: usize) -> Option<Modo> {
        self.0.modo_de_conector(conector).filter(|_| self.1)
    }

    fn entera(&self, que: &str) -> R<()> {
        if self.1 { Err(Falla::nueva(alloc::format!("no soportado en esta generación: {}", que))) } else { Ok(()) }
    }

    pub fn conectores(&self, regs: &dyn Registros) -> Vec<EstadoConector> {
        self.0
            .conectores(regs)
            .iter()
            .map(|c| EstadoConector { id: c.conector as u32, tipo: tipo(c.tipo), conectado: c.presente, rama: c.rama.as_ref().map(|r| (r.0 as u32, r.1.clone())), brillo: !self.1 && c.tipo == TipoAtom::Edp })
            .collect()
    }

    /// Busca concentradores con varios monitores y sigue sus cambios.
    pub fn mirar_redes(&mut self, regs: &dyn Registros, atom: &mut Atom) -> Novedad {
        if self.1 { Novedad::default() } else { self.0.mirar_redes(regs, atom) }
    }

    pub fn leer_edid(&self, regs: &dyn Registros, conector: usize) -> R<Vec<u8>> {
        self.0.leer_edid(regs, conector)
    }

    /// Brillo de un panel fijo, de 0 a 65535.
    pub fn brillo(&self, regs: &dyn Registros, conector: usize) -> R<u16> {
        self.entera("el brillo")?;
        self.0.brillo(regs, conector)
    }

    pub fn fijar_brillo(&self, regs: &dyn Registros, conector: usize, brillo: u16) -> R<()> {
        self.entera("el brillo")?;
        self.0.fijar_brillo(regs, conector, brillo)
    }

    /// Habla con el monitor por su I²C; `direccion` es de 7 bits.
    pub fn i2c(&self, regs: &dyn Registros, conector: usize, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> R<()> {
        self.0.i2c_monitor(regs, conector, direccion, escribir, leer)
    }

    pub fn estado_actual(&self) -> Option<(Modo, Superficie)> {
        self.0.estado_actual()
    }

    pub fn modo_actual(&self) -> Option<Modo> {
        self.0.modo_actual()
    }

    /// Enciende de nuevo la salida si no se ve nada en ella; dice qué hizo.
    pub fn asegurar_imagen(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<Option<String>> {
        if self.1 {
            // Encender de nuevo pide manejar la señal entera: solo se comprueba.
            return self.0.comprobar_firmware(regs).map(|_| None);
        }
        self.0.asegurar_imagen(regs, atom)
    }

    /// Las salidas encendidas ahora (las del firmware o las de los modos fijados).
    pub fn salidas(&self) -> Vec<SalidaActiva> {
        self.0.salidas()
    }

    pub fn salidas_maximas(&self, regs: &dyn Registros) -> usize {
        self.0.salidas_maximas(regs)
    }

    pub fn planos_maximos(&self, regs: &dyn Registros) -> usize {
        self.0.planos_maximos(regs)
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
        colores: &Colores,
    ) -> R<SalidaActiva> {
        if self.1 {
            let salida = self.0.salida_con_modo(conector, modo)?;
            self.cambiar_superficie(regs, &salida, superficie, true, true)?;
            return Ok(salida);
        }
        self.0.fijar_modo(regs, atom, conector, modo, superficie, monitor, colores)
    }

    /// Si `fijar_modo` con esto podría hacerse, sin tocar la pantalla.
    pub fn revisar_modo(&self, regs: &dyn Registros, conector: usize, modo: &Modo, monitor: &Edid, colores: &Colores) -> R<()> {
        if self.1 {
            let rgb = matches!(colores.codificacion, Codificacion::Automatica | Codificacion::Rgb);
            return if rgb && colores.bits <= 8 && *colores == (Colores { bits: colores.bits, codificacion: colores.codificacion, ..Colores::default() }) {
                Ok(())
            } else {
                self.entera("más de 8 bits por color, HDR, YCbCr u otra colorimetría")
            };
        }
        self.0.revisar_modo(regs, conector, modo, monitor, colores)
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

    /// Cambia la superficie, en el blanqueo con `en_vsync`; con `esperar`
    /// vuelve cuando ya está en pantalla.
    pub fn cambiar_superficie(&mut self, regs: &dyn Registros, salida: &SalidaActiva, s: &Superficie, en_vsync: bool, esperar: bool) -> R<()> {
        if self.1 {
            self.0.mostrar(regs, salida, s, en_vsync)?;
        } else {
            self.0.cambiar_superficie(regs, salida, s, en_vsync)?;
        }
        if esperar {
            self.esperar_vsync(regs, salida)?;
            self.terminar_cambio(regs, salida)?;
        }
        Ok(())
    }

    /// El último cambio de superficie todavía no se ve.
    pub fn cambio_pendiente(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<bool> {
        self.0.cambio_pendiente(regs, salida)
    }

    /// Una superficie así entra con solo cambiar la dirección.
    pub fn misma_forma(&self, salida: &SalidaActiva, s: &Superficie) -> R<bool> {
        self.0.misma_forma(salida, s)
    }

    /// Pone una superficie encima de la imagen, en su nivel, o quita ese plano.
    pub fn plano(&mut self, regs: &dyn Registros, salida: &SalidaActiva, nivel: u8, plano: Option<(&Superficie, Zona2d, EnPantalla, u8, bool)>) -> R<()> {
        if plano.is_none() && self.1 {
            return Ok(());
        }
        self.entera("un plano superpuesto")?;
        let plano = plano.map(|(s, z, d, alfa, recta)| Plano {
            superficie: *s,
            origen: Recorte { x: z.x, y: z.y, ancho: z.ancho, alto: z.alto },
            x: d.x,
            y: d.y,
            ancho: d.ancho,
            alto: d.alto,
            alfa,
            recta,
        });
        self.0.plano(regs, salida, nivel, plano.as_ref())
    }

    /// La imagen del cursor (ARGB, de 64, 128 o 256 puntos de paso) y el punto
    /// que señala; `None` lo quita.
    pub fn cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, forma: Option<(&Superficie, &FormaCursor)>) -> R<()> {
        if forma.is_none() && self.2.is_none() {
            return Ok(());
        }
        if self.1 && self.2.is_none() {
            self.entera("el puntero por hardware")?;
        }
        let imagen = forma
            .map(|(s, f)| ImagenCursor { direccion: s.direccion, ancho: s.ancho, alto: s.alto, paso: s.paso / 4, punta: f.punta });
        if self.1 {
            return self.0.cursor_del_firmware(regs, salida, imagen.as_ref());
        }
        self.0.cursor(regs, salida, imagen.as_ref())
    }

    pub fn mover_cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, x: i32, y: i32) -> R<()> {
        self.0.mover_cursor(regs, salida, x, y)
    }

    pub fn gama(&mut self, regs: &dyn Registros, salida: &SalidaActiva, curva: Option<&Curva>) -> R<()> {
        if curva.is_none() && self.1 {
            return Ok(());
        }
        self.entera("la curva de color")?;
        self.0.gama(regs, salida, curva)
    }

    pub fn matriz(&mut self, regs: &dyn Registros, salida: &SalidaActiva, matriz: Option<&[i64; 9]>) -> R<()> {
        if matriz.is_none() && self.1 {
            return Ok(());
        }
        self.entera("la matriz de color")?;
        self.0.matriz(regs, salida, matriz)
    }

    pub fn admite_variable(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        self.entera("la frecuencia variable")?;
        self.0.admite_variable(regs, salida)
    }

    pub fn variable(&mut self, regs: &dyn Registros, salida: &SalidaActiva, si: bool) -> R<()> {
        if !si && self.1 {
            return Ok(());
        }
        self.entera("la frecuencia variable")?;
        self.0.variable(regs, salida, si)
    }

    /// Pide o deja de pedir una interrupción cuando cambia lo enchufado.
    pub fn avisar_conectores(&self, regs: &dyn Registros, si: bool) {
        if !self.1 {
            self.0.avisar_conectores(regs, si);
        }
    }

    /// Si cambió lo enchufado, y qué conectores llaman.
    pub fn atender_conectores(&self, regs: &dyn Registros) -> (bool, Vec<usize>) {
        if self.1 { (false, Vec::new()) } else { self.0.atender_conectores(regs) }
    }

    /// Atiende a un monitor DisplayPort que llama; dice qué hizo.
    pub fn atender_llamada(&mut self, regs: &dyn Registros, atom: &mut Atom, conector: usize) -> R<Option<String>> {
        self.0.atender_llamada(regs, atom, conector)
    }

    pub fn esperar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        self.0.esperar_vsync(regs, salida, PLAZO_CUADRO_US)
    }

    /// Pide o deja de pedir una interrupción por cuadro.
    pub fn avisar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva, si: bool) -> R<()> {
        if self.1 {
            return if si { self.entera("el aviso de cada cuadro") } else { Ok(()) };
        }
        self.0.avisar_vsync(regs, salida, si)
    }

    /// Atiende una interrupción de pantalla: las salidas que empezaron un
    /// blanqueo.
    pub fn atender_vsync(&self, regs: &dyn Registros) -> Vec<SalidaActiva> {
        self.0.atender_vsync(regs)
    }

    pub fn apagar(&mut self, regs: &dyn Registros, atom: &mut Atom, salida: &SalidaActiva) -> R<()> {
        self.entera("apagar una pantalla")?;
        self.0.apagar(regs, atom, salida)
    }

    /// Tras perder la energía: lo del firmware si volvió a encender, o la
    /// pantalla preparada y encendida de nuevo desde aquí.
    pub fn despertar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<()> {
        self.0.despertar(regs, atom)
    }

    pub fn restaurar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<()> {
        if self.1 {
            return self.0.devolver(regs);
        }
        self.0.restaurar(regs, atom)
    }

    pub fn informe(&self, regs: &dyn Registros) -> String {
        self.0.informe(regs)
    }

    pub fn probar(&mut self, regs: &dyn Registros, atom: &mut Atom, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
        if self.1 {
            return alloc::vec![(String::from("salidas del firmware"), self.0.comprobar_firmware(regs))];
        }
        crate::dcn::v2_1::probar(regs, atom, &mut self.0, mem)
    }
}

/// La gráfica como la ve `dibujo`, anotando si recuperó un motor: lo que la
/// aceleración tuviera pendiente en él se perdió.
pub struct Vigilada<'a> {
    pub gpu: &'a Motores,
    pub recuperado: &'a Cell<bool>,
}

impl Grafica for Vigilada<'_> {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        Grafica::anillo(self.gpu, motor)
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

    fn forma(&self) -> R<Forma> {
        self.gpu.forma()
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
