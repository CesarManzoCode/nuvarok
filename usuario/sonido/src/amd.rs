//! Los códecs HDMI/DP de las gráficas de AMD (fabricante 1002): no dan ELD ni
//! aceptan el infoframe por los verbos de la especificación; tienen los suyos
//! para lo que el monitor acepta, la asignación de canales y las ranuras. El
//! infoframe lo arma la gráfica con lo que se le fija aquí (el manejador de
//! video enciende el resto, `video::audio`).

use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::Codec;
use crate::controlador::Controlador;
use crate::fallo::Fallo;
use crate::hdmi::{Eld, Sad};
use crate::registros::{V_HDMI_FIJAR_CUENTA_CANALES, amd};

const FABRICANTE: u32 = 0x1002;
/// Bits de la respuesta de altavoces.
const ALTAVOCES: u32 = 0x7f;
const ES_DISPLAYPORT: u32 = 1 << 9;
/// Índices de la identificación del monitor.
const INFO_FABRICANTE: u32 = 0;
const INFO_PRODUCTO: u32 = 1;
const INFO_LARGO_NOMBRE: u32 = 2;
const INFO_NOMBRE: u32 = 5;
const LARGO_NOMBRE_MAXIMO: u32 = 18;
const HBR_CAPAZ: u32 = 0x01;
const HBR_ENCENDIDO: u32 = 0x10;
/// Rampa del conversor para PCM.
const RAMPA_PCM: u32 = 180;

pub fn es_amd(codec: &Codec) -> bool {
    codec.vendedor >> 16 == FABRICANTE
}

/// Desde la revisión 3 (la de Vega en adelante) hay identificación del
/// monitor, ranuras de a una y rampa.
fn rev3(codec: &Codec) -> bool {
    codec.vendedor == 0x1002_aa01 && codec.revision & 0xff00 >= 0x0300
}

/// Las tres letras del fabricante (PNP). El número llega con los dos bytes del
/// EDID en uno u otro orden: se toma el que da tres letras.
fn letras(valor: u16) -> String {
    let de = |v: u16| -> Option<String> {
        [10, 5, 0]
            .iter()
            .map(|c| {
                let n = ((v >> c) & 0x1f) as u8;
                (1..=26).contains(&n).then_some((n + 64) as char)
            })
            .collect()
    };
    de(valor.swap_bytes()).or_else(|| de(valor)).unwrap_or_else(|| String::from("???"))
}

/// Lo que el monitor acepta, armado con los verbos de AMD. `Ok(None)` si el
/// pin no lo tiene (la gráfica no lo programó).
pub fn leer_eld(ctl: &mut Controlador, codec: &Codec, pin: u16) -> Result<Option<Eld>, Fallo> {
    let d = codec.direccion;
    let altavoces = ctl.v12(d, pin, amd::LEER_ALTAVOCES, 0)?;
    if altavoces == 0 || altavoces == u32::MAX {
        return Ok(None);
    }
    let mut eld = Eld {
        origen: "verbos de AMD",
        version: 2,
        altavoces: (altavoces & ALTAVOCES) as u8,
        conexion: u8::from(altavoces & ES_DISPLAYPORT != 0),
        fabricante: String::from("???"),
        ..Eld::default()
    };
    if rev3(codec) {
        let mut info = |i: u32| -> Result<u32, Fallo> {
            ctl.v12(d, pin, amd::FIJAR_INDICE_MONITOR, i)?;
            ctl.v12(d, pin, amd::LEER_DATO_MONITOR, 0)
        };
        eld.fabricante = letras(info(INFO_FABRICANTE)? as u16);
        eld.producto = info(INFO_PRODUCTO)? as u16;
        let largo = info(INFO_LARGO_NOMBRE)?.min(LARGO_NOMBRE_MAXIMO);
        let mut nombre = Vec::new();
        for i in 0..largo {
            let c = info(INFO_NOMBRE + i)? as u8;
            if c == 0 {
                break;
            }
            nombre.push(c);
        }
        eld.monitor = String::from_utf8_lossy(&nombre).into_owned();
    }
    // Un descriptor por tipo de codificación de CEA-861; 9 (un bit) y 13 (DST)
    // no existen en esta gráfica.
    for tipo in 1..=14u8 {
        if tipo == 9 || tipo == 13 {
            continue;
        }
        ctl.v12(d, pin, amd::FIJAR_DESCRIPTOR, u32::from(tipo) << 3)?;
        let r = ctl.v12(d, pin, amd::LEER_DESCRIPTOR, 0)?;
        if r == u32::MAX {
            continue;
        }
        let [b0, frecuencias, detalle, estereo] = r.to_le_bytes();
        if frecuencias != 0 {
            eld.sads.push(Sad { formato: tipo, canales: (b0 & 7) + 1, frecuencias, detalle });
        }
        // El PCM trae además las frecuencias que admite con dos canales.
        if tipo == 1 && estereo != 0 && estereo != frecuencias {
            eld.sads.push(Sad { formato: 1, canales: 2, frecuencias: estereo, detalle });
        }
    }
    if eld.sads.is_empty() {
        return Ok(None);
    }
    let retraso = ctl.v12(d, pin, amd::LEER_RETRASO, 0)?;
    let (video, audio) = (retraso & 0xff, (retraso >> 8) & 0xff);
    // Formato de HDMI: 0 desconocido, n = (n - 1) * 2 ms, hasta 251.
    if video != 0 && audio != 0 && video <= 0xfb && audio <= 0xfb && video > audio {
        eld.demora_ms = (video - audio) * 2;
    }
    Ok(Some(eld))
}

/// Canales en el conversor, asignación y ranuras en el pin, sin mezcla hacia
/// abajo ni HBR (solo se manda PCM). `ca`: asignación de canales de CEA-861.
pub fn configurar_audio(ctl: &mut Controlador, codec: &Codec, pin: u16, conversor: u16, canales: u32, ca: u8) -> Result<(), Fallo> {
    let d = codec.direccion;
    let enviados = canales.max(2);
    ctl.v12(d, conversor, V_HDMI_FIJAR_CUENTA_CANALES, enviados - 1)?;
    ctl.v12(d, pin, amd::FIJAR_MEZCLA_ABAJO, 0)?;
    let de_a_una = rev3(codec);
    if de_a_una {
        ctl.v12(d, pin, amd::FIJAR_MODO_RANURAS, 1)?;
        ctl.v12(d, conversor, amd::FIJAR_RAMPA, RAMPA_PCM)?;
    }
    // La ranura i lleva el canal i del flujo (la mezcla ya los ordena como
    // CEA-861); sin las ranuras de a una, se fijan de a pares.
    let paso = if de_a_una { 1 } else { 2 };
    for ranura in (0..8u32).step_by(paso) {
        let verbo = amd::FIJAR_RANURA_PAR + ranura / 2 + (ranura % 2) * amd::SALTO_RANURA_IMPAR;
        let dato = if ranura < enviados { (ranura << 4) | 1 } else { 0 };
        ctl.v12(d, pin, verbo, dato)?;
    }
    ctl.v12(d, pin, amd::FIJAR_ASIGNACION, u32::from(ca))?;
    let hbr = ctl.v12(d, pin, amd::LEER_HBR, 0)?;
    if hbr != u32::MAX && hbr & HBR_CAPAZ != 0 && hbr & HBR_ENCENDIDO != 0 {
        ctl.v12(d, pin, amd::FIJAR_HBR, hbr & !HBR_ENCENDIDO)?;
    }
    Ok(())
}
