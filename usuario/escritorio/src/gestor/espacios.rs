//! Los espacios (numerados, con nombre y especiales) y las pantallas donde se ven.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dibujo::Rect;

use super::*;
use crate::atajos::{CualPantalla, Destino};
use crate::conducta::IdaYVuelta;

/// Con nombre o especiales, como mucho.
const MAX_CON_NOMBRE: usize = 64;

/// Un espacio, para enseñarlo.
#[derive(Clone, Debug)]
pub struct DatosDeUno<'a> {
    pub indice: usize,
    /// `3`, `web` o `especial:notas`.
    pub nombre: &'a str,
    /// El que se le puso o le dio una regla.
    pub rotulo: &'a str,
    pub especial: bool,
    pub ventanas: usize,
    pub visible: bool,
    pub activo: bool,
    pub urgente: bool,
    /// La pantalla en que se ve o en que se vería.
    pub pantalla: usize,
    pub acomodo: &'static str,
}

/// En qué quedó un deslizamiento con los dedos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desliz {
    Vuelve,
    Cambia,
}

impl Gestor {
    /// Cuántos llevan número.
    pub fn numerados(&self) -> usize {
        self.espacios.iter().take_while(|e| e.nombre.parse::<usize>().is_ok()).count()
    }

    /// Deja tantos numerados como tocan, al menos uno por pantalla.
    pub(super) fn numerar(&mut self) {
        let cuantos = self.conducta.espacios.max(self.vistas.len()).max(1);
        let habia = self.numerados();
        if habia > cuantos {
            // Las ventanas de los que ya no existen van al último.
            for n in cuantos..habia {
                self.vaciar_en(n, cuantos - 1);
            }
            self.espacios.drain(cuantos..habia);
            self.renumerar(|n| if n < cuantos { n } else if n < habia { cuantos - 1 } else { n - (habia - cuantos) });
        } else if habia < cuantos {
            let nuevos = (habia..cuantos).map(|n| Espacio { nombre: (n + 1).to_string(), ..Espacio::default() });
            self.espacios.splice(habia..habia, nuevos);
            if habia > 0 {
                self.renumerar(|n| if n < habia { n } else { n + (cuantos - habia) });
            }
        }
    }

    /// Los espacios cambiaron de lugar en la lista: `f` dice adónde fue cada uno.
    fn renumerar(&mut self, f: impl Fn(usize) -> usize) {
        self.ventanas.iter_mut().for_each(|v| v.espacio = f(v.espacio));
        self.fantasmas.iter_mut().for_each(|x| x.v.espacio = f(x.v.espacio));
        for e in &mut self.espacios {
            e.previo = e.previo.map(&f);
        }
        for v in &mut self.vistas {
            // Una pantalla recién puesta todavía no tiene.
            if v.espacio != usize::MAX {
                v.espacio = f(v.espacio);
            }
            v.especial = v.especial.map(&f);
            v.previo = v.previo.map(&f);
            (v.transicion, v.de_especial, v.desliz) = (None, None, None);
        }
        self.actual = f(self.actual);
    }

    /// Pasa todo lo de un espacio a otro.
    fn vaciar_en(&mut self, de: usize, a: usize) {
        let ids = self.espacios[de].acomodo.ids();
        for id in ids {
            self.espacios[de].acomodo.quitar(id);
            self.meter_en_acomodo(id, a, None);
        }
        let historia = core::mem::take(&mut self.espacios[de].historia);
        self.espacios[a].historia.splice(0..0, historia);
        for v in self.ventanas.iter_mut().filter(|v| v.espacio == de) {
            v.espacio = a;
            v.completa = false;
        }
    }

    /// Los que las reglas quieren siempre.
    pub(super) fn abrir_persistentes(&mut self) {
        let nombres: Vec<String> = self.reglas.persistentes().map(|p| p.0).filter(|n| n.parse::<usize>().is_err()).collect();
        for n in nombres {
            self.llamado(&n, true);
        }
    }

    fn persistente(&self, n: usize) -> bool {
        n < self.numerados() || self.reglas.persistentes().any(|p| p.0.eq_ignore_ascii_case(&self.espacios[n].nombre))
    }

