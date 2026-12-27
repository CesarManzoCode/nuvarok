//! Lo que el controlador le pide al transporte, PCI o USB.

use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::fallo::Fallo;
use controlador::familias::wifi::{ErrorTx, Tasa};

/// Cómo mandar una trama.
#[derive(Clone, Copy)]
pub struct Pedido {
    /// Número de tasa del chip, de 0 (1 Mbit/s) a 11 (54 Mbit/s).
    pub tasa: u8,
    /// Tasa de la protección; `cts_propio` la manda a uno mismo.
    pub rts: Option<u8>,
    pub cts_propio: bool,
    /// Duración que anuncia la protección, en µs.
    pub duracion_rts: u16,
    /// Lo que ocupa la trama en el aire, en µs (8187B).
    pub duracion: u16,
    pub reintentos: u8,
    pub mas_fragmentos: bool,
    /// Cola del chip: 0 voz, 1 video, 2 normal, 3 fondo.
    pub cola: u8,
    pub gestion: bool,
    pub sin_acuse: bool,
    pub marca: u32,
    pub estacion: Option<u16>,
    pub tasa_pedida: Option<Tasa>,
}

/// Cómo le fue a una trama enviada.
pub struct Acuse {
    pub marca: u32,
    pub estacion: Option<u16>,
    pub tasa: Option<Tasa>,
    pub acusada: bool,
    pub intentos: u8,
}

/// Una trama tal como la entregó el chip, con su FCS.
pub struct Recibida {
    pub datos: Vec<u8>,
    pub tasa: u8,
    pub agc: u8,
    pub sq: u8,
    pub fcs_mal: bool,
    pub preambulo_corto: bool,
    pub tsf: u64,
}

/// Qué clase de chip hay detrás, para lo que cambia al enviar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Clase {
    R8180,
    R8185,
    R8187,
    R8187B,
}

pub trait Tarjeta: Send {
    fn es_pci(&self) -> bool;
    /// Si el registro cae dentro de lo que el aparato deja ver.
    fn alcanza(&self, _r: u16) -> bool {
        true
    }

    fn leer8(&self, r: u16) -> u8;
    fn leer16(&self, r: u16) -> u16;
    fn leer32(&self, r: u16) -> u32;
    fn escribir8(&self, r: u16, v: u8);
    fn escribir16(&self, r: u16, v: u16);
    fn escribir32(&self, r: u16, v: u32);

    /// Registros de otra página (8187B).
    fn escribir8_pagina(&self, r: u16, _pagina: u8, v: u8) {
        self.escribir8(r, v);
    }
    fn escribir16_pagina(&self, r: u16, _pagina: u8, v: u16) {
        self.escribir16(r, v);
    }
    fn escribir32_pagina(&self, r: u16, _pagina: u8, v: u32) {
        self.escribir32(r, v);
    }

    /// Registros del controlador USB, que quedan fuera del mapa del MAC.
    fn leer8_usb(&self, _direccion: u16) -> u8 {
        0
    }
    fn escribir8_usb(&self, _direccion: u16, _v: u8) {}

    /// Manda un dato a la radio por el 8051 del chip USB.
    fn radio_8051(&self, _registro: u8, _dato: u16) {}

    /// Escribe en el PHY; el bit 16 del dato elige el CCK.
    fn escribir_phy(&self, direccion: u8, dato: u32);

    fn tomar_error(&self) -> Option<Fallo>;
    fn ausente(&self) -> bool;

    /// Deja al chip la dirección de los anillos (solo PCI).
    fn anunciar_anillos(&mut self) {}
    fn arrancar(&mut self, clase: Clase) -> Result<(), Fallo>;
    fn parar(&mut self);
    fn enviar(&mut self, pedido: &Pedido, trama: &[u8]) -> Result<(), ErrorTx>;
    fn atender(&mut self, numero: u32, paquete: &Paquete, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>);
    fn revisar(&mut self, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>);
    fn hay_lugar(&mut self) -> bool;
    fn en_vuelo(&mut self) -> bool;
    /// Errores del transporte al recibir y al enviar.
    fn errores(&self) -> (u64, u64);
}
