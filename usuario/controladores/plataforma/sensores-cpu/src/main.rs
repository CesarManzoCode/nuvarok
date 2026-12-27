//! Temperatura del procesador: en AMD la lee de sus registros (lo que hace
//! k10temp) y, en la familia 17h, la telemetría SVI de sus reguladores (la que
//! documentó zenpower); en Intel, la que lee el núcleo.
//!
//! En Zen se atiende el complejo raíz (00:00.0): sus registros 0x60/0x64 son el
//! índice y el dato del SMN. En las familias 10h a 16h, la función 3 del puente
//! norte, con el registro 0xA4. Solo se lee.
//!
//! En Intel está en un MSR, que un módulo no puede leer: el servicio le entrega
//! un termómetro sobre `EnergiaMediciones`, con la de cada núcleo y la energía
//! de RAPL.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::__cpuid;

use biblioteca::Aparato;
use biblioteca::tiempo::monotonico;
use controlador::buses::concesion::{TemperaturaNucleo, Termometro};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Parte, Plataforma, Sensor,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

const ZEN: u64 = 1;
const PUENTE: u64 = 2;
const NUCLEO: u64 = 3;

const fn zen(id: u16) -> Regla {
    Regla::pci(0x1022, id).dato(ZEN)
}

const fn puente(id: u16) -> Regla {
    Regla::pci(0x1022, id).dato(PUENTE)
}

controlador::modulo! {
    nombre: "ctl-plataforma-sensores-cpu",
    familia: Plataforma,
    reglas: &[
        zen(0x1450), zen(0x15d0), zen(0x1480), zen(0x1630), zen(0x14b5), zen(0x14a4), zen(0x14d8), zen(0x14e8),
        zen(0x153a), zen(0x1507), zen(0x1122),
        puente(0x1203), puente(0x1303), puente(0x1703), puente(0x1603), puente(0x1403), puente(0x141d),
        puente(0x1533), puente(0x1583),
        Regla::otro("temperatura-nucleo", "procesador").dato(NUCLEO),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const SMN_INDICE: u32 = 0x60;
const SMN_DATO: u32 = 0x64;
const TEMPERATURA_ZEN: u32 = 0x0005_9800;
const SVI: u32 = 0x0005_a000;
const TEMPERATURA_PUENTE: u32 = 0xa4;
/// La escala desplazada: se restan 49 °C.
const RANGO: u32 = 1 << 19;
const TJ: u32 = 3 << 16;

#[derive(Clone, Copy)]
enum Canal {
    Tctl,
    Tdie,
    /// Temperatura de un chiplet: su registro.
    Ccd(u32),
    /// Plano de SVI: registro, miliamperios × 1000 por paso, y qué se mide.
    Plano(u32, u64, Magnitud),
}

struct Cpu {
    aparato: Aparato,
    zen: bool,
    /// Milésimas que Tctl lleva de más sobre la del silicio.
    exceso: i64,
    canales: Vec<(String, Canal)>,
    ausente: bool,
    diario: Diario,
}

/// Familia y modelo del procesador.
fn familia() -> (u32, u32) {
    let a = __cpuid(1).eax;
    let (mut f, mut m) = ((a >> 8) & 0xf, (a >> 4) & 0xf);
    if f == 0xf || f == 6 {
        m |= ((a >> 16) & 0xf) << 4;
    }
    if f == 0xf {
        f += (a >> 20) & 0xff;
    }
    (f, m)
}

/// El nombre comercial, de las hojas 0x80000002 a 4.
fn marca() -> String {
    let mut b = Vec::with_capacity(48);
    for hoja in 0x8000_0002u32..=0x8000_0004 {
        let r = __cpuid(hoja);
        for v in [r.eax, r.ebx, r.ecx, r.edx] {
            b.extend_from_slice(&v.to_le_bytes());
        }
    }
    String::from_utf8_lossy(&b).trim_end_matches('\0').trim().into()
}

/// Dónde está la temperatura de cada chiplet y cuántos puede haber.
fn chiplets(familia: u32, modelo: u32) -> Option<(u32, u32)> {
    Some(match (familia, modelo) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => (0x154, 4),
        (0x17, 0x31 | 0x47 | 0x60 | 0x68 | 0x71) => (0x154, 8),
        (0x17, 0xa0..=0xaf) => (0x300, 8),
        (0x19, 0x00 | 0x01 | 0x08 | 0x21 | 0x50..=0x5f) => (0x154, 8),
        (0x19, 0x40..=0x4f) => (0x300, 8),
        (0x19, 0x60..=0x7f) => (0x308, 8),
        (0x19, 0x10..=0x1f | 0xa0..=0xaf) => (0x300, 12),
        (0x1a, 0x00..=0x1f) => (0x1f0, 16),
        (0x1a, 0x40..=0x4f) => (0x308, 8),
        _ => return None,
    })
}

/// Los registros de los planos de núcleo y SoC y sus escalas de corriente.
fn planos(familia: u32, modelo: u32) -> Option<[(&'static str, u32, u64); 2]> {
    if familia != 0x17 {
        return None;
    }
    let (nucleo, soc, zen2) = match modelo {
        0x01 | 0x08 | 0x11 | 0x18 => (0x0c, 0x10, false),
        0x31 => (0x14, 0x10, true),
        0x71 => (0x10, 0x0c, true),
        _ => return None,
    };
    let (a, b) = if zen2 { (658_823, 294_300) } else { (1_039_211, 360_772) };
    Some([("núcleos", SVI + nucleo, a), ("SoC", SVI + soc, b)])
}

/// Lo que Tctl suma en algunos modelos.
fn exceso(familia: u32, nombre: &str) -> i64 {
    const TABLA: [(&str, i64); 6] = [
        ("AMD Ryzen 5 1600X", 20_000),
        ("AMD Ryzen 7 1700X", 20_000),
        ("AMD Ryzen 7 1800X", 20_000),
        ("AMD Ryzen 7 2700X", 10_000),
        ("AMD Ryzen Threadripper 19", 27_000),
        ("AMD Ryzen Threadripper 29", 27_000),
    ];
    if familia != 0x17 {
        return 0;
    }
    TABLA.iter().find(|t| nombre.contains(t.0)).map_or(0, |t| t.1)
}

impl Cpu {
    fn config(&self, desplazamiento: u32) -> Result<u32, Fallo> {
        let v = self.aparato.config_leer(desplazamiento, 4).con("al leer la configuración del aparato")?;
        Ok(v as u32)
    }

    fn smn(&self, direccion: u32) -> Result<u32, Fallo> {
        self.aparato
            .config_escribir(SMN_INDICE, 4, u64::from(direccion))
            .con("al escribir el índice del SMN")?;
        self.config(SMN_DATO)
    }

    fn tctl(&mut self) -> Result<i64, Fallo> {
        let v = if self.zen { self.smn(TEMPERATURA_ZEN)? } else { self.config(TEMPERATURA_PUENTE)? };
        // Todo unos: el aparato no contesta.
        if v == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("sensores del procesador"));
        }
        let mut t = i64::from(v >> 21) * 125;
        if self.zen && (v & RANGO != 0 || v & TJ == TJ) {
            t -= 49_000;
        }
        Ok(t)
    }

    fn medir(&mut self, canal: Canal) -> Result<Sensor, Fallo> {
        let (magnitud, valor) = match canal {
            Canal::Tctl => (Magnitud::Temperatura, self.tctl()?),
            Canal::Tdie => (Magnitud::Temperatura, self.tctl()? - self.exceso),
            Canal::Ccd(registro) => (Magnitud::Temperatura, i64::from(self.smn(registro)? & 0x7ff) * 125 - 49_000),
            Canal::Plano(registro, escala, magnitud) => {
                let v = self.smn(registro)?;
                let tension = 1550 - i64::from((v >> 16) & 0xff) * 625 / 100;
                let corriente = (escala * u64::from(v & 0xff) / 1000) as i64;
                let valor = match magnitud {
                    Magnitud::Tension => tension,
                    Magnitud::Corriente => corriente,
                    _ => corriente * tension / 1000,
                };
                (magnitud, valor)
            }
        };
        Ok(Sensor { magnitud, valor: Some(valor), ..Sensor::default() })
    }
}

