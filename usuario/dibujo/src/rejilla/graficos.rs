//! Las imágenes del protocolo gráfico de kitty (`ESC _ G …`) y sixel
//! (`ESC P … q`), puestas sobre los renglones. Abrir un PNG y descomprimir los
//! pone quien muestra la rejilla.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::ordenes::de_base64;
use super::{Rejilla, modo};

const LADO: u32 = 8192;
const COLOCADAS: usize = 512;
const FOTOS: usize = 256;

/// Lo que la rejilla no sabe hacer sola.
#[derive(Clone, Copy, Debug)]
pub struct Ayudas {
    /// Un PNG (u otra imagen) a ARGB: ancho, alto y píxeles.
    pub imagen: fn(&[u8]) -> Option<(u32, u32, Vec<u32>)>,
    /// Zlib, con un tope de bytes.
    pub zlib: fn(&[u8], usize) -> Option<Vec<u8>>,
}

#[derive(Debug)]
pub struct Foto {
    pub ancho: u32,
    pub alto: u32,
    /// ARGB sin premultiplicar.
    pub pixeles: Vec<u32>,
    pub id: u32,
}

#[derive(Clone, Debug)]
pub struct Colocada {
    pub foto: Rc<Foto>,
    pub marca: u32,
    /// Número de renglón (`Rejilla::linea`) y columna de su esquina.
    pub linea: u64,
    pub columna: u32,
    /// Las celdas que ocupa.
    pub columnas: u32,
    pub filas: u32,
    /// La parte de la foto: x, y, ancho y alto.
    pub parte: [u32; 4],
    /// Corrimiento dentro de la primera celda y tamaño a la vista, en píxeles.
    pub dentro: (i32, i32),
    pub medida: (i32, i32),
    /// Negativo = debajo del texto.
    pub z: i32,
    pub(super) alterna: bool,
}

#[derive(Debug, Default)]
pub(super) struct Graficos {
    pub fotos: Vec<Rc<Foto>>,
    pub colocadas: Vec<Colocada>,
    /// Lo que va llegando por partes: sus claves y su base64.
    a_medias: Option<(String, Vec<u8>)>,
    /// Cambia con cada foto puesta o quitada.
    pub serie: u64,
    siguiente: u32,
}

fn clave<'a>(claves: &'a str, k: &str) -> Option<&'a str> {
    claves.split(',').find_map(|p| p.split_once('=').filter(|p| p.0 == k).map(|p| p.1))
}

fn numero(claves: &str, k: &str) -> u32 {
    clave(claves, k).and_then(|v| v.parse().ok()).unwrap_or(0)
}

impl Rejilla {
    /// Las fotos puestas, de abajo arriba por `z`.
    pub fn colocadas(&self) -> impl Iterator<Item = &Colocada> {
        let alterna = self.hay(modo::ALTERNA);
        self.graficos.colocadas.iter().filter(move |c| c.alterna == alterna)
    }

    /// Cambia cuando cambian las fotos puestas.
    pub fn serie_de_fotos(&self) -> u64 {
        self.graficos.serie
    }

    /// El tamaño de la celda en píxeles, para medir las fotos y contestarlo.
    pub fn celda_en_pixeles(&mut self, ancho: u32, alto: u32) {
        self.celda_px = (ancho.clamp(1, 512), alto.clamp(1, 512));
    }

    fn pesa(&self) -> usize {
        self.graficos.fotos.iter().map(|f| f.pixeles.len() * 4).sum()
    }

    fn guardar_foto(&mut self, id: u32, ancho: u32, alto: u32, pixeles: Vec<u32>) -> Rc<Foto> {
        let id = if id != 0 {
            id
        } else {
            // Las sin número llevan uno que un programa no usa.
            self.graficos.siguiente = self.graficos.siguiente.wrapping_add(1);
            0x8000_0000 | self.graficos.siguiente
        };
        self.graficos.fotos.retain(|f| f.id != id);
        self.graficos.colocadas.retain(|c| c.foto.id != id);
        let tope = self.capacidades.memoria_de_fotos;
        while !self.graficos.fotos.is_empty() && (self.pesa() + pixeles.len() * 4 > tope || self.graficos.fotos.len() >= FOTOS) {
            let vieja = self.graficos.fotos.remove(0);
            self.graficos.colocadas.retain(|c| c.foto.id != vieja.id);
        }
        let f = Rc::new(Foto { ancho, alto, pixeles, id });
        self.graficos.fotos.push(f.clone());
        self.graficos.serie += 1;
        f
    }

