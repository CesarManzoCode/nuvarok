//! La vista: los motores de pantalla de las demás gráficas (DCE 12 y DCN 1.0 a
//! 4.1) con las direcciones y los campos de DCN 2.1, que es lo que entiende
//! `v2_1`. AMD conserva los mismos registros de una versión a otra y los cambia
//! de lugar, así que basta con saber dónde quedó cada uno.
//!
//! Se ve todo lo que usa `v2_1`, por las tablas de `tabla`. Lo que una versión
//! no tiene se lee 0 y no se escribe: en DCE 12, que lee, escala y mezcla de
//! otra forma, eso es la tubería entera, y la maneja `v2_1::doce` (I-087).

use alloc::format;
use alloc::string::String;

use super::generacion::Generacion;
use super::relojes;
use super::tabla::{self, GRUPOS, Tabla};
use super::v2_1::vista as d21;
use crate::base::chips::Version;
use crate::base::registros::Mmio;
use crate::interfaz::{Bloque, Registros};

pub struct Vista {
    tabla: &'static Tabla,
    generacion: Generacion,
    version: Version,
}

/// Marca del segmento que pide el registro del aparato tal cual, sin traducir.
pub const TAL_CUAL: usize = 0x10;
/// Tuberías anuladas por el fabricante (segmento 2, igual en todas las DCN).
const TUBERIAS_ANULADAS: u32 = 0xca;
/// Lo mismo en DCE 12.1, seis bits; en la 12.0 no se usa.
const TUBERIAS_ANULADAS_121: u32 = 0xe0;
/// Desde DCN 3.5 el modo (bits 2:0) y el encendido (bit 4) de la salida del
/// codificador están en su registro de reloj.
const CON_RELOJ_PROPIO: Version = (3, 5, 0);

impl Vista {
    /// La vista de un motor de pantalla, o `None` si no se conoce.
    pub fn de(version: Version) -> Option<Vista> {
        let tabla = match version {
            (12, 0, 0 | 1) | (12, 1, 0) => &tabla::DCE_12_0,
            (1, 0, 0 | 1) => &tabla::DCN_1_0,
            (2, 0, 0 | 2) => &tabla::DCN_2_0_0,
            (3, 0, 0) => &tabla::DCN_3_0_0,
            (3, 0, 1) => &tabla::DCN_3_0_1,
            (3, 0, 2) => &tabla::DCN_3_0_2,
            (3, 0, 3) => &tabla::DCN_3_0_3,
            (3, 1, 2) => &tabla::DCN_3_1_2,
            (3, 1, 4) => &tabla::DCN_3_1_4,
            (3, 1, 5) => &tabla::DCN_3_1_5,
            (3, 1, 6) => &tabla::DCN_3_1_6,
            (3, 2, 0) => &tabla::DCN_3_2_0,
            (3, 2, 1) => &tabla::DCN_3_2_1,
            (3, 5, 0) => &tabla::DCN_3_5_0,
            (3, 5, 1) => &tabla::DCN_3_5_1,
            (3, 6, 0) => &tabla::DCN_3_6_0,
            (4, 1, 0) => &tabla::DCN_4_1_0,
            _ => return None,
        };
        Some(Vista { tabla, generacion: Generacion::de(version, tabla)?, version })
    }

    /// Lee del aparato lo que cambia de un chip a otro con la misma versión.
    /// `cristal_khz` es la referencia de la pantalla según el BIOS de video.
    pub fn medir(&mut self, regs: &Mmio, cristal_khz: u32) {
        let (tabla, g) = (self.tabla, &mut self.generacion);
        let malas = match self.version {
            (12, 0, _) => 0,
            (12, ..) => regs.leer_directo(Bloque::Dmu, 2, TUBERIAS_ANULADAS_121) & 0x3f,
            _ => regs.leer_directo(Bloque::Dmu, 2, TUBERIAS_ANULADAS),
        };
        g.malas = if malas == u32::MAX { 0 } else { malas & 0xff };
        if self.version.0 == 12 {
            // No tiene lector aparte ni más relojes que medir.
            return;
        }
        // El lector de memoria usa el cristal entero o a la mitad, siempre de
        // 20 a 50 MHz; fuera de ahí la referencia del BIOS no sirve.
        let base = leer_entera(tabla, self.version, regs, 2, d21::BASE_HUBBUB);
        let khz = if base >> 12 & 1 != 0 && base & 0xf == 2 { cristal_khz / 2 } else { cristal_khz };
        if (20_000..=50_000).contains(&khz) {
            g.ref_khz = khz;
        } else if self.version >= CON_RELOJ_PROPIO && self.version.0 == 3 {
            g.ref_khz = 24_000;
        }
        g.oscilador_khz = relojes::oscilador(regs, g);
        g.ref_dp_khz = relojes::referencia_dp(regs, g);
    }

    pub fn generacion(&self) -> &Generacion {
        &self.generacion
    }

    pub fn describir(&self) -> String {
        let (a, b, c) = self.version;
        format!("{} {}.{}.{}", if a == 12 { "DCE" } else { "DCN" }, a, b, c)
    }

    /// Estos accesos pasan por la vista; los demás van al aparato tal cual.
    /// Los contadores de relojes y el de 100 MHz de DCN 2.1 no están en el
    /// mismo lugar en las demás.
    pub fn atiende(&self, bloque: Bloque) -> bool {
        matches!(bloque, Bloque::Dmu | Bloque::Clka | Bloque::Smuio)
    }

