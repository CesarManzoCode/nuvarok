//! El sintonizador de silicio NXP TDA18271HD (revisiones C1 y C2), en
//! recepción digital. La C2 mide al encenderlo sus filtros de seguimiento y los
//! corrige por temperatura; la C1 los calibra en cada canal. Cuelga del paso
//! I²C del demodulador, que abre quien lo llama.

use controlador::{Fallo, espera};

use crate::comun::{Bus, argumento};
use crate::tda18271tablas as t;

const REGISTROS: usize = 39;
const ID: usize = 0x00;
const TM: usize = 0x01;
const EP1: usize = 0x03;
const EP2: usize = 0x04;
const EP3: usize = 0x05;
const EP4: usize = 0x06;
const EP5: usize = 0x07;
const CPD: usize = 0x08;
const MPD: usize = 0x0c;
const EB1: usize = 0x10;
const EB4: usize = 0x13;
const EB7: usize = 0x16;
const EB9: usize = 0x18;
const EB10: usize = 0x19;
const EB12: usize = 0x1b;
const EB13: usize = 0x1c;
const EB14: usize = 0x1d;
const EB16: usize = 0x1f;
const EB17: usize = 0x20;
const EB18: usize = 0x21;
const EB19: usize = 0x22;
const EB20: usize = 0x23;
const EB21: usize = 0x24;
const EB22: usize = 0x25;
const EB23: usize = 0x26;

/// El canal que se pide: frecuencia intermedia, modo de control automático y
/// filtro.
#[derive(Clone, Copy)]
pub struct Norma {
    pub fi_khz: u32,
    agc: u8,
    norma: u8,
}

const fn norma(fi_khz: u32, agc: u8, norma: u8) -> Norma {
    Norma { fi_khz, agc, norma }
}

/// DVB-T y T2 de 6, 7 y 8 MHz, y cable de 6, 7 y 8 MHz, por revisión.
const NORMAS: [[Norma; 6]; 2] = [
    [norma(3300, 3, 4), norma(3800, 3, 5), norma(4300, 3, 6), norma(4000, 3, 5), norma(4500, 3, 6), norma(5000, 3, 7)],
    [norma(3300, 3, 4), norma(3500, 3, 4), norma(4000, 3, 5), norma(4000, 3, 5), norma(4500, 3, 6), norma(5000, 3, 7)],
];
const NIVEL_FI: u8 = 1;
const TECHO_AGC: u8 = 0x37;

/// Una banda de los filtros de seguimiento: hasta dónde llega (kHz), dónde se
/// mide y la recta de corrección que salió.
#[derive(Clone, Copy)]
struct Banda {
    tope: u32,
    medir: [u32; 3],
    rf: [u32; 3],
    a1: i32,
    b1: i32,
    a2: i32,
    b2: i32,
}

const fn banda(tope: u32, medir: [u32; 3]) -> Banda {
    Banda { tope, medir, rf: [0; 3], a1: 0, b1: 0, a2: 0, b2: 0 }
}

const BANDAS: [Banda; 7] = [
    banda(47_900, [46_000, 0, 0]),
    banda(61_100, [52_200, 0, 0]),
    banda(152_600, [70_100, 136_800, 0]),
    banda(164_700, [156_700, 0, 0]),
    banda(203_500, [186_250, 0, 0]),
    banda(457_800, [230_000, 345_000, 426_000]),
    banda(865_000, [489_500, 697_500, 842_000]),
];

/// Para la búsqueda de potencia: (tope en kHz, umbral, margen).
const BUSQUEDA: [(u32, u8, u32); 12] = [
    (46_000, 0x04, 1800), (52_200, 0x0a, 1500), (70_100, 0x01, 4000), (136_800, 0x18, 4000), (156_700, 0x18, 4000),
    (186_250, 0x0a, 4000), (230_000, 0x0a, 4000), (345_000, 0x18, 4000), (426_000, 0x0e, 4000), (489_500, 0x1e, 4000),
    (697_500, 0x32, 4000), (842_000, 0x3a, 4000),
];

/// Lo que marca el termómetro en la escala baja; la alta son 32 más.
const TEMPERATURAS: [i32; 16] = [60, 62, 66, 64, 74, 72, 68, 70, 90, 88, 84, 86, 76, 78, 82, 80];

/// El valor de la banda de `tabla` que contiene `hz`, y si cae dentro de ella.
fn buscar_banda(tabla: &[(u32, u8)], hz: u32) -> (u8, bool) {
    match tabla.iter().find(|e| e.0 * 1000 >= hz) {
        Some(e) => (e.1, true),
        None => (tabla.last().map_or(0, |e| e.1), false),
    }
}

