//! Thunderbolt y USB4: carga los controladores de la familia, lleva un dominio
//! (`usb4::Dominio`) por cada uno y une la red entre equipos con el servicio de
//! red.
//!
//! Corre en su propio hilo, con su puerto: un enrutador puede tardar segundos en
//! contestar y los demás buses no esperan por él. Lo que pide el servicio
//! (dormir, despertar, órdenes) le llega por una cola.
//!
//! El túnel PCIe solo hace aparecer el puente del aparato; lo que cuelga de él lo
//! encuentra el núcleo por la conexión en caliente.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use archivos_cliente::{Anotado, Aparte, Cliente as Archivos};
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use controlador::cargador::Modulos;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::thunderbolt::Thunderbolt;
use controlador::gestor::{ANCHO, Ajustes, Cambio, Clave, Gestor, Politica, VecinoPropio};
use controlador::remoto::acpi::FuenteGpio;
use controlador::{Con, Fallo};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, monotonico, plazo_en};
use nv::{Canal, Error, Puerto, Recurso, eprintln, hilo};
use red::{Cliente as Red, ErrorRed, InterfazExterna};
use usb4::{Decision, Dominio, Llavero, Novedad, Opciones, Permitidos, Politica as Autorizacion};

use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};

/// Nombre del recurso del ACPI entre los de `Entorno::recursos`: con él se acuerda
/// el USB4 con el firmware del equipo.
pub const RECURSO_ACPI: &str = "acpi";

/// Claves del puerto de este hilo. Las del gestor empiezan en 0.
const CLAVE_COLA: u64 = ANCHO;
const CLAVES_RED: u64 = 2 * ANCHO;

/// Tramas de red que se mueven de una vez para cada equipo.
const TRAMAS_POR_VUELTA: usize = 256;
const MTU: u16 = 1500;
const NOTAS: usize = 200;
const APAGADO: &str = "Thunderbolt no está en marcha: la consola dice por qué";
/// Cada cuánto se mira si ya cabe una trama que no cupo.
const SIN_LUGAR_NS: i64 = 1_000_000;
/// Lo que se espera al hilo: despedirse de otro equipo y dormir la cadena.
const PLAZO_ENERGIA_MS: u64 = 20_000;
const PLAZO_ESTADO_MS: u64 = 2_000;
/// Lo que se espera al disco antes de dormir.
const PLAZO_DISCO_MS: u64 = 1_000;

/// Dónde se guardan las autorizaciones y las llaves.
pub trait Guardado: Send {
    /// El texto guardado, si hay.
    fn leer(&mut self) -> Result<Option<String>, Fallo>;
    /// Lleva las llaves: solo lo debe leer el administrador del equipo.
    fn guardar(&mut self, texto: &str) -> Result<(), Fallo>;
    /// Llama a `f` cuando lo mandado a guardar esté hecho, con lo que falló.
    fn despues(&mut self, f: Box<dyn FnOnce(Option<String>) + Send>) {
        f(None);
    }
    /// Espera, con plazo, a que no quede nada por escribir.
    fn terminar(&mut self) {}
}

const CARPETA: &str = "/sistema/thunderbolt";
const AUTORIZACIONES: &str = "/sistema/thunderbolt/autorizaciones";
const AUTORIZACIONES_NUEVAS: &str = "/sistema/thunderbolt/autorizaciones.nuevo";

fn leer_del_disco(a: &Archivos) -> Result<Option<String>, Fallo> {
    match a.leer_todo(AUTORIZACIONES) {
        Ok(b) => String::from_utf8(b).map(Some).map_err(|_| Fallo::protocolo(format!("{AUTORIZACIONES} no es texto: no se toca"))),
        Err(e) if e.es(ErrorArchivos::NoExiste) => Ok(None),
        Err(e) => Err(Fallo::protocolo(format!("leer {AUTORIZACIONES}: {e}"))),
    }
}

/// Un archivo que solo lee el sistema, reemplazado entero. Las llaves quedan
/// protegidas por el cifrado del disco cuando el disco está cifrado.
fn escribir_en_disco(a: &Archivos, texto: &str) -> Result<(), Fallo> {
    for d in ["/sistema", CARPETA] {
        match a.crear_directorio(d, 0o700) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(Fallo::protocolo(format!("crear {d}: {e}"))),
            _ => {}
        }
    }
    let fallo = |que: &str, e: &dyn core::fmt::Display| Fallo::protocolo(format!("{que}: {e}"));
    a.escribir_archivo(AUTORIZACIONES_NUEVAS, texto.as_bytes(), 0o600).map_err(|e| fallo("escribir las autorizaciones", &e))?;
    a.vaciar_todo().map_err(|e| fallo("llevar las autorizaciones al medio", &e))?;
    a.renombrar(AUTORIZACIONES_NUEVAS, AUTORIZACIONES).map_err(|e| fallo("poner las autorizaciones", &e))
}

/// El `Guardado` del disco, visto desde el hilo de Thunderbolt: nunca espera.
/// `archivos` puede estar detenido en un disco o una red que llegan por
/// Thunderbolt, y este hilo es el que los conecta.
struct EnDisco {
    disco: Aparte,
    /// Las escrituras mandadas y sin contestar.
    pendiente: Option<Anotado>,
}

impl Guardado for EnDisco {
    fn leer(&mut self) -> Result<Option<String>, Fallo> {
        // Lo leído llega como `Pedido::Leido`.
        Ok(None)
    }

