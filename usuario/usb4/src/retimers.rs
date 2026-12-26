//! La banda lateral del cable y los retimers que hay en él: qué son y qué
//! versión de firmware tienen.
//!
//! La banda lateral es un canal lento aparte de los carriles. Por él se habla
//! con el propio enrutador, con el del otro lado y con cada retimer.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera};

use crate::control::pasados_ms;
use crate::dominio::Dominio;
use crate::nvm::version_intel;
use crate::registros::puerto;
use crate::topologia::{Ad, Enrutador};

/// Con quién se habla por la banda lateral.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destino {
    Enrutador,
    Retimer(u8),
}

mod reg {
    pub const MARCA: u8 = 0x00;
    pub const MODELO: u8 = 0x01;
    pub const OPERACION: u8 = 0x08;
    pub const METADATO: u8 = 0x09;
    pub const DATOS: u8 = 0x12;
}

/// Las operaciones son cuatro letras.
mod op {
    pub const ERROR: u32 = 0x2052_5245;
    pub const SIN_SOPORTE: u32 = 0x444D_4321;
    pub const ENUMERAR: u32 = 0x4D55_4E45;
    pub const TOMAR: u32 = 0x5055_534C;
    pub const SOLTAR: u32 = 0x5055_5355;
    pub const ULTIMO: u32 = 0x5453_414C;
    pub const CABLE: u32 = 0x524C_4243;
    pub const NVM_LEER: u32 = 0x5252_4641;
}

/// Retimers de cada lado del cable como mucho.
const MAXIMO: u8 = 2;

#[derive(Clone, Debug)]
pub struct Retimer {
    /// Puerto del enrutador en el que está y su lugar contando desde él.
    pub puerto: u8,
    pub indice: u8,
    pub marca: u32,
    pub modelo: u32,
    pub nvm: Option<(u32, u32)>,
}

impl Dominio {
    fn lateral(&mut self, a: Ad, con: Destino, registro: u8, largo: usize, escribir: Option<&[u32]>) -> Result<Vec<u32>, Fallo> {
        let base = self.de_puerto(a, 0)?;
        if let Some(datos) = escribir {
            self.escribir_ad(a, base + puerto::CS_2, datos)?;
        }
        let (destino, indice) = match con {
            Destino::Enrutador => (0u32, 0u32),
            Destino::Retimer(n) => (2, u32::from(n)),
        };
        let mut v = u32::from(registro) | (largo as u32) << 8 | destino << 16 | indice << 20 | puerto::CS_1_PENDIENTE;
        if escribir.is_some() {
            v |= puerto::CS_1_ESCRIBIR;
        }
        self.escribir_ad(a, base + puerto::CS_1, &[v])?;
        let v = self.esperar_ad(a, "la banda lateral", base + puerto::CS_1, puerto::CS_1_PENDIENTE, 0, 500, 1000)?;
        if v & puerto::CS_1_NO_RESPONDE != 0 {
            return Err(Fallo::ausente(&format!("{:?} en la banda lateral", con)));
        }
        if v & puerto::CS_1_ERROR != 0 {
            return Err(Fallo::protocolo(format!("{:?} dio error en el registro {:#x} de la banda lateral", con, registro)));
        }
        if escribir.is_some() {
            return Ok(Vec::new());
        }
        let mut leido = alloc::vec![0; largo.div_ceil(4)];
        self.leer_ad(a, base + puerto::CS_2, &mut leido)?;
        Ok(leido)
    }

    fn lateral_leer1(&mut self, a: Ad, con: Destino, registro: u8) -> Result<u32, Fallo> {
        Ok(self.lateral(a, con, registro, 4, None)?.first().copied().unwrap_or(0))
    }

    fn lateral_escribir1(&mut self, a: Ad, con: Destino, registro: u8, v: u32) -> Result<(), Fallo> {
        self.lateral(a, con, registro, 4, Some(&[v])).map(|_| ())
    }

    /// Pide una operación y espera a que la haga.
    fn lateral_op(&mut self, a: Ad, con: Destino, cual: u32, plazo_ms: u64) -> Result<(), Fallo> {
        self.lateral_escribir1(a, con, reg::OPERACION, cual)?;
        let inicio = biblioteca::tiempo::monotonico();
        loop {
            match self.lateral_leer1(a, con, reg::OPERACION)? {
                v if v == cual => {}
                0 => return Ok(()),
                op::ERROR => return Err(Fallo::nuevo(Causa::Rechazado, format!("{:?} no pudo hacer {:#010x}", con, cual))),
                op::SIN_SOPORTE => return Err(Fallo::no_soportado(&format!("{:?}: la operación {:#010x}", con, cual))),
                v => return Err(Fallo::protocolo(format!("{:?} contestó {:#010x} a la operación {:#010x}", con, v, cual))),
            }
            if pasados_ms(inicio) >= plazo_ms {
                return Err(Fallo::plazo(&format!("{:?} con la operación {:#010x}", con, cual)));
            }
            espera::pausa_ms(1);
        }
    }

