//! Lo que hace el ratón: qué hay en cada punto, arrastrar, soltar y estirar.

use dibujo::Rect;

use super::*;
use crate::acomodos::Mesa;

/// Cerca de una esquina se agarran los dos lados.
const ESQUINA: i32 = 16;

fn lados_en(r: Rect, x: i32, y: i32) -> u8 {
    let mut lados = 0;
    if x < r.x + ESQUINA {
        lados |= lado::IZQUIERDA;
    } else if x >= r.derecha() - ESQUINA {
        lados |= lado::DERECHA;
    }
    if y < r.y + ESQUINA {
        lados |= lado::ARRIBA;
    } else if y >= r.abajo() - ESQUINA {
        lados |= lado::ABAJO;
    }
    lados
}

/// El corrimiento más chico que pega una de las orillas `a` a una de `b`.
fn pegar(mejor: &mut Option<i32>, a: i32, b: i32, tope: i32) {
    let d = b - a;
    if d.abs() <= tope && mejor.is_none_or(|m| d.abs() < m.abs()) {
        *mejor = Some(d);
    }
}

impl Gestor {
    /// La ventana que está en `(x, y)` y qué parte de ella.
    pub fn golpe(&self, x: i32, y: i32) -> Option<(u32, Zona)> {
        let w = &self.vistas[self.vista_en(x, y).unwrap_or(self.activa)];
        if let Some(n) = w.especial {
            if let Some(g) = self.golpe_en(n, x, y) {
                return Some(g);
            }
            // Tapa lo de abajo, salvo que solo tenga flotantes y así se quiera.
            let solo_flotan = self.ventanas.iter().all(|v| v.espacio != n || v.flotante || v.minimizada || v.escondida);
            if !(self.conducta.foco_bajo_especial && solo_flotan) {
                return None;
            }
        }
        self.golpe_en(w.espacio, x, y)
    }

    fn golpe_en(&self, n: usize, x: i32, y: i32) -> Option<(u32, Zona)> {
        let vision = self.vision(n);
        [1, 0].into_iter().find_map(|capa| {
            let suyas = self.ventanas.iter().rev().filter(|v| v.espacio == n && vision.capa(v) == Some(capa));
            suyas.filter_map(|v| self.zona_en(v, x, y).map(|z| (v.id, z))).next()
        })
    }

    fn zona_en(&self, v: &Ventana, x: i32, y: i32) -> Option<Zona> {
        let r = v.marco;
        if !self.con_adornos(v) {
            return r.contiene(x, y).then_some(Zona::Contenido(x - r.x, y - r.y));
        }
        let (borde, agarre) = (self.borde_de(v), self.conducta.agarre);
        if self.conducta.estirar_en_bordes {
            let fuera = (borde.max(agarre) - borde).min(agarre);
            if !r.encoger(-fuera).contiene(x, y) {
                return None;
            }
            if !r.encoger(borde.max(2)).contiene(x, y) {
                return Some(Zona::Borde(lados_en(r, x, y)));
            }
        } else if !r.contiene(x, y) {
            return None;
        } else if !r.encoger(borde).contiene(x, y) {
            return Some(Zona::Borde(0));
        }
        let pestanas = self.alto_de_pestanas(v);
        if y < r.y + borde + pestanas {
            let n = v.grupo.and_then(|g| self.grupo(g)).map_or(0, |g| g.miembros.len());
            let cual = (0..n).find(|i| self.lugar_de_pestana(v, r, *i).contiene(x, y));
            return Some(cual.map_or(Zona::Titulo, Zona::Pestana));
        }
        if y < r.y + borde + self.titulo_de(v) {
            let cual = (0..self.conducta.botones.len()).find(|i| self.lugar_de_boton(v, r, *i).contiene(x, y));
            return Some(cual.map_or(Zona::Titulo, Zona::Boton));
        }
        let c = self.cliente(v, r);
        Some(Zona::Contenido(x - c.x, y - c.y))
    }

    /// Si el punto está tan adentro como se pide para darle el foco al pasar.
    pub fn bien_adentro(&self, id: u32, x: i32, y: i32) -> bool {
        self.ventana(id).is_some_and(|v| v.marco.encoger(self.conducta.foco_encoger).contiene(x, y))
    }

    /// Los lados que se estiran al agarrarla por dentro.
    pub fn lados_de(&self, id: u32, x: i32, y: i32) -> u8 {
        let Some(v) = self.ventana(id) else { return 0 };
        if self.conducta.esquina != 0 && v.flotante {
            return self.conducta.esquina;
        }
        let m = v.marco;
        (if x < m.x + m.ancho / 2 { lado::IZQUIERDA } else { lado::DERECHA })
            | (if y < m.y + m.alto / 2 { lado::ARRIBA } else { lado::ABAJO })
    }

