//! La tapa y los botones del ACPI: la tapa (`PNP0C0D`, `_LID`), los botones de
//! encendido y reposo (`PNP0C0C`, `PNP0C0E`), la matriz de botones por GPIO
//! (`PNP0C40`) y los botones genéricos que describe su `_DSD` (`ACPI0011`).
//!
//! Solo informa: qué hacer con la tapa o el encendido lo decide
//! `politica-energia` con los sucesos del núcleo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::familias::plataforma::{
    Boton, Clase, ControladorPlataforma, IdParte, Lectura, Novedad, Parte, Plataforma, Suceso, Tecla,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use nv::manija::Interrupcion;
use nv::tiempo::monotonico;

controlador::modulo! {
    nombre: "ctl-plataforma-tapa-botones",
    familia: Plataforma,
    reglas: &[Regla::acpi("PNP0C0D"), Regla::acpi("PNP0C0C"), Regla::acpi("PNP0C0E"), Regla::acpi("PNP0C40"), Regla::acpi("ACPI0011")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_NOTIFY: u32 = 0;
/// Las interrupciones de los botones empiezan aquí.
const AVISO_LINEA: u32 = 1;
/// `Notify` de la tapa y de los botones: cambió o se pulsó.
const PULSADO: u64 = 0x80;
/// Sin poder leer la línea, dos interrupciones más juntas son un rebote.
const REBOTE_NS: i64 = 100_000_000;
const REBOTE_US: u32 = 50_000;
/// `fa6bd625-9ce8-470d-a2c7-b3ca36c4282e`: los botones de `_DSD`, en el orden de
/// bytes del ACPI.
const UUID_BOTONES: [u8; 16] = [0x25, 0xd6, 0x6b, 0xfa, 0xe8, 0x9c, 0x0d, 0x47, 0xa2, 0xc7, 0xb3, 0xca, 0x36, 0xc4, 0x28, 0x2e];

/// Lo que es un botón de una línea.
#[derive(Clone, Copy)]
enum Que {
    Boton(Boton),
    /// El interruptor de modo avión.
    ModoAvion,
}

impl Que {
    fn nombre(self) -> &'static str {
        match self {
            Que::Boton(Boton::Encendido) => "encendido",
            Que::Boton(Boton::Inicio) => "inicio",
            Que::Boton(Boton::SubirVolumen) => "subir volumen",
            Que::Boton(Boton::BajarVolumen) => "bajar volumen",
            Que::Boton(Boton::BloqueoRotacion) => "bloqueo de rotación",
            Que::Boton(_) => "botón",
            Que::ModoAvion => "modo avión",
        }
    }
}

struct Linea {
    que: Que,
    irq: Interrupcion,
    /// Para saber si se pulsó o se soltó; no siempre se puede tener a la vez que
    /// la interrupción.
    gpio: Option<Box<dyn LineaGpio>>,
    pulsado: bool,
    ultimo: i64,
}

enum Aparato {
    Tapa(Box<dyn AparatoAcpi>),
    Boton(Box<dyn AparatoAcpi>, Boton),
    Lineas(Vec<Linea>, String),
}

struct Controlador {
    aparato: Aparato,
    partes: Vec<Parte>,
    diario: Diario,
}

fn tapa_abierta(acpi: &dyn AparatoAcpi) -> Result<bool, Fallo> {
    match acpi.evaluar("_LID", &[]).map_err(|f| f.en("_LID"))? {
        Valor::Entero(n) => Ok(n != 0),
        otro => Err(Fallo::protocolo(format!("_LID no devuelve un entero: {:?}", otro))),
    }
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        match &self.aparato {
            Aparato::Tapa(a) => format!("tapa en {}: {:?}", a.ruta(), tapa_abierta(a.as_ref()).map(|a| if a { "abierta" } else { "cerrada" })),
            Aparato::Boton(a, b) => format!("botón de {:?} en {}", b, a.ruta()),
            Aparato::Lineas(l, ruta) => format!("{} botones por GPIO en {}", l.len(), ruta),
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
        if let Aparato::Lineas(lineas, _) = &mut self.aparato {
            for l in lineas {
                l.pulsado = false;
                l.irq.confirmar().map_err(|e| Fallo::sistema("InterrupcionConfirmar de un botón", e))?;
            }
        }
        Ok(Reanudacion::default())
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        self.partes.clone()
    }

    fn leer(&mut self, _parte: IdParte) -> Result<Lectura, Fallo> {
        match &self.aparato {
            Aparato::Tapa(a) => tapa_abierta(a.as_ref()).map(Lectura::Tapa),
            _ => Ok(Lectura::Nada),
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        match &mut self.aparato {
            Aparato::Tapa(a) if numero == AVISO_NOTIFY && paquete.datos[0] & 0xff == PULSADO => match tapa_abierta(a.as_ref()) {
                Ok(abierta) => vec![Suceso { parte: 0, que: Novedad::Tapa { abierta } }],
                Err(f) => vec![Suceso { parte: 0, que: Novedad::Fallo(f.texto) }],
            },
            Aparato::Boton(_, boton) if numero == AVISO_NOTIFY && paquete.datos[0] & 0xff == PULSADO => {
                vec![Suceso { parte: 0, que: Novedad::Boton { boton: *boton, pulsado: true } }]
            }
            Aparato::Lineas(lineas, _) => {
                let Some(i) = numero.checked_sub(AVISO_LINEA).map(|i| i as usize) else { return Vec::new() };
                let Some(l) = lineas.get_mut(i) else { return Vec::new() };
                // Se lee antes de abrirla otra vez. Van a tierra: pulsado es bajo.
                let nivel = l.gpio.as_ref().and_then(|g| g.leer().ok()).map(|alto| !alto);
                if let Err(e) = l.irq.confirmar() {
                    let t = format!("InterrupcionConfirmar de «{}»: {} ({:?})", l.que.nombre(), e.nombre(), e);
                    self.diario.avisar(t.clone());
                    return vec![Suceso { parte: i as IdParte, que: Novedad::Fallo(t) }];
                }
                let ahora = monotonico();
                let pulsado = match nivel {
                    Some(p) if p == l.pulsado => return Vec::new(),
                    Some(p) => p,
                    None if ahora.saturating_sub(l.ultimo) < REBOTE_NS => return Vec::new(),
                    None => true,
                };
                l.ultimo = ahora;
                l.pulsado = pulsado && l.gpio.is_some();
                let que = match l.que {
                    Que::Boton(boton) => Novedad::Boton { boton, pulsado },
                    // Es un interruptor: cada cambio cuenta.
                    Que::ModoAvion => Novedad::Tecla(Tecla::ModoAvion),
                };
                vec![Suceso { parte: i as IdParte, que }]
            }
            _ => Vec::new(),
        }
    }
}

fn entero(v: Option<&Valor>) -> Option<u64> {
    match v {
        Some(Valor::Entero(n)) => Some(*n),
        _ => None,
    }
}

/// Los botones que declara el `_DSD` de un `ACPI0011`: (índice de `GpioInt`, qué).
fn del_dsd(acpi: &dyn AparatoAcpi, diario: &mut Diario) -> Result<Vec<(u64, Que)>, Fallo> {
    let Valor::Paquete(dsd) = acpi.evaluar("_DSD", &[]).map_err(|f| f.en("_DSD"))? else {
        return Err(Fallo::protocolo("_DSD no es un paquete"));
    };
    // Pares de UUID y contenido.
    let descripciones = dsd
        .chunks_exact(2)
        .find_map(|par| match par {
            [Valor::Bytes(u), Valor::Paquete(p)] if u.as_slice() == UUID_BOTONES => Some(p),
            _ => None,
        })
        .ok_or_else(|| Fallo::no_soportado("un ACPI0011 sin la descripción de sus botones"))?;
    // Cada una: [tipo, índice o uid, colección, página de uso, uso]. La primera es
    // la colección de arriba.
    let campo = |d: &Valor, i: usize| match d {
        Valor::Paquete(c) if c.len() == 5 => entero(c.get(i)),
        _ => None,
    };
    let coleccion = descripciones
        .first()
        .filter(|d| campo(d, 0) == Some(0) && campo(d, 2) == Some(0))
        .and_then(|d| campo(d, 1))
        .ok_or_else(|| Fallo::protocolo("el _DSD de los botones no empieza con su colección"))?;
    let mut botones = Vec::new();
    for d in descripciones.iter().skip(1) {
        if campo(d, 0) != Some(1) || campo(d, 2) != Some(coleccion) {
            diario.avisar("una descripción de botón mal formada: se salta");
            continue;
        }
        let (Some(indice), Some(pagina), Some(uso)) = (campo(d, 1), campo(d, 3), campo(d, 4)) else { continue };
        // Páginas y usos de HID.
        let que = match (pagina, uso) {
            (0x01, 0x81) => Que::Boton(Boton::Encendido),
            (0x01, 0xc6) => Que::ModoAvion,
            (0x01, 0xca) => Que::Boton(Boton::BloqueoRotacion),
            (0x07, 0xe3) => Que::Boton(Boton::Inicio),
            (0x0c, 0xe9) => Que::Boton(Boton::SubirVolumen),
            (0x0c, 0xea) => Que::Boton(Boton::BajarVolumen),
            _ => {
                diario.anotar(format!("botón {} de uso {:02x}:{:02x}, desconocido", indice, pagina, uso));
                continue;
            }
        };
        botones.push((indice, que));
    }
    Ok(botones)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, identidad, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let ruta = acpi.ruta();
    let es = |id: &str| identidad.textos.iter().any(|t| t == id);
    let parte = |id: usize, clase, nombre: &str| Parte { id: id as IdParte, clase, nombre: String::from(nombre), ruta: String::new() };
    let (aparato, partes) = if es("PNP0C0D") {
        acpi.avisar_notificaciones(&avisos, AVISO_NOTIFY)?;
        diario.anotar(format!("la tapa está {:?}", tapa_abierta(acpi.as_ref())?));
        (Aparato::Tapa(acpi), vec![parte(0, Clase::Tapa, "tapa")])
    } else if es("PNP0C0C") || es("PNP0C0E") {
        let (boton, nombre) = if es("PNP0C0C") { (Boton::Encendido, "encendido") } else { (Boton::Reposo, "reposo") };
        acpi.avisar_notificaciones(&avisos, AVISO_NOTIFY)?;
        (Aparato::Boton(acpi, boton), vec![parte(0, Clase::Boton, nombre)])
    } else {
        // El orden de la matriz `PNP0C40` lo fija Microsoft.
        let pedidos = if es("PNP0C40") {
            [Boton::Encendido, Boton::Inicio, Boton::SubirVolumen, Boton::BajarVolumen, Boton::BloqueoRotacion]
                .iter()
                .enumerate()
                .map(|(i, b)| (i as u64, Que::Boton(*b)))
                .collect()
        } else {
            del_dsd(acpi.as_ref(), &mut diario)?
        };
        // En qué posición de `_CRS` está cada `GpioInt`.
        let en_crs: Vec<usize> = acpi
            .recursos()?
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Recurso::InterrupcionGpio { .. }))
            .map(|(n, _)| n)
            .collect();
        let mut lineas = Vec::new();
        let mut partes = Vec::new();
        for (indice, que) in pedidos {
            let Some(&n) = en_crs.get(indice as usize) else { continue };
            let numero = AVISO_LINEA + lineas.len() as u32;
            let irq = match acpi.interrupcion(n).and_then(|irq| avisos.vincular(numero, &irq).map(|()| irq)) {
                Ok(irq) => irq,
                Err(f) => {
                    diario.avisar(format!("botón «{}»: sin su interrupción: {}", que.nombre(), f));
                    continue;
                }
            };
            let gpio = acpi.gpio(n, 0).ok();
            if let Some(g) = &gpio {
                // No todos los controladores de pines filtran.
                let _ = g.fijar_rebote(REBOTE_US);
            }
            partes.push(parte(lineas.len(), Clase::Boton, que.nombre()));
            lineas.push(Linea { que, irq, gpio, pulsado: false, ultimo: 0 });
        }
        if lineas.is_empty() {
            return Err(Fallo::no_soportado("ningún botón con su interrupción"));
        }
        (Aparato::Lineas(lineas, ruta), partes)
    };
    Ok(Box::new(Controlador { aparato, partes, diario }))
}
