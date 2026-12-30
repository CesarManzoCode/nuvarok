//! Las órdenes `OSC`: título, carpeta actual, enlaces, portapapeles, avisos,
//! marcas de la shell, progreso y las propias de Nuvarok.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::Rejilla;

const TITULO_MAXIMO: usize = 512;
const ENLACES: usize = 4096;
const SUCESOS: usize = 64;
/// La orden propia: `OSC 6310 ; clave ; acción`.
const PROPIA: u32 = 6310;

/// Lo que el programa hizo y quien muestra la rejilla tiene que atender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suceso {
    Campana,
    Copiar(String),
    /// Pide lo del portapapeles: se contesta con `contestar_portapapeles`.
    PedirPortapapeles(char),
    Aviso { titulo: String, cuerpo: String },
    /// Estado (0 quitar, 1 normal, 2 error, 3 sin medida, 4 pausa) y por ciento.
    Progreso(u8, u8),
    EmpezoOrden,
    TerminoOrden(Option<i32>),
    /// Una acción pedida desde la terminal, con la clave que trae.
    Accion { clave: String, accion: String },
}

/// Bits de `Renglon::marca`.
pub mod marca {
    /// Aquí empieza el renglón de una orden (`OSC 133;A`).
    pub const ORDEN: u8 = 1;
    /// Aquí empieza lo que escribe (`OSC 133;C`).
    pub const SALIDA: u8 = 2;
    /// Aquí terminó (`OSC 133;D`).
    pub const FIN: u8 = 4;
}

pub(super) fn de_base64(t: &[u8]) -> Option<Vec<u8>> {
    let mut salida = Vec::new();
    salida.try_reserve(t.len() / 4 * 3 + 3).ok()?;
    let (mut junto, mut bits) = (0u32, 0u32);
    for &c in t {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        junto = junto << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            salida.push((junto >> bits) as u8);
        }
    }
    Some(salida)
}

