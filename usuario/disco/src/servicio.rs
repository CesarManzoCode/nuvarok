//! El servicio: conexiones, peticiones y la lista de discos.
//!
//! Este hilo atiende a los clientes y nunca espera a un disco: cada controlador
//! tiene el suyo (`motor`), que hace los trabajos y avisa cuando terminan, y la
//! memoria de un cliente la fijan los hilos de `fijacion`. Un pedido que se pisa
//! con otro anterior de su conexión que no terminó espera detrás de él.
//!
//! El servicio no escribe en ningún disco por su cuenta: la única forma de que se
//! mande una orden que cambie el medio es que la pida una conexión que no sea de
//! solo lectura (zona protegida `servicio.rs#escribir_sectores`).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::publicado::{BIT_PUBLICADO, codigo_bus};
use administrador::{Cliente as Administrador, EntradaAparato, EventoAparato, RESINCRONIZADO, Suscripcion};
use biblioteca as nv;
use controlador::cargador::Cargado;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::almacenamiento::{
    Ahorro, Almacenamiento, Aviso, ClaseFallo, FalloOrden, IdUnidad, InfoUnidad, Medio, Que, Rango, Respuesta as Resultado, Sentido, TipoUnidad, estado, sabe,
};
use controlador::gestor::{Ajustes, Cambio, Clave, Gestor, Politica};
use controlador::modulo::Familia;
use controlador::remoto::acpi::SinGpio;
use controlador::{Avisos, Con, Fallo};
use disco::{
    EventoDisco, InfoDisco, MAX_BYTES_CRUDA, MAX_BYTES_DATOS, Peticion, RangoSectores, Respuesta, SIN_PARTICION, ahorro, ata, bandera, bytes_de, evento_disco,
    fijar_texto, interrupcion, leer, medio, opciones, operacion, tipo_disco,
};
use nv::canal::{Buzon, ManijaRecibida, Peticion as PeticionCanal};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, evento_aparato, mapeo, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, DominioDma, Error, Memoria, Puerto, Recurso, eprintln};

use crate::a_medias::{AMedias, Clase};
use crate::concesion::Concesionario;
use crate::fijacion::{Fijadores, Hecho, Tarea, Trabajo as Fijar};
use crate::mensajes::{self, Escritor, Lector};
use crate::motor::{self, Arranque, Central, Compartido, Encargo, Fijada, Fruto, Hacer, Origen, Suceso, Trabajo, Unidad};

/// Claves en el puerto del servicio.
const CLAVE_ENERGIA: u64 = 1;
const CLAVE_FIJACION: u64 = 2;
const CLAVE_CENTRAL: u64 = 3;
const CLAVE_APARATOS: u64 = 4;
const CLAVE_SALIDA: u64 = 5;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE: u64 = 16;
/// Las del gestor, donde no llegan las de las conexiones.
const BASE_GESTOR: u64 = 1 << 48;

/// Pedidos sin terminar que se guardan por conexión; el siguiente da `Ocupado`.
const MAX_PENDIENTES: usize = 256;
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "disco";
/// Lo más que se hace esperar a los clientes por los controladores del arranque:
/// menos de lo que un cliente espera su respuesta.
const ESPERA_ARRANQUE: Duracion = Duracion::desde_s(25);
/// Cada cuánto se vuelve a tomar un controlador que falló, y cuántas veces
/// seguidas sin que llegue a arrancar.
const ENTRE_INTENTOS: Duracion = Duracion::desde_s(5);
const MAX_INTENTOS: u32 = 5;
/// Tamaño de página: lo que pide el núcleo para fijar memoria.
pub(crate) const PAGINA: u64 = 4096;

/// Una conexión con un cliente.
struct Conexion {
    clave: u64,
    canal: Canal,
    solo_lectura: bool,
    /// La única unidad que alcanza (`opciones::UNA_UNIDAD`).
    unidad: Option<u32>,
    /// Puede mover el medio aunque sea de solo lectura.
    mueve: bool,
    /// Mientras viva su otro extremo, la conexión sirve: al cerrarse se quita
    /// entera, aunque su cliente esté esperando una respuesta. Con su clave.
    vida: Option<(u64, Canal)>,
    /// Con `opciones::TERMINAR`: sin `vida`, sigue hasta acabar lo empezado.
    a_medias: Option<AMedias>,
    /// Los pedidos sin terminar, en orden de llegada.
    pendientes: Vec<Pendiente>,
}

/// Un pedido que se contesta más tarde.
struct Pendiente {
    numero: u64,
    /// Con qué se responde.
    id: u32,
    cabecera: Peticion,
    clase: Clase,
    acceso: Acceso,
    etapa: Etapa,
    /// La orden cruda que lleva sus datos en memoria del cliente.
    crudo: Vec<u8>,
    /// Qué contestar cuando lo leído esté en la memoria del cliente.
    contesta: Option<(Respuesta, Vec<u8>)>,
}

enum Etapa {
    /// Un hilo de `fijacion` está con su memoria.
    Memoria,
    /// Listo para mandarse, cuando no lo detenga uno anterior.
    Lista(Material),
    /// Lo tiene el hilo de su controlador; `Some`, si lo leído hay que copiarlo
    /// después a la memoria del cliente.
    EnCurso(Option<Memoria>),
    /// Se está copiando lo leído a la memoria del cliente.
    Llevando,
}

/// Lo que un pedido trae además de su cabecera.
enum Material {
    Nada,
    Bytes(Vec<u8>),
    Rangos(Vec<RangoSectores>),
    Fijada(Fijada),
    /// La memoria del cliente, para copiarle lo leído.
    Destino(Memoria),
    /// Una orden cruda y sus datos, que no venían en el mensaje.
    Cruda(Vec<u8>, Box<Material>),
}

/// Qué parte del disco toca un pedido, para saber con cuáles se pisa.
#[derive(Clone, Copy)]
struct Acceso {
    disco: u32,
    /// Sectores absolutos `[desde, hasta)`.
    desde: u64,
    hasta: u64,
    escribe: bool,
    vaciar: bool,
    /// Pedido relativo a una partición.
    relativo: bool,
}

impl Acceso {
    /// Un pedido que no lee ni escribe sectores.
    fn ninguno(disco: u32) -> Acceso {
        Acceso { disco, desde: 0, hasta: 0, escribe: false, vaciar: false, relativo: false }
    }

    /// `true` si `posterior` no puede hacerse antes que este pedido.
    fn detiene(&self, posterior: &Acceso) -> bool {
        if self.disco != posterior.disco || self.vaciar {
            // Un `VACIAR` no promete nada sobre lo que llega después.
            return false;
        }
        if posterior.vaciar {
            return self.escribe;
        }
        // Una escritura al disco entero puede cambiar la tabla de particiones.
        let tabla = self.escribe && !self.relativo && posterior.relativo;
        tabla || ((self.escribe || posterior.escribe) && self.desde < posterior.hasta && posterior.desde < self.hasta)
    }
}

/// Un disco: la unidad de qué controlador. No cambia de número.
struct Disco {
    indice: u32,
    motor: usize,
    unidad: IdUnidad,
}

/// Un aparato que maneja el servicio.
struct Manejado {
    nombre: String,
    /// `None` si ahora no corre.
    motor: Option<Arc<Compartido>>,
    /// Ya se sabe qué unidades tiene, o que no arrancó.
    resuelto: bool,
    /// Veces seguidas que no llegó a arrancar.
    intentos: u32,
    reintentar: Option<Instante>,
    /// Si lo toma el gestor: los que no son PCI.
    gestion: Option<Gestion>,
}

/// Lo que se sabe de un aparato que toma el gestor.
struct Gestion {
    id: u32,
    ruta: String,
    direccion: u32,
    /// Se fue para siempre: su lugar en la lista lo puede usar otro.
    quitado: bool,
    /// Se lo espera antes de atender a los clientes, como a los PCI.
    del_arranque: bool,
}

impl Manejado {
    fn libre(&self) -> bool {
        self.motor.is_none() && self.gestion.as_ref().is_some_and(|g| g.quitado)
    }
}

/// Los puertos de los controladores que arranca el gestor, hasta que empieza su
/// hilo: los avisos que lleguen mientras tanto esperan ahí.
type Puertos = Arc<Mutex<Vec<(u32, Puerto)>>>;

/// Lo que falta de una suspensión o de un despertar.
#[derive(Default)]
struct Sueno {
    /// Desde que se pidió dormir hasta que despierta no se toma ningún aparato.
    dormido: bool,
    /// Controladores que todavía no dijeron que están quietos.
    por_dormir: Option<usize>,
    /// Los que todavía no dijeron cómo despertaron, y lo que dijeron los demás.
    por_despertar: Option<usize>,
    retomados: u32,
    fallidos: u32,
}

