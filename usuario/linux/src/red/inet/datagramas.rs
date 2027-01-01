//! UDP y los sockets de ping (`SOCK_DGRAM` con ICMP).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};

use biblioteca::interfaz::senales;
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante, monotonico, pared};

use ::red::protocolo::{DireccionSocket, envio_udp};
use ::red::trama::DirIp;
use ::red::trama6::es_mapeada_v4;
use ::red::{DirSocket, ErrorRed, OpcionesPing, RespuestaPingIp, SocketIp};

use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::Hilo;
use crate::reactor::{Observacion, Observador};
use crate::usuario::{Destino, Origen};

use super::super::mensajes::{self, Control, Envio, Recibido};
use super::super::{Comun, Fila, Listable, Protocolo, anotar, bloquear, cliente, errno_de, interfaces, msg, so, sol};
use super::direcciones::{self, AF_INET6};
use super::{Pendiente, pedir};

/// Carga más larga de un datagrama.
const MAXIMO4: usize = 65_507;
/// Ecos sin contestar por socket.
const MAX_ECOS: usize = 64;

struct Datagrama {
    remoto: DirSocket,
    local: DirSocket,
    interfaz: u32,
    vida: u8,
    datos: Vec<u8>,
    /// Cuándo llegó (ns desde 1970).
    sello: i64,
}

/// Los datos de control que `c` pidió con cada datagrama: `local` es a qué
/// dirección llegó, `indice` el número de Linux de la interfaz y `sello` cuándo.
pub(in crate::red) fn controles(c: &Comun, v6: bool, local: DirIp, indice: u32, vida: u8, sello: i64) -> Vec<Control> {
    let mut salida = Vec::new();
    let mut control = |nivel, clase, datos| salida.push(Control::Otro { nivel, clase, datos });
    let fino = c.entero(sol::SOCKET, so::TIMESTAMPNS, 0) != 0;
    if fino || c.entero(sol::SOCKET, so::TIMESTAMP, 0) != 0 {
        let resto = sello % 1_000_000_000;
        let mut v = (sello / 1_000_000_000).to_le_bytes().to_vec();
        v.extend_from_slice(&if fino { resto } else { resto / 1000 }.to_le_bytes());
        control(sol::SOCKET, if fino { so::TIMESTAMPNS } else { so::TIMESTAMP }, v);
    }
    let vida = i32::from(vida).to_le_bytes().to_vec();
    if let DirIp::V4(a) = local {
        if c.entero(sol::IP, 8, 0) != 0 {
            let mut v = indice.to_le_bytes().to_vec();
            v.extend_from_slice(&a);
            v.extend_from_slice(&a);
            control(sol::IP, 8, v);
        }
        if c.entero(sol::IP, 12, 0) != 0 {
            control(sol::IP, 2, vida.clone());
        }
        if c.entero(sol::IP, 13, 0) != 0 {
            control(sol::IP, 1, alloc::vec![0]);
        }
    }
    if v6 {
        if c.entero(sol::IPV6, 49, 0) != 0 {
            let a = match local {
                DirIp::V4(a) => ::red::trama6::mapear_v4(&a),
                DirIp::V6(a) => a,
            };
            let mut v = a.to_vec();
            v.extend_from_slice(&indice.to_le_bytes());
            control(sol::IPV6, 50, v);
        }
        if c.entero(sol::IPV6, 51, 0) != 0 {
            control(sol::IPV6, 52, vida);
        }
        if c.entero(sol::IPV6, 66, 0) != 0 {
            control(sol::IPV6, 67, 0i32.to_le_bytes().to_vec());
        }
    }
    salida
}

struct Puerto {
    s: SocketIp,
    dueno: Weak<Nucleo>,
    obs: Mutex<Option<Observacion>>,
}

struct Ruta {
    a: DirIp,
    hasta: Instante,
    origen: DirIp,
    difusion: bool,
}

