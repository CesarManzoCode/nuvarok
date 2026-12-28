//! Los ajustes que siguen a lo que se oye, una vez por segundo: la ganancia
//! inicial según las falsas alarmas y la señal (DIG), el umbral de detección de
//! CCK, el umbral de canal ocupado (EDCCA), las tasas de respuesta, en el
//! 8822C por qué cadena sale un solo flujo y, en 8812A, 8821A, 8814A y 8822C, el
//! ajuste del cristal al desvío de frecuencia de lo que manda el punto.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{aplicar, campo};
use crate::r8822c;

/// Códigos de norma de las tablas de límites.
const NORMA_JAPON: u8 = 1;
const NORMA_EUROPA: u8 = 2;
const NORMA_REINO_UNIDO: u8 = 11;

/// Ganancia inicial para oír lo más lejos posible, como al recorrer canales.
const IGI_COBERTURA: u8 = 0x1c;
/// Umbrales CCK de tipo 1, por nivel.
const PD_TIPO_1: [u8; 5] = [0x40, 0x83, 0xcd, 0xdd, 0xed];
/// Umbrales CCK de tipo 2, por nivel.
const PD_TIPO_2: [u32; 5] = [3, 7, 13, 13, 13];

/// Desvío (kHz) a partir del que se empieza a corregir el cristal, en el que se
/// deja de hacerlo y que ha de superar cada paso.
const DESVIO_EMPEZAR: u32 = 20;
const DESVIO_PARAR: u32 = 10;
const DESVIO_PASO: i32 = 10;
/// Falsas alarmas hasta las que, perdiendo balizas, se abre la recepción.
const FALSAS_SIN_BALIZAS: u32 = 750;

/// Lo que se sabe del enlace en esta vuelta.
pub struct Enlace {
    /// La señal más débil entre las estaciones, de 0 a 100 (dBm + 100).
    pub senal_min: Option<u8>,
    /// La tasa de envío más baja de las estaciones, como la numera el chip.
    pub tasa_min: Option<u8>,
    pub g5: bool,
    /// La norma que rige en el país.
    pub norma: u8,
    /// Se transmite y se recibe con las dos cadenas.
    pub dos_cadenas: bool,
    /// Conectado como estación a un punto, sin más.
    pub unica: bool,
    /// El valor del cristal grabado de fábrica.
    pub cristal_de_fabrica: u8,
    /// Hay un Bluetooth encendido en la placa.
    pub bluetooth: bool,
    /// Llegan menos de la mitad de las balizas del punto.
    pub sin_balizas: bool,
}

#[derive(Default)]
pub struct Dinamico {
    /// Las cuatro últimas ganancias y sus falsas alarmas, la más nueva antes.
    igi: [u8; 4],
    falsas: [u32; 4],
    /// Si cada ganancia subió respecto de la anterior.
    subidas: u8,
    /// Señal con la que se detuvo una oscilación y vueltas que lleva parada.
    amortiguado: Option<(u8, u8)>,
    senal_previa: Option<u8>,
    falsas_cck: Option<u32>,
    nivel_cck: [[u8; 2]; 2],
    cck_de_fabrica: u32,
    /// Suma y cuenta de la señal de cada cadena en las tramas de las estaciones.
    senal_cadena: [(u32, u32); 2],
    por_la_b: bool,
    /// El valor del cristal puesto; `None`, el de fábrica.
    cristal: Option<u8>,
    ajustando: bool,
    /// Suma y cuenta del desvío de cada cadena desde la vuelta anterior.
    desvios: [(i32, u32); 2],
}

fn escribir_igi(e: &mut Equipo, caminos: usize, igi: u8) {
    let v = u32::from(igi);
    match e.chip() {
        Chip::R8723d | Chip::R8703b => {
            campo(e, 0x0a0c, 0x3f00, v >> 1);
            campo(e, 0x0c50, 0x7f, v);
        }
        Chip::R8822c => {
            campo(e, 0x1d70, 0x7f, v);
            campo(e, 0x1d70, 0x7f00, v);
        }
        _ => {
            // El 8814A lleva la ganancia de sus cuatro radios.
            let radios = if e.chip() == Chip::R8814a { 4 } else { caminos.max(1) };
            for &registro in [0x0c50, 0x0e50, 0x1850, 0x1a50].iter().take(radios) {
                campo(e, registro, 0x7f, v);
            }
        }
    }
}