    /// El espacio con ese nombre (`web`, `especial:notas`); si no está, se hace.
    fn llamado(&mut self, nombre: &str, crear: bool) -> Option<usize> {
        let igual = |e: &Espacio| e.nombre.eq_ignore_ascii_case(nombre) || (!e.rotulo.is_empty() && e.rotulo.eq_ignore_ascii_case(nombre));
        if let Some(n) = self.espacios.iter().position(|e| !e.nombre.is_empty() && igual(e)) {
            return Some(n);
        }
        // Los números son de los numerados.
        if !crear || nombre.is_empty() || nombre.parse::<usize>().is_ok() {
            return None;
        }
        let nuevo = Espacio { nombre: String::from(nombre), especial: nombre.starts_with("especial:"), ..Espacio::default() };
        let desde = self.numerados();
        let n = match self.espacios.iter().position(|e| e.nombre.is_empty()) {
            Some(n) => {
                self.espacios[n] = nuevo;
                n
            }
            None if self.espacios.len() < desde + MAX_CON_NOMBRE => {
                self.espacios.push(nuevo);
                self.espacios.len() - 1
            }
            None => return None,
        };
        self.regir_espacios();
        Some(n)
    }

    /// Suelta los que tienen nombre y ya no hacen falta.
    pub(super) fn soltar_vacios(&mut self, ahora: u64) {
        if self.conducta.cerrar_especial_vacio {
            for i in 0..self.vistas.len() {
                if self.vistas[i].especial.is_some_and(|n| !self.ocupado(n)) {
                    self.cerrar_especial(i, ahora);
                }
            }
        }
        for n in self.numerados()..self.espacios.len() {
            let en_uso = self.espacios[n].nombre.is_empty()
                || self.visible(n)
                || self.ventanas.iter().any(|v| v.espacio == n)
                || self.fantasmas.iter().any(|f| f.v.espacio == n)
                || self.vistas.iter().any(|v| v.transicion.as_ref().is_some_and(|t| t.de == n) || v.de_especial.as_ref().is_some_and(|t| t.espacio == n));
            if !en_uso && !self.persistente(n) {
                self.espacios[n] = Espacio::default();
                self.espacios.iter_mut().for_each(|e| e.previo = e.previo.filter(|p| *p != n));
                self.vistas.iter_mut().for_each(|v| v.previo = v.previo.filter(|p| *p != n));
            }
        }
        while self.espacios.len() > self.numerados() && self.espacios.last().is_some_and(|e| e.nombre.is_empty()) {
            self.espacios.pop();
        }
    }

    /// A cada pantalla, un espacio suyo.
    pub(super) fn asentar(&mut self) {
        let hay = self.espacios.len();
        for i in 0..self.vistas.len() {
            let n = self.vistas[i].espacio;
            if n >= hay || self.espacios[n].nombre.is_empty() || self.vistas[..i].iter().any(|v| v.espacio == n) {
                self.vistas[i].espacio = self.espacio_para(i);
            }
            let v = &mut self.vistas[i];
            (v.transicion, v.de_especial, v.desliz) = (None, None, None);
            v.especial = v.especial.filter(|n| *n < hay);
            let (clave, espacio) = (v.clave, v.espacio);
            self.espacios[espacio].hogar.get_or_insert(clave);
        }
        let v = &self.vistas[self.activa];
        self.actual = v.especial.unwrap_or(v.espacio);
    }

    /// El espacio que le toca a una pantalla que no tiene: el que digan las reglas, uno
    /// que se veía en ella, uno vacío o el que haya.
    fn espacio_para(&self, vista: usize) -> usize {
        let clave = self.vistas[vista].clave;
        let nombre = &self.vistas[vista].nombre;
        let libres = || {
            (0..self.espacios.len())
                .filter(|n| !self.espacios[*n].especial && !self.espacios[*n].nombre.is_empty())
                .filter(move |n| !self.vistas.iter().enumerate().any(|(i, v)| i != vista && v.espacio == *n))
        };
        let suyo = |n: &usize| self.espacios[*n].hogar == Some(clave);
        let de_regla = self.reglas.predeterminado(nombre);
        libres()
            .find(|n| de_regla.is_some_and(|r| self.espacios[*n].nombre.eq_ignore_ascii_case(r)))
            .or_else(|| libres().find(|n| suyo(n) && self.ocupado(*n)))
            .or_else(|| libres().find(suyo))
            .or_else(|| libres().find(|n| !self.ocupado(*n) && self.vista_de_regla(*n).is_none_or(|v| v == vista)))
            .or_else(|| libres().next())
            .unwrap_or(0)
    }

