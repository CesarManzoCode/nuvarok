//! Las órdenes del BIOS de video que usa esta época (DCE 6 a 11.2) y el formato
//! de sus parámetros, que cambia con la revisión que trae cada placa. Una
//! revisión que no está aquí da un error y no se ejecuta. Formatos en `I-088`.

use alloc::format;
use alloc::string::String;

use atom::{Atom, Orden};
use controlador::Causa;
use controlador::familias::video::Modo;
use controlador::fallo::Fallo;

use crate::mmio::Mmio;
use crate::pll::{Divisores, Exigido};

/// Lugar de cada orden en la tabla maestra.
const DIGX_CODIFICADOR: u8 = 4;
const RELOJ_PIXEL: u8 = 12;
const ENERGIA_TUBERIA: u8 = 13;
const AJUSTAR_PLL: u8 = 17;
const DAC1_CODIFICADOR: u8 = 24;
const ESCALADOR: u8 = 33;
const BLANQUEAR_CRTC: u8 = 34;
const ENCENDER_CRTC: u8 = 35;
const SOBREBARRIDO: u8 = 40;
const FUENTE_CRTC: u8 = 42;
const DOBLE_BUFER_CRTC: u8 = 44;
const TIEMPOS_DTD: u8 = 49;
const DAC1_SALIDA: u8 = 68;
const RELOJ_MOTORES: u8 = 60;
const FIJAR_RELOJ_MOTOR: u8 = 10;
const LEER_RELOJ_MOTOR: u8 = 48;
const VOLTAJE: u8 = 67;
const AJUSTES_DE_MEMORIA: u8 = 63;
const INFORME_DE_VOLTAJE: u8 = 80;
const PLL_DE_MEMORIA: u8 = 70;
/// `ucVoltageType` del voltaje del motor y `ucVoltageMode` para leer el de un
/// identificador de fuga.
const VOLTAJE_DEL_MOTOR: u8 = 1;
const VOLTAJE_DE_FUGA: u8 = 6;
const TRANSMISOR: u8 = 76;
const TRANSACCION_AUX: u8 = 78;

/// Cómo va codificada la señal.
pub mod modo_senal {
    pub const DP: u8 = 0;
    pub const LVDS: u8 = 1;
    pub const DVI: u8 = 2;
    pub const HDMI: u8 = 3;
    /// DisplayPort con varios monitores.
    pub const DP_MST: u8 = 5;
    pub const CRT: u8 = 15;
}

/// Acciones del codificador digital.
pub mod accion_dig {
    pub const PATRON_INICIO: u8 = 0x08;
    pub const PATRON1: u8 = 0x09;
    pub const PATRON2: u8 = 0x0a;
    pub const ENTRENADO: u8 = 0x0b;
    pub const VIDEO_APAGAR: u8 = 0x0c;
    pub const VIDEO_ENCENDER: u8 = 0x0d;
    pub const PREPARAR: u8 = 0x0f;
    pub const MODO_PANEL: u8 = 0x10;
    pub const PATRON3: u8 = 0x13;
    pub const PATRON4: u8 = 0x14;
}

/// Acciones del transmisor.
pub mod accion_tx {
    pub const APAGAR: u8 = 0;
    pub const ENCENDER: u8 = 1;
    pub const LUZ_APAGAR: u8 = 2;
    pub const LUZ_ENCENDER: u8 = 3;
    pub const LUZ_NIVEL: u8 = 4;
    pub const INICIAR: u8 = 7;
    pub const VOLTAJE: u8 = 11;
    pub const PANEL_ENERGIA: u8 = 12;
    pub const PANEL_SIN_ENERGIA: u8 = 13;
}

/// Parámetros de una orden, como bytes.
type Parametros = [u8; 32];

/// Lo que el BIOS contesta para el PLL de memoria.
#[derive(Clone, Copy, Debug)]
pub struct PllDeMemoria {
    pub clkf: u16,
    pub clkfrac: u16,
    pub vco_mode: u8,
    pub post_div: u8,
    pub yclk_sel: bool,
    pub dll_speed: u8,
    pub bwcntl: u8,
}

/// El intérprete con lo que necesita para ejecutar.
pub struct Ordenes {
    atom: Atom,
}

/// Lo que se le dice al codificador digital.
#[derive(Clone, Copy, Debug, Default)]
pub struct Codificador {
    pub dig: u8,
    pub modo: u8,
    pub carriles: u8,
    /// Reloj de píxel.
    pub pixel_khz: u32,
    /// Reloj de símbolo del enlace DisplayPort; 0 en los demás.
    pub enlace_khz: u32,
    /// La pata de enchufe.
    pub hpd: Option<u8>,
    /// Bits por color; 0 cuenta como 8.
    pub bits: u8,
}

