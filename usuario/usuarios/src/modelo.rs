//! La base de usuarios y grupos en memoria, y las reglas que la mantienen
//! coherente. No sabe de archivos ni de canales: el servicio la carga con
//! `formato`, la cambia con estos métodos y la guarda con `almacen`.
//!
//! # Reglas
//! - Los **números** de usuario y de grupo son únicos. Los que se dan solos
//!   salen de un contador que solo sube y se guarda con la base (`siguiente`):
//!   un número que fue de alguien que se dio de baja no se vuelve a dar solo,
//!   para que los archivos que dejó no pasen a ser de otra persona.
//! - Los **nombres** son únicos (de usuarios entre sí y de grupos entre sí) y
//!   válidos: 1 a 32 caracteres, minúsculas, dígitos, `_`, `-` y `.`, y no
//!   empiezan con dígito, `-` ni `.`.
//! - Los grupos adicionales de un usuario **no se guardan en el usuario**: son
//!   los grupos que lo tienen entre sus miembros (cada dato vive en un solo
//!   lugar). El grupo principal no necesita listarlo.
//! - Hay **un solo dueño de la máquina**, marcado en su usuario. No se da de
//!   baja ni se bloquea; tiene todos los derechos con nombre.
//! - La cuenta del **servicio** (`usuarios`, número 1 de usuario y de grupo)
//!   existe siempre, bloqueada y sin contraseña: es la identidad con la que el
//!   servicio guarda su propia base.
//! - Una cuenta **sin contraseña** solo existe si se marcó `SinContrasena`;
//!   una cuenta con `Ninguna` no puede entrar con contraseña.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::Credencial;

use crate::errores::{ErrorUsuarios, R, fallo, sin_grupo, sin_usuario};

/// Número de usuario y de grupo de la cuenta del servicio.
pub const UID_SERVICIO: u32 = 1;
pub const GID_SERVICIO: u32 = 1;
/// Nombre de la cuenta (y del grupo) del servicio.
pub const NOMBRE_SERVICIO: &str = "usuarios";
/// Desde aquí se dan solos los números de las cuentas comunes; los de abajo
/// quedan para cuentas del sistema (se piden a mano).
pub const PRIMER_NUMERO_COMUN: u32 = 1000;
/// Largos máximos.
pub const MAX_NOMBRE: usize = 32;
/// Bytes de una contraseña, como mucho.
pub const MAX_CONTRASENA: usize = 1024;
pub const MAX_COMPLETO: usize = 128;
pub const MAX_RUTA: usize = 1024;
pub const MAX_DERECHO: usize = 64;
pub const MAX_DERECHOS: usize = 256;
/// Segundos de un día.
const DIA: i64 = 86_400;

/// Lo que se sabe de la contraseña de una cuenta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Contrasena {
    /// No tiene: no puede entrar con contraseña (ni sin ella).
    Ninguna,
    /// Se marcó a propósito que entre sin contraseña.
    SinContrasena,
    /// La derivación guardada (`contrasenas.rs`).
    Derivada(String),
}

/// Un usuario.
#[derive(Clone, Debug)]
pub struct Usuario {
    pub uid: u32,
    pub nombre: String,
    /// Grupo principal.
    pub gid: u32,
    /// Directorio de inicio.
    pub inicio: String,
    /// Programa de entrada (el que se arranca al entrar; vacío = ninguno).
    pub entrada: String,
    pub completo: String,
    pub bloqueado: bool,
    /// El dueño de la máquina.
    pub dueno: bool,
    pub contrasena: Contrasena,
    /// Segundos desde 1970 en que la cuenta deja de servir (0 = nunca).
    pub cuenta_vence: i64,
    /// Segundos desde 1970 desde los que la contraseña hay que cambiarla (0 = nunca).
    pub contrasena_vence: i64,
    /// Días que dura una contraseña nueva (0 = no vence sola).
    pub vigencia_dias: u32,
    /// Segundos desde 1970 del último cambio de contraseña (0 = nunca).
    pub contrasena_cambiada: i64,
    /// Derechos con nombre propios del usuario.
    pub derechos: BTreeSet<String>,
}

/// Un grupo.
#[derive(Clone, Debug)]
pub struct Grupo {
    pub gid: u32,
    pub nombre: String,
    /// Números de los usuarios miembros (además de quienes lo tienen de principal).
    pub miembros: BTreeSet<u32>,
    pub derechos: BTreeSet<String>,
}

