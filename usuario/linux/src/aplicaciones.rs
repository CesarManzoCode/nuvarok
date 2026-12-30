//! Encontrar órdenes y aplicaciones en las distribuciones instaladas.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun::archivos::{Atributos, Tiempo, TipoNodo};
use entorno::linux::Aplicacion;

use crate::contexto::contexto;
use crate::mundo::{ficha, instaladas};

/// Ruta de Nuvarok vista desde la distribución de raíz `raiz`: las personas en
/// `/home`, lo suyo en `/` y todo lo demás bajo `/nuvarok`.
pub fn a_linux(raiz: &str, ruta: &str) -> String {
    let dentro = |prefijo: &str| ruta.strip_prefix(prefijo).filter(|r| r.is_empty() || r.starts_with('/'));
    if let Some(resto) = dentro("/personas") {
        return format!("/home{}", resto);
    }
    if !raiz.is_empty()
        && let Some(resto) = dentro(raiz)
    {
        return String::from(if resto.is_empty() { "/" } else { resto });
    }
    format!("/nuvarok{}", if ruta == "/" { "" } else { ruta })
}

/// La inversa; `None` si eso vive en memoria y no en los archivos de Nuvarok.
pub fn a_nuvarok(raiz: &str, ruta: &str) -> Option<String> {
    let dentro = |prefijo: &str| ruta.strip_prefix(prefijo).filter(|r| r.is_empty() || r.starts_with('/'));
    if ["/proc", "/sys", "/dev", "/run", "/tmp"].iter().any(|p| dentro(p).is_some()) {
        return None;
    }
    if let Some(resto) = dentro("/home") {
        return Some(format!("/personas{}", resto));
    }
    // Montada en su misma ruta (`montajes::armar`).
    if dentro("/sistema/configuracion").is_some() {
        return Some(String::from(ruta));
    }
    if let Some(resto) = dentro("/nuvarok") {
        return Some(String::from(if resto.is_empty() { "/" } else { resto }));
    }
    Some(format!("{}{}", raiz, ruta))
}

/// `ruta` desde `base`, sin `.` ni componentes vacíos.
pub fn unir(base: &str, ruta: &str) -> String {
    let base = if ruta.starts_with('/') { "" } else { base };
    let mut partes: Vec<&str> = Vec::new();
    for c in base.split('/').chain(ruta.split('/')) {
        match c {
            "" | "." => {}
            ".." => drop(partes.pop()),
            c => partes.push(c),
        }
    }
    format!("/{}", partes.join("/"))
}

/// Sigue los enlaces de una ruta de la distribución sin salir de su raíz.
pub fn resolver(raiz: &str, ruta: &str) -> Option<(String, Atributos)> {
    let archivos = &contexto().archivos;
    let mut faltan: Vec<String> = ruta.split('/').rev().map(String::from).collect();
    let mut hecho: Vec<String> = Vec::new();
    let mut ultimo = None;
    let mut saltos = 0;
    while let Some(c) = faltan.pop() {
        match c.as_str() {
            "" | "." => continue,
            ".." => {
                hecho.pop();
                ultimo = None;
                continue;
            }
            _ => {}
        }
        hecho.push(c);
        let aqui = a_nuvarok(raiz, &format!("/{}", hecho.join("/")))?;
        let a = archivos.atributos_sin_seguir(&aqui).ok()?;
        if a.tipo == TipoNodo::EnlaceSimbolico {
            saltos += 1;
            if saltos > 40 {
                return None;
            }
            let destino = String::from_utf8(archivos.leer_enlace(&aqui).ok()?).ok()?;
            hecho.pop();
            if destino.starts_with('/') {
                hecho.clear();
            }
            faltan.extend(destino.split('/').rev().map(String::from));
            ultimo = None;
        } else {
            ultimo = Some(a);
        }
    }
    let fin = format!("/{}", hecho.join("/"));
    let a = match ultimo {
        Some(a) => a,
        None => archivos.atributos(&a_nuvarok(raiz, &fin)?).ok()?,
    };
    Some((fin, a))
}

