//! El búfer de datos de la pantalla (DBuf), las marcas de agua de cada nivel de
//! ahorro de la memoria, la de transición y la del cambio de frecuencia de la
//! memoria (SAGV): qué parte del búfer es de cada plano y cuándo pide datos.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::tiempos::tub;

/// Planos de una tubería, el principal incluido.
pub const PLANOS: usize = 7;
const NIVELES: usize = 8;

// Respecto de cada plano (0x100 entre planos, 0x1000 entre tuberías).
const PLANO_WM: u32 = 0x70240;
const PLANO_WM_SAGV: u32 = 0x70258;
const PLANO_WM_SAGV_TRANS: u32 = 0x7025c;
const PLANO_WM_TRANS: u32 = 0x70268;
const PLANO_BUF: u32 = 0x7027c;
const CUR_WM: u32 = 0x70140;
const CUR_WM_SAGV: u32 = 0x70158;
const CUR_WM_SAGV_TRANS: u32 = 0x7015c;
const CUR_WM_TRANS: u32 = 0x70168;
const CUR_BUF: u32 = 0x7017c;
const WM_ENCENDIDA: u32 = 1 << 31;
const WM_LINETIME: u32 = 0x45270;

const DBUF_CTL: [u32; 4] = [0x45008, 0x44fe8, 0x44300, 0x44304];
const DBUF_PEDIDO: u32 = 1 << 31;
const DBUF_ESTADO: u32 = 1 << 30;
const MBUS_CTL: u32 = 0x4438c;
const MBUS_UNIDO: u32 = 1 << 31;
const MBUS_DBOX: u32 = 0x7003c;

const PCODE_LATENCIA: u32 = 0x6;
const PCODE_SAGV: u32 = 0x21;
const PCODE_PUNTOS_MEMORIA: u32 = 0xd;
const PCODE_PUNTO: u32 = 0x1 << 8;
const PCODE_RESTRINGIR_PUNTOS: u32 = 0xe;
const PCODE_BLOQUEO_SAGV: u32 = 0x23;
/// Desde Meteor Lake las latencias están en registros.
const LATENCIA_MTL: u32 = 0x45780;
const LATENCIA_SAGV_MTL: u32 = 0x4578c;

/// La marca de un plano tiene `PLANE_WM_SAGV` además de los niveles.
fn salto_en_registros(chip: &Chip) -> bool {
    chip.pantalla >= 13 && !chip.discreta
}

fn salto_calculado(chip: &Chip) -> bool {
    chip.pantalla >= 12 && chip.familia != Familia::RocketLake
}

/// Las latencias de la memoria en cada nivel, en microsegundos.
#[derive(Clone, Copy, Debug)]
pub struct Latencias {
    us: [u32; NIVELES],
    niveles: usize,
    /// Cuánto queda la pantalla sin memoria al cambiar esta de frecuencia.
    pub salto_us: u32,
}

pub fn latencias(m: &Mmio, chip: &Chip) -> Result<Latencias, Fallo> {
    let mut us = [0u32; NIVELES];
    let niveles = if chip.pantalla >= 14 {
        for par in 0..3u32 {
            let v = m.leer(LATENCIA_MTL + par * 4);
            us[par as usize * 2] = v & 0x1fff;
            us[par as usize * 2 + 1] = v >> 16 & 0x1fff;
        }
        6
    } else {
        for grupo in 0..2u32 {
            let v = m.pcode_leer(PCODE_LATENCIA, grupo)?;
            for n in 0..4 {
                us[grupo as usize * 4 + n] = v >> (8 * n) & 0xff;
            }
        }
        if salto_en_registros(chip) { 6 } else { 8 }
    };
    if chip.familia == Familia::Dg2 {
        us.iter_mut().for_each(|v| *v *= 2);
    }
    // Un nivel sin dato anula los siguientes, y nunca bajan.
    if let Some(n) = (1..niveles).find(|&n| us[n] == 0) {
        us[n..].fill(0);
    }
    for n in 1..niveles {
        if us[n] != 0 {
            us[n] = us[n].max(us[n - 1]);
        }
    }
    // El nivel 0 en cero es que falta sumar la lectura de la memoria.
    let lectura = if us[0] != 0 {
        0
    } else if chip.pantalla >= 14 {
        6
    } else if chip.pantalla >= 12 {
        3
    } else {
        2
    };
    // Sin saber qué módulos de memoria hay, un microsegundo más (los de 16 Gb
    // lo necesitan).
    let modulos = u32::from(matches!(chip.familia, Familia::Skylake | Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake) || chip.pantalla == 11);
    for n in 0..niveles {
        if n == 0 || us[n] != 0 {
            us[n] += lectura + modulos;
        }
    }
    if matches!(chip.familia, Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake) {
        us.iter_mut().filter(|v| **v != 0).for_each(|v| *v += 4);
    }
    let salto_us = if chip.pantalla >= 14 {
        m.leer(LATENCIA_SAGV_MTL) & 0x1fff
    } else if chip.pantalla >= 12 {
        m.pcode_leer(PCODE_BLOQUEO_SAGV, 0).unwrap_or(0).min(0xffff)
    } else if chip.pantalla == 11 {
        10
    } else if chip.es_atom9() {
        0
    } else {
        30
    };
    Ok(Latencias { us, niveles, salto_us })
}

