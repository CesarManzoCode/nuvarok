//! La vista: los motores de pantalla de las demás gráficas (DCE 12 y DCN 1.0 a
//! 4.1) con las direcciones y los campos de DCN 2.1, que es lo que entiende
//! `v2_1`. AMD conserva los mismos registros de una versión a otra y los cambia
//! de lugar, así que basta con saber dónde quedó cada uno.
//!
//! Solo tiene lo que hace falta para leer lo que el firmware muestra, hablar
//! con los monitores y cambiar la superficie. Lo demás se lee 0 y no se
//! escribe: con esta vista no se puede tocar un registro que no se cotejó
//! (I-087).

use alloc::format;
use alloc::string::String;

use super::v2_1::vista as d21;
use crate::base::chips::Version;
use crate::base::registros::Mmio;
use crate::interfaz::{Bloque, Registros};

/// Segmento, dirección de la primera instancia y paso entre instancias.
#[derive(Clone, Copy)]
struct Sitio(usize, u32, u32);

/// Dónde está cada grupo de registros en una versión.
struct Lugares {
    /// HUBP, en el orden de `d21::HUBP`, y su paso.
    hubp: [u32; 11],
    paso_hubp: u32,
    /// Los del puntero en la tubería, en el orden de `d21::CURSOR` (con el paso
    /// de HUBP), su control en el DPP y su cerrojo. Sin cotejar, todo ceros.
    cursor: [u32; 8],
    dpp_cursor: u32,
    cerrojo_cursor: Sitio,
    /// Mezclador: `TOP_SEL` y `BOT_SEL` van seguidos y `CONTROL` tres después.
    mezcla: Sitio,
    mezcla_salida: Sitio,
    /// Desde 3.1.2 el origen de la salida está en los bits 19:16.
    origen_alto: bool,
    /// Tiempos que cambian de lugar, en el orden de `d21::OTG_MOVIDOS`.
    tiempos: [u32; 6],
    /// Codificador: FE, BE, habilitado y `DP_CONFIG`, y su paso.
    dig: [u32; 4],
    paso_dig: u32,
    /// El modo y el encendido del codificador están juntos en `BE_CLK_CNTL`.
    dig_reloj: bool,
    hpd: u32,
    aux: u32,
    /// Cuántas tuberías y salidas, y cuántos codificadores y conectores.
    tuberias: u32,
    codificadores: u32,
}

const HUBP_2: [u32; 11] = [0x5e5, 0x5e7, 0x5e9, 0x5ea, 0x5f3, 0x607, 0x60a, 0x60b, 0x61a, 0x61b, 0x66c];
const CURSOR_2: [u32; 8] = [0x678, 0x679, 0x67a, 0x67b, 0x67c, 0x67d, 0x67f, 0x65e];
/// Desde la 3.0 y desde la 3.2 solo se mueve `CURSOR_SETTINGS`.
const CURSOR_3: [u32; 8] = [0x678, 0x679, 0x67a, 0x67b, 0x67c, 0x67d, 0x67f, 0x65c];
const CURSOR_32: [u32; 8] = [0x678, 0x679, 0x67a, 0x67b, 0x67c, 0x67d, 0x67f, 0x65b];
const TIEMPOS_1: [u32; 6] = [0x1b36, 0x1b37, 0x1b38, 0x1b41, 0x1b44, 0x1b4c];
const TIEMPOS_35: [u32; 6] = [0x1b38, 0x1b39, 0x1b3a, 0x1b43, 0x1b45, 0x1b4d];

