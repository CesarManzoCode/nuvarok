//! De los sucesos de cada aparato a las dos vistas: la completa los recibe como
//! son; la básica, traducidos a teclado y puntero (modificadores, repetición,
//! gestos, aceleración, pantallas y lápices como puntero absoluto).

use alloc::vec::Vec;

use administrador::bytes_de;
use biblioteca::tiempo::Instante;
use controlador::familias::entrada::{Contacto, InfoAparato, Lapiz, PASOS_RUEDA, Suceso, Superficie, clase};
use usb::{EventoUsb, estado_tecla, mascara as mascara_usb, pagina, tipo_evento};

use crate::gestos::{Accion, Panel};
use crate::mascara;
use crate::puntero::Acumulador;
use crate::red::{ContactoRed, LapizRed, contacto, lapiz, tipo};
use crate::servicio::Servicio;
use crate::teclado::Tecla;
use crate::tipo_basico::MAXIMO_ABSOLUTO;

/// Botones que lleva la vista básica (los del puntero; los de mando no).
const BOTONES_DE_PUNTERO: u16 = 32;
/// Contactos que se reenvían de un instante.
const MAX_CONTACTOS: usize = 32;
const PRIMER_MODIFICADOR: u16 = 0xe0;

/// Lo que se lleva de un aparato entre sucesos.
pub struct Estado {
    pub panel: Option<Panel>,
    pantalla: Pantalla,
    acumulador: Acumulador,
    /// Botones que tiene apretados, como en la vista básica (botón 1 = bit 0).
    pub botones: u32,
    /// Los modificadores que dijo `usb` por última vez.
    modificadores: u8,
    /// Pasos de rueda que todavía no llegan a un diente.
    rueda: (i32, i32),
    movido: Instante,
}

/// Lo de una pantalla táctil usada como puntero.
#[derive(Default)]
struct Pantalla {
    primero: Option<u32>,
    /// El centro de dos dedos que desplazan.
    centro: Option<(i32, i32)>,
    /// Hubo dos: hasta levantar todos no vuelve a ser un puntero.
    varios: bool,
}

impl Estado {
    pub fn nuevo(info: &InfoAparato) -> Estado {
        let c = &info.capacidades;
        Estado {
            panel: (info.clase & clase::PANEL != 0 && c.contactos > 0).then(|| Panel::nuevo(c.superficie, c.clickpad)),
            pantalla: Pantalla::default(),
            acumulador: Acumulador::default(),
            botones: 0,
            modificadores: 0,
            rueda: (0, 0),
            movido: Instante::ahora(),
        }
    }

    pub fn proximo_plazo(&self) -> Option<Instante> {
        self.panel.as_ref().and_then(Panel::proximo_plazo)
    }

    /// Microsegundos desde el movimiento anterior.
    fn desde_el_anterior(&mut self) -> u32 {
        let ahora = Instante::ahora();
        let dt = ahora.duracion_desde(self.movido).como_us().min(1_000_000) as u32;
        self.movido = ahora;
        dt
    }
}

fn es_puntero(que: u32) -> bool {
    que & (clase::RATON | clase::PANEL | clase::PANTALLA | clase::LAPIZ | clase::TABLETA) != 0
}

/// Una coordenada en la escala de la vista básica.
fn normalizar(v: i32, minimo: i32, maximo: i32) -> i32 {
    let largo = (i64::from(maximo) - i64::from(minimo)).max(1);
    ((i64::from(v) - i64::from(minimo)).saturating_mul(i64::from(MAXIMO_ABSOLUTO)) / largo).clamp(0, i64::from(MAXIMO_ABSOLUTO)) as i32
}

fn absoluta(s: &Superficie, x: i32, y: i32) -> (i32, i32) {
    (normalizar(x, s.x.minimo, s.x.maximo), normalizar(y, s.y.minimo, s.y.maximo))
}

impl Servicio {
    /// Los botones apretados de todos.
    fn botones(&self) -> u32 {
        self.aparatos.iter().fold(0, |m, a| m | a.estado.botones)
    }

    fn modificadores(&self) -> u8 {
        self.aparatos.iter().fold(self.teclado.modificadores(), |m, a| m | a.estado.modificadores)
    }

