//! La ventana de redes Wi-Fi: las que se ven, las guardadas, el punto de acceso
//! propio y los formularios para conectarse a cada clase de red.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use dibujo::Rect;
use entorno::sesion::{self, Sesion};
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::Instante;
use wifi::Cliente;
use wifi::mando;
use wifi::protocolo::{
    AjustesRed, Clase, Estado, EstacionUnida, Fase, Guardada, Perfil, PuntoAcceso, RedVista, Tarjeta,
};

use crate::base::{App, Escena};
use crate::controles::{
    Campo, Columna, Dialogo, IZQUIERDO, Lista, Raton, alto_boton, alto_forma, ancho_desplazamiento, barra_estado, boton, botonera,
    botonera_en, casilla, encabezados, modal, parte, repartir, repartir_columnas, todo,
};

const CLASES: [&str; 4] = ["abierta", "WEP", "contraseña", "802.1X"];
const BANDAS: [&str; 4] = ["la que elija", "2.4 GHz", "5 GHz", "6 GHz"];
const SI_FIJA: [&str; 2] = ["automática (DHCP)", "fija"];
const PARTES: [&str; 6] = ["botones", "estado", "fallo", "cabecera", "lista", "acciones"];
const COLUMNAS: [Columna; 4] = [("senal", "Señal", 11), ("banda", "Banda", 10), ("seguridad", "Seguridad", 17), ("red", "Red", 0)];
const ATAJOS: [(&str, &str); 3] = [("enter", "conectar"), ("suprimir", "olvidar"), ("b", "buscar")];
const CADA: u64 = 1000;

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    /// Qué botones van y en qué orden; sin escribir, todos.
    botones: Option<Vec<String>>,
    partes: Vec<&'static str>,
    columnas: Vec<Columna>,
    /// La columna por la que se ordena y si va al revés.
    orden: (String, bool),
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        let (orden, atras) = app.orden("");
        Opciones {
            botones: app.opcion("botones").map(|v| v.split(',').map(|b| b.trim().to_string()).collect()),
            partes: app.partes(&PARTES),
            columnas: app.columnas(&COLUMNAS),
            orden: (orden.to_string(), atras),
        }
    }

    /// Los de `lista` que se ven, en su orden.
    fn escoger(&self, lista: Vec<Boton>) -> Vec<Boton> {
        match &self.botones {
            None => lista,
            Some(v) => v.iter().filter_map(|id| lista.iter().find(|b| b.0 == id).copied()).collect(),
        }
    }
}

/// `(nombre, texto, acción)`.
type Boton = (&'static str, &'static str, Accion);

enum Control {
    Texto(Campo),
    /// Se ve con asteriscos mientras no se marque «mostrar».
    Secreto(Campo),
    Opcion(&'static [&'static str], usize),
    Marca(bool),
}

struct Fila {
    id: &'static str,
    etiqueta: &'static str,
    control: Control,
}

#[derive(Clone, Copy, PartialEq)]
enum Para {
    Conectar,
    /// Con el id de la guardada.
    Editar(u32),
    Punto,
    Pais,
    Energia,
}

struct Formulario {
    para: Para,
    titulo: &'static str,
    filas: Vec<Fila>,
    /// Entre las filas visibles; después, los dos botones.
    foco: usize,
    primero: usize,
    error: String,
}

enum Fin {
    Sigue,
    Aceptar,
    Cancelar,
}

fn texto(id: &'static str, etiqueta: &'static str, inicial: &str) -> Fila {
    Fila { id, etiqueta, control: Control::Texto(Campo::nuevo(inicial)) }
}

fn secreto(id: &'static str, etiqueta: &'static str) -> Fila {
    Fila { id, etiqueta, control: Control::Secreto(Campo::nuevo("")) }
}

fn opcion(id: &'static str, etiqueta: &'static str, de: &'static [&'static str], n: usize) -> Fila {
    Fila { id, etiqueta, control: Control::Opcion(de, n.min(de.len().saturating_sub(1))) }
}

fn marca(id: &'static str, etiqueta: &'static str, v: bool) -> Fila {
    Fila { id, etiqueta, control: Control::Marca(v) }
}

struct Zonas {
    etiquetas: Vec<(Rect, Rect)>,
    botones: [Rect; 2],
    caja: Rect,
    error: Rect,
}

impl Formulario {
    fn nuevo(para: Para, titulo: &'static str, filas: Vec<Fila>) -> Formulario {
        Formulario { para, titulo, filas, foco: 0, primero: 0, error: String::new() }
    }

    fn fila(&self, id: &str) -> Option<&Control> {
        self.filas.iter().find(|f| f.id == id).map(|f| &f.control)
    }

    fn valor(&self, id: &str) -> String {
        match self.fila(id) {
            Some(Control::Texto(c) | Control::Secreto(c)) => c.valor(),
            _ => String::new(),
        }
    }

    fn elegido(&self, id: &str) -> usize {
        match self.fila(id) {
            Some(Control::Opcion(_, n)) => *n,
            _ => 0,
        }
    }

    fn marcado(&self, id: &str) -> bool {
        matches!(self.fila(id), Some(Control::Marca(true)))
    }

