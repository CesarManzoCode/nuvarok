//! Módulo del wifi Realtek 802.11ax y 802.11be (familia `rtw89` de su
//! firmware). Los 802.11ax (8852A, 8852B, 8852BT, 8852C y 8851B) son estación y
//! punto de acceso, igual que el 8922A y el 8922D. El 8852A, el 8852B y el 8851B
//! llegan además por SDIO.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod anillos;
mod archivo;
mod averias;
mod banda_base;
mod be;
mod calibracion;
mod calibracion_8851b;
mod calibracion_8852a;
mod calibracion_8852bt;
mod calibracion_8852c;
mod capacidades;
mod chip;
mod coexistencia;
mod conexion;
mod descarga;
mod descriptor;
mod dpd;
mod dpd_8852a;
mod dpd_juegos;
mod efuse;
mod encendido;
mod enlace;
mod envio;
mod haz;
mod iqk_8851b;
mod iqk_8852a;
mod iqk_8852b;
mod iqk_8852bt;
mod iqk_8852c;
mod mac;
mod ordenes;
mod paises;
mod potencia;
mod puerto;
mod radio;
mod recepcion;
mod red;
mod reparto;
mod sdio;
mod sintonia;
mod sintonia_8852a;
mod sintonia_8852c;
mod transporte;
mod tssi;
mod tssi_alineado;
mod tssi_trama;
mod vela;
mod tssi_tablas;

use controlador::Regla;

use crate::adaptador::iniciar;

controlador::modulo! {
    nombre: "ctl-wifi-realtek-ax",
    familia: controlador::familias::wifi::Wifi,
    reglas: &[
        Regla::pci(0x10ec, 0x8852).dato(0),
        Regla::pci(0x10ec, 0xa85a).dato(0),
        Regla::pci(0x10ec, 0xb852).dato(1),
        Regla::pci(0x10ec, 0xb85b).dato(1),
        Regla::pci(0x10ec, 0xb520).dato(2),
        Regla::pci(0x10ec, 0xc852).dato(3),
        Regla::pci(0x10ec, 0xb851).dato(4),
        Regla::pci(0x10ec, 0x8922).dato(5),
        Regla::pci(0x10ec, 0x892b).dato(8),
        Regla::pci(0x10ec, 0x892d).dato(7),
        Regla::pci(0x10ec, 0x882d).dato(7),
        Regla::pci(0x10ec, 0x895d).dato(6),
        Regla::sdio(0x024c, 0x8852).dato(0),
        Regla::sdio(0x024c, 0xa852).dato(0),
        Regla::sdio(0x024c, 0xb852).dato(1),
        Regla::sdio(0x024c, 0xb851).dato(4),
        Regla::usb(0x0411, 0x0312).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x056e, 0x4020).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x0b05, 0x1997).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x0bda, 0x8832).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x0bda, 0x885a).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x0bda, 0x885c).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2001, 0x3321).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2001, 0x3323).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2001, 0x332c).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2357, 0x013f).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2357, 0x0140).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2357, 0x0141).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x2c4e, 0x0124).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x3625, 0x010d).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x3625, 0x010f).interfaz_usb(0xff, 0xff, 0xff).dato(0),
        Regla::usb(0x0bda, 0xb832).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0bda, 0xb83a).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0bda, 0xb852).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0bda, 0xb85a).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0bda, 0xa85b).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0586, 0x3428).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0b05, 0x1a62).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0b05, 0x1cb6).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0db0, 0x6931).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0db0, 0xf0c8).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x2001, 0x3327).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x3574, 0x6121).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x35bc, 0x0100).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x35bc, 0x0108).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x7392, 0x6822).interfaz_usb(0xff, 0xff, 0xff).dato(1),
        Regla::usb(0x0411, 0x03a6).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x056e, 0x4024).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x0bda, 0xc832).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x0bda, 0xc85a).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x0bda, 0xc85d).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x0db0, 0x991d).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x28de, 0x2432).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x2c7c, 0x8206).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x35b2, 0x0502).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x35bc, 0x0101).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x35bc, 0x0102).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x37ad, 0x0103).interfaz_usb(0xff, 0xff, 0xff).dato(3),
        Regla::usb(0x0bda, 0xb831).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x0bda, 0xb851).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x2001, 0x332a).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x2c4e, 0x0128).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x3625, 0x010b).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x7392, 0xe611).interfaz_usb(0xff, 0xff, 0xff).dato(4),
        Regla::usb(0x0411, 0x03ef).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0502, 0x76d7).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x056e, 0x4025).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x056e, 0x4026).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x057c, 0x8701).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0b05, 0x1bcf).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0b05, 0x1bd2).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0b05, 0x1d84).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0bda, 0x8912).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x0db0, 0xda0e).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x2001, 0x332b).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x3625, 0x010a).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x37ad, 0x0100).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x37ad, 0x0101).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x37ad, 0x0104).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x37ad, 0x0106).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x7392, 0x3822).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x7392, 0x4822).interfaz_usb(0xff, 0xff, 0xff).dato(5),
        Regla::usb(0x7392, 0x5822).interfaz_usb(0xff, 0xff, 0xff).dato(5),
    ],
    firmware: &[
        "rtw89/rtw8852a_fw-1.bin",
        "rtw89/rtw8852a_fw.bin",
        "rtw89/rtw8852b_fw-2.bin",
        "rtw89/rtw8852b_fw-1.bin",
        "rtw89/rtw8852b_fw.bin",
        "rtw89/rtw8852bt_fw-1.bin",
        "rtw89/rtw8852bt_fw.bin",
        "rtw89/rtw8852c_fw-2.bin",
        "rtw89/rtw8852c_fw-1.bin",
        "rtw89/rtw8852c_fw.bin",
        "rtw89/rtw8851b_fw-1.bin",
        "rtw89/rtw8851b_fw.bin",
        "rtw89/rtw8922a_fw-4.bin",
        "rtw89/rtw8922a_fw-3.bin",
        "rtw89/rtw8922a_fw-2.bin",
        "rtw89/rtw8922a_fw-1.bin",
        "rtw89/rtw8922a_fw.bin",
        "rtw89/rtw8922d_fw-1.bin",
        "rtw89/rtw8922d_fw.bin",
        "rtw89/rtw8922ds_fw-1.bin",
        "rtw89/rtw8922ds_fw.bin",
    ],
    iniciar: iniciar,
}
