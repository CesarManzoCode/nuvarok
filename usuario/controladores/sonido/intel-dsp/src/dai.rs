//! La configuración de los enlaces digitales de Intel para las tuberías SOF:
//! SSP y DMIC (con lo que dice la topología en el IPC 3 y con el bloque NHLT en
//! el IPC 4), HD Audio y ALH (SoundWire).

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::Fallo;
use sof::bytes::Escritor;
use sof::ipc4;
use sof::motor::{Dai, Dai3, FormatoPcm, Pasarela, Plataforma, tipo_dai};
use sof::tokens as tk;
use sof::tplg::{ConfigHw, Datos, Enlace};

use crate::nhlt::{ENLACE_DMIC, ENLACE_SSP, Nhlt};

// Tokens de la topología para SSP, DMIC, ALH y HDA.
const SSP_CLKS_CONTROL: u32 = 500;
const SSP_MCLK_ID: u32 = 501;
const SSP_BITS_MUESTRA: u32 = 502;
const SSP_ANCHO_PULSO: u32 = 503;
const SSP_QUIRKS: u32 = 504;
const SSP_RELLENO_POR_RANURA: u32 = 505;
const SSP_RETARDO_BCLK: u32 = 506;
const DMIC_VERSION: u32 = 600;
const DMIC_RELOJ_MIN: u32 = 601;
const DMIC_RELOJ_MAX: u32 = 602;
const DMIC_CICLO_MIN: u32 = 603;
const DMIC_CICLO_MAX: u32 = 604;
const DMIC_PDM_ACTIVOS: u32 = 605;
const DMIC_FRECUENCIA: u32 = 608;
const DMIC_BITS_FIFO: u32 = 609;
const DMIC_RAMPA: u32 = 610;
/// Los siete datos de cada controlador PDM, en el orden de su estructura.
const DMIC_PDM: [u32; 7] = [700, 701, 702, 703, 704, 705, 706];
const PDM_CONTROLADORES: usize = 4;
const ALH_FRECUENCIA: u32 = 1400;
const ALH_CANALES: u32 = 1401;

/// La palabra `format` de `DAI_CONFIG`: protocolo, quién da los relojes y qué
/// flanco va invertido.
pub fn formato_ssp(c: &ConfigHw) -> u16 {
    // Quién provee BCLK y FSYNC, visto desde el códec.
    let relojes: u32 = match (c.codec_consume_bclk, c.codec_consume_fsync) {
        (false, false) => 0,
        (true, false) => 2,
        (false, true) => 3,
        (true, true) => 4,
    };
    let inversion: u32 = match (c.bclk_invertido, c.fsync_invertido) {
        (false, false) => 0,
        (false, true) => 2,
        (true, false) => 3,
        (true, true) => 4,
    };
    ((c.formato & 0xf) | (inversion << 8) | (relojes << 12)) as u16
}

fn parametros_ssp(c: &ConfigHw, d: &Datos) -> Vec<u8> {
    Escritor::nuevo()
        .u32(0)
        .u16(0)
        .u16(d.numero_o(SSP_MCLK_ID, 0) as u16)
        .u32(c.mclk_hz)
        .u32(c.fsync_hz)
        .u32(c.bclk_hz)
        .u32(c.ranuras)
        .u32(c.rx)
        .u32(c.tx)
        .u32(d.numero_o(SSP_BITS_MUESTRA, 0))
        .u16(c.bits_ranura as u16)
        .u16(0)
        .u32(u32::from(c.mclk_entrada_del_codec))
        .u16(d.numero_o(SSP_ANCHO_PULSO, 0) as u16)
        .u16(d.numero_o(SSP_RELLENO_POR_RANURA, 0) as u16)
        .u32(d.numero_o(SSP_CLKS_CONTROL, 0))
        .u32(d.numero_o(SSP_QUIRKS, 0))
        .u32(d.numero_o(SSP_RETARDO_BCLK, 0))
        .fin()
}

fn parametros_dmic(d: &Datos) -> Vec<u8> {
    let activos = d.numero_o(DMIC_PDM_ACTIVOS, 0).min(PDM_CONTROLADORES as u32);
    let bits = d.numero_o(DMIC_BITS_FIFO, 16) as u16;
    let mut e = Escritor::nuevo()
        .u32(0)
        .u32(d.numero_o(DMIC_VERSION, 1))
        .u32(d.numero_o(DMIC_RELOJ_MIN, 0))
        .u32(d.numero_o(DMIC_RELOJ_MAX, 0))
        .u32(d.numero_o(DMIC_FRECUENCIA, 48_000))
        .u32(0)
        .u16(bits)
        .u16(bits)
        .u16(d.numero_o(DMIC_CICLO_MIN, 40) as u16)
        .u16(d.numero_o(DMIC_CICLO_MAX, 60) as u16)
        .u32(activos)
        .u32(0)
        .u32(0)
        .u32(d.numero_o(DMIC_RAMPA, 0))
        .ceros(20);
    let valores: Vec<Vec<u32>> = DMIC_PDM.iter().map(|&t| d.numeros(t)).collect();
    for i in 0..PDM_CONTROLADORES {
        e = e.u32(0);
        for v in &valores {
            e = e.u16(v.get(i).copied().unwrap_or(0) as u16);
        }
        e = e.ceros(6);
    }
    e.fin()
}

