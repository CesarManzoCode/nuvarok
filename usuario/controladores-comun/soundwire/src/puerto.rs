//! El puerto de datos de un periférico: con `PuertoSoundWire` (lo que calculó
//! el maestro) se programan los dos bancos iguales y se prepara; la tarjeta
//! activa el banco al arrancar el flujo.

use controlador::familias::sonido::{AparatoSoundWire, PuertoSoundWire};
use controlador::{Con, Fallo, espera};

use crate::registros::*;

/// Cuánto se espera a que un puerto quede preparado.
const PLAZO_PREPARAR_US: u64 = 100_000;

fn en(puerto: u8, registro: u32) -> u32 {
    u32::from(puerto) * DPN_PASO + registro
}

/// Programa el puerto `puerto` del periférico y lo prepara. `preparar` es
/// `false` en los periféricos que no tienen la máquina de preparación (todos sus
/// puertos están siempre listos).
pub fn configurar(aparato: &dyn AparatoSoundWire, puerto: u8, p: &PuertoSoundWire, preparar: bool) -> Result<(), Fallo> {
    if p.bits == 0 || p.intervalo_muestra == 0 {
        return Err(Fallo::protocolo(alloc::format!(
            "puerto SoundWire sin datos: {} bits, intervalo {}",
            p.bits, p.intervalo_muestra
        )));
    }
    // Flujo isócrono, datos normales.
    aparato.escribir(en(puerto, DPN_PORTCTRL), 0).con("DPn_PortCtrl")?;
    aparato.escribir(en(puerto, DPN_BLOCKCTRL1), p.bits - 1).con("DPn_BlockCtrl1")?;
    let intervalo = u32::from(p.intervalo_muestra) - 1;
    for banco in [0, BANCO] {
        let r = |x| en(puerto, x + banco);
        aparato.escribir(r(DPN_BLOCKCTRL2), p.grupo_bloque).con("DPn_BlockCtrl2")?;
        aparato.escribir(r(DPN_SAMPLECTRL1), intervalo as u8).con("DPn_SampleCtrl1")?;
        aparato.escribir(r(DPN_SAMPLECTRL2), (intervalo >> 8) as u8).con("DPn_SampleCtrl2")?;
        aparato.escribir(r(DPN_OFFSETCTRL1), p.desplazamiento1).con("DPn_OffsetCtrl1")?;
        aparato.escribir(r(DPN_OFFSETCTRL2), p.desplazamiento2).con("DPn_OffsetCtrl2")?;
        aparato.escribir(r(DPN_HCTRL), (p.hinicio << 4) | (p.hfin & 0x0f)).con("DPn_HCtrl")?;
        aparato.escribir(r(DPN_BLOCKCTRL3), p.modo_bloque).con("DPn_BlockCtrl3")?;
    }
    if preparar {
        aparato.escribir(en(puerto, DPN_PREPARECTRL), p.canales).con("DPn_PrepareCtrl")?;
        let mut ultimo = 0u8;
        let listo = espera::hasta(PLAZO_PREPARAR_US, || {
            ultimo = aparato.leer(en(puerto, DPN_PREPARESTATUS)).unwrap_or(0xff);
            ultimo & p.canales == 0
        });
        if !listo {
            return Err(Fallo::plazo(&alloc::format!(
                "preparar el puerto {} (DPn_PrepareStatus = {:#04x}, canales {:#04x})",
                puerto, ultimo, p.canales
            )));
        }
    }
    for banco in [0, BANCO] {
        aparato.escribir(en(puerto, DPN_CHANNELEN + banco), p.canales).con("DPn_ChannelEn")?;
    }
    Ok(())
}

/// Apaga los canales del puerto y deshace la preparación.
pub fn apagar(aparato: &dyn AparatoSoundWire, puerto: u8, preparar: bool) -> Result<(), Fallo> {
    for banco in [0, BANCO] {
        aparato.escribir(en(puerto, DPN_CHANNELEN + banco), 0).con("DPn_ChannelEn")?;
    }
    if preparar {
        aparato.escribir(en(puerto, DPN_PREPARECTRL), 0).con("DPn_PrepareCtrl")?;
    }
    Ok(())
}
