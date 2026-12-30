//! El maestro: una ventana (o varias) con lo grande y las demás en una pila.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;

use super::{DondeNueva, Efecto, Estado, Lado, Mesa, Opciones, cambio, desconocido, pasar_peso, tramos};
use crate::gestor::lado;

/// Cada ventana y su peso dentro de su lado.
#[derive(Clone, Debug)]
pub struct Maestro {
    lista: Vec<(u32, i32)>,
    /// Las primeras son maestras.
    maestras: usize,
    /// Las que puso un mensaje o el ratón; si no, las de la configuración.
    razon: Option<i32>,
    lado: Option<Lado>,
    /// La de la pila que tenía el foco antes de ir a la maestra.
    antes: Option<u32>,
}

const PESO: i32 = 1000;

impl Maestro {
    pub fn de(ids: Vec<u32>) -> Maestro {
        Maestro { lista: ids.into_iter().map(|i| (i, PESO)).collect(), maestras: 1, razon: None, lado: None, antes: None }
    }

    pub fn ids(&self) -> Vec<u32> {
        self.lista.iter().map(|v| v.0).collect()
    }

    pub fn cada(&mut self, f: impl Fn(&mut u32)) {
        self.lista.iter_mut().for_each(|v| f(&mut v.0));
    }

    fn lugar(&self, id: u32) -> Option<usize> {
        self.lista.iter().position(|v| v.0 == id)
    }

    fn cuantas_maestras(&self) -> usize {
        self.maestras.clamp(1, self.lista.len().max(1))
    }

    pub fn insertar(&mut self, id: u32, junto: Option<u32>, op: &Opciones) {
        let j = junto.and_then(|j| self.lugar(j));
        let maestra = match op.maestro_nueva {
            Estado::Maestra => true,
            Estado::Pila => false,
            Estado::Hereda => j.is_some_and(|j| j < self.cuantas_maestras()),
        };
        let m = self.cuantas_maestras().min(self.lista.len());
        let i = match (op.maestro_junto, j) {
            (DondeNueva::Antes, Some(j)) if (j < m) == maestra => j,
            (DondeNueva::Despues, Some(j)) if (j < m) == maestra => (j + 1).max(if maestra { 0 } else { m }),
            _ if maestra => 0,
            _ if op.maestro_arriba => m,
            _ => self.lista.len(),
        };
        self.lista.insert(i.min(self.lista.len()), (id, PESO));
    }

    pub fn insertar_en(&mut self, id: u32, junto: u32, antes: bool) {
        let i = self.lugar(junto).map_or(self.lista.len(), |i| i + usize::from(!antes));
        self.lista.insert(i, (id, PESO));
    }

    pub fn quitar(&mut self, id: u32) {
        if self.lugar(id).is_some_and(|i| i < self.maestras) && self.maestras > 1 {
            self.maestras -= 1;
        }
        self.lista.retain(|v| v.0 != id);
        self.antes = self.antes.filter(|a| *a != id);
    }

    /// El lado de las maestras, contando cuántas hay en la pila.
    fn lado(&self, op: &Opciones) -> Lado {
        let l = self.lado.unwrap_or(op.maestro_lado);
        let pila = self.lista.len().saturating_sub(self.cuantas_maestras());
        if l == Lado::Centro && pila < op.maestro_centro_minimo { op.maestro_centro_si_no } else { l }
    }

    /// Pone unas ventanas en `r`, unas sobre otras o lado a lado.
    fn poner(v: &[(u32, i32)], r: Rect, apiladas: bool, s: (i32, i32), en: &mut Vec<(u32, Rect)>) {
        let pesos = v.iter().map(|x| x.1);
        if apiladas {
            let t = tramos(r.y, r.alto, s.1, pesos);
            en.extend(v.iter().zip(t).map(|(x, (y, h))| (x.0, Rect::nuevo(r.x, y, r.ancho, h))));
        } else {
            let t = tramos(r.x, r.ancho, s.0, pesos);
            en.extend(v.iter().zip(t).map(|(x, (p, w))| (x.0, Rect::nuevo(p, r.y, w, r.alto))));
        }
    }

