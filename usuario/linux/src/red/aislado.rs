//! La red de un espacio aparte (`CLONE_NEWNET`): una sola interfaz, `lo`, que
//! empieza apagada y sin direcciones, y TCP y UDP entre los programas que están
//! en él. Nada sale de aquí, así que no pasa por el servicio `red`.
//!
//! El estado de todos los sockets de un espacio está bajo un solo candado, el de
//! `EspacioRed::lazo`: los dos extremos de una conexión se tocan a la vez. Con él
//! tomado se puede tomar el de `Comun::op`; al revés, nunca.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Reverse;

use biblioteca::tiempo::pared;

use ::red::DirSocket;
use ::red::trama::DirIp;
use ::red::trama6::es_mapeada_v4;

use super::inet::{controles, direcciones};
use super::interfaces::{self, Direccion, Interfaz};
use super::mensajes::{self, Envio, Recibido};
use super::{Comun, Fila, Protocolo, bloquear, msg, so, sol, tipo};
use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::Hilo;
use crate::procesos::espacios::{self, EspacioRed};
use crate::sistema::identidad::cap;
use crate::usuario::{Destino, Origen};

/// El número de `lo` en cualquier espacio.
pub(crate) const INDICE: u32 = 1;
/// Los puertos que se dan solos (`ip_local_port_range`).
const PRIMERO: u16 = 32768;
const ULTIMO: u16 = 60999;
/// Lo más grande de un datagrama y de lo que se pasa de una vez en un flujo.
const MAXIMO_UDP: usize = 65507;
const TROZO: usize = 64 * 1024;
/// El segmento más grande con el MTU de `lo`.
const MSS: u32 = 65483;

struct Datagrama {
    remoto: DirSocket,
    local: DirSocket,
    datos: Vec<u8>,
    sello: i64,
}

enum Fase {
    Libre,
    /// Quien escucha tiene la cola llena: se completa cuando acepte a otro.
    Conectando,
    /// `lista`: las conexiones hechas que nadie aceptó todavía.
    Escuchando { cupo: usize, lista: VecDeque<u64> },
    /// `par` = `None`: el otro extremo se cerró.
    Conectada { par: Option<u64> },
}

/// Un socket, por el número de su `Comun` (`inodo`).
struct Dentro {
    comun: Arc<Comun>,
    v6: bool,
    solo_v6: bool,
    local: Option<DirSocket>,
    remoto: Option<DirSocket>,
    fase: Fase,
    entrada: VecDeque<u8>,
    datagramas: VecDeque<Datagrama>,
    /// Los bytes de `datagramas`.
    bytes: usize,
    /// Lo juntado con `MSG_MORE`.
    junto: Vec<u8>,
    /// El otro extremo ya no manda más.
    fin: bool,
    /// La conexión se cortó: escribir da `EPIPE`.
    rota: bool,
    sin_leer: bool,
    sin_escribir: bool,
}

impl Dentro {
    fn nuevo(comun: Arc<Comun>, v6: bool) -> Dentro {
        Dentro {
            comun,
            v6,
            solo_v6: false,
            local: None,
            remoto: None,
            fase: Fase::Libre,
            entrada: VecDeque::new(),
            datagramas: VecDeque::new(),
            bytes: 0,
            junto: Vec::new(),
            fin: false,
            rota: false,
            sin_leer: false,
            sin_escribir: false,
        }
    }

    fn flujo(&self) -> bool {
        self.comun.tipo == tipo::FLUJO
    }

    fn escuchando(&self) -> bool {
        matches!(self.fase, Fase::Escuchando { .. })
    }

    /// Cuánto cabe todavía en lo que tiene por leer.
    fn lugar(&self) -> usize {
        self.comun.op.tomar().recepcion.saturating_sub(self.entrada.len())
    }

    /// Qué tan bien le toca lo que llega a `d`; `None` = no es para él.
    fn atiende(&self, d: &DirSocket) -> Option<u32> {
        let l = self.local.filter(|l| l.puerto == d.puerto)?;
        match cobertura(l.ip, self.solo_v6) {
            (Cubre::Todas, _) if matches!(d.ip, DirIp::V4(_)) => Some(0),
            (_, Cubre::Todas) if matches!(d.ip, DirIp::V6(_)) => Some(0),
            _ if l.ip == d.ip => Some(1),
            _ => None,
        }
    }
}

/// Qué direcciones de una familia toma un socket ligado.
#[derive(Clone, Copy)]
enum Cubre {
    Ninguna,
    Una(DirIp),
    Todas,
}

/// Lo que toma en IPv4 y en IPv6.
fn cobertura(ip: DirIp, solo_v6: bool) -> (Cubre, Cubre) {
    match ip {
        DirIp::V4(a) if a == [0; 4] => (Cubre::Todas, Cubre::Ninguna),
        DirIp::V4(_) => (Cubre::Una(ip), Cubre::Ninguna),
        DirIp::V6(a) if a == [0; 16] => (if solo_v6 { Cubre::Ninguna } else { Cubre::Todas }, Cubre::Todas),
        DirIp::V6(_) => (Cubre::Ninguna, Cubre::Una(ip)),
    }
}

fn se_cruzan(a: (Cubre, Cubre), b: (Cubre, Cubre)) -> bool {
    let una = |a, b| match (a, b) {
        (Cubre::Ninguna, _) | (_, Cubre::Ninguna) => false,
        (Cubre::Una(a), Cubre::Una(b)) => a == b,
        _ => true,
    };
    una(a.0, b.0) || una(a.1, b.1)
}

