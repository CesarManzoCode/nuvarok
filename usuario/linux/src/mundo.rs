//! Una distribución en uso: su raíz, sus sistemas de archivos en memoria y lo
//! que comparten todos sus procesos (D-044).
//!
//! Lo que la distribución tiene que saber de Nuvarok (la persona en `passwd` y
//! `group`, `resolv.conf`, el nombre de la máquina, `machine-id`) se sirve
//! superpuesto, sin tocar el disco, que es de root. Al estrenarla, o la primera
//! vez que alguien llega como root, las cuentas se escriben de verdad y se quitan sus
//! superpuestos, para que las herramientas de root las puedan reemplazar.

use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use biblioteca::sinc::{Condvar, Mutex, Una};
use comun::archivos::{Cambios, TipoNodo};
use entorno::configuracion::Configuracion;

use crate::aplicaciones::{a_linux, resolver};
use crate::archivo::{Archivo, Estado, Mapeable, Nodo, modo, o};
use crate::archivos::montajes::{Montaje, Montajes};
use crate::contexto::{Persona, contexto};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::usuario::Destino;

/// Donde viven las distribuciones y sus `.conf`.
const DISTRIBUCIONES: &str = entorno::linux::RUTA;
const PATH_DE_FABRICA: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// La conexión con `configuracion` de quien no puede tomar el candado de la
/// sesión. La inicia `servicio`.
pub static CONFIGURACION: Una<Configuracion> = Una::new();

pub fn configurado(clave: &str) -> String {
    CONFIGURACION.obtener().and_then(|c| c.leer(clave).ok()).unwrap_or_default()
}

pub struct Mundo {
    /// Nombre corto (`arch`, `debian`, `fedora`), el de `/linux/<nombre>`.
    pub nombre: String,
    /// Raíz en los archivos de Nuvarok, sin `/` al final (`/linux/arch`).
    pub raiz: String,
    /// Los montajes: la raíz, `/home` (las personas), `/proc`, `/sys`, `/dev`,
    /// `/run`, `/tmp`, `/dev/shm`…
    pub montajes: Arc<Montajes>,
    pub equipo: Mutex<String>,
    /// Ya se preparó (`mundo::preparar`): persona en `/etc/passwd`, `resolv.conf`…
    pub listo: Mutex<bool>,
    /// `LANG` de sus programas.
    pub idioma: &'static str,
    /// Montajes superpuestos que se quitan al escribir las cuentas en el disco.
    de_cuentas: Mutex<Vec<u32>>,
    cuentas_en_disco: AtomicBool,
    /// Alguien está en la preparación que pide root.
    estrenando: Mutex<bool>,
    estrenado: Condvar,
}

/// El turno de quien prepara con root; al soltarlo pasa el siguiente.
pub struct Turno<'a>(&'a Mundo);

impl Drop for Turno<'_> {
    fn drop(&mut self) {
        *self.0.estrenando.tomar() = false;
        self.0.estrenado.avisar_todos();
    }
}

impl Mundo {
    pub fn turno_de_estreno(&self) -> Turno<'_> {
        let mut ocupado = self.estrenando.tomar();
        while *ocupado {
            ocupado = self.estrenado.esperar(ocupado);
        }
        *ocupado = true;
        Turno(self)
    }
}

/// Lo que dice `/linux/<id>.conf`.
#[derive(Default)]
pub struct Ficha {
    pub path: String,
    /// Su gestor de paquetes.
    pub gestor: String,
    /// Lo que falta por hacer.
    pub al_estrenar: Vec<String>,
}

/// Dentro de la distribución, donde solo escribe su root: las órdenes de
/// `al_estrenar` ya hechas, una por renglón.
const ESTRENADAS: &str = "/var/lib/nuvarok/estrenadas";

fn ruta_ficha(nombre: &str) -> String {
    format!("{}/{}.conf", DISTRIBUCIONES, nombre)
}

fn clave_valor(renglon: &str) -> Option<(&str, &str)> {
    let r = renglon.trim();
    if r.starts_with('#') {
        return None;
    }
    r.split_once('=').map(|(c, v)| (c.trim(), v.trim()))
}

