//! Lo que cuelga de los buses del servicio: lo encuentra, lo publica en el
//! administrador y lo entrega a quien lo toma.
//!
//! - De I²C, SPI y serie, los aparatos del ACPI cuyo `_CRS` nombra al controlador,
//!   unidos a ese aparato: su dirección, su velocidad y sus líneas salen de ahí. Uno
//!   con varias conexiones se publica una vez por cada una.
//! - Los controladores de GPIO, con la ruta que buscan los demás servicios
//!   (`remoto::gpio::ruta_publicada`).
//! - Las funciones SDIO, los aparatos virtio y los canales VMBus, que se nombran
//!   solos.
//! - Un puerto serie del que no cuelga nada, tal cual.
//! - Las memorias SPD de los SMBus (`sondeo`).
//!
//! Corre en un hilo propio porque espera: al AML, al administrador y al bus. Lo
//! que hay que hacer le llega en una cola.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::publicado::codigo_bus;
use administrador::{AparatoPublicado, Apertura, BusAparato, Cliente as Administrador, EntradaAparato, Obtenido, Testigo};
use biblioteca as nv;
use controlador::buses::acpi::{AparatoAcpi as _, Valor};
use controlador::buses::gpio::Gpio;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::buses::sdio::AparatoSdio;
use controlador::buses::serie::{ModoSerie, Paridad, PuertoSerie};
use controlador::buses::spi::{BusSpi, ModoSpi};
use controlador::buses::virtio::AparatoVirtio;
use controlador::buses::vmbus::CanalVmbus;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::buses::xen::AparatoXen;
use controlador::remoto::acpi::{Local, SinGpio, candidatas, normal};
use controlador::remoto::{self, Compuerta, Lector, Llegada, Prestado, Salida, Servidor};
use controlador::{Causa, Con, Fallo, Identidad};
use nv::acpi::recursos::{BusSerie, Recurso, recursos};
use nv::acpi::{AparatoAcpi, energia, tiene};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::monotonico;
use nv::{Canal, Error, Puerto, eprintln};

use crate::{apple, paneles, sondeo};

const PILA: usize = 512 * 1024;
const COLA: u64 = 0;
/// Desde aquí, el canal de proveedor de cada publicación.
const PROVEEDORES: u64 = 16;
const SEGUNDO: i64 = 1_000_000_000;
/// Cada cuánto se vuelve a mirar mientras a alguno le falte algo.
const REVISION: i64 = SEGUNDO;
/// Cuánto se espera a los controladores que nombra un `_DEP`: si no llegan, el
/// aparato se publica igual.
const ESPERA_DEP: i64 = 30 * SEGUNDO;
/// Líneas de lo que pasó que se conservan.
const MAX_NOTAS: usize = 128;

/// Algo que se le entrega a otro servicio.
#[derive(Clone)]
pub(crate) enum Cosa {
    I2c(Arc<dyn BusI2c>),
    Spi(Arc<dyn BusSpi>),
    Gpio(Arc<dyn Gpio>),
    Serie(Prestado<Box<dyn PuertoSerie>>),
    Sdio(Prestado<Box<dyn AparatoSdio>>),
    Virtio(Prestado<Box<dyn AparatoVirtio>>),
    Vmbus(Prestado<Box<dyn CanalVmbus>>),
    Xen(Prestado<Box<dyn AparatoXen>>),
    Anfitrion(Prestado<Box<dyn CanalAnfitrion>>),
}

/// Un controlador en marcha, para el hilo.
pub(crate) struct Padre {
    pub id: u32,
    pub entrada: EntradaAparato,
    /// Su ruta en el ACPI (`remoto::acpi::normal`), si está ahí.
    pub ruta: Option<String>,
    pub compuerta: Arc<Compuerta>,
    pub cosas: Vec<(String, Cosa)>,
}

enum Encargo {
    Poner(Padre),
    Agregar { id: u32, lugar: String, cosa: Cosa },
    Retirar { id: u32, lugar: String },
    Quitar(u32),
}

/// Los controladores que todavía pueden llegar: quien los necesita los espera.
#[derive(Default)]
pub(crate) struct Esperados(Mutex<Vec<String>>);

impl Esperados {
    pub fn fijar(&self, rutas: Vec<String>) {
        *self.0.tomar() = rutas;
    }

    fn alguno(&self, rutas: &[String]) -> bool {
        self.0.tomar().iter().any(|r| rutas.contains(r))
    }
}

/// El extremo del servicio.
pub(crate) struct Hijos {
    puerto: Puerto,
    cola: Arc<Mutex<VecDeque<Encargo>>>,
    notas: Arc<Mutex<VecDeque<String>>>,
}

impl Hijos {
    pub fn empezar(
        administrador: Administrador,
        esperados: Arc<Esperados>,
        ssif: Option<u16>,
        equipo: Option<(String, String)>,
    ) -> Result<Hijos, Fallo> {
        let puerto = Puerto::crear().con("PuertoCrear")?;
        let copia = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto")?);
        let cola = Arc::new(Mutex::new(VecDeque::new()));
        let notas = Arc::new(Mutex::new(VecDeque::new()));
        let mut h = Hilo {
            puerto,
            cola: Arc::clone(&cola),
            notas: Arc::clone(&notas),
            administrador,
            esperados,
            ssif,
            padres: Vec::new(),
            aparatos: Vec::new(),
            publicadas: Vec::new(),
            conexiones: Vec::new(),
            siguiente: PROVEEDORES,
            revisar: i64::MAX,
            no_son_de_apple: Vec::new(),
            equipo,
        };
        nv::hilo::crear("buses hijos", PILA, Box::new(move || h.correr()))
            .map(nv::hilo::HiloUnido::desprender)
            .con("HiloCrear para lo que cuelga de los buses")?;
        Ok(Hijos { puerto: copia, cola, notas })
    }

