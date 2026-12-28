//! Las tablas en memoria del MAC de herencia Ralink (RT2800, MT7601U y
//! MT76x2): estaciones, claves por estación y claves compartidas por BSS.
//! Cada familia las tiene en otras direcciones; la forma es la misma.

use controlador::familias::wifi::{Cifrado, Edca, Mac};

use crate::registros::Bus;

/// Dónde está cada tabla.
#[derive(Clone, Copy)]
pub struct Tablas {
    pub estaciones: u32,
    pub claves: u32,
    pub iv: u32,
    pub atributos: u32,
    /// Claves compartidas de los BSS 0 a 7 y 8 a 15.
    pub compartidas: [u32; 2],
    /// El cifrado de cada una.
    pub modos: [u32; 2],
    /// Si hay un bit por fila para retener lo que va a ella.
    pub retencion: Option<u32>,
    /// Filas de la tabla de estaciones con dirección.
    pub filas: u16,
}

/// MT7601U y MT76x2.
pub const MEDIATEK: Tablas = Tablas {
    estaciones: 0x1800,
    claves: 0x8000,
    iv: 0xa000,
    atributos: 0xa800,
    compartidas: [0xac00, 0xb400],
    modos: [0xb000, 0xb3f0],
    retencion: Some(0x106c),
    filas: 128,
};

/// RT2800 y sus sucesores.
pub const RALINK: Tablas = Tablas {
    estaciones: 0x1800,
    claves: 0x4000,
    iv: 0x6000,
    atributos: 0x6800,
    compartidas: [0x6c00, 0x6c00],
    modos: [0x7000, 0x7000],
    retencion: None,
    filas: 128,
};

/// La fila de «ninguna».
pub const SIN_FILA: u8 = 0xff;

/// La fila de grupo de la interfaz de índice `bss`.
pub fn fila_de_grupo(bss: u8) -> u8 {
    254 - (bss & 7)
}

/// El número del chip de cada cifrado que hace solo.
pub fn codigo_de_cifrado(c: Cifrado) -> Option<u32> {
    match c {
        Cifrado::Wep40 => Some(1),
        Cifrado::Wep104 => Some(2),
        Cifrado::Tkip => Some(3),
        Cifrado::Ccmp128 => Some(4),
        _ => None,
    }
}

/// Lo que el chip necesita para una clave.
pub struct ClaveChip<'a> {
    pub codigo: u32,
    pub indice: u8,
    pub de_pareja: bool,
    pub material: &'a [u8; 32],
    /// El número de paquete con que empieza.
    pub pn: u64,
}

pub fn escribir_bytes(bus: &mut dyn Bus, registro: u32, datos: &[u8]) {
    for (i, c) in datos.chunks(4).enumerate() {
        let mut p = [0u8; 4];
        p[..c.len()].copy_from_slice(c);
        bus.escribir(registro + (i * 4) as u32, u32::from_le_bytes(p));
    }
}

impl Tablas {
    /// Prepara una fila: a qué interfaz pertenece y la MAC (ceros: libre).
    pub fn poner_fila(&self, bus: &mut dyn Bus, fila: u8, bss: u8, mac: &Mac) {
        let atributo = u32::from(bss & 7) << 4 | u32::from(bss & 8 != 0) << 11;
        bus.escribir(self.atributos + u32::from(fila) * 4, atributo);
        if u16::from(fila) >= self.filas {
            return;
        }
        let mut d = [0u8; 8];
        d[..6].copy_from_slice(mac);
        escribir_bytes(bus, self.estaciones + u32::from(fila) * 8, &d);
    }

    /// Retiene (o suelta) lo que va a una estación que duerme.
    pub fn retener_fila(&self, bus: &mut dyn Bus, fila: u8, si: bool) {
        let Some(base) = self.retencion else { return };
        let registro = base + u32::from(fila >> 5) * 4;
        let bit = 1u32 << (fila % 32);
        if si {
            bus.poner(registro, bit);
        } else {
            bus.quitar(registro, bit);
        }
    }

    /// Marca (o quita) la agregación al recibir de un TID de una fila.
    pub fn agregar_al_recibir(&self, bus: &mut dyn Bus, fila: u8, tid: u8, si: bool) {
        let registro = self.estaciones + u32::from(fila) * 8 + 4;
        let bit = 1u32 << (16 + u32::from(tid & 7));
        if si {
            bus.poner(registro, bit);
        } else {
            bus.quitar(registro, bit);
        }
    }

    /// La clave y su IV en la fila de una estación (o quitarlas).
    pub fn clave_de_fila(&self, bus: &mut dyn Bus, fila: u8, clave: Option<&ClaveChip<'_>>) {
        let fila = u32::from(fila);
        let atributo = self.atributos + fila * 4;
        let mut iv = [0u8; 8];
        let material = clave.map(|c| *c.material).unwrap_or([0; 32]);
        escribir_bytes(bus, self.claves + fila * 32, &material);
        let codigo = clave.map(|c| c.codigo).unwrap_or(0);
        bus.cambiar(atributo, 0xe, codigo << 1);
        if let Some(c) = clave {
            bus.cambiar(atributo, 1, u32::from(c.de_pareja));
            iv[3] = c.indice << 6;
            if c.codigo >= 3 {
                iv[3] |= 0x20;
                iv[4..8].copy_from_slice(&((c.pn >> 16) as u32).to_le_bytes());
            }
            if c.codigo == 3 {
                iv[0] = (c.pn >> 8) as u8;
                iv[1] = (iv[0] | 0x20) & 0x7f;
                iv[2] = c.pn as u8;
            } else if c.codigo >= 4 {
                iv[..2].copy_from_slice(&(c.pn as u16).to_le_bytes());
            }
        }
        escribir_bytes(bus, self.iv + fila * 8, &iv);
    }