#[derive(Clone, Copy, Debug, Default)]
struct Nivel {
    bloques: u32,
    lineas: u32,
    /// Cuánto búfer hace falta para poder encenderlo.
    minimo: u32,
    si: bool,
}

impl Nivel {
    fn registro(self) -> u32 {
        if self.si { WM_ENCENDIDA | (self.lineas & 0x1fff) << 14 | (self.bloques & 0x1fff) } else { 0 }
    }

    fn si_cabe(self, largo: u32) -> Nivel {
        if self.si && self.minimo <= largo { self } else { Nivel::default() }
    }
}

/// Todas las marcas de un plano.
#[derive(Clone, Copy, Debug, Default)]
pub struct Marca {
    niveles: [Nivel; NIVELES],
    transicion: Nivel,
    salto: Nivel,
    /// Bytes por cuadro: con esto se reparte lo que sobra del búfer.
    peso: u64,
}

/// Lo que tiene un plano.
#[derive(Clone, Copy, Debug)]
pub struct Superficie {
    pub ancho: u32,
    pub alto: u32,
    pub cpp: u32,
}

/// Las marcas de una superficie lineal leída a `reloj_khz` en líneas de
/// `h_total` píxeles.
pub fn calcular(chip: &Chip, l: &Latencias, s: Superficie, h_total: u32, reloj_khz: u32) -> Result<Marca, Fallo> {
    if h_total == 0 || reloj_khz == 0 || s.ancho == 0 {
        return Err(Fallo::protocolo("marcas de agua de un modo vacío"));
    }
    let (cpp, htotal, reloj) = (u64::from(s.cpp), u64::from(h_total), u64::from(reloj_khz));
    let bytes_linea = u64::from(s.ancho) * cpp;
    // Todo en milésimas de bloque de 512 bytes.
    let bloques_linea = (bytes_linea.div_ceil(512) + 1) * 1000;
    let tiempo_linea = (htotal * 1000).div_ceil(reloj);
    let maximo_lineas = if chip.pantalla >= 13 { 255 } else { 31 };
    let nivel = |latencia: u32, n: usize, previo: Nivel| -> Nivel {
        if latencia == 0 {
            return Nivel::default();
        }
        let latencia = u64::from(latencia);
        let mut metodo1 = latencia * reloj * cpp / 512;
        if chip.pantalla >= 10 {
            metodo1 += 1000;
        }
        let metodo2 = (latencia * reloj).div_ceil(htotal * 1000) * bloques_linea;
        let elegido = if cpp * htotal < 512 && bytes_linea < 512 {
            metodo2
        } else if latencia >= tiempo_linea {
            if chip.pantalla == 9 { metodo1.min(metodo2) } else { metodo2 }
        } else {
            metodo1
        };
        let mut bloques = elegido.div_ceil(1000) + 1;
        if chip.pantalla >= 10 || n > 0 {
            bloques = bloques.max(bloques_linea.div_ceil(1000));
        }
        let mut lineas = elegido.div_ceil(bloques_linea);
        if chip.pantalla == 9 && n > 0 {
            bloques += 1;
        }
        let bloques = bloques.max(u64::from(previo.bloques));
        lineas = lineas.max(u64::from(previo.lineas));
        // Gen 9 ignora las líneas en el nivel 0.
        if chip.pantalla == 9 && n == 0 {
            lineas = 0;
        }
        if lineas > maximo_lineas || bloques > 0x1fff {
            return Nivel::default();
        }
        let minimo = if chip.pantalla >= 11 { bloques + bloques.div_ceil(10) } else { 0 };
        Nivel { bloques: bloques as u32, lineas: lineas as u32, minimo: (minimo.max(bloques) + 1) as u32, si: true }
    };
    let mut marca = Marca { peso: bytes_linea * u64::from(s.alto), ..Marca::default() };
    let mut previo = Nivel::default();
    for n in 0..l.niveles {
        let este = nivel(l.us[n], n, previo);
        if !este.si {
            break;
        }
        marca.niveles[n] = este;
        previo = este;
    }
    let cero = marca.niveles[0];
    if !cero.si {
        return Err(Fallo::no_soportado(&format!("un modo que pide más de {maximo_lineas} líneas de reserva de la memoria")));
    }
    if chip.pantalla >= 10 {
        let extra = match chip.pantalla {
            10 => 14,
            _ => 4 + 10,
        };
        let bloques = cero.bloques + extra;
        marca.transicion = Nivel { bloques, lineas: 0, minimo: cero.minimo.max(bloques + 1), si: true };
    }
    if salto_calculado(chip) && l.salto_us > 0 {
        marca.salto = nivel(l.salto_us + l.us[0], 0, cero);
    } else if l.salto_us > 0 {
        // Sin marca propia, el cambio cabe si algún nivel encendido aguanta
        // tanto.
        let aguanta = (0..l.niveles).rev().find(|&n| marca.niveles[n].si && l.us[n] >= l.salto_us);
        marca.salto = aguanta.map_or(Nivel::default(), |n| marca.niveles[n]);
    }
    Ok(marca)
}

