//! Abrir, cerrar y cambiar de estado las ventanas, y llevarlas de un espacio a otro.

use alloc::string::String;

use dibujo::Rect;

use super::*;
use crate::atajos::{Cambio, CualPantalla, Cubre, Destino};
use crate::conducta::{AlCerrar, BajoCompleta};
use crate::reglas::{Medida, colocar};

/// Con qué se abre una ventana.
#[derive(Clone, Debug, Default)]
pub struct Nueva<'a> {
    pub titulo: &'a str,
    pub programa: &'a str,
    pub distribucion: &'a str,
    pub pedido: (i32, i32),
    pub dialogo: bool,
    pub sin_marco: bool,
    /// En qué espacio se pidió, si no es en el de ahora.
    pub espacio: Option<usize>,
    /// La terminal desde la que se abrió, si se la puede tragar.
    pub tragada: Option<u32>,
    /// Lo que dijo quien la abrió, por encima de las reglas.
    pub estreno: Option<Estreno>,
    pub propias: AspectoDeVentana,
}

impl Gestor {
    pub fn crear(&mut self, titulo: &str, pedido: (i32, i32), dialogo: bool, ahora: u64) -> u32 {
        self.crear_con(Nueva { titulo, pedido, dialogo, ..Nueva::default() }, ahora)
    }

    pub fn crear_con(&mut self, n: Nueva<'_>, ahora: u64) -> u32 {
        let id = self.siguiente;
        self.siguiente += 1;
        let foco = self.foco();
        let v = Ventana {
            id,
            titulo: String::from(n.titulo),
            titulo_inicial: String::from(n.titulo),
            programa: String::from(n.programa),
            distribucion: String::from(n.distribucion),
            dialogo: n.dialogo,
            madre: foco.filter(|_| n.dialogo),
            flotante: n.dialogo,
            completa: false,
            maximizada: false,
            dicha: None,
            minimizada: false,
            oculta_desde: 0,
            escondida: false,
            fijada: false,
            seudo: false,
            urgente: false,
            sin_marco: n.sin_marco,
            espacio: n.espacio.filter(|e| *e < self.espacios.len() && !self.espacios[*e].nombre.is_empty()).unwrap_or(self.actual),
            grupo: None,
            traga: None,
            etiquetas: Vec::new(),
            contiene: Contiene::Nada,
            pedido: n.pedido,
            libre: Rect::default(),
            marco: Rect::default(),
            visto: Rect::default(),
            alfa: 255,
            contenido: Contenido::default(),
            adorno: Contenido::default(),
            adorno_de: 0,
            aspecto: n.propias.clone(),
            propias: n.propias,
            no_cerrar_hasta: 0,
            puntero: None,
            version: 1,
            firma: (0, 0, 0),
            reglas: Vec::new(),
            mueve: None,
            funde: None,
            estirar: false,
            nueva: true,
        };
        let mut e = self.reglas.estreno(&self.datos_de(&v, None));
        if let Some(x) = &n.estreno {
            e.sumar(x);
        }
        let (a, callada) = self.adonde(&e, v.espacio);
        let mut v = v;
        v.espacio = a;
        v.aspecto = {
            let mut cuales = Vec::new();
            let mut s = self.reglas.aspecto(&self.datos_de(&v, None), &AspectoDeVentana::default(), &mut cuales);
            s.sumar(&v.propias);
            s
        };
        v.flotante = e.flotante.unwrap_or(n.dialogo || self.espacios[a].acomodo.clase == Clase::Flotante);
        v.contiene = e.contenido.unwrap_or_default();
        v.seudo = e.seudo == Some(true);
        v.fijada = e.fijada == Some(true) && v.flotante;
        v.no_cerrar_hasta = e.no_cerrar.map_or(0, |ms| ahora + u64::from(ms) * 1_000_000);
        if v.aspecto.recordar_tamano == Some(true)
            && let Some(r) = self.recordados.iter().find(|r| r.0 == v.programa && r.1 == v.titulo_inicial)
        {
            v.pedido = r.2;
        }
        let area = self.area_para_flotar(a);
        v.libre = colocar(&e, area, self.puntero, self.lugar_libre(&v));
        // Una ventana nueva sale de la pantalla completa de otra.
        let tapada = self.completa_de(a).or_else(|| self.maximizada_de(a)).filter(|_| !v.dialogo);
        let mut sin_foco = callada || e.sin_foco_inicial == Some(true) || v.aspecto.sin_foco == Some(true) || a != self.actual;
        if let Some(c) = tapada {
            match self.conducta.bajo_completa {
                BajoCompleta::Salir => self.destapar(a),
                BajoCompleta::Ignorar => sin_foco = true,
                BajoCompleta::Relevar => {
                    let completa = self.ventana(c).is_some_and(|x| x.completa);
                    self.destapar(a);
                    (v.completa, v.maximizada) = (completa, !completa);
                }
            }
        }
        let retiene = foco.and_then(|f| self.ventana(f)).is_some_and(|x| x.aspecto.mantener_foco == Some(true)) && !n.dialogo;
        if !(sin_foco || retiene) {
            self.dejar_foco();
        }
        let flotante = v.flotante;
        self.ventanas.push(v);
        if !flotante {
            self.meter_en_acomodo(id, a, None);
            if let Some(ancho) = e.ancho_de_columna {
                self.espacios[a].acomodo.fijar_ancho(id, ancho);
            }
        }
        let h = &mut self.espacios[a].historia;
        // Sin foco va debajo de la que lo tiene.
        let lugar = if sin_foco || retiene { h.len().saturating_sub(1) } else { h.len() };
        h.insert(lugar, id);
        let r = if sin_foco || retiene { 0 } else { self.recientes.len() };
        self.recientes.insert(r, id);
        if let Some(t) = n.tragada.filter(|t| self.ventana(*t).is_some_and(|t| t.espacio == a && !t.escondida && !t.minimizada)) {
            self.tragarse(id, t);
        }
        if e.completa == Some(true) || e.maximizada == Some(true) {
            self.destapar(a);
            if let Some(v) = self.ventana_mut(id) {
                (v.completa, v.maximizada) = (e.completa == Some(true), e.completa != Some(true));
            }
        }
        self.agrupar_nueva(id, foco, &e, ahora);
        self.acomodar(ahora);
        if e.minimizada == Some(true) {
            self.minimizar(id, ahora);
        }
        if a != self.actual && !callada && !(e.espacio.is_none() && e.pantalla.is_none()) {
            self.enfocar(id, ahora);
        }
        id
    }

