//! Módulo de Google gVNIC: el Ethernet de las máquinas de Google Cloud, con
//! colas GQI-QPL, GQI-RDA y DQO-RDA. El aparato lo maneja `chip.rs`; aquí está
//! lo que lo une con la familia `red`.

#![no_std]
#![no_main]

extern crate alloc;

mod admin;
mod chip;
mod dqo;
mod gqi;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Novedades, Reanudacion, Red,
};
use controlador::{Contexto, Fallo, Regla};

use chip::Gve;

controlador::modulo! {
    nombre: "ctl-red-gve",
    familia: Red,
    reglas: &[Regla::pci(0x1ae0, 0x0042)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(Gve::iniciar(aparato.pci()?, avisos, diario)?))
}

impl Comun for Gve {
    fn describir(&self) -> String {
        Gve::describir(self)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        Gve::suspender(self)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Gve::reanudar(self)
    }
}

impl ControladorRed for Gve {
    fn mac(&self) -> [u8; 6] {
        Gve::mac(self)
    }

    fn chip(&self) -> String {
        Gve::chip(self)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.revisar()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        Gve::atender(self, numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        Gve::enviar(self, envio)
    }

    fn capacidades(&self) -> Capacidades {
        Gve::capacidades(self)
    }

    fn contadores(&self) -> Contadores {
        Gve::contadores(self)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        Gve::fijar_mtu(self, mtu)
    }
}
