//! El hilo de un controlador: carga su módulo, es el único que lo llama y hace
//! los trabajos que le manda el servicio.
//!
//! Un trabajo se parte en órdenes según los límites de su unidad
//! (`Limites`), se encolan tantas como quepan y, cuando terminaron todas, el
//! servicio recibe un `Suceso::Hecho`. Mientras una orden está en curso, su
//! memoria (un búfer propio o la fijada del cliente) la guarda la `Operacion`.
//!
//! Lo que se sabe de cada unidad queda en `Compartido::estado`, que el servicio
//! lee sin esperar a este hilo.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use administrador::Cliente as Administrador;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, Almacenamiento, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Cruda, Datos, FalloOrden, IdUnidad, InfoUnidad, Orden, Que, Rango, Respuesta,
    Sentido, Terminada, TipoUnidad, Tramo, estado as en, sabe,
};
use controlador::pci::{Coherente, Dma, dma};
use controlador::{AparatoModulo, Avisos, Candidato, Causa, Fallo, Identidad};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, Error, Fijacion, Manija, Memoria, Puerto, eprintln, hilo};

use crate::concesion::Concesionario;
use crate::gpt;
use crate::ofrecidos::Ofrecidos;

/// Los módulos de controlador cargados en este proceso.
pub static MODULOS: Modulos = Modulos::nuevos();

const PILA_HILO: usize = 1 << 20;
/// Claves en el puerto del hilo.
const CLAVE_ENCARGO: u64 = 1;
const CLAVE_RETIRO: u64 = 2;
const BASE_AVISOS: u64 = 1 << 16;
/// Las de las funciones SDIO que ofrece el controlador.
const BASE_OFRECIDOS: u64 = 1 << 32;

/// Búfer para los datos que viajan en mensajes: cabe el mayor, y lo que se
/// redondee.
const BYTES_BUFER: usize = 64 * 1024;
const MAX_BUFERES: usize = 32;
const PAGINA: usize = 4096;

/// Lo que se le pide a un controlador.
pub enum Encargo {
    Trabajo(Trabajo),
    /// Quien pidió estos trabajos se fue: lo que falte de ellos no se hace, y lo
    /// que esté en curso se corta si el controlador sabe.
    Cancelar(Vec<u64>),
    /// Buscar unidades en un bus que no avisa.
    Buscar,
    Suspender,
    Reanudar,
    /// El aparato se fue: soltar el controlador, con ese motivo.
    Terminar(&'static str),
}

pub struct Trabajo {
    pub numero: u64,
    pub unidad: IdUnidad,
    pub que: Hacer,
    /// Puede cambiar la tabla de particiones: se relee antes de darlo por hecho.
    pub tabla: bool,
}

pub enum Hacer {
    Leer { lba: u64, largo: usize },
    Escribir { lba: u64, datos: Vec<u8>, fua: bool },
    Memoria { escribir: bool, lba: u64, largo: usize, fua: bool, fijada: Fijada },
    Vaciar,
    Descartar(Vec<Rango>),
    Ceros(Rango),
    /// `datos`: los que van al aparato, o el lugar para los que vienen.
    Cruda { orden: Cruda, datos: Vec<u8>, plazo_ms: u32 },
    /// La misma, con los datos en la memoria del cliente.
    CrudaMemoria { orden: Cruda, largo: usize, plazo_ms: u32, fijada: Fijada },
    /// Medio o salud: una orden sin datos.
    Suelta(Que),
    /// Nada más que releer la tabla de particiones (`Trabajo::tabla`).
    Nada,
    Ahorrar(Ahorro),
    Reiniciar,
}

/// Memoria de un cliente, fijada. La fijación se suelta antes que la memoria.
pub struct Fijada {
    pub fijacion: Fijacion,
    /// Una dirección de bus por página.
    pub direcciones: Vec<u64>,
    pub memoria: Memoria,
}

impl Fijada {
    /// Sus primeros `largo` bytes, con las páginas seguidas juntas.
    fn tramos(&self, largo: usize) -> Vec<Tramo> {
        let mut tramos: Vec<Tramo> = Vec::new();
        let mut resto = largo;
        for &bus in &self.direcciones {
            if resto == 0 {
                break;
            }
            let n = resto.min(PAGINA);
            match tramos.last_mut() {
                Some(t) if t.bus + t.largo as u64 == bus => t.largo += n,
                _ => tramos.push(Tramo { bus, largo: n }),
            }
            resto -= n;
        }
        tramos
    }
}

/// Lo que da un trabajo que salió bien.
#[derive(Default)]
pub struct Fruto {
    pub datos: Vec<u8>,
    pub respuesta: Respuesta,
}

pub enum Suceso {
    /// Cambió algo de `Compartido::estado`.
    Cambio,
    Hecho { numero: u64, resultado: Result<Fruto, FalloOrden> },
    Suspendido,
    Reanudado { retomado: bool, fallidos: u32 },
    /// El hilo terminó: no arrancó, el aparato se fue o no se pudo reanudar.
    Fin(String),
}

/// Por donde los hilos le hablan al servicio.
pub struct Central {
    pub puerto: Arc<Puerto>,
    pub clave: u64,
    pub sucesos: Mutex<Vec<(usize, Suceso)>>,
    /// Con quién se publica lo que ofrece un controlador.
    pub administrador: Option<Administrador>,
}

impl Central {
    fn avisar(&self, motor: usize, suceso: Suceso) {
        self.sucesos.tomar().push((motor, suceso));
        if let Err(e) = self.puerto.encolar_usuario(self.clave, [0; 4]) {
            eprintln!("disco: no se pudo avisar al servicio: {} ({:?})", e.nombre(), e);
        }
    }
}

/// Lo que se sabe de una unidad.
pub struct Unidad {
    pub id: IdUnidad,
    pub info: Arc<InfoUnidad>,
    pub tabla: Option<gpt::Tabla>,
    pub contadores: Contadores,
    pub registro: Vec<String>,
}

#[derive(Default)]
pub struct Estado {
    /// Ya arrancó: `unidades` está completo.
    pub listo: bool,
    pub descripcion: String,
    pub diario: Vec<String>,
    pub dma: Option<Dma>,
    pub unidades: Vec<Unidad>,
}

/// Lo que comparten el servicio y el hilo de un controlador.
pub struct Compartido {
    /// El nombre del aparato en el administrador, su ruta y su dirección (PCI, o
    /// la que tiene uno publicado).
    pub nombre: String,
    pub ruta: String,
    pub direccion: u32,
    puerto: Puerto,
    /// `None`: el hilo terminó y ya no toma ninguno.
    encargos: Mutex<Option<VecDeque<Encargo>>>,
    pub estado: Mutex<Estado>,
}

impl Compartido {
    /// `NoEncontrado` si el hilo ya terminó. Todo encargo tomado se contesta.
    pub fn encargar(&self, e: Encargo) -> Result<(), Error> {
        self.encargos.tomar().as_mut().ok_or(Error::NoEncontrado)?.push_back(e);
        self.puerto.encolar_usuario(CLAVE_ENCARGO, [0; 4])
    }

