//! La inmunidad al ruido adaptativa del AR5212: según las detecciones falsas
//! por segundo de escucha se endurece o se ablanda la detección (I-096).

use crate::chip::{Chip, Gen, SREV_2414, SREV_5213A};
use crate::regs as r;

const PERIODO_MS: u32 = 100;
const OFDM_ALTO: u32 = 500;
const OFDM_BAJO: u32 = 200;
const CCK_ALTO: u32 = 200;
const CCK_BAJO: u32 = 100;
/// Señal de las balizas, en dB sobre el ruido.
const SENAL_ALTA: u8 = 40;
const SENAL_BAJA: u8 = 7;
const PASOS_MAXIMO: u8 = 2;
/// Tope de los contadores del chip: se cargan para avisar al llegar.
const CONTADOR_TOPE: u32 = 0x00c0_0000;
const ERROR_OFDM_TIMING: u8 = 17;
const ERROR_CCK_TIMING: u8 = 25;

#[derive(Default)]
pub struct Ani {
    activo: bool,
    con_contadores: bool,
    espuria_maxima: u8,
    ruido: u8,
    espuria: u8,
    paso: u8,
    ofdm_debil: bool,
    ofdm_errores: u32,
    cck_errores: u32,
    /// Milisegundos de escucha del periodo en curso.
    escucha: u32,
}

impl Ani {
    /// Tras cada reinicio del chip.
    pub fn iniciar(&mut self, chip: &mut Chip) {
        *self = Ani::default();
        if chip.ver != Gen::Ar5212 {
            return;
        }
        self.activo = true;
        self.con_contadores = chip.srev >= SREV_5213A;
        self.espuria_maxima = if chip.srev < SREV_2414 { 7 } else { 2 };
        self.fijar_ruido(chip, 0);
        self.fijar_espuria(chip, 0);
        self.fijar_paso(chip, 0);
        self.fijar_ofdm_debil(chip, true);
        chip.r.fijar_campo(r::PHY_CCK_CROSSCORR, r::PHY_CCK_CROSSCORR_WEAK_SIG_THR, 8);
        if self.con_contadores {
            chip.r.escribir(r::PHYERR_CNT1, CONTADOR_TOPE - OFDM_ALTO);
            chip.r.escribir(r::PHYERR_CNT2, CONTADOR_TOPE - CCK_ALTO);
            chip.r.escribir(r::PHYERR_CNT1_MASK, r::PHY_ERR_FIL_OFDM);
            chip.r.escribir(r::PHYERR_CNT2_MASK, r::PHY_ERR_FIL_CCK);
            chip.r.escribir(r::OFDM_FIL_CNT, 0);
            chip.r.escribir(r::CCK_FIL_CNT, 0);
        }
        // Los ciclos anteriores no cuentan.
        self.tiempo_de_escucha(chip);
    }

    /// Si sin contadores hay que pedir al filtro las detecciones falsas.
    pub fn necesita_errores(&self) -> bool {
        self.activo && !self.con_contadores
    }

    /// Un error físico visto en la cola de recepción.
    pub fn error_fisico(&mut self, codigo: u8) {
        if !self.necesita_errores() {
            return;
        }
        match codigo {
            ERROR_OFDM_TIMING => self.ofdm_errores = self.ofdm_errores.saturating_add(1),
            ERROR_CCK_TIMING => self.cck_errores = self.cck_errores.saturating_add(1),
            _ => {}
        }
    }

    fn tiempo_de_escucha(&mut self, chip: &mut Chip) -> u32 {
        chip.r.escribir(r::AR_MIBC, r::AR_MIBC_FMC);
        let ciclos = chip.r.leer(r::AR_CCCNT);
        let rx = chip.r.leer(r::AR_RFCNT);
        let tx = chip.r.leer(r::AR_TFCNT);
        for reg in [r::AR_CCCNT, r::AR_RFCNT, r::AR_RCCNT, r::AR_TFCNT] {
            chip.r.escribir(reg, 0);
        }
        chip.r.escribir(r::AR_MIBC, 0);
        ciclos.saturating_sub(rx).saturating_sub(tx) / chip.reloj.max(1).saturating_mul(1000)
    }

