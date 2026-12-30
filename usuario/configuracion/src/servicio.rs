//! El servicio: vigila los archivos de la máquina y los de cada persona, los
//! comprueba, guarda lo aprobado de las claves protegidas y avisa a cada quien
//! de lo que le cambió.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::{Cambios, Credencial, ErrorArchivos, Permisos, Tiempo, TipoNodo};
use entorno::ancla::{Ancla, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::{CARPETA, CARPETA_GUIA, PENDIENTE, RUTA_ANTERIOR, RUTA_VIEJA, carpeta_personal, orden};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use nv::canal::ManijaRecibida;
use nv::interfaz::Instante;
use nv::tiempo::{Duracion, Instante as Momento};
use nv::{Canal, Error, eprintln, println};
use usuarios::Cliente as Usuarios;
use usuarios::protocolo::InfoSesion;

use crate::esquema::{self, fabrica, protegida};
use crate::formato::{Clase, Documento, trozos};

/// Lo aprobado de las claves protegidas. Solo lo escribe este servicio.
pub const RUTA_APROBADA: &str = "/sistema/ancla/configuracion-aprobada.txt";
/// El derecho que deja cambiar la configuración de la máquina sin ser el dueño.
pub const DERECHO: &str = "sistema.configurar";
/// El grupo cuyos miembros pueden editar los archivos de la máquina.
pub const GRUPO: &str = "configuracion";
/// No se lee como configuración aunque sea `.txt`.
const LEEME: &str = "LEEME.txt";
/// La guía de antes, que ya no se escribe.
const GUIA_VIEJA: &str = "/sistema/configuracion-guia.txt";

const MAX_ARCHIVO: u64 = 256 * 1024;
/// Archivos de una carpeta, y aparte los que se incluyen.
const MAX_HOJAS: usize = 64;
const MAX_HONDURA: usize = 4;
const MAX_PROBLEMAS: usize = 100;
const MAX_SUSCRITOS: usize = 64;
/// Lo que se manda en una respuesta de `TODO` o `GUIA`, y en un aviso.
const MAX_PAGINA: usize = 48 * 1024;
const MAX_AVISO: usize = 32 * 1024;
/// Referencias a variables que se siguen en un valor, y lo que puede llegar a medir.
const MAX_REFERENCIAS: usize = 256;
const MAX_VALOR: usize = 4096;

/// Lo que cambia si un archivo se escribe o se reemplaza.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Marca {
    nodo: u64,
    tamano: u64,
    modificacion: Tiempo,
}

struct Hoja {
    ruta: String,
    doc: Documento,
    utf8: bool,
}

/// Los archivos de una carpeta, en el orden en que pesan: primero los incluidos
/// y detrás los suyos, por nombre.
#[derive(Default)]
struct Capa {
    carpeta: String,
    /// La de la máquina: solo se lee lo que todos pueden leer.
    de_la_maquina: bool,
    hojas: Vec<Hoja>,
    /// Cuántas de las primeras son incluidas.
    incluidas: usize,
    /// Lo que se pidió incluir, esté o no.
    pedidas: Vec<String>,
    firma: Vec<(String, Option<Marca>)>,
    /// Archivos que parecen a medio escribir: se les da otra vuelta.
    a_medias: Vec<(String, Marca)>,
    faltaba: bool,
    /// Lo que no se pudo leer.
    fallos: Vec<String>,
    leida: bool,
}

/// Lo que rige para alguien.
#[derive(Default)]
struct Vista {
    /// Lo escrito con valor bueno (o el último bueno).
    escritas: BTreeMap<String, String>,
    vigente: BTreeMap<String, String>,
    problemas: Vec<String>,
}

struct Persona {
    /// Con su credencial: lee y escribe lo que ella puede.
    archivos: Archivos,
    capa: Capa,
    vista: Vista,
}

struct Escrita {
    valor: String,
    /// Archivo y línea.
    donde: String,
}

/// Las capas puestas una sobre otra.
#[derive(Default)]
struct Junto {
    escritas: BTreeMap<String, Escrita>,
    objetos: Vec<(String, String)>,
    problemas: Vec<String>,
    /// Hay algo que no se entiende: que una clave falte no dice que se quitara.
    roto: bool,
}

#[derive(Clone)]
enum Identidad {
    /// La primera conexión y las que salen de ella sin identificarse.
    Todo,
    /// La de la persona cuyo testigo se adjuntó.
    De(Rc<Canal>, Rc<str>),
}

/// Quién pide un cambio.
struct Quien {
    persona: Option<Rc<str>>,
    nombre: String,
    /// Si puede cambiar lo de la máquina.
    maquina: bool,
}

struct Configuracion {
    archivos: Archivos,
    usuarios: Usuarios,
    ancla: Ancla,
    maquina: Capa,
    /// Lo de las conexiones sin persona: fábrica y máquina.
    general: Vista,
    personas: BTreeMap<String, Persona>,
    aprobadas: BTreeMap<String, String>,
    /// Ruta, texto y la marca con que ya se comprobó.
    guias: Vec<(String, String, Option<Marca>)>,
    identidades: BTreeMap<u64, Identidad>,
    suscritos: Vec<(Option<Rc<str>>, nv::canal::Buzon)>,
    proximo: Momento,
}

fn fallo_archivos(que: &str, e: archivos::ErrorServicio) -> Fallo {
    Fallo::nuevo(Error::Hardware, format!("configuración: {}: {}", que, e))
}

fn marca(cli: &Archivos, ruta: &str) -> Option<Marca> {
    let a = cli.atributos(ruta).ok()?;
    Some(Marca { nodo: a.nodo, tamano: a.tamano, modificacion: a.modificacion })
}

/// Los `.txt` de una carpeta, por nombre. Que no esté es no tener ninguno.
fn de_la_carpeta(cli: &Archivos, carpeta: &str) -> R<Vec<String>> {
    let entradas = match cli.directorio(carpeta) {
        Ok(e) => e,
        Err(e) if e.es(ErrorArchivos::NoExiste) => return Ok(Vec::new()),
        Err(e) => return Err(fallo_archivos(carpeta, e)),
    };
    let mut v: Vec<String> = entradas
        .into_iter()
        .filter(|e| matches!(e.tipo, TipoNodo::Archivo | TipoNodo::EnlaceSimbolico))
        .filter_map(|e| String::from_utf8(e.nombre).ok())
        .filter(|n| n.ends_with(".txt") && n != LEEME)
        .map(|n| format!("{}/{}", carpeta, n))
        .collect();
    v.sort();
    v.truncate(MAX_HOJAS);
    Ok(v)
}

