//! La pila IPv4 mínima del servicio: tramas Ethernet, ARP, IPv4, ICMP (eco y
//! destino inalcanzable), UDP, el cliente DHCP, la tabla de rutas y los
//! temporizadores. Son funciones de `Servicio` (definido en `servicio.rs`).
//!
//! # Lo que hace
//! - **Recibir**: acepta tramas para la MAC propia y de grupo; ARP (responde
//!   las solicitudes de su dirección, aprende de lo que esperaba); IPv4 sin
//!   fragmentos con su suma bien, para su dirección o por difusión; ICMP eco
//!   (responde las solicitudes, entrega las respuestas al ping que las
//!   espera) y destino inalcanzable (se lo dice al ping o al socket); UDP al
//!   socket que tenga el puerto, y al cliente DHCP en el puerto 68.
//! - **Enviar**: elige la ruta (más específica primero, después menor
//!   métrica), resuelve el salto por ARP (hasta 3 solicitudes, una por
//!   segundo; los paquetes esperan en una cola corta), arma IPv4 con «no
//!   fragmentar» y TTL 64, y entrega la trama al medio.
//! - **Rutas**: salen de las interfaces con enlace y dirección: una ruta
//!   conectada por red y, si hay puerta de enlace, la ruta por defecto. Si
//!   cae el enlace o se pierde la dirección, sus rutas desaparecen.
//! - **DHCP**: DISCOVER → OFFER → REQUEST → ACK, con reenvíos (4, 8, 16, 32 y
//!   64 s), renovación a T1 (unicast), reenlace a T2 (difusión) y vuelta a
//!   empezar si el arrendamiento vence o llega un NAK. La dirección, la
//!   máscara, la puerta de enlace y los servidores DNS salen de las
//!   opciones; sin T1 y T2 se usan la mitad y 7/8 del arrendamiento.
//!
//! # Lo que no hace
//! No reensambla ni fragmenta, no responde ICMP «puerto inalcanzable», no
//! detecta direcciones repetidas antes de usar la que dio DHCP, no responde
//! por su propia dirección a un ping propio (el servicio lo contesta sin
//! pasar por la red) y no tiene TCP.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::bytes_de;
use biblioteca as nv;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::monotonico;

use red::protocolo::{
    CabeceraDatagrama, CabeceraTrama, EntradaDns, EntradaRuta, MAX_CARGA_UDP, configuracion, estado_dhcp, evento, motivo,
    tipo_datagrama, tipo_interfaz, tipo_trama,
};
use red::rtl8168::{ErrorTx, EstadoEnlace};
use red::trama::{
    Arp, IP_DIFUSION, Ip4, Ipv4, MAC_DIFUSION, Mac, MensajeDhcp, Udp, construir_arp, construir_dhcp,
    construir_ethernet, construir_icmp, construir_ipv4, construir_udp, dhcp, es_de_grupo, leer_arp, leer_dhcp, leer_ethernet,
    leer_icmp, leer_ipv4, leer_udp, operacion_arp, protocolo_ip, tipo_ethernet, tipo_icmp,
};

use crate::servicio::{
    ConfigIp, Dhcp, EntradaArp, EsperaArp, Medio, Origen, SEGUNDO, Servicio, difusion_dirigida, en_la_red,
    PERIODO_SONDEO,
};

const VIGENCIA_ARP: i64 = 300 * SEGUNDO;
const SOLICITUDES_ARP: u8 = 3;
const PAQUETES_POR_SALTO: usize = 4;
const SALTOS_EN_ESPERA: usize = 8;
const ENTRADAS_ARP: usize = 64;
const METRICA_INTEGRADA: u32 = 100;
const METRICA_EXTERNA: u32 = 200;
/// Cada cuánto se reenvía una renovación de DHCP sin respuesta.
const REINTENTO_RENOVACION: i64 = 30 * SEGUNDO;

fn mascara_por_clase(ip: &Ip4) -> Ip4 {
    match ip[0] {
        0..=127 => [255, 0, 0, 0],
        128..=191 => [255, 255, 0, 0],
        _ => [255, 255, 255, 0],
    }
}

fn prefijo(m: &Ip4) -> u32 {
    u32::from_be_bytes(*m).leading_ones()
}

impl Servicio {
    // --- Rutas ------------------------------------------------------------------------------------

    /// La tabla de rutas: más específica primero y, a igual prefijo, menor
    /// métrica primero.
    pub fn calcular_rutas(&self) -> Vec<EntradaRuta> {
        let mut rutas = Vec::new();
        for i in &self.interfaces {
            let Some(c) = &i.config else { continue };
            if !i.enlace.arriba {
                continue;
            }
            let metrica = if i.tipo == tipo_interfaz::INTEGRADA { METRICA_INTEGRADA } else { METRICA_EXTERNA };
            let red = (u32::from_be_bytes(c.direccion) & u32::from_be_bytes(c.mascara)).to_be_bytes();
            rutas.push(EntradaRuta { destino: red, mascara: c.mascara, puerta: [0; 4], interfaz: i.id, metrica, _relleno: 0 });
            if c.puerta != [0; 4] {
                rutas.push(EntradaRuta { destino: [0; 4], mascara: [0; 4], puerta: c.puerta, interfaz: i.id, metrica, _relleno: 0 });
            }
        }
        rutas.sort_by(|a, b| prefijo(&b.mascara).cmp(&prefijo(&a.mascara)).then(a.metrica.cmp(&b.metrica)).then(a.interfaz.cmp(&b.interfaz)));
        rutas
    }

