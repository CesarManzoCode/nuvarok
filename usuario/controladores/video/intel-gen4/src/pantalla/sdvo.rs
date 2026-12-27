//! Los codificadores SDVO: un chip aparte en la placa que recibe la señal de la
//! tubería y la saca como DVI, VGA o LVDS. Se le manda por I²C: los argumentos,
//! la orden y después se lee el resultado.
//!
//! El DDC del monitor cuelga del codificador: antes de cada lectura se le pide
//! que conecte el bus.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::tipos::Modo;
use controlador::{Causa, Fallo, espera};
use intel_pantalla::gmbus::Gmbus;
use pantalla::ddc::{self, Ddc, Tramo};

const ARGUMENTO_0: u8 = 0x07;
const ORDEN: u8 = 0x08;
const ESTADO: u8 = 0x09;
const RESPUESTA_0: u8 = 0x0a;

const BIEN: u8 = 1;
const PENDIENTE: u8 = 4;
const SIN_DESTINO: u8 = 5;

const CAPACIDADES: u8 = 0x02;
const SALIDAS_ACTIVAS: u8 = 0x05;
const MAPA_ENTRADAS: u8 = 0x07;
const CONECTADAS: u8 = 0x0b;
const ENTRADA_DESTINO: u8 = 0x10;
const SALIDA_DESTINO: u8 = 0x11;
const TIEMPOS_ENTRADA_1: u8 = 0x14;
const TIEMPOS_ENTRADA_2: u8 = 0x15;
const TIEMPOS_SALIDA_1: u8 = 0x16;
const TIEMPOS_SALIDA_2: u8 = 0x17;
const MULTIPLICADOR: u8 = 0x21;
const ESTADO_CODIFICADOR: u8 = 0x2c;
const CONMUTADOR_DE_BUS: u8 = 0x7a;
const BUS_DDC1: u8 = 1 << 1;
const CODIFICADOR_ENCENDIDO: u8 = 1 << 0;

/// Las salidas que se saben manejar, de la preferida a la última: DVI, VGA y LVDS.
pub const TMDS: u16 = 1 << 0 | 1 << 8;
pub const RGB: u16 = 1 << 1 | 1 << 9;
pub const LVDS: u16 = 1 << 6 | 1 << 14;
const PREFERENCIA: [u16; 6] = [1 << 0, 1 << 8, 1 << 1, 1 << 9, 1 << 6, 1 << 14];

/// La salida que se maneja de entre `salidas`.
pub fn elegir(salidas: u16) -> Option<u16> {
    PREFERENCIA.iter().copied().find(|s| salidas & s != 0)
}

/// Cuántas veces se repite cada píxel por el cable: el enlace va de 100 a 200 MHz.
pub fn multiplicador(khz: u32) -> u32 {
    if khz >= 100_000 {
        1
    } else if khz >= 50_000 {
        2
    } else {
        4
    }
}

/// Los tiempos en el formato de 16 bytes que pide el codificador (como el del EDID).
fn tiempos(m: &Modo) -> ([u8; 8], [u8; 8]) {
    let (ha, hb) = (m.ancho, m.h_total.saturating_sub(m.ancho));
    let (va, vb) = (m.alto, m.v_total.saturating_sub(m.alto));
    let ho = m.h_sinc_inicio.saturating_sub(m.ancho);
    let hw = m.h_sinc_fin.saturating_sub(m.h_sinc_inicio);
    let vo = m.v_sinc_inicio.saturating_sub(m.alto);
    let vw = m.v_sinc_fin.saturating_sub(m.v_sinc_inicio);
    let reloj = (m.reloj_khz / 10).min(0xffff) as u16;
    let r = reloj.to_le_bytes();
    let uno = [
        r[0],
        r[1],
        ha as u8,
        hb as u8,
        ((ha >> 8 & 0xf) << 4 | hb >> 8 & 0xf) as u8,
        va as u8,
        vb as u8,
        ((va >> 8 & 0xf) << 4 | vb >> 8 & 0xf) as u8,
    ];
    let mut banderas = 0x18u8;
    banderas |= if m.h_positivo { 1 << 1 } else { 0 };
    banderas |= if m.v_positivo { 1 << 2 } else { 0 };
    let dos = [
        ho as u8,
        hw as u8,
        ((vo & 0xf) << 4 | vw & 0xf) as u8,
        ((ho & 0x300) >> 2 | (hw & 0x300) >> 4 | (vo & 0x30) >> 2 | (vw & 0x30) >> 4) as u8,
        banderas,
        0,
        (vo & 0xc0) as u8,
        0,
    ];
    (uno, dos)
}

pub struct Sdvo<'a> {
    pub bus: Gmbus<'a>,
    /// Dirección I²C del codificador, de 7 bits.
    pub direccion: u8,
}

