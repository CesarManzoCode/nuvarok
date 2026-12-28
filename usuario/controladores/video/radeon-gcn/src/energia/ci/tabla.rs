//! La tabla de reparto del SMU 7.0 (`SMU7_Discrete_DpmTable` de
//! `smu7_discrete.h`) de Sea Islands con tarjeta, con la de tiempos del
//! árbitro y la de registros del controlador de memoria. La del SMU 7.1 de
//! Topaz (`SMU71_Discrete_DpmTable`) es la misma con otros desplazamientos.
//! Los campos van en los bytes de la memoria del SMC, con los voltajes en
//! cuartos de milivoltio.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::energia::gddr::{self, Registros, TablaMc};
use crate::energia::pplib::{Extendida, Par};
use crate::energia::voltajes::{Arranque, Patron, Riel};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Los controladores PID del principio son del firmware y no se tocan.
pub const DESDE: usize = 108;
pub const NIVELES_DE_MOTOR: usize = 8;
const NIVELES_DE_VIDEO: usize = 8;
const NIVELES_DE_VDDC: usize = 8;
const NIVELES_DE_OTROS: usize = 4;

const RELOJ_MINIMO_DE_SUENO: u32 = 800;
/// Hasta este reloj de memoria se usa el modo de estrobo; por encima, los de
/// corrección de errores.
const ESTROBO_HASTA: u32 = 40_000;

const CG_SPLL_FUNC_CNTL: u32 = 0xc050_0140;
const CG_SPLL_FUNC_CNTL_2: u32 = 0xc050_0144;
const CG_SPLL_FUNC_CNTL_3: u32 = 0xc050_0148;
const CG_SPLL_FUNC_CNTL_4: u32 = 0xc050_014c;
const CG_SPLL_SPREAD_SPECTRUM: u32 = 0xc050_0164;
const CG_SPLL_SPREAD_SPECTRUM_2: u32 = 0xc050_0168;
const SPLL_RESET: u32 = 1;
const SPLL_PWRON: u32 = 2;
const SPLL_DITHEN: u32 = 1 << 28;
const MC_ARB_DRAM_TIMING: u32 = 0x9dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x9de;
const MC_ARB_BURST_TIME: u32 = 0xa02;

/// Dónde van las cosas en la tabla de cada SMC.
pub struct Formato {
    largo: usize,
    niveles_de_memoria: usize,
    niveles_de_enlace: usize,
    /// El primer nivel del motor y lo que ocupa cada uno.
    motor: (usize, usize),
    /// Lo que los campos de un nivel del motor van antes que en SMU 7.0.
    antes: usize,
    sueno_del_motor: usize,
    /// Cuánto tarda el motor en bajar de nivel.
    bajada_del_motor: u8,
    memoria_acpi: usize,
    memoria: usize,
    enlace: usize,
    acpi: usize,
    /// Solo SMU 7.0 lleva aquí los niveles de UVD y VCE.
    video: bool,
    paso_de_reloj: usize,
    /// `GraphicsBootLevel`; los campos que le siguen van igual en los dos.
    arranque: usize,
    /// `BootVddc`, `BootVddci` y `BootMVdd`.
    voltajes_de_arranque: usize,
    /// `PPM_PkgPwrLimit`, seguido de la temperatura y de los topes.
    pub ppm: usize,
    /// `BAPMTI_R`.
    pub dte: usize,
    /// El regulador se declara por riel (SMU 7.1).
    topaz: bool,
}

pub const SMU7: Formato = Formato {
    largo: 2024,
    niveles_de_memoria: 6,
    niveles_de_enlace: 6,
    motor: (296, 56),
    antes: 0,
    sueno_del_motor: 52,
    bajada_del_motor: 0,
    memoria_acpi: 744,
    memoria: 816,
    enlace: 1248,
    acpi: 1376,
    video: true,
    paso_de_reloj: 1764,
    arranque: 1904,
    voltajes_de_arranque: 2008,
    ppm: 1932,
    dte: 1944,
    topaz: false,
};

