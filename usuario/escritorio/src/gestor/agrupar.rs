//! Los grupos: entrar, salir, pasar de pestaña y su barra.

use dibujo::Rect;

use super::*;
use crate::atajos::DeGrupo;

impl Gestor {
    pub fn grupo(&self, g: u32) -> Option<&Grupo> {
        self.grupos.iter().find(|x| x.id == g)
    }

    fn grupo_mut(&mut self, g: u32) -> Option<&mut Grupo> {
        self.grupos.iter_mut().find(|x| x.id == g)
    }

    pub fn grupos(&self) -> impl Iterator<Item = &Grupo> {
        self.grupos.iter()
    }

    fn cerrado(&self, g: u32) -> bool {
        !self.conducta.grupo_ignorar_bloqueo && (self.grupos_bloqueados || self.grupo(g).is_none_or(|g| g.bloqueado))
    }

    // --- La barra de pestañas ---------------------------------------------------------------------

    /// Lo que miden de alto las pestañas de su grupo.
    pub fn alto_de_pestanas(&self, v: &Ventana) -> i32 {
        let Some(g) = v.grupo.and_then(|g| self.grupo(g)) else { return 0 };
        let n = g.miembros.len() as i32;
        if !self.conducta.grupo_barra || !self.con_adornos(v) || (n < 2 && self.conducta.grupo_sola_sin_barra) {
            return 0;
        }
        self.conducta.grupo_barra_alto * if self.conducta.grupo_apiladas { n } else { 1 }
    }

    /// El lugar de una pestaña en el marco de la ventana.
    pub fn lugar_de_pestana(&self, v: &Ventana, marco: Rect, cual: usize) -> Rect {
        let alto = self.alto_de_pestanas(v);
        let n = v.grupo.and_then(|g| self.grupo(g)).map_or(0, |g| g.miembros.len() as i32);
        if alto == 0 || cual as i32 >= n {
            return Rect::default();
        }
        let b = self.borde_de(v);
        let (x, y, ancho, i) = (marco.x + b, marco.y + b, marco.ancho - 2 * b, cual as i32);
        if self.conducta.grupo_apiladas {
            let uno = alto / n;
            return Rect::nuevo(x, y + i * uno, ancho, uno);
        }
        let s = self.conducta.grupo_separacion;
        let util = (ancho - s * (n - 1)).max(n);
        let (de, a) = (util * i / n, util * (i + 1) / n);
        Rect::nuevo(x + de + s * i, y, a - de, alto)
    }

    // --- Entrar y salir ------------------------------------------------------------------------------

    fn formar(&mut self, id: u32) -> u32 {
        let g = self.numero_nuevo();
        self.grupos.push(Grupo::nuevo(g, id));
        if let Some(v) = self.ventana_mut(id) {
            v.grupo = Some(g);
        }
        g
    }

    /// Lo que las reglas dicen del grupo de una recién abierta, y entrar sola al de la
    /// que tenía el foco.
    pub(super) fn agrupar_nueva(&mut self, id: u32, foco: Option<u32>, e: &Estreno, ahora: u64) {
        let dice = |que: &str| e.grupo.iter().any(|g| g == que);
        let Some(v) = self.ventana(id).filter(|v| v.grupo.is_none()) else { return };
        let prohibida = v.dialogo || v.aspecto.grupo_prohibido == Some(true) || dice("aparte");
        let (n, flotante) = (v.espacio, v.flotante);
        let suyo = foco.and_then(|f| self.ventana(f)).filter(|f| f.espacio == n && f.grupo.is_some() && !prohibida);
        if let Some((g, flota)) = suyo.and_then(|f| Some((f.grupo?, f.flotante)))
            && self.conducta.grupo_auto
            && !dice("nuevo")
            && (flota == flotante || self.conducta.grupo_flotante_en_mosaico)
            && (!self.cerrado(g) || dice("entrar"))
        {
            self.meter_en_grupo(id, g, ahora);
        } else if (dice("nuevo") || dice("siempre")) && !prohibida {
            self.formar(id);
        }
        if dice("bloqueado")
            && let Some(g) = self.ventana(id).and_then(|v| v.grupo)
            && let Some(g) = self.grupo_mut(g)
        {
            g.bloqueado = true;
        }
    }