struct Estado {
    solo_v6: bool,
    /// Lo que se pidió al ligar.
    local: Option<DirSocket>,
    puerto: Option<Arc<Puerto>>,
    conectado: Option<DirSocket>,
    origen: Option<DirIp>,
    cola: VecDeque<Datagrama>,
    bytes: usize,
    sin_leer: bool,
    sin_escribir: bool,
    /// Lo que se junta con `MSG_MORE`.
    junto: Vec<u8>,
    lleno: bool,
    /// Interfaz de la multidifusión y la de `SO_BINDTODEVICE` (ids del servicio).
    multi_interfaz: u32,
    atado: u32,
    ruta: Option<Ruta>,
    ecos: usize,
}

pub(super) struct Nucleo {
    comun: Arc<Comun>,
    v6: bool,
    ping: bool,
    m: Mutex<Estado>,
}

impl Listable for Nucleo {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn fila(&self) -> Option<Fila> {
        let m = self.m.tomar();
        let puerto = m.puerto.as_ref().map(|p| p.s.puerto()).or_else(|| m.local.map(|l| l.puerto))?;
        let mut local = m.local.unwrap_or_else(|| direcciones::ninguna(self.v6, 0));
        local.puerto = puerto;
        let o = self.comun.op.tomar();
        Some(Fila::Udp { v6: self.v6, local, remoto: m.conectado, rx: m.bytes, uid: self.comun.uid, inodo: self.comun.inodo, envio: o.envio, recepcion: o.recepcion })
    }
}

impl Drop for Puerto {
    fn drop(&mut self) {
        // Se espera a que el puerto quede libre; si el servicio ya no está, no hay qué liberar.
        if let Some(c) = cliente() {
            let _ = c.cerrar_udp_ip(&self.s);
        }
    }
}

/// Números de los sockets de ping.
static IDENT: AtomicU16 = AtomicU16::new(1);

impl Observador for Puerto {
    fn paso(&self, _senales: u32) {
        let Some(n) = self.dueno.upgrade() else { return };
        let mut eventos = 0;
        loop {
            match self.s.leer() {
                Ok(d) => {
                    let llego = Datagrama { remoto: d.remoto, local: d.local, interfaz: u32::from(d.interfaz), vida: d.limite, datos: d.datos, sello: pared() };
                    if n.encolar(llego) {
                        eventos |= ev::LECTURA;
                    }
                }
                Err(ErrorRed::Sistema(_)) => break,
                Err(e) => {
                    // Un ICMP o un envío que falló: solo lo oye quien está conectado.
                    if n.m.tomar().conectado.is_some() {
                        n.comun.poner_error(errno_de(e));
                        eventos |= ev::ERROR | ev::LECTURA;
                    }
                }
            }
        }
        {
            let mut m = n.m.tomar();
            if m.lleno && self.s.canal().esperar(senales::ESCRIBIBLE, monotonico()).is_ok() {
                m.lleno = false;
                eventos |= ev::ESCRITURA;
            }
        }
        if eventos != 0 {
            n.comun.cola.despertar(eventos);
        }
    }
}

fn misma(a: &DirSocket, b: &DirSocket) -> bool {
    a.ip == b.ip && a.puerto == b.puerto
}

impl Nucleo {
    fn encolar(&self, mut d: Datagrama) -> bool {
        // El filtro ve también la cabecera de UDP; los ecos ya traen la suya.
        let mut cabecera = [0; 8];
        cabecera[..2].copy_from_slice(&d.remoto.puerto.to_be_bytes());
        cabecera[2..4].copy_from_slice(&d.local.puerto.to_be_bytes());
        cabecera[4..6].copy_from_slice(&(d.datos.len() as u16).saturating_add(8).to_be_bytes());
        if !self.comun.filtrar(if self.ping { &[] } else { &cabecera }, &mut d.datos) {
            return false;
        }
        let limite = self.comun.op.tomar().recepcion;
        let mut m = self.m.tomar();
        if m.sin_leer || m.conectado.is_some_and(|c| !self.ping && !misma(&c, &d.remoto)) {
            return false;
        }
        // Lo que no cabe se pierde, como en UDP.
        if !m.cola.is_empty() && m.bytes + d.datos.len() > limite {
            return false;
        }
        m.bytes += d.datos.len();
        m.cola.push_back(d);
        true
    }

