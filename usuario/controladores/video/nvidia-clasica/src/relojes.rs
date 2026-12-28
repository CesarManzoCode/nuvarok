//! Cambiar los relojes del núcleo y la tensión en Kepler y Maxwell 1, donde no
//! hace falta firmware firmado. Los estados de rendimiento, los escalones, la
//! tensión de cada uno y cómo se la regula salen de las tablas del VBIOS (BIT
//! «P»). La memoria se queda como está: cambiarla pide reentrenarla. Desde
//! Maxwell 2 esto solo lo hace el firmware firmado. Fuentes: I-091.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::Perfil;
use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};

use crate::bios::Bios;
use crate::bios::dcb::{Dcb, Gpio};
use crate::bios::pll;
use crate::bus;
use crate::chip::{Chip, Familia};
use crate::energia;

/// Cada dominio: su índice en las tablas del VBIOS, su número en el hardware y
/// si sigue al reloj del escalón. GPC, HUB a 2×, ROP, SYS, HUB a 1×, video y PMU.
const DOMINIOS: [(usize, usize, bool); 7] =
    [(0, 0, true), (1, 2, true), (2, 1, true), (4, 7, true), (5, 8, false), (6, 14, false), (7, 12, false)];
/// Los dominios que tienen PLL propio o compartido.
const CON_PLL: u16 = 0xff87;
/// El reloj de SYS en las tablas: el PLL que usan los dominios 8 en adelante.
const SYS: usize = 4;
/// Las funciones de GPIO que dan los bits del código de tensión, y la del PWM.
const VID: [u8; 8] = [0x04, 0x05, 0x06, 0x1a, 0x73, 0x74, 0x75, 0x76];
const VID_PWM: u8 = 0x81;

/// Lo que se le escribe a un dominio.
#[derive(Clone, Copy, Debug, Default)]
struct Dominio {
    pll: bool,
    fuente: u32,
    divisor_fuente: u32,
    divisor_final: u32,
    coeficientes: u32,
}

/// Una frecuencia por dominio de las tablas (kHz; 0, no se toca) y su tensión.
#[derive(Clone, Copy, Debug)]
struct Punto {
    tension: u8,
    khz: [u32; 8],
}

struct Nivel {
    base: Punto,
    /// Los escalones del estado, de menor a mayor.
    escalones: Vec<Punto>,
}

enum Control {
    Pwm { frecuencia: u32, base: u32, rango: u32 },
    Gpio { lineas: Vec<(u8, Gpio)>, codigos: Vec<(u32, u8)> },
}

struct Tension {
    control: Control,
    /// La tabla que traduce un identificador de tensión a microvoltios.
    mapa: (usize, u8, usize, usize, usize),
    speedo: i64,
    maximo: u32,
    /// Identificadores que ponen techo además de `maximo` (0xff: ninguno).
    techos: [u8; 3],
}

/// Cómo estaba todo antes del primer cambio.
#[derive(Clone, Copy)]
struct Arranque {
    dominios: [Option<Dominio>; 16],
    tension: Option<u32>,
    /// El reloj de GPC (0: no se pudo leer).
    khz: u32,
}

/// Si `khz` cae entre los topes, en MHz.
fn dentro(khz: u32, (minimo, maximo): (u32, u32)) -> bool {
    (minimo..=maximo).contains(&(khz / 1000))
}

/// La temperatura en grados, que hace falta para elegir la tensión.
fn grados(regs: &Registros, chip: &Chip) -> Result<i64, Fallo> {
    energia::temperatura(regs, chip)
        .map(|m| i64::from(m / 1000))
        .ok_or_else(|| Fallo::no_soportado("cambiar la tensión sin saber la temperatura"))
}

/// Lo que se sabe para cambiar de relojes, leído la primera vez que se pide.
pub struct Perfiles {
    /// De menor a mayor reloj de GPC.
    niveles: Vec<Nivel>,
    tension: Tension,
    /// El reloj de GPC de base de la placa: no se pasa de él (0: no lo dice).
    base_khz: u32,
    arranque: Option<Arranque>,
}

// --- Las tablas del VBIOS ----------------------------------------------------------------------

