//! El plano principal, el puntero, la gama y el ajustador de panel (el escalador
//! que estira una imagen menor que el panel).

use controlador::Fallo;
use controlador::familias::video::tipos::{Formato, Gama};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::color;

// Dentro del bloque de la tubería.
const DSPCNTR: usize = 0x180;
const DSPLINOFF: usize = 0x184;
const DSPSTRIDE: usize = 0x188;
const DSPPOS: usize = 0x18c;
const DSPSIZE: usize = 0x190;
const DSPSURF: usize = 0x19c;
const DSPTILEOFF: usize = 0x1a4;
/// En Haswell y Broadwell el desplazamiento (x, y) va aquí, haya mosaico o no.
const DSPOFFSET: usize = 0x1a4;

pub const ENCENDIDO: u32 = 1 << 31;
const CON_GAMA: u32 = 1 << 30;
const FORMATO: u32 = 0xf << 26;
const SIN_ADELANTO: u32 = 1 << 14;
pub const MOSAICO: u32 = 1 << 10;

// Dentro del bloque del puntero.
const CURCNTR: usize = 0x0;
const CURBASE: usize = 0x4;
const CURPOS: usize = 0x8;
const CURSOR_TUBERIA: u32 = 3 << 28;
const CURSOR_CON_GAMA: u32 = 1 << 26;
const CURSOR_SIN_ADELANTO: u32 = 1 << 14;

const PALETA: usize = 0xa000;
const PALETA_ILK: usize = 0x4_a000;
const GAMMA_MODE: usize = 0x4_a480;

const PFIT_CONTROL: usize = 0x6_1230;
const PF_CTL: usize = 0x6_8080;
const PF_WIN_POS: usize = 0x6_8070;
const PF_WIN_SZ: usize = 0x6_8074;
const PF_ENCENDER: u32 = 1 << 31;
const PF_FILTRO_3X3: u32 = 1 << 23;

#[derive(Clone, Copy, Debug)]
pub struct Plano {
    pub control: u32,
    pub paso: u32,
    /// Desplazamiento lineal (antes de Haswell).
    pub desplazamiento: u32,
    /// y en la mitad alta, x en la baja (Haswell y Broadwell).
    pub posicion: u32,
    pub base: u32,
}

fn con_offset(chip: &Chip) -> bool {
    matches!(chip.plataforma, Plataforma::Haswell | Plataforma::Broadwell)
}

pub fn leer(chip: &Chip, regs: &Mmio, t: usize) -> Plano {
    let b = chip.tuberia(t);
    Plano {
        control: regs.leer(b + DSPCNTR),
        paso: regs.leer(b + DSPSTRIDE),
        desplazamiento: if con_offset(chip) { 0 } else { regs.leer(b + DSPLINOFF) },
        posicion: if con_offset(chip) { regs.leer(b + DSPOFFSET) } else { 0 },
        base: regs.leer(b + DSPSURF) & !0xfff,
    }
}

/// Deja el plano como se leyó.
pub fn reponer(chip: &Chip, regs: &Mmio, t: usize, p: &Plano) {
    let b = chip.tuberia(t);
    regs.escribir(b + DSPSTRIDE, p.paso);
    if con_offset(chip) {
        regs.escribir(b + DSPOFFSET, p.posicion);
    } else {
        regs.escribir(b + DSPLINOFF, p.desplazamiento);
    }
    regs.escribir(b + DSPCNTR, p.control);
    // Escribir la superficie es lo que hace entrar el cambio.
    regs.escribir(b + DSPSURF, p.base);
    regs.asentar(b + DSPSURF);
}

pub fn formato_de(control: u32) -> Option<Formato> {
    Some(match (control & FORMATO) >> 26 {
        2 => Formato::C8,
        5 => Formato::Rgb565,
        6 => Formato::Xrgb8888,
        7 => Formato::Argb8888,
        8 => Formato::Xbgr2101010,
        10 => Formato::Xrgb2101010,
        14 => Formato::Xbgr8888,
        _ => return None,
    })
}

fn codigo(formato: Formato) -> Result<u32, Fallo> {
    Ok(match formato {
        Formato::Rgb565 => 5,
        Formato::Xrgb8888 => 6,
        // El plano principal no mezcla: el alfa se ignora.
        Formato::Argb8888 => 6,
        Formato::Xrgb2101010 => 10,
        Formato::Xbgr8888 => 14,
        _ => return Err(Fallo::no_soportado(&alloc::format!("{:?} en el plano principal", formato))),
    } << 26)
}

