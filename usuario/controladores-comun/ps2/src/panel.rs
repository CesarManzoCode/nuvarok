//! Lo que comparten los protocolos de panel: la superficie que anuncian, los
//! botones que cambian, el número estable de cada dedo y el puntero relativo
//! (palanca o ratón externo) que varios paneles reenvían entre sus paquetes.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::entrada::{
    Capacidades, Contacto, InfoAparato, InfoEje, Salida, Suceso, Superficie, boton, clase, eje,
};

/// Dedos que sigue como mucho un panel PS/2.
pub const DEDOS: usize = 5;

/// Los límites de un panel; las resoluciones en cuentas por mm (0: no se sabe).
#[derive(Clone, Copy, Debug, Default)]
pub struct Limites {
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
    pub x_res: i32,
    pub y_res: i32,
}

/// Lo que hay que decir de un panel.
pub struct Ficha<'a> {
    pub nombre: &'a str,
    pub limites: Limites,
    pub contactos: u8,
    pub clickpad: bool,
    pub presion: bool,
    pub tamano: bool,
    /// Además mueve el puntero (palanca o ratón externo).
    pub con_puntero: bool,
    pub botones: &'a [u16],
}

pub fn aparato(f: &Ficha<'_>) -> InfoAparato {
    let l = f.limites;
    let eje_ = |e, minimo, maximo, resolucion| InfoEje { eje: e, minimo, maximo, zona_muerta: 0, resolucion };
    InfoAparato {
        clase: clase::PANEL | if f.con_puntero { clase::RATON } else { 0 },
        nombre: String::from(f.nombre),
        capacidades: Capacidades {
            botones: Vec::from(f.botones),
            superficie: Some(Superficie {
                x: eje_(eje::X, l.x_min, l.x_max, l.x_res),
                y: eje_(eje::Y, l.y_min, l.y_max, l.y_res),
            }),
            contactos: f.contactos,
            clickpad: f.clickpad,
            presion: f.presion,
            tamano: f.tamano,
            ..Capacidades::default()
        },
        ..InfoAparato::default()
    }
}

/// Los botones que están apretados; solo salen los que cambian.
#[derive(Clone, Copy, Debug, Default)]
pub struct Botones(u32);

impl Botones {
    /// `bit` es cuál de los 32 que se recuerdan; `codigo` es el que se anuncia.
    pub fn poner(&mut self, aparato: u16, bit: u32, codigo: u16, apretado: bool, salida: &mut Salida) {
        let m = 1u32 << (bit & 31);
        if (self.0 & m != 0) != apretado {
            self.0 ^= m;
            salida.push((aparato, Suceso::Boton { codigo, presionado: apretado }));
        }
    }

    /// Izquierdo, derecho y medio, en los bits 0 a 2.
    pub fn tres(&mut self, aparato: u16, izquierdo: bool, derecho: bool, medio: bool, salida: &mut Salida) {
        self.poner(aparato, 0, boton::IZQUIERDO, izquierdo, salida);
        self.poner(aparato, 1, boton::DERECHO, derecho, salida);
        self.poner(aparato, 2, boton::MEDIO, medio, salida);
    }

    pub fn olvidar(&mut self) {
        self.0 = 0;
    }
}

/// Una posición de dedo leída del paquete.
#[derive(Clone, Copy, Debug, Default)]
pub struct Punto {
    pub x: i32,
    pub y: i32,
    /// De 0 a 65535.
    pub presion: u16,
    pub ancho: i32,
    pub palma: bool,
}

/// Da a cada dedo un número que no cambia mientras siga apoyado, para los
/// protocolos que no dicen cuál es cuál: se empareja cada punto con el dedo
/// anterior más cercano.
#[derive(Default)]
pub struct Seguidor {
    dedos: [Option<(u32, i32, i32)>; DEDOS],
    siguiente: u32,
    habia: bool,
}

