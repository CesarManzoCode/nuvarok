//! TCP dentro del servicio `red`: la tabla de conexiones y de puertos que
//! escuchan, el reparto de lo que llega (por los cuatro datos de la conexión),
//! las defensas que dependen de más de una conexión (cookies de SYN, RST de
//! puertos cerrados, ACK de desafío, TIME_WAIT acotado) y los sockets: los
//! canales por los que los clientes escriben y leen.
//!
//! La máquina de estados de cada conexión es `tcp::Tcb`, que no sabe de IP ni
//! de canales. Aquí se arma el paquete IP de cada segmento que produce, se
//! entrega lo que recibe, se avisa a los clientes y se cumplen los plazos.
//! El protocolo con los clientes está en `protocolo.rs` («Sockets TCP»).
//!
//! # Lo que hace
//! - **Secretos** (`AzarSeguro`): se piden al generador criptográfico del
//!   núcleo; con ellos y SipHash-2-4 se calculan los números de secuencia
//!   iniciales (RFC 6528), los desplazamientos de las marcas de tiempo, los
//!   puertos efímeros (RFC 6056, con una cuenta que avanza) y las cookies de SYN.
//! - **Abrir**: `CONECTAR_TCP` elige la ruta, la dirección y el puerto; manda el
//!   SYN y deja la respuesta pendiente (el servicio sigue atendiendo) hasta que
//!   se establece, falla o vence el plazo.
//! - **Escuchar**: cada puerto tiene su cola de conexiones por aceptar (el
//!   tope que pidió el cliente); mientras una conexión espera su ACK final
//!   cuenta como «embrionaria» y hay un tope de 64 por puerto: pasado eso,
//!   el SYN se contesta con una **cookie** (sin guardar nada) y la conexión
//!   nace cuando vuelve un ACK válido. Con la cola de aceptar llena el SYN se
//!   descarta y el otro lo reintenta.
//! - **Puertos cerrados**: un segmento sin conexión ni puerto que lo reciba se
//!   contesta con RST (RFC 9293 3.10.7.1), con un límite de frecuencia.
//! - **ACK de desafío** (RFC 5961): lo pide la conexión; aquí se limitan a 200
//!   por segundo para que nadie use la pila de reflector.
//! - **TIME_WAIT**: como mucho 256; si llega otra, sale la más vieja.
//! - **Reapertura**: un SYN nuevo a una conexión en TIME_WAIT que lo permite
//!   (número mayor o marca de tiempo mayor, RFC 6191) la reemplaza.
//! - **ICMP**: «fragmentación necesaria» (IPv4) y «paquete demasiado grande»
//!   (IPv6) bajan el MTU de la conexión (validando que el número de secuencia
//!   citado esté en vuelo, RFC 5927); un destino, protocolo o puerto
//!   inalcanzable mientras se abre la conexión la falla.
//! - **Las dos familias por el mismo código**: la conexión, las cookies, los
//!   RST y los puertos que escuchan trabajan con `DirIp`; solo cambian la
//!   pseudocabecera, la cabecera IP (20 o 40 bytes que descuentan del MSS), la
//!   ruta y la elección del origen. Un puerto que escucha puede ser de IPv4, de
//!   IPv6 o de las dos (familia 0). Una dirección `::ffff:a.b.c.d` al conectar
//!   es IPv4.
//!
//! # Lo que no hace
//! TCP Fast Open, SO_REUSEPORT ni conexiones por direcciones de difusión o de
//! multidifusión.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::interfaz::{modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error};

use red::protocolo::{
    CabeceraTcp, CuerpoConectarTcp, CuerpoEscucharTcp, CuerpoOpcionTcp, DireccionSocket, InfoConexionTcp, InfoTcp, MAX_DATOS_TCP,
    MAX_SOCKETS_TCP, Respuesta, familia, motivo, opcion_tcp, opciones_tcp, tipo_tcp,
};
use red::trama::{
    DirIp, OpcionesTcp, SegmentoTcp, Tcp, banderas_tcp as bt, construir_tcp, leer_tcp_dir, protocolo_ip,
    suma_pseudocabecera_ip,
};

/// Los dos bits ECN de «capaz de ECN» ECT(0) (RFC 3168 5), en el byte de tipo de servicio o clase de tráfico.
const ECT0: u8 = 0b10;

use crate::pila6::{Citado, PaqueteIp};
use crate::servicio::{
    BASE_ESCUCHA, BASE_TCP, BASE_TCP_ESCRIBIBLE, Fallo, Origen, Resultado, SEGUNDO, Salida, Servicio, cuerpo_de,
};
use crate::siphash::siphash24;
use crate::tcp::{BUFER_POR_OMISION, BUFER_RECEPCION_POR_OMISION, Estado, Keepalive, Parametros, Tcb, ev};
use red::trama6::{MTU_MINIMO6, ambito_de, es_enlace_local, es_mapeada_v4, es_multicast, es_no_especificada, proto6};

/// Conexiones por aceptar que admite un puerto si el cliente no dice otra cosa.
const COLA_POR_OMISION: usize = 128;
/// Tope de la cola de aceptar que se le puede pedir al servicio.
const COLA_MAXIMA: usize = 1024;
/// Conexiones que esperan su ACK final por puerto antes de pasar a cookies.
const MAX_EMBRIONARIAS: usize = 64;
/// Conexiones en TIME_WAIT como mucho.
const MAX_ESPERA_TIEMPO: usize = 256;
/// Cuánto espera `CONECTAR_TCP` si el cliente no dice (el SYN se reintenta 6 veces: ~2 min).
const PLAZO_CONECTAR: i64 = 120 * SEGUNDO;
/// El keepalive que se activa con `opciones_tcp::KEEPALIVE` (como Linux: 2 h, 75 s, 9 sondas).
const KEEPALIVE_OMISION: Keepalive = Keepalive { inactivo_s: 7200, intervalo_s: 75, sondas: 9 };
/// Los MSS que una cookie sabe recordar (3 bits).
const MSS_COOKIE: [u16; 8] = [536, 1220, 1360, 1440, 1460, 4312, 8960, 16344];
/// Duración de un periodo de la cuenta de las cookies.
const PERIODO_COOKIE: i64 = 64 * SEGUNDO;

/// Un límite de frecuencia por fichas: se llena a `por_segundo` fichas por segundo hasta `maximo`.
pub struct Cubeta {
    fichas: i64,
    ultimo: i64,
    por_segundo: i64,
    maximo: i64,
}

impl Cubeta {
    pub fn nueva(por_segundo: i64, maximo: i64) -> Cubeta {
        Cubeta { fichas: maximo, ultimo: 0, por_segundo, maximo }
    }

    /// Gasta una ficha si hay.
    pub fn tomar(&mut self, ahora: i64) -> bool {
        if self.ultimo != 0 {
            let nuevas = ((ahora - self.ultimo).max(0) / 1_000_000) * self.por_segundo / 1000;
            if nuevas > 0 {
                self.fichas = (self.fichas + nuevas).min(self.maximo);
                self.ultimo = ahora;
            }
        } else {
            self.ultimo = ahora;
        }
        if self.fichas > 0 {
            self.fichas -= 1;
            true
        } else {
            false
        }
    }
}

/// Bytes aleatorios del generador criptográfico del núcleo, de a 256.
pub struct AzarSeguro {
    reserva: [u8; 256],
    usado: usize,
    /// Si el núcleo no respondiera, un generador de respaldo (no sirve contra un atacante).
    respaldo: u64,
    fallo_avisado: bool,
}

impl AzarSeguro {
    pub fn nuevo(semilla: i64) -> AzarSeguro {
        AzarSeguro { reserva: [0; 256], usado: 256, respaldo: (semilla as u64) | 1, fallo_avisado: false }
    }

    fn rellenar(&mut self) {
        match nv::llamada::azar_obtener(&mut self.reserva) {
            Ok(()) => self.usado = 0,
            Err(e) => {
                if !self.fallo_avisado {
                    self.fallo_avisado = true;
                    nv::eprintln!(
                        "red: el generador aleatorio del núcleo falló: {} ({:?}); los números de secuencia de TCP no serán impredecibles",
                        e.nombre(),
                        e
                    );
                }
                for b in self.reserva.iter_mut() {
                    let mut x = self.respaldo ^ (monotonico() as u64);
                    x ^= x >> 12;
                    x ^= x << 25;
                    x ^= x >> 27;
                    self.respaldo = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
                    *b = (self.respaldo >> 32) as u8;
                }
                self.usado = 0;
            }
        }
    }

    pub fn bytes(&mut self, destino: &mut [u8]) {
        for b in destino.iter_mut() {
            if self.usado >= self.reserva.len() {
                self.rellenar();
            }
            *b = self.reserva[self.usado];
            // Lo usado no se vuelve a dar.
            self.reserva[self.usado] = 0;
            self.usado += 1;
        }
    }

    pub fn u32(&mut self) -> u32 {
        let mut b = [0u8; 4];
        self.bytes(&mut b);
        u32::from_le_bytes(b)
    }

    pub fn clave(&mut self) -> [u8; 16] {
        let mut b = [0u8; 16];
        self.bytes(&mut b);
        b
    }
}

/// Las claves de SipHash de cada uso (independientes entre sí).
struct Secretos {
    isn: [u8; 16],
    marcas: [u8; 16],
    puertos: [u8; 16],
    cookies: [u8; 16],
}

/// Quién espera una respuesta que sale cuando pase algo (aceptar o conectar).
#[derive(Clone, Copy, Debug)]
pub struct EsperaTcp {
    pub conexion: u64,
    pub peticion: u32,
    /// Instante en que vence (0 = sin límite).
    pub limite: i64,
}

/// En qué punto de su vida está un socket respecto de la aplicación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fase {
    /// Esperando el ACK final de un puerto que escucha.
    Embrionaria,
    /// Establecida y en la cola de aceptar de su puerto.
    EnCola,
    /// De la aplicación: con su canal, o abriéndose (`conectando`).
    Aceptada,
    /// Su aplicación la soltó: termina sola.
    Huerfana,
}

