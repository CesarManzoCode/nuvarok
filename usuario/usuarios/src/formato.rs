//! El texto en que se guarda la base: dos archivos, `usuarios` y `grupos`,
//! de una línea por registro y campos separados por `:` (el mismo estilo de
//! `passwd` y `group` de los sistemas Unix, que cualquier herramienta de texto
//! entiende), con el sello y el siguiente número libre en la primera línea.
//!
//! ```text
//! #nuvarok-usuarios 1 siguiente=1002
//! nombre:uid:gid:inicio:entrada:completo:marcas:contraseña:cuenta_vence:contraseña_vence:vigencia:cambiada:fallos:espera_hasta_ms:derechos
//! #nuvarok-grupos 1 siguiente=1002
//! nombre:gid:miembros:derechos
//! ```
//!
//! - `marcas`: `b` = bloqueado, `d` = dueño de la máquina (vacío = ninguna).
//! - `contraseña`: `x` = ninguna (no entra), `sin` = marcada sin contraseña, o
//!   el texto de Argon2id de `contrasenas.rs`.
//! - Las fechas son segundos desde 1970 (0 = nunca); la espera, milisegundos.
//! - `miembros` son números de usuario separados por coma; `derechos` son
//!   nombres separados por coma.
//! - En los campos de texto libre, `\\`, `\:`, `\n` y `\r` escriben `\`, `:`,
//!   salto de línea y retorno de carro.
//!
//! Las líneas vacías y las que empiezan con `#` (menos la primera) se
//! ignoran, para que quien administra pueda dejar notas. Lo que no se entiende
//! se dice completo, con el número de línea (D-035): el servicio no arranca
//! con una base que no entiende, para no pisarla.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::modelo::{Base, Contrasena, Grupo, Usuario};

/// Versión del formato.
pub const VERSION: u32 = 1;

fn escapar(t: &str, salida: &mut String) {
    for c in t.chars() {
        match c {
            '\\' => salida.push_str("\\\\"),
            ':' => salida.push_str("\\:"),
            '\n' => salida.push_str("\\n"),
            '\r' => salida.push_str("\\r"),
            otro => salida.push(otro),
        }
    }
}

/// Parte una línea en campos respetando los escapes.
fn campos(linea: &str) -> Result<Vec<String>, String> {
    let mut v = Vec::new();
    let mut actual = String::new();
    let mut chars = linea.chars();
    while let Some(c) = chars.next() {
        match c {
            ':' => v.push(core::mem::take(&mut actual)),
            '\\' => match chars.next() {
                Some('\\') => actual.push('\\'),
                Some(':') => actual.push(':'),
                Some('n') => actual.push('\n'),
                Some('r') => actual.push('\r'),
                Some(otro) => return Err(format!("escape «\\{}» desconocido", otro)),
                None => return Err(String::from("la línea termina en «\\»")),
            },
            otro => actual.push(otro),
        }
    }
    v.push(actual);
    Ok(v)
}

fn lista(s: &BTreeSet<String>) -> String {
    let mut t = String::new();
    for (i, d) in s.iter().enumerate() {
        if i > 0 {
            t.push(',');
        }
        t.push_str(d);
    }
    t
}

/// El texto del archivo `usuarios`.
pub fn usuarios_a_texto(b: &Base) -> String {
    let mut t = format!("#nuvarok-usuarios {} siguiente={}\n", VERSION, b.siguiente_uid);
    let mut ordenados: Vec<&Usuario> = b.usuarios.iter().collect();
    ordenados.sort_by_key(|u| u.uid);
    for u in ordenados {
        escapar(&u.nombre, &mut t);
        t.push_str(&format!(":{}:{}:", u.uid, u.gid));
        escapar(&u.inicio, &mut t);
        t.push(':');
        escapar(&u.entrada, &mut t);
        t.push(':');
        escapar(&u.completo, &mut t);
        t.push(':');
        if u.bloqueado {
            t.push('b');
        }
        if u.dueno {
            t.push('d');
        }
        t.push(':');
        match &u.contrasena {
            Contrasena::Ninguna => t.push('x'),
            Contrasena::SinContrasena => t.push_str("sin"),
            Contrasena::Derivada(h) => t.push_str(h),
        }
        t.push_str(&format!(
            ":{}:{}:{}:{}:{}:{}:{}\n",
            u.cuenta_vence,
            u.contrasena_vence,
            u.vigencia_dias,
            u.contrasena_cambiada,
            u.fallos,
            u.espera_hasta_ms,
            lista(&u.derechos)
        ));
    }
    t
}

