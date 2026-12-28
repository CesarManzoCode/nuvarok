//! La búsqueda que hace el equipo en los chips cuyo firmware no busca solo:
//! la cola de canales, la petición de sonda y la baliza con su mapa TIM.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use controlador::familias::wifi::{Baliza, Banda, Buscar, CapacidadesBanda, Mac};

/// Una búsqueda recorriendo canales.
pub struct Recorrido {
    pub que: Buscar,
    pub canales: VecDeque<(u16, bool)>,
    /// El número de secuencia de las sondas.
    pub secuencia: u16,
    /// Cuándo se pasa al canal siguiente (reloj monótono, ns).
    pub plazo: i64,
}

impl Recorrido {
    pub fn nuevo(que: &Buscar) -> Recorrido {
        Recorrido { que: que.clone(), canales: que.canales.iter().copied().collect(), secuencia: 0, plazo: 0 }
    }

    /// La petición de sonda de un canal de la banda `b`, para la red `nombre`.
    pub fn sonda(&mut self, propia: Mac, nombre: &[u8], b: &CapacidadesBanda) -> Vec<u8> {
        self.secuencia = (self.secuencia + 1) & 0xfff;
        let que = &self.que;
        let mac = if que.mac == [0; 6] { propia } else { que.mac };
        let destino = if que.bssid == [0; 6] { [0xff; 6] } else { que.bssid };
        let mut t = Vec::with_capacity(128);
        t.extend_from_slice(&[0x40, 0, 0, 0]);
        t.extend_from_slice(&destino);
        t.extend_from_slice(&mac);
        t.extend_from_slice(&destino);
        t.extend_from_slice(&(self.secuencia << 4).to_le_bytes());
        let n = nombre.len().min(32);
        t.extend_from_slice(&[0, n as u8]);
        t.extend_from_slice(&nombre[..n]);
        // Tasas admitidas (IEEE 802.11-2020, 9.4.2.3 y 9.4.2.11).
        if b.banda == Banda::G2 {
            t.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24, 50, 4, 0x30, 0x48, 0x60, 0x6c]);
        } else {
            t.extend_from_slice(&[1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
        }
        if let Some(ht) = &b.ht {
            t.extend_from_slice(&[45, 26]);
            t.extend_from_slice(ht);
        }
        if let Some(vht) = &b.vht {
            t.extend_from_slice(&[191, 12]);
            t.extend_from_slice(vht);
        }
        let i = Banda::TODAS.iter().position(|x| *x == b.banda).unwrap_or(0);
        if let Some(extra) = que.extra.get(i) {
            t.extend_from_slice(extra);
        }
        t
    }
}

/// La baliza completa: la cabeza, el mapa TIM del momento y la cola.
pub fn baliza_con_tim(b: &Baliza, tim: &[u8; 251]) -> Vec<u8> {
    let primero = tim.iter().position(|x| *x != 0).map(|p| p & !1).unwrap_or(0);
    let ultimo = tim.iter().rposition(|x| *x != 0).unwrap_or(primero).max(primero);
    let mapa = tim.get(primero..=ultimo).unwrap_or(&[0]);
    let mut t = b.cabeza.clone();
    t.extend_from_slice(&[5, (mapa.len() + 3).min(254) as u8, 0, b.dtim.max(1), primero as u8]);
    t.extend_from_slice(mapa);
    t.extend_from_slice(&b.cola);
    t
}