/// Una conexión TCP.
pub struct SocketTcp {
    pub id: u32,
    pub tcb: Tcb,
    pub canal: Option<Canal>,
    /// La conexión con el servicio que la abrió o aceptó.
    pub dueno: u64,
    pub fase: Fase,
    /// El puerto que escucha de donde salió (0 si la abrimos nosotros).
    pub escucha: u32,
    /// La respuesta pendiente de `CONECTAR_TCP`.
    pub conectando: Option<EsperaTcp>,
    /// Hay un aviso de «ya se puede escribir» en el puerto.
    pub escribible_pendiente: bool,
    pub fin_entregado: bool,
    pub error_entregado: bool,
    pub cerrada_entregada: bool,
    /// El cliente pidió cerrar: se orfana al vaciar su canal.
    pub cerrar_al_vaciar: bool,
}

/// Un puerto que escucha.
pub struct Escucha {
    pub id: u32,
    pub canal: Canal,
    pub dueno: u64,
    pub puerto: u16,
    /// `familia::IPV4`, `familia::IPV6` o 0 (las dos).
    pub familia: u16,
    /// Todo en 0 = cualquiera de la familia (una IPv4 va en los primeros 4 bytes).
    pub local: [u8; 16],
    pub cola_max: usize,
    pub opciones: u32,
    /// Conexiones establecidas que esperan `ACEPTAR_TCP`.
    pub listas: VecDeque<u32>,
    pub esperas: VecDeque<EsperaTcp>,
    /// Hay que avisar por el canal de la próxima conexión lista.
    pub armada: bool,
}

/// Contadores de TCP en el servicio (para `DETALLE`).
#[derive(Debug, Default)]
pub struct EstadisticasTcp {
    pub segmentos_rx: u64,
    pub descartados: u64,
    pub rst_enviados: u64,
    pub rst_limitados: u64,
    pub desafios_enviados: u64,
    pub desafios_limitados: u64,
    pub cookies_enviadas: u64,
    pub cookies_validas: u64,
    pub cookies_invalidas: u64,
    pub syn_descartados: u64,
    pub reaperturas: u64,
    pub mtu_bajado: u64,
}

/// Todo lo de TCP del servicio.
pub struct TablaTcp {
    pub conexiones: Vec<SocketTcp>,
    pub escuchas: Vec<Escucha>,
    pub siguiente: u32,
    pub azar: AzarSeguro,
    secretos: Secretos,
    contador_puertos: u32,
    desafios: Cubeta,
    rst: Cubeta,
    /// Se está atendiendo una tanda de tramas: los datos se pasan a los canales al final.
    juntando: bool,
    /// Las conexiones de la tanda con datos todavía sin pasar.
    por_entregar: Vec<u32>,
    pub est: EstadisticasTcp,
}

impl TablaTcp {
    pub fn nueva(ahora: i64) -> TablaTcp {
        let mut azar = AzarSeguro::nuevo(ahora);
        let secretos = Secretos { isn: azar.clave(), marcas: azar.clave(), puertos: azar.clave(), cookies: azar.clave() };
        let contador_puertos = azar.u32();
        TablaTcp {
            conexiones: Vec::new(),
            escuchas: Vec::new(),
            siguiente: 1,
            azar,
            secretos,
            contador_puertos,
            desafios: Cubeta::nueva(200, 100),
            rst: Cubeta::nueva(200, 100),
            juntando: false,
            por_entregar: Vec::new(),
            est: EstadisticasTcp::default(),
        }
    }

    /// Un id libre (cabe en los 16 bits bajos de la clave del puerto).
    fn id_nuevo(&mut self) -> Option<u32> {
        for _ in 0..65535 {
            let id = self.siguiente;
            self.siguiente = if id >= 65535 { 1 } else { id + 1 };
            if !self.conexiones.iter().any(|c| c.id == id) && !self.escuchas.iter().any(|e| e.id == id) {
                return Some(id);
            }
        }
        None
    }

    fn posicion(&self, id: u32) -> Option<usize> {
        self.conexiones.iter().position(|c| c.id == id)
    }

    fn total(&self) -> usize {
        self.conexiones.len() + self.escuchas.len()
    }
}

fn tupla(local: &DirIp, pl: u16, remoto: &DirIp, pr: u16) -> [u8; 36] {
    let mut t = [0u8; 36];
    t[0..16].copy_from_slice(&local.bytes16());
    t[16..32].copy_from_slice(&remoto.bytes16());
    t[32..34].copy_from_slice(&pl.to_be_bytes());
    t[34..36].copy_from_slice(&pr.to_be_bytes());
    t
}

fn familia_de(d: &DirIp) -> u16 {
    match d {
        DirIp::V4(_) => familia::IPV4,
        DirIp::V6(_) => familia::IPV6,
    }
}

/// `true` si dos familias de escucha (0 = las dos) se tocan.
fn familias_se_tocan(a: u16, b: u16) -> bool {
    a == 0 || b == 0 || a == b
}

/// `true` si el puerto que escucha atiende a conexiones que llegan a `local`.
fn escucha_atiende(e: &Escucha, local: &DirIp) -> bool {
    (e.familia == 0 || e.familia == familia_de(local)) && (e.local == [0; 16] || e.local == local.bytes16())
}

fn escribir_tcp(canal: &Canal, tipo: u16, valor: u32, datos: &[u8]) -> Result<(), Error> {
    let cab = CabeceraTcp { tipo, _relleno: 0, valor };
    let mut msg = Vec::with_capacity(size_of::<CabeceraTcp>() + datos.len());
    msg.extend_from_slice(bytes_de(&cab));
    msg.extend_from_slice(datos);
    canal.escribir(&msg)
}

impl Servicio {
    // --- Utilidades ---------------------------------------------------------------------------

    fn posicion_tcp(&self, id: u32) -> Option<usize> {
        self.tcp.posicion(id)
    }

    fn numero_inicial(&self, local: &DirIp, pl: u16, remoto: &DirIp, pr: u16, ahora: i64) -> u32 {
        let h = siphash24(&self.tcp.secretos.isn, &tupla(local, pl, remoto, pr)) as u32;
        // RFC 6528: ISN = M + F(…), con M un reloj de 4 µs.
        h.wrapping_add((ahora / 4000) as u32)
    }

    fn desplazamiento_marcas(&self, local: &DirIp, remoto: &DirIp) -> u32 {
        let mut m = [0u8; 32];
        m[0..16].copy_from_slice(&local.bytes16());
        m[16..32].copy_from_slice(&remoto.bytes16());
        siphash24(&self.tcp.secretos.marcas, &m) as u32
    }

    /// El MTU del enlace por el que se llega a `remoto`: lo más que puede entrar
    /// en un paquete, sin importar lo que se sepa del camino de ida.
    fn mtu_enlace(&self, idx: usize, remoto: &DirIp) -> usize {
        match remoto {
            DirIp::V4(_) => usize::from(self.interfaces[idx].mtu),
            DirIp::V6(_) => self.mtu_enlace6(idx),
        }
    }

    /// El MTU que se sabe para llegar a `remoto` por la interfaz `idx`.
    fn mtu_conocido(&self, idx: usize, remoto: &DirIp) -> usize {
        let mut base = self.mtu_enlace(idx, remoto);
        let ahora = monotonico();
        match remoto {
            DirIp::V4(r) => {
                if let Some(e) = self.mtu_caminos.iter().find(|e| e.destino == *r && e.expira > ahora) {
                    base = base.min(usize::from(e.mtu));
                }
            }
            DirIp::V6(r) => {
                if let Some(e) = self.mtu_caminos6.iter().find(|e| e.destino == *r && e.expira > ahora) {
                    base = base.min(e.mtu);
                }
            }
        }
        base
    }

    fn parametros_tcp(&self, local: &DirIp, remoto: &DirIp, idx: usize, opciones: u32) -> Parametros {
        let mtu = self.mtu_conocido(idx, remoto);
        Parametros {
            mtu,
            mtu_enlace: self.mtu_enlace(idx, remoto),
            cabecera_ip: remoto.cabecera_ip(),
            bufer_envio: BUFER_POR_OMISION,
            bufer_recepcion: BUFER_RECEPCION_POR_OMISION,
            sin_retraso: opciones & opciones_tcp::SIN_RETRASO != 0,
            keepalive: if opciones & opciones_tcp::KEEPALIVE != 0 { Some(KEEPALIVE_OMISION) } else { None },
            desplazamiento_marcas: self.desplazamiento_marcas(local, remoto),
            ecn: opciones & opciones_tcp::ECN != 0,
            sondeo_mtu: opciones & opciones_tcp::SIN_SONDEO_MTU == 0,
        }
    }

    /// `true` si la dirección es de esta máquina.
    fn es_propia(&self, d: &DirIp) -> bool {
        match d {
            DirIp::V4(a) => self.es_local(a),
            DirIp::V6(a) => self.es_local6(a),
        }
    }

    /// La interfaz de una dirección de enlace local de IPv6 de un paquete que llegó por `idx`
    /// (0 para el resto).
    fn ambito_en(&self, idx: usize, d: &DirIp) -> u32 {
        match d {
            DirIp::V6(a) if es_enlace_local(a) => self.interfaces[idx].id,
            _ => 0,
        }
    }

    /// El id de la interfaz que tiene la dirección propia `local`, si `remoto` es de enlace local
    /// de IPv6 (0 en cualquier otro caso).
    fn ambito_de_origen(&self, local: &DirIp, remoto: &DirIp) -> u32 {
        match (local, remoto) {
            (DirIp::V6(l), DirIp::V6(r)) if es_enlace_local(r) => {
                self.interfaces.iter().find(|i| i.v6.buscar(l).is_some()).map_or(0, |i| i.id)
            }
            _ => 0,
        }
    }

    /// La interfaz y el salto para llegar a `destino` de cualquiera de las dos familias.
    fn ruta_ip(&self, destino: &DirIp, ambito: u32) -> Result<(usize, DirIp), u32> {
        match destino {
            DirIp::V4(d) => self.ruta_para(*d, 0).map(|(i, s)| (i, DirIp::V4(s))),
            DirIp::V6(d) => self.ruta6_para(d, ambito, 0).map(|(i, s)| (i, DirIp::V6(s))),
        }
    }

