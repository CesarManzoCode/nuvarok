//! La interfaz FIFO (TIS) del TPM (TCG PC Client Platform TPM Profile): los
//! mismos registros por memoria, por SPI o por I²C, y sobre ellos el envío de una
//! orden y la lectura de su respuesta.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo as TramoI2c};
use controlador::buses::spi::{AparatoSpi, Tramo as TramoSpi};
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

use crate::{CABECERA, MAXIMO};

/// Registros, con los desplazamientos de la interfaz por memoria.
pub const ACCESO: u16 = 0x000;
pub const ESTADO: u16 = 0x018;
pub const DATOS: u16 = 0x024;
pub const DID_VID: u16 = 0xf00;
pub const RID: u16 = 0xf04;

const ACCESO_VALIDO: u8 = 0x80;
const ACCESO_ACTIVA: u8 = 0x20;
const ACCESO_PEDIR: u8 = 0x02;
/// Escrito: suelta la localidad.
const ACCESO_SOLTAR: u8 = 0x20;

const VALIDO: u8 = 0x80;
const LISTO: u8 = 0x40;
const IR: u8 = 0x20;
const HAY_DATOS: u8 = 0x10;
const ESPERA_MAS: u8 = 0x08;
const REPETIR: u8 = 0x02;
/// Bits del estado que siempre se leen en cero.
const EN_CERO: u8 = 0x23;

/// Plazos de la interfaz, los más largos de 1.2 y 2.0 (ms).
const PLAZO_A: u64 = 750;
const PLAZO_B: u64 = 4000;
const PLAZO_C: u64 = 750;
const INTENTOS: u32 = 3;

/// Cómo se llega a los registros. Un fallo `Lleno` es un traslado que el TPM no
/// aceptó todavía: se repite.
pub trait Registro: Send {
    fn leer(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo>;
    fn escribir(&self, registro: u16, datos: &[u8]) -> Result<(), Fallo>;
}

// --- Por memoria --------------------------------------------------------------------------------

/// La localidad 0: una página desde `0xFED40000`.
pub struct PorMemoria(pub Registros);

impl Registro for PorMemoria {
    fn leer(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        let r = usize::from(registro);
        if destino.len() == 4 && registro != DATOS {
            destino.copy_from_slice(&self.0.leer32(r).to_le_bytes());
        } else {
            // La cola se lee y se escribe siempre en la misma dirección.
            for b in destino {
                *b = self.0.leer8(r);
            }
        }
        Ok(())
    }

    fn escribir(&self, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        for b in datos {
            self.0.escribir8(usize::from(registro), *b);
        }
        Ok(())
    }
}

// --- Por SPI --------------------------------------------------------------------------------------

/// Bytes de un traslado como mucho.
const TRASLADO_SPI: usize = 64;
const REPETICIONES_SPI: u32 = 50;

/// Cada traslado es una transacción: cabecera (lectura y largo, `0xD4` y la
/// dirección) y datos. El TPM pide esperar dejando en cero el bit 0 del último
/// byte que devuelve con la cabecera; como el bus no permite sostener la
/// selección entre transacciones, entonces se repite entera.
pub struct PorSpi(pub Box<dyn AparatoSpi>);

impl PorSpi {
    fn traslado(&self, registro: u16, leer: Option<&mut [u8]>, escribir: &[u8]) -> Result<(), Fallo> {
        let n = leer.as_ref().map_or(escribir.len(), |l| l.len());
        let [alto, bajo] = registro.to_be_bytes();
        let cabecera = [if leer.is_some() { 0x80 } else { 0 } | (n.saturating_sub(1) as u8), 0xd4, alto, bajo];
        let mut eco = [0u8; 4];
        let datos = match leer {
            Some(l) => TramoSpi::Leer(l),
            None => TramoSpi::Escribir(escribir),
        };
        self.0.transferir(&mut [TramoSpi::Ambos(&cabecera, &mut eco), datos], PLAZO_A as u32)?;
        if eco[3] & 1 == 0 {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el TPM por SPI pide esperar en el registro {:#x}", registro)));
        }
        Ok(())
    }

    /// Los registros que no son la cola se pueden repetir sin perder nada.
    fn repetir(&self, registro: u16, mut paso: impl FnMut() -> Result<(), Fallo>) -> Result<(), Fallo> {
        let mut veces = 0;
        loop {
            let r = paso();
            match &r {
                Err(f) if f.causa == Causa::Lleno && registro != DATOS && veces < REPETICIONES_SPI => {
                    veces += 1;
                    espera::pausa_us(100);
                }
                _ => return r,
            }
        }
    }

    fn trozo(&self) -> usize {
        self.0.maximo().saturating_sub(4).clamp(1, TRASLADO_SPI)
    }
}

impl Registro for PorSpi {
    fn leer(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        for trozo in destino.chunks_mut(self.trozo()) {
            self.repetir(registro, || self.traslado(registro, Some(&mut *trozo), &[]))?;
        }
        Ok(())
    }