/// El puntero de 32 bits que la tabla BIT «P» (versión 2) tiene en `d`.
fn puntero(bios: &Bios, d: usize) -> Option<usize> {
    let p = bios.bit(b'P')?;
    if p.version != 2 || p.largo < d + 4 {
        return None;
    }
    let t = bios.r32(p.datos + d) as usize;
    (t != 0 && t < bios.largo().saturating_mul(2)).then_some(t)
}

/// El ajuste de la tabla de «boost»: el reloj acotado a lo que el estado
/// permite en ese dominio y, si `porcentaje`, escalado.
fn ajustar(bios: &Bios, estado: u8, dominio: usize, khz: u32, porcentaje: bool) -> u32 {
    let Some(t) = puntero(bios, 0x30).filter(|&t| bios.r8(t) == 0x11) else { return khz };
    let (cabecera, largo) = (usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)));
    let (sub_largo, subs, cuantas) =
        (usize::from(bios.r8(t + 3)), usize::from(bios.r8(t + 4)), usize::from(bios.r8(t + 5)));
    for i in 0..cuantas {
        let e = t + cabecera + i * (largo + subs * sub_largo);
        if (bios.r16(e) & 0x01e0) >> 5 != u16::from(estado) {
            continue;
        }
        let limite = |d: usize| u32::from(bios.r16(d)) * 1000;
        let mut v = khz.max(limite(e + 2)).min(limite(e + 4));
        for j in 0..subs {
            let s = e + largo + j * sub_largo;
            if usize::from(bios.r8(s)) == dominio {
                if porcentaje {
                    v = (u64::from(v) * u64::from(bios.r8(s + 1)) / 100).min(u64::from(u32::MAX)) as u32;
                }
                v = v.max(limite(s + 2)).min(limite(s + 4));
                break;
            }
        }
        return v;
    }
    khz
}

/// Los escalones de un estado: los de la tabla «cstep» hasta el que ella dice.
fn escalones(bios: &Bios, estado: u8, base: &Punto) -> Vec<Punto> {
    let mut lista = Vec::new();
    let Some(t) = puntero(bios, 0x34).filter(|&t| bios.r8(t) == 0x10) else { return lista };
    let (cabecera, largo, cuantas) =
        (usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)), usize::from(bios.r8(t + 3)));
    let (x_largo, x_cuantas) = (usize::from(bios.r8(t + 4)), usize::from(bios.r8(t + 5)));
    let Some(tope) = (0..cuantas)
        .map(|i| t + cabecera + i * largo)
        .find(|&e| (bios.r16(e) & 0x01e0) >> 5 == u16::from(estado))
        .map(|e| usize::from(bios.r8(e + 3)))
    else {
        return lista;
    };
    let x = t + cabecera + cuantas * largo;
    for i in 0..x_cuantas.min(tope.saturating_add(1)) {
        let e = x + i * x_largo;
        let khz = u32::from(bios.r16(e)) * 1000;
        if khz == 0 {
            continue;
        }
        let mut punto = Punto { tension: bios.r8(e + 4), khz: base.khz };
        for (d, _, nucleo) in DOMINIOS {
            if nucleo {
                punto.khz[d] = ajustar(bios, estado, d, khz, true);
            }
        }
        lista.push(punto);
    }
    lista
}

/// Los estados de rendimiento (tabla de la versión 0x40).
fn niveles(bios: &Bios) -> Result<Vec<Nivel>, Fallo> {
    let t = puntero(bios, 0).ok_or_else(|| Fallo::no_soportado("el VBIOS no trae tabla de rendimiento"))?;
    let version = bios.r8(t);
    if version != 0x40 {
        return Err(Fallo::no_soportado(&format!("tabla de rendimiento de versión {version:#04x}")));
    }
    let (cabecera, largo) = (usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)));
    let (sub_largo, subs, cuantas) =
        (usize::from(bios.r8(t + 3)), usize::from(bios.r8(t + 4)), usize::from(bios.r8(t + 5)));
    let mut lista = Vec::new();
    for i in 0..cuantas {
        let e = t + cabecera + i * (largo + subs * sub_largo);
        let estado = bios.r8(e);
        if estado == 0xff {
            continue;
        }
        let mut base = Punto { tension: bios.r8(e + 2), khz: [0; 8] };
        for (d, _, nucleo) in DOMINIOS {
            if d < subs {
                let khz = u32::from(bios.r16(e + largo + d * sub_largo) & 0x3fff) * 1000;
                base.khz[d] = if nucleo && khz != 0 { ajustar(bios, estado, d, khz, false) } else { khz };
            }
        }
        if base.khz[0] == 0 {
            continue;
        }
        let escalones = escalones(bios, estado, &base);
        lista.push(Nivel { base, escalones });
    }
    lista.sort_by_key(|n| n.base.khz[0]);
    if lista.is_empty() {
        return Err(Fallo::no_soportado("la tabla de rendimiento no tiene ningún estado"));
    }
    Ok(lista)
}