    /// Fija los botones de un aparato y devuelve los de todos y los que cambiaron.
    fn fijar_botones(&mut self, i: usize, botones: u32) -> (u32, u32) {
        let antes = self.botones();
        if let Some(a) = self.aparatos.get_mut(i) {
            a.estado.botones = botones;
        }
        let ahora = self.botones();
        (ahora, antes ^ ahora)
    }

    fn simple(&mut self, tipo_de_evento: u32, id: u32, a: i32, b: i32) {
        self.completo(tipo_de_evento, id, |e| (e.a, e.b) = (a, b), &[], mascara::SUCESOS);
    }

    fn codigo(&mut self, tipo_de_evento: u32, id: u32, codigo: u16, activo: bool) {
        self.completo(tipo_de_evento, id, |e| (e.codigo, e.estado) = (codigo, u8::from(activo)), &[], mascara::SUCESOS);
    }

    /// Un suceso del aparato `i` de un módulo.
    pub fn suceso(&mut self, i: usize, suceso: Suceso) {
        let Some(a) = self.aparatos.get(i) else { return };
        let (id, que, superficie) = (a.id, a.info.clase, a.info.capacidades.superficie.unwrap_or_default());
        match suceso {
            Suceso::Tecla { pagina, uso, presionada } => {
                if let Some(t) = self.teclado.cambio(id, pagina, uso, presionada) {
                    self.repartir_tecla(t);
                }
            }
            Suceso::Movimiento { dx, dy } => {
                self.simple(tipo::MOVIMIENTO, id, dx, dy);
                if !es_puntero(que) {
                    return;
                }
                let e = &mut self.aparatos[i].estado;
                let dt = e.desde_el_anterior();
                let (dx, dy) = e.acumulador.raton(dx, dy, dt, &self.config);
                if dx != 0 || dy != 0 {
                    let botones = self.botones();
                    self.basico_propio(id, tipo_evento::RATON, |e| (e.dx, e.dy, e.botones) = (dx, dy, botones));
                }
            }
            Suceso::Rueda { vertical, horizontal } => {
                self.simple(tipo::RUEDA, id, vertical, horizontal);
                if es_puntero(que) {
                    self.rueda(i, vertical, horizontal);
                }
            }
            Suceso::Posicion { x, y } => {
                self.simple(tipo::POSICION, id, x, y);
                if es_puntero(que) {
                    let (x, y) = absoluta(&superficie, x, y);
                    let botones = self.botones();
                    self.absoluto(id, x, y, botones, 0);
                }
            }
            Suceso::Boton { codigo, presionado } => {
                if codigo < BOTONES_DE_PUNTERO
                    && let Some(panel) = &mut self.aparatos[i].estado.panel
                {
                    let mut acciones = Vec::new();
                    panel.boton(codigo, presionado, &self.config, &mut acciones);
                    self.acciones(i, acciones);
                    return;
                }
                self.codigo(tipo::BOTON, id, codigo, presionado);
                if es_puntero(que) {
                    self.boton(i, codigo, presionado);
                }
            }
            Suceso::Eje { eje, valor } => {
                self.completo(tipo::EJE, id, |e| (e.codigo, e.a) = (eje, valor), &[], mascara::SUCESOS);
            }
            Suceso::Contactos { dedos, reloj_us } => {
                self.contactos_crudos(id, &dedos, reloj_us);
                if let Some(panel) = &mut self.aparatos[i].estado.panel {
                    let mut acciones = Vec::new();
                    panel.cuadro(&dedos, reloj_us, &self.config, &mut acciones);
                    self.acciones(i, acciones);
                } else if que & clase::PANTALLA != 0 {
                    self.pantalla(i, &dedos, &superficie);
                }
            }
            Suceso::Lapiz(l) => {
                self.lapiz_crudo(id, &l);
                self.lapiz(i, &l, &superficie);
            }
            Suceso::Interruptor { cual, activo } => self.codigo(tipo::INTERRUPTOR, id, cual as u16, activo),
            Suceso::Bateria { porcentaje, cargando } => {
                let a = &mut self.aparatos[i];
                (a.bateria, a.cargando) = (porcentaje, cargando);
                self.simple(tipo::BATERIA, id, porcentaje.map_or(-1, i32::from), cargando.map_or(-1, i32::from));
            }
            Suceso::Perdidos => {
                self.soltar_todo(i);
                self.completo(tipo::PERDIDOS, id, |_| {}, &[], mascara::SUCESOS);
                self.basico_propio(id, tipo_evento::RESINCRONIZADO, |_| {});
            }
        }
    }

