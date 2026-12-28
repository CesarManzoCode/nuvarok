//! El puente RTL2832U de Realtek: sus registros USB, el maestro I²C y su
//! demodulador DVB-T. Con él van un sintonizador (R820T, R828D, FC0012,
//! FC0013, FC2580, E4000, TUA9001 o Si2157) y, en los de DVB-T2 y cable, un
//! demodulador aparte: Si2168 con el Si2157; MN88472, MN88473 o CXD2837ER con
//! el R828D.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::camara::{EstadoSenal, InfoFrontal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware, espera};

use crate::ceroif::CeroIf;
use crate::comun::{self, Bus, argumento, log10_q24};
use crate::fc001x::Fc001x;
use crate::mando::{self, Lectura};
use crate::mandotablas::{self, Mapa};
use crate::panasonic::{Modelo, Panasonic};
use crate::r820t::R820t;
use crate::rtltablas as tablas;
use crate::silabs::{Si2157, Si2168, TS_SERIE, no_esta};
use crate::sony::Sony;
use crate::tele::{Forma, Puente, Toma};

const SYSCTL: u16 = 0x2000;
const EPA_CTL: u16 = 0x2148;
const EPA_MAXPKT: u16 = 0x2158;
const EPA_FIFO: u16 = 0x2160;
const DEMOD_CTL: u16 = 0x3000;
const GPIO_VALOR: u16 = 0x3001;
const GPIO_SALIDA: u16 = 0x3003;
const GPIO_DIRECCION: u16 = 0x3004;
const DEMOD_CTL1: u16 = 0x300b;
const USB_CTRL: u16 = 0x2010;
/// El receptor infrarrojo: su bandera, su control, lo guardado y cuánto hay.
const IR_AVISO: u16 = 0xfd01;
const IR_CONTROL: u16 = 0xfd02;
const IR_BUFER_CONTROL: u16 = 0xfd09;
const IR_CUANTOS: u16 = 0xfd0b;
const IR_BUFER: u16 = 0xfc00;
/// (registro, valor, bits) con que se enciende el receptor: su patilla, sus
/// tiempos (en pasos de 51 µs), su reloj y el arranque.
const IR_INICIALES: [(u16, u8, u8); 19] = [
    (DEMOD_CTL1, 0x00, 0x04), (DEMOD_CTL1, 0x00, 0x08), (USB_CTRL, 0x20, 0x20), (GPIO_DIRECCION, 0x00, 0x08),
    (GPIO_SALIDA, 0x08, 0x08), (GPIO_VALOR, 0x08, 0x08), (0xfd04, 0xd0, 0xff), (0xfd05, 0x07, 0xff),
    (0xfd06, 0xc0, 0xff), (0xfd07, 0x00, 0xff), (0xfd08, 0x03, 0xff), (0xfd0c, 0x09, 0xff), (0xfd03, 0x1c, 0xff),
    (0xfd14, 0x1e, 0xff), (0xfd15, 0x1e, 0xff), (IR_CONTROL, 0x80, 0xff), (IR_AVISO, 0x03, 0xff),
    (IR_BUFER_CONTROL, 0x80, 0xff), (IR_CONTROL, 0x80, 0xff),
];
const PUNTO_TS: u8 = 0x81;
const CRISTAL: u64 = 28_800_000;

/// El bloque de un registro del puente, para la petición de lectura.
fn bloque(registro: u16) -> u16 {
    match registro {
        0..0x3000 => 0x0100,
        0x3000..0x4000 => 0x0200,
        _ => 0x0201,
    }
}

fn leer(u: &dyn AparatoUsb, registro: u16) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    comun::leer(u, 0, registro, bloque(registro), &mut b)?;
    Ok(b[0])
}

fn escribir(u: &dyn AparatoUsb, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
    comun::escribir(u, 0, registro, bloque(registro) | 0x0010, datos)
}

fn cambiar(u: &dyn AparatoUsb, registro: u16, valor: u8, mascara: u8) -> Result<(), Fallo> {
    let v = leer(u, registro)?;
    escribir(u, registro, &[(v & !mascara) | (valor & mascara)])
}

/// Lee del demodulador; `registro` es `página << 8 | dirección`.
fn demod_leer(u: &dyn AparatoUsb, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
    comun::leer(u, 0, (registro & 0xff) << 8 | 0x20, registro >> 8, destino)
}

