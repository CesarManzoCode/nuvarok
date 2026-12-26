//! El archivo `bnx2x/*.fw`: el microcódigo de los cuatro procesadores, la lista
//! de órdenes que pone en marcha cada bloque del chip por fases y la tabla de
//! direcciones de su memoria interna (IRO). Las órdenes vienen del fabricante;
//! aquí solo se interpretan (formato cotejado en la hoja I-079).

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

/// La versión con la que casan las estructuras de este controlador.
const VERSION: [u8; 4] = [7, 13, 21, 0];
/// Lo más que se escribe o se descomprime de una vez.
const TROZO: usize = 0x8000;
const FASES: usize = 11;
const BLOQUES: usize = 34;

/// Lo que el intérprete necesita del chip.
pub trait Destino {
    fn leer(&mut self, registro: u32) -> u32;
    fn escribir(&mut self, registro: u32, valor: u32);
    /// Registros o memoria consecutivos que piden ir juntos (por DMAE cuando
    /// ya anda).
    fn escribir_bloque(&mut self, registro: u32, datos: &[u32]) -> Result<(), Fallo>;
}

#[derive(Clone, Copy)]
struct Orden {
    op: u8,
    registro: u32,
    dato: u32,
}

/// Un lugar de la memoria interna: base y pasos por cada índice.
#[derive(Clone, Copy, Default)]
pub struct Iro {
    pub base: u32,
    pub m1: u32,
    pub m2: u32,
    pub m3: u32,
    pub largo: u32,
}

impl Iro {
    pub fn en(&self, a: u32) -> u32 {
        self.base.wrapping_add(a.wrapping_mul(self.m1))
    }

    pub fn en2(&self, a: u32, b: u32) -> u32 {
        self.en(a).wrapping_add(b.wrapping_mul(self.m2))
    }
}

pub struct Microcodigo {
    archivo: Vec<u8>,
    ordenes: Vec<Orden>,
    desplazamientos: Vec<u16>,
    datos: Vec<u32>,
    iro: Vec<Iro>,
    /// Comienzo en el archivo de las tablas de interrupción y la memoria de
    /// programa de TSEM, USEM, CSEM y XSEM.
    tablas: [(usize, usize); 4],
}

/// A qué procesador (TSEM, USEM, CSEM, XSEM: el orden de `tablas`) va un
/// registro, y si es su programa o su tabla de interrupciones.
fn seccion(registro: u32) -> Option<(usize, bool)> {
    const TABLAS: [u32; 4] = [0x18_0400, 0x30_0400, 0x20_0400, 0x28_0400];
    const PROGRAMAS: [u32; 4] = [0x1c_0000, 0x34_0000, 0x24_0000, 0x2c_0000];
    if let Some(i) = TABLAS.iter().position(|b| (*b..=*b + 0x400).contains(&registro)) {
        return Some((i, false));
    }
    PROGRAMAS.iter().position(|b| (*b..=*b + 0x4_0000).contains(&registro)).map(|i| (i, true))
}

