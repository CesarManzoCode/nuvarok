//! Los puentes em28xx de eMPIA (EM28174 y EM28178) de los sintonizadores
//! digitales. Lo que cuelga de cada uno es una cadena: Si2168 con Si2157 o
//! Si2146, o CXD2820R con TDA18271 (DVB-T, T2 y C), LGDT3306A con Si2157 (ATSC y
//! cable de América), o M88DS3103 con TS2022, o TDA10071 con CX24118A, los dos con
//! un A8293 (satélite). El sintonizador cuelga del demodulador, que le abre el
//! paso.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Interfaz, TipoPunto};
use controlador::familias::camara::{EstadoSenal, InfoFrontal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::comun::{self, Bus, argumento};
use crate::cxd2820r::Cxd2820;
use crate::lg::Lg3306;
use crate::mando::{self, Lectura};
use crate::mandotablas::{self, Mapa};
use crate::montage::{Revision, Satelite};
use crate::nxp::Tda10071;
use crate::silabs::{Si2157, Si2168, TS_PARALELO, TS_SERIE};
use crate::tda18271::Tda18271;
use crate::tele::{Forma, PAQUETES_ISO, Puente, Toma};

const I2C_RELOJ: u8 = 0x06;
const I2C_ESTADO: u8 = 0x05;
const XCLK: u8 = 0x0f;
const TS1_TAMANO: u8 = 0x5d;
const TS2_TAMANO: u8 = 0x5e;
const TS_HABILITA: u8 = 0x5f;
const GPIO: u8 = 0x80;
/// El receptor infrarrojo: qué protocolo descifra y lo que leyó (cinco
/// registros: bit alterno y cuenta, dirección, orden y sus complementos).
const IR_CONFIGURA: u8 = 0x50;
const IR_DATOS: u8 = 0x51;
/// Paquetes de 188 bytes de cada lectura bulk.
const PAQUETES_BULK: usize = 94;

/// Un paso de la secuencia de patillas: (registro, valor, milisegundos).
type Paso = (u8, u8, u64);

const PATILLAS_292E: &[Paso] = &[
    (GPIO, 0xff, 0), (0x0d, 0xff, 950), (GPIO, 0xbd, 100), (GPIO, 0xfd, 410), (GPIO, 0x7d, 300), (GPIO, 0x7c, 60),
    (0x0d, 0x42, 50), (TS_HABILITA, 0x85, 0),
];
const PATILLAS_T2_STICK: &[Paso] = &[
    (GPIO, 0xff, 0), (0x0d, 0xff, 600), (GPIO, 0xfc, 10), (GPIO, 0xbc, 100), (GPIO, 0xfc, 100), (GPIO, 0x00, 300),
    (GPIO, 0xf8, 100), (GPIO, 0xfc, 300), (0x0d, 0x42, 1000), (TS_HABILITA, 0x85, 0),
];
const PATILLAS_DUALHD: &[Paso] = &[
    (GPIO, 0xff, 0), (0x0d, 0xff, 200), (0x50, 0x04, 300), (GPIO, 0xbf, 100), (GPIO, 0xff, 100), (GPIO, 0xdf, 100),
    (GPIO, 0xff, 100), (TS_HABILITA, 0x00, 50), (TS1_TAMANO, 0x05, 50), (TS2_TAMANO, 0x05, 50),
];

const PATILLAS_461E: &[Paso] = &[
    (GPIO, 0x7f, 0), (0x0d, 0xff, 0), (GPIO, 0x3f, 100), (GPIO, 0x7f, 200), (0x0d, 0x42, 0), (GPIO, 0xeb, 0),
    (TS_HABILITA, 0x84, 0),
];

const PATILLAS_460E: &[Paso] = &[
    (GPIO, 0x01, 50), (0x0d, 0xff, 50), (GPIO, 0x41, 50), (0x0d, 0x42, 50), (GPIO, 0x61, 50),
];

const PATILLAS_290E: &[Paso] = &[(GPIO, 0x00, 80), (GPIO, 0x40, 80), (GPIO, 0xc0, 80)];

/// El reloj I²C del puente: esperando al chip, en el segundo bus, a 400 o 100 kHz.
const RELOJ_400: u8 = 0x45;
const RELOJ_100: u8 = 0x44;

/// El mando que viene con la placa.
#[derive(Clone, Copy)]
enum Control {
    Rc5(Mapa),
    Nec(Mapa),
}

const PINNACLE: Option<Control> = Some(Control::Rc5(mandotablas::PINNACLE));
const HAUPPAUGE: Option<Control> = Some(Control::Rc5(mandotablas::HAUPPAUGE));

/// Los chips de un frontal, con sus direcciones I²C.
enum Chips {
    Silicio { demodulador: u8, sintonizador: u8 },
    Atsc { demodulador: u8, sintonizador: u8 },
    Satelite { demodulador: u8, revision: Revision },
    SateliteNxp { demodulador: u8 },
    Sony { demodulador: u8, sintonizador: u8 },
}

pub struct Placa {
    nombre: &'static str,
    patillas: &'static [Paso],
    modo_ts: u8,
    invertido: bool,
    puerto_fi: u8,
    es_2146: bool,
    reloj_i2c: u8,
    control: Option<Control>,
    /// Un frontal por cada cadena.
    chips: &'static [Chips],
}

const PCTV_292E: Placa = Placa {
    nombre: "PCTV tripleStick 292e",
    patillas: PATILLAS_292E,
    modo_ts: TS_PARALELO,
    invertido: true,
    puerto_fi: 1,
    es_2146: false,
    reloj_i2c: RELOJ_400,
    control: PINNACLE,
    chips: &[Chips::Silicio { demodulador: 0x64, sintonizador: 0x60 }],
};
const T2_STICK_HD: Placa = Placa {
    nombre: "Terratec Cinergy T2 Stick HD",
    patillas: PATILLAS_T2_STICK,
    modo_ts: TS_PARALELO,
    invertido: false,
    puerto_fi: 0,
    es_2146: true,
    reloj_i2c: RELOJ_400,
    control: Some(Control::Nec(mandotablas::TERRATEC_SLIM_2)),
    chips: &[Chips::Silicio { demodulador: 0x64, sintonizador: 0x60 }],
};
const DUALHD: Placa = Placa {
    nombre: "Hauppauge WinTV-dualHD",
    patillas: PATILLAS_DUALHD,
    modo_ts: TS_SERIE,
    invertido: true,
    puerto_fi: 1,
    es_2146: false,
    reloj_i2c: RELOJ_400,
    control: HAUPPAUGE,
    chips: &[
        Chips::Silicio { demodulador: 0x64, sintonizador: 0x60 },
        Chips::Silicio { demodulador: 0x67, sintonizador: 0x63 },
    ],
};
const DUALHD_ATSC: Placa = Placa {
    nombre: "Hauppauge WinTV-dualHD ATSC",
    patillas: PATILLAS_DUALHD,
    modo_ts: TS_SERIE,
    invertido: true,
    puerto_fi: 1,
    es_2146: false,
    reloj_i2c: RELOJ_400,
    control: HAUPPAUGE,
    chips: &[
        Chips::Atsc { demodulador: 0x59, sintonizador: 0x60 },
        Chips::Atsc { demodulador: 0x0e, sintonizador: 0x62 },
    ],
};

/// Las tres revisiones del PCTV 461e. Lo que solo mira la cadena de Si2168
/// (modo del transporte, inversión, frecuencia intermedia) no se usa aquí.
const fn pctv_461e(chips: &'static [Chips]) -> Placa {
    Placa {
        nombre: "PCTV DVB-S2 Stick 461e",
        patillas: PATILLAS_461E,
        modo_ts: TS_PARALELO,
        invertido: false,
        puerto_fi: 0,
        es_2146: false,
        reloj_i2c: RELOJ_400,
        control: PINNACLE,
        chips,
    }
}
const PCTV_461E: Placa = pctv_461e(&[Chips::Satelite { demodulador: 0x68, revision: Revision::A }]);
const PCTV_461E_V2: Placa = pctv_461e(&[Chips::Satelite { demodulador: 0x6a, revision: Revision::B }]);
const PCTV_461E_V3: Placa = pctv_461e(&[Chips::Satelite { demodulador: 0x6a, revision: Revision::C }]);

const PCTV_460E: Placa = Placa {
    nombre: "PCTV DVB-S2 Stick 460e",
    patillas: PATILLAS_460E,
    modo_ts: TS_SERIE,
    invertido: false,
    puerto_fi: 0,
    es_2146: false,
    reloj_i2c: RELOJ_400,
    control: PINNACLE,
    chips: &[Chips::SateliteNxp { demodulador: 0x55 }],
};

const PCTV_290E: Placa = Placa {
    nombre: "PCTV nanoStick T2 290e",
    patillas: PATILLAS_290E,
    modo_ts: TS_SERIE,
    invertido: false,
    puerto_fi: 0,
    es_2146: false,
    reloj_i2c: RELOJ_100,
    control: PINNACLE,
    chips: &[Chips::Sony { demodulador: 0x6c, sintonizador: 0x60 }],
};

pub fn placa(fabricante: u16, producto: u16) -> Option<&'static Placa> {
    match (fabricante, producto) {
        (0x2013, 0x025f | 0x0264) | (0x2040, 0x0264 | 0x8264 | 0x8268) => Some(&PCTV_292E),
        (0xeb1a, 0x8179) => Some(&T2_STICK_HD),
        (0x2040, 0x0265 | 0x8265 | 0x8269 | 0x8278) => Some(&DUALHD),
        (0x2040, 0x026d | 0x826d..=0x8271) => Some(&DUALHD_ATSC),
        (0x2013, 0x024c) => Some(&PCTV_460E),
        (0x2013, 0x024f) => Some(&PCTV_290E),
        (0x2013, 0x0258 | 0x8258) => Some(&PCTV_461E),
        (0x2013, 0x0461 | 0x8461 | 0x0259) => Some(&PCTV_461E_V2),
        (0x2013, 0x0462 | 0x8462) => Some(&PCTV_461E_V3),
        _ => None,
    }
}