impl Seguidor {
    pub fn olvidar(&mut self) {
        self.dedos = [None; DEDOS];
        self.habia = false;
    }

    /// Pone en `salida` los contactos de este instante. Sin dedos sale una sola
    /// lista vacía, la que los levanta.
    pub fn informar(&mut self, aparato: u16, puntos: &[Punto], salida: &mut Salida) {
        let n = puntos.len().min(DEDOS);
        let mut ids: [Option<u32>; DEDOS] = [None; DEDOS];
        let mut tomado = [false; DEDOS];
        // Parejas de menor a mayor distancia.
        for _ in 0..n {
            let mut mejor: Option<(i64, usize, usize, u32)> = None;
            for (i, p) in puntos.iter().take(n).enumerate() {
                if ids[i].is_some() {
                    continue;
                }
                for (j, d) in self.dedos.iter().enumerate() {
                    let Some((id, x, y)) = d else { continue };
                    if tomado[j] {
                        continue;
                    }
                    let (dx, dy) = (i64::from(p.x.saturating_sub(*x)), i64::from(p.y.saturating_sub(*y)));
                    let d2 = (dx * dx).saturating_add(dy * dy);
                    if mejor.is_none_or(|m| d2 < m.0) {
                        mejor = Some((d2, i, j, *id));
                    }
                }
            }
            let Some((_, i, j, id)) = mejor else { break };
            ids[i] = Some(id);
            tomado[j] = true;
        }
        let mut nuevos = [None; DEDOS];
        let mut dedos = Vec::with_capacity(n);
        for (i, p) in puntos.iter().take(n).enumerate() {
            let id = ids[i].unwrap_or_else(|| {
                self.siguiente = self.siguiente.wrapping_add(1);
                self.siguiente
            });
            nuevos[i] = Some((id, p.x, p.y));
            dedos.push(Contacto {
                id,
                x: p.x,
                y: p.y,
                presion: p.presion,
                ancho: p.ancho,
                alto: p.ancho,
                tocando: true,
                confianza: !p.palma,
            });
        }
        self.dedos = nuevos;
        if !dedos.is_empty() || self.habia {
            self.habia = !dedos.is_empty();
            salida.push((aparato, Suceso::Contactos { dedos, reloj_us: None }));
        }
    }
}

/// Un paquete de ratón PS/2 de tres bytes (el de una palanca o un ratón externo
/// que llega dentro de los paquetes del panel). `botones` usa los bits `base` a
/// `base + 2`.
pub fn relativo(aparato: u16, paquete: [u8; 3], botones: &mut Botones, base: u32, salida: &mut Salida) {
    let [b0, b1, b2] = paquete;
    botones.poner(aparato, base, boton::IZQUIERDO, b0 & 1 != 0, salida);
    botones.poner(aparato, base + 1, boton::DERECHO, b0 & 2 != 0, salida);
    botones.poner(aparato, base + 2, boton::MEDIO, b0 & 4 != 0, salida);
    // Con desbordamiento el número no vale.
    if b0 & 0xc0 != 0 {
        return;
    }
    let eje = |bajo: u8, signo: u8| if bajo == 0 { 0 } else { i32::from(bajo) - if b0 & signo != 0 { 0x100 } else { 0 } };
    let (dx, dy) = (eje(b1, 0x10), eje(b2, 0x20));
    if dx != 0 || dy != 0 {
        salida.push((aparato, Suceso::Movimiento { dx, dy: -dy }));
    }
}

/// Junta los bytes de un paquete de hasta ocho.
#[derive(Default)]
pub struct Paquete {
    pub b: [u8; 8],
    pub n: usize,
}

impl Paquete {
    pub fn agregar(&mut self, byte: u8) -> usize {
        if let Some(lugar) = self.b.get_mut(self.n) {
            *lugar = byte;
            self.n += 1;
        } else {
            self.n = 0;
        }
        self.n
    }

    pub fn vaciar(&mut self) {
        self.n = 0;
    }
}
