//! El descriptor de envío, el de recepción y los estados de envío del MT7603.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Tasa, TASAS_LEGADAS, Trama, recibida};
use mediatek_wifi::bytes::{le16, le32};
use mediatek_wifi::tasas;
use mediatek_wifi::trama::{self, Cabecera};

pub const TXD: usize = 32;
/// Los tipos de lo que entrega el chip.
pub const TIPO_TXS: u32 = 0;
pub const TIPO_NORMAL: u32 = 2;

pub fn tipo_de(d: &[u8]) -> Option<u32> {
    Some(le32(d, 0)? >> 29)
}

/// Lo que va en el descriptor de una trama.
pub struct Envio {
    /// La cola del chip.
    pub cola: u8,
    /// El índice de interfaz del MAC (con 0x10 en balizas y difusión).
    pub propia: u8,
    pub fila: u8,
    pub tid: u8,
    pub protegida: bool,
    pub sin_acuse: bool,
    pub agregar: bool,
    pub intentos: u8,
    /// La tasa fija, con el modo y el índice del chip, y su ancho (0: 20; 1: 40).
    pub tasa: (u16, u8, bool),
    /// El número de paquete con que el chip cifra.
    pub pn: Option<u64>,
    /// Distinto de 0: se pide su estado.
    pub marca: u8,
}

/// El valor de una tasa para el descriptor. Lo que el chip no hace (VHT o más)
/// sale como el MCS 0.
pub fn valor_de_tasa(t: &Tasa) -> (u16, u8, bool) {
    match *t {
        Tasa::Legado { x100k, preambulo_corto } => {
            let pos = TASAS_LEGADAS.iter().position(|v| *v == x100k).unwrap_or(0);
            let (modo, mut indice) = tasas::legada(pos);
            if preambulo_corto && modo == tasas::MODO_CCK && pos > 0 {
                indice |= 4;
            }
            (u16::from(modo) << 6 | u16::from(indice), 0, false)
        }
        Tasa::Ht { mcs, ancho, gi_corto } => (u16::from(tasas::MODO_HT) << 6 | u16::from(mcs.min(15)), u8::from(ancho != Ancho::M20), gi_corto),
        _ => (u16::from(tasas::MODO_HT) << 6, 0, false),
    }
}

