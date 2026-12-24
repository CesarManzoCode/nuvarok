//! TCP: la máquina de estados de una conexión (RFC 9293 y sus ampliaciones).
//!
//! `Tcb` es **una conexión**, sin saber nada de IP, de interfaces ni de
//! canales: recibe segmentos ya leídos (`entrada`), produce los que hay que
//! mandar (`salida`), cumple sus temporizadores (`vencimientos`) y atiende a la
//! aplicación (`escribir`, `ver`/`consumir`, `cerrar_escritura`, `abortar`). Las
//! direcciones solo son su identidad (`DirIp`, de cualquiera de las dos
//! familias); el largo de la cabecera IP entra como dato, así que IPv6 se suma
//! sin tocar esta máquina. Quien la usa (`tcp_servicio.rs`) la mete en IP,
//! reparte lo que llega a cada conexión y avisa a los clientes.
//!
//! # Lo que implementa
//! - **Estados** de RFC 9293: apertura activa y pasiva, apertura simultánea,
//!   cierre por los dos lados, cierre a medias, TIME_WAIT (2·MSL = 60 s), RST.
//! - **Opciones**: MSS, escala de ventana, marcas de tiempo (RFC 7323: RTT y
//!   PAWS), SACK (RFC 2018 con D-SACK, RFC 2883).
//! - **Retransmisión**: RTO de RFC 6298 (mínimo 200 ms, máximo 60 s, retroceso
//!   exponencial, regla de Karn), recuperación por SACK al estilo RFC 6675 con
//!   reducción proporcional de tasa (PRR, RFC 6937), NewReno (RFC 6582) con
//!   los pares que no hacen SACK, transmisión limitada (RFC 3042) y
//!   retransmisión rápida con tres ACK repetidos o con SACK. Todo lo enviado
//!   y sin confirmar vive en un registro por segmento (`registro.rs`) con su
//!   instante de envío; ahí marcan las pérdidas todas las reglas.
//! - **Detección de pérdida por tiempo: RACK con TLP** (RFC 8985, `rack.rs`):
//!   un segmento enviado antes que otro que ya llegó se da por perdido pasado
//!   un RTT más la ventana de reordenamiento, también si era una
//!   retransmisión; y una sonda de cola (TLP) a los 2·SRTT recupera la
//!   pérdida del final de una ráfaga sin esperar al RTO.
//! - **ECN** (RFC 3168, `ecn.rs`): negociación en el SYN, datos nuevos con
//!   ECT(0), eco de CE con ECE hasta el CWR, y la reacción a ECE (una
//!   reducción por ventana, sin retransmitir).
//! - **Descubrimiento del MTU sin ICMP** (PLPMTUD, RFC 4821 y 8899,
//!   `sondeo_mtu.rs`): agujero negro tras dos RTO con segmentos grandes, y
//!   búsqueda binaria hacia arriba con segmentos de sonda que, si se pierden,
//!   no cuentan como congestión.
//! - **Congestión**: CUBIC con HyStart++ (`congestion.rs`).
//! - **Flujo**: ventana del receptor con evitación del síndrome de ventana
//!   tonta en los dos lados, ventana cero con sondeos (temporizador de
//!   persistencia), ACK retrasado (40 ms; inmediato cada dos segmentos, fuera
//!   de orden o al llenar un hueco), Nagle (con `nodelay` para quitarlo),
//!   reinicio de la ventana tras estar inactiva (RFC 7661) y keepalive.
//! - **Defensas**: validación de RST, SYN y ACK de RFC 5961 (RST solo si
//!   cae en el número exacto, el resto con «ACK de desafío»), PAWS, ISN
//!   impredecibles y cookies de SYN (los pone el servicio), RST con
//!   datos que llegan después de cerrar y RFC 1337 en TIME_WAIT.
//!
//! # Lo que no hace
//! TCP Fast Open, la opción de autenticación, datos urgentes (se ignoran),
//! AccECN (RFC 9768: solo el ECN clásico de un bit de RFC 3168), ECN con las
//! cookies de SYN (una conexión de cookie sale sin ECN), Eifel (RFC 3522) ni
//! deshacer una reducción de ventana que resultó innecesaria, y pacing. El
//! motor no sabe de la cabecera IP: el servicio pone ECT(0) cuando un segmento
//! trae `ect` y le pasa los dos bits ECN de lo que llega (`entrada_con_ecn`).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::protocolo::motivo;
use crate::trama::{DirIp, OpcionesTcp, banderas_tcp as bt, largo_opciones_tcp};

pub mod congestion;
mod ecn;
mod entrada;
pub mod marcador;
mod rack;
mod registro;
mod salida;
mod sondeo_mtu;

use congestion::Cubic;
use marcador::{FueraDeOrden, Marcador, mayor, menor};
use registro::{Entregado, Registro};

