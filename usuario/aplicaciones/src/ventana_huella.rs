//! La ventana de las huellas propias: registrar, listar y borrar, y si con
//! ellas se entra o se levanta el super sudo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use entorno::sesion::Sesion;
use entorno::ventanas::{Escritorio, Suceso};
use nv::Canal;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, Instante};
use usuarios::{Cliente, PasoHuella};

use crate::base::{App, Escena};
use crate::controles::{
    Botones, Campo, Dialogo, IZQUIERDO, Lista, Raton, ancho_desplazamiento, barra_estado, parte, repartir, todo,
};

const BOTONES: [(&str, &str); 5] = [
    ("registrar", "Registrar"),
    ("borrar", "Borrar"),
    ("entrar", "Entrar con huella sí/no"),
    ("super_sudo", "Super sudo sí/no"),
    ("actualizar", "Actualizar"),
];
const PARTES: [&str; 3] = ["botones", "lista", "estado"];

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    botones: Botones,
    partes: Vec<&'static str>,
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        Opciones { botones: Botones::nuevos(app, &BOTONES, &[]), partes: app.partes(&PARTES) }
    }
}

/// Para qué es el diálogo abierto.
enum Pide {
    /// Solo se lee.
    Nada,
    Nombre,
    ClaveRegistrar(String),
    /// El lector está leyendo.
    Leyendo,
    Borrar(u32),
    ClaveEntrar(bool),
    ClaveSuper,
}

struct Ventana<'s> {
    s: &'s Sesion,
    c: Cliente,
    /// El dueño no escribe contraseña.
    dueno: bool,
    activa: bool,
    huellas: Vec<(u32, String, bool)>,
    lista: Lista,
    aviso: String,
    error: String,
    dialogo: Option<(Dialogo, Pide)>,
    /// Cuándo preguntar otra vez cómo va la lectura.
    proxima: Option<Instante>,
    opciones: Opciones,
}

fn pide_secreto(titulo: &str, texto: &str) -> Dialogo {
    let mut campo = Campo::nuevo("");
    campo.oculto = true;
    Dialogo::nuevo(titulo, texto, Some(campo), &["Aceptar", "Cancelar"])
}

/// Los sitios de los botones, la lista y el pie.
fn zonas(escena: &Escena, o: &Opciones) -> (Rect, Rect, Rect) {
    let (em, r) = (escena.em(), escena.renglon());
    let alto = |p: &str| match p {
        "botones" => o.botones.alto(escena),
        "estado" => 2 * r + em,
        _ => 0,
    };
    let l = repartir(&o.partes, todo(escena), alto);
    let dentro = |p: Rect| Rect::nuevo(em / 2, p.y, escena.ancho - em, (p.alto - em / 2).max(0));
    let pie = parte(&l, "estado");
    let pie = if pie.vacio() { pie } else { dentro(pie) };
    let lista = parte(&l, "lista");
    let lista = if lista.vacio() { lista } else { dentro(lista) };
    (parte(&l, "botones"), lista, pie)
}

