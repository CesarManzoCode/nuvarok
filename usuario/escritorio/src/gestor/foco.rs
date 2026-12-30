//! Quién tiene el foco del teclado y cómo pasa de una a otra.

use alloc::vec::Vec;

use dibujo::Rect;

use super::*;
use crate::atajos::{Con, Selector};
use crate::conducta::BajoCompleta;

/// Cuánto comparten de orilla dos que se tocan por ese lado.
fn orilla_comun(de: Rect, otro: Rect, d: Direccion) -> i32 {
    let (a, b) = match d {
        Direccion::Izquierda | Direccion::Derecha => (de.y.max(otro.y), de.abajo().min(otro.abajo())),
        Direccion::Arriba | Direccion::Abajo => (de.x.max(otro.x), de.derecha().min(otro.derecha())),
    };
    (b - a).max(0)
}

fn opuesta(d: Direccion) -> Direccion {
    match d {
        Direccion::Izquierda => Direccion::Derecha,
        Direccion::Derecha => Direccion::Izquierda,
        Direccion::Arriba => Direccion::Abajo,
        Direccion::Abajo => Direccion::Arriba,
    }
}

impl Gestor {
    pub fn foco(&self) -> Option<u32> {
        self.espacios.get(self.actual)?.historia.last().copied()
    }

    /// Anota dónde estaba el puntero en la que va a perder el foco.
    pub(super) fn dejar_foco(&mut self) {
        let (x, y) = self.puntero;
        if let Some(v) = self.foco().and_then(|f| self.ventana_mut(f)) {
            v.puntero = v.marco.contiene(x, y).then_some((x - v.marco.x, y - v.marco.y));
        }
    }

    pub(super) fn recordar(&mut self, id: u32) {
        self.recientes.retain(|x| *x != id);
        self.recientes.push(id);
    }

    /// Lo que pasa cuando el foco ya está donde va.
    pub(super) fn al_enfocar(&mut self, aposta: bool, ahora: u64) {
        let Some(id) = self.foco() else { return };
        self.recordar(id);
        let Some(v) = self.ventana_mut(id) else { return };
        v.urgente = false;
        if v.flotante {
            return;
        }
        let n = v.espacio;
        if !self.espacios[n].acomodo.corre() {
            return;
        }
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        let corrio = self.con_mesa(n, |mesa| acomodo.enfocada(id, aposta, mesa));
        self.espacios[n].acomodo = acomodo;
        if corrio {
            self.acomodar(ahora);
        }
    }

    pub fn enfocar(&mut self, id: u32, ahora: u64) {
        self.enfocar_con(id, true, ahora);
    }

    /// `aposta`: con un clic o un atajo, y no por pasar el ratón.
    pub fn enfocar_con(&mut self, id: u32, aposta: bool, ahora: u64) {
        if self.ventana(id).is_some_and(|v| v.minimizada) {
            self.restaurar(id, ahora);
            return;
        }
        // La escondida de un grupo pasa a ser su pestaña activa.
        if let Some(v) = self.ventana(id)
            && v.escondida
        {
            let Some((g, i)) = v.grupo.and_then(|g| Some((g, self.grupo(g)?.lugar(id)?))) else { return };
            self.ir_a_pestana(g, i, ahora);
        }
        // Mientras un diálogo suyo esté abierto, el foco es de él.
        let id = if self.conducta.madre_bloqueada {
            self.ventanas.iter().rev().find(|v| v.dialogo && v.madre == Some(id) && !v.minimizada).map_or(id, |v| v.id)
        } else {
            id
        };
        let Some(v) = self.ventana(id) else { return };
        if v.aspecto.sin_foco == Some(true) {
            return;
        }
        let (espacio, flotante, dialogo) = (v.espacio, v.flotante, v.dialogo);
        let foco = self.foco();
        if foco == Some(id) && self.actual == espacio {
            if flotante {
                self.poner_al_frente(id, true);
            }
            self.al_enfocar(aposta, ahora);
            return;
        }
        if let Some(f) = foco.and_then(|f| self.ventana(f))
            && f.aspecto.mantener_foco == Some(true)
            && self.a_la_vista(f.id)
            && !dialogo
        {
            return;
        }
        let tapada = self.completa_de(espacio).filter(|c| *c != id && !dialogo);
        let tapada = tapada.or_else(|| {
            let sola = self.ventanas.iter().find(|v| v.espacio == espacio && v.maximizada && !v.escondida && !v.minimizada)?;
            (sola.id != id && !flotante).then_some(sola.id)
        });
        if let Some(c) = tapada {
            let cubria = self.ventana(c).map(|v| (v.completa, v.maximizada)).unwrap_or_default();
            match self.conducta.bajo_completa {
                BajoCompleta::Ignorar => return,
                BajoCompleta::Salir => self.destapar(espacio),
                BajoCompleta::Relevar => {
                    self.destapar(espacio);
                    if let Some(v) = self.ventana_mut(id) {
                        (v.completa, v.maximizada) = cubria;
                    }
                }
            }
        }
        self.dejar_foco();
        self.ir_a(espacio, ahora);
        let h = &mut self.espacios[espacio].historia;
        h.retain(|x| *x != id);
        h.push(id);
        if flotante {
            self.poner_al_frente(id, true);
        }
        self.al_enfocar(aposta, ahora);
        if tapada.is_some() {
            self.acomodar(ahora);
        }
    }