    fn siguiente(&self) -> Option<Encargo> {
        self.encargos.tomar().as_mut()?.pop_front()
    }

    /// El hilo terminó: contesta lo que quedó sin tomar.
    fn cerrar(&self, central: &Central, motor: usize, motivo: &str) {
        for e in self.encargos.tomar().take().unwrap_or_default() {
            central.avisar(motor, match e {
                Encargo::Trabajo(t) => sin_hacer(t.numero, motivo),
                Encargo::Buscar | Encargo::Terminar(_) | Encargo::Cancelar(_) => continue,
                Encargo::Suspender => Suceso::Suspendido,
                Encargo::Reanudar => Suceso::Reanudado { retomado: false, fallidos: 1 },
            });
        }
    }
}

fn sin_hacer(numero: u64, motivo: &str) -> Suceso {
    Suceso::Hecho { numero, resultado: Err(FalloOrden::nuevo(ClaseFallo::Ausente, motivo)) }
}

/// Lo que hace falta para poner en marcha un controlador.
pub struct Arranque {
    pub motor: usize,
    pub nombre: String,
    pub ruta: String,
    pub direccion: u32,
    pub origen: Origen,
}

/// De dónde sale el controlador.
pub enum Origen {
    /// Una función PCI: su módulo se carga en el hilo del controlador.
    Pci {
        candidato: Candidato,
        identidad: Identidad,
        aparato: Aparato,
        /// Quien le concede los puertos que no están en sus BAR, si los necesita.
        concesion: Option<Arc<Concesionario>>,
    },
    /// Uno que ya arrancó el gestor, con el puerto al que llegan sus avisos.
    Listo {
        controlador: Cargado<Almacenamiento>,
        puerto: Puerto,
        /// El sistema duerme: se usa cuando despierte.
        dormido: bool,
    },
}

/// Los avisos de un controlador que va a tener su hilo sobre `puerto`.
pub fn avisos_en(puerto: &Puerto) -> Result<Avisos, Fallo> {
    Avisos::nuevos(puerto, BASE_AVISOS)
}

/// Crea el hilo de un controlador. Lo que pase después llega por `central`.
pub fn lanzar(central: Arc<Central>, catalogo: Arc<Catalogo>, a: Arranque) -> Result<Arc<Compartido>, Error> {
    let puerto = match &a.origen {
        Origen::Pci { .. } => Puerto::crear()?,
        Origen::Listo { puerto, .. } => Puerto::desde_manija(puerto.duplicar_igual()?),
    };
    let compartido = Arc::new(Compartido {
        nombre: a.nombre.clone(),
        ruta: a.ruta.clone(),
        direccion: a.direccion,
        puerto,
        encargos: Mutex::new(Some(VecDeque::new())),
        estado: Mutex::new(Estado::default()),
    });
    let suyo = Arc::clone(&compartido);
    let cuerpo = move || {
        let motor = a.motor;
        let motivo = correr(&central, catalogo, &suyo, a);
        *suyo.estado.tomar() = Estado::default();
        suyo.cerrar(&central, motor, &motivo);
        central.avisar(motor, Suceso::Fin(motivo));
        0
    };
    hilo::crear(&format!("disco {}", compartido.nombre), PILA_HILO, Box::new(cuerpo))?.desprender();
    Ok(compartido)
}

/// Todo lo del hilo; vuelve cuando el controlador ya no sirve, con el motivo.
fn correr(central: &Arc<Central>, catalogo: Arc<Catalogo>, compartido: &Arc<Compartido>, a: Arranque) -> String {
    let Arranque { motor, nombre, origen, .. } = a;
    let (candidato, identidad, aparato, concesion) = match origen {
        Origen::Pci { candidato, identidad, aparato, concesion } => (candidato, identidad, aparato, concesion),
        Origen::Listo { controlador, dormido, .. } => return poner_en_marcha(central, compartido, motor, controlador, None, dormido),
    };
    let vigia = match aparato.duplicar_igual() {
        Ok(v) => v,
        Err(e) => return format!("ManijaDuplicar del aparato: {} ({:?})", e.nombre(), e),
    };
    if let Err(e) = compartido.puerto.observar(&vigia, CLAVE_RETIRO, senales::RETIRADO, modo_espera::NIVEL) {
        eprintln!("disco: {}: no se podrá ver si se retira el aparato: {} ({:?})", nombre, e.nombre(), e);
    }
    let avisos = match avisos_en(&compartido.puerto) {
        Ok(v) => v,
        Err(f) => return format!("{}", f),
    };
    let aparato = match concesion {
        Some(c) => c.unir(aparato),
        None => AparatoModulo::Pci(aparato),
    };
    let pedido = Pedido { nombre, candidato, identidad, aparato, avisos };
    let c = match arrancar::<Almacenamiento>(catalogo, &MODULOS, pedido) {
        Ok(c) => c,
        Err(f) => return format!("no arrancó: {}", f),
    };
    poner_en_marcha(central, compartido, motor, c, Some(vigia), false)
}

/// Trabaja con un controlador que ya arrancó, hasta que deje de servir.
fn poner_en_marcha(
    central: &Arc<Central>,
    compartido: &Arc<Compartido>,
    motor: usize,
    c: Cargado<Almacenamiento>,
    vigia: Option<Manija>,
    dormido: bool,
) -> String {
    let dma = c.dma();
    {
        let mut e = compartido.estado.tomar();
        e.dma = dma.clone();
        e.descripcion = c.describir();
        e.diario = c.diario();
    }
    let motor = Motor {
        c,
        dma,
        motor,
        central: Arc::clone(central),
        compartido: Arc::clone(compartido),
        unidades: Vec::new(),
        esperan: VecDeque::new(),
        operaciones: Vec::new(),
        vivas: Vec::new(),
        siguiente: 1,
        interna: None,
        tablas: Vec::new(),
        esperan_tabla: Vec::new(),
        bufers: Vec::new(),
        creados: 0,
        propio: None,
        sueno: if dormido { Sueno::Dormido } else { Sueno::Despierto },
        ofrecidos: None,
        revisar_en: Instante::ahora(),
        cambio: true,
        fin: None,
        _vigia: vigia,
    };
    motor.trabajar()
}

/// Una orden en el controlador.
struct Viva {
    id: u64,
    unidad: IdUnidad,
    /// De qué operación es (0: de este hilo) y desde qué byte de sus datos.
    operacion: u64,
    desde: usize,
}

/// Una orden por encolar.
struct PorMandar {
    que: Que,
    datos: Datos,
    desde: usize,
    plazo_ms: u32,
}

/// Un trabajo en marcha.
struct Operacion {
    numero: u64,
    unidad: IdUnidad,
    nombre: &'static str,
    ordenes: VecDeque<PorMandar>,
    vivas: usize,
    fallo: Option<FalloOrden>,
    respuesta: Respuesta,
    /// Vaciar al final, porque la unidad no sabe forzar al medio.
    vaciar: bool,
    /// Lo que conteste el aparato va a quien pidió, también si es un fallo.
    cruda: bool,
    /// Ya no la espera nadie: que falle no es noticia.
    dejada: bool,
    /// Releer la tabla antes de darlo por hecho.
    tabla: bool,
    /// Bytes que se le devuelven a quien pidió: están en `bufer`, o en `bytes`
    /// si el controlador no hace DMA.
    devolver: usize,
    bytes: Vec<u8>,
    bufer: Option<Coherente>,
    _fijada: Option<Fijada>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sueno {
    Despierto,
    /// Se pidió dormir: se termina lo que hay y no se toma nada nuevo.
    Pedido,
    Dormido,
    /// Dormido, pero hubo que despertarlo para un trabajo.
    Prestado,
}

struct Motor {
    // Va primero: se suelta antes que la memoria que usa.
    c: Cargado<Almacenamiento>,
    dma: Option<Dma>,
    motor: usize,
    central: Arc<Central>,
    compartido: Arc<Compartido>,
    unidades: Vec<(IdUnidad, Arc<InfoUnidad>)>,
    esperan: VecDeque<Trabajo>,
    operaciones: Vec<Operacion>,
    vivas: Vec<Viva>,
    siguiente: u64,
    /// La orden de este hilo que terminó (`hacer_ya`).
    interna: Option<Terminada>,
    /// Unidades cuya tabla hay que leer, y los trabajos que esperan por eso.
    tablas: Vec<IdUnidad>,
    esperan_tabla: Vec<Operacion>,
    bufers: Vec<Coherente>,
    creados: usize,
    /// El búfer de las lecturas de este hilo.
    propio: Option<Coherente>,
    sueno: Sueno,
    revisar_en: Instante,
    /// Cambió algo que el servicio tiene que ver.
    cambio: bool,
    fin: Option<String>,
    /// Lo que cuelga del controlador, si ofreció algo.
    ofrecidos: Option<Ofrecidos>,
    _vigia: Option<Manija>,
}

fn ausente() -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")
}

/// Reparte `tramos` en órdenes desde `lba` que cumplan los límites de la unidad.
fn partir(info: &InfoUnidad, mut lba: u64, tramos: &[Tramo]) -> Result<Vec<(u64, u32, Vec<Tramo>)>, FalloOrden> {
    let l = &info.limites;
    let sector = info.tamano_sector.max(1) as usize;
    let maximo = (l.sectores.max(1) as usize).saturating_mul(sector);
    let alineacion = l.alineacion.max(1) as usize;
    let por_tramo = (l.bytes_tramo as usize / alineacion * alineacion).max(alineacion);
    let huecos = u64::from(l.sin_huecos);
    let mut cola: VecDeque<Tramo> = dma::partir(tramos, por_tramo, l.frontera).into();
    let mut salida = Vec::new();
    let (mut actual, mut bytes) = (Vec::<Tramo>::new(), 0usize);
    loop {
        let sigue = cola.front().copied();
        let cierra = match (sigue, actual.last()) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(t), Some(u)) => {
                let hueco = huecos != 0 && (t.bus % huecos != 0 || u.bus.wrapping_add(u.largo as u64) % huecos != 0);
                hueco || bytes >= maximo || actual.len() >= l.tramos.max(1) as usize
            }
        };
        if !cierra && let Some(t) = cola.pop_front() {
            let n = t.largo.min(maximo - bytes);
            actual.push(Tramo { bus: t.bus, largo: n });
            bytes += n;
            if n < t.largo {
                cola.push_front(Tramo { bus: t.bus + n as u64, largo: t.largo - n });
            }
            continue;
        }
        if actual.is_empty() {
            return Ok(salida);
        }
        // Una orden lleva sectores enteros: lo que sobra pasa a la siguiente.
        let mut sobra = bytes % sector;
        while sobra != 0 {
            let Some(u) = actual.pop() else { break };
            let n = u.largo.min(sobra);
            cola.push_front(Tramo { bus: u.bus + (u.largo - n) as u64, largo: n });
            if n < u.largo {
                actual.push(Tramo { bus: u.bus, largo: u.largo - n });
            }
            bytes -= n;
            sobra -= n;
        }
        if bytes == 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la memoria está tan repartida que no cabe un sector en una orden"));
        }
        let sectores = (bytes / sector) as u32;
        salida.push((lba, sectores, core::mem::take(&mut actual)));
        lba = lba.saturating_add(u64::from(sectores));
        bytes = 0;
    }
}

