//! Broadcom NetXtreme II de 10 y 20 Gbit (BCM57710 a 57840), con el microcódigo
//! 7.13.21.0: funciones físicas con el puerto sin partir.

#![no_std]
#![no_main]

extern crate alloc;

mod ahorro;
mod atenciones;
mod carga;
mod chip;
mod cobre;
mod cola;
mod contadores;
mod enlace;
mod estado;
mod filtros;
mod hsi;
mod inicio;
mod lenta;
mod macs;
mod microcodigo;
mod modulos;
mod opticos;
mod patillas;
mod phy;
mod recuperar;
mod regs;
mod tarjeta;
mod warpcore;
mod xgxs;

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

use crate::chip::{Chip, Generacion};
use crate::microcodigo::Microcodigo;
use crate::tarjeta::Tarjeta;

/// Las funciones virtuales, que solo hablan por medio de una física.
const VIRTUALES: [u16; 4] = [0x166f, 0x16a9, 0x16ad, 0x16af];

const fn r(d: u16) -> Regla {
    Regla::pci(0x14e4, d)
}

controlador::modulo! {
    nombre: "ctl-red-bnx2x",
    familia: Red,
    reglas: &[
        r(0x164e), r(0x164f), r(0x1650), r(0x1662), r(0x1663), r(0x166f), r(0x168a), r(0x168d), r(0x168e), r(0x16a1),
        r(0x16a2), r(0x16a4), r(0x16a5), r(0x16a9), r(0x16ad), r(0x16ae), r(0x16af),
    ],
    firmware: &["bnx2x/bnx2x-e1-7.13.21.0.fw", "bnx2x/bnx2x-e1h-7.13.21.0.fw", "bnx2x/bnx2x-e2-7.13.21.0.fw"],
    iniciar: iniciar,
}

struct Modulo(Tarjeta);

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let id = aparato.config_leer(2, 2).map_err(|e| Fallo::sistema("leer el identificador", e))? as u16;
    if VIRTUALES.contains(&id) {
        return Err(Fallo::no_soportado(&format!("la función virtual Broadcom {:#06x}", id)));
    }
    {
        let caps = Pci::de(&aparato);
        caps.despertar()?;
        let orden = caps.leer16(0x04)?;
        // Memoria encendida.
        caps.escribir16(0x04, orden | 2)?;
    }
    let registros = Registros::bar(&aparato, 0, 0x45_0004).con("la ventana de registros")?;
    let timbres = Registros::bar(&aparato, 2, 0x1000).con("la ventana de timbres")?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
    let dma = Dma::nuevo(&aparato, 64).con("el dominio DMA")?;
    let chip = Chip::identificar(aparato, registros, &dma)?;
    let nombre = Microcodigo::nombre(chip.e1(), chip.generacion == Generacion::E1h);
    let microcodigo = Microcodigo::leer(firmware.leer(nombre).con(nombre)?)?;
    let mut tarjeta = Tarjeta::nueva(chip, timbres, dma, avisos, diario, microcodigo)?;
    if let Err(f) = tarjeta.levantar() {
        tarjeta.apagar();
        return Err(f);
    }
    Ok(Box::new(Modulo(tarjeta)))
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
        let perdidas = self.0.reanudar()?;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("función vuelta a cargar")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }

    fn chip(&self) -> String {
        self.0.chip.descripcion()
    }

    fn enlace(&self) -> EstadoEnlace {
        self.0.ultimo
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
        self.0.capacidades()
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
