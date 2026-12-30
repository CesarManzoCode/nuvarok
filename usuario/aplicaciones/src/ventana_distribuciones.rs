//! Las distribuciones de Linux: cuáles hay, instalarlas y quitarlas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use entorno::ancla::proteccion;
use entorno::distribuciones::{Avance, Distribucion, EnCurso, Situacion, renglon_de_paso};
use entorno::linux::Linux;
use entorno::sesion::{self, Sesion};
use entorno::ventanas::{Escritorio, Suceso};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::tiempo::Instante;
use nv::{Error, Puerto};

use crate::dedo::{self, Dedo, Mirada};
use crate::base::{App, Escena};
use crate::controles::{
    Botones, Campo, Dialogo, IZQUIERDO, Lista, Raton, ancho_desplazamiento, barra_estado, medidor, parte, repartir, todo,
};

const BOTONES: [(&str, &str); 3] = [("instalar", "Instalar"), ("quitar", "Quitar"), ("actualizar", "Actualizar")];
const PARTES: [&str; 5] = ["botones", "lista", "avance", "medidor", "estado"];
const VENTANA: u64 = 1;
const PROGRESO: u64 = 2;
const CAMBIOS: u64 = 3;

enum Para {
    Quitar(String),
    ConSuperSudo(String, bool),
}

#[derive(Default)]
struct Vista {
    catalogo: Vec<Distribucion>,
    lista: Lista,
    /// Lo que se está instalando o quitando.
    curso: Option<EnCurso>,
    avance: String,
    parte: (u64, u64),
    error: String,
    dialogo: Option<(Dialogo, Para)>,
    /// La lectura que acompaña al diálogo del super sudo.
    dedo: Option<Dedo>,
    botones: Botones,
    partes: Vec<&'static str>,
}

struct Zonas {
    botones: Rect,
    lista: Rect,
    barra: Rect,
    avance: Rect,
    error: Rect,
}

fn zonas(escena: &Escena, v: &Vista) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let alto = |p: &str| match p {
        "botones" => v.botones.alto(escena),
        "avance" => r,
        "medidor" => r / 2 + em / 2,
        "estado" => r + em / 2,
        _ => 0,
    };
    let l = repartir(&v.partes, todo(escena), alto);
    let dentro = |p: &str, aire: i32| {
        let p = parte(&l, p);
        if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, (p.alto - aire).max(0)) }
    };
    Zonas {
        botones: parte(&l, "botones"),
        lista: dentro("lista", em / 2),
        barra: dentro("medidor", em / 2),
        avance: dentro("avance", 0),
        error: dentro("estado", em / 2),
    }
}

/// Alto de cada distribución, en renglones de la lista.
const RENGLONES: i32 = 2;

fn alto_distribucion(escena: &Escena) -> i32 {
    RENGLONES * escena.renglon().max(1)
}

impl Vista {
    fn cargar(&mut self, s: &Sesion) {
        let Some(d) = &s.distribuciones else {
            self.error = String::from("el servicio de distribuciones no corre");
            return;
        };
        match d.catalogo() {
            Ok(c) => self.catalogo = c,
            Err(f) => self.error = format!("{}", f),
        }
    }

    fn elegida(&self) -> Option<&Distribucion> {
        self.catalogo.get(self.lista.elegido)
    }

    /// Empieza el trabajo; si lo niega una protección, pide el super sudo.
    fn pedir(&mut self, s: &Sesion, id: String, quitar: bool) {
        self.error.clear();
        match empezar(s, &id, quitar) {
            Ok(c) => {
                self.curso = Some(c);
                self.avance = String::from(if quitar { "Quitando…" } else { "Instalando…" });
                self.parte = (0, 0);
            }
            Err(f) if f.error == Error::SinDerechos => {
                let mut campo = Campo::nuevo("");
                campo.oculto = true;
                let que = if quitar { proteccion::SISTEMA } else { proteccion::GESTORES };
                self.dedo = Dedo::pedir(&s.ancla, que, 1);
                let mut texto = format!("{}", f);
                if self.dedo.is_some() {
                    texto = format!("{}\n{}", texto, dedo::AVISO);
                }
                let d = Dialogo::nuevo("Super sudo", texto, Some(campo), &["Seguir", "Cancelar"]);
                self.dialogo = Some((d, Para::ConSuperSudo(id, quitar)));
            }
            Err(f) => self.error = format!("{}", f),
        }
    }

