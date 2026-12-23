//! Atiende el contrato: el catálogo con su situación, las guardas (D-028) y un
//! hilo por instalación o borrado, mientras se sigue atendiendo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use archivos::Cliente;
use biblioteca as nv;
use comun::archivos::Credencial;
use entorno::ancla::{Ancla, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::Configuracion;
use entorno::distribuciones::{Avance, Distribucion, Situacion, orden};
use entorno::linux::{Linux, RUTA};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use nv::canal::ManijaRecibida;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, eprintln};
use red::cliente::Cliente as Red;

use crate::ajustes::{self, Ajustes};
use crate::arbol::{Arbol, borrar_todo};
use crate::avance::Progreso;
use crate::catalogo::{CATALOGO, Distro, buscar};
use crate::conf::{self, INSTALANDO, LISTA};
use crate::recetas::{self, Obra};
use crate::web::Web;

const PILA: usize = 1024 * 1024;
/// Sin ningún permiso propio: lo que es root de una distribución al estrenarla
/// no toca nada de fuera.
const NADIE: u32 = 65534;

struct Trabajo {
    id: &'static str,
    cancelar: Arc<AtomicBool>,
}

type Trabajos = Arc<Mutex<Vec<Trabajo>>>;

struct Servicio {
    archivos: Cliente,
    red: Option<Red>,
    ancla: Option<Ancla>,
    configuracion: Option<Configuracion>,
    trabajos: Trabajos,
}

fn negado(texto: String) -> Fallo {
    Fallo::nuevo(Error::SinDerechos, texto)
}

fn interno(e: impl core::fmt::Display) -> Fallo {
    Fallo::nuevo(Error::Interno, format!("distribuciones: {}", e))
}

impl Servicio {
    fn existe(&self, ruta: &str) -> bool {
        self.archivos.atributos_sin_seguir(ruta).is_ok()
    }

    fn situacion(&self, id: &str) -> Situacion {
        if self.trabajos.tomar().iter().any(|t| t.id == id) {
            return Situacion::EnCurso;
        }
        let estado = conf::estado(&self.archivos, id);
        if estado.as_deref() == Some(LISTA) && self.existe(&conf::ruta(id, "")) {
            Situacion::Lista
        } else if estado.is_some() || [".nueva", ".descargas", ".quitada"].iter().any(|s| self.existe(&conf::ruta(id, s))) {
            Situacion::AMedias
        } else {
            Situacion::SinInstalar
        }
    }

    /// Las protecciones de `que` abiertas para quien adjuntó `prueba`.
    fn permitido(&self, que: u32, prueba: &Canal) -> bool {
        match &self.ancla {
            Some(a) => match a.verificar(que, Some(prueba)) {
                Ok(abiertas) => abiertas & que == que,
                Err(f) => {
                    eprintln!("distribuciones: ancla no pudo verificar: {}", f);
                    false
                }
            },
            None => false,
        }
    }

    /// Lo que necesita un hilo: sus propias conexiones.
    fn conexiones(&self) -> R<(Cliente, Red)> {
        let (credencial, _) = self.archivos.credencial().map_err(interno)?;
        let archivos = self.archivos.crear_conexion(&credencial, 0).map_err(interno)?;
        let red = match &self.red {
            Some(r) => r.conectar().map_err(|e| Fallo::nuevo(Error::NoEncontrado, format!("el servicio de red no contesta: {}", e)))?,
            None => return Err(Fallo::nuevo(Error::NoEncontrado, "no hay servicio de red")),
        };
        Ok((archivos, red))
    }