fn leer_hoja(cli: &Archivos, ruta: &str, de_la_maquina: bool) -> Result<Vec<u8>, String> {
    let a = cli.abrir_lectura(ruta).map_err(|e| e.to_string())?;
    if a.atributos.tipo != TipoNodo::Archivo {
        return Err(String::from("no es un archivo"));
    }
    if a.atributos.tamano > MAX_ARCHIVO {
        return Err(format!("pasa de {} bytes: no se lee", MAX_ARCHIVO));
    }
    // Este servicio puede leerlo todo: un enlace no debe sacar lo que no es de todos.
    if de_la_maquina && a.atributos.permisos.0 & 0o004 == 0 {
        return Err(String::from("no la pueden leer todos (permisos): no se lee"));
    }
    a.leer_todo().map_err(|e| e.to_string())
}

/// Lo que se incluye va dentro de la carpeta.
fn ruta_incluida(carpeta: &str, n: &str) -> Option<String> {
    let dentro = !n.starts_with('~') && n.split('/').all(|p| !matches!(p, "" | "." | ".."));
    dentro.then(|| format!("{}/{}", carpeta, n))
}

struct Lectura<'a> {
    cli: &'a Archivos,
    carpeta: &'a str,
    de_la_maquina: bool,
    propias: &'a [String],
    incluidas: Vec<Hoja>,
    pedidas: Vec<String>,
    fallos: Vec<String>,
    cortadas: Vec<(String, Marca)>,
}

impl Lectura<'_> {
    /// Lee un archivo y, antes de darlo, lo que él incluye.
    fn hoja(&mut self, ruta: &str, hondura: usize) -> Option<Hoja> {
        let bytes = match leer_hoja(self.cli, ruta, self.de_la_maquina) {
            Ok(b) => b,
            Err(e) => {
                self.fallos.push(format!("{}: {}", ruta, e));
                return None;
            }
        };
        if !bytes.is_empty()
            && !bytes.ends_with(b"\n")
            && let Some(m) = marca(self.cli, ruta)
        {
            self.cortadas.push((String::from(ruta), m));
        }
        let doc = Documento::leer(&String::from_utf8_lossy(&bytes));
        let pide: Vec<String> = doc
            .lineas()
            .into_iter()
            .filter_map(|(_, c)| match c {
                Clase::Clave { seccion, nombre, valor } if seccion == "incluir" && nombre == "archivos" => Some(valor),
                _ => None,
            })
            .flat_map(|v| v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from))
            .collect();
        for n in pide {
            let Some(otra) = ruta_incluida(self.carpeta, &n) else {
                self.fallos.push(format!("{}: «{}» no se puede incluir: la ruta va dentro de la carpeta", ruta, n));
                continue;
            };
            if self.propias.contains(&otra) || self.pedidas.contains(&otra) {
                continue;
            }
            if hondura >= MAX_HONDURA || self.pedidas.len() >= MAX_HOJAS {
                self.fallos.push(format!("{}: «{}» no se incluye: son demasiados archivos incluidos", ruta, n));
                continue;
            }
            self.pedidas.push(otra.clone());
            if let Some(h) = self.hoja(&otra, hondura + 1) {
                self.incluidas.push(h);
            }
        }
        Some(Hoja { ruta: String::from(ruta), doc, utf8: core::str::from_utf8(&bytes).is_ok() })
    }
}

/// Mira la carpeta y la lee si cambió. Con `ya`, la lee de todos modos.
fn leer_capa(cli: &Archivos, capa: &mut Capa, ya: bool) -> R<bool> {
    let propias = de_la_carpeta(cli, &capa.carpeta)?;
    let firma: Vec<(String, Option<Marca>)> = propias.iter().chain(&capa.pedidas).map(|r| (r.clone(), marca(cli, r))).collect();
    if !ya && capa.leida {
        if firma == capa.firma {
            capa.faltaba = false;
            return Ok(false);
        }
        // Hay editores que borran y vuelven a crear: se espera una vuelta.
        let se_fue = capa.firma.iter().any(|(r, m)| m.is_some() && !firma.iter().any(|(s, n)| s == r && n.is_some()));
        if se_fue && !capa.faltaba {
            capa.faltaba = true;
            return Ok(false);
        }
    }
    capa.faltaba = false;
    let mut l = Lectura {
        cli,
        carpeta: &capa.carpeta,
        de_la_maquina: capa.de_la_maquina,
        propias: &propias,
        incluidas: Vec::new(),
        pedidas: Vec::new(),
        fallos: Vec::new(),
        cortadas: Vec::new(),
    };
    let suyas: Vec<Hoja> = propias.iter().filter_map(|r| l.hoja(r, 0)).collect();
    let Lectura { incluidas, pedidas, fallos, cortadas, .. } = l;
    if !ya && cortadas.iter().any(|c| !capa.a_medias.contains(c)) {
        capa.a_medias = cortadas;
        return Ok(false);
    }
    let mut firma: Vec<(String, Option<Marca>)> = firma.into_iter().filter(|(r, _)| propias.contains(r)).collect();
    firma.extend(pedidas.iter().map(|r| (r.clone(), marca(cli, r))));
    capa.firma = firma;
    capa.incluidas = incluidas.len();
    capa.hojas = incluidas;
    capa.hojas.extend(suyas);
    capa.pedidas = pedidas;
    capa.fallos = fallos;
    capa.leida = true;
    Ok(true)
}

fn variables(capa: &Capa, v: &mut BTreeMap<String, String>) {
    for h in &capa.hojas {
        for (_, c) in h.doc.lineas() {
            if let Clase::Clave { seccion, nombre, valor } = c
                && seccion == "variables"
            {
                v.insert(nombre, String::from(valor));
            }
        }
    }
}

/// Cambia cada `$nombre` de una variable definida; lo demás queda como está.
fn sustituir(valor: &str, variables: &BTreeMap<String, String>, quedan: &mut usize) -> String {
    let mut s = String::new();
    let mut resto = valor;
    while let Some(i) = resto.find('$') {
        s.push_str(&resto[..i]);
        resto = &resto[i + 1..];
        let largo = resto.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(resto.len());
        match variables.get(&resto[..largo]) {
            Some(v) if *quedan > 0 && s.len() < MAX_VALOR => {
                *quedan -= 1;
                s.push_str(&sustituir(v, variables, quedan));
                resto = &resto[largo..];
            }
            _ => s.push('$'),
        }
    }
    s.push_str(resto);
    s
}

