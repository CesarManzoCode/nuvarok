//! Temperatura, ventilador y relojes, y poner en marcha una placa que no
//! arrancó (tras dormir o en una secundaria). Registros y formatos: I-091.
//!
//! El ventilador sigue la curva del VBIOS o lo que fije quien usa la máquina, y
//! pasado el umbral va al máximo (`Termico`). Los relojes se cambian en `relojes`.

mod guardia;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::Ventilacion;
use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};

use crate::bios::dcb::{Dcb, Gpio, funcion};
use crate::bios::guiones::{self, Soporte as _};
use crate::bios::Bios;
use crate::chip::{Chip, Familia};
use crate::soporte::Soporte;

use guardia::Guardia;

/// Los umbrales si el VBIOS no dice otros, en grados.
const PLENO: u32 = 90;
const CRITICO: u32 = 105;
/// Pasado un umbral, se vuelve a la normalidad al bajar de esta (milésimas).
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

/// El PWM del sensor térmico que manejan los chips desde Maxwell 1.
const DEL_TERMICO: u8 = 3;

/// El ventilador, si la placa lo maneja con un PWM del chip.
#[derive(Clone, Copy)]
pub struct Ventilador {
    linea: u8,
    /// 0 o 1 para los PWM generales; 2 el del sensor térmico hasta Kepler;
    /// `DEL_TERMICO` desde Maxwell 1.
    generador: u8,
    invertido: bool,
}

impl Ventilador {
    pub fn de(regs: &Registros, chip: &Chip, dcb: &Dcb) -> Option<Ventilador> {
        let g: &Gpio = dcb.gpio(funcion::VENTILADOR)?;
        if g.linea >= 32 {
            return None;
        }
        let invertido = g.logica[0] & 1 != 0;
        if chip.familia >= Familia::Maxwell1 {
            // Va cableado: no hay que elegirlo en la línea.
            return Some(Ventilador { linea: g.linea, generador: DEL_TERMICO, invertido });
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
        Some(Ventilador { linea: g.linea, generador, invertido })
    }

    /// Divisor y ciclo en uso; (0, 0) si la línea no está sacando el PWM.
    fn leer(self, regs: &Registros) -> (u32, u32) {
        let (d, c, mascara) = match self.generador {
            DEL_TERMICO => (0x10_eb20, 0x10_eb24, 0x1fff),
            2 => (0x02_00d8, 0x02_00dc, 0x1fff),
            n => {
                if regs.leer32(0x00_d610 + usize::from(self.linea) * 4) & 0x40 == 0 {
                    return (0, 0);
                }
                (0x00_e114 + usize::from(n) * 8, 0x00_e118 + usize::from(n) * 8, 0x1fff_ffff)
            }
        };
        (regs.leer32(d) & mascara, regs.leer32(c) & mascara)
    }

    /// El divisor con el que escribir: el que está puesto o, si el PWM está sin
    /// configurar, el de la frecuencia que dice el VBIOS. 0 si no se sabe.
    fn divisor(self, regs: &Registros, chip: &Chip, frecuencia: u32) -> u32 {
        let (puesto, _) = self.leer(regs);
        if puesto != 0 {
            return puesto;
        }
        let reloj = u64::from(chip.cristal_khz) * 1000;
        let (reloj, tope) = match self.generador {
            DEL_TERMICO => (reloj, 0x1fff),
            2 => (reloj / 10, 0x1fff),
            _ => (reloj / 20, 0x1fff_ffff),
        };
        reloj.checked_div(u64::from(frecuencia)).map_or(0, |d| d.min(tope) as u32)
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
        match self.generador {
            DEL_TERMICO => {
                regs.cambiar32(0x10_eb10, 0x1fff, divisor & 0x1fff);
                regs.escribir32(0x10_eb14, ciclo & 0x1fff | 0x8000_0000);
            }
            2 => {
                regs.cambiar32(0x02_00d8, 0x1fff, divisor & 0x1fff);
                regs.escribir32(0x02_00dc, ciclo & 0x1fff | 0x4000_0000);
            }
            n => {
                regs.escribir32(0x00_e114 + usize::from(n) * 8, divisor);
                regs.escribir32(0x00_e118 + usize::from(n) * 8, ciclo | 0x8000_0000);
                regs.cambiar32(0x00_d610 + usize::from(self.linea) * 4, 0x0000_00c0, 0x40);
            }
        }
    }

    /// El ciclo que se escribe para `porcentaje`.
    fn crudo(self, divisor: u32, porcentaje: u32) -> u32 {
        let c = (u64::from(divisor) * u64::from(porcentaje.min(100)) / 100) as u32;
        if self.invertido { divisor - c } else { c }
    }

    fn poner(self, regs: &Registros, divisor: u32, porcentaje: u32) {
        self.escribir(regs, divisor, self.crudo(divisor, porcentaje));
    }

    /// Si el PWM toma lo que se le escribe. Lo deja al máximo o casi.
    fn obedece(self, regs: &Registros, divisor: u32) -> bool {
        if divisor < 2 {
            return false;
        }
        let lleno = if self.invertido { 0 } else { divisor };
        let (_, antes) = self.leer(regs);
        // Algo distinto de lo que hay, para ver que cambia.
        let prueba = if antes != lleno { lleno } else { lleno.abs_diff(1) };
        self.escribir(regs, divisor, prueba);
        espera::hasta(100_000, || self.leer(regs).1 == prueba)
    }
}

/// La curva del ventilador que describe el VBIOS: porcentajes de ciclo y
/// grados.
#[derive(Clone, Debug)]
pub struct Curva {
    minimo: u32,
    maximo: u32,
    /// Entre estas dos el ciclo va en línea recta del mínimo al máximo.
    desde: i32,
    hasta: i32,
    /// Si la tabla va por escalones: grados, histéresis y ciclo.
    escalones: Vec<(i32, i32, u32)>,
}

/// El puntero que la tabla BIT «P» tiene en `d`.
fn puntero(bios: &Bios, version: u8, d: usize) -> Option<usize> {
    let p = bios.bit(b'P').filter(|p| p.version == version && p.largo >= d + 4)?;
    let t = bios.r32(p.datos + d) as usize;
    (t != 0 && t < bios.largo().saturating_mul(2)).then_some(t)
}

/// Las entradas de la tabla térmica: tipo y dónde está cada una.
fn termicas(bios: &Bios) -> Vec<(u8, usize)> {
    let Some(t) = puntero(bios, 2, 0x10).or_else(|| puntero(bios, 1, 0x0c)) else { return Vec::new() };
    let (cabecera, largo, cuantas) =
        (usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)), usize::from(bios.r8(t + 3)));
    (0..cuantas).map(|i| t + cabecera + i * largo).map(|e| (bios.r8(e), e)).collect()
}