    fn ajuste(&self, clave: &str, si_no: &str) -> String {
        self.configuracion
            .as_ref()
            .and_then(|c| c.leer(clave).ok())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| String::from(si_no))
    }

    /// Anota el trabajo, lanza su hilo y devuelve el canal del avance.
    fn lanzar(&mut self, d: &'static Distro, hacer: impl FnOnce(&mut Progreso) -> Result<Avance, String> + Send + 'static) -> R<Contestacion> {
        let (nuestro, suyo) = Canal::crear()?;
        let cancelar = Arc::new(AtomicBool::new(false));
        self.trabajos.tomar().push(Trabajo { id: d.id, cancelar: cancelar.clone() });
        let trabajos = self.trabajos.clone();
        let cierre = Box::new(move || {
            let mut progreso = Progreso::nuevo(nuestro, cancelar);
            let resultado = hacer(&mut progreso);
            // Antes de avisar, para que quien pregunte ya vea cómo quedó.
            trabajos.tomar().retain(|t| t.id != d.id);
            progreso.terminar(resultado);
            0
        });
        match nv::hilo::crear(d.id, PILA, cierre) {
            Ok(h) => h.desprender(),
            Err(e) => {
                self.trabajos.tomar().retain(|t| t.id != d.id);
                return Err(Fallo::nuevo(e, format!("no se pudo crear el hilo: {}", e.nombre())));
            }
        }
        Ok(suyo.into())
    }

    fn instalar(&mut self, d: &'static Distro, prueba: &Canal, linux: Linux) -> R<Contestacion> {
        match self.situacion(d.id) {
            Situacion::EnCurso => return Err(Fallo::nuevo(Error::Ocupado, format!("ya se está trabajando en {}", d.nombre))),
            Situacion::Lista => {
                return Err(Fallo::nuevo(
                    Error::YaExiste,
                    format!("{} ya está instalada; para empezar de nuevo, primero «distribuciones quitar {}»", d.nombre, d.id),
                ));
            }
            Situacion::SinInstalar | Situacion::AMedias => {}
        }
        let otra = CATALOGO
            .iter()
            .find(|o| o.id != d.id && matches!(self.situacion(o.id), Situacion::Lista | Situacion::EnCurso));
        if let Some(o) = otra
            && !self.permitido(proteccion::GESTORES, prueba)
        {
            return Err(negado(format!(
                "ya está {} ({}); tener otro gestor de paquetes pide el super sudo: «super-sudo distribuciones instalar {}»",
                o.nombre, o.gestor, d.id
            )));
        }
        match self.archivos.crear_directorio(RUTA, 0o755) {
            Err(e) if !e.es(comun::archivos::ErrorArchivos::YaExiste) => return Err(interno(format!("crear {}: {}", RUTA, e))),
            _ => {}
        }
        let (archivos, red) = self.conexiones()?;
        let ajustes = Ajustes { equipo: self.ajuste("sistema.nombre", "nuvarok"), zona: self.ajuste("hora.zona", "+00:00") };
        self.lanzar(d, move |p| {
            instalar(d, &archivos, red, p, &ajustes)?;
            Ok(match estrenar(d, &archivos, &linux, p) {
                Ok(()) => Avance::Lista,
                Err(t) => Avance::SinEstrenar(t),
            })
        })
    }

    fn quitar(&mut self, d: &'static Distro, prueba: &Canal) -> R<Contestacion> {
        if !self.permitido(proteccion::SISTEMA, prueba) {
            return Err(negado(format!("quitar {} pide el super sudo: «super-sudo distribuciones quitar {}»", d.nombre, d.id)));
        }
        match self.situacion(d.id) {
            Situacion::SinInstalar => return Err(Fallo::nuevo(Error::NoEncontrado, format!("{} no está instalada", d.nombre))),
            // Quitar lo que se está instalando es cancelarlo.
            Situacion::EnCurso => {
                for t in self.trabajos.tomar().iter().filter(|t| t.id == d.id) {
                    t.cancelar.store(true, Ordering::Relaxed);
                }
                let (nuestro, suyo) = Canal::crear()?;
                let mut p = Progreso::nuevo(nuestro, Arc::default());
                let _ = p.paso(format!("Cancelado lo que se hacía con {}; si quedó a medias, «quitar» otra vez la borra", d.nombre), 0);
                p.terminar(Ok(Avance::Lista));
                return Ok(suyo.into());
            }
            Situacion::Lista | Situacion::AMedias => {}
        }
        let (credencial, _) = self.archivos.credencial().map_err(interno)?;
        let archivos = self.archivos.crear_conexion(&credencial, 0).map_err(interno)?;
        self.lanzar(d, move |p| quitar(d, &archivos, p).map(|()| Avance::Lista))
    }
}

