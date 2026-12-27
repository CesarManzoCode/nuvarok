//! El protocolo del servicio `usuarios`: lo que viaja por los canales entre el
//! servicio y quienes le hablan. La forma en bytes de todo está aquí; la
//! comparten el servicio, su biblioteca cliente y cualquier programa que le
//! hable por el canal (zona protegida de la declaración).
//!
//! # Conexiones
//! Cada canal con el servicio es una **conexión** (`CanalLlamar`). Una conexión
//! nace **anónima** y no puede más que pedir otra anónima, entrar o cambiar la
//! contraseña de una cuenta cuya contraseña ya venció. Al **entrar** (nombre y
//! contraseña) la conexión pasa a tener una **sesión**: a partir de ahí la
//! conexión *es* ese usuario para el servicio y para quien le pregunte por ella
//! (ver `VERIFICAR`); nada de lo que el programa diga de sí mismo cuenta.
//! Una conexión de **testigo** (`TESTIGO`) es una conexión derivada de una
//! sesión que solo puede consultar (quién es, qué derechos tiene): es lo que
//! un programa entrega a otro servicio para que ese servicio decida con sus
//! derechos sin que el programa le dé su sesión.
//!
//! # Origen de los intentos
//! Cada conexión anónima lleva su **raíz**: la de la conexión de la que se
//! abrió con `ABRIR_CONEXION` (la primera es su propia raíz). Los intentos
//! fallidos de contraseña se cuentan por cuenta y por *origen*: la raíz de
//! la conexión más el texto de origen que el programa que abrió la conexión
//! diga en cada intento. Así lo que falla desde un origen no impide entrar
//! desde otro (ver `servicio.rs`).
//!
//! # Formato
//! Una petición es `operación: u32` y el cuerpo de la operación. Una respuesta
//! es [`CABECERA_RESPUESTA`] (16 bytes: `estado: i32`, `error: u32`,
//! `detalle: u64`) y lo que devuelve la operación; si `estado` o `error` no son
//! 0, lo que sigue es el texto completo del fallo (D-035). `estado` es 0 o
//! `-(Error)` del núcleo cuando la petición misma estaba mal. Todo es little
//! endian, con los campos y los largos que dicen las funciones de este módulo.

use alloc::string::String;
use alloc::vec::Vec;

use archivos::codec::{Escritor, Lector};
use biblioteca::Error;

use crate::errores::ErrorUsuarios;
use crate::modelo::{CambiosUsuario, NuevoUsuario, Politica, Sujeto};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "usuarios";
/// Nombre de la conexión con todos los permisos del servicio `archivos` en el
/// mensaje inicial (`papel::CANAL`).
pub const NOMBRE_ARCHIVOS: &str = "archivos";
/// Nombre de la conexión con la familia `plataforma`; puede faltar.
pub const NOMBRE_PLATAFORMA: &str = "plataforma";

/// Bytes de la cabecera de toda respuesta.
pub const CABECERA_RESPUESTA: usize = 16;

/// Los derechos con nombre que el propio servicio de usuarios usa. Cada
/// servicio decide los suyos con el mismo formato (`modelo::derecho_valido`).
pub mod derechos {
    /// Dar de alta, de baja y cambiar usuarios, grupos y derechos; fijar la
    /// contraseña de otros; ver la lista de cuentas y la política.
    pub const ADMINISTRAR: &str = "usuarios.administrar";
    /// Cambiar a otro usuario sin saber su contraseña (no sirve para el dueño
    /// de la máquina).
    pub const SUPLANTAR: &str = "usuarios.suplantar";
    /// Cambiar al dueño de la máquina sin saber su contraseña.
    pub const DUENO: &str = "maquina.dueno";
    /// Apagar o suspender la máquina (lo consulta quien lo hace).
    pub const APAGAR: &str = "maquina.apagar";
    /// Montar y desmontar volúmenes (lo consulta quien lo hace).
    pub const MONTAR: &str = "volumenes.montar";
}

