//! La familia `buses`: los controladores de los buses del equipo, desde que
//! aparecen hasta que se van. Lo que ofrecen se publica (`hijos`), sirve al AML
//! (`espacios`) y da interrupciones (`pines`).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato, Obtenido};
use biblioteca as nv;
use controlador::buses::concesion::PciConcedido;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::gestor::{Ajustes, Cambio, Clave, Entregar, Entrega, Gestor, Nuevo, Politica};
use controlador::modulo::Familia;
use controlador::remoto::Compuerta;
use controlador::remoto::acpi::{FuenteGpio, normal};
use controlador::{AparatoModulo, Con, Fallo, Identidad};
use nv::acpi::AparatoAcpi;
use nv::interfaz::Paquete;
use nv::sinc::Mutex;
use nv::tiempo::monotonico;
use nv::{Aparato, eprintln};

use crate::concesion::{self, Concesionario, Puerta};
use crate::espacios::{self, Series};
use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};
use crate::hijos::{Cosa, Esperados, Hijos, Padre};
use crate::lineas::Lineas;
use crate::pines::{self, Pines};

static MODULOS: Modulos = Modulos::nuevos();

/// Lo que se espera a que los aparatos de los buses digan que están quietos: el
/// sistema espera 5 s a todos.
const ESPERA_QUIETOS_NS: i64 = 2_000_000_000;
const MAX_DIARIO: usize = 128;

/// Las copias de las manijas del ACPI de los controladores que están arrancando.
type Manijas = Arc<Mutex<Vec<(u32, AparatoAcpi)>>>;

struct EnMarcha {
    id: u32,
    // Se sueltan en este orden: lo último es el controlador, y con él se avisa al
    // administrador que el aparato quedó libre.
    pines: Option<Pines>,
    /// Otra manija de su aparato del ACPI.
    acpi: Option<AparatoAcpi>,
    controlador: Cargado<Buses>,
    compuerta: Arc<Compuerta>,
    da_lineas: bool,
}

struct Conocido {
    id: u32,
    entrada: EntradaAparato,
    modulo: String,
}

pub(crate) struct Equipo {
    gestor: Gestor<Buses>,
    conocidos: Vec<Conocido>,
    en_marcha: Vec<EnMarcha>,
    manijas: Manijas,
    lineas: Arc<Lineas>,
    esperados: Arc<Esperados>,
    hijos: Hijos,
    diario: VecDeque<String>,
}

/// Lo que se hace con un controlador antes de dárselo a su módulo: quedarse con una
/// copia de su aparato del ACPI, y concederle registros del chipset si los necesita.
fn al_entregar(administrador: Administrador, catalogo: Arc<Catalogo>, concesionario: Arc<Concesionario>, manijas: Manijas) -> Entregar {
    Arc::new(move |id: u32, e: &EntradaAparato, que: Obtenido| -> Result<Entrega, Fallo> {
        let guardar = |a: AparatoAcpi| {
            let mut m = manijas.tomar();
            m.retain(|(i, _)| *i != id);
            m.push((id, a));
        };
        match que {
            Obtenido::Acpi(a, testigo) => {
                guardar(a.duplicar().con("ManijaDuplicar del aparato ACPI")?);
                Ok(Entrega::Igual(Obtenido::Acpi(a, testigo)))
            }
            Obtenido::Pci(a) => {
                match administrador.acompanante(e) {
                    Ok(Some(acpi)) => guardar(acpi),
                    Ok(None) => {}
                    // Sin él anda igual; lo que cuelgue de él en el ACPI no se ve.
                    Err(x) => eprintln!("buses: {}: no se pudo tomar su aparato del ACPI: {} ({:?})", e.nombre(), x.nombre(), x),
                }
                conceder(&catalogo, &concesionario, e, a)
            }
            otro => Ok(Entrega::Igual(otro)),
        }
    })
}

