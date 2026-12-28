//! La defensa contra interferencias: cuenta los errores de la banda base por
//! segundo de escucha y sube o baja la inmunidad de OFDM y de CCK.

use super::regs::{p2, p3, r};
use super::{Ath9, ModoMac};

/// Cada nivel de OFDM: (inmunidad a espurios, paso de la detección, detección de
/// señal débil).
const OFDM: [(u8, u8, bool); 10] = [
    (0, 0, true),
    (1, 1, true),
    (2, 2, true),
    (3, 2, true),
    (4, 3, true),
    (5, 4, true),
    (6, 5, true),
    (7, 6, true),
    (7, 7, true),
    (7, 8, false),
];
/// Cada nivel de CCK: (paso de la detección, combinación de antenas).
const CCK: [(u8, bool); 9] = [
    (0, true),
    (1, true),
    (2, true),
    (3, true),
    (4, false),
    (5, false),
    (6, false),
    (7, false),
    (8, false),
];
const OFDM_NORMAL: usize = 3;
const CCK_NORMAL: usize = 2;
const ESPURIOS_NORMAL: u8 = 3;
const PASO_NORMAL: u8 = 2;
const RSSI_ALTO: u8 = 40;
const RSSI_BAJO: u8 = 7;
/// Milisegundos de escucha antes de decidir.
const PERIODO_MS: u32 = 300;
const CADA_MS: u64 = 1_000;

#[derive(Clone, Copy, Default)]
struct DeTablas {
    sfcorr: u32,
    sfcorr_baja: u32,
    sfcorr_ext: u32,
    paso: u32,
    paso_bajo: u32,
    ciclo: u32,
    ciclo_ext: u32,
}

pub struct Estado {
    ofdm: usize,
    cck: usize,
    turno_ofdm: bool,
    espurios: u8,
    paso: u8,
    debil: bool,
    mrc: bool,
    escuchado_ms: u32,
    tablas: DeTablas,
    ultima_ms: u64,
    /// RSSI medio de las balizas del punto al que se está unido (lo pone quien
    /// recibe; 0 si no se sabe).
    pub rssi_baliza: u8,
}

impl Default for Estado {
    fn default() -> Estado {
        Estado {
            ofdm: OFDM_NORMAL,
            cck: CCK_NORMAL,
            turno_ofdm: true,
            espurios: ESPURIOS_NORMAL,
            paso: PASO_NORMAL,
            debil: true,
            mrc: true,
            escuchado_ms: 0,
            tablas: DeTablas::default(),
            ultima_ms: 0,
            rssi_baliza: 0,
        }
    }
}

impl Ath9 {
    /// Tras un reinicio: guarda lo que dejaron las tablas y repone los niveles.
    pub(crate) fn ani_leer_base(&mut self) {
        let t = if self.v.es_9003() {
            DeTablas {
                sfcorr: self.r.leer(p3::AR_PHY_SFCORR),
                sfcorr_baja: self.r.leer(p3::AR_PHY_SFCORR_LOW),
                sfcorr_ext: self.r.leer(p3::AR_PHY_SFCORR_EXT),
                paso: self.r.campo(p3::AR_PHY_FIND_SIG, p3::AR_PHY_FIND_SIG_FIRSTEP),
                paso_bajo: self.r.campo(p3::AR_PHY_FIND_SIG_LOW, p3::AR_PHY_FIND_SIG_LOW_FIRSTEP_LOW),
                ciclo: self.r.campo(p3::AR_PHY_TIMING5, p3::AR_PHY_TIMING5_CYCPWR_THR1),
                ciclo_ext: self.r.campo(p3::AR_PHY_EXT_CCA, p3::AR_PHY_EXT_CYCPWR_THR1),
            }
        } else {
            DeTablas {
                sfcorr: self.r.leer(p2::AR_PHY_SFCORR),
                sfcorr_baja: self.r.leer(p2::AR_PHY_SFCORR_LOW),
                sfcorr_ext: self.r.leer(p2::AR_PHY_SFCORR_EXT),
                ..DeTablas::default()
            }
        };
        self.ani.tablas = t;
        self.ani.espurios = ESPURIOS_NORMAL;
        self.ani.paso = PASO_NORMAL;
        self.ani.debil = true;
        self.ani.mrc = self.v.es_9003();
        // Como punto de acceso se parte siempre de lo normal.
        let (ofdm, cck) = if self.modo == ModoMac::Estacion {
            (self.ani.ofdm.max(OFDM_NORMAL), self.ani.cck.max(CCK_NORMAL))
        } else {
            (OFDM_NORMAL, CCK_NORMAL)
        };
        self.nivel_ofdm(ofdm);
        self.nivel_cck(cck);
        self.ani_contar_de_nuevo();
        self.contadores_mib(true);
    }

