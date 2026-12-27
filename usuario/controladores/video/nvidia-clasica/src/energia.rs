//! Temperatura, ventilador y relojes, y poner en marcha una placa que no
//! arrancó (tras dormir o en una secundaria). Registros y formatos: I-091.
//!
//! El ventilador queda como lo manejan la placa y su firmware; el módulo solo
//! lo pone al máximo si la GPU pasa de la temperatura de peligro. Los relojes
//! no se cambian: en Kepler y Maxwell 1 hace falta el entrenamiento de la
//! memoria; desde Maxwell 2 solo el firmware firmado puede.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

use crate::bios::dcb::{Dcb, Gpio, funcion};
use crate::bios::guiones::{self, Soporte as _};
use crate::bios::Bios;
use crate::chip::{Chip, Familia};
use crate::soporte::Soporte;

/// Con esta temperatura el ventilador va al máximo, en milésimas de grado.
const PELIGRO: i32 = 95_000;
/// Y se suelta al bajar de esta.
const SEGURA: i32 = 80_000;

/// La temperatura de la GPU en milésimas de grado.
pub fn temperatura(regs: &Registros, chip: &Chip) -> Option<i32> {
    let grados = if chip.familia >= Familia::Pascal {
        let v = regs.leer32(0x02_0460);
        (v & 0x2000_0000 != 0).then_some((v & 0x0001_fff8) >> 8)?
    } else {
        regs.leer32(0x02_0400)
    };
    (1..=150).contains(&grados).then(|| grados as i32 * 1000)
}

/// Las revoluciones que mide el tacómetro, si está encendido.
pub fn revoluciones(regs: &Registros) -> Option<u32> {
    (regs.leer32(0x00_e720) & 1 != 0).then(|| (regs.leer32(0x00_e728) & 0xffff) * 30)
}

/// El ventilador, si la placa lo maneja con un PWM del chip.
#[derive(Clone, Copy)]
pub struct Ventilador {
    linea: u8,
    /// 0 o 1 para los PWM generales; 2 el del sensor térmico.
    generador: u8,
    invertido: bool,
}

impl Ventilador {
    pub fn de(regs: &Registros, dcb: &Dcb) -> Option<Ventilador> {
        let g: &Gpio = dcb.gpio(funcion::VENTILADOR)?;
        if g.linea >= 32 {
            return None;
        }
        let v = regs.leer32(0x00_d610 + usize::from(g.linea) * 4);
        if v & 0xc0 > 0x40 {
            return None;
        }
        let generador = match v & 0x1f {
            0x1c => 0,
            0x19 => 1,
            0x00 | 0x1e => 2,
            _ => return None,
        };
        Some(Ventilador { linea: g.linea, generador, invertido: g.logica[0] & 1 != 0 })
    }

    fn registros(self) -> (usize, usize) {
        match self.generador {
            2 => (0x02_00d8, 0x02_00dc),
            n => (0x00_e114 + usize::from(n) * 8, 0x00_e118 + usize::from(n) * 8),
        }
    }

    /// Divisor y ciclo en uso; (0, 0) si la línea no está sacando el PWM.
    fn leer(self, regs: &Registros) -> (u32, u32) {
        let (d, c) = self.registros();
        let mascara = match self.generador {
            2 => 0x1fff,
            _ if regs.leer32(0x00_d610 + usize::from(self.linea) * 4) & 0x40 == 0 => return (0, 0),
            _ => 0x1fff_ffff,
        };
        (regs.leer32(d) & mascara, regs.leer32(c) & mascara)
    }

    /// El porcentaje de ciclo, de 0 a 100.
    pub fn ciclo(self, regs: &Registros) -> Option<u32> {
        let (divisor, ciclo) = self.leer(regs);
        if divisor == 0 {
            return None;
        }
        let ciclo = ciclo.min(divisor);
        let ciclo = if self.invertido { divisor - ciclo } else { ciclo };
        Some((u64::from(ciclo) * 100 / u64::from(divisor)) as u32)
    }

    fn escribir(self, regs: &Registros, divisor: u32, ciclo: u32) {
        let (d, c) = self.registros();
        if self.generador == 2 {
            regs.cambiar32(d, 0x1fff, divisor & 0x1fff);
            regs.escribir32(c, ciclo & 0x1fff | 0x4000_0000);
        } else {
            regs.escribir32(d, divisor);
            regs.escribir32(c, ciclo | 0x8000_0000);
            regs.cambiar32(0x00_d610 + usize::from(self.linea) * 4, 0x0000_00c0, 0x40);
        }
    }
}

/// Lo que el módulo tocó del ventilador para volverlo a como estaba.
#[derive(Default)]
pub struct Guardia {
    antes: Option<(u32, u32)>,
}