/// El reloj de base de la placa (tabla «vpstate»).
fn base_khz(bios: &Bios) -> u32 {
    let Some(t) = puntero(bios, 0x38).filter(|&t| bios.r8(t) == 0x10) else { return 0 };
    let (cabecera, largo) = (usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)));
    let (sub_largo, subs, cuantas) =
        (usize::from(bios.r8(t + 3)), usize::from(bios.r8(t + 4)), usize::from(bios.r8(t + 5)));
    let base = usize::from(bios.r8(t + 0x0f));
    if base > cuantas {
        return 0;
    }
    u32::from(bios.r16(t + cabecera + base * (largo + subs * sub_largo) + 5)) * 1000
}

/// El número que mide la calidad de este chip, de sus fusibles.
fn speedo(regs: &Registros, chip: &Chip) -> u32 {
    regs.escribir32(0x12_2634, 0);
    let v = if chip.familia == Familia::Kepler {
        let habilitado = regs.leer32(0x02_2400);
        regs.escribir32(0x02_2400, habilitado | 0x800);
        let antes = regs.leer32(0x02_1000);
        regs.escribir32(0x02_1000, antes | 1);
        let v = regs.leer32(0x02_14a8);
        regs.escribir32(0x02_1000, antes);
        regs.escribir32(0x02_2400, habilitado);
        v
    } else {
        regs.leer32(0x02_14a8)
    };
    regs.escribir32(0x12_2634, 0x41);
    v
}

