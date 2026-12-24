//! El servicio: vigila el archivo, lo comprueba, guarda lo aprobado de las
//! claves protegidas y avisa de lo que cambió.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::{Cambios, ErrorArchivos, Permisos, Tiempo};
use entorno::ancla::{Ancla, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::{RUTA, RUTA_GUIA, orden};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use nv::canal::ManijaRecibida;
use nv::interfaz::Instante;
use nv::tiempo::{Duracion, Instante as Momento};
use nv::{Canal, Error, eprintln, println};
use usuarios::Cliente as Usuarios;

use crate::esquema::{self, fabrica, protegida, texto_inicial};
use crate::formato::{Clase, Documento};

/// Lo aprobado de las claves protegidas. Solo lo escribe este servicio.
pub const RUTA_APROBADA: &str = "/sistema/ancla/configuracion-aprobada.txt";
/// El derecho que deja cambiar la configuración sin ser el dueño.
pub const DERECHO: &str = "sistema.configurar";
/// El grupo cuyos miembros pueden editar el archivo.
pub const GRUPO: &str = "configuracion";

const MAX_ARCHIVO: u64 = 256 * 1024;
const MAX_PROBLEMAS: usize = 100;
const MAX_SUSCRITOS: usize = 64;
/// Cada cuántas miradas al archivo (una por segundo) se mira la guía, que sale
/// del esquema y solo cambia si alguien la toca.
const VUELTAS_POR_GUIA: u32 = 10;

/// Lo que cambia si el archivo se escribe o se reemplaza.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Marca {
    nodo: u64,
    tamano: u64,
    modificacion: Tiempo,
}

#[derive(Clone)]
enum Identidad {
    /// La primera conexión y las que salen de ella sin identificarse.
    Todo,
    /// La de la persona cuyo testigo se adjuntó.
    De(Rc<Canal>),
}

struct Configuracion {
    archivos: Archivos,
    usuarios: Usuarios,
    ancla: Ancla,
    doc: Documento,
    utf8: bool,
    vigente: BTreeMap<String, String>,
    aprobadas: BTreeMap<String, String>,
    problemas: Vec<String>,
    visto: Option<Marca>,
    /// Un archivo que parece a medio escribir: se le da otra vuelta.
    a_medias: Option<Marca>,
    faltaba: bool,
    guia: String,
    guia_vista: Option<Marca>,
    identidades: BTreeMap<u64, Identidad>,
    suscritos: Vec<Canal>,
    proximo: Momento,
    /// Miradas que faltan para la de la guía.
    para_guia: u32,
}

fn fallo_archivos(que: &str, e: archivos::ErrorServicio) -> Fallo {
    Fallo::nuevo(Error::Hardware, format!("configuración: {}: {}", que, e))
}

impl Configuracion {
    fn marca(&self, ruta: &str) -> Result<Marca, archivos::ErrorServicio> {
        let a = self.archivos.atributos(ruta)?;
        Ok(Marca { nodo: a.nodo, tamano: a.tamano, modificacion: a.modificacion })
    }

    fn grupo(&self) -> u32 {
        // Sin el grupo, el archivo queda para el dueño.
        self.usuarios.info_grupo(GRUPO).map_or(0, |g| g.gid)
    }