impl Sdvo<'_> {
    fn poner(&mut self, registro: u8, valor: u8) -> Result<(), Fallo> {
        ddc::hablar(&mut self.bus, self.direccion, &[registro, valor], &mut [])
    }

    fn leer(&mut self, registro: u8) -> Result<u8, Fallo> {
        let mut v = [0u8; 1];
        ddc::hablar(&mut self.bus, self.direccion, &[registro], &mut v)?;
        Ok(v[0])
    }

    fn pedir(&mut self, orden: u8, argumentos: &[u8]) -> Result<(), Fallo> {
        for (i, &a) in argumentos.iter().take(8).enumerate() {
            self.poner(ARGUMENTO_0 - i as u8, a)?;
        }
        self.poner(ORDEN, orden)
    }

    /// Manda una orden y deja la respuesta en `respuesta` (8 bytes como mucho).
    pub fn mandar(&mut self, orden: u8, argumentos: &[u8], respuesta: &mut [u8]) -> Result<(), Fallo> {
        self.pedir(orden, argumentos)?;
        let mut estado = self.leer(ESTADO)?;
        for intento in 0..15 {
            if estado != PENDIENTE && estado != SIN_DESTINO {
                break;
            }
            if intento < 5 {
                espera::pausa_us(15);
            } else {
                espera::pausa_ms(15);
            }
            estado = self.leer(ESTADO)?;
        }
        if estado != BIEN {
            let que = match estado {
                0 => "sigue encendiendo",
                2 => "no la soporta",
                3 => "no acepta los argumentos",
                PENDIENTE => "no terminó",
                SIN_DESTINO => "falta decir el destino",
                6 => "no puede escalar",
                _ => "estado desconocido",
            };
            return Err(Fallo::protocolo(format!("SDVO, orden {:#04x}: {} ({})", orden, que, estado)));
        }
        for (i, r) in respuesta.iter_mut().take(8).enumerate() {
            *r = self.leer(RESPUESTA_0 + i as u8)?;
        }
        Ok(())
    }

    /// Las salidas que tiene el codificador.
    pub fn salidas(&mut self) -> Result<u16, Fallo> {
        let mut r = [0u8; 8];
        self.mandar(CAPACIDADES, &[], &mut r)?;
        Ok(u16::from_le_bytes([r[6], r[7]]))
    }

    /// Las que tienen algo enchufado.
    pub fn conectadas(&mut self) -> Result<u16, Fallo> {
        let mut r = [0u8; 2];
        self.mandar(CONECTADAS, &[], &mut r)?;
        Ok(u16::from_le_bytes(r))
    }

    /// El EDID del monitor, a través del codificador.
    pub fn edid(&mut self) -> Result<Vec<u8>, Fallo> {
        ddc::leer_edid(&mut Puente(self))
    }

    /// Una transacción I²C con el monitor.
    pub fn hablar(&mut self, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        ddc::hablar(&mut Puente(self), direccion, escribir, leer)
    }

    /// Todo antes de encender el puerto: qué salida y con qué tiempos.
    pub fn preparar(&mut self, salida: u16, m: &Modo) -> Result<(), Fallo> {
        let s = salida.to_le_bytes();
        self.mandar(MAPA_ENTRADAS, &[s[0], s[1], 0, 0], &mut [])?;
        self.mandar(SALIDA_DESTINO, &s, &mut [])?;
        let (uno, dos) = tiempos(m);
        self.mandar(TIEMPOS_SALIDA_1, &uno, &mut [])?;
        self.mandar(TIEMPOS_SALIDA_2, &dos, &mut [])?;
        self.mandar(ENTRADA_DESTINO, &[0], &mut [])?;
        self.mandar(TIEMPOS_ENTRADA_1, &uno, &mut [])?;
        self.mandar(TIEMPOS_ENTRADA_2, &dos, &mut [])?;
        let tasa = match multiplicador(m.reloj_khz) {
            1 => 1 << 0,
            2 => 1 << 1,
            _ => 1 << 3,
        };
        self.mandar(MULTIPLICADOR, &[tasa], &mut [])
    }

    pub fn activar(&mut self, salida: u16) -> Result<(), Fallo> {
        // No todos tienen estados de energía.
        let _ = self.mandar(ESTADO_CODIFICADOR, &[CODIFICADOR_ENCENDIDO], &mut []);
        self.mandar(SALIDAS_ACTIVAS, &salida.to_le_bytes(), &mut [])
    }

    pub fn desactivar(&mut self) -> Result<(), Fallo> {
        self.mandar(SALIDAS_ACTIVAS, &[0, 0], &mut [])
    }
}

/// El bus del monitor a través del codificador.
struct Puente<'s, 'a>(&'s mut Sdvo<'a>);

impl Ddc for Puente<'_, '_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        // Tiene que ser lo último que se le escriba antes de la transacción.
        self.0.pedir(CONMUTADOR_DE_BUS, &[BUS_DDC1])?;
        let estado = self.0.leer(ESTADO)?;
        if estado != BIEN && estado != PENDIENTE {
            return Err(Fallo::nuevo(Causa::Ausente, format!("SDVO: no conecta el bus del monitor ({})", estado)));
        }
        self.0.bus.transferir(tramos)
    }
}
