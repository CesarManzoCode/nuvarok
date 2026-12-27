//! La familia `periferico`: puertos serie y paralelo, lectores de tarjetas y de
//! NFC, llaves FIDO y aparatos sueltos. El hilo del servicio atiende a los
//! controladores; cada programa que abre una función tiene su hilo (`atender`).
//!
//! Los permisos son del usuario: lo que niega (`periferico negar`) no se puede
//! abrir, y una conexión puede estar limitada a unas clases.
//!
//! Declaración: `docs/declaraciones/buses.md`.

mod atender;
pub mod cliente;
mod codigo;
pub mod remoto;

pub use cliente::{Cliente, Entrada};

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use administrador::EntradaAparato;
use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use controlador::cargador::{Cargado, Modulos};
use controlador::familias::Comun;
use controlador::familias::periferico::{CambioPeriferico, Clase, ControladorPeriferico as _, Funcion, Periferico};
use controlador::gestor::{Ajustes, Cambio, Clave, Gestor, Nuevo, Politica};
use controlador::remoto::acpi::FuenteGpio;
use controlador::remoto::{Compuerta, servir};
use controlador::{Con, Fallo};
use nv::interfaz::Paquete;
use nv::{Canal, Error, eprintln};

use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};
use crate::protocolo::operacion;

static MODULOS: Modulos = Modulos::nuevos();

const PILA: usize = 128 * 1024;
const MAX_DIARIO: usize = 128;
const MAX_SUSCRIPTORES: usize = 16;
/// Lo que el usuario negó, una decisión por renglón.
const DIRECTORIO: &str = "/sistema/periferico";
const NEGADOS: &str = "/sistema/periferico/negados";
const NEGADOS_NUEVO: &str = "/sistema/periferico/negados.nuevo";

struct Conocido {
    id: u32,
    entrada: EntradaAparato,
    modulo: String,
}

struct EnMarcha {
    id: u32,
    controlador: Cargado<Periferico>,
    compuerta: Arc<Compuerta>,
}

struct Publicada {
    nombre: String,
    id: u32,
    lugar: String,
    funcion: Funcion,
    /// Dónde está enchufada: la ruta de su aparato y su lugar en él. Es la
    /// misma entre arranques, así que es lo que se guarda al negarla.
    sitio: String,
    aparato: String,
    descripcion: String,
    ocupada: Arc<AtomicBool>,
}

struct Suscriptor {
    canal: Canal,
    limite: Option<Vec<Clase>>,
}

struct Familia {
    gestor: Gestor<Periferico>,
    conocidos: Vec<Conocido>,
    en_marcha: Vec<EnMarcha>,
    publicadas: Vec<Publicada>,
    /// Qué número le tocó a cada lugar, para que vuelva con el mismo nombre.
    numeros: Vec<(Clase, String, u32)>,
    /// Clases, sitios o aparatos que el usuario negó.
    negados: Vec<String>,
    /// Donde se guarda `negados`; hasta que llega, solo en memoria.
    almacen: Option<Archivos>,
    suscriptores: Vec<Suscriptor>,
    diario: VecDeque<String>,
}

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    let gpio: Arc<dyn FuenteGpio> = Arc::clone(&e.lineas) as Arc<dyn FuenteGpio>;
    let ajustes = Ajustes {
        servicio: "buses",
        que: "los periféricos",
        base: e.base,
        politica: Politica::CRECIENTE,
        gpio,
        vecino_propio: e.vecino_propio(),
        entregar: None,
    };
    let gestor = Gestor::nuevo(ajustes, e.puerto, Some(e.conectar()?), Some(Arc::clone(&e.catalogo)), &MODULOS)
        .con("ManijaDuplicar del puerto")?;
    let mut familia = Familia {
        gestor,
        conocidos: Vec::new(),
        en_marcha: Vec::new(),
        publicadas: Vec::new(),
        numeros: Vec::new(),
        negados: Vec::new(),
        almacen: None,
        suscriptores: Vec::new(),
        diario: VecDeque::new(),
    };
    let cambios = familia.gestor.descubrir();
    familia.aplicar(cambios);
    Ok(Box::new(familia))
}

fn descripcion(f: &Funcion) -> String {
    match f {
        Funcion::Serie(p) => p.info().chip,
        Funcion::Paralelo(p) => p.info().chip,
        Funcion::Tarjetas(t) => t.info().nombre,
        Funcion::Nfc(n) => n.info().chip,
        Funcion::Fido(f) => f.info().nombre,
        Funcion::Otro(o) => o.nombre(),
    }
}