    /// La interfaz y la dirección propia con que se llega a `destino`.
    fn tcp_ruta(&self, destino: &DirIp, ambito: u32) -> Result<(usize, DirIp), u32> {
        match destino {
            DirIp::V4(d) => {
                let (idx, _) = self.ruta_para(*d, 0)?;
                if self.es_local(d) {
                    return Ok((idx, *destino));
                }
                let propia = self.interfaces[idx].config.as_ref().map(|c| c.direccion).ok_or(motivo::SIN_DIRECCION)?;
                Ok((idx, DirIp::V4(propia)))
            }
            DirIp::V6(d) => {
                let (idx, _) = self.ruta6_para(d, ambito, 0)?;
                let origen = self.origen6_para(idx, d).ok_or(motivo::SIN_DIRECCION)?;
                // Con solo una dirección de enlace local no se sale a lo global.
                if ambito_de(&origen) < ambito_de(d) && !matches!(self.interfaces[idx].medio, crate::servicio::Medio::Bucle) {
                    return Err(motivo::SIN_DIRECCION);
                }
                Ok((idx, DirIp::V6(origen)))
            }
        }
    }

    /// Un puerto efímero que no tenga ya esa conexión (RFC 6056, algoritmo 3).
    fn puerto_tcp_efimero(&mut self, local: DirIp, remoto: DirIp, pr: u16) -> Option<u16> {
        let base = siphash24(&self.tcp.secretos.puertos, &tupla(&local, 0, &remoto, pr)) as u32;
        for k in 0..16384u32 {
            let p = 49152 + (base.wrapping_add(self.tcp.contador_puertos).wrapping_add(k) % 16384) as u16;
            if !self.tuplas_ocupada(&local, p, &remoto, pr) && !self.escuchando_en(&local, p) {
                self.tcp.contador_puertos = self.tcp.contador_puertos.wrapping_add(k + 1);
                return Some(p);
            }
        }
        None
    }

    fn tuplas_ocupada(&self, local: &DirIp, pl: u16, remoto: &DirIp, pr: u16) -> bool {
        self.tcp.conexiones.iter().any(|c| c.tcb.local == *local && c.tcb.puerto_local == pl && c.tcb.remoto == *remoto && c.tcb.puerto_remoto == pr)
    }

    fn escuchando_en(&self, local: &DirIp, puerto: u16) -> bool {
        self.tcp.escuchas.iter().any(|e| e.puerto == puerto && escucha_atiende(e, local))
    }

    fn buscar_conexion(&self, local: &DirIp, pl: u16, remoto: &DirIp, pr: u16) -> Option<u32> {
        self.tcp
            .conexiones
            .iter()
            .find(|c| c.tcb.puerto_local == pl && c.tcb.puerto_remoto == pr && c.tcb.local == *local && c.tcb.remoto == *remoto)
            .map(|c| c.id)
    }

    fn buscar_escucha(&self, local: &DirIp, puerto: u16) -> Option<usize> {
        let exacta = self.tcp.escuchas.iter().position(|e| e.puerto == puerto && e.local != [0; 16] && escucha_atiende(e, local));
        exacta.or_else(|| self.tcp.escuchas.iter().position(|e| e.puerto == puerto && e.local == [0; 16] && escucha_atiende(e, local)))
    }

    // --- Enviar -------------------------------------------------------------------------------

    /// Arma el paquete IP de un segmento y lo envía.
    fn enviar_segmento(&mut self, local: DirIp, remoto: DirIp, seg: &SegmentoTcp, origen: Origen) -> Result<(), u32> {
        let carga = construir_tcp(|largo| suma_pseudocabecera_ip(&local, &remoto, protocolo_ip::TCP, largo), seg);
        match (local, remoto) {
            (DirIp::V4(l), DirIp::V4(r)) => {
                let (idx, salto) = self.ruta_para(r, 0)?;
                // ECT(0) en los datos nuevos de una conexión con ECN (RFC 3168 5).
                self.enviar_paquete_tos(idx, salto, false, l, r, protocolo_ip::TCP, &carga, true, if seg.ect { ECT0 } else { 0 }, origen)
            }
            (DirIp::V6(l), DirIp::V6(r)) => {
                let ambito = self.ambito_de_origen(&local, &remoto);
                let (idx, salto) = self.ruta6_para(&r, ambito, 0)?;
                self.enviar_paquete6(idx, salto, l, r, proto6::TCP, &carga, if seg.ect { ECT0 } else { 0 }, true, origen)
            }
            _ => Err(motivo::FAMILIA_INCOMPATIBLE),
        }
    }

    /// Manda lo que la conexión tenga por enviar.
    pub fn tcp_transmitir(&mut self, id: u32) {
        let ahora = monotonico();
        let Some(pos) = self.posicion_tcp(id) else { return };
        let mut segmentos: Vec<SegmentoTcp> = Vec::new();
        self.tcp.conexiones[pos].tcb.salida(ahora, &mut segmentos);
        let (local, remoto) = (self.tcp.conexiones[pos].tcb.local, self.tcp.conexiones[pos].tcb.remoto);
        // Lo que el sondeo de MTU de la conexión aprendió (por una sonda que llegó o
        // por un agujero negro) se recuerda por destino para las conexiones que vengan.
        if let Some(mtu) = self.tcp.conexiones[pos].tcb.tomar_mtu_aprendido() {
            match remoto {
                DirIp::V4(r) => self.recordar_mtu(r, mtu.min(usize::from(u16::MAX)) as u16),
                DirIp::V6(r) => self.recordar_mtu6(r, mtu),
            }
        }
        for seg in segmentos {
            // Un segmento que no sale (cola llena, sin ARP todavía…) cuenta como
            // perdido: TCP lo retransmite.
            let _ = self.enviar_segmento(local, remoto, &seg, Origen::Tcp(id));
        }
    }

    /// Un paquete de una conexión no pudo salir y el servicio sabe por qué.
    pub fn tcp_fallo_de_envio(&mut self, id: u32, m: u32) {
        let Some(pos) = self.posicion_tcp(id) else { return };
        if self.tcp.conexiones[pos].tcb.estado == Estado::SynEnviado {
            self.tcp.conexiones[pos].tcb.fallo_de_envio_al_abrir(m);
            self.tcp_despues(id);
        }
    }

    // --- Recibir ------------------------------------------------------------------------------

    /// Llegó un paquete TCP (completo, ya reensamblado).
    pub fn tcp_recibido_ip(&mut self, idx: usize, ip: &PaqueteIp<'_>) {
        // Solo a direcciones propias, de uno a uno: ni difusión ni grupo.
        let de_uno = match (&ip.origen, &ip.destino) {
            (DirIp::V4(o), DirIp::V4(d)) => !(*d == [255; 4] || d[0] >= 224 || o[0] >= 224 || *o == [0; 4] || *o == [255; 4]),
            (DirIp::V6(o), DirIp::V6(d)) => !es_multicast(o) && !es_no_especificada(o) && !es_multicast(d),
            _ => false,
        };
        if !de_uno || !self.es_propia(&ip.destino) {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        let seg = match leer_tcp_dir(&ip.origen, &ip.destino, ip.carga) {
            Ok(s) => s,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                self.tcp.est.descartados += 1;
                return;
            }
        };
        self.tcp.est.segmentos_rx += 1;
        let ahora = monotonico();
        if let Some(id) = self.buscar_conexion(&ip.destino, seg.puerto_destino, &ip.origen, seg.puerto_origen) {
            let pos = self.posicion_tcp(id).unwrap_or(0);
            let reabre = {
                let t = &self.tcp.conexiones[pos].tcb;
                t.estado == Estado::EsperaTiempo
                    && seg.banderas & (bt::SYN | bt::ACK | bt::RST) == bt::SYN
                    && t.admite_reapertura(seg.seq, seg.opciones.marca.map(|m| m.0))
            };
            if reabre {
                // RFC 9293 3.6.1 y RFC 6191: la conexión vieja se va y este SYN es una nueva.
                self.quitar_tcp(id);
                self.tcp.est.reaperturas += 1;
                self.tcp_sin_conexion(idx, ip, &seg, ahora);
                return;
            }
            self.tcp.conexiones[pos].tcb.entrada_con_ecn(&seg, ahora, ip.ecn);
            self.tcp_despues(id);
            return;
        }
        self.tcp_sin_conexion(idx, ip, &seg, ahora);
    }

    /// Un segmento que no es de ninguna conexión: lo recibe un puerto que escucha, o se reinicia.
    fn tcp_sin_conexion(&mut self, idx: usize, ip: &PaqueteIp<'_>, seg: &Tcp<'_>, ahora: i64) {
        if seg.banderas & bt::RST != 0 {
            return;
        }
        let Some(lpos) = self.buscar_escucha(&ip.destino, seg.puerto_destino) else {
            self.tcp_reiniciar(ip, seg, ahora);
            return;
        };
        let lid = self.tcp.escuchas[lpos].id;
        let syn = seg.banderas & bt::SYN != 0;
        let ack = seg.banderas & bt::ACK != 0;
        if syn && !ack {
            if seg.banderas & bt::FIN != 0 {
                self.tcp.est.descartados += 1;
                return;
            }
            self.tcp_syn(idx, lid, ip, seg, ahora);
        } else if ack && !syn {
            self.tcp_ack_con_cookie(idx, lid, ip, seg, ahora);
        } else if ack && syn {
            // Un SYN-ACK que nadie esperaba: se reinicia.
            self.tcp_reiniciar(ip, seg, ahora);
        }
    }

    /// RST para un segmento que no tiene conexión (RFC 9293 3.10.7.1), con límite de frecuencia.
    fn tcp_reiniciar(&mut self, ip: &PaqueteIp<'_>, seg: &Tcp<'_>, ahora: i64) {
        if seg.banderas & bt::RST != 0 {
            return;
        }
        if !self.tcp.rst.tomar(ahora) {
            self.tcp.est.rst_limitados += 1;
            return;
        }
        let largo = seg.carga.len() as u32 + u32::from(seg.banderas & bt::SYN != 0) + u32::from(seg.banderas & bt::FIN != 0);
        let rst = if seg.banderas & bt::ACK != 0 {
            SegmentoTcp { puerto_origen: seg.puerto_destino, puerto_destino: seg.puerto_origen, seq: seg.ack, banderas: bt::RST, ..SegmentoTcp::default() }
        } else {
            SegmentoTcp {
                puerto_origen: seg.puerto_destino,
                puerto_destino: seg.puerto_origen,
                seq: 0,
                ack: seg.seq.wrapping_add(largo),
                banderas: bt::RST | bt::ACK,
                ..SegmentoTcp::default()
            }
        };
        self.tcp.est.rst_enviados += 1;
        let _ = self.enviar_segmento(ip.destino, ip.origen, &rst, Origen::Ninguno);
    }

