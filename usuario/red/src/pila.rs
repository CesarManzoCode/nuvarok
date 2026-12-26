//! La pila IPv4 del servicio: tramas Ethernet, ARP, IPv4 (con fragmentos), ICMP
//! (eco y destino inalcanzable), UDP, TCP (en `tcp_servicio.rs`), el cliente
//! DHCP, la tabla de rutas y los temporizadores. Son funciones de `Servicio`
//! (definido en `servicio.rs`).
//!
//! # Lo que hace
//! - **Recibir**: acepta tramas para la MAC propia y de grupo; ARP (responde
//!   las solicitudes de su dirección, aprende de lo que esperaba); IPv4 con su
//!   suma bien, para su dirección o por difusión, **reensamblando fragmentos**
//!   (`fragmentos.rs`: límites por origen y en total, plazo de 30 s, el
//!   solapamiento que cambia el contenido invalida el datagrama); ICMP eco
//!   (responde las solicitudes, entrega las respuestas al ping que las
//!   espera) y destino inalcanzable (se lo dice al ping, al socket UDP o a la
//!   conexión TCP, y con «fragmentación necesaria» aprende el MTU del camino,
//!   RFC 1191); UDP al socket que tenga el puerto, y al cliente DHCP en el
//!   puerto 68; TCP a su conexión. Descarta los paquetes con ruta de origen
//!   y los de 127/8 que llegan por una interfaz que no es el bucle.
//! - **Enviar**: elige la ruta (más específica primero, después menor
//!   métrica), resuelve el salto por ARP (hasta 3 solicitudes, una por
//!   segundo; los paquetes esperan en una cola de 48), arma IPv4 con TTL 64 y
//!   entrega la trama al medio. UDP y los demás **se fragmentan** al MTU del
//!   camino si no caben; TCP va con «no fragmentar» y ajusta su segmento.
//! - **Bucle local**: todo paquete cuyo destino es 127/8 o una dirección
//!   propia no sale por ningún aparato: espera en la cola `bucle` y el bucle
//!   principal lo procesa como si hubiera llegado por la interfaz `lo`. La
//!   dirección de origen de ese tráfico es la de destino.
//! - **Rutas**: salen de las interfaces con enlace y dirección: una ruta
//!   conectada por red y, si hay puerta de enlace, la ruta por defecto. Si
//!   cae el enlace o se pierde la dirección, sus rutas desaparecen.
//! - **DHCP**: DISCOVER → OFFER → REQUEST → ACK, con reenvíos (4, 8, 16, 32 y
//!   64 s), renovación a T1 (unicast), reenlace a T2 (difusión) y vuelta a
//!   empezar si el arrendamiento vence o llega un NAK. La dirección, la
//!   máscara, la puerta de enlace y los servidores DNS salen de las
//!   opciones; la lista de búsqueda de dominios sale de la opción 119 (RFC 3397,
//!   con la concatenación de RFC 3396) o, si no viene, de la 15; sin T1 y T2
//!   se usan la mitad y 7/8 del arrendamiento.
//!
//! # Lo que no hace
//! No manda «tiempo excedido» cuando vence el reensamblado de IPv4, reenvía
//! paquetes solo si se enciende (`reenvio.rs`) y no detecta direcciones IPv4 repetidas antes de
//! usar la que dio DHCP (IPv6 sí: DAD, en `nd6`).
//!
//! # ICMP «puerto inalcanzable»
//! Un datagrama UDP a un puerto sin socket se contesta con «puerto inalcanzable»
//! (con límite de frecuencia y nunca a difusión, grupos ni orígenes imposibles); quien
//! lo recibe se lo entrega como `PUERTO_INALCANZABLE` al socket que envió ese datagrama
//! (solo si el destino y el puerto citados están entre los últimos que ese socket
//! envió: un ICMP inventado no le llega). IPv6 hace lo mismo en `pila6`.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::bytes_de;
use biblioteca as nv;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::monotonico;

use red::ofrecida::FalloAnillo;
use red::protocolo::{
    CabeceraTrama, EntradaDns, EntradaRuta, MAX_CARGA_UDP_FRAGMENTADA, configuracion, estado_dhcp, evento, motivo, tipo_interfaz,
    tipo_trama,
};
use controlador::familias::red::{Envio, ErrorTx, EstadoEnlace};
use red::trama::{
    Arp, DirIp, IP_DIFUSION, Ip4, Ipv4, MAC_DIFUSION, Mac, MensajeDhcp, Udp, codigo_inalcanzable, construir_arp, construir_dhcp,
    construir_ethernet, construir_icmp, construir_ipv4, construir_ipv4_fragmento, construir_udp, dhcp, es_de_grupo, leer_arp,
    leer_dhcp, leer_ethernet, leer_icmp, leer_ipv4, leer_udp, operacion_arp, suma_palabras, poner_tos_ipv4, protocolo_ip, tipo_ethernet, tipo_icmp,
};

