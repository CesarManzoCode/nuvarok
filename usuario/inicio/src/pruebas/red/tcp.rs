//! Pruebas de la pila TCP/IPv4 del servicio `red` (parte de la sección de red;
//! usa sus utilidades y la interfaz externa simulada):
//!
//! - **Bucle local** (`lo`, 127.0.0.0/8): UDP entre dos sockets de la máquina,
//!   incluido un datagrama de 60 000 bytes que se fragmenta y se reensambla, y
//!   lo que se envía a la dirección propia de la Ethernet sin sacar una trama.
//! - **TCP por el bucle**: aceptar, conectar, 6 MiB en un sentido y 2 MiB en el
//!   otro con el contenido comprobado byte a byte, cierre ordenado con
//!   TIME_WAIT, cierre a medias, RST (`abortar`), rechazo de un puerto cerrado,
//!   aviso de conexión lista, plazo de aceptar, opciones.
//! - **TCP contra el par simulado**: el servicio abre una conexión (opciones del
//!   SYN, número de secuencia distinto en cada una, datos en los dos sentidos,
//!   retransmisión por RTO, descubrimiento del MTU por ICMP, validación de RST
//!   de RFC 5961, cierre), reintenta el SYN y se rinde en el plazo, y recibe el
//!   rechazo de un puerto cerrado.
//! - **SYN flood y cookies**: 70 SYN a un puerto que escucha (pasados los 64
//!   embrionarios se contestan con cookie), y se completan una conexión
//!   corriente y una de cookie, con datos; un ACK falso recibe RST.
//! - **Fragmentos IPv4**: lo que se envía a 3000 bytes sale en tres fragmentos
//!   que reconstruyen el datagrama; lo que llega fragmentado y desordenado se
//!   reensambla; un duplicado no se entrega dos veces y un solapamiento con
//!   contenido distinto invalida el datagrama.
//! - **Red real**: una consulta DNS (UDP) al servidor que dio el DHCP y una
//!   conexión TCP a su puerto 53 con una consulta por TCP. Sin enlace o sin
//!   servidor DNS se muestra como no soportado.
//!
//! Nada de esto toca ningún disco. Lo que sale por la interfaz simulada no
//! llega a la red real.

use super::*;

use nv::tiempo::monotonico;
use red::dns::{ErrorDns, PUERTO_DNS, Resolutor, TipoRegistro, construir_consulta, leer_respuesta};
use red::protocolo::{MAX_CARGA_UDP_FRAGMENTADA, estado_tcp};
use red::trama::{
    OpcionesTcp, SegmentoTcp, banderas_tcp as bt, construir_ipv4_fragmento, construir_tcp, leer_tcp, suma_pseudocabecera_ip4,
};
use red::{ConexionTcp, DirSocket};

const LO: Ip4 = [127, 0, 0, 1];
/// Lo que se manda en un sentido y en el otro por el bucle.
const TOTAL_ENVIO: u64 = 6 * 1024 * 1024;
const TOTAL_RESPUESTA: u64 = 2 * 1024 * 1024;
/// El patrón de la respuesta empieza en otro lugar que el del envío.
const DESPLAZAMIENTO_RESPUESTA: u64 = 1 << 40;

// --- Utilidades ----------------------------------------------------------------------------------

/// El byte número `k` del flujo de prueba: cualquier desplazamiento o repetición se nota.
pub(super) fn patron(k: u64) -> u8 {
    ((k.wrapping_mul(0x9e37_79b1) >> 11) as u8) ^ ((k >> 9) as u8)
}

pub(super) fn llenar(buf: &mut [u8], desde: u64) {
    for (i, b) in buf.iter_mut().enumerate() {
        *b = patron(desde + i as u64);
    }
}

/// El primer byte distinto del patrón, si lo hay.
pub(super) fn comprobar(buf: &[u8], desde: u64) -> Option<u64> {
    buf.iter().enumerate().find(|(i, b)| **b != patron(desde + *i as u64)).map(|(i, _)| desde + i as u64)
}

pub(super) fn leer_exacto(c: &mut ConexionTcp, destino: &mut [u8], ms: u64) -> Result<(), Falla> {
    let limite = plazo_ms(ms);
    let mut hecho = 0;
    while hecho < destino.len() {
        let n = r(c.recibir(&mut destino[hecho..], limite), "red: recibir de la conexión TCP")?;
        if n == 0 {
            return Err(Falla::texto(format!("la conexión se cerró después de {} de {} bytes esperados", hecho, destino.len())));
        }
        hecho += n;
    }
    Ok(())
}

/// Lee hasta el fin de datos (`Ok(0)`) y devuelve lo que llegó.
pub(super) fn leer_hasta_el_fin(c: &mut ConexionTcp, ms: u64) -> Result<Vec<u8>, Falla> {
    let limite = plazo_ms(ms);
    let mut todo = Vec::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = r(c.recibir(&mut buf, limite), "red: recibir de la conexión TCP")?;
        if n == 0 {
            return Ok(todo);
        }
        todo.extend_from_slice(&buf[..n]);
    }
}

/// Una conexión por el bucle: el que escucha, quien conecta y quien acepta.
fn par_en_bucle(p: &Prueba) -> Result<(red::EscuchaTcp, ConexionTcp, ConexionTcp), Falla> {
    let escucha = r(p.cliente.escuchar_tcp(DirSocket::v4(LO, 0), 16, 0), "red: ESCUCHAR_TCP")?;
    let puerto = escucha.puerto();
    let a = r(p.cliente.conectar_tcp(DirSocket::v4(LO, puerto), None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP por el bucle")?;
    let b = r(p.cliente.aceptar(&escucha, Duracion::desde_s(5)), "red: ACEPTAR_TCP")?;
    Ok((escucha, a, b))
}

/// Espera a que la conexión `id` llegue al estado `quiere`. `dueno` es la conexión
/// con el servicio que abrió o aceptó el socket: solo a ella le contesta `ESTADO_TCP`.
fn esperar_estado(dueno: &Cliente, id: u32, ms: u64, quiere: u8, que: &str) -> Result<red::protocolo::InfoTcp, Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    loop {
        let info = r(dueno.estado_tcp(id), "red: ESTADO_TCP")?;
        if info.estado == quiere {
            return Ok(info);
        }
        if limite.vencido() {
            return Err(Falla::texto(format!("en {} ms no se logró {}; la conexión está en el estado {} (se quería {})", ms, que, info.estado, quiere)));
        }
        hilo::dormir(Duracion::desde_ms(10));
    }
}

// --- Lo que se ve del TCP del par simulado ------------------------------------------------------------

pub(super) struct TcpVisto {
    pub(super) eth_destino: Mac,
    pub(super) ip_origen: Ip4,
    pub(super) ip_destino: Ip4,
    pub(super) no_fragmentar: bool,
    /// Largo total del paquete IP.
    pub(super) total: usize,
    pub(super) puerto_origen: u16,
    pub(super) puerto_destino: u16,
    pub(super) seq: u32,
    pub(super) ack: u32,
    pub(super) banderas: u8,
    pub(super) opciones: OpcionesTcp,
    pub(super) carga: Vec<u8>,
}

pub(super) fn tcp_visto(t: &[u8]) -> Option<TcpVisto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::TCP || ip.fragmentado {
        return None;
    }
    let s = leer_tcp(&ip.origen, &ip.destino, ip.carga).ok()?;
    Some(TcpVisto {
        eth_destino: e.destino,
        ip_origen: ip.origen,
        ip_destino: ip.destino,
        no_fragmentar: ip.no_fragmentar,
        total: 20 + ip.carga.len(),
        puerto_origen: s.puerto_origen,
        puerto_destino: s.puerto_destino,
        seq: s.seq,
        ack: s.ack,
        banderas: s.banderas,
        opciones: s.opciones,
        carga: s.carga.to_vec(),
    })
}

/// Una trama Ethernet con un segmento TCP del par al servicio.
pub(super) fn trama_tcp(ip_origen: Ip4, ip_destino: Ip4, seg: &SegmentoTcp) -> Vec<u8> {
    let carga = construir_tcp(|largo| suma_pseudocabecera_ip4(&ip_origen, &ip_destino, protocolo_ip::TCP, largo), seg);
    trama_ip(MAC_PAR, MAC_PROPIA, ip_origen, ip_destino, protocolo_ip::TCP, &carga)
}

