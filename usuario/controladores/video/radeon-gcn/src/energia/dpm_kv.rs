//! El reparto del reloj del motor de Kaveri, Kabini y Mullins: su SMC ya está
//! en marcha y el voltaje lo pone él según el VID de cada nivel. Aquí se le da
//! la tabla de niveles de PowerPlay (`SMU7_Fusion_DpmTable`), se enciende el
//! reparto y se eligen los niveles permitidos. Los límites de potencia del
//! paquete los lleva el firmware de la máquina.

use alloc::format;

use controlador::Fallo;

use super::powerplay::Tablas;
use super::smc::{self, Tabla};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// `SMU7_Firmware_Header::DpmTable`.
const CABECERA_TABLA: u32 = 52;
// Desplazamientos dentro de `SMU7_Fusion_DpmTable`.
const CUANTOS_NIVELES: u32 = 76;
const NIVELES: u32 = 84;
const NIVEL_ARRANQUE: u32 = 752;
const INTERVALO: u32 = 753;
const FRENO_TERMICO: u32 = 754;
const CAMBIO_DE_VOLTAJE: u32 = 755;
/// `SMU7_Fusion_GraphicsLevel` y cuántos caben.
const LARGO_DE_NIVEL: usize = 28;
const MAXIMO: usize = 8;
/// Umbral de actividad de fábrica (`TRINITY_AT_DFLT`).
const ACTIVIDAD: u16 = 30;

const SMC_IND_ACCESS_CNTL: u32 = 0x90;
const AVANZA_0: u32 = 1;
const GENERAL_PWRMGT: u32 = 0xc020_0000;
const REPARTO_GLOBAL: u32 = 1;
const SCLK_PWRMGT_CNTL: u32 = 0xc020_0008;
const REINICIAR_CUENTAS: u32 = 0x10 | 0x20;
const REPARTO_DINAMICO: u32 = 0x20_0000;
/// Qué puede pedir cambios de frecuencia (`CG_FREQ_TRAN_VOTING_0`).
const VOTOS: u32 = 0xc020_01a8;
const VOTANTES: u32 = 0x3fff_c100;

const MSG_ENCENDER_ULV: u32 = 0x62;
const MSG_APAGAR_ULV: u32 = 0x63;
const MSG_ENCENDER_CAC: u32 = 0x53;
const MSG_APAGAR_CAC: u32 = 0x54;
const MSG_NIVELES_PERMITIDOS: u32 = 0x145;
const MSG_ENCENDER: u32 = 0x14e;
const MSG_APAGAR: u32 = 0x14f;

pub struct Kv {
    /// El nivel más alto que hay.
    pub maximo: u32,
}

impl Kv {
    pub fn encender(tablas: &Tablas, motor_khz: u32, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<Kv, Fallo> {
        let niveles = &tablas.dependencia[..tablas.dependencia.len().min(MAXIMO)];
        if niveles.is_empty() {
            return Err(Fallo::protocolo("PowerPlay no trae la tabla de voltaje por reloj"));
        }
        let arranque = niveles.iter().rposition(|n| n.khz10 <= motor_khz / 10).unwrap_or(0);
        let mut tabla = Tabla::de(MAXIMO * LARGO_DE_NIVEL);
        for (i, n) in niveles.iter().enumerate() {
            // En las integradas la tabla da un VID; 6200 - 25 × VID son cuartos de milivoltio.
            let voltaje = 6200u32
                .checked_sub(u32::from(n.mv).saturating_mul(25))
                .filter(|v| (2000..=6200).contains(v))
                .ok_or_else(|| Fallo::protocolo(format!("PowerPlay da el VID imposible {}", n.mv)))?;
            if n.khz10 == 0 {
                return Err(Fallo::protocolo("PowerPlay da un nivel sin reloj"));
            }
            let divisor = ordenes.divisor_del_reparto(mmio, n.khz10)?;
            let en = i * LARGO_DE_NIVEL;
            tabla.p32(en, voltaje);
            tabla.p32(en + 4, n.khz10);
            tabla.p16(en + 10, ACTIVIDAD);
            tabla.p8(en + 15, divisor);
            tabla.p8(en + 16, u8::from(i + 1 == niveles.len()));
            tabla.p8(en + 17, u8::from(i == arranque));
            tabla.p8(en + 18, 1);
        }
        let dpm = smc::puntero(mmio, CABECERA_TABLA)?;
        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_0, 0);
        smc::escribir(mmio, dpm + NIVELES, &tabla.0)?;
        smc::escribir(mmio, dpm + CUANTOS_NIVELES, &[niveles.len() as u8])?;
        mmio.escribir_smc(VOTOS, VOTANTES);
        let control = mmio.leer_smc(SCLK_PWRMGT_CNTL);
        mmio.escribir_smc(SCLK_PWRMGT_CNTL, control & !REINICIAR_CUENTAS | REPARTO_DINAMICO);
        smc::escribir(mmio, dpm + INTERVALO, &[1])?;
        smc::escribir(mmio, dpm + FRENO_TERMICO, &[1])?;
        smc::escribir(mmio, dpm + CAMBIO_DE_VOLTAJE, &[1])?;
        smc::escribir(mmio, dpm + NIVEL_ARRANQUE, &[arranque as u8])?;
        let kv = Kv { maximo: niveles.len() as u32 - 1 };
        let encender = || -> Result<(), Fallo> {
            smc::mensaje(mmio, MSG_ENCENDER_ULV, 0)?;
            let global = mmio.leer_smc(GENERAL_PWRMGT);
            mmio.escribir_smc(GENERAL_PWRMGT, global | REPARTO_GLOBAL);
            smc::mensaje(mmio, MSG_ENCENDER, 0)?;
            smc::mensaje(mmio, MSG_ENCENDER_CAC, 0)?;
            Ok(())
        };
        if let Err(f) = encender() {
            let _ = kv.apagar(mmio);
            return Err(f);
        }
        Ok(kv)
    }

    /// Permite los niveles de `desde` a `hasta`.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        let (desde, hasta) = (desde.min(self.maximo), hasta.min(self.maximo));
        let mascara = (desde..=hasta).fold(0u32, |m, n| m | 1 << n);
        smc::mensaje(mmio, MSG_NIVELES_PERMITIDOS, mascara).map(drop)
    }

    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let cac = smc::mensaje(mmio, MSG_APAGAR_CAC, 0);
        mmio.escribir_smc(VOTOS, 0);
        let reparto = smc::mensaje(mmio, MSG_APAGAR, 0);
        let ulv = smc::mensaje(mmio, MSG_APAGAR_ULV, 0);
        let control = mmio.leer_smc(SCLK_PWRMGT_CNTL);
        mmio.escribir_smc(SCLK_PWRMGT_CNTL, control | REINICIAR_CUENTAS);
        cac.and(reparto).and(ulv).map(drop)
    }
}
