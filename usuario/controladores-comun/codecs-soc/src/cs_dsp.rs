//! Las imágenes de los DSP Halo de Cirrus Logic: el firmware (`.wmfw`, con sus
//! tramos de memoria y la lista de sus controles) y el ajuste (`.bin`, con
//! bloques por algoritmo). Todo lo de dentro va tal cual al chip.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

const XM: u16 = 0x05;
const YM: u16 = 0x06;
const PM_EMPAQUETADA: u16 = 0x10;
const XM_EMPAQUETADA: u16 = 0x11;
const YM_EMPAQUETADA: u16 = 0x12;

const ABSOLUTO: u16 = 0xf0;
const ALGORITMO: u16 = 0xf2;

/// Algoritmos como mucho en la tabla de un DSP.
const MAX_ALGORITMOS: u32 = 1024;

/// Dónde está cada memoria del DSP en los registros del chip.
#[derive(Clone, Copy)]
pub(crate) struct Memorias {
    pub pm_empaquetada: u32,
    pub xm_empaquetada: u32,
    pub ym_empaquetada: u32,
    pub xm: u32,
    pub ym: u32,
}

impl Memorias {
    /// El registro de la palabra `palabra` de una memoria; `None` si no se conoce.
    fn registro(&self, tipo: u16, palabra: u32) -> Option<u32> {
        match tipo {
            XM => palabra.checked_mul(4)?.checked_add(self.xm),
            YM => palabra.checked_mul(4)?.checked_add(self.ym),
            XM_EMPAQUETADA => Some(palabra.checked_mul(3)?.checked_add(self.xm_empaquetada)? & !3),
            YM_EMPAQUETADA => Some(palabra.checked_mul(3)?.checked_add(self.ym_empaquetada)? & !3),
            PM_EMPAQUETADA => palabra.checked_mul(5)?.checked_add(self.pm_empaquetada),
            _ => None,
        }
    }
}

/// Unos bytes que van seguidos desde un registro.
pub(crate) struct Tramo<'a> {
    pub registro: u32,
    pub datos: &'a [u8],
}

/// Un control con nombre de un algoritmo del firmware.
pub(crate) struct Control {
    pub algoritmo: u32,
    memoria: u16,
    nombre: String,
    desplazamiento: u32,
}

/// Dónde empiezan las memorias de un algoritmo.
struct Algoritmo {
    id: u32,
    xm: u32,
    ym: u32,
}

/// La tabla de algoritmos que el firmware deja en la memoria del DSP.
pub(crate) struct Tabla {
    firmware: u32,
    algoritmos: Vec<Algoritmo>,
}

impl Tabla {
    /// La lee con `leer`, que da el registro que se le pide.
    pub fn leer(m: &Memorias, mut leer: impl FnMut(u32) -> Result<u32, Fallo>) -> Result<Tabla, Fallo> {
        let mut palabra = |i: u32| leer(m.registro(XM, i).ok_or_else(|| Fallo::protocolo("tabla de algoritmos fuera de la memoria"))?);
        // Cabecera: núcleo, revisión, vendedor, firmware, versión, XM, su largo,
        // YM, su largo y cuántos algoritmos.
        let firmware = palabra(3)?;
        let xm = palabra(5)?;
        let ym = palabra(7)?;
        let cuantos = palabra(9)?;
        if cuantos == 0 || cuantos > MAX_ALGORITMOS {
            return Err(Fallo::protocolo(format!("la tabla del DSP dice {} algoritmos", cuantos)));
        }
        let mut algoritmos = Vec::new();
        algoritmos.push(Algoritmo { id: firmware, xm, ym });
        for n in 0..cuantos {
            // Cada uno: identidad, versión, XM, su largo, YM y su largo.
            let base = 10 + n * 6;
            algoritmos.push(Algoritmo { id: palabra(base)?, xm: palabra(base + 2)?, ym: palabra(base + 4)? });
        }
        Ok(Tabla { firmware, algoritmos })
    }

    fn base(&self, tipo: u16, id: u32) -> Option<u32> {
        let a = self.algoritmos.iter().find(|a| a.id == id)?;
        match tipo {
            XM | XM_EMPAQUETADA => Some(a.xm),
            YM | YM_EMPAQUETADA => Some(a.ym),
            _ => None,
        }
    }

    /// El registro de un control, por su nombre.
    pub fn control(&self, m: &Memorias, controles: &[Control], algoritmo: u32, nombre: &str) -> Option<u32> {
        let c = controles.iter().find(|c| c.algoritmo == algoritmo && c.nombre == nombre)?;
        let base = self.base(c.memoria, algoritmo)?;
        m.registro(c.memoria, base.checked_add(c.desplazamiento)?)
    }
}

/// Lectura secuencial de una imagen.
struct Cursor<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Fallo> {
        let fin = self.pos.checked_add(n).filter(|&f| f <= self.datos.len());
        let Some(fin) = fin else {
            return Err(Fallo::protocolo(format!("la imagen se corta: faltan {} bytes en {:#x}", n, self.pos)));
        };
        let v = &self.datos[self.pos..fin];
        self.pos = fin;
        Ok(v)
    }

    fn u8(&mut self) -> Result<u8, Fallo> {
        Ok(self.tomar(1)?.first().copied().unwrap_or(0))
    }

    fn u16(&mut self) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        b.copy_from_slice(self.tomar(2)?);
        Ok(u16::from_le_bytes(b))
    }

    fn u32(&mut self) -> Result<u32, Fallo> {
        let mut b = [0u8; 4];
        b.copy_from_slice(self.tomar(4)?);
        Ok(u32::from_le_bytes(b))
    }

    /// Un texto con su largo delante (de `cuenta` bytes), en un campo múltiplo de 4.
    fn texto(&mut self, cuenta: usize) -> Result<&'a [u8], Fallo> {
        let largo = if cuenta == 1 { usize::from(self.u8()?) } else { usize::from(self.u16()?) };
        let campo = (largo + cuenta + 3) & !3;
        let resto = self.tomar(campo - cuenta)?;
        Ok(resto.get(..largo).unwrap_or(&[]))
    }

    fn queda(&self) -> usize {
        self.datos.len() - self.pos
    }
}