    /// A qué espacio la mandan sus reglas, y si va sin el foco.
    fn adonde(&mut self, e: &Estreno, aqui: usize) -> (usize, bool) {
        if let Some((d, callada)) = &e.espacio
            && let Ok(d) = Destino::de(d)
            && let Some(n) = self.resolver(&d)
        {
            return (n, *callada);
        }
        if let Some((p, callada)) = &e.pantalla
            && let Some(i) = self.resolver_pantalla(&CualPantalla::de(p))
        {
            return (self.vistas[i].espacio, *callada);
        }
        (aqui, false)
    }

    /// Lo de `crear_con` para una que ya está: llegó tarde quién es.
    pub(super) fn estrenar(&mut self, id: u32, e: &Estreno, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (aqui, dialogo) = (v.espacio, v.dialogo);
        let (a, callada) = self.adonde(e, aqui);
        if a != aqui {
            self.llevar(id, a, ahora);
            if !callada {
                self.enfocar(id, ahora);
            }
        }
        if let Some(f) = e.flotante.filter(|_| !dialogo) {
            self.poner_flotante(id, f);
        }
        let area = self.area_para_flotar(a);
        let puntero = self.puntero;
        if let Some(v) = self.ventana_mut(id) {
            v.contiene = e.contenido.unwrap_or(v.contiene);
            v.seudo = e.seudo.unwrap_or(v.seudo);
            v.fijada = e.fijada.unwrap_or(v.fijada) && v.flotante;
            v.libre = colocar(e, area, puntero, v.libre);
            if let Some(ms) = e.no_cerrar {
                v.no_cerrar_hasta = ahora + u64::from(ms) * 1_000_000;
            }
        }
        if let Some(ancho) = e.ancho_de_columna {
            self.espacios[a].acomodo.fijar_ancho(id, ancho);
        }
        if e.completa == Some(true) || e.maximizada == Some(true) {
            self.cubrir(id, e.completa == Some(true), e.completa != Some(true), ahora);
        }
        self.agrupar_nueva(id, None, e, ahora);
        if e.sin_foco_inicial == Some(true) && self.foco() == Some(id) {
            let h = &mut self.espacios[a].historia;
            h.pop();
            h.insert(h.len().saturating_sub(1), id);
        }
        self.acomodar(ahora);
        if e.minimizada == Some(true) {
            self.minimizar(id, ahora);
        }
    }

