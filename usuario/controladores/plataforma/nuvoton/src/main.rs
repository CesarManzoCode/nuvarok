//! Super I/O Winbond W83xxx y Nuvoton NCT610x a NCT679x: temperaturas,
//! tensiones, ventiladores y vigilante.

#![no_std]
#![no_main]

extern crate alloc;

mod tablas;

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

use tablas::{Giro, Modelo};

controlador::modulo! {
    nombre: "ctl-plataforma-nuvoton",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "superio-nuvoton")],
    firmware: &[],
    iniciar: iniciar,
}

/// Registro que elige el banco, visible desde todos.
const BANCO: u8 = 0x4e;
/// En la configuración: el candado del acceso al monitor.
const CANDADO: u8 = 0x28;
const CANDADO_PUESTO: u8 = 0x10;
/// Dispositivo lógico del vigilante.
const LDN_PERRO: u8 = 0x08;
/// Control: pulso hacia KBRST, y los bits que lo pasan a minutos o lo sueltan
/// con el teclado.
const PERRO_PULSO: u8 = 0x02;
const PERRO_MINUTOS: u8 = 0x0c;
/// Estado: reinició él; teclado y ratón lo recargan.
const PERRO_REINICIO: u8 = 0x10;
const PERRO_ENTRADAS: u8 = 0xc0;

#[derive(Clone, Copy)]
enum Fuente {
    Tension(u16, u16),
    Temperatura(u16),
    /// Ventilador con mando: su número.
    Mando(usize),
    /// Solo su giro.
    Giro(usize),
}

struct Nuvoton {
    config: Config,
    hwm: Option<Indexado>,
    modelo: Modelo,
    id: u16,
    fuentes: Vec<(Canal, Fuente)>,
    /// Modo y ciclo con que se encontró cada mando.
    originales: Vec<(u8, u8)>,
    reinicio_suyo: bool,
    /// Segundos que recarga cada latido; 0 sin armar.
    plazo: u8,
}

/// Los registros de 16 bits de valores, que se leen en dos pasos.
fn es_ancho(registro: u16) -> bool {
    matches!(registro, 0x150 | 0x250 | 0x73 | 0x75 | 0x77 | 0x79 | 0x7b | 0x7d)
}

impl Nuvoton {
    fn hwm(&self) -> Result<&Indexado, Fallo> {
        self.hwm.as_ref().ok_or_else(|| Fallo::no_soportado("el monitor de este chip no se toca"))
    }

    fn leer8(&self, registro: u16) -> Result<u8, Fallo> {
        let h = self.hwm()?;
        h.escribir(BANCO, (registro >> 8) as u8)?;
        h.leer(registro as u8)
    }

    fn escribir8(&self, registro: u16, valor: u8) -> Result<(), Fallo> {
        let h = self.hwm()?;
        h.escribir(BANCO, (registro >> 8) as u8)?;
        h.escribir(registro as u8, valor)
    }

    fn leer16(&self, registro: u16) -> Result<u16, Fallo> {
        Ok(u16::from(self.leer8(registro)?) << 8 | u16::from(self.leer8(registro.wrapping_add(1))?))
    }

    fn temperatura(&self, registro: u16) -> Result<i64, Fallo> {
        Ok(if es_ancho(registro) {
            // Signo y 8 enteros arriba, el medio grado en el bit 7.
            i64::from((self.leer16(registro)? as i16) >> 7) * 500
        } else {
            i64::from(self.leer8(registro)? as i8) * 1000
        })
    }

    /// El divisor de las cuentas de 8 y de 16 bits.
    fn divisor(&self, n: usize) -> Result<u32, Fallo> {
        if self.modelo.formato == Giro::Cuenta16 {
            let v = self.leer8(if n < 2 { 0x506 } else { 0x507 })?;
            return Ok(u32::from((v >> ((n & 1) * 4)) & 7));
        }
        // Winbond: dos bits en un registro y el tercero en otro.
        let (bajo, desde, alto, bit) = match n {
            0 => (0x47, 4, 0x5d, 5),
            1 => (0x47, 6, 0x5d, 6),
            2 => (0x4b, 6, 0x5d, 7),
            3 => (0x59, 0, 0x4c, 7),
            _ => (0x59, 2, 0x59, 7),
        };
        let v = (self.leer8(bajo)? >> desde) & 3;
        Ok(u32::from(v | (((self.leer8(alto)? >> bit) & 1) << 2)))
    }

