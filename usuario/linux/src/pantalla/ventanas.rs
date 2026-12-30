//! `xdg-shell` sobre las ventanas del escritorio: cada ventana de nivel
//! superior es una `Ventana`, cada menú una ventana hija, y lo que pasa en el
//! escritorio (tamaño, foco, ratón, cerrar) vuelve al cliente.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ventanas::{Suceso, cambio, estado, opcion};
use nv::{Error, Memoria, eprintln};

use super::cable::{Args, Fallo, Mensaje, error};
use super::servidor::{Cliente, Que, Servidor};
use super::superficie::{self, Caja, Papel, Xdg};
use crate::proceso::TABLA;
use crate::reactor::Observacion;

/// `xdg_positioner`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Posicionador {
    ancho: i32,
    alto: i32,
    rect: Caja,
    ancla: u32,
    gravedad: u32,
    ajuste: u32,
    desplazamiento: (i32, i32),
}

/// Hacia qué lado tira un ancla o una gravedad en cada eje.
fn lados(v: u32) -> (i32, i32) {
    let x = match v {
        3 | 5 | 6 => -1,
        4 | 7 | 8 => 1,
        _ => 0,
    };
    let y = match v {
        1 | 5 | 7 => -1,
        2 | 6 | 8 => 1,
        _ => 0,
    };
    (x, y)
}

/// Un eje: inicio y largo del menú dentro de `[desde, hasta)`.
#[allow(clippy::too_many_arguments)]
fn eje(rect: (i32, i32), ancla: i32, gravedad: i32, desplazamiento: i32, largo: i32, limite: (i32, i32), voltear: bool, deslizar: bool, estirar: bool) -> (i32, i32) {
    let calcular = |ancla: i32, gravedad: i32, desplazamiento: i32| {
        let a = rect.0 + match ancla {
            -1 => 0,
            1 => rect.1,
            _ => rect.1 / 2,
        };
        a + desplazamiento
            - match gravedad {
                -1 => largo,
                1 => 0,
                _ => largo / 2,
            }
    };
    let cabe = |p: i32| p >= limite.0 && p + largo <= limite.1;
    let mut p = calcular(ancla, gravedad, desplazamiento);
    let mut largo_final = largo;
    if !cabe(p) && voltear {
        let q = calcular(-ancla, -gravedad, -desplazamiento);
        if cabe(q) {
            p = q;
        }
    }
    if !cabe(p) && deslizar {
        p = p.min(limite.1 - largo).max(limite.0);
    }
    if !cabe(p) && estirar {
        let desde = p.max(limite.0);
        let n = (p + largo).min(limite.1) - desde;
        if n > 0 {
            (p, largo_final) = (desde, n);
        }
    }
    (p, largo_final)
}

impl Posicionador {
    /// Dónde va respecto a la geometría de la madre, con `pantalla` en esas
    /// mismas coordenadas.
    fn colocar(&self, pantalla: Caja) -> Caja {
        let (ancla, gravedad) = (lados(self.ancla), lados(self.gravedad));
        let a = self.ajuste;
        let (x, ancho) = eje(
            (self.rect.x, self.rect.ancho),
            ancla.0,
            gravedad.0,
            self.desplazamiento.0,
            self.ancho,
            (pantalla.x, pantalla.derecha()),
            a & 4 != 0,
            a & 1 != 0,
            a & 16 != 0,
        );
        let (y, alto) = eje(
            (self.rect.y, self.rect.alto),
            ancla.1,
            gravedad.1,
            self.desplazamiento.1,
            self.alto,
            (pantalla.y, pantalla.abajo()),
            a & 8 != 0,
            a & 2 != 0,
            a & 32 != 0,
        );
        Caja::nueva(x, y, ancho, alto)
    }
}

#[derive(Default)]
pub struct Toplevel {
    pub titulo: String,
    /// `app_id`.
    pub programa: String,
    pub padre: bool,
    pub minimo: (i32, i32),
    pub maximo: (i32, i32),
    pub maximizada: bool,
    pub completa: bool,
    pub decoracion: Option<u32>,
}

pub struct Popup {
    pub objeto: u32,
    /// La superficie de la que cuelga.
    pub madre: Option<u32>,
    posicion: Posicionador,
    pub agarra: bool,
    /// Donde quedó, respecto a la geometría de la madre.
    lugar: Caja,
    /// El escritorio o la aplicación ya lo cerraron.
    pub terminado: bool,
}

/// Una ventana del escritorio que muestra el árbol de una superficie.
pub struct Ventana {
    pub cliente: u64,
    pub superficie: u32,
    pub v: entorno::ventanas::Ventana,
    pub popup: bool,
    memoria: Option<(Memoria, u64)>,
    /// La memoria es nueva: hay que pasársela al escritorio.
    memoria_nueva: bool,
    lienzo: Vec<u32>,
    /// Lo que hay que volver a componer, en coordenadas de la superficie raíz.
    dano: Option<Caja>,
    /// Hay que componerla entera.
    pub entera: bool,
    pub estado: u32,
    pub foco: bool,
    inscripcion: Option<Observacion>,
}