fn buscar_pll(tabla: &[(u32, u8, u8)], hz: u32) -> Result<(u8, u8), Fallo> {
    tabla.iter().find(|e| e.0 * 1000 >= hz).map(|e| (e.1, e.2)).ok_or_else(|| argumento("el sintonizador no llega a esa frecuencia"))
}

pub struct Tda18271 {
    dir: u8,
    c2: bool,
    r: [u8; REGISTROS],
    calibrado: bool,
    bandas: [Banda; 7],
    /// Temperatura a la que se midieron los filtros.
    temperatura: i32,
}

impl Tda18271 {
    pub fn buscar(bus: &mut dyn Bus, dir: u8) -> Result<Tda18271, Fallo> {
        let mut x = Tda18271 { dir, c2: false, r: [0; REGISTROS], calibrado: false, bandas: BANDAS, temperatura: 0 };
        x.leer_basicos(bus)?;
        x.c2 = match x.r[ID] & 0x7f {
            3 => false,
            4 => true,
            v => return Err(Fallo::no_soportado(&alloc::format!("el sintonizador de identidad {v:#04x} como TDA18271"))),
        };
        Ok(x)
    }

    pub fn norma(&self, cable: bool, ancho_hz: u32) -> Norma {
        let i = match ancho_hz {
            0..=6_000_000 => 0,
            6_000_001..=7_000_000 => 1,
            _ => 2,
        } + if cable { 3 } else { 0 };
        NORMAS[usize::from(self.c2)][i]
    }

    fn leer_basicos(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        bus.preguntar(self.dir, 0, &mut self.r[..16])
    }

    /// Los 39, menos los que solo se escriben.
    fn leer_todo(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let mut leidos = [0u8; REGISTROS];
        bus.preguntar(self.dir, 0, &mut leidos)?;
        for (i, v) in leidos.into_iter().enumerate() {
            if ![EB9, EB16, EB17, EB19, EB20].contains(&i) {
                self.r[i] = v;
            }
        }
        Ok(())
    }

    fn escribir(&self, bus: &mut dyn Bus, desde: usize, cuantos: usize) -> Result<(), Fallo> {
        let mut b = [0u8; REGISTROS + 1];
        let fin = (desde + cuantos).min(REGISTROS);
        let n = fin.saturating_sub(desde);
        b[0] = desde as u8;
        b[1..1 + n].copy_from_slice(&self.r[desde..fin]);
        bus.enviar(self.dir, &b[..1 + n])
    }

    /// Fuerza o suelta la bomba de carga de uno de los dos PLL.
    fn bomba(&mut self, bus: &mut dyn Bus, calibracion: bool, forzar: bool) -> Result<(), Fallo> {
        let i = if calibracion { EB7 } else { EB4 };
        self.r[i] = (self.r[i] & !0x20) | u8::from(forzar) << 5;
        self.escribir(bus, i, 1)
    }

    /// Reposo (`sm`) y salidas: la de paso va siempre apagada, el cristal no.
    fn reposo(&mut self, bus: &mut dyn Bus, sm: bool, paso_apagado: bool) -> Result<(), Fallo> {
        self.r[EP3] = (self.r[EP3] & !0xe0) | u8::from(sm) << 7 | u8::from(paso_apagado) << 6;
        self.escribir(bus, EP3, 1)
    }

    /// Divisores del PLL principal (`cal` falso) o del de calibración.
    fn pll(&mut self, cal: bool, hz: u32) -> Result<(), Fallo> {
        let tabla: &[(u32, u8, u8)] = match (self.c2, cal) {
            (false, false) => &t::PLL_PRINCIPAL_C1,
            (true, false) => &t::PLL_PRINCIPAL_C2,
            (false, true) => &t::PLL_CAL_C1,
            (true, true) => &t::PLL_CAL_C2,
        };
        let (posterior, d) = buscar_pll(tabla, hz)?;
        let div = ((u64::from(d) * u64::from(hz / 1000)) << 7) / 125;
        let base = if cal { CPD } else { MPD };
        self.r[base] = if cal { posterior } else { posterior & 0x7f };
        self.r[base + 1] = 0x7f & (div >> 16) as u8;
        self.r[base + 2] = (div >> 8) as u8;
        self.r[base + 3] = div as u8;
        Ok(())
    }