/// La ficha de una distribución instalada del todo; `None` si no lo está.
pub fn ficha(nombre: &str) -> Option<Ficha> {
    if nombre.is_empty() || nombre.starts_with('.') || nombre.contains('/') {
        return None;
    }
    let archivos = &contexto().archivos;
    let texto = archivos.leer_todo(&ruta_ficha(nombre)).ok()?;
    let mut f = Ficha { path: String::from(PATH_DE_FABRICA), gestor: String::new(), al_estrenar: Vec::new() };
    let mut lista = false;
    for (clave, valor) in String::from_utf8_lossy(&texto).lines().filter_map(clave_valor) {
        match clave {
            "estado" => lista = valor == entorno::linux::ESTADO_LISTA,
            "gestor" => f.gestor = String::from(valor),
            "path" if !valor.is_empty() => f.path = String::from(valor),
            "al_estrenar" if !valor.is_empty() => f.al_estrenar.push(String::from(valor)),
            _ => {}
        }
    }
    if !lista {
        return None;
    }
    let raiz = archivos.atributos(&format!("{}/{}", DISTRIBUCIONES, nombre)).ok()?;
    if raiz.tipo != TipoNodo::Directorio {
        return None;
    }
    if !f.al_estrenar.is_empty() {
        let hechas = archivos.leer_todo(&format!("{}/{}{}", DISTRIBUCIONES, nombre, ESTRENADAS)).unwrap_or_default();
        let hechas = String::from_utf8_lossy(&hechas);
        f.al_estrenar.retain(|o| !hechas.lines().any(|h| h == o));
    }
    Some(f)
}

/// Marca hecha una orden de `al_estrenar`, con la conexión de root.
pub fn marcar_estrenada(nombre: &str, orden: &str, root: &archivos::Cliente) -> Result<(), String> {
    use comun::archivos::ErrorArchivos;
    let ruta = format!("{}/{}{}", DISTRIBUCIONES, nombre, ESTRENADAS);
    let carpeta = ruta.rsplit_once('/').map_or("/", |p| p.0);
    match root.crear_directorio(carpeta, 0o755) {
        Err(e) if e.archivos() != Some(ErrorArchivos::YaExiste) => return Err(format!("no se pudo crear {}: {}", carpeta, e)),
        _ => {}
    }
    let mut texto = match root.leer_todo(&ruta) {
        Ok(t) => t,
        Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => Vec::new(),
        Err(e) => return Err(format!("no se pudo leer {}: {}", ruta, e)),
    };
    texto.extend_from_slice(orden.as_bytes());
    texto.push(b'\n');
    escribir(root, &ruta, &texto, 0o644)
}

/// Lo que se sabía de una distribución que se acaba de instalar era de otra.
pub fn olvidar(nombre: &str) {
    contexto().mundos.tomar().retain(|m| m.nombre != nombre);
}

/// La distribución `nombre`, lista para usarse (`Err` si no está instalada).
pub fn obtener(nombre: &str) -> Res<Arc<Mundo>> {
    let buscar = || contexto().mundos.tomar().iter().find(|m| m.nombre == nombre).cloned();
    if let Some(m) = buscar() {
        return Ok(m);
    }
    if ficha(nombre).is_none() {
        return Err(Errno::ENOENT);
    }
    let mundo = preparar(nombre)?;
    let mut mundos = contexto().mundos.tomar();
    // Otro pudo prepararla mientras tanto: todos usan la misma.
    if let Some(m) = mundos.iter().find(|m| m.nombre == nombre) {
        return Ok(m.clone());
    }
    mundos.push(mundo.clone());
    Ok(mundo)
}

/// La distribución en la que está montado `m`; `None` si ya se desmontó.
pub fn de_montaje(m: &Arc<crate::archivos::montajes::Montaje>) -> Option<Arc<Mundo>> {
    let mundos = contexto().mundos.tomar().clone();
    mundos.into_iter().find(|x| x.montajes.lista.tomar().iter().any(|y| y.id == m.id))
}