/// Muestra en el plano principal la superficie que empieza en `direccion`,
/// desde su píxel (`x`, `y`). Entra en el próximo blanqueo.
pub fn mostrar(
    chip: &Chip,
    regs: &Mmio,
    t: usize,
    direccion: u64,
    paso: u32,
    formato: Formato,
    (x, y): (u32, u32),
    (ancho, alto): (u32, u32),
) -> Result<(), Fallo> {
    let b = chip.tuberia(t);
    let base = u32::try_from(direccion)
        .map_err(|_| Fallo::protocolo(alloc::format!("la superficie está en {:#x}, por encima de 4 GiB", direccion)))?;
    let mut control = ENCENDIDO | CON_GAMA | codigo(formato)?;
    if chip.plataforma != Plataforma::I965 && !chip.atom() && chip.plataforma < Plataforma::Haswell {
        control |= SIN_ADELANTO;
    }
    // Antes de Ironlake el plano dice a qué tubería va.
    if chip.arquitectura() == Arquitectura::Gmch {
        control |= (t as u32) << 24;
    }
    let lineal = y.saturating_mul(paso).saturating_add(x.saturating_mul(formato.bytes()));
    regs.escribir(b + DSPSTRIDE, paso);
    if chip.plataforma == Plataforma::I965 {
        regs.escribir(b + DSPPOS, 0);
        regs.escribir(b + DSPSIZE, (alto - 1) << 16 | (ancho - 1));
    }
    if con_offset(chip) {
        regs.escribir(b + DSPOFFSET, y << 16 | x);
        regs.escribir(b + DSPCNTR, control);
        regs.escribir(b + DSPSURF, base);
    } else {
        regs.escribir(b + DSPLINOFF, lineal);
        regs.escribir(b + DSPTILEOFF, y << 16 | x);
        regs.escribir(b + DSPCNTR, control);
        regs.escribir(b + DSPSURF, base);
    }
    regs.asentar(b + DSPSURF);
    Ok(())
}

/// Desde Ironlake: hace que el plano principal y el puntero de la tubería pasen
/// por la matriz de color.
pub fn con_matriz(chip: &Chip, regs: &Mmio, t: usize) {
    let b = chip.tuberia(t);
    let control = regs.leer(b + DSPCNTR);
    if control & ENCENDIDO != 0 {
        regs.escribir(b + DSPCNTR, control | color::PLANO_CON_MATRIZ);
        let superficie = regs.leer(b + DSPSURF);
        regs.escribir(b + DSPSURF, superficie);
    }
    let c = chip.cursor(t);
    let control = regs.leer(c + CURCNTR);
    if control & 0x3f != 0 {
        regs.escribir(c + CURCNTR, control | color::PLANO_CON_MATRIZ);
        let base = regs.leer(c + CURBASE);
        regs.escribir(c + CURBASE, base);
    }
}

pub fn apagar(chip: &Chip, regs: &Mmio, t: usize) {
    let b = chip.tuberia(t);
    regs.cambiar(b + DSPCNTR, ENCENDIDO, 0);
    regs.escribir(b + DSPSURF, 0);
    regs.asentar(b + DSPSURF);
}

/// Los lados de puntero que tiene la plataforma.
pub fn lado_cursor(chip: &Chip) -> u32 {
    match chip.plataforma {
        Plataforma::I965 => 64,
        _ => 256,
    }
}

fn posicion(x: i32, y: i32) -> u32 {
    let parte = |v: i32| (v.unsigned_abs().min(0x7fff)) | if v < 0 { 1 << 15 } else { 0 };
    parte(y) << 16 | parte(x)
}

/// Pone el puntero de `lado` píxeles (64, 128 o 256) en (`x`, `y`).
pub fn poner_cursor(chip: &Chip, regs: &Mmio, t: usize, direccion: u64, lado: u32, x: i32, y: i32) -> Result<(), Fallo> {
    let modo = match lado {
        64 => 0x27,
        128 => 0x22,
        256 => 0x23,
        _ => return Err(Fallo::no_soportado(&alloc::format!("un puntero de {} píxeles", lado))),
    };
    let base = u32::try_from(direccion).map_err(|_| Fallo::protocolo("el puntero está por encima de 4 GiB"))?;
    let mut control = modo | CURSOR_CON_GAMA;
    if chip.arquitectura() == Arquitectura::Gmch {
        control |= ((t as u32) << 28) & CURSOR_TUBERIA;
    } else if chip.plataforma < Plataforma::Haswell {
        control |= CURSOR_SIN_ADELANTO;
    }
    let c = chip.cursor(t);
    regs.escribir(c + CURCNTR, control);
    regs.escribir(c + CURPOS, posicion(x, y));
    // La base es la que hace entrar el cambio.
    regs.escribir(c + CURBASE, base);
    regs.asentar(c + CURBASE);
    Ok(())
}

