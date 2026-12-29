//! El bucle del servicio: los módulos de cada anfitrión, `sistema`, el
//! escritorio de quien esté dentro y la energía. Cada carpeta compartida la
//! atiende un hilo propio, para que `archivos` pueda preguntarle mientras este
//! bucle le pide que la monte.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use archivos::OpcionesMontar;
use biblioteca as nv;
use controlador::Causa;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::integracion::{Carpeta, Integracion, MAX_CARPETAS, MAX_TEXTO, Suceso, nombre_valido};
use controlador::gestor::{Ajustes, Cambio, Clave, Gestor, Politica};
use controlador::remoto::acpi::{FuenteGpio, SinGpio};
use entorno::integracion::Mensaje;
use nv::canal::ManijaRecibida;
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::{Canal, Error, Puerto, eprintln, println};

use crate::recibir::Llegando;

const CLAVE_ENERGIA: u64 = 1;
const CLAVE_CONTROL: u64 = 2;
const CLAVE_ESCRITORIO: u64 = 3;
const BASE_GESTOR: u64 = 1 << 40;
const REINTENTOS: Politica = Politica { primera_ms: 2_000, maxima_ms: 30_000, intentos: 10, desde_el_inicio: false };
/// Dónde se montan las carpetas que comparte el anfitrión.
const COMPARTIDAS: &str = "/compartidas";
/// La carpeta de cada persona donde caen los archivos arrastrados.
const RECIBIDOS: &str = "Recibidos";
/// Cuántos archivos pueden estar llegando a la vez.
const MAX_LLEGANDO: usize = 16;

static MODULOS: Modulos = Modulos::nuevos();

struct Instancia {
    id: u32,
    c: Cargado<Integracion>,
    /// Cuándo toca `vigilar`.
    proximo: i64,
    /// Las carpetas suyas que están montadas: nombre y dónde.
    montadas: Vec<(String, String)>,
}

struct Sesion {
    persona: String,
    archivos: archivos::Cliente,
    escritorio: Canal,
}

struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    gestor: Gestor<Integracion>,
    control: Option<Canal>,
    /// La conexión del dueño de la máquina, para montar.
    dueno: Option<archivos::Cliente>,
    sesion: Option<Sesion>,
    instancias: Vec<Instancia>,
    llegando: Vec<Llegando>,
    /// Lo último que dijo el anfitrión, para quien entre después.
    texto: Option<String>,
    medida: Option<(u32, u32, u32)>,
}

