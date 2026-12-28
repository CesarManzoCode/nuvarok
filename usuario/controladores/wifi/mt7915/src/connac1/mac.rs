//! Descriptores de envío, tramas recibidas y estados de envío de connac1.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Formato, Intento, TASAS_LEGADAS, Tasa, Trama, mhz_de, recibida};
use mediatek_wifi::bytes;
use mediatek_wifi::tasas;
use mediatek_wifi::trama::{self, Cabecera};

/// Colas del MAC: cuatro por grupo WMM y las de gestión y baliza.
pub const COLA_GESTION: u8 = 0x10;
pub const COLA_BALIZA: u8 = 0x12;
/// Formatos de paquete: copia en el chip (PCIe) y del firmware (balizas).
pub const PAQUETE_CT: u32 = 0;
pub const PAQUETE_FW: u32 = 3;

/// El número de tasa de connac1: índice, modo y flujos; y el ancho y la guarda.
pub struct TasaFija {
    valor: u32,
    ancho: u32,
    gi_corto: bool,
    /// CCK u OFDM.
    legada: bool,
}

fn codigo_ancho(a: Ancho) -> u32 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        _ => 3,
    }
}

impl TasaFija {
    /// El número de doce bits de la tabla de tasas y el código del ancho.
    pub fn en_tabla(&self) -> (u16, u8) {
        (self.valor as u16 & 0xfff, self.ancho as u8 & 3)
    }
}

/// La tasa pedida tal como la entiende el chip; las que no sabe (HE, EHT) y
/// las CCK fuera de 2,4 GHz caen a la más baja obligatoria.
pub fn tasa(banda: Banda, basicas: u16, pedida: Option<&Tasa>) -> TasaFija {
    let de_modo = |modo: u8, indice: u8, flujos: u8| u32::from(indice & 0x3f) | u32::from(modo) << 6 | u32::from(flujos.clamp(1, 4) - 1) << 9;
    match pedida {
        Some(&Tasa::Ht { mcs, ancho, gi_corto }) => TasaFija {
            valor: de_modo(tasas::MODO_HT, mcs, 1 + mcs / 8),
            ancho: codigo_ancho(ancho),
            gi_corto,
            legada: false,
        },
        Some(&Tasa::Vht { mcs, flujos, ancho, gi_corto }) => TasaFija {
            valor: de_modo(tasas::MODO_VHT, mcs, flujos),
            ancho: codigo_ancho(ancho),
            gi_corto,
            legada: false,
        },
        otra => {
            let posicion = match otra {
                Some(Tasa::Legado { x100k, .. }) => TASAS_LEGADAS.iter().position(|t| t == x100k),
                _ => None,
            };
            let posicion = posicion.filter(|p| banda == Banda::G2 || *p >= 4).unwrap_or_else(|| tasas::mas_baja(basicas, banda != Banda::G2));
            let (modo, indice) = tasas::legada(posicion);
            TasaFija { valor: de_modo(modo, indice, 1), ancho: 0, gi_corto: false, legada: true }
        }
    }
}

/// Lo que describe un envío.
pub struct Envio<'a> {
    pub wcid: u16,
    pub omac: u8,
    pub cola: u8,
    pub paquete: u32,
    pub protegida: bool,
    pub bip: bool,
    pub sin_acuse: bool,
    pub agregable: bool,
    /// La tasa de la trama y cuántas veces intentarla; sin ella, la del chip.
    pub tasa: Option<(&'a TasaFija, u8)>,
    /// Sin ella y distinto de cero: van las de la tabla de la fila, con tantos
    /// intentos en total.
    pub cadena: u8,
    pub rts: bool,
    pub ldpc: bool,
    /// El número con que volverá su estado; 0 si no se pide.
    pub marca: u8,
}