/// Un trozo del DBuf: de `desde` hasta antes de `hasta`, en bloques.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trozo {
    pub desde: u32,
    pub hasta: u32,
}

impl Trozo {
    pub fn largo(self) -> u32 {
        self.hasta.saturating_sub(self.desde)
    }

    /// Los registros cuentan desde la mitad del DBuf que usa la tubería.
    fn registro(self, origen: u32) -> u32 {
        if self.hasta <= self.desde {
            return 0;
        }
        let (desde, hasta) = (self.desde.saturating_sub(origen), self.hasta.saturating_sub(origen));
        desde & 0x1fff | (hasta.saturating_sub(1) & 0x1fff) << 16
    }

    fn de(v: u32) -> Trozo {
        let (desde, hasta) = (v & 0x1fff, (v >> 16) & 0x1fff);
        Trozo { desde, hasta: if hasta == 0 { 0 } else { hasta + 1 } }
    }

    fn unir(self, otro: Trozo) -> Trozo {
        if self.largo() == 0 {
            otro
        } else if otro.largo() == 0 {
            self
        } else {
            Trozo { desde: self.desde.min(otro.desde), hasta: self.hasta.max(otro.hasta) }
        }
    }
}

fn porciones_de_dbuf(chip: &Chip) -> u32 {
    match chip.pantalla {
        13.. => 4,
        11 | 12 => 2,
        _ => 1,
    }
}

fn tam_porcion(chip: &Chip) -> u32 {
    chip.bloques_dbuf() / porciones_de_dbuf(chip)
}

/// Qué porciones del DBuf (un bit por porción) usa la tubería según cuáles
/// están encendidas (un bit por tubería).
fn porciones(chip: &Chip, activas: u8, tuberia: u8) -> u8 {
    let t = tuberia.min(3);
    if activas & 1 << t == 0 {
        return 0;
    }
    let otras = activas & !(1 << t);
    match chip.pantalla {
        ..=10 => 1,
        11 => match t {
            0 => 1,
            1 => {
                if activas == 0b0011 { 2 } else { 1 }
            }
            _ => 2,
        },
        12 if otras == 0 => 3,
        12 => match t {
            0 => {
                if activas == 0b0011 { 2 } else { 1 }
            }
            1 => 1,
            2 => {
                if activas == 0b1100 { 1 } else { 2 }
            }
            _ => 2,
        },
        _ if chip.familia == Familia::Dg2 => match t {
            0 => {
                if activas & 0b0010 != 0 { 1 } else { 3 }
            }
            1 => {
                if activas & 0b0001 != 0 { 2 } else { 3 }
            }
            2 => {
                if activas & 0b1000 != 0 { 4 } else { 12 }
            }
            _ => {
                if activas & 0b0100 != 0 { 8 } else { 12 }
            }
        },
        _ => match t {
            0 | 3 => 3,
            _ => 12,
        },
    }
}