    /// Lo que un panel decidió hacer.
    fn acciones(&mut self, i: usize, acciones: Vec<Accion>) {
        for accion in acciones {
            let Some(id) = self.aparatos.get(i).map(|a| a.id) else { return };
            match accion {
                Accion::Mover { dx, dy, dt_us } => {
                    let e = &mut self.aparatos[i].estado;
                    let (dx, dy) = e.acumulador.panel(dx, dy, dt_us, &self.config);
                    if dx != 0 || dy != 0 {
                        self.simple(tipo::MOVIMIENTO, id, dx, dy);
                        let botones = self.botones();
                        self.basico_propio(id, tipo_evento::RATON, |e| (e.dx, e.dy, e.botones) = (dx, dy, botones));
                    }
                }
                Accion::Rueda { vertical, horizontal } => {
                    self.simple(tipo::RUEDA, id, vertical, horizontal);
                    self.rueda(i, vertical, horizontal);
                }
                Accion::Boton { codigo, presionado } => {
                    self.codigo(tipo::BOTON, id, codigo, presionado);
                    self.boton(i, codigo, presionado);
                }
                Accion::Gesto { codigo, dedos, fase, dx, dy, escala } => {
                    let llenar = |e: &mut crate::red::Evento| {
                        (e.codigo, e.cantidad, e.estado) = (codigo, dedos, fase);
                        (e.a, e.b, e.c) = (dx, dy, escala);
                    };
                    self.completo(tipo::GESTO, id, llenar, &[], mascara::GESTOS);
                }
            }
        }
    }

    fn boton(&mut self, i: usize, codigo: u16, presionado: bool) {
        if codigo == 0 || codigo > BOTONES_DE_PUNTERO {
            return;
        }
        let Some(a) = self.aparatos.get(i) else { return };
        let (id, bit) = (a.id, 1u32 << (codigo - 1));
        let suyos = if presionado { a.estado.botones | bit } else { a.estado.botones & !bit };
        let (botones, cambiados) = self.fijar_botones(i, suyos);
        if cambiados != 0 {
            self.basico_propio(id, tipo_evento::RATON, |e| (e.botones, e.cambiados) = (botones, cambiados));
        }
    }

    /// La básica cuenta la rueda en dientes, como `usb`.
    fn rueda(&mut self, i: usize, vertical: i32, horizontal: i32) {
        let Some(a) = self.aparatos.get_mut(i) else { return };
        let id = a.id;
        let r = &mut a.estado.rueda;
        r.0 = r.0.saturating_add(vertical);
        r.1 = r.1.saturating_add(horizontal);
        let (v, h) = (r.0 / PASOS_RUEDA, r.1 / PASOS_RUEDA);
        *r = (r.0 % PASOS_RUEDA, r.1 % PASOS_RUEDA);
        if v != 0 || h != 0 {
            let botones = self.botones();
            self.basico_propio(id, tipo_evento::RATON, |e| (e.rueda, e.rueda_h, e.botones) = (v, h, botones));
        }
    }

    /// Un dedo en una pantalla es el puntero con el botón izquierdo; dos,
    /// desplazar con el contenido siguiéndolos.
    fn pantalla(&mut self, i: usize, dedos: &[Contacto], s: &Superficie) {
        let id = self.aparatos[i].id;
        let tocando: Vec<&Contacto> = dedos.iter().filter(|c| c.tocando && c.confianza).collect();
        if tocando.is_empty() {
            self.aparatos[i].estado.pantalla = Pantalla::default();
            self.boton(i, 1, false);
            return;
        }
        if tocando.len() >= 2 {
            self.boton(i, 1, false);
            let n = tocando.len() as i64;
            let suma = tocando.iter().fold((0i64, 0i64), |a, c| (a.0 + i64::from(c.x), a.1 + i64::from(c.y)));
            let centro = ((suma.0 / n) as i32, (suma.1 / n) as i32);
            // Un diente cada 4 mm, o cada cincuentavo del alto.
            let unidad = match s.y.resolucion {
                r if r > 0 => i64::from(r) * 4,
                _ => (i64::from(s.y.maximo) - i64::from(s.y.minimo)) / 50,
            }
            .max(1);
            let p = &mut self.aparatos[i].estado.pantalla;
            p.varios = true;
            if let Some(antes) = p.centro.replace(centro) {
                let pasos = |d: i64| (d.saturating_mul(i64::from(PASOS_RUEDA)) / unidad).clamp(-100_000, 100_000) as i32;
                let vertical = pasos(i64::from(centro.1) - i64::from(antes.1));
                let horizontal = -pasos(i64::from(centro.0) - i64::from(antes.0));
                self.rueda(i, vertical, horizontal);
            }
            return;
        }
        let c = *tocando[0];
        let p = &mut self.aparatos[i].estado.pantalla;
        p.centro = None;
        if p.varios || p.primero.is_some_and(|primero| primero != c.id) {
            return;
        }
        let nuevo = p.primero.is_none();
        p.primero = Some(c.id);
        let (x, y) = absoluta(s, c.x, c.y);
        let botones = self.botones();
        self.absoluto(id, x, y, botones, 0);
        if nuevo {
            // Primero la posición, después el botón.
            self.boton(i, 1, true);
        }
    }

