//! Lo que un servicio necesita saber del firmware del equipo sin tener sus
//! recursos, que dejan hacer mucho más que leer: el de las variables de UEFI las
//! escribe y las borra todas, y el del ACPI evalúa métodos y toma aparatos.
//! Quien lanza el servicio lee solo lo que este pide por su nombre (`reunir`) y
//! se lo pasa como un archivo de su mensaje inicial; el servicio lo entiende con
//! `abrir` y `Leido::de_bytes`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use nv::interfaz::GuidEfi;
use nv::{Error, Memoria, Recurso};

use crate::buses::concesion::VariableEquipo;
use crate::fallo::{Con, Fallo};
use crate::smbios::{self, Equipo};

/// Una variable de UEFI que se pidió, con lo que había.
#[derive(Clone, Debug)]
pub struct Variable {
    pub nombre: String,
    pub guid: GuidEfi,
    pub valor: VariableEquipo,
}

/// Lo que reunió quien lanzó el servicio.
#[derive(Clone, Debug, Default)]
pub struct Leido {
    /// El fabricante, el producto y la placa del SMBIOS.
    pub equipo: Equipo,
    /// Las tablas del ACPI pedidas que el equipo tiene, por su firma.
    pub tablas: Vec<([u8; 4], Vec<u8>)>,
    pub variables: Vec<Variable>,
    /// Lo que impidió leer algo.
    pub fallos: Vec<String>,
}

fn guid_a_bytes(g: &GuidEfi) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..4].copy_from_slice(&g.datos1.to_le_bytes());
    b[4..6].copy_from_slice(&g.datos2.to_le_bytes());
    b[6..8].copy_from_slice(&g.datos3.to_le_bytes());
    b[8..].copy_from_slice(&g.datos4);
    b
}

fn guid_de_bytes(b: &[u8]) -> Result<GuidEfi, Error> {
    let b: &[u8; 16] = b.try_into().map_err(|_| Error::FormatoInvalido)?;
    let mut ocho = [0u8; 8];
    ocho.copy_from_slice(&b[8..]);
    Ok(GuidEfi::nuevo(u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]), u16::from_le_bytes([b[6], b[7]]), ocho))
}

/// Lee lo pedido. `efi` es el recurso de las variables y `acpi` el del SMBIOS y
/// las tablas; lo que falle queda anotado adentro y lo cuenta quien lo use. Sin
/// variables que pedir no se llama al firmware.
pub fn reunir(
    efi: Result<Recurso, Error>,
    acpi: Result<Recurso, Error>,
    variables: &[(&str, GuidEfi)],
    tablas: &[[u8; 4]],
) -> Result<Memoria, Error> {
    let mut e = Escritor(Vec::new());
    match acpi.as_ref().map_err(|x| *x).and_then(|r| r.smbios()) {
        Ok(tabla) => {
            let q = smbios::leer(&tabla);
            e.u32(1).texto(&q.fabricante).texto(&q.placa_fabricante).texto(&q.producto).texto(&q.placa);
        }
        Err(x) => {
            e.u32(0).texto(&format!("leer qué equipo es (SMBIOS): {} ({:?})", x.nombre(), x));
        }
    }
    let halladas: Vec<([u8; 4], Vec<u8>)> = match &acpi {
        Ok(r) => tablas.iter().filter_map(|f| r.acpi_tabla(f, 0).ok().map(|d| (*f, d))).collect(),
        Err(_) => Vec::new(),
    };
    e.u32(halladas.len() as u32);
    for (firma, datos) in &halladas {
        e.trozo(firma).trozo(datos);
    }
    e.u32(variables.len() as u32);
    for (nombre, guid) in variables {
        e.texto(nombre).trozo(&guid_a_bytes(guid));
        let leida = match &efi {
            Ok(r) => r.variable_efi_leer(nombre, guid).map(|(d, _)| d),
            Err(x) => Err(*x),
        };
        match leida {
            Ok(d) => e.u32(1).trozo(&d),
            // Sin UEFI tampoco hay variables.
            Err(Error::NoEncontrado | Error::NoSoportado) => e.u32(0),
            Err(x) => e.u32(2).texto(&format!("{} ({:?})", x.nombre(), x)),
        };
    }
    let todo = Escritor(Vec::with_capacity(e.0.len() + 4)).trozo(&e.0).0.clone();
    let m = Memoria::crear(todo.len() as u64)?;
    m.escribir(0, &todo)?;
    Ok(m)
}

/// El cuerpo de lo que armó `reunir`.
pub fn abrir(m: &Memoria) -> Result<Vec<u8>, Fallo> {
    let tamano = m.tamano().con("MemoriaTamano")?;
    let mut cuatro = [0u8; 4];
    m.leer(0, &mut cuatro).con("MemoriaLeer")?;
    let largo = u32::from_le_bytes(cuatro);
    if u64::from(largo) + 4 > tamano {
        return Err(Fallo::protocolo("dicen ser más de lo que cabe"));
    }
    let mut todo = vec![0u8; largo as usize];
    m.leer(4, &mut todo).con("MemoriaLeer")?;
    Ok(todo)
}

impl Leido {
    pub fn de_bytes(d: &[u8]) -> Result<Leido, Error> {
        let mut l = Lector(d);
        let mut q = Leido::default();
        if l.u32()? == 1 {
            q.equipo.fabricante = l.texto()?;
            q.equipo.placa_fabricante = l.texto()?;
            q.equipo.producto = l.texto()?;
            q.equipo.placa = l.texto()?;
        } else {
            q.fallos.push(l.texto()?);
        }
        for _ in 0..l.u32()? {
            let firma: [u8; 4] = l.trozo()?.try_into().map_err(|_| Error::FormatoInvalido)?;
            let datos = l.trozo()?.to_vec();
            q.tablas.push((firma, datos));
        }
        for _ in 0..l.u32()? {
            let nombre = l.texto()?;
            let guid = guid_de_bytes(l.trozo()?)?;
            let valor = match l.u32()? {
                0 => VariableEquipo::Falta,
                1 => VariableEquipo::Datos(l.trozo()?.to_vec()),
                _ => VariableEquipo::Fallo(l.texto()?),
            };
            q.variables.push(Variable { nombre, guid, valor });
        }
        Ok(q)
    }

    pub fn tabla(&self, firma: &[u8; 4]) -> Option<&[u8]> {
        self.tablas.iter().find(|(f, _)| f == firma).map(|(_, d)| d.as_slice())
    }

    /// El contenido de una variable; `None` si no se pidió, no está o no se pudo
    /// leer.
    pub fn variable(&self, nombre: &str, guid: &GuidEfi) -> Option<&[u8]> {
        self.variables.iter().find(|v| v.nombre == nombre && v.guid == *guid).and_then(|v| match &v.valor {
            VariableEquipo::Datos(d) => Some(d.as_slice()),
            _ => None,
        })
    }
}
