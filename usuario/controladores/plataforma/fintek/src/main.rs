//! Super I/O Fintek F718xx, F8000 y F818xx: temperaturas, tensiones,
//! ventiladores y vigilante.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_superio::monitor::{Canal, Controlador, Indexado, Monitor, ciclo, lectura, ventilador};
use comun_superio::{Config, DESPLAZAMIENTO_HWM, Marca, config};
use controlador::familias::plataforma::{
    ControladorPlataforma, Lectura, Magnitud, Mando, OrdenVigilante, Plataforma, Rescate, Vigilante,
};
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-plataforma-fintek",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "superio-fintek")],
    firmware: &[],
    iniciar: iniciar,
}

// Registros del monitor.
const ARRANQUE: u8 = 0x01;
const PWM_MODO: u8 = 0x96;
const TEMPERATURA: u8 = 0x70;
const TENSION: u8 = 0x20;
/// Cada ventilador tiene 16 registros desde aquí: giro, objetivo, giro a tope.
const GIRO: u8 = 0xa0;

// El vigilante, en el dispositivo lógico 7.
const LDN_PERRO: u8 = 0x07;
const PERRO_CONFIG: u8 = 0xf5;
const PERRO_PLAZO: u8 = 0xf6;
const SALIDA: u8 = 0xf0;
const SALIDA_81X: u8 = 0xfa;
const SONO: u8 = 0x40;
const ENCENDIDO: u8 = 0x20;
const PULSO: u8 = 0x10;
const EN_MINUTOS: u8 = 0x08;
/// Pulso de 125 ms.
const ANCHO: u8 = 0x02;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pin {
    /// No se sabe qué pin saca el reinicio: sin vigilante.
    Ninguno,
    F71808,
    F71862,
    F71868,
    F71882,
    F71889,
    F81803,
    F81865,
    F81866,
}

struct Modelo {
    nombre: &'static str,
    /// Bit n: la entrada in n existe.
    tensiones: u16,
    temperaturas: u8,
    /// Número de la primera temperatura en los registros.
    primera: u8,
    /// El F71858 da 11 bits en 16 y no tiene modo manual por giro.
    anchas: bool,
    giros: usize,
    mandos: usize,
    f8000: bool,
    pin: Pin,
}