/// Un controlador que en el catálogo figura también como `pci-puertos` recibe la
/// función junto con quien le concede lo que está fuera de sus BAR.
fn conceder(catalogo: &Catalogo, concesionario: &Arc<Concesionario>, e: &EntradaAparato, aparato: Aparato) -> Result<Entrega, Fallo> {
    let id = Identidad::otro(concesion::BUS, &[&format!("{:04x}:{:04x}", e.fabricante, e.aparato)]);
    if !catalogo.candidatos(&id)?.iter().any(|c| c.familia == Buses::NOMBRE) {
        return Ok(Entrega::Igual(Obtenido::Pci(aparato)));
    }
    let conexion = PciConcedido { aparato, concesion: Box::new(Puerta(Arc::clone(concesionario))) };
    Ok(Entrega::Modulo(AparatoModulo::Otro { bus: String::from(concesion::BUS), conexion: Box::new(conexion) }))
}

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    let manijas: Manijas = Arc::new(Mutex::new(Vec::new()));
    let concesionario = Concesionario::nuevo(e.recursos, e.conectar()?);
    // El del ACPI sigue aquí: `buses` es la primera familia y solo lo mira.
    let acpi = e.recursos.iter().find(|(n, _)| n == crate::thunderbolt::RECURSO_ACPI);
    let ssif = concesionario.bmc_ssif(acpi.map(|(_, r)| r));
    let entregar = al_entregar(e.conectar()?, Arc::clone(&e.catalogo), concesionario, Arc::clone(&manijas));
    let gpio: Arc<dyn FuenteGpio> = Arc::clone(&e.lineas) as Arc<dyn FuenteGpio>;
    let ajustes = Ajustes {
        servicio: "buses",
        que: "los buses",
        base: e.base,
        politica: Politica::CRECIENTE,
        gpio,
        vecino_propio: e.vecino_propio(),
        entregar: Some(entregar),
    };
    let gestor = Gestor::nuevo(ajustes, e.puerto, Some(e.conectar()?), Some(Arc::clone(&e.catalogo)), &MODULOS)
        .con("ManijaDuplicar del puerto")?;
    let esperados = Arc::new(Esperados::default());
    let marca = crate::paneles::equipo(e.recursos);
    let hijos = Hijos::empezar(e.conectar()?, Arc::clone(&esperados), ssif, marca)?;
    let mut equipo = Equipo {
        gestor,
        conocidos: Vec::new(),
        en_marcha: Vec::new(),
        manijas,
        lineas: Arc::clone(&e.lineas),
        esperados,
        hijos,
        diario: VecDeque::new(),
    };
    let cambios = equipo.gestor.descubrir();
    equipo.aplicar(cambios);
    Ok(Box::new(equipo))
}

/// Una cosa ofrecida, como se comparte entre los clientes.
fn compartir(o: Ofrecido) -> Cosa {
    match o {
        Ofrecido::I2c(b) => Cosa::I2c(b),
        Ofrecido::Spi(b) => Cosa::Spi(b),
        Ofrecido::Gpio(g) => Cosa::Gpio(g),
        Ofrecido::Serie(s) => Cosa::Serie(Arc::new(Mutex::new(s))),
        Ofrecido::Sdio(f) => Cosa::Sdio(Arc::new(Mutex::new(f))),
        Ofrecido::Virtio(a) => Cosa::Virtio(Arc::new(Mutex::new(a))),
        Ofrecido::Vmbus(c) => Cosa::Vmbus(Arc::new(Mutex::new(c))),
        Ofrecido::Xen(a) => Cosa::Xen(Arc::new(Mutex::new(a))),
        Ofrecido::Anfitrion(c) => Cosa::Anfitrion(Arc::new(Mutex::new(c))),
    }
}

