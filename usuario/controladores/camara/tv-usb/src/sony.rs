//! El demodulador CXD2837ER de Sony (DVB-T, T2 y C), que acompaña al RTL2832U
//! en placas con R828D. Sus registros van por bancos, que se eligen en el
//! registro 0, en dos direcciones I²C: la del sistema y la del demodulador.

use alloc::format;

use controlador::familias::camara::{EstadoSenal, Parametros, Sistema};
use controlador::{Fallo, espera};

use crate::comun::{Bus, argumento, decibelios};

const X: u8 = 0x6e;
const T: u8 = 0x6c;
/// El divisor de la frecuencia intermedia con el cristal de 20,5 MHz.
const RELOJ_FI: u64 = 41_000_000;

pub struct Sony {
    /// El sistema con el demodulador en marcha.
    activo: Option<Sistema>,
}

fn escribir(bus: &mut dyn Bus, dir: u8, registro: u8, datos: &[u8]) -> Result<(), Fallo> {
    let mut b = [0u8; 8];
    b[0] = registro;
    let n = datos.len().min(b.len() - 1);
    b[1..1 + n].copy_from_slice(&datos[..n]);
    bus.enviar(dir, &b[..1 + n])
}

fn leer(bus: &mut dyn Bus, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
    bus.preguntar(T, registro, destino)
}

fn banco(bus: &mut dyn Bus, n: u8) -> Result<(), Fallo> {
    escribir(bus, T, 0x00, &[n])
}

/// Cambia en el demodulador los bits de `mascara`.
fn bits(bus: &mut dyn Bus, registro: u8, valor: u8, mascara: u8) -> Result<(), Fallo> {
    let mut b = [0u8; 1];
    leer(bus, registro, &mut b)?;
    escribir(bus, T, registro, &[valor & mascara | b[0] & !mascara])
}

fn tanda(bus: &mut dyn Bus, lista: &[(u8, u8)]) -> Result<(), Fallo> {
    for &(r, v) in lista {
        escribir(bus, T, r, &[v])?;
    }
    Ok(())
}

impl Sony {
    pub fn nuevo() -> Sony {
        Sony { activo: None }
    }

