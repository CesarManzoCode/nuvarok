//! Las pantallas: qué monitores y gráficas hay y cómo va cada uno. Lo que se elige
//! se escribe en la configuración con «Aplicar»; el escritorio la obedece.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use entorno::pantallas::{
    CLAVE_DEDICADA, CLAVE_GRAFICA, CLAVE_MONITORES, CLAVE_PRINCIPAL, Equipo, Lugar, ModoVisto, Preferencia, escribir, grafica, leer,
    monitor, nombre_de_lado, nombra,
};
use entorno::sesion::Sesion;
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::{Duracion, Instante};

use crate::base::{App, Escena};
use crate::controles::{
    Botones, Clic, DERECHO, Dialogo, IZQUIERDO, Lista, Raton, ancho_desplazamiento, barra_estado, parte, repartir, todo,
};

const CLAVE_BRILLO: &str = "pantalla.brillo";
/// Las claves que esta ventana escribe, en el orden de `Pantallas::valores`.
const CLAVES: [&str; 5] = [CLAVE_MONITORES, CLAVE_PRINCIPAL, CLAVE_GRAFICA, CLAVE_DEDICADA, CLAVE_BRILLO];
const LADOS: [Lugar; 5] = [Lugar::Automatico, Lugar::Derecha, Lugar::Izquierda, Lugar::Arriba, Lugar::Abajo];
const BOTONES: [(&str, &str); 3] = [("aplicar", "Aplicar"), ("descartar", "Descartar"), ("actualizar", "Actualizar")];
const PARTES: [&str; 4] = ["botones", "monitores", "filas", "estado"];

/// Lo que se puede cambiar: de un monitor y, desde `BRILLO`, de todo el equipo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fila {
    Principal,
    Encendido,
    Modo,
    Lugar,
    Escala,
    Giro,
    Bits,
    Hdr,
    Variable,
    Brillo,
    Grafica,
    Dedicada,
}

const FILAS: [(Fila, &str); 12] = [
    (Fila::Principal, "Es el principal"),
    (Fila::Encendido, "Encendido"),
    (Fila::Modo, "Resolución"),
    (Fila::Lugar, "Dónde está"),
    (Fila::Escala, "Escala"),
    (Fila::Giro, "Giro"),
    (Fila::Bits, "Bits por color"),
    (Fila::Hdr, "HDR"),
    (Fila::Variable, "Frecuencia variable"),
    (Fila::Brillo, "Brillo de todas"),
    (Fila::Grafica, "Gráfica principal"),
    (Fila::Dedicada, "Gráficas sin usar"),
];

/// El que sigue (`paso` = 1) o el anterior (-1) a `actual` en una lista, dando la vuelta.
fn girar<T: Clone + PartialEq>(lista: &[T], actual: &T, paso: i32) -> Option<T> {
    let n = lista.len() as i32;
    if n == 0 {
        return None;
    }
    let i = lista.iter().position(|x| x == actual).map_or(0, |i| (i as i32 + paso).rem_euclid(n));
    lista.get(i as usize).cloned()
}

fn si_o_no(v: bool) -> String {
    String::from(if v { "sí" } else { "no" })
}

fn modo_dicho(m: ModoVisto) -> String {
    format!("{}×{} a {} Hz", m.0, m.1, (m.2 + 500) / 1000)
}

struct Pantallas {
    equipo: Equipo,
    /// Lo que se ve en la ventana, y cómo está en la configuración.
    valores: Valores,
    puestos: [String; 5],
    monitores: Lista,
    filas: Lista,
    /// Las flechas mueven la lista de monitores.
    en_monitores: bool,
    error: String,
    dialogo: Option<Dialogo>,
    botones: Botones,
    partes: Vec<&'static str>,
}

#[derive(Default)]
struct Valores {
    preferencias: Vec<Preferencia>,
    principal: String,
    grafica: String,
    dedicada: String,
    brillo: i64,
}

impl Valores {
    fn textos(&self) -> [String; 5] {
        // Lo que es de fábrica no se escribe.
        let suyas: Vec<Preferencia> =
            self.preferencias.iter().filter(|p| **p != Preferencia::nueva(&p.nombre)).cloned().collect();
        [escribir(&suyas), self.principal.clone(), self.grafica.clone(), self.dedicada.clone(), self.brillo.to_string()]
    }
}

