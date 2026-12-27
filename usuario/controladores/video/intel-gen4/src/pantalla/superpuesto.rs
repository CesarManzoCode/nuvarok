//! El plano superpuesto de cada tubería: otra imagen encima del principal, en
//! su rectángulo (un video, por ejemplo).
//!
//! | Generación | Registros | Escala |
//! |---|---|---|
//! | G45, Ironlake, Sandy Bridge | `DVS*` | sí |
//! | Ivy Bridge | `SPR*` | sí |
//! | Haswell, Broadwell | `SPR*` | no |
//! | Valleyview, Cherryview | `SP*` (el primero de la tubería) | no |
//!
//! El i965 original no tiene (su *overlay* de video es otra cosa).

use alloc::format;

use controlador::Fallo;
use controlador::familias::video::tipos::{EnPantalla, Formato};

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::color;

const CONTROL: usize = 0x00;
const LINEAL: usize = 0x04;
const PASO: usize = 0x08;
const POSICION: usize = 0x0c;
const TAMANO: usize = 0x10;
const SUPERFICIE: usize = 0x1c;
const DESPLAZAMIENTO: usize = 0x24;
/// El escalador, desde el control.
const ESCALA: usize = 0x84;

const ENCENDIDO: u32 = 1 << 31;
const CON_GAMA: u32 = 1 << 30;
const ORDEN_INVERTIDO: u32 = 1 << 20;
const SIN_ADELANTO: u32 = 1 << 14;
/// En `SPR*`, sin la gama propia del plano.
const SIN_GAMA_PROPIA: u32 = 1 << 13;

#[derive(Clone, Copy, Debug)]
pub struct Superpuesto {
    pub bufer: u32,
    pub direccion: u64,
    pub paso: u32,
    pub formato: Formato,
    /// Lo que se toma de la superficie.
    pub origen: (u32, u32),
    pub fuente: (u32, u32),
    pub destino: EnPantalla,
}

pub fn hay(chip: &Chip) -> bool {
    chip.plataforma != Plataforma::I965
}

fn escala(chip: &Chip) -> bool {
    matches!(chip.plataforma, Plataforma::G4x | Plataforma::Ironlake | Plataforma::SandyBridge | Plataforma::IvyBridge)
}

fn base(chip: &Chip, t: usize) -> usize {
    match chip.plataforma {
        Plataforma::G4x | Plataforma::Ironlake | Plataforma::SandyBridge => 0x7_2180 + 0x1000 * t,
        Plataforma::Valleyview | Plataforma::Cherryview => 0x7_2180 + 0x200 * t,
        _ => 0x7_0280 + 0x1000 * t,
    }
}

fn control(chip: &Chip, formato: Formato) -> Result<u32, Fallo> {
    let no = || Fallo::no_soportado(&format!("{:?} en el plano superpuesto", formato));
    let v = match chip.plataforma {
        Plataforma::Valleyview | Plataforma::Cherryview => match formato {
            Formato::Xrgb8888 | Formato::Argb8888 => 6 << 26,
            Formato::Xbgr8888 => 14 << 26,
            _ => return Err(no()),
        },
        Plataforma::G4x | Plataforma::Ironlake | Plataforma::SandyBridge => {
            SIN_ADELANTO
                | match formato {
                    Formato::Xrgb8888 | Formato::Argb8888 => 2 << 25,
                    Formato::Xbgr8888 => 2 << 25 | ORDEN_INVERTIDO,
                    Formato::Xrgb2101010 => 1 << 25,
                    _ => return Err(no()),
                }
        }
        _ => {
            SIN_GAMA_PROPIA
                | if chip.plataforma == Plataforma::IvyBridge { SIN_ADELANTO } else { 0 }
                | match formato {
                    Formato::Xrgb8888 | Formato::Argb8888 => 2 << 25,
                    Formato::Xbgr8888 => 2 << 25 | ORDEN_INVERTIDO,
                    Formato::Xrgb2101010 => 1 << 25,
                    _ => return Err(no()),
                }
        }
    };
    Ok(v | ENCENDIDO | CON_GAMA)
}

/// Lo que queda de un eje al recortar contra la pantalla: (en la pantalla,
/// ancho allí, comienzo en el origen, ancho en el origen).
fn recortar(destino: i32, ancho: u32, pantalla: u32, origen: u32, fuente: u32) -> Option<(u32, u32, u32, u32)> {
    let desde = i64::from(destino).max(0);
    let hasta = (i64::from(destino) + i64::from(ancho)).min(i64::from(pantalla));
    if hasta <= desde || ancho == 0 {
        return None;
    }
    let en_origen = |d: i64| d * i64::from(fuente) / i64::from(ancho);
    let a = origen + en_origen(desde - i64::from(destino)) as u32;
    let n = en_origen(hasta - desde) as u32;
    Some((desde as u32, (hasta - desde) as u32, a, n))
}