    fn encargar(&self, e: Encargo) {
        self.cola.tomar().push_back(e);
        if let Err(e) = self.puerto.encolar_usuario(COLA, [0; 4]) {
            eprintln!("buses: no se pudo avisar que cambió un controlador: {} ({:?})", e.nombre(), e);
        }
    }

    pub fn poner(&self, padre: Padre) {
        self.encargar(Encargo::Poner(padre));
    }

    pub fn agregar(&self, id: u32, lugar: String, cosa: Cosa) {
        self.encargar(Encargo::Agregar { id, lugar, cosa });
    }

    pub fn retirar(&self, id: u32, lugar: String) {
        self.encargar(Encargo::Retirar { id, lugar });
    }

    pub fn quitar(&self, id: u32) {
        self.encargar(Encargo::Quitar(id));
    }

    pub fn notas(&self) -> Vec<String> {
        self.notas.tomar().iter().cloned().collect()
    }
}

/// Qué se le da a quien abre una publicación.
enum Entregable {
    I2c(Arc<dyn BusI2c>, remoto::i2c::Lugar),
    Spi(Arc<dyn BusSpi>, u8, ModoSpi),
    Serie(Prestado<Box<dyn PuertoSerie>>, Option<ModoSerie>),
    Otra(Cosa),
}

struct Publicada {
    /// Su identificador en el administrador.
    id: u32,
    clave: u64,
    canal: Canal,
    padre: u32,
    lugar: String,
    que: Entregable,
    /// El aparato del ACPI con que va unida, y cuál de sus conexiones es.
    aparato: Option<(Arc<AparatoAcpi>, usize)>,
}

/// Un aparato del ACPI que cuelga de un bus del servicio, ya tomado.
struct Tomado {
    nombre: String,
    aparato: Arc<AparatoAcpi>,
    _testigo: Testigo,
    /// Los que nombra su `_DEP`.
    dependencias: Vec<Vec<String>>,
    desde: i64,
    /// Las conexiones que no se pudieron publicar: no se insiste mientras no cambie
    /// un controlador.
    fallidas: Vec<usize>,
}

/// Lo que dice un `_CRS` de un aparato: a qué bus va, dicho como lo buscaría el
/// AML, y con qué parámetros.
struct Conexion {
    rutas: Vec<String>,
    indice: usize,
    bus: BusSerie,
}

struct Hilo {
    puerto: Puerto,
    cola: Arc<Mutex<VecDeque<Encargo>>>,
    notas: Arc<Mutex<VecDeque<String>>>,
    administrador: Administrador,
    esperados: Arc<Esperados>,
    /// Dónde dice SMBIOS que está un BMC en el SMBus.
    ssif: Option<u16>,
    padres: Vec<Padre>,
    aparatos: Vec<Tomado>,
    publicadas: Vec<Publicada>,
    /// Las conexiones de cada aparato del ACPI, por su nombre: su `_CRS` se lee una vez.
    conexiones: Vec<(String, Arc<Vec<Conexion>>)>,
    siguiente: u64,
    /// Cuándo volver a mirar.
    revisar: i64,
    /// Los hijos de un controlador SPI ya mirados y sin propiedades de Apple.
    no_son_de_apple: Vec<String>,
    /// Fabricante y nombre del equipo, para el controlador del 8042.
    equipo: Option<(String, String)>,
}

// --- Los modos que dice el ACPI ----------------------------------------------------------------

/// La selección y el modo de una conexión SPI en ese bus.
pub(crate) fn modo_spi(bus: &BusSerie, controlador: &dyn BusSpi) -> Result<(u8, ModoSpi), Fallo> {
    let BusSerie::Spi { tres_hilos, seleccion_alta, velocidad_hz, bits, fase_segunda, polaridad_alta, seleccion } = *bus else {
        return Err(Fallo::protocolo("la conexión no es de SPI"));
    };
    if tres_hilos {
        return Err(Fallo::no_soportado("SPI de tres hilos"));
    }
    let seleccion = u8::try_from(seleccion).ok().filter(|s| *s < controlador.selecciones()).ok_or_else(|| {
        Fallo::nuevo(Causa::Argumento, format!("la selección {} no existe en {}, que tiene {}", seleccion, controlador.nombre(), controlador.selecciones()))
    })?;
    let modo = ModoSpi {
        velocidad: velocidad_hz.min(controlador.velocidad_maxima()),
        polaridad: polaridad_alta,
        fase: fase_segunda,
        bits_por_palabra: bits,
        primero_bajo: false,
        seleccion_alta,
    };
    Ok((seleccion, modo))
}

/// El modo de una conexión serie.
pub(crate) fn modo_serie(bus: &BusSerie) -> Result<ModoSerie, Fallo> {
    let BusSerie::Uart { baudios, banderas, paridad, .. } = *bus else {
        return Err(Fallo::protocolo("la conexión no es de un puerto serie"));
    };
    let paridad = match paridad {
        0 => Paridad::Ninguna,
        1 => Paridad::Par,
        2 => Paridad::Impar,
        otra => return Err(Fallo::no_soportado(&format!("la paridad {} (marca o espacio)", otra))),
    };
    let paradas = match (banderas >> 2) & 3 {
        3 => 2,
        2 => return Err(Fallo::no_soportado("una parada y media")),
        _ => 1,
    };
    Ok(ModoSerie { baudios, bits: ((banderas >> 4) & 7) as u8 + 5, paridad, paradas, flujo: banderas & 3 == 1 })
}