/// Las instaladas, la predeterminada primero.
pub fn instaladas() -> Vec<String> {
    let entradas = contexto().archivos.directorio(DISTRIBUCIONES).unwrap_or_default();
    let mut nombres: Vec<String> = entradas
        .iter()
        .filter_map(|e| e.nombre_texto().strip_suffix(".conf").map(String::from))
        .filter(|n| ficha(n).is_some())
        .collect();
    nombres.sort_unstable();
    let predeterminada = configurado("linux.distribucion");
    if let Some(i) = nombres.iter().position(|n| *n == predeterminada) {
        nombres[..=i].rotate_right(1);
    }
    nombres
}

/// `/linux` cambió: se olvidan las que ya no están.
pub fn releer() {
    let quedan = instaladas();
    contexto().mundos.tomar().retain(|m| quedan.contains(&m.nombre));
}

fn preparar(nombre: &str) -> Res<Arc<Mundo>> {
    let raiz = format!("{}/{}", DISTRIBUCIONES, nombre);
    let mut equipo = configurado("sistema.nombre");
    if equipo.is_empty() {
        equipo = crate::sistema::nombre_equipo();
    }
    let idioma = idioma(&raiz);
    let mundo = Mundo {
        nombre: String::from(nombre),
        raiz,
        montajes: Arc::new(Montajes::default()),
        equipo: Mutex::new(equipo.clone()),
        listo: Mutex::new(false),
        idioma,
        de_cuentas: Mutex::new(Vec::new()),
        cuentas_en_disco: AtomicBool::new(false),
        estrenando: Mutex::new(false),
        estrenado: Condvar::new(),
    };
    crate::archivos::montajes::armar(&mundo)?;

    let persona = &contexto().persona;
    let shell = shell(&mundo.raiz);
    if let Some((punto, texto)) = leer_en(&mundo.raiz, "/etc/passwd")
        && con_persona_en_passwd(&texto, persona, shell).is_some()
    {
        let id = superponer(&mundo, &punto, Contenido::Passwd(shell));
        mundo.de_cuentas.tomar().push(id);
    }
    if let Some((punto, texto)) = leer_en(&mundo.raiz, "/etc/group")
        && con_persona_en_group(&texto, persona).is_some()
    {
        let id = superponer(&mundo, &punto, Contenido::Group);
        mundo.de_cuentas.tomar().push(id);
    }
    superponer(&mundo, &punto_de(&mundo.raiz, "/etc/resolv.conf"), Contenido::Resolv);
    let nombre_de_maquina = format!("{}\n", equipo);
    if leer_en(&mundo.raiz, "/etc/hostname").is_none_or(|(_, t)| t != nombre_de_maquina) {
        superponer(&mundo, &punto_de(&mundo.raiz, "/etc/hostname"), Contenido::Fijo(nombre_de_maquina));
    }
    if leer_en(&mundo.raiz, "/etc/machine-id").is_none_or(|(_, t)| !es_id_de_maquina(&t)) {
        let id = superponer(&mundo, &punto_de(&mundo.raiz, "/etc/machine-id"), Contenido::Fijo(id_de_maquina(&mundo)));
        mundo.de_cuentas.tomar().push(id);
    }
    // `mtab` es un enlace a `/proc/self/mounts` en las distribuciones; si
    // fuera un archivo, mostraría montajes que no son.
    if let Ok(a) = contexto().archivos.atributos_sin_seguir(&format!("{}/etc/mtab", mundo.raiz))
        && a.tipo == TipoNodo::Archivo
    {
        superponer(&mundo, b"/etc/mtab", Contenido::Montajes(Arc::downgrade(&mundo.montajes)));
    }
    superponer(&mundo, &punto_de(&mundo.raiz, crate::terminal::nuvarok::RUTA), Contenido::Guion(crate::terminal::nuvarok::GUION));
    for orden in crate::sistema::energia::ORDENES {
        superponer(&mundo, &punto_de(&mundo.raiz, orden), Contenido::Guion(crate::sistema::energia::GUION));
    }
    *mundo.listo.tomar() = true;
    Ok(Arc::new(mundo))
}