    fn contadores_mib(&mut self, activos: bool) {
        self.r.escribir(r::AR_FILT_OFDM, 0);
        self.r.escribir(r::AR_FILT_CCK, 0);
        let control = if activos { 0 } else { r::AR_MIBC_FMC };
        self.r.escribir(r::AR_MIBC, control);
    }

    fn ani_contar_de_nuevo(&mut self) {
        self.ani.escuchado_ms = 0;
        self.r.escribir(r::AR_PHY_ERR_1, 0);
        self.r.escribir(r::AR_PHY_ERR_2, 0);
        self.r.escribir(r::AR_PHY_ERR_MASK_1, r::AR_PHY_ERR_OFDM_TIMING);
        self.r.escribir(r::AR_PHY_ERR_MASK_2, r::AR_PHY_ERR_CCK_TIMING);
    }

    fn nivel_ofdm(&mut self, nivel: usize) {
        let nivel = nivel.min(OFDM.len() - 1);
        self.ani.ofdm = nivel;
        let (espurios, paso, mut debil) = OFDM[nivel];
        let paso_cck = CCK[self.ani.cck.min(CCK.len() - 1)].0;
        if self.ani.espurios != espurios {
            self.inmunidad_espurios(espurios);
        }
        if self.ani.paso != paso && paso >= paso_cck {
            self.paso_de_deteccion(paso);
        }
        let estacion = self.modo == ModoMac::Estacion;
        if estacion && self.ani.rssi_baliza <= RSSI_ALTO || self.v.es_9003() && !estacion {
            debil = true;
        } else if !self.v.es_9003() && nivel >= 8 {
            debil = false;
        }
        if self.ani.debil != debil {
            self.senal_debil(debil);
        }
    }

    fn nivel_cck(&mut self, mut nivel: usize) {
        nivel = nivel.min(CCK.len() - 1);
        let tope_lejos = CCK.len() - 3;
        if self.modo == ModoMac::Estacion && self.ani.rssi_baliza <= RSSI_BAJO {
            nivel = nivel.min(tope_lejos);
        }
        self.ani.cck = nivel;
        let (paso, mrc) = CCK[nivel];
        if self.ani.paso != paso && paso >= OFDM[self.ani.ofdm.min(OFDM.len() - 1)].1 {
            self.paso_de_deteccion(paso);
        }
        if !self.v.es_9003() || self.v.es_9485() || self.v.es_9565() || self.ani.mrc == mrc {
            return;
        }
        if self.caps.rx != 1 {
            self.r.fijar_campo(p3::AR_PHY_MRC_CCK_CTRL, p3::AR_PHY_MRC_CCK_ENABLE, u32::from(mrc));
            self.r.fijar_campo(p3::AR_PHY_MRC_CCK_CTRL, p3::AR_PHY_MRC_CCK_MUX_REG, u32::from(mrc));
        }
        self.ani.mrc = mrc;
    }

    fn inmunidad_espurios(&mut self, nivel: u8) {
        if self.v.es_9003() {
            const TABLA: [i32; 8] = [-6, -4, -2, 0, 2, 4, 6, 8];
            let delta = TABLA[usize::from(nivel.min(7))] - TABLA[usize::from(ESPURIOS_NORMAL)];
            let poner = |base: u32| (base as i32 + delta).clamp(0, 22) as u32;
            let (a, b) = (poner(self.ani.tablas.ciclo), poner(self.ani.tablas.ciclo_ext));
            self.r.fijar_campo(p3::AR_PHY_TIMING5, p3::AR_PHY_TIMING5_CYCPWR_THR1, a);
            self.r.fijar_campo(p3::AR_PHY_EXT_CCA, p3::AR_PHY_EXT_CYCPWR_THR1, b);
        } else {
            let v = (u32::from(nivel) + 1) * 2;
            self.r.fijar_campo(p2::AR_PHY_TIMING5, p2::AR_PHY_TIMING5_CYCPWR_THR1, v);
            self.r.fijar_campo(p2::AR_PHY_EXT_CCA, p2::AR_PHY_EXT_TIMING5_CYCPWR_THR1, v - 1);
        }
        self.ani.espurios = nivel;
    }

