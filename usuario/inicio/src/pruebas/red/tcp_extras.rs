//! Pruebas de lo que el motor TCP hace además de lo básico (parte de la
//! sección de red; usa la interfaz externa simulada, que hace de «el otro
//! lado» detrás de la puerta de enlace):
//!
//! - **TLP** (RFC 8985 7): se pierde la cola de una ráfaga; la sonda de cola
//!   sale mucho antes que el RTO y, con su SACK, RACK repara lo que faltaba.
//! - **RACK** (RFC 8985 6): con un RTT de ~200 ms, un hueco que se llena a los
//!   5 ms no se retransmite; una pérdida con SACK encima se retransmite al
//!   pasar la ventana de reordenamiento (antes del RTO); una retransmisión
//!   perdida se detecta por tiempo y sale otra vez sin RTO.
//! - **ECN** (RFC 3168): el SYN pide ECN con ECE|CWR (y sin la opción no lo
//!   pide); un ACK con ECE reduce la ventana una sola vez por ventana, sin
//!   retransmitir, y el siguiente dato nuevo lleva CWR.
//! - **ECN en la cabecera IP**: los datos nuevos salen con ECT(0) y ni el SYN,
//!   ni los ACK solos, ni las retransmisiones lo llevan; un paquete marcado CE
//!   hace que los ACK lleven ECE hasta que el otro mande CWR.
//! - **MTU sin ICMP** (PLPMTUD, RFC 4821 y 8899): el par tira en silencio todo
//!   paquete de más de 1200 bytes. La conexión detecta el agujero negro (dos
//!   RTO seguidos), baja al piso de 1064 y sube con sondas por bisección hasta
//!   el MTU que pasa, sin que las sondas perdidas cuenten como congestión.
//!
//! Cada prueba habla con una dirección distinta de la red de documentación
//! 198.51.100.0/24 (detrás de la puerta de enlace simulada), así nada de lo
//! que aprendió una conexión anterior (el MTU, por ejemplo) se mezcla. Nada de
//! esto toca ningún disco ni sale a la red real.

use super::*;

use nv::tiempo::monotonico;

use crate::apoyo::Plazo;
use red::protocolo::{InfoTcp, estado_tcp};
use red::trama::{OpcionesTcp, SegmentoTcp, banderas_tcp as bt, comprobacion, construir_tcp, leer_tcp, suma_pseudocabecera_ip4};
use red::{ConexionTcp, DirSocket};

/// Opciones de conexión del protocolo (`opciones_tcp`): sin Nagle y pedir ECN.
const SIN_RETRASO: u32 = 1 << 0;
const ECN: u32 = 1 << 2;

/// Los dos bits ECN de la cabecera IP.
const NO_ECT: u8 = 0;
const ECT0: u8 = 2;
const CE: u8 = 3;

/// MSS que ofrece el par simulado (sin marcas de tiempo: los datos son de 1460).
const MSS_PAR: u32 = 1460;

// --- Lo que se ve y lo que se manda --------------------------------------------------------------

/// Un segmento TCP que salió del servicio, con lo que interesa de su cabecera IP.
struct Visto {
    ip_destino: Ip4,
    /// Largo total del paquete IP.
    total: usize,
    /// Los dos bits ECN de la cabecera IP.
    ecn: u8,
    puerto_origen: u16,
    puerto_destino: u16,
    seq: u32,
    ack: u32,
    banderas: u8,
    carga: Vec<u8>,
}

impl Visto {
    fn fin(&self) -> u32 {
        self.seq.wrapping_add(self.carga.len() as u32)
    }
}

fn visto(t: &[u8]) -> Option<Visto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 || e.carga.len() < 20 {
        return None;
    }
    let ecn = e.carga[1] & 3;
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::TCP || ip.fragmentado {
        return None;
    }
    let s = leer_tcp(&ip.origen, &ip.destino, ip.carga).ok()?;
    Some(Visto {
        ip_destino: ip.destino,
        total: 20 + ip.carga.len(),
        ecn,
        puerto_origen: s.puerto_origen,
        puerto_destino: s.puerto_destino,
        seq: s.seq,
        ack: s.ack,
        banderas: s.banderas,
        carga: s.carga.to_vec(),
    })
}

/// Un lado de la conversación que lleva el par, desde una dirección remota.
struct Lado {
    ip: Ip4,
    puerto_par: u16,
    puerto_servicio: u16,
    seq_par: u32,
    ack_par: u32,
}

impl Lado {
    fn es_mio(&self, v: &Visto) -> bool {
        v.ip_destino == self.ip && v.puerto_destino == self.puerto_par && v.puerto_origen == self.puerto_servicio
    }