    pub fn repartir(&self, mesa: &Mesa<'_>, en: &mut Vec<(u32, Rect)>) {
        let (a, s, op) = (mesa.area, mesa.separacion, mesa.op);
        let m = self.cuantas_maestras().min(self.lista.len());
        let (maestras, pila) = self.lista.split_at(m);
        let l = self.lado(op);
        // Con el lado a izquierda o derecha, todo se apila.
        let de_pie = !matches!(l, Lado::Arriba | Lado::Abajo);
        let juntas = de_pie != op.maestro_divididas;
        if pila.is_empty() && !op.maestro_en_su_lugar {
            return Self::poner(maestras, a, juntas, s, en);
        }
        let razon = i64::from(self.razon.unwrap_or(op.maestro_razon));
        let (largo, sep) = if de_pie { (a.ancho, s.0) } else { (a.alto, s.1) };
        if l == Lado::Centro {
            let grande = (i64::from(largo - 2 * sep).max(0) * razon / 1000) as i32;
            let costado = (largo - 2 * sep - grande) / 2;
            let centro = Rect::nuevo(a.x + costado + sep, a.y, grande, a.alto);
            Self::poner(maestras, centro, juntas, s, en);
            // La pila va alternando a la derecha y a la izquierda.
            let derecha: Vec<(u32, i32)> = pila.iter().step_by(2).copied().collect();
            let izquierda: Vec<(u32, i32)> = pila.iter().skip(1).step_by(2).copied().collect();
            Self::poner(&derecha, Rect::nuevo(centro.derecha() + sep, a.y, a.derecha() - centro.derecha() - sep, a.alto), true, s, en);
            return Self::poner(&izquierda, Rect::nuevo(a.x, a.y, costado, a.alto), true, s, en);
        }
        let grande = (i64::from((largo - sep).max(0)) * razon / 1000) as i32;
        let chico = (largo - sep - grande).max(0);
        let (de_maestras, de_pila) = match l {
            Lado::Derecha => (Rect::nuevo(a.x + chico + sep, a.y, grande, a.alto), Rect::nuevo(a.x, a.y, chico, a.alto)),
            Lado::Arriba => (Rect::nuevo(a.x, a.y, a.ancho, grande), Rect::nuevo(a.x, a.y + grande + sep, a.ancho, chico)),
            Lado::Abajo => (Rect::nuevo(a.x, a.y + chico + sep, a.ancho, grande), Rect::nuevo(a.x, a.y, a.ancho, chico)),
            _ => (Rect::nuevo(a.x, a.y, grande, a.alto), Rect::nuevo(a.x + grande + sep, a.y, chico, a.alto)),
        };
        Self::poner(maestras, de_maestras, juntas, s, en);
        Self::poner(pila, de_pila, de_pie, s, en);
    }

    pub fn empujar(&mut self, id: u32, lados: u8, dx: i32, dy: i32, mesa: &Mesa<'_>) {
        let Some(i) = self.lugar(id) else { return };
        let (op, l) = (mesa.op, self.lado(mesa.op));
        let m = self.cuantas_maestras();
        let maestra = i < m;
        let de_pie = !matches!(l, Lado::Arriba | Lado::Abajo);
        let (d, largo) = if de_pie { (dx, mesa.area.ancho) } else { (dy, mesa.area.alto) };
        let toca = if de_pie { lado::IZQUIERDA | lado::DERECHA } else { lado::ARRIBA | lado::ABAJO };
        if lados & toca != 0 && self.lista.len() > m && largo > 0 {
            // Crece hacia donde está la pila; en el centro, hacia los dos lados.
            let hacia_fin = lados & (lado::DERECHA | lado::ABAJO) != 0;
            let signo = match l {
                Lado::Centro if maestra => 2 * if hacia_fin { 1 } else { -1 },
                Lado::Centro => 2 * if hacia_fin { -1 } else { 1 },
                Lado::Izquierda | Lado::Arriba => 1,
                Lado::Derecha | Lado::Abajo => -1,
            };
            let razon = self.razon.unwrap_or(op.maestro_razon);
            self.razon = Some((razon + signo * d * 1000 / largo).clamp(50, 950));
        }
        // Dentro de su lado, con la vecina de ese borde.
        let (d, largo, otros) =
            if de_pie { (dy, mesa.area.alto, lado::ARRIBA | lado::ABAJO) } else { (dx, mesa.area.ancho, lado::IZQUIERDA | lado::DERECHA) };
        if lados & otros == 0 {
            return;
        }
        let hacia_fin = lados & (lado::ABAJO | lado::DERECHA) != 0;
        let paso = if l == Lado::Centro && !maestra { 2 } else { 1 };
        let (desde, hasta) = if maestra { (0, m) } else { (m, self.lista.len()) };
        let vecina = |hacia_fin: bool| if hacia_fin { Some(i + paso).filter(|v| *v < hasta) } else { i.checked_sub(paso).filter(|v| *v >= desde) };
        let (v, crece) = match vecina(hacia_fin) {
            Some(v) => (v, if hacia_fin { d } else { -d }),
            None if !op.maestro_estirar_listo => match vecina(!hacia_fin) {
                Some(v) => (v, if hacia_fin { d } else { -d }),
                None => return,
            },
            None => return,
        };
        let total: i32 = self.lista[desde..hasta].iter().map(|x| x.1).sum::<i32>() / paso as i32;
        let (mut uno, mut otro) = (self.lista[i].1, self.lista[v].1);
        pasar_peso(&mut uno, &mut otro, crece, largo, total.max(1));
        (self.lista[i].1, self.lista[v].1) = (uno, otro);
    }