    /// Llegó (o no) la respuesta de un eco.
    pub(super) fn eco(&self, mut pedido: Vec<u8>, destino: DirSocket, r: Result<RespuestaPingIp, ErrorRed>) {
        let ident = {
            let mut m = self.m.tomar();
            m.ecos = m.ecos.saturating_sub(1);
            m.local.map_or(0, |l| l.puerto)
        };
        match r {
            Ok(r) => {
                if pedido.len() < 8 {
                    return;
                }
                // La respuesta lleva lo mismo que se pidió, con el tipo de respuesta.
                let v6 = matches!(destino.ip, DirIp::V6(_));
                pedido[0] = if v6 { 129 } else { 0 };
                pedido[4..6].copy_from_slice(&ident.to_be_bytes());
                pedido[2..4].fill(0);
                let mut suma = ::red::trama::suma_palabras(&pedido, 0);
                while suma > 0xffff {
                    suma = (suma & 0xffff) + (suma >> 16);
                }
                pedido[2..4].copy_from_slice(&(!(suma as u16)).to_be_bytes());
                let remoto = DirSocket { puerto: 0, ip: r.de.unwrap_or(destino.ip), ..destino };
                let local = direcciones::ninguna(self.v6, ident);
                let d = Datagrama { remoto, local, interfaz: 0, vida: r.limite, datos: pedido, sello: pared() };
                if self.encolar(d) {
                    self.comun.cola.despertar(ev::LECTURA);
                }
            }
            // Sin respuesta no llega nada.
            Err(ErrorRed::SinRespuesta | ErrorRed::PlazoVencido | ErrorRed::Sistema(_)) => {}
            Err(e) => {
                if self.m.tomar().conectado.is_some() {
                    self.comun.poner_error(errno_de(e));
                    self.comun.cola.despertar(ev::ERROR | ev::LECTURA);
                }
            }
        }
    }
}

pub(super) struct Udp {
    n: Arc<Nucleo>,
}

impl Udp {
    pub fn nuevo(comun: Arc<Comun>, v6: bool, ping: bool) -> Udp {
        let n = Arc::new(Nucleo {
            comun,
            v6,
            ping,
            m: Mutex::new(Estado {
                solo_v6: false,
                local: None,
                puerto: None,
                conectado: None,
                origen: None,
                cola: VecDeque::new(),
                bytes: 0,
                sin_leer: false,
                sin_escribir: false,
                junto: Vec::new(),
                lleno: false,
                multi_interfaz: 0,
                atado: 0,
                ruta: None,
                ecos: 0,
            }),
        });
        if !ping {
            let d: Weak<Nucleo> = Arc::downgrade(&n);
            anotar(d);
        }
        Udp { n }
    }

