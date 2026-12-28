//! La energía de Carrizo y Stoney: su SMU ya está en marcha y gobierna los
//! relojes del motor por niveles, que son las entradas de la tabla de voltaje
//! de PowerPlay. Aquí se enciende ese reparto y se le ponen los límites.

use alloc::format;

use controlador::{Causa, Fallo, espera};

use crate::mmio::Mmio;

const SRBM2P_MSG_0: u32 = 0x1c0;
const SRBM2P_RESP_0: u32 = 0x1d0;
const SRBM2P_ARG_0: u32 = 0x1e0;
const PLAZO_US: u64 = 500_000;
const BIEN: u32 = 1;

const ENCENDER_FUNCIONES: u32 = 0x03;
const APAGAR_FUNCIONES: u32 = 0x04;
const MINIMO_DEL_MOTOR: u32 = 0x12;
const MAXIMO_DEL_MOTOR: u32 = 0x13;
const CUANTOS_NIVELES: u32 = 0x3b;
const REPARTO_DEL_MOTOR: u32 = 0x0008_0000;
/// Qué puede pedir cambios de frecuencia (`CG_FREQ_TRAN_VOTING_0`).
const VOTOS: u32 = 0xd020_01a8;
const VOTANTES: u32 = 0x3fff_c102;

fn mensaje(mmio: &Mmio, numero: u32, argumento: u32) -> Result<(), Fallo> {
    let contestado = || mmio.leer(SRBM2P_RESP_0) != 0;
    if !espera::hasta(PLAZO_US, contestado) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMU está ocupado y no toma el mensaje {numero:#x}")));
    }
    mmio.escribir(SRBM2P_ARG_0, argumento);
    mmio.escribir(SRBM2P_RESP_0, 0);
    mmio.escribir(SRBM2P_MSG_0, numero);
    if !espera::hasta(PLAZO_US, contestado) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el SMU no contesta el mensaje {numero:#x}")));
    }
    match mmio.leer(SRBM2P_RESP_0) {
        BIEN => Ok(()),
        otra => Err(Fallo::nuevo(Causa::Protocolo, format!("el SMU contestó {otra:#x} al mensaje {numero:#x}"))),
    }
}

pub struct Smu8 {
    /// El nivel más alto que hay.
    pub maximo: u32,
}

impl Smu8 {
    /// Enciende el reparto del reloj del motor; `niveles` es cuántos trae la
    /// tabla de PowerPlay.
    pub fn encender(mmio: &Mmio, niveles: usize) -> Result<Smu8, Fallo> {
        if niveles == 0 {
            return Err(Fallo::protocolo("PowerPlay no trae niveles de reloj para el SMU"));
        }
        mmio.escribir_smc(VOTOS, VOTANTES);
        mensaje(mmio, ENCENDER_FUNCIONES, REPARTO_DEL_MOTOR)?;
        mensaje(mmio, CUANTOS_NIVELES, 0)?;
        let del_smu = mmio.leer(SRBM2P_ARG_0);
        let maximo = (niveles as u32).min(if del_smu == 0 { u32::MAX } else { del_smu }) - 1;
        Ok(Smu8 { maximo })
    }

    /// Deja al motor entre dos niveles.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        let (desde, hasta) = (desde.min(self.maximo), hasta.min(self.maximo));
        // El tope que se cruza primero es el que se abre.
        if desde == 0 {
            mensaje(mmio, MINIMO_DEL_MOTOR, desde)?;
            mensaje(mmio, MAXIMO_DEL_MOTOR, hasta)
        } else {
            mensaje(mmio, MAXIMO_DEL_MOTOR, hasta)?;
            mensaje(mmio, MINIMO_DEL_MOTOR, desde)
        }
    }

    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        mmio.escribir_smc(VOTOS, 0);
        mensaje(mmio, APAGAR_FUNCIONES, REPARTO_DEL_MOTOR)
    }
}
