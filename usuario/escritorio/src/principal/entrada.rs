//! Teclado, ratón, rueda, gestos y puntero.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dibujo::Rect;
use entorno::servidor::Servidor;
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Suceso, captura};
use biblioteca as nv;
use nv::interfaz::senales;
use nv::Error;
use teclado::Accion as AccionDeTecla;
use entrada::tipo_basico;
use usb::{EventoUsb, boton, estado_tecla, mascara, modificador, pagina, tipo_evento};
use crate::atajos::{Accion, Combinacion, DeGrupo, Golpe, especial};
use crate::barras::PRIMERA_CAPA;
use crate::conducta::FocoDelRaton;
use crate::cursor::Forma;
use crate::gestor::{Zona, lado};
use crate::plano;

use super::{CLAVE_USB, Gesto, Escritorio, SucesoDeCapa, ahora};

/// Los botones que se cuentan aparte.
const BOTONES: [u32; 5] = [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO, boton::ATRAS, boton::ADELANTE];

/// Cuál es, para los atajos.
fn de_boton(b: u32) -> u16 {
    especial::BOTON + b.trailing_zeros() as u16
}

pub(super) fn forma_de(lados: u8) -> Forma {
    let horizontal = lados & (lado::IZQUIERDA | lado::DERECHA) != 0;
    let vertical = lados & (lado::ARRIBA | lado::ABAJO) != 0;
    match (horizontal, vertical) {
        (true, true) => {
            let principal = (lados & lado::IZQUIERDA != 0) == (lados & lado::ARRIBA != 0);
            if principal { Forma::DiagonalPrincipal } else { Forma::DiagonalContraria }
        }
        (true, false) => Forma::Horizontal,
        (false, true) => Forma::Vertical,
        (false, false) => Forma::Mover,
    }
}

/// Izquierdo, derecho, medio y los demás.
fn indice(b: u32) -> usize {
    (b.trailing_zeros() as usize).min(3)
}

impl Escritorio {
    pub(super) fn ajustar_puntero(&mut self) {
        self.puntero = plano::llevar(&self.lugares(), self.puntero.0, self.puntero.1);
    }

    pub(super) fn tecla(&mut self, s: &mut Servidor, t: Tecla, estado: u8) {
        if self.tecla_en_panel(s, &t, estado) {
            return;
        }
        // Bloqueada, las teclas las lee `sistema`: aquí solo corren los atajos que se
        // marcaron para eso.
        let bloqueada = self.cerrojo.is_some();
        if !t.presionada {
            self.mando.apretadas.retain(|c| *c != t.codigo);
            let listas = self.mando.mano.soltar(t.codigo, self.puntero, self.gestor.conducta.umbral_de_arrastre);
            if self.mando.arrastre_de_tecla == Some(t.codigo) {
                self.terminar_gesto();
            }
            if let Some(i) = self.tragadas.iter().position(|c| *c == t.codigo) {
                self.tragadas.swap_remove(i);
            } else if !bloqueada
                && let Some(f) = self.gestor.foco()
            {
                self.enviar(f, Suceso::Tecla(t));
            }
            for a in listas {
                self.ejecutar(s, a);
            }
            return;
        }
        let repetida = estado == estado_tecla::REPETIDA;
        // La que se tragó al apretarla no llega repetida a nadie más.
        let ya_tragada = repetida && self.tragadas.contains(&t.codigo);
        let c = self.atajos.de_tecla(&t);
        let pide = self.golpear(c, t.codigo, repetida, self.mando.aparato);
        if !repetida && t.codigo != 0 && !self.mando.apretadas.contains(&t.codigo) && self.mando.apretadas.len() < 16 {
            self.mando.apretadas.push(t.codigo);
        }
        if self.mando.matando && t.codigo == tecla::ESCAPE {
            self.mando.matando = false;
            self.poner_forma(Forma::Flecha, false);
            return self.tragar(t.codigo);
        }
        let mut tragar = pide.tragar;
        self.mando.tecla = Some(t);
        for (a, si_falla) in pide.acciones {
            let pudo = self.ejecutar_si(s, a);
            tragar &= pudo || !si_falla;
        }
        // `pasar_tecla` la deja seguir.
        let sigue = self.mando.tecla.take().is_none();
        tragar &= !sigue;
        if tragar || ya_tragada || bloqueada {
            if !bloqueada {
                self.tragar(t.codigo);
            }
            return;
        }
        if let Some(f) = self.gestor.foco() {
            self.enviar(f, Suceso::Tecla(t));
        }
    }

    /// Lo que disparan una tecla, un botón o la rueda.
    fn golpear(&mut self, c: Combinacion, crudo: u16, repetida: bool, aparato: u32) -> crate::atajos::Resultado {
        let pedidos = self.atajos_de_la_ventana();
        if self.mando.por_aparato {
            self.nombrar_aparato(aparato);
        }
        let dispositivo = self.mando.aparatos.iter().find(|a| a.0 == aparato).map_or("", |a| a.1.as_str());
        let bloqueada = self.cerrojo.is_some();
        let g = Golpe { c, repetida, bloqueada, pedidos: pedidos && !bloqueada, captada: self.captada.is_some(), dispositivo };
        self.atajos.golpear(&mut self.mando.mano, &g, crudo, &self.mando.apretadas, self.puntero, ahora())
    }

