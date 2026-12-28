//! La caché de GATT (Core 5.4, volumen 3, parte G, 2.5.2 y 7.3): los servicios
//! de un aparato emparejado se guardan y no se vuelven a descubrir mientras su
//! «Database Hash» sea el mismo y no avise «Service Changed».

use alloc::vec::Vec;

use bluetooth_pila::datos::{Lector, Uuid};
use bluetooth_pila::gatt::{CaracteristicaRemota, ServicioRemoto};

pub const SERVICIO_GATT: Uuid = Uuid::de16(0x1801);
pub const SERVICIO_CAMBIADO: Uuid = Uuid::de16(0x2a05);
pub const HUELLA_DE_BASE: Uuid = Uuid::de16(0x2b2a);

/// Aparatos que se recuerdan como mucho.
const MAXIMO: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entrada {
    pub bytes: [u8; 6],
    pub tipo: u8,
    /// El «Database Hash» del otro, o vacío si no lo tiene.
    pub huella: Vec<u8>,
    pub servicios: Vec<ServicioRemoto>,
}

#[derive(Default)]
pub struct Cache(pub Vec<Entrada>);

impl Cache {
    pub fn buscar(&self, bytes: [u8; 6], tipo: u8) -> Option<&Entrada> {
        self.0.iter().find(|e| e.bytes == bytes && e.tipo == tipo)
    }

    pub fn quitar(&mut self, bytes: [u8; 6], tipo: u8) {
        self.0.retain(|e| e.bytes != bytes || e.tipo != tipo);
    }

    pub fn poner(&mut self, e: Entrada) {
        self.quitar(e.bytes, e.tipo);
        if self.0.len() >= MAXIMO {
            self.0.remove(0);
        }
        self.0.push(e);
    }

    /// Versión 1: cuenta (u16) y cada entrada.
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = Vec::from([1u8]);
        v.extend_from_slice(&(self.0.len() as u16).to_le_bytes());
        for e in &self.0 {
            v.extend_from_slice(&e.bytes);
            v.push(e.tipo);
            v.push(e.huella.len().min(255) as u8);
            v.extend_from_slice(&e.huella[..e.huella.len().min(255)]);
            v.extend_from_slice(&(e.servicios.len() as u16).to_le_bytes());
            for s in &e.servicios {
                v.extend_from_slice(&s.uuid.0.to_le_bytes());
                v.extend_from_slice(&s.inicio.to_le_bytes());
                v.extend_from_slice(&s.fin.to_le_bytes());
                v.extend_from_slice(&(s.caracteristicas.len() as u16).to_le_bytes());
                for c in &s.caracteristicas {
                    v.extend_from_slice(&c.uuid.0.to_le_bytes());
                    v.push(c.propiedades);
                    v.extend_from_slice(&c.declaracion.to_le_bytes());
                    v.extend_from_slice(&c.valor.to_le_bytes());
                    v.extend_from_slice(&c.cccd.unwrap_or(0).to_le_bytes());
                    v.push(c.descriptores.len().min(255) as u8);
                    for (h, u) in c.descriptores.iter().take(255) {
                        v.extend_from_slice(&h.to_le_bytes());
                        v.extend_from_slice(&u.0.to_le_bytes());
                    }
                }
            }
        }
        v
    }

    pub fn de_bytes(datos: &[u8]) -> Option<Cache> {
        let mut l = Lector::nuevo(datos);
        if l.u8()? != 1 {
            return None;
        }
        let uuid = |l: &mut Lector| l.arreglo::<16>().map(|b| Uuid(u128::from_le_bytes(b)));
        let n = l.u16()?;
        let mut cache = Cache::default();
        for _ in 0..n {
            let bytes = l.arreglo::<6>()?;
            let tipo = l.u8()?;
            let largo = l.u8()?;
            let huella = l.bytes(largo.into())?.to_vec();
            let mut servicios = Vec::new();
            for _ in 0..l.u16()? {
                let mut s = ServicioRemoto { uuid: uuid(&mut l)?, inicio: l.u16()?, fin: l.u16()?, caracteristicas: Vec::new() };
                for _ in 0..l.u16()? {
                    let (u, propiedades, declaracion, valor, cccd) = (uuid(&mut l)?, l.u8()?, l.u16()?, l.u16()?, l.u16()?);
                    let mut descriptores = Vec::new();
                    for _ in 0..l.u8()? {
                        descriptores.push((l.u16()?, uuid(&mut l)?));
                    }
                    s.caracteristicas.push(CaracteristicaRemota {
                        uuid: u,
                        propiedades,
                        declaracion,
                        valor,
                        cccd: (cccd != 0).then_some(cccd),
                        descriptores,
                    });
                }
                servicios.push(s);
            }
            cache.0.push(Entrada { bytes, tipo, huella, servicios });
        }
        Some(cache)
    }
}