pub const SEG: i64 = 1_000_000_000;
pub const MS: i64 = 1_000_000;
/// RTO de partida (RFC 6298).
pub const RTO_INICIAL: i64 = SEG;
/// RTO mínimo (Linux usa 200 ms; el RFC 6298 pide 1 s, pero lo permite más corto si se sabe medir).
pub const RTO_MIN: i64 = 200 * MS;
pub const RTO_MAX: i64 = 60 * SEG;
/// Cuánto espera un ACK retrasado.
pub const ACK_RETRASADO: i64 = 40 * MS;
/// Vida máxima de un segmento en la red (RFC 9293 usa 2 min; Linux 30 s para TIME_WAIT = 60 s).
pub const MSL: i64 = 30 * SEG;
/// Cuánto espera una conexión huérfana en FIN_WAIT_2.
pub const FIN_ESPERA2: i64 = 60 * SEG;
/// Reintentos del SYN (6: 1+2+4+8+16+32 = 63 s, más 64 s del último = ~127 s).
pub const REINTENTOS_SYN: u32 = 6;
/// Reintentos del SYN-ACK.
pub const REINTENTOS_SYNACK: u32 = 5;
/// Retransmisiones de datos antes de rendirse.
pub const REINTENTOS_DATOS: u32 = 12;
/// Tamaño por omisión del búfer de envío.
pub const BUFER_POR_OMISION: usize = 256 * 1024;
/// El de recepción, que es la ventana que se anuncia: por una red de celular,
/// con decenas de ms de ida y vuelta, 256 KiB frenaban la descarga a unos
/// 29 Mbit/s por conexión.
pub const BUFER_RECEPCION_POR_OMISION: usize = 1024 * 1024;
/// Capacidad que un búfer vacío conserva sin devolverla: soltarlo cada vez que
/// se vacía obliga a volver a pedirlo con el segmento siguiente.
pub(crate) const CAPACIDAD_EN_REPOSO: usize = 64 * 1024;
/// No baja de lo que cabe en dos mensajes del canal del socket.
pub const BUFER_MINIMO: usize = 64 * 1024;
pub const BUFER_MAXIMO: usize = 4 * 1024 * 1024;
/// MSS que se supone si el otro no manda la opción (RFC 9293).
pub const MSS_SIN_OPCION: usize = 536;
/// El MSS más chico que se acepta del otro lado: uno menor haría de cada
/// byte un paquete.
pub const MSS_MINIMO: usize = 88;
/// ACK inmediatos al empezar una conexión (para que el arranque lento no se frene por el ACK retrasado).
const ACK_RAPIDOS: u32 = 16;
/// Cada cuánto se vuelve a intentar subir el MTU del camino cuando quedó por
/// debajo del de la interfaz (RFC 1191 6.3, RFC 8899 5.1.1).
pub const REINTENTO_MTU: i64 = 10 * 60 * SEG;

/// Los estados de RFC 9293.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Estado {
    SynEnviado,
    SynRecibido,
    Establecida,
    FinEspera1,
    FinEspera2,
    EsperaCierre,
    Cerrando,
    UltimoAck,
    EsperaTiempo,
    Cerrada,
}

impl Estado {
    /// El número con el que el protocolo del servicio lo informa.
    pub fn numero(self) -> u8 {
        match self {
            Estado::Cerrada => 0,
            Estado::SynEnviado => 2,
            Estado::SynRecibido => 3,
            Estado::Establecida => 4,
            Estado::FinEspera1 => 5,
            Estado::FinEspera2 => 6,
            Estado::EsperaCierre => 7,
            Estado::Cerrando => 8,
            Estado::UltimoAck => 9,
            Estado::EsperaTiempo => 10,
        }
    }

    /// Ya pasó la sincronización: el otro lado conoce nuestro número de secuencia.
    pub fn sincronizada(self) -> bool {
        !matches!(self, Estado::SynEnviado | Estado::Cerrada)
    }
}

/// Avisos de lo que pasó en una conexión; los recoge `tomar_eventos`.
pub mod ev {
    /// Pasó a `Establecida`.
    pub const ESTABLECIDA: u32 = 1 << 0;
    /// Llegaron datos.
    pub const DATOS: u32 = 1 << 1;
    /// Se liberó lugar en el búfer de envío.
    pub const ESPACIO: u32 = 1 << 2;
    /// El otro lado cerró su envío (llegó su FIN en orden).
    pub const FIN: u32 = 1 << 3;
    /// Llegó un RST (`error` dice el motivo).
    pub const RESET: u32 = 1 << 4;
    /// Falló (tiempo agotado, rechazada, inalcanzable…): `error` dice el motivo.
    pub const ERROR: u32 = 1 << 5;
    /// La conexión terminó para la aplicación (cerrada o en TIME_WAIT).
    pub const CERRADA: u32 = 1 << 6;
}

/// Keepalive de una conexión (segundos).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keepalive {
    /// Inactividad antes de la primera sonda.
    pub inactivo_s: u32,
    /// Entre sondas sin respuesta.
    pub intervalo_s: u32,
    /// Sondas sin respuesta antes de dar la conexión por muerta.
    pub sondas: u32,
}

/// Con qué se crea una conexión.
#[derive(Clone, Copy, Debug)]
pub struct Parametros {
    /// MTU del camino al destino.
    pub mtu: usize,
    /// MTU del enlace de este lado: de él sale el MSS que se anuncia (lo que se
    /// puede recibir, RFC 6691), que no depende del camino de ida.
    pub mtu_enlace: usize,
    /// Cabecera IP de la familia (20 o 40).
    pub cabecera_ip: usize,
    pub bufer_envio: usize,
    pub bufer_recepcion: usize,
    pub sin_retraso: bool,
    pub keepalive: Option<Keepalive>,
    /// Desplazamiento secreto de las marcas de tiempo de esta conexión.
    pub desplazamiento_marcas: u32,
    /// Pedir ECN (RFC 3168) al abrir, o aceptarlo si el otro lo pide.
    pub ecn: bool,
    /// Descubrir el MTU del camino sin ICMP (RFC 4821/8899): agujeros negros y
    /// sondas hacia arriba. `mtu` es el techo de la búsqueda.
    pub sondeo_mtu: bool,
}

/// Una fotografía de la conexión para quien pregunta.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vista {
    pub estado: u8,
    pub mss: u32,
    pub cwnd: u32,
    pub ssthresh: u32,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub rto_ms: u32,
    pub ventana_envio: u32,
    pub ventana_recepcion: u32,
    pub en_vuelo: u32,
    pub en_cola_envio: u32,
    pub en_cola_recepcion: u32,
    pub segmentos_rx: u64,
    pub segmentos_tx: u64,
    pub bytes_rx: u64,
    pub bytes_tx: u64,
    pub retransmitidos: u32,
    pub vencimientos_rto: u32,
    pub recuperaciones: u32,
    pub sack: bool,
    pub marcas: bool,
    pub escala_envio: u8,
    pub escala_recepcion: u8,
    pub sin_retraso: bool,
    pub keepalive: bool,
    /// Se negoció ECN (RFC 3168).
    pub ecn: bool,
    /// Sondas de cola (TLP) enviadas.
    pub tlp_enviados: u32,
    /// Segmentos que RACK dio por perdidos (por tiempo, incluidas retransmisiones perdidas).
    pub rack_perdidas: u32,
    /// MTU del camino con que se arman los segmentos.
    pub mtu_ruta: u32,
    /// Sondas de MTU enviadas (PLPMTUD).
    pub sondas_mtu: u32,
}