    pub fn leer(&self, regs: &Mmio, bloque: Bloque, segmento: usize, registro: u32) -> u32 {
        if segmento & TAL_CUAL != 0 {
            return regs.leer_directo(bloque, segmento & !TAL_CUAL, registro);
        }
        match (bloque, segmento) {
            // El tiempo del sistema en pasos de 10 ns hace de contador de 100 MHz.
            (Bloque::Smuio, 1) => {
                let pasos = regs.ahora_ns() / 10;
                match registro {
                    d21::CONTADOR_ALTO => (pasos >> 32) as u32,
                    d21::CONTADOR_BAJO => pasos as u32,
                    _ => 0,
                }
            }
            (Bloque::Dmu, _) => leer_entera(self.tabla, self.version, regs, segmento, registro),
            _ => 0,
        }
    }

    pub fn escribir(&self, regs: &Mmio, bloque: Bloque, segmento: usize, registro: u32, valor: u32) {
        if segmento & TAL_CUAL != 0 {
            return regs.escribir_directo(bloque, segmento & !TAL_CUAL, registro, valor);
        }
        if bloque == Bloque::Dmu {
            escribir_entera(self.tabla, self.version, regs, segmento, registro, valor);
        }
    }
}

/// Un registro de DCN 2.1 encontrado en otra versión.
struct Hallado {
    grupo: usize,
    /// El de la instancia 0 en DCN 2.1, y la instancia.
    base: u32,
    instancia: u32,
    segmento: usize,
    registro: u32,
}

/// Busca en la tabla. Las instancias altas vienen marcadas en los bits 31:24
/// (`registros::inst`); las demás, en su lugar de DCN 2.1.
fn hallar(t: &Tabla, version: Version, segmento: usize, registro: u32) -> Option<Hallado> {
    let (r, marcada) = (registro & 0xff_ffff, registro >> 24);
    let (grupo, base, instancia) = GRUPOS.iter().enumerate().find_map(|(n, &(seg, inicio, largo, paso))| {
        let d = r.checked_sub(inicio).filter(|_| usize::from(seg) == segmento)?;
        let (i, d) = match (paso, marcada) {
            (0, _) | (_, 1..) => (marcada, d),
            _ => (d / paso, d % paso),
        };
        let tope = if inicio < d21::CONECTORES { 4 } else { 5 };
        (d < largo && (marcada != 0 || i < tope)).then_some((n, inicio + d, i))
    })?;
    let &(desde, _, seg, lugar, paso, _) = t.tramos.get(grupo)?.iter().find(|x| (x.0..=x.1).contains(&base) && instancia < u32::from(x.5))?;
    // Las dos últimas tuberías de color de Navi 1x no siguen el paso.
    let salto = if version.0 == 2 && base >= d21::DPP && base < d21::DPP + d21::PASO_DPP && instancia >= 4 { 9055 } else { 0 };
    Some(Hallado { grupo, base, instancia, segmento: usize::from(seg), registro: lugar + (base - desde) + paso * instancia + salto })
}

/// El registro de reloj de la salida del codificador que corresponde, donde
/// el modo y el encendido viven ahí.
fn reloj_de_codificador(t: &Tabla, version: Version, h: &Hallado) -> Option<(usize, u32)> {
    let s = t.propios.be_reloj;
    let vale = version >= CON_RELOJ_PROPIO && s.1 != 0 && matches!(h.base, d21::DIG_BE | d21::DIG_BE_HABILITADO);
    vale.then(|| (usize::from(s.0), s.1 + s.2 * h.instancia))
}

fn leer_entera(t: &Tabla, version: Version, regs: &Mmio, segmento: usize, registro: u32) -> u32 {
    let Some(h) = hallar(t, version, segmento, registro) else { return 0 };
    let crudo = regs.leer_directo(Bloque::Dmu, h.segmento, h.registro);
    let v = match t.campos.get(h.grupo).and_then(|c| c.iter().find(|c| c.0 == h.base)) {
        Some(&(_, iguales, _, movidos)) => movidos.iter().fold(crudo & iguales, |v, &(alla, aqui, ancho)| {
            v | (crudo >> aqui & ((1u32 << ancho) - 1)) << alla
        }),
        None => crudo,
    };
    let Some((seg, r)) = reloj_de_codificador(t, version, &h) else { return v };
    let reloj = regs.leer_directo(Bloque::Dmu, seg, r);
    match h.base {
        d21::DIG_BE => v & !(7 << 16) | (reloj & 7) << 16,
        _ => reloj >> 4 & 1,
    }
}

fn escribir_entera(t: &Tabla, version: Version, regs: &Mmio, segmento: usize, registro: u32, valor: u32) {
    let Some(h) = hallar(t, version, segmento, registro) else { return };
    // La 4.1 tiene aparte la escala del puntero para el verde y para los otros.
    if version.0 == 4 && h.base == d21::DPP_CURSOR + 3 {
        regs.escribir_directo(Bloque::Dmu, h.segmento, h.registro + 1, valor);
    }
    let v = match t.campos.get(h.grupo).and_then(|c| c.iter().find(|c| c.0 == h.base)) {
        Some(&(_, iguales, borrar, movidos)) => {
            let antes = regs.leer_directo(Bloque::Dmu, h.segmento, h.registro) & !borrar;
            movidos.iter().fold(antes | valor & iguales, |v, &(alla, aqui, ancho)| {
                v | (valor >> alla & ((1u32 << ancho) - 1)) << aqui
            })
        }
        None => valor,
    };
    regs.escribir_directo(Bloque::Dmu, h.segmento, h.registro, v);
}
