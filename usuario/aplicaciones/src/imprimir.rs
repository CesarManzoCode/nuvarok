//! El diálogo de impresión: elegir impresora y cómo, y mandarle el documento. Lo
//! usan el editor, los archivos y la ventana de impresoras.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::sesion::{self, Sesion};
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use impresion::Cliente;

use crate::base::Escena;
use crate::controles::{Campo, IZQUIERDO, Raton, boton};

/// El documento más grande que se lee para imprimirlo.
pub const MAX_DOCUMENTO: u64 = 128 << 20;

const COLOR: [(&str, &str); 3] = [("impresora", "el de la impresora"), ("color", "color"), ("gris", "gris")];
const CARAS: [(&str, &str); 4] =
    [("impresora", "como la impresora"), ("no", "una cara"), ("largo", "dos caras, borde largo"), ("corto", "dos caras, borde corto")];
const PAPEL: [(&str, &str); 12] = [
    ("impresora", "el de la impresora"),
    ("a4", "A4"),
    ("carta", "carta"),
    ("oficio", "oficio"),
    ("a3", "A3"),
    ("a5", "A5"),
    ("a6", "A6"),
    ("ejecutivo", "ejecutivo"),
    ("tabloide", "tabloide"),
    ("10x15", "foto 10×15"),
    ("rollo-80", "rollo de 80 mm"),
    ("rollo-58", "rollo de 58 mm"),
];

const ETIQUETAS: [&str; 5] = ["Impresora", "Copias", "Color", "Caras", "Papel"];
const IMPRIMIR: usize = 5;
const CANCELAR: usize = 6;

pub fn conectar(s: &Sesion) -> Result<Cliente, String> {
    let canal = s.sistema.canal(sesion::IMPRESION).map_err(|f| format!("el servicio de impresión no se alcanza: {}", f))?;
    Ok(Cliente::nuevo(canal))
}

/// Si se sabe imprimir lo que empieza así: los formatos que el servicio reconoce o
/// texto. Lo demás saldría como basura.
pub fn imprimible(datos: &[u8]) -> Result<(), String> {
    let conocido = [&b"%PDF-"[..], b"%!", b"RaS2", b"UNIRAST", &[0xFF, 0xD8, 0xFF], b"\x89PNG", &[0xC5, 0xD0, 0xD3, 0xC6]]
        .iter()
        .any(|p| datos.starts_with(p));
    if conocido || core::str::from_utf8(datos).is_ok_and(|t| !t.contains('\0')) {
        Ok(())
    } else {
        Err(String::from("no se sabe imprimir este archivo: PDF, PostScript, JPEG, PNG o texto"))
    }
}

/// Las impresoras de la respuesta a `impresoras`: nombre y si es la elegida.
pub fn impresoras(texto: &str) -> Vec<(String, bool)> {
    texto
        .lines()
        .filter_map(|l| {
            let nombre = l.strip_prefix("impresora=")?.split_whitespace().next()?;
            Some((String::from(nombre), l.ends_with("(predeterminada)")))
        })
        .collect()
}

pub enum Fin {
    Sigue,
    Cerrar,
    /// Lo que hay que decir: el trabajo quedó en la cola.
    Enviado(String),
}

pub struct Impresion {
    cliente: Cliente,
    nombres: Vec<String>,
    impresora: usize,
    copias: Campo,
    color: usize,
    caras: usize,
    papel: usize,
    documento: Vec<u8>,
    titulo: String,
    formato: &'static str,
    foco: usize,
    error: String,
}

struct Zonas {
    caja: Rect,
    filas: [Rect; 5],
    botones: [Rect; 2],
    error: Rect,
}

