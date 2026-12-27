//! La EEPROM de los AR5210 a AR5414: cabecera, ajustes de cada modo, curvas de
//! calibración de potencia de los tres formatos (RF5111, RF5112 y RF2413),
//! potencias objetivo, límites regulatorios y canales con espurias (I-096).

use alloc::vec::Vec;

use controlador::{Causa, Fallo};

pub const MODO_A: usize = 0;
pub const MODO_B: usize = 1;
pub const MODO_G: usize = 2;

const INFO: u16 = 0x00c0;
const INFO_MAX: u32 = 0x400 - 0x00c0;
const V3_0: u16 = 0x3000;
const V3_2: u16 = 0x3002;
const V3_3: u16 = 0x3003;
const V3_4: u16 = 0x3004;
pub const V4_0: u16 = 0x4000;
pub const V4_1: u16 = 0x4001;
const V4_2: u16 = 0x4002;
const V4_3: u16 = 0x4003;
const V4_6: u16 = 0x4006;
pub const V5_0: u16 = 0x5000;
pub const V5_1: u16 = 0x5001;
const V5_3: u16 = 0x5003;
const CANAL_NO: u16 = 0xff;
pub const SIN_ESPURIA: u16 = 0x8000;

/// Los ajustes de un modo.
#[derive(Clone, Copy, Default)]
pub struct Modo {
    pub switch_settling: u8,
    pub atn_tx_rx: u8,
    /// Los registros de control de antena: control y las dos tablas.
    pub antena: [u32; 3],
    pub adc_desired_size: i8,
    pub ob: [u8; 4],
    pub db: [u8; 4],
    pub tx_end2xlna: u8,
    pub thr_62: u8,
    pub tx_end2xpa: u8,
    pub tx_frm2xpa: u8,
    pub pga_desired_size: u8,
    pub ruido_umbral: i16,
    pub x_gain: u8,
    pub xpd: u8,
    pub false_detect: u8,
    pub i_gain: u8,
    pub i_cal: u8,
    pub q_cal: u8,
    pub margen_tx_rx: u8,
}

/// Una curva potencia–paso de un amplificador.
#[derive(Clone, Default)]
pub struct Curva {
    /// PCDAC o PDADC de cada punto.
    pub paso: Vec<u8>,
    /// Potencia en cuartos de dBm.
    pub potencia: Vec<i16>,
}

/// Lo medido en una frecuencia.
#[derive(Clone, Default)]
pub struct Pilar {
    pub mhz: u16,
    pub curvas: [Curva; 4],
    pub min: i16,
    pub max: i16,
}

/// Potencias objetivo (medios dBm) en una frecuencia.
#[derive(Clone, Copy, Default)]
pub struct Objetivo {
    pub mhz: u16,
    pub p6_24: u16,
    pub p36: u16,
    pub p48: u16,
    pub p54: u16,
}

#[derive(Default)]
pub struct Eeprom {
    pub version: u16,
    pub dominio: u16,
    pub cabecera: u16,
    pub misc0: u16,
    pub misc1: u16,
    pub misc4: u16,
    pub misc5: u16,
    pub rfkill_pata: u8,
    pub rfkill_alto: bool,
    pub serdes: bool,
    pub hb63: bool,
    pub modos: [Modo; 3],
    pub cck_ofdm_power_delta: i16,
    pub scaled_cck_delta: u8,
    pub cck_ofdm_gain_delta: i8,
    /// Las de B y G que vienen entre los ajustes (formato RF5112).
    frecuencias_bg: [Vec<u16>; 3],
    pub pilares: [Vec<Pilar>; 3],
    /// Cuántas curvas hay por pilar y cuál es cada una.
    pub curvas: [u8; 3],
    pub indice_de_curva: [[u8; 4]; 3],
    pub objetivos: [Vec<Objetivo>; 3],
    pub ctls: Vec<u8>,
    /// Por CTL, ocho bordes (MHz, potencia en medios dBm).
    pub bordes: Vec<[(u16, u16); 8]>,
    pub espurias: [[u16; 2]; 5],
}

struct Lector<'a> {
    leer: &'a mut dyn FnMut(u16) -> Result<u16, Fallo>,
    version: u16,
}

