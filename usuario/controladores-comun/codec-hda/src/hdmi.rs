//! Audio por HDMI y DisplayPort: lo que el monitor acepta (ELD), y el camino
//! del audio hasta él (infoframe, cantidad de canales, ranuras). Aquí van los
//! verbos de la especificación; los códecs que usan los suyos (AMD) están en
//! `amd`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};

use crate::bus::Bus;
use crate::verbos::*;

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
    /// De dónde salió.
    pub origen: &'static str,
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
    /// Lo que todo aparato con audio HDMI debe aceptar («audio básico»:
    /// PCM de dos canales a 32, 44,1 y 48 kHz en 16 bits), para cuando hay
    /// presencia pero no descriptores.
    pub fn basico() -> Eld {
        Eld {
            origen: "audio básico supuesto",
            altavoces: 0x01,
            sads: alloc::vec![Sad { formato: 1, canales: 2, frecuencias: 0x07, detalle: 0x01 }],
            ..Eld::default()
        }
    }

    fn pcm(&self) -> impl Iterator<Item = &Sad> {
        self.sads.iter().filter(|s| s.formato == 1)
    }

    /// Canales máximos de PCM lineal que acepta el monitor.
    pub fn canales_pcm_max(&self) -> u8 {
        self.pcm().map(|s| s.canales).max().unwrap_or(2)
    }

    /// Frecuencias que acepta con `canales` canales, como máscara de `FRECUENCIAS`.
    pub fn frecuencias(&self, canales: u32) -> u32 {
        // Bits 0..6 del descriptor = 32, 44,1, 48, 88,2, 96, 176,4 y 192 kHz,
        // que en `FRECUENCIAS` son los índices 4..10.
        self.pcm().filter(|s| u32::from(s.canales) >= canales).fold(0, |m, s| m | (u32::from(s.frecuencias & 0x7f) << 4))
    }

    /// Profundidades que acepta, como máscara de `PROFUNDIDADES`.
    pub fn profundidades(&self) -> u32 {
        // Detalle: bit 0 16 bits, 1 20, 2 24, que en `PROFUNDIDADES` son los
        // índices 1..3; quien acepta 24 los recibe también en 4 bytes (32).
        let d = self.pcm().fold(0u8, |m, s| m | s.detalle);
        (u32::from(d & 7) << 1) | if d & 4 != 0 { 1 << 4 } else { 0 }
    }

    pub fn resumen(&self) -> String {
        let pcm = self.pcm().max_by_key(|s| s.canales);
        let mut t = format!(
            "monitor «{}» ({}{:04x}), {}, ELD v{} ({}), altavoces {:#04x}, demora de sincronía {} ms, HDCP {}",
            self.monitor,
            self.fabricante,
            self.producto,
            if self.conexion == 1 { "DisplayPort" } else { "HDMI" },
            self.version,
            self.origen,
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
pub fn leer_eld(bus: &Bus, pin: u16) -> Result<Option<Eld>, Fallo> {
    let tamano = (bus.v12(pin, V_HDMI_TAMANO_DIP, 0x08)? & 0x1ff) as usize;
    let tope = if tamano == 0 { 256 } else { tamano.min(256) };
    let mut bytes = Vec::with_capacity(tope);
    for i in 0..tope {
        let r = bus.v12(pin, V_HDMI_LEER_ELD, i as u32)?;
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
        origen: "leído del códec",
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

/// Cómo se arma el infoframe de audio.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trama {
    Hdmi,
    DisplayPort,
    /// Las gráficas de NVIDIA esperan por DisplayPort la disposición de HDMI
    /// con la cabecera de DisplayPort.
    NvidiaDisplayPort,
}

/// Manda el infoframe de audio por el pin, fija la cantidad de canales en el
/// conversor y las ranuras en el pin.
pub fn configurar_audio(bus: &Bus, pin: u16, conversor: u16, canales: u32, trama: Trama) -> Result<(), Fallo> {
    let ca = asignacion(canales).ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("HDMI/DP: {} canales no tienen asignación de canales definida (se manejan 1, 2, 6 y 8)", canales)))?;
    let enviados = if canales == 1 { 2 } else { canales };
    let mut b = [0u8; 14];
    b[0] = 0x84;
    if trama == Trama::DisplayPort {
        // Cabecera del paquete secundario de DisplayPort: largo 0x1b y
        // versión 1.1; sin suma de comprobación.
        b[1] = 0x1b;
        b[2] = 0x11 << 2;
        b[3] = (enviados - 1) as u8 & 7;
        b[6] = ca;
    } else {
        (b[1], b[2]) = if trama == Trama::NvidiaDisplayPort { (0x1b, 0x11 << 2) } else { (0x01, 10) };
        b[4] = (enviados - 1) as u8 & 7;
        b[7] = ca;
        let suma: u32 = b.iter().map(|&x| u32::from(x)).sum();
        b[3] = ((256 - (suma % 256)) % 256) as u8;
    }
    bus.v12(conversor, V_HDMI_FIJAR_CUENTA_CANALES, enviados - 1)?;
    for i in 0..enviados {
        bus.v12(pin, V_HDMI_FIJAR_CANAL_RANURA, (i << 4) | i)?;
    }
    bus.v12(pin, V_HDMI_FIJAR_ENVIO_DIP, 0x00)?;
    bus.v12(pin, V_HDMI_FIJAR_INDICE_DIP, 0x00)?;
    for &x in &b {
        bus.v12(pin, V_HDMI_FIJAR_DATO_DIP, u32::from(x))?;
    }
    bus.v12(pin, V_HDMI_FIJAR_ENVIO_DIP, 0xc0)?;
    Ok(())
}

/// Deja de mandar el infoframe de audio por el pin.
pub fn apagar_audio(bus: &Bus, pin: u16) -> Result<(), Fallo> {
    bus.v12(pin, V_HDMI_FIJAR_ENVIO_DIP, 0)?;
    Ok(())
}