fn demod_escribir(u: &dyn AparatoUsb, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
    comun::escribir(u, 0, (registro & 0xff) << 8 | 0x20, 0x0010 | registro >> 8, datos)
}

/// Cambia los bits `alto..=bajo` de un registro de uno a cuatro bytes.
fn campo(u: &dyn AparatoUsb, (registro, alto, bajo, valor): tablas::Campo) -> Result<(), Fallo> {
    let largo = usize::from(alto / 8) + 1;
    let mut b = [0u8; 4];
    let trozo = b.get_mut(4usize.saturating_sub(largo)..).unwrap_or_default();
    demod_leer(u, registro, trozo)?;
    let mascara = u32::MAX >> 31u32.saturating_sub(u32::from(alto - bajo)).min(31);
    let v = (u32::from_be_bytes(b) & !(mascara << bajo)) | ((valor & mascara) << bajo);
    let nuevo = v.to_be_bytes();
    demod_escribir(u, registro, nuevo.get(4usize.saturating_sub(largo)..).unwrap_or_default())
}

/// El maestro I²C del puente.
struct I2c<'a> {
    u: &'a dyn AparatoUsb,
    /// Con un segundo demodulador las escrituras largas van de otra forma.
    directa: bool,
}

impl Bus for I2c<'_> {
    fn enviar(&mut self, dir: u8, datos: &[u8]) -> Result<(), Fallo> {
        let a = u16::from(dir) << 1;
        match datos.split_first() {
            Some((&primero, resto)) if !self.directa && datos.len() <= 22 => {
                comun::escribir(self.u, 0, u16::from(primero) << 8 | a, 0x0310, resto)
            }
            _ => comun::escribir(self.u, 0, a, 0x0610, datos),
        }
    }

    fn pedir(&mut self, dir: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        comun::leer(self.u, 0, u16::from(dir) << 1, 0x0600, destino)
    }

    fn preguntar(&mut self, dir: u8, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        comun::leer(self.u, 0, u16::from(registro) << 8 | u16::from(dir) << 1, 0x0300, destino)
    }
}

enum Sintonia {
    R820t(R820t),
    Fc001x(Fc001x),
    Si2157(Si2157),
    CeroIf(CeroIf),
}

/// El demodulador que va además del del puente.
enum Esclavo {
    Silabs(Si2168),
    Panasonic(Panasonic),
    Sony(Sony),
}

impl Esclavo {
    fn nombre(&self) -> &'static str {
        match self {
            Esclavo::Silabs(_) => "Si2168",
            Esclavo::Panasonic(d) => d.nombre(),
            Esclavo::Sony(_) => "CXD2837ER",
        }
    }
}

pub struct Rtl {
    u: Box<dyn AparatoUsb>,
    firmware: Firmware,
    sintonia: Sintonia,
    cable: Option<Esclavo>,
    /// El sistema sintonizado.
    sistema: Option<Sistema>,
    /// Lo recibe el segundo demodulador.
    ajeno: bool,
    /// El puente está dejando pasar su transporte.
    pasando: bool,
    emitiendo: bool,
    /// Las teclas del mando que trae, si se sabe cuál es.
    mapa: Option<Mapa>,
}

/// El mando de los que traen uno conocido; los tres mandan NEC.
fn mapa_del_mando(fabricante: u16, producto: u16) -> Option<Mapa> {
    match (fabricante, producto) {
        (0x0ccd, 0x00a9) => Some(mandotablas::TERRATEC_SLIM),
        (0x0413, 0x6f12) => Some(mandotablas::LEADTEK),
        (0x15f4, 0x0131) => Some(mandotablas::ASTROMETA),
        _ => None,
    }
}

fn iniciar_mando(u: &dyn AparatoUsb) -> Result<(), Fallo> {
    for (registro, valor, bits) in IR_INICIALES {
        cambiar(u, registro, valor, bits)?;
    }
    Ok(())
}

fn paso(u: &dyn AparatoUsb, abierto: bool) -> Result<(), Fallo> {
    demod_escribir(u, 0x101, &[if abierto { 0x18 } else { 0x10 }])
}

fn iniciar_puente(u: &dyn AparatoUsb) -> Result<(), Fallo> {
    let v = leer(u, SYSCTL)?;
    escribir(u, SYSCTL, &[v | 0x09])?;
    escribir(u, EPA_MAXPKT, &[0x00, 0x02, 0x00, 0x00])?;
    escribir(u, EPA_FIFO, &[0x14, 0x00, 0x00, 0x00])
}