/// La parte del DBuf de la tubería `tuberia` con las tuberías `activas`; las
/// que comparten porciones se las reparten a partes iguales.
pub fn parte(chip: &Chip, activas: u8, tuberia: u8) -> Trozo {
    let mias = porciones(chip, activas, tuberia);
    if mias == 0 {
        return Trozo::default();
    }
    let tam = tam_porcion(chip);
    let desde = mias.trailing_zeros() * tam;
    let hasta = ((8 - mias.leading_zeros()) * tam).min(chip.bloques_dbuf());
    let comparten = (0..4).filter(|&t| porciones(chip, activas, t) == mias).count().max(1) as u32;
    let antes = (0..tuberia).filter(|&t| porciones(chip, activas, t) == mias).count() as u32;
    let trozo = (hasta - desde) / comparten;
    Trozo { desde: desde + antes * trozo, hasta: desde + (antes + 1) * trozo }
}

/// Desde dónde cuentan los registros de reparto de una tubería.
fn origen(chip: &Chip, parte: Trozo) -> u32 {
    let mitad = 2 * tam_porcion(chip);
    if porciones_de_dbuf(chip) == 4 && parte.desde >= mitad { mitad } else { 0 }
}

/// La parte del DBuf que una tubería encendida ya tiene.
pub fn parte_de(m: &Mmio, chip: &Chip, tuberia: u8) -> Trozo {
    let t = tub(tuberia);
    let planos = (0..PLANOS as u32).fold(Trozo::default(), |u, p| u.unir(Trozo::de(m.leer(PLANO_BUF + t + p * 0x100))));
    let u = planos.unir(Trozo::de(m.leer(CUR_BUF + t)));
    // Sin unir MBUS, las tuberías B y C de 4 porciones cuentan desde la mitad.
    let en_la_alta = porciones_de_dbuf(chip) == 4 && matches!(tuberia, 1 | 2) && m.leer(MBUS_CTL) & MBUS_UNIDO == 0;
    let base = if en_la_alta { 2 * tam_porcion(chip) } else { 0 };
    if u.largo() == 0 { u } else { Trozo { desde: u.desde + base, hasta: u.hasta + base } }
}

/// Enciende las porciones que toca `parte`.
pub fn encender_porciones(m: &Mmio, chip: &Chip, parte: Trozo) -> Result<(), Fallo> {
    if parte.largo() == 0 {
        return Ok(());
    }
    let tam = tam_porcion(chip).max(1);
    for n in parte.desde / tam..=parte.hasta.saturating_sub(1) / tam {
        let Some(&r) = DBUF_CTL.get(n as usize) else { continue };
        if m.leer(r) & DBUF_ESTADO != 0 {
            continue;
        }
        m.cambiar(r, 0, DBUF_PEDIDO);
        m.asentar(r);
        m.esperar("el búfer de la pantalla no encendió", r, DBUF_ESTADO, DBUF_ESTADO, 1_000)?;
    }
    Ok(())
}

/// Lo que comparten las tuberías en el bus de memoria: sin unir (cada una con
/// sus porciones) y con sus créditos.
pub fn bus(m: &Mmio, chip: &Chip, activas: u8) {
    if chip.familia == Familia::AlderLakeP || chip.familia == Familia::RaptorLakeP || chip.pantalla >= 14 {
        m.cambiar(MBUS_CTL, MBUS_UNIDO | 1 << 30 | 7 << 26, 7 << 26);
    }
    if chip.pantalla < 11 {
        return;
    }
    for t in 0..chip.tuberias.min(4) {
        if activas & 1 << t == 0 {
            continue;
        }
        let mut v = 0u32;
        if chip.pantalla >= 14 {
            v |= 2 << 5;
        }
        if chip.pantalla >= 12 {
            v |= 16 << 20 | 1 << 17 | 1 << 16;
        }
        v |= if chip.pantalla >= 14 {
            8 | 0xa << 8
        } else if matches!(chip.familia, Familia::AlderLakeP | Familia::RaptorLakeP | Familia::AlderLakeN) {
            4 | 2 << 14 | 8 << 8
        } else if chip.pantalla >= 12 {
            2 | 2 << 14 | 12 << 8
        } else {
            2 | 1 << 14 | 8 << 8
        };
        if chip.pantalla == 14 && !chip.discreta {
            let sola = (0..4).all(|o| o == t || activas & 1 << o == 0 || porciones(chip, activas, o) != porciones(chip, activas, t));
            v |= if sola { 3 << 14 } else { 2 << 14 };
        }
        m.escribir(MBUS_DBOX + tub(t), v);
    }
}