/// Una sonda de PLPMTUD en vuelo: el segmento `[ini, fin)` que prueba `mtu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SondaMtu {
    ini: u32,
    fin: u32,
    mtu: usize,
}

/// Una conexión TCP.
pub struct Tcb {
    pub local: DirIp,
    pub puerto_local: u16,
    pub remoto: DirIp,
    pub puerto_remoto: u16,
    pub estado: Estado,
    cabecera_ip: usize,

    // --- Envío (RFC 9293 3.3.1) ---
    pub iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    /// Lo más alto que se ha enviado (`snd_nxt` puede quedar atrás en un cierre a medias).
    snd_max: u32,
    snd_wnd: u32,
    snd_wl1: u32,
    snd_wl2: u32,
    max_snd_wnd: u32,
    /// Los bytes enviados y no confirmados, y los que esperan enviarse: empiezan en `snd_una`.
    env: VecDeque<u8>,
    cap_env: usize,
    fin_pendiente: bool,
    fin_enviado: bool,
    fin_ack: bool,

    // --- Recepción ---
    pub irs: u32,
    rcv_nxt: u32,
    /// El borde derecho de lo ya anunciado (nunca retrocede).
    rcv_adv: u32,
    rec: VecDeque<u8>,
    cap_rec: usize,
    ooo: FueraDeOrden,
    fin_adelantado: Option<u32>,
    fin_recibido: bool,
    lectura_cerrada: bool,
    dsack: Option<(u32, u32)>,

    // --- Opciones negociadas ---
    mtu_ruta: usize,
    mss_local: usize,
    mss_otro: usize,
    snd_ws: u8,
    rcv_ws: u8,
    ts_ok: bool,
    sack_ok: bool,
    ofrece_ws: bool,
    ofrece_ts: bool,
    ofrece_sack: bool,
    ts_recent: u32,
    ts_desplazamiento: u32,
    ult_ack_env: u32,

    // --- RTT y RTO ---
    srtt: i64,
    rttvar: i64,
    rto: i64,
    rtt_min: i64,
    /// Muestra sin marcas de tiempo: (número que hay que confirmar, instante de envío).
    rtt_tiempo: Option<(u32, i64)>,
    /// Instante en que se mandó el SYN o el SYN-ACK (primera muestra).
    t_syn: i64,
    retrans: u32,

    // --- Congestión y recuperación ---
    cc: Cubic,
    cwnd: usize,
    ssthresh: usize,
    dupacks: u32,
    en_recup: bool,
    por_rto: bool,
    recover: u32,
    marcador: Marcador,
    prr_entregado: usize,
    prr_enviado: usize,
    recover_fs: usize,
    ultimo_envio: i64,
    /// Una reducción de la ventana (pérdida, ECE o TLP) vale hasta que se
    /// confirme lo que estaba en vuelo al hacerla: `snd_max` de entonces.
    reducida_hasta: Option<u32>,

    // --- Registro de lo enviado y pérdida por tiempo (RACK, TLP: RFC 8985) ---
    registro: Registro,
    /// Lo que entregó el último ACK (para RACK); se reusa en cada ACK.
    entregados: Vec<Entregado>,
    /// Rangos recién dados por perdidos (se reusa).
    marcados: Vec<(u32, u32)>,
    /// El RTO pide mandar el primer perdido aunque la ventana no deje (RFC 6298 5.4).
    reenvio_forzado: bool,
    /// `RACK.xmit_ts` y `RACK.end_seq`: el envío más reciente que ya llegó.
    rack: Option<(i64, u32)>,
    /// `RACK.rtt`: el RTT de ese envío.
    rack_rtt: i64,
    /// `RACK.fack`: lo más alto que llegó.
    rack_fack: u32,
    /// Se vio reordenamiento en esta conexión.
    rack_reordenado: bool,
    /// Multiplicador de la ventana de reordenamiento (crece con cada ronda con D-SACK).
    rack_mult: u32,
    /// Recuperaciones que faltan para volver el multiplicador a 1.
    rack_persist: u32,
    /// La ronda (hasta `snd_nxt` de entonces) en que ya se contó un D-SACK.
    rack_ronda_dsack: Option<u32>,
    /// La sonda de cola está pedida y sale en la próxima `salida`.
    tlp_pendiente: bool,
    /// `TLP.end_seq`: hay una sonda de cola sin resolver que cubre hasta aquí.
    tlp_fin: Option<u32>,
    /// Esa sonda fue una retransmisión (no datos nuevos).
    tlp_reenvio: bool,

    // --- ECN (RFC 3168) ---
    ecn_pedir: bool,
    /// El último SYN salió pidiendo ECN.
    ecn_en_syn: bool,
    ecn_ok: bool,
    /// Llegó un CE: los ACK llevan ECE hasta que llegue un CWR.
    ecn_eco: bool,
    /// Hubo una reducción por ECE: el próximo dato nuevo lleva CWR.
    ecn_cwr_pendiente: bool,

    // --- PLPMTUD (RFC 4821, 8899) ---
    sondeo_mtu: bool,
    /// El MTU de la interfaz al crear la conexión: el techo de la búsqueda.
    mtu_max: usize,
    /// El MTU más grande que todavía puede funcionar (baja con cada sonda perdida o ICMP).
    mtu_techo: usize,
    sonda: Option<SondaMtu>,
    /// El último MTU que el sondeo fijó, para el servicio.
    mtu_aprendido: Option<usize>,

