//! Los mensajes con la función física, sobre la cola de administración de la
//! función virtual: el código del mensaje y su resultado van en las dos
//! «galletas» del descriptor. Formatos cotejados con `virtchnl.h` (I-077).

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo};
use intel_ethernet::adminq::{AQ_RD, ColaAdmin, Evento, Orden, RegistrosAq};

const PEDIR: u16 = 0x0801;
const DE_LA_FISICA: u16 = 0x0802;
const PLAZO_US: u64 = 2_000_000;

pub const VERSION: u32 = 1;
pub const REINICIAR: u32 = 2;
pub const RECURSOS: u32 = 3;
pub const COLAS: u32 = 6;
pub const INTERRUPCIONES: u32 = 7;
pub const ENCENDER: u32 = 8;
pub const APAGAR: u32 = 9;
pub const PONER_MAC: u32 = 10;
pub const QUITAR_MAC: u32 = 11;
pub const PONER_VLAN: u32 = 12;
pub const QUITAR_VLAN: u32 = 13;
pub const PROMISCUO: u32 = 14;
pub const CONTADORES: u32 = 15;
pub const AVISO: u32 = 17;
pub const CLAVE_REPARTO: u32 = 23;
pub const TABLA_REPARTO: u32 = 24;
pub const QUITAR_ETIQUETAS: u32 = 27;
pub const DEJAR_ETIQUETAS: u32 = 28;

pub const ATQ_LARGO: usize = 0x6800;
pub const ARQ_LARGO: usize = 0x8000;

const REGISTROS: RegistrosAq = RegistrosAq {
    atq_bajo: 0x7c00,
    atq_alto: 0x7800,
    atq_largo: ATQ_LARGO,
    atq_cabeza: 0x6400,
    atq_cola: 0x8400,
    arq_bajo: 0x6c00,
    arq_alto: 0x6000,
    arq_largo: ARQ_LARGO,
    arq_cabeza: 0x7400,
    arq_cola: 0x7000,
};

/// Un mensaje de la función física.
pub struct Mensaje {
    pub codigo: u32,
    /// 0 si salió bien.
    pub resultado: i32,
    pub datos: Vec<u8>,
}

fn mensaje(e: Evento) -> Option<Mensaje> {
    (e.orden.codigo == DE_LA_FISICA).then(|| Mensaje {
        codigo: e.orden.galleta_alta,
        resultado: e.orden.galleta_baja as i32,
        datos: e.datos,
    })
}

pub struct Buzon {
    cola: ColaAdmin,
}

impl Buzon {
    pub fn nuevo(dma: &Dma) -> Result<Buzon, Fallo> {
        Ok(Buzon { cola: ColaAdmin::nueva(dma, REGISTROS)? })
    }

    pub fn encender(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.cola.encender(r)
    }

    pub fn apagar(&mut self, r: &Registros) {
        if self.cola.encendida() {
            self.cola.apagar(r);
        }
    }

    pub fn encendido(&self) -> bool {
        self.cola.encendida()
    }

    /// Manda un mensaje sin esperar la respuesta.
    pub fn mandar(&mut self, r: &Registros, codigo: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut o = Orden::nueva(PEDIR);
        o.galleta_alta = codigo;
        if datos.is_empty() {
            self.cola.mandar(r, o, None)?;
        } else {
            o.banderas |= AQ_RD;
            let mut d = datos.to_vec();
            self.cola.mandar(r, o, Some(&mut d))?;
        }
        Ok(())
    }

    /// Manda un mensaje y espera su respuesta, que ha de ser de éxito.
    pub fn pedir(&mut self, r: &Registros, codigo: u32, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.mandar(r, codigo, datos)?;
        let e = self
            .cola
            .esperar_evento(r, PLAZO_US, |o| o.codigo == DE_LA_FISICA && o.galleta_alta == codigo)
            .map_err(|f| f.en(&format!("respuesta al mensaje {codigo} (¿está cargado el controlador de la función física?)")))?;
        match mensaje(e) {
            Some(m) if m.resultado == 0 => Ok(m.datos),
            Some(m) => Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("la función física rechazó el mensaje {codigo} con el código {}", m.resultado),
            )),
            None => Err(Fallo::protocolo(format!("respuesta que no es de la función física al mensaje {codigo}"))),
        }
    }

    /// El siguiente mensaje llegado, si lo hay.
    pub fn recibido(&mut self, r: &Registros) -> Option<Mensaje> {
        for _ in 0..32 {
            let e = self.cola.evento(r)?;
            if let Some(m) = mensaje(e) {
                return Some(m);
            }
        }
        None
    }
}
