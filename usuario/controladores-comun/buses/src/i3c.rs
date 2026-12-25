//! I3C visto como `BusI2c`: el bus reparte direcciones dinámicas al arrancar
//! (`ENTDAA`); una dirección repartida se habla en I3C SDR y cualquier otra se
//! toma por un aparato I²C antiguo del mismo bus (modo mixto). La familia no
//! tiene trait propio de I3C: las interrupciones en banda se rechazan y no se
//! usa HDR-DDR.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::{Causa, Fallo};

use crate::Estado;
use crate::espera::Plazo;

/// Dirección dinámica del propio maestro.
pub const DIRECCION_MAESTRO: u8 = 0x08;
/// `ENEC`/`DISEC` y el reparto de direcciones, para todos.
pub const CCC_DISEC: u8 = 0x01;
pub const CCC_RSTDAA: u8 = 0x06;
pub const CCC_ENTDAA: u8 = 0x07;
/// Lo que se apaga con `DISEC`: interrupciones, cambio de maestro y conexión.
pub const DISEC_TODO: u8 = 0x0b;

/// La dirección dinámica del aparato `n`, sin las reservadas por I3C.
pub fn direccion_dinamica(n: usize) -> Option<u8> {
    (DIRECCION_MAESTRO + 1..0x78).filter(|d| !matches!(d, 0x3e | 0x5e | 0x6e | 0x76)).nth(n)
}

/// El bit que acompaña a una dirección dinámica para que la paridad sea impar.
pub fn paridad(direccion: u8) -> bool {
    direccion.count_ones() % 2 == 0
}

/// Lo que se sabe de un aparato al que se le dio dirección.
pub struct Aparato {
    pub direccion: u8,
    /// Identificador de 48 bits y registros BCR y DCR, si el chip los da.
    pub identidad: Option<(u64, u8, u8)>,
}

#[derive(Clone, Copy)]
pub enum Destino {
    /// El aparato I3C de este índice.
    I3c(usize),
    /// Una dirección I²C.
    I2c(u8),
}

/// El hardware de un controlador I3C.
pub trait Maestro: Send {
    /// Bytes que caben en un tramo.
    fn tramo_maximo(&self) -> usize;
    /// Tramos encadenados con reinicio que caben en una transacción.
    fn tramos_maximos(&self) -> usize;
    /// Reinicia el controlador, enciende el bus y reparte direcciones.
    fn iniciar(&mut self) -> Result<Vec<Aparato>, Fallo>;
    fn transferir(&mut self, destino: Destino, velocidad: u32, tramos: &mut [Tramo<'_>], plazo: &Plazo) -> Result<(), Fallo>;
    fn apagar(&mut self);
}

pub struct BusI3c<M: Maestro> {
    nombre: String,
    pub maestro: Mutex<M>,
    aparatos: Mutex<Vec<Aparato>>,
    tramo_maximo: usize,
    pub estado: Arc<Estado>,
}

impl<M: Maestro> BusI3c<M> {
    pub fn nuevo(nombre: String, mut maestro: M, estado: Arc<Estado>) -> Result<BusI3c<M>, Fallo> {
        let aparatos = maestro.iniciar()?;
        for a in &aparatos {
            estado.anotar(describir_aparato(a));
        }
        let tramo_maximo = maestro.tramo_maximo();
        Ok(BusI3c { nombre, maestro: Mutex::new(maestro), aparatos: Mutex::new(aparatos), tramo_maximo, estado })
    }

    /// Vuelve a repartir direcciones (al despertar o para recuperar el bus).
    pub fn reiniciar(&self) -> Result<usize, Fallo> {
        let nuevos = self.maestro.tomar().iniciar()?;
        let cuantos = nuevos.len();
        *self.aparatos.tomar() = nuevos;
        Ok(cuantos)
    }

    pub fn describir(&self) -> String {
        let mut texto = format!("{}: I3C", self.nombre);
        for a in self.aparatos.tomar().iter() {
            texto.push('\n');
            texto.push_str(&describir_aparato(a));
        }
        texto
    }
}

fn describir_aparato(a: &Aparato) -> String {
    match a.identidad {
        Some((pid, bcr, dcr)) => format!("I3C en {:#04x}: PID {:012x}, BCR {:#04x}, DCR {:#04x}", a.direccion, pid, bcr, dcr),
        None => format!("I3C en {:#04x}", a.direccion),
    }
}

impl<M: Maestro> BusI2c for BusI3c<M> {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        1_000_000
    }

    fn tramo_maximo(&self) -> usize {
        self.tramo_maximo
    }

    fn transferir(&self, direccion: u16, diez_bits: bool, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if diez_bits || direccion > 0x7f {
            return Err(Fallo::no_soportado("direcciones de 10 bits en un bus I3C"));
        }
        let direccion = direccion as u8;
        let destino = match self.aparatos.tomar().iter().position(|a| a.direccion == direccion) {
            Some(n) => Destino::I3c(n),
            None => Destino::I2c(direccion),
        };
        let mut maestro = self.maestro.tomar();
        let cabe = tramos.len() <= maestro.tramos_maximos()
            && tramos.iter().all(|t| {
                let n = match t {
                    Tramo::Escribir(d) => d.len(),
                    Tramo::Leer(d) => d.len(),
                };
                n > 0 && n <= self.tramo_maximo
            });
        if !cabe {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("caben {} tramos de 1 a {} bytes", maestro.tramos_maximos(), self.tramo_maximo),
            ));
        }
        maestro
            .transferir(destino, velocidad, tramos, &Plazo::ms(plazo_ms))
            .map_err(|f| f.en(&format!("{}: dirección {:#04x}", self.nombre, direccion)))
    }

    fn recuperar(&self) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        self.reiniciar().map(|_| ())
    }
}