impl Equipo {
    fn anotar(&mut self, texto: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.pop_front();
        }
        self.diario.push_back(texto);
    }

    fn nombre(&self, id: u32) -> String {
        self.conocidos.iter().find(|c| c.id == id).map_or_else(|| format!("aparato {}", id), |c| String::from(c.entrada.nombre()))
    }

    fn aplicar(&mut self, cambios: Vec<Cambio<Buses>>) {
        let mut cola: VecDeque<Cambio<Buses>> = cambios.into();
        while let Some(c) = cola.pop_front() {
            match c {
                Cambio::Nuevo(n) => cola.extend(self.adoptar(&n)),
                Cambio::Arrancado { id, controlador, notas } => {
                    for n in notas {
                        self.anotar(format!("{}: {}", self.nombre(id), n));
                    }
                    self.poner(id, controlador);
                }
                Cambio::Soltar { id } => cola.extend(self.soltar(id)),
                Cambio::Quitado { id } => {
                    self.retirar(id);
                    self.conocidos.retain(|c| c.id != id);
                }
                Cambio::Nota { id, texto, .. } => {
                    let texto = match id {
                        Some(id) => format!("{}: {}", self.nombre(id), texto),
                        None => texto,
                    };
                    self.anotar(texto);
                }
            }
        }
        // La copia de uno que no arrancó lo tendría tomado: el intento siguiente
        // daría `Ocupado`.
        let gestor = &self.gestor;
        self.manijas.tomar().retain(|(id, _)| gestor.arrancando(*id));
        self.contar_esperados();
    }

    /// Los controladores del ACPI que todavía pueden llegar.
    fn contar_esperados(&self) {
        let faltan = self.conocidos.iter().filter(|c| self.gestor.pendiente(c.id) && !self.en_marcha.iter().any(|m| m.id == c.id));
        self.esperados.fijar(faltan.filter_map(|c| c.entrada.ruta().strip_prefix("acpi:")).map(normal).collect());
    }

    fn adoptar(&mut self, n: &Nuevo) -> Vec<Cambio<Buses>> {
        self.conocidos.push(Conocido { id: n.id, entrada: n.entrada, modulo: n.candidato.modulo.clone() });
        let nombre = String::from(n.entrada.nombre());
        self.gestor.adoptar(n, &nombre)
    }

    fn poner(&mut self, id: u32, mut controlador: Cargado<Buses>) {
        let Some(entrada) = self.conocidos.iter().find(|c| c.id == id).map(|c| c.entrada) else { return };
        // Sus buses los tienen otros hilos, que los pueden soltar después.
        controlador.conservar_modulo();
        let acpi = {
            let mut m = self.manijas.tomar();
            m.iter().position(|(i, _)| *i == id).map(|i| m.swap_remove(i).1)
        };
        let ruta = acpi.as_ref().map(|a| normal(a.ruta()));
        let compuerta = Arc::new(Compuerta::default());
        let cosas: Vec<(String, Cosa)> = controlador.ofrecer().into_iter().map(|(l, o)| (l, compartir(o))).collect();
        let mut pines = None;
        let mut da_lineas = false;
        let mut series = Series::default();
        for (_, c) in &cosas {
            match c {
                Cosa::I2c(b) => series.i2c.push(Arc::clone(b)),
                Cosa::Spi(b) => series.spi.push(Arc::clone(b)),
                Cosa::Serie(s) => series.serie.push(Arc::clone(s)),
                Cosa::Gpio(g) => {
                    // El ACPI cuenta los pines por aparato: si trae más de un
                    // controlador, los suyos son los del primero.
                    let (Some(a), Some(r), false) = (&acpi, &ruta, da_lineas) else { continue };
                    da_lineas = true;
                    let tomadas = self.lineas.poner(id, r, Arc::clone(g));
                    // Primero el espacio: lo que evalúe `_AEI` puede leer líneas.
                    if let Err(f) = espacios::atender_gpio(a, Arc::clone(&tomadas), Arc::clone(&compuerta)) {
                        self.avisar(format!("{}: el AML no puede usar sus líneas: {}", entrada.nombre(), f));
                    }
                    let armados = a.duplicar().con("ManijaDuplicar del aparato ACPI").and_then(|a| pines::empezar(a, tomadas));
                    match armados {
                        Ok(p) => pines = Some(p),
                        Err(f) => self.avisar(format!("{}: sus pines no dan interrupciones: {}", entrada.nombre(), f)),
                    }
                }
                _ => {}
            }
        }
        if let Some(a) = &acpi
            && !series.vacio()
            && let Err(f) = espacios::atender_series(a, series, Arc::clone(&compuerta))
        {
            self.avisar(format!("{}: el AML no puede usar su bus: {}", entrada.nombre(), f));
        }
        self.en_marcha.push(EnMarcha { id, pines, controlador, acpi, compuerta: Arc::clone(&compuerta), da_lineas });
        self.contar_esperados();
        self.hijos.poner(Padre { id, entrada, ruta, compuerta, cosas });
        // A otro le podían faltar sus líneas.
        self.gestor.apurar();
        self.anotar(format!("{}: en marcha", entrada.nombre()));
    }

    fn avisar(&mut self, texto: String) {
        eprintln!("buses: {}", texto);
        self.anotar(texto);
    }

    /// Suelta un controlador y lo que se ofrecía con él.
    fn retirar(&mut self, id: u32) {
        let Some(i) = self.en_marcha.iter().position(|m| m.id == id) else { return };
        let m = self.en_marcha.remove(i);
        m.compuerta.retirar();
        self.lineas.quitar(id);
        self.hijos.quitar(id);
        drop(m);
    }

    /// Se retiró, o dejó de responder: se vuelve a pedir.
    fn soltar(&mut self, id: u32) -> Option<Cambio<Buses>> {
        self.retirar(id);
        self.gestor.soltado(id)
    }

    fn atender_controlador(&mut self, id: u32, numero: u32, paquete: &Paquete) {
        let Some(m) = self.en_marcha.iter_mut().find(|m| m.id == id) else { return };
        let cambios = m.controlador.atender(numero, paquete);
        let ausente = m.controlador.ausente();
        for c in cambios {
            match c {
                CambioBus::Nuevo { lugar, que } => self.hijos.agregar(id, lugar, compartir(que)),
                CambioBus::Retirado { lugar } => self.hijos.retirar(id, lugar),
            }
        }
        if ausente {
            let c = self.soltar(id);
            self.aplicar(c.into_iter().collect());
        }
    }

    /// Las posiciones en el orden en que despiertan: primero los que dan líneas.
    fn orden_de_despertar(&self) -> Vec<usize> {
        let con = |lineas: bool| (0..self.en_marcha.len()).filter(move |&i| self.en_marcha[i].da_lineas == lineas);
        con(true).chain(con(false)).collect()
    }
}

