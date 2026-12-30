//! El estado del intérprete y cómo corre un renglón.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use archivos::protocolo::abrir;
use biblioteca as nv;
use comun::archivos::TipoNodo;
use entorno::ancla::{Ancla, proteccion};
use entorno::configuracion::Configuracion;
use entorno::distribuciones::Distribuciones;
use entorno::linux::Linux;
use entorno::sistema::Sistema;
use entorno::ventanas::Escritorio;
use entorno::{Sesion, sistema};
use interprete::analisis::{self, Letra, Orden, Palabra, Redireccion, Tuberia};
use interprete::completar::{self, Sitio};
use interprete::rutas;
use usuarios::Cliente as Usuarios;

use crate::ayuda;
use crate::consola::{CORTADO, Consola};

/// Lo que una orden recibe y donde escribe.
pub struct Es {
    pub entrada: Option<Vec<u8>>,
    /// `None`: va a la pantalla.
    pub salida: Option<Vec<u8>>,
    pub fallo: bool,
    pub nombre: String,
}

pub struct Shell {
    pub consola: Consola,
    propios: Rc<Archivos>,
    usuarios_propios: Rc<Usuarios>,
    /// Con el super sudo levantado, las conexiones del dueño de la máquina.
    llave_archivos: Option<Rc<Archivos>>,
    llave_usuarios: Option<Rc<Usuarios>>,
    pub ancla: Ancla,
    pub configuracion: Configuracion,
    pub sistema: Sistema,
    /// Faltan si esa pieza no corre; se piden otra vez a `sistema` al usarlas.
    pub linux: Option<Linux>,
    pub distribuciones: Option<Distribuciones>,
    /// El escritorio, si el intérprete corre en una ventana suya.
    pub escritorio: Option<Escritorio>,
    /// Las asignaciones delante de la orden en curso (`nombre=valor`).
    pub entorno_orden: Vec<String>,
    pub dir: String,
    pub casa: String,
    pub anterior: Option<String>,
    pub persona: String,
    pub maquina: String,
    variables: BTreeMap<String, String>,
    pub salir: bool,
    /// Se abrió con «nuvarok» desde la terminal de Linux: al salir se vuelve a ella.
    pub desde_linux: bool,
    bien: bool,
}

pub type Hecho = Result<(), String>;

impl Shell {
    pub fn nuevo(s: Sesion) -> Shell {
        let propios = Rc::new(Archivos::nuevo(s.archivos));
        let usuarios_propios = Rc::new(Usuarios::nuevo(s.usuarios));
        let estado = s.sistema.estado().unwrap_or_default();
        let casa = usuarios_propios.info_usuario(&estado.persona).map(|i| i.inicio).unwrap_or_default();
        let casa = if casa.is_empty() || propios.atributos(&casa).is_err() { String::from("/") } else { casa };
        Shell {
            consola: Consola::nueva(s.terminal),
            propios,
            usuarios_propios,
            llave_archivos: None,
            llave_usuarios: None,
            ancla: s.ancla,
            configuracion: s.configuracion,
            sistema: s.sistema,
            linux: s.linux,
            distribuciones: s.distribuciones,
            escritorio: s.escritorio,
            entorno_orden: Vec::new(),
            dir: casa.clone(),
            casa,
            anterior: None,
            persona: estado.persona,
            maquina: estado.maquina,
            variables: BTreeMap::new(),
            salir: false,
            desde_linux: false,
            bien: true,
        }
    }

    pub fn fs(&self) -> Rc<Archivos> {
        self.llave_archivos.as_ref().unwrap_or(&self.propios).clone()
    }

    pub fn cuentas(&self) -> Rc<Usuarios> {
        self.llave_usuarios.as_ref().unwrap_or(&self.usuarios_propios).clone()
    }

    pub fn propias(&self) -> Rc<Usuarios> {
        self.usuarios_propios.clone()
    }

