//! Cómo van los paquetes IP en una transferencia, igual por USB que por PCIe.

use alloc::vec::Vec;

use red::trama::{self, Arp, Mac, operacion_arp, tipo_ethernet};

use crate::{ncm, qmap};

pub enum Marco {
    /// MBIM: bloques NTB de NCM, con varios paquetes de una sesión.
    Ntb { parametros: ncm::Parametros, corto: bool, secuencia: u16 },
    /// QMI: IP desnuda (versión 0) o QMAP.
    Qmi { version: u8 },
    /// Los QMI de antes de la IP desnuda: cada paquete en una trama 802.3.
    Ethernet { propia: Mac, destino: Mac, respuesta: Option<Vec<u8>> },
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
            Marco::Ethernet { propia, destino, .. } => {
                let tipo = match primero.first().map(|b| b >> 4) {
                    Some(4) => tipo_ethernet::IPV4,
                    Some(6) => tipo_ethernet::IPV6,
                    // Lo que no es IP se descarta: se da por llevado.
                    _ => return Bloque { datos: Vec::new(), paquetes: 0, corto: false },
                };
                let datos = trama::construir_ethernet(destino, propia, tipo, primero);
                if datos.len() > max {
                    return vacio;
                }
                Bloque { datos, paquetes: 1, corto: true }
            }
            Marco::Qmi { .. } => {
                let mut datos = Vec::new();
                let cabe = qmap::agregar(&mut datos, sesion.saturating_add(1), primero, max);
                Bloque { datos, paquetes: usize::from(cabe), corto: true }
            }
        }
    }

    /// Los paquetes de una transferencia recibida, con su sesión.
    pub fn separar(&mut self, d: &[u8]) -> Vec<(u8, Vec<u8>)> {
        match self {
            Marco::Ethernet { propia, destino, respuesta } => {
                let Ok(t) = trama::leer_ethernet(d) else { return Vec::new() };
                // La dirección del módem se aprende de lo que manda.
                if !trama::es_de_grupo(&t.origen) {
                    *destino = t.origen;
                }
                match t.tipo {
                    tipo_ethernet::IPV4 | tipo_ethernet::IPV6 => alloc::vec![(0, t.carga.to_vec())],
                    tipo_ethernet::ARP => {
                        // El módem pregunta por la dirección del equipo.
                        if let Ok(a) = trama::leer_arp(t.carga)
                            && a.operacion == operacion_arp::SOLICITUD
                        {
                            let r = Arp {
                                operacion: operacion_arp::RESPUESTA,
                                mac_origen: *propia,
                                ip_origen: a.ip_destino,
                                mac_destino: a.mac_origen,
                                ip_destino: a.ip_origen,
                            };
                            let carga = trama::construir_arp(&r);
                            *respuesta = Some(trama::construir_ethernet(&a.mac_origen, propia, tipo_ethernet::ARP, &carga));
                        }
                        Vec::new()
                    }
                    _ => Vec::new(),
                }
            }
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

    /// El marco 802.3, hasta saber la dirección del módem.
    pub fn ethernet() -> Marco {
        Marco::Ethernet { propia: [0x02, 0x6d, 0x6f, 0x64, 0x65, 0x6d], destino: trama::MAC_DIFUSION, respuesta: None }
    }

    /// Una trama que hay que mandar de vuelta sin que nadie la pida.
    pub fn respuesta(&mut self) -> Option<Vec<u8>> {
        match self {
            Marco::Ethernet { respuesta, .. } => respuesta.take(),
            _ => None,
        }
    }

    pub fn nombre(&self) -> &'static str {
        match self {
            Marco::Ntb { corto: true, .. } => "NTB de 16 bits",
            Marco::Ntb { .. } => "NTB de 32 bits",
            Marco::Qmi { version: 0 } => "IP desnuda",
            Marco::Qmi { .. } => "QMAP",
            Marco::Ethernet { .. } => "tramas 802.3",
        }
    }
}