/// La base entera.
#[derive(Clone, Debug)]
pub struct Base {
    pub usuarios: Vec<Usuario>,
    pub grupos: Vec<Grupo>,
    /// Desde dónde se dan solos los números (suben, no se reutilizan).
    pub siguiente_uid: u32,
    pub siguiente_gid: u32,
    /// La política de intentos y de contraseñas: se guarda con la base y
    /// sobrevive a reiniciar el servicio.
    pub politica: Politica,
}

/// De quién es un derecho.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sujeto {
    Usuario(String),
    Grupo(String),
}

/// Lo que pide un alta de usuario.
#[derive(Clone, Debug, Default)]
pub struct NuevoUsuario {
    pub nombre: String,
    /// Número elegido; `None` = el siguiente libre.
    pub uid: Option<u32>,
    /// Grupo principal; `None` = se crea un grupo propio con el nombre del usuario.
    pub gid: Option<u32>,
    /// Vacío = `/inicio/<nombre>`.
    pub inicio: String,
    pub entrada: String,
    pub completo: String,
    pub bloqueado: bool,
    pub cuenta_vence: i64,
    pub vigencia_dias: u32,
}

/// Los cambios que se piden a un usuario; lo que está en `None` no cambia.
#[derive(Clone, Debug, Default)]
pub struct CambiosUsuario {
    pub nombre: Option<String>,
    pub gid: Option<u32>,
    pub inicio: Option<String>,
    pub entrada: Option<String>,
    pub completo: Option<String>,
    pub bloqueado: Option<bool>,
    pub cuenta_vence: Option<i64>,
    pub contrasena_vence: Option<i64>,
    pub vigencia_dias: Option<u32>,
    /// Marcar o desmarcar la cuenta como «sin contraseña».
    pub sin_contrasena: Option<bool>,
    /// Borrar los intentos fallidos y las esperas (los lleva el servicio en
    /// memoria, por origen; la base no los guarda).
    pub reiniciar_fallos: bool,
}

/// La política de intentos y de contraseñas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Politica {
    /// Intentos fallidos seguidos que se aceptan antes de pedir espera.
    pub intentos: u32,
    /// La primera espera, en ms; cada intento fallido más la duplica.
    pub espera_inicial_ms: u64,
    /// Lo más que se espera, en ms.
    pub espera_maxima_ms: u64,
    /// Largo mínimo de una contraseña nueva, en bytes.
    pub largo_minimo: u32,
    pub memoria_kib: u32,
    pub pasadas: u32,
    pub carriles: u32,
}

impl Politica {
    pub const PREDETERMINADA: Politica = Politica {
        intentos: 5,
        espera_inicial_ms: 10_000,
        espera_maxima_ms: 900_000,
        largo_minimo: 8,
        memoria_kib: 19_456,
        pasadas: 2,
        carriles: 1,
    };

    /// Comprueba que una política sirve.
    pub fn validar(&self) -> R<()> {
        let mal = |t: &str| Err(fallo(ErrorUsuarios::Invalido, String::from(t)));
        if self.intentos < 1 {
            return mal("los intentos antes de la espera son 1 o más");
        }
        if self.espera_inicial_ms == 0 || self.espera_maxima_ms < self.espera_inicial_ms {
            return mal("la espera inicial es de más de 0 ms y la máxima no es menor que ella");
        }
        if self.largo_minimo as usize > MAX_CONTRASENA {
            return mal("el largo mínimo de contraseña pasa del máximo que se acepta (1024 bytes)");
        }
        if self.carriles < 1
            || self.carriles > 16
            || self.pasadas < 1
            || self.pasadas > 64
            || self.memoria_kib < 8 * self.carriles
            || self.memoria_kib > (1 << 20)
        {
            return mal("los parámetros de Argon2 no sirven (1 a 16 carriles, 1 a 64 pasadas, de 8 KiB por carril a 1 GiB)");
        }
        Ok(())
    }

    pub fn parametros(&self) -> crate::argon2::Parametros {
        crate::argon2::Parametros { memoria_kib: self.memoria_kib, pasadas: self.pasadas, carriles: self.carriles }
    }
}

