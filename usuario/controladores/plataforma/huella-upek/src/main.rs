//! Lectores de huella de UPEK: el TouchStrip que compara en el chip
//! (`ts.rs`), el TouchChip de apoyar (`tc.rs`), el coprocesador que da la
//! imagen (`coproc.rs`) y el sensor de deslizar (`solo.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod coproc;
mod solo;
mod tablas;
mod tc;
mod ts;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use huella::Imagen;
use lector_huella::{EnEquipo, Enlace, Ficha, SensorImagen, iniciar as iniciar_lector};

const TOUCHSTRIP: u64 = 1;
const TOUCHCHIP: u64 = 2;
const TOUCHCHIP_3001: u64 = 3;
const DESLIZAR_O_COPROCESADOR: u64 = 4;
const COPROCESADOR: u64 = 5;
const DESLIZAR_1000: u64 = 6;
const DESLIZAR_1001: u64 = 7;

/// El 147e:2016 es dos aparatos: la versión dice cuál.
enum DosMil16 {
    Deslizar(solo::Solo),
    Coprocesador(coproc::Coproc),
}

impl SensorImagen for DosMil16 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        match self {
            DosMil16::Deslizar(s) => s.preparar(e).await,
            DosMil16::Coprocesador(s) => s.preparar(e).await,
        }
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        match self {
            DosMil16::Deslizar(s) => s.capturar(e).await,
            DosMil16::Coprocesador(s) => s.capturar(e).await,
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        match self {
            DosMil16::Deslizar(s) => s.reposar(e).await,
            DosMil16::Coprocesador(s) => s.reposar(e).await,
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    match contexto.dato {
        TOUCHSTRIP => iniciar_lector(contexto, |_, _| Ok(ts::TouchStrip::default())),
        TOUCHCHIP => iniciar_lector(contexto, |_, _| Ok(EnEquipo(tc::TouchChip::nuevo(&tc::DE_2015)))),
        TOUCHCHIP_3001 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(tc::TouchChip::nuevo(&tc::DE_3001)))),
        DESLIZAR_O_COPROCESADOR => iniciar_lector(contexto, |e, _| {
            Ok(EnEquipo(if e.version() == 2 {
                DosMil16::Coprocesador(coproc::Coproc::default())
            } else {
                DosMil16::Deslizar(solo::Solo::nuevo(&solo::DE_2016))
            }))
        }),
        COPROCESADOR => iniciar_lector(contexto, |_, _| Ok(EnEquipo(coproc::Coproc::default()))),
        DESLIZAR_1000 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(solo::Solo::nuevo(&solo::DE_1000)))),
        DESLIZAR_1001 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(solo::Solo::nuevo(&solo::DE_1001)))),
        d => Err(Fallo::protocolo(alloc::format!("lector UPEK desconocido (dato {})", d))),
    }
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-upek",
    familia: Plataforma,
    reglas: &[
        Regla::usb(0x0483, 0x2016).dato(TOUCHSTRIP),
        Regla::usb(0x0483, 0x2015).dato(TOUCHCHIP),
        Regla::usb(0x0483, 0x2017).dato(TOUCHCHIP),
        Regla::usb(0x147e, 0x3001).dato(TOUCHCHIP_3001),
        Regla::usb(0x147e, 0x2016).dato(DESLIZAR_O_COPROCESADOR),
        Regla::usb(0x147e, 0x2020).dato(COPROCESADOR),
        Regla::usb(0x147e, 0x1000).dato(DESLIZAR_1000),
        Regla::usb(0x147e, 0x1001).dato(DESLIZAR_1001),
    ],
    firmware: &[],
    iniciar: iniciar,
}
