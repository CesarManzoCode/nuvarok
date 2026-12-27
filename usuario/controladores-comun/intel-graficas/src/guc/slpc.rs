//! La frecuencia y el reposo (RC6) de los motores, que desde DG2 lleva el GuC:
//! aquí se le dicen los topes y cuánto debe rendir.

use controlador::espera;
use controlador::fallo::Fallo;
use controlador::familias::video::Perfil;

use crate::chip::{Chip, Familia};
use crate::gt::{Gt, Version};
use crate::memoria::{Bufer, Gestor, Vista};
use crate::mmio::Mmio;

const COMPARTIDA: u64 = 8192;
const LARGO: usize = 0;
const ESTADO: usize = 4;
const CORRIENDO: u32 = 3;

pub const ACCION: u32 = 0x3003;
pub const ACCION_REPOSO: u32 = 0x3004;
pub const REPOSO_DEL_GUC: u32 = 1;
pub const EMPEZAR: u32 = 2;
pub const PONER: u32 = 6 << 8 | 2;

pub const SIN_DCC: [(u32, u32); 2] = [(4, 0), (5, 1)];
pub const MINIMA: u32 = 6;
pub const MAXIMA: u32 = 7;
pub const ESTRATEGIA: u32 = 26;
pub const ESTRATEGIA_COMPUTO: u32 = 1;
pub const PERFIL: u32 = 27;
const IGNORAR_EFICIENTE: u32 = 28;

const RP_CONTROL: u32 = 0xa024;
const RP_A_MANO: u32 = 2 << 9;
const RPNSWREQ: u32 = 0xa008;
const TOPES_DG2: u32 = 0x14_5998;
const TOPES_MTL: u32 = 0x13_8000;
const TOPES_MTL_MEDIOS: u32 = 0x13_8020;

pub struct Frecuencia {
    pub b: Bufer,
    v: Vista,
    /// En MHz.
    pub minima: u32,
    pub maxima: u32,
}

impl Frecuencia {
    pub fn nueva(mmio: &Mmio, gestor: &mut Gestor, gt: &Gt, chip: &Chip, v: Version) -> Result<Frecuencia, Fallo> {
        let (mut minima, mut maxima) = if chip.familia == Familia::Dg2 {
            let r = gt.leer(TOPES_DG2);
            ((r >> 16 & 0xff) * 50, (r & 0xff) * 50)
        } else {
            let r = gt.leer(if gt.medios { TOPES_MTL_MEDIOS } else { TOPES_MTL });
            ((r >> 16 & 0x1ff) * 50 / 3, (r & 0x1ff) * 50 / 3)
        };
        // 22019338487: por encima de esto la memoria no da abasto.
        if gt.medios && (v.numero == 2000 || v.numero == 3000 && v.paso < 4) {
            maxima = maxima.min(800);
        } else if !gt.medios && v.numero == 2001 {
            maxima = maxima.min(2133);
        }
        // 14022085890: Battlemage no baja de aquí.
        if chip.familia == Familia::Battlemage && (gt.medios || v.numero == 2001) {
            minima = minima.max(1200.min(maxima));
        }
        let b = gestor.crear(mmio, COMPARTIDA, true)?;
        match Vista::nueva(&b.memoria, COMPARTIDA) {
            Ok(v) => Ok(Frecuencia { b, v, minima, maxima }),
            Err(f) => {
                gestor.soltar(mmio, b);
                Err(f)
            }
        }
    }

    /// Pide la máxima a mano: el firmware se comprueba en un instante y no en
    /// segundos.
    pub fn subir(&self, gt: &Gt) {
        gt.escribir(RP_CONTROL, RP_A_MANO);
        gt.escribir(RPNSWREQ, (self.maxima * 3 / 50) << 23);
        espera::pausa_us(200);
        gt.escribir(RP_CONTROL, 0);
    }

    pub fn preparar(&self) {
        self.v.poner_cero();
        self.v.escribir32(LARGO, COMPARTIDA as u32);
        controlador::pci::dma::barrera();
    }

    pub fn corre(&self) -> bool {
        self.v.leer32(ESTADO) == CORRIENDO
    }

    /// Lo que se le pide al GuC para cada perfil.
    pub fn del_perfil(&self, perfil: Perfil) -> [(u32, u32); 4] {
        let (minima, ahorro) = match perfil {
            Perfil::Ahorro => (self.minima, 1),
            Perfil::Automatico => (self.minima, 0),
            Perfil::Rendimiento => (self.maxima, 0),
        };
        [(IGNORAR_EFICIENTE, 0), (MAXIMA, self.maxima), (MINIMA, minima), (PERFIL, ahorro)]
    }
}