/// Si se puede mostrar así: formato y escala.
pub fn comprobar(chip: &Chip, s: &Superpuesto) -> Result<(), Fallo> {
    if !hay(chip) {
        return Err(Fallo::no_soportado("el plano superpuesto en el i965"));
    }
    control(chip, s.formato)?;
    let d = s.destino;
    if (d.ancho, d.alto) != s.fuente {
        if !escala(chip) {
            return Err(Fallo::no_soportado("escalar el plano superpuesto en esta gráfica"));
        }
        let (w, h) = s.fuente;
        if w > 2048 || h > 2048 || u64::from(w) > 16 * u64::from(d.ancho) || u64::from(h) > 16 * u64::from(d.alto) {
            return Err(Fallo::no_soportado(&format!("escalar {}×{} a {}×{}", w, h, d.ancho, d.alto)));
        }
    }
    Ok(())
}

pub fn apagar(chip: &Chip, regs: &Mmio, t: usize) {
    if !hay(chip) {
        return;
    }
    let b = base(chip, t);
    regs.escribir(b + CONTROL, 0);
    if escala(chip) {
        regs.escribir(b + ESCALA, 0);
    }
    regs.escribir(b + SUPERFICIE, 0);
    regs.asentar(b + SUPERFICIE);
}

/// Desde Ironlake: hace que el plano superpuesto pase por la matriz de color.
pub fn con_matriz(chip: &Chip, regs: &Mmio, t: usize) {
    let b = base(chip, t);
    let control = regs.leer(b + CONTROL);
    if control & 1 << 31 != 0 {
        regs.escribir(b + CONTROL, control | color::PLANO_CON_MATRIZ);
        let superficie = regs.leer(b + SUPERFICIE);
        regs.escribir(b + SUPERFICIE, superficie);
    }
}

/// Lo pone en la tubería `t`, recortado contra la pantalla de `tam`. Entra en el
/// próximo blanqueo.
pub fn mostrar(chip: &Chip, regs: &Mmio, t: usize, s: &Superpuesto, tam: (u32, u32)) -> Result<(), Fallo> {
    comprobar(chip, s)?;
    let d = s.destino;
    let (Some((x, ancho, ox, oancho)), Some((y, alto, oy, oalto))) =
        (recortar(d.x, d.ancho, tam.0, s.origen.0, s.fuente.0), recortar(d.y, d.alto, tam.1, s.origen.1, s.fuente.1))
    else {
        apagar(chip, regs, t);
        return Ok(());
    };
    // Los planos no aceptan menos de unos pocos píxeles.
    if ancho < 8 || alto < 8 || oancho < 8 || oalto < 8 {
        apagar(chip, regs, t);
        return Ok(());
    }
    let direccion = u32::try_from(s.direccion)
        .map_err(|_| Fallo::protocolo(format!("la superficie está en {:#x}, por encima de 4 GiB", s.direccion)))?;
    let escalado = (ancho, alto) != (oancho, oalto);
    let b = base(chip, t);
    regs.escribir(b + PASO, s.paso);
    regs.escribir(b + POSICION, y << 16 | x);
    if matches!(chip.plataforma, Plataforma::Haswell | Plataforma::Broadwell) {
        regs.escribir(b + DESPLAZAMIENTO, oy << 16 | ox);
    } else {
        let lineal = oy.saturating_mul(s.paso).saturating_add(ox.saturating_mul(s.formato.bytes()));
        regs.escribir(b + LINEAL, lineal);
        regs.escribir(b + DESPLAZAMIENTO, oy << 16 | ox);
    }
    // Sin escalar el tamaño es el del origen; escalando, el de la pantalla.
    let (w, h) = if escalado { (ancho, alto) } else { (oancho, oalto) };
    regs.escribir(b + TAMANO, (h - 1) << 16 | (w - 1));
    if escala(chip) {
        let v = if escalado { 1 << 31 | (oancho - 1) << 16 | (oalto - 1) } else { 0 };
        regs.escribir(b + ESCALA, v);
    }
    regs.escribir(b + CONTROL, control(chip, s.formato)?);
    regs.escribir(b + SUPERFICIE, direccion);
    regs.asentar(b + SUPERFICIE);
    Ok(())
}