    fn filtro_paso(&mut self, hz: u32) {
        self.r[EP1] = (self.r[EP1] & !0x07) | (buscar_banda(&t::FILTRO_PASO, hz).0 & 0x07);
    }

    fn km(&mut self, hz: u32) {
        let tabla: &[(u32, u8)] = if self.c2 { &t::KM_C2 } else { &t::KM_C1 };
        self.r[EB13] = (self.r[EB13] & !0x7c) | (buscar_banda(tabla, hz).0 & 0x7c);
    }

    fn banda_rf(&mut self, hz: u32) {
        self.r[EP2] = (self.r[EP2] & !0xe0) | (buscar_banda(&t::BANDA, hz).0 & 0x07) << 5;
    }

    fn caida(&mut self, hz: u32) {
        self.r[EP2] = (self.r[EP2] & !0x1f) | (buscar_banda(&t::CAIDA, hz).0 & 0x1f);
    }

    /// El byte de calibración de fábrica; `false` si la frecuencia se sale.
    fn cal_de_tabla(&mut self, hz: u32) -> bool {
        let tabla: &[(u32, u8)] = if self.c2 { &t::CAL_C2 } else { &t::CAL_C1 };
        let (v, dentro) = buscar_banda(tabla, hz);
        self.r[EB14] = v;
        dentro
    }