    /// Pone `foto` en el cursor; `claves`, las del protocolo de kitty.
    fn colocar(&mut self, foto: Rc<Foto>, claves: &str) -> (u32, u32) {
        let (cw, ch) = self.celda_px;
        let (x, y) = (numero(claves, "x").min(foto.ancho), numero(claves, "y").min(foto.alto));
        let parte_ancho = match numero(claves, "w") {
            0 => foto.ancho - x,
            w => w.min(foto.ancho - x),
        };
        let parte_alto = match numero(claves, "h") {
            0 => foto.alto - y,
            h => h.min(foto.alto - y),
        };
        if parte_ancho == 0 || parte_alto == 0 {
            return (0, 0);
        }
        let dentro = (numero(claves, "X").min(cw - 1), numero(claves, "Y").min(ch - 1));
        let (c, r) = (numero(claves, "c").min(1000), numero(claves, "r").min(1000));
        let proporcion = |a: u32, b: u32, c: u32| (u64::from(a) * u64::from(b) / u64::from(c.max(1))).min(u64::from(LADO)) as u32;
        let (ancho, alto) = match (c, r) {
            (0, 0) => (parte_ancho, parte_alto),
            (c, 0) => (c * cw, proporcion(parte_alto, c * cw, parte_ancho)),
            (0, r) => (proporcion(parte_ancho, r * ch, parte_alto), r * ch),
            (c, r) => (c * cw, r * ch),
        };
        let columnas = if c > 0 { c } else { (ancho + dentro.0).div_ceil(cw) };
        let filas = if r > 0 { r } else { (alto + dentro.1).div_ceil(ch) };
        let marca = numero(claves, "p");
        let id = foto.id;
        if marca != 0 {
            self.graficos.colocadas.retain(|c| c.foto.id != id || c.marca != marca);
        }
        if self.graficos.colocadas.len() >= COLOCADAS {
            self.graficos.colocadas.remove(0);
        }
        let z = clave(claves, "z").and_then(|v| v.parse().ok()).unwrap_or(0);
        let nueva = Colocada {
            foto,
            marca,
            linea: self.pasaron + u64::from(self.fila),
            columna: self.columna.min(self.columnas - 1),
            columnas,
            filas,
            parte: [x, y, parte_ancho, parte_alto],
            dentro: (dentro.0 as i32, dentro.1 as i32),
            medida: (ancho as i32, alto as i32),
            z,
            alterna: self.hay(modo::ALTERNA),
        };
        let en = self.graficos.colocadas.partition_point(|c| c.z <= z);
        self.graficos.colocadas.insert(en, nueva);
        self.graficos.serie += 1;
        (columnas, filas)
    }

    /// Baja el cursor por las filas de la foto, subiendo la pantalla si hace falta.
    fn saltar(&mut self, filas: u32) {
        for _ in 0..filas.min(self.filas * 4) {
            self.avanzar();
        }
        self.inexacto();
    }

    pub(super) fn quitar_fotos(&mut self, cuales: impl Fn(&Colocada) -> bool) {
        let antes = self.graficos.colocadas.len();
        self.graficos.colocadas.retain(|c| !cuales(c));
        if antes != self.graficos.colocadas.len() {
            self.graficos.serie += 1;
        }
    }