    /// Un marco centrado (sobre la del foco si es un diálogo), en cascada.
    fn lugar_libre(&self, v: &Ventana) -> Rect {
        let area = if self.conducta.margen_flotantes == [0; 4] { self.area_de(v.espacio) } else { self.area_para_flotar(v.espacio) };
        let (ancho, alto) = self.marco_para(v, v.pedido);
        let (menor, mayor) = self.limites(v);
        let ancho = ancho.clamp(menor.0, area.ancho.max(menor.0).min(mayor.0));
        let alto = alto.clamp(menor.1, area.alto.max(menor.1).min(mayor.1));
        let sobre = self.foco().and_then(|f| self.ventana(f)).filter(|f| v.dialogo && f.espacio == v.espacio).map_or(area, |f| f.marco);
        let corrida = if v.dialogo {
            0
        } else {
            self.conducta.cascada * (self.ventanas.iter().filter(|x| x.flotante && x.id != v.id).count() as i32 % 8)
        };
        let (x, y) = (sobre.x + (sobre.ancho - ancho) / 2 + corrida, sobre.y + (sobre.alto - alto) / 2 + corrida);
        if !self.conducta.nuevas_dentro {
            return Rect::nuevo(x, y, ancho, alto);
        }
        Rect::nuevo(x.clamp(area.x, (area.derecha() - ancho).max(area.x)), y.clamp(area.y, (area.abajo() - alto).max(area.y)), ancho, alto)
    }

    pub fn quitar(&mut self, id: u32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (n, cubria, tenia_foco) = (v.espacio, (v.completa, v.maximizada), self.foco() == Some(id));
        let flotaba = v.flotante;
        self.soltar_tragada(id);
        self.sacar_de_grupo_al_cerrar(id);
        let sigue = if tenia_foco && self.foco() == Some(id) { self.al_cerrar(id, n) } else { None };
        let Some(i) = self.ventanas.iter().position(|v| v.id == id) else { return };
        let mut v = self.ventanas.remove(i);
        if v.aspecto.recordar_tamano == Some(true) && flotaba {
            let c = self.cliente(&v, v.marco);
            self.recordados.retain(|r| r.0 != v.programa || r.1 != v.titulo_inicial);
            if self.recordados.len() >= 64 {
                self.recordados.remove(0);
            }
            self.recordados.push((v.programa.clone(), v.titulo_inicial.clone(), (c.ancho, c.alto)));
        }
        for e in &mut self.espacios {
            e.acomodo.quitar(id);
            e.historia.retain(|h| *h != id);
        }
        self.recientes.retain(|h| *h != id);
        // Quien la tenía tragada ya no la enseña.
        for x in &mut self.ventanas {
            x.traga = x.traga.filter(|t| t.0 != id);
            x.madre = x.madre.filter(|m| *m != id);
        }
        if self.arrastre.is_some_and(|a| a.0 == id) {
            self.arrastre = None;
        }
        if self.visible(n) && !v.contenido.pixeles.is_empty() && !v.escondida && !v.minimizada {
            let (mueve, funde) = (self.animacion_de(&v, "ventana_cerrar"), self.animacion_de(&v, "fundido_cerrar"));
            if mueve.is_some() || funde.is_some() {
                let estilo = v.aspecto.animacion.or(mueve.as_ref().and_then(|a| a.estilo)).unwrap_or(Modo::Crecer(None));
                v.estirar = estilo.estira();
                let (alfa, fin) = (v.alfa, estilo.orilla(v.marco, self.pantalla_del(n)));
                self.fantasmas.push(Fantasma { v, alfa, fin, inicio: ahora, mueve, funde });
            }
        }
        if let Some(s) = sigue {
            let h = &mut self.espacios[n].historia;
            h.retain(|x| *x != s);
            h.push(s);
        }
        if self.conducta.heredar_completa
            && (cubria.0 || cubria.1)
            && let Some(f) = self.espacios[n].historia.last().copied()
            && let Some(v) = self.ventana_mut(f)
        {
            (v.completa, v.maximizada) = cubria;
        }
        self.soltar_vacios(ahora);
        self.acomodar(ahora);
        self.al_enfocar(false, ahora);
    }

