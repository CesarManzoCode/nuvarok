//! Las columnas en una cinta más larga que la pantalla, que se corre hasta la
//! del foco. Todo va sobre un eje: con el sentido hacia abajo o arriba las
//! columnas son renglones.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;

use super::{Ajuste, Efecto, Mesa, Opciones, Seguir, cambio, desconocido, pasar_peso, tramos};
use crate::atajos::Direccion;
use crate::gestor::lado;

#[derive(Clone, Debug)]
struct Columna {
    /// Milésimas de la pantalla.
    ancho: i32,
    /// Cada ventana y su peso.
    v: Vec<(u32, i32)>,
}

#[derive(Clone, Debug, Default)]
pub struct Columnas {
    cintas: Vec<Columna>,
    /// Cuánto se corrió la cinta, en puntos.
    corrida: i32,
    /// No se corre sola.
    quieta: bool,
    /// La última que tuvo el foco: al mudar de medida se la vuelve a traer.
    activa: Option<u32>,
}

const PESO: i32 = 1000;

/// La pantalla vista desde el eje de la cinta.
struct Eje {
    de_pie: bool,
    al_reves: bool,
    largo: i32,
    fondo: i32,
    s: i32,
    s_fondo: i32,
}

impl Eje {
    fn de(mesa: &Mesa<'_>) -> Eje {
        let d = mesa.op.columnas_sentido;
        let de_pie = matches!(d, Direccion::Arriba | Direccion::Abajo);
        let al_reves = matches!(d, Direccion::Izquierda | Direccion::Arriba);
        let a = mesa.area;
        if de_pie {
            Eje { de_pie, al_reves, largo: a.alto, fondo: a.ancho, s: mesa.separacion.1, s_fondo: mesa.separacion.0 }
        } else {
            Eje { de_pie, al_reves, largo: a.ancho, fondo: a.alto, s: mesa.separacion.0, s_fondo: mesa.separacion.1 }
        }
    }

    /// De la cinta al plano.
    fn rect(&self, a: Rect, x: i32, w: i32, y: i32, h: i32) -> Rect {
        let x = if self.al_reves { self.largo - x - w } else { x };
        if self.de_pie { Rect::nuevo(a.x + y, a.y + x, h, w) } else { Rect::nuevo(a.x + x, a.y + y, w, h) }
    }
}

impl Columnas {
    pub fn de(ids: Vec<u32>, op: &Opciones) -> Columnas {
        let cintas = ids.into_iter().map(|id| Columna { ancho: op.columnas_ancho, v: alloc::vec![(id, PESO)] }).collect();
        Columnas { cintas, ..Columnas::default() }
    }

    pub fn ids(&self) -> Vec<u32> {
        self.cintas.iter().flat_map(|c| c.v.iter().map(|v| v.0)).collect()
    }

    pub fn cada(&mut self, f: impl Fn(&mut u32)) {
        self.cintas.iter_mut().flat_map(|c| c.v.iter_mut()).for_each(|v| f(&mut v.0));
        if let Some(a) = &mut self.activa {
            f(a);
        }
    }

    fn lugar(&self, id: u32) -> Option<(usize, usize)> {
        self.cintas.iter().enumerate().find_map(|(i, c)| c.v.iter().position(|v| v.0 == id).map(|j| (i, j)))
    }

    pub fn insertar(&mut self, id: u32, junto: Option<u32>, op: &Opciones) {
        let i = junto.and_then(|j| self.lugar(j)).map_or(self.cintas.len(), |l| l.0 + 1);
        self.cintas.insert(i, Columna { ancho: op.columnas_ancho, v: alloc::vec![(id, PESO)] });
        self.activa = Some(id);
    }