    fn guardar(&mut self, texto: &str) -> Result<(), Fallo> {
        let texto = String::from(texto);
        let anotado = self.pendiente.get_or_insert_with(Anotado::default).clone();
        self.disco.hacer(move |a| {
            if let Err(f) = escribir_en_disco(a, &texto) {
                eprintln!("thunderbolt: no se guardó lo decidido: {}", f);
                anotado.anotar(format!("{}", f));
            }
        });
        Ok(())
    }

    fn despues(&mut self, f: Box<dyn FnOnce(Option<String>) + Send>) {
        match self.pendiente.take() {
            Some(anotado) => self.disco.hacer(move |_| f(anotado.tomar())),
            None => f(None),
        }
    }

    fn terminar(&mut self) {
        if !self.disco.esperar(PLAZO_DISCO_MS) {
            eprintln!("thunderbolt: queda por guardar lo decidido");
        }
    }
}

/// Lo que le da el programa que aloja el servicio, además del `Entorno`.
#[derive(Default)]
pub struct Externas {
    /// Conexión con el servicio de red. Sin ella no hay red entre equipos.
    pub red: Option<Canal>,
    /// Sin él, lo que se decide dura hasta apagar.
    pub guardado: Option<Box<dyn Guardado>>,
    /// Lo que eligió el usuario; `aislado` se averigua por aparato.
    pub opciones: Opciones,
    /// Con qué nombre se presenta este equipo a otros.
    pub nombre: String,
    /// Si la IOMMU traduce a la función PCI de esa dirección
    /// (`InfoAparato::iommu`). Sin ella se supone que no, y lo conectado pide
    /// permiso antes de usar PCIe.
    pub iommu: Option<Box<dyn Fn(u32) -> bool + Send>>,
}

static EXTERNAS: Mutex<Option<Externas>> = Mutex::new(None);

/// Deja listas las piezas externas. Se llama antes de `buses::servir`.
pub fn preparar(externas: Externas) {
    *EXTERNAS.tomar() = Some(externas);
}

/// Todo lo que necesita la familia.
pub struct Piezas {
    pub administrador: Administrador,
    pub catalogo: Arc<Catalogo>,
    pub gpio: Arc<dyn FuenteGpio>,
    pub vecino_propio: Option<VecinoPropio>,
    /// Con la parte `Acpi`.
    pub acpi: Option<Recurso>,
    pub externas: Externas,
}

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    let acpi = e.recursos.iter().position(|(n, _)| n == RECURSO_ACPI).map(|n| e.recursos.swap_remove(n).1);
    let mut externas = EXTERNAS.tomar().take().unwrap_or_default();
    if externas.iommu.is_none() {
        let lista = e.conectar()?;
        externas.iommu = Some(Box::new(move |d| lista.listar().is_ok_and(|(l, _)| l.iter().any(|x| x.direccion == d && x.aislado != 0))));
    }
    let piezas = Piezas {
        administrador: e.conectar()?,
        catalogo: Arc::clone(&e.catalogo),
        gpio: e.lineas.clone(),
        vecino_propio: e.vecino_propio(),
        acpi,
        externas,
    };
    Ok(Box::new(iniciar(piezas)?))
}

/// Arranca la familia en su hilo. Devuelve enseguida: los aparatos se buscan ahí.
pub fn iniciar(piezas: Piezas) -> Result<Servicio, Fallo> {
    let puerto = Puerto::crear().con("PuertoCrear")?;
    let suyo = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto")?);
    let cola = Arc::new(Cola::new(Some(VecDeque::new())));
    let de_el = Arc::clone(&cola);
    hilo::lanzar("thunderbolt", move || {
        let codigo = match Familia::nueva(piezas, suyo, Arc::clone(&de_el)) {
            Ok(mut f) => f.bucle(),
            Err(f) => {
                eprintln!("thunderbolt: no arrancó: {}", f);
                -1
            }
        };
        cerrar(&de_el);
        codigo
    })
    .con("al crear el hilo de Thunderbolt")?;
    Ok(Servicio { puerto, cola })
}

// --- Lo que pide el servicio ---------------------------------------------------------------------

enum Pedido {
    Dormir(Arc<Espera<()>>),
    Despertar(Arc<Espera<AlDespertar>>),
    Describir(Arc<Espera<String>>),
    Orden(String, Responder),
    /// La conexión con `archivos` donde guardar las autorizaciones.
    Almacen(Canal),
    /// Lo que había guardado.
    Leido(Option<String>),
}

/// `None` cuando el hilo terminó: ya nadie contesta.
type Cola = Mutex<Option<VecDeque<Pedido>>>;

/// Contesta lo que quedó en la cola para que nadie espere de más.
fn cerrar(cola: &Cola) {
    let quedaron = cola.tomar().take();
    for p in quedaron.into_iter().flatten() {
        p.sin_nadie();
    }
}

impl Pedido {
    fn sin_nadie(self) {
        match self {
            Pedido::Dormir(e) => e.dar(()),
            Pedido::Despertar(e) => e.dar(AlDespertar::default()),
            Pedido::Describir(e) => e.dar(String::from(APAGADO)),
            Pedido::Orden(_, r) => r.dar(APAGADO),
            Pedido::Almacen(_) | Pedido::Leido(_) => {}
        }
    }
}

