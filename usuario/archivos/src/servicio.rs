//! El servicio de archivos: su estado, el bucle de eventos, las conexiones,
//! la escritura diferida, la energía y la presión de memoria.
//!
//! Corre en **un solo hilo** (el que llama a `atender`): un puerto recibe lo
//! que llega por todas las conexiones, los eventos de energía, la señal de
//! presión de memoria del grupo, los paquetes del paginador de los archivos
//! mapeados y el aviso del hilo de escritura diferida. Una petición se
//! atiende entera antes de empezar la siguiente, así que ni los volúmenes ni
//! las cachés necesitan candados, y lo que un formato escribe nunca se
//! adelanta a una barrera (`vaciar`).
//!
//! # Escritura diferida
//! Un hilo propio (`hilo_diferido`) mira, sin tocar nada del estado, el
//! instante en que vence lo sucio más viejo (que el hilo del servicio publica
//! en `Compartido::vence_ns` tras cada evento) y, al llegar, encola en el
//! puerto un aviso para que el hilo del servicio lleve al medio lo vencido.
//! Así el vaciado nunca corre a la vez que una petición.
//!
//! El vaciado va **por partes** ([`Vaciado`]): un tramo de tiempo acotado y
//! vuelta a atender a los clientes, hasta terminar. En un medio lento, llevar
//! todo de una vez dejaba a todos los clientes esperando más que su plazo
//! (E-271). Después de cada
//! tramo los clientes tienen un turno igual de largo: quien hace una petición
//! tras otra no espera un tramo por cada una (E-279).
//!
//! # Lo que no detiene a los clientes
//! El servicio no espera al medio (E-306):
//! - **Escribir** en un disco lo hace otro hilo (`escritor`), en orden, a partir de
//!   copias; ni las barreras de los formatos esperan. Un `VACIAR` se contesta
//!   cuando lo suyo ya llegó (`avanzar_asegurados`).
//! - **Leer** lo hace otro (`lector`), en los formatos que se pueden repetir. Una
//!   petición que solo mira se corre sin esperar: si le falta algo del aparato, se
//!   encarga, la petición se **aplaza** y se repite entera cuando llega. Una que
//!   cambia algo no se puede cortar a medias: antes se mira así lo que va a
//!   necesitar (`calentar`) y después corre esperando lo poco que falte. Lo mismo con
//!   las páginas de lo mapeado y con lo que se anticipa.
//! - Quien **escribe** con lo sucio pasado de su máximo se aplaza hasta que baje: va
//!   al paso del medio él, y no los demás.
//!
//! Sí se espera al desmontar, al dormir y cuando falta memoria.
//!
//! Lo que se lee por adelantado va después de contestar, por partes entre tanda y
//! tanda de peticiones.
//!
//! # Energía
//! Como `disco` y `red`: `SUSPENDIENDO` lleva **todo** al medio antes de dar
//! la conformidad (`confirmar`); `REANUDADO` solo se anota.
//!
//! # Presión de memoria
//! Al activarse `PRESION_MEMORIA` (o `MEMORIA_CRITICA`) en el grupo, se
//! sueltan las páginas y los bloques limpios menos usados hasta que la señal
//! se apague o no quede nada limpio; si sigue (o es crítica), se lleva lo
//! sucio al medio y se suelta también. Lo sucio nunca se suelta sin escribirlo.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::hilo::{self, HiloUnido};
use nv::interfaz::{Paquete, derechos, modo_espera, senales};
use nv::tiempo::{Instante, monotonico, pared};
use nv::{Canal, Error, Grupo, Memoria, Paginador, Puerto, eprintln};
use comun::archivos::{Credencial, ErrorArchivos, Permisos, Tiempo};
use comun::bloques::ErrorBloques;

use crate::bloques::CacheBloques;
use crate::codec::{Escritor, Lector};
use crate::estado::{
    Aplazado, Asegurando, Candado, Compartido, Conexion, Ctx, Espacio, Espera, Fallo, IdEspacio, IdMontaje, Mapeo, Montaje, Montando,
    QueAplazado, Salida, Ubicacion, Volumen,
};
use crate::formatos::Formato;
use crate::paginas::{Anticipo, CachePaginas, IdVolumen, Secuencia};
use crate::protocolo::{
    Configuracion, Estadisticas, Peticion, Respuesta, abrir, codificar_error, mapear, operacion, resolver,
};
use crate::versiones::Versiones;

/// Las claves de conexión van desde aquí.
pub const BASE_CONEXION: u64 = 1 << 32;
/// Las claves de mapeo (paquetes del paginador) van desde aquí.
pub const BASE_PAGINADOR: u64 = 2 << 32;
const CLAVE_ENERGIA: u64 = 1;
const CLAVE_GRUPO: u64 = 2;
const CLAVE_DIFERIDO: u64 = 3;
/// Marca que el servicio se pone a sí mismo (`mapeos.rs#drenar_paginador`).
pub(crate) const CLAVE_MARCA: u64 = 4;
/// Algo salió de la cola de un escritor.
pub(crate) const CLAVE_ESCRITO: u64 = 5;
/// Un lector trajo algo.
pub(crate) const CLAVE_LEIDO: u64 = 6;

/// Nombre con que el servicio se anota para los eventos de energía.
const NOMBRE_ENERGIA: &str = "archivos";

/// Valores de la configuración al arrancar.
pub const CONFIGURACION_PREDETERMINADA: Configuracion = Configuracion {
    plazo_ms: 5_000,
    maximo_sucio_paginas: 4_096,
    maximo_paginas: 262_144,
    maximo_bloques_bytes: 256 * 1024 * 1024,
    anticipacion_maxima: 128,
    maximo_abiertos: 65_536,
};

/// Espera tras la que se vuelve a mirar si sigue la presión de memoria.
const ESPERA_PRESION_NS: i64 = 1_000_000_000;
/// Espera tras la que se reintenta cerrar una caché de bloques que falló.
const ESPERA_CIERRE_NS: i64 = 1_000_000_000;

/// Cada cuánto se mira si un escritor o un lector terminó, por si su aviso no cupo
/// en el puerto.
const ESPERA_AVISO_NS: i64 = 100_000_000;
/// Veces que algo se corre sin esperar al aparato; después, esperando: así termina
/// aunque lo que trae se vaya antes de usarse.
const INTENTOS_SIN_ESPERAR: u32 = 64;
/// En los intentos, que lo último que faltó es de un disco óptico: dañado puede tardar
/// minutos, así que esperarlo detendría a todos. Tiene su propio tope, solo para que
/// nada se repita sin fin.
const DE_OPTICA: u32 = 1 << 31;
const INTENTOS_OPTICA: u32 = 1 << 16;

/// Si lo que ya se aplazó esas veces se corre otra vez sin esperar al aparato.
pub(crate) fn se_aplaza(intentos: u32) -> bool {
    intentos & DE_OPTICA != 0 || intentos < INTENTOS_SIN_ESPERAR
}
/// Anticipos que se le encargan al lector a la vez.
const ANTICIPOS_A_LA_VEZ: usize = 2;
/// Tras un fallo al llevar algo al formato, cuánto no se aplaza a quien escribe: lo
/// sucio puede no bajar nunca.
const SIN_FRENO_TRAS_FALLO_NS: i64 = 5_000_000_000;

/// Peticiones de una misma conexión que se atienden antes de mirar a las demás.
const PETICIONES_POR_TURNO: usize = 64;
/// Páginas de un archivo que se llevan al formato en un paso del vaciado.
const PAGINAS_POR_PASO: usize = 64;
/// Bloques que se llevan al aparato, como mucho, en un paso del vaciado, que
/// dura `TRAMO_NS`.
const BLOQUES_POR_PASO: usize = 8192;
/// Bloques que se dejan acumular para la barrera de un formato, que los escribe
/// de una vez.
const BLOQUES_POR_BARRERA: usize = 8192;
/// Páginas de otros archivos que van con el que se pide asegurar: lo que pesa
/// una barrera (4 MiB).
const PAGINAS_ACOMPANANTES: usize = 1024;
/// Cuánto dura el tramo de vaciado entre dos tandas de peticiones.
const TRAMO_NS: i64 = 100_000_000;