/// Si `n` es un nombre válido de usuario o de grupo.
pub fn nombre_valido(n: &str) -> bool {
    let b = n.as_bytes();
    if b.is_empty() || b.len() > MAX_NOMBRE {
        return false;
    }
    if !(b[0].is_ascii_lowercase() || b[0] == b'_') {
        return false;
    }
    b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.'))
}

/// Si `n` es un nombre válido de derecho: lo que cada servicio decide, con
/// minúsculas, dígitos, `.`, `-` y `_` (por ejemplo `maquina.apagar`).
pub fn derecho_valido(n: &str) -> bool {
    let b = n.as_bytes();
    if b.is_empty() || b.len() > MAX_DERECHO {
        return false;
    }
    if !b[0].is_ascii_lowercase() {
        return false;
    }
    b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.'))
}

fn texto_valido(t: &str, maximo: usize) -> bool {
    t.len() <= maximo && t.chars().all(|c| !c.is_control())
}

fn ruta_valida(t: &str) -> bool {
    texto_valido(t, MAX_RUTA) && (t.is_empty() || t.starts_with('/'))
}

impl Base {
    /// La base con la que arranca una máquina sin ninguna: el dueño de la
    /// máquina (número 0, grupo propio 0, sin contraseña marcada como tal) y la
    /// cuenta del servicio.
    pub fn inicial(nombre_dueno: &str, ahora_s: i64) -> R<Base> {
        if !nombre_valido(nombre_dueno) || nombre_dueno == NOMBRE_SERVICIO {
            return Err(fallo(
                ErrorUsuarios::NombreInvalido,
                format!("«{}» no sirve de nombre del dueño de la máquina", nombre_dueno),
            ));
        }
        let mut b = Base {
            usuarios: Vec::new(),
            grupos: Vec::new(),
            siguiente_uid: PRIMER_NUMERO_COMUN,
            siguiente_gid: PRIMER_NUMERO_COMUN,
            politica: Politica::PREDETERMINADA,
        };
        b.grupos.push(Grupo { gid: 0, nombre: String::from(nombre_dueno), miembros: BTreeSet::new(), derechos: BTreeSet::new() });
        b.usuarios.push(Usuario {
            uid: 0,
            nombre: String::from(nombre_dueno),
            gid: 0,
            inicio: format!("/inicio/{}", nombre_dueno),
            entrada: String::new(),
            completo: String::from("Dueño de la máquina"),
            bloqueado: false,
            dueno: true,
            contrasena: Contrasena::SinContrasena,
            cuenta_vence: 0,
            contrasena_vence: 0,
            vigencia_dias: 0,
            contrasena_cambiada: ahora_s,
            derechos: BTreeSet::new(),
        });
        b.asegurar_servicio();
        Ok(b)
    }

    /// Agrega la cuenta del servicio si falta. Devuelve si la agregó.
    pub fn asegurar_servicio(&mut self) -> bool {
        let mut agregada = false;
        if !self.grupos.iter().any(|g| g.gid == GID_SERVICIO) {
            self.grupos.push(Grupo {
                gid: GID_SERVICIO,
                nombre: String::from(NOMBRE_SERVICIO),
                miembros: BTreeSet::new(),
                derechos: BTreeSet::new(),
            });
            agregada = true;
        }
        if !self.usuarios.iter().any(|u| u.uid == UID_SERVICIO) {
            self.usuarios.push(Usuario {
                uid: UID_SERVICIO,
                nombre: String::from(NOMBRE_SERVICIO),
                gid: GID_SERVICIO,
                inicio: String::from("/"),
                entrada: String::new(),
                completo: String::from("Servicio de usuarios"),
                bloqueado: true,
                dueno: false,
                contrasena: Contrasena::Ninguna,
                cuenta_vence: 0,
                contrasena_vence: 0,
                vigencia_dias: 0,
                contrasena_cambiada: 0,
                derechos: BTreeSet::new(),
            });
            agregada = true;
        }
        agregada
    }