    /// El socket del servicio, abriéndolo (en un puerto libre si no se ligó).
    fn puerto(&self) -> Res<Arc<Puerto>> {
        let (local, solo_v6, atado) = {
            let m = self.n.m.tomar();
            if let Some(p) = &m.puerto {
                return Ok(p.clone());
            }
            (m.local, m.solo_v6, m.atado)
        };
        let v6 = self.n.v6;
        let local = local.unwrap_or_else(|| direcciones::ninguna(v6, 0));
        let mut pedido = local.a_protocolo();
        // Sin dirección, un socket de IPv6 atiende las dos familias si se le deja.
        if direcciones::sin_especificar(&local) {
            pedido = DireccionSocket {
                familia: if v6 && !solo_v6 { 0 } else if v6 { 6 } else { 4 },
                puerto: local.puerto,
                ambito: 0,
                direccion: [0; 16],
            };
        }
        let reusar = {
            let o = self.n.comun.op.tomar();
            o.reusar_direccion || o.reusar_puerto
        };
        let s = cliente().ok_or(Errno::ENETDOWN)?.abrir_udp_en(pedido, atado, reusar).map_err(errno_de)?;
        let puerto = Arc::new(Puerto { s, dueno: Arc::downgrade(&self.n), obs: Mutex::new(None) });
        let quien: Arc<dyn Observador> = puerto.clone();
        let o = crate::reactor::observar(puerto.s.canal(), senales::LEGIBLE | senales::ESCRIBIBLE, &quien)?;
        *puerto.obs.tomar() = Some(o);
        let ya = {
            let mut m = self.n.m.tomar();
            match &m.puerto {
                Some(otro) => Some(otro.clone()),
                None => {
                    m.puerto = Some(puerto.clone());
                    None
                }
            }
        };
        Ok(ya.unwrap_or(puerto))
    }

    /// Origen con que se sale hacia `a` y si es una difusión; se recuerda un momento.
    fn ruta(&self, destino: DirSocket) -> Res<(DirIp, bool)> {
        if let Some(r) = &self.n.m.tomar().ruta
            && r.a == destino.ip
            && !r.hasta.vencido()
        {
            return Ok((r.origen, r.difusion));
        }
        let difusion = direcciones::es_difusion(destino.ip);
        let origen = if difusion || direcciones::es_grupo(destino.ip) {
            direcciones::ninguna(matches!(destino.ip, DirIp::V6(_)), 0).ip
        } else {
            direcciones::origen_hacia(destino)?
        };
        self.n.m.tomar().ruta = Some(Ruta { a: destino.ip, hasta: Instante::ahora().mas(Duracion::desde_s(1)), origen, difusion });
        Ok((origen, difusion))
    }

    fn pedir_eco(&self, destino: DirSocket, interfaz: u32, datos: Vec<u8>) -> Res<()> {
        let v6 = matches!(destino.ip, DirIp::V6(_));
        // Solo solicitudes de eco.
        if datos.len() < 8 || datos[0] != if v6 { 128 } else { 8 } || datos[1] != 0 {
            return Err(Errno::EINVAL);
        }
        let ident = {
            let mut m = self.n.m.tomar();
            let ident = match m.local {
                Some(l) if l.puerto != 0 => l.puerto,
                _ => {
                    let i = IDENT.fetch_add(1, Ordering::Relaxed).max(1);
                    m.local = Some(direcciones::ninguna(self.n.v6, i));
                    i
                }
            };
            if m.ecos >= MAX_ECOS {
                return Err(Errno::ENOBUFS);
            }
            m.ecos += 1;
            ident
        };
        let opciones = OpcionesPing {
            plazo: Duracion::desde_s(10),
            identificador: ident,
            secuencia: u16::from_be_bytes([datos[6], datos[7]]),
            largo: (datos.len() - 8).min(MAXIMO4) as u16,
        };
        let pendiente = Pendiente::Eco(Arc::downgrade(&self.n), datos, destino);
        let r = pedir(pendiente, |d, etiqueta| d.ping(etiqueta, destino, interfaz, &opciones));
        if let Err(e) = r {
            let mut m = self.n.m.tomar();
            m.ecos = m.ecos.saturating_sub(1);
            return Err(e);
        }
        Ok(())
    }

    fn grupo(&self, grupo: DirSocket, interfaz: u32, entra: bool) -> Res<()> {
        let p = self.puerto()?;
        let interfaz = if interfaz != 0 { interfaces::id_de(interfaz) } else { 0 };
        cliente()
            .ok_or(Errno::ENETDOWN)?
            .grupo_udp(&p.s, grupo.a_protocolo(), interfaz, entra)
            .map_err(errno_de)
    }

