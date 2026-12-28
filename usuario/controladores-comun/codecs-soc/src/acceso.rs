//! Los registros de un códec, cuelgue de donde cuelgue: I²C, SPI o SoundWire,
//! con el ancho de dirección y de valor de cada chip, sus páginas y, en los que
//! no se dejan leer, una copia de lo escrito.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use controlador::buses::i2c::{AparatoI2c, Tramo as TramoI2c};
use controlador::buses::spi::{AparatoSpi, Tramo as TramoSpi};
use controlador::familias::sonido::AparatoSoundWire;
use controlador::{Con, Fallo, espera};

const PLAZO_MS: u32 = 200;

/// Por dónde se llega al chip.
pub enum Via {
    I2c(Box<dyn AparatoI2c>),
    Spi(Box<dyn AparatoSpi>),
    Sdw(Box<dyn AparatoSoundWire>),
}

/// Cómo se reparten las direcciones largas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paginas {
    No,
    /// El registro 0 elige la página: la dirección es `página << 8 | registro`.
    Pagina,
    /// Página en el registro 0 y libro en el 0x7f de la página 0:
    /// `libro << 16 | página << 8 | registro` (Texas Instruments).
    LibroPagina,
}

/// Cómo se llega a los registros de un chip por SoundWire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoSdw {
    /// Cada byte del valor en su dirección.
    Directo,
    /// La lectura puede llegar tarde y hay que preguntar (Cirrus CS42L42).
    Diferido,
    /// Por una ventana de registros: orden, dirección y dato (Realtek RT5682).
    Ventana,
}

/// La forma de los registros de un chip.
#[derive(Clone, Copy, Debug)]
pub struct Forma {
    /// Bytes de la dirección (I²C y SPI, big-endian). SoundWire usa 32 bits.
    pub direccion: u8,
    /// Bytes del valor: 1, 2 o 4.
    pub valor: u8,
    pub paginas: Paginas,
    /// En SoundWire, lo que se suma a la dirección.
    pub base_sdw: u32,
    pub sdw: ModoSdw,
}

impl Forma {
    pub const fn de(direccion: u8, valor: u8) -> Forma {
        Forma { direccion, valor, paginas: Paginas::No, base_sdw: 0, sdw: ModoSdw::Directo }
    }
}

/// Espera a que el estado de acceso (registro 0xd0) diga `mascara == valor`.
fn diferido_libre(a: &dyn AparatoSoundWire, mascara: u8, valor: u8) -> Result<u8, Fallo> {
    let mut ultimo = Ok(0);
    let listo = espera::hasta(10_000, || {
        ultimo = a.leer(0xd0);
        matches!(ultimo, Ok(v) if v & mascara == valor)
    });
    match (listo, ultimo) {
        (true, Ok(v)) => Ok(v),
        (_, Err(f)) => Err(f),
        (false, Ok(_)) => Err(Fallo::plazo("el acceso a registros del códec no termina")),
    }
}

/// Una lectura que puede tardar: si llegó tarde, el dato queda en 0xd8.
fn leer_diferido(a: &dyn AparatoSoundWire, registro: u32) -> Result<u8, Fallo> {
    diferido_libre(a, 0x04, 0)?;
    let directo = a.leer(registro)?;
    if a.leer(0xd0)? & 0x08 == 0 {
        return Ok(directo);
    }
    diferido_libre(a, 0x01, 0x01)?;
    a.leer(0xd8)
}

/// Un registro de 16 bits por la ventana: la orden en 0x3008, la dirección en
/// 0x3001/0x3000 y el dato en 0x3005/0x3004, con la parte alta primero.
fn ventana(a: &dyn AparatoSoundWire, registro: u32, escribe: Option<&[u8]>, destino: &mut [u8]) -> Result<(), Fallo> {
    a.escribir(0x3008, u8::from(escribe.is_some()))?;
    a.escribir(0x3001, (registro >> 8) as u8)?;
    a.escribir(0x3000, registro as u8)?;
    match escribe {
        Some(d) => {
            a.escribir(0x3005, d.first().copied().unwrap_or(0))?;
            a.escribir(0x3004, d.get(1).copied().unwrap_or(0))
        }
        None => {
            for (x, r) in destino.iter_mut().zip([0x3005, 0x3004]) {
                *x = a.leer(r)?;
            }
            Ok(())
        }
    }
}

