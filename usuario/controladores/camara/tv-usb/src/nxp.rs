//! El demodulador de satélite NXP TDA10071: DVB-S y S2. Su firmware maneja
//! también el sintonizador Conexant CX24118A; la antena se alimenta con un
//! A8293. Los ajustes y las órdenes van por una cajonera de registros.

use alloc::format;
use alloc::string::String;

use controlador::familias::camara::{EstadoSenal, Fec, Lnb, Modulacion, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware, espera};

use crate::comun::{Bus, argumento};
use crate::montage::tension_a8293;

const FIRMWARE: &str = "dvb-fe-tda10071.fw";
/// Reloj del demodulador en la placa que se maneja, en kHz.
const RELOJ_KHZ: u16 = 40_444;
const MULTIPLICADOR: u8 = 20;
/// El sintonizador, en el bus propio del demodulador.
const SINTONIZADOR: u8 = 0x14;
/// Bytes de firmware por transferencia (con el registro, 64).
const TROZO: usize = 63;

const ORDEN_INICIAR: u8 = 0x10;
const ORDEN_CANAL: u8 = 0x11;
const ORDEN_TRANSPORTE: u8 = 0x13;
const ORDEN_SINTONIZADOR: u8 = 0x15;
const ORDEN_AGC: u8 = 0x1a;
const ORDEN_LNB: u8 = 0x20;
const ORDEN_DISEQC: u8 = 0x21;
const ORDEN_TONO: u8 = 0x23;
const ORDEN_VERSION: u8 = 0x35;
const ORDEN_DORMIR: u8 = 0x36;
const ORDEN_MEDIDAS: u8 = 0x3e;

/// (registro, valor, máscara) antes de cargar el firmware.
const FRIO: [(u8, u8, u8); 43] = [
    (0xf1, 0x70, 0xff), (0x88, MULTIPLICADOR, 0x3f), (0x89, 0x00, 0x10), (0x89, 0x10, 0x10), (0xc0, 0x01, 0x01),
    (0xc0, 0x00, 0x01), (0xe0, 0xff, 0xff), (0xe0, 0x00, 0xff), (0x96, 0x1e, 0x7e), (0x8b, 0x08, 0x08),
    (0x8b, 0x00, 0x08), (0x8f, 0x1a, 0x7e), (0x8c, 0x68, 0xff), (0x8d, 0x08, 0xff), (0x8e, 0x4c, 0xff),
    (0x8f, 0x01, 0x01), (0x8b, 0x04, 0x04), (0x8b, 0x00, 0x04), (0x87, 0x05, 0x07), (0x80, 0x00, 0x20),
    (0xc8, 0x01, 0xff), (0xb4, 0x47, 0xff), (0xb5, 0x9c, 0xff), (0xb6, 0x7d, 0xff), (0xba, 0x00, 0x03),
    (0xb7, 0x47, 0xff), (0xb8, 0x9c, 0xff), (0xb9, 0x7d, 0xff), (0xba, 0x00, 0x0c), (0xc8, 0x00, 0xff),
    (0xcd, 0x00, 0x04), (0xcd, 0x00, 0x20), (0xe8, 0x02, 0xff), (0xcf, 0x20, 0xff), (0x9b, 0xd7, 0xff),
    (0x9a, 0x01, 0x03), (0xa8, 0x05, 0x0f), (0xa8, 0x65, 0xf0), (0xa6, 0xa0, 0xf0), (0x9d, 0x50, 0xfc),
    (0x9e, 0x20, 0xe0), (0xa3, 0x1c, 0x7c), (0xd5, 0x03, 0x03),
];
/// Lo que se quita al dormir y se pone al despertar.
const REPOSO: [(u8, u8); 10] = [
    (0xcd, 0x07), (0x80, 0x02), (0xcd, 0xc0), (0xce, 0x1b), (0x9d, 0x01), (0x9d, 0x02), (0x9e, 0x01), (0x87, 0x80),
    (0xce, 0x08), (0xce, 0x10),
];

pub struct Tda10071 {
    dir: u8,
    cargado: bool,
    despierto: bool,
    sistema: Option<Sistema>,
    /// El escalón de tensión en el que está la antena.
    escalon: usize,
}

