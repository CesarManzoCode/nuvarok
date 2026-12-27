//! La vista: los motores de pantalla de las demás gráficas (DCE 12 y DCN 1.0 a
//! 4.1) con las direcciones y los campos de DCN 2.1, que es lo que entiende
//! `v2_1`. AMD conserva los mismos registros de una versión a otra y los cambia
//! de lugar, así que basta con saber dónde quedó cada uno.
//!
//! De DCN 2.0 a 4.1 se ve todo lo que usa `v2_1`, por las tablas de `tabla`, y
//! con eso se maneja el motor entero. DCN 1.0 y DCE 12 tienen otra forma: de
//! ellas solo se ve lo que hace falta para leer lo que el firmware muestra,
//! hablar con los monitores y cambiar la superficie. Lo que una versión no
//! tiene se lee 0 y no se escribe (I-087).

use alloc::format;
use alloc::string::String;

use super::generacion::Generacion;
use super::relojes;
use super::tabla::{self, GRUPOS, Tabla};
use super::v2_1::vista as d21;
use crate::base::chips::Version;
use crate::base::registros::Mmio;
use crate::interfaz::{Bloque, Registros};

/// Dónde está en DCN 1.0 cada grupo de registros que se mira.
struct Lugares {
    /// HUBP, en el orden de `d21::HUBP`, y su paso.
    hubp: [u32; 11],
    paso_hubp: u32,
    /// Mezclador: `TOP_SEL` y `BOT_SEL` van seguidos y `CONTROL` tres después.
    mezcla: u32,
    mezcla_salida: u32,
    /// Cuántas tuberías y salidas, y cuántos codificadores y conectores.
    tuberias: u32,
    codificadores: u32,
}

const DCN_1_0: Lugares = Lugares {
    hubp: [0x559, 0x55b, 0x55c, 0x55d, 0x566, 0x57b, 0x57d, 0x57e, 0x58d, 0x58e, 0x5e0],
    paso_hubp: 0xc4,
    mezcla: 0x1630,
    mezcla_salida: 0x172f,
    tuberias: 4,
    codificadores: 5,
};

/// DCE 12, el motor anterior a DCN: una tubería fija por salida.
mod dce {
    pub const PASO: u32 = 0x200;
    pub const CONTROL: u32 = 0x55b;
    pub const COLORES: u32 = 0x55d;
    pub const DIR_BAJA: u32 = 0x55e;
    pub const PASO_LINEA: u32 = 0x560;
    pub const DIR_ALTA: u32 = 0x561;
    pub const X_INICIO: u32 = 0x565;
    pub const Y_INICIO: u32 = 0x566;
    pub const X_FIN: u32 = 0x567;
    pub const Y_FIN: u32 = 0x568;
    pub const CAMBIO: u32 = 0x56a;
    pub const TIPO_CAMBIO: u32 = 0x56b;
    pub const GIRO: u32 = 0x5de;
    pub const HABILITADA: u32 = 0x55a;
    /// `CRTC_H_TOTAL`, y a qué distancia quedan los demás tiempos.
    pub const TIEMPOS: u32 = 0x6d3;
    pub const DIG: [u32; 4] = [0x187e, 0x18c5, 0x18c6, 0x1921];
    pub const HPD: u32 = 0x1600;
    pub const AUX: u32 = 0x1766;
    /// Lo que hay que sumar a los registros de I2C y a los pines de DDC.
    pub const I2C: u32 = 0x1e98 - 0x1584;
    pub const PINES: u32 = 0x28d0 - 0x20e6;
}

