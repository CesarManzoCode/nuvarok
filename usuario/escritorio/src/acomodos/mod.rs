//! Los acomodos: cómo se reparten las ventanas un espacio. Cada uno guarda su
//! orden y sus proporciones; el lugar se lo da `gestor`.

mod columnas;
mod maestro;
mod opciones;
mod rejilla;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;

use crate::atajos::Direccion;
use crate::gestor::lado;
use crate::mosaico::{Arbol, Entrada, Reparto};

pub use columnas::Columnas;
pub use maestro::Maestro;
pub use opciones::{Ajuste, DondeNueva, Estado, Lado, LadoNuevo, Opciones, Seguir, Sentido, milesimas};
pub use rejilla::Rejilla;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clase {
    /// Por mitades.
    #[default]
    Mosaico,
    Maestro,
    Columnas,
    /// Una sola a la vista, con todo el lugar.
    Una,
    Rejilla,
    /// Las nuevas flotan; las que se pongan en el mosaico van por mitades.
    Flotante,
}

const CLASES: [(&str, Clase); 6] = [
    ("mosaico", Clase::Mosaico),
    ("maestro", Clase::Maestro),
    ("columnas", Clase::Columnas),
    ("una", Clase::Una),
    ("rejilla", Clase::Rejilla),
    ("flotante", Clase::Flotante),
];

impl Clase {
    pub fn de(nombre: &str) -> Option<Clase> {
        CLASES.iter().find(|c| c.0 == nombre).map(|c| c.1)
    }

    pub fn nombre(self) -> &'static str {
        CLASES.iter().find(|c| c.1 == self).map_or("mosaico", |c| c.0)
    }

    pub fn todas() -> impl Iterator<Item = &'static str> {
        CLASES.iter().map(|c| c.0)
    }
}

/// Dónde se acomoda y con qué opciones.
#[derive(Clone, Copy)]
pub struct Mesa<'a> {
    pub area: Rect,
    pub op: &'a Opciones,
    /// Entre las que van lado a lado y entre las que van una sobre otra.
    pub separacion: (i32, i32),
    pub puntero: (i32, i32),
}

/// Lo que deja un mensaje además del acomodo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Efecto {
    Nada,
    Enfocar(u32),
}

#[derive(Clone, Debug)]
enum Forma {
    Mitades(Arbol),
    Maestro(Maestro),
    Columnas(Columnas),
    Una(Vec<u32>),
    Rejilla(Rejilla),
}

#[derive(Clone, Debug)]
pub struct Acomodo {
    pub clase: Clase,
    forma: Forma,
    /// De qué lado de la activa va la siguiente.
    preseleccion: Option<Direccion>,
}

impl Default for Acomodo {
    fn default() -> Acomodo {
        Acomodo { clase: Clase::Mosaico, forma: Forma::Mitades(Arbol::default()), preseleccion: None }
    }
}

/// Reparte `largo` según los pesos, con `s` entre uno y otro; da principio y
/// medida de cada parte. Lo que sobra del redondeo es de la última.
pub(crate) fn tramos(inicio: i32, largo: i32, s: i32, pesos: impl Iterator<Item = i32> + Clone) -> Vec<(i32, i32)> {
    let n = pesos.clone().count() as i32;
    let total: i64 = pesos.clone().map(|p| i64::from(p.max(1))).sum::<i64>().max(1);
    let util = i64::from((largo - s * (n - 1)).max(0));
    let mut hasta = 0i64;
    let mut antes = 0i64;
    pesos
        .enumerate()
        .map(|(i, p)| {
            hasta += i64::from(p.max(1));
            let fin = util * hasta / total;
            let t = (inicio + antes as i32 + s * i as i32, (fin - antes) as i32);
            antes = fin;
            t
        })
        .collect()
}

/// Pasa `pixeles` de `largo` de un peso a otro, sin dejar a ninguno en nada.
pub(crate) fn pasar_peso(crece: &mut i32, mengua: &mut i32, pixeles: i32, largo: i32, total: i32) {
    if largo <= 0 {
        return;
    }
    let menor = (total / 20).max(1);
    let p = (i64::from(pixeles) * i64::from(total) / i64::from(largo)) as i32;
    let p = p.clamp((menor - *crece).min(0), (*mengua - menor).max(0));
    *crece += p;
    *mengua -= p;
}

/// La que sigue en la lista, o la anterior.
pub(crate) fn siguiente_de(ids: &[u32], id: u32, atras: bool, vuelta: bool) -> Option<u32> {
    let i = ids.iter().position(|x| *x == id)?;
    let n = ids.len();
    let j = if atras { if i == 0 { if vuelta { n - 1 } else { return None } } else { i - 1 } } else if i + 1 == n {
        if vuelta { 0 } else { return None }
    } else {
        i + 1
    };
    (j != i).then(|| ids[j])
}

