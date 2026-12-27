//! Las tablas de datos del BIOS de video de esta época: relojes
//! (`FirmwareInfo` 2.x), conectores (`Object_Header` 1.x), pines de enchufe
//! (`GPIO_Pin_LUT`) y el panel LVDS (`LCD_Info`). Formatos en `I-088`.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::familias::video::{Modo, TipoConector};
use controlador::fallo::Fallo;

const FIRMWARE_INFO: usize = 4;
const LCD_INFO: usize = 6;
const GPIO_I2C: usize = 10;
const GPIO_PIN_LUT: usize = 12;
const GFX_INFO: usize = 14;
const OBJECT_HEADER: usize = 22;
const INTEGRATED_SYSTEM_INFO: usize = 30;

/// Tipos de objeto de la tabla de conectores (bits 12 a 14 del identificador).
const OBJETO_CODIFICADOR: u16 = 2;
/// Registros que cuelgan de un conector.
const REGISTRO_I2C: u8 = 1;
const REGISTRO_HPD: u8 = 2;
/// De los codificadores: lo que admite su enlace.
const REGISTRO_CAPACIDAD: u8 = 20;
const CAPACIDAD_HBR2: u16 = 0x0002;
const REGISTRO_ULTIMO: u8 = 22;

/// El panel fijo se maneja por `UNIPHY`; el control del brillo es de la gráfica.
const CAPACIDAD_BRILLO_POR_GRAFICA: u16 = 0x0020;

/// Los relojes de la placa, en kHz.
#[derive(Clone, Copy, Debug, Default)]
pub struct Relojes {
    pub motor_khz: u32,
    pub memoria_khz: u32,
    pub pll_salida_min_khz: u32,
    pub pll_salida_max_khz: u32,
    pub pll_entrada_min_khz: u32,
    pub pll_entrada_max_khz: u32,
    /// Referencia de los PLL de píxel.
    pub referencia_khz: u32,
    /// Reloj de la pantalla al arrancar.
    pub pantalla_khz: u32,
    /// Reloj externo para DisplayPort; 0 si sale de un PLL de la gráfica.
    pub dp_externo_khz: u32,
    /// Salida del PLL de la gráfica, de la que sale la referencia de
    /// DisplayPort en DCE 8 en adelante; 0 si no se dice.
    pub gpupll_khz: u32,
    /// La misma en las gráficas integradas (`IntegratedSystemInfo`); 0 si no
    /// hay esa tabla.
    pub vco_integrado_khz: u32,
    /// El brillo lo gobierna la gráfica y no el BIOS.
    pub brillo_por_grafica: bool,
}

/// Un conector de la placa y por dónde le llega la imagen.
#[derive(Clone, Copy, Debug)]
pub struct Camino {
    /// Identificador del objeto del conector, entero.
    pub objeto: u16,
    pub tipo: TipoConector,
    /// Un DVI que además admite doble enlace.
    pub doble_enlace: bool,
    /// Identificador del codificador de la gráfica (`UNIPHY`, `UNIPHY1`…).
    pub codificador: u8,
    /// El segundo enlace del transmisor (B, D o F).
    pub enlace_b: bool,
    /// La línea I²C/AUX, como la piden las órdenes del BIOS.
    pub linea_i2c: Option<u8>,
    /// La pata de enchufe, de 0 a 5.
    pub hpd: Option<u8>,
    /// La placa admite DisplayPort a 5,4 Gb/s por carril en este codificador.
    pub hbr2: bool,
}

/// Los codificadores de la gráfica que se saben manejar.
pub mod codificador {
    pub const DAC1: u8 = 0x15;
    pub const DAC2: u8 = 0x16;
    pub const UNIPHY: u8 = 0x1e;
    pub const UNIPHY1: u8 = 0x20;
    pub const UNIPHY2: u8 = 0x21;
    pub const UNIPHY3: u8 = 0x25;
}

fn fallo(e: atom::Falla) -> Fallo {
    Fallo::from(e.texto)
}

