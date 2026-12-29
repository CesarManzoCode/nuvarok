//! Un aparato descrito por el ACPI.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::manija::Interrupcion;

use crate::avisos::Avisos;
use crate::buses::gpio::{Disparo, LineaGpio, Tiro};
use crate::fallo::{Causa, Fallo};
use crate::pci::{Dma, Registros};

/// Un valor de un método del ACPI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    /// El método no devolvió nada.
    Nada,
    Entero(u64),
    Texto(String),
    Bytes(Vec<u8>),
    Paquete(Vec<Valor>),
    /// Otro objeto, por su ruta.
    Referencia(String),
}

/// Un recurso de `_CRS`. Los que hay que abrir se piden por su posición en la
/// lista a `AparatoAcpi`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recurso {
    Memoria { base: u64, largo: u64, escribible: bool },
    Puertos { base: u16, largo: u16 },
    Interrupcion { numero: u32, disparo: Disparo, compartida: bool, despierta: bool },
    InterrupcionGpio { controlador: String, linea: u32, disparo: Disparo, tiro: Tiro, compartida: bool, despierta: bool },
    Gpio { controlador: String, lineas: Vec<u32>, tiro: Tiro, solo_entrada: bool, solo_salida: bool },
    I2c { bus: String, direccion: u16, diez_bits: bool, velocidad: u32 },
    Spi { bus: String, seleccion: u16, velocidad: u32, polaridad: bool, fase: bool, bits: u8, seleccion_alta: bool },
    Serie { bus: String, baudios: u32, bits: u8, flujo: bool },
    CanalDma { canal: u32, pedido: u32 },
    /// Uno que no se interpreta, con sus bytes.
    Otro(Vec<u8>),
}

/// La puerta de un rango de puertos de E/S.
pub trait PuertosEs: Send {
    fn largo(&self) -> u16;
    fn leer8(&self, d: u16) -> Result<u8, Fallo>;
    fn escribir8(&self, d: u16, valor: u8) -> Result<(), Fallo>;
    fn leer16(&self, d: u16) -> Result<u16, Fallo>;
    fn escribir16(&self, d: u16, valor: u16) -> Result<(), Fallo>;
    fn leer32(&self, d: u16) -> Result<u32, Fallo>;
    fn escribir32(&self, d: u16, valor: u32) -> Result<(), Fallo>;
}

pub trait AparatoAcpi: Send {
    /// `_HID`; vacío si solo tiene `_CID` o `_ADR`.
    fn hid(&self) -> String;
    /// Los `_CID`, del más al menos específico.
    fn cid(&self) -> Vec<String>;
    fn uid(&self) -> String;
    /// Su ruta en el espacio de nombres (`\_SB.PCI0.I2C1.TPD0`).
    fn ruta(&self) -> String;

    /// Le pone estos recursos (`_SRS`) y vuelve a leer los suyos.
    fn asignar(&self, _plantilla: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::nuevo(Causa::NoSoportado, alloc::format!("{}: asignar recursos por este camino", self.ruta())))
    }
    /// Los de `_CRS`.
    fn recursos(&self) -> Result<Vec<Recurso>, Fallo>;
    /// La memoria del recurso `n`: las páginas enteras que lo contienen, así que
    /// empieza en `base & 4095` de ella. Para usarla como registros, `registros`.
    fn memoria(&self, n: usize) -> Result<Memoria, Fallo>;
    /// Los registros del recurso de memoria `n`, desde su primer byte.
    fn registros(&self, n: usize) -> Result<Registros, Fallo> {
        let Some(Recurso::Memoria { base, largo, .. }) = self.recursos()?.into_iter().nth(n) else {
            return Err(Fallo::nuevo(Causa::Argumento, alloc::format!("el recurso {} de {} no es memoria", n, self.ruta())));
        };
        let largo = usize::try_from(largo).map_err(|_| Fallo::protocolo(alloc::format!("un recurso de memoria de {:#x} bytes", largo)))?;
        Registros::desde(self.memoria(n)?, (base & 0xfff) as usize, largo)
    }
    fn puertos(&self, n: usize) -> Result<Box<dyn PuertosEs>, Fallo>;
    fn interrupcion(&self, n: usize) -> Result<Interrupcion, Fallo>;
    /// La línea `linea` del recurso GPIO `n`.
    fn gpio(&self, n: usize, linea: usize) -> Result<Box<dyn LineaGpio>, Fallo>;

    /// Su dominio de DMA, para un aparato que sabe dar `bits` de dirección.
    fn dma(&self, _bits: u32) -> Result<Dma, Fallo> {
        Err(Fallo::no_soportado(&alloc::format!("DMA de {}: quien lo entregó no da su dominio", self.ruta())))
    }

    /// Si existe un método u objeto con ese nombre en este aparato.
    fn tiene(&self, metodo: &str) -> bool;
    /// Cuántos argumentos toma ese método: 0 si es un objeto de datos. `None` si
    /// no existe o quien lo entregó no lo sabe.
    fn argumentos(&self, _metodo: &str) -> Option<usize> {
        None
    }
    /// Evalúa un método u objeto (`_STA`, `_DSM`…) de este aparato, con ruta
    /// relativa a él o absoluta: uno de otro aparato se rechaza.
    fn evaluar(&self, metodo: &str, argumentos: &[Valor]) -> Result<Valor, Fallo>;
    /// Una propiedad de `_DSD` (`compatible`, `touchscreen-size-x`…).
    fn propiedad(&self, nombre: &str) -> Result<Option<Valor>, Fallo>;
    /// Cada `Notify` sobre este aparato llega como el aviso `aviso`, con su
    /// número en los 8 bits bajos de `datos[0]` (lo demás es la ruta).
    fn avisar_notificaciones(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// Lo pasa a D0..D3 (`_PSx` y sus fuentes de energía).
    fn fijar_energia(&self, estado: u8) -> Result<(), Fallo>;
    /// Con `true`, puede despertar al equipo.
    fn despertar(&self, si: bool) -> Result<(), Fallo>;

    /// `_DSM`: `guid` en el orden de bytes del ACPI.
    fn dsm(&self, guid: [u8; 16], revision: u64, funcion: u64, argumento: Valor) -> Result<Valor, Fallo> {
        self.evaluar("_DSM", &[Valor::Bytes(guid.to_vec()), Valor::Entero(revision), Valor::Entero(funcion), argumento])
    }
}