fn leer_o_escribir(escribir: bool, lba: u64, sectores: u32, fua: bool) -> Que {
    if escribir { Que::Escribir { lba, sectores, fua } } else { Que::Leer { lba, sectores } }
}

impl Motor {
    /// El bucle del hilo. Vuelve con el motivo por el que terminó.
    fn trabajar(mut self) -> String {
        if self.sueno != Sueno::Dormido {
            self.recoger();
            self.leer_tablas();
        }
        self.compartido.estado.tomar().listo = true;
        loop {
            self.tomar_encargos();
            if self.sueno != Sueno::Dormido {
                self.leer_tablas();
            }
            self.empezar();
            // Mientras algo avance, sin esperar.
            while self.mandar() | self.recoger() {
                self.leer_tablas();
                self.empezar();
            }
            self.dormir_si_toca();
            if self.c.ausente() && self.fin.is_none() {
                self.fin = Some(String::from("el aparato dejó de responder"));
            }
            if let Some(motivo) = self.fin.take() {
                return self.acabar(motivo);
            }
            self.publicar();
            self.esperar();
        }
    }

    /// Suelta el controlador, y recién después la memoria que él podía tocar.
    fn acabar(self, motivo: String) -> String {
        let Motor { c, operaciones, esperan, esperan_tabla, central, motor, vivas, bufers, propio, sueno, ofrecidos, compartido, .. } = self;
        if let Some(o) = ofrecidos {
            o.quitar(central.administrador.as_ref(), &compartido.puerto);
        }
        drop(c);
        if sueno == Sueno::Pedido {
            central.avisar(motor, Suceso::Suspendido);
        }
        drop((vivas, bufers, propio));
        let mut numeros: Vec<u64> = operaciones.iter().chain(&esperan_tabla).map(|o| o.numero).collect();
        numeros.extend(esperan.iter().map(|t| t.numero));
        drop((operaciones, esperan_tabla, esperan));
        for numero in numeros {
            central.avisar(motor, sin_hacer(numero, &motivo));
        }
        motivo
    }