    /// De apagado a dormido, con la configuración de la placa.
    pub fn iniciar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.activo = None;
        escribir(bus, X, 0x00, &[0x00])?;
        escribir(bus, X, 0x02, &[0x00])?;
        espera::pausa_ms(4);
        for (r, v) in [(0x00, 0x00), (0x10, 0x01), (0x13, 0x00), (0x14, 0x00), (0x10, 0x00)] {
            escribir(bus, X, r, &[v])?;
        }
        espera::pausa_ms(1);
        tanda(bus, &[(0x00, 0x00), (0x43, 0x0a), (0x41, 0x0a), (0x63, 0x16), (0x65, 0x27), (0x69, 0x06)])?;
        // Sin invertir el control de ganancia; el transporte en serie.
        banco(bus, 0x10)?;
        bits(bus, 0xcb, 0x00, 0x40)?;
        escribir(bus, T, 0xcd, &[0x50])?;
        banco(bus, 0x00)?;
        bits(bus, 0xc4, 0x80, 0x80)?;
        bits(bus, 0xc4, 0x00, 0x18)
    }

    fn reloj_transporte(&mut self, bus: &mut dyn Bus, s: Sistema) -> Result<(), Fallo> {
        banco(bus, 0x00)?;
        bits(bus, 0xc4, 0x01, 0x03)?;
        bits(bus, 0xd1, 0x01, 0x03)?;
        escribir(bus, T, 0xd9, &[0x08])?;
        bits(bus, 0x32, 0x00, 0x01)?;
        bits(bus, 0x33, 0x01, 0x03)?;
        bits(bus, 0x32, 0x01, 0x01)?;
        // Con la paridad en el transporte.
        match s {
            Sistema::DvbT => {
                banco(bus, 0x10)?;
                bits(bus, 0x66, 0x01, 0x01)
            }
            Sistema::DvbC => {
                banco(bus, 0x40)?;
                bits(bus, 0x66, 0x01, 0x01)
            }
            _ => Ok(()),
        }
    }

    /// De dormido a recibiendo el sistema de `p`.
    fn activar(&mut self, bus: &mut dyn Bus, p: &Parametros, fi_hz: u32) -> Result<(), Fallo> {
        let s = p.sistema;
        self.reloj_transporte(bus, s)?;
        escribir(bus, X, 0x00, &[0x00])?;
        let modo = match s {
            Sistema::DvbT => 0x01,
            Sistema::DvbT2 => 0x02,
            _ => 0x04,
        };
        escribir(bus, X, 0x17, &[modo])?;
        tanda(bus, &[(0x00, 0x00), (0x2c, 0x01)])?;
        if s != Sistema::DvbT {
            escribir(bus, T, 0x59, &[0x00])?;
        }
        tanda(bus, &[(0x2f, 0x00), (0x30, 0x00), (0x41, 0x1a)])?;
        escribir(bus, T, 0x43, &[0x09, 0x54])?;
        escribir(bus, X, 0x18, &[0x00])?;
        banco(bus, 0x10)?;
        bits(bus, 0xd2, if s == Sistema::DvbC { 0x09 } else { 0x0c }, 0x1f)?;
        banco(bus, 0x11)?;
        escribir(bus, T, 0x6a, &[if s == Sistema::DvbC { 0x48 } else { 0x50 }])?;
        banco(bus, 0x10)?;
        bits(bus, 0xa5, 0x00, 0x01)?;
        match s {
            Sistema::DvbT => {
                banco(bus, 0x18)?;
                bits(bus, 0x36, 0x40, 0x07)?;
                bits(bus, 0x30, 0x01, 0x01)?;
                bits(bus, 0x31, 0x01, 0x01)?;
            }
            Sistema::DvbT2 => {
                banco(bus, 0x20)?;
                escribir(bus, T, 0x8b, &[0x3c])?;
                banco(bus, 0x2b)?;
                bits(bus, 0x76, 0x20, 0x70)?;
                banco(bus, 0x23)?;
                bits(bus, 0xe6, 0x00, 0x03)?;
            }
            _ => {
                banco(bus, 0x40)?;
                bits(bus, 0xc3, 0x00, 0x04)?;
            }
        }
        banco(bus, 0x00)?;
        bits(bus, 0xce, 0x01, 0x01)?;
        bits(bus, 0xcf, 0x01, 0x01)?;
        if s == Sistema::DvbT2 {
            tanda(bus, &[(0x00, 0x13), (0x83, 0x10), (0x86, 0x34)])?;
            bits(bus, 0x9e, 0x09, 0x0f)?;
            escribir(bus, T, 0x9f, &[0xd8])?;
            banco(bus, 0x2a)?;
            bits(bus, 0x38, 0x04, 0x0f)?;
            banco(bus, 0x2b)?;
            bits(bus, 0x11, 0x20, 0x3f)?;
        }
        let fi = (u64::from(fi_hz) * 0x100_0000 / RELOJ_FI).to_be_bytes();
        let fi = [fi[5], fi[6], fi[7]];
        match s {
            Sistema::DvbT => canal_t(bus, p.ancho_hz, fi)?,
            Sistema::DvbT2 => canal_t2(bus, p.ancho_hz, fi)?,
            _ => canal_c(bus, p.ancho_hz, fi)?,
        }
        // Salidas fuera de alta impedancia.
        tanda(bus, &[(0x00, 0x00), (0x80, 0x28), (0x81, 0x00)])?;
        self.activo = Some(s);
        Ok(())
    }

    /// De recibiendo a dormido.
    fn parar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let Some(s) = self.activo.take() else { return Ok(()) };
        tanda(bus, &[(0x00, 0x00), (0xc3, 0x01), (0x80, 0x3f), (0x81, 0xff)])?;
        match s {
            Sistema::DvbT2 => {
                tanda(bus, &[(0x00, 0x13), (0x83, 0x40), (0x86, 0x21)])?;
                bits(bus, 0x9e, 0x09, 0x0f)?;
                escribir(bus, T, 0x9f, &[0xfb])?;
                banco(bus, 0x2a)?;
                bits(bus, 0x38, 0x00, 0x0f)?;
                banco(bus, 0x2b)?;
                bits(bus, 0x11, 0x00, 0x3f)?;
            }
            Sistema::DvbC => {
                banco(bus, 0x11)?;
                bits(bus, 0xa3, 0x00, 0x1f)?;
            }
            _ => {}
        }
        escribir(bus, X, 0x00, &[0x00])?;
        escribir(bus, X, 0x18, &[0x01])?;
        tanda(bus, &[(0x00, 0x00), (0x43, 0x0a), (0x41, 0x0a), (0x30, 0x00), (0x2f, 0x00), (0x2c, 0x00)])
    }

    /// El sintonizador ha de estar ya entregando en `fi_hz`.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros, fi_hz: u32) -> Result<(), Fallo> {
        if !matches!(p.sistema, Sistema::DvbT | Sistema::DvbT2 | Sistema::DvbC) {
            return Err(Fallo::no_soportado(&format!("{:?} en el CXD2837ER", p.sistema)));
        }
        self.parar(bus)?;
        if p.sistema == Sistema::DvbT2 {
            banco(bus, 0x23)?;
            if let Some(flujo) = p.flujo {
                escribir(bus, T, 0xaf, &[flujo])?;
            }
            escribir(bus, T, 0xad, &[u8::from(p.flujo.is_some())])?;
            // El perfil base.
            banco(bus, 0x2e)?;
            bits(bus, 0x10, 0x01, 0x07)?;
            banco(bus, 0x2b)?;
            escribir(bus, T, 0x9d, &[0x0c])?;
        }
        self.activar(bus, p, fi_hz)?;
        // Reinicio y salida del transporte.
        tanda(bus, &[(0x00, 0x00), (0xfe, 0x01), (0xc3, 0x00)])
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let Some(s) = self.activo else { return Ok(EstadoSenal::default()) };
        let mut b = [0u8; 1];
        let (sincronia, bloqueo) = if s == Sistema::DvbC {
            banco(bus, 0x40)?;
            leer(bus, 0x88, &mut b)?;
            let visto = b[0] & 0x01 != 0;
            if visto {
                leer(bus, 0x10, &mut b)?;
            }
            let fijo = visto && b[0] & 0x20 != 0;
            (fijo, fijo)
        } else {
            banco(bus, if s == Sistema::DvbT { 0x10 } else { 0x20 })?;
            leer(bus, 0x10, &mut b)?;
            // Siete es un estado imposible; el bit 4, que perdió la señal.
            if b[0] & 0x07 == 0x07 || b[0] & 0x10 != 0 {
                (false, false)
            } else {
                (b[0] & 0x07 == 0x06, b[0] & 0x20 != 0)
            }
        };
        let mut e = EstadoSenal {
            senal: sincronia || bloqueo,
            portadora: sincronia || bloqueo,
            sincronia: sincronia || bloqueo,
            bloqueo,
            ..Default::default()
        };
        if bloqueo {
            // Los dos bytes se leen de la misma instantánea.
            escribir(bus, T, 0x01, &[0x01])?;
            let ruido = ruido(bus, s);
            escribir(bus, T, 0x01, &[0x00])?;
            e.ruido_mdb = ruido?.and_then(|r| i32::try_from(r).ok());
        }
        Ok(e)
    }

    /// Apagado del todo: sin oscilador.
    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.parar(bus)?;
        for (r, v) in [(0x00, 0x00), (0x15, 0x01), (0x17, 0x01)] {
            escribir(bus, X, r, &[v])?;
        }
        Ok(())
    }

    pub fn olvidar(&mut self) {
        self.activo = None;
    }
}

