//! Cómo van los paquetes IP en una transferencia, igual por USB que por PCIe.

use alloc::vec::Vec;

use crate::{ncm, qmap};

pub enum Marco {
    /// MBIM: bloques NTB de NCM, con varios paquetes de una sesión.
    Ntb { parametros: ncm::Parametros, corto: bool, secuencia: u16 },
    /// QMI: IP desnuda (versión 0) o QMAP.
    Qmi { version: u8 },
}

/// Un bloque armado para enviar.
pub struct Bloque {
    pub datos: Vec<u8>,
    /// Cuántos de los paquetes dados lleva; 0 si el primero no cabe.
    pub paquetes: usize,
    /// Hay que cerrar la transferencia con una vacía si cae justa.
    pub corto: bool,
}

impl Marco {
    /// `max`: lo más que admite una transferencia.
    pub fn armar(&mut self, sesion: u8, paquetes: &[&[u8]], max: usize) -> Bloque {
        let vacio = Bloque { datos: Vec::new(), paquetes: 0, corto: false };
        let Some(primero) = paquetes.first() else { return vacio };
        match self {
            Marco::Ntb { parametros, corto, secuencia } => {
                let mut p = *parametros;
                p.max_salida = p.max_salida.min(u32::try_from(max).unwrap_or(u32::MAX));
                let (datos, n) = ncm::armar(&p, *corto, sesion, *secuencia, paquetes);
                *secuencia = secuencia.wrapping_add(1);
                let corto = datos.len() < p.max_salida as usize;
                Bloque { datos, paquetes: n, corto }
            }
            Marco::Qmi { version: 0 } if primero.len() <= max => Bloque { datos: primero.to_vec(), paquetes: 1, corto: true },
            Marco::Qmi { version: 0 } => vacio,
            Marco::Qmi { .. } => {
                let mut datos = Vec::new();
                let cabe = qmap::agregar(&mut datos, sesion.saturating_add(1), primero, max);
                Bloque { datos, paquetes: usize::from(cabe), corto: true }
            }
        }
    }

    /// Los paquetes de una transferencia recibida, con su sesión.
    pub fn separar(&self, d: &[u8]) -> Vec<(u8, Vec<u8>)> {
        match self {
            Marco::Ntb { .. } => ncm::leer(d).into_iter().map(|(s, p)| (s, p.to_vec())).collect(),
            Marco::Qmi { version: 0 } => {
                if d.first().is_some_and(|b| matches!(b >> 4, 4 | 6)) {
                    alloc::vec![(0, d.to_vec())]
                } else {
                    Vec::new()
                }
            }
            Marco::Qmi { version } => qmap::separar(d, *version >= 5)
                .into_iter()
                .filter_map(|(mux, p)| Some((mux.checked_sub(1)?, p.to_vec())))
                .collect(),
        }
    }

    pub fn nombre(&self) -> &'static str {
        match self {
            Marco::Ntb { corto: true, .. } => "NTB de 16 bits",
            Marco::Ntb { .. } => "NTB de 32 bits",
            Marco::Qmi { version: 0 } => "IP desnuda",
            Marco::Qmi { .. } => "QMAP",
        }
    }
}