    /// Un botón o la rueda con los modificadores que estén apretados; `true` si se
    /// queda en los atajos.
    fn golpe_de_raton(&mut self, s: &mut Servidor, codigo: u16) -> bool {
        if self.menu.is_some() {
            return false;
        }
        let [superior, ctrl, alt, mayus] = self.mando.modificadores;
        let c = Combinacion { superior, ctrl, alt, mayus, codigo, con: 0 };
        let pide = self.golpear(c, codigo, false, self.mando.raton);
        let mut tragar = pide.tragar;
        self.mando.tecla = None;
        self.mando.de_raton = Some(codigo);
        for (a, si_falla) in pide.acciones {
            let pudo = self.ejecutar_si(s, a);
            tragar &= pudo || !si_falla;
        }
        // `pasar_tecla` también vale aquí.
        let sigue = self.mando.de_raton.take().is_none();
        tragar && !sigue
    }

    /// Un modificador que cambió: hay atajos de tenerlo solo.
    fn modificador(&mut self, s: &mut Servidor, e: &EventoUsb) {
        let bit = 1u8 << (e.codigo - 0xe0);
        let apretado = e.estado != 0;
        let todos = e.modificadores | bit;
        let con = |uno: u8, otro: u8| todos & (uno | otro) != 0;
        let c = Combinacion {
            superior: con(modificador::META_IZQ, modificador::META_DER),
            ctrl: con(modificador::CTRL_IZQ, modificador::CTRL_DER),
            alt: con(modificador::ALT_IZQ, modificador::ALT_DER),
            mayus: con(modificador::MAYUS_IZQ, modificador::MAYUS_DER),
            codigo: especial::SOLOS,
            con: 0,
        };
        let captada = self.captada.is_some();
        let g = Golpe { c, repetida: false, bloqueada: self.cerrojo.is_some(), pedidos: false, captada, dispositivo: "" };
        let pide = self.atajos.modificador(&mut self.mando.mano, c, apretado, &g, ahora());
        for (a, _) in pide.acciones {
            self.ejecutar(s, a);
        }
        for a in self.mando.mano.soltar(especial::SOLOS, self.puntero, 0) {
            self.ejecutar(s, a);
        }
    }

    pub(super) fn de_teclado(&mut self, s: &mut Servidor, salida: teclado::Salida) {
        // Las de la máquina (volumen, brillo, energía) las cumple `sistema`.
        for a in salida.acciones {
            if self.cerrojo.is_none() {
                self.indicador_de_tecla(&a);
            }
            match a {
                // Bloqueada, ninguna acción hace nada.
                _ if self.cerrojo.is_some() => {}
                AccionDeTecla::Multimedia(codigo) => self.reproduccion(codigo),
                AccionDeTecla::Lanzador => self.ejecutar(s, Accion::Lanzador),
                AccionDeTecla::Abrir(n) => self.ejecutar(s, Accion::Abrir(n)),
                _ => {}
            }
        }
        if let Some(nombre) = &salida.cambio {
            // Se anota para que `sistema` y `linux` sigan con la misma.
            if let Err(f) = self.sesion.configuracion.fijar("teclado.activa", nombre, None) {
                self.aviso("Teclado", &format!("no se anotó la distribución puesta: {}", f));
            }
            self.aviso("Teclado", nombre);
        }
        if salida.panel {
            self.danos.todo();
        }
        let escrito = salida.teclas.iter().any(|(t, _)| t.codigo == 0);
        for (t, estado) in salida.teclas {
            self.tecla(s, t, estado);
        }
        // Lo escrito borra en el programa lo compuesto: se le vuelve a decir.
        if escrito {
            self.preedicion.clear();
        }
        self.decir_preedicion();
    }

    /// Le cuenta a la ventana con el foco lo que el método lleva compuesto.
    pub(super) fn decir_preedicion(&mut self) {
        // Lo que se compone con la pantalla bloqueada es de la contraseña.
        if self.cerrojo.is_some() {
            return;
        }
        let texto = self.teclado.panel().map(|p| p.preedicion).unwrap_or_default();
        if texto == self.preedicion {
            return;
        }
        let Some(f) = self.gestor.foco() else { return };
        self.preedicion = texto.clone();
        if self.consola_de(f).is_none() {
            self.enviar(f, Suceso::Preedicion(texto));
        }
    }

    /// Las teclas de reproducción van a la ventana con el foco, como una tecla más.
    pub(super) fn reproduccion(&mut self, codigo: u16) {
        let Some(f) = self.gestor.foco() else { return };
        for presionada in [true, false] {
            let t = Tecla { codigo, caracter: None, ctrl: false, alt: false, mayus: false, superior: false, presionada };
            self.enviar(f, Suceso::Tecla(t));
        }
    }