    /// Mete una en un grupo y la deja de pestaña activa. Lo que traiga su propio grupo
    /// entra con ella.
    pub(super) fn meter_en_grupo(&mut self, id: u32, g: u32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.grupo == Some(g) || v.minimizada || v.dialogo || v.traga.is_some() {
            return;
        }
        let traidas = match v.grupo {
            Some(suyo) => {
                let m = self.grupo(suyo).map(|x| x.miembros.clone()).unwrap_or_default();
                self.grupos.retain(|x| x.id != suyo);
                m
            }
            None => alloc::vec![id],
        };
        let tras = self.conducta.grupo_tras_la_actual;
        let Some(actual) = self.grupo(g).map(Grupo::actual) else { return };
        let Some(n) = self.ventana(actual).map(|v| v.espacio) else { return };
        let Some(grupo) = self.grupo_mut(g) else { return };
        if tras {
            traidas.iter().rev().for_each(|t| grupo.meter(*t, true));
        } else {
            traidas.iter().for_each(|t| grupo.meter(*t, false));
        }
        for t in traidas {
            if let Some(m) = self.ventana(t).map(|v| v.espacio) {
                self.espacios[m].acomodo.quitar(t);
                self.espacios[m].historia.retain(|x| *x != t);
            }
            if let Some(v) = self.ventana_mut(t) {
                (v.grupo, v.espacio, v.escondida) = (Some(g), n, true);
                (v.completa, v.maximizada, v.dicha) = (false, false, None);
            }
        }
        if let Some(i) = self.grupo(g).and_then(|x| x.lugar(id)) {
            self.ir_a_pestana(g, i, ahora);
        }
    }

    pub fn ir_a_pestana(&mut self, g: u32, cual: usize, ahora: u64) {
        let Some(x) = self.grupo_mut(g).filter(|x| cual < x.miembros.len()) else { return };
        let antes = x.actual();
        x.activa = cual;
        let id = x.actual();
        if id == antes {
            return;
        }
        self.relevar(antes, id);
        self.recordar(id);
        self.acomodar(ahora);
    }

    /// Saca una de su grupo y la deja aparte, junto a él.
    fn sacar(&mut self, id: u32, ahora: u64) {
        let Some(g) = self.ventana(id).and_then(|v| v.grupo) else { return };
        let Some(v) = self.ventana(id) else { return };
        let (flotante, libre, n) = (v.flotante, v.libre, v.espacio);
        self.sacar_de_grupo_al_cerrar(id);
        let Some(queda) = self.grupo(g).map(Grupo::actual) else {
            // Estaba sola: el grupo se deshizo y ella sigue en su lugar.
            return;
        };
        if let Some(v) = self.ventana_mut(id) {
            (v.escondida, v.espacio) = (false, n);
            v.libre = Rect::nuevo(libre.x + 28, libre.y + 28, libre.ancho, libre.alto);
        }
        if !flotante {
            self.meter_en_acomodo(id, n, Some(queda));
        }
        let h = &mut self.espacios[n].historia;
        h.retain(|x| *x != id);
        h.insert(h.len().saturating_sub(1), id);
        if self.conducta.grupo_enfocar_sacada {
            self.enfocar(id, ahora);
        }
    }

    /// Deja su grupo sin entrar a ninguna parte. Si era la única, el grupo se deshace.
    pub(super) fn sacar_de_grupo_al_cerrar(&mut self, id: u32) {
        let Some(g) = self.ventana(id).and_then(|v| v.grupo) else { return };
        let Some(x) = self.grupo(g) else { return };
        if x.miembros.len() > 1 {
            if x.actual() == id {
                let otra = x.miembros[x.junto(false)];
                self.relevar(id, otra);
                // La que sale se sigue viendo mientras se va.
                if let Some(v) = self.ventana_mut(id) {
                    v.escondida = false;
                }
            }
            if let Some(x) = self.grupo_mut(g) {
                let actual = x.actual();
                let otra = if actual == id { x.miembros[x.junto(false)] } else { actual };
                x.sacar(id);
                x.activa = x.lugar(otra).unwrap_or(0);
            }
        } else {
            self.grupos.retain(|x| x.id != g);
        }
        if let Some(v) = self.ventana_mut(id) {
            v.grupo = None;
        }
    }

    /// Deshace el grupo: cada una queda en su lugar aparte.
    fn deshacer(&mut self, g: u32) {
        let Some(i) = self.grupos.iter().position(|x| x.id == g) else { return };
        let x = self.grupos.remove(i);
        let actual = x.actual();
        let Some(n) = self.ventana(actual).map(|v| v.espacio) else { return };
        let mut junto = actual;
        for (i, id) in x.miembros.iter().copied().enumerate() {
            let Some(v) = self.ventana_mut(id) else { continue };
            v.grupo = None;
            if id == actual {
                continue;
            }
            (v.escondida, v.espacio) = (false, n);
            let corrida = 28 * (i as i32 + 1);
            (v.libre.x, v.libre.y) = (v.libre.x + corrida, v.libre.y + corrida);
            if !v.flotante {
                self.meter_en_acomodo(id, n, Some(junto));
                junto = id;
            }
            let h = &mut self.espacios[n].historia;
            h.insert(h.len().saturating_sub(1), id);
        }
    }

