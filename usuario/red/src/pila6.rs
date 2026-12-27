//! La pila IPv6 del servicio: estado por interfaz, rutas, elección de origen y
//! de destino (RFC 6724), envío con fragmentación en origen, recepción con
//! cabeceras de extensión y reensamblado, ICMPv6 (eco, errores, MTU de la ruta)
//! y las operaciones del protocolo que la usan. El descubrimiento de vecinos,
//! SLAAC, la prueba de direcciones duplicadas y MLD están en `nd6.rs`; DHCPv6
//! en `dhcp6_cliente.rs`. Todo son funciones de `Servicio` (definido en
//! `servicio.rs`) y comparten con IPv4 el bucle local, los sockets UDP, los
//! pings y TCP.
//!
//! # Lo que hace
//! - **Direcciones** por interfaz con su origen (enlace local, SLAAC,
//!   temporal de privacidad, DHCPv6, manual), su estado (en prueba, preferida,
//!   deprecada) y sus vidas; solo las que pasaron la prueba de duplicado se
//!   usan, y solo la preferida se elige para lo nuevo.
//! - **Rutas** por interfaz: prefijos en el enlace (anuncios de router y
//!   direcciones con prefijo), rutas de los anuncios (RFC 4191), routers por
//!   defecto (el alcanzable y de mayor preferencia primero) y redirecciones. Un
//!   destino propio va por el bucle local (`::1` incluido).
//! - **Origen y destino** (RFC 6724): la dirección de origen de cada envío se
//!   elige por ámbito, vigencia, etiqueta de la política, privacidad y prefijo
//!   común, y `ORDENAR_DIRECCIONES` ordena las candidatas de un nombre.
//! - **Enviar**: arma el paquete con el límite de saltos del router (64 por
//!   omisión), lo parte en fragmentos con cabecera de fragmento (identificación
//!   de 32 bits aleatoria) si no cabe en el MTU del camino (mínimo 1280) y
//!   resuelve el salto por NDP. TCP nunca fragmenta: ajusta su segmento.
//! - **Recibir**: valida el paquete (versión, origen que no es de
//!   multidifusión, `::1` solo por el bucle, destino propio o grupo unido);
//!   recorre las cabeceras de extensión con tope de cantidad y de bytes (salto a
//!   salto, destino, enrutamiento que no se atiende, fragmento, y el
//!   «problema de parámetro» del RFC 8200 4.2 para opciones desconocidas);
//!   reensambla fragmentos con los límites de `fragmentos.rs`; y entrega a
//!   ICMPv6, UDP o TCP. Un protocolo que no conoce da «problema de parámetro»
//!   (código 1).
//! - **ICMPv6**: contesta el eco, aprende el MTU de «paquete demasiado grande»
//!   (sin bajar de 1280), entrega «destino inalcanzable» y «tiempo excedido» al
//!   ping, al socket UDP o a la conexión TCP que los causó (solo si cita algo
//!   que se envió), y manda «puerto inalcanzable» a un UDP sin socket,
//!   «problema de parámetro» y «tiempo excedido en el reensamblado», con límite
//!   de frecuencia y sin contestar nunca a un error.
//!
//! # Lo que no hace
//! No procesa cabeceras de enrutamiento ni AH ni ESP (un paquete con ellas se
//! descarta o recibe «problema de parámetro» según el RFC 8200) y no soporta
//! jumbogramas. El reenvío entre interfaces está en `reenvio.rs` y apagado por
//! omisión. El secreto de los identificadores estables (RFC 7217) se genera en
//! cada arranque; quien arranca el servicio lo puede pedir (`SECRETO6`) para
//! guardarlo donde quiera y entregarlo en el arranque siguiente: el servicio
//! no depende de ningún disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::bytes_de;
use biblioteca as nv;
use nv::eprintln;
use nv::tiempo::monotonico;

use red::protocolo::{
    CabeceraDatagrama, CabeceraDatagramaIp, CuerpoAbrirUdp, CuerpoConfig6, CuerpoPingIp, DireccionSocket, EntradaDireccion6, EntradaDnsIp,
    CuerpoReenvio, CuerpoSecreto6, EntradaDominio, EntradaPrefijo6, InfoReenvio, origen_dominio,
    EntradaOrden, EntradaRuta6, MAX_CARGA_UDP_FRAGMENTADA, accion_config6, estado_direccion6, evento, familia, flags6,
    motivo, origen_direccion6, origen_ruta6, tipo_datagrama, tipo_interfaz,
};
use red::trama::{DirIp, IP_DIFUSION, Ip6, Mac, Udp, construir_ethernet, tipo_ethernet};

use crate::servicio::difusion_dirigida;
use red::trama6::{
    BUCLE6, FalloExt, Ipv6, MTU_MINIMO6, NO_ESPECIFICADA, ambito, ambito_de, aplicar_prefijo, codigo_inalcanzable6,
    construir_fragmento6, construir_icmp6, construir_ipv6, construir_udp6, es_enlace_local, es_mapeada_v4, es_multicast, es_no_especificada,
    leer_icmp6, leer_ipv6, leer_udp6, mac_de_grupo, mapear_v4, mismo_prefijo, prefijo_comun, proto6, recorrer_extensiones,
    texto_ip6, tipo_icmp6,
};

use crate::fragmentos::{Clave as ClaveFragmento, Resultado};
use crate::dhcp6_cliente::{Dhcp6Estado, Liberacion};
use crate::nd6::Mld6;
use crate::servicio::{Fallo, Interfaz, Medio, Origen, PingPendiente, SEGUNDO, Salida, Servicio, cuerpo_de, MAX_PINGS};
use crate::tcp_servicio::Cubeta;

// --- Constantes ------------------------------------------------------------------------------

/// Direcciones IPv6 por interfaz como mucho.
pub const MAX_DIRS6: usize = 16;
/// Vecinos recordados por interfaz como mucho.
pub const MAX_VECINOS6: usize = 64;
/// Paquetes que esperan la resolución de un vecino.
pub const MAX_ESPERA_VECINO: usize = 8;
/// Routers, prefijos y rutas de anuncios como mucho por interfaz.
pub const MAX_ROUTERS6: usize = 8;
pub const MAX_PREFIJOS6: usize = 16;
pub const MAX_RUTAS_RA6: usize = 16;
pub const MAX_REDIRECCIONES6: usize = 32;
pub const MAX_RDNSS6: usize = 8;
/// Dominios de búsqueda que se guardan por interfaz y por origen.
pub const MAX_DNSSL6: usize = 8;
/// Caminos con MTU aprendido como mucho.
pub const MAX_CAMINOS6: usize = 64;
/// Cuánto vale lo aprendido del MTU de un camino.
pub const VIGENCIA_MTU6: i64 = 600 * SEGUNDO;
/// Cuánto vive una redirección.
pub const VIGENCIA_REDIRECCION: i64 = 600 * SEGUNDO;
/// Límite de saltos por omisión (RFC 4861 `CurHopLimit`).
pub const LIMITE_POR_OMISION: u8 = 64;
/// Los últimos destinos de un socket UDP que se recuerdan para validar errores ICMP.
pub const ULTIMOS_DESTINOS: usize = 8;

/// El MTU de un camino que se aprendió de «paquete demasiado grande».
pub struct EntradaMtu6 {
    pub destino: Ip6,
    pub mtu: usize,
    pub expira: i64,
}

/// El estado de un vecino (RFC 4861 7.3.2).
pub mod estado_vecino {
    pub const INCOMPLETO: u8 = 0;
    pub const ALCANZABLE: u8 = 1;
    pub const OBSOLETO: u8 = 2;
    pub const RETARDO: u8 = 3;
    pub const SONDEO: u8 = 4;
}

/// Un vecino de la caché de NDP.
pub struct Vecino6 {
    pub ip: Ip6,
    pub mac: Mac,
    /// `estado_vecino::*`.
    pub estado: u8,
    /// Cuándo hay que hacer algo con él (0 = nunca).
    pub proximo: i64,
    pub intentos: u8,
    pub router: bool,
    pub ultimo_uso: i64,
    /// Paquetes que esperan su dirección Ethernet.
    pub espera: Vec<(Vec<u8>, Origen)>,
}

/// Una dirección IPv6 de una interfaz.
#[derive(Clone, Debug)]
pub struct Dir6 {
    pub dir: Ip6,
    pub largo: u8,
    /// `origen_direccion6::*`.
    pub origen: u8,
    /// `estado_direccion6::*`.
    pub estado: u8,
    /// Hasta cuándo es preferida y hasta cuándo es válida (`i64::MAX` = sin fin).
    pub preferida_hasta: i64,
    pub valida_hasta: i64,
    /// La prueba de duplicado: sondas enviadas y cuándo sigue.
    pub dad_enviadas: u8,
    pub dad_proximo: i64,
    /// Cuántas veces se repitió el identificador por un duplicado (RFC 7217).
    pub contador_dad: u8,
    /// El prefijo (64 bits) del que salió, si salió de un anuncio.
    pub prefijo: Ip6,
    pub creada: i64,
    /// Una temporal que ya tiene sucesora.
    pub sucesora: bool,
    /// Cuándo hay que generar su sucesora (temporales).
    pub regenerar_en: i64,
}

/// Un router por defecto de un anuncio.
#[derive(Clone, Debug)]
pub struct Router6 {
    pub ip: Ip6,
    pub vence: i64,
    /// 1 alta, 0 media, -1 baja.
    pub preferencia: i8,
    /// De un anuncio (`false` si lo puso la configuración manual).
    pub anunciado: bool,
}

/// Un prefijo de un anuncio.
#[derive(Clone, Debug)]
pub struct Prefijo6 {
    pub prefijo: Ip6,
    pub largo: u8,
    pub en_enlace: bool,
    pub vence_valido: i64,
}

/// Una ruta de la opción de información de ruta (RFC 4191).
#[derive(Clone, Debug)]
pub struct RutaAnunciada6 {
    pub prefijo: Ip6,
    pub largo: u8,
    pub router: Ip6,
    pub preferencia: i8,
    pub vence: i64,
}

/// Una redirección: para `destino`, el siguiente salto es `salto`.
#[derive(Clone, Debug)]
pub struct Redireccion6 {
    pub destino: Ip6,
    pub salto: Ip6,
    pub vence: i64,
}

/// Cuentas de la pila IPv6 de una interfaz.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contadores6 {
    pub paquetes_rx: u64,
    pub paquetes_tx: u64,
    pub ns_rx: u32,
    pub na_rx: u32,
    pub ra_rx: u32,
    pub rs_tx: u32,
    pub ns_tx: u32,
    pub na_tx: u32,
    pub redirecciones_rx: u32,
    pub mld_tx: u32,
    pub mld_consultas: u32,
    pub errores_tx: u32,
    pub fragmentos_tx: u32,
    pub invalidos: u32,
    pub duplicadas: u32,
}