impl Tension {
    fn leer(regs: &Registros, bios: &Bios, chip: &Chip, dcb: &Dcb) -> Result<Tension, Fallo> {
        let falta = |que: &str| Fallo::no_soportado(&format!("regular la tensión: {que}"));
        let t = puntero(bios, 0x0c).ok_or_else(|| falta("el VBIOS no trae su tabla"))?;
        let version = bios.r8(t);
        let campo = |d: usize| usize::from(bios.r8(t + d));
        let (cabecera, cuantas, largo) = match version {
            0x12 => (5, campo(2), campo(1)),
            0x20 => (campo(1), campo(2), campo(3)),
            0x30 | 0x40 | 0x50 => (campo(1), campo(3), campo(2)),
            v => return Err(falta(&format!("tabla de versión {v:#04x}"))),
        };
        // Lo que describe el regulador: base y paso si va por rango.
        let (mut pwm, mut mascara, mut rango_base, mut paso, mut techo) = (None, 0u32, 0u32, 0u32, 0u32);
        match version {
            0x12 => mascara = u32::from(bios.r8(t + 4)),
            0x20 => mascara = u32::from(bios.r8(t + 5)),
            0x30 => mascara = u32::from(bios.r8(t + 4)),
            0x40 => {
                rango_base = bios.r32(t + 4);
                paso = u32::from(bios.r16(t + 8));
                mascara = u32::from(bios.r8(t + 0x0b));
                techo = bios.r32(t + 0x0e);
            }
            _ => {
                let base = bios.r32(t + 0x12) & 0x00ff_ffff;
                if bios.r32(t + 4) & 1 != 0 {
                    pwm = Some(Control::Pwm { frecuencia: bios.r32(t + 5) / 1000, base, rango: bios.r32(t + 0x16) });
                } else {
                    mascara = u32::from(bios.r8(t + 6));
                    paso = u32::from(bios.r16(t + 0x16));
                    if bios.r8(t + 4) & 2 != 0 {
                        rango_base = base;
                    }
                }
                techo = bios.r32(t + 0x0e);
            }
        }
        let (control, maximo) = match pwm {
            Some(Control::Pwm { frecuencia, base, rango }) => {
                if dcb.gpio(VID_PWM).is_none() || frecuencia == 0 || rango == 0 || base == 0 {
                    return Err(falta("el PWM que describe el VBIOS no está completo"));
                }
                (Control::Pwm { frecuencia, base, rango }, base.saturating_add(rango))
            }
            _ => {
                let mut codigos = Vec::new();
                if rango_base != 0 && paso != 0 && mascara != 0 {
                    let fin = rango_base.saturating_add(paso.saturating_mul(mascara));
                    let tope = if techo != 0 { techo } else { fin };
                    for i in 0..=mascara.min(0xff) {
                        let uv = rango_base.saturating_add(paso.saturating_mul(i));
                        if uv >= rango_base && uv <= tope {
                            codigos.push((uv, i as u8));
                        }
                    }
                } else {
                    for i in 0..cuantas {
                        let e = t + cabecera + i * largo;
                        let (uv, vid) = match version {
                            0x12 | 0x20 => (u32::from(bios.r8(e)) * 10_000, bios.r8(e + 1)),
                            0x30 => (u32::from(bios.r8(e)) * 10_000, bios.r8(e + 1) >> 2),
                            0x50 => (bios.r32(e) & 0x001f_ffff, (bios.r32(e) >> 23) as u8),
                            _ => (0, 0),
                        };
                        if uv != 0 {
                            codigos.push((uv, vid));
                        }
                    }
                }
                let lineas: Vec<(u8, Gpio)> = (0..8u8)
                    .filter(|&b| mascara & (1 << b) != 0)
                    .filter_map(|b| dcb.gpio(VID[usize::from(b)]).map(|g| (b, *g)))
                    .collect();
                let maximo = codigos.iter().map(|c| c.0).max().unwrap_or(0);
                if lineas.is_empty() || maximo == 0 {
                    return Err(falta("las líneas de GPIO de la tensión no están"));
                }
                (Control::Gpio { lineas, codigos }, maximo)
            }
        };
        let m = puntero(bios, 0x20).filter(|&m| matches!(bios.r8(m), 0x10 | 0x20));
        let m = m.ok_or_else(|| falta("el VBIOS no dice qué tensión pide cada escalón"))?;
        let (version, cabecera, largo, cuantas) =
            (bios.r8(m), usize::from(bios.r8(m + 1)), usize::from(bios.r8(m + 2)), usize::from(bios.r8(m + 3)));
        let techos = if version == 0x20 {
            [bios.r8(m + 7), bios.r8(m + 8), if largo >= 0x0c { bios.r8(m + 0x0c) } else { 0xff }]
        } else {
            [0xff; 3]
        };
        let speedo = speedo(regs, chip);
        if speedo == 0 || speedo == u32::MAX {
            return Err(falta("los fusibles no dan el número del chip (speedo)"));
        }
        Ok(Tension {
            control,
            mapa: (m, version, cabecera, largo, cuantas),
            speedo: i64::from(speedo),
            maximo,
            techos,
        })
    }

    /// Los microvoltios del identificador `id` a `grados`.
    fn microvoltios(&self, bios: &Bios, id: u8, grados: i64, vueltas: u8) -> Option<u32> {
        let (t, version, cabecera, largo, cuantas) = self.mapa;
        if usize::from(id) >= cuantas {
            return (id != 0).then(|| u32::from(id) * 10_000);
        }
        let e = t + cabecera + usize::from(id) * largo;
        let (modo, enlace, minimo, maximo, args) = if version == 0x10 {
            let a = |i: usize| i64::from(bios.r32(e + 8 + i * 4) as i32);
            (0, 0xff, bios.r32(e), bios.r32(e + 4), [a(0), a(1), a(2), 0, 0, 0])
        } else {
            let a = |i: usize| i64::from(bios.r32(e + 0x0a + i * 4) as i32);
            (bios.r8(e), bios.r8(e + 1), bios.r32(e + 2), bios.r32(e + 6), [a(0), a(1), a(2), a(3), a(4), a(5)])
        };
        let s = i128::from(self.speedo);
        let g = i128::from(grados);
        let [a0, a1, a2, a3, a4, a5] = args.map(i128::from);
        let v: i128 = match modo {
            0 => a0 / 10 + a1 * s / 10 + a2 * s * s / 100_000,
            1 => {
                (a0 * 15625 >> 18)
                    + (a1 * s * 15625 >> 18)
                    + (a2 * g * 15625 >> 10)
                    + (a3 * s * g * 15625 >> 18)
                    + (a4 * s * s * 15625 >> 30)
                    + (a5 * g * g * 15625 >> 18)
            }
            3 => (i128::from(minimo) + i128::from(maximo)) / 2,
            _ => i128::from(minimo),
        };
        let mut uv = v.clamp(i128::from(minimo), i128::from(maximo.max(minimo))) as u32;
        if enlace != 0xff {
            if vueltas == 0 {
                return None;
            }
            uv = uv.saturating_add(self.microvoltios(bios, enlace, grados, vueltas - 1)?);
        }
        Some(uv)
    }

