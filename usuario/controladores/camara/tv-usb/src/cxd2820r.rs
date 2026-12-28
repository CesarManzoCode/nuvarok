//! El demodulador Sony CXD2820R: DVB-T, T2 y cable europeo. Registros de 8 bits
//! en páginas, repartidos en dos direcciones I²C; abre el paso hacia el
//! sintonizador.

use alloc::format;

use controlador::familias::camara::{EstadoSenal, Parametros, Sistema};
use controlador::Fallo;

use crate::comun::{Bus, argumento, decibelios};

const RELOJ_HZ: u64 = 41_000_000;
/// Salida del transporte en serie.
const TS_SERIE: u8 = 0x08;

/// Un registro: el bit 16 elige la segunda dirección; después, página y número.
type Tabla = &'static [(u32, u8, u8)];

#[rustfmt::skip]
const TABLA_T: Tabla = &[
    (0x0080, 0x00, 0xff), (0x0081, 0x03, 0xff), (0x0085, 0x07, 0xff), (0x0088, 0x01, 0xff), (0x0070, TS_SERIE, 0xff),
    (0x0071, 0x10, 0x10), (0x00cb, 0x00, 0x40), (0x00a5, 0x00, 0x01), (0x0082, 0x20, 0x60), (0x00c2, 0xc3, 0xff),
    (0x016a, 0x50, 0xff), (0x0427, 0x41, 0xff),
];
#[rustfmt::skip]
const TABLA_T2: Tabla = &[
    (0x0080, 0x02, 0xff), (0x0081, 0x20, 0xff), (0x0085, 0x07, 0xff), (0x0088, 0x01, 0xff), (0x2069, 0x01, 0xff),
    (0x207f, 0x2a, 0xff), (0x2082, 0x0a, 0xff), (0x2083, 0x0a, 0xff), (0x20cb, 0x00, 0x40), (0x2070, TS_SERIE, 0xff),
    (0x2071, 0x40, 0x40), (0x20b5, 0x00, 0x10), (0x2567, 0x07, 0x0f), (0x2569, 0x03, 0x03), (0x2595, 0x1a, 0xff),
    (0x2596, 0x50, 0xff), (0x2a8c, 0x00, 0xff), (0x2a8d, 0x34, 0xff), (0x2a45, 0x06, 0x07), (0x3f10, 0x0d, 0xff),
    (0x3f11, 0x02, 0xff), (0x3f12, 0x01, 0xff), (0x3f23, 0x2c, 0xff), (0x3f51, 0x13, 0xff), (0x3f52, 0x01, 0xff),
    (0x3f53, 0x00, 0xff), (0x27e6, 0x14, 0xff), (0x2786, 0x02, 0x07), (0x2787, 0x40, 0xe0), (0x27ef, 0x10, 0x18),
];
#[rustfmt::skip]
const TABLA_C: Tabla = &[
    (0x00080, 0x01, 0xff), (0x00081, 0x05, 0xff), (0x00085, 0x07, 0xff), (0x00088, 0x01, 0xff), (0x00082, 0x20, 0x60),
    (0x1016a, 0x48, 0xff), (0x100a5, 0x00, 0x01), (0x10020, 0x06, 0x07), (0x10059, 0x50, 0xff), (0x10087, 0x0c, 0x3c),
    (0x1008b, 0x07, 0xff), (0x1001f, 0x00, 0x80), (0x10070, TS_SERIE, 0xff), (0x10071, 0x10, 0x10),
];

pub struct Cxd2820 {
    dir: u8,
    /// El sistema cuya tabla está cargada.
    sistema: Option<Sistema>,
}

impl Cxd2820 {
    pub fn buscar(bus: &mut dyn Bus, dir: u8) -> Result<Cxd2820, Fallo> {
        let mut d = Cxd2820 { dir, sistema: None };
        let id = d.leer1(bus, 0x00fd)?;
        if id != 0xe1 {
            return Err(Fallo::no_soportado(&format!("el demodulador de identidad {id:#04x} como CXD2820R")));
        }
        // La patilla del amplificador de antena, como salida apagada.
        d.cambiar(bus, 0x0089, 0x94, 0xfc)?;
        d.cambiar(bus, 0x008e, 0x00, 0x3f)?;
        Ok(d)
    }