/// Las falsas alarmas desde la vuelta anterior: (total, las de CCK). Deja los
/// contadores a cero.
fn falsas_alarmas(e: &mut Equipo) -> (u32, u32) {
    let par = |v: u32| (v & 0xffff) + (v >> 16);
    match e.chip() {
        Chip::R8723d | Chip::R8703b => {
            aplicar(e, &[(0x0c00, 1 << 31, 1), (0x0d00, 1 << 31, 1), (0x0a2c, 1 << 12, 1), (0x0a2c, 1 << 14, 1)]);
            let cck = (e.regs.l32(0x0a5c) & 0xff) + (e.regs.campo32(0x0a58, 0xff00_0000) << 8);
            let tipo1 = e.regs.l32(0x0cf0);
            let tipo2 = e.regs.l32(0x0da0);
            let tipo3 = e.regs.l32(0x0da4);
            let tipo4 = e.regs.l32(0x0da8);
            let ofdm = par(tipo1) + (tipo2 >> 16) + par(tipo3) + (tipo4 & 0xffff);
            aplicar(e, &[
                (0x0c0c, 1 << 31, 1),
                (0x0c0c, 1 << 31, 0),
                (0x0d00, 1 << 27, 1),
                (0x0d00, 1 << 27, 0),
                (0x0c00, 1 << 31, 0),
                (0x0d00, 1 << 31, 0),
                (0x0a2c, 0x3000, 0),
                (0x0a2c, 0x3000, 2),
                (0x0a2c, 0xc000, 0),
                (0x0a2c, 0xc000, 2),
                (0x0f14, 1 << 16, 1),
                (0x0f14, 1 << 16, 0),
            ]);
            (cck + ofdm, cck)
        }
        Chip::R8822c => {
            let hay_cck = e.regs.l32(0x1c3c) & (1 << 1) != 0;
            let cck = u32::from(e.regs.l16(0x1a5c));
            let mut ofdm = e.regs.l32(0x2d04) >> 16;
            ofdm += par(e.regs.l32(0x2d08));
            ofdm += e.regs.l32(0x2d0c) & 0xffff;
            ofdm += par(e.regs.l32(0x2d10));
            ofdm += par(e.regs.l32(0x2d20));
            aplicar(e, &[(0x1a2c, 0xc000, 0), (0x1a2c, 0xc000, 2), (0x1a2c, 0x3000, 0), (0x1a2c, 0x3000, 2)]);
            e.regs.quitar32(0x1d2c, 1 << 31);
            e.regs.poner32(0x1eb4, 1 << 25);
            e.regs.quitar32(0x1eb4, 1 << 25);
            e.regs.poner32(0x1d2c, 1 << 31);
            (ofdm + if hay_cck { cck } else { 0 }, cck)
        }
        _ => {
            let hay_cck = e.regs.l32(0x0808) & (1 << 28) != 0;
            let cck = u32::from(e.regs.l16(0x0a5c));
            let ofdm = u32::from(e.regs.l16(0x0f48));
            e.regs.poner32(0x09a4, 1 << 17);
            e.regs.quitar32(0x09a4, 1 << 17);
            e.regs.quitar32(0x0a2c, 1 << 15);
            e.regs.poner32(0x0a2c, 1 << 15);
            e.regs.poner32(0x0b58, 1);
            e.regs.quitar32(0x0b58, 1);
            (ofdm + if hay_cck { cck } else { 0 }, cck)
        }
    }
}

/// En qué escalón de señal (0 a 6) está una estación, con histéresis para no
/// ir y venir en el borde.
pub fn nivel_de_senal(anterior: u8, senal: u8) -> u8 {
    const TOPES: [u8; 7] = [20, 34, 38, 42, 46, 50, 100];
    TOPES
        .iter()
        .enumerate()
        .position(|(i, &t)| senal < if i >= usize::from(anterior) { t + 3 } else { t })
        .unwrap_or(0) as u8
}

