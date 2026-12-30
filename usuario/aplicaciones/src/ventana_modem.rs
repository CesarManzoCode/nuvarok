//! La ventana de los datos móviles: estado, señal y operador; PIN, conexión con
//! su APN, SMS y radio.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::sesion::{self, Sesion};
use entorno::terminal::tecla;
use entorno::ventanas::{Escritorio, Suceso};
use modem::mando::{Cliente, InfoModem, pin, sim};
use nv::tiempo::Instante;

use biblioteca as nv;

use crate::base::{App, Escena};
use crate::controles::{Botones, Campo, Dialogo, IZQUIERDO, Raton, parte, repartir, todo};

/// Para qué es el diálogo abierto.
enum Pide {
    /// Solo se lee.
    Nada,
    Pin,
    Puk,
    PukNuevo(String),
    Apn,
    Operador,
    Numero,
    Mensaje(String),
    Mensajes(Vec<u32>),
}

const BOTONES: [(&str, &str); 10] = [
    ("pin", "PIN"),
    ("conectar", "Conectar"),
    ("desconectar", "Desconectar"),
    ("operador", "Operador"),
    ("redes", "Buscar redes"),
    ("radio", "Radio sí/no"),
    ("mensajes", "Mensajes"),
    ("enviar_sms", "Enviar SMS"),
    ("itinerancia", "Itinerancia sí/no"),
    ("otro_modem", "Otro módem"),
];
const PARTES: [&str; 2] = ["botones", "detalle"];
const CADA: u64 = 3000;

struct Ventana {
    c: Cliente,
    modems: Vec<InfoModem>,
    cual: usize,
    foco: usize,
    /// Lo último que contestó o falló.
    aviso: String,
    error: String,
    dialogo: Option<(Dialogo, Pide)>,
    botones: Botones,
    partes: Vec<&'static str>,
}