    /// Cuál se queda con el foco si no es la que lo tuvo antes.
    fn al_cerrar(&self, id: u32, n: usize) -> Option<u32> {
        let e = &self.espacios[n];
        let maestra = e.acomodo.clase == Clase::Maestro && e.rige.as_ref().is_some_and(|r| r.op.maestro_enfocar_al_cerrar);
        let ids = || e.acomodo.ids();
        if maestra {
            return ids().into_iter().find(|x| *x != id);
        }
        match self.conducta.al_cerrar {
            AlCerrar::Anterior => None,
            AlCerrar::Siguiente => {
                let l = ids();
                let i = l.iter().position(|x| *x == id)?;
                l.get(i + 1).or_else(|| l.get(i.checked_sub(1)?)).copied()
            }
            AlCerrar::BajoElPuntero => self.bajo(self.puntero.0, self.puntero.1, Some(id)),
        }
    }

    // --- Lo que cubre -------------------------------------------------------------------------------

    /// La ventana a pantalla completa del espacio, si hay.
    pub(super) fn completa_de(&self, espacio: usize) -> Option<u32> {
        self.ventanas.iter().rev().find(|v| v.espacio == espacio && v.completa && !v.escondida && !v.minimizada).map(|v| v.id)
    }

    fn maximizada_de(&self, espacio: usize) -> Option<u32> {
        self.ventanas.iter().rev().find(|v| v.espacio == espacio && v.maximizada && !v.escondida && !v.minimizada).map(|v| v.id)
    }

    /// Ninguna cubre ya el espacio.
    pub(super) fn destapar(&mut self, n: usize) {
        self.ventanas.iter_mut().filter(|v| v.espacio == n).for_each(|v| (v.completa, v.maximizada, v.dicha) = (false, false, None));
    }

    fn cubrir(&mut self, id: u32, completa: bool, maximizada: bool, ahora: u64) {
        let Some(n) = self.ventana(id).map(|v| v.espacio) else { return };
        self.destapar(n);
        if let Some(v) = self.ventana_mut(id) {
            (v.completa, v.maximizada) = (completa, maximizada);
        }
        if completa || maximizada {
            self.enfocar(id, ahora);
        }
        self.acomodar(ahora);
    }

    pub fn alternar_completa(&mut self, id: u32, ahora: u64) {
        self.poner_completa(id, Cambio::Alternar, ahora);
    }

    pub fn poner_completa(&mut self, id: u32, como: Cambio, ahora: u64) {
        let Some(v) = self.ventana(id).filter(|v| !v.dialogo) else { return };
        let (antes, a) = (v.completa, como.a(v.completa));
        if a != antes {
            self.cubrir(id, a, false, ahora);
            self.enfocar(id, ahora);
        }
    }

    pub fn maximizar(&mut self, id: u32, como: Cambio, ahora: u64) {
        let Some(v) = self.ventana(id).filter(|v| !v.dialogo) else { return };
        let (antes, a) = (v.maximizada, como.a(v.maximizada));
        if a != antes {
            self.cubrir(id, false, a, ahora);
        }
    }

    /// Lo que cubre y, aparte, lo que se le dice al programa que cubre.
    pub fn cubrir_y_decir(&mut self, id: u32, cubre: Cubre, dicho: Cubre, ahora: u64) {
        if self.ventana(id).is_none_or(|v| v.dialogo) {
            return;
        }
        self.cubrir(id, cubre == Cubre::Completa, cubre == Cubre::Maximizada, ahora);
        if let Some(v) = self.ventana_mut(id) {
            v.dicha = (cubre != dicho).then_some((dicho == Cubre::Completa, dicho == Cubre::Maximizada));
        }
    }

    // --- Flotar -----------------------------------------------------------------------------------------

