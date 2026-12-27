//! Analog Devices (Maxim) MAX98373: amplificador por I²C (registros de 16 bits)
//! o SoundWire.

use alloc::string::String;

use biblioteca as nv;
use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{Chip, DefPunto, Entorno, Escala, i2s};

const REINICIO: u32 = 0x2000;
const FORMATO: u32 = 0x2024;
const MODO_AUDIO: u32 = 0x2025;
const RELOJ: u32 = 0x2026;
const FRECUENCIA: u32 = 0x2027;
const FRECUENCIA_IV: u32 = 0x2028;
const HABILITAR_RX: u32 = 0x202b;
const VOLUMEN_DIGITAL: u32 = 0x203d;
const GLOBAL: u32 = 0x20ff;
const REVISION: u32 = 0x21ff;

/// Lo que se escribe tras el reinicio, en I²C y en SoundWire.
const COMUN: &[(u32, u32)] = &[
    (0x2020, 0xff), (0x2021, 0xff), // ranuras de vuelta en alta impedancia
    (0x2029, 0x80), (0x202a, 0x01), // mezcla de los dos canales al altavoz
    (0x203f, 0x03), // sin continua en la señal
    (0x2046, 0x07), (0x20fe, 0x0f), (0x2043, 0x01),
];
const SOUNDWIRE: &[(u32, u32)] =
    &[(MODO_AUDIO, 3), (0x2047, 3), (0x2036, 5), (FRECUENCIA_IV, 0x88), (0x20b5, 1), (0x20e2, 1)];

/// Atenuación de 0,5 dB por paso: 0 es 0 dB.
const VOLUMEN: Escala = Escala { cero: 0, minimo: 127, paso: -50 };
/// Pulsos del reloj de bit por trama, en el orden de sus códigos a partir de 2.
const POR_TRAMA: &[u32] = &[32, 48, 64, 96, 128, 192, 256, 384, 512, 320];

pub struct Max98373 {
    puntos: [DefPunto; 1],
}

impl Max98373 {
    pub fn nuevo() -> Max98373 {
        Max98373 { puntos: [DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1)] }
    }
}

impl Chip for Max98373 {
    fn nombre(&self) -> String {
        String::from("MAX98373")
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn arrancar(&mut self, a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
        a.escribir(REINICIO, 1).con("reiniciar el MAX98373")?;
        nv::hilo::dormir(Duracion::desde_ms(10));
        let revision = a.leer(REVISION).con("leer la revisión del MAX98373")?;
        if revision == 0 || revision == 0xff {
            return Err(Fallo::protocolo("el MAX98373 no contesta tras el reinicio"));
        }
        a.tanda(COMUN)?;
        if a.soundwire().is_some() {
            a.tanda(SOUNDWIRE)?;
        }
        Ok(())
    }

    fn configurar(&mut self, a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        let frecuencia = match enlace.formato.frecuencia {
            44_100 => 0x7,
            48_000 => 0x8,
            88_200 => 0x9,
            96_000 => 0xa,
            _ => return Err(Fallo::no_soportado("esa frecuencia en el MAX98373")),
        };
        a.cambiar(FRECUENCIA, 0x0f, frecuencia)?;
        a.cambiar(FRECUENCIA_IV, 0xff, frecuencia << 4 | frecuencia)?;
        if a.soundwire().is_some() {
            return Ok(());
        }
        let x = i2s(enlace)?;
        let formato = match x.formato {
            FormatoI2s::I2s => 0,
            FormatoI2s::JustificadoIzquierda => 1,
            FormatoI2s::DspB => 3,
            FormatoI2s::DspA => 4,
        };
        let ancho = match x.bits_ranura {
            16 => 1,
            24 => 2,
            32 => 3,
            _ => return Err(Fallo::no_soportado("ese ancho de ranura en el MAX98373")),
        };
        a.cambiar(FORMATO, 0xf8, ancho << 6 | formato << 3)?;
        let por_trama = u32::from(x.bits_ranura) * u32::from(x.ranuras);
        let Some(i) = POR_TRAMA.iter().position(|&v| v == por_trama) else {
            return Err(Fallo::no_soportado("esa trama en el MAX98373"));
        };
        a.cambiar(RELOJ, 0x0f, i as u32 + 2)
    }

    fn activar(&mut self, a: &Acceso, _punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        if si {
            a.cambiar(HABILITAR_RX, 1, 1)?;
        }
        a.cambiar(GLOBAL, 1, u32::from(si))?;
        nv::hilo::dormir(Duracion::desde_ms(30));
        if !si {
            a.cambiar(HABILITAR_RX, 1, 0)?;
        }
        Ok(())
    }

    fn volumen(&mut self, a: &Acceso, _punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let (crudo, decimas) = VOLUMEN.crudo(volumen);
        let crudo = if silencio || volumen == 0 { 0x7f } else { crudo };
        a.escribir(VOLUMEN_DIGITAL, crudo)?;
        Ok(Some(decimas))
    }

    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        &[("revisión", REVISION), ("global", GLOBAL), ("volumen", VOLUMEN_DIGITAL)]
    }
}
