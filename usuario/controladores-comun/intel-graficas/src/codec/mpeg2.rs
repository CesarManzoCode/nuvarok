//! MPEG-2 (perfil principal, cuadros completos) en MFX: las cabeceras hasta el
//! primer macrobloque de cada porción y las dos anclas (cuadros I o P) que
//! hacen de referencia.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::video::codec::Decodificar;

use super::almacen::Almacen;
use super::bits::{Bits, mal, nales};
use super::lote::Lote;
use super::mfx::{self, ZIGZAG, mfx};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::memoria::Bufer;

/// La matriz intra por omisión de ISO 13818-2, en filas; la inter es toda 16.
#[rustfmt::skip]
const INTRA: [u8; 64] = [
     8, 16, 19, 22, 26, 27, 29, 34,
    16, 16, 22, 24, 27, 29, 34, 37,
    19, 22, 26, 27, 29, 34, 34, 38,
    22, 22, 26, 27, 29, 34, 37, 40,
    22, 26, 27, 29, 32, 35, 40, 48,
    26, 27, 29, 32, 35, 40, 48, 58,
    26, 27, 29, 34, 38, 46, 56, 69,
    27, 29, 35, 38, 46, 56, 69, 83,
];

/// Los códigos de `macroblock_address_increment` (tabla B-1): (código, bits).
/// El sitio es el incremento menos 1; detrás van el escape y el relleno.
#[rustfmt::skip]
const INCREMENTOS: [(u32, u32); 35] = [
    (0x1, 1), (0x3, 3), (0x2, 3), (0x3, 4), (0x2, 4), (0x3, 5), (0x2, 5),
    (0x7, 7), (0x6, 7), (0xb, 8), (0xa, 8), (0x9, 8), (0x8, 8), (0x7, 8),
    (0x6, 8), (0x17, 10), (0x16, 10), (0x15, 10), (0x14, 10), (0x13, 10),
    (0x12, 10), (0x23, 11), (0x22, 11), (0x21, 11), (0x20, 11), (0x1f, 11),
    (0x1e, 11), (0x1d, 11), (0x1c, 11), (0x1b, 11), (0x1a, 11), (0x19, 11),
    (0x18, 11), (0x8, 11), (0xf, 11),
];
const ESCAPE: usize = 33;
const RELLENO: usize = 34;

const I: u32 = 1;
const P: u32 = 2;
const B: u32 = 3;

#[derive(Clone, Copy)]
struct Secuencia {
    ancho: u32,
    alto: u32,
    progresiva: bool,
}

/// La cabecera de la imagen y su extensión.
#[derive(Clone, Copy, Default)]
struct Imagen {
    tipo: u32,
    /// Los cuatro `f_code`: [0][0], [0][1], [1][0], [1][1].
    codigos: [u32; 4],
    precision_dc: u32,
    estructura: u32,
    arriba_primero: bool,
    solo_cuadro: bool,
    ocultar_con_vectores: bool,
    escala_no_lineal: bool,
    vlc_intra: bool,
    barrido_alterno: bool,
}

struct Porcion {
    /// Dónde empieza su código de inicio y cuántos bytes tiene.
    desde: usize,
    largo: usize,
    /// Los bits desde el código de inicio hasta el primer macrobloque.
    bits: u32,
    x: u32,
    y: u32,
    cuantizador: u32,
}

pub(crate) struct Mpeg2 {
    secuencia: Option<Secuencia>,
    matrices: [[u8; 64]; 2],
    /// Los dos últimos cuadros I o P: el más viejo y el más nuevo.
    anclas: [Option<u32>; 2],
    almacen: Option<Almacen<()>>,
    fila: Option<Bufer>,
}

fn matriz(b: &mut Bits<'_>, destino: &mut [u8; 64]) -> Result<bool, Fallo> {
    if !b.si()? {
        return Ok(false);
    }
    for &sitio in &ZIGZAG {
        destino[usize::from(sitio)] = b.u(8)? as u8;
    }
    Ok(true)
}

/// El número de columna de la porción: su primer `macroblock_address_increment`.
fn columna(b: &mut Bits<'_>) -> Result<u32, Fallo> {
    let mut columna = 0;
    loop {
        let (mut codigo, mut largo) = (0, 0);
        let cual = loop {
            codigo = codigo << 1 | b.u1()?;
            largo += 1;
            if let Some(n) = INCREMENTOS.iter().position(|&c| c == (codigo, largo)) {
                break n;
            }
            if largo >= 11 {
                return Err(mal("un incremento de dirección de macrobloque que no existe"));
            }
        };
        match cual {
            ESCAPE => columna += 33,
            RELLENO => {}
            n => return Ok(columna + n as u32),
        }
        if columna > 4096 {
            return Err(mal("un incremento de dirección de macrobloque sin fin"));
        }
    }
}

