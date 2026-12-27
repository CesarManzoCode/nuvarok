//! Los descriptores de DMA: enlace, buffer y las palabras de control y estado.
//! El AR5210 y el AR5211 usan el envío de dos palabras; el AR5212, el de
//! cuatro, con hasta cuatro velocidades (I-096).

use atheros_hal::acceso::{campo, sm};

use crate::chip::Gen;
use crate::regs as r;

/// Palabras que ocupa un descriptor; las dos primeras son enlace y buffer.
pub const PALABRAS: usize = 8;

/// Tipo de trama que se declara al chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TipoTrama {
    Normal,
    PsPoll,
    Baliza,
    RespuestaSonda,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Proteccion {
    Ninguna,
    /// RTS/CTS o CTS a sí mismo, con su velocidad y lo que hay que reservar.
    Rts { codigo: u8, duracion: u16 },
    Cts { codigo: u8, duracion: u16 },
}

pub struct PedidoTx {
    /// Largo de la trama en el aire, con FCS y lo que añade el cifrado.
    pub largo_aire: u32,
    pub largo_buffer: u32,
    pub largo_cabecera: u32,
    pub tipo: TipoTrama,
    /// Hasta cuatro intentos: código de velocidad y veces (0 si no se usa).
    pub tasas: [(u8, u8); 4],
    pub llave: Option<u8>,
    /// Antena fija (1 o 2) o 0 para que elija el chip.
    pub antena: u8,
    pub sin_acuse: bool,
    pub proteccion: Proteccion,
}

/// Las palabras de control de un envío (de la 2 en adelante).
pub fn preparar_tx(ver: Gen, p: &PedidoTx) -> [u32; 6] {
    let mut c = [0u32; 6];
    let (codigo, veces) = p.tasas[0];
    if ver == Gen::Ar5212 {
        c[0] = sm(p.largo_aire, r::TX4_CTL0_FRAME_LEN)
            | sm(63, r::TX4_CTL0_XMIT_POWER)
            | sm(u32::from(p.antena), r::TX4_CTL0_ANT_MODE)
            | r::TX4_CTL0_CLRDMASK
            | r::TX4_CTL0_INTREQ;
        c[1] = sm(p.largo_buffer, r::TX4_CTL1_BUF_LEN);
        let tipo = match p.tipo {
            TipoTrama::Normal => 0,
            TipoTrama::PsPoll => 2,
            TipoTrama::Baliza => 3,
            TipoTrama::RespuestaSonda => 4,
        };
        c[1] |= sm(tipo, r::TX4_CTL1_FRAME_TYPE);
        if p.sin_acuse {
            c[1] |= r::TX4_CTL1_NOACK;
        }
        if let Some(k) = p.llave {
            c[0] |= r::TX4_CTL0_KEY_VALID;
            c[1] |= sm(u32::from(k), r::TX4_CTL1_KEY_IDX);
        }
        c[2] = sm(u32::from(veces.max(1)), r::TX4_CTL2_TRIES0);
        c[3] = sm(u32::from(codigo), r::TX4_CTL3_RATE0);
        let campos = [
            (r::TX4_CTL2_TRIES1, r::TX4_CTL3_RATE1),
            (r::TX4_CTL2_TRIES2, r::TX4_CTL3_RATE2),
            (r::TX4_CTL2_TRIES3, r::TX4_CTL3_RATE3),
        ];
        for (&(codigo, veces), (m_veces, m_tasa)) in p.tasas[1..].iter().zip(campos) {
            if veces != 0 {
                c[2] |= sm(u32::from(veces), m_veces);
                c[3] |= sm(u32::from(codigo), m_tasa);
            }
        }
        let (marca, codigo, duracion) = match p.proteccion {
            Proteccion::Ninguna => return c,
            Proteccion::Rts { codigo, duracion } => (r::TX4_CTL0_RTSENA, codigo, duracion),
            Proteccion::Cts { codigo, duracion } => (r::TX4_CTL0_CTSENA, codigo, duracion),
        };
        c[0] |= marca;
        c[2] |= sm(u32::from(duracion), r::TX4_CTL2_RTS_DURATION);
        c[3] |= sm(u32::from(codigo), r::TX4_CTL3_RTS_CTS_RATE);
        return c;
    }

    c[0] = sm(p.largo_aire, r::TX2_CTL0_FRAME_LEN)
        | sm(u32::from(codigo), r::TX2_CTL0_XMIT_RATE)
        | r::TX2_CTL0_CLRDMASK
        | r::TX2_CTL0_INTREQ;
    c[1] = sm(p.largo_buffer, r::TX2_CTL1_BUF_LEN);
    if ver == Gen::Ar5210 {
        let tipo = match p.tipo {
            TipoTrama::Normal => 0,
            TipoTrama::PsPoll => 2,
            TipoTrama::Baliza | TipoTrama::RespuestaSonda => 3,
        };
        c[0] |= sm(p.largo_cabecera, r::TX2_CTL0_HEADER_LEN_5210) | sm(tipo, r::TX2_CTL0_FRAME_TYPE_5210);
    } else {
        let tipo = match p.tipo {
            TipoTrama::Normal => 0,
            TipoTrama::PsPoll => 2,
            TipoTrama::Baliza => 3,
            TipoTrama::RespuestaSonda => 4,
        };
        c[0] |= sm(u32::from(p.antena), r::TX2_CTL0_ANT_MODE_5211);
        c[1] |= sm(tipo, r::TX2_CTL1_FRAME_TYPE_5211);
        if p.sin_acuse {
            c[1] |= r::TX2_CTL1_NOACK_5211;
        }
    }
    if let Some(k) = p.llave {
        c[0] |= r::TX2_CTL0_KEY_VALID;
        let m = if ver == Gen::Ar5210 { r::TX2_CTL1_KEY_IDX_5210 } else { r::TX2_CTL1_KEY_IDX_5211 };
        c[1] |= sm(u32::from(k), m);
    }
    match p.proteccion {
        Proteccion::Rts { duracion, .. } | Proteccion::Cts { duracion, .. } => {
            c[0] |= r::TX2_CTL0_RTSENA;
            if ver == Gen::Ar5210 {
                c[1] |= sm(u32::from(duracion), r::TX2_CTL1_RTS_DURATION_5210);
            }
        }
        Proteccion::Ninguna => {}
    }
    c
}