fn corriente(u: &dyn AparatoUsb, encendido: bool) -> Result<(), Fallo> {
    if encendido {
        cambiar(u, GPIO_VALOR, 0x08, 0x18)?;
        cambiar(u, DEMOD_CTL1, 0x00, 0x10)?;
        cambiar(u, DEMOD_CTL, 0x80, 0x80)?;
        cambiar(u, DEMOD_CTL, 0x20, 0x20)?;
        escribir(u, EPA_CTL, &[0x00, 0x00])
    } else {
        cambiar(u, GPIO_VALOR, 0x10, 0x10)?;
        cambiar(u, DEMOD_CTL, 0x00, 0x80)?;
        escribir(u, EPA_CTL, &[0x10, 0x02])
    }
}

/// Reinicia por sus patillas el sintonizador de Silicon Labs.
fn reiniciar_silabs(u: &dyn AparatoUsb) -> Result<(), Fallo> {
    for v in [0x00, 0x21] {
        cambiar(u, GPIO_VALOR, v, 0x21)?;
        cambiar(u, GPIO_SALIDA, v, 0x21)?;
        espera::pausa_ms(50);
    }
    Ok(())
}

fn salidas_tua(u: &dyn AparatoUsb) -> Result<(), Fallo> {
    cambiar(u, GPIO_DIRECCION, 0x00, 0x12)?;
    cambiar(u, GPIO_SALIDA, 0x12, 0x12)
}

/// Las patillas del TUA9001: la 4 lo tiene en reinicio y la 1 le deja recibir.
fn patillas_tua(u: &dyn AparatoUsb, reinicio: bool, recibe: bool) -> Result<(), Fallo> {
    let v = u8::from(reinicio) << 4 | u8::from(recibe) << 1;
    cambiar(u, GPIO_VALOR, v, 0x12)
}

/// Enciende, tras apagarlo para reiniciarlo, el demodulador que cuelga de la
/// patilla 0 en las placas con R828D.
fn alimentar_esclavo(u: &dyn AparatoUsb) -> Result<(), Fallo> {
    cambiar(u, GPIO_VALOR, 0x00, 0x01)?;
    cambiar(u, GPIO_SALIDA, 0x00, 0x01)?;
    espera::pausa_ms(50);
    cambiar(u, GPIO_VALOR, 0x01, 0x01)?;
    cambiar(u, GPIO_DIRECCION, 0x00, 0x01)?;
    cambiar(u, GPIO_SALIDA, 0x01, 0x01)?;
    espera::pausa_ms(20);
    Ok(())
}

/// Lee un registro de un chip del bus, si es que hay alguno ahí.
fn mirar(bus: &mut I2c<'_>, dir: u8, registro: u8) -> Option<u8> {
    let mut b = [0u8; 1];
    bus.preguntar(dir, registro, &mut b).ok().map(|()| b[0])
}

/// Qué segundo demodulador se ha visto. El Si2168 se termina de reconocer con
/// el paso ya cerrado.
enum Hay {
    Nada,
    Si2168,
    Otro(Esclavo),
}