pub struct Acceso {
    via: Via,
    forma: Forma,
    pagina: Cell<u32>,
    /// Lo escrito, para los chips que no se leen.
    sombra: Option<RefCell<BTreeMap<u32, u32>>>,
    /// El byte 0x20 de las órdenes de 7 bits y valor de 9 (WM8960).
    nueve_bits: bool,
}

const SIN_PAGINA: u32 = u32::MAX;

impl Acceso {
    pub fn nuevo(via: Via, forma: Forma) -> Acceso {
        Acceso { via, forma, pagina: Cell::new(SIN_PAGINA), sombra: None, nueve_bits: false }
    }

    /// Para los chips de dirección de 7 bits y valor de 9 que no se leen: las
    /// lecturas salen de la copia, que empieza en los valores de reinicio.
    pub fn nueve_bits(via: Via, reinicio: &[(u32, u32)]) -> Acceso {
        let mut a = Acceso::nuevo(via, Forma::de(1, 2));
        a.sombra = Some(RefCell::new(reinicio.iter().copied().collect()));
        a.nueve_bits = true;
        a
    }

    pub fn soundwire(&self) -> Option<&dyn AparatoSoundWire> {
        match &self.via {
            Via::Sdw(a) => Some(a.as_ref()),
            _ => None,
        }
    }

    pub fn i2c(&self) -> Option<&dyn AparatoI2c> {
        match &self.via {
            Via::I2c(a) => Some(a.as_ref()),
            _ => None,
        }
    }

    pub fn spi(&self) -> Option<&dyn AparatoSpi> {
        match &self.via {
            Via::Spi(a) => Some(a.as_ref()),
            _ => None,
        }
    }

    /// Devuelve la copia a los valores de reinicio, tras reiniciar el chip.
    pub fn copia_de_reinicio(&self, reinicio: &[(u32, u32)]) {
        if let Some(s) = &self.sombra {
            *s.borrow_mut() = reinicio.iter().copied().collect();
        }
    }

    /// Olvida la página elegida (el chip se reinició o perdió la energía).
    pub fn olvidar(&self) {
        self.pagina.set(SIN_PAGINA);
    }

    pub fn por_donde(&self) -> String {
        match &self.via {
            Via::I2c(a) => format!("I²C dirección {:#04x}, {} Hz", a.direccion(), a.velocidad()),
            Via::Spi(_) => String::from("SPI"),
            Via::Sdw(a) => format!("SoundWire {:04x}:{:04x} (único {})", a.fabricante(), a.pieza(), a.unico()),
        }
    }

    // --- Bajo nivel ------------------------------------------------------------------------------

    fn cruda_escribir(&self, registro: u32, datos: &[u8]) -> Result<(), Fallo> {
        let largo_dir = usize::from(self.forma.direccion).clamp(1, 4);
        match &self.via {
            Via::I2c(a) => {
                let mut b = Vec::with_capacity(largo_dir + datos.len());
                b.extend_from_slice(&registro.to_be_bytes()[4 - largo_dir..]);
                b.extend_from_slice(datos);
                a.escribir(&b, PLAZO_MS)
            }
            Via::Spi(a) => {
                let mut b = Vec::with_capacity(largo_dir + 2 + datos.len());
                b.extend_from_slice(&registro.to_be_bytes()[4 - largo_dir..]);
                // Los chips de 32 bits llevan 16 bits de relleno.
                if largo_dir == 4 {
                    b.extend_from_slice(&[0, 0]);
                }
                b.extend_from_slice(datos);
                a.transferir(&mut [TramoSpi::Escribir(&b)], PLAZO_MS)
            }
            Via::Sdw(a) => match self.forma.sdw {
                ModoSdw::Ventana => ventana(a.as_ref(), registro, Some(datos), &mut []),
                modo => {
                    for (i, &d) in datos.iter().enumerate() {
                        if modo == ModoSdw::Diferido {
                            diferido_libre(a.as_ref(), 0x04, 0)?;
                        }
                        a.escribir(self.forma.base_sdw.wrapping_add(registro).wrapping_add(i as u32), d)?;
                    }
                    Ok(())
                }
            },
        }
    }

