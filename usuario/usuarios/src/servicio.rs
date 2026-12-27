//! El servicio `usuarios`: su estado, el bucle de eventos, las conexiones, las
//! sesiones y cada operación.
//!
//! Corre en **un solo hilo**: un puerto recibe lo que llega por todas las
//! conexiones y una petición se atiende entera antes de empezar la siguiente,
//! así que ni la base ni las sesiones llevan candados. Derivar una contraseña
//! (Argon2id) y esperar a `archivos` dentro de una petición detienen a las
//! demás mientras dura: es el costo de no tener estado compartido.
//!
//! # Quién es quién
//! La identidad de un programa es **la conexión que tiene**: una conexión con
//! sesión es ese usuario, y el servicio solo mira de qué conexión llegó la
//! petición. Para que otro servicio sepa quién es un programa sin darle su
//! sesión, el programa le entrega una conexión de **testigo**; el servicio
//! pregunta por ella a `usuarios` presentándola (`VERIFICAR`), y `usuarios`
//! la reconoce por el identificador que el núcleo le da a cada objeto (el del
//! otro extremo del canal, que es el que él tiene): nadie puede inventar uno
//! porque los identificadores no se repiten ni se eligen.
//!
//! # Intentos fallidos y esperas
//! Los intentos fallidos se cuentan **en memoria, por cuenta y por origen**
//! (ver `Intento` y `autenticar`), no en la base. Pasados los intentos que
//! dice la política, el origen que falló espera un tiempo que se duplica con
//! cada fallo de más hasta un tope; en ese tiempo no se acepta otro intento de
//! ese origen, pero **nadie queda fuera de la cuenta**: entrar con la
//! contraseña correcta desde otro origen funciona siempre. Es lo que impide
//! que quien conoce el nombre de una cuenta la bloquee a propósito.
//!
//! # Con `archivos`
//! El servicio recibe en su mensaje inicial **la conexión del dueño de la
//! máquina** con `archivos` y la usa para tres cosas, solo estas: preparar los
//! directorios (el de la base, `/inicio` y el de inicio de cada alta), dar la
//! sesión del dueño de la máquina y crear a partir de ella su **conexión
//! delegada** con la credencial del servicio (número 1), con la que guarda la
//! base y da la conexión de las sesiones de los demás usuarios. Una conexión
//! delegada no puede dar una credencial con todos los permisos ni delegar: así
//! el servicio no puede, ni por un error suyo, dar a un usuario común más que
//! la credencial que la base le da. Al cerrarse una sesión (salir, cerrar la
//! conexión, dar de baja o bloquear al usuario, cambiar su contraseña si se
//! pidió) el servicio **revoca** la conexión con `archivos` que le dio, con la
//! misma conexión que se la creó: aunque el programa conserve el canal, toda
//! operación por él falla con `Revocada`.

mod huella;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as ClienteArchivos;
use archivos::codec::{Escritor, Lector};
use biblioteca::canal::Peticion as PeticionCanal;
use biblioteca::interfaz::{TipoObjeto, modo_espera, senales};
use biblioteca::tiempo::pared;
use biblioteca::{Canal, Error, Manija, Puerto, eprintln, println};
use comun::archivos::{Cambios, Credencial, ErrorArchivos};

use crate::almacen::{Almacen, crear_directorios};
use crate::contrasenas;
use crate::errores::{ErrorUsuarios, Fallo, R, fallo, sin_grupo, sin_usuario};
use crate::modelo::{Base, Contrasena, GID_SERVICIO, MAX_CONTRASENA, Politica, UID_SERVICIO, Usuario};
use crate::protocolo::{
    Estadisticas, InfoGrupo, InfoSesion, InfoUsuario, alta, contrasena, derechos, escribir_politica, leer_cambios_usuario,
    leer_nuevo_usuario, leer_politica, leer_sujeto, operacion, respuesta_buena, respuesta_error, respuesta_sistema,
};

/// Las claves de conexión van desde aquí.
const BASE_CONEXION: u64 = 1 << 32;
/// Conexiones abiertas a la vez, como mucho.
const MAX_CONEXIONES: usize = 4096;
/// Bytes del texto de origen de un intento, como mucho.
const MAX_ORIGEN: usize = 64;
/// Pares (cuenta, origen) con intentos fallidos que se anotan a la vez, como
/// mucho; al pasarse se olvida el más viejo.
const MAX_ORIGENES_ANOTADOS: usize = 4096;
/// Tiempo sin fallos tras el cual un origen empieza de nuevo (1 hora).
const OLVIDO_DE_FALLOS_MS: i64 = 3_600_000;
/// Bytes de una respuesta de lista, como mucho (el mensaje cabe en 64 KiB).
const MAX_LISTA: usize = 32 * 1024;

/// Cómo arranca el servicio.
#[derive(Clone, Debug)]
pub struct Configuracion {
    /// Directorio de la base en `archivos`.
    pub ruta_base: String,
    /// Directorio donde van los directorios de inicio por omisión.
    pub ruta_inicios: String,
    /// Nombre que lleva el dueño de la máquina al crear una base nueva.
    pub nombre_dueno: String,
    pub politica: Politica,
}