    /// Comprueba todas las reglas de la base; el texto dice la primera que
    /// no se cumple.
    pub fn validar(&self) -> Result<(), String> {
        let mut uids = BTreeSet::new();
        let mut nombres = BTreeSet::new();
        let mut duenos = 0;
        for u in &self.usuarios {
            if !nombre_valido(&u.nombre) {
                return Err(format!("el nombre de usuario «{}» no es válido", u.nombre));
            }
            if u.uid == u32::MAX {
                return Err(format!("el usuario «{}» tiene el número {}, que no se admite", u.nombre, u.uid));
            }
            if !uids.insert(u.uid) {
                return Err(format!("el número de usuario {} está repetido", u.uid));
            }
            if !nombres.insert(u.nombre.as_str()) {
                return Err(format!("el nombre de usuario «{}» está repetido", u.nombre));
            }
            if !self.grupos.iter().any(|g| g.gid == u.gid) {
                return Err(format!("el usuario «{}» tiene de principal el grupo {}, que no existe", u.nombre, u.gid));
            }
            if !ruta_valida(&u.inicio) || !ruta_valida(&u.entrada) || !texto_valido(&u.completo, MAX_COMPLETO) {
                return Err(format!("el usuario «{}» tiene un directorio, un programa o un nombre completo que no sirve", u.nombre));
            }
            if u.dueno {
                duenos += 1;
                if u.bloqueado {
                    return Err(format!("el dueño de la máquina «{}» está bloqueado", u.nombre));
                }
            }
            for d in &u.derechos {
                if !derecho_valido(d) {
                    return Err(format!("el usuario «{}» tiene el derecho «{}», que no es un nombre válido", u.nombre, d));
                }
            }
        }
        if duenos != 1 {
            return Err(format!("tiene que haber un dueño de la máquina y hay {}", duenos));
        }
        let mut gids = BTreeSet::new();
        let mut gnombres = BTreeSet::new();
        for g in &self.grupos {
            if !nombre_valido(&g.nombre) {
                return Err(format!("el nombre de grupo «{}» no es válido", g.nombre));
            }
            if g.gid == u32::MAX {
                return Err(format!("el grupo «{}» tiene el número {}, que no se admite", g.nombre, g.gid));
            }
            if !gids.insert(g.gid) {
                return Err(format!("el número de grupo {} está repetido", g.gid));
            }
            if !gnombres.insert(g.nombre.as_str()) {
                return Err(format!("el nombre de grupo «{}» está repetido", g.nombre));
            }
            for m in &g.miembros {
                if !uids.contains(m) {
                    return Err(format!("el grupo «{}» tiene de miembro al usuario {}, que no existe", g.nombre, m));
                }
            }
            for d in &g.derechos {
                if !derecho_valido(d) {
                    return Err(format!("el grupo «{}» tiene el derecho «{}», que no es un nombre válido", g.nombre, d));
                }
            }
        }
        match self.usuarios.iter().find(|u| u.uid == UID_SERVICIO) {
            Some(u) if u.nombre == NOMBRE_SERVICIO && u.gid == GID_SERVICIO && u.bloqueado => {}
            Some(u) => {
                return Err(format!(
                    "el número de usuario {} es de la cuenta del servicio («{}», grupo {}, bloqueada) y lo tiene «{}» con grupo {}",
                    UID_SERVICIO, NOMBRE_SERVICIO, GID_SERVICIO, u.nombre, u.gid
                ));
            }
            None => return Err(String::from("falta la cuenta del servicio")),
        }
        match self.grupos.iter().find(|g| g.gid == GID_SERVICIO) {
            Some(g) if g.nombre == NOMBRE_SERVICIO => {}
            _ => return Err(format!("el número de grupo {} tiene que ser el del servicio («{}»)", GID_SERVICIO, NOMBRE_SERVICIO)),
        }
        Ok(())
    }

    // ---- Consultas -------------------------------------------------------

    pub fn usuario(&self, nombre: &str) -> Option<&Usuario> {
        self.usuarios.iter().find(|u| u.nombre == nombre)
    }

    pub fn usuario_por_numero(&self, uid: u32) -> Option<&Usuario> {
        self.usuarios.iter().find(|u| u.uid == uid)
    }

    fn usuario_mut(&mut self, nombre: &str) -> R<&mut Usuario> {
        self.usuarios.iter_mut().find(|u| u.nombre == nombre).ok_or_else(|| sin_usuario(nombre))
    }

    pub fn grupo(&self, nombre: &str) -> Option<&Grupo> {
        self.grupos.iter().find(|g| g.nombre == nombre)
    }

    pub fn grupo_por_numero(&self, gid: u32) -> Option<&Grupo> {
        self.grupos.iter().find(|g| g.gid == gid)
    }