const DCN_1_0: Lugares = Lugares {
    hubp: [0x559, 0x55b, 0x55c, 0x55d, 0x566, 0x57b, 0x57d, 0x57e, 0x58d, 0x58e, 0x5e0],
    paso_hubp: 0xc4,
    cursor: [0; 8],
    dpp_cursor: 0,
    cerrojo_cursor: Sitio(2, 0, 5),
    mezcla: Sitio(2, 0x1630, 0x1b),
    mezcla_salida: Sitio(2, 0x172f, 1),
    origen_alto: false,
    tiempos: TIEMPOS_1,
    dig: [0x2068, 0x20af, 0x20b0, 0x210b],
    paso_dig: 0x100,
    dig_reloj: false,
    hpd: 0x1f14,
    aux: 0x1f50,
    tuberias: 4,
    codificadores: 5,
};
const DCN_2_0: Lugares = Lugares {
    hubp: HUBP_2,
    paso_hubp: 0xdc,
    cursor: CURSOR_2,
    dpp_cursor: 0xce0,
    cerrojo_cursor: Sitio(2, 0x1361, 5),
    mezcla: Sitio(2, 0x1271, 0x1b),
    mezcla_salida: Sitio(2, 0x1385, 4),
    ..DCN_1_0
};
const DCN_3_0: Lugares = Lugares {
    cursor: CURSOR_3,
    dpp_cursor: 0xcf1,
    cerrojo_cursor: Sitio(3, 0x513, 5),
    mezcla: Sitio(3, 0, 0x20),
    mezcla_salida: Sitio(3, 0x580, 4),
    dig: [0x208b, 0x20b0, 0x20b1, 0x210b],
    ..DCN_2_0
};
const DCN_3_0_1: Lugares = Lugares { codificadores: 4, ..DCN_3_0 };
const DCN_3_0_3: Lugares = Lugares { tuberias: 2, codificadores: 2, ..DCN_3_0 };
const DCN_3_1: Lugares = Lugares { origen_alto: true, ..DCN_3_0 };
const DCN_3_1_4: Lugares = Lugares { dig: [0x208b, 0x20b1, 0x20b2, 0x210b], ..DCN_3_1 };
const DCN_3_2: Lugares = Lugares {
    cursor: CURSOR_32,
    cerrojo_cursor: Sitio(3, 0x3ab, 5),
    mezcla: Sitio(3, 0, 0x15),
    mezcla_salida: Sitio(3, 0x3d8, 4),
    ..DCN_3_1_4
};
const DCN_3_5: Lugares =
    Lugares { tiempos: TIEMPOS_35, dig: [0x2093, 0x20bc, 0x20bb, 0x2121], paso_dig: 0x124, dig_reloj: true, ..DCN_3_2 };
const DCN_4_1: Lugares = Lugares {
    hubp: [0x5e5, 0x5e7, 0x5e9, 0x5eb, 0x5f4, 0x607, 0x60a, 0x60b, 0x612, 0x613, 0x66d],
    cursor: [0x679, 0x67a, 0x67b, 0x67c, 0x67d, 0x67e, 0x680, 0x653],
    cerrojo_cursor: Sitio(3, 0x2c5, 5),
    mezcla_salida: Sitio(3, 0x2f2, 4),
    hpd: 0x175a,
    aux: 0x16b2,
    codificadores: 4,
    ..DCN_3_5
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
    Dcn(&'static Lugares),
    Dce,
}

pub struct Vista {
    motor: Motor,
    version: Version,
}

impl Vista {
    /// La vista de un motor de pantalla, o `None` si no se conoce.
    pub fn de(version: Version) -> Option<Vista> {
        let motor = match version {
            (12, 0, 0 | 1) | (12, 1, 0) => Motor::Dce,
            (1, 0, 0 | 1) => Motor::Dcn(&DCN_1_0),
            (2, 0, 0 | 2) => Motor::Dcn(&DCN_2_0),
            (3, 0, 0 | 2) => Motor::Dcn(&DCN_3_0),
            (3, 0, 1) => Motor::Dcn(&DCN_3_0_1),
            (3, 0, 3) => Motor::Dcn(&DCN_3_0_3),
            (3, 1, 2 | 5 | 6) => Motor::Dcn(&DCN_3_1),
            (3, 1, 4) => Motor::Dcn(&DCN_3_1_4),
            (3, 2, 0 | 1) => Motor::Dcn(&DCN_3_2),
            (3, 5, 0 | 1) | (3, 6, 0) => Motor::Dcn(&DCN_3_5),
            (4, 1, 0) => Motor::Dcn(&DCN_4_1),
            _ => return None,
        };
        Some(Vista { motor, version })
    }

    /// Se sabe manejar el puntero por hardware.
    pub fn con_cursor(&self) -> bool {
        matches!(self.motor, Motor::Dcn(l) if l.dpp_cursor != 0)
    }

    pub fn describir(&self) -> String {
        let (a, b, c) = self.version;
        match self.motor {
            Motor::Dce => format!("DCE {}.{}.{}", a, b, c),
            Motor::Dcn(_) => format!("DCN {}.{}.{}", a, b, c),
        }
    }

    /// Estos accesos pasan por la vista; los demás van al aparato tal cual.
    /// Los contadores de relojes y el de 100 MHz de DCN 2.1 no están en el
    /// mismo lugar en las demás.
    pub fn atiende(&self, bloque: Bloque) -> bool {
        matches!(bloque, Bloque::Dmu | Bloque::Clka | Bloque::Smuio)
    }

    pub fn leer(&self, regs: &Mmio, bloque: Bloque, segmento: usize, registro: u32) -> u32 {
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
            // La base de tiempo del cristal, en el mismo lugar en todas.
            (Bloque::Dmu, 1) if registro == d21::BASE_MICROSEGUNDO => regs.leer_directo(Bloque::Dmu, 1, registro),
            (Bloque::Dmu, 2) => match &self.motor {
                Motor::Dcn(l) => leer_dcn(l, self.version, regs, registro),
                Motor::Dce => leer_dce(regs, registro),
            },
            _ => 0,
        }
    }

    pub fn escribir(&self, regs: &Mmio, bloque: Bloque, segmento: usize, registro: u32, valor: u32) {
        if (bloque, segmento) != (Bloque::Dmu, 2) {
            return;
        }
        match &self.motor {
            Motor::Dcn(l) => escribir_dcn(l, self.version, regs, registro, valor),
            Motor::Dce => escribir_dce(regs, registro, valor),
        }
    }
}

