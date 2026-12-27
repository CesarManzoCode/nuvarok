//! Una función de una tarjeta SDIO cuyo anfitrión maneja otro servicio.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Canal;

use super::{
    Enlace, Escritor, Lector, Llegada, MAX_ZONA, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor,
    orden_desconocida,
};
use crate::avisos::Avisos;
use crate::buses::sdio::AparatoSdio;
use crate::fallo::{Causa, Fallo};

const HABILITAR: u32 = PRIMERA_ORDEN;
const DESHABILITAR: u32 = PRIMERA_ORDEN + 1;
const FIJAR_BLOQUE: u32 = PRIMERA_ORDEN + 2;
const LEER8: u32 = PRIMERA_ORDEN + 3;
const ESCRIBIR8: u32 = PRIMERA_ORDEN + 4;
const LEER8_COMUN: u32 = PRIMERA_ORDEN + 5;
const ESCRIBIR8_COMUN: u32 = PRIMERA_ORDEN + 6;
const LEER: u32 = PRIMERA_ORDEN + 7;
const ESCRIBIR: u32 = PRIMERA_ORDEN + 8;
const VINCULAR: u32 = PRIMERA_ORDEN + 9;
const CONFIRMAR: u32 = PRIMERA_ORDEN + 10;
const MANTENER: u32 = PRIMERA_ORDEN + 11;
const REINICIAR: u32 = PRIMERA_ORDEN + 12;
const AUSENTE: u32 = PRIMERA_ORDEN + 13;
/// Pide otra función de la tarjeta: después sus órdenes llevan su número en los
/// bits altos.
const HERMANA: u32 = PRIMERA_ORDEN + 14;
const DE_FUNCION: u32 = 8;

/// Lo que puede tardar una transferencia o volver a identificar la tarjeta.
const PLAZO_LARGO_MS: u32 = 10_000;

/// La función, del lado de su controlador.
pub struct Cliente {
    enlace: Arc<Enlace>,
    /// El número que se suma a cada orden: 0 para la función entregada.
    otra: u32,
    fabricante: u16,
    aparato: u16,
    clase: u8,
    funcion: u8,
    bloque_maximo: u16,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (fabricante, aparato, clase, funcion, bloque_maximo) = (l.u16()?, l.u16()?, l.u8()?, l.u8()?, l.u16()?);
        Ok(Cliente { enlace: Arc::new(enlace), otra: 0, fabricante, aparato, clase, funcion, bloque_maximo })
    }

    fn con(&self, orden: u32, valores: &[u32], plazo_ms: u32) -> Result<super::Respuesta, Fallo> {
        let mut p = Escritor::nuevo();
        for v in valores {
            p.u32(*v);
        }
        self.enlace.pedir(self.de(orden), &p, plazo_ms)
    }

    fn de(&self, orden: u32) -> u32 {
        orden | self.otra << DE_FUNCION
    }

    /// Los trozos en que va una transferencia más grande que la zona.
    fn parte(direccion: u32, hecho: usize, fija: bool) -> Result<u32, Fallo> {
        if fija {
            return Ok(direccion);
        }
        u32::try_from(hecho).ok().and_then(|h| direccion.checked_add(h)).ok_or_else(|| {
            Fallo::nuevo(Causa::Argumento, "la transferencia SDIO se sale de las direcciones de la función")
        })
    }
}

impl AparatoSdio for Cliente {
    fn fabricante(&self) -> u16 {
        self.fabricante
    }

    fn aparato(&self) -> u16 {
        self.aparato
    }

    fn clase(&self) -> u8 {
        self.clase
    }

    fn funcion(&self) -> u8 {
        self.funcion
    }

    fn hermana(&self, numero: u8) -> Result<Box<dyn AparatoSdio>, Fallo> {
        let mut p = Escritor::nuevo();
        p.u8(numero);
        let r = self.enlace.pedir(HERMANA, &p, PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (fabricante, aparato, clase, funcion, bloque_maximo) = (l.u16()?, l.u16()?, l.u8()?, l.u8()?, l.u16()?);
        let otra = u32::from(numero);
        Ok(Box::new(Cliente { enlace: Arc::clone(&self.enlace), otra, fabricante, aparato, clase, funcion, bloque_maximo }))
    }

    fn habilitar(&self, plazo_ms: u32) -> Result<(), Fallo> {
        self.con(HABILITAR, &[plazo_ms], plazo_ms).map(drop)
    }

    fn deshabilitar(&self) -> Result<(), Fallo> {
        self.con(DESHABILITAR, &[], PLAZO_CORTO_MS).map(drop)
    }

    fn bloque_maximo(&self) -> u16 {
        self.bloque_maximo
    }

    fn fijar_bloque(&self, bytes: u16) -> Result<(), Fallo> {
        self.con(FIJAR_BLOQUE, &[u32::from(bytes)], PLAZO_CORTO_MS).map(drop)
    }

    fn leer8(&self, direccion: u32) -> Result<u8, Fallo> {
        self.con(LEER8, &[direccion], PLAZO_CORTO_MS)?.lector().u8()
    }

    fn escribir8(&self, direccion: u32, valor: u8) -> Result<(), Fallo> {
        self.con(ESCRIBIR8, &[direccion, u32::from(valor)], PLAZO_CORTO_MS).map(drop)
    }

    fn leer8_comun(&self, direccion: u32) -> Result<u8, Fallo> {
        self.con(LEER8_COMUN, &[direccion], PLAZO_CORTO_MS)?.lector().u8()
    }

    fn escribir8_comun(&self, direccion: u32, valor: u8) -> Result<(), Fallo> {
        self.con(ESCRIBIR8_COMUN, &[direccion, u32::from(valor)], PLAZO_CORTO_MS).map(drop)
    }

    fn leer(&self, direccion: u32, destino: &mut [u8], fija: bool) -> Result<(), Fallo> {
        let mut hecho = 0usize;
        for parte in destino.chunks_mut(MAX_ZONA) {
            let mut p = Escritor::nuevo();
            p.u32(Cliente::parte(direccion, hecho, fija)?).logico(fija);
            let n = self.enlace.leer(self.de(LEER), &mut p, parte, PLAZO_LARGO_MS)?;
            if n != parte.len() {
                return Err(Fallo::protocolo("la lectura SDIO vino incompleta"));
            }
            hecho = hecho.saturating_add(n);
        }
        Ok(())
    }

    fn escribir(&self, direccion: u32, datos: &[u8], fija: bool) -> Result<(), Fallo> {
        let mut hecho = 0usize;
        for parte in datos.chunks(MAX_ZONA) {
            let mut p = Escritor::nuevo();
            p.u32(Cliente::parte(direccion, hecho, fija)?).logico(fija);
            self.enlace.escribir(self.de(ESCRIBIR), &mut p, parte, PLAZO_LARGO_MS)?;
            hecho = hecho.saturating_add(parte.len());
        }
        Ok(())
    }

    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.enlace.con_aviso(self.de(VINCULAR), &mut Escritor::nuevo(), avisos, aviso)
    }