fn leer(u: &dyn AparatoUsb, registro: u8) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    comun::leer(u, 0, 0, u16::from(registro), &mut b)?;
    Ok(b[0])
}

fn escribir(u: &dyn AparatoUsb, registro: u8, valor: u8) -> Result<(), Fallo> {
    comun::escribir(u, 0, 0, u16::from(registro), &[valor])
}

fn cambiar(u: &dyn AparatoUsb, registro: u8, valor: u8, mascara: u8) -> Result<(), Fallo> {
    let v = leer(u, registro)?;
    escribir(u, registro, (v & !mascara) | (valor & mascara))
}

/// El maestro I²C del puente.
struct I2c<'a> {
    u: &'a dyn AparatoUsb,
}

impl I2c<'_> {
    /// Cómo acabó la transferencia: 0 bien, 0x10 nadie contesta.
    fn acabar(&self, dir: u8) -> Result<(), Fallo> {
        let mut ultimo = Ok(0xff);
        espera::hasta(100_000, || {
            ultimo = leer(self.u, I2C_ESTADO);
            !matches!(ultimo, Ok(v) if v != 0 && v != 0x10)
        });
        match ultimo? {
            0 => Ok(()),
            0x10 => Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contesta en la dirección I²C {dir:#04x}"))),
            v => Err(Fallo::plazo(&format!("el bus I²C del puente con {dir:#04x} (estado {v:#04x})"))),
        }
    }
}

