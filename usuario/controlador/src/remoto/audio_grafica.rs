//! El sonido de HDMI/DisplayPort entre una gráfica y su códec, por un canal
//! entre los servicios `video` y `sonido`. No es una conexión de video: el
//! sonido pide y suelta la alimentación del audio, y la gráfica le avisa, por un
//! segundo canal que da el sonido, qué salidas quedan con sonido y su ELD.
//! `video` nunca llama a `sonido`: solo le escribe sin esperar.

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

/// La gráfica contesta `PEDIR` cuando termina de despertar.
const PLAZO_PEDIR_MS: u32 = 8_000;
/// El ELD más largo que se admite de un aviso.
const MAX_ELD: usize = 256;

const CONECTADA: u8 = 1;
const DESCONECTADA: u8 = 2;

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
}

/// Lo que avisa la gráfica de una salida.
pub struct Aviso {
    pub grafica: u32,
    /// Si la salida quedó con sonido o lo perdió.
    pub conectada: bool,
    pub salida: SalidaConSonido,
}

pub fn leer_aviso(datos: &[u8]) -> Result<Aviso, Fallo> {
    let mut l = Lector::nuevo(datos);
    let tipo = l.u8()?;
    let (grafica, conector, displayport) = (l.u32()?, l.u32()?, l.logico()?);
    let eld = l.bytes()?;
    if (tipo != CONECTADA && tipo != DESCONECTADA) || eld.len() > MAX_ELD {
        return Err(Fallo::protocolo("un aviso de la gráfica que no se entiende"));
    }
    Ok(Aviso { grafica, conectada: tipo == CONECTADA, salida: SalidaConSonido { conector, displayport, eld: eld.to_vec() } })
}

// --- El lado de `video` ---------------------------------------------------------------------

pub fn armar_aviso(grafica: u32, conectada: bool, salida: &SalidaConSonido) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(if conectada { CONECTADA } else { DESCONECTADA }).u32(grafica).u32(salida.conector).logico(salida.displayport);
    e.bytes(salida.eld.get(..salida.eld.len().min(MAX_ELD)).unwrap_or_default());
    e.terminar()
}

/// Una petición de `sonido`.
pub enum Pedido {
    Suscribir(Canal),
    Pedir,
    Soltar,
    Despertar(bool),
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
