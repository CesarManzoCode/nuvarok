//! El texto en que se guarda la base: tres archivos, `usuarios`, `grupos` y
//! `politica`. Los dos primeros son de una línea por registro y campos separados por `:` (el mismo estilo de
//! `passwd` y `group` de los sistemas Unix, que cualquier herramienta de texto
//! entiende), con el sello y el siguiente número libre en la primera línea.
//!
//! ```text
//! #nuvarok-usuarios 1 siguiente=1002
//! nombre:uid:gid:inicio:entrada:completo:marcas:contraseña:cuenta_vence:contraseña_vence:vigencia:cambiada:derechos
//! #nuvarok-grupos 1 siguiente=1002
//! nombre:gid:miembros:derechos
//! #nuvarok-politica 1
//! intentos=5
//! espera_inicial_ms=10000
//! …
//! ```
//!
//! Los intentos fallidos y las esperas **no se guardan**: el servicio los
//! lleva en memoria, por cuenta y por origen de la conexión (ver
//! `servicio.rs`).
//!
//! `politica` es de líneas `clave=valor` (las claves están en
//! [`politica_a_texto`]); si falta el archivo se toma la política por
//! omisión, y una clave que no se conoce, repetida o sin valor válido es un
//! error.
//!
//! - `marcas`: `b` = bloqueado, `d` = dueño de la máquina (vacío = ninguna).
//! - `contraseña`: `x` = ninguna (no entra), `sin` = marcada sin contraseña, o
//!   el texto de Argon2id de `contrasenas.rs`.
//! - Las fechas son segundos desde 1970 (0 = nunca).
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

use crate::modelo::{Base, Contrasena, Grupo, Politica, Usuario};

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

/// Parte una línea en campos respetando los escapes (un `:` escrito `\:` no separa).
pub fn campos(linea: &str) -> Result<Vec<String>, String> {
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
            ":{}:{}:{}:{}:{}\n",
            u.cuenta_vence,
            u.contrasena_vence,
            u.vigencia_dias,
            u.contrasena_cambiada,
            lista(&u.derechos)
        ));
    }
    t
}

/// El texto del archivo `politica`.
pub fn politica_a_texto(p: &Politica) -> String {
    format!(
        "#nuvarok-politica {}\nintentos={}\nespera_inicial_ms={}\nespera_maxima_ms={}\nlargo_minimo={}\nmemoria_kib={}\npasadas={}\ncarriles={}\n",
        VERSION, p.intentos, p.espera_inicial_ms, p.espera_maxima_ms, p.largo_minimo, p.memoria_kib, p.pasadas, p.carriles
    )
}

/// La política que dice el texto del archivo `politica` (todas las claves,
/// una vez cada una; se comprueba con `Politica::validar`).
pub fn politica_desde_texto(texto: &str) -> Result<Politica, String> {
    let primera = texto.lines().next().unwrap_or("");
    let mut partes = primera.split(' ');
    if partes.next() != Some("#nuvarok-politica") {
        return Err(format!("politica: la primera línea tiene que ser «#nuvarok-politica {}» y es «{}»", VERSION, primera));
    }
    let version: u32 = partes.next().and_then(|v| v.parse().ok()).ok_or_else(|| String::from("politica: falta la versión en la primera línea"))?;
    if version != VERSION {
        return Err(format!("politica: es de la versión {} del formato y este servicio entiende la {}", version, VERSION));
    }
    let mut p = Politica::PREDETERMINADA;
    let mut vistas: BTreeSet<&str> = BTreeSet::new();
    for (i, linea) in texto.lines().enumerate().skip(1) {
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }
        let donde = |e: String| format!("politica, línea {}: {}", i + 1, e);
        let (clave, valor) = linea.split_once('=').ok_or_else(|| donde(format!("«{}» no es «clave=valor»", linea)))?;
        if !vistas.insert(clave) {
            return Err(donde(format!("la clave «{}» está repetida", clave)));
        }
        match clave {
            "intentos" => p.intentos = numero(valor, "los intentos").map_err(donde)?,
            "espera_inicial_ms" => p.espera_inicial_ms = numero(valor, "la espera inicial").map_err(donde)?,
            "espera_maxima_ms" => p.espera_maxima_ms = numero(valor, "la espera máxima").map_err(donde)?,
            "largo_minimo" => p.largo_minimo = numero(valor, "el largo mínimo").map_err(donde)?,
            "memoria_kib" => p.memoria_kib = numero(valor, "la memoria").map_err(donde)?,
            "pasadas" => p.pasadas = numero(valor, "las pasadas").map_err(donde)?,
            "carriles" => p.carriles = numero(valor, "los carriles").map_err(donde)?,
            otra => return Err(donde(format!("la clave «{}» no existe", otra))),
        }
    }
    for clave in ["intentos", "espera_inicial_ms", "espera_maxima_ms", "largo_minimo", "memoria_kib", "pasadas", "carriles"] {
        if !vistas.contains(clave) {
            return Err(format!("politica: falta la clave «{}»", clave));
        }
    }
    p.validar().map_err(|f| format!("politica: {}", f.texto))?;
    Ok(p)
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

/// La base que dicen los textos de `usuarios`, `grupos` y (si hay) `politica`.
/// Comprueba todas las reglas de `Base`.
pub fn base_desde_texto(usuarios: &str, grupos: &str, politica: Option<&str>) -> Result<Base, String> {
    let siguiente_uid = encabezado(usuarios, "#nuvarok-usuarios", "usuarios")?;
    let siguiente_gid = encabezado(grupos, "#nuvarok-grupos", "grupos")?;
    let politica = match politica {
        Some(t) => politica_desde_texto(t)?,
        None => Politica::PREDETERMINADA,
    };
    let mut base = Base { usuarios: Vec::new(), grupos: Vec::new(), siguiente_uid, siguiente_gid, politica };
    for (i, linea) in usuarios.lines().enumerate().skip(1) {
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }
        let donde = |e: String| format!("usuarios, línea {}: {}", i + 1, e);
        let c = campos(linea).map_err(donde)?;
        if c.len() != 13 {
            return Err(donde(format!("tiene {} campos y tienen que ser 13", c.len())));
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
        for d in separar_lista(&c[12]) {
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
