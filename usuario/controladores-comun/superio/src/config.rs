//! El espacio de configuración de un Super I/O: un índice en 0x2E/0x4E y el
//! dato detrás, tras una secuencia de entrada propia de cada fabricante.

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::acpi::PuertosEs;
use controlador::{Causa, Contexto, Fallo};
use controlador::buses::concesion::{AcpiConcedido, Concesion};
use controlador::modulo::{AparatoModulo, Diario};

use crate::{Chip, PUERTOS_CONFIG, DESPLAZAMIENTO_HWM};
use crate::regiones::{self, Region};

/// Registro que elige el dispositivo lógico.
const LDN: u8 = 0x07;
const ID: u8 = 0x20;
const REVISION: u8 = 0x22;
/// Fabricante de los Fintek (0x1934 en los registros 0x23 y 0x24).
const VENDEDOR: u8 = 0x23;
const FINTEK: u16 = 0x1934;
pub const ACTIVO: u8 = 0x30;
pub const BASE: u8 = 0x60;

/// Cómo se entra: Winbond, Nuvoton y Fintek comparten secuencia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marca {
    /// Winbond y Nuvoton.
    Nuvoton,
    Ite,
    Fintek,
}

pub struct Config {
    puertos: Box<dyn PuertosEs>,
    puerto: u16,
    pub marca: Marca,
    /// Los ITE que ya arrancan en modo de configuración: salir de él cuelga el
    /// segundo chip.
    pub sin_salida: bool,
}

impl Config {
    pub fn nuevo(puertos: Box<dyn PuertosEs>, puerto: u16, marca: Marca) -> Config {
        Config { puertos, puerto, marca, sin_salida: false }
    }

    fn entrar(&self) -> Result<(), Fallo> {
        match self.marca {
            Marca::Ite => {
                let ultimo = if self.puerto == 0x4e { 0xaa } else { 0x55 };
                for b in [0x87, 0x01, 0x55, ultimo] {
                    self.puertos.escribir8(0, b)?;
                }
            }
            _ => {
                self.puertos.escribir8(0, 0x87)?;
                self.puertos.escribir8(0, 0x87)?;
            }
        }
        Ok(())
    }

    fn salir(&self) -> Result<(), Fallo> {
        match self.marca {
            Marca::Ite => {
                if !self.sin_salida {
                    self.puertos.escribir8(0, 0x02)?;
                    self.puertos.escribir8(1, 0x02)?;
                }
                Ok(())
            }
            _ => self.puertos.escribir8(0, 0xaa),
        }
    }

    pub fn leer(&self, registro: u8) -> Result<u8, Fallo> {
        self.puertos.escribir8(0, registro)?;
        self.puertos.leer8(1)
    }

    pub fn leer16(&self, registro: u8) -> Result<u16, Fallo> {
        Ok(u16::from(self.leer(registro)?) << 8 | u16::from(self.leer(registro.wrapping_add(1))?))
    }

    pub fn escribir(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(0, registro)?;
        self.puertos.escribir8(1, valor)
    }

    /// Apaga los bits de `quitar` y enciende los de `poner`.
    pub fn cambiar(&self, registro: u8, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let v = self.leer(registro)?;
        self.escribir(registro, v & !quitar | poner)
    }

    pub fn dispositivo(&self, ldn: u8) -> Result<(), Fallo> {
        self.escribir(LDN, ldn)
    }

    /// Entra, hace `f` y sale siempre.
    pub fn con<T>(&self, f: impl FnOnce(&Config) -> Result<T, Fallo>) -> Result<T, Fallo> {
        self.entrar()?;
        let r = f(self);
        let s = self.salir();
        let v = r?;
        s?;
        Ok(v)
    }
}

/// El dispositivo lógico del monitor de cada uno.
fn ldn_monitor(marca: Marca, id: u16) -> u8 {
    match marca {
        Marca::Nuvoton => 0x0b,
        Marca::Ite => 0x04,
        // El F71858 lo tiene en otro lado.
        Marca::Fintek if id == 0x0507 || id == 0x0903 => 0x02,
        Marca::Fintek => 0x04,
    }
}

/// `true` si `id` es de un Winbond o Nuvoton que se conoce.
pub fn es_nuvoton(id: u16) -> bool {
    const POR_OCHO: [u16; 15] =
        [0xc450, 0xd280, 0xd2a0, 0xb470, 0xc330, 0xc560, 0xc800, 0xc910, 0xd120, 0xd350, 0xd420, 0xd450, 0xd428, 0xd800, 0xd2b0];
    const POR_DIECISEIS: [u16; 7] = [0x8850, 0x8860, 0xa020, 0xb070, 0xa230, 0xa510, 0xb350];
    const POR_BYTE: [u16; 5] = [0x52, 0x82, 0x60, 0x70, 0x85];
    POR_OCHO.contains(&(id & 0xfff8)) || POR_DIECISEIS.contains(&(id & 0xfff0)) || POR_BYTE.contains(&(id >> 8))
}

