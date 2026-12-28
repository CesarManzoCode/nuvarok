//! El panel de la máquina (LVDS o eDP): su secuencia de encendido y su luz.

use controlador::{Fallo, espera};
use intel_pantalla::vbt::Panel;

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;

const PPS_GMCH: usize = 0x6_1200;
const PPS_PCH: usize = 0xc_7200;
const PP_ESTADO: usize = 0x00;
const PP_CONTROL: usize = 0x04;
const PP_AL_ENCENDER: usize = 0x08;
const PP_AL_APAGAR: usize = 0x0c;
const PP_DIVISOR: usize = 0x10;

const ENCENDIDO: u32 = 1 << 31;
const SECUENCIA: u32 = 3 << 28;
const ABRIR: u32 = 0xabcd << 16;
const FORZAR_VDD: u32 = 1 << 3;
const LUZ: u32 = 1 << 2;
const ENERGIA: u32 = 1 << 0;

const BLC_CPU_CTL2: usize = 0x4_8250;
const BLC_CPU_CTL: usize = 0x4_8254;
const BLC_PCH_CTL1: usize = 0xc_8250;
const BLC_PCH_CTL2: usize = 0xc_8254;
const BLC_CTL2: usize = 0x6_1250;
const BLC_CTL: usize = 0x6_1254;
const BLM_ENCENDIDO: u32 = 1 << 31;
const BLM_PCH_PERMITE: u32 = 1 << 30;

/// Los tiempos de la secuencia, en unidades de 100 µs.
#[derive(Clone, Copy, Debug)]
pub struct Tiempos {
    pub subida: u64,
    pub luz_tras_subir: u64,
    pub apagar_tras_luz: u64,
    pub bajada: u64,
    pub ciclo: u64,
}

pub struct PanelFijo {
    /// Registro base de la secuencia de encendido.
    pps: usize,
    pub tiempos: Tiempos,
    activo_bajo: bool,
    /// Qué generador de PWM, en Valleyview y Cherryview es la tubería.
    canal: usize,
    /// El brillo pedido, de 0 a 65535.
    brillo: u16,
    minimo: u16,
}

impl PanelFijo {
    /// `tuberia`: la que lo maneja (solo importa en Valleyview y Cherryview,
    /// donde cada tubería tiene su secuencia y su PWM).
    pub fn nuevo(chip: &Chip, regs: &Mmio, vbt: Option<&Panel>, tuberia: usize) -> PanelFijo {
        let pps = match chip.arquitectura() {
            Arquitectura::Gmch if chip.atom() => PPS_GMCH + 0x100 * tuberia.min(1),
            Arquitectura::Gmch => PPS_GMCH,
            _ => PPS_PCH,
        };
        let al_encender = regs.leer(pps + PP_AL_ENCENDER);
        let al_apagar = regs.leer(pps + PP_AL_APAGAR);
        let divisor = regs.leer(pps + PP_DIVISOR);
        let edp = vbt.and_then(|p| p.edp);
        // Vale lo mayor entre lo que dejó el firmware y lo que pide el VBT; sin
        // ninguno, los tiempos más largos de la norma de eDP.
        let mayor = |registro: u32, tabla: Option<u16>, norma: u64| {
            let v = u64::from(registro).max(u64::from(tabla.unwrap_or(0)));
            if v == 0 { norma } else { v }
        };
        let tiempos = Tiempos {
            subida: mayor(al_encender >> 16 & 0x1fff, edp.map(|e| e.t1_t3), 2100),
            luz_tras_subir: mayor(al_encender & 0x1fff, edp.map(|e| e.t8), 500),
            apagar_tras_luz: mayor(al_apagar & 0x1fff, edp.map(|e| e.t9), 500),
            bajada: mayor(al_apagar >> 16 & 0x1fff, edp.map(|e| e.t10), 500),
            // El divisor lo trae en décimas de segundo más uno.
            ciclo: mayor((divisor & 0x1f).saturating_sub(1) * 1000, edp.map(|e| e.t11_t12), 6000),
        };
        let luz = vbt.and_then(|p| p.luz);
        PanelFijo {
            pps,
            tiempos,
            activo_bajo: luz.is_some_and(|l| l.activo_bajo),
            canal: if chip.atom() { tuberia.min(1) } else { 0 },
            brillo: u16::MAX,
            minimo: luz.map_or(0, |l| u16::from(l.minimo) * 257),
        }
    }

    fn control(&self, regs: &Mmio, quitar: u32, poner: u32) {
        let v = regs.leer(self.pps + PP_CONTROL) & !(0xffff << 16) & !quitar;
        regs.escribir(self.pps + PP_CONTROL, v | poner | ABRIR);
        regs.asentar(self.pps + PP_CONTROL);
    }

    pub fn encendido(&self, regs: &Mmio) -> bool {
        regs.leer(self.pps + PP_ESTADO) & ENCENDIDO != 0
    }

    /// Alimenta la lógica del panel para hablar con él por AUX estando apagado.
    /// Da `true` si la encendió y hay que llamar a `soltar_vdd`.
    pub fn forzar_vdd(&self, regs: &Mmio) -> bool {
        if self.encendido(regs) || regs.leer(self.pps + PP_CONTROL) & FORZAR_VDD != 0 {
            return false;
        }
        self.control(regs, 0, FORZAR_VDD);
        espera::pausa_us(self.tiempos.subida * 100);
        true
    }

    pub fn soltar_vdd(&self, regs: &Mmio) {
        self.control(regs, FORZAR_VDD, 0);
    }

    /// La tubería cuyo secuenciador maneja este panel, en los Atom.
    pub fn tuberia(&self) -> usize {
        self.canal
    }