/// Todo lo de IPv6 de una interfaz.
pub struct Estado6 {
    /// IPv6 funciona en la interfaz (no el bucle: ese lo maneja la pila aparte).
    pub activo: bool,
    /// El usuario lo apagó.
    pub apagado_por_usuario: bool,
    /// Se apagó porque su dirección de enlace local salió repetida.
    pub enlace_local_repetida: bool,
    pub privacidad: bool,
    pub dirs: Vec<Dir6>,
    /// Los grupos de multidifusión a los que se unió (con el instante en que se unió).
    pub grupos: Vec<Ip6>,
    pub vecinos: Vec<Vecino6>,
    pub routers: Vec<Router6>,
    pub prefijos: Vec<Prefijo6>,
    pub rutas: Vec<RutaAnunciada6>,
    pub redirecciones: Vec<Redireccion6>,
    /// Servidores DNS de los anuncios con el instante en que vencen.
    pub rdnss: Vec<(Ip6, i64)>,
    /// Lista de búsqueda de dominios de los anuncios (DNSSL) con el instante en que vence.
    pub dnssl: Vec<(String, i64)>,
    pub administrada: bool,
    pub otra: bool,
    pub hop_limit: u8,
    /// MTU del enlace que dijo un anuncio (0 = ninguno).
    pub mtu_enlace: usize,
    /// ReachableTime y RetransTimer, en milisegundos.
    pub alcanzable_ms: u32,
    pub retrans_ms: u32,
    /// Solicitudes de router enviadas y cuándo se envía la próxima (0 = nunca).
    pub rs_enviados: u8,
    pub rs_proximo: i64,
    pub ra_visto: bool,
    pub mld: Mld6,
    pub dhcp: Dhcp6Estado,
    /// Los `RELEASE` de DHCPv6 que siguen reintentándose aunque el cliente ya empezó de nuevo.
    pub liberaciones: Vec<Liberacion>,
    /// El usuario pidió DHCPv6 aunque el router no lo anuncie.
    pub forzar_dhcp6: bool,
    /// Pide delegación de prefijo (IA_PD) a DHCPv6.
    pub pedir_prefijo: bool,
    /// Ofrece «confirmación rápida» (Rapid Commit) en el `SOLICIT`.
    pub rapid_commit: bool,
    pub secreto: [u8; 16],
    pub cont: Contadores6,
    /// El enlace estuvo arriba alguna vez con IPv6 iniciado.
    pub iniciado: bool,
}

impl Estado6 {
    pub fn nuevo(secreto: [u8; 16]) -> Estado6 {
        Estado6 {
            activo: false,
            apagado_por_usuario: false,
            enlace_local_repetida: false,
            privacidad: true,
            dirs: Vec::new(),
            grupos: Vec::new(),
            vecinos: Vec::new(),
            routers: Vec::new(),
            prefijos: Vec::new(),
            rutas: Vec::new(),
            redirecciones: Vec::new(),
            rdnss: Vec::new(),
            dnssl: Vec::new(),
            administrada: false,
            otra: false,
            hop_limit: LIMITE_POR_OMISION,
            mtu_enlace: 0,
            alcanzable_ms: 30_000,
            retrans_ms: 1000,
            rs_enviados: 0,
            rs_proximo: 0,
            ra_visto: false,
            mld: Mld6::default(),
            dhcp: Dhcp6Estado::nuevo(),
            liberaciones: Vec::new(),
            forzar_dhcp6: false,
            pedir_prefijo: false,
            rapid_commit: true,
            secreto,
            cont: Contadores6::default(),
            iniciado: false,
        }
    }

    /// La posición de una dirección propia.
    pub fn buscar(&self, a: &Ip6) -> Option<usize> {
        self.dirs.iter().position(|d| d.dir == *a)
    }

    /// `true` si está unido al grupo.
    pub fn en_grupo(&self, g: &Ip6) -> bool {
        self.grupos.contains(g)
    }

    /// La dirección de enlace local usable (la que firma ND y MLD).
    pub fn enlace_local(&self) -> Option<Ip6> {
        self.dirs
            .iter()
            .find(|d| es_enlace_local(&d.dir) && d.estado != estado_direccion6::TENTATIVA)
            .map(|d| d.dir)
    }

    /// Cuántas direcciones se pueden usar (no están en prueba).
    pub fn usables(&self) -> usize {
        self.dirs.iter().filter(|d| d.estado != estado_direccion6::TENTATIVA).count()
    }
}

/// La vida restante, en segundos, de algo que vence en `hasta`.
pub fn quedan_s(hasta: i64, ahora: i64) -> u32 {
    if hasta == i64::MAX {
        u32::MAX
    } else {
        ((hasta - ahora).max(0) / SEGUNDO).min(i64::from(u32::MAX - 1)) as u32
    }
}

/// El instante en que vence algo de `s` segundos (`u32::MAX` = nunca).
pub fn vence_en(ahora: i64, s: u32) -> i64 {
    if s == u32::MAX { i64::MAX } else { ahora.saturating_add(i64::from(s).saturating_mul(SEGUNDO)) }
}

/// Un paquete de la capa de red entregado a la de transporte (de cualquiera de las dos familias).
#[derive(Clone, Copy)]
pub struct PaqueteIp<'a> {
    pub origen: DirIp,
    pub destino: DirIp,
    /// Los dos bits ECN del byte de tipo de servicio o clase de tráfico.
    pub ecn: u8,
    pub carga: &'a [u8],
}

// --- Política de RFC 6724 -------------------------------------------------------------------

