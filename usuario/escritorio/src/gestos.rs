//! Los gestos del panel táctil: los de `[gesto.NOMBRE]`. Aquí se decide cuál es y qué
//! va pidiendo mientras los dedos se mueven; cumplirlo es del bucle.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;
use entrada::red::{Evento, fase, gesto};

use crate::atajos::{Accion, Combinacion, accion, combinacion};

/// Hacia dónde tiene que ir para que sea ese.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hacia {
    Cualquiera,
    Horizontal,
    Vertical,
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
    Pellizco,
    Juntar,
    Separar,
}

impl Hacia {
    fn de(t: &str) -> Option<Hacia> {
        Some(match t {
            "" | "cualquiera" => Hacia::Cualquiera,
            "horizontal" => Hacia::Horizontal,
            "vertical" => Hacia::Vertical,
            "izquierda" => Hacia::Izquierda,
            "derecha" => Hacia::Derecha,
            "arriba" => Hacia::Arriba,
            "abajo" => Hacia::Abajo,
            "pellizco" => Hacia::Pellizco,
            "juntar" => Hacia::Juntar,
            "separar" => Hacia::Separar,
            _ => return None,
        })
    }

    /// Si vale para lo que llevan los dedos; mientras más exacto, más alto.
    fn casa(self, codigo: u16, x: i32, y: i32, escala: i32) -> Option<u8> {
        let a_lo_ancho = x.abs() >= y.abs();
        let va = match self {
            _ if (codigo == gesto::PELLIZCO) != matches!(self, Hacia::Pellizco | Hacia::Juntar | Hacia::Separar) => return None,
            Hacia::Cualquiera | Hacia::Pellizco => return Some(0),
            Hacia::Horizontal => return a_lo_ancho.then_some(1),
            Hacia::Vertical => return (!a_lo_ancho).then_some(1),
            Hacia::Izquierda => a_lo_ancho && x < 0,
            Hacia::Derecha => a_lo_ancho && x > 0,
            Hacia::Arriba => !a_lo_ancho && y < 0,
            Hacia::Abajo => !a_lo_ancho && y > 0,
            Hacia::Juntar => escala < 1000,
            Hacia::Separar => escala > 1000,
        };
        va.then_some(2)
    }
}

#[derive(Clone, Debug)]
enum Hace {
    /// Los espacios siguen a los dedos.
    Espacios,
    /// La cinta de las columnas sigue a los dedos.
    Columnas,
    Mover,
    Estirar,
    /// La pantalla se acerca con el pellizco.
    Acercar,
    /// Una vez, al reconocerlo.
    Accion(Accion),
}

#[derive(Clone, Debug)]
struct DeGesto {
    dedos: u8,
    hacia: Hacia,
    con: Option<Combinacion>,
    hace: Hace,
    /// Milésimas por las que se multiplica lo que se mueven los dedos.
    escala: i32,
    aunque_los_pida: bool,
}

/// Lo que hay que hacer con el último movimiento.
#[derive(Clone, Debug, PartialEq)]
pub enum Paso {
    /// Los espacios corridos en partes de una pantalla (65536 = entera) desde donde
    /// empezaron.
    Espacios(i32),
    /// Se levantaron los dedos; iba deprisa.
    SoltarEspacios(bool),
    /// En puntos, desde la vez anterior.
    Columnas(i32),
    SoltarColumnas,
    Mover(i32, i32),
    Estirar(i32, i32),
    /// Se terminó de mover o de estirar.
    Soltar,
    /// Milésimas desde que empezó.
    Acercar(i32),
    Accion(Accion),
}

#[derive(Clone, Debug, Default)]
struct EnCurso {
    cual: Option<usize>,
    codigo: u16,
    dedos: u8,
    x: i32,
    y: i32,
    /// Lo ya contado en puntos.
    dado: (i32, i32),
    /// La última posición a lo ancho con su hora, para la velocidad.
    antes: (i32, u64),
    /// Décimas de milímetro por segundo.
    velocidad: i32,
    listo: bool,
}