    // --- Las pantallas ---------------------------------------------------------------------

    /// Qué pantallas hay además de la principal y dónde está cada una en el plano. Lo
    /// de una que se fue queda en su espacio, al que se llega como a cualquiera, y
    /// vuelve con ella.
    pub fn poner_otras(&mut self, otras: &[(ClaveVista, Rect)], ahora: u64) {
        let iguales =
            self.vistas.len() == otras.len() + 1 && self.vistas[1..].iter().zip(otras).all(|(v, o)| (v.clave, v.pantalla) == *o);
        if iguales {
            return;
        }
        let activa = self.vistas[self.activa].clave;
        let mut antes = core::mem::take(&mut self.vistas);
        let mut nuevas = alloc::vec![antes.remove(0)];
        for &(clave, pantalla) in otras {
            nuevas.push(match antes.iter().position(|v| v.clave == clave) {
                Some(i) => Vista { pantalla, ..antes.remove(i) },
                // Sin espacio todavía: se lo da `asentar`.
                None => Vista { nombre: format!("pantalla-{}", nuevas.len() + 1), ..Vista::nueva(clave, pantalla, usize::MAX) },
            });
        }
        self.vistas = nuevas;
        self.activa = self.vistas.iter().position(|v| v.clave == activa).unwrap_or(0);
        self.arrastre = None;
        self.numerar();
        self.asentar();
        self.fantasmas.clear();
        self.acomodar(ahora);
    }

    /// Cómo se llama cada pantalla en las reglas (su conector), la principal primero.
    pub fn nombrar_pantallas(&mut self, nombres: &[String]) {
        for (v, n) in self.vistas.iter_mut().zip(nombres) {
            v.nombre.clone_from(n);
        }
        self.espacios.iter_mut().for_each(|e| e.rige = None);
    }

    pub fn nombre_de_pantalla(&self, vista: usize) -> &str {
        self.vistas.get(vista).map_or("", |v| v.nombre.as_str())
    }

    /// Lo que toman las barras de una pantalla: arriba, derecha, abajo, izquierda.
    pub fn reservar(&mut self, vista: usize, orillas: [i32; 4]) {
        let Some(v) = self.vistas.get_mut(vista) else { return };
        let (ancho, alto) = (v.pantalla.ancho / 2, v.pantalla.alto / 2);
        let [a, d, b, i] = orillas.map(|o| o.max(0));
        v.reserva = [a.min(alto), d.min(ancho), b.min(alto), i.min(ancho)];
    }

    pub fn reservado(&self, vista: usize) -> [i32; 4] {
        self.vistas.get(vista).map_or([0; 4], |v| v.reserva)
    }

    /// Cuántas pantallas hay.
    /// Si en alguna pantalla se está pasando de un espacio a otro.
    pub fn cambia_de_espacio(&self) -> bool {
        self.vistas.iter().any(|v| v.transicion.is_some() || v.de_especial.is_some() || v.desliz.is_some())
    }

    pub fn vistas(&self) -> usize {
        self.vistas.len()
    }

    /// La que tiene el foco.
    pub fn vista_activa(&self) -> usize {
        self.activa
    }

    pub fn pantalla_de(&self, vista: usize) -> Rect {
        self.vistas.get(vista).map_or(self.medidas.pantalla, |v| v.pantalla)
    }

    /// La pantalla sin lo que toman las barras.
    pub fn libre_de(&self, vista: usize) -> Rect {
        self.vistas.get(vista).map_or(self.medidas.pantalla, Vista::libre)
    }

    /// El espacio que muestra una pantalla y el especial que tiene encima.
    pub fn espacios_de(&self, vista: usize) -> (usize, Option<usize>) {
        self.vistas.get(vista).map_or((0, None), |v| (v.espacio, v.especial))
    }

    /// La que tiene ese punto.
    pub fn vista_en(&self, x: i32, y: i32) -> Option<usize> {
        self.vistas.iter().position(|v| v.pantalla.contiene(x, y))
    }

    pub(super) fn visible(&self, espacio: usize) -> bool {
        self.vistas.iter().any(|v| v.espacio == espacio || v.especial == Some(espacio))
    }

    /// La pantalla que lo muestra.
    pub(super) fn vista_con(&self, espacio: usize) -> Option<usize> {
        self.vistas.iter().position(|v| v.espacio == espacio || v.especial == Some(espacio))
    }

