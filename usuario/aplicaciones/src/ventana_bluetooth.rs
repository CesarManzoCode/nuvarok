//! Bluetooth: encender, buscar, emparejar con código, conectar, olvidar, ver la
//! batería, enviar y recibir archivos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use bluetooth::Cliente;
use bluetooth::cliente::Avisos;
use bluetooth::objetos::{self, op};
use bluetooth::presentacion;
use bluetooth::protocolo::{Aparato, Aviso, Estado};
use bluetooth_pila::datos::Direccion;
use bluetooth_pila::seguridad::{Capacidad, Pregunta, Respuesta};
use dibujo::Rect;
use entorno::sesion::{self, Sesion};
use entorno::ventanas::{Escritorio, Suceso};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::tiempo::plazo_en;
use nv::{Canal, Error, Puerto};

use crate::base::{App, Escena};
use crate::controles::{
    Botones, Campo, Dialogo, IZQUIERDO, Lista, Raton, ancho_desplazamiento, barra_estado, parte, repartir, todo,
};

const BOTONES: [(&str, &str); 12] = [
    ("encender", "Encender o apagar"),
    ("visible", "Visible"),
    ("buscar", "Buscar"),
    ("emparejar", "Emparejar"),
    ("conectar", "Conectar"),
    ("desconectar", "Desconectar"),
    ("olvidar", "Olvidar"),
    ("enviar", "Enviar archivo"),
    ("recibir", "Recibir"),
    ("parar", "Parar"),
    ("usar_red", "Usar su red"),
    ("dar_red", "Darle red"),
];
const PARTES: [&str; 5] = ["botones", "estado", "lista", "mensaje", "error"];
const VENTANA: u64 = 1;
const AVISOS: u64 = 2;
const CAMBIOS: u64 = 3;
/// Cada cuánto se mira un trabajo en curso.
const CADA: u64 = 400;
const RENGLONES: i32 = 2;

enum Para {
    Pregunta(Direccion, Pregunta),
    Enviar(Direccion),
    Recibir(Direccion),
}

struct Vista<'a> {
    s: &'a Sesion,
    bt: Cliente,
    estado: Estado,
    aparatos: Vec<Aparato>,
    lista: Lista,
    mensaje: String,
    error: String,
    /// El aparato con un trabajo de archivos en curso y si es recibir.
    trabajo: Option<(Direccion, bool)>,
    dialogo: Option<(Dialogo, Para)>,
    botones: Botones,
    partes: Vec<&'static str>,
}

struct Zonas {
    botones: Rect,
    estado: Rect,
    lista: Rect,
    mensaje: Rect,
    error: Rect,
}

fn zonas(escena: &Escena, v: &Vista<'_>) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let alto = |p: &str| match p {
        "botones" => v.botones.alto(escena),
        "estado" => r + em / 2,
        "mensaje" => r,
        "error" => r + em / 2,
        _ => 0,
    };
    let l = repartir(&v.partes, todo(escena), alto);
    let dentro = |p: &str, aire: i32| {
        let p = parte(&l, p);
        if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, (p.alto - aire).max(0)) }
    };
    Zonas {
        botones: parte(&l, "botones"),
        estado: dentro("estado", em / 2),
        lista: dentro("lista", em / 2),
        mensaje: dentro("mensaje", 0),
        error: dentro("error", em / 2),
    }
}

fn alto_aparato(escena: &Escena) -> i32 {
    RENGLONES * escena.renglon().max(1)
}