/// Los ITE que dejan el modo de configuración puesto (IT8790, IT8792, IT87952).
pub fn ite_sin_salida(id: u16) -> bool {
    matches!(id, 0x8790 | 0x8733 | 0x8695)
}

fn base_monitor(c: &Config, id: u16) -> Result<Option<u16>, Fallo> {
    c.dispositivo(ldn_monitor(c.marca, id))?;
    if c.leer(ACTIVO)? & 1 == 0 {
        return Ok(None);
    }
    let base = c.leer16(BASE)? & !7;
    Ok((base >= 0x100 && base <= 0xfff0).then_some(base))
}

/// Qué chip hay en `puerto`, si hay alguno conocido.
pub(crate) fn identificar(puertos: Box<dyn PuertosEs>, puerto: u16) -> Result<Option<Chip>, Fallo> {
    let mut c = Config::nuevo(puertos, puerto, Marca::Nuvoton);
    let hallado = c.con(|c| {
        let (id, vendedor, revision) = (c.leer16(ID)?, c.leer16(VENDEDOR)?, c.leer(REVISION)?);
        let marca = if vendedor == FINTEK {
            Marca::Fintek
        } else if es_nuvoton(id) {
            Marca::Nuvoton
        } else {
            return Ok(None);
        };
        Ok(Some((marca, id, revision)))
    })?;
    if let Some((marca, id, revision)) = hallado {
        c.marca = marca;
        let monitor = c.con(|c| base_monitor(c, id))?;
        return Ok(Some(Chip { marca, puerto, id, revision, monitor }));
    }
    c.marca = Marca::Ite;
    // Primero sin la secuencia: los que ya están en configuración contestan.
    let mut id = c.leer16(ID)?;
    if !ite_sin_salida(id) {
        c.entrar()?;
        id = c.leer16(ID)?;
    }
    if !matches!(id >> 8, 0x86 | 0x87) {
        if id != 0xffff {
            c.salir()?;
        }
        return Ok(None);
    }
    c.sin_salida = ite_sin_salida(id);
    let revision = c.leer(REVISION)? & 0x0f;
    let monitor = base_monitor(&c, id);
    c.salir()?;
    Ok(Some(Chip { marca: Marca::Ite, puerto, id, revision, monitor: monitor? }))
}

/// Lo que un módulo de Super I/O recibe al arrancar, ya abierto.
pub struct Abierto {
    pub config: Config,
    pub chip: Chip,
    /// Los 2 puertos de índice y dato del monitor. `Err` dice por qué no.
    pub monitor: Result<Box<dyn PuertosEs>, Fallo>,
    pub diario: Diario,
}

/// Toma lo que publicó el servicio y vuelve a identificar el chip de `marca`.
pub fn abrir(contexto: Contexto, marca: Marca) -> Result<Abierto, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let AparatoModulo::Otro { bus, conexion } = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "un Super I/O llega como «acpi-concedido»"));
    };
    let concedido = conexion
        .downcast::<AcpiConcedido>()
        .map_err(|_| Fallo::nuevo(Causa::Argumento, format!("«{}» sin el aparato concedido", bus)))?;
    let concesion: &dyn Concesion = concedido.concesion.as_ref();
    for puerto in PUERTOS_CONFIG {
        // Solo se concede el puerto del chip publicado.
        let Ok(puertos) = concesion.puertos(puerto, 2) else { continue };
        let Some(chip) = identificar(puertos, puerto)? else { continue };
        if chip.marca != marca {
            continue;
        }
        let mut config = Config::nuevo(concesion.puertos(puerto, 2)?, puerto, marca);
        config.sin_salida = marca == Marca::Ite && ite_sin_salida(chip.id);
        diario.anotar(format!("chip {:#06x} revisión {} en {:#x}", chip.id, chip.revision, puerto));
        let monitor = match chip.monitor {
            None => Err(Fallo::nuevo(Causa::NoSoportado, "el firmware dejó el monitor apagado o sin dirección")),
            Some(base) => {
                let declaradas: Result<(), Region> = regiones::libre(&concedido.tablas, base, 8);
                match declaradas {
                    Err(r) => Err(Fallo::nuevo(
                        Causa::Rechazado,
                        format!(
                            "el firmware declara para sí los puertos {:#x}+{:#x} (región {}): leer el monitor le cambiaría el índice, así que no se toca",
                            r.base, r.largo, r.nombre
                        ),
                    )),
                    Ok(()) => concesion.puertos(base.saturating_add(DESPLAZAMIENTO_HWM), 2),
                }
            }
        };
        if let Err(f) = &monitor {
            diario.avisar(format!("sin sensores ni ventiladores: {}", f));
        }
        return Ok(Abierto { config, chip, monitor, diario });
    }
    Err(Fallo::nuevo(Causa::Ausente, "el chip publicado no contesta en 0x2E ni en 0x4E"))
}