impl Configuracion {
    pub fn predeterminada() -> Configuracion {
        Configuracion {
            ruta_base: String::from("/sistema/usuarios"),
            ruta_inicios: String::from("/inicio"),
            nombre_dueno: String::from("dueno"),
            politica: Politica::PREDETERMINADA,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    /// Una conexión común: anónima o con sesión.
    Normal,
    /// Una conexión derivada de una sesión que solo consulta.
    Testigo,
}

struct Conexion {
    canal: Canal,
    tipo: Tipo,
    sesion: Option<u64>,
    /// La conexión de la que viene (la primera es su propia raíz): con el
    /// texto de origen de cada intento forma el origen de los fallos.
    raiz: u64,
    /// Identificador del objeto de este extremo del canal (el que tiene el
    /// servicio); el del otro extremo es el que el programa presenta.
    extremo: u64,
}

/// Una sesión: un usuario que entró.
#[derive(Clone)]
struct Sesion {
    id: u64,
    uid: u32,
    nombre: String,
    gid: u32,
    grupos: Vec<u32>,
    dueno: bool,
    /// La clave que `archivos` dio a la conexión de esta sesión (para revocarla).
    clave_archivos: u64,
    /// Si esa conexión la creó la del dueño de la máquina (y no la delegada).
    por_dueno: bool,
}

/// Los intentos fallidos de una cuenta desde un origen.
struct Intento {
    fallos: u32,
    /// Hasta cuándo (ms desde 1970) no se acepta otro intento de este origen.
    hasta_ms: i64,
    /// El último fallo (ms desde 1970).
    ultimo_ms: i64,
}

/// Lo que sale mal en una petición: un fallo del servicio o una petición mal hecha.
enum Mal {
    Usuarios(Fallo),
    Sistema(Error, String),
}

impl From<Fallo> for Mal {
    fn from(f: Fallo) -> Mal {
        Mal::Usuarios(f)
    }
}

impl From<Error> for Mal {
    fn from(e: Error) -> Mal {
        Mal::Sistema(e, String::from("la petición está mal formada (le faltan bytes o trae un valor que no existe)"))
    }
}

type RS<T> = Result<T, Mal>;

/// Lo que devuelve una operación.
struct Salida {
    cuerpo: Vec<u8>,
    manijas: Vec<Manija>,
}

impl Salida {
    fn vacia() -> Salida {
        Salida { cuerpo: Vec::new(), manijas: Vec::new() }
    }

    fn con(e: Escritor) -> Salida {
        Salida { cuerpo: e.en_bytes(), manijas: Vec::new() }
    }
}

/// Una lista con su siguiente página.
const FIN_DE_LISTA: u32 = u32::MAX;

/// El servicio.
pub struct Servicio {
    puerto: Puerto,
    conexiones: BTreeMap<u64, Conexion>,
    siguiente_conexion: u64,
    /// Identificador del extremo del servicio → clave de la conexión.
    por_extremo: BTreeMap<u64, u64>,
    sesiones: BTreeMap<u64, Sesion>,
    siguiente_sesion: u64,
    base: Base,
    /// Intentos fallidos por (nombre, origen); solo en memoria.
    intentos: BTreeMap<(String, String), Intento>,
    almacen: Almacen,
    /// La conexión del dueño de la máquina con `archivos` (ver el comentario del módulo).
    dueno: ClienteArchivos,
    config: Configuracion,
    est: Estadisticas,
    /// La huella como otra forma de entrar (`huella.rs`).
    huellas: huella::Huellas,
}

fn ahora_ms() -> i64 {
    pared().div_euclid(1_000_000)
}

fn texto_de_archivos(e: impl core::fmt::Display) -> String {
    format!("{}", e)
}

impl Servicio {
    /// Prepara el servicio: comprueba la conexión del dueño, deja el directorio
    /// de la base, crea su propia conexión delegada, carga la base (o crea la del
    /// dueño de la máquina si no hay) y atiende `canal` como primera conexión.
    pub fn nuevo(canal: Canal, archivos: Canal, config: Configuracion) -> Result<Servicio, String> {
        let dueno = ClienteArchivos::nuevo(archivos);
        let (cred, _) = dueno.credencial().map_err(|e| format!("pedir la credencial de la conexión con archivos: {}", e))?;
        if !cred.todos_los_permisos {
            return Err(String::from(
                "la conexión con archivos que recibió no es la del dueño de la máquina (todos los permisos): sin ella no puede dar sesiones ni guardar su base",
            ));
        }
        Almacen::preparar_directorio(&dueno, &config.ruta_base)?;
        let credencial_servicio = Credencial::nueva(UID_SERVICIO, GID_SERVICIO);
        let delegada = dueno
            .crear_conexion(&credencial_servicio, ClienteArchivos::DELEGAR)
            .map_err(|e| format!("crear la conexión delegada con archivos: {}", e))?;
        let almacen = Almacen::nuevo(delegada, &config.ruta_base);
        let ahora_s = ahora_ms().div_euclid(1000);
        let puerto = Puerto::crear().map_err(|e| format!("PuertoCrear: {} ({:?})", e.nombre(), e))?;
        let mut s = Servicio {
            puerto,
            conexiones: BTreeMap::new(),
            siguiente_conexion: 1,
            por_extremo: BTreeMap::new(),
            sesiones: BTreeMap::new(),
            siguiente_sesion: 1,
            base: Base { usuarios: Vec::new(), grupos: Vec::new(), siguiente_uid: 0, siguiente_gid: 0, politica: config.politica },
            intentos: BTreeMap::new(),
            almacen,
            dueno,
            config,
            est: Estadisticas::default(),
            huellas: huella::Huellas::nuevas(),
        };
        match s.almacen.cargar()? {
            Some(mut base) => {
                if base.asegurar_servicio() {
                    println!("usuarios: la base no tenía la cuenta del servicio («{}», número {}): la agregó", crate::modelo::NOMBRE_SERVICIO, UID_SERVICIO);
                    s.almacen.guardar(&base)?;
                    s.est.guardados += 1;
                }
                println!(
                    "usuarios: base cargada de «{}»: {} usuarios y {} grupos; política: {} intentos, espera de {} ms hasta {} ms, contraseñas de {} bytes o más, Argon2id de {} KiB, {} pasadas y {} carriles",
                    s.almacen.ruta(),
                    base.usuarios.len(),
                    base.grupos.len(),
                    base.politica.intentos,
                    base.politica.espera_inicial_ms,
                    base.politica.espera_maxima_ms,
                    base.politica.largo_minimo,
                    base.politica.memoria_kib,
                    base.politica.pasadas,
                    base.politica.carriles
                );
                s.base = base;
            }
            None => {
                let mut base = Base::inicial(&s.config.nombre_dueno, ahora_s).map_err(|f| format!("{}", f))?;
                base.politica = s.config.politica;
                base.politica.validar().map_err(|f| format!("la política de arranque no sirve: {}", f.texto))?;
                s.almacen.guardar(&base)?;
                s.est.guardados += 1;
                let donde = match s.almacen.formato_del_volumen() {
                    Some(f) if f == "memoria" => String::from("en lo temporal de archivos (formato memoria: se pierde al apagar la máquina)"),
                    Some(f) => format!("en un volumen de formato {}", f),
                    None => String::from("en archivos"),
                };
                println!(
                    "usuarios: no había base de usuarios en «{}»: creó la del dueño de la máquina «{}» (usuario número 0, grupo 0, sin contraseña porque se marcó así: póngale una) {}",
                    s.almacen.ruta(),
                    s.config.nombre_dueno,
                    donde
                );
                s.base = base;
            }
        }
        s.huellas.deposito = crate::huella::Deposito::cargar(&s.almacen);
        if let Err(e) = &s.huellas.deposito {
            eprintln!("usuarios: no se pudieron cargar las huellas: {}", e);
        }
        crear_directorios(&s.dueno, &s.config.ruta_inicios, 0o755)?;
        if let Some(d) = s.base.dueno().cloned() {
            if let Err(e) = s.crear_inicio(&d) {
                eprintln!("usuarios: no se pudo crear el directorio de inicio del dueño de la máquina: {}", e);
            }
        }
        s.registrar_conexion(canal, Tipo::Normal, None, None)
            .map_err(|e| format!("registrar la primera conexión: {} ({:?})", e.nombre(), e))?;
        Ok(s)
    }

    /// El estado de la base (para quien integra el servicio).
    pub fn base(&self) -> &Base {
        &self.base
    }

    // ---- Bucle -----------------------------------------------------------

    /// Atiende para siempre. Si el puerto falla, lo escribe completo y
    /// devuelve `-(Error)`.
    pub fn atender(&mut self) -> i64 {
        loop {
            match self.puerto.esperar_varios(64, self.plazo_huella()) {
                Ok(paquetes) => {
                    for p in paquetes {
                        if p.clave >= BASE_CONEXION {
                            self.atender_conexion(p.clave);
                        }
                    }
                    self.atender_huella();
                }
                Err(Error::PlazoVencido) => self.atender_huella(),
                Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("usuarios: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
        }
    }

    /// Registra una conexión; `raiz` es la conexión de la que viene (`None`: es
    /// su propia raíz).
    fn registrar_conexion(&mut self, canal: Canal, tipo: Tipo, sesion: Option<u64>, raiz: Option<u64>) -> Result<u64, Error> {
        let extremo = canal.info()?.id;
        let clave = BASE_CONEXION + self.siguiente_conexion;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_conexion += 1;
        self.por_extremo.insert(extremo, clave);
        self.conexiones.insert(clave, Conexion { canal, tipo, sesion, raiz: raiz.unwrap_or(clave), extremo });
        self.est.conexiones += 1;
        Ok(clave)
    }

    /// Cierra una conexión; si era la de una sesión, cierra la sesión.
    fn cerrar_conexion(&mut self, clave: u64) {
        let _ = self.puerto.cancelar_espera(clave);
        let Some(c) = self.conexiones.remove(&clave) else { return };
        self.olvidar_huella_de(clave);
        self.por_extremo.remove(&c.extremo);
        if c.tipo == Tipo::Normal {
            if let Some(s) = c.sesion {
                self.cerrar_sesion(s);
            }
        }
    }

    /// Termina una sesión: sus testigos se cierran (quien los tenga ve el
    /// canal cerrado) y la conexión que la tenía vuelve a ser anónima.
    fn cerrar_sesion(&mut self, id: u64) {
        let Some(sesion) = self.sesiones.remove(&id) else { return };
        self.revocar_archivos(&sesion);
        let testigos: Vec<u64> =
            self.conexiones.iter().filter(|(_, c)| c.tipo == Tipo::Testigo && c.sesion == Some(id)).map(|(k, _)| *k).collect();
        for t in testigos {
            self.cerrar_conexion(t);
        }
        for c in self.conexiones.values_mut() {
            if c.sesion == Some(id) {
                c.sesion = None;
            }
        }
    }

    /// Revoca la conexión con `archivos` que se dio a una sesión, con la
    /// conexión que se la creó: desde ahí el programa que la conserve solo
    /// recibe `Revocada`, y lo que tenía abierto o mapeado se cierra. Si
    /// `archivos` no puede, lo dice completo (D-035) y lo cuenta.
    fn revocar_archivos(&mut self, s: &Sesion) {
        let r = if s.por_dueno { self.dueno.revocar_clave(s.clave_archivos) } else { self.almacen.cliente().revocar_clave(s.clave_archivos) };
        match r {
            Ok(_) => self.est.revocaciones += 1,
            Err(e) => {
                self.est.revocaciones_fallidas += 1;
                eprintln!(
                    "usuarios: no se pudo revocar la conexión con archivos de la sesión {} de «{}» (clave {}): {}; el programa que la tenga sigue pudiendo usarla",
                    s.id,
                    s.nombre,
                    s.clave_archivos,
                    texto_de_archivos(e)
                );
            }
        }
    }

    /// Cierra todas las sesiones de un usuario (se dio de baja o se bloqueó).
    fn cerrar_sesiones_de(&mut self, uid: u32) {
        self.cerrar_otras_sesiones_de(uid, None);
    }

    /// Cierra las sesiones de un usuario menos `excepto`.
    fn cerrar_otras_sesiones_de(&mut self, uid: u32, excepto: Option<u64>) {
        let ids: Vec<u64> = self.sesiones.values().filter(|s| s.uid == uid && Some(s.id) != excepto).map(|s| s.id).collect();
        for id in ids {
            self.cerrar_sesion(id);
        }
    }

    /// El texto de origen de un intento (lo que viene al final de la
    /// petición, si viene) y el origen completo con la raíz de la conexión.
    fn leer_origen(&self, clave: u64, l: &mut Lector<'_>) -> R<String> {
        let etiqueta = if l.quedan() >= 4 { l.texto().map_err(|_| fallo(ErrorUsuarios::Invalido, String::from("el origen no es texto")))? } else { "" };
        if etiqueta.len() > MAX_ORIGEN || etiqueta.chars().any(|c| c.is_control()) {
            return Err(fallo(ErrorUsuarios::Invalido, format!("el origen del intento pasa de {} bytes o trae caracteres de control", MAX_ORIGEN)));
        }
        let raiz = self.conexiones.get(&clave).map(|c| c.raiz).unwrap_or(clave);
        Ok(format!("{}/{}", raiz, etiqueta))
    }

    /// Las opciones de contraseña que vienen al final de la petición (0 si no vienen).
    fn leer_opciones(l: &mut Lector<'_>) -> R<u32> {
        if l.quedan() >= 4 { l.u32().map_err(|_| fallo(ErrorUsuarios::Invalido, String::from("opciones mal formadas"))) } else { Ok(0) }
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(conexion) = self.conexiones.get(&clave) else { return };
            match conexion.canal.leer_peticion() {
                Ok(p) => self.atender_peticion(clave, p),
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("usuarios: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            }
        }
    }

    fn atender_peticion(&mut self, clave: u64, mut peticion: PeticionCanal) {
        self.est.peticiones += 1;
        let id = peticion.id;
        let mut manijas = core::mem::take(&mut peticion.manijas);
        let resultado = self.ejecutar(clave, &peticion.datos, &mut manijas);
        let (bytes, a_mover) = match resultado {
            Ok(s) => (respuesta_buena(&s.cuerpo), s.manijas),
            Err(Mal::Usuarios(f)) => (respuesta_error(f.error, &f.texto), Vec::new()),
            Err(Mal::Sistema(e, texto)) => (respuesta_sistema(e, &texto), Vec::new()),
        };
        drop(manijas);
        let Some(conexion) = self.conexiones.get(&clave) else { return };
        if a_mover.is_empty() {
            let _ = conexion.canal.responder(id, &bytes);
        } else if let Err(e) = conexion.canal.responder_con_manijas(id, &bytes, a_mover) {
            // Las manijas vuelven en el error y se cierran al soltarlas.
            eprintln!("usuarios: no se pudo responder con manijas: {} ({:?})", e.error.nombre(), e.error);
        }
    }

    // ---- Ayudas ----------------------------------------------------------

    fn sesion_de(&self, clave: u64) -> R<Sesion> {
        let id = self.conexiones.get(&clave).and_then(|c| c.sesion);
        id.and_then(|id| self.sesiones.get(&id)).cloned().ok_or_else(|| {
            fallo(ErrorUsuarios::SinSesion, String::from("esta conexión no tiene sesión: hay que entrar primero (nombre y contraseña)"))
        })
    }

    fn exigir(&self, s: &Sesion, derecho: &str) -> R<()> {
        if self.base.tiene_derecho(s.uid, derecho) {
            Ok(())
        } else {
            Err(fallo(ErrorUsuarios::SinDerecho, format!("«{}» no tiene el derecho «{}»", s.nombre, derecho)))
        }
    }

    /// Lo que solo puede quien es el dueño de la máquina o tiene el derecho de serlo.
    fn exigir_dueno(&self, s: &Sesion, que: &str) -> R<()> {
        if self.base.tiene_derecho(s.uid, derechos::DUENO) {
            Ok(())
        } else {
            Err(fallo(
                ErrorUsuarios::SinDerecho,
                format!("«{}» no es el dueño de la máquina ni tiene el derecho «{}», que hace falta para {}", s.nombre, derechos::DUENO, que),
            ))
        }
    }

    /// Si dar a alguien este grupo le da el derecho de ser el dueño.
    fn grupo_da_dueno(&self, gid: u32) -> bool {
        self.base.grupo_por_numero(gid).is_some_and(|g| g.derechos.contains(derechos::DUENO))
    }

    fn info_sesion(&self, s: &Sesion, tiene: bool) -> InfoSesion {
        InfoSesion { sesion: s.id, uid: s.uid, nombre: s.nombre.clone(), gid: s.gid, grupos: s.grupos.clone(), dueno: s.dueno, tiene }
    }

    fn info_usuario(&self, u: &Usuario, ahora: i64) -> InfoUsuario {
        let (fallos, espera_restante_ms) = self.fallos_de(&u.nombre, ahora);
        InfoUsuario {
            uid: u.uid,
            nombre: u.nombre.clone(),
            gid: u.gid,
            grupos: self.base.grupos_adicionales(u.uid),
            inicio: u.inicio.clone(),
            entrada: u.entrada.clone(),
            completo: u.completo.clone(),
            bloqueado: u.bloqueado,
            dueno: u.dueno,
            contrasena: match u.contrasena {
                Contrasena::Ninguna => 0,
                Contrasena::SinContrasena => 1,
                Contrasena::Derivada(_) => 2,
            },
            cuenta_vence: u.cuenta_vence,
            contrasena_vence: u.contrasena_vence,
            vigencia_dias: u.vigencia_dias,
            contrasena_cambiada: u.contrasena_cambiada,
            fallos,
            espera_restante_ms,
            derechos: u.derechos.iter().cloned().collect(),
        }
    }

    /// Cambia la base y la guarda; si no se puede guardar, la base no cambia.
    fn modificar<T>(&mut self, f: impl FnOnce(&mut Base) -> R<T>) -> R<T> {
        let mut nueva = self.base.clone();
        let r = f(&mut nueva)?;
        self.almacen
            .guardar(&nueva)
            .map_err(|e| fallo(ErrorUsuarios::Almacen, format!("no se pudo guardar la base de usuarios (el cambio no se hizo): {}", e)))?;
        self.est.guardados += 1;
        self.base = nueva;
        Ok(r)
    }

    /// Cambia la base y trata de guardarla, pero el cambio vale aunque no se
    /// pueda guardar (la renovación de una derivación, que no cambia nada de
    /// lo que el usuario ve); si no se guarda, lo dice completo.
    fn modificar_sin_falta(&mut self, f: impl FnOnce(&mut Base)) {
        f(&mut self.base);
        let copia = self.base.clone();
        match self.almacen.guardar(&copia) {
            Ok(()) => self.est.guardados += 1,
            Err(e) => eprintln!("usuarios: no se pudo guardar la base de usuarios; lo anotado queda solo en memoria: {}", e),
        }
    }

    /// Crea el directorio de inicio de un usuario, de su dueño y su grupo, con
    /// la conexión del dueño de la máquina.
    fn crear_inicio(&self, u: &Usuario) -> Result<(), String> {
        if u.inicio.is_empty() || u.inicio == "/" {
            return Ok(());
        }
        if let Some(pos) = u.inicio.rfind('/') {
            let padre = &u.inicio[..pos];
            if !padre.is_empty() {
                crear_directorios(&self.dueno, padre, 0o755)?;
            }
        }
        match self.dueno.crear_directorio(&u.inicio, 0o700) {
            Ok(()) => {
                let cambios = Cambios { dueno: Some(u.uid), grupo: Some(u.gid), ..Cambios::NINGUNO };
                self.dueno
                    .cambiar(&u.inicio, &cambios, false)
                    .map(|_| ())
                    .map_err(|e| format!("dejar «{}» de «{}»: {}", u.inicio, u.nombre, texto_de_archivos(e)))
            }
            Err(e) if e.es(ErrorArchivos::YaExiste) => Ok(()),
            Err(e) => Err(format!("crear el directorio de inicio «{}»: {}", u.inicio, texto_de_archivos(e))),
        }
    }

    fn contrasena_nueva(&self, nueva: &[u8], de: &str) -> R<String> {
        let minimo = self.base.politica.largo_minimo.max(1);
        if (nueva.len() as u64) < u64::from(minimo) {
            return Err(fallo(
                ErrorUsuarios::ContrasenaCorta(minimo),
                format!("la contraseña nueva de «{}» tiene {} bytes y el mínimo es {}", de, nueva.len(), minimo),
            ));
        }
        if nueva.len() > MAX_CONTRASENA {
            return Err(fallo(ErrorUsuarios::Invalido, format!("la contraseña pasa de {} bytes", MAX_CONTRASENA)));
        }
        contrasenas::derivar(nueva, &self.base.politica.parametros()).map_err(|e| fallo(ErrorUsuarios::Derivacion, format!("{}", e)))
    }

    // ---- Autenticar ------------------------------------------------------

    /// Los fallos que hay anotados de una cuenta, de todos los orígenes, y lo
    /// que le falta a la espera más larga (lo que ve quien administra).
    fn fallos_de(&self, nombre: &str, ahora: i64) -> (u32, u64) {
        let desde = (String::from(nombre), String::new());
        let mut fallos = 0u32;
        let mut espera = 0i64;
        for ((n, _), i) in self.intentos.range(desde..) {
            if n != nombre {
                break;
            }
            if ahora - i.ultimo_ms > OLVIDO_DE_FALLOS_MS {
                continue;
            }
            fallos = fallos.saturating_add(i.fallos);
            espera = espera.max(i.hasta_ms - ahora);
        }
        (fallos, espera.max(0) as u64)
    }

    /// Borra los intentos fallidos de una cuenta, de todos los orígenes.
    fn olvidar_fallos_de(&mut self, nombre: &str) {
        self.intentos.retain(|(n, _), _| n != nombre);
    }

    /// Anota un intento fallido de `nombre` desde `origen`. Con los intentos
    /// que dice la política ya hechos, pone la espera: la inicial, que se
    /// duplica con cada fallo de más hasta la máxima.
    fn anotar_fallo(&mut self, nombre: &str, origen: &str, ahora: i64) {
        let politica = self.base.politica;
        let clave = (String::from(nombre), String::from(origen));
        if !self.intentos.contains_key(&clave) && self.intentos.len() >= MAX_ORIGENES_ANOTADOS {
            // Se olvida lo más viejo: lo que se pierde es una cuenta de fallos, no una puerta.
            let viejo = self.intentos.iter().min_by_key(|(_, i)| i.ultimo_ms).map(|(k, _)| k.clone());
            if let Some(k) = viejo {
                self.intentos.remove(&k);
            }
        }
        let i = self.intentos.entry(clave).or_insert(Intento { fallos: 0, hasta_ms: 0, ultimo_ms: ahora });
        if ahora - i.ultimo_ms > OLVIDO_DE_FALLOS_MS {
            i.fallos = 0;
            i.hasta_ms = 0;
        }
        i.fallos = i.fallos.saturating_add(1);
        i.ultimo_ms = ahora;
        if i.fallos >= politica.intentos {
            let exceso = (i.fallos - politica.intentos).min(20);
            let espera = politica.espera_inicial_ms.saturating_mul(1u64 << exceso).min(politica.espera_maxima_ms);
            i.hasta_ms = ahora.saturating_add(espera as i64);
            self.est.esperas_impuestas += 1;
        }
        self.est.origenes_anotados = self.intentos.len() as u64;
    }

    /// Comprueba nombre y contraseña, con la espera por intentos fallidos
    /// **del origen**, y devuelve el número del usuario. `permitir_vencida`: no
    /// negar por la contraseña vencida (para poder cambiarla).
    ///
    /// Por qué así: una espera por cuenta, la misma para todos, deja que
    /// cualquiera que sepa el nombre de una cuenta la bloquee a propósito y
    /// deje fuera a su dueño. Aquí la espera es del par (cuenta, origen): quien
    /// falla repetidamente se frena a sí mismo (la espera crece con cada fallo
    /// hasta un tope y no se acepta otro intento suyo mientras dura, ni cuenta
    /// ni agranda la espera), y el dueño que entra con la contraseña correcta
    /// desde otro origen no espera nada. Los nombres que no existen se anotan
    /// igual, así la espera no dice qué cuentas hay. Un intento acertado borra
    /// los fallos de su propio origen y de ningún otro.
    fn autenticar(&mut self, nombre: &str, contrasena: &[u8], permitir_vencida: bool, origen: &str) -> R<u32> {
        let ahora = ahora_ms();
        let parametros = self.base.politica.parametros();
        let credenciales = || fallo(ErrorUsuarios::Credenciales, String::from("nombre o contraseña incorrectos"));
        if nombre.len() > crate::modelo::MAX_NOMBRE {
            // No es un nombre que pueda existir: se gasta lo mismo y no se anota (no hay dónde).
            contrasenas::gastar_el_tiempo_de_una_verificacion(contrasena, &parametros);
            self.est.entradas_fallidas += 1;
            return Err(credenciales());
        }
        let clave = (String::from(nombre), String::from(origen));
        if let Some(i) = self.intentos.get(&clave) {
            if ahora - i.ultimo_ms > OLVIDO_DE_FALLOS_MS {
                self.intentos.remove(&clave);
            } else if i.hasta_ms > ahora {
                let restante = (i.hasta_ms - ahora) as u64;
                return Err(fallo(
                    ErrorUsuarios::Esperar(restante),
                    format!(
                        "demasiados intentos fallidos con «{}» desde este origen: no se acepta otro de aquí hasta dentro de {} ms (otro origen no espera)",
                        nombre, restante
                    ),
                ));
            }
        }
        let Some(u) = self.base.usuario(nombre).cloned() else {
            // Mismo gasto que una verificación de verdad: no sirve para descubrir qué usuarios hay.
            contrasenas::gastar_el_tiempo_de_una_verificacion(contrasena, &parametros);
            self.est.entradas_fallidas += 1;
            self.anotar_fallo(nombre, origen, ahora);
            return Err(credenciales());
        };
        let correcta = match &u.contrasena {
            Contrasena::SinContrasena => true,
            Contrasena::Ninguna => {
                contrasenas::gastar_el_tiempo_de_una_verificacion(contrasena, &parametros);
                false
            }
            Contrasena::Derivada(h) => contrasenas::verificar(contrasena, h)
                .map_err(|e| fallo(ErrorUsuarios::Derivacion, format!("la contraseña guardada de «{}» no se puede comprobar: {}", u.nombre, e)))?,
        };
        if !correcta {
            self.est.entradas_fallidas += 1;
            self.anotar_fallo(nombre, origen, ahora);
            return Err(credenciales());
        }
        self.intentos.remove(&clave);
        self.est.origenes_anotados = self.intentos.len() as u64;
        if u.bloqueado {
            return Err(fallo(ErrorUsuarios::CuentaBloqueada, format!("la cuenta «{}» está bloqueada", u.nombre)));
        }
        let ahora_s = ahora.div_euclid(1000);
        if u.cuenta_vence != 0 && ahora_s >= u.cuenta_vence {
            return Err(fallo(ErrorUsuarios::CuentaVencida, format!("la cuenta «{}» venció (segundo {} desde 1970)", u.nombre, u.cuenta_vence)));
        }
        if !permitir_vencida && u.contrasena_vence != 0 && ahora_s >= u.contrasena_vence {
            return Err(fallo(
                ErrorUsuarios::ContrasenaVencida,
                format!("la contraseña de «{}» venció: cámbiela con el cambio de contraseña de una cuenta sin sesión", u.nombre),
            ));
        }
        // Una contraseña derivada con otros parámetros se vuelve a derivar con los de ahora.
        if let Contrasena::Derivada(h) = &u.contrasena {
            if contrasenas::necesita_renovar(h, &parametros) {
                match contrasenas::derivar(contrasena, &parametros) {
                    Ok(nueva) => {
                        let (nombre, cambiada) = (u.nombre.clone(), u.contrasena_cambiada);
                        self.modificar_sin_falta(|b| {
                            if let Some(x) = b.usuarios.iter_mut().find(|x| x.nombre == nombre) {
                                x.contrasena = Contrasena::Derivada(nueva);
                                x.contrasena_cambiada = cambiada;
                            }
                        });
                    }
                    Err(e) => eprintln!("usuarios: no se pudo renovar la derivación de la contraseña de «{}»: {}", u.nombre, e),
                }
            }
        }
        Ok(u.uid)
    }

    /// Abre una sesión para el usuario: pide a `archivos` su conexión.
    fn abrir_sesion(&mut self, uid: u32) -> R<(Sesion, Canal)> {
        let credencial = self.base.credencial(uid)?;
        let u = self.base.usuario_por_numero(uid).cloned().ok_or_else(|| sin_usuario(&format!("número {}", uid)))?;
        let por_dueno = credencial.todos_los_permisos;
        let cliente = if por_dueno { self.dueno.crear_conexion(&credencial, 0) } else { self.almacen.cliente().crear_conexion(&credencial, 0) };
        let cliente = cliente.map_err(|e| {
            fallo(ErrorUsuarios::Archivos, format!("el servicio de archivos no dio la conexión de «{}»: {}", u.nombre, texto_de_archivos(e)))
        })?;
        let id = self.siguiente_sesion;
        self.siguiente_sesion += 1;
        let s = Sesion {
            id,
            uid,
            nombre: u.nombre,
            gid: u.gid,
            grupos: self.base.grupos_adicionales(uid),
            dueno: u.dueno,
            clave_archivos: cliente.clave(),
            por_dueno,
        };
        self.sesiones.insert(id, s.clone());
        self.est.entradas += 1;
        Ok((s, cliente.en_canal()))
    }

    /// Una conexión nueva con el servicio para entregar a un programa.
    fn nueva_conexion(&mut self, tipo: Tipo, sesion: Option<u64>, raiz: Option<u64>) -> R<Manija> {
        if self.conexiones.len() >= MAX_CONEXIONES {
            return Err(fallo(ErrorUsuarios::Invalido, format!("ya hay {} conexiones, el máximo", MAX_CONEXIONES)));
        }
        let (mio, suyo) = Canal::crear().map_err(|e| fallo(ErrorUsuarios::Invalido, format!("CanalCrear: {} ({:?})", e.nombre(), e)))?;
        self.registrar_conexion(suyo, tipo, sesion, raiz)
            .map_err(|e| fallo(ErrorUsuarios::Invalido, format!("registrar la conexión: {} ({:?})", e.nombre(), e)))?;
        Ok(mio.en_manija())
    }

    // ---- Operaciones -----------------------------------------------------

    fn ejecutar(&mut self, clave: u64, datos: &[u8], manijas: &mut Vec<biblioteca::canal::ManijaRecibida>) -> RS<Salida> {
        let mut l = Lector::nuevo(datos);
        let op = l.u32()?;
        let tipo = self.conexiones.get(&clave).map(|c| c.tipo).ok_or(Error::NoEncontrado)?;
        if tipo == Tipo::Testigo && !matches!(op, operacion::YO | operacion::TIENE_DERECHO | operacion::DERECHOS) {
            return Err(fallo(
                ErrorUsuarios::SinDerecho,
                String::from("una conexión de testigo solo puede preguntar quién es y qué derechos tiene la sesión"),
            )
            .into());
        }
        match op {
            operacion::ABRIR_CONEXION => {
                let raiz = self.conexiones.get(&clave).map(|c| c.raiz);
                let m = self.nueva_conexion(Tipo::Normal, None, raiz)?;
                Ok(Salida { cuerpo: Vec::new(), manijas: alloc::vec![m] })
            }
            operacion::ENTRAR => self.op_entrar(clave, &mut l),
            operacion::SALIR => {
                let s = self.sesion_de(clave)?;
                self.cerrar_sesion(s.id);
                Ok(Salida::vacia())
            }
            operacion::CAMBIAR_DE_USUARIO => self.op_cambiar_de_usuario(clave, &mut l),
            operacion::YO => {
                let s = self.sesion_de(clave)?;
                let mut e = Escritor::nuevo();
                self.info_sesion(&s, false).escribir(&mut e);
                Ok(Salida::con(e))
            }
            operacion::TESTIGO => {
                let s = self.sesion_de(clave)?;
                let m = self.nueva_conexion(Tipo::Testigo, Some(s.id), None)?;
                Ok(Salida { cuerpo: Vec::new(), manijas: alloc::vec![m] })
            }
            operacion::VERIFICAR => self.op_verificar(&mut l, manijas),
            operacion::TIENE_DERECHO => {
                let s = self.sesion_de(clave)?;
                let d = l.texto()?;
                let mut e = Escritor::nuevo();
                self.info_sesion(&s, self.base.tiene_derecho(s.uid, d)).escribir(&mut e);
                Ok(Salida::con(e))
            }
            operacion::DERECHOS => {
                let s = self.sesion_de(clave)?;
                let mut e = Escritor::nuevo();
                e.booleano(s.dueno);
                let propios = self.base.derechos_escritos(s.uid);
                e.u32(propios.len() as u32);
                for d in &propios {
                    e.texto(d);
                }
                Ok(Salida::con(e))
            }
            operacion::CAMBIAR_CONTRASENA => {
                let s = self.sesion_de(clave)?;
                let (vieja, nueva) = (l.trozo()?, l.trozo()?);
                let opciones = Servicio::leer_opciones(&mut l)?;
                let origen = self.leer_origen(clave, &mut l)?;
                let uid = self.cambiar_contrasena(&s.nombre, vieja, nueva, &origen)?;
                if opciones & contrasena::CERRAR_OTRAS_SESIONES != 0 {
                    self.cerrar_otras_sesiones_de(uid, Some(s.id));
                }
                Ok(Salida::vacia())
            }
            operacion::CAMBIAR_CONTRASENA_DE => {
                let nombre = l.texto()?;
                let (vieja, nueva) = (l.trozo()?, l.trozo()?);
                let opciones = Servicio::leer_opciones(&mut l)?;
                let origen = self.leer_origen(clave, &mut l)?;
                let uid = self.cambiar_contrasena(nombre, vieja, nueva, &origen)?;
                if opciones & contrasena::CERRAR_OTRAS_SESIONES != 0 {
                    // La sesión de quien lo pide, si es de ese usuario, sigue.
                    let propia = self.conexiones.get(&clave).and_then(|c| c.sesion).filter(|id| self.sesiones.get(id).is_some_and(|s| s.uid == uid));
                    self.cerrar_otras_sesiones_de(uid, propia);
                }
                Ok(Salida::vacia())
            }
            operacion::FIJAR_CONTRASENA => self.op_fijar_contrasena(clave, &mut l),
            operacion::ALTA_USUARIO => self.op_alta_usuario(clave, &mut l),
            operacion::BAJA_USUARIO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let nombre = l.texto()?;
                let uid = self.modificar(|b| b.baja_usuario(nombre))?;
                self.olvidar_fallos_de(nombre);
                self.cerrar_sesiones_de(uid);
                self.baja_huellas(uid);
                Ok(Salida::vacia())
            }
            operacion::CAMBIAR_USUARIO => self.op_cambiar_usuario(clave, &mut l),
            operacion::LISTAR_USUARIOS => self.op_listar_usuarios(clave, &mut l),
            operacion::INFO_USUARIO => {
                let s = self.sesion_de(clave)?;
                let nombre = l.texto()?;
                if s.nombre != nombre {
                    self.exigir(&s, derechos::ADMINISTRAR)?;
                }
                let u = self.base.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?;
                let mut e = Escritor::nuevo();
                self.info_usuario(u, ahora_ms()).escribir(&mut e);
                Ok(Salida::con(e))
            }
            operacion::ALTA_GRUPO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let nombre = l.texto()?;
                let gid = if l.booleano()? { Some(l.u32()?) } else { None };
                let gid = self.modificar(|b| b.alta_grupo(nombre, gid))?;
                let mut e = Escritor::nuevo();
                e.u32(gid);
                Ok(Salida::con(e))
            }
            operacion::BAJA_GRUPO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let nombre = l.texto()?;
                self.modificar(|b| b.baja_grupo(nombre))?;
                Ok(Salida::vacia())
            }
            operacion::RENOMBRAR_GRUPO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let (nombre, nuevo) = (l.texto()?, l.texto()?);
                self.modificar(|b| b.renombrar_grupo(nombre, nuevo))?;
                Ok(Salida::vacia())
            }
            operacion::AGREGAR_MIEMBRO | operacion::QUITAR_MIEMBRO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let (grupo, usuario) = (l.texto()?, l.texto()?);
                if op == operacion::AGREGAR_MIEMBRO {
                    if self.base.grupo(grupo).is_some_and(|g| self.grupo_da_dueno(g.gid)) {
                        self.exigir_dueno(&s, "agregar miembros a un grupo que da el derecho de ser el dueño")?;
                    }
                    self.modificar(|b| b.agregar_miembro(grupo, usuario))?;
                } else {
                    self.modificar(|b| b.quitar_miembro(grupo, usuario))?;
                }
                Ok(Salida::vacia())
            }
            operacion::LISTAR_GRUPOS => self.op_listar_grupos(clave, &mut l),
            operacion::INFO_GRUPO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let nombre = l.texto()?;
                let g = self.base.grupo(nombre).ok_or_else(|| sin_grupo(nombre))?;
                let mut e = Escritor::nuevo();
                InfoGrupo {
                    gid: g.gid,
                    nombre: g.nombre.clone(),
                    miembros: g.miembros.iter().copied().collect(),
                    derechos: g.derechos.iter().cloned().collect(),
                }
                .escribir(&mut e);
                Ok(Salida::con(e))
            }
            operacion::DAR_DERECHO | operacion::QUITAR_DERECHO => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let sujeto = leer_sujeto(&mut l)?;
                let derecho = l.texto()?;
                if op == operacion::DAR_DERECHO {
                    if derecho == derechos::DUENO {
                        self.exigir_dueno(&s, "dar el derecho de ser el dueño")?;
                    }
                    self.modificar(|b| b.dar_derecho(&sujeto, derecho))?;
                } else {
                    self.modificar(|b| b.quitar_derecho(&sujeto, derecho))?;
                }
                Ok(Salida::vacia())
            }
            operacion::POLITICA => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let mut e = Escritor::nuevo();
                escribir_politica(&mut e, &self.base.politica);
                Ok(Salida::con(e))
            }
            operacion::CONFIGURAR_POLITICA => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let p = leer_politica(&mut l)?;
                p.validar()?;
                self.modificar(|b| {
                    b.politica = p;
                    Ok(())
                })?;
                let mut e = Escritor::nuevo();
                escribir_politica(&mut e, &self.base.politica);
                Ok(Salida::con(e))
            }
            operacion::ESTADISTICAS => {
                let s = self.sesion_de(clave)?;
                self.exigir(&s, derechos::ADMINISTRAR)?;
                let mut est = self.est;
                est.sesiones = self.sesiones.len() as u64;
                est.conexiones = self.conexiones.len() as u64;
                let mut e = Escritor::nuevo();
                est.escribir(&mut e);
                Ok(Salida::con(e))
            }
            operacion::HUELLA_INSCRIBIR..=operacion::HUELLA_COMPROBAR => self.op_huella(clave, op, &mut l),
            _ => Err(Mal::Sistema(Error::NoSoportado, format!("la operación {} no existe", op))),
        }
    }

    fn op_entrar(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        if self.conexiones.get(&clave).and_then(|c| c.sesion).is_some() {
            return Err(fallo(ErrorUsuarios::YaHaySesion, String::from("esta conexión ya tiene una sesión: salga primero o use cambiar de usuario")).into());
        }
        let nombre = l.texto()?;
        let contrasena = l.trozo()?;
        let origen = self.leer_origen(clave, l)?;
        if contrasena.len() > MAX_CONTRASENA {
            return Err(fallo(ErrorUsuarios::Invalido, format!("la contraseña pasa de {} bytes", MAX_CONTRASENA)).into());
        }
        let uid = self.autenticar(nombre, contrasena, false, &origen)?;
        let (s, archivos) = self.abrir_sesion(uid)?;
        if let Some(c) = self.conexiones.get_mut(&clave) {
            c.sesion = Some(s.id);
        }
        let mut e = Escritor::nuevo();
        self.info_sesion(&s, false).escribir(&mut e);
        Ok(Salida { cuerpo: e.en_bytes(), manijas: alloc::vec![archivos.en_manija()] })
    }

    fn op_cambiar_de_usuario(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let actual = self.sesion_de(clave)?;
        let nombre = l.texto()?;
        let con_contrasena = l.booleano()?;
        let contrasena = l.trozo()?;
        let origen = self.leer_origen(clave, l)?;
        if contrasena.len() > MAX_CONTRASENA {
            return Err(fallo(ErrorUsuarios::Invalido, format!("la contraseña pasa de {} bytes", MAX_CONTRASENA)).into());
        }
        let uid = if con_contrasena {
            self.autenticar(nombre, contrasena, false, &origen)?
        } else {
            // Sin contraseña hace falta un permiso explícito en la base: el de
            // suplantar, o el de ser el dueño si el destino es el dueño.
            let destino = self.base.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?.clone();
            if destino.dueno {
                self.exigir_dueno(&actual, "tomar la sesión del dueño de la máquina sin su contraseña")?;
            } else {
                self.exigir(&actual, derechos::SUPLANTAR)?;
            }
            if destino.bloqueado {
                return Err(fallo(ErrorUsuarios::CuentaBloqueada, format!("la cuenta «{}» está bloqueada", destino.nombre)).into());
            }
            if destino.cuenta_vence != 0 && ahora_ms().div_euclid(1000) >= destino.cuenta_vence {
                return Err(fallo(ErrorUsuarios::CuentaVencida, format!("la cuenta «{}» venció", destino.nombre)).into());
            }
            destino.uid
        };
        let (s, archivos) = self.abrir_sesion(uid)?;
        let raiz = self.conexiones.get(&clave).map(|c| c.raiz);
        let nueva = match self.nueva_conexion(Tipo::Normal, Some(s.id), raiz) {
            Ok(m) => m,
            Err(f) => {
                // La sesión no llegó a nadie: se cierra y se revoca lo que ya se creó en archivos.
                self.cerrar_sesion(s.id);
                return Err(f.into());
            }
        };
        let mut e = Escritor::nuevo();
        self.info_sesion(&s, false).escribir(&mut e);
        Ok(Salida { cuerpo: e.en_bytes(), manijas: alloc::vec![nueva, archivos.en_manija()] })
    }

    /// Quién es la sesión de la conexión que se presenta; el otro extremo del
    /// canal que llega es el que tiene el servicio.
    fn op_verificar(&mut self, l: &mut Lector<'_>, manijas: &mut Vec<biblioteca::canal::ManijaRecibida>) -> RS<Salida> {
        let pregunta = if l.booleano()? { Some(l.cadena()?) } else { None };
        let presentada = manijas.pop().ok_or(Error::ArgumentoInvalido)?;
        if presentada.tipo != Some(TipoObjeto::Canal) {
            return Err(Mal::Sistema(Error::TipoIncorrecto, String::from("lo que se presentó no es un canal")));
        }
        let info = presentada.manija.info()?;
        let clave = self.por_extremo.get(&info.id_relacionado).copied().ok_or_else(|| {
            fallo(
                ErrorUsuarios::NoExiste,
                String::from("el canal que se presentó no es una conexión de este servicio: no se sabe quién es"),
            )
        })?;
        let sesion = self.sesion_de(clave)?;
        let tiene = pregunta.as_deref().is_some_and(|d| self.base.tiene_derecho(sesion.uid, d));
        let mut e = Escritor::nuevo();
        self.info_sesion(&sesion, tiene).escribir(&mut e);
        Ok(Salida::con(e))
    }

    /// Cambia la contraseña de `nombre` (con la vieja) y devuelve su número.
    fn cambiar_contrasena(&mut self, nombre: &str, vieja: &[u8], nueva: &[u8], origen: &str) -> R<u32> {
        if vieja.len() > MAX_CONTRASENA {
            return Err(fallo(ErrorUsuarios::Invalido, format!("la contraseña pasa de {} bytes", MAX_CONTRASENA)));
        }
        let uid = self.autenticar(nombre, vieja, true, origen)?;
        let derivada = self.contrasena_nueva(nueva, nombre)?;
        let ahora_s = ahora_ms().div_euclid(1000);
        let n = self.base.usuario_por_numero(uid).map(|u| u.nombre.clone()).unwrap_or_default();
        self.modificar(|b| b.fijar_contrasena(&n, derivada, ahora_s))?;
        self.est.contrasenas_cambiadas += 1;
        Ok(uid)
    }

    fn op_fijar_contrasena(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir(&s, derechos::ADMINISTRAR)?;
        let nombre = l.texto()?;
        let nueva = l.trozo()?;
        let opciones = Servicio::leer_opciones(l)?;
        let destino = self.base.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?;
        let uid = destino.uid;
        if destino.dueno {
            self.exigir_dueno(&s, "fijar la contraseña del dueño de la máquina")?;
        }
        let derivada = self.contrasena_nueva(nueva, nombre)?;
        let ahora_s = ahora_ms().div_euclid(1000);
        self.modificar(|b| b.fijar_contrasena(nombre, derivada, ahora_s))?;
        self.est.contrasenas_cambiadas += 1;
        // Quien administra fijó la contraseña: se acabaron los fallos anotados de la cuenta.
        self.olvidar_fallos_de(nombre);
        if opciones & contrasena::CERRAR_OTRAS_SESIONES != 0 {
            let propia = Some(s.id).filter(|_| s.uid == uid);
            self.cerrar_otras_sesiones_de(uid, propia);
        }
        Ok(Salida::vacia())
    }

    fn op_alta_usuario(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir(&s, derechos::ADMINISTRAR)?;
        let (nuevo, opciones) = leer_nuevo_usuario(l)?;
        if nuevo.gid.is_some_and(|g| self.grupo_da_dueno(g)) {
            self.exigir_dueno(&s, "dar de alta a alguien en un grupo que da el derecho de ser el dueño")?;
        }
        let nombre = nuevo.nombre.clone();
        let uid = self.modificar(|b| b.alta_usuario(nuevo))?;
        let mut aviso = String::new();
        if opciones & alta::CREAR_INICIO != 0 {
            if let Some(u) = self.base.usuario(&nombre).cloned() {
                if let Err(e) = self.crear_inicio(&u) {
                    aviso = format!("el usuario «{}» quedó dado de alta, pero no se pudo crear su directorio de inicio: {}", nombre, e);
                }
            }
        }
        let mut e = Escritor::nuevo();
        e.u32(uid);
        e.texto(&aviso);
        Ok(Salida::con(e))
    }

    fn op_cambiar_usuario(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir(&s, derechos::ADMINISTRAR)?;
        let nombre = l.texto()?;
        let cambios = leer_cambios_usuario(l)?;
        let destino = self.base.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?.clone();
        if destino.dueno {
            self.exigir_dueno(&s, "cambiar los datos del dueño de la máquina")?;
        }
        if cambios.gid.is_some_and(|g| self.grupo_da_dueno(g)) {
            self.exigir_dueno(&s, "poner de principal un grupo que da el derecho de ser el dueño")?;
        }
        let bloquea = cambios.bloqueado == Some(true);
        let reinicia = cambios.reiniciar_fallos;
        self.modificar(|b| b.cambiar_usuario(nombre, cambios))?;
        if reinicia {
            self.olvidar_fallos_de(nombre);
        }
        if bloquea {
            self.cerrar_sesiones_de(destino.uid);
        }
        Ok(Salida::vacia())
    }

    fn op_listar_usuarios(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir(&s, derechos::ADMINISTRAR)?;
        let desde = l.u32()?;
        let ahora = ahora_ms();
        let mut ordenados: Vec<&Usuario> = self.base.usuarios.iter().filter(|u| u.uid >= desde).collect();
        ordenados.sort_by_key(|u| u.uid);
        let mut cuerpo = Escritor::nuevo();
        let mut cantidad = 0u32;
        let mut siguiente = FIN_DE_LISTA;
        for u in ordenados {
            if cuerpo.largo() > MAX_LISTA {
                siguiente = u.uid;
                break;
            }
            self.info_usuario(u, ahora).escribir(&mut cuerpo);
            cantidad += 1;
        }
        let mut e = Escritor::nuevo();
        e.u32(siguiente);
        e.u32(cantidad);
        e.crudo(&cuerpo.en_bytes());
        Ok(Salida::con(e))
    }

    fn op_listar_grupos(&mut self, clave: u64, l: &mut Lector<'_>) -> RS<Salida> {
        let s = self.sesion_de(clave)?;
        self.exigir(&s, derechos::ADMINISTRAR)?;
        let desde = l.u32()?;
        let mut ordenados: Vec<_> = self.base.grupos.iter().filter(|g| g.gid >= desde).collect();
        ordenados.sort_by_key(|g| g.gid);
        let mut cuerpo = Escritor::nuevo();
        let mut cantidad = 0u32;
        let mut siguiente = FIN_DE_LISTA;
        for g in ordenados {
            if cuerpo.largo() > MAX_LISTA {
                siguiente = g.gid;
                break;
            }
            InfoGrupo {
                gid: g.gid,
                nombre: g.nombre.clone(),
                miembros: g.miembros.iter().copied().collect(),
                derechos: g.derechos.iter().cloned().collect(),
            }
            .escribir(&mut cuerpo);
            cantidad += 1;
        }
        let mut e = Escritor::nuevo();
        e.u32(siguiente);
        e.u32(cantidad);
        e.crudo(&cuerpo.en_bytes());
        Ok(Salida::con(e))
    }
}