/// Números de operación.
pub mod operacion {
    /// Otra conexión anónima con el servicio.
    pub const ABRIR_CONEXION: u32 = 1;
    /// Entrar: `nombre`, `contraseña`, [`origen`: texto] → `InfoSesion` y la
    /// conexión con `archivos`. El origen (hasta 64 bytes, sin caracteres de
    /// control) lo da quien abre la conexión para decir de dónde viene quien
    /// intenta entrar (una terminal, una dirección); con la raíz de la
    /// conexión forma el origen al que se le cuentan los intentos fallidos.
    pub const ENTRAR: u32 = 2;
    /// Cerrar la sesión de esta conexión.
    pub const SALIR: u32 = 3;
    /// Otra sesión (otra conexión con el servicio y otra con `archivos`) como otro
    /// usuario: `nombre`, `con_contraseña: bool`, `contraseña`, [`origen`: texto].
    pub const CAMBIAR_DE_USUARIO: u32 = 4;
    /// Quién soy: `InfoSesion` de esta conexión.
    pub const YO: u32 = 5;
    /// Una conexión de testigo de esta sesión.
    pub const TESTIGO: u32 = 6;
    /// Quién es la sesión de la conexión adjunta (y si tiene un derecho).
    pub const VERIFICAR: u32 = 7;
    /// Si esta conexión tiene un derecho.
    pub const TIENE_DERECHO: u32 = 8;
    /// Todos los derechos de esta conexión.
    pub const DERECHOS: u32 = 9;
    /// Cambiar la contraseña propia: `vieja`, `nueva`, [`opciones`: `contrasena::*`].
    pub const CAMBIAR_CONTRASENA: u32 = 10;
    /// Cambiar la contraseña de una cuenta sin sesión: `nombre`, `vieja`,
    /// `nueva`, [`opciones`: `contrasena::*`, [`origen`: texto]].
    pub const CAMBIAR_CONTRASENA_DE: u32 = 11;
    /// Fijar la contraseña de otro: `nombre`, `nueva`, [`opciones`:
    /// `contrasena::*`] (derecho de administrar).
    pub const FIJAR_CONTRASENA: u32 = 12;
    pub const ALTA_USUARIO: u32 = 20;
    pub const BAJA_USUARIO: u32 = 21;
    pub const CAMBIAR_USUARIO: u32 = 22;
    pub const LISTAR_USUARIOS: u32 = 23;
    pub const INFO_USUARIO: u32 = 24;
    pub const ALTA_GRUPO: u32 = 25;
    pub const BAJA_GRUPO: u32 = 26;
    pub const RENOMBRAR_GRUPO: u32 = 27;
    pub const AGREGAR_MIEMBRO: u32 = 28;
    pub const QUITAR_MIEMBRO: u32 = 29;
    pub const LISTAR_GRUPOS: u32 = 30;
    pub const INFO_GRUPO: u32 = 31;
    pub const DAR_DERECHO: u32 = 32;
    pub const QUITAR_DERECHO: u32 = 33;
    pub const POLITICA: u32 = 34;
    pub const CONFIGURAR_POLITICA: u32 = 35;
    pub const ESTADISTICAS: u32 = 36;
    // Huella. Van seguidas: el servicio las toma como rango. `cuenta` vacía o
    // ausente es la de la sesión; otra, solo el dueño de la máquina.
    /// Registrar una huella: `etiqueta`, `contraseña`, [`origen`, `cuenta`].
    pub const HUELLA_INSCRIBIR: u32 = 40;
    /// Cómo va la lectura de esta conexión → `EstadoHuella`; si dice
    /// `Entrado`, además `InfoSesion` y la conexión con `archivos`.
    pub const HUELLA_ESTADO: u32 = 41;
    /// [`cuenta`] → `activa`, y número, nombre y si vale para super sudo de cada una.
    pub const HUELLA_LISTAR: u32 = 42;
    /// `número`, [`cuenta`] → aviso (vacío si salió también del lector).
    pub const HUELLA_BORRAR: u32 = 43;
    /// Permitir o no entrar con huella: `activa`, `contraseña`, [`origen`].
    pub const HUELLA_ACTIVAR: u32 = 44;
    /// Sin sesión: `nombre`, [`origen`]; se sigue con `HUELLA_ESTADO`.
    pub const HUELLA_ENTRAR: u32 = 45;
    /// Abandonar la lectura de esta conexión.
    pub const HUELLA_CANCELAR: u32 = 46;
    /// `cuenta`, `si`: que sus huellas de ahora valgan o dejen de valer para
    /// el super sudo. Ponerlo, solo el dueño (lo pide `ancla` tras comprobar la
    /// llave); quitarlo, también la propia. Sin cuenta y con «no», todas.
    pub const HUELLA_SUPER_SUDO: u32 = 47;
    /// `cuenta`, [`origen`]: solo el dueño. Comprueba un dedo contra las que
    /// valen para super sudo, sin abrir sesión; se sigue con `HUELLA_ESTADO`.
    pub const HUELLA_COMPROBAR: u32 = 48;
}