    fn giro(&self, n: usize) -> Result<Option<u32>, Fallo> {
        let Some(&registro) = self.modelo.giros.get(n) else { return Ok(None) };
        Ok(Some(match self.modelo.formato {
            Giro::Rpm => u32::from(self.leer16(registro)?),
            Giro::Cuenta13 => {
                let v = self.leer16(registro)?;
                if v & 0xff1f == 0xff1f {
                    0
                } else {
                    let cuenta = u32::from(v & 0x1f | (v & 0xff00) >> 3);
                    1_350_000u32.checked_div(cuenta).unwrap_or(0)
                }
            }
            Giro::Cuenta16 => match self.leer16(registro)? {
                0 | 0xffff => 0,
                v => 1_350_000 / (u32::from(v) << self.divisor(n)?),
            },
            Giro::Cuenta8 => match self.leer8(registro)? {
                0 | 0xff => 0,
                v => 1_350_000 / (u32::from(v) << self.divisor(n)?),
            },
        }))
    }

    /// Las fuentes que hay, sin repetir la que se ve por dos registros.
    fn armar(&mut self) -> Result<(), Fallo> {
        let modelo = &self.modelo;
        let mut fuentes = Vec::new();
        for (i, &(registro, escala)) in modelo.tensiones.iter().enumerate() {
            fuentes.push((Canal::sensor(format!("in{}", i)), Fuente::Tension(registro, escala)));
        }
        let mut vistas = 0u64;
        for (i, &(valor, origen)) in modelo.temperaturas.iter().enumerate() {
            let nombre = if origen == 0 {
                String::from(modelo.fuentes.get(i + 1).copied().unwrap_or("temperatura"))
            } else {
                let f = self.leer8(origen)? & 0x1f;
                if f == 0 || vistas & (1 << f) != 0 {
                    continue;
                }
                vistas |= 1 << f;
                match modelo.fuentes.get(usize::from(f)) {
                    Some(n) if !n.is_empty() => String::from(*n),
                    _ => format!("fuente {}", f),
                }
            };
            fuentes.push((Canal::sensor(nombre), Fuente::Temperatura(valor)));
        }
        for n in 0..modelo.giros.len().max(modelo.mandos.len()) {
            let canal = if n < modelo.mandos.len() {
                (Canal::ventilador(format!("ventilador {}", n + 1)), Fuente::Mando(n))
            } else {
                (Canal::sensor(format!("giro {}", n + 1)), Fuente::Giro(n))
            };
            fuentes.push(canal);
        }
        self.fuentes = fuentes;
        self.originales = modelo
            .mandos
            .iter()
            .map(|m| Ok((self.leer8(m.modo)?, self.leer8(m.escribir)?)))
            .collect::<Result<_, Fallo>>()?;
        Ok(())
    }

    fn abrir_candado(&self) -> Result<bool, Fallo> {
        if !tablas::con_candado(self.id) {
            return Ok(false);
        }
        self.config.con(|c| {
            let v = c.leer(CANDADO)?;
            if v & CANDADO_PUESTO != 0 {
                c.escribir(CANDADO, v & !CANDADO_PUESTO)?;
            }
            Ok(v & CANDADO_PUESTO != 0)
        })
    }

    /// Deja el pin del vigilante como salida y en segundos.
    fn preparar_perro(&mut self) -> Result<(), Fallo> {
        let Some(perro) = self.modelo.vigilante else { return Ok(()) };
        let id = self.id;
        self.reinicio_suyo |= self.config.con(|c| {
            c.dispositivo(LDN_PERRO)?;
            c.cambiar(config::ACTIVO, 0, 1)?;
            // Qué pin saca el pulso, en los que hay que elegirlo.
            match (id >> 8, id & 0xfff0) {
                (0x52, _) => c.cambiar(0x2b, 0x10, 0)?,
                (0x60, _) => c.cambiar(0x29, 0x60, 0x20)?,
                (0x82, _) => c.cambiar(0x2b, 0x08, 0x04)?,
                (0x85, _) => c.cambiar(0x2c, 0x80, 0)?,
                (_, 0xa020 | 0xb070) => c.cambiar(0x2d, 0x01, 0)?,
                _ => {}
            }
            let salida = if matches!(id >> 8, 0x52 | 0x60 | 0x70 | 0x82 | 0x85) { 0 } else { PERRO_PULSO };
            c.cambiar(perro.control, PERRO_MINUTOS, salida)?;
            let estado = c.leer(perro.estado)?;
            c.escribir(perro.estado, estado & !(PERRO_REINICIO | PERRO_ENTRADAS))?;
            Ok(estado & PERRO_REINICIO != 0)
        })?;
        Ok(())
    }

    fn perro(&self) -> Result<tablas::Perro, Fallo> {
        self.modelo.vigilante.ok_or_else(|| Fallo::no_soportado("el vigilante de este chip"))
    }
}