struct Zonas {
    monitores: Rect,
    filas: Rect,
    botones: Rect,
    error: Rect,
}

fn zonas(escena: &Escena, p: &Pantallas) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let cuantos = p.equipo.monitores.len().clamp(1, 5) as i32;
    let alto = |x: &str| match x {
        "botones" => p.botones.alto(escena),
        "monitores" => cuantos * escena.alto_fila() + em,
        "estado" => r + em / 2,
        _ => 0,
    };
    let l = repartir(&p.partes, todo(escena), alto);
    let dentro = |x: &str, aire: i32| {
        let x = parte(&l, x);
        if x.vacio() { x } else { Rect::nuevo(em / 2, x.y, escena.ancho - em, (x.alto - aire).max(0)) }
    };
    Zonas {
        botones: parte(&l, "botones"),
        monitores: dentro("monitores", em),
        filas: dentro("filas", em / 2),
        error: dentro("estado", em / 2),
    }
}

impl Pantallas {
    fn nueva(s: &Sesion) -> Pantallas {
        let mut p = Pantallas {
            equipo: Equipo::default(),
            valores: Valores::default(),
            puestos: Default::default(),
            monitores: Lista::default(),
            filas: Lista::default(),
            en_monitores: true,
            error: String::new(),
            dialogo: None,
            botones: Botones::default(),
            partes: Vec::new(),
        };
        p.mirar(s);
        p.recordar(s);
        p
    }

    /// Vuelve a preguntar qué hay conectado.
    fn mirar(&mut self, s: &Sesion) {
        match s.sistema.pantallas() {
            Ok(mut e) => {
                e.monitores.retain(|m| m.es & (monitor::CONECTADO | monitor::ENCENDIDO) != 0);
                self.equipo = e;
                self.error.clear();
            }
            Err(f) => self.error = format!("{}", f),
        }
    }

    /// Los valores que tiene la configuración.
    fn recordar(&mut self, s: &Sesion) {
        for (puesto, clave) in self.puestos.iter_mut().zip(CLAVES) {
            match s.configuracion.leer(clave) {
                Ok(v) => *puesto = v,
                Err(f) => self.error = format!("{}: {}", clave, f),
            }
        }
        let [lista, principal, grafica, dedicada, brillo] = &self.puestos;
        self.valores = Valores {
            preferencias: leer(lista).unwrap_or_default(),
            principal: principal.clone(),
            grafica: grafica.clone(),
            dedicada: dedicada.clone(),
            brillo: brillo.parse().unwrap_or(100),
        };
    }

    fn aplicar(&mut self, s: &Sesion) {
        let nuevos = self.valores.textos();
        for ((clave, nuevo), puesto) in CLAVES.iter().zip(&nuevos).zip(&self.puestos) {
            if nuevo == puesto {
                continue;
            }
            if let Err(f) = s.configuracion.fijar(clave, nuevo, Some(&s.ancla)) {
                self.dialogo = Some(Dialogo::error("No se pudo aplicar", format!("{}: {}", clave, f)));
                break;
            }
        }
        self.recordar(s);
    }

    /// Lo que se dijo del monitor elegido; si nada, se empieza de fábrica.
    fn preferencia(&mut self) -> Option<&mut Preferencia> {
        let m = self.equipo.monitores.get(self.monitores.elegido)?;
        let i = match self.valores.preferencias.iter().position(|p| p.es_de(&m.aparato, &m.nombre)) {
            Some(i) => i,
            None => {
                self.valores.preferencias.push(Preferencia::nueva(&self.equipo.nombre_para_configurar(m)));
                self.valores.preferencias.len() - 1
            }
        };
        self.valores.preferencias.get_mut(i)
    }