fn juntar(maquina: &Capa, persona: Option<&Capa>) -> Junto {
    let mut j = Junto::default();
    let mut de_maquina = BTreeMap::new();
    variables(maquina, &mut de_maquina);
    let mut de_todos = de_maquina.clone();
    if let Some(p) = persona {
        variables(p, &mut de_todos);
    }
    for (capa, de_persona) in core::iter::once((maquina, false)).chain(persona.map(|p| (p, true))) {
        j.roto |= !capa.fallos.is_empty();
        j.problemas.extend(capa.fallos.iter().cloned());
        let mut en_la_capa: BTreeMap<String, String> = BTreeMap::new();
        for (i, hoja) in capa.hojas.iter().enumerate() {
            let ruta = &hoja.ruta;
            if !hoja.utf8 {
                j.roto = true;
                j.problemas.push(format!("{}: no es texto UTF-8 entero: hay bytes que no se entienden", ruta));
            }
            for (n, c) in hoja.doc.lineas() {
                let donde = format!("{} línea {}", ruta, n);
                match c {
                    Clase::Mala(porque) => {
                        j.roto = true;
                        j.problemas.push(format!("{}: {}", donde, porque));
                    }
                    Clase::Seccion(h) if h != "variables" && h != "incluir" => match esquema::encabezado(&h) {
                        Ok((tema, _, _)) if de_persona && !tema.personal => j.problemas.push(format!(
                            "{}: [{}] es de la máquina y aquí no vale: se cambia en {}/{}",
                            donde, h, CARPETA, tema.archivo
                        )),
                        Ok((_, _, e)) => {
                            let objeto = (String::from(e.tipo), String::from(e.objeto));
                            if !e.objeto.is_empty() && !j.objetos.contains(&objeto) {
                                j.objetos.push(objeto);
                            }
                        }
                        Err(porque) => {
                            if !esquema::es_vieja(&h) {
                                j.problemas.push(format!("{}: {}", donde, porque));
                            }
                        }
                    },
                    Clase::Clave { seccion, nombre, valor } => {
                        if matches!(seccion.as_str(), "variables" | "incluir" | "?") {
                            continue;
                        }
                        let k = match esquema::nombre_canonico(&format!("{}.{}", seccion, nombre)) {
                            Ok(k) => k,
                            Err(porque) => {
                                // Un encabezado malo ya se dijo.
                                if esquema::encabezado(&seccion).is_ok() {
                                    j.problemas.push(format!("{}: {}", donde, porque));
                                }
                                continue;
                            }
                        };
                        let personal = esquema::es_personal(&k);
                        if de_persona && !personal {
                            continue;
                        }
                        if i >= capa.incluidas
                            && let Some(antes) = en_la_capa.insert(k.clone(), donde.clone())
                        {
                            j.problemas.push(format!("{}: «{}» ya estaba en {}; vale la de {}", donde, k, antes, donde));
                        }
                        let mut quedan = MAX_REFERENCIAS;
                        let valor = sustituir(valor, if personal { &de_todos } else { &de_maquina }, &mut quedan);
                        j.escritas.insert(k, Escrita { valor, donde });
                    }
                    _ => {}
                }
            }
        }
    }
    j
}

/// Escritura atómica: archivo nuevo, vaciar y renombrar, con los permisos que
/// ya tenía. `maquina`: dueño, grupo y permisos si no existía, que también se
/// conservan; sin él es de una persona y queda a su nombre.
fn escribir(cli: &Archivos, ruta: &str, datos: &[u8], maquina: Option<(u32, u32, u16)>) -> R<()> {
    let nuevo = maquina.unwrap_or((0, 0, 0o644));
    let (dueno, grupo, permisos) = match cli.atributos(ruta) {
        Ok(a) => (a.dueno, a.grupo, a.permisos),
        Err(e) if e.es(ErrorArchivos::NoExiste) => (nuevo.0, nuevo.1, Permisos(nuevo.2)),
        Err(e) => return Err(fallo_archivos(ruta, e)),
    };
    let temporal = format!("{}.nuevo", ruta);
    // Puede haber quedado de un corte; si no está, no pasa nada.
    let _ = cli.borrar(&temporal);
    let hecho = (|| -> Result<(), archivos::ErrorServicio> {
        let a = cli.crear_nuevo(&temporal, u32::from(permisos.0))?;
        if a.escribir(datos)? != datos.len() {
            return Err(archivos::ErrorServicio::Sistema(Error::SinRecursos));
        }
        let (dueno, grupo) = (maquina.map(|_| dueno), maquina.map(|_| grupo));
        a.cambiar(&Cambios { dueno, grupo, permisos: Some(permisos), ..Cambios::NINGUNO }, false)?;
        a.vaciar()?;
        drop(a);
        cli.renombrar(&temporal, ruta)
    })();
    hecho.map_err(|e| {
        let _ = cli.borrar(&temporal);
        fallo_archivos(&format!("escribir {}", ruta), e)
    })
}

/// Adónde lleva una ruta que puede ser un enlace.
fn seguir(cli: &Archivos, ruta: &str) -> String {
    let mut ruta = String::from(ruta);
    for _ in 0..8 {
        if !cli.atributos_sin_seguir(&ruta).is_ok_and(|a| a.tipo == TipoNodo::EnlaceSimbolico) {
            break;
        }
        let Some(destino) = cli.leer_enlace(&ruta).ok().and_then(|d| String::from_utf8(d).ok()) else { break };
        ruta = match ruta.rsplit_once('/') {
            Some((carpeta, _)) if !destino.starts_with('/') => format!("{}/{}", carpeta, destino),
            _ => destino,
        };
    }
    ruta
}

fn falta(cli: &Archivos, ruta: &str) -> bool {
    cli.atributos_sin_seguir(ruta).is_err_and(|e| e.es(ErrorArchivos::NoExiste))
}

/// Si en `ruta` hay un LEEME escrito por este servicio que ya no dice `texto`.
fn leeme_de_antes(cli: &Archivos, ruta: &str, texto: &str) -> bool {
    cli.atributos_sin_seguir(ruta).is_ok_and(|a| a.tipo == TipoNodo::Archivo)
        && cli.leer_todo(ruta).is_ok_and(|b| b != texto.as_bytes() && b.starts_with(esquema::LEEME_EMPIEZA.as_bytes()))
}

