//! El reparto de reloj y voltaje de Topaz (SMU 7.1), de Tonga (SMU 7.2), de
//! Fiji (SMU 7.3) y de Polaris 10, 11 y 12 (SMU 7.4) por su SMC. El firmware del SMC ya está cargado; aquí se arma su tabla de niveles con
//! lo que declara la placa, se le da y se enciende. Los voltajes son los de la
//! tabla PowerPlay de esa tarjeta, nunca más; el SMC sube el voltaje antes que
//! el reloj. Los topes de vatios y amperios también son los de la placa.
//!
//! Quedan apagados AVFS, el estirador de reloj, el sueño profundo, ULV y el
//! cambio de velocidad del enlace por el SMC.

pub mod bios;
pub mod fiji;
pub mod polaris;
pub mod tonga;
pub mod topaz;

use controlador::{Fallo, espera};

use self::bios::{Familia, Placa};
pub use self::polaris::Pcie;
use crate::ancho;
use crate::chip::Chip;
use crate::energia::pcie;
use crate::energia::smc;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// `SMU73_Firmware_Header` y `SMU74_Firmware_Header`.
const CABECERA_REGISTROS: u32 = 48;
const CABECERA_TABLA: u32 = 52;
/// Solo Tonga recibe la tabla del controlador de memoria.
const CABECERA_MEMORIA: u32 = 68;
const CABECERA_ARBITRO: u32 = 72;
const CABECERA_FUSIBLES: u32 = 76;
/// `SMU73_SoftRegisters` y `SMU74_SoftRegisters`; el último, solo Polaris.
const HUECO_ANTES_DE_VBLANK: u32 = 12;
const PLAZO_DE_VBLANK: u32 = 16;
const PLAZO_DE_VOLTAJE: u32 = 44;
const SIN_AVISOS: u32 = 48;
const CAMBIAR_MVDD: u32 = 112;
const SIN_AVISO_VCE: u32 = 0x2_0000;
const SIN_AVISO_UVD: u32 = 0x100;

/// El índice del SMC que usa Volcanic Islands no debe avanzar solo.
const SMC_IND_ACCESS_CNTL: u32 = 0x92;
const AVANZA_11: u32 = 1 << 11;

const MC_CG_CONFIG: u32 = 0x96f;
const MC_ARB_RAMCFG: u32 = 0x9d8;
const CANAL_DE_64: u32 = 1 << 8;
const MC_ARB_DRAM_TIMING: u32 = 0x9dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x9de;
const MC_ARB_CG: u32 = 0x9fa;
const MC_ARB_DRAM_TIMING_1: u32 = 0x9fc;
const MC_ARB_DRAM_TIMING2_1: u32 = 0x9ff;
const MC_ARB_BURST_TIME: u32 = 0xa02;
const MC_SEQ_MISC0: u32 = 0x0a80;
const TIPO_GDDR5: u32 = 0x5000_0000;
const MC_SEQ_CNTL_3: u32 = 0xd80;
const CONTAR_ENERGIA: u32 = 1 << 31;
/// Los dos juegos de tiempos del árbitro.
const JUEGO_0: u32 = 0x0a;
const JUEGO_1: u32 = 0x0b;

const SMC_SCRATCH9: u32 = 0x8000_0424;
const GENERAL_PWRMGT: u32 = 0xc020_0000;
const REPARTO_GLOBAL: u32 = 1;
const SIN_PROTECCION_TERMICA: u32 = 1 << 2;
const CONTROL_DE_VOLTAJE: u32 = 1 << 10;
const SCLK_PWRMGT_CNTL: u32 = 0xc020_0008;
const REINICIAR_CUENTAS: u32 = 0x10 | 0x20;
const REPARTO_DINAMICO: u32 = 0x20_0000;
const CG_STATIC_SCREEN_PARAMETER: u32 = 0xc020_0044;
const CG_DISPLAY_GAP_CNTL: u32 = 0xc020_0060;
const CG_VOTOS: u32 = 0xc020_01a8;
const VOTANTES: [u32; 8] =
    [0x3fff_c102, 0x0000_0400, 0x00c0_0080, 0x00c0_0200, 0x00c0_1680, 0x00c0_0033, 0x00c0_0033, 0x3fff_c000];