/// Un vaciado en curso: qué falta llevar al medio. Avanza por pasos.
pub(crate) struct Vaciado {
    /// Lo pidió el exceso de lo sucio (si no, el plazo).
    por_exceso: bool,
    /// Se lleva lo sucio desde este instante o antes.
    limite: i64,
    /// El archivo que se está llevando y cuántas páginas sucias tenía al
    /// empezar que falten: lo que se escriba mientras tanto espera su plazo.
    archivo: Option<(IdVolumen, u64, usize)>,
    /// Los volúmenes a los que se les llevó algún archivo.
    tocados: Vec<IdVolumen>,
    /// Terminados los archivos, lo que falta de cada caché de bloques.
    bloques: Option<VecDeque<BloquesPorLlevar>>,
    /// Hubo algún archivo que llevar.
    hubo: bool,
}

struct BloquesPorLlevar {
    volumen: IdVolumen,
    limite: i64,
    /// Al final va la barrera del formato (se le llevaron archivos).
    barrera: bool,
    escribio: bool,
}

/// El servicio.
pub struct Servicio {
    pub(crate) puerto: Arc<Puerto>,
    pub(crate) energia: Option<Oyente>,
    pub(crate) paginador: Option<Paginador>,
    pub(crate) grupo: Option<Grupo>,
    pub(crate) formatos: Vec<Formato>,
    pub(crate) conexiones: BTreeMap<u64, Conexion>,
    pub(crate) siguiente_conexion: u64,
    /// Conexiones ya cerradas de las que todavía cuelga alguna, con su creador:
    /// sin esto, lo que ellas crearon no se podría revocar.
    pub(crate) cerradas: BTreeMap<u64, Option<u64>>,
    /// Lo cedido y sin recibir (`CEDER`): el identificador del objeto que lo
    /// representa, y la conexión y el número de lo abierto.
    pub(crate) cesiones: BTreeMap<u64, (u64, u32)>,
    pub(crate) espacios: BTreeMap<IdEspacio, Espacio>,
    pub(crate) siguiente_espacio: IdEspacio,
    pub(crate) espacio_principal: IdEspacio,
    pub(crate) montajes: BTreeMap<IdMontaje, Montaje>,
    pub(crate) siguiente_montaje: IdMontaje,
    pub(crate) montado_en: BTreeMap<Ubicacion, IdMontaje>,
    pub(crate) volumenes: BTreeMap<IdVolumen, Volumen>,
    pub(crate) siguiente_volumen: IdVolumen,
    pub(crate) paginas: CachePaginas,
    pub(crate) mapeos: BTreeMap<u64, Mapeo>,
    pub(crate) siguiente_mapeo: u64,
    /// El mapeo de cada nodo mapeado.
    pub(crate) mapeo_de_nodo: BTreeMap<(IdVolumen, u64), u64>,
    /// La memoria por la que pasa lo que se entrega a los mapeos, y su tamaño.
    pub(crate) fuente: Option<(Memoria, u64)>,
    /// Donde se junta lo que se entrega a los mapeos.
    pub(crate) trabajo: Vec<u8>,
    /// Los `VACIAR` sin contestar, en el orden en que llegaron.
    pub(crate) asegurando: VecDeque<Asegurando>,
    /// Lo que se repite cuando llegue lo que espera, en el orden en que llegó.
    pub(crate) aplazados: Vec<Aplazado>,
    pub(crate) montando: Vec<Montando>,
    /// Lo que se está haciendo no espera al aparato.
    pub(crate) sin_esperar: bool,
    /// Candados de tramos de cada nodo de cada volumen.
    pub(crate) candados: BTreeMap<(IdVolumen, u64), Vec<Candado>>,
    /// Cuántas veces ha cambiado cada cosa, para los clientes, y su memoria.
    versiones: Option<(Versiones, Memoria)>,
    /// Para los nombres de paso (sin nombre, intercambiar).
    pub(crate) siguiente_paso: u64,
    /// Paquetes que se sacaron del puerto mientras se esperaba otra cosa.
    pub(crate) pendientes: VecDeque<Paquete>,
    pub(crate) config: Configuracion,
    pub(crate) est: Estadisticas,
    pub(crate) compartido: Arc<Compartido>,
    pub(crate) hilo: Option<HiloUnido>,
    pub(crate) cierres_fallidos: Vec<(String, CacheBloques)>,
    pub(crate) rearmar_presion: Option<i64>,
    pub(crate) vaciado: Option<Vaciado>,
    /// Hasta cuándo es el turno de los clientes con un vaciado a medias (reloj
    /// monotónico, ns).
    pub(crate) turno_hasta: i64,
    /// Algún cliente pidió algo desde que empezó el último tramo.
    pub(crate) hubo_peticion: bool,
    /// Cuándo falló por última vez llevar algo al formato (reloj monotónico, ns).
    pub(crate) fallo_al_vaciar: Option<i64>,
    /// La hora de la petición que se atiende (reloj de pared).
    pub(crate) hora: Tiempo,
    /// El instante de la petición que se atiende (reloj monotónico, ns).
    pub(crate) ahora_ns: i64,
    /// Qué se estaba haciendo (la ruta), para el texto de un fallo.
    pub(crate) contexto: String,
    /// Lo que un formato dijo de por qué no pudo montar (D-035): se agrega al
    /// texto del fallo que recibe quien montó.
    pub(crate) motivo_montaje: String,
}

fn nombre_de_operacion(op: u32) -> &'static str {
    match op {
        operacion::ABRIR => "abrir",
        operacion::CERRAR => "cerrar",
        operacion::LEER => "leer",
        operacion::ESCRIBIR => "escribir",
        operacion::LEER_MEMORIA => "leer a memoria",
        operacion::ESCRIBIR_MEMORIA => "escribir desde memoria",
        operacion::POSICION => "posición",
        operacion::ATRIBUTOS => "atributos",
        operacion::ATRIBUTOS_RUTA => "atributos de la ruta",
        operacion::CAMBIAR => "cambiar atributos",
        operacion::CAMBIAR_RUTA => "cambiar atributos de la ruta",
        operacion::LEER_DIRECTORIO => "leer directorio",
        operacion::CREAR_DIRECTORIO => "crear directorio",
        operacion::CREAR_SIMBOLICO => "crear enlace simbólico",
        operacion::LEER_ENLACE => "leer enlace simbólico",
        operacion::ENLAZAR => "enlazar",
        operacion::RENOMBRAR => "renombrar",
        operacion::BORRAR => "borrar",
        operacion::QUITAR_DIRECTORIO => "quitar directorio",
        operacion::VACIAR => "vaciar",
        operacion::MONTAR => "montar",
        operacion::DESMONTAR => "desmontar",
        operacion::MONTAJES => "montajes",
        operacion::INFO_VOLUMEN => "información del volumen",
        operacion::CREAR_CONEXION => "crear conexión",
        operacion::CREDENCIAL => "credencial",
        operacion::MAPEAR => "mapear",
        operacion::DESMAPEAR => "desmapear",
        operacion::ESTADISTICAS => "estadísticas",
        operacion::ENERGIA => "energía",
        operacion::CONFIGURAR => "configurar",
        operacion::ACCESO => "acceso",
        operacion::REVOCAR => "revocar conexión",
        operacion::RESOLVER => "resolver",
        operacion::CREAR_NODO => "crear nodo especial",
        operacion::LEER_EXTENDIDO => "leer atributo extendido",
        operacion::FIJAR_EXTENDIDO => "fijar atributo extendido",
        operacion::LISTAR_EXTENDIDOS => "listar atributos extendidos",
        operacion::BLOQUEAR => "bloquear",
        operacion::CREAR_SIN_NOMBRE => "crear sin nombre",
        operacion::UBICAR => "ubicar",
        operacion::CEDER => "ceder lo abierto",
        operacion::RECIBIR => "recibir lo cedido",
        operacion::VERSIONES => "versiones",
        operacion::BUSCAR_DATOS => "buscar datos o huecos",
        operacion::CAMBIAR_TRAMO => "cambiar un tramo",
        operacion::BANDERAS => "banderas del nodo",
        _ => "operación desconocida",
    }
}

