//! SMBus visto como `BusI2c`: cada transacción de tramos se traduce a una
//! operación del protocolo, y antes de hacerla se aplica la protección de las
//! memorias SPD y de los reguladores de voltaje.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::{Causa, Fallo};

/// Bytes de datos de un bloque de SMBus.
pub const BLOQUE: usize = 32;

/// Una operación de SMBus.
pub enum Operacion {
    /// Solo la dirección, con el bit de escritura.
    Rapida,
    EnviarByte(u8),
    RecibirByte,
    EscribirByte(u8, u8),
    EscribirPalabra(u8, u16),
    /// Bloque de SMBus: el controlador manda la cuenta.
    EscribirBloque(u8, Vec<u8>),
    /// Bytes seguidos tras el comando, sin cuenta (I²C).
    EscribirI2c(u8, Vec<u8>),
    LeerByte(u8),
    LeerPalabra(u8),
    /// Bloque de SMBus: responde la cuenta y detrás los datos.
    LeerBloque(u8),
    /// `n` bytes seguidos tras el comando, sin cuenta (I²C).
    LeerI2c(u8, usize),
}

impl Operacion {
    pub fn modifica(&self) -> bool {
        matches!(
            self,
            Operacion::Rapida
                | Operacion::EnviarByte(_)
                | Operacion::EscribirByte(..)
                | Operacion::EscribirPalabra(..)
                | Operacion::EscribirBloque(..)
                | Operacion::EscribirI2c(..)
        )
    }
}

/// Qué se puede escribir en un bus del chipset.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Proteccion {
    /// Nada: en este bus están las memorias SPD y los reguladores de voltaje, y
    /// la dirección de un regulador la elige cada placa.
    SoloLectura,
    /// Todo menos las direcciones de los módulos de memoria: sensor de
    /// temperatura, protección y página del SPD, PMIC de DDR5 y SPD.
    Memorias,
}

impl Proteccion {
    fn se_escribe(self, direccion: u16) -> bool {
        match self {
            Proteccion::SoloLectura => false,
            Proteccion::Memorias => !matches!(direccion, 0x18..=0x1f | 0x30..=0x37 | 0x48..=0x5f),
        }
    }

    fn permite(self, direccion: u16, operacion: &Operacion) -> Result<(), Fallo> {
        if operacion.modifica() && !self.se_escribe(direccion) {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("no se escribe en la dirección {:#04x} de este SMBus: ahí puede haber memoria SPD o un regulador de voltaje", direccion),
            ));
        }
        Ok(())
    }
}

/// El hardware de un controlador SMBus.
pub trait Anfitrion: Send {
    /// Hace la operación; en las lecturas deja los datos en `leido` (en un
    /// bloque, sin la cuenta).
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo>;
    /// Como `ejecutar`, con el PEC que pone y comprueba el hardware.
    fn ejecutar_con_pec(&mut self, _direccion: u8, _operacion: &Operacion, _leido: &mut Vec<u8>, _plazo_ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("PEC en este controlador SMBus"))
    }
    /// Aborta lo que haya y limpia el estado.
    fn recuperar(&mut self) -> Result<(), Fallo>;
    /// Si sabe hacer lecturas y escrituras de I²C sin cuenta.
    fn hace_i2c(&self) -> bool {
        false
    }
}

/// Un SMBus ofrecido como bus.
pub struct BusSmbus<A> {
    nombre: String,
    proteccion: Proteccion,
    hace_i2c: bool,
    pub anfitrion: Mutex<A>,
    pub estado: alloc::sync::Arc<crate::Estado>,
}

impl<A: Anfitrion> BusSmbus<A> {
    pub fn nuevo(nombre: String, proteccion: Proteccion, anfitrion: A, estado: alloc::sync::Arc<crate::Estado>) -> BusSmbus<A> {
        BusSmbus { nombre, proteccion, hace_i2c: anfitrion.hace_i2c(), anfitrion: Mutex::new(anfitrion), estado }
    }