fn be32(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

impl Microcodigo {
    /// El nombre del archivo para cada generación: `e1`, `e1h` o `e2`.
    pub fn nombre(e1: bool, e1h: bool) -> &'static str {
        if e1 {
            "bnx2x/bnx2x-e1-7.13.21.0.fw"
        } else if e1h {
            "bnx2x/bnx2x-e1h-7.13.21.0.fw"
        } else {
            "bnx2x/bnx2x-e2-7.13.21.0.fw"
        }
    }

    pub fn leer(archivo: Vec<u8>) -> Result<Microcodigo, Fallo> {
        let mal = |que: &str| Fallo::protocolo(format!("microcódigo bnx2x: {}", que));
        // Trece secciones: largo y desplazamiento, en orden de red.
        let mut secciones = [(0usize, 0usize); 13];
        for (i, s) in secciones.iter_mut().enumerate() {
            let largo = be32(&archivo, i * 8) as usize;
            let desde = be32(&archivo, i * 8 + 4) as usize;
            if desde.checked_add(largo).is_none_or(|fin| fin > archivo.len()) || largo == 0 {
                return Err(mal("una sección se sale del archivo"));
            }
            *s = (desde, largo);
        }
        let parte = |i: usize| {
            let (desde, largo) = secciones[i];
            archivo.get(desde..desde + largo).unwrap_or(&[])
        };
        if parte(12).get(..4) != Some(&VERSION[..]) {
            return Err(mal("no es la versión 7.13.21.0"));
        }
        let ordenes: Vec<Orden> = parte(0)
            .chunks_exact(8)
            .map(|c| {
                let a = be32(c, 0);
                Orden { op: (a >> 24) as u8, registro: a & 0xff_ffff, dato: be32(c, 4) }
            })
            .collect();
        let desplazamientos: Vec<u16> =
            parte(1).chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        if desplazamientos.len() < BLOQUES * FASES * 2 {
            return Err(mal("faltan bloques en la tabla de fases"));
        }
        let datos: Vec<u32> = parte(2).chunks_exact(4).map(|c| be32(c, 0)).collect();
        let iro: Vec<Iro> = parte(11)
            .chunks_exact(12)
            .map(|c| {
                let (a, b) = (be32(c, 4), be32(c, 8));
                Iro { base: be32(c, 0), m1: a >> 16, m2: a & 0xffff, m3: b >> 16, largo: b & 0xffff }
            })
            .collect();
        let tablas = [
            (secciones[3].0, secciones[4].0),
            (secciones[5].0, secciones[6].0),
            (secciones[7].0, secciones[8].0),
            (secciones[9].0, secciones[10].0),
        ];
        Ok(Microcodigo { archivo, ordenes, desplazamientos, datos, iro, tablas })
    }

    pub fn iro(&self, i: usize) -> Iro {
        self.iro.get(i).copied().unwrap_or_default()
    }

    /// El comprimido que va a `registro`: a qué procesador pertenece y si es su
    /// tabla de interrupciones o su programa.
    fn comprimido(&self, registro: u32, desde: usize, largo: usize) -> Option<&[u8]> {
        let (procesador, programa) = seccion(registro)?;
        let (tabla_int, tabla_prog) = *self.tablas.get(procesador)?;
        let base = if programa { tabla_prog } else { tabla_int };
        let inicio = base.checked_add(desde.checked_mul(4)?)?;
        self.archivo.get(inicio..inicio.checked_add(largo)?)
    }

    fn descomprimir(&self, registro: u32, desde: usize, largo: usize) -> Result<Vec<u32>, Fallo> {
        let mal = |que: &str| Fallo::protocolo(format!("microcódigo bnx2x para {:#x}: {}", registro, que));
        let z = self.comprimido(registro, desde, largo).ok_or_else(|| mal("bloque fuera del archivo"))?;
        // Cabecera gzip: 10 bytes y, con la marca 0x8, un nombre terminado en 0.
        if z.get(..3) != Some(&[0x1f, 0x8b, 8][..]) {
            return Err(mal("no es gzip"));
        }
        let mut n = 10;
        if z.get(3).is_some_and(|b| b & 0x8 != 0) {
            while z.get(n).is_some_and(|b| *b != 0) {
                n += 1;
            }
            n += 1;
        }
        let mut salida = Vec::new();
        compresion::zlib::inflar(z.get(n..).ok_or_else(|| mal("cabecera cortada"))?, &mut salida, TROZO)
            .map_err(mal)?;
        Ok(salida.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }

    /// Ejecuta las órdenes de `bloque` en la fase `fase` sobre el chip, con las
    /// condiciones de `modos`.
    pub fn iniciar_bloque(&self, d: &mut dyn Destino, bloque: usize, fase: usize, modos: u32) -> Result<(), Fallo> {
        let i = (bloque * FASES + fase) * 2;
        let (Some(&desde), Some(&hasta)) = (self.desplazamientos.get(i), self.desplazamientos.get(i + 1)) else {
            return Ok(());
        };
        let mut n = usize::from(desde);
        while n < usize::from(hasta) {
            let Some(&o) = self.ordenes.get(n) else {
                return Err(Fallo::protocolo("microcódigo bnx2x: órdenes cortadas"));
            };
            n += 1;
            let cuantos = (o.dato >> 16) as usize;
            let desde_dato = (o.dato & 0xffff) as usize;
            let datos = || {
                self.datos
                    .get(desde_dato..desde_dato + cuantos)
                    .ok_or_else(|| Fallo::protocolo("microcódigo bnx2x: datos fuera de su sección"))
            };
            match o.op {
                1 => {
                    d.leer(o.registro);
                }
                2 => d.escribir(o.registro, o.dato),
                3 => {
                    for (k, v) in datos()?.iter().enumerate() {
                        d.escribir(o.registro + k as u32 * 4, *v);
                    }
                }
                // Ceros, con o sin bloque ancho.
                4 | 8 => rellenar(d, o.registro, o.dato as usize, &[0])?,
                5 => {
                    let palabras = self.descomprimir(o.registro, desde_dato, cuantos)?;
                    d.escribir_bloque(o.registro, &palabras)?;
                }
                // Un patrón de 64 bits repetido `cuantos` veces.
                6 => {
                    let patron = self
                        .datos
                        .get(desde_dato..desde_dato + 2)
                        .ok_or_else(|| Fallo::protocolo("microcódigo bnx2x: patrón fuera de su sección"))?;
                    rellenar(d, o.registro, cuantos * 2, patron)?;
                }
                7 => {
                    let v = datos()?;
                    d.escribir_bloque(o.registro, v)?;
                }
                // Saltar `registro` órdenes si no casa ninguno / todos.
                9 => {
                    if modos & o.dato == 0 {
                        n += o.registro as usize;
                    }
                }
                10 => {
                    if modos & o.dato != o.dato {
                        n += o.registro as usize;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Repite `patron` hasta `palabras` a partir de `registro`.
fn rellenar(d: &mut dyn Destino, registro: u32, palabras: usize, patron: &[u32]) -> Result<(), Fallo> {
    if palabras > 0x40_0000 || patron.is_empty() {
        return Err(Fallo::protocolo("microcódigo bnx2x: relleno sin medida"));
    }
    let tope = TROZO / 4;
    let bloque: Vec<u32> = patron.iter().copied().cycle().take(palabras.min(tope)).collect();
    let mut hecho = 0;
    while hecho < palabras {
        let n = (palabras - hecho).min(tope);
        d.escribir_bloque(registro + (hecho * 4) as u32, bloque.get(..n).unwrap_or(&bloque))?;
        hecho += n;
    }
    Ok(())
}