    /// Lo más que se puede poner a `grados`.
    fn techo(&self, bios: &Bios, grados: i64) -> u32 {
        self.techos
            .iter()
            .filter(|&&id| id != 0xff)
            .filter_map(|&id| self.microvoltios(bios, id, grados, 4))
            .fold(self.maximo, u32::min)
    }

    /// La tensión que hay puesta, si se sabe.
    fn actual(&self, regs: &Registros) -> Option<u32> {
        match &self.control {
            Control::Pwm { base, rango, .. } => {
                let divisor = regs.leer32(0x02_0340);
                let ciclo = regs.leer32(0x02_0344) & 0x00ff_ffff;
                (divisor != 0).then(|| {
                    let extra = u64::from(*rango) * u64::from(ciclo) / u64::from(divisor);
                    base.saturating_add(extra.min(u64::from(u32::MAX)) as u32)
                })
            }
            Control::Gpio { lineas, codigos } => {
                let vid =
                    lineas.iter().fold(0u8, |v, (b, g)| v | u8::from(bus::gpio_activo(regs, g)) << b);
                codigos.iter().find(|c| c.1 == vid).map(|c| c.0)
            }
        }
    }

    /// Pone al menos `uv` (el primer código que llega).
    fn poner(&self, regs: &Registros, uv: u32) -> Result<(), Fallo> {
        let mal = || Fallo::no_soportado(&format!("poner {uv} µV con este regulador"));
        match &self.control {
            Control::Pwm { frecuencia, base, rango } => {
                // La referencia del PWM, en kHz.
                let divisor = 27_648_000 / (*frecuencia).max(1);
                let pedido = uv.checked_sub(*base).filter(|d| d <= rango).ok_or_else(mal)?;
                let ciclo = (u64::from(pedido) * u64::from(divisor)).div_ceil(u64::from(*rango));
                regs.escribir32(0x02_0340, divisor);
                regs.escribir32(0x02_0344, 0x8000_0000 | ciclo as u32);
            }
            Control::Gpio { lineas, codigos } => {
                let vid = codigos.iter().filter(|c| c.0 >= uv).min_by_key(|c| c.0).ok_or_else(mal)?.1;
                for (b, g) in lineas {
                    bus::gpio_poner(regs, g, vid & (1 << b) != 0);
                }
            }
        }
        // Que el regulador llegue antes de seguir.
        espera::pausa_ms(1);
        Ok(())
    }
}

// --- Los relojes de los dominios ---------------------------------------------------------------

/// El divisor (de 2 a 65, en medios) que deja `referencia` más cerca de `khz`
/// sin bajar de él, y lo que da.
fn dividir(referencia: u32, khz: u32) -> (u32, u32) {
    let doble = u64::from(referencia) * 2;
    let n = (doble / u64::from(khz.max(1))).clamp(2, 65) as u32;
    ((doble / u64::from(n)) as u32, n - 2)
}

