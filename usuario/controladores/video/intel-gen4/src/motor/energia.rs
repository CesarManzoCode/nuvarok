//! Energía del motor gráfico: despertarlo para tocar sus registros
//! (*forcewake*), dejarlo dormir cuando no hace nada (RC6) y subir o bajar su
//! reloj según haya trabajo (RPS).
//!
//! Ironlake y lo anterior no usan *forcewake*; su RC6 y sus frecuencias van por
//! otro mecanismo que este módulo no maneja.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use controlador::familias::video::tipos::Perfil;
use controlador::{Fallo, espera};

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;

/// Plazo para que el motor conteste que despertó.
const PLAZO_US: u64 = 50_000;

const FORCEWAKE: usize = 0xa18c;
const FORCEWAKE_ACK: usize = 0x13_0090;
const FORCEWAKE_MT: usize = 0xa188;
const FORCEWAKE_MT_ACK: usize = 0x13_0040;
const FORCEWAKE_ACK_HSW: usize = 0x13_0044;
const FORCEWAKE_RENDER_VLV: usize = 0x13_00b0;
const FORCEWAKE_ACK_RENDER_VLV: usize = 0x13_00b4;
const FORCEWAKE_MEDIA_VLV: usize = 0x13_00b8;
const FORCEWAKE_ACK_MEDIA_VLV: usize = 0x13_00bc;
const ECOBUS: usize = 0xa180;
const FORCEWAKE_MT_ACTIVO: u32 = 1 << 5;
const ESTADO_HILOS: usize = 0x13_805c;
/// Las entradas libres de la cola de escrituras al motor (gen 6 y 7).
const GTFIFOCTL: usize = 0x12_0008;
const FIFO_RESERVADAS: u32 = 20;

/// Los registros de RC6.
const RC_CONTROL: usize = 0xa090;
const RC_STATE: usize = 0xa094;
const RC1_WAKE_RATE_LIMIT: usize = 0xa098;
const RC6_WAKE_RATE_LIMIT: usize = 0xa09c;
const RC6PP_WAKE_RATE_LIMIT: usize = 0xa0a0;
const RC_EVALUATION_INTERVAL: usize = 0xa0a8;
const RC_IDLE_HYSTERSIS: usize = 0xa0ac;
const RC_SLEEP: usize = 0xa0b0;
const RC1E_THRESHOLD: usize = 0xa0b4;
const RC6_THRESHOLD: usize = 0xa0b8;
const RC6P_THRESHOLD: usize = 0xa0bc;
const RC6PP_THRESHOLD: usize = 0xa0c0;
const VLV_COUNTER_CONTROL: usize = 0x13_8104;
/// Desde el bloque de cada motor.
const RING_MAX_IDLE: usize = 0x54;

const RC_RC6: u32 = 1 << 18;
const RC_CTX_RST_PARALLEL: u32 = 1 << 24;
const RC_TO_MODE: u32 = 1 << 28;
const RC_EI_MODE_1: u32 = 1 << 27;
const RC_HW: u32 = 1 << 31;

/// Frecuencias.
const RPNSWREQ: usize = 0xa008;
const RP_DOWN_TIMEOUT: usize = 0xa010;
const RP_CONTROL: usize = 0xa024;
const RP_UP_THRESHOLD: usize = 0xa02c;
const RP_DOWN_THRESHOLD: usize = 0xa030;
const RP_UP_EI: usize = 0xa068;
const RP_DOWN_EI: usize = 0xa06c;
const RP_IDLE_HYSTERSIS: usize = 0xa070;
const RC_VIDEO_FREQ: usize = 0xa00c;
const RP_STATE_CAP: usize = 0x14_5998;
const RP_MEDIA_TURBO: u32 = 1 << 11;
const RP_MEDIA_HW_NORMAL: u32 = 2 << 9;
const RP_MEDIA_IS_GFX: u32 = 1 << 8;
const RP_ENABLE: u32 = 1 << 7;
const RP_UP_BUSY_AVG: u32 = 2 << 3;
const RP_DOWN_IDLE_AVG: u32 = 2;
const RP_DOWN_IDLE_CONT: u32 = 1;