fn zonas(escena: &Escena) -> Zonas {
    let (em, alto) = (escena.em(), 26 * escena.e);
    let ancho = (56 * em).min(escena.ancho - em).max(24 * em);
    let caja_alto = 9 * alto;
    let caja = Rect::nuevo((escena.ancho - ancho) / 2, ((escena.alto - caja_alto) / 2).max(0), ancho, caja_alto);
    let x = caja.x + em;
    let etiqueta = 12 * em;
    let mut filas = [Rect::default(); 5];
    for (k, r) in filas.iter_mut().enumerate() {
        *r = Rect::nuevo(x + etiqueta, caja.y + alto + k as i32 * alto + escena.e, ancho - etiqueta - 2 * em, alto - 2 * escena.e);
    }
    let y = caja.abajo() - alto - em / 2;
    let cancelar = Rect::nuevo(caja.derecha() - 13 * em, y, 12 * em, 24 * escena.e);
    let imprimir = Rect::nuevo(cancelar.x - 13 * em, y, 12 * em, 24 * escena.e);
    let error = Rect::nuevo(x, y - alto, ancho - 2 * em, alto);
    Zonas { caja, filas, botones: [imprimir, cancelar], error }
}

fn posicion(de: &[(&str, &str)], valor: &str) -> usize {
    de.iter().position(|x| x.0 == valor).unwrap_or(0)
}

impl Impresion {
    /// `formato`: `auto` o `texto`, como en la orden `imprimir`.
    pub fn abrir(s: &Sesion, titulo: &str, documento: Vec<u8>, formato: &'static str) -> Result<Impresion, String> {
        if documento.is_empty() {
            return Err(String::from("no hay nada que imprimir"));
        }
        let cliente = conectar(s)?;
        let hay = impresoras(&cliente.orden("impresoras")?);
        if hay.is_empty() {
            return Err(String::from("no hay impresoras: enchufe una o búsquela en «Impresoras y escáneres»"));
        }
        let impresora = hay.iter().position(|x| x.1).unwrap_or(0);
        let leida = |clave: &str| s.configuracion.leer(clave).unwrap_or_default();
        Ok(Impresion {
            cliente,
            nombres: hay.into_iter().map(|x| x.0).collect(),
            impresora,
            copias: Campo::nuevo("1"),
            color: posicion(&COLOR, &leida("impresion.color")),
            caras: posicion(&CARAS, &leida("impresion.duplex")),
            papel: posicion(&PAPEL, &leida("impresion.papel")),
            documento,
            titulo: String::from(titulo),
            formato,
            foco: IMPRIMIR,
            error: String::new(),
        })
    }

    fn enviar(&mut self) -> Result<String, String> {
        let copias: u16 = self
            .copias
            .valor()
            .trim()
            .parse()
            .ok()
            .filter(|n| (1..=999).contains(n))
            .ok_or_else(|| String::from("las copias van de 1 a 999"))?;
        let nombre = self.nombres.get(self.impresora).ok_or_else(|| String::from("sin impresora"))?;
        let mut orden = format!("{} formato={} copias={}", nombre, self.formato, copias);
        match COLOR.get(self.color).map(|x| x.0) {
            Some("color") => orden.push_str(" color=si"),
            Some("gris") => orden.push_str(" color=no"),
            _ => {}
        }
        for (clave, de, n) in [("duplex", &CARAS[..], self.caras), ("papel", &PAPEL[..], self.papel)] {
            if let Some(&(v, _)) = de.get(n)
                && v != "impresora"
            {
                orden.push_str(&format!(" {}={}", clave, v));
            }
        }
        // El título va al final: toma el resto de la línea.
        let titulo: String = self.titulo.chars().filter(|c| !c.is_control()).take(120).collect();
        orden.push_str(&format!(" titulo={}", titulo));
        let trabajo = self.cliente.imprimir(&orden, &self.documento)?;
        Ok(format!("Trabajo {} en la cola de «{}»", trabajo, nombre))
    }