    fn escribir(&self, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        for trozo in datos.chunks(self.trozo()) {
            self.repetir(registro, || self.traslado(registro, None, trozo))?;
        }
        Ok(())
    }
}

// --- Por I²C --------------------------------------------------------------------------------------

/// En I²C los registros tienen otras direcciones de un byte.
const I2C_LOCALIDAD: u8 = 0x00;
const I2C_ACCESO: u8 = 0x04;
const I2C_CAPACIDAD: u8 = 0x30;
const I2C_CON_SUMA: u8 = 0x40;
const I2C_DID_VID: u8 = 0x48;
const I2C_RID: u8 = 0x4c;
/// Bytes de un mensaje como mucho, con el del registro al escribir.
const MENSAJE_I2C: usize = 32;
const REPETICIONES_I2C: u32 = 50;
/// La guarda hasta que el TPM diga la suya.
const GUARDA_US: u64 = 250;
const PLAZO_I2C: u32 = 100;

pub struct PorI2c {
    bus: Box<dyn AparatoI2c>,
    /// Lo que hay que esperar tras cada mensaje.
    guarda_us: u64,
}

impl PorI2c {
    /// Toma la localidad 0, sin sumas de control, y lee la guarda que pide.
    pub fn nuevo(bus: Box<dyn AparatoI2c>) -> Result<PorI2c, Fallo> {
        let mut p = PorI2c { bus, guarda_us: GUARDA_US };
        let mut c = [0u8; 4];
        p.leer_en(I2C_CAPACIDAD, &mut c)?;
        let c = u32::from_le_bytes(c);
        // El bit alto siempre es cero.
        if c & 0x8000_0000 != 0 {
            return Err(Fallo::protocolo(format!("la capacidad de la interfaz I²C del TPM vale {:#010x}", c)));
        }
        // Guardas entre lecturas y escrituras, y su mínimo en µs.
        p.guarda_us = if c & 0x001e_0000 == 0 { 0 } else { u64::from((c & 0x0001_fe00) >> 9) };
        p.mandar(&[I2C_LOCALIDAD, 0])?;
        p.mandar(&[I2C_CON_SUMA, 0])?;
        Ok(p)
    }

    /// Un mensaje, repetido mientras el TPM no lo admita.
    fn con_reintento(&self, mut paso: impl FnMut() -> Result<(), Fallo>) -> Result<(), Fallo> {
        let mut veces = 0;
        loop {
            match paso() {
                Ok(()) => {
                    espera::pausa_us(self.guarda_us);
                    return Ok(());
                }
                Err(_) if veces < REPETICIONES_I2C => {
                    veces += 1;
                    espera::pausa_us(GUARDA_US);
                }
                Err(f) => return Err(f),
            }
        }
    }

    fn mandar(&self, datos: &[u8]) -> Result<(), Fallo> {
        self.con_reintento(|| self.bus.escribir(datos, PLAZO_I2C))
    }

