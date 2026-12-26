//! El MAC del MT76x2: valores de arranque, tabla de estaciones y claves,
//! descriptores de envío (TXWI) y de recepción (RXWI), estados y baliza.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Cifrado, Mac, TASAS_LEGADAS, Tasa, Trama, recibida};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama::Cabecera;

use crate::eeprom::Recepcion;
use crate::regs as r;

/// Filas de la tabla de estaciones.
pub const FILAS: u16 = 128;
/// La fila de «ninguna».
pub const SIN_FILA: u8 = 0xff;
pub const TXWI: usize = 20;
pub const RXWI: usize = 32;
/// Donde empieza la memoria de balizas.
pub const BALIZAS: u32 = 0xc000;

/// La fila de grupo de la interfaz de índice `n`.
pub fn fila_de_grupo(n: u8) -> u8 {
    254 - (n & 7)
}

/// Protección por defecto: (registro, valor).
const PROTECCION: [(u32, u32); 6] = [
    // CCK y OFDM: trama de control a esa tasa, NAV y TXOP para todos, umbral RTS.
    (r::CCK_PROT_CFG, 0x0003 | 1 << 18 | 0x3f << 20 | 1 << 26),
    (r::OFDM_PROT_CFG, 0x2004 | 1 << 18 | 0x3f << 20 | 1 << 26),
    (r::MM20_PROT_CFG, 0x2004 | 1 << 16 | 1 << 18 | 0x17 << 20),
    (r::MM40_PROT_CFG, 0x2084 | 1 << 16 | 1 << 18 | 0x3f << 20),
    (r::GF20_PROT_CFG, 0x2004 | 1 << 16 | 1 << 18 | 0x17 << 20),
    (r::GF40_PROT_CFG, 0x2084 | 1 << 16 | 1 << 18 | 0x3f << 20),
];

/// Los valores de arranque del MAC que fija el fabricante.
const INICIALES: [(u32, u32); 55] = [
    (r::PBF_SYS_CTRL, 0x0008_0c00),
    (r::PBF_CFG, 0x1efe_bcff),
    (r::FCE_PSE_CTRL, 0x0000_0001),
    (r::MAC_SYS_CTRL, 0x0000_0000),
    (r::MAX_LEN_CFG, 0x003e_3f00),
    (r::AMPDU_MAX_LEN_20M1S, 0xaaa9_9887),
    (r::AMPDU_MAX_LEN_20M2S, 0x0000_00aa),
    (r::XIFS_TIME_CFG, 0x33a4_0d0a),
    (r::BKOFF_SLOT_CFG, 0x0000_0209),
    (r::TBTT_SYNC_CFG, 0x0042_2010),
    (r::PWR_PIN_CFG, 0x0000_0000),
    (0x1238, 0x0017_00c8),
    (r::TX_SW_CFG0, 0x0010_1001),
    (r::TX_SW_CFG1, 0x0001_0000),
    (r::TX_SW_CFG2, 0x0000_0000),
    (r::TXOP_CTRL_CFG, 0x0400_583f),
    (r::TX_RTS_CFG, 0x00ff_ff20),
    (r::TX_TIMEOUT_CFG, 0x000a_2290),
    (r::TX_RETRY_CFG, 0x47f0_1f0f),
    (r::EXP_ACK_TIME, 0x002c_00dc),
    (r::TX_PROT_CFG6, 0xe3f4_2004),
    (r::TX_PROT_CFG7, 0xe3f4_2084),
    (r::TX_PROT_CFG8, 0xe3f4_2104),
    (r::PIFS_TX_CFG, 0x0006_0fff),
    (r::RX_FILTR_CFG, 0x0001_5f97),
    (r::LEGACY_BASIC_RATE, 0x0000_017f),
    (r::HT_BASIC_RATE, 0x0000_4003),
    (r::PN_PAD_MODE, 0x0000_0003),
    (r::TXOP_HLDR_ET, 0x0000_0002),
    (0x0a44, 0x0000_0000),
    (r::HEADER_TRANS_CTRL_REG, 0x0000_0000),
    (r::TSO_CTRL, 0x0000_0000),
    (r::AUX_CLK_CFG, 0x0000_0000),
    (r::DACCLK_EN_DLY_CFG, 0x0000_0000),
    (r::TX_ALC_CFG_4, 0x0000_0000),
    (r::TX_ALC_VGA3, 0x0000_0000),
    (r::TX_PWR_CFG_0, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_1, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_2, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_3, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_4, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_7, 0x3a3a_3a3a),
    (r::TX_PWR_CFG_8, 0x0000_003a),
    (r::TX_PWR_CFG_9, 0x0000_003a),
    (r::EFUSE_CTRL, 0x0000_d000),
    (r::PAUSE_ENABLE_CONTROL1, 0x0000_000a),
    (r::FCE_WLAN_FLOW_CONTROL1, 0x6040_1c18),
    (r::WPDMA_DELAY_INT_CFG, 0x94ff_0000),
    (r::TX_SW_CFG3, 0x0000_0004),
    (r::HT_FBK_TO_LEGACY, 0x0000_1818),
    (r::VHT_HT_FBK_CFG1, 0xedcb_a980),
    (r::PROT_AUTO_TX_CFG, 0x0083_0083),
    (r::HT_CTRL_CFG, 0x0000_01ff),
    (r::TX_LINK_CFG, 0x0000_1020),
    (r::WPDMA_GLO_CFG, 0x0000_0030),
];