/// Opciones al final del cuerpo de `CAMBIAR_CONTRASENA`,
/// `CAMBIAR_CONTRASENA_DE` y `FIJAR_CONTRASENA` (un `u32`; si falta es 0).
pub mod contrasena {
    /// Cierra las demás sesiones de ese usuario (y revoca sus conexiones con
    /// `archivos`): quien tenía la contraseña vieja ya no sigue dentro. La
    /// sesión de la conexión que lo pide, si es de ese usuario, sigue.
    pub const CERRAR_OTRAS_SESIONES: u32 = 1 << 0;
}

/// Lo que pide el alta de un usuario además de sus datos.
pub mod alta {
    /// Crear el directorio de inicio (con el dueño y el grupo del usuario).
    pub const CREAR_INICIO: u32 = 1 << 0;
}

/// Quién es la sesión de una conexión.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoSesion {
    /// Número de la sesión (distinto en cada entrada).
    pub sesion: u64,
    pub uid: u32,
    pub nombre: String,
    /// Grupo principal.
    pub gid: u32,
    /// Grupos adicionales (al entrar).
    pub grupos: Vec<u32>,
    pub dueno: bool,
    /// Si tiene el derecho que se preguntó (`VERIFICAR`, `TIENE_DERECHO`); si no
    /// se preguntó ninguno, `false`.
    pub tiene: bool,
}

/// Lo que se sabe de un usuario (nunca su contraseña derivada).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoUsuario {
    pub uid: u32,
    pub nombre: String,
    pub gid: u32,
    /// Grupos adicionales de ahora.
    pub grupos: Vec<u32>,
    pub inicio: String,
    pub entrada: String,
    pub completo: String,
    pub bloqueado: bool,
    pub dueno: bool,
    /// 0 = no tiene, 1 = marcada sin contraseña, 2 = tiene.
    pub contrasena: u8,
    pub cuenta_vence: i64,
    pub contrasena_vence: i64,
    pub vigencia_dias: u32,
    pub contrasena_cambiada: i64,
    pub fallos: u32,
    /// Milisegundos que faltan para que se acepten intentos (0 = ya).
    pub espera_restante_ms: u64,
    /// Derechos escritos en el usuario (no los de sus grupos).
    pub derechos: Vec<String>,
}

/// Lo que se sabe de un grupo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoGrupo {
    pub gid: u32,
    pub nombre: String,
    /// Miembros adicionales (números de usuario).
    pub miembros: Vec<u32>,
    pub derechos: Vec<String>,
}

/// Contadores del servicio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estadisticas {
    pub conexiones: u64,
    pub sesiones: u64,
    pub entradas: u64,
    pub entradas_fallidas: u64,
    pub esperas_impuestas: u64,
    pub contrasenas_cambiadas: u64,
    pub guardados: u64,
    pub peticiones: u64,
    /// Conexiones con `archivos` revocadas al cerrar una sesión.
    pub revocaciones: u64,
    /// Revocaciones que `archivos` no pudo hacer (se escriben completas por pantalla).
    pub revocaciones_fallidas: u64,
    /// Pares (cuenta, origen) con intentos fallidos anotados ahora mismo.
    pub origenes_anotados: u64,
}