    fn crear_directorio(&self, ruta: &str, permisos: u32) -> R<()> {
        match self.archivos.crear_directorio(ruta, permisos) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => Err(fallo_archivos(ruta, e)),
            _ => Ok(()),
        }
    }

    /// Escritura atómica: archivo nuevo, vaciar y renombrar, con el dueño y los
    /// permisos que ya tenía (`nuevo` si no existía).
    fn escribir(&self, ruta: &str, datos: &[u8], nuevo: (u32, u32, u16)) -> R<()> {
        let (dueno, grupo, permisos) = match self.archivos.atributos(ruta) {
            Ok(a) => (a.dueno, a.grupo, a.permisos),
            Err(e) if e.es(ErrorArchivos::NoExiste) => (nuevo.0, nuevo.1, Permisos(nuevo.2)),
            Err(e) => return Err(fallo_archivos(ruta, e)),
        };
        let temporal = format!("{}.nuevo", ruta);
        // Puede haber quedado de un corte; si no está, no pasa nada.
        let _ = self.archivos.borrar(&temporal);
        let hecho = (|| {
            let a = self.archivos.crear_nuevo(&temporal, u32::from(permisos.0))?;
            if a.escribir(datos)? != datos.len() {
                return Err(archivos::ErrorServicio::Sistema(Error::SinRecursos));
            }
            a.cambiar(&Cambios { dueno: Some(dueno), grupo: Some(grupo), permisos: Some(permisos), ..Cambios::NINGUNO }, false)?;
            a.vaciar()?;
            drop(a);
            self.archivos.renombrar(&temporal, ruta)
        })();
        hecho.map_err(|e| {
            let _ = self.archivos.borrar(&temporal);
            fallo_archivos(&format!("escribir {}", ruta), e)
        })
    }

    fn escribir_configuracion(&self, texto: &str) -> R<()> {
        self.escribir(RUTA, texto.as_bytes(), (0, self.grupo(), 0o664))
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
        self.escribir(RUTA_APROBADA, doc.texto().as_bytes(), (0, 0, 0o600))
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

    /// Aprueba lo que el archivo dice de las claves protegidas; las que no
    /// trae vuelven a fábrica y las que trae mal no cambian.
    fn aprobar_archivo(&mut self) -> R<()> {
        let buenas = Self::protegidas_del_archivo(&self.doc);
        let presentes: BTreeSet<String> = self
            .doc
            .lineas()
            .into_iter()
            .filter_map(|(_, c)| match c {
                Clase::Clave { seccion, nombre, .. } => Some(format!("{}.{}", seccion, nombre)),
                _ => None,
            })
            .collect();
        let con_errores = self.doc.lineas().iter().any(|(_, c)| matches!(c, Clase::Mala(_)));
        for (k, de_fabrica) in fabrica() {
            if !protegida(&k) {
                continue;
            }
            match buenas.get(&k) {
                Some(v) => drop(self.aprobadas.insert(k, v.clone())),
                None if !presentes.contains(&k) && !con_errores => drop(self.aprobadas.insert(k, de_fabrica)),
                None => {}
            }
        }
        self.guardar_aprobadas()
    }

    /// Recalcula lo que rige y los problemas, y avisa de lo que cambió.
    /// `quitada`: una clave que se acaba de quitar y no conserva su valor.
    fn evaluar(&mut self, quitada: Option<&str>) {
        let mut nuevo = fabrica();
        let mut problemas = Vec::new();
        let mut dadas: BTreeMap<String, (usize, &str)> = BTreeMap::new();
        let mut roto = !self.utf8;
        if roto {
            problemas.push(String::from("el archivo no es texto UTF-8 entero: hay bytes que no se entienden"));
        }
        for (n, c) in self.doc.lineas() {
            match c {
                Clase::Mala(porque) => {
                    roto = true;
                    problemas.push(format!("línea {}: {}", n, porque));
                }
                Clase::Clave { seccion, nombre, valor } => match esquema::nombre_canonico(&format!("{}.{}", seccion, nombre)) {
                    Ok(k) => {
                        if let Some((antes, _)) = dadas.insert(k.clone(), (n, valor)) {
                            problemas.push(format!("línea {}: «{}» ya estaba en la línea {}; vale la de la línea {}", n, k, antes, n));
                        }
                    }
                    Err(e) => problemas.push(format!("línea {}: {}", n, e)),
                },
                _ => {}
            }
        }
        for (k, (n, valor)) in &dadas {
            match esquema::comprobar(k, valor) {
                Ok((_, v)) => drop(nuevo.insert(k.clone(), v)),
                Err(e) => {
                    if let Some(antes) = self.vigente.get(k) {
                        nuevo.insert(k.clone(), antes.clone());
                    }
                    let rige = nuevo.get(k).map_or("", String::as_str);
                    problemas.push(format!("línea {}: {}; sigue «{}»", n, e, rige));
                }
            }
        }
        // Con líneas que no se entienden, que una clave falte no dice que se quitara.
        if roto {
            for (k, v) in &self.vigente {
                if !dadas.contains_key(k) && quitada != Some(k.as_str()) {
                    nuevo.insert(k.clone(), v.clone());
                }
            }
        }
        for (k, v) in &mut nuevo {
            if !protegida(k) {
                continue;
            }
            let aprobada = self.aprobada(k);
            if *v != aprobada {
                let donde = dadas.get(k).map_or_else(|| String::from("sin línea"), |d| format!("línea {}", d.0));
                problemas.push(format!(
                    "{}: «{}» = «{}» está PENDIENTE: es una clave protegida y sigue «{}» hasta aplicar con super sudo",
                    donde, k, v, aprobada
                ));
                *v = aprobada;
            }
        }
        problemas.truncate(MAX_PROBLEMAS);
        for p in problemas.iter().filter(|p| !self.problemas.contains(p)) {
            eprintln!("configuracion: {}: {}", RUTA, p);
        }
        if problemas.is_empty() && !self.problemas.is_empty() {
            println!("configuracion: {} ya no tiene problemas", RUTA);
        }
        self.problemas = problemas;
        let cambiadas: BTreeSet<&String> =
            nuevo.keys().chain(self.vigente.keys()).filter(|k| nuevo.get(*k) != self.vigente.get(*k)).collect();
        let cambiadas: Vec<String> = cambiadas.into_iter().cloned().collect();
        self.vigente = nuevo;
        if !cambiadas.is_empty() {
            self.avisar(&cambiadas);
        }
    }

    fn avisar(&mut self, claves: &[String]) {
        let mut e = Escritor::default();
        e.textos(claves);
        self.suscritos.retain(|c| match c.escribir(&e.0) {
            Ok(()) => true,
            Err(Error::ParCerrado) => false,
            Err(error) => {
                eprintln!("configuracion: un suscriptor no recibió el aviso: {} ({:?})", error.nombre(), error);
                true
            }
        });
    }

    fn leer_archivo(&self) -> R<Vec<u8>> {
        let a = self.archivos.abrir_lectura(RUTA).map_err(|e| fallo_archivos(RUTA, e))?;
        if a.atributos.tamano > MAX_ARCHIVO {
            return Err(Fallo::nuevo(Error::FueraDeRango, format!("«{}» pasa de {} bytes: no se lee", RUTA, MAX_ARCHIVO)));
        }
        a.leer_todo().map_err(|e| fallo_archivos(RUTA, e))
    }

    fn tomar_texto(&mut self, bytes: &[u8]) {
        let texto = String::from_utf8_lossy(bytes);
        self.utf8 = core::str::from_utf8(bytes).is_ok();
        self.doc = Documento::leer(&texto);
    }

    /// Mira el archivo. Con `ya`, lo lee aunque no parezca haber cambiado.
    fn revisar(&mut self, ya: bool, quitada: Option<&str>) -> R<()> {
        let marca = match self.marca(RUTA) {
            Ok(m) => m,
            Err(e) if e.es(ErrorArchivos::NoExiste) => {
                // Hay editores que borran y vuelven a crear: se espera una vuelta.
                if !ya && !self.faltaba {
                    self.faltaba = true;
                    return Ok(());
                }
                let de_fabrica = fabrica();
                let cambios: Vec<(&str, &str)> = self
                    .vigente
                    .iter()
                    .filter(|(k, v)| de_fabrica.get(*k) != Some(*v))
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let texto = texto_inicial(&cambios);
                self.escribir_configuracion(&texto)?;
                println!("configuracion: «{}» no estaba: se escribió de nuevo", RUTA);
                self.marca(RUTA).map_err(|e| fallo_archivos(RUTA, e))?
            }
            Err(e) => return Err(fallo_archivos(RUTA, e)),
        };
        self.faltaba = false;
        if !ya && self.visto == Some(marca) {
            return Ok(());
        }
        let leido = self.leer_archivo();
        let bytes = match leido {
            Ok(b) => b,
            Err(f) => {
                self.visto = Some(marca);
                return Err(f);
            }
        };
        if !ya && !bytes.ends_with(b"\n") && self.a_medias != Some(marca) {
            self.a_medias = Some(marca);
            return Ok(());
        }
        self.visto = Some(marca);
        self.tomar_texto(&bytes);
        self.evaluar(quitada);
        Ok(())
    }

    /// Reescribe la guía si no es la de este esquema.
    fn revisar_guia(&mut self) -> R<()> {
        let marca = self.marca(RUTA_GUIA).ok();
        if marca.is_some() && marca == self.guia_vista {
            return Ok(());
        }
        if self.archivos.leer_todo(RUTA_GUIA).ok().as_deref() != Some(self.guia.as_bytes()) {
            self.escribir(RUTA_GUIA, self.guia.as_bytes(), (0, 0, 0o644))?;
        }
        self.guia_vista = self.marca(RUTA_GUIA).ok();
        Ok(())
    }

    fn arrancar(&mut self) -> R<()> {
        self.crear_directorio("/sistema", 0o755)?;
        self.crear_directorio("/sistema/ancla", 0o700)?;
        if let Err(e) = self.marca(RUTA) {
            if !e.es(ErrorArchivos::NoExiste) {
                return Err(fallo_archivos(RUTA, e));
            }
            self.escribir_configuracion(&texto_inicial(&[]))?;
            println!("configuracion: «{}» no estaba: se escribió con los valores de fábrica", RUTA);
        }
        match self.archivos.leer_todo(RUTA_APROBADA) {
            Ok(b) => self.aprobadas = Self::protegidas_del_archivo(&Documento::leer(&String::from_utf8_lossy(&b))),
            Err(e) if e.es(ErrorArchivos::NoExiste) => {
                // La primera vez, lo que hay lo escribió la instalación.
                let bytes = self.leer_archivo()?;
                self.tomar_texto(&bytes);
                self.aprobar_archivo()?;
            }
            Err(e) => return Err(fallo_archivos(RUTA_APROBADA, e)),
        }
        self.revisar(true, None)?;
        self.revisar_guia()
    }

    fn puede_escribir(&self, conexion: u64) -> R<()> {
        match self.identidades.get(&conexion) {
            Some(Identidad::Todo) => Ok(()),
            Some(Identidad::De(testigo)) => {
                let quien = self
                    .usuarios
                    .verificar(testigo, Some(DERECHO))
                    .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("no se pudo saber quién pide el cambio: {}", e)))?;
                if quien.dueno || quien.tiene {
                    Ok(())
                } else {
                    Err(Fallo::nuevo(
                        Error::SinDerechos,
                        format!("«{}» no es el dueño de la máquina ni tiene el derecho «{}»", quien.nombre, DERECHO),
                    ))
                }
            }
            None => Err(Fallo::nuevo(Error::SinDerechos, "conexión desconocida")),
        }
    }

    /// Si la conexión de `ancla` adjunta tiene abierto lo del sistema.
    fn con_super_sudo(&self, manijas: Vec<ManijaRecibida>) -> R<bool> {
        if manijas.is_empty() {
            return Ok(false);
        }
        let prueba = canal_adjunto(manijas)?;
        Ok(self.ancla.verificar(proteccion::SISTEMA, Some(&prueba))? & proteccion::SISTEMA != 0)
    }

    /// `FIJAR` (con `valor`) y `QUITAR` (sin él).
    fn cambiar(&mut self, conexion: u64, nombre: &str, valor: Option<&str>, manijas: Vec<ManijaRecibida>) -> R<()> {
        self.puede_escribir(conexion)?;
        let invalido = |e: String| Fallo::nuevo(Error::ArgumentoInvalido, e);
        let (clave, valor) = match valor {
            Some(v) => {
                let (k, v) = esquema::comprobar(nombre, v).map_err(invalido)?;
                (k, Some(v))
            }
            None => (esquema::nombre_canonico(nombre).map_err(invalido)?, None),
        };
        let super_sudo = self.con_super_sudo(manijas)?;
        // Antes de editar, lo que se haya cambiado por fuera.
        self.revisar(true, None)?;
        if !self.utf8 {
            return Err(Fallo::nuevo(
                Error::EstadoIncorrecto,
                format!("«{}» tiene bytes que no son UTF-8: editarlo los perdería; corríjalo primero", RUTA),
            ));
        }
        let quedaria = valor.clone().or_else(|| fabrica().remove(&clave)).unwrap_or_default();
        if protegida(&clave) && quedaria != self.aprobada(&clave) {
            if !super_sudo {
                return Err(Fallo::nuevo(Error::SinDerechos, format!("«{}» es una clave protegida: cambiarla pide super sudo", clave)));
            }
        }
        let (seccion, corto) = clave.split_once('.').ok_or_else(|| invalido(format!("«{}» no tiene sección", clave)))?;
        let mut doc = self.doc.clone();
        match &valor {
            Some(v) => doc.fijar(seccion, corto, v),
            None => {
                // Todas las formas en que esté escrita (un atajo admite varias).
                let escritas: Vec<String> = self
                    .doc
                    .lineas()
                    .into_iter()
                    .filter_map(|(_, c)| match c {
                        Clase::Clave { seccion: s, nombre: n, .. }
                            if esquema::nombre_canonico(&format!("{}.{}", s, n)).ok().as_deref() == Some(&clave) =>
                        {
                            Some(n)
                        }
                        _ => None,
                    })
                    .collect();
                for n in escritas {
                    doc.quitar(seccion, &n);
                }
            }
        }
        if protegida(&clave) && super_sudo {
            self.aprobadas.insert(clave.clone(), quedaria);
            self.guardar_aprobadas()?;
        }
        self.escribir_configuracion(&doc.texto())?;
        self.revisar(true, valor.is_none().then_some(clave.as_str()))
    }
}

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
                let valor = esquema::nombre_canonico(&nombre)
                    .and_then(|k| self.vigente.get(&k).ok_or_else(|| format!("«{}» no tiene nada asignado", k)))
                    .map_err(|t| Fallo::nuevo(Error::NoEncontrado, t))?;
                e.texto(valor);
            }
            orden::TODO => {
                let pares: Vec<&String> = self.vigente.iter().flat_map(|(k, v)| [k, v]).collect();
                e.textos(&pares);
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
                let super_sudo = self.con_super_sudo(manijas)?;
                self.revisar(true, None)?;
                if super_sudo {
                    self.aprobar_archivo()?;
                    self.evaluar(None);
                }
                e.textos(&self.problemas);
            }
            orden::PROBLEMAS => {
                e.textos(&self.problemas);
            }
            orden::GUIA => {
                let tema = cuerpo.texto()?;
                let guia = esquema::guia(&tema)
                    .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("«{}» no es una sección ni una clave", tema)))?;
                e.texto(&guia);
            }
            orden::SUSCRIBIR => {
                if self.suscritos.len() >= MAX_SUSCRITOS {
                    // Los que ya se fueron se notan al escribirles.
                    self.avisar(&[]);
                    if self.suscritos.len() >= MAX_SUSCRITOS {
                        return Err(Fallo::nuevo(Error::SinRecursos, format!("ya hay {} suscriptores", MAX_SUSCRITOS)));
                    }
                }
                self.suscritos.push(canal_adjunto(manijas)?);
            }
            orden::IDENTIFICAR => {
                if !matches!(self.identidades.get(&conexion), Some(Identidad::Todo)) {
                    return Err(Fallo::nuevo(Error::EstadoIncorrecto, "esta conexión ya habla por una persona"));
                }
                let testigo = canal_adjunto(manijas)?;
                self.usuarios
                    .verificar(&testigo, None)
                    .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("el testigo no sirve: {}", e)))?;
                self.identidades.insert(conexion, Identidad::De(Rc::new(testigo)));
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
    }

    fn plazo(&self) -> Instante {
        self.proximo.plazo()
    }

    fn vuelta(&mut self, _s: &mut Servidor) {
        if !self.proximo.vencido() {
            return;
        }
        self.proximo = Momento::ahora().mas(Duracion::desde_s(1));
        if let Err(f) = self.revisar(false, None) {
            eprintln!("configuracion: {}", f);
        }
        if self.para_guia > 0 {
            self.para_guia -= 1;
            return;
        }
        self.para_guia = VUELTAS_POR_GUIA - 1;
        if let Err(f) = self.revisar_guia() {
            eprintln!("configuracion: {}", f);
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
        doc: Documento::default(),
        utf8: true,
        vigente: BTreeMap::new(),
        aprobadas: BTreeMap::new(),
        problemas: Vec::new(),
        visto: None,
        a_medias: None,
        faltaba: false,
        guia: esquema::guia("").unwrap_or_default(),
        guia_vista: None,
        identidades: BTreeMap::new(),
        suscritos: Vec::new(),
        proximo: Momento::ahora(),
        para_guia: VUELTAS_POR_GUIA - 1,
    };
    // Con un fallo al arrancar sigue: rige lo de fábrica y se reintenta cada segundo.
    if let Err(f) = c.arrancar() {
        eprintln!("configuracion: no se pudo preparar la configuración: {}", f);
        c.vigente = fabrica();
        c.problemas = alloc::vec![format!("no se pudo preparar la configuración: {}", f)];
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