    /// Suma lo contado por el chip y vuelve a armar los contadores.
    fn recoger_contadores(&mut self, chip: &mut Chip) {
        if !self.con_contadores {
            return;
        }
        for (reg, alto, total) in [
            (r::PHYERR_CNT1, OFDM_ALTO, &mut self.ofdm_errores),
            (r::PHYERR_CNT2, CCK_ALTO, &mut self.cck_errores),
        ] {
            let v = chip.r.leer(reg);
            chip.r.escribir(reg, CONTADOR_TOPE - alto);
            // Lo que pasó desde que se armó en `CONTADOR_TOPE - alto`.
            *total = total.saturating_add(v.saturating_sub(CONTADOR_TOPE - alto));
        }
    }

    /// Atiende la causa MIB.
    pub fn aviso_mib(&mut self, chip: &mut Chip, senal: Option<u8>, punto: bool) {
        if !self.activo || !self.con_contadores {
            return;
        }
        chip.r.escribir(r::OFDM_FIL_CNT, 0);
        chip.r.escribir(r::CCK_FIL_CNT, 0);
        self.recoger_contadores(chip);
        if self.ofdm_errores > OFDM_ALTO || self.cck_errores > CCK_ALTO {
            self.sondear(chip, senal, punto);
        }
    }

    /// Cada cierto tiempo. `senal` es la media de las balizas del punto.
    pub fn sondear(&mut self, chip: &mut Chip, senal: Option<u8>, punto: bool) {
        if !self.activo {
            return;
        }
        let ms = self.tiempo_de_escucha(chip);
        self.escucha = self.escucha.saturating_add(ms);
        self.recoger_contadores(chip);
        let alto = |porsegundo: u32| self.escucha.saturating_mul(porsegundo) / 1000;
        let (ofdm_alto, cck_alto) = (alto(OFDM_ALTO), alto(CCK_ALTO));
        let (ofdm_bajo, cck_bajo) = (alto(OFDM_BAJO), alto(CCK_BAJO));
        // Sin balizas que medir se trata como señal alta.
        let senal = senal.unwrap_or(u8::MAX);
        if self.ofdm_errores > ofdm_alto || self.cck_errores > cck_alto {
            let por_ofdm = self.ofdm_errores > ofdm_alto;
            self.endurecer(chip, por_ofdm, senal, punto);
        } else if self.escucha > 5 * PERIODO_MS {
            if self.ofdm_errores <= ofdm_bajo && self.cck_errores <= cck_bajo {
                self.ablandar(chip, senal, punto);
            }
        } else {
            return;
        }
        self.ofdm_errores = 0;
        self.cck_errores = 0;
        self.escucha = 0;
    }

    fn endurecer(&mut self, chip: &mut Chip, por_ofdm: bool, senal: u8, punto: bool) {
        if self.ruido < 1 {
            self.fijar_ruido(chip, self.ruido + 1);
        } else if por_ofdm && self.espuria < self.espuria_maxima {
            self.fijar_espuria(chip, self.espuria + 1);
        } else if punto {
            if self.paso < PASOS_MAXIMO {
                self.fijar_paso(chip, self.paso + 1);
            }
        } else if senal > SENAL_ALTA {
            if por_ofdm && self.ofdm_debil {
                self.fijar_ofdm_debil(chip, false);
                self.fijar_espuria(chip, 0);
            } else if self.paso < PASOS_MAXIMO {
                self.fijar_paso(chip, self.paso + 1);
            }
        } else if senal > SENAL_BAJA {
            if por_ofdm && !self.ofdm_debil {
                self.fijar_ofdm_debil(chip, true);
            }
            if self.paso < PASOS_MAXIMO {
                self.fijar_paso(chip, self.paso + 1);
            }
        } else if chip.banda_base.canal < 3000 {
            if por_ofdm && self.ofdm_debil {
                self.fijar_ofdm_debil(chip, false);
            }
            if self.paso > 0 {
                self.fijar_paso(chip, 0);
            }
        }
    }