    pub(super) fn poner_flotante(&mut self, id: u32, flotante: bool) {
        let Some(v) = self.ventana(id) else { return };
        if v.flotante == flotante {
            return;
        }
        let (n, visto, minimizada, escondida) = (v.espacio, v.marco, v.minimizada, v.escondida);
        let libre = if visto.vacio() { self.lugar_libre(v) } else { encogida(visto) };
        if flotante {
            self.espacios[n].acomodo.quitar(id);
        } else if !minimizada && !escondida {
            self.meter_en_acomodo(id, n, None);
        }
        let grupo = self.ventana(id).and_then(|v| v.grupo);
        for v in self.ventanas.iter_mut().filter(|v| v.id == id || (grupo.is_some() && v.grupo == grupo)) {
            v.flotante = flotante;
            v.libre = libre;
            v.fijada &= flotante;
        }
    }

    pub fn alternar_flotante(&mut self, id: u32, ahora: u64) {
        self.cambiar_flotante(id, Cambio::Alternar, ahora);
    }

    pub fn cambiar_flotante(&mut self, id: u32, como: Cambio, ahora: u64) {
        let Some(v) = self.ventana(id).filter(|v| !v.dialogo && !v.minimizada) else { return };
        let (antes, a) = (v.flotante, como.a(v.flotante));
        if a == antes {
            return;
        }
        let tenia_foco = self.foco() == Some(id);
        self.poner_flotante(id, a);
        if let Some(v) = self.ventana_mut(id) {
            (v.completa, v.maximizada, v.dicha) = (false, false, None);
        }
        let bajo = self.bajo(self.puntero.0, self.puntero.1, None).filter(|_| self.conducta.al_flotar_bajo_el_puntero && tenia_foco);
        self.enfocar(bajo.unwrap_or(id), ahora);
        self.acomodar(ahora);
    }

    pub fn fijar(&mut self, id: u32, como: Cambio, ahora: u64) {
        let Some(v) = self.ventana_mut(id) else { return };
        if !v.flotante || v.minimizada {
            return;
        }
        v.fijada = como.a(v.fijada);
        // La de un espacio que no se ve viene al de ahora.
        let (fijada, n) = (v.fijada, v.espacio);
        if fijada && !self.visible(n) {
            self.llevar(id, self.vistas[self.activa].espacio, ahora);
        }
    }

    pub fn seudo(&mut self, id: u32, como: Cambio, ahora: u64) {
        if let Some(v) = self.ventana_mut(id) {
            v.seudo = como.a(v.seudo);
        }
        self.acomodar(ahora);
    }

    /// Al frente o al fondo de las que flotan.
    pub fn poner_al_frente(&mut self, id: u32, frente: bool) {
        let Some(i) = self.ventanas.iter().position(|v| v.id == id) else { return };
        let v = self.ventanas.remove(i);
        self.ventanas.insert(if frente { self.ventanas.len() } else { 0 }, v);
    }

    fn mudar_libre(&mut self, id: u32, ahora: u64, f: impl FnOnce(&Gestor, &Ventana, Rect) -> Rect) {
        let Some(v) = self.ventana(id).filter(|v| v.flotante) else { return };
        let libre = self.dentro_de_limites(v, f(self, v, self.area_para_flotar(v.espacio)));
        if let Some(v) = self.ventana_mut(id) {
            v.libre = libre;
        }
        self.acomodar(ahora);
    }

    pub fn centrar(&mut self, id: u32, ahora: u64) {
        self.mudar_libre(id, ahora, |_, v, a| {
            let l = v.libre;
            Rect::nuevo(a.x + (a.ancho - l.ancho) / 2, a.y + (a.alto - l.alto) / 2, l.ancho, l.alto)
        });
    }

    pub fn mover_a(&mut self, id: u32, x: Medida, y: Medida, ahora: u64) {
        self.mudar_libre(id, ahora, |g, v, _| {
            let (p, l) = (g.pantalla_del(v.espacio), v.libre);
            Rect::nuevo(p.x + x.en(p.ancho, l.ancho), p.y + y.en(p.alto, l.alto), l.ancho, l.alto)
        });
    }

    pub fn mover_por(&mut self, id: u32, dx: i32, dy: i32, ahora: u64) {
        self.mudar_libre(id, ahora, |_, v, _| Rect::nuevo(v.libre.x + dx, v.libre.y + dy, v.libre.ancho, v.libre.alto));
    }