/// Cómo acabó un envío.
#[derive(Clone, Copy, Debug)]
pub struct EstadoTx {
    pub ok: bool,
    /// Reintentos de RTS.
    pub cortos: u8,
    /// Reintentos de la trama en la última velocidad usada.
    pub largos: u8,
    /// La serie de velocidad con la que terminó.
    pub serie: u8,
    pub senal: u8,
    pub filtrada: bool,
    pub corta_de_datos: bool,
}

/// `None` mientras el chip no lo haya terminado.
pub fn estado_tx(ver: Gen, d: &[u32; PALABRAS]) -> Option<EstadoTx> {
    let (s0, s1) = if ver == Gen::Ar5212 { (d[6], d[7]) } else { (d[4], d[5]) };
    if s1 & r::TX_STAT1_DONE == 0 {
        return None;
    }
    let ok = s0 & r::TX_STAT0_OK != 0;
    Some(EstadoTx {
        ok,
        cortos: campo(s0, r::TX_STAT0_SHORT_RETRY) as u8,
        largos: campo(s0, r::TX_STAT0_LONG_RETRY) as u8,
        serie: if ver == Gen::Ar5212 { campo(s1, r::TX_STAT1_FINAL_IX) as u8 } else { 0 },
        senal: campo(s1, r::TX_STAT1_ACK_SIGNAL) as u8,
        filtrada: !ok && s0 & r::TX_STAT0_FILTERED != 0,
        corta_de_datos: !ok && s0 & r::TX_STAT0_FIFO != 0,
    })
}