fn tabla<'a>(atom: &'a Atom, indice: usize, nombre: &str) -> Result<(&'a [u8], u8, u8), Fallo> {
    let t = atom.tabla_datos(indice).map_err(fallo)?;
    if t.bytes.len() < 4 {
        return Err(Fallo::protocolo(format!("la tabla {nombre} mide {} bytes", t.bytes.len())));
    }
    Ok((t.bytes, t.formato, t.contenido))
}

/// Los bloques de la parte gráfica (`GFX_Info` 2.x): motores de sombreadores,
/// arreglos por motor y salidas por motor. Es la fuente en Polaris.
pub fn bloques_graficos(atom: &Atom) -> Result<(u32, u32, u32), Fallo> {
    let (bytes, formato, contenido) = tabla(atom, GFX_INFO, "GFX_Info")?;
    match (formato, bytes.get(6), bytes.get(9), bytes.get(10)) {
        (2, Some(&motores), Some(&arreglos), Some(&salidas)) => {
            Ok((u32::from(motores), u32::from(arreglos), u32::from(salidas)))
        }
        _ => Err(Fallo::protocolo(format!("GFX_Info {formato}.{contenido} de {} bytes no se entiende", bytes.len()))),
    }
}

pub fn relojes(atom: &Atom) -> Result<Relojes, Fallo> {
    let (bytes, formato, contenido) = tabla(atom, FIRMWARE_INFO, "FirmwareInfo")?;
    if formato != 2 {
        return Err(Fallo::protocolo(format!("FirmwareInfo {formato}.{contenido}: este módulo entiende la 2.x")));
    }
    let t = Imagen(bytes);
    let l32 = |en: usize| t.u32(en).map_err(fallo).map(|v| v.saturating_mul(10));
    let l16 = |en: usize| t.u16(en).map_err(fallo).map(|v| u32::from(v) * 10);
    let mut r = Relojes {
        motor_khz: l32(8)?,
        memoria_khz: l32(12)?,
        pll_salida_max_khz: l32(32)?,
        pantalla_khz: l32(40)?,
        pll_salida_min_khz: l32(56)?,
        pll_entrada_min_khz: l16(74)?,
        pll_entrada_max_khz: l16(76)?,
        brillo_por_grafica: t.u16(80).map_err(fallo)? & CAPACIDAD_BRILLO_POR_GRAFICA != 0,
        referencia_khz: l16(82)?,
        dp_externo_khz: l16(86)?,
        gpupll_khz: l32(20)?,
        vco_integrado_khz: tabla(atom, INTEGRATED_SYSTEM_INFO, "IntegratedSystemInfo")
            .ok()
            .and_then(|(b, ..)| Imagen(b).u32(8).ok())
            .map_or(0, |v| v.saturating_mul(10)),
    };
    if r.pll_salida_min_khz == 0 {
        r.pll_salida_min_khz = 648_000;
    }
    if r.referencia_khz == 0 || r.pll_salida_max_khz < r.pll_salida_min_khz {
        return Err(Fallo::protocolo(format!(
            "FirmwareInfo: referencia {} kHz y salida del PLL de {} a {} kHz",
            r.referencia_khz, r.pll_salida_min_khz, r.pll_salida_max_khz
        )));
    }
    Ok(r)
}

/// La pata de enchufe que corresponde al identificador de GPIO de un registro.
/// `registro_hpd` es el número de `DC_GPIO_HPD_A`.
fn pata_hpd(atom: &Atom, id: u8, registro_hpd: u32) -> Option<u8> {
    let (bytes, ..) = tabla(atom, GPIO_PIN_LUT, "GPIO_Pin_LUT").ok()?;
    let entrada = bytes.get(4..)?.chunks_exact(4).find(|e| e[3] == id)?;
    if u32::from(u16::from_le_bytes([entrada[0], entrada[1]])) != registro_hpd {
        return None;
    }
    [0u8, 8, 16, 24, 26, 28].iter().position(|&bit| bit == entrada[2]).map(|n| n as u8)
}