const PWR_SVI2_PLANE1_LOAD: u32 = 0xc020_0280;
const PSI: u32 = 1 << 5 | 1 << 6;
const CG_THERMAL_CTRL: u32 = 0xc030_0004;
const EVENTO_DIGITAL: u32 = 2;
const LCAC: [u32; 3] = [0xc040_0130, 0xc040_013c, 0xc040_0160];
const PCIE_SWRST_COMMAND_1: u32 = 0x0140_0103;
const REINICIAR_LC: u32 = 0x40;

const MSG_HAY_PANTALLA: u32 = 0x5e;
const MSG_ENCENDER_CAC: u32 = 0x53;
const MSG_APAGAR_CAC: u32 = 0x54;
const MSG_ENCENDER_VOLTAJE: u32 = 0x109;
const MSG_APAGAR_VOLTAJE: u32 = 0x135;
const MSG_APAGAR_PCIE: u32 = 0x13d;
const MSG_MOTOR_PERMITIDO: u32 = 0x145;
const MSG_MEMORIA_PERMITIDA: u32 = 0x146;
const MSG_AVISO_DE_REGULADOR: u32 = 0x14a;
const MSG_ENCENDER: u32 = 0x14e;
const MSG_APAGAR: u32 = 0x14f;
const MSG_ENCENDER_MEMORIA: u32 = 0x150;
const MSG_APAGAR_MEMORIA: u32 = 0x151;
const MSG_ENCENDER_TOPE_A: u32 = 0x169;
const MSG_APAGAR_TOPE_A: u32 = 0x16a;
const MSG_ENCENDER_TOPE_W: u32 = 0x185;
const MSG_APAGAR_TOPE_W: u32 = 0x186;
const MSG_FIJAR_TOPE_W: u32 = 0x187;
const MSG_FIJAR_TDP: u32 = 0x188;
const MSG_APAGAR_SUENO: u32 = 0x190;
const MSG_APAGAR_EDC: u32 = 0x317;

fn cambiar_smc(mmio: &Mmio, registro: u32, quitar: u32, poner: u32) {
    mmio.escribir_smc(registro, mmio.leer_smc(registro) & !quitar | poner);
}

fn escribir_palabra(mmio: &Mmio, direccion: u32, valor: u32) -> Result<(), Fallo> {
    smc::escribir(mmio, direccion, &valor.to_be_bytes())
}

fn juego_1_en_uso(mmio: &Mmio) -> bool {
    mmio.leer(MC_ARB_CG) & 0xff == JUEGO_1 || mmio.leer_smc(SMC_SCRATCH9) >> 8 & 0xff == JUEGO_1
}

/// Copia los tiempos en uso al otro juego del árbitro y pasa a él: así el
/// juego libre puede recibir los de cada nivel sin tocar la memoria en marcha.
pub(in crate::energia) fn pasar_de_juego(mmio: &Mmio, al_1: bool) {
    if juego_1_en_uso(mmio) == al_1 {
        return;
    }
    let rafaga = mmio.leer(MC_ARB_BURST_TIME);
    if al_1 {
        mmio.escribir(MC_ARB_DRAM_TIMING_1, mmio.leer(MC_ARB_DRAM_TIMING));
        mmio.escribir(MC_ARB_DRAM_TIMING2_1, mmio.leer(MC_ARB_DRAM_TIMING2));
        mmio.cambiar(MC_ARB_BURST_TIME, 0x1f << 5, (rafaga & 0x1f) << 5);
    } else {
        mmio.escribir(MC_ARB_DRAM_TIMING, mmio.leer(MC_ARB_DRAM_TIMING_1));
        mmio.escribir(MC_ARB_DRAM_TIMING2, mmio.leer(MC_ARB_DRAM_TIMING2_1));
        mmio.cambiar(MC_ARB_BURST_TIME, 0x1f, rafaga >> 5 & 0x1f);
    }
    mmio.cambiar(MC_CG_CONFIG, 0, 0xf);
    mmio.cambiar(MC_ARB_CG, 0xff, if al_1 { JUEGO_1 } else { JUEGO_0 });
}