impl Lector<'_> {
    fn en(&mut self, o: u16) -> Result<u16, Fallo> {
        (self.leer)(o)
    }

    /// Lee la palabra en `o` y avanza.
    fn sig(&mut self, o: &mut u16) -> Result<u16, Fallo> {
        let v = self.en(*o)?;
        *o = o.wrapping_add(1);
        Ok(v)
    }

    fn mhz(&self, bin: u16, modo: usize) -> u16 {
        if bin == CANAL_NO {
            return bin;
        }
        if modo == MODO_A {
            if self.version > V3_2 {
                bin.saturating_mul(5).saturating_add(4800)
            } else if bin > 62 {
                (bin - 62).saturating_mul(5).saturating_add(620 + 5100)
            } else {
                bin * 10 + 5100
            }
        } else if self.version > V3_2 {
            bin.saturating_add(2300)
        } else {
            bin.saturating_add(2400)
        }
    }

    fn segun(&self, viejo: u16, nuevo: u16) -> u16 {
        if self.version >= V3_3 { nuevo } else { viejo }
    }

    fn grupos(&self) -> u16 {
        self.segun(0x0100, 0x0150)
    }
}

/// Las frecuencias medidas de una lista de códigos, sin las desactivadas.
fn medidas(l: &Lector, modo: usize, codigos: [u16; 3]) -> Vec<u16> {
    codigos.iter().map(|&b| l.mhz(b, modo)).filter(|&f| f != CANAL_NO).collect()
}

fn hdr_modo(cabecera: u16, modo: usize) -> bool {
    cabecera >> modo & 1 != 0
}

impl Eeprom {
    pub fn tiene(&self, modo: usize) -> bool {
        hdr_modo(self.cabecera, modo)
    }

    pub fn con_rfkill(&self) -> bool {
        self.cabecera >> 14 & 1 != 0
    }

    pub fn cristal_32khz(&self) -> bool {
        self.misc1 & 0xc000 != 0
    }

    /// El formato de la calibración de potencia: 1 RF5112, 2 RF2413.
    fn formato(&self) -> u16 {
        self.misc0 >> 14 & 3
    }

    /// `solo_cabecera`: el AR5210 no usa nada más.
    pub fn leer(
        leer: &mut dyn FnMut(u16) -> Result<u16, Fallo>,
        solo_cabecera: bool,
        es_ar2425: bool,
    ) -> Result<Eeprom, Fallo> {
        let mut l = Lector { leer, version: 0 };
        let mut e = Eeprom {
            dominio: l.en(0x00bf)?,
            version: l.en(INFO + 1)?,
            cabecera: l.en(INFO + 2)?,
            ..Eeprom::default()
        };
        l.version = e.version;
        if e.version < V3_0 {
            if solo_cabecera {
                return Ok(e);
            }
            return Err(Fallo::no_soportado("una EEPROM anterior a la versión 3.0"));
        }
        e.cabecera_y_suma(&mut l, es_ar2425)?;
        if solo_cabecera {
            return Ok(e);
        }
        e.modos(&mut l)?;
        for modo in 0..3 {
            if e.version >= V4_0 && e.formato() == 1 {
                e.curvas_5112(&mut l, modo)?;
            } else if e.version >= V5_0 && e.formato() == 2 {
                e.curvas_2413(&mut l, modo)?;
            } else {
                e.curvas_5111(&mut l, modo)?;
            }
            e.objetivos(&mut l, modo)?;
        }
        e.limites(&mut l)?;
        e.espurias(&mut l)?;
        Ok(e)
    }

    fn cabecera_y_suma(&mut self, l: &mut Lector, es_ar2425: bool) -> Result<(), Fallo> {
        let mut fin = INFO_MAX;
        let alto = l.en(0x1c)?;
        if alto != 0 {
            let bajo = l.en(0x1b)?;
            fin = (u32::from(alto & 0xfff0) << 12 | u32::from(bajo)).saturating_sub(u32::from(INFO));
            if fin > 3 * INFO_MAX {
                return Err(Fallo::protocolo("la EEPROM dice medir demasiado"));
            }
        }
        let mut suma = 0u16;
        for o in 0..fin as u16 {
            suma ^= l.en(INFO.wrapping_add(o))?;
        }
        if suma != 0xffff {
            return Err(Fallo::protocolo("la suma de la EEPROM no coincide"));
        }
        if self.version >= V4_0 {
            self.misc0 = l.en(INFO + 4)?;
            self.misc1 = l.en(INFO + 5)?;
            if self.version >= V5_0 {
                self.misc4 = l.en(INFO + 8)?;
                self.misc5 = l.en(INFO + 9)?;
            }
        }
        if self.version < V3_3 {
            for (dir, modo) in [(0x00ec, MODO_B), (0x00ed, MODO_G)] {
                let v = l.en(dir)?;
                self.modos[modo].ob[0] = (v & 7) as u8;
                self.modos[modo].db[0] = (v >> 3 & 7) as u8;
            }
        }
        self.hb63 = l.en(0x000b)? != 0 && es_ar2425;
        let rfkill = l.en(0x000f)?;
        self.rfkill_pata = (rfkill >> 2 & 7) as u8;
        self.rfkill_alto = rfkill & 2 != 0;
        self.serdes = l.en(0x0002)? == 0x40;
        Ok(())
    }