/// Qué pide cada plano de una tubería; `None` es apagado.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pedido {
    pub planos: [Option<Marca>; PLANOS],
    pub cursor: Option<Marca>,
}

/// El reparto de una tubería, ya con los niveles que caben.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reparto {
    trozos: [Trozo; PLANOS],
    cursor: Trozo,
    marcas: Pedido,
    /// La memoria puede cambiar de frecuencia con esta tubería así.
    pub salto: bool,
}

fn recortar(mut m: Marca, largo: u32) -> Marca {
    m.niveles = m.niveles.map(|n| n.si_cabe(largo));
    m.transicion = m.transicion.si_cabe(largo);
    m.salto = m.salto.si_cabe(largo);
    m
}

/// Cómo queda `parte` entre los planos y el puntero: el nivel más alto que
/// quepa en todos a la vez y lo que sobra, según lo que lee cada uno.
pub fn repartir(chip: &Chip, parte: Trozo, pedido: &Pedido, sola: bool) -> Result<Reparto, Fallo> {
    let cursor_minimo = pedido.cursor.map_or(0, |c| c.niveles.iter().filter(|n| n.si).map(|n| n.minimo).max().unwrap_or(0));
    let cursor = cursor_minimo.max(if sola { 32 } else { 8 }).min(parte.largo());
    let libre = parte.largo() - cursor;
    let planos = pedido.planos.iter().flatten();
    let nivel = (0..NIVELES).rev().find(|&n| {
        planos.clone().all(|p| p.niveles[n].si || n > 0)
            && planos.clone().map(|p| if p.niveles[n].si { p.niveles[n].minimo } else { p.niveles.iter().rev().find(|x| x.si).map_or(0, |x| x.minimo) }).sum::<u32>() <= libre
    });
    let Some(nivel) = nivel else {
        let piden: u32 = planos.clone().map(|p| p.niveles[0].minimo).sum();
        return Err(Fallo::no_soportado(&format!(
            "estos planos a la vez: piden {} bloques del búfer de pantalla y la tubería tiene {}",
            piden + cursor,
            parte.largo()
        )));
    };
    let base = |p: &Marca| p.niveles[..=nivel].iter().rev().find(|x| x.si).map_or(0, |x| x.minimo);
    let mut sobra = libre.saturating_sub(planos.clone().map(base).sum());
    let mut peso: u64 = planos.clone().map(|p| p.peso).sum();
    let mut r = Reparto { cursor: Trozo { desde: parte.hasta - cursor, hasta: parte.hasta }, salto: true, ..Reparto::default() };
    let mut desde = parte.desde;
    for (i, p) in pedido.planos.iter().enumerate() {
        let Some(p) = p else { continue };
        let extra = if peso == 0 { 0 } else { (u64::from(sobra) * p.peso).div_ceil(peso).min(u64::from(sobra)) as u32 };
        sobra -= extra;
        peso = peso.saturating_sub(p.peso);
        let largo = base(p) + extra;
        r.trozos[i] = Trozo { desde, hasta: desde + largo };
        desde += largo;
        let p = recortar(*p, largo);
        r.salto &= p.salto.si;
        r.marcas.planos[i] = Some(p);
    }
    r.marcas.cursor = pedido.cursor.map(|c| recortar(c, cursor));
    r.salto &= r.marcas.cursor.is_none_or(|c| c.salto.si);
    // Antes de Tiger Lake solo se admite con una tubería.
    r.salto &= sola || salto_calculado(chip);
    Ok(r)
}

fn escribir_plano(m: &Mmio, chip: &Chip, regs: [u32; 4], marca: Option<&Marca>, salto: bool) {
    let [wm, sagv, sagv_trans, trans] = regs;
    let cero = Marca::default();
    let marca = marca.unwrap_or(&cero);
    let aparte = salto_en_registros(chip);
    let niveles = if aparte { 6 } else { NIVELES };
    for n in 0..niveles {
        // Sin registros propios, la del salto ocupa el lugar del nivel 0.
        let nivel = if n == 0 && salto && !aparte && salto_calculado(chip) { marca.salto } else { marca.niveles[n] };
        m.escribir(wm + n as u32 * 4, nivel.registro());
    }
    m.escribir(trans, marca.transicion.registro());
    if aparte {
        m.escribir(sagv, marca.salto.registro());
        let t = if marca.salto.si && marca.transicion.si {
            let bloques = marca.salto.bloques + marca.transicion.bloques.saturating_sub(marca.niveles[0].bloques);
            Nivel { bloques, lineas: 0, minimo: 0, si: true }
        } else {
            Nivel::default()
        };
        m.escribir(sagv_trans, t.registro());
    }
}