    /// Lo que se puede hacer con el grupo de una ventana.
    pub fn agrupar(&mut self, id: u32, que: DeGrupo, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (suyo, flotante) = (v.grupo, v.flotante);
        let libre = !v.dialogo && !v.minimizada && v.traga.is_none();
        match que {
            DeGrupo::Formar(c) => match (suyo, c.a(suyo.is_some())) {
                (Some(g), false) if !self.cerrado(g) => self.deshacer(g),
                (None, true) if libre => drop(self.formar(id)),
                _ => {}
            },
            DeGrupo::Siguiente | DeGrupo::Anterior => {
                if let Some((g, i)) = suyo.and_then(|g| Some((g, self.grupo(g)?.junto(que == DeGrupo::Anterior)))) {
                    self.ir_a_pestana(g, i, ahora);
                }
            }
            DeGrupo::Pestana(i) => {
                if let Some(g) = suyo {
                    self.ir_a_pestana(g, i, ahora);
                }
            }
            DeGrupo::Recorrer { atras } => {
                if let Some(g) = suyo.and_then(|g| self.grupo_mut(g)) {
                    g.recorrer(atras);
                }
            }
            DeGrupo::Meter(d) | DeGrupo::MeterOCrear(d) => {
                let otra = self.vecina(id, d, !flotante).and_then(|o| self.ventana(o)).filter(|_| libre);
                let Some((o, g)) = otra.filter(|o| !o.dialogo && o.traga.is_none()).map(|o| (o.id, o.grupo)) else { return };
                let g = match g {
                    Some(g) => g,
                    None if matches!(que, DeGrupo::MeterOCrear(_)) => self.formar(o),
                    None => return,
                };
                if !self.cerrado(g) && suyo.is_none_or(|s| !self.cerrado(s)) && !self.prohibida(id) {
                    self.meter_en_grupo(id, g, ahora);
                    self.enfocar(id, ahora);
                }
            }
            DeGrupo::Sacar(d) => {
                if suyo.is_some_and(|g| !self.cerrado(g)) {
                    self.sacar(id, ahora);
                    self.acomodar(ahora);
                    if let Some(d) = d {
                        self.mover_ventana(id, d, ahora);
                    }
                }
            }
            DeGrupo::Bloquear(c) => {
                if let Some(g) = suyo.and_then(|g| self.grupo_mut(g)) {
                    g.bloqueado = c.a(g.bloqueado);
                }
            }
            DeGrupo::BloquearTodos(c) => self.grupos_bloqueados = c.a(self.grupos_bloqueados),
            DeGrupo::Prohibir(c) => {
                let a = c.a(self.prohibida(id));
                if let Some(v) = self.ventana_mut(id) {
                    v.propias.grupo_prohibido = Some(a);
                    v.tocar();
                }
            }
            DeGrupo::IgnorarBloqueo(c) => self.conducta.grupo_ignorar_bloqueo = c.a(self.conducta.grupo_ignorar_bloqueo),
        }
        self.acomodar(ahora);
    }

    fn prohibida(&self, id: u32) -> bool {
        self.ventana(id).is_some_and(|v| v.propias.grupo_prohibido.or(v.aspecto.grupo_prohibido) == Some(true))
    }

    /// Como mover en una dirección, y entra al grupo de ese lado o sale del suyo.
    pub fn mover_con_grupo(&mut self, id: u32, d: Direccion, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let otra = self.vecina(id, d, !v.flotante).and_then(|o| self.ventana(o)).and_then(|o| o.grupo);
        if v.grupo.is_some() {
            self.agrupar(id, DeGrupo::Sacar(None), ahora);
        } else if otra.is_some_and(|g| !self.cerrado(g)) && !self.prohibida(id) {
            self.agrupar(id, DeGrupo::Meter(d), ahora);
        } else {
            self.mover_ventana(id, d, ahora);
        }
    }

    /// Si al soltar una sobre `sobre` entra a su grupo.
    pub(super) fn puede_entrar(&self, id: u32, sobre: u32, en_la_barra: bool) -> Option<u32> {
        use crate::conducta::Meter;
        let (v, o) = (self.ventana(id)?, self.ventana(sobre)?);
        let g = o.grupo.filter(|g| v.grupo != Some(*g))?;
        let c = &self.conducta;
        let lugar = match c.grupo_meter {
            Meter::No => false,
            Meter::Si => true,
            Meter::EnLaBarra => en_la_barra,
        };
        let de_grupo = v.grupo.is_none() || if en_la_barra { c.grupo_fundir_en_barra } else { c.grupo_fundir };
        let flota = v.flotante == o.flotante || c.grupo_flotante_en_mosaico && en_la_barra;
        (lugar && de_grupo && flota && !v.dialogo && v.traga.is_none() && !self.prohibida(id) && !self.cerrado(g)).then_some(g)
    }
}