    pub fn dueno(&self) -> Option<&Usuario> {
        self.usuarios.iter().find(|u| u.dueno)
    }

    /// Los grupos adicionales de un usuario: aquellos de los que es miembro y
    /// que no son su grupo principal.
    pub fn grupos_adicionales(&self, uid: u32) -> Vec<u32> {
        let principal = self.usuario_por_numero(uid).map(|u| u.gid);
        self.grupos.iter().filter(|g| g.miembros.contains(&uid) && Some(g.gid) != principal).map(|g| g.gid).collect()
    }

    /// Todos los derechos de un usuario: los suyos y los de cada grupo al que
    /// pertenece (principal o adicional). El dueño de la máquina tiene todos:
    /// aquí solo salen los que tiene escritos.
    pub fn derechos_escritos(&self, uid: u32) -> BTreeSet<String> {
        let mut todos = BTreeSet::new();
        let Some(u) = self.usuario_por_numero(uid) else { return todos };
        todos.extend(u.derechos.iter().cloned());
        for g in &self.grupos {
            if g.gid == u.gid || g.miembros.contains(&uid) {
                todos.extend(g.derechos.iter().cloned());
            }
        }
        todos
    }

    /// Si el usuario tiene el derecho (el dueño de la máquina, todos).
    pub fn tiene_derecho(&self, uid: u32, derecho: &str) -> bool {
        match self.usuario_por_numero(uid) {
            Some(u) if u.dueno => true,
            Some(_) => self.derechos_escritos(uid).contains(derecho),
            None => false,
        }
    }

    /// La credencial para los permisos de archivos de un usuario.
    pub fn credencial(&self, uid: u32) -> R<Credencial> {
        let u = self.usuario_por_numero(uid).ok_or_else(|| fallo(ErrorUsuarios::NoExiste, format!("no existe el usuario número {}", uid)))?;
        let mut c = if u.dueno { Credencial::dueno_de_la_maquina(u.uid, u.gid) } else { Credencial::nueva(u.uid, u.gid) };
        for g in self.grupos_adicionales(uid) {
            if !c.agregar_grupo(g) {
                return Err(fallo(
                    ErrorUsuarios::Invalido,
                    format!("«{}» está en más de {} grupos adicionales y una credencial no los lleva", u.nombre, comun::archivos::MAX_GRUPOS),
                ));
            }
        }
        Ok(c)
    }

    // ---- Números ---------------------------------------------------------

    fn uid_ocupado(&self, uid: u32) -> bool {
        uid == u32::MAX || self.usuarios.iter().any(|u| u.uid == uid)
    }

    fn gid_ocupado(&self, gid: u32) -> bool {
        gid == u32::MAX || self.grupos.iter().any(|g| g.gid == gid)
    }

    fn reservar_uid(&mut self) -> R<u32> {
        let mut n = self.siguiente_uid.max(PRIMER_NUMERO_COMUN);
        while self.uid_ocupado(n) {
            n = n.checked_add(1).ok_or_else(|| fallo(ErrorUsuarios::NumerosAgotados, String::from("ya no quedan números de usuario")))?;
        }
        self.siguiente_uid = n + 1;
        Ok(n)
    }

    fn reservar_gid(&mut self) -> R<u32> {
        let mut n = self.siguiente_gid.max(PRIMER_NUMERO_COMUN);
        while self.gid_ocupado(n) {
            n = n.checked_add(1).ok_or_else(|| fallo(ErrorUsuarios::NumerosAgotados, String::from("ya no quedan números de grupo")))?;
        }
        self.siguiente_gid = n + 1;
        Ok(n)
    }

    // ---- Usuarios --------------------------------------------------------