impl Bus for I2c<'_> {
    fn enviar(&mut self, dir: u8, datos: &[u8]) -> Result<(), Fallo> {
        if datos.is_empty() || datos.len() > 64 {
            return Err(argumento("el bus del puente lleva de 1 a 64 bytes"));
        }
        comun::escribir(self.u, 2, 0, u16::from(dir) << 1, datos)?;
        self.acabar(dir)
    }

    fn pedir(&mut self, dir: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        comun::leer(self.u, 2, 0, u16::from(dir) << 1, destino)?;
        self.acabar(dir)
    }

    /// Sin soltar el bus entre escribir y leer: el paso que abren algunos
    /// demoduladores dura una sola transferencia.
    fn preguntar_largo(&mut self, dir: u8, registro: &[u8], destino: &mut [u8]) -> Result<(), Fallo> {
        comun::escribir(self.u, 3, 0, u16::from(dir) << 1, registro)?;
        self.acabar(dir)?;
        self.pedir(dir, destino)
    }
}

/// Por dónde sale uno de los transportes.
#[derive(Clone, Copy)]
struct Salida {
    punto: u8,
    interfaz: u8,
    alternativa: Option<u8>,
    forma: Forma,
}

/// El punto `direccion`: bulk si lo hay; si no, la alternativa isócrona que más lleva.
fn salida(interfaces: &[Interfaz], direccion: u8) -> Option<Salida> {
    let puntos = || {
        interfaces
            .iter()
            .flat_map(|i| i.puntos.iter().map(move |p| (i, p)))
            .filter(move |(_, p)| p.direccion == direccion)
    };
    if let Some((i, p)) = puntos().find(|(_, p)| p.tipo == TipoPunto::Bulk) {
        return Some(Salida {
            punto: p.direccion,
            interfaz: i.numero,
            alternativa: Some(i.alternativa),
            forma: Forma::Bulk(188 * PAQUETES_BULK),
        });
    }
    let (i, p) = puntos()
        .filter(|(_, p)| p.tipo == TipoPunto::Isocrono)
        .max_by_key(|(_, p)| p.bytes_por_intervalo())?;
    let largo = u32::try_from(p.bytes_por_intervalo()).ok().filter(|&l| l >= 188)?;
    Some(Salida {
        punto: p.direccion,
        interfaz: i.numero,
        alternativa: Some(i.alternativa),
        forma: Forma::Isocrona { largo, paquetes: PAQUETES_ISO },
    })
}