    /// Manda un segmento al servicio: `sack` son bloques SACK y `ecn` los bits
    /// ECN de la cabecera IP.
    fn mandar(&mut self, par: &Par, banderas: u8, carga: &[u8], sack: &[(u32, u32)], ecn: u8) -> Result<(), Falla> {
        let mut opciones = OpcionesTcp::default();
        for (i, b) in sack.iter().take(4).enumerate() {
            opciones.sack[i] = *b;
            opciones.n_sack = i as u8 + 1;
        }
        let seg = SegmentoTcp {
            puerto_origen: self.puerto_par,
            puerto_destino: self.puerto_servicio,
            seq: self.seq_par,
            ack: self.ack_par,
            banderas,
            ventana: 65535,
            opciones,
            carga: carga.to_vec(),
            ect: false,
        };
        par.enviar(&trama_desde(self.ip, &seg, ecn))?;
        self.seq_par = self.seq_par.wrapping_add(carga.len() as u32 + u32::from(banderas & (bt::SYN | bt::FIN) != 0));
        Ok(())
    }

    /// Un ACK (con SACK si se da) de lo que el par recibió hasta `ack`.
    fn confirmar(&mut self, par: &Par, ack: u32, sack: &[(u32, u32)], banderas_extra: u8) -> Result<(), Falla> {
        self.ack_par = ack;
        self.mandar(par, bt::ACK | banderas_extra, &[], sack, NO_ECT)
    }
}

/// Una trama del par al servicio desde `ip`, con los bits ECN dados.
fn trama_desde(ip: Ip4, seg: &SegmentoTcp, ecn: u8) -> Vec<u8> {
    let carga = construir_tcp(|largo| suma_pseudocabecera_ip4(&ip, &IP_OFRECIDA, protocolo_ip::TCP, largo), seg);
    let mut paquete = construir_ipv4(&ip, &IP_OFRECIDA, protocolo_ip::TCP, 64, 0x2345, &carga);
    if ecn != NO_ECT {
        paquete[1] = ecn & 3;
        paquete[10] = 0;
        paquete[11] = 0;
        let suma = comprobacion(&paquete[..20]);
        paquete[10..12].copy_from_slice(&suma.to_be_bytes());
    }
    construir_ethernet(&MAC_PROPIA, &MAC_PAR, tipo_ethernet::IPV4, &paquete)
}

/// El próximo segmento del servicio para `lado`, o `None` si vence el plazo.
fn siguiente(par: &Par, lado: &Lado, limite: Plazo) -> Result<Option<Visto>, Falla> {
    loop {
        match par.ext.esperar_trama(limite) {
            Ok(t) => {
                if let Some(v) = visto(&t).filter(|v| lado.es_mio(v)) {
                    return Ok(Some(v));
                }
            }
            Err(ErrorRed::Sistema(Error::PlazoVencido)) => return Ok(None),
            Err(e) => return Err(falla("red: leer la trama de la interfaz externa", e)),
        }
    }
}

/// Espera un segmento del servicio para `lado` que cumpla `f`.
fn esperar_de(par: &Par, lado: &Lado, ms: u64, que: &str, mut f: impl FnMut(&Visto) -> bool) -> Result<Visto, Falla> {
    let limite = plazo_ms(ms);
    let mut vistos = 0u32;
    loop {
        match siguiente(par, lado, limite)? {
            Some(v) if f(&v) => return Ok(v),
            Some(_) => vistos += 1,
            None => {
                return Err(Falla::texto(format!("en {} ms no salió del servicio {} (se vieron {} segmentos que no eran)", ms, que, vistos)));
            }
        }
    }
}

/// El par se presenta por ARP: el servicio sabe la MAC de la puerta de enlace.
fn presentarse(par: &Par) -> Result<(), Falla> {
    par.vaciar();
    par.enviar(&trama_arp(
        MAC_PROPIA,
        &Arp { operacion: operacion_arp::SOLICITUD, mac_origen: MAC_PAR, ip_origen: IP_PAR, mac_destino: [0; 6], ip_destino: IP_OFRECIDA },
    ))?;
    par.esperar(2000, "la respuesta ARP a la presentación del par", |t| {
        arp_visto(t).filter(|(_, a)| a.operacion == operacion_arp::RESPUESTA && a.ip_origen == IP_OFRECIDA)
    })?;
    par.vaciar();
    Ok(())
}

