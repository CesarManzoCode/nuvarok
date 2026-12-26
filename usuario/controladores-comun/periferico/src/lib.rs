//! Lo que comparten los módulos de la familia `periferico`: las transferencias
//! USB asíncronas entre el hilo del servicio y los hilos de los clientes (`usb`),
//! el puerto serie sobre USB, al que cada chip solo le pone sus órdenes
//! (`serie`), la UART 16550 tocada por sus registros (`motor`) y dónde están las
//! de las tarjetas PCI (`placa`).

#![no_std]

extern crate alloc;

pub mod motor;
pub mod placa;
pub mod serie;
pub mod uart;
pub mod usb;