/// Las conexiones a buses serie de un `_CRS`.
fn conexiones_de(ruta: &str, plantilla: &[u8]) -> Vec<Conexion> {
    let mut salida = Vec::new();
    for r in recursos(plantilla) {
        match r {
            Ok(Recurso::Serie { bus, origen: Some(o), .. }) => {
                salida.push(Conexion { rutas: candidatas(ruta, o.ruta), indice: usize::from(o.indice), bus });
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("buses: el _CRS de {} está mal formado en el byte {}", ruta, e.posicion);
                break;
            }
        }
    }
    salida
}

/// Con qué se elige el controlador de uno que cuelga de un bus: sus nombres del
/// ACPI y, si los tiene, los `compatible` de su `_DSD`.
fn identidad(aparato: &AparatoAcpi) -> Result<Identidad, Fallo> {
    let info = aparato.info();
    let mut nombres: Vec<String> =
        core::iter::once(info.hid()).chain(info.compatibles()).filter(|t| !t.is_empty()).map(String::from).collect();
    let local = Local::nuevo(aparato.duplicar().con("ManijaDuplicar del aparato ACPI")?, None, Arc::new(SinGpio));
    match local.propiedad("compatible") {
        Ok(Some(Valor::Texto(t))) => nombres.push(t),
        Ok(Some(Valor::Paquete(p))) => nombres.extend(p.into_iter().filter_map(|v| if let Valor::Texto(t) = v { Some(t) } else { None })),
        Ok(_) => {}
        Err(f) => eprintln!("buses: leer «compatible» de {}: {}", aparato.ruta(), f),
    }
    let vistos: Vec<&str> = nombres.iter().map(String::as_str).collect();
    Ok(Identidad::acpi(&vistos))
}

/// HID sobre I²C por cualquiera de sus identificadores.
fn es_hid(identidad: &Identidad) -> bool {
    identidad.textos.iter().any(|t| matches!(t.as_str(), "PNP0C50" | "ACPI0C50" | "hid-over-i2c"))
}

/// El descriptor de informes de un aparato HID sobre I²C (1.0, 5.1), para saber
/// por sus usos quién lo atiende. Solo lee.
fn descriptor_hid(
    aparato: &AparatoAcpi,
    bus: &dyn BusI2c,
    compuerta: &Compuerta,
    lugar: &remoto::i2c::Lugar,
) -> Result<Vec<u8>, Fallo> {
    if aparato.info().tiene & tiene::ENERGIA != 0 {
        aparato.energia(energia::D0).con("encender el aparato")?;
    }
    let local = Local::nuevo(aparato.duplicar().con("ManijaDuplicar del aparato ACPI")?, None, Arc::new(SinGpio));
    let entero = |v: Valor| match v {
        Valor::Entero(n) => u16::try_from(n).ok(),
        _ => None,
    };
    let dado = biblioteca::acpi::uuid("3cdff6f7-4267-4555-ad05-b30a3d8938de")
        .and_then(|guid| local.dsm(guid, 1, 1, Valor::Paquete(Vec::new())).ok())
        .and_then(entero);
    let registro = match dado {
        Some(r) => r,
        None => local.propiedad("hid-descr-addr")?.and_then(entero).ok_or_else(|| Fallo::protocolo("no dice dónde está su descriptor HID"))?,
    };
    let leer = |registro: u16, destino: &mut [u8]| {
        compuerta.pasar()?;
        let tramos = &mut [Tramo::Escribir(&registro.to_le_bytes()), Tramo::Leer(destino)];
        bus.transferir(lugar.direccion, lugar.diez_bits, lugar.velocidad, tramos, 200)
    };
    let mut hid = [0u8; 30];
    leer(registro, &mut hid)?;
    let largo = usize::from(u16::from_le_bytes([hid[4], hid[5]]));
    if !(1..=4096).contains(&largo) {
        return Err(Fallo::protocolo(format!("su descriptor de informes dice medir {} bytes", largo)));
    }
    let mut informes = alloc::vec![0u8; largo];
    leer(u16::from_le_bytes([hid[6], hid[7]]), &mut informes)?;
    Ok(informes)
}

/// Los aparatos que nombra su `_DEP`, cada uno con los lugares donde puede estar.
fn dependencias(aparato: &AparatoAcpi) -> Vec<Vec<String>> {
    if aparato.info().tiene & tiene::DEP == 0 {
        return Vec::new();
    }
    let valor = match aparato.evaluar("_DEP", &[]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("buses: {}._DEP: {} ({:?}); se sigue sin esperarlos", aparato.ruta(), e.nombre(), e);
            return Vec::new();
        }
    };
    let nombrados = valor.paquete().unwrap_or_default().iter().filter_map(|v| match v {
        nv::acpi::Valor::Referencia(r) | nv::acpi::Valor::Cadena(r) => Some(candidatas(aparato.ruta(), r)),
        _ => None,
    });
    nombrados.collect()
}

/// El aparato se enciende cuando su controlador lo abre, antes de contestarle.
struct Encendido {
    dentro: Box<dyn Servidor>,
    aparato: Option<Arc<AparatoAcpi>>,
}

