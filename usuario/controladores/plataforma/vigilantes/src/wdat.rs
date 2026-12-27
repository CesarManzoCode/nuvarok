//! El vigilante que describe la tabla WDAT del ACPI: cada acción es una lista de
//! lecturas y escrituras en registros que la tabla nombra.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::AcpiConcedido;
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

use super::Perro;

// Acciones.
const LATIR: u8 = 1;
const CUENTA_ACTUAL: u8 = 4;
const PONER_PLAZO: u8 = 6;
const CORRIENDO: u8 = 8;
const ARRANCAR: u8 = 9;
const PARAR: u8 = 11;
const PONER_REINICIO: u8 = 17;
const ESTADO: u8 = 32;
const BORRAR_ESTADO: u8 = 33;
// Instrucciones.
const LEER_VALOR: u8 = 0;
const LEER_CUENTA: u8 = 1;
const ESCRIBIR_VALOR: u8 = 2;
const ESCRIBIR_CUENTA: u8 = 3;
const CONSERVAR: u8 = 0x80;

enum Sitio {
    Puertos(Box<dyn PuertosEs>),
    Memoria(Registros, usize),
}

struct Paso {
    accion: u8,
    instruccion: u8,
    sitio: Sitio,
    /// 1, 2 o 4 bytes.
    ancho: u8,
    desplazamiento: u8,
    valor: u32,
    mascara: u32,
}

impl Paso {
    fn leer(&self) -> Result<u32, Fallo> {
        Ok(match (&self.sitio, self.ancho) {
            (Sitio::Puertos(p), 1) => u32::from(p.leer8(0)?),
            (Sitio::Puertos(p), 2) => u32::from(p.leer16(0)?),
            (Sitio::Puertos(p), _) => p.leer32(0)?,
            (Sitio::Memoria(r, en), 1) => u32::from(r.leer8(*en)),
            (Sitio::Memoria(r, en), 2) => u32::from(r.leer16(*en)),
            (Sitio::Memoria(r, en), _) => r.leer32(*en),
        })
    }

    fn escribir(&self, v: u32) -> Result<(), Fallo> {
        match (&self.sitio, self.ancho) {
            (Sitio::Puertos(p), 1) => p.escribir8(0, v as u8)?,
            (Sitio::Puertos(p), 2) => p.escribir16(0, v as u16)?,
            (Sitio::Puertos(p), _) => p.escribir32(0, v)?,
            (Sitio::Memoria(r, en), 1) => r.escribir8(*en, v as u8),
            (Sitio::Memoria(r, en), 2) => r.escribir16(*en, v as u16),
            (Sitio::Memoria(r, en), _) => r.escribir32(*en, v),
        }
        Ok(())
    }
}

pub struct Wdat {
    pasos: Vec<Paso>,
    periodo_ms: u32,
    minimo: u32,
    maximo: u32,
}

fn campo(t: &[u8], en: usize, n: usize) -> u64 {
    t.get(en..en + n).map_or(0, |b| b.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x)))
}

impl Wdat {
    fn tiene(&self, accion: u8) -> bool {
        self.pasos.iter().any(|p| p.accion == accion)
    }

    /// Corre una acción. Devuelve lo leído, si leyó algo.
    fn correr(&self, accion: u8, parametro: u32) -> Result<u32, Fallo> {
        if !self.tiene(accion) {
            return Err(Fallo::no_soportado(&format!("la acción {} del vigilante WDAT", accion)));
        }
        let mut leido = 0;
        for p in self.pasos.iter().filter(|p| p.accion == accion) {
            let corrido = u32::from(p.desplazamiento);
            let poner = |v: u32| -> Result<(), Fallo> {
                let mut x = (v & p.mascara) << corrido;
                if p.instruccion & CONSERVAR != 0 {
                    x |= p.leer()? & !(p.mascara << corrido);
                }
                p.escribir(x)
            };
            match p.instruccion & !CONSERVAR {
                LEER_VALOR => leido = u32::from((p.leer()? >> corrido) & p.mascara == p.valor),
                LEER_CUENTA => leido = (p.leer()? >> corrido) & p.mascara,
                ESCRIBIR_VALOR => poner(p.valor)?,
                ESCRIBIR_CUENTA => poner(parametro)?,
                n => return Err(Fallo::protocolo(format!("instrucción {} desconocida en WDAT", n))),
            }
        }
        Ok(leido)
    }

