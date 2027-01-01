//! El servicio `red`: estado, bucle de eventos, conexiones con sus clientes y
//! las operaciones del protocolo. La pila IPv4 (ARP, IPv4, ICMP, UDP, DHCP,
//! rutas) está en `pila.rs`, la de IPv6 en `pila6.rs` (con `nd6.rs` y
//! `dhcp6_cliente.rs`) y TCP en `tcp_servicio.rs`, que agregan más funciones a
//! `Servicio`.
//!
//! Un solo hilo. Todo lo que pasa llega por un puerto con una clave que dice
//! de dónde viene (ver `BASE_*`): los avisos del controlador de cada Ethernet
//! integrada, la señal de retiro de su aparato, el canal de cada interfaz externa, el
//! canal de cada socket UDP y de cada socket TCP y cada conexión con un
//! cliente. Lo que se envía a una dirección propia (el bucle local) no sale por
//! ningún medio: espera en una cola que el bucle principal procesa. Entre
//! eventos, el servicio duerme hasta el plazo más próximo (ARP, DHCP, pings,
//! temporizadores de TCP, reensamblado, sondeo del enlace).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{Cliente as ClienteAdmin, bytes_de, fijar_texto, leer};
use biblioteca as nv;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::red::{EstadoEnlace, Red};
use controlador::gestor::{Ajustes, Cambio, Clave, Gestor, Nuevo, Politica};
use controlador::remoto::gpio::PorAdministrador;
use controlador::remoto::acpi::{FuenteGpio, SinGpio};
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error, Manija, Puerto, eprintln};

use red::ofrecida::{self, AVISO, EstadoMedio, Extremo};
use red::protocolo::{
    CabeceraDatagrama, CabeceraDatagramaIp, CabeceraTrama, CuerpoCacheDns, CuerpoLigarUdp, EntradaVecino, UDP_REUSAR, envio_udp, estado_vecino_red, CuerpoEnviar, CuerpoFijar, CuerpoOfrecer, CuerpoPing, CuerpoRegistrar,
    DireccionSocket, EntradaDns, EntradaRuta, EventoRed, InfoInterfaz, MAX_ENTRADAS_RESPUESTA, MAX_INTERFACES, Peticion,
    Respuesta, configuracion, error_de_motivo, estado_dhcp, evento, familia, motivo, operacion, tipo_datagrama, tipo_interfaz, tipo_trama,
};
use red::trama::{DirIp, IP_DIFUSION, Ip4, Mac, MensajeDhcp};

use crate::compartir::Compartidos;
use crate::fragmentos::Reensamblador;
use crate::pila6::{EntradaMtu6, Estado6};
use crate::tcp_servicio::{Cubeta, TablaTcp};

/// Claves del puerto: la clase en los bits altos y el id en los bajos.
pub const BASE_CONEXION: u64 = 0;
pub const BASE_EXTERNA: u64 = 3 << 16;
pub const BASE_SOCKET: u64 = 4 << 16;
/// El evento de energía (un solo oyente por servicio).
pub const BASE_ENERGIA: u64 = 5 << 16;
/// El canal de datos de un socket TCP (el id va en los bits bajos).
pub const BASE_TCP: u64 = 6 << 16;
/// Aviso de que el canal de un socket TCP volvió a tener lugar para escribir.
pub const BASE_TCP_ESCRIBIBLE: u64 = 7 << 16;
/// El canal de un puerto TCP que escucha.
pub const BASE_ESCUCHA: u64 = 8 << 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 9 << 16;
/// El par de eventos de una interfaz que ofrece otro servicio.
const BASE_OFRECIDA: u64 = 10 << 16;
/// Las del gestor de las Ethernet integradas y sus controladores, por encima de
/// todas las demás.
const BASE_GESTOR: u64 = 1 << 40;
/// Una Ethernet que se retira se vuelve a pedir cada 2 s, 30 veces.
const REINTENTOS: Politica = Politica { primera_ms: 2_000, maxima_ms: 2_000, intentos: 30, desde_el_inicio: false };
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "red";

pub const SEGUNDO: i64 = 1_000_000_000;
/// Cada cuánto se lee el estado del enlace de las Ethernet integradas aunque
/// no haya llegado ninguna interrupción.
pub const PERIODO_SONDEO: i64 = SEGUNDO;
/// Sockets y pings pendientes como mucho.
pub const MAX_SOCKETS: usize = 1024;
pub const MAX_PINGS: usize = 256;
/// Tramas que se leen de una interfaz externa sin volver al puerto: con una
/// descarga continua el canal no se vacía y los demás clientes esperarían.
const TRAMAS_POR_TANDA: usize = 64;
/// Líneas del diario de una interfaz como mucho.
const MAX_DIARIO: usize = 64;
/// Lo más largo que puede ser el texto de `DETALLE` (cabe en la respuesta).
const MAX_DETALLE: usize = 14_000;

/// Los módulos de controlador cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();

/// El medio por el que una interfaz envía y recibe tramas.
pub enum Medio {
    /// El bucle local: lo enviado va a la cola `Servicio::bucle`.
    Bucle,
    /// Una Ethernet de la máquina, con su módulo de controlador.
    Integrada(Cargado<Red>),
    /// Otro programa maneja el medio y habla por este canal de tramas.
    Externa(Canal),
    /// Otro servicio maneja el medio y pasa las tramas por anillos compartidos.
    Ofrecida(Extremo),
    /// La Ethernet integrada que no está (está arrancando, no arrancó o se retiró).
    Ausente,
}

/// El MTU que se sabe de un camino.
pub struct EntradaMtu {
    pub destino: Ip4,
    pub mtu: u16,
    pub expira: i64,
}

/// Una entrada de la caché ARP.
pub struct EntradaArp {
    pub ip: Ip4,
    pub mac: Mac,
    pub expira: i64,
}

/// Quién espera que salga un paquete (para decirle si no se pudo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    Ninguno,
    /// Un ping (su identificador interno).
    Ping(u32),
    /// Un socket UDP (su id).
    Udp(u32),
    /// Una conexión TCP (su id).
    Tcp(u32),
}

/// Paquetes IPv4 que esperan la respuesta ARP de un salto.
pub struct EsperaArp {
    pub salto: Ip4,
    pub paquetes: Vec<(Vec<u8>, Origen)>,
    pub intentos: u8,
    pub proximo: i64,
}

/// La dirección y lo que viene con ella.
#[derive(Clone, Debug)]
pub struct ConfigIp {
    pub direccion: Ip4,
    pub mascara: Ip4,
    /// `[0; 4]` si no hay.
    pub puerta: Ip4,
    pub dns: Vec<Ip4>,
    /// Lista de búsqueda de dominios que dio el servidor (opciones 119 y 15).
    pub dominios: Vec<String>,
    /// Servidores NTP que dio el servidor (opción 42).
    pub ntp: Vec<Ip4>,
    /// Servidor DHCP que la dio.
    pub servidor: Ip4,
    /// Instante en que vence el arrendamiento (0 = no vence).
    pub hasta: i64,
}

/// Estado del cliente DHCP de una interfaz.
pub struct Dhcp {
    /// `estado_dhcp::*`.
    pub estado: u8,
    pub xid: u32,
    pub oferta: Option<MensajeDhcp>,
    /// Cuándo hay que hacer algo (0 = nunca).
    pub proximo: i64,
    pub intentos: u32,
    /// Cuándo empezó la gestión actual.
    pub inicio: i64,
    /// Instantes T1 y T2 del arrendamiento vigente.
    pub t1: i64,
    pub t2: i64,
}

