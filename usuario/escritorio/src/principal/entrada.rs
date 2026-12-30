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
use crate::atajos::Accion;
use crate::cursor::{self, Forma, LADO};
use crate::gestor::{Boton, Gestor, Zona, lado};
use crate::paneles::{Clic, GolpeMenu};
use crate::plano;

use super::{CLAVE_USB, UMBRAL, Gesto, CualMenu, Escritorio, ahora};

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

impl Escritorio {
    pub(super) fn ajustar_puntero(&mut self) {
        self.puntero = plano::llevar(&self.lugares(), self.puntero.0, self.puntero.1);
    }

    pub(super) fn tecla(&mut self, s: &mut Servidor, t: Tecla, estado: u8) {
        // Bloqueada, las teclas las lee `sistema`.
        if self.cerrojo.is_some() {
            return;
        }
        if !t.presionada {
            if let Some(i) = self.tragadas.iter().position(|c| *c == t.codigo) {
                self.tragadas.swap_remove(i);
            } else if self.menu.is_none()
                && let Some(f) = self.gestor.foco()
            {
                self.enviar(f, Suceso::Tecla(t));
            }
            return;
        }
        let atajo = self.atajos.buscar(&t).cloned();
        if let Some(accion) = atajo {
            self.tragar(t.codigo);
            // Una tecla sostenida no cierra ni abre una cosa tras otra.
            let repetible = matches!(accion, Accion::Foco(_) | Accion::Mover(_));
            if estado != estado_tecla::REPETIDA || repetible {
                self.ejecutar(s, accion);
            }
            return;
        }
        if let Some((_, menu)) = &mut self.menu {
            let antes = menu.rect;
            let mut elegida = None;
            match t.codigo {
                tecla::ESCAPE => return {
                    self.tragar(t.codigo);
                    self.cerrar_menu();
                },
                tecla::ARRIBA => menu.mover(-1),
                tecla::ABAJO => menu.mover(1),
                tecla::TABULADOR if !menu.filtrable => menu.mover(1),
                tecla::IZQUIERDA => menu.otra_seccion(-1),
                tecla::DERECHA | tecla::TABULADOR => menu.otra_seccion(1),
                tecla::RETROCESO => menu.borrar(),
                _ if t.es_entrar() => elegida = Some(menu.elegida),
                _ => {
                    if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
                        && !c.is_control()
                    {
                        menu.escribir(c);
                    }
                }
            }
            self.danos.agregar(antes);
            self.tragar(t.codigo);
            if let Some(i) = elegida {
                self.elegir(s, i);
            }
            return;
        }
        if let Some(f) = self.gestor.foco() {
            self.enviar(f, Suceso::Tecla(t));
        }
    }

    pub(super) fn de_teclado(&mut self, s: &mut Servidor, salida: teclado::Salida) {
        // Las de la máquina (volumen, brillo, energía) las cumple `sistema`.
        for a in salida.acciones {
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
                let pasos = e.rueda.clamp(-32, 32) * sentido * self.estilo.raton_rueda;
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
        let apretados = e.botones & !self.botones;
        let soltados = self.botones & !e.botones;
        self.botones = e.botones;
        if antes != self.puntero {
            self.movido();
        }
        for b in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO] {
            if apretados & b != 0 {
                self.apretar(s, b);
            }
            if soltados & b != 0 {
                self.soltar(b);
            }
        }
        if e.rueda != 0 {
            let sentido = if self.estilo.raton_invertir { -1 } else { 1 };
            self.rueda(e.rueda.clamp(-32, 32) * sentido);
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
            self.movido();
        }
        let mut botones = *e;
        (botones.tipo, botones.dx, botones.dy, botones.rueda, botones.rueda_h) = (tipo_evento::RATON, 0, 0, 0, 0);
        self.raton(s, &botones);
    }