    // --- Temporizadores (instante absoluto en ns; 0 = apagado) ---
    t_rexmit: i64,
    t_persist: i64,
    t_ack: i64,
    t_keep: i64,
    t_fin: i64,
    /// Temporizador de reordenamiento de RACK.
    t_rack: i64,
    /// Temporizador de la sonda de cola (PTO).
    t_tlp: i64,
    /// Volver a intentar subir el MTU.
    t_mtu: i64,
    persist_n: u32,
    keep_sondas: u32,

    // --- Lo que hay que mandar ---
    syn_pendiente: bool,
    ack_ahora: bool,
    ack_pend: bool,
    segs_sin_ack: u32,
    rapidos: u32,
    sonda_pendiente: bool,
    ult_ack_invalido: i64,
    rst_pendiente: Option<(u32, u32, bool)>,
    /// Quiere un ACK de desafío (RFC 5961); el servicio decide si el límite lo permite.
    pub desafio: bool,

    // --- Opciones de la aplicación ---
    sin_retraso: bool,
    keepalive: Option<Keepalive>,
    huerfana: bool,

    // --- Resultado ---
    /// `protocolo::motivo` si la conexión falló o la reiniciaron.
    pub error: u32,
    eventos: u32,

    // --- Estadísticas ---
    seg_rx: u64,
    seg_tx: u64,
    bytes_rx: u64,
    bytes_tx: u64,
    seg_retrans: u32,
    rtos: u32,
    recuperaciones: u32,
    tlp_enviados: u32,
    rack_perdidas: u32,
    sondas_mtu: u32,
}

/// La escala de ventana que hace falta para anunciar `capacidad` bytes.
fn escala_para(capacidad: usize) -> u8 {
    let mut ws = 0u8;
    while ws < 14 && (65535usize << ws) < capacidad {
        ws += 1;
    }
    ws
}

/// La escala de ventana con que una conexión de ese búfer de recepción se anuncia.
pub fn escala_de_recepcion(bufer: usize) -> u8 {
    escala_para(bufer.clamp(BUFER_MINIMO, BUFER_MAXIMO))
}

impl Tcb {
    fn base(local: DirIp, puerto_local: u16, remoto: DirIp, puerto_remoto: u16, iss: u32, p: &Parametros) -> Tcb {
        let cap_rec = p.bufer_recepcion.clamp(BUFER_MINIMO, BUFER_MAXIMO);
        let mss_local = p.mtu_enlace.saturating_sub(p.cabecera_ip + 20).max(MSS_MINIMO);
        Tcb {
            local,
            puerto_local,
            remoto,
            puerto_remoto,
            estado: Estado::Cerrada,
            cabecera_ip: p.cabecera_ip,
            iss,
            snd_una: iss,
            snd_nxt: iss,
            snd_max: iss,
            snd_wnd: 0,
            snd_wl1: 0,
            snd_wl2: 0,
            max_snd_wnd: 0,
            env: VecDeque::new(),
            cap_env: p.bufer_envio.clamp(BUFER_MINIMO, BUFER_MAXIMO),
            fin_pendiente: false,
            fin_enviado: false,
            fin_ack: false,
            irs: 0,
            rcv_nxt: 0,
            rcv_adv: 0,
            rec: VecDeque::new(),
            cap_rec,
            ooo: FueraDeOrden::nuevo(),
            fin_adelantado: None,
            fin_recibido: false,
            lectura_cerrada: false,
            dsack: None,
            mtu_ruta: p.mtu,
            mss_local,
            mss_otro: MSS_SIN_OPCION,
            snd_ws: 0,
            rcv_ws: escala_para(cap_rec),
            ts_ok: false,
            sack_ok: false,
            ofrece_ws: true,
            ofrece_ts: true,
            ofrece_sack: true,
            ts_recent: 0,
            ts_desplazamiento: p.desplazamiento_marcas,
            ult_ack_env: 0,
            srtt: 0,
            rttvar: 0,
            rto: RTO_INICIAL,
            rtt_min: i64::MAX,
            rtt_tiempo: None,
            t_syn: 0,
            retrans: 0,
            cc: Cubic::nuevo(),
            cwnd: congestion::ventana_inicial(p.mtu.saturating_sub(p.cabecera_ip + 20).max(MSS_MINIMO)),
            ssthresh: usize::MAX >> 2,
            dupacks: 0,
            en_recup: false,
            por_rto: false,
            recover: iss,
            marcador: Marcador::nuevo(),
            prr_entregado: 0,
            prr_enviado: 0,
            recover_fs: 1,
            ultimo_envio: 0,
            reducida_hasta: None,
            registro: Registro::nuevo(),
            entregados: Vec::new(),
            marcados: Vec::new(),
            reenvio_forzado: false,
            rack: None,
            rack_rtt: 0,
            rack_fack: iss,
            rack_reordenado: false,
            rack_mult: 1,
            rack_persist: rack::RACK_PERSISTENCIA,
            rack_ronda_dsack: None,
            tlp_pendiente: false,
            tlp_fin: None,
            tlp_reenvio: false,
            ecn_pedir: p.ecn,
            ecn_en_syn: false,
            ecn_ok: false,
            ecn_eco: false,
            ecn_cwr_pendiente: false,
            sondeo_mtu: p.sondeo_mtu,
            mtu_max: p.mtu,
            mtu_techo: p.mtu,
            sonda: None,
            mtu_aprendido: None,
            t_rexmit: 0,
            t_persist: 0,
            t_ack: 0,
            t_keep: 0,
            t_fin: 0,
            t_rack: 0,
            t_tlp: 0,
            t_mtu: 0,
            persist_n: 0,
            keep_sondas: 0,
            syn_pendiente: false,
            ack_ahora: false,
            ack_pend: false,
            segs_sin_ack: 0,
            rapidos: ACK_RAPIDOS,
            sonda_pendiente: false,
            ult_ack_invalido: 0,
            rst_pendiente: None,
            desafio: false,
            sin_retraso: p.sin_retraso,
            keepalive: p.keepalive,
            huerfana: false,
            error: 0,
            eventos: 0,
            seg_rx: 0,
            seg_tx: 0,
            bytes_rx: 0,
            bytes_tx: 0,
            seg_retrans: 0,
            rtos: 0,
            recuperaciones: 0,
            tlp_enviados: 0,
            rack_perdidas: 0,
            sondas_mtu: 0,
        }
    }