impl Servidor for Encendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        if let Some(a) = self.aparato.take()
            && a.info().tiene & tiene::ENERGIA != 0
            && let Err(e) = a.energia(energia::D0)
        {
            eprintln!("buses: no se pudo encender {}: {} ({:?})", a.ruta(), e.nombre(), e);
        }
        self.dentro.atender(orden, p, llega)
    }

    fn cuenta(&self) -> bool {
        self.dentro.cuenta()
    }
}

impl Hilo {
    fn anotar(&self, texto: String) {
        let mut n = self.notas.tomar();
        if n.len() >= MAX_NOTAS {
            n.pop_front();
        }
        n.push_back(texto);
    }

    /// Queda en las notas y sale en la pantalla.
    fn avisar(&self, texto: String) {
        eprintln!("buses: {}", texto);
        self.anotar(texto);
    }

    fn correr(&mut self) -> i64 {
        loop {
            let plazo = if self.revisar == i64::MAX { PLAZO_INFINITO } else { self.revisar };
            match self.puerto.esperar_varios(32, plazo) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        if p.clave == COLA { self.encargos() } else { self.abrir(p.clave) }
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    self.avisar(format!("PuertoEsperar falló: {} ({:?}); no se publicará nada más", e.nombre(), e));
                    return -(e as i64);
                }
            }
            if monotonico() >= self.revisar {
                self.resolver();
            }
        }
    }

    fn encargos(&mut self) {
        loop {
            let Some(e) = self.cola.tomar().pop_front() else { return };
            match e {
                Encargo::Poner(p) => {
                    let id = p.id;
                    let cosas = p.cosas.clone();
                    self.padres.push(p);
                    self.resolver();
                    for (n, (lugar, cosa)) in cosas.into_iter().enumerate() {
                        self.publicar_cosa(id, &lugar, &cosa, n == 0);
                    }
                }
                Encargo::Agregar { id, lugar, cosa } => {
                    let Some(p) = self.padres.iter_mut().find(|p| p.id == id) else { continue };
                    p.cosas.push((lugar.clone(), cosa.clone()));
                    self.resolver();
                    self.publicar_cosa(id, &lugar, &cosa, false);
                }
                Encargo::Retirar { id, lugar } => {
                    if let Some(p) = self.padres.iter_mut().find(|p| p.id == id) {
                        p.cosas.retain(|(l, _)| *l != lugar);
                    }
                    self.quitar(id, Some(&lugar));
                }
                Encargo::Quitar(id) => {
                    self.padres.retain(|p| p.id != id);
                    self.quitar(id, None);
                }
            }
        }
    }

    /// Retira lo publicado de un controlador, o solo lo de un lugar suyo.
    fn quitar(&mut self, padre: u32, lugar: Option<&str>) {
        for p in core::mem::take(&mut self.publicadas) {
            if p.padre != padre || lugar.is_some_and(|l| l != p.lugar) {
                self.publicadas.push(p);
                continue;
            }
            let _ = self.puerto.cancelar_espera(p.clave);
            if let Err(e) = self.administrador.retirar(p.id)
                && e != Error::NoEncontrado
            {
                self.avisar(format!("no se pudo retirar un aparato publicado: {} ({:?})", e.nombre(), e));
            }
        }
        // Un aparato del ACPI del que nada queda publicado se devuelve: se vuelve a
        // tomar cuando esté su bus.
        let publicadas = &self.publicadas;
        self.aparatos.retain(|t| publicadas.iter().any(|p| p.aparato.as_ref().is_some_and(|(a, _)| Arc::ptr_eq(a, &t.aparato))));
        for t in &mut self.aparatos {
            t.fallidas.clear();
        }
    }

    // --- Publicar -------------------------------------------------------------------------------

    fn publicar(
        &mut self,
        que: AparatoPublicado,
        padre: u32,
        lugar: &str,
        entregable: Entregable,
        aparato: Option<(Arc<AparatoAcpi>, usize)>,
    ) -> Result<(), Fallo> {
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        let clave = self.siguiente;
        self.siguiente += 1;
        self.puerto.observar(&nuestro, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).con("ObjetoEsperarAsincrono")?;
        let id = match self.administrador.publicar(&que, suyo) {
            Ok(id) => id,
            Err(e) => {
                let _ = self.puerto.cancelar_espera(clave);
                return Err(Fallo::sistema(&format!("administrador: PUBLICAR {}", que.ruta), e));
            }
        };
        self.anotar(format!("publicado {} ({})", que.ruta, que.identidad.describir()));
        self.publicadas.push(Publicada { id, clave, canal: nuestro, padre, lugar: String::from(lugar), que: entregable, aparato });
        Ok(())
    }

    /// Lo que un controlador ofrece y no depende del ACPI. `primera`: es su primera
    /// salida.
    fn publicar_cosa(&mut self, id: u32, lugar: &str, cosa: &Cosa, primera: bool) {
        let Some(p) = self.padres.iter().find(|p| p.id == id) else { return };
        let (entrada, compuerta) = (p.entrada, Arc::clone(&p.compuerta));
        let de = format!("{}/{}", entrada.ruta(), lugar);
        let (bus, identidad, ruta, nombre) = match cosa {
            Cosa::I2c(b) => {
                if primera && entrada.es_pci() && (entrada.clase, entrada.subclase) == (0x0c, 0x05) {
                    self.publicar_panel(id, lugar, &entrada, b, &compuerta);
                }
                // Solo la primera salida de un SMBus del chipset: ahí van los módulos.
                if entrada.es_pci() && (entrada.clase, entrada.subclase) == (0x0c, 0x05) {
                    self.publicar_del_chipset(id, lugar, primera, &entrada, b, &compuerta);
                }
                return;
            }
            Cosa::Spi(_) => return,
            Cosa::Gpio(_) => {
                let ruta = match &p.ruta {
                    Some(r) => remoto::gpio::ruta_publicada(r),
                    None => format!("gpio:{}", de),
                };
                (BusAparato::Gpio, Identidad::otro("gpio", &["controlador"]), ruta, "gpio")
            }
            Cosa::Serie(_) => {
                if self.publicadas.iter().any(|x| x.padre == id && x.lugar == lugar) {
                    // Es de lo que cuelga de él.
                    return;
                }
                (BusAparato::Serie, Identidad::otro("serie", &["puerto"]), format!("serie:{}", de), "serie")
            }
            Cosa::Sdio(f) => {
                let f = f.tomar();
                let identidad = Identidad::sdio(f.fabricante(), f.aparato(), f.clase()).en_funcion(f.funcion());
                (BusAparato::Sdio, identidad, format!("sdio:{}", de), "sdio")
            }
            Cosa::Virtio(a) => {
                (BusAparato::Virtio, Identidad::virtio(a.tomar().tipo(), u32::from(entrada.subsistema_fabricante)), format!("virtio:{}", de), "virtio")
            }
            Cosa::Vmbus(c) => (BusAparato::Vmbus, Identidad::vmbus(c.tomar().tipo()), format!("vmbus:{}", de), "vmbus"),
            Cosa::Xen(a) => {
                let tipo = a.tomar().tipo();
                let id = Identidad::otro(controlador::buses::xen::BUS, &[tipo.as_str()]);
                (BusAparato::Otro(controlador::buses::xen::BUS), id, format!("xen:{}", de), "xen")
            }
            Cosa::Anfitrion(c) => {
                let tipo = c.tomar().tipo();
                let id = Identidad::otro(controlador::buses::anfitrion::BUS, &[tipo.as_str()]);
                (BusAparato::Otro(controlador::buses::anfitrion::BUS), id, format!("anfitrion:{}", de), "anfitrion")
            }
        };
        let que = AparatoPublicado { padre: entrada.direccion, ..AparatoPublicado::nuevo(bus, identidad, &ruta, nombre) };
        let entregable = match cosa {
            Cosa::Serie(s) => Entregable::Serie(Arc::clone(s), None),
            otra => Entregable::Otra(otra.clone()),
        };
        if let Err(f) = self.publicar(que, id, lugar, entregable, None) {
            self.avisar(format!("{}", f));
        }
    }

    /// Las direcciones de ese bus que algún aparato del ACPI declara suyas.
    fn reclamadas(&mut self, id: u32) -> Vec<u16> {
        let Some(ruta) = self.padres.iter().find(|p| p.id == id).and_then(|p| p.ruta.clone()) else { return Vec::new() };
        let Ok((lista, _)) = self.administrador.listar() else { return Vec::new() };
        let mut ocupadas = Vec::new();
        for e in lista.iter().filter(|e| e.bus == codigo_bus::ACPI) {
            let Some(conexiones) = self.conexiones(e) else { continue };
            for c in conexiones.iter().filter(|c| c.rutas.contains(&ruta)) {
                if let BusSerie::I2c { direccion, .. } = c.bus {
                    ocupadas.push(direccion);
                }
            }
        }
        ocupadas
    }

    fn publicar_del_chipset(&mut self, id: u32, lugar: &str, primera: bool, entrada: &EntradaAparato, comun: &Arc<dyn BusI2c>, compuerta: &Compuerta) {
        let ocupadas = self.reclamadas(id);
        let bus = &**comun;
        let mut halladas: Vec<(u16, &'static [&'static str], &'static str)> = Vec::new();
        // Los módulos de memoria van en la primera salida.
        if primera {
            let (memorias, fallo) = sondeo::memorias(bus, compuerta, &ocupadas);
            if let Some(f) = fallo {
                self.anotar(format!("{}: se dejaron de buscar las memorias SPD: {}", bus.nombre(), f));
            }
            for d in sondeo::sensores(bus, compuerta, &memorias, &ocupadas) {
                halladas.push((d, &["jc42"], "jc42"));
            }
            halladas.extend(memorias.into_iter().map(|(d, n)| (d, n, "spd")));
            if let Some(d) = self.ssif.filter(|d| !ocupadas.contains(d)) {
                halladas.push((d, &["ipmi-ssif"], "bmc"));
            }
        }
        for d in sondeo::luces(bus, compuerta, &ocupadas) {
            halladas.push((d, &["ene-rgb"], "luces"));
        }
        for (direccion, nombres, nombre) in halladas {
            let ruta = format!("i2c:{}/{}/{:02x}", entrada.ruta(), lugar, direccion);
            let que = AparatoPublicado {
                padre: entrada.direccion,
                ..AparatoPublicado::nuevo(BusAparato::I2c, Identidad::otro("i2c", nombres), &ruta, nombre)
            };
            let donde = remoto::i2c::Lugar { direccion, diez_bits: false, velocidad: bus.velocidad_maxima().min(100_000) };
            if let Err(f) = self.publicar(que, id, lugar, Entregable::I2c(Arc::clone(comun), donde), None) {
                self.avisar(format!("{}", f));
            }
        }
    }

    /// Lo del puntero PS/2 que sale por el SMBus del chipset: el nombre del
    /// equipo y el panel que además contesta ahí. El panel se publica primero
    /// como relevo, con el que el 8042 calla su puerto, y después como panel.
    fn publicar_panel(&mut self, id: u32, lugar: &str, entrada: &EntradaAparato, comun: &Arc<dyn BusI2c>, compuerta: &Compuerta) {
        let lista = match self.administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.avisar(format!("no se buscó el panel por SMBus: la lista de aparatos: {} ({:?})", e.nombre(), e));
                return;
            }
        };
        let mut punteros = Vec::new();
        for e in lista.iter().filter(|e| e.bus == codigo_bus::ACPI) {
            match self.administrador.identidad(e) {
                Ok(i) if paneles::es_puntero(&i.textos) => punteros.push(i.textos),
                Ok(_) => {}
                Err(x) => self.anotar(format!("{}: sin su identidad: {} ({:?})", e.ruta(), x.nombre(), x)),
            }
        }
        if punteros.is_empty() {
            return;
        }
        let ocupadas = self.reclamadas(id);
        let velocidad = comun.velocidad_maxima().min(100_000);
        let mut publicar = Vec::new();
        if let Some((fabricante, producto)) = &self.equipo {
            let ids = Identidad::otro("i2c", &["equipo-ps2", fabricante, producto]);
            let sin_bus: Arc<dyn BusI2c> = Arc::new(paneles::SinBus);
            publicar.push((ids, sin_bus, 0, "equipo"));
        }
        if let Some(panel) = paneles::hallar(&**comun, compuerta, &punteros, &ocupadas) {
            for (nombre, corto) in [(panel.relevo, "relevo"), (panel.nombre, "panel")] {
                publicar.push((Identidad::otro("i2c", &[nombre]), Arc::clone(comun), panel.direccion, corto));
            }
        }
        for (identidad, bus, direccion, corto) in publicar {
            let ruta = format!("i2c:{}/{}/{:02x}/{}", entrada.ruta(), lugar, direccion, corto);
            let que = AparatoPublicado { padre: entrada.direccion, ..AparatoPublicado::nuevo(BusAparato::I2c, identidad, &ruta, corto) };
            let donde = remoto::i2c::Lugar { direccion, diez_bits: false, velocidad };
            if let Err(f) = self.publicar(que, id, lugar, Entregable::I2c(bus, donde), None) {
                self.avisar(format!("{}", f));
            }
        }
    }

    // --- Los del ACPI ----------------------------------------------------------------------------

    fn conexiones(&mut self, e: &EntradaAparato) -> Option<Arc<Vec<Conexion>>> {
        if let Some((_, c)) = self.conexiones.iter().find(|(n, _)| n == e.nombre()) {
            return Some(Arc::clone(c));
        }
        let ruta = e.ruta().strip_prefix("acpi:").unwrap_or(e.ruta());
        let lista = match self.administrador.plantilla(e) {
            Ok(p) => conexiones_de(ruta, &p),
            // El administrador está ocupado o el método no terminó: otra vez será.
            Err(Error::PlazoVencido | Error::DebeEsperar) => return None,
            Err(x) => {
                self.anotar(format!("no se pudo leer el _CRS de {}: {} ({:?})", ruta, x.nombre(), x));
                Vec::new()
            }
        };
        let lista = Arc::new(lista);
        self.conexiones.push((String::from(e.nombre()), Arc::clone(&lista)));
        Some(lista)
    }

    /// El controlador en marcha de una conexión, su lugar y qué ofrece ahí.
    fn bus_de(&self, c: &Conexion) -> Option<(u32, String, Cosa)> {
        let padre = c.rutas.iter().find_map(|r| self.padres.iter().find(|p| p.ruta.as_ref() == Some(r)))?;
        let suyas = padre.cosas.iter().filter(|(_, x)| {
            matches!((x, &c.bus), (Cosa::I2c(_), BusSerie::I2c { .. }) | (Cosa::Spi(_), BusSerie::Spi { .. }) | (Cosa::Serie(_), BusSerie::Uart { .. }))
        });
        suyas.into_iter().nth(c.indice).map(|(l, x)| (padre.id, l.clone(), x.clone()))
    }

    /// Toma y publica los aparatos del ACPI cuyos buses ya están.
    fn resolver(&mut self) {
        self.revisar = i64::MAX;
        let serie = |c: &Cosa| matches!(c, Cosa::I2c(_) | Cosa::Spi(_) | Cosa::Serie(_));
        if !self.padres.iter().any(|p| p.ruta.is_some() && p.cosas.iter().any(|(_, c)| serie(c))) {
            return;
        }
        let lista = match self.administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.avisar(format!("no se pudo pedir la lista de aparatos: {} ({:?})", e.nombre(), e));
                self.revisar = monotonico().saturating_add(REVISION);
                return;
            }
        };
        let mut falta = false;
        for e in lista.iter().filter(|e| e.bus == codigo_bus::ACPI) {
            let Some(conexiones) = self.conexiones(e) else {
                falta = true;
                continue;
            };
            let conexiones = if conexiones.is_empty() {
                match self.de_apple(e) {
                    Some(c) => c,
                    None => continue,
                }
            } else {
                conexiones
            };
            if conexiones.iter().all(|c| self.bus_de(c).is_none()) {
                continue;
            }
            // Los otros buses del mismo aparato pueden estar por llegar.
            if conexiones.iter().any(|c| self.bus_de(c).is_none() && self.esperados.alguno(&c.rutas)) {
                falta = true;
                continue;
            }
            match self.preparar(e, &conexiones) {
                Ok(listo) => falta |= !listo,
                Err(f) => {
                    falta |= f.causa == Causa::Sistema(Error::Ocupado) || f.causa == Causa::Sistema(Error::PlazoVencido);
                    self.anotar(format!("{}: {}", e.ruta(), f));
                }
            }
        }
        if falta {
            self.revisar = monotonico().saturating_add(REVISION);
        }
    }

    /// La conexión de un aparato sin `_CRS` que cuelga de un controlador SPI,
    /// según las propiedades de Apple. Lo deja tomado si es de esos.
    fn de_apple(&mut self, e: &EntradaAparato) -> Option<Arc<Vec<Conexion>>> {
        let ruta = normal(e.ruta().strip_prefix("acpi:").unwrap_or(e.ruta()));
        let (madre, _) = ruta.rsplit_once('.')?;
        let es_spi = |p: &Padre| p.ruta.as_deref() == Some(madre) && p.cosas.iter().any(|(_, c)| matches!(c, Cosa::Spi(_)));
        if !self.padres.iter().any(es_spi) || self.no_son_de_apple.iter().any(|n| n == e.nombre()) {
            return None;
        }
        // Ocupado o tardando: otra vez será.
        let Ok(Obtenido::Acpi(aparato, testigo)) = self.administrador.tomar_de_bus(e.nombre()) else { return None };
        let copia = match aparato.duplicar() {
            Ok(c) => Local::nuevo(c, None, Arc::new(SinGpio)),
            Err(x) => {
                self.anotar(format!("{}: ManijaDuplicar del aparato ACPI: {} ({:?})", ruta, x.nombre(), x));
                return None;
            }
        };
        let bus = match apple::conexion(&copia) {
            Ok(Some(b)) => b,
            otro => {
                if let Err(f) = otro {
                    self.avisar(format!("{}", f));
                }
                self.no_son_de_apple.push(String::from(e.nombre()));
                return None;
            }
        };
        let lista = Arc::new(alloc::vec![Conexion { rutas: alloc::vec![String::from(madre)], indice: 0, bus }]);
        self.conexiones.retain(|(n, _)| n != e.nombre());
        self.conexiones.push((String::from(e.nombre()), Arc::clone(&lista)));
        let dependencias = dependencias(&aparato);
        self.aparatos.push(Tomado {
            nombre: String::from(e.nombre()),
            aparato: Arc::new(aparato),
            _testigo: testigo,
            dependencias,
            desde: monotonico(),
            fallidas: Vec::new(),
        });
        Some(lista)
    }

    /// Toma uno y publica sus conexiones. `false` si todavía espera algo.
    fn preparar(&mut self, e: &EntradaAparato, conexiones: &[Conexion]) -> Result<bool, Fallo> {
        let i = match self.aparatos.iter().position(|t| t.nombre == e.nombre()) {
            Some(i) => i,
            None => {
                let Obtenido::Acpi(aparato, testigo) = self.administrador.tomar_de_bus(e.nombre()).con("administrador: OBTENER_DE_BUS")? else {
                    return Err(Fallo::protocolo("el administrador no dio un aparato del ACPI"));
                };
                let dependencias = dependencias(&aparato);
                self.aparatos.push(Tomado {
                    nombre: String::from(e.nombre()),
                    aparato: Arc::new(aparato),
                    _testigo: testigo,
                    dependencias,
                    desde: monotonico(),
                    fallidas: Vec::new(),
                });
                self.aparatos.len() - 1
            }
        };
        let aparato = Arc::clone(&self.aparatos[i].aparato);
        let hecha = |h: &Hilo, n: usize| {
            h.aparatos[i].fallidas.contains(&n)
                || h.publicadas.iter().any(|p| p.aparato.as_ref().is_some_and(|(a, m)| *m == n && Arc::ptr_eq(a, &aparato)))
        };
        if (0..conexiones.len()).all(|n| hecha(self, n)) {
            return Ok(true);
        }
        let t = &mut self.aparatos[i];
        if t.dependencias.iter().any(|d| self.esperados.alguno(d)) {
            if monotonico().saturating_sub(t.desde) < ESPERA_DEP {
                return Ok(false);
            }
            let texto = format!("{}: se publica sin esperar más a los controladores de su _DEP", t.aparato.ruta());
            t.dependencias.clear();
            self.avisar(texto);
        }
        let identidad = identidad(&aparato)?;
        for (n, c) in conexiones.iter().enumerate() {
            if hecha(self, n) {
                continue;
            }
            // Sin su bus no se publica; cuando llegue, se vuelve por aquí.
            let Some((padre, lugar, cosa)) = self.bus_de(c) else { continue };
            if let Err(f) = self.publicar_conexion(&aparato, &identidad, n, c, padre, &lugar, cosa) {
                self.avisar(format!("{}: {}", aparato.ruta(), f));
                self.aparatos[i].fallidas.push(n);
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn publicar_conexion(
        &mut self,
        aparato: &Arc<AparatoAcpi>,
        identidad: &Identidad,
        numero: usize,
        c: &Conexion,
        padre: u32,
        lugar: &str,
        cosa: Cosa,
    ) -> Result<(), Fallo> {
        let direccion_padre = self.padres.iter().find(|p| p.id == padre).map(|p| p.entrada.direccion);
        let (bus, prefijo, entregable) = match (cosa, c.bus) {
            (Cosa::I2c(b), BusSerie::I2c { diez_bits, velocidad_hz, direccion }) => {
                let maxima = b.velocidad_maxima();
                let velocidad = if velocidad_hz == 0 { maxima } else { velocidad_hz.min(maxima) };
                (BusAparato::I2c, "i2c", Entregable::I2c(b, remoto::i2c::Lugar { direccion, diez_bits, velocidad }))
            }
            (Cosa::Spi(b), bus) => {
                let (seleccion, modo) = modo_spi(&bus, &*b)?;
                (BusAparato::Spi, "spi", Entregable::Spi(b, seleccion, modo))
            }
            (Cosa::Serie(s), bus) => {
                // El puerto deja de estar suelto: es de lo que cuelga de él.
                self.retirar_suelto(padre, lugar);
                (BusAparato::Serie, "serie", Entregable::Serie(s, Some(modo_serie(&bus)?)))
            }
            _ => return Err(Fallo::protocolo("la conexión no es del tipo de su bus")),
        };
        let mut ruta = format!("{}:{}", prefijo, normal(aparato.ruta()));
        if numero != 0 {
            ruta.push_str(&format!("#{}", numero));
        }
        let mut que = AparatoPublicado::nuevo(bus, identidad.clone(), &ruta, prefijo);
        if let Entregable::I2c(b, lugar) = &entregable
            && es_hid(identidad)
            && let Some(compuerta) = self.padres.iter().find(|p| p.id == padre).map(|p| &p.compuerta)
        {
            match descriptor_hid(aparato, &**b, compuerta, lugar) {
                Ok(descriptor) => que.identidad.anotar_hid(&descriptor),
                Err(f) => eprintln!("buses: el descriptor de informes de {}: {}", ruta, f),
            }
        }
        if let Some(d) = direccion_padre {
            que.padre = d;
        }
        self.publicar(que, padre, lugar, entregable, Some((Arc::clone(aparato), numero)))
    }

    fn retirar_suelto(&mut self, padre: u32, lugar: &str) {
        if let Some(i) = self.publicadas.iter().position(|p| p.padre == padre && p.lugar == lugar && p.aparato.is_none()) {
            let p = self.publicadas.remove(i);
            let _ = self.puerto.cancelar_espera(p.clave);
            let _ = self.administrador.retirar(p.id);
        }
    }

    // --- Entregar --------------------------------------------------------------------------------

    /// Alguien pidió el aparato de esa clave, o el administrador lo retiró.
    fn abrir(&mut self, clave: u64) {
        let Some(i) = self.publicadas.iter().position(|p| p.clave == clave) else { return };
        loop {
            match Apertura::leer(&self.publicadas[i].canal) {
                Ok(a) => {
                    if let Err(f) = self.entregar(&self.publicadas[i], a) {
                        self.avisar(format!("no se pudo entregar un aparato: {}", f));
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(Error::ParCerrado) => {
                    let _ = self.puerto.cancelar_espera(clave);
                    let p = self.publicadas.remove(i);
                    self.avisar(format!("el administrador soltó el aparato publicado {:#x}", p.id));
                    return;
                }
                Err(Error::Interrumpido | Error::FormatoInvalido | Error::NoSoportado | Error::TipoIncorrecto) => {}
                Err(e) => {
                    let _ = self.puerto.cancelar_espera(clave);
                    self.avisar(format!("no se pudo leer quién pide un aparato: {} ({:?})", e.nombre(), e));
                    return;
                }
            }
        }
    }

    fn entregar(&self, p: &Publicada, apertura: Apertura) -> Result<(), Fallo> {
        let padre = self.padres.iter().find(|x| x.id == p.padre).ok_or_else(|| Fallo::ausente("el controlador del bus"))?;
        let acpi = p.aparato.as_ref().map(|(a, _)| Arc::clone(a));
        let acpi_encender = acpi.clone();
        let (nombre, dentro): (String, Box<dyn Servidor>) = match &p.que {
            Entregable::I2c(b, lugar) => {
                (remoto::i2c::nombre_hilo(lugar), Box::new(remoto::i2c::Atendido::nuevo(Arc::clone(b), *lugar, acpi)))
            }
            Entregable::Spi(b, seleccion, modo) => {
                (remoto::spi::nombre_hilo(*seleccion), Box::new(remoto::spi::Atendido::nuevo(Arc::clone(b), *seleccion, *modo, acpi)))
            }
            Entregable::Serie(s, modo) => {
                if let Some(m) = modo {
                    s.tomar().fijar_modo(*m)?;
                }
                (String::from("serie"), Box::new(remoto::serie::Atendido::nuevo(Arc::clone(s), acpi)))
            }
            Entregable::Otra(Cosa::Gpio(g)) => (String::from("gpio"), Box::new(remoto::gpio::Atendido::nuevo(Arc::clone(g)))),
            Entregable::Otra(Cosa::Sdio(f)) => (String::from("sdio"), Box::new(remoto::sdio::Atendido::nuevo(Arc::clone(f)))),
            Entregable::Otra(Cosa::Virtio(a)) => (String::from("virtio"), Box::new(remoto::virtio::Atendido::nuevo(Arc::clone(a)))),
            Entregable::Otra(Cosa::Vmbus(c)) => (String::from("vmbus"), Box::new(remoto::vmbus::Atendido::nuevo(Arc::clone(c)))),
            Entregable::Otra(Cosa::Xen(a)) => (String::from("xen"), Box::new(remoto::xen::Atendido::nuevo(Arc::clone(a)))),
            Entregable::Otra(Cosa::Anfitrion(c)) => {
                (String::from("anfitrion"), Box::new(remoto::anfitrion::Atendido::nuevo(Arc::clone(c))))
            }
            Entregable::Otra(_) => return Err(Fallo::protocolo("una publicación sin su aparato")),
        };
        let servidor = Box::new(Encendido { dentro, aparato: acpi_encender });
        remoto::servir_aparte(&nombre, apertura, servidor, &padre.compuerta)
    }
}