    fn info(&self, unidad: IdUnidad) -> Option<&Arc<InfoUnidad>> {
        self.unidades.iter().find(|u| u.0 == unidad).map(|u| &u.1)
    }

    fn responder(&self, numero: u64, resultado: Result<Fruto, FalloOrden>) {
        self.central.avisar(self.motor, Suceso::Hecho { numero, resultado });
    }

    // --- Encargos --------------------------------------------------------------------------

    fn tomar_encargos(&mut self) {
        // Con el sueño pedido, lo que llegó después espera su turno en la cola.
        while self.sueno != Sueno::Pedido {
            let Some(e) = self.compartido.siguiente() else { return };
            match e {
                Encargo::Trabajo(t) => self.esperan.push_back(t),
                Encargo::Cancelar(numeros) => self.cancelar(&numeros),
                Encargo::Suspender => self.sueno = Sueno::Pedido,
                Encargo::Reanudar => self.reanudar(),
                Encargo::Terminar(motivo) => {
                    self.fin = Some(String::from(motivo));
                    return;
                }
                // Dormido no se lo toca, y al reanudar mira todo de nuevo.
                Encargo::Buscar if self.sueno == Sueno::Dormido => {}
                Encargo::Buscar => {
                    if let Err(f) = self.c.buscar()
                        && f.causa != Causa::NoSoportado
                    {
                        eprintln!("disco: {}: no se pudo buscar unidades: {}", self.compartido.nombre, f);
                    }
                }
            }
        }
    }

    /// Las órdenes que ya están en el controlador se esperan igual: hasta que
    /// terminen, el aparato puede tocar su memoria. Solo se cortan las de un medio
    /// que se quita, que pueden tardar minutos: las de un disco terminan enseguida, y
    /// cortarlas puede costar un reinicio de la unidad.
    fn cancelar(&mut self, numeros: &[u64]) {
        self.esperan.retain(|t| !numeros.contains(&t.numero));
        for o in self.operaciones.iter_mut().filter(|o| numeros.contains(&o.numero)) {
            o.dejada = true;
            o.ordenes.clear();
            o.fallo.get_or_insert_with(|| FalloOrden::nuevo(ClaseFallo::Cancelada, "quien la pidió ya se fue"));
        }
        let lentas = |u: IdUnidad| self.info(u).is_some_and(|i| matches!(i.tipo, TipoUnidad::Optica | TipoUnidad::Cinta));
        for id in self.vivas.iter().filter(|v| numeros.contains(&v.operacion) && lentas(v.unidad)).map(|v| v.id).collect::<Vec<_>>() {
            if let Err(f) = self.c.cancelar(id)
                && f.causa != Causa::NoSoportado
            {
                eprintln!("disco: {}: no se pudo cancelar una orden: {}", self.compartido.nombre, f);
            }
        }
    }

    fn dormir_si_toca(&mut self) {
        let quieto = self.operaciones.is_empty() && self.esperan.is_empty() && self.tablas.is_empty();
        if !quieto || !matches!(self.sueno, Sueno::Pedido | Sueno::Prestado) {
            return;
        }
        let pedido = self.sueno == Sueno::Pedido;
        if let Some(o) = &self.ofrecidos {
            let sin_decir = o.dormir();
            if sin_decir != 0 {
                eprintln!("disco: {}: se durmió sin que {} de sus funciones SDIO dijeran que están quietas", self.compartido.nombre, sin_decir);
            }
        }
        self.c.suspender();
        self.sueno = Sueno::Dormido;
        self.recoger();
        self.cambio = true;
        if pedido {
            self.central.avisar(self.motor, Suceso::Suspendido);
            // Pudo llegar algo mientras no se tomaba nada.
            let _ = self.compartido.puerto.encolar_usuario(CLAVE_ENCARGO, [0; 4]);
        }
    }

    fn caidas(&self) -> usize {
        self.unidades.iter().filter(|u| u.1.esta(en::CAIDA)).count()
    }

    fn reanudar(&mut self) {
        let antes = self.caidas();
        self.sueno = Sueno::Despierto;
        let r = self.c.reanudar();
        self.recoger();
        if let Some(o) = &self.ofrecidos {
            o.despertar();
        }
        self.cambio = true;
        let nombre = &self.compartido.nombre;
        let (retomado, fallidos) = match r {
            Ok(r) => {
                if r.retomado {
                    eprintln!("disco: {}: reanudado: volvió a tomar el controlador: {}", nombre, r.notas.join("; "));
                }
                (r.retomado, self.caidas().saturating_sub(antes) as u32)
            }
            Err(f) => {
                self.fin = Some(format!("no se pudo reanudar el controlador: {}", f));
                (false, 1)
            }
        };
        self.central.avisar(self.motor, Suceso::Reanudado { retomado, fallidos });
    }