enum Motor {
    /// Se ve entera: con esto se manejan modos, planos y todo lo demás.
    Entera(&'static Tabla, Generacion),
    Dcn1(&'static Lugares),
    Dce,
}

pub struct Vista {
    motor: Motor,
    version: Version,
}

/// Marca del segmento que pide el registro del aparato tal cual, sin traducir.
pub const TAL_CUAL: usize = 0x10;
/// Tuberías anuladas por el fabricante (segmento 2, igual en todas).
const TUBERIAS_ANULADAS: u32 = 0xca;
/// Desde DCN 3.5 el modo (bits 2:0) y el encendido (bit 4) de la salida del
/// codificador están en su registro de reloj.
const CON_RELOJ_PROPIO: Version = (3, 5, 0);

impl Vista {
    /// La vista de un motor de pantalla, o `None` si no se conoce.
    pub fn de(version: Version) -> Option<Vista> {
        let tabla = match version {
            (12, 0, 0 | 1) | (12, 1, 0) => return Some(Vista { motor: Motor::Dce, version }),
            (1, 0, 0 | 1) => return Some(Vista { motor: Motor::Dcn1(&DCN_1_0), version }),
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
        Some(Vista { motor: Motor::Entera(tabla, Generacion::de(version, tabla)?), version })
    }

    /// Lee del aparato lo que cambia de un chip a otro con la misma versión.
    /// `cristal_khz` es la referencia de la pantalla según el BIOS de video.
    pub fn medir(&mut self, regs: &Mmio, cristal_khz: u32) {
        let Motor::Entera(tabla, g) = &mut self.motor else { return };
        let v = regs.leer_directo(Bloque::Dmu, 2, TUBERIAS_ANULADAS);
        g.malas = if v == u32::MAX { 0 } else { v & 0xff };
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

    /// El motor entero se puede manejar.
    pub fn entera(&self) -> bool {
        matches!(self.motor, Motor::Entera(..))
    }

    pub fn generacion(&self) -> Option<&Generacion> {
        match &self.motor {
            Motor::Entera(_, g) => Some(g),
            _ => None,
        }
    }

    pub fn describir(&self) -> String {
        let (a, b, c) = self.version;
        match self.motor {
            Motor::Dce => format!("DCE {}.{}.{}", a, b, c),
            _ => format!("DCN {}.{}.{}", a, b, c),
        }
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
            (Bloque::Dmu, _) => match &self.motor {
                Motor::Entera(t, _) => leer_entera(t, self.version, regs, segmento, registro),
                // La base de tiempo del cristal, en el mismo lugar en todas.
                _ if segmento == 1 && registro == d21::BASE_MICROSEGUNDO => regs.leer_directo(Bloque::Dmu, 1, registro),
                _ if segmento != 2 => 0,
                Motor::Dcn1(l) => leer_dcn1(l, regs, registro),
                Motor::Dce => leer_dce(regs, registro),
            },
            _ => 0,
        }
    }

    pub fn escribir(&self, regs: &Mmio, bloque: Bloque, segmento: usize, registro: u32, valor: u32) {
        if segmento & TAL_CUAL != 0 {
            return regs.escribir_directo(bloque, segmento & !TAL_CUAL, registro, valor);
        }
        if bloque != Bloque::Dmu {
            return;
        }
        match &self.motor {
            Motor::Entera(t, _) => escribir_entera(t, self.version, regs, segmento, registro, valor),
            _ if segmento != 2 => {}
            Motor::Dcn1(l) => escribir_dcn1(l, regs, registro, valor),
            Motor::Dce => escribir_dce(regs, registro, valor),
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

/// Un registro de DCN 2.1 reconocido: de qué grupo, cuál del grupo y de qué
/// instancia.
enum Cual {
    Hubp(usize, u32),
    Mezcla(u32, u32),
    MezclaSalida(u32),
    /// Los dos de la salida: 0 datos agotados, 1 origen.
    Salida(u32, u32),
    /// Tiempos que están igual en todas las DCN: distancia desde `OTG_H_TOTAL`.
    Tiempo(u32, u32),
    TiempoMovido(usize, u32),
    Dig(usize, u32),
    Hpd(u32, u32),
    Aux(u32, u32),
    I2c,
    Pines,
}

/// Instancia y distancia al primer registro de una fila de instancias.
fn en_fila(registro: u32, base: u32, paso: u32, cuantas: u32) -> Option<(u32, u32)> {
    let d = registro.checked_sub(base)?;
    let i = d / paso;
    (i < cuantas).then_some((i, d % paso))
}

/// Reconoce un registro. Las instancias que el chip no tiene no se reconocen.
fn cual(registro: u32, tuberias: u32, codificadores: u32) -> Option<Cual> {
    if let Some((i, d)) = en_fila(registro, d21::HUBP[0], d21::PASO_HUBP, tuberias) {
        return d21::HUBP.iter().position(|&r| r - d21::HUBP[0] == d).map(|k| Cual::Hubp(k, i));
    }
    if let Some((i, d @ (0 | 1 | 3))) = en_fila(registro, d21::MEZCLA, d21::PASO_MEZCLA, tuberias) {
        return Some(Cual::Mezcla(d, i));
    }
    if let Some((i, 0)) = en_fila(registro, d21::MEZCLA_SALIDA, d21::PASO_MEZCLA_SALIDA, tuberias) {
        return Some(Cual::MezclaSalida(i));
    }
    if let Some((i, d @ (0 | 1))) = en_fila(registro, d21::SALIDA, d21::PASO_SALIDA, tuberias) {
        return Some(Cual::Salida(d, i));
    }
    if let Some((i, d)) = en_fila(registro, d21::OTG, d21::PASO_OTG, tuberias) {
        if let Some(k) = d21::OTG_MOVIDOS.iter().position(|&r| r - d21::OTG == d) {
            return Some(Cual::TiempoMovido(k, i));
        }
        // H_TOTAL a H_SYNC_A_CNTL, V_TOTAL y STATUS_POSITION.
        return matches!(d, 0..=3 | 5 | 0x20).then_some(Cual::Tiempo(d, i));
    }
    if let Some((i, d)) = en_fila(registro, d21::DIG[0], d21::PASO_DIG, codificadores) {
        return d21::DIG.iter().position(|&r| r - d21::DIG[0] == d).map(|k| Cual::Dig(k, i));
    }
    if let Some((i, d @ (0 | 2))) = en_fila(registro, d21::HPD, d21::PASO_HPD, codificadores) {
        return Some(Cual::Hpd(d, i));
    }
    if let Some((i, d @ (0..=4 | 6 | 9 | 10))) = en_fila(registro, d21::AUX, d21::PASO_AUX, codificadores) {
        return Some(Cual::Aux(d, i));
    }
    // El motor de I2C entero (control a dato) y los pines de cada par.
    if matches!(registro, 0x1e98 | 0x1e99 | 0x1e9b | 0x1ea2..=0x1eb2) {
        return Some(Cual::I2c);
    }
    en_fila(registro, d21::PINES_DDC, d21::PASO_PINES_DDC, codificadores).filter(|d| d.1 == 0).map(|_| Cual::Pines)
}

/// Dónde está en DCN 1.0 un registro de la vista. Los tiempos, los
/// codificadores y los conectores no cambiaron de lugar.
fn lugar_dcn1(l: &Lugares, registro: u32) -> Option<u32> {
    Some(match cual(registro, l.tuberias, l.codificadores)? {
        Cual::Hubp(k, i) => l.hubp[k] + l.paso_hubp * i,
        Cual::Mezcla(d, i) => l.mezcla + d + d21::PASO_MEZCLA * i,
        Cual::MezclaSalida(i) => l.mezcla_salida + i,
        _ => registro,
    })
}

fn leer_dcn1(l: &Lugares, regs: &Mmio, registro: u32) -> u32 {
    let Some(r) = lugar_dcn1(l, registro) else { return 0 };
    let v = regs.leer_directo(Bloque::Dmu, 2, r);
    match cual(registro, l.tuberias, l.codificadores) {
        // Avisa el cambio pendiente en el bit 31, no en el 8.
        Some(Cual::Hubp(d21::CAMBIO, _)) => v & !(1 << 8) | (v >> 31) << 8,
        // No junta partes: esos bits no son eso.
        Some(Cual::Salida(1, _)) => v & 7 << 8,
        _ => v,
    }
}

/// Lo único que se escribe: la dirección, el paso y la forma de cambiar de
/// superficie, y lo de hablar con los monitores.
fn escribir_dcn1(l: &Lugares, regs: &Mmio, registro: u32, valor: u32) {
    let Some(c) = cual(registro, l.tuberias, l.codificadores) else { return };
    let Some(r) = lugar_dcn1(l, registro) else { return };
    let valor = match c {
        // Del registro del cambio solo importa si es inmediato (bit 1).
        Cual::Hubp(d21::CAMBIO, _) => regs.leer_directo(Bloque::Dmu, 2, r) & !2 | valor & 2,
        Cual::Hubp(d21::PASO_LINEA | d21::DIR_BAJA | d21::DIR_ALTA, _) => valor,
        // Los tiempos eléctricos del AUX tienen otros campos: quedan los del
        // firmware.
        Cual::Aux(9 | 10, _) => return,
        Cual::Hpd(..) | Cual::Aux(..) | Cual::I2c | Cual::Pines => valor,
        _ => return,
    };
    regs.escribir_directo(Bloque::Dmu, 2, r, valor);
}

/// Dónde está en DCE 12 un registro de la vista que solo cambia de lugar.
fn lugar_dce(registro: u32) -> Option<u32> {
    // Los tiempos conservan los nombres; estas son sus distancias a H_TOTAL.
    const MOVIDOS: [u32; 6] = [0x0d, 0x0e, 0x0f, 0x1c, 0x1e, 0x26];
    Some(match cual(registro, 4, 5)? {
        Cual::Tiempo(d, i) => {
            let d = match d {
                5 => 7,
                0x20 => 0x24,
                _ => d,
            };
            dce::TIEMPOS + d + dce::PASO * i
        }
        Cual::TiempoMovido(k, i) => dce::TIEMPOS + MOVIDOS[k] + dce::PASO * i,
        Cual::Dig(k, i) => dce::DIG[k] + 0x100 * i,
        Cual::Hpd(d, i) => dce::HPD + d + d21::PASO_HPD * i,
        Cual::Aux(d, i) => dce::AUX + d + d21::PASO_AUX * i,
        Cual::I2c => registro - dce::I2C,
        Cual::Pines => registro - dce::PINES,
        _ => return None,
    })
}

fn leer_dce(regs: &Mmio, registro: u32) -> u32 {
    let l = |r| regs.leer_directo(Bloque::Dmu, 2, r);
    if let Some(r) = lugar_dce(registro) {
        return l(r);
    }
    match cual(registro, 4, 5) {
        Some(Cual::Hubp(k, i)) => {
            let g = |r| l(r + dce::PASO * i);
            let control = g(dce::CONTROL);
            match k {
                // 32 bits por punto (DEPTH 2): FORMAT 0 es 8:8:8:8 y 1 es
                // 2:10:10:10. Lo girado se da como formato desconocido.
                d21::FORMATO => match (g(dce::HABILITADA) & 1, control & 3, control >> 8 & 7, g(dce::GIRO) & 7) {
                    (1, 2, 0, 0) => 8,
                    (1, 2, 1, 0) => 10,
                    _ => 0,
                },
                d21::MOSAICO => control >> 20 & 0x1f,
                d21::VISTA_INICIO => g(dce::X_INICIO) & 0x3fff | (g(dce::Y_INICIO) & 0x3fff) << 16,
                d21::VISTA_TAMANO => {
                    let largo = |fin, inicio| g(fin).saturating_sub(g(inicio)) & 0x3fff;
                    largo(dce::X_FIN, dce::X_INICIO) | largo(dce::Y_FIN, dce::Y_INICIO) << 16
                }
                d21::PASO_LINEA => (g(dce::PASO_LINEA) & 0x7fff).saturating_sub(1),
                d21::DIR_BAJA => g(dce::DIR_BAJA) & !0xff,
                d21::DIR_ALTA => g(dce::DIR_ALTA) & 0xff,
                d21::CAMBIO => (g(dce::CAMBIO) >> 2 & 1) << 8,
                // Sin colores en otro orden, lo que en DCN es el orden normal.
                d21::RETORNO if g(dce::COLORES) & 0xff3 == 0 => 0xe << 20,
                _ => 0,
            }
        }
        // Cada salida lee de su propia tubería, sin mezcla.
        Some(Cual::Mezcla(0, i)) | Some(Cual::MezclaSalida(i)) => i,
        Some(Cual::Mezcla(1, _)) => 0xf,
        Some(Cual::Mezcla(..)) => 2,
        Some(Cual::Salida(1, i)) => i << 8,
        _ => 0,
    }
}

/// `GRPH_UPDATE_LOCK` de una tubería.
fn cerrojo(regs: &Mmio, i: u32, puesto: bool) {
    let r = dce::CAMBIO + dce::PASO * i;
    let antes = regs.leer_directo(Bloque::Dmu, 2, r) & !(1 << 16);
    regs.escribir_directo(Bloque::Dmu, 2, r, antes | u32::from(puesto) << 16);
}

fn escribir_dce(regs: &Mmio, registro: u32, valor: u32) {
    let e = |r, v| regs.escribir_directo(Bloque::Dmu, 2, r, v);
    match cual(registro, 4, 5) {
        // Los tiempos eléctricos del AUX tienen otros campos.
        Some(Cual::Aux(9 | 10, _)) => {}
        Some(Cual::Hpd(..) | Cual::Aux(..) | Cual::I2c | Cual::Pines) => {
            if let Some(r) = lugar_dce(registro) {
                e(r, valor);
            }
        }
        Some(Cual::Hubp(k, i)) => {
            let r = |r| r + dce::PASO * i;
            match k {
                d21::PASO_LINEA => e(r(dce::PASO_LINEA), (valor & 0x3fff) + 1),
                // Primero llega la parte alta: el cerrojo hace que las dos
                // entren en el mismo cuadro.
                d21::DIR_ALTA => {
                    cerrojo(regs, i, true);
                    e(r(dce::DIR_ALTA), valor & 0xff);
                }
                d21::DIR_BAJA => {
                    e(r(dce::DIR_BAJA), valor & !0xff);
                    cerrojo(regs, i, false);
                }
                // Bit 0: cambiar en el próximo borrado de línea y no esperar al cuadro.
                d21::CAMBIO => {
                    let antes = regs.leer_directo(Bloque::Dmu, 2, r(dce::TIPO_CAMBIO));
                    e(r(dce::TIPO_CAMBIO), antes & !1 | valor >> 1 & 1);
                }
                _ => {}
            }
        }
        _ => {}
    }
}
