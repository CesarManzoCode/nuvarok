//! Lo que está encendido: qué tubería alimenta qué salida, con qué tiempos y
//! qué muestra. Solo lee.

use controlador::familias::video::tipos::{Formato, FormatoPixel, Modo, Superficie};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::conectores::{self, Clase, Salida};
use crate::pantalla::planos;
use crate::pantalla::tiempos;

const TRANS_EDP: usize = 0x6_f000;
const PIPECONF_EDP: usize = 0x7_f008;
pub const TRANS_DDI_FUNC_CTL: usize = 0x400;
const TRANS_DP_CTL: usize = 0xe_0300;

/// Una tubería en marcha.
#[derive(Clone, Copy, Debug)]
pub struct Tuberia {
    pub numero: usize,
    /// El bloque de tiempos que la maneja (puede ser el de eDP).
    pub transcodificador: usize,
    pub pipeconf: usize,
    pub modo: Modo,
    /// El tamaño de lo que entra a la tubería (antes de escalar).
    pub fuente: (u32, u32),
    /// Lo que muestra el plano principal, si se sabe describir.
    pub superficie: Option<Superficie>,
}

/// Si la tubería `t` está alimentada por el transcodificador eDP.
pub fn usa_edp(chip: &Chip, regs: &Mmio, t: usize) -> bool {
    if chip.arquitectura() != Arquitectura::Ddi {
        return false;
    }
    let v = regs.leer(TRANS_EDP + TRANS_DDI_FUNC_CTL);
    if v & 1 << 31 == 0 {
        return false;
    }
    let de = match v >> 12 & 7 {
        0 | 4 => 0,
        5 => 1,
        6 => 2,
        _ => return false,
    };
    de == t
}

pub fn leer(chip: &Chip, regs: &Mmio, t: usize) -> Option<Tuberia> {
    let edp = usa_edp(chip, regs, t);
    let (transcodificador, pipeconf) = if edp {
        (TRANS_EDP, PIPECONF_EDP)
    } else {
        (chip.transcodificador(t), chip.tuberia(t) + tiempos::PIPECONF)
    };
    if regs.leer(pipeconf) & tiempos::PIPECONF_ENCENDER == 0 {
        return None;
    }
    let mut modo = tiempos::leer(regs, transcodificador);
    // Con campos, al total vertical le falta lo que el chip añade.
    if regs.leer(pipeconf) & 7 << 21 != 0 {
        modo.entrelazado = true;
        modo.v_total += 1;
    }
    modo.reloj_khz = tiempos::medir_reloj(regs, chip, t, &modo).unwrap_or(0);
    let fuente = tiempos::fuente(regs, chip, t);
    Some(Tuberia { numero: t, transcodificador, pipeconf, modo, fuente, superficie: imagen(chip, regs, t, fuente) })
}

/// La superficie del plano principal, si es lineal y de un formato conocido.
fn imagen(chip: &Chip, regs: &Mmio, t: usize, fuente: (u32, u32)) -> Option<Superficie> {
    let p = planos::leer(chip, regs, t);
    if p.control & planos::ENCENDIDO == 0 || p.control & planos::MOSAICO != 0 {
        return None;
    }
    let formato = match planos::formato_de(p.control)? {
        Formato::Xrgb8888 => FormatoPixel::Xrgb8888,
        Formato::Argb8888 => FormatoPixel::Argb8888,
        Formato::Xrgb2101010 => FormatoPixel::Xrgb2101010,
        _ => return None,
    };
    let dentro = if chip.plataforma >= Plataforma::Haswell && chip.arquitectura() != Arquitectura::Gmch {
        u64::from(p.posicion >> 16) * u64::from(p.paso) + u64::from(p.posicion & 0xffff) * 4
    } else {
        u64::from(p.desplazamiento)
    };
    Some(Superficie {
        direccion: u64::from(p.base) + dentro,
        ancho: fuente.0,
        alto: fuente.1,
        paso: p.paso,
        formato,
    })
}

/// La tubería que alimenta esta salida, si está encendida.
pub fn tuberia_de(chip: &Chip, regs: &Mmio, s: &Salida) -> Option<usize> {
    let puesto = |r: usize| {
        let v = regs.leer(r);
        (v & 1 << 31 != 0).then_some(v)
    };
    match chip.arquitectura() {
        Arquitectura::Gmch => {
            let chv = chip.plataforma == Plataforma::Cherryview;
            match s.clase {
                Clase::Crt | Clase::Lvds | Clase::Sdvo => puesto(s.registro).map(|v| (v >> 30 & 1) as usize),
                _ => {
                    if s.dp
                        && let Some(v) = puesto(s.registro_dp)
                    {
                        return Some(if chv { (v >> 16 & 3) as usize } else { (v >> 30 & 1) as usize });
                    }
                    if s.tmds
                        && let Some(v) = puesto(s.registro)
                    {
                        return Some(if chv { (v >> 24 & 3) as usize } else { (v >> 30 & 1) as usize });
                    }
                    None
                }
            }
        }
        Arquitectura::Pch => {
            // Ibex Peak (Ironlake) usa un bit; Cougar y Panther Point, dos.
            let ibx = chip.plataforma == Plataforma::Ironlake;
            let de_pch = |v: u32| if ibx { (v >> 30 & 1) as usize } else { (v >> 29 & 3) as usize };
            match s.clase {
                Clase::Crt | Clase::Lvds | Clase::Sdvo => puesto(s.registro).map(de_pch),
                Clase::Edp => puesto(conectores::DP_A)
                    .map(|v| if chip.plataforma == Plataforma::IvyBridge { (v >> 29 & 3) as usize } else { (v >> 30 & 1) as usize }),
                Clase::Digital => {
                    if s.tmds
                        && let Some(v) = puesto(s.registro)
                    {
                        return Some(de_pch(v));
                    }
                    if s.dp
                        && let Some(v) = puesto(s.registro_dp)
                    {
                        if ibx {
                            return Some((v >> 30 & 1) as usize);
                        }
                        // En CPT la tubería la dice el transcodificador.
                        return (0..chip.tuberias()).find(|&t| {
                            let c = regs.leer(TRANS_DP_CTL + 0x1000 * t);
                            c & 1 << 31 != 0 && c >> 29 & 3 == u32::from(s.letra.saturating_sub(1))
                        });
                    }
                    None
                }
                // El MIPI DSI solo está en los Atom.
                Clase::Dsi => None,
            }
        }
        Arquitectura::Ddi => {
            if s.clase == Clase::Edp {
                return (0..chip.tuberias()).find(|&t| usa_edp(chip, regs, t));
            }
            (0..chip.tuberias()).find(|&t| {
                let v = regs.leer(chip.transcodificador(t) + TRANS_DDI_FUNC_CTL);
                v & 1 << 31 != 0 && (v >> 28 & 7) as u8 == s.letra
            })
        }
    }
}