/// `lo` y los sockets de un espacio de red.
pub(crate) struct Lazo {
    arriba: bool,
    mtu: u32,
    direcciones: Vec<Direccion>,
    sockets: BTreeMap<u64, Dentro>,
    siguiente: u16,
    tramas: u64,
    bytes: u64,
}

impl Lazo {
    pub fn nuevo() -> Lazo {
        Lazo { arriba: false, mtu: 65536, direcciones: Vec::new(), sockets: BTreeMap::new(), siguiente: PRIMERO, tramas: 0, bytes: 0 }
    }

    // ---- La interfaz -----------------------------------------------------------

    pub fn interfaz(&self) -> Interfaz {
        let mut banderas = interfaces::IFF_LOOPBACK;
        if self.arriba {
            banderas |= interfaces::IFF_UP | interfaces::IFF_RUNNING | interfaces::IFF_LOWER_UP;
        }
        // Lo que `lo` manda es lo que recibe.
        let cuentas = [self.tramas, self.bytes, 0, 0];
        Interfaz {
            indice: INDICE,
            nombre: String::from("lo"),
            mac: [0; 6],
            mtu: self.mtu,
            banderas,
            bucle: true,
            direcciones: self.direcciones.clone(),
            rx: cuentas,
            tx: cuentas,
        }
    }

    /// La enciende o la apaga. Al encenderse se pone sus direcciones de siempre;
    /// al apagarse pierde las de IPv6.
    pub fn encender(&mut self, arriba: bool) {
        if arriba == self.arriba {
            return;
        }
        self.arriba = arriba;
        if !arriba {
            self.direcciones.retain(|d| !d.v6);
            return;
        }
        if !self.direcciones.iter().any(|d| !d.v6) {
            let mut ip = [0; 16];
            ip[..4].copy_from_slice(&[127, 0, 0, 1]);
            self.direcciones.push(propia_de_lo(false, ip, 8));
        }
        let mut ip = [0; 16];
        ip[15] = 1;
        if !self.direcciones.iter().any(|d| d.v6 && d.ip == ip) {
            self.direcciones.push(propia_de_lo(true, ip, 128));
        }
    }

    pub fn fijar_mtu(&mut self, mtu: u32) {
        self.mtu = mtu;
    }

    pub fn agregar(&mut self, d: Direccion) -> Res<()> {
        if self.direcciones.iter().any(|x| x.v6 == d.v6 && x.ip == d.ip && (d.v6 || x.prefijo == d.prefijo)) {
            return Err(Errno::EEXIST);
        }
        self.direcciones.push(d);
        Ok(())
    }

    pub fn quitar(&mut self, v6: bool, ip: [u8; 16], prefijo: u8) -> Res<Direccion> {
        let i = self.direcciones.iter().position(|x| x.v6 == v6 && x.ip == ip && x.prefijo == prefijo).ok_or(Errno::EADDRNOTAVAIL)?;
        Ok(self.direcciones.remove(i))
    }

    /// La dirección de `lo` que hace propia a `ip`: en IPv4 lo es toda su red.
    fn que_cubre(&self, ip: DirIp) -> Option<&Direccion> {
        self.direcciones.iter().find(|d| match ip {
            DirIp::V4(a) => {
                let m = u32::from_be_bytes(interfaces::mascara(d.prefijo));
                let suya = u32::from_be_bytes([d.ip[0], d.ip[1], d.ip[2], d.ip[3]]);
                !d.v6 && (u32::from_be_bytes(a) ^ suya) & m == 0
            }
            DirIp::V6(a) => d.v6 && d.ip == a,
        })
    }

    /// Con qué dirección se sale hacia `ip`; `ENETUNREACH` si no es de aquí.
    fn origen_hacia(&self, ip: DirIp) -> Res<DirIp> {
        let d = self.que_cubre(ip).filter(|_| self.arriba).ok_or(Errno::ENETUNREACH)?;
        Ok(match ip {
            DirIp::V4(_) => DirIp::V4([d.ip[0], d.ip[1], d.ip[2], d.ip[3]]),
            DirIp::V6(_) => ip,
        })
    }

    // ---- Los sockets -----------------------------------------------------------

    pub fn filas(&self) -> Vec<Fila> {
        self.sockets
            .iter()
            .filter_map(|(&inodo, s)| {
                let local = s.local?;
                let uid = s.comun.uid;
                if !s.flujo() {
                    let o = s.comun.op.tomar();
                    return Some(Fila::Udp { v6: s.v6, local, remoto: s.remoto, rx: s.bytes, uid, inodo, envio: o.envio, recepcion: o.recepcion });
                }
                let (estado, rx) = match &s.fase {
                    Fase::Libre => return None,
                    Fase::Conectando => (2, 0),
                    Fase::Escuchando { lista, .. } => (10, lista.len()),
                    Fase::Conectada { .. } => (if s.fin { 8 } else { 1 }, s.entrada.len()),
                };
                let o = s.comun.op.tomar();
                Some(Fila::Tcp { v6: s.v6, local, remoto: s.remoto, estado, tx: 0, rx, uid, inodo, envio: o.envio, recepcion: o.recepcion, conexion: None })
            })
            .collect()
    }

    /// El socket `id`. Está mientras viva su `Aislado`.
    fn s(&mut self, id: u64) -> Res<&mut Dentro> {
        self.sockets.get_mut(&id).ok_or(Errno::EBADF)
    }

