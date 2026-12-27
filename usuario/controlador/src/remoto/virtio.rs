//! Un aparato virtio cuyo transporte maneja otro servicio.
//!
//! Las colas las arma el módulo en su propia memoria, con el dominio de DMA que
//! le pasa el transporte: los datos no cruzan ningún canal. Los avisos de las
//! colas llegan directo a su puerto y el timbre (`avisar`) no espera respuesta.

use alloc::boxed::Box;

use biblioteca::interfaz::TipoObjeto;
use biblioteca::{Canal, DominioDma};

use super::{
    Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor,
    orden_desconocida,
};
use crate::avisos::Avisos;
use crate::buses::virtio::{AparatoVirtio, ColaVirtio};
use crate::fallo::{Con, Fallo};
use crate::pci::Dma;

const DMA: u32 = PRIMERA_ORDEN;
const REINICIAR: u32 = PRIMERA_ORDEN + 1;
const OFRECE: u32 = PRIMERA_ORDEN + 2;
const ACEPTAR: u32 = PRIMERA_ORDEN + 3;
const LARGO_MAXIMO: u32 = PRIMERA_ORDEN + 4;
const ACTIVAR: u32 = PRIMERA_ORDEN + 5;
const CONFIRMAR: u32 = PRIMERA_ORDEN + 6;
const AVISAR: u32 = PRIMERA_ORDEN + 7;
const LISTO: u32 = PRIMERA_ORDEN + 8;
const LEER_CONFIG: u32 = PRIMERA_ORDEN + 9;
const ESCRIBIR_CONFIG: u32 = PRIMERA_ORDEN + 10;
const AVISAR_CONFIG: u32 = PRIMERA_ORDEN + 11;
const NECESITA_REINICIO: u32 = PRIMERA_ORDEN + 12;
const REINICIAR_COLA: u32 = PRIMERA_ORDEN + 13;

const PLAZO_REINICIO_MS: u32 = 10_000;

/// El aparato, del lado de su controlador.
pub struct Cliente {
    enlace: Enlace,
    tipo: u32,
    colas: u16,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (tipo, colas) = (l.u32()?, l.u16()?);
        Ok(Cliente { enlace, tipo, colas })
    }

    fn con_cola(&self, orden: u32, cola: u16) -> Result<super::Respuesta, Fallo> {
        let mut p = Escritor::nuevo();
        p.u16(cola);
        self.enlace.pedir(orden, &p, PLAZO_CORTO_MS)
    }
}

impl AparatoVirtio for Cliente {
    fn tipo(&self) -> u32 {
        self.tipo
    }

    fn dma(&self) -> Result<Dma, Fallo> {
        let mut r = self.enlace.pedir(DMA, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let manijas = core::mem::take(&mut r.manijas);
        let bits = r.lector().u32()?;
        let dominio = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::DominioDma));
        let dominio = dominio.ok_or_else(|| Fallo::protocolo("el transporte virtio no dio su dominio de DMA"))?;
        Ok(Dma::de(DominioDma::desde_manija(dominio.manija), bits))
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.enlace.pedir(REINICIAR, &Escritor::nuevo(), PLAZO_REINICIO_MS).map(drop)
    }

    fn ofrece(&self) -> u64 {
        // Uno que no contesta no ofrece nada: `aceptar` dirá por qué.
        self.enlace.pedir(OFRECE, &Escritor::nuevo(), PLAZO_CORTO_MS).and_then(|r| r.lector().u64()).unwrap_or(0)
    }

    fn aceptar(&self, caracteristicas: u64) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(caracteristicas);
        self.enlace.pedir(ACEPTAR, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn colas(&self) -> u16 {
        self.colas
    }

    fn largo_maximo(&self, cola: u16) -> Result<u16, Fallo> {
        self.con_cola(LARGO_MAXIMO, cola)?.lector().u16()
    }

    fn activar_cola(&self, cola: u16, donde: ColaVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u16(cola).u16(donde.cantidad).u64(donde.descriptores).u64(donde.disponibles).u64(donde.usados);
        self.enlace.con_aviso(ACTIVAR, &mut p, avisos, aviso)
    }

    fn reiniciar_cola(&self, cola: u16) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u16(cola);
        self.enlace.pedir(REINICIAR_COLA, &p, PLAZO_REINICIO_MS).map(drop)
    }

    fn confirmar(&self, cola: u16) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u16(cola);
        self.enlace.soltar(CONFIRMAR, &p)
    }

    fn avisar(&self, cola: u16) {
        let mut p = Escritor::nuevo();
        p.u16(cola);
        // Si el transporte ya no está, la próxima operación con respuesta lo dice.
        let _ = self.enlace.soltar(AVISAR, &p);
    }

    fn listo(&self) -> Result<(), Fallo> {
        self.enlace.mandar(LISTO)
    }

    fn leer_config(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(d as u64);
        let largo = destino.len();
        match self.enlace.leer(LEER_CONFIG, &mut p, destino, PLAZO_CORTO_MS)? {
            n if n == largo => Ok(()),
            _ => Err(Fallo::protocolo("la configuración virtio vino incompleta")),
        }
    }

    fn escribir_config(&self, d: usize, datos: &[u8]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(d as u64);
        self.enlace.escribir(ESCRIBIR_CONFIG, &mut p, datos, PLAZO_CORTO_MS).map(drop)
    }

    fn avisar_config(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.enlace.con_aviso(AVISAR_CONFIG, &mut Escritor::nuevo(), avisos, aviso)
    }

    fn necesita_reinicio(&self) -> bool {
        let r = self.enlace.pedir(NECESITA_REINICIO, &Escritor::nuevo(), PLAZO_CORTO_MS);
        r.and_then(|r| r.lector().logico()).unwrap_or(true)
    }
}