/// Mira qué sintonizador y qué segundo demodulador hay. Con el paso abierto.
fn reconocer(u: &dyn AparatoUsb) -> Result<(Sintonia, Hay), Fallo> {
    let mut bus = I2c { u, directa: false };
    if mirar(&mut bus, 0x63, 0x00) == Some(0xa1) {
        return Ok((Sintonia::Fc001x(Fc001x { es_0013: false }), Hay::Nada));
    }
    if mirar(&mut bus, 0x63, 0x00) == Some(0xa3) {
        return Ok((Sintonia::Fc001x(Fc001x { es_0013: true }), Hay::Nada));
    }
    if mirar(&mut bus, 0x56, 0x01) == Some(0x56) {
        return Ok((Sintonia::CeroIf(CeroIf::Fc2580), Hay::Nada));
    }
    let mut id = [0u8; 2];
    if bus.preguntar(0x60, 0x7e, &mut id).is_ok() && id == [0x23, 0x28] {
        salidas_tua(u)?;
        return Ok((Sintonia::CeroIf(CeroIf::Tua9001), Hay::Nada));
    }
    if mirar(&mut bus, 0x64, 0x02) == Some(0x40) {
        return Ok((Sintonia::CeroIf(CeroIf::E4000), Hay::Nada));
    }
    if mirar(&mut bus, 0x1a, 0x00) == Some(0x69) {
        return Ok((Sintonia::R820t(R820t::nuevo(false)), Hay::Nada));
    }
    if mirar(&mut bus, 0x3a, 0x00) == Some(0x69) {
        alimentar_esclavo(u)?;
        let esclavo = match (mirar(&mut bus, 0x1c, 0xff), mirar(&mut bus, 0x6c, 0xfd)) {
            (Some(0x02), _) => Some(Esclavo::Panasonic(Panasonic::nuevo(Modelo::Mn88472))),
            (Some(0x03), _) => Some(Esclavo::Panasonic(Panasonic::nuevo(Modelo::Mn88473))),
            (_, Some(0xb1)) => Some(Esclavo::Sony(Sony::nuevo())),
            _ => None,
        };
        return Ok((Sintonia::R820t(R820t::nuevo(true)), esclavo.map_or(Hay::Nada, Hay::Otro)));
    }
    reiniciar_silabs(u)?;
    if mirar(&mut bus, 0x60, 0x00).is_some_and(|v| v & 0x80 != 0) {
        let si = Si2157::buscar(&mut bus, 0x60, 0)?;
        let hay = if mirar(&mut bus, 0x64, 0x00).is_some_and(|v| v & 0x80 != 0) { Hay::Si2168 } else { Hay::Nada };
        return Ok((Sintonia::Si2157(si), hay));
    }
    Err(Fallo::no_soportado(
        "el sintonizador de este RTL2832U (no es R820T, R828D, FC0012, FC0013, FC2580, E4000, TUA9001 ni Si2157)",
    ))
}

impl Rtl {
    pub fn abrir(mut u: Box<dyn AparatoUsb>, firmware: Firmware, diario: &mut Diario) -> Result<Rtl, Fallo> {
        if u.interfaces().first().is_some_and(|i| i.numero != 0) {
            return Err(Fallo::no_soportado("esta interfaz del RTL2832U (la del sintonizador es la 0)"));
        }
        u.tomar_interfaz(0).map_err(|e| e.en("tomar la interfaz"))?;
        let a = u.as_ref();
        iniciar_puente(a).map_err(|e| e.en("iniciar el puente"))?;
        corriente(a, true).map_err(|e| e.en("encender el demodulador"))?;
        cambiar(a, GPIO_DIRECCION, 0x00, 0x40)?;
        cambiar(a, GPIO_SALIDA, 0x48, 0x48)?;
        paso(a, true)?;
        let visto = reconocer(a);
        paso(a, false)?;
        let (sintonia, hay) = visto?;
        let cable = match hay {
            Hay::Nada => None,
            Hay::Otro(d) => Some(d),
            Hay::Si2168 => match Si2168::buscar(&mut I2c { u: a, directa: true }, 0x64, TS_SERIE) {
                Ok(mut d) => {
                    d.reloj_ts_a_saltos = true;
                    Some(Esclavo::Silabs(d))
                }
                Err(e) if no_esta(&e) => None,
                Err(e) => {
                    diario.avisar(format!("el segundo demodulador no se usa: {e}"));
                    None
                }
            },
        };
        let ajeno = cable.is_some();
        let mapa = mapa_del_mando(u.fabricante(), u.producto());
        let mut rtl = Rtl { u, firmware, sintonia, cable, sistema: None, ajeno, pasando: false, emitiendo: false, mapa };
        rtl.preparar(diario)?;
        if rtl.mapa.is_some()
            && let Err(e) = iniciar_mando(rtl.u.as_ref())
        {
            diario.avisar(format!("el mando a distancia no se usa: {e}"));
            rtl.mapa = None;
        }
        diario.anotar(rtl.describir());
        Ok(rtl)
    }

