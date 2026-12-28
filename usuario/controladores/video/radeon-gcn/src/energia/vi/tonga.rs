//! La tabla de niveles del SMC 7.2 de Tonga (`SMU72_Discrete_DpmTable`), con
//! la memoria GDDR5 o DDR3 por su PLL, los ajustes de su controlador para cada
//! reloj y VDDGFX como riel aparte en las placas que lo declaran. Los voltajes
//! son los de la tabla PowerPlay, o los que ella suma (el desfase entre VDDC y
//! VDDGFX), y van en la tabla del SMC como índices. Desplazamientos de las
//! estructuras empaquetadas; fuentes en `I-130`.

use alloc::vec::Vec;

use controlador::Fallo;

use super::bios::{Control, FUGA, Patron, Placa, Voltaje, voltaje_creible};
use super::fiji::{Spll, divisores};
use super::polaris::{Pcie, byte, divisor};
use crate::ancho;
use crate::energia::gddr;
use crate::energia::smc::Tabla;
use crate::energia::voltajes;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

pub const LARGO_DPM: usize = 1972;
pub const LARGO_ARBITRO: usize = 384;
pub const LARGO_FUSIBLES: usize = 60;
/// `SMU72_Discrete_MCRegisters`.
const LARGO_MC: usize = 324;
const MC_DIRECCIONES: usize = 4;
const MC_DATOS: usize = 68;
const MC_PASO: usize = 64;

/// Entradas de cada tabla de voltajes de la estructura.
const MAXIMO_VDDC: usize = 16;
const MAXIMO_VDDCI: usize = 8;

const SYSTEM_FLAGS: usize = 108;
const VR_CONFIG: usize = 112;
const SMIO_MASCARA_1: usize = 116;
const SMIO_MASCARA_2: usize = 120;
const SMIO_TABLA_1: usize = 124;
const SMIO_TABLA_2: usize = 140;
const CUENTA_VDDC: usize = 156;
const CUENTA_VDDCI: usize = 160;
const CUENTA_VDDGFX: usize = 164;
const CUENTA_MVDD: usize = 168;
const TABLA_VDDC: usize = 172;
const TABLA_VDDGFX: usize = 204;
const TABLA_VDDCI: usize = 236;
const VID_GFX: [usize; 3] = [268, 252, 284];
const VID_VDDC: [usize; 3] = [316, 300, 332];
const NIVELES_MOTOR: usize = 348;
const NIVELES_MEMORIA: usize = 349;
const NIVELES_ENLACE: usize = 350;
const NIVELES_UVD: usize = 352;
const NIVELES_VCE: usize = 353;
const NIVELES_ACP: usize = 354;
const SALIDA_TERMICA: usize = 356;
const SALIDA_POLARIDAD: usize = 357;
const MOTOR: usize = 376;
const PASO_MOTOR: usize = 44;
const MEMORIA_ACPI: usize = 728;
const MEMORIA: usize = 792;
const PASO_MEMORIA: usize = 64;
const ENLACE: usize = 1048;
const PASO_ENLACE: usize = 16;
const ACPI: usize = 1176;
const UVD: usize = 1224;
const PASO_UVD: usize = 16;
const VCE: usize = 1352;
const ACP: usize = 1448;
const PASO_EXTRA: usize = 12;
const PASO_DE_RELOJ: usize = 1656;
const PATRONES: usize = 1660;
const BOOT_MOTOR: usize = 1792;
const CAMBIA_VOLTAJE_MOTOR: usize = 1793;
const FRENO_MOTOR: usize = 1794;
const INTERVALO_MOTOR: usize = 1795;
const INTERVALO_VOLTAJE: usize = 1796;
const INTERVALO_TERMICO: usize = 1797;
const TEMPERATURA_ALTA: usize = 1798;
const TEMPERATURA_BAJA: usize = 1800;
const BOOT_MEMORIA: usize = 1802;
const CAMBIA_VOLTAJE_MEMORIA: usize = 1803;
const BOOT_MVDD: usize = 1804;
const INTERVALO_MEMORIA: usize = 1806;
const FRENO_MEMORIA: usize = 1807;
const ENLACE_DE_ARRANQUE: usize = 1812;
const INTERVALO_ENLACE: usize = 1813;
const VRHOT_PATA: usize = 1817;
const CA_CC_PATA: usize = 1818;
const PATA_TERMICA: usize = 1819;
const TDP_DE_FABRICA: usize = 1824;
const TDP_OBJETIVO: usize = 1826;
const DTE_R: usize = 1832;
const DTE_RC: usize = 1862;
const AMBIENTE_BASE: usize = 1892;
const TJ_MAXIMA: usize = 1894;
const TJ_HISTERESIS: usize = 1895;
const BOOT_VOLTAJE: usize = 1896;
const GRADIENTE: usize = 1900;