#[derive(Clone, Debug)]
pub struct Gestos {
    lista: Vec<DeGesto>,
    /// Lo que recorren los dedos para pasar una pantalla, en décimas de milímetro.
    distancia: i32,
    invertir: bool,
    /// Milésimas de pantalla que hay que correr para que cambie.
    pub parte: i32,
    velocidad_minima: i32,
    pub crear: bool,
    pub sin_tope: bool,
    fijar_sentido: bool,
    umbral: i32,
    pub encajar: bool,
    en_curso: Option<EnCurso>,
}

/// Puntos por milímetro de dedos al mover una ventana.
const PUNTOS_POR_MM: i32 = 12;

impl Gestos {
    pub fn leer(a: &Ajustes, problemas: &mut Vec<String>) -> Gestos {
        let mut lista = Vec::new();
        for n in a.objetos("gesto").into_iter().take(64) {
            let o = a.objeto("gesto", n, "");
            if !o.si("activo", true) {
                continue;
            }
            let texto = o.texto("accion").unwrap_or("").trim();
            let hace = match texto {
                "espacios" => Hace::Espacios,
                "columnas" => Hace::Columnas,
                "mover_ventana" => Hace::Mover,
                "estirar_ventana" => Hace::Estirar,
                "acercar" => Hace::Acercar,
                _ => match accion(texto) {
                    Ok(a) => Hace::Accion(a),
                    Err(e) => {
                        problemas.push(format!("[gesto.{}] accion: {}", n, e));
                        continue;
                    }
                },
            };
            let sentido = o.texto("hacia").unwrap_or("");
            let Some(hacia) = Hacia::de(sentido) else {
                problemas.push(format!("[gesto.{}] hacia: «{}» no es un sentido", n, sentido));
                continue;
            };
            let con = match o.texto("con").filter(|c| !c.is_empty()) {
                None => None,
                Some(c) => match combinacion(c) {
                    Some(c) => Some(c),
                    None => {
                        problemas.push(format!("[gesto.{}] con: «{}» no son modificadores", n, c));
                        continue;
                    }
                },
            };
            lista.push(DeGesto {
                dedos: o.entero("dedos", 3).clamp(2, 9) as u8,
                hacia,
                con,
                hace,
                escala: o.milesimas("escala", 1000).clamp(100, 10_000) as i32,
                aunque_los_pida: o.si("aunque_los_pida", false),
            });
        }
        let mm = |clave: &str, fabrica: i64| (a.entero(clave, fabrica).clamp(1, 500) * 10) as i32;
        Gestos {
            lista,
            distancia: mm("gestos.distancia", 40),
            invertir: a.si("gestos.invertir", true),
            parte: a.milesimas("gestos.parte_para_cambiar", 500).clamp(0, 1000) as i32,
            velocidad_minima: (a.entero("gestos.velocidad_minima", 80).clamp(0, 2000) * 10) as i32,
            crear: a.si("gestos.pasar_a_vacios", true),
            sin_tope: a.si("gestos.sin_tope", false),
            fijar_sentido: a.si("gestos.fijar_sentido", true),
            umbral: mm("gestos.umbral_de_sentido", 2),
            encajar: a.si("gestos.encajar_columnas", true),
            en_curso: None,
        }
    }

    /// Sin gestos no se le pide nada a `entrada`.
    pub fn hay(&self) -> bool {
        !self.lista.is_empty()
    }

    /// Se perdieron avisos o se bloqueó: lo de a medias se suelta.
    pub fn olvidar(&mut self) -> Option<Paso> {
        let c = self.en_curso.take()?;
        self.al_soltar(&c, false)
    }

    fn al_soltar(&self, c: &EnCurso, deprisa: bool) -> Option<Paso> {
        Some(match self.lista.get(c.cual?)?.hace {
            Hace::Espacios => Paso::SoltarEspacios(deprisa),
            Hace::Columnas => Paso::SoltarColumnas,
            Hace::Mover | Hace::Estirar => Paso::Soltar,
            Hace::Acercar | Hace::Accion(_) => return None,
        })
    }