    // --- De trabajo a órdenes ----------------------------------------------------------------

    /// Un búfer para mensajes; `None` si están todos en uso.
    fn tomar_bufer(&mut self) -> Result<Option<Coherente>, Fallo> {
        if let Some(b) = self.bufers.pop() {
            return Ok(Some(b));
        }
        let Some(dma) = self.dma.as_ref().filter(|_| self.creados < MAX_BUFERES) else { return Ok(None) };
        match dma.coherente(BYTES_BUFER) {
            Ok(b) => {
                self.creados += 1;
                Ok(Some(b))
            }
            Err(f) if self.creados == 0 => Err(f),
            Err(_) => Ok(None),
        }
    }

    /// Convierte en operaciones los trabajos que esperan, en su orden, mientras
    /// haya con qué.
    fn empezar(&mut self) {
        while let Some(t) = self.esperan.pop_front() {
            if self.sueno == Sueno::Dormido && !self.c.atiende_suspendido() {
                self.sueno = Sueno::Prestado;
                if let Err(f) = self.c.reanudar() {
                    self.fin = Some(format!("no se pudo despertar el controlador para un trabajo: {}", f));
                    self.esperan.push_front(t);
                    return;
                }
            }
            let numero = t.numero;
            let Some(info) = self.info(t.unidad).cloned() else {
                self.responder(numero, Err(ausente()));
                continue;
            };
            let mueve = match &t.que {
                Hacer::Leer { .. } | Hacer::Escribir { .. } => true,
                Hacer::Cruda { datos, .. } => !datos.is_empty(),
                _ => false,
            };
            let mut bufer = None;
            if mueve && self.dma.is_some() {
                match self.tomar_bufer() {
                    Ok(Some(b)) => bufer = Some(b),
                    Ok(None) => {
                        self.esperan.push_front(t);
                        return;
                    }
                    Err(f) => {
                        self.responder(numero, Err(f.into()));
                        continue;
                    }
                }
            }
            let tenia = usize::from(bufer.is_some());
            match self.armar(t, &info, bufer) {
                Ok(Some(o)) => self.operaciones.push(o),
                Ok(None) => {}
                Err(f) => {
                    // Su búfer se soltó con la operación.
                    self.creados -= tenia;
                    self.responder(numero, Err(f));
                }
            }
        }
    }

