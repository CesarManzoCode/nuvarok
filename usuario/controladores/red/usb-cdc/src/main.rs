//! Ethernet por USB de las clases estándar: CDC-ECM, CDC-NCM, CDC-EEM
//! (USB-IF, CDC 1.2, ECM 1.2, NCM 1.0, EEM 1.0) y RNDIS (MS-RNDIS).
//!
//! El RNDIS de las interfaces `e0/01/03` y `02/02/ff` (Android) lo atiende el
//! servicio `usb` por dentro y nunca llega aquí; este módulo solo pide las
//! formas que aquel no reconoce.

#![no_std]
#![no_main]

extern crate alloc;

mod ecm;
mod eem;
mod ncm;
mod rndis;

use controlador::buses::usb::Interfaz;
use red_usb::preludio::*;

const ECM: u64 = 0;
const NCM: u64 = 1;
const EEM: u64 = 2;
const RNDIS: u64 = 3;

controlador::modulo! {
    nombre: "ctl-red-usb-cdc",
    familia: Red,
    reglas: &[
        Regla::usb_subclase(0x02, 0x06).dato(ECM),
        Regla::usb_subclase(0x02, 0x0d).dato(NCM),
        Regla::usb_subclase(0x02, 0x0c).dato(EEM),
        Regla::usb_interfaz(0xef, 0x04, 0x01).dato(RNDIS),
        Regla::usb_interfaz(0xef, 0x01, 0x01).dato(RNDIS),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, .. } = contexto;
    let mut usb = Usb::nuevo(aparato.usb()?, avisos);
    match dato {
        ECM => {
            let chip = ecm::Ecm::iniciar(&mut usb, &mut diario)?;
            Adaptador::nuevo(usb, chip, diario)
        }
        NCM => {
            let chip = ncm::Ncm::iniciar(&mut usb, &mut diario)?;
            Adaptador::nuevo(usb, chip, diario)
        }
        EEM => {
            let chip = eem::Eem::iniciar(&mut usb, &mut diario)?;
            Adaptador::nuevo(usb, chip, diario)
        }
        _ => {
            let chip = rndis::Rndis::iniciar(&mut usb, &mut diario)?;
            Adaptador::nuevo(usb, chip, diario)
        }
    }
}

/// La interfaz que eligió la regla.
pub fn control(usb: &Usb) -> Result<Interfaz, Fallo> {
    usb.aparato.interfaces().into_iter().next().ok_or_else(|| Fallo::protocolo("la función no trae interfaces"))
}