impl Comun for Cpu {
    fn describir(&self) -> String {
        let (f, m) = familia();
        format!("{} (familia {:#x}, modelo {:#x}): {} lecturas\n", marca(), f, m, self.canales.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorPlataforma for Cpu {
    fn partes(&self) -> Vec<Parte> {
        self.canales
            .iter()
            .enumerate()
            .map(|(i, c)| Parte { id: i as IdParte, clase: Clase::Sensor, nombre: c.0.clone(), ruta: String::new() })
            .collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let Some(&(_, canal)) = self.canales.get(usize::from(parte)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        Ok(Lectura::Sensor(self.medir(canal)?))
    }
}

/// Los dominios de energía de RAPL, en el orden de `Termometro::energia_uj`.
const DOMINIOS: [&str; 5] = ["paquete", "núcleos", "gráficos", "memoria", "plataforma"];

#[derive(Clone, Copy)]
enum DelNucleo {
    Paquete,
    Cpu(u32),
    Energia(usize),
    /// Lo que se gastó desde la lectura anterior.
    Potencia(usize),
}

/// El procesador cuya temperatura y energía lee el núcleo.
struct Nucleo {
    termometro: Box<dyn Termometro>,
    canales: Vec<(String, DelNucleo)>,
    /// La lectura anterior de cada dominio: µJ e instante en ns.
    antes: [Option<(u64, i64)>; 5],
    diario: Diario,
}

impl Nucleo {
    fn nuevo(termometro: Box<dyn Termometro>, diario: Diario) -> Nucleo {
        let mut canales = alloc::vec![(String::from("procesador"), DelNucleo::Paquete)];
        for (cpu, _) in termometro.nucleos() {
            canales.push((format!("CPU {}", cpu), DelNucleo::Cpu(cpu)));
        }
        let mut n = Nucleo { termometro, canales, antes: [None; 5], diario };
        match n.termometro.energia_uj() {
            Ok(energia) => {
                for (d, (nombre, uj)) in DOMINIOS.iter().zip(energia).enumerate() {
                    if let Some(uj) = uj {
                        n.antes[d] = Some((uj, monotonico()));
                        n.canales.push((format!("energía de {}", nombre), DelNucleo::Energia(d)));
                        n.canales.push((format!("potencia de {}", nombre), DelNucleo::Potencia(d)));
                    }
                }
            }
            Err(f) => n.diario.anotar(format!("sin la energía del procesador: {}", f)),
        }
        n
    }

    fn uj(&self, dominio: usize) -> Result<u64, Fallo> {
        self.termometro.energia_uj()?.get(dominio).copied().flatten().ok_or_else(|| Fallo::ausente("energía del procesador"))
    }

    fn medir(&mut self, canal: DelNucleo) -> Result<Sensor, Fallo> {
        let (magnitud, valor) = match canal {
            DelNucleo::Paquete => (Magnitud::Temperatura, Some(i64::from(self.termometro.medir()?))),
            DelNucleo::Cpu(cpu) => {
                let mc = self.termometro.nucleos().into_iter().find(|n| n.0 == cpu);
                (Magnitud::Temperatura, mc.map(|n| i64::from(n.1)))
            }
            // 1 mWh son 3 600 000 µJ.
            DelNucleo::Energia(d) => (Magnitud::Energia, Some((self.uj(d)? / 3_600_000) as i64)),
            DelNucleo::Potencia(d) => {
                let (uj, ahora) = (self.uj(d)?, monotonico());
                let antes = self.antes.get_mut(d).and_then(|a| a.replace((uj, ahora)));
                // µJ por ms son mW.
                let mw = antes.and_then(|(u, t)| {
                    let ms = u64::try_from(ahora.saturating_sub(t)).ok()? / 1_000_000;
                    Some((uj.checked_sub(u)?.checked_div(ms)?) as i64)
                });
                (Magnitud::Potencia, mw)
            }
        };
        Ok(Sensor { magnitud, valor, ..Sensor::default() })
    }
}

impl Comun for Nucleo {
    fn describir(&self) -> String {
        format!("{}: {} lecturas del núcleo\n", marca(), self.canales.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorPlataforma for Nucleo {
    fn partes(&self) -> Vec<Parte> {
        self.canales
            .iter()
            .enumerate()
            .map(|(i, c)| Parte { id: i as IdParte, clase: Clase::Sensor, nombre: c.0.clone(), ruta: String::new() })
            .collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let Some(&(_, canal)) = self.canales.get(usize::from(parte)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        Ok(Lectura::Sensor(self.medir(canal)?))
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, dato, diario, .. } = contexto;
    if dato == NUCLEO {
        let AparatoModulo::Otro { conexion, .. } = aparato else {
            return Err(Fallo::nuevo(Causa::Argumento, "el termómetro no llegó del servicio"));
        };
        let t = conexion.downcast::<TemperaturaNucleo>().map_err(|_| Fallo::nuevo(Causa::Argumento, "falta el termómetro"))?;
        return Ok(Box::new(Nucleo::nuevo(t.0, diario)));
    }
    let aparato = aparato.pci()?;
    let es_zen = dato == ZEN;
    let (f, m) = familia();
    if es_zen && f < 0x17 || !es_zen && !(0x10..=0x16).contains(&f) {
        return Err(Fallo::no_soportado(&format!("un procesador de la familia {:#x} con este puente", f)));
    }
    if f == 0x15 && (0x60..=0x7f).contains(&m) {
        return Err(Fallo::no_soportado("la temperatura de la familia 15h modelos 60h-7Fh"));
    }
    let mut cpu =
        Cpu { aparato, zen: es_zen, exceso: exceso(f, &marca()), canales: Vec::new(), ausente: false, diario };
    let tctl = cpu.tctl()?;
    cpu.diario.anotar(format!("Tctl {} m°C", tctl));
    cpu.canales.push((String::from("Tctl"), Canal::Tctl));
    if cpu.exceso != 0 {
        cpu.canales.push((String::from("Tdie"), Canal::Tdie));
    }
    if es_zen {
        if let Some((base, cuantos)) = chiplets(f, m) {
            for i in 0..cuantos {
                let registro = TEMPERATURA_ZEN + base + 4 * i;
                let v = cpu.smn(registro)?;
                // Bit 11: hay medida. Todo unos, no se puede leer.
                if v != u32::MAX && v & 0x800 != 0 {
                    cpu.canales.push((format!("Tccd{}", i + 1), Canal::Ccd(registro)));
                }
            }
        }
        for (nombre, registro, escala) in planos(f, m).into_iter().flatten() {
            for (que, magnitud) in
                [("tensión", Magnitud::Tension), ("corriente", Magnitud::Corriente), ("potencia", Magnitud::Potencia)]
            {
                cpu.canales.push((format!("{} de {}", que, nombre), Canal::Plano(registro, escala, magnitud)));
            }
        }
    }
    Ok(Box::new(cpu))
}