    fn leer_en(&self, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        for trozo in destino.chunks_mut(MENSAJE_I2C) {
            self.mandar(&[registro])?;
            self.con_reintento(|| self.bus.transferir(&mut [TramoI2c::Leer(&mut *trozo)], PLAZO_I2C))?;
        }
        Ok(())
    }

    fn direccion(registro: u16) -> u8 {
        match registro {
            ACCESO => I2C_ACCESO,
            DID_VID => I2C_DID_VID,
            RID => I2C_RID,
            r => r as u8,
        }
    }
}

impl Registro for PorI2c {
    fn leer(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.leer_en(Self::direccion(registro), destino)
    }

    fn escribir(&self, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        let mut mensaje = Vec::with_capacity(MENSAJE_I2C);
        for trozo in datos.chunks(MENSAJE_I2C - 1) {
            mensaje.clear();
            mensaje.push(Self::direccion(registro));
            mensaje.extend_from_slice(trozo);
            self.mandar(&mensaje)?;
        }
        Ok(())
    }
}

// --- El protocolo ---------------------------------------------------------------------------------

pub struct Tis(pub Box<dyn Registro>);

impl Tis {
    fn byte(&self, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8];
        self.0.leer(registro, &mut b)?;
        Ok(b[0])
    }

    fn poner(&self, registro: u16, valor: u8) -> Result<(), Fallo> {
        self.0.escribir(registro, &[valor])
    }

    pub fn palabra(&self, registro: u16) -> Result<u32, Fallo> {
        let mut b = [0u8; 4];
        self.0.leer(registro, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn estado(&self) -> Result<u8, Fallo> {
        let s = self.byte(ESTADO)?;
        if s & EN_CERO != 0 {
            return Err(Fallo::protocolo(format!("el estado del TPM vale {:#04x}: no responde bien", s)));
        }
        Ok(s)
    }

    /// Espera a que `registro`, con `mascara`, valga `valor`, y lo devuelve.
    fn esperar(&self, registro: u16, mascara: u8, valor: u8, plazo_ms: u64, que: &str) -> Result<u8, Fallo> {
        let mut ultimo = Ok(0);
        let bien = espera::hasta(plazo_ms.saturating_mul(1000), || {
            ultimo = self.byte(registro);
            ultimo.as_ref().is_ok_and(|v| v & mascara == valor)
        });
        match ultimo {
            Ok(v) if bien => Ok(v),
            Ok(v) => Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("{}: en {} ms el registro {:#x} quedó en {:#04x}", que, plazo_ms, registro, v),
            )),
            Err(f) => Err(f),
        }
    }

    /// Cuántos bytes admite o tiene la cola ahora.
    fn rafaga(&self) -> Result<usize, Fallo> {
        let mut n = 0;
        let bien = espera::hasta(PLAZO_A * 1000, || {
            n = self.palabra(ESTADO).map_or(0, |v| ((v >> 8) & 0xffff) as usize);
            n != 0
        });
        if !bien {
            return Err(Fallo::nuevo(Causa::PlazoVencido, "la cola del TPM no admite ni entrega bytes"));
        }
        Ok(n)
    }

    fn pedir_localidad(&self) -> Result<(), Fallo> {
        self.poner(ACCESO, ACCESO_PEDIR)?;
        let mascara = ACCESO_VALIDO | ACCESO_ACTIVA | ACCESO_PEDIR;
        self.esperar(ACCESO, mascara, ACCESO_VALIDO | ACCESO_ACTIVA, PLAZO_A, "el TPM no entregó la localidad 0").map(drop)
    }