    fn paso_de_deteccion(&mut self, nivel: u8) {
        if self.v.es_9003() {
            const TABLA: [i32; 9] = [-4, -2, 0, 2, 4, 6, 8, 10, 12];
            let delta = TABLA[usize::from(nivel.min(8))] - TABLA[usize::from(PASO_NORMAL)];
            let poner = |base: u32| (base as i32 + delta).clamp(0, 20) as u32;
            let (a, b) = (poner(self.ani.tablas.paso), poner(self.ani.tablas.paso_bajo));
            self.r.fijar_campo(p3::AR_PHY_FIND_SIG, p3::AR_PHY_FIND_SIG_FIRSTEP, a);
            self.r.fijar_campo(p3::AR_PHY_FIND_SIG_LOW, p3::AR_PHY_FIND_SIG_LOW_FIRSTEP_LOW, b);
        } else {
            let v = u32::from(nivel) * 2;
            self.r.fijar_campo(p2::AR_PHY_FIND_SIG, p2::AR_PHY_FIND_SIG_FIRSTEP, v);
            self.r.fijar_campo(p2::AR_PHY_FIND_SIG_LOW, p2::AR_PHY_FIND_SIG_FIRSTEP_LOW, v);
        }
        self.ani.paso = nivel;
    }

    /// Detección de OFDM con señal débil: apagarla sube los umbrales al máximo.
    fn senal_debil(&mut self, si: bool) {
        let t = self.ani.tablas;
        // AR9462 y AR9565 solo cambian el bit de autocorrelación.
        if !self.v.es_9462() && !self.v.es_9565() {
            if self.v.es_9003() {
                self.umbrales_9003(si, t);
            } else {
                self.umbrales_9002(si, t);
            }
        }
        let (reg, bit) = if self.v.es_9003() {
            (p3::AR_PHY_SFCORR_LOW, p3::AR_PHY_SFCORR_LOW_USE_SELF_CORR_LOW)
        } else {
            (p2::AR_PHY_SFCORR_LOW, p2::AR_PHY_SFCORR_LOW_USE_SELF_CORR_LOW)
        };
        if si {
            self.r.poner(reg, bit);
        } else {
            self.r.quitar(reg, bit);
        }
        self.ani.debil = si;
    }

    fn umbrales_9002(&mut self, si: bool, t: DeTablas) {
        let campos = [
            (p2::AR_PHY_SFCORR_LOW, p2::AR_PHY_SFCORR_LOW_M1_THRESH_LOW, t.sfcorr_baja, 127),
            (p2::AR_PHY_SFCORR_LOW, p2::AR_PHY_SFCORR_LOW_M2_THRESH_LOW, t.sfcorr_baja, 127),
            (p2::AR_PHY_SFCORR, p2::AR_PHY_SFCORR_M1_THRESH, t.sfcorr, 127),
            (p2::AR_PHY_SFCORR, p2::AR_PHY_SFCORR_M2_THRESH, t.sfcorr, 127),
            (p2::AR_PHY_SFCORR, p2::AR_PHY_SFCORR_M2COUNT_THR, t.sfcorr, 31),
            (p2::AR_PHY_SFCORR_LOW, p2::AR_PHY_SFCORR_LOW_M2COUNT_THR_LOW, t.sfcorr_baja, 63),
            (p2::AR_PHY_SFCORR_EXT, p2::AR_PHY_SFCORR_EXT_M1_THRESH_LOW, t.sfcorr_ext, 127),
            (p2::AR_PHY_SFCORR_EXT, p2::AR_PHY_SFCORR_EXT_M2_THRESH_LOW, t.sfcorr_ext, 127),
            (p2::AR_PHY_SFCORR_EXT, p2::AR_PHY_SFCORR_EXT_M1_THRESH, t.sfcorr_ext, 127),
            (p2::AR_PHY_SFCORR_EXT, p2::AR_PHY_SFCORR_EXT_M2_THRESH, t.sfcorr_ext, 127),
        ];
        for (reg, mascara, base, apagado) in campos {
            let v = if si { crate::acceso::campo(base, mascara) } else { apagado };
            self.r.fijar_campo(reg, mascara, v);
        }
    }

