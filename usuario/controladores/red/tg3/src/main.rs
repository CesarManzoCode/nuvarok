//! Módulo del Ethernet Broadcom NetXtreme/NetLink (familia tg3: BCM5700 a
//! BCM57766 y BCM5720). Aquí está lo que lo une con la familia `red`; el chip,
//! en `tg3.rs`.

#![no_std]
#![no_main]

extern crate alloc;

mod acceso;
mod anillos;
mod chip;
mod ident;
mod phy;
mod regs;
mod tg3;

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
use controlador::{Con, Contexto, Fallo};

use crate::tg3::Tg3;

controlador::modulo! {
    nombre: "ctl-red-tg3",
    familia: Red,
    reglas: ident::IDENTIFICADORES,
    firmware: &["tigon/tg3.bin", "tigon/tg3_tso.bin", "tigon/tg3_tso5.bin"],
    iniciar: iniciar,
}

struct Modulo(Tg3);

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, identidad, .. } = contexto;
    let aparato = aparato.pci()?;
    let caps = Pci::de(&aparato);
    caps.despertar()?;
    let pcie = caps.buscar(0x10)?.is_some();
    // Memoria y bus maestro apagado hasta tener los anillos.
    let orden = caps.leer16(0x04)?;
    caps.escribir16(0x04, (orden | 2) & !4)?;
    let id = identidad.valores[1] as u16;
    caps.escribir32(
        regs::PCI_MISC_HOST_CTRL,
        regs::HOST_MASK_INT | regs::HOST_WORD_SWAP | regs::HOST_INDIRECT | regs::HOST_PCISTATE_RW,
    )?;
    let mut rev = caps.leer32(regs::PCI_MISC_HOST_CTRL)? >> 16;
    // La revisión 0xf manda a mirar otro registro.
    if rev >> 12 == 0xf {
        rev = caps.leer32(ident::registro_prodid(id))?;
    }
    let chip = ident::Chip::de(rev)
        .ok_or_else(|| Fallo::no_soportado(&format!("el Broadcom 14e4:{:04x} con revisión {:#x}", id, rev)))?;
    diario.anotar(format!("{} rev {:#x}", chip.nombre(), chip.rev));
    let regs = Registros::bar(&aparato, 0, 0x8000)?;
    // El segundo BAR, donde lo hay, es el del procesador de gestión.
    let ape = if chip.g5717() || matches!(chip.asic, ident::Asic::A5761 | ident::Asic::A5762) {
        match Registros::bar(&aparato, 2, 0x8500) {
            Ok(r) => Some(r),
            Err(f) => {
                diario.avisar(format!("sin los registros de gestión (APE): {}", f));
                None
            }
        }
    } else {
        None
    };
    // Los 5714 y 5780 fallan por encima de 40 bits.
    let dma = Dma::nuevo(&aparato, if chip.clase_5780() { 40 } else { 64 }).con("el dominio DMA")?;
    let a = acceso::Acceso::nuevo(regs, ape, aparato, chip, pcie);
    let mut tg3 = Tg3::nuevo(a, dma, avisos, firmware, diario);
    tg3.identificar();
    tg3.arrancar()?;
    Ok(Box::new(Modulo(tg3)))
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
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip vuelto a arrancar")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }

    fn chip(&self) -> String {
        format!("Broadcom {} rev {:#x}", self.0.a.chip.nombre(), self.0.a.chip.rev)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.0.enlace.estado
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
        let c = self.0.a.chip;
        Capacidades {
            mtu_maximo: if c.grandes() { tg3::MTU_GRANDE } else { 1500 },
            colas_envio: self.0.colas_envio(),
            colas_recepcion: if c.g57765() { 4 } else { 1 },
            suma_envio: c.asic != ident::Asic::A5700,
            suma_recepcion: true,
            segmentacion: if self.0.tso().is_some() { 0xffff } else { 0 },
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.0.velocidades(),
            despierta_magico: self.0.medio == phy::Medio::Cobre,
            despierta_enlace: false,
        }
    }

    fn contadores(&self) -> Contadores {
        self.0.contadores()
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        self.0.fijar_mac(mac);
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        self.0.fijar_mtu(mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.0.filtrar(filtro);
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.0.filtrar_vlan(vlan);
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        self.0.elegir(como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.0.despertar_con(que)
    }
}