/// Si la petición solo mira: se puede cortar en cualquier lectura y repetir entera.
fn solo_mira(p: &Peticion) -> bool {
    match p.operacion {
        operacion::ABRIR | operacion::RESOLVER => p.opciones & (abrir::CREAR | abrir::TRUNCAR) == 0,
        operacion::LEER
        | operacion::LEER_MEMORIA
        | operacion::ATRIBUTOS
        | operacion::ATRIBUTOS_RUTA
        | operacion::LEER_DIRECTORIO
        | operacion::LEER_ENLACE
        | operacion::LEER_EXTENDIDO
        | operacion::LISTAR_EXTENDIDOS
        | operacion::INFO_VOLUMEN
        | operacion::ACCESO
        | operacion::UBICAR
        | operacion::BUSCAR_DATOS => true,
        operacion::BANDERAS => p.opciones == 0,
        _ => false,
    }
}

/// Si la petición no cambia nada de lo que otro pudo leer y guardar. Todo lo que no esté
/// aquí ni en `solo_mira` cuenta como cambio.
fn no_cambia(p: &Peticion) -> bool {
    solo_mira(p)
        || match p.operacion {
            // Con el mapeo escribible nada suyo se guarda, hasta que se suelta.
            operacion::MAPEAR => p.opciones & mapear::ESCRIBIR == 0,
            operacion::CERRAR
            | operacion::DESMAPEAR
            | operacion::POSICION
            | operacion::VACIAR
            | operacion::MONTAJES
            | operacion::CREAR_CONEXION
            | operacion::CREDENCIAL
            | operacion::ESTADISTICAS
            | operacion::ENERGIA
            | operacion::CONFIGURAR
            | operacion::BLOQUEAR
            | operacion::CEDER
            | operacion::RECIBIR
            | operacion::VERSIONES => true,
            _ => false,
        }
}

fn es_pendiente<T>(r: &Result<T, Fallo>) -> bool {
    matches!(r, Err(Fallo::Archivos(ErrorArchivos::Bloques(ErrorBloques::Pendiente))))
}