    /// Apertura activa (`connect`): queda en `SynEnviado` con el SYN por mandar.
    pub fn abrir_activo(
        local: DirIp,
        puerto_local: u16,
        remoto: DirIp,
        puerto_remoto: u16,
        iss: u32,
        p: &Parametros,
        ahora: i64,
    ) -> Tcb {
        let mut t = Tcb::base(local, puerto_local, remoto, puerto_remoto, iss, p);
        t.estado = Estado::SynEnviado;
        t.syn_pendiente = true;
        t.t_syn = ahora;
        t
    }

    /// Apertura pasiva: llegó `syn` a un puerto que escucha. Queda en
    /// `SynRecibido` con el SYN-ACK por mandar, ofreciendo solo lo que el otro
    /// ofreció (RFC 7323: las opciones se confirman, no se imponen).
    pub fn abrir_pasivo(
        local: DirIp,
        puerto_local: u16,
        remoto: DirIp,
        puerto_remoto: u16,
        iss: u32,
        syn_seq: u32,
        syn_ventana: u16,
        opc: &OpcionesTcp,
        p: &Parametros,
        ahora: i64,
    ) -> Tcb {
        let mut t = Tcb::base(local, puerto_local, remoto, puerto_remoto, iss, p);
        t.estado = Estado::SynRecibido;
        t.irs = syn_seq;
        t.rcv_nxt = syn_seq.wrapping_add(1);
        t.ofrece_ws = opc.escala.is_some();
        t.ofrece_ts = opc.marca.is_some();
        t.ofrece_sack = opc.sack_permitido;
        t.negociar(opc, ahora);
        t.snd_wnd = u32::from(syn_ventana);
        t.snd_wl1 = syn_seq;
        t.syn_pendiente = true;
        t.t_syn = ahora;
        t
    }

    /// Conexión ya establecida que se arma con una cookie de SYN válida: `iss`
    /// es la cookie, `ack_seq` el número del ACK que llegó (el primero que
    /// sigue al SYN del otro) y `opc` lo que la cookie recordó del SYN.
    pub fn abrir_con_cookie(
        local: DirIp,
        puerto_local: u16,
        remoto: DirIp,
        puerto_remoto: u16,
        iss: u32,
        ack_seq: u32,
        opc: &OpcionesTcp,
        p: &Parametros,
        ahora: i64,
    ) -> Tcb {
        let mut t = Tcb::base(local, puerto_local, remoto, puerto_remoto, iss, p);
        t.estado = Estado::Establecida;
        t.irs = ack_seq.wrapping_sub(1);
        t.rcv_nxt = ack_seq;
        t.snd_una = iss.wrapping_add(1);
        t.snd_nxt = t.snd_una;
        t.snd_max = t.snd_una;
        t.snd_wl1 = t.irs;
        t.snd_wl2 = t.snd_una;
        t.recover = iss;
        t.rack_fack = t.snd_una;
        // La cookie no recuerda si el SYN pedía ECN: esta conexión va sin él.
        t.ecn_pedir = false;
        t.ofrece_ws = opc.escala.is_some();
        t.ofrece_ts = opc.marca.is_some();
        t.ofrece_sack = opc.sack_permitido;
        t.negociar(opc, ahora);
        t.ult_ack_env = t.rcv_nxt;
        t.rcv_adv = t.rcv_nxt;
        t.eventos |= ev::ESTABLECIDA;
        t.armar_keepalive(ahora);
        t
    }

    // --- Utilidades ----------------------------------------------------------------------------

    /// Toma lo que el otro ofreció en su SYN (o SYN-ACK) y deja lo negociado.
    fn negociar(&mut self, opc: &OpcionesTcp, ahora: i64) {
        self.mss_otro = opc.mss.map_or(MSS_SIN_OPCION, |m| usize::from(m).max(MSS_MINIMO));
        match (opc.escala, self.ofrece_ws) {
            (Some(w), true) => self.snd_ws = w.min(14),
            _ => {
                self.snd_ws = 0;
                self.rcv_ws = 0;
                self.ofrece_ws = false;
            }
        }
        self.sack_ok = self.ofrece_sack && opc.sack_permitido;
        match (opc.marca, self.ofrece_ts) {
            (Some((val, _)), true) => {
                self.ts_ok = true;
                self.ts_recent = val;
            }
            _ => {
                self.ts_ok = false;
                self.ofrece_ts = false;
            }
        }
        let _ = ahora;
        self.cwnd = congestion::ventana_inicial(self.mss_datos());
    }

    /// El tamaño máximo de un segmento sin sus opciones (lo que cabe en el MTU del camino y lo que el otro acepta).
    pub fn mss_base(&self) -> usize {
        self.mss_base_para(self.mtu_ruta)
    }

    fn mss_base_para(&self, mtu: usize) -> usize {
        self.mss_otro.min(mtu.saturating_sub(self.cabecera_ip + 20)).max(MSS_MINIMO)
    }

    /// Cuántos bytes de datos lleva un segmento entero (descontadas las marcas de tiempo).
    pub fn mss_datos(&self) -> usize {
        self.mss_datos_para(self.mtu_ruta)
    }

    /// Los bytes de datos de un segmento entero con un MTU dado.
    fn mss_datos_para(&self, mtu: usize) -> usize {
        self.mss_base_para(mtu).saturating_sub(if self.ts_ok { largo_opciones_tcp(true, 0) } else { 0 }).max(32)
    }

