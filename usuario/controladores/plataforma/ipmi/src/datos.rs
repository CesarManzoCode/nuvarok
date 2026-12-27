//! Lo que guarda el BMC: el repositorio de sensores (SDR), el registro de
//! sucesos (SEL) y la ficha de la máquina (FRU).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::Magnitud;

/// Un sensor con lectura de umbrales, sacado de su registro SDR.
pub struct SensorIpmi {
    pub numero: u8,
    pub lun: u8,
    pub nombre: String,
    pub magnitud: Magnitud,
    /// Cómo viene el byte: 0 sin signo, 1 complemento a uno, 2 a dos.
    formato: u8,
    m: i64,
    b: i64,
    exp_r: i32,
    exp_b: i32,
    /// Crítico bajo, no crítico alto y crítico alto, en crudo, si se leen.
    pub critico: Option<u8>,
    pub maximo: Option<u8>,
    pub minimo: Option<u8>,
}

fn con_signo(v: u32, bits: u32) -> i32 {
    ((v << (32 - bits)) as i32) >> (32 - bits)
}

/// La unidad base de IPMI (tabla 43-15) como magnitud.
fn magnitud(unidad: u8) -> Option<Magnitud> {
    Some(match unidad {
        1 => Magnitud::Temperatura,
        4 => Magnitud::Tension,
        5 => Magnitud::Corriente,
        6 => Magnitud::Potencia,
        18 => Magnitud::Giro,
        _ => return None,
    })
}

fn potencia10(v: i64, e: i32) -> i64 {
    if e >= 0 {
        v.saturating_mul(10i64.saturating_pow(e.min(18) as u32))
    } else {
        v / 10i64.saturating_pow((-e).min(18) as u32)
    }
}

impl SensorIpmi {
    /// y = (M·x + B·10^Bexp)·10^Rexp, en la unidad de la magnitud (milésimas
    /// salvo el giro).
    pub fn convertir(&self, crudo: u8) -> i64 {
        let x = match self.formato {
            1 if crudo & 0x80 != 0 => -i64::from(!crudo),
            2 => i64::from(crudo as i8),
            _ => i64::from(crudo),
        };
        let milesimas = if self.magnitud == Magnitud::Giro { 0 } else { 3 };
        let suma = self.m * x * 1_000_000 + potencia10(self.b * 1_000_000, self.exp_b);
        potencia10(suma, self.exp_r + milesimas) / 1_000_000
    }

    /// De un registro completo (tipo 1) con fórmula lineal; los compactos y los
    /// no lineales no dan valor y se dejan.
    pub fn de_registro(r: &[u8]) -> Option<SensorIpmi> {
        // Tipo de evento 1: sensor de umbrales.
        if *r.get(3)? != 0x01 || *r.get(13)? != 0x01 || r.get(23)? & 0x7f != 0 {
            return None;
        }
        let campo = |i: usize| r.get(i).copied().map(u32::from);
        let largo = usize::from(*r.get(47)? & 0x1f);
        let texto = r.get(48..(48 + largo).min(r.len())).unwrap_or(&[]);
        let numero = *r.get(7)?;
        let nombre = if r.get(47)? >> 6 == 3 && !texto.is_empty() {
            String::from_utf8_lossy(texto).trim_end_matches('\0').into()
        } else {
            format!("sensor {}", numero)
        };
        // Qué umbrales se pueden leer (byte 19 del registro).
        let legibles = *r.get(18)?;
        let umbral = |bit: u8, i: usize| (legibles & bit != 0).then(|| r.get(i).copied()).flatten();
        Some(SensorIpmi {
            numero,
            lun: r.get(6)? & 0x03,
            nombre,
            magnitud: magnitud(*r.get(21)?)?,
            formato: r.get(20)? >> 6,
            m: i64::from(con_signo(campo(24)? | (campo(25)? & 0xc0) << 2, 10)),
            b: i64::from(con_signo(campo(26)? | (campo(27)? & 0xc0) << 2, 10)),
            exp_r: con_signo(campo(29)? >> 4, 4),
            exp_b: con_signo(campo(29)? & 0x0f, 4),
            maximo: umbral(0x08, 38),
            critico: umbral(0x10, 37),
            minimo: umbral(0x02, 40),
        })
    }
}

/// Un registro del SEL en una línea.
pub fn suceso(r: &[u8]) -> Option<String> {
    let id = u16::from_le_bytes([*r.first()?, *r.get(1)?]);
    let tipo = *r.get(2)?;
    if tipo != 0x02 {
        return Some(format!("SEL {:#06x}: registro OEM de tipo {:#04x}: {:02x?}", id, tipo, r.get(3..)?));
    }
    let hora = u32::from_le_bytes(r.get(3..7)?.try_into().ok()?);
    Some(format!(
        "SEL {:#06x}: hora {} s, sensor de tipo {:#04x} número {}, evento {:#04x}{}, datos {:02x?}",
        id,
        hora,
        r.get(10)?,
        r.get(11)?,
        r.get(12)? & 0x7f,
        if r.get(12)? & 0x80 != 0 { " (se retira)" } else { "" },
        r.get(13..16)?
    ))
}

/// Los textos de un área de la FRU desde `i`, con sus campos tipo/largo.
fn textos(area: &[u8], mut i: usize, nombres: &[&str], salida: &mut Vec<String>) {
    for nombre in nombres {
        let Some(&tl) = area.get(i) else { return };
        if tl == 0xc1 {
            return;
        }
        let largo = usize::from(tl & 0x3f);
        let Some(datos) = area.get(i + 1..i + 1 + largo) else { return };
        i += 1 + largo;
        let texto: String = match tl >> 6 {
            3 => String::from_utf8_lossy(datos).into(),
            // Seis bits por letra, desde el espacio.
            2 => (0..largo * 8 / 6)
                .map(|n| {
                    let bit = n * 6;
                    let par = u16::from(datos[bit / 8]) | u16::from(datos.get(bit / 8 + 1).copied().unwrap_or(0)) << 8;
                    char::from(0x20 + ((par >> (bit % 8)) & 0x3f) as u8)
                })
                .collect(),
            _ => format!("{:02x?}", datos),
        };
        let texto = texto.trim_end_matches(['\0', ' ']);
        if !texto.is_empty() {
            salida.push(format!("{}: {}", nombre, texto));
        }
    }
}

/// La ficha de la placa y del producto.
pub fn ficha(fru: &[u8]) -> Vec<String> {
    let mut salida = Vec::new();
    if fru.first() != Some(&1) {
        return salida;
    }
    let area = |i: usize| -> Option<&[u8]> {
        let desde = usize::from(*fru.get(i)?) * 8;
        if desde == 0 {
            return None;
        }
        let largo = usize::from(*fru.get(desde + 1)?) * 8;
        fru.get(desde..(desde + largo).min(fru.len()))
    };
    if let Some(a) = area(3) {
        textos(a, 6, &["fabricante de la placa", "placa", "serie de la placa", "pieza de la placa"], &mut salida);
    }
    if let Some(a) = area(4) {
        textos(a, 3, &["fabricante", "producto", "pieza", "versión", "serie", "inventario"], &mut salida);
    }
    salida
}