/// Lo que se pone antes de armar las tablas: protección térmica, muestreo,
/// ventanas de voto y el juego de tiempos 1 del árbitro.
fn preparar(mmio: &Mmio, registros: u32) -> Result<(), Fallo> {
    cambiar_smc(mmio, GENERAL_PWRMGT, SIN_PROTECCION_TERMICA, CONTROL_DE_VOLTAJE);
    cambiar_smc(mmio, CG_STATIC_SCREEN_PARAMETER, 0xf_ffff, 0xc8);
    // El cambio de reloj de memoria espera al borrado vertical.
    cambiar_smc(mmio, CG_DISPLAY_GAP_CNTL, 0x0300_0003, 1 << 24);
    escribir_palabra(mmio, registros + HUECO_ANTES_DE_VBLANK, 0x64)?;
    escribir_palabra(mmio, registros + PLAZO_DE_VBLANK, 200)?;
    cambiar_smc(mmio, SCLK_PWRMGT_CNTL, REINICIAR_CUENTAS, 0);
    for (registro, votante) in (CG_VOTOS..).step_by(4).zip(VOTANTES) {
        mmio.escribir_smc(registro, votante);
    }
    pasar_de_juego(mmio, true);
    Ok(())
}

/// Lo que cambia de un encendido a otro.
struct Encendido {
    aviso_de_regulador: bool,
    /// El detector de picos (EDC) se apaga.
    sin_edc: bool,
    con_vce: bool,
    contar_energia: bool,
    /// El tope de vatios; sin él no se encienden los topes por el SMC.
    tope_w: Option<u16>,
    /// El objetivo de consumo (SMU 7.1).
    tdp_w: Option<u16>,
}

/// Qué SMC es y lo que cambia de una placa a otra.
#[derive(Clone, Copy)]
pub enum Variante {
    Topaz { identificador: u16 },
    Tonga,
    Fiji,
    Polaris {
        /// El detector de picos (EDC) queda como lo deja el firmware.
        con_detector: bool,
        /// Placas que no admiten los topes por el SMC.
        sin_topes: bool,
    },
}

impl Variante {
    pub fn polaris(chip: Chip, identificador: u16, revision: u8) -> Variante {
        let kicker = match chip {
            Chip::Polaris12 => true,
            Chip::Polaris10 => matches!(
                (identificador, revision),
                (0x67df, 0xe1 | 0xe3 | 0xe4 | 0xe5 | 0xe7 | 0xef | 0xf7) | (0x6fdf, 0xe7 | 0xef | 0xff)
            ),
            _ => matches!((identificador, revision), (0x67ef, 0xe0 | 0xe2 | 0xe5) | (0x67ff, 0xcf | 0xef | 0xff)),
        };
        Variante::Polaris { con_detector: kicker, sin_topes: (identificador, revision) == (0x699f, 0xcf) }
    }
}

pub struct RepartoVi {
    /// El nivel más alto del motor.
    pub maximo: u32,
    motor_arranque: u32,
    memoria_maxima: u32,
    memoria_arranque: u32,
    /// Sin los ajustes del controlador de memoria, su reloj no se cambia.
    reparte_memoria: bool,
    pub sin_memoria: Option<Fallo>,
}