    /// `local` choca con otro socket. `compartir` = valen `SO_REUSEADDR` y
    /// `SO_REUSEPORT`.
    fn choca(&self, id: u64, local: &DirSocket, compartir: bool) -> bool {
        let Some(yo) = self.sockets.get(&id) else { return false };
        let mia = cobertura(local.ip, yo.solo_v6);
        let (direccion, puerto) = {
            let o = yo.comun.op.tomar();
            (o.reusar_direccion, o.reusar_puerto)
        };
        self.sockets.iter().any(|(&k, s)| {
            if k == id || s.comun.tipo != yo.comun.tipo {
                return false;
            }
            let Some(l) = s.local.filter(|l| l.puerto == local.puerto) else { return false };
            if !se_cruzan(mia, cobertura(l.ip, s.solo_v6)) {
                return false;
            }
            let o = s.comun.op.tomar();
            let juntos = direccion && o.reusar_direccion && !(s.flujo() && s.escuchando())
                || puerto && o.reusar_puerto && s.comun.uid == yo.comun.uid;
            !(compartir && juntos)
        })
    }

    fn ligar(&mut self, id: u64, mut local: DirSocket) -> Res<()> {
        if local.puerto != 0 {
            if self.choca(id, &local, true) {
                return Err(Errno::EADDRINUSE);
            }
        } else {
            let cuantos = u32::from(ULTIMO - PRIMERO) + 1;
            let desde = u32::from(self.siguiente - PRIMERO);
            local.puerto = (0..cuantos)
                .map(|i| PRIMERO + ((desde + i) % cuantos) as u16)
                .find(|&puerto| !self.choca(id, &DirSocket { puerto, ..local }, false))
                .ok_or(Errno::EADDRINUSE)?;
            self.siguiente = if local.puerto == ULTIMO { PRIMERO } else { local.puerto + 1 };
        }
        self.s(id)?.local = Some(local);
        Ok(())
    }

    /// Le pone puerto si no tiene, y la dirección con que sale si no eligió una.
    fn preparar_salida(&mut self, id: u64, origen: DirIp) -> Res<DirSocket> {
        let s = self.s(id)?;
        let (local, ninguna) = (s.local, direcciones::ninguna(s.v6, 0));
        match local {
            Some(l) if !direcciones::sin_especificar(&l) => return Ok(l),
            Some(_) => {}
            None => self.ligar(id, ninguna)?,
        }
        let puerto = self.s(id)?.local.map_or(0, |l| l.puerto);
        Ok(DirSocket::de_ip(origen, puerto))
    }

    /// Intenta hacer la conexión que `id` pidió. `None` = hay que esperar.
    fn completar(&mut self, id: u64) -> Option<Res<()>> {
        let (destino, mio) = match self.sockets.get(&id) {
            Some(Dentro { remoto: Some(r), local: Some(l), .. }) => (*r, *l),
            _ => return Some(Err(Errno::ECONNREFUSED)),
        };
        let oyente = self
            .sockets
            .iter()
            .filter_map(|(&k, s)| match &s.fase {
                Fase::Escuchando { lista, .. } => Some((s.atiende(&destino)?, Reverse(lista.len()), k)),
                _ => None,
            })
            .max()
            .map(|(_, _, k)| k);
        let Some(o) = oyente.and_then(|k| self.sockets.get_mut(&k)) else { return Some(Err(Errno::ECONNREFUSED)) };
        let Fase::Escuchando { cupo, lista } = &mut o.fase else { return Some(Err(Errno::ECONNREFUSED)) };
        // Linux admite una más que las pedidas.
        if lista.len() > *cupo {
            return None;
        }
        let comun = o.comun.heredar();
        {
            let (direccion, puerto) = {
                let v = o.comun.op.tomar();
                (v.reusar_direccion, v.reusar_puerto)
            };
            let mut n = comun.op.tomar();
            (n.reusar_direccion, n.reusar_puerto) = (direccion, puerto);
        }
        let suyo = comun.inodo;
        lista.push_back(suyo);
        o.comun.cola.despertar(ev::LECTURA);
        let nuevo = Dentro {
            solo_v6: o.solo_v6,
            local: Some(destino),
            remoto: Some(mio),
            fase: Fase::Conectada { par: Some(id) },
            ..Dentro::nuevo(comun, o.v6)
        };
        self.sockets.insert(suyo, nuevo);
        if let Some(s) = self.sockets.get_mut(&id) {
            s.fase = Fase::Conectada { par: Some(suyo) };
        }
        self.contar(0);
        Some(Ok(()))
    }

    /// Vuelve a probar las conexiones que esperaban lugar.
    fn reintentar(&mut self) {
        let esperan: Vec<u64> = self.sockets.iter().filter(|(_, s)| matches!(s.fase, Fase::Conectando)).map(|(&k, _)| k).collect();
        for id in esperan {
            let Some(r) = self.completar(id) else { continue };
            let Some(s) = self.sockets.get_mut(&id) else { continue };
            if let Err(e) = r {
                s.fase = Fase::Libre;
                s.remoto = None;
                s.comun.poner_error(e);
            }
            s.comun.cola.despertar(ev::ESCRITURA | ev::ERROR);
        }
    }

    /// El otro extremo cortó sin terminar.
    fn romper(&mut self, id: u64) {
        let Some(s) = self.sockets.get_mut(&id) else { return };
        s.fase = Fase::Conectada { par: None };
        s.fin = true;
        s.rota = true;
        s.comun.poner_error(Errno::ECONNRESET);
        s.comun.cola.despertar(ev::TODOS);
    }

