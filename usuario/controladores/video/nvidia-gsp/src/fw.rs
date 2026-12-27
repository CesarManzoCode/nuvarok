//! Lectura de los archivos de firmware: siempre con límites comprobados.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::chip::VERSION;

fn fuera(que: &str, desde: usize, largo: usize, total: usize) -> Fallo {
    Fallo::protocolo(format!("{}: se piden {:#x} bytes en {:#x} y solo hay {:#x}", que, largo, desde, total))
}

pub fn trozo<'a>(d: &'a [u8], desde: usize, largo: usize, que: &str) -> Result<&'a [u8], Fallo> {
    desde.checked_add(largo).and_then(|fin| d.get(desde..fin)).ok_or_else(|| fuera(que, desde, largo, d.len()))
}

pub fn n16(d: &[u8], o: usize) -> Result<u16, Fallo> {
    let b = trozo(d, o, 2, "un número de 16 bits")?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub fn n32(d: &[u8], o: usize) -> Result<u32, Fallo> {
    let b = trozo(d, o, 4, "un número de 32 bits")?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Un desplazamiento o un largo de 32 bits.
pub fn nt(d: &[u8], o: usize) -> Result<usize, Fallo> {
    Ok(n32(d, o)? as usize)
}

pub fn n64(d: &[u8], o: usize) -> Result<u64, Fallo> {
    Ok(u64::from(n32(d, o)?) | u64::from(n32(d, mas(o, 4)?)?) << 32)
}

pub fn mas(a: usize, b: usize) -> Result<usize, Fallo> {
    a.checked_add(b).ok_or_else(|| Fallo::protocolo(format!("un desplazamiento se desborda: {:#x} + {:#x}", a, b)))
}

pub fn poner(d: &mut [u8], o: usize, datos: &[u8]) -> Result<(), Fallo> {
    let total = d.len();
    let destino = o
        .checked_add(datos.len())
        .and_then(|fin| d.get_mut(o..fin))
        .ok_or_else(|| fuera("escribir en una imagen", o, datos.len(), total))?;
    destino.copy_from_slice(datos);
    Ok(())
}

pub fn poner32(d: &mut [u8], o: usize, v: u32) -> Result<(), Fallo> {
    poner(d, o, &v.to_le_bytes())
}

/// Una sección de un ELF de 32 o de 64 bits, por su nombre.
pub fn seccion<'a>(elf: &'a [u8], nombre: &str) -> Result<&'a [u8], Fallo> {
    let marca = trozo(elf, 0, 6, "la cabecera ELF")?;
    if marca[..4] != *b"\x7fELF" || marca[5] != 1 {
        return Err(Fallo::protocolo("el archivo no es un ELF de extremo menor"));
    }
    let de_64 = match marca[4] {
        1 => false,
        2 => true,
        otra => return Err(Fallo::protocolo(format!("clase ELF {} desconocida", otra))),
    };
    let ancho = |o: usize| -> Result<usize, Fallo> {
        if !de_64 {
            return nt(elf, o);
        }
        usize::try_from(n64(elf, o)?).map_err(|_| Fallo::protocolo("un desplazamiento ELF no cabe"))
    };
    let (tabla, paso, cuantas, textos) = if de_64 {
        (ancho(0x28)?, usize::from(n16(elf, 0x3a)?), usize::from(n16(elf, 0x3c)?), usize::from(n16(elf, 0x3e)?))
    } else {
        (ancho(0x20)?, usize::from(n16(elf, 0x2e)?), usize::from(n16(elf, 0x30)?), usize::from(n16(elf, 0x32)?))
    };
    // En la entrada de cada sección: dónde empieza y cuánto mide.
    let (en_archivo, en_largo) = if de_64 { (0x18, 0x20) } else { (0x10, 0x14) };
    let entrada = |n: usize| mas(tabla, n.saturating_mul(paso));
    let contenido = |n: usize| -> Result<&'a [u8], Fallo> {
        let e = entrada(n)?;
        trozo(elf, ancho(mas(e, en_archivo)?)?, ancho(mas(e, en_largo)?)?, "una sección ELF")
    };
    let nombres = contenido(textos)?;
    for n in 0..cuantas {
        let texto = nombres.get(nt(elf, entrada(n)?)?..).unwrap_or(&[]);
        let fin = texto.iter().position(|b| *b == 0).unwrap_or(texto.len());
        if &texto[..fin] == nombre.as_bytes() {
            return contenido(n);
        }
    }
    Err(Fallo::protocolo(format!("el ELF no trae la sección «{}»", nombre)))
}

/// Comprueba que el firmware del GSP sea de la versión cuyas estructuras se conocen.
pub fn comprobar_version(elf: &[u8]) -> Result<(), Fallo> {
    let dato = seccion(elf, ".fwversion")?;
    let fin = dato.iter().position(|b| *b == 0).unwrap_or(dato.len());
    let version = String::from_utf8_lossy(&dato[..fin]);
    if version != VERSION {
        return Err(Fallo::no_soportado(&format!(
            "el firmware del GSP es «{}» y este módulo solo conoce las estructuras de {}",
            version, VERSION
        )));
    }
    Ok(())
}

/// Un archivo con la cabecera común de NVIDIA: la cabecera propia y los datos.
pub struct Paquete<'a> {
    pub todo: &'a [u8],
    pub cabecera: usize,
    pub datos: &'a [u8],
}