fn modelo(id: u16) -> Option<Modelo> {
    let m = |nombre, tensiones, temperaturas, mandos, pin| Modelo {
        nombre,
        tensiones,
        temperaturas,
        primera: 1,
        anchas: false,
        giros: mandos,
        mandos,
        f8000: false,
        pin,
    };
    Some(match id {
        0x0901 => m("F71808E", 0x1bf, 2, 3, Pin::F71808),
        0x1001 => Modelo { giros: 3, mandos: 2, ..m("F71808A", 0x18f, 2, 2, Pin::Ninguno) },
        0x0507 | 0x0903 => Modelo { primera: 0, anchas: true, ..m("F71858FG", 0x007, 3, 3, Pin::Ninguno) },
        0x0601 => m("F71862FG", 0x1ff, 3, 3, Pin::F71862),
        0x1106 => m("F71868A", 0x3ff, 3, 3, Pin::F71868),
        0x0814 => m("F71869", 0x1ff, 3, 3, Pin::F71868),
        0x1007 => m("F71869A", 0x1ff, 3, 3, Pin::F71868),
        0x0541 => m("F71882FG", 0x1ff, 3, 4, Pin::F71882),
        0x0723 => m("F71889FG", 0x1ff, 3, 3, Pin::F71889),
        0x0909 => m("F71889ED", 0x1ff, 3, 3, Pin::Ninguno),
        0x1005 => m("F71889A", 0x1ff, 3, 3, Pin::Ninguno),
        0x0581 => Modelo { primera: 0, giros: 4, f8000: true, ..m("F8000", 0x007, 3, 3, Pin::Ninguno) },
        0x1210 => m("F81768D/F81803", 0x7ff, 3, 3, Pin::F81803),
        0x0704 => m("F81865F", 0x07f, 2, 2, Pin::F81865),
        0x1010 | 0x1502 | 0x1806 => Modelo { primera: 0, ..m("F81866A/F81966/F81968", 0x0ff, 3, 3, Pin::F81866) },
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum Fuente {
    Tension(u8),
    Temperatura(u8),
    Mando(usize),
    Giro(usize),
}

struct Fintek {
    config: Config,
    hwm: Option<Indexado>,
    modelo: Modelo,
    fuentes: Vec<(Canal, Fuente)>,
    /// PWM_MODO y el ciclo u objetivo de cada mando al arrancar.
    modos: u8,
    originales: Vec<u16>,
    plazo: u32,
    reinicio_suyo: bool,
}

impl Fintek {
    fn hwm(&self) -> Result<&Indexado, Fallo> {
        self.hwm.as_ref().ok_or_else(|| Fallo::no_soportado("el monitor de este chip no se toca"))
    }

    fn leer8(&self, registro: u8) -> Result<u8, Fallo> {
        self.hwm()?.leer(registro)
    }

    fn escribir8(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.hwm()?.escribir(registro, valor)
    }

    fn leer16(&self, registro: u8) -> Result<u16, Fallo> {
        Ok(u16::from(self.leer8(registro)?) << 8 | u16::from(self.leer8(registro.wrapping_add(1))?))
    }

    fn escribir16(&self, registro: u8, valor: u16) -> Result<(), Fallo> {
        self.escribir8(registro, (valor >> 8) as u8)?;
        self.escribir8(registro.wrapping_add(1), valor as u8)
    }

    fn base_giro(n: usize) -> u8 {
        GIRO.wrapping_add(16u8.wrapping_mul(n as u8))
    }

    fn giro(&self, n: usize) -> Result<u32, Fallo> {
        let v = u32::from(self.leer16(Self::base_giro(n))?);
        Ok(1_500_000u32.checked_div(v).unwrap_or(0))
    }

    fn temperatura(&self, n: u8) -> Result<i64, Fallo> {
        let registro = TEMPERATURA.wrapping_add(2 * n);
        if !self.modelo.anchas {
            return Ok(i64::from(self.leer8(registro)? as i8) * 1000);
        }
        let v = self.leer16(registro)?;
        // Según la tabla elegida (registro 0x69, bit 0 y 1), el signo está en
        // un extremo o en el otro.
        let (signo, pasos) =
            if self.leer8(0x69)? & 1 != 0 { (v & 1 != 0, (v >> 5) & 0x7ff) } else { (v & 0x8000 != 0, (v >> 5) & 0x3ff) };
        Ok(i64::from(pasos) * 125 - if signo { 128_000 } else { 0 })
    }

    /// El bit de «en PWM» del mando n; si no, gobierna el giro objetivo.
    fn en_pwm(modos: u8, n: usize) -> bool {
        modos & (1 << (2 * n)) != 0
    }

    fn manual(&self, modos: u8, n: usize) -> bool {
        let v = (modos >> (2 * n)) & 3;
        v == 2 || (v == 3 && !self.modelo.f8000)
    }

    fn mandable(&self, n: usize) -> bool {
        // El tercero del F8000 solo va solo; el F71858 no manda por giro.
        !(self.modelo.f8000 && (n == 2 || self.modos & (1 << (2 * n)) == 0)) && !(self.modelo.anchas && !Self::en_pwm(self.modos, n))
    }

    fn armar(&mut self) -> Result<(), Fallo> {
        let arranque = self.leer8(ARRANQUE)?;
        if arranque & 0x04 != 0 || arranque & 0x03 == 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el monitor está apagado (registro 1 = {:#04x})", arranque)));
        }
        self.modos = self.leer8(PWM_MODO)?;
        let mut fuentes = Vec::new();
        for n in 0..11u8 {
            if self.modelo.tensiones & (1 << n) != 0 {
                fuentes.push((Canal::sensor(format!("in{}", n)), Fuente::Tension(n)));
            }
        }
        for n in 0..self.modelo.temperaturas {
            fuentes.push((Canal::sensor(format!("temperatura {}", n + 1)), Fuente::Temperatura(self.modelo.primera + n)));
        }
        for n in 0..self.modelo.giros {
            if n < self.modelo.mandos && self.mandable(n) {
                fuentes.push((Canal::ventilador(format!("ventilador {}", n + 1)), Fuente::Mando(n)));
            } else {
                fuentes.push((Canal::sensor(format!("giro {}", n + 1)), Fuente::Giro(n)));
            }
        }
        self.fuentes = fuentes;
        self.originales = (0..self.modelo.mandos)
            .map(|n| {
                if Self::en_pwm(self.modos, n) {
                    self.leer8(Self::base_giro(n).wrapping_add(3)).map(u16::from)
                } else {
                    self.leer16(Self::base_giro(n).wrapping_add(2))
                }
            })
            .collect::<Result<_, Fallo>>()?;
        Ok(())
    }

    /// Escribe el plazo (en segundos, o minutos si no cabe) y devuelve el que
    /// queda.
    fn cargar(c: &Config, s: u32) -> Result<u32, Fallo> {
        let minutos = s > 255;
        let v = if minutos { s.div_ceil(60).min(255) } else { s };
        c.cambiar(PERRO_CONFIG, if minutos { 0 } else { EN_MINUTOS }, if minutos { EN_MINUTOS } else { 0 })?;
        c.escribir(PERRO_PLAZO, v as u8)?;
        Ok(if minutos { v * 60 } else { v })
    }

    fn armar_perro(&mut self, s: u32) -> Result<u32, Fallo> {
        let pin = self.modelo.pin;
        let (puesto, sono) = self.config.con(|c| {
            match pin {
                Pin::Ninguno => return Err(Fallo::no_soportado("el vigilante de este Fintek")),
                Pin::F71808 => {
                    c.cambiar(0x2a, 0x08, 0)?;
                    c.cambiar(0x2b, 0x08, 0)?;
                }
                Pin::F71862 => {
                    // Sale por el pin 56 si el firmware ya lo eligió; si no,
                    // por el 63, que es el habitual y obliga a quitar el SPI.
                    if c.leer(0x29)? & 0x02 == 0 {
                        c.cambiar(0x27, 0x40, 0)?;
                        c.cambiar(0x2b, 0, 0x10)?;
                    }
                }
                Pin::F71868 => c.cambiar(0x29, 0x10, 0)?,
                Pin::F71882 => c.cambiar(0x29, 0, 0x02)?,
                Pin::F71889 => c.cambiar(0x2b, 0x30, 0)?,
                Pin::F81803 => {
                    c.cambiar(0x26, 0x08, 0)?;
                    c.cambiar(0x28, 0xa0, 0)?;
                }
                Pin::F81865 => c.cambiar(0x2b, 0x20, 0)?,
                Pin::F81866 => {
                    c.cambiar(0x27, 0x09, 0x04)?;
                    c.cambiar(0x2c, 0x20, 0)?;
                }
            }
            c.dispositivo(LDN_PERRO)?;
            // Primero el plazo, para no vencer al encenderlo.
            let puesto = Self::cargar(c, s)?;
            c.cambiar(config::ACTIVO, 0, 1)?;
            if matches!(pin, Pin::F81865 | Pin::F81866) {
                c.cambiar(SALIDA_81X, 0, 0x01)?;
            } else {
                c.cambiar(SALIDA, 0, 0x80)?;
            }
            let antes = c.leer(PERRO_CONFIG)?;
            // El bit «sonó» se borra escribiéndole un 1.
            c.escribir(PERRO_CONFIG, (antes & !0x03) | SONO | ENCENDIDO | PULSO | ANCHO)?;
            Ok((puesto, antes & SONO != 0))
        })?;
        self.reinicio_suyo |= sono;
        self.plazo = puesto;
        Ok(puesto)
    }
}

impl Monitor for Fintek {
    fn chip(&self) -> String {
        String::from(self.modelo.nombre)
    }

    fn canales(&self) -> Vec<Canal> {
        self.fuentes.iter().map(|f| f.0.clone()).collect()
    }

    fn leer(&mut self, canal: usize) -> Result<Lectura, Fallo> {
        let Some(&(_, fuente)) = self.fuentes.get(canal) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        Ok(match fuente {
            Fuente::Tension(n) => lectura(Magnitud::Tension, Some(i64::from(self.leer8(TENSION.wrapping_add(n))?) * 8)),
            Fuente::Temperatura(n) => lectura(Magnitud::Temperatura, Some(self.temperatura(n)?)),
            Fuente::Giro(n) => lectura(Magnitud::Giro, Some(i64::from(self.giro(n)?))),
            Fuente::Mando(n) => {
                let modos = self.leer8(PWM_MODO)?;
                let actual = self.leer8(Self::base_giro(n).wrapping_add(3))?;
                ventilador(Some(self.giro(n)?), actual, self.manual(modos, n))
            }
        })
    }

    fn mandar(&mut self, canal: usize, mando: Mando) -> Result<(), Fallo> {
        let Some(&(_, Fuente::Mando(n))) = self.fuentes.get(canal) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no es un ventilador"));
        };
        let base = Self::base_giro(n);
        let modos = self.leer8(PWM_MODO)?;
        let pwm = Self::en_pwm(modos, n);
        match mando {
            Mando::Fijo(p) => {
                self.escribir8(PWM_MODO, modos | (2 << (2 * n)))?;
                if pwm {
                    return self.escribir8(base.wrapping_add(3), ciclo(p));
                }
                // En giro: la cuenta objetivo, sobre la de a tope.
                let tope = self.leer16(base.wrapping_add(4))?;
                let tope_rpm = 1_500_000u32.checked_div(u32::from(tope)).unwrap_or(0);
                let pedido = tope_rpm.saturating_mul(u32::from(p.min(100))) / 100;
                let cuenta = 1_500_000u32.checked_div(pedido).map_or(0xfff, |c| c.min(0xfff));
                self.escribir16(base.wrapping_add(2), cuenta as u16)
            }
            Mando::Firmware => {
                if let Some(&antes) = self.originales.get(n) {
                    if pwm {
                        self.escribir8(base.wrapping_add(3), antes as u8)?;
                    } else {
                        self.escribir16(base.wrapping_add(2), antes)?;
                    }
                }
                let mascara = 3u8 << (2 * n);
                self.escribir8(PWM_MODO, modos & !mascara | self.modos & mascara)
            }
        }
    }

    fn plazos(&self) -> Option<(u32, u32)> {
        (self.modelo.pin != Pin::Ninguno).then_some((1, 255 * 60))
    }

    fn vigilante(&mut self) -> Result<Vigilante, Fallo> {
        let (cfg, plazo) = self.config.con(|c| {
            c.dispositivo(LDN_PERRO)?;
            Ok((c.leer(PERRO_CONFIG)?, c.leer(PERRO_PLAZO)?))
        })?;
        Ok(Vigilante {
            activo: cfg & ENCENDIDO != 0,
            plazo_s: u32::from(plazo) * if cfg & EN_MINUTOS != 0 { 60 } else { 1 },
            queda_s: None,
            minimo_s: 1,
            maximo_s: 255 * 60,
            reinicio_el: self.reinicio_suyo,
        })
    }

    fn ordenar_vigilante(&mut self, orden: OrdenVigilante) -> Result<u32, Fallo> {
        match orden {
            OrdenVigilante::Armar(s) => self.armar_perro(s.clamp(1, 255 * 60)),
            OrdenVigilante::Latir if self.plazo != 0 => {
                let s = self.plazo;
                self.config.con(|c| {
                    c.dispositivo(LDN_PERRO)?;
                    Self::cargar(c, s)
                })
            }
            OrdenVigilante::Latir => Err(Fallo::nuevo(Causa::Argumento, "el vigilante no está armado")),
            OrdenVigilante::Parar => {
                self.config.con(|c| {
                    c.dispositivo(LDN_PERRO)?;
                    // Sin el bit «sonó», que se borraría.
                    let v = c.leer(PERRO_CONFIG)?;
                    c.escribir(PERRO_CONFIG, v & !(ENCENDIDO | SONO))
                })?;
                self.plazo = 0;
                Ok(0)
            }
        }
    }

    fn reponer(&mut self) -> Result<Vec<String>, Fallo> {
        Ok(Vec::new())
    }

    fn rescate(&self) -> Vec<Rescate> {
        match &self.hwm {
            Some(h) if !self.originales.is_empty() => h.rescate(PWM_MODO, self.modos).into(),
            _ => Vec::new(),
        }
    }

    fn presente(&self) -> bool {
        true
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let abierto = comun_superio::config::abrir(contexto, Marca::Fintek)?;
    let (chip, mut diario) = (abierto.chip, abierto.diario);
    let modelo = modelo(chip.id)
        .ok_or_else(|| Fallo::no_soportado(&format!("el Super I/O Fintek con identificador {:#06x}", chip.id)))?;
    diario.anotar(format!("es un {}", modelo.nombre));
    let base = chip.monitor.map_or(0, |b| b.saturating_add(DESPLAZAMIENTO_HWM));
    let hwm = abierto.monitor.ok().map(|puertos| Indexado { puertos, base });
    let mut fintek = Fintek {
        config: abierto.config,
        hwm,
        modelo,
        fuentes: Vec::new(),
        modos: 0,
        originales: Vec::new(),
        plazo: 0,
        reinicio_suyo: false,
    };
    if fintek.hwm.is_some()
        && let Err(f) = fintek.armar()
    {
        diario.avisar(format!("sin sensores ni ventiladores: {}", f.en("al mirar los sensores")));
        fintek.hwm = None;
    }
    Ok(Controlador::nuevo(fintek, diario))
}
