//! Las pestañas y sus divisiones: dónde va cada una, abrir, cerrar y moverse.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;

use super::Terminal;
use super::acomodos::{Direccion, Nodo, Reparto, vecina};

#[derive(Debug)]
pub struct Pestana {
    pub id: u32,
    pub nombre: Option<String>,
    /// Las divisiones, en el orden de los acomodos.
    pub ids: Vec<u32>,
    pub activo: u32,
    /// Las ya usadas, la última al final.
    usadas: Vec<u32>,
    pub arbol: Option<Nodo>,
    pub acomodo: String,
    pub acomodo_antes: String,
    pub sesgo: i32,
    pub completas: usize,
    pub espejo: bool,
    /// El peso de cada una en las filas y columnas (100 si no está).
    pub pesos: Vec<(u32, i32)>,
    /// A lo ancho (`true`) o a lo alto está maximizada la activa.
    pub maximizada: Option<bool>,
}

impl Pestana {
    pub fn activar(&mut self, id: u32) {
        if self.activo != id && self.ids.contains(&id) {
            self.usadas.retain(|x| *x != self.activo && *x != id);
            self.usadas.push(self.activo);
            self.activo = id;
        }
    }

    fn peso(&self, id: u32) -> i32 {
        self.pesos.iter().find(|p| p.0 == id).map_or(100, |p| p.1)
    }

    pub fn repartir(&self, area: Rect) -> Vec<(u32, Rect)> {
        let peso = |i| self.peso(i);
        Reparto {
            acomodo: &self.acomodo,
            ids: &self.ids,
            activo: self.activo,
            arbol: self.arbol.as_ref(),
            sesgo: self.sesgo,
            completas: self.completas,
            espejo: self.espejo,
            peso: &peso,
        }
        .de(area)
    }
}