pub fn valores_iniciales(bus: &mut dyn Bus) {
    for (registro, valor) in INICIALES.into_iter().chain(PROTECCION) {
        bus.escribir(registro, valor);
    }
}

fn escribir_bytes(bus: &mut dyn Bus, registro: u32, datos: &[u8]) {
    for (i, c) in datos.chunks(4).enumerate() {
        let mut p = [0u8; 4];
        p[..c.len()].copy_from_slice(c);
        bus.escribir(registro + (i * 4) as u32, u32::from_le_bytes(p));
    }
}

/// Prepara una fila: a qué interfaz pertenece y la MAC (ceros: libre).
pub fn poner_fila(bus: &mut dyn Bus, fila: u8, bss: u8, mac: &Mac) {
    let atributo = u32::from(bss & 7) << 4 | u32::from(bss & 8 != 0) << 11;
    bus.escribir(r::WCID_ATTR_BASE + u32::from(fila) * 4, atributo);
    if u16::from(fila) >= FILAS {
        return;
    }
    let mut d = [0u8; 8];
    d[..6].copy_from_slice(mac);
    escribir_bytes(bus, r::WCID_ADDR_BASE + u32::from(fila) * 8, &d);
}

/// Retiene (o suelta) lo que va a una estación que duerme.
pub fn retener_fila(bus: &mut dyn Bus, fila: u8, si: bool) {
    let registro = r::WCID_DROP_BASE + u32::from(fila >> 5) * 4;
    let bit = 1u32 << (fila % 32);
    if si {
        bus.poner(registro, bit);
    } else {
        bus.quitar(registro, bit);
    }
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

/// La clave y su IV en la fila de una estación (o quitarlas).
pub fn clave_de_fila(bus: &mut dyn Bus, fila: u8, clave: Option<&ClaveChip<'_>>) {
    let fila = u32::from(fila);
    let atributo = r::WCID_ATTR_BASE + fila * 4;
    let mut iv = [0u8; 8];
    let material = clave.map(|c| *c.material).unwrap_or([0; 32]);
    escribir_bytes(bus, r::WCID_KEY_BASE + fila * 32, &material);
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
    escribir_bytes(bus, r::WCID_IV_BASE + fila * 8, &iv);
}

/// La clave de grupo compartida de una interfaz.
pub fn clave_compartida(bus: &mut dyn Bus, bss: u8, indice: u8, codigo: u32, material: &[u8; 32]) {
    let banco = u32::from(bss >> 3);
    let modo = r::SKEY_MODE_BASE_0 + u32::from(bss / 2) * 4;
    let modo = if banco != 0 { r::SKEY_MODE_BASE_1 + u32::from((bss & 7) / 2) * 4 } else { modo };
    let corrimiento = 4 * (u32::from(indice) + 4 * u32::from(bss & 1));
    bus.cambiar(modo, 0xf << corrimiento, codigo << corrimiento);
    let base = if banco != 0 { r::SKEY_BASE_1 } else { r::SKEY_BASE_0 };
    let base = base + (4 * u32::from(bss & 7) + u32::from(indice)) * 32;
    escribir_bytes(bus, base, material);
}

/// El valor de tasa del TXWI.
pub fn tasa_de_envio(t: &Tasa, banda: Banda) -> u16 {
    let ancho = |a: Ancho| -> u16 {
        match a {
            Ancho::M80 => 2,
            Ancho::M40 => 1,
            _ => 0,
        }
    };
    let armar = |phy: u16, indice: u16, bw: u16, gi: bool| phy << 13 | u16::from(gi) << 9 | bw << 7 | indice;
    match *t {
        Tasa::Legado { x100k, preambulo_corto } => {
            let mut p = TASAS_LEGADAS.iter().position(|v| *v == x100k).unwrap_or(0);
            if banda != Banda::G2 && p < 4 {
                p = 4;
            }
            if p < 4 {
                armar(0, p as u16 + if preambulo_corto { 8 } else { 0 }, 0, false)
            } else {
                armar(1, p as u16 - 4, 0, false)
            }
        }
        Tasa::Ht { mcs, ancho: a, gi_corto } => armar(2, u16::from(mcs & 0x1f), ancho(a), gi_corto),
        Tasa::Vht { mcs, flujos, ancho: a, gi_corto } => {
            armar(4, u16::from(mcs & 0xf) | u16::from(flujos.saturating_sub(1) & 3) << 4, ancho(a), gi_corto)
        }
        Tasa::He { .. } | Tasa::Eht { .. } => armar(1, 0, 0, false),
    }
}

/// La tasa que dice un valor del chip.
pub fn tasa_de(v: u16) -> Option<Tasa> {
    let indice = (v & 0x3f) as u8;
    let ancho = match v >> 7 & 3 {
        1 => Ancho::M40,
        2 => Ancho::M80,
        _ => Ancho::M20,
    };
    let gi_corto = v & 1 << 9 != 0;
    Some(match v >> 13 {
        0 => Tasa::Legado { x100k: TASAS_LEGADAS[usize::from(indice & 3)], preambulo_corto: indice >= 8 },
        1 => Tasa::Legado { x100k: TASAS_LEGADAS[4 + usize::from(indice & 7)], preambulo_corto: false },
        2 | 3 => Tasa::Ht { mcs: indice, ancho, gi_corto },
        4 => Tasa::Vht { mcs: indice & 0xf, flujos: (indice >> 4 & 3) + 1, ancho, gi_corto },
        _ => return None,
    })
}

/// Lo que dice el TXWI de un envío.
pub struct Envio {
    pub fila: u8,
    pub tasa: u16,
    pub acuse: bool,
    /// Ventana de agregación y separación mínima; `None`: no se agrega.
    pub agregacion: Option<(u8, u8)>,
    pub marca: u8,
    pub baliza: bool,
    pub ldpc: bool,
    /// Cómo reparte entre las dos antenas.
    pub cadenas: u8,
}

/// El TXWI seguido de la trama, con el relleno tras la cabecera.
pub fn armar(e: &Envio, t: &[u8]) -> Option<Vec<u8>> {
    let c = Cabecera::de(t)?;
    let cabecera = c.largo();
    if cabecera > t.len() || t.len() > 0xfff {
        return None;
    }
    let mut marcas = 0u16;
    let mut ack = u8::from(e.acuse);
    if let Some((ventana, densidad)) = e.agregacion {
        // AMPDU, separación mínima de al menos 4 µs.
        marcas |= 1 << 4 | u16::from(densidad.clamp(5, 7)) << 5;
        ack |= ventana.min(63) << 2;
    }
    if e.baliza {
        // Marca de tiempo puesta por el chip, y su número de secuencia.
        marcas |= 1 << 3;
        ack |= 1 << 1;
    }
    let mut p = Vec::with_capacity(TXWI + t.len() + 2);
    p.extend_from_slice(&marcas.to_le_bytes());
    let tasa = e.tasa | if e.ldpc && e.tasa >> 13 >= 2 { 1 << 6 } else { 0 };
    p.extend_from_slice(&tasa.to_le_bytes());
    p.push(ack);
    p.push(e.fila);
    p.extend_from_slice(&(t.len() as u16).to_le_bytes());
    p.extend_from_slice(&[0; 8]);
    p.extend_from_slice(&[0, e.cadenas, 0, e.marca]);
    p.extend_from_slice(&t[..cabecera]);
    if cabecera % 4 != 0 {
        p.extend_from_slice(&[0; 2]);
    }
    p.extend_from_slice(&t[cabecera..]);
    Some(p)
}

/// Una trama recibida y la fila de quien la mandó.
pub struct Recibida {
    pub trama: Trama,
    pub fila: u8,
}

/// Lee RXWI y trama.
pub fn leer(d: &[u8], rx: &Recepcion, flujos: u8) -> Option<Recibida> {
    let info = bytes::le32(d, 0)?;
    let control = bytes::le32(d, 4)?;
    let secuencia_tid = bytes::le16(d, 8)?;
    let tasa = bytes::le16(d, 10)?;
    let cuerpo = d.get(RXWI..)?;
    let mut largo = usize::from((control >> 16 & 0x3fff) as u16);
    let cabecera = Cabecera::de(cuerpo)?.largo();
    let relleno = if info & 1 << 14 != 0 { 2 } else { 0 };
    let largo_iv = usize::from((info >> 19 & 7) as u8) * 4;
    let mut marcas = 0u32;
    let descifrada = info & 1 << 16 != 0;
    if descifrada {
        marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
        if info & 1 << 9 != 0 {
            marcas &= !recibida::DESCIFRADA;
        }
        if info & 1 << 10 != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
    }
    if info & 1 << 8 != 0 {
        marcas |= recibida::FCS_MAL;
    }
    if info & 1 << 15 != 0 {
        marcas |= recibida::EN_AMPDU;
    }
    // El IV que el chip dejó: de ahí sale el número de paquete.
    let mut pn = None;
    let mut salto = relleno;
    if largo_iv != 0 {
        if largo_iv == 8 {
            let iv = cuerpo.get(cabecera + relleno..cabecera + relleno + 8)?;
            pn = Some(u64::from_be_bytes([0, 0, iv[7], iv[6], iv[5], iv[4], iv[1], iv[0]]));
        }
        // Un fragmento conserva el IV: lo comprueba el servicio.
        if info & 1 << 3 == 0 {
            salto += largo_iv;
            largo = largo.checked_sub(largo_iv)?;
        } else {
            marcas &= !recibida::SIN_CABECERA;
        }
    }
    if largo < cabecera {
        return None;
    }
    let resto = cuerpo.get(cabecera + salto..cabecera + salto + (largo - cabecera))?;
    let mut datos = Vec::with_capacity(largo);
    datos.extend_from_slice(&cuerpo[..cabecera]);
    datos.extend_from_slice(resto);

    let senales: [i8; 4] = core::array::from_fn(|i| {
        if i < usize::from(flujos.min(2)) {
            (i16::from(d[12 + i] as i8) + i16::from(rx.correccion_rssi[i]) - i16::from(rx.lna)).clamp(-127, 0) as i8
        } else {
            0
        }
    });
    let senal = senales.iter().copied().filter(|v| *v != 0).max().unwrap_or(0);
    let trama = Trama {
        datos,
        senal,
        senal_antena: senales,
        tasa: tasa_de(tasa),
        marcas,
        pn,
        indice_clave: descifrada.then_some((control >> 8 & 3) as u8),
        tid: Some((secuencia_tid & 0xf) as u8),
        ..Trama::default()
    };
    Some(Recibida { trama, fila: control as u8 })
}

/// El estado de un envío, sacado de la cola de estados del chip.
pub struct Estado {
    pub marca: u8,
    pub fila: u8,
    pub acusada: bool,
    pub agregada: bool,
    pub tasa: u16,
    pub reintentos: u8,
}

pub fn leer_estado(bus: &mut dyn Bus) -> Option<Estado> {
    let extra = bus.leer(r::TX_STAT_FIFO_EXT);
    let v = bus.leer(r::TX_STAT_FIFO);
    if v == u32::MAX || v & 1 == 0 {
        return None;
    }
    Some(Estado {
        marca: (extra >> 8) as u8,
        fila: (v >> 8) as u8,
        acusada: v & 1 << 5 != 0,
        agregada: v & 1 << 6 != 0,
        tasa: (v >> 16) as u16,
        reintentos: extra as u8,
    })
}