pub fn mover_cursor(chip: &Chip, regs: &Mmio, t: usize, x: i32, y: i32) {
    let c = chip.cursor(t);
    regs.escribir(c + CURPOS, posicion(x, y));
    let base = regs.leer(c + CURBASE);
    regs.escribir(c + CURBASE, base);
}

pub fn quitar_cursor(chip: &Chip, regs: &Mmio, t: usize) {
    let c = chip.cursor(t);
    regs.escribir(c + CURCNTR, 0);
    regs.escribir(c + CURBASE, 0);
    regs.asentar(c + CURBASE);
}

/// La tabla de gama de 256 entradas de 8 bits. `None` es la identidad.
pub fn gama(chip: &Chip, regs: &Mmio, t: usize, curva: Option<&Gama>) -> Result<(), Fallo> {
    if let Some(g) = curva
        && (g.rojo.len() != 256 || g.verde.len() != 256 || g.azul.len() != 256)
    {
        return Err(Fallo::nuevo(controlador::Causa::Argumento, "la gama va con 256 entradas por color"));
    }
    let base = if chip.arquitectura() == Arquitectura::Gmch {
        // Cherryview pone la tercera aparte.
        if t == 2 { 0xc000 } else { PALETA + 0x800 * t }
    } else {
        PALETA_ILK + 0x800 * t
    };
    for i in 0..256usize {
        let en = |v: Option<&[u16]>| v.and_then(|v| v.get(i)).map_or(i as u32, |&x| u32::from(x >> 8));
        let r = en(curva.map(|g| g.rojo.as_slice()));
        let v = en(curva.map(|g| g.verde.as_slice()));
        let a = en(curva.map(|g| g.azul.as_slice()));
        regs.escribir(base + 4 * i, r << 16 | v << 8 | a);
    }
    if chip.plataforma >= Plataforma::IvyBridge && chip.arquitectura() != Arquitectura::Gmch {
        regs.cambiar(GAMMA_MODE + 0x800 * t, 3, 0);
    }
    Ok(())
}

/// Lo que hay en el ajustador, para reponerlo.
#[derive(Clone, Copy, Debug)]
pub struct Ajuste {
    control: u32,
    posicion: u32,
    tamano: u32,
}

pub fn leer_ajuste(chip: &Chip, regs: &Mmio, t: usize) -> Ajuste {
    if chip.arquitectura() == Arquitectura::Gmch {
        Ajuste { control: regs.leer(PFIT_CONTROL), posicion: 0, tamano: 0 }
    } else {
        let paso = 0x800 * t;
        Ajuste {
            control: regs.leer(PF_CTL + paso),
            posicion: regs.leer(PF_WIN_POS + paso),
            tamano: regs.leer(PF_WIN_SZ + paso),
        }
    }
}

pub fn reponer_ajuste(chip: &Chip, regs: &Mmio, t: usize, a: &Ajuste) {
    if chip.arquitectura() == Arquitectura::Gmch {
        regs.escribir(PFIT_CONTROL, a.control);
    } else {
        let paso = 0x800 * t;
        regs.escribir(PF_CTL + paso, a.control);
        regs.escribir(PF_WIN_POS + paso, a.posicion);
        regs.escribir(PF_WIN_SZ + paso, a.tamano);
    }
}

/// Estira lo que entra a la tubería hasta `destino` (el tamaño de los tiempos).
/// Con `None` en `fuente` igual a `destino` lo apaga. En gen 4 y Valleyview solo
/// hay un ajustador y se escribe con la tubería apagada.
pub fn ajustar(chip: &Chip, regs: &Mmio, t: usize, fuente: (u32, u32), destino: (u32, u32)) {
    let igual = fuente == destino;
    if chip.arquitectura() == Arquitectura::Gmch {
        let actual = regs.leer(PFIT_CONTROL);
        // Si es de otra tubería, no se toca.
        if actual & PF_ENCENDER != 0 && (actual >> 29 & 3) as usize != t {
            return;
        }
        regs.escribir(PFIT_CONTROL, if igual { 0 } else { PF_ENCENDER | (t as u32) << 29 });
        return;
    }
    let paso = 0x800 * t;
    if igual {
        regs.escribir(PF_CTL + paso, 0);
        regs.escribir(PF_WIN_POS + paso, 0);
        regs.escribir(PF_WIN_SZ + paso, 0);
        return;
    }
    let tuberia = if matches!(chip.plataforma, Plataforma::IvyBridge | Plataforma::Haswell) { (t as u32) << 29 } else { 0 };
    regs.escribir(PF_CTL + paso, PF_ENCENDER | PF_FILTRO_3X3 | tuberia);
    regs.escribir(PF_WIN_POS + paso, 0);
    regs.escribir(PF_WIN_SZ + paso, destino.0 << 16 | destino.1);
}