    /// La medida de su contenido.
    pub fn medir_ventana(&mut self, id: u32, ancho: Medida, alto: Medida, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let p = self.pantalla_del(v.espacio);
        let (w, h) = self.marco_para(v, (ancho.en(p.ancho, 0).max(1), alto.en(p.alto, 0).max(1)));
        let (flotante, m) = (v.flotante, v.marco);
        if flotante {
            self.mudar_libre(id, ahora, |_, v, _| Rect::nuevo(v.libre.x, v.libre.y, w, h));
        } else {
            self.redimensionar(id, lado::DERECHA | lado::ABAJO, w - m.ancho, h - m.alto, ahora);
        }
    }

    // --- Minimizar y restaurar --------------------------------------------------------------------------

    /// Las minimizadas y sus títulos.
    /// De la última que se minimizó a la primera.
    pub fn minimizadas(&self) -> Vec<&Ventana> {
        let mut v: Vec<&Ventana> = self.ventanas.iter().filter(|v| v.minimizada).collect();
        v.sort_by_key(|v| core::cmp::Reverse(v.oculta_desde));
        v
    }

    pub fn minimizar(&mut self, id: u32, ahora: u64) {
        if self.ventana(id).is_none_or(|v| v.minimizada) {
            return;
        }
        self.sacar_de_grupo_al_cerrar(id);
        let Some(v) = self.ventana_mut(id) else { return };
        (v.minimizada, v.completa, v.maximizada, v.dicha) = (true, false, false, None);
        v.oculta_desde = ahora;
        let n = v.espacio;
        self.espacios[n].acomodo.quitar(id);
        self.espacios[n].historia.retain(|x| *x != id);
        if self.arrastre.is_some_and(|a| a.0 == id) {
            self.arrastre = None;
        }
        self.acomodar(ahora);
    }

    /// Vuelve a la vista, en el espacio actual y con el foco.
    pub fn restaurar(&mut self, id: u32, ahora: u64) {
        let actual = self.actual;
        let Some(v) = self.ventana_mut(id).filter(|v| v.minimizada) else { return };
        (v.minimizada, v.espacio) = (false, actual);
        if !v.flotante {
            self.meter_en_acomodo(id, actual, None);
        }
        self.espacios[actual].historia.push(id);
        self.recordar(id);
        self.acomodar(ahora);
    }

    // --- De un espacio a otro -----------------------------------------------------------------------------

    pub fn llevar(&mut self, id: u32, n: usize, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (de, flotante, grupo, minimizada, escondida) = (v.espacio, v.flotante, v.grupo, v.minimizada, v.escondida);
        if n >= self.espacios.len() || n == de || self.espacios[n].nombre.is_empty() || escondida {
            return;
        }
        self.espacios[de].acomodo.quitar(id);
        self.espacios[de].historia.retain(|x| *x != id);
        // Una nueva sale de la pantalla completa de otra.
        if !flotante {
            self.destapar(n);
        }
        let (antes, despues) = (self.espacios[de].pantalla, self.pantalla_del(n));
        for v in self.ventanas.iter_mut().filter(|v| v.id == id || (grupo.is_some() && v.grupo == grupo)) {
            v.espacio = n;
            (v.completa, v.maximizada, v.dicha) = (false, false, None);
            if !antes.vacio() {
                v.libre.x += despues.x - antes.x;
                v.libre.y += despues.y - antes.y;
            }
        }
        if !minimizada {
            let junto = self.espacios[n].historia.last().copied();
            if !flotante {
                self.meter_en_acomodo(id, n, None);
            }
            self.espacios[n].historia.push(id);
            if self.conducta.grupo_al_llevar
                && grupo.is_none()
                && let Some(g) = junto.and_then(|j| self.ventana(j)).and_then(|v| v.grupo)
            {
                self.meter_en_grupo(id, g, ahora);
            }
        }
        // La que se había tragado va con ella.
        if let Some((t, false)) = self.ventana(id).and_then(|v| v.traga)
            && let Some(t) = self.ventana_mut(t)
        {
            t.espacio = n;
        }
        self.soltar_vacios(ahora);
        self.acomodar(ahora);
    }

    pub fn llevar_a_destino(&mut self, id: u32, d: &Destino, seguir: bool, ahora: u64) {
        let Some(n) = self.resolver(d) else { return };
        self.llevar(id, n, ahora);
        if seguir {
            self.enfocar(id, ahora);
        }
    }

    // --- Tragar -----------------------------------------------------------------------------------------------