    pub fn insertar_en(&mut self, id: u32, junto: u32, d: Direccion, op: &Opciones) {
        let Some((i, j)) = self.lugar(junto) else { return self.insertar(id, None, op) };
        let de_pie = matches!(op.columnas_sentido, Direccion::Arriba | Direccion::Abajo);
        let al_reves = matches!(op.columnas_sentido, Direccion::Izquierda | Direccion::Arriba);
        let antes = matches!(d, Direccion::Izquierda | Direccion::Arriba);
        let a_lo_largo = matches!(d, Direccion::Izquierda | Direccion::Derecha) != de_pie;
        if a_lo_largo {
            let i = i + usize::from(antes == al_reves);
            self.cintas.insert(i, Columna { ancho: op.columnas_ancho, v: alloc::vec![(id, PESO)] });
        } else {
            self.cintas[i].v.insert(j + usize::from(!antes), (id, PESO));
        }
        self.activa = Some(id);
    }

    pub fn quitar(&mut self, id: u32) {
        let Some((i, j)) = self.lugar(id) else { return };
        self.cintas[i].v.remove(j);
        if self.cintas[i].v.is_empty() {
            self.cintas.remove(i);
        }
        self.activa = self.activa.filter(|a| *a != id);
    }

    /// Fija el ancho de la columna de `id`, en milésimas.
    pub fn fijar_ancho(&mut self, id: u32, ancho: i32) {
        if let Some((i, _)) = self.lugar(id) {
            self.cintas[i].ancho = ancho.clamp(100, 1000);
        }
    }

    fn largo_de(&self, i: usize, e: &Eje, op: &Opciones) -> i32 {
        if self.cintas.len() == 1 && op.columnas_una_llena {
            return e.largo;
        }
        // Dos de la mitad caben justas, contando la separación.
        ((i64::from(e.largo + e.s) * i64::from(self.cintas[i].ancho) / 1000) as i32 - e.s).max(1)
    }

    /// Dónde empieza una columna en la cinta y cuánto mide.
    fn tramo(&self, i: usize, e: &Eje, op: &Opciones) -> (i32, i32) {
        let x = (0..i).map(|k| self.largo_de(k, e, op) + e.s).sum();
        (x, self.largo_de(i, e, op))
    }

    fn total(&self, e: &Eje, op: &Opciones) -> i32 {
        (0..self.cintas.len()).map(|k| self.largo_de(k, e, op) + e.s).sum::<i32>() - e.s
    }

    fn acotar(&mut self, e: &Eje, op: &Opciones) {
        // Centradas, la primera y la última también quedan en el centro.
        if op.columnas_ajuste != Ajuste::Centrar {
            self.corrida = self.corrida.clamp(0, (self.total(e, op) - e.largo).max(0));
        }
    }

    fn traer(&mut self, i: usize, ajuste: Ajuste, e: &Eje, op: &Opciones) {
        let (x, w) = self.tramo(i, e, op);
        self.corrida = match ajuste {
            Ajuste::Centrar | Ajuste::CentrarDentro => x + (w - e.largo) / 2,
            Ajuste::Justo => self.corrida.min(x).max(x + w - e.largo),
        };
        if ajuste != Ajuste::Centrar {
            self.corrida = self.corrida.clamp(0, (self.total(e, op) - e.largo).max(0));
        }
    }

    pub fn repartir(&mut self, mesa: &Mesa<'_>, en: &mut Vec<(u32, Rect)>) {
        let e = Eje::de(mesa);
        if !self.quieta
            && let Some((i, _)) = self.activa.and_then(|a| self.lugar(a))
            && self.poco_visible(i, &e, mesa.op)
            && mesa.op.columnas_seguir != Seguir::No
        {
            self.traer(i, mesa.op.columnas_ajuste, &e, mesa.op);
        }
        self.acotar(&e, mesa.op);
        let mut x = -self.corrida;
        for (i, c) in self.cintas.iter().enumerate() {
            let w = self.largo_de(i, &e, mesa.op);
            let t = tramos(0, e.fondo, e.s_fondo, c.v.iter().map(|v| v.1));
            en.extend(c.v.iter().zip(t).map(|(v, (y, h))| (v.0, e.rect(mesa.area, x, w, y, h))));
            x += w + e.s;
        }
    }

