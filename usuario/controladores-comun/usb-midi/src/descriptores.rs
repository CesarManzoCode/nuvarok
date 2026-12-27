//! El descriptor de configuración crudo, alternativa por alternativa. Hace falta
//! además de `AparatoUsb::interfaces` porque los descriptores de clase de un
//! punto se entienden por el punto al que siguen, y el de un punto de audio trae
//! `bRefresh` y `bSynchAddress`.

use alloc::vec::Vec;

const INTERFAZ: u8 = 4;
const PUNTO: u8 = 5;

pub struct PuntoCrudo {
    pub direccion: u8,
    pub atributos: u8,
    /// `wMaxPacketSize` tal como viene.
    pub paquete: u16,
    pub intervalo: u8,
    /// `bRefresh` y `bSynchAddress` de un punto de audio (0 si no los trae).
    pub refresco: u8,
    pub sincronia: u8,
    /// Los descriptores que siguen a este punto.
    pub extra: Vec<Vec<u8>>,
}

pub struct Alterna {
    pub interfaz: u8,
    pub alternativa: u8,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    /// Índice del texto de la interfaz.
    pub nombre: u8,
    /// Los descriptores entre el de la interfaz y el primer punto.
    pub extra: Vec<Vec<u8>>,
    pub puntos: Vec<PuntoCrudo>,
}

/// Lo que no cabe o está mal formado termina el recorrido ahí: es dato del
/// aparato.
pub fn alternas(configuracion: &[u8]) -> Vec<Alterna> {
    let mut todas: Vec<Alterna> = Vec::new();
    let mut resto = configuracion;
    while let Some(&primero) = resto.first() {
        let largo = usize::from(primero);
        if largo < 2 || largo > resto.len() {
            break;
        }
        let (d, sigue) = resto.split_at(largo);
        resto = sigue;
        match (d[1], d.len()) {
            (INTERFAZ, 9..) => todas.push(Alterna {
                interfaz: d[2],
                alternativa: d[3],
                clase: d[5],
                subclase: d[6],
                protocolo: d[7],
                nombre: d[8],
                extra: Vec::new(),
                puntos: Vec::new(),
            }),
            (PUNTO, 7..) => {
                if let Some(a) = todas.last_mut() {
                    a.puntos.push(PuntoCrudo {
                        direccion: d[2],
                        atributos: d[3],
                        paquete: u16::from_le_bytes([d[4], d[5]]),
                        intervalo: d[6],
                        refresco: d.get(7).copied().unwrap_or(0),
                        sincronia: d.get(8).copied().unwrap_or(0),
                        extra: Vec::new(),
                    });
                }
            }
            // La configuración (2) y las asociaciones (11) no son de ninguna.
            (2 | 11, _) => {}
            _ => {
                if let Some(a) = todas.last_mut() {
                    match a.puntos.last_mut() {
                        Some(p) => p.extra.push(Vec::from(d)),
                        None => a.extra.push(Vec::from(d)),
                    }
                }
            }
        }
    }
    todas
}