    /// La clave de grupo compartida de una interfaz.
    pub fn clave_compartida(&self, bus: &mut dyn Bus, bss: u8, indice: u8, codigo: u32, material: &[u8; 32]) {
        let banco = usize::from(bss >> 3 & 1);
        let modo = self.modos[banco] + u32::from((bss & 7) / 2) * 4;
        let corrimiento = 4 * (u32::from(indice & 3) + 4 * u32::from(bss & 1));
        bus.cambiar(modo, 0xf << corrimiento, (codigo & 0xf) << corrimiento);
        let base = self.compartidas[banco] + (4 * u32::from(bss & 7) + u32::from(indice & 3)) * 32;
        escribir_bytes(bus, base, material);
    }
}

/// La protección de las tramas (CCK, OFDM y HT de 20 y 40 MHz, mixto y
/// «greenfield») según haya estaciones 802.11b (`erp`) y según el campo
/// `HT Operation Mode` de la red.
pub fn proteccion(bus: &mut dyn Bus, erp: bool, modo_ht: u16) {
    const NAV: u32 = 1 << 18;
    const TODOS: u32 = 0x3f << 20;
    // Sin los TXOP de 40 MHz.
    const VEINTE: u32 = 0x17 << 20;
    const RTS_CTS: u32 = 1 << 16;
    let cck = NAV | TODOS | 1 << 26;
    let ofdm = if erp { cck | 1 << 17 } else { cck };
    // Tasa de la trama de control: CCK 11, o OFDM 24 (duplicada en 40 MHz).
    let (estrecha, ancha) = if erp { (0x0003, 0x0003) } else { (0x4004, 0x4084) };
    let mut ht = [NAV | VEINTE | estrecha, NAV | TODOS | ancha, NAV | VEINTE | estrecha, NAV | TODOS | ancha];
    let pedir = match modo_ht & 3 {
        1 | 3 => [true; 4],
        2 => [false, true, false, true],
        _ => [false; 4],
    };
    let sin_greenfield = modo_ht & 4 != 0;
    for (i, v) in ht.iter_mut().enumerate() {
        if pedir[i] || (sin_greenfield && i >= 2) {
            *v |= RTS_CTS;
        }
    }
    for (i, v) in [cck, ofdm].into_iter().chain(ht).enumerate() {
        bus.escribir(0x1364 + i as u32 * 4, v);
    }
}

/// La dirección propia del MAC y el modo de 8 puntos de acceso y 8 estaciones.
pub fn direccion(bus: &mut dyn Bus, mac: &Mac) {
    let bajo = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    let alto = u32::from(u16::from_le_bytes([mac[4], mac[5]]));
    bus.escribir(0x1008, bajo);
    bus.escribir(0x100c, alto | 0xff << 16);
    bus.escribir(0x1010, bajo);
    // Modo 3 de varios BSS, 8 balizas y la dirección «local» propia.
    bus.escribir(0x1014, alto | 3 << 16 | 7 << 18 | 1 << 21);
}

/// El BSSID que atiende la interfaz de índice `n`.
pub fn bssid(bus: &mut dyn Bus, n: u8, bssid: &Mac) {
    let registro = 0x1090 + u32::from(n & 7) * 8;
    bus.escribir(registro, u32::from_le_bytes([bssid[0], bssid[1], bssid[2], bssid[3]]));
    bus.cambiar(registro + 4, 0xffff, u32::from(u16::from_le_bytes([bssid[4], bssid[5]])));
}

/// Los parámetros de acceso de la cola `q` del chip.
pub fn edca(bus: &mut dyn Bus, q: u32, e: &Edca) {
    // El chip quiere el exponente de la ventana (cw = 2^n - 1).
    let exponente = |v: u16| (16 - v.leading_zeros()).min(15);
    let (min, max) = (exponente(e.cw_min), exponente(e.cw_max));
    let aifs = u32::from(e.aifsn.min(15));
    let q = q & 3;
    bus.escribir(0x1300 + q * 4, u32::from(e.txop.min(0xff)) | aifs << 8 | min << 12 | max << 16);
    let mitad = (q & 1) * 16;
    bus.cambiar(0x0220 + (q / 2) * 4, 0xffff << mitad, u32::from(e.txop) << mitad);
    bus.cambiar(0x0214, 0xf << (q * 4), aifs << (q * 4));
    bus.cambiar(0x0218, 0xf << (q * 4), min << (q * 4));
    bus.cambiar(0x021c, 0xf << (q * 4), max << (q * 4));
}

/// El largo a partir del cual se pide RTS (`None`: nunca).
pub fn umbral_rts(bus: &mut dyn Bus, rts: Option<u16>) {
    bus.cambiar(0x1344, 0x00ff_ff00, u32::from(rts.unwrap_or(0xffff)) << 8);
    let marca = if rts.is_some() { 1 << 16 | 1 << 26 } else { 0 };
    // CCK y OFDM.
    for registro in [0x1364, 0x1368] {
        bus.cambiar(registro, 3 << 16 | 1 << 26, marca);
    }
}

/// La ranura y el preámbulo de la red.
pub fn ranura_y_preambulo(bus: &mut dyn Bus, ranura_corta: bool, preambulo_corto: bool) {
    bus.cambiar(0x1104, 0xff, if ranura_corta { 9 } else { 20 });
    bus.cambiar(0x1404, 1 << 4, u32::from(preambulo_corto) << 4);
}