pub struct Servicio {
    puerto: Arc<Puerto>,
    fijadores: Fijadores,
    central: Arc<Central>,
    administrador: Administrador,
    catalogo: Option<Arc<Catalogo>>,
    aparatos: Option<Suscripcion>,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None`
    /// si el proceso no recibió el recurso de energía.
    energia: Option<Oyente>,
    sueno: Sueno,
    siguiente_pendiente: u64,
    /// La primera conexión, hasta que se atiende a los clientes.
    primera: Option<Canal>,
    /// Hasta cuándo se espera a los controladores del arranque.
    arranque: Instante,
    conexiones: Vec<Conexion>,
    siguiente_clave: u64,
    manejados: Vec<Manejado>,
    discos: Vec<Disco>,
    siguiente_disco: u32,
    suscriptores: Vec<Buzon>,
    concesionario: Option<Arc<Concesionario>>,
    /// Toma lo que no es PCI: lo que publican otros servicios (USB, SDIO, virtio,
    /// VMBus) y lo del ACPI.
    gestor: Option<Gestor<Almacenamiento>>,
    puertos: Puertos,
}

/// Un pedido de lectura o escritura ya comprobado.
struct Absoluto {
    /// Primer sector del disco.
    lba: u64,
    sectores: u64,
}

impl Servicio {
    /// Pide al administrador los aparatos que el catálogo asigna a la familia y
    /// pone en marcha un hilo para cada uno. Los clientes se atienden cuando
    /// terminaron de arrancar.
    ///
    /// `recursos`: los de `RECURSOS`, para un IDE en modo compatible.
    pub fn iniciar(
        canal: Canal,
        administrador: Canal,
        catalogo: Option<Arc<Catalogo>>,
        recursos: Vec<(String, Recurso)>,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let energia = Self::oyente_de_energia(&puerto);
        let puerto = Arc::new(puerto);
        if catalogo.is_none() {
            eprintln!("disco: no recibió la conexión con el catálogo de controladores: no puede manejar ningún disco");
        }
        let administrador = Administrador::nuevo(administrador);
        let otra = |para: &str| {
            let r = administrador.conectar();
            r.inspect_err(|e| eprintln!("disco: sin otra conexión con el administrador para {}: {} ({:?})", para, e.nombre(), e)).ok()
        };
        let concesionario = Concesionario::nuevo(recursos, || otra("los puertos de los IDE"));
        let del_gestor = otra("lo que no es PCI");
        let publicador = otra("publicar funciones SDIO");
        let mut servicio = Servicio {
            fijadores: Fijadores::nuevos(puerto.clone(), CLAVE_FIJACION),
            central: Arc::new(Central { puerto: puerto.clone(), clave: CLAVE_CENTRAL, sucesos: Mutex::new(Vec::new()), administrador: publicador }),
            administrador,
            catalogo,
            aparatos: None,
            energia,
            sueno: Sueno::default(),
            siguiente_pendiente: 0,
            puerto,
            primera: Some(canal),
            arranque: Instante::ahora().mas(ESPERA_ARRANQUE),
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            manejados: Vec::new(),
            discos: Vec::new(),
            siguiente_disco: 0,
            suscriptores: Vec::new(),
            concesionario,
            gestor: None,
            puertos: Arc::new(Mutex::new(Vec::new())),
        };
        servicio.suscribir_aparatos();
        servicio.revisar_aparatos();
        // Después: los PCI ya están arrancando en sus hilos.
        if let Some(a) = del_gestor {
            servicio.empezar_gestor(a);
        }
        Ok(servicio)
    }

    // --- Lo que no es PCI ------------------------------------------------------------------

    fn empezar_gestor(&mut self, administrador: Administrador) {
        let ajustes = Ajustes {
            servicio: "disco",
            que: "almacenamiento",
            base: BASE_GESTOR,
            politica: Politica::CRECIENTE,
            gpio: Arc::new(SinGpio),
            vecino_propio: None,
            entregar: None,
        };
        let gestor = match Gestor::nuevo(ajustes, &self.puerto, Some(administrador), self.catalogo.clone(), &motor::MODULOS) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("disco: sin discos que no sean PCI: ManijaDuplicar del puerto: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        // Cada controlador tiene su hilo, y sus avisos llegan al puerto de él.
        let puertos = Arc::clone(&self.puertos);
        let fuente = move |id: u32| -> Result<Avisos, Fallo> {
            let puerto = Puerto::crear().con("PuertoCrear")?;
            let avisos = motor::avisos_en(&puerto)?;
            let mut puertos = puertos.tomar();
            puertos.retain(|(otro, _)| *otro != id);
            puertos.push((id, puerto));
            Ok(avisos)
        };
        let mut gestor = gestor.con_avisos(Arc::new(fuente));
        let cambios = gestor.descubrir();
        self.gestor = Some(gestor);
        self.aplicar(cambios);
    }

    fn del_gestor(&self, id: u32) -> Option<usize> {
        self.manejados.iter().position(|m| m.gestion.as_ref().is_some_and(|g| g.id == id))
    }

    /// Hace lo que pide el gestor.
    fn aplicar(&mut self, cambios: Vec<Cambio<Almacenamiento>>) {
        let mut cola = VecDeque::from(cambios);
        while let Some(c) = cola.pop_front() {
            match c {
                Cambio::Nuevo(n) => {
                    let Some(gestor) = &mut self.gestor else { return };
                    // Los PCI los toma `revisar_aparatos`.
                    if n.entrada.es_pci() {
                        gestor.descartar(n.id);
                        continue;
                    }
                    let nuevo = Manejado {
                        nombre: String::from(n.entrada.nombre()),
                        motor: None,
                        resuelto: false,
                        intentos: 0,
                        reintentar: None,
                        gestion: Some(Gestion {
                            id: n.id,
                            ruta: String::from(n.entrada.ruta()),
                            direccion: n.entrada.direccion,
                            quitado: false,
                            del_arranque: matches!(n.entrada.bus, codigo_bus::ACPI | codigo_bus::VIRTIO | codigo_bus::VMBUS),
                        }),
                    };
                    match self.manejados.iter().position(Manejado::libre) {
                        Some(k) => self.manejados[k] = nuevo,
                        None => self.manejados.push(nuevo),
                    }
                    cola.extend(gestor.adoptar(&n, n.entrada.nombre()));
                }
                Cambio::Arrancado { id, controlador, .. } => {
                    if !self.empezar_motor(id, controlador) {
                        cola.extend(self.gestor.as_mut().and_then(|g| g.soltado(id)));
                    }
                }
                Cambio::Soltar { id } => self.terminar_motor(id, "se retiró el aparato"),
                Cambio::Quitado { id } => {
                    self.terminar_motor(id, "se desconectó el aparato");
                    self.puertos.tomar().retain(|(otro, _)| *otro != id);
                    if let Some(k) = self.del_gestor(id)
                        && let Some(g) = &mut self.manejados[k].gestion
                    {
                        g.quitado = true;
                    }
                }
                // La primera vez que algo falla, el gestor ya lo escribió.
                Cambio::Nota { .. } => {}
            }
        }
    }

    /// Le da su hilo a un controlador que arrancó el gestor. `false`: no se pudo y
    /// se soltó.
    fn empezar_motor(&mut self, id: u32, controlador: Cargado<Almacenamiento>) -> bool {
        let puerto = {
            let mut puertos = self.puertos.tomar();
            puertos.iter().position(|(otro, _)| *otro == id).map(|i| puertos.swap_remove(i).1)
        };
        let (Some(k), Some(puerto), Some(catalogo)) = (self.del_gestor(id), puerto, &self.catalogo) else { return false };
        let m = &self.manejados[k];
        let Some(g) = &m.gestion else { return false };
        let arranque = Arranque {
            motor: k,
            nombre: m.nombre.clone(),
            ruta: g.ruta.clone(),
            direccion: g.direccion,
            origen: Origen::Listo { controlador, puerto, dormido: self.sueno.dormido },
        };
        match motor::lanzar(Arc::clone(&self.central), Arc::clone(catalogo), arranque) {
            Ok(c) => {
                self.manejados[k].motor = Some(c);
                true
            }
            Err(e) => {
                eprintln!("disco: no se pudo crear el hilo de {}: {} ({:?})", self.manejados[k].nombre, e.nombre(), e);
                false
            }
        }
    }

    /// Le dice al hilo de un controlador que termine. Su `Suceso::Fin` hace el resto.
    fn terminar_motor(&self, id: u32, motivo: &'static str) {
        if let Some(k) = self.del_gestor(id)
            && let Some(c) = &self.manejados[k].motor
            && let Err(e) = c.encargar(Encargo::Terminar(motivo))
            && e != Error::NoEncontrado
        {
            eprintln!("disco: no se pudo avisar al hilo de {}: {} ({:?})", self.manejados[k].nombre, e.nombre(), e);
        }
    }

    /// Ya se sabe qué unidades tiene, no arrancó, o no hay que esperarlo.
    fn resuelto(&self, m: &Manejado) -> bool {
        m.resuelto
            || m.gestion.as_ref().is_some_and(|g| {
                g.quitado || !g.del_arranque || (m.motor.is_none() && !self.gestor.as_ref().is_some_and(|x| x.arrancando(g.id)))
            })
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía (el proceso no lo recibió) o sin poder observarlo, el
    /// servicio corre igual y lo dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!("disco: no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                eprintln!("disco: el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar los controladores tras dormir o hibernar");
                None
            }
            Err(e) => {
                eprintln!("disco: no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                None
            }
        }
    }

    // --- Aparatos ---------------------------------------------------------------------------

    fn suscribir_aparatos(&mut self) {
        let resultado = self
            .administrador
            .suscribir()
            .and_then(|s| self.puerto.observar(s.canal(), CLAVE_APARATOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map(|()| s));
        match resultado {
            Ok(s) => self.aparatos = Some(s),
            Err(e) => eprintln!("disco: sin avisos de aparatos: {} ({:?}); no se verán los controladores que aparezcan", e.nombre(), e),
        }
    }

    /// Toma los aparatos de la lista que son de esta familia y aún no tiene.
    fn revisar_aparatos(&mut self) {
        let lista = match self.administrador.listar() {
            Ok((lista, _)) => lista,
            Err(e) => {
                eprintln!("disco: no se pudo pedir la lista de aparatos al administrador: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        for e in &lista {
            if !e.es_pci() || e.desconocido() || e.retirado() || e.nombre().is_empty() || self.manejados.iter().any(|m| m.nombre == e.nombre()) {
                continue;
            }
            if let Some(motor) = self.arrancar(self.manejados.len(), e) {
                self.manejados.push(Manejado {
                    nombre: String::from(e.nombre()),
                    resuelto: motor.is_none(),
                    reintentar: motor.is_none().then(|| Instante::ahora().mas(ENTRE_INTENTOS)),
                    motor,
                    intentos: 1,
                    gestion: None,
                });
            }
        }
    }

    /// Pone en marcha el controlador de un aparato. `None` si no es de esta
    /// familia; `Some(None)` si lo es y no se pudo.
    fn arrancar(&self, motor: usize, e: &EntradaAparato) -> Option<Option<Arc<Compartido>>> {
        let catalogo = self.catalogo.as_ref()?;
        let identidad = e.identidad();
        let candidato = match catalogo.candidatos(&identidad) {
            Ok(lista) => lista.into_iter().next().filter(|c| c.familia == Almacenamiento::NOMBRE)?,
            Err(f) => {
                eprintln!("disco: no se sabe qué controlador le toca a {}: {}", e.nombre(), f);
                return None;
            }
        };
        let aparato = match self.administrador.obtener(e.nombre()) {
            Ok(a) => a,
            Err(err) => {
                eprintln!(
                    "disco: el administrador no entregó {} ({:04x}:{:04x}): {} ({:?})",
                    e.nombre(),
                    e.fabricante,
                    e.aparato,
                    err.nombre(),
                    err
                );
                return Some(None);
            }
        };
        let concesion = match Concesionario::toca(catalogo, e, &candidato.modulo) {
            Ok(toca) => self.concesionario.clone().filter(|_| toca),
            Err(f) => {
                eprintln!("disco: {}: no se sabe si necesita puertos fuera de sus BAR: {}", e.nombre(), f);
                None
            }
        };
        let pedido = Arranque {
            motor,
            nombre: String::from(e.nombre()),
            ruta: String::from(e.ruta()),
            direccion: e.direccion,
            origen: Origen::Pci { candidato, identidad, aparato, concesion },
        };
        Some(
            motor::lanzar(Arc::clone(&self.central), Arc::clone(catalogo), pedido)
                .inspect_err(|err| eprintln!("disco: no se pudo crear el hilo de {}: {} ({:?})", e.nombre(), err.nombre(), err))
                .ok(),
        )
    }

    /// Vuelve a tomar los controladores a los que ya les toca.
    fn reintentar(&mut self) {
        let tocan: Vec<usize> =
            (0..self.manejados.len()).filter(|&k| self.manejados[k].reintentar.is_some_and(|t| t.vencido())).collect();
        if tocan.is_empty() || self.sueno.dormido {
            return;
        }
        let lista = self.administrador.listar().map(|(l, _)| l).unwrap_or_default();
        for k in tocan {
            self.manejados[k].reintentar = None;
            // Uno retirado se vuelve a tomar cuando avisen que regresó.
            let Some(e) = lista.iter().find(|e| e.nombre() == self.manejados[k].nombre && !e.retirado()) else { continue };
            let motor = self.arrancar(k, e).flatten();
            let m = &mut self.manejados[k];
            m.intentos += 1;
            if motor.is_none() && m.intentos < MAX_INTENTOS {
                m.reintentar = Some(Instante::ahora().mas(ENTRE_INTENTOS));
            }
            m.motor = motor;
        }
    }

    /// Lo que avisó el administrador: aparatos nuevos y los que volvieron.
    fn atender_aparatos(&mut self) {
        let mut revisar = false;
        while let Some(s) = &self.aparatos {
            let e = match s.canal().leer() {
                Ok(m) => match leer::<EventoAparato>(&m.datos) {
                    Ok(e) => e,
                    Err(_) => continue,
                },
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    eprintln!("disco: se perdieron los avisos de aparatos: {} ({:?}); no se verán los controladores que aparezcan", e.nombre(), e);
                    let _ = self.puerto.cancelar_espera(CLAVE_APARATOS);
                    self.aparatos = None;
                    break;
                }
            };
            if e.evento == RESINCRONIZADO {
                revisar = true;
                continue;
            }
            match self.manejados.iter_mut().find(|m| m.nombre == e.aparato.nombre()) {
                None => revisar |= e.aparato.es_pci(),
                // Los demás los sigue el gestor.
                Some(m) if m.gestion.is_some() => {}
                Some(m) if e.evento == evento_aparato::REGRESO && m.motor.is_none() => {
                    m.intentos = 0;
                    m.reintentar = Some(Instante::ahora());
                }
                Some(_) => {}
            }
        }
        if revisar {
            self.revisar_aparatos();
        }
    }

    // --- Bucle -------------------------------------------------------------------------------

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    pub fn atender(&mut self) -> i64 {
        loop {
            self.reintentar();
            let cambios = self.gestor.as_mut().map(Gestor::vencer).unwrap_or_default();
            self.aplicar(cambios);
            if self.primera.is_some() && (self.arranque.vencido() || self.manejados.iter().all(|m| self.resuelto(m))) {
                self.abrir_al_publico();
            }
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut());
            let retiradas = self.despedir();
            let plazo = self
                .manejados
                .iter()
                .filter_map(|m| m.reintentar.filter(|_| !self.sueno.dormido))
                .chain(self.primera.is_some().then_some(self.arranque))
                .chain(retiradas)
                .min()
                .map_or(PLAZO_INFINITO, |t| t.plazo())
                .min(self.gestor.as_ref().map_or(PLAZO_INFINITO, Gestor::proximo_plazo));
            let paquetes = match self.puerto.esperar_varios(64, plazo) {
                Ok(p) => p,
                Err(Error::Interrumpido | Error::PlazoVencido) => continue,
                Err(e) => {
                    eprintln!("disco: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                match p.clave {
                    CLAVE_ENERGIA => self.atender_energia(),
                    CLAVE_FIJACION => self.atender_fijaciones(),
                    CLAVE_CENTRAL => self.atender_sucesos(),
                    CLAVE_APARATOS => self.atender_aparatos(),
                    clave if clave >= BASE_GESTOR => {
                        if let Some(g) = self.gestor.as_mut().filter(|g| g.clave(clave) == Clave::Propia) {
                            let cambios = g.atender(clave);
                            self.aplicar(cambios);
                        }
                    }
                    clave if clave >= PRIMERA_CLAVE => self.atender_conexion(clave),
                    // `CLAVE_SALIDA`: ya se vacía en cada vuelta.
                    _ => {}
                }
            }
        }
    }

    /// Numera los discos del arranque, en el orden de la lista del administrador,
    /// y empieza a atender.
    fn abrir_al_publico(&mut self) {
        for m in self.manejados.iter().filter(|m| !self.resuelto(m)) {
            eprintln!("disco: {} todavía no termina de arrancar: sus discos aparecerán después", m.nombre);
        }
        for k in 0..self.manejados.len() {
            self.poner_al_dia(k);
        }
        if let Some(canal) = self.primera.take()
            && let Err(e) = self.agregar_conexion(canal, false)
        {
            eprintln!("disco: no se pudo observar la primera conexión: {} ({:?})", e.nombre(), e);
        }
    }

    /// Pone en `discos` las unidades que tiene ahora un controlador y quita las
    /// que ya no están.
    fn poner_al_dia(&mut self, k: usize) {
        let unidades: Vec<IdUnidad> = match &self.manejados[k].motor {
            Some(c) => c.estado.tomar().unidades.iter().map(|u| u.id).collect(),
            None => Vec::new(),
        };
        let mut avisos = Vec::new();
        self.discos.retain(|d| {
            let queda = d.motor != k || unidades.contains(&d.unidad);
            if !queda {
                avisos.push((evento_disco::RETIRADO, d.indice));
            }
            queda
        });
        for unidad in unidades {
            if let Some(d) = self.discos.iter().find(|d| d.motor == k && d.unidad == unidad) {
                avisos.push((evento_disco::CAMBIO, d.indice));
                continue;
            }
            let indice = self.siguiente_disco;
            self.siguiente_disco = self.siguiente_disco.saturating_add(1);
            self.discos.push(Disco { indice, motor: k, unidad });
            avisos.push((evento_disco::NUEVO, indice));
        }
        for (evento, disco) in avisos {
            let e = EventoDisco { evento, disco };
            self.suscriptores.retain_mut(|c| c.enviar(bytes_de(&e)).is_ok());
        }
    }

    // --- Lo que dicen los controladores ----------------------------------------------------------

    fn atender_sucesos(&mut self) {
        let sucesos = core::mem::take(&mut *self.central.sucesos.tomar());
        for (k, suceso) in sucesos {
            match suceso {
                Suceso::Cambio => {
                    self.manejados[k].resuelto = true;
                    self.manejados[k].intentos = 0;
                    // Antes de atender a nadie se espera a tenerlos todos.
                    if self.primera.is_none() {
                        self.poner_al_dia(k);
                    }
                }
                Suceso::Hecho { numero, resultado } => self.terminar(numero, resultado),
                Suceso::Suspendido => {
                    if let Some(n) = &mut self.sueno.por_dormir {
                        *n = n.saturating_sub(1);
                    }
                    self.confirmar_si_toca();
                }
                Suceso::Reanudado { retomado, fallidos } => {
                    self.sueno.retomados += u32::from(retomado);
                    self.sueno.fallidos += fallidos;
                    if let Some(n) = &mut self.sueno.por_despertar {
                        *n = n.saturating_sub(1);
                    }
                    self.anotar_si_toca();
                }
                Suceso::Fin(motivo) => {
                    let m = &mut self.manejados[k];
                    eprintln!("disco: {}: {}", m.nombre, motivo);
                    m.motor = None;
                    m.resuelto = true;
                    let del_gestor = m.gestion.as_ref().map(|g| (g.id, g.quitado));
                    if del_gestor.is_none() && m.intentos < MAX_INTENTOS {
                        m.reintentar = Some(Instante::ahora().mas(ENTRE_INTENTOS));
                    }
                    if self.primera.is_none() {
                        self.poner_al_dia(k);
                    }
                    if let Some((id, false)) = del_gestor {
                        let nota = self.gestor.as_mut().and_then(|g| g.soltado(id));
                        self.aplicar(nota.into_iter().collect());
                    }
                }
            }
        }
    }

    // --- Energía --------------------------------------------------------------------------

    /// Le hace un encargo a cada controlador que corre y dice a cuántos.
    fn a_todos(&self, que: fn() -> Encargo) -> usize {
        self.manejados
            .iter()
            .filter_map(|m| Some((m, m.motor.as_ref()?)))
            .filter(|(m, c)| {
                let r = c.encargar(que());
                // Con `NoEncontrado` el hilo ya terminó: viene su `Suceso::Fin`.
                if let Err(e) = r
                    && e != Error::NoEncontrado
                {
                    eprintln!("disco: no se pudo avisar al hilo de {}: {} ({:?})", m.nombre, e.nombre(), e);
                }
                r.is_ok()
            })
            .count()
    }

    /// Lo que llegó de los eventos de energía: `SUSPENDIENDO` (terminar lo que
    /// está en curso, llevar al medio lo escrito y dar la conformidad) y
    /// `REANUDADO` (volver a tomar los controladores que no conservan lo que se
    /// les programó). La conformidad se da cuando contestaron todos los hilos.
    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.sueno.dormido = true;
            if let Some(g) = &mut self.gestor {
                g.dormir();
            }
            self.sueno.por_dormir = Some(self.a_todos(|| Encargo::Suspender));
            self.confirmar_si_toca();
        }
        if mascara & REANUDADO != 0 {
            self.sueno.dormido = false;
            if let Some(g) = &mut self.gestor {
                g.despertar();
            }
            (self.sueno.retomados, self.sueno.fallidos) = (0, 0);
            self.sueno.por_despertar = Some(self.a_todos(|| Encargo::Reanudar));
            self.anotar_si_toca();
        }
    }

    fn confirmar_si_toca(&mut self) {
        if self.sueno.por_dormir == Some(0) {
            self.sueno.por_dormir = None;
            // Todos están quietos: se lo dice a los buses de los que cuelgan.
            if let Some(g) = &self.gestor {
                g.dormidos();
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
    }

    fn anotar_si_toca(&mut self) {
        if self.sueno.por_despertar != Some(0) {
            return;
        }
        self.sueno.por_despertar = None;
        let Some(o) = &self.energia else { return };
        for _ in 0..self.sueno.retomados {
            o.anotar_reanudado(true, false);
        }
        for _ in 0..self.sueno.fallidos {
            o.anotar_reanudado(false, true);
        }
        if self.sueno.retomados == 0 && self.sueno.fallidos == 0 {
            o.anotar_reanudado(false, false);
        }
    }

    // --- Conexiones -----------------------------------------------------------------------

    fn agregar_conexion(&mut self, canal: Canal, solo_lectura: bool) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, solo_lectura, unidad: None, mueve: !solo_lectura, vida: None, a_medias: None, pendientes: Vec::new() });
        Ok(())
    }

    /// Quita una conexión y deja lo que tenía pedido: lo que no se mandó no se
    /// hace, y lo que se estaba leyendo ya no lo espera nadie. Lo que escribe y
    /// está en un hilo se termina.
    fn quitar_conexion(&mut self, posicion: usize) {
        let conexion = self.conexiones.remove(posicion);
        let numeros: Vec<u64> = conexion.pendientes.iter().map(|p| p.numero).collect();
        self.fijadores.cancelar(&numeros);
        for m in self.manejados.iter().filter_map(|m| m.motor.as_ref()) {
            let suyas: Vec<u64> = conexion
                .pendientes
                .iter()
                .filter(|p| matches!(p.etapa, Etapa::EnCurso(_)) && matches!(p.cabecera.operacion, operacion::LEER | operacion::LEER_MEMORIA))
                .filter(|p| self.disco(p.cabecera.disco).is_ok_and(|(c, _)| Arc::ptr_eq(c, m)))
                .map(|p| p.numero)
                .collect();
            // Con `NoEncontrado` el hilo ya terminó.
            if !suyas.is_empty()
                && let Err(e) = m.encargar(Encargo::Cancelar(suyas))
                && e != Error::NoEncontrado
            {
                eprintln!("disco: no se pudo cancelar lo de una conexión que se fue: {} ({:?})", e.nombre(), e);
            }
        }
        let _ = self.puerto.cancelar_espera(conexion.clave);
        if let Some((clave, _)) = conexion.vida {
            let _ = self.puerto.cancelar_espera(clave);
        }
    }

    /// Se cerró la `vida` de una conexión. Devuelve si sigue ahí.
    fn retirar_conexion(&mut self, posicion: usize) -> bool {
        let c = &mut self.conexiones[posicion];
        if let Some(m) = &mut c.a_medias {
            m.retirada = true;
            if !c.pendientes.is_empty() || !m.vence().vencido() {
                if let Some((clave, _)) = c.vida.take() {
                    let _ = self.puerto.cancelar_espera(clave);
                }
                return true;
            }
        }
        self.quitar_conexion(posicion);
        false
    }

    /// Quita las retiradas que terminaron. Devuelve cuándo mirar otra vez.
    fn despedir(&mut self) -> Option<Instante> {
        let mut proxima = None;
        for i in (0..self.conexiones.len()).rev() {
            let c = &self.conexiones[i];
            let Some(m) = c.a_medias.as_ref().filter(|m| m.retirada && c.pendientes.is_empty()) else { continue };
            let vence = m.vence();
            if vence.vencido() {
                self.quitar_conexion(i);
            } else {
                proxima = Some(proxima.map_or(vence, |p: Instante| p.min(vence)));
            }
        }
        proxima
    }

    fn atender_conexion(&mut self, clave: u64) {
        if let Some(posicion) = self.conexiones.iter().position(|c| c.vida.as_ref().is_some_and(|v| v.0 == clave)) {
            if self.sin_vida(posicion) {
                self.retirar_conexion(posicion);
            }
            return;
        }
        loop {
            let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.quitar_conexion(posicion);
                    return;
                }
                Err(e) => {
                    eprintln!("disco: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn responder(&self, posicion: usize, id: u32, respuesta: &Respuesta, cuerpo: &[u8]) {
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(respuesta));
        bytes.extend_from_slice(cuerpo);
        if let Err(e) = self.conexiones[posicion].canal.responder(id, &bytes) {
            eprintln!("disco: no se pudo responder a una conexión: {} ({:?})", e.nombre(), e);
        }
    }

    fn responder_error(&self, posicion: usize, id: u32, error: Error) {
        let r = Respuesta { estado: -(error as i32), ..Respuesta::default() };
        self.responder(posicion, id, &r, &[]);
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        if self.sin_vida(posicion) && !self.retirar_conexion(posicion) {
            return;
        }
        let id = p.id;
        let c = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => return self.responder_error(posicion, id, e),
        };
        let datos = &p.datos[size_of::<Peticion>()..];
        if let Err(e) = self.alcanza(posicion, &c) {
            return self.responder_error(posicion, id, e);
        }
        let resultado = match c.operacion {
            operacion::LISTAR => self.listar(posicion, id),
            operacion::IDENTIFICAR => self.identificar(posicion, id, c.disco),
            operacion::DETALLE => self.detalle(posicion, id, c.disco),
            operacion::ERRORES => self.errores(posicion, id, c.disco),
            operacion::ENERGIA => self.informe_energia(posicion, id),
            operacion::CONECTAR => self.conectar(posicion, id, &c, p.manijas),
            operacion::SUSCRIBIR => self.suscribir(posicion, id, p.manijas),
            operacion::BUSCAR => {
                self.a_todos(|| Encargo::Buscar);
                self.responder(posicion, id, &Respuesta::default(), &[]);
                Ok(())
            }
            _ => self.apartar(posicion, id, &c, datos, p.manijas),
        };
        if let Err(e) = resultado {
            self.responder_error(posicion, id, e);
        }
    }

    /// Lo que mande su otro extremo no dice nada: solo cuenta que se cierre.
    fn sin_vida(&self, posicion: usize) -> bool {
        let Some((_, vida)) = &self.conexiones[posicion].vida else { return false };
        loop {
            match vida.leer() {
                Ok(_) => {}
                Err(e) => return e == Error::ParCerrado,
            }
        }
    }

    /// Si una conexión de una sola unidad puede pedir eso: nada de las demás, ni
    /// otras conexiones que duren más que ella.
    fn alcanza(&self, posicion: usize, c: &Peticion) -> Result<(), Error> {
        let quien = &self.conexiones[posicion];
        match quien.unidad {
            None => Ok(()),
            Some(_) if c.operacion == operacion::LISTAR => Ok(()),
            Some(_) if matches!(c.operacion, operacion::CONECTAR | operacion::SUSCRIBIR | operacion::BUSCAR | operacion::ENERGIA) => {
                Err(Error::SinDerechos)
            }
            Some(u) if u == c.disco => Ok(()),
            Some(_) => Err(Error::NoEncontrado),
        }
    }

    // --- Discos ------------------------------------------------------------------------------

    /// El hilo del controlador de un disco y el número de su unidad.
    fn disco(&self, disco: u32) -> Result<(&Arc<Compartido>, IdUnidad), Error> {
        let d = self.discos.iter().find(|d| d.indice == disco).ok_or(Error::NoEncontrado)?;
        let motor = self.manejados[d.motor].motor.as_ref().ok_or(Error::NoEncontrado)?;
        Ok((motor, d.unidad))
    }

    /// Mira lo que se sabe de un disco.
    fn con_unidad<T>(&self, disco: u32, ver: impl FnOnce(&Compartido, &Unidad) -> Result<T, Error>) -> Result<T, Error> {
        let (motor, unidad) = self.disco(disco)?;
        let e = motor.estado.tomar();
        ver(motor, e.unidades.iter().find(|u| u.id == unidad).ok_or(Error::NoEncontrado)?)
    }

    /// Lo que se sabe de un disco del que se pueden pedir sectores.
    fn de_sectores(&self, disco: u32) -> Result<Arc<InfoUnidad>, Error> {
        let info = self.con_unidad(disco, |_, u| Ok(Arc::clone(&u.info)))?;
        if !matches!(info.tipo, TipoUnidad::Disco | TipoUnidad::Optica) || info.esta(estado::BLOQUEADA) || info.tamano_sector == 0 {
            return Err(Error::NoSoportado);
        }
        if info.sectores == 0 {
            return Err(Error::NoEncontrado);
        }
        Ok(info)
    }

    /// Traduce sectores de un disco o de una partición a sectores del disco,
    /// comprobando que caben.
    fn absolutos(&self, disco: u32, particion: u32, lba: u64, sectores: u64) -> Result<Absoluto, Error> {
        let total = self.de_sectores(disco)?.sectores;
        let (inicio, cantidad) = if particion == SIN_PARTICION {
            (0, total)
        } else {
            self.con_unidad(disco, |_, u| {
                let tabla = u.tabla.as_ref().ok_or(Error::NoEncontrado)?;
                let p = tabla.particiones.iter().find(|p| p.indice == particion).ok_or(Error::NoEncontrado)?;
                if p.ultimo_lba < p.primer_lba || p.ultimo_lba >= total {
                    // Una entrada que se sale del disco no se usa.
                    return Err(Error::FormatoInvalido);
                }
                Ok((p.primer_lba, p.sectores()))
            })?
        };
        match lba.checked_add(sectores) {
            Some(fin) if sectores != 0 && fin <= cantidad => Ok(Absoluto { lba: inicio + lba, sectores }),
            _ => Err(Error::FueraDeRango),
        }
    }

    /// Como `absolutos`, para los `largo` bytes de un pedido.
    fn rango(&self, c: &Peticion, largo: u64) -> Result<Absoluto, Error> {
        let sector = u64::from(self.de_sectores(c.disco)?.tamano_sector);
        if largo == 0 || largo % sector != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        self.absolutos(c.disco, c.particion, c.lba, largo / sector)
    }

    // --- Lo que se contesta ya ------------------------------------------------------------------

    fn listar(&self, posicion: usize, id: u32) -> Result<(), Error> {
        let mut cuerpo = Vec::new();
        let mut cantidad = 0;
        let unidad = self.conexiones[posicion].unidad;
        for d in self.discos.iter().filter(|d| unidad.is_none_or(|u| u == d.indice)) {
            // Uno que se fue recién y del que todavía no llegó el aviso, se omite.
            if let Ok(info) = self.con_unidad(d.indice, |c, u| Ok(info_de(d.indice, c.direccion, u))) {
                cuerpo.extend_from_slice(bytes_de(&info));
                cantidad += 1;
            }
        }
        self.responder(posicion, id, &Respuesta { total: cantidad, cantidad, ..Respuesta::default() }, &cuerpo);
        Ok(())
    }

    fn identificar(&self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let (info, crudo) = self.con_unidad(disco, |c, u| {
            let crudo = if es_ata(&u.info) { u.info.identificacion.clone() } else { Vec::new() };
            Ok((info_de(disco, c.direccion, u), crudo))
        })?;
        let mut cuerpo = bytes_de(&info).to_vec();
        let mut crudo = crudo;
        crudo.resize(ata::LARGO_IDENTIFICAR, 0);
        cuerpo.extend_from_slice(&crudo);
        self.responder(posicion, id, &Respuesta { cantidad: 1, total: 1, ..Respuesta::default() }, &cuerpo);
        Ok(())
    }

    fn detalle(&self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let info = self.con_unidad(disco, |_, u| Ok(Arc::clone(&u.info)))?;
        let mut e = Escritor::default();
        mensajes::poner_unidad(&mut e, &info);
        self.responder(posicion, id, &Respuesta::default(), &e.0);
        Ok(())
    }

    fn errores(&self, posicion: usize, id: u32, disco: u32) -> Result<(), Error> {
        let (motor, unidad) = self.disco(disco)?;
        let mut texto = format!("{} ({}): ", motor.nombre, direccion(motor.direccion, &motor.ruta));
        {
            let e = motor.estado.tomar();
            let u = e.unidades.iter().find(|u| u.id == unidad).ok_or(Error::NoEncontrado)?;
            texto.push_str(&e.descripcion);
            texto.push('\n');
            for n in &e.diario {
                texto.push_str(&format!("  controlador: {}\n", n));
            }
            let l = &u.info.lugar;
            texto.push_str(&format!("{} puerto {}", motor.nombre, l.puerto));
            if l.objetivo != 0 || l.unidad != 0 {
                texto.push_str(&format!(".{}.{}", l.objetivo, l.unidad));
            }
            texto.push_str(&format!(": tipo {} {}\n", nombre_tipo(u.info.tipo), u.info.transporte.nombre()));
            for n in u.info.notas.iter().chain(&u.registro) {
                texto.push_str(&format!("  {}\n", n));
            }
            for (nombre, valor) in &u.contadores.otros {
                texto.push_str(&format!("  {}: {}\n", nombre, valor));
            }
        }
        // Lo que sobra se quita del principio: lo último es lo que importa.
        let bytes = texto.into_bytes();
        let desde = bytes.len().saturating_sub(MAX_BYTES_DATOS);
        self.responder(posicion, id, &Respuesta::default(), &bytes[desde..]);
        Ok(())
    }

    /// `ENERGIA`: si el servicio oye los eventos de energía y lo que ha hecho con
    /// ellos (`biblioteca::energia::InformeEnergia`).
    fn informe_energia(&self, posicion: usize, id: u32) -> Result<(), Error> {
        let informe = match &self.energia {
            Some(o) => o.informe(),
            None => energia::InformeEnergia::default(),
        };
        self.responder(posicion, id, &Respuesta::default(), &informe.a_bytes());
        Ok(())
    }

    fn conectar(&mut self, posicion: usize, id: u32, c: &Peticion, manijas: Vec<ManijaRecibida>) -> Result<(), Error> {
        let mut manijas = manijas;
        let vida = if manijas.len() > 1 { Some(canal_de(manijas.split_off(1))?) } else { None };
        let canal = canal_de(manijas)?;
        let solo_lectura = c.opciones & opciones::SOLO_LECTURA != 0;
        // Una conexión de solo lectura no puede abrir una que escriba.
        if self.conexiones[posicion].solo_lectura && !solo_lectura {
            return Err(Error::SinDerechos);
        }
        // Ni una que mueva el medio si ella no puede.
        let mueve = c.opciones & opciones::MOVER_MEDIO != 0;
        if mueve && !self.conexiones[posicion].mueve {
            return Err(Error::SinDerechos);
        }
        let unidad = (c.opciones & opciones::UNA_UNIDAD != 0).then_some(c.disco);
        if let Some(u) = unidad {
            self.disco(u)?;
        }
        let vida = match vida {
            Some(v) => {
                let clave = self.siguiente_clave;
                self.siguiente_clave += 1;
                self.puerto.observar(&v, clave, senales::PAR_CERRADO, modo_espera::NIVEL)?;
                Some((clave, v))
            }
            None => None,
        };
        if let Err(e) = self.agregar_conexion(canal, solo_lectura) {
            if let Some((clave, _)) = vida {
                let _ = self.puerto.cancelar_espera(clave);
            }
            return Err(e);
        }
        if let Some(nueva) = self.conexiones.last_mut() {
            nueva.unidad = unidad;
            nueva.mueve |= mueve;
            nueva.a_medias = (vida.is_some() && c.opciones & opciones::TERMINAR != 0).then(AMedias::default);
            nueva.vida = vida;
        }
        self.responder(posicion, id, &Respuesta::default(), &[]);
        Ok(())
    }

    fn suscribir(&mut self, posicion: usize, id: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Error> {
        self.suscriptores.push(Buzon::nuevo(canal_de(manijas)?));
        self.responder(posicion, id, &Respuesta::default(), &[]);
        Ok(())
    }

    // --- Lo que hace un controlador ----------------------------------------------------------------

    /// Comprueba un pedido, lo pone detrás de los que tiene su conexión y lo
    /// manda si nada lo detiene. Uno mal hecho falla aquí, sin tocar el disco.
    fn apartar(&mut self, posicion: usize, id: u32, c: &Peticion, datos: &[u8], manijas: Vec<ManijaRecibida>) -> Result<(), Error> {
        let escribe = matches!(c.operacion, operacion::ESCRIBIR | operacion::ESCRIBIR_MEMORIA | operacion::DESCARTAR | operacion::CEROS | operacion::CRUDA);
        let manda = escribe || matches!(c.operacion, operacion::VACIAR | operacion::MEDIO | operacion::AHORRAR | operacion::REINICIAR);
        let mueve = c.operacion == operacion::MEDIO && self.conexiones[posicion].mueve;
        if manda && !mueve && self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        if self.conexiones[posicion].pendientes.len() >= MAX_PENDIENTES {
            return Err(Error::Ocupado);
        }
        let clase = Clase::de(c, datos);
        if self.conexiones[posicion].a_medias.as_mut().is_some_and(|m| !m.pedir(clase)) {
            return Err(Error::SinDerechos);
        }
        let relativo = c.particion != SIN_PARTICION;
        let sobre = |r: Absoluto| Acceso { disco: c.disco, desde: r.lba, hasta: r.lba + r.sectores, escribe, vaciar: false, relativo };
        let entero = Acceso { hasta: u64::MAX, escribe, ..Acceso::ninguno(c.disco) };
        let mut tarea = None;
        let mut crudo = Vec::new();
        let (acceso, etapa) = match c.operacion {
            operacion::LEER => {
                if c.largo as usize > MAX_BYTES_DATOS {
                    return Err(Error::ArgumentoInvalido);
                }
                (sobre(self.rango(c, u64::from(c.largo))?), Etapa::Lista(Material::Nada))
            }
            operacion::ESCRIBIR => {
                if datos.len() != c.largo as usize || datos.len() > MAX_BYTES_DATOS {
                    return Err(Error::ArgumentoInvalido);
                }
                (sobre(self.rango(c, datos.len() as u64)?), Etapa::Lista(Material::Bytes(datos.to_vec())))
            }
            operacion::LEER_MEMORIA | operacion::ESCRIBIR_MEMORIA => {
                let acceso = sobre(self.rango(c, u64::from(c.largo))?);
                let (t, material) = self.por_memoria(c, manijas, escribe)?;
                tarea = t;
                (acceso, material.map_or(Etapa::Memoria, Etapa::Lista))
            }
            operacion::VACIAR => {
                self.de_sectores(c.disco)?;
                (Acceso { vaciar: true, ..Acceso::ninguno(c.disco) }, Etapa::Lista(Material::Nada))
            }
            operacion::DESCARTAR | operacion::CEROS => {
                let rangos = datos.chunks(size_of::<RangoSectores>()).map(leer::<RangoSectores>).collect::<Result<Vec<_>, _>>()?;
                if rangos.is_empty() || (c.operacion == operacion::CEROS && rangos.len() != 1) {
                    return Err(Error::ArgumentoInvalido);
                }
                let mut acceso = Acceso { desde: u64::MAX, hasta: 0, ..entero };
                acceso.relativo = relativo;
                for r in &rangos {
                    let a = self.absolutos(c.disco, c.particion, r.lba, r.sectores)?;
                    acceso.desde = acceso.desde.min(a.lba);
                    acceso.hasta = acceso.hasta.max(a.lba + a.sectores);
                }
                (acceso, Etapa::Lista(Material::Rangos(rangos)))
            }
            operacion::CRUDA if !manijas.is_empty() => {
                let orden = mensajes::sacar_cruda(&mut Lector(datos)).ok_or(Error::FormatoInvalido)?;
                let largo = u32::try_from(c.lba).ok().filter(|l| (1..=MAX_BYTES_CRUDA).contains(l)).ok_or(Error::ArgumentoInvalido)?;
                let (t, material) = self.por_memoria(&Peticion { largo, ..*c }, manijas, orden.sentido() == Sentido::AlAparato)?;
                tarea = t;
                crudo = datos.to_vec();
                (entero, material.map_or(Etapa::Memoria, Etapa::Lista))
            }
            // Una orden cruda puede hacer cualquier cosa con el disco.
            operacion::CRUDA => (entero, Etapa::Lista(Material::Bytes(datos.to_vec()))),
            operacion::PARTICIONES => {
                self.de_sectores(c.disco)?;
                (entero, Etapa::Lista(Material::Nada))
            }
            operacion::SALUD | operacion::MEDIO | operacion::AHORRAR | operacion::REINICIAR => {
                (Acceso::ninguno(c.disco), Etapa::Lista(Material::Nada))
            }
            _ => return Err(Error::NoSoportado),
        };
        self.disco(c.disco)?;
        self.siguiente_pendiente += 1;
        let numero = self.siguiente_pendiente;
        if let Some(que) = tarea {
            self.fijadores.pedir(Fijar { numero, que })?;
        }
        self.conexiones[posicion].pendientes.push(Pendiente { numero, id, cabecera: *c, clase, acceso, etapa, crudo, contesta: None });
        self.avanzar(posicion);
        Ok(())
    }

    /// `LEER_MEMORIA` y `ESCRIBIR_MEMORIA`: el disco hace DMA directamente sobre
    /// las páginas de la memoria del cliente, fijadas en el dominio del
    /// controlador mientras dura el pedido. Con un controlador sin DMA propio los
    /// datos se copian. Devuelve lo que tiene que hacer antes un hilo, o el
    /// material si no hace falta.
    fn por_memoria(&self, c: &Peticion, manijas: Vec<ManijaRecibida>, escribir: bool) -> Result<(Option<Tarea>, Option<Material>), Error> {
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Memoria) {
            return Err(Error::TipoIncorrecto);
        }
        let memoria = Memoria::desde_manija(recibida.manija);
        let largo = u64::from(c.largo).checked_next_multiple_of(PAGINA).ok_or(Error::FueraDeRango)?;
        if c.desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let tamano = memoria.tamano()?;
        match c.desplazamiento.checked_add(largo) {
            Some(fin) if fin <= tamano => {}
            _ => return Err(Error::FueraDeRango),
        }
        let desplazamiento = c.desplazamiento;
        let dma = self.disco(c.disco)?.0.estado.tomar().dma.clone();
        Ok(match dma {
            Some(dma) => {
                let dominio = DominioDma::desde_manija(dma.dominio().manija().duplicar_igual()?);
                let permisos = if escribir { mapeo::LEER } else { mapeo::ESCRIBIR };
                (Some(Tarea::Fijar { dominio, memoria, desplazamiento, largo, permisos }), None)
            }
            None if escribir => (Some(Tarea::Traer { memoria, desplazamiento, largo: c.largo as usize }), None),
            None => (None, Some(Material::Destino(memoria))),
        })
    }

    /// Manda, en orden de llegada, los pendientes de una conexión que no esperan
    /// su memoria ni a otro anterior.
    fn avanzar(&mut self, posicion: usize) {
        loop {
            let pendientes = &self.conexiones[posicion].pendientes;
            let puede = (0..pendientes.len()).find(|&i| {
                matches!(pendientes[i].etapa, Etapa::Lista(_)) && !pendientes[..i].iter().any(|a| a.acceso.detiene(&pendientes[i].acceso))
            });
            let Some(i) = puede else { return };
            let p = &mut self.conexiones[posicion].pendientes[i];
            let (numero, id, c) = (p.numero, p.id, p.cabecera);
            let Etapa::Lista(material) = core::mem::replace(&mut p.etapa, Etapa::EnCurso(None)) else { return };
            let material = match material {
                Material::Destino(memoria) => {
                    p.etapa = Etapa::EnCurso(Some(memoria));
                    Material::Nada
                }
                otro => otro,
            };
            let crudo = core::mem::take(&mut p.crudo);
            let material = if crudo.is_empty() { material } else { Material::Cruda(crudo, Box::new(material)) };
            if let Err(e) = self.mandar(posicion, numero, &c, material) {
                self.conexiones[posicion].pendientes.remove(i);
                self.responder_error(posicion, id, e);
            }
        }
    }

    /// Le da un pedido al hilo de su controlador. El rango se vuelve a comprobar:
    /// desde que llegó pudo cambiar la tabla o irse el disco.
    fn mandar(&self, posicion: usize, numero: u64, c: &Peticion, material: Material) -> Result<(), Error> {
        let que = match c.operacion {
            operacion::LEER | operacion::LEER_MEMORIA => {
                let lba = self.rango(c, u64::from(c.largo))?.lba;
                let largo = c.largo as usize;
                match material {
                    Material::Fijada(fijada) => Hacer::Memoria { escribir: false, lba, largo, fua: false, fijada },
                    _ => Hacer::Leer { lba, largo },
                }
            }
            operacion::PARTICIONES => Hacer::Nada,
            operacion::SALUD => Hacer::Suelta(Que::Salud),
            operacion::MEDIO if self.conexiones[posicion].mueve => Hacer::Suelta(Que::Medio(medio_de(c.particion)?)),
            _ => self.escribir_sectores(posicion, c, material)?,
        };
        let con_tabla = matches!(c.operacion, operacion::PARTICIONES | operacion::CRUDA)
            || c.particion == SIN_PARTICION && self.alcanza_la_tabla(c.disco, &que);
        let (motor, unidad) = self.disco(c.disco)?;
        let tabla = con_tabla && self.de_sectores(c.disco).is_ok_and(|i| i.tipo == TipoUnidad::Disco);
        motor.encargar(Encargo::Trabajo(Trabajo { numero, unidad, que, tabla }))
    }

    /// Si lo que se escribe en el disco entero puede cambiar su tabla de particiones:
    /// cae fuera de donde van las particiones, o el disco no tiene una que lo diga.
    fn alcanza_la_tabla(&self, disco: u32, que: &Hacer) -> bool {
        let sector = self.de_sectores(disco).map_or(1, |i| u64::from(i.tamano_sector).max(1));
        let toca = |lba: u64, sectores: u64| {
            self.con_unidad(disco, |_, u| Ok(u.tabla.as_ref().is_none_or(|t| !t.entre_particiones(lba, sectores)))).unwrap_or(true)
        };
        match que {
            Hacer::Escribir { lba, datos, .. } => toca(*lba, datos.len() as u64 / sector),
            Hacer::Memoria { escribir: true, lba, largo, .. } => toca(*lba, *largo as u64 / sector),
            Hacer::Ceros(r) => toca(r.lba, r.sectores),
            Hacer::Descartar(rangos) => rangos.iter().any(|r| toca(r.lba, r.sectores)),
            _ => false,
        }
    }

    /// ZONA PROTEGIDA: la única función del servicio que arma un trabajo que
    /// cambia el disco o lo que tiene puesto. Antes de nada comprueba que la
    /// conexión puede escribir y que el pedido cabe en el disco o en la partición.
    fn escribir_sectores(&self, posicion: usize, c: &Peticion, material: Material) -> Result<Hacer, Error> {
        if self.conexiones[posicion].solo_lectura {
            return Err(Error::SinDerechos);
        }
        let fua = c.opciones & opciones::FUA != 0;
        Ok(match (c.operacion, material) {
            (operacion::ESCRIBIR | operacion::ESCRIBIR_MEMORIA, Material::Bytes(datos)) => {
                Hacer::Escribir { lba: self.rango(c, datos.len() as u64)?.lba, datos, fua }
            }
            (operacion::ESCRIBIR_MEMORIA, Material::Fijada(fijada)) => {
                let lba = self.rango(c, u64::from(c.largo))?.lba;
                Hacer::Memoria { escribir: true, lba, largo: c.largo as usize, fua, fijada }
            }
            (operacion::DESCARTAR | operacion::CEROS, Material::Rangos(pedidos)) => {
                let mut rangos = Vec::with_capacity(pedidos.len());
                for r in pedidos {
                    let a = self.absolutos(c.disco, c.particion, r.lba, r.sectores)?;
                    rangos.push(Rango { lba: a.lba, sectores: a.sectores });
                }
                match rangos.first() {
                    Some(&rango) if c.operacion == operacion::CEROS => Hacer::Ceros(rango),
                    _ => Hacer::Descartar(rangos),
                }
            }
            (operacion::CRUDA, Material::Bytes(cuerpo)) => {
                let mut l = Lector(&cuerpo);
                let orden = mensajes::sacar_cruda(&mut l).ok_or(Error::FormatoInvalido)?;
                let datos = l.bytes().ok_or(Error::FormatoInvalido)?.to_vec();
                if datos.len() > MAX_BYTES_DATOS {
                    return Err(Error::ArgumentoInvalido);
                }
                Hacer::Cruda { orden, datos, plazo_ms: c.largo }
            }
            (operacion::CRUDA, Material::Cruda(cuerpo, con)) => {
                let orden = mensajes::sacar_cruda(&mut Lector(&cuerpo)).ok_or(Error::FormatoInvalido)?;
                // `apartar` ya comprobó que cabe.
                let largo = c.lba as usize;
                match *con {
                    Material::Fijada(fijada) => Hacer::CrudaMemoria { orden, largo, plazo_ms: c.largo, fijada },
                    Material::Bytes(datos) => Hacer::Cruda { orden, datos, plazo_ms: c.largo },
                    _ => Hacer::Cruda { orden, datos: alloc::vec![0; largo], plazo_ms: c.largo },
                }
            }
            (operacion::VACIAR, _) => Hacer::Vaciar,
            (operacion::AHORRAR, _) => Hacer::Ahorrar(match c.particion {
                ahorro::COMO_ESTABA => Ahorro::ComoEstaba,
                ahorro::NINGUNO => Ahorro::Ninguno,
                ahorro::MEDIO => Ahorro::Medio,
                ahorro::MAXIMO => Ahorro::Maximo,
                ahorro::DORMIR_YA => Ahorro::DormirYa,
                _ => return Err(Error::ArgumentoInvalido),
            }),
            (operacion::REINICIAR, _) => Hacer::Reiniciar,
            _ => return Err(Error::ArgumentoInvalido),
        })
    }

    /// Dónde está un pendiente. `None` si su cliente se fue.
    fn pendiente(&self, numero: u64) -> Option<(usize, usize)> {
        self.conexiones
            .iter()
            .enumerate()
            .find_map(|(posicion, c)| c.pendientes.iter().position(|p| p.numero == numero).map(|i| (posicion, i)))
    }

    /// Lo que terminaron los hilos de `fijacion`. Si el pedido ya no está, la
    /// fijación y la memoria se sueltan aquí.
    fn atender_fijaciones(&mut self) {
        for listo in self.fijadores.recoger() {
            let Some((posicion, i)) = self.pendiente(listo.numero) else { continue };
            let p = &mut self.conexiones[posicion].pendientes[i];
            match listo.resultado {
                Ok(Hecho::Fijada(f)) => p.etapa = Etapa::Lista(Material::Fijada(f)),
                Ok(Hecho::Traida(datos)) => p.etapa = Etapa::Lista(Material::Bytes(datos)),
                Ok(Hecho::Llevada) => {
                    let p = self.conexiones[posicion].pendientes.remove(i);
                    let r = Respuesta { valor: u64::from(p.cabecera.largo), ..Respuesta::default() };
                    let (r, cuerpo) = p.contesta.unwrap_or((r, Vec::new()));
                    self.responder(posicion, p.id, &r, &cuerpo);
                }
                Err(e) => {
                    let p = self.conexiones[posicion].pendientes.remove(i);
                    self.responder_error(posicion, p.id, e);
                }
            }
            self.avanzar(posicion);
        }
    }

    /// Un trabajo que terminó un controlador.
    fn terminar(&mut self, numero: u64, resultado: Result<Fruto, FalloOrden>) {
        let Some((posicion, i)) = self.pendiente(numero) else { return };
        let clase = self.conexiones[posicion].pendientes[i].clase;
        if let Some(m) = &mut self.conexiones[posicion].a_medias {
            m.termino(clase, &resultado);
        }
        let p = &mut self.conexiones[posicion].pendientes[i];
        let fruto = match resultado {
            Ok(f) => f,
            // Una orden cruda que falló en el aparato contesta lo que él dijo.
            Err(FalloOrden { respuesta: Some(r), .. }) if p.cabecera.operacion == operacion::CRUDA => {
                Fruto { datos: Vec::new(), respuesta: Resultado::Cruda { respuesta: r, movidos: 0 } }
            }
            Err(f) => {
                let p = self.conexiones[posicion].pendientes.remove(i);
                self.responder_error(posicion, p.id, error_de(f.clase));
                return self.avanzar(posicion);
            }
        };
        let Fruto { datos, respuesta } = fruto;
        if let Etapa::EnCurso(destino) = &mut p.etapa
            && let Some(memoria) = destino.take()
        {
            p.etapa = Etapa::Llevando;
            if let Resultado::Cruda { respuesta, movidos } = respuesta {
                let mut e = Escritor::default();
                mensajes::poner_respuesta(&mut e, &respuesta);
                e.bytes(&[]);
                p.contesta = Some((Respuesta { valor: movidos, ..Respuesta::default() }, e.0));
            }
            let que = Tarea::Llevar { memoria, desplazamiento: p.cabecera.desplazamiento, datos };
            if let Err(e) = self.fijadores.pedir(Fijar { numero, que }) {
                let p = self.conexiones[posicion].pendientes.remove(i);
                self.responder_error(posicion, p.id, e);
            }
            return self.avanzar(posicion);
        }
        let p = self.conexiones[posicion].pendientes.remove(i);
        match self.respuesta_de(&p.cabecera, datos, respuesta) {
            Ok((r, cuerpo)) => self.responder(posicion, p.id, &r, &cuerpo),
            Err(e) => self.responder_error(posicion, p.id, e),
        }
        self.avanzar(posicion);
    }

    /// Lo que se contesta a un pedido que salió bien.
    fn respuesta_de(&self, c: &Peticion, datos: Vec<u8>, respuesta: Resultado) -> Result<(Respuesta, Vec<u8>), Error> {
        let mut r = Respuesta::default();
        let mut e = Escritor::default();
        match (c.operacion, respuesta) {
            (operacion::LEER, _) => {
                r.valor = datos.len() as u64;
                return Ok((r, datos));
            }
            (operacion::ESCRIBIR | operacion::LEER_MEMORIA | operacion::ESCRIBIR_MEMORIA, _) => r.valor = u64::from(c.largo),
            (operacion::PARTICIONES, _) => {
                return self.con_unidad(c.disco, |_, u| {
                    let tabla = u.tabla.as_ref().ok_or(Error::Hardware)?;
                    let mut cuerpo = bytes_de(&tabla.info).to_vec();
                    for p in &tabla.particiones {
                        cuerpo.extend_from_slice(bytes_de(p));
                    }
                    r.total = tabla.particiones.len() as u32;
                    r.cantidad = r.total;
                    Ok((r, cuerpo))
                });
            }
            (operacion::SALUD, Resultado::Salud(s)) => mensajes::poner_salud(&mut e, &s),
            (operacion::CRUDA, Resultado::Cruda { respuesta, movidos }) => {
                r.valor = movidos;
                mensajes::poner_respuesta(&mut e, &respuesta);
                e.bytes(&datos);
            }
            (operacion::SALUD | operacion::CRUDA, _) => {
                eprintln!("disco: el controlador del disco {} terminó una orden sin su respuesta", c.disco);
                return Err(Error::Hardware);
            }
            _ => {}
        }
        Ok((r, e.0))
    }
}

/// El error que ve el cliente; el detalle ya se mostró y quedó en el registro.
fn error_de(clase: ClaseFallo) -> Error {
    match clase {
        ClaseFallo::NoSoportado => Error::NoSoportado,
        ClaseFallo::Argumento => Error::ArgumentoInvalido,
        ClaseFallo::FueraDeRango => Error::FueraDeRango,
        ClaseFallo::SoloLectura => Error::SinDerechos,
        ClaseFallo::SinMedio | ClaseFallo::Ausente => Error::NoEncontrado,
        ClaseFallo::MedioCambiado | ClaseFallo::Suspendido => Error::EstadoIncorrecto,
        ClaseFallo::Reservada => Error::Ocupado,
        ClaseFallo::Cancelada => Error::Cancelado,
        ClaseFallo::Medio
        | ClaseFallo::Proteccion
        | ClaseFallo::SinEspacio
        | ClaseFallo::NoLista
        | ClaseFallo::Plazo
        | ClaseFallo::Enlace
        | ClaseFallo::Aparato
        | ClaseFallo::Secuencial => Error::Hardware,
    }
}

/// Lo que dice `MEDIO` que se haga.
fn medio_de(cual: u32) -> Result<Medio, Error> {
    Ok(match cual {
        medio::EXPULSAR => Medio::Expulsar,
        medio::CARGAR => Medio::Cargar,
        medio::BLOQUEAR => Medio::Bloquear(true),
        medio::PERMITIR => Medio::Bloquear(false),
        _ => return Err(Error::ArgumentoInvalido),
    })
}

fn canal_de(manijas: Vec<ManijaRecibida>) -> Result<Canal, Error> {
    let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
    if recibida.tipo != Some(TipoObjeto::Canal) {
        return Err(Error::TipoIncorrecto);
    }
    Ok(Canal::desde_manija(recibida.manija))
}

/// La dirección PCI de un controlador, o dónde cuelga el que no lo es.
fn direccion(d: u32, ruta: &str) -> String {
    if d & BIT_PUBLICADO != 0 {
        return String::from(ruta);
    }
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xFF, (d >> 3) & 0x1F, d & 7)
}

fn nombre_tipo(tipo: TipoUnidad) -> &'static str {
    match tipo {
        TipoUnidad::Disco => "disco",
        TipoUnidad::Optica => "lectora óptica",
        TipoUnidad::Cinta => "cinta",
        TipoUnidad::Otra(_) => "otro (solo órdenes crudas)",
    }
}

/// Un disco que contestó IDENTIFY DEVICE.
fn es_ata(i: &InfoUnidad) -> bool {
    i.tipo == TipoUnidad::Disco && i.sabe(sabe::CRUDA_ATA) && i.identificacion.len() == ata::LARGO_IDENTIFICAR
}

/// La `InfoDisco` de una unidad.
fn info_de(indice: u32, controlador: u32, u: &Unidad) -> InfoDisco {
    let i = &u.info;
    let mut d = InfoDisco {
        indice,
        controlador,
        puerto: i.lugar.puerto,
        tipo: match i.tipo {
            TipoUnidad::Disco => tipo_disco::ATA,
            TipoUnidad::Optica => tipo_disco::ATAPI,
            TipoUnidad::Cinta | TipoUnidad::Otra(_) => tipo_disco::OTRO,
        },
        sectores: i.sectores,
        tamano_sector: if i.tamano_sector == 0 { 512 } else { i.tamano_sector },
        tamano_fisico: i.tamano_fisico.max(i.tamano_sector).max(512),
        alineacion: i.alineacion,
        profundidad: i.cola.max(i.limites.profundidad).max(1),
        velocidad: i.velocidad,
        rotacion: i.rotacion,
        interrupcion: match i.aviso {
            Aviso::Sondeo => interrupcion::SONDEO,
            Aviso::Linea => interrupcion::LINEA,
            Aviso::Msi => interrupcion::MSI,
            Aviso::MsiX => interrupcion::MSIX,
        },
        comandos: u.contadores.ordenes,
        errores: u.contadores.errores,
        recuperaciones: u.contadores.recuperaciones,
        sectores_leidos: u.contadores.sectores_leidos,
        sectores_escritos: u.contadores.sectores_escritos,
        ..InfoDisco::default()
    };
    let mut marcas = alloc::vec![
        (i.rotacion == 1, bandera::NO_ROTATORIO),
        (i.esta(estado::CACHE_ESCRITURA), bandera::CACHE_ESCRITURA),
        (i.esta(estado::CACHE_LECTURA), bandera::CACHE_LECTURA),
        (i.esta(estado::BLOQUEADA), bandera::SEGURIDAD_BLOQUEADA),
        (i.esta(estado::CAIDA), bandera::CAIDO),
        (i.esta(estado::SOLO_LECTURA), bandera::SOLO_LECTURA),
        (i.esta(estado::SIN_MEDIO), bandera::SIN_MEDIO),
        (i.sabe(sabe::DESCARTAR), bandera::TRIM),
        (i.sabe(sabe::DESCARTE_EN_CEROS), bandera::RECORTE_DA_CEROS),
    ];
    // Lo que solo dice un IDENTIFY DEVICE.
    if es_ata(i)
        && let Ok(a) = ata::interpretar_cualquiera(&i.identificacion)
    {
        d.version_ata = a.version_ata;
        if d.velocidad == 0 {
            d.velocidad = a.velocidad;
        }
        marcas.extend([
            (a.ncq, bandera::NCQ),
            (i.sabe(sabe::COLA), bandera::USA_NCQ),
            (a.trim, bandera::TRIM),
            (a.lba48, bandera::LBA48),
            (a.vaciar_ext, bandera::VACIAR_EXT),
            (a.recorte_da_ceros, bandera::RECORTE_DA_CEROS),
            (a.recorte_determinado, bandera::RECORTE_DETERMINADO),
        ]);
    }
    d.banderas = marcas.iter().filter(|(cierto, _)| *cierto).fold(0, |b, (_, bit)| b | bit);
    fijar_texto(&mut d.modelo, &i.modelo);
    fijar_texto(&mut d.serie, &i.serie);
    fijar_texto(&mut d.firmware, &i.firmware);
    d
}
