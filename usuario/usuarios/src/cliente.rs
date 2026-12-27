//! El cliente del servicio `usuarios`: una conexión (un canal) con el servicio.
//!
//! ```ignore
//! let anonima = Cliente::nuevo(canal);
//! let (info, archivos) = anonima.entrar("ana", b"su contraseña")?;
//! // `archivos` es la conexión con el servicio de archivos con la credencial de ana.
//! let testigo = anonima.testigo()?;               // para dárselo a otro servicio
//! // El otro servicio, con su propia conexión `suya` con `usuarios`:
//! let quien = suya.verificar(testigo.canal(), Some("maquina.apagar"))?;
//! ```
//!
//! Los errores son [`ErrorServicio`]: del servicio, con el texto completo que
//! escribió (D-035), o del sistema (el canal falló, el servicio rechazó la
//! petición).

use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as ClienteArchivos;
use archivos::codec::{Escritor, Lector};
use biblioteca::canal::{Adjunto, ManijaRecibida};
use biblioteca::interfaz::MAX_BYTES_MENSAJE;
use biblioteca::tiempo::{Duracion, plazo_en};
use biblioteca::{Canal, Error};

use crate::errores::ErrorUsuarios;
use crate::modelo::{CambiosUsuario, NuevoUsuario, Politica, Sujeto};
use crate::protocolo::{
    CABECERA_RESPUESTA, EstadoHuella, PasoHuella, Estadisticas, InfoGrupo, InfoSesion, InfoUsuario, escribir_cambios_usuario, escribir_nuevo_usuario,
    contrasena, escribir_politica, escribir_sujeto, leer_politica, operacion, peticion,
};

/// Plazo predeterminado de cada petición (derivar una contraseña y pedir la
/// conexión a `archivos` pueden tardar).
pub const PLAZO_PREDETERMINADO: Duracion = Duracion::desde_s(60);

/// Un error visto desde el cliente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorServicio {
    /// El servicio contestó con un error propio; `texto` es el mensaje
    /// completo que escribió.
    Usuarios { error: ErrorUsuarios, texto: String },
    /// Falló la comunicación, o el servicio rechazó la petición misma.
    Sistema(Error),
}

impl ErrorServicio {
    /// El error del servicio, si lo es.
    pub fn usuarios(&self) -> Option<ErrorUsuarios> {
        match self {
            ErrorServicio::Usuarios { error, .. } => Some(*error),
            ErrorServicio::Sistema(_) => None,
        }
    }

    /// Si es exactamente ese error del servicio (con `Esperar` y
    /// `ContrasenaCorta` solo importa la clase, no el número).
    pub fn es(&self, esperado: ErrorUsuarios) -> bool {
        match (self.usuarios(), esperado) {
            (Some(ErrorUsuarios::Esperar(_)), ErrorUsuarios::Esperar(_)) => true,
            (Some(ErrorUsuarios::ContrasenaCorta(_)), ErrorUsuarios::ContrasenaCorta(_)) => true,
            (Some(a), b) => a == b,
            (None, _) => false,
        }
    }
}

impl From<Error> for ErrorServicio {
    fn from(e: Error) -> ErrorServicio {
        ErrorServicio::Sistema(e)
    }
}

impl core::fmt::Display for ErrorServicio {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorServicio::Usuarios { error, texto } => {
                if texto.is_empty() {
                    write!(f, "{}", error)
                } else {
                    write!(f, "{}", texto)
                }
            }
            ErrorServicio::Sistema(e) => write!(f, "{} ({:?})", e.nombre(), e),
        }
    }
}

type R<T> = Result<T, ErrorServicio>;

/// Lo que devuelve el servicio a una petición.
struct Resultado {
    cuerpo: Vec<u8>,
    manijas: Vec<ManijaRecibida>,
}

/// Lo que da entrar: quién es y su conexión con el servicio de archivos.
pub struct Entrada {
    pub info: InfoSesion,
    /// La conexión con `archivos` con la credencial del usuario.
    pub archivos: ClienteArchivos,
}