    fn umbrales_9003(&mut self, si: bool, t: DeTablas) {
        let campos = [
            (p3::AR_PHY_SFCORR_LOW, p3::AR_PHY_SFCORR_LOW_M1_THRESH_LOW, t.sfcorr_baja, 127),
            (p3::AR_PHY_SFCORR_LOW, p3::AR_PHY_SFCORR_LOW_M2_THRESH_LOW, t.sfcorr_baja, 127),
            (p3::AR_PHY_SFCORR, p3::AR_PHY_SFCORR_M1_THRESH, t.sfcorr, 127),
            (p3::AR_PHY_SFCORR, p3::AR_PHY_SFCORR_M2_THRESH, t.sfcorr, 127),
            (p3::AR_PHY_SFCORR, p3::AR_PHY_SFCORR_M2COUNT_THR, t.sfcorr, 31),
            (p3::AR_PHY_SFCORR_LOW, p3::AR_PHY_SFCORR_LOW_M2COUNT_THR_LOW, t.sfcorr_baja, 63),
            (p3::AR_PHY_SFCORR_EXT, p3::AR_PHY_SFCORR_EXT_M1_THRESH_LOW, t.sfcorr_ext, 127),
            (p3::AR_PHY_SFCORR_EXT, p3::AR_PHY_SFCORR_EXT_M2_THRESH_LOW, t.sfcorr_ext, 127),
            (p3::AR_PHY_SFCORR_EXT, p3::AR_PHY_SFCORR_EXT_M1_THRESH, t.sfcorr_ext, 127),
            (p3::AR_PHY_SFCORR_EXT, p3::AR_PHY_SFCORR_EXT_M2_THRESH, t.sfcorr_ext, 127),
        ];
        for (reg, mascara, base, apagado) in campos {
            let v = if si { crate::acceso::campo(base, mascara) } else { apagado };
            self.r.fijar_campo(reg, mascara, v);
        }
    }

    /// Cada segundo: mira los errores por segundo de escucha y ajusta.
    pub(crate) fn ani_vigilar(&mut self, ahora_ms: u64) {
        if ahora_ms.saturating_sub(self.ani.ultima_ms) < CADA_MS {
            return;
        }
        self.ani.ultima_ms = ahora_ms;
        // Ciclos totales y con trama propia, congelados mientras se leen.
        self.r.escribir(r::AR_MIBC, r::AR_MIBC_FMC);
        let ciclos = self.r.leer(r::AR_CCCNT);
        let recibiendo = self.r.leer(r::AR_RFCNT);
        let enviando = self.r.leer(r::AR_TFCNT);
        for reg in [r::AR_CCCNT, r::AR_RFCNT, r::AR_RCCNT, r::AR_TFCNT] {
            self.r.escribir(reg, 0);
        }
        self.r.escribir(r::AR_MIBC, 0);
        let escucha = ciclos.saturating_sub(recibiendo).saturating_sub(enviando) / (self.reloj().max(1) * 1000);
        if escucha == 0 {
            self.ani_contar_de_nuevo();
            return;
        }
        self.ani.escuchado_ms = self.ani.escuchado_ms.saturating_add(escucha);
        let ofdm = self.r.leer(r::AR_PHY_ERR_1);
        let cck = self.r.leer(r::AR_PHY_ERR_2);
        if self.ani.escuchado_ms <= PERIODO_MS {
            return;
        }
        let por_segundo = |n: u32| n.saturating_mul(1000) / self.ani.escuchado_ms;
        let (ofdm, cck) = (por_segundo(ofdm), por_segundo(cck));
        // Los umbrales son otros en AR9003.
        let (ofdm_alto, ofdm_bajo, cck_alto, cck_bajo) = if !self.v.es_9003() {
            (500, 200, 200, 100)
        } else if self.ani.ofdm >= OFDM_NORMAL {
            (3500, 900, 600, 300)
        } else {
            (1000, 400, 600, 300)
        };
        if cck < cck_bajo && ofdm < ofdm_bajo {
            if self.ani.ofdm > 0 && (self.ani.turno_ofdm || self.ani.cck == 0) {
                self.nivel_ofdm(self.ani.ofdm - 1);
            } else if self.ani.cck > 0 {
                self.nivel_cck(self.ani.cck - 1);
            }
            self.ani.turno_ofdm = !self.ani.turno_ofdm;
        } else if ofdm > ofdm_alto {
            self.nivel_ofdm(self.ani.ofdm + 1);
            self.ani.turno_ofdm = false;
        } else if cck > cck_alto {
            self.nivel_cck(self.ani.cck + 1);
            self.ani.turno_ofdm = true;
        } else {
            return;
        }
        self.ani_contar_de_nuevo();
    }
}