/// Todo lo de una instalación. Si no termina, el `.conf` queda en
/// `instalando`: eso es «a medias».
fn instalar(d: &Distro, archivos: &Cliente, red: Red, progreso: &mut Progreso, a: &Ajustes) -> Result<(), String> {
    progreso.paso(format!("Preparando {}", d.nombre), 0)?;
    let raiz = conf::ruta(d.id, "");
    let nueva = conf::ruta(d.id, ".nueva");
    conf::escribir(archivos, d, INSTALANDO, &[])?;
    // Restos de antes. Lo descargado se queda para no bajarlo otra vez.
    for resto in [&raiz, &nueva, &conf::ruta(d.id, ".quitada")] {
        borrar_todo(archivos, resto, &mut || progreso.seguir())?;
    }
    let descargas = conf::ruta(d.id, ".descargas");
    match archivos.crear_directorio(&descargas, 0o700) {
        Err(e) if !e.es(comun::archivos::ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", descargas, e)),
        _ => {}
    }

    let para_web = red.conectar().map_err(|e| format!("otra conexión con la red: {}", e))?;
    let mut arbol = Arbol::crear(archivos, nueva.clone())?;
    let web = Web::nueva(para_web, progreso.cancelar.clone());
    let mut obra = Obra { archivos, web, progreso: &mut *progreso, descargas: descargas.clone() };
    let al_estrenar = recetas::traer(d, &mut obra, &mut arbol)?;

    progreso.paso("Ajustando la distribución", 0)?;
    ajustes::poner(&mut arbol, &red, a)?;
    arbol.terminar()?;
    if arbol.sin_atributo.0 > 0 || arbol.especiales > 0 {
        let t = format!(
            "{}: {} atributos extendidos sin poner ({}); {} aparatos o tuberías omitidos",
            d.nombre, arbol.sin_atributo.0, arbol.sin_atributo.1, arbol.especiales
        );
        eprintln!("distribuciones: {}", t);
        progreso.paso(t, 0)?;
    }

    // Que esté en el disco antes de darle su nombre.
    archivos.vaciar_todo().map_err(|e| format!("vaciar al disco: {}", e))?;
    archivos.renombrar(&nueva, &raiz).map_err(|e| format!("poner {} en su sitio: {}", raiz, e))?;
    conf::escribir(archivos, d, LISTA, &al_estrenar)?;
    if let Err(t) = borrar_todo(archivos, &descargas, &mut || Ok(())) {
        eprintln!("distribuciones: {} quedó instalada, pero no lo descargado: {}", d.nombre, t);
    }
    Ok(())
}

/// La `linux` de la sesión estrena lo recién instalado y prueba que corra
/// (D-057). Solo para eso se le da ser root, y solo dentro de la distribución.
fn estrenar(d: &Distro, archivos: &Cliente, linux: &Linux, progreso: &mut Progreso) -> Result<(), String> {
    progreso.paso(format!("Estrenando {}", d.nombre), 0)?;
    let raiz = archivos
        .crear_limitada(&Credencial::dueno_de_la_maquina(0, 0), &Credencial::nueva(NADIE, NADIE), &conf::ruta(d.id, ""))
        .map_err(|e| format!("dar la conexión de root de {}: {}", d.nombre, e))?;
    let clave = raiz.clave();
    let hecho = seguir_estreno(d, linux, &raiz.en_canal(), progreso);
    if let Err(e) = archivos.revocar_clave(clave) {
        eprintln!("distribuciones: no se pudo revocar la conexión con que se estrenó {}: {}", d.nombre, e);
    }
    hecho?;
    archivos.vaciar_todo().map_err(|e| format!("vaciar al disco: {}", e))
}

fn seguir_estreno(d: &Distro, linux: &Linux, raiz: &Canal, progreso: &mut Progreso) -> Result<(), String> {
    let en_curso = linux.estrenar(d.id, raiz).map_err(|f| format!("linux no empezó a estrenar {}: {}", d.nombre, f))?;
    loop {
        // Al soltar el canal, `linux` corta lo que esté corriendo.
        progreso.seguir()?;
        match en_curso.siguiente(plazo_en(Duracion::desde_ms(200))) {
            Ok(Avance::Paso { texto, hecho, total }) => {
                progreso.paso(texto, total)?;
                progreso.va(hecho)?;
            }
            Ok(Avance::Lista) => return Ok(()),
            Ok(Avance::SinEstrenar(t) | Avance::Fallo(t)) => return Err(t),
            Err(Error::PlazoVencido | Error::Interrumpido) => {}
            Err(e) => return Err(format!("linux se fue sin decir cómo quedó {}: {}", d.nombre, e.nombre())),
        }
    }
}

fn quitar(d: &Distro, archivos: &Cliente, progreso: &mut Progreso) -> Result<(), String> {
    progreso.paso(format!("Quitando {}", d.nombre), 0)?;
    let raiz = conf::ruta(d.id, "");
    let quitada = conf::ruta(d.id, ".quitada");
    borrar_todo(archivos, &quitada, &mut || progreso.seguir())?;
    // Con otro nombre deja de estar instalada de una vez, aunque se corte.
    if archivos.atributos_sin_seguir(&raiz).is_ok() {
        archivos.renombrar(&raiz, &quitada).map_err(|e| format!("apartar {}: {}", raiz, e))?;
    }
    for resto in [&quitada, &conf::ruta(d.id, ".nueva"), &conf::ruta(d.id, ".descargas")] {
        borrar_todo(archivos, resto, &mut || progreso.seguir())?;
    }
    let registro = conf::ruta(d.id, ".conf");
    borrar_todo(archivos, &registro, &mut || Ok(()))?;
    archivos.vaciar_todo().map_err(|e| format!("vaciar al disco: {}", e))
}

impl Atender for Servicio {
    fn peticion(
        &mut self,
        _s: &mut Servidor,
        _conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion> {
        match operacion {
            orden::CATALOGO => {
                let mut e = Escritor::default();
                e.u32(CATALOGO.len() as u32);
                for d in &CATALOGO {
                    Distribucion {
                        id: d.id.into(),
                        nombre: d.nombre.into(),
                        gestor: d.gestor.into(),
                        descripcion: d.descripcion.into(),
                        situacion: self.situacion(d.id),
                    }
                    .escribir(&mut e);
                }
                Ok(e.into())
            }
            orden::INSTALAR | orden::QUITAR => {
                let id = cuerpo.texto()?;
                let d = buscar(&id)
                    .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay ninguna distribución «{}»", id)))?;
                let mut manijas = manijas.into_iter();
                let prueba = canal_adjunto(manijas.next().into_iter().collect())?;
                if operacion == orden::QUITAR {
                    return self.quitar(d, &prueba);
                }
                let linux = Linux::nuevo(canal_adjunto(manijas.collect())?);
                self.instalar(d, &prueba, linux)
            }
            _ => Err(Fallo::nuevo(Error::NoSoportado, format!("la orden {} no existe", operacion))),
        }
    }
}

pub fn servir(primera: Canal, archivos: Canal, red: Option<Canal>, ancla: Option<Canal>, configuracion: Option<Canal>) -> i64 {
    let mut servidor = match Servidor::nuevo("distribuciones") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("distribuciones: no se pudo crear el puerto: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let mut servicio = Servicio {
        archivos: Cliente::nuevo(archivos),
        red: red.map(Red::nuevo),
        ancla: ancla.map(Ancla::nueva),
        configuracion: configuracion.map(Configuracion::nueva),
        trabajos: Arc::default(),
    };
    servidor.atender(primera, &mut servicio)
}