/// Otra sesión (cambiar de usuario): su conexión con `usuarios` y la de `archivos`.
pub struct OtraSesion {
    pub usuarios: Cliente,
    pub info: InfoSesion,
    pub archivos: ClienteArchivos,
}

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
    plazo: Duracion,
    /// De dónde viene quien intenta entrar por esta conexión (ver
    /// `con_origen`); vacío si no se dijo.
    origen: String,
}

impl Cliente {
    /// Una conexión sobre un canal con el servicio.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, plazo: PLAZO_PREDETERMINADO, origen: String::new() }
    }

    /// Dice de dónde viene quien intenta entrar por esta conexión (una
    /// terminal, una dirección de red; hasta 64 bytes) y lo manda en cada
    /// intento. El servicio cuenta los intentos fallidos por cuenta y por este
    /// origen: lo que falla desde uno no deja fuera a quien entra desde otro.
    /// Lo debe poner el programa que abre la conexión (el que sabe de dónde
    /// viene el intento), y las conexiones que abra con `abrir_conexion`
    /// heredan el origen que tenga puesto.
    pub fn con_origen(mut self, origen: &str) -> Cliente {
        self.origen = String::from(origen);
        self
    }

    /// El origen que se manda con cada intento.
    pub fn origen(&self) -> &str {
        &self.origen
    }

    /// Cambia cuánto espera cada petición.
    pub fn con_plazo(mut self, plazo: Duracion) -> Cliente {
        self.plazo = plazo;
        self
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn pedir(&self, op: u32, cuerpo: &[u8], adjuntas: &[Adjunto<'_>]) -> R<Resultado> {
        let bytes = peticion(op, cuerpo);
        let mensaje = self.canal.llamar_con_capacidad(&bytes, adjuntas, MAX_BYTES_MENSAJE, 4, plazo_en(self.plazo))?;
        if mensaje.datos.len() < CABECERA_RESPUESTA {
            return Err(ErrorServicio::Sistema(Error::FormatoInvalido));
        }
        let mut l = Lector::nuevo(&mensaje.datos);
        let estado = l.i32()?;
        let error = l.u32()?;
        let detalle = l.u64()?;
        let cuerpo = l.resto().to_vec();
        if estado != 0 {
            let texto = Lector::nuevo(&cuerpo).cadena().unwrap_or_default();
            let e = Error::desde_codigo(-i64::from(estado)).unwrap_or(Error::Interno);
            if !texto.is_empty() {
                biblioteca::eprintln!("usuarios (cliente): {}", texto);
            }
            return Err(ErrorServicio::Sistema(e));
        }
        if error != 0 {
            let texto = Lector::nuevo(&cuerpo).cadena().unwrap_or_default();
            let error = ErrorUsuarios::desde_codigo(error, detalle).ok_or(Error::FormatoInvalido)?;
            return Err(ErrorServicio::Usuarios { error, texto });
        }
        Ok(Resultado { cuerpo, manijas: mensaje.manijas })
    }

    fn simple(&self, op: u32, cuerpo: &[u8]) -> R<Resultado> {
        self.pedir(op, cuerpo, &[])
    }

    fn una_manija(r: &mut Resultado) -> R<Canal> {
        let m = r.manijas.pop().ok_or(Error::FormatoInvalido)?;
        Ok(Canal::desde_manija(m.manija))
    }

    // ---- Conexiones y sesión --------------------------------------------

    /// Otra conexión anónima con el servicio (sin sesión).
    pub fn abrir_conexion(&self) -> R<Cliente> {
        let mut r = self.simple(operacion::ABRIR_CONEXION, &[])?;
        Ok(Cliente { canal: Cliente::una_manija(&mut r)?, plazo: self.plazo, origen: self.origen.clone() })
    }

    /// Entra con nombre y contraseña: esta conexión pasa a tener la sesión y
    /// el servicio da la conexión con `archivos` de ese usuario.
    pub fn entrar(&self, nombre: &str, contrasena: &[u8]) -> R<Entrada> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.trozo(contrasena);
        e.texto(&self.origen);
        let mut r = self.simple(operacion::ENTRAR, &e.en_bytes())?;
        let archivos = ClienteArchivos::nuevo(Cliente::una_manija(&mut r)?);
        Ok(Entrada { info: InfoSesion::leer(&mut Lector::nuevo(&r.cuerpo))?, archivos })
    }

    /// Cierra la sesión de esta conexión (y los testigos que dio) y el
    /// servicio **revoca** la conexión con `archivos` que dio al entrar: desde
    /// ahí toda operación por ella falla con `ErrorArchivos::Revocada` aunque
    /// el programa conserve el canal.
    pub fn salir(&self) -> R<()> {
        self.simple(operacion::SALIR, &[])?;
        Ok(())
    }

    /// Otra sesión como otro usuario, sin cerrar esta. Con `contrasena` la del
    /// otro usuario; con `None`, el permiso explícito de la base (`usuarios.suplantar`,
    /// o `maquina.dueno` para el dueño de la máquina).
    pub fn cambiar_de_usuario(&self, nombre: &str, contrasena: Option<&[u8]>) -> R<OtraSesion> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.booleano(contrasena.is_some());
        e.trozo(contrasena.unwrap_or(&[]));
        e.texto(&self.origen);
        let mut r = self.simple(operacion::CAMBIAR_DE_USUARIO, &e.en_bytes())?;
        let archivos = ClienteArchivos::nuevo(Cliente::una_manija(&mut r)?);
        let usuarios = Cliente { canal: Cliente::una_manija(&mut r)?, plazo: self.plazo, origen: self.origen.clone() };
        Ok(OtraSesion { usuarios, info: InfoSesion::leer(&mut Lector::nuevo(&r.cuerpo))?, archivos })
    }

    /// Quién es la sesión de esta conexión.
    pub fn yo(&self) -> R<InfoSesion> {
        let r = self.simple(operacion::YO, &[])?;
        Ok(InfoSesion::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }

    // ---- Huella ----------------------------------------------------------

    /// Empieza a registrar una huella de `cuenta` (vacía: la propia); se sigue
    /// con `huella_estado`. El dueño no necesita contraseña.
    pub fn huella_inscribir(&self, cuenta: &str, etiqueta: &str, contrasena: &[u8]) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(etiqueta);
        e.trozo(contrasena);
        e.texto(&self.origen);
        e.texto(cuenta);
        self.simple(operacion::HUELLA_INSCRIBIR, &e.en_bytes())?;
        Ok(())
    }

    /// Empieza a entrar con huella como `nombre`; se sigue con `huella_estado`.
    pub fn huella_entrar(&self, nombre: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.texto(&self.origen);
        self.simple(operacion::HUELLA_ENTRAR, &e.en_bytes())?;
        Ok(())
    }

    /// Cómo va la lectura; con `Entrado` viene además la entrada. Conviene
    /// preguntar unas cuantas veces por segundo.
    pub fn huella_estado(&self) -> R<(EstadoHuella, Option<Entrada>)> {
        let mut r = self.simple(operacion::HUELLA_ESTADO, &[])?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let estado = EstadoHuella::leer(&mut l)?;
        if estado.paso != PasoHuella::Entrado {
            return Ok((estado, None));
        }
        let info = InfoSesion::leer(&mut l)?;
        let archivos = ClienteArchivos::nuevo(Cliente::una_manija(&mut r)?);
        Ok((estado, Some(Entrada { info, archivos })))
    }

    pub fn huella_cancelar(&self) -> R<()> {
        self.simple(operacion::HUELLA_CANCELAR, &[])?;
        Ok(())
    }

    /// Si `cuenta` (vacía: la propia) puede entrar con huella, y las suyas:
    /// número, nombre y si valen para el super sudo.
    pub fn huella_listar(&self, cuenta: &str) -> R<(bool, Vec<(u32, String, bool)>)> {
        let mut e = Escritor::nuevo();
        e.texto(cuenta);
        let r = self.simple(operacion::HUELLA_LISTAR, &e.en_bytes())?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let activa = l.booleano()?;
        let mut huellas = Vec::new();
        for _ in 0..l.u32()? {
            huellas.push((l.u32()?, l.cadena()?, l.booleano()?));
        }
        Ok((activa, huellas))
    }

    /// Borra una huella de `cuenta` (vacía: la propia); el texto no vacío avisa
    /// que quedó en el lector.
    pub fn huella_borrar(&self, cuenta: &str, id: u32) -> R<String> {
        let mut e = Escritor::nuevo();
        e.u32(id);
        e.texto(cuenta);
        let r = self.simple(operacion::HUELLA_BORRAR, &e.en_bytes())?;
        Ok(Lector::nuevo(&r.cuerpo).cadena()?)
    }

    /// Que las huellas de ahora de `cuenta` valgan o no para el super sudo
    /// (vacía y `false`: las de todas).
    pub fn huella_super_sudo(&self, cuenta: &str, si: bool) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(cuenta);
        e.booleano(si);
        self.simple(operacion::HUELLA_SUPER_SUDO, &e.en_bytes())?;
        Ok(())
    }

    /// Empieza a comprobar un dedo contra las de `cuenta` que valen para super
    /// sudo, sin abrir sesión; se sigue con `huella_estado`.
    pub fn huella_comprobar(&self, cuenta: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(cuenta);
        e.texto(&self.origen);
        self.simple(operacion::HUELLA_COMPROBAR, &e.en_bytes())?;
        Ok(())
    }

    /// Permite o no entrar con huella a la cuenta de la sesión.
    pub fn huella_activar(&self, activa: bool, contrasena: &[u8]) -> R<()> {
        let mut e = Escritor::nuevo();
        e.booleano(activa);
        e.trozo(contrasena);
        e.texto(&self.origen);
        self.simple(operacion::HUELLA_ACTIVAR, &e.en_bytes())?;
        Ok(())
    }

    // ---- Derechos y testigos --------------------------------------------

    /// Una conexión de testigo de esta sesión: solo puede preguntar quién es
    /// y qué derechos tiene. Es lo que se entrega a otro servicio.
    pub fn testigo(&self) -> R<Cliente> {
        let mut r = self.simple(operacion::TESTIGO, &[])?;
        Ok(Cliente { canal: Cliente::una_manija(&mut r)?, plazo: self.plazo, origen: String::new() })
    }

    /// Para un servicio que quiere saber quién es un programa: quién es la
    /// sesión de la conexión (`presentada`, un testigo o la conexión misma)
    /// que el programa le entregó, y si tiene `derecho`. Lo pregunta por la
    /// conexión propia del servicio con `usuarios`; lo que el programa diga de
    /// sí mismo no cuenta.
    pub fn verificar(&self, presentada: &Canal, derecho: Option<&str>) -> R<InfoSesion> {
        let mut e = Escritor::nuevo();
        e.booleano(derecho.is_some());
        e.texto(derecho.unwrap_or(""));
        let r = self.pedir(operacion::VERIFICAR, &e.en_bytes(), &[Adjunto::igual(presentada.manija())])?;
        Ok(InfoSesion::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Si la sesión de esta conexión tiene el derecho.
    pub fn tiene_derecho(&self, derecho: &str) -> R<bool> {
        let mut e = Escritor::nuevo();
        e.texto(derecho);
        let r = self.simple(operacion::TIENE_DERECHO, &e.en_bytes())?;
        Ok(InfoSesion::leer(&mut Lector::nuevo(&r.cuerpo))?.tiene)
    }

    /// Los derechos escritos de la sesión (los suyos y los de sus grupos), y
    /// si es el dueño de la máquina (que los tiene todos).
    pub fn derechos(&self) -> R<(bool, Vec<String>)> {
        let r = self.simple(operacion::DERECHOS, &[])?;
        let mut l = Lector::nuevo(&r.cuerpo);
        let dueno = l.booleano()?;
        let n = l.u32()? as usize;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(l.cadena()?);
        }
        Ok((dueno, v))
    }

    // ---- Contraseñas -----------------------------------------------------

    /// Cambia la contraseña del usuario de la sesión.
    pub fn cambiar_contrasena(&self, vieja: &[u8], nueva: &[u8]) -> R<()> {
        self.cambiar_contrasena_con(vieja, nueva, false)
    }

    /// Cambia la contraseña del usuario de la sesión; con `cerrar_otras`, el
    /// servicio cierra además las demás sesiones de ese usuario y revoca sus
    /// conexiones con `archivos` (la de esta conexión sigue).
    pub fn cambiar_contrasena_con(&self, vieja: &[u8], nueva: &[u8], cerrar_otras: bool) -> R<()> {
        let mut e = Escritor::nuevo();
        e.trozo(vieja);
        e.trozo(nueva);
        e.u32(if cerrar_otras { contrasena::CERRAR_OTRAS_SESIONES } else { 0 });
        e.texto(&self.origen);
        self.simple(operacion::CAMBIAR_CONTRASENA, &e.en_bytes())?;
        Ok(())
    }

    /// Cambia la contraseña de una cuenta sin necesidad de sesión (para una
    /// contraseña vencida): pide la vieja.
    pub fn cambiar_contrasena_de(&self, nombre: &str, vieja: &[u8], nueva: &[u8]) -> R<()> {
        self.cambiar_contrasena_de_con(nombre, vieja, nueva, false)
    }

    /// Lo mismo que `cambiar_contrasena_de`; con `cerrar_otras` cierra además
    /// las sesiones de esa cuenta (menos la de esta conexión, si es suya) y
    /// revoca sus conexiones con `archivos`.
    pub fn cambiar_contrasena_de_con(&self, nombre: &str, vieja: &[u8], nueva: &[u8], cerrar_otras: bool) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.trozo(vieja);
        e.trozo(nueva);
        e.u32(if cerrar_otras { contrasena::CERRAR_OTRAS_SESIONES } else { 0 });
        e.texto(&self.origen);
        self.simple(operacion::CAMBIAR_CONTRASENA_DE, &e.en_bytes())?;
        Ok(())
    }

    /// Fija la contraseña de otro usuario (derecho de administrar).
    pub fn fijar_contrasena(&self, nombre: &str, nueva: &[u8]) -> R<()> {
        self.fijar_contrasena_con(nombre, nueva, false)
    }

    /// Lo mismo que `fijar_contrasena`; con `cerrar_otras` cierra las
    /// sesiones de esa cuenta (y revoca sus conexiones con `archivos`).
    pub fn fijar_contrasena_con(&self, nombre: &str, nueva: &[u8], cerrar_otras: bool) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.trozo(nueva);
        e.u32(if cerrar_otras { contrasena::CERRAR_OTRAS_SESIONES } else { 0 });
        self.simple(operacion::FIJAR_CONTRASENA, &e.en_bytes())?;
        Ok(())
    }

    // ---- Usuarios --------------------------------------------------------

    /// Da de alta un usuario (sin contraseña: no entra hasta que se le fije
    /// una). Con `crear_inicio` el servicio crea su directorio de inicio.
    /// Devuelve su número y el aviso, si algo no pudo hacerse.
    pub fn alta_usuario(&self, nuevo: &NuevoUsuario, crear_inicio: bool) -> R<(u32, String)> {
        let mut e = Escritor::nuevo();
        escribir_nuevo_usuario(&mut e, nuevo, if crear_inicio { crate::protocolo::alta::CREAR_INICIO } else { 0 });
        let r = self.simple(operacion::ALTA_USUARIO, &e.en_bytes())?;
        let mut l = Lector::nuevo(&r.cuerpo);
        Ok((l.u32()?, l.cadena()?))
    }

    pub fn baja_usuario(&self, nombre: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        self.simple(operacion::BAJA_USUARIO, &e.en_bytes())?;
        Ok(())
    }

    pub fn cambiar_usuario(&self, nombre: &str, cambios: &CambiosUsuario) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        escribir_cambios_usuario(&mut e, cambios);
        self.simple(operacion::CAMBIAR_USUARIO, &e.en_bytes())?;
        Ok(())
    }

    /// Lo que se sabe de un usuario (el propio, o cualquiera con el derecho de administrar).
    pub fn info_usuario(&self, nombre: &str) -> R<InfoUsuario> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        let r = self.simple(operacion::INFO_USUARIO, &e.en_bytes())?;
        Ok(InfoUsuario::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Todos los usuarios, por número.
    pub fn listar_usuarios(&self) -> R<Vec<InfoUsuario>> {
        let mut todos = Vec::new();
        let mut desde = 0u32;
        loop {
            let mut e = Escritor::nuevo();
            e.u32(desde);
            let r = self.simple(operacion::LISTAR_USUARIOS, &e.en_bytes())?;
            let mut l = Lector::nuevo(&r.cuerpo);
            let (siguiente, cantidad) = (l.u32()?, l.u32()?);
            for _ in 0..cantidad {
                todos.push(InfoUsuario::leer(&mut l)?);
            }
            if siguiente == u32::MAX {
                return Ok(todos);
            }
            desde = siguiente;
        }
    }

    // ---- Grupos ----------------------------------------------------------

    pub fn alta_grupo(&self, nombre: &str, gid: Option<u32>) -> R<u32> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.booleano(gid.is_some());
        e.u32(gid.unwrap_or(0));
        let r = self.simple(operacion::ALTA_GRUPO, &e.en_bytes())?;
        Ok(Lector::nuevo(&r.cuerpo).u32()?)
    }

    pub fn baja_grupo(&self, nombre: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        self.simple(operacion::BAJA_GRUPO, &e.en_bytes())?;
        Ok(())
    }

    pub fn renombrar_grupo(&self, nombre: &str, nuevo: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        e.texto(nuevo);
        self.simple(operacion::RENOMBRAR_GRUPO, &e.en_bytes())?;
        Ok(())
    }

    pub fn agregar_miembro(&self, grupo: &str, usuario: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(grupo);
        e.texto(usuario);
        self.simple(operacion::AGREGAR_MIEMBRO, &e.en_bytes())?;
        Ok(())
    }

    pub fn quitar_miembro(&self, grupo: &str, usuario: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        e.texto(grupo);
        e.texto(usuario);
        self.simple(operacion::QUITAR_MIEMBRO, &e.en_bytes())?;
        Ok(())
    }

    pub fn info_grupo(&self, nombre: &str) -> R<InfoGrupo> {
        let mut e = Escritor::nuevo();
        e.texto(nombre);
        let r = self.simple(operacion::INFO_GRUPO, &e.en_bytes())?;
        Ok(InfoGrupo::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Todos los grupos, por número.
    pub fn listar_grupos(&self) -> R<Vec<InfoGrupo>> {
        let mut todos = Vec::new();
        let mut desde = 0u32;
        loop {
            let mut e = Escritor::nuevo();
            e.u32(desde);
            let r = self.simple(operacion::LISTAR_GRUPOS, &e.en_bytes())?;
            let mut l = Lector::nuevo(&r.cuerpo);
            let (siguiente, cantidad) = (l.u32()?, l.u32()?);
            for _ in 0..cantidad {
                todos.push(InfoGrupo::leer(&mut l)?);
            }
            if siguiente == u32::MAX {
                return Ok(todos);
            }
            desde = siguiente;
        }
    }

    // ---- Derechos con nombre ---------------------------------------------

    pub fn dar_derecho(&self, sujeto: &Sujeto, derecho: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        escribir_sujeto(&mut e, sujeto);
        e.texto(derecho);
        self.simple(operacion::DAR_DERECHO, &e.en_bytes())?;
        Ok(())
    }

    pub fn quitar_derecho(&self, sujeto: &Sujeto, derecho: &str) -> R<()> {
        let mut e = Escritor::nuevo();
        escribir_sujeto(&mut e, sujeto);
        e.texto(derecho);
        self.simple(operacion::QUITAR_DERECHO, &e.en_bytes())?;
        Ok(())
    }

    // ---- Servicio --------------------------------------------------------

    pub fn politica(&self) -> R<Politica> {
        let r = self.simple(operacion::POLITICA, &[])?;
        Ok(leer_politica(&mut Lector::nuevo(&r.cuerpo))?)
    }

    /// Cambia la política (intentos, esperas, largo mínimo y costo de la
    /// derivación); devuelve la que queda.
    pub fn configurar_politica(&self, politica: &Politica) -> R<Politica> {
        let mut e = Escritor::nuevo();
        escribir_politica(&mut e, politica);
        let r = self.simple(operacion::CONFIGURAR_POLITICA, &e.en_bytes())?;
        Ok(leer_politica(&mut Lector::nuevo(&r.cuerpo))?)
    }

    pub fn estadisticas(&self) -> R<Estadisticas> {
        let r = self.simple(operacion::ESTADISTICAS, &[])?;
        Ok(Estadisticas::leer(&mut Lector::nuevo(&r.cuerpo))?)
    }
}