pub const SMU71: Formato = Formato {
    largo: 1480,
    niveles_de_memoria: 4,
    niveles_de_enlace: 8,
    motor: (292, 48),
    antes: 4,
    sueno_del_motor: 13,
    bajada_del_motor: 100,
    memoria_acpi: 676,
    memoria: 748,
    enlace: 1036,
    acpi: 1164,
    video: false,
    paso_de_reloj: 1216,
    arranque: 1348,
    voltajes_de_arranque: 1452,
    ppm: 1472,
    dte: 1388,
    topaz: true,
};

/// Lo que hace falta de la placa, ya leído y con las fugas resueltas.
pub struct Placa {
    pub tablas: Extendida,
    pub vddc: Riel,
    pub vddci: Riel,
    pub mvdd: Riel,
    pub arranque: Arranque,
    /// El reloj de referencia del motor, en decenas de kHz.
    pub referencia_khz10: u32,
    pub gddr5: bool,
    pub memoria_mc: Option<TablaMc>,
    pub registros: Registros,
    pub pata_vrhot: Option<u8>,
    pub pata_ca_cc: Option<u8>,
    /// Temperaturas en milésimas de grado a las que el SMC frena y suelta.
    pub temperatura: (u32, u32),
    /// La generación (0 a 2) y las líneas del enlace como están.
    pub enlace: (u32, u32),
    /// Hawaii con memoria Hynix: ajusta los tiempos entre 1 y 1,375 GHz.
    pub hawaii_con_hynix: bool,
    pub hawaii: bool,
}

/// Lo que se sube al SMC.
pub struct Armada {
    pub dpm: Vec<u8>,
    pub arbitro: Vec<u8>,
    pub mc: Option<Vec<u8>>,
    /// Los voltajes de los estados del motor, en milivoltios.
    pub vddc: Vec<u16>,
    /// Los relojes de cada nivel, de menor a mayor, en decenas de kHz.
    pub motor: Vec<u32>,
    pub memoria: Vec<u32>,
    pub motor_arranque: usize,
    pub memoria_arranque: usize,
}

struct Bytes(Vec<u8>);

impl Bytes {
    fn de(largo: usize) -> Bytes {
        Bytes(vec![0; largo])
    }

    fn poner(&mut self, en: usize, datos: &[u8]) {
        if let Some(d) = self.0.get_mut(en..en.saturating_add(datos.len())) {
            d.copy_from_slice(datos);
        }
    }

    fn p8(&mut self, en: usize, v: u8) {
        self.poner(en, &[v]);
    }

    fn p16(&mut self, en: usize, v: u16) {
        self.poner(en, &v.to_be_bytes());
    }

    fn p32(&mut self, en: usize, v: u32) {
        self.poner(en, &v.to_be_bytes());
    }
}

/// Un voltaje en las unidades del SMC.
fn cuartos(mv: u16) -> u32 {
    u32::from(mv) * 4
}

/// Los relojes de una tabla de dependencia sin repetidos, que tienen que subir.
fn niveles(tabla: &[Par], maximo: usize, que: &str) -> Result<Vec<u32>, Fallo> {
    let mut salida: Vec<u32> = Vec::new();
    for p in tabla {
        match salida.last() {
            Some(&u) if u == p.khz10 => {}
            Some(&u) if u > p.khz10 => return Err(Fallo::protocolo(format!("PowerPlay: los relojes {que} no suben"))),
            _ => salida.push(p.khz10),
        }
    }
    if salida.is_empty() || salida.len() > maximo || salida.iter().any(|&k| !(10_000..=300_000).contains(&k)) {
        return Err(Fallo::protocolo(format!("PowerPlay: {} niveles {que}", salida.len())));
    }
    Ok(salida)
}

/// El voltaje que la tabla pide a un reloj.
fn voltaje(tabla: &[Par], khz10: u32) -> u16 {
    tabla.iter().find(|p| p.khz10 >= khz10).or_else(|| tabla.last()).map_or(0, |p| p.mv)
}

