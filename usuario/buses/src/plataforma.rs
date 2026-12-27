//! La familia `plataforma` (`controlador::familias::plataforma`): carga sus
//! controladores, les da un número a sus partes y lleva lo que es política del
//! sistema: ventiladores (`ventiladores`), avisos de batería, teclas de brillo y
//! el vigilante.
//!
//! Corre en su propio hilo, con su puerto: el ACPI y un TPM pueden tardar y los
//! demás buses no esperan. Las órdenes largas (TPM, IPMI) van además en un hilo
//! aparte, para no detener a los ventiladores.
//!
//! No decide nada de energía: qué hacen el botón y la tapa es de
//! `politica-energia`, y la temperatura pasiva y crítica, del núcleo.
//!
//! Se le habla por las órdenes de texto de `buses` (`plataforma ayuda`) o por su
//! protocolo (`protocolo`). Declaración: `docs/declaraciones/plataforma.md`.

pub(crate) mod chipset;
mod concesion;
mod hallazgo;
mod hijos;
pub mod protocolo;
mod rescate;
pub mod ventiladores;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use administrador::publicado::codigo_bus;
use administrador::{Cliente as Administrador, EntradaAparato, Obtenido};
use biblioteca as nv;
use controlador::avisos::{Avisos, POR_APARATO};
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::concesion::{AcpiConcedido, EquipoConcedido, UsbConEquipo};
use controlador::buses::usb::AparatoUsb;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar_aparte_con};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::plataforma::*;
use controlador::gestor::{ANCHO, Ajustes, Cambio, Clave, Entrega, Entregar, Gestor, Politica, VecinoPropio};
use controlador::modulo::{AparatoModulo, Familia};
use controlador::remoto::acpi::{FuenteGpio, Local, normal};
use controlador::remoto::{self, Escritor, Lector};
use controlador::{Causa, Con, Fallo, Identidad};
use nv::acpi::AparatoAcpi as AparatoNucleo;
use nv::canal::Buzon;
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, monotonico, plazo_en};
use nv::{Canal, Error, Manija, Puerto, Recurso, eprintln, hilo};

pub use protocolo::{Aviso, Cliente, ParteEquipo, leer_aviso};
pub use ventiladores::Curva;

use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};
use ventiladores::{Control, Pedido as PedidoVentilador, Temperatura};

/// Claves del puerto de este hilo. Las del gestor empiezan en 0.
const CLAVE_COLA: u64 = ANCHO;
const CLAVE_LISTOS: u64 = ANCHO + 1;
const CLAVE_BUZONES: u64 = ANCHO + 2;
/// Las de los aparatos que publican los controladores; hasta `CLAVE_CLIENTES`.
const CLAVE_HIJOS: u64 = ANCHO + 1024;
const CLAVE_CLIENTES: u64 = 2 * ANCHO;
/// Las de los avisos de los que no vienen del gestor.
const CLAVE_PROPIOS: u64 = 3 * ANCHO;

const NOTAS: usize = 200;
const SEGUNDO: i64 = 1_000_000_000;
/// Cada cuánto se miran las temperaturas cuando hay ventiladores a cargo.
const VUELTA_NS: i64 = 2 * SEGUNDO;
/// Cada cuánto se miran las baterías.
const BATERIAS_NS: i64 = 30 * SEGUNDO;
/// Niveles de aviso de una batería que se descarga.
const BAJA: u8 = 20;
const CRITICA: u8 = 5;
/// El bus con que un módulo pide el aparato del ACPI con concesión.
const BUS_CONCEDIDO: &str = "acpi-concedido";
/// El del equipo mismo (`EquipoConcedido`).
const BUS_EQUIPO: &str = "equipo";
/// Las tablas del ACPI que completan a un aparato.
const TABLAS: [&[u8; 4]; 1] = [b"TPM2"];
const PLAZO_ENERGIA_MS: u64 = 20_000;
const PLAZO_ESTADO_MS: u64 = 3_000;
const APAGADO: &str = "plataforma no está en marcha: la consola dice por qué";

static MODULOS: Modulos = Modulos::nuevos();

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    // Se copian, no se toman: otras familias usan los mismos.
    let copia = |nombre: &str| {
        e.recursos.iter().find(|(n, _)| n == nombre).and_then(|(_, r)| r.duplicar_igual().ok()).map(Recurso::desde_manija)
    };
    let (acpi, memoria) = (copia(crate::thunderbolt::RECURSO_ACPI), copia(crate::RECURSO_MEMORIA));
    let puertos = copia(crate::RECURSO_PUERTOS);
    let piezas = Piezas {
        administrador: e.conectar()?,
        catalogo: Arc::clone(&e.catalogo),
        gpio: e.lineas.clone(),
        vecino_propio: e.vecino_propio(),
        acpi,
        memoria,
        puertos,
        // Otra conexión: la primera es del gestor.
        publicador: e.conectar().ok(),
    };
    Ok(Box::new(iniciar(piezas)?))
}

/// Lo que necesita la familia.
pub struct Piezas {
    pub administrador: Administrador,
    pub catalogo: Arc<Catalogo>,
    pub gpio: Arc<dyn FuenteGpio>,
    pub vecino_propio: Option<VecinoPropio>,
    /// Con la parte `Acpi`: sin él no hay brillo, zonas térmicas, WMI ni TPM.
    pub acpi: Option<Recurso>,
    /// `MemoriaFisica`: la que se le concede al TPM y a lo de la placa.
    pub memoria: Option<Recurso>,
    /// `PuertosEs`: los que se conceden a quien los tiene fuera de su `_CRS`.
    pub puertos: Option<Recurso>,
    /// Con qué se publican los aparatos que ofrece un controlador.
    pub publicador: Option<Administrador>,
}

/// Arranca la familia en su hilo.
pub fn iniciar(piezas: Piezas) -> Result<Servicio, Fallo> {
    let puerto = Puerto::crear().con("PuertoCrear")?;
    let suyo = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto")?);
    let cola = Arc::new(Cola::new(Some(VecDeque::new())));
    let de_el = Arc::clone(&cola);
    hilo::lanzar("plataforma", move || {
        let codigo = match Estado::nuevo(piezas, suyo, Arc::clone(&de_el)) {
            Ok(mut e) => e.bucle(),
            Err(f) => {
                eprintln!("plataforma: no arrancó: {}", f);
                -1
            }
        };
        cerrar(&de_el);
        codigo
    })
    .con("al crear el hilo de plataforma")?;
    Ok(Servicio { puerto, cola })
}

// --- Lo que pide el servicio ---------------------------------------------------------------------

enum DeServicio {
    Dormir(Arc<Espera<()>>),
    Despertar(Arc<Espera<AlDespertar>>),
    Describir(Arc<Espera<String>>),
    Orden(String, Responder),
    /// Una conexión; con `true`, puede manejar las huellas.
    Conectar(Canal, bool),
}

/// `None` cuando el hilo terminó: ya nadie contesta.
type Cola = Mutex<Option<VecDeque<DeServicio>>>;

fn cerrar(cola: &Cola) {
    let quedaron = cola.tomar().take();
    for p in quedaron.into_iter().flatten() {
        p.sin_nadie();
    }
}

