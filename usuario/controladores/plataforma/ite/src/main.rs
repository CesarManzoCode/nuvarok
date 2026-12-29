//! Super I/O ITE IT8705F a IT8696E: temperaturas, tensiones, ventiladores y
//! vigilante.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_superio::monitor::{Canal, Controlador, Indexado, Monitor, ciclo, lectura, ventilador};
use comun_superio::{Config, DESPLAZAMIENTO_HWM, Marca};
use controlador::familias::plataforma::{
    ControladorPlataforma, Lectura, Magnitud, Mando, OrdenVigilante, Plataforma, Rescate, Vigilante,
};
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-plataforma-ite",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "superio-ite")],
    firmware: &[],
    iniciar: iniciar,
}

// Registros del monitor.
const ARRANQUE: u8 = 0x00;
const FAN_MAESTRO: u8 = 0x13;
const FAN_CONTROL: u8 = 0x14;
const FAN_16BITS: u8 = 0x0c;
const DIVISORES: u8 = 0x0b;
const TEMP456: u8 = 0x77;
const TENSION: [u8; 13] = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2f, 0x2c, 0x2d, 0x2e];
const GIRO_BAJO: [u8; 6] = [0x0d, 0x0e, 0x0f, 0x80, 0x82, 0x4c];
const GIRO_ALTO: [u8; 6] = [0x18, 0x19, 0x1a, 0x81, 0x83, 0x4d];
const PWM: [u8; 6] = [0x15, 0x16, 0x17, 0x7f, 0xa7, 0xaf];
/// En el IT8613E y el IT8622E.
const PWM_8665: [u8; 6] = [0x15, 0x16, 0x17, 0x1e, 0x1f, 0x92];
/// El banco de registros, en los bits 5 a 7.
const BANCO: u8 = 0x06;
const CICLO: [u8; 6] = [0x63, 0x6b, 0x73, 0x7b, 0xa3, 0xab];

// El vigilante, en el dispositivo lógico 7.
const LDN_PERRO: u8 = 0x07;
const PERRO_CONTROL: u8 = 0x71;
const PERRO_CONFIG: u8 = 0x72;
const PERRO_BAJO: u8 = 0x73;
const PERRO_ALTO: u8 = 0x74;
/// Configuración: en segundos, pulso a KRST y a PWROK.
const EN_SEGUNDOS: u8 = 0x80;
const A_KRST: u8 = 0x40;
const A_PWROK: u8 = 0x10;

// Qué patas son de ventilador, en el dispositivo lógico 7 (GPIO).
const LDN_GPIO: u8 = 0x07;
const GPIO3: u8 = 0x27;
const GPIO5: u8 = 0x29;
const PATAS4: u8 = 0x2d;

// El SMBus propio del chip, en el dispositivo lógico 4.
const LDN_MONITOR: u8 = 0x04;
const ESPECIAL: u8 = 0xf3;

struct Modelo {
    nombre: &'static str,
    /// Décimas de mV por paso del conversor.
    paso: u32,
    /// Ventiladores, mandos.
    giros: usize,
    mandos: usize,
    cuentas16: bool,
    /// El ciclo tiene su registro de 8 bits.
    ciclo_aparte: bool,
    /// Los tres primeros tienen modo «todo o nada» en 0x13.
    todo_o_nada: bool,
    temperaturas: usize,
    /// in7 e in9 van por un divisor interno a la mitad.
    in7_interna: bool,
    avcc3: bool,
    /// Las seis temperaturas están siempre, sin mirar 0x77.
    temperaturas_fijas: bool,
    pwm: [u8; 6],
    /// Tiene bancos de registros y estos bits de 0xF3 encienden su SMBus, que
    /// los usa por su cuenta: se apaga mientras se tocan.
    smbus: Option<u8>,
}