impl Ventana {
    pub fn minimizada(&self) -> bool {
        self.estado & estado::MINIMIZADA != 0
    }

    fn todo(&self) -> Caja {
        Caja::nueva(0, 0, self.v.ancho.min(4096) as i32, self.v.alto.min(4096) as i32)
    }
}

/// Lo que el gestor de ventanas de X dice de una de sus ventanas.
pub struct VentanaX<'a> {
    pub titulo: &'a str,
    /// El escritorio le pone su marco; `false`: trae el suyo.
    pub marco: bool,
    /// Flota con su tamaño (diálogos y lo que no cambia de medida).
    pub dialogo: bool,
    /// Superficie de su madre y lugar respecto a ella (menús y ayudas).
    pub madre: Option<(u32, i32, i32)>,
}

/// La parte de la superficie que es la ventana (`set_window_geometry`).
pub fn geometria(c: &Cliente, s: u32) -> Caja {
    let extension = superficie::extension(&c.superficies, s);
    match c.superficies.get(&s).and_then(|x| x.xdg.as_ref()).and_then(|x| x.geometria) {
        Some(g) => {
            let c = g.cruzar(&extension);
            if c.vacia() { extension } else { c }
        }
        None => extension,
    }
}

/// Deja transparente `zona` de un lienzo de `ancho` puntos por renglón.
fn borrar(lienzo: &mut [u32], ancho: usize, zona: Caja) {
    for y in zona.y as usize..zona.abajo() as usize {
        if let Some(r) = lienzo.get_mut(y * ancho + zona.x as usize..y * ancho + zona.derecha() as usize) {
            r.fill(0);
        }
    }
}

impl Servidor {
    /// La ventana de la superficie raíz `s`.
    pub fn ventana_de(&self, cliente: u64, s: u32) -> Option<usize> {
        self.ventanas.iter().position(|v| v.cliente == cliente && v.superficie == s)
    }

    /// Marca como cambiada una zona (en coordenadas de la superficie raíz), o
    /// la ventana entera.
    pub fn ensuciar(&mut self, cliente: u64, raiz: u32, zona: Option<Caja>) {
        let Some(i) = self.ventana_de(cliente, raiz) else { return };
        let v = &mut self.ventanas[i];
        match zona {
            Some(z) => v.dano = Some(v.dano.map_or(z, |d| d.unir(&z))),
            None => v.entera = true,
        }
    }

    pub fn nueva_superficie_xdg(&mut self, c: &mut Cliente, base: u32, nuevo: u32, version: u32, s: u32) -> Result<(), Fallo> {
        let libre = c.superficies.get(&s).is_some_and(|x| x.xdg.is_none() && !matches!(x.papel, Papel::Sub(_)));
        if !libre {
            return Err(Fallo { objeto: base, codigo: 0, texto: "la superficie no puede ser una ventana" });
        }
        if c.superficies.get(&s).is_some_and(|x| x.con_contenido() || x.pendiente.bufer.is_some()) {
            return Err(Fallo { objeto: base, codigo: 4, texto: "la superficie ya tenía un búfer" });
        }
        c.nuevo(nuevo, version, Que::Xdg(s))?;
        if let Some(x) = c.superficies.get_mut(&s) {
            x.xdg = Some(Xdg { objeto: nuevo, geometria: None, configurada: false });
        }
        Ok(())
    }

    pub fn nueva_decoracion(&mut self, c: &mut Cliente, gestor: u32, nuevo: u32, version: u32, toplevel: u32) -> Result<(), Fallo> {
        let Some((_, Que::Toplevel(s))) = c.objetos.get(&toplevel) else {
            return Err(Fallo { objeto: gestor, codigo: error::OBJETO, texto: "eso no es un xdg_toplevel" });
        };
        let s = *s;
        c.nuevo(nuevo, version, Que::Decoracion(s))?;
        if let Some(t) = c.toplevels.get_mut(&s) {
            t.decoracion = Some(nuevo);
        }
        // El marco lo pone el escritorio.
        c.enviar(Mensaje::nuevo(nuevo, 0).u32(2));
        Ok(())
    }

    fn configurar_xdg(&mut self, c: &mut Cliente, s: u32) {
        let serie = self.serie();
        if let Some(x) = c.superficies.get(&s).and_then(|x| x.xdg.as_ref()) {
            let objeto = x.objeto;
            c.enviar(Mensaje::nuevo(objeto, 0).u32(serie));
        }
    }

