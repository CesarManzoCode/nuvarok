//! El TCO de los AMD y ATI, en sus cuatro formas. El vigilante son dos palabras
//! en memoria (control y cuenta); lo que cambia es dónde están y qué registro de
//! energía del FCH las enciende.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::AcpiConcedido;
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

use super::{Perro, dato_de};

/// La página de registros ACPI del FCH: gestión de energía en 0x300 y, si el
/// firmware lo pide, el vigilante en 0xB00.
const FCH: u64 = 0xfed8_0000;
const FCH_PM: usize = 0x300;
const FCH_PERRO: usize = 0xb00;
/// La dirección habitual del vigilante.
const EFCH_PERRO: u64 = 0xfeb0_0000;
const CORRE: u32 = 0x01;
const DISPARO: u32 = 0x02;
/// Con este bit apaga en vez de reiniciar.
const APAGA: u32 = 0x04;
const DESHABILITADO: u32 = 0x08;
const RECARGA: u32 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Forma {
    Sp5100,
    Sb800,
    Efch,
    EfchMemoria,
}

/// Cómo se llega a los registros de energía.
enum Energia {
    /// Índice y dato en 0xCD6.
    Puertos(Box<dyn PuertosEs>),
    Memoria(Registros),
}

impl Energia {
    fn leer(&self, r: u8) -> Result<u8, Fallo> {
        match self {
            Energia::Puertos(p) => {
                p.escribir8(0, r)?;
                p.leer8(1)
            }
            Energia::Memoria(m) => Ok(m.leer8(FCH_PM + usize::from(r))),
        }
    }

    fn cambiar(&self, r: u8, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let v = (self.leer(r)? & !quitar) | poner;
        match self {
            Energia::Puertos(p) => {
                p.escribir8(0, r)?;
                p.escribir8(1, v)
            }
            Energia::Memoria(m) => {
                m.escribir8(FCH_PM + usize::from(r), v);
                Ok(())
            }
        }
    }
}

pub struct Fch {
    forma: Forma,
    energia: Energia,
    perro: Registros,
    /// Dónde está el vigilante dentro de `perro`.
    base: usize,
    /// La configuración del SMBus, en la forma que enciende algo ahí.
    config: Option<Registros>,
}

impl Fch {
    fn leer(&self) -> u32 {
        self.perro.leer32(self.base)
    }

    fn escribir(&self, v: u32) {
        self.perro.escribir32(self.base, v);
    }

    /// Que la memoria del vigilante conteste y cuente en segundos.
    fn preparar(&self) -> Result<(), Fallo> {
        match self.forma {
            Forma::EfchMemoria => {
                self.energia.cambiar(0x00, 0, 0x80)?;
                self.energia.cambiar(0x03, 0x0c, 0x03)
            }
            Forma::Efch => self.energia.cambiar(0x03, 0x0c, 0x03),
            Forma::Sb800 => {
                self.energia.cambiar(0x4c, 0, 0x03)?;
                self.energia.cambiar(0x48, 0x02, 0x01)
            }
            Forma::Sp5100 => {
                if let Some(c) = &self.config {
                    c.escribir8(0x41, c.leer8(0x41) | 0x08);
                }
                self.energia.cambiar(0x69, 0x01, 0x06)
            }
        }
    }

    pub fn nuevo(c: &AcpiConcedido, textos: &[String]) -> Result<(Fch, bool), Fallo> {
        let pagina = |base: u64| -> Result<Registros, Fallo> { Registros::de(c.concesion.memoria(base, 0x1000)?, 0x1000) };
        let forma = match textos.iter().find_map(|t| t.strip_prefix("acpi-concedido/forma=")) {
            Some("sp5100") => Forma::Sp5100,
            Some("sb800") => Forma::Sb800,
            Some("efch") => Forma::Efch,
            Some("efch-mmio") => Forma::EfchMemoria,
            _ => return Err(Fallo::nuevo(Causa::Argumento, "el vigilante del FCH se publicó sin su forma")),
        };
        let energia = match forma {
            Forma::EfchMemoria => Energia::Memoria(pagina(FCH)?),
            _ => Energia::Puertos(c.concesion.puertos(0xcd6, 2)?),
        };
        // Los sitios donde puede estar, del preferido al otro.
        let mut sitios = [None, None];
        match forma {
            Forma::EfchMemoria | Forma::Efch => {
                if forma == Forma::EfchMemoria || energia.leer(0x00)? & 0x80 != 0 {
                    sitios[0] = Some(EFCH_PERRO);
                }
                if energia.leer(0x04)? & 0x02 != 0 {
                    sitios[1] = Some(FCH + FCH_PERRO as u64);
                }
            }
            Forma::Sb800 | Forma::Sp5100 => {
                sitios = [dato_de(textos, "base"), dato_de(textos, "otra")].map(|d| d.filter(|d| *d != 0));
            }
        }
        let config = match (forma, dato_de(textos, "config")) {
            (Forma::Sp5100, Some(d)) => Some(pagina(d)?),
            _ => None,
        };
        // El primero que conteste; si ninguno, el preferido, que puede contestar
        // al encender su decodificación.
        let mut elegido = None;
        for d in sitios.into_iter().flatten() {
            let (perro, base) = (pagina(d & !0xfff)?, (d & 0xfff) as usize);
            let contesta = perro.leer32(base) != u32::MAX;
            if contesta || elegido.is_none() {
                elegido = Some((perro, base));
            }
            if contesta {
                break;
            }
        }
        let sin = || Fallo::nuevo(Causa::Ausente, "el vigilante del FCH no contesta");
        let (perro, base) = elegido.ok_or_else(sin)?;
        let e = Fch { forma, energia, perro, base, config };
        e.preparar()?;
        let v = e.leer();
        if v == u32::MAX {
            return Err(sin());
        }
        if v & DESHABILITADO != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware deshabilitó el vigilante (control {:#010x})", v)));
        }
        let fue = v & DISPARO != 0;
        // Que venza en reinicio; escribir el bit de disparo lo borra.
        e.escribir(v & !APAGA);
        Ok((e, fue))
    }
}

impl Perro for Fch {
    fn nombre(&self) -> &'static str {
        "TCO del FCH de AMD"
    }

    fn limites(&self) -> (u32, u32) {
        (1, 0xffff)
    }

    fn armar(&mut self, s: u32) -> Result<(), Fallo> {
        self.preparar()?;
        self.perro.escribir32(self.base + 4, s);
        let v = self.leer() | CORRE;
        self.escribir(v);
        // La recarga va en una escritura aparte.
        self.escribir(v | RECARGA);
        if self.leer() & CORRE == 0 {
            return Err(Fallo::protocolo("el vigilante del FCH no quedó contando"));
        }
        Ok(())
    }

    fn latir(&mut self) -> Result<(), Fallo> {
        self.escribir(self.leer() | RECARGA);
        Ok(())
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        self.escribir(self.leer() & !CORRE);
        if self.leer() & CORRE != 0 {
            return Err(Fallo::protocolo("el vigilante del FCH no se paró"));
        }
        Ok(())
    }

    fn estado(&self) -> Result<(bool, Option<u32>), Fallo> {
        let v = self.leer();
        if v == u32::MAX {
            return Err(Fallo::ausente("vigilante"));
        }
        Ok((v & CORRE != 0, Some(self.perro.leer32(self.base + 4) & 0xffff)))
    }
}