    fn ts_ahora(&self, ahora: i64) -> u32 {
        ((ahora / MS) as u32).wrapping_add(self.ts_desplazamiento)
    }

    /// Bytes que caben ahora en el búfer de recepción.
    fn ventana_libre(&self) -> usize {
        self.cap_rec.saturating_sub(self.rec.len())
    }

    /// El número de secuencia que sigue al último byte de datos.
    fn dato_fin(&self) -> u32 {
        self.snd_una.wrapping_add(self.env.len() as u32)
    }

    /// Bytes enviados sin confirmar (con el FIN, si ya salió).
    fn en_vuelo(&self) -> usize {
        self.snd_max.wrapping_sub(self.snd_una) as usize
    }

    fn fallar(&mut self, codigo: u32, evento: u32) {
        self.error = codigo;
        self.estado = Estado::Cerrada;
        self.eventos |= evento | ev::CERRADA;
        self.apagar_temporizadores();
        self.syn_pendiente = false;
    }

    fn apagar_temporizadores(&mut self) {
        self.t_rexmit = 0;
        self.t_persist = 0;
        self.t_ack = 0;
        self.t_keep = 0;
        self.t_fin = 0;
        self.t_rack = 0;
        self.t_tlp = 0;
        self.t_mtu = 0;
        self.tlp_pendiente = false;
        self.reenvio_forzado = false;
    }

    fn armar_keepalive(&mut self, ahora: i64) {
        self.keep_sondas = 0;
        self.t_keep = match self.keepalive {
            Some(k) if matches!(self.estado, Estado::Establecida | Estado::EsperaCierre | Estado::FinEspera1 | Estado::FinEspera2) => {
                ahora + i64::from(k.inactivo_s.max(1)) * SEG
            }
            _ => 0,
        };
    }

    /// Entra a TIME_WAIT.
    fn entrar_espera_tiempo(&mut self, ahora: i64) {
        self.estado = Estado::EsperaTiempo;
        let t_fin = ahora + 2 * MSL;
        self.apagar_temporizadores();
        self.t_fin = t_fin;
        self.eventos |= ev::CERRADA;
        self.env.clear();
        self.env.shrink_to_fit();
        self.ooo.limpiar();
        self.marcador.limpiar();
        self.registro.limpiar();
        self.sonda = None;
        self.tlp_fin = None;
    }

    fn actualizar_rtt(&mut self, r: i64) {
        let r = r.max(1);
        if self.srtt == 0 {
            self.srtt = r;
            self.rttvar = r / 2;
        } else {
            let error = (self.srtt - r).abs();
            self.rttvar = (3 * self.rttvar + error) / 4;
            self.srtt = (7 * self.srtt + r) / 8;
        }
        self.rtt_min = self.rtt_min.min(r);
        self.recalcular_rto();
    }

    fn recalcular_rto(&mut self) {
        let base = if self.srtt == 0 { RTO_INICIAL } else { self.srtt + (4 * self.rttvar).max(MS) };
        self.rto = base.clamp(RTO_MIN, RTO_MAX);
    }

    // --- Para el servicio ------------------------------------------------------------------

    /// Los avisos pendientes (y los borra).
    pub fn tomar_eventos(&mut self) -> u32 {
        core::mem::take(&mut self.eventos)
    }

    /// Lo que la aplicación todavía no leyó.
    pub fn datos_pendientes(&self) -> usize {
        self.rec.len()
    }

    /// Agrega a `v` hasta `max` bytes de lo recibido, sin sacarlos (se sacan con `consumir`).
    pub fn ver_en(&self, max: usize, v: &mut Vec<u8>) {
        let n = max.min(self.rec.len());
        let (a, b) = self.rec.as_slices();
        let de_a = n.min(a.len());
        v.extend_from_slice(&a[..de_a]);
        v.extend_from_slice(&b[..n - de_a]);
    }

    /// La aplicación se quedó con `n` bytes: si eso abre la ventana lo bastante,
    /// se avisa al otro lado.
    pub fn consumir(&mut self, n: usize) {
        let n = n.min(self.rec.len());
        self.rec.drain(..n);
        if self.rec.is_empty() {
            self.rec.shrink_to(CAPACIDAD_EN_REPOSO);
        }
        let prometido = if mayor(self.rcv_adv, self.rcv_nxt) { self.rcv_adv.wrapping_sub(self.rcv_nxt) as usize } else { 0 };
        let umbral = (2 * self.mss_otro.min(self.mss_local)).min(self.cap_rec / 2).max(1);
        if self.estado.sincronizada() && !self.fin_recibido && self.ventana_libre() >= prometido + umbral {
            self.ack_ahora = true;
        }
    }

    /// El FIN del otro lado ya llegó y la aplicación leyó todo lo anterior.
    pub fn fin_leido(&self) -> bool {
        self.fin_recibido && self.rec.is_empty()
    }

    /// Cuánto más cabe en el búfer de envío.
    pub fn espacio_envio(&self) -> usize {
        if self.fin_pendiente || matches!(self.estado, Estado::Cerrada | Estado::EsperaTiempo) {
            return 0;
        }
        self.cap_env.saturating_sub(self.env.len())
    }