    fn confirmar_interrupcion(&self) -> Result<(), Fallo> {
        self.con(CONFIRMAR, &[], PLAZO_CORTO_MS).map(drop)
    }

    fn mantener_encendida(&self, si: bool) -> Result<(), Fallo> {
        self.con(MANTENER, &[u32::from(si)], PLAZO_CORTO_MS).map(drop)
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.con(REINICIAR, &[], PLAZO_LARGO_MS).map(drop)
    }

    fn ausente(&self) -> bool {
        // Sin quien maneje el bus, la tarjeta tampoco está.
        self.con(AUSENTE, &[], PLAZO_CORTO_MS).and_then(|r| r.lector().logico()).unwrap_or(true)
    }
}

/// Atiende al controlador de una función local.
pub struct Atendido {
    funcion: Prestado<Box<dyn AparatoSdio>>,
    /// Las otras funciones de la tarjeta que ha pedido.
    otras: Vec<(u8, Box<dyn AparatoSdio>)>,
}

impl Atendido {
    pub fn nuevo(funcion: Prestado<Box<dyn AparatoSdio>>) -> Atendido {
        Atendido { funcion, otras: Vec::new() }
    }
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let propia = self.funcion.tomar();
        let mut e = Escritor::nuevo();
        if orden == HERMANA {
            let numero = p.u8()?;
            if !self.otras.iter().any(|(n, _)| *n == numero) {
                if self.otras.len() >= 7 {
                    return Err(Fallo::nuevo(Causa::Argumento, "una tarjeta SDIO no tiene más de 7 funciones"));
                }
                let otra = propia.hermana(numero)?;
                self.otras.push((numero, otra));
            }
            let Some((_, o)) = self.otras.iter().find(|(n, _)| *n == numero) else {
                return Err(Fallo::ausente("la otra función SDIO"));
            };
            e.u16(o.fabricante()).u16(o.aparato()).u8(o.clase()).u8(o.funcion()).u16(o.bloque_maximo());
            return Ok(e.into());
        }
        let (orden, de) = (orden & ((1 << DE_FUNCION) - 1), orden >> DE_FUNCION);
        let f: &dyn AparatoSdio = if de == 0 {
            propia.as_ref()
        } else {
            match self.otras.iter().find(|(n, _)| u32::from(*n) == de) {
                Some((_, o)) => o.as_ref(),
                None => return Err(Fallo::nuevo(Causa::Argumento, "esa función SDIO no se ha pedido")),
            }
        };
        match orden {
            PRESENTAR => {
                e.u16(f.fabricante()).u16(f.aparato()).u8(f.clase()).u8(f.funcion()).u16(f.bloque_maximo());
            }
            HABILITAR => f.habilitar(p.u32()?)?,
            DESHABILITAR => f.deshabilitar()?,
            FIJAR_BLOQUE => f.fijar_bloque(p.u32()? as u16)?,
            LEER8 => {
                e.u8(f.leer8(p.u32()?)?);
            }
            ESCRIBIR8 => f.escribir8(p.u32()?, p.u32()? as u8)?,
            LEER8_COMUN => {
                e.u8(f.leer8_comun(p.u32()?)?);
            }
            ESCRIBIR8_COMUN => f.escribir8_comun(p.u32()?, p.u32()? as u8)?,
            LEER => {
                let (direccion, fija) = (p.u32()?, p.logico()?);
                return llega.leer(p, |b| f.leer(direccion, b, fija).map(|()| b.len()));
            }
            ESCRIBIR => {
                let (direccion, fija) = (p.u32()?, p.logico()?);
                f.escribir(direccion, &llega.datos(p)?, fija)?;
            }
            VINCULAR => f.vincular_interrupcion(&llega.aviso(p)?, 0)?,
            CONFIRMAR => f.confirmar_interrupcion()?,
            MANTENER => f.mantener_encendida(p.u32()? != 0)?,
            REINICIAR => f.reiniciar()?,
            AUSENTE => {
                e.logico(f.ausente());
            }
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(e.into())
    }
}
