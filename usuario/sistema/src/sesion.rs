//! Las sesiones y los programas que se lanzan en ellas.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ancla::Ancla;
use entorno::codec::Escritor;
use entorno::configuracion::Configuracion;
use entorno::sesion;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::Entrega;
use nv::{Canal, Grupo, Manija, Proceso, println};
use usuarios::protocolo::derechos;

use crate::base::{self, Base};
use crate::levantar::{Maquina, conexion_archivos};

pub struct Sesion {
    pub id: u32,
    pub persona: String,
    /// Es la cuenta del dueño de la máquina.
    pub dueno: bool,
    /// Falta si `usuarios` no corre (sesión de emergencia).
    pub usuarios: Option<usuarios::Cliente>,
    pub archivos: archivos::Cliente,
    pub ancla: Option<Ancla>,
    pub configuracion: Option<Configuracion>,
    /// Todos sus programas: se terminan juntos.
    pub grupo: Grupo,
}

impl Sesion {
    /// Arma las conexiones de una sesión ya abierta en `usuarios`. Lo que no
    /// se pueda identificar se dice y queda sin identidad.
    pub fn abrir(
        id: u32,
        base: &Base,
        maquina: &Maquina,
        usuarios: usuarios::Cliente,
        info: &usuarios::protocolo::InfoSesion,
        archivos: archivos::Cliente,
        avisos: &mut Vec<String>,
    ) -> Result<Sesion, String> {
        // Una conexión sin identificar sale de la primera, que es la del
        // sistema: nunca se entrega a un programa.
        let testigo = || usuarios.testigo().map_err(|e| format!("usuarios no dio el testigo: {}", e));
        let ancla = maquina.ancla.as_ref().and_then(|a| {
            let hecho = testigo().and_then(|t| {
                let c = a.conectar().map_err(|f| format!("{}", f))?;
                c.identificar(t.canal()).map_err(|f| format!("{}", f))?;
                Ok(c)
            });
            hecho.map_err(|t| avisos.push(format!("la sesión queda sin ancla: {}", t))).ok()
        });
        let configuracion = maquina.configuracion.as_ref().and_then(|a| {
            let hecho = testigo().and_then(|t| {
                let c = a.conectar().map_err(|f| format!("{}", f))?;
                c.identificar(t.canal()).map_err(|f| format!("{}", f))?;
                Ok(c)
            });
            hecho.map_err(|t| avisos.push(format!("la sesión queda sin configuración: {}", t))).ok()
        });
        Ok(Sesion {
            id,
            persona: info.nombre.clone(),
            dueno: info.dueno,
            usuarios: Some(usuarios),
            archivos,
            ancla,
            configuracion,
            grupo: base.grupo_hijo()?,
        })
    }

    /// Sin `usuarios`: quien está en la máquina usa la conexión del dueño con
    /// los archivos, para poder arreglarla.
    pub fn emergencia(id: u32, base: &Base, dueno: &archivos::Cliente) -> Result<Sesion, String> {
        Ok(Sesion {
            id,
            persona: String::from(crate::levantar::DUENO),
            dueno: true,
            usuarios: None,
            archivos: archivos::Cliente::nuevo(conexion_archivos(dueno)?),
            ancla: None,
            configuracion: None,
            grupo: base.grupo_hijo()?,
        })
    }

    /// Si puede apagar, reiniciar y suspender.
    pub fn puede_apagar(&self) -> bool {
        self.dueno
            || match &self.usuarios {
                Some(u) => u.tiene_derecho(derechos::APAGAR).unwrap_or(false),
                None => true,
            }
    }

    /// Cierra la sesión: termina sus programas y revoca sus conexiones.
    pub fn cerrar(&self) {
        let _ = self.grupo.terminar(0);
        if let Some(u) = &self.usuarios {
            // Si `usuarios` ya no está, no queda sesión que cerrar.
            let _ = u.salir();
        }
    }
}