    /// Pone la página de `registro` y devuelve su dirección y su número.
    fn pagina(&self, bus: &mut dyn Bus, registro: u32) -> Result<(u8, u8), Fallo> {
        let dir = if registro & 0x1_0000 != 0 { self.dir | 2 } else { self.dir };
        bus.enviar(dir, &[0x00, (registro >> 8) as u8])?;
        Ok((dir, registro as u8))
    }

    fn poner(&mut self, bus: &mut dyn Bus, registro: u32, datos: &[u8]) -> Result<(), Fallo> {
        let (dir, r) = self.pagina(bus, registro)?;
        let mut b = [0u8; 8];
        let n = datos.len().min(7);
        b[0] = r;
        b[1..1 + n].copy_from_slice(&datos[..n]);
        bus.enviar(dir, &b[..1 + n])
    }

    fn leer(&mut self, bus: &mut dyn Bus, registro: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let (dir, r) = self.pagina(bus, registro)?;
        bus.preguntar(dir, r, destino)
    }

    fn leer1(&mut self, bus: &mut dyn Bus, registro: u32) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        self.leer(bus, registro, &mut b)?;
        Ok(b[0])
    }

    fn cambiar(&mut self, bus: &mut dyn Bus, registro: u32, valor: u8, mascara: u8) -> Result<(), Fallo> {
        let v = if mascara == 0xff { valor } else { (self.leer1(bus, registro)? & !mascara) | (valor & mascara) };
        self.poner(bus, registro, &[v])
    }

    fn tabla(&mut self, bus: &mut dyn Bus, tabla: Tabla) -> Result<(), Fallo> {
        for &(registro, valor, mascara) in tabla {
            self.cambiar(bus, registro, valor, mascara)?;
        }
        Ok(())
    }

    /// Abre o cierra el paso hacia el sintonizador.
    pub fn paso(&mut self, bus: &mut dyn Bus, abierto: bool) -> Result<(), Fallo> {
        self.cambiar(bus, 0x00db, u8::from(abierto), 0x01)
    }

    /// Pone el demodulador en el canal, con el sintonizador ya puesto y su
    /// frecuencia intermedia `fi_hz`. `ancho_hz` es el del canal.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros, ancho_hz: u32, fi_hz: u32) -> Result<(), Fallo> {
        let ancho = match ancho_hz {
            5_000_000 => 0,
            6_000_000 => 1,
            7_000_000 => 2,
            8_000_000 => 3,
            v => return Err(argumento(format!("el ancho de canal va de 5 a 8 MHz, no {v} Hz"))),
        };
        if p.sistema == Sistema::DvbT && ancho == 0 {
            return Err(argumento("DVB-T no tiene canales de 5 MHz"));
        }
        if self.sistema.is_some_and(|s| s != p.sistema) {
            self.dormir(bus)?;
        }
        let nuevo = self.sistema != Some(p.sistema);
        // La intermedia en partes de 2^24 del reloj, redondeada.
        let razon = |partes: u64| ((u64::from(fi_hz) * partes + RELOJ_HZ / 2) / RELOJ_HZ) as u32;
        const PARAMETROS: [[u8; 5]; 4] = [
            [0x1c, 0xb3, 0x33, 0x33, 0x33],
            [0x17, 0xea, 0xaa, 0xaa, 0xaa],
            [0x14, 0x80, 0x00, 0x00, 0x00],
            [0x11, 0xf0, 0x00, 0x00, 0x00],
        ];
        // El ancho en los dos bits altos de 0xd7: 3 para 5 MHz, 0 para 8.
        let codigo = (3 - ancho as u8) << 6;
        match p.sistema {
            Sistema::DvbT => {
                self.poner(bus, 0x0085, &[0x07])?;
                if nuevo {
                    self.tabla(bus, TABLA_T)?;
                }
                let [_, a, b, c] = razon(1 << 24).to_be_bytes();
                self.poner(bus, 0x00b6, &[a, b, c])?;
                self.poner(bus, 0x009f, &PARAMETROS[ancho])?;
                self.cambiar(bus, 0x00d7, codigo, 0xc0)?;
                let d9: [u8; 2] = [[0x1f, 0xdc], [0x12, 0xf8], [0x01, 0xe0]][ancho - 1];
                self.poner(bus, 0x00d9, &d9)?;
            }
            Sistema::DvbT2 => {
                self.poner(bus, 0x0085, &[0x07])?;
                if nuevo {
                    self.tabla(bus, TABLA_T2)?;
                }
                let [_, a, b, c] = razon(1 << 24).to_be_bytes();
                self.poner(bus, 0x20b6, &[a, b, c])?;
                match p.flujo {
                    Some(plp) => {
                        self.poner(bus, 0x23af, &[plp])?;
                        self.poner(bus, 0x23ad, &[0x01])?;
                    }
                    None => self.poner(bus, 0x23ad, &[0x00])?,
                }
                self.poner(bus, 0x209f, &PARAMETROS[ancho])?;
                self.cambiar(bus, 0x20d7, codigo, 0xc0)?;
            }
            Sistema::DvbC => {
                if nuevo {
                    self.tabla(bus, TABLA_C)?;
                }
                let v = 0x4000u32.saturating_sub(razon(0x4000)) as u16;
                self.poner(bus, 0x1_0042, &v.to_be_bytes())?;
            }
            s => return Err(Fallo::no_soportado(&format!("{s:?} en el CXD2820R"))),
        }
        self.sistema = Some(p.sistema);
        // Reinicio y arranque.
        self.poner(bus, 0x00ff, &[0x08])?;
        self.poner(bus, 0x00fe, &[0x01])
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let Some(sistema) = self.sistema else { return Ok(EstadoSenal::default()) };
        let (demodulado, transporte) = match sistema {
            Sistema::DvbT => (self.leer1(bus, 0x0010)? & 0x07 == 6, self.leer1(bus, 0x0073)? & 0x08 != 0),
            Sistema::DvbT2 => {
                let v = self.leer1(bus, 0x2010)?;
                (v & 0x07 == 6, v & 0x20 != 0)
            }
            _ => (self.leer1(bus, 0x1_0088)? & 0x01 != 0, self.leer1(bus, 0x1_0073)? & 0x08 != 0),
        };
        let algo = demodulado || transporte;
        let mut e = EstadoSenal {
            senal: algo,
            portadora: algo,
            sincronia: algo,
            bloqueo: demodulado && transporte,
            ..Default::default()
        };
        if algo {
            e.ruido_mdb = self.ruido(bus, sistema)?.and_then(|r| i32::try_from(r).ok());
        }
        Ok(e)
    }

    /// La relación señal/ruido, en milésimas de dB.
    fn ruido(&mut self, bus: &mut dyn Bus, sistema: Sistema) -> Result<Option<i64>, Fallo> {
        let mut b = [0u8; 2];
        Ok(match sistema {
            Sistema::DvbT => {
                self.leer(bus, 0x002c, &mut b)?;
                let v = u32::from(u16::from_be_bytes(b));
                (v != 0 && v < 32_000).then(|| decibelios(v) - decibelios(32_000 - v) + 33_100)
            }
            Sistema::DvbT2 => {
                self.leer(bus, 0x2028, &mut b)?;
                let v = u32::from(u16::from_be_bytes(b) & 0x0fff);
                (v != 0).then(|| decibelios(v) - decibelios(8))
            }
            _ => {
                let (a, tope) = if (self.leer1(bus, 0x1_0019)? & 3) % 2 != 0 { (8750, 650) } else { (9500, 760) };
                let v = u32::from(self.leer1(bus, 0x1_004d)?);
                // a · ln(tope / v), con ln x = 2,302585 · log10 x.
                (v != 0).then(|| (decibelios(tope) - decibelios(v)).max(0) * a * 2303 / 10_000_000)
            }
        })
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let Some(sistema) = self.sistema.take() else { return Ok(()) };
        self.poner(bus, 0x00ff, &[0x1f])?;
        self.poner(bus, 0x0085, &[0x00])?;
        self.poner(bus, 0x0088, &[0x01])?;
        if sistema == Sistema::DvbT2 {
            self.poner(bus, 0x2069, &[0x00])?;
        }
        self.poner(bus, 0x0081, &[0x00])?;
        self.poner(bus, 0x0080, &[0x00])
    }

    /// Tras cortar la corriente no queda nada cargado.
    pub fn olvidar(&mut self) {
        self.sistema = None;
    }
}