    /// Pega a las orillas que tenga cerca una flotante que se mueve.
    fn imantar(&self, v: &Ventana, mut r: Rect) -> Rect {
        let c = &self.conducta;
        if !c.iman || !v.flotante {
            return r;
        }
        let (mut dx, mut dy) = (None, None);
        let i = self.vista_en(r.x + r.ancho / 2, r.y + r.alto / 2).unwrap_or(self.activa);
        let n = self.vistas[i].espacio;
        let orilla = if c.iman_con_huecos { self.area_de(n) } else { self.vistas[i].libre() };
        pegar(&mut dx, r.x, orilla.x, c.iman_pantalla);
        pegar(&mut dx, r.derecha(), orilla.derecha(), c.iman_pantalla);
        pegar(&mut dy, r.y, orilla.y, c.iman_pantalla);
        pegar(&mut dy, r.abajo(), orilla.abajo(), c.iman_pantalla);
        let vision = self.vision(n);
        for o in self.ventanas.iter().filter(|o| o.id != v.id && o.espacio == n && vision.capa(o).is_some()) {
            let encima = if c.iman_encima_bordes { self.borde_de(o).min(self.borde_de(v)) } else { 0 };
            let (hx, hy) = if c.iman_con_huecos { ((c.separacion[1] + c.separacion[3]) / 2, (c.separacion[0] + c.separacion[2]) / 2) } else { (0, 0) };
            let (hx, hy, m) = (hx - encima, hy - encima, o.marco);
            let t = c.iman_ventana;
            if r.y < m.abajo() + t && r.abajo() > m.y - t {
                pegar(&mut dx, r.x, m.derecha() + hx, t);
                pegar(&mut dx, r.derecha(), m.x - hx, t);
                pegar(&mut dx, r.x, m.x, t);
                pegar(&mut dx, r.derecha(), m.derecha(), t);
            }
            if r.x < m.derecha() + t && r.derecha() > m.x - t {
                pegar(&mut dy, r.y, m.abajo() + hy, t);
                pegar(&mut dy, r.abajo(), m.y - hy, t);
                pegar(&mut dy, r.y, m.y, t);
                pegar(&mut dy, r.abajo(), m.abajo(), t);
            }
        }
        r.x += dx.unwrap_or(0);
        r.y += dy.unwrap_or(0);
        r
    }

    /// La ventana sigue al ratón con este marco hasta `soltar`.
    pub fn arrastrar(&mut self, id: u32, marco: Rect, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (n, marco) = (v.espacio, self.imantar(v, marco));
        let primera = self.arrastre.is_none();
        let Some(v) = self.ventana_mut(id) else { return };
        if v.flotante {
            v.libre = marco;
        }
        (v.completa, v.maximizada, v.dicha) = (false, false, None);
        self.arrastre = Some((id, marco));
        if primera {
            self.acomodar(ahora);
        } else if let Some(i) = self.ventanas.iter().position(|v| v.id == id)
            && self.visible(n)
        {
            // Las demás no se mueven: solo ella.
            self.colocar_una(i, ahora);
        }
    }

    /// Lo que hay debajo de la que se arrastra.
    fn destino_de_arrastre(&self, id: u32, x: i32, y: i32) -> Option<(u32, bool)> {
        let sobre = self.bajo(x, y, Some(id))?;
        let v = self.ventana(sobre)?;
        let barra = v.marco.y + self.borde_de(v) + self.alto_de_pestanas(v);
        Some((sobre, v.grupo.is_some() && y < barra))
    }

    /// Termina el arrastre: entra al grupo que tenga debajo, o en el mosaico cambia de
    /// lugar con la que quede bajo el puntero (o se pone de ese lado, si así se quiere).
    /// En otra pantalla, pasa a ella.
    pub fn soltar(&mut self, x: i32, y: i32, ahora: u64) {
        let Some((id, marco)) = self.arrastre.take() else { return };
        let suya = self.ventana(id).and_then(|v| self.vista_con(v.espacio));
        if let (Some(suya), Some(otra)) = (suya, self.vista_en(x, y))
            && suya != otra
        {
            self.dejar_en(id, otra, Some(marco), ahora);
        }
        let sobre = self.destino_de_arrastre(id, x, y);
        if let Some((s, en_la_barra)) = sobre
            && let Some(g) = self.puede_entrar(id, s, en_la_barra)
        {
            // Lo que flotaba entra al mosaico con el grupo.
            self.meter_en_grupo(id, g, ahora);
        } else if let Some(v) = self.ventana(id).filter(|v| !v.flotante) {
            let n = v.espacio;
            let otra = sobre.map(|s| s.0).filter(|s| self.ventana(*s).is_some_and(|o| !o.flotante && o.espacio == n));
            if let Some(otra) = otra {
                self.soltar_sobre(id, otra, n, (x, y));
            }
        }
        self.acomodar(ahora);
    }

