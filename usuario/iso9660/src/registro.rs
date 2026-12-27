//! El registro de directorio (ECMA-119, 9.1) y las entradas de Rock Ridge y
//! SUSP que van en su zona de uso del sistema.

use alloc::vec::Vec;

use comun::archivos::Tiempo;

pub const OCULTO_EXISTENCIA: u8 = 1 << 2;
pub const DIRECTORIO: u8 = 1 << 1;
pub const HAY_MAS_TROZOS: u8 = 1 << 7;

/// Un número de 32 bits grabado en los dos órdenes: se lee el pequeño.
pub fn par32(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

#[derive(Clone, Debug)]
pub struct Registro {
    /// Bytes que ocupa el registro.
    pub largo: usize,
    /// Primer bloque de los datos (ya pasados los atributos extendidos).
    pub bloque: u64,
    pub tamano: u64,
    pub banderas: u8,
    pub intercalado: bool,
    pub nombre: Vec<u8>,
    pub uso: Vec<u8>,
    pub fecha: Tiempo,
}

impl Registro {
    /// `None` si no es un registro entero y coherente.
    pub fn leer(b: &[u8]) -> Option<Registro> {
        let largo = usize::from(*b.first()?);
        let b = b.get(..largo)?;
        if largo < 34 {
            return None;
        }
        let largo_nombre = usize::from(b[32]);
        let nombre = b.get(33..33 + largo_nombre)?.to_vec();
        // Un byte de relleno si el nombre es de largo par.
        let uso = b.get(33 + largo_nombre + (1 - largo_nombre % 2)..).unwrap_or(&[]).to_vec();
        Some(Registro {
            largo,
            bloque: u64::from(par32(b, 2)) + u64::from(b[1]),
            tamano: u64::from(par32(b, 10)),
            banderas: b[25],
            intercalado: b[26] != 0 || b[27] != 0,
            nombre,
            uso,
            fecha: fecha(&b[18..25]),
        })
    }

    pub fn es_directorio(&self) -> bool {
        self.banderas & DIRECTORIO != 0
    }
}

/// Días desde 1970 de una fecha gregoriana.
fn dias(anio: i64, mes: i64, dia: i64) -> i64 {
    let a = if mes <= 2 { anio - 1 } else { anio };
    let era = a.div_euclid(400);
    let de_era = a - era * 400;
    let del_anio = (153 * ((mes + 9) % 12) + 2) / 5 + dia - 1;
    let dia_de_era = de_era * 365 + de_era / 4 - de_era / 100 + del_anio;
    era * 146_097 + dia_de_era - 719_468
}

/// Los siete bytes de una fecha de registro; ceros si no la dice.
pub fn fecha(b: &[u8]) -> Tiempo {
    let &[anio, mes, dia, hora, minuto, segundo, huso, ..] = b else { return Tiempo::ORIGEN };
    if !(1..=12).contains(&mes) || !(1..=31).contains(&dia) {
        return Tiempo::ORIGEN;
    }
    let d = dias(1900 + i64::from(anio), i64::from(mes), i64::from(dia));
    let s = d * 86_400 + i64::from(hora) * 3600 + i64::from(minuto) * 60 + i64::from(segundo);
    // El huso va en cuartos de hora al este de Greenwich.
    Tiempo::de_segundos(s - i64::from(huso as i8) * 900)
}

/// La fecha larga de 17 bytes (`AAAAMMDDHHMMSScc` y el huso).
fn fecha_larga(b: &[u8]) -> Tiempo {
    let Some(b) = b.get(..17) else { return Tiempo::ORIGEN };
    let n = |d: usize, cuantos: usize| b[d..d + cuantos].iter().fold(0i64, |n, c| n * 10 + i64::from(c.wrapping_sub(b'0').min(9)));
    let (mes, dia) = (n(4, 2), n(6, 2));
    if !(1..=12).contains(&mes) || !(1..=31).contains(&dia) {
        return Tiempo::ORIGEN;
    }
    let s = dias(n(0, 4), mes, dia) * 86_400 + n(8, 2) * 3600 + n(10, 2) * 60 + n(12, 2);
    Tiempo::nuevo(s - i64::from(b[16] as i8) * 900, (n(14, 2) * 10_000_000) as u32)
}

/// Lo que dijo Rock Ridge de un registro.
#[derive(Clone, Debug, Default)]
pub struct RockRidge {
    pub modo: Option<u32>,
    pub enlaces: u32,
    pub dueno: u32,
    pub grupo: u32,
    pub aparato: Option<(u32, u32)>,
    pub nombre: Vec<u8>,
    pub simbolico: Vec<u8>,
    /// El `SL` anterior quedó a media componente.
    componente_abierta: bool,
    /// `CL`: el directorio está en otro lugar, en este bloque.
    pub hijo: Option<u32>,
    /// `PL`: el padre verdadero de un directorio reubicado.
    pub padre: Option<u32>,
    /// `RE`: aparece aquí por reubicado y no se lista.
    pub reubicado: bool,
    /// `ZF`: contenido comprimido (zisofs), que no se lee.
    pub comprimido: bool,
    pub creacion: Option<Tiempo>,
    pub modificacion: Option<Tiempo>,
    pub acceso: Option<Tiempo>,
    pub cambio: Option<Tiempo>,
}

/// Lo que sigue en otro sitio (`CE`).
#[derive(Clone, Copy, Debug)]
pub struct Continuacion {
    pub bloque: u32,
    pub desplazamiento: u32,
    pub largo: u32,
}

impl RockRidge {
    /// Suma las entradas de una zona; devuelve su continuación, si la hay.
    pub fn sumar(&mut self, mut zona: &[u8]) -> Option<Continuacion> {
        let mut sigue = None;
        while zona.len() >= 4 {
            let largo = usize::from(zona[2]);
            if largo < 4 || largo > zona.len() {
                break;
            }
            let (e, resto) = zona.split_at(largo);
            zona = resto;
            match &e[..2] {
                b"ST" => break,
                b"CE" if e.len() >= 28 => sigue = Some(Continuacion { bloque: par32(e, 4), desplazamiento: par32(e, 12), largo: par32(e, 20) }),
                b"PX" if e.len() >= 36 => {
                    self.modo = Some(par32(e, 4));
                    self.enlaces = par32(e, 12);
                    self.dueno = par32(e, 20);
                    self.grupo = par32(e, 28);
                }
                b"PN" if e.len() >= 20 => self.aparato = Some((par32(e, 4), par32(e, 12))),
                b"NM" if e.len() >= 5 => {
                    // Bits 1 y 2: el nombre es «.» o «..», que ya se sabe.
                    if e[4] & 6 == 0 && self.nombre.len() + e.len() <= 1024 {
                        self.nombre.extend_from_slice(&e[5..]);
                    }
                }
                b"SL" if e.len() >= 5 => self.sumar_enlace(&e[5..]),
                b"CL" if e.len() >= 12 => self.hijo = Some(par32(e, 4)),
                b"PL" if e.len() >= 12 => self.padre = Some(par32(e, 4)),
                b"RE" => self.reubicado = true,
                b"ZF" => self.comprimido = true,
                b"TF" if e.len() >= 5 => self.sumar_tiempos(e[4], &e[5..]),
                _ => {}
            }
        }
        sigue
    }

    /// Las componentes de un enlace: banderas, largo y texto. Bits: 1 sigue en
    /// la próxima, 2 «.», 4 «..», 8 la raíz.
    fn sumar_enlace(&mut self, mut c: &[u8]) {
        while c.len() >= 2 {
            let (banderas, largo) = (c[0], usize::from(c[1]));
            let Some(texto) = c.get(2..2 + largo) else { return };
            c = &c[2 + largo..];
            if self.simbolico.len() + largo > 4096 {
                return;
            }
            if !self.componente_abierta && !self.simbolico.is_empty() && self.simbolico.last() != Some(&b'/') {
                self.simbolico.push(b'/');
            }
            if banderas & 8 != 0 {
                self.simbolico.clear();
                self.simbolico.push(b'/');
            } else if banderas & 4 != 0 {
                self.simbolico.extend_from_slice(b"..");
            } else if banderas & 2 != 0 {
                self.simbolico.push(b'.');
            } else {
                self.simbolico.extend_from_slice(texto);
            }
            self.componente_abierta = banderas & 1 != 0;
        }
    }

    /// `TF`: los tiempos presentes van en el orden de sus bits.
    fn sumar_tiempos(&mut self, banderas: u8, mut t: &[u8]) {
        let largo = if banderas & 0x80 != 0 { 17 } else { 7 };
        for bit in 0..7 {
            if banderas & (1 << bit) == 0 {
                continue;
            }
            let Some(este) = t.get(..largo) else { return };
            t = &t[largo..];
            let cuando = Some(if largo == 17 { fecha_larga(este) } else { fecha(este) });
            match bit {
                0 => self.creacion = cuando,
                1 => self.modificacion = cuando,
                2 => self.acceso = cuando,
                3 => self.cambio = cuando,
                _ => {}
            }
        }
    }
}