/// El texto del archivo `grupos`.
pub fn grupos_a_texto(b: &Base) -> String {
    let mut t = format!("#nuvarok-grupos {} siguiente={}\n", VERSION, b.siguiente_gid);
    let mut ordenados: Vec<&Grupo> = b.grupos.iter().collect();
    ordenados.sort_by_key(|g| g.gid);
    for g in ordenados {
        escapar(&g.nombre, &mut t);
        t.push_str(&format!(":{}:", g.gid));
        for (i, m) in g.miembros.iter().enumerate() {
            if i > 0 {
                t.push(',');
            }
            t.push_str(&format!("{}", m));
        }
        t.push(':');
        t.push_str(&lista(&g.derechos));
        t.push('\n');
    }
    t
}

fn encabezado(texto: &str, sello: &str, archivo: &str) -> Result<u32, String> {
    let primera = texto.lines().next().unwrap_or("");
    let mut partes = primera.split(' ');
    if partes.next() != Some(sello) {
        return Err(format!("{}: la primera línea tiene que ser «{} {} siguiente=<número>» y es «{}»", archivo, sello, VERSION, primera));
    }
    let version: u32 = partes.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("{}: falta la versión en la primera línea", archivo))?;
    if version != VERSION {
        return Err(format!("{}: es de la versión {} del formato y este servicio entiende la {}", archivo, version, VERSION));
    }
    partes
        .next()
        .and_then(|s| s.strip_prefix("siguiente="))
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("{}: falta «siguiente=<número>» en la primera línea", archivo))
}

fn separar_lista(t: &str) -> Vec<&str> {
    if t.is_empty() { Vec::new() } else { t.split(',').collect() }
}

fn numero<T: core::str::FromStr>(campo: &str, que: &str) -> Result<T, String> {
    campo.parse().map_err(|_| format!("«{}» no es un número válido para {}", campo, que))
}

/// La base que dicen los dos textos. Comprueba todas las reglas de `Base`.
pub fn base_desde_texto(usuarios: &str, grupos: &str) -> Result<Base, String> {
    let siguiente_uid = encabezado(usuarios, "#nuvarok-usuarios", "usuarios")?;
    let siguiente_gid = encabezado(grupos, "#nuvarok-grupos", "grupos")?;
    let mut base = Base { usuarios: Vec::new(), grupos: Vec::new(), siguiente_uid, siguiente_gid };
    for (i, linea) in usuarios.lines().enumerate().skip(1) {
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }
        let donde = |e: String| format!("usuarios, línea {}: {}", i + 1, e);
        let c = campos(linea).map_err(donde)?;
        if c.len() != 15 {
            return Err(donde(format!("tiene {} campos y tienen que ser 15", c.len())));
        }
        let contrasena = match c[7].as_str() {
            "x" => Contrasena::Ninguna,
            "sin" => Contrasena::SinContrasena,
            h => Contrasena::Derivada(String::from(h)),
        };
        let mut bloqueado = false;
        let mut dueno = false;
        for m in c[6].chars() {
            match m {
                'b' => bloqueado = true,
                'd' => dueno = true,
                otra => return Err(donde(format!("la marca «{}» no existe (hay «b» y «d»)", otra))),
            }
        }
        let mut derechos = BTreeSet::new();
        for d in separar_lista(&c[14]) {
            derechos.insert(String::from(d));
        }
        let u = Usuario {
            nombre: c[0].clone(),
            uid: numero(&c[1], "el número de usuario").map_err(donde)?,
            gid: numero(&c[2], "el grupo principal").map_err(donde)?,
            inicio: c[3].clone(),
            entrada: c[4].clone(),
            completo: c[5].clone(),
            bloqueado,
            dueno,
            contrasena,
            cuenta_vence: numero(&c[8], "cuando vence la cuenta").map_err(donde)?,
            contrasena_vence: numero(&c[9], "cuando vence la contraseña").map_err(donde)?,
            vigencia_dias: numero(&c[10], "la vigencia de la contraseña").map_err(donde)?,
            contrasena_cambiada: numero(&c[11], "cuando se cambió la contraseña").map_err(donde)?,
            fallos: numero(&c[12], "los intentos fallidos").map_err(donde)?,
            espera_hasta_ms: numero(&c[13], "la espera").map_err(donde)?,
            derechos,
        };
        base.usuarios.push(u);
    }
    for (i, linea) in grupos.lines().enumerate().skip(1) {
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }
        let donde = |e: String| format!("grupos, línea {}: {}", i + 1, e);
        let c = campos(linea).map_err(donde)?;
        if c.len() != 4 {
            return Err(donde(format!("tiene {} campos y tienen que ser 4", c.len())));
        }
        let mut miembros = BTreeSet::new();
        for m in separar_lista(&c[2]) {
            miembros.insert(numero::<u32>(m, "un miembro").map_err(donde)?);
        }
        let mut derechos = BTreeSet::new();
        for d in separar_lista(&c[3]) {
            derechos.insert(String::from(d));
        }
        base.grupos.push(Grupo { nombre: c[0].clone(), gid: numero(&c[1], "el número de grupo").map_err(donde)?, miembros, derechos });
    }
    base.validar()?;
    Ok(base)
}