    /// Los renglones `[desde, hasta]` suben `n` sin pasar al historial.
    pub(super) fn correr_fotos(&mut self, desde: u32, hasta: u32, n: i64) {
        let (a, b) = (self.pasaron + u64::from(desde), self.pasaron + u64::from(hasta));
        let alterna = self.hay(modo::ALTERNA);
        let mut fuera = false;
        for c in &mut self.graficos.colocadas {
            if c.alterna == alterna && c.linea >= a && c.linea <= b {
                match c.linea.checked_add_signed(-n) {
                    Some(l) if l >= a && l <= b => c.linea = l,
                    _ => (c.columnas, fuera) = (0, true),
                }
                self.graficos.serie += 1;
            }
        }
        if fuera {
            self.graficos.colocadas.retain(|c| c.columnas != 0);
        }
    }

    fn contestar_foto(&mut self, claves: &str, resultado: Result<(), &str>) {
        let (id, numero_propio, calla) = (numero(claves, "i"), numero(claves, "I"), numero(claves, "q"));
        if (id == 0 && numero_propio == 0) || calla >= 2 || (calla == 1 && resultado.is_ok()) {
            return;
        }
        let quien = if id != 0 { format!("i={}", id) } else { format!("I={}", numero_propio) };
        let s = format!("\x1b_G{};{}\x1b\\", quien, resultado.err().unwrap_or("OK"));
        self.responder(&s);
    }

    /// Lo de `ESC _ … ESC \` ya junto, empezando por `G`.
    pub(super) fn orden_de_grafico(&mut self, datos: &[u8]) {
        let Some(resto) = datos.strip_prefix(b"G") else { return };
        let corte = resto.iter().position(|&b| b == b';').unwrap_or(resto.len());
        let Ok(claves) = core::str::from_utf8(&resto[..corte]) else { return };
        let carga = resto.get(corte + 1..).unwrap_or_default();
        let (claves, junta) = match self.graficos.a_medias.take() {
            Some((c, mut d)) => {
                if d.len() + carga.len() > self.capacidades.memoria_de_fotos {
                    return self.contestar_foto(&c, Err("EFBIG:demasiado grande"));
                }
                d.extend_from_slice(carga);
                if numero(claves, "m") == 1 {
                    self.graficos.a_medias = Some((c, d));
                    return;
                }
                (c, d)
            }
            None => {
                if numero(claves, "m") == 1 {
                    self.graficos.a_medias = Some((String::from(claves), carga.to_vec()));
                    return;
                }
                (String::from(claves), carga.to_vec())
            }
        };
        let claves = claves.as_str();
        match clave(claves, "a").unwrap_or("t") {
            accion @ ("t" | "T" | "q") => match self.leer_foto(claves, &junta) {
                Ok((ancho, alto, pixeles)) => {
                    if accion != "q" {
                        let foto = self.guardar_foto(numero(claves, "i"), ancho, alto, pixeles);
                        if accion == "T" {
                            let (columnas, filas) = self.colocar(foto, claves);
                            if numero(claves, "C") != 1 {
                                self.saltar(filas.saturating_sub(1));
                                self.columna = (self.columna + columnas).min(self.columnas);
                            }
                        }
                    }
                    self.contestar_foto(claves, Ok(()));
                }
                Err(e) => self.contestar_foto(claves, Err(e)),
            },
            "p" => {
                let id = numero(claves, "i");
                match self.graficos.fotos.iter().find(|f| f.id == id).cloned() {
                    Some(foto) => {
                        let (columnas, filas) = self.colocar(foto, claves);
                        if numero(claves, "C") != 1 {
                            self.saltar(filas.saturating_sub(1));
                            self.columna = (self.columna + columnas).min(self.columnas);
                        }
                        self.contestar_foto(claves, Ok(()));
                    }
                    None => self.contestar_foto(claves, Err("ENOENT:no hay esa imagen")),
                }
            }
            "d" => self.borrar_fotos(claves),
            _ => self.contestar_foto(claves, Err("EINVAL:acción no admitida")),
        }
    }