/// Los umbrales del sensor de la GPU: (ventilador al máximo, crítico), grados.
fn umbrales(bios: &Bios) -> (u32, u32) {
    let (mut pleno, mut critico) = (None, None);
    for (tipo, e) in termicas(bios) {
        let v = u32::from(bios.r16(e + 1));
        let grados = (v & 0x0ff0) >> 4;
        match tipo {
            // Las secciones siguientes son del sensor de ambiente.
            0x00 if bios.r16(e + 1) as i16 > 0 => break,
            0x04 => critico = Some(grados),
            0x08 => pleno = Some(grados),
            _ => {}
        }
    }
    let critico = critico.filter(|g| (80..=120).contains(g)).unwrap_or(CRITICO);
    let pleno = pleno.filter(|g| (60..=95).contains(g)).unwrap_or(PLENO);
    (pleno.min(critico - 5), critico)
}

/// La frecuencia del PWM que dice el VBIOS (0: no la dice).
fn frecuencia_pwm(bios: &Bios) -> u32 {
    if let Some(t) = puntero(bios, 2, 0x58).filter(|&t| bios.r8(t) == 0x10 && bios.r8(t + 3) > 0) {
        return bios.r32(t + usize::from(bios.r8(t + 1)) + 0x0b) & 0x00ff_ffff;
    }
    termicas(bios).into_iter().find(|&(tipo, _)| tipo == 0x26).map_or(0, |(_, e)| u32::from(bios.r16(e + 1)))
}

impl Curva {
    /// La que se usa si el VBIOS no trae y el módulo tiene que llevarlo.
    fn prudente() -> Curva {
        Curva { minimo: 40, maximo: 100, desde: 40, hasta: 85, escalones: Vec::new() }
    }