    fn soltar_sobre(&mut self, id: u32, otra: u32, n: usize, punto: (i32, i32)) {
        let clase = self.espacios[n].acomodo.clase;
        let exacto = self.con_mesa(n, |m: &Mesa<'_>| match clase {
            Clase::Mosaico | Clase::Flotante => m.op.soltar_exacto,
            Clase::Maestro => m.op.maestro_soltar_en_el_punto,
            Clase::Columnas => true,
            Clase::Una | Clase::Rejilla => false,
        });
        if !exacto {
            self.espacios[n].acomodo.intercambiar(id, otra);
            return;
        }
        let marco = self.ventana(otra).map_or(Rect::default(), |v| v.marco);
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        acomodo.quitar(id);
        self.con_mesa(n, |mesa| acomodo.insertar_en(id, Some(otra), marco, punto, mesa));
        self.espacios[n].acomodo = acomodo;
    }

    /// Tira de los lados `lados` (bits de `lado`) `dx`, `dy` píxeles.
    pub fn redimensionar(&mut self, id: u32, lados: u8, dx: i32, dy: i32, ahora: u64) {
        self.redimensionar_con(id, lados, dx, dy, false, ahora);
    }

    pub fn redimensionar_con(&mut self, id: u32, lados: u8, dx: i32, dy: i32, proporcion: bool, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.completa || v.maximizada || v.minimizada || v.escondida || (v.dialogo && v.marco.vacio()) {
            return;
        }
        let proporcion = proporcion || v.aspecto.mantener_proporcion == Some(true);
        if v.flotante {
            let antes = v.libre;
            let (menor, mayor) = self.limites(v);
            let crece = |lado_fin: u8, lado_inicio: u8, d: i32| {
                if lados & lado_fin != 0 { d } else if lados & lado_inicio != 0 { -d } else { 0 }
            };
            let mut ancho = antes.ancho + crece(lado::DERECHA, lado::IZQUIERDA, dx);
            let mut alto = antes.alto + crece(lado::ABAJO, lado::ARRIBA, dy);
            if proporcion && antes.ancho > 0 && antes.alto > 0 {
                let (a, b) = (i64::from(antes.ancho), i64::from(antes.alto));
                if (ancho - antes.ancho).abs() >= (alto - antes.alto).abs() {
                    alto = (i64::from(ancho) * b / a) as i32;
                } else {
                    ancho = (i64::from(alto) * a / b) as i32;
                }
            }
            ancho = ancho.clamp(menor.0, mayor.0);
            alto = alto.clamp(menor.1, mayor.1);
            let mut r = Rect::nuevo(antes.x, antes.y, ancho, alto);
            if lados & lado::IZQUIERDA != 0 {
                r.x = antes.derecha() - ancho;
            }
            if lados & lado::ARRIBA != 0 {
                r.y = antes.abajo() - alto;
            }
            if let Some(v) = self.ventana_mut(id) {
                v.libre = r;
            }
        } else if v.seudo {
            let c = self.cliente(v, v.marco);
            let mas = |fin: u8, inicio: u8, d: i32| if lados & fin != 0 { 2 * d } else if lados & inicio != 0 { -2 * d } else { 0 };
            let pedido = (
                (c.ancho + mas(lado::DERECHA, lado::IZQUIERDA, dx)).max(MINIMO.0),
                (c.alto + mas(lado::ABAJO, lado::ARRIBA, dy)).max(MINIMO.1),
            );
            if let Some(v) = self.ventana_mut(id) {
                v.pedido = pedido;
            }
        } else {
            let n = v.espacio;
            let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
            self.con_mesa(n, |mesa| acomodo.empujar(id, lados, dx, dy, mesa));
            self.espacios[n].acomodo = acomodo;
        }
        self.acomodar(ahora);
        // Con el ratón no se anima: sigue a la mano.
        if !self.animaciones.al_estirar {
            self.ventanas.iter_mut().filter(|v| !v.escondida).for_each(Ventana::asentar);
        }
    }

    /// Crece o mengua por la derecha y abajo, con un atajo.
    pub fn crecer(&mut self, id: u32, dx: i32, dy: i32, ahora: u64) {
        let lados = (if dx != 0 { lado::DERECHA } else { 0 }) | (if dy != 0 { lado::ABAJO } else { 0 });
        self.redimensionar(id, lados, dx, dy, ahora);
    }
}