    /// Pone en el búfer de envío lo que quepa de `datos`; devuelve cuánto.
    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        let n = datos.len().min(self.espacio_envio());
        self.env.extend(&datos[..n]);
        n
    }

    /// La aplicación terminó de enviar: se manda el FIN cuando salga lo anterior.
    pub fn cerrar_escritura(&mut self) {
        if self.fin_pendiente {
            return;
        }
        match self.estado {
            Estado::SynEnviado => {
                self.estado = Estado::Cerrada;
                self.eventos |= ev::CERRADA;
                self.apagar_temporizadores();
                self.syn_pendiente = false;
            }
            Estado::Establecida => {
                self.fin_pendiente = true;
                self.estado = Estado::FinEspera1;
            }
            Estado::EsperaCierre => {
                self.fin_pendiente = true;
                self.estado = Estado::UltimoAck;
            }
            _ => {}
        }
    }

    /// La aplicación no leerá más: lo que llegue se acepta y se tira.
    pub fn cerrar_lectura(&mut self) {
        self.lectura_cerrada = true;
        self.rec.clear();
        self.rec.shrink_to(0);
    }

    /// Cierra de golpe: manda un RST y la conexión termina (`close` con datos
    /// sin leer, o la orden de abortar).
    pub fn abortar(&mut self) {
        if self.estado.sincronizada() && !matches!(self.estado, Estado::EsperaTiempo) {
            self.rst_pendiente = Some((self.snd_nxt, self.rcv_nxt, true));
        }
        if self.estado != Estado::Cerrada {
            self.estado = Estado::Cerrada;
            self.eventos |= ev::CERRADA;
        }
        self.apagar_temporizadores();
        self.syn_pendiente = false;
    }

    /// La aplicación soltó la conexión sin cerrarla: si dejó datos sin leer se
    /// reinicia (RFC 1122, 4.2.2.13); si no, se cierra en orden y la conexión
    /// termina sola.
    pub fn huerfana(&mut self, ahora: i64) {
        if self.huerfana {
            return;
        }
        self.huerfana = true;
        if !self.rec.is_empty() && self.estado.sincronizada() {
            self.abortar();
            return;
        }
        self.cerrar_lectura();
        self.cerrar_escritura();
        if self.estado == Estado::FinEspera2 {
            self.t_fin = ahora + FIN_ESPERA2;
        }
    }

    /// Libera lo que ya no hace falta cuando nadie va a leer más.
    pub fn liberar(&mut self) {
        self.rec.clear();
        self.rec.shrink_to(0);
        self.env.clear();
        self.env.shrink_to(0);
        self.ooo.limpiar();
        self.registro.limpiar();
        self.sonda = None;
    }

    /// ¿Un segmento ICMP de error que cita `seq` se refiere a algo que esta
    /// conexión mandó y no le han confirmado? (RFC 5927: solo así se le cree.)
    pub fn envio_en_vuelo(&self, seq: u32) -> bool {
        mayor(self.snd_max, seq) && !menor(seq, self.snd_una)
    }

    /// Un ICMP de «destino inalcanzable» llegó mientras se abría la conexión.
    pub fn inalcanzable_al_abrir(&mut self, duro: bool) {
        if self.estado == Estado::SynEnviado && duro {
            self.fallar(motivo::INALCANZABLE, ev::ERROR);
        }
    }

    /// El envío del SYN falló por un motivo del servicio (ARP sin respuesta…): se rinde de una vez.
    pub fn fallo_de_envio_al_abrir(&mut self, m: u32) {
        if self.estado == Estado::SynEnviado {
            self.fallar(m, ev::ERROR);
        }
    }

    pub fn fijar_sin_retraso(&mut self, v: bool) {
        self.sin_retraso = v;
        if v {
            self.ack_ahora = self.ack_ahora || self.ack_pend;
        }
    }

    pub fn fijar_keepalive(&mut self, k: Option<Keepalive>, ahora: i64) {
        self.keepalive = k;
        self.armar_keepalive(ahora);
    }

    pub fn fijar_bufer_envio(&mut self, n: usize) {
        self.cap_env = n.clamp(BUFER_MINIMO, BUFER_MAXIMO).max(self.env.len());
    }

    /// Cambia el tamaño del búfer de recepción (solo hacia arriba una vez abierta la conexión: la escala ya se anunció).
    pub fn fijar_bufer_recepcion(&mut self, n: usize) {
        let n = n.clamp(BUFER_MINIMO, BUFER_MAXIMO);
        if self.estado == Estado::SynEnviado {
            self.cap_rec = n;
            self.rcv_ws = escala_para(n);
        } else {
            self.cap_rec = n.min(65535usize << self.rcv_ws).max(self.rec.len());
        }
    }

    /// Pide mandar un ACK enseguida (el servicio lo usa para los «ACK de
    /// desafío» que su límite deja pasar).
    pub fn pedir_ack(&mut self) {
        self.ack_ahora = true;
    }

    /// ¿Todavía acepta datos para enviar?
    pub fn puede_escribir(&self) -> bool {
        matches!(self.estado, Estado::SynRecibido | Estado::Establecida | Estado::EsperaCierre) && !self.fin_pendiente
    }

    /// La conexión puede recibir una apertura nueva (SYN) con el número de secuencia dado o con la marca de tiempo (TIME_WAIT, RFC 6191).
    pub fn admite_reapertura(&self, seq: u32, marca: Option<u32>) -> bool {
        if self.estado != Estado::EsperaTiempo {
            return false;
        }
        mayor(seq, self.rcv_nxt) || (self.ts_ok && marca.is_some_and(|m| mayor(m, self.ts_recent)))
    }

    pub fn vista(&self) -> Vista {
        Vista {
            estado: self.estado.numero(),
            mss: self.mss_datos() as u32,
            cwnd: self.cwnd.min(u32::MAX as usize) as u32,
            ssthresh: self.ssthresh.min(u32::MAX as usize) as u32,
            srtt_us: (self.srtt / 1000).clamp(0, i64::from(u32::MAX)) as u32,
            rttvar_us: (self.rttvar / 1000).clamp(0, i64::from(u32::MAX)) as u32,
            rto_ms: (self.rto / MS).clamp(0, i64::from(u32::MAX)) as u32,
            ventana_envio: self.snd_wnd,
            ventana_recepcion: self.ventana_libre() as u32,
            en_vuelo: self.en_vuelo() as u32,
            en_cola_envio: self.env.len() as u32,
            en_cola_recepcion: self.rec.len() as u32,
            segmentos_rx: self.seg_rx,
            segmentos_tx: self.seg_tx,
            bytes_rx: self.bytes_rx,
            bytes_tx: self.bytes_tx,
            retransmitidos: self.seg_retrans,
            vencimientos_rto: self.rtos,
            recuperaciones: self.recuperaciones,
            sack: self.sack_ok,
            marcas: self.ts_ok,
            escala_envio: self.snd_ws,
            escala_recepcion: self.rcv_ws,
            sin_retraso: self.sin_retraso,
            keepalive: self.keepalive.is_some(),
            ecn: self.ecn_ok,
            tlp_enviados: self.tlp_enviados,
            rack_perdidas: self.rack_perdidas,
            mtu_ruta: self.mtu_ruta.min(u32::MAX as usize) as u32,
            sondas_mtu: self.sondas_mtu,
        }
    }

    /// El instante más próximo en que hay algo que hacer (0 = nada).
    pub fn proximo_plazo(&self) -> i64 {
        [self.t_rexmit, self.t_persist, self.t_ack, self.t_keep, self.t_fin, self.t_rack, self.t_tlp, self.t_mtu]
            .into_iter()
            .filter(|t| *t != 0)
            .min()
            .unwrap_or(0)
    }

    /// Cumple los temporizadores vencidos.
    pub fn vencimientos(&mut self, ahora: i64) {
        if self.t_ack != 0 && ahora >= self.t_ack {
            self.t_ack = 0;
            if self.ack_pend {
                self.ack_ahora = true;
            }
        }
        // El de reordenamiento y la sonda de cola van antes que el RTO: si
        // vencen juntos, lo que hacen evita el vencimiento (RFC 8985 7.2).
        if self.t_rack != 0 && ahora >= self.t_rack {
            self.t_rack = 0;
            self.rack_reordenamiento_vencido(ahora);
        }
        if self.t_tlp != 0 && ahora >= self.t_tlp {
            self.t_tlp = 0;
            self.tlp_vencido(ahora);
        }
        if self.t_mtu != 0 && ahora >= self.t_mtu {
            self.t_mtu = 0;
            self.reintentar_mtu();
        }
        if self.t_rexmit != 0 && ahora >= self.t_rexmit {
            self.t_rexmit = 0;
            self.rto_vencido(ahora);
        }
        if self.t_persist != 0 && ahora >= self.t_persist {
            self.persist_n = (self.persist_n + 1).min(16);
            self.sonda_pendiente = true;
            let espera = (self.rto << self.persist_n.min(10)).clamp(RTO_MIN, RTO_MAX);
            self.t_persist = ahora + espera;
        }
        if self.t_keep != 0 && ahora >= self.t_keep {
            match self.keepalive {
                Some(k) if self.keep_sondas >= k.sondas => self.fallar(motivo::TIEMPO_AGOTADO, ev::ERROR),
                Some(k) => {
                    self.keep_sondas += 1;
                    self.sonda_pendiente = true;
                    self.t_keep = ahora + i64::from(k.intervalo_s.max(1)) * SEG;
                }
                None => self.t_keep = 0,
            }
        }
        if self.t_fin != 0 && ahora >= self.t_fin {
            self.t_fin = 0;
            match self.estado {
                Estado::EsperaTiempo | Estado::FinEspera2 => {
                    self.estado = Estado::Cerrada;
                    self.eventos |= ev::CERRADA;
                }
                _ => {}
            }
        }
    }

    /// Venció el temporizador de retransmisión (RFC 6298 5.4 a 5.7).
    fn rto_vencido(&mut self, ahora: i64) {
        match self.estado {
            Estado::SynEnviado | Estado::SynRecibido => {
                let tope = if self.estado == Estado::SynEnviado { REINTENTOS_SYN } else { REINTENTOS_SYNACK };
                if self.retrans >= tope {
                    self.fallar(motivo::TIEMPO_AGOTADO, ev::ERROR);
                    return;
                }
                self.retrans += 1;
                self.rto = (self.rto * 2).min(RTO_MAX);
                self.syn_pendiente = true;
                self.t_rexmit = ahora + self.rto;
                self.seg_retrans += 1;
                self.rtos += 1;
            }
            Estado::EsperaTiempo | Estado::Cerrada => {}
            _ => {
                if self.snd_una == self.snd_max {
                    return;
                }
                // Una sonda de MTU que se perdió no es congestión (RFC 4821 7.6.2).
                if self.sonda_vencida_por_rto(ahora) {
                    return;
                }
                if self.retrans >= REINTENTOS_DATOS {
                    self.fallar(motivo::TIEMPO_AGOTADO, ev::ERROR);
                    return;
                }
                self.retrans += 1;
                self.rtos += 1;
                self.rto = (self.rto * 2).min(RTO_MAX);
                let mss = self.mss_datos();
                if !(self.en_recup && self.por_rto) {
                    let base = self.cwnd.min(self.en_vuelo().max(2 * mss) * 2);
                    self.ssthresh = self.cc.al_vencer(base, mss);
                }
                self.en_recup = true;
                self.por_rto = true;
                self.recover = self.snd_max;
                self.reducida_hasta = Some(self.snd_max);
                self.dupacks = 0;
                self.tlp_fin = None;
                self.tlp_pendiente = false;
                self.t_tlp = 0;
                self.t_rack = 0;
                if self.retrans >= 2 {
                    // Dos vencimientos seguidos: lo marcado por SACK puede haberse
                    // descartado del otro lado (RFC 2018 8); se vuelve a mandar todo.
                    self.marcador.limpiar();
                    self.registro.desmarcar_sacados();
                }
                // Dos vencimientos seguidos con segmentos grandes: puede ser un
                // agujero negro de MTU (RFC 4821 7.7).
                self.detectar_agujero_negro(ahora);
                self.perdidos_por_rto(ahora);
                self.cwnd = self.mss_datos();
                self.reenvio_forzado = true;
                self.rtt_tiempo = None;
                self.t_rexmit = ahora + self.rto;
            }
        }
    }
}