/// Sin lo que separa campos y líneas en la lista.
fn limpio(t: &str) -> String {
    t.chars().map(|c| if c == '\t' || c == '\n' { ' ' } else { c }).collect()
}

fn permite(limite: Option<&[Clase]>, clase: Clase) -> bool {
    limite.is_none_or(|l| l.contains(&clase))
}

impl Familia {
    fn anotar(&mut self, texto: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.pop_front();
        }
        self.diario.push_back(texto);
    }

    fn nombre_aparato(&self, id: u32) -> String {
        self.conocidos.iter().find(|c| c.id == id).map_or_else(|| format!("aparato {}", id), |c| String::from(c.entrada.nombre()))
    }

    fn aplicar(&mut self, cambios: Vec<Cambio<Periferico>>) {
        let mut cola: VecDeque<Cambio<Periferico>> = cambios.into();
        while let Some(c) = cola.pop_front() {
            match c {
                Cambio::Nuevo(n) => cola.extend(self.adoptar(&n)),
                Cambio::Arrancado { id, controlador, notas } => {
                    for n in notas {
                        let t = format!("{}: {}", self.nombre_aparato(id), n);
                        self.anotar(t);
                    }
                    self.poner(id, controlador);
                }
                Cambio::Soltar { id } => cola.extend(self.soltar(id)),
                Cambio::Quitado { id } => {
                    self.retirar(id);
                    self.conocidos.retain(|c| c.id != id);
                }
                Cambio::Nota { id, texto } => {
                    let texto = match id {
                        Some(id) => format!("{}: {}", self.nombre_aparato(id), texto),
                        None => texto,
                    };
                    self.anotar(texto);
                }
            }
        }
    }

    fn adoptar(&mut self, n: &Nuevo) -> Vec<Cambio<Periferico>> {
        self.conocidos.push(Conocido { id: n.id, entrada: n.entrada, modulo: n.candidato.modulo.clone() });
        let nombre = String::from(n.entrada.nombre());
        self.gestor.adoptar(n, &nombre)
    }

    fn poner(&mut self, id: u32, mut controlador: Cargado<Periferico>) {
        // Sus funciones las tienen otros hilos, que las pueden soltar después.
        controlador.conservar_modulo();
        let funciones = controlador.funciones();
        self.en_marcha.push(EnMarcha { id, controlador, compuerta: Arc::new(Compuerta::default()) });
        for (lugar, funcion) in funciones {
            self.publicar(id, lugar, funcion);
        }
        let t = format!("{}: en marcha", self.nombre_aparato(id));
        self.anotar(t);
    }

    /// El nombre de una función: el de siempre para su lugar.
    fn nombrar(&mut self, clase: Clase, lugar: String) -> String {
        let numero = match self.numeros.iter().find(|(c, l, _)| *c == clase && *l == lugar) {
            Some((_, _, n)) => *n,
            None => {
                let n = self.numeros.iter().filter(|(c, _, _)| *c == clase).count() as u32;
                self.numeros.push((clase, lugar, n));
                n
            }
        };
        format!("{}{}", clase.nombre(), numero)
    }

    fn publicar(&mut self, id: u32, lugar: String, funcion: Funcion) {
        let Some(c) = self.conocidos.iter().find(|c| c.id == id) else { return };
        let (aparato, ruta) = (String::from(c.entrada.nombre()), String::from(c.entrada.ruta()));
        let clase = funcion.clase();
        let sitio = format!("{}#{}", ruta, lugar);
        let nombre = self.nombrar(clase, sitio.clone());
        let descripcion = descripcion(&funcion);
        self.avisar_cambio('+', &nombre, clase);
        self.publicadas.push(Publicada { nombre, id, lugar, funcion, sitio, aparato, descripcion, ocupada: Arc::new(AtomicBool::new(false)) });
    }

    fn avisar_cambio(&mut self, signo: char, nombre: &str, clase: Clase) {
        let texto = format!("{} {} {}", signo, nombre, clase.nombre());
        self.suscriptores.retain(|s| {
            if !permite(s.limite.as_deref(), clase) {
                return true;
            }
            // Uno que no lee pierde avisos; uno que cerró se olvida.
            !matches!(s.canal.escribir(texto.as_bytes()), Err(Error::ParCerrado))
        });
    }

    fn quitar_publicadas(&mut self, id: u32, lugar: Option<&str>) {
        let mut idas = Vec::new();
        self.publicadas.retain(|p| {
            let va = p.id == id && lugar.is_none_or(|l| p.lugar == l);
            if va {
                idas.push((p.nombre.clone(), p.funcion.clase()));
            }
            !va
        });
        for (nombre, clase) in idas {
            self.avisar_cambio('-', &nombre, clase);
        }
    }

    fn retirar(&mut self, id: u32) {
        let Some(i) = self.en_marcha.iter().position(|m| m.id == id) else { return };
        let m = self.en_marcha.remove(i);
        m.compuerta.retirar();
        self.quitar_publicadas(id, None);
        drop(m);
    }

    fn soltar(&mut self, id: u32) -> Option<Cambio<Periferico>> {
        self.retirar(id);
        self.gestor.soltado(id)
    }

    fn cambios_de(&mut self, id: u32, cambios: Vec<CambioPeriferico>) {
        for c in cambios {
            match c {
                CambioPeriferico::Nuevo { lugar, que } => self.publicar(id, lugar, que),
                CambioPeriferico::Retirado { lugar } => self.quitar_publicadas(id, Some(&lugar)),
            }
        }
    }

    fn atender_controlador(&mut self, id: u32, numero: u32, paquete: &Paquete) {
        let Some(m) = self.en_marcha.iter_mut().find(|m| m.id == id) else { return };
        let cambios = m.controlador.atender(numero, paquete);
        let ausente = m.controlador.ausente();
        self.cambios_de(id, cambios);
        if ausente {
            let c = self.soltar(id);
            self.aplicar(c.into_iter().collect());
        }
    }

    fn negada(&self, p: &Publicada) -> bool {
        self.negados.iter().any(|n| *n == p.sitio || *n == p.aparato || n == p.funcion.clase().nombre())
    }

    fn lista(&self, limite: Option<&[Clase]>) -> String {
        let mut t = String::new();
        for p in self.publicadas.iter().filter(|p| permite(limite, p.funcion.clase())) {
            t.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                p.nombre,
                p.funcion.clase().nombre(),
                u8::from(p.ocupada.load(Ordering::Acquire)),
                u8::from(self.negada(p)),
                limpio(&p.aparato),
                limpio(&p.descripcion),
            ));
        }
        t
    }

    /// Le da una función a quien manda `canal`, en su hilo, que contesta.
    fn abrir(&mut self, nombre: &str, canal: Canal, limite: Option<&[Clase]>, responder: Responder) {
        let Some(p) = self.publicadas.iter().find(|p| p.nombre == nombre) else {
            return responder.fallar(Error::NoEncontrado, &format!("no hay un periférico «{}»", nombre));
        };
        if !permite(limite, p.funcion.clase()) || self.negada(p) {
            return responder.fallar(Error::SinDerechos, &format!("«{}» está negado para quien lo pide", nombre));
        }
        let Some(compuerta) = self.en_marcha.iter().find(|m| m.id == p.id).map(|m| Arc::clone(&m.compuerta)) else {
            return responder.fallar(Error::NoEncontrado, &format!("el controlador de «{}» ya no está", nombre));
        };
        if p.ocupada.swap(true, Ordering::AcqRel) {
            return responder.fallar(Error::Ocupado, &format!("«{}» lo tiene otro programa", nombre));
        }
        let (funcion, ocupada) = (p.funcion.clone(), Arc::clone(&p.ocupada));
        let liberar = Arc::clone(&p.ocupada);
        let cuerpo = move || -> i64 {
            match atender::Atendido::nuevo(funcion) {
                Ok(mut atendido) => {
                    responder.dar("");
                    servir(&canal, &mut atendido, &compuerta);
                }
                Err(f) => responder.fallar(f.error(), &f.texto),
            }
            // La función ya se soltó: la puede tomar otro.
            ocupada.store(false, Ordering::Release);
            0
        };
        if let Err(e) = nv::hilo::crear("buses periferico", PILA, Box::new(cuerpo)).map(nv::hilo::HiloUnido::desprender) {
            // El hilo no corrió: nadie más lo va a liberar.
            liberar.store(false, Ordering::Release);
            eprintln!("buses: periferico: HiloCrear para atender «{}»: {} ({:?})", nombre, e.nombre(), e);
        }
    }

    /// `que`: una clase, el nombre de una función (se guarda su sitio, que no
    /// cambia entre arranques) o un aparato.
    fn negar(&mut self, que: &str, negar: bool) -> String {
        let publicada = self.publicadas.iter().find(|p| p.nombre == que);
        let clave = publicada.map_or_else(|| String::from(que), |p| p.sitio.clone());
        let existe = publicada.is_some()
            || Clase::de_nombre(que).is_some()
            || self.conocidos.iter().any(|c| c.entrada.nombre() == que)
            || self.negados.iter().any(|n| n == que);
        let mut texto = String::new();
        if !que.is_empty() && !existe {
            texto.push_str(&format!("no hay un periférico, una clase ni un aparato «{}»\n", que));
        } else if !que.is_empty() {
            self.negados.retain(|n| *n != clave);
            if negar {
                self.negados.push(clave);
            }
            if let Err(t) = self.guardar_negados() {
                texto.push_str(&format!("vale hasta apagar, porque no se pudo guardar: {}\n", t));
                self.anotar(t);
            }
        }
        let todos = if self.negados.is_empty() { String::from("ninguno") } else { self.negados.join(", ") };
        texto.push_str(&format!("negados: {}", todos));
        if self.almacen.is_none() {
            texto.push_str("\n(sin disco donde guardarlo: vale hasta apagar)");
        }
        texto
    }

    /// Lee lo negado y desde ahora lo escribe ahí. Lo negado antes se conserva.
    fn abrir_almacen(&mut self, a: Archivos) -> Result<(), String> {
        for d in ["/sistema", DIRECTORIO] {
            match a.crear_directorio(d, 0o700) {
                Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", d, e)),
                _ => {}
            }
        }
        let antes = !self.negados.is_empty();
        match a.leer_todo(NEGADOS) {
            Ok(b) => {
                for l in String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()) {
                    if !self.negados.iter().any(|n| n == l) {
                        self.negados.push(String::from(l));
                    }
                }
            }
            Err(e) if e.es(ErrorArchivos::NoExiste) => {}
            Err(e) => return Err(format!("leer {}: {}", NEGADOS, e)),
        }
        self.almacen = Some(a);
        if antes { self.guardar_negados() } else { Ok(()) }
    }

    /// Primero el nuevo entero y luego el cambio de nombre.
    fn guardar_negados(&self) -> Result<(), String> {
        let Some(a) = &self.almacen else { return Ok(()) };
        let texto: String = self.negados.iter().flat_map(|n| [n.as_str(), "\n"]).collect();
        a.escribir_archivo(NEGADOS_NUEVO, texto.as_bytes(), 0o600).map_err(|e| format!("escribir {}: {}", NEGADOS_NUEVO, e))?;
        a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", NEGADOS_NUEVO, e))?;
        a.renombrar(NEGADOS_NUEVO, NEGADOS).map_err(|e| format!("poner {}: {}", NEGADOS, e))
    }

    /// Manda CANCEL a la llave `nombre`, si quien lo pide puede con ella.
    fn cancelar(&self, nombre: &str, limite: Option<&[Clase]>) -> Result<(), (Error, String)> {
        let Some(p) = self.publicadas.iter().find(|p| p.nombre == nombre) else {
            return Err((Error::NoEncontrado, format!("no hay un periférico «{}»", nombre)));
        };
        if !permite(limite, p.funcion.clase()) || self.negada(p) {
            return Err((Error::SinDerechos, format!("«{}» está negado para quien lo pide", nombre)));
        }
        match &p.funcion {
            Funcion::Fido(f) => f.cancelar().map_err(|f| (f.error(), f.texto)),
            _ => Err((Error::NoSoportado, String::from("solo se cancela lo que hace una llave FIDO"))),
        }
    }

    fn controlador_de(&self, nombre: &str) -> Option<&EnMarcha> {
        let id = self.publicadas.iter().find(|p| p.nombre == nombre)?.id;
        self.en_marcha.iter().find(|m| m.id == id)
    }
}