    /// Las filas que vienen al caso según lo elegido.
    fn visibles(&self) -> Vec<usize> {
        let clase = self.fila("clase").map(|_| self.elegido("clase"));
        let fija = self.fila("ip").is_none() || self.elegido("ip") == 1;
        let abierta = self.marcado("abierta");
        (0..self.filas.len())
            .filter(|&k| match self.filas[k].id {
                "usuario" | "anonima" | "metodo" | "interno" | "certificado" | "raices" | "servidor" | "huella" => {
                    clase == Some(3)
                }
                "clave" => clase != Some(0) && !abierta,
                "mostrar" => clase != Some(0) && !abierta,
                "direccion" | "puerta" => fija,
                _ => true,
            })
            .collect()
    }

    fn zonas(&self, escena: &Escena) -> Zonas {
        let em = escena.em();
        let (alto, boton) = (alto_forma(escena), alto_boton(escena));
        let ancho = (70 * em).min(escena.ancho - em);
        let total = self.visibles().len();
        let caben = ((escena.alto - 4 * alto - 2 * em) / alto).max(1) as usize;
        let n = total.min(caben);
        let caja_alto = n as i32 * alto + 4 * alto;
        let caja = Rect::nuevo((escena.ancho - ancho) / 2, ((escena.alto - caja_alto) / 2).max(0), ancho, caja_alto);
        let x = caja.x + em;
        let izquierda = 24 * em;
        let etiquetas = (0..n)
            .map(|k| {
                let y = caja.y + alto + k as i32 * alto;
                (Rect::nuevo(x, y, izquierda, alto), Rect::nuevo(x + izquierda, y + escena.px(1), ancho - izquierda - 2 * em, boton))
            })
            .collect();
        let y = caja.abajo() - alto - em / 2;
        let error = Rect::nuevo(x, y - alto, ancho - 2 * em, alto);
        let cancelar = Rect::nuevo(caja.derecha() - 13 * em, y, 12 * em, boton);
        let aceptar = Rect::nuevo(cancelar.x - 13 * em, y, 12 * em, boton);
        Zonas { etiquetas, botones: [aceptar, cancelar], caja, error }
    }

    fn dibujar(&mut self, escena: &mut Escena) {
        let z = self.zonas(escena);
        let t = escena.tema;
        let visibles = self.visibles();
        self.foco = self.foco.min(visibles.len() + 1);
        let n = z.etiquetas.len();
        if self.foco < visibles.len() {
            self.primero = self.primero.clamp((self.foco + 1).saturating_sub(n), self.foco);
        }
        self.primero = self.primero.min(visibles.len().saturating_sub(n));
        modal(escena, z.caja);
        let em = escena.em();
        escena.texto(Rect::nuevo(z.caja.x + em, z.caja.y + em / 2, z.caja.ancho - 2 * em, escena.renglon()), self.titulo, t.acento);
        let mostrar = self.marcado("mostrar");
        let foco = self.foco;
        for (k, (etiqueta, r)) in z.etiquetas.iter().enumerate() {
            let pos = self.primero + k;
            let Some(&i) = visibles.get(pos) else { break };
            let enfocado = pos == foco;
            let fila = &mut self.filas[i];
            escena.texto(*etiqueta, fila.etiqueta, if enfocado { t.acento } else { t.texto });
            match &mut fila.control {
                Control::Texto(c) => c.dibujar(escena, *r, enfocado),
                Control::Secreto(c) => {
                    c.oculto = !mostrar;
                    c.dibujar(escena, *r, enfocado);
                }
                Control::Opcion(de, n) => boton(escena, *r, de[*n], enfocado),
                Control::Marca(v) => casilla(escena, Rect::nuevo(r.x, r.y, 6 * em, r.alto), *v, enfocado),
            }
        }
        escena.texto(z.error, self.error.as_str(), t.error);
        boton(escena, z.botones[0], "Aceptar", foco == visibles.len());
        boton(escena, z.botones[1], "Cancelar", foco == visibles.len() + 1);
    }

    fn cambiar(&mut self, i: usize, atras: bool) {
        match &mut self.filas[i].control {
            Control::Opcion(de, n) => {
                let total = de.len().max(1);
                *n = (*n + if atras { total - 1 } else { 1 }) % total;
            }
            Control::Marca(v) => *v = !*v,
            _ => {}
        }
    }