    fn poco_visible(&self, i: usize, e: &Eje, op: &Opciones) -> bool {
        let (x, w) = self.tramo(i, e, op);
        let visto = ((x + w - self.corrida).min(e.largo) - (x - self.corrida).max(0)).max(0);
        i64::from(visto) * 1000 < i64::from(w) * i64::from(op.columnas_visible) || visto == 0
    }

    pub fn enfocada(&mut self, id: u32, aposta: bool, mesa: &Mesa<'_>) -> bool {
        let Some((i, _)) = self.lugar(id) else { return false };
        self.activa = Some(id);
        if self.quieta {
            return false;
        }
        let e = Eje::de(mesa);
        let mover = match mesa.op.columnas_seguir {
            Seguir::No => false,
            Seguir::Aposta => aposta || self.poco_visible(i, &e, mesa.op),
            Seguir::Si => self.poco_visible(i, &e, mesa.op),
        };
        let antes = self.corrida;
        if mover {
            self.traer(i, mesa.op.columnas_ajuste, &e, mesa.op);
        }
        self.corrida != antes
    }

    pub fn empujar(&mut self, id: u32, lados: u8, dx: i32, dy: i32, mesa: &Mesa<'_>) {
        let Some((i, j)) = self.lugar(id) else { return };
        let e = Eje::de(mesa);
        let (a_lo_largo, a_lo_fondo) = if e.de_pie { (dy, dx) } else { (dx, dy) };
        let fin = |de_pie: bool| if de_pie { lado::ABAJO } else { lado::DERECHA };
        let inicio = |de_pie: bool| if de_pie { lado::ARRIBA } else { lado::IZQUIERDA };
        if lados & (fin(e.de_pie) | inicio(e.de_pie)) != 0 && e.largo > 0 && self.cintas.len() > 1 {
            let crece = if lados & fin(e.de_pie) != 0 { a_lo_largo } else { -a_lo_largo };
            let antes = self.largo_de(i, &e, mesa.op);
            let c = &mut self.cintas[i];
            c.ancho = (c.ancho + crece * 1000 / e.largo).clamp(100, 1000);
            // El borde que no se arrastra se queda en su sitio.
            if (lados & inicio(e.de_pie) != 0) != e.al_reves {
                self.corrida += self.largo_de(i, &e, mesa.op) - antes;
            }
        }
        let (fin, inicio) = (fin(!e.de_pie), inicio(!e.de_pie));
        if lados & (fin | inicio) != 0 {
            let hacia_fin = lados & fin != 0;
            let c = &mut self.cintas[i].v;
            let vecina = if hacia_fin { Some(j + 1).filter(|k| *k < c.len()) } else { j.checked_sub(1) };
            if let Some(k) = vecina {
                let total = c.iter().map(|v| v.1).sum();
                let (mut uno, mut otro) = (c[j].1, c[k].1);
                pasar_peso(&mut uno, &mut otro, if hacia_fin { a_lo_fondo } else { -a_lo_fondo }, e.fondo, total);
                (c[j].1, c[k].1) = (uno, otro);
            }
        }
    }

    /// Las columnas `desde..hasta` se reparten la pantalla entera.
    fn encajar(&mut self, desde: usize, hasta: usize, e: &Eje, op: &Opciones) {
        let n = hasta.saturating_sub(desde) as i32;
        if n <= 0 {
            return;
        }
        let total: i32 = self.cintas[desde..hasta].iter().map(|c| c.ancho).sum::<i32>().max(1);
        for c in &mut self.cintas[desde..hasta] {
            c.ancho = (i64::from(c.ancho) * 1000 / i64::from(total)).clamp(100, 1000) as i32;
        }
        self.corrida = self.tramo(desde, e, op).0;
    }

    fn separar(&mut self, i: usize, j: usize, antes: bool, op: &Opciones) {
        if self.cintas[i].v.len() < 2 {
            return;
        }
        let (id, _) = self.cintas[i].v.remove(j);
        let donde = if antes { i } else { i + 1 };
        self.cintas.insert(donde, Columna { ancho: op.columnas_ancho, v: alloc::vec![(id, PESO)] });
    }