/// Atiende al controlador de un aparato con el transporte local.
pub struct Atendido {
    aparato: Prestado<Box<dyn AparatoVirtio>>,
}

impl Atendido {
    pub fn nuevo(aparato: Prestado<Box<dyn AparatoVirtio>>) -> Atendido {
        Atendido { aparato }
    }
}

impl Drop for Atendido {
    /// El aparato deja de usar la memoria del que se fue antes de darse a otro.
    fn drop(&mut self) {
        if let Err(f) = self.aparato.tomar().reiniciar() {
            biblioteca::eprintln!("virtio: no se pudo reiniciar el aparato cuando su controlador se fue: {}", f);
        }
    }
}

fn a_usize(v: u64) -> Result<usize, Fallo> {
    usize::try_from(v).map_err(|_| Fallo::protocolo("un desplazamiento imposible en la configuración virtio"))
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let a = self.aparato.tomar();
        let mut s = Salida::nada();
        match orden {
            PRESENTAR => {
                s.datos.u32(a.tipo()).u16(a.colas());
            }
            DMA => {
                let dma = a.dma()?;
                s.datos.u32(dma.bits());
                s.manijas.push(dma.dominio().duplicar_igual().con("ManijaDuplicar del dominio de DMA")?);
            }
            REINICIAR => a.reiniciar()?,
            OFRECE => {
                s.datos.u64(a.ofrece());
            }
            ACEPTAR => a.aceptar(p.u64()?)?,
            LARGO_MAXIMO => {
                s.datos.u16(a.largo_maximo(p.u16()?)?);
            }
            ACTIVAR => {
                let cola = p.u16()?;
                let donde = ColaVirtio { cantidad: p.u16()?, descriptores: p.u64()?, disponibles: p.u64()?, usados: p.u64()? };
                a.activar_cola(cola, donde, &llega.aviso(p)?, 0)?;
            }
            REINICIAR_COLA => a.reiniciar_cola(p.u16()?)?,
            CONFIRMAR => a.confirmar(p.u16()?)?,
            AVISAR => a.avisar(p.u16()?),
            LISTO => a.listo()?,
            LEER_CONFIG => {
                let d = a_usize(p.u64()?)?;
                return llega.leer(p, |b| a.leer_config(d, b).map(|()| b.len()));
            }
            ESCRIBIR_CONFIG => {
                let d = a_usize(p.u64()?)?;
                a.escribir_config(d, &llega.datos(p)?)?;
            }
            AVISAR_CONFIG => a.avisar_config(&llega.aviso(p)?, 0)?,
            NECESITA_REINICIO => {
                s.datos.logico(a.necesita_reinicio());
            }
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(s)
    }
}
