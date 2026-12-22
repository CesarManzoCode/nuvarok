//! La placa de la PC virtual: memoria, bus, reloj, controladores de
//! interrupciones, aparatos heredados, tablas ACPI y carga de la imagen.

pub mod acpi;
pub mod aml;
pub mod apic;
pub mod bus;
pub mod carga;
pub mod hpet;
pub mod interrupciones;
pub mod ioapic;
pub mod mapa;
pub mod memoria;
pub mod pic;
pub mod pit;
pub mod pm;
pub mod ps2;
pub mod reloj;
pub mod rtc;
pub mod serie;
pub mod sistema;
