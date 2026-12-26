//! Las zonas térmicas y los ventiladores del ACPI (ACPI 6.5, capítulo 11).
//!
//! La zona da su temperatura, sus límites y qué ventiladores pide desde cada
//! uno (`_ACx`/`_ALx`); el enfriamiento pasivo y el apagado crítico son del
//! núcleo. El ventilador se maneja por `_FIF`, `_FPS` y `_FSL`, o, si no los
//! tiene, encendiéndolo y apagándolo (D0 y D3).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Mando, NivelActivo, Orden, Parte, Plataforma, Rescate, Respuesta,
    Ventilador, Zona,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::remoto::acpi::{candidatas, normal};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-plataforma-termica-acpi",
    familia: Plataforma,
    reglas: &[
        Regla::otro("acpi-ambito", "zona-termica"),
        Regla::acpi("PNP0C0B"),
        Regla::acpi("INT3404"),
        Regla::acpi("INTC1044"),
        Regla::acpi("INTC1048"),
        Regla::acpi("INTC1063"),
        Regla::acpi("INTC106A"),
        Regla::acpi("INTC10A2"),
        Regla::acpi("INTC10D6"),
        Regla::acpi("INTC10F5"),
        Regla::acpi("INTC10FE"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const D0: u8 = 0;
const D3: u8 = 3;
const VELOCIDAD_DESCONOCIDA: u64 = 0xffff_ffff;

fn entero(acpi: &dyn AparatoAcpi, metodo: &str) -> Option<u64> {
    if !acpi.tiene(metodo) {
        return None;
    }
    match acpi.evaluar(metodo, &[]) {
        Ok(Valor::Entero(n)) => Some(n),
        _ => None,
    }
}

fn paquete(acpi: &dyn AparatoAcpi, metodo: &str) -> Option<Vec<Valor>> {
    if !acpi.tiene(metodo) {
        return None;
    }
    match acpi.evaluar(metodo, &[]) {
        Ok(Valor::Paquete(p)) => Some(p),
        _ => None,
    }
}

fn enteros(v: &Valor) -> Vec<u64> {
    match v {
        Valor::Paquete(p) => p
            .iter()
            .filter_map(|x| match x {
                Valor::Entero(n) => Some(*n),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

// --- Zonas ---------------------------------------------------------------------------------------

/// Una temperatura del ACPI (décimas de kelvin) en milésimas de °C.
fn temperatura(acpi: &dyn AparatoAcpi, metodo: &str) -> Option<i32> {
    // Menos de 100 K o más de 500 K no es una temperatura.
    let dk = entero(acpi, metodo).filter(|t| (1000..5000).contains(t))?;
    Some(dk as i32 * 100 - 273_150)
}

fn limites(acpi: &dyn AparatoAcpi) -> Zona {
    let mut activas = Vec::new();
    for i in 0..10 {
        let Some(t) = temperatura(acpi, &format!("_AC{}", i)) else { continue };
        let mut ventiladores = Vec::new();
        for v in paquete(acpi, &format!("_AL{}", i)).unwrap_or_default() {
            if let Valor::Referencia(n) | Valor::Texto(n) = v {
                // Uno relativo puede estar en cualquiera de los ámbitos de arriba:
                // van todos, y solo coincide el que existe.
                if n.starts_with('\\') {
                    ventiladores.push(normal(&n));
                } else {
                    ventiladores.extend(candidatas(&acpi.ruta(), &n));
                }
            }
        }
        activas.push(NivelActivo { temperatura_mc: t, ventiladores });
    }
    activas.sort_by_key(|a| core::cmp::Reverse(a.temperatura_mc));
    Zona {
        temperatura_mc: None,
        critica_mc: temperatura(acpi, "_CRT"),
        caliente_mc: temperatura(acpi, "_HOT"),
        pasiva_mc: temperatura(acpi, "_PSV"),
        activas,
        // En décimas de segundo; `_TZP` es el período de la zona.
        periodo_ms: entero(acpi, "_TZP").and_then(|t| u32::try_from(t.saturating_mul(100)).ok()).unwrap_or(0),
    }
}

struct DeZona {
    acpi: Box<dyn AparatoAcpi>,
    limites: Zona,
}

// --- Ventiladores ---------------------------------------------------------------------------------

/// Un punto de `_FPS`: lo que se escribe en `_FSL` y a cuánto gira.
struct Punto {
    control: u64,
    porciento: u8,
}

enum Modo {
    /// `_FSL` recibe un porcentaje, de `paso` en `paso`.
    Porcentaje { paso: u64 },
    /// `_FSL` recibe el control de un punto. De menor a mayor.
    Puntos(Vec<Punto>),
    /// Solo encendido y apagado.
    Interruptor,
}

struct DeVentilador {
    acpi: Box<dyn AparatoAcpi>,
    modo: Modo,
    /// Como estaba al tomarlo: lo que se repone al dejarlo al firmware.
    inicial: u64,
    pedido: Option<u8>,
}

impl DeVentilador {
    /// Qué control pide ese porcentaje.
    fn control(&self, porciento: u8) -> u64 {
        match &self.modo {
            Modo::Porcentaje { paso } => {
                let v = u64::from(porciento).div_ceil(*paso) * paso;
                // Solo el último paso puede ser más corto.
                if v + paso > 100 { 100 } else { v }
            }
            Modo::Puntos(p) => p.iter().find(|x| x.porciento >= porciento).or_else(|| p.last()).map_or(0, |x| x.control),
            Modo::Interruptor => u64::from(porciento != 0),
        }
    }

    fn escribir(&self, control: u64) -> Result<(), Fallo> {
        match self.modo {
            Modo::Interruptor => self.acpi.fijar_energia(if control != 0 { D0 } else { D3 }),
            _ => self.acpi.evaluar("_FSL", &[Valor::Entero(control)]).map(drop).map_err(|f| f.en("_FSL")),
        }
    }

    fn porciento_de(&self, control: u64) -> Option<u8> {
        match &self.modo {
            Modo::Porcentaje { .. } => Some(control.min(100) as u8),
            Modo::Puntos(p) => p.iter().find(|x| x.control == control).map(|x| x.porciento),
            Modo::Interruptor => Some(if control != 0 { 100 } else { 0 }),
        }
    }

    fn leer(&self) -> Ventilador {
        // `_FST`: revisión, control y velocidad.
        let fst = paquete(self.acpi.as_ref(), "_FST").map(|p| enteros(&Valor::Paquete(p))).filter(|p| p.len() >= 3);
        let control = fst.as_ref().map(|f| f[1]);
        let porciento = control.and_then(|c| self.porciento_de(c)).or(self.pedido);
        let rpm = fst.as_ref().and_then(|f| u32::try_from(f[2]).ok()).filter(|v| u64::from(*v) != VELOCIDAD_DESCONOCIDA);
        Ventilador {
            rpm,
            porciento,
            encendido: rpm.is_some_and(|r| r != 0) || porciento.is_some_and(|p| p != 0),
            manual: self.pedido.is_some(),
            niveles: match &self.modo {
                Modo::Porcentaje { .. } => Vec::new(),
                Modo::Puntos(p) => p.iter().map(|x| x.porciento).collect(),
                Modo::Interruptor => vec![0, 100],
            },
        }
    }
}

fn modo(acpi: &dyn AparatoAcpi, diario: &mut Diario) -> Modo {
    if !(acpi.tiene("_FSL") && acpi.tiene("_FST")) {
        return Modo::Interruptor;
    }
    // `_FIF`: revisión, grano fino, tamaño del paso, aviso de baja velocidad.
    if let Some(fif) = paquete(acpi, "_FIF").map(|p| enteros(&Valor::Paquete(p))).filter(|f| f.len() >= 3)
        && fif[1] != 0
    {
        return Modo::Porcentaje { paso: fif[2].clamp(1, 9) };
    }
    // `_FPS`: la revisión y un paquete por punto (control, disparo, velocidad,
    // ruido, potencia).
    let puntos: Vec<Vec<u64>> =
        paquete(acpi, "_FPS").unwrap_or_default().iter().skip(1).map(enteros).filter(|p| p.len() >= 3).collect();
    if puntos.is_empty() {
        diario.avisar("_FSL sin un _FPS ni _FIF que sirvan: solo se enciende y se apaga");
        return Modo::Interruptor;
    }
    let tope = puntos.iter().map(|p| p[2]).filter(|v| *v != VELOCIDAD_DESCONOCIDA).max().unwrap_or(0);
    let n = puntos.len();
    let mut lista: Vec<Punto> = puntos
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let porciento = if tope != 0 && p[2] != VELOCIDAD_DESCONOCIDA {
                (p[2].saturating_mul(100) / tope).min(100) as u8
            } else {
                // Sin velocidades, en proporción al orden.
                ((i + 1) * 100 / n) as u8
            };
            Punto { control: p[0], porciento }
        })
        .collect();
    lista.sort_by_key(|p| p.porciento);
    Modo::Puntos(lista)
}

// --- El controlador --------------------------------------------------------------------------------

enum Aparato {
    Zona(DeZona),
    Ventilador(DeVentilador),
}

struct Controlador {
    aparato: Aparato,
    diario: Diario,
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        match &self.aparato {
            Aparato::Zona(z) => format!(
                "zona térmica {}: {:?} m°C, crítica {:?}, pasiva {:?}, {} niveles activos",
                z.acpi.ruta(),
                temperatura(z.acpi.as_ref(), "_TMP"),
                z.limites.critica_mc,
                z.limites.pasiva_mc,
                z.limites.activas.len()
            ),
            Aparato::Ventilador(v) => {
                let e = v.leer();
                format!("ventilador {}: {:?} rpm, {:?} %", v.acpi.ruta(), e.rpm, e.porciento)
            }
        }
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
        match &mut self.aparato {
            // Los límites pueden ser otros al volver.
            Aparato::Zona(z) => z.limites = limites(z.acpi.as_ref()),
            Aparato::Ventilador(v) => v.pedido = None,
        }
        Ok(Reanudacion::default())
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        let (clase, nombre, ruta) = match &self.aparato {
            Aparato::Zona(z) => (Clase::Zona, format!("zona {}", z.acpi.ruta()), z.acpi.ruta()),
            Aparato::Ventilador(v) => (Clase::Ventilador, format!("ventilador {}", v.acpi.ruta()), v.acpi.ruta()),
        };
        vec![Parte { id: 0, clase, nombre, ruta }]
    }

    fn leer(&mut self, _parte: IdParte) -> Result<Lectura, Fallo> {
        Ok(match &self.aparato {
            Aparato::Zona(z) => {
                let mut l = z.limites.clone();
                l.temperatura_mc = temperatura(z.acpi.as_ref(), "_TMP");
                Lectura::Zona(l)
            }
            Aparato::Ventilador(v) => Lectura::Ventilador(v.leer()),
        })
    }

    fn ordenar(&mut self, _parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        match (&mut self.aparato, orden) {
            (Aparato::Ventilador(v), Orden::Ventilador(Mando::Fijo(p))) => {
                let p = p.min(100);
                v.escribir(v.control(p))?;
                v.pedido = Some(p);
                Ok(Respuesta::Hecho)
            }
            (Aparato::Ventilador(v), Orden::Ventilador(Mando::Firmware)) => {
                v.escribir(v.inicial)?;
                v.pedido = None;
                Ok(Respuesta::Hecho)
            }
            _ => Err(Fallo::no_soportado("esa orden en este aparato térmico")),
        }
    }

    /// Si el proceso muere, al máximo: nadie más va a pedir más enfriamiento.
    fn rescate(&self) -> Vec<Rescate> {
        let Aparato::Ventilador(v) = &self.aparato else { return Vec::new() };
        match v.modo {
            Modo::Interruptor if v.acpi.tiene("_PS0") => vec![Rescate::Acpi { metodo: String::from("_PS0"), argumentos: Vec::new() }],
            Modo::Interruptor => Vec::new(),
            _ => vec![Rescate::Acpi { metodo: String::from("_FSL"), argumentos: vec![Valor::Entero(v.control(100))] }],
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, identidad, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let aparato = if identidad.textos.iter().any(|t| t == "acpi-ambito/zona-termica") {
        let limites = limites(acpi.as_ref());
        if temperatura(acpi.as_ref(), "_TMP").is_none() {
            diario.avisar(format!("{}: su _TMP no da una temperatura", acpi.ruta()));
        }
        Aparato::Zona(DeZona { acpi, limites })
    } else {
        let modo = modo(acpi.as_ref(), &mut diario);
        let inicial = match modo {
            // Sin saber cómo estaba, se deja encendido.
            Modo::Interruptor => 1,
            _ => paquete(acpi.as_ref(), "_FST").map(|p| enteros(&Valor::Paquete(p))).and_then(|f| f.get(1).copied()).unwrap_or(100),
        };
        Aparato::Ventilador(DeVentilador { acpi, modo, inicial, pedido: None })
    };
    Ok(Box::new(Controlador { aparato, diario }))
}
