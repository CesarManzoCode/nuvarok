//! Los descriptores: el de envío (40 o 48 bytes) delante de cada paquete y el de
//! recepción (24 bytes) delante de cada trama recibida.

use alloc::vec::Vec;

/// Cola del chip que se anota en el descriptor. Las de datos son el TID.
pub const QSEL_BALIZA: u32 = 16;
pub const QSEL_ALTA: u32 = 17;
pub const QSEL_GESTION: u32 = 18;
pub const QSEL_ORDENES: u32 = 19;

/// Lo que dice el descriptor de un envío.
#[derive(Clone, Default)]
pub struct InfoTx {
    pub qsel: u32,
    pub macid: u32,
    pub rate_id: u32,
    pub rate: u32,
    pub ancho: u32,
    pub de_grupo: bool,
    pub tipo_cifrado: u32,
    pub tasa_fija: bool,
    pub sin_bajar_tasa: bool,
    pub limite_antiguo: bool,
    pub rts: bool,
    pub cabecera_usa_nav: bool,
    pub agregar: bool,
    pub densidad: u32,
    /// MPDU juntos como mucho, en pares.
    pub max_agregados: u32,
    pub gi_corto: bool,
    pub ldpc: bool,
    pub stbc: bool,
    /// Pedir el informe de entrega, con este número.
    pub informe: Option<u16>,
    pub numera_chip: bool,
    pub sin_secuencia_por_cola: bool,
    pub secuencia: u32,
    pub para_bt: bool,
    /// Dónde está el elemento TIM de una baliza, contado desde el cuerpo.
    pub tim: u32,
    /// Es una orden al firmware: va sin desplazamiento ni marca de último.
    pub orden: bool,
}

/// Arma el descriptor y le pega la trama. `palabras_suma` son las palabras de 16
/// bits que entran en la suma de comprobación; 0 para PCIe, que no la usa.
pub fn armar(info: &InfoTx, trama: &[u8], largo_desc: usize, palabras_suma: usize) -> Vec<u8> {
    let largo_desc = largo_desc.clamp(40, 48);
    let mut v = alloc::vec![0u8; largo_desc + trama.len()];
    let b = |x: bool, n: u32| u32::from(x) << n;
    let mut w = [0u32; 12];
    let desde = if info.orden { 0 } else { largo_desc as u32 };
    w[0] = (trama.len() as u32 & 0xffff) | (desde << 16) | b(info.de_grupo, 24) | b(!info.orden, 26) | b(info.sin_secuencia_por_cola, 31);
    w[1] = (info.macid & 0xff)
        | ((info.qsel & 0x1f) << 8)
        | ((info.rate_id & 0x1f) << 16)
        | ((info.tipo_cifrado & 3) << 22)
        | b(info.qsel == QSEL_ALTA, 29);
    w[2] = b(info.agregar, 12) | b(info.informe.is_some(), 19) | ((info.densidad & 7) << 20) | b(info.para_bt, 23);
    w[3] = b(info.tasa_fija, 8)
        | b(info.sin_bajar_tasa, 10)
        | b(info.rts, 12)
        | b(info.cabecera_usa_nav, 15)
        | ((info.max_agregados & 0x1f) << 17);
    w[4] = info.rate & 0x7f;
    if info.limite_antiguo {
        w[4] |= 0x1f << 8;
    }
    w[5] = b(info.gi_corto, 4) | ((info.ancho & 3) << 5) | b(info.ldpc, 7) | (u32::from(info.stbc) << 8);
    if info.rts {
        // RTS a 24 Mb/s con preámbulo corto.
        w[4] |= 0x08 << 24;
        w[5] |= 1 << 12;
    }
    w[6] = u32::from(info.informe.unwrap_or(0)) & 0xfff;
    w[8] = b(info.numera_chip, 15);
    w[9] = (info.secuencia & 0xfff) << 12;
    if info.tim != 0 {
        w[9] |= (1 << 7) | (info.tim & 0x7f);
    }
    for (i, palabra) in w.iter().enumerate().take(largo_desc / 4) {
        if let Some(d) = v.get_mut(i * 4..i * 4 + 4) {
            d.copy_from_slice(&palabra.to_le_bytes());
        }
    }
    if palabras_suma != 0 {
        let mut suma = 0u16;
        for par in v.chunks_exact(2).take(palabras_suma.min(largo_desc / 2)) {
            suma ^= u16::from_le_bytes([par[0], par[1]]);
        }
        if let Some(d) = v.get_mut(28..30) {
            d.copy_from_slice(&suma.to_le_bytes());
        }
    }
    if let Some(d) = v.get_mut(largo_desc..) {
        d.copy_from_slice(trama);
    }
    v
}

/// Una recepción ya separada de su descriptor.
pub struct Recibido<'a> {
    pub trama: &'a [u8],
    /// Informe de estado del chip (PHY), si vino.
    pub phy: Option<&'a [u8]>,
    /// Es un mensaje del firmware, no una trama.
    pub del_firmware: bool,
    pub crc_mal: bool,
    pub icv_mal: bool,
    pub descifrada: bool,
    pub macid: u32,
    pub tasa: u32,
    pub ancho: u32,
    pub tsf: u32,
}

/// Separa el primer paquete de `bloque` y dice dónde empieza el siguiente (los
/// bloques agregados de USB y SDIO alinean a 8). `None` si ya no cabe ninguno.
pub fn leer(bloque: &[u8], largo_desc: usize) -> Option<(Recibido<'_>, usize)> {
    let palabra = |i: usize| -> Option<u32> {
        let b = bloque.get(i * 4..i * 4 + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let w0 = palabra(0)?;
    let largo = (w0 & 0x3fff) as usize;
    if largo == 0 {
        return None;
    }
    let info = ((w0 >> 16) & 0xf) as usize * 8;
    let corrido = ((w0 >> 24) & 3) as usize;
    let del_firmware = palabra(2)? & (1 << 28) != 0;
    let desde_phy = largo_desc.checked_add(corrido)?;
    let desde = desde_phy.checked_add(info)?;
    let hasta = desde.checked_add(largo)?;
    let trama = bloque.get(desde..hasta)?;
    let phy = if w0 & (1 << 26) != 0 && info >= 8 { bloque.get(desde_phy..desde) } else { None };
    let r = Recibido {
        trama,
        phy,
        del_firmware,
        crc_mal: w0 & (1 << 14) != 0,
        icv_mal: w0 & (1 << 15) != 0,
        descifrada: w0 & (1 << 27) == 0 && (w0 >> 20) & 7 != 0,
        macid: palabra(1)? & 0x7f,
        tasa: palabra(3)? & 0x7f,
        ancho: (palabra(4)? >> 4) & 3,
        tsf: palabra(5)?,
    };
    Some((r, hasta.checked_add(7)? & !7))
}