/// Cómo dejar el dominio `h` en `khz`: solo divisores, o su PLL si queda más
/// cerca. `sys_khz` es el reloj que comparten los dominios 8 en adelante.
fn calcular(regs: &Registros, bios: &Bios, chip: &Chip, h: usize, khz: u32, sys_khz: u32) -> Dominio {
    let cristal = chip.cristal_khz;
    let (fuente, base_khz, divisor_fuente) = match khz {
        27_000 => (0, khz, 0),
        108_000 => (0x0003_0000, khz, 0),
        100_000 => (2, khz, 0),
        _ => {
            let vco = energia::vco(regs, cristal, 0x13_7160 + h * 4);
            if h < 7 {
                let (reloj, d) = dividir(vco, khz);
                (3, reloj, d)
            } else {
                (3, vco, 0)
            }
        }
    };
    let (directo, divisor_directo) = dividir(base_khz, khz);
    let (mut con_pll, mut coeficientes, mut divisor_pll) = (0u32, 0u32, 0u32);
    if directo != khz && CON_PLL & (1 << h) != 0 {
        let mut de_pll = sys_khz;
        if h <= 7 {
            let referencia = energia::divisor(regs, cristal, h, 0x13_7120, 0x13_7140);
            let registro = 0x13_7000 + h as u32 * 0x20;
            let hallado = pll::tipo_de_registro(bios, registro)
                .and_then(|t| pll::Limites::leer(bios, t, cristal).ok())
                .and_then(|l| l.calcular_entero(referencia, khz));
            de_pll = 0;
            if let Some((c, da)) = hallado {
                coeficientes = c.p << 16 | c.n << 8 | c.m;
                de_pll = da;
            }
        }
        if de_pll != 0 {
            (con_pll, divisor_pll) = dividir(de_pll, khz);
        }
    }
    let marcado = |d: u32| if d == 0 { 0 } else { 0x8000_0000 | d };
    if con_pll == 0 || khz.abs_diff(directo) <= khz.abs_diff(con_pll) {
        Dominio {
            pll: false,
            fuente,
            divisor_fuente: marcado(divisor_fuente),
            divisor_final: marcado(divisor_directo),
            coeficientes,
        }
    } else {
        let divisor_final = if divisor_pll == 0 { 0 } else { 0x8000_0000 | divisor_pll << 8 };
        Dominio { pll: true, fuente: 0x4000_0100, divisor_fuente: 0, divisor_final, coeficientes }
    }
}

/// Lo que el dominio tiene puesto ahora.
fn puesto(regs: &Registros, h: usize) -> Dominio {
    let fuente = regs.leer32(0x13_7160 + h * 4);
    let pll = if h < 7 { regs.leer32(0x13_7100) & (1 << h) != 0 } else { fuente & 0x100 != 0 };
    let coeficientes = if h <= 7 && regs.leer32(0x13_7000 + h * 0x20) & 1 != 0 {
        regs.leer32(0x13_7004 + h * 0x20)
    } else {
        0
    };
    Dominio {
        pll,
        fuente,
        divisor_fuente: regs.leer32(0x13_71d0 + h * 4) & 0x8000_003f,
        divisor_final: regs.leer32(0x13_7250 + h * 4),
        coeficientes,
    }
}

