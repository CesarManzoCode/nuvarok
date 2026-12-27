//! Qué tramas llegan a la QP de reparto. Hay tres formas según quién maneja:
//! la función física escribe las tablas de grupos, una virtual las pide con
//! `QP_ATTACH`, y con reglas del firmware se registran una por una.
//!
//! En las tablas, el único que escribe es este módulo: en cada cambio se
//! arman de nuevo enteras.

use alloc::vec::Vec;

use controlador::Fallo;

use crate::hcr::{Ordenes, op, p8, p16, p32};
use crate::recursos::Direccion;

/// Entradas de grupo: la mitad son cabezas (MGM) y la mitad colas (AMGM).
const GRUPOS: u32 = 1024;
const CABEZAS: u32 = GRUPOS / 2;
const ENTRADA: usize = 1024;
const PROTO_ETH: u32 = 1;
const UC: u8 = 1;
const MC: u8 = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Caso {
    Uc([u8; 6]),
    Mc([u8; 6]),
    TodoUc,
    TodoMc,
}

pub struct Grupos {
    modo: Direccion,
    puerto: u8,
    qpn: u32,
    hash_mc: bool,
    /// Tablas: las cabezas escritas y los comodines puestos.
    cabezas: Vec<u32>,
    comodin: [bool; 2],
    /// Virtual y reglas: lo puesto, con su registro.
    puestos: Vec<(Caso, u64)>,
}

impl Grupos {
    pub fn nuevo(modo: Direccion, puerto: u8, qpn: u32, hash_mc: bool) -> Grupos {
        Grupos { modo, puerto, qpn, hash_mc, cabezas: Vec::new(), comodin: [false; 2], puestos: Vec::new() }
    }

    fn gid(&self, mac: &[u8; 6], direccion: u8) -> [u8; 16] {
        let mut g = [0u8; 16];
        g[5] = self.puerto;
        g[7] = direccion << 1;
        g[10..].copy_from_slice(mac);
        g
    }

    /// Deja puestos exactamente `casos`.
    pub fn aplicar(&mut self, o: &mut Ordenes, casos: &[Caso]) -> Result<(), Fallo> {
        match self.modo {
            Direccion::Tablas => self.tablas(o, casos),
            Direccion::Virtual | Direccion::Reglas => self.uno_a_uno(o, casos),
        }
    }

    fn escribir(&self, o: &mut Ordenes, indice: u32, siguiente: u32, gid: Option<&[u8; 16]>) -> Result<(), Fallo> {
        let mut e = alloc::vec![0u8; ENTRADA];
        if let Some(g) = gid {
            p32(&mut e, 0, siguiente << 6);
            p32(&mut e, 4, 1 | PROTO_ETH << 30);
            e[16..32].copy_from_slice(g);
            p32(&mut e, 32, self.qpn);
        }
        o.con_entrada(op::WRITE_MCG, 0, indice, &e)
    }

    fn tablas(&mut self, o: &mut Ordenes, casos: &[Caso]) -> Result<(), Fallo> {
        // Cadenas por cabeza.
        let mut cadenas: Vec<(u32, Vec<[u8; 16]>)> = Vec::new();
        for c in casos {
            let gid = match c {
                Caso::Uc(m) => self.gid(m, UC),
                Caso::Mc(m) => self.gid(m, MC),
                _ => continue,
            };
            let h = o.entrada_inmediata(op::MGID_HASH, u8::from(self.hash_mc), 0, &gid)? as u32 & 0xffff;
            if h >= CABEZAS {
                return Err(Fallo::protocolo("un hash de grupo fuera de la tabla"));
            }
            match cadenas.iter_mut().find(|(c, _)| *c == h) {
                Some((_, v)) => {
                    if !v.contains(&gid) {
                        v.push(gid);
                    }
                }
                None => cadenas.push((h, alloc::vec![gid])),
            }
        }
        // Primero las colas, del final hacia la cabeza.
        let mut libre = CABEZAS;
        for (h, v) in &cadenas {
            let mut siguiente = 0;
            for g in v.iter().skip(1).rev() {
                if libre >= GRUPOS {
                    return Err(Fallo::protocolo("no entran más direcciones en la tabla de grupos"));
                }
                self.escribir(o, libre, siguiente, Some(g))?;
                siguiente = libre;
                libre += 1;
            }
            self.escribir(o, *h, siguiente, v.first())?;
        }
        for h in core::mem::take(&mut self.cabezas) {
            if !cadenas.iter().any(|(c, _)| *c == h) {
                self.escribir(o, h, 0, None)?;
            }
        }
        self.cabezas = cadenas.iter().map(|(h, _)| *h).collect();
        // Los comodines: una entrada aparte por dirección y puerto.
        for (i, (caso, direccion)) in [(Caso::TodoMc, MC), (Caso::TodoUc, UC)].into_iter().enumerate() {
            let quiere = casos.contains(&caso);
            if quiere == self.comodin[i] {
                continue;
            }
            let mut e = alloc::vec![0u8; ENTRADA];
            p32(&mut e, 4, u32::from(quiere) | PROTO_ETH << 30);
            if quiere {
                p32(&mut e, 32, self.qpn);
            }
            let en = u32::from(self.puerto) << 16 | u32::from(direccion) << 1;
            o.con_entrada(op::WRITE_MCG, 1, en, &e)?;
            self.comodin[i] = quiere;
        }
        Ok(())
    }