    /// `mods`: superior, ctrl, alt y mayus; `pedidos`: la ventana pidió los atajos.
    pub fn mover(&mut self, e: &Evento, mods: [bool; 4], pedidos: bool, ahora: u64) -> Option<Paso> {
        if e.estado == fase::EMPIEZA {
            self.en_curso = Some(EnCurso { codigo: e.codigo, dedos: e.cantidad, antes: (0, ahora), ..EnCurso::default() });
        }
        if e.estado == fase::TERMINA {
            let c = self.en_curso.take()?;
            // Lo que se quedó quieto antes de levantar ya no va deprisa.
            let quieto = ahora.saturating_sub(c.antes.1) > 100_000_000;
            let deprisa = self.velocidad_minima > 0 && !quieto && c.velocidad.abs() >= self.velocidad_minima && c.velocidad.signum() == c.x.signum();
            return self.al_soltar(&c, deprisa);
        }
        let mut c = self.en_curso.take()?;
        (c.x, c.y) = (e.a, e.b);
        let paso = ahora.saturating_sub(c.antes.1);
        if paso >= 8_000_000 {
            c.velocidad = (i64::from(c.x - c.antes.0) * 1_000_000_000 / paso as i64).clamp(-1_000_000, 1_000_000) as i32;
            c.antes = (c.x, ahora);
        }
        if c.cual.is_none() && !c.listo {
            let lejos = if c.codigo == gesto::PELLIZCO { (e.c - 1000).abs() >= 20 } else { c.x.abs().max(c.y.abs()) >= self.umbral };
            if lejos {
                let vale = |g: &DeGesto| {
                    let con = g.con.map_or([false; 4], |k| [k.superior, k.ctrl, k.alt, k.mayus]);
                    if g.dedos != c.dedos || con != mods || (pedidos && !g.aunque_los_pida) {
                        return None;
                    }
                    g.hacia.casa(c.codigo, c.x, c.y, e.c)
                };
                // De los que valen, el más exacto; de los iguales, el último.
                c.cual = self.lista.iter().enumerate().filter_map(|(i, g)| Some((vale(g)?, i))).max().map(|m| m.1);
                c.listo = true;
                if let Some(Hace::Accion(a)) = c.cual.map(|i| &self.lista[i].hace) {
                    let a = a.clone();
                    self.en_curso = Some(c);
                    return Some(Paso::Accion(a));
                }
            }
        }
        let r = c.cual.and_then(|i| self.seguir(i, &mut c, e.c));
        self.en_curso = Some(c);
        r
    }

    fn seguir(&self, i: usize, c: &mut EnCurso, escala: i32) -> Option<Paso> {
        let g = &self.lista[i];
        let puntos = |v: i32| (i64::from(v) * i64::from(PUNTOS_POR_MM) * i64::from(g.escala) / 10_000) as i32;
        let (mut x, mut y) = (c.x, c.y);
        if self.fijar_sentido {
            match g.hacia {
                Hacia::Horizontal | Hacia::Izquierda | Hacia::Derecha => y = 0,
                Hacia::Vertical | Hacia::Arriba | Hacia::Abajo => x = 0,
                _ => {}
            }
        }
        let total = (puntos(x), puntos(y));
        let nuevo = (total.0 - c.dado.0, total.1 - c.dado.1);
        c.dado = total;
        // Los espacios van a lo ancho; un gesto vertical también los corre.
        let largo = if x.abs() >= y.abs() { x } else { y };
        let sentido = if self.invertir { -1 } else { 1 };
        Some(match &g.hace {
            Hace::Espacios => {
                Paso::Espacios((i64::from(largo) * 65536 * i64::from(g.escala) / 1000 / i64::from(self.distancia)) as i32 * sentido)
            }
            Hace::Columnas => Paso::Columnas(if x.abs() >= y.abs() { nuevo.0 } else { nuevo.1 } * sentido),
            Hace::Mover => Paso::Mover(nuevo.0, nuevo.1),
            Hace::Estirar => Paso::Estirar(nuevo.0, nuevo.1),
            Hace::Acercar => Paso::Acercar((1000 + (escala - 1000) * g.escala / 1000).clamp(50, 20_000)),
            Hace::Accion(_) => return None,
        })
    }
}