    fn girar(&mut self, fila: usize, atras: bool) {
        let (n, total) = match fila {
            0 => (&mut self.impresora, self.nombres.len()),
            2 => (&mut self.color, COLOR.len()),
            3 => (&mut self.caras, CARAS.len()),
            4 => (&mut self.papel, PAPEL.len()),
            _ => return,
        };
        if total > 0 {
            *n = (*n + if atras { total - 1 } else { 1 }) % total;
        }
    }

    fn pulsar(&mut self) -> Fin {
        if self.foco == CANCELAR {
            return Fin::Cerrar;
        }
        match self.enviar() {
            Ok(m) => Fin::Enviado(m),
            Err(e) => {
                self.error = e.to_string();
                Fin::Sigue
            }
        }
    }

    pub fn suceso(&mut self, escena: &Escena, s: &Suceso, esc: &Escritorio) -> Fin {
        match s {
            Suceso::Tecla(t) if t.presionada => {
                if t.codigo == tecla::ESCAPE {
                    return Fin::Cerrar;
                }
                if t.es_entrar() {
                    return self.pulsar();
                }
                let total = CANCELAR + 1;
                if t.codigo == tecla::TABULADOR {
                    self.foco = (self.foco + if t.mayus { total - 1 } else { 1 }) % total;
                } else if t.codigo == tecla::ARRIBA {
                    self.foco = (self.foco + total - 1) % total;
                } else if t.codigo == tecla::ABAJO {
                    self.foco = (self.foco + 1) % total;
                } else if self.foco == 1 {
                    self.copias.tecla(t, esc);
                } else if t.codigo == tecla::IZQUIERDA {
                    self.girar(self.foco, true);
                } else if t.codigo == tecla::DERECHA || t.caracter == Some(' ') {
                    self.girar(self.foco, false);
                }
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return Fin::Sigue };
                let z = zonas(escena);
                if let Some(r) = z.filas.get(1) {
                    self.copias.raton(*r, escena.e, m);
                }
                if !m.pulsado(IZQUIERDO) {
                    return Fin::Sigue;
                }
                if let Some(k) = z.botones.iter().position(|b| m.en(*b)) {
                    self.foco = IMPRIMIR + k;
                    return self.pulsar();
                }
                if let Some(k) = z.filas.iter().position(|r| m.en(*r)) {
                    self.foco = k;
                    self.girar(k, false);
                }
            }
            _ => {}
        }
        Fin::Sigue
    }

    pub fn dibujar(&mut self, escena: &mut Escena) {
        let z = zonas(escena);
        let t = escena.tema;
        let em = escena.em();
        escena.fondo(Rect::nuevo(0, 0, escena.ancho, escena.alto), 0x8000_0000);
        escena.redondo(z.caja, t.fondo);
        escena.marco(z.caja, t.acento);
        let cabecera = Rect::nuevo(z.caja.x + em, z.caja.y + em / 2, z.caja.ancho - 2 * em, escena.renglon());
        escena.texto(cabecera, format!("Imprimir {}", self.titulo), t.acento);
        for (k, (r, etiqueta)) in z.filas.iter().zip(ETIQUETAS).enumerate() {
            let enfocado = self.foco == k;
            let rotulo = Rect::nuevo(z.caja.x + em, r.y, r.x - z.caja.x - em, r.alto);
            escena.texto(rotulo, etiqueta, if enfocado { t.acento } else { t.texto });
            let valor = match k {
                0 => self.nombres.get(self.impresora).map(String::as_str),
                2 => COLOR.get(self.color).map(|x| x.1),
                3 => CARAS.get(self.caras).map(|x| x.1),
                4 => PAPEL.get(self.papel).map(|x| x.1),
                _ => None,
            };
            match valor {
                Some(v) => boton(escena, *r, v, enfocado),
                None => self.copias.dibujar(escena, *r, enfocado),
            }
        }
        escena.texto(z.error, self.error.as_str(), t.error);
        boton(escena, z.botones[0], "Imprimir", self.foco == IMPRIMIR);
        boton(escena, z.botones[1], "Cancelar", self.foco == CANCELAR);
    }
}
