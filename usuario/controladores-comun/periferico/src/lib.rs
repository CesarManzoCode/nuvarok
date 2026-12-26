//! Lo que comparten los módulos de la familia `periferico`: las transferencias
//! USB asíncronas entre el hilo del servicio y los hilos de los clientes (`usb`)
//! y el puerto serie sobre USB, al que cada chip solo le pone sus órdenes
//! (`serie`).

#![no_std]

extern crate alloc;

pub mod serie;
pub mod uart;
pub mod usb;