    fn juntar(&mut self, i: usize, j: usize, con: usize) {
        if con >= self.cintas.len() || con == i {
            return;
        }
        let v = self.cintas[i].v.remove(j);
        self.cintas[con].v.push((v.0, PESO));
        if self.cintas[i].v.is_empty() {
            self.cintas.remove(i);
        }
    }

    pub fn mensaje(&mut self, id: u32, que: &str, resto: &[&str], mesa: &Mesa<'_>) -> Result<Efecto, String> {
        let Some((i, j)) = self.lugar(id) else { return Ok(Efecto::Nada) };
        let (op, e, n) = (mesa.op, Eje::de(mesa), self.cintas.len());
        self.activa = Some(id);
        match que {
            "centrar" => self.traer(i, Ajuste::Centrar, &e, op),
            "a_la_vista" => self.traer(i, Ajuste::Justo, &e, op),
            "ancho" => match resto {
                ["+lista"] | ["-lista"] => {
                    let hoy = self.cintas[i].ancho;
                    let l = &op.columnas_anchos;
                    let otro = if resto[0] == "+lista" {
                        l.iter().find(|a| **a > hoy + 5).or(l.first())
                    } else {
                        l.iter().rev().find(|a| **a < hoy - 5).or(l.last())
                    };
                    self.cintas[i].ancho = otro.copied().unwrap_or(hoy);
                }
                ["todas", v] => {
                    let (v, _) = cambio(&[*v])?;
                    self.cintas.iter_mut().for_each(|c| c.ancho = v.clamp(100, 1000));
                }
                v => {
                    let (v, exacta) = cambio(v)?;
                    let c = &mut self.cintas[i];
                    c.ancho = if exacta { v } else { c.ancho + v }.clamp(100, 1000);
                }
            },
            "juntar" if i > 0 => self.juntar(i, j, i - 1),
            "juntar" => {}
            "juntar_o_separar" => {
                let antes = match resto {
                    ["anterior"] => true,
                    ["siguiente"] => false,
                    _ => return Err(String::from("`juntar_o_separar` lleva `anterior` o `siguiente`")),
                };
                if self.cintas[i].v.len() > 1 {
                    self.separar(i, j, antes, op);
                } else if antes && i > 0 {
                    self.juntar(i, j, i - 1);
                } else if !antes {
                    self.juntar(i, j, i + 1);
                }
            }
            "separar" => {
                let (x, w) = self.tramo(i, &e, op);
                let antes = x + w / 2 - self.corrida < e.largo / 2;
                self.separar(i, j, antes, op);
            }
            "promover" => self.separar(i, j, false, op),
            "ajustar" => {
                let visibles = |s: &Columnas| {
                    let se_ve = |k: &usize| {
                        let (x, w) = s.tramo(*k, &e, op);
                        x + w - s.corrida > 0 && x - s.corrida < e.largo
                    };
                    ((0..n).find(se_ve).unwrap_or(i), (0..n).rev().find(se_ve).map_or(i + 1, |k| k + 1))
                };
                match resto {
                    ["activa"] => self.encajar(i, i + 1, &e, op),
                    ["todas"] => self.encajar(0, n, &e, op),
                    ["visibles"] => {
                        let (a, b) = visibles(self);
                        self.encajar(a, b, &e, op);
                    }
                    ["hasta_el_final"] => self.encajar(i, n, &e, op),
                    ["hasta_el_principio"] => self.encajar(0, i + 1, &e, op),
                    ["crecer"] => {
                        // Lo que las demás a la vista dejan libre.
                        let (a, b) = visibles(self);
                        let otras: i32 = (a..b).filter(|k| *k != i).map(|k| self.cintas[k].ancho).sum();
                        if otras < 1000 {
                            self.cintas[i].ancho = (1000 - otras).max(self.cintas[i].ancho);
                            self.corrida = self.tramo(a, &e, op).0;
                        }
                    }
                    _ => return Err(String::from("`ajustar` lleva activa, visibles, todas, hasta_el_final, hasta_el_principio o crecer")),
                }
            }
            "foco" => {
                let d = resto.first().and_then(|d| Direccion::de(d)).ok_or("`foco` lleva una dirección")?;
                let otra = self.hacia(i, j, d, &e, op.columnas_foco_da_vuelta);
                self.traer_a(otra, &e, op);
                return Ok(otra.map_or(Efecto::Nada, Efecto::Enfocar));
            }
            "quieta" => {
                self.quieta = match resto {
                    [] => !self.quieta,
                    ["si"] => true,
                    ["no"] => false,
                    _ => return Err(String::from("`quieta` lleva `si`, `no` o nada")),
                }
            }
            "correr" => match resto {
                ["+columna"] | ["-columna"] => {
                    let k = if resto[0] == "+columna" { (i + 1).min(n - 1) } else { i.saturating_sub(1) };
                    let otra = self.cintas[k].v[0].0;
                    self.traer(k, op.columnas_ajuste, &e, op);
                    return Ok(Efecto::Enfocar(otra));
                }
                [p] => {
                    let p: i32 = p.parse().map_err(|_| format!("«{}» no es un número de puntos", p))?;
                    self.correr(p, mesa);
                }
                _ => return Err(String::from("`correr` lleva puntos (`+200`), `+columna` o `-columna`")),
            },
            "cambiar" => {
                let mas = match resto {
                    ["derecha"] | ["abajo"] => !e.al_reves,
                    ["izquierda"] | ["arriba"] => e.al_reves,
                    _ => return Err(String::from("`cambiar` lleva `izquierda` o `derecha`")),
                };
                let otra = match (mas, op.columnas_cambio_da_vuelta) {
                    (true, _) if i + 1 < n => i + 1,
                    (false, _) if i > 0 => i - 1,
                    (true, true) => 0,
                    (false, true) => n - 1,
                    _ => i,
                };
                self.cintas.swap(i, otra);
                self.traer(otra, op.columnas_ajuste, &e, op);
            }
            otro => return Err(desconocido(otro, "columnas")),
        }
        Ok(Efecto::Nada)
    }

