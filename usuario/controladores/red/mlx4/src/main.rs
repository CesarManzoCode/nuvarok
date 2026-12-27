//! Módulo de NVIDIA Mellanox ConnectX y ConnectX-2 y 3, funciones físicas y
//! virtuales: la familia `mlx4`, con su cola de órdenes (o el canal hacia la
//! función física). El aparato lo maneja `chip.rs`; aquí está lo que lo une
//! con la familia `red`.

#![no_std]
#![no_main]

extern crate alloc;

mod arranque;
mod chip;
mod colas;
mod direccion;
mod hcr;
mod puerto;
mod recursos;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red,
};
use controlador::{Contexto, Fallo, Regla};

use chip::Mlx4;

controlador::modulo! {
    nombre: "ctl-red-mlx4",
    familia: Red,
    reglas: &[
        Regla::pci(0x15b3, 0x1002),
        Regla::pci(0x15b3, 0x1003),
        Regla::pci(0x15b3, 0x1004),
        Regla::pci(0x15b3, 0x1005),
        Regla::pci(0x15b3, 0x1006),
        Regla::pci(0x15b3, 0x1007),
        Regla::pci(0x15b3, 0x1008),
        Regla::pci(0x15b3, 0x1009),
        Regla::pci(0x15b3, 0x100a),
        Regla::pci(0x15b3, 0x100b),
        Regla::pci(0x15b3, 0x100c),
        Regla::pci(0x15b3, 0x100d),
        Regla::pci(0x15b3, 0x100e),
        Regla::pci(0x15b3, 0x100f),
        Regla::pci(0x15b3, 0x1010),
        Regla::pci(0x15b3, 0x6340),
        Regla::pci(0x15b3, 0x634a),
        Regla::pci(0x15b3, 0x6354),
        Regla::pci(0x15b3, 0x6368),
        Regla::pci(0x15b3, 0x6372),
        Regla::pci(0x15b3, 0x6732),
        Regla::pci(0x15b3, 0x673c),
        Regla::pci(0x15b3, 0x6746),
        Regla::pci(0x15b3, 0x6750),
        Regla::pci(0x15b3, 0x675a),
        Regla::pci(0x15b3, 0x6764),
        Regla::pci(0x15b3, 0x676e),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(Mlx4::iniciar(aparato.pci()?, avisos, diario)?))
}

impl Comun for Mlx4 {
    fn describir(&self) -> String {
        Mlx4::describir(self)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        Mlx4::suspender(self)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Mlx4::reanudar(self)
    }
}

impl ControladorRed for Mlx4 {
    fn mac(&self) -> [u8; 6] {
        Mlx4::mac(self)
    }

    fn chip(&self) -> String {
        Mlx4::chip(self)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.revisar()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        Mlx4::atender(self, numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        Mlx4::enviar(self, envio)
    }

    fn capacidades(&self) -> Capacidades {
        Mlx4::capacidades(self)
    }

    fn contadores(&self) -> Contadores {
        Mlx4::contadores(self)
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        Mlx4::fijar_mac(self, mac)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        Mlx4::fijar_mtu(self, mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        Mlx4::filtrar(self, filtro)
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        Mlx4::filtrar_vlan(self, vlan)
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        Mlx4::negociar(self, como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        Mlx4::despertar_con(self, que)
    }
}