    fn poner(&self, o: &mut Ordenes, caso: Caso) -> Result<u64, Fallo> {
        if self.modo == Direccion::Virtual {
            match caso {
                Caso::Uc(m) => self.enganchar(o, self.gid(&m, UC), 1)?,
                Caso::Mc(m) => self.enganchar(o, self.gid(&m, MC), 1)?,
                Caso::TodoUc => self.comodin_virtual(o, UC, 1)?,
                Caso::TodoMc => self.comodin_virtual(o, MC, 1)?,
            }
            return Ok(0);
        }
        // Control (16 bytes) y, si es por dirección, la especificación Ethernet (48).
        let mut r = [0u8; 64];
        let (tipo, mac) = match caso {
            Caso::Uc(m) | Caso::Mc(m) => (0u8, Some(m)),
            Caso::TodoUc => (1, None),
            Caso::TodoMc => (3, None),
        };
        // Prioridad del dominio de la placa; permite el lazo interno.
        p16(&mut r, 0, 0x5000);
        p8(&mut r, 2, tipo);
        p8(&mut r, 3, 1 << 3);
        p8(&mut r, 7, self.puerto);
        p32(&mut r, 8, self.qpn);
        let largo = match mac {
            Some(m) => {
                p8(&mut r, 16, 48 / 4);
                p16(&mut r, 18, 0xe001);
                r[26..32].copy_from_slice(&m);
                r[34..40].fill(0xff);
                64
            }
            None => 16,
        };
        o.entrada_inmediata(op::FLOW_STEERING_ATTACH, 0, largo as u32 / 4, &r[..largo])
    }

    fn quitar_uno(&self, o: &mut Ordenes, caso: Caso, registro: u64) -> Result<(), Fallo> {
        if self.modo == Direccion::Reglas {
            return o.simple(op::FLOW_STEERING_DETACH, 0, 0, registro);
        }
        match caso {
            Caso::Uc(m) => self.enganchar(o, self.gid(&m, UC), 0),
            Caso::Mc(m) => self.enganchar(o, self.gid(&m, MC), 0),
            Caso::TodoUc => self.comodin_virtual(o, UC, 0),
            Caso::TodoMc => self.comodin_virtual(o, MC, 0),
        }
    }

    fn enganchar(&self, o: &mut Ordenes, gid: [u8; 16], poner: u8) -> Result<(), Fallo> {
        o.con_entrada(op::QP_ATTACH, poner, self.qpn | PROTO_ETH << 28, &gid)
    }

    fn comodin_virtual(&self, o: &mut Ordenes, direccion: u8, poner: u8) -> Result<(), Fallo> {
        let quien = u64::from(self.qpn) | u64::from(self.puerto) << 62;
        o.simple(op::PROMISC, poner, u32::from(direccion), quien)
    }

    fn uno_a_uno(&mut self, o: &mut Ordenes, casos: &[Caso]) -> Result<(), Fallo> {
        let viejos = core::mem::take(&mut self.puestos);
        for (c, registro) in viejos {
            if casos.contains(&c) {
                self.puestos.push((c, registro));
            } else {
                self.quitar_uno(o, c, registro)?;
            }
        }
        for &c in casos {
            if !self.puestos.iter().any(|(p, _)| *p == c) {
                let registro = self.poner(o, c)?;
                self.puestos.push((c, registro));
            }
        }
        Ok(())
    }
}