/// Un lado de una conversación TCP que lleva el par simulado.
struct Corriente {
    puerto_par: u16,
    puerto_servicio: u16,
    /// Lo próximo que el par enviará y lo próximo que espera del servicio.
    seq_par: u32,
    ack_par: u32,
}

impl Corriente {
    fn seg(&self, banderas: u8, carga: &[u8]) -> SegmentoTcp {
        SegmentoTcp {
            puerto_origen: self.puerto_par,
            puerto_destino: self.puerto_servicio,
            seq: self.seq_par,
            ack: self.ack_par,
            banderas,
            ventana: 65535,
            opciones: OpcionesTcp::default(),
            carga: carga.to_vec(),
            ect: false,
        }
    }

    fn enviar(&mut self, par: &Par, banderas: u8, carga: &[u8]) -> Result<(), Falla> {
        par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &self.seg(banderas, carga)))?;
        self.seq_par = self.seq_par.wrapping_add(carga.len() as u32 + u32::from(banderas & (bt::SYN | bt::FIN) != 0));
        Ok(())
    }

    /// Espera un segmento del servicio sin datos ni banderas de control cuyo ACK sea `ack`.
    fn esperar_ack(&self, par: &Par, ack: u32, que: &str) -> Result<TcpVisto, Falla> {
        par.esperar(2000, que, |t| {
            tcp_visto(t).filter(|v| {
                v.puerto_origen == self.puerto_servicio
                    && v.puerto_destino == self.puerto_par
                    && v.banderas & (bt::SYN | bt::FIN | bt::RST) == 0
                    && v.carga.is_empty()
                    && v.ack == ack
            })
        })
    }

    /// Espera un segmento con datos del servicio.
    fn esperar_datos(&self, par: &Par, que: &str) -> Result<TcpVisto, Falla> {
        par.esperar(2000, que, |t| {
            tcp_visto(t).filter(|v| v.puerto_origen == self.puerto_servicio && v.puerto_destino == self.puerto_par && !v.carga.is_empty())
        })
    }
}

impl Par {
    /// El par se presenta por ARP: el servicio aprende su MAC sin esperar a necesitarla.
    fn anunciarse(&self) -> Result<(), Falla> {
        self.vaciar();
        self.enviar(&trama_arp(
            MAC_PROPIA,
            &Arp { operacion: operacion_arp::SOLICITUD, mac_origen: MAC_PAR, ip_origen: IP_PAR, mac_destino: [0; 6], ip_destino: IP_OFRECIDA },
        ))?;
        self.esperar(2000, "la respuesta ARP a la presentación del par", |t| {
            arp_visto(t).filter(|(_, a)| a.operacion == operacion_arp::RESPUESTA && a.ip_origen == IP_OFRECIDA)
        })?;
        Ok(())
    }
}

/// Lo que deja `conectar_aparte`: la conexión con el servicio que abrió el socket
/// (su dueño) y la conexión TCP.
pub(super) type Abierta = Result<(Cliente, ConexionTcp), ErrorRed>;

/// Abre una conexión TCP desde otra conexión con el servicio, en otro hilo
/// (`CONECTAR_TCP` no vuelve hasta ESTABLECIDA y mientras tanto la prueba hace de
/// par). El servicio solo le contesta `ESTADO_TCP` y `OPCION_TCP` de un socket a la
/// conexión que lo abrió (otra recibe `SocketInexistente`), así que el hilo
/// devuelve también esa conexión: lo que se consulte del socket se pide por ella
/// (E-126).
pub(super) fn conectar_aparte(
    p: &Prueba,
    nombre: &str,
    remoto: DirSocket,
    opciones: u32,
    plazo: Duracion,
) -> Result<crate::apoyo::EnSegundoPlano<Abierta>, Falla> {
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    en_segundo_plano(nombre, move || {
        let dueno = Cliente::nuevo(canal);
        let conexion = dueno.conectar_tcp(remoto, None, opciones, plazo)?;
        Ok((dueno, conexion))
    })
}

/// El servicio abre una conexión al par (que hace de servidor): devuelve la
/// conexión, su dueño, su corriente y el SYN que se vio.
fn conectar_al_par(p: &Prueba, par: &Par, puerto: u16, iss_par: u32) -> Result<(ConexionTcp, Cliente, Corriente, TcpVisto), Falla> {
    let hilo = conectar_aparte(p, "tcp-conectar", DirSocket::v4(IP_PAR, puerto), 0, Duracion::desde_s(5))?;
    let syn = par.esperar(3000, "el SYN de la conexión", |t| {
        tcp_visto(t).filter(|v| v.puerto_destino == puerto && v.banderas & (bt::SYN | bt::ACK) == bt::SYN)
    })?;
    let corriente = Corriente { puerto_par: puerto, puerto_servicio: syn.puerto_origen, seq_par: iss_par.wrapping_add(1), ack_par: syn.seq.wrapping_add(1) };
    let synack = SegmentoTcp {
        puerto_origen: puerto,
        puerto_destino: syn.puerto_origen,
        seq: iss_par,
        ack: syn.seq.wrapping_add(1),
        banderas: bt::SYN | bt::ACK,
        ventana: 65535,
        opciones: OpcionesTcp { mss: Some(1460), ..OpcionesTcp::default() },
        carga: Vec::new(),
        ect: false,
    };
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &synack))?;
    par.esperar(3000, "el ACK que completa la conexión", |t| {
        tcp_visto(t).filter(|v| {
            v.puerto_origen == syn.puerto_origen && v.puerto_destino == puerto && v.banderas & (bt::SYN | bt::ACK | bt::RST) == bt::ACK && v.ack == iss_par.wrapping_add(1)
        })
    })?;
    let (dueno, conexion) = hilo.esperar(3000)?.map_err(|e| falla("red: CONECTAR_TCP al par", e))?;
    Ok((conexion, dueno, corriente, syn))
}

// --- Bucle local: UDP -------------------------------------------------------------------------------------