impl Guardia {
    /// Mira la temperatura y pone o suelta el ventilador. Devuelve un aviso si
    /// hizo algo.
    pub fn mirar(&mut self, regs: &Registros, chip: &Chip, ventilador: Option<Ventilador>) -> Option<String> {
        let t = temperatura(regs, chip)?;
        let v = ventilador?;
        if t >= PELIGRO && self.antes.is_none() {
            let (divisor, ciclo) = v.leer(regs);
            if divisor == 0 {
                return None;
            }
            self.antes = Some((divisor, ciclo));
            v.escribir(regs, divisor, if v.invertido { 0 } else { divisor });
            return Some(format!("la GPU llegó a {} °C: ventilador al máximo", t / 1000));
        }
        if t <= SEGURA
            && let Some((divisor, ciclo)) = self.antes.take()
        {
            v.escribir(regs, divisor, ciclo);
            return Some(format!("la GPU bajó a {} °C: el ventilador vuelve a como estaba", t / 1000));
        }
        None
    }

    /// Después de dormir la placa vuelve a mandar en el ventilador.
    pub fn olvidar(&mut self) {
        self.antes = None;
    }
}

// --- Relojes (lectura) ------------------------------------------------------------------------

/// Los relojes que se saben leer: nombre y kHz. Desde Maxwell 2 solo GPC, con
/// los registros que envytools declara desde Fermi en adelante y con su PLL
/// fijado; la memoria de esos chips no se lee.
pub fn relojes(regs: &Registros, chip: &Chip) -> Vec<(String, u32)> {
    let cristal = chip.cristal_khz;
    let mut lista = Vec::new();
    if chip.familia > Familia::Maxwell1 {
        // Con el PLL elegido, sin fijarse lo leído no quiere decir nada.
        let sin_fijar = regs.leer32(0x13_7100) & 1 != 0 && regs.leer32(0x13_7000) & 0x0002_0000 == 0;
        let gpc = if sin_fijar { 0 } else { reloj_dominio(regs, cristal, 0) };
        if (27_000..=3_000_000).contains(&gpc) {
            lista.push((String::from("GPC"), gpc));
        }
        return lista;
    }
    let gpc = reloj_dominio(regs, cristal, 0);
    if gpc != 0 {
        lista.push((String::from("GPC"), gpc));
    }
    let memoria = match regs.leer32(0x13_73f4) & 0x0f {
        1 => pll(regs, cristal, 0x13_2020),
        2 => pll(regs, cristal, 0x13_2000),
        _ => 0,
    };
    if memoria != 0 {
        lista.push((String::from("memoria"), memoria));
    }
    lista
}

