//! Para no volver a pedir al servicio lo que ya dio: una memoria que él escribe y los
//! demás solo leen, con cuántas veces ha cambiado algo. Quien guarda lo que leyó guarda
//! también la [`Version`] que tenía, y mientras sea la misma lo guardado vale.
//!
//! Hay una cuenta por casilla, donde caen los cambios del contenido de un archivo, y una
//! general para todo lo demás (nombres, permisos, tamaños, montajes, conexiones
//! revocadas). Dos archivos pueden caer en la misma casilla: solo se pregunta de más.
//!
//! El servicio cuenta el cambio antes de contestar a quien lo pidió: lo que alguien ya vio
//! escrito, nadie lo lee viejo.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use biblioteca::interfaz::mapeo;
use biblioteca::{Error, Memoria};

/// Bytes de esa memoria: la cuenta general y las casillas.
pub const LARGO: usize = 8192;
const CASILLAS: u64 = (LARGO / 8) as u64 - 1;

/// Lo que valía al leerlo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub general: u64,
    /// La de su casilla, que nunca es 0.
    pub suya: u64,
}

/// La memoria, ya en este proceso. No se suelta: dura lo que él.
#[derive(Clone, Copy)]
pub struct Versiones {
    direccion: usize,
}

impl Versiones {
    /// La del servicio, y su memoria para darla a los demás.
    pub fn nuevas() -> Result<(Versiones, Memoria), Error> {
        let memoria = Memoria::crear(LARGO as u64)?;
        let direccion = biblioteca::memoria::mapear(&memoria, 0, LARGO, mapeo::LEER | mapeo::ESCRIBIR)?;
        let v = Versiones { direccion };
        (0..=CASILLAS as usize).for_each(|n| v.cuenta(n).store(1, Ordering::Release));
        Ok((v, memoria))
    }

    fn de(memoria: Memoria) -> Result<Versiones, Error> {
        let direccion = biblioteca::memoria::mapear(&memoria, 0, LARGO, mapeo::LEER)?;
        core::mem::forget(memoria);
        Ok(Versiones { direccion })
    }

    fn cuenta(&self, n: usize) -> &'static AtomicU64 {
        debug_assert!(n < LARGO / 8);
        // SEGURIDAD: el mapeo mide `LARGO`, está alineado a página y no se quita; quien no es
        // el servicio lo tiene de solo lectura y solo lee.
        unsafe { &*(self.direccion as *const AtomicU64).add(n) }
    }

    fn casilla(volumen: u64, nodo: u64) -> usize {
        let mezcla = (nodo ^ volumen.rotate_left(40)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
        1 + (mezcla % CASILLAS) as usize
    }

    pub fn general(&self) -> u64 {
        self.cuenta(0).load(Ordering::Acquire)
    }

    pub fn suya(&self, volumen: u64, nodo: u64) -> u64 {
        self.cuenta(Versiones::casilla(volumen, nodo)).load(Ordering::Acquire)
    }

    pub fn de_nodo(&self, volumen: u64, nodo: u64) -> Version {
        Version { general: self.general(), suya: self.suya(volumen, nodo) }
    }

    /// Solo el servicio: cambió algo que no es el contenido de un archivo.
    pub fn cambio_general(&self) {
        self.cuenta(0).fetch_add(1, Ordering::Release);
    }

    /// Solo el servicio: cambió el contenido de ese archivo.
    pub fn cambio_de(&self, volumen: u64, nodo: u64) {
        self.cuenta(Versiones::casilla(volumen, nodo)).fetch_add(1, Ordering::Release);
    }
}

/// Dónde están en este proceso: 0 si no se han pedido, 1 si no las hay.
static PUESTAS: AtomicUsize = AtomicUsize::new(0);
const NO_HAY: usize = 1;

/// Las de este proceso, si alguien ya las pidió.
pub(crate) fn puestas() -> Option<Versiones> {
    let direccion = PUESTAS.load(Ordering::Acquire);
    (direccion > NO_HAY).then_some(Versiones { direccion })
}

/// Las de este proceso; la primera vez, `pedir` trae su memoria.
pub(crate) fn poner(pedir: impl FnOnce() -> Option<Memoria>) -> Option<Versiones> {
    if PUESTAS.load(Ordering::Acquire) == 0 {
        let direccion = pedir().and_then(|m| Versiones::de(m).ok()).map_or(NO_HAY, |v| v.direccion);
        // Si otro hilo las puso a la vez, valen las suyas; las de este sobran.
        let _ = PUESTAS.compare_exchange(0, direccion, Ordering::AcqRel, Ordering::Acquire);
    }
    puestas()
}