    pub(super) fn tragar(&mut self, codigo: u16) {
        if !self.tragadas.contains(&codigo) && self.tragadas.len() < 16 {
            self.tragadas.push(codigo);
        }
    }

    /// Coordenadas del puntero dentro del contenido de una ventana.
    pub(super) fn dentro_de(&self, id: u32) -> Option<(i32, i32)> {
        let c = if let Some(r) = self.rect_hija(id) {
            r
        } else {
            let v = self.gestor.ventana(id)?;
            self.gestor.cliente(v, v.marco)
        };
        Some((self.puntero.0 - c.x, self.puntero.1 - c.y))
    }

    pub(super) fn raton_a(&mut self, id: u32, cambiados: u32) {
        let botones = self.botones;
        if let Some((x, y)) = self.dentro_de(id) {
            self.enviar(id, Suceso::Raton { x, y, botones, cambiados });
        }
    }

    pub(super) fn raton(&mut self, s: &mut Servidor, e: &EventoUsb) {
        self.mando.raton = e.dispositivo;
        if self.pantalla.apagada() && (self.mando.raton_enciende || e.botones & !self.botones != 0) {
            self.apagar_pantallas(false);
        }
        let v = self.estilo.raton_velocidad;
        // Con la tecla del logotipo el ratón vuelve a ser del escritorio.
        let captada = self.captada.filter(|_| !self.superior);
        let modo = captada.map_or(captura::NINGUNA, |c| self.modo_de_captura(c));
        if let Some(id) = captada
            && (e.dx != 0 || e.dy != 0)
            && (modo & 3 == captura::FIJAR || modo & captura::RELATIVO != 0)
        {
            let escalar = |d: i32| d.clamp(-4096, 4096) * v / 100;
            self.enviar(id, Suceso::Movimiento { dx: escalar(e.dx), dy: escalar(e.dy) });
        }
        if let Some(id) = captada
            && modo & 3 == captura::FIJAR
        {
            let cambiados = e.botones ^ self.botones;
            self.botones = e.botones;
            if cambiados != 0 {
                self.raton_a(id, cambiados);
            }
            if e.rueda != 0 {
                let sentido = if self.estilo.raton_invertir { -1 } else { 1 };
                let pasos = self.pasos_de(id, e.rueda.clamp(-32, 32) * sentido);
                let (x, y) = self.dentro_de(id).unwrap_or_default();
                self.enviar(id, Suceso::Rueda { x, y, pasos });
            }
            return;
        }
        let mover = |p: i32, resto: i32, d: i32| {
            let total = resto.saturating_add(d.clamp(-4096, 4096) * v);
            (p + total / 100, total % 100)
        };
        let antes = self.puntero;
        (self.puntero.0, self.resto.0) = mover(self.puntero.0, self.resto.0, e.dx);
        (self.puntero.1, self.resto.1) = mover(self.puntero.1, self.resto.1, e.dy);
        self.ajustar_puntero();
        if let Some(id) = captada
            && modo & 3 == captura::CONFINAR
            && let Some(w) = self.gestor.ventana(id)
        {
            let r = self.gestor.cliente(w, w.visto);
            self.puntero.0 = self.puntero.0.min(r.derecha() - 1).max(r.x);
            self.puntero.1 = self.puntero.1.min(r.abajo() - 1).max(r.y);
        }
        if let Some(v) = self.gestor.foco().and_then(|f| self.gestor.ventana(f))
            && v.aspecto.confinar_puntero == Some(true)
            && !self.superior
        {
            let r = v.visto;
            self.puntero.0 = self.puntero.0.min(r.derecha() - 1).max(r.x);
            self.puntero.1 = self.puntero.1.min(r.abajo() - 1).max(r.y);
        }
        let apretados = e.botones & !self.botones;
        let soltados = self.botones & !e.botones;
        self.botones = e.botones;
        if antes != self.puntero {
            self.mando.recorrido += (antes.0 - self.puntero.0).abs() + (antes.1 - self.puntero.1).abs();
            self.movido(s);
        }
        for b in BOTONES {
            if apretados & b != 0 {
                self.apretar(s, b);
            }
            if soltados & b != 0 {
                self.soltar(s, b);
            }
        }
        let sentido = if self.estilo.raton_invertir { -1 } else { 1 };
        if e.rueda != 0 {
            self.rueda(s, e.rueda.clamp(-32, 32) * sentido);
        }
        if e.rueda_h != 0 {
            // De lado solo la entienden los atajos.
            self.rueda_de_atajo(s, especial::RUEDA + if e.rueda_h < 0 { 2 } else { 3 });
        }
    }

