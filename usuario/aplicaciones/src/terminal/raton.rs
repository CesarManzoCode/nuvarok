//! El ratón: elegir, los clics, los enlaces, la barra de desplazamiento, la
//! rueda y el puntero.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;
use dibujo::rejilla::Reglas;
use entorno::ventanas::cursor;
use nv::tiempo::Instante;

use super::panel::{Clase, Punto, Seleccion};
use super::{Terminal, ahora};
use biblioteca as nv;

/// (bit de `Suceso::Raton`, nombre).
const BOTONES: [(u32, &str); 3] = [(1, "izquierdo"), (4, "medio"), (2, "derecho")];

#[derive(Default)]
pub struct Estado {
    pub x: i32,
    pub y: i32,
    /// Cuándo, dónde y cuántos van.
    clic: (u64, i32, i32, u32),
    pub movido: u64,
    escondido: bool,
    forma: u32,
    /// Se arrastra la barra de desplazamiento de esta división.
    en_barra: Option<u32>,
    pub sobre_barra: Option<u32>,
}

impl Terminal<'_> {
    fn en(&self, x: i32, y: i32) -> Option<usize> {
        let t = self.pestanas.get(self.actual)?;
        self.paneles.iter().position(|p| t.ids.contains(&p.id) && p.marco.contiene(x, y))
    }

    /// La celda de un punto: (columna, fila) dentro de la división.
    fn celda_en(&self, i: usize, x: i32, y: i32) -> (u32, u32) {
        let p = &self.paneles[i];
        let (cw, ch) = ((p.texto.ancho / p.columnas as i32).max(1), (p.texto.alto / p.filas as i32).max(1));
        let c = ((x - p.texto.x).max(0) / cw) as u32;
        let f = ((y - p.texto.y).max(0) / ch) as u32;
        (c.min(p.columnas - 1), f.min(p.filas - 1))
    }

    fn poner_puntero(&mut self, forma: u32) {
        if self.raton.forma != forma {
            self.raton.forma = forma;
            let _ = self.app.esc.cursor(self.app.v.id, forma);
        }
    }

    pub(super) fn ocultar_al_escribir(&mut self) {
        if self.op().raton.oculta_al_escribir {
            self.raton.escondido = true;
            self.poner_puntero(cursor::OCULTO);
        }
    }

    /// Milisegundos que faltan para esconder el puntero quieto.
    pub(super) fn puntero_en(&self) -> Option<u64> {
        let t = self.activo();
        let p = self.paneles.iter().find(|p| p.id == t)?;
        let espera = p.op.raton.oculta_espera;
        (espera > 0 && !self.raton.escondido).then(|| (self.raton.movido + espera).saturating_sub(ahora()))
    }

    pub(super) fn vencer_puntero(&mut self) {
        if self.puntero_en() == Some(0) {
            self.raton.escondido = true;
            self.poner_puntero(cursor::OCULTO);
        }
    }

    fn forma_en(&mut self, i: usize, enlace: bool) {
        let p = &self.paneles[i];
        let r = &p.op.raton;
        let nombre = if p.rejilla.quiere_raton() { &r.puntero_capturado } else { &r.puntero };
        let forma = if enlace {
            cursor::MANO
        } else {
            match nombre.as_str() {
                "texto" => cursor::TEXTO,
                "mano" => cursor::MANO,
                "cruz" => cursor::CRUZ,
                _ => cursor::FLECHA,
            }
        };
        self.poner_puntero(forma);
    }

    pub(super) fn fuera(&mut self) {
        self.raton.sobre_barra = None;
        for p in &mut self.paneles {
            if p.senalado.take().is_some() {
                self.sucia = true;
            }
        }
    }

    /// El enlace que hay en un punto de la división.
    pub(super) fn enlace_bajo(&self, i: usize, x: i32, y: i32) -> Option<dibujo::rejilla::Trozo> {
        let p = &self.paneles[i];
        let (c, f) = self.celda_en(i, x, y);
        let e = &p.op.enlaces;
        let reglas = Reglas { prefijos: &e.prefijos, excluidos: &e.excluidos };
        p.rejilla.enlace_en(p.rejilla.linea(f), c, e.reconocer.then_some(&reglas), e.osc8)
    }

    fn zona_barra(&self, i: usize) -> Rect {
        let p = &self.paneles[i];
        let b = &p.op.barra;
        if b.cuando == "nunca" || !b.manejable || p.rejilla.pasados() == 0 {
            return Rect::default();
        }
        let ancho = self.px(b.ancho_encima.max(b.ancho) + b.separacion + b.agarre);
        Rect::nuevo(p.marco.derecha() - ancho, p.marco.y, ancho, p.marco.alto)
    }

    fn mover_barra(&mut self, i: usize, y: i32) {
        let p = &mut self.paneles[i];
        let total = p.rejilla.pasados();
        let alto = p.texto.alto.max(1);
        let desde_abajo = i64::from((p.texto.abajo() - y).clamp(0, alto));
        let atras = (desde_abajo * total as i64 / i64::from(alto)) as i32;
        let actual = p.rejilla.atras() as i32;
        p.rejilla.desplazar(atras - actual);
        self.sucia = true;
    }

    /// Las líneas que se corre lo que se ve, con su suavidad.
    pub(super) fn desplazar(&mut self, i: usize, lineas: i32) {
        let p = &mut self.paneles[i];
        let antes = p.rejilla.atras() as i32;
        p.rejilla.desplazar(lineas);
        let movido = p.rejilla.atras() as i32 - antes;
        if p.op.rueda_suave > 0 && movido != 0 && movido.abs() <= p.filas as i32 {
            let ch = p.texto.alto / p.filas.max(1) as i32;
            let falta = p.suave.map_or(0, |s| s.0);
            p.suave = Some((falta - movido * ch, Instante::ahora()));
        }
        self.sucia = true;
    }

    pub(super) fn rueda(&mut self, x: i32, y: i32, pasos: i32) {
        if self.modal.is_some() {
            return;
        }
        let Some(i) = self.en(x, y) else { return };
        let (c, f) = self.celda_en(i, x, y);
        let mayus = self.mods[2];
        let p = &mut self.paneles[i];
        if p.rejilla.rueda_es_del_programa() && !mayus {
            let v = p.rejilla.rueda(pasos, c, f);
            p.mandar_todas(v);
        } else {
            let n = pasos.saturating_mul(p.op.rueda_renglones);
            self.desplazar(i, n);
        }
    }

    pub(super) fn mover_raton(&mut self, x: i32, y: i32, botones: u32, cambiados: u32) {
        let se_movio = (x, y) != (self.raton.x, self.raton.y);
        (self.raton.x, self.raton.y) = (x, y);
        if se_movio || cambiados != 0 {
            self.raton.movido = ahora();
            self.raton.escondido = false;
        }
        if self.modal.is_some() {
            if botones & cambiados & 1 != 0 {
                self.clic_en_modal(x, y);
            }
            return;
        }
        let pulsados = botones & cambiados;
        if self.barra_en.contiene(x, y) && self.raton.en_barra.is_none() {
            self.poner_puntero(cursor::FLECHA);
            if pulsados != 0 {
                self.clic_en_pestanas(x, y, pulsados);
            }
            return;
        }
        if let Some(id) = self.raton.en_barra {
            match (botones & 1 != 0, self.indice(id)) {
                (true, Some(i)) => self.mover_barra(i, y),
                _ => self.raton.en_barra = None,
            }
            return;
        }
        // Lo que se arrastra sigue siendo de su división aunque salga de ella.
        let arrastrada = self.paneles.iter().position(|p| p.arrastrando);
        let Some(i) = arrastrada.or_else(|| self.en(x, y)) else { return };
        let id = self.paneles[i].id;
        if pulsados != 0 || (se_movio && self.paneles[i].op.raton.enfocar && botones == 0) {
            self.activar(id);
        }
        let Some(i) = self.indice(id) else { return };
        if self.zona_barra(i).contiene(x, y) && arrastrada.is_none() {
            self.poner_puntero(cursor::FLECHA);
            self.raton.sobre_barra = Some(id);
            self.sucia = true;
            if pulsados & 1 != 0 {
                let p = &self.paneles[i];
                if p.op.barra.salta {
                    self.raton.en_barra = Some(id);
                    self.mover_barra(i, y);
                } else {
                    let arriba = y < p.texto.y + p.texto.alto / 2;
                    let n = p.filas as i32 - 1;
                    self.desplazar(i, if arriba { n } else { -n });
                }
            }
            return;
        }
        if self.raton.sobre_barra.take().is_some() {
            self.sucia = true;
        }
        let (c, f) = self.celda_en(i, x, y);
        let punto: Punto = (self.paneles[i].rejilla.linea(f), c);
        let p = &self.paneles[i];
        let capturado = p.rejilla.quiere_raton() && p.rejilla.atras() == 0 && !p.arrastrando;
        let (mayus, de_fabrica) = (self.mods[2], self.app.ajustes.si("terminal.raton_de_fabrica", true));
        let mut consumido = mayus && de_fabrica;
        for (bit, nombre) in BOTONES {
            if cambiados & bit == 0 {
                continue;
            }
            let apretado = botones & bit != 0;
            let que = if apretado {
                let (t, cx, cy, n) = self.raton.clic;
                let seguido = bit == 1 && ahora() < t + self.paneles[i].op.raton.doble_intervalo && (cx, cy) == (c as i32, f as i32);
                let n = if seguido { n % 3 + 1 } else { 1 };
                if bit == 1 {
                    self.raton.clic = (ahora(), c as i32, f as i32, n);
                }
                match n {
                    2 => "_doble",
                    3 => "_triple",
                    _ => "",
                }
            } else {
                "_soltar"
            };
            let accion = self.atajos.boton(self.mods, nombre, que, capturado).or_else(|| {
                // Sin nada para el doble o el triple, vale como uno.
                (apretado && !que.is_empty()).then(|| self.atajos.boton(self.mods, nombre, "", capturado)).flatten()
            });
            if let Some(a) = accion.map(String::from) {
                consumido = true;
                self.accion_de_raton(id, &a, punto, x, y);
            }
            if !apretado && bit == 1 {
                self.soltar(id);
            }
        }
        let Some(i) = self.indice(id) else { return };
        if self.paneles[i].arrastrando && cambiados == 0 {
            let p = &mut self.paneles[i];
            if let Some(s) = &mut p.seleccion {
                s.punto = punto;
                self.sucia = true;
            }
            // Arrastrar fuera por arriba o por abajo sigue desplazando.
            let n = if y < p.texto.y { 1 } else if y >= p.texto.abajo() { -1 } else { 0 };
            if n != 0 {
                p.rejilla.desplazar(n);
                self.sucia = true;
            }
        } else if capturado && !consumido {
            let p = &mut self.paneles[i];
            if cambiados != 0 && p.seleccion.take().is_some() {
                self.sucia = true;
            }
            let v = p.rejilla.raton_de_bits(botones, cambiados, c, f);
            p.mandar_todas(v);
        }
        // El enlace bajo el puntero.
        let e = &self.paneles[i].op.enlaces;
        let senalado = if e.reconocer && !self.paneles[i].arrastrando { self.enlace_bajo(i, x, y) } else { None };
        let hay = senalado.is_some();
        if self.paneles[i].senalado != senalado {
            self.paneles[i].senalado = senalado;
            self.sucia = true;
        }
        self.forma_en(i, hay);
    }

    fn soltar(&mut self, id: u32) {
        let Some(i) = self.indice(id) else { return };
        if !core::mem::take(&mut self.paneles[i].arrastrando) {
            return;
        }
        let p = &self.paneles[i];
        let Some(s) = p.texto_elegido() else { return };
        if p.op.raton.copiar_al_elegir
            && let Err(f) = self.app.esc.copiar(&s)
        {
            self.paneles[i].decir(&alloc::format!("no se pudo copiar: {}", f));
        }
        self.bufs.retain(|b| b.0 != "seleccion");
        self.bufs.push((String::from("seleccion"), s));
    }

    fn accion_de_raton(&mut self, id: u32, accion: &str, punto: Punto, x: i32, y: i32) {
        let accion = String::from(self.atajos.desplegar(accion));
        let partes: Vec<&str> = accion.split_whitespace().collect();
        let Some(i) = self.indice(id) else { return };
        match partes.as_slice() {
            ["elegir", como] => {
                let p = &mut self.paneles[i];
                let palabra = |p: &super::panel::Panel| p.rejilla.palabra_en(punto.0, punto.1, &p.op.raton.caracteres_palabra);
                let mut s = Seleccion { clase: Clase::Normal, ancla: (punto, punto), punto };
                match *como {
                    "rectangulo" => s.clase = Clase::Rectangulo,
                    "palabra" => {
                        s.clase = Clase::Palabra;
                        if let Some(t) = palabra(p) {
                            s.ancla = (t.desde, t.hasta);
                        }
                    }
                    "renglon" => {
                        s.clase = Clase::Renglon;
                        if let Some(t) = p.rejilla.renglon_de(punto.0) {
                            s.ancla = (t.desde, t.hasta);
                        }
                    }
                    "renglon_desde_inicio" => {
                        if let Some(t) = p.rejilla.renglon_de(punto.0) {
                            s.ancla = (t.desde, t.desde);
                        }
                    }
                    "renglon_desde_punto" => {
                        if let Some(t) = p.rejilla.renglon_de(punto.0) {
                            s.punto = t.hasta;
                        }
                    }
                    "extender" => {
                        if let Some(antes) = p.seleccion {
                            s = Seleccion { punto, ..antes };
                        }
                    }
                    _ => {}
                }
                p.seleccion = Some(s);
                p.arrastrando = true;
                self.sucia = true;
            }
            ["abrir_enlace"] => {
                if let Some(t) = self.enlace_bajo(i, x, y) {
                    self.abrir_enlace(id, &t.texto);
                }
            }
            ["elegir_salida"] => {
                let p = &mut self.paneles[i];
                if let Some((a, b)) = p.rejilla.salida_en(punto.0) {
                    let fin = (b.saturating_sub(1), p.columnas - 1);
                    p.seleccion = Some(Seleccion { clase: Clase::Normal, ancla: ((a, 0), (a, 0)), punto: fin });
                    self.sucia = true;
                }
            }
            _ => self.ejecutar_en(id, &accion),
        }
    }
}