impl Mpeg2 {
    pub fn nuevo() -> Mpeg2 {
        Mpeg2 { secuencia: None, matrices: [INTRA, [16; 64]], anclas: [None; 2], almacen: None, fila: None }
    }

    fn leer(&mut self, datos: &[u8]) -> Result<(Imagen, Vec<Porcion>), Fallo> {
        let mut imagen: Option<Imagen> = None;
        let mut extendida = false;
        let mut porciones: Vec<Porcion> = Vec::new();
        let mut unidades = nales(datos).peekable();
        while let Some((desde, unidad)) = unidades.next() {
            let Some(&codigo) = unidad.first() else {
                continue;
            };
            let mut b = Bits::nuevo(unidad);
            b.saltar(8)?;
            match codigo {
                0xb3 => {
                    let ancho = b.u(12)?;
                    let alto = b.u(12)?;
                    b.saltar(4 + 4 + 18 + 1 + 10 + 1)?;
                    self.matrices = [INTRA, [16; 64]];
                    matriz(&mut b, &mut self.matrices[0])?;
                    matriz(&mut b, &mut self.matrices[1])?;
                    // Las extensiones de tamaño llegan en la siguiente unidad.
                    self.secuencia = Some(Secuencia { ancho, alto, progresiva: true });
                }
                0xb5 => match b.u(4)? {
                    1 => {
                        b.saltar(8)?;
                        let progresiva = b.si()?;
                        if b.u(2)? != 1 {
                            return Err(Fallo::no_soportado("MPEG-2 4:2:2 o 4:4:4"));
                        }
                        let ancho = b.u(2)? << 12;
                        let alto = b.u(2)? << 12;
                        if let Some(s) = self.secuencia.as_mut() {
                            s.ancho = s.ancho & 0xfff | ancho;
                            s.alto = s.alto & 0xfff | alto;
                            s.progresiva = progresiva;
                        }
                    }
                    3 => {
                        matriz(&mut b, &mut self.matrices[0])?;
                        matriz(&mut b, &mut self.matrices[1])?;
                    }
                    8 => {
                        let Some(i) = imagen.as_mut() else {
                            return Err(mal("una extensión de imagen sin imagen"));
                        };
                        for c in &mut i.codigos {
                            *c = b.u(4)?;
                        }
                        i.precision_dc = b.u(2)?;
                        i.estructura = b.u(2)?;
                        i.arriba_primero = b.si()?;
                        i.solo_cuadro = b.si()?;
                        i.ocultar_con_vectores = b.si()?;
                        i.escala_no_lineal = b.si()?;
                        i.vlc_intra = b.si()?;
                        i.barrido_alterno = b.si()?;
                        extendida = true;
                    }
                    _ => {}
                },
                0x00 => {
                    if imagen.is_some() {
                        return Err(Fallo::no_soportado("más de una imagen MPEG-2 en una petición"));
                    }
                    b.saltar(10)?;
                    imagen = Some(Imagen { tipo: b.u(3)?, ..Imagen::default() });
                }
                0x01..=0xaf => {
                    let cuantizador = b.u(5)?;
                    if b.si()? {
                        b.saltar(8)?;
                        while b.si()? {
                            b.saltar(8)?;
                        }
                    }
                    let bits = 24 + b.leidos();
                    let x = columna(&mut b)?;
                    let inicio = desde - 3;
                    let fin = unidades.peek().map_or(datos.len(), |&(o, _)| o - 3);
                    porciones.push(Porcion { desde: inicio, largo: fin - inicio, bits, x, y: u32::from(codigo) - 1, cuantizador });
                }
                _ => {}
            }
        }
        let imagen = imagen.ok_or_else(|| mal("no trae la cabecera de la imagen"))?;
        if !extendida {
            return Err(Fallo::no_soportado("MPEG-1 (sin extensión de imagen)"));
        }
        if porciones.is_empty() {
            return Err(mal("la imagen no trae porciones"));
        }
        Ok((imagen, porciones))
    }
}