    /// Un puntero absoluto (pantalla táctil, lápiz, ratón de máquina
    /// virtual): el puntero va al punto y los botones siguen como en el ratón.
    pub(super) fn raton_absoluto(&mut self, s: &mut Servidor, e: &EventoUsb) {
        let (ancho, alto) = self.pantalla.tamano();
        let llevar = |v: i32, tope: i32| {
            let v = i64::from(v.clamp(0, tipo_basico::MAXIMO_ABSOLUTO));
            (v * i64::from(tope.max(1) - 1) / i64::from(tipo_basico::MAXIMO_ABSOLUTO)) as i32
        };
        let antes = self.puntero;
        self.puntero = (llevar(e.dx, ancho), llevar(e.dy, alto));
        self.resto = (0, 0);
        if antes != self.puntero {
            self.mando.recorrido += (antes.0 - self.puntero.0).abs() + (antes.1 - self.puntero.1).abs();
            self.movido(s);
        }
        let mut botones = *e;
        (botones.tipo, botones.dx, botones.dy, botones.rueda, botones.rueda_h) = (tipo_evento::RATON, 0, 0, 0, 0);
        self.raton(s, &botones);
    }

    /// Le cuenta algo del ratón a una barra o a un panel.
    fn raton_en_capa(&mut self, s: &mut Servidor, id: u64, x: i32, y: i32, suceso: SucesoDeCapa) {
        if id >> 32 == PRIMERA_CAPA >> 32 {
            self.raton_en_barra(s, id, x, y, suceso);
        } else if id >> 32 == 2 {
            self.raton_en_panel(s, id, x, y, suceso);
        }
    }

    /// La barra o el panel bajo el puntero; con un botón apretado en uno, sigue siendo
    /// ese.
    fn capa_bajo(&self, sobre_ventanas: bool) -> Option<(u64, i32, i32)> {
        let (x, y) = self.puntero;
        let agarrada = self.mando.capa_apretada.and_then(|id| self.capas.rect(id).map(|r| (id, x - r.x, y - r.y)));
        agarrada.or_else(|| self.capas.golpe(x, y, sobre_ventanas))
    }

    /// Avisa a la capa en que estaba el puntero, si ya no es `ahora_en`.
    fn dejar_capa(&mut self, s: &mut Servidor, ahora_en: Option<u64>) {
        if let Some(antes) = self.mando.sobre_capa.filter(|a| ahora_en != Some(*a)) {
            self.raton_en_capa(s, antes, 0, 0, SucesoDeCapa::Salir);
        }
        self.mando.sobre_capa = ahora_en;
    }

    /// El puntero pasa por una capa.
    fn movido_en_capa(&mut self, s: &mut Servidor, (id, x, y): (u64, i32, i32)) {
        self.dejar_capa(s, Some(id));
        self.raton_en_capa(s, id, x, y, SucesoDeCapa::Mover);
        self.puntero_en_adornos(None);
        if let Some(v) = self.sobre.take() {
            self.enviar(v, Suceso::Fuera);
        }
        let pide = if id >> 32 == PRIMERA_CAPA >> 32 { self.barras.b.forma(id) } else { self.forma_en_panel(id) };
        self.poner_forma(pide.and_then(|n| crate::cursor::de_nombre(&n)).unwrap_or(Forma::Flecha), false);
    }

    /// Resalta el botón o la pestaña bajo el puntero.
    fn puntero_en_adornos(&mut self, en: Option<(u32, Zona)>) {
        let apretado = self.botones & boton::IZQUIERDO != 0;
        if let Some(a) = &mut self.mando.adornos {
            a.puntero(en, apretado);
        }
    }