    /// Da de alta un usuario, sin contraseña (`Ninguna`: no entra hasta que se
    /// le fije una o se marque sin contraseña). Devuelve su número.
    pub fn alta_usuario(&mut self, n: NuevoUsuario) -> R<u32> {
        if !nombre_valido(&n.nombre) {
            return Err(fallo(ErrorUsuarios::NombreInvalido, format!("«{}» no es un nombre de usuario válido (1 a {} caracteres: minúsculas, dígitos, «_», «-» y «.»; sin empezar con dígito, «-» ni «.»)", n.nombre, MAX_NOMBRE)));
        }
        if self.usuario(&n.nombre).is_some() {
            return Err(fallo(ErrorUsuarios::YaExiste, format!("ya existe el usuario «{}»", n.nombre)));
        }
        if !ruta_valida(&n.inicio) || !ruta_valida(&n.entrada) {
            return Err(fallo(ErrorUsuarios::Invalido, String::from("el directorio de inicio y el programa de entrada son rutas absolutas sin caracteres de control")));
        }
        if !texto_valido(&n.completo, MAX_COMPLETO) {
            return Err(fallo(ErrorUsuarios::Invalido, format!("el nombre completo pasa de {} bytes o trae caracteres de control", MAX_COMPLETO)));
        }
        if let Some(g) = n.gid {
            if self.grupo_por_numero(g).is_none() {
                return Err(fallo(ErrorUsuarios::NoExiste, format!("no existe el grupo número {}", g)));
            }
        }
        let uid = match n.uid {
            Some(u) => {
                if self.uid_ocupado(u) {
                    return Err(fallo(ErrorUsuarios::NumeroEnUso, format!("el número de usuario {} ya está en uso", u)));
                }
                if u >= self.siguiente_uid {
                    self.siguiente_uid = u.saturating_add(1);
                }
                u
            }
            None => self.reservar_uid()?,
        };
        let gid = match n.gid {
            Some(g) => g,
            None => {
                // Un grupo propio con el nombre del usuario; el mismo número si está libre.
                if self.grupo(&n.nombre).is_some() {
                    return Err(fallo(ErrorUsuarios::YaExiste, format!("ya existe un grupo «{}»: se pide con ese grupo como principal o con otro nombre de usuario", n.nombre)));
                }
                let gid = if !self.gid_ocupado(uid) && uid >= PRIMER_NUMERO_COMUN { uid } else { self.reservar_gid()? };
                if gid >= self.siguiente_gid {
                    self.siguiente_gid = gid.saturating_add(1);
                }
                self.grupos.push(Grupo { gid, nombre: n.nombre.clone(), miembros: BTreeSet::new(), derechos: BTreeSet::new() });
                gid
            }
        };
        let inicio = if n.inicio.is_empty() { format!("/inicio/{}", n.nombre) } else { n.inicio };
        self.usuarios.push(Usuario {
            uid,
            nombre: n.nombre,
            gid,
            inicio,
            entrada: n.entrada,
            completo: n.completo,
            bloqueado: n.bloqueado,
            dueno: false,
            contrasena: Contrasena::Ninguna,
            cuenta_vence: n.cuenta_vence,
            contrasena_vence: 0,
            vigencia_dias: n.vigencia_dias,
            contrasena_cambiada: 0,
            derechos: BTreeSet::new(),
        });
        Ok(uid)
    }

    /// Da de baja un usuario: sale de todos los grupos. Su grupo propio, si
    /// quedó vacío y era el principal solo suyo, se queda (los archivos que
    /// dejó siguen teniendo ese grupo); se quita con `baja_grupo`.
    pub fn baja_usuario(&mut self, nombre: &str) -> R<u32> {
        let u = self.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?;
        if u.dueno {
            return Err(fallo(ErrorUsuarios::EsDueno, format!("«{}» es el dueño de la máquina y no se da de baja", nombre)));
        }
        if u.uid == UID_SERVICIO {
            return Err(fallo(ErrorUsuarios::EnUso, format!("«{}» es la cuenta del propio servicio de usuarios y no se da de baja", nombre)));
        }
        let uid = u.uid;
        self.usuarios.retain(|u| u.uid != uid);
        for g in self.grupos.iter_mut() {
            g.miembros.remove(&uid);
        }
        Ok(uid)
    }