    /// La tabla de ventiladores (BIT «P» + 0x58) o, si no la hay, la térmica.
    pub fn de(bios: &Bios) -> Option<Curva> {
        let mut c = Curva { minimo: 0, maximo: 100, desde: 40, hasta: 85, escalones: Vec::new() };
        let propia = puntero(bios, 2, 0x58).filter(|&t| bios.r8(t) == 0x10 && bios.r8(t + 3) > 0);
        if let Some(t) = propia {
            let e = t + usize::from(bios.r8(t + 1));
            (c.minimo, c.maximo) = (u32::from(bios.r8(e + 2)), u32::from(bios.r8(e + 3)));
        } else {
            let mut hallada = false;
            // Ciclos de los cuatro bits altos de un escalón.
            const CICLOS: [u32; 16] = [0, 0, 25, 0, 40, 0, 50, 0, 75, 0, 85, 0, 100, 0, 100, 0];
            for (tipo, e) in termicas(bios) {
                let v = u32::from(bios.r16(e + 1));
                match tipo {
                    0x22 => {
                        (c.minimo, c.maximo) = (v & 0xff, v >> 8);
                        hallada = true;
                    }
                    0x24 => {
                        let grados = ((v & 0x0ff0) >> 4) as i32;
                        c.escalones.push((grados, (v & 0x0f) as i32, CICLOS[(v >> 12) as usize]));
                        hallada = true;
                    }
                    0x25 => {
                        if let Some(u) = c.escalones.last_mut() {
                            u.2 = v;
                        }
                    }
                    0x46 => {
                        (c.desde, c.hasta) = (i32::from(bios.r8(e + 1)), i32::from(bios.r8(e + 2)));
                        hallada = true;
                    }
                    _ => {}
                }
            }
            if !hallada {
                return None;
            }
        }
        c.maximo = c.maximo.min(100);
        c.minimo = c.minimo.min(c.maximo);
        (c.hasta > c.desde && c.maximo > 0).then_some(c)
    }

    /// El ciclo que pide a `grados`; `anterior` es el ciclo que se pedía.
    fn ciclo(&self, grados: i32, anterior: u32) -> u32 {
        let v = if self.escalones.is_empty() {
            let tramo = (self.hasta - self.desde).max(1) as u32;
            let sube = (grados - self.desde).clamp(0, self.hasta - self.desde) as u32;
            self.minimo + sube * (self.maximo - self.minimo) / tramo
        } else {
            let mut pide = 0;
            for &(desde, histeresis, ciclo) in &self.escalones {
                if grados >= desde {
                    pide = ciclo;
                } else if ciclo == anterior && grados > desde - histeresis {
                    // Todavía no bajó lo bastante para dejar este escalón.
                    pide = anterior;
                }
            }
            pide
        };
        v.clamp(self.minimo, self.maximo)
    }
}

/// El ciclo que pide la curva del usuario a `t` milésimas: entre dos puntos se
/// interpola, bajo el primero vale el primero y sobre el último va al 100.
fn segun_puntos(puntos: &[(i32, u8)], t: i32) -> u32 {
    let mut antes: Option<(i32, u8)> = None;
    for &(temperatura, porciento) in puntos {
        if t <= temperatura {
            let Some((t0, p0)) = antes else { return u32::from(porciento) };
            let tramo = i64::from(temperatura.saturating_sub(t0)).max(1);
            let dentro = i64::from(t.saturating_sub(t0));
            let p = i64::from(p0) + (i64::from(porciento) - i64::from(p0)) * dentro / tramo;
            return p.clamp(0, 100) as u32;
        }
        antes = Some((temperatura, porciento));
    }
    100
}

/// Que lo pedido quepa en los ciclos que admite la tabla del VBIOS.
fn comprobar(como: &Ventilacion, curva: &Curva) -> Result<(), Fallo> {
    let mal = |texto: String| Err(Fallo::nuevo(Causa::Argumento, texto));
    let admite = curva.minimo..=curva.maximo;
    let fuera = |p: u8| {
        mal(format!("el ventilador al {p} %: esta placa admite de {} a {} %", curva.minimo, curva.maximo))
    };
    match como {
        Ventilacion::Automatica => Ok(()),
        Ventilacion::Fija { porciento } if !admite.contains(&u32::from(*porciento)) => fuera(*porciento),
        Ventilacion::Fija { .. } => Ok(()),
        Ventilacion::Curva(puntos) => {
            if puntos.is_empty() || puntos.windows(2).any(|p| p[0].0 >= p[1].0 || p[0].1 > p[1].1) {
                return mal(String::from(
                    "la curva del ventilador pide temperaturas en orden creciente y ciclos que no bajen",
                ));
            }
            match puntos.iter().find(|p| !admite.contains(&u32::from(p.1))) {
                Some(p) => fuera(p.1),
                None => Ok(()),
            }
        }
    }
}