    /// Un SYN a un puerto que escucha.
    fn tcp_syn(&mut self, idx: usize, lid: u32, ip: &PaqueteIp<'_>, seg: &Tcp<'_>, ahora: i64) {
        let lpos = self.tcp.escuchas.iter().position(|e| e.id == lid).unwrap_or(0);
        let (cola_max, opciones, listas) = {
            let e = &self.tcp.escuchas[lpos];
            (e.cola_max, e.opciones, e.listas.len())
        };
        let embrionarias = self.tcp.conexiones.iter().filter(|c| c.escucha == lid && c.fase == Fase::Embrionaria).count();
        // La cola de aceptar llena: se descarta y el otro reintenta (como Linux).
        if listas >= cola_max {
            self.tcp.est.syn_descartados += 1;
            return;
        }
        if self.tcp.total() >= MAX_SOCKETS_TCP || embrionarias >= MAX_EMBRIONARIAS {
            self.tcp_syn_cookie(idx, ip, seg, ahora);
            return;
        }
        let Ok((ridx, _)) = self.ruta_ip(&ip.origen, self.ambito_en(idx, &ip.origen)) else {
            self.tcp.est.syn_descartados += 1;
            return;
        };
        let params = self.parametros_tcp(&ip.destino, &ip.origen, ridx, opciones);
        let iss = self.numero_inicial(&ip.destino, seg.puerto_destino, &ip.origen, seg.puerto_origen, ahora);
        let Some(id) = self.tcp.id_nuevo() else { return };
        let mut tcb = Tcb::abrir_pasivo(
            ip.destino,
            seg.puerto_destino,
            ip.origen,
            seg.puerto_origen,
            iss,
            seg.seq,
            seg.ventana,
            &seg.opciones,
            &params,
            ahora,
        );
        tcb.negociar_ecn_pasivo(seg.banderas);
        self.tcp.conexiones.push(SocketTcp {
            id,
            tcb,
            canal: None,
            dueno: 0,
            fase: Fase::Embrionaria,
            escucha: lid,
            conectando: None,
            escribible_pendiente: false,
            fin_entregado: false,
            error_entregado: false,
            cerrada_entregada: false,
            cerrar_al_vaciar: false,
        });
        self.tcp_despues(id);
    }

    // --- Cookies de SYN -------------------------------------------------------------------------

    fn cookie_mac(&self, local: &DirIp, pl: u16, remoto: &DirIp, pr: u16, irs: u32, periodo: u32, datos: u8) -> u32 {
        let mut m = [0u8; 42];
        m[0..36].copy_from_slice(&tupla(local, pl, remoto, pr));
        m[36..40].copy_from_slice(&irs.to_be_bytes());
        m[40] = periodo as u8;
        m[41] = datos;
        (siphash24(&self.tcp.secretos.cookies, &m) & 0x00ff_ffff) as u32
    }

    fn periodo_cookie(ahora: i64) -> u32 {
        ((ahora / PERIODO_COOKIE) as u32) & 0xf
    }

    /// El SYN-ACK de una cookie, sin guardar nada: el número de secuencia
    /// lleva el periodo, el MSS (3 bits) y SACK (1 bit) más una firma de 24
    /// bits; la escala de ventana va en la marca de tiempo (si el otro la
    /// ofreció) y vuelve en el eco.
    fn tcp_syn_cookie(&mut self, idx: usize, ip: &PaqueteIp<'_>, seg: &Tcp<'_>, ahora: i64) {
        let Ok((ridx, _)) = self.tcp_ruta(&ip.origen, self.ambito_en(idx, &ip.origen)) else { return };
        let mtu = self.mtu_enlace(ridx, &ip.origen);
        let mss_local = (mtu.saturating_sub(ip.destino.cabecera_ip() + 20)).clamp(88, 65535) as u16;
        let mss_otro = seg.opciones.mss.unwrap_or(536);
        let indice = MSS_COOKIE.iter().rposition(|m| *m <= mss_otro).unwrap_or(0) as u8;
        let sack = seg.opciones.sack_permitido;
        let datos = (indice << 1) | u8::from(sack);
        let periodo = Self::periodo_cookie(ahora);
        let mac = self.cookie_mac(&ip.destino, seg.puerto_destino, &ip.origen, seg.puerto_origen, seg.seq, periodo, datos);
        let iss = (periodo << 28) | (u32::from(datos) << 24) | mac;
        let mut opc = OpcionesTcp { mss: Some(mss_local), sack_permitido: sack, ..OpcionesTcp::default() };
        if let Some((val, _)) = seg.opciones.marca {
            // La escala del otro va en los 5 bits bajos de nuestra marca de tiempo.
            let (ofrece, w) = match seg.opciones.escala {
                Some(w) => (1u32, u32::from(w.min(14))),
                None => (0, 0),
            };
            let reloj = ((ahora / 1_000_000) as u32) & !0x1f;
            opc.marca = Some((reloj | (ofrece << 4) | w, val));
            if ofrece == 1 {
                opc.escala = Some(crate::tcp::escala_de_recepcion(BUFER_RECEPCION_POR_OMISION));
            }
        }
        let sg = SegmentoTcp {
            puerto_origen: seg.puerto_destino,
            puerto_destino: seg.puerto_origen,
            seq: iss,
            ack: seg.seq.wrapping_add(1),
            banderas: bt::SYN | bt::ACK,
            ventana: 65535.min(BUFER_RECEPCION_POR_OMISION as u32) as u16,
            opciones: opc,
            carga: Vec::new(),
            ect: false,
        };
        let _ = idx;
        self.tcp.est.cookies_enviadas += 1;
        let _ = self.enviar_segmento(ip.destino, ip.origen, &sg, Origen::Ninguno);
    }

    /// Un ACK a un puerto que escucha y sin conexión: si trae una cookie válida, nace la conexión.
    fn tcp_ack_con_cookie(&mut self, idx: usize, lid: u32, ip: &PaqueteIp<'_>, seg: &Tcp<'_>, ahora: i64) {
        let cookie = seg.ack.wrapping_sub(1);
        let irs = seg.seq.wrapping_sub(1);
        let periodo = (cookie >> 28) & 0xf;
        let datos = ((cookie >> 24) & 0xf) as u8;
        let actual = Self::periodo_cookie(ahora);
        let valido_tiempo = periodo == actual || periodo == (actual.wrapping_sub(1) & 0xf);
        let firma = cookie & 0x00ff_ffff;
        let esperado = self.cookie_mac(&ip.destino, seg.puerto_destino, &ip.origen, seg.puerto_origen, irs, periodo, datos);
        if !valido_tiempo || firma != esperado {
            self.tcp.est.cookies_invalidas += 1;
            self.tcp_reiniciar(ip, seg, ahora);
            return;
        }
        let lpos = match self.tcp.escuchas.iter().position(|e| e.id == lid) {
            Some(p) => p,
            None => return,
        };
        if self.tcp.escuchas[lpos].listas.len() >= self.tcp.escuchas[lpos].cola_max || self.tcp.total() >= MAX_SOCKETS_TCP {
            self.tcp.est.syn_descartados += 1;
            return;
        }
        self.tcp.est.cookies_validas += 1;
        let opciones = self.tcp.escuchas[lpos].opciones;
        let mut opc = OpcionesTcp {
            mss: Some(MSS_COOKIE[usize::from(datos >> 1) & 7]),
            sack_permitido: datos & 1 != 0,
            ..OpcionesTcp::default()
        };
        if let Some((val, eco)) = seg.opciones.marca {
            opc.marca = Some((val, eco));
            if eco & 0x10 != 0 {
                opc.escala = Some((eco & 0xf).min(14) as u8);
            }
        }
        let (ridx, _) = self.ruta_ip(&ip.origen, self.ambito_en(idx, &ip.origen)).unwrap_or((idx, ip.origen));
        let params = self.parametros_tcp(&ip.destino, &ip.origen, ridx, opciones);
        let Some(id) = self.tcp.id_nuevo() else { return };
        let mut tcb = Tcb::abrir_con_cookie(
            ip.destino,
            seg.puerto_destino,
            ip.origen,
            seg.puerto_origen,
            cookie,
            seg.seq,
            &opc,
            &params,
            ahora,
        );
        // Lo que más tarde trae este ACK (datos, FIN) lo procesa la conexión ya nacida.
        tcb.entrada(seg, ahora);
        self.tcp.conexiones.push(SocketTcp {
            id,
            tcb,
            canal: None,
            dueno: 0,
            fase: Fase::Embrionaria,
            escucha: lid,
            conectando: None,
            escribible_pendiente: false,
            fin_entregado: false,
            error_entregado: false,
            cerrada_entregada: false,
            cerrar_al_vaciar: false,
        });
        self.tcp_despues(id);
    }

    // --- Después de cada cosa que pasa en una conexión --------------------------------------------

    /// Lo que sigue a un segmento recibido, un plazo o una orden: el ACK de
    /// desafío (si el límite lo deja), lo que haya que enviar, y los avisos de
    /// lo que pasó (establecida, datos, cierre…).
    pub fn tcp_despues(&mut self, id: u32) {
        let ahora = monotonico();
        let Some(pos) = self.posicion_tcp(id) else { return };
        let desafio = core::mem::take(&mut self.tcp.conexiones[pos].tcb.desafio);
        if desafio {
            if self.tcp.desafios.tomar(ahora) {
                self.tcp.est.desafios_enviados += 1;
                self.tcp.conexiones[pos].tcb.pedir_ack();
            } else {
                self.tcp.est.desafios_limitados += 1;
            }
        }
        self.tcp_transmitir(id);
        let Some(pos) = self.posicion_tcp(id) else { return };
        let eventos = self.tcp.conexiones[pos].tcb.tomar_eventos();
        if eventos & ev::ESTABLECIDA != 0 {
            self.tcp_establecida(id);
        }
        let de_estado = eventos & (ev::FIN | ev::RESET | ev::ERROR | ev::CERRADA | ev::ESTABLECIDA) != 0;
        if de_estado || (eventos & ev::DATOS != 0 && !self.aplazar_entrega(id)) {
            self.entregar_tcp(id);
        }
        if eventos & ev::ESPACIO != 0 {
            self.leer_tcp_canal(id);
        }
        self.tcp_limpiar(id);
    }

