//! El encendido y el reinicio global del chip por PCIe.

use alloc::format;

use controlador::Fallo;
use controlador::espera;
use qualcomm_wifi::srng::Ventana;

use crate::chip::Chip;

const VERSION_SOC: u32 = 0x224;
const REINICIO_GLOBAL: u32 = 0x3008;
const MHI_CONTROL: u32 = 0x38;
/// Timbres y estados de los vectores del arranque.
const VECTORES: [u32; 4] = [0x360, 0x368, 0x394, 0x39c];
const LTSSM: u32 = 0x01e0_81b0;
const LTSSM_ACTIVO: u32 = 0x111;
const REINICIO_CALIENTE: u32 = 0x01e4_02bc;
const BORRAR_AVISOS: u32 = 0x01e0_8228;
const FUSIBLES: u32 = 0x01f8_031c;
const GALLETA_Q6: u32 = 0x01f8_0500;
const ENTRADA_TIBIA: u32 = 0x01f8_0504;
const CAUSA_DE_REINICIO: u32 = 0x01f8_060c;

/// Reinicio global del chip. `encender` además prepara el enlace y el PHY.
pub fn reiniciar(v: &mut Ventana, chip: &Chip, encender: bool) -> Result<(), Fallo> {
    espera::pausa_ms(100);
    if v.leer32(VERSION_SOC) == u32::MAX && !encender {
        return Err(Fallo::ausente("el chip antes de reiniciarlo"));
    }
    if encender {
        let mut x = v.leer32(LTSSM);
        for _ in 0..5 {
            if x == LTSSM_ACTIVO {
                break;
            }
            if x == u32::MAX {
                espera::pausa_ms(5);
            }
            v.escribir32(LTSSM, LTSSM_ACTIVO);
            x = v.leer32(LTSSM);
        }
        let r = v.leer32(REINICIO_CALIENTE);
        v.escribir32(REINICIO_CALIENTE, r | 0x10);
        let _ = v.leer32(REINICIO_CALIENTE);
        espera::pausa_ms(5);
        // Tras un reinicio caliente quedan avisos puestos que tumban el arranque.
        v.escribir32(BORRAR_AVISOS, u32::MAX);
        let r = v.leer32(FUSIBLES);
        v.escribir32(FUSIBLES, r & !0x4);
        if chip.phy_reloj != 0 {
            let d = chip.phy_deteccion;
            let ajustes = [
                (chip.phy_reloj, 0x10, u32::MAX),
                (d, 0x02, 0xff),
                (d + 0x4, 0x52, 0xff),
                (d + 0xc, 0xff, 0xff),
            ];
            for (reg, valor, mascara) in ajustes {
                if !v.fijar(reg, valor, mascara) {
                    return Err(Fallo::plazo(&format!("el ajuste del PHY de PCIe (registro {:#x} = {:#010x})", reg, v.leer32(reg))));
                }
            }
        }
    }
    for r in VECTORES {
        v.escribir32(r, 0);
    }

    let x = v.leer32(REINICIO_GLOBAL);
    v.escribir32(REINICIO_GLOBAL, x | 1);
    let _ = v.leer32(REINICIO_GLOBAL);
    espera::pausa_ms(10);
    // Hay que bajar el bit o el chip se queda en reinicio.
    v.escribir32(REINICIO_GLOBAL, x & !1);
    let _ = v.leer32(REINICIO_GLOBAL);
    espera::pausa_ms(10);
    v.olvidar();
    let x = v.leer32(REINICIO_GLOBAL);
    if x == u32::MAX {
        return Err(Fallo::ausente("el chip después del reinicio global"));
    }

    let _ = v.leer32(GALLETA_Q6);
    espera::pausa_ms(10);
    // Que el Q6 no siga por el arranque tibio.
    v.escribir32(ENTRADA_TIBIA, 0);
    espera::pausa_ms(10);
    let _ = v.leer32(ENTRADA_TIBIA);
    // Se borra al leerlo.
    let _ = v.leer32(CAUSA_DE_REINICIO);
    v.escribir32(MHI_CONTROL, 0x2);
    Ok(())
}
