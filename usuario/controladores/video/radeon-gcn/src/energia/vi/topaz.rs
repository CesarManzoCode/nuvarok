//! El reparto de Topaz (SMU 7.1, las Radeon M de portátiles): las tablas son
//! las de Sea Islands con los desplazamientos de `SMU71_Discrete_DpmTable`,
//! desde un PowerPlay de PPLib, y el encendido es el de Volcanic Islands, con
//! el firmware del SMC ya en marcha. Sin bloques de video ni pantallas.

use controlador::Fallo;

use super::{
    CABECERA_ARBITRO, CABECERA_FUSIBLES, CABECERA_MEMORIA, CABECERA_REGISTROS, CABECERA_TABLA, Encendido, JUEGO_1,
    Pcie, RepartoVi, escribir_palabra, pasar_de_juego, preparar,
};
use crate::energia::ci::potencia::{self, Modelo};
use crate::energia::ci::tabla::{self, Armada, Placa};
use crate::energia::smc;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Arma y sube la tabla de niveles, la del árbitro, la del controlador de
/// memoria y los fusibles de PowerTune.
fn subir(placa: &Placa, modelo: &Modelo, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<Armada, Fallo> {
    let formato = &tabla::SMU71;
    let mut armada = tabla::armar(placa, formato, mmio, ordenes)?;
    potencia::en_la_tabla(modelo, placa, formato, &mut armada.dpm)?;
    let fusibles = potencia::fusibles_de_topaz(modelo, placa, &armada.vddc)?;
    let dpm = smc::puntero(mmio, CABECERA_TABLA)?;
    let arbitro = smc::puntero(mmio, CABECERA_ARBITRO)?;
    smc::escribir(mmio, dpm + tabla::DESDE as u32, armada.dpm.get(tabla::DESDE..).unwrap_or(&[]))?;
    smc::escribir(mmio, arbitro, &armada.arbitro)?;
    let primera = smc::leer(mmio, arbitro)?;
    escribir_palabra(mmio, arbitro, primera & 0x00ff_ffff | JUEGO_1 << 24)?;
    if let Some(mc) = &armada.mc {
        smc::escribir(mmio, smc::puntero(mmio, CABECERA_MEMORIA)?, mc)?;
    }
    smc::escribir(mmio, smc::puntero(mmio, CABECERA_FUSIBLES)?, &fusibles)?;
    Ok(armada)
}

pub(super) fn encender(
    identificador: u16,
    mmio: &Mmio,
    ordenes: &mut Ordenes,
    enlace: Pcie,
) -> Result<RepartoVi, Fallo> {
    let (placa, sin_memoria) = crate::energia::ci::placa(mmio, ordenes, enlace, false, false)?;
    let modelo = potencia::modelo_de_topaz(identificador);
    let potencia = placa.tablas.potencia.ok_or_else(|| Fallo::no_soportado("una placa sin tabla de PowerTune"))?;
    let registros = smc::puntero(mmio, CABECERA_REGISTROS)?;
    preparar(mmio, registros)?;
    let armada = match subir(&placa, &modelo, mmio, ordenes) {
        Ok(a) => a,
        Err(f) => {
            pasar_de_juego(mmio, false);
            return Err(f);
        }
    };
    let este = RepartoVi {
        maximo: u32::try_from(armada.motor.len().saturating_sub(1)).unwrap_or(0),
        motor_arranque: u32::try_from(armada.motor_arranque).unwrap_or(0),
        memoria_maxima: u32::try_from(armada.memoria.len().saturating_sub(1)).unwrap_or(0),
        memoria_arranque: u32::try_from(armada.memoria_arranque).unwrap_or(0),
        reparte_memoria: armada.mc.is_some(),
        sin_memoria,
    };
    let encendido = Encendido {
        aviso_de_regulador: placa.pata_vrhot.is_some(),
        sin_edc: false,
        con_vce: false,
        contar_energia: true,
        tope_w: Some(potencia.maximo_w),
        tdp_w: Some(potencia.configurable_w),
    };
    match este.encender_smc(mmio, registros, &encendido) {
        Ok(()) => Ok(este),
        Err(f) => {
            // Lo que se llegó a encender se apaga; el fallo que vale es el primero.
            let _ = este.apagar(mmio);
            Err(f)
        }
    }
}
