//! La potencia de transmisión: las curvas de calibración interpoladas al canal,
//! la tabla que usa la banda base (PCDAC o PDADC), las potencias por
//! velocidad y los límites regulatorios de la EEPROM (I-096).

use atheros_hal::acceso::sm;
use atheros_hal::regulacion::{MAXIMA, grupo};
use controlador::Fallo;

use crate::chip::{Chip, PHY_5212A, Radio};
use crate::eeprom::{Curva, MODO_B, MODO_G, Objetivo, Pilar};
use crate::regs as r;

const PUNTOS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    PotenciaAPcdac,
    PcdacLineal,
    PotenciaAPdadc,
}

pub struct EstadoPotencia {
    /// La tabla que se escribe en la banda base.
    tabla: [u8; 2 * PUNTOS],
    /// El canal y modo para los que está calculada.
    para: Option<(u16, usize)>,
    /// Límites de la calibración, en cuartos de dBm.
    max: i32,
    desplazamiento: i32,
    /// La potencia de cada velocidad, ya como índice de la tabla.
    tasas: [u8; 16],
    /// La potencia OFDM de 54 Mb/s, para medir la ganancia.
    pub ofdm: u8,
    pub cck_gainf_delta: i16,
    /// Lo más que se puede transmitir ahora, en medios dBm.
    pub limite: u8,
    /// El grupo regulatorio de cada banda (2 y 5 GHz).
    pub grupo_ctl: [u8; 2],
}

impl Default for EstadoPotencia {
    fn default() -> EstadoPotencia {
        EstadoPotencia {
            tabla: [0; 2 * PUNTOS],
            para: None,
            max: 0,
            desplazamiento: 0,
            tasas: [0; 16],
            ofdm: 0,
            cck_gainf_delta: 0,
            limite: MAXIMA,
            grupo_ctl: [grupo::NINGUNO; 2],
        }
    }
}

/// El valor en `x` de la recta que pasa por (x0, y0) y (x1, y1).
fn entre(x: i32, x0: i32, x1: i32, y0: i32, y1: i32) -> i32 {
    if x0 == x1 || y0 == y1 {
        return y0;
    }
    let pendiente = (100 * y1 - 100 * y0) / (x1 - x0);
    y0 + pendiente * (x - x0) / 100
}

/// La potencia más baja que las dos curvas alcanzan sin que el PCDAC baje de 1.
fn minimo_lineal(a: &Curva, b: &Curva) -> i32 {
    let uno = |c: &Curva| {
        let (p0, p1) = (i32::from(c.potencia[0]), i32::from(c.potencia[1]));
        let (s0, s1) = (i32::from(c.paso[0]), i32::from(c.paso[1]));
        if p0 == p1 {
            return p0;
        }
        let mut p = p0;
        for _ in 0..256 {
            p -= 1;
            if entre(p, p0, p1, s0, s1) as i8 <= 1 {
                break;
            }
        }
        p
    };
    if a.paso[0] == a.paso[1] || b.paso[0] == b.paso[1] {
        return i32::from(a.potencia[0].max(b.potencia[0]));
    }
    uno(a).max(uno(b))
}

/// El paso de la curva para cada medio dB (o cuarto, en la lineal) del rango.
fn trazar(c: &Curva, min: i32, max: i32, tipo: Tipo, tabla: &mut [u8; PUNTOS]) {
    let n = c.potencia.len().min(c.paso.len());
    if n < 2 {
        return;
    }
    let (mut potencia, min, max) = match tipo {
        Tipo::PcdacLineal => (min, 0, 63),
        _ => (2 * min, min, max),
    };
    let mut alto = 1;
    let cuantos = ((max - min) as u16 as usize).saturating_add(1).min(PUNTOS);
    for punto in tabla.iter_mut().take(cuantos) {
        if potencia > i32::from(c.potencia[alto]) && alto < n - 1 {
            alto += 1;
        }
        *punto = entre(
            potencia,
            i32::from(c.potencia[alto - 1]),
            i32::from(c.potencia[alto]),
            i32::from(c.paso[alto - 1]),
            i32::from(c.paso[alto]),
        ) as u8;
        potencia += 2;
    }
}

/// Los dos elementos que rodean `mhz` en una lista ordenada por frecuencia.
fn rodean<T>(lista: &[T], mhz: u16, de: impl Fn(&T) -> u16) -> Option<(&T, &T)> {
    let primero = lista.first()?;
    let ultimo = lista.last()?;
    if mhz <= de(primero) {
        return Some((primero, primero));
    }
    if mhz >= de(ultimo) {
        return Some((ultimo, ultimo));
    }
    let i = lista.iter().position(|e| de(e) >= mhz)?;
    if de(&lista[i]) == mhz {
        return Some((&lista[i], &lista[i]));
    }
    Some((&lista[i.saturating_sub(1)], &lista[i]))
}