    pub(super) fn movido(&mut self, s: &mut Servidor) {
        let (x, y) = self.puntero;
        self.gestor.poner_puntero((x, y));
        let momento = ahora();
        let mut forma = Forma::Flecha;
        // Sobre el contenido de una ventana manda el puntero que ella puso.
        let mut de_ventana = None;
        match self.gesto {
            Gesto::Mover { id, mut dx, mut dy, desde, mut empezado } => {
                forma = Forma::Mover;
                let umbral = self.gestor.conducta.umbral_de_arrastre;
                if !empezado && (x - desde.0).abs() + (y - desde.1).abs() > umbral {
                    empezado = true;
                    if self.mando.saca_pestana == Some(id) {
                        // La pestaña que se arrastra sale de su grupo.
                        self.gestor.agrupar(id, DeGrupo::Sacar(None), momento);
                    }
                    if let Some(v) = self.gestor.ventana(id)
                        && (self.gestor.conducta.arrastrar_centrada || self.mando.saca_pestana == Some(id))
                    {
                        (dx, dy) = (v.marco.ancho / 2, if self.gestor.conducta.arrastrar_centrada { v.marco.alto / 2 } else { 10 });
                    }
                    self.mando.saca_pestana = None;
                }
                self.gesto = Gesto::Mover { id, dx, dy, desde, empezado };
                if empezado && let Some(v) = self.gestor.ventana(id) {
                    let marco = Rect::nuevo(x - dx, y - dy, v.marco.ancho, v.marco.alto);
                    self.gestor.arrastrar(id, marco, momento);
                    self.danos.todo();
                }
            }
            Gesto::Estirar { id, lados, x: ux, y: uy } => {
                forma = forma_de(lados);
                self.gestor.redimensionar_con(id, lados, x - ux, y - uy, self.mando.con_proporcion, momento);
                self.gesto = Gesto::Estirar { id, lados, x, y };
                self.danos.todo();
            }
            Gesto::Dentro(id) => {
                de_ventana = Some(id);
                self.raton_a(id, 0);
            }
            Gesto::Nada => {
                if let Some(capa) = self.capa_bajo(true) {
                    return self.movido_en_capa(s, capa);
                }
                let hija = self.golpe_hija(x, y);
                let golpe = if hija.is_some() || self.menu.is_some() { None } else { self.gestor.golpe(x, y) };
                if hija.is_none()
                    && golpe.is_none()
                    && let Some(capa) = self.capa_bajo(false)
                {
                    return self.movido_en_capa(s, capa);
                }
                self.dejar_capa(s, None);
                self.puntero_en_adornos(golpe);
                let contenido = hija.or(match golpe {
                    Some((id, Zona::Contenido(..))) => Some(id),
                    _ => None,
                });
                de_ventana = contenido;
                if let Some(v) = self.sobre.filter(|v| Some(*v) != contenido) {
                    self.enviar(v, Suceso::Fuera);
                }
                self.sobre = contenido;
                if let Some(id) = contenido {
                    self.raton_a(id, 0);
                }
                if let Some((_, Zona::Borde(l))) = golpe
                    && l != 0
                {
                    forma = forma_de(l);
                }
                self.foco_al_pasar(golpe.map(|g| g.0), momento);
            }
        }
        if self.mando.matando {
            return self.poner_forma(Forma::Cruz, false);
        }
        match de_ventana {
            Some(id) => self.puntero_sobre(id),
            None => self.poner_forma(forma, false),
        }
    }

    /// El foco que se mueve solo con pasar el ratón, si así se quiere.
    fn foco_al_pasar(&mut self, bajo: Option<u32>, momento: u64) {
        let c = &self.gestor.conducta;
        let (x, y) = self.puntero;
        if c.raton_cambia_pantalla
            && let Some(i) = self.gestor.vista_en(x, y)
            && i != self.gestor.vista_activa()
            && c.raton != FocoDelRaton::Nunca
        {
            self.gestor.ir_a_vista(i, momento);
            self.danos.todo();
        }
        let c = &self.gestor.conducta;
        let otra = bajo != self.mando.ultima_bajo;
        self.mando.ultima_bajo = bajo;
        let Some(id) = bajo else { return };
        if c.raton != FocoDelRaton::Si || self.gestor.foco() == Some(id) || (!c.foco_reenfocar && !otra) {
            return;
        }
        let quiere = self.gestor.ventana(id).is_some_and(|v| v.aspecto.sin_foco_del_raton != Some(true));
        if quiere && self.mando.recorrido >= c.foco_umbral && self.gestor.bien_adentro(id, x, y) {
            self.mando.recorrido = 0;
            self.gestor.enfocar_con(id, false, momento);
            self.danos.todo();
        }
    }

    /// Una acción escrita en la configuración, para un clic en el título o el fondo.
    fn clic_configurado(&mut self, s: &mut Servidor, id: Option<u32>, a: Option<Accion>) {
        let Some(a) = a else { return };
        match id {
            Some(id) => {
                let sobre = Accion::Sobre(crate::atajos::Selector::Id(id), alloc::boxed::Box::new(a));
                self.ejecutar(s, sobre);
            }
            None => self.ejecutar(s, a),
        }
    }

    /// Empieza a mover o a estirar la ventana, si se deja.
    pub(super) fn agarrar(&mut self, id: u32, lados: Option<u8>) {
        let (x, y) = self.puntero;
        let Some(v) = self.gestor.ventana(id).filter(|v| !v.completa && v.aspecto.arrastrar != Some(false)) else { return };
        let marco = v.marco;
        self.gesto = match lados {
            None => Gesto::Mover { id, dx: x - marco.x, dy: y - marco.y, desde: (x, y), empezado: false },
            Some(0) => Gesto::Estirar { id, lados: self.gestor.lados_de(id, x, y), x, y },
            Some(lados) => Gesto::Estirar { id, lados, x, y },
        };
    }