fn pregunta(titulo: &str, texto: &str, oculto: bool, botones: &[&'static str]) -> Dialogo {
    let mut campo = Campo::nuevo("");
    campo.oculto = oculto;
    Dialogo::nuevo(titulo, texto, Some(campo), botones)
}

impl Ventana {
    fn medir(&mut self) {
        match self.c.estado() {
            Ok(m) => {
                self.modems = m;
                self.error.clear();
            }
            Err(f) => self.error = f.texto,
        }
        self.cual = self.cual.min(self.modems.len().saturating_sub(1));
    }

    fn actual(&self) -> Option<&InfoModem> {
        self.modems.get(self.cual)
    }

    fn texto(&self) -> Vec<String> {
        let Some(m) = self.actual() else {
            return Vec::from([String::from("No hay módems celulares.")]);
        };
        let si = |b| if b { "sí" } else { "no" };
        let mut t = Vec::from([
            format!("{}: {} ({})", m.nombre, m.modelo, m.protocolo),
            format!("SIM: {}", m.sim_texto),
            format!("Registro: {}", m.registro),
            format!("Operador: {} {}", m.operador, m.tecnologia),
            format!("Señal: {}/5 {}", m.barras, m.senal),
            format!(
                "Radio: {}{}   Itinerancia: {}",
                if m.radio { "encendida" } else { "apagada" },
                if m.radio_fisica { "" } else { " (interruptor apagado)" },
                si(m.itinerancia)
            ),
        ]);
        for c in &m.conexiones {
            let estado = if c.conectada { "conectada" } else { "sin conexión" };
            t.push(format!("Conexión {}: {} «{}» {}", c.sesion, estado, c.apn, c.config));
        }
        t
    }

    fn opciones(&mut self, app: &App) {
        (self.botones, self.partes) = (Botones::nuevos(app, &BOTONES, &[]), app.partes(&PARTES));
        self.foco = self.foco.min(self.botones.largo().saturating_sub(1));
    }

    /// Dónde van los botones y el detalle.
    fn sitios(&self, escena: &Escena) -> (Rect, Rect) {
        let l = repartir(&self.partes, todo(escena), |p| if p == "botones" { self.botones.alto(escena) } else { 0 });
        (parte(&l, "botones"), parte(&l, "detalle"))
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let (botones, area) = self.sitios(&escena);
        let enfocado = self.botones.accion(self.foco);
        self.botones.dibujar(&mut escena, botones, |a| a == enfocado);
        if !area.vacio() {
            let (em, alto) = (escena.em(), escena.renglon());
            let ancho = escena.ancho - 2 * em;
            let mut y = area.y + em;
            let lineas = self.texto();
            let pie = [(self.aviso.as_str(), t.acento), (self.error.as_str(), t.error)];
            for (linea, color) in lineas.iter().map(|l| (l.as_str(), t.texto)).chain(pie.into_iter().flat_map(|(x, c)| x.lines().map(move |l| (l, c)))) {
                escena.texto(Rect::nuevo(em, y, ancho, alto), linea, color);
                y += alto;
            }
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }

    fn decir(&mut self, r: Result<String, entorno::llamar::Fallo>) {
        match r {
            Ok(t) => (self.aviso, self.error) = (t, String::new()),
            Err(f) => self.dialogo = Some((Dialogo::error("No se pudo", f.texto), Pide::Nada)),
        }
        self.medir();
    }

    fn orden(&mut self, que: &str) {
        let Some(m) = self.actual() else { return };
        let linea = format!("{} {}", m.nombre, que);
        let r = self.c.orden(&linea);
        self.decir(r);
    }

    fn pulsar(&mut self, app: &mut App, accion: &str) {
        let Some(m) = self.actual().cloned() else { return };
        // Lo que tarda se avisa antes de quedarse esperando.
        if matches!(accion, "conectar" | "redes" | "mensajes") && self.dialogo.is_none() {
            self.aviso = String::from("Trabajando…");
            self.dibujar(app);
        }
        match accion {
            "pin" if m.sim == sim::PIDE_PUK => {
                self.dialogo = Some((pregunta("PUK", "La SIM está bloqueada. Escribe el PUK.", true, &["Aceptar", "Cancelar"]), Pide::Puk));
            }
            "pin" => self.dialogo = Some((pregunta("PIN", "PIN de la SIM.", true, &["Aceptar", "Recordar", "Cancelar"]), Pide::Pin)),
            "conectar" => self.dialogo = Some((pregunta("Conectar", "APN del operador (vacío: el guardado).", false, &["Conectar", "Cancelar"]), Pide::Apn)),
            "desconectar" => self.orden("desconectar"),
            "operador" => self.dialogo = Some((pregunta("Operador", "MCCMNC del operador o «auto».", false, &["Aceptar", "Cancelar"]), Pide::Operador)),
            "redes" => {
                let r = self.c.orden(&format!("{} operadores", m.nombre));
                match r {
                    Ok(t) => {
                        self.aviso.clear();
                        self.dialogo = Some((Dialogo::nuevo("Redes que se ven", t, None, &["Cerrar"]), Pide::Nada));
                    }
                    Err(f) => self.decir(Err(f)),
                }
            }
            "radio" => self.orden(if m.radio { "radio no" } else { "radio si" }),
            "mensajes" => match self.c.sms_listar(&m.nombre) {
                Ok(mensajes) => {
                    self.aviso.clear();
                    let indices = mensajes.iter().flat_map(|x| x.indices.iter().copied()).collect();
                    let mut t: String = mensajes.iter().map(|x| format!("{} {}\n{}\n\n", x.numero, x.fecha, x.texto)).collect();
                    if t.is_empty() {
                        t = String::from("No hay mensajes.");
                    }
                    let mut d = Dialogo::nuevo("Mensajes", t, None, &["Borrar todos", "Cerrar"]);
                    d.enfocar(1);
                    self.dialogo = Some((d, Pide::Mensajes(indices)));
                }
                Err(f) => self.decir(Err(f)),
            },
            "enviar_sms" => self.dialogo = Some((pregunta("Enviar SMS", "Número del destinatario.", false, &["Seguir", "Cancelar"]), Pide::Numero)),
            "itinerancia" => self.orden(if m.itinerancia { "itinerancia no" } else { "itinerancia si" }),
            "otro_modem" => {
                self.cual = (self.cual + 1) % self.modems.len().max(1);
                self.aviso.clear();
            }
            _ => {}
        }
    }

    /// `boton`: el elegido del diálogo; el último siempre cancela.
    fn contestar(&mut self, pide: Pide, valor: String, boton: usize) {
        let Some(nombre) = self.actual().map(|m| m.nombre.clone()) else { return };
        match pide {
            Pide::Nada => {}
            Pide::Mensajes(indices) => {
                if boton == 0 && !indices.is_empty() {
                    let r = self.c.sms_borrar(&nombre, &indices).map(|()| String::from("Mensajes borrados."));
                    self.decir(r);
                }
            }
            Pide::Pin => {
                if boton < 2 && !valor.is_empty() {
                    let r = self.c.pin(&nombre, pin::INGRESAR, &valor, "", boton == 1).map(|()| String::from("PIN aceptado."));
                    self.decir(r);
                }
            }
            _ if boton != 0 => {}
            Pide::Puk => {
                self.dialogo = Some((pregunta("PUK", "PIN nuevo.", true, &["Aceptar", "Cancelar"]), Pide::PukNuevo(valor)));
            }
            Pide::PukNuevo(puk) => {
                let r = self.c.pin(&nombre, pin::DESBLOQUEAR, &puk, &valor, false).map(|()| String::from("SIM desbloqueada."));
                self.decir(r);
            }
            Pide::Apn => {
                let apn = valor.trim();
                let que = if apn.is_empty() { String::from("conectar") } else { format!("conectar apn {}", apn) };
                self.orden(&que);
            }
            Pide::Operador => self.orden(&format!("operador {}", valor.trim())),
            Pide::Numero => {
                let numero = valor.trim().to_string();
                if !numero.is_empty() {
                    self.dialogo = Some((pregunta("Enviar SMS", "Texto del mensaje.", false, &["Enviar", "Cancelar"]), Pide::Mensaje(numero)));
                }
            }
            Pide::Mensaje(numero) => {
                let r = self.c.sms_enviar(&nombre, &numero, &valor);
                self.decir(r);
            }
        }
    }

    fn suceso(&mut self, app: &mut App, s: &Suceso) {
        if *s == Suceso::Tema {
            return self.opciones(app);
        }
        let escena = app.escena();
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, s, &app.esc)
                && let Some((d, pide)) = self.dialogo.take()
            {
                let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
                self.contestar(pide, valor, b);
            }
            return;
        }
        let n = self.botones.largo().max(1);
        match s {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    self.pulsar(app, &a);
                } else if t.es_entrar() {
                    self.pulsar(app, self.botones.accion(self.foco));
                } else if t.codigo == tecla::IZQUIERDA || (t.codigo == tecla::TABULADOR && t.mayus) {
                    self.foco = (self.foco + n - 1) % n;
                } else if t.codigo == tecla::DERECHA || t.codigo == tecla::TABULADOR {
                    self.foco = (self.foco + 1) % n;
                }
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.botones.en(&escena, self.sitios(&escena).0, m)
                {
                    self.foco = (0..n).find(|&i| self.botones.accion(i) == a).unwrap_or(0);
                    self.pulsar(app, a);
                }
            }
            _ => {}
        }
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Datos móviles", 720, 440)?;
    let canal = s.sistema.canal(sesion::MODEM).map_err(|f| format!("los módems no se alcanzan: {}", f))?;
    let mut x = Ventana {
        c: Cliente::nuevo(canal),
        modems: Vec::new(),
        cual: 0,
        foco: 0,
        aviso: String::new(),
        error: String::new(),
        dialogo: None,
        botones: Botones::default(),
        partes: Vec::new(),
    };
    x.opciones(&app);
    x.medir();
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
            x.suceso(&mut app, suceso);
        }
    }
}
