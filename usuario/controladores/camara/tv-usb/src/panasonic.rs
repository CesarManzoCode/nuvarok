//! Los demoduladores MN88472 y MN88473 de Panasonic (DVB-T, T2 y C), que
//! acompañan al RTL2832U en las placas con R828D. Tienen tres bancos, cada
//! uno en su dirección I²C.

use alloc::format;

use controlador::familias::camara::{EstadoSenal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};

use crate::comun::{Bus, argumento, decibelios};

const BANCO0: u8 = 0x18;
const BANCO1: u8 = 0x1a;
/// Este no admite escribir ni leer varios registros seguidos.
const BANCO2: u8 = 0x1c;
/// Lo que el puente escribe de una vez, sin contar el registro.
const TROZO: usize = 21;

#[derive(Clone, Copy, PartialEq)]
pub enum Modelo {
    Mn88472,
    Mn88473,
}

pub struct Panasonic {
    modelo: Modelo,
    sistema: Option<Sistema>,
}

fn escribir(bus: &mut dyn Bus, banco: u8, registro: u8, valor: u8) -> Result<(), Fallo> {
    bus.enviar(banco, &[registro, valor])
}

/// Registro a registro desde `registro`.
fn seguidos(bus: &mut dyn Bus, banco: u8, registro: u8, valores: &[u8]) -> Result<(), Fallo> {
    for (i, &v) in valores.iter().enumerate() {
        escribir(bus, banco, registro.wrapping_add(i as u8), v)?;
    }
    Ok(())
}

fn leer(bus: &mut dyn Bus, banco: u8, registro: u8) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    bus.preguntar(banco, registro, &mut b)?;
    Ok(b[0])
}

fn par(bus: &mut dyn Bus, banco: u8, registro: u8) -> Result<u16, Fallo> {
    let alto = leer(bus, banco, registro)?;
    let bajo = leer(bus, banco, registro.wrapping_add(1))?;
    Ok(u16::from_be_bytes([alto, bajo]))
}

impl Panasonic {
    pub fn nuevo(modelo: Modelo) -> Panasonic {
        Panasonic { modelo, sistema: None }
    }