impl Terminal<'_> {
    pub(super) fn px(&self, n: i32) -> i32 {
        (i64::from(n) * i64::from(self.app.estilos.escala) / 100) as i32
    }

    /// Cambia de pestaña y recuerda de cuál se vino.
    pub(super) fn ir_pestana(&mut self, i: usize) {
        if i >= self.pestanas.len() || i == self.actual {
            return;
        }
        if let Some(t) = self.pestanas.get(self.actual) {
            let id = t.id;
            self.usadas.retain(|x| *x != id);
            self.usadas.push(id);
        }
        self.actual = i;
        self.medir = true;
        self.toda_de_nuevo();
    }

    pub(super) fn pestana_nueva(&mut self, perfil: &str, orden: Vec<String>, directorio: &str) {
        if let Some(panel) = self.crear_panel(perfil, orden, directorio) {
            self.pestana_con(perfil, panel);
        }
    }

    /// Una pestaña con una división ya abierta.
    pub(super) fn pestana_con(&mut self, perfil: &str, panel: u32) {
        let op = self.opciones_de(perfil);
        let d = &op.divisiones;
        let acomodo = d.acomodos.first().cloned().unwrap_or_else(|| String::from("divisiones"));
        let id = self.siguiente;
        self.siguiente += 1;
        let t = Pestana {
            id,
            nombre: None,
            ids: alloc::vec![panel],
            activo: panel,
            usadas: Vec::new(),
            arbol: Some(Nodo::Hoja(panel)),
            acomodo,
            acomodo_antes: String::new(),
            sesgo: d.sesgo,
            completas: d.completas,
            espejo: d.espejo,
            pesos: Vec::new(),
            maximizada: None,
        };
        let en = if self.pestanas.is_empty() { 0 } else { self.actual + 1 };
        self.pestanas.insert(en, t);
        if self.pestanas.len() == 1 {
            self.actual = 0;
            (self.medir, self.repintar, self.sucia) = (true, true, true);
        } else {
            self.ir_pestana(en);
        }
    }

    /// Una división más en la pestaña actual.
    pub(super) fn dividir(&mut self, perfil: &str, orden: Vec<String>, directorio: &str, eje: &str) {
        if self.pestanas.is_empty() {
            return self.pestana_nueva(perfil, orden, directorio);
        }
        let junto = self.activo();
        let lado = match eje {
            "horizontal" => true,
            "vertical" => false,
            _ => self.indice(junto).is_none_or(|i| {
                let r = self.paneles[i].marco;
                r.ancho >= r.alto
            }),
        };
        let Some(nuevo) = self.crear_panel(perfil, orden, directorio) else { return };
        let op = self.opciones_de(perfil);
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        let parte = (100 - op.divisiones.sesgo) * 10;
        match &mut t.arbol {
            Some(a) => {
                a.partir(junto, nuevo, lado, parte);
                if op.divisiones.proporcional {
                    a.igualar();
                }
            }
            None => t.arbol = Some(Nodo::Hoja(nuevo)),
        }
        let en = t.ids.iter().position(|x| *x == junto).map_or(t.ids.len(), |i| i + 1);
        t.ids.insert(en, nuevo);
        t.activar(nuevo);
        self.medir = true;
        self.toda_de_nuevo();
    }

    pub(super) fn cerrar_panel(&mut self, id: u32) {
        let Some(i) = self.indice(id) else { return };
        // Soltar su canal le dice al programa que ya no hay terminal.
        let p = self.paneles.remove(i);
        if p.canal.is_some() {
            let _ = self.puerto.cancelar_espera(10 + 2 * u64::from(id));
        }
        if p.corre.is_some() {
            let _ = self.puerto.cancelar_espera(11 + 2 * u64::from(id));
        }
        let iguala = p.op.divisiones.iguala_al_cerrar;
        let Some(k) = self.pestanas.iter().position(|t| t.ids.contains(&id)) else { return };
        let t = &mut self.pestanas[k];
        t.ids.retain(|x| *x != id);
        t.usadas.retain(|x| *x != id);
        t.arbol = t.arbol.take().and_then(|a| a.sin(id));
        if iguala && let Some(a) = &mut t.arbol {
            a.igualar();
        }
        if t.activo == id {
            t.activo = t.usadas.pop().or_else(|| t.ids.last().copied()).unwrap_or(0);
        }
        if t.ids.is_empty() {
            self.quitar_pestana(k);
        }
        self.medir = true;
        self.toda_de_nuevo();
    }

    fn quitar_pestana(&mut self, k: usize) {
        let actual = self.pestanas.get(self.actual).map(|t| t.id);
        let ida = self.pestanas.remove(k);
        self.usadas.retain(|x| *x != ida.id);
        if self.pestanas.is_empty() {
            return;
        }
        let ultimo = self.pestanas.len() - 1;
        let destino = if actual != Some(ida.id) {
            self.pestanas.iter().position(|t| Some(t.id) == actual)
        } else {
            let regla = self.opciones_de("").pestanas.al_cerrar.clone();
            match regla.as_str() {
                "izquierda" => Some(k.saturating_sub(1)),
                "derecha" => Some(k.min(ultimo)),
                "ultima" => Some(ultimo),
                _ => self.usadas.pop().and_then(|id| self.pestanas.iter().position(|t| t.id == id)),
            }
        };
        self.actual = destino.unwrap_or(k.min(ultimo)).min(ultimo);
    }

    fn barra_visible(&mut self) -> bool {
        let op = self.opciones_de("");
        let p = &op.pestanas;
        p.lugar != "no" && p.estilo != "oculta" && self.pestanas.len() >= p.minimo
    }

    /// El área de las divisiones y, de paso, la de la barra de pestañas.
    fn area(&mut self) -> Rect {
        let mut area = Rect::nuevo(0, 0, self.app.v.ancho as i32, self.app.v.alto as i32);
        self.barra_en = Rect::default();
        if self.barra_visible() {
            let op = self.opciones_de("");
            let i = self.tipografia("");
            let alto = self.tipografias[i].1.metrica.alto * op.pestanas.renglones;
            let aire = self.px(op.pestanas.margen_extremos);
            let total = (alto + 2 * aire).min(area.alto / 2);
            let lados = self.px(op.pestanas.margen);
            if op.pestanas.lugar == "arriba" {
                self.barra_en = Rect::nuevo(lados, aire, area.ancho - 2 * lados, total - 2 * aire);
                area = Rect::nuevo(0, total, area.ancho, area.alto - total);
            } else {
                self.barra_en = Rect::nuevo(lados, area.alto - total + aire, area.ancho - 2 * lados, total - 2 * aire);
                area.alto -= total;
            }
        }
        area
    }

    /// Reparte cada pestaña y le dice a cada programa su tamaño.
    pub(super) fn acomodar(&mut self) {
        self.medir = false;
        let area = self.area();
        for k in 0..self.pestanas.len() {
            let rects = self.pestanas[k].repartir(area);
            let n = rects.len();
            let a_la_vista = rects.iter().filter(|r| !r.1.vacio()).count();
            for (id, r) in rects {
                let Some(i) = self.indice(id) else { continue };
                if r.vacio() {
                    let p = &mut self.paneles[i];
                    (p.marco, p.texto, p.titulo_en) = (Rect::default(), Rect::default(), Rect::default());
                    continue;
                }
                let perfil = self.paneles[i].perfil.clone();
                let op = self.paneles[i].op.clone();
                let ti = self.tipografia(&perfil);
                let m = self.tipografias[ti].1.metrica;
                let d = &op.divisiones;
                let sola = a_la_vista == 1;
                let margen = (if sola { d.margen_unica } else { d.margen }).map(|x| self.px(x));
                let relleno = (if sola { d.relleno_unica } else { d.relleno }).map(|x| self.px(x));
                // Arriba, derecha, abajo, izquierda.
                let junto = [r.y > area.y, r.derecha() < area.derecha(), r.abajo() < area.abajo(), r.x > area.x];
                let lado = |k: usize| if d.margen_colapsar && junto[k] { (margen[k] + 1) / 2 } else { margen[k] };
                let marco = Rect::nuevo(r.x + lado(3), r.y + lado(0), r.ancho - lado(3) - lado(1), r.alto - lado(0) - lado(2));
                let g = if d.borde > 0 { self.px(d.borde).max(1) } else { 0 };
                let ver = !sola || d.borde_con_una;
                // Solo rayas: una entre dos, en la de la derecha o la de abajo.
                let borde = |k: usize| if ver && (!d.borde_minimo || d.borde_con_una && sola || junto[k] && (k == 0 || k == 3)) { g } else { 0 };
                let mut dentro = Rect::nuevo(marco.x + borde(3), marco.y + borde(0), marco.ancho - borde(3) - borde(1), marco.alto - borde(0) - borde(2));
                let mut titulo_en = Rect::default();
                if d.barra_titulo != "no" && n >= d.barra_titulo_minimo {
                    let h = m.alto.min(dentro.alto);
                    let y = if d.barra_titulo == "arriba" { dentro.y } else { dentro.abajo() - h };
                    titulo_en = Rect::nuevo(dentro.x, y, dentro.ancho, h);
                    if d.barra_titulo == "arriba" {
                        dentro.y += h;
                    }
                    dentro.alto -= h;
                }
                let ancho = dentro.ancho - relleno[1] - relleno[3];
                let alto = dentro.alto - relleno[0] - relleno[2];
                let columnas = (ancho / m.ancho).clamp(1, 1000);
                let filas = (alto / m.alto).clamp(1, 1000);
                let (mut x, mut y) = (dentro.x + relleno[3], dentro.y + relleno[0]);
                if d.centrado {
                    x += (ancho - columnas * m.ancho).max(0) / 2;
                    y += (alto - filas * m.alto).max(0) / 2;
                }
                let p = &mut self.paneles[i];
                (p.marco, p.titulo_en) = (marco, titulo_en);
                p.texto = Rect::nuevo(x, y, columnas * m.ancho, filas * m.alto);
                p.medir(columnas as u32, filas as u32, (m.ancho as u32, m.alto as u32));
            }
        }
    }

    pub(super) fn activar(&mut self, id: u32) {
        let antes = self.activo();
        if antes == id {
            return;
        }
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        t.activar(id);
        if t.activo != id {
            return;
        }
        if t.acomodo == "apilado" {
            self.medir = true;
        }
        for (cual, tiene) in [(antes, false), (id, true)] {
            if let Some(i) = self.indice(cual) {
                let p = &mut self.paneles[i];
                let v = p.rejilla.foco(tiene);
                p.mandar_todas(v);
                if tiene {
                    (p.campana, p.actividad) = (false, false);
                }
            }
        }
        self.toda_de_nuevo();
    }

    pub(super) fn vecina(&mut self, hacia: Direccion) -> Option<u32> {
        let area = self.area();
        let t = self.pestanas.get(self.actual)?;
        vecina(&t.repartir(area), t.activo, hacia)
    }

    /// La siguiente (o anterior) división de la pestaña.
    pub(super) fn rotar(&mut self, paso: i32) {
        let Some(t) = self.pestanas.get(self.actual) else { return };
        let n = t.ids.len() as i32;
        let i = t.ids.iter().position(|x| *x == t.activo).unwrap_or(0) as i32;
        if n > 0 {
            let id = t.ids[(i + paso).rem_euclid(n) as usize];
            self.activar(id);
        }
    }

    /// Cambia de sitio la activa con `otra`.
    pub(super) fn intercambiar(&mut self, otra: u32) {
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        let uno = t.activo;
        let (Some(a), Some(b)) = (t.ids.iter().position(|x| *x == uno), t.ids.iter().position(|x| *x == otra)) else { return };
        t.ids.swap(a, b);
        if let Some(n) = &mut t.arbol {
            n.cambiar(uno, otra);
        }
        self.medir = true;
        self.toda_de_nuevo();
    }

    pub(super) fn poner_acomodo(&mut self, nombre: &str) {
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        if t.acomodo != nombre {
            t.acomodo_antes = core::mem::replace(&mut t.acomodo, String::from(nombre));
            self.medir = true;
            self.toda_de_nuevo();
        }
    }

    /// Agranda (`pasos` positivos) la división activa en una dirección.
    pub(super) fn redimensionar(&mut self, ancho: bool, pasos: i32) {
        let area = self.area();
        let op = self.op();
        let i = self.tipografia("");
        let m = self.tipografias[i].1.metrica;
        let d = &op.divisiones;
        let puntos = if ancho { d.paso_columnas * m.ancho } else { d.paso_renglones * m.alto };
        let largo = if ancho { area.ancho } else { area.alto }.max(1);
        let Some(t) = self.pestanas.get_mut(self.actual) else { return };
        let milesimas = pasos.clamp(-100, 100) * puntos * 1000 / largo;
        let id = t.activo;
        match t.acomodo.as_str() {
            "divisiones" => {
                if let Some(a) = &mut t.arbol {
                    a.estirar(id, ancho, milesimas);
                }
            }
            a @ ("alto" | "ancho") if (a == "alto") == ancho => {
                let grande = t.ids.iter().position(|x| *x == id).is_some_and(|i| i < t.completas);
                let n = if grande { milesimas } else { -milesimas } / 10;
                t.sesgo = (t.sesgo + if n == 0 { pasos.signum() * if grande { 1 } else { -1 } } else { n }).clamp(10, 90);
            }
            _ => {
                let nuevo = (t.peso(id) + pasos * 10).clamp(20, 1000);
                t.pesos.retain(|p| p.0 != id);
                t.pesos.push((id, nuevo));
            }
        }
        self.medir = true;
        self.toda_de_nuevo();
    }
}