/// Las fases del regulador que pide un reloj: el primer tramo que lo cubre.
fn fases(tramos: &[u32], khz10: u32) -> u32 {
    tramos.iter().position(|&hasta| khz10 < hasta).map_or(1, |n| u32::try_from(n).unwrap_or(1))
}

/// Los estados de un riel: los de sus patas o, por SVI2, los de la tabla de
/// dependencia. Caben los más altos.
fn estados(riel: &Riel, dependencia: &[Par], maximo: usize) -> Vec<Patron> {
    let todos: Vec<Patron> = match riel {
        Riel::Fijo => Vec::new(),
        Riel::Gpio(p) => p.clone(),
        Riel::Svi2 => dependencia.iter().map(|p| Patron { mv: p.mv, bits: 0 }).collect(),
    };
    let sobran = todos.len().saturating_sub(maximo);
    todos.into_iter().skip(sobran).collect()
}

/// Los voltajes de referencia de consumo de un voltaje del motor.
fn consumo(tablas: &Extendida, mv: u16) -> (u32, u32) {
    let n = tablas.motor.iter().position(|p| p.mv == mv).or_else(|| tablas.motor.iter().position(|p| mv <= p.mv));
    let f = n.and_then(|n| tablas.fugas.get(n.min(tablas.fugas.len().saturating_sub(1))));
    f.map_or((cuartos(mv), cuartos(mv)), |f| (cuartos(f.1), cuartos(f.0)))
}

fn riel_en(d: &mut Bytes, en: usize, estados: &[Patron], tablas: &Extendida) {
    for (n, e) in estados.iter().enumerate() {
        let a = en + n * 8;
        let (alto, bajo) = consumo(tablas, e.mv);
        d.p16(a, cuartos(e.mv) as u16);
        d.p16(a + 2, alto as u16);
        d.p16(a + 4, bajo as u16);
        d.p8(a + 6, e.bits as u8);
    }
}

fn divisor_de_sueno(khz10: u32) -> u8 {
    if khz10 < RELOJ_MINIMO_DE_SUENO {
        return 0;
    }
    (0..=5u8).rev().find(|&n| n == 0 || khz10 >> n >= RELOJ_MINIMO_DE_SUENO).unwrap_or(0)
}

/// El boot level: el nivel con el reloj de arranque, o el primero que lo cubre.
fn nivel_de(relojes: &[u32], khz10: u32) -> usize {
    relojes.iter().position(|&k| k >= khz10).unwrap_or(0)
}

