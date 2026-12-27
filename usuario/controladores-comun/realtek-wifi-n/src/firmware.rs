//! La carga del firmware del microcontrolador del chip (un 8051): se copia por
//! páginas de 4 KiB a su RAM, se comprueba la suma que calcula el chip y se
//! espera a que arranque.

use alloc::format;

use controlador::fallo::{Causa, Fallo};

use crate::bus::{Bus, esperar, m8, m16, m32};
use crate::chip::Chip;
use crate::regs as r;

const CABECERA: usize = 32;
const PAGINA: usize = 4096;
/// Las páginas que caben: el número va en tres bits.
const PAGINAS: usize = 8;

/// Las firmas (sin el último dígito) de las cabeceras de esta familia.
const FIRMAS: [u16; 9] = [0x92e0, 0x92c0, 0x88e0, 0x88c0, 0x5300, 0x2300, 0x88f0, 0x10b0, 0x92f0];

/// Quita la cabecera y devuelve el código y su versión (mayor, menor).
pub(crate) fn separar<'a>(nombre: &str, datos: &'a [u8]) -> Result<(&'a [u8], (u16, u8)), Fallo> {
    if datos.len() <= CABECERA {
        return Err(Fallo::protocolo(format!("el firmware {} está cortado ({} bytes)", nombre, datos.len())));
    }
    let firma = u16::from_le_bytes([datos[0], datos[1]]);
    if !FIRMAS.contains(&(firma & 0xfff0)) {
        return Err(Fallo::protocolo(format!("el firmware {} no es de esta familia (firma {:#06x})", nombre, firma)));
    }
    let version = (u16::from_le_bytes([datos[4], datos[5]]), datos[6]);
    let codigo = &datos[CABECERA..];
    if codigo.len() > PAGINA * PAGINAS {
        return Err(Fallo::protocolo(format!("el firmware {} no cabe en el chip ({} bytes)", nombre, codigo.len())));
    }
    Ok((codigo, version))
}

/// Reinicia el 8051 sin tocar el resto del chip.
pub(crate) fn reiniciar_8051(bus: &dyn Bus, chip: Chip) {
    match chip {
        Chip::R8188E => {
            m16(bus, r::SYS_FUNC, r::SYS_FUNC_CPU_ENABLE, 0);
            m16(bus, r::SYS_FUNC, 0, r::SYS_FUNC_CPU_ENABLE);
        }
        _ => {
            if chip == Chip::R8723B {
                m8(bus, r::RSV_CTRL, 1 << 1, 0);
            }
            m8(bus, r::RSV_CTRL + 1, 1 << 0, 0);
            let funciones = bus.leer16(r::SYS_FUNC) & !(r::SYS_FUNC_CPU_ENABLE as u16);
            bus.escribir16(r::SYS_FUNC, funciones);
            if chip == Chip::R8723B {
                m8(bus, r::RSV_CTRL, 1 << 1, 0);
            }
            m8(bus, r::RSV_CTRL + 1, 0, 1 << 0);
            bus.escribir16(r::SYS_FUNC, funciones | r::SYS_FUNC_CPU_ENABLE as u16);
        }
    }
}

/// Antes de apagar: si el firmware corre, se le pide que se detenga solo.
pub(crate) fn detener(bus: &dyn Bus) {
    bus.escribir8(r::HMTFR + 3, 0x20);
    let parado = esperar("", 100, 50, || u32::from(bus.leer16(r::SYS_FUNC)) & r::SYS_FUNC_CPU_ENABLE == 0);
    if parado.is_err() {
        m16(bus, r::SYS_FUNC, r::SYS_FUNC_CPU_ENABLE, 0);
    }
}

fn copiar(bus: &dyn Bus, codigo: &[u8]) -> Result<(), Fallo> {
    m8(bus, r::SYS_FUNC + 1, 0, 4);
    m16(bus, r::SYS_FUNC, 0, r::SYS_FUNC_CPU_ENABLE);
    if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_RAM_SEL != 0 {
        bus.escribir8(r::MCU_FW_DL, 0);
    }
    m8(bus, r::MCU_FW_DL, 0, r::MCU_FW_DL_ENABLE);
    m32(bus, r::MCU_FW_DL, 1 << 19, 0);
    m8(bus, r::MCU_FW_DL, 0, r::MCU_FW_DL_CSUM_REPORT);
    let mut resultado = Ok(());
    for (i, pagina) in codigo.chunks(PAGINA).enumerate() {
        m8(bus, r::MCU_FW_DL + 2, 0x07, i as u32 & 0x07);
        resultado = bus.escribir_bloque(r::FW_START_ADDRESS, pagina);
        if resultado.is_err() {
            break;
        }
    }
    m16(bus, r::MCU_FW_DL, r::MCU_FW_DL_ENABLE, 0);
    resultado
}

fn arrancar(bus: &dyn Bus, chip: Chip) -> Result<(), Fallo> {
    esperar("el chip no dio por buena la copia del firmware (suma)", 1000, 50, || {
        bus.leer32(r::MCU_FW_DL) & r::MCU_FW_DL_CSUM_REPORT != 0
    })?;
    m32(bus, r::MCU_FW_DL, r::MCU_WINT_INIT_READY, r::MCU_FW_DL_READY);
    reiniciar_8051(bus, chip);
    let mut estado = 0;
    esperar("", 1000, 100, || {
        estado = bus.leer32(r::MCU_FW_DL);
        estado & r::MCU_WINT_INIT_READY != 0
    })
    .map_err(|_| Fallo::nuevo(Causa::PlazoVencido, format!("el firmware no arrancó (estado {:#010x})", estado)))?;
    if matches!(chip, Chip::R8188F | Chip::R8723B) {
        bus.escribir8(r::HMTFR, 0x0f);
    }
    Ok(())
}

/// Carga y arranca el firmware; una copia que sale mal se repite.
pub(crate) fn cargar(bus: &dyn Bus, chip: Chip, codigo: &[u8]) -> Result<(), Fallo> {
    let mut ultimo = Fallo::protocolo("no se intentó");
    for _ in 0..5 {
        if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_RAM_SEL != 0 {
            bus.escribir8(r::MCU_FW_DL, 0);
            reiniciar_8051(bus, chip);
        }
        let intento = copiar(bus, codigo).and_then(|()| arrancar(bus, chip));
        if let Some(f) = bus.tomar_error() {
            return Err(f.en("cargar el firmware"));
        }
        match intento {
            Ok(()) => return Ok(()),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo.en("cargar el firmware (cinco intentos)"))
}
