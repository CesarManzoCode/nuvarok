//! Lo que se anuncia que el chip sabe: los elementos HT, VHT, HE y EHT de cada
//! banda, según su radio, sus antenas y lo que tenga habilitado de fábrica.

use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Reparto, descarga, sabe};
use intel_wifi::Familia;

use crate::chip::Chip;
use crate::modelos::{FormaNvm, Radio};
use crate::region::{Tope, canales};

/// Las de 802.11b y las OFDM, en el orden de `TASAS_LEGADAS`.
const TODAS: u16 = 0x0fff;
const SOLO_OFDM: u16 = 0x0ff0;

/// Lo que decide los elementos de una banda.
struct Hay {
    banda: Banda,
    tx: u8,
    rx: u8,
    ancho: u16,
    familia: Familia,
    radio: Radio,
    una_tx: bool,
    banda6: bool,
    recortado: bool,
}

impl Hay {
    fn flujos_tx(&self) -> u8 {
        (self.tx.count_ones() as u8).max(1)
    }

    fn flujos_rx(&self) -> u8 {
        (self.rx.count_ones() as u8).max(1)
    }

    fn dos(&self) -> bool {
        self.tx & 3 == 3 && self.rx & 3 == 3
    }

    fn ht(&self, ldpc: bool) -> [u8; 26] {
        let mut b = [0u8; 26];
        // 40 MHz, DSSS en 40, todas las antenas siempre despiertas, GI corto en 20 y
        // en 40, y STBC de un flujo.
        let mut info = 0x1000u16 | 0x100 | 0xc | 0x20 | 0x40 | 0x2;
        if self.tx.count_ones() > 1 && !self.una_tx {
            info |= 0x80;
        }
        if ldpc {
            info |= 1;
        }
        if self.familia >= Familia::S9000 {
            // A-MSDU de 7935 bytes.
            info |= 0x800;
        }
        b[..2].copy_from_slice(&info.to_le_bytes());
        // 64 KiB por agregación, 4 µs entre tramas.
        b[2] = 3 | 5 << 2;
        let n = self.flujos_rx();
        for f in b.iter_mut().skip(3).take(usize::from(n.min(4))) {
            *f = 0xff;
        }
        b[13..15].copy_from_slice(&(150 * u16::from(n)).to_le_bytes());
        b[15] = 1;
        let t = self.flujos_tx();
        if t != n {
            b[15] |= 1 << 1 | (t - 1) << 2;
        }
        b
    }

    fn vht(&self, ldpc: bool, mu: bool) -> [u8; 12] {
        let mut cap = 0x20u32 | 0x100 | 0x1000 | 3 << 13 | 7 << 23;
        if self.ancho >= 160 {
            cap |= 0x4 | 0x40;
        }
        if ldpc {
            cap |= 0x10;
        }
        if mu {
            cap |= 0x10_0000;
        }
        if self.tx.count_ones() > 1 {
            cap |= 0x80;
        } else {
            cap |= 0x2000_0000;
        }
        if self.familia >= Familia::S9000 {
            // Tramas de 11454 bytes.
            cap |= 2;
        }
        let mut mapa_rx = 0xfffau16;
        let mut mapa_tx = 0xfffau16;
        if self.flujos_rx() == 1 {
            mapa_rx |= 3 << 2;
            cap |= 0x1000_0000;
        }
        if self.flujos_tx() == 1 || self.una_tx {
            mapa_tx |= 3 << 2;
        }
        let mut b = [0u8; 12];
        b[..4].copy_from_slice(&cap.to_le_bytes());
        b[4..6].copy_from_slice(&mapa_rx.to_le_bytes());
        b[8..10].copy_from_slice(&mapa_tx.to_le_bytes());
        // Entiende el NSS extendido en el ancho.
        b[10..12].copy_from_slice(&(1u16 << 13).to_le_bytes());
        b
    }