    /// Carga el demodulador y deja listo el sintonizador.
    fn preparar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let u = self.u.as_ref();
        campo(u, (0x101, 2, 2, 0))?;
        let propia: &[tablas::Campo] = match self.sintonia {
            Sintonia::R820t(_) => &tablas::PARA_R820T,
            Sintonia::Fc001x(_) => &tablas::PARA_FC001X,
            Sintonia::Si2157(_) => &tablas::PARA_SI2157,
            Sintonia::CeroIf(CeroIf::E4000) => &tablas::PARA_E4000,
            Sintonia::CeroIf(CeroIf::Fc2580) => &tablas::PARA_FC2580,
            Sintonia::CeroIf(CeroIf::Tua9001) => &tablas::PARA_TUA9001,
        };
        for &c in tablas::INICIALES.iter().chain(propia) {
            campo(u, c).map_err(|e| e.en("cargar el demodulador"))?;
        }
        let mut bus = I2c { u, directa: self.cable.is_some() };
        match &mut self.sintonia {
            Sintonia::R820t(s) => {
                paso(u, true)?;
                let r = s.iniciar(&mut bus, diario);
                paso(u, false)?;
                r
            }
            Sintonia::Fc001x(s) => {
                paso(u, true)?;
                let r = s.iniciar(&mut bus);
                paso(u, false)?;
                r
            }
            Sintonia::Si2157(s) => s.iniciar(&mut bus, &self.firmware, diario),
            Sintonia::CeroIf(c) => {
                if *c == CeroIf::Tua9001 {
                    patillas_tua(u, false, false)?;
                }
                paso(u, true)?;
                let r = c.iniciar(&mut bus);
                paso(u, false)?;
                r
            }
        }
        .map_err(|e| e.en("iniciar el sintonizador"))
    }

    fn nombre_sintonizador(&self) -> &'static str {
        match &self.sintonia {
            Sintonia::R820t(s) => s.nombre(),
            Sintonia::Fc001x(s) if s.es_0013 => "FC0013",
            Sintonia::Fc001x(_) => "FC0012",
            Sintonia::Si2157(_) => "Si2157",
            Sintonia::CeroIf(c) => c.nombre(),
        }
    }

    /// Sintonizar y recibir con el demodulador del propio puente.
    fn dvbt(&mut self, p: &Parametros, hz: u32) -> Result<(), Fallo> {
        let banda = match p.ancho_hz {
            6_000_000 => 0,
            7_000_000 => 1,
            8_000_000 => 2,
            a => return Err(argumento(format!("el RTL2832U recibe canales de 6, 7 u 8 MHz, no de {a} Hz"))),
        };
        let u = self.u.as_ref();
        cambiar(u, DEMOD_CTL, 0x48, 0x48)?;
        if let Sintonia::Fc001x(s) = &self.sintonia
            && !s.es_0013
        {
            // La patilla 6 elige la entrada de UHF.
            cambiar(u, GPIO_VALOR, if hz > 300_000_000 { 0x40 } else { 0x00 }, 0x40)?;
        }
        let mut bus = I2c { u, directa: false };
        let fi = match &mut self.sintonia {
            Sintonia::R820t(s) => {
                paso(u, true)?;
                let r = s.sintonizar(&mut bus, hz, p.ancho_hz, Sistema::DvbT);
                paso(u, false)?;
                r?
            }
            Sintonia::Fc001x(s) => {
                paso(u, true)?;
                let r = s.sintonizar(&mut bus, hz, p.ancho_hz);
                paso(u, false)?;
                r?;
                0
            }
            Sintonia::Si2157(s) => s.sintonizar(&mut bus, p)?,
            Sintonia::CeroIf(c) => {
                let tua = *c == CeroIf::Tua9001;
                if tua {
                    patillas_tua(u, false, false)?;
                }
                paso(u, true)?;
                let r = c.sintonizar(&mut bus, hz, p.ancho_hz);
                paso(u, false)?;
                r?;
                if tua {
                    patillas_tua(u, false, true)?;
                }
                0
            }
        };
        // La frecuencia intermedia, en partes del cristal y con signo contrario.
        let partes = (u64::from(fi) % CRISTAL) * 0x40_0000 / CRISTAL;
        campo(u, (0x1b1, 0, 0, u32::from(fi == 0)))?;
        campo(u, (0x119, 21, 0, (partes as u32).wrapping_neg() & 0x3f_ffff))?;
        let modo: u64 = [48_000_000, 56_000_000, 64_000_000][banda];
        for (i, v) in tablas::ANCHOS[banda].iter().enumerate() {
            demod_escribir(u, 0x11c + i as u16, &[*v])?;
        }
        let remuestreo = CRISTAL * 7 * 0x40_0000 / modo;
        campo(u, (0x19f, 27, 2, (remuestreo & 0x3ff_ffff) as u32))?;
        let desvio = (modo << 20) / (CRISTAL * 7);
        campo(u, (0x19d, 23, 4, (desvio as u32).wrapping_neg() & 0xf_ffff))?;
        campo(u, (0x101, 2, 2, 1))?;
        campo(u, (0x101, 2, 2, 0))
    }

    fn estado_dvbt(&self) -> Result<EstadoSenal, Fallo> {
        let u = self.u.as_ref();
        let mut b = [0u8; 2];
        demod_leer(u, 0x351, &mut b[..1])?;
        let fase = (b[0] >> 3) & 0x0f;
        let mut e = EstadoSenal {
            senal: fase >= 10,
            portadora: fase >= 10,
            sincronia: fase == 11,
            bloqueo: fase == 11,
            ..Default::default()
        };
        if fase >= 10 {
            demod_leer(u, 0x33c, &mut b[..1])?;
            let constelacion = usize::from((b[0] >> 2) & 0x03);
            let jerarquia = usize::from((b[0] >> 4) & 0x07);
            const REFERENCIA: [[u32; 4]; 3] = [
                [85_387_325, 85_387_325, 85_387_325, 85_387_325],
                [86_676_178, 86_676_178, 87_167_949, 87_795_660],
                [87_659_938, 87_659_938, 87_885_178, 88_241_743],
            ];
            let referencia = REFERENCIA.get(constelacion).and_then(|f| f.get(jerarquia)).copied();
            demod_leer(u, 0x40c, &mut b)?;
            let medida = u16::from_be_bytes(b);
            if let Some(r) = referencia
                && medida != 0
            {
                e.ruido_mdb = Some((r.saturating_sub(log10_q24(u32::from(medida))) / ((1 << 24) / 10_000)) as i32);
            }
        }
        if fase == 11 {
            // Errores de cada millón de bits.
            demod_leer(u, 0x34e, &mut b)?;
            e.errores_bit = Some(u64::from(u16::from_be_bytes(b)) * 1000);
        }
        Ok(e)
    }

    /// Pone la frecuencia en el sintonizador y programa el otro demodulador.
    fn por_el_otro(&mut self, p: &Parametros, hz: u32, diario: &mut Diario) -> Result<(), Fallo> {
        let u = self.u.as_ref();
        cambiar(u, DEMOD_CTL, 0x00, 0x48)?;
        let mut bus = I2c { u, directa: true };
        match (&mut self.cable, &mut self.sintonia) {
            (Some(Esclavo::Silabs(d)), Sintonia::Si2157(s)) => {
                s.iniciar(&mut bus, &self.firmware, diario)?;
                d.iniciar(&mut bus, &self.firmware, diario)?;
                s.sintonizar(&mut bus, p)?;
                d.sintonizar(&mut bus, p)
            }
            (Some(Esclavo::Panasonic(d)), Sintonia::R820t(s)) => {
                d.iniciar(&mut bus, &self.firmware, diario)?;
                paso(u, true)?;
                let r = s.sintonizar(&mut I2c { u, directa: false }, hz, p.ancho_hz, p.sistema);
                paso(u, false)?;
                d.sintonizar(&mut bus, p, r?)
            }
            (Some(Esclavo::Sony(d)), Sintonia::R820t(s)) => {
                d.iniciar(&mut bus)?;
                paso(u, true)?;
                let r = s.sintonizar(&mut I2c { u, directa: false }, hz, p.ancho_hz, p.sistema);
                paso(u, false)?;
                d.sintonizar(&mut bus, p, r?)
            }
            _ => Err(Fallo::no_soportado("ese segundo demodulador con ese sintonizador")),
        }
    }

    fn dejar_pasar(&mut self, pasar: bool) -> Result<(), Fallo> {
        if self.pasando != pasar {
            self.transporte_ajeno(pasar)?;
            self.pasando = pasar;
        }
        Ok(())
    }

    /// Hace pasar por el puente el transporte del segundo demodulador.
    fn transporte_ajeno(&self, encendido: bool) -> Result<(), Fallo> {
        let u = self.u.as_ref();
        if encendido {
            campo(u, (0x101, 2, 2, 0))?;
            demod_escribir(u, 0x10c, &[0x5f, 0xff])?;
            campo(u, (0x021, 3, 3, 1))?;
            demod_escribir(u, 0x0bc, &[0x18])?;
            demod_escribir(u, 0x192, &[0x7f, 0xf7, 0xff])
        } else {
            demod_escribir(u, 0x192, &[0x00, 0x0f, 0xff])?;
            demod_escribir(u, 0x0bc, &[0x08])?;
            campo(u, (0x021, 3, 3, 0))?;
            demod_escribir(u, 0x10c, &[0x00, 0x00])?;
            campo(u, (0x101, 2, 2, 1))
        }
    }
}