    fn cruda_leer(&self, registro: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let largo_dir = usize::from(self.forma.direccion).clamp(1, 4);
        match &self.via {
            Via::I2c(a) => {
                let dir = registro.to_be_bytes();
                a.transferir(&mut [TramoI2c::Escribir(&dir[4 - largo_dir..]), TramoI2c::Leer(destino)], PLAZO_MS)
            }
            Via::Spi(a) => {
                let mut b = Vec::with_capacity(largo_dir + 2);
                b.extend_from_slice(&registro.to_be_bytes()[4 - largo_dir..]);
                if let Some(primero) = b.first_mut() {
                    *primero |= 0x80;
                }
                if largo_dir == 4 {
                    b.extend_from_slice(&[0, 0]);
                }
                a.transferir(&mut [TramoSpi::Escribir(&b), TramoSpi::Leer(destino)], PLAZO_MS)
            }
            Via::Sdw(a) => match self.forma.sdw {
                ModoSdw::Ventana => ventana(a.as_ref(), registro, None, destino),
                modo => {
                    for (i, d) in destino.iter_mut().enumerate() {
                        let r = self.forma.base_sdw.wrapping_add(registro).wrapping_add(i as u32);
                        *d = if modo == ModoSdw::Diferido { leer_diferido(a.as_ref(), r)? } else { a.leer(r)? };
                    }
                    Ok(())
                }
            },
        }
    }

    /// Elige la página (y el libro) de un registro y devuelve su dirección corta.
    fn situar(&self, registro: u32) -> Result<u32, Fallo> {
        if self.forma.paginas == Paginas::No {
            return Ok(registro);
        }
        let pagina = registro >> 8;
        if self.pagina.get() != pagina {
            let anterior = self.pagina.get();
            if self.forma.paginas == Paginas::LibroPagina && (anterior == SIN_PAGINA || anterior >> 8 != pagina >> 8) {
                self.cruda_escribir(0, &[0]).con("selector de página")?;
                self.cruda_escribir(0x7f, &[(pagina >> 8) as u8]).con("selector de libro")?;
            }
            self.cruda_escribir(0, &[pagina as u8]).con("selector de página")?;
            self.pagina.set(pagina);
        }
        Ok(registro & 0xff)
    }

    fn a_bytes(&self, valor: u32) -> Vec<u8> {
        let n = usize::from(self.forma.valor).clamp(1, 4);
        match &self.via {
            // En SoundWire los registros de 32 bits van de menor a mayor.
            Via::Sdw(_) if self.forma.sdw != ModoSdw::Ventana => valor.to_le_bytes()[..n].to_vec(),
            _ => valor.to_be_bytes()[4 - n..].to_vec(),
        }
    }

    // --- Lo que usan los chips ---------------------------------------------------------------------

