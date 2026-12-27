//! Los puentes em28xx de eMPIA (EM28174 y EM28178) de los sintonizadores con
//! demodulador Si2168 y sintonizador Si2157 o Si2146. El sintonizador cuelga
//! del bus I²C del demodulador, que le abre el paso.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Interfaz, TipoPunto};
use controlador::familias::camara::{EstadoSenal, InfoFrontal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::comun::{self, Bus, argumento};
use crate::silabs::{Si2157, Si2168, TS_PARALELO, TS_SERIE};
use crate::tele::{Forma, PAQUETES_ISO, Puente, Toma};

const I2C_RELOJ: u8 = 0x06;
const I2C_ESTADO: u8 = 0x05;
const XCLK: u8 = 0x0f;
const TS1_TAMANO: u8 = 0x5d;
const TS2_TAMANO: u8 = 0x5e;
const TS_HABILITA: u8 = 0x5f;
const GPIO: u8 = 0x80;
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

pub struct Placa {
    nombre: &'static str,
    patillas: &'static [Paso],
    modo_ts: u8,
    invertido: bool,
    puerto_fi: u8,
    es_2146: bool,
    /// (demodulador, sintonizador) de cada frontal.
    chips: &'static [(u8, u8)],
}

const PCTV_292E: Placa = Placa {
    nombre: "PCTV tripleStick 292e",
    patillas: PATILLAS_292E,
    modo_ts: TS_PARALELO,
    invertido: true,
    puerto_fi: 1,
    es_2146: false,
    chips: &[(0x64, 0x60)],
};
const T2_STICK_HD: Placa = Placa {
    nombre: "Terratec Cinergy T2 Stick HD",
    patillas: PATILLAS_T2_STICK,
    modo_ts: TS_PARALELO,
    invertido: false,
    puerto_fi: 0,
    es_2146: true,
    chips: &[(0x64, 0x60)],
};
const DUALHD: Placa = Placa {
    nombre: "Hauppauge WinTV-dualHD",
    patillas: PATILLAS_DUALHD,
    modo_ts: TS_SERIE,
    invertido: true,
    puerto_fi: 1,
    es_2146: false,
    chips: &[(0x64, 0x60), (0x67, 0x63)],
};

pub fn placa(fabricante: u16, producto: u16) -> Option<&'static Placa> {
    match (fabricante, producto) {
        (0x2013, 0x025f | 0x0264) | (0x2040, 0x0264 | 0x8264 | 0x8268) => Some(&PCTV_292E),
        (0xeb1a, 0x8179) => Some(&T2_STICK_HD),
        (0x2040, 0x0265 | 0x8265 | 0x8269 | 0x8278) => Some(&DUALHD),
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

struct Canal {
    demodulador: Si2168,
    sintonizador: Si2157,
    salida: Salida,
    segundo: bool,
    sintonizado: bool,
}

pub struct Em {
    u: Box<dyn AparatoUsb>,
    firmware: Firmware,
    placa: &'static Placa,
    canales: Vec<Canal>,
}

fn preparar(u: &dyn AparatoUsb, placa: &Placa) -> Result<(), Fallo> {
    escribir(u, XCLK, 0x27)?;
    // 400 kHz, esperando al chip, en el segundo bus.
    escribir(u, I2C_RELOJ, 0x45)?;
    espera::pausa_ms(50);
    for &(registro, valor, ms) in placa.patillas {
        escribir(u, registro, valor)?;
        espera::pausa_ms(ms);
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
        for (n, &(demodulador, sintonizador)) in placa.chips.iter().enumerate() {
            let Some(sale) = (if n == 0 { Some(primera) } else { salida(&interfaces, 0x85) }) else {
                diario.avisar(format!("el frontal {n} no tiene punto para su transporte"));
                continue;
            };
            let mut bus = I2c { u: u.as_ref() };
            let visto = Si2168::buscar(&mut bus, demodulador, placa.modo_ts).and_then(|mut d| {
                d.espectro_invertido = placa.invertido;
                d.paso(&mut bus, true)?;
                let s = Si2157::buscar(&mut bus, sintonizador, placa.puerto_fi);
                d.paso(&mut bus, false)?;
                let mut s = s?;
                s.es_2146 = placa.es_2146;
                Ok((d, s))
            });
            match visto {
                Ok((demodulador, sintonizador)) => canales.push(Canal {
                    demodulador,
                    sintonizador,
                    salida: sale,
                    segundo: n != 0,
                    sintonizado: false,
                }),
                Err(e) => diario.avisar(format!("el frontal {n} no responde: {e}")),
            }
        }
        if canales.is_empty() {
            return Err(Fallo::protocolo("ningún demodulador de la placa responde"));
        }
        diario.anotar(format!("{}: {} frontales", placa.nombre, canales.len()));
        Ok(Em { u, firmware, placa, canales })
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
            .map(|c| InfoFrontal {
                nombre: if c.segundo { format!("{} (segundo)", self.placa.nombre) } else { String::from(self.placa.nombre) },
                sistemas: alloc::vec![Sistema::DvbT, Sistema::DvbT2, Sistema::DvbC],
                frecuencia_min_hz: 48_000_000,
                frecuencia_max_hz: 870_000_000,
            })
            .collect()
    }

    fn sintonizar(&mut self, frontal: usize, p: &Parametros, diario: &mut Diario) -> Result<(), Fallo> {
        let (u, c, firmware) = self.canal(frontal)?;
        let mut bus = I2c { u };
        c.sintonizado = false;
        c.demodulador.iniciar(&mut bus, firmware, diario)?;
        c.demodulador.paso(&mut bus, true)?;
        let r = c.sintonizador.iniciar(&mut bus, firmware, diario).and_then(|()| c.sintonizador.sintonizar(&mut bus, p));
        c.demodulador.paso(&mut bus, false)?;
        r?;
        c.demodulador.sintonizar(&mut bus, p)?;
        c.sintonizado = true;
        Ok(())
    }

    fn estado(&mut self, frontal: usize, _emitiendo: bool) -> Result<EstadoSenal, Fallo> {
        let (u, c, _) = self.canal(frontal)?;
        if !c.sintonizado {
            return Ok(EstadoSenal::default());
        }
        c.demodulador.estado(&mut I2c { u })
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
            c.demodulador.paso(&mut bus, true)?;
            let r = c.sintonizador.dormir(&mut bus);
            c.demodulador.paso(&mut bus, false)?;
            if let Err(e) = r.and_then(|()| c.demodulador.dormir(&mut bus)) {
                fallo.get_or_insert(e);
            }
        }
        fallo.map_or(Ok(()), Err)
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        for c in &mut self.canales {
            c.demodulador.olvidar();
            c.sintonizador.olvidar();
        }
        // El firmware se vuelve a cargar al sintonizar.
        preparar(self.u.as_ref(), self.placa)
    }

    fn describir(&self) -> String {
        format!("em28xx {:04x}:{:04x}, {}", self.u.fabricante(), self.u.producto(), self.placa.nombre)
    }
}