/// Programa los dominios en las etapas que pide el hardware: primero por
/// divisores, después los PLL, y al final se elige PLL donde toque.
fn programar(regs: &Registros, plan: &[Option<Dominio>; 16]) -> Result<(), Fallo> {
    let cada = || plan.iter().enumerate().filter_map(|(h, d)| d.map(|d| (h, d)));
    for (h, d) in cada().filter(|&(h, d)| h < 7 && !d.pll) {
        regs.cambiar32(0x13_71d0 + h * 4, 0x8000_003f, d.divisor_fuente);
        regs.escribir32(0x13_7160 + h * 4, d.fuente);
    }
    for (h, _) in cada().filter(|&(h, _)| h < 7) {
        regs.cambiar32(0x13_7100, 1 << h, 0);
        espera::bits("el dominio no sale de su PLL", 2000, 1 << h, 0, || regs.leer32(0x13_7100))?;
    }
    for (h, _) in cada().filter(|&(h, _)| h >= 7) {
        regs.cambiar32(0x13_7160 + h * 4, 0x0000_0100, 0);
    }
    for (h, d) in cada().filter(|&(h, _)| h <= 7) {
        let base = 0x13_7000 + h * 0x20;
        regs.cambiar32(base, 0x0000_0004, 0);
        regs.cambiar32(base, 0x0000_0001, 0);
        if d.coeficientes == 0 {
            continue;
        }
        regs.escribir32(base + 4, d.coeficientes);
        regs.cambiar32(base, 0x0000_0001, 1);
        regs.cambiar32(base, 0x0000_0010, 0);
        let fijado = espera::bits("el PLL no se fija", 2000, 0x0002_0000, 0x0002_0000, || regs.leer32(base));
        regs.cambiar32(base, 0x0000_0010, 0x10);
        fijado?;
        regs.cambiar32(base, 0x0000_0004, 4);
    }
    for (h, d) in cada().filter(|&(h, _)| h >= 7) {
        let mascara = if d.pll { 0x0000_3f00 } else { 0x0000_003f };
        regs.cambiar32(0x13_7250 + h * 4, mascara, d.divisor_final);
    }
    for (h, _) in cada().filter(|&(h, d)| h < 7 && d.pll) {
        regs.cambiar32(0x13_7100, 1 << h, 1 << h);
        espera::bits("el dominio no toma su PLL", 2000, 1 << h, 1 << h, || regs.leer32(0x13_7100))?;
    }
    for (h, _) in cada().filter(|&(h, d)| h >= 7 && d.pll) {
        regs.cambiar32(0x13_7160 + h * 4, 0x4000_0000, 0x4000_0000);
        regs.cambiar32(0x13_7160 + h * 4, 0x0000_0100, 0x100);
    }
    Ok(())
}

// --- Los perfiles ------------------------------------------------------------------------------

impl Perfiles {
    pub fn leer(regs: &Registros, bios: &Bios, chip: &Chip, dcb: &Dcb) -> Result<Perfiles, Fallo> {
        match chip.familia {
            Familia::Kepler | Familia::Maxwell1 => {}
            _ => {
                return Err(Fallo::no_soportado(
                    "cambiar los relojes: desde Maxwell 2 solo puede el firmware firmado, que no lo ofrece",
                ));
            }
        }
        Ok(Perfiles {
            niveles: niveles(bios)?,
            tension: Tension::leer(regs, bios, chip, dcb)?,
            base_khz: base_khz(bios),
            arranque: None,
        })
    }

    /// El punto y la tensión que pide, si cabe en los techos.
    fn tensar(&self, bios: &Bios, nivel: &Nivel, p: &Punto, grados: i64) -> Option<(Punto, u32)> {
        let base = self.tension.microvoltios(bios, nivel.base.tension, grados, 4).unwrap_or(0);
        let uv = self.tension.microvoltios(bios, p.tension, grados, 4)?.max(base);
        (uv <= self.tension.techo(bios, grados)).then_some((*p, uv))
    }

    /// Todos los puntos que se pueden poner a `grados`, de menor a mayor GPC.
    fn candidatos(&self, bios: &Bios, grados: i64) -> Vec<(Punto, u32)> {
        let mut lista = Vec::new();
        for nivel in &self.niveles {
            let base = nivel.escalones.is_empty().then_some(&nivel.base);
            for p in nivel.escalones.iter().chain(base) {
                if self.base_khz == 0 || p.khz[0] <= self.base_khz {
                    lista.extend(self.tensar(bios, nivel, p, grados));
                }
            }
        }
        lista.sort_by_key(|c| c.0.khz[0]);
        lista
    }

    /// El menor y el mayor reloj de GPC que admite la placa, en MHz.
    pub fn rango(&self, regs: &Registros, bios: &Bios, chip: &Chip) -> Result<(u32, u32), Fallo> {
        let lista = self.candidatos(bios, grados(regs, chip)?);
        match (lista.first(), lista.last()) {
            (Some(a), Some(b)) => Ok((a.0.khz[0] / 1000, b.0.khz[0] / 1000)),
            _ => Err(Fallo::no_soportado("ningún escalón cabe en los límites de tensión")),
        }
    }

    /// Si algún escalón cae entre los topes (MHz).
    pub fn caben(&self, regs: &Registros, bios: &Bios, chip: &Chip, topes: (u32, u32)) -> Result<bool, Fallo> {
        Ok(self.candidatos(bios, grados(regs, chip)?).iter().any(|c| dentro(c.0.khz[0], topes)))
    }