/// La primera vez que entra, su carpeta con cada clave comentada, los enlaces a
/// lo de la máquina y a la guía, y el LEEME.
fn preparar_persona(cli: &Archivos, casa: &str, carpeta: &str) -> Result<(), archivos::ErrorServicio> {
    let nueva = falta(cli, carpeta);
    if nueva {
        for d in [format!("{}/.config", casa), String::from(carpeta)] {
            match cli.crear_directorio(&d, 0o755) {
                Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(e),
                _ => {}
            }
        }
        for (nombre, texto) in esquema::archivos_personales() {
            cli.escribir_archivo(&format!("{}/{}", carpeta, nombre), texto.as_bytes(), 0o644)?;
        }
    }
    let (leeme, texto) = (format!("{}/{}", carpeta, LEEME), esquema::leeme(true));
    if nueva || leeme_de_antes(cli, &leeme, &texto) {
        cli.escribir_archivo(&leeme, texto.as_bytes(), 0o644)?;
    }
    for (nombre, destino) in [("sistema", CARPETA), ("guia", CARPETA_GUIA)] {
        let ruta = format!("{}/{}", carpeta, nombre);
        if falta(cli, &ruta) {
            cli.crear_simbolico(&ruta, destino)?;
        }
    }
    Ok(())
}

impl Configuracion {
    fn grupo(&self) -> u32 {
        // Sin el grupo, los archivos quedan para el dueño.
        self.usuarios.info_grupo(GRUPO).map_or(0, |g| g.gid)
    }

