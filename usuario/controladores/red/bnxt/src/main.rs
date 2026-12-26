//! Módulo del Ethernet Broadcom NetXtreme-C/E (BCM573xx, 574xx, 575xx, 576xx y
//! 588xx), funciones físicas y virtuales, por la interfaz HWRM del firmware.

#![no_std]
#![no_main]

extern crate alloc;

mod anillos;
mod bnxt;
mod camino;
mod colas;
mod control;
mod fisico;
mod hwrm;
mod regs;
mod respaldo;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red,
};
use controlador::pci::{Capacidades as Pci, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};

use crate::bnxt::{Bnxt, MTU_GRANDE};

/// Las funciones virtuales, que se reconocen por su identificador.
const VIRTUALES: [u16; 23] = [
    0x1606, 0x1607, 0x1608, 0x1609, 0x16bd, 0x16c1, 0x16c2, 0x16c3, 0x16c4, 0x16c5, 0x16cb, 0x16d3, 0x16dc, 0x16e1,
    0x16e5, 0x16e6, 0x1806, 0x1807, 0x1808, 0x1809, 0x1819, 0x181b, 0xd800,
];

const fn r(d: u16) -> Regla {
    Regla::pci(0x14e4, d)
}

controlador::modulo! {
    nombre: "ctl-red-bnxt",
    familia: Red,
    reglas: &[
        r(0x1604), r(0x1605), r(0x1614), r(0x16c0), r(0x16c8), r(0x16c9), r(0x16ca), r(0x16cc), r(0x16cd), r(0x16ce),
        r(0x16cf), r(0x16d0), r(0x16d1), r(0x16d2), r(0x16d4), r(0x16d5), r(0x16d6), r(0x16d7), r(0x16d8), r(0x16d9), r(0x16de),
        r(0x16df), r(0x16e2), r(0x16e3), r(0x16e7), r(0x16e8), r(0x16e9), r(0x16ea), r(0x16eb), r(0x16ec), r(0x16ed),
        r(0x16ee), r(0x16ef), r(0x16f0), r(0x16f1), r(0x1750), r(0x1751), r(0x1752), r(0x1800), r(0x1801), r(0x1802),
        r(0x1803), r(0x1804), r(0x1805), r(0x1760), r(0x1761), r(0x1762), r(0x1763), r(0xd802), r(0xd804),
        // Funciones virtuales.
        r(0x1606), r(0x1607), r(0x1608), r(0x1609), r(0x16bd), r(0x16c1), r(0x16c2), r(0x16c3), r(0x16c4), r(0x16c5),
        r(0x16cb), r(0x16d3), r(0x16dc), r(0x16e1), r(0x16e5), r(0x16e6), r(0x1806), r(0x1807), r(0x1808), r(0x1809),
        r(0x1819), r(0x181b), r(0xd800),
    ],
    firmware: &[],
    iniciar: iniciar,
}

struct Modulo(Bnxt);

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let id = aparato.config_leer(2, 2).map_err(|e| Fallo::sistema("leer el identificador", e))? as u16;
    let caps = Pci::de(&aparato);
    caps.despertar()?;
    let orden = caps.leer16(0x04)?;
    // Memoria encendida.
    caps.escribir16(0x04, orden | 2)?;
    let regs = Registros::bar(&aparato, 0, 0x1000).con("la ventana de órdenes")?;
    let timbres = Registros::bar(&aparato, 2, 0x1000).con("la ventana de timbres")?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
    let dma = Dma::nuevo(&aparato, 64).con("el dominio DMA")?;
    let mut chip = Bnxt::nuevo(aparato, dma, avisos, diario, regs, timbres, VIRTUALES.contains(&id))?;
    chip.identificar()?;
    if let Err(f) = chip.levantar() {
        chip.apagar();
        return Err(f);
    }
    Ok(Box::new(Modulo(chip)))
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.0.apagar();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.0.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.0.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.0.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.0.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.0.colas.iter().map(|c| c.envios.en_uso() as usize).sum();
        self.0.reanudar()?;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("función vuelta a tomar")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }

    fn chip(&self) -> String {
        format!("Broadcom BCM de chip {:#06x} rev {}", self.0.chip_num, self.0.chip_rev)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.0.puerto.estado
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        self.0.revisar_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        self.0.atender(numero)
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        self.0.enviar(envio)
    }

    fn capacidades(&self) -> Capacidades {
        let colas = self.0.colas.len().max(1) as u16;
        Capacidades {
            mtu_maximo: MTU_GRANDE,
            colas_envio: colas,
            colas_recepcion: colas,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: camino::MAX_SEGMENTAR,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.0.puerto.velocidades,
            despierta_magico: self.0.puede_despertar(),
            despierta_enlace: false,
        }
    }

    fn contadores(&self) -> Contadores {
        self.0.contadores()
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        self.0.fijar_mac(mac)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        self.0.fijar_mtu(mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.0.filtrar(filtro)
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.0.filtrar_vlan(vlan)
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        self.0.negociar(como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.0.despertar_con(que)
    }
}