    /// Los servidores DNS, primero los de la interfaz de la mejor ruta por
    /// defecto y después los demás, sin repetir.
    pub fn calcular_dns(&self) -> Vec<EntradaDns> {
        let mut orden: Vec<u32> = Vec::new();
        for r in self.calcular_rutas() {
            if r.destino == [0; 4] && r.mascara == [0; 4] && !orden.contains(&r.interfaz) {
                orden.push(r.interfaz);
            }
        }
        for i in &self.interfaces {
            if i.enlace.arriba && i.config.is_some() && !orden.contains(&i.id) {
                orden.push(i.id);
            }
        }
        let mut lista: Vec<EntradaDns> = Vec::new();
        for id in orden {
            let Some(idx) = self.indice_de(id) else { continue };
            if let Some(c) = &self.interfaces[idx].config {
                for d in &c.dns {
                    if !lista.iter().any(|e| e.direccion == *d) {
                        lista.push(EntradaDns { direccion: *d, interfaz: id });
                    }
                }
            }
        }
        lista
    }

    /// Por qué no hay ruta: sin enlace, sin dirección o sin ruta.
    fn motivo_sin_ruta(&self, forzada: u32) -> u32 {
        let candidatas: Vec<&crate::servicio::Interfaz> = self.interfaces.iter().filter(|i| forzada == 0 || i.id == forzada).collect();
        if candidatas.is_empty() {
            return motivo::INTERFAZ_INEXISTENTE;
        }
        if !candidatas.iter().any(|i| i.enlace.arriba) {
            return motivo::SIN_ENLACE;
        }
        if !candidatas.iter().any(|i| i.enlace.arriba && i.config.is_some()) {
            return motivo::SIN_DIRECCION;
        }
        motivo::SIN_RUTA
    }

    /// La interfaz y el salto para llegar a `destino` (`forzada` ≠ 0 limita a
    /// esa interfaz).
    pub fn ruta_para(&self, destino: Ip4, forzada: u32) -> Result<(usize, Ip4), u32> {
        for r in self.calcular_rutas() {
            if forzada != 0 && r.interfaz != forzada {
                continue;
            }
            if en_la_red(&r.destino, &r.mascara, &destino) {
                let idx = self.indice_de(r.interfaz).ok_or(motivo::SIN_RUTA)?;
                let salto = if r.puerta == [0; 4] { destino } else { r.puerta };
                return Ok((idx, salto));
            }
        }
        Err(self.motivo_sin_ruta(forzada))
    }

    // --- Direcciones --------------------------------------------------------------------------------

    /// Quita la dirección de la interfaz (y con ella sus rutas).
    pub fn descartar_direccion(&mut self, idx: usize) {
        let i = &mut self.interfaces[idx];
        let id = i.id;
        let tenia = i.config.take().is_some();
        i.arp.clear();
        if tenia {
            self.emitir(evento::DIRECCION, id, 0);
        }
    }

    /// Pone la dirección de la interfaz y la anuncia por ARP.
    pub fn poner_direccion(&mut self, idx: usize, config: ConfigIp, tipo: u8) {
        let id = self.interfaces[idx].id;
        let valor = u64::from(u32::from_be_bytes(config.direccion));
        let arriba = self.interfaces[idx].enlace.arriba;
        {
            let i = &mut self.interfaces[idx];
            i.config = Some(config);
            i.configuracion = tipo;
        }
        self.emitir(evento::DIRECCION, id, valor);
        if arriba {
            self.arp_anunciar(idx);
        }
    }

    /// El enlace de una interfaz cambió (o se acaba de conocer).
    pub fn cambio_enlace(&mut self, idx: usize, nuevo: EstadoEnlace) {
        let id = self.interfaces[idx].id;
        let antes = self.interfaces[idx].enlace;
        {
            let i = &mut self.interfaces[idx];
            if antes != nuevo {
                i.cambios_enlace += 1;
            }
            i.enlace = nuevo;
        }
        if antes != nuevo {
            self.emitir(evento::ENLACE, id, u64::from(nuevo.arriba));
        }
        if !nuevo.arriba {
            // Sin enlace no hay vecinos ni dirección que valga: la de DHCP se
            // pierde (se vuelve a pedir al volver el enlace); la fija se queda.
            let fija = self.interfaces[idx].configuracion == configuracion::FIJA;
            if !fija {
                self.descartar_direccion(idx);
                self.interfaces[idx].configuracion = configuracion::NINGUNA;
            }
            let i = &mut self.interfaces[idx];
            i.arp.clear();
            i.espera_arp.clear();
            i.dhcp = Dhcp::nuevo(if fija { estado_dhcp::NINGUNO } else { estado_dhcp::SIN_ENLACE });
        } else if !antes.arriba {
            if self.interfaces[idx].configuracion == configuracion::FIJA {
                self.arp_anunciar(idx);
            } else {
                self.dhcp_iniciar(idx);
            }
        }
    }

    // --- Tramas ---------------------------------------------------------------------------------------

