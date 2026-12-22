//! Distribuciones de teclado: de los avisos del servicio `usb` (posiciones HID)
//! a la tecla traducida que entienden la consola, las ventanas y el escritorio.
//!
//! Los modificadores salen de cada `EventoUsb`, así que perder avisos no deja
//! ninguno pegado; aquí solo se guardan los dos bloqueos y la tecla muerta.
//! Declaración: `docs/declaraciones/teclado.md`.

#![no_std]

mod tablas;

use entorno::Tecla;
use entorno::terminal::tecla;
use usb::{EventoUsb, estado_tecla, modificador, pagina, tipo_evento};

pub use tablas::Muerta;
use tablas::{Posicion, Valor};

const NOMBRES: [&str; 3] = ["latinoamericano", "espanol", "ingles"];

const BLOQ_MAYUS: u16 = 0x39;
const BLOQ_NUM: u16 = 0x53;

/// Las distribuciones que hay.
pub fn distribuciones() -> &'static [&'static str] {
    &NOMBRES
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Distribucion {
    Latinoamericano,
    Espanol,
    Ingles,
}

#[derive(Debug)]
pub struct Teclado {
    distribucion: Distribucion,
    mayusculas: bool,
    numerico: bool,
    muerta: Option<Muerta>,
}

impl Teclado {
    /// Una distribución desconocida da la de fábrica (`latinoamericano`).
    pub fn nueva(distribucion: &str) -> Teclado {
        let distribucion = match distribucion {
            "espanol" => Distribucion::Espanol,
            "ingles" => Distribucion::Ingles,
            _ => Distribucion::Latinoamericano,
        };
        Teclado { distribucion, mayusculas: false, numerico: true, muerta: None }
    }

    pub fn bloqueo_mayusculas(&self) -> bool {
        self.mayusculas
    }

    pub fn bloqueo_numerico(&self) -> bool {
        self.numerico
    }

    fn posicion(&self, codigo: u16) -> Option<Posicion> {
        match self.distribucion {
            Distribucion::Latinoamericano => tablas::latinoamericano(codigo),
            Distribucion::Espanol => tablas::espanol(codigo),
            Distribucion::Ingles => tablas::ingles(codigo),
        }
    }

    pub fn traducir(&mut self, e: &EventoUsb) -> Option<Tecla> {
        if e.tipo == tipo_evento::RESINCRONIZADO {
            self.muerta = None;
            return None;
        }
        if e.tipo != tipo_evento::TECLA || e.pagina != pagina::TECLADO {
            return None;
        }
        let presionada = e.estado != estado_tecla::SOLTADA;
        let nueva = e.estado == estado_tecla::PRESIONADA;
        let m = e.modificadores;
        let con_altgr = self.distribucion != Distribucion::Ingles;
        let altgr = con_altgr && m & modificador::ALT_DER != 0;
        let mut t = Tecla {
            codigo: e.codigo,
            caracter: None,
            ctrl: m & (modificador::CTRL_IZQ | modificador::CTRL_DER) != 0,
            alt: m & modificador::ALT_IZQ != 0 || (!con_altgr && m & modificador::ALT_DER != 0),
            mayus: m & (modificador::MAYUS_IZQ | modificador::MAYUS_DER) != 0,
            superior: m & (modificador::META_IZQ | modificador::META_DER) != 0,
            presionada,
        };
        match e.codigo {
            BLOQ_MAYUS => {
                self.mayusculas ^= nueva;
                return Some(t);
            }
            BLOQ_NUM => {
                self.numerico ^= nueva;
                return Some(t);
            }
            // Los modificadores no cortan una composición.
            0xe0..=0xe7 => return Some(t),
            0x54..=0x63 => self.teclado_numerico(&mut t),
            _ => {}
        }
        let atajo = t.ctrl || t.alt || t.superior;
        let valor = match self.posicion(e.codigo) {
            Some(p) if altgr => p.altgr,
            Some(p) => {
                // El bloqueo de mayúsculas solo invierte las letras.
                let letra = matches!((p.base, p.mayus), (Valor::Letra(a), Valor::Letra(b)) if a != b && a.to_uppercase().eq(core::iter::once(b)));
                if t.mayus != (self.mayusculas && letra) { p.mayus } else { p.base }
            }
            None => t.caracter.map_or(Valor::Nada, Valor::Letra),
        };
        if !presionada {
            t.caracter = valor.caracter();
            return Some(t);
        }
        match valor {
            Valor::Muerta(d) if !atajo => match self.muerta.take() {
                // La repetición de la muerta que se sigue apretando no escribe.
                Some(a) if !nueva && a == d => {
                    self.muerta = Some(a);
                    return None;
                }
                Some(a) if a == d => t.caracter = Some(d.suelta()),
                _ if nueva => {
                    self.muerta = Some(d);
                }
                _ => return None,
            },
            Valor::Muerta(d) => t.caracter = Some(d.suelta()),
            v => match v.caracter() {
                Some(c) if !atajo => {
                    t.caracter = Some(match self.muerta.take() {
                        // Lo que no compone descarta el acento y queda la letra.
                        Some(d) if c == ' ' => d.suelta(),
                        Some(d) => d.componer(c).unwrap_or(c),
                        None => c,
                    });
                }
                Some(c) => {
                    self.muerta = None;
                    t.caracter = Some(c);
                }
                None => {
                    // Escape y retroceso solo deshacen la composición pendiente.
                    if self.muerta.take().is_some() && matches!(t.codigo, tecla::ESCAPE | tecla::RETROCESO) {
                        return None;
                    }
                }
            },
        }
        Some(t)
    }

    /// Con el bloqueo numérico escribe; sin él, las teclas son las de moverse.
    fn teclado_numerico(&self, t: &mut Tecla) {
        let coma = if self.distribucion == Distribucion::Espanol { ',' } else { '.' };
        let (c, sin_bloqueo) = match t.codigo {
            0x54 => ('/', None),
            0x55 => ('*', None),
            0x56 => ('-', None),
            0x57 => ('+', None),
            0x59 => ('1', Some(tecla::FIN)),
            0x5a => ('2', Some(tecla::ABAJO)),
            0x5b => ('3', Some(tecla::AV_PAG)),
            0x5c => ('4', Some(tecla::IZQUIERDA)),
            0x5d => ('5', Some(0)),
            0x5e => ('6', Some(tecla::DERECHA)),
            0x5f => ('7', Some(tecla::INICIO)),
            0x60 => ('8', Some(tecla::ARRIBA)),
            0x61 => ('9', Some(tecla::RE_PAG)),
            0x62 => ('0', Some(tecla::INSERTAR)),
            0x63 => (coma, Some(tecla::SUPRIMIR)),
            _ => return,
        };
        match sin_bloqueo {
            Some(codigo) if !self.numerico => {
                if codigo != 0 {
                    t.codigo = codigo;
                }
            }
            // `posicion` no conoce estas teclas: el carácter viaja en `t`.
            _ => t.caracter = Some(c),
        }
    }
}