impl Vista<'_> {
    fn cargar(&mut self) {
        let elegido = self.aparatos.get(self.lista.elegido).map(|a| a.direccion);
        match self.bt.estado().and_then(|e| self.bt.aparatos().map(|a| (e, a))) {
            Ok((e, a)) => {
                self.estado = e;
                self.aparatos = a;
            }
            Err(f) => self.error = f.texto,
        }
        if let Some(i) = elegido.and_then(|d| self.aparatos.iter().position(|a| a.direccion == d)) {
            self.lista.senalar(i);
        }
    }

    fn elegido(&mut self) -> Option<Direccion> {
        let d = self.aparatos.get(self.lista.elegido).map(|a| a.direccion);
        if d.is_none() {
            self.error = String::from("elija antes un aparato («Buscar» los encuentra)");
        }
        d
    }

    fn dicho(&mut self, r: Result<(), bluetooth::cliente::Fallo>) {
        if let Err(f) = r {
            self.error = f.texto;
        }
    }

    fn fijar(&mut self, clave: &str, si: bool) {
        let valor = if si { "si" } else { "no" };
        if let Err(f) = self.s.configuracion.fijar(clave, valor, Some(&self.s.ancla)) {
            self.error = format!("{f}");
        }
    }

    /// Pide un trabajo de archivos con una conexión propia con `archivos`.
    fn pedir(&mut self, d: Direccion, recibir: bool, pedido: Vec<u8>) {
        let hecho = (|| -> Result<(), String> {
            let copia = self.s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
            let propio = Archivos::nuevo(Canal::desde_manija(copia));
            let (credencial, _) = propio.credencial().map_err(|e| format!("credencial de archivos: {e}"))?;
            let otra = propio.crear_conexion(&credencial, 0).map_err(|e| format!("otra conexión con archivos: {e}"))?;
            self.bt.perfil_con(objetos::PERFIL, d, &pedido, Some(otra.canal())).map_err(|f| f.texto)?;
            Ok(())
        })();
        match hecho {
            Ok(()) => self.trabajo = Some((d, recibir)),
            Err(t) => self.error = t,
        }
    }

    fn seguir_trabajo(&mut self) {
        let Some((d, _)) = self.trabajo else { return };
        match self.bt.perfil(objetos::PERFIL, d, &objetos::pedido(op::ESTADO, &[])) {
            Ok(r) => match objetos::Estado::leer(&r) {
                Some(e) => {
                    self.mensaje = e.texto;
                    if !e.ocupado {
                        self.trabajo = None;
                    }
                }
                None => {
                    self.error = String::from("el estado del trabajo no se entiende");
                    self.trabajo = None;
                }
            },
            Err(f) => {
                self.error = f.texto;
                self.trabajo = None;
            }
        }
    }

    fn opciones(&mut self, app: &App) {
        (self.botones, self.partes) = (Botones::nuevos(app, &BOTONES, &[]), app.partes(&PARTES));
    }

    fn apretado(&mut self, accion: &str) {
        if !BOTONES.iter().any(|b| b.0 == accion) {
            return;
        }
        self.error.clear();
        match accion {
            "encender" => self.fijar("bluetooth.encendido", !self.estado.encendido),
            "visible" => self.fijar("bluetooth.visible", !self.estado.visible),
            "buscar" => {
                let r = self.bt.buscar(!self.estado.buscando);
                self.dicho(r);
            }
            "emparejar" | "conectar" | "desconectar" | "olvidar" => {
                let Some(d) = self.elegido() else { return };
                let r = match accion {
                    "emparejar" => self.bt.emparejar(d),
                    "conectar" => self.bt.conectar(d),
                    "desconectar" => self.bt.desconectar(d),
                    _ => self.bt.olvidar(d),
                };
                if accion == "emparejar" && r.is_ok() {
                    self.mensaje = String::from("emparejando…");
                }
                self.dicho(r);
            }
            "enviar" | "recibir" => {
                let Some(d) = self.elegido() else { return };
                let (titulo, texto, inicial, para) = if accion == "enviar" {
                    ("Enviar archivo", "Ruta del archivo a enviar:", "", Para::Enviar(d))
                } else {
                    ("Recibir archivos", "Carpeta donde guardar lo que mande:", "/", Para::Recibir(d))
                };
                let dialogo = Dialogo::nuevo(titulo, texto, Some(Campo::nuevo(inicial)), &["Seguir", "Cancelar"]);
                self.dialogo = Some((dialogo, para));
            }
            "usar_red" | "dar_red" => {
                let Some(d) = self.elegido() else { return };
                // «Usar su red» otra vez la deja.
                let ya = self.bt.perfil("red", d, b"estado").is_ok_and(|r| r.starts_with(b"conectada"));
                let pedido: &[u8] = match accion {
                    "usar_red" if ya => b"desconectar",
                    "usar_red" => b"conectar",
                    _ => b"compartir",
                };
                match self.bt.perfil("red", d, pedido) {
                    Ok(r) => self.mensaje = String::from_utf8_lossy(&r).into_owned(),
                    Err(f) => self.error = f.texto,
                }
            }
            _ => {
                if let Some((d, recibir)) = self.trabajo {
                    let que = if recibir { op::DEJAR } else { op::CANCELAR };
                    if let Err(f) = self.bt.perfil(objetos::PERFIL, d, &objetos::pedido(que, &[])) {
                        self.error = f.texto;
                    }
                    self.seguir_trabajo();
                }
            }
        }
        self.cargar();
    }

    fn contestar(&mut self, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
        let si = boton == 0;
        match para {
            Para::Pregunta(a, p) => {
                let r = match p {
                    Pregunta::Mostrar(_) => return,
                    _ if !si => Respuesta::No,
                    Pregunta::PedirClave => valor.trim().parse().ok().filter(|n| *n <= 999_999).map_or(Respuesta::No, Respuesta::Clave),
                    Pregunta::PedirPin if valor.is_empty() || valor.len() > 16 => Respuesta::No,
                    Pregunta::PedirPin => Respuesta::Pin(valor.into_bytes()),
                    Pregunta::Confirmar(_) | Pregunta::Autorizar => Respuesta::Si,
                };
                let r = self.bt.responder(a, &r);
                self.dicho(r);
            }
            Para::Enviar(a) if si && !valor.is_empty() => self.pedir(a, false, objetos::pedido(op::ENVIAR, &[&valor])),
            Para::Recibir(a) if si && !valor.is_empty() => self.pedir(a, true, objetos::pedido(op::RECIBIR, &[&valor])),
            _ => {}
        }
    }

    fn avisos(&mut self, avisos: &Avisos) -> Result<(), String> {
        let mut cambio = false;
        while let Some(a) = avisos.leer().map_err(|f| format!("se perdió el servicio de Bluetooth: {}", f.texto))? {
            match a {
                Aviso::Pregunta(d, p) => {
                    let (texto, espera) = presentacion::pregunta(&p);
                    let campo = matches!(p, Pregunta::PedirClave | Pregunta::PedirPin).then(|| Campo::nuevo(""));
                    let botones: &[&str] = if espera { &["Sí", "No"] } else { &["Cerrar"] };
                    let mut dialogo = Dialogo::nuevo("Emparejar", format!("{d}\n{texto}"), campo, botones);
                    // El «No» enfocado: un Enter sin mirar no empareja.
                    if espera && !matches!(p, Pregunta::PedirClave | Pregunta::PedirPin) {
                        dialogo.enfocar(1);
                    }
                    self.dialogo = Some((dialogo, Para::Pregunta(d, p)));
                }
                Aviso::Emparejado(d, t) => {
                    if matches!(self.dialogo, Some((_, Para::Pregunta(x, _))) if x == d) {
                        self.dialogo = None;
                    }
                    if t.is_empty() {
                        self.mensaje = format!("{d}: emparejado");
                        let r = self.bt.confiar(d, true);
                        self.dicho(r);
                    } else {
                        self.mensaje.clear();
                        self.error = format!("{d}: no se emparejó: {t}");
                    }
                    cambio = true;
                }
                Aviso::Aparato(_) | Aviso::Estado(_) => cambio = true,
                Aviso::Texto(t) => self.mensaje = t,
            }
        }
        if cambio {
            self.cargar();
        }
        Ok(())
    }

    fn suceso(&mut self, x: &Suceso, app: &App) {
        if *x == Suceso::Tema {
            return self.opciones(app);
        }
        let escena = app.escena();
        let z = zonas(&escena, self);
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, x, &app.esc) {
                self.contestar(b);
            }
            return;
        }
        let alto = alto_aparato(&escena);
        let visibles = Lista::visibles(z.lista, alto);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    self.apretado(&a);
                } else {
                    self.lista.tecla(t, self.aparatos.len(), visibles);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.aparatos.len(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.botones.en(&escena, z.botones, m)
                {
                    return self.apretado(a);
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(z.lista, alto, barra, self.aparatos.len(), m) {
                    self.apretado(&app.clic(&c, [""; 4]));
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = zonas(&escena, self);
        let (em, r) = (escena.em(), escena.renglon());
        self.botones.dibujar(&mut escena, z.botones, |a| match a {
            "encender" => self.estado.encendido,
            "visible" => self.estado.visible,
            "buscar" => self.estado.buscando,
            "parar" => self.trabajo.is_some(),
            _ => false,
        });
        let cabecera = if self.estado.listo {
            let buscando = if self.estado.buscando { " · buscando…" } else { "" };
            format!("«{}» {}{buscando}", self.estado.nombre, self.estado.direccion)
        } else if self.estado.problema.is_empty() {
            String::from("Sin adaptador o apagado")
        } else {
            self.estado.problema.clone()
        };
        barra_estado(&mut escena, z.estado, cabecera, None);
        let alto = alto_aparato(&escena);
        let visibles = Lista::visibles(z.lista, alto);
        self.lista.ajustar(self.aparatos.len(), visibles);
        for (n, i) in (self.lista.primero..self.aparatos.len()).take(visibles).enumerate() {
            if z.lista.vacio() {
                break;
            }
            let Some(a) = self.aparatos.get(i) else { break };
            let fila = Rect::nuevo(z.lista.x, z.lista.y + n as i32 * alto, z.lista.ancho, alto);
            Lista::renglon(&mut escena, fila, i == self.lista.elegido);
            let texto = Rect::nuevo(fila.x + em, fila.y, fila.ancho - 2 * em, r);
            escena.texto(texto, presentacion::nombre(a), t.texto);
            let abajo = format!("{}  {}", a.direccion, presentacion::situacion(a));
            escena.texto(Rect::nuevo(texto.x, fila.y + r, texto.ancho, r), abajo, t.tenue);
        }
        escena.texto(z.mensaje, self.mensaje.as_str(), t.texto);
        escena.texto(z.error, self.error.as_str(), t.error);
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Bluetooth", 700, 480)?;
    let canal = s.sistema.canal(sesion::BLUETOOTH).map_err(|f| format!("el servicio de Bluetooth no está: {f}"))?;
    let bt = Cliente::nuevo(canal);
    let avisos = bt.suscribir(Capacidad::TecladoYPantalla).map_err(|f| f.texto)?;
    let mut x = Vista {
        s,
        bt,
        estado: Estado::default(),
        aparatos: Vec::new(),
        lista: Lista::default(),
        mensaje: String::new(),
        error: String::new(),
        trabajo: None,
        dialogo: None,
        botones: Botones::default(),
        partes: Vec::new(),
    };
    x.opciones(&app);
    x.cargar();
    let falla = |e: Error| format!("no se pudo esperar: {}", e.nombre());
    let puerto = Puerto::crear().map_err(falla)?;
    puerto.observar(app.v.sucesos.manija(), VENTANA, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
    puerto.observar(avisos.0.manija(), AVISOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
    app.observar(&puerto, CAMBIOS).map_err(falla)?;
    loop {
        x.dibujar(&mut app);
        let plazo = if x.trabajo.is_some() { plazo_en(app.cada(CADA)) } else { PLAZO_INFINITO };
        match puerto.esperar_uno(plazo) {
            Ok(_) | Err(Error::PlazoVencido) => {}
            Err(e) => return Err(falla(e)),
        }
        x.seguir_trabajo();
        x.avisos(&avisos)?;
        let sucesos = app.pendientes().map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                // Lo que se esté enviando sigue; lo de recibir se deja.
                if let Some((d, true)) = x.trabajo {
                    let _ = x.bt.perfil(objetos::PERFIL, d, &objetos::pedido(op::DEJAR, &[]));
                }
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &app);
        }
    }
}