    /// `nuevo` ocupa el lugar de `viejo` en todo, y `viejo` queda escondida.
    pub(super) fn relevar(&mut self, viejo: u32, nuevo: u32) {
        let Some(v) = self.ventana(viejo) else { return };
        let (n, marco, libre, visto) = (v.espacio, v.marco, v.libre, v.visto);
        let (flotante, fijada, cubre) = (v.flotante, v.fijada, (v.completa, v.maximizada, v.dicha));
        // Si ya estaba en algún lugar, lo deja.
        if let Some(m) = self.ventana(nuevo).map(|v| v.espacio) {
            self.espacios[m].acomodo.quitar(nuevo);
            self.espacios[m].historia.retain(|x| *x != nuevo);
        }
        self.espacios[n].acomodo.intercambiar(viejo, nuevo);
        if let Some(x) = self.espacios[n].historia.iter_mut().find(|x| **x == viejo) {
            *x = nuevo;
        }
        if let Some(v) = self.ventana_mut(nuevo) {
            let estrena = v.nueva;
            (v.espacio, v.marco, v.libre, v.flotante, v.fijada) = (n, marco, libre, flotante, fijada);
            (v.completa, v.maximizada, v.dicha) = cubre;
            (v.escondida, v.minimizada) = (false, false);
            if !estrena {
                (v.visto, v.alfa, v.mueve, v.funde, v.estirar) = (visto, 255, None, None, false);
            }
        }
        if let Some(v) = self.ventana_mut(viejo) {
            v.escondida = true;
            (v.completa, v.maximizada, v.dicha) = (false, false, None);
            v.asentar();
        }
        if let (Some(i), Some(j)) =
            (self.ventanas.iter().position(|v| v.id == viejo), self.ventanas.iter().position(|v| v.id == nuevo))
        {
            // En el mismo lugar del montón.
            self.ventanas.swap(i, j);
        }
    }

    fn tragarse(&mut self, id: u32, terminal: u32) {
        if self.ventana(terminal).is_some_and(|t| t.grupo.is_some()) || self.ventana(id).is_none_or(|v| v.dialogo) {
            return;
        }
        self.relevar(terminal, id);
        if let Some(v) = self.ventana_mut(id) {
            v.traga = Some((terminal, false));
        }
    }

    /// La tragada vuelve a su lugar cuando se cierra la que la tapaba.
    fn soltar_tragada(&mut self, id: u32) {
        let Some((t, a_la_vista)) = self.ventana(id).and_then(|v| v.traga) else { return };
        if !a_la_vista && self.ventana(t).is_some() {
            if let Some(v) = self.ventana_mut(id).filter(|v| v.minimizada) {
                // Desde ninguna parte: vuelve al espacio de la otra.
                let n = v.espacio;
                self.poner_en(t, n);
            } else {
                self.relevar(id, t);
                if let Some(v) = self.ventana_mut(id) {
                    // Sigue a la vista mientras se va.
                    v.escondida = false;
                }
            }
        }
        if let Some(v) = self.ventana_mut(id) {
            v.traga = None;
        }
    }

    /// Una que estaba escondida entra a un espacio, sin el foco.
    pub(super) fn poner_en(&mut self, id: u32, n: usize) {
        let Some(v) = self.ventana_mut(id) else { return };
        (v.escondida, v.espacio, v.nueva) = (false, n, true);
        if !v.flotante {
            self.meter_en_acomodo(id, n, None);
        }
        let h = &mut self.espacios[n].historia;
        h.retain(|x| *x != id);
        h.insert(h.len().saturating_sub(1), id);
    }

    /// Enseña junto a esta la que se tragó, o la vuelve a esconder.
    pub fn alternar_tragada(&mut self, id: u32, ahora: u64) {
        let Some((n, (t, a_la_vista))) = self.ventana(id).and_then(|v| Some((v.espacio, v.traga?))) else { return };
        if a_la_vista {
            let Some(m) = self.ventana(t).map(|t| t.espacio) else { return };
            self.espacios[m].acomodo.quitar(t);
            self.espacios[m].historia.retain(|x| *x != t);
            if let Some(v) = self.ventana_mut(t) {
                v.escondida = true;
            }
        } else {
            self.poner_en(t, n);
        }
        if let Some(v) = self.ventana_mut(id) {
            v.traga = Some((t, !a_la_vista));
        }
        self.acomodar(ahora);
    }
}