/// La cadena de un frontal, ya encontrada.
enum Cadena {
    Silicio(Si2168, Si2157),
    Atsc(Lg3306, Si2157),
    Satelite(Satelite),
    SateliteNxp(Tda10071),
    Sony(Cxd2820, Tda18271),
}

impl Cadena {
    fn buscar(bus: &mut dyn Bus, chips: &Chips, placa: &Placa) -> Result<Cadena, Fallo> {
        match *chips {
            Chips::Silicio { demodulador, sintonizador } => {
                let mut d = Si2168::buscar(bus, demodulador, placa.modo_ts)?;
                d.espectro_invertido = placa.invertido;
                d.paso(bus, true)?;
                let s = Si2157::buscar(bus, sintonizador, placa.puerto_fi);
                d.paso(bus, false)?;
                let mut s = s?;
                s.es_2146 = placa.es_2146;
                Ok(Cadena::Silicio(d, s))
            }
            Chips::Atsc { demodulador, sintonizador } => {
                let mut d = Lg3306::buscar(bus, demodulador)?;
                d.paso(bus, true)?;
                let s = Si2157::buscar(bus, sintonizador, placa.puerto_fi);
                d.paso(bus, false)?;
                let mut s = s?;
                s.invertido = true;
                Ok(Cadena::Atsc(d, s))
            }
            Chips::Satelite { demodulador, revision } => Ok(Cadena::Satelite(Satelite::buscar(bus, demodulador, revision)?)),
            Chips::SateliteNxp { demodulador } => Ok(Cadena::SateliteNxp(Tda10071::buscar(bus, demodulador)?)),
            Chips::Sony { demodulador, sintonizador } => {
                let mut d = Cxd2820::buscar(bus, demodulador)?;
                d.paso(bus, true)?;
                let s = Tda18271::buscar(bus, sintonizador);
                d.paso(bus, false)?;
                Ok(Cadena::Sony(d, s?))
            }
        }
    }

    fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        match self {
            Cadena::Silicio(d, s) => {
                d.iniciar(bus, firmware, diario)?;
                d.paso(bus, true)?;
                let r = s.iniciar(bus, firmware, diario).and_then(|()| s.sintonizar(bus, p));
                d.paso(bus, false)?;
                r?;
                d.sintonizar(bus, p)
            }
            Cadena::Atsc(d, s) => {
                d.despertar(bus)?;
                d.paso(bus, true)?;
                let r = s.iniciar(bus, firmware, diario).and_then(|()| s.sintonizar(bus, p));
                d.paso(bus, false)?;
                r?;
                d.sintonizar(bus, p)
            }
            Cadena::Satelite(s) => {
                s.iniciar(bus, firmware, diario)?;
                s.sintonizar(bus, p)
            }
            Cadena::SateliteNxp(d) => {
                d.iniciar(bus, firmware, diario)?;
                d.sintonizar(bus, p)
            }
            Cadena::Sony(d, s) => {
                let cable = p.sistema == Sistema::DvbC;
                let ancho = if p.ancho_hz == 0 || cable { 8_000_000 } else { p.ancho_hz };
                let hz = u32::try_from(p.frecuencia_hz)
                    .ok()
                    .filter(|h| (45_000_000..=864_000_000).contains(h))
                    .ok_or_else(|| argumento("la frecuencia va de 45 a 864 MHz"))?;
                let norma = s.norma(cable, ancho);
                d.paso(bus, true)?;
                let r = s.sintonizar(bus, hz, ancho, norma);
                d.paso(bus, false)?;
                r?;
                d.sintonizar(bus, p, ancho, norma.fi_khz * 1000)
            }
        }
    }

    fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        match self {
            Cadena::Silicio(d, _) => d.estado(bus),
            Cadena::Atsc(d, _) => d.estado(bus),
            Cadena::Satelite(s) => s.estado(bus),
            Cadena::SateliteNxp(d) => d.estado(bus),
            Cadena::Sony(d, _) => d.estado(bus),
        }
    }

    fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        match self {
            Cadena::Silicio(d, s) => {
                d.paso(bus, true)?;
                let r = s.dormir(bus);
                d.paso(bus, false)?;
                r.and_then(|()| d.dormir(bus))
            }
            Cadena::Atsc(d, s) => {
                d.paso(bus, true)?;
                let r = s.dormir(bus);
                d.paso(bus, false)?;
                r.and_then(|()| d.dormir(bus))
            }
            Cadena::Satelite(s) => s.dormir(bus),
            Cadena::SateliteNxp(d) => d.dormir(bus),
            Cadena::Sony(d, s) => {
                d.paso(bus, true)?;
                let r = s.dormir(bus);
                d.paso(bus, false)?;
                r.and_then(|()| d.dormir(bus))
            }
        }
    }

    fn olvidar(&mut self) {
        match self {
            Cadena::Silicio(d, s) => {
                d.olvidar();
                s.olvidar();
            }
            Cadena::Atsc(d, s) => {
                d.olvidar();
                s.olvidar();
            }
            Cadena::Satelite(s) => s.olvidar(),
            Cadena::SateliteNxp(d) => d.olvidar(),
            Cadena::Sony(d, s) => {
                d.olvidar();
                s.olvidar();
            }
        }
    }

    fn informe(&self, nombre: String) -> InfoFrontal {
        let (sistemas, frecuencia_min_hz, frecuencia_max_hz) = match self {
            Cadena::Silicio(..) => (alloc::vec![Sistema::DvbT, Sistema::DvbT2, Sistema::DvbC], 48_000_000, 870_000_000),
            Cadena::Sony(..) => (alloc::vec![Sistema::DvbT, Sistema::DvbT2, Sistema::DvbC], 45_000_000, 864_000_000),
            Cadena::Atsc(..) => (alloc::vec![Sistema::Atsc, Sistema::ClearQam], 54_000_000, 858_000_000),
            Cadena::Satelite(_) | Cadena::SateliteNxp(_) => {
                (alloc::vec![Sistema::DvbS, Sistema::DvbS2], 950_000_000, 2_150_000_000)
            }
        };
        InfoFrontal { nombre, sistemas, frecuencia_min_hz, frecuencia_max_hz }
    }
}