    pub fn nombre(&self) -> &'static str {
        match self.modelo {
            Modelo::Mn88472 => "MN88472",
            Modelo::Mn88473 => "MN88473",
        }
    }

    fn cristal(&self) -> u64 {
        match self.modelo {
            Modelo::Mn88472 => 20_500_000,
            Modelo::Mn88473 => 25_000_000,
        }
    }

    pub fn iniciar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        if self.modelo == Modelo::Mn88472 {
            for r in [0x05, 0x0b, 0x0c] {
                escribir(bus, BANCO2, r, 0x00)?;
            }
        }
        // El bit 0 dice que aún no corre ningún firmware.
        if leer(bus, BANCO0, 0xf5)? & 0x01 != 0 {
            let nombre = match self.modelo {
                Modelo::Mn88472 => "dvb-demod-mn88472-02.fw",
                Modelo::Mn88473 => "dvb-demod-mn88473-01.fw",
            };
            let datos = firmware.leer(nombre)?;
            escribir(bus, BANCO0, 0xf5, 0x03)?;
            for trozo in datos.chunks(TROZO) {
                let mut b = [0u8; TROZO + 1];
                b[0] = 0xf6;
                b[1..1 + trozo.len()].copy_from_slice(trozo);
                bus.enviar(BANCO0, &b[..1 + trozo.len()]).map_err(|e| e.en("cargar el firmware del demodulador"))?;
            }
            if leer(bus, BANCO0, 0xf8)? & 0x10 != 0 {
                return Err(Fallo::protocolo(format!("{nombre}: el {} dice que llegó mal", self.nombre())));
            }
            escribir(bus, BANCO0, 0xf5, 0x00)?;
            diario.anotar(format!("{}: firmware {nombre} en marcha", self.nombre()));
        }
        // El transporte sale en serie.
        match self.modelo {
            Modelo::Mn88472 => {
                escribir(bus, BANCO2, 0x08, 0x1d)?;
                escribir(bus, BANCO0, 0xd9, 0xe3)
            }
            Modelo::Mn88473 => {
                escribir(bus, BANCO2, 0x09, 0x08)?;
                escribir(bus, BANCO2, 0x08, 0x1d)
            }
        }
    }

    /// El sintonizador ha de estar ya entregando en `fi_hz`.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros, fi_hz: u32) -> Result<(), Fallo> {
        let orden: u8 = match p.sistema {
            Sistema::DvbT => 0x02,
            Sistema::DvbT2 => 0x03,
            Sistema::DvbC => 0x04,
            s => return Err(Fallo::no_soportado(&format!("{s:?} en el {}", self.nombre()))),
        };
        self.sistema = None;
        let cristal = self.cristal();
        let fi = ((u64::from(fi_hz) * 0x100_0000 + cristal / 2) / cristal).to_be_bytes();
        let fi = [fi[5], fi[6], fi[7]];
        match self.modelo {
            Modelo::Mn88472 => sintonizar_472(bus, p, orden, fi)?,
            Modelo::Mn88473 => sintonizar_473(bus, p, orden, fi)?,
        }
        // Se reinicia su máquina de estados.
        escribir(bus, BANCO2, 0xf8, 0x9f)?;
        self.sistema = Some(p.sistema);
        Ok(())
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let Some(sistema) = self.sistema else { return Ok(EstadoSenal::default()) };
        // El grado al que llegó: 0 nada, 1 portadora, 2 corrección, 3 enganche.
        let grado = match (self.modelo, sistema) {
            (Modelo::Mn88472, Sistema::DvbT) => u8::from(leer(bus, BANCO0, 0x7f)? & 0x0f >= 0x09) * 3,
            (Modelo::Mn88472, Sistema::DvbT2) => grado_t2(leer(bus, BANCO2, 0x92)?),
            (Modelo::Mn88472, _) => u8::from(leer(bus, BANCO1, 0x84)? & 0x0f >= 0x08) * 3,
            (Modelo::Mn88473, Sistema::DvbT) => {
                let v = leer(bus, BANCO0, 0x62)?;
                match (v & 0xa0, v & 0x0f) {
                    (0, 9..) => 3,
                    (0, 3..) => 1,
                    _ => 0,
                }
            }
            (Modelo::Mn88473, Sistema::DvbT2) => {
                let v = leer(bus, BANCO2, 0x8b)?;
                if v & 0x40 == 0 { grado_t2(v) } else { 0 }
            }
            (Modelo::Mn88473, _) => {
                if leer(bus, BANCO1, 0x85)? & 0x40 == 0 && leer(bus, BANCO1, 0x89)? & 0x01 != 0 { 3 } else { 0 }
            }
        };
        let mut e = EstadoSenal {
            senal: grado >= 1,
            portadora: grado >= 1,
            sincronia: grado >= 3,
            bloqueo: grado >= 3,
            ..Default::default()
        };
        if grado >= 2 {
            e.ruido_mdb = self.ruido(bus, sistema)?.and_then(|r| i32::try_from(r).ok());
        }
        if grado >= 3 && self.modelo == Modelo::Mn88473 && sistema != Sistema::DvbT2 {
            let mut b = [0u8; 5];
            bus.preguntar(BANCO0, 0x92, &mut b)?;
            let mal = u64::from(u32::from_be_bytes([0, b[0], b[1], b[2]]));
            let mirados = u64::from(u16::from_be_bytes([b[3], b[4]])) * 8 * 204;
            e.errores_bit = mal.saturating_mul(1_000_000_000).checked_div(mirados);
        }
        Ok(e)
    }

    /// La relación portadora/ruido, en milésimas de dB.
    fn ruido(&self, bus: &mut dyn Bus, sistema: Sistema) -> Result<Option<i64>, Fallo> {
        let viejo = self.modelo == Modelo::Mn88472;
        Ok(match sistema {
            Sistema::DvbT => {
                let v = par(bus, BANCO0, if viejo { 0x9c } else { 0x8f })?;
                (v != 0).then(|| decibelios(65536) - decibelios(u32::from(v)) + 2000)
            }
            Sistema::DvbT2 => {
                let primero = if viejo { 0xbc } else { 0xb7 };
                let dos_antenas = leer(bus, BANCO2, primero)? & 0x04 != 0;
                let v = par(bus, BANCO2, primero + 1)?;
                (v != 0).then(|| {
                    if dos_antenas {
                        decibelios(16384) - decibelios(u32::from(v)) - 6000
                    } else {
                        decibelios(65536) - decibelios(u32::from(v)) + 2000
                    }
                })
            }
            _ => {
                let mut b = [0u8; 4];
                bus.preguntar(BANCO1, 0xa1, &mut b)?;
                let senal = u32::from(u16::from_be_bytes([b[0], b[1]]));
                let ruido = u32::from(u16::from_be_bytes([b[2], b[3]]));
                (senal != 0 && ruido != 0).then(|| decibelios(8) + decibelios(senal) - decibelios(ruido))
            }
        })
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.sistema = None;
        if self.modelo == Modelo::Mn88472 {
            escribir(bus, BANCO2, 0x0c, 0x30)?;
            escribir(bus, BANCO2, 0x0b, 0x30)?;
        }
        escribir(bus, BANCO2, 0x05, 0x3e)
    }

    /// Tras cortar la corriente no está sintonizado.
    pub fn olvidar(&mut self) {
        self.sistema = None;
    }
}

fn grado_t2(v: u8) -> u8 {
    match v & 0x0f {
        0x0d.. => 3,
        0x0a.. => 2,
        0x07.. => 1,
        _ => 0,
    }
}

fn ancho_no(modelo: &str, ancho: u32) -> Fallo {
    argumento(format!("el {modelo} no recibe canales de {ancho} Hz"))
}