    /// Los registros de arranque y la calibración del rechazo de imagen.
    fn arrancar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let c2 = self.c2;
        let inicio: [u8; REGISTROS] = [
            if c2 { 0x84 } else { 0x83 }, 0x08, 0x80, 0xc6, 0xdf, 0x16, 0x60, 0x80, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, if c2 { 0xfc } else { 0xff }, 0x01, 0x84, 0x41, 0x01, 0x84, 0x40, 0x07, 0x00, 0x00, 0x96,
            if c2 { 0x33 } else { 0x0f }, 0xc1, 0x00, 0x8f, 0x00, 0x00, if c2 { 0x8c } else { 0x00 }, 0x00, 0x20,
            if c2 { 0xb3 } else { 0x33 }, 0x48, 0xb0,
        ];
        self.r = inicio;
        self.escribir(bus, 0, REGISTROS)?;
        // Ganancias de los dos controles automáticos.
        for v in [0x00, 0x03, 0x43, 0x4c] {
            self.r[EB17] = v;
            self.escribir(bus, EB17, 1)?;
        }
        if !c2 {
            for v in [0xa0, 0xa7, 0xe7, 0xec] {
                self.r[EB20] = v;
                self.escribir(bus, EB20, 1)?;
            }
        }
        // Rechazo de imagen, banda baja, media y alta.
        self.r[EP3..EP3 + 11].copy_from_slice(&[0x1f, 0x66, 0x81, 0xcc, 0x6c, 0x00, 0x00, 0xcd, 0x77, 0x08, 0x00]);
        self.escribir(bus, EP3, 11)?;
        if c2 {
            self.bomba(bus, false, true)?;
            espera::pausa_ms(1);
            self.bomba(bus, false, false)?;
        }
        espera::pausa_ms(5);
        self.medir_imagen(bus, &[(EP5, 0x85), (CPD, 0xcb), (CPD + 1, 0x66), (CPD + 2, 0x70)])?;
        for (i, v) in [(EP5, 0x82), (CPD, 0xa8), (CPD + 2, 0x00), (MPD, 0xa9), (MPD + 1, 0x73), (MPD + 2, 0x1a)] {
            self.r[i] = v;
        }
        self.escribir(bus, EP3, 11)?;
        espera::pausa_ms(5);
        self.medir_imagen(bus, &[(EP5, 0x86), (CPD, 0xa8), (CPD + 1, 0x66), (CPD + 2, 0xa0)])?;
        for (i, v) in
            [(EP5, 0x83), (CPD, 0x98), (CPD + 1, 0x65), (CPD + 2, 0x00), (MPD, 0x99), (MPD + 1, 0x71), (MPD + 2, 0xcd)]
        {
            self.r[i] = v;
        }
        self.escribir(bus, EP3, 11)?;
        espera::pausa_ms(5);
        self.medir_imagen(bus, &[(EP5, 0x87), (CPD + 1, 0x65), (CPD + 2, 0x50)])?;
        self.r[EP4] = 0x64;
        self.escribir(bus, EP4, 1)?;
        self.escribir(bus, EP1, 1)
    }

    /// Una banda del rechazo de imagen: la medida buscada y la optimización.
    fn medir_imagen(&mut self, bus: &mut dyn Bus, cambios: &[(usize, u8)]) -> Result<(), Fallo> {
        self.escribir(bus, EP1, 1)?;
        espera::pausa_ms(5);
        for &(i, v) in cambios {
            self.r[i] = v;
        }
        self.escribir(bus, EP3, 7)?;
        espera::pausa_ms(5);
        self.escribir(bus, EP2, 1)?;
        espera::pausa_ms(30);
        Ok(())
    }

    fn temperatura(&mut self, bus: &mut dyn Bus) -> Result<i32, Fallo> {
        self.r[TM] |= 0x10;
        self.escribir(bus, TM, 1)?;
        self.leer_basicos(bus)?;
        let v = self.r[TM];
        // En los extremos de una escala se cambia a la otra.
        if (v & 0x0f == 0x00 && v & 0x20 != 0) || (v & 0x0f == 0x08 && v & 0x20 == 0) {
            self.r[TM] ^= 0x20;
            self.escribir(bus, TM, 1)?;
            espera::pausa_ms(10);
            self.leer_basicos(bus)?;
        }
        let v = self.r[TM];
        let grados = TEMPERATURAS[usize::from(v & 0x0f)] + if v & 0x20 != 0 { 32 } else { 0 };
        self.r[TM] &= !0x10;
        self.escribir(bus, TM, 1)?;
        self.r[EP4] &= !0x03;
        self.escribir(bus, EP4, 1)?;
        Ok(grados)
    }

    /// Busca cerca de `hz` una frecuencia con potencia bastante para medir.
    fn explorar(&mut self, bus: &mut dyn Bus, hz: u32) -> Result<(bool, u32), Fallo> {
        self.banda_rf(hz);
        self.cal_de_tabla(hz);
        self.caida(hz);
        let &(_, umbral, margen) = BUSQUEDA.iter().find(|e| e.0 * 1000 >= hz).unwrap_or(&BUSQUEDA[11]);
        self.escribir(bus, EP2, 1)?;
        self.escribir(bus, EB14, 1)?;
        let mut freq = hz + 1_000_000;
        self.pll(false, freq)?;
        self.escribir(bus, MPD, 4)?;
        espera::pausa_ms(5);
        self.r[EP4] = (self.r[EP4] & !0x03) | 0x01;
        self.escribir(bus, EP4, 1)?;
        self.escribir(bus, EP2, 1)?;
        self.leer_todo(bus)?;
        let (mut sentido, mut paso, mut esperar) = (1i64, 0u32, false);
        while self.r[EB10] & 0x3f < umbral {
            freq = u32::try_from(i64::from(hz) + sentido * i64::from(paso) + 1_000_000).unwrap_or(freq);
            self.pll(false, freq)?;
            self.escribir(bus, MPD, 4)?;
            if esperar {
                espera::pausa_ms(5);
                esperar = false;
            } else {
                espera::pausa_us(100);
            }
            self.escribir(bus, EP2, 1)?;
            self.leer_todo(bus)?;
            paso += 200;
            if paso <= margen {
                continue;
            }
            if sentido < 0 {
                break;
            }
            (sentido, paso, esperar) = (-1, 200, true);
        }
        let bien = self.r[EB10] & 0x3f >= umbral;
        Ok((bien, if bien { freq - 1_000_000 } else { hz }))
    }

    /// La calibración del filtro en `hz` (C2): el byte que sale.
    fn medir_filtro(&mut self, bus: &mut dyn Bus, hz: u32) -> Result<u8, Fallo> {
        self.r[EP4] &= !0x03;
        self.escribir(bus, EP4, 1)?;
        self.r[EP3] |= 0x40;
        self.r[EB18] |= 0x03;
        self.escribir(bus, EB18, 1)?;
        self.filtro_paso(hz);
        self.caida(hz);
        self.banda_rf(hz);
        self.km(hz);
        self.escribir(bus, EP1, 3)?;
        self.escribir(bus, EB13, 1)?;
        self.bomba(bus, false, true)?;
        self.bomba(bus, true, true)?;
        self.r[EB14] = 0;
        self.escribir(bus, EB14, 1)?;
        self.r[EB20] &= !0x20;
        self.escribir(bus, EB20, 1)?;
        self.r[EP4] |= 0x03;
        self.escribir(bus, EP4, 2)?;
        self.pll(true, hz)?;
        self.escribir(bus, CPD, 4)?;
        self.pll(false, hz + 1_000_000)?;
        self.escribir(bus, MPD, 4)?;
        espera::pausa_ms(5);
        for i in [EP2, EP1, EP2, EP1] {
            self.escribir(bus, i, 1)?;
        }
        self.bomba(bus, false, false)?;
        self.bomba(bus, true, false)?;
        espera::pausa_ms(10);
        self.r[EB20] |= 0x20;
        self.escribir(bus, EB20, 1)?;
        espera::pausa_ms(60);
        self.r[EP4] &= !0x03;
        self.r[EP3] &= !0x40;
        self.r[EB18] &= !0x03;
        self.escribir(bus, EB18, 1)?;
        self.escribir(bus, EP3, 2)?;
        self.escribir(bus, EP1, 1)?;
        self.leer_todo(bus)?;
        Ok(self.r[EB14])
    }

    fn banda_de(&self, hz: u32) -> usize {
        self.bandas.iter().position(|b| b.tope * 1000 >= hz).unwrap_or(self.bandas.len() - 1)
    }

    /// Mide las tres frecuencias de una banda y saca sus rectas.
    fn calibrar_banda(&mut self, bus: &mut dyn Bus, i: usize) -> Result<(), Fallo> {
        let (mut rf, mut medido, mut de_tabla) = ([0u32; 3], [0i32; 3], [0i32; 3]);
        for n in 0..3 {
            let Some(&pedida) = self.bandas.get(i).and_then(|b| b.medir.get(n)) else { return Ok(()) };
            if pedida == 0 {
                return Ok(());
            }
            let (bien, hz) = self.explorar(bus, pedida * 1000)?;
            rf[n] = hz;
            self.cal_de_tabla(hz);
            de_tabla[n] = i32::from(self.r[EB14]);
            medido[n] = if bien { i32::from(self.medir_filtro(bus, hz)?) } else { de_tabla[n] };
            let pendiente = |a: usize, b: usize| {
                let dy = medido[b] - de_tabla[b] - medido[a] + de_tabla[a];
                dy.checked_div(((i64::from(rf[b]) - i64::from(rf[a])) / 1000) as i32).unwrap_or(0)
            };
            let (a1, a2) = (pendiente(0, 1), pendiente(1, 2));
            let Some(b) = self.bandas.get_mut(i) else { return Ok(()) };
            b.rf[n] = hz / 1000;
            match n {
                0 => (b.a1, b.b1) = (0, medido[0] - de_tabla[0]),
                1 => b.a1 = a1,
                _ => (b.a2, b.b2) = (a2, medido[1] - de_tabla[1]),
            }
        }
        Ok(())
    }

    /// La calibración de encendido de la C2.
    fn calibrar(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        // Que el chip tome temperatura.
        espera::pausa_ms(200);
        self.r[EP3] = (self.r[EP3] & !0x1f) | 0x12;
        self.r[EP4] &= !(0x03 | 0x1c);
        self.escribir(bus, EP3, 2)?;
        self.r[EB18] &= !0x03;
        self.escribir(bus, EB18, 1)?;
        self.r[EB21] &= !0x03;
        self.r[EB23] |= 0x06;
        self.escribir(bus, EB21, 3)?;
        self.bandas = BANDAS;
        for i in 0..self.bandas.len() {
            self.calibrar_banda(bus, i)?;
        }
        self.temperatura = self.temperatura(bus)?;
        // Vuelta al estado de después de encender.
        self.r[EB12] &= !0x20;
        self.escribir(bus, EB12, 1)?;
        self.r[EB18] &= !0x83;
        self.escribir(bus, EB18, 1)?;
        self.r[EB21] |= 0x03;
        self.reposo(bus, true, false)?;
        self.r[EB23] &= !0x06;
        self.escribir(bus, EB21, 3)?;
        self.calibrado = true;
        Ok(())
    }

    fn corregir_c2(&mut self, bus: &mut dyn Bus, hz: u32) -> Result<(), Fallo> {
        self.reposo(bus, false, false)?;
        let temperatura = self.temperatura(bus)?;
        self.cal_de_tabla(hz);
        let de_tabla = i32::from(self.r[EB14]);
        let Some(&b) = self.bandas.get(self.banda_de(hz)) else { return Ok(()) };
        let khz = (hz / 1000) as i32;
        let aprox = if b.rf[2] == 0 || hz / 1000 < b.rf[1] {
            b.a1.saturating_mul(khz - b.rf[0] as i32).saturating_add(b.b1)
        } else {
            b.a2.saturating_mul(khz - b.rf[1] as i32).saturating_add(b.b2)
        }
        .saturating_add(de_tabla)
        .clamp(0, 255);
        let deriva = i32::from(buscar_banda(&t::DERIVA, hz).0);
        let compensacion = deriva.saturating_mul(temperatura - self.temperatura) / 1000;
        self.r[EB14] = (aprox.saturating_add(compensacion)) as u8;
        self.escribir(bus, EB14, 1)
    }

    fn calibrar_c1(&mut self, bus: &mut dyn Bus, hz: u32, ancho_hz: u32) -> Result<(), Fallo> {
        self.filtro_paso(hz);
        self.escribir(bus, EP1, 1)?;
        self.r[EB4] = (self.r[EB4] & 0x07) | 0x60;
        self.escribir(bus, EB4, 1)?;
        self.r[EB7] = 0x60;
        self.escribir(bus, EB7, 1)?;
        self.r[EB14] = 0x00;
        self.escribir(bus, EB14, 1)?;
        self.r[EB20] = 0xcc;
        self.escribir(bus, EB20, 1)?;
        self.r[EP4] |= 0x03;
        self.pll(true, hz + ancho_hz / 2)?;
        self.pll(false, hz + ancho_hz / 2 + 1_000_000)?;
        self.escribir(bus, EP3, 11)?;
        espera::pausa_ms(5);
        self.km(hz);
        self.escribir(bus, EB13, 1)?;
        self.banda_rf(hz);
        self.caida(hz);
        for i in [EP2, EP1, EP2, EP1] {
            self.escribir(bus, i, 1)?;
        }
        self.r[EB4] = (self.r[EB4] & 0x07) | 0x40;
        self.escribir(bus, EB4, 1)?;
        self.r[EB7] = 0x40;
        self.escribir(bus, EB7, 1)?;
        espera::pausa_ms(10);
        self.r[EB20] = 0xec;
        self.escribir(bus, EB20, 1)?;
        espera::pausa_ms(60);
        self.r[EP4] &= !0x03;
        self.escribir(bus, EP4, 1)?;
        self.escribir(bus, EP1, 1)?;
        if self.cal_de_tabla(hz) {
            self.escribir(bus, EB14, 1)?;
        }
        Ok(())
    }

    /// Deja el sintonizador en el canal. `ancho_hz` es el del canal.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, hz: u32, ancho_hz: u32, n: Norma) -> Result<(), Fallo> {
        self.reposo(bus, false, false)?;
        self.leer_basicos(bus)?;
        // Sin la calibración de imagen hecha, se arranca de cero.
        if self.r[EP1] & 0x08 == 0 {
            self.arrancar(bus)?;
            self.calibrado = false;
        }
        if self.c2 {
            if !self.calibrado {
                self.calibrar(bus)?;
            }
            self.corregir_c2(bus, hz)?;
        } else {
            self.calibrar_c1(bus, hz, ancho_hz)?;
        }
        self.r[EP3] = (self.r[EP3] & !0x1f) | n.agc << 3 | n.norma;
        if self.c2 {
            self.r[EP3] &= !0x04;
        }
        self.r[EP4] = (self.r[EP4] & !(0x03 | 0x1c | 0x80)) | NIVEL_FI << 2;
        self.r[EB22] = TECHO_AGC;
        self.escribir(bus, EB22, 1)?;
        self.r[EP1] |= 0x40;
        self.r[TM] &= !0x10;
        self.r[EP5] = (self.r[EP5] & !0x07) | (buscar_banda(&t::MEDIDA_IMAGEN, hz).0 & 0x07);
        self.filtro_paso(hz);
        self.banda_rf(hz);
        self.caida(hz);
        self.r[EB1] = (self.r[EB1] | 0x04) & !0x03;
        self.escribir(bus, EB1, 1)?;
        self.pll(false, n.fi_khz * 1000 + hz)?;
        // Con el filtro de rechazo de la frecuencia intermedia.
        self.r[MPD] |= 0x80;
        self.escribir(bus, MPD, 4)?;
        self.escribir(bus, TM, 7)?;
        self.bomba(bus, false, true)?;
        espera::pausa_ms(1);
        self.bomba(bus, false, false)?;
        espera::pausa_ms(20);
        if self.c2 {
            self.r[EP3] |= 0x04;
            self.escribir(bus, EP3, 1)?;
        }
        Ok(())
    }

    /// Reposo, con el cristal en marcha.
    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.reposo(bus, true, true)
    }

    /// Tras cortar la corriente no queda nada calibrado.
    pub fn olvidar(&mut self) {
        self.calibrado = false;
    }
}