struct Canal {
    cadena: Cadena,
    salida: Salida,
    segundo: bool,
    sintonizado: bool,
}

pub struct Em {
    u: Box<dyn AparatoUsb>,
    firmware: Firmware,
    placa: &'static Placa,
    canales: Vec<Canal>,
    /// La cuenta de teclas en la última lectura del mando.
    cuenta: Option<u8>,
}

fn preparar(u: &dyn AparatoUsb, placa: &Placa) -> Result<(), Fallo> {
    // El bit 5 del reloj elige entre RC5 y NEC en el receptor infrarrojo.
    let nec = matches!(placa.control, Some(Control::Nec(_)));
    escribir(u, XCLK, if nec { 0x07 } else { 0x27 })?;
    escribir(u, I2C_RELOJ, placa.reloj_i2c)?;
    espera::pausa_ms(50);
    for &(registro, valor, ms) in placa.patillas {
        escribir(u, registro, valor)?;
        espera::pausa_ms(ms);
    }
    if placa.control.is_some() {
        // NEC sin comprobar paridad: los complementos se comprueban aquí.
        escribir(u, IR_CONFIGURA, if nec { 0x01 } else { 0x04 })?;
    }
    Ok(())
}

impl Em {
    pub fn abrir(mut u: Box<dyn AparatoUsb>, firmware: Firmware, diario: &mut Diario) -> Result<Em, Fallo> {
        let placa = placa(u.fabricante(), u.producto()).ok_or_else(|| Fallo::no_soportado("esta placa em28xx"))?;
        let interfaces = u.interfaces();
        let primera = salida(&interfaces, 0x84)
            .ok_or_else(|| Fallo::no_soportado("esta interfaz del em28xx (no tiene el punto del transporte)"))?;
        u.tomar_interfaz(primera.interfaz).map_err(|e| e.en("tomar la interfaz"))?;
        preparar(u.as_ref(), placa).map_err(|e| e.en("preparar el puente"))?;
        let mut canales = Vec::new();
        for (n, chips) in placa.chips.iter().enumerate() {
            let Some(sale) = (if n == 0 { Some(primera) } else { salida(&interfaces, 0x85) }) else {
                diario.avisar(format!("el frontal {n} no tiene punto para su transporte"));
                continue;
            };
            match Cadena::buscar(&mut I2c { u: u.as_ref() }, chips, placa) {
                Ok(cadena) => canales.push(Canal { cadena, salida: sale, segundo: n != 0, sintonizado: false }),
                Err(e) => diario.avisar(format!("el frontal {n} no responde: {e}")),
            }
        }
        if canales.is_empty() {
            return Err(Fallo::protocolo("ningún demodulador de la placa responde"));
        }
        diario.anotar(format!("{}: {} frontales", placa.nombre, canales.len()));
        Ok(Em { u, firmware, placa, canales, cuenta: None })
    }

    fn canal(&mut self, frontal: usize) -> Result<(&dyn AparatoUsb, &mut Canal, &Firmware), Fallo> {
        let c = self.canales.get_mut(frontal).ok_or_else(|| argumento("ese frontal no existe"))?;
        Ok((self.u.as_ref(), c, &self.firmware))
    }

    fn transporte(&mut self, frontal: usize, encendido: bool) -> Result<(), Fallo> {
        let (u, c, _) = self.canal(frontal)?;
        let (tamano, bit) = if c.segundo { (TS2_TAMANO, 4) } else { (TS1_TAMANO, 0) };
        if encendido {
            let paquetes = match c.salida.forma {
                Forma::Bulk(_) => 0xff,
                Forma::Isocrona { largo, .. } => u8::try_from(largo / 188).unwrap_or(0xff),
            };
            escribir(u, tamano, paquetes)?;
        }
        // Capturar; sin su filtro ni descartar paquetes nulos.
        cambiar(u, TS_HABILITA, u8::from(encendido) << bit, 0x07 << bit)
    }
}