    pub(super) fn apretar(&mut self, s: &mut Servidor, b: u32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let izquierdo = b == boton::IZQUIERDO;
        // Un clic ahí mueve el foco aunque el ratón no lo haga al pasar.
        self.mando.recorrido = 0;
        if self.mando.matando {
            self.mando.matando = false;
            if let Some((id, _)) = self.gestor.golpe(x, y).filter(|_| izquierdo) {
                self.matar(id);
            }
            return self.poner_forma(Forma::Flecha, false);
        }
        let sobre = self.capa_bajo(true);
        // Un clic en un panel es de él aunque un atajo use ese botón.
        if sobre.is_none_or(|c| c.0 >> 32 != 2) && self.golpe_de_raton(s, de_boton(b)) {
            return self.mando.botones_tragados |= b;
        }
        if let Some((id, cx, cy)) = sobre {
            if id >> 32 != 2 && self.apretar_fuera_de_paneles() {
                return;
            }
            self.mando.capa_apretada = Some(id);
            return self.raton_en_capa(s, id, cx, cy, SucesoDeCapa::Apretar(b));
        }
        if self.apretar_fuera_de_paneles() {
            return;
        }
        if let Some(h) = self.golpe_hija(x, y)
            && !self.superior
        {
            let raiz = self.raiz_de(h);
            if self.gestor.foco() != Some(raiz) {
                self.gestor.enfocar(raiz, momento);
                self.danos.todo();
            }
            self.gesto = Gesto::Dentro(h);
            self.raton_a(h, b);
            return;
        }
        // Un clic fuera de los menús abiertos y de sus ventanas los cierra.
        let agarran: Vec<u32> = self.hijas.iter().filter(|h| h.agarre).map(|h| h.id).collect();
        if !agarran.is_empty() {
            let en_la_madre = matches!(self.gestor.golpe(x, y), Some((id, Zona::Contenido(..))) if agarran.iter().any(|h| self.raiz_de(*h) == id));
            if !en_la_madre {
                for h in agarran.into_iter().rev() {
                    self.enviar(h, Suceso::Cerrar);
                }
                return;
            }
        }
        if matches!(self.gesto, Gesto::Mover { .. } | Gesto::Estirar { .. }) {
            return;
        }
        let Some((id, zona)) = self.gestor.golpe(x, y) else {
            if let Some((id, cx, cy)) = self.capa_bajo(false) {
                self.mando.capa_apretada = Some(id);
                return self.raton_en_capa(s, id, cx, cy, SucesoDeCapa::Apretar(b));
            }
            if let Some(i) = self.gestor.vista_en(x, y).filter(|i| *i != self.gestor.vista_activa()) {
                self.gestor.ir_a_vista(i, momento);
                self.danos.todo();
            }
            // El fondo: para quien no sabe atajos, ahí están los programas.
            let clic = self.mando.clics_del_fondo[indice(b)].clone();
            return self.clic_configurado(s, None, clic);
        };
        let c = &self.gestor.conducta;
        let (nunca, solo_enfoca) = (c.raton == FocoDelRaton::Nunca, c.primer_clic_solo_enfoca);
        let sin_foco = self.gestor.foco() != Some(id);
        if !nunca && (sin_foco || self.gestor.ventana(id).is_some_and(|v| v.flotante)) {
            self.gestor.enfocar(id, momento);
            self.danos.todo();
        }
        let Some(v) = self.gestor.ventana(id) else { return };
        if self.superior && !v.completa && self.mando.super_arrastra {
            if izquierdo {
                self.agarrar(id, None);
            } else if b == boton::DERECHO {
                self.mando.con_proporcion = false;
                self.agarrar(id, Some(0));
            }
            return;
        }
        let del_grupo = v.grupo;
        match zona {
            Zona::Titulo => {
                let doble = izquierdo && self.mando.ultimo_clic.0 == id && momento.saturating_sub(self.mando.ultimo_clic.1) < 400_000_000;
                self.mando.ultimo_clic = if izquierdo && !doble { (id, momento) } else { (0, 0) };
                let adornos = self.mando.adornos.as_ref();
                let hace = if doble {
                    adornos.and_then(|a| a.doble_clic.clone())
                } else {
                    adornos.and_then(|a| a.clics_del_titulo.get(indice(b)).cloned().flatten())
                };
                if hace.is_some() {
                    self.clic_configurado(s, Some(id), hace);
                } else if izquierdo {
                    self.agarrar(id, None);
                }
            }
            Zona::Boton(cual) => {
                let hace = self.mando.adornos.as_ref().and_then(|a| a.de_boton(cual, indice(b)).cloned());
                self.puntero_en_adornos(Some((id, zona)));
                self.clic_configurado(s, Some(id), hace);
            }
            Zona::Pestana(cual) => {
                let Some(g) = del_grupo else { return };
                let Some(suya) = self.gestor.grupo(g).and_then(|g| g.miembros.get(cual).copied()) else { return };
                if b == boton::MEDIO && self.gestor.conducta.grupo_cerrar_con_medio {
                    self.pedir_cerrar(suya);
                } else if izquierdo {
                    self.gestor.ir_a_pestana(g, cual, momento);
                    self.gestor.enfocar(suya, momento);
                    self.agarrar(suya, None);
                    // Una sola pestaña se lleva a su grupo consigo.
                    let varias = self.gestor.grupo(g).is_some_and(|g| g.miembros.len() > 1);
                    self.mando.saca_pestana = varias.then_some(suya);
                    self.danos.todo();
                }
            }
            Zona::Borde(l) if izquierdo => {
                self.mando.con_proporcion = false;
                self.agarrar(id, if l == 0 { None } else { Some(l) });
            }
            Zona::Contenido(..) => {
                if solo_enfoca && sin_foco {
                    return;
                }
                self.gesto = Gesto::Dentro(id);
                self.raton_a(id, b);
            }
            Zona::Borde(_) => {}
        }
    }

