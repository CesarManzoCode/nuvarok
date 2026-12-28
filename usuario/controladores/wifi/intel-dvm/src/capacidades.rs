//! Lo que se anuncia que el chip sabe: 802.11n y, si el firmware y la tarjeta
//! dejan, un punto de acceso junto a la conexión.

use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Reparto, descarga, sabe};

use crate::chip::Chip;

/// Las de 802.11b y las OFDM, en el orden de `TASAS_LEGADAS`.
const TODAS: u16 = 0x0fff;
const SOLO_OFDM: u16 = 0x0ff0;
/// Las del punto propio: los números de estación que el firmware le deja.
const CLIENTES: u16 = 12;
/// Lo que ocupan en la sonda la cabecera, el nombre y las tasas.
const SONDA_PROPIA: u32 = 24 + 34 + 16;

/// El elemento de 802.11n.
fn ht(tx: u8, rx: u8, diversidad: bool) -> [u8; 26] {
    let t = (tx.count_ones() as u8).max(1);
    // Con diversidad las dos antenas oyen el mismo flujo.
    let n = if diversidad { 1 } else { (rx.count_ones() as u8).clamp(1, 3) };
    let mut b = [0u8; 26];
    // 40 MHz, DSSS en 40, todas las antenas siempre despiertas, preámbulo solo de
    // 802.11n, y GI corto en 20 y en 40.
    let info = 0x1000u16 | 0xc | 0x10 | 0x20 | 0x40 | 0x2;
    b[..2].copy_from_slice(&info.to_le_bytes());
    // 64 KiB por agregación, 4 µs entre tramas.
    b[2] = 3 | 5 << 2;
    for f in b.iter_mut().skip(3).take(usize::from(n)) {
        *f = 0xff;
    }
    b[13..15].copy_from_slice(&(150 * u16::from(n)).to_le_bytes());
    b[15] = 1;
    if t != n {
        b[15] |= 1 << 1 | (t - 1) << 2;
    }
    b
}

impl Chip {
    /// Las antenas de la tarjeta: las que fija el modelo o las que dice la fábrica.
    pub fn elegir_antenas(&mut self) {
        let (tx, rx) = self.m.antenas;
        self.antenas_tx = if tx != 0 { tx } else { self.fab.tx }.max(1);
        self.antenas_rx = if rx != 0 { rx } else { self.fab.rx }.max(1);
    }

    pub fn armar_capacidades(&mut self) {
        let n = self.m.n && self.fab.n;
        let elemento = n.then(|| ht(self.antenas_tx, self.antenas_rx, self.m.diversidad));
        let hay = [(Banda::G2, self.fab.g2, TODAS), (Banda::G5, self.fab.g5, SOLO_OFDM)];
        let bandas: Vec<_> = hay
            .into_iter()
            .filter(|h| h.1)
            .map(|(banda, _, tasas)| CapacidadesBanda { banda, canales: self.fab.canales_de(banda), tasas, ht: elemento, vht: None, he: None, he_6ghz: None, eht: None })
            .filter(|b| !b.canales.is_empty())
            .collect();
        let mut puede = sabe::MONITOR | sabe::INYECTAR;
        let mut juntas = Vec::from([Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 }]);
        if self.pan {
            puede |= sabe::PUNTO_ACCESO | sabe::CAMBIO_CANAL;
            // El punto y la estación, en el mismo canal.
            juntas.push(Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 });
        }
        if self.u.banderas & 1 << 2 != 0 {
            puede |= sabe::GESTION_PROTEGIDA;
        }
        self.caps = Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::BUSQUEDA | descarga::TASA | descarga::AHORRO | descarga::BALIZA | descarga::VIGILA_BALIZAS | descarga::NUMERA,
            sabe: puede,
            bandas,
            // TKIP, WEP y BIP los hace el servicio.
            cifrados: Vec::from([Cifrado::Ccmp128]),
            combinaciones: juntas,
            antenas_tx: self.antenas_tx,
            antenas_rx: self.antenas_rx,
            nombres_por_busqueda: 20,
            extra_busqueda: self.u.sonda_max.saturating_sub(SONDA_PROPIA).min(u32::from(u16::MAX)) as u16,
            hueco: 0,
            ventana_rx: 64,
            ventana_tx: 63,
            intentos_tasa: 0,
            mtu_maximo: 1500,
            max_estaciones: if self.pan { CLIENTES } else { 0 },
            enlaces: 1,
            eml: 0,
            mld: 0,
            pais: None,
            region_propia: false,
            radar_ancho_max: None,
        };
    }
}