impl Hospedada for Familia {
    fn atender(&mut self, paquete: &Paquete) {
        match self.gestor.clave(paquete.clave) {
            Clave::Aviso { id, numero } => self.atender_controlador(id, numero, paquete),
            Clave::Propia => {
                let cambios = self.gestor.atender(paquete.clave);
                self.aplicar(cambios);
            }
            Clave::Ajena => {}
        }
    }

    fn proximo_plazo(&self) -> i64 {
        let de_controladores = self.en_marcha.iter().map(|m| m.controlador.proximo_plazo());
        de_controladores.chain([self.gestor.proximo_plazo()]).min().unwrap_or(i64::MAX)
    }

    fn vencer(&mut self) {
        let cambios = self.gestor.vencer();
        self.aplicar(cambios);
        let ahora = nv::tiempo::monotonico();
        let mut de_controladores = Vec::new();
        for m in &mut self.en_marcha {
            if m.controlador.proximo_plazo() <= ahora {
                de_controladores.push((m.id, m.controlador.vencer()));
            }
        }
        for (id, c) in de_controladores {
            self.cambios_de(id, c);
        }
    }

    fn suspender(&mut self) {
        self.gestor.dormir();
        let mut notas = Vec::new();
        for m in &mut self.en_marcha {
            m.compuerta.cerrar(0);
            let hechas = m.controlador.suspender();
            notas.push((m.id, format!("antes de dormir: {}", hechas.join("; "))));
        }
        self.gestor.dormidos();
        for (id, n) in notas {
            let t = format!("{}: {}", self.nombre_aparato(id), n);
            self.anotar(t);
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        self.gestor.despertar();
        let mut r = AlDespertar::default();
        let mut perdidos = Vec::new();
        for m in &mut self.en_marcha {
            match m.controlador.reanudar() {
                Ok(x) => {
                    r.retomados = r.retomados.saturating_add(u32::from(x.retomado));
                    m.compuerta.abrir();
                }
                Err(f) => {
                    r.fallidos = r.fallidos.saturating_add(1);
                    perdidos.push((m.id, f));
                }
            }
        }
        for (id, f) in perdidos {
            let t = format!("{}: no se pudo reanudar y se vuelve a pedir:\n{}", self.nombre_aparato(id), f);
            eprintln!("buses: {}", t);
            self.anotar(t);
            let c = self.soltar(id);
            self.aplicar(c.into_iter().collect());
        }
        r
    }

    fn describir(&self) -> String {
        let mut t = self.lista(None);
        for c in &self.conocidos {
            let ruta = c.entrada.ruta();
            match self.en_marcha.iter().find(|m| m.id == c.id) {
                Some(m) => t.push_str(&format!("{} ({}, módulo {}): en marcha\n{}\n", c.entrada.nombre(), ruta, c.modulo, m.controlador.describir())),
                None => {
                    let como = if self.gestor.pendiente(c.id) { "por arrancar" } else { "sin arrancar" };
                    t.push_str(&format!("{} ({}, módulo {}): {}\n", c.entrada.nombre(), ruta, c.modulo, como));
                }
            }
        }
        for l in &self.diario {
            t.push_str(l);
            t.push('\n');
        }
        t
    }

    fn orden(&mut self, linea: &str, responder: Responder) {
        let (verbo, resto) = linea.split_once(char::is_whitespace).unwrap_or((linea, ""));
        let resto = resto.trim();
        let texto = match verbo {
            "" | "lista" => self.describir(),
            "negar" => self.negar(resto, true),
            "permitir" => self.negar(resto, false),
            "cancelar" => match self.cancelar(resto, None) {
                Ok(()) => String::from("cancelado"),
                Err((_, texto)) => format!("error: {}", texto),
            },
            "diario" => match self.controlador_de(resto) {
                Some(m) => m.controlador.diario().join("\n"),
                None => String::from("no hay un periférico con ese nombre"),
            },
            _ => String::from(
                "periferico lista\nperiferico negar <clase|nombre|aparato>\nperiferico permitir <clase|nombre|aparato>\nperiferico cancelar <nombre>\nperiferico diario <nombre>",
            ),
        };
        responder.dar(&texto);
    }

    fn pedido(
        &mut self,
        operacion: u32,
        texto: &str,
        canal: Option<Canal>,
        limite: Option<&[Clase]>,
        responder: Responder,
    ) -> Option<(Option<Canal>, Responder)> {
        match (operacion, canal) {
            (operacion::PERIFERICOS, _) => responder.dar(&self.lista(limite)),
            (operacion::ALMACEN, Some(canal)) => match self.abrir_almacen(Archivos::nuevo(canal)) {
                Ok(()) => responder.dar(""),
                Err(t) => {
                    eprintln!("buses: periferico: {}", t);
                    self.anotar(t.clone());
                    responder.fallar(Error::EstadoIncorrecto, &t);
                }
            },
            (operacion::ABRIR, Some(canal)) => self.abrir(texto, canal, limite, responder),
            (operacion::SUSCRIBIR, Some(canal)) => {
                if self.suscriptores.len() >= MAX_SUSCRIPTORES {
                    self.suscriptores.remove(0);
                }
                self.suscriptores.push(Suscriptor { canal, limite: limite.map(<[Clase]>::to_vec) });
                responder.dar("");
            }
            (operacion::CANCELAR, _) => match self.cancelar(texto, limite) {
                Ok(()) => responder.dar(""),
                Err((e, texto)) => responder.fallar(e, &texto),
            },
            (_, canal) => return Some((canal, responder)),
        }
        None
    }
}
