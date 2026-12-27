//! Lo que viaja entre el servicio de impresión y sus clientes. Cada petición es
//! `[u32 operación][cuerpo]` y cada respuesta `[i32 estado][cuerpo]`: 0, o el
//! opuesto de un `biblioteca::Error` con la explicación en texto.

use alloc::vec::Vec;

pub mod operacion {
    /// Otra conexión: el canal va como manija. Es también lo que manda quien abre
    /// la sesión de un programa; el resto del mensaje no se mira.
    pub const CONECTAR: u32 = 0xffff_0001;
    /// Una orden de texto; se contesta cuando termina.
    pub const ORDEN: u32 = 1;
    /// Más bytes del documento de un trabajo abierto: `[u32 trabajo][bytes]`.
    pub const DATOS: u32 = 2;
    /// El documento está completo y pasa a la cola: `[u32 trabajo]`.
    pub const FIN: u32 = 3;
    /// Un trozo de una página escaneada: `[u32 escaneo][u32 página][u64 desde]`.
    /// Una respuesta vacía dice que no hay más bytes.
    pub const LEER: u32 = 4;
    /// Dónde guardar lo que se recuerda: una conexión con `archivos` como manija.
    /// Solo lo da quien arrancó el servicio o quien él une; cuenta la primera vez.
    pub const ALMACEN: u32 = 5;
    /// Una conexión con `buses` como manija, para las impresoras de puerto
    /// paralelo. Mismas reglas que `ALMACEN`.
    pub const BUSES: u32 = 6;
}

/// Lo más que lleva una petición o una respuesta, sin su cabecera.
pub const MAX_CUERPO: usize = 16 * 1024 - 16;

/// Un mensaje: cuatro bytes de cabecera y el cuerpo.
pub fn armar(cabecera: u32, cuerpo: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(cuerpo.len().saturating_add(4));
    m.extend_from_slice(&cabecera.to_le_bytes());
    m.extend_from_slice(cuerpo);
    m
}

pub fn partir(mensaje: &[u8]) -> Option<(u32, &[u8])> {
    let (cabecera, cuerpo) = mensaje.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*cabecera), cuerpo))
}

/// El `u32` del principio de un cuerpo y lo que sigue.
pub fn numero(cuerpo: &[u8]) -> Option<(u32, &[u8])> {
    partir(cuerpo)
}
