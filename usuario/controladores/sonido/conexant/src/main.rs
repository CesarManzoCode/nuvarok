//! Los códecs Conexant y Synaptics (CX20xxx, CX11880, SN6140): el genérico con
//! el amplificador externo por EAPD, los arreglos del equipo y, en CX11880 y
//! SN6140, el reconocimiento de la diadema por sus verbos propios (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod modelos;

use alloc::boxed::Box;
use alloc::string::String;

use biblioteca as nv;
use nv::tiempo::Duracion;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::codec::Codec;
use codec_hda::verbos::{V_FIJAR_CONTROL_PIN, V_LEER_SENSOR_PIN};
use codec_hda::{Bus, Modelo, Perfil, Salidas, armar, eapd};

controlador::modulo! {
    nombre: "ctl-sonido-conexant",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x14f1)],
    firmware: &[],
    iniciar: iniciar,
}

/// El nodo de fabricante de CX11880 y SN6140, y su pin de micrófono de diadema.
const NODO_PROPIO: u16 = 0x1c;
const PIN_DIADEMA: u16 = 0x19;
const V_TIPO_LISTO: u32 = 0xca0;
const V_TIPO: u32 = 0xcb0;
/// Control del pin con y sin la tensión de polarización del micrófono.
const MICRO_CON_TENSION: u32 = 0x24;
const MICRO_SIN_TENSION: u32 = 0x20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Diadema {
    Nada,
    Ctia,
    Omtp,
    SoloAudifonos,
}

struct Conexant {
    /// Es un CX11880 o un SN6140, que reconocen la diadema ellos mismos.
    reconoce: bool,
    diadema: Diadema,
}

impl Conexant {
    fn enchufado(&self, bus: &Bus, codec: &Codec) -> Result<bool, Fallo> {
        if codec.widget(PIN_DIADEMA).is_none() {
            return Ok(false);
        }
        Ok(bus.v12(PIN_DIADEMA, V_LEER_SENSOR_PIN, 0)? & (1 << 31) != 0)
    }

    fn mirar_diadema(&mut self, bus: &Bus, codec: &Codec) -> Result<(), Fallo> {
        if !self.enchufado(bus, codec)? {
            self.diadema = Diadema::Nada;
            return bus.v12(PIN_DIADEMA, V_FIJAR_CONTROL_PIN, MICRO_SIN_TENSION).map(|_| ());
        }
        for _ in 0..3 {
            if bus.v12(NODO_PROPIO, V_TIPO_LISTO, 0)? & 0x080 != 0 {
                break;
            }
            nv::hilo::dormir(Duracion::desde_ms(20));
        }
        let tipo = bus.v12(NODO_PROPIO, V_TIPO, 0)?;
        self.diadema = if tipo & 0x800 != 0 {
            Diadema::Ctia
        } else if tipo & 0x400 != 0 {
            Diadema::Omtp
        } else {
            Diadema::SoloAudifonos
        };
        if self.diadema != Diadema::SoloAudifonos {
            bus.v12(PIN_DIADEMA, V_FIJAR_CONTROL_PIN, MICRO_CON_TENSION)?;
        }
        Ok(())
    }
}

impl Perfil for Conexant {
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        eapd(bus, codec, true)?;
        if self.reconoce {
            // Umbral del comparador de la polarización del micrófono al 55 % y
            // ajuste de su resistencia: sin esto hay diademas que no reconoce.
            bus.v12(NODO_PROPIO, 0x320, 0x10)?;
            bus.v12(NODO_PROPIO, 0x3be, 0x10)?;
        }
        Ok(())
    }

    fn apagar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        eapd(bus, codec, false)
    }

    fn conexion(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        if self.reconoce && codec.widget(PIN_DIADEMA).is_some() {
            self.mirar_diadema(bus, codec)?;
        }
        Ok(())
    }

    fn describir(&self) -> String {
        String::from(match self.diadema {
            Diadema::Nada => "",
            Diadema::Ctia => "diadema CTIA",
            Diadema::Omtp => "diadema OMTP",
            Diadema::SoloAudifonos => "audífonos sin micrófono",
        })
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let id = hda.identificador();
    let tabla: &'static [Modelo] = match id {
        0x14f1_5045 => modelos::CXT5045_FIXUPS,
        0x14f1_5047 => modelos::CXT5047_FIXUPS,
        0x14f1_5051 => modelos::CXT5051_FIXUPS,
        _ => modelos::CXT5066_FIXUPS,
    };
    let reconoce = matches!(id, 0x14f1_1f86 | 0x14f1_1f87);
    let codec = armar(hda, avisos, tabla, &[], move |_| Conexant { reconoce, diadema: Diadema::Nada })?;
    Ok(Componente::Codec(Box::new(codec)))
}