/// El servicio abre una conexión a `ip:puerto` (el par hace de servidor detrás
/// de la puerta de enlace). El SYN-ACK sale `retraso_ms` después de ver el SYN
/// (así la conexión mide ese RTT), ofrece MSS 1460 y SACK, sin marcas de
/// tiempo ni escala, y lleva ECE si `ecn`.
fn conectar(p: &Prueba, par: &Par, ip: Ip4, puerto: u16, opciones: u32, retraso_ms: u64, ecn: bool) -> Result<(Propia, Lado, Visto), Falla> {
    let hilo = super::tcp::conectar_aparte(p, "tcp-extras-conectar", DirSocket::v4(ip, puerto), opciones, Duracion::desde_s(5))?;
    let syn = par.esperar(3000, "el SYN de la conexión", |t| {
        visto(t).filter(|v| v.ip_destino == ip && v.puerto_destino == puerto && v.banderas & (bt::SYN | bt::ACK) == bt::SYN)
    })?;
    if retraso_ms > 0 {
        hilo::dormir(Duracion::desde_ms(retraso_ms));
    }
    let mut lado = Lado { ip, puerto_par: puerto, puerto_servicio: syn.puerto_origen, seq_par: 0x3000_0000, ack_par: syn.seq.wrapping_add(1) };
    let synack = SegmentoTcp {
        puerto_origen: puerto,
        puerto_destino: syn.puerto_origen,
        seq: lado.seq_par,
        ack: lado.ack_par,
        banderas: bt::SYN | bt::ACK | if ecn { bt::ECE } else { 0 },
        ventana: 65535,
        opciones: OpcionesTcp { mss: Some(MSS_PAR as u16), sack_permitido: true, ..OpcionesTcp::default() },
        carga: Vec::new(),
        ect: false,
    };
    par.enviar(&trama_desde(ip, &synack, NO_ECT))?;
    lado.seq_par = lado.seq_par.wrapping_add(1);
    esperar_de(par, &lado, 3000, "el ACK que completa la conexión", |v| v.banderas & (bt::SYN | bt::RST) == 0 && v.ack == lado.seq_par)?;
    let (dueno, conexion) = hilo.esperar(3000)?.map_err(|e| falla("red: CONECTAR_TCP al par", e))?;
    Ok((Propia { dueno, conexion }, lado, syn))
}

/// Una conexión abierta desde otra conexión con el servicio, con esa conexión
/// (su dueño): `ESTADO_TCP` se le pide a ella (E-126). Se usa como la conexión.
struct Propia {
    dueno: Cliente,
    conexion: ConexionTcp,
}

impl core::ops::Deref for Propia {
    type Target = ConexionTcp;
    fn deref(&self) -> &ConexionTcp {
        &self.conexion
    }
}

impl core::ops::DerefMut for Propia {
    fn deref_mut(&mut self) -> &mut ConexionTcp {
        &mut self.conexion
    }
}

fn info(_p: &Prueba, c: &Propia) -> Result<InfoTcp, Falla> {
    r(c.dueno.estado_tcp(c.conexion.id()), "red: ESTADO_TCP")
}

fn ms_desde(t0: i64) -> i64 {
    monotonico().saturating_sub(t0) / 1_000_000
}

/// Junta `n` segmentos de datos distintos del servicio (por número de
/// secuencia). Devuelve también si ya llegó alguna repetición.
fn juntar(par: &Par, lado: &Lado, n: usize, que: &str) -> Result<(Vec<Visto>, bool), Falla> {
    let limite = plazo_ms(3000);
    let mut segs: Vec<Visto> = Vec::new();
    let mut repetido = false;
    while segs.len() < n {
        match siguiente(par, lado, limite)? {
            Some(v) if !v.carga.is_empty() => {
                if segs.iter().any(|s| s.seq == v.seq) {
                    repetido = true;
                } else {
                    segs.push(v);
                }
            }
            Some(_) => {}
            None => return Err(Falla::texto(format!("de {} solo salieron {} de {} segmentos", que, segs.len(), n))),
        }
    }
    segs.sort_by_key(|s| s.seq.wrapping_sub(lado.ack_par));
    Ok((segs, repetido))
}

fn cerrar(c: &mut ConexionTcp) {
    let _ = c.abortar(plazo_ms(2000));
}

// --- TLP -------------------------------------------------------------------------------------------------

/// El RTT que simula el par en la prueba de TLP. RACK no usa la entrega de una
/// retransmisión cuyo RTT da menos que el mínimo visto (puede ser la del
/// original, RFC 8985 6.2): el par contesta siempre con este retraso, y a la
/// sonda con un poco más, para que el RTT de la sonda nunca quede por debajo.
const RTT_TLP_MS: u64 = 30;