pub fn bucle_udp(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    let lo = lista.iter().find(|i| i.tipo == tipo_interfaz::BUCLE).ok_or_else(|| Falla::texto("no hay interfaz de bucle local («lo») en la lista"))?;
    detalle.push(describir(lo));
    exigir(lo.nombre() == "lo" && lo.direccion == LO && lo.mascara == [255, 0, 0, 0] && lo.enlace == 1, || {
        format!("«lo» no es 127.0.0.1/8 con enlace: {}", describir(lo))
    })?;
    exigir(lo.mtu == 16384, || format!("el MTU del bucle es {}", lo.mtu))?;
    let rutas = r(p.cliente.rutas(), "red: RUTAS")?;
    exigir(rutas.iter().any(|e| e.interfaz == lo.id && e.destino == [127, 0, 0, 0] && e.mascara == [255, 0, 0, 0]), || "falta la ruta 127.0.0.0/8 del bucle".into())?;
    // Ni DHCP ni dirección fija en el bucle.
    exigir(p.cliente.dhcp(lo.id).is_err(), || "el servicio aceptó pedir DHCP en el bucle".into())?;
    exigir(p.cliente.fijar(lo.id, &ConfigFija { direccion: [10, 1, 1, 1], mascara: [255, 0, 0, 0], ..ConfigFija::default() }).is_err(), || {
        "el servicio aceptó fijar otra dirección al bucle".into()
    })?;

    let a = r(p.cliente.abrir_udp(0, 0), "red: ABRIR_UDP")?;
    let b = r(p.cliente.abrir_udp(0, 0), "red: ABRIR_UDP")?;
    r(p.cliente.enviar_udp(&b, LO, a.puerto(), b"por el bucle"), "red: ENVIAR_UDP a 127.0.0.1")?;
    let d = r(a.recibir(plazo_ms(2000)), "red: recibir por el bucle")?;
    exigir(d.datos == b"por el bucle" && d.direccion == LO && d.puerto == b.puerto() && d.local == LO && d.puerto_local == a.puerto(), || {
        format!("el datagrama del bucle llegó de {}:{} a {}:{}", texto_ip(&d.direccion), d.puerto, texto_ip(&d.local), d.puerto_local)
    })?;
    // Todo 127/8 es del bucle: la dirección de origen es la de destino.
    r(p.cliente.enviar_udp(&b, [127, 5, 6, 7], a.puerto(), b"otra de 127"), "red: ENVIAR_UDP a 127.5.6.7")?;
    let d = r(a.recibir(plazo_ms(2000)), "red: recibir de 127.5.6.7")?;
    exigir(d.local == [127, 5, 6, 7] && d.direccion == [127, 5, 6, 7], || format!("llegó de {} a {}", texto_ip(&d.direccion), texto_ip(&d.local)))?;
    // La propia dirección de la Ethernet también vuelve sin salir.
    if let Some(par) = p.par.as_ref() {
        par.vaciar();
        let info = r(p.cliente.interfaz(&nombre_de(p)?), "red: INTERFACES")?.ok_or_else(|| Falla::texto("la interfaz externa no está"))?;
        if info.direccion != [0; 4] {
            r(p.cliente.enviar_udp(&b, info.direccion, a.puerto(), "a mi direccion".as_bytes()), "red: ENVIAR_UDP a la dirección propia")?;
            let d = r(a.recibir(plazo_ms(2000)), "red: recibir de la dirección propia")?;
            exigir(d.datos == "a mi direccion".as_bytes() && d.local == info.direccion, || "el datagrama a la dirección propia no llegó entero".into())?;
            let salidas = par.vaciar();
            exigir(salidas == 0, || format!("un datagrama a la dirección propia sacó {} tramas por la interfaz", salidas))?;
        }
    }
    // Un datagrama de 60 000 bytes: se fragmenta al MTU del bucle (16 384) y se reensambla.
    let mut grande = vec![0u8; 60_000];
    llenar(&mut grande, 77);
    r(p.cliente.enviar_udp(&b, LO, a.puerto(), &grande), "red: ENVIAR_UDP de 60 000 bytes")?;
    let d = r(a.recibir(plazo_ms(3000)), "red: recibir los 60 000 bytes")?;
    exigir(d.datos.len() == grande.len() && comprobar(&d.datos, 77).is_none(), || format!("el datagrama grande llegó con {} bytes o alterado", d.datos.len()))?;
    // El máximo y uno más.
    let maximo = vec![0x33u8; MAX_CARGA_UDP_FRAGMENTADA];
    r(p.cliente.enviar_udp(&b, LO, a.puerto(), &maximo), "red: ENVIAR_UDP del máximo")?;
    let d = r(a.recibir(plazo_ms(3000)), "red: recibir el máximo")?;
    exigir(d.datos == maximo, || "el datagrama máximo llegó alterado".into())?;
    exigir_error(p.cliente.enviar_udp(&b, LO, a.puerto(), &vec![0u8; MAX_CARGA_UDP_FRAGMENTADA + 1]), ErrorRed::DatagramaGrande, "un datagrama de más del máximo")?;
    // Ping.
    let eco = r(p.cliente.ping(LO, &OpcionesPing::default()), "red: PING a 127.0.0.1")?;
    exigir(eco.bytes == 32 && eco.ttl == 64, || format!("el eco del bucle: {} bytes, TTL {}", eco.bytes, eco.ttl))?;
    detalle.push(format!("ping a 127.0.0.1: {}", eco.ida_y_vuelta));
    r(p.cliente.cerrar_udp(a), "red: CERRAR_UDP")?;
    r(p.cliente.cerrar_udp(b), "red: CERRAR_UDP")?;
    Ok(dice(
        "usó UDP, datagramas fragmentados y ping por la interfaz «lo»",
        "127.0.0.1/8 con MTU 16384; el origen es el destino; 60 000 y 65 507 bytes reensamblados; a la dirección propia no sale ninguna trama",
    ))
}

// --- Bucle local: TCP ---------------------------------------------------------------------------------------

/// El lado que acepta: lee todo (comprobando el contenido), responde y cierra.
fn servidor_contador(mut b: ConexionTcp) -> Result<u64, String> {
    let mut buf = vec![0u8; 65536];
    let mut total = 0u64;
    loop {
        match b.recibir(&mut buf, plazo_ms(30_000)) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(k) = comprobar(&buf[..n], total) {
                    return Err(format!("el byte {} llegó distinto de lo enviado", k));
                }
                total += n as u64;
            }
            Err(e) => return Err(format!("recibir después de {} bytes: {}", total, e)),
        }
    }
    b.enviar_todo(&total.to_le_bytes(), plazo_ms(30_000)).map_err(|e| format!("enviar el total: {}", e))?;
    let mut envio = vec![0u8; 65536];
    let mut hecho = 0u64;
    while hecho < TOTAL_RESPUESTA {
        let n = (envio.len() as u64).min(TOTAL_RESPUESTA - hecho) as usize;
        llenar(&mut envio[..n], DESPLAZAMIENTO_RESPUESTA + hecho);
        b.enviar_todo(&envio[..n], plazo_ms(30_000)).map_err(|e| format!("enviar la respuesta ({} bytes hechos): {}", hecho, e))?;
        hecho += n as u64;
    }
    b.cerrar_escritura(plazo_ms(5000)).map_err(|e| format!("cerrar la escritura: {}", e))?;
    Ok(total)
}

pub fn tcp_bucle(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let (escucha, mut a, b) = par_en_bucle(p)?;
    let puerto = escucha.puerto();
    exigir(escucha.local().ip == red::trama::DirIp::V4(LO), || "el puerto que escucha no dice su dirección".into())?;
    exigir(a.remoto() == DirSocket::v4(LO, puerto) && a.local().ip == red::trama::DirIp::V4(LO) && a.local().puerto >= 49152, || {
        format!("la conexión que sale: de {} a {}", a.local(), a.remoto())
    })?;
    exigir(b.local() == a.remoto() && b.remoto() == a.local(), || format!("la conexión aceptada ({} ← {}) no es la imagen de la que salió", b.local(), b.remoto()))?;
    let info = r(p.cliente.estado_tcp(a.id()), "red: ESTADO_TCP")?;
    exigir(info.estado == estado_tcp::ESTABLECIDA && info.mss >= 8000, || format!("estado {} y MSS {} por el bucle", info.estado, info.mss))?;
    detalle.push(format!("MSS {}, ventana de congestión inicial {} bytes, RTO {} ms", info.mss, info.cwnd, info.rto_ms));
    let escucha_info = r(p.cliente.estado_tcp(escucha.id()), "red: ESTADO_TCP del que escucha")?;
    exigir(escucha_info.estado == estado_tcp::ESCUCHA, || "el que escucha no dice que escucha".into())?;

    let hilo = en_segundo_plano("tcp-servidor", move || servidor_contador(b))?;
    let t0 = monotonico();
    let mut envio = vec![0u8; 65536];
    let mut hecho = 0u64;
    while hecho < TOTAL_ENVIO {
        let n = (envio.len() as u64).min(TOTAL_ENVIO - hecho) as usize;
        llenar(&mut envio[..n], hecho);
        r(a.enviar_todo(&envio[..n], plazo_ms(30_000)), "red: enviar por TCP")?;
        hecho += n as u64;
    }
    r(a.cerrar_escritura(plazo_ms(5000)), "red: cerrar la escritura")?;
    let mut cab = [0u8; 8];
    leer_exacto(&mut a, &mut cab, 30_000)?;
    let visto_por_servidor = u64::from_le_bytes(cab);
    exigir(visto_por_servidor == TOTAL_ENVIO, || format!("el servidor dice que recibió {} bytes de {}", visto_por_servidor, TOTAL_ENVIO))?;
    let mut recibido = 0u64;
    let mut buf = vec![0u8; 65536];
    loop {
        let n = r(a.recibir(&mut buf, plazo_ms(30_000)), "red: recibir la respuesta")?;
        if n == 0 {
            break;
        }
        if let Some(k) = comprobar(&buf[..n], DESPLAZAMIENTO_RESPUESTA + recibido) {
            return Err(Falla::texto(format!("el byte {} de la respuesta llegó distinto", k)));
        }
        recibido += n as u64;
    }
    let t1 = monotonico();
    exigir(recibido == TOTAL_RESPUESTA, || format!("la respuesta tiene {} bytes y debía tener {}", recibido, TOTAL_RESPUESTA))?;
    let del_servidor = hilo.esperar(10_000)?;
    exigir(del_servidor == Ok(TOTAL_ENVIO), || format!("el lado que acepta terminó con {:?}", del_servidor))?;
    // Cierre ordenado: quien cerró primero queda en TIME_WAIT.
    let info = esperar_estado(&p.cliente, a.id(), 3000, estado_tcp::ESPERA_TIEMPO, "TIME_WAIT en quien cerró primero")?;
    let ms = ((t1 - t0) / 1_000_000).max(1) as u64;
    let kib_s = (TOTAL_ENVIO + TOTAL_RESPUESTA) * 1000 / ms / 1024;
    detalle.push(format!(
        "{} MiB enviados y {} MiB recibidos en {} ms ({} KiB/s); retransmitidos {}, RTO vencidos {}, recuperaciones {}, ventana de congestión final {}",
        TOTAL_ENVIO >> 20,
        TOTAL_RESPUESTA >> 20,
        ms,
        kib_s,
        info.retransmitidos,
        info.vencimientos_rto,
        info.recuperaciones,
        info.cwnd
    ));
    r(p.cliente.cerrar_tcp(a), "red: CERRAR_TCP")?;
    r(p.cliente.cerrar_escucha(escucha), "red: cerrar el que escucha")?;
    Ok(dice(
        "conectó y aceptó por 127.0.0.1, envió 6 MiB y recibió 2 MiB comprobando cada byte",
        format!("contenido idéntico, FIN en los dos sentidos, TIME_WAIT en quien cerró primero; {} KiB/s", kib_s),
    ))
}