    fn antenas(&mut self, l: &mut Lector, o: &mut u16, modo: usize) -> Result<(), Fallo> {
        let m = &mut self.modos[modo];
        let mut c = [0u8; 11];
        let v = l.sig(o)?;
        m.switch_settling = (v >> 8 & 0x7f) as u8;
        m.atn_tx_rx = (v >> 2 & 0x3f) as u8;
        c[0] = ((v << 4) & 0x3f) as u8;
        let v = l.sig(o)?;
        c[0] |= (v >> 12 & 0xf) as u8;
        c[1] = (v >> 6 & 0x3f) as u8;
        c[2] = (v & 0x3f) as u8;
        let v = l.sig(o)?;
        c[3] = (v >> 10 & 0x3f) as u8;
        c[4] = (v >> 4 & 0x3f) as u8;
        c[5] = ((v << 2) & 0x3f) as u8;
        let v = l.sig(o)?;
        c[5] |= (v >> 14 & 3) as u8;
        c[6] = (v >> 8 & 0x3f) as u8;
        c[7] = (v >> 2 & 0x3f) as u8;
        c[8] = ((v << 4) & 0x3f) as u8;
        let v = l.sig(o)?;
        c[8] |= (v >> 12 & 0xf) as u8;
        c[9] = (v >> 6 & 0x3f) as u8;
        c[10] = (v & 0x3f) as u8;
        let junta = |parte: &[u8]| parte.iter().enumerate().fold(0u32, |a, (i, &b)| a | u32::from(b) << (6 * i));
        m.antena = [u32::from(c[0]) << 4, junta(&c[1..6]), junta(&c[6..11])];
        Ok(())
    }