    /// Si esa pantalla muestra una ventana completa.
    pub fn completa_en(&self, vista: usize) -> bool {
        self.vistas
            .get(vista)
            .is_some_and(|v| self.completa_de(v.espacio).is_some() || v.especial.is_some_and(|n| self.completa_de(n).is_some()))
    }

    /// La pantalla con que se acomoda un espacio: la que lo muestra; si ninguna, la
    /// suya, y si ya no está, la principal.
    pub(super) fn vista_para(&self, espacio: usize) -> usize {
        let hogar = self.espacios.get(espacio).and_then(|e| e.hogar);
        self.vista_con(espacio).or_else(|| self.vistas.iter().position(|v| Some(v.clave) == hogar)).unwrap_or(0)
    }

    pub(super) fn pantalla_del(&self, espacio: usize) -> Rect {
        self.vistas[self.vista_para(espacio)].pantalla
    }

    /// La que una regla le da a ese espacio, si está puesta.
    fn vista_de_regla(&self, espacio: usize) -> Option<usize> {
        let quiere = self.espacios[espacio].rige.as_ref()?.espacio.pantalla.as_ref()?;
        let p = crate::reglas::Patron::de(quiere);
        self.vistas.iter().position(|v| p.casa(&v.nombre))
    }

    pub fn resolver_pantalla(&self, cual: &CualPantalla) -> Option<usize> {
        let n = self.vistas.len();
        match cual {
            CualPantalla::Actual => Some(self.activa),
            CualPantalla::Numero(i) => Some(*i).filter(|i| *i < n),
            CualPantalla::Relativa(d) => Some((self.activa as i32 + d).rem_euclid(n as i32) as usize),
            CualPantalla::Hacia(d) => self.vista_hacia(*d),
            CualPantalla::Nombre(t) => {
                let p = crate::reglas::Patron::de(t);
                self.vistas.iter().position(|v| p.casa(&v.nombre))
            }
        }
    }

    /// La pantalla más cercana a la activa en esa dirección.
    pub(super) fn vista_hacia(&self, d: Direccion) -> Option<usize> {
        let de = self.vistas[self.activa].pantalla;
        (0..self.vistas.len())
            .filter(|i| *i != self.activa)
            .filter_map(|i| hacia(de, self.vistas[i].pantalla, d).map(|lejos| (lejos, i)))
            .min()
            .map(|v| v.1)
    }

    /// El foco pasa a otra pantalla.
    pub fn ir_a_vista(&mut self, vista: usize, ahora: u64) {
        if let Some(v) = self.vistas.get(vista) {
            self.ir_a(v.especial.unwrap_or(v.espacio), ahora);
        }
    }

    /// Lleva una ventana a otra pantalla, con el foco.
    pub(super) fn llevar_a_vista(&mut self, id: u32, vista: usize, ahora: u64) {
        let Some(n) = self.vistas.get(vista).map(|v| v.especial.unwrap_or(v.espacio)) else { return };
        self.llevar(id, n, ahora);
        self.enfocar(id, ahora);
    }

    /// Lleva una ventana a otra pantalla; sin `seguir`, el foco se queda.
    pub fn llevar_a_pantalla(&mut self, id: u32, vista: usize, seguir: bool, ahora: u64) {
        match self.vistas.get(vista).map(|v| v.espacio) {
            Some(_) if seguir => self.llevar_a_vista(id, vista, ahora),
            Some(n) => self.llevar(id, n, ahora),
            None => {}
        }
    }

    /// El foco pasa a la pantalla que sigue, y con `ventana`, la que lo tiene va con él.
    pub fn otra_pantalla(&mut self, ventana: bool, ahora: u64) {
        let otra = (self.activa + 1) % self.vistas.len();
        if otra == self.activa {
            return;
        }
        match self.foco().filter(|_| ventana) {
            Some(id) => self.llevar_a_vista(id, otra, ahora),
            None => self.ir_a_vista(otra, ahora),
        }
    }

    // --- Ir y venir ------------------------------------------------------------------------------

    pub fn ocupado(&self, espacio: usize) -> bool {
        self.ventanas.iter().any(|v| v.espacio == espacio && !v.minimizada)
    }

    pub fn es_especial(&self, espacio: usize) -> bool {
        self.espacios.get(espacio).is_some_and(|e| e.especial)
    }