    /// Empieza una tanda de tramas: lo que llegue a una conexión se junta y va
    /// en menos mensajes a su canal, que despiertan menos veces al cliente. Los
    /// ACK salen igual, segmento a segmento. Cierra con `tcp_entregar_juntado`.
    pub fn tcp_juntar(&mut self) {
        self.tcp.juntando = true;
    }

    /// Termina la tanda y pasa a los canales lo que quedó junto.
    pub fn tcp_entregar_juntado(&mut self) {
        self.tcp.juntando = false;
        for id in core::mem::take(&mut self.tcp.por_entregar) {
            self.entregar_tcp(id);
        }
    }

    /// `true` si los datos de `id` esperan al final de la tanda: solo mientras
    /// no llenen un mensaje entero.
    fn aplazar_entrega(&mut self, id: u32) -> bool {
        if !self.tcp.juntando {
            return false;
        }
        let Some(pos) = self.posicion_tcp(id) else { return false };
        if self.tcp.conexiones[pos].tcb.datos_pendientes() >= MAX_DATOS_TCP {
            return false;
        }
        if !self.tcp.por_entregar.contains(&id) {
            self.tcp.por_entregar.push(id);
        }
        true
    }

    /// La conexión se estableció: pasa a la cola de aceptar de su puerto o responde a `CONECTAR_TCP`.
    fn tcp_establecida(&mut self, id: u32) {
        let Some(pos) = self.posicion_tcp(id) else { return };
        let (fase, lid, conectando) = {
            let c = &self.tcp.conexiones[pos];
            (c.fase, c.escucha, c.conectando)
        };
        if fase == Fase::Embrionaria {
            self.tcp.conexiones[pos].fase = Fase::EnCola;
            self.encolar_conexion(lid, id);
        } else if conectando.is_some() {
            self.completar_conexion(id);
        }
    }

    /// Una conexión establecida entra a la cola de su puerto: la toma quien espera, o espera.
    fn encolar_conexion(&mut self, lid: u32, id: u32) {
        let Some(lpos) = self.tcp.escuchas.iter().position(|e| e.id == lid) else {
            // Su puerto se cerró mientras tanto.
            if let Some(pos) = self.posicion_tcp(id) {
                self.tcp.conexiones[pos].tcb.abortar();
            }
            self.tcp_transmitir(id);
            self.quitar_tcp(id);
            return;
        };
        match self.tcp.escuchas[lpos].esperas.pop_front() {
            Some(espera) => self.aceptar_para(espera, lid, id),
            None => {
                self.tcp.escuchas[lpos].listas.push_back(id);
                self.avisar_entrante(lid);
            }
        }
    }

    fn avisar_entrante(&mut self, lid: u32) {
        let Some(e) = self.tcp.escuchas.iter_mut().find(|e| e.id == lid) else { return };
        if e.armada && escribir_tcp(&e.canal, tipo_tcp::ENTRANTE, 0, &[]).is_ok() {
            e.armada = false;
        }
    }

    /// Le da su canal a una conexión que ya tiene dueño; la `Salida` es la respuesta de aceptar o conectar.
    fn abrir_canal_tcp(&mut self, id: u32, dueno: u64) -> Result<Salida, u32> {
        let pos = self.posicion_tcp(id).ok_or(motivo::SOCKET_INEXISTENTE)?;
        let (nuestro, suyo) = Canal::crear().map_err(|_| motivo::LIMITE)?;
        self.puerto
            .observar(&nuestro, BASE_TCP + u64::from(id), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::ACTIVIDAD)
            .map_err(|_| motivo::LIMITE)?;
        let (local, remoto) = (self.tcp.conexiones[pos].tcb.local, self.tcp.conexiones[pos].tcb.remoto);
        let ambito = self.ambito_de_origen(&local, &remoto);
        let c = &mut self.tcp.conexiones[pos];
        c.canal = Some(nuestro);
        c.dueno = dueno;
        c.fase = Fase::Aceptada;
        c.conectando = None;
        let info = InfoConexionTcp {
            local: DireccionSocket::de_dir(c.tcb.local, c.tcb.puerto_local, ambito),
            remoto: DireccionSocket::de_dir(c.tcb.remoto, c.tcb.puerto_remoto, ambito),
        };
        Ok(Salida {
            respuesta: Respuesta { a: u64::from(id), b: u64::from(c.tcb.puerto_local), ..Respuesta::default() },
            cuerpo: bytes_de(&info).to_vec(),
            manijas: alloc::vec![suyo.en_manija()],
        })
    }

    /// Entrega una conexión a quien esperaba en `ACEPTAR_TCP`.
    fn aceptar_para(&mut self, espera: EsperaTcp, lid: u32, id: u32) {
        match self.abrir_canal_tcp(id, espera.conexion) {
            Ok(salida) => {
                self.responder(espera.conexion, espera.peticion, salida);
                self.entregar_tcp(id);
                self.leer_tcp_canal(id);
            }
            Err(m) => {
                self.responder_fallo(espera.conexion, espera.peticion, Fallo::Motivo(m));
                if let Some(pos) = self.posicion_tcp(id) {
                    self.tcp.conexiones[pos].tcb.abortar();
                }
                self.tcp_transmitir(id);
                self.quitar_tcp(id);
            }
        }
        if let Some(e) = self.tcp.escuchas.iter_mut().find(|e| e.id == lid) {
            e.armada = e.listas.is_empty();
        }
    }

    /// La conexión que salía quedó establecida: responde a `CONECTAR_TCP`.
    fn completar_conexion(&mut self, id: u32) {
        let Some(pos) = self.posicion_tcp(id) else { return };
        let Some(espera) = self.tcp.conexiones[pos].conectando else { return };
        match self.abrir_canal_tcp(id, espera.conexion) {
            Ok(salida) => self.responder(espera.conexion, espera.peticion, salida),
            Err(m) => {
                self.responder_fallo(espera.conexion, espera.peticion, Fallo::Motivo(m));
                if let Some(pos) = self.posicion_tcp(id) {
                    self.tcp.conexiones[pos].tcb.abortar();
                }
                self.tcp_transmitir(id);
                self.quitar_tcp(id);
            }
        }
    }

    /// Quita lo que ya no tiene razón de estar: la conexión que se cerró sin dueño o sin haberse abierto.
    fn tcp_limpiar(&mut self, id: u32) {
        let Some(pos) = self.posicion_tcp(id) else { return };
        let (estado, fase, conectando, error) = {
            let c = &self.tcp.conexiones[pos];
            (c.tcb.estado, c.fase, c.conectando, c.tcb.error)
        };
        if estado != Estado::Cerrada {
            return;
        }
        match fase {
            Fase::Embrionaria | Fase::Huerfana => self.quitar_tcp(id),
            Fase::Aceptada => {
                if let Some(espera) = conectando {
                    let m = if error != 0 { error } else { motivo::CONEXION_RECHAZADA };
                    self.responder_fallo(espera.conexion, espera.peticion, Fallo::Motivo(m));
                    self.quitar_tcp(id);
                }
            }
            Fase::EnCola => {}
        }
    }

    /// Saca una conexión de la tabla y de todo lo que la nombra.
    pub fn quitar_tcp(&mut self, id: u32) {
        let _ = self.puerto.cancelar_espera(BASE_TCP + u64::from(id));
        let _ = self.puerto.cancelar_espera(BASE_TCP_ESCRIBIBLE + u64::from(id));
        self.tcp.conexiones.retain(|c| c.id != id);
        for e in self.tcp.escuchas.iter_mut() {
            e.listas.retain(|x| *x != id);
        }
    }

    // --- Hacia y desde el cliente ----------------------------------------------------------------

    /// Pasa al canal del cliente lo que la conexión recibió: datos, FIN, error y cierre, en ese orden.
    pub fn entregar_tcp(&mut self, id: u32) {
        let mut consumido = false;
        loop {
            let Some(pos) = self.posicion_tcp(id) else { break };
            let c = &mut self.tcp.conexiones[pos];
            let Some(canal) = c.canal.as_ref() else { break };
            let resultado = if c.tcb.datos_pendientes() > 0 {
                let n = c.tcb.datos_pendientes().min(MAX_DATOS_TCP);
                let cab = CabeceraTcp { tipo: tipo_tcp::DATOS, _relleno: 0, valor: 0 };
                let mut msg = Vec::with_capacity(size_of::<CabeceraTcp>() + n);
                msg.extend_from_slice(bytes_de(&cab));
                c.tcb.ver_en(n, &mut msg);
                match canal.escribir(&msg) {
                    Ok(()) => {
                        c.tcb.consumir(n);
                        consumido = true;
                        continue;
                    }
                    Err(e) => Err(e),
                }
            } else if c.tcb.fin_leido() && !c.fin_entregado {
                let r = escribir_tcp(canal, tipo_tcp::FIN, 0, &[]);
                if r.is_ok() {
                    c.fin_entregado = true;
                    continue;
                }
                r
            } else if c.tcb.estado == Estado::Cerrada && c.tcb.error != 0 && !c.error_entregado {
                let tipo = if c.tcb.error == motivo::CONEXION_REINICIADA { tipo_tcp::RESET } else { tipo_tcp::ERROR };
                let r = escribir_tcp(canal, tipo, c.tcb.error, &[]);
                if r.is_ok() {
                    c.error_entregado = true;
                    continue;
                }
                r
            } else if matches!(c.tcb.estado, Estado::Cerrada | Estado::EsperaTiempo) && !c.cerrada_entregada {
                let r = escribir_tcp(canal, tipo_tcp::CERRADA, 0, &[]);
                if r.is_ok() {
                    c.cerrada_entregada = true;
                    continue;
                }
                r
            } else {
                Ok(())
            };
            if let Err(Error::DebeEsperar) = resultado {
                // El cliente va lento: lo que falta se queda en la conexión (su
                // ventana se cierra) y se sigue cuando el canal tenga lugar.
                if !c.escribible_pendiente
                    && self
                        .puerto
                        .observar(canal, BASE_TCP_ESCRIBIBLE + u64::from(id), senales::ESCRIBIBLE | senales::PAR_CERRADO, modo_espera::UNA_VEZ)
                        .is_ok()
                {
                    c.escribible_pendiente = true;
                }
            }
            break;
        }
        if consumido {
            self.tcp_transmitir(id);
        }
    }