fn tipo_de_conector(id: u8) -> Option<(TipoConector, bool)> {
    Some(match id {
        0x01 | 0x03 => (TipoConector::Dvi, false),
        0x02 | 0x04 => (TipoConector::Dvi, true),
        0x05 => (TipoConector::Vga, false),
        0x0c => (TipoConector::Hdmi, false),
        0x0d => (TipoConector::Hdmi, true),
        0x0e => (TipoConector::Lvds, true),
        0x13 => (TipoConector::DisplayPort, false),
        0x14 => (TipoConector::Edp, false),
        0x17 => (TipoConector::UsbC, false),
        _ => return None,
    })
}

/// Un registro y el bit de una pata.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pata {
    pub registro: u32,
    pub bit: u32,
}

/// Las dos líneas de un bus I²C manejadas como patas sueltas: `mascara` las
/// toma del hardware, `salida` las hace salidas (que tiran a cero), `entrada`
/// las lee y `valor` es lo que ponen cuando salen.
#[derive(Clone, Copy, Debug)]
pub struct LineaI2c {
    /// El identificador con el que la nombran los conectores.
    pub id: u8,
    /// La mueve también un motor de I²C, que hay que apartar.
    pub con_motor: bool,
    pub reloj: [Pata; 4],
    pub datos: [Pata; 4],
}

/// Lugar de cada registro dentro de `LineaI2c::reloj` y `datos`.
pub const MASCARA: usize = 0;
pub const SALIDA: usize = 1;
pub const ENTRADA: usize = 2;
pub const VALOR: usize = 3;

/// Las líneas I²C de la placa (`GPIO_I2C_Info`).
pub fn lineas_i2c(atom: &Atom) -> Result<Vec<LineaI2c>, Fallo> {
    let (bytes, ..) = tabla(atom, GPIO_I2C, "GPIO_I2C_Info")?;
    let mut salida = Vec::new();
    for e in bytes.get(4..).unwrap_or(&[]).chunks_exact(27) {
        let registro = |n: usize| u32::from(u16::from_le_bytes([e[2 * n], e[2 * n + 1]]));
        let bit = |n: usize| 1u32.checked_shl(u32::from(e[17 + n])).unwrap_or(0);
        // En la tabla van, para reloj y datos: máscara, salida, entrada y valor.
        let linea = LineaI2c {
            id: e[16],
            con_motor: e[16] & 0x80 != 0,
            reloj: core::array::from_fn(|n| Pata { registro: registro(n), bit: bit(n) }),
            datos: core::array::from_fn(|n| Pata { registro: registro(4 + n), bit: bit(4 + n) }),
        };
        if linea.reloj[MASCARA].registro != 0 {
            salida.push(linea);
        }
    }
    Ok(salida)
}

/// Los registros (tipo y posición) que cuelgan de `objeto` en la tabla de
/// objetos que empieza en `en`. Van seguidos hasta uno de tamaño cero o de tipo
/// desconocido.
fn registros(t: &Imagen<'_>, en: usize, objeto: u16) -> Vec<(u8, usize)> {
    let mut salida = Vec::new();
    for n in 0..usize::from(t.u8(en).unwrap_or(0)) {
        let entrada = en + 4 + 8 * n;
        if t.u16(entrada).ok() != Some(objeto) {
            continue;
        }
        let Ok(mut registro) = t.u16(entrada + 4).map(usize::from) else { break };
        for _ in 0..32 {
            let (Ok(clase), Ok(tam)) = (t.u8(registro), t.u8(registro + 1)) else { break };
            if tam == 0 || clase == 0 || clase > REGISTRO_ULTIMO {
                break;
            }
            salida.push((clase, registro));
            registro += usize::from(tam);
        }
        break;
    }
    salida
}