    fn crear_directorio(&self, ruta: &str, permisos: u32) -> R<()> {
        match self.archivos.crear_directorio(ruta, permisos) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => Err(fallo_archivos(ruta, e)),
            _ => Ok(()),
        }
    }

    /// La carpeta de la máquina (o la que la va a ser), de su grupo.
    fn crear_carpeta(&self, ruta: &str) -> R<()> {
        self.crear_directorio(ruta, 0o775)?;
        let cambios = Cambios { grupo: Some(self.grupo()), permisos: Some(Permisos(0o775)), ..Cambios::NINGUNO };
        self.archivos.cambiar(ruta, &cambios, false).map(drop).map_err(|e| fallo_archivos(ruta, e))
    }

    fn escribir_de_maquina(&self, ruta: &str, texto: &str) -> R<()> {
        escribir(&self.archivos, ruta, texto.as_bytes(), Some((0, self.grupo(), 0o664)))
    }

    fn escribir_iniciales(&self, cambios: &[(&str, &str)]) -> R<()> {
        self.crear_carpeta(CARPETA)?;
        for (nombre, texto) in esquema::archivos_iniciales(cambios) {
            self.escribir_de_maquina(&format!("{}/{}", CARPETA, nombre), &texto)?;
        }
        println!("configuracion: «{}» no tenía archivos: se escribieron", CARPETA);
        Ok(())
    }

    /// Reparte el archivo único de antes en la carpeta, y lo renombra.
    fn migrar(&self) -> R<()> {
        if marca(&self.archivos, RUTA_VIEJA).is_none() || !falta(&self.archivos, CARPETA) {
            return Ok(());
        }
        let bytes = self.archivos.leer_todo(RUTA_VIEJA).map_err(|e| fallo_archivos(RUTA_VIEJA, e))?;
        let mut archivos: BTreeMap<&str, String> = BTreeMap::new();
        for (seccion, trozo) in trozos(&String::from_utf8_lossy(&bytes)) {
            let texto = archivos.entry(esquema::archivo_de_seccion(&seccion).unwrap_or("otros.txt")).or_default();
            if !texto.is_empty() && !texto.ends_with('\n') {
                texto.push('\n');
            }
            texto.push_str(&trozo);
        }
        // Aparte y renombrada al final: un corte no deja la mitad.
        let temporal = format!("{}.nueva", CARPETA);
        for ruta in de_la_carpeta(&self.archivos, &temporal)? {
            self.archivos.borrar(&ruta).map_err(|e| fallo_archivos(&ruta, e))?;
        }
        self.crear_carpeta(&temporal)?;
        for (nombre, texto) in archivos {
            self.escribir_de_maquina(&format!("{}/{}", temporal, nombre), &texto)?;
        }
        self.archivos.renombrar(&temporal, CARPETA).map_err(|e| fallo_archivos(CARPETA, e))?;
        let anterior = (1..100u32)
            .map(|n| if n == 1 { String::from(RUTA_ANTERIOR) } else { RUTA_ANTERIOR.replace(".txt", &format!("-{}.txt", n)) })
            .find(|r| falta(&self.archivos, r));
        if let Some(anterior) = anterior {
            self.archivos.renombrar(RUTA_VIEJA, &anterior).map_err(|e| fallo_archivos(RUTA_VIEJA, e))?;
            println!("configuracion: «{}» se repartió en «{}» y quedó como «{}»", RUTA_VIEJA, CARPETA, anterior);
        }
        // Es de este servicio y describe el archivo que ya no está.
        let _ = self.archivos.borrar(GUIA_VIEJA);
        Ok(())
    }

    /// Quita de los archivos de la máquina las claves que este servicio escribió y ya
    /// no existen, con su comentario. Las que escribió una persona se quedan y se dicen.
    fn quitar_muertas(&self) -> R<()> {
        for ruta in de_la_carpeta(&self.archivos, CARPETA)? {
            if !self.archivos.atributos_sin_seguir(&ruta).is_ok_and(|a| a.tipo == TipoNodo::Archivo) {
                continue;
            }
            let bytes = self.archivos.leer_todo(&ruta).map_err(|e| fallo_archivos(&ruta, e))?;
            // Lo que no es texto no se vuelve a escribir.
            let Ok(texto) = core::str::from_utf8(&bytes) else { continue };
            let doc = Documento::leer(texto);
            let mut sobran = Vec::new();
            for (n, c) in doc.lineas() {
                if let Clase::Clave { seccion, nombre, .. } = c
                    && n > 1
                    && esquema::nombre_canonico(&format!("{}.{}", seccion, nombre)).is_err()
                    && texto.lines().nth(n - 2).is_some_and(|l| l.starts_with("# ") && l.contains(esquema::DE_FABRICA))
                {
                    sobran.extend([n - 1, n]);
                }
            }
            if !sobran.is_empty() {
                let queda: String =
                    texto.split_inclusive('\n').enumerate().filter(|(i, _)| !sobran.contains(&(i + 1))).map(|(_, l)| l).collect();
                self.escribir_de_maquina(&ruta, &queda)?;
                println!("configuracion: «{}»: se quitaron {} claves que ya no existen", ruta, sobran.len() / 2);
            }
        }
        Ok(())
    }

    fn aprobada(&self, clave: &str) -> String {
        self.aprobadas.get(clave).cloned().or_else(|| fabrica().remove(clave)).unwrap_or_default()
    }

    fn guardar_aprobadas(&self) -> R<()> {
        let mut doc = Documento::leer("# Lo aprobado con super sudo de las claves protegidas. Lo escribe el servicio configuracion.\n");
        for (k, v) in &self.aprobadas {
            if let Some((s, n)) = k.split_once('.') {
                doc.fijar(s, n, v);
            }
        }
        escribir(&self.archivos, RUTA_APROBADA, doc.texto().as_bytes(), Some((0, 0, 0o600)))
    }

    /// Las claves protegidas que el documento da con un valor bueno.
    fn protegidas_del_archivo(doc: &Documento) -> BTreeMap<String, String> {
        let mut v = BTreeMap::new();
        for (_, c) in doc.lineas() {
            if let Clase::Clave { seccion, nombre, valor } = c
                && let Ok((k, x)) = esquema::comprobar(&format!("{}.{}", seccion, nombre), valor)
                && protegida(&k)
            {
                v.insert(k, x);
            }
        }
        v
    }

    /// Aprueba lo que los archivos de la máquina dicen de las claves protegidas;
    /// las que no traen vuelven a fábrica y las que traen mal no cambian.
    fn aprobar_archivo(&mut self) -> R<()> {
        let junto = juntar(&self.maquina, None);
        for (k, de_fabrica) in fabrica() {
            if !protegida(&k) {
                continue;
            }
            match junto.escritas.get(&k) {
                Some(e) => {
                    if let Ok((_, v)) = esquema::comprobar(&k, &e.valor) {
                        self.aprobadas.insert(k, v);
                    }
                }
                None if !junto.roto => drop(self.aprobadas.insert(k, de_fabrica)),
                None => {}
            }
        }
        self.guardar_aprobadas()
    }

    /// Recalcula lo que rige para `quien` y sus problemas, y avisa de lo que
    /// cambió. `quitada`: una clave que se acaba de quitar y no conserva su valor.
    fn evaluar(&mut self, quien: Option<&str>, quitada: Option<&str>) {
        let (capa, antes) = match quien {
            None => (None, &self.general),
            Some(q) => match self.personas.get(q) {
                Some(p) => (Some(&p.capa), &p.vista),
                None => return,
            },
        };
        let Junto { escritas: dadas, objetos, mut problemas, roto } = juntar(&self.maquina, capa);
        let mut escritas = BTreeMap::new();
        let mut malas = Vec::new();
        for (k, e) in &dadas {
            match esquema::comprobar(k, &e.valor) {
                Ok((_, v)) => drop(escritas.insert(k.clone(), v)),
                Err(porque) => {
                    if let Some(v) = antes.escritas.get(k) {
                        escritas.insert(k.clone(), v.clone());
                    }
                    malas.push((k, &e.donde, porque));
                }
            }
        }
        // Con líneas que no se entienden, que una clave falte no dice que se quitara.
        if roto {
            for (k, v) in &antes.escritas {
                if !dadas.contains_key(k) && quitada != Some(k.as_str()) {
                    escritas.insert(k.clone(), v.clone());
                }
            }
        }
        let mut nuevo = esquema::regir(&escritas, &objetos);
        for (k, donde, porque) in malas {
            let rige = nuevo.get(k).map_or("", String::as_str);
            problemas.push(format!("{}: {}; sigue «{}»", donde, porque, rige));
        }
        for (k, v) in &mut nuevo {
            if !protegida(k) {
                continue;
            }
            let aprobada = self.aprobada(k);
            if *v != aprobada {
                let donde = dadas.get(k).map_or("sin línea", |d| d.donde.as_str());
                problemas.push(format!(
                    "{}: «{}» = «{}» {}: es una clave protegida y sigue «{}» hasta aplicar con super sudo",
                    donde, k, v, PENDIENTE, aprobada
                ));
                *v = aprobada;
            }
        }
        problemas.truncate(MAX_PROBLEMAS);
        for p in problemas.iter().filter(|p| !antes.problemas.contains(p) && !(quien.is_some() && self.general.problemas.contains(p))) {
            eprintln!("configuracion: {}", p);
        }
        if problemas.is_empty() && !antes.problemas.is_empty() {
            println!("configuracion: {} ya no tiene problemas", quien.unwrap_or("la máquina"));
        }
        let cambiadas: BTreeSet<&String> =
            nuevo.keys().chain(antes.vigente.keys()).filter(|k| nuevo.get(*k) != antes.vigente.get(*k)).collect();
        let cambiadas: Vec<String> = cambiadas.into_iter().cloned().collect();
        let vista = Vista { escritas, vigente: nuevo, problemas };
        match quien {
            None => self.general = vista,
            Some(q) => {
                if let Some(p) = self.personas.get_mut(q) {
                    p.vista = vista;
                }
            }
        }
        if !cambiadas.is_empty() {
            self.avisar(quien, &cambiadas);
        }
    }

    fn evaluar_todo(&mut self) {
        self.evaluar(None, None);
        let nombres: Vec<String> = self.personas.keys().cloned().collect();
        for q in nombres {
            self.evaluar(Some(&q), None);
        }
    }

    fn avisar_a(&mut self, quien: Option<&str>, claves: &[String]) {
        let mut e = Escritor::default();
        e.textos(claves);
        self.suscritos.retain_mut(|(q, c)| {
            if q.as_deref() != quien {
                return true;
            }
            match c.enviar(&e.0) {
                Ok(()) => true,
                Err(Error::ParCerrado) => false,
                Err(error) => {
                    eprintln!("configuracion: un suscriptor no recibió el aviso: {} ({:?})", error.nombre(), error);
                    true
                }
            }
        });
    }

    /// Un aviso grande va en varios mensajes.
    fn avisar(&mut self, quien: Option<&str>, claves: &[String]) {
        let (mut desde, mut bytes) = (0, 0);
        for (i, c) in claves.iter().enumerate() {
            bytes += c.len() + 4;
            if bytes > MAX_AVISO {
                self.avisar_a(quien, &claves[desde..i]);
                (desde, bytes) = (i, c.len() + 4);
            }
        }
        self.avisar_a(quien, &claves[desde..]);
    }

    /// Las personas sin conexiones ni suscripciones ya no se vigilan. Una
    /// persona que solo es un testigo de su conexión sigue mientras esta.
    fn olvidar(&mut self) {
        let (identidades, suscritos) = (&self.identidades, &self.suscritos);
        self.personas.retain(|n, _| {
            identidades.values().any(|i| matches!(i, Identidad::De(_, q) if **q == **n))
                || suscritos.iter().any(|s| s.0.as_deref() == Some(n.as_str()))
        });
    }

    /// Mira los archivos. Con `ya`, los lee aunque no parezcan haber cambiado.
    fn revisar(&mut self, ya: bool, quitada: Option<&str>) -> R<()> {
        if de_la_carpeta(&self.archivos, CARPETA)?.is_empty() {
            if !ya && !self.maquina.faltaba {
                self.maquina.faltaba = true;
                return Ok(());
            }
            let de_fabrica = fabrica();
            let cambios: Vec<(&str, &str)> = self
                .general
                .escritas
                .iter()
                .filter(|(k, v)| de_fabrica.get(*k) != Some(*v))
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            self.escribir_iniciales(&cambios)?;
        }
        let cambio = leer_capa(&self.archivos, &mut self.maquina, ya)?;
        if cambio {
            self.evaluar(None, quitada);
        }
        let nombres: Vec<String> = self.personas.keys().cloned().collect();
        for q in nombres {
            let Some(p) = self.personas.get_mut(&q) else { continue };
            match leer_capa(&p.archivos, &mut p.capa, ya) {
                Ok(suyo) => {
                    if suyo || cambio {
                        self.evaluar(Some(&q), quitada);
                    }
                }
                Err(f) => eprintln!("configuracion: {}", f),
            }
        }
        Ok(())
    }

    /// Abre (o pone al día) lo de una persona. Sin directorio suyo no tiene capa
    /// y ve lo de la máquina.
    fn cargar_persona(&mut self, info: &InfoSesion) -> R<()> {
        let credencial = if info.dueno {
            Credencial::dueno_de_la_maquina(info.uid, info.gid)
        } else {
            let mut c = Credencial::nueva(info.uid, info.gid);
            for g in &info.grupos {
                c.agregar_grupo(*g);
            }
            c
        };
        let suyos = self.archivos.crear_conexion(&credencial, 0).map_err(|e| fallo_archivos("conexión de la persona", e))?;
        let casa = format!("/personas/{}", info.nombre);
        if suyos.atributos(&casa).is_err() {
            return Ok(());
        }
        let carpeta = carpeta_personal(&info.nombre);
        if let Err(e) = preparar_persona(&suyos, &casa, &carpeta) {
            eprintln!("configuracion: preparar {}: {}", carpeta, e);
        }
        match self.personas.get_mut(&info.nombre) {
            Some(p) => p.archivos = suyos,
            None => {
                let capa = Capa { carpeta, ..Capa::default() };
                self.personas.insert(info.nombre.clone(), Persona { archivos: suyos, capa, vista: Vista::default() });
            }
        }
        if let Some(p) = self.personas.get_mut(&info.nombre) {
            leer_capa(&p.archivos, &mut p.capa, true)?;
        }
        self.evaluar(Some(&info.nombre), None);
        Ok(())
    }

    /// Reescribe lo de la guía que no sea lo de este esquema.
    fn revisar_guia(&mut self) -> R<()> {
        self.crear_directorio(CARPETA_GUIA, 0o755)?;
        // Los del grupo escriben en la carpeta: un enlace ahí llevaría lejos.
        if !self.archivos.atributos_sin_seguir(CARPETA_GUIA).is_ok_and(|a| a.tipo == TipoNodo::Directorio) {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, format!("«{}» no es un directorio: la guía no se escribe", CARPETA_GUIA)));
        }
        for (ruta, texto, vista) in &mut self.guias {
            let ahora = marca(&self.archivos, ruta);
            if ahora.is_some() && ahora == *vista {
                continue;
            }
            if self.archivos.leer_todo(ruta).ok().as_deref() != Some(texto.as_bytes()) {
                escribir(&self.archivos, ruta, texto.as_bytes(), Some((0, 0, 0o644)))?;
            }
            *vista = marca(&self.archivos, ruta);
        }
        Ok(())
    }

    fn arrancar(&mut self) -> R<()> {
        self.crear_directorio("/sistema", 0o755)?;
        self.crear_directorio("/sistema/ancla", 0o700)?;
        self.migrar()?;
        // Si no se puede, siguen ahí y se dicen como problema.
        if let Err(e) = self.quitar_muertas() {
            println!("configuracion: {}", e.texto);
        }
        if de_la_carpeta(&self.archivos, CARPETA)?.is_empty() {
            self.escribir_iniciales(&[])?;
        }
        let leeme = format!("{}/{}", CARPETA, LEEME);
        let texto = esquema::leeme(false);
        if falta(&self.archivos, &leeme) || leeme_de_antes(&self.archivos, &leeme, &texto) {
            self.escribir_de_maquina(&leeme, &texto)?;
        }
        leer_capa(&self.archivos, &mut self.maquina, true)?;
        match self.archivos.leer_todo(RUTA_APROBADA) {
            Ok(b) => self.aprobadas = Self::protegidas_del_archivo(&Documento::leer(&String::from_utf8_lossy(&b))),
            // La primera vez, lo que hay lo escribió la instalación.
            Err(e) if e.es(ErrorArchivos::NoExiste) => self.aprobar_archivo()?,
            Err(e) => return Err(fallo_archivos(RUTA_APROBADA, e)),
        }
        self.revisar(true, None)?;
        self.revisar_guia()
    }

    fn persona_de(&self, conexion: u64) -> Option<Rc<str>> {
        match self.identidades.get(&conexion) {
            Some(Identidad::De(_, q)) => Some(q.clone()),
            _ => None,
        }
    }

    /// Lo que ve una conexión.
    fn vista(&self, conexion: u64) -> &Vista {
        self.persona_de(conexion).and_then(|q| self.personas.get(&*q)).map_or(&self.general, |p| &p.vista)
    }

    fn puede_escribir(&self, conexion: u64) -> R<Quien> {
        match self.identidades.get(&conexion) {
            Some(Identidad::Todo) => Ok(Quien { persona: None, nombre: String::new(), maquina: true }),
            Some(Identidad::De(testigo, persona)) => {
                let quien = self
                    .usuarios
                    .verificar(testigo, Some(DERECHO))
                    .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("no se pudo saber quién pide el cambio: {}", e)))?;
                Ok(Quien { persona: Some(persona.clone()), nombre: quien.nombre, maquina: quien.dueno || quien.tiene })
            }
            None => Err(Fallo::nuevo(Error::SinDerechos, "conexión desconocida")),
        }
    }

    /// Si la conexión de `ancla` adjunta tiene abierta la protección `que`.
    fn con_super_sudo(&self, manijas: Vec<ManijaRecibida>, que: u32) -> R<bool> {
        if manijas.is_empty() {
            return Ok(false);
        }
        let prueba = canal_adjunto(manijas)?;
        Ok(self.ancla.verificar(que, Some(&prueba))? & que != 0)
    }

    /// Edita el archivo donde está la clave o, si no está, el de su tema. Sin
    /// `valor` la quita de todos donde esté.
    fn editar(&self, suya: Option<&str>, clave: &str, valor: Option<&str>) -> R<()> {
        let (cli, capa) = match suya.and_then(|q| self.personas.get(q)) {
            Some(p) => (&p.archivos, &p.capa),
            None => (&self.archivos, &self.maquina),
        };
        // Dónde está y cómo se escribió en cada sitio (un atajo admite varias).
        let mut donde: Vec<(usize, String, String)> = Vec::new();
        for (i, h) in capa.hojas.iter().enumerate() {
            for (_, c) in h.doc.lineas() {
                if let Clase::Clave { seccion, nombre, .. } = c
                    && esquema::nombre_canonico(&format!("{}.{}", seccion, nombre)).ok().as_deref() == Some(clave)
                {
                    donde.push((i, seccion, nombre));
                }
            }
        }
        let guardar = |ruta: &str, doc: &Documento| match suya {
            Some(_) => escribir(cli, &seguir(cli, ruta), doc.texto().as_bytes(), None),
            None => self.escribir_de_maquina(ruta, &doc.texto()),
        };
        let editable = |h: &Hoja| {
            h.utf8.then(|| h.doc.clone()).ok_or_else(|| {
                Fallo::nuevo(Error::EstadoIncorrecto, format!("«{}» tiene bytes que no son UTF-8: editarlo los perdería; corríjalo primero", h.ruta))
            })
        };
        let Some(valor) = valor else {
            let hojas: BTreeSet<usize> = donde.iter().map(|d| d.0).collect();
            for i in hojas {
                let mut doc = editable(&capa.hojas[i])?;
                for (_, seccion, nombre) in donde.iter().filter(|d| d.0 == i) {
                    doc.quitar(seccion, nombre);
                }
                guardar(&capa.hojas[i].ruta, &doc)?;
            }
            return Ok(());
        };
        if let Some((i, seccion, nombre)) = donde.last() {
            let mut doc = editable(&capa.hojas[*i])?;
            doc.fijar(seccion, nombre, valor);
            return guardar(&capa.hojas[*i].ruta, &doc);
        }
        let (Some(archivo), Some((cabecera, corto))) = (esquema::archivo_de(clave), clave.rsplit_once('.')) else {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("«{}» no tiene sección", clave)));
        };
        let ruta = format!("{}/{}", capa.carpeta, archivo);
        let mut doc = match capa.hojas.iter().find(|h| h.ruta == ruta) {
            Some(h) => editable(h)?,
            None if falta(cli, &ruta) => Documento::default(),
            None => return Err(Fallo::nuevo(Error::EstadoIncorrecto, format!("«{}» no se pudo leer: no se edita", ruta))),
        };
        doc.fijar(cabecera, corto, valor);
        guardar(&ruta, &doc)
    }

    /// `FIJAR` (con `valor`) y `QUITAR` (sin él).
    fn cambiar(&mut self, conexion: u64, nombre: &str, valor: Option<&str>, manijas: Vec<ManijaRecibida>) -> R<()> {
        let quien = self.puede_escribir(conexion)?;
        let invalido = |e: String| Fallo::nuevo(Error::ArgumentoInvalido, e);
        let (clave, valor) = match valor {
            Some(v) => {
                let (k, v) = esquema::comprobar(nombre, v).map_err(invalido)?;
                (k, Some(v))
            }
            None => (esquema::nombre_canonico(nombre).map_err(invalido)?, None),
        };
        // Lo suyo lo cambia cada quien; lo de la máquina pide ser el dueño o el derecho.
        let suya = quien.persona.clone().filter(|q| esquema::es_personal(&clave) && self.personas.contains_key(&**q));
        if suya.is_none() && !quien.maquina {
            return Err(Fallo::nuevo(
                Error::SinDerechos,
                format!("«{}» no es el dueño de la máquina ni tiene el derecho «{}»", quien.nombre, DERECHO),
            ));
        }
        // Lo de la gráfica toca el aparato; lo demás protegido es del sistema.
        let que = if clave.starts_with("grafica.") { proteccion::APARATOS } else { proteccion::SISTEMA };
        let super_sudo = self.con_super_sudo(manijas, que)?;
        // Antes de editar, lo que se haya cambiado por fuera.
        self.revisar(true, None)?;
        let quedaria = valor.clone().or_else(|| fabrica().remove(&clave)).unwrap_or_default();
        if protegida(&clave) && quedaria != self.aprobada(&clave) {
            if !super_sudo {
                return Err(Fallo::nuevo(Error::SinDerechos, format!("«{}» es una clave protegida: cambiarla pide super sudo", clave)));
            }
        }
        if protegida(&clave) && super_sudo {
            self.aprobadas.insert(clave.clone(), quedaria);
            self.guardar_aprobadas()?;
        }
        self.editar(suya.as_deref(), &clave, valor.as_deref())?;
        self.revisar(true, valor.is_none().then_some(clave.as_str()))
    }
}