    fn suceso(&mut self, escena: &Escena, s: &Suceso, esc: &Escritorio) -> Fin {
        let visibles = self.visibles();
        let total = visibles.len() + 2;
        match s {
            Suceso::Tecla(t) if t.presionada => {
                if t.codigo == tecla::ESCAPE {
                    return Fin::Cancelar;
                }
                if t.es_entrar() {
                    return if self.foco == visibles.len() + 1 { Fin::Cancelar } else { Fin::Aceptar };
                }
                if t.codigo == tecla::TABULADOR {
                    self.foco = (self.foco + if t.mayus { total - 1 } else { 1 }) % total;
                } else if t.codigo == tecla::ARRIBA {
                    self.foco = (self.foco + total - 1) % total;
                } else if t.codigo == tecla::ABAJO {
                    self.foco = (self.foco + 1) % total;
                } else if let Some(&i) = visibles.get(self.foco) {
                    if let Control::Texto(c) | Control::Secreto(c) = &mut self.filas[i].control {
                        c.tecla(t, esc);
                    } else if t.codigo == tecla::IZQUIERDA {
                        self.cambiar(i, true);
                    } else if t.codigo == tecla::DERECHA || t.caracter == Some(' ') {
                        self.cambiar(i, false);
                    }
                }
            }
            Suceso::Rueda { pasos, .. } => {
                self.foco = (self.foco as i64 - i64::from(*pasos)).clamp(0, total as i64 - 1) as usize;
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return Fin::Sigue };
                let z = self.zonas(escena);
                if m.pulsado(IZQUIERDO) && m.en(z.botones[0]) {
                    return Fin::Aceptar;
                }
                if m.pulsado(IZQUIERDO) && m.en(z.botones[1]) {
                    return Fin::Cancelar;
                }
                for (k, (_, r)) in z.etiquetas.iter().enumerate() {
                    let pos = self.primero + k;
                    let Some(&i) = visibles.get(pos) else { break };
                    if !m.en(*r) {
                        continue;
                    }
                    if m.pulsado(IZQUIERDO) {
                        self.foco = pos;
                        self.cambiar(i, false);
                    }
                    if let Control::Texto(c) | Control::Secreto(c) = &mut self.filas[i].control {
                        c.raton(*r, escena.em(), m);
                    }
                }
            }
            _ => {}
        }
        Fin::Sigue
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Vista {
    Redes,
    Guardadas,
    Punto,
}

#[derive(Clone, Copy)]
enum Accion {
    Encender,
    Buscar,
    Desconectar,
    Oculta,
    Ver(Vista),
    Punto,
    PararPunto,
    Detalles,
    Pais,
    Energia,
    OtraTarjeta,
    Conectar,
    Opciones,
    Editar,
    Olvidar,
    Expulsar,
}

struct Ventana<'a> {
    s: &'a Sesion,
    w: Cliente,
    disco: Archivos,
    tarjetas: Vec<Tarjeta>,
    tarjeta: usize,
    estado: Estado,
    vista: Vista,
    redes: Vec<RedVista>,
    guardadas: Vec<Guardada>,
    estaciones: Vec<EstacionUnida>,
    lista: Lista,
    /// El fallo al preguntar al servicio.
    error: String,
    formulario: Option<Formulario>,
    dialogo: Option<Dialogo>,
    opciones: Opciones,
}

struct Partes {
    arriba: Vec<(Rect, Boton)>,
    cabecera: Rect,
    estado: Rect,
    fallo: Rect,
    lista: Rect,
    abajo: Vec<(Rect, Boton)>,
}