/// Escribe en el disco, con la conexión del dueño, lo que hasta ahora se veía
/// superpuesto. Con el turno de estreno tomado.
pub fn escribir_cuentas(mundo: &Mundo, dueno: &archivos::Cliente) -> Result<(), String> {
    if mundo.cuentas_en_disco.load(Ordering::Acquire) {
        return Ok(());
    }
    let persona = &contexto().persona;
    let shell = shell(&mundo.raiz);
    let ruta = |r: &str| format!("{}{}", mundo.raiz, String::from_utf8_lossy(&punto_de(&mundo.raiz, r)));
    let cambiar = |r: &str, modo: u16, f: &dyn Fn(&str) -> Option<String>| -> Result<(), String> {
        let ruta = ruta(r);
        let texto = match dueno.leer_todo(&ruta) {
            Ok(t) => String::from_utf8_lossy(&t).into_owned(),
            Err(e) if e.archivos() == Some(comun::archivos::ErrorArchivos::NoExiste) => String::new(),
            Err(e) => return Err(format!("no se pudo leer {}: {}", ruta, e)),
        };
        match f(&texto) {
            Some(nuevo) => escribir(dueno, &ruta, nuevo.as_bytes(), modo),
            None => Ok(()),
        }
    };
    cambiar("/etc/passwd", 0o644, &|t| con_persona_en_passwd(t, persona, shell))?;
    cambiar("/etc/group", 0o644, &|t| con_persona_en_group(t, persona))?;
    cambiar("/etc/shadow", 0o600, &|t| con_persona_en_shadow(t, persona))?;
    cambiar("/etc/machine-id", 0o444, &|t| (!es_id_de_maquina(t)).then(|| id_de_maquina(mundo)))?;
    let mtab = format!("{}/etc/mtab", mundo.raiz);
    if dueno.atributos_sin_seguir(&mtab).is_err() {
        dueno.crear_simbolico(&mtab, "../proc/self/mounts").map_err(|e| format!("no se pudo crear {}: {}", mtab, e))?;
    }
    let quitar = core::mem::take(&mut *mundo.de_cuentas.tomar());
    mundo.montajes.lista.tomar().retain(|m| !quitar.contains(&m.id));
    mundo.cuentas_en_disco.store(true, Ordering::Release);
    Ok(())
}

/// Deja que el `sudo` de la distribución corra lo que pida la persona sin volver
/// a preguntar: quien llega a ser root ya dio su contraseña (`sistema::sudo`).
/// Con el turno de estreno tomado.
pub fn permitir_sudo(mundo: &Mundo, dueno: &archivos::Cliente) -> Result<(), String> {
    use comun::archivos::ErrorArchivos;
    if dueno.atributos(&format!("{}/etc/sudoers", mundo.raiz)).is_err() {
        // No está instalado.
        return Ok(());
    }
    let carpeta = format!("{}/etc/sudoers.d", mundo.raiz);
    match dueno.crear_directorio(&carpeta, 0o750) {
        Err(e) if e.archivos() != Some(ErrorArchivos::YaExiste) => return Err(format!("no se pudo crear {}: {}", carpeta, e)),
        _ => {}
    }
    let ruta = format!("{}/nuvarok", carpeta);
    let mut texto = match dueno.leer_todo(&ruta) {
        Ok(t) => String::from_utf8_lossy(&t).into_owned(),
        Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => {
            String::from("# Escrito por Nuvarok: la contraseña ya la pidió su sudo.\n")
        }
        Err(e) => return Err(format!("no se pudo leer {}: {}", ruta, e)),
    };
    let renglon = format!("#{} ALL=(ALL:ALL) NOPASSWD: ALL", contexto().persona.uid);
    if texto.lines().any(|r| r == renglon) {
        return Ok(());
    }
    if !texto.ends_with('\n') {
        texto.push('\n');
    }
    texto.push_str(&renglon);
    texto.push('\n');
    escribir(dueno, &ruta, texto.as_bytes(), 0o440)
}

/// La shell que la persona tiene en `/etc/passwd` (`chsh`), si se puede ejecutar;
/// si no, la de siempre.
pub fn shell_de_la_persona(mundo: &Mundo) -> String {
    let nombre = campo(&contexto().persona.nombre);
    let suya = leer_en(&mundo.raiz, "/etc/passwd").and_then(|(_, t)| {
        let r = t.lines().find(|r| r.split(':').next() == Some(nombre.as_str()))?;
        r.split(':').nth(6).map(String::from)
    });
    suya.filter(|s| s.starts_with('/'))
        .and_then(|s| crate::aplicaciones::localizar(&mundo.nombre, &s, "/"))
        .unwrap_or_else(|| String::from(shell(&mundo.raiz)))
}