    /// Toma o suelta las conexiones del dueño según lo levantado ahora.
    /// Devuelve las protecciones levantadas.
    pub fn refrescar_llave(&mut self) -> u32 {
        let levantadas = self.ancla.estado().map_or(0, |e| e.levantadas);
        if levantadas & proteccion::SISTEMA == 0 {
            self.llave_archivos = None;
        } else if self.llave_archivos.is_none() {
            match self.ancla.archivos() {
                Ok(c) => self.llave_archivos = Some(Rc::new(Archivos::nuevo(c))),
                Err(f) => self.aviso(&format!("super-sudo: sin la conexión del dueño con archivos: {}", f)),
            }
        }
        if levantadas & proteccion::CUENTAS == 0 {
            self.llave_usuarios = None;
        } else if self.llave_usuarios.is_none() {
            match self.ancla.usuarios() {
                Ok(c) => self.llave_usuarios = Some(Rc::new(Usuarios::nuevo(c))),
                Err(f) => self.aviso(&format!("super-sudo: sin la conexión del dueño con usuarios: {}", f)),
            }
        }
        levantadas
    }

    pub fn aviso(&self, texto: &str) {
        self.consola.escribir(&format!("\x1b[91m{}\x1b[0m\n", texto));
    }

    /// Escribe en la salida de la orden.
    pub fn di(&self, es: &mut Es, texto: &str) {
        match &mut es.salida {
            Some(s) => s.extend_from_slice(texto.as_bytes()),
            None => self.consola.escribir(texto),
        }
    }

    pub fn linea(&self, es: &mut Es, texto: &str) {
        match &mut es.salida {
            Some(s) => {
                s.extend_from_slice(texto.as_bytes());
                s.push(b'\n');
            }
            // Un solo mensaje: el texto y el salto por separado serían dos.
            None => self.consola.escribir(&format!("{}\n", texto)),
        }
    }

    /// El texto con color, solo si va a la pantalla.
    pub fn color(&self, es: &Es, codigo: &str, texto: &str) -> String {
        if es.salida.is_some() || self.consola.terminal.is_none() {
            String::from(texto)
        } else {
            format!("\x1b[{}m{}\x1b[0m", codigo, texto)
        }
    }

    /// Un fallo que no detiene a la orden (una de varias rutas).
    pub fn error(&self, es: &mut Es, texto: &str) {
        es.fallo = true;
        self.aviso(&format!("{}: {}", es.nombre, texto));
    }

    pub fn ruta(&self, r: &str) -> String {
        rutas::absoluta(&self.dir, r)
    }

    fn variable(&self, nombre: &str) -> String {
        match nombre {
            "persona" => self.persona.clone(),
            "maquina" => self.maquina.clone(),
            "dir" => self.dir.clone(),
            "inicio" => self.casa.clone(),
            "estado" => String::from(if self.bien { "0" } else { "1" }),
            _ => self.variables.get(nombre).cloned().unwrap_or_default(),
        }
    }

    fn nombres_en(&self, dir: &str) -> Vec<String> {
        self.fs().directorio(dir).map(|v| v.iter().map(|e| e.nombre_texto()).collect()).unwrap_or_default()
    }

    /// Los argumentos que da una palabra: variables, `~` y comodines.
    fn argumentos(&self, p: &Palabra) -> Vec<String> {
        let mut letras = p.expandir(&|n| self.variable(n));
        if letras.is_empty() && p.solo_variables_sueltas() {
            return Vec::new();
        }
        let tilde = matches!(p.0.first(), Some(analisis::Parte::Texto { texto, citado: false }) if texto == "~" || texto.starts_with("~/"));
        if tilde {
            let casa = self.casa.trim_end_matches('/').chars().map(|c| Letra { c, comodin: false });
            letras.splice(..1, casa);
            if letras.is_empty() {
                return alloc::vec![String::from("/")];
            }
        }
        rutas::expandir(&letras, &self.dir, &mut |d| self.nombres_en(d))
    }