pub fn tlp(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    presentarse(par)?;
    let (mut c, mut lado, _) = conectar(p, par, [198, 51, 100, 21], 9101, SIN_RETRASO, RTT_TLP_MS, false)?;
    let antes = info(p, &c)?;

    // Cuatro segmentos: el par confirma los dos primeros y los dos últimos se pierden.
    r(c.enviar_todo(&vec![0x5au8; 4 * MSS_PAR as usize], plazo_ms(2000)), "red: enviar 4 segmentos")?;
    let (segs, temprana) = juntar(par, &lado, 4, "la ráfaga")?;
    let (s3, s4) = (&segs[2], &segs[3]);
    hilo::dormir(Duracion::desde_ms(RTT_TLP_MS));
    lado.confirmar(par, s3.seq, &[], 0)?;
    let t_ack = monotonico();
    // La sonda: otra vez el último segmento.
    let sonda = if temprana {
        None
    } else {
        Some(esperar_de(par, &lado, 2000, "la sonda de cola (el último segmento otra vez)", |v| v.seq == s4.seq && !v.carga.is_empty())?)
    };
    let espera_sonda = ms_desde(t_ack);
    let tras_sonda = info(p, &c)?;
    exigir(tras_sonda.vencimientos_rto == antes.vencimientos_rto, || {
        format!("la cola se reparó por RTO ({} vencimientos), no por la sonda de cola", tras_sonda.vencimientos_rto - antes.vencimientos_rto)
    })?;
    exigir(espera_sonda < i64::from(tras_sonda.rto_ms), || {
        format!("la sonda de cola salió a los {} ms, no antes del RTO de {} ms", espera_sonda, tras_sonda.rto_ms)
    })?;
    if let Some(s) = &sonda {
        exigir(s.carga.len() == s4.carga.len() && s.fin() == s4.fin(), || "la sonda no es el último segmento".into())?;
    }
    // El SACK de la sonda deja ver que el tercero se perdió: RACK lo manda otra vez.
    hilo::dormir(Duracion::desde_ms(RTT_TLP_MS + 10));
    lado.confirmar(par, s3.seq, &[(s4.seq, s4.fin())], 0)?;
    let t_sack = monotonico();
    esperar_de(par, &lado, 2000, "la retransmisión del tercer segmento", |v| v.seq == s3.seq && !v.carga.is_empty())?;
    let espera_rack = ms_desde(t_sack);
    lado.confirmar(par, s4.fin(), &[], 0)?;
    hilo::dormir(Duracion::desde_ms(50));
    let despues = info(p, &c)?;
    exigir(despues.vencimientos_rto == antes.vencimientos_rto, || "hubo un RTO durante la reparación".into())?;
    exigir(despues.retransmitidos.wrapping_sub(antes.retransmitidos) == 2, || {
        format!("se retransmitieron {} segmentos y debían ser 2 (la sonda y el perdido)", despues.retransmitidos.wrapping_sub(antes.retransmitidos))
    })?;
    exigir(despues.en_vuelo == 0, || format!("quedaron {} bytes en vuelo", despues.en_vuelo))?;
    detalle.push(format!(
        "RTT simulado de {} ms; cola de 2 segmentos perdida: la sonda salió a los {} ms del ACK (RTO {} ms, SRTT {} µs); con su SACK, el tercero salió otra vez a los {} ms",
        RTT_TLP_MS, espera_sonda, tras_sonda.rto_ms, tras_sonda.srtt_us, espera_rack
    ));
    cerrar(&mut c);
    Ok(dice("perdió la cola de una ráfaga sin ACK repetidos detrás", "sonda de cola antes del RTO y el hueco reparado por RACK, sin vencimientos"))
}

// --- RACK ------------------------------------------------------------------------------------------------

/// El RTT que simula el par en la prueba de RACK.
const RTT_RACK_MS: u64 = 200;