impl Monitor for Nuvoton {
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
            Fuente::Tension(r, escala) => {
                lectura(Magnitud::Tension, Some((i64::from(self.leer8(r)?) * i64::from(escala) + 50) / 100))
            }
            Fuente::Temperatura(r) => lectura(Magnitud::Temperatura, Some(self.temperatura(r)?)),
            Fuente::Giro(n) => lectura(Magnitud::Giro, self.giro(n)?.map(i64::from)),
            Fuente::Mando(n) => {
                let m = self.modelo.mandos[n];
                let manual = self.leer8(m.modo)? & m.mascara == 0;
                ventilador(self.giro(n)?, self.leer8(if manual { m.escribir } else { m.leer })?, manual)
            }
        })
    }

    fn mandar(&mut self, canal: usize, mando: Mando) -> Result<(), Fallo> {
        let Some(&(_, Fuente::Mando(n))) = self.fuentes.get(canal) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no es un ventilador"));
        };
        let (m, (modo, antes)) = (self.modelo.mandos[n], self.originales[n]);
        match mando {
            Mando::Fijo(p) => {
                let actual = self.leer8(m.modo)?;
                self.escribir8(m.modo, actual & !m.mascara)?;
                self.escribir8(m.escribir, ciclo(p))
            }
            Mando::Firmware => {
                self.escribir8(m.escribir, antes)?;
                self.escribir8(m.modo, modo)
            }
        }
    }

    fn plazos(&self) -> Option<(u32, u32)> {
        self.modelo.vigilante.map(|_| (1, 255))
    }

    fn vigilante(&mut self) -> Result<Vigilante, Fallo> {
        let perro = self.perro()?;
        let queda = self.config.con(|c| {
            c.dispositivo(LDN_PERRO)?;
            c.leer(perro.plazo)
        })?;
        Ok(Vigilante {
            activo: queda != 0,
            plazo_s: u32::from(queda),
            queda_s: Some(u32::from(queda)),
            minimo_s: 1,
            maximo_s: 255,
            reinicio_el: self.reinicio_suyo,
        })
    }

    fn ordenar_vigilante(&mut self, orden: OrdenVigilante) -> Result<u32, Fallo> {
        let perro = self.perro()?;
        let poner = |config: &Config, v: u8| {
            config.con(|c| {
                c.dispositivo(LDN_PERRO)?;
                c.escribir(perro.plazo, v)
            })
        };
        match orden {
            OrdenVigilante::Armar(s) => {
                let s = s.clamp(1, 255);
                self.preparar_perro()?;
                poner(&self.config, s as u8)?;
                // El latido recarga este plazo.
                self.plazo = s as u8;
                Ok(s)
            }
            OrdenVigilante::Latir if self.plazo != 0 => {
                poner(&self.config, self.plazo)?;
                Ok(u32::from(self.plazo))
            }
            OrdenVigilante::Latir => Err(Fallo::nuevo(Causa::Argumento, "el vigilante no está armado")),
            OrdenVigilante::Parar => {
                poner(&self.config, 0)?;
                self.plazo = 0;
                Ok(0)
            }
        }
    }

    fn reponer(&mut self) -> Result<Vec<String>, Fallo> {
        let mut notas = Vec::new();
        if self.hwm.is_some() && self.abrir_candado()? {
            notas.push(String::from("el firmware volvió a cerrar el monitor: abierto"));
        }
        Ok(notas)
    }

    fn rescate(&self) -> Vec<Rescate> {
        let Some(h) = &self.hwm else { return Vec::new() };
        let mut v = Vec::new();
        for (m, &(modo, _)) in self.modelo.mandos.iter().zip(&self.originales) {
            v.extend(h.rescate(BANCO, (m.modo >> 8) as u8));
            v.extend(h.rescate(m.modo as u8, modo));
        }
        v
    }

    fn presente(&self) -> bool {
        true
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let abierto = comun_superio::config::abrir(contexto, Marca::Nuvoton)?;
    let (chip, mut diario) = (abierto.chip, abierto.diario);
    let modelo = tablas::de(chip.id)
        .ok_or_else(|| Fallo::no_soportado(&format!("el Super I/O Winbond/Nuvoton con identificador {:#06x}", chip.id)))?;
    diario.anotar(format!("es un {}", modelo.nombre));
    let base = chip.monitor.map_or(0, |b| b.saturating_add(DESPLAZAMIENTO_HWM));
    let hwm = abierto.monitor.ok().map(|puertos| Indexado { puertos, base });
    let mut n = Nuvoton {
        config: abierto.config,
        hwm,
        modelo,
        id: chip.id,
        fuentes: Vec::new(),
        originales: Vec::new(),
        reinicio_suyo: false,
        plazo: 0,
    };
    if n.hwm.is_some() {
        if n.abrir_candado()? {
            diario.anotar("el acceso al monitor estaba cerrado: abierto");
        }
        n.armar().map_err(|f| f.en("al mirar los sensores"))?;
    }
    Ok(Controlador::nuevo(n, diario))
}