    fn borrar_fotos(&mut self, claves: &str) {
        let que = clave(claves, "d").unwrap_or("a");
        let (id, marca) = (numero(claves, "i"), numero(claves, "p"));
        let (x, y) = (numero(claves, "x"), numero(claves, "y"));
        let z: i32 = clave(claves, "z").and_then(|v| v.parse().ok()).unwrap_or(0);
        let cursor = (self.columna.min(self.columnas - 1), self.pasaron + u64::from(self.fila));
        let pasaron = self.pasaron;
        let en_celda = |c: &Colocada, col: u32| col >= c.columna && col < c.columna + c.columnas;
        let en_renglon = |c: &Colocada, l: u64| l >= c.linea && l < c.linea + u64::from(c.filas);
        match que {
            "a" | "A" => self.quitar_fotos(|_| true),
            "i" | "I" => self.quitar_fotos(|c| c.foto.id == id && (marca == 0 || c.marca == marca)),
            "c" | "C" => self.quitar_fotos(|c| en_celda(c, cursor.0) && en_renglon(c, cursor.1)),
            "z" | "Z" => self.quitar_fotos(|c| c.z == z),
            "x" | "X" => self.quitar_fotos(|c| x > 0 && en_celda(c, x - 1)),
            "y" | "Y" => self.quitar_fotos(|c| y > 0 && en_renglon(c, pasaron + u64::from(y - 1))),
            "p" | "P" => self.quitar_fotos(|c| x > 0 && y > 0 && en_celda(c, x - 1) && en_renglon(c, pasaron + u64::from(y - 1))),
            _ => {}
        }
        // En mayúscula, además se sueltan los datos que ya no se ven.
        if que.bytes().all(|b| b.is_ascii_uppercase()) {
            let puestas = &self.graficos.colocadas;
            self.graficos.fotos.retain(|f| puestas.iter().any(|c| c.foto.id == f.id));
        }
    }

    fn leer_foto(&self, claves: &str, base64: &[u8]) -> Result<(u32, u32, Vec<u32>), &'static str> {
        let ayudas = self.capacidades.imagenes.ok_or("ENOTSUP:sin imágenes")?;
        // Solo lo que llega por la propia terminal: leer archivos a pedido de un
        // programa remoto no.
        if !matches!(clave(claves, "t"), None | Some("d")) {
            return Err("EINVAL:solo datos directos");
        }
        let mut datos = de_base64(base64).ok_or("EINVAL:base64 mal escrito")?;
        let tope = self.capacidades.memoria_de_fotos;
        let formato = match numero(claves, "f") {
            0 => 32,
            f => f,
        };
        if clave(claves, "o") == Some("z") {
            datos = (ayudas.zlib)(&datos, tope).ok_or("EINVAL:no se pudo descomprimir")?;
        }
        if formato == 100 {
            let (ancho, alto, pixeles) = (ayudas.imagen)(&datos).ok_or("EINVAL:no es una imagen")?;
            return if pixeles.len() * 4 <= tope { Ok((ancho, alto, pixeles)) } else { Err("EFBIG:demasiado grande") };
        }
        let (ancho, alto) = (numero(claves, "s"), numero(claves, "v"));
        let por = match formato {
            24 => 3,
            32 => 4,
            _ => return Err("EINVAL:formato no admitido"),
        };
        let puntos = u64::from(ancho) * u64::from(alto);
        if ancho == 0 || alto == 0 || ancho > LADO || alto > LADO || puntos * 4 > tope as u64 {
            return Err("EINVAL:medidas");
        }
        if (datos.len() as u64) < puntos * por as u64 {
            return Err("ENODATA:faltan datos");
        }
        let pixeles = datos
            .chunks_exact(por)
            .take(puntos as usize)
            .map(|p| {
                let a = if por == 4 { p[3] } else { 255 };
                u32::from_be_bytes([a, p[0], p[1], p[2]])
            })
            .collect();
        Ok((ancho, alto, pixeles))
    }

    /// Lo de `ESC P … ESC \`: solo sixel.
    pub(super) fn orden_de_sixel(&mut self, datos: &[u8]) {
        let Some(q) = datos.iter().position(|&b| !(b.is_ascii_digit() || b == b';')) else { return };
        if datos[q] != b'q' || !self.capacidades.sixel {
            return;
        }
        let tope = self.capacidades.memoria_de_fotos / 4;
        let Some((ancho, alto, pixeles)) = sixel(&datos[q + 1..], tope, &self.tintas.paleta) else { return };
        let foto = self.guardar_foto(0, ancho, alto, pixeles);
        let (_, filas) = self.colocar(foto, "");
        self.saltar(filas);
        self.columna = 0;
    }
}