impl DeServicio {
    fn sin_nadie(self) {
        match self {
            DeServicio::Dormir(e) => e.dar(()),
            DeServicio::Despertar(e) => e.dar(AlDespertar::default()),
            DeServicio::Describir(e) => e.dar(String::from(APAGADO)),
            DeServicio::Orden(_, r) => r.dar(APAGADO),
            DeServicio::Conectar(..) => {}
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
    fn pedir(&self, p: DeServicio) {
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
            eprintln!("plataforma: no se pudo avisar a su hilo: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Hospedada for Servicio {
    /// Todo lo suyo llega a su propio puerto.
    fn atender(&mut self, _paquete: &Paquete) {}

    fn suspender(&mut self) {
        let e = Espera::nueva();
        self.pedir(DeServicio::Dormir(Arc::clone(&e)));
        if e.obtener(PLAZO_ENERGIA_MS).is_none() {
            eprintln!("plataforma: no terminó de prepararse para dormir en {} s", PLAZO_ENERGIA_MS / 1000);
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        let e = Espera::nueva();
        self.pedir(DeServicio::Despertar(Arc::clone(&e)));
        e.obtener(PLAZO_ENERGIA_MS).unwrap_or_else(|| {
            eprintln!("plataforma: sigue despertando después de {} s", PLAZO_ENERGIA_MS / 1000);
            AlDespertar { retomados: 0, fallidos: 1 }
        })
    }

    fn describir(&self) -> String {
        let e = Espera::nueva();
        self.pedir(DeServicio::Describir(Arc::clone(&e)));
        e.obtener(PLAZO_ESTADO_MS).unwrap_or_else(|| String::from("ocupado con un aparato: no contestó a tiempo"))
    }

    fn orden(&mut self, linea: &str, responder: Responder) {
        self.pedir(DeServicio::Orden(String::from(linea), responder));
    }

    fn conectar(&mut self, canal: Canal) {
        self.pedir(DeServicio::Conectar(canal, false));
    }

    fn conectar_con_huella(&mut self, canal: Canal) {
        self.pedir(DeServicio::Conectar(canal, true));
    }
}

// --- El hilo -------------------------------------------------------------------------------------

/// De dónde salió un controlador: eso decide sus claves y si se reintenta.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origen {
    Gestor(u32),
    Propio(u32),
}

/// Un controlador en marcha.
struct Equipo {
    /// La mitad alta del número de sus partes.
    numero: u32,
    origen: Origen,
    nombre: String,
    partes: Vec<Parte>,
    controlador: Arc<Mutex<Cargado<Plataforma>>>,
    /// Tiene una orden larga en otro hilo: mientras, no se le pregunta nada.
    ocupado: Arc<AtomicBool>,
}

impl Equipo {
    fn usar<T>(&self, f: impl FnOnce(&mut Box<dyn ControladorPlataforma>) -> Result<T, Fallo>) -> Result<T, Fallo> {
        if self.ocupado.load(Ordering::Acquire) {
            return Err(Fallo::nuevo(Causa::Lleno, format!("{} está con una orden larga", self.nombre)));
        }
        let mut c = self.controlador.tomar();
        f(&mut c)
    }
}

/// Las copias de las manijas del ACPI, para el rescate.
type Manijas = Arc<Mutex<Vec<(u32, AparatoNucleo)>>>;
type Listos = Arc<Mutex<Vec<(u32, Result<Cargado<Plataforma>, Fallo>)>>>;

struct Estado {
    puerto: Puerto,
    cola: Arc<Cola>,
    gestor: Gestor<Plataforma>,
    catalogo: Arc<Catalogo>,
    gpio: Arc<dyn FuenteGpio>,
    acpi: Option<Recurso>,
    concedente: Arc<Concedente>,
    hijos: hijos::Hijos,
    /// El nombre en el administrador de cada aparato del gestor.
    nombres: Vec<(u32, String)>,
    equipos: Vec<Equipo>,
    siguiente_equipo: u32,
    /// Los propios que arrancan: su número y su nombre.
    propios: Vec<(u32, String)>,
    listos: Listos,
    manijas_gestor: Manijas,
    manijas_propias: Vec<(u32, AparatoNucleo)>,
    control: Control,
    /// Las conexiones: clave, canal y si puede manejar huellas.
    clientes: Vec<(u64, Canal, bool)>,
    siguiente_cliente: u64,
    /// Los contextos de acelerador abiertos: la conexión que lo creó, la parte
    /// y el contexto. Solo ella lo usa, y se destruye cuando se va.
    contextos: Vec<(u64, u32, u32)>,
    /// Quien recibe los avisos; con `true`, también los de las huellas.
    suscriptores: Vec<(bool, Buzon)>,
    /// El último brillo visto de cada parte.
    brillos: Vec<(u32, u32)>,
    /// El aviso ya dado de cada batería y el punto puesto en ella.
    baterias: Vec<(u32, u8, u32)>,
    /// Los vigilantes que late el servicio: parte, plazo y cuándo.
    cuidados: Vec<(u32, u32, i64)>,
    proxima_vuelta: i64,
    proximas_baterias: i64,
    notas: VecDeque<String>,
}

/// Quien arma lo que se concede.
struct Concedente {
    catalogo: Arc<Catalogo>,
    gpio: Arc<dyn FuenteGpio>,
    acpi: Option<Recurso>,
    memoria: Option<Recurso>,
    puertos: Option<Recurso>,
}

impl Concedente {
    /// El equipo como aparato, si su fabricante es de los que reciben algo.
    fn equipo(&self, notas: &mut Vec<String>) -> Option<hallazgo::Hallado> {
        let tabla = match self.acpi.as_ref()?.smbios() {
            Ok(t) => t,
            Err(Error::NoEncontrado) => return None,
            Err(e) => {
                notas.push(format!("no se pudo leer el SMBIOS: {} ({:?})", e.nombre(), e));
                return None;
            }
        };
        let fabricante = controlador::smbios::leer(&tabla).fabricante;
        if !concesion::EQUIPOS_CON_EMBEBIDO.iter().any(|f| fabricante.starts_with(f)) {
            return None;
        }
        let ids = [fabricante.as_str()];
        let conexion = EquipoConcedido { concesion: self.concesion(&ids, &[]) };
        Some(hallazgo::Hallado {
            nombre: String::from("equipo"),
            identidad: Identidad::otro(BUS_EQUIPO, &ids),
            aparato: AparatoModulo::Otro { bus: String::from(BUS_EQUIPO), conexion: Box::new(conexion) },
            manija: None,
        })
    }

    /// Los USB de MSI van con el modelo del equipo: sus luces cambian según la
    /// placa.
    fn usb(&self, usb: Box<remoto::usb::Cliente>) -> AparatoModulo {
        if !matches!(usb.fabricante(), 0x1462 | 0x0db0) {
            return AparatoModulo::Usb(usb);
        }
        let equipo = self.acpi.as_ref().and_then(|a| a.smbios().ok()).map(|t| controlador::smbios::leer(&t)).unwrap_or_default();
        let conexion = UsbConEquipo { usb, equipo };
        AparatoModulo::Otro { bus: String::from("usb-con-equipo"), conexion: Box::new(conexion) }
    }

    /// Un aparato WMI cuyo módulo pide la concesión, envuelto con ella.
    fn wmi(&self, mut h: hallazgo::Hallado) -> hallazgo::Hallado {
        let guias: Vec<String> =
            h.identidad.textos.iter().filter_map(|t| t.strip_prefix("wmi/")).map(String::from).collect();
        let ids: Vec<&str> = guias.iter().map(String::as_str).collect();
        if ids.is_empty() || !self.pide(&ids) {
            return h;
        }
        h.aparato = match h.aparato {
            AparatoModulo::Acpi(a) => self.conceder(a, &ids),
            otro => otro,
        };
        h.identidad = Identidad::otro(BUS_CONCEDIDO, &ids);
        h
    }

    /// Si el módulo elegido para alguno de estos nombres pide la concesión.
    fn pide(&self, ids: &[&str]) -> bool {
        let identidad = Identidad::otro(BUS_CONCEDIDO, ids);
        self.catalogo.candidatos(&identidad).is_ok_and(|c| c.first().is_some_and(|c| c.familia == Plataforma::NOMBRE))
    }

    fn concesion(&self, ids: &[&str], tablas: &[(String, Vec<u8>)]) -> Box<concesion::DeAparato> {
        let copia = |r: &Option<Recurso>| r.as_ref().and_then(|r| r.duplicar_igual().ok()).map(Recurso::desde_manija);
        let fuentes = concesion::Fuentes { memoria: copia(&self.memoria), puertos: copia(&self.puertos), acpi: copia(&self.acpi) };
        Box::new(concesion::para(ids, tablas, fuentes))
    }

    fn conceder(&self, aparato: Box<dyn AparatoAcpi>, ids: &[&str]) -> AparatoModulo {
        let mut tablas = Vec::new();
        for firma in TABLAS {
            if let Some(Ok(t)) = self.acpi.as_ref().map(|a| a.acpi_tabla(firma, 0)) {
                tablas.push((String::from_utf8_lossy(firma).into_owned(), t));
            }
        }
        let concesion = self.concesion(ids, &tablas);
        let conexion = AcpiConcedido { aparato, tablas, concesion };
        AparatoModulo::Otro { bus: String::from(BUS_CONCEDIDO), conexion: Box::new(conexion) }
    }
}

/// Envuelve el aparato del ACPI con lo que su módulo pide, si lo pide así.
fn entregar(concedente: Arc<Concedente>, manijas: Manijas) -> Entregar {
    Arc::new(move |id: u32, entrada: &EntradaAparato, obtenido: Obtenido| -> Result<Entrega, Fallo> {
        let (aparato, testigo) = match obtenido {
            Obtenido::Acpi(a, t) => (a, t),
            Obtenido::Remoto(canal) if entrada.bus == codigo_bus::USB => {
                let usb = Box::new(remoto::usb::Cliente::nuevo(canal)?);
                return Ok(Entrega::Modulo(concedente.usb(usb)));
            }
            otro => return Ok(Entrega::Igual(otro)),
        };
        if let Ok(copia) = aparato.duplicar() {
            let mut m = manijas.tomar();
            m.retain(|(n, _)| *n != id);
            m.push((id, copia));
        }
        let nombres: Vec<String> = core::iter::once(aparato.hid())
            .chain(aparato.info().compatibles())
            .filter(|i| !i.is_empty())
            .map(String::from)
            .collect();
        let ids: Vec<&str> = nombres.iter().map(String::as_str).collect();
        if !concedente.pide(&ids) {
            return Ok(Entrega::Igual(Obtenido::Acpi(aparato, testigo)));
        }
        let local = Box::new(Local::nuevo(aparato, Some(testigo), Arc::clone(&concedente.gpio)));
        Ok(Entrega::Modulo(concedente.conceder(local, &ids)))
    })
}

/// Si la lista del administrador ya trae un BMC, por el ACPI o por PCI.
fn hay_bmc(administrador: &Administrador) -> bool {
    let Ok((lista, _)) = administrador.listar() else { return false };
    lista.iter().any(|e| {
        (e.es_pci() && (e.clase, e.subclase) == (0x0c, 0x07))
            || administrador.identidad(e).is_ok_and(|i| i.textos.iter().any(|t| t == "IPI0001"))
    })
}

impl Estado {
    fn nuevo(piezas: Piezas, puerto: Puerto, cola: Arc<Cola>) -> Result<Estado, Fallo> {
        let manijas_gestor: Manijas = Arc::new(Mutex::new(Vec::new()));
        let para_entregar = piezas.acpi.as_ref().and_then(|a| a.duplicar_igual().ok()).map(Recurso::desde_manija);
        let concedente = Arc::new(Concedente {
            catalogo: Arc::clone(&piezas.catalogo),
            gpio: Arc::clone(&piezas.gpio),
            acpi: para_entregar,
            memoria: piezas.memoria,
            puertos: piezas.puertos,
        });
        let ajustes = Ajustes {
            servicio: "plataforma",
            que: "la plataforma",
            base: 0,
            politica: Politica::CRECIENTE,
            gpio: Arc::clone(&piezas.gpio),
            vecino_propio: piezas.vecino_propio,
            entregar: Some(entregar(Arc::clone(&concedente), Arc::clone(&manijas_gestor))),
        };
        let gestor = Gestor::nuevo(ajustes, &puerto, Some(piezas.administrador), Some(Arc::clone(&piezas.catalogo)), &MODULOS)
            .con("al crear el gestor de aparatos")?;
        Ok(Estado {
            puerto,
            cola,
            gestor,
            catalogo: piezas.catalogo,
            gpio: piezas.gpio,
            acpi: piezas.acpi,
            concedente,
            hijos: hijos::Hijos::nuevos(piezas.publicador, CLAVE_HIJOS),
            nombres: Vec::new(),
            equipos: Vec::new(),
            siguiente_equipo: 1,
            propios: Vec::new(),
            listos: Arc::new(Mutex::new(Vec::new())),
            manijas_gestor,
            manijas_propias: Vec::new(),
            control: Control::default(),
            clientes: Vec::new(),
            siguiente_cliente: CLAVE_CLIENTES,
            contextos: Vec::new(),
            suscriptores: Vec::new(),
            brillos: Vec::new(),
            baterias: Vec::new(),
            cuidados: Vec::new(),
            proxima_vuelta: i64::MAX,
            proximas_baterias: i64::MAX,
            notas: VecDeque::new(),
        })
    }

    fn anotar(&mut self, linea: String) {
        if self.notas.len() >= NOTAS {
            self.notas.pop_front();
        }
        self.notas.push_back(linea);
    }

    fn avisar_fallo(&mut self, linea: String) {
        eprintln!("plataforma: {}", linea);
        self.anotar(linea);
    }

    fn difundir(&mut self, aviso: &Aviso) {
        let datos = protocolo::armar_aviso(aviso);
        // Lo que pasa en un lector de huella solo lo oye quien las maneja.
        let de_huella = matches!(aviso, Aviso::Parte(_, Novedad::Huella(_)));
        self.suscriptores.retain_mut(|(huellas, b)| (de_huella && !*huellas) || b.enviar(&datos) != Err(Error::ParCerrado));
    }

    // --- Bucle ----------------------------------------------------------------------------------

    fn bucle(&mut self) -> i64 {
        let cambios = self.gestor.descubrir();
        self.cambios(cambios);
        self.buscar_propios();
        loop {
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_BUZONES, self.suscriptores.iter_mut().map(|s| &mut s.1));
            match self.puerto.esperar_varios(64, self.plazo()) {
                Ok(paquetes) => {
                    for p in &paquetes {
                        self.atender(p);
                    }
                }
                Err(Error::Interrumpido | Error::PlazoVencido) => {}
                Err(e) => {
                    eprintln!("plataforma: PuertoEsperar falló: {} ({:?}); el hilo termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            self.vencidos();
            self.soltar_ausentes();
        }
    }

    fn plazo(&self) -> i64 {
        let equipos = self.equipos.iter().filter_map(|e| e.usar(|c| Ok(c.proximo_plazo())).ok());
        let cuidados = self.cuidados.iter().map(|c| c.2);
        equipos
            .chain(cuidados)
            .chain([self.gestor.proximo_plazo(), self.proxima_vuelta, self.proximas_baterias])
            .min()
            .unwrap_or(i64::MAX)
    }

    fn vencidos(&mut self) {
        let ahora = monotonico();
        if self.gestor.proximo_plazo() <= ahora {
            let cambios = self.gestor.vencer();
            self.cambios(cambios);
        }
        for i in 0..self.equipos.len() {
            let sucesos = self.equipos[i].usar(|c| Ok((c.proximo_plazo() <= ahora).then(|| c.vencer())));
            if let Ok(Some(s)) = sucesos {
                self.procesar(i, s);
                // Al vencer puede haber aparecido un aparato suyo.
                self.publicar_hijos(i);
            }
        }
        for n in 0..self.cuidados.len() {
            let (id, plazo, cuando) = self.cuidados[n];
            if cuando > ahora {
                continue;
            }
            self.cuidados[n].2 = ahora.saturating_add(i64::from(plazo.max(3) / 3) * SEGUNDO);
            if let Err(f) = self.ordenar(id, Orden::Vigilante(OrdenVigilante::Latir)) {
                self.avisar_fallo(format!("no se pudo dar el latido del vigilante: {}", f));
            }
        }
        if self.proxima_vuelta <= ahora {
            self.vuelta();
        }
        if self.proximas_baterias <= ahora {
            let ids = self.de_clase(Clase::Bateria);
            self.proximas_baterias = if ids.is_empty() { i64::MAX } else { ahora.saturating_add(BATERIAS_NS) };
            for id in ids {
                self.mirar_bateria(id);
            }
        }
    }

    fn atender(&mut self, p: &Paquete) {
        match p.clave {
            CLAVE_COLA => return self.atender_cola(),
            CLAVE_LISTOS => return self.atender_listos(),
            // `vaciar_buzones` se encarga antes de la próxima espera.
            CLAVE_BUZONES => return,
            c if self.hijos.es_suya(c) => return self.atender_hijo(c),
            c if (CLAVE_CLIENTES..CLAVE_PROPIOS).contains(&c) => return self.atender_cliente(c),
            c if c >= CLAVE_PROPIOS => {
                let n = c - CLAVE_PROPIOS;
                let origen = Origen::Propio((n / u64::from(POR_APARATO)) as u32);
                return self.avisar_equipo(origen, (n % u64::from(POR_APARATO)) as u32, p);
            }
            _ => {}
        }
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => self.avisar_equipo(Origen::Gestor(id), numero, p),
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.cambios(cambios);
            }
            Clave::Ajena => {}
        }
    }

    fn avisar_equipo(&mut self, origen: Origen, numero: u32, p: &Paquete) {
        let Some(i) = self.equipos.iter().position(|e| e.origen == origen) else { return };
        if let Ok(s) = self.equipos[i].usar(|c| Ok(c.atender(numero, p))) {
            self.procesar(i, s);
        }
        self.publicar_hijos(i);
    }

    /// Publica y retira lo que el equipo ofrece ahora y entrega sus informes.
    fn publicar_hijos(&mut self, i: usize) {
        let Some(e) = self.equipos.get(i) else { return };
        let numero = e.numero;
        let Ok((hay, informes)) = e.usar(|c| Ok((c.hijos(), c.hijo_informes()))) else { return };
        for t in self.hijos.poner_al_dia(&self.puerto, numero, &hay) {
            self.avisar_fallo(t);
        }
        self.hijos.informar(numero, informes);
    }

    fn atender_hijo(&mut self, clave: u64) {
        for p in self.hijos.atender(&self.puerto, clave) {
            let Some(i) = self.equipos.iter().position(|e| e.numero == p.equipo) else { continue };
            let resultado = self.equipos[i].usar(|c| c.hijo_pedir(p.hijo, &p.pedido));
            self.hijos.responder(p.equipo, p.hijo, &p.pedido, resultado);
            self.publicar_hijos(i);
        }
    }

    // --- Aparatos -------------------------------------------------------------------------------

    fn cambios(&mut self, cambios: Vec<Cambio<Plataforma>>) {
        for cambio in cambios {
            match cambio {
                Cambio::Nuevo(n) => {
                    // Los WMI se eligen por sus GUID: van por `buscar_propios`.
                    if n.identidad.textos.iter().any(|t| t == hallazgo::ID_WMI) {
                        self.gestor.descartar(n.id);
                        continue;
                    }
                    let nombre = String::from(n.entrada.nombre());
                    self.nombres.retain(|x| x.0 != n.id);
                    self.nombres.push((n.id, nombre.clone()));
                    let mas = self.gestor.adoptar(&n, &nombre);
                    self.cambios(mas);
                }
                Cambio::Arrancado { id, controlador, notas } => {
                    for nota in notas {
                        self.anotar(nota);
                    }
                    let nombre = self.nombres.iter().find(|x| x.0 == id).map_or_else(|| format!("aparato {}", id), |x| x.1.clone());
                    self.poner(Origen::Gestor(id), nombre, controlador);
                }
                Cambio::Soltar { id } => {
                    self.retirar(Origen::Gestor(id));
                    if let Some(c) = self.gestor.soltado(id) {
                        self.cambios(alloc::vec![c]);
                    }
                }
                Cambio::Quitado { id } => self.retirar(Origen::Gestor(id)),
                Cambio::Nota { texto, .. } => self.anotar(texto),
            }
        }
    }

    /// Lo que no sale de la lista del administrador (`hallazgo`): una vez.
    fn buscar_propios(&mut self) {
        let Some(acpi) = &self.acpi else {
            self.avisar_fallo(String::from("sin el recurso del ACPI: no habrá brillo, zonas térmicas ni WMI"));
            return;
        };
        let mut notas = Vec::new();
        let mut hallados = hallazgo::aparatos(acpi, &self.gpio, &mut notas);
        hallados.extend(hallazgo::zonas(acpi, &mut notas));
        let placa = chipset::Placa {
            acpi,
            memoria: self.concedente.memoria.as_ref(),
            puertos: self.concedente.puertos.as_ref(),
            hay_bmc: self.gestor.administrador().is_some_and(hay_bmc),
        };
        hallados.extend(chipset::buscar(&placa, &mut notas));
        hallados.extend(self.concedente.equipo(&mut notas));
        for n in notas {
            self.avisar_fallo(n);
        }
        for (numero, mut h) in hallados.into_iter().enumerate() {
            let numero = numero as u32;
            h = self.concedente.wmi(h);
            let candidato = match self.catalogo.candidatos(&h.identidad) {
                Ok(c) => c.into_iter().next().filter(|c| c.familia == Plataforma::NOMBRE),
                Err(f) => {
                    self.avisar_fallo(format!("{}: no se sabe qué controlador le toca: {}", h.nombre, f));
                    continue;
                }
            };
            let Some(candidato) = candidato else {
                self.anotar(format!("{}: el catálogo no tiene controlador para {}", h.nombre, h.identidad.describir()));
                continue;
            };
            let avisos = match Avisos::nuevos(&self.puerto, CLAVE_PROPIOS + u64::from(numero) * u64::from(POR_APARATO)) {
                Ok(a) => a,
                Err(f) => {
                    self.avisar_fallo(format!("{}: {}", h.nombre, f));
                    continue;
                }
            };
            if let Some(m) = h.manija {
                self.manijas_propias.push((numero, m));
            }
            let pedido = Pedido { nombre: h.nombre.clone(), candidato, identidad: h.identidad, aparato: h.aparato, avisos };
            let listos = Arc::clone(&self.listos);
            let puerto = match self.puerto.duplicar_igual() {
                Ok(m) => Puerto::desde_manija(m),
                Err(e) => {
                    self.avisar_fallo(format!("{}: ManijaDuplicar del puerto: {} ({:?})", h.nombre, e.nombre(), e));
                    continue;
                }
            };
            let lanzado = arrancar_aparte_con::<Plataforma>(
                Arc::clone(&self.catalogo),
                &MODULOS,
                &h.nombre,
                move || Ok(pedido),
                move |resultado| {
                    listos.tomar().push((numero, resultado));
                    if let Err(e) = puerto.encolar_usuario(CLAVE_LISTOS, [0; 4]) {
                        eprintln!("plataforma: no se pudo avisar que arrancó un controlador: {} ({:?})", e.nombre(), e);
                    }
                },
            );
            match lanzado {
                Ok(()) => self.propios.push((numero, h.nombre)),
                Err(f) => self.avisar_fallo(format!("{}: no se pudo empezar a arrancar: {}", h.nombre, f)),
            }
        }
    }

    fn atender_listos(&mut self) {
        let listos = core::mem::take(&mut *self.listos.tomar());
        for (numero, resultado) in listos {
            let Some(i) = self.propios.iter().position(|(n, _)| *n == numero) else { continue };
            let (_, nombre) = self.propios.swap_remove(i);
            match resultado {
                Ok(c) => self.poner(Origen::Propio(numero), nombre, c),
                Err(f) => self.avisar_fallo(format!("{}: el controlador no arrancó:\n{}", nombre, f)),
            }
        }
    }

    fn poner(&mut self, origen: Origen, nombre: String, controlador: Cargado<Plataforma>) {
        let numero = self.siguiente_equipo;
        // Los números no se repiten mientras el proceso vive (65535 alcanzan).
        self.siguiente_equipo = (self.siguiente_equipo % 0xffff) + 1;
        let partes = controlador.partes();
        let rescates = controlador.rescate();
        if !rescates.is_empty() {
            let listo = match origen {
                Origen::Gestor(id) => {
                    let m = self.manijas_gestor.tomar();
                    rescate::registrar(numero, &rescates, m.iter().find(|(n, _)| *n == id).map(|(_, a)| a), self.acpi.as_ref())
                }
                Origen::Propio(n) => {
                    rescate::registrar(numero, &rescates, self.manijas_propias.iter().find(|(x, _)| *x == n).map(|(_, a)| a), self.acpi.as_ref())
                }
            };
            if !listo {
                self.avisar_fallo(format!("{}: parte de su rescate no se pudo preparar", nombre));
            }
        }
        let equipo = Equipo {
            numero,
            origen,
            nombre,
            partes: partes.clone(),
            controlador: Arc::new(Mutex::new(controlador)),
            ocupado: Arc::new(AtomicBool::new(false)),
        };
        self.equipos.push(equipo);
        for p in partes {
            let id = (numero << 16) | u32::from(p.id);
            match p.clase {
                Clase::Ventilador => {
                    let ruta = if p.ruta.is_empty() { String::new() } else { normal(&p.ruta) };
                    self.control.agregar(id, ruta);
                }
                Clase::Zona => self.mirar_zona(id),
                Clase::BrilloPantalla | Clase::LuzTeclado => {
                    if let Ok(Lectura::Brillo(b)) = self.leer(id) {
                        self.brillos.push((id, b.actual));
                    }
                }
                Clase::Bateria => self.proximas_baterias = 0,
                _ => {}
            }
            self.difundir(&Aviso::Aparecio(id));
        }
        self.publicar_hijos(self.equipos.len() - 1);
        self.proxima_vuelta = 0;
    }

    fn retirar(&mut self, origen: Origen) {
        let Some(i) = self.equipos.iter().position(|e| e.origen == origen) else { return };
        let equipo = self.equipos.remove(i);
        let numero = equipo.numero;
        self.hijos.retirar_equipo(&self.puerto, numero);
        rescate::quitar(numero);
        self.control.quitar(|id| id >> 16 == numero);
        self.contextos.retain(|c| c.1 >> 16 != numero);
        self.brillos.retain(|b| b.0 >> 16 != numero);
        self.baterias.retain(|b| b.0 >> 16 != numero);
        self.cuidados.retain(|c| c.0 >> 16 != numero);
        if let Origen::Gestor(id) = origen {
            self.manijas_gestor.tomar().retain(|(n, _)| *n != id);
        }
        for p in &equipo.partes {
            self.difundir(&Aviso::SeFue((numero << 16) | u32::from(p.id)));
        }
        self.proxima_vuelta = 0;
    }

    fn soltar_ausentes(&mut self) {
        let ausentes: Vec<Origen> =
            self.equipos.iter().filter(|e| e.usar(|c| Ok(c.ausente())).is_ok_and(|a| a)).map(|e| e.origen).collect();
        for origen in ausentes {
            self.retirar(origen);
            if let Origen::Gestor(id) = origen
                && let Some(c) = self.gestor.soltado(id)
            {
                self.cambios(alloc::vec![c]);
            }
        }
    }

    // --- Partes ---------------------------------------------------------------------------------

    fn parte(&self, id: u32) -> Result<(usize, IdParte, Clase), Fallo> {
        let (numero, parte) = (id >> 16, id as u16);
        self.equipos
            .iter()
            .enumerate()
            .find(|(_, e)| e.numero == numero)
            .and_then(|(i, e)| e.partes.iter().find(|p| p.id == parte).map(|p| (i, parte, p.clase)))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una parte {}.{}", numero, parte)))
    }

    fn de_clase(&self, clase: Clase) -> Vec<u32> {
        let de = |e: &Equipo| e.partes.iter().filter(|p| p.clase == clase).map(|p| (e.numero << 16) | u32::from(p.id)).collect::<Vec<_>>();
        self.equipos.iter().flat_map(de).collect()
    }

    fn leer(&self, id: u32) -> Result<Lectura, Fallo> {
        let (i, parte, _) = self.parte(id)?;
        self.equipos[i].usar(|c| c.leer(parte))
    }

    fn ordenar(&mut self, id: u32, orden: Orden) -> Result<Respuesta, Fallo> {
        let (i, parte, clase) = self.parte(id)?;
        if let Orden::Ventilador(mando) = orden {
            // Lo que pide el usuario entra en la cuenta con lo que piden las zonas.
            let pedido = match mando {
                Mando::Fijo(p) => Some(PedidoVentilador::Fijo(p.min(100))),
                Mando::Firmware => None,
            };
            if !self.control.pedir(id, pedido) {
                return Err(Fallo::nuevo(Causa::Argumento, "esa parte no es un ventilador"));
            }
            self.proxima_vuelta = 0;
            return Ok(Respuesta::Hecho);
        }
        let brillo = match orden {
            Orden::Brillo(v) if matches!(clase, Clase::BrilloPantalla | Clase::LuzTeclado) => Some(v),
            _ => None,
        };
        let r = self.equipos[i].usar(|c| c.ordenar(parte, orden))?;
        if let Some(v) = brillo {
            self.ver_brillo(id, v);
        }
        Ok(r)
    }

    fn ver_brillo(&mut self, id: u32, valor: u32) {
        match self.brillos.iter_mut().find(|b| b.0 == id) {
            Some(b) => b.1 = valor,
            None => self.brillos.push((id, valor)),
        }
    }

    /// Las teclas de brillo. Hay firmware que ya lo cambia solo: entonces no se
    /// toca.
    fn paso_brillo(&mut self, id: u32, novedad: &Novedad) {
        let Ok(Lectura::Brillo(b)) = self.leer(id) else { return };
        let visto = self.brillos.iter().find(|x| x.0 == id).map(|x| x.1);
        if visto.is_some_and(|v| v != b.actual) {
            self.ver_brillo(id, b.actual);
            return;
        }
        let nuevo = match novedad {
            Novedad::SubirBrillo => b.paso(true),
            Novedad::BajarBrillo => b.paso(false),
            Novedad::CiclarBrillo => {
                if b.niveles.iter().all(|n| *n <= b.actual) {
                    b.niveles.iter().copied().min()
                } else {
                    b.paso(true)
                }
            }
            Novedad::BrilloMinimo => b.niveles.iter().copied().min(),
            _ => None,
        };
        if let Some(n) = nuevo.filter(|n| *n != b.actual)
            && let Err(f) = self.ordenar(id, Orden::Brillo(n))
        {
            self.avisar_fallo(format!("no se pudo cambiar el brillo: {}", f));
        }
    }

    fn mirar_zona(&mut self, id: u32) {
        match self.leer(id) {
            Ok(Lectura::Zona(z)) => self.control.zona(id, z),
            // Sin poder leerla, lo que ya pedía sigue encendido al máximo.
            _ => self.control.zona(id, Zona::default()),
        }
    }

    fn temperatura(&self, id: u32) -> Temperatura {
        let entera = |v: i64| i32::try_from(v).ok();
        match self.leer(id) {
            Ok(Lectura::Sensor(s)) if s.magnitud == Magnitud::Temperatura => {
                Temperatura { actual_mc: s.valor.and_then(entera), critica_mc: s.critico.and_then(entera) }
            }
            Ok(Lectura::Zona(z)) => Temperatura { actual_mc: z.temperatura_mc, critica_mc: z.critica_mc },
            Ok(Lectura::Bateria(b)) => Temperatura { actual_mc: b.temperatura_mc, critica_mc: None },
            _ => Temperatura::default(),
        }
    }

    /// Lee lo que hace falta y manda a cada ventilador lo que le toca.
    fn vuelta(&mut self) {
        let mut temperaturas = Vec::new();
        for id in self.control.por_leer() {
            if matches!(self.parte(id), Ok((_, _, Clase::Zona))) {
                self.mirar_zona(id);
            }
            temperaturas.push((id, self.temperatura(id)));
        }
        let cambios = self.control.decidir(|id| temperaturas.iter().find(|t| t.0 == id).map_or_else(Temperatura::default, |t| t.1));
        for (id, valor) in cambios {
            let mando = valor.map_or(Mando::Firmware, Mando::Fijo);
            let hecho = self.parte(id).and_then(|(i, parte, _)| self.equipos[i].usar(|c| c.ordenar(parte, Orden::Ventilador(mando))));
            match hecho {
                Ok(_) => self.control.aplicado(id, valor),
                Err(f) => self.avisar_fallo(format!("ventilador {}.{}: {}", id >> 16, id & 0xffff, f)),
            }
        }
        self.proxima_vuelta = if self.control.vigila() { monotonico().saturating_add(VUELTA_NS) } else { i64::MAX };
    }

    fn mirar_bateria(&mut self, id: u32) {
        let Ok(Lectura::Bateria(b)) = self.leer(id) else { return };
        let Some(porciento) = b.porcentaje() else { return };
        let i = match self.baterias.iter().position(|x| x.0 == id) {
            Some(i) => i,
            None => {
                self.baterias.push((id, 0, 0));
                self.baterias.len() - 1
            }
        };
        let descarga = b.presente && b.estado == EstadoCarga::Descargando;
        let nivel = match () {
            () if !descarga => 0,
            () if b.critica || porciento <= CRITICA => 2,
            () if porciento <= BAJA => 1,
            () => 0,
        };
        let avisado = self.baterias[i].1;
        // Se rearma al cargar o al pasar con holgura del nivel bajo.
        self.baterias[i].1 = if !descarga || (nivel == 0 && porciento > BAJA + 2) { 0 } else { nivel.max(avisado) };
        if nivel > avisado {
            let critica = nivel == 2;
            eprintln!("plataforma: batería {}: queda {} %", if critica { "crítica" } else { "baja" }, porciento);
            self.difundir(&Aviso::BateriaBaja { parte: id, porciento, critica });
        }
        // Que la batería avise sola al cruzar el siguiente nivel.
        let punto = b.llena.or(b.diseno).map(|llena| {
            let en = if porciento > BAJA { BAJA } else { CRITICA };
            (u64::from(llena) * u64::from(en) / 100) as u32
        });
        if let Some(punto) = punto.filter(|p| *p != self.baterias[i].2) {
            self.baterias[i].2 = punto;
            // No toda batería lo admite: el repaso periódico queda igual.
            let _ = self.ordenar(id, Orden::AvisoBateria(punto));
        }
    }

    fn procesar(&mut self, i: usize, sucesos: Vec<Suceso>) {
        let Some(numero) = self.equipos.get(i).map(|e| e.numero) else { return };
        for s in sucesos {
            let id = (numero << 16) | u32::from(s.parte);
            let clase = self.parte(id).ok().map(|p| p.2);
            match (&s.que, clase) {
                (Novedad::Cambio, Some(Clase::Zona)) => self.proxima_vuelta = 0,
                (Novedad::Cambio, Some(Clase::Bateria | Clase::Fuente)) => self.proximas_baterias = 0,
                (Novedad::Cambio, Some(Clase::BrilloPantalla | Clase::LuzTeclado)) => {
                    if let Ok(Lectura::Brillo(b)) = self.leer(id) {
                        self.ver_brillo(id, b.actual);
                    }
                }
                (
                    Novedad::SubirBrillo | Novedad::BajarBrillo | Novedad::CiclarBrillo | Novedad::BrilloMinimo,
                    Some(Clase::BrilloPantalla),
                ) => self.paso_brillo(id, &s.que),
                (Novedad::Fallo(t), _) => {
                    let t = format!("{}.{}: {}", numero, s.parte, t);
                    self.avisar_fallo(t);
                }
                _ => {}
            }
            self.difundir(&Aviso::Parte(id, s.que));
        }
    }

    // --- Dormir ---------------------------------------------------------------------------------

    fn dormir(&mut self) {
        self.gestor.dormir();
        for id in self.control.soltar_todos() {
            let hecho = self.parte(id).and_then(|(i, p, _)| self.equipos[i].usar(|c| c.ordenar(p, Orden::Ventilador(Mando::Firmware))));
            if let Err(f) = hecho {
                self.avisar_fallo(format!("al dormir, el ventilador {}.{} no volvió al firmware: {}", id >> 16, id & 0xffff, f));
            }
        }
        // El último brillo, para reponerlo.
        for id in self.de_clase(Clase::BrilloPantalla).into_iter().chain(self.de_clase(Clase::LuzTeclado)) {
            if let Ok(Lectura::Brillo(b)) = self.leer(id) {
                self.ver_brillo(id, b.actual);
            }
        }
        let mut notas = Vec::new();
        for e in &self.equipos {
            // Con una orden larga en curso, espera a que termine.
            notas.extend(e.controlador.tomar().suspender());
        }
        for n in notas {
            self.anotar(n);
        }
        self.gestor.dormidos();
        self.proxima_vuelta = i64::MAX;
        self.proximas_baterias = i64::MAX;
    }

    fn despertar(&mut self) -> AlDespertar {
        self.gestor.despertar();
        let mut r = AlDespertar::default();
        let mut fallados = Vec::new();
        let mut notas = Vec::new();
        for e in &self.equipos {
            let mut c = e.controlador.tomar();
            match c.reanudar() {
                Ok(x) => {
                    if x.retomado {
                        r.retomados = r.retomados.saturating_add(1);
                    }
                    notas.extend(x.notas);
                }
                Err(f) => {
                    r.fallidos = r.fallidos.saturating_add(1);
                    fallados.push((e.origen, format!("{}: no se pudo reanudar: {}", e.nombre, f)));
                }
            }
        }
        for n in notas {
            self.anotar(n);
        }
        for (origen, texto) in fallados {
            self.avisar_fallo(texto);
            self.retirar(origen);
            if let Origen::Gestor(id) = origen
                && let Some(c) = self.gestor.soltado(id)
            {
                self.cambios(alloc::vec![c]);
            }
        }
        for (id, valor) in self.brillos.clone() {
            if let Err(f) = self.ordenar(id, Orden::Brillo(valor)) {
                self.avisar_fallo(format!("no se pudo reponer el brillo: {}", f));
            }
        }
        self.proxima_vuelta = 0;
        self.proximas_baterias = 0;
        r
    }

    // --- Lo que llega del servicio y de los clientes ----------------------------------------------

    fn atender_cola(&mut self) {
        loop {
            let pedido = self.cola.tomar().as_mut().and_then(VecDeque::pop_front);
            match pedido {
                None => return,
                Some(DeServicio::Dormir(e)) => {
                    self.dormir();
                    e.dar(());
                }
                Some(DeServicio::Despertar(e)) => {
                    let r = self.despertar();
                    e.dar(r);
                }
                Some(DeServicio::Describir(e)) => e.dar(self.describir()),
                Some(DeServicio::Orden(linea, r)) => self.orden_texto(&linea, r),
                Some(DeServicio::Conectar(canal, huellas)) => {
                    let clave = self.siguiente_cliente;
                    match self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
                        Ok(()) => {
                            self.siguiente_cliente += 1;
                            self.clientes.push((clave, canal, huellas));
                        }
                        Err(e) => self.avisar_fallo(format!("no se pudo observar una conexión: {} ({:?})", e.nombre(), e)),
                    }
                }
            }
        }
    }

    fn partes(&self) -> Vec<ParteEquipo> {
        let de = |e: &Equipo| {
            e.partes
                .iter()
                .map(|p| ParteEquipo { id: (e.numero << 16) | u32::from(p.id), clase: p.clase, nombre: p.nombre.clone(), aparato: e.nombre.clone() })
                .collect::<Vec<_>>()
        };
        self.equipos.iter().flat_map(de).collect()
    }

    fn atender_cliente(&mut self, clave: u64) {
        loop {
            let Some(i) = self.clientes.iter().position(|c| c.0 == clave) else { return };
            let p = match self.clientes[i].1.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido | Error::Interrumpido) => continue,
                Err(_) => {
                    let _ = self.puerto.cancelar_espera(clave);
                    let (_, _, huellas) = self.clientes.remove(i);
                    self.soltar_contextos(clave);
                    if huellas {
                        self.cortar_huellas();
                    }
                    return;
                }
            };
            let canal = match self.clientes[i].1.duplicar_igual() {
                Ok(m) => Canal::desde_manija(m),
                Err(e) => {
                    self.avisar_fallo(format!("ManijaDuplicar de una conexión: {} ({:?})", e.nombre(), e));
                    return;
                }
            };
            let (id, datos, mut manijas) = (p.id, p.datos, p.manijas);
            let mut l = Lector::nuevo(&datos);
            let huellas = self.clientes[i].2;
            let adjunto = manijas.pop().filter(|m| m.tipo == Some(TipoObjeto::Canal)).map(|m| m.manija);
            let resultado = self.peticion((clave, huellas), &mut l, adjunto, &canal, id);
            if let Some(r) = resultado {
                contestar(&canal, id, r);
            }
        }
    }

    /// `None`: la contesta otro hilo.
    fn peticion(
        &mut self,
        (clave, huellas): (u64, bool),
        l: &mut Lector<'_>,
        adjunto: Option<Manija>,
        canal: &Canal,
        id: u32,
    ) -> Option<Result<Contenido, Fallo>> {
        Some(match l.u32() {
            Ok(protocolo::operacion::LISTAR) => {
                let mut e = Escritor::nuevo();
                protocolo::escribir_partes(&mut e, &self.partes());
                Ok((e.terminar(), None))
            }
            Ok(protocolo::operacion::LEER) => (|| -> Result<Contenido, Fallo> {
                let lectura = self.leer(l.u32()?)?;
                let mut e = Escritor::nuevo();
                protocolo::escribir_lectura(&mut e, &lectura);
                Ok((e.terminar(), None))
            })(),
            Ok(protocolo::operacion::ORDENAR) => {
                let pedido = l.u32().and_then(|parte| Ok((parte, protocolo::leer_orden(l)?)));
                match pedido {
                    Ok((parte, orden @ (Orden::Tpm(_) | Orden::Ipmi { .. }))) => return self.orden_larga(parte, orden, canal, id).err().map(Err),
                    Ok((parte, Orden::Acelerador(o))) => self.acelerador(clave, parte, o).map(respuesta),
                    Ok((_, Orden::Huella(_))) if !huellas => Err(sin_huellas()),
                    Ok((parte, orden)) => self.ordenar(parte, orden).map(respuesta),
                    Err(f) => Err(f),
                }
            }
            Ok(protocolo::operacion::SUSCRIBIR) => match adjunto {
                Some(m) => {
                    self.suscriptores.push((huellas, Buzon::nuevo(Canal::desde_manija(m))));
                    Ok((Vec::new(), None))
                }
                None => Err(Fallo::nuevo(Causa::Argumento, "para suscribirse va un canal adjunto")),
            },
            Ok(protocolo::operacion::CURVA) => self.leer_curva(l).map(|()| (Vec::new(), None)),
            Ok(n) => Err(Fallo::no_soportado(&format!("la operación {}", n))),
            Err(f) => Err(f),
        })
    }

    /// Una orden de acelerador de una conexión: solo sobre sus contextos.
    fn acelerador(&mut self, clave: u64, parte: u32, orden: OrdenAcelerador) -> Result<Respuesta, Fallo> {
        let contexto = match orden {
            OrdenAcelerador::CrearContexto | OrdenAcelerador::CrearContextoColumnas { .. } => None,
            OrdenAcelerador::DestruirContexto { contexto }
            | OrdenAcelerador::Reservar { contexto, .. }
            | OrdenAcelerador::ReservarEn { contexto, .. }
            | OrdenAcelerador::Liberar { contexto, .. }
            | OrdenAcelerador::CrearCola { contexto, .. }
            | OrdenAcelerador::DestruirCola { contexto, .. }
            | OrdenAcelerador::Enviar { contexto, .. }
            | OrdenAcelerador::Cancelar { contexto, .. }
            | OrdenAcelerador::ConfigurarUnidad { contexto, .. }
            | OrdenAcelerador::Ejecutar { contexto, .. } => Some(contexto),
        };
        if let Some(c) = contexto
            && !self.contextos.contains(&(clave, parte, c))
        {
            return Err(Fallo::nuevo(Causa::Rechazado, "ese contexto no es de esta conexión"));
        }
        let r = self.ordenar(parte, Orden::Acelerador(orden))?;
        match (orden, &r) {
            (OrdenAcelerador::CrearContexto | OrdenAcelerador::CrearContextoColumnas { .. }, Respuesta::Id(c)) => {
                self.contextos.push((clave, parte, *c));
            }
            (OrdenAcelerador::DestruirContexto { contexto }, _) => self.contextos.retain(|x| *x != (clave, parte, contexto)),
            _ => {}
        }
        Ok(r)
    }

    /// Quien manejaba las huellas se fue: los lectores dejan de esperar dedos.
    fn cortar_huellas(&mut self) {
        for id in self.de_clase(Clase::Huella) {
            if let Err(f) = self.ordenar(id, Orden::Huella(OrdenHuella::Cancelar)) {
                self.avisar_fallo(format!("no se canceló la lectura de huella de {}.{}: {}", id >> 16, id & 0xffff, f));
            }
        }
    }

    /// Destruye los contextos de una conexión que se fue.
    fn soltar_contextos(&mut self, clave: u64) {
        let suyos: Vec<(u32, u32)> = self.contextos.iter().filter(|c| c.0 == clave).map(|c| (c.1, c.2)).collect();
        self.contextos.retain(|c| c.0 != clave);
        for (parte, contexto) in suyos {
            let orden = Orden::Acelerador(OrdenAcelerador::DestruirContexto { contexto });
            if let Err(f) = self.ordenar(parte, orden) {
                self.avisar_fallo(format!("al irse un cliente, su contexto {} no se destruyó: {}", contexto, f));
            }
        }
    }

    fn leer_curva(&mut self, l: &mut Lector<'_>) -> Result<(), Fallo> {
        let ventilador = l.u32()?;
        if !l.logico()? {
            return self.poner_curva(ventilador, None);
        }
        let sensor = l.u32()?;
        let cuantos = l.u32()?.min(64);
        let mut puntos = Vec::new();
        for _ in 0..cuantos {
            puntos.push((l.u32()? as i32, l.u8()?));
        }
        self.poner_curva(ventilador, Some(Curva { sensor, puntos }))
    }

    fn poner_curva(&mut self, ventilador: u32, curva: Option<Curva>) -> Result<(), Fallo> {
        let pedido = match curva {
            None => None,
            Some(mut c) => {
                if !c.preparar() {
                    return Err(Fallo::nuevo(Causa::Argumento, "una curva tiene de 1 a 16 puntos, de 0 a 100"));
                }
                if self.temperatura(c.sensor).actual_mc.is_none() {
                    return Err(Fallo::nuevo(Causa::Argumento, "el sensor de la curva no da una temperatura"));
                }
                Some(PedidoVentilador::Curva(c))
            }
        };
        if !self.control.pedir(ventilador, pedido) {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no es un ventilador"));
        }
        self.proxima_vuelta = 0;
        Ok(())
    }

    /// Una orden que puede tardar minutos: en otro hilo, que contesta él.
    fn orden_larga(&mut self, parte: u32, orden: Orden, canal: &Canal, id: u32) -> Result<(), Fallo> {
        let (i, p, _) = self.parte(parte)?;
        let e = &self.equipos[i];
        if e.ocupado.swap(true, Ordering::AcqRel) {
            return Err(Fallo::nuevo(Causa::Lleno, format!("{} está con otra orden", e.nombre)));
        }
        let (controlador, ocupado) = (Arc::clone(&e.controlador), Arc::clone(&e.ocupado));
        let canal = Canal::desde_manija(canal.duplicar_igual().con("ManijaDuplicar de la conexión")?);
        let lanzado = hilo::lanzar("orden de plataforma", move || {
            let r = controlador.tomar().ordenar(p, orden);
            ocupado.store(false, Ordering::Release);
            contestar(&canal, id, r.map(respuesta));
            0
        });
        match lanzado {
            Ok(_) => Ok(()),
            Err(x) => {
                e.ocupado.store(false, Ordering::Release);
                Err(Fallo::sistema("al crear el hilo de la orden", x))
            }
        }
    }

    // --- Texto ------------------------------------------------------------------------------------

    fn describir(&self) -> String {
        let mut t = String::new();
        for e in &self.equipos {
            t.push_str(&format!("{}: {}\n", e.numero, e.usar(|c| Ok(c.describir())).unwrap_or_else(|f| f.texto)));
            for p in &e.partes {
                t.push_str(&format!("  {}.{} {:?} {}\n", e.numero, p.id, p.clase, p.nombre));
            }
        }
        if t.is_empty() {
            t.push_str("sin controladores en marcha\n");
        }
        for (_, n) in &self.propios {
            t.push_str(&format!("arrancando: {}\n", n));
        }
        t
    }

    fn diario(&self) -> String {
        let mut t = String::new();
        for e in &self.equipos {
            for l in e.usar(|c| Ok(c.diario())).unwrap_or_default() {
                t.push_str(&format!("{}: {}\n", e.nombre, l));
            }
        }
        for n in &self.notas {
            t.push_str(n);
            t.push('\n');
        }
        t
    }

    fn orden_texto(&mut self, linea: &str, responder: Responder) {
        let texto = match self.orden_en_texto(linea) {
            Ok(t) => t,
            Err(f) => f.texto,
        };
        responder.dar(&texto);
    }

    fn orden_en_texto(&mut self, linea: &str) -> Result<String, Fallo> {
        let mut palabras = linea.split_whitespace();
        let orden = palabras.next().unwrap_or("ayuda");
        let resto: Vec<&str> = palabras.collect();
        let mal = || Fallo::nuevo(Causa::Argumento, "no se entiende; «plataforma ayuda» dice cómo se escribe");
        let parte = |t: &str| {
            let (e, p) = t.split_once('.').ok_or_else(mal)?;
            Ok::<u32, Fallo>((e.parse::<u32>().map_err(|_| mal())? << 16) | u32::from(p.parse::<u16>().map_err(|_| mal())?))
        };
        let numero = |t: &str| t.parse::<u32>().map_err(|_| mal());
        let hecho = |r: Respuesta| match r {
            Respuesta::Plantillas(p) => p.iter().map(|x| format!("{} {}\n", x.id, x.nombre)).collect(),
            _ => String::from("hecho"),
        };
        match (orden, resto.as_slice()) {
            ("ayuda", _) => Ok(String::from(AYUDA)),
            ("lista", _) => Ok(self.describir()),
            ("diario", _) => Ok(self.diario()),
            ("leer", [p]) => Ok(format!("{:?}", self.leer(parte(p)?)?)),
            ("brillo" | "teclado", [v]) => {
                let clase = if orden == "brillo" { Clase::BrilloPantalla } else { Clase::LuzTeclado };
                let ids = self.de_clase(clase);
                if ids.is_empty() {
                    return Err(Fallo::no_soportado("no hay un brillo que manejar"));
                }
                for id in ids {
                    let Lectura::Brillo(b) = self.leer(id)? else { continue };
                    let nuevo = match *v {
                        "+" => b.paso(true),
                        "-" => b.paso(false),
                        v => {
                            let tope = b.niveles.iter().copied().max().unwrap_or(0);
                            b.cercano((u64::from(numero(v)?.min(100)) * u64::from(tope) / 100) as u32)
                        }
                    };
                    if let Some(n) = nuevo {
                        self.ordenar(id, Orden::Brillo(n))?;
                    }
                }
                Ok(String::from("hecho"))
            }
            ("ventilador", [p, v]) => {
                let mando = match *v {
                    "firmware" => Mando::Firmware,
                    v => Mando::Fijo(numero(v)?.min(100) as u8),
                };
                self.ordenar(parte(p)?, Orden::Ventilador(mando)).map(hecho)
            }
            ("curva", [p, s, puntos]) => {
                let puntos = puntos
                    .split(',')
                    .map(|par| {
                        let (t, v) = par.split_once(':').ok_or_else(mal)?;
                        let t = i32::try_from(numero(t)?).map_err(|_| mal())?.saturating_mul(1000);
                        Ok((t, numero(v)?.min(100) as u8))
                    })
                    .collect::<Result<_, Fallo>>()?;
                self.poner_curva(parte(p)?, Some(Curva { sensor: parte(s)?, puntos }))?;
                Ok(String::from("hecho"))
            }
            ("perfil", [nombre]) => {
                let perfil = match *nombre {
                    "ahorro" => Perfil::BajoConsumo,
                    "fresco" => Perfil::Fresco,
                    "silencio" => Perfil::Silencioso,
                    "equilibrado" => Perfil::Equilibrado,
                    "equilibrado-rendimiento" => Perfil::EquilibradoRendimiento,
                    "rendimiento" => Perfil::Rendimiento,
                    "personalizado" => Perfil::Personalizado,
                    _ => return Err(mal()),
                };
                let ids = self.de_clase(Clase::Perfil);
                if ids.is_empty() {
                    return Err(Fallo::no_soportado("no hay perfiles de energía del firmware"));
                }
                for id in ids {
                    self.ordenar(id, Orden::Perfil(perfil))?;
                }
                Ok(String::from("hecho"))
            }
            ("limite", [fin]) => {
                let fin = Some(numero(fin)?.min(100) as u8);
                let ids = self.de_clase(Clase::LimiteCarga);
                if ids.is_empty() {
                    return Err(Fallo::no_soportado("no hay límite de carga que poner"));
                }
                for id in ids {
                    self.ordenar(id, Orden::LimiteCarga { inicio: None, fin })?;
                }
                Ok(String::from("hecho"))
            }
            ("vigilante", [p, que, mas @ ..]) => {
                let id = parte(p)?;
                let plazo = mas.first().map(|s| numero(s)).transpose()?;
                let o = match (*que, plazo) {
                    ("armar" | "cuidar", Some(s)) => OrdenVigilante::Armar(s),
                    ("latir", _) => OrdenVigilante::Latir,
                    ("parar", _) => OrdenVigilante::Parar,
                    _ => return Err(mal()),
                };
                self.ordenar(id, Orden::Vigilante(o))?;
                if *que != "latir" {
                    self.cuidados.retain(|c| c.0 != id);
                }
                if let ("cuidar", Some(s)) = (*que, plazo) {
                    self.cuidados.push((id, s, 0));
                }
                Ok(String::from("hecho"))
            }
            ("interruptor", [p, v]) => {
                let v = match *v {
                    "si" => true,
                    "no" => false,
                    _ => return Err(mal()),
                };
                self.ordenar(parte(p)?, Orden::Interruptor(v)).map(hecho)
            }
            ("huella", _) => Err(sin_huellas()),
            _ => Err(mal()),
        }
    }
}

fn sin_huellas() -> Fallo {
    Fallo::nuevo(Causa::Rechazado, "las huellas solo las maneja el servicio de usuarios: orden «huella»")
}

const AYUDA: &str = "lista · diario · leer E.P
brillo N|+|- · teclado N|+|-
ventilador E.P N|firmware · curva E.P SENSOR 40:30,60:60,75:100
perfil ahorro|fresco|silencio|equilibrado|equilibrado-rendimiento|rendimiento|personalizado
limite N
interruptor E.P si|no
vigilante E.P armar S|cuidar S|latir|parar";

/// Los datos de una respuesta y la memoria que la acompaña.
type Contenido = (Vec<u8>, Option<nv::Memoria>);

fn respuesta(r: Respuesta) -> Contenido {
    let mut e = Escritor::nuevo();
    let memoria = protocolo::escribir_respuesta(&mut e, r);
    (e.terminar(), memoria)
}

fn contestar(canal: &Canal, id: u32, r: Result<Contenido, Fallo>) {
    let (estado, mut datos, memoria) = match r {
        Ok((d, m)) => (0i32, d, m),
        Err(f) => {
            let mut texto = f.texto.clone().into_bytes();
            texto.truncate(protocolo::MAXIMO);
            (-(f.error() as i64) as i32, texto, None)
        }
    };
    datos.truncate(protocolo::MAXIMO);
    let mut b = estado.to_le_bytes().to_vec();
    b.append(&mut datos);
    // Quien preguntó se pudo haber ido.
    match memoria {
        Some(m) => {
            let _ = canal.responder_con_manijas(id, &b, alloc::vec![m.en_manija()]);
        }
        None => {
            let _ = canal.responder(id, &b);
        }
    }
}