/// Lo que se le pide lanzar.
pub struct Pedido<'a> {
    pub programa: &'a str,
    pub argumentos: &'a [String],
    /// Canales que van además de los de la sesión (o en lugar de alguno).
    pub adjuntos: Vec<(String, Manija)>,
    /// La conexión con `ancla` de quien lo pide: lo que tenga levantado lo
    /// hereda el programa.
    pub ancla_de: Option<&'a Ancla>,
}

/// Lanza un programa en la sesión con toda su `entorno::sesion`. `sistema` es
/// el extremo que el programa usará para hablarle. Devuelve también otra
/// manija de su conexión con `ancla`, para lo que él lance.
pub fn lanzar(base: &Base, s: &Sesion, p: Pedido<'_>, sistema: Canal) -> Result<(Proceso, Option<Ancla>), String> {
    let nombres: Vec<String> = p.adjuntos.iter().map(|a| a.0.clone()).collect();
    let trae = |n: &str| nombres.iter().any(|x| x == n);
    let mut entregas = Vec::new();
    for (nombre, manija) in p.adjuntos {
        entregas.push(base::entrega_manija(manija, &nombre));
    }
    if !trae(sesion::ARCHIVOS) {
        entregas.push(base::entrega(conexion_archivos(&s.archivos)?, sesion::ARCHIVOS));
    }
    if !trae(sesion::USUARIOS) {
        let c = match &s.usuarios {
            Some(u) => Canal::desde_manija(
                u.canal().duplicar_igual().map_err(|e| format!("duplicar la conexión con usuarios: {} ({:?})", e.nombre(), e))?,
            ),
            None => base::muerto()?,
        };
        entregas.push(base::entrega(c, sesion::USUARIOS));
    }
    let mut suya = None;
    if !trae(sesion::ANCLA) {
        let origen = p.ancla_de.or(s.ancla.as_ref());
        let c = match origen.map(Ancla::conectar) {
            Some(Ok(a)) => a.0.en_canal(),
            _ => base::muerto()?,
        };
        suya = c.duplicar_igual().ok().map(|m| Ancla::nueva(Canal::desde_manija(m)));
        entregas.push(base::entrega(c, sesion::ANCLA));
    }
    if !trae(sesion::CONFIGURACION) {
        let c = match s.configuracion.as_ref().map(Configuracion::conectar) {
            Some(Ok(c)) => c.0.en_canal(),
            _ => base::muerto()?,
        };
        entregas.push(base::entrega(c, sesion::CONFIGURACION));
    }
    if !trae(sesion::SISTEMA) {
        entregas.push(base::entrega(sistema, sesion::SISTEMA));
    }
    let mut args = Escritor::default();
    args.textos(p.argumentos);
    entregas.extend(vec![base::entrega(base::mensaje(&args.0)?, sesion::ARGUMENTOS)]);
    // `linux` corre programas en una zona huésped suya.
    let es_linux = p.programa.eq_ignore_ascii_case(entorno::linux::NOMBRE_ARCHIVO);
    let huesped = es_linux.then_some(entorno::linux::RANURAS);
    if es_linux {
        // Sus programas nacen en el grupo de la sesión, y con estas cuentas
        // contesta lo que pregunten de la máquina.
        let manija = s.grupo.duplicar_igual().map_err(|e| format!("duplicar el grupo de la sesión: {} ({:?})", e.nombre(), e))?;
        entregas.push(Entrega { manija, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() });
        match base.entrega_recurso(TipoRecurso::Estadisticas, "estadisticas") {
            Ok(e) => entregas.push(e),
            Err(t) => println!("sistema: linux corre sin las cuentas de la máquina: {}", t),
        }
    }
    let l = base.lanzar_con(&s.grupo, p.programa, entregas, &nv::lanzar::Opciones { huesped })?;
    Ok((l.proceso, suya))
}