    fn traer_a(&mut self, otra: Option<u32>, e: &Eje, op: &Opciones) {
        if let Some((k, _)) = otra.and_then(|o| self.lugar(o)) {
            self.traer(k, op.columnas_ajuste, e, op);
        }
    }

    /// Corre la cinta esos puntos (un gesto, un mensaje).
    pub fn correr(&mut self, puntos: i32, mesa: &Mesa<'_>) {
        let e = Eje::de(mesa);
        self.corrida = self.corrida.saturating_add(puntos.clamp(-100_000, 100_000));
        let tope = (self.total(&e, mesa.op) - e.largo).max(0);
        self.corrida = self.corrida.clamp(0, tope);
        // Que el foco no la devuelva: manda la que quedó más a la vista.
        let en_medio = (0..self.cintas.len()).find(|k| {
            let (x, w) = self.tramo(*k, &e, mesa.op);
            x + w - self.corrida > e.largo / 2
        });
        self.activa = en_medio.map(|k| self.cintas[k].v[0].0);
    }

    /// La que más se ve en el centro.
    pub fn en_medio(&self) -> Option<u32> {
        self.activa
    }

    fn hacia(&self, i: usize, j: usize, d: Direccion, e: &Eje, vuelta: bool) -> Option<u32> {
        let horizontal = matches!(d, Direccion::Izquierda | Direccion::Derecha);
        let mas = matches!(d, Direccion::Derecha | Direccion::Abajo);
        let n = self.cintas.len();
        if horizontal == e.de_pie {
            let c = &self.cintas[i].v;
            let k = if mas { j + 1 } else { j.checked_sub(1)? };
            return c.get(k).map(|v| v.0);
        }
        let mas = mas != e.al_reves;
        let k = match mas {
            true if i + 1 < n => i + 1,
            false if i > 0 => i - 1,
            _ if !vuelta || n < 2 => return None,
            true => 0,
            false => n - 1,
        };
        let c = &self.cintas[k].v;
        c.get(j.min(c.len() - 1)).map(|v| v.0)
    }
}