    fn he(&self, eht: bool) -> Vec<u8> {
        let g2 = self.banda == Banda::G2;
        let ab = self.dos();
        let extension = match self.banda {
            Banda::G2 => 0x18,
            Banda::G6 if eht => 0x10,
            _ => 0x08,
        };
        let mut v: Vec<u8> = Vec::from([0x01, 0x78, 0x20, 0x82 | extension, 0xc0, 0xab]);
        let ancho160 = !g2 && self.ancho >= 160;
        let mut fisica = [
            if g2 { 0x02 } else if ancho160 { 0x0c } else { 0x04 },
            0x3f,
            0x0a | if ab { 0x04 } else { 0 } | if self.familia >= Familia::Ax210 { 0x40 } else { 0 },
            0x09,
            0xfd,
            if ab { 0x09 } else { 0 },
            0x8c,
            0x06 | if ab { 0x10 } else { 0x08 },
            0x0e,
            0xfc,
            0x01,
        ];
        if self.radio == Radio::Hr {
            // No llega a 1024-QAM en canales de menos de 242 tonos.
            fisica[9] &= !0x0c;
        }
        if !ab {
            fisica[1] &= !0x80;
            fisica[2] &= !0x01;
        }
        v.extend_from_slice(&fisica);
        let uno = |flujos: u8| if flujos == 1 { 0xfffeu16 } else { 0xfffa };
        let (rx, tx) = (uno(self.flujos_rx()), uno(if self.una_tx { 1 } else { self.flujos_tx() }));
        for _ in 0..if ancho160 { 2 } else { 1 } {
            v.extend_from_slice(&rx.to_le_bytes());
            v.extend_from_slice(&tx.to_le_bytes());
        }
        // Los umbrales a partir de los que necesita relleno de 8 y de 16 µs.
        v.extend_from_slice(&[0x61, 0x1c, 0xc7, 0x71]);
        v
    }

    fn eht(&self) -> Vec<u8> {
        let ab = self.dos();
        let a320 = self.banda == Banda::G6 && self.ancho >= 320 && !self.recortado;
        let mut v: Vec<u8> = Vec::from([if self.banda == Banda::G2 { 0x82 } else { 0x02 }, 0]);
        let dos = |si: u8, no: u8| if ab { si } else { no };
        v.extend_from_slice(&[
            0xcc | if a320 { 0x02 } else { 0 },
            0x1f | if a320 { 0xe0 } else { 0 },
            dos(0x49, 0) & if a320 { 0xff } else { 0x3f },
            0x20,
            0x08 | dos(0x10, 0),
            0x66,
            0,
            0,
            if self.recortado { 0x01 } else { 0x03 },
        ]);
        let mcs = if self.flujos_rx() == 1 { 0x11u8 } else { 0x22 };
        let alto = if self.recortado { 0 } else { mcs };
        let anchos = match self.banda {
            Banda::G2 => 1,
            _ if a320 => 3,
            _ if self.ancho >= 160 => 2,
            _ => 1,
        };
        for _ in 0..anchos {
            v.extend_from_slice(&[mcs, mcs, alto]);
        }
        v
    }
}

impl Chip {
    /// Rehace lo anunciado de cada banda con estos canales.
    pub fn poner_canales(&mut self, lista: Vec<(Banda, CanalChip)>) {
        let mut bandas = Vec::new();
        for banda in Banda::TODAS {
            let habilitada = match banda {
                Banda::G2 => self.nvm.g2,
                Banda::G5 => self.nvm.g5,
                Banda::G6 => self.m.banda6 && self.nvm.ax,
            };
            let suyos: Vec<CanalChip> = lista.iter().filter(|c| c.0 == banda).map(|c| c.1).collect();
            if !habilitada || suyos.is_empty() {
                continue;
            }
            let hay = Hay {
                banda,
                tx: self.antenas_tx,
                rx: self.antenas_rx,
                ancho: self.m.ancho_max,
                familia: self.m.mac.familia,
                radio: self.m.radio,
                una_tx: self.m.una_tx,
                banda6: self.m.banda6,
                recortado: self.recortado,
            };
            let seis = banda == Banda::G6;
            let ax = self.nvm.ax && self.nuevo() && self.m.radio != Radio::Jf;
            let eht = ax && self.m.eht;
            // En los que no agregan más de un flujo se anuncia lo que reciben.
            let patrones = if hay.banda6 { 0x1000u16 | 0x2000 } else { 0 };
            bandas.push(CapacidadesBanda {
                banda,
                canales: suyos,
                tasas: if banda == Banda::G2 { TODAS } else { SOLO_OFDM },
                ht: (!seis && self.nvm.n).then(|| hay.ht(self.m.ldpc)),
                vht: (banda == Banda::G5 && self.nvm.ac).then(|| hay.vht(self.m.ldpc, self.m.mu_mimo)),
                he: ax.then(|| hay.he(eht)),
                he_6ghz: (seis && ax).then_some(5 | 7 << 3 | 2 << 6 | 3 << 9 | patrones),
                eht: eht.then(|| hay.eht()),
            });
        }
        self.caps.bandas = bandas;
    }