/// El bus lateral de Valleyview y Cherryview (desde la base de pantalla).
const IOSF_TIMBRE: usize = 0x2100;
const IOSF_DATO: usize = 0x2104;
const IOSF_DIRECCION: usize = 0x2108;
const IOSF_OCUPADO: u32 = 1;
const PUERTO_PUNIT: u32 = 0x04;
const PUERTO_NC: u32 = 0x11;
const PUERTO_CCK: u32 = 0x14;
const IOSF_LEER: u32 = 0x06;
const IOSF_ESCRIBIR: u32 = 0x07;

const PUNIT_GPU_LFM: u32 = 0xd3;
const PUNIT_GPU_FREQ_REQ: u32 = 0xd4;
const PUNIT_GPU_DUTYCYCLE: u32 = 0xdf;
const PUNIT_FMAX_FUSE: u32 = 0x136;
const PUNIT_FMIN_FUSE: u32 = 0x137;
const PUNIT_TURBO_SOC_OVERRIDE: u32 = 0x04;
const NC_GFX_FREQ_FUSE: u32 = 0x1c;
const CCK_FUSE: u32 = 0x08;
const CCK_CZ_CLOCK: u32 = 0x62;
const CCK_GPLL_CLOCK: u32 = 0x67;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Forzado {
    Ninguno,
    Legado,
    Multihilo { ack: usize },
    Atom,
}

/// Las frecuencias posibles, en las unidades del registro.
#[derive(Clone, Copy, Debug)]
struct Frecuencias {
    minima: u8,
    eficiente: u8,
    maxima: u8,
}

pub struct Energia {
    plataforma: Plataforma,
    forzado: Forzado,
    /// Cuántos despertares hay abiertos.
    abiertos: Cell<u32>,
    frecuencias: Option<Frecuencias>,
    /// Reloj de referencia de las frecuencias de Valleyview y Cherryview, en kHz.
    referencia_khz: u32,
    pedida: Cell<u8>,
    perfil: Cell<Perfil>,
    ocupado: Cell<bool>,
}

/// Mientras viva, el motor está despierto y sus registros se pueden tocar.
pub struct Despierta<'a> {
    energia: &'a Energia,
    regs: &'a Mmio,
}

impl Drop for Despierta<'_> {
    fn drop(&mut self) {
        let n = self.energia.abiertos.get().saturating_sub(1);
        self.energia.abiertos.set(n);
        if n == 0 {
            self.energia.soltar(self.regs);
        }
    }
}

/// Un registro con máscara: los 16 bits altos dicen cuáles de los bajos cambian.
pub fn poner(bits: u32) -> u32 {
    bits << 16 | bits
}

pub fn quitar(bits: u32) -> u32 {
    bits << 16
}

fn iosf(regs: &Mmio, puerto: u32, orden: u32, direccion: u32, dato: u32) -> Result<u32, Fallo> {
    espera::bits("bus lateral libre", 5_000, IOSF_OCUPADO, 0, || regs.leer(IOSF_TIMBRE))?;
    regs.escribir(IOSF_DIRECCION, direccion);
    regs.escribir(IOSF_DATO, dato);
    // Aparato 0 del bus, los cuatro bytes, BAR 0.
    regs.escribir(IOSF_TIMBRE, orden << 16 | puerto << 8 | 0xf << 4 | IOSF_OCUPADO);
    espera::bits("respuesta del bus lateral", 10_000, IOSF_OCUPADO, 0, || regs.leer(IOSF_TIMBRE))?;
    Ok(regs.leer(IOSF_DATO))
}

fn punit_leer(regs: &Mmio, direccion: u32) -> Result<u32, Fallo> {
    iosf(regs, PUERTO_PUNIT, IOSF_LEER, direccion, 0)
}

fn punit_escribir(regs: &Mmio, direccion: u32, valor: u32) -> Result<(), Fallo> {
    iosf(regs, PUERTO_PUNIT, IOSF_ESCRIBIR, direccion, valor).map(|_| ())
}

/// Un reloj del CCK como divisor de `referencia_khz`.
fn reloj_cck(regs: &Mmio, registro: u32, referencia_khz: u32) -> Result<u32, Fallo> {
    let v = iosf(regs, PUERTO_CCK, IOSF_LEER, registro, 0)?;
    let divisor = (v & 0x1f) + 1;
    Ok((referencia_khz * 2 + divisor / 2) / divisor)
}