/// El descriptor de 32 bytes. `None` si la trama no es 802.11.
pub fn txd(e: &Envio<'_>, datos: &[u8]) -> Option<[u32; 8]> {
    let c = Cabecera::de(datos)?;
    let grupo = trama::es_grupo(&c.direccion1());
    let total = (datos.len() + 32) as u32 & 0xffff;
    let tid = u32::from(c.tid().unwrap_or(0));
    let mut d = [0u32; 8];
    d[0] = total | u32::from(e.cola & 0x1f) << 26;
    d[1] = 1 << 15
        | u32::from(e.wcid & 0xff)
        | 2 << 13
        | ((c.largo() / 2) as u32 & 0x1f) << 8
        | tid << 21
        | e.paquete << 24
        | u32::from(e.omac & 0x3f) << 26;
    d[2] = u32::from(c.subtipo()) | u32::from(c.tipo()) << 4 | u32::from(grupo) << 10 | u32::from(e.bip) << 11 | u32::from(e.rts) << 9;
    if !e.agregable {
        d[2] |= 1 << 29;
    }
    let mut veces = if e.cadena > 0 { u32::from(e.cadena.min(30)) } else { 15 };
    if let Some((t, n)) = e.tasa {
        d[2] |= 1 << 31;
        d[6] = t.valor << 16 | 1 << 2 | t.ancho;
        if t.gi_corto {
            d[6] |= 1 << 30;
        }
        if e.ldpc && !t.legada {
            d[6] |= 1 << 29;
        }
        if t.legada {
            d[2] |= 1 << 29;
        }
        veces = u32::from(n.clamp(1, 30));
    }
    if e.paquete == PAQUETE_FW {
        veces = 0x1f;
    }
    let secuencia = u32::from(c.secuencia() >> 4);
    d[3] = veces << 11 | 1 << 31 | secuencia << 16 | u32::from(e.protegida && !e.bip) << 1 | u32::from(e.sin_acuse);
    if e.paquete != PAQUETE_FW {
        // Sin ahorro declarado, el bit de ahorro lo pone el programa.
        d[5] = u32::from(e.marca) | 1 << 13;
        if !grupo && e.marca != 0 {
            d[5] |= 1 << 10;
        }
    }
    d[7] = u32::from(c.tipo()) << 20 | u32::from(c.subtipo()) << 16 | 0x18 << 11;
    Some(d)
}

/// Las veces totales que pide una lista de intentos.
pub fn veces(intentos: &[Intento]) -> u8 {
    intentos.iter().fold(0u8, |n, i| n.saturating_add(i.veces)).max(1)
}

/// Una trama recibida y la fila de quien la mandó.
pub struct Recibido {
    pub trama: Trama,
    pub wcid: u16,
}

fn dbm(rcpi: u8) -> i8 {
    ((i16::from(rcpi) - 220) / 2).clamp(-128, 0) as i8
}