/// Lo que se cambia el ciclo por vez.
const PASO: u32 = 3;

/// El cuidado del calor: el ventilador y los umbrales.
///
/// Desde Maxwell 2 el ventilador lo lleva un programa del VBIOS en el PMU, y el
/// arranque seguro del motor de gráficos le quita el PMU: desde antes de eso lo
/// lleva el módulo (`tomar`). Antes de Maxwell 2 lo lleva el controlador.
pub struct Termico {
    ventilador: Option<Ventilador>,
    /// La placa tiene línea de ventilador.
    con_ventilador: bool,
    curva: Option<Curva>,
    frecuencia: u32,
    pleno: i32,
    critico_desde: i32,
    /// Ningún programa del PMU cuida el ventilador.
    propio: bool,
    /// Divisor y ciclo de antes de tocarlo.
    antes: Option<(u32, u32)>,
    peligro: bool,
    critico: bool,
    ciego: bool,
    /// El ciclo que la curva pedía la vez anterior.
    pedido: u32,
    /// Lo que fijó quien usa la máquina (nunca `Automatica`).
    usuario: Option<Ventilacion>,
    /// Se arma la primera vez que se fija.
    guardia: Option<Guardia>,
}

/// Si en el PMU no hay ningún programa corriendo.
fn pmu_parado(regs: &Registros) -> bool {
    regs.leer32(0x00_0200) & 0x2000 == 0 || regs.leer32(0x10_a100) & 0x10 != 0
}

impl Termico {
    pub fn nuevo(regs: &Registros, chip: &Chip, bios: &Bios, dcb: &Dcb) -> Termico {
        let (pleno, critico) = umbrales(bios);
        Termico {
            ventilador: Ventilador::de(regs, chip, dcb),
            con_ventilador: dcb.gpio(funcion::VENTILADOR).is_some(),
            curva: Curva::de(bios),
            frecuencia: frecuencia_pwm(bios),
            pleno: pleno as i32 * 1000,
            critico_desde: critico as i32 * 1000,
            propio: chip.familia >= Familia::Maxwell2 && pmu_parado(regs),
            antes: None,
            peligro: false,
            critico: false,
            ciego: false,
            pedido: 0,
            usuario: None,
            guardia: None,
        }
    }

    /// El porcentaje de ciclo que tiene puesto el ventilador.
    pub fn ciclo(&self, regs: &Registros) -> Option<u32> {
        self.ventilador?.ciclo(regs)
    }

    /// Si la GPU pasó el umbral crítico y todavía no bajó.
    pub fn critico(&self) -> bool {
        self.critico
    }

    /// Los arranques del VBIOS volvieron a correr: con su programa del
    /// ventilador (`cuidado`) o sin él. `perdido`: el PMU se reinició.
    pub fn arranco(&mut self, chip: &Chip, cuidado: Option<bool>, perdido: bool) {
        if chip.familia >= Familia::Maxwell2 {
            match cuidado {
                Some(cuidado) => self.propio = !cuidado,
                None => self.propio |= perdido,
            }
        }
        // Lo que hubiera fijado se perdió; el servicio lo vuelve a poner.
        self.soltar();
        self.antes = None;
        self.peligro = false;
        self.critico = false;
        self.ciego = false;
        self.pedido = 0;
    }

