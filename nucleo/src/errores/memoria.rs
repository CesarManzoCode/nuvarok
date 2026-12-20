//! Controladores de memoria (UMC) de AMD: si hay ECC, y traducción de la
//! dirección normalizada de un error a dirección física del sistema.
//!
//! # ECC (I-023)
//! Cada canal es un UMC; sus registros se leen por la red de gestión del
//! sistema (SMN) con la ventana índice/dato del complejo raíz (00:00.0,
//! configuración 0x60 índice y 0x64 dato). Base del canal `n`:
//! `0x50000 + (n << 20)`. `SDP_CTRL` (+0x104) bit 31: canal iniciado (en
//! uso); `UMC_CAP_HI` (+0xDF4) bit 30: ECC habilitado; `UMC_CFG` (+0x100) bit
//! 12: los DIMM tienen ECC. Solo se lee.
//!
//! # Traducción (I-023)
//! El error de un UMC trae la dirección normalizada del canal. Se pasa a la del
//! sistema con el mapa de DRAM del tejido de datos (D18F0, D18F1), solo en los
//! casos que se saben hacer con certeza: tejido DF2 o DF3, un mapa válido,
//! sin intercalado entre dados ni zócalos, y uno o dos canales intercalados
//! sin mezcla (hash). En cualquier otro caso se dice por qué no se tradujo y
//! se informa la normalizada.

use crate::aparatos::ecam;
use crate::aparatos::pci::Direccion;
use crate::sinc::Candado;

const AMD: u16 = 0x1022;
const SMN_INDICE: u16 = 0x60;
const SMN_DATO: u16 = 0x64;
const UMC_CFG: u32 = 0x100;
const UMC_SDP_CTRL: u32 = 0x104;
const UMC_CAP_HI: u32 = 0xDF4;
const SDP_INICIADO: u32 = 1 << 31;
const CAP_ECC: u32 = 1 << 30;
const CFG_DIMM_ECC: u32 = 1 << 12;

/// La ventana SMN es un par índice/dato: una lectura a la vez.
static SMN: Candado<()> = Candado::new(());

const fn complejo_raiz() -> Direccion {
    Direccion::nueva(0, 0, 0, 0)
}

const fn tejido(funcion: u8) -> Direccion {
    Direccion::nueva(0, 0, 0x18, funcion)
}

/// Lee un registro de 32 bits por SMN. `None` si 00:00.0 no es de AMD.
fn leer_smn(direccion: u32) -> Option<u32> {
    let raiz = complejo_raiz();
    if ecam::leer16(raiz, 0) != AMD {
        return None;
    }
    let _ventana = SMN.lock();
    ecam::escribir32(raiz, SMN_INDICE, direccion);
    Some(ecam::leer32(raiz, SMN_DATO))
}

/// Estado de un canal: (en uso, ECC habilitado, DIMM con ECC). `None` si no
/// se pudo leer.
pub(super) fn estado_canal(canal: u32) -> Option<(bool, bool, bool)> {
    if canal >= 16 {
        return None;
    }
    let base = 0x50000 + (canal << 20);
    let sdp = leer_smn(base + UMC_SDP_CTRL)?;
    let cap = leer_smn(base + UMC_CAP_HI)?;
    let cfg = leer_smn(base + UMC_CFG)?;
    if sdp == u32::MAX && cap == u32::MAX {
        return None;
    }
    let en_uso = sdp & SDP_INICIADO != 0;
    Some((en_uso, en_uso && cap & CAP_ECC != 0, cfg & CFG_DIMM_ECC != 0))
}

/// Versión del tejido de datos.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tejido {
    Df2,
    Df3,
}