/// Quita a una estación que se oye bien las tasas lentas que ya no necesita,
/// sin dejarla sin ninguna.
pub fn mascara_por_senal(mascara: u64, nivel: u8) -> u64 {
    const CCK_Y_OFDM: u64 = 0xfff;
    // Con solo CCK no hay de dónde quitar.
    if mascara & !0xf == 0 {
        return mascara;
    }
    let admitidas = match nivel {
        0 => return mascara,
        1 => 0xffff_ffff_ffff_fff0,
        2 => 0xffff_ffff_ffff_efe0,
        3 => 0xffff_ffff_ffff_cfc0,
        4 => 0xffff_ffff_ffff_8f80,
        _ => 0xffff_ffff_ffff_0f00,
    };
    let mut quedan = mascara & admitidas;
    if quedan & !CCK_Y_OFDM == 0 {
        quedan |= mascara & !CCK_Y_OFDM;
    }
    if quedan == 0 {
        quedan = mascara & CCK_Y_OFDM;
    }
    quedan
}

/// Las tasas de respuesta que admite una tasa de envío.
fn mascara_de_respuesta(tasa: u8) -> u32 {
    let base: u8 = match tasa {
        0x36.. => 0x36,
        0x2c.. => 0x2c,
        0x24.. => 0x24,
        0x1c.. => 0x1c,
        0x14.. => 0x14,
        0x0c.. => 0x0c,
        0x04.. => 0x04,
        _ => 0,
    };
    let mut orden = u32::from(tasa - base);
    if tasa >= 0x0c || orden == 0 {
        orden += 1;
    }
    ((1u64 << (orden + 4).min(32)) - 1) as u32
}

fn umbral_de_ocupado(e: &mut Equipo, alto: i16, bajo: i16) {
    if e.chip() == Chip::R8822c {
        campo(e, 0x084c, 0x00ff_0000, (alto + 0x80) as u32 & 0xff);
        campo(e, 0x084c, 0xff00_0000, (bajo + 0x80) as u32 & 0xff);
    } else {
        campo(e, 0x08a4, 0x00ff, alto as u32 & 0xff);
        campo(e, 0x08a4, 0xff00, bajo as u32 & 0xff);
    }
}

impl Dinamico {
    /// Se llama con el chip recién encendido y sus tablas puestas.
    pub fn nuevo(e: &mut Equipo) -> Dinamico {
        let registro = if e.chip() == Chip::R8822c { 0x1d70 } else { 0x0c50 };
        let igi = e.regs.campo32(registro, 0x7f) as u8;
        match e.chip() {
            Chip::R8822b => {
                umbral_de_ocupado(e, 0x7f, 0x7f);
                e.regs.quitar32(0x0520, 1 << 15);
                e.regs.poner32(0x0524, 1 << 11);
                campo(e, 0x0944, 0x3000_0000, 1);
                campo(e, 0x08a0, 0x3, 0);
                e.regs.poner32(0x08dc, 1 << 5);
            }
            Chip::R8822c => {
                umbral_de_ocupado(e, -1, -1);
                e.regs.quitar32(0x0520, 1 << 15);
                e.regs.poner32(0x0524, 1 << 11);
                e.regs.quitar32(0x0844, 0x6000_0000);
            }
            _ => {}
        }
        Dinamico { igi: [igi; 4], cck_de_fabrica: u32::from(e.regs.l8(0x0aaa) & 0x1f), ajustando: true, ..Dinamico::default() }
    }

    /// Vuelve a escribir la ganancia tras sintonizar, que la pisa con la de las
    /// tablas.
    pub fn reponer(&self, e: &mut Equipo, caminos: usize) {
        escribir_igi(e, caminos, self.igi[0]);
    }

    /// Mientras se recorren canales se oye lo más lejos posible.
    pub fn recorrido(&self, e: &mut Equipo, caminos: usize, si: bool) {
        escribir_igi(e, caminos, if si { IGI_COBERTURA } else { self.igi[0] });
    }

    /// La señal por cadena de una trama de una estación propia.
    pub fn oida(&mut self, senal: [i8; 4]) {
        for (acumulado, &dbm) in self.senal_cadena.iter_mut().zip(&senal) {
            if dbm != 0 {
                acumulado.0 = acumulado.0.saturating_add((i16::from(dbm) + 100).clamp(0, 100) as u32);
                acumulado.1 = acumulado.1.saturating_add(1);
            }
        }
    }