pub fn tcp_bucle_cierres(p: &Prueba, detalle: &mut Vec<String>) -> R {
    // Un puerto cerrado rechaza: RST en respuesta al SYN.
    let (puerto_cerrado, escucha0) = {
        let e = r(p.cliente.escuchar_tcp(DirSocket::v4(LO, 0), 4, 0), "red: ESCUCHAR_TCP")?;
        (e.puerto(), e)
    };
    r(p.cliente.cerrar_escucha(escucha0), "red: cerrar el que escucha")?;
    let t0 = monotonico();
    exigir_error(
        p.cliente.conectar_tcp(DirSocket::v4(LO, puerto_cerrado), None, 0, Duracion::desde_s(5)),
        ErrorRed::ConexionRechazada,
        "conectar a un puerto cerrado",
    )?;
    let rechazo_ms = (monotonico() - t0) / 1_000_000;
    exigir(rechazo_ms < 1000, || format!("el rechazo tardó {} ms", rechazo_ms))?;
    detalle.push(format!("puerto cerrado: rechazado en {} ms", rechazo_ms));

    // Un puerto en uso no se puede abrir dos veces.
    let (escucha, mut a, mut b) = par_en_bucle(p)?;
    exigir_error(p.cliente.escuchar_tcp(DirSocket::v4([0; 4], escucha.puerto()), 4, 0), ErrorRed::PuertoOcupado, "escuchar en un puerto que ya escucha")?;
    // Aceptar con plazo y sin conexión.
    let t0 = monotonico();
    exigir_error(p.cliente.aceptar(&escucha, Duracion::desde_ms(250)), ErrorRed::PlazoVencido, "aceptar sin nadie")?;
    let esperado = (monotonico() - t0) / 1_000_000;
    exigir((200..1500).contains(&esperado), || format!("aceptar con plazo de 250 ms tardó {} ms", esperado))?;

    // Cierre a medias: a deja de enviar y sigue leyendo.
    r(a.enviar_todo(b"ping", plazo_ms(2000)), "red: enviar")?;
    r(a.cerrar_escritura(plazo_ms(2000)), "red: cerrar la escritura")?;
    let recibido = leer_hasta_el_fin(&mut b, 3000)?;
    exigir(recibido == b"ping", || format!("b recibió {:?} antes del fin", recibido))?;
    exigir(matches!(b.recibir(&mut [0u8; 4], plazo_ms(500)), Ok(0)), || "después del FIN b debía seguir leyendo fin de datos".into())?;
    r(b.enviar_todo(b"pong", plazo_ms(2000)), "red: enviar en el sentido que sigue abierto")?;
    r(b.cerrar_escritura(plazo_ms(2000)), "red: cerrar la escritura de b")?;
    let recibido = leer_hasta_el_fin(&mut a, 3000)?;
    exigir(recibido == b"pong", || format!("a recibió {:?} después de su cierre a medias", recibido))?;
    detalle.push(String::from("cierre a medias: a envió y cerró, b respondió y cerró"));
    esperar_estado(&p.cliente, a.id(), 3000, estado_tcp::ESPERA_TIEMPO, "TIME_WAIT en a")?;
    drop(a);
    drop(b);

    // RST: abortar reinicia al otro lado.
    let (escucha2, mut a, mut b) = par_en_bucle(p)?;
    r(a.enviar_todo(b"antes del reinicio", plazo_ms(2000)), "red: enviar")?;
    r(a.abortar(plazo_ms(2000)), "red: abortar")?;
    // Lo que llegó antes se entrega y después viene el reinicio.
    let mut buf = [0u8; 64];
    let mut leido = Vec::new();
    let fin = loop {
        match b.recibir(&mut buf, plazo_ms(3000)) {
            Ok(0) => break Ok(()),
            Ok(n) => leido.extend_from_slice(&buf[..n]),
            Err(e) => break Err(e),
        }
    };
    exigir(fin == Err(ErrorRed::ConexionReiniciada), || format!("tras abortar, b terminó con {:?} y no con ConexionReiniciada", fin))?;
    esperar_estado(&p.cliente, b.id(), 2000, estado_tcp::CERRADO, "estado cerrado después del RST")?;
    detalle.push(format!("abortar: b recibió {} bytes y después el reinicio", leido.len()));
    drop(a);
    drop(b);

    // Opciones.
    let mut a = r(p.cliente.conectar_tcp(DirSocket::v4(LO, escucha2.puerto()), None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP")?;
    let b = r(p.cliente.aceptar(&escucha2, Duracion::desde_s(5)), "red: ACEPTAR_TCP")?;
    r(p.cliente.sin_retraso(&a, true), "red: sin retraso")?;
    r(p.cliente.keepalive(&a, true, 60, 10, 3), "red: keepalive")?;
    let info = r(p.cliente.estado_tcp(a.id()), "red: ESTADO_TCP")?;
    exigir(info.opciones & 0b1100 == 0b1100, || format!("las opciones de la conexión son {:#06b}; debían tener sin retraso y keepalive", info.opciones))?;
    r(p.cliente.sin_retraso(&a, false), "red: con retraso")?;
    r(p.cliente.keepalive(&a, false, 0, 0, 0), "red: sin keepalive")?;
    let info = r(p.cliente.estado_tcp(a.id()), "red: ESTADO_TCP")?;
    exigir(info.opciones & 0b1100 == 0, || "no se quitaron las opciones".into())?;
    // Una conexión ajena no se puede consultar: otro cliente no ve este socket.
    let otro = r(p.cliente.conectar(), "red: otra conexión")?;
    exigir_error(otro.estado_tcp(a.id()), ErrorRed::SocketInexistente, "consultar el socket de otra conexión")?;
    let _ = a.cerrar_escritura(plazo_ms(1000));
    drop(b);

    // Avisos: una conexión lista avisa por el canal del que escucha.
    let a2 = r(p.cliente.conectar_tcp(DirSocket::v4(LO, escucha2.puerto()), None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP")?;
    r(escucha2.esperar_aviso(plazo_ms(2000)), "red: aviso de conexión lista")?;
    let b2 = r(p.cliente.aceptar(&escucha2, Duracion::CERO), "red: aceptar la que avisó")?;
    exigir(b2.remoto() == a2.local(), || "la conexión que avisó no es la que se esperaba".into())?;

    // Varias a la vez, con ids y puertos distintos.
    let mut conexiones = Vec::new();
    for k in 0..8u8 {
        let mut c = r(p.cliente.conectar_tcp(DirSocket::v4(LO, escucha2.puerto()), None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP (varias)")?;
        r(c.enviar_todo(&[k; 100], plazo_ms(2000)), "red: enviar (varias)")?;
        conexiones.push(c);
    }
    let mut puertos = Vec::new();
    for _ in 0..8 {
        let mut s = r(p.cliente.aceptar(&escucha2, Duracion::desde_s(5)), "red: ACEPTAR_TCP (varias)")?;
        let mut cuerpo = [0u8; 100];
        leer_exacto(&mut s, &mut cuerpo, 3000)?;
        exigir(cuerpo.iter().all(|x| *x == cuerpo[0]), || "los datos de una conexión se mezclaron con otra".into())?;
        puertos.push((s.remoto().puerto, cuerpo[0]));
    }
    puertos.sort();
    puertos.dedup();
    exigir(puertos.len() == 8, || format!("de ocho conexiones se vieron {} puertos distintos", puertos.len()))?;
    drop(conexiones);
    drop(a);
    drop(a2);
    drop(b2);
    r(p.cliente.cerrar_escucha(escucha), "red: cerrar el que escucha")?;
    r(p.cliente.cerrar_escucha(escucha2), "red: cerrar el segundo que escucha")?;
    Ok(dice(
        "probó rechazo, plazo de aceptar, cierre a medias, RST, opciones, aviso de conexión lista y ocho conexiones a la vez",
        "puerto cerrado rechazado, FIN en un solo sentido, abortar da ConexionReiniciada, las opciones se ven en el estado y cada conexión conserva sus datos",
    ))
}

// --- TCP contra el par simulado --------------------------------------------------------------------------

pub fn tcp_par_activa(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    par.anunciarse()?;
    par.vaciar();

    // 1. Una conexión: opciones del SYN, datos en los dos sentidos.
    let (mut c1, d1, mut s1, syn1) = conectar_al_par(p, par, 80, 0x1000_0000)?;
    exigir(syn1.no_fragmentar && syn1.eth_destino == MAC_PAR && syn1.ip_origen == IP_OFRECIDA && syn1.ip_destino == IP_PAR, || {
        "el SYN no sale de la dirección propia al par con «no fragmentar»".into()
    })?;
    exigir(syn1.opciones.mss == Some(1460), || format!("el SYN ofrece MSS {:?} y debía ser 1460", syn1.opciones.mss))?;
    exigir(syn1.opciones.escala.is_some() && syn1.opciones.sack_permitido && syn1.opciones.marca.is_some(), || {
        format!("al SYN le faltan opciones: escala {:?}, SACK {}, marca {:?}", syn1.opciones.escala, syn1.opciones.sack_permitido, syn1.opciones.marca)
    })?;
    exigir(syn1.puerto_origen >= 49152, || format!("el puerto de origen {} no es efímero", syn1.puerto_origen))?;
    let info = r(d1.estado_tcp(c1.id()), "red: ESTADO_TCP")?;
    exigir(info.estado == estado_tcp::ESTABLECIDA && info.mss == 1460, || format!("estado {} y MSS {}", info.estado, info.mss))?;
    detalle.push(format!(
        "SYN: MSS 1460, escala {:?}, SACK, marca de tiempo; puerto {} y número de secuencia {:#010x}",
        syn1.opciones.escala, syn1.puerto_origen, syn1.seq
    ));

    // Datos del par al servicio y su ACK.
    let hola = b"hola desde el par";
    s1.enviar(par, bt::ACK | bt::PSH, hola)?;
    let mut buf = [0u8; 64];
    let n = r(c1.recibir(&mut buf, plazo_ms(2000)), "red: recibir del par")?;
    exigir(&buf[..n] == hola, || "los datos del par llegaron alterados".into())?;
    s1.esperar_ack(par, s1.seq_par, "el ACK de los datos del par")?;
    // Datos del servicio al par.
    r(c1.enviar_todo(b"respuesta del cliente", plazo_ms(2000)), "red: enviar al par")?;
    let d = s1.esperar_datos(par, "los datos del cliente")?;
    exigir(d.carga == b"respuesta del cliente" && d.seq == s1.ack_par && d.ack == s1.seq_par && d.banderas & bt::PSH != 0, || {
        "el segmento de datos no lleva la carga, el número de secuencia o el ACK esperados".into()
    })?;
    s1.ack_par = s1.ack_par.wrapping_add(d.carga.len() as u32);
    s1.enviar(par, bt::ACK, &[])?;

    // 2. Retransmisión por vencimiento: sin ACK, el mismo segmento vuelve.
    r(c1.enviar_todo(&[7u8; 100], plazo_ms(2000)), "red: enviar sin ACK")?;
    let primero = s1.esperar_datos(par, "el segmento que se va a perder")?;
    let t0 = monotonico();
    let otra_vez = par.esperar(3000, "la retransmisión del segmento", |t| {
        tcp_visto(t).filter(|v| v.puerto_origen == s1.puerto_servicio && v.seq == primero.seq && v.carga == primero.carga)
    })?;
    let rto_ms = (monotonico() - t0) / 1_000_000;
    exigir(otra_vez.seq == primero.seq, || "la retransmisión cambió el número de secuencia".into())?;
    exigir(rto_ms < 2500, || format!("la retransmisión tardó {} ms", rto_ms))?;
    detalle.push(format!("retransmisión por vencimiento: volvió a los ~{} ms de verlo salir", rto_ms));
    s1.ack_par = s1.ack_par.wrapping_add(100);
    s1.enviar(par, bt::ACK, &[])?;

    // 3. Descubrimiento del MTU: el camino admite 1000.
    r(c1.enviar_todo(&vec![0x42u8; 4000], plazo_ms(2000)), "red: enviar 4000 bytes")?;
    let (grande, trama) = par.esperar(2000, "el primer segmento de 1500 bytes", |t| {
        tcp_visto(t).filter(|v| v.puerto_origen == s1.puerto_servicio && v.carga.len() == 1460).map(|v| (v, t.to_vec()))
    })?;
    exigir(grande.total == 1500 && grande.no_fragmentar, || format!("el segmento grande mide {} y su «no fragmentar» es {}", grande.total, grande.no_fragmentar))?;
    let icmp = construir_icmp(tipo_icmp::DESTINO_INALCANZABLE, 4, [0, 0, (1000u16 >> 8) as u8, (1000u16 & 0xff) as u8], &trama[14..14 + 28]);
    par.enviar(&trama_ip(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, protocolo_ip::ICMP, &icmp))?;
    let menor = par.esperar(2000, "el segmento que vuelve más chico", |t| {
        tcp_visto(t).filter(|v| v.puerto_origen == s1.puerto_servicio && v.seq == grande.seq && v.carga.len() < 1460)
    })?;
    exigir(menor.total <= 1000 && menor.no_fragmentar, || format!("después del aviso de MTU 1000 el segmento mide {} bytes", menor.total))?;
    let info = r(d1.estado_tcp(c1.id()), "red: ESTADO_TCP")?;
    exigir(info.mss <= 960, || format!("el MSS de la conexión sigue en {}", info.mss))?;
    detalle.push(format!("ICMP «fragmentación necesaria» con MTU 1000: el segmento pasó de 1500 a {} bytes y el MSS a {}", menor.total, info.mss));
    // Un aviso que cita algo que no está en vuelo se ignora.
    let mut falso = trama[14..14 + 28].to_vec();
    falso[24..28].copy_from_slice(&0x0bad_c0deu32.to_be_bytes());
    let icmp = construir_icmp(tipo_icmp::DESTINO_INALCANZABLE, 4, [0, 0, (600u16 >> 8) as u8, (600u16 & 0xff) as u8], &falso);
    par.enviar(&trama_ip(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, protocolo_ip::ICMP, &icmp))?;
    // Se confirma cada segmento conforme llega, hasta los 4000 bytes: el final espera por Nagle a que se
    // confirme lo anterior, y un ACK de algo que no ha salido se descarta (RFC 9293). Los de más de 1000
    // bytes son los que el camino tiró (E-144).
    let fin_datos = s1.ack_par.wrapping_add(4000);
    s1.ack_par = menor.seq.wrapping_add(menor.carga.len() as u32);
    s1.enviar(par, bt::ACK, &[])?;
    while s1.ack_par != fin_datos {
        let falta = s1.ack_par;
        let v = par.esperar(2000, "el resto de los 4000 bytes en segmentos de hasta 1000", |t| {
            tcp_visto(t).filter(|v| v.puerto_origen == s1.puerto_servicio && v.total <= 1000 && falta.wrapping_sub(v.seq) < v.carga.len() as u32)
        })?;
        s1.ack_par = v.seq.wrapping_add(v.carga.len() as u32);
        s1.enviar(par, bt::ACK, &[])?;
    }
    hilo::dormir(Duracion::desde_ms(100));
    let info = r(d1.estado_tcp(c1.id()), "red: ESTADO_TCP")?;
    exigir(info.mss > 500, || format!("un aviso falso bajó el MSS a {}", info.mss))?;

    // 4. RST: fuera de la ventana no hace nada, dentro pero inexacto pide un ACK de desafío, exacto reinicia.
    let mut fuera = s1.seg(bt::RST, &[]);
    fuera.seq = s1.seq_par.wrapping_add(0x4000_0000);
    // Lo que el servicio ya había mandado no es respuesta al RST.
    par.vaciar();
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &fuera))?;
    if let Ok(v) = par.esperar(300, "nada", |t| tcp_visto(t).filter(|v| v.puerto_origen == s1.puerto_servicio)) {
        return Err(Falla::texto(format!(
            "un RST fuera de la ventana tuvo respuesta: banderas {:#04x}, seq {:#010x}, ack {:#010x}, {} bytes de datos (el par confirmó hasta {:#010x} y va en {:#010x})",
            v.banderas, v.seq, v.ack, v.carga.len(), s1.ack_par, s1.seq_par
        )));
    }
    let mut dentro = s1.seg(bt::RST, &[]);
    dentro.seq = s1.seq_par.wrapping_add(1000);
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &dentro))?;
    s1.esperar_ack(par, s1.seq_par, "el ACK de desafío a un RST dentro de la ventana")?;
    let info = r(d1.estado_tcp(c1.id()), "red: ESTADO_TCP")?;
    exigir(info.estado == estado_tcp::ESTABLECIDA, || format!("un RST inexacto cambió el estado a {}", info.estado))?;
    detalle.push(String::from("RST: fuera de la ventana se ignora; dentro e inexacto da un ACK de desafío y la conexión sigue"));
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &s1.seg(bt::RST, &[])))?;
    let e = c1.recibir(&mut buf, plazo_ms(2000));
    exigir(e == Err(ErrorRed::ConexionReiniciada), || format!("tras un RST exacto, recibir dio {:?}", e))?;

    // 5. Otra conexión: número de secuencia y puerto distintos, y cierre ordenado.
    let (mut c2, d2, mut s2, syn2) = conectar_al_par(p, par, 80, 0x2000_0000)?;
    exigir(syn2.seq != syn1.seq && syn2.puerto_origen != syn1.puerto_origen, || {
        format!("dos conexiones seguidas repiten el número de secuencia ({:#x}) o el puerto ({})", syn1.seq, syn1.puerto_origen)
    })?;
    s2.enviar(par, bt::ACK | bt::FIN, b"adios")?;
    let recibido = leer_hasta_el_fin(&mut c2, 3000)?;
    exigir(recibido == b"adios", || format!("antes del FIN llegó {:?}", recibido))?;
    s2.esperar_ack(par, s2.seq_par, "el ACK del FIN del par")?;
    r(c2.cerrar_escritura(plazo_ms(2000)), "red: cerrar la escritura")?;
    let fin = par.esperar(2000, "el FIN del servicio", |t| {
        tcp_visto(t).filter(|v| v.puerto_origen == s2.puerto_servicio && v.banderas & bt::FIN != 0)
    })?;
    s2.ack_par = fin.seq.wrapping_add(1);
    s2.enviar(par, bt::ACK, &[])?;
    esperar_estado(&d2, c2.id(), 2000, estado_tcp::CERRADO, "el cierre después del ACK de su FIN")?;
    detalle.push(format!("segunda conexión: puerto {} y número de secuencia {:#010x} (distintos de la primera); cierre ordenado", syn2.puerto_origen, syn2.seq));

    // 6. Un SYN sin respuesta se reintenta y la conexión se rinde en su plazo.
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let hilo = en_segundo_plano("tcp-sin-respuesta", move || {
        Cliente::nuevo(canal).conectar_tcp(DirSocket::v4(IP_PAR, 81), None, 0, Duracion::desde_ms(2500)).map(|_| ())
    })?;
    let a = par.esperar(3000, "el primer SYN", |t| tcp_visto(t).filter(|v| v.puerto_destino == 81 && v.banderas & bt::SYN != 0))?;
    let t0 = monotonico();
    let b = par.esperar(3000, "el SYN reenviado", |t| tcp_visto(t).filter(|v| v.puerto_destino == 81 && v.banderas & bt::SYN != 0))?;
    let espera_ms = (monotonico() - t0) / 1_000_000;
    exigir(a.seq == b.seq && a.puerto_origen == b.puerto_origen, || "el SYN reenviado no es el mismo".into())?;
    exigir((600..1800).contains(&espera_ms), || format!("el SYN se reenvió a los {} ms (se esperaba cerca de 1000)", espera_ms))?;
    let fin = hilo.esperar(6000)?;
    exigir(fin == Err(ErrorRed::PlazoVencido), || format!("sin respuesta la conexión terminó con {:?} y debía ser PlazoVencido", fin))?;
    detalle.push(format!("sin respuesta: el SYN se reenvió a los {} ms y la conexión se rindió en su plazo de 2500 ms", espera_ms));

    // 7. El par rechaza con RST.
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let hilo = en_segundo_plano("tcp-rechazada", move || {
        Cliente::nuevo(canal).conectar_tcp(DirSocket::v4(IP_PAR, 82), None, 0, Duracion::desde_s(5)).map(|_| ())
    })?;
    let syn = par.esperar(3000, "el SYN al puerto cerrado", |t| tcp_visto(t).filter(|v| v.puerto_destino == 82 && v.banderas & bt::SYN != 0))?;
    let rst = SegmentoTcp {
        puerto_origen: 82,
        puerto_destino: syn.puerto_origen,
        seq: 0,
        ack: syn.seq.wrapping_add(1),
        banderas: bt::RST | bt::ACK,
        ..SegmentoTcp::default()
    };
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &rst))?;
    let fin = hilo.esperar(3000)?;
    exigir(fin == Err(ErrorRed::ConexionRechazada), || format!("con RST como respuesta al SYN la conexión terminó con {:?}", fin))?;

    Ok(dice(
        "hizo de par: servidor TCP del servicio, con retransmisión, MTU por ICMP, RST y cierre",
        "opciones del SYN, datos en los dos sentidos, reintento del SYN, segmentos de 1500 que pasan a 1000 con ICMP, RFC 5961, ISN y puerto distintos",
    ))
}

