//! Un panel fijo (eDP): cuándo se le da energía y luz, y su brillo, por el
//! canal AUX si el panel lo lleva así o por la pata PWM de la gráfica.

use core::cell::Cell;

use pantalla::canal_aux::{Aux, Contestacion};
use pantalla::panel::Brillo;

use super::conector::Conexion;
use super::registros::*;
use crate::atom::{AccionTransmisor, Atom, ModoSenal, Transmisor};
use crate::interfaz::R;
use controlador::{Causa, Fallo};

/// Lo que un panel tiene que pasar sin energía antes de volver a tenerla.
const DESCANSO_MS: u64 = 500;
/// Lo que tarda como mucho en decir que ya está.
const PLAZO_LISTO_MS: u64 = 300;
/// Lo que tarda como mucho en tener imagen, con el enlace ya entrenado.
const PLAZO_IMAGEN_US: u64 = 50_000;

/// Lo que se sabe del panel entre un encendido y otro.
#[derive(Default)]
pub struct Panel {
    /// Cuándo se le quitó la energía.
    apagado_ns: Cell<Option<u64>>,
    /// Por AUX, si se lleva así; el primer `Option` dice si ya se preguntó.
    por_aux: Cell<Option<Option<Brillo>>>,
    /// El último brillo pedido.
    brillo: Cell<Option<u16>>,
}

/// El canal AUX de un conector, para las piezas comunes.
pub struct Canal<'a>(pub Puerto<'a>, pub &'a Conexion);

impl Aux for Canal<'_> {
    fn transaccion(&mut self, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        // Al escribir, la respuesta puede traer cuántos aceptó.
        let pedidos = leer.len().max(usize::from(!escribir.is_empty()));
        let (codigo, datos) = self.1.aux_sola(self.0, orden, direccion, escribir, pedidos).map_err(|f| Fallo::nuevo(Causa::PlazoVencido, f.texto))?;
        if !escribir.is_empty() {
            let bytes = datos.first().map_or(escribir.len(), |&n| usize::from(n).min(escribir.len()));
            return Ok(Contestacion { codigo, bytes });
        }
        let bytes = datos.len().min(leer.len());
        leer[..bytes].copy_from_slice(&datos[..bytes]);
        Ok(Contestacion { codigo, bytes })
    }
}

pub(super) fn fallo(f: Fallo) -> crate::interfaz::Falla {
    falla!("{}", f)
}

fn mandar(p: Puerto, atom: &mut Atom, c: &Conexion, accion: AccionTransmisor) -> R<()> {
    atom.transmisor(
        p.regs,
        &Transmisor {
            phy: c.fisico as u8,
            accion,
            modo_o_ajuste: ModoSenal::Dp as u8,
            carriles: 4,
            reloj_simbolo_khz: 0,
            hpd: c.presencia.map_or(0, |h| h as u8 + 1),
            digs: 0,
            conector: c.objeto,
            hpo: 0,
        },
    )
}

/// Esta versión tiene la secuencia y la pata de brillo donde se conocen.
fn con_registros(p: Puerto) -> bool {
    p.g.version != (3, 0, 1)
}

/// El panel tiene energía, según la secuencia o por orden directa.
pub fn con_energia(p: Puerto) -> bool {
    if !con_registros(p) {
        return true;
    }
    let (control, estado) = (p.l(PATA_SECUENCIA), p.l(PATA_SECUENCIA + 1));
    estado & 1 != 0 || control & 3 << 16 == 3 << 16
}

fn con_luz(p: Puerto) -> bool {
    let control = p.l(PATA_SECUENCIA);
    if control & 1 << 25 != 0 { control & 1 << 24 != 0 } else { control & 1 << 4 != 0 }
}

impl Panel {
    /// Da energía al panel, si no la tenía, y espera a que diga que está.
    pub fn encender(&self, p: Puerto, atom: &mut Atom, c: &Conexion) -> R<()> {
        if con_energia(p) {
            return Ok(());
        }
        let desde = self.apagado_ns.take();
        let pasados = desde.map_or(0, |d| p.ahora_ns().saturating_sub(d) / 1_000_000);
        if pasados < DESCANSO_MS {
            p.dormir((DESCANSO_MS - pasados) * 1000);
        }
        mandar(p, atom, c, AccionTransmisor::DarEnergia)?;
        let mut pasado = 0;
        while !c.responde(p) {
            if pasado >= PLAZO_LISTO_MS {
                return Err(falla!("el panel no contesta {} ms después de darle energía: secuencia {:#x}, estado {:#x}", pasado, p.l(PATA_SECUENCIA), p.l(PATA_SECUENCIA + 1)));
            }
            p.dormir(10_000);
            pasado += 10;
        }
        Ok(())
    }

    /// Le quita la energía; la luz y el enlace ya se apagaron.
    pub fn apagar(&self, p: Puerto, atom: &mut Atom, c: &Conexion) -> R<()> {
        if !con_registros(p) || !con_energia(p) {
            return Ok(());
        }
        let r = mandar(p, atom, c, AccionTransmisor::QuitarEnergia);
        self.apagado_ns.set(Some(p.ahora_ns()));
        r
    }