    /// Un programa pide el foco para una suya: se le da, o queda llamando la atención.
    pub fn pedir_foco(&mut self, id: u32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.aspecto.enfocar_al_pedir.unwrap_or(self.conducta.al_pedir) {
            self.enfocar(id, ahora);
        } else if self.foco() != Some(id)
            && let Some(v) = self.ventana_mut(id)
        {
            v.urgente = true;
        }
    }

    /// Las que se ven, sin contar a `salvo`, que tienen ese punto; la de más arriba.
    pub(super) fn bajo(&self, x: i32, y: i32, salvo: Option<u32>) -> Option<u32> {
        let w = &self.vistas[self.vista_en(x, y).unwrap_or(self.activa)];
        [w.especial, Some(w.espacio)].into_iter().flatten().find_map(|n| {
            let vision = self.vision(n);
            [1, 0].into_iter().find_map(|capa| {
                let suyas = self.ventanas.iter().rev().filter(|v| v.espacio == n && vision.capa(v) == Some(capa));
                suyas.filter(|v| Some(v.id) != salvo && v.marco.contiene(x, y)).map(|v| v.id).next()
            })
        })
    }

    /// Cuál dice un selector.
    pub fn seleccionar(&self, s: &Selector) -> Option<u32> {
        // Entre varias, la que tuvo el foco más tarde.
        let buscar = |f: &dyn Fn(&Ventana) -> bool| self.recientes.iter().rev().filter_map(|id| self.ventana(*id)).find(|v| f(v)).map(|v| v.id);
        match s {
            Selector::Activa => self.foco(),
            Selector::Id(id) => self.ventana(*id).map(|v| v.id),
            Selector::Programa(p) => buscar(&|v| p.casa(&v.programa)),
            Selector::Titulo(p) => buscar(&|v| p.casa(&v.titulo)),
            Selector::Etiqueta(p) => buscar(&|v| v.etiquetas.iter().any(|e| p.casa(e))),
            Selector::Flotante => buscar(&|v| v.espacio == self.actual && v.flotante && !v.minimizada && !v.escondida),
            Selector::Mosaico => buscar(&|v| v.espacio == self.actual && !v.flotante && !v.minimizada && !v.escondida),
            Selector::BajoElPuntero => self.bajo(self.puntero.0, self.puntero.1, None),
        }
    }

    /// La que tuvo el foco antes que la de ahora.
    pub fn enfocar_ultima(&mut self, ahora: u64) {
        let foco = self.foco();
        let otra = self.recientes.iter().rev().find(|x| Some(**x) != foco && self.ventana(**x).is_some_and(|v| !v.minimizada)).copied();
        if let Some(id) = otra {
            self.enfocar(id, ahora);
        }
    }

    pub fn enfocar_urgente(&mut self, ahora: u64) {
        match self.ventanas.iter().find(|v| v.urgente).map(|v| v.id) {
            Some(id) => self.enfocar(id, ahora),
            None => self.enfocar_ultima(ahora),
        }
    }

    /// El foco pasa a la ventana siguiente, del espacio que sea.
    pub fn siguiente(&mut self, ahora: u64) {
        let mut ids: Vec<(usize, u32)> = self.ventanas.iter().filter(|v| !v.escondida).map(|v| (v.espacio, v.id)).collect();
        ids.sort_unstable();
        let actual = self.foco();
        let i = ids.iter().position(|x| Some(x.1) == actual);
        let otra = i.map_or(ids.first(), |i| ids.get((i + 1) % ids.len()));
        if let Some(&(_, id)) = otra {
            self.enfocar(id, ahora);
        }
    }