    /// Lo mismo, si la tabla trae la acción.
    fn si_hay(&self, accion: u8) -> Result<u32, Fallo> {
        if self.tiene(accion) { self.correr(accion, 0) } else { Ok(0) }
    }

    pub fn nuevo(c: AcpiConcedido) -> Result<(Wdat, bool), Fallo> {
        let t = c.tablas.iter().find(|(f, _)| f == "WDAT").map(|(_, t)| t.as_slice());
        let t = t.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el vigilante llegó sin su tabla WDAT"))?;
        let (periodo_ms, maximo, minimo) = (campo(t, 48, 4) as u32, campo(t, 52, 4) as u32, campo(t, 56, 4) as u32);
        if periodo_ms == 0 || maximo < minimo {
            return Err(Fallo::protocolo("la tabla WDAT trae un periodo o unos límites imposibles"));
        }
        let mut pasos = Vec::new();
        let cuantas = campo(t, 64, 4).min(256) as usize;
        for e in t.get(68..).unwrap_or(&[]).chunks_exact(24).take(cuantas) {
            let (espacio, desplazamiento, acceso, direccion) = (e[4], e[6], e[7], campo(e, 8, 8));
            if !(1..=3).contains(&acceso) || desplazamiento > 31 {
                return Err(Fallo::protocolo("un registro de WDAT con un ancho o desplazamiento inválido"));
            }
            let ancho = 1u8 << (acceso - 1);
            let sitio = match espacio {
                0 => {
                    let pagina = Registros::de(c.concesion.memoria(direccion & !0xfff, 0x1000)?, 0x1000)?;
                    let en = (direccion & 0xfff) as usize;
                    if en + usize::from(ancho) > 0x1000 {
                        return Err(Fallo::protocolo("un registro de WDAT cruza de página"));
                    }
                    Sitio::Memoria(pagina, en)
                }
                1 => {
                    let puerto = u16::try_from(direccion).map_err(|_| Fallo::protocolo("un puerto de WDAT fuera de rango"))?;
                    Sitio::Puertos(c.concesion.puertos(puerto, u16::from(ancho))?)
                }
                n => return Err(Fallo::no_soportado(&format!("un registro de WDAT en el espacio {}", n))),
            };
            let (valor, mascara) = (campo(e, 16, 4) as u32, campo(e, 20, 4) as u32);
            pasos.push(Paso { accion: e[0], instruccion: e[1], sitio, ancho, desplazamiento, valor, mascara });
        }
        let w = Wdat { pasos, periodo_ms, minimo, maximo };
        let fue = w.si_hay(ESTADO)? != 0;
        w.si_hay(BORRAR_ESTADO)?;
        w.si_hay(PONER_REINICIO)?;
        Ok((w, fue))
    }

    fn segundos(&self, cuenta: u32) -> u32 {
        (u64::from(cuenta) * u64::from(self.periodo_ms) / 1000).min(u64::from(u32::MAX)) as u32
    }
}

impl Perro for Wdat {
    fn nombre(&self) -> &'static str {
        "WDAT del ACPI"
    }

    fn limites(&self) -> (u32, u32) {
        let minimo = self.segundos(self.minimo).saturating_add(1);
        (minimo, self.segundos(self.maximo).max(minimo))
    }

    fn armar(&mut self, s: u32) -> Result<(), Fallo> {
        let cuenta = (u64::from(s) * 1000 / u64::from(self.periodo_ms)).clamp(u64::from(self.minimo), u64::from(self.maximo));
        self.correr(PONER_PLAZO, cuenta as u32)?;
        self.latir()?;
        self.correr(ARRANCAR, 0)?;
        Ok(())
    }

    fn latir(&mut self) -> Result<(), Fallo> {
        self.correr(LATIR, 0).map(|_| ())
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        self.correr(PARAR, 0).map(|_| ())
    }

    fn estado(&self) -> Result<(bool, Option<u32>), Fallo> {
        let cuenta = self.si_hay(CORRIENDO)? != 0;
        let queda = if cuenta && self.tiene(CUENTA_ACTUAL) { Some(self.segundos(self.correr(CUENTA_ACTUAL, 0)?)) } else { None };
        Ok((cuenta, queda))
    }
}
