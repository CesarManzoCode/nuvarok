//! Archivos de microcódigo de AMD: cabecera común y las piezas que el PSP
//! carga por separado.

use crate::interfaz::{Falla, Microcodigo, R};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Número con que el PSP conoce cada pieza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Pieza {
    Me = 1,
    Pfp = 2,
    Ce = 3,
    Mec = 4,
    /// Tabla de saltos del MEC, que va aparte del código.
    MecSaltos = 5,
    Rlc = 8,
    Sdma0 = 9,
    RlcListaGpm = 20,
    RlcListaSrm = 21,
    RlcListaControl = 22,
    Dmcub = 51,
}

/// El tamaño de página con que el núcleo redondea las memorias que entrega.
const PAGINA: usize = 4096;

pub struct Trozo<'a> {
    pub pieza: Pieza,
    pub datos: &'a [u8],
}

pub(crate) struct Archivo<'a> {
    nombre: &'a str,
    datos: &'a [u8],
}

impl<'a> Archivo<'a> {
    pub(crate) fn abrir(todos: &'a [Microcodigo], nombre: &str) -> R<Archivo<'a>> {
        let m = todos
            .iter()
            .find(|m| m.nombre == nombre)
            .ok_or_else(|| Falla::nueva(format!("microcódigo: falta «{nombre}» en el paquete de arranque")))?;
        let a = Archivo { nombre: &m.nombre, datos: &m.datos };
        let dicho = a.palabra(0)? as usize;
        // El núcleo entrega cada archivo en páginas enteras: lo que sobra
        // después de lo que la cabecera dice medir es menos de una página de ceros.
        let sobra = m.datos.get(dicho..).filter(|s| s.len() < PAGINA && s.iter().all(|&b| b == 0));
        if sobra.is_none() {
            return Err(Falla::nueva(format!("microcódigo «{nombre}»: dice medir {dicho} bytes y su memoria es de {}", m.datos.len())));
        }
        Ok(Archivo { nombre: &m.nombre, datos: &m.datos[..dicho] })
    }

    pub(crate) fn palabra(&self, desde: usize) -> R<u32> {
        let b = self.tramo(desde, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn tramo(&self, desde: usize, largo: usize) -> R<&'a [u8]> {
        desde.checked_add(largo).and_then(|f| self.datos.get(desde..f)).filter(|t| !t.is_empty()).ok_or_else(|| {
            Falla::nueva(format!(
                "microcódigo «{}»: el tramo {desde:#x} (+{largo:#x}) no cabe en {:#x} bytes",
                self.nombre,
                self.datos.len()
            ))
        })
    }

    pub(crate) fn version(&self) -> R<u32> {
        self.palabra(16)
    }

    /// Desplazamiento y largo del código, según la cabecera común.
    pub(crate) fn codigo(&self) -> R<(usize, usize)> {
        Ok((self.palabra(24)? as usize, self.palabra(20)? as usize))
    }

    pub(crate) fn entero(&self) -> R<&'a [u8]> {
        let (desde, largo) = self.codigo()?;
        self.tramo(desde, largo)
    }

    /// Un tramo cuyo largo y desplazamiento están en la cabecera, en `campo`.
    pub(crate) fn lista(&self, campo: usize) -> R<&'a [u8]> {
        self.tramo(self.palabra(campo + 4)? as usize, self.palabra(campo)? as usize)
    }
}

/// El sistema de confianza del PSP (ASD).
pub fn asd(todos: &[Microcodigo]) -> R<&[u8]> {
    Archivo::abrir(todos, "asd")?.entero()
}

fn entero<'a>(todos: &'a [Microcodigo], pieza: Pieza, nombre: &str) -> R<Trozo<'a>> {
    Ok(Trozo { pieza, datos: Archivo::abrir(todos, nombre)?.entero()? })
}

/// La única pieza del motor de copias.
pub fn copias(todos: &[Microcodigo]) -> R<Vec<Trozo<'_>>> {
    Ok(Vec::from([entero(todos, Pieza::Sdma0, "sdma")?]))
}

/// Las dos piezas del procesador de cómputo.
pub fn computo(todos: &[Microcodigo]) -> R<Vec<Trozo<'_>>> {
    let mec = Archivo::abrir(todos, "mec")?;
    let (desde, largo) = mec.codigo()?;
    let (saltos, saltos_largo) = (mec.palabra(36)? as usize * 4, mec.palabra(40)? as usize * 4);
    let sin_saltos = largo
        .checked_sub(saltos_largo)
        .ok_or_else(|| Falla::nueva(format!("microcódigo «mec»: tabla de saltos de {saltos_largo:#x} bytes en {largo:#x}")))?;
    Ok(Vec::from([
        Trozo { pieza: Pieza::Mec, datos: mec.tramo(desde, sin_saltos)? },
        Trozo { pieza: Pieza::MecSaltos, datos: mec.tramo(desde + saltos, saltos_largo)? },
    ]))
}

/// Piezas del motor gráfico, en el orden en que se cargan: el RLC al final,
/// detrás de sus listas.
pub fn graficos(todos: &[Microcodigo]) -> R<Vec<Trozo<'_>>> {
    let mut v = Vec::from([
        entero(todos, Pieza::Ce, "ce")?,
        entero(todos, Pieza::Pfp, "pfp")?,
        entero(todos, Pieza::Me, "me")?,
    ]);

    v.extend(computo(todos)?);

    let rlc = Archivo::abrir(todos, "rlc")?;
    let (mayor, menor) = (rlc.palabra(8)? & 0xffff, rlc.palabra(8)? >> 16);
    if (mayor, menor) != (2, 1) {
        return Err(Falla::nueva(format!("microcódigo «rlc»: cabecera {mayor}.{menor}; las listas de guardado van en la 2.1")));
    }
    v.push(Trozo { pieza: Pieza::RlcListaControl, datos: rlc.lista(116)? });
    v.push(Trozo { pieza: Pieza::RlcListaGpm, datos: rlc.lista(132)? });
    v.push(Trozo { pieza: Pieza::RlcListaSrm, datos: rlc.lista(148)? });
    v.push(Trozo { pieza: Pieza::Rlc, datos: rlc.entero()? });
    Ok(v)
}

/// El microprocesador de la pantalla.
pub fn dmcub(todos: &[Microcodigo]) -> R<Vec<Trozo<'_>>> {
    let a = Archivo::abrir(todos, "dmcub")?;
    let datos = a.tramo(a.palabra(24)? as usize, a.palabra(32)? as usize)?;
    Ok(Vec::from([Trozo { pieza: Pieza::Dmcub, datos }]))
}

pub fn versiones(todos: &[Microcodigo]) -> String {
    let mut s = String::from("microcódigo:");
    for m in todos {
        let v = Archivo { nombre: &m.nombre, datos: &m.datos }.version().unwrap_or(0);
        s += &format!(" {} {v:#x}", m.nombre);
    }
    s
}