    /// Entrega una trama al medio de la interfaz.
    pub fn enviar_trama(&mut self, idx: usize, trama: Vec<u8>) -> Result<(), u32> {
        let largo = trama.len() as u64;
        let i = &mut self.interfaces[idx];
        if !i.enlace.arriba {
            return Err(motivo::SIN_ENLACE);
        }
        let resultado = match &mut i.medio {
            Medio::Integrada(r) => r.enviar(&trama).map_err(|e| if e == ErrorTx::ColaLlena { motivo::COLA_LLENA } else { motivo::FALLO_DE_ENVIO }),
            Medio::Externa(canal) => {
                let cab = CabeceraTrama { tipo: tipo_trama::TRAMA, ..CabeceraTrama::default() };
                let mut bytes = Vec::with_capacity(size_of::<CabeceraTrama>() + trama.len());
                bytes.extend_from_slice(bytes_de(&cab));
                bytes.extend_from_slice(&trama);
                canal.escribir(&bytes).map_err(|e| if e == nv::Error::ParCerrado { motivo::FALLO_DE_ENVIO } else { motivo::COLA_LLENA })
            }
            Medio::Ausente => Err(motivo::SIN_ENLACE),
        };
        match resultado {
            Ok(()) => {
                i.est.tx_tramas += 1;
                i.est.tx_bytes += largo;
            }
            Err(_) => i.est.errores_tx += 1,
        }
        resultado
    }

    fn siguiente_id_ip(&mut self) -> u16 {
        self.id_ip = self.id_ip.wrapping_add(1);
        self.id_ip
    }