    /// Deja `id` sin conexión ni escucha. `brusco` = el otro extremo ve un corte.
    fn soltar(&mut self, id: u64, brusco: bool) {
        let Some(s) = self.sockets.get_mut(&id) else { return };
        let fase = core::mem::replace(&mut s.fase, Fase::Libre);
        let sobraba = !s.entrada.is_empty();
        s.entrada.clear();
        s.remoto = None;
        (s.fin, s.rota, s.sin_leer, s.sin_escribir) = (false, false, false, false);
        match fase {
            Fase::Conectada { par: Some(par) } if brusco || sobraba => self.romper(par),
            Fase::Conectada { par: Some(par) } => {
                if let Some(o) = self.sockets.get_mut(&par) {
                    o.fase = Fase::Conectada { par: None };
                    o.fin = true;
                    o.comun.cola.despertar(ev::TODOS);
                }
            }
            Fase::Escuchando { lista, .. } => {
                for k in lista {
                    if let Some(Dentro { fase: Fase::Conectada { par: Some(par) }, .. }) = self.sockets.remove(&k) {
                        self.romper(par);
                    }
                }
                self.reintentar();
            }
            _ => {}
        }
    }

    fn contar(&mut self, bytes: usize) {
        self.tramas = self.tramas.wrapping_add(1);
        self.bytes = self.bytes.wrapping_add(bytes as u64);
    }

    /// Pasa `datos` al otro extremo del flujo. `None` = no cabe nada.
    fn empujar(&mut self, id: u64, datos: &[u8]) -> Option<Res<usize>> {
        let Some(s) = self.sockets.get_mut(&id) else { return Some(Err(Errno::EBADF)) };
        if let Some(e) = s.comun.tomar_error() {
            return Some(Err(e));
        }
        let par = match s.fase {
            Fase::Conectada { par } if !s.rota && !s.sin_escribir => par,
            Fase::Conectando => return None,
            _ => return Some(Err(Errno::EPIPE)),
        };
        let Some(o) = par.and_then(|p| self.sockets.get_mut(&p)) else {
            // Se cerró: el primer envío todavía sale y vuelve el corte.
            if let Some(s) = self.sockets.get_mut(&id) {
                s.rota = true;
            }
            return Some(Ok(datos.len()));
        };
        // A quien ya no lee se le manda igual, y se pierde.
        let n = if o.sin_leer { datos.len() } else { datos.len().min(o.lugar()) };
        if n == 0 {
            return None;
        }
        if !o.sin_leer {
            o.entrada.extend(&datos[..n]);
            o.comun.cola.despertar(ev::LECTURA);
        }
        self.contar(n);
        Some(Ok(n))
    }

    /// Saca hasta `maximo` bytes del flujo. `None` = todavía no hay nada.
    fn sacar(&mut self, id: u64, maximo: usize, mirar: bool) -> Option<Res<Vec<u8>>> {
        let Some(s) = self.sockets.get_mut(&id) else { return Some(Err(Errno::EBADF)) };
        if !s.entrada.is_empty() && maximo != 0 {
            let n = maximo.min(s.entrada.len());
            if mirar {
                return Some(Ok(s.entrada.iter().take(n).copied().collect()));
            }
            let v = s.entrada.drain(..n).collect();
            if let Fase::Conectada { par: Some(par) } = s.fase
                && let Some(o) = self.sockets.get(&par)
            {
                o.comun.cola.despertar(ev::ESCRITURA);
            }
            return Some(Ok(v));
        }
        if let Some(e) = s.comun.tomar_error() {
            return Some(Err(e));
        }
        match s.fase {
            Fase::Conectando => None,
            Fase::Conectada { .. } => (s.fin || s.sin_leer || maximo == 0).then(|| Ok(Vec::new())),
            _ => Some(Err(Errno::ENOTCONN)),
        }
    }

    /// Entrega un datagrama a quien le toque. Si a nadie, quien está conectado se
    /// entera por su error pendiente, como con el aviso de ICMP.
    fn entregar(&mut self, id: u64, remoto: DirSocket, destino: DirSocket, mut datos: Vec<u8>) {
        self.contar(datos.len());
        let quien = self
            .sockets
            .iter()
            .filter(|(_, s)| !s.flujo())
            .filter_map(|(&k, s)| {
                let exacto = s.atiende(&destino)?;
                match s.remoto {
                    Some(r) if (r.ip, r.puerto) != (remoto.ip, remoto.puerto) => None,
                    r => Some((exacto + if r.is_some() { 2 } else { 0 }, k)),
                }
            })
            .max()
            .map(|(_, k)| k);
        let Some(o) = quien.and_then(|k| self.sockets.get_mut(&k)) else {
            if let Some(s) = self.sockets.get(&id).filter(|s| s.remoto.is_some()) {
                s.comun.poner_error(Errno::ECONNREFUSED);
                s.comun.cola.despertar(ev::ERROR | ev::LECTURA);
            }
            return;
        };
        // El filtro ve también la cabecera de UDP.
        let mut cabecera = [0; 8];
        cabecera[..2].copy_from_slice(&remoto.puerto.to_be_bytes());
        cabecera[2..4].copy_from_slice(&destino.puerto.to_be_bytes());
        cabecera[4..6].copy_from_slice(&(datos.len() as u16).saturating_add(8).to_be_bytes());
        let limite = o.comun.op.tomar().recepcion;
        // Lo que no cabe se pierde, como en cualquier red.
        if o.sin_leer || !o.comun.filtrar(&cabecera, &mut datos) || o.bytes + datos.len() > limite {
            return;
        }
        o.bytes += datos.len();
        o.datagramas.push_back(Datagrama { remoto, local: destino, datos, sello: pared() });
        o.comun.cola.despertar(ev::LECTURA);
    }
}

