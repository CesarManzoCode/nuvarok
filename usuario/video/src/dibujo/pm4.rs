//! Paquetes PM4 de tipo 3 y la lista de órdenes que se manda a un anillo de
//! gráficos o de cómputo.

use alloc::vec::Vec;

use super::registros::{BASE_CONTEXTO, BASE_SOMBREADO, BASE_USUARIO};

pub const NADA: u8 = 0x10;
pub const PONER_BASE: u8 = 0x11;
pub const LARGO_INDICES: u8 = 0x13;
pub const DESPACHAR: u8 = 0x15;
pub const DESPACHAR_INDIRECTO: u8 = 0x16;
pub const DIBUJAR_INDIRECTO: u8 = 0x24;
pub const DIBUJAR_INDICES_INDIRECTO: u8 = 0x25;
pub const BASE_INDICES: u8 = 0x26;
pub const DIBUJAR_INDICES: u8 = 0x27;
pub const CONTROL_CONTEXTO: u8 = 0x28;
pub const TIPO_INDICES: u8 = 0x2A;
pub const DIBUJAR_CONTADOS: u8 = 0x2D;
pub const REPETICIONES: u8 = 0x2F;
pub const DIBUJAR_INDICES_DESDE: u8 = 0x35;
pub const ESCRIBIR_DATO: u8 = 0x37;
pub const COPIAR_DATO: u8 = 0x40;
pub const SINCRONIZAR_PFP: u8 = 0x42;
pub const EVENTO: u8 = 0x46;
pub const SOLTAR_MEMORIA: u8 = 0x49;
pub const DMA: u8 = 0x50;
pub const TOMAR_MEMORIA: u8 = 0x58;
pub const PONER_CONTEXTO: u8 = 0x69;
pub const PONER_SOMBREADO: u8 = 0x76;
pub const PONER_USUARIO: u8 = 0x79;
/// Igual que `PONER_USUARIO`, para los registros que el CP trata aparte: el
/// índice va en los 4 bits altos de la dirección.
pub const PONER_USUARIO_INDICE: u8 = 0x7A;

/// Paquete vacío de una sola palabra: el relleno de un IB.
pub const RELLENO: u32 = 0xFFFF_1000;
/// Un IB mide un múltiplo de 8 palabras en todos los motores.
pub const MULTIPLO: usize = 8;

pub const EVENTO_FIN_COMPUTO: u32 = 7;
pub const EVENTO_FIN_VERTICES: u32 = 15;
pub const EVENTO_FIN_PIXELES: u32 = 16;
pub const EVENTO_VACIAR_COLOR_Z: u32 = 22;
/// Índice que acompaña a los eventos que esperan a una etapa.
pub const INDICE_ESPERA: u32 = 4 << 8;

/// Cabecera de un paquete de tipo 3 con `cuerpo` palabras detrás.
pub const fn cabecera(orden: u8, cuerpo: usize) -> u32 {
    3 << 30 | ((cuerpo as u32 - 1) & 0x3FFF) << 16 | (orden as u32) << 8
}

/// Marca de paquete de cómputo.
pub const DE_COMPUTO: u32 = 1 << 1;

/// Una lista de órdenes que se va armando.
#[derive(Default)]
pub struct Ordenes {
    pub palabras: Vec<u32>,
}

impl Ordenes {
    pub fn nueva() -> Ordenes {
        Ordenes { palabras: Vec::new() }
    }

    pub fn paquete(&mut self, orden: u8, cuerpo: &[u32]) {
        self.palabras.push(cabecera(orden, cuerpo.len()));
        self.palabras.extend_from_slice(cuerpo);
    }

    /// Un paquete marcado como de cómputo.
    pub fn paquete_computo(&mut self, orden: u8, cuerpo: &[u32]) {
        self.palabras.push(cabecera(orden, cuerpo.len()) | DE_COMPUTO);
        self.palabras.extend_from_slice(cuerpo);
    }

    fn registros(&mut self, orden: u8, lugar: u32, valores: impl ExactSizeIterator<Item = u32>) {
        self.palabras.push(cabecera(orden, valores.len() + 1));
        self.palabras.push(lugar);
        self.palabras.extend(valores);
    }

    /// Escribe registros de contexto seguidos.
    pub fn contexto(&mut self, registro: u32, valores: &[u32]) {
        self.registros(PONER_CONTEXTO, registro - BASE_CONTEXTO, valores.iter().copied());
    }

    pub fn contexto_con(&mut self, registro: u32, valores: impl ExactSizeIterator<Item = u32>) {
        self.registros(PONER_CONTEXTO, registro - BASE_CONTEXTO, valores);
    }

    /// Escribe registros de sombreado seguidos.
    pub fn sombreado(&mut self, registro: u32, valores: &[u32]) {
        self.registros(PONER_SOMBREADO, registro - BASE_SOMBREADO, valores.iter().copied());
    }

    /// Escribe registros de usuario seguidos.
    pub fn usuario(&mut self, registro: u32, valores: &[u32]) {
        self.registros(PONER_USUARIO, registro - BASE_USUARIO, valores.iter().copied());
    }

    pub fn usuario_indice(&mut self, registro: u32, indice: u32, valor: u32) {
        self.paquete(PONER_USUARIO_INDICE, &[(registro - BASE_USUARIO) | indice << 28, valor]);
    }

    pub fn rellenar(&mut self) {
        while self.palabras.len() % MULTIPLO != 0 {
            self.palabras.push(RELLENO);
        }
    }
}

pub const fn baja(v: u64) -> u32 {
    v as u32
}

pub const fn alta(v: u64) -> u32 {
    (v >> 32) as u32
}