/// `girar` es de otro acomodo.
pub(crate) fn desconocido(que: &str, de: &str) -> String {
    format!("«{}» no es un mensaje del acomodo «{}»", que, de)
}

/// `+0.1`, `-0.1` suman; `0.5` o `exacta 0.5` fija. En milésimas.
pub(crate) fn cambio(palabras: &[&str]) -> Result<(i32, bool), String> {
    let (texto, exacta) = match palabras {
        ["exacta", t] => (*t, true),
        [t] => (*t, !t.starts_with(['+', '-'])),
        _ => return Err(String::from("falta la proporción: `0.5`, `+0.1` o `-0.1`")),
    };
    let v = milesimas(texto).ok_or_else(|| format!("«{}» no es un número", texto))?;
    Ok((v.clamp(-10_000, 10_000) as i32, exacta))
}

impl Acomodo {
    pub fn ids(&self) -> Vec<u32> {
        match &self.forma {
            Forma::Mitades(a) => a.ids(),
            Forma::Maestro(m) => m.ids(),
            Forma::Columnas(c) => c.ids(),
            Forma::Una(l) => l.clone(),
            Forma::Rejilla(r) => r.lista.clone(),
        }
    }

    pub fn cuantas(&self) -> usize {
        match &self.forma {
            Forma::Una(l) => l.len(),
            Forma::Rejilla(r) => r.lista.len(),
            _ => self.ids().len(),
        }
    }

    pub fn contiene(&self, id: u32) -> bool {
        match &self.forma {
            Forma::Mitades(a) => a.contiene(id),
            _ => self.ids().contains(&id),
        }
    }

    /// Solo se ve la del foco.
    pub fn de_una(&self) -> bool {
        matches!(self.forma, Forma::Una(_))
    }

    /// Si la cinta de columnas puede correrse sola.
    pub fn corre(&self) -> bool {
        matches!(self.forma, Forma::Columnas(_))
    }

    /// Pasa a otra clase con las mismas ventanas en el mismo orden.
    pub fn cambiar_clase(&mut self, clase: Clase, mesa: &Mesa<'_>) {
        if clase == self.clase {
            return;
        }
        let igual = |c: Clase| matches!(c, Clase::Mosaico | Clase::Flotante);
        if igual(clase) && igual(self.clase) {
            self.clase = clase;
            return;
        }
        let ids = self.ids();
        self.clase = clase;
        self.preseleccion = None;
        self.forma = match clase {
            Clase::Mosaico | Clase::Flotante => {
                let mut a = Arbol::default();
                let mut junto = None;
                for id in ids {
                    a.insertar_con(id, junto, Entrada { razon: mesa.op.razon(false), ..Entrada::FABRICA });
                    junto = Some(id);
                }
                Forma::Mitades(a)
            }
            Clase::Maestro => Forma::Maestro(Maestro::de(ids)),
            Clase::Columnas => Forma::Columnas(Columnas::de(ids, mesa.op)),
            Clase::Una => Forma::Una(ids),
            Clase::Rejilla => Forma::Rejilla(Rejilla { lista: ids, columnas: None }),
        };
    }

    /// Mete una ventana junto a `junto`, que ahora ocupa `marco`.
    pub fn insertar(&mut self, id: u32, junto: Option<u32>, marco: Rect, mesa: &Mesa<'_>) {
        let junto = junto.filter(|j| self.contiene(*j));
        match &mut self.forma {
            Forma::Mitades(a) => {
                let mut e = mesa.op.entrada(marco, mesa.puntero);
                if let Some(d) = self.preseleccion {
                    e = Entrada {
                        eje: Some(matches!(d, Direccion::Izquierda | Direccion::Derecha)),
                        primera: matches!(d, Direccion::Izquierda | Direccion::Arriba),
                        ..e
                    };
                    e.razon = mesa.op.razon(e.primera);
                    if !mesa.op.preseleccion_fija {
                        self.preseleccion = None;
                    }
                }
                a.insertar_con(id, junto, e);
            }
            Forma::Maestro(m) => m.insertar(id, junto, mesa.op),
            Forma::Columnas(c) => c.insertar(id, junto, mesa.op),
            Forma::Una(l) => insertar_tras(l, id, junto),
            Forma::Rejilla(r) => insertar_tras(&mut r.lista, id, junto),
        }
    }

