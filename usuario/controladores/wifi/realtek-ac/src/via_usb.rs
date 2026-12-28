//! USB: cada cola del chip va por uno de los puntos bulk de salida, según el
//! reparto del chip, y la recepción llega agregada por el de entrada.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::Velocidad;
use controlador::fallo::Fallo;
use realtek_wifi::usb::Usb;
use realtek_wifi::{Camino, Cola, Via};

use crate::chip::Reparto;
use crate::transporte::Transporte;

pub struct ViaUsb {
    pub usb: Usb,
    /// Punto (0 a 3) de cada cola, en el orden de `Cola::TODAS`.
    punto: [usize; 8],
}

impl ViaUsb {
    pub fn nuevo(usb: Usb, reparto: &Reparto) -> ViaUsb {
        // Reparto: voz, video, mejor esfuerzo, fondo, gestión y altas; el chip
        // nombra alta=3, normal=2, baja=1, extra=0, y los puntos van al revés.
        let p = |i: usize| usize::from(3u8.saturating_sub(reparto[i]));
        ViaUsb { usb, punto: [p(3), p(2), p(1), p(0), p(4), p(5), p(5), p(5)] }
    }
}

impl Camino for ViaUsb {
    fn via(&self) -> Via {
        Via::Usb
    }

    fn leer(&mut self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        self.usb.leer(dir, ancho)
    }

    fn escribir(&mut self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        self.usb.escribir(dir, ancho, valor)
    }
}

impl Transporte for ViaUsb {
    fn preparar(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.usb.alimentar()
    }

    fn parar(&mut self) {
        self.usb.parar();
    }

    fn enviar(&mut self, cola: Cola, paquete: Vec<u8>, _descriptor: usize) -> Result<(), Fallo> {
        self.usb.enviar(self.punto[cola.indice()], paquete)
    }

    fn atender(&mut self, numero: u32, datos: [u64; 4], recibido: &mut Vec<Vec<u8>>) -> bool {
        self.usb.atender(numero, datos[0], &mut |b| recibido.push(b.to_vec()))
    }

    fn salidas(&self) -> usize {
        self.usb.salidas.len()
    }

    fn velocidad_usb(&self) -> u8 {
        match self.usb.aparato.velocidad() {
            Velocidad::Baja | Velocidad::Completa => 1,
            Velocidad::Alta => 2,
            Velocidad::Super | Velocidad::SuperPlus => 3,
        }
    }

    fn ausente(&mut self) -> bool {
        self.usb.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!(
            "USB {:?}: {} puntos de salida, {} errores al recibir y {} al enviar",
            self.usb.aparato.velocidad(),
            self.usb.salidas.len(),
            self.usb.errores_rx,
            self.usb.errores_tx
        )
    }
}

impl Drop for ViaUsb {
    fn drop(&mut self) {
        self.usb.parar();
    }
}
