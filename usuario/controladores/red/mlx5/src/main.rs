//! Módulo de NVIDIA Mellanox ConnectX-4 a ConnectX-8 y BlueField, funciones
//! físicas y virtuales: la familia `mlx5`, con su cola de órdenes al firmware.
//! El aparato lo maneja `chip.rs`; aquí está lo que lo une con la familia `red`.

#![no_std]
#![no_main]

extern crate alloc;

mod anillos;
mod arranque;
mod campos;
mod chip;
mod eq;
mod flujo;
mod fw;
mod objetos;
mod ordenes;
mod paginas;
mod puerto;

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

use chip::Mlx5;

controlador::modulo! {
    nombre: "ctl-red-mlx5",
    familia: Red,
    reglas: &[
        Regla::pci(0x15b3, 0x1013),
        Regla::pci(0x15b3, 0x1014),
        Regla::pci(0x15b3, 0x1015),
        Regla::pci(0x15b3, 0x1016),
        Regla::pci(0x15b3, 0x1017),
        Regla::pci(0x15b3, 0x1018),
        Regla::pci(0x15b3, 0x1019),
        Regla::pci(0x15b3, 0x101a),
        Regla::pci(0x15b3, 0x101b),
        Regla::pci(0x15b3, 0x101c),
        Regla::pci(0x15b3, 0x101d),
        Regla::pci(0x15b3, 0x101e),
        Regla::pci(0x15b3, 0x101f),
        Regla::pci(0x15b3, 0x1021),
        Regla::pci(0x15b3, 0x1023),
        Regla::pci(0x15b3, 0xa2d2),
        Regla::pci(0x15b3, 0xa2d3),
        Regla::pci(0x15b3, 0xa2d6),
        Regla::pci(0x15b3, 0xa2dc),
        Regla::pci(0x15b3, 0xa2df),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(Mlx5::iniciar(aparato.pci()?, avisos, diario)?))
}

impl Comun for Mlx5 {
    fn describir(&self) -> String {
        Mlx5::describir(self)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        Mlx5::suspender(self)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Mlx5::reanudar(self)
    }
}

impl ControladorRed for Mlx5 {
    fn mac(&self) -> [u8; 6] {
        Mlx5::mac(self)
    }

    fn chip(&self) -> String {
        Mlx5::chip(self)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.revisar()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        Mlx5::atender(self, numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        Mlx5::enviar(self, envio)
    }

    fn capacidades(&self) -> Capacidades {
        Mlx5::capacidades(self)
    }

    fn contadores(&self) -> Contadores {
        Mlx5::contadores(self)
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        Mlx5::fijar_mac(self, mac)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        Mlx5::fijar_mtu(self, mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        Mlx5::filtrar(self, filtro)
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        Mlx5::filtrar_vlan(self, vlan)
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        Mlx5::negociar(self, como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        Mlx5::despertar_con(self, que)
    }
}