const SPLL_REINICIO: u32 = 1;
const SPLL_ENCENDIDO: u32 = 2;
const SCLK_DE_REFERENCIA: u32 = 4;
const FB_DIV: u32 = 0x03ff_ffff;
const DITHER: u32 = 1 << 28;

const MC_ARB_DRAM_TIMING: u32 = 0x9dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x9de;
const MC_ARB_BURST_TIME: u32 = 0xa02;

/// Lo que VDDCI queda por debajo de VDDC cuando la tabla no lo da.
const DIFERENCIA_VDDCI: u16 = 200;
const ACTIVIDAD_MOTOR: u16 = 30;
const ACTIVIDAD_MEMORIA: u16 = 10;
/// El nivel más bajo de la memoria: los bytes que el SMC recibe del
/// controlador de referencia (`0x1f, 0x00`).
const ACTIVIDAD_MEMORIA_BAJA: u16 = 0x1f00;
const PATA_SIN_USAR: u8 = 0x7f;
const ES_GDDR5: u32 = 0x04;
const POCOS_CANALES: u32 = 0x40;
const MARCA_ALTA: u8 = 1;
const POR_SVI2_1: u32 = 1;
const POR_SVI2_2: u32 = 2;
const POR_PATRON_1: u32 = 3;
const POR_PATRON_2: u32 = 4;
/// Por encima de esto, la memoria comprueba errores al leer y escribir.
const RELOJ_CON_EDC: u32 = 40_000;
/// Hasta aquí, la memoria va en su modo de relojes bajos.
const RELOJ_DE_ESTROBO: u32 = 40_000;

/// Los valores de PowerTune de Tonga (`tonga_power_tune_data_set_array`).
const DTE_R_TONGA: [u16; 15] =
    [0x79, 0x253, 0x25d, 0xae, 0x72, 0x80, 0x83, 0x86, 0x6f, 0xc8, 0xc9, 0xc9, 0x2f, 0x4d, 0x61];
const DTE_RC_TONGA: [u16; 15] = [
    0x17c, 0x172, 0x180, 0x1bc, 0x1b3, 0x1bd, 0x206, 0x200, 0x203, 0x25d, 0x25a, 0x255, 0x2c3, 0x2c5, 0x2b4,
];

/// Lo que la tarjeta recibe además de la tabla de niveles.
pub struct Armada {
    pub dpm: Vec<u8>,
    pub arbitro: Vec<u8>,
    /// Los ajustes del controlador de memoria para cada reloj.
    pub memoria_mc: Vec<u8>,
}

/// Una entrada de una tabla de voltajes del SMC.
#[derive(Clone, Copy)]
struct Punto {
    mv: u16,
    cac: [u16; 3],
}

/// Los voltajes de cada nivel y las tablas donde el SMC los busca.
struct Tensiones {
    vddc: Vec<Punto>,
    /// Vacía si VDDGFX va con VDDC.
    gfx: Vec<Punto>,
    /// `(VDDC, VDDGFX)` de cada nivel.
    motor: Vec<(u16, u16)>,
    memoria: Vec<(u16, u16)>,
    multimedia: Vec<(u16, u16)>,
}

