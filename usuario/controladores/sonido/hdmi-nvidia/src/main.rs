//! Los códecs HDMI/DisplayPort de las gráficas de NVIDIA: el genérico (que ya
//! da el infoframe que esperan y sus monitores MST) con el pin encendido solo
//! mientras suena, y los de los chipsets MCP, que no dan ELD (I-110).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;

use controlador::familias::sonido::{Componente, Modo, Punto, Sentido, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::codec::Codec;
use codec_hda::verbos::V_FIJAR_CONTROL_PIN;
use codec_hda::{Bus, Perfil, Salidas, armar};

controlador::modulo! {
    nombre: "ctl-sonido-hdmi-nvidia",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x10de)],
    firmware: &[],
    iniciar: iniciar,
}

const V_PROTECCION_AUDIO: u32 = 0xf98;
const V_ASIGNACION_CANALES: u32 = 0xf79;
const V_SUMA_INFOFRAME: u32 = 0xf7a;
const PIN_MCP: u16 = 0x05;
const SALIDA_PIN: u32 = 0x40;
/// 32, 44,1 y 48 kHz en `FRECUENCIAS`.
const FRECUENCIAS_BASICAS: u32 = 1 << 4 | 1 << 5 | 1 << 6;
/// 16 bits en `PROFUNDIDADES`.
const DIECISEIS_BITS: u32 = 1 << 1;

struct Nvidia {
    /// Chipset MCP (nForce): sin ELD y con sus propios verbos.
    mcp: bool,
    /// Un MCP de ocho canales, que además pide asignación y suma a mano.
    mcp_ocho: bool,
}

impl Perfil for Nvidia {
    fn iniciar(&mut self, bus: &Bus, _codec: &Codec, _puntos: &Salidas) -> Result<(), Fallo> {
        if !self.mcp {
            return Ok(());
        }
        bus.v12(0x01, V_PROTECCION_AUDIO, 1)?;
        bus.v12(PIN_MCP, V_FIJAR_CONTROL_PIN, SALIDA_PIN | 0x05)?;
        if self.mcp_ocho {
            // Dos canales: asignación 0 y la suma que le corresponde.
            bus.v12(0x01, V_ASIGNACION_CANALES, 0)?;
            bus.v12(0x01, V_SUMA_INFOFRAME, 0x71 - 1)?;
        }
        Ok(())
    }

    fn flujo(&mut self, bus: &Bus, _codec: &Codec, punto: &Punto, activo: bool) -> Result<(), Fallo> {
        if self.mcp || punto.sentido != Sentido::Salida {
            return Ok(());
        }
        bus.v12(punto.nodo, V_FIJAR_CONTROL_PIN, if activo { SALIDA_PIN } else { 0 }).map(|_| ())
    }

    fn ajustar(&self, punto: &mut Punto) {
        // Sin ELD: se ofrece el audio básico de HDMI.
        if self.mcp && punto.sentido == Sentido::Salida && punto.modos.is_empty() {
            punto.modos = vec![Modo { canales: 2, frecuencias: FRECUENCIAS_BASICAS, profundidades: DIECISEIS_BITS }];
            punto.utilizable = true;
            punto.aviso = String::from("este chipset no dice qué acepta el monitor: PCM estéreo a 48 kHz o menos");
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let aparato_id = hda.identificador() & 0xffff;
    let mcp = matches!(aparato_id, 0x0001..=0x0007 | 0x0067 | 0x8001 | 0x8067);
    let mcp_ocho = matches!(aparato_id, 0x0002..=0x0007);
    Ok(Componente::Codec(Box::new(armar(hda, avisos, &[], &[], move |_| Nvidia { mcp, mcp_ocho })?)))
}