fn leer(bus: &mut dyn Bus, dir: u8, registro: u8) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    bus.preguntar(dir, registro, &mut b)?;
    Ok(b[0])
}

/// El valor que la orden de canal usa para cada sistema, modulación y tasa.
fn modo(sistema: Sistema, m: Modulacion, fec: Fec) -> Option<u8> {
    use Fec::*;
    Some(match sistema {
        Sistema::DvbS => match (m, fec) {
            (Modulacion::Auto | Modulacion::Qpsk, Auto) => 0x2d,
            (Modulacion::Auto | Modulacion::Qpsk, F1_2) => 0x2e,
            (Modulacion::Auto | Modulacion::Qpsk, F2_3) => 0x2f,
            (Modulacion::Auto | Modulacion::Qpsk, F3_4) => 0x30,
            (Modulacion::Auto | Modulacion::Qpsk, F5_6) => 0x31,
            (Modulacion::Auto | Modulacion::Qpsk, F7_8) => 0x32,
            _ => return None,
        },
        _ => match (m, fec) {
            (Modulacion::Auto | Modulacion::Qpsk | Modulacion::Psk8, Auto) => 0x00,
            (Modulacion::Qpsk, F1_2) => 0x04,
            (Modulacion::Qpsk, F3_5) => 0x05,
            (Modulacion::Qpsk, F2_3) => 0x06,
            (Modulacion::Qpsk, F3_4) => 0x07,
            (Modulacion::Qpsk, F4_5) => 0x08,
            (Modulacion::Qpsk, F5_6) => 0x09,
            (Modulacion::Qpsk, F8_9) => 0x0a,
            (Modulacion::Qpsk, F9_10) => 0x0b,
            (Modulacion::Psk8, F3_5) => 0x0c,
            (Modulacion::Psk8, F2_3) => 0x0d,
            (Modulacion::Psk8, F3_4) => 0x0e,
            (Modulacion::Psk8, F5_6) => 0x0f,
            (Modulacion::Psk8, F8_9) => 0x10,
            (Modulacion::Psk8, F9_10) => 0x11,
            _ => return None,
        },
    })
}

impl Tda10071 {
    pub fn buscar(bus: &mut dyn Bus, dir: u8) -> Result<Tda10071, Fallo> {
        let id = (leer(bus, dir, 0xff)?, leer(bus, dir, 0xdd)?, leer(bus, dir, 0xfe)?);
        if id != (0x0f, 0x00, 0x01) {
            return Err(Fallo::no_soportado(&format!("el demodulador de satélite de identidad {id:02x?}")));
        }
        Ok(Tda10071 { dir, cargado: false, despierto: false, sistema: None, escalon: 0 })
    }

    fn poner(&self, bus: &mut dyn Bus, registro: u8, valor: u8) -> Result<(), Fallo> {
        bus.enviar(self.dir, &[registro, valor])
    }

    fn cambiar(&self, bus: &mut dyn Bus, registro: u8, valor: u8, mascara: u8) -> Result<(), Fallo> {
        if mascara == 0xff {
            return self.poner(bus, registro, valor);
        }
        let v = leer(bus, self.dir, registro)?;
        self.poner(bus, registro, (v & !mascara) | (valor & mascara))
    }

    /// Deja la orden en los primeros registros, la lanza y espera a que acabe.
    /// Contesta en el registro que sigue a la orden.
    fn orden(&self, bus: &mut dyn Bus, orden: &[u8]) -> Result<(), Fallo> {
        let mut b = [0u8; 31];
        let n = orden.len().min(30);
        b[1..1 + n].copy_from_slice(&orden[..n]);
        bus.enviar(self.dir, &b[..1 + n])?;
        self.poner(bus, 0x1f, 1)?;
        let mut ultimo = Ok(1);
        let bien = espera::hasta(2_000_000, || {
            ultimo = leer(bus, self.dir, 0x1f);
            !matches!(ultimo, Ok(v) if v != 0)
        });
        ultimo?;
        if bien { Ok(()) } else { Err(Fallo::plazo(&format!("la orden {:#04x} del demodulador", orden.first().copied().unwrap_or(0)))) }
    }