/// Una dirección que `lo` tiene por ser `lo`.
fn propia_de_lo(v6: bool, ip: [u8; 16], prefijo: u8) -> Direccion {
    Direccion { v6, ip, prefijo, ambito: interfaces::MAQUINA, banderas: interfaces::PERMANENTE, difusion: None }
}

/// `CAP_NET_ADMIN` sobre el espacio de red `e`. La red de la distribución es del
/// sistema: ahí nadie manda.
pub(crate) fn manda<'a>(h: &Hilo, e: Option<&'a Arc<EspacioRed>>) -> Res<&'a Arc<EspacioRed>> {
    e.filter(|e| espacios::puede_sobre(&h.credenciales(), e.dueno.as_ref(), cap::NET_ADMIN)).ok_or(Errno::EPERM)
}

/// Un socket de Internet de un espacio de red aparte.
struct Aislado {
    comun: Arc<Comun>,
    red: Arc<EspacioRed>,
    v6: bool,
}

pub(crate) fn crear(red: Arc<EspacioRed>, dominio: i32, clase: i32, protocolo: i32, uid: u32, gid: u32) -> Res<Box<dyn Protocolo>> {
    let v6 = dominio == super::af::INET6;
    let protocolo = match (clase, protocolo) {
        (tipo::FLUJO, 0 | 6) => 6,
        (tipo::DATAGRAMA, 0 | 17) => 17,
        // `ping_group_range` de un espacio nuevo no deja a nadie.
        (tipo::DATAGRAMA, p) if p == if v6 { 58 } else { 1 } => return Err(Errno::EACCES),
        (tipo::CRUDO, _) => return Err(Errno::EPERM),
        (tipo::FLUJO | tipo::DATAGRAMA, _) => return Err(Errno::EPROTONOSUPPORT),
        _ => return Err(Errno::ESOCKTNOSUPPORT),
    };
    let comun = Comun::nuevo(dominio, clase, protocolo, uid, gid);
    red.lazo.tomar().sockets.insert(comun.inodo, Dentro::nuevo(comun.clone(), v6));
    Ok(Box::new(Aislado { comun, red, v6 }))
}

impl Aislado {
    fn id(&self) -> u64 {
        self.comun.inodo
    }

    fn flujo(&self) -> bool {
        self.comun.tipo == tipo::FLUJO
    }

    /// Mira o cambia su estado.
    fn con<T>(&self, f: impl FnOnce(&mut Dentro) -> T) -> Res<T> {
        self.red.lazo.tomar().s(self.id()).map(f)
    }

    /// Espera a que termine de conectar.
    fn esperar_conexion(&self, h: &Hilo, espera: bool) -> Res<()> {
        let plazo = self.comun.op.tomar().plazo_enviar;
        bloquear(h, &self.comun.cola, ev::ESCRITURA | ev::ERROR, espera, plazo, || {
            match self.con(|s| match s.fase {
                Fase::Conectando => None,
                Fase::Conectada { .. } => Some(true),
                _ => Some(false),
            }) {
                Ok(None) => None,
                Ok(Some(true)) => Some(Ok(())),
                Ok(Some(false)) => Some(Err(self.comun.tomar_error().unwrap_or(Errno::ECONNREFUSED))),
                Err(e) => Some(Err(e)),
            }
        })
    }