    /// Aplica cambios a un usuario.
    pub fn cambiar_usuario(&mut self, nombre: &str, c: CambiosUsuario) -> R<()> {
        let es_dueno = self.usuario(nombre).ok_or_else(|| sin_usuario(nombre))?.dueno;
        let uid = self.usuario(nombre).map(|u| u.uid).unwrap_or(0);
        if let Some(nuevo) = &c.nombre {
            if !nombre_valido(nuevo) {
                return Err(fallo(ErrorUsuarios::NombreInvalido, format!("«{}» no es un nombre de usuario válido", nuevo)));
            }
            if nuevo != nombre && self.usuario(nuevo).is_some() {
                return Err(fallo(ErrorUsuarios::YaExiste, format!("ya existe el usuario «{}»", nuevo)));
            }
            if uid == UID_SERVICIO {
                return Err(fallo(ErrorUsuarios::EnUso, String::from("la cuenta del servicio no cambia de nombre")));
            }
        }
        if let Some(g) = c.gid {
            if self.grupo_por_numero(g).is_none() {
                return Err(fallo(ErrorUsuarios::NoExiste, format!("no existe el grupo número {}", g)));
            }
            if uid == UID_SERVICIO {
                return Err(fallo(ErrorUsuarios::EnUso, String::from("la cuenta del servicio no cambia de grupo")));
            }
        }
        if es_dueno && c.bloqueado == Some(true) {
            return Err(fallo(ErrorUsuarios::EsDueno, format!("el dueño de la máquina «{}» no se bloquea", nombre)));
        }
        if uid == UID_SERVICIO && c.bloqueado == Some(false) {
            return Err(fallo(ErrorUsuarios::EnUso, String::from("la cuenta del servicio siempre está bloqueada")));
        }
        for r in [&c.inicio, &c.entrada].into_iter().flatten() {
            if !ruta_valida(r) {
                return Err(fallo(ErrorUsuarios::Invalido, String::from("el directorio de inicio y el programa de entrada son rutas absolutas sin caracteres de control")));
            }
        }
        if let Some(t) = &c.completo {
            if !texto_valido(t, MAX_COMPLETO) {
                return Err(fallo(ErrorUsuarios::Invalido, format!("el nombre completo pasa de {} bytes o trae caracteres de control", MAX_COMPLETO)));
            }
        }
        let u = self.usuario_mut(nombre)?;
        if let Some(n) = c.nombre {
            u.nombre = n;
        }
        if let Some(g) = c.gid {
            u.gid = g;
        }
        if let Some(i) = c.inicio {
            u.inicio = i;
        }
        if let Some(e) = c.entrada {
            u.entrada = e;
        }
        if let Some(t) = c.completo {
            u.completo = t;
        }
        if let Some(b) = c.bloqueado {
            u.bloqueado = b;
        }
        if let Some(v) = c.cuenta_vence {
            u.cuenta_vence = v;
        }
        if let Some(v) = c.contrasena_vence {
            u.contrasena_vence = v;
        }
        if let Some(v) = c.vigencia_dias {
            u.vigencia_dias = v;
        }
        match c.sin_contrasena {
            Some(true) => u.contrasena = Contrasena::SinContrasena,
            Some(false) => {
                if u.contrasena == Contrasena::SinContrasena {
                    u.contrasena = Contrasena::Ninguna;
                }
            }
            None => {}
        }
        Ok(())
    }

    /// Fija la contraseña (ya derivada) de un usuario: anota cuándo, calcula
    /// cuándo vence según su vigencia.
    pub fn fijar_contrasena(&mut self, nombre: &str, derivada: String, ahora_s: i64) -> R<()> {
        let u = self.usuario_mut(nombre)?;
        u.contrasena = Contrasena::Derivada(derivada);
        u.contrasena_cambiada = ahora_s;
        u.contrasena_vence = if u.vigencia_dias > 0 { ahora_s.saturating_add(i64::from(u.vigencia_dias) * DIA) } else { 0 };
        Ok(())
    }

    // ---- Grupos ----------------------------------------------------------

    pub fn alta_grupo(&mut self, nombre: &str, gid: Option<u32>) -> R<u32> {
        if !nombre_valido(nombre) {
            return Err(fallo(ErrorUsuarios::NombreInvalido, format!("«{}» no es un nombre de grupo válido", nombre)));
        }
        if self.grupo(nombre).is_some() {
            return Err(fallo(ErrorUsuarios::YaExiste, format!("ya existe el grupo «{}»", nombre)));
        }
        let gid = match gid {
            Some(g) => {
                if self.gid_ocupado(g) {
                    return Err(fallo(ErrorUsuarios::NumeroEnUso, format!("el número de grupo {} ya está en uso", g)));
                }
                if g >= self.siguiente_gid {
                    self.siguiente_gid = g.saturating_add(1);
                }
                g
            }
            None => self.reservar_gid()?,
        };
        self.grupos.push(Grupo { gid, nombre: String::from(nombre), miembros: BTreeSet::new(), derechos: BTreeSet::new() });
        Ok(gid)
    }