/// La palabra del enlace y las de control de un buffer de recepción.
pub fn preparar_rx(buffer: u32, largo: u32) -> [u32; PALABRAS] {
    let mut d = [0u32; PALABRAS];
    d[1] = buffer;
    d[3] = sm(largo, r::RX_CTL1_BUF_LEN) | r::RX_CTL1_INTREQ;
    d
}

/// Lo que el chip dice de una trama recibida.
#[derive(Clone, Copy, Debug)]
pub struct EstadoRx {
    pub largo: u16,
    /// La trama sigue en el buffer siguiente.
    pub sigue: bool,
    pub codigo: u8,
    pub senal: u8,
    pub antena: u8,
    pub llave: Option<u8>,
    pub tsf: u16,
    pub crc: bool,
    pub desborde: bool,
    pub fisico: Option<u8>,
    pub sin_descifrar: bool,
    pub michael: bool,
}

/// `None` mientras el buffer siga vacío.
pub fn estado_rx(ver: Gen, d: &[u32; PALABRAS]) -> Option<EstadoRx> {
    let (s0, s1) = (d[4], d[5]);
    if s1 & r::RX_STAT1_DONE == 0 {
        return None;
    }
    let ok = s1 & r::RX_STAT1_OK != 0;
    let mut e = EstadoRx {
        largo: 0,
        sigue: false,
        codigo: 0,
        senal: 0,
        antena: 0,
        llave: None,
        tsf: 0,
        crc: false,
        desborde: false,
        fisico: None,
        sin_descifrar: false,
        michael: false,
    };
    if ver == Gen::Ar5212 {
        e.largo = campo(s0, r::RX5212_STAT0_DATA_LEN) as u16;
        e.sigue = s0 & r::RX5212_STAT0_MORE != 0;
        e.senal = campo(s0, r::RX5212_STAT0_SIGNAL) as u8;
        e.codigo = campo(s0, r::RX5212_STAT0_RATE) as u8;
        e.antena = campo(s0, r::RX5212_STAT0_ANTENNA) as u8;
        e.tsf = campo(s1, r::RX5212_STAT1_TSTAMP) as u16;
        if s1 & r::RX5212_STAT1_KEY_VALID != 0 {
            e.llave = Some(campo(s1, r::RX5212_STAT1_KEY_IDX) as u8);
        }
        if !ok {
            e.crc = s1 & r::RX5212_STAT1_CRC != 0;
            if s1 & r::RX5212_STAT1_PHY != 0 {
                e.fisico = Some(campo(s1, r::RX5212_STAT1_PHY_CODE) as u8);
            }
            e.sin_descifrar = s1 & r::RX5212_STAT1_DECRYPT != 0;
            e.michael = s1 & r::RX5212_STAT1_MIC != 0;
        }
    } else {
        e.largo = campo(s0, r::RX5210_STAT0_DATA_LEN) as u16;
        e.sigue = s0 & r::RX5210_STAT0_MORE != 0;
        e.senal = campo(s0, r::RX5210_STAT0_SIGNAL) as u8;
        e.codigo = campo(s0, r::RX5210_STAT0_RATE) as u8;
        e.antena = if ver == Gen::Ar5211 {
            campo(s0, r::RX5210_STAT0_ANT_5211) as u8
        } else if s0 & r::RX5210_STAT0_ANT_5210 != 0 {
            2
        } else {
            1
        };
        e.tsf = campo(s1, r::RX5210_STAT1_TSTAMP) as u16;
        if s1 & r::RX5210_STAT1_KEY_VALID != 0 {
            e.llave = Some(campo(s1, r::RX5210_STAT1_KEY_IDX) as u8);
        }
        if !ok {
            e.crc = s1 & r::RX5210_STAT1_CRC != 0;
            e.desborde = ver == Gen::Ar5210 && s1 & r::RX5210_STAT1_FIFO != 0;
            if s1 & r::RX5210_STAT1_PHY != 0 {
                e.fisico = Some(campo(s1, r::RX5210_STAT1_PHY) as u8);
            }
            e.sin_descifrar = s1 & r::RX5210_STAT1_DECRYPT != 0;
        }
    }
    Some(e)
}