impl Puente for Rtl {
    fn usb(&self) -> &dyn AparatoUsb {
        self.u.as_ref()
    }

    fn usb_mut(&mut self) -> &mut dyn AparatoUsb {
        self.u.as_mut()
    }

    fn frontales(&self) -> Vec<InfoFrontal> {
        let (sistemas, minima, maxima) = if self.cable.is_some() {
            (alloc::vec![Sistema::DvbT, Sistema::DvbT2, Sistema::DvbC], 48_000_000, 870_000_000)
        } else {
            (alloc::vec![Sistema::DvbT], 174_000_000, 862_000_000)
        };
        alloc::vec![InfoFrontal {
            nombre: format!("RTL2832U con {}", self.nombre_sintonizador()),
            sistemas,
            frecuencia_min_hz: minima,
            frecuencia_max_hz: maxima,
        }]
    }

    fn sintonizar(&mut self, _frontal: usize, p: &Parametros, diario: &mut Diario) -> Result<(), Fallo> {
        let hz = u32::try_from(p.frecuencia_hz).map_err(|_| argumento("frecuencia fuera de rango"))?;
        self.sistema = None;
        // La televisión terrestre de primera la recibe el propio puente cuando
        // el otro demodulador no la necesita para nada más.
        self.ajeno = match &self.cable {
            Some(Esclavo::Silabs(_)) => true,
            Some(_) => p.sistema != Sistema::DvbT,
            None => false,
        };
        if !self.ajeno {
            if p.sistema != Sistema::DvbT {
                return Err(Fallo::no_soportado(&format!("{:?} sin un segundo demodulador", p.sistema)));
            }
            self.dejar_pasar(false)?;
            self.dvbt(p, hz)?;
        } else {
            self.por_el_otro(p, hz, diario)?;
            self.dejar_pasar(self.emitiendo)?;
        }
        self.sistema = Some(p.sistema);
        Ok(())
    }