    /// Carga el firmware si hace falta y despierta.
    pub fn iniciar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        if self.cargado {
            if !self.despierto {
                for (r, m) in REPOSO {
                    self.cambiar(bus, r, 0, m)?;
                }
                self.orden(bus, &[ORDEN_DORMIR, 0, 0])?;
                self.despierto = true;
            }
            return Ok(());
        }
        let datos = firmware.leer(FIRMWARE)?;
        // El último byte no se carga.
        let Some(imagen) = datos.len().checked_sub(1).and_then(|n| datos.get(..n)).filter(|d| !d.is_empty()) else {
            return Err(Fallo::protocolo(format!("{FIRMWARE} está vacío")));
        };
        for (r, v, m) in FRIO {
            self.cambiar(bus, r, v, m)?;
        }
        for (r, v) in [(0xe0, 0x7f), (0xf7, 0x81), (0xf8, 0x00), (0xf9, 0x00)] {
            self.poner(bus, r, v)?;
        }
        let mut b = [0u8; TROZO + 1];
        for trozo in imagen.chunks(TROZO) {
            b[0] = 0xfa;
            b[1..1 + trozo.len()].copy_from_slice(trozo);
            bus.enviar(self.dir, &b[..1 + trozo.len()])?;
        }
        self.poner(bus, 0xf7, 0x0c)?;
        self.poner(bus, 0xe0, 0x00)?;
        espera::pausa_ms(250);
        let arranque = leer(bus, self.dir, 0x51)?;
        if arranque != 0 {
            return Err(Fallo::protocolo(format!("el firmware del TDA10071 no arrancó (estado {arranque:#04x})")));
        }
        self.orden(bus, &[ORDEN_VERSION])?;
        let mut v = [0u8; 4];
        bus.preguntar(self.dir, 1, &mut v)?;
        diario.anotar(format!("demodulador de satélite: {FIRMWARE}, versión {}.{}.{}.{}", v[0], v[1], v[2], v[3]));
        let mut pll = [0u8; 2];
        bus.preguntar(self.dir, 0x81, &mut pll)?;
        let [ra, rb] = RELOJ_KHZ.to_be_bytes();
        self.orden(bus, &[ORDEN_INICIAR, ra, rb, pll[0], pll[1], MULTIPLICADOR, 0, 0])?;
        self.orden(bus, &[ORDEN_SINTONIZADOR, 0, 0, 0, 0, SINTONIZADOR, 0, 3, 2, 2, 0, 0, 0, 0, 0])?;
        // Transporte en serie.
        self.orden(bus, &[ORDEN_TRANSPORTE, 0, 0, 0, 4, 0])?;
        self.cambiar(bus, 0xf0, 0x01, 0x01)?;
        self.orden(bus, &[ORDEN_LNB, 0, 150, 3, 22, 1, 1, 30, 30, 30, 30])?;
        self.orden(bus, &[ORDEN_MEDIDAS, 0, 14, 14])?;
        self.cargado = true;
        self.despierto = true;
        Ok(())
    }

    /// Hasta que la antena esté libre para otra orden.
    fn antena_libre(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let mut ultimo = Ok(0);
        let bien = espera::hasta(2_000_000, || {
            ultimo = leer(bus, self.dir, 0x47);
            !matches!(ultimo, Ok(v) if v & 1 == 0)
        });
        ultimo?;
        if bien { Ok(()) } else { Err(Fallo::plazo("el envío anterior a la antena")) }
    }

    fn tono(&self, bus: &mut dyn Bus, encendido: bool) -> Result<(), Fallo> {
        self.orden(bus, &[ORDEN_TONO, 0, 0, 0, u8::from(encendido)])
    }

    /// Tensión, órdenes y tono a la antena.
    fn antena(&mut self, bus: &mut dyn Bus, lnb: &Lnb) -> Result<(), Fallo> {
        self.tono(bus, false)?;
        tension_a8293(bus, &mut self.escalon, lnb.voltios)?;
        espera::pausa_ms(15);
        for mensaje in &lnb.diseqc {
            if !(3..=6).contains(&mensaje.len()) {
                return Err(argumento("una orden DiSEqC lleva de 3 a 6 bytes"));
            }
            self.antena_libre(bus)?;
            self.cambiar(bus, 0x47, 0x00, 0x01)?;
            let mut o = [ORDEN_DISEQC, 0, 0, 0, 2, 0, mensaje.len() as u8, 0, 0, 0, 0, 0, 0];
            o[7..7 + mensaje.len()].copy_from_slice(mensaje);
            self.orden(bus, &o[..7 + mensaje.len()])?;
            self.antena_libre(bus)?;
            espera::pausa_ms(15);
        }
        self.tono(bus, lnb.tono)
    }

    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros) -> Result<(), Fallo> {
        if !matches!(p.sistema, Sistema::DvbS | Sistema::DvbS2) {
            return Err(Fallo::no_soportado(&format!("{:?} en el demodulador de satélite", p.sistema)));
        }
        if !(1_000_000..=45_000_000).contains(&p.simbolos) {
            return Err(argumento("el satélite necesita los símbolos por segundo, de 1 a 45 millones"));
        }
        let khz = u32::try_from(p.frecuencia_hz / 1000).map_err(|_| argumento("frecuencia fuera de rango"))?;
        if !(950_000..=2_150_000).contains(&khz) {
            return Err(argumento("la frecuencia de satélite es la intermedia, de 950 a 2150 MHz"));
        }
        let modo = modo(p.sistema, p.modulacion, p.fec).ok_or_else(|| {
            argumento(String::from("con esa tasa de código hay que decir la modulación (QPSK u 8PSK), y que sea de ese sistema"))
        })?;
        self.sistema = None;
        if let Some(lnb) = &p.lnb {
            self.antena(bus, lnb).map_err(|e| e.en("mandar a la antena"))?;
        }
        let division = if p.simbolos <= 5_000_000 { 14 } else { 4 };
        self.poner(bus, 0x81, division)?;
        self.poner(bus, 0xe3, division)?;
        let [_, a, b, c] = khz.to_be_bytes();
        let [sa, sb] = u16::try_from(p.simbolos / 1000).unwrap_or(u16::MAX).to_be_bytes();
        // Margen de búsqueda de 5 MHz.
        let [ta, tb] = 5000u16.to_be_bytes();
        // En S2 el factor de caída se pide de 0,35 y los pilotos se detectan.
        let piloto = 2;
        // Inversión: sola, probando primero sin ella.
        self.orden(bus, &[ORDEN_CANAL, 0, modo, a, b, c, sa, sb, ta, tb, 0, 3, piloto, 0, 0])?;
        self.sistema = Some(p.sistema);
        Ok(())
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        if self.sistema.is_none() {
            return Ok(EstadoSenal::default());
        }
        let v = leer(bus, self.dir, 0x39)?;
        let mut e = EstadoSenal {
            senal: v & 0x02 != 0,
            portadora: v & 0x02 != 0,
            sincronia: v & 0x04 != 0,
            bloqueo: v & 0x08 != 0,
            ..Default::default()
        };
        if e.senal {
            self.orden(bus, &[ORDEN_AGC, 0])?;
            e.potencia_mdbm = Some((i32::from(leer(bus, self.dir, 0x50)?) - 256) * 1000);
        }
        if e.sincronia {
            let mut b = [0u8; 2];
            bus.preguntar(self.dir, 0x3a, &mut b)?;
            e.ruido_mdb = Some(i32::from(u16::from_be_bytes(b)) * 100);
        }
        Ok(e)
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.sistema = None;
        tension_a8293(bus, &mut self.escalon, 0)?;
        if !self.despierto {
            return Ok(());
        }
        self.despierto = false;
        self.orden(bus, &[ORDEN_DORMIR, 0, 1])?;
        for (r, m) in REPOSO {
            self.cambiar(bus, r, m, m)?;
        }
        Ok(())
    }

    /// Tras cortar la corriente no queda nada cargado.
    pub fn olvidar(&mut self) {
        self.cargado = false;
        self.despierto = false;
        self.sistema = None;
        self.escalon = 0;
    }
}