/// Descriptor y trama, lista para el anillo.
pub fn armar(e: &Envio, datos: &[u8]) -> Option<Vec<u8>> {
    let c = Cabecera::de(datos)?;
    let largo = u16::try_from(datos.len() + TXD).ok()?;
    let fc = c.fc();
    let (tipo, subtipo) = (u32::from(fc >> 2 & 3), u32::from(fc >> 4 & 0xf));
    let (tasa, ancho, gi_corto) = e.tasa;
    let mut w = [0u32; 8];
    w[0] = u32::from(largo) | u32::from(e.cola) << 27;
    w[1] = 1 << 15
        | u32::from(e.propia) << 26
        | u32::from(e.tid & 7) << 20
        | u32::from(e.sin_acuse) << 19
        | 2 << 13
        | ((c.largo() / 2) as u32 & 0x1f) << 8
        | u32::from(e.fila)
        | u32::from(e.protegida) << 23;
    w[2] = 1 << 31 | tipo << 4 | subtipo | u32::from(trama::es_grupo(&c.direccion1())) << 10 | u32::from(!e.agregar) << 29;
    w[3] = u32::from(e.intentos & 0x1f) << 11;
    if c.es_datos() && c.con_qos() {
        w[3] |= 1 << 31 | u32::from(c.secuencia() >> 4) << 16;
    } else if tipo == 1 && subtipo == 8 {
        // BlockAckReq: su número inicial.
        w[3] |= 1 << 31 | u32::from(le16(datos, 18).unwrap_or(0) >> 4) << 16;
    }
    w[5] = 1 << 13 | u32::from(e.marca);
    if e.marca != 0 {
        w[5] |= 1 << 10;
    }
    if let Some(pn) = e.pn {
        w[3] |= 1 << 30;
        w[4] = pn as u32;
        w[5] |= ((pn >> 32 & 0xffff) as u32) << 16;
    }
    w[6] = 1 << 10 | u32::from(ancho) << 8 | u32::from(tasa & 0xfff) << 18 | u32::from(gi_corto) << 31;
    let mut v = Vec::with_capacity(TXD + datos.len());
    for x in w {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.extend_from_slice(datos);
    Some(v)
}

pub struct Recibida {
    pub trama: Trama,
    pub fila: u8,
}

/// Lee una trama recibida (tipo normal). `correccion` es la del RSSI.
pub fn leer(d: &[u8], correccion: &[i8; 2], antenas: u8) -> Option<Recibida> {
    let d0 = le32(d, 0)?;
    let d1 = le32(d, 4)?;
    let d2 = le32(d, 8)?;
    let d = d.get(..(d0 & 0xffff) as usize)?;
    // Demasiado larga para el chip.
    if d2 & 1 << 24 != 0 {
        return None;
    }
    let modo_cifrado = d2 >> 12 & 0xf;
    let descifrada = modo_cifrado != 0 && d2 & (1 << 19 | 1 << 18) == 0;
    let mut marcas = 0;
    if d2 & 1 << 17 != 0 {
        marcas |= recibida::FCS_MAL;
    }
    if d2 & 1 << 21 != 0 {
        marcas |= recibida::MICHAEL_MAL;
    }
    if d2 & (1 << 31 | 1 << 30) == 0 {
        marcas |= recibida::EN_AMPDU;
    }
    if descifrada {
        marcas |= recibida::SIN_CABECERA | recibida::SIN_FINAL;
        if d2 & 1 << 20 == 0 {
            marcas |= recibida::DESCIFRADA;
            // TKIP: el chip comprobó el MIC de Michael.
            if modo_cifrado == 2 && d2 & 1 << 21 == 0 {
                marcas |= recibida::MICHAEL_BIEN;
            }
        }
    }
    let mut o = 16;
    if d0 & 1 << 28 != 0 {
        o += 16;
    }
    let mut pn = None;
    if d0 & 1 << 25 != 0 {
        if descifrada {
            let b = d.get(o..o + 6)?;
            pn = Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], 0, 0]));
        }
        o += 16;
    }
    let mut tsf = 0;
    if d0 & 1 << 26 != 0 {
        tsf = u64::from(le32(d, o)?);
        o += 8;
    }
    // Sin el vector de recepción no se sabe nada de la trama.
    if d0 & 1 << 27 == 0 {
        return None;
    }
    let v1 = le32(d, o)?;
    let v4 = le32(d, o + 12)?;
    o += 24;
    if d1 & 1 << 22 != 0 {
        o += 2;
    }
    let datos = d.get(o..).filter(|x| x.len() >= 10)?.to_vec();
    let ancho = if v1 >> 15 & 3 == 1 { Ancho::M40 } else { Ancho::M20 };
    let tasa = tasas::de_chip((v1 >> 12 & 7) as u8, (v1 & 0x7f) as u8, 1, ancho, (v1 >> 19 & 1) as u8, false);
    let crudas = [v4 as u8 as i8, (v4 >> 20) as u8 as i8];
    let senales: [i8; 4] = core::array::from_fn(|i| {
        if i < 2 && antenas & 1 << i != 0 { (i16::from(crudas[i]) + i16::from(correccion[i])).clamp(-127, 0) as i8 } else { 0 }
    });
    let senal = senales.iter().copied().filter(|s| *s != 0).max().unwrap_or(0);
    let tid = Cabecera::de(&datos).and_then(|c| c.tid());
    let trama = Trama {
        datos,
        senal,
        senal_antena: senales,
        tasa,
        marcas,
        pn,
        indice_clave: descifrada.then_some((d1 >> 6 & 3) as u8),
        tid,
        tsf,
        ..Trama::default()
    };
    Some(Recibida { trama, fila: d2 as u8 })
}

/// El final de un envío.
pub struct Estado {
    pub fila: u8,
    pub marca: u8,
    pub acusada: bool,
    pub intentos: u8,
    pub tasa: Option<Tasa>,
}

/// Los estados que trae una entrega de tipo TXS (cinco palabras cada uno).
pub fn estados(d: &[u8]) -> impl Iterator<Item = Estado> + '_ {
    d.get(4..).unwrap_or(&[]).chunks_exact(20).filter_map(|e| {
        let (w0, w3, w4) = (le32(e, 0)?, le32(e, 12)?, le32(e, 16)?);
        let ancho = if w4 >> 12 & 3 == 1 { Ancho::M40 } else { Ancho::M20 };
        Some(Estado {
            fila: (w3 >> 24) as u8,
            marca: (w4 >> 14) as u8,
            // Sin fallo de acuse, de RTS ni de cola.
            acusada: w0 & 7 << 16 == 0,
            intentos: (w4 >> 24 & 0x1f) as u8,
            tasa: tasas::de_chip((w0 >> 6 & 7) as u8, (w0 & 0x3f) as u8, 1, ancho, 0, false),
        })
    })
}