    fn enviar_flujo(&self, h: &Hilo, o: &mut Origen<'_>, espera: bool) -> Res<usize> {
        let plazo = self.comun.op.tomar().plazo_enviar;
        let mut hechos = 0;
        while o.restante() != 0 {
            let mut trozo = alloc::vec![0; o.restante().min(TROZO)];
            match o.sacar(&mut trozo) {
                Ok(n) => trozo.truncate(n),
                Err(_) if hechos > 0 => return Ok(hechos),
                Err(e) => return Err(e),
            }
            let mut desde = 0;
            while desde < trozo.len() {
                let r = bloquear(h, &self.comun.cola, ev::ESCRITURA | ev::ERROR, espera, plazo, || {
                    self.red.lazo.tomar().empujar(self.id(), &trozo[desde..])
                });
                match r {
                    Ok(n) => {
                        desde += n;
                        hechos += n;
                    }
                    Err(_) if hechos > 0 => return Ok(hechos),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(hechos)
    }

    fn enviar_datagrama(&self, o: &mut Origen<'_>, e: &Envio) -> Res<usize> {
        if let Some(x) = self.comun.tomar_error() {
            return Err(x);
        }
        let (conectado, solo_v6, sin_escribir) = self.con(|s| (s.remoto, s.solo_v6, s.sin_escribir))?;
        if sin_escribir {
            return Err(Errno::EPIPE);
        }
        let destino = match &e.destino {
            Some(d) => direcciones::destino(self.v6, solo_v6, d)?,
            None => conectado.ok_or(Errno::EDESTADDRREQ)?,
        };
        if destino.puerto == 0 {
            return Err(Errno::EINVAL);
        }
        let n = o.restante();
        if n > MAXIMO_UDP {
            return Err(Errno::EMSGSIZE);
        }
        let mut datos = alloc::vec![0u8; n];
        o.sacar(&mut datos)?;
        let mut l = self.red.lazo.tomar();
        let origen = l.origen_hacia(destino.ip)?;
        let local = l.preparar_salida(self.id(), origen)?;
        let s = l.s(self.id())?;
        // `MSG_MORE`: se junta hasta el envío que no lo trae.
        if s.junto.len() + datos.len() > MAXIMO_UDP {
            s.junto = Vec::new();
            return Err(Errno::EMSGSIZE);
        }
        if e.banderas & msg::MORE != 0 {
            s.junto.extend_from_slice(&datos);
            return Ok(n);
        }
        if !s.junto.is_empty() {
            s.junto.extend_from_slice(&datos);
            datos = core::mem::take(&mut s.junto);
        }
        l.entregar(self.id(), local, destino, datos);
        Ok(n)
    }

    fn recibir_datagrama(&self, h: &Hilo, d: &mut Destino<'_>, mirar: bool, espera: bool) -> Res<Recibido> {
        let plazo = self.comun.op.tomar().plazo_recibir;
        let uno = bloquear(h, &self.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || {
            if let Some(e) = self.comun.tomar_error() {
                return Some(Err(e));
            }
            let r = self.con(|s| {
                if mirar && let Some(d) = s.datagramas.front() {
                    return Some(Some(Datagrama { datos: d.datos.clone(), ..*d }));
                }
                match s.datagramas.pop_front() {
                    Some(d) => {
                        s.bytes -= d.datos.len();
                        Some(Some(d))
                    }
                    None => s.sin_leer.then_some(None),
                }
            });
            r.transpose()
        })?;
        let Some(u) = uno else { return Ok(Recibido::de(0)) };
        let n = d.poner(&u.datos)?;
        let mut r = Recibido::mensaje(n, u.datos.len());
        r.nombre = Some(direcciones::escribir(self.v6, &u.remoto));
        r.control = controles(&self.comun, self.v6, u.local.ip, INDICE, 64, u.sello);
        Ok(r)
    }

    /// `TCP_INFO`: en qué está y sus segmentos; aquí no hay tiempos que medir.
    fn informacion(&self) -> Res<Vec<u8>> {
        let mut v = alloc::vec![0u8; 232];
        v[0] = self.con(|s| match s.fase {
            Fase::Libre => 7,
            Fase::Conectando => 2,
            Fase::Escuchando { .. } => 10,
            Fase::Conectada { .. } if s.fin => 8,
            Fase::Conectada { .. } => 1,
        })?;
        v[16..20].copy_from_slice(&MSS.to_le_bytes());
        v[20..24].copy_from_slice(&MSS.to_le_bytes());
        Ok(v)
    }
}

impl Protocolo for Aislado {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn ligar(&self, h: &Hilo, dir: &[u8]) -> Res<()> {
        let mut local = direcciones::leer(self.v6, dir)?;
        let solo_v6 = self.con(|s| if s.local.is_some() { Err(Errno::EINVAL) } else { Ok(s.solo_v6) })??;
        if let DirIp::V6(a) = local.ip
            && es_mapeada_v4(&a)
        {
            if solo_v6 {
                return Err(Errno::EINVAL);
            }
            local.ip = DirIp::V4([a[12], a[13], a[14], a[15]]);
        } else if self.v6 && matches!(local.ip, DirIp::V4(_)) {
            return Err(Errno::EINVAL);
        }
        if local.puerto != 0
            && local.puerto < 1024
            && !espacios::puede_sobre(&h.credenciales(), self.red.dueno.as_ref(), cap::NET_BIND_SERVICE)
        {
            return Err(Errno::EACCES);
        }
        let mut l = self.red.lazo.tomar();
        if !direcciones::sin_especificar(&local) && l.que_cubre(local.ip).is_none() {
            return Err(Errno::EADDRNOTAVAIL);
        }
        l.ligar(self.id(), local)
    }

    fn escuchar(&self, _h: &Hilo, cola: i32) -> Res<()> {
        if !self.flujo() {
            return Err(Errno::EOPNOTSUPP);
        }
        let nuevo_cupo = cola.clamp(0, 4096) as usize;
        let mut l = self.red.lazo.tomar();
        let s = l.s(self.id())?;
        match &mut s.fase {
            Fase::Libre => {}
            Fase::Escuchando { cupo, .. } => {
                *cupo = nuevo_cupo;
                return Ok(());
            }
            _ => return Err(Errno::EINVAL),
        }
        let ya = s.local;
        match ya {
            None => l.ligar(self.id(), direcciones::ninguna(self.v6, 0))?,
            // Dos pudieron ligarse al mismo sitio con `SO_REUSEADDR`: escucha uno.
            Some(local) if l.choca(self.id(), &local, true) => return Err(Errno::EADDRINUSE),
            Some(_) => {}
        }
        l.s(self.id())?.fase = Fase::Escuchando { cupo: nuevo_cupo, lista: VecDeque::new() };
        Ok(())
    }

    fn aceptar(&self, h: &Hilo, espera: bool) -> Res<(Box<dyn Protocolo>, Vec<u8>)> {
        if !self.flujo() {
            return Err(Errno::EOPNOTSUPP);
        }
        let plazo = self.comun.op.tomar().plazo_recibir;
        let (comun, remoto) = bloquear(h, &self.comun.cola, ev::LECTURA, espera, plazo, || {
            let mut l = self.red.lazo.tomar();
            let una = match l.s(self.id()).map(|s| &mut s.fase) {
                Ok(Fase::Escuchando { lista, .. }) => lista.pop_front()?,
                _ => return Some(Err(Errno::EINVAL)),
            };
            // Hay lugar para otra que esperaba.
            l.reintentar();
            Some(l.s(una).map(|s| (s.comun.clone(), s.remoto)))
        })?;
        let nombre = direcciones::escribir(self.v6, &remoto.unwrap_or_else(|| direcciones::ninguna(self.v6, 0)));
        Ok((Box::new(Aislado { comun, red: self.red.clone(), v6: self.v6 }), nombre))
    }

    fn conectar(&self, h: &Hilo, dir: &[u8], espera: bool) -> Res<()> {
        // `AF_UNSPEC` deshace lo que hubiera.
        if direcciones::familia(dir)? == 0 {
            self.red.lazo.tomar().soltar(self.id(), true);
            return Ok(());
        }
        let solo_v6 = self.con(|s| match s.fase {
            _ if !self.flujo() => Ok(s.solo_v6),
            Fase::Libre => Ok(s.solo_v6),
            Fase::Conectando => Err(Errno::EALREADY),
            _ => Err(Errno::EISCONN),
        })?;
        let solo_v6 = match solo_v6 {
            Err(Errno::EALREADY) if espera => return self.esperar_conexion(h, true),
            otro => otro?,
        };
        let destino = direcciones::destino(self.v6, solo_v6, dir)?;
        {
            let mut l = self.red.lazo.tomar();
            let origen = l.origen_hacia(destino.ip)?;
            if destino.puerto == 0 && self.flujo() {
                return Err(Errno::ECONNREFUSED);
            }
            let local = l.preparar_salida(self.id(), origen)?;
            let s = l.s(self.id())?;
            s.local = Some(local);
            s.remoto = Some(destino);
            if !self.flujo() {
                // Lo que ya había llegado de otros se descarta.
                s.datagramas.retain(|d| (d.remoto.ip, d.remoto.puerto) == (destino.ip, destino.puerto));
                s.bytes = s.datagramas.iter().map(|d| d.datos.len()).sum();
                return Ok(());
            }
            s.comun.tomar_error();
            s.fase = Fase::Conectando;
            match l.completar(self.id()) {
                Some(Ok(())) => return Ok(()),
                Some(Err(e)) => {
                    let s = l.s(self.id())?;
                    s.fase = Fase::Libre;
                    s.remoto = None;
                    return Err(e);
                }
                None => {}
            }
        }
        self.esperar_conexion(h, espera).map_err(|e| if e == Errno::EAGAIN { Errno::EINPROGRESS } else { e })
    }

    fn apagar(&self, _h: &Hilo, como: i32) -> Res<()> {
        let (lee, escribe) = (como != 1, como != 0);
        let mut l = self.red.lazo.tomar();
        let s = l.s(self.id())?;
        let conectado = s.remoto.is_some();
        let par = match s.fase {
            Fase::Conectada { par } => par,
            Fase::Escuchando { .. } | Fase::Conectando => {
                if lee || !s.escuchando() {
                    l.soltar(self.id(), true);
                    self.comun.cola.despertar(ev::TODOS);
                }
                return Ok(());
            }
            Fase::Libre if self.flujo() => return Err(Errno::ENOTCONN),
            Fase::Libre => None,
        };
        s.sin_leer |= lee;
        s.sin_escribir |= escribe;
        self.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO | ev::PAR_COLGADO);
        if escribe && let Some(o) = par.and_then(|p| l.sockets.get_mut(&p)) {
            o.fin = true;
            o.comun.cola.despertar(ev::LECTURA | ev::COLGADO | ev::PAR_COLGADO);
        }
        if lee && let Some(o) = par.and_then(|p| l.sockets.get(&p)) {
            // Lo que mande ya no espera lugar.
            o.comun.cola.despertar(ev::ESCRITURA);
        }
        if conectado { Ok(()) } else { Err(Errno::ENOTCONN) }
    }

    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize> {
        if e.banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        if self.flujo() { self.enviar_flujo(h, o, espera) } else { self.enviar_datagrama(o, e) }
    }

    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido> {
        let mirar = banderas & msg::PEEK != 0;
        if banderas & msg::OOB != 0 {
            return Err(if self.flujo() { Errno::EINVAL } else { Errno::EOPNOTSUPP });
        }
        if !self.flujo() {
            return self.recibir_datagrama(h, d, mirar, espera);
        }
        let (plazo, minimo) = {
            let o = self.comun.op.tomar();
            (o.plazo_recibir, o.minimo.max(1) as usize)
        };
        let pedidos = d.restante();
        // Con `MSG_WAITALL` se quiere todo; sin él, lo de `SO_RCVLOWAT`.
        let quiere = if banderas & msg::WAITALL != 0 { pedidos } else { minimo.min(pedidos) };
        let mut hechos = 0;
        loop {
            let maximo = d.restante().min(TROZO);
            let r = bloquear(h, &self.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || {
                self.red.lazo.tomar().sacar(self.id(), maximo, mirar)
            });
            let datos = match r {
                Ok(v) => v,
                Err(_) if hechos > 0 => break,
                Err(e) => return Err(e),
            };
            if datos.is_empty() {
                break;
            }
            // `MSG_TRUNC` en TCP descarta sin copiar.
            hechos += if banderas & msg::TRUNC != 0 { datos.len() } else { d.poner(&datos)? };
            if mirar || hechos >= quiere || banderas & msg::TRUNC != 0 {
                break;
            }
        }
        Ok(Recibido::de(hechos))
    }

    fn nombre_propio(&self) -> Vec<u8> {
        let local = self.con(|s| s.local).ok().flatten();
        direcciones::escribir(self.v6, &local.unwrap_or_else(|| direcciones::ninguna(self.v6, 0)))
    }

    fn nombre_par(&self) -> Res<Vec<u8>> {
        let remoto = self.con(|s| s.remoto.filter(|_| !self.flujo() || matches!(s.fase, Fase::Conectada { .. })))?;
        Ok(direcciones::escribir(self.v6, &remoto.ok_or(Errno::ENOTCONN)?))
    }

    fn opcion(&self, _h: &Hilo, nivel: i32, nombre: i32) -> Option<Res<Vec<u8>>> {
        let entero = |v: i32| Some(Ok(v.to_le_bytes().to_vec()));
        match (nivel, nombre) {
            (sol::TCP, 11) if self.flujo() => Some(self.informacion()),
            (sol::TCP, 2) if self.flujo() => entero(MSS as i32),
            (sol::TCP, 13) if self.flujo() => Some(Ok(b"cubic\0\0\0\0\0\0\0\0\0\0\0".to_vec())),
            (sol::IPV6, 26) if self.v6 => entero(self.con(|s| i32::from(s.solo_v6)).unwrap_or(0)),
            (sol::IP, 14) => entero(self.red.lazo.tomar().mtu.min(65535) as i32),
            _ => None,
        }
    }

    fn fijar_opcion(&self, _h: &Hilo, nivel: i32, nombre: i32, valor: &[u8]) -> Option<Res<()>> {
        let n = mensajes::entero(valor);
        match (nivel, nombre) {
            (sol::IPV6, 26) if self.v6 => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                let r = self.con(|s| {
                    if s.local.is_some() {
                        return Err(Errno::EINVAL);
                    }
                    s.solo_v6 = v != 0;
                    Ok(())
                });
                Some(r.and_then(|r| r))
            }
            // No hay más interfaz que `lo`.
            (sol::SOCKET, so::BINDTODEVICE) => Some(match valor.split(|b| *b == 0).next().unwrap_or(&[]) {
                b"" | b"lo" => Ok(()),
                _ => Err(Errno::ENODEV),
            }),
            (sol::SOCKET, so::BINDTOIFINDEX) => Some(if matches!(n, Some(0 | 1)) { Ok(()) } else { Err(Errno::ENODEV) }),
            (sol::TCP, 13) if self.flujo() => Some(match valor.split(|b| *b == 0).next() {
                Some(b"cubic") => Ok(()),
                _ => Err(Errno::ENOENT),
            }),
            (sol::TCP, 31) if self.flujo() => Some(Err(Errno::ENOENT)),
            // `lo` no lleva grupos.
            (sol::IP, 32 | 35 | 36) | (sol::IPV6, 17 | 20 | 21) => Some(Err(Errno::ENODEV)),
            (sol::UDP, 103 | 104) => Some(Err(Errno::ENOPROTOOPT)),
            _ => None,
        }
    }

    fn listo(&self) -> u32 {
        let mut e = if self.comun.hay_error() { ev::ERROR | ev::LECTURA } else { 0 };
        let mut l = self.red.lazo.tomar();
        let Ok(s) = l.s(self.id()) else { return ev::ERROR };
        if !s.flujo() {
            e |= ev::ESCRITURA;
            if !s.datagramas.is_empty() || s.sin_leer {
                e |= ev::LECTURA;
            }
            if s.sin_leer && s.sin_escribir {
                e |= ev::COLGADO;
            }
            return e;
        }
        match &s.fase {
            Fase::Libre => e | ev::ESCRITURA | ev::COLGADO,
            Fase::Conectando => e,
            Fase::Escuchando { lista, .. } => e | if lista.is_empty() { 0 } else { ev::LECTURA },
            Fase::Conectada { par } => {
                if !s.entrada.is_empty() || s.fin || s.sin_leer {
                    e |= ev::LECTURA;
                }
                if s.fin || s.sin_leer {
                    e |= ev::PAR_COLGADO;
                }
                if s.rota || (s.fin || s.sin_leer) && s.sin_escribir {
                    e |= ev::COLGADO;
                }
                let cerrada = s.rota || s.sin_escribir;
                let lugar = par.and_then(|p| l.sockets.get(&p)).is_none_or(|o| o.sin_leer || o.lugar() != 0);
                if cerrada || lugar {
                    e |= ev::ESCRITURA;
                }
                e
            }
        }
    }

    fn escuchando(&self) -> bool {
        self.con(|s| s.escuchando()).unwrap_or(false)
    }

    fn por_leer(&self) -> usize {
        self.con(|s| if s.flujo() { s.entrada.len() } else { s.datagramas.front().map_or(0, |d| d.datos.len()) }).unwrap_or(0)
    }
}

impl Drop for Aislado {
    fn drop(&mut self) {
        let brusco = self.comun.op.tomar().demora == Some(0);
        let mut l = self.red.lazo.tomar();
        l.soltar(self.comun.inodo, brusco);
        l.sockets.remove(&self.comun.inodo);
    }
}