    /// Toma el ventilador antes de que el PMU deje de cuidarlo. Falla si no se
    /// puede llevar, y entonces el PMU no se toca.
    pub fn tomar(&mut self, regs: &Registros, chip: &Chip) -> Result<(), Fallo> {
        if temperatura(regs, chip).is_none() {
            return Err(Fallo::no_soportado("cuidar el ventilador: no se puede leer la temperatura"));
        }
        if self.con_ventilador {
            let v = self.ventilador.ok_or_else(|| {
                Fallo::no_soportado("cuidar el ventilador: su línea no es un PWM que el módulo sepa manejar")
            })?;
            let divisor = v.divisor(regs, chip, self.frecuencia);
            if divisor == 0 {
                return Err(Fallo::no_soportado("cuidar el ventilador: no se sabe el periodo de su PWM"));
            }
            self.antes.get_or_insert(v.leer(regs));
            // Varias veces: un programa del PMU todavía puede pisar la prueba.
            if !(0..3).any(|_| v.obedece(regs, divisor)) {
                return Err(Fallo::no_soportado(
                    "cuidar el ventilador: su PWM no obedece lo que se le escribe (lo protege el firmware)",
                ));
            }
        }
        self.propio = true;
        Ok(())
    }

    /// Fija el ventilador, o lo devuelve a su automático. Se aplica en la
    /// siguiente `mirar`.
    pub fn fijar(&mut self, regs: &Registros, chip: &Chip, como: &Ventilacion) -> Result<(), Fallo> {
        if matches!(como, Ventilacion::Automatica) {
            self.usuario = None;
            return Ok(());
        }
        let falta = |que: &str| Fallo::no_soportado(&format!("fijar el ventilador: {que}"));
        if !self.con_ventilador {
            return Err(falta("la placa no tiene línea de ventilador"));
        }
        let v = self.ventilador.ok_or_else(|| falta("su línea no es un PWM que el módulo sepa manejar"))?;
        let curva = self.curva.as_ref().ok_or_else(|| {
            falta("el VBIOS no trae la tabla que dice qué ciclos admite")
        })?;
        comprobar(como, curva)?;
        if chip.familia >= Familia::Maxwell2 && !self.propio {
            return Err(falta(
                "lo lleva el programa del VBIOS en el PMU, al que no se le sabe pedir un valor; se puede desde \
                 que el módulo lo toma, al encender el motor de gráficos",
            ));
        }
        if temperatura(regs, chip).is_none() {
            return Err(falta("no se puede leer la temperatura"));
        }
        if self.critico {
            return Err(Fallo::nuevo(Causa::Rechazado, "la GPU está en su temperatura crítica: manda el cuidado del calor"));
        }
        let divisor = v.divisor(regs, chip, self.frecuencia);
        if divisor == 0 {
            return Err(falta("no se sabe el periodo de su PWM"));
        }
        if self.guardia.is_none() {
            self.guardia = Some(Guardia::nueva(regs, v)?);
        }
        let antes = *self.antes.get_or_insert(v.leer(regs));
        // Si el módulo todavía no lo llevaba, se comprueba que obedezca.
        if !self.propio && self.usuario.is_none() && !v.obedece(regs, divisor) {
            if antes.0 != 0 {
                v.escribir(regs, antes.0, antes.1);
            }
            return Err(falta("su PWM no obedece lo que se le escribe"));
        }
        // Donde ya solo lo cuida el módulo (o no estaba puesto), soltarlo es al máximo.
        let (d, c) = if self.propio || antes.0 == 0 { (divisor, v.crudo(divisor, 100)) } else { antes };
        if let Some(g) = &self.guardia {
            g.armar(d, c);
        }
        self.usuario = Some(como.clone());
        Ok(())
    }

    /// Deja el ventilador en su rescate sin olvidar lo fijado: antes de algo
    /// que puede tardar más que la guardia (reiniciar el chip).
    pub fn pausar(&mut self) {
        if let Some(g) = &self.guardia {
            g.soltar();
        }
    }

    /// Lo devuelve y olvida lo fijado: al dormir.
    pub fn soltar(&mut self) {
        self.pausar();
        // Sin fijar nada más, la guardia se cierra.
        self.guardia = None;
        self.usuario = None;
    }

    /// Lo que hay fijado.
    pub fn fijado(&self) -> Option<&Ventilacion> {
        self.usuario.as_ref()
    }

    fn poner(&mut self, regs: &Registros, chip: &Chip, porcentaje: u32) {
        let Some(v) = self.ventilador else { return };
        let divisor = v.divisor(regs, chip, self.frecuencia);
        if divisor != 0 {
            self.antes.get_or_insert(v.leer(regs));
            v.poner(regs, divisor, porcentaje);
        }
    }