fn ejecutable(raiz: &str, ruta: &str) -> bool {
    resolver(raiz, ruta).is_some_and(|(_, a)| a.tipo == TipoNodo::Archivo && a.permisos.0 & 0o111 != 0)
}

fn raiz_de(distribucion: &str) -> String {
    format!("{}/{}", entorno::linux::RUTA, distribucion)
}

/// La orden en esa distribución: un nombre se busca en su `PATH`; una ruta se
/// toma desde `directorio` (de la distribución).
pub fn localizar(distribucion: &str, orden: &str, directorio: &str) -> Option<String> {
    let f = ficha(distribucion)?;
    let raiz = raiz_de(distribucion);
    if orden.contains('/') {
        let ruta = unir(directorio, orden);
        return ejecutable(&raiz, &ruta).then_some(ruta);
    }
    if orden.is_empty() {
        return None;
    }
    f.path.split(':').filter(|d| d.starts_with('/')).map(|d| unir(d, orden)).find(|r| ejecutable(&raiz, r))
}

/// Distribución y ruta dentro de ella de una orden.
pub fn buscar(distribucion: &str, orden: &str) -> Option<(String, String)> {
    let candidatas = if distribucion.is_empty() { instaladas() } else { alloc::vec![String::from(distribucion)] };
    let inicio = a_linux("", &contexto().persona.inicio);
    candidatas.into_iter().find_map(|d| localizar(&d, orden, &inicio).map(|r| (d, r)))
}

/// Lo que hay en una carpeta del `PATH`; de cada nombre, si ya se miró que se
/// puede ejecutar.
struct Carpeta {
    marca: Tiempo,
    nombres: BTreeMap<String, Option<bool>>,
}

/// Por ruta de Nuvarok. Lo toca solo el hilo del servicio.
static CARPETAS: Mutex<BTreeMap<String, Carpeta>> = Mutex::new(BTreeMap::new());

const MAXIMO_COMPLETADAS: usize = 2000;

pub fn completar(prefijo: &str) -> Vec<String> {
    let archivos = &contexto().archivos;
    let mut hallados = BTreeSet::new();
    for d in instaladas() {
        let Some(f) = ficha(&d) else { continue };
        let raiz = raiz_de(&d);
        let mut vistas = BTreeSet::new();
        for dir in f.path.split(':').filter(|d| d.starts_with('/')) {
            let Some((fin, a)) = resolver(&raiz, dir) else { continue };
            let Some(clave) = a_nuvarok(&raiz, &fin) else { continue };
            if !vistas.insert(fin.clone()) {
                continue;
            }
            let guardada = CARPETAS.tomar().remove(&clave).filter(|c| c.marca == a.modificacion);
            let mut carpeta = guardada.unwrap_or_else(|| Carpeta {
                marca: a.modificacion,
                nombres: archivos
                    .directorio(&clave)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| matches!(e.tipo, TipoNodo::Archivo | TipoNodo::EnlaceSimbolico))
                    .filter_map(|e| String::from_utf8(e.nombre).ok().map(|n| (n, None)))
                    .collect(),
            });
            for (nombre, sirve) in carpeta.nombres.range_mut(String::from(prefijo)..) {
                if !nombre.starts_with(prefijo) || hallados.len() >= MAXIMO_COMPLETADAS {
                    break;
                }
                if *sirve.get_or_insert_with(|| ejecutable(&raiz, &unir(&fin, nombre))) {
                    hallados.insert(nombre.clone());
                }
            }
            CARPETAS.tomar().insert(clave, carpeta);
        }
    }
    hallados.into_iter().collect()
}

/// Las distribuciones cambiaron.
pub fn olvidar() {
    CARPETAS.tomar().clear();
}

/// Un `.desktop` leído.
struct Entrada {
    nombre: String,
    comentario: String,
    argumentos: Vec<String>,
    probar: String,
    mostrar: bool,
    en_terminal: bool,
}