// --- SYN flood y cookies ----------------------------------------------------------------------------------

const PUERTO_ESCUCHA: u16 = 7777;

fn syn_del_par(par: &Par, k: u16) -> Result<(), Falla> {
    let syn = SegmentoTcp {
        puerto_origen: 20000 + k,
        puerto_destino: PUERTO_ESCUCHA,
        seq: 0x5000_0000u32.wrapping_add(u32::from(k) * 0x1000),
        ack: 0,
        banderas: bt::SYN,
        ventana: 65535,
        opciones: OpcionesTcp {
            mss: Some(1460),
            escala: Some(7),
            sack_permitido: true,
            marca: Some((1000 + u32::from(k), 0)),
            ..OpcionesTcp::default()
        },
        carga: Vec::new(),
        ect: false,
    };
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &syn))
}

/// El ACK que completa el saludo de la conexión número `k` del par.
fn ack_final(par: &Par, k: u16, synack: &TcpVisto) -> Result<Corriente, Falla> {
    let eco = synack.opciones.marca.map_or(0, |m| m.0);
    let c = Corriente {
        puerto_par: 20000 + k,
        puerto_servicio: PUERTO_ESCUCHA,
        seq_par: 0x5000_0000u32.wrapping_add(u32::from(k) * 0x1000).wrapping_add(1),
        ack_par: synack.seq.wrapping_add(1),
    };
    let mut seg = c.seg(bt::ACK, &[]);
    seg.opciones.marca = Some((2000 + u32::from(k), eco));
    par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &seg))?;
    Ok(c)
}