/// Lo que se le dice al transmisor (el PHY).
#[derive(Clone, Copy, Debug, Default)]
pub struct Transmisor {
    pub modo: u8,
    pub dig: u8,
    /// Identificador del objeto codificador (`UNIPHY`…).
    pub codificador: u8,
    pub enlace_b: bool,
    pub carriles: u8,
    /// Reloj de caracteres del cable (el de píxel salvo en HDMI de 10 bits o
    /// 4:2:0), o el de símbolo en DisplayPort.
    pub reloj_khz: u32,
    pub pll: u8,
    /// Hay reloj externo para DisplayPort.
    pub dp_externo: bool,
    pub hpd: Option<u8>,
    /// Identificador del objeto del conector.
    pub conector: u8,
    pub doble_enlace: bool,
}

/// Los parámetros que escribe `SetPixelClock`.
#[derive(Clone, Copy, Debug)]
pub struct RelojPixel {
    pub crtc: u8,
    pub pll: u8,
    pub codificador: u8,
    pub modo: u8,
    /// 0 apaga el PLL.
    pub reloj_khz: u32,
    pub divisores: Divisores,
    /// Bits por color; 0 cuenta como 8.
    pub bits: u8,
    pub y420: bool,
}

fn poner16(p: &mut Parametros, en: usize, valor: u32) {
    p[en..en + 2].copy_from_slice(&(valor.min(0xffff) as u16).to_le_bytes());
}

fn poner32(p: &mut Parametros, en: usize, valor: u32) {
    p[en..en + 4].copy_from_slice(&valor.to_le_bytes());
}

/// `PANEL_8BIT_PER_COLOR` y `PANEL_10BIT_PER_COLOR`.
fn codigo_de_bits(bits: u8) -> u8 {
    if bits > 8 { 3 } else { 2 }
}

fn desconocida(que: &str, revision: (u8, u8)) -> Fallo {
    Fallo::nuevo(
        Causa::NoSoportado,
        format!("la orden «{que}» del BIOS de video es la revisión {}.{}, que este módulo no conoce", revision.0, revision.1),
    )
}

impl Ordenes {
    pub fn nuevas(atom: Atom) -> Ordenes {
        Ordenes { atom }
    }

    /// Arranca una gráfica que el firmware de la máquina no arrancó, o que
    /// perdió la energía: `ASIC_Init` con los relojes por defecto que declara
    /// `FirmwareInfo`.
    pub fn poner_en_marcha(&mut self, regs: &Mmio) -> Result<(), Fallo> {
        const FIRMWARE_INFO: usize = 4;
        let (motor, memoria) = {
            let tabla = self.atom.tabla_datos(FIRMWARE_INFO)?;
            let t = atom::Imagen(tabla.bytes);
            (t.u32(8)?, t.u32(0xc)?)
        };
        if motor == 0 || memoria == 0 {
            return Err(Fallo::protocolo("FirmwareInfo no trae los relojes con los que arrancar la gráfica"));
        }
        let mut parametros = [0u32; 16];
        parametros[0] = motor;
        parametros[1] = memoria;
        self.atom.ejecutar(regs, atom::Orden::Indice(0), &mut parametros)?;
        Ok(())
    }

    pub fn atom(&self) -> &Atom {
        &self.atom
    }

    pub fn nombre(&self) -> String {
        self.atom.nombre()
    }