    /// `None`: ya se contestó.
    fn armar(&mut self, t: Trabajo, info: &InfoUnidad, bufer: Option<Coherente>) -> Result<Option<Operacion>, FalloOrden> {
        let mut o = Operacion {
            numero: t.numero,
            unidad: t.unidad,
            nombre: "",
            ordenes: VecDeque::new(),
            vivas: 0,
            fallo: None,
            respuesta: Respuesta::Nada,
            vaciar: false,
            cruda: false,
            dejada: false,
            tabla: t.tabla,
            devolver: 0,
            bytes: Vec::new(),
            bufer,
            _fijada: None,
        };
        let mut plazo_ms = 0;
        let suelta = |que: Que| PorMandar { que, datos: Datos::Ninguno, desde: 0, plazo_ms: 0 };
        // Los datos de una orden cruda se redondean a lo que pide la unidad: el
        // largo que vale es el que lleva adentro.
        let alineado = |n: usize| n.next_multiple_of(info.limites.alineacion.max(1) as usize);
        match t.que {
            Hacer::Leer { lba, largo } => {
                o.nombre = "leer";
                o.devolver = largo;
                self.repartir(&mut o, info, false, lba, largo, false, &[])?;
            }
            Hacer::Escribir { lba, datos, fua } => {
                o.nombre = "escribir";
                self.repartir(&mut o, info, true, lba, datos.len(), fua, &datos)?;
            }
            Hacer::Memoria { escribir, lba, largo, fua, fijada } => {
                o.nombre = if escribir { "escribir desde memoria" } else { "leer a memoria" };
                let tramos = fijada.tramos(largo);
                o._fijada = Some(fijada);
                self.por_tramos(&mut o, info, escribir, lba, fua, &tramos)?;
            }
            Hacer::Vaciar => {
                o.nombre = "vaciar la caché";
                if info.sabe(sabe::VACIAR) {
                    o.ordenes.push_back(suelta(Que::Vaciar));
                }
            }
            Hacer::Descartar(rangos) => {
                o.nombre = "descartar";
                let d = &info.descarte;
                if !info.sabe(sabe::DESCARTAR) || d.rangos == 0 || d.sectores == 0 {
                    return Err(FalloOrden::no_soportado("descartar"));
                }
                let partidos: Vec<Rango> = rangos.iter().flat_map(|r| trozos(*r, d.sectores)).collect();
                o.ordenes.extend(partidos.chunks(d.rangos as usize).map(|c| suelta(Que::Descartar(c.to_vec()))));
            }
            Hacer::Ceros(rango) => {
                o.nombre = "escribir ceros";
                if !info.sabe(sabe::CEROS) || info.descarte.ceros == 0 {
                    return Err(FalloOrden::no_soportado("escribir ceros sin mandarlos"));
                }
                let partes = trozos(rango, info.descarte.ceros);
                o.ordenes.extend(partes.map(|r| suelta(Que::Ceros { lba: r.lba, sectores: r.sectores as u32, liberar: false })));
            }
            Hacer::Cruda { orden, datos, plazo_ms: pedido } => {
                o.nombre = "orden cruda";
                o.cruda = true;
                plazo_ms = pedido;
                let largo = alineado(datos.len());
                let sentido = orden.sentido();
                if sentido == Sentido::DelAparato {
                    o.devolver = datos.len();
                }
                let datos = match &o.bufer {
                    None if datos.is_empty() => Datos::Ninguno,
                    None => Datos::Bytes(datos),
                    Some(_) if largo > BYTES_BUFER => return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes en una orden cruda", largo))),
                    Some(b) => {
                        b.poner_cero(0, largo);
                        if sentido == Sentido::AlAparato {
                            b.copiar_a(0, &datos);
                        }
                        Datos::Dma(dma::partir(&[Tramo { bus: b.bus(), largo }], info.limites.bytes_tramo as usize, info.limites.frontera))
                    }
                };
                o.ordenes.push_back(PorMandar { que: Que::Cruda(orden), datos, desde: 0, plazo_ms: 0 });
            }
            Hacer::CrudaMemoria { orden, largo, plazo_ms: pedido, fijada } => {
                o.nombre = "orden cruda";
                o.cruda = true;
                plazo_ms = pedido;
                // Lo que se redondea sigue en la última página fijada.
                let tramos = dma::partir(&fijada.tramos(alineado(largo)), info.limites.bytes_tramo as usize, info.limites.frontera);
                if tramos.len() > info.limites.tramos as usize {
                    let texto = format!("{} bytes en {} tramos; el controlador admite {}", largo, tramos.len(), info.limites.tramos);
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, texto));
                }
                o._fijada = Some(fijada);
                o.ordenes.push_back(PorMandar { que: Que::Cruda(orden), datos: Datos::Dma(tramos), desde: 0, plazo_ms: 0 });
            }
            Hacer::Suelta(que) => {
                o.nombre = que.nombre();
                o.ordenes.push_back(suelta(que));
            }
            Hacer::Nada => {}
            Hacer::Ahorrar(cuanto) => {
                self.c.ahorrar(t.unidad, cuanto).map_err(FalloOrden::from)?;
                self.responder(t.numero, Ok(Fruto::default()));
                return Ok(None);
            }
            Hacer::Reiniciar => {
                self.c.reiniciar_unidad(t.unidad).map_err(FalloOrden::from)?;
                self.responder(t.numero, Ok(Fruto::default()));
                return Ok(None);
            }
        }
        for p in &mut o.ordenes {
            p.plazo_ms = plazo_ms;
        }
        Ok(Some(o))
    }

    /// Una lectura o escritura con los datos de un mensaje.
    #[allow(clippy::too_many_arguments)]
    fn repartir(&self, o: &mut Operacion, info: &InfoUnidad, escribir: bool, lba: u64, largo: usize, fua: bool, datos: &[u8]) -> Result<(), FalloOrden> {
        if let Some(b) = &o.bufer {
            if largo > BYTES_BUFER {
                return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes en un mensaje", largo)));
            }
            if escribir {
                b.copiar_a(0, datos);
            }
            let tramos = [Tramo { bus: b.bus(), largo }];
            return self.por_tramos(o, info, escribir, lba, fua, &tramos);
        }
        let fua = self.forzar(o, info, escribir, fua);
        let sector = info.tamano_sector.max(1) as usize;
        let maximo = (info.limites.sectores.max(1) as usize).saturating_mul(sector);
        if !escribir {
            o.bytes = alloc::vec![0; largo];
        }
        let mut desde = 0;
        while desde < largo {
            let n = (largo - desde).min(maximo);
            let bytes = if escribir { datos[desde..desde + n].to_vec() } else { alloc::vec![0; n] };
            let que = leer_o_escribir(escribir, lba + (desde / sector) as u64, (n / sector) as u32, fua);
            o.ordenes.push_back(PorMandar { que, datos: Datos::Bytes(bytes), desde, plazo_ms: 0 });
            desde += n;
        }
        Ok(())
    }

    fn por_tramos(&self, o: &mut Operacion, info: &InfoUnidad, escribir: bool, lba: u64, fua: bool, tramos: &[Tramo]) -> Result<(), FalloOrden> {
        let fua = self.forzar(o, info, escribir, fua);
        for (lba, sectores, tramos) in partir(info, lba, tramos)? {
            let que = leer_o_escribir(escribir, lba, sectores, fua);
            o.ordenes.push_back(PorMandar { que, datos: Datos::Dma(tramos), desde: 0, plazo_ms: 0 });
        }
        Ok(())
    }

    /// Si las órdenes van con FUA; si la unidad no sabe, se vacía al final.
    fn forzar(&self, o: &mut Operacion, info: &InfoUnidad, escribir: bool, fua: bool) -> bool {
        let sabe_forzar = info.sabe(sabe::FUA);
        o.vaciar = escribir && fua && !sabe_forzar && info.sabe(sabe::VACIAR);
        escribir && fua && sabe_forzar
    }

    // --- Órdenes -----------------------------------------------------------------------------

    fn numero_orden(&mut self) -> u64 {
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        id
    }

    /// Encola lo que quepa, repartido entre las operaciones. `true` si mandó algo.
    fn mandar(&mut self) -> bool {
        let mut algo = false;
        let mut lleno = false;
        while !lleno {
            let mut avance = false;
            for i in 0..self.operaciones.len() {
                let unidad = self.operaciones[i].unidad;
                let caben = self.info(unidad).map_or(1, |u| u.limites.profundidad.max(1)) as usize;
                if self.operaciones[i].ordenes.is_empty() || self.vivas.iter().filter(|v| v.unidad == unidad).count() >= caben {
                    continue;
                }
                let id = self.numero_orden();
                let o = &mut self.operaciones[i];
                let Some(p) = o.ordenes.pop_front() else { continue };
                let (desde, plazo_ms) = (p.desde, p.plazo_ms);
                match self.c.encolar(Orden { id, unidad, que: p.que, datos: p.datos, plazo_ms }) {
                    Ok(()) => {
                        o.vivas += 1;
                        self.vivas.push(Viva { id, unidad, operacion: o.numero, desde });
                        avance = true;
                    }
                    Err(vuelve) => {
                        o.ordenes.push_front(PorMandar { que: vuelve.que, datos: vuelve.datos, desde, plazo_ms });
                        lleno = true;
                        break;
                    }
                }
            }
            algo |= avance;
            if !avance {
                break;
            }
        }
        if algo {
            self.c.empujar();
        }
        algo
    }

    /// Recoge lo que pasó en el controlador. `true` si hubo algo.
    fn recoger(&mut self) -> bool {
        let n = self.c.novedades();
        let mut algo = !n.vacias();
        for t in n.terminadas {
            self.termino(t);
        }
        for c in n.cambios {
            self.cambio = true;
            match c {
                CambioUnidad::Nueva { id, info } => self.poner_unidad(id, *info),
                CambioUnidad::Cambio { id, info } => self.poner_unidad(id, *info),
                CambioUnidad::Retirada { id, motivo } => {
                    eprintln!("disco: {}: se fue una unidad: {}", self.compartido.nombre, motivo);
                    self.unidades.retain(|u| u.0 != id);
                    self.compartido.estado.tomar().unidades.retain(|u| u.id != id);
                    for o in self.operaciones.iter_mut().filter(|o| o.unidad == id) {
                        o.ordenes.clear();
                        o.fallo.get_or_insert_with(ausente);
                    }
                }
            }
        }
        for cambio in n.ofrecidos {
            let compartido = &self.compartido;
            let ofrecidos = self.ofrecidos.get_or_insert_with(|| {
                // Sus clientes pueden soltar una función después que el controlador.
                self.c.conservar_modulo();
                Ofrecidos::nuevos(BASE_OFRECIDOS, &compartido.ruta, compartido.direccion)
            });
            if let Err(f) = ofrecidos.cambio(cambio, self.central.administrador.as_ref(), &compartido.puerto) {
                eprintln!("disco: {}: {}", compartido.nombre, f);
            }
        }
        let mut i = 0;
        while i < self.operaciones.len() {
            let o = &mut self.operaciones[i];
            if o.vivas != 0 || !o.ordenes.is_empty() {
                i += 1;
                continue;
            }
            algo = true;
            if o.fallo.is_none() && core::mem::take(&mut o.vaciar) {
                o.ordenes.push_back(PorMandar { que: Que::Vaciar, datos: Datos::Ninguno, desde: 0, plazo_ms: 0 });
                i += 1;
                continue;
            }
            let o = self.operaciones.remove(i);
            // También si falló: pudo alcanzar a cambiarla.
            if o.tabla && self.info(o.unidad).is_some() {
                if !self.tablas.contains(&o.unidad) {
                    self.tablas.push(o.unidad);
                }
                self.esperan_tabla.push(o);
            } else {
                self.terminar(o);
            }
        }
        algo
    }

    fn termino(&mut self, t: Terminada) {
        let Some(k) = self.vivas.iter().position(|v| v.id == t.id) else { return };
        let v = self.vivas.swap_remove(k);
        if v.operacion == 0 {
            self.interna = Some(t);
            return;
        }
        let Some(o) = self.operaciones.iter_mut().find(|o| o.numero == v.operacion) else { return };
        o.vivas = o.vivas.saturating_sub(1);
        match t.resultado {
            Ok(r) => {
                if let Datos::Bytes(b) = t.datos
                    && o.devolver != 0
                {
                    if o.bytes.is_empty() {
                        o.bytes = b;
                    } else if let Some(d) = o.bytes.get_mut(v.desde..v.desde.saturating_add(b.len())) {
                        d.copy_from_slice(&b);
                    }
                }
                if !matches!(r, Respuesta::Nada | Respuesta::Movidos(_)) {
                    o.respuesta = r;
                }
            }
            Err(f) => {
                // Una lectura de cinta que da con una marca trae datos.
                if let Datos::Bytes(b) = t.datos
                    && o.cruda
                    && o.devolver != 0
                {
                    o.bytes = b;
                }
                // Lo que falta no se manda; lo que está en curso se espera.
                o.ordenes.clear();
                o.fallo.get_or_insert(f);
            }
        }
    }

    /// Contesta un trabajo y devuelve lo que usaba.
    fn terminar(&mut self, mut o: Operacion) {
        // Lo que contestó el aparato a una orden cruda lo interpreta quien la pidió.
        if o.cruda
            && let Some(respuesta) = o.fallo.as_mut().and_then(|f| f.respuesta.take())
        {
            o.fallo = None;
            o.respuesta = Respuesta::Cruda { respuesta, movidos: 0 };
        }
        let resultado = match o.fallo.take() {
            Some(f) => {
                // Completo en pantalla lo que es una falla y no una respuesta.
                if !o.dejada && !matches!(f.clase, ClaseFallo::NoSoportado | ClaseFallo::SinMedio | ClaseFallo::Argumento | ClaseFallo::Secuencial) {
                    eprintln!("disco: {}: unidad {}: {}: {}", self.compartido.nombre, o.unidad, o.nombre, f);
                }
                Err(f)
            }
            None => {
                let mut datos = core::mem::take(&mut o.bytes);
                if let Some(b) = &o.bufer
                    && o.devolver != 0
                {
                    datos = alloc::vec![0; o.devolver];
                    b.copiar_de(0, &mut datos);
                }
                datos.truncate(o.devolver);
                Ok(Fruto { datos, respuesta: core::mem::take(&mut o.respuesta) })
            }
        };
        if let Some(b) = o.bufer.take() {
            self.bufers.push(b);
        }
        let numero = o.numero;
        // La fijación se suelta antes de contestar: la memoria ya es del cliente.
        drop(o);
        self.publicar_cuentas();
        self.responder(numero, resultado);
    }

    // --- Unidades y tablas ---------------------------------------------------------------------

    fn poner_unidad(&mut self, id: IdUnidad, info: InfoUnidad) {
        let info = Arc::new(info);
        let antes = self.info(id).cloned();
        match self.unidades.iter_mut().find(|u| u.0 == id) {
            Some(u) => u.1 = Arc::clone(&info),
            None => self.unidades.push((id, Arc::clone(&info))),
        }
        let medio = |i: &InfoUnidad| (i.sectores, i.tamano_sector, i.notas.clone());
        let otro_medio = antes.is_none_or(|a| medio(&a) != medio(&info));
        {
            let mut e = self.compartido.estado.tomar();
            match e.unidades.iter_mut().find(|u| u.id == id) {
                Some(u) => {
                    u.info = Arc::clone(&info);
                    if otro_medio {
                        u.tabla = None;
                    }
                }
                None => e.unidades.push(Unidad { id, info: Arc::clone(&info), tabla: None, contadores: Contadores::default(), registro: Vec::new() }),
            }
        }
        let se_lee = info.tipo == TipoUnidad::Disco && info.sectores != 0 && !info.esta(en::BLOQUEADA);
        if otro_medio && se_lee && !self.tablas.contains(&id) {
            self.tablas.push(id);
        }
    }

    /// Lee las tablas de particiones pendientes y contesta a quienes esperaban.
    fn leer_tablas(&mut self) {
        while self.fin.is_none() && let Some(id) = self.tablas.pop() {
            if let Some(info) = self.info(id).cloned() {
                let leida = gpt::leer_tabla(info.tamano_sector, info.sectores, &mut |lba, n| self.leer_ya(id, &info, lba, n));
                let tabla = leida
                    .inspect_err(|f| eprintln!("disco: {}: unidad {}: no se pudo leer la tabla de particiones: {}", self.compartido.nombre, id, f))
                    .ok();
                if let Some(u) = self.compartido.estado.tomar().unidades.iter_mut().find(|u| u.id == id) {
                    u.tabla = tabla;
                }
                self.cambio = true;
            }
            let (listas, siguen) = core::mem::take(&mut self.esperan_tabla).into_iter().partition(|o: &Operacion| o.unidad == id);
            self.esperan_tabla = siguen;
            for o in listas {
                self.terminar(o);
            }
        }
    }

    /// Lee sectores en este hilo, esperándolos.
    fn leer_ya(&mut self, unidad: IdUnidad, info: &InfoUnidad, lba: u64, sectores: u32) -> Result<Vec<u8>, FalloOrden> {
        let sector = info.tamano_sector.max(1) as usize;
        let largo = (sectores as usize).saturating_mul(sector);
        let mut salida = Vec::with_capacity(largo);
        while salida.len() < largo {
            let lba = lba + (salida.len() / sector) as u64;
            let n = (largo - salida.len()).min((BYTES_BUFER / sector).max(1) * sector);
            let Some(dma) = &self.dma else {
                let n = n.min((info.limites.sectores.max(1) as usize).saturating_mul(sector));
                let t = self.hacer_ya(unidad, Que::Leer { lba, sectores: (n / sector) as u32 }, Datos::Bytes(alloc::vec![0; n]))?;
                match t {
                    Datos::Bytes(b) if b.len() == n => salida.extend_from_slice(&b),
                    _ => return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el controlador devolvió otros datos")),
                }
                continue;
            };
            if self.propio.is_none() {
                self.propio = Some(dma.coherente(BYTES_BUFER.max(sector))?);
            }
            let Some(bus) = self.propio.as_ref().map(|b| b.bus()) else { return Err(ausente()) };
            for (lba, sectores, tramos) in partir(info, lba, &[Tramo { bus, largo: n }])? {
                self.hacer_ya(unidad, Que::Leer { lba, sectores }, Datos::Dma(tramos))?;
            }
            if let Some(b) = &self.propio {
                let antes = salida.len();
                salida.resize(antes + n, 0);
                b.copiar_de(0, &mut salida[antes..]);
            }
        }
        Ok(salida)
    }

    /// Una orden de este hilo, de principio a fin. Las demás siguen su curso.
    fn hacer_ya(&mut self, unidad: IdUnidad, que: Que, datos: Datos) -> Result<Datos, FalloOrden> {
        let id = self.numero_orden();
        let mut orden = Some(Orden { id, unidad, que, datos, plazo_ms: 0 });
        self.interna = None;
        loop {
            if let Some(o) = orden.take() {
                match self.c.encolar(o) {
                    Ok(()) => {
                        self.vivas.push(Viva { id, unidad, operacion: 0, desde: 0 });
                        self.c.empujar();
                    }
                    Err(o) => orden = Some(o),
                }
            }
            self.recoger();
            if let Some(t) = self.interna.take() {
                return t.resultado.map(|_| t.datos);
            }
            if self.fin.is_some() || self.c.ausente() {
                return Err(ausente());
            }
            self.esperar();
        }
    }

    // --- Esperar -----------------------------------------------------------------------------

    /// Espera un aviso, o hasta que toque revisar.
    fn esperar(&mut self) {
        let paquetes = match self.compartido.puerto.esperar_varios(64, self.revisar_en.plazo()) {
            Ok(p) => p,
            Err(Error::PlazoVencido | Error::Interrumpido) => Vec::new(),
            Err(e) => {
                self.fin = Some(format!("PuertoEsperar falló: {} ({:?})", e.nombre(), e));
                return;
            }
        };
        for p in &paquetes {
            self.atender(p);
        }
        if self.revisar_en.vencido() {
            // Dormido no se lo toca.
            if matches!(self.sueno, Sueno::Despierto | Sueno::Prestado) {
                self.c.revisar();
            }
            self.revisar_en = Instante::ahora().mas(Duracion::desde_ms(u64::from(self.c.espera_ms().max(1))));
            self.publicar_registros();
        }
    }

    fn atender(&mut self, p: &Paquete) {
        match p.clave {
            CLAVE_ENCARGO => {}
            CLAVE_RETIRO => self.fin = Some(String::from("se retiró el aparato")),
            clave if clave >= BASE_OFRECIDOS => {
                if let Some(o) = &mut self.ofrecidos
                    && let Err(f) = o.abrir(clave, &self.compartido.puerto)
                {
                    eprintln!("disco: {}: {}", self.compartido.nombre, f);
                }
            }
            clave if clave >= BASE_AVISOS => self.c.atender((clave - BASE_AVISOS) as u32, p),
            _ => {}
        }
    }

    // --- Lo que ve el servicio -------------------------------------------------------------------

    fn publicar(&mut self) {
        if !core::mem::take(&mut self.cambio) {
            return;
        }
        self.publicar_cuentas();
        self.publicar_registros();
        self.central.avisar(self.motor, Suceso::Cambio);
    }

    fn publicar_cuentas(&self) {
        for u in &mut self.compartido.estado.tomar().unidades {
            let nuevas = self.c.contadores(u.id);
            if nuevas.errores != u.contadores.errores || nuevas.recuperaciones != u.contadores.recuperaciones {
                u.registro = self.c.registro(u.id);
            }
            u.contadores = nuevas;
        }
    }

    fn publicar_registros(&self) {
        let mut e = self.compartido.estado.tomar();
        e.descripcion = self.c.describir();
        e.diario = self.c.diario();
        for u in &mut e.unidades {
            u.registro = self.c.registro(u.id);
        }
    }
}

/// Parte un rango en otros de `maximo` sectores como mucho.
fn trozos(r: Rango, maximo: u32) -> impl Iterator<Item = Rango> {
    let maximo = u64::from(maximo.max(1));
    (0..r.sectores.div_ceil(maximo)).map(move |k| {
        let hecho = k.saturating_mul(maximo);
        Rango { lba: r.lba.saturating_add(hecho), sectores: (r.sectores - hecho).min(maximo) }
    })
}