    /// El canal del cliente volvió a tener lugar (o se cerró).
    pub fn tcp_escribible(&mut self, id: u32) {
        if let Some(pos) = self.posicion_tcp(id) {
            self.tcp.conexiones[pos].escribible_pendiente = false;
        }
        self.entregar_tcp(id);
        self.tcp_despues(id);
    }

    /// Lee lo que el cliente escribió en el canal y lo pasa a la conexión; solo
    /// lee cuando el búfer de envío tiene lugar para un mensaje entero.
    pub fn leer_tcp_canal(&mut self, id: u32) {
        let mut hizo = false;
        loop {
            let Some(pos) = self.posicion_tcp(id) else { return };
            let c = &mut self.tcp.conexiones[pos];
            let Some(canal) = c.canal.as_ref() else { return };
            // Contrapresión: sin lugar no se lee y el canal se llena.
            if c.tcb.puede_escribir() && c.tcb.espacio_envio() < MAX_DATOS_TCP {
                break;
            }
            match canal.leer() {
                Ok(m) => {
                    let Ok(cab) = leer::<CabeceraTcp>(&m.datos) else { continue };
                    hizo = true;
                    match cab.tipo {
                        tipo_tcp::DATOS => {
                            if c.tcb.puede_escribir() {
                                c.tcb.escribir(&m.datos[size_of::<CabeceraTcp>()..]);
                            }
                        }
                        tipo_tcp::CERRAR_ESCRITURA => c.tcb.cerrar_escritura(),
                        tipo_tcp::CERRAR_LECTURA => c.tcb.cerrar_lectura(),
                        tipo_tcp::ABORTAR => c.tcb.abortar(),
                        _ => {}
                    }
                }
                Err(Error::DebeEsperar) => {
                    if c.cerrar_al_vaciar {
                        self.soltar_tcp(id);
                        return;
                    }
                    break;
                }
                Err(Error::ParCerrado) => {
                    self.soltar_tcp(id);
                    return;
                }
                Err(e) => {
                    nv::eprintln!("red: no se pudo leer el socket TCP {}: {} ({:?})", id, e.nombre(), e);
                    break;
                }
            }
        }
        if hizo {
            self.tcp_despues(id);
        }
    }

    /// La aplicación soltó la conexión: se cierra en orden y termina sola.
    fn soltar_tcp(&mut self, id: u32) {
        let ahora = monotonico();
        let _ = self.puerto.cancelar_espera(BASE_TCP + u64::from(id));
        let _ = self.puerto.cancelar_espera(BASE_TCP_ESCRIBIBLE + u64::from(id));
        let Some(pos) = self.posicion_tcp(id) else { return };
        let c = &mut self.tcp.conexiones[pos];
        c.canal = None;
        c.escribible_pendiente = false;
        c.fase = Fase::Huerfana;
        c.tcb.huerfana(ahora);
        self.tcp_despues(id);
    }

    /// Una conexión con el servicio se cerró: lo que esperaba de ella se acaba.
    pub fn tcp_conexion_cerrada(&mut self, clave: u64) {
        for e in self.tcp.escuchas.iter_mut() {
            e.esperas.retain(|w| w.conexion != clave);
        }
        let abiertas: Vec<u32> = self.tcp.conexiones.iter().filter(|c| c.conectando.is_some_and(|w| w.conexion == clave)).map(|c| c.id).collect();
        for id in abiertas {
            if let Some(pos) = self.posicion_tcp(id) {
                self.tcp.conexiones[pos].tcb.abortar();
            }
            self.tcp_transmitir(id);
            self.quitar_tcp(id);
        }
    }

    // --- Puertos que escuchan -------------------------------------------------------------------

    /// El canal de un puerto que escucha se cerró: el puerto se cierra.
    pub fn atender_escucha(&mut self, id: u32) {
        let Some(pos) = self.tcp.escuchas.iter().position(|e| e.id == id) else { return };
        // Solo cuenta si de verdad se cerró (el canal del que escucha no recibe nada del cliente).
        loop {
            match self.tcp.escuchas[pos].canal.leer() {
                Ok(_) => continue,
                Err(Error::ParCerrado) => break,
                Err(_) => return,
            }
        }
        self.cerrar_escucha(id);
    }

    fn cerrar_escucha(&mut self, id: u32) {
        let _ = self.puerto.cancelar_espera(BASE_ESCUCHA + u64::from(id));
        let Some(pos) = self.tcp.escuchas.iter().position(|e| e.id == id) else { return };
        let e = self.tcp.escuchas.remove(pos);
        for w in e.esperas {
            self.responder_fallo(w.conexion, w.peticion, Fallo::Motivo(motivo::CERRADA));
        }
        // Lo que no se aceptó se reinicia (RFC 9293: cerrar un puerto que escucha aborta sus conexiones sin aceptar).
        let hijas: Vec<u32> = self
            .tcp
            .conexiones
            .iter()
            .filter(|c| c.escucha == id && matches!(c.fase, Fase::Embrionaria | Fase::EnCola))
            .map(|c| c.id)
            .collect();
        for h in hijas {
            if let Some(p) = self.posicion_tcp(h) {
                self.tcp.conexiones[p].tcb.abortar();
            }
            self.tcp_transmitir(h);
            self.quitar_tcp(h);
        }
    }

    // --- ICMP -------------------------------------------------------------------------------------

    fn tcp_de_icmp(&self, original: &[u8], ihl: usize) -> Option<(u32, u32)> {
        let origen = [original[12], original[13], original[14], original[15]];
        let destino = [original[16], original[17], original[18], original[19]];
        let pl = u16::from_be_bytes([original[ihl], original[ihl + 1]]);
        let pr = u16::from_be_bytes([original[ihl + 2], original[ihl + 3]]);
        let seq = u32::from_be_bytes([original[ihl + 4], original[ihl + 5], original[ihl + 6], original[ihl + 7]]);
        self.buscar_conexion(&DirIp::V4(origen), pl, &DirIp::V4(destino), pr).map(|id| (id, seq))
    }

    fn tcp_de_icmp6(&self, c: &Citado<'_>) -> Option<(u32, u32)> {
        let (pl, pr, seq) = c.tcp()?;
        self.buscar_conexion(&DirIp::V6(c.origen), pl, &DirIp::V6(c.destino), pr).map(|id| (id, seq))
    }

    /// «Paquete demasiado grande» de IPv6: el camino admite `mtu`.
    pub fn tcp_mtu_menor6(&mut self, c: &Citado<'_>, mtu: usize) {
        let Some((id, seq)) = self.tcp_de_icmp6(c) else {
            self.aprender_mtu6(c.destino, mtu);
            return;
        };
        let Some(pos) = self.posicion_tcp(id) else { return };
        // RFC 5927: solo se le cree si cita algo que está en vuelo.
        if !self.tcp.conexiones[pos].tcb.envio_en_vuelo(seq) {
            return;
        }
        self.aprender_mtu6(c.destino, mtu);
        if self.tcp.conexiones[pos].tcb.fijar_mtu(mtu.max(MTU_MINIMO6)) {
            self.tcp.est.mtu_bajado += 1;
        }
        self.tcp_despues(id);
    }

    /// Un destino, protocolo o puerto inalcanzable de IPv6 de una conexión que se está abriendo.
    pub fn tcp_inalcanzable6(&mut self, c: &Citado<'_>, tipo: u8, codigo: u8) {
        let Some((id, seq)) = self.tcp_de_icmp6(c) else { return };
        let Some(pos) = self.posicion_tcp(id) else { return };
        if !self.tcp.conexiones[pos].tcb.envio_en_vuelo(seq) {
            return;
        }
        // Prohibido (1), puerto (4) y «protocolo desconocido» (problema de parámetro, código 1): duros.
        let duro = (tipo == 1 && matches!(codigo, 1 | 4)) || (tipo == 4 && codigo == 1);
        self.tcp.conexiones[pos].tcb.inalcanzable_al_abrir(duro);
        self.tcp_despues(id);
    }

    /// «Fragmentación necesaria»: el camino admite `mtu`.
    pub fn tcp_mtu_menor(&mut self, original: &[u8], ihl: usize, mtu: u16) {
        let destino = [original[16], original[17], original[18], original[19]];
        let Some((id, seq)) = self.tcp_de_icmp(original, ihl) else {
            self.aprender_mtu(destino, mtu);
            return;
        };
        let Some(pos) = self.posicion_tcp(id) else { return };
        // RFC 5927: solo se le cree si cita algo que está en vuelo.
        if !self.tcp.conexiones[pos].tcb.envio_en_vuelo(seq) {
            return;
        }
        self.aprender_mtu(destino, mtu);
        if self.tcp.conexiones[pos].tcb.fijar_mtu(usize::from(mtu.max(crate::pila::MTU_MINIMO))) {
            self.tcp.est.mtu_bajado += 1;
        }
        self.tcp_despues(id);
    }

    /// Un destino, protocolo o puerto inalcanzable de una conexión que se está abriendo.
    pub fn tcp_inalcanzable(&mut self, original: &[u8], ihl: usize, codigo: u8) {
        let Some((id, seq)) = self.tcp_de_icmp(original, ihl) else { return };
        let Some(pos) = self.posicion_tcp(id) else { return };
        if !self.tcp.conexiones[pos].tcb.envio_en_vuelo(seq) {
            return;
        }
        // Protocolo (2), puerto (3), red o anfitrión prohibidos (9, 10, 13): duros (RFC 5461).
        let duro = matches!(codigo, 2 | 3 | 9 | 10 | 13);
        self.tcp.conexiones[pos].tcb.inalcanzable_al_abrir(duro);
        self.tcp_despues(id);
    }

