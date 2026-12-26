//! Los códecs HD Audio de Creative: CA0110 (X-Fi) y CA0132 (Sound Core3D). El
//! CA0132 se usa sin su DSP, con el sonido directo a sus conversores (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod datos;

use alloc::boxed::Box;
use alloc::string::String;

use controlador::familias::sonido::{Componente, Presencia, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::codec::Codec;
use codec_hda::verbos::*;
use codec_hda::{Bus, CodecFabricante, Perfil, PerfilEapd, Salidas, armar};

controlador::modulo! {
    nombre: "ctl-sonido-creative",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x1102)],
    firmware: &[],
    iniciar: iniciar,
}

const NODO_CHIP: u16 = 0x15;
const PIN_ALTAVOZ: u16 = 0x0b;
const PIN_AUDIFONOS: u16 = 0x0f;
const V_EXTENSIONES: u32 = 0x70a;
const V_PARAMETRO_EXTENDIDO: u32 = 0x717;
const V_VALOR_EXTENDIDO: u32 = 0x718;
const V_SELECCION_EAPD: u32 = 0x78d;
/// Bits de salida y de audífonos del control de un pin.
const PIN_SALIDA_HP: u32 = 0xc0;

struct Ca0132 {
    /// Tarjeta de sobremesa: la salida no se conmuta desde el códec.
    sobremesa: bool,
}

impl Ca0132 {
    fn control_pin(bus: &Bus, nodo: u16, poner: u32, quitar: u32) -> Result<(), Fallo> {
        let antes = bus.v12(nodo, V_LEER_CONTROL_PIN, 0)?;
        bus.v12(nodo, V_FIJAR_CONTROL_PIN, (antes & !quitar) | poner).map(|_| ())
    }
}

impl Perfil for Ca0132 {
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        if codec.widget(NODO_CHIP).is_none() {
            return Ok(());
        }
        bus.v12(NODO_CHIP, V_EXTENSIONES, 1)?;
        for &(verbo, dato) in datos::ARRANQUE {
            bus.v12(NODO_CHIP, verbo, dato)?;
        }
        bus.v12(NODO_CHIP, V_PARAMETRO_EXTENDIDO, 0x0d)?;
        bus.v12(NODO_CHIP, V_VALOR_EXTENDIDO, 0x20)?;
        bus.v12(PIN_ALTAVOZ, V_SELECCION_EAPD, 0).map(|_| ())
    }

    fn apagar(&mut self, bus: &Bus, codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        if codec.widget(NODO_CHIP).is_some() {
            bus.v12(NODO_CHIP, V_EXTENSIONES, 0)?;
        }
        Ok(())
    }

    /// En los portátiles, altavoces o audífonos: cada salida tiene su
    /// selección de EAPD.
    fn conexion(&mut self, bus: &Bus, _codec: &Codec, puntos: &Salidas) -> Result<(), Fallo> {
        if self.sobremesa {
            return Ok(());
        }
        let hay = puntos.puntos.iter().any(|p| p.nodo == PIN_AUDIFONOS && p.presencia == Presencia::Conectado);
        if hay {
            bus.v12(PIN_ALTAVOZ, V_SELECCION_EAPD, 0)?;
            bus.v12(PIN_ALTAVOZ, V_FIJAR_EAPD, 0)?;
            bus.v12(PIN_AUDIFONOS, V_SELECCION_EAPD, 2)?;
            bus.v12(PIN_ALTAVOZ, V_FIJAR_EAPD, 2)?;
            Self::control_pin(bus, PIN_ALTAVOZ, 0, PIN_SALIDA_HP)?;
            Self::control_pin(bus, PIN_AUDIFONOS, PIN_SALIDA_HP, 0)
        } else {
            bus.v12(PIN_AUDIFONOS, V_SELECCION_EAPD, 2)?;
            bus.v12(PIN_ALTAVOZ, V_FIJAR_EAPD, 0)?;
            bus.v12(PIN_ALTAVOZ, V_SELECCION_EAPD, 0)?;
            bus.v12(PIN_ALTAVOZ, V_FIJAR_EAPD, 2)?;
            Self::control_pin(bus, PIN_AUDIFONOS, 0, PIN_SALIDA_HP)?;
            Self::control_pin(bus, PIN_ALTAVOZ, 0x40, 0)
        }
    }

    fn describir(&self) -> String {
        String::from(if self.sobremesa {
            "CA0132 sin DSP: en esta tarjeta el enrutado de salida no se maneja y puede no oírse"
        } else {
            "CA0132 sin DSP (sin efectos)"
        })
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    if hda.identificador() != 0x1102_0011 {
        let codec: CodecFabricante<PerfilEapd> = armar(hda, avisos, &[], &[], |_| PerfilEapd)?;
        return Ok(Componente::Codec(Box::new(codec)));
    }
    let (fabricante, equipo) = hda.subsistema_controlador();
    let pci = (u32::from(fabricante) << 16) | u32::from(equipo);
    let sobremesa = datos::DE_SOBREMESA.contains(&pci);
    let codec = armar(hda, avisos, datos::EQUIPOS, &[], move |_| Ca0132 { sobremesa })?;
    Ok(Componente::Codec(Box::new(codec)))
}