    /// El desvío de frecuencia de una trama del punto.
    pub fn desvio(&mut self, por_cadena: [i8; 2]) {
        for (acumulado, &v) in self.desvios.iter_mut().zip(&por_cadena) {
            acumulado.0 = acumulado.0.saturating_add(i32::from(v));
            acumulado.1 = acumulado.1.saturating_add(1);
        }
    }

    /// Lleva el cristal hacia la frecuencia del punto, un paso por vuelta. Sin
    /// un punto al que seguir vuelve al de fábrica; en el 8822C también con el
    /// Bluetooth encendido, que comparte el cristal.
    fn cristal(&mut self, e: &mut Equipo, caminos: usize, x: &Enlace) {
        let chip = e.chip();
        let maximo: u8 = match chip {
            Chip::R8822c => 0x7f,
            Chip::R8812a | Chip::R8821a | Chip::R8814a => 0x3f,
            _ => return,
        };
        let desvios = core::mem::take(&mut self.desvios);
        let fabrica = x.cristal_de_fabrica & maximo;
        let puesto = self.cristal.unwrap_or(fabrica);
        let nuevo = if !x.unica {
            self.ajustando = true;
            match puesto.cmp(&fabrica) {
                core::cmp::Ordering::Greater => puesto - 1,
                core::cmp::Ordering::Less => puesto + 1,
                core::cmp::Ordering::Equal => puesto,
            }
        } else {
            if desvios[0].1 == 0 {
                return;
            }
            // El informe cuenta en pasos de 2,5 kHz.
            let n = caminos.clamp(1, 2);
            let suma: i32 = desvios
                .iter()
                .take(n)
                .map(|&(suma, cuantas)| {
                    let khz = suma.saturating_mul(2).saturating_add(suma >> 1);
                    khz.checked_div(cuantas.min(i32::MAX as u32) as i32).unwrap_or(0)
                })
                .fold(0i32, |a, b| a.saturating_add(b));
            let media = suma / n as i32;
            if self.ajustando {
                self.ajustando = media.unsigned_abs() > DESVIO_PARAR;
            } else {
                self.ajustando = media.unsigned_abs() > DESVIO_EMPEZAR;
            }
            if chip == Chip::R8822c && x.bluetooth {
                self.ajustando = false;
                fabrica
            } else if self.ajustando && media > DESVIO_PASO {
                puesto.saturating_add(1).min(maximo)
            } else if self.ajustando && media < -DESVIO_PASO {
                puesto.saturating_sub(1)
            } else {
                puesto
            }
        };
        if nuevo == puesto {
            return;
        }
        self.cristal = Some(nuevo);
        let v = u32::from(nuevo);
        match chip {
            Chip::R8812a => campo(e, 0x002c, 0x7ff8_0000, v | v << 6),
            Chip::R8821a => campo(e, 0x002c, 0x00ff_f000, v | v << 6),
            Chip::R8814a => campo(e, 0x002c, 0x07ff_8000, v | v << 6),
            _ => campo(e, 0x1040, 0x00ff_fc00, v | v << 7),
        }
    }

    /// `true` si la ganancia va y viene y conviene dejarla quieta.
    fn oscila(&mut self, senal: u8) -> bool {
        if let Some((con, vueltas)) = self.amortiguado {
            if senal.abs_diff(con) > 3 || vueltas > 20 {
                self.amortiguado = None;
                return false;
            }
            self.amortiguado = Some((con, vueltas + 1));
            return true;
        }
        let [i0, i1, i2, i3] = self.igi;
        let [f0, f1, f2, f3] = self.falsas;
        let (bajas, altas) = (|f: u32| f < 250, |f: u32| f > 500);
        let oscila = match self.subidas & 0xf {
            0b0101 => i0 >= i1.saturating_add(2) && i2 >= i3.saturating_add(2) && altas(f0) && bajas(f1) && altas(f2) && bajas(f3),
            0b1001 => i0 >= i1.saturating_add(4) && i3 >= i2.saturating_add(2) && altas(f0) && bajas(f1) && bajas(f2) && altas(f3),
            _ => false,
        };
        if oscila {
            self.amortiguado = Some((senal, 0));
        }
        oscila
    }

