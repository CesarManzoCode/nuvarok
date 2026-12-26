//! Los códecs Realtek (ALC2xx, 6xx, 8xx, 1xxx y los ALC7xx): el genérico con
//! sus secuencias y los arreglos del modelo de equipo (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod modelos;
mod perfil;
mod secuencias;

use alloc::boxed::Box;
use core::cell::Cell;

use codec_hda::modelos::{elegir, elegir_por_pines};
use codec_hda::{CodecFabricante, CodecGenerico, Modelo, Rasgos};
use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-realtek",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x10ec), Regla::hda(0x19e58326)],
    firmware: &[],
    iniciar: iniciar,
}

static SIN_RASGOS: Rasgos = Rasgos {
    led_mudo: codec_hda::Led::Ninguno,
    led_micro: codec_hda::Led::Ninguno,
    diadema: false,
    amplificador: "",
};

/// La tabla de modelos de cada parte de la familia.
fn tabla(codec: u32, revision: u32) -> &'static [Modelo] {
    match codec {
        0x10ec0880 => modelos::ALC880,
        0x10ec0260 => modelos::ALC260,
        0x10ec0262 => modelos::ALC262,
        0x10ec0267 | 0x10ec0268 => modelos::ALC268,
        0x10ec0861 => modelos::ALC861,
        0x10ec0660 | 0x10ec0862 => modelos::ALC861VD,
        0x10ec0662 if revision & 0xffff_ff == 0x10_0002 => modelos::ALC882,
        0x10ec0272 | 0x10ec0662 | 0x10ec0663 | 0x10ec0665 | 0x10ec0667 | 0x10ec0668 | 0x10ec0670 | 0x10ec0671 | 0x10ec0867
        | 0x10ec0892 | 0x10ec0897 => modelos::ALC662,
        0x10ec0882..=0x10ec0900 | 0x10ec0b00 | 0x10ec1168 | 0x10ec1220 => modelos::ALC882,
        _ => modelos::ALC269,
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let id = hda.identificador();
    let modelo = elegir(tabla(id, hda.revision()), &*hda);
    let rasgos: Cell<&'static Rasgos> = Cell::new(modelo.map_or(&SIN_RASGOS, |m| m.rasgos));
    let generico = CodecGenerico::eligiendo(hda, avisos, |hda, codec| {
        if let Some(m) = modelo {
            return m.arreglos;
        }
        // Sin modelo conocido, por fabricante del equipo y sus pines.
        match elegir_por_pines(modelos::PINES_ALC269, hda, codec) {
            Some(p) => {
                rasgos.set(p.rasgos);
                p.arreglos
            }
            None => &[],
        }
    })?;
    // El ALC887 sin arreglo (el de las placas de escritorio más comunes) no
    // pide nada más: va por el genérico tal cual.
    if id == 0x10ec0887 && modelo.is_none() {
        return Ok(Componente::Codec(Box::new(generico)));
    }
    let rasgos = rasgos.get();
    let perfil = perfil::Realtek::nuevo(id, rasgos);
    Ok(Componente::Codec(Box::new(CodecFabricante::nuevo(generico, perfil, rasgos))))
}