impl Chip {
    fn tipo_de_tabla(&self) -> Option<Tipo> {
        match self.radio {
            Radio::Rf5110 => None,
            Radio::Rf5111 => Some(Tipo::PotenciaAPcdac),
            Radio::Rf5112 => Some(Tipo::PcdacLineal),
            _ => Some(Tipo::PotenciaAPdadc),
        }
    }

    /// Calcula la tabla de potencia del canal y sus límites.
    fn tabla_de_canal(&mut self, mhz: u16, modo: usize, tipo: Tipo) -> Result<(), Fallo> {
        let falta = || Fallo::protocolo("la EEPROM no trae la calibración de potencia de este modo");
        let curvas = usize::from(self.ee.curvas[modo]).min(4);
        let indices = self.ee.indice_de_curva[modo];
        let (izq, der): (&Pilar, &Pilar) = rodean(&self.ee.pilares[modo], mhz, |p| p.mhz).ok_or_else(falta)?;
        if curvas == 0 {
            return Err(falta());
        }
        let x = i32::from(mhz);
        let (f0, f1) = (i32::from(izq.mhz), i32::from(der.mhz));

        let mut minimos = [0i32; 4];
        let mut maximos = [0i32; 4];
        let mut trazas = [[0u8; PUNTOS]; 4];
        for g in 0..curvas {
            let i = usize::from(indices[g] & 3);
            let (a, b) = (&izq.curvas[i], &der.curvas[i]);
            let (Some(&ua), Some(&ub)) = (a.potencia.last(), b.potencia.last()) else {
                return Err(falta());
            };
            if a.potencia.len() < 2 || b.potencia.len() < 2 || a.paso.len() < 2 || b.paso.len() < 2 {
                return Err(falta());
            }
            minimos[g] = i32::from(a.potencia[0].min(b.potencia[0]));
            maximos[g] = i32::from(ua.max(ub));
            if tipo == Tipo::PcdacLineal {
                if !(curvas > 1 && g == 0) {
                    minimos[g] = minimo_lineal(a, b).max(maximos[g] - 126);
                }
            } else {
                minimos[g] /= 2;
                maximos[g] /= 2;
            }
            trazar(a, minimos[g], maximos[g], tipo, &mut trazas[g]);
            if izq.mhz != der.mhz {
                let mut otra = [0u8; PUNTOS];
                trazar(b, minimos[g], maximos[g], tipo, &mut otra);
                let cuantos = ((maximos[g] - minimos[g]) as u16 as usize).min(PUNTOS);
                for (t, o) in trazas[g].iter_mut().zip(otra).take(cuantos) {
                    *t = entre(x, f0, f1, i32::from(*t), i32::from(o)) as u8;
                }
            }
        }
        self.pot.max = entre(x, f0, f1, i32::from(izq.max), i32::from(der.max));

        match tipo {
            Tipo::PotenciaAPcdac => {
                self.tabla_pcdac(&trazas[0], minimos[0], maximos[0]);
                self.pot.desplazamiento = 0;
            }
            Tipo::PcdacLineal => {
                self.tabla_lineal(&trazas, &minimos, &maximos, curvas);
                self.pot.desplazamiento = 64 - maximos[0] / 2;
            }
            Tipo::PotenciaAPdadc => {
                self.tabla_pdadc(&trazas, &minimos, &maximos, curvas);
                self.pot.desplazamiento = minimos[0];
            }
        }
        self.pot.para = Some((mhz, modo));
        Ok(())
    }

    fn tabla_pcdac(&mut self, traza: &[u8; PUNTOS], min: i32, max: i32) {
        let ultimo = traza[((max - min).max(0) as usize).min(PUNTOS - 1)];
        let antes = min.clamp(0, PUNTOS as i32) as usize;
        let dentro = ((max - min + 1).max(0) as usize).min(PUNTOS - antes);
        let tabla = &mut self.pot.tabla;
        tabla[..antes].fill(traza[0]);
        tabla[antes..antes + dentro].copy_from_slice(&traza[..dentro]);
        tabla[antes + dentro..].fill(ultimo);
    }