    fn estado(&mut self, _frontal: usize, _emitiendo: bool) -> Result<EstadoSenal, Fallo> {
        if self.sistema.is_none() {
            return Ok(EstadoSenal::default());
        }
        if !self.ajeno {
            return self.estado_dvbt();
        }
        let mut bus = I2c { u: self.u.as_ref(), directa: true };
        match &mut self.cable {
            Some(Esclavo::Silabs(d)) => d.estado(&mut bus),
            Some(Esclavo::Panasonic(d)) => d.estado(&mut bus),
            Some(Esclavo::Sony(d)) => d.estado(&mut bus),
            None => Ok(EstadoSenal::default()),
        }
    }

    fn filtrar(&mut self, _frontal: usize, pids: Option<&[u16]>) -> Result<bool, Fallo> {
        let u = self.u.as_ref();
        // Con el transporte del otro demodulador, el filtro es otro juego de registros.
        let base: u16 = if self.ajeno { 0x020 } else { 0x060 };
        let control = base + 1;
        let lista = pids.filter(|l| l.len() <= 32);
        if let Some(lista) = lista {
            let mut mapa = 0u32;
            for (i, &pid) in lista.iter().enumerate() {
                if pid <= 0x1fff {
                    mapa |= 1 << i;
                    demod_escribir(u, base + 6 + 2 * i as u16, &pid.to_be_bytes())?;
                }
            }
            demod_escribir(u, base + 2, &mapa.to_le_bytes())?;
        }
        let mut b = [0u8; 1];
        demod_leer(u, control, &mut b)?;
        demod_escribir(u, control, &[(b[0] & 0x3f) | if lista.is_some() { 0x80 } else { 0x00 }])?;
        Ok(lista.is_some())
    }

    fn toma(&self, _frontal: usize) -> Result<Toma, Fallo> {
        Ok(Toma { punto: PUNTO_TS, interfaz: 0, alternativa: None, forma: Forma::Bulk(8 * 512), cola: 6 })
    }

