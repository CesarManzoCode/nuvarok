//! Audio por HDMI y DisplayPort: ELD del monitor, infoframe de audio,
//! cantidad de canales y asignación de ranuras.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::controlador::Controlador;
use crate::fallo::Fallo;
use crate::registros::*;

/// Un descriptor de audio corto del monitor (SAD, CEA-861).
#[derive(Clone, Copy, Debug, Default)]
pub struct Sad {
    /// 1 = PCM lineal.
    pub formato: u8,
    pub canales: u8,
    /// Bit 0 32 kHz, 1 44,1, 2 48, 3 88,2, 4 96, 5 176,4, 6 192.
    pub frecuencias: u8,
    /// PCM: bit 0 16 bits, 1 20, 2 24.
    pub detalle: u8,
}

/// Lo que el monitor dice de sí mismo (ELD).
#[derive(Clone, Debug, Default)]
pub struct Eld {
    pub bytes: Vec<u8>,
    pub version: u8,
    pub monitor: String,
    /// Fabricante en tres letras PNP.
    pub fabricante: String,
    pub producto: u16,
    /// 0 HDMI, 1 DisplayPort.
    pub conexion: u8,
    pub hdcp: bool,
    /// Demora de sincronía de audio en milisegundos.
    pub demora_ms: u32,
    /// Asignación de altavoces (bloque de CEA-861).
    pub altavoces: u8,
    pub sads: Vec<Sad>,
}

impl Eld {
    /// Canales máximos de PCM lineal que acepta el monitor.
    pub fn canales_pcm_max(&self) -> u8 {
        self.sads.iter().filter(|s| s.formato == 1).map(|s| s.canales).max().unwrap_or(2)
    }

    pub fn resumen(&self) -> String {
        let pcm = self.sads.iter().find(|s| s.formato == 1);
        let mut t = format!(
            "monitor «{}» ({}{:04x}), {}, ELD v{} de {} bytes, altavoces {:#04x}, demora de sincronía {} ms, HDCP {}",
            self.monitor,
            self.fabricante,
            self.producto,
            if self.conexion == 1 { "DisplayPort" } else { "HDMI" },
            self.version,
            self.bytes.len(),
            self.altavoces,
            self.demora_ms,
            if self.hdcp { "sí" } else { "no" }
        );
        if let Some(p) = pcm {
            const NOMBRES: [&str; 7] = ["32", "44,1", "48", "88,2", "96", "176,4", "192"];
            let mut f = String::new();
            for (i, n) in NOMBRES.iter().enumerate() {
                if p.frecuencias & (1 << i) != 0 {
                    if !f.is_empty() {
                        f.push(' ');
                    }
                    f.push_str(n);
                }
            }
            t.push_str(&format!(
                "; PCM hasta {} canales, {} kHz, {}{}{} bits",
                p.canales,
                f,
                if p.detalle & 1 != 0 { "16 " } else { "" },
                if p.detalle & 2 != 0 { "20 " } else { "" },
                if p.detalle & 4 != 0 { "24" } else { "" }
            ));
        } else {
            t.push_str("; sin PCM lineal entre sus descriptores");
        }
        t
    }
}

/// Lee el ELD del pin. `Ok(None)` si el pin no tiene ELD válido.
pub fn leer_eld(ctl: &mut Controlador, codec: u8, pin: u16) -> Result<Option<Eld>, Fallo> {
    let tamano = (ctl.v12(codec, pin, V_HDMI_TAMANO_DIP, 0x08)? & 0x1ff) as usize;
    let tope = if tamano == 0 { 256 } else { tamano.min(256) };
    let mut bytes = Vec::with_capacity(tope);
    for i in 0..tope {
        let r = ctl.v12(codec, pin, V_HDMI_LEER_ELD, i as u32)?;
        if r & ELD_VALIDO == 0 {
            break;
        }
        bytes.push(r as u8);
    }
    if bytes.len() < 20 {
        return Ok(None);
    }
    let mnl = (bytes[4] & 0x1f) as usize;
    let cantidad_sad = (bytes[5] >> 4) as usize;
    let mut eld = Eld {
        version: bytes[0] >> 3,
        conexion: (bytes[5] >> 2) & 3,
        hdcp: bytes[5] & 1 != 0,
        demora_ms: u32::from(bytes[6]) * 2,
        altavoces: bytes[7],
        producto: u16::from_le_bytes([bytes[18], bytes[19]]),
        ..Eld::default()
    };
    let m = u16::from_be_bytes([bytes[16], bytes[17]]);
    for corrimiento in [10, 5, 0] {
        eld.fabricante.push((((m >> corrimiento) & 0x1f) as u8 + 64) as char);
    }
    let fin_nombre = (20 + mnl).min(bytes.len());
    eld.monitor = String::from_utf8_lossy(&bytes[20..fin_nombre]).into_owned();
    let mut p = fin_nombre;
    for _ in 0..cantidad_sad {
        if p + 3 > bytes.len() {
            break;
        }
        eld.sads.push(Sad { formato: (bytes[p] >> 3) & 0xf, canales: (bytes[p] & 7) + 1, frecuencias: bytes[p + 1], detalle: bytes[p + 2] });
        p += 3;
    }
    eld.bytes = bytes;
    Ok(Some(eld))
}

/// Asignación de canales de CEA-861 para una cantidad de canales, o `None` si no se maneja.
pub fn asignacion(canales: u32) -> Option<u8> {
    match canales {
        1 | 2 => Some(0x00),
        6 => Some(0x0b),
        8 => Some(0x13),
        _ => None,
    }
}

/// Manda el infoframe de audio por el pin, fija la cantidad de canales en el
/// conversor y las ranuras en el pin.
pub fn configurar_audio(ctl: &mut Controlador, codec: u8, pin: u16, conversor: u16, canales: u32) -> Result<(), Fallo> {
    let ca = asignacion(canales).ok_or_else(|| Fallo::nuevo(biblioteca::Error::NoSoportado, format!("HDMI/DP: {} canales no tienen asignación de canales definida (se manejan 1, 2, 6 y 8)", canales)))?;
    let enviados = if canales == 1 { 2 } else { canales };
    let mut b = [0u8; 14];
    b[0] = 0x84;
    b[1] = 0x01;
    b[2] = 10;
    b[4] = (enviados - 1) as u8 & 7;
    b[7] = ca;
    let suma: u32 = b.iter().map(|&x| u32::from(x)).sum();
    b[3] = ((256 - (suma % 256)) % 256) as u8;
    ctl.v12(codec, conversor, V_HDMI_FIJAR_CUENTA_CANALES, enviados - 1)?;
    for i in 0..enviados {
        ctl.v12(codec, pin, V_HDMI_FIJAR_CANAL_RANURA, (i << 4) | i)?;
    }
    ctl.v12(codec, pin, V_HDMI_FIJAR_ENVIO_DIP, 0x00)?;
    ctl.v12(codec, pin, V_HDMI_FIJAR_INDICE_DIP, 0x00)?;
    for &x in &b {
        ctl.v12(codec, pin, V_HDMI_FIJAR_DATO_DIP, u32::from(x))?;
    }
    ctl.v12(codec, pin, V_HDMI_FIJAR_ENVIO_DIP, 0xc0)?;
    Ok(())
}