    /// El lápiz mueve el puntero; la punta es el botón izquierdo y los del
    /// cuerpo, el derecho y el del medio.
    fn lapiz(&mut self, i: usize, l: &Lapiz, s: &Superficie) {
        let id = self.aparatos[i].id;
        let mut suyos = 0;
        if l.cerca {
            if l.tocando {
                suyos |= usb::boton::IZQUIERDO;
            }
            if l.botones & 1 != 0 {
                suyos |= usb::boton::DERECHO;
            }
            if l.botones & 2 != 0 {
                suyos |= usb::boton::MEDIO;
            }
        }
        let (botones, cambiados) = self.fijar_botones(i, suyos);
        if l.cerca || cambiados != 0 {
            let (x, y) = absoluta(s, l.x, l.y);
            self.absoluto(id, x, y, botones, cambiados);
        }
    }

    fn contactos_crudos(&mut self, id: u32, dedos: &[Contacto], reloj_us: Option<u32>) {
        let mut cola = Vec::new();
        for c in dedos.iter().take(MAX_CONTACTOS) {
            let mut rasgos = 0;
            if c.tocando {
                rasgos |= contacto::TOCANDO;
            }
            if c.confianza {
                rasgos |= contacto::CONFIANZA;
            }
            let red = ContactoRed { id: c.id, x: c.x, y: c.y, presion: c.presion, rasgos, _relleno: 0, ancho: c.ancho, alto: c.alto };
            cola.extend_from_slice(bytes_de(&red));
        }
        let cuantos = dedos.len().min(MAX_CONTACTOS) as u8;
        let reloj = reloj_us.map_or(-1, |r| (r & 0x7fff_ffff) as i32);
        self.completo(tipo::CONTACTOS, id, |e| (e.cantidad, e.a) = (cuantos, reloj), &cola, mascara::CRUDO);
    }

    fn lapiz_crudo(&mut self, id: u32, l: &Lapiz) {
        let mut rasgos = 0;
        for (si, bit) in [(l.cerca, lapiz::CERCA), (l.tocando, lapiz::TOCANDO), (l.borrador, lapiz::BORRADOR)] {
            if si {
                rasgos |= bit;
            }
        }
        let red = LapizRed {
            x: l.x,
            y: l.y,
            presion: l.presion,
            inclinacion_x: l.inclinacion_x,
            inclinacion_y: l.inclinacion_y,
            giro: l.giro,
            rasgos,
            botones: l.botones,
            _relleno: [0; 6],
            serie: l.serie,
        };
        self.completo(tipo::LAPIZ, id, |_| {}, bytes_de(&red), mascara::CRUDO);
    }

    /// Los paneles dejan de atender un momento mientras se escribe.
    fn tecleando(&mut self) {
        for a in &mut self.aparatos {
            if let Some(p) = &mut a.estado.panel {
                p.tecleando();
            }
        }
    }

    /// Lo que cambia una pulsación: los bloqueos y la quietud de los paneles.
    fn al_pulsar(&mut self, pagina_de_uso: u16, uso: u16) {
        if pagina_de_uso == pagina::TECLADO && uso < PRIMER_MODIFICADOR {
            self.tecleando();
        }
        if self.teclado.bloqueo(pagina_de_uso, uso) {
            self.poner_luces();
        }
    }