fn modelo(id: u16, revision: u8) -> Option<Modelo> {
    let base = |nombre, paso, giros, mandos| Modelo {
        nombre,
        paso,
        giros,
        mandos,
        cuentas16: true,
        ciclo_aparte: true,
        todo_o_nada: true,
        temperaturas: 3,
        in7_interna: true,
        avcc3: false,
        temperaturas_fijas: false,
        pwm: PWM,
        smbus: None,
    };
    let viejo = |nombre, giros| Modelo { ciclo_aparte: false, in7_interna: false, ..base(nombre, 160, giros, 3) };
    Some(match id {
        0x8705 => Modelo { cuentas16: false, ..viejo("IT8705F", 3) },
        0x8712 => Modelo { cuentas16: revision >= 8, ..viejo("IT8712F", 3) },
        0x8716 | 0x8726 => viejo("IT8716F/IT8726F", 5),
        0x8718 => viejo("IT8718F", 5),
        0x8720 => viejo("IT8720F", 5),
        0x8721 => base("IT8721F", 120, 5, 3),
        0x8728 => base("IT8728F", 120, 5, 3),
        0x8732 => base("IT8732F", 109, 4, 4),
        0x8771 => base("IT8771E", 120, 3, 3),
        0x8772 => base("IT8772E", 120, 3, 3),
        0x8781 => viejo("IT8781F", 3),
        0x8782 => viejo("IT8782F", 3),
        0x8783 => viejo("IT8783E/F", 3),
        0x8786 => base("IT8786E", 120, 3, 3),
        0x8790 => base("IT8790E", 120, 3, 3),
        0x8733 => base("IT8792E/IT8795E", 109, 3, 3),
        0x8695 => base("IT87952E", 109, 3, 3),
        0x8603 | 0x8623 => Modelo { todo_o_nada: false, avcc3: true, ..base("IT8603E", 120, 3, 3) },
        0x8607 => Modelo { todo_o_nada: false, avcc3: true, ..base("IT8607E", 120, 3, 3) },
        0x8613 => Modelo { todo_o_nada: false, avcc3: true, pwm: PWM_8665, temperaturas: 6, ..base("IT8613E", 110, 5, 5) },
        0x8620 => Modelo { temperaturas: 6, ..base("IT8620E", 120, 6, 6) },
        0x8622 => Modelo { todo_o_nada: false, avcc3: true, pwm: PWM_8665, temperaturas: 4, ..base("IT8622E", 120, 5, 5) },
        0x8628 => Modelo { temperaturas: 6, ..base("IT8628E", 120, 6, 6) },
        0x8655 => Modelo {
            todo_o_nada: false,
            avcc3: true,
            pwm: PWM_8665,
            temperaturas: 6,
            temperaturas_fijas: true,
            smbus: Some(0x04),
            ..base("IT8655E", 109, 3, 3)
        },
        0x8686 => Modelo { temperaturas: 6, avcc3: true, ..base("IT8686E", 120, 6, 6) },
        0x8689 => Modelo { temperaturas: 6, avcc3: true, ..base("IT8689E", 120, 6, 6) },
        0x8696 => Modelo { temperaturas: 6, avcc3: true, todo_o_nada: false, ..base("IT8696E", 120, 6, 6) },
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum Fuente {
    Tension(usize),
    Temperatura(u8),
    Mando(usize),
    Giro(usize),
}

struct Ite {
    config: Config,
    hwm: Option<Indexado>,
    modelo: Modelo,
    id: u16,
    fuentes: Vec<(Canal, Fuente)>,
    /// Registro de modo y ciclo con que se encontró cada mando.
    originales: Vec<(u8, u8)>,
    maestro: u8,
    /// Los ventiladores cuya pata de giro, o de mando, hace otra cosa.
    sin_giro: u8,
    sin_mando: u8,
    /// 0x06 con el banco 0, para el rescate.
    banco: u8,
    plazo: u16,
    reinicio_suyo: bool,
}

impl Ite {
    fn hwm(&self) -> Result<&Indexado, Fallo> {
        self.hwm.as_ref().ok_or_else(|| Fallo::no_soportado("el monitor de este chip no se toca"))
    }

    fn leer8(&self, registro: u8) -> Result<u8, Fallo> {
        self.hwm()?.leer(registro)
    }

    fn escribir8(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.hwm()?.escribir(registro, valor)
    }

    /// Hace `f` con el banco 0 puesto y el SMBus del chip callado, y deja los dos
    /// como estaban.
    fn con_monitor<T>(&mut self, f: impl FnOnce(&mut Ite) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let Some(bits) = self.modelo.smbus else { return f(self) };
        let especial = self.config.con(|c| {
            c.dispositivo(LDN_MONITOR)?;
            let v = c.leer(ESPECIAL)?;
            if v & bits != 0 {
                c.escribir(ESPECIAL, v & !bits)?;
            }
            Ok(v)
        })?;
        let r = self.con_banco(f);
        let devuelto = if especial & bits != 0 {
            self.config.con(|c| {
                c.dispositivo(LDN_MONITOR)?;
                c.escribir(ESPECIAL, especial)
            })
        } else {
            Ok(())
        };
        let v = r?;
        devuelto?;
        Ok(v)
    }

    fn con_banco<T>(&mut self, f: impl FnOnce(&mut Ite) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let antes = self.leer8(BANCO)?;
        self.banco = antes & 0x1f;
        if antes != self.banco {
            self.escribir8(BANCO, self.banco)?;
        }
        let r = f(self);
        let devuelto = if antes != self.banco { self.escribir8(BANCO, antes) } else { Ok(()) };
        let v = r?;
        devuelto?;
        Ok(v)
    }

    /// Las patas del IT8655E que la placa usa para otra cosa.
    fn mirar_patas(&mut self) -> Result<(), Fallo> {
        if self.id != 0x8655 {
            return Ok(());
        }
        let (g3, g5, p4) = self.config.con(|c| {
            c.dispositivo(LDN_GPIO)?;
            Ok((c.leer(GPIO3)?, c.leer(GPIO5)?, c.leer(PATAS4)?))
        })?;
        self.sin_mando = (g5 & 0x02) | (g3 & 0x40) >> 4;
        self.sin_giro = (p4 & 0x10) >> 3 | (g3 & 0x80) >> 5;
        Ok(())
    }

    fn tension(&self, n: usize) -> Result<i64, Fallo> {
        let Some(&r) = TENSION.get(n) else { return Err(Fallo::nuevo(Causa::Argumento, "esa tensión no existe")) };
        let mv = (i64::from(self.leer8(r)?) * i64::from(self.modelo.paso) + 5) / 10;
        // in8 es la pila, siempre a la mitad.
        let doble = n == 8 || (n == 7 && self.modelo.in7_interna) || (n == 9 && self.modelo.avcc3);
        Ok(if doble { mv * 2 } else { mv })
    }

    fn giro(&self, n: usize) -> Result<u32, Fallo> {
        let (Some(&bajo), Some(&alto)) = (GIRO_BAJO.get(n), GIRO_ALTO.get(n)) else { return Ok(0) };
        let mut v = u32::from(self.leer8(bajo)?);
        if self.modelo.cuentas16 {
            v |= u32::from(self.leer8(alto)?) << 8;
            Ok(if v == 0 || v == 0xffff { 0 } else { 1_350_000 / (v * 2) })
        } else {
            // Dos divisores de 3 bits y el tercero de uno.
            let d = self.leer8(DIVISORES)?;
            let div = match n {
                0 => 1 << (d & 7),
                1 => 1 << ((d >> 3) & 7),
                _ => {
                    if d & 0x40 != 0 {
                        8
                    } else {
                        2
                    }
                }
            };
            Ok(if v == 0 || v == 0xff { 0 } else { 1_350_000 / (v * div) })
        }
    }

    fn armar(&mut self) -> Result<(), Fallo> {
        // Arrancar el muestreo sin tocar lo demás.
        let arranque = self.leer8(ARRANQUE)?;
        self.escribir8(ARRANQUE, arranque & 0x3e | 0x01)?;
        self.maestro = self.leer8(FAN_MAESTRO)?;
        let ancho = self.leer8(FAN_16BITS)?;
        let extra = if self.modelo.temperaturas == 6 && !self.modelo.temperaturas_fijas { self.leer8(TEMP456)? } else { 0 };
        let mut fuentes = Vec::new();
        for n in 0..10 {
            fuentes.push((Canal::sensor(if n == 8 { String::from("pila") } else { format!("in{}", n) }), Fuente::Tension(n)));
        }
        // 0x77 dice si 0x2c-0x2e son tensiones (01) o temperaturas (10, 11).
        for i in 0..3 {
            if self.modelo.temperaturas == 6 && (extra >> (2 * i)) & 3 == 1 {
                fuentes.push((Canal::sensor(format!("in{}", 10 + i)), Fuente::Tension(10 + i)));
            }
        }
        for i in 0..self.modelo.temperaturas {
            if i >= 3 && self.modelo.temperaturas == 6 && !self.modelo.temperaturas_fijas && (extra >> (2 * (i - 3))) & 3 < 2 {
                continue;
            }
            fuentes.push((Canal::sensor(format!("temperatura {}", i + 1)), Fuente::Temperatura(0x29 + i as u8)));
        }
        let pwm_seguro = self.leer8(FAN_CONTROL)? & 0x87 != 0;
        for n in 0..self.modelo.giros.max(self.modelo.mandos) {
            let hay = match n {
                0..=2 => (self.maestro >> (4 + n)) & 1 != 0,
                3 => ancho & 0x10 != 0,
                4 => ancho & 0x20 != 0,
                _ => ancho & 0x04 != 0,
            } && self.sin_giro & (1 << n) == 0;
            if n < self.modelo.mandos && self.sin_mando & (1 << n) == 0 && pwm_seguro {
                fuentes.push((Canal::ventilador(format!("ventilador {}", n + 1)), Fuente::Mando(n)));
            } else if hay && n < self.modelo.giros {
                fuentes.push((Canal::sensor(format!("giro {}", n + 1)), Fuente::Giro(n)));
            }
        }
        self.fuentes = fuentes;
        self.originales = (0..self.modelo.mandos)
            .map(|n| Ok((self.leer8(self.modelo.pwm[n])?, self.leer8(CICLO[n])?)))
            .collect::<Result<_, Fallo>>()?;
        Ok(())
    }

    fn leer_fuente(&self, fuente: Fuente) -> Result<Lectura, Fallo> {
        Ok(match fuente {
            Fuente::Tension(n) => lectura(Magnitud::Tension, Some(self.tension(n)?)),
            Fuente::Temperatura(r) => {
                let v = self.leer8(r)? as i8;
                // -128 y 127: sensor sin conectar.
                lectura(Magnitud::Temperatura, (v != -128 && v != 127).then(|| i64::from(v) * 1000))
            }
            Fuente::Giro(n) => lectura(Magnitud::Giro, Some(i64::from(self.giro(n)?))),
            Fuente::Mando(n) => {
                let modo = self.leer8(self.modelo.pwm[n])?;
                let encendido_pwm = !(self.modelo.todo_o_nada && n < 3) || self.leer8(FAN_MAESTRO)? & (1 << n) != 0;
                let manual = modo & 0x80 == 0 && encendido_pwm;
                let ciclo = if self.modelo.ciclo_aparte { self.leer8(CICLO[n])? } else { (modo & 0x7f) << 1 };
                let ciclo = if encendido_pwm { ciclo } else { 255 };
                let rpm = if self.sin_giro & (1 << n) == 0 { Some(self.giro(n)?) } else { None };
                ventilador(rpm, ciclo, manual)
            }
        })
    }

    fn mandar_ventilador(&self, n: usize, mando: Mando) -> Result<(), Fallo> {
        let (registro, (modo, antes)) = (self.modelo.pwm[n], self.originales[n]);
        let onoff = self.modelo.todo_o_nada && n < 3;
        match mando {
            Mando::Fijo(p) => {
                if self.modelo.ciclo_aparte {
                    self.escribir8(CICLO[n], ciclo(p))?;
                    self.escribir8(registro, modo & 0x7f)?;
                } else {
                    self.escribir8(registro, ciclo(p) >> 1)?;
                }
                if onoff {
                    let m = self.leer8(FAN_MAESTRO)?;
                    self.escribir8(FAN_MAESTRO, m | (1 << n))?;
                }
                Ok(())
            }
            Mando::Firmware => {
                if self.modelo.ciclo_aparte {
                    self.escribir8(CICLO[n], antes)?;
                }
                self.escribir8(registro, modo)?;
                if onoff {
                    let m = self.leer8(FAN_MAESTRO)?;
                    self.escribir8(FAN_MAESTRO, m & !(1 << n) | (self.maestro & (1 << n)))?;
                }
                Ok(())
            }
        }
    }

    fn perro_ancho(&self) -> bool {
        !(self.id == 0x8702 || (self.id == 0x8712 && !self.modelo.cuentas16))
    }

    fn perro_maximo(&self) -> u32 {
        if self.perro_ancho() { 65535 } else { 255 }
    }

    /// Escribe el plazo en segundos; 0 lo para.
    fn poner_perro(&self, plazo: u16) -> Result<(), Fallo> {
        let (ancho, id) = (self.perro_ancho(), self.id);
        self.config.con(|c| {
            c.dispositivo(LDN_PERRO)?;
            if plazo != 0 {
                let pwrok = if id == 0x8721 { 0 } else { A_PWROK };
                c.escribir(PERRO_CONFIG, EN_SEGUNDOS | A_KRST | pwrok)?;
            }
            c.escribir(PERRO_BAJO, plazo as u8)?;
            if ancho {
                c.escribir(PERRO_ALTO, (plazo >> 8) as u8)?;
            }
            Ok(())
        })
    }
}

impl Monitor for Ite {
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
        self.con_monitor(|s| s.leer_fuente(fuente))
    }

    fn mandar(&mut self, canal: usize, mando: Mando) -> Result<(), Fallo> {
        let Some(&(_, Fuente::Mando(n))) = self.fuentes.get(canal) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no es un ventilador"));
        };
        self.con_monitor(|s| s.mandar_ventilador(n, mando))
    }

    fn plazos(&self) -> Option<(u32, u32)> {
        Some((1, self.perro_maximo()))
    }

    fn vigilante(&mut self) -> Result<Vigilante, Fallo> {
        let ancho = self.perro_ancho();
        let puesto = self.config.con(|c| {
            c.dispositivo(LDN_PERRO)?;
            let alto = if ancho { c.leer(PERRO_ALTO)? } else { 0 };
            Ok(u16::from(alto) << 8 | u16::from(c.leer(PERRO_BAJO)?))
        })?;
        Ok(Vigilante {
            activo: puesto != 0,
            plazo_s: u32::from(puesto),
            queda_s: None,
            minimo_s: 1,
            maximo_s: self.perro_maximo(),
            reinicio_el: self.reinicio_suyo,
        })
    }

    fn ordenar_vigilante(&mut self, orden: OrdenVigilante) -> Result<u32, Fallo> {
        match orden {
            OrdenVigilante::Armar(s) => {
                let s = s.clamp(1, self.perro_maximo()) as u16;
                let id = self.id;
                self.config.con(|c| {
                    c.dispositivo(LDN_PERRO)?;
                    // Que nada más que el latido lo recargue.
                    if matches!(id, 0x8784 | 0x8786) {
                        c.cambiar(PERRO_CONTROL, !0x08, 0)
                    } else {
                        c.escribir(PERRO_CONTROL, 0)
                    }
                })?;
                self.poner_perro(s)?;
                self.plazo = s;
                Ok(u32::from(s))
            }
            OrdenVigilante::Latir if self.plazo != 0 => {
                self.poner_perro(self.plazo)?;
                Ok(u32::from(self.plazo))
            }
            OrdenVigilante::Latir => Err(Fallo::nuevo(Causa::Argumento, "el vigilante no está armado")),
            OrdenVigilante::Parar => {
                self.poner_perro(0)?;
                self.plazo = 0;
                Ok(0)
            }
        }
    }

    fn reponer(&mut self) -> Result<Vec<String>, Fallo> {
        if self.hwm.is_some() {
            self.con_monitor(|s| {
                let v = s.leer8(ARRANQUE)?;
                s.escribir8(ARRANQUE, v & 0x3e | 0x01)
            })?;
        }
        Ok(Vec::new())
    }

    fn rescate(&self) -> Vec<Rescate> {
        let Some(h) = &self.hwm else { return Vec::new() };
        let mut v = Vec::new();
        if self.modelo.smbus.is_some() {
            v.extend(h.rescate(BANCO, self.banco));
        }
        for (n, &(modo, _)) in self.originales.iter().enumerate() {
            v.extend(h.rescate(self.modelo.pwm[n], modo));
        }
        v.extend(h.rescate(FAN_MAESTRO, self.maestro));
        v
    }

    fn presente(&self) -> bool {
        true
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let abierto = comun_superio::config::abrir(contexto, Marca::Ite)?;
    let (chip, mut diario) = (abierto.chip, abierto.diario);
    let modelo = modelo(chip.id, chip.revision)
        .ok_or_else(|| Fallo::no_soportado(&format!("el Super I/O ITE con identificador {:#06x}", chip.id)))?;
    diario.anotar(format!("es un {}", modelo.nombre));
    let base = chip.monitor.map_or(0, |b| b.saturating_add(DESPLAZAMIENTO_HWM));
    let hwm = abierto.monitor.ok().map(|puertos| Indexado { puertos, base });
    let mut ite = Ite {
        config: abierto.config,
        hwm,
        modelo,
        id: chip.id,
        fuentes: Vec::new(),
        originales: Vec::new(),
        maestro: 0,
        sin_giro: 0,
        sin_mando: 0,
        banco: 0,
        plazo: 0,
        reinicio_suyo: false,
    };
    if ite.hwm.is_some() {
        ite.mirar_patas().map_err(|f| f.en("al mirar las patas"))?;
        ite.con_monitor(Ite::armar).map_err(|f| f.en("al mirar los sensores"))?;
    }
    Ok(Controlador::nuevo(ite, diario))
}
