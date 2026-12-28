//! Una función de una tarjeta SDIO.

use alloc::boxed::Box;

use crate::avisos::Avisos;
use crate::fallo::Fallo;

/// La función que se le entregó al controlador y la 0, común de la tarjeta.
/// Las direcciones son de 17 bits.
pub trait AparatoSdio: Send {
    fn fabricante(&self) -> u16;
    fn aparato(&self) -> u16;
    /// Clase de la función (código de interfaz estándar SDIO).
    fn clase(&self) -> u8;
    /// Número de la función, de 1 a 7.
    fn funcion(&self) -> u8;

    /// Otra función de la misma tarjeta, para el chip que reparte su trabajo en
    /// varias (un plano de fondo por una y los datos por otra). Se la queda el
    /// mismo controlador; sus avisos y su tamaño de bloque son suyos.
    fn hermana(&self, numero: u8) -> Result<Box<dyn AparatoSdio>, Fallo> {
        Err(Fallo::no_soportado(&alloc::format!("este anfitrión SDIO no entrega la función {numero} de la tarjeta")))
    }

    /// Enciende la función y espera a que esté lista.
    fn habilitar(&self, plazo_ms: u32) -> Result<(), Fallo>;
    fn deshabilitar(&self) -> Result<(), Fallo>;
    fn bloque_maximo(&self) -> u16;
    fn fijar_bloque(&self, bytes: u16) -> Result<(), Fallo>;

    /// Un byte de esta función (CMD52).
    fn leer8(&self, direccion: u32) -> Result<u8, Fallo>;
    fn escribir8(&self, direccion: u32, valor: u8) -> Result<(), Fallo>;
    /// Un byte de la función 0.
    fn leer8_comun(&self, direccion: u32) -> Result<u8, Fallo>;
    fn escribir8_comun(&self, direccion: u32, valor: u8) -> Result<(), Fallo>;
    /// Varios bytes (CMD53), por bloques lo que se pueda. Con `fija`, todos en la
    /// misma dirección (una cola); si no, en direcciones seguidas.
    fn leer(&self, direccion: u32, destino: &mut [u8], fija: bool) -> Result<(), Fallo>;
    fn escribir(&self, direccion: u32, datos: &[u8], fija: bool) -> Result<(), Fallo>;

    /// La interrupción de la función llega como el aviso `aviso`; vuelve a
    /// dispararse tras `confirmar_interrupcion`.
    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    fn confirmar_interrupcion(&self) -> Result<(), Fallo>;

    /// Con `true`, la tarjeta sigue con corriente al suspender.
    fn mantener_encendida(&self, si: bool) -> Result<(), Fallo>;
    /// Apaga y vuelve a identificar la tarjeta entera.
    fn reiniciar(&self) -> Result<(), Fallo>;
    fn ausente(&self) -> bool;
}
