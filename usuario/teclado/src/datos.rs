//! Los datos de `teclado.dat`, que arma `herramientas/convertir-teclados` y va
//! en el paquete de arranque: cada programa que lo necesita mapea la misma
//! memoria, de solo lectura, con `cargar`. Sin él quedan las tres distribuciones
//! propias. Aun siendo nuestro, todo se lee comprobando los largos.
//!
//! `NVTD`: un índice de partes (nombre, desplazamiento, largo) y las partes.
//! `distribuciones.nvt` (`NVT1`): teclas distintas (`hid`, banderas, niveles de
//! 3 bytes), cadenas de las teclas que escriben varios caracteres y, por
//! distribución, nombre, nombre en xkb, descripción, banderas, índices de sus
//! teclas y sus composiciones.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use biblioteca::entrada::ProgramaInicial;
use biblioteca::memoria::{TAMANO_PAGINA, mapear};
use comun::llamadas::mapeo;

/// El nombre del archivo en el paquete de arranque.
pub const ARCHIVO: &str = "teclado.dat";

static BASE: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static LARGO: AtomicUsize = AtomicUsize::new(0);

/// Mapea los datos, que llegan con los archivos del paquete de arranque. Sin
/// llamarla, o si falla, solo hay distribuciones propias.
pub fn cargar(programas: &[ProgramaInicial]) -> Result<(), String> {
    if !BASE.load(Ordering::Acquire).is_null() {
        return Ok(());
    }
    let p = programas.iter().find(|p| p.nombre.eq_ignore_ascii_case(ARCHIVO));
    let p = p.ok_or_else(|| String::from("teclado: falta «teclado.dat» en el paquete de arranque: solo quedan las distribuciones propias"))?;
    let fallo = |que: &str, e: comun::llamadas::Error| alloc::format!("teclado: {} «teclado.dat»: {}", que, e.nombre());
    let largo = p.memoria.tamano().map_err(|e| fallo("medir", e))?;
    let largo = usize::try_from(largo).unwrap_or(0).next_multiple_of(TAMANO_PAGINA);
    let base = mapear(&p.memoria, 0, largo, mapeo::LEER).map_err(|e| fallo("mapear", e))? as *mut u8;
    LARGO.store(largo, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);
    if todo().starts_with(b"NVTD") {
        Ok(())
    } else {
        Err(String::from("teclado: «teclado.dat» no tiene el formato esperado"))
    }
}

fn todo() -> &'static [u8] {
    let base = BASE.load(Ordering::Acquire);
    if base.is_null() {
        return &[];
    }
    // SEGURIDAD: `cargar` mapeó esos bytes de solo lectura y nunca se desmapean.
    unsafe { core::slice::from_raw_parts(base, LARGO.load(Ordering::Relaxed)) }
}

/// Una parte de los datos; vacía si no están.
pub fn parte(nombre: &str) -> &'static [u8] {
    buscar_parte(todo(), nombre).unwrap_or(&[])
}

fn buscar_parte(datos: &'static [u8], nombre: &str) -> Option<&'static [u8]> {
    let mut l = Lector(datos);
    if l.bytes(4)? != b"NVTD" {
        return None;
    }
    for _ in 0..l.u32()? {
        let suyo = l.corta()?;
        let (en, largo) = (l.u32()? as usize, l.u32()? as usize);
        if suyo == nombre {
            return datos.get(en..en.checked_add(largo)?);
        }
    }
    None
}

/// Un valor de un nivel: un carácter, o uno de los de abajo.
pub const MUERTA: u32 = 0x20_0000;
pub const FUNCION: u32 = 0x40_0000;
pub const CADENA: u32 = 0x80_0000;
pub const NIVEL3: u32 = FUNCION | 0x100;
pub const NIVEL5: u32 = FUNCION | 0x101;
pub const COMPONER_TECLA: u32 = FUNCION | 0x102;

/// Banderas de una tecla: el bloqueo de mayúsculas invierte esos niveles.
pub const CAPS_12: u8 = 1;
pub const CAPS_34: u8 = 2;
/// Banderas de una distribución.
pub const CON_ALTGR: u8 = 1;
pub const COMA_DECIMAL: u8 = 2;

pub const NIVELES: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Posicion {
    pub banderas: u8,
    pub cuantos: u8,
    pub niveles: [u32; NIVELES],
}

struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<usize> {
        let b = self.bytes(2)?;
        Some(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.bytes(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u24(&mut self) -> Option<u32> {
        let b = self.bytes(3)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], 0]))
    }

    fn corta(&mut self) -> Option<&'a str> {
        let n = self.u8()?;
        core::str::from_utf8(self.bytes(usize::from(n))?).ok()
    }
}

/// Lo que se sabe de una distribución sin cargarla.
#[derive(Clone, Copy, Debug)]
pub struct Ficha {
    pub nombre: &'static str,
    /// `disposicion(variante)` de xkeyboard-config; vacío si viene de CLDR.
    pub xkb: &'static str,
    pub descripcion: &'static str,
    pub banderas: u8,
    resto: &'static [u8],
}

struct Partes {
    teclas: Lector<'static>,
    n_teclas: usize,
    cadenas: Lector<'static>,
    n_cadenas: usize,
    fichas: Lector<'static>,
    n_fichas: usize,
}