impl Ventana<'_> {
    fn cargar(&mut self) {
        match self.c.huella_listar("") {
            Ok((activa, huellas)) => (self.activa, self.huellas) = (activa, huellas),
            Err(e) => self.error = format!("{}", e),
        }
    }

    fn fallo(&mut self, titulo: &str, texto: String) {
        self.dialogo = Some((Dialogo::error(titulo, texto), Pide::Nada));
    }

    fn registrar(&mut self, etiqueta: &str, contrasena: &[u8]) {
        match self.c.huella_inscribir("", etiqueta, contrasena) {
            Ok(()) => {
                self.dialogo = Some((Dialogo::nuevo("Registrando", "Ponga el dedo en el lector.", None, &["Cancelar"]), Pide::Leyendo));
                self.proxima = Some(Instante::ahora());
            }
            Err(e) => self.fallo("No se pudo registrar", format!("{}", e)),
        }
    }

    fn mirar(&mut self) {
        if !self.proxima.is_some_and(Instante::vencido) {
            return;
        }
        let estado = match self.c.huella_estado() {
            Ok((e, _)) => e,
            Err(e) => {
                self.proxima = None;
                return self.fallo("No se pudo registrar", format!("{}", e));
            }
        };
        let texto = match estado.paso {
            PasoHuella::Inscrita => {
                (self.proxima, self.dialogo) = (None, None);
                self.aviso = String::from("Huella registrada.");
                return self.cargar();
            }
            PasoHuella::Fallo | PasoHuella::NoCoincide => {
                self.proxima = None;
                return self.fallo("No se pudo registrar", estado.texto);
            }
            PasoHuella::PonerDedo => format!("Ponga el dedo en el lector ({} de {}).", estado.hechas, estado.total),
            PasoHuella::QuitarDedo => String::from("Quite el dedo."),
            PasoHuella::Repetir => estado.texto,
            _ => String::new(),
        };
        if !texto.is_empty() {
            self.dialogo = Some((Dialogo::nuevo("Registrando", texto, None, &["Cancelar"]), Pide::Leyendo));
        }
        self.proxima = Some(Instante::ahora().mas(Duracion::desde_ms(200)));
    }

    fn activar(&mut self, si: bool, contrasena: &[u8]) {
        match self.c.huella_activar(si, contrasena) {
            Ok(()) => {
                self.aviso = String::from(if si { "Puede entrar con huella; la contraseña sigue valiendo." } else { "Ya no se entra con huella." });
                self.cargar();
            }
            Err(e) => self.fallo("No se pudo cambiar", format!("{}", e)),
        }
    }

    fn super_sudo(&mut self, si: bool, clave: &[u8]) {
        match self.s.ancla.huella_super_sudo(si, clave) {
            Ok(()) => {
                self.aviso = String::from(if si { "Sus huellas sirven para el super sudo." } else { "El super sudo pide la clave." });
                self.cargar();
            }
            Err(f) => self.fallo("No se pudo cambiar", f.texto),
        }
    }

    fn hacer(&mut self, accion: &str, confirmar: bool) {
        if accion == "nada" || accion.is_empty() {
            return;
        }
        self.aviso.clear();
        self.error.clear();
        match accion {
            "registrar" => {
                let d = Dialogo::nuevo("Registrar huella", "Nombre de la huella (por ejemplo, el dedo).", Some(Campo::nuevo("")), &["Seguir", "Cancelar"]);
                self.dialogo = Some((d, Pide::Nombre));
            }
            "borrar" => {
                let Some((id, nombre, _)) = self.huellas.get(self.lista.elegido) else { return };
                if !confirmar {
                    let id = *id;
                    return self.contestar(Pide::Borrar(id), String::new(), 0);
                }
                let mut d = Dialogo::nuevo("Borrar huella", format!("Borrar «{}».", nombre), None, &["Borrar", "Cancelar"]);
                d.enfocar(1);
                self.dialogo = Some((d, Pide::Borrar(*id)));
            }
            "entrar" => {
                let si = !self.activa;
                if self.dueno {
                    return self.activar(si, &[]);
                }
                self.dialogo = Some((pide_secreto("Entrar con huella", "Su contraseña."), Pide::ClaveEntrar(si)));
            }
            "super_sudo" => {
                if self.huellas.iter().any(|h| h.2) {
                    return self.super_sudo(false, &[]);
                }
                let texto = "Para que sus huellas sirvan en el super sudo, escriba su clave.";
                self.dialogo = Some((pide_secreto("Super sudo", texto), Pide::ClaveSuper));
            }
            "actualizar" => self.cargar(),
            _ => {}
        }
    }

    fn contestar(&mut self, pide: Pide, valor: String, boton: usize) {
        match pide {
            Pide::Nada => {}
            Pide::Leyendo => {
                self.proxima = None;
                if let Err(e) = self.c.huella_cancelar() {
                    self.error = format!("{}", e);
                }
            }
            _ if boton != 0 => {}
            Pide::Nombre => {
                let etiqueta = String::from(valor.trim());
                if self.dueno {
                    return self.registrar(&etiqueta, &[]);
                }
                self.dialogo = Some((pide_secreto("Registrar huella", "Su contraseña."), Pide::ClaveRegistrar(etiqueta)));
            }
            Pide::ClaveRegistrar(etiqueta) => self.registrar(&etiqueta, valor.as_bytes()),
            Pide::Borrar(id) => match self.c.huella_borrar("", id) {
                Ok(aviso) => {
                    self.aviso = if aviso.is_empty() { String::from("Huella borrada.") } else { aviso };
                    self.cargar();
                }
                Err(e) => self.fallo("No se pudo borrar", format!("{}", e)),
            },
            Pide::ClaveEntrar(si) => self.activar(si, valor.as_bytes()),
            Pide::ClaveSuper => self.super_sudo(true, valor.as_bytes()),
        }
    }

    fn suceso(&mut self, app: &App, x: &Suceso) {
        if *x == Suceso::Tema {
            self.opciones = Opciones::de(app);
            return;
        }
        let escena = app.escena();
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, x, &app.esc)
                && let Some((d, pide)) = self.dialogo.take()
            {
                let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
                self.contestar(pide, valor, b);
            }
            return;
        }
        let (botones, area, _) = zonas(&escena, &self.opciones);
        let alto = escena.alto_fila();
        let visibles = Lista::visibles(area, alto);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    self.hacer(&a, app.confirmar());
                } else {
                    self.lista.tecla(t, self.huellas.len(), visibles);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.huellas.len(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.opciones.botones.en(&escena, botones, m)
                {
                    return self.hacer(a, app.confirmar());
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(area, alto, barra, self.huellas.len(), m) {
                    self.hacer(&app.clic(&c, [""; 4]), app.confirmar());
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let (botones, area, pie) = zonas(&escena, &self.opciones);
        self.opciones.botones.dibujar(&mut escena, botones, |_| false);
        let alto = escena.alto_fila();
        self.lista.ajustar(self.huellas.len(), Lista::visibles(area, alto));
        let huellas = &self.huellas;
        self.lista.dibujar(&mut escena, area, huellas.len(), |escena, i, r| {
            if let Some((id, nombre, sudo)) = huellas.get(i) {
                let marca = if *sudo { "  (super sudo)" } else { "" };
                escena.texto(r, format!("{}  {}{}", id, nombre, marca), escena.tema.texto);
            }
        });
        let estado = match (self.huellas.is_empty(), self.activa) {
            (true, _) => "No hay huellas registradas.",
            (false, true) => "Se puede entrar con huella.",
            (false, false) => "No se entra con huella.",
        };
        let r = escena.renglon();
        barra_estado(&mut escena, Rect::nuevo(pie.x, pie.y, pie.ancho, r.min(pie.alto)), estado, None);
        let (ultimo, color) = if self.error.is_empty() { (self.aviso.as_str(), t.acento) } else { (self.error.as_str(), t.error) };
        escena.texto(Rect::nuevo(pie.x, pie.y + r, pie.ancho, r.min(pie.alto)), ultimo, color);
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Huellas", 640, 420)?;
    let canal = s.usuarios.manija().duplicar_igual().map_err(|e| format!("el canal de usuarios: {}", e.nombre()))?;
    let c = Cliente::nuevo(Canal::desde_manija(canal));
    let dueno = c.yo().map_err(|e| format!("usuarios no contesta: {}", e))?.dueno;
    let mut x = Ventana {
        s,
        c,
        dueno,
        activa: false,
        huellas: Vec::new(),
        lista: Lista::default(),
        aviso: String::new(),
        error: String::new(),
        dialogo: None,
        proxima: None,
        opciones: Opciones::de(&app),
    };
    x.cargar();
    loop {
        x.dibujar(&mut app);
        let plazo = x.proxima.map_or(PLAZO_INFINITO, Instante::plazo);
        let sucesos = app.esperar(plazo).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                // La lectura en curso se corta: nadie va a ver cómo acaba.
                if x.proxima.is_some() {
                    let _ = x.c.huella_cancelar();
                }
                app.cerrar();
                return Ok(());
            }
            x.suceso(&app, suceso);
        }
        x.mirar();
    }
}