/// Los controles que declara un tramo de algoritmo (formato 3).
fn controles(datos: &[u8], salida: &mut Vec<Control>) -> Result<(), Fallo> {
    let mut c = Cursor { datos, pos: 0 };
    let algoritmo = c.u32()?;
    c.texto(1)?;
    c.texto(2)?;
    let cuantos = c.u32()?;
    for _ in 0..cuantos {
        let desplazamiento = u32::from(c.u16()?);
        let memoria = c.u16()?;
        let largo = c.u32()? as usize;
        let mut d = Cursor { datos: c.tomar(largo)?, pos: 0 };
        let nombre = d.texto(1)?;
        salida.push(Control {
            algoritmo,
            memoria,
            nombre: String::from_utf8_lossy(nombre).into_owned(),
            desplazamiento,
        });
    }
    Ok(())
}

/// El firmware: sus tramos para la memoria del DSP y sus controles.
pub(crate) fn leer_wmfw<'a>(imagen: &'a [u8], m: &Memorias) -> Result<(Vec<Tramo<'a>>, Vec<Control>), Fallo> {
    let mut c = Cursor { datos: imagen, pos: 0 };
    if c.tomar(4)? != b"WMFW" {
        return Err(Fallo::protocolo("no es un firmware WMFW"));
    }
    let cabecera = c.u32()? as usize;
    c.u16()?;
    let nucleo = c.u8()?;
    let formato = c.u8()?;
    if nucleo != 4 || formato != 3 {
        return Err(Fallo::no_soportado(&format!("un WMFW de núcleo {} y formato {}", nucleo, formato)));
    }
    // Los tamaños de XM, YM, PM y ZM, la fecha y la suma.
    c.tomar(16 + 12)?;
    if cabecera != c.pos {
        return Err(Fallo::protocolo(format!("cabecera WMFW de {} bytes, se esperaban {}", cabecera, c.pos)));
    }
    let mut tramos = Vec::new();
    let mut lista = Vec::new();
    while c.queda() > 0 {
        // Los tres bytes bajos son la posición; el cuarto, el tipo.
        let palabra = c.u32()?;
        let largo = c.u32()? as usize;
        let datos = c.tomar(largo)?;
        let tipo = (palabra >> 24) as u16;
        let posicion = palabra & 0x00ff_ffff;
        let registro = match tipo {
            ALGORITMO => {
                controles(datos, &mut lista)?;
                None
            }
            ABSOLUTO => Some(posicion),
            _ => m.registro(tipo, posicion),
        };
        if let Some(registro) = registro.filter(|&r| r != 0) {
            tramos.push(Tramo { registro, datos });
        }
    }
    Ok((tramos, lista))
}

/// El ajuste: los bloques con su registro según la tabla del firmware cargado.
/// Devuelve además cuántos bloques eran de algoritmos que ese firmware no tiene.
pub(crate) fn leer_bin<'a>(imagen: &'a [u8], m: &Memorias, tabla: &Tabla) -> Result<(Vec<Tramo<'a>>, u32), Fallo> {
    let mut c = Cursor { datos: imagen, pos: 0 };
    if c.tomar(4)? != b"WMDR" {
        return Err(Fallo::protocolo("no es un ajuste WMDR"));
    }
    let cabecera = c.u32()? as usize;
    let mut r = [0u8; 4];
    r.copy_from_slice(c.tomar(4)?);
    if !matches!(u32::from_be_bytes(r) & 0xff, 1..=3) {
        return Err(Fallo::no_soportado(&format!("un WMDR de formato {}", u32::from_be_bytes(r) & 0xff)));
    }
    c.pos = 0;
    c.tomar(cabecera)?;
    let mut tramos = Vec::new();
    let mut sin_algoritmo = 0;
    while c.queda() > 0 {
        let inicio = c.pos;
        let mut posicion = u32::from(c.u16()?);
        let mut tipo = c.u16()?;
        let id = c.u32()?;
        c.u32()?;
        let larga = c.u32()?;
        let largo = c.u32()? as usize;
        let datos = c.tomar(largo)?;
        // Los de 32 bits de posición llevan 0xf4 en el byte alto del tipo.
        if matches!(tipo, 0xf405 | 0xf406 | 0xf411 | 0xf412) {
            posicion = larga;
            tipo &= 0xff;
        }
        let registro = match tipo {
            // Nombres y notas.
            0xfe00 | 0xff00 | 0xfc00 => None,
            0xf000 => Some(posicion).filter(|&p| !(id == tabla.firmware && p == 0)),
            XM | YM | XM_EMPAQUETADA | YM_EMPAQUETADA | PM_EMPAQUETADA => {
                let registro = tabla
                    .base(tipo, id)
                    .and_then(|base| m.registro(tipo, base))
                    .and_then(|r| r.checked_add(posicion));
                if registro.is_none() {
                    sin_algoritmo += 1;
                }
                registro
            }
            _ => None,
        };
        if let Some(registro) = registro.filter(|&r| r != 0) {
            tramos.push(Tramo { registro, datos });
        }
        // Los bloques empiezan en múltiplos de 4 desde el anterior.
        let siguiente = inicio.saturating_add((largo + 20 + 3) & !3).min(imagen.len());
        c.pos = siguiente;
    }
    Ok((tramos, sin_algoritmo))
}