pub fn armar(placa: &Placa, f: &Formato, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<Armada, Fallo> {
    let t = &placa.tablas;
    let motor = niveles(&t.motor, NIVELES_DE_MOTOR, "del motor")?;
    let memoria = niveles(&t.memoria, f.niveles_de_memoria, "de memoria")?;
    // Ningún nivel baja del voltaje de arranque: los relojes de video se ponen
    // aparte y están probados a ese voltaje.
    let piso = placa.arranque.vddc;
    let mut d = Bytes::de(f.largo);
    let regs = |r: u32| mmio.leer_smc(r);

    let vddc = estados(&placa.vddc, &t.memoria, NIVELES_DE_VDDC);
    let vddci = estados(&placa.vddci, &t.vddci, NIVELES_DE_OTROS);
    let mvdd = estados(&placa.mvdd, &t.mvdd, NIVELES_DE_OTROS);
    let mut banderas = if placa.gddr5 { 4 } else { 0 };
    if t.capacidades & crate::energia::pplib::CAP_PASOS_DE_VDDC != 0 {
        banderas |= 2;
    }
    d.p32(108, banderas);
    d.p32(128, u32::try_from(vddc.len()).unwrap_or(0));
    d.p32(132, u32::try_from(vddci.len()).unwrap_or(0));
    d.p32(136, u32::try_from(mvdd.len()).unwrap_or(0));
    riel_en(&mut d, 140, &vddc, t);
    riel_en(&mut d, 204, &vddci, t);
    riel_en(&mut d, 236, &mvdd, t);

    // Niveles del motor.
    let spll_3 = regs(CG_SPLL_FUNC_CNTL_3);
    let spll_4 = regs(CG_SPLL_FUNC_CNTL_4);
    // El espectro ensanchado de cada reloj no se calcula: va apagado.
    let ss = regs(CG_SPLL_SPREAD_SPECTRUM) & !1;
    let ss_2 = regs(CG_SPLL_SPREAD_SPECTRUM_2);
    let ultimo = motor.len().saturating_sub(1);
    for (n, &khz10) in motor.iter().enumerate() {
        let en = f.motor.0 + n * f.motor.1;
        let a = en.saturating_sub(f.antes);
        let pll = ordenes.pll_del_motor(mmio, khz10)?;
        let realimentacion = u32::from_le_bytes([pll[4], pll[5], pll[6], pll[7]]) & 0x03ff_ffff;
        // `a` es donde estarían los campos en la estructura de SMU 7.0.
        d.p32(a + 4, cuartos(voltaje(&t.motor, khz10).max(piso)));
        d.p32(a + 8, fases(&t.desfase_motor, khz10));
        d.p32(a + 12, khz10);
        d.p16(a + 18, 30);
        d.p32(a + 20, spll_3 & !0x03ff_ffff | realimentacion | SPLL_DITHEN);
        d.p32(a + 24, spll_4);
        d.p32(a + 28, ss);
        d.p32(a + 32, ss_2);
        d.p8(a + 44, pll[3]);
        d.p8(a + 45, u8::from(n == ultimo));
        d.p8(a + 46, u8::from(n == 0));
        d.p8(a + 47, 1);
        d.p8(a + 49, f.bajada_del_motor);
        d.p8(en + f.sueno_del_motor, if n > 1 { 0 } else { divisor_de_sueno(khz10) });
    }

    // Niveles de memoria.
    let ultima = memoria.len().saturating_sub(1);
    for (n, &khz10) in memoria.iter().enumerate() {
        let en = f.memoria + n * 72;
        let estrobo = khz10 <= ESTROBO_HASTA;
        let dll = gddr::dll_encendida(mmio, khz10, estrobo, placa.gddr5);
        let pll = ordenes.pll_de_memoria(mmio, khz10, estrobo)?;
        d.p32(en, cuartos(voltaje(&t.memoria, khz10).max(piso)));
        d.p32(en + 4, fases(&t.desfase_memoria, khz10));
        // En Topaz, sin tabla propia VDDCI sigue a VDDC.
        let vddci_del_nivel = match voltaje(&t.vddci, khz10) {
            0 if f.topaz => voltaje(&t.memoria, khz10).max(piso),
            mv => mv,
        };
        d.p32(en + 8, cuartos(vddci_del_nivel));
        d.p32(en + 12, cuartos(voltaje(&t.mvdd, khz10)));
        d.p32(en + 16, khz10);
        let correccion = u8::from(placa.gddr5 && khz10 > ESTROBO_HASTA);
        d.p8(en + 20, correccion);
        d.p8(en + 21, correccion);
        d.p8(en + 24, u8::from(estrobo));
        d.p8(en + 25, if placa.gddr5 { gddr::relacion_gddr5(khz10, estrobo) } else { gddr::relacion_ddr3(khz10) });
        d.p8(en + 26, 1);
        d.p8(en + 27, u8::from(n == 0));
        d.p8(en + 29, 100);
        d.p16(en + 32, if n == 0 { 0x1f } else { 10 });
        d.p8(en + 34, u8::from(n == ultima));
        for (k, valor) in placa.registros.para(&pll, placa.gddr5, dll).en_orden().iter().enumerate() {
            d.p32(en + 36 + k * 4, *valor);
        }
    }
    // Hawaii no admite un voltaje distinto entre los dos primeros niveles.
    if placa.hawaii && memoria.len() >= 2 {
        let primero: [u8; 8] =
            d.0.get(f.memoria..f.memoria + 8).and_then(|s| s.try_into().ok()).unwrap_or([0; 8]);
        d.poner(f.memoria + 72, &primero);
    }

    // El nivel de memoria en reposo (ACPI): los relojes parados.
    let en = f.memoria_acpi;
    d.p32(en, cuartos(t.memoria.first().map_or(piso, |p| p.mv).max(piso)));
    d.p32(en + 8, cuartos(t.vddci.first().map_or(0, |p| p.mv)));
    d.p32(en + 12, cuartos(mvdd.first().map_or(0, |e| e.mv)));
    d.p8(en + 29, 100);
    d.p16(en + 32, 10);
    let mut reposo = placa.registros;
    reposo.mclk_pwrmgt = (reposo.mclk_pwrmgt | gddr::MRDCK_RESET) & !gddr::MRDCK_PDNB;
    reposo.dll &= !gddr::MRDCK_BYPASS;
    for (k, valor) in reposo.en_orden().iter().enumerate() {
        d.p32(en + 36 + k * 4, *valor);
    }

    // Niveles del enlace: el reparto del enlace no se enciende, así que todos
    // son el estado en que está.
    let codigo = match placa.enlace.1 {
        1 => 1,
        2 => 2,
        4 => 3,
        8 => 4,
        12 => 5,
        _ => 6,
    };
    for n in 0..f.niveles_de_enlace {
        let en = f.enlace + n * 16;
        d.p8(en, placa.enlace.0.min(2) as u8);
        d.p8(en + 1, codigo);
        d.p8(en + 2, 1);
    }

    // El motor en reposo (ACPI): con el reloj de referencia y el PLL parado.
    let en = f.acpi;
    let referencia = ordenes.pll_del_motor(mmio, placa.referencia_khz10)?;
    d.p32(en + 4, cuartos(t.motor.first().map_or(piso, |p| p.mv).max(piso)));
    d.p32(en + 12, placa.referencia_khz10);
    d.p8(en + 16, referencia[3]);
    d.p32(en + 20, regs(CG_SPLL_FUNC_CNTL) & !SPLL_PWRON | SPLL_RESET);
    d.p32(en + 24, regs(CG_SPLL_FUNC_CNTL_2) & !0x1ff | 4);
    d.p32(en + 28, spll_3);
    d.p32(en + 32, spll_4);
    d.p32(en + 36, ss);
    d.p32(en + 40, ss_2);

    // Video.
    let videos = if f.video { NIVELES_DE_VIDEO } else { 0 };
    for (n, v) in t.uvd.iter().take(videos).enumerate() {
        let en = 1428 + n * 16;
        d.p32(en, v.a);
        d.p32(en + 4, v.b);
        d.p16(en + 8, cuartos(v.mv.max(piso)) as u16);
        d.p8(en + 10, 1);
        d.p8(en + 11, ordenes.divisor_de_salida(mmio, v.a)?.1);
        d.p8(en + 12, ordenes.divisor_de_salida(mmio, v.b)?.1);
    }
    for (n, v) in t.vce.iter().take(videos).enumerate() {
        let en = 1556 + n * 8;
        d.p32(en, v.a);
        d.p16(en + 4, cuartos(v.mv.max(piso)) as u16);
        d.p8(en + 6, 1);
        d.p8(en + 7, ordenes.divisor_de_salida(mmio, v.a)?.1);
    }

    let motor_arranque = nivel_de(&motor, placa.arranque.motor_khz10);
    let memoria_arranque = nivel_de(&memoria, placa.arranque.memoria_khz10);
    d.p8(268, motor.len() as u8);
    d.p8(269, memoria.len() as u8);
    d.p8(270, f.niveles_de_enlace as u8);
    if f.video {
        d.p8(271, t.uvd.len().min(NIVELES_DE_VIDEO) as u8);
        d.p8(272, t.vce.len().min(NIVELES_DE_VIDEO) as u8);
        // Los intervalos de los bloques de video, justo antes del arranque.
        for en in f.arranque - 4..f.arranque {
            d.p8(en, 1);
        }
    }

    d.p32(f.paso_de_reloj, 0x4000);
    let b = f.arranque;
    d.p8(b, motor_arranque as u8);
    for en in b + 1..b + 6 {
        d.p8(en, 1);
    }
    let (alta, baja) = placa.temperatura;
    d.p16(b + 6, (alta.saturating_mul(256) / 1000) as u16);
    d.p16(b + 8, (baja.saturating_mul(256) / 1000) as u16);
    d.p8(b + 10, memoria_arranque as u8);
    d.p8(b + 11, 1);
    d.p8(b + 12, 1);
    d.p8(b + 13, 1);
    d.p8(b + 20, f.niveles_de_enlace as u8 - 1);
    d.p8(b + 21, 1);
    let vddc_por_svi2 = u8::from(matches!(placa.vddc, Riel::Svi2));
    if f.topaz {
        // `VDDCI_ON_SVI2` y `MVDD_ON_SVI2`; sin lo primero, VDDCI va unido.
        let vddci_por_svi2 = matches!(placa.vddci, Riel::Svi2);
        let mvdd_por_svi2 = matches!(placa.mvdd, Riel::Svi2);
        d.p8(b + 14, u8::from(!vddci_por_svi2));
        d.p8(b + 24, vddc_por_svi2 | u8::from(vddci_por_svi2) << 1 | u8::from(mvdd_por_svi2) << 2);
    } else {
        d.p16(b + 14, 4000);
        d.p8(b + 24, vddc_por_svi2);
    }
    d.p8(b + 25, placa.pata_vrhot.unwrap_or(0x7f));
    d.p8(b + 26, placa.pata_ca_cc.unwrap_or(0x7f));
    d.p8(b + 27, 17);
    let en = f.voltajes_de_arranque;
    d.p16(en, cuartos(placa.arranque.vddc) as u16);
    d.p16(en + 2, cuartos(placa.arranque.vddci) as u16);
    d.p16(en + 4, cuartos(placa.arranque.mvdd) as u16);

    // Los tiempos de memoria de cada par de relojes, calculados por el BIOS.
    let mut arbitro = Bytes::de(NIVELES_DE_MOTOR * f.niveles_de_memoria * 12);
    for (i, &s) in motor.iter().enumerate() {
        for (j, &m) in memoria.iter().enumerate() {
            ordenes.tiempos_de_memoria(mmio, s, m)?;
            let mut tiempos_2 = mmio.leer(MC_ARB_DRAM_TIMING2);
            if placa.hawaii_con_hynix {
                let ajuste = match m {
                    100_001..=125_000 => Some(0x31u32.saturating_mul(s) / 125_000),
                    125_001..=137_500 => Some(0x36u32.saturating_mul(s) / 137_500),
                    _ => None,
                };
                if let Some(a) = ajuste {
                    tiempos_2 = tiempos_2 & !0x00ff_0000 | (a.saturating_sub(1) & 0xff) << 16;
                }
            }
            let en = (i * f.niveles_de_memoria + j) * 12;
            arbitro.p32(en, mmio.leer(MC_ARB_DRAM_TIMING));
            arbitro.p32(en + 4, tiempos_2);
            arbitro.p8(en + 8, (mmio.leer(MC_ARB_BURST_TIME) & 0x1f) as u8);
        }
    }

    // Los registros del controlador de memoria de cada nivel.
    let mc = placa.memoria_mc.as_ref().map(|tabla| {
        let mut mc = Bytes::de(68 + f.niveles_de_memoria * 64);
        let mut n = 0u8;
        for (copia, registro) in tabla.direcciones() {
            let en = 4 + usize::from(n) * 4;
            mc.p16(en, copia);
            mc.p16(en + 2, registro);
            n = n.saturating_add(1);
        }
        mc.p8(0, n);
        for (nivel, &khz10) in memoria.iter().enumerate() {
            for (k, valor) in tabla.valores(khz10).enumerate() {
                mc.p32(68 + nivel * 64 + k * 4, valor);
            }
        }
        mc.0
    });

    let vddc = vddc.iter().map(|e| e.mv).collect();
    Ok(Armada { dpm: d.0, arbitro: arbitro.0, mc, vddc, motor, memoria, motor_arranque, memoria_arranque })
}