pub fn tcp_par_pasiva(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    par.anunciarse()?;
    let escucha = r(p.cliente.escuchar_tcp(DirSocket::v4([0; 4], PUERTO_ESCUCHA), 200, 0), "red: ESCUCHAR_TCP")?;
    exigir_error(p.cliente.escuchar_tcp(DirSocket::v4([0; 4], PUERTO_ESCUCHA), 0, 0), ErrorRed::PuertoOcupado, "escuchar dos veces en el mismo puerto")?;
    par.vaciar();
    // 70 SYN desde puertos distintos: los 64 primeros quedan embrionarios y el resto se contesta con cookie.
    for k in 0..70u16 {
        syn_del_par(par, k)?;
    }
    let mut synacks: Vec<TcpVisto> = Vec::new();
    for k in 0..70u16 {
        let sa = par.esperar(3000, "los SYN-ACK de los 70 SYN", |t| {
            tcp_visto(t).filter(|v| v.puerto_origen == PUERTO_ESCUCHA && v.puerto_destino == 20000 + k && v.banderas & (bt::SYN | bt::ACK) == bt::SYN | bt::ACK)
        })?;
        synacks.push(sa);
    }
    let cookie = &synacks[69];
    exigir(cookie.ack == 0x5000_0000u32.wrapping_add(69 * 0x1000).wrapping_add(1), || "el SYN-ACK de cookie no confirma el SYN".into())?;
    exigir(cookie.opciones.mss.is_some() && cookie.opciones.sack_permitido && cookie.opciones.escala.is_some(), || {
        format!("el SYN-ACK de cookie no recuerda las opciones: MSS {:?}, SACK {}, escala {:?}", cookie.opciones.mss, cookie.opciones.sack_permitido, cookie.opciones.escala)
    })?;
    exigir(cookie.opciones.marca.is_some_and(|m| m.1 == 1069), || "el SYN-ACK de cookie no repite la marca de tiempo del SYN".into())?;
    detalle.push(format!("70 SYN contestados; el 70 con cookie ({:#010x}), MSS {:?}", cookie.seq, cookie.opciones.mss));

    // Un ACK falso recibe RST y no crea nada.
    let mut falso = Corriente { puerto_par: 21000, puerto_servicio: PUERTO_ESCUCHA, seq_par: 1, ack_par: 12345 };
    falso.enviar(par, bt::ACK, &[])?;
    par.esperar(2000, "el RST al ACK falso", |t| tcp_visto(t).filter(|v| v.puerto_destino == 21000 && v.banderas & bt::RST != 0))?;

    // Se completan la primera (embrionaria) y la última (cookie).
    let mut c0 = ack_final(par, 0, &synacks[0])?;
    let mut c69 = ack_final(par, 69, &synacks[69])?;
    let mut aceptadas = Vec::new();
    for _ in 0..2 {
        aceptadas.push(r(p.cliente.aceptar(&escucha, Duracion::desde_s(3)), "red: ACEPTAR_TCP")?);
    }
    let mut puertos: Vec<u16> = aceptadas.iter().map(|c| c.remoto().puerto).collect();
    puertos.sort();
    exigir(puertos == [20000, 20069], || format!("se aceptaron las conexiones de los puertos {:?}", puertos))?;
    let pos = aceptadas.iter().position(|c| c.remoto().puerto == 20069).unwrap_or(0);
    let mut de_cookie = aceptadas.swap_remove(pos);
    let mut corriente = aceptadas.swap_remove(0);
    let info = r(p.cliente.estado_tcp(de_cookie.id()), "red: ESTADO_TCP de la conexión de cookie")?;
    exigir(info.estado == estado_tcp::ESTABLECIDA && info.opciones & 0b11 == 0b11 && info.escala_envio == 7, || {
        format!("la conexión de cookie: estado {}, opciones {:#06b}, escala del otro {}", info.estado, info.opciones, info.escala_envio)
    })?;
    // Datos en las dos conexiones.
    for (c, cuerpo, que) in [(&mut c0, &mut corriente, "embrionaria"), (&mut c69, &mut de_cookie, "de cookie")] {
        let mensaje = format!("hola por la conexión {}", que);
        let mut seg = c.seg(bt::ACK | bt::PSH, mensaje.as_bytes());
        seg.opciones.marca = Some((3000, 0));
        par.enviar(&trama_tcp(IP_PAR, IP_OFRECIDA, &seg))?;
        c.seq_par = c.seq_par.wrapping_add(mensaje.len() as u32);
        let mut buf = [0u8; 64];
        let n = r(cuerpo.recibir(&mut buf, plazo_ms(2000)), "red: recibir de la conexión aceptada")?;
        exigir(&buf[..n] == mensaje.as_bytes(), || format!("la conexión {} recibió {:?}", que, &buf[..n]))?;
        r(cuerpo.enviar_todo(b"ok", plazo_ms(2000)), "red: enviar por la conexión aceptada")?;
        let d = par.esperar(2000, "la respuesta por la conexión aceptada", |t| {
            tcp_visto(t).filter(|v| v.puerto_origen == PUERTO_ESCUCHA && v.puerto_destino == c.puerto_par && v.carga == b"ok")
        })?;
        exigir(d.opciones.marca.is_some(), || format!("la conexión {} no usa marcas de tiempo", que))?;
    }
    drop(de_cookie);
    drop(corriente);
    r(p.cliente.cerrar_escucha(escucha), "red: cerrar el que escucha")?;
    Ok(dice(
        "mandó 70 SYN a un puerto que escucha, completó una conexión corriente y una de cookie, y probó un ACK falso",
        "las 70 recibieron SYN-ACK, la cookie recordó MSS, SACK y la escala, ambas conexiones intercambiaron datos y el ACK falso recibió RST",
    ))
}