struct Espera<T> {
    valor: Mutex<Option<T>>,
    aviso: Condvar,
}

impl<T> Espera<T> {
    fn nueva() -> Arc<Espera<T>> {
        Arc::new(Espera { valor: Mutex::new(None), aviso: Condvar::new() })
    }

    fn dar(&self, valor: T) {
        *self.valor.tomar() = Some(valor);
        self.aviso.avisar_todos();
    }

    fn obtener(&self, plazo_ms: u64) -> Option<T> {
        let plazo = plazo_en(Duracion::desde_ms(plazo_ms));
        let mut v = self.valor.tomar();
        loop {
            if let Some(x) = v.take() {
                return Some(x);
            }
            let (guarda, vencio) = self.aviso.esperar_hasta(v, plazo);
            v = guarda;
            if vencio {
                return v.take();
            }
        }
    }
}

/// La familia, vista desde el servicio que la aloja.
pub struct Servicio {
    puerto: Puerto,
    cola: Arc<Cola>,
}

impl Servicio {
    fn pedir(&self, p: Pedido) {
        let sobra = match &mut *self.cola.tomar() {
            Some(c) => {
                c.push_back(p);
                None
            }
            None => Some(p),
        };
        if let Some(p) = sobra {
            return p.sin_nadie();
        }
        if let Err(e) = self.puerto.encolar_usuario(CLAVE_COLA, [0; 4]) {
            eprintln!("thunderbolt: no se pudo avisar a su hilo: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Hospedada for Servicio {
    /// Todo lo suyo llega a su propio puerto.
    fn atender(&mut self, _paquete: &Paquete) {}

    fn suspender(&mut self) {
        let e = Espera::nueva();
        self.pedir(Pedido::Dormir(Arc::clone(&e)));
        if e.obtener(PLAZO_ENERGIA_MS).is_none() {
            eprintln!("thunderbolt: no terminó de prepararse para dormir en {} s", PLAZO_ENERGIA_MS / 1000);
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        let e = Espera::nueva();
        self.pedir(Pedido::Despertar(Arc::clone(&e)));
        e.obtener(PLAZO_ENERGIA_MS).unwrap_or_else(|| {
            eprintln!("thunderbolt: sigue despertando después de {} s", PLAZO_ENERGIA_MS / 1000);
            AlDespertar { retomados: 0, fallidos: 1 }
        })
    }

    fn describir(&self) -> String {
        let e = Espera::nueva();
        self.pedir(Pedido::Describir(Arc::clone(&e)));
        e.obtener(PLAZO_ESTADO_MS).unwrap_or_else(|| String::from("ocupado con un enrutador: no contestó a tiempo"))
    }

    fn orden(&mut self, linea: &str, responder: Responder) {
        self.pedir(Pedido::Orden(String::from(linea), responder));
    }

    fn almacen(&mut self, archivos: Canal) {
        self.pedir(Pedido::Almacen(archivos));
    }
}

// --- El hilo -------------------------------------------------------------------------------------

/// Un NHI en marcha.
struct Puesto {
    id: u32,
    nombre: String,
    dominio: Dominio,
}

/// La red con otro equipo.
struct Puente {
    id: u32,
    equipo: u32,
    mac: [u8; 6],
    mbits: u32,
    clave: u64,
    interfaz: Option<InterfazExterna>,
    /// Una trama que no cupo en el anillo.
    pendiente: Option<Vec<u8>>,
    /// Se está escuchando el canal de la interfaz.
    escucha: bool,
}

struct Familia {
    puerto: Puerto,
    cola: Arc<Cola>,
    gestor: Gestor<Thunderbolt>,
    acpi: Option<Recurso>,
    /// Lo acordado con el firmware del equipo: se pide con el primer NHI.
    permitidos: Option<Permitidos>,
    opciones: Opciones,
    llavero: Llavero,
    guardado: Option<Box<dyn Guardado>>,
    /// El del disco, hasta que llega lo que había guardado.
    por_estrenar: Option<Box<dyn Guardado>>,
    /// Órdenes que esperan a lo leído: decidirían sin saber lo guardado.
    retenidos: Vec<Pedido>,
    red: Option<Red>,
    nombre: String,
    iommu: Option<Box<dyn Fn(u32) -> bool + Send>>,
    /// Qué NHI están detrás de una IOMMU.
    aislados: Vec<(u32, bool)>,
    puestos: Vec<Puesto>,
    puentes: Vec<Puente>,
    /// Lo que fue contando el gestor.
    notas: VecDeque<String>,
    siguiente_clave: u64,
    /// Quedaron tramas por recoger.
    quedan: bool,
    /// La suspensión del equipo la hace su firmware (S3).
    profunda: bool,
}

static MODULOS: Modulos = Modulos::nuevos();

fn si_no(t: &str) -> Option<bool> {
    match t {
        "si" | "sí" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn texto_uuid(uuid: &[u8; 16]) -> String {
    uuid.iter().map(|b| format!("{:02x}", b)).collect()
}

impl Familia {
    fn nueva(piezas: Piezas, puerto: Puerto, cola: Arc<Cola>) -> Result<Familia, Fallo> {
        let ajustes = Ajustes {
            servicio: "thunderbolt",
            que: "Thunderbolt y USB4",
            base: 0,
            politica: Politica::CRECIENTE,
            gpio: piezas.gpio,
            vecino_propio: piezas.vecino_propio,
            entregar: None,
        };
        let gestor = Gestor::nuevo(ajustes, &puerto, Some(piezas.administrador), Some(piezas.catalogo), &MODULOS)
            .con("al crear el gestor de aparatos")?;
        let Externas { red, mut guardado, opciones, nombre, iommu } = piezas.externas;
        let mut llavero = Llavero::default();
        match guardado.as_mut().map(|g| g.leer()) {
            Some(Ok(Some(texto))) => {
                let (leido, malas) = Llavero::leer(&texto);
                llavero = leido;
                if !malas.is_empty() {
                    eprintln!("thunderbolt: {} líneas de las autorizaciones guardadas no se entienden", malas.len());
                }
            }
            Some(Err(f)) => eprintln!("thunderbolt: no se pudieron leer las autorizaciones guardadas: {}", f),
            _ => {}
        }
        // Sin `\_S3`, la suspensión del equipo es la que deja todo encendido.
        let profunda = piezas.acpi.as_ref().is_none_or(|a| a.acpi_evaluar("\\_S3", None).is_ok());
        Ok(Familia {
            puerto,
            cola,
            gestor,
            acpi: piezas.acpi,
            permitidos: None,
            opciones,
            llavero,
            guardado,
            por_estrenar: None,
            retenidos: Vec::new(),
            red: red.map(Red::nuevo),
            nombre: if nombre.is_empty() { String::from("Nuvarok") } else { nombre },
            iommu,
            aislados: Vec::new(),
            puestos: Vec::new(),
            puentes: Vec::new(),
            notas: VecDeque::new(),
            siguiente_clave: CLAVES_RED,
            quedan: false,
            profunda,
        })
    }

    fn bucle(&mut self) -> i64 {
        let cambios = self.gestor.descubrir();
        self.cambios(cambios);
        loop {
            match self.puerto.esperar_varios(64, self.plazo()) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender(p);
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    eprintln!("thunderbolt: PuertoEsperar falló: {} ({:?}); el hilo termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            if self.gestor.proximo_plazo() <= monotonico() {
                let cambios = self.gestor.vencer();
                self.cambios(cambios);
            }
            for n in 0..self.puestos.len() {
                self.puestos[n].dominio.avanzar();
            }
            self.novedades();
            self.mover_tramas();
            self.soltar_ausentes();
        }
    }

    fn plazo(&self) -> i64 {
        if self.quedan {
            return 0;
        }
        let dominios = self.puestos.iter().filter_map(|p| p.dominio.proximo());
        let tramas = self.puentes.iter().any(|p| p.pendiente.is_some()).then(|| monotonico().saturating_add(SIN_LUGAR_NS));
        dominios.chain(tramas).chain([self.gestor.proximo_plazo()]).min().unwrap_or(i64::MAX)
    }

    fn atender(&mut self, p: &Paquete) {
        if p.clave == CLAVE_COLA {
            loop {
                let pedido = self.cola.tomar().as_mut().and_then(|c| c.pop_front());
                let Some(x) = pedido else { return };
                self.pedido(x);
            }
        }
        if p.clave >= CLAVES_RED {
            return self.atender_interfaz(p.clave);
        }
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => {
                if let Some(x) = self.puestos.iter_mut().find(|x| x.id == id) {
                    let n = x.dominio.atender(numero, p);
                    self.quedan |= !n.recepcion.is_empty();
                    if !n.desbordes.is_empty() {
                        eprintln!("thunderbolt: {}: se perdieron tramas en los anillos {:?}: no había lugar", x.nombre, n.desbordes);
                    }
                }
            }
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.cambios(cambios);
            }
            Clave::Ajena => {}
        }
    }

    // --- Aparatos ---

    fn cambios(&mut self, cambios: Vec<Cambio<Thunderbolt>>) {
        let mut cola = VecDeque::from(cambios);
        while let Some(c) = cola.pop_front() {
            match c {
                Cambio::Nuevo(n) => {
                    let aislado = self.iommu.as_ref().is_some_and(|f| f(n.entrada.direccion));
                    self.aislados.push((n.id, aislado));
                    let nombre = format!("thunderbolt{}", n.id);
                    cola.extend(self.gestor.adoptar(&n, &nombre));
                }
                Cambio::Arrancado { id, controlador, notas } => {
                    for t in notas {
                        self.anotar(Some(id), t);
                    }
                    if let Err(f) = self.poner(id, Box::new(Portado(controlador))) {
                        eprintln!("thunderbolt: thunderbolt{}: el dominio no arrancó: {}", id, f);
                        cola.extend(self.gestor.soltado(id));
                    }
                }
                Cambio::Soltar { id } => {
                    self.soltar(id);
                    cola.extend(self.gestor.soltado(id));
                }
                Cambio::Quitado { id } => {
                    self.soltar(id);
                    self.aislados.retain(|(n, _)| *n != id);
                }
                Cambio::Nota { id, texto, .. } => {
                    // Lo que urge ya lo escribió el gestor en la consola.
                    self.anotar(id, texto);
                }
            }
        }
    }

    fn anotar(&mut self, id: Option<u32>, texto: String) {
        if self.notas.len() >= NOTAS {
            self.notas.pop_front();
        }
        self.notas.push_back(match id {
            Some(id) => format!("thunderbolt{}: {}", id, texto),
            None => texto,
        });
    }

    fn poner(&mut self, id: u32, portador: Box<dyn usb4::Portador>) -> Result<(), Fallo> {
        let permitidos = self.negociar();
        let aislado = self.aislados.iter().any(|(n, a)| *n == id && *a);
        let opciones = Opciones { aislado, ..self.opciones };
        let mut dominio = Dominio::nuevo(portador, permitidos, opciones, self.llavero.clone(), &self.nombre);
        dominio.numerar(id as u8);
        let r = dominio.arrancar();
        let nombre = format!("thunderbolt{}", id);
        if r.is_err() {
            for l in dominio.diario() {
                eprintln!("thunderbolt: {}: {}", nombre, l);
            }
        }
        r?;
        eprintln!("thunderbolt: {}: {} en marcha", nombre, dominio.informacion().chip);
        self.puestos.push(Puesto { id, nombre, dominio });
        Ok(())
    }

    /// Con el firmware del equipo se acuerda una sola vez, y solo si hay un NHI.
    fn negociar(&mut self) -> Permitidos {
        if let Some(p) = self.permitidos {
            return p;
        }
        let (p, notas) = match &self.acpi {
            Some(r) => usb4::osc::negociar(r),
            None => (Permitidos::TODOS, alloc::vec![String::from("sin acceso al ACPI: no se acordó el USB4 con el firmware del equipo")]),
        };
        for n in notas {
            eprintln!("thunderbolt: {}", n);
        }
        self.permitidos = Some(p);
        p
    }

    fn soltar(&mut self, id: u32) {
        while let Some(n) = self.puentes.iter().position(|p| p.id == id) {
            self.quitar_puente(n);
        }
        if let Some(n) = self.puestos.iter().position(|p| p.id == id) {
            let mut p = self.puestos.remove(n);
            if !p.dominio.ausente() {
                p.dominio.detener();
            }
        }
    }

    fn soltar_ausentes(&mut self) {
        let mut idos = Vec::new();
        for p in &mut self.puestos {
            if p.dominio.ausente() {
                idos.push(p.id);
            }
        }
        for id in idos {
            self.soltar(id);
            let c = self.gestor.soltado(id);
            self.cambios(c.into_iter().collect());
        }
    }

    // --- Lo que cuenta cada dominio ---

    fn novedades(&mut self) {
        for n in 0..self.puestos.len() {
            while let Some(x) = self.puestos[n].dominio.novedad() {
                self.novedad(n, x);
            }
        }
    }

    fn novedad(&mut self, n: usize, x: Novedad) {
        let id = self.puestos[n].id;
        let texto = match x {
            Novedad::Conectado { uuid, titulo } => format!("se conectó {} ({})", titulo, texto_uuid(&uuid)),
            Novedad::Desconectado { titulo, .. } => format!("se desconectó {}", titulo),
            Novedad::PideDecision { uuid, titulo } => format!(
                "{} pide usar PCIe y espera que se decida: «thunderbolt permitir {}» o «thunderbolt negar {}»",
                titulo,
                texto_uuid(&uuid),
                texto_uuid(&uuid)
            ),
            Novedad::PcieNuevo { uuid } => format!("{} ya puede usar PCIe", texto_uuid(&uuid)),
            Novedad::EquipoConectado { uuid, nombre } => format!("hay otro equipo conectado: {} ({})", nombre, texto_uuid(&uuid)),
            Novedad::EquipoDesconectado { uuid } => format!("se desconectó el otro equipo ({})", texto_uuid(&uuid)),
            Novedad::Enlace { titulo, detalle } => format!("{}: {}", titulo, detalle),
            Novedad::Aviso(t) => t,
            Novedad::GuardarLlavero => return self.guardar_llavero(n),
            Novedad::RedAparece { equipo, mac, nombre } => {
                let clave = self.siguiente_clave;
                self.siguiente_clave += 1;
                self.puentes.push(Puente { id, equipo, mac, mbits: 0, clave, interfaz: None, pendiente: None, escucha: false });
                format!("se puede hacer red con {}", nombre)
            }
            Novedad::RedEnlace { equipo, mbits } => {
                if let Some(p) = self.puentes.iter().position(|p| p.id == id && p.equipo == equipo) {
                    self.puentes[p].mbits = mbits;
                    self.enlazar(p);
                }
                return;
            }
            Novedad::RedDesaparece { equipo } => {
                if let Some(p) = self.puentes.iter().position(|p| p.id == id && p.equipo == equipo) {
                    self.quitar_puente(p);
                }
                return;
            }
        };
        eprintln!("thunderbolt: {}: {}", self.puestos[n].nombre, texto);
    }

    /// Arranca el hilo que lee y escribe las autorizaciones.
    fn lanzar_guardador(&mut self, archivos: Canal) {
        if self.por_estrenar.is_some() || self.guardado.is_some() {
            return;
        }
        let hecho = self.puerto.duplicar_igual().and_then(|p| {
            let familia = Servicio { puerto: Puerto::desde_manija(p), cola: Arc::clone(&self.cola) };
            let disco = Aparte::lanzar("thunderbolt-guardado", Archivos::nuevo(archivos))?;
            disco.hacer(move |a| {
                let leido = leer_del_disco(a).map(Option::unwrap_or_default);
                if let Err(f) = &leido {
                    eprintln!("thunderbolt: no se pudieron leer las autorizaciones guardadas: {}", f);
                }
                familia.pedir(Pedido::Leido(leido.ok()));
            });
            Ok(disco)
        });
        match hecho {
            Ok(disco) => self.por_estrenar = Some(Box::new(EnDisco { disco, pendiente: None })),
            Err(e) => eprintln!("thunderbolt: sin hilo para guardar lo decidido: {} ({:?})", e.nombre(), e),
        }
    }

    /// Junta lo aprobado antes y desde ahora guarda ahí. Lo decidido antes de
    /// tenerlo vale más que lo leído.
    fn usar_guardado(&mut self, texto: &str, guardado: Box<dyn Guardado>) {
        let decidido_antes = self.llavero.todas().next().is_some();
        let (llavero, malas) = Llavero::leer(&format!("{}\n{}", texto, self.llavero.guardar()));
        if !malas.is_empty() {
            eprintln!("thunderbolt: {} líneas de las autorizaciones guardadas no se entienden", malas.len());
        }
        self.llavero = llavero;
        self.guardado = Some(guardado);
        let negados: Vec<[u8; 16]> = self.llavero.todas().filter(|(_, f)| !f.permitido).map(|(u, _)| *u).collect();
        for p in &mut self.puestos {
            p.dominio.poner_llavero(self.llavero.clone());
            // A lo ya conectado que estaba negado se le quita.
            for uuid in &negados {
                if p.dominio.aparatos().iter().any(|a| a.uuid == *uuid)
                    && let Err(f) = p.dominio.resolver(uuid, Decision::Nunca)
                {
                    eprintln!("thunderbolt: {}: no se pudo negar lo que estaba negado: {}", p.nombre, f);
                }
            }
        }
        // Lo que esperaba permiso se vuelve a mirar con lo guardado.
        self.repartir_opciones();
        if decidido_antes {
            self.escribir_llavero();
        }
        self.novedades();
    }

    fn guardar_llavero(&mut self, de: usize) {
        self.llavero = self.puestos[de].dominio.llavero().clone();
        for (n, p) in self.puestos.iter_mut().enumerate() {
            if n != de {
                p.dominio.poner_llavero(self.llavero.clone());
            }
        }
        self.escribir_llavero();
    }

    fn escribir_llavero(&mut self) {
        match &mut self.guardado {
            Some(g) => {
                if let Err(f) = g.guardar(&self.llavero.guardar()) {
                    eprintln!("thunderbolt: no se pudieron guardar las autorizaciones: {}", f);
                }
            }
            None => eprintln!("thunderbolt: no hay dónde guardar las autorizaciones: valen hasta apagar"),
        }
    }

    // --- Red entre equipos ---

    /// Le cuenta al servicio de red cómo está el enlace, y registra la interfaz si
    /// todavía no la conoce.
    fn enlazar(&mut self, n: usize) {
        let p = &mut self.puentes[n];
        if p.interfaz.is_none() && p.mbits != 0 {
            let Some(red) = &self.red else {
                return eprintln!("thunderbolt: sin conexión con el servicio de red: no se usa la red con el otro equipo");
            };
            match red.registrar_externa("thunderbolt", p.mac, MTU) {
                Ok(i) => p.interfaz = Some(i),
                Err(e) => return eprintln!("thunderbolt: el servicio de red no aceptó la interfaz del otro equipo: {}", e),
            }
        }
        p.pendiente = None;
        let Some(i) = &p.interfaz else { return };
        let velocidad = u16::try_from(p.mbits).unwrap_or(u16::MAX);
        if let Err(e) = i.informar_enlace(p.mbits != 0, velocidad, if p.mbits != 0 { 2 } else { 0 }) {
            eprintln!("thunderbolt: no se pudo informar el enlace con el otro equipo: {}", e);
        }
        self.escuchar(n, true);
    }

    /// Con una trama esperando lugar no se piden más: se quedan en el canal.
    fn escuchar(&mut self, n: usize, si: bool) {
        let p = &mut self.puentes[n];
        let Some(i) = p.interfaz.as_ref().filter(|_| p.escucha != si) else { return };
        if si {
            match self.puerto.observar(i.canal(), p.clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
                Ok(()) => p.escucha = true,
                Err(e) => eprintln!("thunderbolt: no se puede escuchar la interfaz de red: {} ({:?})", e.nombre(), e),
            }
        } else {
            let _ = self.puerto.cancelar_espera(p.clave);
            p.escucha = false;
        }
    }

    fn quitar_puente(&mut self, n: usize) {
        self.escuchar(n, false);
        // Al cerrarse su canal, el servicio de red quita la interfaz.
        self.puentes.remove(n);
    }

    fn atender_interfaz(&mut self, clave: u64) {
        if let Some(n) = self.puentes.iter().position(|p| p.clave == clave) {
            self.sacar_tramas(n);
        }
    }

    /// Del servicio de red al otro equipo.
    fn sacar_tramas(&mut self, n: usize) {
        for _ in 0..TRAMAS_POR_VUELTA {
            let p = &mut self.puentes[n];
            let trama = match p.pendiente.take() {
                Some(t) => t,
                None => {
                    let leida = match &p.interfaz {
                        Some(i) => i.leer_trama(),
                        None => return,
                    };
                    match leida {
                        Ok(t) => t,
                        Err(ErrorRed::Sistema(Error::DebeEsperar)) => break,
                        Err(e) => {
                            eprintln!("thunderbolt: se cerró la interfaz de red con el otro equipo: {}", e);
                            self.escuchar(n, false);
                            self.puentes[n].interfaz = None;
                            return;
                        }
                    }
                }
            };
            let (id, equipo) = (p.id, p.equipo);
            let Some(x) = self.puestos.iter_mut().find(|x| x.id == id) else { return };
            match x.dominio.red_enviar(equipo, &trama) {
                Ok(true) => {}
                Ok(false) => {
                    self.puentes[n].pendiente = Some(trama);
                    return self.escuchar(n, false);
                }
                // Sin enlace, como en cualquier red, la trama se pierde.
                Err(_) => {}
            }
        }
        self.escuchar(n, true);
    }

    fn mover_tramas(&mut self) {
        for n in 0..self.puentes.len() {
            if self.puentes[n].pendiente.is_some() {
                self.sacar_tramas(n);
            }
        }
        if !core::mem::take(&mut self.quedan) {
            return;
        }
        for p in &self.puentes {
            let Some(x) = self.puestos.iter_mut().find(|x| x.id == p.id) else { continue };
            for vuelta in 0.. {
                if vuelta == TRAMAS_POR_VUELTA {
                    self.quedan = true;
                    break;
                }
                let Some(trama) = x.dominio.red_recibir(p.equipo) else { break };
                if let Some(i) = &p.interfaz {
                    // Con el canal lleno se pierde, como en un anillo lleno.
                    let _ = i.entregar_trama(&trama);
                }
            }
        }
    }

    // --- Pedidos del servicio ---

    fn pedido(&mut self, p: Pedido) {
        match p {
            Pedido::Dormir(e) => {
                self.gestor.dormir();
                for n in 0..self.puestos.len() {
                    let notas = self.puestos[n].dominio.suspender(self.profunda);
                    for t in notas {
                        eprintln!("thunderbolt: {}: al dormir: {}", self.puestos[n].nombre, t);
                    }
                }
                self.novedades();
                if let Some(g) = &mut self.guardado {
                    g.terminar();
                }
                self.gestor.dormidos();
                e.dar(());
            }
            Pedido::Despertar(e) => {
                self.gestor.despertar();
                let mut cuenta = AlDespertar::default();
                let mut perdidos = Vec::new();
                for x in &mut self.puestos {
                    match x.dominio.reanudar() {
                        Ok(r) => {
                            cuenta.retomados += u32::from(r.retomado);
                            for t in r.notas {
                                eprintln!("thunderbolt: {}: al despertar: {}", x.nombre, t);
                            }
                        }
                        Err(f) => {
                            eprintln!("thunderbolt: {}: no volvió de dormir y se toma de nuevo: {}", x.nombre, f);
                            cuenta.fallidos += 1;
                            perdidos.push(x.id);
                        }
                    }
                }
                self.novedades();
                for id in perdidos {
                    self.soltar(id);
                    let c = self.gestor.soltado(id);
                    self.cambios(c.into_iter().collect());
                }
                e.dar(cuenta);
            }
            Pedido::Describir(e) => e.dar(self.describir()),
            Pedido::Orden(linea, responder) => {
                if self.por_estrenar.is_some() {
                    return self.retenidos.push(Pedido::Orden(linea, responder));
                }
                // Solo se espera por lo que escriba esta orden.
                if let Some(g) = &mut self.guardado {
                    g.despues(Box::new(|_| {}));
                }
                let r = self.orden(&linea);
                self.novedades();
                let texto = r.unwrap_or_else(|t| t);
                match &mut self.guardado {
                    Some(g) => g.despues(Box::new(move |fallo| match fallo {
                        None => responder.dar(&texto),
                        Some(t) => responder.fallar(Error::Hardware, &format!("{texto}\nno se guardó: {t}")),
                    })),
                    None => responder.dar(&texto),
                }
            }
            Pedido::Almacen(c) => self.lanzar_guardador(c),
            Pedido::Leido(t) => {
                if let Some(g) = self.por_estrenar.take()
                    && let Some(t) = t
                {
                    self.usar_guardado(&t, g);
                }
                // Lo retenido vuelve delante, en su orden.
                if let Some(c) = self.cola.tomar().as_mut() {
                    for p in core::mem::take(&mut self.retenidos).into_iter().rev() {
                        c.push_front(p);
                    }
                }
            }
        }
    }

    fn describir(&self) -> String {
        if self.puestos.is_empty() {
            return String::from("no hay ningún controlador Thunderbolt o USB4 en marcha");
        }
        let mut t = String::new();
        for p in &self.puestos {
            t.push_str(&format!("{}:\n{}", p.nombre, p.dominio.describir()));
        }
        t
    }

    fn orden(&mut self, linea: &str) -> Result<String, String> {
        const AYUDA: &str = "órdenes: aparatos | permitir ID [siempre|llave] | negar ID | olvidar ID | \
            politica automatica|todos|preguntar|llave|sin-pcie | \
            opcion cl|asimetrico|reparto|repetidores|despertar|red|rehacer si|no | nombre TEXTO | diario";
        let mut partes = linea.split_whitespace();
        let (que, a, b) = (partes.next().unwrap_or(""), partes.next(), partes.next());
        match (que, a) {
            ("aparatos", _) => Ok(self.listar()),
            ("permitir" | "negar" | "olvidar", Some(id)) => {
                let decision = match (que, b) {
                    ("negar", _) => Decision::Nunca,
                    ("olvidar", _) => Decision::Olvidar,
                    (_, None) => Decision::Esta,
                    (_, Some("siempre")) => Decision::Siempre,
                    (_, Some("llave")) => Decision::SiempreConLlave,
                    _ => return Err(String::from(AYUDA)),
                };
                self.resolver(id, decision)
            }
            ("politica", Some(cual)) => {
                self.opciones.politica = match cual {
                    "automatica" | "automática" => Autorizacion::Automatica,
                    "todos" => Autorizacion::AceptarTodos,
                    "preguntar" => Autorizacion::Preguntar,
                    "llave" => Autorizacion::SoloConLlave,
                    "sin-pcie" => Autorizacion::SinPcie,
                    _ => return Err(String::from(AYUDA)),
                };
                self.repartir_opciones();
                Ok(String::from("hecho"))
            }
            ("opcion" | "opción", Some(cual)) => {
                let si = b.and_then(si_no).ok_or(AYUDA)?;
                let o = &mut self.opciones;
                *match cual {
                    "cl" => &mut o.clx,
                    "asimetrico" => &mut o.asimetrico,
                    "reparto" => &mut o.reparto_dp,
                    "repetidores" => &mut o.retimers,
                    "despertar" => &mut o.despertar,
                    "red" => &mut o.red,
                    "rehacer" => &mut o.reiniciar,
                    _ => return Err(String::from(AYUDA)),
                } = si;
                self.repartir_opciones();
                Ok(String::from("hecho: vale para lo que se conecte desde ahora"))
            }
            ("nombre", Some(_)) => {
                self.nombre = String::from(linea.trim_start().trim_start_matches("nombre").trim());
                for p in &mut self.puestos {
                    p.dominio.renombrar(&self.nombre);
                }
                Ok(String::from("hecho"))
            }
            ("diario", _) => {
                let mut t = String::new();
                for n in &self.notas {
                    t.push_str(n);
                    t.push('\n');
                }
                for p in &mut self.puestos {
                    let nhi = p.dominio.diario_nhi();
                    for l in nhi.iter().chain(p.dominio.diario()) {
                        t.push_str(&format!("{}: {}\n", p.nombre, l));
                    }
                    t.push_str(&p.dominio.describir_nhi());
                    t.push('\n');
                }
                Ok(t)
            }
            _ => Err(String::from(AYUDA)),
        }
    }

    fn repartir_opciones(&mut self) {
        for p in &mut self.puestos {
            let aislado = p.dominio.opciones().aislado;
            p.dominio.cambiar_opciones(Opciones { aislado, ..self.opciones });
        }
    }

    fn listar(&self) -> String {
        let mut t = String::new();
        for p in &self.puestos {
            for a in p.dominio.aparatos() {
                t.push_str(&format!("{} {} {} en {}:{:x}: {:?}\n", texto_uuid(&a.uuid), a.marca, a.nombre, p.nombre, a.ruta, a.permiso));
            }
            for e in p.dominio.otros_equipos() {
                let uuid = e.uuid.map_or_else(|| String::from("sin identificar"), |u| texto_uuid(&u));
                t.push_str(&format!("{} otro equipo: {} {}\n", uuid, e.marca, e.nombre));
            }
        }
        for (uuid, f) in self.llavero.todas() {
            let que = if f.permitido { "permitido siempre" } else { "negado" };
            let llave = if f.llave.is_some() { ", con llave" } else { "" };
            t.push_str(&format!("{} guardado: {}{} ({})\n", texto_uuid(uuid), que, llave, f.nombre));
        }
        if t.is_empty() { String::from("no hay aparatos Thunderbolt o USB4") } else { t }
    }

    /// `id` es el identificador o como empieza, si no hay otro que empiece igual.
    fn resolver(&mut self, id: &str, decision: Decision) -> Result<String, String> {
        let id = id.to_lowercase();
        let mut hallados: Vec<([u8; 16], Option<usize>)> = Vec::new();
        for (n, p) in self.puestos.iter().enumerate() {
            hallados.extend(p.dominio.aparatos().iter().map(|a| (a.uuid, Some(n))));
        }
        for (uuid, _) in self.llavero.todas() {
            if !hallados.iter().any(|(u, _)| u == uuid) {
                hallados.push((*uuid, None));
            }
        }
        hallados.retain(|(u, _)| texto_uuid(u).starts_with(&id));
        let (uuid, donde) = match hallados[..] {
            [x] => x,
            [] => return Err(format!("no hay un aparato {}", id)),
            _ => return Err(format!("{} es como empiezan varios: hace falta más del identificador", id)),
        };
        // Lo que no está conectado se resuelve en cualquiera: el llavero es común.
        let p = self.puestos.get_mut(donde.unwrap_or(0)).ok_or("no hay ningún controlador Thunderbolt en marcha")?;
        p.dominio.resolver(&uuid, decision).map_err(|f| format!("no se pudo: {}", f))?;
        Ok(String::from("hecho"))
    }
}

/// El módulo cargado, como lo quiere el dominio.
struct Portado(controlador::cargador::Cargado<Thunderbolt>);

impl usb4::Portador for Portado {
    fn nhi(&mut self) -> &mut dyn controlador::familias::thunderbolt::ControladorThunderbolt {
        &mut **self.0
    }
}