fn sin_escapes(valor: &str) -> String {
    let mut s = String::new();
    let mut letras = valor.chars();
    while let Some(c) = letras.next() {
        if c != '\\' {
            s.push(c);
            continue;
        }
        match letras.next() {
            Some('s') => s.push(' '),
            Some('n') => s.push('\n'),
            Some('t') => s.push('\t'),
            Some('r') => s.push('\r'),
            Some('\\') => s.push('\\'),
            Some(otro) => {
                s.push('\\');
                s.push(otro);
            }
            None => s.push('\\'),
        }
    }
    s
}

/// Parte `Exec` en argumentos y quita o llena sus `%`.
fn argumentos(exec: &str, nombre: &str, icono: &str, archivo: &str) -> Vec<String> {
    let mut palabras: Vec<(String, bool)> = Vec::new();
    let mut actual = String::new();
    let (mut hay, mut comillas, mut citada) = (false, false, false);
    let mut letras = exec.chars();
    while let Some(c) = letras.next() {
        match c {
            '"' => {
                comillas = !comillas;
                (hay, citada) = (true, true);
            }
            '\\' if comillas => actual.extend(letras.next()),
            c if c.is_whitespace() && !comillas => {
                if hay {
                    palabras.push((core::mem::take(&mut actual), citada));
                    (hay, citada) = (false, false);
                }
            }
            c => {
                actual.push(c);
                hay = true;
            }
        }
    }
    if hay {
        palabras.push((actual, citada));
    }
    let mut v = Vec::new();
    for (p, citada) in palabras {
        // Entre comillas los `%` no son códigos.
        if citada {
            v.push(p);
            continue;
        }
        if p == "%i" {
            if !icono.is_empty() {
                v.push(String::from("--icon"));
                v.push(String::from(icono));
            }
            continue;
        }
        let mut s = String::new();
        let mut letras = p.chars();
        while let Some(c) = letras.next() {
            if c != '%' {
                s.push(c);
                continue;
            }
            match letras.next() {
                Some('%') => s.push('%'),
                Some('c') => s.push_str(nombre),
                Some('k') => s.push_str(archivo),
                // Sin archivos que abrir; los demás están retirados.
                _ => {}
            }
        }
        if !s.is_empty() {
            v.push(s);
        }
    }
    v
}

/// `None` si no es una aplicación.
fn leer_desktop(texto: &str, archivo: &str) -> Option<Entrada> {
    let mut claves: BTreeMap<&str, String> = BTreeMap::new();
    let mut dentro = false;
    for r in texto.lines().map(str::trim) {
        if r.starts_with('[') {
            dentro = r == "[Desktop Entry]";
        } else if dentro
            && !r.starts_with('#')
            && let Some((c, v)) = r.split_once('=')
        {
            claves.insert(c.trim(), sin_escapes(v.trim()));
        }
    }
    let valor = |c: &str| claves.get(c).cloned().unwrap_or_default();
    let si = |c: &str| claves.get(c).is_some_and(|v| v == "true");
    let traducido = |c: &str| {
        [format!("{}[es_MX]", c), format!("{}[es]", c), String::from(c)].iter().find_map(|k| claves.get(k.as_str()).cloned()).unwrap_or_default()
    };
    let lista_tiene = |c: &str| valor(c).split(';').any(|e| e == "Nuvarok");
    if si("Hidden") {
        return Some(Entrada {
            nombre: String::new(),
            comentario: String::new(),
            argumentos: Vec::new(),
            probar: String::new(),
            mostrar: false,
            en_terminal: false,
        });
    }
    if valor("Type") != "Application" {
        return None;
    }
    let nombre = traducido("Name");
    let argumentos = argumentos(&valor("Exec"), &nombre, &valor("Icon"), archivo);
    let mostrar = !si("NoDisplay")
        && !nombre.is_empty()
        && !argumentos.is_empty()
        && (!claves.contains_key("OnlyShowIn") || lista_tiene("OnlyShowIn"))
        && !lista_tiene("NotShowIn");
    Some(Entrada { nombre, comentario: traducido("Comment"), argumentos, probar: valor("TryExec"), mostrar, en_terminal: si("Terminal") })
}