    fn ganancia(&mut self, e: &mut Equipo, caminos: usize, senal: Option<u8>, falsas: u32, sin_balizas: bool) {
        if self.oscila(senal.unwrap_or(u8::MAX)) {
            return;
        }
        let minima: u8 = match e.chip() {
            Chip::R8822b | Chip::R8821c | Chip::R8814a => 0x1c,
            _ => 0x20,
        };
        let anterior = self.igi[0];
        // Umbrales de falsas alarmas, del más alto al más bajo, y el paso de
        // cada uno (con 2 de más, que se restan al final).
        let (umbrales, pasos): ([u32; 3], [u8; 3]) = match senal {
            Some(s) if self.senal_previa.is_some_and(|p| p > s) => ([750, 500, 250], [6, 4, 2]),
            Some(_) => ([750, 500, 250], [4, 3, 2]),
            None => ([5000, 4000, 2000], [4, 3, 2]),
        };
        let paso = umbrales.iter().zip(pasos).find(|&(&u, _)| falsas > u).map_or(0, |(_, p)| p);
        let propuesta = anterior.saturating_add(paso).saturating_sub(2);
        let (piso, techo) = match senal {
            Some(s) => {
                let s = s.max(minima);
                let piso = s.clamp(minima, 0x40);
                let maximo = s.saturating_add(15).min(0x5a);
                (piso, piso.saturating_add(15).clamp(minima, maximo))
            }
            None => (0x1c, 0x2a),
        };
        let mut nueva = propuesta.clamp(piso, techo.max(piso));
        // Al 8812A que pierde balizas, sobre todo en 5 GHz, se le abre la
        // recepción del todo.
        if e.chip() == Chip::R8812a && sin_balizas && senal.is_some() && falsas < FALSAS_SIN_BALIZAS {
            nueva = IGI_COBERTURA;
        }
        self.subidas = (self.subidas << 1) | u8::from(nueva > anterior);
        self.igi = [nueva, self.igi[0], self.igi[1], self.igi[2]];
        self.falsas = [falsas, self.falsas[0], self.falsas[1], self.falsas[2]];
        if nueva != anterior {
            escribir_igi(e, caminos, nueva);
        }
    }

    /// El umbral de detección de CCK: más exigente cuanto mejor se oye.
    fn deteccion_cck(&mut self, e: &mut Equipo, senal: Option<u8>, falsas_cck: u32) {
        let media = self.falsas_cck.map_or(falsas_cck, |m| (m.saturating_mul(3).saturating_add(falsas_cck)) >> 2);
        self.falsas_cck = Some(media);
        let chip = e.chip();
        if matches!(chip, Chip::R8822b | Chip::R8703b) {
            return;
        }
        let tipo_1 = matches!(chip, Chip::R8812a | Chip::R8821a | Chip::R8814a);
        let nivel: Option<usize> = match senal {
            // Los de tipo 1 miran solo la señal cuando hay enlace.
            Some(s) if tipo_1 => match s {
                61.. => Some(3),
                36.. => Some(2),
                21.. if media > 500 => Some(2),
                21.. if media < 250 => Some(1),
                21.. => None,
                _ => Some(1),
            },
            Some(s) => {
                let igi = self.igi[0];
                if igi > 0x38 && s > 32 {
                    Some(4)
                } else if igi > 0x2a && s > 32 {
                    Some(3)
                } else if igi > 0x24 || s > 24 {
                    Some(2)
                } else if media > 1000 {
                    Some(1)
                } else if media < 500 {
                    Some(0)
                } else {
                    None
                }
            }
            None if media > 1000 => Some(1),
            None if media < 500 => Some(0),
            None => None,
        };
        let Some(nivel) = nivel else { return };
        let (ancho, rx) = if chip == Chip::R8822c {
            (e.regs.campo32(0x09b0, 0xc) as usize, e.regs.campo32(0x1a2c, 0x0006_0000) as usize)
        } else {
            (0, 0)
        };
        let Some(puesto) = self.nivel_cck.get_mut(ancho).and_then(|a| a.get_mut(rx)) else {
            return;
        };
        let antes = usize::from(*puesto);
        if antes == nivel {
            return;
        }
        *puesto = nivel as u8;
        self.falsas_cck = None;
        match chip {
            Chip::R8822c => {
                const PD: [i32; 5] = [0, 2, 4, 6, 8];
                const CS: [i32; 5] = [0, 2, 2, 2, 4];
                let dif = |t: &[i32; 5]| t.get(nivel).copied().unwrap_or(0) - t.get(antes).copied().unwrap_or(0);
                let registro_pd = if ancho == 0 { 0x1ac8 } else { 0x1acc };
                let mascara_pd = if rx == 0 { 0x00ff } else { 0xff00 };
                let mascara_cs = match (ancho, rx) {
                    (0, 0) => 0x1f,
                    (0, _) => 0x3e0,
                    (_, 0) => 0x01f0_0000,
                    _ => 0x3e00_0000,
                };
                let pd = (e.regs.campo32(registro_pd, mascara_pd) as i32 + dif(&PD)).clamp(0, 255) as u32;
                let cs = e.regs.campo32(0x1ad0, mascara_cs) as i32 + dif(&CS);
                // 27 y 29 no son valores que el chip acepte.
                let cs = match cs {
                    27 | 29 => cs + 1,
                    _ => cs.clamp(0, 31),
                } as u32;
                campo(e, registro_pd, mascara_pd, pd);
                campo(e, 0x1ad0, mascara_cs, cs);
            }
            Chip::R8723d | Chip::R8821c => {
                campo(e, 0x0a08, 0x003f_0000, PD_TIPO_2.get(nivel).copied().unwrap_or(3));
                campo(e, 0x0aa8, 0x001f_0000, self.cck_de_fabrica + nivel as u32 * 2);
            }
            _ => e.regs.e8(0x0a0a, PD_TIPO_1.get(nivel).copied().unwrap_or(0x40)),
        }
    }