impl RepartoVi {
    pub fn encender(variante: Variante, mmio: &Mmio, ordenes: &mut Ordenes, enlace: Pcie) -> Result<RepartoVi, Fallo> {
        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_11, 0);
        if let Variante::Topaz { identificador } = variante {
            return topaz::encender(identificador, mmio, ordenes, enlace);
        }
        let es_polaris = matches!(variante, Variante::Polaris { .. });
        let familia = match variante {
            Variante::Tonga => Familia::Tonga,
            Variante::Fiji => Familia::Fiji,
            // Topaz ya salió por su lado.
            Variante::Polaris { .. } | Variante::Topaz { .. } => Familia::Polaris,
        };
        let mut placa = bios::leer(ordenes.atom(), familia)?;
        // Tonga resuelve sus fugas al armar: con VDDGFX aparte son de ese riel.
        if familia != Familia::Tonga {
            placa.resolver(|identificador, khz10| {
                if es_polaris {
                    ordenes.voltaje_de_fuga_por_reloj(mmio, identificador, khz10)
                } else {
                    ordenes.voltaje_de_fuga_en_mv(mmio, identificador, khz10)
                }
            })?;
        }
        let nivel = |relojes: &mut dyn Iterator<Item = u32>, pedido: u32| {
            u32::try_from(relojes.enumerate().find(|(_, k)| *k >= pedido).map_or(0, |(i, _)| i)).unwrap_or(0)
        };
        let este = RepartoVi {
            maximo: u32::try_from(placa.motor.len().saturating_sub(1)).unwrap_or(0),
            motor_arranque: nivel(&mut placa.motor.iter().map(|m| m.khz10), placa.arranque.motor_khz10),
            memoria_maxima: u32::try_from(placa.memoria.len().saturating_sub(1)).unwrap_or(0),
            memoria_arranque: nivel(&mut placa.memoria.iter().map(|m| m.khz10), placa.arranque.memoria_khz10),
            reparte_memoria: true,
            sin_memoria: None,
        };
        match este.pasos(variante, &placa, mmio, ordenes, enlace) {
            Ok(()) => Ok(este),
            Err(f) => {
                // Lo que se llegó a encender se apaga; el fallo que vale es el primero.
                let _ = este.apagar(mmio);
                Err(f)
            }
        }
    }

    fn pasos(
        &self,
        variante: Variante,
        placa: &Placa,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        enlace: Pcie,
    ) -> Result<(), Fallo> {
        let registros = smc::puntero(mmio, CABECERA_REGISTROS)?;
        let en_tabla = smc::puntero(mmio, CABECERA_TABLA)?;
        let en_arbitro = smc::puntero(mmio, CABECERA_ARBITRO)?;
        let en_fusibles = smc::puntero(mmio, CABECERA_FUSIBLES)?;

        preparar(mmio, registros)?;
        let gddr5 = mmio.leer(MC_SEQ_MISC0) & 0xf000_0000 == TIPO_GDDR5;
        let mut ajustes_mc = None;
        let armada = match variante {
            Variante::Tonga => {
                let armada = tonga::armar(placa, ordenes, mmio, enlace, gddr5)?;
                ajustes_mc = Some(armada.memoria_mc);
                polaris::Armada { dpm: armada.dpm, arbitro: armada.arbitro, permitir_mvdd: false }
            }
            Variante::Fiji => fiji::armar(placa, ordenes, mmio, enlace, gddr5)?,
            Variante::Topaz { .. } => return Err(Fallo::protocolo("Topaz no usa estas tablas")),
            Variante::Polaris { .. } => {
                let canal = if mmio.leer(MC_ARB_RAMCFG) & CANAL_DE_64 != 0 { 64 } else { 32 };
                let bits = ancho::canales(mmio).saturating_mul(canal);
                polaris::armar(placa, ordenes, mmio, enlace, bits, gddr5)?
            }
        };
        let es_polaris = matches!(variante, Variante::Polaris { .. });
        if es_polaris && armada.permitir_mvdd {
            escribir_palabra(mmio, registros + CAMBIAR_MVDD, 1)?;
        }
        smc::escribir(mmio, en_arbitro, &armada.arbitro)?;
        let desde = polaris::DESDE;
        smc::escribir(mmio, en_tabla + desde as u32, armada.dpm.get(desde..).unwrap_or_default())?;
        if !es_polaris {
            // Tonga y Fiji: el juego de tiempos en uso va en el byte alto de la
            // primera palabra.
            let primera = smc::leer(mmio, en_arbitro)?;
            escribir_palabra(mmio, en_arbitro, primera & 0x00ff_ffff | JUEGO_1 << 24)?;
        }
        if let Some(ajustes) = ajustes_mc {
            smc::escribir(mmio, smc::puntero(mmio, CABECERA_MEMORIA)?, &ajustes)?;
        }
        let fusibles = match variante {
            Variante::Tonga => tonga::fusibles(placa),
            _ => {
                let largo = if es_polaris { polaris::LARGO_FUSIBLES } else { fiji::LARGO_FUSIBLES };
                polaris::fusibles(placa, smc::leer(mmio, en_fusibles + 32)?, largo)
            }
        };
        smc::escribir(mmio, en_fusibles, &fusibles)?;

        let con_topes = !matches!(variante, Variante::Polaris { sin_topes: true, .. });
        self.encender_smc(mmio, registros, &Encendido {
            aviso_de_regulador: placa.pata_vrhot.is_some(),
            sin_edc: matches!(variante, Variante::Polaris { con_detector: false, .. }),
            con_vce: es_polaris,
            contar_energia: matches!(variante, Variante::Tonga | Variante::Polaris { .. }),
            tope_w: con_topes.then_some(placa.potencia.tope_w),
            tdp_w: None,
        })
    }

    /// Los mensajes que encienden el reparto, con las tablas ya puestas.
    fn encender_smc(&self, mmio: &Mmio, registros: u32, e: &Encendido) -> Result<(), Fallo> {
        if e.aviso_de_regulador {
            smc::mensaje(mmio, MSG_AVISO_DE_REGULADOR, 0)?;
        }
        smc::mensaje(mmio, MSG_HAY_PANTALLA, 0)?;
        if e.sin_edc {
            smc::mensaje(mmio, MSG_APAGAR_EDC, 0)?;
        }
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 1, 0);
        cambiar_smc(mmio, PWR_SVI2_PLANE1_LOAD, PSI, 0);
        smc::mensaje(mmio, MSG_ENCENDER_VOLTAJE, 0)?;
        smc::mensaje(mmio, MSG_APAGAR_SUENO, 0)?;

        // El reparto arranca en los niveles del arranque.
        cambiar_smc(mmio, GENERAL_PWRMGT, 0, REPARTO_GLOBAL);
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, 0, REPARTO_DINAMICO);
        escribir_palabra(mmio, registros + PLAZO_DE_VOLTAJE, 0x1000)?;
        let control = pcie::leer(mmio, PCIE_SWRST_COMMAND_1);
        pcie::escribir(mmio, PCIE_SWRST_COMMAND_1, control & !REINICIAR_LC);
        let sin_vce = if e.con_vce { SIN_AVISO_VCE } else { 0 };
        let sin_avisos = smc::leer(mmio, registros + SIN_AVISOS)? | sin_vce;
        escribir_palabra(mmio, registros + SIN_AVISOS, sin_avisos)?;
        smc::mensaje(mmio, MSG_ENCENDER, 0)?;
        escribir_palabra(mmio, registros + SIN_AVISOS, sin_avisos | SIN_AVISO_UVD)?;
        if self.reparte_memoria {
            smc::mensaje(mmio, MSG_ENCENDER_MEMORIA, 0)?;
        }
        self.limitar(mmio, self.motor_arranque, self.motor_arranque)?;
        if self.reparte_memoria {
            smc::mensaje(mmio, MSG_MEMORIA_PERMITIDA, 1 << self.memoria_arranque.min(31))?;
            if e.contar_energia {
                mmio.cambiar(MC_SEQ_CNTL_3, 0, CONTAR_ENERGIA);
            }
            for (registro, valor) in LCAC.into_iter().zip([0x5, 0x5, 0x10_0005]) {
                mmio.escribir_smc(registro, valor);
            }
            espera::pausa_us(10);
            for (registro, valor) in LCAC.into_iter().zip([0x40_0005, 0x40_0005, 0x50_0005]) {
                mmio.escribir_smc(registro, valor);
            }
        }
        smc::mensaje(mmio, MSG_APAGAR_PCIE, 0)?;

        // Los topes de la placa: sin ellos no se sigue.
        smc::mensaje(mmio, MSG_ENCENDER_CAC, 0)?;
        if let Some(tope) = e.tope_w {
            smc::mensaje(mmio, MSG_ENCENDER_TOPE_A, 0)?;
            smc::mensaje(mmio, MSG_ENCENDER_TOPE_W, 0)?;
            smc::mensaje(mmio, MSG_FIJAR_TOPE_W, u32::from(tope) << 8)?;
        }
        if let Some(tdp) = e.tdp_w {
            smc::mensaje(mmio, MSG_FIJAR_TDP, u32::from(tdp))?;
        }
        cambiar_smc(mmio, CG_THERMAL_CTRL, 0x7, EVENTO_DIGITAL);
        cambiar_smc(mmio, GENERAL_PWRMGT, SIN_PROTECCION_TERMICA, 0);
        Ok(())
    }

    /// Deja al SMC elegir el motor entre dos niveles.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        let hasta = hasta.min(self.maximo).min(30);
        let desde = desde.min(hasta);
        let mascara = ((1u32 << (hasta - desde + 1)) - 1) << desde;
        smc::mensaje(mmio, MSG_MOTOR_PERMITIDO, mascara)?;
        Ok(())
    }

    /// La memoria a su reloj más alto o al del arranque: nunca por debajo, que
    /// las marcas de agua de la pantalla se cuentan con ese.
    pub fn memoria(&self, mmio: &Mmio, alta: bool) -> Result<(), Fallo> {
        if !self.reparte_memoria {
            return Ok(());
        }
        let nivel = if alta { self.memoria_maxima } else { self.memoria_arranque };
        smc::mensaje(mmio, MSG_MEMORIA_PERMITIDA, 1 << nivel.min(31))?;
        Ok(())
    }

    pub fn reparte_memoria(&self) -> bool {
        self.reparte_memoria
    }

    /// El tope de consumo de la placa que vigila el SMC, en W.
    pub fn fijar_potencia(&self, mmio: &Mmio, vatios: u16) -> Result<(), Fallo> {
        smc::mensaje(mmio, MSG_FIJAR_TOPE_W, u32::from(vatios) << 8).map(drop)
    }

    /// Apaga el reparto. Da todos los pasos y devuelve el primer fallo.
    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let mut primero = self.limitar(mmio, self.motor_arranque, self.motor_arranque).and(self.memoria(mmio, false));
        let mut mandar = |numero: u32| {
            let r = smc::mensaje(mmio, numero, 0).map(drop);
            if primero.is_ok() {
                primero = r;
            }
        };
        cambiar_smc(mmio, GENERAL_PWRMGT, 0, SIN_PROTECCION_TERMICA);
        mandar(MSG_APAGAR_TOPE_W);
        mandar(MSG_APAGAR_TOPE_A);
        mandar(MSG_APAGAR_CAC);
        cambiar_smc(mmio, GENERAL_PWRMGT, REPARTO_GLOBAL, 0);
        cambiar_smc(mmio, SCLK_PWRMGT_CNTL, REPARTO_DINAMICO, 0);
        mandar(MSG_APAGAR);
        if self.reparte_memoria {
            mandar(MSG_APAGAR_MEMORIA);
        }
        mandar(MSG_APAGAR_VOLTAJE);
        // La protección térmica queda puesta.
        cambiar_smc(mmio, GENERAL_PWRMGT, SIN_PROTECCION_TERMICA, 0);
        pasar_de_juego(mmio, false);
        primero
    }
}