    /// Las del espacio, las del mosaico en su orden y detrás las que flotan.
    fn en_orden(&self, n: usize, flotan: Option<bool>) -> Vec<u32> {
        let mut l = if flotan == Some(true) { Vec::new() } else { self.espacios[n].acomodo.ids() };
        if flotan != Some(false) {
            let desde = l.len();
            l.extend(self.ventanas.iter().filter(|v| v.espacio == n && v.flotante && !v.minimizada && !v.escondida).map(|v| v.id));
            l[desde..].sort_unstable();
        }
        l
    }

    pub fn recorrer(&mut self, atras: bool, flotan: Option<bool>, ahora: u64) {
        let l = self.en_orden(self.actual, flotan);
        if let Some(id) = Self::junto_a(&l, self.foco(), atras) {
            self.enfocar(id, ahora);
        }
    }

    fn junto_a(l: &[u32], de: Option<u32>, atras: bool) -> Option<u32> {
        let n = l.len();
        match l.iter().position(|x| Some(*x) == de) {
            Some(i) => l.get((i + if atras { n - 1 } else { 1 }) % n).copied().filter(|x| Some(*x) != de),
            None => l.first().copied(),
        }
    }

    /// La ventana más cercana en esa dirección, en su misma pantalla.
    pub(super) fn vecina(&self, de: u32, d: Direccion, solo_mosaico: bool) -> Option<u32> {
        let de = self.ventana(de)?;
        let vision = self.vision(de.espacio);
        let sirven = self
            .ventanas
            .iter()
            .filter(|v| v.id != de.id && v.espacio == de.espacio && vision.capa(v).is_some() && !(solo_mosaico && v.flotante));
        let lejos = sirven.filter_map(|v| hacia(de.marco, v.marco, d).map(|lejos| (lejos, v)));
        if self.conducta.por_borde {
            // La que más orilla comparte, y de las iguales la más cercana.
            return lejos.min_by_key(|(l, v)| (-orilla_comun(de.marco, v.marco, d), *l)).map(|v| v.1.id);
        }
        lejos.min_by_key(|(l, v)| (*l, v.id)).map(|v| v.1.id)
    }

    /// La del otro extremo: a la que se llega dando la vuelta.
    fn del_otro_lado(&self, de: u32, d: Direccion) -> Option<u32> {
        let mut id = de;
        for _ in 0..self.ventanas.len() {
            id = match self.vecina(id, opuesta(d), false) {
                Some(otra) if otra != de => otra,
                _ => break,
            };
        }
        (id != de).then_some(id)
    }

    /// El foco pasa a la ventana de ese lado; si no hay, a la pantalla de ese lado.
    pub fn foco_hacia(&mut self, d: Direccion, ahora: u64) {
        let atras = matches!(d, Direccion::Izquierda | Direccion::Arriba);
        let foco = self.foco();
        if self.conducta.grupo_primero
            && matches!(d, Direccion::Izquierda | Direccion::Derecha)
            && let Some((g, i, n)) = foco.and_then(|f| self.ventana(f)?.grupo).and_then(|g| self.grupo(g)).map(|g| (g.id, g.activa, g.miembros.len()))
            && (if atras { i > 0 } else { i + 1 < n })
        {
            self.ir_a_pestana(g, if atras { i - 1 } else { i + 1 }, ahora);
            return;
        }
        // Desde una completa, la que sigue queda completa en su lugar.
        if self.conducta.desde_completa
            && let Some(f) = foco
            && let Some(v) = self.ventana(f).filter(|v| v.completa || v.maximizada)
        {
            let (n, cubria) = (v.espacio, (v.completa, v.maximizada));
            if let Some(otra) = Self::junto_a(&self.en_orden(n, None), foco, atras) {
                self.destapar(n);
                self.enfocar(otra, ahora);
                if let Some(v) = self.ventana_mut(otra) {
                    (v.completa, v.maximizada) = cubria;
                }
                self.acomodar(ahora);
            }
            return;
        }
        if let Some(v) = foco.and_then(|f| self.vecina(f, d, false)) {
            self.enfocar(v, ahora);
        } else if let Some(v) = self.vista_hacia(d).filter(|_| self.conducta.foco_salta_de_pantalla) {
            self.ir_a_vista(v, ahora);
        } else if let Some(v) = foco.filter(|_| self.conducta.foco_da_la_vuelta).and_then(|f| self.del_otro_lado(f, d)) {
            self.enfocar(v, ahora);
        }
    }