    /// Una operación que contesta sí o no.
    fn lateral_pregunta(&mut self, a: Ad, n: u8, cual: u32) -> Result<bool, Fallo> {
        self.lateral_op(a, Destino::Retimer(n), cual, 500)?;
        Ok(self.lateral_leer1(a, Destino::Retimer(n), reg::METADATO)? & 1 != 0)
    }

    /// Busca los retimers de un puerto y los anota. Los del cable no: son del
    /// cable y no de este equipo.
    pub(crate) fn buscar_retimers(&mut self, a: Ad) {
        if !self.opciones.retimers || self.topo.ad(a).cap_usb4 == 0 {
            return;
        }
        match self.recorrer_retimers(a) {
            Ok(nuevos) => {
                for r in &nuevos {
                    let version = r.nvm.map_or(alloc::string::String::from("sin leer"), |(x, y)| format!("{:x}.{:x}", x, y));
                    self.anotar(format!(
                        "retimer {} del puerto {}: {:04x}:{:04x}, NVM {}",
                        r.indice, a.p, r.marca, r.modelo, version
                    ));
                }
                if let Ok(x) = self.topo.enr_mut(a.e) {
                    x.retimers.retain(|r| r.puerto != a.p);
                    x.retimers.extend(nuevos);
                }
            }
            Err(f) => self.anotar(format!("al buscar retimers en el puerto {}: {}", a.p, f)),
        }
    }

    fn recorrer_retimers(&mut self, a: Ad) -> Result<Vec<Retimer>, Fallo> {
        self.lateral_escribir1(a, Destino::Enrutador, reg::OPERACION, op::ENUMERAR)?;
        // Con la banda tomada, los retimers contestan aunque el enlace no esté arriba.
        for n in 1..=MAXIMO {
            let r = self.lateral_op(a, Destino::Retimer(n), op::TOMAR, 500);
            // El primer pedido despierta al retimer y puede perderse.
            if r.is_err_and(|f| f.causa == Causa::Ausente) && self.lateral_op(a, Destino::Retimer(n), op::TOMAR, 500).is_err() {
                break;
            }
        }
        let mut ultimo = 0;
        for n in 1..=MAXIMO {
            match self.lateral_pregunta(a, n, op::ULTIMO) {
                Ok(true) => ultimo = n,
                Ok(false) => {}
                Err(_) => break,
            }
        }
        let mut lista = Vec::new();
        for n in 1..=ultimo {
            if self.lateral_pregunta(a, n, op::CABLE).unwrap_or(false) {
                continue;
            }
            let con = Destino::Retimer(n);
            let (Ok(marca), Ok(modelo)) = (self.lateral_leer1(a, con, reg::MARCA), self.lateral_leer1(a, con, reg::MODELO)) else {
                continue;
            };
            let nvm = if marca == 0x8087 { self.retimer_nvm(a, n, 0x08).ok().map(version_intel) } else { None };
            lista.push(Retimer { puerto: a.p, indice: n, marca, modelo, nvm });
        }
        for n in (1..=MAXIMO).rev() {
            let _ = self.lateral_op(a, Destino::Retimer(n), op::SOLTAR, 500);
        }
        Ok(lista)
    }

    /// Una palabra de la NVM de un retimer.
    fn retimer_nvm(&mut self, a: Ad, n: u8, desde: u32) -> Result<u32, Fallo> {
        let con = Destino::Retimer(n);
        self.lateral_escribir1(a, con, reg::METADATO, desde & 0x00FF_FFFC | 1 << 24)?;
        self.lateral_op(a, con, op::NVM_LEER, 500)?;
        self.lateral_leer1(a, con, reg::DATOS)
    }
}

/// Para mostrar.
pub(crate) fn describir(x: &Enrutador) -> impl Iterator<Item = alloc::string::String> + '_ {
    x.retimers.iter().map(|r| {
        format!(
            "retimer {} en el puerto {}: {:04x}:{:04x}{}",
            r.indice,
            r.puerto,
            r.marca,
            r.modelo,
            r.nvm.map_or(alloc::string::String::new(), |(a, b)| format!(", NVM {:x}.{:x}", a, b))
        )
    })
}