    fn contestar(&mut self, s: &Sesion, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        if let Some(dedo) = self.dedo.take() {
            dedo.soltar(&s.ancla);
        }
        if boton != 0 {
            return;
        }
        match para {
            Para::Quitar(id) => self.pedir(s, id, true),
            Para::ConSuperSudo(id, quitar) => {
                let clave = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
                let que = if quitar { proteccion::SISTEMA } else { proteccion::GESTORES };
                if let Err(f) = s.ancla.levantar(que, 1, clave.as_bytes()) {
                    self.error = format!("el super sudo no se levantó: {}", f);
                    return;
                }
                self.pedir_y_bajar(s, id, quitar);
            }
        }
    }

    fn pedir_y_bajar(&mut self, s: &Sesion, id: String, quitar: bool) {
        self.pedir(s, id, quitar);
        if let Err(f) = s.ancla.bajar() {
            self.error = format!("el super sudo no se pudo bajar: {}", f);
        }
    }

    /// Si el dedo levantó, sigue lo que el diálogo abierto pedía.
    fn mirar_dedo(&mut self, s: &Sesion) {
        let Some(dedo) = &mut self.dedo else { return };
        match dedo.mirar(&s.ancla) {
            Mirada::Sigue => {}
            Mirada::No(texto) => {
                self.dedo = None;
                self.error = format!("el dedo no sirvió ({}): escriba la clave", texto);
            }
            Mirada::Levantado => {
                self.dedo = None;
                match self.dialogo.take() {
                    Some((_, Para::ConSuperSudo(id, quitar))) => self.pedir_y_bajar(s, id, quitar),
                    otro => self.dialogo = otro,
                }
            }
        }
    }

    fn opciones(&mut self, app: &App) {
        (self.botones, self.partes) = (Botones::nuevos(app, &BOTONES, &[]), app.partes(&PARTES));
    }

    fn hacer(&mut self, s: &Sesion, accion: &str, confirmar: bool) {
        if accion == "actualizar" {
            self.error.clear();
            return self.cargar(s);
        }
        let Some(d) = self.elegida() else { return };
        let (id, nombre, situacion) = (d.id.clone(), d.nombre.clone(), d.situacion);
        if self.curso.is_some() || situacion == Situacion::EnCurso {
            self.error = String::from("ya hay un trabajo en curso");
        } else if accion == "instalar" {
            self.pedir(s, id, false);
        } else if accion != "quitar" {
        } else if situacion == Situacion::SinInstalar {
            self.error = format!("«{}» no está instalada", nombre);
        } else if !confirmar {
            self.pedir(s, id, true);
        } else {
            let texto = format!("Quitar «{}» con todo lo instalado en ella.", nombre);
            let mut d = Dialogo::nuevo("Quitar distribución", texto, None, &["Quitar", "Cancelar"]);
            d.enfocar(1);
            self.dialogo = Some((d, Para::Quitar(id)));
        }
    }

    /// Lo que haya llegado del trabajo; `true` si terminó.
    fn seguir(&mut self, s: &Sesion) -> bool {
        loop {
            let Some(c) = &self.curso else { return false };
            match c.siguiente(Instante::ahora().plazo()) {
                Ok(Avance::Paso { texto, hecho, total }) => {
                    self.avance = renglon_de_paso(&texto, hecho, total);
                    self.parte = (hecho, total);
                    continue;
                }
                Ok(Avance::Lista) => self.avance = String::from("Hecho."),
                Ok(Avance::SinEstrenar(t)) => {
                    self.avance = String::from("Quedó instalada, pero sin estrenar; se vuelve a intentar con el primer «sudo».");
                    self.error = t;
                }
                Ok(Avance::Fallo(t)) => {
                    self.avance.clear();
                    self.error = t;
                }
                Err(Error::PlazoVencido | Error::Interrumpido) => return false,
                Err(e) => self.error = format!("se perdió el avance: {}", e.nombre()),
            }
            self.curso = None;
            self.parte = (0, 0);
            self.cargar(s);
            // Que las órdenes y aplicaciones nuevas aparezcan enseguida.
            if let Some(Err(f)) = s.linux.as_ref().map(|l| l.releer()) {
                self.error = format!("linux no volvió a leer las distribuciones: {}", f);
            }
            return true;
        }
    }