/// Un registro de DCN 2.1 reconocido: de qué grupo, cuál del grupo y de qué
/// instancia.
enum Cual {
    Hubp(usize, u32),
    Cursor(usize, u32),
    /// 0 control, 3 escala.
    CursorDpp(u32, u32),
    CerrojoCursor(u32),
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
        let lugar = |lista: &[u32]| lista.iter().position(|&r| r - d21::HUBP[0] == d);
        return lugar(&d21::HUBP).map(|k| Cual::Hubp(k, i)).or_else(|| lugar(&d21::CURSOR).map(|k| Cual::Cursor(k, i)));
    }
    if let Some((i, d @ (0 | 3))) = en_fila(registro, d21::DPP_CURSOR, d21::PASO_DPP, tuberias) {
        return Some(Cual::CursorDpp(d, i));
    }
    if let Some((i, 0)) = en_fila(registro, d21::CERROJO_CURSOR, d21::PASO_CERROJO_CURSOR, tuberias) {
        return Some(Cual::CerrojoCursor(i));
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

/// Dónde está en esta versión de DCN un registro de la vista.
fn lugar(l: &Lugares, version: Version, registro: u32) -> Option<(usize, u32)> {
    // Los dos registros comunes de los pines: iguales desde la 2.0; en la 1.0
    // uno tiene otros campos y el otro no existe.
    if matches!(registro, d21::PINES_AUX_RX | d21::PINES_AUX_MODO) {
        return (version.0 > 1).then_some((2, registro));
    }
    Some(match cual(registro, l.tuberias, l.codificadores)? {
        Cual::Hubp(k, i) => (2, l.hubp[k] + l.paso_hubp * i),
        Cual::Cursor(..) | Cual::CursorDpp(..) | Cual::CerrojoCursor(_) if l.dpp_cursor == 0 => return None,
        Cual::Cursor(k, i) => (2, l.cursor[k] + l.paso_hubp * i),
        Cual::CursorDpp(d, i) => (2, l.dpp_cursor + d + d21::PASO_DPP * i),
        Cual::CerrojoCursor(i) => (l.cerrojo_cursor.0, l.cerrojo_cursor.1 + l.cerrojo_cursor.2 * i),
        Cual::Mezcla(d, i) => (l.mezcla.0, l.mezcla.1 + d + l.mezcla.2 * i),
        Cual::MezclaSalida(i) => (l.mezcla_salida.0, l.mezcla_salida.1 + l.mezcla_salida.2 * i),
        Cual::Salida(..) | Cual::Tiempo(..) | Cual::I2c | Cual::Pines => (2, registro),
        Cual::TiempoMovido(k, i) => (2, l.tiempos[k] + d21::PASO_OTG * i),
        Cual::Dig(k, i) => (2, l.dig[k] + l.paso_dig * i),
        Cual::Hpd(d, i) => (2, l.hpd + d + d21::PASO_HPD * i),
        Cual::Aux(d, i) => (2, l.aux + d + d21::PASO_AUX * i),
    })
}

fn leer_dcn(l: &Lugares, version: Version, regs: &Mmio, registro: u32) -> u32 {
    let Some((segmento, r)) = lugar(l, version, registro) else { return 0 };
    let v = regs.leer_directo(Bloque::Dmu, segmento, r);
    match cual(registro, l.tuberias, l.codificadores) {
        // DCN 1.0 avisa el cambio pendiente en el bit 31, no en el 8.
        Some(Cual::Hubp(d21::CAMBIO, _)) if version.0 == 1 => v & !(1 << 8) | (v >> 31) << 8,
        // DCN 4.1 tiene 3 bits de mosaico, no 5.
        Some(Cual::Hubp(d21::MOSAICO, _)) if version.0 == 4 => v & 7,
        // Cuántas partes junta (bits 1:0) no se movió; de dónde vienen, sí.
        Some(Cual::Salida(1, _)) if l.origen_alto => v & 3 | (v >> 16 & 0xff) << 8,
        // La 1.0 no junta partes: esos bits no son eso.
        Some(Cual::Salida(1, _)) if version.0 == 1 => v & 7 << 8,
        // En `BE_CLK_CNTL` el modo son los bits 2:0 y el encendido, el 4.
        Some(Cual::Dig(1, i)) if l.dig_reloj => {
            let reloj = regs.leer_directo(Bloque::Dmu, 2, l.dig[2] + l.paso_dig * i);
            v & !(7 << 16) | (reloj & 7) << 16
        }
        Some(Cual::Dig(2, _)) if l.dig_reloj => v >> 4 & 1,
        _ => v,
    }
}

/// Lo único que se escribe: la dirección, el paso y la forma de cambiar de
/// superficie, el puntero, y lo de hablar con los monitores.
fn se_escribe(c: &Cual) -> bool {
    match c {
        Cual::Hubp(k, _) => matches!(*k, d21::PASO_LINEA | d21::DIR_BAJA | d21::DIR_ALTA | d21::CAMBIO),
        Cual::Cursor(..) | Cual::CursorDpp(..) | Cual::CerrojoCursor(_) => true,
        Cual::Hpd(..) | Cual::Aux(..) | Cual::I2c | Cual::Pines => true,
        _ => false,
    }
}

fn escribir_dcn(l: &Lugares, version: Version, regs: &Mmio, registro: u32, valor: u32) {
    let c = cual(registro, l.tuberias, l.codificadores);
    let comun = matches!(registro, d21::PINES_AUX_RX | d21::PINES_AUX_MODO);
    if !comun && !c.as_ref().is_some_and(se_escribe) {
        return;
    }
    let Some((segmento, r)) = lugar(l, version, registro) else { return };
    let valor = match c {
        // Del registro del cambio solo importa si es inmediato (bit 1).
        Some(Cual::Hubp(d21::CAMBIO, _)) => regs.leer_directo(Bloque::Dmu, segmento, r) & !2 | valor & 2,
        // Dónde empieza el puntero, en ciclos de un reloj de referencia que no
        // es el mismo en todas (de 24 a 50 MHz) y aquí viene a 48: con la mitad
        // se pide antes de tiempo en cualquiera, nunca después.
        Some(Cual::Cursor(d21::CURSOR_DESTINO, _)) => valor / 2,
        // La 4.1 tiene la escala del verde y la de los otros dos aparte.
        Some(Cual::CursorDpp(3, _)) if version.0 == 4 => {
            regs.escribir_directo(Bloque::Dmu, segmento, r + 1, valor);
            valor
        }
        // Los tiempos eléctricos del AUX de la 1.0 tienen otros campos: quedan
        // los del firmware.
        Some(Cual::Aux(9 | 10, _)) if version.0 == 1 => return,
        _ => valor,
    };
    regs.escribir_directo(Bloque::Dmu, segmento, r, valor);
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
