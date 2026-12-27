//! El PSP, que valida y arranca el firmware de la NPU, y la SMU, que la
//! enciende, la apaga y fija sus relojes.
//!
//! El PSP lee el firmware por su dirección física: no pasa por la IOMMU de la
//! NPU, así que el núcleo la dice aunque la IOMMU esté traduciendo.

use alloc::format;

use controlador::pci::dma::{Coherente, Dma};
use biblioteca as nv;
use controlador::{Causa, Fallo, espera};
use nv::Aparato;

use crate::barras::Barras;
use crate::chips::{Chip, RegistrosPsp, RegistrosSmu};

const LISTO: u32 = 1 << 31;
const VALIDAR: u32 = 1;
const ARRANCAR: u32 = 2;
const SOLTAR: u32 = 3;
const COPIAR_AL_ARRANCAR: u32 = 1;
const ALINEACION: usize = 0x1_0000;
const PLAZO: u64 = 1_000_000;

/// El firmware en memoria baja para el PSP, alineado a 64 KiB.
pub struct Imagen {
    /// Se conserva mientras el PSP pueda leerla.
    _mem: Coherente,
    largo: usize,
    fisica: u64,
}

impl Imagen {
    pub fn nueva(aparato: &Aparato, dma: &Dma, firmware: &[u8]) -> Result<Imagen, Fallo> {
        if firmware.is_empty() || firmware.len() > 64 << 20 {
            return Err(Fallo::protocolo(format!("un firmware de {} bytes", firmware.len())));
        }
        let largo = firmware.len().next_multiple_of(ALINEACION);
        let mem = dma.coherente(largo + ALINEACION)?;
        // La alineación que pide el PSP es la de la dirección física.
        let base = mem.fisica_en(aparato, 0, largo + ALINEACION)?;
        let fisica = base.next_multiple_of(ALINEACION as u64);
        let en = (fisica - base) as usize;
        mem.copiar_a(en, firmware);
        mem.vaciar_cache(en, largo);
        Ok(Imagen { _mem: mem, largo, fisica })
    }
}

fn pedir(b: &Barras, r: &RegistrosPsp, orden: u32, argumentos: [u32; 3]) -> Result<(), Fallo> {
    let listo = |que: &str| {
        espera::bits(que, PLAZO, LISTO, LISTO, || b.leer(r.estado))
            .map(|_| ())
            .map_err(|f| f.en(&format!("orden {} del PSP", orden)))
    };
    listo("que el PSP esté libre")?;
    let valores = [orden, argumentos[0], argumentos[1], (argumentos[2] | orden << 24) & 0x00ff_ffff];
    for (registro, valor) in r.entradas.into_iter().zip(valores) {
        b.escribir(registro, valor);
    }
    b.escribir(r.timbre, 0);
    b.escribir(r.timbre, 1);
    listo("que el PSP termine")?;
    let codigo = b.leer(r.respuesta);
    if codigo != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("el PSP contestó {:#010x} a la orden {}", codigo, orden)));
    }
    Ok(())
}

/// Valida la imagen y arranca el procesador de la NPU con ella.
pub fn arrancar(b: &Barras, chip: &Chip, imagen: &Imagen) -> Result<(), Fallo> {
    let en = imagen.fisica;
    pedir(b, &chip.psp, VALIDAR, [en as u32, (en >> 32) as u32, imagen.largo as u32])
        .map_err(|f| f.en(&format!("validar el firmware en la dirección física {:#x}", en)))?;
    pedir(b, &chip.psp, ARRANCAR, [COPIAR_AL_ARRANCAR, 0, 0]).map_err(|f| f.en("arrancar el firmware"))
}

/// Suelta la memoria que el PSP reservó para el firmware.
pub fn soltar(b: &Barras, chip: &Chip) -> Result<(), Fallo> {
    pedir(b, &chip.psp, SOLTAR, [0, 0, 0])
}

/// Espera a que el firmware quede detenido tras suspenderlo.
pub fn esperar_detenido(b: &Barras, chip: &Chip) -> Result<(), Fallo> {
    espera::bits("que el procesador de la NPU quede detenido", PLAZO, 1, 1, || b.leer(chip.psp.modo_espera)).map(|_| ())
}

// --- SMU ------------------------------------------------------------------------------------------

const APAGAR: u32 = 0x4;
const ENCENDER: u32 = 0x3;
const RELOJ_MPNPU: u32 = 0x5;
const RELOJ_COLUMNAS: u32 = 0x6;
const NIVEL_BLANDO: u32 = 0x7;
const NIVEL_DURO: u32 = 0x8;

fn smu(b: &Barras, r: &RegistrosSmu, orden: u32, argumento: u32) -> Result<u32, Fallo> {
    if r.espera_timbre {
        espera::bits("que la SMU esté libre", PLAZO, 0x2, 0, || b.leer(r.timbre))?;
    }
    b.escribir(r.respuesta, 0);
    b.escribir(r.argumento, argumento);
    b.escribir(r.orden, orden);
    if r.espera_timbre {
        b.escribir(r.timbre, 1);
    }
    let mut respuesta = 0;
    espera::exigir(&format!("la orden {} de la SMU", orden), PLAZO, || {
        respuesta = b.leer(r.respuesta);
        respuesta != 0
    })?;
    let salida = b.leer(r.salida);
    if respuesta != 1 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("la SMU contestó {:#x} a la orden {}", respuesta, orden)));
    }
    Ok(salida)
}

pub fn encender(b: &Barras, chip: &Chip) -> Result<(), Fallo> {
    smu(b, &chip.smu, APAGAR, 0).map_err(|f| f.en("tomar la alimentación de la NPU"))?;
    smu(b, &chip.smu, ENCENDER, 0).map_err(|f| f.en("encender la NPU"))?;
    Ok(())
}

pub fn apagar(b: &Barras, chip: &Chip) -> Result<(), Fallo> {
    smu(b, &chip.smu, APAGAR, 0).map(|_| ()).map_err(|f| f.en("apagar la NPU"))
}

/// Fija los relojes del nivel y los dice en MHz.
pub fn nivel(b: &Barras, chip: &Chip, n: usize) -> Result<(u32, u32), Fallo> {
    let n = n.min(chip.relojes.len().saturating_sub(1));
    let (mpnpu, columnas) = chip.relojes.get(n).copied().unwrap_or((0, 0));
    if chip.por_niveles {
        smu(b, &chip.smu, NIVEL_DURO, n as u32)?;
        smu(b, &chip.smu, NIVEL_BLANDO, n as u32)?;
        Ok((mpnpu, columnas))
    } else {
        let mpnpu = smu(b, &chip.smu, RELOJ_MPNPU, mpnpu)?;
        let columnas = smu(b, &chip.smu, RELOJ_COLUMNAS, columnas)?;
        Ok((mpnpu, columnas))
    }
}