    /// Deja a `id` donde estaba la maestra y a la maestra donde estaba ella.
    fn con_maestra(&mut self, i: usize) {
        self.lista.swap(0, i);
    }

    pub fn mensaje(&mut self, id: u32, que: &str, resto: &[&str], op: &Opciones) -> Result<Efecto, String> {
        let i = self.lugar(id).unwrap_or(0);
        let m = self.cuantas_maestras();
        match que {
            "agregar_maestra" => self.maestras = (m + 1).min(self.lista.len()),
            "quitar_maestra" => self.maestras = m.saturating_sub(1).max(1),
            "proporcion" => {
                let (v, exacta) = cambio(resto)?;
                let antes = if exacta { 0 } else { self.razon.unwrap_or(op.maestro_razon) };
                self.razon = Some((antes + v).clamp(50, 950));
            }
            "enfocar_maestra" => {
                let modo = resto.first().copied().unwrap_or("auto");
                let primera = self.lista[0].0;
                let en_maestra = i < m;
                return Ok(match modo {
                    "maestra" => Efecto::Enfocar(primera),
                    "auto" | "anterior" if en_maestra => {
                        let vuelta = self.antes.filter(|_| modo == "anterior").and_then(|a| self.lugar(a)).or((self.lista.len() > m).then_some(m));
                        vuelta.map_or(Efecto::Nada, |v| Efecto::Enfocar(self.lista[v].0))
                    }
                    "auto" | "anterior" => {
                        self.antes = Some(id);
                        Efecto::Enfocar(primera)
                    }
                    otro => return Err(format!("«{}» no vale en `enfocar_maestra`: maestra, auto o anterior", otro)),
                });
            }
            "lado" => {
                const VUELTA: [Lado; 5] = [Lado::Izquierda, Lado::Arriba, Lado::Derecha, Lado::Abajo, Lado::Centro];
                let hoy = self.lado.unwrap_or(op.maestro_lado);
                let en = |l: &[Lado], paso: usize| {
                    let k = l.iter().position(|x| *x == hoy).map_or(0, |k| (k + paso) % l.len());
                    l.get(k).copied()
                };
                self.lado = match resto {
                    ["siguiente"] => en(&VUELTA, 1),
                    ["anterior"] => en(&VUELTA, VUELTA.len() - 1),
                    ["ciclo"] => en(&VUELTA, 1),
                    ["ciclo", varios @ ..] => {
                        let l: Option<Vec<Lado>> = varios.iter().map(|v| Lado::de(v)).collect();
                        en(&l.ok_or("los lados son izquierda, arriba, derecha, abajo y centro")?, 1)
                    }
                    [uno] => Some(Lado::de(uno).ok_or_else(|| format!("«{}» no es un lado", uno))?),
                    _ => return Err(String::from("falta el lado: izquierda, arriba, derecha, abajo, centro, siguiente, anterior o ciclo")),
                };
            }
            "rodar_siguiente" => {
                self.lista.rotate_left(1);
                return Ok(Efecto::Enfocar(self.lista[if i < m { i } else { 0 }].0));
            }
            "rodar_anterior" => {
                self.lista.rotate_right(1);
                return Ok(Efecto::Enfocar(self.lista[if i < m { i } else { 0 }].0));
            }
            "intercambiar_maestra" => {
                let en_maestra = i < m;
                if en_maestra && resto.contains(&"ignorar_maestra") || self.lista.len() < 2 {
                    return Ok(Efecto::Nada);
                }
                let foco = resto.iter().find(|r| **r != "ignorar_maestra").copied().unwrap_or("auto");
                // Con la maestra, la que sube es la primera de la pila.
                let otra = if en_maestra { m.min(self.lista.len() - 1) } else { i };
                self.con_maestra(otra);
                return Ok(match foco {
                    "maestra" => Efecto::Enfocar(self.lista[0].0),
                    "pila" => Efecto::Enfocar(self.lista[otra].0),
                    "auto" => Efecto::Enfocar(if en_maestra { self.lista[0].0 } else { id }),
                    otro => return Err(format!("«{}» no vale en `intercambiar_maestra`: maestra, pila o auto", otro)),
                });
            }
            otro => return Err(desconocido(otro, "maestro")),
        }
        Ok(Efecto::Nada)
    }
}