    fn suceso(&mut self, x: &Suceso, app: &App, s: &Sesion) {
        if *x == Suceso::Tema {
            return self.opciones(app);
        }
        let escena = app.escena();
        let z = zonas(&escena, self);
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, x, &app.esc) {
                self.contestar(s, b);
            }
            return;
        }
        let alto = alto_distribucion(&escena);
        let visibles = Lista::visibles(z.lista, alto);
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    self.hacer(s, &a, app.confirmar());
                } else {
                    self.lista.tecla(t, self.catalogo.len(), visibles);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, self.catalogo.len(), visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.botones.en(&escena, z.botones, m)
                {
                    return self.hacer(s, a, app.confirmar());
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(z.lista, alto, barra, self.catalogo.len(), m) {
                    self.hacer(s, &app.clic(&c, [""; 4]), app.confirmar());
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
        self.botones.dibujar(&mut escena, z.botones, |_| false);
        let alto = alto_distribucion(&escena);
        let visibles = Lista::visibles(z.lista, alto);
        self.lista.ajustar(self.catalogo.len(), visibles);
        for (n, i) in (self.lista.primero..self.catalogo.len()).take(visibles).enumerate() {
            let Some(d) = self.catalogo.get(i) else { break };
            let fila = Rect::nuevo(z.lista.x, z.lista.y + n as i32 * alto, z.lista.ancho, alto);
            Lista::renglon(&mut escena, fila, i == self.lista.elegido);
            let como = match d.situacion {
                Situacion::SinInstalar => "",
                Situacion::Lista => " · instalada",
                Situacion::EnCurso => " · en curso",
                Situacion::AMedias => " · a medias",
            };
            let texto = Rect::nuevo(fila.x + em, fila.y, fila.ancho - 2 * em, r);
            escena.texto(texto, format!("{} ({}){}", d.nombre, d.gestor, como), t.texto);
            escena.texto(Rect::nuevo(texto.x, fila.y + r, texto.ancho, r), d.descripcion.as_str(), t.tenue);
        }
        escena.texto(z.avance, self.avance.as_str(), t.texto);
        let (hecho, total) = self.parte;
        if total > 0 {
            medidor(&mut escena, z.barra, (u128::from(hecho.min(total)) * 1000 / u128::from(total)) as i64);
        }
        barra_estado(&mut escena, z.error, self.error.as_str(), Some(t.error));
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

fn empezar(s: &Sesion, id: &str, quitar: bool) -> Result<EnCurso, entorno::Fallo> {
    let d = s.distribuciones.as_ref().ok_or_else(|| entorno::Fallo::nuevo(Error::NoEncontrado, "el servicio de distribuciones no corre"))?;
    // Una conexión nueva: hereda lo levantado.
    let ancla = s.ancla.conectar()?;
    if quitar {
        return d.quitar(id, &ancla);
    }
    // La que la estrena al terminar: `sistema` la da aunque todavía no haya
    // ninguna distribución.
    let linux = Linux::nuevo(s.sistema.canal(sesion::LINUX)?);
    d.instalar(id, &ancla, &linux)
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Distribuciones de Linux", 620, 440)?;
    let mut x = Vista::default();
    x.opciones(&app);
    x.cargar(s);
    let falla = |e: Error| format!("no se pudo esperar: {}", e.nombre());
    let puerto = Puerto::crear().map_err(falla)?;
    puerto.observar(app.v.sucesos.manija(), VENTANA, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
    app.observar(&puerto, CAMBIOS).map_err(falla)?;
    let mut observando = false;
    loop {
        if let Some(c) = &x.curso
            && !observando
        {
            puerto.observar(c.0.manija(), PROGRESO, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
            observando = true;
        }
        x.dibujar(&mut app);
        match puerto.esperar_uno(x.dedo.as_ref().map_or(PLAZO_INFINITO, Dedo::plazo)) {
            Ok(_) | Err(Error::PlazoVencido) => {}
            Err(e) => return Err(falla(e)),
        }
        x.mirar_dedo(s);
        if x.seguir(s) && observando {
            let _ = puerto.cancelar_espera(PROGRESO);
            observando = false;
        }
        let sucesos = app.pendientes().map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                // Lo que esté en curso sigue sin la ventana.
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &app, s);
        }
    }
}