    /// Cómo se llama un espacio para las reglas.
    pub fn nombre_de_espacio(&self, espacio: usize) -> &str {
        self.espacios.get(espacio).map_or("", |e| e.nombre.as_str())
    }

    /// Todos los que hay, en orden.
    pub fn espacios(&self) -> impl Iterator<Item = DatosDeUno<'_>> {
        self.espacios.iter().enumerate().filter(|(_, e)| !e.nombre.is_empty()).map(|(indice, e)| {
            let suyas = || self.ventanas.iter().filter(move |v| v.espacio == indice);
            let rotulo = e.rige.as_ref().and_then(|r| r.espacio.nombre.as_deref()).filter(|_| e.rotulo.is_empty());
            DatosDeUno {
                indice,
                nombre: &e.nombre,
                rotulo: rotulo.unwrap_or(&e.rotulo),
                especial: e.especial,
                ventanas: suyas().count(),
                visible: self.visible(indice),
                activo: self.actual == indice,
                urgente: suyas().any(|v| v.urgente),
                pantalla: self.vista_para(indice),
                acomodo: e.acomodo.clase.nombre(),
            }
        })
    }

    /// El espacio que dice un destino; con nombre, se hace si no está.
    pub fn resolver(&mut self, d: &Destino) -> Option<usize> {
        let numerados = self.numerados();
        let base = self.vistas[self.activa].espacio;
        let vacio = |g: &Gestor, n: usize| !g.ocupado(n) && !g.visible(n);
        // Da la vuelta entre los que cumplen.
        let vuelta = |lista: Vec<usize>, pasos: i32| {
            let n = lista.len() as i32;
            if n == 0 {
                return None;
            }
            let i = match lista.iter().position(|x| *x == base) {
                Some(i) => i as i32 + pasos,
                None => pasos.min(0) + if pasos > 0 { pasos - 1 } else { 0 },
            };
            Some(lista[i.rem_euclid(n) as usize])
        };
        let normales = |g: &Gestor| -> Vec<usize> {
            (0..g.espacios.len()).filter(|n| !g.espacios[*n].nombre.is_empty() && !g.espacios[*n].especial).collect()
        };
        match d {
            Destino::Numero(n) => Some(*n).filter(|n| *n < numerados),
            Destino::Relativo(p) => usize::try_from(base as i32 + p).ok().filter(|n| *n < numerados),
            Destino::Abierto(p) => {
                let l = normales(self).into_iter().filter(|n| self.ocupado(*n) || self.visible(*n)).collect();
                vuelta(l, *p)
            }
            Destino::Pantalla(p) | Destino::PantallaConVacios(p) => {
                let vacios = matches!(d, Destino::PantallaConVacios(_));
                let sirve = |n: &usize| {
                    let suyo = self.ocupado(*n) || self.visible(*n);
                    if suyo { self.vista_para(*n) == self.activa } else { vacios && *n < numerados }
                };
                let l = normales(self).into_iter().filter(sirve).collect();
                vuelta(l, *p)
            }
            Destino::Anterior => self.espacios[self.actual].previo,
            Destino::AnteriorDePantalla => self.vistas[self.activa].previo,
            Destino::Vacio => (0..numerados).find(|n| vacio(self, *n)),
            Destino::VacioSiguiente => (1..=numerados).map(|i| (base + i) % numerados).find(|n| vacio(self, *n)),
            Destino::VacioDePantalla => {
                (0..numerados).find(|n| vacio(self, *n) && self.vista_de_regla(*n).is_none_or(|v| v == self.activa))
            }
            Destino::Nombre(t) => self.llamado(t, true),
            Destino::Especial(t) => self.llamado(&format!("especial:{}", if t.is_empty() { "general" } else { t }), true),
        }
    }

    /// Va a un destino; al del foco vuelve por donde vino, si así se quiere.
    pub fn ir_a_destino(&mut self, d: &Destino, ahora: u64) {
        let Some(n) = self.resolver(d) else { return };
        let volviendo = matches!(d, Destino::Anterior | Destino::AnteriorDePantalla);
        let previo = self.espacios[n].previo;
        self.ir_a_uno(n, ahora);
        if volviendo && !self.conducta.ciclos {
            self.espacios[n].previo = previo;
        }
    }

    /// Como `ir_a`, y si ya se está ahí vuelve al de antes, si así se quiere.
    pub fn ir_a_uno(&mut self, n: usize, ahora: u64) {
        let n = match self.conducta.ida_y_vuelta {
            _ if n != self.actual => n,
            IdaYVuelta::No => return,
            IdaYVuelta::Si => self.espacios[n].previo.unwrap_or(n),
            IdaYVuelta::PorPantalla => self.vistas[self.activa].previo.unwrap_or(n),
        };
        self.ir_a(n, ahora);
    }

    pub fn ir_a(&mut self, n: usize, ahora: u64) {
        if n >= self.espacios.len() || n == self.actual || self.espacios[n].nombre.is_empty() {
            return;
        }
        self.dejar_foco();
        let antes = self.actual;
        // Ya se ve en otra pantalla: solo cambia el foco.
        if let Some(i) = self.vista_con(n) {
            (self.activa, self.actual) = (i, n);
            self.espacios[n].previo = Some(antes);
            return;
        }
        if self.espacios[n].especial {
            self.abrir_especial(n, self.activa, ahora);
            return;
        }
        if let Some(i) = self.vista_de_regla(n) {
            self.activa = i;
        }
        self.espacios[n].previo = Some(antes);
        let i = self.activa;
        if self.conducta.ocultar_especial {
            self.cerrar_especial(i, ahora);
        }
        self.mostrar_en(n, i, ahora);
        self.actual = n;
        self.soltar_vacios(ahora);
    }

    /// Pone un espacio en una pantalla, sin mirar el foco.
    fn mostrar_en(&mut self, n: usize, i: usize, ahora: u64) {
        let de = self.vistas[i].espacio;
        if de == n {
            return;
        }
        let desde = self.vistas[i].desliz.take().filter(|d| d.0 == n);
        self.vistas[i].espacio = n;
        self.vistas[i].previo = Some(de);
        // Lo de una pantalla que no está la sigue esperando.
        if self.espacios[n].hogar.is_none_or(|h| self.vistas.iter().any(|v| v.clave == h)) {
            self.espacios[n].hogar = Some(self.vistas[i].clave);
        }
        self.arrastre = None;
        self.pasar_fijadas(de, n);
        let vistas = &self.vistas;
        self.fantasmas.retain(|f| vistas.iter().any(|v| v.espacio == f.v.espacio || v.especial == Some(f.v.espacio)));
        self.acomodar(ahora);
        for v in self.ventanas.iter_mut().filter(|v| v.espacio == n) {
            v.asentar();
        }
        let (entra, sale) = (self.animaciones.para("espacio_entrar"), self.animaciones.para("espacio_salir"));
        if entra.is_none() && sale.is_none() {
            self.vistas[i].transicion = None;
            return;
        }
        let ultimo = self.numerados() - 1;
        let mut sentido = if n > de { 1 } else { -1 };
        if self.animaciones.dan_la_vuelta && ultimo > 1 && ((n, de) == (0, ultimo) || (n, de) == (ultimo, 0)) {
            sentido = -sentido;
        }
        let ancho = self.vistas[i].pantalla.ancho.max(1);
        let mut recorrido = 0;
        if let Some((_, visto)) = desde {
            sentido = visto.signum();
            recorrido = (i64::from(visto.abs()) * 65536 / i64::from(ancho)).min(65536) as i32;
        }
        let estilo = self.espacios[n].rige.as_ref().and_then(|r| r.espacio.animacion);
        self.vistas[i].transicion = Some(Transicion { de, inicio: ahora, sentido, desde: recorrido, entra, sale, estilo });
    }

    /// Las fijadas van con lo que muestre su pantalla.
    fn pasar_fijadas(&mut self, de: usize, a: usize) {
        for i in 0..self.ventanas.len() {
            if self.ventanas[i].espacio != de || !self.ventanas[i].fijada {
                continue;
            }
            let id = self.ventanas[i].id;
            self.ventanas[i].espacio = a;
            self.espacios[de].historia.retain(|x| *x != id);
            // Sin quitarle el foco a la que lo tenía allí.
            self.espacios[a].historia.insert(0, id);
        }
    }

    /// Lo muestra en su pantalla (o en `vista`) sin darle el foco.
    pub fn mostrar(&mut self, n: usize, vista: Option<usize>, ahora: u64) {
        if n >= self.espacios.len() || self.espacios[n].nombre.is_empty() || self.visible(n) && vista.is_none() {
            return;
        }
        let i = vista.or_else(|| self.vista_de_regla(n)).unwrap_or_else(|| self.vista_para(n));
        if self.espacios[n].especial {
            let actual = (self.activa, self.actual);
            self.abrir_especial(n, i, ahora);
            (self.activa, self.actual) = actual;
            return;
        }
        self.espacio_a_vista(n, i, ahora);
    }

    /// Un espacio pasa a otra pantalla. Si se veía, la suya muestra otro.
    pub fn espacio_a_vista(&mut self, n: usize, i: usize, ahora: u64) {
        if i >= self.vistas.len() || n >= self.espacios.len() || self.vistas[i].espacio == n || self.espacios[n].especial {
            return;
        }
        let tenia_foco = self.actual == n;
        let suya = self.vistas.iter().position(|v| v.espacio == n);
        self.espacios[n].hogar = Some(self.vistas[i].clave);
        if let Some(j) = suya {
            // La que se queda sin él muestra otro de los suyos, o uno vacío.
            self.vistas[j].espacio = usize::MAX;
            let otro = self.espacio_para(j);
            if otro == n {
                // No hay más: se cambian.
                let de = self.vistas[i].espacio;
                (self.vistas[j].espacio, self.vistas[i].espacio) = (de, n);
                self.acomodar(ahora);
                self.rehacer_actual(tenia_foco.then_some(i));
                return;
            }
            self.vistas[j].espacio = otro;
        }
        self.mostrar_en(n, i, ahora);
        self.rehacer_actual(tenia_foco.then_some(i));
    }

    fn rehacer_actual(&mut self, vista: Option<usize>) {
        if let Some(i) = vista {
            self.activa = i;
        }
        let v = &self.vistas[self.activa];
        if v.especial != Some(self.actual) {
            self.actual = v.espacio;
        }
    }

    /// Cada pantalla pasa a mostrar lo de la otra.
    pub fn intercambiar_pantallas(&mut self, a: usize, b: usize, ahora: u64) {
        if a == b || a >= self.vistas.len() || b >= self.vistas.len() {
            return;
        }
        let (x, y) = (self.vistas[a].espacio, self.vistas[b].espacio);
        (self.vistas[a].espacio, self.vistas[b].espacio) = (y, x);
        (self.espacios[y].hogar, self.espacios[x].hogar) = (Some(self.vistas[a].clave), Some(self.vistas[b].clave));
        for i in [a, b] {
            (self.vistas[i].transicion, self.vistas[i].desliz) = (None, None);
        }
        self.rehacer_actual(None);
        self.acomodar(ahora);
    }

    /// El nombre con que se enseña y se busca un espacio; vacío, solo su número.
    pub fn nombrar_espacio(&mut self, n: usize, nombre: &str) {
        let numerado = n < self.numerados();
        let repetido = self.espacios.iter().enumerate().any(|(i, e)| i != n && e.nombre.eq_ignore_ascii_case(nombre));
        let Some(e) = self.espacios.get_mut(n) else { return };
        if nombre.parse::<usize>().is_ok() {
            return;
        }
        if numerado {
            e.rotulo = String::from(nombre);
        } else if !nombre.is_empty() && !repetido {
            e.nombre = if e.especial { format!("especial:{}", nombre) } else { String::from(nombre) };
            e.rige = None;
        }
    }

    /// El espacio `n` pasa a llevar el número `a`, si está vacío.
    pub fn numerar_espacio(&mut self, n: usize, a: usize, ahora: u64) -> bool {
        let numerados = self.numerados();
        if n >= numerados || a >= numerados || n == a || self.ocupado(a) || self.visible(a) {
            return false;
        }
        self.espacios.swap(n, a);
        let (x, y) = (self.espacios[a].nombre.clone(), self.espacios[n].nombre.clone());
        (self.espacios[a].nombre, self.espacios[n].nombre) = (y, x);
        self.renumerar(|e| if e == n { a } else if e == a { n } else { e });
        for e in [n, a] {
            self.espacios[e].rige = None;
        }
        self.acomodar(ahora);
        true
    }

    // --- Los especiales ------------------------------------------------------------------------------

    fn abrir_especial(&mut self, n: usize, i: usize, ahora: u64) {
        // Si está en otra pantalla, viene a esta.
        for v in &mut self.vistas {
            if v.especial == Some(n) {
                v.especial = None;
            }
        }
        let antes = self.actual;
        self.vistas[i].especial = Some(n);
        self.espacios[n].hogar = Some(self.vistas[i].clave);
        self.espacios[n].previo = Some(antes);
        (self.activa, self.actual) = (i, n);
        self.acomodar(ahora);
        self.ventanas.iter_mut().filter(|v| v.espacio == n).for_each(Ventana::asentar);
        let como = self.animaciones.para("especial_entrar");
        self.vistas[i].de_especial = como.map(|como| DeEspecial { espacio: n, abre: true, inicio: ahora, como });
    }

    /// Quita el especial de esa pantalla.
    pub(super) fn cerrar_especial(&mut self, i: usize, ahora: u64) {
        let Some(n) = self.vistas[i].especial.take() else { return };
        let como = self.animaciones.para("especial_salir");
        self.vistas[i].de_especial = como.map(|como| DeEspecial { espacio: n, abre: false, inicio: ahora, como });
        if self.actual == n {
            self.actual = self.vistas[i].espacio;
        }
    }

    /// Muestra u oculta un especial en la pantalla del foco. `Ok(false)`: ninguno con
    /// ese nombre cabe.
    pub fn alternar_especial(&mut self, nombre: &str, ahora: u64) -> bool {
        let Some(n) = self.resolver(&Destino::Especial(String::from(nombre))) else { return false };
        self.dejar_foco();
        if self.vistas[self.activa].especial == Some(n) {
            self.cerrar_especial(self.activa, ahora);
            self.soltar_vacios(ahora);
        } else {
            self.abrir_especial(n, self.activa, ahora);
        }
        true
    }

    // --- Con los dedos -----------------------------------------------------------------------------------

    /// Los dedos corren los espacios `puntos` desde donde empezaron (positivo, hacia el
    /// que sigue). `sin_tope`: puede pasar de un vecino.
    pub fn deslizar(&mut self, puntos: i32, crear: bool, sin_tope: bool) {
        let i = self.activa;
        let base = self.vistas[i].espacio;
        let ancho = self.vistas[i].pantalla.ancho.max(1);
        let paso = if sin_tope { (puntos.abs() - 1).max(0) / ancho + 1 } else { 1 };
        let visto = if sin_tope { puntos - puntos.signum() * (paso - 1) * ancho } else { puntos.clamp(-ancho, ancho) };
        if puntos == 0 {
            self.vistas[i].desliz = None;
            return;
        }
        let mut otro = base as i32 + puntos.signum() * paso;
        let ultimo = self.numerados() as i32 - 1;
        if self.animaciones.dan_la_vuelta {
            otro = otro.rem_euclid(ultimo + 1);
        }
        let otro = otro.clamp(0, ultimo) as usize;
        let vale = otro != base && !self.visible(otro) && (crear || puntos < 0 || self.ocupado(otro) || self.hay_despues(otro));
        self.vistas[i].desliz = vale.then_some((otro, visto));
        self.vistas[i].transicion = None;
    }

    fn hay_despues(&self, n: usize) -> bool {
        (n..self.numerados()).any(|m| self.ocupado(m))
    }

    /// Se levantaron los dedos: pasa al vecino si se corrió `parte` milésimas o iba
    /// deprisa, y si no, vuelve.
    pub fn soltar_desliz(&mut self, parte: i32, deprisa: bool, ahora: u64) -> Desliz {
        let i = self.activa;
        let Some((otro, visto)) = self.vistas[i].desliz else { return Desliz::Vuelve };
        let ancho = self.vistas[i].pantalla.ancho.max(1);
        if deprisa || i64::from(visto.abs()) * 1000 >= i64::from(ancho) * i64::from(parte) {
            self.dejar_foco();
            let antes = self.actual;
            self.espacios[otro].previo = Some(antes);
            self.mostrar_en(otro, i, ahora);
            self.actual = otro;
            self.soltar_vacios(ahora);
            return Desliz::Cambia;
        }
        self.vistas[i].desliz = None;
        let (entra, sale) = (self.animaciones.para("espacio_entrar"), self.animaciones.para("espacio_salir"));
        if entra.is_some() || sale.is_some() {
            let desde = 65536 - (i64::from(visto.abs()) * 65536 / i64::from(ancho)).min(65536) as i32;
            self.vistas[i].transicion = Some(Transicion { de: otro, inicio: ahora, sentido: -visto.signum(), desde, entra, sale, estilo: None });
        }
        Desliz::Vuelve
    }
}