    /// Deja donde esté lo que se movía o se estiraba.
    pub(super) fn terminar_gesto(&mut self) {
        self.mando.arrastre_de_tecla = None;
        self.mando.saca_pestana = None;
        if matches!(self.gesto, Gesto::Mover { .. } | Gesto::Estirar { .. }) {
            let (x, y) = self.puntero;
            self.gestor.soltar(x, y, ahora());
            self.gesto = Gesto::Nada;
            self.danos.todo();
        }
    }

    pub(super) fn soltar(&mut self, s: &mut Servidor, b: u32) {
        let listas = self.mando.mano.soltar(de_boton(b), self.puntero, self.gestor.conducta.umbral_de_arrastre);
        if self.mando.arrastre_de_tecla == Some(de_boton(b)) {
            self.terminar_gesto();
        }
        let tragado = self.mando.botones_tragados & b != 0;
        self.mando.botones_tragados &= !b;
        for a in listas {
            self.ejecutar(s, a);
        }
        if let Some(id) = self.mando.capa_apretada {
            let (x, y) = self.puntero;
            let r = self.capas.rect(id).unwrap_or_default();
            if self.botones == 0 {
                self.mando.capa_apretada = None;
            }
            return self.raton_en_capa(s, id, x - r.x, y - r.y, SucesoDeCapa::Soltar(b));
        }
        if tragado {
            return;
        }
        match self.gesto {
            Gesto::Nada => {
                if let Some(a) = &mut self.mando.adornos {
                    a.puntero(self.gestor.golpe(self.puntero.0, self.puntero.1), false);
                }
            }
            Gesto::Dentro(id) => {
                self.raton_a(id, b);
                if self.botones == 0 {
                    self.gesto = Gesto::Nada;
                }
            }
            Gesto::Mover { .. } | Gesto::Estirar { .. } => {
                if self.botones & (boton::IZQUIERDO | boton::DERECHO) == 0 && self.mando.arrastre_de_tecla.is_none() {
                    self.terminar_gesto();
                }
            }
        }
    }

    /// Los renglones de unas muescas en esa ventana.
    fn pasos_de(&self, id: u32, muescas: i32) -> i32 {
        let suya = self.gestor.ventana(self.raiz_de(id)).and_then(|v| v.aspecto.rueda).unwrap_or(1000);
        let pasos = (i64::from(muescas * self.estilo.raton_rueda) * i64::from(suya) / 1000) as i32;
        if pasos == 0 && suya > 0 { muescas.signum() } else { pasos }
    }

    /// La rueda para los atajos; `true` si se queda en ellos.
    fn rueda_de_atajo(&mut self, s: &mut Servidor, codigo: u16) -> bool {
        let momento = ahora();
        // Una rueda que gira suelta no dispara veinte veces.
        if momento < self.mando.rueda_desde {
            return self.mando.rueda_tragada;
        }
        self.mando.rueda_tragada = self.golpe_de_raton(s, codigo);
        if self.mando.rueda_tragada {
            self.mando.rueda_desde = momento + self.mando.espera_de_rueda;
        }
        self.mando.rueda_tragada
    }

    pub(super) fn rueda(&mut self, s: &mut Servidor, muescas: i32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let sobre = self.capa_bajo(true);
        if sobre.is_none_or(|c| c.0 >> 32 != 2) && self.rueda_de_atajo(s, especial::RUEDA + u16::from(muescas < 0)) {
            return;
        }
        if let Some((id, cx, cy)) = sobre {
            return self.raton_en_capa(s, id, cx, cy, SucesoDeCapa::Rueda(muescas));
        }
        if !self.superior
            && let Some(h) = self.golpe_hija(x, y)
        {
            let (cx, cy) = self.dentro_de(h).unwrap_or_default();
            let pasos = self.pasos_de(h, muescas);
            self.enviar(h, Suceso::Rueda { x: cx, y: cy, pasos });
            return;
        }
        if self.superior && self.mando.super_rueda {
            let n = self.gestor.actual as i32 - muescas.signum();
            if n >= 0 && (n as usize) < self.gestor.numerados() {
                self.gestor.ir_a(n as usize, momento);
            }
            self.danos.todo();
            return;
        }
        let Some((id, zona)) = self.gestor.golpe(x, y) else {
            if let Some((id, cx, cy)) = self.capa_bajo(false) {
                self.raton_en_capa(s, id, cx, cy, SucesoDeCapa::Rueda(muescas));
            }
            return;
        };
        match zona {
            Zona::Contenido(cx, cy) => {
                let pasos = self.pasos_de(id, muescas);
                self.enviar(id, Suceso::Rueda { x: cx, y: cy, pasos });
            }
            Zona::Pestana(_) if self.gestor.conducta.grupo_rueda => {
                let que = if muescas > 0 { DeGrupo::Anterior } else { DeGrupo::Siguiente };
                self.gestor.agrupar(id, que, momento);
                self.danos.todo();
            }
            Zona::Titulo | Zona::Boton(_) | Zona::Pestana(_) | Zona::Borde(_) => {
                let titulo = !matches!(zona, Zona::Borde(_));
                let hace = self.mando.adornos.as_ref().and_then(|a| a.rueda[usize::from(muescas < 0)].clone()).filter(|_| titulo);
                if hace.is_some() {
                    self.clic_configurado(s, Some(id), hace);
                } else if self.gestor.conducta.rueda_fuera
                    && let Some(v) = self.gestor.ventana(id)
                {
                    // Como si estuviera en el punto más cercano del contenido.
                    let c = self.gestor.cliente(v, v.marco);
                    let (cx, cy) = ((x - c.x).clamp(0, c.ancho - 1), (y - c.y).clamp(0, c.alto - 1));
                    let pasos = self.pasos_de(id, muescas);
                    self.enviar(id, Suceso::Rueda { x: cx, y: cy, pasos });
                }
            }
        }
    }