/// Lo que la plataforma sabe de los enlaces del flujo que se está abriendo.
pub struct Enlaces<'n, 'a> {
    pub nhlt: Option<&'n Nhlt<'a>>,
    /// La etiqueta del DMA de enlace que se tomó para HD Audio.
    pub etiqueta_enlace: u8,
    /// El identificador ALH del flujo SoundWire.
    pub alh: Option<u32>,
}

fn sin_config(dai: &Dai<'_>) -> Fallo {
    Fallo::protocolo(format!("la topología no dice cómo va el enlace {}{}", dai.tipo, dai.indice))
}

impl Enlaces<'_, '_> {
    fn alh(&self) -> Result<u32, Fallo> {
        self.alh.ok_or_else(|| Fallo::nuevo(Causa::Protocolo, "no hay flujo SoundWire preparado para este enlace ALH"))
    }
}

impl Plataforma for Enlaces<'_, '_> {
    fn dai3(&mut self, dai: &Dai<'_>, formato: &FormatoPcm) -> Result<Dai3, Fallo> {
        let tipo = tipo_dai(&dai.tipo)?;
        let enlace: Option<&Enlace> = dai.enlace;
        let (palabra, parametros) = match dai.tipo.as_str() {
            "SSP" => {
                let enlace = enlace.ok_or_else(|| sin_config(dai))?;
                let c = enlace.config().ok_or_else(|| sin_config(dai))?;
                (formato_ssp(c), parametros_ssp(c, &enlace.datos))
            }
            "DMIC" => (0, parametros_dmic(&enlace.ok_or_else(|| sin_config(dai))?.datos)),
            "HDA" => {
                let canal = u32::from(self.etiqueta_enlace.saturating_sub(1));
                (0, Escritor::nuevo().u32(0).u32(canal).u32(formato.frecuencia).u32(formato.canales).fin())
            }
            "ALH" => {
                let d = enlace.map(|e| &e.datos);
                let frecuencia = d.map_or(formato.frecuencia, |d| d.numero_o(ALH_FRECUENCIA, formato.frecuencia));
                let canales = d.map_or(formato.canales, |d| d.numero_o(ALH_CANALES, formato.canales));
                (0, Escritor::nuevo().u32(0).u32(self.alh()?).u32(frecuencia).u32(canales).fin())
            }
            otro => return Err(Fallo::no_soportado(&format!("el DAI {otro} en Intel"))),
        };
        Ok(Dai3 { tipo, indice: dai.indice, formato: palabra, parametros })
    }

    fn dai4(&mut self, dai: &Dai<'_>, formato: &ipc4::Formato) -> Result<Pasarela, Fallo> {
        let bloque = |enlace: u8| -> Result<Vec<u8>, Fallo> {
            let nhlt = self.nhlt.ok_or_else(|| Fallo::no_soportado("sin la tabla NHLT no hay configuración para DMIC ni SSP en el IPC 4"))?;
            nhlt.bloque(
                enlace,
                dai.indice as u8,
                u8::from(dai.captura),
                formato.frecuencia,
                formato.canales(),
                formato.contenedor,
                formato.validos(),
            )
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                Fallo::no_soportado(&format!(
                    "la NHLT no trae {} Hz, {} canales y {} bits para {}{}",
                    formato.frecuencia,
                    formato.canales(),
                    formato.contenedor,
                    dai.tipo,
                    dai.indice
                ))
            })
        };
        Ok(match dai.tipo.as_str() {
            "HDA" => Pasarela { nodo: u32::from(self.etiqueta_enlace.saturating_sub(1)), datos: alloc::vec![0u8; 4] },
            "SSP" => Pasarela { nodo: (dai.indice & 0xf) << 4, datos: bloque(ENLACE_SSP)? },
            "DMIC" => Pasarela { nodo: dai.indice & 0x7, datos: bloque(ENLACE_DMIC)? },
            "ALH" => {
                let id = self.alh()?;
                let tipo_nodo = dai.widget.datos.numero_o(tk::COPIADOR_NODO_TIPO, 0);
                let mascara = 1u32.checked_shl(formato.canales()).map_or(u32::MAX, |v| v - 1);
                // Atributos, una sola pasarela y su máscara de canales.
                let datos = Escritor::nuevo().u32(0).u32(1).u32((tipo_nodo << 8) | (id & 0xff)).u32(mascara).fin();
                Pasarela { nodo: id & 0xff, datos }
            }
            otro => return Err(Fallo::no_soportado(&format!("el DAI {otro} en Intel"))),
        })
    }

    fn anfitrion4(&mut self, _captura: bool, etiqueta: u32) -> u32 {
        etiqueta.saturating_sub(1) & 0xff
    }
}