pub fn rack(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    presentarse(par)?;
    let (mut c, mut lado, _) = conectar(p, par, [198, 51, 100, 22], 9102, SIN_RETRASO, RTT_RACK_MS, false)?;
    let inicio = info(p, &c)?;
    detalle.push(format!("RTT simulado de {} ms: SRTT medido {} µs, RTO {} ms", RTT_RACK_MS, inicio.srtt_us, inicio.rto_ms));

    // 1. Reordenamiento corto: S1 llega 5 ms después que S2 y S3. No se retransmite.
    r(c.enviar_todo(&vec![1u8; 3 * MSS_PAR as usize], plazo_ms(2000)), "red: enviar 3 segmentos")?;
    let (segs, _) = juntar(par, &lado, 3, "la primera ráfaga")?;
    hilo::dormir(Duracion::desde_ms(RTT_RACK_MS));
    lado.confirmar(par, segs[0].seq, &[(segs[1].seq, segs[1].fin())], 0)?;
    hilo::dormir(Duracion::desde_ms(5));
    lado.confirmar(par, segs[2].fin(), &[], 0)?;
    let otro = esperar_de(par, &lado, 400, "nada", |v| !v.carga.is_empty());
    exigir(otro.is_err(), || "un hueco que se llenó a los 5 ms se retransmitió".into())?;
    let i1 = info(p, &c)?;
    exigir(i1.retransmitidos == inicio.retransmitidos && i1.recuperaciones == inicio.recuperaciones, || {
        format!("el reordenamiento corto causó {} retransmisiones", i1.retransmitidos.wrapping_sub(inicio.retransmitidos))
    })?;
    detalle.push(String::from("reordenamiento de 5 ms con SACK de 1 segmento encima: nada se retransmitió"));

    // 2. S4 se pierde y S5, S6 llegan: RACK lo retransmite al pasar la ventana de reordenamiento.
    r(c.enviar_todo(&vec![2u8; 3 * MSS_PAR as usize], plazo_ms(2000)), "red: enviar 3 segmentos más")?;
    let (segs, _) = juntar(par, &lado, 3, "la segunda ráfaga")?;
    let (s4, s6_fin) = (segs[0].seq, segs[2].fin());
    let s4_fin = segs[0].fin();
    hilo::dormir(Duracion::desde_ms(RTT_RACK_MS));
    lado.confirmar(par, s4, &[(segs[1].seq, s6_fin)], 0)?;
    let t_sack = monotonico();
    esperar_de(par, &lado, 2000, "la retransmisión de S4", |v| v.seq == s4 && !v.carga.is_empty())?;
    let espera_b = ms_desde(t_sack);
    let i2 = info(p, &c)?;
    exigir(i2.vencimientos_rto == inicio.vencimientos_rto, || "S4 se retransmitió por RTO, no por RACK".into())?;
    exigir(espera_b >= 20 && espera_b < i64::from(i2.rto_ms), || {
        format!("S4 salió otra vez a los {} ms del SACK: debía esperar la ventana de reordenamiento (~{} ms) y salir antes del RTO ({} ms)", espera_b, RTT_RACK_MS / 4, i2.rto_ms)
    })?;
    detalle.push(format!("S4 perdido con 2 segmentos confirmados por SACK encima: retransmitido a los {} ms del SACK (RTO {} ms)", espera_b, i2.rto_ms));

    // 3. Esa retransmisión también se pierde; S7 (enviado después) llega: RACK la da por perdida.
    r(c.enviar_todo(&vec![3u8; MSS_PAR as usize], plazo_ms(2000)), "red: enviar S7")?;
    let s7 = esperar_de(par, &lado, 2000, "S7", |v| v.seq == s6_fin && !v.carga.is_empty())?;
    hilo::dormir(Duracion::desde_ms(RTT_RACK_MS));
    lado.confirmar(par, s4, &[(segs[1].seq, s7.fin())], 0)?;
    let t_sack = monotonico();
    esperar_de(par, &lado, 2000, "la segunda retransmisión de S4", |v| v.seq == s4 && !v.carga.is_empty())?;
    let espera_c = ms_desde(t_sack);
    let i3 = info(p, &c)?;
    exigir(i3.vencimientos_rto == inicio.vencimientos_rto, || "la retransmisión perdida se reparó por RTO, no por RACK".into())?;
    exigir(espera_c < i64::from(i3.rto_ms), || format!("la segunda retransmisión salió a los {} ms (RTO {} ms)", espera_c, i3.rto_ms))?;
    lado.confirmar(par, s7.fin(), &[], 0)?;
    hilo::dormir(Duracion::desde_ms(50));
    let fin = info(p, &c)?;
    exigir(fin.retransmitidos.wrapping_sub(inicio.retransmitidos) == 2, || {
        format!("se retransmitieron {} segmentos y debían ser 2", fin.retransmitidos.wrapping_sub(inicio.retransmitidos))
    })?;
    exigir(fin.vencimientos_rto == inicio.vencimientos_rto && fin.en_vuelo == 0, || "quedó algo en vuelo o hubo RTO".into())?;
    detalle.push(format!(
        "la retransmisión de S4 [{:#x}, {:#x}) se perdió: S7 llegó y RACK la mandó otra vez a los {} ms, sin RTO",
        s4, s4_fin, espera_c
    ));
    cerrar(&mut c);
    Ok(dice(
        "simuló un RTT de 200 ms con reordenamiento, una pérdida y una retransmisión perdida",
        "sin retransmisión espuria, pérdida reparada tras la ventana de reordenamiento y retransmisión perdida detectada, todo sin RTO",
    ))
}

// --- ECN ---------------------------------------------------------------------------------------------------

/// El RTT simulado de la prueba de ECN: la sonda de cola (TLP) sale a los 2 RTT, así que tiene que ser
/// mucho mayor que las esperas de 50 ms de la prueba para que no se cuente como retransmisión del ECE.
const RTT_ECN_MS: u64 = 200;