/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 1;

impl Atender for Configuracion {
    fn peticion(
        &mut self,
        _s: &mut Servidor,
        conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion> {
        let mut e = Escritor::default();
        match operacion {
            orden::LEER => {
                let nombre = cuerpo.texto()?;
                let vigente = &self.vista(conexion).vigente;
                let valor = match vigente.get(&nombre) {
                    Some(v) => Ok(v),
                    None => esquema::nombre_canonico(&nombre)
                        .and_then(|k| vigente.get(&k).ok_or_else(|| format!("«{}» no tiene nada asignado", k))),
                }
                .map_err(|t| Fallo::nuevo(Error::NoEncontrado, t))?;
                e.texto(valor);
            }
            orden::TODO => {
                let desde = cuerpo.u32().unwrap_or(0) as usize;
                let vigente = &self.vista(conexion).vigente;
                let mut pares: Vec<&String> = Vec::new();
                let (mut bytes, mut sigue) = (0, 0);
                for (i, (k, v)) in vigente.iter().enumerate().skip(desde) {
                    bytes += k.len() + v.len() + 8;
                    if bytes > MAX_PAGINA && !pares.is_empty() {
                        sigue = i as u32;
                        break;
                    }
                    pares.extend([k, v]);
                }
                e.textos(&pares);
                e.u32(sigue);
            }
            orden::FIJAR => {
                let (nombre, valor) = (cuerpo.texto()?, cuerpo.texto()?);
                self.cambiar(conexion, &nombre, Some(&valor), manijas)?;
            }
            orden::QUITAR => {
                let nombre = cuerpo.texto()?;
                self.cambiar(conexion, &nombre, None, manijas)?;
            }
            orden::APLICAR => {
                let super_sudo = self.con_super_sudo(manijas, proteccion::SISTEMA)?;
                self.revisar(true, None)?;
                if super_sudo {
                    self.aprobar_archivo()?;
                    self.evaluar_todo();
                }
                e.textos(&self.vista(conexion).problemas);
            }
            orden::PROBLEMAS => {
                e.textos(&self.vista(conexion).problemas);
            }
            orden::GUIA => {
                let tema = cuerpo.texto()?;
                let desde = cuerpo.u32().unwrap_or(0) as usize;
                let guia = esquema::guia(&tema)
                    .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("«{}» no es una sección, un archivo ni una clave", tema)))?;
                let entero = |mut i: usize| {
                    i = i.min(guia.len());
                    while !guia.is_char_boundary(i) {
                        i -= 1;
                    }
                    i
                };
                let desde = entero(desde);
                let hasta = entero(desde + MAX_PAGINA);
                e.texto(&guia[desde..hasta]);
                e.u32(if hasta < guia.len() { hasta as u32 } else { 0 });
            }
            orden::SUSCRIBIR => {
                if self.suscritos.len() >= MAX_SUSCRITOS {
                    // Los que ya se fueron se notan al escribirles.
                    let quienes: BTreeSet<Option<Rc<str>>> = self.suscritos.iter().map(|s| s.0.clone()).collect();
                    for q in quienes {
                        self.avisar_a(q.as_deref(), &[]);
                    }
                    if self.suscritos.len() >= MAX_SUSCRITOS {
                        return Err(Fallo::nuevo(Error::SinRecursos, format!("ya hay {} suscriptores", MAX_SUSCRITOS)));
                    }
                }
                let quien = self.persona_de(conexion);
                self.suscritos.push((quien, nv::canal::Buzon::nuevo(canal_adjunto(manijas)?)));
            }
            orden::IDENTIFICAR => {
                if !matches!(self.identidades.get(&conexion), Some(Identidad::Todo)) {
                    return Err(Fallo::nuevo(Error::EstadoIncorrecto, "esta conexión ya habla por una persona"));
                }
                let testigo = canal_adjunto(manijas)?;
                let info = self
                    .usuarios
                    .verificar(&testigo, None)
                    .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("el testigo no sirve: {}", e)))?;
                self.identidades.insert(conexion, Identidad::De(Rc::new(testigo), Rc::from(info.nombre.as_str())));
                // Queda identificada aunque su carpeta no se pueda abrir.
                if let Err(f) = self.cargar_persona(&info) {
                    eprintln!("configuracion: lo de «{}»: {}", info.nombre, f);
                }
            }
            _ => return Err(Fallo::nuevo(Error::NoSoportado, format!("la orden {} no existe", operacion))),
        }
        Ok(e.into())
    }

    fn abierta(&mut self, _s: &mut Servidor, conexion: u64, de: Option<u64>) {
        let identidad = match de {
            None => Some(Identidad::Todo),
            Some(d) => self.identidades.get(&d).cloned(),
        };
        if let Some(i) = identidad {
            self.identidades.insert(conexion, i);
        }
    }

    fn cerrada(&mut self, _s: &mut Servidor, conexion: u64) {
        self.identidades.remove(&conexion);
        self.olvidar();
    }

    fn plazo(&self) -> Instante {
        self.proximo.plazo()
    }

    fn vuelta(&mut self, s: &mut Servidor) {
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SALIDA, self.suscritos.iter_mut().map(|x| &mut x.1));
        if !self.proximo.vencido() {
            return;
        }
        self.proximo = Momento::ahora().mas(Duracion::desde_s(1));
        for hecho in [self.revisar(false, None), self.revisar_guia()] {
            if let Err(f) = hecho {
                eprintln!("configuracion: {}", f);
            }
        }
    }
}