    /// Le dice a una ventana el tamaño y el estado que tiene.
    pub fn configurar_toplevel(&mut self, c: &mut Cliente, s: u32) {
        let Some(objeto) = c.objetos.iter().find(|o| matches!(o.1.1, Que::Toplevel(x) if x == s)).map(|o| *o.0) else { return };
        let Some(t) = c.toplevels.get(&s) else { return };
        let (mut ancho, mut alto) = (0, 0);
        let mut estados = Vec::new();
        let (maximizada, completa) = (t.maximizada, t.completa);
        if let Some(i) = self.ventana_de(c.id, s) {
            let v = &self.ventanas[i];
            (ancho, alto) = (v.v.ancho as i32, v.v.alto as i32);
            if v.foco {
                estados.push(4);
            }
            if v.estado & estado::TESELADA != 0 && c.version(objeto) >= 2 {
                estados.extend_from_slice(&[5, 6, 7, 8]);
            }
            if v.estado & estado::COMPLETA != 0 {
                estados.push(2);
            } else if maximizada && !completa {
                estados.push(1);
            }
        }
        c.enviar(Mensaje::nuevo(objeto, 0).i32(ancho).i32(alto).arreglo(&estados));
        self.configurar_xdg(c, s);
    }

    /// El `commit` de una superficie que es ventana.
    pub fn confirmar_toplevel(&mut self, c: &mut Cliente, s: u32) {
        let Some((objeto, version)) =
            c.objetos.iter().find(|o| matches!(o.1.1, Que::Toplevel(x) if x == s)).map(|o| (*o.0, o.1.0.version))
        else {
            return;
        };
        let Some(sup) = c.superficies.get_mut(&s) else { return };
        let con_contenido = sup.con_contenido();
        let Some(x) = sup.xdg.as_mut() else { return };
        if !x.configurada {
            x.configurada = true;
            if version >= 5 {
                // Maximizar, pantalla completa y minimizar.
                c.enviar(Mensaje::nuevo(objeto, 3).arreglo(&[2, 3, 4]));
            }
            if version >= 4 {
                c.enviar(Mensaje::nuevo(objeto, 2).i32(self.monitor.ancho as i32).i32(self.monitor.alto as i32));
            }
            self.configurar_toplevel(c, s);
            return;
        }
        match self.ventana_de(c.id, s) {
            None if con_contenido => self.abrir_toplevel(c, s),
            Some(i) if !con_contenido => {
                // Sin búfer se desmapea y empieza de nuevo.
                self.cerrar_ventana(i);
                if let Some(x) = c.superficies.get_mut(&s).and_then(|x| x.xdg.as_mut()) {
                    x.configurada = false;
                }
            }
            _ => {}
        }
    }

    fn abrir_toplevel(&mut self, c: &mut Cliente, s: u32) {
        let g = geometria(c, s);
        let Some(t) = c.toplevels.get(&s) else { return };
        let fija = t.minimo.0 > 0 && t.minimo == t.maximo;
        let dialogo = if t.padre || fija { opcion::DIALOGO } else { 0 };
        let titulo = if t.titulo.is_empty() { String::from("Programa de Linux") } else { t.titulo.clone() };
        let (ancho, alto) = (g.ancho.clamp(1, superficie::LADO_MAXIMO) as u32, g.alto.clamp(1, superficie::LADO_MAXIMO) as u32);
        let (maximizada, completa) = (t.maximizada, t.completa);
        let programa = t.programa.clone();
        let v = match self.escritorio.crear(&titulo, ancho, alto, opcion::SIN_TERMINAR | dialogo) {
            Ok(v) => v,
            Err(f) => {
                eprintln!("linux: wayland: no se pudo crear la ventana «{}»: {}", titulo, f);
                if let Some(o) = c.los_que(|q| matches!(q, Que::Toplevel(x) if *x == s)).first() {
                    c.enviar(Mensaje::nuevo(o.0, 1));
                }
                return;
            }
        };
        let distinta = (v.ancho, v.alto) != (ancho, alto);
        let id = v.id;
        if !self.anotar_ventana(c.id, s, v, false) {
            return;
        }
        self.identificar(id, &programa, c.pid);
        if completa {
            self.avisar_error("la pantalla completa", self.escritorio.cambiar(id, cambio::COMPLETA));
        }
        if distinta || maximizada || completa {
            self.configurar_toplevel(c, s);
        }
    }

    /// Le dice al escritorio qué programa es y de qué distribución.
    pub fn identificar(&self, ventana: u32, programa: &str, pid: i32) {
        let distribucion = TABLA.proceso(pid).map(|p| p.mundo.nombre.clone()).unwrap_or_default();
        self.avisar_error("identificar la ventana", self.escritorio.identificar(ventana, programa, &distribucion));
    }

    fn avisar_error(&self, que: &str, r: Result<(), entorno::llamar::Fallo>) {
        if let Err(f) = r {
            eprintln!("linux: wayland: falló {}: {}", que, f);
        }
    }