    /// Enciende la luz cuando el panel ya recibe la imagen.
    pub fn alumbrar(&self, p: Puerto, atom: &mut Atom, c: &Conexion) -> R<()> {
        // Desde eDP 1.2 dice cuándo.
        if c.dpcd_leer(p, 0x700, 1).is_ok_and(|v| v[0] >= 1) {
            let mut pasado = 0;
            while pasado < PLAZO_IMAGEN_US && c.dpcd_leer(p, 0x205, 1).is_ok_and(|v| v[0] & 1 == 0) {
                p.pausa(500);
                pasado += 500;
            }
        }
        if !con_registros(p) || !con_luz(p) {
            mandar(p, atom, c, AccionTransmisor::EncenderLuz)?;
        }
        if let Some(b) = self.por_aux(p, c)? {
            let nivel = self.brillo.get().unwrap_or(u16::MAX);
            b.encender(&mut Canal(p, c), nivel).map_err(fallo)?;
        } else if let Some(nivel) = self.brillo.get() {
            fijar_pata(p, nivel)?;
        }
        Ok(())
    }

    pub fn oscurecer(&self, p: Puerto, atom: &mut Atom, c: &Conexion) -> R<()> {
        if let Ok(Some(b)) = self.por_aux(p, c) {
            // Al volver se le repone el que tenía.
            if self.brillo.get().is_none() {
                self.brillo.set(b.leer(&mut Canal(p, c)).ok());
            }
            b.apagar(&mut Canal(p, c)).map_err(fallo)?;
        }
        if con_registros(p) && !con_luz(p) {
            return Ok(());
        }
        mandar(p, atom, c, AccionTransmisor::ApagarLuz)
    }

    /// El brillo por AUX, si el panel lo lleva así. Uno que acepta las dos
    /// formas se queda en la que dejó el firmware.
    fn por_aux(&self, p: Puerto, c: &Conexion) -> R<Option<Brillo>> {
        if let Some(sabido) = self.por_aux.get() {
            return Ok(sabido);
        }
        let configuracion = c.dpcd_leer(p, 0xd, 1)?[0];
        let hay = Brillo::tomar(&mut Canal(p, c), configuracion).map_err(fallo)?;
        let pata_viva = con_registros(p) && p.l(BRILLO_CONTROL) >> 31 != 0;
        let en_aux = || c.dpcd_leer(p, 0x721, 1).is_ok_and(|v| v[0] & 3 == 2);
        let elegido = hay.filter(|_| !pata_viva || en_aux());
        self.por_aux.set(Some(elegido));
        Ok(elegido)
    }

    pub fn leer_brillo(&self, p: Puerto, c: &Conexion) -> R<u16> {
        match self.por_aux(p, c)? {
            Some(b) => b.leer(&mut Canal(p, c)).map_err(fallo),
            None => leer_pata(p),
        }
    }

    pub fn fijar_brillo(&self, p: Puerto, c: &Conexion, nivel: u16) -> R<()> {
        match self.por_aux(p, c)? {
            Some(b) => b.fijar(&mut Canal(p, c), nivel).map_err(fallo)?,
            None => fijar_pata(p, nivel)?,
        }
        self.brillo.set(Some(nivel));
        Ok(())
    }

    /// Se perdió la energía de la gráfica: lo que se preguntó hay que
    /// preguntarlo de nuevo, y el brillo se repone al encender.
    pub fn olvidar(&self) {
        self.por_aux.set(None);
        self.apagado_ns.set(None);
    }
}

/// El período de la pata y cuántos bits suyos cuentan.
fn periodo(p: Puerto) -> R<(u32, u32)> {
    if !con_registros(p) {
        return Err(falla!("no soportado: el brillo por la pata de la gráfica en esta generación"));
    }
    let v = p.l(BRILLO_PERIODO);
    let bits = match v >> 16 & 0xf {
        0 => 16,
        n => n,
    };
    let periodo = v & 0xffff & ((1 << bits) - 1);
    if periodo == 0 {
        // El firmware no la usó: 0xfa0 de 12 bits, encendida del todo.
        p.e(BRILLO_CONTROL, 0x8000_fa00);
        p.e(BRILLO_PERIODO, 0x000c_0fa0);
        return Ok((0xfa0, 12));
    }
    Ok((periodo, bits))
}

fn leer_pata(p: Puerto) -> R<u16> {
    let (periodo, bits) = periodo(p)?;
    let v = p.l(BRILLO_CONTROL);
    // Sin fracción solo cuentan los bits altos.
    let activo = if v & 1 << 30 != 0 { v & 0xffff } else { v & 0xffff & ((1 << bits) - 1) << (16 - bits) };
    let nivel = (u64::from(activo) << (1 + bits)) / u64::from(periodo);
    Ok((nivel.div_ceil(2)).min(u64::from(u16::MAX)) as u16)
}

fn fijar_pata(p: Puerto, nivel: u16) -> R<()> {
    let (periodo, bits) = periodo(p)?;
    // De 0 a 1.0 con 16 bits de fracción.
    let parte = u64::from(nivel) + u64::from(nivel >> 15);
    let activo = parte * u64::from(periodo);
    let v = (activo >> bits) + (activo >> (bits - 1) & 1);
    p.c(BRILLO_CERROJO, 1 << 31 | 1, 1 << 31 | 1);
    p.c(BRILLO_CONTROL, 1 << 31 | 0xffff, 1 << 31 | v.min(0xffff) as u32);
    p.c(BRILLO_CERROJO, 1, 0);
    p.espera("cambiar el brillo", BRILLO_CERROJO, 1 << 8, 0, 100_000).map(drop)
}