/// Atiende hasta que algo impida seguir; devuelve el código de salida.
pub fn servir(control: Canal, administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("integracion: PuertoCrear: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let ajustes = Ajustes {
        servicio: "integracion",
        que: "anfitriones",
        base: BASE_GESTOR,
        politica: REINTENTOS,
        gpio: Arc::new(SinGpio) as Arc<dyn FuenteGpio>,
        vecino_propio: None,
        entregar: None,
    };
    let gestor = match Gestor::nuevo(ajustes, &puerto, administrador.map(Administrador::nuevo), catalogo, &MODULOS) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("integracion: no se pudo preparar el manejo de módulos: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let energia = energia::oyente("integracion")
        .and_then(|o| {
            puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)?;
            Ok(o)
        })
        .inspect_err(|e| eprintln!("integracion: sin los eventos de energía: {} ({:?})", e.nombre(), e))
        .ok();
    if let Err(e) = puerto.observar(&control, CLAVE_CONTROL, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
        eprintln!("integracion: no se pudo observar su canal: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    let mut s = Servicio {
        puerto,
        energia,
        gestor,
        control: Some(control),
        dueno: None,
        sesion: None,
        instancias: Vec::new(),
        llegando: Vec::new(),
        texto: None,
        medida: None,
    };
    let cambios = s.gestor.descubrir();
    s.aplicar(cambios);
    s.bucle()
}

/// La manija siguiente, si es un canal.
fn canal_de(manijas: &mut impl Iterator<Item = ManijaRecibida>) -> Option<Canal> {
    manijas.next().filter(|m| m.tipo == Some(TipoObjeto::Canal)).map(|m| Canal::desde_manija(m.manija))
}

/// Monta una carpeta: su hilo, su punto de montaje y el montaje.
fn compartir(dueno: &archivos::Cliente, c: &mut Cargado<Integracion>, carpeta: &Carpeta, punto: &str) -> Result<(), String> {
    let mut sistema = c.abrir_carpeta(&carpeta.nombre).map_err(|f| format!("{}", f))?;
    let (suyo, nuestro) = Canal::crear().map_err(|e| format!("CanalCrear: {} ({:?})", e.nombre(), e))?;
    nv::hilo::lanzar("carpeta", move || {
        archivos_remotos::servir(&nuestro, &mut *sistema);
        0
    })
    .map(nv::hilo::HiloUnido::desprender)
    .map_err(|e| format!("no se pudo crear su hilo: {} ({:?})", e.nombre(), e))?;
    // Que ya existan es lo normal; si no se pueden crear, lo dirá el montaje.
    let _ = dueno.crear_directorio(COMPARTIDAS, 0o755);
    let _ = dueno.crear_directorio(punto, 0o755);
    let opciones = OpcionesMontar {
        solo_lectura: carpeta.solo_lectura,
        permisos_archivos: 0o666,
        permisos_directorios: 0o777,
        ..OpcionesMontar::default()
    };
    dueno.montar_remoto(punto, &suyo, &opciones).map(drop).map_err(|e| format!("{}", e))
}

fn desmontar(dueno: Option<&archivos::Cliente>, punto: &str) {
    if let Some(d) = dueno
        && let Err(e) = d.desmontar(punto, true)
    {
        eprintln!("integracion: no se pudo desmontar {}: {}", punto, e);
    }
}

impl Servicio {
    fn bucle(&mut self) -> i64 {
        loop {
            let vigilar = self.instancias.iter().filter(|i| i.c.cada_ms().is_some()).map(|i| i.proximo).min();
            let plazo = self.gestor.proximo_plazo().min(vigilar.unwrap_or(i64::MAX));
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender(p);
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    eprintln!("integracion: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            if self.gestor.proximo_plazo() <= nv::tiempo::monotonico() {
                let cambios = self.gestor.vencer();
                self.aplicar(cambios);
            }
            self.vigilar();
        }
    }

    fn atender(&mut self, p: &Paquete) {
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => {
                let Some(i) = self.instancias.iter_mut().find(|i| i.id == id) else { return };
                let sucesos = i.c.atender(numero);
                self.sucesos(id, sucesos);
            }
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.aplicar(cambios);
            }
            Clave::Ajena if p.clave == CLAVE_ENERGIA => self.atender_energia(),
            Clave::Ajena if p.clave == CLAVE_CONTROL => self.atender_control(),
            Clave::Ajena if p.clave == CLAVE_ESCRITORIO => self.atender_escritorio(),
            Clave::Ajena => {}
        }
    }

    /// Los módulos que miran sin aviso, cuando les toca.
    fn vigilar(&mut self) {
        let ahora = nv::tiempo::monotonico();
        let mut pendientes = Vec::new();
        for i in &mut self.instancias {
            let Some(cada) = i.c.cada_ms() else { continue };
            if i.proximo > ahora {
                continue;
            }
            i.proximo = ahora.saturating_add(i64::from(cada.max(20)) * 1_000_000);
            pendientes.push((i.id, i.c.vigilar()));
        }
        for (id, sucesos) in pendientes {
            self.sucesos(id, sucesos);
        }
    }

    // --- Los módulos ---------------------------------------------------------------------

    fn aplicar(&mut self, cambios: Vec<Cambio<Integracion>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => {
                    let nombre = format!("integracion{}", n.id);
                    let mas = self.gestor.adoptar(&n, &nombre);
                    self.aplicar(mas);
                }
                Cambio::Arrancado { id, controlador, notas } => self.poner(id, controlador, notas),
                Cambio::Soltar { id } => self.retirar(id),
                Cambio::Quitado { id } => self.quitar(id),
                // Lo que ya escribió el gestor no se repite.
                Cambio::Nota { escrita: true, .. } => {}
                Cambio::Nota { texto, .. } => eprintln!("integracion: {}", texto),
            }
        }
    }

    fn poner(&mut self, id: u32, mut c: Cargado<Integracion>, notas: Vec<String>) {
        for n in notas {
            println!("integracion: {}", n);
        }
        println!("integracion: {} conectado", c.anfitrion());
        // Los hilos de las carpetas usan código del módulo: no se descarga.
        c.conservar_modulo();
        let sucesos = if self.sesion.is_some() { c.sesion(true) } else { Vec::new() };
        self.instancias.push(Instancia { id, c, proximo: 0, montadas: Vec::new() });
        self.sucesos(id, sucesos);
        self.montar(id);
    }

    /// El aparato de `id` se va: se sueltan sus carpetas y su controlador.
    fn quitar(&mut self, id: u32) {
        let Some(k) = self.instancias.iter().position(|i| i.id == id) else { return };
        let instancia = self.instancias.remove(k);
        for (_, punto) in &instancia.montadas {
            desmontar(self.dueno.as_ref(), punto);
        }
        self.descartar(|m| m == id);
    }

    fn retirar(&mut self, id: u32) {
        self.quitar(id);
        let nota = self.gestor.soltado(id);
        self.aplicar(nota.into_iter().collect());
    }

    /// Lo que se montó de `id` ya no sirve (otra sesión con su anfitrión, otro
    /// `archivos`): se desmonta y se vuelve a montar.
    fn remontar(&mut self, id: u32) {
        if let Some(i) = self.instancias.iter_mut().find(|i| i.id == id) {
            for (_, punto) in core::mem::take(&mut i.montadas) {
                desmontar(self.dueno.as_ref(), &punto);
            }
        }
        self.montar(id);
    }

    /// Monta las carpetas nuevas de `id` y desmonta las que ya no comparte.
    fn montar(&mut self, id: u32) {
        let Some(dueno) = &self.dueno else { return };
        let Some(k) = self.instancias.iter().position(|i| i.id == id) else { return };
        let lista = match self.instancias[k].c.carpetas() {
            Ok(l) => l,
            Err(f) => {
                eprintln!("integracion: no se pudieron pedir las carpetas compartidas: {}", f);
                return;
            }
        };
        self.instancias[k].montadas.retain(|(nombre, punto)| {
            let sigue = lista.iter().any(|c| c.nombre == *nombre);
            if !sigue {
                desmontar(Some(dueno), punto);
            }
            sigue
        });
        for carpeta in lista.iter().take(MAX_CARPETAS) {
            if self.instancias[k].montadas.iter().any(|(n, _)| *n == carpeta.nombre) {
                continue;
            }
            if !nombre_valido(&carpeta.nombre) {
                eprintln!("integracion: el nombre de carpeta «{}» no sirve", carpeta.nombre.escape_debug());
                continue;
            }
            let mut punto = format!("{}/{}", COMPARTIDAS, carpeta.nombre);
            if self.instancias.iter().any(|i| i.montadas.iter().any(|(_, p)| *p == punto)) {
                punto = format!("{} ({})", punto, id);
            }
            match compartir(dueno, &mut self.instancias[k].c, carpeta, &punto) {
                Ok(()) => {
                    println!("integracion: carpeta compartida «{}» en {}", carpeta.nombre, punto);
                    self.instancias[k].montadas.push((carpeta.nombre.clone(), punto));
                }
                Err(e) => eprintln!("integracion: la carpeta «{}» no se montó: {}", carpeta.nombre, e),
            }
        }
    }

    // --- Lo que llega del anfitrión ------------------------------------------------------

    fn al_escritorio(&self, m: &Mensaje) {
        if let Some(s) = &self.sesion
            && let Err(e) = s.escritorio.escribir(&m.escribir())
        {
            eprintln!("integracion: el escritorio no recibió un aviso: {} ({:?})", e.nombre(), e);
        }
    }

    fn avisar(&self, texto: String) {
        println!("integracion: {}", texto);
        self.al_escritorio(&Mensaje::Aviso { titulo: String::from("Anfitrión"), texto });
    }

    fn sucesos(&mut self, id: u32, sucesos: Vec<Suceso>) {
        let mut carpetas = false;
        for s in sucesos {
            match s {
                Suceso::Texto(t) => {
                    if t.len() > MAX_TEXTO {
                        self.avisar(format!("el texto copiado en el anfitrión ({} bytes) no cabe en el portapapeles", t.len()));
                        continue;
                    }
                    self.al_escritorio(&Mensaje::Texto(t.clone()));
                    self.texto = Some(t);
                }
                Suceso::Medida { pantalla, ancho, alto } => {
                    if ancho == 0 || alto == 0 || ancho > 16384 || alto > 16384 {
                        continue;
                    }
                    self.medida = Some((pantalla, ancho, alto));
                    self.al_escritorio(&Mensaje::Medida { pantalla, ancho, alto });
                }
                Suceso::Carpetas => carpetas = true,
                Suceso::Empieza { archivo, nombre, tamano } => self.empieza((id, archivo), &nombre, tamano),
                Suceso::Trozo { archivo, datos } => self.trozo((id, archivo), &datos),
                Suceso::Termina { archivo, completo } => self.termina((id, archivo), completo),
                Suceso::Aviso(texto) => eprintln!("integracion: {}", texto),
            }
        }
        if carpetas {
            self.montar(id);
        }
    }

    fn empieza(&mut self, de: (u32, u32), nombre: &str, tamano: u64) {
        let Some(s) = &self.sesion else {
            eprintln!("integracion: llegó un archivo y no hay nadie en el escritorio: se descarta");
            return;
        };
        if !nombre_valido(nombre) || self.llegando.len() >= MAX_LLEGANDO {
            self.avisar(format!("no se recibió «{}»", nombre.escape_debug()));
            return;
        }
        let carpeta = format!("/personas/{}/{}", s.persona, RECIBIDOS);
        match Llegando::empezar(&s.archivos, &carpeta, de, nombre, tamano) {
            Ok(l) => self.llegando.push(l),
            Err(e) => self.avisar(format!("no se recibió «{}»: {}", nombre, e)),
        }
    }

    fn trozo(&mut self, de: (u32, u32), datos: &[u8]) {
        let Some(k) = self.llegando.iter().position(|l| l.de == de) else { return };
        let Some(s) = &self.sesion else { return };
        if let Err(e) = self.llegando[k].trozo(&s.archivos, datos) {
            self.llegando.remove(k).descartar(&s.archivos);
            self.avisar(format!("se cortó un archivo que llegaba: {}", e));
        }
    }

    fn termina(&mut self, de: (u32, u32), completo: bool) {
        let Some(k) = self.llegando.iter().position(|l| l.de == de) else { return };
        let mut l = self.llegando.remove(k);
        let Some(s) = &self.sesion else { return };
        let resultado = if completo { l.terminar(&s.archivos) } else { Err(String::from("el anfitrión lo canceló")) };
        match resultado {
            Ok(()) => self.avisar(format!("«{}» quedó en {}", l.nombre, RECIBIDOS)),
            Err(e) => {
                l.descartar(&s.archivos);
                self.avisar(format!("no se recibió «{}»: {}", l.nombre, e));
            }
        }
    }

    /// Suelta a medias los archivos de los módulos que cumplan `cuales`.
    fn descartar(&mut self, cuales: impl Fn(u32) -> bool) {
        let archivos = self.sesion.as_ref().map(|s| &s.archivos);
        self.llegando.retain(|l| {
            let fuera = cuales(l.de.0);
            if fuera && let Some(a) = archivos {
                l.descartar(a);
            }
            !fuera
        });
    }

    // --- `sistema` y el escritorio -------------------------------------------------------

    fn atender_control(&mut self) {
        loop {
            let Some(canal) = &self.control else { return };
            let m = match canal.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    let _ = self.puerto.cancelar_espera(CLAVE_CONTROL);
                    self.control = None;
                    return;
                }
            };
            let mut manijas = m.manijas.into_iter();
            match Mensaje::leer(&m.datos) {
                Some(Mensaje::Archivos) => {
                    if let Some(c) = canal_de(&mut manijas) {
                        self.dueno = Some(archivos::Cliente::nuevo(c));
                        let todos: Vec<u32> = self.instancias.iter().map(|i| i.id).collect();
                        for id in todos {
                            self.remontar(id);
                        }
                    }
                }
                Some(Mensaje::Sesion { persona }) => {
                    let (Some(a), Some(e)) = (canal_de(&mut manijas), canal_de(&mut manijas)) else { continue };
                    self.entra(persona, archivos::Cliente::nuevo(a), e);
                }
                _ => eprintln!("integracion: un mensaje de sistema que no se entiende"),
            }
        }
    }

    fn entra(&mut self, persona: String, archivos: archivos::Cliente, escritorio: Canal) {
        self.sale();
        if !nombre_valido(&persona) {
            return;
        }
        if let Err(e) = self.puerto.observar(&escritorio, CLAVE_ESCRITORIO, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
            eprintln!("integracion: no se pudo observar el escritorio: {} ({:?})", e.nombre(), e);
            return;
        }
        self.sesion = Some(Sesion { persona, archivos, escritorio });
        if let Some(t) = self.texto.clone() {
            self.al_escritorio(&Mensaje::Texto(t));
        }
        if let Some((pantalla, ancho, alto)) = self.medida {
            self.al_escritorio(&Mensaje::Medida { pantalla, ancho, alto });
        }
        let pendientes: Vec<(u32, Vec<Suceso>)> = self.instancias.iter_mut().map(|i| (i.id, i.c.sesion(true))).collect();
        for (id, sucesos) in pendientes {
            self.sucesos(id, sucesos);
        }
    }

    fn sale(&mut self) {
        if self.sesion.is_none() {
            return;
        }
        self.descartar(|_| true);
        let _ = self.puerto.cancelar_espera(CLAVE_ESCRITORIO);
        self.sesion = None;
        let pendientes: Vec<(u32, Vec<Suceso>)> = self.instancias.iter_mut().map(|i| (i.id, i.c.sesion(false))).collect();
        for (id, sucesos) in pendientes {
            self.sucesos(id, sucesos);
        }
    }

    fn atender_escritorio(&mut self) {
        loop {
            let Some(s) = &self.sesion else { return };
            let m = match s.escritorio.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => return self.sale(),
            };
            if let Some(Mensaje::Copiar(texto)) = Mensaje::leer(&m.datos) {
                for i in &mut self.instancias {
                    if let Err(f) = i.c.copiar(&texto)
                        && f.causa != Causa::NoSoportado
                    {
                        eprintln!("integracion: {} no tomó el portapapeles: {}", i.c.anfitrion(), f);
                    }
                }
            }
        }
    }

    // --- Energía -------------------------------------------------------------------------

    fn atender_energia(&mut self) {
        let Some(o) = &self.energia else { return };
        let mascara = o.leer();
        if mascara & SUSPENDIENDO != 0 {
            self.gestor.dormir();
            for i in &mut self.instancias {
                for n in i.c.suspender() {
                    println!("integracion: antes de dormir: {}", n);
                }
            }
            self.gestor.dormidos();
            o.confirmar();
        }
        let Some(o) = &self.energia else { return };
        if mascara & REANUDADO != 0 {
            self.gestor.despertar();
            let mut perdidas = Vec::new();
            let mut retomadas = Vec::new();
            for i in &mut self.instancias {
                match i.c.reanudar() {
                    Ok(r) => {
                        o.anotar_reanudado(r.retomado, false);
                        if r.retomado {
                            retomadas.push(i.id);
                        }
                    }
                    Err(f) => {
                        eprintln!("integracion: no se pudo reanudar {}: {}", i.c.anfitrion(), f);
                        o.anotar_reanudado(false, true);
                        perdidas.push(i.id);
                    }
                }
            }
            for id in perdidas {
                self.retirar(id);
            }
            for id in retomadas {
                self.remontar(id);
            }
        }
    }
}