impl Dhcp {
    pub fn nuevo(estado: u8) -> Dhcp {
        Dhcp { estado, xid: 0, oferta: None, proximo: 0, intentos: 0, inicio: 0, t1: 0, t2: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Estadisticas {
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub errores_tx: u32,
    pub descartadas: u32,
    pub sin_socket: u32,
    pub datagramas_perdidos: u32,
}

/// Una interfaz de red.
pub struct Interfaz {
    pub id: u32,
    pub nombre: String,
    pub tipo: u32,
    pub mac: Mac,
    pub mtu: u16,
    pub medio: Medio,
    pub enlace: EstadoEnlace,
    pub cambios_enlace: u32,
    /// `configuracion::*`.
    pub configuracion: u8,
    pub config: Option<ConfigIp>,
    pub dhcp: Dhcp,
    pub arp: Vec<EntradaArp>,
    pub espera_arp: Vec<EsperaArp>,
    pub est: Estadisticas,
    pub controlador: String,
    pub chip: String,
    pub diario: Vec<String>,
    /// Todo lo de IPv6 de la interfaz (direcciones, vecinos, routers, DHCPv6, MLD).
    pub v6: Estado6,
    /// Con qué la conoce el gestor (de las integradas; 0 en las demás).
    gestion: u32,
    /// La métrica pedida con `METRICA`; sin ella, la de su tipo.
    pub metrica: Option<u32>,
    /// Los servidores DNS pedidos con `FIJAR_DNS`; vacío: los de la red.
    pub dns_propios: Vec<Ip4>,
    /// La conexión que la ofreció (0 si no es ofrecida).
    pub ofrecida_por: u64,
}

impl Interfaz {
    /// La métrica de sus rutas: a igual prefijo gana la menor.
    pub fn metrica(&self) -> u32 {
        self.metrica.unwrap_or(match self.tipo {
            tipo_interfaz::BUCLE => 0,
            tipo_interfaz::INTEGRADA => 100,
            _ => 200,
        })
    }

    pub fn anotar(&mut self, linea: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(0);
        }
        self.diario.push(linea);
    }
}

/// Un socket UDP abierto.
pub struct SocketUdp {
    pub id: u32,
    pub canal: Canal,
    pub puerto: u16,
    /// 0 = cualquiera.
    pub interfaz: u32,
    /// Conexión que lo abrió.
    pub conexion: u64,
    /// `familia::IPV4`, `familia::IPV6` o 0 (las dos).
    pub familia: u16,
    /// El canal habla con `CabeceraDatagramaIp` (abierto con `ABRIR_UDP_IP`).
    pub ampliado: bool,
    /// A dónde envió hace poco (para creerle a un ICMP de error solo si cita algo de esto).
    pub ultimos: Vec<(DirIp, u16)>,
    /// La dirección propia a la que está ligado (`None` = cualquiera).
    pub direccion: Option<DirIp>,
    /// Comparte el puerto con otros que también lo pidieron.
    pub reusar: bool,
    /// Grupos de multidifusión a los que entró, con la interfaz.
    pub grupos: Vec<(DirIp, u32)>,
}

/// Un ping esperando su eco.
pub struct PingPendiente {
    pub id: u32,
    pub conexion: u64,
    pub peticion: u32,
    pub destino: DirIp,
    pub identificador: u16,
    pub secuencia: u16,
    pub enviado: i64,
    pub limite: i64,
    /// Se pidió con `PING_IP`: la respuesta trae de quién vino.
    pub ampliado: bool,
}

/// Una entrada de la caché de DNS compartida entre los procesos.
pub struct EntradaCacheDns {
    pub nombre: String,
    pub tipo: u32,
    pub valor: Vec<u8>,
    pub expira: i64,
}

/// Grupos de multidifusión por socket como mucho.
const MAX_GRUPOS_SOCKET: usize = 32;

/// Entradas de la caché de DNS, bytes de un valor y vida más larga que se acepta.
pub const MAX_CACHE_DNS: usize = 512;
pub const MAX_VALOR_CACHE_DNS: usize = 2048;
pub const MAX_VIDA_CACHE_DNS_S: u32 = 86_400;

pub struct Conexion {
    pub clave: u64,
    pub canal: Canal,
    /// 0, o con lo que se le quita a quien la recibió (`REVOCAR`).
    pub marca: u32,
    /// La de quien arrancó el servicio o una que él conectó.
    pub principal: bool,
    /// La clave de la conexión que pidió esta.
    pub madre: u64,
}

/// Por qué falla una operación.
pub enum Fallo {
    Sistema(Error),
    Motivo(u32),
}

impl From<Error> for Fallo {
    fn from(e: Error) -> Fallo {
        Fallo::Sistema(e)
    }
}

/// Lo que devuelve una operación que sale bien.
#[derive(Default)]
pub struct Salida {
    pub respuesta: Respuesta,
    pub cuerpo: Vec<u8>,
    pub manijas: Vec<Manija>,
}

/// `None` = la respuesta sale después (un ping).
pub type Resultado = Result<Option<Salida>, Fallo>;

pub use controlador::gestor::VecinoPropio;

pub struct Servicio {
    pub puerto: Puerto,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None` si
    /// el proceso no recibió el recurso de energía.
    pub energia: Option<Oyente>,
    /// De los aparatos del administrador a las Ethernet integradas.
    pub gestor: Gestor<Red>,
    pub interfaces: Vec<Interfaz>,
    pub conexiones: Vec<Conexion>,
    pub suscriptores: Vec<nv::canal::Buzon>,
    pub sockets: Vec<SocketUdp>,
    pub pings: Vec<PingPendiente>,
    pub siguiente_interfaz: u32,
    pub siguiente_socket: u32,
    pub siguiente_conexion: u64,
    pub siguiente_ping: u32,
    pub id_ip: u16,
    pub azar: u64,
    /// Paquetes IPv4 enviados a una dirección propia, esperando a volver a la pila.
    pub bucle: VecDeque<Vec<u8>>,
    pub bucle_bytes: usize,
    /// Fragmentos de datagramas que se están armando.
    pub reensamblador: Reensamblador,
    /// Lo que se sabe del MTU de los caminos (ICMP «fragmentación necesaria»).
    pub mtu_caminos: Vec<EntradaMtu>,
    /// Lo mismo para IPv6 («paquete demasiado grande»).
    pub mtu_caminos6: Vec<EntradaMtu6>,
    /// Límite de los errores ICMPv6 y de los ICMP «puerto inalcanzable» que se mandan.
    pub limite_icmp6: Cubeta,
    pub limite_icmp4: Cubeta,
    /// Secreto de los identificadores opacos de IPv6 (RFC 7217); dura lo que el arranque.
    pub secreto6: [u8; 16],
    /// `true` si el secreto se lo entregó quien arrancó el servicio (y no lo generó este).
    pub secreto6_entregado: bool,
    /// La clave de la conexión con la que arrancó el servicio: la única que puede encender el
    /// reenvío y tocar el secreto.
    pub clave_inicial: u64,
    /// Reenvío de paquetes entre interfaces (apagado por omisión).
    pub reenvio4: bool,
    pub reenvio6: bool,
    pub reenviados4: u64,
    pub reenviados6: u64,
    pub descartados4: u64,
    pub descartados6: u64,
    /// Límite de saltos pedido por el datagrama que se está enviando (0 = el de siempre).
    pub limite_salida: u8,
    /// El datagrama que se envía no vuelve a los sockets de esta máquina.
    pub sin_bucle_multi: bool,
    /// La caché de DNS que comparten los clientes.
    pub cache_dns: Vec<EntradaCacheDns>,
    /// Todo lo de TCP: conexiones, puertos que escuchan, secretos y límites.
    pub tcp: TablaTcp,
    pub proximo_sondeo: i64,
    /// Las interfaces compartidas, sus arrendamientos y la traducción de direcciones.
    pub compartidos: Compartidos,
    /// Lo que pasó al buscar las Ethernet integradas.
    pub diario: Vec<String>,
    /// El canal con el hilo que guarda lo que un controlador recuerda de su
    /// aparato (`recuerdos.rs`).
    pub almacen: Option<Canal>,
}

pub(crate) fn cuerpo_de<T: administrador::Plano>(p: &PeticionCanal) -> Result<T, Fallo> {
    let desde = size_of::<Peticion>();
    if p.datos.len() < desde {
        return Err(Fallo::Sistema(Error::FormatoInvalido));
    }
    leer::<T>(&p.datos[desde..]).map_err(Fallo::Sistema)
}

pub(crate) fn canal_recibido(manijas: Vec<ManijaRecibida>) -> Result<Canal, Fallo> {
    let recibida = manijas.into_iter().next().ok_or(Fallo::Sistema(Error::ArgumentoInvalido))?;
    if recibida.tipo != Some(TipoObjeto::Canal) {
        return Err(Fallo::Sistema(Error::TipoIncorrecto));
    }
    Ok(Canal::desde_manija(recibida.manija))
}

/// Una máscara válida: unos seguidos de ceros.
pub fn mascara_valida(m: &Ip4) -> bool {
    let v = u32::from_be_bytes(*m);
    v.leading_ones() + v.trailing_zeros() == 32 || v == 0
}

impl Servicio {
    pub fn nuevo(
        canal: Canal,
        canal_administrador: Option<Canal>,
        catalogo: Option<Arc<Catalogo>>,
        vecino_propio: Option<VecinoPropio>,
        conexiones_propias: Vec<Canal>,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let ahora = monotonico();
        let energia = Self::oyente_de_energia(&puerto);
        let administrador = canal_administrador.map(ClienteAdmin::nuevo);
        // Las líneas GPIO que use una Ethernet son de quien maneja los pines.
        let gpio: Arc<dyn FuenteGpio> = match administrador.as_ref().map(ClienteAdmin::conectar) {
            Some(Ok(a)) => Arc::new(PorAdministrador::nuevo(a)),
            _ => Arc::new(SinGpio),
        };
        let ajustes = Ajustes { servicio: "red", que: "Ethernet", base: BASE_GESTOR, politica: REINTENTOS, gpio, vecino_propio, entregar: None };
        let gestor = Gestor::nuevo(ajustes, &puerto, administrador, catalogo, &MODULOS).map_err(|e| ("ManijaDuplicar del puerto", e))?;
        let mut s = Servicio {
            puerto,
            energia,
            gestor,
            interfaces: Vec::new(),
            conexiones: Vec::new(),
            suscriptores: Vec::new(),
            sockets: Vec::new(),
            pings: Vec::new(),
            siguiente_interfaz: 1,
            siguiente_socket: 1,
            siguiente_conexion: 1,
            siguiente_ping: 1,
            id_ip: (ahora as u16) ^ 0x4e56,
            azar: (ahora as u64) | 1,
            bucle: VecDeque::new(),
            bucle_bytes: 0,
            reensamblador: Reensamblador::nuevo(),
            mtu_caminos: Vec::new(),
            mtu_caminos6: Vec::new(),
            limite_icmp6: Servicio::limitador_icmp6(),
            limite_icmp4: Cubeta::nueva(100, 50),
            secreto6: [0; 16],
            secreto6_entregado: false,
            clave_inicial: 0,
            reenvio4: false,
            reenvio6: false,
            reenviados4: 0,
            reenviados6: 0,
            descartados4: 0,
            descartados6: 0,
            limite_salida: 0,
            sin_bucle_multi: false,
            cache_dns: Vec::new(),
            tcp: TablaTcp::nueva(ahora),
            proximo_sondeo: ahora + PERIODO_SONDEO,
            compartidos: Compartidos::default(),
            diario: Vec::new(),
            almacen: None,
        };
        s.secreto6 = s.tcp.azar.clave();
        s.agregar_conexion(canal, 0).map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        s.clave_inicial = s.conexiones[0].clave;
        s.conexiones[0].principal = true;
        // Las conexiones que el anfitrión le da de otros manejadores de su
        // proceso (por ejemplo `usb`) son clientes como cualquier otro.
        for propia in conexiones_propias {
            s.agregar_conexion(propia, 0).map_err(|e| ("ObjetoEsperarAsincrono (conexión del anfitrión)", e))?;
        }
        // Una Ethernet que no arranca queda en la lista, sin enlace, con el
        // motivo en su diario.
        let cambios = s.gestor.descubrir();
        s.aplicar(cambios);
        // El bucle va después de las Ethernet para que sus ids no se muevan.
        s.crear_bucle();
        Ok(s)
    }

    pub fn anotar(&mut self, linea: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(0);
        }
        self.diario.push(linea);
    }

    /// Un número pseudoaleatorio (xorshift64*): sirve para identificadores de
    /// transacción y puertos, nunca para secretos.
    pub fn numero_azar(&mut self) -> u64 {
        let mut x = self.azar;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.azar = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn indice_de(&self, id: u32) -> Option<usize> {
        self.interfaces.iter().position(|i| i.id == id)
    }

    fn agregar_conexion(&mut self, canal: Canal, marca: u32) -> Result<(), Error> {
        let clave = BASE_CONEXION + self.siguiente_conexion;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_conexion += 1;
        self.conexiones.push(Conexion { clave, canal, marca, principal: false, madre: 0 });
        Ok(())
    }

    // --- Ethernet integradas ----------------------------------------------------------------------

    fn nueva_interfaz(&mut self, nombre: String, tipo: u32, mac: Mac, mtu: u16, medio: Medio) -> usize {
        let id = self.siguiente_interfaz;
        self.siguiente_interfaz += 1;
        let (controlador, chip) = match tipo {
            tipo_interfaz::INTEGRADA => ("sin controlador", String::from("Ethernet")),
            tipo_interfaz::BUCLE => ("bucle", String::from("bucle local")),
            _ => ("externa", String::from("interfaz externa")),
        };
        self.interfaces.push(Interfaz {
            id,
            nombre,
            tipo,
            mac,
            mtu,
            medio,
            enlace: EstadoEnlace::default(),
            cambios_enlace: 0,
            configuracion: configuracion::NINGUNA,
            config: None,
            dhcp: Dhcp::nuevo(estado_dhcp::SIN_ENLACE),
            arp: Vec::new(),
            espera_arp: Vec::new(),
            est: Estadisticas::default(),
            controlador: String::from(controlador),
            chip,
            diario: Vec::new(),
            v6: Estado6::nuevo(self.secreto6),
            gestion: 0,
            metrica: None,
            dns_propios: Vec::new(),
            ofrecida_por: 0,
        });
        self.interfaces.len() - 1
    }

    /// La interfaz `lo`: 127.0.0.1/8, siempre con enlace, MTU 16384.
    fn crear_bucle(&mut self) {
        let idx = self.nueva_interfaz(String::from("lo"), tipo_interfaz::BUCLE, [0; 6], 16384, Medio::Bucle);
        let i = &mut self.interfaces[idx];
        i.enlace = EstadoEnlace { arriba: true, velocidad: 0, duplex: 2 };
        i.configuracion = configuracion::FIJA;
        i.config = Some(ConfigIp { direccion: [127, 0, 0, 1], mascara: [255, 0, 0, 0], puerta: [0; 4], dns: Vec::new(), dominios: Vec::new(), ntp: Vec::new(), servidor: [0; 4], hasta: 0 });
        i.dhcp = Dhcp::nuevo(estado_dhcp::NINGUNO);
        i.anotar(String::from("bucle local: 127.0.0.0/8; lo enviado a una dirección propia vuelve a la pila sin pasar por ningún aparato"));
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía, o sin poder observarlo, el servicio corre igual y lo
    /// dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), BASE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!("red: no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                eprintln!("red: el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar la Ethernet tras dormir o hibernar");
                None
            }
            Err(e) => {
                eprintln!("red: no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                None
            }
        }
    }

    /// Lo que pasó con los aparatos de las Ethernet integradas.
    pub fn aplicar(&mut self, cambios: Vec<Cambio<Red>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => self.agregar_integrada(&n),
                Cambio::Arrancado { id, controlador, notas } => {
                    if let Some(idx) = self.integrada(id) {
                        self.poner_integrada(idx, controlador, notas);
                    }
                }
                Cambio::Soltar { id } => {
                    if let Some(idx) = self.integrada(id) {
                        self.retirar_integrada(idx);
                    }
                }
                Cambio::Quitado { id } => {
                    if let Some(idx) = self.integrada(id) {
                        self.quitar_interfaz(idx);
                    }
                }
                Cambio::Nota { id, texto, .. } => match id.and_then(|id| self.integrada(id)) {
                    Some(idx) => self.interfaces[idx].anotar(texto),
                    None => self.anotar(texto),
                },
            }
        }
    }

    /// La interfaz del aparato que el gestor llama `gestion`.
    fn integrada(&self, gestion: u32) -> Option<usize> {
        self.interfaces.iter().position(|i| i.gestion == gestion && i.tipo == tipo_interfaz::INTEGRADA)
    }

    fn agregar_integrada(&mut self, n: &Nuevo) {
        let e = &n.entrada;
        if self.interfaces.len() >= MAX_INTERFACES {
            self.anotar(format!("«{}» queda sin interfaz: ya hay {}", e.nombre(), MAX_INTERFACES));
            self.gestor.descartar(n.id);
            return;
        }
        // El primer número libre: una que se quitó deja el suyo.
        let nombre = (0u32..)
            .map(|k| format!("ethernet{}", k))
            .find(|nombre| !self.interfaces.iter().any(|i| i.nombre == *nombre))
            .unwrap_or_default();
        let idx = self.nueva_interfaz(nombre.clone(), tipo_interfaz::INTEGRADA, [0; 6], 1500, Medio::Ausente);
        let modulo = &n.candidato.modulo;
        let i = &mut self.interfaces[idx];
        i.gestion = n.id;
        // El nombre del módulo sin lo que tienen todos los de la familia.
        i.controlador = String::from(modulo.strip_prefix("ctl-red-").unwrap_or(modulo));
        i.anotar(format!(
            "aparato «{}» ({}), {}, grupo de aislamiento {}; módulo «{}»",
            e.nombre(),
            e.ruta(),
            n.identidad.describir(),
            e.grupo,
            modulo
        ));
        let id = i.id;
        let cambios = self.gestor.adoptar(n, &nombre);
        self.aplicar(cambios);
        self.emitir(evento::INTERFAZ_NUEVA, id, u64::from(tipo_interfaz::INTEGRADA));
    }

    /// Un controlador que ya arrancó empieza a manejar su interfaz.
    fn poner_integrada(&mut self, idx: usize, c: Cargado<Red>, notas: Vec<String>) {
        let enlace = c.enlace();
        let i = &mut self.interfaces[idx];
        if !notas.is_empty() {
            i.anotar(format!("arrancó mientras el sistema dormía: {}", notas.join("; ")));
        }
        i.mac = c.mac();
        i.chip = c.chip();
        for linea in c.diario() {
            i.anotar(linea);
        }
        i.medio = Medio::Integrada(c);
        i.anotar(format!("manejador arrancado: MAC {}", red::cliente::texto_mac(&i.mac)));
        self.dar_recuerdo(idx);
        self.cambio_enlace(idx, enlace);
    }

    /// El aparato dejó de responder: se suelta el manejador y se reintenta.
    pub fn retirar_integrada(&mut self, idx: usize) {
        // Soltar el manejador detiene el chip y devuelve el aparato.
        self.interfaces[idx].medio = Medio::Ausente;
        let nota = self.gestor.soltado(self.interfaces[idx].gestion);
        self.aplicar(nota.into_iter().collect());
        self.cambio_enlace(idx, EstadoEnlace::default());
    }

    // --- Bucle ---------------------------------------------------------------------------------

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    pub fn atender(&mut self) -> i64 {
        loop {
            let plazo = self.proximo_plazo();
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut());
            let paquetes = match self.puerto.esperar_varios(64, plazo) {
                Ok(p) => p,
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("red: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                match self.gestor.clave(p.clave) {
                    Clave::Aviso { id, numero } => {
                        if let Some(idx) = self.integrada(id) {
                            self.atender_controlador(idx, numero, &p);
                        }
                    }
                    Clave::Propia => {
                        let cambios = self.gestor.atender(p.clave);
                        self.aplicar(cambios);
                    }
                    Clave::Ajena => self.atender_clave(p.clave),
                }
            }
            self.tareas_de_tiempo();
            if nv::medir::toca_contar() {
                nv::medir::contadores("tcp", &self.tcp.est);
                for i in &self.interfaces {
                    nv::medir::contadores(&i.nombre, &i.est);
                }
            }
        }
    }

    fn atender_clave(&mut self, clave: u64) {
        let id = (clave & 0xffff) as u32;
        match clave >> 16 {
            0 => self.atender_conexion(clave),
            3 => self.atender_externa(id),
            4 => self.atender_socket(id),
            5 => self.atender_energia(),
            6 => self.leer_tcp_canal(id),
            7 => self.tcp_escribible(id),
            8 => self.atender_escucha(id),
            10 => self.atender_ofrecida(id),
            11 => self.atender_recuerdos(),
            _ => {}
        }
    }

    // --- Energía --------------------------------------------------------------------------

    /// Lo que llegó de los eventos de energía: `SUSPENDIENDO` (dejar quietas las
    /// Ethernet integradas y dar la conformidad) y `REANUDADO` (comprobar que
    /// conservan lo que se les programó y, si no, volver a tomarlas).
    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.preparar_suspension();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.reanudar();
        }
    }

    /// El sistema va a dormir: cada Ethernet integrada queda quieta (sin
    /// avisos, sin DMA). Las interfaces externas no tienen aparato propio: su
    /// medio es de quien las entregó.
    fn preparar_suspension(&mut self) {
        self.gestor.dormir();
        for idx in 0..self.interfaces.len() {
            let notas = match &mut self.interfaces[idx].medio {
                Medio::Integrada(r) => r.suspender(),
                _ => continue,
            };
            self.interfaces[idx].anotar(format!("antes de dormir: {}", notas.join("; ")));
        }
        self.gestor.dormidos();
    }

    /// Despertó (de S3 o de S4), o se canceló una suspensión o una hibernación.
    /// Cada Ethernet integrada comprueba que conserva lo que se le programó y,
    /// si no, se vuelve a tomar; el enlace se vuelve a leer y la pila se entera.
    /// Si no se puede, se muestra completo, se suelta el manejador y se vuelve a
    /// pedir el aparato al administrador cada 2 s (`retirar_integrada`).
    fn reanudar(&mut self) {
        self.gestor.despertar();
        let mut retomadas = 0u32;
        let mut fallidas = 0u32;
        for idx in 0..self.interfaces.len() {
            let id = self.interfaces[idx].id;
            let resultado = match &mut self.interfaces[idx].medio {
                Medio::Integrada(r) => r.reanudar(),
                _ => continue,
            };
            let nombre = self.interfaces[idx].nombre.clone();
            match resultado {
                Ok(r) => {
                    self.interfaces[idx].anotar(format!(
                        "reanudado: {}{}",
                        if r.retomado { "volvió a tomar la Ethernet; " } else { "" },
                        r.notas.join("; ")
                    ));
                    if r.retomado {
                        retomadas += 1;
                        eprintln!(
                            "red: {}: reanudó y volvió a tomar la Ethernet ({} envíos perdidos): {}",
                            nombre,
                            r.perdidas,
                            r.notas.join("; ")
                        );
                        // La pila se entera de que el enlace cayó: descarta su
                        // dirección y vecinos, y los vuelve a pedir al volver.
                        self.cambio_enlace(idx, EstadoEnlace::default());
                    }
                    // Lo que ya llegó, y el enlace como está ahora.
                    self.atender_controlador(idx, 0, &Paquete::default());
                    if let Some(idx) = self.indice_de(id) {
                        let cambio = match &mut self.interfaces[idx].medio {
                            Medio::Integrada(r) => r.revisar_enlace(),
                            _ => None,
                        };
                        let hubo_cambio = cambio.is_some();
                        if let Some(e) = cambio {
                            self.cambio_enlace(idx, e);
                        }
                        // Si el enlace no cayó mientras dormía, la red pudo haber cambiado
                        // igual: IPv6 pide anuncios de router otra vez y confirma lo que tenía.
                        // (Si cayó, `cambio_enlace` ya rehízo la configuración al volver.)
                        if !r.retomado && !hubo_cambio {
                            self.v6_revalidar(idx);
                        }
                    }
                }
                Err(texto) => {
                    fallidas += 1;
                    eprintln!("red: {}: no se pudo reanudar la Ethernet:\n{}", nombre, texto);
                    self.interfaces[idx].anotar(format!("al reanudar falló:\n{}", texto));
                    // Se suelta el manejador y se vuelve a pedir el aparato.
                    self.retirar_integrada(idx);
                }
            }
        }
        if let Some(o) = &self.energia {
            for _ in 0..retomadas {
                o.anotar_reanudado(true, false);
            }
            for _ in 0..fallidas {
                o.anotar_reanudado(false, true);
            }
            if retomadas == 0 && fallidas == 0 {
                o.anotar_reanudado(false, false);
            }
        }
    }

    /// Llegó el aviso `numero` del controlador de una interfaz.
    fn atender_controlador(&mut self, idx: usize, numero: u32, paquete: &Paquete) {
        let novedades = match &mut self.interfaces[idx].medio {
            Medio::Integrada(r) => r.atender(numero, paquete),
            _ => return,
        };
        self.tcp_juntar();
        for t in novedades.tramas {
            self.recibir_trama(idx, &t.datos);
        }
        self.tcp_entregar_juntado();
        if let Some(e) = novedades.enlace {
            self.cambio_enlace(idx, e);
        }
        self.revisar_ausencia(idx);
    }

    /// Si el manejador vio que el chip salió del bus, se retira.
    pub fn revisar_ausencia(&mut self, idx: usize) {
        let ausente = match &self.interfaces[idx].medio {
            Medio::Integrada(r) => r.ausente(),
            _ => false,
        };
        if ausente {
            self.retirar_integrada(idx);
        }
    }

    fn atender_externa(&mut self, id: u32) {
        self.tcp_juntar();
        self.leer_externa(id);
        self.tcp_entregar_juntado();
    }

    /// Lo que haya en el canal de una interfaz externa, hasta `TRAMAS_POR_TANDA`:
    /// si queda más, el puerto vuelve a avisar (espera por nivel) después de
    /// atender a los demás.
    fn leer_externa(&mut self, id: u32) {
        let Some(mut idx) = self.indice_de(id) else { return };
        for _ in 0..TRAMAS_POR_TANDA {
            let mensaje = match &self.interfaces[idx].medio {
                Medio::Externa(c) => c.leer(),
                _ => return,
            };
            match mensaje {
                Ok(m) => {
                    let Ok(cab) = leer::<CabeceraTrama>(&m.datos) else {
                        self.interfaces[idx].est.descartadas += 1;
                        continue;
                    };
                    match cab.tipo {
                        tipo_trama::TRAMA => self.recibir_trama(idx, &m.datos[size_of::<CabeceraTrama>()..]),
                        tipo_trama::ENLACE => {
                            let arriba = cab.valor & 1 != 0;
                            let nuevo = EstadoEnlace {
                                arriba,
                                velocidad: if arriba { cab.valor >> 16 } else { 0 },
                                duplex: if arriba { ((cab.valor >> 8) & 3) as u8 } else { 0 },
                            };
                            if nuevo != self.interfaces[idx].enlace {
                                self.cambio_enlace(idx, nuevo);
                            }
                        }
                        _ => self.interfaces[idx].est.descartadas += 1,
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(Error::ParCerrado) => {
                    self.quitar_externa(id);
                    return;
                }
                Err(e) => {
                    eprintln!("red: no se pudo leer el canal de la interfaz {}: {} ({:?})", id, e.nombre(), e);
                    return;
                }
            }
            match self.indice_de(id) {
                Some(i) => idx = i,
                None => return,
            }
        }
    }

    /// El proveedor cerró su extremo: la interfaz se quita.
    fn quitar_externa(&mut self, id: u32) {
        let Some(idx) = self.indice_de(id) else { return };
        let _ = self.puerto.cancelar_espera(BASE_EXTERNA + u64::from(id));
        self.quitar_interfaz(idx);
    }

    fn quitar_interfaz(&mut self, idx: usize) {
        self.compartidos.quitar(self.interfaces[idx].id);
        let id = self.interfaces[idx].id;
        // Cae su enlace primero, para que se vayan su dirección y sus esperas.
        self.cambio_enlace(idx, EstadoEnlace::default());
        if let Some(idx) = self.indice_de(id) {
            self.interfaces.remove(idx);
        }
        for s in self.sockets.iter_mut() {
            if s.interfaz == id {
                s.interfaz = 0;
            }
        }
        self.emitir(evento::INTERFAZ_QUITADA, id, 0);
    }

    fn atender_ofrecida(&mut self, id: u32) {
        self.tcp_juntar();
        self.leer_ofrecida(id);
        self.tcp_entregar_juntado();
    }

    /// Lo que haya en el anillo de una interfaz ofrecida, hasta `TRAMAS_POR_TANDA`, y
    /// su estado si cambió.
    fn leer_ofrecida(&mut self, id: u32) {
        let mut quedan = TRAMAS_POR_TANDA;
        let mut avisado = false;
        loop {
            let Some(idx) = self.indice_de(id) else { return };
            let Medio::Ofrecida(e) = &mut self.interfaces[idx].medio else { return };
            if !avisado {
                e.despertar();
                avisado = true;
            }
            if quedan == 0 {
                e.seguir();
                return;
            }
            if let Some(nuevo) = e.estado() {
                quedan -= 1;
                self.cambio_ofrecida(idx, nuevo);
                continue;
            }
            match e.sacar() {
                Ok(Some(t)) => {
                    quedan -= 1;
                    if t.len() >= 14 {
                        self.recibir_trama(idx, &t);
                    } else {
                        self.interfaces[idx].est.descartadas += 1;
                    }
                }
                Ok(None) if e.dormir() => {
                    if e.cerrado() {
                        self.quitar_ofrecida(id);
                    }
                    return;
                }
                Ok(None) => {}
                Err(f) => {
                    eprintln!("red: la interfaz {} dejó su anillo inservible ({:?}); se quita", id, f);
                    self.quitar_ofrecida(id);
                    return;
                }
            }
        }
    }

    fn cambio_ofrecida(&mut self, idx: usize, e: EstadoMedio) {
        if e.mac != self.interfaces[idx].mac && e.mac != [0; 6] && e.mac[0] & 1 == 0 {
            // Con otra dirección, lo que se sabía de la red ya no vale.
            self.cambio_enlace(idx, EstadoEnlace::default());
            self.interfaces[idx].mac = e.mac;
        }
        let nuevo = EstadoEnlace {
            arriba: e.arriba,
            velocidad: if e.arriba { e.velocidad } else { 0 },
            duplex: if e.arriba { e.duplex } else { 0 },
        };
        if nuevo != self.interfaces[idx].enlace {
            self.cambio_enlace(idx, nuevo);
        }
    }

    fn quitar_ofrecida(&mut self, id: u32) {
        let _ = self.puerto.cancelar_espera(BASE_OFRECIDA + u64::from(id));
        self.quitar_externa(id);
    }

    fn atender_socket(&mut self, id: u32) {
        loop {
            let Some(pos) = self.sockets.iter().position(|s| s.id == id) else { return };
            let leido = self.sockets[pos].canal.leer();
            match leido {
                Ok(m) => {
                    if self.sockets[pos].ampliado {
                        let Ok(cab) = leer::<CabeceraDatagramaIp>(&m.datos) else { continue };
                        if cab.tipo != tipo_datagrama::ENVIAR {
                            continue;
                        }
                        let datos = &m.datos[size_of::<CabeceraDatagramaIp>()..];
                        let Some(destino) = cab.remoto.dir_ip() else {
                            self.error_socket(id, motivo::FAMILIA_NO_SOPORTADA, DirIp::V4([0; 4]), cab.remoto.puerto);
                            continue;
                        };
                        let local = cab.local.dir_ip();
                        self.limite_salida = (cab.valor & 0xff) as u8;
                        self.sin_bucle_multi = cab.valor & envio_udp::SIN_BUCLE != 0;
                        let r = self.enviar_udp_ip(id, u32::from(cab.interfaz), destino, cab.remoto.ambito, cab.remoto.puerto, local, datos);
                        self.limite_salida = 0;
                        self.sin_bucle_multi = false;
                        if let Err(motivo) = r {
                            self.error_socket(id, motivo, destino, cab.remoto.puerto);
                        }
                        continue;
                    }
                    let Ok(cab) = leer::<CabeceraDatagrama>(&m.datos) else { continue };
                    if cab.tipo != tipo_datagrama::ENVIAR {
                        continue;
                    }
                    let datos = &m.datos[size_of::<CabeceraDatagrama>()..];
                    if let Err(motivo) = self.enviar_udp_ip(id, u32::from(cab.interfaz), DirIp::V4(cab.direccion), 0, cab.puerto, None, datos) {
                        self.error_socket(id, motivo, DirIp::V4(cab.direccion), cab.puerto);
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(Error::ParCerrado) => {
                    self.cerrar_socket(id);
                    return;
                }
                Err(e) => {
                    eprintln!("red: no se pudo leer el socket {}: {} ({:?})", id, e.nombre(), e);
                    return;
                }
            }
        }
    }

    pub fn cerrar_socket(&mut self, id: u32) {
        let _ = self.puerto.cancelar_espera(BASE_SOCKET + u64::from(id));
        let grupos = self.sockets.iter_mut().find(|s| s.id == id).map(|s| core::mem::take(&mut s.grupos)).unwrap_or_default();
        self.sockets.retain(|s| s.id != id);
        for (grupo, interfaz) in grupos {
            self.grupo_cambiado(grupo, interfaz, false);
        }
    }

    /// Le avisa a un socket que no se pudo enviar algo. Si su canal no recibe
    /// el aviso (cola llena o cerrado), el aviso se pierde.
    pub fn error_socket(&mut self, id: u32, motivo: u32, direccion: DirIp, puerto: u16) {
        let Some(s) = self.sockets.iter().find(|s| s.id == id) else { return };
        if s.ampliado {
            let cab = CabeceraDatagramaIp {
                tipo: tipo_datagrama::ERROR,
                interfaz: 0,
                valor: motivo,
                remoto: DireccionSocket::de_dir(direccion, puerto, 0),
                local: DireccionSocket::ninguna(),
            };
            let _ = s.canal.escribir(bytes_de(&cab));
            return;
        }
        // Un socket de la cabecera de siempre solo sabe de direcciones IPv4.
        let direccion = direccion.v4().unwrap_or([0; 4]);
        let cab = CabeceraDatagrama { tipo: tipo_datagrama::ERROR, puerto, direccion, valor: motivo, ..CabeceraDatagrama::default() };
        let _ = s.canal.escribir(bytes_de(&cab));
    }

    // --- Conexiones -------------------------------------------------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(pos) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[pos].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("red: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(clave, peticion);
        }
    }

    fn cerrar_conexion(&mut self, clave: u64) {
        self.conexiones.retain(|c| c.clave != clave);
        let _ = self.puerto.cancelar_espera(clave);
        // Los pings que esperaban a esta conexión ya no tienen a quién responder.
        self.pings.retain(|p| p.conexion != clave);
        self.tcp_conexion_cerrada(clave);
    }

    pub(crate) fn es_principal(&self, clave: u64) -> bool {
        self.conexiones.iter().any(|c| c.clave == clave && c.principal)
    }

    pub(crate) fn marca_de(&self, clave: u64) -> u32 {
        self.conexiones.iter().find(|c| c.clave == clave).map_or(0, |c| c.marca)
    }

    fn atender_peticion(&mut self, clave: u64, mut p: PeticionCanal) {
        let id = p.id;
        let manijas = core::mem::take(&mut p.manijas);
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => {
                self.responder_fallo(clave, id, Fallo::Sistema(e));
                return;
            }
        };
        let resultado = match cabecera.operacion {
            operacion::INTERFACES => self.op_interfaces(cabecera.valor),
            operacion::REGISTRAR => self.op_registrar(&p, manijas),
            operacion::ABRIR_UDP => self.op_abrir_udp(clave, cabecera.interfaz, cabecera.valor),
            operacion::ENVIAR_UDP => self.op_enviar_udp(clave, cabecera.socket, &p),
            operacion::CERRAR_UDP => self.op_cerrar_udp(clave, cabecera.socket),
            operacion::PING => self.op_ping(clave, id, &p),
            operacion::CONECTAR => self.op_conectar(clave, cabecera.valor, manijas),
            operacion::REVOCAR => self.op_revocar(clave, cabecera.valor),
            operacion::ALMACEN => self.op_almacen(clave, manijas),
            operacion::OLVIDAR_EMPAREJADOS => self.op_olvidar_emparejados(clave, id),
            operacion::DHCP => self.op_dhcp(cabecera.interfaz),
            operacion::METRICA => self.op_metrica(cabecera.interfaz, cabecera.valor),
            operacion::FIJAR => self.op_fijar(cabecera.interfaz, &p),
            operacion::RUTAS => self.op_rutas(),
            operacion::DNS => self.op_dns(),
            operacion::SUSCRIBIR => self.op_suscribir(manijas),
            operacion::DETALLE => self.op_detalle(cabecera.interfaz),
            operacion::ENERGIA => self.op_energia(),
            operacion::ESCUCHAR_TCP => self.op_escuchar_tcp(clave, &p),
            operacion::ACEPTAR_TCP => self.op_aceptar_tcp(clave, id, cabecera.socket, cabecera.valor),
            operacion::CONECTAR_TCP => self.op_conectar_tcp(clave, id, cabecera.valor, &p),
            operacion::ESTADO_TCP => self.op_estado_tcp(clave, cabecera.socket),
            operacion::OPCION_TCP => self.op_opcion_tcp(clave, cabecera.socket, &p),
            operacion::CERRAR_TCP => self.op_cerrar_tcp(clave, cabecera.socket),
            operacion::ABRIR_UDP_IP => self.op_abrir_udp_ip(clave, cabecera.interfaz, cabecera.valor, &p),
            operacion::PING_IP => self.op_ping_ip(clave, id, cabecera.interfaz, &p),
            operacion::DIRECCIONES6 => self.op_direcciones6(cabecera.interfaz),
            operacion::RUTAS6 => self.op_rutas6(),
            operacion::DNS_IP => self.op_dns_ip(),
            operacion::CONFIG6 => self.op_config6(cabecera.interfaz, &p),
            operacion::CACHE_DNS_BUSCAR => self.op_cache_dns_buscar(cabecera.valor, &p),
            operacion::CACHE_DNS_GUARDAR => self.op_cache_dns_guardar(cabecera.valor, &p),
            operacion::CACHE_DNS_LIMPIAR => {
                self.cache_dns.clear();
                Ok(Some(Salida::default()))
            }
            operacion::ORDENAR_DIRECCIONES => self.op_ordenar(cabecera.valor, &p),
            operacion::DOMINIOS => self.op_dominios(),
            operacion::SERVIDORES_NTP => self.op_servidores_ntp(),
            operacion::PREFIJOS6 => self.op_prefijos6(cabecera.interfaz),
            operacion::REENVIO => self.op_reenvio(clave, cabecera.valor, &p),
            operacion::SECRETO6 => self.op_secreto6(clave, cabecera.valor, &p),
            operacion::ABRIR_UDP_EN => self.op_abrir_udp_en(clave, cabecera.interfaz, &p),
            operacion::GRUPO_UDP => self.op_grupo_udp(clave, cabecera.socket, cabecera.interfaz, cabecera.valor != 0, &p),
            operacion::VECINOS => self.op_vecinos(),
            operacion::OFRECER => self.op_ofrecer(clave, &p),
            operacion::COMPARTIR => self.op_compartir(clave, cabecera.interfaz, cabecera.valor != 0),
            operacion::FIJAR_DNS => self.op_fijar_dns(cabecera.interfaz, &p),
            _ => Err(Fallo::Sistema(Error::NoSoportado)),
        };
        match resultado {
            Ok(Some(salida)) => self.responder(clave, id, salida),
            Ok(None) => {}
            Err(f) => self.responder_fallo(clave, id, f),
        }
    }

    pub fn responder(&mut self, clave: u64, id: u32, salida: Salida) {
        let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) else { return };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + salida.cuerpo.len());
        bytes.extend_from_slice(bytes_de(&salida.respuesta));
        bytes.extend_from_slice(&salida.cuerpo);
        if salida.manijas.is_empty() {
            let _ = c.canal.responder(id, &bytes);
        } else {
            // Si no sale, las manijas vuelven en el error y se cierran al soltarlas.
            let _ = c.canal.responder_con_manijas(id, &bytes, salida.manijas);
        }
    }

    pub fn responder_fallo(&mut self, clave: u64, id: u32, f: Fallo) {
        let (error, motivo) = match f {
            Fallo::Sistema(e) => (e, motivo::NINGUNO),
            Fallo::Motivo(m) => (error_de_motivo(m), m),
        };
        let respuesta = Respuesta { estado: -(error as i32), motivo, ..Respuesta::default() };
        self.responder(clave, id, Salida { respuesta, ..Salida::default() });
    }

    fn op_interfaces(&mut self, desde: u32) -> Resultado {
        let ahora = monotonico();
        let desde = (desde as usize).min(self.interfaces.len());
        let hasta = (desde + MAX_ENTRADAS_RESPUESTA).min(self.interfaces.len());
        let mut cuerpo = Vec::with_capacity((hasta - desde) * size_of::<InfoInterfaz>());
        for i in &self.interfaces[desde..hasta] {
            cuerpo.extend_from_slice(bytes_de(&info_de(i, ahora)));
        }
        let respuesta = Respuesta { total: self.interfaces.len() as u32, cantidad: (hasta - desde) as u32, ..Respuesta::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    fn op_registrar(&mut self, p: &PeticionCanal, manijas: Vec<ManijaRecibida>) -> Resultado {
        let cuerpo: CuerpoRegistrar = cuerpo_de(p)?;
        if self.interfaces.len() >= MAX_INTERFACES {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        if cuerpo.mac == [0; 6] || cuerpo.mac[0] & 1 != 0 {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        if self.interfaces.iter().any(|i| i.mac == cuerpo.mac) {
            return Err(Fallo::Sistema(Error::YaExiste));
        }
        let mtu = if cuerpo.mtu == 0 { 1500 } else { cuerpo.mtu };
        if !(576..=1500).contains(&mtu) {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        let canal = canal_recibido(manijas)?;
        let nombre = self.nombre_libre(administrador::texto(&cuerpo.nombre));
        let idx = self.nueva_interfaz(nombre, tipo_interfaz::EXTERNA, cuerpo.mac, mtu, Medio::Ausente);
        let id = self.interfaces[idx].id;
        if let Err(e) = self.puerto.observar(&canal, BASE_EXTERNA + u64::from(id), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
            self.interfaces.remove(idx);
            return Err(Fallo::Sistema(e));
        }
        self.interfaces[idx].medio = Medio::Externa(canal);
        self.interfaces[idx].anotar(String::from("interfaz externa registrada; sin enlace hasta que su proveedor lo informe"));
        self.emitir(evento::INTERFAZ_NUEVA, id, u64::from(tipo_interfaz::EXTERNA));
        Ok(Some(Salida { respuesta: Respuesta { a: u64::from(id), ..Respuesta::default() }, ..Salida::default() }))
    }

    fn op_ofrecer(&mut self, clave: u64, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoOfrecer = cuerpo_de(p)?;
        if self.interfaces.len() >= MAX_INTERFACES {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        let casillas = if cuerpo.casillas == 0 { ofrecida::CASILLAS } else { cuerpo.casillas };
        if cuerpo.mac == [0; 6] || cuerpo.mac[0] & 1 != 0 || !ofrecida::valido(cuerpo.mtu, casillas) {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        if self.interfaces.iter().any(|i| i.mac == cuerpo.mac) {
            return Err(Fallo::Sistema(Error::YaExiste));
        }
        let (extremo, memoria, suyo) = Extremo::crear(cuerpo.mtu, casillas)?;
        let nombre = self.nombre_libre(administrador::texto(&cuerpo.nombre));
        let idx = self.nueva_interfaz(nombre, tipo_interfaz::OFRECIDA, cuerpo.mac, cuerpo.mtu, Medio::Ausente);
        let id = self.interfaces[idx].id;
        if let Err(e) = self.puerto.observar(extremo.eventos(), BASE_OFRECIDA + u64::from(id), AVISO | senales::PAR_CERRADO, modo_espera::NIVEL) {
            self.interfaces.remove(idx);
            return Err(Fallo::Sistema(e));
        }
        let i = &mut self.interfaces[idx];
        i.medio = Medio::Ofrecida(extremo);
        i.ofrecida_por = clave;
        i.controlador = String::from(administrador::texto(&cuerpo.controlador));
        i.chip = String::from(administrador::texto(&cuerpo.chip));
        i.metrica = (cuerpo.metrica != 0).then_some(cuerpo.metrica);
        i.anotar(String::from("la ofrece otro servicio; sin enlace hasta que lo informe"));
        self.emitir(evento::INTERFAZ_NUEVA, id, u64::from(tipo_interfaz::OFRECIDA));
        Ok(Some(Salida {
            respuesta: Respuesta { a: u64::from(id), b: u64::from(casillas), ..Respuesta::default() },
            cuerpo: Vec::new(),
            manijas: alloc::vec![memoria.en_manija(), suyo.en_manija()],
        }))
    }

    /// El nombre pedido, con un número si ya hay otra igual.
    fn nombre_libre(&self, pedido: &str) -> String {
        let base = if pedido.is_empty() { "externa" } else { pedido };
        let mut nombre = String::from(base);
        let mut n = 0;
        while self.interfaces.iter().any(|i| i.nombre == nombre) {
            nombre = format!("{}{}", base, n);
            n += 1;
        }
        nombre
    }

    fn op_abrir_udp(&mut self, conexion: u64, interfaz: u32, puerto: u32) -> Resultado {
        self.abrir_udp(conexion, interfaz, puerto, familia::IPV4, false)
    }

    /// Abre un socket UDP de la familia dada (0 = las dos) y devuelve su canal.
    pub fn abrir_udp(&mut self, conexion: u64, interfaz: u32, puerto: u32, fam: u16, ampliado: bool) -> Resultado {
        self.abrir_udp_ligado(conexion, interfaz, puerto, fam, ampliado, None, false)
    }

    fn abrir_udp_ligado(
        &mut self,
        conexion: u64,
        interfaz: u32,
        puerto: u32,
        fam: u16,
        ampliado: bool,
        direccion: Option<DirIp>,
        reusar: bool,
    ) -> Resultado {
        if puerto > 65535 {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        if interfaz != 0 && self.indice_de(interfaz).is_none() {
            return Err(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE));
        }
        if self.sockets.len() >= MAX_SOCKETS {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        let puerto = if puerto == 0 {
            self.puerto_efimero(fam).ok_or(Fallo::Motivo(motivo::LIMITE))?
        } else {
            let p = puerto as u16;
            if self.puerto_udp_ocupado(p, fam, direccion, reusar) {
                return Err(Fallo::Motivo(motivo::PUERTO_OCUPADO));
            }
            p
        };
        let (nuestro, suyo) = Canal::crear()?;
        let id = self.siguiente_socket;
        self.siguiente_socket += 1;
        self.puerto.observar(&nuestro, BASE_SOCKET + u64::from(id), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.sockets.push(SocketUdp { id, canal: nuestro, puerto, interfaz, conexion, familia: fam, ampliado, ultimos: Vec::new(), direccion, reusar, grupos: Vec::new() });
        Ok(Some(Salida {
            respuesta: Respuesta { a: u64::from(id), b: u64::from(puerto), ..Respuesta::default() },
            cuerpo: Vec::new(),
            manijas: alloc::vec![suyo.en_manija()],
        }))
    }

    /// Un puerto UDP libre del rango efímero, elegido al azar (que no se pueda
    /// adivinar el puerto de origen de una consulta es parte de la defensa de DNS).
    fn puerto_efimero(&mut self, fam: u16) -> Option<u16> {
        for _ in 0..16384 {
            let p = 49152 + (self.tcp.azar.u32() % 16384) as u16;
            if !self.puerto_udp_ocupado(p, fam, None, false) {
                return Some(p);
            }
        }
        None
    }

    /// Dos sockets chocan en un puerto si sus familias y sus direcciones se tocan
    /// (las dos y cualquiera chocan con todo), salvo que ambos lo compartan.
    fn puerto_udp_ocupado(&self, puerto: u16, fam: u16, direccion: Option<DirIp>, reusar: bool) -> bool {
        self.sockets.iter().any(|s| {
            s.puerto == puerto
                && (s.familia == 0 || fam == 0 || s.familia == fam)
                && (direccion.is_none() || s.direccion.is_none() || s.direccion == direccion)
                && !(reusar && s.reusar)
        })
    }

    fn op_abrir_udp_en(&mut self, conexion: u64, interfaz: u32, p: &PeticionCanal) -> Resultado {
        let c: CuerpoLigarUdp = cuerpo_de(p)?;
        let fam = match c.local.familia {
            0 | familia::IPV4 | familia::IPV6 => c.local.familia,
            _ => return Err(Fallo::Motivo(motivo::FAMILIA_NO_SOPORTADA)),
        };
        let direccion = c.local.dir_ip().filter(|_| c.local.direccion != [0; 16]);
        let propia = match direccion {
            None => true,
            Some(DirIp::V4(a)) => {
                a[0] & 0xf0 == 0xe0
                    || a == IP_DIFUSION
                    || self.es_local(&a)
                    || self.interfaces.iter().any(|i| i.config.as_ref().is_some_and(|c| difusion_dirigida(&c.direccion, &c.mascara) == a))
            }
            Some(DirIp::V6(a)) => a[0] == 0xff || self.es_local6(&a),
        };
        if !propia {
            return Err(Fallo::Motivo(motivo::SIN_DIRECCION));
        }
        self.abrir_udp_ligado(conexion, interfaz, u32::from(c.local.puerto), fam, true, direccion, c.banderas & UDP_REUSAR != 0)
    }

    /// Algún socket entró a `grupo` por la interfaz `id`.
    pub fn grupo_unido(&self, grupo: DirIp, id: u32) -> bool {
        self.sockets.iter().any(|s| s.grupos.contains(&(grupo, id)))
    }

    /// Avisa a la red que la máquina entró al grupo o salió de él.
    fn grupo_cambiado(&mut self, grupo: DirIp, interfaz: u32, entra: bool) {
        let Some(idx) = self.indice_de(interfaz) else { return };
        match grupo {
            DirIp::V4(g) => {
                if entra || !self.grupo_unido(grupo, interfaz) {
                    self.enviar_igmp(idx, g, entra);
                }
            }
            DirIp::V6(_) => self.sincronizar_grupos(idx),
        }
    }

    fn op_grupo_udp(&mut self, conexion: u64, socket: u32, interfaz: u32, entra: bool, p: &PeticionCanal) -> Resultado {
        let d: DireccionSocket = cuerpo_de(p)?;
        let grupo = match d.dir_ip() {
            Some(DirIp::V4(a)) if a[0] & 0xf0 == 0xe0 => DirIp::V4(a),
            Some(DirIp::V6(a)) if a[0] == 0xff => DirIp::V6(a),
            _ => return Err(Fallo::Sistema(Error::ArgumentoInvalido)),
        };
        let Some(pos) = self.sockets.iter().position(|s| s.id == socket && s.conexion == conexion) else {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        };
        let interfaz = if interfaz != 0 {
            interfaz
        } else if !entra {
            self.sockets[pos].grupos.iter().find(|(g, _)| *g == grupo).map_or(0, |g| g.1)
        } else {
            // La de la ruta por defecto; sin ella, la primera con enlace.
            let defecto = self.calcular_rutas().iter().find(|r| r.destino == [0; 4] && r.mascara == [0; 4]).map(|r| r.interfaz);
            defecto
                .or_else(|| self.interfaces.iter().find(|i| i.enlace.arriba && i.tipo != tipo_interfaz::BUCLE).map(|i| i.id))
                .or_else(|| self.interfaces.iter().find(|i| i.tipo == tipo_interfaz::BUCLE).map(|i| i.id))
                .unwrap_or(0)
        };
        if entra {
            if self.indice_de(interfaz).is_none() {
                return Err(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE));
            }
            if self.sockets[pos].grupos.contains(&(grupo, interfaz)) {
                return Err(Fallo::Sistema(Error::YaExiste));
            }
            if self.sockets[pos].grupos.len() >= MAX_GRUPOS_SOCKET {
                return Err(Fallo::Motivo(motivo::LIMITE));
            }
            self.sockets[pos].grupos.push((grupo, interfaz));
        } else {
            let Some(g) = self.sockets[pos].grupos.iter().position(|g| *g == (grupo, interfaz)) else {
                return Err(Fallo::Sistema(Error::NoEncontrado));
            };
            self.sockets[pos].grupos.remove(g);
        }
        self.grupo_cambiado(grupo, interfaz, entra);
        Ok(Some(Salida::default()))
    }

    fn op_vecinos(&mut self) -> Resultado {
        let ahora = monotonico();
        let mut lista: Vec<EntradaVecino> = Vec::new();
        for i in &self.interfaces {
            let v4 = |ip: &Ip4, mac: Mac, estado: u8| {
                let mut direccion = [0u8; 16];
                direccion[..4].copy_from_slice(ip);
                EntradaVecino { direccion, familia: familia::IPV4, estado, interfaz: i.id, mac, ..EntradaVecino::default() }
            };
            for e in &i.arp {
                let estado = if e.expira > ahora { estado_vecino_red::ALCANZABLE } else { estado_vecino_red::VIEJO };
                lista.push(v4(&e.ip, e.mac, estado));
            }
            for e in &i.espera_arp {
                lista.push(v4(&e.salto, [0; 6], estado_vecino_red::INCOMPLETO));
            }
            for n in &i.v6.vecinos {
                let estado = if n.mac == [0; 6] { estado_vecino_red::INCOMPLETO } else { estado_vecino_red::ALCANZABLE };
                lista.push(EntradaVecino { direccion: n.ip, familia: familia::IPV6, estado, interfaz: i.id, mac: n.mac, ..EntradaVecino::default() });
            }
        }
        // Lo que cabe en una respuesta.
        lista.truncate(500);
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaVecino>());
        for e in &lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Respuesta::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    fn op_enviar_udp(&mut self, conexion: u64, socket: u32, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoEnviar = cuerpo_de(p)?;
        let propio = self.sockets.iter().any(|s| s.id == socket && s.conexion == conexion);
        if !propio {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        }
        let desde = size_of::<Peticion>() + size_of::<CuerpoEnviar>();
        let datos = p.datos.get(desde..).unwrap_or(&[]);
        self.enviar_udp_ip(socket, 0, DirIp::V4(cuerpo.direccion), 0, cuerpo.puerto, None, datos).map_err(Fallo::Motivo)?;
        Ok(Some(Salida::default()))
    }

    fn op_cerrar_udp(&mut self, conexion: u64, socket: u32) -> Resultado {
        if !self.sockets.iter().any(|s| s.id == socket && s.conexion == conexion) {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        }
        self.cerrar_socket(socket);
        Ok(Some(Salida::default()))
    }

    fn op_ping(&mut self, conexion: u64, peticion: u32, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoPing = cuerpo_de(p)?;
        if self.pings.len() >= MAX_PINGS {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        // El eco se fragmenta como un datagrama UDP (su cabecera también mide 8
        // bytes): el tope es el del datagrama fragmentado, no el de una trama (E-129).
        if cuerpo.largo as usize > red::protocolo::MAX_CARGA_UDP_FRAGMENTADA {
            return Err(Fallo::Motivo(motivo::DATAGRAMA_GRANDE));
        }
        // Un ping a una dirección propia (o a 127.x) no sale por ningún medio:
        // viaja por el bucle local y la pila lo contesta como a cualquier otro.
        let plazo = i64::from(cuerpo.plazo_ms.max(1)) * 1_000_000;
        let id = self.siguiente_ping;
        self.siguiente_ping += 1;
        self.enviar_eco(id, cuerpo.direccion, cuerpo.identificador, cuerpo.secuencia, cuerpo.largo).map_err(Fallo::Motivo)?;
        let ahora = monotonico();
        self.pings.push(PingPendiente {
            id,
            conexion,
            peticion,
            destino: DirIp::V4(cuerpo.direccion),
            identificador: cuerpo.identificador,
            secuencia: cuerpo.secuencia,
            enviado: ahora,
            limite: ahora + plazo,
            ampliado: false,
        });
        Ok(None)
    }

    fn op_conectar(&mut self, clave: u64, marca: u32, manijas: Vec<ManijaRecibida>) -> Resultado {
        let canal = canal_recibido(manijas)?;
        // La marca de quien la pide no se puede soltar.
        let marca = match self.marca_de(clave) {
            0 => marca,
            suya => suya,
        };
        self.agregar_conexion(canal, marca)?;
        if let Some(c) = self.conexiones.last_mut() {
            c.madre = clave;
            c.principal = clave == self.clave_inicial;
        }
        Ok(Some(Salida::default()))
    }

    fn op_revocar(&mut self, clave: u64, marca: u32) -> Resultado {
        if self.marca_de(clave) != 0 {
            return Err(Fallo::Sistema(Error::SinDerechos));
        }
        if marca == 0 {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        let suyas: Vec<u64> = self.conexiones.iter().filter(|c| c.marca == marca).map(|c| c.clave).collect();
        for c in suyas {
            self.cerrar_conexion(c);
        }
        Ok(Some(Salida::default()))
    }

    fn op_dhcp(&mut self, interfaz: u32) -> Resultado {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        if self.interfaces[idx].tipo == tipo_interfaz::BUCLE {
            return Err(Fallo::Sistema(Error::NoSoportado));
        }
        // La dirección de una compartida solo se quita dejando de compartirla.
        if self.es_compartida(idx) {
            return Err(Fallo::Sistema(Error::EstadoIncorrecto));
        }
        self.descartar_direccion(idx);
        self.interfaces[idx].configuracion = configuracion::NINGUNA;
        self.dhcp_iniciar(idx);
        Ok(Some(Salida::default()))
    }

    fn op_metrica(&mut self, interfaz: u32, valor: u32) -> Resultado {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        if self.interfaces[idx].tipo == tipo_interfaz::BUCLE {
            return Err(Fallo::Sistema(Error::NoSoportado));
        }
        self.interfaces[idx].metrica = (valor != 0).then_some(valor);
        Ok(Some(Salida::default()))
    }

    fn op_fijar(&mut self, interfaz: u32, p: &PeticionCanal) -> Resultado {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        if self.interfaces[idx].tipo == tipo_interfaz::BUCLE {
            return Err(Fallo::Sistema(Error::NoSoportado));
        }
        if self.es_compartida(idx) {
            return Err(Fallo::Sistema(Error::EstadoIncorrecto));
        }
        let c: CuerpoFijar = cuerpo_de(p)?;
        if c.direccion == [0; 4] && c.mascara == [0; 4] && c.puerta == [0; 4] && c.dns == [[0; 4]; 3] {
            // Todo en cero: se quita la dirección fija y se vuelve a DHCP.
            if self.interfaces[idx].configuracion == configuracion::FIJA {
                self.descartar_direccion(idx);
                self.interfaces[idx].configuracion = configuracion::NINGUNA;
            }
            self.dhcp_iniciar(idx);
            return Ok(Some(Salida::default()));
        }
        if c.direccion == [0; 4] || c.direccion == [255; 4] || c.direccion[0] >= 224 || c.direccion[0] == 127 {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        if !mascara_valida(&c.mascara) || c.mascara == [0; 4] {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        let dns: Vec<Ip4> = c.dns.iter().copied().filter(|d| *d != [0; 4]).collect();
        self.descartar_direccion(idx);
        let config = ConfigIp { direccion: c.direccion, mascara: c.mascara, puerta: c.puerta, dns, dominios: Vec::new(), ntp: Vec::new(), servidor: [0; 4], hasta: 0 };
        self.poner_direccion(idx, config, configuracion::FIJA);
        self.interfaces[idx].dhcp = Dhcp::nuevo(estado_dhcp::NINGUNO);
        Ok(Some(Salida::default()))
    }

    fn op_fijar_dns(&mut self, interfaz: u32, p: &PeticionCanal) -> Resultado {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        let c: CuerpoFijar = cuerpo_de(p)?;
        self.interfaces[idx].dns_propios = c.dns.iter().copied().filter(|d| *d != [0; 4]).collect();
        Ok(Some(Salida::default()))
    }

    fn op_rutas(&mut self) -> Resultado {
        let rutas: Vec<EntradaRuta> = self.calcular_rutas();
        let mut cuerpo = Vec::with_capacity(rutas.len() * size_of::<EntradaRuta>());
        for r in &rutas {
            cuerpo.extend_from_slice(bytes_de(r));
        }
        let respuesta = Respuesta { total: rutas.len() as u32, cantidad: rutas.len() as u32, ..Respuesta::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    fn op_dns(&mut self) -> Resultado {
        let lista: Vec<EntradaDns> = self.calcular_dns();
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaDns>());
        for d in &lista {
            cuerpo.extend_from_slice(bytes_de(d));
        }
        let respuesta = Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Respuesta::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    fn op_servidores_ntp(&mut self) -> Resultado {
        let mut lista: Vec<EntradaDns> = Vec::new();
        for i in &self.interfaces {
            for &direccion in i.config.iter().flat_map(|c| &c.ntp) {
                if lista.len() < MAX_ENTRADAS_RESPUESTA && !lista.iter().any(|e| e.direccion == direccion) {
                    lista.push(EntradaDns { direccion, interfaz: i.id });
                }
            }
        }
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaDns>());
        for e in &lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Respuesta::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    /// `CACHE_DNS_BUSCAR`: el nombre va tras la cabecera de la petición.
    fn op_cache_dns_buscar(&mut self, tipo: u32, p: &PeticionCanal) -> Resultado {
        let desde = size_of::<Peticion>();
        let nombre = core::str::from_utf8(p.datos.get(desde..).unwrap_or(&[])).map_err(|_| Fallo::Sistema(Error::FormatoInvalido))?;
        let ahora = monotonico();
        self.cache_dns.retain(|e| e.expira > ahora);
        match self.cache_dns.iter().find(|e| e.tipo == tipo && e.nombre == nombre) {
            Some(e) => {
                let respuesta = Respuesta { cantidad: 1, a: ((e.expira - ahora).max(0) / SEGUNDO) as u64, ..Respuesta::default() };
                Ok(Some(Salida { respuesta, cuerpo: e.valor.clone(), manijas: Vec::new() }))
            }
            None => Ok(Some(Salida::default())),
        }
    }

    /// `CACHE_DNS_GUARDAR`: `CuerpoCacheDns`, el nombre y el valor.
    fn op_cache_dns_guardar(&mut self, tipo: u32, p: &PeticionCanal) -> Resultado {
        let c: CuerpoCacheDns = cuerpo_de(p)?;
        let desde = size_of::<Peticion>() + size_of::<CuerpoCacheDns>();
        let largo = c.largo_nombre as usize;
        let resto = p.datos.get(desde..).unwrap_or(&[]);
        if largo == 0 || largo > 255 || resto.len() < largo || resto.len() - largo > MAX_VALOR_CACHE_DNS {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        let nombre = core::str::from_utf8(&resto[..largo]).map_err(|_| Fallo::Sistema(Error::FormatoInvalido))?;
        let valor = resto[largo..].to_vec();
        let ahora = monotonico();
        self.cache_dns.retain(|e| e.expira > ahora && !(e.tipo == tipo && e.nombre == nombre));
        if c.vida_s == 0 {
            return Ok(Some(Salida::default()));
        }
        if self.cache_dns.len() >= MAX_CACHE_DNS {
            // La que vence antes se va.
            if let Some(k) = self.cache_dns.iter().enumerate().min_by_key(|(_, e)| e.expira).map(|(k, _)| k) {
                self.cache_dns.remove(k);
            }
        }
        let vida = i64::from(c.vida_s.min(MAX_VIDA_CACHE_DNS_S)) * SEGUNDO;
        self.cache_dns.push(EntradaCacheDns { nombre: String::from(nombre), tipo, valor, expira: ahora + vida });
        Ok(Some(Salida::default()))
    }

    fn op_suscribir(&mut self, manijas: Vec<ManijaRecibida>) -> Resultado {
        let canal = canal_recibido(manijas)?;
        self.suscriptores.push(nv::canal::Buzon::nuevo(canal));
        Ok(Some(Salida::default()))
    }

    /// `ENERGIA`: si el servicio oye los eventos de energía y lo que ha hecho con
    /// ellos (`biblioteca::energia::InformeEnergia`).
    fn op_energia(&mut self) -> Resultado {
        let informe = match &self.energia {
            Some(o) => o.informe(),
            None => energia::InformeEnergia::default(),
        };
        Ok(Some(Salida { cuerpo: informe.a_bytes().to_vec(), ..Salida::default() }))
    }

    fn op_detalle(&mut self, interfaz: u32) -> Resultado {
        let ahora = monotonico();
        let mut t = String::new();
        if interfaz == 0 {
            t.push_str("servicio red\n");
            t.push_str(&format!(
                "interfaces {}, sockets UDP {}, pings pendientes {}, conexiones {}, suscriptores {}\n",
                self.interfaces.len(),
                self.sockets.len(),
                self.pings.len(),
                self.conexiones.len(),
                self.suscriptores.len()
            ));
            t.push_str(&self.detalle_tcp());
            t.push_str(&format!(
                "IPv6: reensamblado {} en curso, {} armados, {} descartados; MTU de caminos {}; caché DNS {} entradas\n",
                self.reensamblador.en_curso(),
                self.reensamblador.armados,
                self.reensamblador.descartados,
                self.mtu_caminos6.len(),
                self.cache_dns.len()
            ));
            t.push_str(&format!(
                "reenvío de paquetes: IPv4 {} ({} reenviados, {} descartados), IPv6 {} ({} reenviados, {} descartados); secreto de IPv6 {}\n",
                if self.reenvio4 { "encendido" } else { "apagado" },
                self.reenviados4,
                self.descartados4,
                if self.reenvio6 { "encendido" } else { "apagado" },
                self.reenviados6,
                self.descartados6,
                if self.secreto6_entregado { "entregado por quien arrancó el servicio" } else { "generado en este arranque" }
            ));
            match &self.energia {
                Some(o) => {
                    let e = o.informe();
                    t.push_str(&format!(
                        "energía: suscrito; {} suspensiones, {} reanudaciones, {} veces volvió a tomar la Ethernet, {} fallos al reanudar\n",
                        e.suspensiones, e.reanudaciones, e.retomados, e.fallidos
                    ));
                }
                None => t.push_str("energía: sin suscripción (el proceso no recibió el recurso de energía)\n"),
            }
            t.push_str(&self.detalle_compartidos());
            for l in &self.diario {
                t.push_str(l);
                t.push('\n');
            }
        } else {
            let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
            t = detalle_de(&self.interfaces[idx], ahora);
            t.push_str(&self.detalle6(idx));
            // El bucle local es la máquina hablándose a sí misma: su diario lleva el
            // resumen de TCP, de los fragmentos y de la cola del bucle (E-127).
            if matches!(self.interfaces[idx].medio, Medio::Bucle) {
                t.push_str(&self.detalle_tcp());
            }
        }
        if t.len() > MAX_DETALLE {
            let mut corte = MAX_DETALLE;
            while !t.is_char_boundary(corte) {
                corte -= 1;
            }
            t.truncate(corte);
            t.push_str("\n… (recortado)\n");
        }
        Ok(Some(Salida { cuerpo: t.into_bytes(), ..Salida::default() }))
    }

    // --- Avisos ---------------------------------------------------------------------------------

    /// Un aviso a cada suscriptor; a quien va lento se le guarda. El que cerró,
    /// o no lee en absoluto, deja de estar suscrito.
    pub fn emitir(&mut self, tipo: u32, interfaz: u32, valor: u64) {
        let e = EventoRed { tipo, interfaz, valor };
        self.suscriptores.retain_mut(|c| c.enviar(bytes_de(&e)).is_ok());
    }
}

/// La `InfoInterfaz` de una interfaz.
pub fn info_de(i: &Interfaz, ahora: i64) -> InfoInterfaz {
    let mut info = InfoInterfaz {
        id: i.id,
        tipo: i.tipo,
        mac: i.mac,
        mtu: i.mtu,
        enlace: u8::from(i.enlace.arriba),
        duplex: i.enlace.duplex,
        velocidad: u16::try_from(i.enlace.velocidad).unwrap_or(u16::MAX),
        configuracion: i.configuracion,
        estado_dhcp: i.dhcp.estado,
        cambios_enlace: i.cambios_enlace,
        tramas_rx: i.est.rx_tramas,
        tramas_tx: i.est.tx_tramas,
        bytes_rx: i.est.rx_bytes,
        bytes_tx: i.est.tx_bytes,
        errores_tx: i.est.errores_tx,
        descartadas: i.est.descartadas,
        flags6: Servicio::banderas6(i),
        direcciones6: i.v6.dirs.len() as u16,
        routers6: i.v6.routers.iter().filter(|r| r.vence > ahora).count().min(255) as u8,
        ..InfoInterfaz::default()
    };
    fijar_texto(&mut info.nombre, &i.nombre);
    fijar_texto(&mut info.controlador, &i.controlador);
    fijar_texto(&mut info.chip, &i.chip);
    if let Medio::Integrada(r) = &i.medio {
        let c = r.contadores();
        info.errores_rx = u32::try_from(c.rx_errores).unwrap_or(u32::MAX);
        info.errores_tx = info.errores_tx.max(u32::try_from(c.tx_errores).unwrap_or(u32::MAX));
    }
    if let Medio::Ofrecida(e) = &i.medio {
        let c = e.contadores();
        info.errores_rx = u32::try_from(c.errores_rx.saturating_add(c.perdidas_rx)).unwrap_or(u32::MAX);
        info.errores_tx = info.errores_tx.max(u32::try_from(c.errores_tx.saturating_add(c.perdidas_tx)).unwrap_or(u32::MAX));
    }
    if let Some(c) = &i.config {
        info.direccion = c.direccion;
        info.mascara = c.mascara;
        info.puerta = c.puerta;
        info.servidor_dhcp = c.servidor;
        for (k, d) in c.dns.iter().take(3).enumerate() {
            info.dns[k] = *d;
        }
        if c.hasta > 0 {
            info.arrendamiento_s = ((c.hasta - ahora).max(0) / SEGUNDO) as u32;
        }
    }
    info
}

/// El texto de detalle de una interfaz.
fn detalle_de(i: &Interfaz, ahora: i64) -> String {
    use red::cliente::{texto_ip, texto_mac};
    let mut t = String::new();
    t.push_str(&format!(
        "interfaz {} (id {}): {}, MAC {}, MTU {}\n",
        i.nombre,
        i.id,
        match i.tipo {
            tipo_interfaz::INTEGRADA => "Ethernet integrada",
            tipo_interfaz::BUCLE => "bucle local",
            tipo_interfaz::OFRECIDA => "de otro servicio",
            _ => "externa",
        },
        texto_mac(&i.mac),
        i.mtu
    ));
    t.push_str(&format!("controlador {}, chip {}\n", i.controlador, i.chip));
    t.push_str(&format!("enlace: {} (cambió {} veces)\n", i.enlace.texto(), i.cambios_enlace));
    match &i.config {
        Some(c) => t.push_str(&format!(
            "dirección {} máscara {} puerta {} DNS {:?} servidor {} ({})\n",
            texto_ip(&c.direccion),
            texto_ip(&c.mascara),
            texto_ip(&c.puerta),
            c.dns.iter().map(texto_ip).collect::<Vec<_>>(),
            texto_ip(&c.servidor),
            if i.configuracion == configuracion::FIJA { "fija" } else { "DHCP" }
        )),
        None => t.push_str("sin dirección IPv4\n"),
    }
    t.push_str(&format!(
        "DHCP: estado {}, intentos {}{}\n",
        i.dhcp.estado,
        i.dhcp.intentos,
        if i.dhcp.proximo > 0 { format!(", próxima acción en {} ms", (i.dhcp.proximo - ahora) / 1_000_000) } else { String::new() }
    ));
    t.push_str(&format!(
        "tramas: recibidas {} ({} bytes), enviadas {} ({} bytes), errores de envío {}, descartadas {}, sin socket {}\n",
        i.est.rx_tramas, i.est.rx_bytes, i.est.tx_tramas, i.est.tx_bytes, i.est.errores_tx, i.est.descartadas, i.est.sin_socket
    ));
    t.push_str(&format!("ARP: {} entradas", i.arp.len()));
    for e in i.arp.iter().take(8) {
        t.push_str(&format!(" [{} → {}]", texto_ip(&e.ip), texto_mac(&e.mac)));
    }
    t.push('\n');
    if let Medio::Integrada(r) = &i.medio {
        t.push_str(&r.describir());
    }
    if let Medio::Ofrecida(e) = &i.medio {
        t.push_str(&e.describir());
    }
    if !i.diario.is_empty() {
        t.push_str("diario:\n");
        for l in &i.diario {
            for linea in l.lines() {
                t.push_str("  ");
                t.push_str(linea);
                t.push('\n');
            }
        }
    }
    t
}

/// La dirección de difusión de la red de una dirección.
pub fn difusion_dirigida(direccion: &Ip4, mascara: &Ip4) -> Ip4 {
    let d = u32::from_be_bytes(*direccion);
    let m = u32::from_be_bytes(*mascara);
    (d | !m).to_be_bytes()
}

/// `true` si `ip` está en la red de `direccion`/`mascara`.
pub fn en_la_red(direccion: &Ip4, mascara: &Ip4, ip: &Ip4) -> bool {
    let m = u32::from_be_bytes(*mascara);
    u32::from_be_bytes(*direccion) & m == u32::from_be_bytes(*ip) & m
}