/// Suma el desfase con signo de la tabla a un voltaje.
fn desfasado(mv: u16, desfase: u16) -> Result<u16, Fallo> {
    let mut suma = i32::from(mv) + i32::from(desfase);
    if desfase & 0x8000 != 0 {
        suma -= 0xffff;
    }
    voltaje_creible(u16::try_from(suma).unwrap_or(0), "un voltaje con desfase")
}

fn entrada(lista: &[Voltaje], indice: u8) -> Result<Voltaje, Fallo> {
    lista
        .get(usize::from(indice))
        .copied()
        .ok_or_else(|| Fallo::protocolo("PowerPlay: un voltaje fuera de la tabla"))
}

/// Las entradas fijas de una tabla: las que son voltajes creíbles.
fn fijas(lista: &[Voltaje]) -> Vec<Punto> {
    lista
        .iter()
        .filter(|v| voltaje_creible(v.mv, "la tabla de voltajes").is_ok())
        .map(|v| Punto { mv: v.mv, cac: [v.fuga_baja, v.fuga_media, v.fuga_alta] })
        .collect()
}

/// Deja la tabla ordenada, sin repetidos; un voltaje calculado manda sobre el
/// de la tabla.
fn ordenar(mut lista: Vec<Punto>, calculados: &[u16], nombre: &str) -> Result<Vec<Punto>, Fallo> {
    for &mv in calculados {
        lista.retain(|p| p.mv != mv);
        lista.push(Punto { mv, cac: [mv; 3] });
    }
    lista.sort_by_key(|p| p.mv);
    lista.dedup_by_key(|p| p.mv);
    if lista.is_empty() || lista.len() > MAXIMO_VDDC {
        return Err(Fallo::protocolo(alloc::format!("PowerPlay: {} voltajes de {nombre} para la tabla del SMC", lista.len())));
    }
    Ok(lista)
}

impl Tensiones {
    /// `fuga(identificador, khz10, de_vddgfx)` pregunta al BIOS los
    /// milivoltios de un identificador de fuga.
    fn leer(placa: &Placa, fuga: &mut dyn FnMut(u16, u32, bool) -> Result<u32, Fallo>) -> Result<Tensiones, Fallo> {
        let separado = placa.vddgfx.is_some();
        // La tabla por la que el motor busca su voltaje.
        let mut propia = placa.vddgfx.clone().unwrap_or_else(|| placa.voltajes.clone());
        for (i, voltaje) in propia.iter_mut().enumerate() {
            if voltaje.mv < FUGA {
                continue;
            }
            let Some(nivel) = placa.motor.iter().find(|m| usize::from(m.indice) == i) else { continue };
            let mv = fuga(voltaje.mv, nivel.khz10, separado)?;
            voltaje.mv = voltaje_creible(u16::try_from(mv).unwrap_or(u16::MAX), "un identificador de fuga")?;
        }
        let mut motor = Vec::new();
        for nivel in &placa.motor {
            let mv = voltaje_creible(entrada(&propia, nivel.indice)?.mv, "el motor")?;
            motor.push(if separado { (desfasado(mv, nivel.desfase)?, mv) } else { (mv, 0) });
        }
        let de_vddc = if separado { &placa.voltajes } else { &propia };
        let par = |indice: u8, desfase: u16| -> Result<(u16, u16), Fallo> {
            let mv = voltaje_creible(entrada(de_vddc, indice)?.mv, "la tabla de voltajes")?;
            Ok((mv, if separado { desfasado(mv, desfase)? } else { 0 }))
        };
        let memoria =
            placa.memoria.iter().map(|m| par(m.indice, m.desfase)).collect::<Result<Vec<_>, _>>()?;
        let multimedia =
            placa.multimedia.iter().map(|m| par(m.indice, m.desfase)).collect::<Result<Vec<_>, _>>()?;

        let de_los_niveles = || motor.iter().chain(&memoria).chain(&multimedia);
        let (vddc, gfx) = if separado {
            let calculados: Vec<u16> = motor.iter().map(|&(c, _)| c).collect();
            let de_memoria: Vec<u16> = de_los_niveles().map(|&(_, g)| g).collect();
            (ordenar(fijas(de_vddc), &calculados, "VDDC")?, ordenar(fijas(&propia), &de_memoria, "VDDGFX")?)
        } else {
            (ordenar(fijas(de_vddc), &[], "VDDC")?, Vec::new())
        };
        Ok(Tensiones { vddc, gfx, motor, memoria, multimedia })
    }
}

