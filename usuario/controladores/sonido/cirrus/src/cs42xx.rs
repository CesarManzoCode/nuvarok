//! CS4206/7/8 y CS4210/3: coeficientes de arranque, y en los equipos con un
//! amplificador para los audífonos y otro para los altavoces en líneas GPIO
//! distintas, encender solo el que toca.

use alloc::boxed::Box;

use controlador::avisos::Avisos;
use controlador::buses::hda::CodecHda;
use controlador::familias::sonido::{Componente, Sentido, TipoPunto};
use controlador::Fallo;

use codec_hda::codec::Codec;
use codec_hda::verbos::*;
use codec_hda::{Arreglo, Bus, Gpio, Modelo, Perfil, Salidas, armar, eapd};

use crate::modelos;
use crate::{fijar_coeficiente, leer_coeficiente};

const V_FIJAR_PROCESO: u32 = 0x703;
/// El nodo de fabricante de cada uno.
const NODO_420X: u16 = 0x11;
const NODO_4208: u16 = 0x24;
const NODO_4210: u16 = 0x0b;
/// La línea GPIO 3 lleva el amplificador de los altavoces en los Mac.
const GPIO_ALTAVOZ: u8 = 0x08;
/// El equipo cuyo conector S/PDIF se detecta por la pata SENSE_B.
const EQUIPO_SENSE_B: u32 = 0x8086_5001;

/// Los Apple sin entrada propia en la tabla llevan el amplificador en GPIO 0.
const APPLE_4208: &[Arreglo] = &[Arreglo { gpio: Some(Gpio { mascara: 0x01, direccion: 0x01, dato: 0x01 }), ..Arreglo::NINGUNO }];

struct Cs42xx {
    chip: u16,
    /// (audífonos, altavoces) cuando van en líneas GPIO separadas.
    amplificadores: Option<(u8, u8)>,
    sense_b: bool,
}

fn activo(codec: &Codec, nodo: u16) -> bool {
    codec.widget(nodo).and_then(|w| w.pin.as_ref()).is_some_and(|p| !p.sin_conexion())
}

impl Cs42xx {
    fn gpio(&self, bus: &Bus, codec: &Codec, dato: u8) -> Result<(), Fallo> {
        let Some(grupo) = codec.grupo_audio else { return Ok(()) };
        bus.v12(grupo, V_FIJAR_GPIO_DATO, u32::from(dato)).map(|_| ())
    }

    fn arranque_420x(&self, bus: &Bus, codec: &Codec) -> Result<(), Fallo> {
        // Errata de los CS4207 de revisión C0 a C2: encender un momento los
        // bloques S/PDIF limpia sus memorias.
        bus.v12(NODO_420X, V_FIJAR_PROCESO, 1)?;
        fijar_coeficiente(bus, NODO_420X, 0x0008, 0x9999)?;
        fijar_coeficiente(bus, NODO_420X, 0x0017, 0xa412)?;
        fijar_coeficiente(bus, NODO_420X, 0x0001, 0x0009)?;
        bus.v12(0x07, V_FIJAR_POTENCIA, 0)?;
        bus.v12(0x08, V_FIJAR_POTENCIA, 0)?;
        fijar_coeficiente(bus, NODO_420X, 0x0017, 0x2412)?;
        fijar_coeficiente(bus, NODO_420X, 0x0008, 0x0000)?;
        fijar_coeficiente(bus, NODO_420X, 0x0001, 0x0008)?;
        bus.v12(NODO_420X, V_FIJAR_PROCESO, 0)?;

        bus.v12(NODO_420X, V_FIJAR_PROCESO, 1)?;
        // DAC: rampa suave, silencio si el FIFO falla, filtro paso alto, sin
        // avance automático del índice. ADC: rampa suave. Pitido por los DAC.
        fijar_coeficiente(bus, NODO_420X, 0x0003, 0x002a | 0x0040 | 0x1000 | 0x0400)?;
        fijar_coeficiente(bus, NODO_420X, 0x0002, 0x000a)?;
        fijar_coeficiente(bus, NODO_420X, 0x0004, 0x0007)?;

        // Los micrófonos digitales conectados, en estéreo.
        let mut pitido = leer_coeficiente(bus, NODO_420X, 0x0004)?;
        if activo(codec, 0x12) {
            pitido |= 1 << 4;
        }
        if activo(codec, 0x0e) {
            pitido |= 1 << 3;
        }
        fijar_coeficiente(bus, NODO_420X, 0x0004, pitido)?;
        // S/PDIF: silencio suave si no engancha.
        let mut spdif = 0x0002 | 0x0008;
        if activo(codec, 0x15) {
            spdif |= 0x4000;
        }
        fijar_coeficiente(bus, NODO_420X, 0x0001, spdif)
    }