/// La relación señal/ruido, en milésimas de dB.
fn ruido(bus: &mut dyn Bus, s: Sistema) -> Result<Option<i64>, Fallo> {
    let mut b = [0u8; 2];
    if s == Sistema::DvbC {
        banco(bus, 0x40)?;
        leer(bus, 0x19, &mut b[..1])?;
        let constelacion = b[0] & 0x07;
        leer(bus, 0x4c, &mut b)?;
        let medida = u32::from(u16::from_be_bytes(b) & 0x1fff);
        if medida == 0 {
            return Ok(None);
        }
        // Con 32 y 128 puntos la escala es otra. Los factores son los de la
        // fórmula en logaritmo natural, pasados al decimal.
        let (factor, referencia, minimo) = match constelacion {
            0 | 2 | 4 => (21_875, 24_320, 126),
            1 | 3 => (20_148, 20_800, 69),
            _ => return Ok(None),
        };
        let razon = decibelios(medida.max(minimo)) - decibelios(referencia);
        return Ok(Some(-(razon * factor) / 10_000));
    }
    banco(bus, if s == Sistema::DvbT { 0x10 } else { 0x20 })?;
    leer(bus, 0x28, &mut b)?;
    let medida = u32::from(u16::from_be_bytes(b));
    if medida == 0 {
        return Ok(None);
    }
    let (tope, total, base) = if s == Sistema::DvbT { (4996, 5350, 28_500) } else { (10_876, 12_600, 32_000) };
    let medida = medida.min(tope);
    Ok(Some(decibelios(medida) - decibelios(total - medida) + base))
}