fn version_tejido() -> Result<Tejido, &'static str> {
    if ecam::leer16(tejido(0), 0) != AMD {
        return Err("no hay tejido de datos de AMD en 00:18.0");
    }
    // D18F0x040 bits 27:24: revisión mayor (0 antes de DF4).
    if (ecam::leer32(tejido(0), 0x40) >> 24) & 0xF != 0 {
        return Err("tejido de datos DF4 o posterior: su traducción no está implementada");
    }
    // D18F1x150: máscara de componente de DF3.5 (cero antes).
    if ecam::leer32(tejido(1), 0x150) & 0xFFFF != 0 {
        return Err("tejido de datos DF3.5: su traducción no está implementada");
    }
    // D18F1x208 bits 9:0: máscara de componente de DF3 (cero en DF2).
    Ok(if ecam::leer32(tejido(1), 0x208) & 0x3FF != 0 { Tejido::Df3 } else { Tejido::Df2 })
}

/// Dirección física del sistema de la dirección normalizada `normalizada`
/// del canal `canal`, o por qué no se pudo.
pub(super) fn traducir(normalizada: u64, canal: u32) -> Result<u64, &'static str> {
    let df = version_tejido()?;
    let f0 = tejido(0);
    let mut direccion = normalizada;
    let mut mapa = 0u16;
    // D18F0x1B4 (DramOffset): bit 0 habilitado; el desplazamiento alto en
    // unidades de 256 MiB (DF2 bits 31:20, DF3 bits 31:12).
    let desplazamiento = ecam::leer32(f0, 0x1B4);
    if desplazamiento & 1 != 0 {
        let alto = match df {
            Tejido::Df2 => u64::from((desplazamiento >> 20) & 0xFFF) << 28,
            Tejido::Df3 => u64::from((desplazamiento >> 12) & 0xF_FFFF) << 28,
        };
        if direccion >= alto {
            direccion -= alto;
            mapa = 1;
        }
    }
    let base = ecam::leer32(f0, 0x110 + 8 * mapa);
    let limite = ecam::leer32(f0, 0x114 + 8 * mapa);
    if base & 1 == 0 {
        return Err("el mapa de DRAM del tejido no es válido");
    }
    let hueco = base & (1 << 1) != 0;
    let (canales, seleccion, dados, zocalos) = match df {
        Tejido::Df2 => ((base >> 4) & 0xF, (base >> 8) & 0x7, (limite >> 10) & 0x3, (limite >> 8) & 0x1),
        Tejido::Df3 => ((base >> 2) & 0xF, (base >> 9) & 0x7, (base >> 6) & 0x3, (base >> 8) & 0x1),
    };
    if dados != 0 || zocalos != 0 {
        return Err("la memoria está intercalada entre dados o zócalos");
    }
    if seleccion > 3 {
        return Err("bit de intercalado fuera de lo conocido");
    }
    let bits_canal = match canales {
        0 => 0u32,
        1 => 1,
        _ => return Err("intercalado de más de dos canales o con mezcla (hash)"),
    };
    let base_dram = u64::from((base >> 12) & 0xF_FFFF) << 28;
    let limite_dram = (u64::from((limite >> 12) & 0xF_FFFF) << 28) | 0xFFF_FFFF;
    if bits_canal == 1 {
        // La dirección del sistema es XXXX·I·YYYY: I (el canal) va en el bit
        // de intercalado y lo de arriba se corre uno.
        let bit = 8 + seleccion;
        let bajo = direccion & ((1u64 << bit) - 1);
        let alto = (direccion >> bit) << (bit + 1);
        direccion = alto | (u64::from(canal & 1) << bit) | bajo;
    }
    direccion = direccion.checked_add(base_dram).ok_or("la dirección se sale de 64 bits")?;
    if hueco {
        // D18F0x104 bits 31:24: base del hueco de E/S bajo 4 GiB.
        let hueco_base = u64::from(ecam::leer32(f0, 0x104) & 0xFF00_0000);
        if hueco_base != 0 && direccion >= hueco_base {
            direccion += (1u64 << 32) - hueco_base;
        }
    }
    if direccion > limite_dram {
        return Err("la dirección calculada pasa el límite del mapa de DRAM");
    }
    Ok(direccion)
}