    /// Todo lo que se anuncia, tras leer la memoria de fábrica.
    pub fn armar_capacidades(&mut self) {
        let nuevo = self.nuevo();
        if !self.region_propia() {
            let marcas = self.nvm.canales.clone();
            let lista = canales(&marcas, Tope::default(), self.m.nvm);
            self.poner_canales(lista);
        }
        let mfp = nuevo || self.u.banderas & 1 << 2 != 0;
        let varios = self.siete() && self.m.eht;
        // TKIP y WEP los hace el servicio donde el equipo prepara cada trama.
        let mut cifrados = Vec::from([Cifrado::Ccmp128]);
        if nuevo || self.m.mac.familia >= Familia::S9000 {
            cifrados.extend([Cifrado::Gcmp128, Cifrado::Gcmp256]);
        }
        if nuevo {
            cifrados.push(Cifrado::Tkip);
        }
        if mfp {
            cifrados.push(Cifrado::BipCmac128);
        }
        if nuevo || mfp && self.m.mac.familia >= Familia::S9000 {
            cifrados.extend([Cifrado::BipGmac128, Cifrado::BipGmac256]);
        }
        let mut hace = descarga::BUSQUEDA | descarga::TASA | descarga::AHORRO | descarga::BALIZA | descarga::VIGILA_BALIZAS;
        if !nuevo {
            hace |= descarga::NUMERA;
        }
        let mut puede = sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | sabe::CAMBIO_CANAL | sabe::UAPSD;
        if mfp {
            puede |= sabe::GESTION_PROTEGIDA;
        }
        if nuevo && self.u.capa(100) {
            puede |= sabe::BALIZA_PROTEGIDA;
        }
        if self.m.mac.familia >= Familia::S9000 {
            puede |= sabe::AMSDU_EN_AMPDU;
        }
        if self.sabe_velar() {
            puede |= sabe::DESPERTAR;
            hace |= descarga::GRUPO_DORMIDO;
        }
        if varios {
            puede |= sabe::MULTIENLACE;
        }
        if nuevo && self.u.version_aviso(6, 0xfb, 0) != 0 {
            puede |= sabe::OCUPACION;
        }
        let ventana = match (nuevo, varios, self.nvm.ax) {
            (true, true, _) => 512,
            (true, _, true) => 256,
            _ => 64,
        };
        let bandas = core::mem::take(&mut self.caps.bandas);
        self.caps = Capacidades {
            reparto: Reparto::Equipo,
            descarga: hace,
            sabe: puede,
            bandas,
            cifrados,
            combinaciones: [
                Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
                // El punto y la estación, en el mismo canal.
                Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 },
            ]
            .into(),
            antenas_tx: self.antenas_tx,
            antenas_rx: self.antenas_rx,
            nombres_por_busqueda: 20,
            extra_busqueda: 140,
            hueco: 0,
            ventana_rx: ventana,
            ventana_tx: ventana,
            intentos_tasa: 0,
            mtu_maximo: 1500,
            max_estaciones: (if self.u.estaciones == 0 { 16 } else { self.u.estaciones.min(32) } as u16).saturating_sub(4),
            enlaces: if varios { 2 } else { 1 },
            // EMLSR, con 32 µs de relleno y 64 para cambiar de enlace.
            eml: if varios { 1 | 1 << 1 | 3 << 4 } else { 0 },
            mld: if varios { 1 } else { 0 },
            pais: self.pais.iter().all(u8::is_ascii_alphabetic).then_some(self.pais),
            region_propia: self.region_propia(),
            radar_ancho_max: None,
        };
        if self.m.nvm == FormaNvm::Sdp || self.nvm.un_flujo {
            self.diario.anotar("de fábrica usa un solo flujo");
        }
    }

    /// Las antenas que quedan de lo que trae el chip, lo que admite el firmware y
    /// lo que esté habilitado de fábrica.
    pub fn elegir_antenas(&mut self) {
        let radio = self.u.radio.unwrap_or(0x33 << 16);
        let (ftx, frx) = ((radio >> 16 & 0xf) as u8, (radio >> 20 & 0xf) as u8);
        let y = |a: u8, b: u8| match (a & b, a) {
            (0, 0) => b,
            (0, a) => a,
            (c, _) => c,
        };
        self.antenas_tx = y(self.nvm.tx, ftx).max(1);
        self.antenas_rx = y(self.nvm.rx, frx).max(1);
        if self.nvm.un_flujo {
            self.antenas_tx &= self.antenas_tx.wrapping_neg();
            self.antenas_rx &= self.antenas_rx.wrapping_neg();
        }
    }
}