impl Hospedada for Equipo {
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
        self.gestor.proximo_plazo()
    }

    fn vencer(&mut self) {
        let cambios = self.gestor.vencer();
        self.aplicar(cambios);
    }

    fn suspender(&mut self) {
        self.gestor.dormir();
        let plazo = monotonico().saturating_add(ESPERA_QUIETOS_NS);
        let mut notas = Vec::new();
        for m in &self.en_marcha {
            let queda = plazo.saturating_sub(monotonico()).max(0) / 1_000_000;
            let sin_decir = m.compuerta.cerrar(queda as u32);
            if sin_decir != 0 {
                notas.push(format!("{}: se durmió sin que {} de sus aparatos dijeran que están quietos", self.nombre(m.id), sin_decir));
            }
        }
        for i in self.orden_de_despertar().into_iter().rev() {
            let hechas = self.en_marcha[i].controlador.suspender();
            notas.push(format!("{}: antes de dormir: {}", self.nombre(self.en_marcha[i].id), hechas.join("; ")));
        }
        self.gestor.dormidos();
        for n in notas {
            self.anotar(n);
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        self.gestor.despertar();
        let mut r = AlDespertar::default();
        let mut perdidos = Vec::new();
        for i in self.orden_de_despertar() {
            let id = self.en_marcha[i].id;
            match self.en_marcha[i].controlador.reanudar() {
                Ok(x) => {
                    r.retomados = r.retomados.saturating_add(u32::from(x.retomado));
                    self.en_marcha[i].compuerta.abrir();
                    if !x.notas.is_empty() {
                        self.anotar(format!("{}: al despertar: {}", self.nombre(id), x.notas.join("; ")));
                    }
                }
                Err(f) => {
                    r.fallidos = r.fallidos.saturating_add(1);
                    self.avisar(format!("{}: no se pudo reanudar y se vuelve a pedir:\n{}", self.nombre(id), f));
                    perdidos.push(id);
                }
            }
        }
        for id in perdidos {
            let c = self.soltar(id);
            self.aplicar(c.into_iter().collect());
        }
        r
    }

    fn describir(&self) -> String {
        let mut t = String::new();
        for c in &self.conocidos {
            let ruta = c.entrada.ruta();
            match self.en_marcha.iter().find(|m| m.id == c.id) {
                Some(m) => {
                    let acpi = m.acpi.as_ref().map_or("sin aparato en el ACPI", |a| a.ruta());
                    let pines = if m.pines.is_some() { ", con pines que interrumpen" } else { "" };
                    t.push_str(&format!("{} ({}, módulo {}): en marcha; {}{}\n{}\n", c.entrada.nombre(), ruta, c.modulo, acpi, pines, m.controlador.describir()));
                }
                None => {
                    let como = if self.gestor.pendiente(c.id) { "por arrancar" } else { "sin arrancar" };
                    t.push_str(&format!("{} ({}, módulo {}): {}\n", c.entrada.nombre(), ruta, c.modulo, como));
                }
            }
        }
        for l in self.diario.iter().cloned().chain(self.hijos.notas()) {
            t.push_str(&l);
            t.push('\n');
        }
        t
    }

    fn orden(&mut self, linea: &str, responder: Responder) {
        let (verbo, resto) = linea.split_once(char::is_whitespace).unwrap_or((linea, ""));
        match verbo {
            "" | "lista" => responder.dar(&self.describir()),
            "diario" => match self.en_marcha.iter().find(|m| self.nombre(m.id) == resto.trim()) {
                Some(m) => responder.dar(&m.controlador.diario().join("\n")),
                None => responder.dar("no hay un controlador en marcha con ese nombre"),
            },
            "recuperar" => {
                let nombre = resto.trim();
                let id = self.conocidos.iter().find(|c| c.entrada.nombre() == nombre).map(|c| c.id);
                match self.en_marcha.iter_mut().find(|m| Some(m.id) == id) {
                    Some(m) => match m.controlador.recuperar() {
                        Ok(()) => responder.dar("recuperado"),
                        Err(f) => responder.dar(&format!("error: {}", f)),
                    },
                    None => responder.dar("no hay un controlador en marcha con ese nombre"),
                }
            }
            _ => responder.dar("buses lista\nbuses diario <controlador>\nbuses recuperar <controlador>"),
        }
    }
}
