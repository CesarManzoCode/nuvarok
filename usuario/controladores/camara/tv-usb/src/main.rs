//! Módulo de sintonizadores de TV por USB: RTL2832U, Siano SMS1xxx y em28xx
//! con su demodulador. Entrega el transporte al servicio de cámaras.

#![no_std]
#![no_main]

extern crate alloc;

mod ceroif;
mod comun;
mod cxd2820r;
mod em28xx;
mod fc001x;
mod lg;
mod mando;
mod mandotablas;
mod montage;
mod montagetablas;
mod nxp;
mod panasonic;
mod r820t;
mod rtl;
mod rtltablas;
mod siano;
mod silabs;
mod sony;
mod tda18271;
mod tda18271tablas;
mod tele;

use alloc::boxed::Box;

use controlador::familias::camara::{Camara, ControladorCamara};
use controlador::{Contexto, Fallo, Regla};

const RTL: u64 = 0;
const SIANO: u64 = 1;
const EM28XX: u64 = 2;

controlador::modulo! {
    nombre: "ctl-camara-tv-usb",
    familia: Camara,
    reglas: &[
        // RTL2832U.
        Regla::usb(0x0bda, 0x2832).dato(RTL),
        Regla::usb(0x0bda, 0x2838).dato(RTL),
        Regla::usb(0x0413, 0x6680).dato(RTL),
        Regla::usb(0x0413, 0x6a03).dato(RTL),
        Regla::usb(0x0413, 0x6f0f).dato(RTL),
        Regla::usb(0x0413, 0x6f12).dato(RTL),
        Regla::usb(0x0458, 0x707f).dato(RTL),
        Regla::usb(0x0ccd, 0x00a9).dato(RTL),
        Regla::usb(0x0ccd, 0x00b3).dato(RTL),
        Regla::usb(0x0ccd, 0x00b4).dato(RTL),
        Regla::usb(0x0ccd, 0x00d3).dato(RTL),
        Regla::usb(0x0ccd, 0x00d7).dato(RTL),
        Regla::usb(0x0ccd, 0x00e0).dato(RTL),
        Regla::usb(0x15f4, 0x0131).dato(RTL),
        Regla::usb(0x185b, 0x0620).dato(RTL),
        Regla::usb(0x185b, 0x0650).dato(RTL),
        Regla::usb(0x1b80, 0xd393).dato(RTL),
        Regla::usb(0x1b80, 0xd394).dato(RTL),
        Regla::usb(0x1b80, 0xd395).dato(RTL),
        Regla::usb(0x1b80, 0xd39d).dato(RTL),
        Regla::usb(0x1b80, 0xd3a4).dato(RTL),
        Regla::usb(0x1b80, 0xd3a8).dato(RTL),
        Regla::usb(0x1b80, 0xd3af).dato(RTL),
        Regla::usb(0x1b80, 0xd3b0).dato(RTL),
        Regla::usb(0x1d19, 0x1101).dato(RTL),
        Regla::usb(0x1d19, 0x1102).dato(RTL),
        Regla::usb(0x1d19, 0x1104).dato(RTL),
        Regla::usb(0x1f4d, 0xa803).dato(RTL),
        Regla::usb(0x1f4d, 0xb803).dato(RTL),
        Regla::usb(0x1f4d, 0xc803).dato(RTL),
        Regla::usb(0x1f4d, 0xd803).dato(RTL),
        Regla::usb(0x5654, 0xca42).dato(RTL),
        // Siano.
        Regla::usb(0x187f, 0x0010).dato(SIANO),
        Regla::usb(0x187f, 0x0100).dato(SIANO),
        Regla::usb(0x187f, 0x0200).dato(SIANO),
        Regla::usb(0x187f, 0x0201).dato(SIANO),
        Regla::usb(0x187f, 0x0202).dato(SIANO),
        Regla::usb(0x187f, 0x0500).dato(SIANO),
        Regla::usb(0x187f, 0x0600).dato(SIANO),
        Regla::usb(0x3275, 0x0080).dato(SIANO),
        Regla::usb(0x2013, 0x0257).dato(SIANO),
        Regla::usb(0x2040, 0x1700).dato(SIANO),
        Regla::usb(0x2040, 0x1800).dato(SIANO),
        Regla::usb(0x2040, 0x1801).dato(SIANO),
        Regla::usb(0x2040, 0x2000).dato(SIANO),
        Regla::usb(0x2040, 0x2009).dato(SIANO),
        Regla::usb(0x2040, 0x200a).dato(SIANO),
        Regla::usb(0x2040, 0x2010).dato(SIANO),
        Regla::usb(0x2040, 0x2011).dato(SIANO),
        Regla::usb(0x2040, 0x2019).dato(SIANO),
        Regla::usb(0x2040, 0x5500).dato(SIANO),
        Regla::usb(0x2040, 0x5510).dato(SIANO),
        Regla::usb(0x2040, 0x5520).dato(SIANO),
        Regla::usb(0x2040, 0x5530).dato(SIANO),
        Regla::usb(0x2040, 0x5580).dato(SIANO),
        Regla::usb(0x2040, 0x5590).dato(SIANO),
        Regla::usb(0x2040, 0xb900).dato(SIANO),
        Regla::usb(0x2040, 0xb910).dato(SIANO),
        Regla::usb(0x2040, 0xb980).dato(SIANO),
        Regla::usb(0x2040, 0xb990).dato(SIANO),
        Regla::usb(0x2040, 0xc000).dato(SIANO),
        Regla::usb(0x2040, 0xc010).dato(SIANO),
        Regla::usb(0x2040, 0xc080).dato(SIANO),
        Regla::usb(0x2040, 0xc090).dato(SIANO),
        Regla::usb(0x2040, 0xc0a0).dato(SIANO),
        Regla::usb(0x2040, 0xf5a0).dato(SIANO),
        // em28xx con Si2168.
        Regla::usb(0x2013, 0x025f).dato(EM28XX),
        Regla::usb(0x2013, 0x0264).dato(EM28XX),
        Regla::usb(0x2040, 0x0264).dato(EM28XX),
        Regla::usb(0x2040, 0x8264).dato(EM28XX),
        Regla::usb(0x2040, 0x8268).dato(EM28XX),
        Regla::usb(0x2040, 0x0265).dato(EM28XX),
        Regla::usb(0x2040, 0x8265).dato(EM28XX),
        Regla::usb(0x2040, 0x8269).dato(EM28XX),
        Regla::usb(0x2040, 0x8278).dato(EM28XX),
        Regla::usb(0xeb1a, 0x8179).dato(EM28XX),
        Regla::usb(0x2040, 0x026d).dato(EM28XX),
        Regla::usb(0x2040, 0x826d).dato(EM28XX),
        Regla::usb(0x2040, 0x826e).dato(EM28XX),
        Regla::usb(0x2040, 0x826f).dato(EM28XX),
        Regla::usb(0x2040, 0x8270).dato(EM28XX),
        Regla::usb(0x2040, 0x8271).dato(EM28XX),
        Regla::usb(0x2013, 0x024c).dato(EM28XX),
        Regla::usb(0x2013, 0x024f).dato(EM28XX),
        Regla::usb(0x2013, 0x0258).dato(EM28XX),
        Regla::usb(0x2013, 0x8258).dato(EM28XX),
        Regla::usb(0x2013, 0x0461).dato(EM28XX),
        Regla::usb(0x2013, 0x8461).dato(EM28XX),
        Regla::usb(0x2013, 0x0259).dato(EM28XX),
        Regla::usb(0x2013, 0x0462).dato(EM28XX),
        Regla::usb(0x2013, 0x8462).dato(EM28XX),
    ],
    firmware: &[
        "dvb-demod-si2168-a20-01.fw",
        "dvb-demod-si2168-a30-01.fw",
        "dvb-demod-si2168-b40-01.fw",
        "dvb-demod-si2168-d60-01.fw",
        "dvb-demod-mn88472-02.fw",
        "dvb-demod-mn88473-01.fw",
        "dvb-demod-m88ds3103.fw",
        "dvb-demod-m88ds3103b.fw",
        "dvb-demod-m88ds3103c.fw",
        "dvb-fe-tda10071.fw",
        "dvb_driver_si2146_rom11.fw",
        "dvb_driver_si2157_rom50.fw",
        "dvb-tuner-si2157-a30-01.fw",
        "dvb_driver_si2158_rom51.fw",
        "dvb-tuner-si2158-a20-01.fw",
        "dvb_driver_si2177_rom50.fw",
        "dvb_nova_12mhz.inp",
        "dvb_nova_12mhz_b0.inp",
        "isdbt_nova_12mhz.inp",
        "isdbt_nova_12mhz_b0.inp",
        "dvb_rio.inp",
        "isdbt_rio.inp",
        "isdbt_pele.inp",
        "dvbt_bda_stellar_usb.inp",
        "sms1xxx-hcw-55xxx-dvbt-02.fw",
        "sms1xxx-hcw-55xxx-isdbt-02.fw",
        "sms1xxx-nova-a-dvbt-01.fw",
        "sms1xxx-nova-b-dvbt-01.fw",
        "sms1xxx-stellar-dvbt-01.fw",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, avisos, firmware, dato, mut diario, .. } = contexto;
    let usb = aparato.usb()?;
    let puente: Box<dyn tele::Puente> = match dato {
        SIANO => Box::new(siano::Siano::abrir(usb, firmware, &mut diario)?),
        EM28XX => Box::new(em28xx::Em::abrir(usb, firmware, &mut diario)?),
        _ => Box::new(rtl::Rtl::abrir(usb, firmware, &mut diario)?),
    };
    Ok(Box::new(tele::Tele::nuevo(puente, avisos, diario)?))
}