    /// La interfaz (número de Linux) que tiene esa dirección IPv4.
    fn interfaz_con(ip: [u8; 4]) -> Res<u32> {
        if ip == [0; 4] {
            return Ok(0);
        }
        interfaces::foto()
            .iter()
            .find(|i| i.direcciones.iter().any(|d| !d.v6 && d.ip[..4] == ip))
            .map(|i| i.indice)
            .ok_or(Errno::ENODEV)
    }
}

impl Protocolo for Udp {
    fn comun(&self) -> &Arc<Comun> {
        &self.n.comun
    }

    fn ligar(&self, h: &Hilo, dir: &[u8]) -> Res<()> {
        let v6 = self.n.v6;
        if v6 && direcciones::familia(dir)? != AF_INET6 {
            return Err(Errno::EAFNOSUPPORT);
        }
        let mut local = direcciones::leer(v6, dir)?;
        let solo_v6 = {
            let m = self.n.m.tomar();
            if m.local.is_some() || m.puerto.is_some() {
                return Err(Errno::EINVAL);
            }
            m.solo_v6
        };
        if let DirIp::V6(a) = local.ip
            && es_mapeada_v4(&a)
        {
            if solo_v6 {
                return Err(Errno::EINVAL);
            }
            local.ip = DirIp::V4([a[12], a[13], a[14], a[15]]);
        }
        if self.n.ping {
            // El puerto de un socket de ping es el identificador de sus ecos.
            if local.puerto == 0 {
                local.puerto = IDENT.fetch_add(1, Ordering::Relaxed).max(1);
            }
            if !direcciones::es_propia(&local) {
                return Err(Errno::EADDRNOTAVAIL);
            }
            self.n.m.tomar().local = Some(local);
            return Ok(());
        }
        if local.puerto != 0 && local.puerto < 1024 && !h.credenciales().puede(10) {
            return Err(Errno::EACCES);
        }
        self.n.m.tomar().local = Some(local);
        if let Err(e) = self.puerto() {
            self.n.m.tomar().local = None;
            return Err(e);
        }
        Ok(())
    }

    fn conectar(&self, _h: &Hilo, dir: &[u8], _espera: bool) -> Res<()> {
        if direcciones::familia(dir)? == 0 {
            let mut m = self.n.m.tomar();
            m.conectado = None;
            m.origen = None;
            return Ok(());
        }
        let solo_v6 = self.n.m.tomar().solo_v6;
        let destino = direcciones::destino(self.n.v6, solo_v6, dir)?;
        let (origen, difusion) = self.ruta(destino)?;
        if difusion && !self.n.comun.op.tomar().difundir {
            return Err(Errno::EACCES);
        }
        if !self.n.ping {
            self.puerto()?;
        }
        let mut m = self.n.m.tomar();
        m.conectado = Some(destino);
        m.origen = (!direcciones::es_grupo(destino.ip) && !difusion).then_some(origen);
        // Lo que ya había llegado de otros se descarta.
        if !self.n.ping {
            m.cola.retain(|d| misma(&d.remoto, &destino));
            m.bytes = m.cola.iter().map(|d| d.datos.len()).sum();
        }
        Ok(())
    }