/// La referencia de las frecuencias de la gráfica en los Atom.
fn referencia_atom(regs: &Mmio) -> Result<u32, Fallo> {
    let fusible = iosf(regs, PUERTO_CCK, IOSF_LEER, CCK_FUSE, 0)? & 3;
    let hpll = [800_000u32, 1_600_000, 2_000_000, 2_400_000];
    let hpll = hpll.get(fusible as usize).copied().unwrap_or(800_000);
    let czclk = reloj_cck(regs, CCK_CZ_CLOCK, hpll)?;
    reloj_cck(regs, CCK_GPLL_CLOCK, czclk)
}

fn frecuencias_atom(regs: &Mmio, plataforma: Plataforma) -> Result<Frecuencias, Fallo> {
    if plataforma == Plataforma::Valleyview {
        let maxima = (iosf(regs, PUERTO_NC, IOSF_LEER, NC_GFX_FREQ_FUSE, 0)? >> 3 & 0xff).min(0xea) as u8;
        let minima = (punit_leer(regs, PUNIT_GPU_LFM)? & 0xff).max(0xc0) as u8;
        return Ok(Frecuencias { minima, eficiente: minima.midpoint(maxima), maxima });
    }
    // La máxima de Cherryview depende de cuántas unidades tiene encendidas:
    // se toma la menor de las tres que traen los fusibles.
    let v = punit_leer(regs, PUNIT_FMAX_FUSE)?;
    let maxima = [v >> 24 & 0xff, v >> 16 & 0xff, v >> 8 & 0xff].into_iter().filter(|&x| x != 0).min().unwrap_or(0) as u8;
    let eficiente = (punit_leer(regs, PUNIT_GPU_DUTYCYCLE)? >> 8 & 0xff) as u8;
    let minima = (punit_leer(regs, PUNIT_FMIN_FUSE)? >> 8 & 0xff) as u8;
    // Solo valen los números pares.
    Ok(Frecuencias { minima: minima & !1, eficiente: eficiente & !1, maxima: maxima & !1 })
}

impl Energia {
    pub fn abrir(chip: &Chip, regs: &Mmio, notas: &mut Vec<String>) -> Energia {
        let plataforma = chip.plataforma;
        let forzado = match plataforma {
            Plataforma::I965 | Plataforma::G4x | Plataforma::Ironlake => Forzado::Ninguno,
            Plataforma::SandyBridge => Forzado::Legado,
            Plataforma::IvyBridge => Forzado::Multihilo { ack: FORCEWAKE_MT_ACK },
            Plataforma::Haswell | Plataforma::Broadwell => Forzado::Multihilo { ack: FORCEWAKE_ACK_HSW },
            Plataforma::Valleyview | Plataforma::Cherryview => Forzado::Atom,
        };
        let mut e = Energia {
            plataforma,
            forzado,
            abiertos: Cell::new(0),
            frecuencias: None,
            referencia_khz: 0,
            pedida: Cell::new(0),
            perfil: Cell::new(Perfil::Automatico),
            ocupado: Cell::new(false),
        };
        e.reiniciar_forzado(regs);
        // Un Ivy Bridge puede no tener el forcewake de varios hilos.
        if plataforma == Plataforma::IvyBridge {
            let mt = match e.despertar(regs) {
                Ok(_d) => regs.gt_leer(ECOBUS) & FORCEWAKE_MT_ACTIVO != 0,
                Err(_) => false,
            };
            if !mt {
                e.forzado = Forzado::Legado;
                e.reiniciar_forzado(regs);
                notas.push(String::from("Ivy Bridge sin forcewake de varios hilos: se usa el de uno"));
            }
        }
        match e.leer_frecuencias(regs) {
            Ok((f, referencia)) => {
                e.frecuencias = f;
                e.referencia_khz = referencia;
            }
            Err(f) => notas.push(format!("FALLO al leer las frecuencias de la gráfica: {}", f)),
        }
        e
    }

    fn leer_frecuencias(&self, regs: &Mmio) -> Result<(Option<Frecuencias>, u32), Fallo> {
        let (f, referencia) = match self.plataforma {
            Plataforma::I965 | Plataforma::G4x | Plataforma::Ironlake => return Ok((None, 0)),
            Plataforma::Valleyview | Plataforma::Cherryview => {
                let referencia = referencia_atom(regs)?;
                (frecuencias_atom(regs, self.plataforma)?, referencia)
            }
            _ => {
                let v = regs.gt_leer(RP_STATE_CAP);
                let maxima = v as u8;
                let eficiente = (v >> 8) as u8;
                let minima = (v >> 16) as u8;
                (Frecuencias { minima, eficiente, maxima }, 0)
            }
        };
        if f.maxima == 0 || f.minima > f.maxima {
            return Err(Fallo::protocolo(format!("frecuencias imposibles: {:?}", f)));
        }
        let eficiente = f.eficiente.clamp(f.minima, f.maxima);
        Ok((Some(Frecuencias { eficiente, ..f }), referencia))
    }