    fn tabla_lineal(&mut self, trazas: &[[u8; PUNTOS]; 4], min: &[i32; 4], max: &[i32; 4], curvas: usize) {
        let alta = &trazas[0];
        let baja = &trazas[1];
        let max_idx = (max[0] - min[0]) / 2;
        let (medio, mut marca) = if curvas > 1 {
            (max[1] - min[1] - 1, 0x40u8)
        } else {
            (0, 0)
        };
        let mut actual = alta;
        let mut p = max_idx.clamp(0, PUNTOS as i32 - 1);
        let tabla = &mut self.pot.tabla;
        tabla.fill(0);
        for i in (0..PUNTOS).rev() {
            if marca == 0x40 && (2 * p <= max[1] - min[0] || p == 0) {
                marca = 0;
                actual = baja;
                p = (medio / 2).clamp(0, PUNTOS as i32 - 1);
            }
            let v = actual[p as usize];
            if v < 1 && marca == 0 {
                let relleno = tabla[i + 1];
                tabla[..=i].fill(relleno);
                break;
            }
            tabla[i] = (v | marca).min(126);
            p = (p - 1).max(0);
        }
    }

    fn tabla_pdadc(&mut self, trazas: &[[u8; PUNTOS]; 4], min: &[i32; 4], max: &[i32; 4], curvas: usize) {
        let solape = (self.r.leer(r::PHY_TPC_RG5) & r::PHY_TPC_RG5_PD_GAIN_OVERLAP) as i32;
        let total = 2 * PUNTOS;
        let tabla = &mut self.pot.tabla;
        let mut limites = [0i32; 4];
        let mut n = 0;
        for g in 0..curvas {
            let traza = &trazas[g];
            let en = |i: i32| i32::from(traza[i.clamp(0, PUNTOS as i32 - 1) as usize]);
            limites[g] = if g == curvas - 1 { max[g] + 4 } else { (max[g] + min[g + 1]) / 2 };
            limites[g] = limites[g].min(63) & 0xff;
            let mut j = if g == 0 { 0 } else { limites[g - 1] - min[g] - solape };
            let mut paso = (en(1) - en(0)).max(1);
            while j < 0 && n < total {
                tabla[n] = (en(0) + j * paso).max(0) as u8;
                n += 1;
                j += 1;
            }
            let hasta = (limites[g] + solape - min[g]) & 0xff;
            let largo = (max[g] - min[g]) & 0xff;
            let dentro = hasta.min(largo);
            while j < dentro && n < total {
                tabla[n] = en(j) as u8;
                n += 1;
                j += 1;
            }
            if hasta <= dentro {
                continue;
            }
            paso = (en(largo - 1) - en(largo - 2)).max(1);
            while j < hasta && n < total {
                tabla[n] = (en(largo - 1) + (j - dentro) * paso).min(127) as u8;
                n += 1;
                j += 1;
            }
        }
        for g in curvas.max(1)..4 {
            limites[g] = limites[g - 1];
        }
        let ultimo = tabla[n.saturating_sub(1)];
        tabla[n..].fill(ultimo);
        self.r.escribir(
            r::PHY_TPC_RG5,
            sm(solape as u32, r::PHY_TPC_RG5_PD_GAIN_OVERLAP)
                | sm(limites[0] as u32, r::PHY_TPC_RG5_PD_GAIN_BOUNDARY_1)
                | sm(limites[1] as u32, r::PHY_TPC_RG5_PD_GAIN_BOUNDARY_2)
                | sm(limites[2] as u32, r::PHY_TPC_RG5_PD_GAIN_BOUNDARY_3)
                | sm(limites[3] as u32, r::PHY_TPC_RG5_PD_GAIN_BOUNDARY_4),
        );
    }