    pub(super) fn poner_forma(&mut self, forma: Forma, aunque: bool) {
        if forma == self.forma && !aunque {
            return;
        }
        self.forma = forma;
        self.cursor = self.efectos.vestir(forma, self.estilo.escala);
        self.pantalla.forma(&self.cursor.0, self.cursor.1);
        self.danos.agregar(self.puntero_dibujado);
    }

    pub(super) fn atender_entrada(&mut self, s: &mut Servidor) {
        // Con tope por vuelta: lo que quede vuelve a despertar.
        for _ in 0..512 {
            match self.entrada.canal().leer() {
                Ok(m) => {
                    let Ok(e) = usb::leer::<EventoUsb>(&m.datos) else { continue };
                    self.medida.entro(e.instante_ns);
                    match e.tipo {
                        tipo_evento::TECLA if e.instante_ns != 0 && e.instante_ns <= self.abierta_ns => {}
                        tipo_evento::TECLA => {
                            if self.pantalla.apagada() && e.estado == estado_tecla::PRESIONADA {
                                // La que enciende la pantalla no hace nada más.
                                self.apagar_pantallas(false);
                                continue;
                            }
                            if e.pagina == pagina::TECLADO && e.codigo < 0xe0 {
                                self.efectos.al_teclear();
                            }
                            if e.pagina == pagina::TECLADO {
                                let con = |izquierda, derecha| e.modificadores & (izquierda | derecha) != 0;
                                self.superior = con(modificador::META_IZQ, modificador::META_DER);
                                self.mando.modificadores = [
                                    self.superior,
                                    con(modificador::CTRL_IZQ, modificador::CTRL_DER),
                                    con(modificador::ALT_IZQ, modificador::ALT_DER),
                                    con(modificador::MAYUS_IZQ, modificador::MAYUS_DER),
                                ];
                                self.mando.aparato = e.dispositivo;
                                if (0xe0..0xe8).contains(&e.codigo) && e.estado != estado_tecla::REPETIDA && self.atajos.hay_solos() {
                                    self.modificador(s, &e);
                                }
                            }
                            let salida = self.teclado.procesar(&e);
                            self.de_teclado(s, salida);
                        }
                        tipo_evento::RATON if self.cerrojo.is_none() => self.raton(s, &e),
                        tipo_basico::ABSOLUTO if self.cerrojo.is_none() => self.raton_absoluto(s, &e),
                        // Se perdieron avisos: el teclado olvida el acento a medias.
                        tipo_evento::RESINCRONIZADO => {
                            self.mando.mano.olvidar();
                            self.mando.apretadas.clear();
                            drop(self.teclado.procesar(&e));
                        }
                        _ => {}
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    // El servicio suelta al que se le llena el canal.
                    let _ = s.puerto.cancelar_espera(CLAVE_USB);
                    let pedir = |de: &usb::Cliente, s: &mut Servidor| {
                        de.suscribir(mascara::ENTRADA).and_then(|e| {
                            s.observar(e.canal(), CLAVE_USB, senales::LEGIBLE | senales::PAR_CERRADO)?;
                            Ok(e)
                        })
                    };
                    let mut de_nuevo = pedir(&self.usb, s);
                    if de_nuevo.is_err()
                        && let Some(reserva) = self.reserva.take()
                    {
                        self.usb = reserva;
                        de_nuevo = pedir(&self.usb, s);
                    }
                    match de_nuevo {
                        Ok(e) => self.entrada = e,
                        Err(e) => self.fin = Some(Some(format!("se perdió el teclado y el ratón: usb: {}", e.nombre()))),
                    }
                    return;
                }
            }
        }
    }
}
