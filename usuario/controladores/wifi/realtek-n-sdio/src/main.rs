//! Módulo del WiFi por SDIO Realtek 802.11n: 8723BS. El controlador es el del
//! crate `realtek-wifi-n`; aquí está el transporte SDIO.
//!
//! Los 8189ES y 8189FS se toman solo para decir que no andan.

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};
use realtek_wifi_n::{Chip, Opciones, Realtek};

/// El fabricante de Realtek en SDIO.
const REALTEK: u16 = 0x024c;

controlador::modulo! {
    nombre: "ctl-wifi-realtek-n-sdio",
    familia: Wifi,
    reglas: &[
        // 8723BS.
        Regla::sdio(REALTEK, 0xb723).dato(5),
        Regla::sdio(REALTEK, 0x0523).dato(5),
        Regla::sdio(REALTEK, 0x0525).dato(5),
        Regla::sdio(REALTEK, 0x0623).dato(5),
        Regla::sdio(REALTEK, 0x0626).dato(5),
        Regla::sdio(REALTEK, 0x0627).dato(5),
        // 8189ES y 8189FS.
        Regla::sdio(REALTEK, 0x8179).dato(6),
        Regla::sdio(REALTEK, 0xf179).dato(6),
    ],
    firmware: &["rtlwifi/rtl8723bs_nic.bin"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, diario, .. } = contexto;
    if dato != 5 {
        return Err(Fallo::no_soportado("el 8189ES/FS (todavía)"));
    }
    let sdio = transporte::Sdio::nuevo(aparato.sdio()?, avisos);
    let placa = Realtek::nuevo(sdio, Chip::R8723B, Opciones { firmware, diario, modelo: "SDIO" })?;
    Ok(Box::new(placa))
}
