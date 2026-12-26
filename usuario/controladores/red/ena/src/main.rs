//! Módulo de Amazon ENA: el Ethernet de las máquinas de AWS, función física y
//! virtual, con colas de baja latencia (LLQ), sucesos (AENQ) y reinicio. El
//! aparato lo maneja `chip.rs`; aquí está lo que lo une con la familia `red`.

#![no_std]
#![no_main]

extern crate alloc;

mod admin;
mod chip;
mod cola;
mod regs;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Novedades, Reanudacion, Red,
};
use controlador::{Contexto, Fallo, Regla};

use chip::Ena;

controlador::modulo! {
    nombre: "ctl-red-ena",
    familia: Red,
    reglas: &[
        Regla::pci(0x1d0f, 0x0051),
        Regla::pci(0x1d0f, 0x0ec2),
        Regla::pci(0x1d0f, 0x1ec2),
        Regla::pci(0x1d0f, 0xec20),
        Regla::pci(0x1d0f, 0xec21),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(Ena::iniciar(aparato.pci()?, avisos, diario)?))
}

impl Comun for Ena {
    fn describir(&self) -> String {
        Ena::describir(self)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        Ena::suspender(self)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ena::reanudar(self)
    }
}

impl ControladorRed for Ena {
    fn mac(&self) -> [u8; 6] {
        Ena::mac(self)
    }

    fn chip(&self) -> String {
        Ena::chip(self)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.revisar()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        Ena::atender(self, numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        Ena::enviar(self, envio)
    }

    fn capacidades(&self) -> Capacidades {
        Ena::capacidades(self)
    }

    fn contadores(&self) -> Contadores {
        Ena::contadores(self)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        Ena::fijar_mtu(self, mtu)
    }
}