    pub(super) fn movido(&mut self) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let mut forma = Forma::Flecha;
        // Sobre el contenido de una ventana manda el puntero que ella puso.
        let mut de_ventana = None;
        match self.gesto {
            Gesto::Mover { id, dx, dy, desde, mut empezado } => {
                forma = Forma::Mover;
                empezado |= (x - desde.0).abs() + (y - desde.1).abs() > UMBRAL;
                self.gesto = Gesto::Mover { id, dx, dy, desde, empezado };
                if empezado && let Some(v) = self.gestor.ventana(id) {
                    let marco = Rect::nuevo(x - dx, y - dy, v.marco.ancho, v.marco.alto);
                    self.gestor.arrastrar(id, marco, momento);
                    self.danos.todo();
                }
            }
            Gesto::Estirar { id, lados, x: ux, y: uy } => {
                forma = forma_de(lados);
                self.gestor.redimensionar(id, lados, x - ux, y - uy, momento);
                self.gesto = Gesto::Estirar { id, lados, x, y };
                self.danos.todo();
            }
            Gesto::Dentro(id) => {
                de_ventana = Some(id);
                self.raton_a(id, 0);
            }
            Gesto::Nada => {
                if let Some((_, menu)) = &mut self.menu {
                    if let GolpeMenu::Entrada(i) = menu.golpe(x, y)
                        && menu.elegida != i
                    {
                        menu.elegida = i;
                        self.danos.agregar(menu.rect);
                    }
                } else {
                    let hija = self.golpe_hija(x, y);
                    let golpe = if hija.is_some() || self.barra_visible() && self.barra.rect.contiene(x, y) {
                        None
                    } else {
                        self.gestor.golpe(x, y)
                    };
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
                    if let Some((id, zona)) = golpe {
                        if let Zona::Borde(l) = zona {
                            forma = forma_de(l);
                        }
                        if self.estilo.foco_sigue && self.gestor.foco() != Some(id) {
                            self.gestor.enfocar(id, momento);
                            self.danos.todo();
                        }
                    }
                }
            }
        }
        match de_ventana {
            Some(id) => self.puntero_sobre(id),
            None => self.poner_forma(forma, false),
        }
    }

    pub(super) fn apretar(&mut self, s: &mut Servidor, b: u32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        let izquierdo = b == boton::IZQUIERDO;
        if let Some((_, menu)) = &mut self.menu {
            match menu.golpe(x, y) {
                GolpeMenu::Fuera => self.cerrar_menu(),
                GolpeMenu::Entrada(i) if izquierdo => self.elegir(s, i),
                GolpeMenu::Seccion(cual) if izquierdo => {
                    menu.ir(cual);
                    self.danos.agregar(menu.rect);
                }
                _ => {}
            }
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
        let avisos = self.avisos.rects(&self.estilo, self.gestor.medidas.area());
        if let Some(i) = avisos.iter().position(|r| r.contiene(x, y)) {
            self.avisos.lista.remove(i);
            self.danos.todo();
            return;
        }
        if self.barra_visible() && self.barra.rect.contiene(x, y) {
            match self.barra.golpe(x, y) {
                Some(Clic::Espacio(n)) => self.ejecutar(s, Accion::Espacio(n)),
                Some(Clic::Lanzador) => self.abrir_menu(CualMenu::Lanzador),
                Some(Clic::Menu) => self.abrir_menu(CualMenu::Salida),
                Some(Clic::Bluetooth) => self.ejecutar(s, Accion::Abrir(String::from("bluetooth"))),
                Some(Clic::Wifi) => self.abrir(s, "wifi"),
                Some(Clic::Movil) => self.abrir(s, "modem"),
                None => {}
            }
            return;
        }
        if matches!(self.gesto, Gesto::Mover { .. } | Gesto::Estirar { .. }) {
            return;
        }
        let Some((id, zona)) = self.gestor.golpe(x, y) else {
            // El fondo: para quien no sabe atajos, ahí están los programas.
            if b == boton::DERECHO {
                self.abrir_menu(CualMenu::Lanzador);
            }
            return;
        };
        if self.gestor.foco() != Some(id) || self.gestor.ventana(id).is_some_and(|v| v.flotante) {
            self.gestor.enfocar(id, momento);
            self.danos.todo();
        }
        let Some(v) = self.gestor.ventana(id) else { return };
        let (marco, completa) = (v.marco, v.completa);
        let mover = Gesto::Mover { id, dx: x - marco.x, dy: y - marco.y, desde: (x, y), empezado: false };
        let cuadrante = (if x < marco.x + marco.ancho / 2 { lado::IZQUIERDA } else { lado::DERECHA })
            | (if y < marco.y + marco.alto / 2 { lado::ARRIBA } else { lado::ABAJO });
        if self.superior && !completa {
            if izquierdo {
                self.gesto = mover;
            } else if b == boton::DERECHO {
                self.gesto = Gesto::Estirar { id, lados: cuadrante, x, y };
            }
            return;
        }
        match zona {
            Zona::Titulo if izquierdo => self.gesto = mover,
            Zona::Titulo if b == boton::MEDIO => {
                self.gestor.minimizar(id, momento);
                self.danos.todo();
            }
            Zona::Boton(que) if izquierdo => match que {
                Boton::Cerrar => self.pedir_cerrar(id),
                Boton::Completa => self.ejecutar(s, Accion::PantallaCompleta),
                Boton::Flotar => self.ejecutar(s, Accion::Flotante),
            },
            Zona::Borde(l) if izquierdo => {
                self.gesto = if l == 0 { mover } else { Gesto::Estirar { id, lados: l, x, y } };
            }
            Zona::Contenido(..) => {
                self.gesto = Gesto::Dentro(id);
                self.raton_a(id, b);
            }
            _ => {}
        }
    }

    pub(super) fn soltar(&mut self, b: u32) {
        match self.gesto {
            Gesto::Nada => {}
            Gesto::Dentro(id) => {
                self.raton_a(id, b);
                if self.botones == 0 {
                    self.gesto = Gesto::Nada;
                }
            }
            Gesto::Mover { .. } | Gesto::Estirar { .. } => {
                if self.botones & (boton::IZQUIERDO | boton::DERECHO) == 0 {
                    let (x, y) = self.puntero;
                    self.gestor.soltar(x, y, ahora());
                    self.gesto = Gesto::Nada;
                    self.danos.todo();
                }
            }
        }
    }

    pub(super) fn rueda(&mut self, muescas: i32) {
        let (x, y) = self.puntero;
        let momento = ahora();
        if let Some((_, menu)) = &mut self.menu {
            menu.mover(-muescas);
            self.danos.agregar(menu.rect);
            return;
        }
        if !self.superior
            && let Some(h) = self.golpe_hija(x, y)
        {
            let (cx, cy) = self.dentro_de(h).unwrap_or_default();
            let pasos = muescas * self.estilo.raton_rueda;
            self.enviar(h, Suceso::Rueda { x: cx, y: cy, pasos });
            return;
        }
        let cambiar_espacio = |g: &mut Gestor| {
            let n = g.actual as i32 - muescas.signum();
            if n >= 0 {
                g.ir_a(n as usize, momento);
            }
        };
        if self.superior || (self.barra_visible() && self.barra.rect.contiene(x, y)) {
            cambiar_espacio(&mut self.gestor);
            self.danos.todo();
            return;
        }
        match self.gestor.golpe(x, y) {
            Some((id, Zona::Contenido(cx, cy))) => {
                let pasos = muescas * self.estilo.raton_rueda;
                self.enviar(id, Suceso::Rueda { x: cx, y: cy, pasos });
            }
            _ => {}
        }
    }

    pub(super) fn poner_forma(&mut self, forma: Forma, aunque: bool) {
        if forma == self.forma && !aunque {
            return;
        }
        self.forma = forma;
        self.cursor = cursor::imagen(forma, self.estilo.escala);
        self.pantalla.forma(&self.cursor.0, self.cursor.1);
        self.danos.agregar(self.puntero_dibujado);
    }

    pub(super) fn atender_entrada(&mut self, s: &mut Servidor) {
        // Con tope por vuelta: lo que quede vuelve a despertar.
        for _ in 0..512 {
            match self.entrada.canal().leer() {
                Ok(m) => {
                    let Ok(e) = usb::leer::<EventoUsb>(&m.datos) else { continue };
                    match e.tipo {
                        tipo_evento::TECLA if e.instante_ns != 0 && e.instante_ns <= self.abierta_ns => {}
                        tipo_evento::TECLA => {
                            if e.pagina == pagina::TECLADO {
                                self.superior = e.modificadores & (modificador::META_IZQ | modificador::META_DER) != 0;
                            }
                            let salida = self.teclado.procesar(&e);
                            self.de_teclado(s, salida);
                        }
                        tipo_evento::RATON if self.cerrojo.is_none() => self.raton(s, &e),
                        tipo_basico::ABSOLUTO if self.cerrojo.is_none() => self.raton_absoluto(s, &e),
                        // Se perdieron avisos: el teclado olvida el acento a medias.
                        tipo_evento::RESINCRONIZADO => drop(self.teclado.procesar(&e)),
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

    /// El puntero dibujado por programa ensucia donde estaba y donde está.
    pub(super) fn mover_puntero(&mut self) {
        // El de la gráfica solo sale en la principal.
        let en_la_principal = self.gestor.pantalla_de(0).contiene(self.puntero.0, self.puntero.1);
        if en_la_principal {
            self.pantalla.mover_cursor(self.puntero.0, self.puntero.1);
        } else {
            self.pantalla.esconder_cursor();
        }
        let punta = self.cursor.1;
        let nuevo = if en_la_principal && self.pantalla.puntero_de_la_grafica() {
            Rect::default()
        } else {
            Rect::nuevo(self.puntero.0 - punta.0 as i32, self.puntero.1 - punta.1 as i32, LADO as i32, LADO as i32)
        };
        if nuevo != self.puntero_dibujado {
            self.danos.agregar(self.puntero_dibujado);
            self.danos.agregar(nuevo);
            self.puntero_dibujado = nuevo;
        }
    }
}
