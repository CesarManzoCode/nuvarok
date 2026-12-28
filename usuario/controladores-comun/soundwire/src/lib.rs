//! El bus SoundWire (MIPI SoundWire 1.0 a 2.1) para el controlador de audio que
//! lleva un maestro dentro (I-111).
//!
//! - `Maestro`: lo que hace el silicio del maestro. Hay dos: `cadence` (Intel) y
//!   `amd` (el del ACP de AMD). Lo propio de la plataforma (encender el enlace,
//!   llevar las muestras del DMA al puerto) lo pone la tarjeta.
//! - `bus::Bus`: lo común: enumerar, entregar cada periférico como
//!   `AparatoSoundWire`, sus alertas, los flujos y parar el reloj.
//! - `puerto`: cómo programa un periférico su puerto de datos.
//! - `sdca`: el direccionamiento de los controles SDCA.
//!
//! La tarjeta entrega cada periférico con `familias::sonido::hijo_soundwire` y
//! llama a `Bus::atender` desde su interrupción o su sondeo.

#![no_std]

extern crate alloc;

pub mod amd;
pub mod bus;
pub mod cadence;
pub mod puerto;
pub mod registros;
pub mod sdca;

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

/// Los números de periférico que admite un bus (1 a 11).
pub const MAX_PERIFERICOS: usize = 11;

/// Registros de 32 bits de un maestro, en el espacio de la tarjeta que lo lleva.
/// Los desplazamientos son los del propio maestro.
pub trait Registros32: Send + Sync {
    fn leer32(&self, desplazamiento: u32) -> u32;
    fn escribir32(&self, desplazamiento: u32, valor: u32);
}

/// El identificador MIPI de un periférico (registros `SCP_DevId`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdSdw {
    pub version: u8,
    pub unico: u8,
    pub fabricante: u16,
    pub pieza: u16,
    pub clase: u8,
}

impl IdSdw {
    /// De los seis bytes `SCP_DevId0..5`: versión y único, fabricante, pieza y clase.
    pub fn de_bytes(b: [u8; 6]) -> IdSdw {
        IdSdw {
            version: b[0] >> 4,
            unico: b[0] & 0x0f,
            fabricante: u16::from_be_bytes([b[1], b[2]]),
            pieza: u16::from_be_bytes([b[3], b[4]]),
            clase: b[5],
        }
    }

    /// Como lo compara el catálogo: «FFFF:PPPP».
    pub fn texto(&self) -> String {
        alloc::format!("{:04x}:{:04x}", self.fabricante, self.pieza)
    }
}

/// El estado de un número de periférico en los *ping* del bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EstadoEsclavo {
    #[default]
    Ausente,
    Conectado,
    Alerta,
    Reservado,
}

impl EstadoEsclavo {
    pub fn de_bits(v: u32) -> EstadoEsclavo {
        match v & 3 {
            0 => EstadoEsclavo::Ausente,
            1 => EstadoEsclavo::Conectado,
            2 => EstadoEsclavo::Alerta,
            _ => EstadoEsclavo::Reservado,
        }
    }
}

/// Los parámetros de transporte de un puerto: dónde van sus bits dentro de la trama.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transporte {
    /// Bits de bus entre dos muestras.
    pub intervalo: u32,
    pub desplazamiento1: u8,
    pub desplazamiento2: u8,
    pub hinicio: u8,
    pub hfin: u8,
    pub modo_bloque: u8,
    pub grupo_bloque: u8,
}

/// Lo que el maestro vio desde la última vez.
#[derive(Debug, Default)]
pub struct SucesosMaestro {
    /// Algún periférico cambió de estado o pide atención: hay que mirar los *ping*.
    pub estados: bool,
    /// Errores del bus (paridad, choques), para mostrar.
    pub errores: Vec<String>,
}

/// El silicio de un maestro SoundWire. Lo usa `bus::Bus` desde un solo hilo.
pub trait Maestro: Send {
    /// Una línea para el informe.
    fn describir(&self) -> String;

    /// Velocidad de datos (dos bits por ciclo de reloj de bus), en hercios.
    fn frecuencia_dr(&self) -> u32;

    /// Filas y columnas de la trama.
    fn forma(&self) -> (u32, u32);

    /// Reinicia el IP, pone reloj, forma de trama e interrupciones y arranca el bus.
    fn iniciar(&mut self) -> Result<(), Fallo>;

    /// El estado de los números 0 a 11 según el último *ping*.
    fn pings(&mut self) -> [EstadoEsclavo; MAX_PERIFERICOS + 1];

    /// Lee registros seguidos de la dirección de 16 bits de un número (sin paginar).
    fn leer(&mut self, dispositivo: u8, registro: u16, destino: &mut [u8]) -> Result<(), Fallo>;

    /// Escribe registros seguidos. El número 15 es la difusión a todos.
    fn escribir(&mut self, dispositivo: u8, registro: u16, datos: &[u8]) -> Result<(), Fallo>;

    /// El banco de registros que está en uso (0 o 1).
    fn banco_activo(&mut self) -> u8;

    /// Deja listo un puerto de datos del maestro para un sentido y esos canales.
    fn preparar_puerto(&mut self, puerto: u8, entrada: bool, canales: u32) -> Result<(), Fallo>;

    /// Los parámetros de transporte y la profundidad de un puerto en un banco.
    fn programar_puerto(&mut self, puerto: u8, bits: u8, transporte: &Transporte, banco: u8) -> Result<(), Fallo>;

    /// Qué canales de un puerto están encendidos en un banco.
    fn habilitar_puerto(&mut self, puerto: u8, mascara: u8, banco: u8);

    /// Lo pendiente de su interrupción (o de un sondeo).
    fn atender(&mut self) -> SucesosMaestro;

    /// Deja o no que sus sucesos interrumpan.
    fn habilitar_interrupciones(&mut self, si: bool);

    /// Tras avisar a los periféricos, espera a que el reloj quede detenido.
    fn parar_reloj(&mut self) -> Result<(), Fallo>;

    /// Vuelve a dar reloj. `true` si el bus perdió su estado y hay que enumerar otra vez.
    fn reanudar_reloj(&mut self) -> Result<bool, Fallo>;
}

/// Filas de trama que admite la especificación, por su índice de registro.
pub const FILAS: [u32; 24] = [
    48, 50, 60, 64, 75, 80, 125, 147, 96, 100, 120, 128, 150, 160, 250, 0, 192, 200, 240, 256, 72, 144, 90, 180,
];

/// El valor de `SCP_FrameCtrl` (y del registro equivalente de un maestro) para
/// una forma de trama: índice de filas en los bits 7:3 y de columnas en 2:0.
pub fn forma_codificada(filas: u32, columnas: u32) -> Option<u8> {
    let f = FILAS.iter().position(|&x| x == filas && x != 0)?;
    if !(2..=16).contains(&columnas) || columnas % 2 != 0 {
        return None;
    }
    Some(((f as u8) << 3) | (columnas / 2 - 1) as u8)
}