    pub fn baja_grupo(&mut self, nombre: &str) -> R<u32> {
        let g = self.grupo(nombre).ok_or_else(|| sin_grupo(nombre))?;
        let gid = g.gid;
        if gid == GID_SERVICIO {
            return Err(fallo(ErrorUsuarios::EnUso, format!("«{}» es el grupo del propio servicio de usuarios", nombre)));
        }
        if let Some(u) = self.usuarios.iter().find(|u| u.gid == gid) {
            return Err(fallo(ErrorUsuarios::EnUso, format!("el grupo «{}» es el principal de «{}» (y quizá de otros): cámbieles el principal antes", nombre, u.nombre)));
        }
        self.grupos.retain(|g| g.gid != gid);
        Ok(gid)
    }

    pub fn renombrar_grupo(&mut self, nombre: &str, nuevo: &str) -> R<()> {
        if !nombre_valido(nuevo) {
            return Err(fallo(ErrorUsuarios::NombreInvalido, format!("«{}» no es un nombre de grupo válido", nuevo)));
        }
        if nuevo != nombre && self.grupo(nuevo).is_some() {
            return Err(fallo(ErrorUsuarios::YaExiste, format!("ya existe el grupo «{}»", nuevo)));
        }
        let g = self.grupos.iter_mut().find(|g| g.nombre == nombre).ok_or_else(|| sin_grupo(nombre))?;
        if g.gid == GID_SERVICIO {
            return Err(fallo(ErrorUsuarios::EnUso, String::from("el grupo del servicio no cambia de nombre")));
        }
        g.nombre = String::from(nuevo);
        Ok(())
    }

    pub fn agregar_miembro(&mut self, grupo: &str, usuario: &str) -> R<()> {
        let uid = self.usuario(usuario).ok_or_else(|| sin_usuario(usuario))?.uid;
        let g = self.grupos.iter_mut().find(|g| g.nombre == grupo).ok_or_else(|| sin_grupo(grupo))?;
        g.miembros.insert(uid);
        Ok(())
    }

    pub fn quitar_miembro(&mut self, grupo: &str, usuario: &str) -> R<()> {
        let uid = self.usuario(usuario).ok_or_else(|| sin_usuario(usuario))?.uid;
        let g = self.grupos.iter_mut().find(|g| g.nombre == grupo).ok_or_else(|| sin_grupo(grupo))?;
        if !g.miembros.remove(&uid) {
            return Err(fallo(ErrorUsuarios::NoExiste, format!("«{}» no está entre los miembros adicionales de «{}»", usuario, grupo)));
        }
        Ok(())
    }

    // ---- Derechos --------------------------------------------------------

    fn derechos_de_sujeto(&mut self, s: &Sujeto) -> R<&mut BTreeSet<String>> {
        match s {
            Sujeto::Usuario(n) => Ok(&mut self.usuario_mut(n)?.derechos),
            Sujeto::Grupo(n) => Ok(&mut self.grupos.iter_mut().find(|g| &g.nombre == n).ok_or_else(|| sin_grupo(n))?.derechos),
        }
    }

    pub fn dar_derecho(&mut self, s: &Sujeto, derecho: &str) -> R<()> {
        if !derecho_valido(derecho) {
            return Err(fallo(ErrorUsuarios::NombreInvalido, format!("«{}» no es un nombre de derecho válido (minúsculas, dígitos, «.», «-» y «_»; hasta {} caracteres)", derecho, MAX_DERECHO)));
        }
        let set = self.derechos_de_sujeto(s)?;
        if set.len() >= MAX_DERECHOS {
            return Err(fallo(ErrorUsuarios::Invalido, format!("ya tiene {} derechos, el máximo", MAX_DERECHOS)));
        }
        set.insert(String::from(derecho));
        Ok(())
    }

    pub fn quitar_derecho(&mut self, s: &Sujeto, derecho: &str) -> R<()> {
        let set = self.derechos_de_sujeto(s)?;
        if !set.remove(derecho) {
            return Err(fallo(ErrorUsuarios::NoExiste, format!("no tiene escrito el derecho «{}»", derecho)));
        }
        Ok(())
    }
}