    pub fn mover_hacia(&mut self, d: Direccion, ahora: u64) {
        if let Some(f) = self.foco() {
            self.mover_ventana(f, d, ahora);
        }
    }

    pub fn mover_ventana(&mut self, f: u32, d: Direccion, ahora: u64) {
        let Some(v) = self.ventana(f) else { return };
        let vista = self.vista_para(v.espacio);
        if v.flotante {
            let ancho = self.pantalla_del(v.espacio).ancho;
            let paso = if self.conducta.paso > 0 { self.conducta.paso } else { (ancho / 16).max(20) };
            let mut centro = (0, 0);
            if let Some(v) = self.ventana_mut(f) {
                match d {
                    Direccion::Izquierda => v.libre.x -= paso,
                    Direccion::Derecha => v.libre.x += paso,
                    Direccion::Arriba => v.libre.y -= paso,
                    Direccion::Abajo => v.libre.y += paso,
                }
                centro = (v.libre.x + v.libre.ancho / 2, v.libre.y + v.libre.alto / 2);
            }
            // Con el centro en otra pantalla, ya es de esa.
            if let Some(i) = self.vista_en(centro.0, centro.1).filter(|i| *i != vista) {
                self.dejar_en(f, i, None, ahora);
            }
        } else if let Some(otra) = self.vecina(f, d, true) {
            let n = v.espacio;
            self.espacios[n].acomodo.intercambiar(f, otra);
        } else if let Some(i) = self.vista_hacia(d).filter(|_| self.conducta.salta_de_pantalla) {
            self.llevar_a_vista(f, i, ahora);
        }
        self.acomodar(ahora);
    }

    /// Cambia una de lugar con otra, sin mover el foco.
    pub fn intercambiar(&mut self, id: u32, con: &Con, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (n, flotante) = (v.espacio, v.flotante);
        let otra = match con {
            Con::Hacia(d) => self.vecina(id, *d, true),
            Con::Siguiente | Con::Anterior => Self::junto_a(&self.en_orden(n, Some(flotante)), Some(id), *con == Con::Anterior),
            Con::Ventana(s) => self.seleccionar(s),
        };
        let Some(otra) = otra.filter(|o| *o != id) else { return };
        let Some((m, otra_flota)) = self.ventana(otra).filter(|v| !v.escondida && !v.minimizada).map(|v| (v.espacio, v.flotante)) else { return };
        if flotante != otra_flota || self.ventana(id).is_some_and(|v| v.minimizada || v.escondida) {
            return;
        }
        if flotante {
            let (a, b) = (self.ventana(id).map(|v| v.libre), self.ventana(otra).map(|v| v.libre));
            for (cual, r, e) in [(id, b, m), (otra, a, n)] {
                if let (Some(v), Some(r)) = (self.ventana_mut(cual), r) {
                    (v.libre, v.espacio) = (r, e);
                }
            }
        } else if n == m {
            self.espacios[n].acomodo.intercambiar(id, otra);
        } else {
            // Cada una toma el número de la otra en el acomodo ajeno.
            self.espacios[n].acomodo.intercambiar(id, otra);
            self.espacios[m].acomodo.intercambiar(otra, id);
            for (cual, e) in [(id, m), (otra, n)] {
                if let Some(v) = self.ventana_mut(cual) {
                    v.espacio = e;
                }
            }
        }
        if n != m {
            for (e, de, a) in [(n, id, otra), (m, otra, id)] {
                if let Some(x) = self.espacios[e].historia.iter_mut().find(|x| **x == de) {
                    *x = a;
                }
            }
        }
        self.acomodar(ahora);
    }

    /// Pasa una ventana a otra pantalla sin moverla del plano, o con ese marco.
    pub(super) fn dejar_en(&mut self, id: u32, vista: usize, marco: Option<Rect>, ahora: u64) {
        let Some(libre) = self.ventana(id).map(|v| marco.unwrap_or(v.libre)) else { return };
        self.llevar_a_vista(id, vista, ahora);
        if let Some(v) = self.ventana_mut(id).filter(|v| v.flotante) {
            v.libre = libre;
        }
    }
}