    fn ajustes(&mut self, l: &mut Lector, o: &mut u16, modo: usize) -> Result<(), Fallo> {
        let version = self.version;
        let m = &mut self.modos[modo];
        let v = l.sig(o)?;
        m.adc_desired_size = (v >> 8) as u8 as i8;
        if modo == MODO_A {
            m.ob[3] = (v >> 5 & 7) as u8;
            m.db[3] = (v >> 2 & 7) as u8;
            m.ob[2] = ((v << 1) & 7) as u8;
            let v = l.sig(o)?;
            m.ob[2] |= (v >> 15) as u8;
            m.db[2] = (v >> 12 & 7) as u8;
            m.ob[1] = (v >> 9 & 7) as u8;
            m.db[1] = (v >> 6 & 7) as u8;
            m.ob[0] = (v >> 3 & 7) as u8;
            m.db[0] = (v & 7) as u8;
        } else {
            m.ob[1] = (v >> 4 & 7) as u8;
            m.db[1] = (v & 7) as u8;
        }
        let v = l.sig(o)?;
        m.tx_end2xlna = (v >> 8) as u8;
        m.thr_62 = v as u8;
        let v = l.sig(o)?;
        m.tx_end2xpa = (v >> 8) as u8;
        m.tx_frm2xpa = v as u8;
        let v = l.sig(o)?;
        m.pga_desired_size = (v >> 8) as u8;
        m.ruido_umbral = if v & 0x80 != 0 { i16::from(v as u8 as i8) } else { (v & 0xff) as i16 };
        if version <= V3_2 {
            m.thr_62 = if modo == MODO_A { 15 } else { 28 };
            m.ruido_umbral = if modo == MODO_A { -54 } else { -1 };
        }
        let mut v = l.sig(o)?;
        m.x_gain = (v >> 1 & 0xf) as u8;
        m.xpd = (v & 1) as u8;
        if version >= V3_3 {
            v = l.sig(o)?;
            m.false_detect = (v >> 6 & 0x7f) as u8;
            if modo != MODO_A {
                m.ob[0] = (v & 7) as u8;
                m.db[0] = (v >> 3 & 7) as u8;
            }
        }
        if version < V3_4 {
            m.i_gain = 10;
            self.cck_ofdm_power_delta = 15;
        } else {
            m.i_gain = (v >> 13 & 7) as u8;
            v = l.sig(o)?;
            m.i_gain |= ((v << 3) & 0x38) as u8;
            if modo == MODO_G {
                self.cck_ofdm_power_delta = (v >> 3 & 0xff) as i16;
                if version >= V4_6 {
                    self.scaled_cck_delta = (v >> 11 & 0x1f) as u8;
                }
            }
        }
        if version >= V4_0 && modo == MODO_A {
            m.i_cal = (v >> 8 & 0x3f) as u8;
            m.q_cal = (v >> 3 & 0x1f) as u8;
        }
        if version < V4_0 {
            return Ok(());
        }
        match modo {
            MODO_A => {
                if version >= V4_1 {
                    m.margen_tx_rx = (l.sig(o)? & 0x3f) as u8;
                }
            }
            MODO_B => {
                let a = l.sig(o)?;
                let v = l.sig(o)?;
                self.frecuencias_bg[modo] = medidas(l, modo, [a & 0xff, a >> 8, v & 0xff]);
                if version >= V4_1 {
                    m.margen_tx_rx = (v >> 8 & 0x3f) as u8;
                }
            }
            _ => {
                let a = l.sig(o)?;
                // Turbo y XR, que no se usan.
                l.sig(o)?;
                let v = l.sig(o)?;
                self.frecuencias_bg[modo] = medidas(l, modo, [a & 0xff, a >> 8, v & 0xff]);
                if version >= V4_1 {
                    m.margen_tx_rx = (v >> 8 & 0x3f) as u8;
                }
                let v = l.sig(o)?;
                m.i_cal = (v >> 5 & 0x3f) as u8;
                m.q_cal = (v & 0x1f) as u8;
                if version >= V4_2 {
                    self.cck_ofdm_gain_delta = l.sig(o)? as u8 as i8;
                }
            }
        }
        Ok(())
    }

    fn modos(&mut self, l: &mut Lector) -> Result<(), Fallo> {
        let inicio = [l.segun(0x00c5, 0x00d4), l.segun(0x00d0, 0x00f2), l.segun(0x00da, 0x010d)];
        for (modo, &desde) in inicio.iter().enumerate() {
            let mut o = desde;
            self.antenas(l, &mut o, modo)?;
            self.ajustes(l, &mut o, modo)?;
        }
        Ok(())
    }

    /// Las frecuencias de 5 GHz medidas.
    fn frecuencias_a(&self, l: &mut Lector, mut o: u16) -> Result<Vec<u16>, Fallo> {
        if self.version >= V3_3 {
            return self.lista(l, o, 10, MODO_A);
        }
        let m = l.segun(0x7f, 0xff);
        let mut f = [0u16; 10];
        let v = l.sig(&mut o)?;
        f[0] = v >> 9 & m;
        f[1] = v >> 2 & m;
        f[2] = (v << 5) & m;
        let v = l.sig(&mut o)?;
        f[2] |= v >> 11 & 0x1f;
        f[3] = v >> 4 & m;
        f[4] = (v << 3) & m;
        let v = l.sig(&mut o)?;
        f[4] |= v >> 13 & 7;
        f[5] = v >> 6 & m;
        f[6] = (v << 1) & m;
        let v = l.sig(&mut o)?;
        f[6] |= v >> 15;
        f[7] = v >> 8 & m;
        f[8] = v >> 1 & m;
        f[9] = (v << 6) & m;
        let v = l.sig(&mut o)?;
        f[9] |= v >> 10 & 0x3f;
        Ok(f.iter().map(|&b| l.mhz(b, MODO_A)).collect())
    }