/// Los `.desktop` bajo `dir` (de Nuvarok), por su identificador.
fn juntar(dir: &str, prefijo: &str, hondo: u32, resolver_en: Option<&str>, a: &mut BTreeMap<String, Arc<Entrada>>) {
    let archivos = &contexto().archivos;
    for e in archivos.directorio(dir).unwrap_or_default() {
        let nombre = e.nombre_texto();
        let ruta = format!("{}/{}", dir, nombre);
        if e.tipo == TipoNodo::Directorio {
            if hondo > 0 {
                juntar(&ruta, &format!("{}{}-", prefijo, nombre), hondo - 1, resolver_en, a);
            }
            continue;
        }
        let Some(id) = nombre.strip_suffix(".desktop") else { continue };
        // Un enlace dentro de la distribución es relativo a su raíz.
        let real = match resolver_en {
            Some(raiz) if e.tipo == TipoNodo::EnlaceSimbolico => {
                let Some((fin, _)) = resolver(raiz, &a_linux(raiz, &ruta)) else { continue };
                let Some(n) = a_nuvarok(raiz, &fin) else { continue };
                n
            }
            _ => ruta.clone(),
        };
        if archivos.atributos(&real).is_ok_and(|x| x.tipo == TipoNodo::Archivo && x.tamano < 1 << 20)
            && let Ok(texto) = archivos.leer_todo(&real)
            && let Some(entrada) = leer_desktop(&String::from_utf8_lossy(&texto), &a_linux(resolver_en.unwrap_or(""), &ruta))
        {
            a.insert(format!("{}{}", prefijo, id), Arc::new(entrada));
        }
    }
}

/// Los `.desktop` de `/usr/share/applications` que se muestran.
pub fn todas() -> Vec<Aplicacion> {
    let mut de_la_persona = BTreeMap::new();
    let propias = format!("{}/.local/share/applications", contexto().persona.inicio);
    juntar(&propias, "", 3, None, &mut de_la_persona);
    let mut puestas = BTreeSet::new();
    let mut v = Vec::new();
    for d in instaladas() {
        let raiz = raiz_de(&d);
        let mut entradas = BTreeMap::new();
        // La de `/usr/local` manda sobre la de `/usr`.
        for dir in ["/usr/share/applications", "/usr/local/share/applications"] {
            if let Some((fin, _)) = resolver(&raiz, dir)
                && let Some(n) = a_nuvarok(&raiz, &fin)
            {
                juntar(&n, "", 3, Some(&raiz), &mut entradas);
            }
        }
        let sirve = |e: &Entrada| {
            let programa = if e.probar.is_empty() { e.argumentos.first() } else { Some(&e.probar) };
            programa.is_some_and(|p| localizar(&d, p, "/").is_some())
        };
        // Las de la persona valen para todas: las nuevas salen en la primera
        // que tenga su programa.
        for (id, e) in &de_la_persona {
            if !e.mostrar {
                entradas.insert(id.clone(), e.clone());
            } else if entradas.contains_key(id) || !puestas.contains(id) && sirve(e) {
                entradas.insert(id.clone(), e.clone());
                puestas.insert(id.clone());
            }
        }
        for (id, e) in entradas {
            if e.mostrar && (e.probar.is_empty() || localizar(&d, &e.probar, "/").is_some()) {
                v.push(Aplicacion {
                    distribucion: d.clone(),
                    id,
                    nombre: e.nombre.clone(),
                    comentario: e.comentario.chars().take(200).collect(),
                    argumentos: e.argumentos.clone(),
                    en_terminal: e.en_terminal,
                });
            }
        }
    }
    v
}