pub fn ecn(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    presentarse(par)?;
    // Sin la opción, el SYN no pide ECN.
    let (mut sin, _, syn) = conectar(p, par, [198, 51, 100, 23], 9103, SIN_RETRASO, 0, false)?;
    exigir(syn.banderas & (bt::ECE | bt::CWR) == 0, || format!("sin pedir ECN, el SYN lleva las banderas {:#04x}", syn.banderas))?;
    cerrar(&mut sin);

    let (mut c, mut lado, syn) = conectar(p, par, [198, 51, 100, 23], 9104, SIN_RETRASO | ECN, RTT_ECN_MS, true)?;
    exigir(syn.banderas & (bt::ECE | bt::CWR) == bt::ECE | bt::CWR, || format!("el SYN que pide ECN lleva las banderas {:#04x} (faltan ECE y CWR)", syn.banderas))?;
    detalle.push(String::from("SYN con ECE|CWR (sin la opción, sin ellas); el SYN-ACK del par acepta con ECE"));

    // Cuatro segmentos; el ACK de los dos primeros trae ECE.
    r(c.enviar_todo(&vec![4u8; 4 * MSS_PAR as usize], plazo_ms(2000)), "red: enviar 4 segmentos")?;
    let (segs, _) = juntar(par, &lado, 4, "la ráfaga")?;
    exigir(segs.iter().all(|s| s.banderas & bt::CWR == 0), || "un dato salió con CWR sin haber recibido ECE".into())?;
    let antes = info(p, &c)?;
    lado.confirmar(par, segs[2].seq, &[], bt::ECE)?;
    hilo::dormir(Duracion::desde_ms(50));
    let tras_ece = info(p, &c)?;
    exigir(tras_ece.ssthresh < antes.ssthresh && tras_ece.cwnd < antes.cwnd, || {
        format!("tras el ECE la ventana pasó de {} a {} y el umbral de {} a {}: no se redujo", antes.cwnd, tras_ece.cwnd, antes.ssthresh, tras_ece.ssthresh)
    })?;
    // Otro ECE de la misma ventana no la reduce otra vez.
    lado.confirmar(par, segs[3].fin(), &[], bt::ECE)?;
    hilo::dormir(Duracion::desde_ms(50));
    let segundo = info(p, &c)?;
    exigir(segundo.ssthresh == tras_ece.ssthresh, || {
        format!("un segundo ECE de la misma ventana cambió el umbral de {} a {}", tras_ece.ssthresh, segundo.ssthresh)
    })?;
    exigir(segundo.retransmitidos == antes.retransmitidos && segundo.recuperaciones == antes.recuperaciones, || {
        "el ECE causó retransmisiones o una recuperación".into()
    })?;
    // El siguiente dato nuevo lleva CWR; el que sigue, ya no.
    r(c.enviar_todo(b"despues del ECE", plazo_ms(2000)), "red: enviar tras el ECE")?;
    let d = esperar_de(par, &lado, 2000, "el dato que sigue al ECE", |v| !v.carga.is_empty())?;
    exigir(d.banderas & bt::CWR != 0, || format!("el primer dato después del ECE salió sin CWR (banderas {:#04x})", d.banderas))?;
    lado.confirmar(par, d.fin(), &[], 0)?;
    r(c.enviar_todo(b"otro mas", plazo_ms(2000)), "red: enviar otro")?;
    let d2 = esperar_de(par, &lado, 2000, "el dato siguiente", |v| !v.carga.is_empty() && v.seq == d.fin())?;
    exigir(d2.banderas & bt::CWR == 0, || "CWR salió en más de un segmento".into())?;
    lado.confirmar(par, d2.fin(), &[], 0)?;
    detalle.push(format!(
        "ECE: ventana {} → {} y umbral {} → {} una sola vez (el segundo ECE de la misma ventana no cambió nada), sin retransmitir; CWR en el dato siguiente",
        antes.cwnd, tras_ece.cwnd, antes.ssthresh, tras_ece.ssthresh
    ));
    cerrar(&mut c);
    Ok(dice("negoció ECN y mandó ECE desde el par", "ECE|CWR en el SYN, una reducción por ventana sin retransmitir y CWR en el dato siguiente"))
}

