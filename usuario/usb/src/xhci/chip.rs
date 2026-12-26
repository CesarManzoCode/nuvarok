//! Lo que ciertos controladores piden por su espacio de configuración PCI antes
//! de arrancar: el firmware de Renesas, el reparto de puertos de Intel y el
//! control de flujo de ASMedia (`rarezas`).

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::espera;
use controlador::pci::Capacidades;
use controlador::{Fallo, Firmware};

/// El firmware de uPD720201 y uPD720202.
pub const FIRMWARE_RENESAS: &str = "renesas_usb_fw.mem";

/// Registros de Renesas (manual R19UH0078EJ0500, 7.1).
mod renesas {
    pub const ESTADO: u32 = 0xf4;
    pub const ESTADO_ALTO: u32 = 0xf5;
    pub const ESTADO_ROM: u32 = 0xf6;
    pub const DATO0: u32 = 0xf8;
    pub const DATO1: u32 = 0xfc;
    pub const HABILITAR: u8 = 1 << 0;
    pub const TRABADO: u8 = 1 << 1;
    pub const RESULTADO: u8 = 0x70;
    pub const BIEN: u8 = 1 << 4;
    pub const HAY_ROM: u16 = 1 << 15;
}

/// Le da el firmware a un Renesas que no lo tiene. Devuelve qué hizo.
///
/// Si trae su memoria con el firmware dentro, lo carga solo. Una memoria vacía o
/// dañada no se graba: el firmware va a la memoria interna, que se pierde al
/// apagarse, y así un corte no la puede dejar peor.
pub fn firmware_renesas(aparato: &Aparato, firmware: &Firmware) -> Result<String, Fallo> {
    use renesas::*;
    let c = Capacidades::de(aparato);
    let rom = c.leer16(ESTADO_ROM)?;
    if rom & HAY_ROM != 0 && rom as u8 & RESULTADO == BIEN {
        return Ok(String::from("Renesas: firmware cargado de su memoria"));
    }
    let estado = c.leer8(ESTADO)?;
    if estado & RESULTADO == BIEN && estado & HABILITAR == 0 {
        return Ok(String::from("Renesas: ya tenía el firmware"));
    }
    if estado & (TRABADO | HABILITAR) != 0 || estado & RESULTADO != 0 {
        return Err(Fallo::protocolo(format!("Renesas: no acepta el firmware (estado {:#04x}); solo se le pasa apagando el equipo", estado)));
    }
    let imagen = match firmware.leer_ya(FIRMWARE_RENESAS) {
        Ok(b) => b,
        // Con memoria externa puede andar igual aunque no diga el resultado.
        Err(f) if rom & HAY_ROM != 0 && rom as u8 & RESULTADO == 0 => {
            return Ok(format!("Renesas: sigue con lo que tenga su memoria: {}", f));
        }
        Err(f) => return Err(f.en("Renesas sin firmware")),
    };
    if !(0x1000..0x10000).contains(&imagen.len()) || imagen.len() % 4 != 0 || imagen[..2] != [0xaa, 0x55] {
        return Err(Fallo::protocolo(format!("{} no es un firmware de Renesas ({} bytes)", FIRMWARE_RENESAS, imagen.len())));
    }
    let libre = |bits: u8, donde: &str| -> Result<(), Fallo> {
        espera::exigir(donde, 500_000, || c.leer8(ESTADO_ALTO).is_ok_and(|v| v & bits == 0))
    };
    c.escribir8(ESTADO, HABILITAR)?;
    for (paso, dato) in imagen.chunks_exact(4).enumerate() {
        // Alterna entre dos registros; cada uno se vuelve a llenar cuando el chip lo vació.
        let (registro, bit) = if paso % 2 == 0 { (DATO0, 1u8) } else { (DATO1, 2u8) };
        libre(bit, "que Renesas tome el firmware").map_err(|f| f.en(&format!("byte {}", paso * 4)))?;
        c.escribir32(registro, u32::from_le_bytes([dato[0], dato[1], dato[2], dato[3]]))?;
        espera::pausa_us(100);
        c.escribir8(ESTADO_ALTO, bit)?;
    }
    libre(3, "que Renesas tome el final del firmware")?;
    c.escribir8(ESTADO, 0)?;
    espera::exigir("que Renesas dé por bueno su firmware", 500_000, || c.leer8(ESTADO).is_ok_and(|v| v & RESULTADO == BIEN))?;
    Ok(format!("Renesas: firmware de {} bytes cargado", imagen.len()))
}

/// Pasa al xHCI los puertos que comparte con el EHCI. Cada registro de máscara
/// dice cuáles se pueden pasar.
pub fn reparto_intel(aparato: &Aparato) -> Result<String, Fallo> {
    const USB2_A_XHCI: u32 = 0xd0;
    const USB2_POSIBLES: u32 = 0xd4;
    const USB3_ENCENDIDOS: u32 = 0xd8;
    const USB3_POSIBLES: u32 = 0xdc;
    let c = Capacidades::de(aparato);
    // Los de USB 3 primero: si no, el aparato aparece en el lado USB 2.
    c.escribir32(USB3_ENCENDIDOS, c.leer32(USB3_POSIBLES)?)?;
    c.escribir32(USB2_A_XHCI, c.leer32(USB2_POSIBLES)?)?;
    Ok(format!("Intel: puertos del xHCI: USB 3 {:#x}, USB 2 {:#x}", c.leer32(USB3_ENCENDIDOS)?, c.leer32(USB2_A_XHCI)?))
}

/// Corrige el control de flujo del ASM1042A (aparato 1142) con dos escrituras a sus registros
/// internos.
pub fn flujo_asmedia(aparato: &Aparato) -> Result<String, Fallo> {
    const CONTROL: u32 = 0xe0;
    const ESCRIBIR: u8 = 1 << 1;
    const DATO0: u32 = 0xf8;
    const DATO1: u32 = 0xfc;
    /// La orden de escribir un registro y su dirección; después, su valor.
    const PASOS: [(u32, u32); 2] = [(0x10423, 0xfa30), (0xba, 0)];
    let c = Capacidades::de(aparato);
    for (a, b) in PASOS {
        espera::exigir("que ASMedia acepte una escritura", 50_000, || c.leer8(CONTROL).is_ok_and(|v| v != 0xff && v & ESCRIBIR == 0))?;
        c.escribir32(DATO0, a)?;
        c.escribir32(DATO1, b)?;
        c.escribir8(CONTROL, ESCRIBIR)?;
    }
    Ok(String::from("ASMedia: control de flujo corregido"))
}