    /// Atiende la terminal hasta que se pida salir.
    pub fn conversar(&mut self) {
        while !self.salir {
            let (indicador, ancho) = self.indicador();
            // Para la terminal: la carpeta actual y dónde empieza y acaba cada orden.
            let carpeta: String = self.dir.chars().filter(|c| !c.is_control()).collect();
            self.consola.escribir(&format!("\x1b]7;file://{}\x1b\\\x1b]133;A\x1b\\", carpeta.replace('%', "%25")));
            let Some(renglon) = self.consola.renglon(&indicador, ancho, &|s| self.completa(s)) else { break };
            let vacio = renglon.trim().is_empty();
            if !vacio {
                self.consola.escribir("\x1b]133;C\x1b\\");
            }
            let bien = self.correr(&renglon);
            if !vacio {
                self.consola.escribir(&format!("\x1b]133;D;{}\x1b\\", i32::from(!bien)));
            }
        }
    }

    /// Corre un renglón entero; `false` si lo último falló.
    pub fn correr(&mut self, renglon: &str) -> bool {
        let tuberias = match analisis::analizar(renglon) {
            Ok(t) => t,
            Err(e) => {
                self.aviso(&e);
                self.bien = false;
                return false;
            }
        };
        self.consola.empezar_orden();
        for t in &tuberias {
            if t.si_bien && !self.bien {
                continue;
            }
            self.bien = self.tuberia(t);
            if self.salir || self.consola.seguir().is_err() {
                break;
            }
        }
        self.bien
    }

    fn tuberia(&mut self, t: &Tuberia) -> bool {
        let mut pasa: Option<Vec<u8>> = None;
        let n = t.ordenes.len();
        for (i, orden) in t.ordenes.iter().enumerate() {
            match self.orden(orden, pasa.take(), i + 1 < n) {
                Ok(salida) => pasa = salida,
                Err(e) => {
                    if !e.is_empty() {
                        self.aviso(&e);
                    }
                    return false;
                }
            }
        }
        true
    }

    /// `Err("")` si el fallo ya se dijo.
    fn orden(&mut self, o: &Orden, entrada: Option<Vec<u8>>, hacia_tubo: bool) -> Result<Option<Vec<u8>>, String> {
        self.refrescar_llave();
        if o.palabras.is_empty() {
            for (n, v) in &o.asignaciones {
                let v = v.texto(&|n| self.variable(n));
                self.variables.insert(n.clone(), v);
            }
        }
        // `super-sudo orden…`: se levanta, corre con sus redirecciones y se
        // baja. Se levanta antes de expandir: los comodines ven lo protegido.
        let mut palabras = &o.palabras[..];
        let mut bajar = false;
        if let [primera, segunda, ..] = palabras
            && primera.es("super-sudo")
            && !ayuda::SUBORDENES_SUPER_SUDO.iter().any(|s| segunda.es(s))
        {
            palabras = &palabras[1..];
            if self.ancla.estado().map_err(|f| format!("super-sudo: {}", f))?.levantadas != proteccion::TODAS {
                self.levantar_llave(proteccion::TODAS, 0).map_err(|t| format!("super-sudo: {}", t))?;
                bajar = true;
                self.refrescar_llave();
            }
        }
        let argumentos: Vec<String> = palabras.iter().flat_map(|p| self.argumentos(p)).collect();
        self.entorno_orden = o.asignaciones.iter().map(|(n, v)| format!("{}={}", n, v.texto(&|n| self.variable(n)))).collect();
        let hecho = self.con_redirecciones(o, argumentos, entrada, hacia_tubo);
        if bajar {
            if let Err(f) = self.ancla.bajar() {
                self.aviso(&format!("super-sudo: NO se pudo bajar: {}", f));
            }
            self.refrescar_llave();
        }
        hecho
    }