/// Reemplaza un archivo entero sin que se vea a medias, con su dueño y modo.
fn escribir(cliente: &archivos::Cliente, ruta: &str, datos: &[u8], modo_nuevo: u16) -> Result<(), String> {
    let antes = cliente.atributos(ruta).ok();
    let permisos = antes.as_ref().map_or(comun::archivos::Permisos(modo_nuevo), |a| a.permisos);
    let provisional = format!("{}.nuvarok", ruta);
    let hecho = (|| {
        let a = cliente.crear(&provisional, u32::from(permisos.0))?;
        if a.escribir(datos)? != datos.len() {
            return Err(archivos::protocolo::ErrorServicio::Sistema(nv::Error::SinMemoria));
        }
        let cambios = Cambios {
            permisos: Some(permisos),
            dueno: antes.as_ref().map(|a| a.dueno),
            grupo: antes.as_ref().map(|a| a.grupo),
            ..Cambios::NINGUNO
        };
        cliente.cambiar(&provisional, &cambios, false)?;
        a.vaciar()?;
        cliente.renombrar(&provisional, ruta)
    })();
    hecho.map_err(|e| format!("no se pudo escribir {}: {}", ruta, e))
}

/// Dónde acaba la ruta dentro de la distribución, siguiendo sus enlaces.
fn punto_de(raiz: &str, ruta: &str) -> Vec<u8> {
    let mut actual = String::from(ruta);
    // Un enlace a algo que todavía no existe (`../run/…`) también se sigue.
    for _ in 0..8 {
        if let Some((fin, _)) = resolver(raiz, &actual) {
            return fin.into_bytes();
        }
        let Ok(destino) = contexto().archivos.leer_enlace(&format!("{}{}", raiz, actual)) else { break };
        let destino = String::from_utf8_lossy(&destino).into_owned();
        let base = actual.rsplit_once('/').map_or("", |p| p.0);
        actual = crate::aplicaciones::unir(base, &destino);
    }
    actual.into_bytes()
}

/// Punto y contenido de un archivo de la distribución.
fn leer_en(raiz: &str, ruta: &str) -> Option<(Vec<u8>, String)> {
    let (fin, _) = resolver(raiz, ruta)?;
    let texto = contexto().archivos.leer_todo(&format!("{}{}", raiz, fin)).ok()?;
    Some((fin.into_bytes(), String::from_utf8_lossy(&texto).into_owned()))
}

fn shell(raiz: &str) -> &'static str {
    if resolver(raiz, "/bin/bash").is_some() { "/bin/bash" } else { "/bin/sh" }
}

/// `es_MX.UTF-8` si la distribución tiene generada esa localización.
fn idioma(raiz: &str) -> &'static str {
    let hay = ["/usr/lib/locale/es_MX.utf8", "/usr/lib/locale/es_MX.UTF-8"].iter().any(|r| resolver(raiz, r).is_some())
        || resolver(raiz, "/usr/lib/locale/locale-archive").is_some_and(|(fin, a)| {
            a.tamano < 256 << 20
                && contexto()
                    .archivos
                    .leer_todo(&format!("{}{}", raiz, fin))
                    .is_ok_and(|t| t.windows(10).any(|v| v == b"es_MX.utf8"))
        });
    if hay { "es_MX.UTF-8" } else { "C.UTF-8" }
}

/// El nombre como cabe en un campo de `passwd`.
pub fn campo(texto: &str) -> String {
    texto.chars().map(|c| if c == ':' || c == ',' || c.is_control() { '_' } else { c }).collect()
}

fn unir_renglones(renglones: &[String]) -> String {
    let mut t = renglones.join("\n");
    t.push('\n');
    t
}