pub fn ecn_ip(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    presentarse(par)?;
    let (mut c, mut lado, syn) = conectar(p, par, [198, 51, 100, 24], 9105, SIN_RETRASO | ECN, 0, true)?;
    exigir(syn.ecn == NO_ECT, || format!("el SYN salió con los bits ECN {} en la cabecera IP (debía ser no ECT)", syn.ecn))?;

    // Los datos nuevos van con ECT(0); su retransmisión, no.
    r(c.enviar_todo(b"con ECT", plazo_ms(2000)), "red: enviar")?;
    let d = esperar_de(par, &lado, 2000, "el dato nuevo", |v| !v.carga.is_empty())?;
    exigir(d.ecn == ECT0, || {
        format!("el dato nuevo salió con los bits ECN {} y debía ser ECT(0): el servicio no marca ECT(0) en la cabecera IP de lo que el motor pide", d.ecn)
    })?;
    let re = esperar_de(par, &lado, 3000, "la retransmisión del dato", |v| v.seq == d.seq && !v.carga.is_empty())?;
    exigir(re.ecn == NO_ECT, || format!("la retransmisión salió con los bits ECN {} (debía ser no ECT)", re.ecn))?;
    lado.confirmar(par, d.fin(), &[], 0)?;

    // CE en un paquete del par: los ACK llevan ECE hasta que el par manda CWR.
    lado.mandar(par, bt::ACK | bt::PSH, b"uno", &[], CE)?;
    let a1 = esperar_de(par, &lado, 2000, "el ACK del paquete marcado CE", |v| v.ack == lado.seq_par)?;
    exigir(a1.banderas & bt::ECE != 0, || "el ACK de un paquete marcado CE no lleva ECE: el servicio no le pasa al motor los bits ECN de la cabecera IP".into())?;
    exigir(a1.ecn == NO_ECT, || format!("un ACK solo salió con los bits ECN {}", a1.ecn))?;
    lado.mandar(par, bt::ACK | bt::PSH, b"dos", &[], NO_ECT)?;
    let a2 = esperar_de(par, &lado, 2000, "el ACK del paquete siguiente", |v| v.ack == lado.seq_par)?;
    exigir(a2.banderas & bt::ECE != 0, || "el ECE se dejó de mandar antes de recibir CWR".into())?;
    lado.mandar(par, bt::ACK | bt::PSH | bt::CWR, b"tres", &[], NO_ECT)?;
    let a3 = esperar_de(par, &lado, 2000, "el ACK del paquete con CWR", |v| v.ack == lado.seq_par)?;
    exigir(a3.banderas & bt::ECE == 0, || "después de recibir CWR los ACK siguen con ECE".into())?;
    let mut buf = [0u8; 32];
    let mut leidos = 0;
    while leidos < 10 {
        let n = r(c.recibir(&mut buf[leidos..], plazo_ms(2000)), "red: recibir del par")?;
        if n == 0 {
            break;
        }
        leidos += n;
    }
    exigir(&buf[..leidos] == b"unodostres", || "los datos del par llegaron alterados".into())?;
    let i = info(p, &c)?;
    exigir(i.estado == estado_tcp::ESTABLECIDA, || format!("la conexión quedó en el estado {}", i.estado))?;
    detalle.push(String::from(
        "SYN no ECT; dato nuevo ECT(0) y su retransmisión no ECT; CE recibido → ECE en los ACK (no ECT) hasta el CWR del par",
    ));
    cerrar(&mut c);
    Ok(dice("miró los bits ECN de la cabecera IP en los dos sentidos", "ECT(0) solo en datos nuevos; CE → ECE hasta CWR"))
}

// --- MTU sin ICMP -------------------------------------------------------------------------------------

/// El camino simulado tira en silencio todo paquete IP más grande que esto.
const MTU_CAMINO: usize = 1200;
/// Lo que se manda por la conexión mientras se busca el MTU.
const TOTAL_SONDEO: usize = 600 * 1024;

/// Lo que recibió el par: hasta dónde llegó todo junto y los bloques sueltos
/// de encima (desplazamientos desde el primer byte).
struct Receptor {
    nxt: u32,
    bloques: Vec<(u32, u32)>,
}

impl Receptor {
    /// Anota `[a, b)` y devuelve el bloque suelto que lo contiene, si quedó suelto.
    fn recibir(&mut self, a: u32, b: u32) -> Option<(u32, u32)> {
        if b <= self.nxt {
            return None;
        }
        let a = a.max(self.nxt);
        self.bloques.push((a, b));
        self.bloques.sort_unstable();
        let mut juntos: Vec<(u32, u32)> = Vec::new();
        for &(x, y) in &self.bloques {
            match juntos.last_mut() {
                Some(u) if x <= u.1 => u.1 = u.1.max(y),
                _ => juntos.push((x, y)),
            }
        }
        while let Some(&(x, y)) = juntos.first() {
            if x <= self.nxt {
                self.nxt = self.nxt.max(y);
                juntos.remove(0);
            } else {
                break;
            }
        }
        self.bloques = juntos;
        self.bloques.iter().copied().find(|&(x, y)| x <= a && b <= y)
    }
}