fn sintonizar_472(bus: &mut dyn Bus, p: &Parametros, orden: u8, fi: [u8; 3]) -> Result<(), Fallo> {
    let cable = p.sistema == Sistema::DvbC;
    let (codigo, filtro): (u8, Option<[u8; 7]>) = match p.ancho_hz {
        _ if cable => (0x00, None),
        5_000_000 => (0x03, Some([0xe5, 0x99, 0x9a, 0x1b, 0xa9, 0x1b, 0xa9])),
        6_000_000 => (0x02, Some([0xbf, 0x55, 0x55, 0x15, 0x6b, 0x15, 0x6b])),
        7_000_000 => (0x01, Some([0xa4, 0x00, 0x00, 0x0f, 0x2c, 0x0f, 0x2c])),
        8_000_000 => (0x00, Some([0x8f, 0x80, 0x00, 0x08, 0xee, 0x08, 0xee])),
        a => return Err(ancho_no("MN88472", a)),
    };
    seguidos(bus, BANCO2, 0x00, &[0x66, 0x00, 0x01, orden, codigo])?;
    seguidos(bus, BANCO2, 0x10, &fi)?;
    if let Some(f) = filtro {
        seguidos(bus, BANCO2, 0x13, &f)?;
    }
    let (b4, cd, d4, d6) = match p.sistema {
        Sistema::DvbT => (0x00, 0x1f, 0x0a, 0x48),
        Sistema::DvbT2 => (0xf6, 0x01, 0x09, 0x46),
        _ => (0x00, 0x17, 0x09, 0x48),
    };
    for (r, v) in [(0xb4, b4), (0xcd, cd), (0xd4, d4), (0xd6, d6)] {
        escribir(bus, BANCO0, r, v)?;
    }
    match p.sistema {
        Sistema::DvbT => {
            escribir(bus, BANCO0, 0x07, 0x26)?;
            escribir(bus, BANCO0, 0x00, 0xba)?;
            escribir(bus, BANCO0, 0x01, 0x13)?;
        }
        Sistema::DvbT2 => {
            escribir(bus, BANCO2, 0x2b, 0x13)?;
            escribir(bus, BANCO2, 0x4f, 0x05)?;
            escribir(bus, BANCO1, 0xf6, 0x05)?;
            escribir(bus, BANCO2, 0x32, p.flujo.unwrap_or(0))?;
        }
        _ => {}
    }
    Ok(())
}

fn sintonizar_473(bus: &mut dyn Bus, p: &Parametros, orden: u8, fi: [u8; 3]) -> Result<(), Fallo> {
    let cable = p.sistema == Sistema::DvbC;
    let filtro: Option<[u8; 7]> = match p.ancho_hz {
        _ if cable => None,
        6_000_000 => Some([0xe9, 0x55, 0x55, 0x1c, 0x29, 0x1c, 0x29]),
        7_000_000 => Some([0xc8, 0x00, 0x00, 0x17, 0x0a, 0x17, 0x0a]),
        8_000_000 => Some([0xaf, 0x00, 0x00, 0x11, 0xec, 0x11, 0xec]),
        a => return Err(ancho_no("MN88473", a)),
    };
    let (r2d, d2) = if p.sistema == Sistema::DvbT { (0x23, 0x2a) } else { (0x3b, 0x29) };
    for (r, v) in [(0x05, 0x00), (0xfb, 0x13), (0xef, 0x13), (0xf9, 0x13)] {
        escribir(bus, BANCO2, r, v)?;
    }
    seguidos(bus, BANCO2, 0x00, &[0x18, 0x01, 0x21, orden])?;
    escribir(bus, BANCO2, 0x0b, 0x00)?;
    seguidos(bus, BANCO2, 0x10, &fi)?;
    match filtro {
        Some(f) => seguidos(bus, BANCO2, 0x13, &f)?,
        None => bus.enviar(BANCO1, &[0x10, 0x10, 0xab, 0x0d, 0xae, 0x1d, 0x9d])?,
    }
    escribir(bus, BANCO2, 0x2d, r2d)?;
    escribir(bus, BANCO2, 0x2e, 0x00)?;
    escribir(bus, BANCO2, 0x56, 0x0d)?;
    bus.enviar(BANCO0, &[0x01, 0xba, 0x13, 0x80, 0xba, 0x91, 0xdd, 0xe7, 0x28])?;
    for (r, v) in
        [(0x0a, 0x1a), (0x13, 0x1f), (0x19, 0x03), (0x1d, 0xb0), (0x2a, 0x72), (0x2d, 0x00), (0x3c, 0x00), (0x3f, 0xf8)]
    {
        escribir(bus, BANCO0, r, v)?;
    }
    bus.enviar(BANCO0, &[0x40, 0xf4, 0x08])?;
    escribir(bus, BANCO0, 0xd2, d2)?;
    escribir(bus, BANCO0, 0xd4, 0x55)?;
    escribir(bus, BANCO1, 0xbe, 0x08)?;
    escribir(bus, BANCO0, 0xb2, 0x37)?;
    escribir(bus, BANCO0, 0xd7, 0x04)?;
    if p.sistema == Sistema::DvbT2 {
        escribir(bus, BANCO2, 0x36, p.flujo.unwrap_or(0))?;
    }
    Ok(())
}