/// (prefijo, largo, precedencia, etiqueta) de la tabla por omisión (RFC 6724 2.1).
const POLITICA: [(Ip6, u32, u8, u8); 9] = [
    (BUCLE6, 128, 50, 0),
    (NO_ESPECIFICADA, 0, 40, 1),
    ([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0], 96, 35, 4),
    ([0x20, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 16, 30, 2),
    ([0x20, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 32, 5, 5),
    ([0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 7, 3, 13),
    (NO_ESPECIFICADA, 96, 1, 3),
    ([0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 10, 1, 11),
    ([0x3f, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 16, 1, 12),
];

/// La precedencia y la etiqueta de una dirección según la política (la entrada que más bits comparte).
pub fn politica(a: &Ip6) -> (u8, u8) {
    let mut mejor: Option<(u32, u8, u8)> = None;
    for (p, largo, prec, et) in POLITICA.iter() {
        if mismo_prefijo(a, p, *largo) && mejor.is_none_or(|(l, _, _)| *largo >= l) {
            mejor = Some((*largo, *prec, *et));
        }
    }
    mejor.map_or((40, 1), |(_, p, e)| (p, e))
}

/// ¿Es la dirección `a` mejor origen que `b` para `destino`? (RFC 6724 5, reglas 1, 2, 3, 6, 7 y 8.)
fn mejor_origen(a: &Dir6, b: &Dir6, destino: &Ip6, privacidad: bool) -> bool {
    use core::cmp::Ordering::*;
    // Regla 1: la misma dirección.
    if a.dir == *destino && b.dir != *destino {
        return true;
    }
    if b.dir == *destino && a.dir != *destino {
        return false;
    }
    // Regla 2: ámbito apropiado.
    let (sa, sb, sd) = (ambito_de(&a.dir), ambito_de(&b.dir), ambito_de(destino));
    match sa.cmp(&sb) {
        Less => return sa >= sd,
        Greater => return sb < sd,
        Equal => {}
    }
    // Regla 3: evitar las deprecadas.
    let (da, db) = (a.estado == estado_direccion6::DEPRECADA, b.estado == estado_direccion6::DEPRECADA);
    if da != db {
        return !da;
    }
    // Regla 6: la etiqueta que coincide con la del destino.
    let (_, ed) = politica(destino);
    let (ea, eb) = (politica(&a.dir).1 == ed, politica(&b.dir).1 == ed);
    if ea != eb {
        return ea;
    }
    // Regla 7: las temporales (si hay privacidad).
    let (ta, tb) = (a.origen == origen_direccion6::TEMPORAL, b.origen == origen_direccion6::TEMPORAL);
    if ta != tb {
        return ta == privacidad;
    }
    // Regla 8: el prefijo más largo en común (con 128 como tope).
    let (ca, cb) = (prefijo_comun(&a.dir, destino), prefijo_comun(&b.dir, destino));
    if ca != cb {
        return ca > cb;
    }
    // Entre iguales, la más nueva (así una temporal reciente gana a la que está por vencer).
    a.creada > b.creada
}

impl Servicio {
    // --- Direcciones -----------------------------------------------------------------------

    /// `true` si `a` es de esta máquina: `::1` o una dirección usable de alguna interfaz.
    pub fn es_local6(&self, a: &Ip6) -> bool {
        *a == BUCLE6
            || self.interfaces.iter().any(|i| i.v6.dirs.iter().any(|d| d.dir == *a && d.estado != estado_direccion6::TENTATIVA))
    }

    /// `true` si IPv6 funciona en la interfaz: activo, con enlace, y no es el bucle.
    pub fn usable6(&self, idx: usize) -> bool {
        let i = &self.interfaces[idx];
        i.v6.activo && i.enlace.arriba && !matches!(i.medio, Medio::Bucle)
    }

    /// El límite de saltos de lo que sale por la interfaz.
    pub fn limite_saltos(&self, idx: usize) -> u8 {
        self.interfaces[idx].v6.hop_limit.max(1)
    }

    /// El MTU de IPv6 del enlace de la interfaz `idx`: el de la interfaz o el
    /// del anuncio de router, si es menor.
    pub fn mtu_enlace6(&self, idx: usize) -> usize {
        let i = &self.interfaces[idx];
        let base = usize::from(i.mtu);
        if i.v6.mtu_enlace != 0 { base.min(i.v6.mtu_enlace) } else { base }
    }

    /// El MTU para mandar a `destino` por la interfaz `idx`: el del enlace y el
    /// del camino aprendido, si es menor.
    pub fn mtu_efectiva6(&mut self, idx: usize, destino: &Ip6) -> usize {
        let base = self.mtu_enlace6(idx);
        let ahora = monotonico();
        self.mtu_caminos6.retain(|e| e.expira > ahora);
        match self.mtu_caminos6.iter().find(|e| e.destino == *destino) {
            Some(e) => base.min(e.mtu),
            None => base,
        }
        .max(MTU_MINIMO6.min(base))
    }

    /// Recuerda el MTU de un camino tal como lo dejó el sondeo de TCP (puede
    /// subir o bajar respecto de lo que se sabía; nunca por debajo de 1280).
    pub fn recordar_mtu6(&mut self, destino: Ip6, mtu: usize) {
        let mtu = mtu.max(MTU_MINIMO6);
        let ahora = monotonico();
        self.mtu_caminos6.retain(|e| e.expira > ahora);
        match self.mtu_caminos6.iter_mut().find(|e| e.destino == destino) {
            Some(e) => {
                e.mtu = mtu;
                e.expira = ahora + VIGENCIA_MTU6;
            }
            None => {
                if self.mtu_caminos6.len() >= MAX_CAMINOS6 {
                    self.mtu_caminos6.remove(0);
                }
                self.mtu_caminos6.push(EntradaMtu6 { destino, mtu, expira: ahora + VIGENCIA_MTU6 });
            }
        }
    }

    /// Apunta el MTU de un camino (RFC 8201): nunca baja de 1280 y solo si es menor que el que se sabía.
    pub fn aprender_mtu6(&mut self, destino: Ip6, mtu: usize) {
        let mtu = mtu.max(MTU_MINIMO6);
        let ahora = monotonico();
        self.mtu_caminos6.retain(|e| e.expira > ahora);
        match self.mtu_caminos6.iter_mut().find(|e| e.destino == destino) {
            Some(e) => {
                if mtu < e.mtu {
                    e.mtu = mtu;
                }
                e.expira = ahora + VIGENCIA_MTU6;
            }
            None => {
                if self.mtu_caminos6.len() >= MAX_CAMINOS6 {
                    self.mtu_caminos6.remove(0);
                }
                self.mtu_caminos6.push(EntradaMtu6 { destino, mtu, expira: ahora + VIGENCIA_MTU6 });
            }
        }
    }

    // --- Rutas ----------------------------------------------------------------------------------

    /// Por qué no hay ruta: sin enlace, sin IPv6 o sin ruta.
    pub fn motivo_sin_ruta6(&self, forzada: u32) -> u32 {
        let candidatas: Vec<&Interfaz> = self.interfaces.iter().filter(|i| forzada == 0 || i.id == forzada).collect();
        if candidatas.is_empty() {
            return motivo::INTERFAZ_INEXISTENTE;
        }
        if !candidatas.iter().any(|i| i.enlace.arriba) {
            return motivo::SIN_ENLACE;
        }
        if !candidatas.iter().any(|i| i.enlace.arriba && i.v6.activo) {
            return motivo::SIN_IPV6;
        }
        if !candidatas.iter().any(|i| i.enlace.arriba && i.v6.activo && i.v6.usables() > 0) {
            return motivo::SIN_DIRECCION;
        }
        motivo::SIN_RUTA
    }

    /// La interfaz y el salto para llegar a `destino`. `ambito` es la interfaz
    /// de una dirección de enlace local (0 si no se dijo) y `forzada` ≠ 0 limita
    /// a esa interfaz.
    pub fn ruta6_para(&self, destino: &Ip6, ambito: u32, forzada: u32) -> Result<(usize, Ip6), u32> {
        if self.es_local6(destino) {
            if let Some(idx) = self.idx_bucle() {
                return Ok((idx, *destino));
            }
        }
        let limite = if ambito != 0 { ambito } else { forzada };
        let candidatas: Vec<usize> = (0..self.interfaces.len())
            .filter(|&k| {
                let i = &self.interfaces[k];
                self.usable6(k) && (limite == 0 || i.id == limite) && (forzada == 0 || i.id == forzada)
            })
            .collect();
        if candidatas.is_empty() {
            return Err(self.motivo_sin_ruta6(limite));
        }
        // Multidifusión y enlace local: salen por la interfaz que se dijo.
        let en_el_enlace = es_enlace_local(destino) || (es_multicast(destino) && ambito_de(destino) <= ambito::ENLACE);
        if en_el_enlace {
            if candidatas.len() > 1 && limite == 0 {
                return Err(motivo::FALTA_AMBITO);
            }
            return Ok((candidatas[0], *destino));
        }
        if es_multicast(destino) {
            return Ok((candidatas[0], *destino));
        }
        // Lo demás: el prefijo más largo en un enlace, o un router.
        let ahora = monotonico();
        let mut mejor: Option<(u32, u32, usize, Ip6)> = None; // (largo, -metrica, interfaz, salto)
        let mut ofrecer = |largo: u32, metrica: u32, idx: usize, salto: Ip6| {
            let mejor_que = match &mejor {
                None => true,
                Some((l, m, _, _)) => largo > *l || (largo == *l && metrica < *m),
            };
            if mejor_que {
                mejor = Some((largo, metrica, idx, salto));
            }
        };
        for &k in &candidatas {
            let i = &self.interfaces[k];
            let metrica = i.metrica();
            if let Some(r) = i.v6.redirecciones.iter().find(|r| r.destino == *destino && r.vence > ahora) {
                // Lo que una redirección dijo vale más que cualquier ruta.
                return Ok((k, r.salto));
            }
            for p in i.v6.prefijos.iter().filter(|p| p.en_enlace && p.vence_valido > ahora) {
                if mismo_prefijo(destino, &p.prefijo, u32::from(p.largo)) {
                    ofrecer(u32::from(p.largo) + 1000, metrica, k, *destino);
                }
            }
            for d in i.v6.dirs.iter().filter(|d| d.largo < 128 && d.estado != estado_direccion6::TENTATIVA) {
                if mismo_prefijo(destino, &d.dir, u32::from(d.largo)) {
                    ofrecer(u32::from(d.largo) + 1000, metrica, k, *destino);
                }
            }
            for r in i.v6.rutas.iter().filter(|r| r.vence > ahora) {
                if mismo_prefijo(destino, &r.prefijo, u32::from(r.largo)) {
                    ofrecer(u32::from(r.largo), metrica + 1 + (1 - i32::from(r.preferencia)) as u32, k, r.router);
                }
            }
        }
        if let Some((_, _, k, salto)) = mejor {
            return Ok((k, salto));
        }
        // Un router por defecto: el que ya se sabe alcanzar, el de mayor preferencia.
        let mut elegido: Option<(i32, usize, Ip6)> = None;
        for &k in &candidatas {
            let i = &self.interfaces[k];
            let metrica = i.metrica() as i32;
            for r in i.v6.routers.iter().filter(|r| r.vence > ahora) {
                let alcanzable = i.v6.vecinos.iter().any(|v| v.ip == r.ip && v.estado != crate::pila6::estado_vecino::INCOMPLETO);
                let puntos = i32::from(r.preferencia) * 1000 + if alcanzable { 500 } else { 0 } - metrica;
                if elegido.as_ref().is_none_or(|(p, _, _)| puntos > *p) {
                    elegido = Some((puntos, k, r.ip));
                }
            }
        }
        match elegido {
            Some((_, k, ip)) => Ok((k, ip)),
            None => Err(self.motivo_sin_ruta6(limite)),
        }
    }

    /// La dirección de origen para hablarle a `destino` por la interfaz `idx` (RFC 6724 5).
    pub fn origen6_para(&self, idx: usize, destino: &Ip6) -> Option<Ip6> {
        if *destino == BUCLE6 {
            return Some(BUCLE6);
        }
        if self.es_local6(destino) {
            return Some(*destino);
        }
        let i = &self.interfaces[idx];
        let privacidad = i.v6.privacidad;
        let mut mejor: Option<&Dir6> = None;
        for d in i.v6.dirs.iter().filter(|d| d.estado != estado_direccion6::TENTATIVA) {
            // Una dirección de enlace local solo sirve para hablar dentro del enlace.
            if mejor.is_none_or(|m| mejor_origen(d, m, destino, privacidad)) {
                mejor = Some(d);
            }
        }
        mejor.map(|d| d.dir)
    }

    /// `true` si hay por dónde y con qué origen hablarle a `destino`.
    pub fn alcanzable6(&self, destino: &Ip6, ambito_destino: u32) -> Option<(usize, Ip6, Ip6)> {
        let (idx, salto) = self.ruta6_para(destino, ambito_destino, 0).ok()?;
        let origen = self.origen6_para(idx, destino)?;
        // Con solo una dirección de enlace local, lo global no sale.
        if ambito_de(&origen) < ambito_de(destino) && !matches!(self.interfaces[idx].medio, Medio::Bucle) {
            return None;
        }
        Some((idx, salto, origen))
    }

    // --- Enviar -------------------------------------------------------------------------------------

    /// Entrega un paquete IPv6 ya armado: a la cola del bucle, a la multidifusión
    /// de Ethernet o al vecino, resolviéndolo por NDP (si no está, el paquete espera).
    pub fn enviar_ip6(&mut self, idx: usize, salto: Ip6, paquete: Vec<u8>, origen: Origen) -> Result<(), u32> {
        let mac = self.interfaces[idx].mac;
        if paquete.len() > usize::from(self.interfaces[idx].mtu) {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        if matches!(self.interfaces[idx].medio, Medio::Bucle) {
            self.encolar_bucle(idx, paquete)?;
            return Ok(());
        }
        if !self.usable6(idx) {
            return Err(if self.interfaces[idx].enlace.arriba { motivo::SIN_IPV6 } else { motivo::SIN_ENLACE });
        }
        self.interfaces[idx].v6.cont.paquetes_tx += 1;
        if es_multicast(&salto) {
            return self.enviar_trama(idx, construir_ethernet(&mac_de_grupo(&salto), &mac, tipo_ethernet::IPV6, &paquete));
        }
        self.resolver_vecino(idx, salto, paquete, origen)
    }

    /// Envía un paquete IPv6 sin pasar por la resolución de vecinos: ND y MLD,
    /// que van a un grupo o a una dirección Ethernet que ya se sabe.
    pub fn enviar_directo6(&mut self, idx: usize, mac_destino: &Mac, paquete: &[u8]) -> Result<(), u32> {
        let mac = self.interfaces[idx].mac;
        if matches!(self.interfaces[idx].medio, Medio::Bucle) {
            return self.encolar_bucle(idx, paquete.to_vec());
        }
        self.interfaces[idx].v6.cont.paquetes_tx += 1;
        self.enviar_trama(idx, construir_ethernet(mac_destino, &mac, tipo_ethernet::IPV6, paquete))
    }

    /// Arma y envía un paquete IPv6 con `carga` ya con la cabecera de su
    /// protocolo. Si no cabe en el MTU del camino lo parte en fragmentos (salvo
    /// TCP, que ajusta sus segmentos y pide `no_fragmentar`).
    pub fn enviar_paquete6(
        &mut self,
        idx: usize,
        salto: Ip6,
        origen_ip: Ip6,
        destino_ip: Ip6,
        protocolo: u8,
        carga: &[u8],
        clase: u8,
        no_fragmentar: bool,
        origen: Origen,
    ) -> Result<(), u32> {
        // A TCP («no fragmentar») solo lo limita el enlace: mide sus segmentos por
        // el MTU del camino y sus sondas lo pasan a propósito (E-136).
        let mtu = if no_fragmentar { self.mtu_enlace6(idx) } else { self.mtu_efectiva6(idx, &destino_ip) };
        let limite = if matches!(self.interfaces[idx].medio, Medio::Bucle) { LIMITE_POR_OMISION } else { self.limite_saltos(idx) };
        let limite = if self.limite_salida != 0 { self.limite_salida } else { limite };
        if 40 + carga.len() <= mtu {
            let paquete = construir_ipv6(&origen_ip, &destino_ip, protocolo, limite, clase, 0, carga);
            return self.enviar_ip6(idx, salto, paquete, origen);
        }
        if no_fragmentar || carga.len() > 65535 - 8 {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        let por_fragmento = (mtu.saturating_sub(40 + 8) / 8) * 8;
        if por_fragmento == 0 {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        let id = self.tcp.azar.u32();
        let mut desde = 0;
        while desde < carga.len() {
            let hasta = (desde + por_fragmento).min(carga.len());
            let paquete = construir_fragmento6(
                &origen_ip,
                &destino_ip,
                protocolo,
                limite,
                clase,
                id,
                desde,
                hasta < carga.len(),
                &carga[desde..hasta],
            );
            self.interfaces[idx].v6.cont.fragmentos_tx += 1;
            self.enviar_ip6(idx, salto, paquete, origen)?;
            desde = hasta;
        }
        Ok(())
    }

    /// Manda un mensaje ICMPv6 a `destino` por el camino normal (resuelve ruta y origen).
    fn enviar_icmp6_a(
        &mut self,
        destino: Ip6,
        ambito: u32,
        origen_preferido: Option<Ip6>,
        tipo: u8,
        codigo: u8,
        resto: [u8; 4],
        carga: &[u8],
        origen: Origen,
    ) -> Result<(), u32> {
        let (idx, salto) = self.ruta6_para(&destino, ambito, 0)?;
        let origen_ip = match origen_preferido {
            Some(o) if self.interfaces[idx].v6.dirs.iter().any(|d| d.dir == o && d.estado != estado_direccion6::TENTATIVA) || o == BUCLE6 => o,
            _ => self.origen6_para(idx, &destino).ok_or(motivo::SIN_DIRECCION)?,
        };
        let msg = construir_icmp6(&origen_ip, &destino, tipo, codigo, resto, carga);
        self.enviar_paquete6(idx, salto, origen_ip, destino, proto6::ICMP6, &msg, 0, false, origen)
    }

    /// Arma y envía una solicitud de eco.
    pub fn enviar_eco6(&mut self, pid: u32, destino: Ip6, ambito: u32, forzada: u32, identificador: u16, secuencia: u16, largo: u16) -> Result<(), u32> {
        let carga: Vec<u8> = (0..largo).map(|k| k as u8).collect();
        let mut resto = [0u8; 4];
        resto[0..2].copy_from_slice(&identificador.to_be_bytes());
        resto[2..4].copy_from_slice(&secuencia.to_be_bytes());
        let (idx, salto) = self.ruta6_para(&destino, ambito, forzada)?;
        let origen_ip = self.origen6_para(idx, &destino).ok_or(motivo::SIN_DIRECCION)?;
        let msg = construir_icmp6(&origen_ip, &destino, tipo_icmp6::SOLICITUD_ECO, 0, resto, &carga);
        self.enviar_paquete6(idx, salto, origen_ip, destino, proto6::ICMP6, &msg, 0, false, Origen::Ping(pid))
    }

    /// Un error ICMPv6 sobre `original` (el paquete IPv6 que lo causó). No contesta
    /// a errores, ni a un origen que no sea de unidifusión, ni a multidifusión
    /// (salvo «paquete demasiado grande» y «problema de parámetro» código 2), y
    /// no pasa de un tope de frecuencia.
    pub fn enviar_error6(&mut self, idx: usize, original: &[u8], tipo: u8, codigo: u8, resto: [u8; 4]) {
        let Ok(ip) = leer_ipv6(original) else { return };
        if es_no_especificada(&ip.origen) || es_multicast(&ip.origen) {
            return;
        }
        let multicast_destino = es_multicast(&ip.destino);
        let excepcion = tipo == tipo_icmp6::PAQUETE_GRANDE || (tipo == tipo_icmp6::PROBLEMA_PARAMETRO && codigo == 2);
        if multicast_destino && !excepcion {
            return;
        }
        // Nunca un error por un error ICMPv6.
        if ip.siguiente == proto6::ICMP6 && ip.carga.first().is_some_and(|t| *t < 128) {
            return;
        }
        let ahora = monotonico();
        if !self.limite_icmp6.tomar(ahora) {
            return;
        }
        let max = MTU_MINIMO6 - 40 - 8;
        let citado = &original[..original.len().min(max)];
        let ambito = if es_enlace_local(&ip.origen) { self.interfaces[idx].id } else { 0 };
        let origen_ip = (!multicast_destino && self.es_local6(&ip.destino)).then_some(ip.destino);
        let _ = self.enviar_icmp6_a(ip.origen, ambito, origen_ip, tipo, codigo, resto, citado, Origen::Ninguno);
        self.interfaces[idx].v6.cont.errores_tx += 1;
    }

    // --- Recibir ----------------------------------------------------------------------------------

    /// Llegó un paquete IPv6 por el medio de la interfaz (o por el bucle).
    pub fn ipv6_recibido(&mut self, idx: usize, mac_origen: Mac, datos: &[u8]) {
        let ip = match leer_ipv6(datos) {
            Ok(p) => p,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                self.interfaces[idx].v6.cont.invalidos += 1;
                return;
            }
        };
        let es_bucle = matches!(self.interfaces[idx].medio, Medio::Bucle);
        // Soltando un arrendamiento de DHCPv6 se sigue oyendo en la dirección que se usó.
        let liberando = self.interfaces[idx].v6.liberaciones.iter().any(|l| l.origen == ip.destino);
        if !es_bucle && !self.interfaces[idx].v6.activo && !liberando {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        self.interfaces[idx].v6.cont.paquetes_rx += 1;
        // Un origen de multidifusión no existe (RFC 4291 2.7); `::1` solo vive dentro de la máquina.
        if es_multicast(&ip.origen) || (!es_bucle && (ip.origen == BUCLE6 || ip.destino == BUCLE6)) {
            self.interfaces[idx].est.descartadas += 1;
            self.interfaces[idx].v6.cont.invalidos += 1;
            return;
        }
        let mut tentativa = false;
        if es_bucle {
            if !self.es_local6(&ip.destino) {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        } else if es_multicast(&ip.destino) {
            if !self.interfaces[idx].v6.en_grupo(&ip.destino) {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        } else {
            match self.interfaces[idx].v6.buscar(&ip.destino) {
                Some(p) => tentativa = self.interfaces[idx].v6.dirs[p].estado == estado_direccion6::TENTATIVA,
                None if liberando => {}
                // Con el reenvío encendido, lo que va a una dirección de otra interfaz es propio y lo demás se reenvía.
                None if self.reenvio6 && self.es_local6(&ip.destino) => {}
                None if self.reenvio6 => {
                    self.reenviar6(idx, datos, &ip);
                    return;
                }
                None => {
                    self.interfaces[idx].est.descartadas += 1;
                    return;
                }
            }
        }
        // Las cabeceras de extensión.
        let ext = match recorrer_extensiones(ip.siguiente, ip.carga, 40) {
            Ok(e) => e,
            Err(FalloExt::Descartar(_)) => {
                self.interfaces[idx].est.descartadas += 1;
                self.interfaces[idx].v6.cont.invalidos += 1;
                return;
            }
            Err(FalloExt::Parametro { codigo, puntero, solo_unicast }) => {
                self.interfaces[idx].est.descartadas += 1;
                if !(solo_unicast && es_multicast(&ip.destino)) {
                    self.enviar_error6(idx, datos, tipo_icmp6::PROBLEMA_PARAMETRO, codigo, puntero.to_be_bytes());
                }
                return;
            }
        };
        // Sin fragmentos (o un fragmento «atómico»: desplazamiento 0 y sin más).
        let Some(f) = ext.fragmento else {
            self.despachar6(idx, mac_origen, &ip, ext.protocolo, ext.datos, ext.puntero_protocolo, tentativa, datos);
            return;
        };
        if tentativa || es_multicast(&ip.destino) {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        if f.desplazamiento == 0 && !f.mas {
            match recorrer_extensiones(f.siguiente, ext.datos, 0) {
                Ok(e) => self.despachar6(idx, mac_origen, &ip, e.protocolo, e.datos, ext.puntero_protocolo, tentativa, datos),
                Err(_) => self.interfaces[idx].est.descartadas += 1,
            }
            return;
        }
        let clave = ClaveFragmento {
            origen: ip.origen,
            destino: ip.destino,
            protocolo: f.siguiente,
            identificacion: f.identificacion,
            v6: true,
        };
        let ahora = monotonico();
        match self.reensamblador.agregar(ahora, clave, f.desplazamiento, f.mas, ext.datos) {
            Resultado::Incompleto => {}
            Resultado::Descartado(_) => {
                self.interfaces[idx].est.descartadas += 1;
                self.interfaces[idx].v6.cont.invalidos += 1;
            }
            Resultado::Completo(entero) => {
                let armado = construir_ipv6(&ip.origen, &ip.destino, f.siguiente, ip.limite, ip.clase, ip.etiqueta, &entero);
                match recorrer_extensiones(f.siguiente, &entero, 40) {
                    Ok(e) => {
                        let reensamblado = Ipv6 { siguiente: f.siguiente, carga: &entero, ..ip };
                        self.despachar6(idx, mac_origen, &reensamblado, e.protocolo, e.datos, e.puntero_protocolo, false, &armado);
                    }
                    Err(FalloExt::Parametro { codigo, puntero, solo_unicast }) => {
                        if !(solo_unicast && es_multicast(&ip.destino)) {
                            self.enviar_error6(idx, &armado, tipo_icmp6::PROBLEMA_PARAMETRO, codigo, puntero.to_be_bytes());
                        }
                    }
                    Err(FalloExt::Descartar(_)) => self.interfaces[idx].est.descartadas += 1,
                }
            }
        }
    }

    /// Contesta «tiempo excedido en el reensamblado» a lo que venció con su primer fragmento.
    pub fn vencidos6(&mut self) {
        for v in self.reensamblador.tomar_vencidos6() {
            let c = v.clave;
            let invocante = construir_fragmento6(&c.origen, &c.destino, c.protocolo, LIMITE_POR_OMISION, 0, c.identificacion, 0, true, &v.primer_fragmento);
            let Some(idx) = (0..self.interfaces.len()).find(|&k| self.interfaces[k].v6.buscar(&c.destino).is_some()) else { continue };
            self.enviar_error6(idx, &invocante, tipo_icmp6::TIEMPO_EXCEDIDO, 1, [0; 4]);
        }
    }

    /// Entrega un paquete IPv6 completo al protocolo que lleva.
    fn despachar6(
        &mut self,
        idx: usize,
        mac_origen: Mac,
        ip: &Ipv6<'_>,
        protocolo: u8,
        carga: &[u8],
        puntero: u32,
        tentativa: bool,
        original: &[u8],
    ) {
        let id_interfaz = self.interfaces[idx].id;
        let paquete = PaqueteIp { origen: DirIp::V6(ip.origen), destino: DirIp::V6(ip.destino), ecn: ip.ecn(), carga };
        if tentativa && protocolo != proto6::ICMP6 {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        // Lo que no es ICMPv6 no puede venir de `::` (sin dirección no hay quién conteste).
        if es_no_especificada(&ip.origen) && protocolo != proto6::ICMP6 {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        match protocolo {
            proto6::ICMP6 => self.icmp6_recibido(idx, mac_origen, ip, carga, tentativa, original),
            proto6::UDP => self.udp6_recibido(idx, ip, carga, original, id_interfaz),
            proto6::TCP => self.tcp_recibido_ip(idx, &paquete),
            proto6::NADA => {}
            _ => {
                self.interfaces[idx].est.descartadas += 1;
                if !es_multicast(&ip.destino) {
                    self.enviar_error6(idx, original, tipo_icmp6::PROBLEMA_PARAMETRO, 1, puntero.to_be_bytes());
                }
            }
        }
    }

    // --- ICMPv6 ---------------------------------------------------------------------------------------

    fn icmp6_recibido(&mut self, idx: usize, mac_origen: Mac, ip: &Ipv6<'_>, carga: &[u8], tentativa: bool, original: &[u8]) {
        let m = match leer_icmp6(&ip.origen, &ip.destino, carga) {
            Ok(m) => m,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                self.interfaces[idx].v6.cont.invalidos += 1;
                return;
            }
        };
        let es_bucle = matches!(self.interfaces[idx].medio, Medio::Bucle);
        if tentativa && !matches!(m.tipo, tipo_icmp6::SOLICITUD_VECINO | tipo_icmp6::ANUNCIO_VECINO) {
            return;
        }
        match m.tipo {
            tipo_icmp6::SOLICITUD_ECO => {
                // Solo se contesta lo que va a una dirección propia, nunca a un grupo.
                if es_multicast(&ip.destino) || es_no_especificada(&ip.origen) {
                    return;
                }
                let ambito = if es_enlace_local(&ip.origen) { self.interfaces[idx].id } else { 0 };
                let _ = self.enviar_icmp6_a(ip.origen, ambito, Some(ip.destino), tipo_icmp6::RESPUESTA_ECO, 0, m.resto, m.carga, Origen::Ninguno);
            }
            tipo_icmp6::RESPUESTA_ECO => {
                let ident = u16::from_be_bytes([m.resto[0], m.resto[1]]);
                let secuencia = u16::from_be_bytes([m.resto[2], m.resto[3]]);
                let ahora = monotonico();
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == DirIp::V6(ip.origen) && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| (p.id, p.enviado));
                if let Some((id, enviado)) = hallado {
                    let rtt = (ahora - enviado).max(0) as u64;
                    self.terminar_ping_ip(id, Ok((rtt, ip.limite, m.carga.len() as u16)), Some(DirIp::V6(ip.origen)));
                }
            }
            tipo_icmp6::DESTINO_INALCANZABLE | tipo_icmp6::PAQUETE_GRANDE | tipo_icmp6::TIEMPO_EXCEDIDO | tipo_icmp6::PROBLEMA_PARAMETRO => {
                self.inalcanzable6(idx, m.tipo, m.codigo, m.resto, m.carga);
            }
            // Un anfitrión no contesta solicitudes de router.
            tipo_icmp6::SOLICITUD_ROUTER => {}
            tipo_icmp6::SOLICITUD_VECINO | tipo_icmp6::ANUNCIO_VECINO | tipo_icmp6::ANUNCIO_ROUTER | tipo_icmp6::REDIRECCION => {
                if !es_bucle {
                    self.nd_recibido(idx, mac_origen, ip, &m);
                }
            }
            tipo_icmp6::ESCUCHA_CONSULTA => {
                if !es_bucle {
                    self.mld_consulta(idx, ip, &m, original);
                }
            }
            _ => {}
        }
    }

    /// Un router (o el otro extremo) dijo que no llegó algo: `original` trae el
    /// paquete citado. Solo se atiende lo que dice de algo que mandó esta máquina.
    fn inalcanzable6(&mut self, idx: usize, tipo: u8, codigo: u8, resto: [u8; 4], original: &[u8]) {
        let Ok(citado) = leer_ipv6_citado(original) else { return };
        if !self.es_local6(&citado.origen) {
            return;
        }
        let destino = citado.destino;
        let ambito = if es_enlace_local(&destino) { self.interfaces[idx].id } else { 0 };
        let m = match tipo {
            tipo_icmp6::PAQUETE_GRANDE => {
                let mtu = u32::from_be_bytes(resto) as usize;
                if citado.protocolo == proto6::TCP {
                    self.tcp_mtu_menor6(&citado, mtu.max(MTU_MINIMO6));
                } else {
                    self.aprender_mtu6(destino, mtu);
                }
                return;
            }
            tipo_icmp6::DESTINO_INALCANZABLE => {
                if codigo == codigo_inalcanzable6::PUERTO {
                    motivo::PUERTO_INALCANZABLE
                } else {
                    motivo::INALCANZABLE
                }
            }
            tipo_icmp6::TIEMPO_EXCEDIDO => motivo::INALCANZABLE,
            _ => {
                // Problema de parámetro: duro solo si dice «protocolo desconocido» (código 1).
                if codigo == 1 { motivo::INALCANZABLE } else { return }
            }
        };
        let _ = ambito;
        match citado.protocolo {
            proto6::ICMP6 if citado.carga.len() >= 8 && citado.carga[0] == tipo_icmp6::SOLICITUD_ECO => {
                let ident = u16::from_be_bytes([citado.carga[4], citado.carga[5]]);
                let secuencia = u16::from_be_bytes([citado.carga[6], citado.carga[7]]);
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == DirIp::V6(destino) && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| p.id);
                if let Some(id) = hallado {
                    self.terminar_ping_ip(id, Err(m), None);
                }
            }
            proto6::UDP if citado.carga.len() >= 4 => {
                let origen = u16::from_be_bytes([citado.carga[0], citado.carga[1]]);
                let puerto_destino = u16::from_be_bytes([citado.carga[2], citado.carga[3]]);
                self.udp_error_icmp(origen, DirIp::V6(destino), puerto_destino, m);
            }
            proto6::TCP => self.tcp_inalcanzable6(&citado, tipo, codigo),
            _ => {}
        }
    }

    /// Un datagrama UDP de IPv6 llegó.
    fn udp6_recibido(&mut self, idx: usize, ip: &Ipv6<'_>, carga: &[u8], original: &[u8], id_interfaz: u32) {
        let u = match leer_udp6(&ip.origen, &ip.destino, carga) {
            Ok(u) => u,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                self.interfaces[idx].v6.cont.invalidos += 1;
                return;
            }
        };
        if u.puerto_destino == crate::trama6::dhcp6::PUERTO_CLIENTE && (self.interfaces[idx].v6.dhcp.activo() || !self.interfaces[idx].v6.liberaciones.is_empty()) {
            self.dhcp6_recibido(idx, ip, &u);
            return;
        }
        let ambito = if es_enlace_local(&ip.origen) { id_interfaz } else { 0 };
        let entregado = self.entregar_udp_ip(idx, DirIp::V6(ip.origen), ambito, DirIp::V6(ip.destino), ip.limite, &u);
        if !entregado {
            self.interfaces[idx].est.sin_socket += 1;
            // Nadie escucha: se avisa «puerto inalcanzable» (nunca por multidifusión).
            if !es_multicast(&ip.destino) {
                self.enviar_error6(idx, original, tipo_icmp6::DESTINO_INALCANZABLE, codigo_inalcanzable6::PUERTO, [0; 4]);
            }
        }
    }

    // --- Datagramas de sockets ------------------------------------------------------------------------

    /// Entrega un datagrama al socket que tiene el puerto y la familia: el ligado a
    /// esa dirección antes que el de cualquiera; los de difusión y multidifusión,
    /// a todos. `false` si no hay.
    pub fn entregar_udp_ip(&mut self, idx: usize, origen: DirIp, ambito: u32, destino: DirIp, limite: u8, u: &Udp<'_>) -> bool {
        let id_interfaz = self.interfaces[idx].id;
        let fam = match origen {
            DirIp::V4(_) => familia::IPV4,
            DirIp::V6(_) => familia::IPV6,
        };
        let para_todos = match destino {
            DirIp::V4(d) => {
                d[0] & 0xf0 == 0xe0
                    || d == IP_DIFUSION
                    || self.interfaces[idx].config.as_ref().is_some_and(|c| c.mascara != [255; 4] && difusion_dirigida(&c.direccion, &c.mascara) == d)
            }
            DirIp::V6(d) => es_multicast(&d),
        };
        let sirve = |s: &&crate::servicio::SocketUdp| {
            s.puerto == u.puerto_destino
                && (s.interfaz == 0 || s.interfaz == id_interfaz)
                && (s.familia == 0 || s.familia == fam)
                && (s.direccion.is_none() || s.direccion == Some(destino))
        };
        let elegidos: Vec<usize> = if para_todos {
            self.sockets.iter().enumerate().filter(|(_, s)| sirve(s)).map(|(k, _)| k).collect()
        } else {
            let mejor = self
                .sockets
                .iter()
                .position(|s| sirve(&s) && s.direccion.is_some())
                .or_else(|| self.sockets.iter().position(|s| sirve(&s)));
            mejor.into_iter().collect()
        };
        if elegidos.is_empty() {
            return false;
        }
        let mut perdidos = 0;
        for k in elegidos {
            let s = &self.sockets[k];
            let bytes = if s.ampliado {
                let cab = CabeceraDatagramaIp {
                    tipo: tipo_datagrama::RECIBIDO,
                    interfaz: id_interfaz as u16,
                    valor: u32::from(limite),
                    remoto: DireccionSocket::de_dir(origen, u.puerto_origen, ambito),
                    local: DireccionSocket::de_dir(destino, u.puerto_destino, if matches!(destino, DirIp::V6(d) if es_enlace_local(&d)) { id_interfaz } else { 0 }),
                };
                let mut b = Vec::with_capacity(size_of::<CabeceraDatagramaIp>() + u.carga.len());
                b.extend_from_slice(bytes_de(&cab));
                b.extend_from_slice(u.carga);
                b
            } else {
                let (DirIp::V4(o), DirIp::V4(d)) = (origen, destino) else { continue };
                let cab = CabeceraDatagrama {
                    tipo: tipo_datagrama::RECIBIDO,
                    puerto: u.puerto_origen,
                    direccion: o,
                    local: d,
                    puerto_local: u.puerto_destino,
                    interfaz: id_interfaz as u16,
                    valor: 0,
                };
                let mut b = Vec::with_capacity(size_of::<CabeceraDatagrama>() + u.carga.len());
                b.extend_from_slice(bytes_de(&cab));
                b.extend_from_slice(u.carga);
                b
            };
            if s.canal.escribir(&bytes).is_err() {
                // Cola llena o cliente ido: el datagrama se pierde, como en UDP.
                perdidos += 1;
            }
        }
        self.interfaces[idx].est.datagramas_perdidos += perdidos;
        true
    }

    /// Un ICMP de «inalcanzable» (o «puerto inalcanzable») sobre un datagrama de un socket:
    /// solo se le cree si cita un destino al que ese socket envió hace poco.
    pub fn udp_error_icmp(&mut self, puerto_origen: u16, destino: DirIp, puerto_destino: u16, m: u32) {
        let hallado = self
            .sockets
            .iter()
            .find(|s| s.puerto == puerto_origen && s.ultimos.iter().any(|(d, p)| *d == destino && *p == puerto_destino))
            .map(|s| s.id);
        if let Some(id) = hallado {
            self.error_socket(id, m, destino, puerto_destino);
        }
    }

    /// Envía un datagrama desde un socket. `forzada` = 0 elige la ruta; `ambito`
    /// es la interfaz de un destino de enlace local; `local` = dirección de origen
    /// pedida (`None` = la elige el servicio).
    pub fn enviar_udp_ip(
        &mut self,
        socket: u32,
        forzada: u32,
        destino: DirIp,
        ambito: u32,
        puerto: u16,
        local: Option<DirIp>,
        datos: &[u8],
    ) -> Result<(), u32> {
        let (fam_socket, ampliado) = match self.sockets.iter().find(|s| s.id == socket) {
            Some(s) => (s.familia, s.ampliado),
            None => return Err(motivo::SOCKET_INEXISTENTE),
        };
        // Un socket de IPv6 de las dos familias ve a IPv4 como `::ffff:a.b.c.d`.
        let destino = match destino {
            DirIp::V6(a) if es_mapeada_v4(&a) && fam_socket != familia::IPV6 => DirIp::V4([a[12], a[13], a[14], a[15]]),
            d => d,
        };
        match destino {
            DirIp::V4(d) => {
                if fam_socket == familia::IPV6 {
                    return Err(motivo::FAMILIA_INCOMPATIBLE);
                }
                self.recordar_destino(socket, DirIp::V4(d), puerto);
                self.enviar_udp(socket, forzada, d, puerto, datos)
            }
            DirIp::V6(d) => {
                if fam_socket == familia::IPV4 {
                    return Err(motivo::FAMILIA_INCOMPATIBLE);
                }
                let _ = ampliado;
                if datos.len() > MAX_CARGA_UDP_FRAGMENTADA - 20 {
                    return Err(motivo::DATAGRAMA_GRANDE);
                }
                let (puerto_local, interfaz_socket) = match self.sockets.iter().find(|s| s.id == socket) {
                    Some(s) => (s.puerto, s.interfaz),
                    None => return Err(motivo::SOCKET_INEXISTENTE),
                };
                let forzada = if forzada != 0 { forzada } else { interfaz_socket };
                if forzada != 0 && self.indice_de(forzada).is_none() {
                    return Err(motivo::INTERFAZ_INEXISTENTE);
                }
                let (idx, salto) = self.ruta6_para(&d, ambito, forzada)?;
                let origen_ip = match local {
                    Some(DirIp::V6(o)) if !es_no_especificada(&o) => {
                        if !self.es_local6(&o) {
                            return Err(motivo::SIN_DIRECCION);
                        }
                        o
                    }
                    _ => self.origen6_para(idx, &d).ok_or(motivo::SIN_DIRECCION)?,
                };
                self.recordar_destino(socket, DirIp::V6(d), puerto);
                let udp = construir_udp6(&origen_ip, &d, puerto_local, puerto, datos);
                if es_multicast(&d) && !self.sin_bucle_multi && self.grupo_unido(DirIp::V6(d), self.interfaces[idx].id) {
                    let propio = Udp { puerto_origen: puerto_local, puerto_destino: puerto, carga: datos };
                    let ambito = if es_enlace_local(&origen_ip) { self.interfaces[idx].id } else { 0 };
                    self.entregar_udp_ip(idx, DirIp::V6(origen_ip), ambito, DirIp::V6(d), self.limite_salida.max(1), &propio);
                }
                self.enviar_paquete6(idx, salto, origen_ip, d, proto6::UDP, &udp, 0, false, Origen::Udp(socket))
            }
        }
    }

    /// Anota el destino del último envío de un socket (para validar errores ICMP).
    fn recordar_destino(&mut self, socket: u32, destino: DirIp, puerto: u16) {
        if let Some(s) = self.sockets.iter_mut().find(|s| s.id == socket) {
            if let Some(p) = s.ultimos.iter().position(|(d, q)| *d == destino && *q == puerto) {
                s.ultimos.remove(p);
            }
            if s.ultimos.len() >= ULTIMOS_DESTINOS {
                s.ultimos.remove(0);
            }
            s.ultimos.push((destino, puerto));
        }
    }

    // --- Información --------------------------------------------------------------------------------------

    /// Las direcciones IPv6 de una interfaz (0 = todas) para `DIRECCIONES6`.
    pub fn direcciones6(&self, interfaz: u32) -> Vec<EntradaDireccion6> {
        let ahora = monotonico();
        let mut v = Vec::new();
        for i in self.interfaces.iter().filter(|i| interfaz == 0 || i.id == interfaz) {
            if matches!(i.medio, Medio::Bucle) {
                v.push(EntradaDireccion6 {
                    direccion: BUCLE6,
                    interfaz: i.id,
                    largo: 128,
                    origen: origen_direccion6::MANUAL,
                    estado: estado_direccion6::PREFERIDA,
                    _relleno: 0,
                    preferida_s: u32::MAX,
                    valida_s: u32::MAX,
                });
                continue;
            }
            for d in &i.v6.dirs {
                v.push(EntradaDireccion6 {
                    direccion: d.dir,
                    interfaz: i.id,
                    largo: d.largo,
                    origen: d.origen,
                    estado: d.estado,
                    _relleno: 0,
                    preferida_s: quedan_s(d.preferida_hasta, ahora),
                    valida_s: quedan_s(d.valida_hasta, ahora),
                });
            }
        }
        v
    }

    /// Las rutas IPv6: la más específica primero y, a igual prefijo, la de menor métrica.
    pub fn rutas6(&self) -> Vec<EntradaRuta6> {
        let ahora = monotonico();
        let mut rutas: Vec<EntradaRuta6> = Vec::new();
        let pref = |p: i8| -> u8 {
            match p {
                1 => 1,
                -1 => 255,
                _ => 0,
            }
        };
        for i in &self.interfaces {
            let metrica = i.metrica();
            if matches!(i.medio, Medio::Bucle) {
                rutas.push(EntradaRuta6 {
                    destino: BUCLE6,
                    puerta: NO_ESPECIFICADA,
                    largo: 128,
                    origen: origen_ruta6::CONECTADA,
                    preferencia: 0,
                    _relleno: 0,
                    interfaz: i.id,
                    metrica,
                    vigencia_s: u32::MAX,
                });
                continue;
            }
            if !i.enlace.arriba || !i.v6.activo {
                continue;
            }
            let mut enlace_local_visto = false;
            for p in i.v6.prefijos.iter().filter(|p| p.en_enlace && p.vence_valido > ahora) {
                rutas.push(EntradaRuta6 {
                    destino: p.prefijo,
                    puerta: NO_ESPECIFICADA,
                    largo: p.largo,
                    origen: origen_ruta6::CONECTADA,
                    preferencia: 0,
                    _relleno: 0,
                    interfaz: i.id,
                    metrica,
                    vigencia_s: quedan_s(p.vence_valido, ahora),
                });
            }
            for d in i.v6.dirs.iter().filter(|d| d.estado != estado_direccion6::TENTATIVA && d.largo < 128) {
                let red = aplicar_prefijo(&d.dir, u32::from(d.largo));
                if es_enlace_local(&d.dir) {
                    enlace_local_visto = true;
                }
                if rutas.iter().any(|r| r.interfaz == i.id && r.destino == red && r.largo == d.largo) {
                    continue;
                }
                rutas.push(EntradaRuta6 {
                    destino: red,
                    puerta: NO_ESPECIFICADA,
                    largo: d.largo,
                    origen: origen_ruta6::CONECTADA,
                    preferencia: 0,
                    _relleno: 0,
                    interfaz: i.id,
                    metrica,
                    vigencia_s: u32::MAX,
                });
            }
            let _ = enlace_local_visto;
            for r in i.v6.rutas.iter().filter(|r| r.vence > ahora) {
                rutas.push(EntradaRuta6 {
                    destino: r.prefijo,
                    puerta: r.router,
                    largo: r.largo,
                    origen: origen_ruta6::ANUNCIO,
                    preferencia: pref(r.preferencia),
                    _relleno: 0,
                    interfaz: i.id,
                    metrica: metrica + 1,
                    vigencia_s: quedan_s(r.vence, ahora),
                });
            }
            for r in i.v6.routers.iter().filter(|r| r.vence > ahora) {
                rutas.push(EntradaRuta6 {
                    destino: NO_ESPECIFICADA,
                    puerta: r.ip,
                    largo: 0,
                    origen: if r.anunciado { origen_ruta6::ROUTER } else { origen_ruta6::MANUAL },
                    preferencia: pref(r.preferencia),
                    _relleno: 0,
                    interfaz: i.id,
                    metrica,
                    vigencia_s: quedan_s(r.vence, ahora),
                });
            }
            for r in i.v6.redirecciones.iter().filter(|r| r.vence > ahora) {
                rutas.push(EntradaRuta6 {
                    destino: r.destino,
                    puerta: r.salto,
                    largo: 128,
                    origen: origen_ruta6::REDIRECCION,
                    preferencia: 0,
                    _relleno: 0,
                    interfaz: i.id,
                    metrica,
                    vigencia_s: quedan_s(r.vence, ahora),
                });
            }
        }
        rutas.sort_by(|a, b| b.largo.cmp(&a.largo).then(a.metrica.cmp(&b.metrica)).then(a.preferencia.cmp(&b.preferencia)).then(a.interfaz.cmp(&b.interfaz)));
        rutas
    }

    /// Los servidores DNS de las dos familias, primero los de la interfaz de la
    /// mejor ruta por defecto y después los demás, sin repetir.
    pub fn calcular_dns_ip(&self) -> Vec<EntradaDnsIp> {
        let ahora = monotonico();
        let mut orden: Vec<u32> = Vec::new();
        for r in self.calcular_rutas() {
            if r.destino == [0; 4] && r.mascara == [0; 4] && !orden.contains(&r.interfaz) {
                orden.push(r.interfaz);
            }
        }
        for r in self.rutas6().iter().filter(|r| r.largo == 0) {
            if !orden.contains(&r.interfaz) {
                orden.push(r.interfaz);
            }
        }
        for i in &self.interfaces {
            if i.enlace.arriba && (i.config.is_some() || i.v6.usables() > 0) && !orden.contains(&i.id) {
                orden.push(i.id);
            }
        }
        let mut lista: Vec<EntradaDnsIp> = Vec::new();
        for id in orden {
            let Some(idx) = self.indice_de(id) else { continue };
            let i = &self.interfaces[idx];
            // Primero los que dio el DHCP de IPv4; luego los de DHCPv6 y los anuncios.
            if let Some(c) = &i.config {
                for d in if i.dns_propios.is_empty() { &c.dns } else { &i.dns_propios } {
                    let mut dir = [0u8; 16];
                    dir[..4].copy_from_slice(d);
                    if !lista.iter().any(|e| e.familia == familia::IPV4 && e.direccion == dir) {
                        lista.push(EntradaDnsIp { direccion: dir, familia: familia::IPV4, _relleno: 0, _relleno2: 0, interfaz: id, vigencia_s: u32::MAX });
                    }
                }
            }
            // Con servidores propios no se consultan los que anuncie la red.
            if !i.v6.activo || !i.dns_propios.is_empty() {
                continue;
            }
            for d in &i.v6.dhcp.dns {
                if !lista.iter().any(|e| e.familia == familia::IPV6 && e.direccion == *d) {
                    lista.push(EntradaDnsIp { direccion: *d, familia: familia::IPV6, _relleno: 0, _relleno2: 0, interfaz: id, vigencia_s: quedan_s(i.v6.dhcp.dns_hasta, ahora) });
                }
            }
            for (d, hasta) in i.v6.rdnss.iter().filter(|(_, h)| *h > ahora) {
                if !lista.iter().any(|e| e.familia == familia::IPV6 && e.direccion == *d) {
                    lista.push(EntradaDnsIp { direccion: *d, familia: familia::IPV6, _relleno: 0, _relleno2: 0, interfaz: id, vigencia_s: quedan_s(*hasta, ahora) });
                }
            }
        }
        lista
    }

    /// Ordena y filtra candidatas según RFC 6724 6: las que no tienen cómo salir
    /// se quitan; las demás van en el orden en que conviene intentarlas.
    pub fn ordenar_destinos(&self, candidatas: &[DireccionSocket]) -> Vec<EntradaOrden> {
        struct C {
            pos: usize,
            d: DireccionSocket,
            v6d: Ip6,
            origen: Ip6,
            en_origen_deprecada: bool,
            origen_mapeado: bool,
        }
        let mut v: Vec<C> = Vec::new();
        for (pos, d) in candidatas.iter().enumerate() {
            match d.familia {
                familia::IPV4 => {
                    let Some(ip) = d.ip4() else { continue };
                    let Ok((idx, _)) = self.ruta_para(ip, 0) else { continue };
                    let Some(c) = &self.interfaces[idx].config else { continue };
                    let origen = if self.es_local(&ip) { ip } else { c.direccion };
                    v.push(C { pos, d: *d, v6d: mapear_v4(&ip), origen: mapear_v4(&origen), en_origen_deprecada: false, origen_mapeado: true });
                }
                familia::IPV6 => {
                    let Some((idx, _, origen)) = self.alcanzable6(&d.direccion, d.ambito) else { continue };
                    let deprecada = self.interfaces[idx]
                        .v6
                        .dirs
                        .iter()
                        .any(|x| x.dir == origen && x.estado == estado_direccion6::DEPRECADA);
                    v.push(C { pos, d: *d, v6d: d.direccion, origen, en_origen_deprecada: deprecada, origen_mapeado: false });
                }
                _ => {}
            }
        }
        // Orden estable: cada regla decide solo si distingue (RFC 6724 6, reglas 2, 3, 5, 6, 8 y 9).
        v.sort_by(|a, b| {
            use core::cmp::Ordering::*;
            let (da, db) = (ambito_de(&a.v6d), ambito_de(&b.v6d));
            // Regla 2: el ámbito del destino igual al del origen.
            let (ma, mb) = (ambito_de(&a.origen) == da, ambito_de(&b.origen) == db);
            if ma != mb {
                return if ma { Less } else { Greater };
            }
            // Regla 3: evitar origen deprecado.
            if a.en_origen_deprecada != b.en_origen_deprecada {
                return if a.en_origen_deprecada { Greater } else { Less };
            }
            // Regla 5: la etiqueta del origen igual a la del destino.
            let (ea, eb) = (politica(&a.origen).1 == politica(&a.v6d).1, politica(&b.origen).1 == politica(&b.v6d).1);
            if ea != eb {
                return if ea { Less } else { Greater };
            }
            // Regla 6: mayor precedencia.
            let (pa, pb) = (politica(&a.v6d).0, politica(&b.v6d).0);
            if pa != pb {
                return pb.cmp(&pa);
            }
            // Regla 8: ámbito menor.
            if da != db {
                return da.cmp(&db);
            }
            // Regla 9: el prefijo más largo en común con el origen (solo IPv6).
            if !a.origen_mapeado && !b.origen_mapeado {
                let (ca, cb) = (prefijo_comun(&a.origen, &a.v6d), prefijo_comun(&b.origen, &b.v6d));
                if ca != cb {
                    return cb.cmp(&ca);
                }
            }
            a.pos.cmp(&b.pos).then(Equal)
        });
        v.into_iter()
            .map(|c| EntradaOrden { destino: c.d, origen: if c.origen_mapeado { mapeada_a_v4(&c.origen) } else { c.origen }, posicion: c.pos as u32, _relleno: 0 })
            .collect()
    }

    /// El texto del detalle de IPv6 de una interfaz.
    pub fn detalle6(&self, idx: usize) -> String {
        let ahora = monotonico();
        let i = &self.interfaces[idx];
        let v = &i.v6;
        let mut t = String::new();
        if matches!(i.medio, Medio::Bucle) {
            t.push_str("IPv6: ::1/128 (bucle local)\n");
            return t;
        }
        t.push_str(&format!(
            "IPv6: {}{}{}, límite de saltos {}, MTU del anuncio {}, ReachableTime {} ms, RetransTimer {} ms\n",
            if v.activo { "activo" } else { "apagado" },
            if v.enlace_local_repetida { " (la dirección de enlace local salió repetida)" } else { "" },
            if v.privacidad { ", direcciones temporales de privacidad" } else { ", sin direcciones temporales" },
            v.hop_limit,
            if v.mtu_enlace == 0 { String::from("ninguno") } else { format!("{}", v.mtu_enlace) },
            v.alcanzable_ms,
            v.retrans_ms
        ));
        for d in &v.dirs {
            t.push_str(&format!(
                "  dirección {}/{} {} {} preferida {} s válida {} s{}\n",
                texto_ip6(&d.dir),
                d.largo,
                match d.origen {
                    origen_direccion6::ENLACE_LOCAL => "enlace local",
                    origen_direccion6::SLAAC => "SLAAC",
                    origen_direccion6::TEMPORAL => "temporal",
                    origen_direccion6::DHCP6 => "DHCPv6",
                    _ => "manual",
                },
                match d.estado {
                    estado_direccion6::TENTATIVA => "en prueba de duplicado",
                    estado_direccion6::DEPRECADA => "deprecada",
                    _ => "preferida",
                },
                quedan_s(d.preferida_hasta, ahora),
                quedan_s(d.valida_hasta, ahora),
                if d.contador_dad > 0 { format!(" (repetida {} veces)", d.contador_dad) } else { String::new() }
            ));
        }
        t.push_str(&format!(
            "  anuncios de router: {} recibidos; M={} O={}; routers {}; prefijos {}; rutas {}; redirecciones {}\n",
            v.cont.ra_rx,
            v.administrada,
            v.otra,
            v.routers.len(),
            v.prefijos.len(),
            v.rutas.len(),
            v.redirecciones.len()
        ));
        for r in &v.routers {
            t.push_str(&format!("  router {} vence en {} s preferencia {}\n", texto_ip6(&r.ip), quedan_s(r.vence, ahora), r.preferencia));
        }
        for p in &v.prefijos {
            t.push_str(&format!(
                "  prefijo {}/{}{} válido {} s\n",
                texto_ip6(&p.prefijo),
                p.largo,
                if p.en_enlace { " en el enlace" } else { "" },
                quedan_s(p.vence_valido, ahora)
            ));
        }
        for (d, h) in &v.rdnss {
            t.push_str(&format!("  DNS de anuncio {} vence en {} s\n", texto_ip6(d), quedan_s(*h, ahora)));
        }
        t.push_str(&format!("  vecinos: {}", v.vecinos.len()));
        for n in v.vecinos.iter().take(8) {
            t.push_str(&format!(
                " [{} → {} {}{}]",
                texto_ip6(&n.ip),
                red::cliente::texto_mac(&n.mac),
                match n.estado {
                    estado_vecino::INCOMPLETO => "incompleto",
                    estado_vecino::ALCANZABLE => "alcanzable",
                    estado_vecino::OBSOLETO => "obsoleto",
                    estado_vecino::RETARDO => "retardo",
                    _ => "sondeo",
                },
                if n.router { " router" } else { "" }
            ));
        }
        t.push('\n');
        t.push_str(&format!("  grupos: {}\n", v.grupos.iter().map(texto_ip6).collect::<Vec<_>>().join(" ")));
        t.push_str(&format!(
            "  contadores: paquetes rx {} tx {}, NS rx {} tx {}, NA rx {} tx {}, RA rx {}, RS tx {}, MLD tx {}, errores ICMPv6 tx {}, fragmentos tx {}, inválidos {}, duplicadas {}\n",
            v.cont.paquetes_rx,
            v.cont.paquetes_tx,
            v.cont.ns_rx,
            v.cont.ns_tx,
            v.cont.na_rx,
            v.cont.na_tx,
            v.cont.ra_rx,
            v.cont.rs_tx,
            v.cont.mld_tx,
            v.cont.errores_tx,
            v.cont.fragmentos_tx,
            v.cont.invalidos,
            v.cont.duplicadas
        ));
        t.push_str(&self.detalle_dhcp6(idx));
        t
    }

    // --- Operaciones del protocolo ------------------------------------------------------------------

    /// `ABRIR_UDP_IP`.
    pub fn op_abrir_udp_ip(&mut self, conexion: u64, interfaz: u32, puerto: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        let c: CuerpoAbrirUdp = cuerpo_de(p)?;
        let fam = match c.familia {
            0 => 0,
            4 => familia::IPV4,
            6 => familia::IPV6,
            _ => return Err(Fallo::Motivo(motivo::FAMILIA_NO_SOPORTADA)),
        };
        self.abrir_udp(conexion, interfaz, puerto, fam, true)
    }

    /// `PING_IP`.
    pub fn op_ping_ip(&mut self, conexion: u64, peticion: u32, interfaz: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        let c: CuerpoPingIp = cuerpo_de(p)?;
        if self.pings.len() >= MAX_PINGS {
            return Err(Fallo::Motivo(motivo::LIMITE));
        }
        // Como en IPv4: el eco se fragmenta, así que el tope es el del datagrama fragmentado (E-129).
        if c.largo as usize > MAX_CARGA_UDP_FRAGMENTADA {
            return Err(Fallo::Motivo(motivo::DATAGRAMA_GRANDE));
        }
        let destino = c.destino.dir_ip().ok_or(Fallo::Motivo(motivo::FAMILIA_NO_SOPORTADA))?;
        let plazo = i64::from(c.plazo_ms.max(1)) * 1_000_000;
        let id = self.siguiente_ping;
        self.siguiente_ping += 1;
        match destino {
            DirIp::V4(d) => self.enviar_eco(id, d, c.identificador, c.secuencia, c.largo).map_err(Fallo::Motivo)?,
            DirIp::V6(d) => self.enviar_eco6(id, d, c.destino.ambito, interfaz, c.identificador, c.secuencia, c.largo).map_err(Fallo::Motivo)?,
        }
        let ahora = monotonico();
        self.pings.push(PingPendiente {
            id,
            conexion,
            peticion,
            destino,
            identificador: c.identificador,
            secuencia: c.secuencia,
            enviado: ahora,
            limite: ahora + plazo,
            ampliado: true,
        });
        Ok(None)
    }

    /// Termina un ping de cualquiera de las dos familias (`de` = quién contestó).
    pub fn terminar_ping_ip(&mut self, id: u32, resultado: Result<(u64, u8, u16), u32>, de: Option<DirIp>) {
        let Some(pos) = self.pings.iter().position(|p| p.id == id) else { return };
        let p = self.pings.remove(pos);
        match resultado {
            Ok((rtt, limite, bytes)) => {
                let respuesta = red::protocolo::Respuesta { a: rtt, b: u64::from(limite) | (u64::from(bytes) << 16), ..Default::default() };
                let cuerpo = match (p.ampliado, de) {
                    (true, Some(d)) => bytes_de(&DireccionSocket::de_dir(d, 0, 0)).to_vec(),
                    _ => Vec::new(),
                };
                self.responder(p.conexion, p.peticion, Salida { respuesta, cuerpo, ..Default::default() });
            }
            Err(m) => self.responder_fallo(p.conexion, p.peticion, Fallo::Motivo(m)),
        }
    }

    pub fn op_direcciones6(&mut self, interfaz: u32) -> Result<Option<Salida>, Fallo> {
        if interfaz != 0 && self.indice_de(interfaz).is_none() {
            return Err(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE));
        }
        let lista = self.direcciones6(interfaz);
        let lista = &lista[..lista.len().min(red::protocolo::MAX_ENTRADAS_RESPUESTA * 2)];
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaDireccion6>());
        for e in lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    pub fn op_rutas6(&mut self) -> Result<Option<Salida>, Fallo> {
        let lista = self.rutas6();
        let lista = &lista[..lista.len().min(red::protocolo::MAX_ENTRADAS_RESPUESTA * 2)];
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaRuta6>());
        for e in lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    pub fn op_dns_ip(&mut self) -> Result<Option<Salida>, Fallo> {
        let lista = self.calcular_dns_ip();
        let lista = &lista[..lista.len().min(red::protocolo::MAX_ENTRADAS_RESPUESTA)];
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaDnsIp>());
        for e in lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    pub fn op_ordenar(&mut self, cantidad: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        let desde = size_of::<red::protocolo::Peticion>();
        let n = (cantidad as usize).min(64);
        let mut candidatas = Vec::with_capacity(n);
        for k in 0..n {
            let a = desde + k * size_of::<DireccionSocket>();
            let Some(trozo) = p.datos.get(a..a + size_of::<DireccionSocket>()) else { return Err(Fallo::Sistema(nv::Error::FormatoInvalido)) };
            candidatas.push(administrador::leer::<DireccionSocket>(trozo).map_err(Fallo::Sistema)?);
        }
        let orden = self.ordenar_destinos(&candidatas);
        let mut cuerpo = Vec::with_capacity(orden.len() * size_of::<EntradaOrden>());
        for e in &orden {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: orden.len() as u32, cantidad: orden.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    /// La lista de búsqueda de dominios: primero los de la interfaz de la mejor ruta por defecto
    /// (como los servidores DNS) y dentro de cada una, DHCP, DHCPv6 y anuncios de router; sin repetir.
    pub fn calcular_dominios(&self) -> Vec<EntradaDominio> {
        let ahora = monotonico();
        let mut orden: Vec<u32> = Vec::new();
        for r in self.calcular_rutas() {
            if r.destino == [0; 4] && r.mascara == [0; 4] && !orden.contains(&r.interfaz) {
                orden.push(r.interfaz);
            }
        }
        for r in self.rutas6().iter().filter(|r| r.largo == 0) {
            if !orden.contains(&r.interfaz) {
                orden.push(r.interfaz);
            }
        }
        for i in &self.interfaces {
            if i.enlace.arriba && !orden.contains(&i.id) {
                orden.push(i.id);
            }
        }
        let mut lista: Vec<EntradaDominio> = Vec::new();
        let poner = |lista: &mut Vec<EntradaDominio>, nombre: &str, interfaz: u32, vigencia_s: u32, origen: u8| {
            if nombre.is_empty() || nombre.len() > 255 || lista.iter().any(|e| e.nombre_texto() == nombre) {
                return;
            }
            let mut e = EntradaDominio { interfaz, vigencia_s, origen, largo: nombre.len() as u8, ..EntradaDominio::default() };
            e.nombre[..nombre.len()].copy_from_slice(nombre.as_bytes());
            lista.push(e);
        };
        for id in orden {
            let Some(idx) = self.indice_de(id) else { continue };
            let i = &self.interfaces[idx];
            if let Some(c) = &i.config {
                let vig = if c.hasta == 0 { u32::MAX } else { quedan_s(c.hasta, ahora) };
                for d in &c.dominios {
                    poner(&mut lista, d, id, vig, origen_dominio::DHCP4);
                }
            }
            if !i.v6.activo {
                continue;
            }
            if i.v6.dhcp.dns_hasta > ahora {
                for d in &i.v6.dhcp.dominios {
                    poner(&mut lista, d, id, quedan_s(i.v6.dhcp.dns_hasta, ahora), origen_dominio::DHCP6);
                }
            }
            for (d, hasta) in i.v6.dnssl.iter().filter(|(_, h)| *h > ahora) {
                poner(&mut lista, d, id, quedan_s(*hasta, ahora), origen_dominio::ANUNCIO);
            }
        }
        lista
    }

    pub fn op_dominios(&mut self) -> Result<Option<Salida>, Fallo> {
        let lista = self.calcular_dominios();
        let lista = &lista[..lista.len().min(red::protocolo::MAX_ENTRADAS_RESPUESTA)];
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaDominio>());
        for e in lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    /// Los prefijos delegados por DHCPv6 de una interfaz (0 = todas).
    pub fn op_prefijos6(&mut self, interfaz: u32) -> Result<Option<Salida>, Fallo> {
        let ahora = monotonico();
        let mut lista: Vec<EntradaPrefijo6> = Vec::new();
        for i in &self.interfaces {
            if interfaz != 0 && i.id != interfaz {
                continue;
            }
            for p in &i.v6.dhcp.prefijos {
                if p.valido_hasta <= ahora {
                    continue;
                }
                lista.push(EntradaPrefijo6 {
                    prefijo: p.prefijo,
                    largo: p.largo,
                    _relleno: [0; 3],
                    interfaz: i.id,
                    preferida_s: quedan_s(p.preferido_hasta, ahora),
                    valida_s: quedan_s(p.valido_hasta, ahora),
                    _relleno2: 0,
                });
            }
        }
        let lista = &lista[..lista.len().min(red::protocolo::MAX_ENTRADAS_RESPUESTA)];
        let mut cuerpo = Vec::with_capacity(lista.len() * size_of::<EntradaPrefijo6>());
        for e in lista {
            cuerpo.extend_from_slice(bytes_de(e));
        }
        let respuesta = red::protocolo::Respuesta { total: lista.len() as u32, cantidad: lista.len() as u32, ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    fn info_reenvio(&self) -> InfoReenvio {
        InfoReenvio {
            ipv4: u32::from(self.reenvio4),
            ipv6: u32::from(self.reenvio6),
            reenviados4: self.reenviados4,
            reenviados6: self.reenviados6,
            descartados4: self.descartados4,
            descartados6: self.descartados6,
        }
    }

    /// `REENVIO`: consultar (cualquier conexión) o fijar (solo la que arrancó el servicio).
    pub fn op_reenvio(&mut self, clave: u64, valor: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        if valor != 0 {
            if clave != self.clave_inicial {
                return Err(Fallo::Sistema(nv::Error::SinDerechos));
            }
            let c: CuerpoReenvio = cuerpo_de(p)?;
            let (v4, v6) = (c.ipv4 != 0, c.ipv6 != 0);
            if v4 != self.reenvio4 {
                self.reenvio4 = v4;
                eprintln!("red: reenvío de paquetes IPv4 {}", if v4 { "encendido" } else { "apagado" });
            }
            if v6 != self.reenvio6 {
                self.reenvio6 = v6;
                eprintln!("red: reenvío de paquetes IPv6 {}", if v6 { "encendido" } else { "apagado" });
            }
        }
        let cuerpo = bytes_de(&self.info_reenvio()).to_vec();
        Ok(Some(Salida { respuesta: red::protocolo::Respuesta::default(), cuerpo, manijas: Vec::new() }))
    }

    /// `SECRETO6`: pedir o entregar el secreto de los identificadores de IPv6 (solo la conexión inicial).
    pub fn op_secreto6(&mut self, clave: u64, valor: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        if clave != self.clave_inicial {
            return Err(Fallo::Sistema(nv::Error::SinDerechos));
        }
        if valor != 0 {
            let c: CuerpoSecreto6 = cuerpo_de(p)?;
            self.secreto6_entregado = true;
            if c.secreto != self.secreto6 {
                self.v6_cambiar_secreto(c.secreto);
            }
        }
        let cuerpo = bytes_de(&CuerpoSecreto6 { secreto: self.secreto6 }).to_vec();
        let respuesta = red::protocolo::Respuesta { a: u64::from(self.secreto6_entregado), ..Default::default() };
        Ok(Some(Salida { respuesta, cuerpo, manijas: Vec::new() }))
    }

    /// `CONFIG6`.
    pub fn op_config6(&mut self, interfaz: u32, p: &nv::canal::Peticion) -> Result<Option<Salida>, Fallo> {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        if self.interfaces[idx].tipo == tipo_interfaz::BUCLE {
            return Err(Fallo::Sistema(nv::Error::NoSoportado));
        }
        let c: CuerpoConfig6 = cuerpo_de(p)?;
        match c.accion {
            accion_config6::REINICIAR => self.v6_reiniciar(idx),
            accion_config6::ACTIVAR => self.v6_activar_usuario(idx, c.a != 0),
            accion_config6::PRIVACIDAD => self.v6_privacidad(idx, c.a != 0),
            accion_config6::FIJAR_DIRECCION => {
                if c.largo == 0 || c.largo > 128 || es_multicast(&c.direccion) || es_no_especificada(&c.direccion) || c.direccion == BUCLE6 {
                    return Err(Fallo::Sistema(nv::Error::ArgumentoInvalido));
                }
                self.v6_fijar_direccion(idx, c.direccion, c.largo as u8).map_err(Fallo::Motivo)?;
            }
            accion_config6::QUITAR_DIRECCION => self.v6_quitar_direccion(idx, &c.direccion).map_err(Fallo::Motivo)?,
            accion_config6::FIJAR_PUERTA => {
                if !es_enlace_local(&c.direccion) {
                    return Err(Fallo::Sistema(nv::Error::ArgumentoInvalido));
                }
                self.v6_fijar_puerta(idx, c.direccion, c.a)
            }
            accion_config6::FORZAR_DHCP6 => self.v6_forzar_dhcp6(idx, c.a != 0),
            accion_config6::PEDIR_PREFIJO => self.v6_pedir_prefijo(idx, c.a != 0),
            accion_config6::RAPID_COMMIT => self.v6_rapid_commit(idx, c.a != 0),
            _ => return Err(Fallo::Sistema(nv::Error::NoSoportado)),
        }
        Ok(Some(Salida::default()))
    }

    /// El evento de que cambiaron las direcciones IPv6 de una interfaz.
    pub fn avisar_direcciones6(&mut self, idx: usize) {
        let id = self.interfaces[idx].id;
        let n = self.interfaces[idx].v6.usables() as u64;
        self.emitir(evento::DIRECCION6, id, n);
    }

    /// Las banderas que `InfoInterfaz` muestra de IPv6.
    pub fn banderas6(i: &Interfaz) -> u16 {
        let v = &i.v6;
        let mut f = 0;
        if v.activo {
            f |= flags6::ACTIVO;
        }
        if v.privacidad {
            f |= flags6::PRIVACIDAD;
        }
        if v.administrada {
            f |= flags6::ADMINISTRADA;
        }
        if v.otra {
            f |= flags6::OTRA;
        }
        if v.routers.iter().any(|r| r.vence > monotonico()) {
            f |= flags6::ROUTER;
        }
        if v.enlace_local_repetida {
            f |= flags6::ENLACE_LOCAL_REPETIDA;
        }
        if v.dhcp.tiene_arrendamiento() {
            f |= flags6::DHCP6;
        }
        f
    }

    /// Crea el limitador de frecuencia de los errores ICMPv6 (100 por segundo, ráfaga de 50).
    pub fn limitador_icmp6() -> Cubeta {
        Cubeta::nueva(100, 50)
    }
}

/// Un paquete citado por un error ICMPv6.
pub struct Citado<'a> {
    pub origen: Ip6,
    pub destino: Ip6,
    /// El protocolo de la carga (tras las cabeceras de extensión que se pudieron recorrer).
    pub protocolo: u8,
    pub carga: &'a [u8],
}

/// Lee el paquete que cita un error: puede venir cortado, así que solo hace falta la
/// cabecera fija y lo que quepa de las de extensión.
pub fn leer_ipv6_citado(datos: &[u8]) -> Result<Citado<'_>, &'static str> {
    if datos.len() < 40 || datos[0] >> 4 != 6 {
        return Err("el paquete citado no es IPv6");
    }
    let mut origen = [0u8; 16];
    let mut destino = [0u8; 16];
    origen.copy_from_slice(&datos[8..24]);
    destino.copy_from_slice(&datos[24..40]);
    let mut nh = datos[6];
    let mut pos = 40usize;
    // Cabeceras de extensión conocidas que se saltan sin validar (es un paquete nuestro).
    for _ in 0..8 {
        match nh {
            proto6::SALTO_A_SALTO | proto6::DESTINO | proto6::ENRUTAMIENTO => {
                let Some(h) = datos.get(pos..pos + 2) else { return Err("cabecera de extensión citada cortada") };
                nh = h[0];
                pos += (usize::from(h[1]) + 1) * 8;
            }
            proto6::FRAGMENTO => {
                let Some(h) = datos.get(pos..pos + 8) else { return Err("cabecera de fragmento citada cortada") };
                nh = h[0];
                pos += 8;
            }
            _ => break,
        }
    }
    let carga = datos.get(pos..).unwrap_or(&[]);
    Ok(Citado { origen, destino, protocolo: nh, carga })
}

impl crate::pila6::Citado<'_> {
    /// Los puertos de TCP citados (`origen`, `destino`) y el número de secuencia.
    pub fn tcp(&self) -> Option<(u16, u16, u32)> {
        if self.carga.len() < 8 {
            return None;
        }
        Some((
            u16::from_be_bytes([self.carga[0], self.carga[1]]),
            u16::from_be_bytes([self.carga[2], self.carga[3]]),
            u32::from_be_bytes([self.carga[4], self.carga[5], self.carga[6], self.carga[7]]),
        ))
    }
}

/// La dirección IPv4 que va dentro de una dirección mapeada (en los primeros 4 bytes).
fn mapeada_a_v4(a: &Ip6) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[..4].copy_from_slice(&a[12..16]);
    r
}