    fn anotar_ventana(&mut self, cliente: u64, s: u32, v: entorno::ventanas::Ventana, popup: bool) -> bool {
        let inscripcion = match crate::reactor::observar(
            &v.sucesos,
            nv::interfaz::senales::LEGIBLE | nv::interfaz::senales::PAR_CERRADO,
            &self.campana,
        ) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("linux: wayland: no se pudo observar una ventana: {}", e.nombre());
                self.avisar_error("cerrar la ventana", self.escritorio.cerrar(v));
                return false;
            }
        };
        let nueva = Ventana {
            cliente,
            superficie: s,
            v,
            popup,
            memoria: None,
            memoria_nueva: false,
            lienzo: Vec::new(),
            dano: None,
            entera: true,
            estado: 0,
            foco: false,
            inscripcion: Some(inscripcion),
        };
        self.ventanas.push(nueva);
        true
    }

    /// Muestra la superficie de una ventana de X (`xwayland_shell_v1`) que ya
    /// tiene contenido. La llama su gestor de ventanas, que además atiende el
    /// `Suceso::Cerrar`.
    pub fn mostrar_x11(&mut self, c: &mut Cliente, s: u32, x: &VentanaX<'_>) -> bool {
        let es_de_x = c.superficies.get(&s).is_some_and(|sup| matches!(sup.papel, Papel::Xwayland { .. }) && sup.con_contenido());
        if !es_de_x || self.ventana_de(c.id, s).is_some() {
            return false;
        }
        let g = geometria(c, s);
        let (ancho, alto) = (g.ancho.clamp(1, superficie::LADO_MAXIMO) as u32, g.alto.clamp(1, superficie::LADO_MAXIMO) as u32);
        let creada = match x.madre {
            Some((madre, px, py)) => {
                let Some(i) = self.ventana_de(c.id, madre) else { return false };
                self.escritorio.crear_hija(self.ventanas[i].v.id, px, py, ancho, alto, 0)
            }
            None => {
                let marco = if x.marco { 0 } else { opcion::SIN_MARCO };
                let dialogo = if x.dialogo { opcion::DIALOGO } else { 0 };
                self.escritorio.crear(x.titulo, ancho, alto, opcion::SIN_TERMINAR | marco | dialogo)
            }
        };
        match creada {
            Ok(v) => self.anotar_ventana(c.id, s, v, x.madre.is_some()),
            Err(f) => {
                eprintln!("linux: wayland: no se pudo crear una ventana de X: {}", f);
                false
            }
        }
    }

    pub fn cerrar_ventana(&mut self, i: usize) {
        if i >= self.ventanas.len() {
            return;
        }
        let mut v = self.ventanas.remove(i);
        v.inscripcion = None;
        // Que el escritorio ya la haya quitado no es un fallo.
        if let Err(f) = self.escritorio.cerrar(v.v)
            && f.error != Error::NoEncontrado
        {
            eprintln!("linux: wayland: no se pudo cerrar una ventana: {}", f);
        }
    }

    /// El `commit` de una superficie que es un menú.
    pub fn confirmar_popup(&mut self, c: &mut Cliente, s: u32) {
        let Some(sup) = c.superficies.get_mut(&s) else { return };
        let con_contenido = sup.con_contenido();
        let Some(x) = sup.xdg.as_mut() else { return };
        let primera = !x.configurada;
        x.configurada = true;
        let Some(p) = c.popups.get(&s) else { return };
        if p.terminado {
            return;
        }
        if primera {
            self.abrir_popup(c, s);
        } else if !con_contenido {
            if let Some(i) = self.ventana_de(c.id, s) {
                // Todavía sin dibujar: no es desmapearlo.
                if !self.ventanas[i].lienzo.is_empty() {
                    self.cerrar_ventana(i);
                }
            }
        }
    }

    /// Calcula el lugar de un menú respecto a su madre.
    fn situar(&mut self, c: &Cliente, madre: usize, p: &Posicionador) -> Caja {
        let pantalla = match self.escritorio.lugar(self.ventanas[madre].v.id) {
            Ok((x, y, _, _)) => Caja::nueva(-x, -y, self.monitor.ancho as i32, self.monitor.alto as i32),
            Err(f) => {
                eprintln!("linux: wayland: proceso {}: no se sabe dónde está la ventana: {}", c.pid, f);
                Caja::nueva(-16384, -16384, 32768, 32768)
            }
        };
        p.colocar(pantalla)
    }

    fn abrir_popup(&mut self, c: &mut Cliente, s: u32) {
        let Some(p) = c.popups.get(&s) else { return };
        let (objeto, posicion, agarra) = (p.objeto, p.posicion, p.agarra);
        let madre = p.madre.and_then(|m| self.ventana_de(c.id, m));
        let Some(madre) = madre else {
            // Sin madre a la vista no hay dónde ponerlo.
            c.enviar(Mensaje::nuevo(objeto, 1));
            if let Some(p) = c.popups.get_mut(&s) {
                p.terminado = true;
            }
            return;
        };
        let lugar = self.situar(c, madre, &posicion);
        let ancho = lugar.ancho.clamp(1, superficie::LADO_MAXIMO) as u32;
        let alto = lugar.alto.clamp(1, superficie::LADO_MAXIMO) as u32;
        let opciones = if agarra { opcion::AGARRE } else { 0 };
        match self.escritorio.crear_hija(self.ventanas[madre].v.id, lugar.x, lugar.y, ancho, alto, opciones) {
            Ok(v) => {
                if !self.anotar_ventana(c.id, s, v, true) {
                    return;
                }
            }
            Err(f) => {
                eprintln!("linux: wayland: no se pudo crear un menú: {}", f);
                c.enviar(Mensaje::nuevo(objeto, 1));
                return;
            }
        }
        if let Some(p) = c.popups.get_mut(&s) {
            p.lugar = lugar;
        }
        self.configurar_popup(c, s);
        if agarra {
            self.reenfocar(c);
        }
    }

    fn configurar_popup(&mut self, c: &mut Cliente, s: u32) {
        let Some(p) = c.popups.get(&s) else { return };
        let (objeto, l) = (p.objeto, p.lugar);
        c.enviar(Mensaje::nuevo(objeto, 0).i32(l.x).i32(l.y).i32(l.ancho).i32(l.alto));
        self.configurar_xdg(c, s);
    }

    /// Cierra un menú y lo que cuelga de él.
    fn terminar_popup(&mut self, c: &mut Cliente, s: u32, avisar: bool) {
        let hijos: Vec<u32> = c.popups.iter().filter(|p| p.1.madre == Some(s) && !p.1.terminado).map(|p| *p.0).collect();
        for h in hijos {
            self.terminar_popup(c, h, true);
        }
        let Some(p) = c.popups.get_mut(&s) else { return };
        p.terminado = true;
        let objeto = p.objeto;
        if avisar {
            c.enviar(Mensaje::nuevo(objeto, 1));
        }
        if let Some(i) = self.ventana_de(c.id, s) {
            self.cerrar_ventana(i);
        }
        self.reenfocar(c);
    }

    pub fn de_xdg(&mut self, c: &mut Cliente, id: u32, version: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        let metodo = Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" };
        let Some((_, que)) = c.objetos.get(&id) else { return Ok(()) };
        match que {
            Que::Posicionador(p) => {
                let mut p = *p;
                match op {
                    0 => {
                        c.borrar(id);
                        return Ok(());
                    }
                    1 => (p.ancho, p.alto) = (a.medida()?, a.medida()?),
                    2 => p.rect = Caja::nueva(a.medida()?, a.medida()?, a.medida()?, a.medida()?),
                    3 => p.ancla = a.u32()?,
                    4 => p.gravedad = a.u32()?,
                    5 => p.ajuste = a.u32()?,
                    6 => p.desplazamiento = (a.medida()?, a.medida()?),
                    // Reactivo y lo que medirá la madre: se recoloca al pedirlo.
                    7..=9 => return Ok(()),
                    _ => return Err(metodo),
                }
                if let Some((_, Que::Posicionador(x))) = c.objetos.get_mut(&id) {
                    *x = p;
                }
            }
            &Que::Xdg(s) => match op {
                0 => {
                    if c.toplevels.contains_key(&s) || c.popups.contains_key(&s) {
                        return Err(Fallo { objeto: id, codigo: 3, texto: "todavía tiene su papel" });
                    }
                    if let Some(x) = c.superficies.get_mut(&s) {
                        x.xdg = None;
                    }
                    c.borrar(id);
                }
                1 => {
                    let nuevo = a.u32()?;
                    let Some(sup) = c.superficies.get_mut(&s) else { return Ok(()) };
                    if !matches!(sup.papel, Papel::Ninguno | Papel::Toplevel) || c.toplevels.contains_key(&s) {
                        return Err(Fallo { objeto: id, codigo: 2, texto: "la superficie ya tiene un papel" });
                    }
                    sup.papel = Papel::Toplevel;
                    c.nuevo(nuevo, version, Que::Toplevel(s))?;
                    c.toplevels.insert(s, Toplevel::default());
                }
                2 => {
                    let (nuevo, padre, posicionador) = (a.u32()?, a.u32()?, a.u32()?);
                    let Some((_, Que::Posicionador(p))) = c.objetos.get(&posicionador) else {
                        return Err(Fallo { objeto: id, codigo: error::OBJETO, texto: "eso no es un xdg_positioner" });
                    };
                    let posicion = *p;
                    if posicion.ancho <= 0 || posicion.alto <= 0 {
                        return Err(Fallo { objeto: id, codigo: 5, texto: "posicionador incompleto" });
                    }
                    let madre = match c.objetos.get(&padre) {
                        Some((_, Que::Xdg(m))) => Some(*m),
                        _ => None,
                    };
                    let Some(sup) = c.superficies.get_mut(&s) else { return Ok(()) };
                    if !matches!(sup.papel, Papel::Ninguno | Papel::Popup) || c.popups.contains_key(&s) {
                        return Err(Fallo { objeto: id, codigo: 2, texto: "la superficie ya tiene un papel" });
                    }
                    sup.papel = Papel::Popup;
                    c.nuevo(nuevo, version, Que::Popup(s))?;
                    let popup = Popup { objeto: nuevo, madre, posicion, agarra: false, lugar: Caja::default(), terminado: false };
                    c.popups.insert(s, popup);
                }
                3 => {
                    let g = Caja::nueva(a.medida()?, a.medida()?, a.medida()?, a.medida()?);
                    if g.vacia() {
                        return Err(Fallo { objeto: id, codigo: 6, texto: "geometría vacía" });
                    }
                    if let Some(x) = c.superficies.get_mut(&s).and_then(|x| x.xdg.as_mut())
                        && x.geometria != Some(g)
                    {
                        x.geometria = Some(g);
                        self.ensuciar(c.id, s, None);
                    }
                }
                4 => {
                    a.u32()?;
                }
                _ => return Err(metodo),
            },
            &Que::Toplevel(s) => self.de_toplevel(c, id, s, op, a)?,
            &Que::Popup(s) => match op {
                0 => {
                    self.terminar_popup(c, s, false);
                    c.popups.remove(&s);
                    c.borrar(id);
                }
                1 => {
                    let (_asiento, _serie) = (a.u32()?, a.u32()?);
                    if let Some(p) = c.popups.get_mut(&s) {
                        p.agarra = true;
                    }
                }
                2 => {
                    let (posicionador, ficha) = (a.u32()?, a.u32()?);
                    let Some((_, Que::Posicionador(p))) = c.objetos.get(&posicionador) else {
                        return Err(Fallo { objeto: id, codigo: error::OBJETO, texto: "eso no es un xdg_positioner" });
                    };
                    let posicion = *p;
                    let Some(popup) = c.popups.get_mut(&s) else { return Ok(()) };
                    popup.posicion = posicion;
                    let madre = popup.madre.and_then(|m| self.ventana_de(c.id, m));
                    if let (Some(madre), Some(i)) = (madre, self.ventana_de(c.id, s)) {
                        let lugar = self.situar(c, madre, &posicion);
                        let ventana = self.ventanas[i].v.id;
                        self.avisar_error("mover un menú", self.escritorio.colocar(ventana, lugar.x, lugar.y));
                        let v = &mut self.ventanas[i];
                        v.v.ancho = lugar.ancho.clamp(1, superficie::LADO_MAXIMO) as u32;
                        v.v.alto = lugar.alto.clamp(1, superficie::LADO_MAXIMO) as u32;
                        v.entera = true;
                        if let Some(p) = c.popups.get_mut(&s) {
                            p.lugar = lugar;
                        }
                        c.enviar(Mensaje::nuevo(id, 2).u32(ficha));
                        self.configurar_popup(c, s);
                    }
                }
                _ => return Err(metodo),
            },
            &Que::Decoracion(s) => match op {
                0 => {
                    if let Some(t) = c.toplevels.get_mut(&s) {
                        t.decoracion = None;
                    }
                    c.borrar(id);
                }
                1 | 2 => {
                    if op == 1 {
                        a.u32()?;
                    }
                    // Siempre del lado del servidor.
                    c.enviar(Mensaje::nuevo(id, 0).u32(2));
                    self.configurar_xdg(c, s);
                }
                _ => return Err(metodo),
            },
            _ => return Err(metodo),
        }
        Ok(())
    }

    fn de_toplevel(&mut self, c: &mut Cliente, id: u32, s: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        if op == 0 {
            if let Some(i) = self.ventana_de(c.id, s) {
                self.cerrar_ventana(i);
            }
            c.toplevels.remove(&s);
            if let Some(x) = c.superficies.get_mut(&s).and_then(|x| x.xdg.as_mut()) {
                x.configurada = false;
            }
            c.borrar(id);
            return Ok(());
        }
        let ventana = self.ventana_de(c.id, s).map(|i| self.ventanas[i].v.id);
        let mut pedir = None;
        let mut reconfigurar = false;
        let Some(t) = c.toplevels.get_mut(&s) else { return Ok(()) };
        match op {
            1 => t.padre = a.u32()? != 0,
            2 => {
                t.titulo = a.texto()?;
                if let Some(i) = self.ventana_de(c.id, s) {
                    let r = self.escritorio.titulo(&self.ventanas[i].v, &t.titulo);
                    self.avisar_error("poner el título", r);
                }
            }
            3 => {
                t.programa = a.texto()?;
                if let Some(v) = ventana {
                    self.identificar(v, &t.programa, c.pid);
                }
            }
            // El menú de ventana: no hay.
            4 => {}
            5 => {
                if let Some(v) = ventana {
                    self.avisar_error("mover la ventana", self.escritorio.arrastrar(v, 0));
                }
            }
            6 => {
                let (_asiento, _serie, borde) = (a.u32()?, a.u32()?, a.u32()?);
                // Los bordes: arriba 1, abajo 2, izquierda 4, derecha 8.
                let lados = u32::from(borde & 4 != 0) | u32::from(borde & 8 != 0) << 1 | (borde & 3) << 2;
                if let Some(v) = ventana
                    && lados != 0
                {
                    self.avisar_error("estirar la ventana", self.escritorio.arrastrar(v, lados));
                }
            }
            7 => t.maximo = (a.medida()?, a.medida()?),
            8 => t.minimo = (a.medida()?, a.medida()?),
            // El mosaico ya reparte todo el sitio: maximizar solo se anota.
            9 | 10 => {
                t.maximizada = op == 9;
                reconfigurar = true;
            }
            11 | 12 => {
                t.completa = op == 11;
                pedir = Some(if op == 11 { cambio::COMPLETA } else { cambio::NO_COMPLETA });
                reconfigurar = true;
            }
            13 => pedir = Some(cambio::MINIMIZAR),
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        if let (Some(v), Some(q)) = (ventana, pedir) {
            self.avisar_error("cambiar la ventana", self.escritorio.cambiar(v, q));
        }
        if reconfigurar && c.superficies.get(&s).and_then(|x| x.xdg.as_ref()).is_some_and(|x| x.configurada) {
            self.configurar_toplevel(c, s);
        }
        Ok(())
    }

    pub fn ficha(&mut self) -> String {
        format!("nuvarok-{}", self.serie())
    }

    /// `xdg_activation_v1.activate`: traer al frente.
    pub fn activar(&mut self, c: &mut Cliente, ficha: &str, s: u32) {
        if !ficha.starts_with("nuvarok-") {
            return;
        }
        if let Some(i) = self.ventana_de(c.id, s) {
            let id = self.ventanas[i].v.id;
            self.avisar_error("enfocar la ventana", self.escritorio.cambiar(id, cambio::ENFOCAR));
        }
    }

    /// Lee lo que el escritorio dice de cada ventana.
    pub fn atender_ventanas(&mut self) {
        let mut i = 0;
        while i < self.ventanas.len() {
            // Con tope: una ventana con muchos sucesos sigue en la otra vuelta.
            for n in 0..64 {
                if n == 63 {
                    // El canal solo avisa cuando llega algo nuevo.
                    self.timbre.tocar();
                }
                let Some(v) = self.ventanas.get(i) else { return };
                let (id, cliente) = (v.v.id, v.cliente);
                let suceso = match v.v.sucesos.leer() {
                    Ok(m) => match Suceso::leer(&m.datos) {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("linux: wayland: suceso mal formado del escritorio: {}", e.nombre());
                            continue;
                        }
                    },
                    Err(Error::ParCerrado) => {
                        self.cerrar_ventana(i);
                        break;
                    }
                    Err(_) => break,
                };
                self.con_cliente(cliente, |s, c| s.suceso(c, id, suceso));
            }
            i += 1;
        }
    }

    fn suceso(&mut self, c: &mut Cliente, ventana: u32, suceso: Suceso) {
        let Some(i) = self.ventanas.iter().position(|v| v.v.id == ventana) else { return };
        let (s, popup) = (self.ventanas[i].superficie, self.ventanas[i].popup);
        if self.suceso_x11(c, i, &suceso) {
            return;
        }
        match suceso {
            Suceso::Tamano { ancho, alto } => {
                let v = &mut self.ventanas[i];
                (v.v.ancho, v.v.alto) = (ancho, alto);
                v.entera = true;
                if !popup {
                    self.configurar_toplevel(c, s);
                }
            }
            Suceso::Estado(bits) => {
                let v = &mut self.ventanas[i];
                let antes = v.estado;
                v.estado = bits;
                if antes & estado::MINIMIZADA != bits & estado::MINIMIZADA && bits & estado::MINIMIZADA == 0 {
                    v.entera = true;
                }
                if let Some(t) = c.toplevels.get_mut(&s) {
                    // La persona también la pone y la quita a su gusto.
                    if antes & estado::COMPLETA != bits & estado::COMPLETA {
                        t.completa = bits & estado::COMPLETA != 0;
                    }
                    self.configurar_toplevel(c, s);
                }
            }
            Suceso::Foco(si) => {
                self.ventanas[i].foco = si;
                self.foco(c, s, si);
                if !popup {
                    self.configurar_toplevel(c, s);
                }
            }
            Suceso::Cerrar => {
                if popup {
                    self.terminar_popup(c, s, true);
                } else if let Some(o) = c.los_que(|q| matches!(q, Que::Toplevel(x) if *x == s)).first() {
                    c.enviar(Mensaje::nuevo(o.0, 1));
                }
            }
            Suceso::Tecla(t) => self.tecla(c, s, t),
            Suceso::Raton { x, y, botones, cambiados } => self.raton(c, s, (x, y), botones, cambiados),
            Suceso::Rueda { x, y, pasos } => self.rueda(c, s, (x, y), pasos),
            Suceso::Fuera => self.fuera(c, s),
            Suceso::Movimiento { dx, dy } => self.movimiento(c, dx, dy),
            Suceso::Captura(si) => self.captura(c, s, si),
            Suceso::Tema => self.releer_teclado(c),
            Suceso::Preedicion(t) => self.preedicion(c, &t),
        }
    }

    /// Compone y presenta las ventanas que cambiaron.
    pub fn componer(&mut self) {
        for i in 0..self.ventanas.len() {
            let v = &self.ventanas[i];
            // Lo minimizado se compone cuando vuelva a verse.
            if !v.entera && v.dano.is_none() || v.minimizada() {
                continue;
            }
            let (cliente, s) = (v.cliente, v.superficie);
            let Some(c) = self.clientes.get(&cliente) else { continue };
            let g = geometria(c, s);
            let v = &mut self.ventanas[i];
            let dano = v.dano.take().unwrap_or_default();
            let pedida = core::mem::take(&mut v.entera);
            if g.vacia() {
                continue;
            }
            // El menú mide lo que su contenido; la ventana, lo que le toca.
            let todo = if v.popup { Caja::nueva(0, 0, g.ancho.min(4096), g.alto.min(4096)) } else { v.todo() };
            if todo.vacia() || i64::from(todo.ancho) * i64::from(todo.alto) > superficie::PIXELES_MAXIMOS {
                continue;
            }
            let (ancho, alto) = (todo.ancho as usize, todo.alto as usize);
            let bytes = (ancho * alto * 4) as u64;
            let entera = pedida || v.lienzo.len() != ancho * alto;
            if v.lienzo.len() != ancho * alto {
                v.lienzo.clear();
                if v.lienzo.try_reserve_exact(ancho * alto).is_err() {
                    eprintln!("linux: wayland: no hay memoria para una ventana de {}×{}", ancho, alto);
                    continue;
                }
                v.lienzo.resize(ancho * alto, 0);
            }
            if v.memoria.as_ref().is_none_or(|m| m.1 < bytes) {
                match Memoria::crear(bytes) {
                    Ok(m) => (v.memoria, v.memoria_nueva) = (Some((m, bytes)), true),
                    Err(e) => {
                        eprintln!("linux: wayland: no hay memoria para una ventana: {}", e.nombre());
                        continue;
                    }
                }
            }
            let zona = if entera { todo } else { dano.mover(-g.x, -g.y).cruzar(&todo) };
            if zona.vacia() {
                continue;
            }
            let lienzo = &mut v.lienzo;
            // Si lo de más atrás tapa la zona, se copia tal cual; si no, antes
            // se deja transparente.
            let mut primera = true;
            superficie::recorrer(&c.superficies, s, &mut |_, sup, x, y| {
                let (x, y) = (x - g.x, y - g.y);
                let limpio = primera && sup.tapa(zona, x, y);
                if primera && !limpio {
                    borrar(lienzo, ancho, zona);
                }
                primera = false;
                sup.pintar(lienzo, ancho, zona, x, y, limpio);
            });
            if primera {
                borrar(lienzo, ancho, zona);
            }
            let Some((memoria, _)) = &v.memoria else { continue };
            // Se pasa a alfa suelto en el mismo lienzo y de él se escribe: fuera
            // de la zona no se vuelve a leer y dentro se rehace cada vez. Si la
            // zona es de lado a lado van varios renglones en cada escritura.
            let columnas = zona.x as usize..zona.derecha() as usize;
            let por_vez = if columnas.len() == ancho { (16 * 1024 / ancho).max(1) } else { 1 };
            let abajo = zona.abajo() as usize;
            let mut fallo = None;
            for y in (zona.y as usize..abajo).step_by(por_vez) {
                let desde = y * ancho + columnas.start;
                let largo = (por_vez.min(abajo - y) - 1) * ancho + columnas.len();
                let Some(r) = v.lienzo.get_mut(desde..desde + largo) else { break };
                r.iter_mut().filter(|p| **p >> 24 != 255).for_each(|p| *p = superficie::sin_premultiplicar(*p));
                if let Err(e) = memoria.escribir((desde * 4) as u64, superficie::como_bytes(r)) {
                    fallo = Some(e);
                    break;
                }
            }
            if let Some(e) = fallo {
                eprintln!("linux: wayland: no se pudo escribir una ventana: {}", e.nombre());
                continue;
            }
            let cambio = [zona.x as u32, zona.y as u32, zona.ancho as u32, zona.alto as u32];
            let nueva = v.memoria_nueva.then_some(memoria);
            match self.escritorio.presentar(&v.v, nueva, ancho as u32, alto as u32, cambio) {
                Ok(()) => v.memoria_nueva = false,
                // El aviso de que se cerró llega por su canal.
                Err(f) if f.error == Error::NoEncontrado => {}
                Err(f) => eprintln!("linux: wayland: no se pudo presentar una ventana: {}", f),
            }
        }
    }
}