    fn arranque_4208(&self, bus: &Bus, codec: &Codec) -> Result<(), Fallo> {
        if let Some(grupo) = codec.grupo_audio {
            bus.v12(grupo, V_FIJAR_POTENCIA, 0)?;
        }
        bus.v12(NODO_4208, V_FIJAR_PROCESO, 1)?;
        fijar_coeficiente(bus, NODO_4208, 0x0033, 0x0001)?;
        fijar_coeficiente(bus, NODO_4208, 0x0034, 0x1c01)
    }

    fn arranque_4210(&self, bus: &Bus) -> Result<(), Fallo> {
        bus.v12(NODO_4210, V_FIJAR_PROCESO, 1)?;
        fijar_coeficiente(bus, NODO_4210, 0x01, 0x0001)?;
        fijar_coeficiente(bus, NODO_4210, 0x02, 0x0002)?;
        fijar_coeficiente(bus, NODO_4210, 0x03, 0x0002 | 0x0004 | 0x0008)?;
        // Errata del silicio A1: ADC, silencio del altavoz y ruido al saturar.
        fijar_coeficiente(bus, NODO_4210, 0x06, 0x9999)?;
        fijar_coeficiente(bus, NODO_4210, 0x0a, 0x14cb)?;
        fijar_coeficiente(bus, NODO_4210, 0x11, 0xa2d0)?;
        fijar_coeficiente(bus, NODO_4210, 0x1a, 0x02a9)?;
        fijar_coeficiente(bus, NODO_4210, 0x1b, 0x1006)?;
        // GPIO, micrófono digital y SENSE_B comparten patas.
        let mut patas = leer_coeficiente(bus, NODO_4210, 0x01)? & !0x0018;
        if self.amplificadores.is_some() {
            patas |= 0x0008;
        }
        if self.sense_b {
            patas |= 0x0010;
        }
        fijar_coeficiente(bus, NODO_4210, 0x01, patas)
    }
}

impl Perfil for Cs42xx {
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        match self.chip {
            0x4206 | 0x4207 => self.arranque_420x(bus, codec)?,
            0x4208 => self.arranque_4208(bus, codec)?,
            0x4210 => self.arranque_4210(bus)?,
            _ => {}
        }
        eapd(bus, codec, true)
    }

    fn apagar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        eapd(bus, codec, false)?;
        if self.amplificadores.is_some() {
            self.gpio(bus, codec, 0)?;
        }
        if self.chip == 0x4210 {
            bus.v12(0x02, V_FIJAR_POTENCIA, D3)?;
            bus.v12(0x03, V_FIJAR_POTENCIA, D3)?;
            let estado = leer_coeficiente(bus, NODO_4210, 0x01)?;
            fijar_coeficiente(bus, NODO_4210, 0x01, estado | 0x0004)?;
        }
        Ok(())
    }

    fn conexion(&mut self, bus: &Bus, codec: &Codec, puntos: &Salidas) -> Result<(), Fallo> {
        let Some((audifonos, altavoces)) = self.amplificadores else { return Ok(()) };
        let hay = puntos.presente(Sentido::Salida, TipoPunto::Auriculares).is_some();
        self.gpio(bus, codec, if hay { audifonos } else { altavoces })
    }
}

pub fn iniciar(hda: Box<dyn CodecHda>, avisos: Avisos) -> Result<Componente, Fallo> {
    let chip = hda.identificador() as u16;
    let (tabla, base): (&'static [Modelo], &'static [Arreglo]) = match chip {
        0x4206 | 0x4207 => (modelos::CS420X_FIXUP_TBL, &[]),
        0x4208 if hda.subsistema() >> 16 == 0x106b => (modelos::CS4208_MAC_FIXUP_TBL, APPLE_4208),
        0x4208 => (modelos::CS4208_FIXUP_TBL, &[]),
        _ => (modelos::CS421X_FIXUP_TBL, &[]),
    };
    let modelo = codec_hda::modelos::elegir(tabla, &*hda);
    let gpio = modelo.map(|m| m.arreglos).unwrap_or(base).iter().find_map(|a| a.gpio);
    let amplificadores = gpio
        .filter(|g| g.mascara & GPIO_ALTAVOZ != 0 && g.mascara & !GPIO_ALTAVOZ != 0)
        .map(|g| (g.mascara & !GPIO_ALTAVOZ, GPIO_ALTAVOZ));
    let sense_b = modelo.is_some_and(|m| m.ssid == EQUIPO_SENSE_B);
    let codec = armar(hda, avisos, tabla, base, move |_| Cs42xx { chip, amplificadores, sense_b })?;
    Ok(Componente::Codec(Box::new(codec)))
}