    fn cambiar(&mut self, fila: Fila, paso: i32) {
        let Some(m) = self.equipo.monitores.get(self.monitores.elegido) else { return };
        let nombre = self.equipo.nombre_para_configurar(m);
        let modos: Vec<_> = core::iter::once(None).chain(m.modos.iter().map(|m| Some((m.0, m.1, (m.2 + 500) / 1000)))).collect();
        match fila {
            Fila::Principal => {
                let ya = nombra(&self.valores.principal, &m.aparato, &m.nombre);
                self.valores.principal = if ya { String::from("automatico") } else { nombre };
            }
            Fila::Brillo => self.valores.brillo = (self.valores.brillo + i64::from(paso) * 5).clamp(10, 100),
            Fila::Grafica => {
                let nombres: Vec<String> =
                    core::iter::once(String::from("automatica")).chain(self.equipo.graficas.iter().map(|g| g.aparato.clone())).collect();
                self.valores.grafica = girar(&nombres, &self.valores.grafica, paso).unwrap_or_default();
            }
            Fila::Dedicada => {
                self.valores.dedicada = String::from(if self.valores.dedicada == "apagada" { "encendida" } else { "apagada" });
            }
            _ => {
                let Some(p) = self.preferencia() else { return };
                match fila {
                    Fila::Encendido => p.apagado = !p.apagado,
                    Fila::Modo => p.modo = girar(&modos, &p.modo, paso).flatten(),
                    Fila::Lugar => p.lugar = girar(&LADOS, &p.lugar, paso).unwrap_or_default(),
                    Fila::Escala => p.escala = (p.escala as i32 + paso * 25).clamp(50, 400) as u32,
                    Fila::Giro => p.giro = girar(&[0, 90, 180, 270], &p.giro, paso).unwrap_or(0),
                    Fila::Bits => p.bits = girar(&[0, 8, 10, 12], &p.bits, paso).unwrap_or(0),
                    Fila::Hdr => p.hdr = !p.hdr,
                    Fila::Variable => p.variable = !p.variable,
                    _ => {}
                }
            }
        }
    }

    fn valor(&self, fila: Fila) -> String {
        let Some(m) = self.equipo.monitores.get(self.monitores.elegido) else { return String::new() };
        let p = self.valores.preferencias.iter().find(|p| p.es_de(&m.aparato, &m.nombre));
        let fabrica = Preferencia::nueva(&m.nombre);
        let p = p.unwrap_or(&fabrica);
        match fila {
            Fila::Principal => {
                let elegido = nombra(&self.valores.principal, &m.aparato, &m.nombre);
                match (elegido, self.valores.principal == "automatico" && m.es & monitor::PRINCIPAL != 0) {
                    (true, _) => String::from("sí"),
                    (false, true) => String::from("sí, por ser el que ya mostraba imagen"),
                    _ => String::from("no"),
                }
            }
            Fila::Encendido => si_o_no(!p.apagado),
            Fila::Modo => match p.modo {
                Some((ancho, alto, ritmo)) => modo_dicho((ancho, alto, ritmo * 1000)),
                None => String::from("la que prefiera el monitor"),
            },
            Fila::Lugar => match p.lugar {
                Lugar::En(x, y) => format!("en {}, {}", x, y),
                Lugar::Automatico => String::from("a la derecha del último"),
                lado => String::from(nombre_de_lado(lado)),
            },
            Fila::Escala => format!("{} %", p.escala),
            Fila::Giro => format!("{}°", p.giro),
            Fila::Bits => if p.bits == 0 { String::from("los que convenga") } else { p.bits.to_string() },
            Fila::Hdr => si_o_no(p.hdr),
            Fila::Variable => si_o_no(p.variable),
            Fila::Brillo => format!("{} %", self.valores.brillo),
            Fila::Grafica => match self.equipo.graficas.iter().find(|g| g.aparato == self.valores.grafica) {
                Some(g) => format!("{} ({})", g.nombre, g.aparato),
                None => self.valores.grafica.clone(),
            },
            Fila::Dedicada => String::from(if self.valores.dedicada == "apagada" { "con el consumo al mínimo" } else { "encendidas" }),
        }
    }

    fn opciones(&mut self, app: &App) {
        (self.botones, self.partes) = (Botones::nuevos(app, &BOTONES, &[]), app.partes(&PARTES));
    }

    fn pulsar(&mut self, accion: &str, s: &Sesion) {
        match accion {
            "aplicar" => self.aplicar(s),
            "descartar" => self.recordar(s),
            "actualizar" => self.mirar(s),
            _ => {}
        }
    }