    fn traducir(&self, tramos: &[Tramo<'_>]) -> Result<Operacion, Fallo> {
        let no = |que: &str| Fallo::nuevo(Causa::NoSoportado, format!("SMBus: {}", que));
        match tramos {
            [Tramo::Escribir(d)] => match d {
                [] => Ok(Operacion::Rapida),
                [c] => Ok(Operacion::EnviarByte(*c)),
                [c, v] => Ok(Operacion::EscribirByte(*c, *v)),
                [c, a, b] => Ok(Operacion::EscribirPalabra(*c, u16::from_le_bytes([*a, *b]))),
                [c, n, resto @ ..] if usize::from(*n) == resto.len() && resto.len() <= BLOQUE => {
                    Ok(Operacion::EscribirBloque(*c, resto.to_vec()))
                }
                [c, resto @ ..] if self.hace_i2c && resto.len() <= BLOQUE => Ok(Operacion::EscribirI2c(*c, resto.to_vec())),
                _ => Err(no("esa escritura no es una operación del protocolo")),
            },
            [Tramo::Leer(d)] if d.len() == 1 => Ok(Operacion::RecibirByte),
            [Tramo::Escribir(c), Tramo::Leer(d)] if c.len() == 1 => {
                let comando = c.first().copied().unwrap_or(0);
                match d.len() {
                    1 => Ok(Operacion::LeerByte(comando)),
                    2 => Ok(Operacion::LeerPalabra(comando)),
                    n if n == BLOQUE + 1 => Ok(Operacion::LeerBloque(comando)),
                    n if n >= 3 && n <= BLOQUE && self.hace_i2c => Ok(Operacion::LeerI2c(comando, n)),
                    _ => Err(no("ese largo de lectura no es una operación del protocolo")),
                }
            }
            _ => Err(no("esa combinación de tramos no es una operación del protocolo")),
        }
    }

    fn hacer(&self, direccion: u16, tramos: &mut [Tramo<'_>], con_pec: bool, plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if direccion > 0x7f {
            return Err(Fallo::nuevo(Causa::NoSoportado, "SMBus no tiene direcciones de 10 bits"));
        }
        let operacion = self.traducir(tramos)?;
        self.proteccion.permite(direccion, &operacion)?;
        let mut leido = Vec::new();
        let hecho = {
            let mut anfitrion = self.anfitrion.tomar();
            if con_pec {
                anfitrion.ejecutar_con_pec(direccion as u8, &operacion, &mut leido, plazo_ms)
            } else {
                anfitrion.ejecutar(direccion as u8, &operacion, &mut leido, plazo_ms)
            }
        };
        hecho.map_err(|f| f.en(&format!("{}: dirección {:#04x}", self.nombre, direccion)))?;
        for tramo in tramos {
            let Tramo::Leer(destino) = tramo else { continue };
            if let Operacion::LeerBloque(_) = operacion {
                destino.fill(0);
                if let Some(primero) = destino.first_mut() {
                    *primero = leido.len().min(BLOQUE) as u8;
                }
                for (d, o) in destino.iter_mut().skip(1).zip(leido.iter()) {
                    *d = *o;
                }
            } else {
                if leido.len() < destino.len() {
                    return Err(Fallo::protocolo(format!("llegaron {} de {} bytes", leido.len(), destino.len())));
                }
                for (d, o) in destino.iter_mut().zip(leido.iter()) {
                    *d = *o;
                }
            }
        }
        Ok(())
    }
}

impl<A: Anfitrion> BusI2c for BusSmbus<A> {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        100_000
    }

    fn se_escribe(&self, direccion: u16) -> bool {
        self.proteccion.se_escribe(direccion)
    }

    fn tramo_maximo(&self) -> usize {
        BLOQUE
    }

    fn transferir(&self, direccion: u16, diez_bits: bool, _velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        if diez_bits {
            return Err(Fallo::nuevo(Causa::NoSoportado, "SMBus no tiene direcciones de 10 bits"));
        }
        self.hacer(direccion, tramos, false, plazo_ms)
    }

    fn transferir_con_pec(&self, direccion: u16, _velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.hacer(direccion, tramos, true, plazo_ms)
    }

    fn recuperar(&self) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        self.anfitrion.tomar().recuperar()
    }
}