    /// Da corriente al panel y espera a que termine su secuencia.
    pub fn encender(&self, regs: &Mmio) -> Result<(), Fallo> {
        if self.encendido(regs) {
            return Ok(());
        }
        self.control(regs, 0, ENERGIA);
        let plazo = (self.tiempos.subida + self.tiempos.ciclo).saturating_mul(100) + 1_000_000;
        espera::bits("que el panel se encienda (PP_STATUS)", plazo, ENCENDIDO | SECUENCIA, ENCENDIDO, || {
            regs.leer(self.pps + PP_ESTADO)
        })?;
        self.control(regs, FORZAR_VDD, 0);
        Ok(())
    }

    pub fn apagar(&self, chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
        self.apagar_luz(chip, regs);
        self.control(regs, ENERGIA | FORZAR_VDD, 0);
        let plazo = self.tiempos.bajada.saturating_mul(100) + 1_000_000;
        espera::bits("que el panel se apague (PP_STATUS)", plazo, ENCENDIDO | SECUENCIA, 0, || {
            regs.leer(self.pps + PP_ESTADO)
        })?;
        // Antes de volver a encenderlo tiene que pasar su ciclo entero.
        espera::pausa_us(self.tiempos.ciclo.saturating_mul(100));
        Ok(())
    }

    pub fn encender_luz(&self, chip: &Chip, regs: &Mmio) {
        espera::pausa_us(self.tiempos.luz_tras_subir * 100);
        match chip.arquitectura() {
            Arquitectura::Pch => {
                regs.cambiar(BLC_CPU_CTL2, 0, BLM_ENCENDIDO);
                regs.cambiar(BLC_PCH_CTL1, 0, BLM_ENCENDIDO | BLM_PCH_PERMITE);
            }
            Arquitectura::Ddi => regs.cambiar(BLC_PCH_CTL1, 0, BLM_ENCENDIDO),
            Arquitectura::Gmch => regs.cambiar(BLC_CTL2 + 0x100 * self.canal, 0, BLM_ENCENDIDO),
        }
        self.escribir_brillo(chip, regs);
        self.control(regs, 0, LUZ);
    }

    pub fn apagar_luz(&self, chip: &Chip, regs: &Mmio) {
        self.control(regs, LUZ, 0);
        espera::pausa_us(self.tiempos.apagar_tras_luz * 100);
        match chip.arquitectura() {
            Arquitectura::Pch => {
                regs.cambiar(BLC_CPU_CTL2, BLM_ENCENDIDO, 0);
                regs.cambiar(BLC_PCH_CTL1, BLM_ENCENDIDO, 0);
            }
            Arquitectura::Ddi => regs.cambiar(BLC_PCH_CTL1, BLM_ENCENDIDO, 0),
            Arquitectura::Gmch => regs.cambiar(BLC_CTL2 + 0x100 * self.canal, BLM_ENCENDIDO, 0),
        }
    }

    /// El registro del ciclo de trabajo y el periodo del PWM.
    fn pwm(&self, chip: &Chip, regs: &Mmio) -> (usize, u32) {
        match chip.arquitectura() {
            Arquitectura::Pch => (BLC_CPU_CTL, regs.leer(BLC_PCH_CTL2) >> 16),
            Arquitectura::Ddi => (BLC_PCH_CTL2, regs.leer(BLC_PCH_CTL2) >> 16),
            Arquitectura::Gmch => {
                let ctl = BLC_CTL + 0x100 * self.canal;
                // El bit 16 no es parte del periodo.
                (ctl, regs.leer(ctl) >> 16 & 0xfffe)
            }
        }
    }

    fn escribir_brillo(&self, chip: &Chip, regs: &Mmio) {
        let (registro, periodo) = self.pwm(chip, regs);
        if periodo == 0 {
            return;
        }
        let parte = u64::from(self.brillo.max(self.minimo));
        let mut ciclo = (parte * u64::from(periodo) / u64::from(u16::MAX)) as u32;
        if self.activo_bajo {
            ciclo = periodo.saturating_sub(ciclo);
        }
        regs.cambiar(registro, 0xffff, ciclo.min(0xffff));
    }

    /// El brillo que sale ahora, de 0 a 65535.
    pub fn leer_brillo(&self, chip: &Chip, regs: &Mmio) -> Result<u16, Fallo> {
        let (registro, periodo) = self.pwm(chip, regs);
        if periodo == 0 {
            return Err(Fallo::no_soportado("el brillo: el firmware no dejó programado el PWM de la luz"));
        }
        let mut ciclo = (regs.leer(registro) & 0xffff).min(periodo);
        if self.activo_bajo {
            ciclo = periodo - ciclo;
        }
        Ok((u64::from(ciclo) * u64::from(u16::MAX) / u64::from(periodo)) as u16)
    }

    pub fn fijar_brillo(&mut self, chip: &Chip, regs: &Mmio, brillo: u16) -> Result<(), Fallo> {
        if self.pwm(chip, regs).1 == 0 {
            return Err(Fallo::no_soportado("el brillo: el firmware no dejó programado el PWM de la luz"));
        }
        self.brillo = brillo;
        self.escribir_brillo(chip, regs);
        Ok(())
    }

    /// Lo que el panel pierde al dormir: los tiempos de su secuencia.
    pub fn reanudar(&self, chip: &Chip, regs: &Mmio) {
        if chip.plataforma >= Plataforma::Ironlake && chip.arquitectura() != Arquitectura::Gmch {
            let t = &self.tiempos;
            regs.cambiar(self.pps + PP_AL_ENCENDER, 0x1fff_1fff, (t.subida as u32) << 16 | t.luz_tras_subir as u32);
            regs.cambiar(self.pps + PP_AL_APAGAR, 0x1fff_1fff, (t.bajada as u32) << 16 | t.apagar_tras_luz as u32);
        }
    }
}