/// Los conectores de la placa. `registro_hpd` es el número de `DC_GPIO_HPD_A`.
pub fn caminos(atom: &Atom, registro_hpd: u32) -> Result<Vec<Camino>, Fallo> {
    let (bytes, formato, contenido) = tabla(atom, OBJECT_HEADER, "Object_Header")?;
    if contenido < 2 {
        return Err(Fallo::protocolo(format!("Object_Header {formato}.{contenido}: sin tabla de caminos")));
    }
    let t = Imagen(bytes);
    let u8_en = |en: usize| t.u8(en).map_err(fallo);
    let u16_en = |en: usize| t.u16(en).map_err(fallo);
    let soportados = u16_en(4)?;
    let conectores = usize::from(u16_en(6)?);
    let codificadores = usize::from(u16_en(10)?);
    let caminos = usize::from(u16_en(14)?);

    let mut salida = Vec::new();
    let mut en = caminos.saturating_add(4);
    for _ in 0..u8_en(caminos)? {
        let dispositivo = u16_en(en)?;
        let largo = usize::from(u16_en(en + 2)?);
        if largo < 8 {
            return Err(Fallo::protocolo(format!("Object_Header: un camino dice medir {largo} bytes")));
        }
        let siguiente = en + largo;
        let objeto = u16_en(en + 4)?;
        let tipo = tipo_de_conector(objeto as u8);
        if dispositivo & soportados == 0 {
            en = siguiente;
            continue;
        }
        let Some((tipo, doble_enlace)) = tipo else {
            en = siguiente;
            continue;
        };
        // El primer codificador del camino es el de la gráfica.
        let mut codificador = None;
        for n in 0..(largo - 8) / 2 {
            let id = u16_en(en + 8 + 2 * n)?;
            if id >> 12 & 7 == OBJETO_CODIFICADOR {
                codificador = Some(id);
                break;
            }
        }
        en = siguiente;
        let Some(id_codificador) = codificador else { continue };
        let (codificador, enlace_b) = (id_codificador as u8, id_codificador >> 8 & 7 == 2);

        let mut camino = Camino {
            objeto,
            tipo,
            doble_enlace,
            codificador,
            enlace_b,
            linea_i2c: None,
            hpd: None,
            hbr2: false,
        };
        for (clase, registro) in registros(&t, conectores, objeto) {
            match clase {
                REGISTRO_I2C => camino.linea_i2c = Some(u8_en(registro + 2)?),
                REGISTRO_HPD => camino.hpd = pata_hpd(atom, u8_en(registro + 2)?, registro_hpd),
                _ => {}
            }
        }
        for (clase, registro) in registros(&t, codificadores, id_codificador) {
            if clase == REGISTRO_CAPACIDAD {
                camino.hbr2 = u16_en(registro + 2)? & CAPACIDAD_HBR2 != 0;
            }
        }
        salida.push(camino);
    }
    Ok(salida)
}

/// El modo de un panel LVDS según `LCD_Info`.
pub fn modo_del_panel(atom: &Atom) -> Option<Modo> {
    let (bytes, ..) = tabla(atom, LCD_INFO, "LCD_Info").ok()?;
    let t = Imagen(bytes);
    // Un `ATOM_DTD_FORMAT` detrás de la cabecera.
    let campo = |n: usize| t.u16(4 + 2 * n).ok().map(u32::from);
    let (reloj, ancho, h_blanco) = (campo(0)?, campo(1)?, campo(2)?);
    let (alto, v_blanco) = (campo(3)?, campo(4)?);
    let (h_desp, h_sinc, v_desp, v_sinc) = (campo(5)?, campo(6)?, campo(7)?, campo(8)?);
    // Detrás de los dos tamaños en milímetros y los dos bordes.
    let varios = t.u16(4 + 24).ok()?;
    if reloj == 0 || ancho == 0 || alto == 0 {
        return None;
    }
    Some(Modo {
        ancho,
        alto,
        reloj_khz: reloj * 10,
        h_total: ancho + h_blanco,
        h_sinc_inicio: ancho + h_desp,
        h_sinc_fin: ancho + h_desp + h_sinc,
        v_total: alto + v_blanco,
        v_sinc_inicio: alto + v_desp,
        v_sinc_fin: alto + v_desp + v_sinc,
        h_positivo: varios & 0x02 == 0,
        v_positivo: varios & 0x04 == 0,
        entrelazado: varios & 0x80 != 0,
        vic: 0,
        preferido: true,
    })
}