// --- Fragmentos ----------------------------------------------------------------------------------------------

/// A quién van los fragmentos: detrás de la puerta de enlace simulada y sin MTU de camino aprendido
/// (el de `IP_PAR` quedó en 1000 por la prueba de MTU por ICMP y vale 10 minutos).
const IP_FRAGMENTOS: Ip4 = [198, 51, 100, 30];

struct Fragmento {
    id: u16,
    desplazamiento: usize,
    mas: bool,
    no_fragmentar: bool,
    carga: Vec<u8>,
}

fn fragmento_visto(t: &[u8], destino: Ip4) -> Option<Fragmento> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::UDP || ip.destino != destino {
        return None;
    }
    Some(Fragmento { id: ip.identificacion, desplazamiento: ip.desplazamiento, mas: ip.mas_fragmentos, no_fragmentar: ip.no_fragmentar, carga: ip.carga.to_vec() })
}

/// Una trama con un fragmento del par al servicio.
fn trama_fragmento(id: u16, desplazamiento: usize, mas: bool, carga: &[u8]) -> Vec<u8> {
    let paquete = construir_ipv4_fragmento(&IP_PAR, &IP_OFRECIDA, protocolo_ip::UDP, 64, id, false, mas, (desplazamiento / 8) as u16, carga);
    construir_ethernet(&MAC_PROPIA, &MAC_PAR, tipo_ethernet::IPV4, &paquete)
}

pub fn fragmentos(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    par.anunciarse()?;
    let socket = r(p.cliente.abrir_udp(PUERTO_PRUEBA, 0), "red: ABRIR_UDP")?;

    // Salida: 3000 bytes de UDP salen en tres fragmentos.
    let mut datos = vec![0u8; 3000];
    llenar(&mut datos, 5);
    r(p.cliente.enviar_udp(&socket, IP_FRAGMENTOS, PUERTO_PAR, &datos), "red: ENVIAR_UDP de 3000 bytes")?;
    let mut partes: Vec<Fragmento> = Vec::new();
    for _ in 0..3 {
        partes.push(par.esperar(2000, "los fragmentos del datagrama de 3000 bytes", |t| fragmento_visto(t, IP_FRAGMENTOS).filter(|f| f.mas || f.desplazamiento > 0))?);
    }
    exigir(partes.iter().all(|f| f.id == partes[0].id && !f.no_fragmentar), || "los fragmentos no comparten identificador o llevan «no fragmentar»".into())?;
    exigir(partes.iter().map(|f| f.desplazamiento).collect::<Vec<_>>() == [0, 1480, 2960], || {
        format!("los desplazamientos son {:?}", partes.iter().map(|f| f.desplazamiento).collect::<Vec<_>>())
    })?;
    exigir(partes.iter().map(|f| f.mas).collect::<Vec<_>>() == [true, true, false], || "los bits «más fragmentos» no son true, true, false".into())?;
    let mut udp = Vec::new();
    for f in &partes {
        udp.extend_from_slice(&f.carga);
    }
    let leido = leer_udp(&IP_OFRECIDA, &IP_FRAGMENTOS, &udp).map_err(|e| Falla::texto(format!("el datagrama rearmado no es UDP válido: {}", e)))?;
    exigir(leido.carga == datos.as_slice(), || "los fragmentos no reconstruyen la carga enviada".into())?;
    detalle.push(format!("3000 bytes salieron en fragmentos de {:?} bytes con el identificador {:#06x}", partes.iter().map(|f| f.carga.len()).collect::<Vec<_>>(), partes[0].id));

    // Entrada: tres fragmentos desordenados forman un datagrama de 4000 bytes.
    let mut grande = vec![0u8; 4000];
    llenar(&mut grande, 99);
    let udp = construir_udp(&IP_PAR, &IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, &grande);
    let trozos: [(usize, usize); 3] = [(0, 1480), (1480, 2960), (2960, udp.len())];
    for (k, orden) in [2usize, 0, 1].into_iter().enumerate() {
        let (ini, fin) = trozos[orden];
        let _ = k;
        par.enviar(&trama_fragmento(0x7001, ini, fin < udp.len(), &udp[ini..fin]))?;
    }
    let d = r(socket.recibir(plazo_ms(2000)), "red: recibir el datagrama reensamblado")?;
    exigir(d.datos == grande && d.direccion == IP_PAR, || format!("el datagrama reensamblado tiene {} bytes o no coincide", d.datos.len()))?;

    // Un fragmento repetido no se entrega dos veces.
    let udp2 = construir_udp(&IP_PAR, &IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, &grande);
    par.enviar(&trama_fragmento(0x7002, 0, true, &udp2[0..1480]))?;
    par.enviar(&trama_fragmento(0x7002, 0, true, &udp2[0..1480]))?;
    par.enviar(&trama_fragmento(0x7002, 1480, true, &udp2[1480..2960]))?;
    par.enviar(&trama_fragmento(0x7002, 2960, false, &udp2[2960..]))?;
    let d = r(socket.recibir(plazo_ms(2000)), "red: recibir con un fragmento repetido")?;
    exigir(d.datos == grande, || "el datagrama con un fragmento repetido llegó alterado".into())?;
    exigir(socket.recibir(plazo_ms(300)).is_err(), || "el fragmento repetido entregó el datagrama dos veces".into())?;

    // Solapamiento con contenido distinto: se pierde el datagrama entero.
    let mut pisa = udp2[1472..2952].to_vec();
    for b in pisa.iter_mut() {
        *b ^= 0xff;
    }
    par.enviar(&trama_fragmento(0x7003, 0, true, &udp2[0..1480]))?;
    par.enviar(&trama_fragmento(0x7003, 1472, true, &pisa))?;
    par.enviar(&trama_fragmento(0x7003, 2952, false, &udp2[2952..]))?;
    // Un datagrama normal después sirve de testigo: si llega primero, el roto no se entregó.
    par.enviar(&trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, b"testigo"))?;
    let d = r(socket.recibir(plazo_ms(2000)), "red: recibir el testigo")?;
    exigir(d.datos == b"testigo", || format!("el solapamiento con contenido distinto entregó {} bytes", d.datos.len()))?;
    exigir(socket.recibir(plazo_ms(300)).is_err(), || "después del testigo llegó otro datagrama".into())?;
    r(p.cliente.cerrar_udp(socket), "red: CERRAR_UDP")?;
    Ok(dice(
        "envió y recibió datagramas UDP fragmentados contra el par simulado",
        "3000 bytes en tres fragmentos; reensamblado desordenado, con un duplicado, y el solapamiento con contenido distinto descartado",
    ))
}