    /// Una tecla de un módulo, o su repetición.
    pub fn repartir_tecla(&mut self, t: Tecla) {
        if t.estado == estado_tecla::PRESIONADA {
            self.al_pulsar(t.pagina, t.uso);
        }
        let modificadores = self.modificadores();
        self.basico_propio(t.aparato, tipo_evento::TECLA, |e| {
            (e.pagina, e.codigo, e.estado, e.modificadores) = (t.pagina, t.uso, t.estado, modificadores);
        });
        self.tecla_completa(t.aparato, t.pagina, t.uso, t.estado, modificadores);
    }

    fn tecla_completa(&mut self, id: u32, pagina_de_uso: u16, uso: u16, estado: u8, modificadores: u8) {
        self.completo(
            tipo::TECLA,
            id,
            |e| (e.pagina, e.codigo, e.estado, e.a) = (pagina_de_uso, uso, estado, i32::from(modificadores)),
            &[],
            mascara::SUCESOS,
        );
    }

    /// Una tecla de `usb`: ya trae estado y modificadores; solo se le suman los
    /// de los teclados de aquí.
    pub fn tecla_de_usb(&mut self, id: u32, e: &mut EventoUsb) {
        if let Some(a) = self.aparatos.iter_mut().find(|a| a.id == id) {
            a.estado.modificadores = e.modificadores;
        }
        e.modificadores |= self.teclado.modificadores();
        if e.estado == estado_tecla::PRESIONADA {
            self.al_pulsar(e.pagina, e.codigo);
        }
        self.tecla_completa(id, e.pagina, e.codigo, e.estado, e.modificadores);
    }

    /// Un suceso de ratón de `usb`: pasa igual salvo que se haya pedido
    /// aceleración u otra velocidad, o que otro aparato tenga un botón apretado.
    pub fn raton_de_usb(&mut self, id: u32, mut e: EventoUsb) {
        let Some(i) = self.aparatos.iter().position(|a| a.id == id) else { return self.basico(&e, mascara_usb::ENTRADA) };
        let suyos = e.botones;
        self.fijar_botones(i, suyos);
        if e.cambiados != 0 {
            for bit in (0..5u16).filter(|b| e.cambiados & 1 << b != 0) {
                self.codigo(tipo::BOTON, id, bit + 1, suyos & 1 << bit != 0);
            }
        }
        if e.dx != 0 || e.dy != 0 {
            self.simple(tipo::MOVIMIENTO, id, e.dx, e.dy);
            let estado = &mut self.aparatos[i].estado;
            let dt = estado.desde_el_anterior();
            (e.dx, e.dy) = estado.acumulador.raton(e.dx, e.dy, dt, &self.config);
        }
        if e.rueda != 0 || e.rueda_h != 0 {
            self.simple(tipo::RUEDA, id, e.rueda.saturating_mul(PASOS_RUEDA), e.rueda_h.saturating_mul(PASOS_RUEDA));
        }
        e.botones |= self.botones();
        self.basico(&e, mascara_usb::ENTRADA);
    }

    pub fn vencer_paneles(&mut self, ahora: Instante) {
        for i in 0..self.aparatos.len() {
            let Some(panel) = &mut self.aparatos[i].estado.panel else { continue };
            if !panel.proximo_plazo().is_some_and(|p| p <= ahora) {
                continue;
            }
            let mut acciones = Vec::new();
            panel.vencer(ahora, &self.config, &mut acciones);
            self.acciones(i, acciones);
        }
    }

    /// Suelta todo lo que un aparato tenga apretado.
    pub fn soltar_todo(&mut self, i: usize) {
        let Some(id) = self.aparatos.get(i).map(|a| a.id) else { return };
        for (pagina_de_uso, uso) in self.teclado.apretadas_de(id) {
            if let Some(t) = self.teclado.cambio(id, pagina_de_uso, uso, false) {
                self.repartir_tecla(t);
            }
        }
        if let Some(panel) = &mut self.aparatos[i].estado.panel {
            let mut acciones = Vec::new();
            panel.olvidar(&mut acciones);
            self.acciones(i, acciones);
        }
        let estado = &mut self.aparatos[i].estado;
        estado.pantalla = Pantalla::default();
        estado.rueda = (0, 0);
        estado.modificadores = 0;
        let apretados = estado.botones;
        for codigo in 1..=BOTONES_DE_PUNTERO {
            if apretados & 1 << (codigo - 1) != 0 {
                self.boton(i, codigo, false);
            }
        }
    }
}