    fn revision(&self, indice: u8, que: &str) -> Result<(u8, u8), Fallo> {
        self.atom
            .revision_orden(Orden::Indice(indice))
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("el BIOS de video no trae la orden «{que}»")))
    }

    fn ejecutar(&mut self, regs: &Mmio, indice: u8, p: &mut Parametros) -> Result<(), Fallo> {
        let mut palabras = [0u32; 8];
        for (palabra, bytes) in palabras.iter_mut().zip(p.chunks_exact(4)) {
            *palabra = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        self.atom.ejecutar(regs, Orden::Indice(indice), &mut palabras).map_err(|e| Fallo::from(e.texto))?;
        for (palabra, bytes) in palabras.iter().zip(p.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&palabra.to_le_bytes());
        }
        Ok(())
    }

    /// Las órdenes de dos bytes: qué y sí o no.
    fn simple(&mut self, regs: &Mmio, indice: u8, que: u8, valor: u8) -> Result<(), Fallo> {
        let mut p = [0u8; 32];
        p[0] = que;
        p[1] = valor;
        self.ejecutar(regs, indice, &mut p)
    }

    /// Pone el reloj del motor, en decenas de kHz (`SetEngineClock`). La
    /// gráfica tiene que estar sin trabajo.
    pub fn reloj_del_motor(&mut self, regs: &Mmio, khz10: u32) -> Result<(), Fallo> {
        self.revision(FIJAR_RELOJ_MOTOR, "fijar el reloj del motor")?;
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&khz10.to_le_bytes());
        self.ejecutar(regs, FIJAR_RELOJ_MOTOR, &mut p)
    }

    /// El reloj que tiene el motor, en decenas de kHz (`GetEngineClock`).
    pub fn reloj_actual(&mut self, regs: &Mmio) -> Result<u32, Fallo> {
        self.revision(LEER_RELOJ_MOTOR, "leer el reloj del motor")?;
        let mut p = [0u8; 32];
        self.ejecutar(regs, LEER_RELOJ_MOTOR, &mut p)?;
        Ok(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
    }

    /// Los formatos 2 y 3 de `SetVoltage` piden el voltaje en milivoltios.
    fn formato_de_voltaje(&self, admitidas: core::ops::RangeInclusive<u8>) -> Result<(), Fallo> {
        let (formato, revision) = self.revision(VOLTAJE, "voltaje")?;
        if admitidas.contains(&revision) {
            Ok(())
        } else {
            Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el BIOS de video trae «voltaje» en el formato {formato}.{revision}, sin soporte"),
            ))
        }
    }

    pub fn admite_voltaje(&self) -> bool {
        self.formato_de_voltaje(2..=3).is_ok()
    }

    /// Pone el voltaje del motor, en milivoltios.
    pub fn voltaje_del_motor(&mut self, regs: &Mmio, mv: u16) -> Result<(), Fallo> {
        self.formato_de_voltaje(2..=3)?;
        let mut p = [0u8; 32];
        p[0] = VOLTAJE_DEL_MOTOR;
        p[2..4].copy_from_slice(&mv.to_le_bytes());
        self.ejecutar(regs, VOLTAJE, &mut p)
    }

    /// Los milivoltios que esta gráfica necesita para un identificador de fuga.
    pub fn voltaje_de_fuga(&mut self, regs: &Mmio, identificador: u16) -> Result<u16, Fallo> {
        self.formato_de_voltaje(3..=3)?;
        let mut p = [0u8; 32];
        p[0] = VOLTAJE_DEL_MOTOR;
        p[1] = VOLTAJE_DE_FUGA;
        p[2..4].copy_from_slice(&identificador.to_le_bytes());
        self.ejecutar(regs, VOLTAJE, &mut p)?;
        Ok(u16::from_le_bytes([p[2], p[3]]))
    }

    /// El divisor que da a un motor de video (Sea y Volcanic Islands) el reloj
    /// pedido, en decenas de kHz (`ComputeMemoryEnginePLL`, formatos 1.4 y 1.6).
    pub fn divisor_de_motor(&mut self, regs: &Mmio, khz10: u32) -> Result<u32, Fallo> {
        let (formato, revision) = self.revision(RELOJ_MOTORES, "reloj de los motores")?;
        if !matches!(revision, 4 | 6) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el BIOS de video trae «reloj de los motores» en el formato {formato}.{revision}, sin soporte"),
            ));
        }
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff).to_le_bytes());
        self.ejecutar(regs, RELOJ_MOTORES, &mut p)?;
        Ok(u32::from(p[3]))
    }

    /// El divisor que el SMC de las integradas de Sea Islands pide para un
    /// reloj del motor (`ComputeMemoryEnginePLL`, formatos 4 y 1.6).
    pub fn divisor_del_reparto(&mut self, regs: &Mmio, khz10: u32) -> Result<u8, Fallo> {
        /// `COMPUTE_ENGINE_PLL_PARAM`, en el byte alto del reloj (formato 1.6).
        const PARA_EL_MOTOR: u32 = 2 << 24;
        let (formato, revision) = self.revision(RELOJ_MOTORES, "reloj de los motores")?;
        let (entrada, salida) = match revision {
            4 => (khz10 & 0x00ff_ffff, 3),
            6 => (khz10 & 0x00ff_ffff | PARA_EL_MOTOR, 9),
            _ => {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!("el BIOS de video trae «reloj de los motores» en el formato {formato}.{revision}, sin soporte"),
                ));
            }
        };
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&entrada.to_le_bytes());
        self.ejecutar(regs, RELOJ_MOTORES, &mut p)?;
        Ok(p[salida])
    }

    /// El divisor de un reloj que sale de un PLL ya en marcha (Polaris,
    /// `ComputeMemoryEnginePLL` con la bandera por defecto): el reloj que de
    /// verdad da, en decenas de kHz, y el divisor.
    pub fn divisor_de_salida(&mut self, regs: &Mmio, khz10: u32) -> Result<(u32, u8), Fallo> {
        self.revision(RELOJ_MOTORES, "reloj de los motores")?;
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff).to_le_bytes());
        self.ejecutar(regs, RELOJ_MOTORES, &mut p)?;
        Ok((u32::from_le_bytes([p[0], p[1], p[2], 0]), p[3]))
    }

    /// Cómo se programa el PLL del motor de Polaris para un reloj: los 24
    /// bytes de la salida del formato 1.7 de `ComputeMemoryEnginePLL`.
    pub fn pll_del_motor(&mut self, regs: &Mmio, khz10: u32) -> Result<[u8; 24], Fallo> {
        /// `COMPUTE_GPUCLK_INPUT_FLAG_SCLK`, en el byte alto del reloj.
        const PARA_SCLK: u32 = 1 << 24;
        self.revision(RELOJ_MOTORES, "reloj de los motores")?;
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff | PARA_SCLK).to_le_bytes());
        self.ejecutar(regs, RELOJ_MOTORES, &mut p)?;
        let mut salida = [0u8; 24];
        salida.copy_from_slice(&p[..24]);
        Ok(salida)
    }

    /// Los divisores de referencia y de salida de la PLL del motor de Southern
    /// Islands para un reloj (`ComputeMemoryEnginePLL`, formatos 3 y 5). La
    /// realimentación la calcula quien llama.
    pub fn pll_del_motor_si(&mut self, regs: &Mmio, khz10: u32) -> Result<(u8, u8), Fallo> {
        /// `COMPUTE_ENGINE_PLL_PARAM`, en el byte alto del reloj.
        const PARA_EL_MOTOR: u32 = 2 << 24;
        let (formato, revision) = self.revision(RELOJ_MOTORES, "reloj de los motores")?;
        if !matches!(revision, 3 | 5) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el BIOS de video trae «reloj de los motores» en el formato {formato}.{revision}, sin soporte"),
            ));
        }
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff | PARA_EL_MOTOR).to_le_bytes());
        self.ejecutar(regs, RELOJ_MOTORES, &mut p)?;
        Ok((p[4], p[5]))
    }

    /// Deja en los registros del árbitro de memoria los tiempos para un par de
    /// relojes (`DynamicMemorySettings`), en decenas de kHz.
    pub fn tiempos_de_memoria(&mut self, regs: &Mmio, motor: u32, memoria: u32) -> Result<(), Fallo> {
        /// `COMPUTE_ENGINE_PLL_PARAM`.
        const PARA_EL_MOTOR: u32 = 2 << 24;
        self.revision(AJUSTES_DE_MEMORIA, "ajustes de memoria")?;
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(motor & 0x00ff_ffff | PARA_EL_MOTOR).to_le_bytes());
        p[4..8].copy_from_slice(&(memoria & 0x00ff_ffff).to_le_bytes());
        self.ejecutar(regs, AJUSTES_DE_MEMORIA, &mut p)
    }

    /// Prepara en el controlador de memoria los ajustes de un nivel de su
    /// reloj (`DynamicMemorySettings`, formato 2.1).
    pub fn ajustes_de_nivel_de_memoria(&mut self, regs: &Mmio, memoria: u32, nivel: u8) -> Result<(), Fallo> {
        /// `ADJUST_MC_SETTING_PARAM`.
        const AJUSTAR: u32 = 3 << 24;
        let (formato, revision) = self.revision(AJUSTES_DE_MEMORIA, "ajustes de memoria")?;
        if (formato, revision) != (2, 1) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el BIOS de video trae «ajustes de memoria» en el formato {formato}.{revision}, sin soporte"),
            ));
        }
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(memoria & 0x00ff_ffff | AJUSTAR).to_le_bytes());
        p[4] = nivel;
        self.ejecutar(regs, AJUSTES_DE_MEMORIA, &mut p)
    }

    /// El divisor posterior del PLL de memoria para un reloj
    /// (`ComputeMemoryClockParam`, formato de Volcanic Islands).
    pub fn divisor_de_memoria(&mut self, regs: &Mmio, khz10: u32) -> Result<u8, Fallo> {
        self.revision(PLL_DE_MEMORIA, "PLL de la memoria")?;
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff).to_le_bytes());
        self.ejecutar(regs, PLL_DE_MEMORIA, &mut p)?;
        Ok(p[3])
    }

    /// Los divisores del PLL de memoria de Southern y Sea Islands con tarjeta
    /// (`ComputeMemoryClockParam`, formato 2.1), en decenas de kHz. `estrobo`
    /// pide el modo de relojes bajos.
    pub fn pll_de_memoria(&mut self, regs: &Mmio, khz10: u32, estrobo: bool) -> Result<PllDeMemoria, Fallo> {
        let (formato, revision) = self.revision(PLL_DE_MEMORIA, "PLL de la memoria")?;
        if (formato, revision) != (2, 1) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el BIOS de video trae «PLL de la memoria» en el formato {formato}.{revision}, sin soporte"),
            ));
        }
        let mut p = [0u8; 32];
        p[..4].copy_from_slice(&(khz10 & 0x00ff_ffff).to_le_bytes());
        p[6] = u8::from(estrobo);
        self.ejecutar(regs, PLL_DE_MEMORIA, &mut p)?;
        let banderas = p[6];
        Ok(PllDeMemoria {
            clkfrac: u16::from_le_bytes([p[0], p[1]]),
            clkf: u16::from_le_bytes([p[2], p[3]]),
            dll_speed: p[4],
            post_div: p[5],
            bwcntl: p[7],
            vco_mode: banderas & 3,
            yclk_sel: banderas & 4 != 0,
        })
    }

    /// Como `voltaje_de_fuga_por_reloj` en Tonga y Fiji, que contestan en
    /// milivoltios.
    pub fn voltaje_de_fuga_en_mv(&mut self, regs: &Mmio, identificador: u16, khz10: u32) -> Result<u32, Fallo> {
        /// `VOLTAGE_TYPE_VDDC`.
        const VDDC: u8 = 1;
        self.fuga_en_mv(regs, VDDC, identificador, khz10)
    }

    /// Lo mismo para el riel VDDGFX de las Tonga que lo tienen aparte.
    pub fn voltaje_de_fuga_de_vddgfx(&mut self, regs: &Mmio, identificador: u16, khz10: u32) -> Result<u32, Fallo> {
        /// `VOLTAGE_TYPE_VDDGFX`.
        const VDDGFX: u8 = 5;
        self.fuga_en_mv(regs, VDDGFX, identificador, khz10)
    }

    fn fuga_en_mv(&mut self, regs: &Mmio, riel: u8, identificador: u16, khz10: u32) -> Result<u32, Fallo> {
        const EVV: u8 = 9;
        self.revision(INFORME_DE_VOLTAJE, "informe de voltaje")?;
        let mut p = [0u8; 32];
        p[0] = riel;
        p[1] = EVV;
        p[2..4].copy_from_slice(&identificador.to_le_bytes());
        p[4..8].copy_from_slice(&khz10.to_le_bytes());
        self.ejecutar(regs, INFORME_DE_VOLTAJE, &mut p)?;
        Ok(u32::from(u16::from_le_bytes([p[2], p[3]])))
    }

    /// Los milivoltios que Polaris necesita para un identificador de fuga a un
    /// reloj del motor (`GetVoltageInfo`, modo EVV). El BIOS contesta en
    /// centésimas de milivoltio.
    pub fn voltaje_de_fuga_por_reloj(&mut self, regs: &Mmio, identificador: u16, khz10: u32) -> Result<u32, Fallo> {
        /// `VOLTAGE_TYPE_VDDC` y `ATOM_GET_VOLTAGE_EVV_VOLTAGE`.
        const VDDC: u8 = 1;
        const EVV: u8 = 9;
        self.revision(INFORME_DE_VOLTAJE, "informe de voltaje")?;
        let mut p = [0u8; 32];
        p[0] = VDDC;
        p[1] = EVV;
        p[2..4].copy_from_slice(&identificador.to_le_bytes());
        p[4..8].copy_from_slice(&khz10.to_le_bytes());
        self.ejecutar(regs, INFORME_DE_VOLTAJE, &mut p)?;
        Ok(u32::from_le_bytes([p[0], p[1], p[2], p[3]]) / 100)
    }

    pub fn encender_crtc(&mut self, regs: &Mmio, crtc: u8, si: bool) -> Result<(), Fallo> {
        self.simple(regs, ENCENDER_CRTC, crtc, u8::from(si))
    }

    pub fn blanquear_crtc(&mut self, regs: &Mmio, crtc: u8, si: bool) -> Result<(), Fallo> {
        self.simple(regs, BLANQUEAR_CRTC, crtc, u8::from(si))
    }

    /// Retiene o suelta los registros de doble búfer de la tubería.
    pub fn retener_crtc(&mut self, regs: &Mmio, crtc: u8, si: bool) -> Result<(), Fallo> {
        self.simple(regs, DOBLE_BUFER_CRTC, crtc, u8::from(si))
    }

    /// Corta o devuelve la alimentación de una tubería (DCE8 en adelante).
    pub fn apagado_de_tuberia(&mut self, regs: &Mmio, tuberia: u8, apagar: bool) -> Result<(), Fallo> {
        if self.atom.revision_orden(Orden::Indice(ENERGIA_TUBERIA)).is_none() {
            return Ok(());
        }
        self.simple(regs, ENERGIA_TUBERIA, tuberia, u8::from(apagar))
    }

    /// Sin escalado ni bordes: el escritorio dibuja al tamaño del modo.
    pub fn sin_escalado(&mut self, regs: &Mmio, crtc: u8) -> Result<(), Fallo> {
        let mut p = [0u8; 32];
        p[8] = crtc;
        self.ejecutar(regs, SOBREBARRIDO, &mut p)?;
        if self.atom.revision_orden(Orden::Indice(ESCALADOR)).is_some() {
            self.simple(regs, ESCALADOR, crtc, 0)?;
        }
        Ok(())
    }

    pub fn tiempos(&mut self, regs: &Mmio, crtc: u8, m: &Modo) -> Result<(), Fallo> {
        let mut p = [0u8; 32];
        poner16(&mut p, 0, m.ancho);
        poner16(&mut p, 2, m.h_total.saturating_sub(m.ancho));
        poner16(&mut p, 4, m.alto);
        poner16(&mut p, 6, m.v_total.saturating_sub(m.alto));
        poner16(&mut p, 8, m.h_sinc_inicio.saturating_sub(m.ancho));
        poner16(&mut p, 10, m.h_sinc_fin.saturating_sub(m.h_sinc_inicio));
        poner16(&mut p, 12, m.v_sinc_inicio.saturating_sub(m.alto));
        poner16(&mut p, 14, m.v_sinc_fin.saturating_sub(m.v_sinc_inicio));
        // Polaridad negativa y entrelazado.
        let varios = u32::from(!m.h_positivo) << 1 | u32::from(!m.v_positivo) << 2 | u32::from(m.entrelazado) << 7;
        poner16(&mut p, 16, varios);
        p[20] = crtc;
        self.ejecutar(regs, TIEMPOS_DTD, &mut p)
    }

    /// Qué codificador alimenta a la tubería.
    pub fn fuente(&mut self, regs: &Mmio, crtc: u8, codificador_dig: u8, modo: u8, bits: u8) -> Result<(), Fallo> {
        let revision = self.revision(FUENTE_CRTC, "SelectCRTC_Source")?;
        let id = match codificador_dig {
            0 => 0x03,
            1 => 0x09,
            n @ 2..=6 => 0x0a + (n - 2),
            n => return Err(Fallo::protocolo(format!("no hay un codificador digital {n}"))),
        };
        // El DAC se pide por su propio identificador.
        let id = if modo == modo_senal::CRT { 0x00 } else { id };
        let mut p = [0u8; 32];
        p[0] = crtc;
        p[1] = id;
        p[2] = modo;
        match revision {
            (1, 2) => {}
            (1, 3) => p[3] = codigo_de_bits(bits),
            r => return Err(desconocida("SelectCRTC_Source", r)),
        }
        self.ejecutar(regs, FUENTE_CRTC, &mut p)
    }

    /// Lo que el BIOS pide del PLL para ese codificador: el reloj ajustado y,
    /// a veces, los divisores.
    pub fn ajustar_pll(
        &mut self,
        regs: &Mmio,
        codificador_id: u8,
        modo: u8,
        reloj_khz: u32,
        doble_enlace: bool,
    ) -> Result<(u32, Exigido), Fallo> {
        let nada = (reloj_khz, Exigido::default());
        let Some(revision) = self.atom.revision_orden(Orden::Indice(AJUSTAR_PLL)) else { return Ok(nada) };
        let mut p = [0u8; 32];
        poner16(&mut p, 0, reloj_khz / 10);
        p[2] = codificador_id;
        p[3] = modo;
        match revision {
            (1, 1 | 2) => {
                self.ejecutar(regs, AJUSTAR_PLL, &mut p)?;
                Ok((u32::from(u16::from_le_bytes([p[0], p[1]])) * 10, Exigido::default()))
            }
            (1, 3) => {
                // Coherente, y doble enlace si hace falta.
                p[4] = 0x20 | u8::from(doble_enlace) << 6;
                self.ejecutar(regs, AJUSTAR_PLL, &mut p)?;
                let ajustado = u32::from_le_bytes([p[0], p[1], p[2], p[3]]).saturating_mul(10);
                let si = |v: u8| (v != 0).then_some(u32::from(v));
                Ok((ajustado, Exigido { referencia: si(p[4]), posterior: si(p[5]) }))
            }
            r => Err(desconocida("AdjustDisplayPll", r)),
        }
    }

    pub fn reloj_pixel(&mut self, regs: &Mmio, r: &RelojPixel) -> Result<(), Fallo> {
        let revision = self.revision(RELOJ_PIXEL, "SetPixelClock")?;
        let d = r.divisores;
        let decimales = d.fraccion.saturating_mul(100_000);
        // Solo HDMI multiplica el reloj del cable por el color profundo.
        let profundo = r.modo == modo_senal::HDMI && r.bits > 8;
        if (profundo && revision == (1, 3)) || (r.y420 && revision != (1, 7)) {
            return Err(Fallo::no_soportado("esta revisión de «SetPixelClock» no programa color profundo ni 4:2:0"));
        }
        let mut p = [0u8; 32];
        match revision {
            (1, 3) => {
                poner16(&mut p, 0, r.reloj_khz / 10);
                poner16(&mut p, 2, d.referencia);
                poner16(&mut p, 4, d.multiplicador);
                p[6] = d.posterior as u8;
                p[7] = d.fraccion as u8;
                p[8] = r.pll;
                p[9] = r.codificador;
                p[10] = r.modo;
                // Qué tubería usa el PLL.
                p[11] = u8::from(r.crtc == 1) << 2;
            }
            (1, 5) => {
                p[0] = r.crtc;
                poner16(&mut p, 2, r.reloj_khz / 10);
                poner16(&mut p, 4, d.multiplicador);
                p[6] = d.posterior as u8;
                p[7] = d.referencia as u8;
                p[8] = r.pll;
                p[9] = r.codificador;
                p[10] = r.modo;
                // Los nombres de la tabla del BIOS están cambiados: 30 bits es 0x08.
                p[11] = if profundo { 0x08 } else { 0 };
                poner32(&mut p, 12, decimales);
            }
            (1, 6) => {
                poner32(&mut p, 0, (r.reloj_khz / 10) & 0x00ff_ffff | u32::from(r.crtc) << 24);
                poner16(&mut p, 4, d.multiplicador);
                p[6] = d.posterior as u8;
                p[7] = d.referencia as u8;
                p[8] = r.pll;
                p[9] = r.codificador;
                p[10] = r.modo;
                p[11] = if profundo { 0x04 } else { 0 };
                poner32(&mut p, 12, decimales);
            }
            (1, 7) => {
                // En unidades de 100 Hz; los divisores los pone la orden.
                poner32(&mut p, 0, r.reloj_khz.saturating_mul(10));
                p[4] = r.pll;
                p[5] = r.codificador;
                p[6] = r.modo;
                // DVI de doble enlace.
                p[7] = u8::from(r.modo == modo_senal::DVI && r.reloj_khz > 165_000) << 3 | u8::from(r.y420) << 2;
                p[8] = r.crtc;
                // Proporción 5:4 del color profundo de 30 bits.
                p[9] = u8::from(profundo);
            }
            rev => return Err(desconocida("SetPixelClock", rev)),
        }
        self.ejecutar(regs, RELOJ_PIXEL, &mut p)
    }

    pub fn codificador(&mut self, regs: &Mmio, c: &Codificador, accion: u8, modo_panel: u8) -> Result<(), Fallo> {
        let revision = self.revision(DIGX_CODIFICADOR, "DIGxEncoderControl")?;
        let mut p = [0u8; 32];
        match revision {
            (1, crev @ 2..=4) => {
                poner16(&mut p, 0, c.pixel_khz / 10);
                let tasa = match (crev, c.enlace_khz) {
                    (_, 270_000) => 1,
                    (4, 540_000) => 2,
                    (4, 324_000) => 3,
                    _ => 0,
                };
                p[2] = tasa | (c.dig & 7) << 4;
                p[3] = accion;
                p[4] = if accion == accion_dig::MODO_PANEL { modo_panel } else { c.modo };
                p[5] = c.carriles;
                p[6] = codigo_de_bits(c.bits);
                if crev == 4 {
                    p[7] = c.hpd.map_or(0, |h| h.saturating_add(1));
                }
            }
            (1, 5) => {
                p[0] = c.dig;
                p[1] = accion;
                match accion {
                    accion_dig::PREPARAR => {
                        p[2] = c.modo;
                        p[3] = c.carriles;
                        // Esta revisión pide el reloj del cable.
                        let khz = if c.modo == modo_senal::HDMI && c.bits > 8 {
                            c.pixel_khz.saturating_mul(u32::from(c.bits)) / 8
                        } else {
                            c.pixel_khz
                        };
                        poner32(&mut p, 4, khz / 10);
                        p[8] = codigo_de_bits(c.bits);
                        p[9] = (c.enlace_khz / 27_000) as u8;
                    }
                    accion_dig::MODO_PANEL => p[2] = modo_panel,
                    _ => {}
                }
            }
            r => return Err(desconocida("DIGxEncoderControl", r)),
        }
        self.ejecutar(regs, DIGX_CODIFICADOR, &mut p)
    }

    /// `ajuste` son los niveles de voltaje y preénfasis (registro
    /// `TRAINING_LANE0_SET`), o el nivel de luz del panel.
    pub fn transmisor(&mut self, regs: &Mmio, t: &Transmisor, accion: u8, ajuste: u8) -> Result<(), Fallo> {
        use crate::tablas::codificador as c;
        let revision = self.revision(TRANSMISOR, "UNIPHYTransmitterControl")?;
        let dp = matches!(t.modo, modo_senal::DP | modo_senal::DP_MST);
        let phy = match t.codificador {
            c::UNIPHY => u8::from(t.enlace_b),
            c::UNIPHY1 => 2 + u8::from(t.enlace_b),
            c::UNIPHY2 => 4 + u8::from(t.enlace_b),
            c::UNIPHY3 => 6,
            otro => return Err(Fallo::protocolo(format!("el codificador {otro:#04x} no es un transmisor UNIPHY"))),
        };
        let hpd = t.hpd.map_or(0, |h| h.saturating_add(1));
        let mut p = [0u8; 32];
        match revision {
            (1, 2..=4) => {
                if accion == accion_tx::INICIAR {
                    poner16(&mut p, 0, u32::from(t.conector));
                } else if accion == accion_tx::VOLTAJE {
                    p[1] = ajuste;
                } else {
                    let khz = if !dp && t.doble_enlace { t.reloj_khz / 2 } else { t.reloj_khz };
                    poner16(&mut p, 0, khz / 10);
                }
                let grupo = match t.codificador {
                    c::UNIPHY => 0,
                    c::UNIPHY1 => 1,
                    _ => 2,
                };
                // El PHY de DisplayPort toma su reloj del PLL de la pantalla o
                // de uno externo.
                let reloj = if dp { if t.dp_externo { 3 } else { 2 } } else { t.pll & 3 };
                let doble = !dp && t.doble_enlace;
                p[2] = u8::from(doble)
                    | 1 << 1 // coherente
                    | u8::from(t.enlace_b) << 2
                    | (t.dig & 1) << 3
                    | reloj << 4
                    | grupo << 6;
                p[3] = accion;
                p[4] = t.carriles;
                // En estas revisiones el voltaje se pone carril por carril.
                if accion == accion_tx::VOLTAJE {
                    for carril in 0..t.carriles.min(4) {
                        let mut q = p;
                        q[0] = carril;
                        self.ejecutar(regs, TRANSMISOR, &mut q)?;
                    }
                    return Ok(());
                }
            }
            (1, 5) => {
                poner16(&mut p, 0, t.reloj_khz / 10);
                p[2] = phy;
                p[3] = accion;
                p[4] = t.carriles;
                p[5] = t.conector;
                p[6] = t.modo;
                let reloj = if dp && t.dp_externo { 3 } else { t.pll & 3 };
                p[7] = 1 << 1 | reloj << 2 | (hpd & 7) << 4;
                p[8] = 1 << (t.dig & 7);
                p[9] = ajuste;
            }
            (1, 6) => {
                p[0] = phy;
                p[1] = accion;
                p[2] = if accion == accion_tx::VOLTAJE { ajuste } else { t.modo };
                p[3] = t.carriles;
                poner32(&mut p, 4, t.reloj_khz / 10);
                p[8] = hpd;
                p[9] = 1 << (t.dig & 7);
                p[10] = t.conector;
            }
            r => return Err(desconocida("UNIPHYTransmitterControl", r)),
        }
        self.ejecutar(regs, TRANSMISOR, &mut p)
    }

    /// El DAC de las salidas analógicas (DVI-I y VGA de Southern y Sea Islands).
    pub fn dac(&mut self, regs: &Mmio, pixel_khz: u32, encender: bool) -> Result<(), Fallo> {
        let mut p = [0u8; 32];
        poner16(&mut p, 0, pixel_khz / 10);
        p[2] = 1; // niveles de un monitor VGA (`ATOM_DAC1_PS2`)
        p[3] = u8::from(encender);
        self.ejecutar(regs, DAC1_CODIFICADOR, &mut p)?;
        let mut p = [0u8; 32];
        p[0] = u8::from(encender);
        self.ejecutar(regs, DAC1_SALIDA, &mut p)
    }

    /// Una transacción del canal AUX: la petición ya armada (cabecera y datos).
    /// Da el byte de estado y cuántos bytes contestó, copiados en `respuesta`.
    pub fn aux(
        &mut self,
        regs: &Mmio,
        linea: u8,
        hpd: u8,
        peticion: &[u8],
        respuesta: &mut [u8],
    ) -> Result<(u8, usize), Fallo> {
        /// La petición va al byte 4 de la zona de trabajo y la respuesta al 20.
        const PETICION: usize = 4;
        const RESPUESTA: usize = 20;
        let zona = self.atom.marcador();
        let mut bytes = [0u8; 16 + 4];
        let n = peticion.len().min(bytes.len());
        bytes[..n].copy_from_slice(&peticion[..n]);
        for (palabra, trozo) in zona.iter_mut().skip(PETICION / 4).zip(bytes.chunks_exact(4)) {
            *palabra = u32::from_le_bytes([trozo[0], trozo[1], trozo[2], trozo[3]]);
        }
        let mut p = [0u8; 32];
        poner16(&mut p, 0, PETICION as u32);
        poner16(&mut p, 2, RESPUESTA as u32);
        p[4] = linea;
        p[7] = hpd;
        self.ejecutar(regs, TRANSACCION_AUX, &mut p)?;
        let largo = usize::from(p[6]).min(respuesta.len());
        let zona = self.atom.marcador();
        for (n, destino) in respuesta.iter_mut().take(largo).enumerate() {
            let en = RESPUESTA + n;
            *destino = zona.get(en / 4).map_or(0, |p| p.to_le_bytes()[en % 4]);
        }
        Ok((p[5], largo))
    }
}