/// Tono, luz y saturación de sixel (el tono 0 es azul) a ARGB.
fn de_hls(h: u32, l: u32, s: u32) -> u32 {
    let (h, l, s) = ((h + 240) % 360, l.min(100) as i64, s.min(100) as i64);
    let c = (100 - (2 * l - 100).abs()) * s / 100;
    let x = c * (60 - (i64::from(h % 120) - 60).abs()) / 60;
    let m = l - c / 2;
    let (r, g, b) = match h / 60 {
        0 => (c, x, 0),
        1 => (x, c, 0),
        2 => (0, c, x),
        3 => (0, x, c),
        4 => (x, 0, c),
        _ => (c, 0, x),
    };
    let v = |n: i64| ((n + m).clamp(0, 100) * 255 / 100) as u32;
    0xff00_0000 | v(r) << 16 | v(g) << 8 | v(b)
}

fn sixel(datos: &[u8], tope: usize, paleta: &[u32; 256]) -> Option<(u32, u32, Vec<u32>)> {
    let mut colores = *paleta;
    let mut renglones: Vec<Vec<u32>> = Vec::new();
    let (mut x, mut y, mut color, mut veces, mut i) = (0usize, 0usize, 0usize, 1usize, 0usize);
    let (mut ancho, mut puntos) = (0usize, 0usize);
    let numeros = |i: &mut usize| {
        let mut v = [0u32; 5];
        let mut n = 0;
        while let Some(&b) = datos.get(*i) {
            if b.is_ascii_digit() {
                if n < 5 {
                    v[n] = v[n].saturating_mul(10).saturating_add(u32::from(b - b'0')).min(100_000);
                }
            } else if b == b';' {
                n += 1;
            } else {
                break;
            }
            *i += 1;
        }
        (v, (n + 1).min(5))
    };
    while i < datos.len() {
        let b = datos[i];
        i += 1;
        match b {
            b'#' => {
                let (v, n) = numeros(&mut i);
                color = (v[0] as usize).min(255);
                if n >= 5 {
                    let cien = |k: u32| k.min(100) * 255 / 100;
                    colores[color] = match v[1] {
                        1 => de_hls(v[2], v[3], v[4]),
                        _ => 0xff00_0000 | cien(v[2]) << 16 | cien(v[3]) << 8 | cien(v[4]),
                    };
                }
            }
            b'!' => veces = (numeros(&mut i).0[0] as usize).clamp(1, LADO as usize),
            b'"' => {
                numeros(&mut i);
            }
            b'$' => x = 0,
            b'-' => (x, y) = (0, y + 6),
            b'?'..=b'~' => {
                let bits = b - b'?';
                let fin = (x + veces).min(LADO as usize);
                if bits != 0 && y + 6 <= LADO as usize {
                    for k in 0..6 {
                        if bits & (1 << k) == 0 {
                            continue;
                        }
                        if renglones.len() <= y + k {
                            renglones.resize_with(y + k + 1, Vec::new);
                        }
                        let r = &mut renglones[y + k];
                        if r.len() < fin {
                            puntos += fin - r.len();
                            if puntos > tope {
                                return None;
                            }
                            r.resize(fin, 0);
                        }
                        r[x..fin].fill(colores[color]);
                    }
                    ancho = ancho.max(fin);
                }
                x = fin;
                veces = 1;
            }
            _ => {}
        }
    }
    let alto = renglones.len();
    if ancho == 0 || alto == 0 || ancho.checked_mul(alto)? > tope {
        return None;
    }
    let mut pixeles = alloc::vec![0; ancho * alto];
    for (r, destino) in renglones.iter().zip(pixeles.chunks_mut(ancho)) {
        destino[..r.len()].copy_from_slice(r);
    }
    Some((ancho as u32, alto as u32, pixeles))
}