/// `None` si la persona ya está como debe.
fn con_persona_en_passwd(texto: &str, p: &Persona, shell: &str) -> Option<String> {
    // Root ya está en toda distribución.
    if p.uid == 0 {
        return None;
    }
    let nombre = campo(&p.nombre);
    let (uid, gid) = (format!("{}", p.uid), format!("{}", p.gid));
    let inicio = campo(&a_linux("", &p.inicio));
    let campos = |r: &str| -> Vec<String> { r.split(':').map(String::from).collect() };
    let esta = texto.lines().map(campos).any(|c| c.len() == 7 && c[0] == nombre && c[2] == uid && c[3] == gid && c[5] == inicio);
    if esta {
        return None;
    }
    let mut renglones: Vec<String> = texto
        .lines()
        .filter(|r| {
            let c = campos(r);
            c.first() != Some(&nombre) && c.get(2) != Some(&uid)
        })
        .map(String::from)
        .collect();
    renglones.push(format!("{}:x:{}:{}:{}:{}:{}", nombre, uid, gid, nombre, inicio, shell));
    Some(unir_renglones(&renglones))
}

fn con_persona_en_group(texto: &str, p: &Persona) -> Option<String> {
    let nombre = campo(&p.nombre);
    let mut renglones: Vec<String> = texto.lines().map(String::from).collect();
    let gid_de = |r: &str| r.split(':').nth(2).and_then(|g| g.parse::<u32>().ok());
    let mut cambio = false;
    if p.gid != 0 && !renglones.iter().any(|r| gid_de(r) == Some(p.gid)) {
        let tomado = renglones.iter().any(|r| r.split(':').next() == Some(nombre.as_str()));
        let grupo = if tomado { format!("{}-nuvarok", nombre) } else { nombre.clone() };
        renglones.push(format!("{}:x:{}:", grupo, p.gid));
        cambio = true;
    }
    for &g in p.grupos.iter().filter(|g| **g != p.gid) {
        match renglones.iter_mut().find(|r| gid_de(r) == Some(g)) {
            Some(r) => {
                let miembros = r.split(':').nth(3).unwrap_or("");
                if !miembros.split(',').any(|m| m == nombre) {
                    if !miembros.is_empty() {
                        r.push(',');
                    } else if r.split(':').count() < 4 {
                        r.push(':');
                    }
                    r.push_str(&nombre);
                    cambio = true;
                }
            }
            None => {
                renglones.push(format!("nuvarok{}:x:{}:{}", g, g, nombre));
                cambio = true;
            }
        }
    }
    cambio.then(|| unir_renglones(&renglones))
}

fn con_persona_en_shadow(texto: &str, p: &Persona) -> Option<String> {
    let nombre = campo(&p.nombre);
    if p.uid == 0 || texto.lines().any(|r| r.split(':').next() == Some(nombre.as_str())) {
        return None;
    }
    let mut renglones: Vec<String> = texto.lines().map(String::from).collect();
    // La contraseña es la de Nuvarok: aquí no entra con ninguna.
    renglones.push(format!("{}:!:20000:0:99999:7:::", nombre));
    Some(unir_renglones(&renglones))
}

fn es_id_de_maquina(texto: &str) -> bool {
    let t = texto.trim_end();
    t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()) && t.bytes().any(|b| b != b'0')
}