    fn escribir_tabla_de_potencia(&mut self, modo: usize, tipo: Tipo) {
        if tipo == Tipo::PotenciaAPdadc {
            let curvas = u32::from(self.ee.curvas[modo].min(3));
            let idx = self.ee.indice_de_curva[modo];
            let campos = [r::PHY_TPC_RG1_PDGAIN_1, r::PHY_TPC_RG1_PDGAIN_2, r::PHY_TPC_RG1_PDGAIN_3];
            let mut v = self.r.leer(r::PHY_TPC_RG1);
            v &= !(campos[0] | campos[1] | campos[2] | r::PHY_TPC_RG1_NUM_PD_GAIN);
            v |= sm(curvas, r::PHY_TPC_RG1_NUM_PD_GAIN);
            for (g, m) in campos.into_iter().enumerate().take(curvas as usize) {
                v |= sm(u32::from(idx[g]), m);
            }
            self.r.escribir(r::PHY_TPC_RG1, v);
            for (i, c) in (0..32u32).zip(self.pot.tabla.chunks_exact(4)) {
                self.r.escribir(r::PHY_PDADC_TXPOWER_BASE + (i << 2), u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
        } else {
            for (i, c) in (0..32u32).zip(self.pot.tabla.chunks_exact(2)) {
                let v = (u32::from(c[0]) << 8 | 0xff) & 0xffff | ((u32::from(c[1]) << 8 | 0xff) & 0xffff) << 16;
                self.r.escribir(r::PHY_PCDAC_TXPOWER_BASE + (i << 2), v);
            }
        }
    }

    /// Recorta el máximo del canal al borde de banda de la tabla regulatoria.
    fn limite_regulatorio(&self, mhz: u16, modo: usize) -> i32 {
        let max = self.pot.max;
        let letra = match modo {
            MODO_B => 1,
            MODO_G => 2,
            _ => 0,
        };
        let propio = self.pot.grupo_ctl[usize::from(mhz >= 4000)];
        let grupos: &[u8] = if propio == grupo::NINGUNO {
            &[grupo::FCC, grupo::ETSI, grupo::MKK]
        } else {
            core::slice::from_ref(&propio)
        };
        let mut limite = max;
        for &g in grupos {
            let Some(i) = self.ee.ctls.iter().position(|&c| c == g | letra) else {
                continue;
            };
            let Some(bordes) = self.ee.bordes.get(i) else {
                continue;
            };
            if let Some(&(_, p)) = bordes.iter().find(|&&(f, p)| f != 0 && f >= mhz && p != 0) {
                limite = limite.min(4 * i32::from(p).min(max / 4));
            }
        }
        limite
    }

    fn potencias_por_velocidad(&mut self, mhz: u16, modo: usize, maximo: i32) -> Result<(), Fallo> {
        let (a, b): (&Objetivo, &Objetivo) = rodean(&self.ee.objetivos[modo], mhz, |o| o.mhz)
            .ok_or_else(|| Fallo::protocolo("la EEPROM no trae potencias objetivo de este modo"))?;
        let en = |v0: u16, v1: u16| {
            entre(i32::from(mhz), i32::from(a.mhz), i32::from(b.mhz), i32::from(v0), i32::from(v1))
        };
        let tope = (i32::from(self.pot.limite) * 2).min(maximo) / 2;
        let base = tope.min(en(a.p6_24, b.p6_24));
        let p36 = base.min(en(a.p36, b.p36));
        let p48 = base.min(en(a.p48, b.p48));
        let p54 = base.min(en(a.p54, b.p54));
        let mut tasas = [base, base, base, base, base, p36, p48, p54, base, p36, p36, p48, p48, p54, p54, base];
        if modo == MODO_G && self.phy_rev < PHY_5212A {
            for t in &mut tasas[8..] {
                *t -= i32::from(self.pot.cck_gainf_delta);
            }
        }
        self.pot.ofdm = tasas[7].clamp(0, 63) as u8;
        for (destino, v) in self.pot.tasas.iter_mut().zip(tasas) {
            *destino = (v + self.pot.desplazamiento).clamp(0, 63) as u8;
        }
        Ok(())
    }

    fn registro_de_tasas(&mut self, reg: u32, cuales: [usize; 4]) {
        let v = cuales
            .iter()
            .enumerate()
            .fold(0, |v, (i, &t)| v | u32::from(self.pot.tasas[t] & 0x3f) << (8 * i));
        self.r.escribir(reg, v);
    }

    /// Escribe en la banda base la potencia del canal.
    pub fn potencia_iniciar(&mut self, mhz: u16, modo: usize) -> Result<(), Fallo> {
        let Some(tipo) = self.tipo_de_tabla() else {
            return Ok(());
        };
        // Las tablas iniciales pisan el solape entre curvas: en PDADC se
        // recalcula siempre.
        if self.pot.para != Some((mhz, modo)) || tipo == Tipo::PotenciaAPdadc {
            self.tabla_de_canal(mhz, modo, tipo)?;
        }
        self.escribir_tabla_de_potencia(modo, tipo);
        let maximo = self.limite_regulatorio(mhz, modo);
        self.potencias_por_velocidad(mhz, modo, maximo)?;
        self.registro_de_tasas(r::PHY_TXPOWER_RATE1, [0, 1, 2, 3]);
        self.registro_de_tasas(r::PHY_TXPOWER_RATE2, [4, 5, 6, 7]);
        self.registro_de_tasas(r::PHY_TXPOWER_RATE3, [8, 15, 9, 10]);
        self.registro_de_tasas(r::PHY_TXPOWER_RATE4, [11, 12, 13, 14]);
        self.r.escribir(r::PHY_TXPOWER_RATE_MAX, 63);
        Ok(())
    }

    /// La potencia máxima actual en dBm, para informar.
    pub fn potencia_actual(&self) -> i32 {
        (i32::from(self.pot.tasas[0]) - self.pot.desplazamiento) / 2
    }
}