use crate::fragmentos::{Clave as ClaveFragmento, Resultado};

use crate::pila6::PaqueteIp;
use crate::servicio::{
    ConfigIp, Dhcp, EntradaArp, EntradaMtu, EsperaArp, Medio, Origen, SEGUNDO, Servicio, difusion_dirigida, en_la_red,
    PERIODO_SONDEO,
};

const VIGENCIA_ARP: i64 = 300 * SEGUNDO;
const SOLICITUDES_ARP: u8 = 3;
/// Paquetes que esperan a ARP por salto: caben los fragmentos de un datagrama
/// grande y una ráfaga de TCP.
const PAQUETES_POR_SALTO: usize = 48;
const SALTOS_EN_ESPERA: usize = 8;
const ENTRADAS_ARP: usize = 64;
/// Paquetes y bytes que pueden esperar en la cola del bucle local.
const MAX_BUCLE_PAQUETES: usize = 8192;
const PROTOCOLO_IGMP: u8 = 2;
const MAX_BUCLE_BYTES: usize = 32 * 1024 * 1024;
/// Paquetes del bucle que se procesan por vuelta del bucle principal.
const BUCLE_POR_VUELTA: usize = 256;
/// Cuánto vale lo aprendido del MTU de un camino, y cuántos caminos se recuerdan.
const VIGENCIA_MTU: i64 = 600 * SEGUNDO;
const MAX_CAMINOS: usize = 64;
/// El MTU más chico que se acepta de un camino (RFC 791: 576 siempre pasa).
pub const MTU_MINIMO: u16 = 576;
/// Los MTU típicos de RFC 1191, para routers viejos que no dicen el del siguiente salto.
const MESETAS_MTU: [u16; 11] = [65535, 32000, 17914, 8166, 4352, 2002, 1492, 1006, 508, 296, 68];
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
            let metrica = i.metrica();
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
        // Lo que va a una dirección propia no sale: vuelve por el bucle.
        if self.es_local(&destino) {
            if let Some(idx) = self.idx_bucle() {
                return Ok((idx, destino));
            }
        }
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

    /// Por dónde sale la difusión limitada (255.255.255.255), que no tiene ruta:
    /// por la interfaz forzada, si se dijo; si no, por la de la mejor ruta por
    /// defecto y, a falta de una, por la primera con medio, enlace y dirección (o
    /// solo con enlace). El bucle local no es un medio: lo que se difunde por él no
    /// llega a nadie, así que nunca se elige solo (E-125).
    fn interfaz_difusion(&self, forzada: u32) -> Result<usize, u32> {
        if forzada != 0 {
            return self
                .interfaces
                .iter()
                .position(|i| i.id == forzada && i.enlace.arriba)
                .ok_or_else(|| self.motivo_sin_ruta(forzada));
        }
        let con_medio = |i: &crate::servicio::Interfaz| i.enlace.arriba && !matches!(i.medio, Medio::Bucle);
        let por_defecto = self.calcular_rutas().into_iter().find(|r| r.destino == [0; 4] && r.mascara == [0; 4]).and_then(|r| self.indice_de(r.interfaz));
        por_defecto
            .filter(|&k| con_medio(&self.interfaces[k]))
            .or_else(|| self.interfaces.iter().position(|i| con_medio(i) && i.config.is_some()))
            .or_else(|| self.interfaces.iter().position(con_medio))
            .ok_or_else(|| self.motivo_sin_ruta(0))
    }

    /// `true` si `ip` es de esta máquina: 127/8 o la dirección de una interfaz.
    pub fn es_local(&self, ip: &Ip4) -> bool {
        ip[0] == 127 || (*ip != [0; 4] && self.interfaces.iter().any(|i| i.config.as_ref().is_some_and(|c| c.direccion == *ip)))
    }

    /// La interfaz del bucle local.
    pub fn idx_bucle(&self) -> Option<usize> {
        self.interfaces.iter().position(|i| matches!(i.medio, Medio::Bucle))
    }

    /// El MTU para mandar a `destino` por la interfaz `idx`: el de la interfaz
    /// o el que se aprendió del camino si es menor.
    pub fn mtu_efectiva(&mut self, idx: usize, destino: &Ip4) -> usize {
        let base = self.interfaces[idx].mtu;
        let ahora = monotonico();
        self.mtu_caminos.retain(|e| e.expira > ahora);
        let aprendido = self.mtu_caminos.iter().find(|e| e.destino == *destino).map(|e| e.mtu);
        usize::from(aprendido.map_or(base, |m| m.min(base)))
    }

    /// Recuerda el MTU de un camino tal como lo dejó el sondeo de TCP (puede
    /// subir o bajar respecto de lo que se sabía), por la misma vigencia.
    pub fn recordar_mtu(&mut self, destino: Ip4, mtu: u16) {
        let mtu = mtu.max(MTU_MINIMO);
        let ahora = monotonico();
        self.mtu_caminos.retain(|e| e.expira > ahora);
        match self.mtu_caminos.iter_mut().find(|e| e.destino == destino) {
            Some(e) => {
                e.mtu = mtu;
                e.expira = ahora + VIGENCIA_MTU;
            }
            None => {
                if self.mtu_caminos.len() >= MAX_CAMINOS {
                    self.mtu_caminos.remove(0);
                }
                self.mtu_caminos.push(EntradaMtu { destino, mtu, expira: ahora + VIGENCIA_MTU });
            }
        }
    }

    /// Apunta el MTU de un camino (si es menor que el que se sabía).
    pub fn aprender_mtu(&mut self, destino: Ip4, mtu: u16) {
        let mtu = mtu.max(MTU_MINIMO);
        let ahora = monotonico();
        self.mtu_caminos.retain(|e| e.expira > ahora);
        match self.mtu_caminos.iter_mut().find(|e| e.destino == destino) {
            Some(e) => {
                if mtu < e.mtu {
                    e.mtu = mtu;
                }
                e.expira = ahora + VIGENCIA_MTU;
            }
            None => {
                if self.mtu_caminos.len() >= MAX_CAMINOS {
                    self.mtu_caminos.remove(0);
                }
                self.mtu_caminos.push(EntradaMtu { destino, mtu, expira: ahora + VIGENCIA_MTU });
            }
        }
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
            // IPv6 también pierde lo que aprendió de la red (anuncios, vecinos, DHCPv6).
            self.interfaces[idx].v6.liberaciones.clear();
            self.v6_enlace_abajo(idx);
        } else if !antes.arriba {
            if self.interfaces[idx].configuracion == configuracion::FIJA {
                self.arp_anunciar(idx);
            } else {
                self.dhcp_iniciar(idx);
            }
            // Y se rehace la configuración de IPv6: DAD, anuncios de router y DHCPv6.
            self.v6_enlace_arriba(idx);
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
            Medio::Integrada(r) => r.enviar(&Envio::simple(&trama)).map_err(|e| if e == ErrorTx::ColaLlena { motivo::COLA_LLENA } else { motivo::FALLO_DE_ENVIO }),
            Medio::Externa(canal) => {
                let cab = CabeceraTrama { tipo: tipo_trama::TRAMA, ..CabeceraTrama::default() };
                let mut bytes = Vec::with_capacity(size_of::<CabeceraTrama>() + trama.len());
                bytes.extend_from_slice(bytes_de(&cab));
                bytes.extend_from_slice(&trama);
                canal.escribir(&bytes).map_err(|e| if e == nv::Error::ParCerrado { motivo::FALLO_DE_ENVIO } else { motivo::COLA_LLENA })
            }
            Medio::Ofrecida(e) => e.poner(&trama).map_err(|f| if f == FalloAnillo::Lleno { motivo::COLA_LLENA } else { motivo::FALLO_DE_ENVIO }),
            Medio::Ausente => Err(motivo::SIN_ENLACE),
            Medio::Bucle => Err(motivo::FALLO_DE_ENVIO),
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

    /// El identificador de IP: una secuencia con paso aleatorio chico y
    /// comienzo aleatorio, para que no deje adivinar cuántos paquetes se han
    /// mandado ni se repita pronto entre fragmentos de un mismo destino.
    pub fn siguiente_id_ip(&mut self) -> u16 {
        let paso = 1 + (self.tcp.azar.u32() & 3) as u16;
        self.id_ip = self.id_ip.wrapping_add(paso);
        self.id_ip
    }

    /// Arma y envía un datagrama IPv4 (`carga` ya lleva la cabecera de su
    /// protocolo). Si no cabe en el MTU del camino y no lleva «no fragmentar»,
    /// lo parte en fragmentos de múltiplos de 8 bytes.
    pub fn enviar_paquete(
        &mut self,
        idx: usize,
        salto: Ip4,
        difusion: bool,
        origen_ip: Ip4,
        destino_ip: Ip4,
        protocolo: u8,
        carga: &[u8],
        no_fragmentar: bool,
        origen: Origen,
    ) -> Result<(), u32> {
        self.enviar_paquete_tos(idx, salto, difusion, origen_ip, destino_ip, protocolo, carga, no_fragmentar, 0, origen)
    }

    /// Como `enviar_paquete`, con el byte de tipo de servicio (en él van los dos
    /// bits ECN: TCP pone ECT(0) en los datos nuevos). Solo se aplica a lo que
    /// sale en un solo paquete: lo fragmentado no lleva ECN.
    pub fn enviar_paquete_tos(
        &mut self,
        idx: usize,
        salto: Ip4,
        difusion: bool,
        origen_ip: Ip4,
        destino_ip: Ip4,
        protocolo: u8,
        carga: &[u8],
        no_fragmentar: bool,
        tos: u8,
        origen: Origen,
    ) -> Result<(), u32> {
        // Lo que lleva «no fragmentar» es de TCP, que ya mide sus segmentos por el
        // MTU del camino y manda a propósito sondas más grandes que el aprendido
        // (RFC 4821): a eso solo lo limita la interfaz (E-136).
        let mtu = if no_fragmentar { usize::from(self.interfaces[idx].mtu) } else { self.mtu_efectiva(idx, &destino_ip) };
        let vida = if self.limite_salida != 0 { self.limite_salida } else { 64 };
        if 20 + carga.len() <= mtu {
            let id = self.siguiente_id_ip();
            let mut paquete = construir_ipv4_fragmento(&origen_ip, &destino_ip, protocolo, vida, id, no_fragmentar, false, 0, carga);
            if tos != 0 {
                poner_tos_ipv4(&mut paquete, tos);
            }
            return self.enviar_ip(idx, salto, difusion, paquete, origen);
        }
        if no_fragmentar || carga.len() > 65515 {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        let por_fragmento = (mtu.saturating_sub(20) / 8) * 8;
        if por_fragmento == 0 {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        let id = self.siguiente_id_ip();
        let mut desde = 0;
        while desde < carga.len() {
            let hasta = (desde + por_fragmento).min(carga.len());
            let paquete = construir_ipv4_fragmento(
                &origen_ip,
                &destino_ip,
                protocolo,
                vida,
                id,
                false,
                hasta < carga.len(),
                (desde / 8) as u16,
                &carga[desde..hasta],
            );
            self.enviar_ip(idx, salto, difusion, paquete, origen)?;
            desde = hasta;
        }
        Ok(())
    }

    /// Procesa los paquetes que esperan en el bucle local, como si llegaran
    /// por `lo` (con un tope por vuelta para no dejar sin atender lo demás).
    pub fn procesar_bucle(&mut self) {
        let Some(idx) = self.idx_bucle() else { return };
        for _ in 0..BUCLE_POR_VUELTA {
            let Some(paquete) = self.bucle.pop_front() else { break };
            self.bucle_bytes = self.bucle_bytes.saturating_sub(paquete.len());
            {
                let i = &mut self.interfaces[idx];
                i.est.rx_tramas += 1;
                i.est.rx_bytes += paquete.len() as u64;
            }
            match paquete.first().map(|b| b >> 4) {
                Some(6) => self.ipv6_recibido(idx, [0; 6], &paquete),
                _ => self.ipv4_recibido(idx, [0; 6], &paquete),
            }
        }
    }

    /// Pone un paquete (IPv4 o IPv6) en la cola del bucle local.
    pub fn encolar_bucle(&mut self, idx: usize, paquete: Vec<u8>) -> Result<(), u32> {
        if self.bucle.len() >= MAX_BUCLE_PAQUETES || self.bucle_bytes + paquete.len() > MAX_BUCLE_BYTES {
            self.interfaces[idx].est.errores_tx += 1;
            return Err(motivo::COLA_LLENA);
        }
        let largo = paquete.len();
        let i = &mut self.interfaces[idx];
        i.est.tx_tramas += 1;
        i.est.tx_bytes += largo as u64;
        self.bucle_bytes += largo;
        self.bucle.push_back(paquete);
        Ok(())
    }

    /// Envía un paquete IPv4 ya armado: a la difusión de Ethernet, o al salto
    /// resolviéndolo por ARP (si no está, el paquete espera la respuesta).
    pub fn enviar_ip(&mut self, idx: usize, salto: Ip4, difusion: bool, paquete: Vec<u8>, origen: Origen) -> Result<(), u32> {
        let mac = self.interfaces[idx].mac;
        if paquete.len() > usize::from(self.interfaces[idx].mtu) {
            return Err(motivo::DATAGRAMA_GRANDE);
        }
        if matches!(self.interfaces[idx].medio, Medio::Bucle) {
            return self.encolar_bucle(idx, paquete);
        }
        if difusion {
            return self.enviar_trama(idx, construir_ethernet(&MAC_DIFUSION, &mac, tipo_ethernet::IPV4, &paquete));
        }
        // Un grupo tiene su dirección Ethernet, sin ARP (RFC 1112).
        if salto[0] & 0xf0 == 0xe0 {
            let grupo = [0x01, 0x00, 0x5e, salto[1] & 0x7f, salto[2], salto[3]];
            return self.enviar_trama(idx, construir_ethernet(&grupo, &mac, tipo_ethernet::IPV4, &paquete));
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
            // Lo que uno mismo mandó a un grupo y la red devolvió no cuenta.
            tipo_ethernet::IPV6 if e.origen == self.interfaces[idx].mac => self.interfaces[idx].est.descartadas += 1,
            tipo_ethernet::IPV6 => self.ipv6_recibido(idx, e.origen, e.carga),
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

    /// Le dice a quien esperaba un paquete que no salió (`paquete` es el IPv4 o IPv6 armado).
    pub fn fallar_origen(&mut self, origen: Origen, m: u32, paquete: &[u8]) {
        match origen {
            Origen::Ninguno => {}
            Origen::Ping(id) => self.terminar_ping_ip(id, Err(m), None),
            Origen::Tcp(id) => self.tcp_fallo_de_envio(id, m),
            Origen::Udp(id) => {
                let (destino, puerto) = if paquete.len() >= 44 && paquete[0] >> 4 == 6 {
                    let mut d = [0u8; 16];
                    d.copy_from_slice(&paquete[24..40]);
                    (DirIp::V6(d), u16::from_be_bytes([paquete[42], paquete[43]]))
                } else if paquete.len() >= 24 {
                    (DirIp::V4([paquete[16], paquete[17], paquete[18], paquete[19]]), u16::from_be_bytes([paquete[22], paquete[23]]))
                } else {
                    (DirIp::V4([0; 4]), 0)
                };
                self.error_socket(id, m, destino, puerto);
            }
        }
    }

    // --- IPv4 -----------------------------------------------------------------------------------------

    pub fn ipv4_recibido(&mut self, idx: usize, mac_origen: Mac, carga: &[u8]) {
        let ip = match leer_ipv4(carga) {
            Ok(p) => p,
            Err(_) => {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        };
        let es_bucle = matches!(self.interfaces[idx].medio, Medio::Bucle);
        // 127/8 solo existe dentro de la máquina: lo que llega de afuera con
        // esas direcciones es falso (RFC 1122 3.2.1.3), y por el bucle solo
        // circula lo que va a una dirección propia.
        if es_bucle {
            if !self.es_local(&ip.destino) {
                self.interfaces[idx].est.descartadas += 1;
                return;
            }
        } else if ip.origen[0] == 127 || ip.destino[0] == 127 {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        // Sin dirección solo importa DHCP: se acepta todo y UDP filtra. Con el reenvío encendido, lo que va
        // a una dirección de otra interfaz también es propio.
        let mio = if es_bucle {
            true
        } else {
            match &self.interfaces[idx].config {
                Some(c) => {
                    ip.destino == c.direccion
                        || ip.destino == IP_DIFUSION
                        || ip.destino == difusion_dirigida(&c.direccion, &c.mascara)
                        || (ip.destino[0] & 0xf0 == 0xe0
                            && (ip.destino == [224, 0, 0, 1] || self.grupo_unido(DirIp::V4(ip.destino), self.interfaces[idx].id)))
                        || (self.reenvio4 && self.es_local(&ip.destino))
                }
                None => true,
            }
        };
        if !mio {
            if self.reenvio4 {
                self.reenviar4(idx, carga, &ip);
            } else {
                self.interfaces[idx].est.descartadas += 1;
            }
            return;
        }
        if !ip.fragmentado {
            self.despachar_ip(idx, mac_origen, &ip);
            return;
        }
        // Un fragmento: solo se reensambla lo que va a una dirección propia.
        if !self.es_local(&ip.destino) {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        let clave = ClaveFragmento::v4(ip.origen, ip.destino, ip.protocolo, ip.identificacion);
        let ahora = monotonico();
        match self.reensamblador.agregar(ahora, clave, ip.desplazamiento, ip.mas_fragmentos, ip.carga) {
            Resultado::Incompleto => {}
            Resultado::Descartado(_) => self.interfaces[idx].est.descartadas += 1,
            Resultado::Completo(datos) => {
                let entero = Ipv4 { fragmentado: false, mas_fragmentos: false, desplazamiento: 0, carga: &datos, ..ip };
                self.despachar_ip(idx, mac_origen, &entero);
            }
        }
    }

    /// Entrega un paquete IPv4 completo al protocolo que lleva.
    fn despachar_ip(&mut self, idx: usize, mac_origen: Mac, ip: &Ipv4<'_>) {
        match ip.protocolo {
            protocolo_ip::ICMP => self.icmp_recibido(idx, mac_origen, ip),
            protocolo_ip::UDP => self.udp_recibido(idx, ip),
            protocolo_ip::TCP => {
                let paquete = PaqueteIp { origen: DirIp::V4(ip.origen), destino: DirIp::V4(ip.destino), ecn: ip.tos & 3, carga: ip.carga };
                self.tcp_recibido_ip(idx, &paquete)
            }
            PROTOCOLO_IGMP => self.igmp_recibido(idx, ip),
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
        let es_bucle = matches!(self.interfaces[idx].medio, Medio::Bucle);
        match m.tipo {
            tipo_icmp::SOLICITUD_ECO => {
                // Solo se contesta lo que va a esta dirección, nunca a la difusión.
                if ip.destino != mi_ip && !es_bucle {
                    return;
                }
                let respuesta = construir_icmp(tipo_icmp::RESPUESTA_ECO, 0, m.resto, m.carga);
                // Un eco que llegó fragmentado y no cabe de vuelta en el MTU se contesta
                // fragmentado, por la ruta hacia quien preguntó (E-129).
                if 20 + respuesta.len() > self.mtu_efectiva(idx, &ip.origen) {
                    if let Ok((k, salto)) = self.ruta_para(ip.origen, self.interfaces[idx].id) {
                        let _ = self.enviar_paquete(k, salto, false, ip.destino, ip.origen, protocolo_ip::ICMP, &respuesta, false, Origen::Ninguno);
                    }
                    return;
                }
                let id = self.siguiente_id_ip();
                let paquete = construir_ipv4(&ip.destino, &ip.origen, protocolo_ip::ICMP, 64, id, &respuesta);
                if es_bucle {
                    let _ = self.enviar_ip(idx, ip.origen, false, paquete, Origen::Ninguno);
                } else {
                    let trama = construir_ethernet(&mac_origen, &self.interfaces[idx].mac, tipo_ethernet::IPV4, &paquete);
                    let _ = self.enviar_trama(idx, trama);
                }
            }
            tipo_icmp::RESPUESTA_ECO => {
                let ident = u16::from_be_bytes([m.resto[0], m.resto[1]]);
                let secuencia = u16::from_be_bytes([m.resto[2], m.resto[3]]);
                let ahora = monotonico();
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == DirIp::V4(ip.origen) && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| (p.id, p.enviado));
                if let Some((id, enviado)) = hallado {
                    let rtt = (ahora - enviado).max(0) as u64;
                    self.terminar_ping_ip(id, Ok((rtt, ip.ttl, m.carga.len() as u16)), Some(DirIp::V4(ip.origen)));
                }
            }
            // Por el bucle también llega: es el «puerto inalcanzable» de la propia pila.
            tipo_icmp::DESTINO_INALCANZABLE => self.inalcanzable(m.codigo, m.resto, m.carga),
            _ => {}
        }
    }

    /// Un router dijo que no alcanza lo que se le mandó: `original` trae el
    /// encabezado IPv4 y los primeros 8 bytes del paquete original; con el
    /// código «fragmentación necesaria» (4), `resto` trae el MTU del siguiente
    /// salto (RFC 1191).
    fn inalcanzable(&mut self, codigo: u8, resto: [u8; 4], original: &[u8]) {
        if original.len() < 28 || original[0] >> 4 != 4 {
            return;
        }
        let ihl = usize::from(original[0] & 0x0f) * 4;
        if ihl < 20 || original.len() < ihl + 8 {
            return;
        }
        let origen = [original[12], original[13], original[14], original[15]];
        let destino = [original[16], original[17], original[18], original[19]];
        // Solo se atiende lo que dice de algo que mandó esta máquina.
        if !self.es_local(&origen) {
            return;
        }
        if codigo == codigo_inalcanzable::FRAGMENTACION {
            let total = u16::from_be_bytes([original[2], original[3]]);
            let mut siguiente = u16::from_be_bytes([resto[2], resto[3]]);
            if siguiente == 0 {
                // Un router viejo no dice el MTU: se baja a la meseta que sigue.
                siguiente = MESETAS_MTU.iter().copied().find(|m| *m < total).unwrap_or(MTU_MINIMO);
            }
            if siguiente < MTU_MINIMO {
                siguiente = MTU_MINIMO;
            }
            if original[9] == protocolo_ip::TCP {
                self.tcp_mtu_menor(original, ihl, siguiente);
            } else {
                self.aprender_mtu(destino, siguiente);
            }
            return;
        }
        match original[9] {
            protocolo_ip::ICMP => {
                let ident = u16::from_be_bytes([original[ihl + 4], original[ihl + 5]]);
                let secuencia = u16::from_be_bytes([original[ihl + 6], original[ihl + 7]]);
                let hallado = self
                    .pings
                    .iter()
                    .find(|p| p.destino == DirIp::V4(destino) && p.identificador == ident && p.secuencia == secuencia)
                    .map(|p| p.id);
                if let Some(id) = hallado {
                    self.terminar_ping_ip(id, Err(motivo::INALCANZABLE), None);
                }
            }
            protocolo_ip::UDP => {
                let origen = u16::from_be_bytes([original[ihl], original[ihl + 1]]);
                let puerto_destino = u16::from_be_bytes([original[ihl + 2], original[ihl + 3]]);
                // «Puerto inalcanzable» (3) se distingue de lo demás; solo se le cree si cita
                // algo que el socket envió hace poco.
                let m = if codigo == codigo_inalcanzable::PUERTO { motivo::PUERTO_INALCANZABLE } else { motivo::INALCANZABLE };
                self.udp_error_icmp(origen, DirIp::V4(destino), puerto_destino, m);
            }
            protocolo_ip::TCP => self.tcp_inalcanzable(original, ihl, codigo),
            _ => {}
        }
    }

    /// Arma y envía una solicitud de eco.
    pub fn enviar_eco(&mut self, pid: u32, destino: Ip4, identificador: u16, secuencia: u16, largo: u16) -> Result<(), u32> {
        let (idx, salto) = self.ruta_para(destino, 0)?;
        let propia = self.interfaces[idx].config.as_ref().map(|c| c.direccion).ok_or(motivo::SIN_DIRECCION)?;
        let origen = if self.es_local(&destino) { destino } else { propia };
        let carga: Vec<u8> = (0..largo).map(|k| k as u8).collect();
        let mut resto = [0u8; 4];
        resto[0..2].copy_from_slice(&identificador.to_be_bytes());
        resto[2..4].copy_from_slice(&secuencia.to_be_bytes());
        let icmp = construir_icmp(tipo_icmp::SOLICITUD_ECO, 0, resto, &carga);
        // Lo que no cabe en el MTU del camino sale en fragmentos, como UDP (E-129).
        self.enviar_paquete(idx, salto, false, origen, destino, protocolo_ip::ICMP, &icmp, false, Origen::Ping(pid))
    }

    // --- IGMPv2 (RFC 2236) ----------------------------------------------------------------------------

    /// Informa que se entra a `grupo` (o que se sale).
    pub fn enviar_igmp(&mut self, idx: usize, grupo: Ip4, entra: bool) {
        if matches!(self.interfaces[idx].medio, Medio::Bucle) || !self.interfaces[idx].enlace.arriba {
            return;
        }
        let Some(origen) = self.interfaces[idx].config.as_ref().map(|c| c.direccion) else { return };
        let (tipo, destino) = if entra { (0x16, grupo) } else { (0x17, [224, 0, 0, 2]) };
        let mut m = [tipo, 0, 0, 0, grupo[0], grupo[1], grupo[2], grupo[3]];
        let mut suma = suma_palabras(&m, 0);
        while suma > 0xffff {
            suma = (suma & 0xffff) + (suma >> 16);
        }
        m[2..4].copy_from_slice(&(!(suma as u16)).to_be_bytes());
        let id = self.siguiente_id_ip();
        let paquete = construir_ipv4(&origen, &destino, PROTOCOLO_IGMP, 1, id, &m);
        let _ = self.enviar_ip(idx, destino, false, paquete, Origen::Ninguno);
    }

    /// Una consulta se contesta con un informe por grupo al que se entró.
    fn igmp_recibido(&mut self, idx: usize, ip: &Ipv4<'_>) {
        let Some(&[0x11, _, _, _, a, b, c, d]) = ip.carga.get(..8) else { return };
        let pedido = [a, b, c, d];
        let id = self.interfaces[idx].id;
        let mut grupos: Vec<Ip4> = Vec::new();
        for (g, interfaz) in self.sockets.iter().flat_map(|s| s.grupos.iter()) {
            if let DirIp::V4(g) = g
                && *interfaz == id
                && (pedido == [0; 4] || pedido == *g)
                && !grupos.contains(g)
            {
                grupos.push(*g);
            }
        }
        for g in grupos {
            self.enviar_igmp(idx, g, true);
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
        if !self.entregar_udp_ip(idx, DirIp::V4(ip.origen), 0, DirIp::V4(ip.destino), ip.ttl, &u) {
            self.interfaces[idx].est.sin_socket += 1;
            self.puerto_inalcanzable4(idx, ip);
        }
    }

    /// Le dice a quien mandó un datagrama UDP a un puerto sin socket que nadie escucha
    /// (ICMP «puerto inalcanzable»): solo si iba a una dirección propia de uno a uno, y sin
    /// pasar de un tope de frecuencia.
    fn puerto_inalcanzable4(&mut self, idx: usize, ip: &Ipv4<'_>) {
        let propia = self.interfaces[idx].config.as_ref().is_some_and(|c| c.direccion == ip.destino) || self.es_local(&ip.destino);
        // Un origen 127/8 solo vale si el paquete vino por el bucle (por otra interfaz sería falso).
        let es_bucle = matches!(self.interfaces[idx].medio, Medio::Bucle);
        let origen_valido = ip.origen != [0; 4] && ip.origen != IP_DIFUSION && ip.origen[0] < 224 && (ip.origen[0] != 127 || es_bucle);
        if !propia || !origen_valido || ip.desplazamiento != 0 {
            return;
        }
        let ahora = monotonico();
        if !self.limite_icmp4.tomar(ahora) {
            return;
        }
        // Va la cabecera del datagrama y los primeros 8 bytes de lo que llevaba.
        let citado = construir_ipv4(&ip.origen, &ip.destino, ip.protocolo, ip.ttl, ip.identificacion, &ip.carga[..ip.carga.len().min(8)]);
        let mensaje = construir_icmp(tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::PUERTO, [0; 4], &citado);
        let Ok((idx_ruta, salto)) = self.ruta_para(ip.origen, 0) else { return };
        let id = self.siguiente_id_ip();
        let paquete = construir_ipv4(&ip.destino, &ip.origen, protocolo_ip::ICMP, 64, id, &mensaje);
        let _ = self.enviar_ip(idx_ruta, salto, false, paquete, Origen::Ninguno);
    }

    /// Envía un datagrama desde un socket. `forzada` = 0 elige la ruta.
    pub fn enviar_udp(&mut self, socket: u32, forzada: u32, destino: Ip4, puerto: u16, datos: &[u8]) -> Result<(), u32> {
        if datos.len() > MAX_CARGA_UDP_FRAGMENTADA {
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
        let multi = destino[0] & 0xf0 == 0xe0;
        let (idx, salto, difusion) = if multi {
            let idx = match forzada {
                0 => self.interfaz_difusion(0)?,
                id => self.indice_de(id).ok_or(motivo::INTERFAZ_INEXISTENTE)?,
            };
            (idx, destino, false)
        } else if destino == IP_DIFUSION {
            (self.interfaz_difusion(forzada)?, destino, true)
        } else if let Some(idx) = dirigida {
            (idx, destino, true)
        } else {
            let (idx, salto) = self.ruta_para(destino, forzada)?;
            (idx, salto, false)
        };
        let propia = self.interfaces[idx].config.as_ref().map_or([0; 4], |c| c.direccion);
        let origen = if self.es_local(&destino) { destino } else { propia };
        let udp = construir_udp(&origen, &destino, puerto_local, puerto, datos);
        if multi {
            if !self.sin_bucle_multi && self.grupo_unido(DirIp::V4(destino), self.interfaces[idx].id) {
                let propio = Udp { puerto_origen: puerto_local, puerto_destino: puerto, carga: datos };
                self.entregar_udp_ip(idx, DirIp::V4(origen), 0, DirIp::V4(destino), self.limite_salida.max(1), &propio);
            }
            // Por el bucle solo existe lo que ya se entregó.
            if matches!(self.interfaces[idx].medio, Medio::Bucle) {
                return Ok(());
            }
        }
        // Sin «no fragmentar»: si no cabe en el MTU del camino se parte.
        self.enviar_paquete(idx, salto, difusion, origen, destino, protocolo_ip::UDP, &udp, false, Origen::Udp(socket))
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
            dominios: m.dominios.clone(),
            ntp: m.ntp.clone(),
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
        if !self.bucle.is_empty() {
            m = m.min(monotonico());
        }
        if let Some(t) = self.reensamblador.proximo_plazo() {
            m = m.min(t);
        }
        if let Some(t) = self.tcp_proximo_plazo() {
            m = m.min(t);
        }
        m = m.min(self.proximo_plazo6());
        if self.interfaces.iter().any(|i| matches!(i.medio, Medio::Integrada(_))) {
            m = m.min(self.proximo_sondeo);
        }
        if self.proxima_revision != 0 {
            m = m.min(self.proxima_revision);
        }
        if m == i64::MAX { PLAZO_INFINITO } else { m }
    }

    /// Todo lo que ya venció: ARP, DHCP, pings, el sondeo del enlace y el
    /// reintento de las Ethernet integradas que faltan.
    pub fn tareas_de_tiempo(&mut self) {
        self.procesar_bucle();
        let ahora = monotonico();
        self.reensamblador.vencer(ahora);
        self.tcp_tareas(ahora);
        self.tareas6(ahora);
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
            self.terminar_ping_ip(id, Err(motivo::SIN_RESPUESTA), None);
        }
        if self.proxima_revision != 0 && ahora >= self.proxima_revision {
            self.revisar_aparatos();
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
        if i.arrancando {
            // El módulo o su firmware todavía no se pueden leer: no es un intento fallido.
            i.proximo_reintento = ahora + 2 * SEGUNDO;
            return;
        }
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