impl Ventana<'_> {
    fn actual(&self) -> Option<&Tarjeta> {
        self.tarjetas.get(self.tarjeta).or_else(|| self.tarjetas.first())
    }

    fn medir(&mut self) {
        self.error.clear();
        match self.w.tarjetas() {
            Ok(t) => self.tarjetas = t,
            Err(f) => return self.error = format!("el servicio de Wi-Fi no contesta: {}", f.texto),
        }
        let Some(t) = self.actual() else {
            self.estado = Estado::default();
            self.redes.clear();
            self.estaciones.clear();
            return;
        };
        let (id, lista) = (t.id, t.lista);
        // Se conserva lo señalado aunque la lista cambie de orden.
        let senalada = self.redes.get(self.lista.elegido).map(|r| (r.ssid.clone(), r.clase));
        if lista {
            match self.w.estado(id) {
                Ok(e) => self.estado = e,
                Err(f) => self.error = f.texto,
            }
            match self.w.redes(id) {
                Ok(r) => self.redes = r,
                Err(f) => self.error = f.texto,
            }
            if self.vista == Vista::Punto {
                self.estaciones = self.w.estaciones(id).unwrap_or_default();
            }
        }
        match self.w.guardadas() {
            Ok(g) => self.guardadas = g,
            Err(f) => self.error = f.texto,
        }
        self.ordenar();
        if self.vista == Vista::Redes
            && let Some(i) = senalada.and_then(|(n, c)| self.redes.iter().position(|r| r.ssid == n && r.clase == c))
        {
            self.lista.elegido = i;
        }
    }

    /// Las redes en el orden pedido; sin pedir ninguno, el del servicio.
    fn ordenar(&mut self) {
        let (por, atras) = (self.opciones.orden.0.as_str(), self.opciones.orden.1);
        match por {
            "red" => self.redes.sort_by(|a, b| a.ssid.cmp(&b.ssid)),
            "senal" => self.redes.sort_by_key(|r| core::cmp::Reverse(r.calidad)),
            "banda" => self.redes.sort_by_key(|r| r.mhz),
            "seguridad" => self.redes.sort_by(|a, b| a.seguridad.cmp(&b.seguridad)),
            _ => return,
        }
        if atras {
            self.redes.reverse();
        }
    }

    fn cuantos(&self) -> usize {
        match self.vista {
            Vista::Redes => self.redes.len(),
            Vista::Guardadas => self.guardadas.len(),
            Vista::Punto => self.estaciones.len(),
        }
    }

    fn partes(&self, escena: &Escena) -> Partes {
        let (em, r) = (escena.em(), escena.renglon());
        let encendida = self.actual().is_some_and(|t| t.encendida);
        let mut arriba: Vec<Boton> = vec![
            ("encender", if encendida { "Apagar" } else { "Encender" }, Accion::Encender),
            ("buscar", "Buscar", Accion::Buscar),
            ("desconectar", "Desconectar", Accion::Desconectar),
            ("oculta", "Red oculta", Accion::Oculta),
            if self.vista == Vista::Guardadas {
                ("guardadas", "Redes a la vista", Accion::Ver(Vista::Redes))
            } else {
                ("guardadas", "Guardadas", Accion::Ver(Vista::Guardadas))
            },
            if self.estado.punto.is_some() {
                ("punto", "Parar punto", Accion::PararPunto)
            } else {
                ("punto", "Punto de acceso", Accion::Punto)
            },
            ("detalles", "Detalles", Accion::Detalles),
            ("pais", "País", Accion::Pais),
            ("energia", "Energía", Accion::Energia),
        ];
        if self.estado.punto.is_some() {
            arriba.push(if self.vista == Vista::Punto {
                ("unidos", "Redes", Accion::Ver(Vista::Redes))
            } else {
                ("unidos", "Quién está unido", Accion::Ver(Vista::Punto))
            });
        }
        if self.tarjetas.len() > 1 {
            arriba.push(("otra_tarjeta", "Otra tarjeta", Accion::OtraTarjeta));
        }
        let abajo: Vec<Boton> = match self.vista {
            Vista::Redes => vec![
                ("conectar", "Conectar", Accion::Conectar),
                ("opciones", "Conectar con opciones", Accion::Opciones),
                ("olvidar", "Olvidar", Accion::Olvidar),
            ],
            Vista::Guardadas => vec![
                ("conectar", "Conectar", Accion::Conectar),
                ("ajustes", "Ajustes", Accion::Editar),
                ("olvidar", "Olvidar", Accion::Olvidar),
            ],
            Vista::Punto => vec![("expulsar", "Expulsar", Accion::Expulsar)],
        };
        let (arriba, abajo) = (self.opciones.escoger(arriba), self.opciones.escoger(abajo));
        let textos = |l: &[Boton]| l.iter().map(|b| b.1).collect::<Vec<_>>();
        let (arriba_t, abajo_t) = (textos(&arriba), textos(&abajo));
        let alto = |p: &str| match p {
            "botones" => botonera(escena, &arriba_t).1 + em / 2,
            "estado" => r,
            "fallo" => 2 * r,
            "cabecera" => r,
            "acciones" => botonera(escena, &abajo_t).1 + em,
            _ => 0,
        };
        let l = repartir(&self.opciones.partes, todo(escena), alto);
        let dentro = |p: &str| {
            let p = parte(&l, p);
            if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, p.alto) }
        };
        let poner = |lista: Vec<Boton>, textos: &[&str], p: &str| {
            let p = parte(&l, p);
            if p.vacio() {
                return Vec::new();
            }
            botonera_en(escena, textos, p.y).0.into_iter().zip(lista).collect()
        };
        let mut lista = dentro("lista");
        lista.alto = (lista.alto - em).max(0);
        Partes {
            arriba: poner(arriba, &arriba_t, "botones"),
            cabecera: dentro("cabecera"),
            estado: dentro("estado"),
            fallo: dentro("fallo"),
            lista,
            abajo: poner(abajo, &abajo_t, "acciones"),
        }
    }

    fn resumen(&self) -> String {
        let Some(t) = self.actual() else { return String::from(mando::SIN_TARJETA) };
        if !t.lista {
            return format!("{}: no está en marcha", t.nombre);
        }
        let e = &self.estado;
        let mut r = format!("{}: {}", t.nombre, mando::fase(e.fase));
        if t.interruptor {
            r.push_str(" (interruptor del equipo)");
        }
        if !e.ssid.is_empty() && e.fase != Fase::Apagada {
            r.push_str(&format!(" · {}", mando::nombre(&e.ssid)));
        }
        if e.fase == Fase::Conectada {
            r.push_str(&format!(" · {}%", e.calidad));
            if e.direccion != [0; 4] {
                r.push_str(&format!(" · {}", mando::texto_ip(&e.direccion)));
            }
            if e.medida {
                r.push_str(" · medida");
            }
        }
        if let Some(p) = &e.punto {
            r.push_str(&format!(" · punto «{}»: {}", mando::nombre(&p.ssid), p.estaciones));
        }
        r
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let p = self.partes(&escena);
        let em = escena.em();
        for (r, b) in p.arriba.iter().chain(&p.abajo) {
            boton(&mut escena, *r, b.1, false);
        }
        barra_estado(&mut escena, p.estado, self.resumen(), Some(t.acento));
        let fallo = if !self.error.is_empty() {
            self.error.clone()
        } else {
            match self.actual() {
                Some(x) if !x.lista => mando::explicar(&x.fallo),
                _ => mando::explicar(&self.estado.fallo),
            }
        };
        for (n, renglon) in fallo.lines().take(if p.fallo.vacio() { 0 } else { 2 }).enumerate() {
            let y = p.fallo.y + n as i32 * escena.renglon();
            escena.texto(Rect::nuevo(p.fallo.x, y, p.fallo.ancho, escena.renglon()), renglon, t.error);
        }
        let columnas = &self.opciones.columnas;
        match self.vista {
            Vista::Redes => encabezados(&mut escena, p.cabecera, columnas),
            Vista::Guardadas => encabezados(&mut escena, p.cabecera, &[("", "Red guardada", 0)]),
            Vista::Punto => encabezados(&mut escena, p.cabecera, &[("", "Unidos al punto de acceso", 0)]),
        }
        self.lista.ajustar(self.cuantos(), Lista::visibles(p.lista, escena.alto_fila()));
        let (vista, redes, guardadas, estaciones) = (self.vista, &self.redes, &self.guardadas, &self.estaciones);
        let total = match vista {
            Vista::Redes => redes.len(),
            Vista::Guardadas => guardadas.len(),
            Vista::Punto => estaciones.len(),
        };
        self.lista.dibujar(&mut escena, p.lista, total, |escena, i, r| match vista {
            Vista::Redes => {
                let Some(x) = redes.get(i) else { return };
                let llenas = mando::barras(x.calidad);
                let marca = if x.conectada { "● " } else if x.guardada != 0 { "+ " } else { "" };
                let nombre = if x.ssid.is_empty() { String::from("(oculta)") } else { mando::nombre(&x.ssid) };
                let texto = escena.tema.texto;
                for (id, c) in repartir_columnas(r, em, columnas) {
                    match id {
                        "senal" => {
                            for k in 0..4u32 {
                                let alto = c.alto * (k as i32 + 2) / 7;
                                let barra = Rect::nuevo(c.x + k as i32 * em, c.abajo() - alto - escena.e, em - 2 * escena.e, alto);
                                escena.fondo(barra, if k < llenas { t.acento } else { t.tenue });
                            }
                            escena.texto(Rect::nuevo(c.x + 4 * em + em / 2, c.y, c.ancho - 4 * em - em / 2, c.alto), format!("{}%", x.calidad), texto);
                        }
                        "banda" => escena.texto(c, mando::banda(x.mhz), texto),
                        "seguridad" => escena.texto(c, x.seguridad.as_str(), texto),
                        _ => escena.texto(c, format!("{}{}", marca, nombre), if x.conectada { t.acento } else { texto }),
                    }
                }
            }
            Vista::Guardadas => {
                let Some(g) = guardadas.get(i) else { return };
                let sola = if g.perfil.automatica { "se conecta sola" } else { "a mano" };
                let mut texto = format!("{} · {} · prioridad {} · {}", mando::nombre(&g.perfil.ssid), mando::clase(g.perfil.clase), g.perfil.prioridad, sola);
                if !g.fallo.is_empty() {
                    texto.push_str(" · falló la última vez");
                }
                escena.texto(r, texto, escena.tema.texto);
            }
            Vista::Punto => {
                let Some(x) = estaciones.get(i) else { return };
                escena.texto(r, format!("{} · {} dBm · {} s · {} KiB", mando::texto_mac(&x.mac), x.senal, x.desde_s, (x.bytes_rx.saturating_add(x.bytes_tx)) / 1024), escena.tema.texto);
            }
        });
        if total == 0 && !p.lista.vacio() {
            let nada = match vista {
                Vista::Redes if self.tarjetas.is_empty() => mando::SIN_TARJETA,
                Vista::Redes => "No se ve ninguna red.",
                Vista::Guardadas => "No hay redes guardadas.",
                Vista::Punto => "No hay nadie unido.",
            };
            escena.texto(Rect::nuevo(p.lista.x, p.lista.y, p.lista.ancho, escena.renglon()), nada, t.tenue);
        }
        if let Some(f) = &mut self.formulario {
            f.dibujar(&mut escena);
        }
        if let Some(d) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }

    fn fallo(&mut self, titulo: &str, texto: &str) {
        self.dialogo = Some(Dialogo::error(titulo, mando::explicar(texto)));
    }

    fn mac_aleatoria(&self) -> bool {
        self.s.configuracion.leer("wifi.mac_aleatoria").is_ok_and(|v| v == "si")
    }

    /// El formulario para entrar a una red: la señalada, la guardada o una que se
    /// escribe.
    fn formulario_conectar(&mut self, red: Option<(Vec<u8>, Clase)>) {
        let guardada = red.as_ref().and_then(|(n, c)| self.guardadas.iter().find(|g| g.perfil.ssid == *n && g.perfil.clase == *c));
        let p = match guardada {
            Some(g) => g.perfil.clone(),
            None => {
                let (ssid, clase) = red.clone().unwrap_or((Vec::new(), Clase::Personal));
                Perfil { ssid, clase, automatica: true, oculta: red.is_none(), mac_propia: self.mac_aleatoria(), ..Perfil::default() }
            }
        };
        let e = &p.empresa;
        let huella: String = e.huella.iter().map(|b| format!("{:02x}", b)).collect();
        let filas = vec![
            texto("nombre", "Nombre de la red", &String::from_utf8_lossy(&p.ssid)),
            marca("oculta", "No dice su nombre", p.oculta),
            opcion("clase", "Seguridad", &CLASES, p.clase as usize),
            texto("usuario", "Usuario", &e.usuario),
            secreto("clave", "Contraseña"),
            marca("mostrar", "Mostrar contraseña", false),
            texto("anonima", "Identidad anónima", &e.anonima),
            opcion("metodo", "Método", &mando::METODOS, e.metodo as usize),
            opcion("interno", "Dentro del túnel", &mando::INTERNOS, e.interno as usize),
            texto("certificado", "Certificado propio (ruta)", ""),
            texto("raices", "Certificado raíz (ruta)", ""),
            texto("servidor", "Nombre del servidor", &e.servidor),
            texto("huella", "Huella SHA-256", &huella),
            marca("automatica", "Conectarse sola", p.automatica),
            marca("mac", "Dirección MAC aleatoria", p.mac_propia),
            marca("guardar", "Guardar la red", true),
        ];
        self.formulario = Some(Formulario::nuevo(Para::Conectar, "Conectarse (lo vacío conserva lo guardado)", filas));
    }

    fn formulario_editar(&mut self, i: usize) {
        let Some(g) = self.guardadas.get(i) else { return };
        let (id, p) = (g.id, g.perfil.clone());
        let a = match self.w.ajustes(id) {
            Ok(a) => a,
            Err(f) => return self.fallo("No se pudieron leer sus ajustes", &f.texto),
        };
        let o_vacio = |ip: &[u8; 4]| if *ip == [0; 4] { String::new() } else { mando::texto_ip(ip) };
        let direccion = if a.fija { format!("{}/{}", mando::texto_ip(&a.direccion), a.prefijo) } else { String::new() };
        let dns: Vec<String> = a.dns.iter().map(mando::texto_ip).collect();
        let mut filas = vec![
            marca("automatica", "Conectarse sola", p.automatica),
            texto("prioridad", "Prioridad (mayor primero)", &p.prioridad.to_string()),
            marca("mac", "Dirección MAC aleatoria", p.mac_propia),
            marca("medida", "Red de datos medidos", a.medida),
            opcion("ip", "Dirección IP", &SI_FIJA, usize::from(a.fija)),
            texto("direccion", "Dirección/bits", &direccion),
            texto("puerta", "Puerta de enlace", &o_vacio(&a.puerta)),
            texto("dns", "DNS (vacío: los de la red)", &dns.join(" ")),
        ];
        if p.clase != Clase::Abierta {
            filas.push(secreto("clave", "Contraseña nueva"));
            filas.push(marca("mostrar", "Mostrar contraseña", false));
        }
        self.formulario = Some(Formulario::nuevo(Para::Editar(id), "Ajustes de la red", filas));
    }

    fn formulario_punto(&mut self) {
        let filas = vec![
            texto("nombre", "Nombre de la red", ""),
            marca("abierta", "Sin contraseña", false),
            secreto("clave", "Contraseña (8 o más)"),
            marca("mostrar", "Mostrar contraseña", false),
            opcion("seguridad", "Seguridad", &mando::SEGURIDADES_PUNTO, 0),
            opcion("banda", "Banda", &BANDAS, 0),
            texto("canal", "Canal en MHz (vacío: solo)", ""),
            marca("oculta", "No decir el nombre", false),
            marca("aislar", "Aislar a los unidos", false),
        ];
        self.formulario = Some(Formulario::nuevo(Para::Punto, "Punto de acceso propio", filas));
    }

    fn leer_archivo(&self, ruta: &str) -> Result<Vec<u8>, String> {
        let ruta = ruta.trim();
        if ruta.is_empty() {
            return Ok(Vec::new());
        }
        if !ruta.starts_with('/') {
            return Err(format!("la ruta «{}» tiene que empezar en /", ruta));
        }
        self.disco.leer_todo(ruta).map_err(|f| format!("{}: {}", ruta, f))
    }

    fn aceptar(&mut self, f: &Formulario) -> Result<(), String> {
        let id = self.actual().map(|t| t.id).ok_or_else(|| String::from(mando::SIN_TARJETA))?;
        match f.para {
            Para::Conectar => {
                let clase = Clase::de(f.elegido("clase") as u32).map_err(|_| String::from("esa seguridad no existe"))?;
                let ssid = f.valor("nombre").into_bytes();
                if ssid.is_empty() {
                    return Err(String::from("falta el nombre de la red"));
                }
                let antes = self.guardadas.iter().find(|g| g.perfil.ssid == ssid && g.perfil.clase == clase);
                let mut p = antes.map(|g| g.perfil.clone()).unwrap_or_default();
                p.ssid = ssid;
                p.clase = clase;
                p.oculta = f.marcado("oculta");
                p.automatica = f.marcado("automatica");
                p.mac_propia = f.marcado("mac");
                if clase != Clase::Abierta {
                    p.contrasena = f.valor("clave").into_bytes();
                }
                if clase == Clase::Empresa {
                    let e = &mut p.empresa;
                    e.usuario = f.valor("usuario");
                    e.anonima = f.valor("anonima");
                    e.metodo = f.elegido("metodo") as u32;
                    e.interno = f.elegido("interno") as u32;
                    e.servidor = f.valor("servidor").trim().to_string();
                    let huella = f.valor("huella");
                    e.huella = if huella.trim().is_empty() {
                        Vec::new()
                    } else {
                        mando::leer_huella(&huella).ok_or_else(|| String::from("la huella son 64 cifras hexadecimales"))?
                    };
                    e.certificado = self.leer_archivo(&f.valor("certificado"))?;
                    e.raices = self.leer_archivo(&f.valor("raices"))?;
                }
                let hecho = self.w.conectar(id, &p, f.marcado("guardar"));
                nv_borrar(&mut p);
                hecho.map_err(|x| x.texto)
            }
            Para::Editar(red) => {
                let g = self.guardadas.iter().find(|g| g.id == red).ok_or_else(|| String::from("esa red ya no está guardada"))?;
                let mut a = AjustesRed { medida: f.marcado("medida"), ..AjustesRed::default() };
                a.dns = mando::leer_ips(&f.valor("dns")).ok_or_else(|| String::from("los DNS son direcciones como 1.1.1.1"))?;
                if f.elegido("ip") == 1 {
                    let (ip, bits) = mando::leer_con_prefijo(&f.valor("direccion")).ok_or_else(|| String::from("la dirección va como 192.168.1.5/24"))?;
                    (a.fija, a.direccion, a.prefijo) = (true, ip, bits);
                    let puerta = f.valor("puerta");
                    if !puerta.trim().is_empty() {
                        a.puerta = mando::leer_ip(&puerta).ok_or_else(|| String::from("la puerta de enlace no es una dirección"))?;
                    }
                }
                a.revisar()?;
                let prioridad: i32 = f.valor("prioridad").trim().parse().map_err(|_| String::from("la prioridad es un número"))?;
                let mut p = g.perfil.clone();
                p.prioridad = prioridad;
                p.automatica = f.marcado("automatica");
                p.mac_propia = f.marcado("mac");
                p.contrasena = f.valor("clave").into_bytes();
                let hecho = self.w.guardar(&p);
                nv_borrar(&mut p);
                hecho.map_err(|x| x.texto)?;
                self.w.fijar_ajustes(red, &a).map_err(|x| x.texto)
            }
            Para::Punto => {
                let abierta = f.marcado("abierta");
                let canal = f.valor("canal");
                let mhz = if canal.trim().is_empty() {
                    0
                } else {
                    canal.trim().parse().map_err(|_| String::from("el canal se dice en MHz, como 2437"))?
                };
                let mut p = PuntoAcceso {
                    ssid: f.valor("nombre").into_bytes(),
                    contrasena: if abierta { Vec::new() } else { f.valor("clave").into_bytes() },
                    seguridad: f.elegido("seguridad") as u32,
                    oculta: f.marcado("oculta"),
                    mhz,
                    ancho: 0,
                    banda: [0, 2, 5, 6][f.elegido("banda").min(3)],
                    aislar: f.marcado("aislar"),
                };
                if p.ssid.is_empty() {
                    return Err(String::from("falta el nombre de la red"));
                }
                if !abierta && p.contrasena.is_empty() {
                    return Err(String::from("falta la contraseña, o marque «Sin contraseña»"));
                }
                let hecho = self.w.punto(id, &p);
                entorno::llamar::borrar(&mut p.contrasena);
                hecho.map_err(|x| x.texto)
            }
            Para::Pais => self.w.pais(f.valor("pais").trim()).map_err(|x| x.texto),
            Para::Energia => {
                self.w.ahorro(f.elegido("ahorro") as u32).map_err(|x| x.texto)?;
                self.w.despertar(u32::from(f.marcado("despertar"))).map_err(|x| x.texto)
            }
        }
    }

    fn hacer(&mut self, a: Accion) {
        let id = self.actual().filter(|t| t.lista).map(|t| t.id);
        let i = self.lista.elegido;
        match a {
            Accion::Ver(v) => {
                self.vista = v;
                self.lista = Lista::default();
            }
            Accion::OtraTarjeta => self.tarjeta = (self.tarjeta + 1) % self.tarjetas.len().max(1),
            Accion::Editar => return self.formulario_editar(i),
            Accion::Pais => {
                let pais = self.actual().map(|t| t.pais.clone()).unwrap_or_default();
                let filas = vec![texto("pais", "Dos letras (vacío: deducir)", &pais)];
                self.formulario = Some(Formulario::nuevo(Para::Pais, "País", filas));
            }
            Accion::Energia => {
                let (ahorro, despertar) = match self.w.preferencias() {
                    Ok(p) => p,
                    Err(f) => return self.fallo("No se pudo leer lo que está puesto", &f.texto),
                };
                let filas = vec![
                    opcion("ahorro", "Ahorro de energía", &mando::AHORROS, ahorro as usize),
                    marca("despertar", "Despertar el equipo por la red", despertar != 0),
                ];
                self.formulario = Some(Formulario::nuevo(Para::Energia, "Energía de la radio", filas));
            }
            Accion::Olvidar => {
                let ids: Vec<u32> = match self.vista {
                    Vista::Redes => self.redes.get(i).map(|r| r.guardada).filter(|g| *g != 0).into_iter().collect(),
                    Vista::Guardadas => self.guardadas.get(i).map(|g| g.id).into_iter().collect(),
                    Vista::Punto => Vec::new(),
                };
                for x in ids {
                    if let Err(f) = self.w.olvidar(x) {
                        self.fallo("No se pudo olvidar", &f.texto);
                    }
                }
            }
            _ => {
                let Some(id) = id else {
                    let porque = match self.actual() {
                        Some(t) => t.fallo.clone(),
                        None => String::from(mando::SIN_TARJETA),
                    };
                    return self.fallo("No se puede", &porque);
                };
                let hecho = match a {
                    Accion::Encender => {
                        let si = self.actual().is_some_and(|t| !t.encendida);
                        self.w.encender(id, si)
                    }
                    Accion::Buscar => self.w.buscar(id),
                    Accion::Desconectar => self.w.desconectar(id),
                    Accion::Oculta => return self.formulario_conectar(None),
                    Accion::Punto => {
                        if self.actual().is_some_and(|t| !t.punto_acceso) {
                            return self.fallo("Punto de acceso", "esta tarjeta no puede ser punto de acceso");
                        }
                        return self.formulario_punto();
                    }
                    Accion::PararPunto => {
                        self.vista = Vista::Redes;
                        self.w.quitar_punto(id)
                    }
                    Accion::Detalles => {
                        let mut texto = mando::detalles(&self.estado).join("\n");
                        match self.w.detalle(id) {
                            Ok(d) => {
                                texto.push_str("\n\n");
                                texto.push_str(&d);
                            }
                            Err(f) => texto.push_str(&format!("\n\n{}", f.texto)),
                        }
                        self.dialogo = Some(Dialogo::error("Detalles", texto));
                        return;
                    }
                    Accion::Opciones => {
                        let red = self.redes.get(i).map(|r| (r.ssid.clone(), r.clase));
                        return self.formulario_conectar(red);
                    }
                    Accion::Conectar if self.vista == Vista::Guardadas => {
                        let Some(g) = self.guardadas.get(i) else { return };
                        self.w.conectar_guardada(id, g.id)
                    }
                    Accion::Conectar => {
                        let Some(r) = self.redes.get(i) else { return };
                        let (ssid, clase, guardada) = (r.ssid.clone(), r.clase, r.guardada);
                        if guardada != 0 {
                            self.w.conectar_guardada(id, guardada)
                        } else if clase == Clase::Abierta && !ssid.is_empty() {
                            let p = Perfil { ssid, clase, automatica: true, mac_propia: self.mac_aleatoria(), ..Perfil::default() };
                            self.w.conectar(id, &p, true)
                        } else {
                            return self.formulario_conectar(Some((ssid, clase)));
                        }
                    }
                    Accion::Expulsar => {
                        let Some(x) = self.estaciones.get(i) else { return };
                        self.w.expulsar(id, &x.mac)
                    }
                    _ => return,
                };
                if let Err(f) = hecho {
                    self.fallo("No se pudo", &f.texto);
                }
            }
        }
        self.medir();
    }

    fn pedida(&mut self, nombre: &str) {
        // Un atajo o un clic piden cualquiera de la vista, esté o no su botón.
        let accion_de = |v: Vista, punto: bool| match nombre {
            "conectar" if v != Vista::Punto => Some(Accion::Conectar),
            "olvidar" if v != Vista::Punto => Some(Accion::Olvidar),
            "opciones" if v == Vista::Redes => Some(Accion::Opciones),
            "ajustes" if v == Vista::Guardadas => Some(Accion::Editar),
            "expulsar" if v == Vista::Punto => Some(Accion::Expulsar),
            "encender" => Some(Accion::Encender),
            "buscar" => Some(Accion::Buscar),
            "desconectar" => Some(Accion::Desconectar),
            "oculta" => Some(Accion::Oculta),
            "guardadas" => Some(Accion::Ver(if v == Vista::Guardadas { Vista::Redes } else { Vista::Guardadas })),
            "punto" => Some(if punto { Accion::PararPunto } else { Accion::Punto }),
            "unidos" if punto => Some(Accion::Ver(if v == Vista::Punto { Vista::Redes } else { Vista::Punto })),
            "detalles" => Some(Accion::Detalles),
            "pais" => Some(Accion::Pais),
            "energia" => Some(Accion::Energia),
            "otra_tarjeta" => Some(Accion::OtraTarjeta),
            _ => None,
        };
        if let Some(a) = accion_de(self.vista, self.estado.punto.is_some()) {
            self.hacer(a);
        }
    }

    fn suceso(&mut self, x: &Suceso, app: &App) {
        if *x == Suceso::Tema {
            self.opciones = Opciones::de(app);
            return self.ordenar();
        }
        let escena = app.escena();
        if let Some(d) = &mut self.dialogo {
            if d.suceso(&escena, x, &app.esc).is_some() {
                self.dialogo = None;
            }
            return;
        }
        if let Some(mut f) = self.formulario.take() {
            match f.suceso(&escena, x, &app.esc) {
                Fin::Sigue => self.formulario = Some(f),
                Fin::Cancelar => {}
                Fin::Aceptar => match self.aceptar(&f) {
                    Ok(()) => self.medir(),
                    Err(t) => {
                        // Se queda abierto con lo escrito.
                        f.error = mando::explicar(&t).lines().next().unwrap_or_default().to_string();
                        self.formulario = Some(f);
                    }
                },
            }
            return;
        }
        let p = self.partes(&escena);
        let renglon = escena.alto_fila();
        let visibles = Lista::visibles(p.lista, renglon);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &ATAJOS) {
                    self.pedida(&a);
                } else {
                    self.lista.tecla(t, self.cuantos(), visibles);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.cuantos(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(b) = p.arriba.iter().chain(&p.abajo).find(|b| m.en(b.0))
                {
                    return self.hacer((b.1).2);
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(p.lista, renglon, barra, self.cuantos(), m) {
                    self.pedida(&app.clic(&c, ["", "conectar", "", ""]));
                }
            }
            _ => {}
        }
    }
}