/// Sale de la carpeta de la distribución: el mismo en cada sesión y otro en
/// cada instalación.
fn id_de_maquina(mundo: &Mundo) -> String {
    let marca = contexto().archivos.atributos(&mundo.raiz).map_or((0, 0, 0), |a| (a.nodo, a.creacion.segundos, a.creacion.nanosegundos));
    let semilla = format!("{} {:?} {}", mundo.raiz, marca, *mundo.equipo.tomar());
    let fnv = |inicio: u64| semilla.bytes().fold(inicio, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!("{:016x}{:016x}\n", fnv(0xcbf2_9ce4_8422_2325), fnv(0x6c62_272e_07bb_0142))
}

// ---- Archivos superpuestos ------------------------------------------------

#[derive(Clone)]
enum Contenido {
    /// El del disco con la persona.
    Passwd(&'static str),
    Group,
    Resolv,
    Montajes(Weak<Montajes>),
    Fijo(String),
    /// Un guion que se puede ejecutar.
    Guion(&'static str),
}

struct Superpuesto {
    /// Ruta en los archivos de Nuvarok de lo que tapa.
    debajo: String,
    nodo: u64,
    contenido: Contenido,
}

impl Superpuesto {
    /// Se arma cada vez: el disco y la red cambian.
    fn texto(&self) -> Vec<u8> {
        let disco = || {
            let t = contexto().archivos.leer_todo(&self.debajo).unwrap_or_default();
            String::from_utf8_lossy(&t).into_owned()
        };
        let persona = &contexto().persona;
        match &self.contenido {
            Contenido::Passwd(shell) => {
                let t = disco();
                con_persona_en_passwd(&t, persona, shell).unwrap_or(t).into_bytes()
            }
            Contenido::Group => {
                let t = disco();
                con_persona_en_group(&t, persona).unwrap_or(t).into_bytes()
            }
            Contenido::Resolv => crate::red::resolv_conf().into_bytes(),
            Contenido::Montajes(m) => {
                let lista = m.upgrade().map(|m| m.lista.tomar().clone()).unwrap_or_default();
                let mut t = String::new();
                for m in lista {
                    let punto = String::from_utf8_lossy(&m.punto);
                    t.push_str(&format!("{} {} {} {} 0 0\n", m.fuente, punto, m.tipo, m.opciones));
                }
                t.into_bytes()
            }
            Contenido::Fijo(t) => t.clone().into_bytes(),
            Contenido::Guion(t) => Vec::from(t.as_bytes()),
        }
    }

    fn atributos(&self, largo: usize) -> Estado {
        Estado {
            aparato: 0x4e56,
            nodo: self.nodo,
            modo: modo::REGULAR | if matches!(self.contenido, Contenido::Guion(_)) { 0o555 } else { 0o444 },
            enlaces: 1,
            tamano: largo as u64,
            tamano_bloque: 4096,
            bloques: (largo as u64).div_ceil(512),
            ..Estado::default()
        }
    }
}

impl Nodo for Superpuesto {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.atributos(self.texto().len()))
    }

    fn abrir(self: Arc<Self>, _h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        if banderas & o::MODO != o::SOLO_LEER || banderas & o::TRUNCAR != 0 {
            return Err(Errno::EROFS);
        }
        let datos = self.texto();
        let estado = self.atributos(datos.len());
        Ok(Arc::new(Abierta { datos, estado }))
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

struct Abierta {
    datos: Vec<u8>,
    estado: Estado,
}

impl Archivo for Abierta {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let desde = usize::try_from(posicion).unwrap_or(usize::MAX).min(self.datos.len());
        d.poner(&self.datos[desde..])
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.estado)
    }

    fn mapear(&self, _h: &Hilo, escribible: bool) -> Res<Mapeable> {
        if escribible {
            return Err(Errno::EACCES);
        }
        let memoria = nv::Memoria::crear(self.datos.len().max(1) as u64)?;
        if !self.datos.is_empty() {
            memoria.escribir(0, &self.datos)?;
        }
        Ok(Mapeable::Memoria { memoria: Arc::new(memoria), tamano: self.datos.len() as u64 })
    }

    fn nombre(&self) -> String {
        String::from("superpuesto")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Un archivo de la distribución que sirve la personalidad con `texto`, esté o
/// no en sus sistemas de archivos.
pub fn superponer_texto(mundo: &Mundo, punto: &str, texto: String) {
    superponer(mundo, punto.as_bytes(), Contenido::Fijo(texto));
}

/// Tapa `punto` con lo que diga `contenido`; devuelve el número del montaje.
fn superponer(mundo: &Mundo, punto: &[u8], contenido: Contenido) -> u32 {
    let debajo = format!("{}{}", mundo.raiz, String::from_utf8_lossy(punto));
    let id = crate::archivos::montajes::numero_nuevo();
    mundo.montajes.agregar(Montaje {
        id,
        padre: id,
        punto: punto.to_vec(),
        sistema: id,
        dentro: b"/".to_vec(),
        conjunto: Arc::downgrade(&mundo.montajes),
        raiz: Arc::new(Superpuesto { debajo, nodo: u64::from(id), contenido }),
        fuente: String::from("nuvarok"),
        tipo: String::from("nuvarok"),
        opciones: String::from("ro"),
        solo_lectura: true,
    });
    id
}
