//! Un puerto serie de otro servicio, con lo que cuelga de él.

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::{AparatoAcpi as AparatoNucleo, Canal, Manija};

use super::acpi::{FuenteGpio, Local};
use super::{
    Enlace, Escritor, Lector, Llegada, MAX_ZONA, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor,
    orden_desconocida, poner_acpi, tomar_acpi,
};
use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::buses::serie::{Lineas, ModoSerie, Paridad, PuertoSerie};
use crate::fallo::Fallo;

const FIJAR_MODO: u32 = PRIMERA_ORDEN;
const ESCRIBIR: u32 = PRIMERA_ORDEN + 1;
const LEER: u32 = PRIMERA_ORDEN + 2;
const AVISAR: u32 = PRIMERA_ORDEN + 3;
const VACIAR: u32 = PRIMERA_ORDEN + 4;
const DTR_RTS: u32 = PRIMERA_ORDEN + 5;
const LINEAS: u32 = PRIMERA_ORDEN + 6;
const CORTE: u32 = PRIMERA_ORDEN + 7;

fn poner_modo(e: &mut Escritor, m: &ModoSerie) {
    let paridad = match m.paridad {
        Paridad::Ninguna => 0,
        Paridad::Par => 1,
        Paridad::Impar => 2,
    };
    e.u32(m.baudios).u8(m.bits).u8(paridad).u8(m.paradas).logico(m.flujo);
}

fn leer_modo(l: &mut Lector<'_>) -> Result<ModoSerie, Fallo> {
    let (baudios, bits, paridad) = (l.u32()?, l.u8()?, l.u8()?);
    let paridad = match paridad {
        0 => Paridad::Ninguna,
        1 => Paridad::Par,
        2 => Paridad::Impar,
        _ => return Err(Fallo::protocolo(format!("la paridad {} de un puerto serie no existe", paridad))),
    };
    Ok(ModoSerie { baudios, bits, paridad, paradas: l.u8()?, flujo: l.logico()? })
}

/// El puerto, del lado de quien lo usa.
pub struct Cliente {
    acpi: Option<Local>,
    enlace: Enlace,
    modo: ModoSerie,
}

impl Cliente {
    pub fn nuevo(canal: Canal, gpio: Arc<dyn FuenteGpio>) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let mut r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let manijas = core::mem::take(&mut r.manijas);
        let mut l = r.lector();
        let modo = leer_modo(&mut l)?;
        let acpi = tomar_acpi(&mut l, manijas)?.map(|a| Local::nuevo(a, None, gpio));
        Ok(Cliente { acpi, enlace, modo })
    }
}

impl PuertoSerie for Cliente {
    fn modo(&self) -> ModoSerie {
        self.modo
    }

    fn fijar_modo(&mut self, modo: ModoSerie) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        poner_modo(&mut p, &modo);
        self.enlace.pedir(FIJAR_MODO, &p, PLAZO_CORTO_MS)?;
        self.modo = modo;
        Ok(())
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        // Lo que no cabe en la zona va por partes, en orden.
        for parte in datos.chunks(MAX_ZONA) {
            let mut p = Escritor::nuevo();
            p.u32(plazo_ms);
            self.enlace.escribir(ESCRIBIR, &mut p, parte, plazo_ms)?;
        }
        Ok(())
    }

    fn leer(&self, destino: &mut [u8]) -> Result<usize, Fallo> {
        let n = destino.len().min(MAX_ZONA);
        self.enlace.leer(LEER, &mut Escritor::nuevo(), &mut destino[..n], PLAZO_CORTO_MS)
    }

    fn avisar_lectura(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.enlace.con_aviso(AVISAR, &mut Escritor::nuevo(), avisos, aviso)
    }

    fn vaciar(&self) -> Result<(), Fallo> {
        self.enlace.mandar(VACIAR)
    }

    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.logico(dtr).logico(rts);
        self.enlace.pedir(DTR_RTS, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn lineas(&self) -> Result<Lineas, Fallo> {
        let r = self.enlace.pedir(LINEAS, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        Ok(Lineas { cts: l.logico()?, dsr: l.logico()?, ri: l.logico()?, cd: l.logico()? })
    }

    fn corte(&self, ms: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(ms);
        self.enlace.pedir(CORTE, &p, PLAZO_CORTO_MS.saturating_add(ms)).map(drop)
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        self.acpi.as_ref().map(|a| a as &dyn AparatoAcpi)
    }
}

/// Atiende a quien usa un puerto local.
pub struct Atendido {
    puerto: Prestado<Box<dyn PuertoSerie>>,
    acpi: Option<Arc<AparatoNucleo>>,
}

impl Atendido {
    pub fn nuevo(puerto: Prestado<Box<dyn PuertoSerie>>, acpi: Option<Arc<AparatoNucleo>>) -> Atendido {
        Atendido { puerto, acpi }
    }
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut puerto = self.puerto.tomar();
        let mut e = Escritor::nuevo();
        let mut manijas: Vec<Manija> = Vec::new();
        match orden {
            PRESENTAR => {
                poner_modo(&mut e, &puerto.modo());
                poner_acpi(&mut e, &mut manijas, self.acpi.as_deref())?;
            }
            FIJAR_MODO => puerto.fijar_modo(leer_modo(p)?)?,
            ESCRIBIR => {
                let plazo_ms = p.u32()?;
                puerto.escribir(&llega.datos(p)?, plazo_ms)?;
            }
            LEER => return llega.leer(p, |b| puerto.leer(b)),
            AVISAR => puerto.avisar_lectura(&llega.aviso(p)?, 0)?,
            VACIAR => puerto.vaciar()?,
            DTR_RTS => puerto.fijar_dtr_rts(p.logico()?, p.logico()?)?,
            LINEAS => {
                let l = puerto.lineas()?;
                e.logico(l.cts).logico(l.dsr).logico(l.ri).logico(l.cd);
            }
            CORTE => puerto.corte(p.u32()?)?,
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(Salida { datos: e, manijas })
    }
}