    pub fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        if let Some(s) = &self.sombra {
            return Ok(s.borrow().get(&registro).copied().unwrap_or(0));
        }
        let dir = self.situar(registro)?;
        let n = usize::from(self.forma.valor).clamp(1, 4);
        let mut b = [0u8; 4];
        self.cruda_leer(dir, &mut b[..n]).con(&format!("leer {:#010x}", registro))?;
        Ok(match &self.via {
            Via::Sdw(_) if self.forma.sdw != ModoSdw::Ventana => u32::from_le_bytes(b),
            _ => u32::from_be_bytes(b) >> (8 * (4 - n)),
        })
    }

    pub fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        if let Some(s) = &self.sombra {
            s.borrow_mut().insert(registro, valor);
        }
        if self.nueve_bits {
            // Siete bits de dirección y nueve de valor en dos bytes.
            let dir = ((registro << 1) | ((valor >> 8) & 1)) as u8;
            let Via::I2c(a) = &self.via else {
                return Err(Fallo::no_soportado("un códec de órdenes de 9 bits fuera de I²C"));
            };
            return a.escribir(&[dir, valor as u8], PLAZO_MS).con(&format!("escribir {:#04x}", registro));
        }
        let dir = self.situar(registro)?;
        self.cruda_escribir(dir, &self.a_bytes(valor))
            .con(&format!("escribir {:#010x} = {:#x}", registro, valor))
    }

    /// Un registro de la OTP de Cirrus. Por SoundWire hay que pedirlo y
    /// recogerlo aparte.
    pub(crate) fn leer_otp(&self, registro: u32) -> Result<u32, Fallo> {
        let Some(a) = self.soundwire() else { return self.leer(registro) };
        diferido_libre(a, 0x04, 0)?;
        a.leer(self.forma.base_sdw.wrapping_add(registro))?;
        diferido_libre(a, 0x01, 0x01)?;
        let mut b = [0u8; 4];
        for (r, x) in (0xd8u32..).zip(b.iter_mut()) {
            *x = a.leer(r)?;
        }
        Ok(u32::from_le_bytes(b))
    }

    /// Cambia los bits de `mascara`.
    pub fn cambiar(&self, registro: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
        let v = self.leer(registro)?;
        let nuevo = (v & !mascara) | (valor & mascara);
        if nuevo != v || self.sombra.is_some() {
            self.escribir(registro, nuevo)?;
        }
        Ok(())
    }

    /// Escribe una tanda de `(registro, valor)`.
    pub fn tanda(&self, pares: &[(u32, u32)]) -> Result<(), Fallo> {
        for &(r, v) in pares {
            self.escribir(r, v)?;
        }
        Ok(())
    }

    /// Escribe bytes seguidos desde un registro, para subir firmware.
    pub fn escribir_bloque(&self, registro: u32, datos: &[u8]) -> Result<(), Fallo> {
        let dir = self.situar(registro)?;
        match &self.via {
            // El firmware viene big-endian: en SoundWire cada palabra va al revés.
            Via::Sdw(_) if self.forma.valor == 4 => {
                let mut v = vec![0u8; datos.len()];
                for (d, f) in v.chunks_mut(4).zip(datos.chunks(4)) {
                    for (i, x) in f.iter().rev().enumerate() {
                        if let Some(p) = d.get_mut(i) {
                            *p = *x;
                        }
                    }
                }
                self.cruda_escribir(dir, &v)
            }
            _ => self.cruda_escribir(dir, datos),
        }
        .con(&format!("escribir {} bytes en {:#010x}", datos.len(), registro))
    }

    /// Espera a que `registro & mascara == valor`.
    pub fn hasta(&self, que: &str, registro: u32, mascara: u32, valor: u32, plazo_ms: u64) -> Result<u32, Fallo> {
        let mut ultimo = Ok(0);
        let listo = espera::hasta(plazo_ms.saturating_mul(1000), || {
            ultimo = self.leer(registro);
            matches!(ultimo, Ok(v) if v & mascara == valor)
        });
        match (listo, ultimo) {
            (true, Ok(v)) => Ok(v),
            (_, Err(f)) => Err(f),
            (false, Ok(v)) => Err(Fallo::plazo(&format!(
                "{} ({:#010x} = {:#010x}, se esperaba {:#x} en {:#x})",
                que, registro, v, valor, mascara
            ))),
        }
    }
}