    /// Los dominios que hay que despertar: el registro que se escribe y el que contesta.
    fn dominios(&self) -> &'static [(usize, usize)] {
        match self.forzado {
            Forzado::Ninguno => &[],
            Forzado::Legado => &[(FORCEWAKE, FORCEWAKE_ACK)],
            Forzado::Multihilo { ack } if ack == FORCEWAKE_ACK_HSW => &[(FORCEWAKE_MT, FORCEWAKE_ACK_HSW)],
            Forzado::Multihilo { .. } => &[(FORCEWAKE_MT, FORCEWAKE_MT_ACK)],
            Forzado::Atom => &[(FORCEWAKE_RENDER_VLV, FORCEWAKE_ACK_RENDER_VLV), (FORCEWAKE_MEDIA_VLV, FORCEWAKE_ACK_MEDIA_VLV)],
        }
    }

    fn reiniciar_forzado(&self, regs: &Mmio) {
        self.abiertos.set(0);
        for &(pide, _) in self.dominios() {
            regs.gt_escribir(pide, quitar(1));
        }
        if !self.dominios().is_empty() {
            let _ = regs.gt_leer(ECOBUS);
        }
    }

    /// Despierta el motor. Se pueden anidar.
    pub fn despertar<'a>(&'a self, regs: &'a Mmio) -> Result<Despierta<'a>, Fallo> {
        if self.abiertos.get() == 0 {
            for &(pide, ack) in self.dominios() {
                espera::bits("forcewake suelto", PLAZO_US, 1, 0, || regs.gt_leer(ack))?;
                regs.gt_escribir(pide, poner(1));
                let _ = regs.gt_leer(ECOBUS);
                if let Err(f) = espera::bits("forcewake tomado", PLAZO_US, 1, 1, || regs.gt_leer(ack)) {
                    self.soltar(regs);
                    return Err(f);
                }
            }
            if matches!(self.forzado, Forzado::Legado | Forzado::Multihilo { .. }) {
                espera::bits("hilos del motor despiertos", 5_000, 7, 0, || regs.gt_leer(ESTADO_HILOS))?;
            }
        }
        self.abiertos.set(self.abiertos.get().saturating_add(1));
        Ok(Despierta { energia: self, regs })
    }

    /// Como `despertar`, sin atarlo a un préstamo: se cierra con `dejar`.
    pub fn tomar(&self, regs: &Mmio) -> Result<(), Fallo> {
        core::mem::forget(self.despertar(regs)?);
        Ok(())
    }

    pub fn dejar(&self, regs: &Mmio) {
        drop(Despierta { energia: self, regs });
    }

    fn soltar(&self, regs: &Mmio) {
        for &(pide, _) in self.dominios() {
            regs.gt_escribir(pide, quitar(1));
        }
        if !self.dominios().is_empty() {
            let _ = regs.gt_leer(ECOBUS);
        }
    }

    /// Escribe un registro del motor con sitio en la cola de escrituras.
    pub fn escribir(&self, regs: &Mmio, reg: usize, valor: u32) {
        if matches!(self.forzado, Forzado::Legado | Forzado::Multihilo { .. } | Forzado::Atom)
            && !matches!(self.plataforma, Plataforma::Broadwell | Plataforma::Cherryview)
        {
            espera::hasta(10_000, || regs.gt_leer(GTFIFOCTL) & 0x7f > FIFO_RESERVADAS);
        }
        regs.gt_escribir(reg, valor);
    }

    /// Enciende RC6 y prepara las frecuencias. `motores`: el bloque de
    /// registros de cada uno.
    pub fn activar(&self, regs: &Mmio, motores: &[usize]) -> Result<(), Fallo> {
        if self.forzado == Forzado::Ninguno {
            return Ok(());
        }
        let d = self.despertar(regs)?;
        self.activar_rc6(regs, motores);
        self.activar_rps(regs)?;
        drop(d);
        self.ajustar(regs)
    }

    fn activar_rc6(&self, regs: &Mmio, motores: &[usize]) {
        let w = |r, v| self.escribir(regs, r, v);
        w(RC_CONTROL, 0);
        w(RC_STATE, 0);
        let reposo = |valor| {
            for &base in motores {
                self.escribir(regs, base + RING_MAX_IDLE, valor);
            }
        };
        let control = match self.plataforma {
            Plataforma::SandyBridge | Plataforma::IvyBridge | Plataforma::Haswell => {
                w(RC1_WAKE_RATE_LIMIT, 1000 << 16);
                w(RC6_WAKE_RATE_LIMIT, 40 << 16 | 30);
                w(RC6PP_WAKE_RATE_LIMIT, 30);
                w(RC_EVALUATION_INTERVAL, 125_000);
                w(RC_IDLE_HYSTERSIS, 25);
                reposo(10);
                w(RC_SLEEP, 0);
                w(RC1E_THRESHOLD, 1000);
                w(RC6_THRESHOLD, 50_000);
                w(RC6P_THRESHOLD, 150_000);
                w(RC6PP_THRESHOLD, 64_000);
                RC_RC6 | RC_EI_MODE_1 | RC_HW
            }
            Plataforma::Broadwell => {
                w(RC6_WAKE_RATE_LIMIT, 40 << 16);
                w(RC_EVALUATION_INTERVAL, 125_000);
                w(RC_IDLE_HYSTERSIS, 25);
                reposo(10);
                w(RC_SLEEP, 0);
                w(RC6_THRESHOLD, 625);
                RC_HW | RC_TO_MODE | RC_RC6
            }
            Plataforma::Valleyview => {
                w(RC6_WAKE_RATE_LIMIT, 0x0028_0000);
                w(RC_EVALUATION_INTERVAL, 125_000);
                w(RC_IDLE_HYSTERSIS, 25);
                reposo(10);
                w(RC6_THRESHOLD, 0x557);
                // Cuenta el tiempo despierto y dormido de dibujo y video.
                w(VLV_COUNTER_CONTROL, poner(1 << 15 | 1 << 5 | 1 << 4 | 1 << 1 | 1));
                RC_TO_MODE | RC_CTX_RST_PARALLEL
            }
            Plataforma::Cherryview => {
                w(RC6_WAKE_RATE_LIMIT, 40 << 16);
                w(RC_EVALUATION_INTERVAL, 125_000);
                w(RC_IDLE_HYSTERSIS, 25);
                reposo(10);
                w(RC_SLEEP, 0);
                w(RC6_THRESHOLD, 0x186);
                w(VLV_COUNTER_CONTROL, poner(1 << 15 | 1 << 1 | 1));
                RC_TO_MODE
            }
            Plataforma::I965 | Plataforma::G4x | Plataforma::Ironlake => return,
        };
        w(RC_CONTROL, control);
    }

    fn activar_rps(&self, regs: &Mmio) -> Result<(), Fallo> {
        let Some(f) = self.frecuencias else { return Ok(()) };
        let w = |r, v| self.escribir(regs, r, v);
        match self.plataforma {
            Plataforma::Valleyview | Plataforma::Cherryview => {
                let atom = self.plataforma == Plataforma::Valleyview;
                w(RP_DOWN_TIMEOUT, 1_000_000);
                w(RP_UP_THRESHOLD, 59_400);
                w(RP_DOWN_THRESHOLD, 245_000);
                w(RP_UP_EI, 66_000);
                w(RP_DOWN_EI, 350_000);
                w(RP_IDLE_HYSTERSIS, 10);
                w(
                    RP_CONTROL,
                    RP_MEDIA_HW_NORMAL
                        | RP_MEDIA_IS_GFX
                        | RP_ENABLE
                        | RP_UP_BUSY_AVG
                        | if atom { RP_MEDIA_TURBO | RP_DOWN_IDLE_CONT } else { RP_DOWN_IDLE_AVG },
                );
                // Reparto del presupuesto térmico entre procesador y gráfica.
                let reparto = if atom { 6 } else { 3 };
                punit_escribir(regs, PUNIT_TURBO_SOC_OVERRIDE, 1 | 1 << 1 | reparto << 2)?;
            }
            _ => {
                w(RP_DOWN_TIMEOUT, 50_000);
                w(RP_IDLE_HYSTERSIS, 10);
                w(
                    RP_CONTROL,
                    RP_MEDIA_TURBO | RP_MEDIA_HW_NORMAL | RP_MEDIA_IS_GFX | RP_ENABLE | RP_UP_BUSY_AVG | RP_DOWN_IDLE_AVG,
                );
                if self.plataforma == Plataforma::Broadwell {
                    w(RC_VIDEO_FREQ, u32::from(f.eficiente) << 24);
                }
            }
        }
        self.pedida.set(0);
        Ok(())
    }

    /// Apaga RC6 (antes de dormir la máquina o de soltar la gráfica).
    pub fn desactivar(&self, regs: &Mmio) {
        if self.forzado == Forzado::Ninguno {
            return;
        }
        if let Ok(_d) = self.despertar(regs) {
            self.escribir(regs, RC_CONTROL, 0);
            self.escribir(regs, RC_STATE, 0);
        }
    }

    /// Tras un sueño, lo que se perdió.
    pub fn reanudar(&self, regs: &Mmio, motores: &[usize]) -> Result<(), Fallo> {
        self.reiniciar_forzado(regs);
        self.activar(regs, motores)
    }

    pub fn fijar_perfil(&self, regs: &Mmio, perfil: Perfil) -> Result<(), Fallo> {
        if self.frecuencias.is_none() {
            return Err(Fallo::no_soportado("elegir la frecuencia de esta gráfica"));
        }
        self.perfil.set(perfil);
        self.ajustar(regs)
    }

    /// Avisa si hay trabajo en los motores: en «automático» el reloj sube con él
    /// y baja al acabar.
    pub fn trabajando(&self, regs: &Mmio, si: bool) {
        if self.ocupado.replace(si) != si {
            let _ = self.ajustar(regs);
        }
    }

    fn ajustar(&self, regs: &Mmio) -> Result<(), Fallo> {
        let Some(f) = self.frecuencias else { return Ok(()) };
        let quiero = match self.perfil.get() {
            Perfil::Rendimiento => f.maxima,
            // El turbo mientras haya trabajo.
            Perfil::Automatico if self.ocupado.get() => f.maxima,
            Perfil::Ahorro if self.ocupado.get() => f.eficiente,
            Perfil::Automatico | Perfil::Ahorro => f.minima,
        };
        if quiero == self.pedida.get() {
            return Ok(());
        }
        let _d = self.despertar(regs)?;
        match self.plataforma {
            Plataforma::Valleyview | Plataforma::Cherryview => punit_escribir(regs, PUNIT_GPU_FREQ_REQ, u32::from(quiero))?,
            Plataforma::Haswell | Plataforma::Broadwell => self.escribir(regs, RPNSWREQ, u32::from(quiero) << 24),
            _ => self.escribir(regs, RPNSWREQ, u32::from(quiero) << 25),
        }
        self.pedida.set(quiero);
        Ok(())
    }

    fn mhz(&self, v: u8) -> u32 {
        let v = u64::from(v);
        let r = u64::from(self.referencia_khz);
        let mhz = match self.plataforma {
            Plataforma::Valleyview => r.saturating_mul(v.saturating_sub(0xb7)) / 1000,
            Plataforma::Cherryview => r.saturating_mul(v) / 4000,
            _ => v * 50,
        };
        mhz.min(u64::from(u32::MAX)) as u32
    }

    /// El reloj que se pidió, en kHz.
    pub fn reloj_khz(&self) -> Option<u32> {
        self.frecuencias.map(|_| self.mhz(self.pedida.get()).saturating_mul(1000))
    }

    pub fn describir(&self) -> String {
        let fuerza = match self.forzado {
            Forzado::Ninguno => "sin forcewake",
            Forzado::Legado => "forcewake de un hilo",
            Forzado::Multihilo { .. } => "forcewake de varios hilos",
            Forzado::Atom => "forcewake de dibujo y video",
        };
        match self.frecuencias {
            Some(f) => format!(
                "energía: {}; reloj de {} a {} MHz (eficiente {}), pedido {} MHz, perfil {:?}",
                fuerza,
                self.mhz(f.minima),
                self.mhz(f.maxima),
                self.mhz(f.eficiente),
                self.mhz(self.pedida.get()),
                self.perfil.get()
            ),
            None => format!("energía: {}; la frecuencia la pone la placa", fuerza),
        }
    }
}