impl Puente for Em {
    fn usb(&self) -> &dyn AparatoUsb {
        self.u.as_ref()
    }

    fn usb_mut(&mut self) -> &mut dyn AparatoUsb {
        self.u.as_mut()
    }

    fn frontales(&self) -> Vec<InfoFrontal> {
        self.canales
            .iter()
            .map(|c| {
                let nombre = if c.segundo { format!("{} (segundo)", self.placa.nombre) } else { String::from(self.placa.nombre) };
                c.cadena.informe(nombre)
            })
            .collect()
    }

    fn sintonizar(&mut self, frontal: usize, p: &Parametros, diario: &mut Diario) -> Result<(), Fallo> {
        let (u, c, firmware) = self.canal(frontal)?;
        c.sintonizado = false;
        c.cadena.sintonizar(&mut I2c { u }, p, firmware, diario)?;
        c.sintonizado = true;
        Ok(())
    }

    fn estado(&mut self, frontal: usize, _emitiendo: bool) -> Result<EstadoSenal, Fallo> {
        let (u, c, _) = self.canal(frontal)?;
        if !c.sintonizado {
            return Ok(EstadoSenal::default());
        }
        c.cadena.estado(&mut I2c { u })
    }

    fn toma(&self, frontal: usize) -> Result<Toma, Fallo> {
        let c = self.canales.get(frontal).ok_or_else(|| argumento("ese frontal no existe"))?;
        let Salida { punto, interfaz, alternativa, forma } = c.salida;
        Ok(Toma { punto, interfaz, alternativa, forma, cola: 5 })
    }

    fn encender(&mut self, frontal: usize) -> Result<(), Fallo> {
        self.transporte(frontal, true)
    }

    fn apagar(&mut self, frontal: usize) -> Result<(), Fallo> {
        self.transporte(frontal, false)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        let u = self.u.as_ref();
        let mut bus = I2c { u };
        let mut fallo = None;
        for c in &mut self.canales {
            c.sintonizado = false;
            if let Err(e) = c.cadena.dormir(&mut bus) {
                fallo.get_or_insert(e);
            }
        }
        fallo.map_or(Ok(()), Err)
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        for c in &mut self.canales {
            c.cadena.olvidar();
        }
        self.cuenta = None;
        // El firmware se vuelve a cargar al sintonizar.
        preparar(self.u.as_ref(), self.placa)
    }

    fn mando(&self) -> Option<(Mapa, u64)> {
        self.placa.control.map(|c| match c {
            Control::Rc5(mapa) | Control::Nec(mapa) => (mapa, 100),
        })
    }

    fn leer_mando(&mut self) -> Result<Lectura, Fallo> {
        let mut b = [0u8; 5];
        comun::leer(self.u.as_ref(), 0, 0, u16::from(IR_DATOS), &mut b)?;
        let [estado, b1, b2, b3, b4] = b;
        let cuenta = estado & 0x7f;
        // La primera lectura solo dice desde dónde se cuenta.
        if self.cuenta.replace(cuenta).is_none_or(|antes| antes == cuenta) || cuenta == 0 {
            return Ok(Lectura::Nada);
        }
        Ok(match self.placa.control {
            // En RC5 los dos primeros son el sistema y la orden.
            Some(Control::Rc5(_)) => Lectura::Codigo {
                codigo: u32::from(b1) << 8 | u32::from(b2),
                alterna: estado & 0x80 != 0,
            },
            Some(Control::Nec(_)) => mando::codigo_nec([b1, b2, b3, b4]),
            None => Lectura::Nada,
        })
    }

    fn describir(&self) -> String {
        format!("em28xx {:04x}:{:04x}, {}", self.u.fabricante(), self.u.producto(), self.placa.nombre)
    }
}