/// En qué va una lectura de huella.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PasoHuella {
    /// El lector se está preparando.
    #[default]
    Esperando,
    PonerDedo,
    QuitarDedo,
    /// La toma no sirvió (`texto` dice qué hacer).
    Repetir,
    /// Terminó: la huella quedó registrada.
    Inscrita,
    /// El dedo coincide y falta abrir la sesión.
    Coincide,
    /// Terminó: la conexión ya tiene la sesión.
    Entrado,
    /// Terminó sin coincidir.
    NoCoincide,
    /// Terminó mal (`texto` dice por qué).
    Fallo,
}

const PASOS: [PasoHuella; 9] = [
    PasoHuella::Esperando,
    PasoHuella::PonerDedo,
    PasoHuella::QuitarDedo,
    PasoHuella::Repetir,
    PasoHuella::Inscrita,
    PasoHuella::Coincide,
    PasoHuella::Entrado,
    PasoHuella::NoCoincide,
    PasoHuella::Fallo,
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EstadoHuella {
    pub paso: PasoHuella,
    /// Tomas hechas de las que pide el registro.
    pub hechas: u16,
    pub total: u16,
    pub texto: String,
}

impl EstadoHuella {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u8(self.paso as u8);
        e.u16(self.hechas);
        e.u16(self.total);
        e.texto(&self.texto);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<EstadoHuella, Error> {
        let paso = *PASOS.get(usize::from(l.u8()?)).ok_or(Error::FormatoInvalido)?;
        Ok(EstadoHuella { paso, hechas: l.u16()?, total: l.u16()?, texto: l.cadena()? })
    }
}

// ---------------------------------------------------------------------------
// Codificación
// ---------------------------------------------------------------------------

fn lista_u32(e: &mut Escritor, v: &[u32]) {
    e.u32(v.len() as u32);
    for n in v {
        e.u32(*n);
    }
}

fn leer_lista_u32(l: &mut Lector<'_>) -> Result<Vec<u32>, Error> {
    let n = l.u32()? as usize;
    if n > l.quedan() / 4 {
        return Err(Error::FormatoInvalido);
    }
    (0..n).map(|_| l.u32()).collect()
}

fn lista_texto<'a>(e: &mut Escritor, v: impl ExactSizeIterator<Item = &'a String>) {
    e.u32(v.len() as u32);
    for t in v {
        e.texto(t);
    }
}

fn leer_lista_texto(l: &mut Lector<'_>) -> Result<Vec<String>, Error> {
    let n = l.u32()? as usize;
    if n > l.quedan() / 4 {
        return Err(Error::FormatoInvalido);
    }
    (0..n).map(|_| l.cadena()).collect()
}

impl InfoSesion {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u64(self.sesion);
        e.u32(self.uid);
        e.texto(&self.nombre);
        e.u32(self.gid);
        lista_u32(e, &self.grupos);
        e.booleano(self.dueno);
        e.booleano(self.tiene);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<InfoSesion, Error> {
        Ok(InfoSesion {
            sesion: l.u64()?,
            uid: l.u32()?,
            nombre: l.cadena()?,
            gid: l.u32()?,
            grupos: leer_lista_u32(l)?,
            dueno: l.booleano()?,
            tiene: l.booleano()?,
        })
    }
}

impl InfoUsuario {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.uid);
        e.texto(&self.nombre);
        e.u32(self.gid);
        lista_u32(e, &self.grupos);
        e.texto(&self.inicio);
        e.texto(&self.entrada);
        e.texto(&self.completo);
        e.booleano(self.bloqueado);
        e.booleano(self.dueno);
        e.u8(self.contrasena);
        e.i64(self.cuenta_vence);
        e.i64(self.contrasena_vence);
        e.u32(self.vigencia_dias);
        e.i64(self.contrasena_cambiada);
        e.u32(self.fallos);
        e.u64(self.espera_restante_ms);
        lista_texto(e, self.derechos.iter());
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<InfoUsuario, Error> {
        Ok(InfoUsuario {
            uid: l.u32()?,
            nombre: l.cadena()?,
            gid: l.u32()?,
            grupos: leer_lista_u32(l)?,
            inicio: l.cadena()?,
            entrada: l.cadena()?,
            completo: l.cadena()?,
            bloqueado: l.booleano()?,
            dueno: l.booleano()?,
            contrasena: l.u8()?,
            cuenta_vence: l.i64()?,
            contrasena_vence: l.i64()?,
            vigencia_dias: l.u32()?,
            contrasena_cambiada: l.i64()?,
            fallos: l.u32()?,
            espera_restante_ms: l.u64()?,
            derechos: leer_lista_texto(l)?,
        })
    }
}

