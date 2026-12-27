//! Lo que un Realtek pide además del genérico: coeficientes al arrancar, apagar
//! sin chasquido, y averiguar qué se enchufó en el conector combinado.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use codec_hda::codec::Codec;
use codec_hda::perfil::{Perfil, Salidas};
use codec_hda::verbos::*;
use codec_hda::{Bus, Coeficiente, Rasgos};
use controlador::Fallo;
use controlador::familias::sonido::{Sentido, TipoPunto};
use nv::tiempo::Duracion;

use crate::secuencias::{self as sec, Grupo};

const COEF: u16 = 0x20;
/// Pines con amplificador externo que puede llevar EAPD.
const PINES_EAPD: [u16; 6] = [0x0f, 0x10, 0x14, 0x15, 0x17, 0x21];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enchufado {
    Nada,
    Audifonos,
    Ctia,
    Omtp,
}

pub struct Realtek {
    pub identificador: u32,
    pub grupo: Grupo,
    pub rasgos: &'static Rasgos,
    enchufado: Enchufado,
    /// El quitado de chasquido de los audífonos solo va al arrancar y al volver
    /// de dormir.
    ultimo: String,
}

fn dormir(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

fn leer(bus: &Bus, nodo: u16, indice: u16) -> Result<u16, Fallo> {
    bus.v4(nodo, V4_FIJAR_INDICE_COEFICIENTE, u32::from(indice))?;
    Ok(bus.v4(nodo, V4_LEER_COEFICIENTE, 0)? as u16)
}

fn poner(bus: &Bus, c: &Coeficiente) -> Result<(), Fallo> {
    let valor = if c.mascara == u16::MAX { c.valor } else { (leer(bus, c.nid, c.indice)? & !c.mascara) | (c.valor & c.mascara) };
    bus.v4(c.nid, V4_FIJAR_INDICE_COEFICIENTE, u32::from(c.indice))?;
    bus.v4(c.nid, V4_FIJAR_COEFICIENTE, u32::from(valor))?;
    Ok(())
}

fn secuencia(bus: &Bus, s: &[Coeficiente]) -> Result<(), Fallo> {
    s.iter().try_for_each(|c| poner(bus, c))
}

fn u(bus: &Bus, indice: u16, mascara: u16, valor: u16) -> Result<(), Fallo> {
    poner(bus, &codec_hda::co(COEF, indice, mascara, valor))
}

fn presente(bus: &Bus, pin: u16) -> bool {
    bus.v12(pin, V_LEER_SENSOR_PIN, 0).is_ok_and(|v| v & sensor_pin::PRESENCIA != 0)
}

/// Silencia o devuelve el sonido del pin de audífonos (nivel de su amplificador
/// de salida ya fijado por la ruta: solo el bit de silencio).
fn silenciar_pin(bus: &Bus, pin: u16, silencio: bool) -> Result<(), Fallo> {
    bus.v4(pin, V4_FIJAR_AMP, 0xb000 | u32::from(silencio) << 7).map(|_| ())
}

fn control(bus: &Bus, pin: u16, valor: u8) -> Result<(), Fallo> {
    bus.v12(pin, V_FIJAR_CONTROL_PIN, u32::from(valor)).map(|_| ())
}

fn eapd(bus: &Bus, codec: &Codec, encendido: bool) -> Result<(), Fallo> {
    for pin in PINES_EAPD {
        let lo_tiene = codec.widget(pin).and_then(|w| w.pin.as_ref()).is_some_and(|p| p.caps & caps_pin::EAPD != 0);
        if lo_tiene {
            bus.v12(pin, V_FIJAR_EAPD, if encendido { 2 } else { 0 })?;
        }
    }
    Ok(())
}

impl Realtek {
    pub fn nuevo(identificador: u32, rasgos: &'static Rasgos) -> Realtek {
        Realtek { identificador, grupo: sec::grupo(identificador), rasgos, enchufado: Enchufado::Nada, ultimo: String::new() }
    }

    fn pin_audifonos(&self, s: &Salidas) -> u16 {
        s.pin(Sentido::Salida, TipoPunto::Auriculares).unwrap_or(0x21)
    }

    /// Quita la carga de los condensadores del amplificador de audífonos.
    fn sin_chasquido_285(&self, bus: &Bus, hp: u16) -> Result<(), Fallo> {
        secuencia(bus, &[codec_hda::co(0x58, 0x00, u16::MAX, 0x1888)])?;
        u(bus, 0x4a, 1 << 15, 1 << 15)?;
        let c38 = leer(bus, COEF, 0x38)?;
        let c0d = leer(bus, COEF, 0x0d)?;
        let c36 = leer(bus, COEF, 0x36)?;
        u(bus, 0x38, 1 << 4, 0)?;
        u(bus, 0x0d, 0x110, 0)?;
        u(bus, 0x67, 0xf000, 0x3000)?;
        silenciar_pin(bus, hp, true)?;
        dormir(130);
        u(bus, 0x36, 1 << 14, 1 << 14)?;
        u(bus, 0x36, 1 << 13, 0)?;
        control(bus, hp, 0)?;
        dormir(10);
        secuencia(bus, &[
            codec_hda::co(COEF, 0x67, u16::MAX, 0),
            codec_hda::co(0x58, 0x00, u16::MAX, 0x7880),
            codec_hda::co(0x58, 0x0f, u16::MAX, 0xf049),
            codec_hda::co(0x58, 0x03, 0x00f0, 0x00c0),
            codec_hda::co(0x58, 0x00, u16::MAX, 0xf888),
        ])?;
        let mut v = leer(bus, 0x58, 0x00)?;
        for _ in 0..20 {
            if v & 0x8000 == 0 {
                break;
            }
            dormir(50);
            v = leer(bus, 0x58, 0x00)?;
        }
        poner(bus, &codec_hda::co(0x58, 0x00, u16::MAX, v))?;
        u(bus, 0x38, 1 << 4, c38)?;
        u(bus, 0x0d, 0x110, c0d)?;
        u(bus, 0x36, 3 << 13, c36)?;
        dormir(50);
        u(bus, 0x4a, 1 << 15, 0)
    }

    fn sin_chasquido_294(&self, bus: &Bus, hp: u16) -> Result<(), Fallo> {
        silenciar_pin(bus, hp, true)?;
        dormir(100);
        control(bus, hp, 0)?;
        u(bus, 0x6f, 0x000f, 0)?;
        poner(bus, &codec_hda::co(0x58, 0x00, 0x8000, 0x8000))?;
        for _ in 0..20 {
            if leer(bus, 0x58, 0x01)? & 0x0080 == 0 {
                break;
            }
            dormir(50);
        }
        u(bus, 0x6f, 0x000f, 0x000b)?;
        dormir(50);
        Ok(())
    }

    /// Enciende los audífonos sin golpe, si hay algo puesto.
    fn encender_audifonos(&self, bus: &Bus, hp: u16) -> Result<(), Fallo> {
        dormir(30);
        if !presente(bus, hp) {
            return Ok(());
        }
        dormir(2);
        control(bus, hp, control_pin::SALIDA | control_pin::AUDIFONOS)?;
        dormir(75);
        silenciar_pin(bus, hp, false)?;
        dormir(75);
        Ok(())
    }

    /// El ALC269 cambia según la letra de su silicio (coeficiente 0).
    fn arranque_269(&self, bus: &Bus) -> Result<(), Fallo> {
        let c0 = leer(bus, COEF, 0)?;
        match c0 & 0x00f0 {
            0x0010 => {}
            0x0020 | 0x0030 => return Ok(()),
            // Las demás, con el PLL que no hay que dejar encendido.
            _ => return u(bus, 0x04, 1 << 15, 0),
        }
        let rev = c0 & 0x00ff;
        if rev < 0x015 || rev == 0x016 {
            poner(bus, &codec_hda::co(COEF, 0x0f, u16::MAX, 0x960b))?;
            poner(bus, &codec_hda::co(COEF, 0x0e, u16::MAX, if rev == 0x016 { 0x8814 } else { 0x8817 }))?;
        }
        if rev == 0x017 {
            u(bus, 0x04, 1 << 11, 1 << 11)?;
        }
        if rev == 0x018 {
            let v = leer(bus, COEF, 0x0d)?;
            if (v & 0x0c00) >> 10 != 1 {
                poner(bus, &codec_hda::co(COEF, 0x0d, u16::MAX, v | 1 << 10))?;
            }
            let v = leer(bus, COEF, 0x17)?;
            if (v & 0x01c0) >> 6 != 4 {
                poner(bus, &codec_hda::co(COEF, 0x17, u16::MAX, v | 1 << 7))?;
            }
        }
        u(bus, 0x04, 1 << 11, 1 << 11)
    }

    /// Averigua el orden de los contactos de la diadema.
    fn es_ctia(&self, bus: &Bus) -> Result<bool, Fallo> {
        let c46 = |m: u16, v: u16| -> Result<bool, Fallo> { Ok(leer(bus, COEF, 0x46)? & m == v) };
        match self.grupo {
            Grupo::A255 | Grupo::A256 => {
                let b = self.grupo == Grupo::A256;
                if b {
                    secuencia(bus, &[
                        codec_hda::co(COEF, 0x1b, u16::MAX, 0x0e4b),
                        codec_hda::co(COEF, 0x06, u16::MAX, 0x6104),
                        codec_hda::co(0x57, 0x03, u16::MAX, 0x09a3),
                    ])?;
                }
                poner(bus, &codec_hda::co(COEF, 0x45, u16::MAX, 0xd089))?;
                poner(bus, &codec_hda::co(COEF, 0x49, u16::MAX, 0x0149))?;
                dormir(300);
                let mut es = c46(0x0070, 0x0070)?;
                if b {
                    if !es {
                        poner(bus, &codec_hda::co(COEF, 0x45, u16::MAX, 0xe089))?;
                        dormir(100);
                        es = !c46(0x0070, 0x0070)?;
                    }
                    poner(bus, &codec_hda::co(0x57, 0x03, u16::MAX, 0x0da3))?;
                    poner(bus, &codec_hda::co(0x57, 0x05, 1 << 14, 0))?;
                }
                Ok(es)
            }
            Grupo::A274 => {
                u(bus, 0x4a, 0x0010, 0)?;
                u(bus, 0x4a, 0x8000, 0)?;
                poner(bus, &codec_hda::co(COEF, 0x45, u16::MAX, 0xd289))?;
                u(bus, 0x49, 0x0300, 0x0300)?;
                dormir(850);
                c46(0x00f0, 0x00f0)
            }
            Grupo::A283 => {
                poner(bus, &codec_hda::co(COEF, 0x45, u16::MAX, 0xd029))?;
                dormir(300);
                c46(0x0070, 0x0070)
            }
            Grupo::A288 | Grupo::A298 => {
                u(bus, 0x4f, 0xfcc0, 0xd400)?;
                dormir(350);
                Ok(leer(bus, COEF, 0x50)? & 0x0070 == 0x0070)
            }
            Grupo::A292 => {
                poner(bus, &codec_hda::co(COEF, 0x6b, u16::MAX, 0xd429))?;
                dormir(300);
                Ok(leer(bus, COEF, 0x6c)? & 0x001c == 0x001c)
            }
            Grupo::A293 => {
                u(bus, 0x4a, 0x000f, 0x0008)?;
                poner(bus, &codec_hda::co(COEF, 0x45, u16::MAX, 0xd429))?;
                dormir(300);
                c46(0x0070, 0x0070)
            }
            Grupo::A668 => {
                secuencia(bus, &[
                    codec_hda::co(COEF, 0x11, u16::MAX, 0x0001),
                    codec_hda::co(COEF, 0xb7, u16::MAX, 0x802b),
                    codec_hda::co(COEF, 0x15, u16::MAX, 0x0d60),
                    codec_hda::co(COEF, 0xc3, u16::MAX, 0x0c00),
                ])?;
                dormir(300);
                Ok(leer(bus, COEF, 0xbe)? & 0x1c02 == 0x1c02)
            }
            Grupo::A225 => {
                secuencia(bus, sec::ANTES_DE_MODO_225)?;
                u(bus, 0x67, 0xf000, 0x1000)?;
                let paso = if leer(bus, COEF, 0x45)? & (1 << 9) != 0 { 2 << 8 } else { 1 << 8 };
                u(bus, 0x45, 0x3f << 10, 0x34 << 10)?;
                u(bus, 0x49, 3 << 8, paso)?;
                dormir(800);
                let mut es = c46(0x00f0, 0x00f0)?;
                if !es {
                    u(bus, 0x45, 0x3f << 10, 0x38 << 10)?;
                    u(bus, 0x49, 3 << 8, 1 << 8)?;
                    dormir(100);
                    es = !c46(0x00f0, 0x00f0)?;
                }
                u(bus, 0x4a, 7 << 6, 7 << 6)?;
                u(bus, 0x4a, 3 << 4, 3 << 4)?;
                u(bus, 0x67, 0xf000, 0x3000)?;
                Ok(es)
            }
            _ => Ok(true),
        }
    }

    fn atender_conector(&mut self, bus: &Bus, s: &Salidas) -> Result<(), Fallo> {
        let Some(hp) = s.pin(Sentido::Salida, TipoPunto::Auriculares) else { return Ok(()) };
        let puesto = presente(bus, hp);
        if !puesto {
            if self.enchufado != Enchufado::Nada {
                secuencia(bus, sec::desconectada(self.grupo))?;
                self.enchufado = Enchufado::Nada;
                self.ultimo = String::from("conector libre");
            }
            return Ok(());
        }
        if self.enchufado != Enchufado::Nada {
            return Ok(());
        }
        // Sin un pin de micrófono en el conector no hay diadema que armar.
        let hay_micro = s.puntos.iter().any(|p| p.sentido == Sentido::Entrada && p.tipo == TipoPunto::Microfono);
        if !hay_micro {
            secuencia(bus, sec::audifonos(self.grupo))?;
            self.enchufado = Enchufado::Audifonos;
        } else if self.es_ctia(bus)? {
            let bit9 = self.grupo == Grupo::A225 && leer(bus, COEF, 0x45)? & (1 << 9) != 0;
            secuencia(bus, sec::ctia(self.grupo, bit9))?;
            self.enchufado = Enchufado::Ctia;
        } else {
            secuencia(bus, sec::omtp(self.grupo))?;
            self.enchufado = Enchufado::Omtp;
        }
        control(bus, hp, control_pin::SALIDA | control_pin::AUDIFONOS)?;
        silenciar_pin(bus, hp, false)?;
        self.ultimo = format!("conector: {:?}", self.enchufado);
        Ok(())
    }
}

impl Perfil for Realtek {
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, s: &Salidas) -> Result<(), Fallo> {
        self.enchufado = Enchufado::Nada;
        let hp = self.pin_audifonos(s);
        match self.grupo {
            Grupo::A269 => self.arranque_269(bus)?,
            Grupo::A282 => secuencia(bus, sec::INICIO_282)?,
            Grupo::A283 => secuencia(bus, sec::INICIO_283)?,
            Grupo::A256 => {
                u(bus, 0x46, 3 << 12, 0)?;
                poner(bus, &codec_hda::co(0x53, 0x02, 0x8000, 0x8000))?;
                poner(bus, &codec_hda::co(0x53, 0x02, 0x8000, 0))?;
                // El 0x1a entrega el micrófono de la diadema y no el pitido.
                poner(bus, &codec_hda::co(COEF, 0x36, u16::MAX, 0x5757))?;
            }
            Grupo::A225 => {
                if !matches!(self.identificador, 0x10ec0287 | 0x10ec0245) {
                    self.sin_chasquido_285(bus, hp)?;
                }
                u(bus, 0x4a, 3 << 10, 0)?;
                poner(bus, &codec_hda::co(0x57, 0x04, 0x0007, 0x4))?;
            }
            Grupo::A274 => {
                u(bus, 0x6b, 0x0018, 1 << 4 | 1 << 3)?;
                self.sin_chasquido_294(bus, hp)?;
            }
            Grupo::A700 => {
                u(bus, 0x4a, 1 << 15, 0)?;
                self.sin_chasquido_294(bus, hp)?;
            }
            Grupo::A882 => u(bus, 0x07, 0x2030, 0x2030)?,
            Grupo::A888 => {
                if matches!(leer(bus, COEF, 0)? & 0x00f0, 0x00 | 0x10) {
                    u(bus, 0x07, 0x2030, 0x2030)?;
                }
            }
            _ => {}
        }
        eapd(bus, codec, true)?;
        self.encender_audifonos(bus, hp)
    }

    fn apagar(&mut self, bus: &Bus, codec: &Codec, s: &Salidas) -> Result<(), Fallo> {
        let hp = self.pin_audifonos(s);
        if self.grupo == Grupo::A256 {
            poner(bus, &codec_hda::co(0x57, 0x04, 0x0007, 0x1))?;
            // El ALC257 deja de detectar el micrófono si se quita.
            if self.identificador != 0x10ec0257 {
                u(bus, 0x46, 3 << 12, 3 << 12)?;
            }
        }
        if presente(bus, hp) {
            if self.grupo == Grupo::A283 {
                poner(bus, &codec_hda::co(COEF, 0x43, u16::MAX, 0x9004))?;
                poner(bus, &codec_hda::co(COEF, 0x06, u16::MAX, 0x2100))?;
            }
            silenciar_pin(bus, hp, true)?;
            dormir(75);
            control(bus, hp, 0)?;
            dormir(75);
        }
        eapd(bus, codec, false)
    }

    fn conexion(&mut self, bus: &Bus, _codec: &Codec, s: &Salidas) -> Result<(), Fallo> {
        if !self.rasgos.diadema {
            return Ok(());
        }
        self.atender_conector(bus, s)
    }

    fn describir(&self) -> String {
        format!("Realtek {:?}; {}", self.grupo, self.ultimo)
    }
}