    fn encender(&mut self, _frontal: usize) -> Result<(), Fallo> {
        let u = self.u.as_ref();
        escribir(u, EPA_CTL, &[0x10, 0x02])?;
        let _ = u.despejar(PUNTO_TS);
        self.emitiendo = true;
        self.dejar_pasar(self.ajeno)?;
        escribir(self.u.as_ref(), EPA_CTL, &[0x00, 0x00])
    }

    fn apagar(&mut self, _frontal: usize) -> Result<(), Fallo> {
        self.emitiendo = false;
        self.dejar_pasar(false)?;
        escribir(self.u.as_ref(), EPA_CTL, &[0x10, 0x02])
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.sistema = None;
        let u = self.u.as_ref();
        let mut bus = I2c { u, directa: self.cable.is_some() };
        match &mut self.cable {
            Some(Esclavo::Silabs(d)) => d.dormir(&mut bus)?,
            Some(Esclavo::Panasonic(d)) => d.dormir(&mut bus)?,
            Some(Esclavo::Sony(d)) => d.dormir(&mut bus)?,
            None => {}
        }
        match &mut self.sintonia {
            Sintonia::R820t(s) => {
                paso(u, true)?;
                let r = s.dormir(&mut bus);
                paso(u, false)?;
                r?;
            }
            Sintonia::Fc001x(_) => {}
            Sintonia::Si2157(s) => s.dormir(&mut bus)?,
            Sintonia::CeroIf(c) => {
                paso(u, true)?;
                let r = c.dormir(&mut bus);
                paso(u, false)?;
                r?;
                if *c == CeroIf::Tua9001 {
                    patillas_tua(u, true, false)?;
                }
            }
        }
        cambiar(u, DEMOD_CTL, 0x00, 0x48)?;
        corriente(u, false)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        match &mut self.cable {
            Some(Esclavo::Silabs(d)) => d.olvidar(),
            Some(Esclavo::Panasonic(d)) => d.olvidar(),
            Some(Esclavo::Sony(d)) => d.olvidar(),
            None => {}
        }
        self.pasando = false;
        self.emitiendo = false;
        let u = self.u.as_ref();
        iniciar_puente(u)?;
        corriente(u, true)?;
        cambiar(u, GPIO_DIRECCION, 0x00, 0x40)?;
        cambiar(u, GPIO_SALIDA, 0x48, 0x48)?;
        match &mut self.sintonia {
            Sintonia::Si2157(s) => {
                s.olvidar();
                reiniciar_silabs(u)?;
            }
            Sintonia::CeroIf(CeroIf::Tua9001) => salidas_tua(u)?,
            _ => {}
        }
        if matches!(self.cable, Some(Esclavo::Panasonic(_) | Esclavo::Sony(_))) {
            alimentar_esclavo(u)?;
        }
        self.preparar(diario)?;
        if self.mapa.is_some()
            && let Err(e) = iniciar_mando(self.u.as_ref())
        {
            diario.avisar(format!("el mando a distancia no vuelve: {e}"));
        }
        Ok(())
    }

    fn mando(&self) -> Option<(Mapa, u64)> {
        self.mapa.map(|m| (m, 200))
    }

    fn leer_mando(&mut self) -> Result<Lectura, Fallo> {
        let u = self.u.as_ref();
        if leer(u, IR_AVISO)? != 0x83 {
            return Ok(Lectura::Nada);
        }
        let mut muestras = [0u8; 128];
        let cuantas = usize::from(leer(u, IR_CUANTOS)?).min(muestras.len());
        let trozo = muestras.get_mut(..cuantas).unwrap_or_default();
        if !trozo.is_empty() {
            comun::leer(u, 0, IR_BUFER, bloque(IR_BUFER), trozo)?;
        }
        // Lo leído se descarta y el receptor vuelve a escuchar.
        escribir(u, IR_AVISO, &[0x03])?;
        escribir(u, IR_BUFER_CONTROL, &[0x80])?;
        escribir(u, IR_CONTROL, &[0x80])?;
        Ok(mando::nec(trozo))
    }

    fn describir(&self) -> String {
        format!(
            "RTL2832U {:04x}:{:04x}, sintonizador {}{}",
            self.u.fabricante(),
            self.u.producto(),
            self.nombre_sintonizador(),
            self.cable.as_ref().map(|d| format!(" y demodulador {}", d.nombre())).unwrap_or_default()
        )
    }
}