    // --- Plazos -------------------------------------------------------------------------------------

    /// El instante más próximo en que TCP tiene algo que hacer.
    pub fn tcp_proximo_plazo(&self) -> Option<i64> {
        let mut m: Option<i64> = None;
        let mut con = |t: i64| {
            if t != 0 {
                m = Some(m.map_or(t, |x| x.min(t)));
            }
        };
        for c in &self.tcp.conexiones {
            con(c.tcb.proximo_plazo());
            if let Some(w) = c.conectando {
                con(w.limite);
            }
        }
        for e in &self.tcp.escuchas {
            for w in &e.esperas {
                con(w.limite);
            }
        }
        m
    }

    /// Cumple los plazos de TCP: temporizadores de cada conexión, esperas de conectar y de aceptar.
    pub fn tcp_tareas(&mut self, ahora: i64) {
        let vencidas: Vec<u32> = self
            .tcp
            .conexiones
            .iter()
            .filter(|c| {
                let t = c.tcb.proximo_plazo();
                t != 0 && t <= ahora
            })
            .map(|c| c.id)
            .collect();
        for id in vencidas {
            if let Some(pos) = self.posicion_tcp(id) {
                self.tcp.conexiones[pos].tcb.vencimientos(ahora);
            }
            self.tcp_despues(id);
        }
        // Conexiones que salen y se les acabó el plazo.
        let sin_plazo: Vec<u32> = self
            .tcp
            .conexiones
            .iter()
            .filter(|c| c.conectando.is_some_and(|w| w.limite != 0 && w.limite <= ahora))
            .map(|c| c.id)
            .collect();
        for id in sin_plazo {
            let Some(pos) = self.posicion_tcp(id) else { continue };
            let Some(w) = self.tcp.conexiones[pos].conectando else { continue };
            self.tcp.conexiones[pos].tcb.abortar();
            self.tcp_transmitir(id);
            self.quitar_tcp(id);
            self.responder_fallo(w.conexion, w.peticion, Fallo::Motivo(motivo::PLAZO_VENCIDO));
        }
        // Aceptar que se quedó sin conexión a tiempo.
        let mut vencidos: Vec<EsperaTcp> = Vec::new();
        for e in self.tcp.escuchas.iter_mut() {
            let mut k = 0;
            while k < e.esperas.len() {
                if e.esperas[k].limite != 0 && e.esperas[k].limite <= ahora {
                    if let Some(w) = e.esperas.remove(k) {
                        vencidos.push(w);
                    }
                } else {
                    k += 1;
                }
            }
            // Sin nadie esperando, el próximo aviso vuelve a salir.
            if e.esperas.is_empty() && e.listas.is_empty() {
                e.armada = true;
            }
        }
        for w in vencidos {
            self.responder_fallo(w.conexion, w.peticion, Fallo::Motivo(motivo::PLAZO_VENCIDO));
        }
        // TIME_WAIT acotado: si hay demasiadas, sale la que vence antes.
        loop {
            let en_espera: Vec<(u32, i64)> = self
                .tcp
                .conexiones
                .iter()
                .filter(|c| c.tcb.estado == Estado::EsperaTiempo)
                .map(|c| (c.id, c.tcb.proximo_plazo()))
                .collect();
            if en_espera.len() <= MAX_ESPERA_TIEMPO {
                break;
            }
            let Some((id, _)) = en_espera.iter().min_by_key(|(_, t)| *t) else { break };
            let id = *id;
            if let Some(pos) = self.posicion_tcp(id) {
                self.tcp.conexiones[pos].tcb.liberar();
            }
            self.quitar_tcp(id);
        }
    }

    // --- Operaciones ---------------------------------------------------------------------------------

    /// Lee una dirección propia pedida: (familia, dirección en 16 bytes, puerto).
    fn direccion_propia_valida(&self, d: &DireccionSocket) -> Result<(u16, [u8; 16], u16), Fallo> {
        match d.familia {
            familia::NINGUNA => Ok((0, [0; 16], d.puerto)),
            familia::IPV4 => {
                let ip = d.ip4().unwrap_or([0; 4]);
                if ip != [0; 4] && !self.es_local(&ip) {
                    return Err(Fallo::Sistema(Error::ArgumentoInvalido));
                }
                Ok((familia::IPV4, DirIp::V4(ip).bytes16(), d.puerto))
            }
            familia::IPV6 => {
                let a = d.direccion;
                if !es_no_especificada(&a) && !self.es_local6(&a) {
                    return Err(Fallo::Sistema(Error::ArgumentoInvalido));
                }
                Ok((familia::IPV6, a, d.puerto))
            }
            _ => Err(Fallo::Motivo(motivo::FAMILIA_NO_SOPORTADA)),
        }
    }