    /// Mete una ventana soltada en `punto`, encima de `junto`.
    pub fn insertar_en(&mut self, id: u32, junto: Option<u32>, marco: Rect, punto: (i32, i32), mesa: &Mesa<'_>) {
        let Some(j) = junto.filter(|j| self.contiene(*j)) else { return self.insertar(id, None, marco, mesa) };
        let d = borde_cercano(marco, punto);
        let primera = matches!(d, Direccion::Izquierda | Direccion::Arriba);
        match &mut self.forma {
            Forma::Mitades(a) => {
                let eje = matches!(d, Direccion::Izquierda | Direccion::Derecha);
                a.insertar_con(id, junto, Entrada { eje: Some(eje), primera, razon: mesa.op.razon(primera) });
            }
            Forma::Maestro(m) => m.insertar_en(id, j, punto.1 < marco.y + marco.alto / 2),
            Forma::Columnas(c) => c.insertar_en(id, j, d, mesa.op),
            Forma::Una(l) | Forma::Rejilla(Rejilla { lista: l, .. }) => {
                let i = l.iter().position(|x| *x == j).map_or(l.len(), |i| i + usize::from(!primera));
                l.insert(i, id);
            }
        }
    }

    pub fn quitar(&mut self, id: u32) {
        match &mut self.forma {
            Forma::Mitades(a) => a.quitar(id),
            Forma::Maestro(m) => m.quitar(id),
            Forma::Columnas(c) => c.quitar(id),
            Forma::Una(l) => l.retain(|x| *x != id),
            Forma::Rejilla(r) => r.lista.retain(|x| *x != id),
        }
    }

    /// Cada una pasa al lugar de la otra; si una no está, la otra toma su número.
    pub fn intercambiar(&mut self, uno: u32, otro: u32) {
        let voltear = |x: &mut u32| {
            if *x == uno {
                *x = otro;
            } else if *x == otro {
                *x = uno;
            }
        };
        match &mut self.forma {
            Forma::Mitades(a) => a.intercambiar(uno, otro),
            Forma::Maestro(m) => m.cada(voltear),
            Forma::Columnas(c) => c.cada(voltear),
            Forma::Una(l) => l.iter_mut().for_each(voltear),
            Forma::Rejilla(r) => r.lista.iter_mut().for_each(voltear),
        }
    }

    /// El lugar de cada una, en `en`.
    pub fn repartir(&mut self, mesa: &Mesa<'_>, en: &mut Vec<(u32, Rect)>) {
        en.clear();
        match &mut self.forma {
            Forma::Mitades(a) => {
                let con = Reparto { separacion: mesa.separacion, relacion: mesa.op.relacion, conservar: mesa.op.conservar };
                a.repartir_con(mesa.area, &con, en);
            }
            Forma::Maestro(m) => m.repartir(mesa, en),
            Forma::Columnas(c) => c.repartir(mesa, en),
            Forma::Una(l) => en.extend(l.iter().map(|id| (*id, mesa.area))),
            Forma::Rejilla(r) => r.repartir(mesa, en),
        }
        // Sola, con la proporción que se le haya puesto.
        if let [(_, r)] = en.as_mut_slice()
            && !matches!(self.forma, Forma::Columnas(_))
        {
            *r = mesa.op.sola(*r);
        }
    }

    /// Tira de los lados `lados` de una ventana.
    pub fn empujar(&mut self, id: u32, lados: u8, dx: i32, dy: i32, mesa: &Mesa<'_>) {
        let (a_lo_ancho, a_lo_alto) = (lados & (lado::IZQUIERDA | lado::DERECHA) != 0, lados & (lado::ARRIBA | lado::ABAJO) != 0);
        match &mut self.forma {
            Forma::Mitades(a) => {
                let mut uno = |horizontal: bool, en_a: bool, d: i32| {
                    if !mesa.op.estirar_listo || !a.empujar(id, horizontal, Some(en_a), d) {
                        a.empujar(id, horizontal, None, d);
                    }
                };
                if a_lo_ancho {
                    uno(true, lados & lado::DERECHA != 0, dx);
                }
                if a_lo_alto {
                    uno(false, lados & lado::ABAJO != 0, dy);
                }
            }
            Forma::Maestro(m) => m.empujar(id, lados, dx, dy, mesa),
            Forma::Columnas(c) => c.empujar(id, lados, dx, dy, mesa),
            Forma::Una(_) | Forma::Rejilla(_) => {}
        }
    }

    /// La ventana recibió el foco. `aposta`: con un atajo o un clic. `true` si
    /// hay que volver a repartir.
    pub fn enfocada(&mut self, id: u32, aposta: bool, mesa: &Mesa<'_>) -> bool {
        match &mut self.forma {
            Forma::Columnas(c) => c.enfocada(id, aposta, mesa),
            _ => false,
        }
    }

    /// Corre la cinta de columnas esos puntos; `true` si la tiene.
    pub fn correr(&mut self, puntos: i32, mesa: &Mesa<'_>) -> bool {
        let Forma::Columnas(c) = &mut self.forma else { return false };
        c.correr(puntos, mesa);
        true
    }