    fn suceso(&mut self, x: &Suceso, app: &App, s: &Sesion) {
        if *x == Suceso::Tema {
            return self.opciones(app);
        }
        let escena = app.escena();
        if let Some(d) = &mut self.dialogo {
            if d.suceso(&escena, x, &app.esc).is_some() {
                self.dialogo = None;
            }
            return;
        }
        let n = self.equipo.monitores.len();
        let z = zonas(&escena, self);
        let r = escena.alto_fila();
        let (vm, vf) = (Lista::visibles(z.monitores, r), Lista::visibles(z.filas, r));
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    return self.pulsar(&a, s);
                }
                let en_lista = if self.en_monitores { self.monitores.tecla(t, n, vm) } else { self.filas.tecla(t, FILAS.len(), vf) };
                if en_lista {
                    return;
                }
                let fila = FILAS.get(self.filas.elegido).map(|f| f.0).filter(|_| !self.en_monitores);
                match (t.codigo, fila) {
                    (tecla::TABULADOR, _) => self.en_monitores = !self.en_monitores,
                    (tecla::DERECHA, Some(f)) => self.cambiar(f, 1),
                    (tecla::IZQUIERDA, Some(f)) => self.cambiar(f, -1),
                    _ if t.es_entrar() => self.aplicar(s),
                    _ => {}
                }
            }
            Suceso::Rueda { y, pasos, .. } => {
                if *y < z.filas.y {
                    self.monitores.rueda(*pasos, n, vm);
                } else {
                    self.filas.rueda(*pasos, FILAS.len(), vf);
                }
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO) && let Some(a) = self.botones.en(&escena, z.botones, m) {
                    return self.pulsar(a, s);
                }
                let barra = ancho_desplazamiento(&escena);
                if self.monitores.raton(z.monitores, r, barra, n, m).is_some() {
                    self.en_monitores = true;
                } else if let Some(Clic { derecho, .. }) = self.filas.raton(z.filas, r, barra, FILAS.len(), m) {
                    self.en_monitores = false;
                    // El derecho va hacia atrás.
                    if let Some(f) = FILAS.get(self.filas.elegido) {
                        self.cambiar(f.0, if derecho || m.pulsado(DERECHO) { -1 } else { 1 });
                    }
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let n = self.equipo.monitores.len();
        let z = zonas(&escena, self);
        let (em, r) = (escena.em(), escena.alto_fila());
        let cambiado = self.valores.textos() != self.puestos;
        self.botones.dibujar(&mut escena, z.botones, |a| a == "aplicar" && cambiado);
        self.monitores.ajustar(n, Lista::visibles(z.monitores, r));
        self.filas.ajustar(FILAS.len(), Lista::visibles(z.filas, r));
        let equipo = &self.equipo;
        self.monitores.dibujar(&mut escena, z.monitores, n, |escena, i, rect| {
            let m = &equipo.monitores[i];
            let g = equipo.graficas.iter().find(|g| g.aparato == m.aparato);
            let marcha = g.is_some_and(|g| g.es & grafica::EN_MARCHA != 0);
            let ahora = if m.modo.0 != 0 && marcha { modo_dicho(m.modo) } else { String::from("apagado") };
            let quien = g.map_or("", |g| g.nombre.as_str());
            let texto = format!("{} · {} · {}", m.nombre, ahora, quien);
            escena.texto(Rect::nuevo(rect.x + em / 2, rect.y, rect.ancho - em, rect.alto), texto, escena.tema.texto);
        });
        if n == 0 {
            escena.texto(z.monitores, "No hay monitores que contar", t.tenue);
        } else {
            let valores: Vec<String> = FILAS.iter().map(|f| self.valor(f.0)).collect();
            self.filas.dibujar(&mut escena, z.filas, FILAS.len(), |escena, i, rect| {
                let nombre = 22 * em;
                escena.texto(Rect::nuevo(rect.x + em / 2, rect.y, nombre, rect.alto), FILAS[i].1, t.tenue);
                let x = rect.x + em / 2 + nombre;
                escena.texto(Rect::nuevo(x, rect.y, rect.derecha() - x, rect.alto), valores[i].clone(), escena.tema.texto);
            });
        }
        let (texto, color) = if self.error.is_empty() {
            ("Flechas ← → o clic cambian el valor; «Aplicar» lo guarda.".to_string(), t.tenue)
        } else {
            (self.error.clone(), t.error)
        };
        barra_estado(&mut escena, z.error, texto, Some(color));
        if let Some(d) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Pantallas", 640, 460)?;
    let mut x = Pantallas::nueva(s);
    x.opciones(&app);
    loop {
        x.dibujar(&mut app);
        // Lo que se conecte se ve con «Actualizar»: preguntar lee cada monitor.
        let plazo = Instante::ahora().mas(Duracion::desde_s(3600));
        let sucesos = app.esperar(plazo.plazo()).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &app, s);
        }
    }
}