/// Escribe los repartos y marcas de la tubería. Entran con la dirección de cada
/// plano, que se escribe después. `salto`: la memoria puede cambiar de
/// frecuencia.
pub fn programar(m: &Mmio, chip: &Chip, tuberia: u8, parte: Trozo, r: &Reparto, salto: bool, planos: usize) {
    let t = tub(tuberia);
    let base = origen(chip, parte);
    for i in 0..planos.min(PLANOS) {
        let b = t + i as u32 * 0x100;
        let marca = r.marcas.planos[i].as_ref();
        escribir_plano(m, chip, [PLANO_WM + b, PLANO_WM_SAGV + b, PLANO_WM_SAGV_TRANS + b, PLANO_WM_TRANS + b], marca, salto);
        m.escribir(PLANO_BUF + b, if marca.is_some() { r.trozos[i].registro(base) } else { 0 });
    }
    escribir_plano(m, chip, [CUR_WM + t, CUR_WM_SAGV + t, CUR_WM_SAGV_TRANS + t, CUR_WM_TRANS + t], r.marcas.cursor.as_ref(), salto);
    m.escribir(CUR_BUF + t, r.cursor.registro(base));
}

/// El tiempo de una línea, que la pantalla usa para las marcas.
pub fn tiempo_de_linea(m: &Mmio, tuberia: u8, h_total: u32, reloj_khz: u32) {
    let v = (u64::from(h_total) * 8000).div_ceil(u64::from(reloj_khz.max(1))).min(0x1ff) as u32;
    m.escribir(WM_LINETIME + u32::from(tuberia) * 4, v);
}

/// El control de la frecuencia de la memoria (SAGV): antes de Ice Lake por una
/// orden; hasta Raptor Lake, dejando disponible solo el punto más rápido. Desde
/// Meteor Lake lo decide el pedido de recursos (`demanda`).
pub struct Salto {
    /// Los puntos de memoria que se dejan fuera para no cambiar de frecuencia.
    restringidos: u32,
    puesto: Option<bool>,
}

impl Salto {
    pub fn nuevo(m: &Mmio, chip: &Chip) -> Salto {
        let mut restringidos = 0;
        if (11..=13).contains(&chip.pantalla) {
            let (mut puntos, mut mejor, mut reloj) = (0u32, 0u32, 0u32);
            for n in 0..8u32 {
                let Ok(v) = m.pcode_leer(PCODE_PUNTOS_MEMORIA | PCODE_PUNTO | n << 16, 0) else { break };
                puntos |= 1 << n;
                if v & 0xffff > reloj {
                    (mejor, reloj) = (n, v & 0xffff);
                }
            }
            restringidos = puntos & !(1 << mejor);
        }
        Salto { restringidos, puesto: None }
    }

    pub fn permitir(&mut self, m: &Mmio, chip: &Chip, si: bool) -> Result<(), Fallo> {
        if self.puesto == Some(si) || chip.pantalla >= 14 || chip.es_atom9() {
            return Ok(());
        }
        if chip.pantalla <= 10 {
            // Una máquina sin SAGV rechaza la orden: no hay nada que controlar.
            let _ = m.pcode_escribir(PCODE_SAGV, if si { 3 } else { 0 });
        } else if self.restringidos != 0 {
            let mascara = if si { 0 } else { self.restringidos };
            let mut ultimo = 0;
            espera::hasta(5_000, || {
                ultimo = m.pcode_leer(PCODE_RESTRINGIR_PUNTOS, mascara).unwrap_or(u32::MAX);
                ultimo & 0xf == 0
            })
            .then_some(())
            .ok_or_else(|| Fallo::protocolo(format!("el PCU no aceptó los puntos de memoria {mascara:#x} (contestó {ultimo:#x})")))?;
        }
        self.puesto = Some(si);
        Ok(())
    }

    /// Al despertar no queda nada puesto.
    pub fn olvidar(&mut self) {
        self.puesto = None;
    }
}
