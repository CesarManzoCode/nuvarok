//! Módulo de las Wi-Fi de Broadcom y Cypress con el MAC en su firmware
//! (FullMAC): por PCIe con anillos de mensajes y por USB y SDIO con BCDC.

#![no_std]
#![no_main]

extern crate alloc;

mod capacidades;
mod eventos;
mod firmware;
mod fmac;
mod msgbuf;
mod pcie;
mod sdio;
mod transporte;
mod usb;
mod wl;

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::concesion::{PCI_CON_FIRMWARE, PciConFirmware, SDIO_CON_EQUIPO, SdioConEquipo};
use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

/// De quién es el firmware (`dato` de cada regla): cambia cómo se le pasan las
/// contraseñas y los avisos que sabe dar.
const WCC: u64 = 0;
const CYW: u64 = 1;
const BCA: u64 = 2;
/// El arranque del firmware pide una semilla al azar tras la NVRAM.
const SEMILLA: u64 = 0x100;
const FABRICANTE: u64 = 0xFF;

const BRCM: u16 = 0x14e4;

controlador::modulo! {
    nombre: "ctl-wifi-broadcom-fmac",
    familia: Wifi,
    reglas: &[
        Regla::pci(BRCM, 0x43a3).dato(WCC),
        Regla::pci(BRCM, 0x4354).dato(WCC),
        Regla::pci(BRCM, 0x4355).subsistema(BRCM, 0x4355).dato(WCC),
        Regla::pci(BRCM, 0x43df).dato(WCC),
        Regla::pci(BRCM, 0x43dc).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x43ec).dato(WCC),
        Regla::pci(BRCM, 0x43d3).dato(WCC),
        Regla::pci(BRCM, 0x43d9).dato(WCC),
        Regla::pci(BRCM, 0xaa31).dato(WCC),
        Regla::pci(BRCM, 0x43e9).dato(WCC),
        Regla::pci(BRCM, 0x43ef).dato(WCC),
        Regla::pci(BRCM, 0x43ba).dato(WCC),
        Regla::pci(BRCM, 0x43bb).dato(WCC),
        Regla::pci(BRCM, 0x43bc).dato(WCC),
        Regla::pci(BRCM, 0xaa52).dato(WCC),
        Regla::pci(BRCM, 0x4464).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x43ca).dato(BCA),
        Regla::pci(BRCM, 0x43cb).dato(BCA),
        Regla::pci(BRCM, 0x43cc).dato(BCA),
        Regla::pci(BRCM, 0x4365).subsistema(BRCM, 0x4365).dato(BCA),
        Regla::pci(BRCM, 0x43c3).dato(BCA),
        Regla::pci(BRCM, 0x43c4).dato(BCA),
        Regla::pci(BRCM, 0x43c5).dato(BCA),
        Regla::pci(BRCM, 0x440d).dato(WCC),
        Regla::pci(BRCM, 0x4415).dato(CYW),
        Regla::pci(BRCM, 0x4488).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x4425).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x4433).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x4434).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x449d).dato(WCC | SEMILLA),
        Regla::pci(BRCM, 0x4417).dato(CYW),
        Regla::usb(0x0a5c, 0xbd1e).dato(WCC),
        Regla::usb(0x0a5c, 0xbd17).dato(WCC),
        Regla::usb(0x0a5c, 0xbd1f).dato(WCC),
        Regla::usb(0x0a5c, 0xbd27).dato(WCC),
        Regla::usb(0x0a5c, 0x0bdc).dato(WCC),
        Regla::usb(0x13b1, 0x0039).dato(WCC),
        Regla::usb(0x043e, 0x3101).dato(WCC),
        Regla::usb(0x04b4, 0xbd29).dato(WCC),
        // Los de SDIO, por su función 1; la 2 se le pide a la misma tarjeta.
        Regla::sdio(0x02d0, 0xa887).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4324).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4329).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4330).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4334).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xa94c).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xa94d).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xa962).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xa9a4).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4335).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4339).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xa9a6).revision(1, 1).dato(CYW),
        Regla::sdio(0x02d0, 0xa9af).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4345).revision(1, 1).dato(CYW),
        Regla::sdio(0x02d0, 0xa9bf).revision(1, 1).dato(CYW),
        Regla::sdio(0x02d0, 0x4354).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4356).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4359).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xaae7).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0xaae8).revision(1, 1).dato(WCC),
        Regla::sdio(0x02d0, 0x4373).revision(1, 1).dato(CYW),
        Regla::sdio(0x02d0, 0xa804).revision(1, 1).dato(CYW),
        Regla::sdio(0x02d0, 0x4355).revision(1, 1).dato(CYW),
        Regla::sdio(0x04b4, 0xbd3d).revision(1, 1).dato(CYW),
        // Para que quien los entrega les ponga el nombre del equipo, con que se
        // eligen sus archivos de firmware.
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43a3").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4354").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4355").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43df").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43dc").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43ec").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43d3").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43d9").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:aa31").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43e9").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43ef").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43ba").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43bb").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43bc").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:aa52").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4464").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43ca").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43cb").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43cc").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4365").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43c3").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43c4").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:43c5").dato(BCA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:440d").dato(WCC),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4415").dato(CYW),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4488").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4425").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4433").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4434").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:449d").dato(WCC | SEMILLA),
        Regla::otro(PCI_CON_FIRMWARE, "14e4:4417").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a887").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4324").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4329").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4330").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4334").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a94c").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a94d").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a962").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a9a4").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4335").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4339").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a9a6").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a9af").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4345").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a9bf").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4354").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4356").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4359").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:aae7").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:aae8").dato(WCC),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4373").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:a804").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "02d0:4355").dato(CYW),
        Regla::otro(SDIO_CON_EQUIPO, "04b4:bd3d").dato(CYW),
    ],
    firmware: &["brcm/brcmfmac*.bin", "brcm/brcmfmac*.txt", "brcm/brcmfmac*.clm_blob"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, mut diario, .. } = contexto;
    let fabricante = dato & FABRICANTE;
    let (aparato, equipo) = match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == PCI_CON_FIRMWARE => {
            let p = conexion.downcast::<PciConFirmware>().map_err(|_| Fallo::protocolo("el servicio entregó otra cosa en vez de la función PCI y su equipo"))?;
            (AparatoModulo::Pci(p.aparato), Some(p.equipo))
        }
        AparatoModulo::Otro { bus, conexion } if bus == SDIO_CON_EQUIPO => {
            let p = conexion.downcast::<SdioConEquipo>().map_err(|_| Fallo::protocolo("el servicio entregó otra cosa en vez de la función SDIO y su equipo"))?;
            (AparatoModulo::Sdio(p.sdio), Some(p.equipo))
        }
        otro => (otro, None),
    };
    let firmware = firmware::Archivos::nuevos(firmware, equipo.as_ref());
    let transporte: Box<dyn transporte::Transporte> = match aparato {
        AparatoModulo::Pci(aparato) => {
            Box::new(pcie::Pcie::nuevo(aparato, dato & SEMILLA != 0, avisos, firmware, &mut diario)?)
        }
        AparatoModulo::Usb(aparato) => Box::new(usb::Usb::nuevo(aparato, avisos, firmware, &mut diario)?),
        AparatoModulo::Sdio(aparato) => Box::new(sdio::Sdio::nuevo(aparato, avisos, firmware, &mut diario)?),
        otro => return Err(Fallo::no_soportado(&format!("Broadcom FullMAC no va por {}", otro.bus()))),
    };
    let tarjeta = fmac::Fmac::nuevo(transporte, fabricante == CYW, fabricante == WCC, diario)?;
    Ok(Box::new(tarjeta))
}