    fn mandar(&self, orden: &[u8]) -> Result<(), Fallo> {
        if self.estado()? & LISTO == 0 {
            self.poner(ESTADO, LISTO)?;
            self.esperar(ESTADO, LISTO, LISTO, PLAZO_B, "el TPM no se preparó para una orden")?;
        }
        let Some((ultimo, resto)) = orden.split_last() else {
            return Err(Fallo::nuevo(Causa::Argumento, "una orden vacía"));
        };
        let mut hecho = 0;
        while hecho < resto.len() {
            let n = self.rafaga()?.min(resto.len() - hecho);
            self.0.escribir(DATOS, &resto[hecho..hecho + n])?;
            hecho += n;
            let s = self.esperar(ESTADO, VALIDO, VALIDO, PLAZO_C, "el TPM no validó su estado")?;
            if s & ESPERA_MAS == 0 {
                return Err(Fallo::protocolo(format!("el TPM dejó de esperar a los {} de {} bytes", hecho, orden.len())));
            }
        }
        self.poner(DATOS, *ultimo)?;
        let s = self.esperar(ESTADO, VALIDO, VALIDO, PLAZO_C, "el TPM no validó su estado")?;
        if s & ESPERA_MAS != 0 {
            return Err(Fallo::protocolo("el TPM sigue esperando bytes tras la orden entera"));
        }
        Ok(())
    }

    fn leer_cola(&self, destino: &mut [u8]) -> Result<(), Fallo> {
        let mut hecho = 0;
        while hecho < destino.len() {
            self.esperar(ESTADO, VALIDO | HAY_DATOS, VALIDO | HAY_DATOS, PLAZO_C, "faltan bytes de la respuesta")?;
            let n = self.rafaga()?.min(destino.len() - hecho);
            self.0.leer(DATOS, &mut destino[hecho..hecho + n])?;
            hecho += n;
        }
        Ok(())
    }

    fn recibir(&self) -> Result<Vec<u8>, Fallo> {
        let mut r = alloc::vec![0u8; CABECERA];
        self.leer_cola(&mut r)?;
        let largo = u32::from_be_bytes([r[2], r[3], r[4], r[5]]) as usize;
        if !(CABECERA..=MAXIMO).contains(&largo) {
            return Err(Fallo::protocolo(format!("la respuesta dice medir {} bytes", largo)));
        }
        r.resize(largo, 0);
        self.leer_cola(&mut r[CABECERA..])?;
        if self.esperar(ESTADO, VALIDO, VALIDO, PLAZO_C, "el TPM no validó su estado")? & HAY_DATOS != 0 {
            return Err(Fallo::protocolo("quedan bytes después de la respuesta"));
        }
        Ok(r)
    }

    fn con_localidad(&self, orden: &[u8], duracion_ms: u64) -> Result<Vec<u8>, Fallo> {
        let mut intento = 1;
        while let Err(f) = self.mandar(orden) {
            if intento >= INTENTOS || !matches!(f.causa, Causa::Lleno | Causa::Protocolo) {
                return Err(f.en("al enviar la orden al TPM"));
            }
            intento += 1;
            // Abandona lo enviado y empieza de nuevo.
            self.poner(ESTADO, LISTO)?;
        }
        self.poner(ESTADO, IR)?;
        let listo = VALIDO | HAY_DATOS;
        self.esperar(ESTADO, listo, listo, duracion_ms, "el TPM no terminó la orden")?;
        let mut intento = 1;
        loop {
            match self.recibir() {
                Ok(r) => return Ok(r),
                Err(f) if intento >= INTENTOS => return Err(f.en("al leer la respuesta del TPM")),
                Err(_) => {
                    intento += 1;
                    self.poner(ESTADO, REPETIR)?;
                }
            }
        }
    }

    /// Envía una orden entera y devuelve la respuesta entera.
    pub fn transmitir(&self, orden: &[u8], duracion_ms: u64) -> Result<Vec<u8>, Fallo> {
        self.pedir_localidad()?;
        let r = self.con_localidad(orden, duracion_ms);
        // Con éxito o sin él, se deja la cola libre y la localidad suelta.
        let limpio = self.poner(ESTADO, LISTO).and_then(|()| self.poner(ACCESO, ACCESO_SOLTAR));
        match (r, limpio) {
            (Ok(_), Err(f)) => Err(f.en("al soltar la localidad del TPM")),
            (r, _) => r,
        }
    }
}