/// El índice del primer voltaje que llega a lo pedido, o el último.
fn indice(lista: impl ExactSizeIterator<Item = u16>, mv: u16) -> u8 {
    let n = lista.len();
    let mut lista = lista;
    byte(lista.position(|v| v >= mv).unwrap_or(n.saturating_sub(1)))
}

struct Armador<'a> {
    tensiones: &'a Tensiones,
    vddci: Vec<u16>,
}

impl Armador<'_> {
    /// `SMU_VoltageLevel`: índices de VDDC, VDDCI y VDDGFX, y las fases.
    fn voltajes(&self, t: &mut Tabla, en: usize, (vddc, gfx): (u16, u16), vddci: u16) {
        let pedido = if vddci != 0 { vddci } else { vddc.saturating_sub(DIFERENCIA_VDDCI) };
        t.p8(en, indice(self.tensiones.vddc.iter().map(|p| p.mv), vddc));
        t.p8(en + 1, indice(self.vddci.iter().copied(), pedido));
        t.p8(en + 2, indice(self.tensiones.gfx.iter().map(|p| p.mv), gfx));
        t.p8(en + 3, 1);
    }
}

/// Lo que `VrConfig` dice de cada regulador.
fn reguladores(placa: &Placa) -> u32 {
    let (vddc, gfx) = if placa.vddgfx.is_some() { (POR_SVI2_2, POR_SVI2_1) } else { (POR_SVI2_1, 0) };
    let vddci = match placa.vddci {
        Control::Svi2 => POR_SVI2_2,
        Control::Gpio { .. } => POR_PATRON_1,
        Control::Fijo => 0,
    };
    let mvdd = match placa.mvdd {
        Control::Gpio { .. } => POR_PATRON_2,
        _ => 0,
    };
    vddc | gfx << 8 | vddci << 16 | mvdd << 24
}

/// Las patas de un voltaje: `SMIO_Table`, su máscara y los bits de cada escalón.
fn por_patas(t: &mut Tabla, tabla: usize, mascara_en: usize, mascara: u32, patrones: &[Patron], bits: &mut [u32; 4]) {
    for (n, p) in patrones.iter().enumerate().take(bits.len()) {
        t.p16(tabla + n * 4, p.mv.saturating_mul(4));
        t.p8(tabla + n * 4 + 2, byte(n));
        if let Some(b) = bits.get_mut(n) {
            *b |= p.bits;
        }
    }
    t.p32(mascara_en, mascara);
}