fn acotar(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// Los PLL que alimentan los dominios.
fn pll(regs: &Registros, cristal: u32, pll_: usize) -> u32 {
    if regs.leer32(pll_) & 1 == 0 {
        return 0;
    }
    let coeficientes = regs.leer32(pll_ + 4);
    let m = coeficientes & 0xff;
    let n = (coeficientes & 0xff00) >> 8;
    let mut p = (coeficientes & 0x003f_0000) >> 16;
    let mut fraccion = 0xf000u32;
    let fuente = match pll_ {
        0x00_e800 | 0x00_e820 => {
            p = 1;
            cristal
        }
        0x13_2000 => {
            p = if coeficientes & 0x1000_0000 != 0 { 2 } else { 1 };
            pll(regs, cristal, 0x13_2020)
        }
        0x13_2020 => {
            fraccion = regs.leer32(pll_ + 0x10) >> 16;
            divisor(regs, cristal, 0, 0x13_7320, 0x13_7330)
        }
        0x13_7000 | 0x13_70e0 => divisor(regs, cristal, (pll_ & 0xff) / 0x20, 0x13_7120, 0x13_7140),
        _ => return 0,
    };
    let fraccional = u64::from((fraccion.wrapping_add(4096) & 0xffff) as u16) * u64::from(fuente) >> 13;
    let base = u64::from(fuente) * u64::from(n) + fraccional;
    let divide = u64::from(m) * u64::from(p.max(1));
    if divide == 0 { 0 } else { acotar(base / divide) }
}

/// El VCO que alimenta la fuente.
pub fn vco(regs: &Registros, cristal: u32, fuente: usize) -> u32 {
    let elegido = if regs.leer32(fuente) & 0x100 == 0 { 0x00_e800 } else { 0x00_e820 };
    pll(regs, cristal, elegido)
}

/// El reloj que da la fuente `n` con su divisor.
pub fn divisor(regs: &Registros, cristal: u32, n: usize, fuentes: usize, controles: usize) -> u32 {
    let fuente = regs.leer32(fuentes + n * 4);
    let control = regs.leer32(controles + n * 4);
    match fuente & 3 {
        0 => {
            if fuente & 0x0003_0000 != 0x0003_0000 {
                cristal
            } else {
                108_000
            }
        }
        2 => 100_000,
        3 => {
            let v = vco(regs, cristal, fuentes + n * 4);
            if control & 0x8000_0000 != 0 {
                acotar(u64::from(v) * 2 / u64::from((control & 0x3f) + 2))
            } else {
                v
            }
        }
        _ => 0,
    }
}

/// El reloj de un dominio (0 GPC, 1 ROP, 2 HUB, 7 SYS…).
fn reloj_dominio(regs: &Registros, cristal: u32, i: usize) -> u32 {
    let control = regs.leer32(0x13_7250 + i * 4);
    let (reloj, con_pll) = if i < 7 && regs.leer32(0x13_7100) & (1 << i) != 0 {
        (pll(regs, cristal, 0x13_7000 + i * 0x20), true)
    } else {
        (divisor(regs, cristal, i, 0x13_7160, 0x13_71d0), false)
    };
    if control & 0x8000_0000 == 0 {
        return reloj;
    }
    let d = if con_pll { (control & 0x3f00) >> 8 } else { control & 0x3f };
    acotar(u64::from(reloj) * 2 / u64::from(d + 2))
}

// --- Poner en marcha ---------------------------------------------------------------------------

/// Si la placa todavía no corrió los guiones de arranque del VBIOS.
fn sin_arrancar(s: &mut Soporte<'_>) -> bool {
    if s.regs.leer32(0x02_240c) & 2 != 0 {
        return false;
    }
    // Algunos VBIOS no marcan el bit: el VGA también lo dice.
    let mut vga = |indice: u8| {
        s.vga_escribir(0, 0x3d4, indice);
        s.vga_leer(0, 0x3d5)
    };
    vga(0x00) == 0 && vga(0x1a) == 0
}

/// Corre el arranque de la placa si hace falta. Dice si lo hizo.
pub fn arrancar(s: &mut Soporte<'_>) -> Result<bool, Fallo> {
    if !sin_arrancar(s) {
        return Ok(false);
    }
    let (bios, dcb) = (s.bios, s.dcb);
    if s.chip.familia >= Familia::Maxwell2 {
        arranque_pmu(s.regs, bios).map_err(|f| f.en("arranque por el PMU"))?;
    } else {
        guiones::arranque(s, bios, dcb).map_err(|f| f.en("guiones de arranque del VBIOS"))?;
    }
    Ok(true)
}

/// Un programa del PMU en el VBIOS (tabla BIT «p»).
struct Programa {
    inicio_pmu: u32,
    argumentos_pmu: u32,
    arranque: usize,
    arranque_pmu: u32,
    arranque_largo: u32,
    codigo: usize,
    codigo_pmu: u32,
    codigo_largo: u32,
    datos: usize,
    datos_pmu: u32,
    datos_largo: u32,
}

/// El programa del tipo `tipo` (4 el de arranque de la placa, 1 el que cuida
/// los ventiladores).
fn programa(bios: &Bios, tipo: u8) -> Option<Programa> {
    let p = bios.bit(b'p')?;
    if p.version != 2 || p.largo < 4 {
        return None;
    }
    let tabla = bios.r32(p.datos) as usize;
    if tabla == 0 {
        return None;
    }
    let cabecera = usize::from(bios.r8(tabla + 1));
    let largo = usize::from(bios.r8(tabla + 2));
    let cuantas = usize::from(bios.r8(tabla + 3));
    let entrada = (0..cuantas).map(|i| tabla + cabecera + i * largo).find(|&e| bios.r8(e) == tipo)?;
    let d = bios.r32(entrada + 2) as usize;
    if d == 0 {
        return None;
    }
    let inicio = d + 0x30;
    let arranque_pmu = bios.r32(d + 0x10).wrapping_add(bios.r32(d + 0x18));
    let arranque_largo = bios.r32(d + 0x1c).wrapping_sub(bios.r32(d + 0x18));
    let r = Programa {
        inicio_pmu: bios.r32(d + 0x08),
        argumentos_pmu: bios.r32(d + 0x0c),
        arranque: inicio,
        arranque_pmu,
        arranque_largo,
        codigo: inicio.checked_add(arranque_largo as usize)?,
        codigo_pmu: arranque_pmu.wrapping_add(arranque_largo),
        codigo_largo: bios.r32(d + 0x20),
        datos: inicio.checked_add(bios.r32(d + 0x24) as usize)?,
        datos_pmu: bios.r32(d + 0x28),
        datos_largo: bios.r32(d + 0x2c),
    };
    let cabe = |donde: usize, largo: u32| {
        largo < 0x10_000 && donde.checked_add(largo as usize).is_some_and(|f| f <= bios.largo() * 2)
    };
    (cabe(r.arranque, r.arranque_largo) && cabe(r.codigo, r.codigo_largo) && cabe(r.datos, r.datos_largo))
        .then_some(r)
}

/// Reinicia el falcon del PMU (bit 13 de `NV_PMC_ENABLE`).
fn reiniciar_pmu(regs: &Registros) -> Result<(), Fallo> {
    regs.cambiar32(0x10_a048, 0x3, 0);
    regs.escribir32(0x10_a014, u32::MAX);
    regs.cambiar32(0x00_0200, 0x2000, 0);
    regs.asentar(0x00_0200);
    regs.cambiar32(0x00_0200, 0x2000, 0x2000);
    regs.asentar(0x00_0200);
    regs.cambiar32(0x10_a040, 0, 0);
    espera::bits("el PMU no termina de limpiar su memoria", 10_000, 0x6, 0, || regs.leer32(0x10_a10c))?;
    regs.escribir32(0x10_a084, regs.leer32(0x00_0000));
    Ok(())
}

/// Carga código en la IMEM del PMU, por bloques de 256 bytes.
fn codigo(regs: &Registros, bios: &Bios, en_pmu: u32, desde: usize, largo: u32, seguro: bool) {
    regs.escribir32(0x10_a180, 0x0100_0000 | u32::from(seguro) << 28 | en_pmu);
    let mut i = 0u32;
    while i < largo {
        if i & 0xff == 0 {
            regs.escribir32(0x10_a188, (en_pmu.wrapping_add(i)) >> 8);
        }
        regs.escribir32(0x10_a184, bios.r32(desde + i as usize));
        i += 4;
    }
    while i & 0xff != 0 {
        regs.escribir32(0x10_a184, 0);
        i += 4;
    }
}

fn datos(regs: &Registros, bios: &Bios, en_pmu: u32, desde: usize, largo: u32) {
    regs.escribir32(0x10_a1c0, 0x0100_0000 | en_pmu);
    for i in (0..largo).step_by(4) {
        regs.escribir32(0x10_a1c4, bios.r32(desde + i as usize));
    }
}

/// La dirección en la DMEM que el programa anota en sus argumentos.
fn argumento(regs: &Registros, argumentos: u32, cual: u32) -> u32 {
    regs.escribir32(0x10_a1c0, argumentos);
    let base = regs.leer32(0x10_a1c4).wrapping_add(cual);
    regs.escribir32(0x10_a1c0, base);
    regs.leer32(0x10_a1c4)
}

fn cargar(regs: &Registros, bios: &Bios, p: &Programa) -> Result<(), Fallo> {
    reiniciar_pmu(regs)?;
    codigo(regs, bios, p.arranque_pmu, p.arranque, p.arranque_largo, false);
    codigo(regs, bios, p.codigo_pmu, p.codigo, p.codigo_largo, true);
    datos(regs, bios, p.datos_pmu, p.datos, p.datos_largo);
    Ok(())
}

fn ejecutar(regs: &Registros, inicio: u32) {
    regs.escribir32(0x10_a104, inicio);
    regs.escribir32(0x10_a10c, 0);
    regs.escribir32(0x10_a100, 0x2);
}

/// Desde Maxwell 2 los guiones de arranque los corre el programa DEVINIT del
/// VBIOS en el PMU; después se carga el que cuida los ventiladores.
fn arranque_pmu(regs: &Registros, bios: &Bios) -> Result<(), Fallo> {
    let i = bios.bit(b'I').filter(|i| i.version == 1 && i.largo >= 0x1c);
    let i = i.ok_or_else(|| Fallo::protocolo("VBIOS sin los datos de arranque del PMU (BIT I)"))?;
    let devinit = programa(bios, 0x04).ok_or_else(|| Fallo::protocolo("VBIOS sin el programa DEVINIT del PMU"))?;
    cargar(regs, bios, &devinit)?;
    // Las tablas que usan los guiones y los guiones mismos.
    for (cual, desde, largo) in [(0x08, 0x14, 0x16), (0x10, 0x18, 0x1a)] {
        let en = argumento(regs, devinit.argumentos_pmu.wrapping_add(0x08), cual);
        let imagen = usize::from(bios.r16(i.datos + desde));
        let largo = u32::from(bios.r16(i.datos + largo));
        datos(regs, bios, en, imagen, largo);
    }
    regs.escribir32(0x10_a040, 0x0000_5000);
    ejecutar(regs, devinit.inicio_pmu);
    espera::bits("el programa DEVINIT del PMU no termina", 2_000_000, 0x2000, 0x2000, || regs.leer32(0x10_a040))?;
    if let Some(cuidador) = programa(bios, 0x01) {
        cargar(regs, bios, &cuidador)?;
        ejecutar(regs, cuidador.inicio_pmu);
    }
    Ok(())
}