    pub fn op_escuchar_tcp(&mut self, conexion: u64, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoEscucharTcp = cuerpo_de(p)?;
        let (fam, local, mut puerto) = self.direccion_propia_valida(&cuerpo.local)?;
        if self.tcp.total() >= MAX_SOCKETS_TCP {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        if puerto == 0 {
            let mut hallado = None;
            for k in 0..16384u32 {
                let cand = 49152 + (self.tcp.azar.u32().wrapping_add(k) % 16384) as u16;
                if !self.tcp.escuchas.iter().any(|e| e.puerto == cand && familias_se_tocan(e.familia, fam)) {
                    hallado = Some(cand);
                    break;
                }
            }
            puerto = hallado.ok_or(Fallo::Motivo(motivo::SIN_PUERTOS))?;
        } else if self
            .tcp
            .escuchas
            .iter()
            .any(|e| e.puerto == puerto && familias_se_tocan(e.familia, fam) && (e.local == local || e.local == [0; 16] || local == [0; 16]))
        {
            return Err(Fallo::Motivo(motivo::PUERTO_OCUPADO));
        }
        let cola_max = if cuerpo.cola == 0 { COLA_POR_OMISION } else { (cuerpo.cola as usize).min(COLA_MAXIMA) };
        let id = self.tcp.id_nuevo().ok_or(Fallo::Motivo(motivo::LIMITE))?;
        let (nuestro, suyo) = Canal::crear()?;
        self.puerto.observar(&nuestro, BASE_ESCUCHA + u64::from(id), senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.tcp.escuchas.push(Escucha {
            id,
            canal: nuestro,
            dueno: conexion,
            puerto,
            familia: fam,
            local,
            cola_max,
            opciones: cuerpo.opciones,
            listas: VecDeque::new(),
            esperas: VecDeque::new(),
            armada: true,
        });
        Ok(Some(Salida {
            respuesta: Respuesta { a: u64::from(id), b: u64::from(puerto), ..Respuesta::default() },
            cuerpo: Vec::new(),
            manijas: alloc::vec![suyo.en_manija()],
        }))
    }

    pub fn op_aceptar_tcp(&mut self, conexion: u64, peticion: u32, socket: u32, valor: u32) -> Resultado {
        let Some(lpos) = self.tcp.escuchas.iter().position(|e| e.id == socket && e.dueno == conexion) else {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        };
        // Una conexión lista (que no se haya perdido): sale ahora.
        while let Some(id) = self.tcp.escuchas[lpos].listas.pop_front() {
            if self.posicion_tcp(id).is_none() {
                continue;
            }
            let salida = match self.abrir_canal_tcp(id, conexion) {
                Ok(s) => s,
                Err(m) => return Err(Fallo::Motivo(m)),
            };
            self.tcp.escuchas[lpos].armada = self.tcp.escuchas[lpos].listas.is_empty();
            // Lo que ya había llegado se pasa al canal después de que salga la respuesta.
            self.responder(conexion, peticion, salida);
            self.entregar_tcp(id);
            self.leer_tcp_canal(id);
            return Ok(None);
        }
        self.tcp.escuchas[lpos].armada = true;
        if valor == 0 {
            return Err(Fallo::Motivo(motivo::PLAZO_VENCIDO));
        }
        let limite = if valor == u32::MAX { 0 } else { monotonico() + i64::from(valor) * 1_000_000 };
        self.tcp.escuchas[lpos].esperas.push_back(EsperaTcp { conexion, peticion, limite });
        Ok(None)
    }

    pub fn op_conectar_tcp(&mut self, conexion: u64, peticion: u32, valor: u32, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoConectarTcp = cuerpo_de(p)?;
        let Some(remoto) = cuerpo.remoto.dir_ip() else { return Err(Fallo::Motivo(motivo::FAMILIA_NO_SOPORTADA)) };
        // Una dirección IPv4 mapeada en IPv6 es la IPv4.
        let remoto = match remoto {
            DirIp::V6(a) if es_mapeada_v4(&a) => DirIp::V4([a[12], a[13], a[14], a[15]]),
            r => r,
        };
        let pr = cuerpo.remoto.puerto;
        let invalido = match remoto {
            DirIp::V4(r) => r == [0; 4] || r == [255; 4] || r[0] >= 224,
            DirIp::V6(r) => es_no_especificada(&r) || es_multicast(&r),
        };
        if pr == 0 || invalido {
            return Err(Fallo::Sistema(Error::ArgumentoInvalido));
        }
        if self.tcp.total() >= MAX_SOCKETS_TCP {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        let (fam_pedida, local_pedida, pl_pedido) = self.direccion_propia_valida(&cuerpo.local)?;
        if fam_pedida != 0 && fam_pedida != familia_de(&remoto) {
            return Err(Fallo::Motivo(motivo::FAMILIA_INCOMPATIBLE));
        }
        let (idx, origen_ruta) = self.tcp_ruta(&remoto, cuerpo.remoto.ambito).map_err(Fallo::Motivo)?;
        // Con dirección propia pedida solo vale si es la de la ruta (o el tráfico es local).
        let local = if local_pedida != [0; 16] {
            if self.es_propia(&remoto) || local_pedida == origen_ruta.bytes16() {
                match remoto {
                    DirIp::V4(_) => DirIp::V4([local_pedida[0], local_pedida[1], local_pedida[2], local_pedida[3]]),
                    DirIp::V6(_) => DirIp::V6(local_pedida),
                }
            } else {
                return Err(Fallo::Sistema(Error::ArgumentoInvalido));
            }
        } else {
            origen_ruta
        };
        let pl = if pl_pedido != 0 {
            if self.tuplas_ocupada(&local, pl_pedido, &remoto, pr) {
                return Err(Fallo::Motivo(motivo::PUERTO_OCUPADO));
            }
            pl_pedido
        } else {
            self.puerto_tcp_efimero(local, remoto, pr).ok_or(Fallo::Motivo(motivo::SIN_PUERTOS))?
        };
        let ahora = monotonico();
        let params = self.parametros_tcp(&local, &remoto, idx, cuerpo.opciones);
        let iss = self.numero_inicial(&local, pl, &remoto, pr, ahora);
        let id = self.tcp.id_nuevo().ok_or(Fallo::Motivo(motivo::LIMITE))?;
        let tcb = Tcb::abrir_activo(local, pl, remoto, pr, iss, &params, ahora);
        let limite = match valor {
            0 => ahora + PLAZO_CONECTAR,
            u32::MAX => 0,
            ms => ahora + i64::from(ms) * 1_000_000,
        };
        self.tcp.conexiones.push(SocketTcp {
            id,
            tcb,
            canal: None,
            dueno: conexion,
            fase: Fase::Aceptada,
            escucha: 0,
            conectando: Some(EsperaTcp { conexion, peticion, limite }),
            escribible_pendiente: false,
            fin_entregado: false,
            error_entregado: false,
            cerrada_entregada: false,
            cerrar_al_vaciar: false,
        });
        self.tcp_despues(id);
        Ok(None)
    }

    fn info_tcp(&self, c: &SocketTcp) -> InfoTcp {
        let v = c.tcb.vista();
        let ambito = self.ambito_de_origen(&c.tcb.local, &c.tcb.remoto);
        InfoTcp {
            local: DireccionSocket::de_dir(c.tcb.local, c.tcb.puerto_local, ambito),
            remoto: DireccionSocket::de_dir(c.tcb.remoto, c.tcb.puerto_remoto, ambito),
            estado: v.estado,
            opciones: u8::from(v.sack) | (u8::from(v.marcas) << 1) | (u8::from(v.sin_retraso) << 2) | (u8::from(v.keepalive) << 3),
            escala_envio: v.escala_envio,
            escala_recepcion: v.escala_recepcion,
            mss: v.mss,
            cwnd: v.cwnd,
            ssthresh: v.ssthresh,
            srtt_us: v.srtt_us,
            rttvar_us: v.rttvar_us,
            rto_ms: v.rto_ms,
            ventana_envio: v.ventana_envio,
            ventana_recepcion: v.ventana_recepcion,
            en_vuelo: v.en_vuelo,
            en_cola_envio: v.en_cola_envio,
            en_cola_recepcion: v.en_cola_recepcion,
            retransmitidos: v.retransmitidos,
            vencimientos_rto: v.vencimientos_rto,
            recuperaciones: v.recuperaciones,
            _relleno: 0,
            segmentos_rx: v.segmentos_rx,
            segmentos_tx: v.segmentos_tx,
            bytes_rx: v.bytes_rx,
            bytes_tx: v.bytes_tx,
        }
    }

    /// `conexion` puede ver y afinar lo de `dueno`: es ella, o la que la abrió
    /// (por la que se piden las conexiones sin esperarlas).
    fn es_suya(&self, dueno: u64, conexion: u64) -> bool {
        dueno == conexion || self.conexiones.iter().any(|c| c.clave == dueno && c.madre == conexion)
    }

    pub fn op_estado_tcp(&mut self, conexion: u64, socket: u32) -> Resultado {
        if let Some(c) = self.tcp.conexiones.iter().find(|c| c.id == socket && self.es_suya(c.dueno, conexion) && c.fase == Fase::Aceptada) {
            let info = self.info_tcp(c);
            return Ok(Some(Salida { cuerpo: bytes_de(&info).to_vec(), ..Salida::default() }));
        }
        if let Some(e) = self.tcp.escuchas.iter().find(|e| e.id == socket && e.dueno == conexion) {
            let info = InfoTcp {
                local: match e.familia {
                    familia::IPV6 => DireccionSocket::v6(e.local, e.puerto, 0),
                    familia::IPV4 => DireccionSocket::v4([e.local[0], e.local[1], e.local[2], e.local[3]], e.puerto),
                    _ => DireccionSocket { puerto: e.puerto, ..DireccionSocket::default() },
                },
                estado: red::protocolo::estado_tcp::ESCUCHA,
                en_cola_envio: e.listas.len() as u32,
                ..InfoTcp::default()
            };
            return Ok(Some(Salida { cuerpo: bytes_de(&info).to_vec(), ..Salida::default() }));
        }
        Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE))
    }

    pub fn op_opcion_tcp(&mut self, conexion: u64, socket: u32, p: &PeticionCanal) -> Resultado {
        let cuerpo: CuerpoOpcionTcp = cuerpo_de(p)?;
        let ahora = monotonico();
        let Some(pos) = self.tcp.conexiones.iter().position(|c| c.id == socket && self.es_suya(c.dueno, conexion) && c.fase == Fase::Aceptada) else {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        };
        let t = &mut self.tcp.conexiones[pos].tcb;
        match cuerpo.opcion {
            opcion_tcp::SIN_RETRASO => t.fijar_sin_retraso(cuerpo.a != 0),
            opcion_tcp::KEEPALIVE => {
                if cuerpo.a == 0 {
                    t.fijar_keepalive(None, ahora);
                } else {
                    let k = Keepalive {
                        inactivo_s: if cuerpo.b == 0 { KEEPALIVE_OMISION.inactivo_s } else { cuerpo.b },
                        intervalo_s: if cuerpo.c == 0 { KEEPALIVE_OMISION.intervalo_s } else { cuerpo.c },
                        sondas: if cuerpo.d == 0 { KEEPALIVE_OMISION.sondas } else { cuerpo.d.min(100) },
                    };
                    t.fijar_keepalive(Some(k), ahora);
                }
            }
            opcion_tcp::BUFER_ENVIO => t.fijar_bufer_envio(cuerpo.a as usize),
            opcion_tcp::BUFER_RECEPCION => t.fijar_bufer_recepcion(cuerpo.a as usize),
            _ => return Err(Fallo::Sistema(Error::ArgumentoInvalido)),
        }
        self.tcp_despues(socket);
        Ok(Some(Salida::default()))
    }

    pub fn op_cerrar_tcp(&mut self, conexion: u64, socket: u32) -> Resultado {
        if self.tcp.escuchas.iter().any(|e| e.id == socket && e.dueno == conexion) {
            self.cerrar_escucha(socket);
            return Ok(Some(Salida::default()));
        }
        let Some(pos) = self.tcp.conexiones.iter().position(|c| c.id == socket && c.dueno == conexion && c.fase == Fase::Aceptada) else {
            return Err(Fallo::Motivo(motivo::SOCKET_INEXISTENTE));
        };
        // Lo que el cliente ya escribió se entrega primero: se cierra al vaciar su canal.
        self.tcp.conexiones[pos].cerrar_al_vaciar = true;
        self.leer_tcp_canal(socket);
        Ok(Some(Salida::default()))
    }

    // --- Texto -----------------------------------------------------------------------------------------

    /// Las líneas de `DETALLE` del servicio que hablan de TCP, de fragmentos y del bucle.
    pub fn detalle_tcp(&self) -> String {
        let t = &self.tcp;
        let est = |e: Estado| t.conexiones.iter().filter(|c| c.tcb.estado == e).count();
        let mut s = format!(
            "TCP: {} conexiones ({} establecidas, {} en TIME_WAIT), {} puertos que escuchan; segmentos recibidos {}, descartados {}, RST enviados {} (limitados {}), ACK de desafío {} (limitados {}), cookies enviadas {} (válidas {}, inválidas {}), SYN descartados {}, reaperturas {}, MTU bajado por ICMP {}\n",
            t.conexiones.len(),
            est(Estado::Establecida),
            est(Estado::EsperaTiempo),
            t.escuchas.len(),
            t.est.segmentos_rx,
            t.est.descartados,
            t.est.rst_enviados,
            t.est.rst_limitados,
            t.est.desafios_enviados,
            t.est.desafios_limitados,
            t.est.cookies_enviadas,
            t.est.cookies_validas,
            t.est.cookies_invalidas,
            t.est.syn_descartados,
            t.est.reaperturas,
            t.est.mtu_bajado
        );
        // Lo que el motor hizo por su cuenta (RACK, TLP, ECN, sondeo de MTU), sumado en las conexiones.
        let (mut ecn, mut tlp, mut rack, mut sondas) = (0u32, 0u32, 0u32, 0u32);
        let mut mtu_menor = u32::MAX;
        for c in &t.conexiones {
            let v = c.tcb.vista();
            ecn += u32::from(v.ecn);
            tlp = tlp.saturating_add(v.tlp_enviados);
            rack = rack.saturating_add(v.rack_perdidas);
            sondas = sondas.saturating_add(v.sondas_mtu);
            if v.mtu_ruta != 0 {
                mtu_menor = mtu_menor.min(v.mtu_ruta);
            }
        }
        s.push_str(&format!(
            "TCP del motor: conexiones con ECN {}, sondas de cola (TLP) {}, segmentos perdidos por RACK {}, sondas de MTU {}, MTU de ruta menor {}\n",
            ecn,
            tlp,
            rack,
            sondas,
            if mtu_menor == u32::MAX { String::from("ninguno") } else { format!("{}", mtu_menor) }
        ));
        s.push_str(&format!(
            "IPv4: datagramas en reensamblado {}, armados {}, descartados {}; caminos con MTU aprendido {}; paquetes en el bucle local {}\n",
            self.reensamblador.en_curso(),
            self.reensamblador.armados,
            self.reensamblador.descartados,
            self.mtu_caminos.len(),
            self.bucle.len()
        ));
        s
    }
}