/// Interpreta un paquete de datos. `None` si está mal formado; los de FCS o
/// ICV malos solo se entregan con `todo` (monitor).
pub fn leer_trama(p: &[u8], antenas: u8, todo: bool) -> Option<Recibido> {
    let total = (bytes::le32(p, 0)? & 0xffff) as usize;
    let p = p.get(..total.min(p.len()))?;
    let (d0, d1, d2) = (bytes::le32(p, 0)?, bytes::le32(p, 4)?, bytes::le32(p, 8)?);
    // Error de A-MSDU o de largo, o convertida a Ethernet (no se pide).
    if d2 & (1 << 23 | 1 << 24) != 0 || d1 & (1 << 23) != 0 {
        return None;
    }
    let fcs = d2 & (1 << 17) != 0;
    let icv = d2 & (1 << 20) != 0;
    if (fcs || icv) && !todo {
        return None;
    }
    let canal = (d1 >> 8) as u8;
    let banda = if canal > 14 { Banda::G5 } else { Banda::G2 };
    let mut t = Trama { formato: Formato::Dot11, mhz: mhz_de(banda, canal).unwrap_or(0), ..Trama::default() };
    if fcs {
        t.marcas |= recibida::FCS_MAL;
    }
    let cifrado = (d2 >> 12) & 0xf;
    // Con BIP (6) la trama conserva su MME para que la compruebe el servicio.
    let descifrada = cifrado != 0 && cifrado != 6 && d2 & (1 << 18 | 1 << 19) == 0 && !icv;
    if descifrada {
        t.marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
        t.indice_clave = Some(((d1 >> 6) & 3) as u8);
    }
    if d2 & (1 << 21) != 0 {
        t.marcas |= recibida::MICHAEL_MAL;
    } else if descifrada && cifrado == 2 {
        t.marcas |= recibida::MICHAEL_BIEN;
    }
    let mut o = 16usize;
    // Grupo 4: campos de la cabecera 802.11 (se usan los de la propia trama).
    if d0 & (1 << 28) != 0 {
        o += 16;
    }
    // Grupo 1: el número de paquete, del byte más alto al más bajo.
    if d0 & (1 << 25) != 0 {
        if descifrada {
            let v = p.get(o..o + 6)?;
            t.pn = Some(v.iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b)));
        }
        o += 16;
    }
    // Grupo 2: el reloj.
    if d0 & (1 << 26) != 0 {
        let tsf = bytes::le32(p, o)?;
        t.tsf = u64::from(tsf);
        if d2 & (1 << 30 | 1 << 31) == 0 {
            t.marcas |= recibida::EN_AMPDU;
            t.ampdu = tsf;
        }
        o += 8;
    }
    // Grupo 3: el vector de recepción.
    if d0 & (1 << 27) != 0 {
        let v0 = bytes::le32(p, o)?;
        let v1 = bytes::le32(p, o + 4)?;
        let rcpi = bytes::le32(p, o + 12)?;
        o += 24;
        let modo = ((v0 >> 12) & 7) as u8;
        let indice = (v0 & 0x7f) as u8;
        let flujos = match modo {
            tasas::MODO_VHT => ((v1 >> 27) & 7) as u8 + 1,
            tasas::MODO_HT => 1 + indice / 8,
            _ => 1,
        };
        let ancho = match (v0 >> 15) & 3 {
            0 => Ancho::M20,
            1 => Ancho::M40,
            2 => Ancho::M80,
            _ => Ancho::M160,
        };
        t.tasa = tasas::de_chip(modo, indice, flujos, ancho, ((v0 >> 19) & 1) as u8, false);
        for (i, b) in rcpi.to_le_bytes().iter().enumerate() {
            if antenas & (1 << i) != 0 {
                t.senal_antena[i] = dbm(*b);
                if t.senal == 0 || t.senal_antena[i] > t.senal {
                    t.senal = t.senal_antena[i];
                }
            }
        }
    }
    let amsdu = (d1 >> 24) & 3;
    // Parte de un A-MSDU que el chip separó: 3 la primera, 2 las de en medio.
    if amsdu >= 2 {
        t.marcas |= recibida::PARTE_AMSDU;
    }
    let desde = o.checked_add(2 * ((d1 >> 22) & 1) as usize)?;
    let cuerpo = p.get(desde..)?;
    let largo_cabecera = Cabecera::de(cuerpo)?.largo();
    if amsdu != 0 && cuerpo.len() >= largo_cabecera + 2 {
        let mut v = Vec::with_capacity(cuerpo.len() - 2);
        v.extend_from_slice(&cuerpo[..largo_cabecera]);
        v.extend_from_slice(&cuerpo[largo_cabecera + 2..]);
        t.datos = v;
    } else {
        t.datos = cuerpo.to_vec();
    }
    Some(Recibido { trama: t, wcid: (d2 & 0xff) as u16 })
}

/// Cómo terminó un envío del que se pidió el estado.
pub struct Estado {
    pub marca: u8,
    pub acusada: bool,
    pub tasa: Option<Tasa>,
    pub intentos: u8,
}

/// Los estados de un paquete: entradas de 7 palabras desde la segunda.
pub fn leer_estados(p: &[u8]) -> Vec<Estado> {
    let total = bytes::le32(p, 0).map(|v| (v & 0xffff) as usize).unwrap_or(0).min(p.len());
    let mut v = Vec::new();
    let mut o = 4;
    while o + 28 <= total {
        let (Some(a), Some(d)) = (bytes::le32(p, o), bytes::le32(p, o + 12)) else { break };
        o += 28;
        let r = a & 0xfff;
        let tasa = tasas::de_chip(((r >> 6) & 7) as u8, (r & 0x3f) as u8, ((r >> 9) & 3) as u8 + 1, Ancho::M20, 0, false);
        v.push(Estado { marca: (a >> 24) as u8, acusada: a & (7 << 16) == 0, tasa, intentos: ((d >> 24) & 0x1f) as u8 });
    }
    v
}