/// Cinco bytes del ritmo de símbolo y el código del ancho.
fn ritmo(ancho_hz: u32) -> Result<([u8; 5], u8), Fallo> {
    Ok(match ancho_hz {
        8_000_000 => ([0x11, 0xf0, 0x00, 0x00, 0x00], 0x00),
        7_000_000 => ([0x14, 0x80, 0x00, 0x00, 0x00], 0x02),
        6_000_000 => ([0x17, 0xea, 0xaa, 0xaa, 0xaa], 0x04),
        5_000_000 => ([0x1c, 0xb3, 0x33, 0x33, 0x33], 0x06),
        1_712_000 => ([0x58, 0xe2, 0xaf, 0xe0, 0xbc], 0x03),
        a => return Err(argumento(format!("el CXD2837ER no recibe canales de {a} Hz"))),
    })
}

fn canal_t(bus: &mut dyn Bus, ancho_hz: u32, fi: [u8; 3]) -> Result<(), Fallo> {
    if ancho_hz == 1_712_000 {
        return Err(argumento("DVB-T no tiene canales de 1,7 MHz"));
    }
    let (nominal, codigo) = ritmo(ancho_hz)?;
    let (latencia, muesca) = match ancho_hz {
        8_000_000 => ([0x01, 0xe0], [0x01, 0x02]),
        7_000_000 => ([0x12, 0xf8], [0x00, 0x03]),
        6_000_000 => ([0x1f, 0xdc], [0x00, 0x03]),
        _ => ([0x26, 0x3c], [0x00, 0x03]),
    };
    banco(bus, 0x13)?;
    escribir(bus, T, 0x9c, &[0x01, 0x14])?;
    banco(bus, 0x10)?;
    escribir(bus, T, 0x9f, &nominal)?;
    escribir(bus, T, 0xb6, &fi)?;
    bits(bus, 0xd7, codigo, 0x07)?;
    escribir(bus, T, 0xd9, &latencia)?;
    banco(bus, 0x17)?;
    escribir(bus, T, 0x38, &muesca)
}

fn canal_t2(bus: &mut dyn Bus, ancho_hz: u32, fi: [u8; 3]) -> Result<(), Fallo> {
    let (nominal, codigo) = ritmo(ancho_hz)?;
    banco(bus, 0x20)?;
    escribir(bus, T, 0x9f, &nominal)?;
    banco(bus, 0x27)?;
    bits(bus, 0x7a, if ancho_hz == 1_712_000 { 0x03 } else { 0x00 }, 0x0f)?;
    banco(bus, 0x10)?;
    escribir(bus, T, 0xb6, &fi)?;
    bits(bus, 0xd7, codigo, 0x07)
}

fn canal_c(bus: &mut dyn Bus, ancho_hz: u32, fi: [u8; 3]) -> Result<(), Fallo> {
    let (a3, filtro, paso) = match ancho_hz {
        6_000_000 => (0x14, 0x08, 0x6e),
        7_000_000 => (0x00, 0x09, 0xd6),
        _ => (0x00, 0x0b, 0x3e),
    };
    banco(bus, 0x10)?;
    escribir(bus, T, 0xb6, &fi)?;
    banco(bus, 0x11)?;
    bits(bus, 0xa3, a3, 0x1f)?;
    banco(bus, 0x40)?;
    bits(bus, 0x26, filtro, 0x0f)?;
    escribir(bus, T, 0x27, &[paso])
}