    fn con_redirecciones(
        &mut self,
        o: &Orden,
        argumentos: Vec<String>,
        entrada: Option<Vec<u8>>,
        hacia_tubo: bool,
    ) -> Result<Option<Vec<u8>>, String> {
        let mut es = Es { entrada, salida: hacia_tubo.then(Vec::new), fallo: false, nombre: argumentos.first().cloned().unwrap_or_default() };
        let mut destino: Option<(String, bool)> = None;
        for (tipo, palabra) in &o.redirecciones {
            let v = self.argumentos(palabra);
            let [ruta] = &v[..] else { return Err(format!("una redirección va a un solo archivo y salieron {}", v.len())) };
            let ruta = self.ruta(ruta);
            match tipo {
                Redireccion::Desde => es.entrada = Some(self.fs().leer_todo(&ruta).map_err(|e| format!("{}: {}", ruta, e))?),
                Redireccion::Hacia => destino = Some((ruta, false)),
                Redireccion::Agregar => destino = Some((ruta, true)),
            }
        }
        // El destino se abre antes de correr: si no se puede, no corre nada.
        let fs = self.fs();
        let abierto = match &destino {
            Some((ruta, agregar)) => {
                let modo = abrir::ESCRIBIR | abrir::CREAR | if *agregar { abrir::AGREGAR } else { abrir::TRUNCAR };
                es.salida = Some(Vec::new());
                Some(fs.abrir(ruta, modo, 0o644).map_err(|e| format!("{}: {}", ruta, e))?)
            }
            None => None,
        };
        let hecho = if argumentos.is_empty() { Ok(()) } else { self.despachar(&argumentos, &mut es) };
        if let (Some(a), Some((ruta, _))) = (abierto, &destino) {
            let datos = es.salida.take().unwrap_or_default();
            let mut resto = &datos[..];
            while !resto.is_empty() {
                match a.escribir(resto) {
                    Ok(0) => return Err(format!("{}: no admite más datos", ruta)),
                    Ok(n) => resto = &resto[n..],
                    Err(e) => return Err(format!("{}: {}", ruta, e)),
                }
            }
        }
        match hecho {
            Ok(()) if es.fallo => Err(String::new()),
            Ok(()) => Ok(es.salida),
            Err(e) if e == CORTADO => Err(e),
            Err(e) => Err(format!("{}: {}", es.nombre, e)),
        }
    }

    /// Lanza un programa con la terminal (salvo `aparte`) y lo espera.
    pub fn lanzar(&mut self, programa: &str, argumentos: &[String], aparte: bool, es: &mut Es) -> Hecho {
        if es.entrada.is_some() {
            return Err(String::from("los programas no reciben «|» ni «<»; solo las órdenes del intérprete"));
        }
        let lista = self.sistema.programas().map_err(|f| f.to_string())?;
        let con_elf = format!("{}.elf", programa);
        let programa = if !lista.iter().any(|p| p == programa) && lista.contains(&con_elf) { &con_elf } else { programa };
        let argumentos: Vec<&str> = argumentos.iter().map(String::as_str).collect();
        if aparte || self.consola.terminal.is_none() {
            let p = self.sistema.lanzar(programa, &argumentos, &[]).map_err(|f| format!("no se pudo lanzar «{}»: {}", programa, f))?;
            if aparte {
                let id = p.id().map_err(|e| String::from(e.nombre()))?;
                self.linea(es, &format!("lanzado {} (id {})", programa, id));
                return Ok(());
            }
            p.manija()
                .esperar(nv::interfaz::senales::TERMINADO, nv::interfaz::PLAZO_INFINITO)
                .map_err(|e| format!("esperando a «{}»: {}", programa, e.nombre()))?;
            return match p.codigo_salida() {
                Ok(0) => Ok(()),
                Ok(n) => Err(format!("«{}» terminó con código {}", programa, n)),
                Err(e) => Err(String::from(e.nombre())),
            };
        }
        let (mio, suyo) = nv::Canal::crear().map_err(|e| String::from(e.nombre()))?;
        let p = self
            .sistema
            .lanzar(programa, &argumentos, &[(Consola::CANAL, &suyo)])
            .map_err(|f| format!("no hay orden «{}» ni se pudo lanzar como programa: {}", programa, f))?;
        drop(suyo);
        self.consola.atender_programa(mio, &p, es.salida.as_mut())
    }