    /// Mira la temperatura y pone el ventilador; se llama cada medio segundo.
    /// Devuelve un aviso si pasó algo que contar.
    pub fn mirar(&mut self, regs: &Registros, chip: &Chip) -> Option<String> {
        // Si el ventilador lo lleva el módulo: desde que el PMU no lo cuida, y
        // antes de Maxwell 2 siempre que haya curva que seguir.
        let lleva =
            self.propio || chip.familia < Familia::Maxwell2 && (self.curva.is_some() || self.usuario.is_some());
        // Se soltó por silencio: lo fijado se vuelve a poner abajo.
        let callado = self.guardia.as_ref().is_some_and(Guardia::latir);
        let Some(t) = temperatura(regs, chip) else {
            if !lleva {
                return None;
            }
            let primera = !self.ciego;
            self.ciego = true;
            self.poner(regs, chip, 100);
            return primera.then(|| String::from("no se puede leer la temperatura: ventilador al máximo"));
        };
        self.ciego = false;
        let grados = t / 1000;
        let segura = SEGURA.min(self.pleno - 10_000);
        let mut aviso = callado
            .then(|| String::from("el módulo dejó de atender un momento: el ventilador se había soltado"));
        if t >= self.critico_desde && !self.critico {
            self.critico = true;
            aviso = Some(format!("la GPU llegó a {grados} °C, su temperatura crítica"));
        } else if self.critico && t <= segura {
            self.critico = false;
            aviso = Some(format!("la GPU bajó a {grados} °C: ya no está en crítico"));
        }
        if self.critico && self.usuario.take().is_some() {
            aviso = Some(format!("la GPU llegó a {grados} °C: se suelta lo fijado al ventilador, vuelve a automático"));
        }
        if t >= self.pleno && !self.peligro {
            self.peligro = true;
            aviso.get_or_insert_with(|| format!("la GPU llegó a {grados} °C: ventilador al máximo"));
        } else if self.peligro && t <= segura {
            self.peligro = false;
            aviso.get_or_insert_with(|| format!("la GPU bajó a {grados} °C: el ventilador deja el máximo"));
        }
        if self.peligro {
            self.poner(regs, chip, 100);
            return aviso;
        }
        let fijado = match &self.usuario {
            Some(Ventilacion::Fija { porciento }) => Some(u32::from(*porciento)),
            Some(Ventilacion::Curva(puntos)) => Some(segun_puntos(puntos, t)),
            _ => None,
        };
        self.pedido = match fijado {
            Some(ciclo) => ciclo,
            None => {
                let curva = lleva.then(|| self.curva.clone().unwrap_or_else(Curva::prudente));
                let Some(curva) = curva else {
                    // Lo que había antes del peligro o de fijarlo.
                    if let (Some((d, c)), Some(v)) = (self.antes.take(), self.ventilador)
                        && d != 0
                    {
                        v.escribir(regs, d, c);
                    }
                    return aviso;
                };
                curva.ciclo(grados, self.pedido)
            }
        };
        let ahora = self.ciclo(regs).unwrap_or(100);
        if ahora.abs_diff(self.pedido) >= 2 {
            let siguiente = if self.pedido > ahora {
                (ahora + PASO).min(self.pedido)
            } else {
                ahora.saturating_sub(PASO).max(self.pedido)
            };
            self.poner(regs, chip, siguiente);
        }
        aviso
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

/// Corre el arranque de la placa si hace falta. `None` si no hizo falta; si lo
/// corrió, si quedó en el PMU el programa que cuida los ventiladores.
pub fn arrancar(s: &mut Soporte<'_>) -> Result<Option<bool>, Fallo> {
    if !sin_arrancar(s) {
        return Ok(None);
    }
    let (bios, dcb) = (s.bios, s.dcb);
    if s.chip.familia >= Familia::Maxwell2 {
        return arranque_pmu(s.regs, bios).map(Some).map_err(|f| f.en("arranque por el PMU"));
    }
    guiones::arranque(s, bios, dcb).map_err(|f| f.en("guiones de arranque del VBIOS"))?;
    Ok(Some(false))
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
fn arranque_pmu(regs: &Registros, bios: &Bios) -> Result<bool, Fallo> {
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
    let Some(cuidador) = programa(bios, 0x01) else { return Ok(false) };
    cargar(regs, bios, &cuidador)?;
    ejecutar(regs, cuidador.inicio_pmu);
    Ok(true)
}