    /// El umbral de canal ocupado sigue a la ganancia, con el tope que ponga la
    /// norma del país.
    fn ocupado(&self, e: &mut Equipo, x: &Enlace) {
        let chip = e.chip();
        if !matches!(chip, Chip::R8822b | Chip::R8822c) {
            return;
        }
        let igi = i16::from(self.igi[0]);
        let normal = (igi + 8).max(48);
        let inicial: Option<i16> = match x.norma {
            NORMA_EUROPA | NORMA_REINO_UNIDO => Some(if chip == Chip::R8822c { 45 } else { 36 }),
            NORMA_JAPON => Some(60),
            _ => None,
        };
        let (alto, bajo) = match inicial {
            None => (normal, normal - 8),
            Some(_) if chip == Chip::R8822b && !x.g5 && x.norma != NORMA_JAPON => {
                let alto = normal.min(50);
                (alto, alto - 7)
            }
            Some(inicial) => {
                let alto = if chip == Chip::R8822c {
                    if igi < inicial - 12 { igi + 12 } else { inicial }
                } else {
                    igi.min(inicial)
                };
                (alto, alto - 7)
            }
        };
        umbral_de_ocupado(e, alto.min(127), bajo.min(127));
    }

    /// Un solo flujo sale por la cadena que mejor se oye.
    fn diversidad(&mut self, e: &mut Equipo, x: &Enlace) {
        let [a, b] = core::mem::take(&mut self.senal_cadena);
        if e.chip() != Chip::R8822c || !x.dos_cadenas || x.senal_min.is_none() {
            self.por_la_b = false;
            return;
        }
        let media = |(suma, n): (u32, u32)| suma.checked_div(n).unwrap_or(0);
        let (a, b) = (media(a), media(b));
        if a != b && (b > a) != self.por_la_b {
            self.por_la_b = b > a;
            r8822c::un_flujo_por(e, self.por_la_b);
        }
    }

    pub fn vuelta(&mut self, e: &mut Equipo, caminos: usize, x: &Enlace) -> Result<(), Fallo> {
        let (falsas, falsas_cck) = falsas_alarmas(e);
        self.ganancia(e, caminos, x.senal_min, falsas, x.sin_balizas);
        self.cristal(e, caminos, x);
        if !x.g5 {
            self.deteccion_cck(e, x.senal_min, falsas_cck);
        }
        if let Some(tasa) = x.tasa_min {
            let de_banda = if x.g5 { 0x150 } else { 0x15f };
            campo(e, 0x0440, 0x000f_ffff, de_banda & mascara_de_respuesta(tasa));
        }
        self.diversidad(e, x);
        self.ocupado(e, x);
        self.senal_previa = x.senal_min;
        e.regs.comprobar("ajustar la recepción")
    }
}