impl<'a> Paquete<'a> {
    pub fn leer(todo: &'a [u8]) -> Result<Paquete<'a>, Fallo> {
        let magia = n32(todo, 0)?;
        if magia != 0x10de {
            return Err(Fallo::protocolo(format!("la cabecera del firmware empieza con {:#x} y no con 0x10de", magia)));
        }
        let cabecera = nt(todo, 12)?;
        let datos = trozo(todo, nt(todo, 16)?, nt(todo, 20)?, "los datos del firmware")?;
        Ok(Paquete { todo, cabecera, datos })
    }
}

/// El cargador del GSP (RISC-V) y dónde está cada parte suya.
pub struct Cargador {
    pub imagen: Vec<u8>,
    pub codigo: u32,
    pub datos: u32,
    pub manifiesto: u32,
    pub version: u32,
}

impl Cargador {
    pub fn leer(archivo: &[u8]) -> Result<Cargador, Fallo> {
        let p = Paquete::leer(archivo)?;
        let en = |o: usize| n32(p.todo, mas(p.cabecera, o)?);
        Ok(Cargador { imagen: p.datos.to_vec(), codigo: en(0x30)?, datos: en(0x28)?, manifiesto: en(0x20)?, version: en(0x1c)? })
    }
}

/// Dónde va cada parte de un programa de Falcon, en su imagen y en el Falcon.
#[derive(Clone, Copy, Debug, Default)]
pub struct Parte {
    pub imagen: usize,
    pub destino: u32,
    pub largo: usize,
}

/// Un programa seguro de Falcon listo para cargarse.
pub struct Programa {
    pub nombre: &'static str,
    pub imagen: Vec<u8>,
    /// Código sin firma: solo en los Falcon de antes de GA102.
    pub libre: Parte,
    pub seguro: Parte,
    pub datos: Parte,
    pub arranque: u32,
    /// Lugar de la firma dentro de los datos, y con qué clave se comprueba.
    pub firma_en_datos: u32,
    pub motor: u32,
    pub ucodigo: u32,
    /// Cargador genérico que trae el programa por DMA (FWSEC de Turing).
    pub cargador: Option<Vec<u8>>,
}

/// Un booter o un limpiador: el formato seguro, versión 2. `elegir` da, entre
/// `cuantas` firmas, cuál acepta este chip.
pub fn programa_hs(
    archivo: &[u8],
    nombre: &'static str,
    nuevo: bool,
    elegir: impl FnOnce(u32, u32, u32, usize) -> Result<usize, Fallo>,
) -> Result<Programa, Fallo> {
    let p = Paquete::leer(archivo)?;
    let c = |n: usize| nt(p.todo, mas(p.cabecera, n * 4)?);
    let (firmas, firmas_largo) = (c(0)?, c(1)?);
    let lugar = nt(p.todo, c(2)?)?;
    let primera = nt(p.todo, c(3)?)?;
    let cuantas = nt(p.todo, c(6)?)?;
    if cuantas == 0 || firmas_largo == 0 || firmas_largo % cuantas != 0 {
        return Err(Fallo::protocolo(format!("{}: {} firmas en {:#x} bytes", nombre, cuantas, firmas_largo)));
    }
    let cada = firmas_largo / cuantas;
    let (motor, ucodigo, elegida) = if nuevo {
        let meta = c(4)?;
        if c(5)? < 12 {
            return Err(Fallo::protocolo(format!("{}: falta con qué clave se comprueba la firma", nombre)));
        }
        let (fusible, motor, ucodigo) = (n32(p.todo, meta)?, n32(p.todo, mas(meta, 4)?)?, n32(p.todo, mas(meta, 8)?)?);
        (motor, ucodigo, elegir(fusible, motor, ucodigo, cuantas)?)
    } else {
        (0, 0, 0)
    };
    if elegida >= cuantas {
        return Err(Fallo::protocolo(format!("{}: se pide la firma {} de {}", nombre, elegida, cuantas)));
    }
    let firma = trozo(p.todo, mas(mas(firmas, primera)?, elegida * cada)?, cada, "la firma")?;
    let mut imagen = p.datos.to_vec();
    poner(&mut imagen, lugar, firma)?;

    let carga = c(7)?;
    let l = |n: usize| nt(p.todo, mas(carga, n * 4)?);
    let (codigo, codigo_largo, datos, datos_largo) = (l(0)?, l(1)?, l(2)?, l(3)?);
    if l(4)? == 0 {
        return Err(Fallo::protocolo(format!("{}: no trae ninguna aplicación segura", nombre)));
    }
    let (app, app_largo) = (l(5)?, l(6)?);
    let parte = |imagen: usize, destino: usize, largo: usize| Parte { imagen, destino: destino as u32, largo };
    let (libre, seguro, arranque) = if nuevo {
        (Parte::default(), parte(app, 0, app_largo), app as u32)
    } else {
        (parte(0, codigo, codigo_largo), parte(codigo_largo, app, app_largo), codigo as u32)
    };
    let firma_en_datos = if nuevo { lugar.checked_sub(datos).ok_or_else(|| Fallo::protocolo("la firma cae antes de los datos"))? as u32 } else { 0 };
    let datos = parte(datos, 0, datos_largo);
    for q in [libre, seguro, datos] {
        trozo(&imagen, q.imagen, q.largo, nombre)?;
    }
    Ok(Programa { nombre, imagen, libre, seguro, datos, arranque, firma_en_datos, motor, ucodigo, cargador: None })
}
