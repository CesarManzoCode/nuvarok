//! Lo que se sabe del aparato tras arrancar y de dónde salen los números de
//! QP, CQ, EQ, llaves y entradas de la MTT. La función física los reparte ella;
//! una virtual se los pide a la física (`ALLOC_RES`). No hay que devolverlos:
//! cambiar algo es apagar entero y arrancar de nuevo.

use controlador::Fallo;

use crate::hcr::{Ordenes, op};

/// Banderas de `QUERY_DEV_CAP`.
pub mod banderas {
    pub const IPOIB_CSUM: u64 = 1 << 7;
    pub const DESPERTAR_P1: u64 = 1 << 37;
    pub const DESPERTAR_P2: u64 = 1 << 38;
    pub const RSS_UDP: u64 = 1 << 40;
    pub const DIRECCION_UC: u64 = 1 << 41;
    pub const DIRECCION_MC: u64 = 1 << 42;
    pub const RSS_FRAGMENTOS: u64 = 1 << 52;
}

/// Tipos de recurso de `ALLOC_RES`.
const RES_QP: u32 = 0;
const RES_CQ: u32 = 1;
const RES_MPT: u32 = 4;
const RES_MTT: u32 = 5;
const RES_MAC: u32 = 6;
const RESERVAR: u8 = 0;
const RESERVAR_Y_MAPEAR: u8 = 1;
const MAPEAR: u8 = 2;

/// Un puerto de Ethernet.
#[derive(Clone, Copy, Default)]
pub struct Puerto {
    /// 1 o 2; 0 si no hay.
    pub numero: u8,
    pub mtu_eth: u16,
    pub mac: u64,
    pub log_macs: u8,
}

/// Cómo se le dice al aparato qué tramas van a qué QP.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direccion {
    /// Tablas de grupos que escribe la función física.
    Tablas,
    /// Las mismas, pedidas por una función virtual.
    Virtual,
    /// Reglas que administra el firmware (lo elige la función física).
    Reglas,
}

pub struct Equipo {
    pub version: (u32, u32, u32),
    pub banderas: u64,
    pub puertos: [Puerto; 2],
    pub rss_toeplitz: bool,
    pub log_tabla_rss: u32,
    pub log_gso: u32,
    /// Bytes de una EQE y dónde empiezan sus campos dentro de ella.
    pub eqe: usize,
    pub eqe_campos: usize,
    pub cqe: usize,
    pub cqe_campos: usize,
    /// Página UAR de los timbres de envío y de las CQ.
    pub uar: u32,
    pub pd: u32,
    pub direccion: Direccion,
    /// La dirección de multidifusión se busca con la variante de la mesa.
    pub hash_mc: bool,
    pub mtt_entrada: u64,
}

/// Quién reparte los números.
pub enum Reparto {
    Fisica { qp: u32, fin_qp: u32, cq: u32, fin_cq: u32, mpt: u32, fin_mpt: u32, mtt: u32, fin_mtt: u32 },
    Virtual,
}

fn agotado(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("se acabaron las {} del aparato", que))
}

/// Toma `cant` seguidos, alineados a `alinear` (potencia de dos).
fn tomar(siguiente: &mut u32, fin: u32, cant: u32, alinear: u32, que: &str) -> Result<u32, Fallo> {
    let base = siguiente.checked_next_multiple_of(alinear.max(1)).ok_or_else(|| agotado(que))?;
    let nuevo = base.checked_add(cant).filter(|&n| n <= fin).ok_or_else(|| agotado(que))?;
    *siguiente = nuevo;
    Ok(base)
}

impl Reparto {
    /// `cant` QP seguidas (potencia de dos), alineadas a su cantidad.
    pub fn qps(&mut self, o: &mut Ordenes, cant: u32) -> Result<u32, Fallo> {
        match self {
            Reparto::Fisica { qp, fin_qp, .. } => tomar(qp, *fin_qp, cant, cant, "QP"),
            Reparto::Virtual => {
                let param = u64::from(cant) << 32 | u64::from(cant);
                let base = o.inmediata(op::ALLOC_RES, RESERVAR, RES_QP, param)? as u32;
                for i in 0..cant {
                    o.inmediata(op::ALLOC_RES, MAPEAR, RES_QP, u64::from(base.wrapping_add(i)))?;
                }
                Ok(base)
            }
        }
    }

    pub fn cq(&mut self, o: &mut Ordenes) -> Result<u32, Fallo> {
        match self {
            Reparto::Fisica { cq, fin_cq, .. } => tomar(cq, *fin_cq, 1, 1, "CQ"),
            Reparto::Virtual => Ok(o.inmediata(op::ALLOC_RES, RESERVAR_Y_MAPEAR, RES_CQ, 0)? as u32),
        }
    }

    pub fn mpt(&mut self, o: &mut Ordenes) -> Result<u32, Fallo> {
        match self {
            Reparto::Fisica { mpt, fin_mpt, .. } => tomar(mpt, *fin_mpt, 1, 1, "llaves de memoria"),
            Reparto::Virtual => {
                let n = o.inmediata(op::ALLOC_RES, RESERVAR, RES_MPT, 0)? as u32;
                o.inmediata(op::ALLOC_RES, MAPEAR, RES_MPT, u64::from(n))?;
                Ok(n)
            }
        }
    }

    /// Entradas de la MTT para `paginas` páginas: una potencia de dos, alineada.
    pub fn mtt(&mut self, o: &mut Ordenes, paginas: usize) -> Result<u32, Fallo> {
        let cant = u32::try_from(paginas.max(1).next_power_of_two()).map_err(|_| agotado("entradas de la MTT"))?;
        match self {
            Reparto::Fisica { mtt, fin_mtt, .. } => tomar(mtt, *fin_mtt, cant, cant, "entradas de la MTT"),
            Reparto::Virtual => {
                let orden = u64::from(cant.trailing_zeros());
                Ok(o.inmediata(op::ALLOC_RES, RESERVAR_Y_MAPEAR, RES_MTT, orden)? as u32)
            }
        }
    }
}

/// Una función virtual anota su dirección en la tabla del puerto.
pub fn anotar_mac(o: &mut Ordenes, puerto: u8, mac: u64) -> Result<(), Fallo> {
    o.inmediata(op::ALLOC_RES, RESERVAR_Y_MAPEAR, u32::from(puerto) << 8 | RES_MAC, mac)?;
    Ok(())
}