    /// Una lista de frecuencias, dos por palabra, terminada en cero.
    fn lista(&self, l: &mut Lector, mut o: u16, max: usize, modo: usize) -> Result<Vec<u16>, Fallo> {
        let mut r = Vec::new();
        'fuera: while r.len() < max {
            let v = l.sig(&mut o)?;
            for b in [v & 0xff, v >> 8] {
                if b == 0 || r.len() >= max {
                    break 'fuera;
                }
                r.push(l.mhz(b, modo));
            }
        }
        Ok(r)
    }

    fn curvas_5111(&mut self, l: &mut Lector, modo: usize) -> Result<(), Fallo> {
        let g = l.grupos();
        let (mhz, mut o) = match modo {
            MODO_A if self.tiene(MODO_A) => (self.frecuencias_a(l, g)?, g + 0x5),
            MODO_B if self.tiene(MODO_B) || self.tiene(MODO_G) => (Vec::from([2412, 2447, 2484]), g + 0x37),
            MODO_G if self.tiene(MODO_G) => (Vec::from([2312, 2412, 2484]), g + 0x46),
            _ => return Ok(()),
        };
        // La curva que usa es la del primer bit libre de x_gain.
        let idx = (0..4usize)
            .find(|i| self.modos[modo].x_gain >> i & 1 == 0)
            .ok_or_else(|| Fallo::protocolo("la EEPROM no deja ningún amplificador libre"))?;
        self.indice_de_curva[modo][0] = idx as u8;
        self.curvas[modo] = 1;
        for mhz in mhz {
            let v = l.sig(&mut o)?;
            let (pcdac_max, pcdac_min) = ((v >> 10 & 0x3f) as u8, (v >> 4 & 0x3f) as u8);
            let mut p = [0u16; 11];
            p[0] = (v << 2) & 0x3f;
            let v = l.sig(&mut o)?;
            p[0] |= v >> 14 & 3;
            p[1] = v >> 8 & 0x3f;
            p[2] = v >> 2 & 0x3f;
            p[3] = (v << 4) & 0x3f;
            let v = l.sig(&mut o)?;
            p[3] |= v >> 12 & 0xf;
            p[4] = v >> 6 & 0x3f;
            p[5] = v & 0x3f;
            let v = l.sig(&mut o)?;
            p[6] = v >> 10 & 0x3f;
            p[7] = v >> 4 & 0x3f;
            p[8] = (v << 2) & 0x3f;
            let v = l.sig(&mut o)?;
            p[8] |= v >> 14 & 3;
            p[9] = v >> 8 & 0x3f;
            p[10] = v >> 2 & 0x3f;
            // Los PCDAC intermedios son porcentajes fijos entre los extremos.
            let partes: [u16; 11] = if self.version >= V3_2 {
                [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100]
            } else {
                [0, 5, 10, 20, 30, 50, 70, 85, 90, 95, 100]
            };
            let mut c = Curva::default();
            for (i, &x) in partes.iter().enumerate() {
                c.paso.push(((x * u16::from(pcdac_max) + (100 - x) * u16::from(pcdac_min)) / 100) as u8);
                c.potencia.push(2 * p[i] as i16);
            }
            let mut pilar = Pilar { mhz, min: c.potencia[0], max: c.potencia[10], ..Pilar::default() };
            pilar.curvas[idx] = c;
            self.pilares[modo].push(pilar);
        }
        Ok(())
    }

    fn curvas_5112(&mut self, l: &mut Lector, modo: usize) -> Result<(), Fallo> {
        let x_gain = self.modos[modo].x_gain;
        let mut n = 0;
        for i in 0..4u8 {
            if x_gain >> i & 1 != 0 {
                self.indice_de_curva[modo][n] = i;
                n += 1;
            }
        }
        if !self.tiene(modo) {
            return Ok(());
        }
        if n == 0 || n > 2 {
            return Err(Fallo::protocolo("la EEPROM da un número de curvas imposible"));
        }
        self.curvas[modo] = n as u8;
        let mut o = l.grupos();
        // Las frecuencias de 2 GHz de este formato salen de los ajustes del modo.
        let mhz = match modo {
            MODO_A => {
                let f = self.frecuencias_a(l, o)?;
                o += 0x5;
                f
            }
            MODO_B => {
                if self.tiene(MODO_A) {
                    o += 0x37;
                }
                self.frecuencias_bg[modo].clone()
            }
            _ => {
                if self.tiene(MODO_A) {
                    o += 0x46;
                } else if self.tiene(MODO_B) {
                    o += 0x5;
                }
                self.frecuencias_bg[modo].clone()
            }
        };
        for mhz in mhz {
            let mut pot0 = [0i16; 4];
            for c in 0..2 {
                let v = l.sig(&mut o)?;
                pot0[2 * c] = i16::from(v as u8 as i8);
                pot0[2 * c + 1] = i16::from((v >> 8) as u8 as i8);
            }
            let v = l.sig(&mut o)?;
            let mut paso0 = [0u8, (v & 0x1f) as u8, (v >> 5 & 0x1f) as u8, (v >> 10 & 0x1f) as u8];
            let v = l.sig(&mut o)?;
            let mut pot3 = [i16::from(v as u8 as i8), i16::from((v >> 8) as u8 as i8), 0];
            let v = l.sig(&mut o)?;
            pot3[2] = i16::from(v as u8);
            let max = if self.version >= V4_3 {
                paso0[0] = (v >> 8 & 0x3f) as u8;
                pot0[3]
            } else {
                paso0[0] = 1;
                i16::from((v >> 8) as u8 as i8)
            };
            let mut pilar = Pilar { mhz, max, ..Pilar::default() };
            let mut c = Curva::default();
            let mut paso = 0u8;
            for i in 0..4 {
                paso = if i == 0 { paso0[0] } else { paso.wrapping_add(paso0[i]) };
                c.paso.push(paso);
                c.potencia.push(pot0[i]);
            }
            pilar.min = c.potencia[0];
            pilar.curvas[usize::from(self.indice_de_curva[modo][0])] = c;
            if n > 1 {
                let c = Curva { paso: Vec::from([20, 35, 63]), potencia: Vec::from(pot3) };
                pilar.min = c.potencia[0];
                pilar.curvas[usize::from(self.indice_de_curva[modo][1])] = c;
            }
            self.pilares[modo].push(pilar);
        }
        Ok(())
    }

    fn curvas_2413(&mut self, l: &mut Lector, modo: usize) -> Result<(), Fallo> {
        let x_gain = self.modos[modo].x_gain;
        let mut n = 0usize;
        for i in (0..4u8).rev() {
            if x_gain >> i & 1 != 0 {
                self.indice_de_curva[modo][n] = i;
                n += 1;
            }
        }
        if !self.tiene(modo) {
            return Ok(());
        }
        if n == 0 {
            return Err(Fallo::protocolo("la EEPROM no da curvas de potencia"));
        }
        self.curvas[modo] = n as u8;

        // Dónde empieza lo de este modo: detrás de lo de los anteriores.
        let mut o = (self.misc4 >> 4) & 0xfff;
        let tamano = |e: &Eeprom, m: usize| -> u16 {
            let n = u16::from(e.curvas[m]).clamp(1, 4);
            [4, 6, 9, 12][usize::from(n - 1)] * e.pilares[m].len() as u16
        };
        if modo == MODO_G && self.tiene(MODO_B) {
            o += tamano(self, MODO_B) + 4 / 2;
        }
        if modo != MODO_A && self.tiene(MODO_A) {
            o += tamano(self, MODO_A) + 10 / 2;
        }
        let mhz = if modo == MODO_A {
            let f = self.frecuencias_a(l, o)?;
            o += 10 / 2;
            f
        } else {
            let f = self.lista(l, o, 4, modo)?;
            o += 4 / 2;
            f
        };

        for mhz in mhz {
            let mut p_i = [0u16; 4];
            let mut d_i = [0u16; 4];
            let mut p = [[0u16; 4]; 4];
            let mut d = [[0u16; 4]; 4];
            let v = l.sig(&mut o)?;
            p_i[0] = v & 0x1f;
            d_i[0] = v >> 5 & 0x7f;
            p[0][0] = v >> 12;
            let v = l.sig(&mut o)?;
            d[0][0] = v & 0x3f;
            p[0][1] = v >> 6 & 0xf;
            d[0][1] = v >> 10;
            let mut v = l.sig(&mut o)?;
            p[0][2] = v & 0xf;
            d[0][2] = v >> 4 & 0x3f;
            if n > 1 {
                p_i[1] = v >> 10 & 0x1f;
                d_i[1] = v >> 15;
                v = l.sig(&mut o)?;
                d_i[1] |= (v & 0x3f) << 1;
                p[1][0] = v >> 6 & 0xf;
                d[1][0] = v >> 10;
                v = l.sig(&mut o)?;
                p[1][1] = v & 0xf;
                d[1][1] = v >> 4 & 0x3f;
                p[1][2] = v >> 10 & 0xf;
                d[1][2] = v >> 14;
                v = l.sig(&mut o)?;
                d[1][2] |= (v & 0xf) << 2;
            } else {
                p[0][3] = v >> 10 & 0xf;
                d[0][3] = v >> 14;
                v = l.sig(&mut o)?;
                d[0][3] |= (v & 0xf) << 2;
            }
            if n > 2 {
                p_i[2] = v >> 4 & 0x1f;
                d_i[2] = v >> 9 & 0x7f;
                v = l.sig(&mut o)?;
                p[2][0] = v & 0xf;
                d[2][0] = v >> 4 & 0x3f;
                p[2][1] = v >> 10 & 0xf;
                d[2][1] = v >> 14;
                v = l.sig(&mut o)?;
                d[2][1] |= (v & 0xf) << 2;
                p[2][2] = v >> 4 & 0xf;
                d[2][2] = v >> 8 & 0x3f;
            } else if n == 2 {
                p[1][3] = v >> 4 & 0xf;
                d[1][3] = v >> 8 & 0x3f;
            }
            if n > 3 {
                p_i[3] = v >> 14 & 3;
                v = l.sig(&mut o)?;
                p_i[3] |= (v & 7) << 2;
                d_i[3] = v >> 3 & 0x7f;
                p[3][0] = v >> 10 & 0xf;
                d[3][0] = v >> 14;
                v = l.sig(&mut o)?;
                d[3][0] |= (v & 0xf) << 2;
                p[3][1] = v >> 4 & 0xf;
                d[3][1] = v >> 8 & 0x3f;
                p[3][2] = v >> 14;
                v = l.sig(&mut o)?;
                p[3][2] |= (v & 3) << 2;
                d[3][2] = v >> 2 & 0x3f;
                p[3][3] = v >> 8 & 0xf;
                d[3][3] = v >> 12;
                v = l.sig(&mut o)?;
                d[3][3] |= (v & 3) << 4;
            } else if n == 3 {
                p[2][3] = v >> 14 & 3;
                v = l.sig(&mut o)?;
                p[2][3] |= (v & 3) << 2;
                d[2][3] = v >> 2 & 0x3f;
            }

            let mut pilar = Pilar { mhz, ..Pilar::default() };
            for g in 0..n {
                let puntos = if g == n - 1 { 5 } else { 4 };
                let mut c = Curva::default();
                c.paso.push(d_i[g] as u8);
                c.potencia.push(4 * p_i[g] as i16);
                for i in 1..puntos {
                    let (antes_p, antes_d) = (c.potencia[i - 1], c.paso[i - 1]);
                    c.potencia.push(antes_p + 2 * p[g][i - 1] as i16);
                    c.paso.push(antes_d.wrapping_add(d[g][i - 1] as u8));
                }
                if g == 0 {
                    pilar.min = c.potencia[0];
                }
                if g == n - 1 {
                    pilar.max = c.potencia[puntos - 1];
                }
                pilar.curvas[usize::from(self.indice_de_curva[modo][g])] = c;
            }
            self.pilares[modo].push(pilar);
        }
        Ok(())
    }

    fn objetivos(&mut self, l: &mut Lector, modo: usize) -> Result<(), Fallo> {
        let base = self.misc1 & 0xfff;
        let g = l.grupos();
        let (desde, n) = match modo {
            MODO_A => (l.segun(g + 0x55, 0x0000), 8),
            MODO_B => (l.segun(g + 0x65, 0x0010), 2),
            _ => (l.segun(g + 0x69, 0x0014), 3),
        };
        let mut o = base.wrapping_add(desde);
        for _ in 0..n {
            let v = l.sig(&mut o)?;
            let mut r = Objetivo::default();
            let bin = if self.version <= V3_2 {
                r.p6_24 = v >> 3 & 0x3f;
                r.p36 = (v << 3) & 0x3f;
                v >> 9 & 0x7f
            } else {
                r.p6_24 = v >> 2 & 0x3f;
                r.p36 = (v << 4) & 0x3f;
                v >> 8
            };
            r.mhz = l.mhz(bin, modo);
            let v = l.sig(&mut o)?;
            if r.mhz == CANAL_NO || v == 0 {
                break;
            }
            if self.version <= V3_2 {
                r.p36 |= v >> 13 & 7;
                r.p48 = v >> 7 & 0x3f;
                r.p54 = v >> 1 & 0x3f;
            } else {
                r.p36 |= v >> 12 & 0xf;
                r.p48 = v >> 6 & 0x3f;
                r.p54 = v & 0x3f;
            }
            self.objetivos[modo].push(r);
        }
        Ok(())
    }

    fn cuantos_ctl(&self) -> u16 {
        if self.version >= V3_3 { 32 } else { 16 }
    }

    fn limites(&mut self, l: &mut Lector) -> Result<(), Fallo> {
        let mf = l.segun(0x7f, 0xff);
        let mut o = l.segun(0x00e4, 0x0128);
        for _ in 0..self.cuantos_ctl() / 2 {
            let v = l.sig(&mut o)?;
            self.ctls.push((v >> 8) as u8);
            self.ctls.push(v as u8);
        }
        let mut o = 0x6f;
        o += if self.version >= V4_0 { (self.misc1 & 0xfff).wrapping_sub(0x55) } else { l.grupos() };
        for i in 0..usize::from(self.cuantos_ctl()) {
            let mut r = [(0u16, 0u16); 8];
            if self.ctls[i] == 0 {
                o = o.wrapping_add(if self.version >= V3_3 { 8 } else { 7 });
                self.bordes.push(r);
                continue;
            }
            if self.version >= V3_3 {
                for j in (0..8).step_by(2) {
                    let v = l.sig(&mut o)?;
                    r[j].0 = v >> 8 & mf;
                    r[j + 1].0 = v & mf;
                }
                for j in (0..8).step_by(2) {
                    let v = l.sig(&mut o)?;
                    r[j].1 = v >> 8 & 0x3f;
                    r[j + 1].1 = v & 0x3f;
                }
            } else {
                let v = l.sig(&mut o)?;
                r[0].0 = v >> 9 & mf;
                r[1].0 = v >> 2 & mf;
                r[2].0 = (v << 5) & mf;
                let v = l.sig(&mut o)?;
                r[2].0 |= v >> 11 & 0x1f;
                r[3].0 = v >> 4 & mf;
                r[4].0 = (v << 3) & mf;
                let v = l.sig(&mut o)?;
                r[4].0 |= v >> 13 & 7;
                r[5].0 = v >> 6 & mf;
                r[6].0 = (v << 1) & mf;
                let v = l.sig(&mut o)?;
                r[6].0 |= v >> 15;
                r[7].0 = v >> 8 & mf;
                r[0].1 = v >> 2 & 0x3f;
                r[1].1 = (v << 4) & 0x3f;
                let v = l.sig(&mut o)?;
                r[1].1 |= v >> 12 & 0xf;
                r[2].1 = v >> 6 & 0x3f;
                r[3].1 = v & 0x3f;
                let v = l.sig(&mut o)?;
                r[4].1 = v >> 10 & 0x3f;
                r[5].1 = v >> 4 & 0x3f;
                r[6].1 = (v << 2) & 0x3f;
                let v = l.sig(&mut o)?;
                r[6].1 |= v >> 14 & 3;
                r[7].1 = v >> 8 & 0x3f;
            }
            // Modo A y turbo van en frecuencias de 5 GHz.
            let modo = match self.ctls[i] & 0xf {
                0 | 3 => MODO_A,
                _ => MODO_G,
            };
            for b in &mut r {
                b.0 = l.mhz(b.0, modo);
            }
            self.bordes.push(r);
        }
        Ok(())
    }

    fn espurias(&mut self, l: &mut Lector) -> Result<(), Fallo> {
        self.espurias = [[0; 2]; 5];
        if self.version < V5_3 {
            self.espurias[0] = [SIN_ESPURIA, 1640];
            self.espurias[1][1] = 1200;
            self.espurias[2][1] = SIN_ESPURIA;
            return Ok(());
        }
        let o = l.segun(0x00e4, 0x0128) + self.cuantos_ctl();
        for i in 0..5 {
            self.espurias[i as usize] = [l.en(o + i)?, l.en(o + 5 + i)?];
        }
        Ok(())
    }
}

/// La MAC, guardada al revés en las palabras 0x1d a 0x1f.
pub fn mac(leer: &mut dyn FnMut(u16) -> Result<u16, Fallo>) -> Result<[u8; 6], Fallo> {
    let mut mac = [0u8; 6];
    let mut suma = 0u32;
    for (i, o) in [0x1f, 0x1e, 0x1d].into_iter().enumerate() {
        let v = leer(o)?;
        suma += u32::from(v);
        mac[2 * i..2 * i + 2].copy_from_slice(&v.to_be_bytes());
    }
    if suma == 0 || suma == 3 * 0xffff {
        return Err(Fallo::nuevo(Causa::Protocolo, "la EEPROM no trae una dirección MAC"));
    }
    Ok(mac)
}