    fn ablandar(&mut self, chip: &mut Chip, senal: u8, punto: bool) {
        if punto {
            if self.paso > 0 {
                return self.fijar_paso(chip, self.paso - 1);
            }
        } else if senal <= SENAL_ALTA {
            if senal > SENAL_BAJA && !self.ofdm_debil {
                return self.fijar_ofdm_debil(chip, true);
            }
            if self.paso > 0 {
                return self.fijar_paso(chip, self.paso - 1);
            }
        }
        if self.espuria > 0 {
            self.fijar_espuria(chip, self.espuria - 1);
        } else if self.ruido > 0 {
            self.fijar_ruido(chip, self.ruido - 1);
        }
    }

    fn fijar_ruido(&mut self, chip: &mut Chip, nivel: u8) {
        self.ruido = nivel.min(1);
        let i = usize::from(self.ruido);
        // Valores negativos en los campos, en complemento a dos.
        chip.r.fijar_campo(r::PHY_DESIRED_SIZE, r::PHY_DESIRED_SIZE_TOT, [-55i32, -62][i] as u32);
        chip.r.fijar_campo(r::PHY_AGCCOARSE, r::PHY_AGCCOARSE_LO, [-64i32, -70][i] as u32);
        chip.r.fijar_campo(r::PHY_AGCCOARSE, r::PHY_AGCCOARSE_HI, [-14i32, -12][i] as u32);
        chip.r.fijar_campo(r::PHY_SIG, r::PHY_SIG_FIRPWR, [-78i32, -80][i] as u32);
    }

    fn fijar_espuria(&mut self, chip: &mut Chip, nivel: u8) {
        self.espuria = nivel.min(self.espuria_maxima);
        let v = 2 * (u32::from(self.espuria) + 1);
        chip.r.fijar_campo(r::PHY_OFDM_SELFCORR, r::PHY_OFDM_SELFCORR_CYPWR_THR1, v);
    }

    fn fijar_paso(&mut self, chip: &mut Chip, nivel: u8) {
        self.paso = nivel.min(PASOS_MAXIMO);
        chip.r.fijar_campo(r::PHY_SIG, r::PHY_SIG_FIRSTEP, 4 * u32::from(self.paso));
    }

    fn fijar_ofdm_debil(&mut self, chip: &mut Chip, si: bool) {
        self.ofdm_debil = si;
        let i = usize::from(si);
        let bajo = r::PHY_WEAK_OFDM_LOW_THR;
        let alto = r::PHY_WEAK_OFDM_HIGH_THR;
        chip.r.fijar_campo(bajo, r::PHY_WEAK_OFDM_LOW_THR_M1, [127, 50][i]);
        chip.r.fijar_campo(bajo, r::PHY_WEAK_OFDM_LOW_THR_M2, [127, 40][i]);
        chip.r.fijar_campo(alto, r::PHY_WEAK_OFDM_HIGH_THR_M1, [127, 0x4d][i]);
        chip.r.fijar_campo(alto, r::PHY_WEAK_OFDM_HIGH_THR_M2, [127, 0x40][i]);
        chip.r.fijar_campo(alto, r::PHY_WEAK_OFDM_HIGH_THR_M2_COUNT, [31, 16][i]);
        chip.r.fijar_campo(bajo, r::PHY_WEAK_OFDM_LOW_THR_M2_COUNT, [63, 48][i]);
        if si {
            chip.r.poner(bajo, r::PHY_WEAK_OFDM_LOW_THR_SELFCOR_EN);
        } else {
            chip.r.quitar(bajo, r::PHY_WEAK_OFDM_LOW_THR_SELFCOR_EN);
        }
    }
}
