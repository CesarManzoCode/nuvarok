//! El aparato WMI (`PNP0C14`) de un fabricante sin módulo propio: activa sus
//! sucesos, los entrega como teclas con su código y muestra sus bloques y lo que
//! dice de ellos su esquema MOF. No escribe nada: sin saber qué hace cada
//! método, llamarlos es arriesgar el equipo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::Valor;
use controlador::familias::plataforma::{Clase, ControladorPlataforma, IdParte, Lectura, Novedad, Parte, Plataforma, Suceso, Tecla};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use wmi::Wmi;

controlador::modulo! {
    nombre: "ctl-plataforma-wmi",
    familia: Plataforma,
    // Cualquier GUID que ningún módulo de marca reclame.
    reglas: &[Regla::otro("wmi", "*")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO: u32 = 0;

struct Controlador {
    wmi: Wmi,
    /// Lo que dice el esquema, en líneas.
    esquema: String,
    ultimo: String,
    diario: Diario,
}

impl Controlador {
    fn activar(&mut self, si: bool) {
        for f in self.wmi.activar_todos(si) {
            self.diario.avisar(format!("sucesos: {}", f));
        }
    }
}

/// Las clases con un bloque: su nombre, sus campos y sus métodos.
fn resumir(wmi: &Wmi, diario: &mut Diario) -> String {
    if !wmi.tiene(wmi::GUIA_MOF) {
        return String::from("sin esquema MOF\n");
    }
    let clases = match wmi.esquema() {
        Ok(c) => c,
        Err(f) => {
            diario.avisar(format!("no se pudo leer el esquema MOF: {}", f));
            return String::new();
        }
    };
    let mut t = String::new();
    for c in clases.iter().filter(|c| c.guia.is_some()) {
        let campos: Vec<&str> = c.datos_en_orden().iter().map(|d| d.nombre.as_str()).collect();
        t.push_str(&format!("{} {}: {}\n", c.guia.as_deref().unwrap_or(""), c.nombre, campos.join(", ")));
        for m in &c.metodos {
            let ps: Vec<String> = m
                .parametros
                .iter()
                .map(|p| format!("{}{}{}", if p.entrada { "in " } else { "" }, if p.salida { "out " } else { "" }, p.dato.nombre))
                .collect();
            t.push_str(&format!("  método {:?} {}({})\n", m.id, m.nombre, ps.join(", ")));
        }
    }
    t
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        let mut t = format!("WMI en {}, {} bloques\n", self.wmi.acpi().ruta(), self.wmi.bloques().len());
        for b in self.wmi.bloques() {
            let que = match b.aviso() {
                Some(a) => format!("suceso {:#04x}", a),
                None => {
                    format!("{} {}{}", if b.es_metodo() { "método" } else { "datos" }, char::from(b.objeto[0]), char::from(b.objeto[1]))
                }
            };
            t.push_str(&format!("{} {} ×{}\n", b.guia, que, b.instancias));
        }
        t.push_str(&self.esquema);
        if !self.ultimo.is_empty() {
            t.push_str(&format!("último suceso: {}\n", self.ultimo));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.activar(false);
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.activar(true);
        Ok(Reanudacion::default())
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        if !self.wmi.bloques().iter().any(|b| b.es_suceso()) {
            return Vec::new();
        }
        vec![Parte { id: 0, clase: Clase::Teclas, nombre: String::from("sucesos del fabricante"), ruta: self.wmi.acpi().ruta() }]
    }

    fn leer(&mut self, _parte: IdParte) -> Result<Lectura, Fallo> {
        Ok(Lectura::Nada)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        if let Some(f) = &s.fallo {
            self.diario.avisar(format!("suceso {:#04x}: {}", s.aviso, f));
        }
        // El código: el entero, o los primeros cuatro bytes; sin datos, el
        // número del `Notify`.
        let codigo = match &s.datos {
            Some(Valor::Entero(n)) => *n as u32,
            Some(Valor::Bytes(b)) => b.iter().take(4).rev().fold(0, |a, x| (a << 8) | u32::from(*x)),
            _ => u32::from(s.aviso),
        };
        self.ultimo = format!("{} ({:#04x}): {:?}", s.guia, s.aviso, s.datos);
        vec![Suceso { parte: 0, que: Novedad::Tecla(Tecla::Otra(codigo)) }]
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let wmi = Wmi::nuevo(aparato.acpi()?)?;
    if let Err(f) = wmi.avisar(&avisos, AVISO) {
        diario.avisar(format!("sin avisos de sus sucesos: {}", f));
    }
    let esquema = resumir(&wmi, &mut diario);
    let mut c = Controlador { wmi, esquema, ultimo: String::new(), diario };
    c.activar(true);
    Ok(Box::new(c))
}
