//! El audio de los procesadores de Intel que llevan DSP, de Bay Trail y
//! Broadwell a Panther Lake: el controlador HD Audio con su DSP y el firmware
//! SOF. Elige solo entre HD Audio simple y DSP, así que toma el aparato entero
//! y no compite con `ctl-sonido-hda`, que sirve a los demás controladores.

#![no_std]
#![no_main]

extern crate alloc;

mod arranque;
mod atom;
mod dai;
mod eleccion;
mod enlace_dma;
mod ipc;
mod maquinas;
mod nhlt;
mod plataforma;
mod puerta;
mod reloj;
mod sdw;
mod tarjeta_atom;
mod tarjeta_dsp;
mod topologias;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use codec_hda::verbos::{NODO_RAIZ, P_VENDEDOR};
use codecs_soc::maquina::{self, Maquina};
use controlador::familias::sonido::{Componente, Sonido};
use controlador::pci::Registros;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use hda_comun::{codecs, controlador_hda, enlace, flujo, memoria_dma, registros};

/// El BAR de los registros y la memoria del DSP.
const BAR_DSP: u32 = 4;
const BAR_DSP_MINIMO: usize = 0x9_0000;

const fn pci(aparato: u16) -> Regla {
    Regla::pci(0x8086, aparato)
}

controlador::modulo! {
    nombre: "ctl-sonido-intel-dsp",
    familia: Sonido,
    reglas: &[
        pci(0x5a98), pci(0x3198), pci(0x9dc8), pci(0xa348), pci(0x02c8), pci(0x06c8), pci(0xa3f0),
        pci(0x34c8), pci(0x3dc8), pci(0x38c8), pci(0x4dc8), pci(0xa0c8), pci(0x43c8), pci(0x4b55),
        pci(0x4b58), pci(0x7ad0), pci(0x7a50), pci(0x51c8), pci(0x51c9), pci(0x51cc), pci(0x51cd),
        pci(0x51ca), pci(0x51cb), pci(0x51ce), pci(0x51cf), pci(0x54c8), pci(0x7e28), pci(0x7728),
        pci(0x7f50), pci(0xa828), pci(0xe428), pci(0xe328), pci(0x4d28),
        Regla::acpi("80860F28"), Regla::acpi("808622A8"), Regla::acpi("INT3438"),
    ],
    firmware: plataforma::FIRMWARE,
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { nombre, aparato, identidad, avisos, firmware, datos, memorias, diario, .. } = contexto;
    if let Some(plat) = plataforma::Plataforma::de_acpi(&identidad.textos) {
        let AparatoModulo::Acpi(acpi) = aparato else {
            return Err(Fallo::protocolo("el DSP de Bay Trail, Cherry Trail y Broadwell llega como aparato ACPI"));
        };
        let reloj = memorias.into_iter().find(|(n, _)| n == "reloj").map(|(_, m)| m);
        let tarjeta = tarjeta_atom::TarjetaAtom::nueva(nombre, acpi, plat, firmware, reloj, diario)?;
        return Ok(Componente::Tarjeta(Box::new(tarjeta)));
    }
    let v = identidad.valores;
    let plat = plataforma::Plataforma::de_pci(v[1] as u16)
        .ok_or_else(|| Fallo::no_soportado(&format!("el controlador de audio 8086:{:04x}", v[1])))?;
    let mut ctl = controlador_hda::Controlador::abrir(aparato.pci()?, &nombre, (v[0] as u16, v[1] as u16), avisos)?;
    ctl.probar_comandos();

    let mut analogico = false;
    for d in 0..15u8 {
        if ctl.codecs & (1 << d) != 0 {
            let vendedor = ctl.parametro(d, NODO_RAIZ, P_VENDEDOR).unwrap_or(0) >> 16;
            analogico |= vendedor != 0 && vendedor != 0x8086;
        }
    }
    let del_equipo = maquina::del_equipo(&datos);
    let tabla = del_equipo.as_ref().and_then(|l| l.tabla(b"NHLT")).map(<[u8]>::to_vec);
    let eleccion = eleccion::decidir(v[4], tabla.as_deref().map(nhlt::Nhlt::leer).as_ref(), analogico);
    let mut motivo = eleccion.motivo;
    // El nombre del equipo, para saber de qué máquina es lo que se informa.
    if let Some(e) = del_equipo.as_ref().map(|l| &l.equipo).filter(|e| !e.fabricante.is_empty()) {
        motivo = format!("{motivo}. Equipo: {} {} (placa {} {})", e.fabricante, e.producto, e.placa_fabricante, e.placa);
    }

    let mut imagen = None;
    let mut ipc = 3;
    if eleccion.dsp {
        let mut faltan: Vec<String> = Vec::new();
        for (version, nombre) in plat.firmwares() {
            match firmware.leer(&nombre) {
                Ok(bytes) => {
                    imagen = Some(bytes);
                    ipc = version;
                    break;
                }
                Err(f) => faltan.push(format!("{nombre}: {f}")),
            }
        }
        if imagen.is_none() {
            motivo = format!(
                "{motivo}. Falta el firmware SOF de Intel (paquete sof-firmware): {}. Queda HD Audio simple, sin micrófonos digitales ni códecs I²S o SoundWire",
                faltan.join("; ")
            );
            controlador::modulo::Diario::nuevo(&nombre).avisar(motivo.clone());
        }
    }
    // Con el DSP apagado en los ajustes de la máquina no hay BAR del DSP.
    let ventana = match Registros::bar(&ctl.aparato, BAR_DSP, BAR_DSP_MINIMO) {
        Ok(r) => puerta::Ventana(Some(Arc::new(r))),
        Err(f) => {
            if imagen.take().is_some() {
                motivo = format!("{motivo}. Sin la memoria del DSP ({f}): queda HD Audio simple");
                controlador::modulo::Diario::nuevo(&nombre).avisar(motivo.clone());
            }
            puerta::Ventana(None)
        }
    };
    let piezas = tarjeta_dsp::Piezas {
        ctl,
        nombre,
        subsistema: (v[2] as u16, v[3] as u16),
        plat,
        ventana,
        ipc,
        firmware,
        imagen,
        nhlt: tabla,
        motivo,
        maquina: Maquina::de(&datos).con_sistema(v[2] as u16, v[3] as u16),
    };
    Ok(Componente::Tarjeta(Box::new(tarjeta_dsp::TarjetaDsp::nueva(piezas)?)))
}