/// Corre el servicio hasta que se cierre la primera conexión.
pub fn servir(primera: Canal, archivos: Canal, usuarios: Canal, ancla: Canal) -> i64 {
    let mut ancla = Ancla::nueva(ancla);
    ancla.0.espera = Duracion::desde_s(10);
    let mut c = Configuracion {
        archivos: Archivos::nuevo(archivos),
        usuarios: Usuarios::nuevo(usuarios),
        ancla,
        maquina: Capa { carpeta: String::from(CARPETA), de_la_maquina: true, ..Capa::default() },
        general: Vista::default(),
        personas: BTreeMap::new(),
        aprobadas: BTreeMap::new(),
        guias: esquema::guias().into_iter().map(|(n, t)| (format!("{}/{}", CARPETA_GUIA, n), t, None)).collect(),
        identidades: BTreeMap::new(),
        suscritos: Vec::new(),
        proximo: Momento::ahora(),
    };
    // Con un fallo al arrancar sigue: rige lo de fábrica y se reintenta cada segundo.
    if let Err(f) = c.arrancar() {
        eprintln!("configuracion: no se pudo preparar la configuración: {}", f);
        c.general.vigente = fabrica();
        c.general.problemas = alloc::vec![format!("no se pudo preparar la configuración: {}", f)];
    }
    let mut servidor = match Servidor::nuevo("configuracion") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("configuracion: PuertoCrear: {} ({:?}); el servicio termina", e.nombre(), e);
            return -(e as i64);
        }
    };
    servidor.atender(primera, &mut c)
}