    /// Envía un paquete IPv4 ya armado: a la difusión de Ethernet, o al salto
    /// resolviéndolo por ARP (si no está, el paquete espera la respuesta).
    pub fn enviar_ip(&mut self, idx: usize, salto: Ip4, difusion: bool, paquete: Vec<u8>, origen: Origen) -> Result<(), u32> {
        let mac = self.interfaces[idx].mac;
        if paquete.len() > usize::from(self.interfaces[idx].mtu) {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        if difusion {
            return self.enviar_trama(idx, construir_ethernet(&MAC_DIFUSION, &mac, tipo_ethernet::IPV4, &paquete));
        }
        let ahora = monotonico();
        if let Some(destino) = self.arp_buscar(idx, &salto, ahora) {
            return self.enviar_trama(idx, construir_ethernet(&destino, &mac, tipo_ethernet::IPV4, &paquete));
        }
        if !self.interfaces[idx].enlace.arriba {
            return Err(motivo::SIN_ENLACE);
        }
        let i = &mut self.interfaces[idx];
        if let Some(e) = i.espera_arp.iter_mut().find(|e| e.salto == salto) {
            if e.paquetes.len() >= PAQUETES_POR_SALTO {
                return Err(motivo::COLA_LLENA);
            }
            e.paquetes.push((paquete, origen));
            return Ok(());
        }
        if i.espera_arp.len() >= SALTOS_EN_ESPERA {
            return Err(motivo::COLA_LLENA);
        }
        i.espera_arp.push(EsperaArp { salto, paquetes: alloc::vec![(paquete, origen)], intentos: 1, proximo: ahora + SEGUNDO });
        self.arp_solicitar(idx, salto);
        Ok(())
    }

    /// Una trama llegó por el medio de la interfaz.
    pub fn recibir_trama(&mut self, idx: usize, trama: &[u8]) {
        {
            let i = &mut self.interfaces[idx];
            i.est.rx_tramas += 1;
            i.est.rx_bytes += trama.len() as u64;
        }
        let e = match leer_ethernet(trama) {
            Ok(e) => e,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        };
        if e.destino != self.interfaces[idx].mac && !es_de_grupo(&e.destino) {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        match e.tipo {
            tipo_ethernet::ARP => self.arp_recibido(idx, e.carga),
            tipo_ethernet::IPV4 => self.ipv4_recibido(idx, e.origen, e.carga),
            _ => self.interfaces[idx].est.descartadas += 1,
        }
    }

    // --- ARP ------------------------------------------------------------------------------------------

    fn arp_buscar(&self, idx: usize, ip: &Ip4, ahora: i64) -> Option<Mac> {
        self.interfaces[idx].arp.iter().find(|e| e.ip == *ip && e.expira > ahora).map(|e| e.mac)
    }

    fn arp_aprender(&mut self, idx: usize, ip: Ip4, mac: Mac, ahora: i64) {
        if ip == [0; 4] || es_de_grupo(&mac) {
            return;
        }
        let i = &mut self.interfaces[idx];
        match i.arp.iter_mut().find(|e| e.ip == ip) {
            Some(e) => {
                e.mac = mac;
                e.expira = ahora + VIGENCIA_ARP;
            }
            None => {
                if i.arp.len() >= ENTRADAS_ARP {
                    i.arp.remove(0);
                }
                i.arp.push(EntradaArp { ip, mac, expira: ahora + VIGENCIA_ARP });
            }
        }
        let Some(pos) = i.espera_arp.iter().position(|e| e.salto == ip) else { return };
        let espera = i.espera_arp.remove(pos);
        let propia = i.mac;
        for (paquete, _) in espera.paquetes {
            let _ = self.enviar_trama(idx, construir_ethernet(&mac, &propia, tipo_ethernet::IPV4, &paquete));
        }
    }

    fn arp_recibido(&mut self, idx: usize, carga: &[u8]) {
        let Ok(a) = leer_arp(carga) else {
            self.interfaces[idx].est.descartadas += 1;
            return;
        };
        let ahora = monotonico();
        let mi_ip = self.interfaces[idx].config.as_ref().map(|c| c.direccion);
        let para_mi = mi_ip == Some(a.ip_destino);
        let esperada = {
            let i = &self.interfaces[idx];
            i.espera_arp.iter().any(|e| e.salto == a.ip_origen) || i.arp.iter().any(|e| e.ip == a.ip_origen)
        };
        // Solo se aprende de quien nos habla a nosotros o de quien ya
        // conocíamos o esperábamos: una tabla que cualquiera llena no sirve.
        if para_mi || esperada {
            self.arp_aprender(idx, a.ip_origen, a.mac_origen, ahora);
        }
        if a.operacion == operacion_arp::SOLICITUD && para_mi {
            let respuesta = Arp {
                operacion: operacion_arp::RESPUESTA,
                mac_origen: self.interfaces[idx].mac,
                ip_origen: a.ip_destino,
                mac_destino: a.mac_origen,
                ip_destino: a.ip_origen,
            };
            let trama = construir_ethernet(&a.mac_origen, &self.interfaces[idx].mac, tipo_ethernet::ARP, &construir_arp(&respuesta));
            let _ = self.enviar_trama(idx, trama);
        }
    }

    fn arp_solicitar(&mut self, idx: usize, ip: Ip4) {
        let i = &self.interfaces[idx];
        let origen = i.config.as_ref().map_or([0; 4], |c| c.direccion);
        let a = Arp { operacion: operacion_arp::SOLICITUD, mac_origen: i.mac, ip_origen: origen, mac_destino: [0; 6], ip_destino: ip };
        let trama = construir_ethernet(&MAC_DIFUSION, &i.mac, tipo_ethernet::ARP, &construir_arp(&a));
        let _ = self.enviar_trama(idx, trama);
    }

    /// ARP gratuito: avisa a la red que esta MAC tiene esta dirección.
    pub fn arp_anunciar(&mut self, idx: usize) {
        let Some(ip) = self.interfaces[idx].config.as_ref().map(|c| c.direccion) else { return };
        self.arp_solicitar_propio(idx, ip);
    }

    fn arp_solicitar_propio(&mut self, idx: usize, ip: Ip4) {
        let mac = self.interfaces[idx].mac;
        let a = Arp { operacion: operacion_arp::SOLICITUD, mac_origen: mac, ip_origen: ip, mac_destino: [0; 6], ip_destino: ip };
        let trama = construir_ethernet(&MAC_DIFUSION, &mac, tipo_ethernet::ARP, &construir_arp(&a));
        let _ = self.enviar_trama(idx, trama);
    }

    /// Reenvía las solicitudes ARP sin respuesta y abandona las que ya
    /// llevan tres, avisando a quien esperaba.
    fn tareas_arp(&mut self, idx: usize, ahora: i64) {
        let mut reenviar: Vec<Ip4> = Vec::new();
        let mut abandonadas: Vec<EsperaArp> = Vec::new();
        {
            let i = &mut self.interfaces[idx];
            let mut k = 0;
            while k < i.espera_arp.len() {
                if i.espera_arp[k].proximo > ahora {
                    k += 1;
                } else if i.espera_arp[k].intentos >= SOLICITUDES_ARP {
                    abandonadas.push(i.espera_arp.remove(k));
                } else {
                    i.espera_arp[k].intentos += 1;
                    i.espera_arp[k].proximo = ahora + SEGUNDO;
                    reenviar.push(i.espera_arp[k].salto);
                    k += 1;
                }
            }
        }
        for ip in reenviar {
            self.arp_solicitar(idx, ip);
        }
        for e in abandonadas {
            for (paquete, origen) in e.paquetes {
                self.fallar_origen(origen, motivo::ARP_SIN_RESPUESTA, &paquete);
            }
        }
    }

    /// Le dice a quien esperaba un paquete que no salió.
    fn fallar_origen(&mut self, origen: Origen, m: u32, paquete: &[u8]) {
        match origen {
            Origen::Ninguno => {}
            Origen::Ping(id) => self.terminar_ping(id, Err(m)),
            Origen::Udp(id) => {
                let destino = if paquete.len() >= 24 { [paquete[16], paquete[17], paquete[18], paquete[19]] } else { [0; 4] };
                let puerto = if paquete.len() >= 24 { u16::from_be_bytes([paquete[22], paquete[23]]) } else { 0 };
                self.error_socket(id, m, destino, puerto);
            }
        }
    }

    // --- IPv4 -----------------------------------------------------------------------------------------

    fn ipv4_recibido(&mut self, idx: usize, mac_origen: Mac, carga: &[u8]) {
        let ip = match leer_ipv4(carga) {
            Ok(p) => p,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        };
        if ip.fragmentado {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        // Sin dirección solo importa DHCP: se acepta todo y UDP filtra.
        let mio = match &self.interfaces[idx].config {
            Some(c) => ip.destino == c.direccion || ip.destino == IP_DIFUSION || ip.destino == difusion_dirigida(&c.direccion, &c.mascara),
            None => true,
        };
        if !mio {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        match ip.protocolo {
            protocolo_ip::ICMP => self.icmp_recibido(idx, mac_origen, &ip),
            protocolo_ip::UDP => self.udp_recibido(idx, &ip),
            _ => self.interfaces[idx].est.descartadas += 1,
        }
    }

    // --- ICMP -----------------------------------------------------------------------------------------

    fn icmp_recibido(&mut self, idx: usize, mac_origen: Mac, ip: &Ipv4<'_>) {
        let Ok(m) = leer_icmp(ip.carga) else {
            self.interfaces[idx].est.descartadas += 1;
            return;
        };
        let Some(mi_ip) = self.interfaces[idx].config.as_ref().map(|c| c.direccion) else { return };
        match m.tipo {
            tipo_icmp::SOLICITUD_ECO => {
                // Solo se contesta lo que va a esta dirección, nunca a la difusión.
                if ip.destino != mi_ip {
                    return;
                }
                let respuesta = construir_icmp(tipo_icmp::RESPUESTA_ECO, 0, m.resto, m.carga);
                let id = self.siguiente_id_ip();
                let paquete = construir_ipv4(&mi_ip, &ip.origen, protocolo_ip::ICMP, 64, id, &respuesta);
                let trama = construir_ethernet(&mac_origen, &self.interfaces[idx].mac, tipo_ethernet::IPV4, &paquete);
                let _ = self.enviar_trama(idx, trama);
            }
            tipo_icmp::RESPUESTA_ECO => {
                let ident = u16::from_be_bytes([m.resto[0], m.resto[1]]);
                let secuencia = u16::from_be_bytes([m.resto[2], m.resto[3]]);
                let ahora = monotonico();
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == ip.origen && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| (p.id, p.enviado));
                if let Some((id, enviado)) = hallado {
                    let rtt = (ahora - enviado).max(0) as u64;
                    self.terminar_ping(id, Ok((rtt, ip.ttl, m.carga.len() as u16)));
                }
            }
            tipo_icmp::DESTINO_INALCANZABLE => self.inalcanzable(m.carga),
            _ => {}
        }
    }

    /// Un router dijo que no alcanza lo que se le mandó: `original` trae el
    /// encabezado IPv4 y los primeros 8 bytes del paquete original.
    fn inalcanzable(&mut self, original: &[u8]) {
        if original.len() < 28 || original[0] >> 4 != 4 {
            return;
        }
        let ihl = usize::from(original[0] & 0x0f) * 4;
        if ihl < 20 || original.len() < ihl + 8 {
            return;
        }
        let destino = [original[16], original[17], original[18], original[19]];
        match original[9] {
            protocolo_ip::ICMP => {
                let ident = u16::from_be_bytes([original[ihl + 4], original[ihl + 5]]);
                let secuencia = u16::from_be_bytes([original[ihl + 6], original[ihl + 7]]);
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == destino && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| p.id);
                if let Some(id) = hallado {
                    self.terminar_ping(id, Err(motivo::INALCANZABLE));
                }
            }
            protocolo_ip::UDP => {
                let origen = u16::from_be_bytes([original[ihl], original[ihl + 1]]);
                let puerto_destino = u16::from_be_bytes([original[ihl + 2], original[ihl + 3]]);
                let hallado = self.sockets.iter().find(|s| s.puerto == origen).map(|s| s.id);
                if let Some(id) = hallado {
                    self.error_socket(id, motivo::INALCANZABLE, destino, puerto_destino);
                }
            }
            _ => {}
        }
    }

    /// Arma y envía una solicitud de eco.
    pub fn enviar_eco(&mut self, pid: u32, destino: Ip4, identificador: u16, secuencia: u16, largo: u16) -> Result<(), u32> {
        let (idx, salto) = self.ruta_para(destino, 0)?;
        let origen = self.interfaces[idx].config.as_ref().map(|c| c.direccion).ok_or(motivo::SIN_DIRECCION)?;
        let carga: Vec<u8> = (0..largo).map(|k| k as u8).collect();
        let mut resto = [0u8; 4];
        resto[0..2].copy_from_slice(&identificador.to_be_bytes());
        resto[2..4].copy_from_slice(&secuencia.to_be_bytes());
        let icmp = construir_icmp(tipo_icmp::SOLICITUD_ECO, 0, resto, &carga);
        let id = self.siguiente_id_ip();
        let paquete = construir_ipv4(&origen, &destino, protocolo_ip::ICMP, 64, id, &icmp);
        self.enviar_ip(idx, salto, false, paquete, Origen::Ping(pid))
    }

    /// Termina un ping: con la respuesta (`Ok((ida y vuelta en ns, TTL, bytes))`)
    /// o con el motivo.
    pub fn terminar_ping(&mut self, id: u32, resultado: Result<(u64, u8, u16), u32>) {
        let Some(pos) = self.pings.iter().position(|p| p.id == id) else { return };
        let p = self.pings.remove(pos);
        match resultado {
            Ok((rtt, ttl, bytes)) => {
                let respuesta = red::protocolo::Respuesta { a: rtt, b: u64::from(ttl) | (u64::from(bytes) << 16), ..Default::default() };
                self.responder(p.conexion, p.peticion, crate::servicio::Salida { respuesta, ..Default::default() });
            }
            Err(m) => self.responder_fallo(p.conexion, p.peticion, crate::servicio::Fallo::Motivo(m)),
        }
    }

    // --- UDP ------------------------------------------------------------------------------------------

    fn udp_recibido(&mut self, idx: usize, ip: &Ipv4<'_>) {
        let u = match leer_udp(&ip.origen, &ip.destino, ip.carga) {
            Ok(u) => u,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        };
        let cliente_dhcp = {
            let i = &self.interfaces[idx];
            i.configuracion != configuracion::FIJA && i.dhcp.estado >= estado_dhcp::BUSCANDO
        };
        if u.puerto_destino == dhcp::PUERTO_CLIENTE && cliente_dhcp {
            self.dhcp_recibido(idx, ip, &u);
            return;
        }
        if self.interfaces[idx].config.is_none() {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        if !self.entregar_udp(idx, ip, &u) {
            self.interfaces[idx].est.sin_socket += 1;
        }
    }

    /// Entrega un datagrama al socket que tiene el puerto. `false` si no hay.
    fn entregar_udp(&mut self, idx: usize, ip: &Ipv4<'_>, u: &Udp<'_>) -> bool {
        let id_interfaz = self.interfaces[idx].id;
        let Some(s) = self.sockets.iter().find(|s| s.puerto == u.puerto_destino && (s.interfaz == 0 || s.interfaz == id_interfaz)) else {
            return false;
        };
        let cab = CabeceraDatagrama {
            tipo: tipo_datagrama::RECIBIDO,
            puerto: u.puerto_origen,
            direccion: ip.origen,
            local: ip.destino,
            puerto_local: u.puerto_destino,
            interfaz: id_interfaz as u16,
            valor: 0,
        };
        let mut bytes = Vec::with_capacity(size_of::<CabeceraDatagrama>() + u.carga.len());
        bytes.extend_from_slice(bytes_de(&cab));
        bytes.extend_from_slice(u.carga);
        if s.canal.escribir(&bytes).is_err() {
            // Cola llena o cliente ido: el datagrama se pierde, como en UDP.
            self.interfaces[idx].est.datagramas_perdidos += 1;
        }
        true
    }

    /// Envía un datagrama desde un socket. `forzada` = 0 elige la ruta.
    pub fn enviar_udp(&mut self, socket: u32, forzada: u32, destino: Ip4, puerto: u16, datos: &[u8]) -> Result<(), u32> {
        if datos.len() > MAX_CARGA_UDP {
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
        // Difusión limitada o dirigida: sale por una interfaz con enlace, sin ARP.
        let dirigida = self.interfaces.iter().position(|i| {
            (forzada == 0 || i.id == forzada)
                && i.enlace.arriba
                && i.config.as_ref().is_some_and(|c| c.mascara != [255; 4] && destino == difusion_dirigida(&c.direccion, &c.mascara))
        });
        let (idx, salto, difusion) = if destino == IP_DIFUSION {
            let idx = self
                .interfaces
                .iter()
                .position(|i| (forzada == 0 || i.id == forzada) && i.enlace.arriba)
                .ok_or_else(|| self.motivo_sin_ruta(forzada))?;
            (idx, destino, true)
        } else if let Some(idx) = dirigida {
            (idx, destino, true)
        } else {
            let (idx, salto) = self.ruta_para(destino, forzada)?;
            (idx, salto, false)
        };
        let origen = self.interfaces[idx].config.as_ref().map_or([0; 4], |c| c.direccion);
        let udp = construir_udp(&origen, &destino, puerto_local, puerto, datos);
        let id = self.siguiente_id_ip();
        let paquete = construir_ipv4(&origen, &destino, protocolo_ip::UDP, 64, id, &udp);
        self.enviar_ip(idx, salto, difusion, paquete, Origen::Udp(socket))
    }

    // --- DHCP -----------------------------------------------------------------------------------------

    /// Empieza (o reempieza) a pedir dirección por DHCP en la interfaz.
    pub fn dhcp_iniciar(&mut self, idx: usize) {
        let ahora = monotonico();
        let xid = self.numero_azar() as u32;
        let i = &mut self.interfaces[idx];
        if i.configuracion == configuracion::FIJA {
            return;
        }
        if !i.enlace.arriba {
            i.dhcp = Dhcp::nuevo(estado_dhcp::SIN_ENLACE);
            return;
        }
        i.dhcp = Dhcp {
            estado: estado_dhcp::BUSCANDO,
            xid,
            oferta: None,
            proximo: ahora + 4 * SEGUNDO,
            intentos: 1,
            inicio: ahora,
            t1: 0,
            t2: 0,
        };
        i.anotar(alloc::format!("DHCP: DISCOVER (transacción {:#010x})", xid));
        self.dhcp_enviar(idx, dhcp::tipo::DISCOVER);
    }

    /// Arma y envía un mensaje del cliente según el estado.
    fn dhcp_enviar(&mut self, idx: usize, tipo: u8) {
        let ahora = monotonico();
        let (mac, xid, estado, oferta, inicio, config) = {
            let i = &self.interfaces[idx];
            (i.mac, i.dhcp.xid, i.dhcp.estado, i.dhcp.oferta.clone(), i.dhcp.inicio, i.config.clone())
        };
        let mut m = MensajeDhcp {
            op: dhcp::PETICION,
            xid,
            segundos: ((ahora - inicio).max(0) / SEGUNDO).min(65535) as u16,
            chaddr: mac,
            tipo,
            ..MensajeDhcp::default()
        };
        let mut origen: Ip4 = [0; 4];
        let mut destino: Ip4 = IP_DIFUSION;
        let mut difusion = true;
        match (tipo, estado) {
            (dhcp::tipo::REQUEST, estado_dhcp::PIDIENDO) => {
                if let Some(o) = &oferta {
                    m.ip_pedida = Some(o.yiaddr);
                    m.servidor = o.servidor;
                }
            }
            (dhcp::tipo::REQUEST, estado_dhcp::RENOVANDO) => {
                if let Some(c) = &config {
                    m.ciaddr = c.direccion;
                    origen = c.direccion;
                    destino = c.servidor;
                    difusion = false;
                }
            }
            (dhcp::tipo::REQUEST, estado_dhcp::REENLAZANDO) => {
                if let Some(c) = &config {
                    m.ciaddr = c.direccion;
                    origen = c.direccion;
                }
            }
            _ => {}
        }
        // Mientras no hay dirección, el servidor debe contestar por difusión.
        m.difusion = origen == [0; 4];
        let udp = construir_udp(&origen, &destino, dhcp::PUERTO_CLIENTE, dhcp::PUERTO_SERVIDOR, &construir_dhcp(&m));
        let id = self.siguiente_id_ip();
        let paquete = construir_ipv4(&origen, &destino, protocolo_ip::UDP, 64, id, &udp);
        let salto = match (&config, difusion) {
            (Some(c), false) if en_la_red(&c.direccion, &c.mascara, &destino) => destino,
            (Some(c), false) if c.puerta != [0; 4] => c.puerta,
            _ => destino,
        };
        if let Err(e) = self.enviar_ip(idx, salto, difusion, paquete, Origen::Ninguno) {
            self.interfaces[idx].anotar(alloc::format!("DHCP: no se pudo enviar tipo {}: motivo {}", tipo, e));
        }
    }

    /// Llegó un mensaje al puerto 68.
    fn dhcp_recibido(&mut self, idx: usize, ip: &Ipv4<'_>, u: &Udp<'_>) {
        let m = match leer_dhcp(u.carga) {
            Ok(m) => m,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        };
        let (mac, xid, estado) = {
            let i = &self.interfaces[idx];
            (i.mac, i.dhcp.xid, i.dhcp.estado)
        };
        if m.op != dhcp::RESPUESTA || m.chaddr != mac || m.xid != xid {
            // De otra transacción u otro cliente: no es para nosotros.
            return;
        }
        let ahora = monotonico();
        match (estado, m.tipo) {
            (estado_dhcp::BUSCANDO, dhcp::tipo::OFFER) => {
                if m.yiaddr == [0; 4] {
                    return;
                }
                let i = &mut self.interfaces[idx];
                i.anotar(alloc::format!(
                    "DHCP: oferta {} de {}",
                    red::cliente::texto_ip(&m.yiaddr),
                    red::cliente::texto_ip(&m.servidor.unwrap_or(ip.origen))
                ));
                let mut oferta = m;
                if oferta.servidor.is_none() {
                    oferta.servidor = Some(ip.origen);
                }
                i.dhcp.oferta = Some(oferta);
                i.dhcp.estado = estado_dhcp::PIDIENDO;
                i.dhcp.intentos = 1;
                i.dhcp.proximo = ahora + 4 * SEGUNDO;
                self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
            }
            (estado_dhcp::PIDIENDO | estado_dhcp::RENOVANDO | estado_dhcp::REENLAZANDO, dhcp::tipo::ACK) => {
                self.dhcp_aceptar(idx, m, ip.origen, ahora);
            }
            (estado_dhcp::PIDIENDO | estado_dhcp::RENOVANDO | estado_dhcp::REENLAZANDO, dhcp::tipo::NAK) => {
                let texto = m.mensaje.clone().unwrap_or_default();
                self.interfaces[idx].anotar(alloc::format!("DHCP: el servidor rechazó la solicitud (NAK) {}", texto));
                self.descartar_direccion(idx);
                self.interfaces[idx].configuracion = configuracion::NINGUNA;
                self.dhcp_iniciar(idx);
            }
            _ => {}
        }
    }

    /// El servidor confirmó: la dirección queda puesta.
    fn dhcp_aceptar(&mut self, idx: usize, m: MensajeDhcp, de: Ip4, ahora: i64) {
        let infinito = m.arrendamiento == Some(u32::MAX);
        let arrendamiento = i64::from(m.arrendamiento.unwrap_or(3600).max(60));
        let t1 = m.t1.map_or(arrendamiento / 2, i64::from).min(arrendamiento);
        let t2 = m.t2.map_or(arrendamiento * 7 / 8, i64::from).clamp(t1, arrendamiento);
        let servidor = m.servidor.or_else(|| self.interfaces[idx].dhcp.oferta.as_ref().and_then(|o| o.servidor)).unwrap_or(de);
        let mascara = m.mascara.unwrap_or_else(|| mascara_por_clase(&m.yiaddr));
        let config = ConfigIp {
            direccion: m.yiaddr,
            mascara,
            puerta: m.routers.first().copied().unwrap_or([0; 4]),
            dns: m.dns.clone(),
            servidor,
            hasta: if infinito { 0 } else { ahora + arrendamiento * SEGUNDO },
        };
        let nueva = self.interfaces[idx].config.as_ref().map(|c| c.direccion) != Some(config.direccion);
        {
            let i = &mut self.interfaces[idx];
            i.anotar(alloc::format!(
                "DHCP: dirección {} máscara {} puerta {} DNS {} servidor {} por {} s",
                red::cliente::texto_ip(&config.direccion),
                red::cliente::texto_ip(&config.mascara),
                red::cliente::texto_ip(&config.puerta),
                config.dns.len(),
                red::cliente::texto_ip(&config.servidor),
                if infinito { String::from("siempre") } else { alloc::format!("{}", arrendamiento) }
            ));
            i.dhcp.oferta = None;
            i.dhcp.estado = estado_dhcp::ASIGNADA;
            i.dhcp.intentos = 0;
            i.dhcp.t1 = if infinito { 0 } else { ahora + t1 * SEGUNDO };
            i.dhcp.t2 = if infinito { 0 } else { ahora + t2 * SEGUNDO };
            i.dhcp.proximo = i.dhcp.t1;
        }
        if nueva {
            self.poner_direccion(idx, config, configuracion::DHCP);
        } else {
            // Una renovación: solo cambian el arrendamiento y los datos.
            self.interfaces[idx].config = Some(config);
            self.interfaces[idx].configuracion = configuracion::DHCP;
        }
    }

    /// Lo que le toca al cliente DHCP cuando vence su temporizador.
    fn dhcp_tareas(&mut self, idx: usize, ahora: i64) {
        let (estado, intentos, t2, hasta) = {
            let i = &self.interfaces[idx];
            (i.dhcp.estado, i.dhcp.intentos, i.dhcp.t2, i.config.as_ref().map_or(0, |c| c.hasta))
        };
        match estado {
            estado_dhcp::BUSCANDO => {
                self.interfaces[idx].dhcp.intentos = intentos + 1;
                self.interfaces[idx].dhcp.proximo = ahora + ((4i64 << intentos.min(4)).min(64)) * SEGUNDO;
                self.dhcp_enviar(idx, dhcp::tipo::DISCOVER);
            }
            estado_dhcp::PIDIENDO => {
                if intentos >= 4 {
                    self.interfaces[idx].anotar(String::from("DHCP: el servidor no confirmó la oferta; se vuelve a buscar"));
                    self.dhcp_iniciar(idx);
                } else {
                    self.interfaces[idx].dhcp.intentos = intentos + 1;
                    self.interfaces[idx].dhcp.proximo = ahora + 4 * SEGUNDO;
                    self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
                }
            }
            estado_dhcp::ASIGNADA => {
                // T1: renovar con quien dio la dirección.
                let xid = self.numero_azar() as u32;
                let i = &mut self.interfaces[idx];
                i.dhcp.estado = estado_dhcp::RENOVANDO;
                i.dhcp.xid = xid;
                i.dhcp.inicio = ahora;
                i.dhcp.proximo = (ahora + REINTENTO_RENOVACION).min(t2.max(ahora + SEGUNDO));
                i.anotar(String::from("DHCP: T1, se renueva con el servidor"));
                self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
            }
            estado_dhcp::RENOVANDO => {
                if t2 != 0 && ahora >= t2 {
                    let xid = self.numero_azar() as u32;
                    let i = &mut self.interfaces[idx];
                    i.dhcp.estado = estado_dhcp::REENLAZANDO;
                    i.dhcp.xid = xid;
                    i.dhcp.inicio = ahora;
                    i.dhcp.proximo = if hasta > 0 { (ahora + REINTENTO_RENOVACION).min(hasta) } else { ahora + REINTENTO_RENOVACION };
                    i.anotar(String::from("DHCP: T2, se pide a cualquier servidor"));
                    self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
                } else {
                    self.interfaces[idx].dhcp.proximo = (ahora + REINTENTO_RENOVACION).min(t2.max(ahora + SEGUNDO));
                    self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
                }
            }
            estado_dhcp::REENLAZANDO => {
                if hasta > 0 && ahora >= hasta {
                    self.interfaces[idx].anotar(String::from("DHCP: el arrendamiento venció; se pierde la dirección"));
                    self.descartar_direccion(idx);
                    self.interfaces[idx].configuracion = configuracion::NINGUNA;
                    self.dhcp_iniciar(idx);
                } else {
                    self.interfaces[idx].dhcp.proximo = if hasta > 0 { (ahora + REINTENTO_RENOVACION).min(hasta) } else { ahora + REINTENTO_RENOVACION };
                    self.dhcp_enviar(idx, dhcp::tipo::REQUEST);
                }
            }
            _ => self.interfaces[idx].dhcp.proximo = 0,
        }
    }

    // --- Tiempo ---------------------------------------------------------------------------------------

    /// El instante más próximo en que hay algo que hacer.
    pub fn proximo_plazo(&self) -> i64 {
        let mut m = i64::MAX;
        for i in &self.interfaces {
            if i.dhcp.proximo != 0 {
                m = m.min(i.dhcp.proximo);
            }
            for e in &i.espera_arp {
                m = m.min(e.proximo);
            }
            if i.reintentar {
                m = m.min(i.proximo_reintento);
            }
        }
        for p in &self.pings {
            m = m.min(p.limite);
        }
        if self.interfaces.iter().any(|i| matches!(i.medio, Medio::Integrada(_))) {
            m = m.min(self.proximo_sondeo);
        }
        if m == i64::MAX { PLAZO_INFINITO } else { m }
    }

    /// Todo lo que ya venció: ARP, DHCP, pings, el sondeo del enlace y el
    /// reintento de las Ethernet integradas que faltan.
    pub fn tareas_de_tiempo(&mut self) {
        let ahora = monotonico();
        for idx in 0..self.interfaces.len() {
            self.tareas_arp(idx, ahora);
            let p = self.interfaces[idx].dhcp.proximo;
            if p != 0 && ahora >= p {
                self.dhcp_tareas(idx, ahora);
            }
            let i = &self.interfaces[idx];
            if i.reintentar && ahora >= i.proximo_reintento {
                self.reintentar_integrada(idx, ahora);
            }
        }
        let vencidos: Vec<u32> = self.pings.iter().filter(|p| p.limite <= ahora).map(|p| p.id).collect();
        for id in vencidos {
            self.terminar_ping(id, Err(motivo::SIN_RESPUESTA));
        }
        if ahora >= self.proximo_sondeo {
            self.proximo_sondeo = ahora + PERIODO_SONDEO;
            for idx in 0..self.interfaces.len() {
                let cambio = match &mut self.interfaces[idx].medio {
                    Medio::Integrada(r) => r.revisar_enlace(),
                    _ => continue,
                };
                if let Some(e) = cambio {
                    self.cambio_enlace(idx, e);
                }
                self.revisar_ausencia(idx);
            }
        }
    }

    fn reintentar_integrada(&mut self, idx: usize, ahora: i64) {
        let i = &mut self.interfaces[idx];
        i.intentos += 1;
        if i.intentos > 30 {
            i.reintentar = false;
            i.anotar(String::from("se dejó de intentar tomar el aparato (30 intentos)"));
            return;
        }
        i.proximo_reintento = ahora + 2 * SEGUNDO;
        self.tomar_integrada(idx);
    }
}