pub(super) fn a_base64(d: &[u8]) -> String {
    const LETRAS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
    for trozo in d.chunks(3) {
        let n = trozo.iter().enumerate().fold(0u32, |a, (i, &b)| a | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            s.push(if i <= trozo.len() { LETRAS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// `%XX` de una dirección.
fn sin_porcientos(t: &str) -> String {
    let b = t.as_bytes();
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = b.get(i + 1..i + 3).and_then(|h| core::str::from_utf8(h).ok())
            && let Ok(n) = u8::from_str_radix(h, 16)
        {
            v.push(n);
            i += 3;
        } else {
            v.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&v).into_owned()
}

fn limpio(t: &str, largo: usize) -> String {
    t.chars().filter(|c| !c.is_control()).take(largo).collect()
}

impl Rejilla {
    pub(super) fn avisar_de(&mut self, s: Suceso) {
        if self.sucesos.len() < SUCESOS {
            self.sucesos.push(s);
        }
    }

    /// Lo que pasó desde la última vez.
    pub fn sucesos(&mut self) -> Vec<Suceso> {
        core::mem::take(&mut self.sucesos)
    }

    /// La carpeta que dijo la shell con `OSC 7`; vacía si no la dijo.
    pub fn directorio(&self) -> &str {
        &self.directorio
    }

    /// El título que rige (vacío si el programa no puso ninguno).
    pub fn titulo(&self) -> &str {
        &self.titulo
    }

    /// A dónde lleva el enlace de una celda (`Celda::enlace`).
    pub fn enlace(&self, n: u16) -> Option<&str> {
        usize::from(n).checked_sub(1).and_then(|i| self.enlaces.get(i)).map(|e| e.1.as_str())
    }

    pub fn contestar_portapapeles(&mut self, cual: char, texto: &str) {
        let s = format!("\x1b]52;{};{}\x1b\\", cual, a_base64(texto.as_bytes()));
        // Entero: un portapapeles largo no cabe en el tope de las respuestas.
        self.respuestas.push_str(&s);
    }

    pub(super) fn orden_del_sistema(&mut self) {
        let orden = core::mem::take(&mut self.analizador.orden);
        let (numero, texto) = orden.split_once(';').unwrap_or((orden.as_str(), ""));
        let Ok(numero) = numero.parse::<u32>() else { return };
        if self.orden_de_color(numero, texto) {
            return;
        }
        match numero {
            0 | 2 if self.capacidades.titulo => {
                self.titulo = limpio(texto, TITULO_MAXIMO);
                self.titulo_nuevo = true;
            }
            7 => {
                // `file://máquina/ruta` o la ruta sola.
                let ruta = match texto.strip_prefix("file://").or_else(|| texto.strip_prefix("kitty-shell-cwd://")) {
                    Some(r) => r.find('/').map_or("", |i| &r[i..]),
                    None => texto,
                };
                if ruta.starts_with('/') && ruta.len() <= 4096 {
                    self.directorio = sin_porcientos(ruta).chars().filter(|c| !c.is_control()).collect();
                }
            }
            8 => {
                let (parametros, destino) = texto.split_once(';').unwrap_or(("", ""));
                self.pluma.enlace = if destino.is_empty() || destino.len() > 2048 {
                    0
                } else {
                    let id = parametros.split(':').find_map(|p| p.strip_prefix("id=")).unwrap_or("");
                    let destino = limpio(destino, 2048);
                    match self.enlaces.iter().position(|e| e.0 == id && e.1 == destino) {
                        Some(i) => i as u16 + 1,
                        None if self.enlaces.len() < ENLACES => {
                            self.enlaces.push((limpio(id, 256), destino));
                            self.enlaces.len() as u16
                        }
                        None => 0,
                    }
                };
            }
            9 => match texto.strip_prefix("4;") {
                Some(p) => {
                    let mut n = p.split(';').map(|x| x.parse::<u8>().unwrap_or(0));
                    let (estado, valor) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
                    self.avisar_de(Suceso::Progreso(estado.min(4), valor.min(100)));
                }
                None if self.capacidades.avisos && !texto.is_empty() => {
                    self.avisar_de(Suceso::Aviso { titulo: String::new(), cuerpo: limpio(texto, 1024) });
                }
                None => {}
            },
            52 if texto.len() > 2 || texto.contains(';') => {
                let (cual, datos) = texto.split_once(';').unwrap_or(("", ""));
                let cual = cual.chars().next().unwrap_or('c');
                if datos == "?" {
                    if self.capacidades.portapapeles_leer {
                        self.avisar_de(Suceso::PedirPortapapeles(cual));
                    }
                } else if self.capacidades.portapapeles_escribir
                    && datos.len() / 4 * 3 <= self.capacidades.portapapeles_maximo
                    && let Some(d) = de_base64(datos.as_bytes())
                {
                    self.avisar_de(Suceso::Copiar(String::from_utf8_lossy(&d).into_owned()));
                }
            }
            99 if self.capacidades.avisos => self.aviso_de_kitty(texto),
            777 if self.capacidades.avisos => {
                let mut p = texto.splitn(3, ';');
                if p.next() == Some("notify") {
                    let titulo = limpio(p.next().unwrap_or(""), 256);
                    let cuerpo = limpio(p.next().unwrap_or(""), 1024);
                    self.avisar_de(Suceso::Aviso { titulo, cuerpo });
                }
            }
            133 => {
                let fila = self.fila as usize;
                let mut p = texto.split(';');
                let bit = match p.next() {
                    Some("A") => marca::ORDEN,
                    Some("C") => {
                        self.avisar_de(Suceso::EmpezoOrden);
                        marca::SALIDA
                    }
                    Some("D") => {
                        let codigo = p.next().and_then(|c| c.parse().ok());
                        self.avisar_de(Suceso::TerminoOrden(codigo));
                        marca::FIN
                    }
                    _ => 0,
                };
                if let Some(r) = self.pantalla.get_mut(fila) {
                    r.marca |= bit;
                }
            }
            PROPIA => {
                let (clave, accion) = texto.split_once(';').unwrap_or(("", texto));
                let (clave, accion) = (limpio(clave, 128), limpio(accion, 1024));
                if !accion.is_empty() {
                    self.avisar_de(Suceso::Accion { clave, accion });
                }
            }
            _ => {}
        }
    }

    /// `OSC 99 ; i=1:d=0:p=title:e=1 ; texto`.
    fn aviso_de_kitty(&mut self, texto: &str) {
        let (datos, carga) = texto.split_once(';').unwrap_or((texto, ""));
        let valor = |k: &str| datos.split(':').find_map(|p| p.split_once('=').filter(|p| p.0 == k).map(|p| p.1));
        let carga = if valor("e") == Some("1") {
            de_base64(carga.as_bytes()).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()
        } else {
            String::from(carga)
        };
        let cuerpo = valor("p") == Some("body");
        let destino = if cuerpo { &mut self.aviso.1 } else { &mut self.aviso.0 };
        if matches!(valor("p"), None | Some("title" | "body")) && destino.len() + carga.len() <= 2048 {
            destino.push_str(&limpio(&carga, 1024));
        }
        if valor("d") != Some("0") {
            let (titulo, cuerpo) = core::mem::take(&mut self.aviso);
            if !titulo.is_empty() || !cuerpo.is_empty() {
                self.avisar_de(Suceso::Aviso { titulo, cuerpo });
            }
        }
    }
}