/// Borra de la memoria los secretos de un perfil ya mandado.
fn nv_borrar(p: &mut Perfil) {
    entorno::llamar::borrar(&mut p.contrasena);
    entorno::llamar::borrar(&mut p.empresa.certificado);
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Wi-Fi", 720, 560)?;
    let canal = s.sistema.canal(sesion::WIFI).map_err(|f| format!("el servicio de Wi-Fi no se alcanza: {}", f))?;
    let disco = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let mut x = Ventana {
        s,
        w: Cliente::nuevo(canal),
        disco: Archivos::nuevo(nv::Canal::desde_manija(disco)),
        tarjetas: Vec::new(),
        tarjeta: 0,
        estado: Estado::default(),
        vista: Vista::Redes,
        redes: Vec::new(),
        guardadas: Vec::new(),
        estaciones: Vec::new(),
        lista: Lista::default(),
        error: String::new(),
        formulario: None,
        dialogo: None,
        opciones: Opciones::de(&app),
    };
    x.medir();
    // Se empieza buscando; si la tarjeta no puede, lo dirá el estado.
    if let Some(t) = x.actual().filter(|t| t.lista && t.encendida) {
        let _ = x.w.buscar(t.id);
    }
    let mut proxima = Instante::ahora().mas(app.cada(CADA));
    loop {
        if proxima.vencido() {
            x.medir();
            proxima = Instante::ahora().mas(app.cada(CADA));
        }
        x.dibujar(&mut app);
        let sucesos = app.esperar(proxima.plazo()).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &app);
        }
    }
}