impl InfoGrupo {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.gid);
        e.texto(&self.nombre);
        lista_u32(e, &self.miembros);
        lista_texto(e, self.derechos.iter());
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<InfoGrupo, Error> {
        Ok(InfoGrupo { gid: l.u32()?, nombre: l.cadena()?, miembros: leer_lista_u32(l)?, derechos: leer_lista_texto(l)? })
    }
}

impl Estadisticas {
    pub fn escribir(&self, e: &mut Escritor) {
        for n in [
            self.conexiones,
            self.sesiones,
            self.entradas,
            self.entradas_fallidas,
            self.esperas_impuestas,
            self.contrasenas_cambiadas,
            self.guardados,
            self.peticiones,
            self.revocaciones,
            self.revocaciones_fallidas,
            self.origenes_anotados,
        ] {
            e.u64(n);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Estadisticas, Error> {
        Ok(Estadisticas {
            conexiones: l.u64()?,
            sesiones: l.u64()?,
            entradas: l.u64()?,
            entradas_fallidas: l.u64()?,
            esperas_impuestas: l.u64()?,
            contrasenas_cambiadas: l.u64()?,
            guardados: l.u64()?,
            peticiones: l.u64()?,
            revocaciones: l.u64()?,
            revocaciones_fallidas: l.u64()?,
            origenes_anotados: l.u64()?,
        })
    }
}

pub fn escribir_politica(e: &mut Escritor, p: &Politica) {
    e.u32(p.intentos);
    e.u64(p.espera_inicial_ms);
    e.u64(p.espera_maxima_ms);
    e.u32(p.largo_minimo);
    e.u32(p.memoria_kib);
    e.u32(p.pasadas);
    e.u32(p.carriles);
}

pub fn leer_politica(l: &mut Lector<'_>) -> Result<Politica, Error> {
    Ok(Politica {
        intentos: l.u32()?,
        espera_inicial_ms: l.u64()?,
        espera_maxima_ms: l.u64()?,
        largo_minimo: l.u32()?,
        memoria_kib: l.u32()?,
        pasadas: l.u32()?,
        carriles: l.u32()?,
    })
}

pub fn escribir_nuevo_usuario(e: &mut Escritor, n: &NuevoUsuario, opciones: u32) {
    e.u32(opciones);
    e.texto(&n.nombre);
    e.booleano(n.uid.is_some());
    e.u32(n.uid.unwrap_or(0));
    e.booleano(n.gid.is_some());
    e.u32(n.gid.unwrap_or(0));
    e.texto(&n.inicio);
    e.texto(&n.entrada);
    e.texto(&n.completo);
    e.booleano(n.bloqueado);
    e.i64(n.cuenta_vence);
    e.u32(n.vigencia_dias);
}

pub fn leer_nuevo_usuario(l: &mut Lector<'_>) -> Result<(NuevoUsuario, u32), Error> {
    let opciones = l.u32()?;
    let nombre = l.cadena()?;
    let (hay_uid, uid) = (l.booleano()?, l.u32()?);
    let (hay_gid, gid) = (l.booleano()?, l.u32()?);
    Ok((
        NuevoUsuario {
            nombre,
            uid: hay_uid.then_some(uid),
            gid: hay_gid.then_some(gid),
            inicio: l.cadena()?,
            entrada: l.cadena()?,
            completo: l.cadena()?,
            bloqueado: l.booleano()?,
            cuenta_vence: l.i64()?,
            vigencia_dias: l.u32()?,
        },
        opciones,
    ))
}

/// Un campo opcional: una marca de presencia y el valor.
fn opcional<T>(e: &mut Escritor, v: &Option<T>, escribir: impl FnOnce(&mut Escritor, &T)) {
    e.booleano(v.is_some());
    if let Some(x) = v {
        escribir(e, x);
    }
}

fn leer_opcional<T>(l: &mut Lector<'_>, leer: impl FnOnce(&mut Lector<'_>) -> Result<T, Error>) -> Result<Option<T>, Error> {
    if l.booleano()? { Ok(Some(leer(l)?)) } else { Ok(None) }
}

pub fn escribir_cambios_usuario(e: &mut Escritor, c: &CambiosUsuario) {
    opcional(e, &c.nombre, |e, v| e.texto(v));
    opcional(e, &c.gid, |e, v| e.u32(*v));
    opcional(e, &c.inicio, |e, v| e.texto(v));
    opcional(e, &c.entrada, |e, v| e.texto(v));
    opcional(e, &c.completo, |e, v| e.texto(v));
    opcional(e, &c.bloqueado, |e, v| e.booleano(*v));
    opcional(e, &c.cuenta_vence, |e, v| e.i64(*v));
    opcional(e, &c.contrasena_vence, |e, v| e.i64(*v));
    opcional(e, &c.vigencia_dias, |e, v| e.u32(*v));
    opcional(e, &c.sin_contrasena, |e, v| e.booleano(*v));
    e.booleano(c.reiniciar_fallos);
}

pub fn leer_cambios_usuario(l: &mut Lector<'_>) -> Result<CambiosUsuario, Error> {
    Ok(CambiosUsuario {
        nombre: leer_opcional(l, |l| l.cadena())?,
        gid: leer_opcional(l, |l| l.u32())?,
        inicio: leer_opcional(l, |l| l.cadena())?,
        entrada: leer_opcional(l, |l| l.cadena())?,
        completo: leer_opcional(l, |l| l.cadena())?,
        bloqueado: leer_opcional(l, |l| l.booleano())?,
        cuenta_vence: leer_opcional(l, |l| l.i64())?,
        contrasena_vence: leer_opcional(l, |l| l.i64())?,
        vigencia_dias: leer_opcional(l, |l| l.u32())?,
        sin_contrasena: leer_opcional(l, |l| l.booleano())?,
        reiniciar_fallos: l.booleano()?,
    })
}

pub fn escribir_sujeto(e: &mut Escritor, s: &Sujeto) {
    match s {
        Sujeto::Usuario(n) => {
            e.u8(0);
            e.texto(n);
        }
        Sujeto::Grupo(n) => {
            e.u8(1);
            e.texto(n);
        }
    }
}

pub fn leer_sujeto(l: &mut Lector<'_>) -> Result<Sujeto, Error> {
    match l.u8()? {
        0 => Ok(Sujeto::Usuario(l.cadena()?)),
        1 => Ok(Sujeto::Grupo(l.cadena()?)),
        _ => Err(Error::FormatoInvalido),
    }
}

/// Una petición: la operación y su cuerpo.
pub fn peticion(operacion: u32, cuerpo: &[u8]) -> Vec<u8> {
    let mut e = Escritor::con_capacidad(4 + cuerpo.len());
    e.u32(operacion);
    e.crudo(cuerpo);
    e.en_bytes()
}

/// Una respuesta con la cabecera dada y el cuerpo.
fn con_cabecera(estado: i32, codigo: u32, detalle: u64, cuerpo: &[u8]) -> Vec<u8> {
    let mut e = Escritor::con_capacidad(CABECERA_RESPUESTA + cuerpo.len());
    e.i32(estado);
    e.u32(codigo);
    e.u64(detalle);
    e.crudo(cuerpo);
    e.en_bytes()
}

/// Una respuesta que salió bien.
pub fn respuesta_buena(cuerpo: &[u8]) -> Vec<u8> {
    con_cabecera(0, 0, 0, cuerpo)
}

/// Una respuesta con un error del servicio y el texto completo de qué falló.
pub fn respuesta_error(error: ErrorUsuarios, texto: &str) -> Vec<u8> {
    let (codigo, detalle) = error.codigo();
    let mut e = Escritor::nuevo();
    e.texto(texto);
    con_cabecera(0, codigo, detalle, &e.en_bytes())
}

/// Una respuesta con un error de la petición misma (mensaje mal formado,
/// operación que no existe), con el texto de qué estaba mal.
pub fn respuesta_sistema(error: Error, texto: &str) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.texto(texto);
    con_cabecera(-(error as i32), 0, 0, &e.en_bytes())
}