fn partes() -> Option<Partes> {
    let mut l = Lector(parte("distribuciones.nvt"));
    if l.bytes(4)? != b"NVT1" {
        return None;
    }
    let n_teclas = l.u16()?;
    let teclas = Lector(l.0);
    for _ in 0..n_teclas {
        l.bytes(2)?;
        let n = usize::from(l.u8()?);
        l.bytes(n * 3)?;
    }
    let n_cadenas = l.u16()?;
    let cadenas = Lector(l.0);
    for _ in 0..n_cadenas {
        l.corta()?;
    }
    let n_fichas = l.u16()?;
    Some(Partes { teclas, n_teclas, cadenas, n_cadenas, fichas: l, n_fichas })
}

fn ficha_en(l: &mut Lector<'static>) -> Option<Ficha> {
    let n = l.u16()?;
    let mut e = Lector(l.bytes(n)?);
    let (nombre, xkb, descripcion) = (e.corta()?, e.corta()?, e.corta()?);
    Some(Ficha { nombre, xkb, descripcion, banderas: e.u8()?, resto: e.0 })
}

/// Todas las distribuciones de los datos.
pub fn fichas() -> impl Iterator<Item = Ficha> {
    let p = partes();
    let n = p.as_ref().map_or(0, |p| p.n_fichas);
    let mut l = p.map_or(Lector(&[]), |p| p.fichas);
    (0..n).map_while(move |_| ficha_en(&mut l))
}

pub fn ficha(nombre: &str) -> Option<Ficha> {
    fichas().find(|f| f.nombre == nombre)
}

/// Una distribución cargada.
#[derive(Debug)]
pub struct Tabla {
    teclas: Vec<(u8, Posicion)>,
    pub banderas: u8,
    /// Viene de CLDR (no tiene nombre en xkeyboard-config).
    pub cldr: bool,
    /// Composiciones propias: primera, segunda, resultado.
    pub componer: Vec<(u32, u32, u32)>,
}

impl Tabla {
    pub fn cargar(nombre: &str) -> Option<Tabla> {
        let f = ficha(nombre)?;
        let p = partes()?;
        let mut t = p.teclas;
        let mut desde = Vec::with_capacity(p.n_teclas);
        for _ in 0..p.n_teclas {
            desde.push(t.0);
            t.bytes(2)?;
            let n = usize::from(t.u8()?);
            t.bytes(n * 3)?;
        }
        let mut e = Lector(f.resto);
        let n = usize::from(e.u8()?);
        let mut teclas = Vec::with_capacity(n);
        for _ in 0..n {
            let mut r = Lector(desde.get(e.u16()?)?);
            let (hid, banderas, cuantos) = (r.u8()?, r.u8()?, r.u8()?);
            let mut niveles = [0; NIVELES];
            for i in 0..usize::from(cuantos) {
                let v = r.u24()?;
                if let Some(x) = niveles.get_mut(i) {
                    *x = v;
                }
            }
            teclas.push((hid, Posicion { banderas, cuantos: cuantos.min(NIVELES as u8), niveles }));
        }
        let n = e.u16()?;
        let mut componer = Vec::with_capacity(n);
        for _ in 0..n {
            componer.push((e.u24()?, e.u24()?, e.u24()?));
        }
        Some(Tabla { teclas, banderas: f.banderas, cldr: f.xkb.is_empty(), componer })
    }

    pub fn posicion(&self, codigo: u16) -> Option<Posicion> {
        self.teclas.iter().find(|t| u16::from(t.0) == codigo).map(|t| t.1)
    }

    pub fn teclas(&self) -> impl Iterator<Item = (u16, Posicion)> {
        self.teclas.iter().map(|t| (u16::from(t.0), t.1))
    }
}

/// El texto de una tecla que escribe varios caracteres.
pub fn cadena(indice: u32) -> Option<&'static str> {
    let p = partes()?;
    let indice = indice as usize;
    if indice >= p.n_cadenas {
        return None;
    }
    let mut l = p.cadenas;
    for _ in 0..indice {
        l.corta()?;
    }
    l.corta()
}

/// Lo que dice la tabla de composición de una secuencia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Composicion {
    Da(char),
    /// Es el principio de alguna: hay que esperar la siguiente.
    Sigue,
    Nada,
}

/// La secuencia `i` de `componer.nvc`: sus teclas (7 como mucho) y lo que da.
fn regla(componer: &[u8], i: usize) -> Option<([u32; 7], usize, u32)> {
    let cuantas = u32::from_le_bytes(componer.get(4..8)?.try_into().ok()?) as usize;
    if i >= cuantas {
        return None;
    }
    let en = 8 + i * 4;
    let desde = u32::from_le_bytes(componer.get(en..en + 4)?.try_into().ok()?) as usize;
    let mut l = Lector(componer.get(8 + cuantas * 4 + desde..)?);
    let n = usize::from(l.u8()?).min(7);
    let mut teclas = [0; 7];
    for x in teclas.iter_mut().take(n) {
        *x = l.u24()?;
    }
    Some((teclas, n, l.u24()?))
}

pub fn componer(secuencia: &[u32]) -> Composicion {
    let datos = parte("componer.nvc");
    let cuantas = datos.get(4..8).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes) as usize;
    // Están ordenadas: la primera que no es menor es la igual o una que la alarga.
    let (mut a, mut b) = (0, cuantas);
    while a < b {
        let m = a + (b - a) / 2;
        match regla(datos, m) {
            Some((t, n, _)) if t[..n] < *secuencia => a = m + 1,
            _ => b = m,
        }
    }
    match regla(datos, a) {
        Some((t, n, r)) if t[..n] == *secuencia => char::from_u32(r).map_or(Composicion::Nada, Composicion::Da),
        Some((t, n, _)) if t[..n].starts_with(secuencia) => Composicion::Sigue,
        _ => Composicion::Nada,
    }
}