impl Servicio {
    /// Prepara el servicio: su puerto, la suscripción a energía y presión,
    /// el espacio de nombres principal (con una raíz en memoria), la primera
    /// conexión (la del dueño de la máquina) y el hilo de escritura diferida.
    pub fn nuevo(
        canal: Canal,
        grupo: Option<Grupo>,
        formatos: Vec<Formato>,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Arc::new(Puerto::crear().map_err(|e| ("PuertoCrear", e))?);
        let energia = Self::oyente_de_energia(&puerto);
        let paginador = match Paginador::crear(0) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("archivos: no hay paginador de usuario ({}): no se podrán mapear archivos", e.nombre());
                None
            }
        };
        let versiones = match Versiones::nuevas() {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("archivos: sin memoria para las versiones: {} ({:?}); nadie guardará lo que lea", e.nombre(), e);
                None
            }
        };
        let config = CONFIGURACION_PREDETERMINADA;
        let mut paginas = CachePaginas::nueva(
            config.maximo_paginas as usize,
            config.maximo_sucio_paginas as usize,
            config.anticipacion_maxima as u32,
        );
        paginas.versiones = versiones.as_ref().map(|(v, _)| *v);
        let compartido = Arc::new(Compartido {
            vence_ns: AtomicI64::new(i64::MAX),
            pedido: AtomicBool::new(false),
            parar: AtomicBool::new(false),
        });
        let mut s = Servicio {
            puerto,
            energia,
            paginador,
            grupo,
            formatos,
            conexiones: BTreeMap::new(),
            siguiente_conexion: 1,
            cerradas: BTreeMap::new(),
            cesiones: BTreeMap::new(),
            espacios: BTreeMap::new(),
            siguiente_espacio: 1,
            espacio_principal: 0,
            montajes: BTreeMap::new(),
            siguiente_montaje: 1,
            montado_en: BTreeMap::new(),
            volumenes: BTreeMap::new(),
            siguiente_volumen: 1,
            paginas,
            mapeos: BTreeMap::new(),
            siguiente_mapeo: 1,
            mapeo_de_nodo: BTreeMap::new(),
            fuente: None,
            trabajo: Vec::new(),
            asegurando: VecDeque::new(),
            aplazados: Vec::new(),
            montando: Vec::new(),
            sin_esperar: false,
            candados: BTreeMap::new(),
            versiones,
            siguiente_paso: 1,
            pendientes: VecDeque::new(),
            config,
            est: Estadisticas::default(),
            compartido,
            hilo: None,
            cierres_fallidos: Vec::new(),
            rearmar_presion: None,
            vaciado: None,
            turno_hasta: 0,
            hubo_peticion: false,
            fallo_al_vaciar: None,
            hora: Tiempo::ORIGEN,
            ahora_ns: 0,
            contexto: String::new(),
            motivo_montaje: String::new(),
        };
        s.actualizar_hora();
        if let Some(g) = &s.grupo {
            s.puerto
                .observar(
                    g.manija(),
                    CLAVE_GRUPO,
                    senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA,
                    modo_espera::UNA_VEZ,
                )
                .map_err(|e| ("ObjetoEsperarAsincrono (grupo)", e))?;
        }
        let espacio = s
            .crear_espacio_nuevo(0, 0, Permisos::desde_bits(0o755), true)
            .map_err(|_| ("crear el espacio de nombres", Error::SinMemoria))?;
        s.espacio_principal = espacio;
        s.agregar_conexion(canal, Credencial::dueno_de_la_maquina(0, 0), espacio, false, None)
            .map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        let puerto = s.puerto.clone();
        let compartido = s.compartido.clone();
        let unido = hilo::lanzar("archivos-diferido", move || hilo_diferido(puerto, compartido))
            .map_err(|e| ("HiloCrear", e))?;
        s.hilo = Some(unido);
        Ok(s)
    }

    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!(
                        "archivos: no se pudo observar los eventos de energía: {} ({:?}); no llevará todo al medio antes de dormir",
                        e.nombre(),
                        e
                    );
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                eprintln!(
                    "archivos: el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no llevará todo al medio antes de dormir"
                );
                None
            }
            Err(e) => {
                eprintln!("archivos: no se pudo crear su oyente de energía: {} ({:?})", e.nombre(), e);
                None
            }
        }
    }

    /// Fija la hora de lo que se va a atender.
    pub(crate) fn actualizar_hora(&mut self) {
        let ns = pared();
        self.hora = Tiempo::nuevo(ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000) as u32);
        self.ahora_ns = monotonico();
    }

    // ---- Bucle -----------------------------------------------------------

    /// Atiende para siempre. Si el puerto falla, lo escribe completo y
    /// devuelve `-(Error)`.
    pub fn atender(&mut self) -> i64 {
        loop {
            let mut paquetes: Vec<Paquete> = self.pendientes.drain(..).collect();
            let plazo = if !paquetes.is_empty() || (self.paginas.hay_anticipos() && self.cabe_anticipo()) {
                Instante::ahora().plazo()
            } else {
                // Lo que falta puede ser el fin del turno de los clientes, un
                // escritor, un lector (avisan) o mirar otra vez la presión.
                let turno = self.toca_vaciar().then_some(if self.es_turno_de_clientes() { self.turno_hasta } else { 0 });
                let aviso = (self.hay_vuelo() || !self.asegurando.is_empty() || !self.aplazados.is_empty())
                    .then(|| monotonico().saturating_add(ESPERA_AVISO_NS));
                match [turno, aviso, self.rearmar_presion].into_iter().flatten().min() {
                    Some(t) => Instante::desde_ns(t).plazo(),
                    None => Instante::INFINITO.plazo(),
                }
            };
            match self.puerto.esperar_varios(64, plazo) {
                Ok(p) => paquetes.extend(p),
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("archivos: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    self.compartido.parar.store(true, Ordering::Release);
                    return -(e as i64);
                }
            }
            self.actualizar_hora();
            let ocioso = paquetes.is_empty();
            for p in paquetes {
                self.atender_paquete(p);
            }
            self.anticipar(ocioso);
            self.mantenimiento();
            self.reanudar_aplazados();
            self.avanzar_asegurados();
            if nv::medir::toca_contar() {
                nv::medir::contadores("archivos", &self.estadisticas());
            }
        }
    }

    /// Trae una parte de lo que conviene leer por adelantado.
    fn anticipar(&mut self, ocioso: bool) {
        if self.cabe_anticipo()
            && let Some(a) = self.paginas.siguiente_anticipo(ocioso)
        {
            self.traer_anticipo(a, 0);
        }
    }

    /// Los demás anticipos esperan a que vuelva alguno: el lector no se llena de lo
    /// que nadie ha pedido.
    fn cabe_anticipo(&self) -> bool {
        self.aplazados.iter().filter(|a| matches!(a.que, QueAplazado::Anticipo(_))).count() < ANTICIPOS_A_LA_VEZ
    }

    fn traer_anticipo(&mut self, a: Anticipo, intentos: u32) {
        let antes = self.esperar_lecturas(!se_aplaza(intentos));
        let r = match self.volumenes.get_mut(&a.vol) {
            Some(vol) => self.paginas.anticipar(vol.volumen.como_sistema(), &a),
            None => Ok(()),
        };
        if r == Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente)) {
            self.aplazar(QueAplazado::Anticipo(a), intentos);
        }
        self.esperar_lecturas(antes);
    }

    fn es_turno_de_clientes(&self) -> bool {
        self.hubo_peticion && monotonico() < self.turno_hasta
    }

    // ---- Lo que no se espera --------------------------------------------

    /// Si lo que se haga desde ahora espera al aparato o da `Pendiente`. Devuelve
    /// cómo estaba.
    pub(crate) fn esperar_lecturas(&mut self, si: bool) -> bool {
        let antes = !core::mem::replace(&mut self.sin_esperar, !si);
        for (_, c) in self.caches() {
            c.esperar_lecturas(si);
        }
        antes
    }

    /// Las cachés de bloques de lo montado y de lo que se está montando.
    fn caches(&self) -> impl Iterator<Item = (IdVolumen, &CacheBloques)> {
        let montadas = self.volumenes.iter().filter_map(|(id, v)| Some((*id, v.cache.as_ref()?)));
        montadas.chain(self.montando.iter().map(|m| (m.id, &m.cache)))
    }

    /// Encarga lo que faltó y deja `que` para repetirlo cuando llegue. Se llama antes
    /// de volver a cambiar si se esperan las lecturas.
    pub(crate) fn aplazar(&mut self, que: QueAplazado, intentos: u32) {
        let urgente = !matches!(que, QueAplazado::Anticipo(_));
        let pedido = self.caches().find_map(|(id, c)| Some((Espera::Lectura(id, c.pedir_falta(urgente)?), c.es_optica())));
        let (espera, optica) = pedido.unwrap_or((Espera::Nada, false));
        let veces = (intentos & !DE_OPTICA).saturating_add(1);
        let intentos = if optica && veces < INTENTOS_OPTICA { veces | DE_OPTICA } else { veces };
        self.aplazados.push(Aplazado { que, espera, intentos });
    }

    pub(crate) fn olvidar_aplazados_de(&mut self, conexion: u64) {
        let suyo = |a: &Aplazado| matches!(a.que, QueAplazado::Peticion { clave, .. } if clave == conexion);
        let (suyos, quedan): (Vec<Aplazado>, Vec<Aplazado>) = core::mem::take(&mut self.aplazados).into_iter().partition(suyo);
        self.aplazados = quedan;
        for a in suyos {
            if let Espera::Lectura(vid, numero) = a.espera
                && !self.aplazados.iter().any(|x| x.espera == a.espera)
                && let Some((_, c)) = self.caches().find(|c| c.0 == vid)
            {
                c.dejar_pedido(numero);
            }
        }
        self.montando.retain(|m| m.conexion != conexion);
    }

    /// Repite lo aplazado que ya tiene lo que esperaba.
    fn reanudar_aplazados(&mut self) {
        let mut listas = Vec::new();
        for (id, c) in self.caches() {
            listas.extend(c.recoger_lecturas().into_iter().map(|(numero, sirvio)| (id, numero, sirvio)));
        }
        if self.aplazados.is_empty() {
            return;
        }
        let hay_sitio = !self.falta_sitio();
        let hay: Vec<IdVolumen> = self.caches().map(|c| c.0).collect();
        let mut listos = Vec::new();
        for mut a in core::mem::take(&mut self.aplazados) {
            let listo = match a.espera {
                Espera::Nada => true,
                Espera::Sitio => hay_sitio,
                Espera::Lectura(vid, _) if !hay.contains(&vid) => true,
                Espera::Lectura(vid, numero) => match listas.iter().find(|l| (l.0, l.1) == (vid, numero)) {
                    Some((_, _, sirvio)) => {
                        if !sirvio {
                            // El fallo lo da, completo, quien lo encuentre esperando.
                            a.intentos = INTENTOS_SIN_ESPERAR;
                        }
                        true
                    }
                    None => false,
                },
            };
            if listo { listos.push(a) } else { self.aplazados.push(a) }
        }
        for a in listos {
            match a.que {
                QueAplazado::Peticion { clave, peticion } => self.atender_peticion(clave, peticion, a.intentos),
                QueAplazado::Pagina(p) => self.atender_paginador(p, a.intentos),
                QueAplazado::Anticipo(x) => self.traer_anticipo(x, a.intentos),
            }
        }
    }

    /// Lo sucio pasó de su máximo y está bajando: quien quiera escribir más espera.
    fn falta_sitio(&self) -> bool {
        self.paginas.sucias() > self.paginas.maximo_sucias
            && self.fallo_al_vaciar.is_none_or(|t| monotonico().saturating_sub(t) > SIN_FRENO_TRAS_FALLO_NS)
    }

    /// Dónde va leyendo un archivo abierto.
    fn lugar_de_lectura(&mut self, clave: u64, manija: u32) -> Option<(&mut u64, &mut Secuencia)> {
        let f = self.conexiones.get_mut(&clave)?.archivos.get_mut(&manija)?;
        Some((&mut f.posicion, &mut f.secuencia))
    }

    fn atender_paquete(&mut self, p: Paquete) {
        if p.clave >= BASE_PAGINADOR {
            self.hubo_peticion = true;
            let desde = nv::medir::ahora();
            self.atender_paginador(p, 0);
            if let Some(ns) = nv::medir::desde(desde) {
                nv::medir::anotar(nv::medir::nota::PAGINADOR, ns, &[]);
            }
        } else if p.clave >= BASE_CONEXION {
            self.atender_conexion(p.clave);
        } else {
            match p.clave {
                CLAVE_ENERGIA => self.atender_energia(),
                CLAVE_GRUPO => self.atender_presion(),
                CLAVE_DIFERIDO => self.atender_diferido(),
                _ => {}
            }
        }
    }

    // ---- Conexiones y peticiones ----------------------------------------

    /// Atiende lo que haya llegado por la conexión, hasta un tope: lo que
    /// quede sigue señalado en el puerto. Con una lectura en secuencia, el tope es
    /// la que da qué anticipar.
    fn atender_conexion(&mut self, clave: u64) {
        for turno in 0..PETICIONES_POR_TURNO {
            if turno > 0 && self.paginas.hay_anticipo_seguro() && self.cabe_anticipo() {
                return;
            }
            let Some(conexion) = self.conexiones.get(&clave) else { return };
            match conexion.canal.leer_peticion() {
                Ok(p) => self.atender_peticion(clave, p, 0),
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("archivos: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            }
        }
    }

    /// `intentos` son las veces que ya se aplazó.
    fn atender_peticion(&mut self, clave: u64, mut peticion: PeticionCanal, intentos: u32) {
        self.actualizar_hora();
        self.est.peticiones += u64::from(intentos == 0);
        self.hubo_peticion = true;
        let id = peticion.id;
        let mut manijas = core::mem::take(&mut peticion.manijas);
        let Some(conexion) = self.conexiones.get(&clave) else { return };
        // Una conexión revocada ya no hace nada: ni siquiera preguntar quién
        // es. La operación que pidió se nombra en el texto del error (D-035).
        if conexion.revocada {
            let nombre = match Peticion::leer(&mut Lector::nuevo(&peticion.datos)) {
                Ok(h) => nombre_de_operacion(h.operacion),
                Err(_) => "petición",
            };
            self.est.rechazadas_por_revocada += 1;
            self.montando.retain(|m| (m.conexion, m.peticion) != (clave, id));
            self.responder_fallo(clave, id, nombre, Fallo::Archivos(ErrorArchivos::Revocada));
            drop(manijas);
            return;
        }
        let c = Ctx {
            clave,
            peticion: id,
            identidad: conexion.credencial,
            zona: conexion.zona,
            espacio: conexion.espacio,
            delegar: conexion.delegar,
        };
        self.contexto.clear();
        self.motivo_montaje.clear();
        let mut l = Lector::nuevo(&peticion.datos);
        let cabecera = match Peticion::leer(&mut l) {
            Ok(h) => h,
            Err(e) => {
                self.responder_fallo(clave, id, "petición", Fallo::Sistema(e));
                return;
            }
        };
        if matches!(cabecera.operacion, operacion::ESCRIBIR | operacion::ESCRIBIR_MEMORIA) && self.falta_sitio() {
            peticion.manijas = manijas;
            // No cuenta como intento: no es algo que falte traer.
            let que = QueAplazado::Peticion { clave, peticion };
            self.aplazados.push(Aplazado { que, espera: Espera::Sitio, intentos: intentos.max(1) });
            return;
        }
        let hay_lector = self.volumenes.values().any(|v| v.cache.as_ref().is_some_and(|c| c.tiene_lector()));
        let sin_esperar = hay_lector && se_aplaza(intentos);
        let resultado = if sin_esperar && solo_mira(&cabecera) {
            let antes = self.lugar_de_lectura(clave, cabecera.manija).map(|(p, s)| (*p, *s));
            self.esperar_lecturas(false);
            let r = self.ejecutar(&c, &cabecera, &mut l, &mut manijas);
            if es_pendiente(&r) {
                // Lo que alcanzó a leer se vuelve a leer desde el principio.
                if let (Some((p, s)), Some(antes)) = (self.lugar_de_lectura(clave, cabecera.manija), antes) {
                    (*p, *s) = antes;
                }
            }
            r
        } else if sin_esperar {
            self.esperar_lecturas(false);
            let r = self.calentar(&c, &cabecera, &mut l);
            if !es_pendiente(&r) {
                self.esperar_lecturas(true);
                let mut l = Lector::nuevo(&peticion.datos);
                match Peticion::leer(&mut l) {
                    Ok(_) => self.ejecutar(&c, &cabecera, &mut l, &mut manijas),
                    Err(e) => Err(Fallo::Sistema(e)),
                }
            } else {
                Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente).into())
            }
        } else {
            self.ejecutar(&c, &cabecera, &mut l, &mut manijas)
        };
        self.contar_cambio(&c, &cabecera, &resultado);
        if es_pendiente(&resultado) {
            peticion.manijas = manijas;
            self.aplazar(QueAplazado::Peticion { clave, peticion }, intentos);
            self.esperar_lecturas(true);
            return;
        }
        self.esperar_lecturas(true);
        match resultado {
            Ok(salida) if salida.aplazada => {}
            Ok(salida) => self.responder(clave, id, salida),
            Err(f) => self.responder_fallo(clave, id, nombre_de_operacion(cabecera.operacion), f),
        }
        // Las manijas que la operación no usó se cierran al soltarlas.
        drop(manijas);
    }

    /// Deja vieja la versión de lo que la petición pudo cambiar, también si falló a medias.
    /// Va antes de contestar: quien la pidió ya no puede contar algo que otro lea viejo.
    fn contar_cambio(&self, c: &Ctx, p: &Peticion, r: &Result<Salida, Fallo>) {
        let Some((v, _)) = &self.versiones else { return };
        if no_cambia(p) {
            return;
        }
        match p.operacion {
            operacion::ESCRIBIR | operacion::ESCRIBIR_MEMORIA => {
                if let Ok(f) = self.archivo(c, p.manija) {
                    v.cambio_de(u64::from(f.volumen), f.ubicacion.nodo);
                }
            }
            // Con `CREAR`, lo que ya estaba solo se abrió.
            operacion::RESOLVER
                if p.opciones & abrir::TRUNCAR == 0
                    && r.as_ref().is_ok_and(|s| matches!(s.respuesta.cantidad, resolver::LLEGO | resolver::ENLACE)) => {}
            _ => v.cambio_general(),
        }
    }

    /// La versión de un nodo para quien guarde lo que se le contesta; 0 si no se puede
    /// guardar: alguien lo escribe por un mapeo sin decirlo, o lo cambia quien lo tiene lejos.
    pub(crate) fn version_de(&self, vid: IdVolumen, nodo: u64) -> u64 {
        let Some((v, _)) = &self.versiones else { return 0 };
        let por_mapeo = self.mapeo_de_nodo.get(&(vid, nodo)).and_then(|id| self.mapeos.get(id)).is_some_and(|m| m.escribible);
        let propio = self.volumenes.get(&vid).is_some_and(|v| v.cache.is_some());
        if por_mapeo || !propio { 0 } else { v.suya(u64::from(vid), nodo) }
    }

    fn op_versiones(&self) -> Result<Salida, Fallo> {
        let (_, memoria) = self.versiones.as_ref().ok_or(Error::NoSoportado)?;
        let mut s = Salida::vacia();
        s.manijas.push(memoria.manija().duplicar(derechos::TRANSFERIR | derechos::LEER | derechos::MAPEAR)?);
        Ok(s)
    }

    fn ejecutar(
        &mut self,
        c: &Ctx,
        p: &Peticion,
        l: &mut Lector<'_>,
        manijas: &mut Vec<nv::canal::ManijaRecibida>,
    ) -> Result<Salida, Fallo> {
        match p.operacion {
            operacion::ABRIR => self.op_abrir(c, p, l),
            operacion::CERRAR => self.op_cerrar(c, p),
            operacion::LEER => self.op_leer(c, p),
            operacion::ESCRIBIR => self.op_escribir(c, p, l),
            operacion::LEER_MEMORIA => self.op_leer_memoria(c, p, manijas),
            operacion::ESCRIBIR_MEMORIA => self.op_escribir_memoria(c, p, manijas),
            operacion::POSICION => self.op_posicion(c, p),
            operacion::ATRIBUTOS => self.op_atributos(c, p),
            operacion::ATRIBUTOS_RUTA => self.op_atributos_ruta(c, p, l),
            operacion::CAMBIAR => self.op_cambiar(c, p, l),
            operacion::CAMBIAR_RUTA => self.op_cambiar_ruta(c, p, l),
            operacion::LEER_DIRECTORIO => self.op_leer_directorio(c, p),
            operacion::CREAR_DIRECTORIO => self.op_crear_directorio(c, p, l),
            operacion::CREAR_SIMBOLICO => self.op_crear_simbolico(c, p, l),
            operacion::LEER_ENLACE => self.op_leer_enlace(c, p, l),
            operacion::ENLAZAR => self.op_enlazar(c, p, l),
            operacion::RENOMBRAR => self.op_renombrar(c, p, l),
            operacion::BORRAR => self.op_borrar(c, p, l),
            operacion::QUITAR_DIRECTORIO => self.op_quitar_directorio(c, p, l),
            operacion::VACIAR => self.op_vaciar(c, p),
            operacion::MONTAR => self.op_montar(c, p, l, manijas),
            operacion::DESMONTAR => self.op_desmontar(c, p, l),
            operacion::MONTAJES => self.op_montajes(c),
            operacion::INFO_VOLUMEN => self.op_info_volumen(c, p, l),
            operacion::CREAR_CONEXION => self.op_crear_conexion(c, p, l, manijas),
            operacion::CREDENCIAL => self.op_credencial(c),
            operacion::MAPEAR => self.op_mapear(c, p),
            operacion::DESMAPEAR => self.op_desmapear(c, p),
            operacion::ESTADISTICAS => self.op_estadisticas(),
            operacion::ENERGIA => self.op_energia(),
            operacion::CONFIGURAR => self.op_configurar(c, l),
            operacion::ACCESO => self.op_acceso(c, p, l),
            operacion::REVOCAR => self.op_revocar(c, p),
            operacion::RESOLVER => self.op_resolver(c, p, l),
            operacion::CREAR_NODO => self.op_crear_nodo(c, p, l),
            operacion::LEER_EXTENDIDO => self.op_leer_extendido(c, p, l),
            operacion::FIJAR_EXTENDIDO => self.op_fijar_extendido(c, p, l),
            operacion::LISTAR_EXTENDIDOS => self.op_listar_extendidos(c, p, l),
            operacion::BLOQUEAR => self.op_bloquear(c, p, l),
            operacion::CREAR_SIN_NOMBRE => self.op_crear_sin_nombre(c, p, l),
            operacion::UBICAR => self.op_ubicar(c, p, l),
            operacion::CEDER => self.op_ceder(c, p),
            operacion::RECIBIR => self.op_recibir(c, manijas),
            operacion::VERSIONES => self.op_versiones(),
            operacion::BUSCAR_DATOS => self.op_buscar_datos(c, p),
            operacion::CAMBIAR_TRAMO => self.op_cambiar_tramo(c, p),
            operacion::BANDERAS => self.op_banderas(c, p),
            _ => Err(Fallo::Sistema(Error::NoSoportado)),
        }
    }

    fn responder(&mut self, clave: u64, id: u32, salida: Salida) {
        let Some(conexion) = self.conexiones.get(&clave) else { return };
        if id == nv::canal::SIN_RESPUESTA {
            conexion.canal.atendida_sin_respuesta(id);
            return;
        }
        let mut e = Escritor::con_capacidad(crate::protocolo::BYTES_RESPUESTA + salida.cuerpo.len());
        salida.respuesta.escribir(&mut e);
        e.crudo(&salida.cuerpo);
        let bytes = e.en_bytes();
        if bytes.len() + 4 > nv::interfaz::MAX_BYTES_MENSAJE {
            self.responder_fallo(clave, id, "respuesta", Fallo::Sistema(Error::BuferChico));
            return;
        }
        let canal = &self.conexiones[&clave].canal;
        if salida.manijas.is_empty() {
            let _ = canal.responder(id, &bytes);
        } else if let Err(e) = canal.responder_con_manijas(id, &bytes, salida.manijas) {
            // Las manijas vuelven en el error y se cierran al soltarlas.
            eprintln!("archivos: no se pudo responder con manijas: {} ({:?})", e.error.nombre(), e.error);
        }
    }

    fn responder_fallo(&mut self, clave: u64, id: u32, operacion: &str, f: Fallo) {
        let contexto = core::mem::take(&mut self.contexto);
        let motivo = core::mem::take(&mut self.motivo_montaje);
        let detalle_ruta = if contexto.is_empty() { String::new() } else { format!(" «{}»", contexto) };
        let mut r = Respuesta::default();
        let texto = match &f {
            Fallo::Archivos(e) => {
                let (codigo, detalle) = codificar_error(e);
                r.error = codigo;
                r.detalle = detalle;
                if motivo.is_empty() {
                    format!("{}{}: {}", operacion, detalle_ruta, e)
                } else {
                    format!("{}{}: {}; motivo: {}", operacion, detalle_ruta, e, motivo)
                }
            }
            Fallo::Sistema(e) => {
                r.estado = -(*e as i32);
                format!("{}{}: {} ({:?})", operacion, detalle_ruta, e.nombre(), e)
            }
        };
        let mut cuerpo = Escritor::nuevo();
        cuerpo.texto(&texto);
        self.responder(clave, id, Salida { respuesta: r, ..Salida::con_cuerpo(cuerpo.en_bytes()) });
    }

    // ---- Escritura al medio ---------------------------------------------

    /// Lleva al formato todo lo sucio del archivo.
    pub(crate) fn vaciar_nodo_completo(&mut self, vid: IdVolumen, nodo: u64) -> Result<(), ErrorArchivos> {
        self.sincronizar_mapeos_de(vid, nodo);
        let (h, ns) = (self.hora, self.ahora_ns);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        self.paginas.vaciar_nodo(vid, vol.volumen.como_sistema(), nodo, h, ns)
    }

    /// Hasta dónde tiene que llegar la cola del volumen para que lo hecho hasta ahora
    /// esté en el medio.
    pub(crate) fn marca(&self, vid: IdVolumen) -> u64 {
        self.volumenes.get(&vid).and_then(|v| v.cache.as_ref()).map_or(0, |c| c.marca())
    }

    fn llegaron(&self, marcas: &[(IdVolumen, u64)]) -> Result<bool, ErrorBloques> {
        for (vid, marca) in marcas {
            if let Some(c) = self.volumenes.get(vid).and_then(|v| v.cache.as_ref())
                && !c.llego(*marca)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Sigue con los `VACIAR` sin contestar: cuando llega lo que ya había en la cola
    /// el formato asegura el archivo, y cuando llega eso se contesta.
    fn avanzar_asegurados(&mut self) {
        let mut i = 0;
        while i < self.asegurando.len() {
            let r = match self.llegaron(&self.asegurando[i].marcas) {
                Ok(false) => {
                    i += 1;
                    continue;
                }
                Ok(true) => Ok(()),
                Err(e) => Err(ErrorArchivos::Bloques(e)),
            };
            if self.asegurando[i].archivo.is_some() {
                let asegurado = self.asegurar_archivo(i);
                if r.is_ok() && asegurado.is_ok() {
                    continue;
                }
                self.contestar_asegurado(i, r.and(asegurado));
            } else {
                self.contestar_asegurado(i, r);
            }
        }
    }

    /// El formato asegura el archivo de un `VACIAR`, que deja de retenerlo; falta que
    /// llegue al medio.
    fn asegurar_archivo(&mut self, i: usize) -> Result<(), ErrorArchivos> {
        let Some((vid, u)) = self.asegurando[i].archivo.take() else { return Ok(()) };
        self.actualizar_hora();
        let r = match self.volumenes.get_mut(&vid) {
            Some(vol) => vol.volumen.como_sistema().asegurar(u.nodo),
            None => Err(ErrorArchivos::NodoInvalido),
        };
        self.asegurando[i].marcas = alloc::vec![(vid, self.marca(vid))];
        self.cerrar_nodo(u);
        r
    }

    fn contestar_asegurado(&mut self, i: usize, r: Result<(), ErrorArchivos>) {
        let Some(a) = self.asegurando.remove(i) else { return };
        match r {
            Ok(()) => {
                self.est.vaciados_pedidos += 1;
                self.responder(a.conexion, a.peticion, Salida::vacia());
            }
            Err(e) => {
                self.contexto.clear();
                self.motivo_montaje.clear();
                self.responder_fallo(a.conexion, a.peticion, nombre_de_operacion(operacion::VACIAR), e.into());
            }
        }
    }

    /// Los `VACIAR` sin contestar de una conexión que se cierra o se revoca dejan ya
    /// de retener sus archivos.
    pub(crate) fn terminar_asegurados_de(&mut self, conexion: u64) {
        let mut i = 0;
        while i < self.asegurando.len() {
            if self.asegurando[i].conexion == conexion
                && let Err(e) = self.asegurar_archivo(i)
            {
                self.contestar_asegurado(i, Err(e));
            } else {
                i += 1;
            }
        }
    }

    /// Si algún escritor tiene algo.
    fn hay_vuelo(&self) -> bool {
        self.volumenes.values().filter_map(|v| v.cache.as_ref()).any(|c| c.en_vuelo())
    }

    /// Lleva al formato lo sucio de otros archivos del volumen, para que vaya en
    /// la misma transacción que el que se pide asegurar: quien asegura muchos
    /// archivos seguidos paga una y no una por archivo (E-279). Un fallo es de
    /// esos archivos y no de quien pidió: se reintenta y se dice como lo
    /// diferido.
    pub(crate) fn acompanar(&mut self, vid: IdVolumen) {
        let (h, ns) = (self.hora, self.ahora_ns);
        let Some(vol) = self.volumenes.get_mut(&vid) else { return };
        for nodo in self.paginas.sucios_que_caben(vid, PAGINAS_ACOMPANANTES, ns) {
            if let Err(e) = self.paginas.vaciar_nodo(vid, vol.volumen.como_sistema(), nodo, h, ns) {
                self.est.fallos_de_vaciado += 1;
                eprintln!("archivos: no se pudo llevar al medio el nodo {} del volumen {}: {}", nodo, vid, e);
            }
        }
    }

    /// Todo lo sucio del volumen, camino del medio: páginas, formato y bloques. Llega
    /// cuando la cola pase de su `marca`.
    pub(crate) fn llevar_volumen(&mut self, vid: IdVolumen) -> Result<(), ErrorArchivos> {
        let ids: Vec<u64> = self.mapeos.values().filter(|m| m.volumen == vid).map(|m| m.id).collect();
        for id in ids {
            self.sincronizar_mapeo(id);
        }
        let (h, ns) = (self.hora, self.ahora_ns);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        let paginas = self.paginas.vaciar_volumen(vid, fs, h, ns);
        let barrera = fs.vaciar();
        paginas.and(barrera)
    }

    /// Lo mismo con todos los volúmenes. Sigue con los demás si uno falla y devuelve
    /// el primer error.
    pub(crate) fn llevar_todo(&mut self) -> Result<(), ErrorArchivos> {
        self.con_cada_volumen(Self::llevar_volumen)
    }

    /// Todo lo sucio del volumen al medio, esperando a que llegue.
    pub(crate) fn vaciar_volumen_completo(&mut self, vid: IdVolumen) -> Result<(), ErrorArchivos> {
        let llevado = self.llevar_volumen(vid);
        let llego = match self.volumenes.get(&vid).and_then(|v| v.cache.as_ref()) {
            Some(c) => c.esperar().map_err(ErrorArchivos::Bloques),
            None => Ok(()),
        };
        llevado.and(llego)
    }

    pub(crate) fn vaciar_todo(&mut self) -> Result<(), ErrorArchivos> {
        self.con_cada_volumen(Self::vaciar_volumen_completo)
    }

    fn con_cada_volumen(&mut self, f: impl Fn(&mut Self, IdVolumen) -> Result<(), ErrorArchivos>) -> Result<(), ErrorArchivos> {
        let ids: Vec<IdVolumen> = self.volumenes.keys().copied().collect();
        let mut primero = None;
        for v in ids {
            if let Err(e) = f(self, v) {
                eprintln!("archivos: no se pudo llevar todo al medio en el volumen {}: {}", v, e);
                self.est.fallos_de_vaciado += 1;
                primero.get_or_insert(e);
            }
        }
        primero.map_or(Ok(()), Err)
    }

    /// Lo vencido va al medio (aviso del hilo de escritura diferida).
    fn atender_diferido(&mut self) {
        self.compartido.pedido.store(false, Ordering::Release);
        if self.vaciado.is_none() {
            let plazo_ns = (self.config.plazo_ms as i64).saturating_mul(1_000_000);
            self.empezar_vaciado(false, self.ahora_ns.saturating_sub(plazo_ns));
        }
    }

    fn empezar_vaciado(&mut self, por_exceso: bool, limite: i64) {
        self.vaciado = Some(Vaciado { por_exceso, limite, archivo: None, tocados: Vec::new(), bloques: None, hubo: false });
    }

    /// Si hay algo que llevar y un escritor que lo reciba.
    fn toca_vaciar(&self) -> bool {
        (self.vaciado.is_some() || self.falta_sitio()) && !self.hay_carga()
    }

    /// Un escritor ya tiene bastante: se sigue cuando avise.
    fn hay_carga(&self) -> bool {
        self.volumenes.values().filter_map(|v| v.cache.as_ref()).any(|c| c.cargada())
    }

    /// Un tramo del vaciado en curso, si lo hay o si lo sucio pasó de su
    /// máximo. Termina antes si un escritor ya tiene bastante.
    fn avanzar_vaciado(&mut self) {
        if self.vaciado.is_none() && self.falta_sitio() {
            self.empezar_vaciado(true, i64::MAX);
        }
        let Some(mut v) = self.vaciado.take() else { return };
        let empezo = monotonico();
        loop {
            self.ahora_ns = monotonico();
            let terminado = match v.bloques {
                None => {
                    self.paso_de_archivos(&mut v);
                    false
                }
                Some(ref mut cola) => self.paso_de_bloques(cola),
            };
            if terminado {
                break;
            }
            if self.hay_carga() || monotonico().saturating_sub(empezo) >= TRAMO_NS {
                self.vaciado = Some(v);
                return;
            }
        }
        if v.por_exceso {
            self.est.vaciados_por_exceso += 1;
        } else {
            if v.hubo {
                self.est.vaciados_por_plazo += 1;
            }
            self.reintentar_cierres();
        }
    }

    /// Lleva unas páginas de un archivo al formato, o pasa a los bloques si no
    /// quedan archivos que llevar.
    fn paso_de_archivos(&mut self, v: &mut Vaciado) {
        if v.por_exceso && self.paginas.sucias() <= self.paginas.maximo_sucias / 2 {
            return self.pasar_a_bloques(v);
        }
        // Un fallo aquí lo da la barrera, que los vuelve a intentar.
        let cargado = self.volumenes.values().filter_map(|v| v.cache.as_ref()).find(|c| c.con_prisa() > BLOQUES_POR_BARRERA);
        if cargado.is_some_and(|c| match c.tiene_escritor() {
            true => c.enviar_viejos(i64::MAX),
            false => c.escribir_hasta(self.ahora_ns, BLOQUES_POR_PASO, self.ahora_ns + TRAMO_NS).is_ok(),
        }) {
            return;
        }
        let (vid, nodo, quedan) = match v.archivo {
            Some(a) => a,
            None => {
                let Some((vid, nodo)) = self.paginas.primer_sucio(v.limite, self.ahora_ns) else {
                    return self.pasar_a_bloques(v);
                };
                self.sincronizar_mapeos_de(vid, nodo);
                (vid, nodo, self.paginas.de_nodo(vid, nodo).1)
            }
        };
        v.hubo = true;
        if !v.tocados.contains(&vid) {
            v.tocados.push(vid);
        }
        let (h, ns) = (self.hora, self.ahora_ns);
        let resultado = match self.volumenes.get_mut(&vid) {
            Some(vol) => self.paginas.vaciar_parte(vid, vol.volumen.como_sistema(), nodo, h, ns, PAGINAS_POR_PASO),
            // El volumen se desmontó entre dos pasos, y al desmontar se lleva
            // todo.
            None => {
                v.archivo = None;
                self.paginas.olvidar_volumen(vid);
                return;
            }
        };
        v.archivo = match resultado {
            Ok(true) => None,
            Ok(false) if quedan > PAGINAS_POR_PASO => Some((vid, nodo, quedan - PAGINAS_POR_PASO)),
            Ok(false) => {
                self.paginas.renovar_plazo(vid, nodo, ns);
                None
            }
            Err(e) => {
                self.est.fallos_de_vaciado += 1;
                self.fallo_al_vaciar = Some(ns);
                eprintln!("archivos: no se pudo llevar al medio el nodo {} del volumen {}: {}", nodo, vid, e);
                if v.por_exceso {
                    self.pasar_a_bloques(v);
                }
                None
            }
        };
    }

    fn pasar_a_bloques(&mut self, v: &mut Vaciado) {
        let mut cola = VecDeque::new();
        for vid in self.volumenes.keys().copied() {
            if v.tocados.contains(&vid) {
                cola.push_back(BloquesPorLlevar { volumen: vid, limite: self.ahora_ns, barrera: true, escribio: false });
            } else if !v.por_exceso {
                cola.push_back(BloquesPorLlevar { volumen: vid, limite: v.limite, barrera: false, escribio: false });
            }
        }
        v.bloques = Some(cola);
    }

    /// Lleva unos bloques al aparato y, cuando no quedan, pone la barrera.
    /// Devuelve `true` si no queda ningún volumen.
    fn paso_de_bloques(&mut self, cola: &mut VecDeque<BloquesPorLlevar>) -> bool {
        let Some(b) = cola.front_mut() else { return true };
        let Some(vol) = self.volumenes.get_mut(&b.volumen) else {
            cola.pop_front();
            return cola.is_empty();
        };
        if let Some(cache) = vol.cache.as_ref().filter(|c| c.tiene_escritor()) {
            b.escribio |= cache.enviar_viejos(b.limite);
        } else if let Some(cache) = &vol.cache {
            match cache.escribir_hasta(b.limite, BLOQUES_POR_PASO, monotonico() + TRAMO_NS) {
                Ok((n, quedan)) => {
                    b.escribio |= n > 0;
                    if quedan {
                        return false;
                    }
                }
                Err(e) => {
                    eprintln!("archivos: no se pudo escribir bloques viejos de «{}»: {:?}", vol.origen, e);
                }
            }
        }
        if b.barrera {
            if let Err(e) = vol.volumen.como_sistema().vaciar() {
                self.est.fallos_de_vaciado += 1;
                eprintln!("archivos: la barrera del volumen {} tras la escritura diferida falló: {}", b.volumen, e);
            }
        } else if b.escribio {
            if let Some(Err(e)) = vol.cache.as_ref().map(|c| c.vaciar_aparato()) {
                eprintln!("archivos: no se pudo vaciar el aparato de «{}»: {:?}", vol.origen, e);
            }
        }
        cola.pop_front();
        cola.is_empty()
    }

    fn reintentar_cierres(&mut self) {
        let pendientes = core::mem::take(&mut self.cierres_fallidos);
        for (nombre, cache) in pendientes {
            match cache.cerrar() {
                Ok(_) => {}
                Err(e) => {
                    eprintln!("archivos: la caché de bloques de «{}» sigue sin poder cerrarse: {:?}", nombre, e);
                    self.cierres_fallidos.push((nombre, cache));
                }
            }
        }
    }

    /// Lo que se hace tras cada tanda de eventos: contener la caché, avanzar
    /// un tramo del vaciado en curso y decirle al hilo cuándo vence lo
    /// siguiente.
    fn mantenimiento(&mut self) {
        self.paginas.desalojar_exceso();
        if self.toca_vaciar() && !self.es_turno_de_clientes() {
            let empezo = monotonico();
            self.hubo_peticion = false;
            self.avanzar_vaciado();
            let fin = monotonico();
            self.turno_hasta = fin.saturating_add(fin.saturating_sub(empezo));
        }
        let plazo_ns = (self.config.plazo_ms as i64).saturating_mul(1_000_000);
        for c in self.volumenes.values().filter_map(|v| v.cache.as_ref()) {
            c.reintentar(self.ahora_ns);
            c.enviar_sin_prisa(self.ahora_ns, plazo_ns);
        }
        if let Some(t) = self.rearmar_presion {
            if self.ahora_ns >= t {
                self.rearmar_presion = None;
                self.rearmar_grupo();
            }
        }
        self.publicar_vencimiento();
    }

    fn publicar_vencimiento(&mut self) {
        if self.vaciado.is_some() {
            // Ya se está llevando: al terminar se publica lo siguiente.
            self.compartido.vence_ns.store(i64::MAX, Ordering::Release);
            return;
        }
        let plazo_ns = (self.config.plazo_ms as i64).saturating_mul(1_000_000);
        let mut v = self.paginas.proximo_vencimiento(plazo_ns).unwrap_or(i64::MAX);
        for vol in self.volumenes.values() {
            if let Some(c) = &vol.cache {
                if let Some(t) = c.proximo(plazo_ns) {
                    v = v.min(t);
                }
            }
        }
        if !self.cierres_fallidos.is_empty() {
            v = v.min(self.ahora_ns.saturating_add(ESPERA_CIERRE_NS));
        }
        self.compartido.vence_ns.store(v, Ordering::Release);
    }

    // ---- Energía ---------------------------------------------------------

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.est.suspensiones += 1;
            // Todo al medio antes de dormir; la conformidad se da aunque
            // falle (el núcleo no espera para siempre) y el fallo se
            // muestra completo.
            if let Err(e) = self.vaciar_todo() {
                eprintln!("archivos: antes de dormir no todo llegó al medio: {}", e);
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.est.reanudaciones += 1;
            if let Some(o) = &self.energia {
                o.anotar_reanudado(false, false);
            }
        }
    }

    // ---- Presión de memoria ---------------------------------------------

    fn presion_activa(&self) -> bool {
        match &self.grupo {
            Some(g) => g
                .manija()
                .esperar(senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA, Instante::ahora().plazo())
                .is_ok(),
            None => false,
        }
    }

    fn rearmar_grupo(&mut self) {
        if let Some(g) = &self.grupo {
            if let Err(e) = self.puerto.observar(
                g.manija(),
                CLAVE_GRUPO,
                senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA,
                modo_espera::UNA_VEZ,
            ) {
                eprintln!("archivos: no se pudo volver a observar la presión de memoria: {} ({:?})", e.nombre(), e);
            }
        }
    }

    /// Suelta lo limpio menos usado; devuelve cuánto soltó (páginas y bloques).
    fn soltar_limpio(&mut self) -> usize {
        let lote = (self.paginas.cantidad() / 4).max(256);
        let mut total = self.paginas.liberar_limpias(lote);
        for vol in self.volumenes.values() {
            if let Some(c) = &vol.cache {
                total += c.liberar_limpios((c.en_cache() / 4).max(64));
            }
        }
        total
    }

    fn atender_presion(&mut self) {
        self.est.presiones += 1;
        let mut rondas = 0;
        while self.presion_activa() && rondas < 64 {
            rondas += 1;
            if self.soltar_limpio() == 0 {
                break;
            }
        }
        if self.presion_activa() {
            // Lo sucio al medio para poder soltarlo también.
            let _ = self.vaciar_todo();
            let mut rondas = 0;
            while self.presion_activa() && rondas < 64 {
                rondas += 1;
                if self.soltar_limpio() == 0 {
                    break;
                }
            }
        }
        if self.presion_activa() {
            // Sigue y no queda qué soltar: se vuelve a mirar en un rato.
            self.rearmar_presion = Some(self.ahora_ns.saturating_add(ESPERA_PRESION_NS));
        } else {
            self.rearmar_grupo();
        }
    }
}

/// El hilo de escritura diferida (ver el comentario del módulo).
fn hilo_diferido(puerto: Arc<Puerto>, compartido: Arc<Compartido>) -> i64 {
    loop {
        if compartido.parar.load(Ordering::Acquire) {
            return 0;
        }
        let vence = compartido.vence_ns.load(Ordering::Acquire);
        let ahora = monotonico();
        let mut espera: i64 = 100_000_000;
        if vence <= ahora {
            if !compartido.pedido.swap(true, Ordering::AcqRel) {
                if puerto.encolar_usuario(CLAVE_DIFERIDO, [0; 4]).is_err() {
                    compartido.pedido.store(false, Ordering::Release);
                }
            }
            espera = 20_000_000;
        } else if vence != i64::MAX {
            espera = (vence - ahora).clamp(5_000_000, 100_000_000);
        }
        hilo::dormir_ns(espera as u64);
    }
}

impl Drop for Servicio {
    fn drop(&mut self) {
        self.compartido.parar.store(true, Ordering::Release);
    }
}