// --- Red real ----------------------------------------------------------------------------------------------------

pub fn red_real(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    let Some(i) = lista.iter().find(|i| i.tipo == tipo_interfaz::INTEGRADA && i.enlace != 0 && i.direccion != [0; 4]) else {
        return Err(Falla::con_error("la Ethernet de la máquina no tiene enlace y dirección: no hay red real contra la que probar DNS y TCP", Error::NoSoportado));
    };
    let dns = r(p.cliente.dns(), "red: DNS")?;
    let Some(servidor) = dns.iter().find(|d| d.interfaz == i.id) else {
        return Err(Falla::con_error("el servidor DHCP no dio servidor DNS a la Ethernet de la máquina", Error::NoSoportado));
    };
    let ip = servidor.direccion;
    detalle.push(format!("servidor DNS de la red real: {} (interfaz {})", texto_ip(&ip), i.nombre()));
    let mut resolutor = Resolutor::nuevo();
    let nombre = "example.com";
    let t0 = monotonico();
    let respuesta = resolutor.resolver_en(&p.cliente, ip, nombre, TipoRegistro::A, Duracion::desde_s(6));
    let ms = (monotonico() - t0) / 1_000_000;
    match &respuesta {
        Ok(res) => {
            exigir(!res.direcciones.is_empty() && res.ttl_s >= 1, || "la respuesta no trae direcciones o su TTL es 0".into())?;
            detalle.push(format!("{} → {} direcciones (primera {:?}), TTL {} s, en {} ms", nombre, res.direcciones.len(), res.direcciones[0], res.ttl_s, ms));
            // La segunda vez sale de la caché.
            let antes = resolutor.consultas;
            let de_cache = r_dns(resolutor.resolver_en(&p.cliente, ip, nombre, TipoRegistro::A, Duracion::desde_s(1)), "segunda consulta")?;
            exigir(resolutor.consultas == antes && resolutor.aciertos >= 1 && de_cache.direcciones == res.direcciones, || "la segunda consulta no salió de la caché".into())?;
        }
        // El servidor contestó con una respuesta bien formada, que no es un fallo de la pila.
        Err(ErrorDns::NoExiste) | Err(ErrorDns::SinRegistros) | Err(ErrorDns::Servidor(_)) => {
            detalle.push(format!("el servidor contestó sin direcciones: {:?} ({} ms)", respuesta, ms));
        }
        Err(e) => return Err(Falla::texto(format!("la consulta DNS a {} falló: {}", texto_ip(&ip), e))),
    }
    // Un nombre que no existe.
    match resolutor.resolver_en(&p.cliente, ip, "nuvarok-no-existe.invalid", TipoRegistro::A, Duracion::desde_s(6)) {
        Err(ErrorDns::NoExiste) | Err(ErrorDns::SinRegistros) | Err(ErrorDns::Servidor(_)) => {}
        Ok(_) => return Err(Falla::texto("un nombre .invalid se resolvió")),
        Err(e) => return Err(Falla::texto(format!("la consulta de un nombre que no existe falló: {}", e))),
    }
    // TCP al puerto 53 del mismo servidor, con una consulta por TCP.
    let t0 = monotonico();
    let conexion = p.cliente.conectar_tcp(DirSocket::v4(ip, PUERTO_DNS), None, 0, Duracion::desde_s(5));
    let ms_tcp = (monotonico() - t0) / 1_000_000;
    let mut c = match conexion {
        Ok(c) => c,
        Err(ErrorRed::ConexionRechazada) => {
            return Ok(dice(
                "consultó el DNS del DHCP por UDP e intentó TCP al puerto 53",
                format!("el servidor DNS {} contestó por UDP y rechazó TCP (RST en {} ms): no atiende DNS por TCP", texto_ip(&ip), ms_tcp),
            ));
        }
        Err(e) => return Err(falla("red: conectar por TCP al puerto 53 del servidor DNS", e)),
    };
    let info = r(p.cliente.estado_tcp(c.id()), "red: ESTADO_TCP")?;
    detalle.push(format!(
        "TCP al puerto 53 establecido en {} ms: MSS {}, RTT {} µs, SACK {}, marcas de tiempo {}, escala {}/{}",
        ms_tcp,
        info.mss,
        info.srtt_us,
        info.opciones & 1,
        (info.opciones >> 1) & 1,
        info.escala_envio,
        info.escala_recepcion
    ));
    let consulta = r_dns(construir_consulta(0x4e56, nombre, TipoRegistro::A), "armar la consulta por TCP")?;
    let mut msg = Vec::new();
    msg.extend_from_slice(&(consulta.len() as u16).to_be_bytes());
    msg.extend_from_slice(&consulta);
    r(c.enviar_todo(&msg, plazo_ms(5000)), "red: enviar la consulta por TCP")?;
    let mut cab = [0u8; 2];
    leer_exacto(&mut c, &mut cab, 5000)?;
    let largo = usize::from(u16::from_be_bytes(cab));
    exigir((12..=65535).contains(&largo), || format!("la respuesta por TCP anuncia {} bytes", largo))?;
    let mut cuerpo = vec![0u8; largo];
    leer_exacto(&mut c, &mut cuerpo, 5000)?;
    let leida = r_dns(leer_respuesta(&cuerpo, 0x4e56, nombre, TipoRegistro::A), "leer la respuesta por TCP")?;
    exigir(!leida.truncada, || "una respuesta por TCP no debe venir truncada".into())?;
    let _ = c.cerrar_escritura(plazo_ms(1000));
    Ok(dice(
        format!("consultó {} al DNS del DHCP ({}) por UDP, de nuevo desde la caché, y por TCP al puerto 53", nombre, texto_ip(&ip)),
        format!("UDP en {} ms; TCP establecido en {} ms y la consulta por TCP contestada", ms, ms_tcp),
    ))
}

fn r_dns<T>(resultado: Result<T, ErrorDns>, que: &str) -> Result<T, Falla> {
    resultado.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}