/// Arma la tabla de niveles. `fuga` resuelve los identificadores de fuga.
pub fn armar(
    placa: &Placa,
    ordenes: &mut Ordenes,
    mmio: &Mmio,
    pcie: Pcie,
    gddr5: bool,
) -> Result<Armada, Fallo> {
    let tensiones = Tensiones::leer(placa, &mut |identificador, khz10, de_vddgfx| {
        if de_vddgfx {
            ordenes.voltaje_de_fuga_de_vddgfx(mmio, identificador, khz10)
        } else {
            ordenes.voltaje_de_fuga_en_mv(mmio, identificador, khz10)
        }
    })?;
    let mut vddci: Vec<u16> = match &placa.vddci {
        Control::Fijo => Vec::new(),
        Control::Gpio { patrones, .. } => patrones.iter().map(|p| p.mv).collect(),
        Control::Svi2 => placa.memoria.iter().map(|m| m.vddci).filter(|&v| v != 0).collect(),
    };
    for &mv in &vddci {
        voltaje_creible(mv, "el voltaje de la interfaz de memoria")?;
    }
    if matches!(placa.vddci, Control::Svi2) {
        vddci.sort_unstable();
        vddci.dedup();
        if vddci.is_empty() || vddci.len() > MAXIMO_VDDCI {
            return Err(Fallo::protocolo(alloc::format!("PowerPlay: {} voltajes de VDDCI", vddci.len())));
        }
    }
    let armador = Armador { tensiones: &tensiones, vddci };

    let mut t = Tabla::de(LARGO_DPM);
    let spll = Spll::leer(mmio);
    let arranque = placa.arranque;

    // Los reguladores y sus tablas.
    t.p32(VR_CONFIG, reguladores(placa));
    t.p32(CUENTA_VDDC, u32::try_from(tensiones.vddc.len()).unwrap_or(0));
    t.p32(CUENTA_VDDGFX, u32::try_from(tensiones.gfx.len()).unwrap_or(0));
    t.p32(CUENTA_VDDCI, u32::try_from(armador.vddci.len()).unwrap_or(0));
    let vid = |mv: u16| byte(usize::from(6200u16.saturating_sub(mv.saturating_mul(4)) / 25));
    let de_gfx = if tensiones.gfx.is_empty() { &tensiones.vddc } else { &tensiones.gfx };
    for (tabla, destinos, lista) in
        [(TABLA_VDDC, VID_VDDC, &tensiones.vddc), (TABLA_VDDGFX, VID_GFX, de_gfx)]
    {
        for (n, p) in lista.iter().enumerate() {
            if tabla == TABLA_VDDC || !tensiones.gfx.is_empty() {
                t.p16(tabla + n * 2, p.mv.saturating_mul(4));
            }
            for (&destino, &cac) in destinos.iter().zip(&p.cac) {
                t.p8(destino + n, vid(cac));
            }
        }
    }
    for (n, &mv) in armador.vddci.iter().enumerate().take(MAXIMO_VDDCI) {
        t.p16(TABLA_VDDCI + n * 2, mv.saturating_mul(4));
    }
    let mut bits = [0u32; 4];
    if let Control::Gpio { mascara, patrones } = &placa.vddci {
        por_patas(&mut t, SMIO_TABLA_1, SMIO_MASCARA_1, *mascara, patrones, &mut bits);
    }
    if let Control::Gpio { mascara, patrones } = &placa.mvdd {
        t.p32(CUENTA_MVDD, u32::try_from(patrones.len()).unwrap_or(0));
        por_patas(&mut t, SMIO_TABLA_2, SMIO_MASCARA_2, *mascara, patrones, &mut bits);
    }
    for (n, &b) in bits.iter().enumerate() {
        t.p32(PATRONES + n * 4, b);
    }

    // El enlace.
    let niveles_enlace = placa.enlace.len().saturating_sub(1);
    let spc = if pcie.generacion >= 2 { 20 } else { 16 };
    for n in 0..=niveles_enlace {
        let en = ENLACE + n * PASO_ENLACE;
        t.p8(en, pcie.generacion);
        t.p8(en + 1, pcie.codigo_de_lineas());
        t.p8(en + 2, 1);
        t.p8(en + 3, spc);
        t.p32(en + 4, 5);
        t.p32(en + 8, 30);
    }
    t.p8(NIVELES_ENLACE, byte(niveles_enlace));

    // Los niveles del motor.
    for (n, (motor, &par)) in placa.motor.iter().zip(&tensiones.motor).enumerate() {
        let en = MOTOR + n * PASO_MOTOR;
        let (divisor_de_salida, realimentacion) = divisores(ordenes, mmio, motor.khz10)?;
        armador.voltajes(&mut t, en, par, 0);
        t.p32(en + 4, motor.khz10);
        t.p8(en + 8, byte(n.min(niveles_enlace.saturating_sub(1))));
        t.p16(en + 10, ACTIVIDAD_MOTOR);
        t.p32(en + 12, spll.cntl[2] & !FB_DIV | realimentacion | DITHER);
        t.p32(en + 16, spll.cntl[3]);
        t.p32(en + 20, spll.espectro[0]);
        t.p32(en + 24, spll.espectro[1]);
        t.p8(en + 36, divisor_de_salida);
        t.p8(en + 37, if n + 1 == placa.motor.len() { MARCA_ALTA } else { 0 });
        t.p8(en + 38, u8::from(n == 0));
        t.p8(en + 39, 1);
        t.p8(en + 41, 100);
    }
    t.p8(NIVELES_MOTOR, byte(placa.motor.len()));

    // Los niveles de la memoria.
    let registros = gddr::Registros::leer(mmio);
    for (n, (memoria, &par)) in placa.memoria.iter().zip(&tensiones.memoria).enumerate() {
        let en = MEMORIA + n * PASO_MEMORIA;
        let khz10 = memoria.khz10;
        armador.voltajes(&mut t, en, par, memoria.vddci);
        let mvdd = if matches!(placa.mvdd, Control::Fijo) { arranque.mvdd } else { memoria.mvdd };
        t.p32(en + 4, u32::from(mvdd));
        t.p32(en + 8, khz10);
        let estrobo = khz10 <= RELOJ_DE_ESTROBO;
        t.p8(en + 12, u8::from(gddr5 && khz10 > RELOJ_CON_EDC));
        t.p8(en + 13, u8::from(gddr5 && khz10 > RELOJ_CON_EDC));
        t.p8(en + 16, u8::from(estrobo));
        t.p8(en + 17, if gddr5 { gddr::relacion_gddr5(khz10, estrobo) } else { gddr::relacion_ddr3(khz10) });
        t.p8(en + 18, 1);
        t.p8(en + 19, u8::from(n == 0));
        t.p8(en + 21, 100);
        t.p16(en + 24, if n == 0 { ACTIVIDAD_MEMORIA_BAJA } else { ACTIVIDAD_MEMORIA });
        t.p8(en + 26, if n + 1 == placa.memoria.len() { MARCA_ALTA } else { 0 });
        let pll = ordenes.pll_de_memoria(mmio, khz10, estrobo)?;
        let dll = gddr::dll_encendida(mmio, khz10, estrobo, gddr5);
        for (i, valor) in registros.para(&pll, gddr5, dll).en_orden().into_iter().enumerate() {
            t.p32(en + 28 + i * 4, valor);
        }
    }
    t.p8(NIVELES_MEMORIA, byte(placa.memoria.len()));

    // Los estados de reposo de la máquina: el motor por el reloj de
    // referencia, con el SPLL apagado, y la memoria con su DLL en reposo.
    let referencia = voltajes::arranque(ordenes.atom())?.referencia_khz10;
    if let Some(&par) = tensiones.motor.first() {
        armador.voltajes(&mut t, ACPI + 4, par, 0);
    }
    t.p32(ACPI + 8, referencia);
    t.p8(ACPI + 12, ordenes.pll_del_motor(mmio, referencia)?[3]);
    t.p32(ACPI + 16, spll.cntl[0] & !SPLL_ENCENDIDO | SPLL_REINICIO);
    t.p32(ACPI + 20, spll.cntl[1] & !0x1ff | SCLK_DE_REFERENCIA);
    t.p32(ACPI + 24, spll.cntl[2]);
    t.p32(ACPI + 28, spll.cntl[3]);
    t.p32(ACPI + 32, spll.espectro[0]);
    t.p32(ACPI + 36, spll.espectro[1]);
    if let (Some(m), Some(&par)) = (placa.memoria.first(), tensiones.memoria.first()) {
        armador.voltajes(&mut t, MEMORIA_ACPI, par, m.vddci);
        if let Control::Gpio { patrones, .. } = &placa.mvdd {
            let mv = patrones.first().map_or(0, |p| p.mv);
            t.p32(MEMORIA_ACPI + 4, u32::from(mv) * 4);
        }
    }
    t.p8(MEMORIA_ACPI + 21, 100);
    t.p16(MEMORIA_ACPI + 24, ACTIVIDAD_MEMORIA);
    let mut reposo = registros;
    reposo.mclk_pwrmgt = reposo.mclk_pwrmgt & !gddr::MRDCK_PDNB | gddr::MRDCK_RESET;
    reposo.dll &= !gddr::MRDCK_BYPASS;
    for (i, valor) in reposo.en_orden().into_iter().enumerate() {
        t.p32(MEMORIA_ACPI + 28 + i * 4, valor);
    }

    // Los bloques multimedia.
    for (n, (mm, &par)) in placa.multimedia.iter().zip(&tensiones.multimedia).enumerate() {
        let uvd = UVD + n * PASO_UVD;
        t.p32(uvd, mm.vclk);
        t.p32(uvd + 4, mm.dclk);
        armador.voltajes(&mut t, uvd + 8, par, 0);
        t.p8(uvd + 12, divisor(ordenes, mmio, mm.vclk)?);
        t.p8(uvd + 13, divisor(ordenes, mmio, mm.dclk)?);
        for (tabla, khz10) in [(VCE, mm.eclk), (ACP, mm.aclk)] {
            let en = tabla + n * PASO_EXTRA;
            t.p32(en, khz10);
            armador.voltajes(&mut t, en + 4, par, 0);
            t.p8(en + 8, divisor(ordenes, mmio, khz10)?);
        }
    }
    for en in [NIVELES_UVD, NIVELES_VCE, NIVELES_ACP] {
        t.p8(en, byte(placa.multimedia.len()));
    }

    // El arranque.
    let primero = |relojes: &mut dyn Iterator<Item = u32>, pedido: u32| {
        byte(relojes.enumerate().find(|(_, k)| *k >= pedido).map_or(0, |(i, _)| i))
    };
    t.p8(BOOT_MOTOR, primero(&mut placa.motor.iter().map(|m| m.khz10), arranque.motor_khz10));
    t.p8(BOOT_MEMORIA, primero(&mut placa.memoria.iter().map(|m| m.khz10), arranque.memoria_khz10));
    t.p8(BOOT_VOLTAJE, indice(tensiones.vddc.iter().map(|p| p.mv), arranque.vddc));
    t.p8(BOOT_VOLTAJE + 1, indice(armador.vddci.iter().copied(), arranque.vddci));
    t.p16(BOOT_MVDD, arranque.mvdd);

    // PowerTune.
    let potencia = placa.potencia;
    let configurable =
        if (10..=potencia.tdp_w).contains(&potencia.configurable_w) { potencia.configurable_w } else { potencia.tdp_w };
    t.p16(TDP_DE_FABRICA, potencia.tdp_w.saturating_mul(256));
    t.p16(TDP_OBJETIVO, configurable.saturating_mul(256));
    t.p16(TEMPERATURA_ALTA, potencia.temperatura.saturating_mul(256));
    t.p16(TEMPERATURA_BAJA, potencia.temperatura.saturating_sub(1).saturating_mul(256));
    for (n, (&r, &rc)) in DTE_R_TONGA.iter().zip(&DTE_RC_TONGA).enumerate() {
        t.p16(DTE_R + n * 2, r);
        t.p16(DTE_RC + n * 2, rc);
    }
    t.p8(AMBIENTE_BASE, 45);
    t.p8(TJ_MAXIMA, u8::try_from(potencia.temperatura).unwrap_or(u8::MAX));
    t.p8(TJ_HISTERESIS, 8);
    t.p32(GRADIENTE, 0xb_0000);

    let banderas = if gddr5 { ES_GDDR5 } else { 0 };
    t.p32(SYSTEM_FLAGS, banderas | if ancho::canales(mmio) <= 2 { POCOS_CANALES } else { 0 });
    t.p32(PASO_DE_RELOJ, 0x4000);
    for en in [
        CAMBIA_VOLTAJE_MOTOR,
        FRENO_MOTOR,
        INTERVALO_MOTOR,
        INTERVALO_VOLTAJE,
        INTERVALO_TERMICO,
        CAMBIA_VOLTAJE_MEMORIA,
        INTERVALO_MEMORIA,
        FRENO_MEMORIA,
        INTERVALO_ENLACE,
    ] {
        t.p8(en, 1);
    }
    t.p8(ENLACE_DE_ARRANQUE, byte(niveles_enlace));
    t.p8(PATA_TERMICA, 17);
    t.p8(VRHOT_PATA, placa.pata_vrhot.unwrap_or(PATA_SIN_USAR));
    t.p8(CA_CC_PATA, placa.pata_ca_cc.unwrap_or(PATA_SIN_USAR));
    t.p8(SALIDA_TERMICA, 17);
    t.p8(SALIDA_POLARIDAD, 1);

    // Los tiempos de memoria de cada pareja de relojes.
    let mut arbitro = Tabla::de(LARGO_ARBITRO);
    for (i, motor) in placa.motor.iter().enumerate() {
        for (j, memoria) in placa.memoria.iter().enumerate() {
            ordenes.tiempos_de_memoria(mmio, motor.khz10, memoria.khz10)?;
            let en = (i * 4 + j) * 12;
            arbitro.p32(en, mmio.leer(MC_ARB_DRAM_TIMING));
            arbitro.p32(en + 4, mmio.leer(MC_ARB_DRAM_TIMING2));
            arbitro.p8(en + 8, (mmio.leer(MC_ARB_BURST_TIME) & 0x1f) as u8);
        }
    }

    // Lo que el controlador de memoria cambia con cada reloj.
    let tabla_mc = gddr::TablaMc::leer(ordenes.atom(), mmio, gddr5, false, false)?;
    let mut mc = Tabla::de(LARGO_MC);
    let mut cuantos = 0;
    for (n, (bajo, registro)) in tabla_mc.direcciones().enumerate().take(gddr::REGISTROS_DE_MC) {
        mc.p16(MC_DIRECCIONES + n * 4, bajo);
        mc.p16(MC_DIRECCIONES + n * 4 + 2, registro);
        cuantos = n + 1;
    }
    mc.p8(0, byte(cuantos));
    for (j, memoria) in placa.memoria.iter().enumerate() {
        for (n, valor) in tabla_mc.valores(memoria.khz10).enumerate().take(gddr::REGISTROS_DE_MC) {
            mc.p32(MC_DATOS + j * MC_PASO + n * 4, valor);
        }
    }

    Ok(Armada { dpm: t.0, arbitro: arbitro.0, memoria_mc: mc.0 })
}

/// Los fusibles de PowerTune (`SMU72_Discrete_PmFuses`).
pub fn fusibles(placa: &Placa) -> Vec<u8> {
    let mut t = Tabla::de(LARGO_FUSIBLES);
    let potencia = placa.potencia;
    // La línea de carga por SVI2 y el tope de corriente.
    t.p8(0, 1);
    t.p8(1, 0x0f);
    t.p8(2, 3);
    t.p16(4, potencia.tdc_a.saturating_mul(256));
    t.p8(6, 0xfd);
    t.p8(7, 0x19);
    t.p8(8, 5);
    t.p16(56, potencia.fuga_alta / 100 * 256);
    t.p16(58, potencia.fuga_baja / 100 * 256);
    t.0
}
