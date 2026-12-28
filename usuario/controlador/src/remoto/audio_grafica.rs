//! El sonido de HDMI/DisplayPort entre una gráfica y su códec, por un canal
//! entre los servicios `video` y `sonido`. No es una conexión de video: el
//! sonido pide y suelta la alimentación del audio, y la gráfica le avisa, por un
//! segundo canal que da el sonido, qué salidas quedan con sonido y su ELD.
//! `video` nunca llama a `sonido`: solo le escribe sin esperar. Por ese segundo
//! canal le pide además que suelte la función de sonido de una gráfica que va a
//! apagar, y `sonido` contesta con una petición (`CEDIDO`).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::{Adjunto, ManijaRecibida};
use nv::interfaz::TipoObjeto;
use nv::Canal;

use super::{Enlace, Escritor, Lector, PLAZO_CORTO_MS, PRIMERA_ORDEN, codigo_causa, orden_desconocida};
use crate::fallo::Fallo;
use crate::familias::video::{CorrienteAudio, SalidaConSonido};

const SUSCRIBIR: u32 = PRIMERA_ORDEN;
const PEDIR: u32 = PRIMERA_ORDEN + 1;
const SOLTAR: u32 = PRIMERA_ORDEN + 2;
const DESPERTAR: u32 = PRIMERA_ORDEN + 3;
const CEDIDO: u32 = PRIMERA_ORDEN + 4;

/// La gráfica contesta `PEDIR` cuando termina de despertar.
const PLAZO_PEDIR_MS: u32 = 8_000;
/// El ELD más largo que se admite de un aviso.
const MAX_ELD: usize = 256;

const CONECTADA: u8 = 1;
const DESCONECTADA: u8 = 2;
const LIBERAR: u8 = 3;
const DEVOLVER: u8 = 4;

// --- El lado de `sonido` --------------------------------------------------------------------

#[derive(Clone)]
pub struct Cliente {
    enlace: Arc<Enlace>,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { enlace: Arc::new(Enlace::nuevo(canal)) }
    }

    /// Los avisos llegan desde ahora por el otro extremo de `avisos`.
    pub fn suscribir(&self, avisos: &Canal) -> Result<(), Fallo> {
        self.enlace.pedir_con(SUSCRIBIR, &Escritor::nuevo(), &[Adjunto::igual(avisos)], PLAZO_CORTO_MS).map(drop)
    }

    pub fn pedir_corriente(&self) -> Result<CorrienteAudio, Fallo> {
        let r = self.enlace.pedir(PEDIR, &Escritor::nuevo(), PLAZO_PEDIR_MS)?;
        Ok(CorrienteAudio { reloj_pantalla_khz: r.lector().u32()? })
    }

    pub fn soltar_corriente(&self) -> Result<(), Fallo> {
        self.enlace.pedir(SOLTAR, &Escritor::nuevo(), PLAZO_CORTO_MS).map(drop)
    }

    pub fn despertar_codec(&self, si: bool) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.logico(si);
        self.enlace.pedir(DESPERTAR, &p, PLAZO_CORTO_MS).map(drop)
    }

    /// Contesta a un `Mensaje::Liberar`: si soltó la función o por qué no.
    pub fn cedido(&self, direccion: u32, resultado: &Result<(), String>) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(direccion).logico(resultado.is_ok()).texto(resultado.as_ref().err().map_or("", String::as_str));
        self.enlace.pedir(CEDIDO, &p, PLAZO_CORTO_MS).map(drop)
    }
}

/// Lo que llega por el canal de avisos.
pub enum Mensaje {
    Salida(Aviso),
    /// Soltar la función de sonido en esa dirección PCI y no volver a tomarla.
    Liberar(u32),
    /// Ya se puede volver a tomar.
    Devolver(u32),
}

/// Lo que avisa la gráfica de una salida.
pub struct Aviso {
    pub grafica: u32,
    /// Si la salida quedó con sonido o lo perdió.
    pub conectada: bool,
    pub salida: SalidaConSonido,
}

pub fn leer_aviso(datos: &[u8]) -> Result<Mensaje, Fallo> {
    let mut l = Lector::nuevo(datos);
    let tipo = l.u8()?;
    if tipo == LIBERAR {
        return Ok(Mensaje::Liberar(l.u32()?));
    }
    if tipo == DEVOLVER {
        return Ok(Mensaje::Devolver(l.u32()?));
    }
    let (grafica, conector, displayport) = (l.u32()?, l.u32()?, l.logico()?);
    let eld = l.bytes()?;
    if (tipo != CONECTADA && tipo != DESCONECTADA) || eld.len() > MAX_ELD {
        return Err(Fallo::protocolo("un aviso de la gráfica que no se entiende"));
    }
    let salida = SalidaConSonido { conector, displayport, eld: eld.to_vec() };
    Ok(Mensaje::Salida(Aviso { grafica, conectada: tipo == CONECTADA, salida }))
}

// --- El lado de `video` ---------------------------------------------------------------------

pub fn armar_aviso(grafica: u32, conectada: bool, salida: &SalidaConSonido) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(if conectada { CONECTADA } else { DESCONECTADA }).u32(grafica).u32(salida.conector).logico(salida.displayport);
    e.bytes(salida.eld.get(..salida.eld.len().min(MAX_ELD)).unwrap_or_default());
    e.terminar()
}

/// Pide soltar (`liberar`) o dice que ya se puede volver a tomar la función.
pub fn armar_liberar(direccion: u32, liberar: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(if liberar { LIBERAR } else { DEVOLVER }).u32(direccion);
    e.terminar()
}

/// Una petición de `sonido`.
pub enum Pedido {
    Suscribir(Canal),
    Pedir,
    Soltar,
    Despertar(bool),
    Cedido { direccion: u32, resultado: Result<(), String> },
}

pub fn leer_pedido(datos: &[u8], manijas: Vec<ManijaRecibida>) -> Result<Pedido, Fallo> {
    let mut p = Lector::nuevo(datos);
    Ok(match p.u32()? {
        SUSCRIBIR => {
            let m = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::Canal));
            let m = m.ok_or_else(|| Fallo::protocolo("falta el canal de los avisos"))?;
            Pedido::Suscribir(Canal::desde_manija(m.manija))
        }
        PEDIR => Pedido::Pedir,
        SOLTAR => Pedido::Soltar,
        DESPERTAR => Pedido::Despertar(p.logico()?),
        CEDIDO => {
            let (direccion, bien, motivo) = (p.u32()?, p.logico()?, p.texto()?);
            Pedido::Cedido { direccion, resultado: if bien { Ok(()) } else { Err(motivo) } }
        }
        otra => return Err(orden_desconocida(otra)),
    })
}

pub fn contestar() -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u32(0).u32(0);
    e.terminar()
}

pub fn contestar_corriente(c: CorrienteAudio) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u32(0).u32(0).u32(c.reloj_pantalla_khz);
    e.terminar()
}

/// La respuesta de una petición que no se atendió.
pub fn rechazar(f: &Fallo) -> Vec<u8> {
    let (codigo, error) = codigo_causa(f.causa);
    let mut e = Escritor::nuevo();
    e.u32(codigo).u32(error as u32).texto(&f.texto);
    e.terminar()
}