impl Lector for Mpeg2 {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        let (i, porciones) = self.leer(d.datos)?;
        let s = self.secuencia.ok_or_else(|| mal("falta la cabecera de secuencia: hay que empezar en ella"))?;
        if i.estructura != 3 {
            return Err(Fallo::no_soportado("MPEG-2 por campos (field pictures)"));
        }
        if !matches!(i.tipo, I | P | B) {
            return Err(mal(&format!("una imagen de tipo {}", i.tipo)));
        }
        if s.ancho == 0 || s.alto == 0 || s.ancho > 2048 || s.alto > 2048 {
            return Err(Fallo::no_soportado(&format!("MPEG-2 de {}×{}", s.ancho, s.alto)));
        }
        let ancho_mbs = s.ancho.div_ceil(16);
        let alto_mbs = if s.progresiva { s.alto.div_ceil(16) } else { 2 * s.alto.div_ceil(32) };
        let forma = Forma { ancho: ancho_mbs * 16, alto: alto_mbs * 16, bytes: 1 };

        let almacen = self.almacen.get_or_insert_with(Almacen::nuevo);
        if almacen.forma() != forma {
            self.anclas = [None; 2];
        }
        almacen.cambiar_forma(mesa, forma);
        almacen.podar(mesa, d.destino, d.referencias);
        for a in &mut self.anclas {
            *a = a.filter(|&b| b != d.destino && almacen.cuadros.contains_key(&b));
        }
        // Delante y detrás, en el orden en que las quiere el hardware.
        let [vieja, nueva] = self.anclas;
        let referencias = match i.tipo {
            I => [None, None],
            P => [nueva, nueva],
            _ => [vieja, nueva],
        };
        if i.tipo != I && referencias.contains(&None) {
            return Err(mal("faltan los cuadros de referencia: hay que empezar en un cuadro I"));
        }
        let [delante, detras] = referencias.map(|r| r.and_then(|b| almacen.cuadros.get(&b)).map_or(0, |c| c.superficie.ggtt));
        let va = almacen.tomar(mesa, d.destino, 0)?.superficie.ggtt;
        let fila = mesa.asegurar(&mut self.fila, u64::from(ancho_mbs) * 128)?;

        mfx::despertar_pozo(l, mesa.chip, true);
        mfx::modo(l, mfx::MPEG2, true, false);
        mfx::superficie(l, &forma, 4, true, 0);
        let mut direcciones = mfx::Direcciones { antes_del_filtro: va, ..Default::default() };
        direcciones.referencias[0] = delante;
        direcciones.referencias[1] = detras;
        mfx::buferes(l, mesa.chip, &direcciones);
        mfx::buferes_de_analisis(l, fila, 0);

        let [c00, c01, c10, c11] = i.codigos;
        let o = l.orden(mfx(3, 0, 0), 13);
        o[1] = c11 << 28
            | c10 << 24
            | c01 << 20
            | c00 << 16
            | i.precision_dc << 14
            | i.estructura << 12
            | u32::from(i.arriba_primero) << 11
            | u32::from(i.solo_cuadro) << 10
            | u32::from(i.ocultar_con_vectores) << 9
            | u32::from(i.escala_no_lineal) << 8
            | u32::from(i.vlc_intra) << 7
            | u32::from(i.barrido_alterno) << 6;
        o[2] = i.tipo << 9;
        // Sin ocultación de porciones perdidas.
        o[3] = 1 << 31 | (alto_mbs - 1) << 16 | (ancho_mbs - 1);
        mfx::matriz(l, 0, &self.matrices[0]);
        mfx::matriz(l, 1, &self.matrices[1]);
        mfx::flujo(l, flujo);

        let total = ancho_mbs * alto_mbs;
        for (n, p) in porciones.iter().enumerate() {
            let siguiente = porciones.get(n + 1);
            let (sx, sy) = siguiente.map_or((0, alto_mbs), |s| (s.x, s.y));
            let (aqui, despues) = (p.y * ancho_mbs + p.x, sy * ancho_mbs + sx);
            if p.x >= ancho_mbs || despues <= aqui || despues > total {
                return Err(mal("las porciones no van en orden dentro de la imagen"));
            }
            let salto = (p.bits >> 3) as usize;
            let largo = p.largo.checked_sub(salto).ok_or_else(|| mal("una porción sin macrobloques"))?;
            let ultima = u32::from(siguiente.is_none());
            let o = l.orden(mfx(3, 1, 8), 5);
            o[1] = largo as u32;
            o[2] = (p.desde + salto) as u32;
            o[3] = p.x << 24 | p.y << 16 | (despues - aqui) << 8 | ultima << 5 | ultima << 3 | (p.bits & 7);
            o[4] = p.cuantizador << 24 | sy << 8 | sx;
        }

        if i.tipo != B {
            self.anclas = [nueva, Some(d.destino)];
        }
        Ok(Salida { va, forma, ancho: s.ancho, alto: s.alto })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        if let Some(mut a) = self.almacen.take() {
            a.vaciar(mesa);
        }
        if let Some(b) = self.fila.take() {
            mesa.soltar(b);
        }
    }
}