    /// Los candidatos del tabulador.
    pub fn completa(&self, s: &Sitio) -> Vec<String> {
        if s.es_orden && !s.palabra.contains('/') {
            let mut nombres: Vec<String> = ayuda::ORDENES.iter().map(|o| String::from(o.nombre)).collect();
            let programas = self.sistema.programas().unwrap_or_default();
            nombres.extend(programas.iter().map(|p| String::from(p.trim_end_matches(".elf"))));
            // Sin nada escrito serían miles.
            if let Some(l) = &self.linux
                && !s.palabra.is_empty()
            {
                nombres.extend(l.completar(&s.palabra).unwrap_or_default());
            }
            return completar::candidatos(&nombres, &s.palabra);
        }
        let (dir, base) = s.palabra.rsplit_once('/').map_or(("", s.palabra.as_str()), |(d, b)| (d, b));
        let con_barra = &s.palabra[..s.palabra.len() - base.len()];
        let donde = match dir.strip_prefix('~') {
            Some(resto) => format!("{}{}", self.casa, resto),
            None if con_barra == "/" => String::from("/"),
            None => String::from(dir),
        };
        let donde = self.ruta(&donde);
        let fs = self.fs();
        let Ok(entradas) = fs.directorio(&donde) else { return Vec::new() };
        let nombres: Vec<String> = entradas
            .iter()
            .filter(|e| base.starts_with('.') || !e.nombre.starts_with(b"."))
            .filter_map(|e| {
                let nombre = e.nombre_texto();
                // Antes de preguntar adónde apunta cada enlace: cada pregunta
                // es un viaje a `archivos`.
                if !nombre.starts_with(base) {
                    return None;
                }
                let es_dir = e.tipo == TipoNodo::Directorio
                    || (e.tipo == TipoNodo::EnlaceSimbolico
                        && fs.atributos(&rutas::unir(&donde, &nombre)).is_ok_and(|a| a.tipo == TipoNodo::Directorio));
                Some(format!("{}{}{}", con_barra, nombre, if es_dir { "/" } else { "" }))
            })
            .collect();
        completar::candidatos(&nombres, &s.palabra)
    }

    /// El indicador y su ancho sin colores.
    pub fn indicador(&mut self) -> (String, usize) {
        let levantadas = self.refrescar_llave();
        let dir = match self.dir.strip_prefix(&self.casa) {
            Some(r) if self.casa != "/" && (r.is_empty() || r.starts_with('/')) => format!("~{}", r),
            _ => self.dir.clone(),
        };
        let persona = format!("{}@{}", self.persona, self.maquina);
        let (marca, super_) = match levantadas {
            0 => ("$", ""),
            _ if self.configuracion.si("ancla.aviso").unwrap_or(true) => ("#", " super"),
            _ => ("#", ""),
        };
        let ancho = persona.chars().count() + 1 + dir.chars().count() + super_.len() + 2;
        (format!("\x1b[36m{}\x1b[0m:\x1b[34m{}\x1b[0m\x1b[31m{}\x1b[0m{} ", persona, dir, super_, marca), ancho)
    }

    pub fn energia(&mut self, que: u32) -> Hecho {
        if que != sistema::energia::SUSPENDER {
            self.consola.escribir("llevando todo al disco…\n");
            if let Err(e) = self.fs().vaciar_todo() {
                self.aviso(&format!("no se pudo llevar todo al disco: {}", e));
            }
        }
        self.sistema.energia(que).map_err(|f| f.to_string())
    }
}