pub fn mtu_sin_icmp(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    presentarse(par)?;
    let (c, mut lado, _) = conectar(p, par, [198, 51, 100, 25], 9106, 0, 0, false)?;
    let base = lado.ack_par;
    let antes = info(p, &c)?;
    exigir(antes.mss == MSS_PAR, || format!("la conexión empezó con MSS {} y debía ser 1460", antes.mss))?;
    let datos = vec![0x6bu8; TOTAL_SONDEO];
    let mut c = c;
    let escritor = en_segundo_plano("tcp-extras-plpmtud", move || {
        let resultado = c.enviar_todo(&datos, plazo_ms(30_000));
        (c, resultado)
    })?;

    let mut rec = Receptor { nxt: 0, bloques: Vec::new() };
    // Los tamaños de paquete en el orden en que aparecieron, y si pasaron.
    let mut tamanos: Vec<(usize, bool)> = Vec::new();
    let mut tirados = 0u32;
    let limite = plazo_ms(25_000);
    while (rec.nxt as usize) < TOTAL_SONDEO {
        let Some(v) = siguiente(par, &lado, limite)? else { break };
        if v.carga.is_empty() {
            continue;
        }
        let pasa = v.total <= MTU_CAMINO;
        if !tamanos.iter().any(|&(t, _)| t == v.total) && v.total > 1000 {
            tamanos.push((v.total, pasa));
        }
        if !pasa {
            tirados += 1;
            continue;
        }
        let a = v.seq.wrapping_sub(base);
        let b = v.fin().wrapping_sub(base);
        let suelto = rec.recibir(a, b);
        let mut sack: Vec<(u32, u32)> = Vec::new();
        if let Some(s) = suelto {
            sack.push(s);
        }
        for &blq in &rec.bloques {
            if sack.len() < 3 && Some(blq) != suelto {
                sack.push(blq);
            }
        }
        let sack: Vec<(u32, u32)> = sack.iter().map(|&(x, y)| (base.wrapping_add(x), base.wrapping_add(y))).collect();
        lado.confirmar(par, base.wrapping_add(rec.nxt), &sack, 0)?;
    }
    let (mut c, resultado) = escritor.esperar(10_000)?;
    let fin = info(p, &c)?;
    cerrar(&mut c);
    let lista: Vec<String> = tamanos.iter().map(|&(t, pasa)| format!("{}{}", t, if pasa { "✓" } else { "✗" })).collect();
    detalle.push(format!("tamaños de paquete en el orden en que aparecieron (✗ = el camino lo tiró): {}", lista.join(" ")));
    detalle.push(format!(
        "llegaron {} de {} bytes; {} paquetes tirados; {} vencimientos de RTO, {} recuperaciones; MSS final {} (MTU {})",
        rec.nxt,
        TOTAL_SONDEO,
        tirados,
        fin.vencimientos_rto.wrapping_sub(antes.vencimientos_rto),
        fin.recuperaciones.wrapping_sub(antes.recuperaciones),
        fin.mss,
        fin.mss + 40
    ));
    exigir(rec.nxt as usize == TOTAL_SONDEO, || format!("solo llegaron {} de {} bytes por el camino de MTU {}", rec.nxt, TOTAL_SONDEO, MTU_CAMINO))?;
    r(resultado, "red: enviar por el camino de MTU 1200")?;
    exigir(tamanos.first().is_some_and(|&(t, pasa)| t == 1500 && !pasa), || "la conexión no empezó con paquetes de 1500".into())?;
    exigir(tamanos.iter().any(|&(t, pasa)| t == 1064 && pasa), || "tras el agujero negro no bajó al piso de 1064 bytes".into())?;
    exigir(fin.vencimientos_rto.wrapping_sub(antes.vencimientos_rto) >= 2, || "el agujero negro se detectó sin dos RTO".into())?;
    exigir(tamanos.iter().any(|&(t, pasa)| t > MTU_CAMINO && t < 1500 && !pasa), || "no hubo ninguna sonda que el camino tirara".into())?;
    exigir(tamanos.iter().any(|&(t, pasa)| t > 1064 && t <= MTU_CAMINO && pasa), || "ninguna sonda confirmada subió el MTU sobre el piso".into())?;
    let mtu_final = fin.mss as usize + 40;
    exigir(mtu_final <= MTU_CAMINO && mtu_final + 32 > MTU_CAMINO, || {
        format!("la búsqueda terminó en MTU {} y el camino admite {}", mtu_final, MTU_CAMINO)
    })?;
    exigir(fin.recuperaciones == antes.recuperaciones, || "las sondas perdidas se trataron como congestión (hubo recuperación rápida)".into())?;
    Ok(dice(
        "tiró en silencio los paquetes de más de 1200 bytes, sin ICMP",
        "agujero negro detectado con dos RTO, bajada a 1064 y bisección con sondas hasta el MTU del camino, sin recuperación por las sondas",
    ))
}