    fn apagar(&self, _h: &Hilo, como: i32) -> Res<()> {
        let conectado = {
            let mut m = self.n.m.tomar();
            m.sin_leer |= como != 1;
            m.sin_escribir |= como != 0;
            m.conectado.is_some()
        };
        self.n.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO);
        if conectado { Ok(()) } else { Err(Errno::ENOTCONN) }
    }

    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize> {
        if e.banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        if let Some(x) = self.n.comun.tomar_error() {
            return Err(x);
        }
        let (conectado, solo_v6, sin_escribir, mut interfaz) = {
            let m = self.n.m.tomar();
            (m.conectado, m.solo_v6, m.sin_escribir, m.atado)
        };
        if sin_escribir {
            return Err(Errno::EPIPE);
        }
        let destino = match &e.destino {
            Some(d) => direcciones::destino(self.n.v6, solo_v6, d)?,
            None => conectado.ok_or(Errno::EDESTADDRREQ)?,
        };
        if destino.puerto == 0 && !self.n.ping {
            return Err(Errno::EINVAL);
        }
        let n = o.restante();
        if n > MAXIMO4 {
            return Err(Errno::EMSGSIZE);
        }
        let mut datos = alloc::vec![0u8; n];
        o.sacar(&mut datos)?;
        let (_, difusion) = self.ruta(destino)?;
        if difusion && !self.n.comun.op.tomar().difundir {
            return Err(Errno::EACCES);
        }
        let v4 = matches!(destino.ip, DirIp::V4(_));
        let multi = direcciones::es_grupo(destino.ip);
        let mut vida = if multi {
            self.n.comun.entero(if v4 { sol::IP } else { sol::IPV6 }, if v4 { 33 } else { 18 }, 1)
        } else {
            self.n.comun.entero(if v4 { sol::IP } else { sol::IPV6 }, if v4 { 2 } else { 16 }, 0)
        };
        if multi {
            interfaz = match self.n.m.tomar().multi_interfaz {
                0 => interfaz,
                i => i,
            };
        }
        if destino.ambito != 0 {
            interfaz = destino.ambito;
        }
        let mut origen = self.n.m.tomar().local.filter(|l| !direcciones::sin_especificar(l) && !direcciones::es_grupo(l.ip)).map(|l| l.ip);
        for c in &e.control {
            let Control::Otro { nivel, clase, datos: c } = c else { continue };
            match (*nivel, *clase) {
                // IP_PKTINFO.
                (sol::IP, 8) if c.len() >= 12 => {
                    let i = mensajes::entero(c).unwrap_or(0).max(0) as u32;
                    if i != 0 {
                        interfaz = interfaces::id_de(i);
                    }
                    if c[4..8] != [0; 4] {
                        origen = Some(DirIp::V4([c[4], c[5], c[6], c[7]]));
                    }
                }
                // IPV6_PKTINFO.
                (sol::IPV6, 50) if c.len() >= 20 => {
                    let mut a = [0; 16];
                    a.copy_from_slice(&c[..16]);
                    if a != [0; 16] {
                        origen = Some(if es_mapeada_v4(&a) { DirIp::V4([a[12], a[13], a[14], a[15]]) } else { DirIp::V6(a) });
                    }
                    let i = mensajes::entero(&c[16..]).unwrap_or(0).max(0) as u32;
                    if i != 0 {
                        interfaz = interfaces::id_de(i);
                    }
                }
                (sol::IP, 2) | (sol::IPV6, 52) => vida = mensajes::entero(c).unwrap_or(vida),
                _ => {}
            }
        }
        if self.n.ping {
            self.pedir_eco(destino, interfaz, datos)?;
            return Ok(n);
        }
        // `MSG_MORE`: se junta hasta el envío que no lo trae.
        {
            let mut m = self.n.m.tomar();
            if m.junto.len() + datos.len() > MAXIMO4 {
                m.junto = Vec::new();
                return Err(Errno::EMSGSIZE);
            }
            if e.banderas & msg::MORE != 0 {
                m.junto.extend_from_slice(&datos);
                return Ok(n);
            }
            if !m.junto.is_empty() {
                m.junto.extend_from_slice(&datos);
                datos = core::mem::take(&mut m.junto);
            }
        }
        let puerto = self.puerto()?;
        let bucle = self.n.comun.entero(if v4 { sol::IP } else { sol::IPV6 }, if v4 { 34 } else { 19 }, 1) != 0;
        let valor = vida.clamp(0, 255) as u32 | if multi && !bucle { envio_udp::SIN_BUCLE } else { 0 };
        let origen = origen.filter(|o| matches!(o, DirIp::V4(_)) == v4);
        let interfaz = interfaz as u16;
        let plazo = self.n.comun.op.tomar().plazo_enviar;
        bloquear(h, &self.n.comun.cola, ev::ESCRITURA, espera, plazo, || match puerto.s.enviar_con(interfaz, destino, origen, valor, &datos) {
            Ok(()) => Some(Ok(())),
            Err(ErrorRed::Sistema(biblioteca::Error::DebeEsperar)) => {
                self.n.m.tomar().lleno = true;
                None
            }
            Err(x) => Some(Err(errno_de(x))),
        })?;
        Ok(n)
    }

    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido> {
        if banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        let mirar = banderas & msg::PEEK != 0;
        let plazo = self.n.comun.op.tomar().plazo_recibir;
        let uno = bloquear(h, &self.n.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || {
            if let Some(x) = self.n.comun.tomar_error() {
                return Some(Err(x));
            }
            let mut m = self.n.m.tomar();
            let uno = if mirar {
                m.cola.front().map(|d| Datagrama { datos: d.datos.clone(), ..*d })
            } else {
                m.cola.pop_front()
            };
            match uno {
                Some(u) => {
                    if !mirar {
                        m.bytes = m.bytes.saturating_sub(u.datos.len());
                    }
                    Some(Ok(Some(u)))
                }
                None => m.sin_leer.then_some(Ok(None)),
            }
        })?;
        let Some(u) = uno else { return Ok(Recibido::de(0)) };
        let n = d.poner(&u.datos)?;
        let mut r = Recibido::mensaje(n, u.datos.len());
        r.nombre = Some(direcciones::escribir(self.n.v6, &u.remoto));
        r.control = controles(&self.n.comun, self.n.v6, u.local.ip, interfaces::indice_de(u.interfaz), u.vida, u.sello);
        Ok(r)
    }

    fn nombre_propio(&self) -> Vec<u8> {
        let m = self.n.m.tomar();
        let mut d = m.local.unwrap_or_else(|| direcciones::ninguna(self.n.v6, 0));
        if let Some(p) = &m.puerto {
            d.puerto = p.s.puerto();
        }
        if direcciones::sin_especificar(&d)
            && let Some(o) = m.origen
        {
            d = DirSocket::de_ip(o, d.puerto);
        }
        direcciones::escribir(self.n.v6, &d)
    }

    fn nombre_par(&self) -> Res<Vec<u8>> {
        let destino = self.n.m.tomar().conectado.ok_or(Errno::ENOTCONN)?;
        Ok(direcciones::escribir(self.n.v6, &destino))
    }

    fn opcion(&self, _h: &Hilo, nivel: i32, nombre: i32) -> Option<Res<Vec<u8>>> {
        let entero = |v: i32| Some(Ok(v.to_le_bytes().to_vec()));
        match (nivel, nombre) {
            (sol::IPV6, 26) if self.n.v6 => entero(i32::from(self.n.m.tomar().solo_v6)),
            (sol::IPV6, 17) if self.n.v6 => entero(interfaces::indice_de(self.n.m.tomar().multi_interfaz) as i32),
            (sol::IP, 14) => entero(1500),
            _ => None,
        }
    }

    fn fijar_opcion(&self, _h: &Hilo, nivel: i32, nombre: i32, valor: &[u8]) -> Option<Res<()>> {
        let n = mensajes::entero(valor);
        let atar = |id: u32| {
            let mut m = self.n.m.tomar();
            m.atado = id;
            // El socket ya abierto se vuelve a abrir en el mismo puerto.
            let vieja = m.puerto.take();
            if let (Some(p), None) = (&vieja, m.local) {
                m.local = Some(direcciones::ninguna(self.n.v6, p.s.puerto()));
            }
            drop(m);
            let habia = vieja.is_some();
            drop(vieja);
            if habia { self.puerto().map(|_| ()) } else { Ok(()) }
        };
        match (nivel, nombre) {
            (sol::IPV6, 26) if self.n.v6 => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                let mut m = self.n.m.tomar();
                if m.puerto.is_some() || m.local.is_some() {
                    return Some(Err(Errno::EINVAL));
                }
                m.solo_v6 = v != 0;
                Some(Ok(()))
            }
            (sol::SOCKET, so::BINDTODEVICE) => {
                let nombre = valor.split(|b| *b == 0).next().unwrap_or(&[]);
                if nombre.is_empty() {
                    return Some(atar(0));
                }
                Some(match interfaces::foto().iter().find(|i| i.nombre.as_bytes() == nombre) {
                    Some(i) => atar(interfaces::id_de(i.indice)),
                    None => Err(Errno::ENODEV),
                })
            }
            (sol::SOCKET, so::BINDTOIFINDEX) => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                Some(atar(interfaces::id_de(v.max(0) as u32)))
            }
            // IP_MULTICAST_IF: `ip_mreqn`, `ip_mreq` o una dirección.
            (sol::IP, 32) => {
                let indice = if valor.len() >= 12 {
                    mensajes::entero(&valor[8..]).unwrap_or(0).max(0) as u32
                } else {
                    let desde = if valor.len() >= 8 { 4 } else { 0 };
                    let Some(a) = valor.get(desde..desde + 4) else { return Some(Err(Errno::EINVAL)) };
                    match Udp::interfaz_con([a[0], a[1], a[2], a[3]]) {
                        Ok(i) => i,
                        Err(e) => return Some(Err(e)),
                    }
                };
                self.n.m.tomar().multi_interfaz = interfaces::id_de(indice);
                Some(Ok(()))
            }
            (sol::IPV6, 17) if self.n.v6 => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                self.n.m.tomar().multi_interfaz = interfaces::id_de(v.max(0) as u32);
                Some(Ok(()))
            }
            // IP_ADD_MEMBERSHIP y DROP, `ip_mreq` o `ip_mreqn`.
            (sol::IP, 35 | 36) => {
                if valor.len() < 8 {
                    return Some(Err(Errno::EINVAL));
                }
                let grupo = DirSocket::v4([valor[0], valor[1], valor[2], valor[3]], 0);
                let indice = match valor.get(8..).and_then(mensajes::entero) {
                    Some(i) if i > 0 => Ok(i as u32),
                    _ => Udp::interfaz_con([valor[4], valor[5], valor[6], valor[7]]),
                };
                Some(indice.and_then(|i| self.grupo(grupo, i, nombre == 35)))
            }
            // IPV6_ADD_MEMBERSHIP y DROP, `ipv6_mreq`.
            (sol::IPV6, 20 | 21) if self.n.v6 => {
                if valor.len() < 20 {
                    return Some(Err(Errno::EINVAL));
                }
                let mut a = [0; 16];
                a.copy_from_slice(&valor[..16]);
                let indice = mensajes::entero(&valor[16..]).unwrap_or(0).max(0) as u32;
                Some(self.grupo(DirSocket::v6(a, 0), indice, nombre == 20))
            }
            // Segmentar y juntar datagramas no existe.
            (sol::UDP, 103 | 104) => Some(Err(Errno::ENOPROTOOPT)),
            _ => None,
        }
    }

    fn listo(&self) -> u32 {
        let mut e = 0;
        if self.n.comun.hay_error() {
            e |= ev::ERROR | ev::LECTURA;
        }
        let m = self.n.m.tomar();
        if !m.cola.is_empty() || m.sin_leer {
            e |= ev::LECTURA;
        }
        if !m.lleno {
            e |= ev::ESCRITURA;
        }
        if m.sin_leer && m.sin_escribir {
            e |= ev::COLGADO;
        }
        e
    }

    fn por_leer(&self) -> usize {
        self.n.m.tomar().cola.front().map_or(0, |d| d.datos.len())
    }
}

impl Drop for Udp {
    fn drop(&mut self) {
        let puerto = self.n.m.tomar().puerto.take();
        // Al soltar el canal el servicio libera el puerto y sale de sus grupos.
        drop(puerto);
    }
}