    /// El escalón más alto del nivel que cabe en los techos, y su tensión.
    fn elegir(&self, bios: &Bios, nivel: &Nivel, grados: i64) -> Result<(Punto, u32), Fallo> {
        let tensa = |p: &Punto| self.tensar(bios, nivel, p, grados);
        nivel
            .escalones
            .iter()
            .rev()
            .filter(|p| self.base_khz == 0 || p.khz[0] <= self.base_khz)
            .find_map(tensa)
            .or_else(|| if nivel.escalones.is_empty() { tensa(&nivel.base) } else { None })
            .ok_or_else(|| Fallo::no_soportado("ningún escalón de ese estado cabe en los límites de tensión"))
    }

    /// Pasa a `plan` con la tensión `uv`: se sube antes de acelerar y se baja
    /// después de frenar.
    fn pasar(&self, regs: &Registros, plan: &[Option<Dominio>; 16], uv: Option<u32>) -> Result<(), Fallo> {
        let antes = self.tension.actual(regs);
        if let Some(uv) = uv
            && antes.is_none_or(|a| uv > a)
        {
            self.tension.poner(regs, uv)?;
        }
        programar(regs, plan)?;
        if let Some(uv) = uv
            && antes.is_some_and(|a| uv < a)
        {
            self.tension.poner(regs, uv)?;
        }
        Ok(())
    }

    /// Aplica el perfil sin salirse de los topes de GPC (MHz). `Automatico`
    /// vuelve a como arrancó la placa, si eso cabe en ellos.
    pub fn fijar(
        &mut self,
        regs: &Registros,
        bios: &Bios,
        chip: &Chip,
        perfil: Perfil,
        topes: Option<(u32, u32)>,
    ) -> Result<(), Fallo> {
        let gpc = || {
            energia::relojes(regs, chip).into_iter().find(|r| r.0 == "GPC").map_or(0, |r| r.1)
        };
        let nivel = match perfil {
            Perfil::Automatico => None,
            Perfil::Ahorro => self.niveles.first(),
            Perfil::Rendimiento => self.niveles.last(),
        };
        let de_arranque = self.arranque.map_or_else(gpc, |a| a.khz);
        if perfil == Perfil::Automatico && topes.is_none_or(|t| dentro(de_arranque, t)) {
            let Some(a) = self.arranque else { return Ok(()) };
            return self.pasar(regs, &a.dominios, a.tension);
        }
        if perfil != Perfil::Automatico && nivel.is_none() {
            return Err(Fallo::no_soportado("sin estados de rendimiento"));
        }
        let grados = grados(regs, chip)?;
        let preferido = match nivel {
            Some(n) => Some(self.elegir(bios, n, grados)?),
            None => None,
        };
        let (punto, uv) = match topes {
            None => preferido.ok_or_else(|| Fallo::no_soportado("sin estados de rendimiento"))?,
            Some(t) => match preferido {
                Some(p) if dentro(p.0.khz[0], t) => p,
                _ => {
                    let lista = self.candidatos(bios, grados);
                    let mut caben = lista.iter().filter(|c| dentro(c.0.khz[0], t));
                    let quiere = preferido.map_or(de_arranque, |p| p.0.khz[0]);
                    let hallado = if quiere / 1000 < t.0 { caben.next() } else { caben.next_back() };
                    *hallado.ok_or_else(|| {
                        Fallo::nuevo(Causa::Argumento, format!("ningún escalón queda entre {} y {} MHz", t.0, t.1))
                    })?
                }
            },
        };
        let mut plan = [None; 16];
        for (d, h, _) in DOMINIOS {
            if punto.khz[d] != 0 {
                plan[h] = Some(calcular(regs, bios, chip, h, punto.khz[d], punto.khz[SYS]));
            }
        }
        if self.arranque.is_none() {
            let mut dominios = [None; 16];
            for (_, h, _) in DOMINIOS {
                if plan[h].is_some() {
                    dominios[h] = Some(puesto(regs, h));
                }
            }
            self.arranque = Some(Arranque { dominios, tension: self.tension.actual(regs), khz: de_arranque });
        }
        self.pasar(regs, &plan, Some(uv))
    }
}