    /// La columna que quedó en medio después de correrla.
    pub fn en_medio(&self) -> Option<u32> {
        match &self.forma {
            Forma::Columnas(c) => c.en_medio(),
            _ => None,
        }
    }

    /// El ancho de la columna de una ventana, en milésimas de la pantalla.
    pub fn fijar_ancho(&mut self, id: u32, ancho: i32) {
        if let Forma::Columnas(c) = &mut self.forma {
            c.fijar_ancho(id, ancho);
        }
    }

    /// Un mensaje propio de este acomodo, para la ventana `id`.
    pub fn mensaje(&mut self, id: Option<u32>, palabras: &[&str], mesa: &Mesa<'_>) -> Result<Efecto, String> {
        let nombre = self.clase.nombre();
        let Some((que, resto)) = palabras.split_first() else { return Err(String::from("falta el mensaje del acomodo")) };
        if *que == "preseleccionar" {
            if !matches!(self.forma, Forma::Mitades(_)) {
                return Err(desconocido(que, nombre));
            }
            self.preseleccion = match resto {
                ["nada"] | [] => None,
                [d] => Some(Direccion::de(d).ok_or_else(|| format!("«{}» no es una dirección", d))?),
                _ => return Err(String::from("`preseleccionar` lleva una dirección o `nada`")),
            };
            return Ok(Efecto::Nada);
        }
        let Some(id) = id.filter(|i| self.contiene(*i)) else {
            return Err(String::from("la ventana no está en el mosaico"));
        };
        if matches!(*que, "siguiente" | "anterior") {
            let vuelta = !resto.contains(&"sin_vuelta");
            return Ok(siguiente_de(&self.ids(), id, *que == "anterior", vuelta).map_or(Efecto::Nada, Efecto::Enfocar));
        }
        if matches!(*que, "intercambiar_siguiente" | "intercambiar_anterior") {
            let vuelta = !resto.contains(&"sin_vuelta");
            if let Some(otra) = siguiente_de(&self.ids(), id, *que == "intercambiar_anterior", vuelta) {
                self.intercambiar(id, otra);
            }
            return Ok(Efecto::Nada);
        }
        match &mut self.forma {
            Forma::Mitades(a) => {
                match *que {
                    "girar" => drop(a.girar(id)),
                    "voltear" => drop(a.voltear(id)),
                    "rotar" => {
                        let grados = resto.first().map_or(Some(90), |g| g.parse::<i32>().ok()).ok_or("`rotar` lleva grados: 90, 180 o 270")?;
                        a.rotar(id, grados.rem_euclid(360) / 90);
                    }
                    "proporcion" => {
                        let (v, exacta) = cambio(resto)?;
                        a.proporcion(id, v, exacta);
                    }
                    "a_la_raiz" => drop(a.a_la_raiz(id, !resto.contains(&"inestable"))),
                    otro => return Err(desconocido(otro, nombre)),
                }
                Ok(Efecto::Nada)
            }
            Forma::Maestro(m) => m.mensaje(id, que, resto, mesa.op),
            Forma::Columnas(c) => c.mensaje(id, que, resto, mesa),
            Forma::Una(_) => Err(desconocido(que, nombre)),
            Forma::Rejilla(r) => match (*que, resto) {
                ("columnas", ["automaticas"]) => {
                    r.columnas = None;
                    Ok(Efecto::Nada)
                }
                ("columnas", [n]) => {
                    r.columnas = Some(n.parse::<i32>().ok().filter(|n| (1..=64).contains(n)).ok_or("`columnas` lleva un número de 1 a 64")?);
                    Ok(Efecto::Nada)
                }
                _ => Err(desconocido(que, nombre)),
            },
        }
    }
}

fn insertar_tras(l: &mut Vec<u32>, id: u32, junto: Option<u32>) {
    let i = junto.and_then(|j| l.iter().position(|x| *x == j)).map_or(l.len(), |i| i + 1);
    l.insert(i, id);
}

/// El lado de `r` del que está más cerca el punto, contando su proporción.
pub(crate) fn borde_cercano(r: Rect, (x, y): (i32, i32)) -> Direccion {
    let (w, h) = (i64::from(r.ancho.max(1)), i64::from(r.alto.max(1)));
    let dx = (i64::from(x - r.x) * 2 - w) * h;
    let dy = (i64::from(y - r.y) * 2 - h) * w;
    if dx.abs() >= dy.abs() {
        if dx < 0 { Direccion::Izquierda } else { Direccion::Derecha }
    } else if dy < 0 {
        Direccion::Arriba
    } else {
        Direccion::Abajo
    }
}
