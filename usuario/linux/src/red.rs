//! Sockets: Internet por el servicio `red`, los locales (`AF_UNIX`) y lo que
//! hace falta de `AF_NETLINK`. Aquí van las llamadas y lo común a todos; cada
//! familia implementa `Protocolo`.
//!
//! Declaración: `docs/declaraciones/linux-red.md`.

mod aislado;
mod filtro;
mod inet;
mod interfaces;
mod mensajes;
mod netlink;
mod textos;
pub mod unix;

pub use textos::{proc_net, resolv_conf};
pub(crate) use aislado::Lazo;
pub use unix::{ConexionInterna, Escucha, crear_nodos_internos, escuchar_interno};

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};

use crate::archivo::{Abierto, Archivo, CambioEstado, Estado, modo, o};
use crate::contexto::contexto;
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar};
use crate::hilo::Hilo;
use crate::procesos::espacios::{self, EspacioRed};
use crate::procesos::landlock;
use crate::senales::{Info, num};
use crate::usuario::{self, Destino, Origen};

use mensajes::{Control, Envio, Recibido};

pub(crate) mod af {
    pub const UNIX: i32 = 1;
    pub const INET: i32 = 2;
    pub const INET6: i32 = 10;
    pub const NETLINK: i32 = 16;
    pub const PACKET: i32 = 17;
}

pub(crate) mod tipo {
    pub const FLUJO: i32 = 1;
    pub const DATAGRAMA: i32 = 2;
    pub const CRUDO: i32 = 3;
    pub const PAQUETES: i32 = 5;
}

/// Niveles y opciones de `setsockopt`.
mod sol {
    pub const SOCKET: i32 = 1;
    pub const IP: i32 = 0;
    pub const TCP: i32 = 6;
    pub const UDP: i32 = 17;
    pub const IPV6: i32 = 41;
    pub const ICMPV6: i32 = 58;
    pub const NETLINK: i32 = 270;
}

mod so {
    pub const DEBUG: i32 = 1;
    pub const REUSEADDR: i32 = 2;
    pub const TYPE: i32 = 3;
    pub const ERROR: i32 = 4;
    pub const DONTROUTE: i32 = 5;
    pub const BROADCAST: i32 = 6;
    pub const SNDBUF: i32 = 7;
    pub const RCVBUF: i32 = 8;
    pub const KEEPALIVE: i32 = 9;
    pub const OOBINLINE: i32 = 10;
    pub const NO_CHECK: i32 = 11;
    pub const PRIORITY: i32 = 12;
    pub const LINGER: i32 = 13;
    pub const BSDCOMPAT: i32 = 14;
    pub const REUSEPORT: i32 = 15;
    pub const PASSCRED: i32 = 16;
    pub const PEERCRED: i32 = 17;
    pub const RCVLOWAT: i32 = 18;
    pub const SNDLOWAT: i32 = 19;
    pub const RCVTIMEO: i32 = 20;
    pub const SNDTIMEO: i32 = 21;
    pub const BINDTODEVICE: i32 = 25;
    pub const ATTACH_FILTER: i32 = 26;
    pub const DETACH_FILTER: i32 = 27;
    pub const PEERNAME: i32 = 28;
    pub const TIMESTAMP: i32 = 29;
    pub const ACCEPTCONN: i32 = 30;
    pub const SNDBUFFORCE: i32 = 32;
    pub const RCVBUFFORCE: i32 = 33;
    pub const PASSSEC: i32 = 34;
    pub const TIMESTAMPNS: i32 = 35;
    pub const MARK: i32 = 36;
    pub const TIMESTAMPING: i32 = 37;
    pub const PROTOCOL: i32 = 38;
    pub const DOMAIN: i32 = 39;
    pub const RXQ_OVFL: i32 = 40;
    pub const LOCK_FILTER: i32 = 44;
    pub const BUSY_POLL: i32 = 46;
    pub const INCOMING_CPU: i32 = 49;
    pub const PEERGROUPS: i32 = 59;
    pub const ZEROCOPY: i32 = 60;
    pub const BINDTOIFINDEX: i32 = 62;
    pub const RCVTIMEO_NUEVO: i32 = 66;
    pub const SNDTIMEO_NUEVO: i32 = 67;
    pub const PASSPIDFD: i32 = 76;
    pub const PEERPIDFD: i32 = 77;
}

mod msg {
    pub const OOB: u32 = 1;
    pub const PEEK: u32 = 2;
    pub const CTRUNC: u32 = 8;
    pub const TRUNC: u32 = 0x20;
    pub const DONTWAIT: u32 = 0x40;
    pub const EOR: u32 = 0x80;
    pub const WAITALL: u32 = 0x100;
    pub const ERRQUEUE: u32 = 0x2000;
    pub const NOSIGNAL: u32 = 0x4000;
    pub const MORE: u32 = 0x8000;
    pub const WAITFORONE: u32 = 0x10000;
    pub const CMSG_CLOEXEC: u32 = 0x4000_0000;
}

/// Lo que se guarda y lo que ocupa como mucho el búfer de un socket si no se pide otra cosa.
const BUFER_PREDETERMINADO: usize = 212_992;
const BUFER_MAXIMO: usize = 4 << 20;

/// Las opciones de `SOL_SOCKET` y las que solo se guardan.
pub(crate) struct Opciones {
    /// `SO_ERROR`: el error pendiente (0 = ninguno).
    pub error: i32,
    pub plazo_recibir: Option<Duracion>,
    pub plazo_enviar: Option<Duracion>,
    pub reusar_direccion: bool,
    pub reusar_puerto: bool,
    pub difundir: bool,
    pub vivo: bool,
    pub pasar_cred: bool,
    pub pasar_pidfd: bool,
    /// `SO_LINGER` puesto, con sus segundos.
    pub demora: Option<i32>,
    pub envio: usize,
    pub recepcion: usize,
    pub minimo: i32,
    /// Las demás, por nivel y número, como se pusieron.
    pub otras: BTreeMap<(i32, i32), Vec<u8>>,
}

/// Lo que todo socket tiene.
pub(crate) struct Comun {
    pub inodo: u64,
    pub dominio: i32,
    pub tipo: i32,
    pub protocolo: i32,
    pub uid: u32,
    pub gid: u32,
    pub cola: Cola,
    pub op: Mutex<Opciones>,
    /// Donde estaba el hilo que lo creó, si es local (`procesos::landlock`).
    pub dominio_creador: Mutex<Option<Arc<landlock::Dominio>>>,
    /// `SO_ATTACH_FILTER`, y si `SO_LOCK_FILTER` ya no deja cambiarlo.
    pub filtro: Mutex<(Option<Arc<filtro::Filtro>>, bool)>,
    /// El espacio de red en que se creó; `None` = el de la distribución.
    pub red: Mutex<Option<Arc<EspacioRed>>>,
}

static INODOS: AtomicU64 = AtomicU64::new(1000);

impl Comun {
    pub fn nuevo(dominio: i32, tipo: i32, protocolo: i32, uid: u32, gid: u32) -> Arc<Comun> {
        Arc::new(Comun {
            inodo: INODOS.fetch_add(1, Ordering::Relaxed),
            dominio,
            tipo,
            protocolo,
            uid,
            gid,
            cola: Cola::nueva(),
            op: Mutex::new(Opciones {
                error: 0,
                plazo_recibir: None,
                plazo_enviar: None,
                reusar_direccion: false,
                reusar_puerto: false,
                difundir: false,
                vivo: false,
                pasar_cred: false,
                pasar_pidfd: false,
                demora: None,
                envio: BUFER_PREDETERMINADO,
                recepcion: BUFER_PREDETERMINADO,
                minimo: 1,
                otras: BTreeMap::new(),
            }),
            dominio_creador: Mutex::new(None),
            filtro: Mutex::new((None, false)),
            red: Mutex::new(None),
        })
    }

    pub fn red(&self) -> Option<Arc<EspacioRed>> {
        self.red.tomar().clone()
    }

    /// Otro igual (para una conexión aceptada), con las opciones heredadas.
    pub fn heredar(&self) -> Arc<Comun> {
        let nuevo = Comun::nuevo(self.dominio, self.tipo, self.protocolo, self.uid, self.gid);
        {
            let viejas = self.op.tomar();
            let (envio, recepcion, vivo, demora, pasar_cred, otras) =
                (viejas.envio, viejas.recepcion, viejas.vivo, viejas.demora, viejas.pasar_cred, viejas.otras.clone());
            drop(viejas);
            let mut n = nuevo.op.tomar();
            n.envio = envio;
            n.recepcion = recepcion;
            n.vivo = vivo;
            n.demora = demora;
            n.pasar_cred = pasar_cred;
            n.otras = otras;
        }
        *nuevo.red.tomar() = self.red();
        nuevo
    }

    /// Pasa un mensaje que llega por el filtro. `cabecera` va delante para el
    /// filtro y no se entrega. `false` = se descarta.
    pub fn filtrar(&self, cabecera: &[u8], datos: &mut Vec<u8>) -> bool {
        let Some(f) = self.filtro.tomar().0.clone() else { return true };
        let n = if cabecera.is_empty() {
            f.correr(datos)
        } else {
            let mut todo = cabecera.to_vec();
            todo.extend_from_slice(datos);
            f.correr(&todo)
        };
        if n != 0 {
            datos.truncate(n.saturating_sub(cabecera.len()));
        }
        n != 0
    }

    /// Una opción guardada que es un entero (o un byte).
    pub fn entero(&self, nivel: i32, nombre: i32, defecto: i32) -> i32 {
        match self.op.tomar().otras.get(&(nivel, nombre)) {
            Some(v) => mensajes::entero(v).unwrap_or(defecto),
            None => defecto,
        }
    }

    pub fn poner_error(&self, e: Errno) {
        self.op.tomar().error = e.0;
    }

    /// Saca el error pendiente.
    pub fn tomar_error(&self) -> Option<Errno> {
        let e = core::mem::take(&mut self.op.tomar().error);
        (e != 0).then_some(Errno(e))
    }

    pub fn hay_error(&self) -> bool {
        self.op.tomar().error != 0
    }
}

/// Lo que cada familia hace con un socket. Cerrar es soltarlo.
pub(crate) trait Protocolo: Send + Sync + Any {
    fn comun(&self) -> &Arc<Comun>;
    fn ligar(&self, _h: &Hilo, _dir: &[u8]) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    fn escuchar(&self, _h: &Hilo, _cola: i32) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    /// El socket aceptado y el nombre del otro extremo.
    fn aceptar(&self, _h: &Hilo, _espera: bool) -> Res<(Box<dyn Protocolo>, Vec<u8>)> {
        Err(Errno::EOPNOTSUPP)
    }
    fn conectar(&self, _h: &Hilo, _dir: &[u8], _espera: bool) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    fn apagar(&self, _h: &Hilo, _como: i32) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize>;
    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido>;
    fn nombre_propio(&self) -> Vec<u8>;
    fn nombre_par(&self) -> Res<Vec<u8>> {
        Err(Errno::ENOTCONN)
    }
    /// Las opciones propias; `None` = que las atienda lo común.
    fn opcion(&self, _h: &Hilo, _nivel: i32, _nombre: i32) -> Option<Res<Vec<u8>>> {
        None
    }
    fn fijar_opcion(&self, _h: &Hilo, _nivel: i32, _nombre: i32, _valor: &[u8]) -> Option<Res<()>> {
        None
    }
    fn listo(&self) -> u32;
    fn escuchando(&self) -> bool {
        false
    }
    /// `SIOCINQ`.
    fn por_leer(&self) -> usize {
        0
    }
    /// `SIOCOUTQ`.
    fn por_enviar(&self) -> usize {
        0
    }
}

/// Una fila de `/proc/net`.
pub(crate) enum Fila {
    /// `envio` y `recepcion` son los topes de los búferes; `conexion`, el número
    /// de la conexión en el servicio, si la tiene.
    Tcp { v6: bool, local: ::red::DirSocket, remoto: Option<::red::DirSocket>, estado: u8, tx: usize, rx: usize, uid: u32, inodo: u64, envio: usize, recepcion: usize, conexion: Option<u32> },
    Udp { v6: bool, local: ::red::DirSocket, remoto: Option<::red::DirSocket>, rx: usize, uid: u32, inodo: u64, envio: usize, recepcion: usize },
    Unix(FilaUnix),
    Netlink { protocolo: i32, puerto: u32, grupos: u64, rx: usize, inodo: u64 },
}

/// Un socket local, como lo cuentan `/proc/net/unix` y `sock_diag`.
pub(crate) struct FilaUnix {
    pub tipo: i32,
    pub escuchando: bool,
    pub conectado: bool,
    pub ruta: Vec<u8>,
    pub inodo: u64,
    pub uid: u32,
    /// El inodo del otro extremo (0 = no hay).
    pub par: u64,
    /// Bytes por leer, o conexiones que esperan si escucha.
    pub rx: usize,
    /// Bytes mandados que el otro no leyó, o cuántas caben si escucha.
    pub tx: usize,
    /// Los inodos de quienes esperan ser aceptados.
    pub esperan: Vec<u64>,
    /// `RCV_SHUTDOWN` (1) y `SEND_SHUTDOWN` (2).
    pub apagado: u8,
    pub envio: usize,
    pub recepcion: usize,
}

pub(crate) trait Listable: Send + Sync {
    fn comun(&self) -> &Arc<Comun>;
    fn fila(&self) -> Option<Fila>;
}

static TODOS: Mutex<Vec<Weak<dyn Listable>>> = Mutex::new(Vec::new());

pub(crate) fn anotar(s: Weak<dyn Listable>) {
    let mut t = TODOS.tomar();
    if t.len() == t.capacity() {
        t.retain(|w| w.strong_count() != 0);
    }
    t.push(s);
}

/// El mismo espacio de red.
pub(crate) fn misma_red(a: Option<&Arc<EspacioRed>>, b: Option<&Arc<EspacioRed>>) -> bool {
    a.map(|e| e.numero) == b.map(|e| e.numero)
}

/// Los sockets del espacio de red `red`.
pub(crate) fn filas(red: Option<&Arc<EspacioRed>>) -> Vec<Fila> {
    let vivos: Vec<Arc<dyn Listable>> = TODOS.tomar().iter().filter_map(Weak::upgrade).collect();
    let mut salida: Vec<Fila> = vivos.iter().filter(|s| misma_red(s.comun().red().as_ref(), red)).filter_map(|s| s.fila()).collect();
    if let Some(e) = red {
        salida.extend(e.lazo.tomar().filas());
    }
    salida
}

/// La conexión propia con `red`; `None` = esa pieza no corre.
pub(crate) fn cliente() -> Option<Arc<::red::Cliente>> {
    static CLIENTE: Mutex<Option<Arc<::red::Cliente>>> = Mutex::new(None);
    let mut c = CLIENTE.tomar();
    if c.is_none() {
        let canal = contexto().red.as_ref()?;
        match canal.duplicar_igual() {
            Ok(m) => *c = Some(Arc::new(::red::Cliente::nuevo(biblioteca::Canal::desde_manija(m)))),
            Err(e) => biblioteca::eprintln!("linux: no se pudo duplicar la conexión con red: {} ({:?})", e.nombre(), e),
        }
    }
    c.clone()
}

/// El error de Linux de cada fallo del servicio.
pub(crate) fn errno_de(e: ::red::ErrorRed) -> Errno {
    use ::red::ErrorRed as E;
    use biblioteca::Error;
    match e {
        E::Sistema(Error::ParCerrado) => Errno::ENETDOWN,
        E::Sistema(Error::YaExiste) => Errno::EADDRINUSE,
        E::Sistema(Error::NoEncontrado) => Errno::EADDRNOTAVAIL,
        E::Sistema(Error::DebeEsperar) => Errno::EAGAIN,
        E::Sistema(Error::SinRecursos) => Errno::ENOBUFS,
        E::Sistema(Error::NoSoportado) => Errno::EOPNOTSUPP,
        E::Sistema(e) => e.into(),
        E::SinRuta | E::SinEnlace | E::SinDireccion | E::SinIpv6 => Errno::ENETUNREACH,
        E::ArpSinRespuesta | E::Inalcanzable => Errno::EHOSTUNREACH,
        E::SinRespuesta | E::TiempoAgotado | E::PlazoVencido => Errno::ETIMEDOUT,
        E::PuertoOcupado => Errno::EADDRINUSE,
        E::SocketInexistente | E::Cerrada => Errno::EPIPE,
        E::InterfazInexistente => Errno::ENODEV,
        E::DatagramaGrande => Errno::EMSGSIZE,
        E::ColaLlena | E::Limite => Errno::ENOBUFS,
        E::FalloDeEnvio | E::Dhcp6Fallo | E::Formato => Errno::EIO,
        E::ConexionRechazada | E::PuertoInalcanzable => Errno::ECONNREFUSED,
        E::ConexionReiniciada => Errno::ECONNRESET,
        E::EstadoInvalido | E::FamiliaIncompatible | E::FaltaAmbito => Errno::EINVAL,
        E::FamiliaNoSoportada => Errno::EAFNOSUPPORT,
        E::SinPuertos => Errno::EADDRNOTAVAIL,
        E::Otro(_) => Errno::EIO,
    }
}

/// Intenta `f`; si no da nada y se puede esperar, duerme en `cola` hasta que dé.
/// Con plazo (`SO_RCVTIMEO`/`SO_SNDTIMEO`), vencerlo es `EAGAIN` y una señal no
/// repite la llamada.
pub(crate) fn bloquear<T>(
    h: &Hilo,
    cola: &Cola,
    eventos: u32,
    espera: bool,
    plazo: Option<Duracion>,
    mut f: impl FnMut() -> Option<Res<T>>,
) -> Res<T> {
    if let Some(r) = f() {
        return r;
    }
    if !espera {
        return Err(Errno::EAGAIN);
    }
    let limite = plazo.map(|d| Instante::ahora().mas(d));
    // Lo que devuelve `f` va envuelto para no confundirlo con lo de la espera.
    match esperar(h, &[(cola, eventos)], limite, || f().map(Ok)) {
        Ok(r) => r,
        Err(Errno::ETIMEDOUT) => Err(Errno::EAGAIN),
        Err(Errno::REINICIAR) if plazo.is_some() => Err(Errno::EINTR),
        Err(e) => Err(e),
    }
}

/// `SIGPIPE` al hilo que escribió en una conexión rota.
fn tubo_roto(h: &Hilo) {
    if let Some(yo) = crate::proceso::TABLA.hilo(h.tid) {
        // Si el hilo ya está terminando, no hay a quién avisar.
        let _ = crate::senales::a_hilo(&yo, Info::del_sistema(num::PIPE));
    }
}

/// Un socket abierto.
pub(crate) struct Socket {
    pub p: Box<dyn Protocolo>,
}

impl Socket {
    fn enviar_con_senal(&self, h: &Hilo, origen: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize> {
        if let Some(dir) = e.destino.as_deref().filter(|_| self.p.comun().tipo == tipo::DATAGRAMA) {
            landlock::al_salir(h, self.p.comun(), dir, || self.p.nombre_propio())?;
        }
        let r = self.p.enviar(h, origen, e, espera);
        if r == Err(Errno::EPIPE) && self.p.comun().tipo == tipo::FLUJO && e.banderas & msg::NOSIGNAL == 0 {
            tubo_roto(h);
        }
        r
    }
}

impl Archivo for Socket {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        // Un `read` de 0 bytes no consume un datagrama.
        if d.restante() == 0 {
            return Ok(0);
        }
        // Lo que venga de control se descarta, como en Linux.
        self.p.recibir(h, d, 0, espera).map(|r| r.n)
    }

    fn escribir(&self, h: &Hilo, _posicion: u64, origen: &mut Origen<'_>, espera: bool) -> Res<usize> {
        self.enviar_con_senal(h, origen, &mut Envio::default(), espera)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        let c = self.p.comun();
        Ok(Estado {
            aparato: 8,
            nodo: c.inodo,
            modo: modo::SOCKET | 0o777,
            enlaces: 1,
            dueno: c.uid,
            grupo: c.gid,
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        self.p.listo()
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.p.comun().cola]
    }

    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        const FIONREAD: u32 = 0x541b;
        const TIOCOUTQ: u32 = 0x5411;
        match orden {
            FIONREAD | TIOCOUTQ => {
                if self.p.escuchando() {
                    return Err(Errno::EINVAL);
                }
                let n = if orden == FIONREAD { self.p.por_leer() } else { self.p.por_enviar() };
                usuario::escribir(argumento, &(n.min(i32::MAX as usize) as i32))?;
                Ok(0)
            }
            _ => interfaces::control(h, self.p.comun().red().as_ref(), orden, argumento),
        }
    }

    fn cambiar(&self, _h: &Hilo, _c: &CambioEstado) -> Res<()> {
        Ok(())
    }

    fn nombre(&self) -> String {
        format!("socket:[{}]", self.p.comun().inodo)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let fd = a[0] as i32;
    match n {
        41 => socket(h, a[0] as i32, a[1] as u32, a[2] as i32),
        42 => {
            let dir = mensajes::leer_direccion(a[1], a[2])?;
            let abierto = h.descriptores().obtener(fd)?;
            let p = &socket_de(&abierto)?.p;
            landlock::al_salir(h, p.comun(), &dir, || p.nombre_propio())?;
            p.conectar(h, &dir, abierto.espera()).map(|()| 0)
        }
        43 => aceptar(h, fd, a[1], a[2], 0),
        288 => aceptar(h, fd, a[1], a[2], a[3] as u32),
        44 => {
            let abierto = h.descriptores().obtener(fd)?;
            let s = socket_de(&abierto)?;
            let banderas = a[3] as u32;
            let mut origen = Origen::programa(a[1], a[2] as usize)?;
            let destino = if a[4] != 0 { Some(mensajes::leer_direccion(a[4], a[5])?) } else { None };
            let mut e = Envio { destino, control: Vec::new(), banderas };
            let espera = abierto.espera() && banderas & msg::DONTWAIT == 0;
            s.enviar_con_senal(h, &mut origen, &mut e, espera).map(|n| n as i64)
        }
        45 => {
            let abierto = h.descriptores().obtener(fd)?;
            let s = socket_de(&abierto)?;
            let banderas = a[3] as u32;
            let mut destino = Destino::programa(a[1], a[2] as usize)?;
            let espera = abierto.espera() && banderas & msg::DONTWAIT == 0;
            let r = s.p.recibir(h, &mut destino, banderas, espera)?;
            if a[4] != 0 {
                mensajes::escribir_direccion(a[4], a[5], r.nombre.as_deref().unwrap_or(&[]))?;
            }
            Ok(r.devuelto(banderas))
        }
        46 => {
            let abierto = h.descriptores().obtener(fd)?;
            enviar_mensaje(h, &abierto, a[1], a[2] as u32)
        }
        47 => {
            let abierto = h.descriptores().obtener(fd)?;
            recibir_mensaje(h, &abierto, a[1], a[2] as u32)
        }
        48 => {
            let como = a[1] as i32;
            let abierto = h.descriptores().obtener(fd)?;
            let s = socket_de(&abierto)?;
            if !(0..=2).contains(&como) {
                return Err(Errno::EINVAL);
            }
            s.p.apagar(h, como).map(|()| 0)
        }
        49 => {
            let dir = mensajes::leer_direccion(a[1], a[2])?;
            let abierto = h.descriptores().obtener(fd)?;
            let p = &socket_de(&abierto)?.p;
            landlock::al_ligar(h, p.comun(), &dir)?;
            p.ligar(h, &dir).map(|()| 0)
        }
        50 => {
            let abierto = h.descriptores().obtener(fd)?;
            socket_de(&abierto)?.p.escuchar(h, a[1] as i32).map(|()| 0)
        }
        51 => {
            let abierto = h.descriptores().obtener(fd)?;
            mensajes::escribir_direccion(a[1], a[2], &socket_de(&abierto)?.p.nombre_propio())?;
            Ok(0)
        }
        52 => {
            let abierto = h.descriptores().obtener(fd)?;
            mensajes::escribir_direccion(a[1], a[2], &socket_de(&abierto)?.p.nombre_par()?)?;
            Ok(0)
        }
        53 => par(h, a[0] as i32, a[1] as u32, a[2] as i32, a[3]),
        54 => {
            let abierto = h.descriptores().obtener(fd)?;
            let s = socket_de(&abierto)?;
            let largo = a[4] as i32;
            if largo < 0 {
                return Err(Errno::EINVAL);
            }
            let mut valor = alloc::vec![0u8; (largo as usize).min(4096)];
            usuario::leer_bytes(a[3], &mut valor)?;
            fijar_opcion(h, s, a[1] as i32, a[2] as i32, &valor).map(|()| 0)
        }
        55 => {
            let abierto = h.descriptores().obtener(fd)?;
            let s = socket_de(&abierto)?;
            let largo: i32 = usuario::leer(a[4])?;
            let largo = usize::try_from(largo).map_err(|_| Errno::EINVAL)?;
            let v = opcion(h, s, a[1] as i32, a[2] as i32)?;
            let n = v.len().min(largo);
            usuario::escribir_bytes(a[3], &v[..n])?;
            usuario::escribir(a[4], &(n as i32))?;
            Ok(0)
        }
        299 => recibir_varios(h, fd, a[1], a[2] as u32, a[3] as u32, a[4]),
        307 => enviar_varios(h, fd, a[1], a[2] as u32, a[3] as u32),
        _ => Err(Errno::ENOSYS),
    }
}

fn socket_de(a: &Abierto) -> Res<&Socket> {
    if a.banderas() & o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    a.archivo.como_cualquiera().downcast_ref::<Socket>().ok_or(Errno::ENOTSOCK)
}

/// Un socket en palabras, para `procesos::informe`; `None` = no es un socket.
pub(crate) fn describir(a: &Abierto) -> Option<String> {
    let s = a.archivo.como_cualquiera().downcast_ref::<Socket>()?;
    let c = s.p.comun();
    let clase = match c.dominio {
        af::UNIX => "socket local",
        af::NETLINK => "netlink",
        _ => "socket de Internet",
    };
    let ruta = |v: &[u8]| {
        let v = v.get(2..).filter(|_| c.dominio == af::UNIX)?;
        let t: String = String::from_utf8_lossy(v).chars().map(|x| if x == '\0' { '@' } else { x }).collect();
        (!t.is_empty()).then_some(t)
    };
    if let Some(r) = s.p.nombre_par().ok().and_then(|v| ruta(&v)) {
        return Some(format!("{} con {}", clase, r));
    }
    Some(match ruta(&s.p.nombre_propio()) {
        Some(r) => format!("{} en {}", clase, r),
        None => format!("{} [{}]", clase, c.inodo),
    })
}

/// Pone en la tabla un socket nuevo con las banderas de `socket` o `accept4`.
fn instalar(h: &Hilo, p: Box<dyn Protocolo>, banderas: u32) -> Res<i32> {
    let estado = o::LEER_ESCRIBIR | banderas & o::SIN_ESPERAR;
    let abierto = Abierto::nuevo(Arc::new(Socket { p }), estado, None);
    let limite = h.proceso.limites.tomar().0[crate::sistema::limite::DESCRIPTORES].0;
    h.descriptores().poner(abierto, banderas & o::CERRAR_AL_EJECUTAR != 0, 0, limite)
}

/// Separa el tipo de sus banderas.
fn partir_tipo(tipo: u32) -> Res<(i32, u32)> {
    let banderas = tipo & !0xf;
    if banderas & !(o::SIN_ESPERAR | o::CERRAR_AL_EJECUTAR) != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(((tipo & 0xf) as i32, banderas))
}

fn crear(h: &Hilo, dominio: i32, clase: i32, protocolo: i32) -> Res<Box<dyn Protocolo>> {
    let aparte = espacios::red(h);
    let p = crear_en(h, aparte.clone(), dominio, clase, protocolo)?;
    *p.comun().red.tomar() = aparte;
    Ok(p)
}

fn crear_en(h: &Hilo, aparte: Option<Arc<EspacioRed>>, dominio: i32, clase: i32, protocolo: i32) -> Res<Box<dyn Protocolo>> {
    let c = h.credenciales();
    match dominio {
        af::UNIX => {
            if protocolo != 0 && protocolo != af::UNIX {
                return Err(Errno::EPROTONOSUPPORT);
            }
            let clase = if clase == tipo::CRUDO { tipo::DATAGRAMA } else { clase };
            if !matches!(clase, tipo::FLUJO | tipo::DATAGRAMA | tipo::PAQUETES) {
                return Err(Errno::ESOCKTNOSUPPORT);
            }
            Ok(Box::new(unix::SocketUnix::nuevo(h, Comun::nuevo(dominio, clase, 0, c.fsuid, c.fsgid))))
        }
        af::INET | af::INET6 => match aparte {
            Some(e) => aislado::crear(e, dominio, clase, protocolo, c.fsuid, c.fsgid),
            None => inet::crear(dominio, clase, protocolo, c.fsuid, c.fsgid),
        },
        af::NETLINK => {
            if !matches!(clase, tipo::CRUDO | tipo::DATAGRAMA) {
                return Err(Errno::ESOCKTNOSUPPORT);
            }
            netlink::crear(Comun::nuevo(dominio, clase, protocolo, c.fsuid, c.fsgid))
        }
        // Sin `CAP_NET_RAW` no hay sockets de paquetes.
        af::PACKET => Err(Errno::EPERM),
        _ => Err(Errno::EAFNOSUPPORT),
    }
}

fn socket(h: &Hilo, dominio: i32, tipo: u32, protocolo: i32) -> Res {
    let (clase, banderas) = partir_tipo(tipo)?;
    let p = crear(h, dominio, clase, protocolo)?;
    instalar(h, p, banderas).map(i64::from)
}

fn par(h: &Hilo, dominio: i32, tipo: u32, protocolo: i32, salida: u64) -> Res {
    let (clase, banderas) = partir_tipo(tipo)?;
    if dominio != af::UNIX {
        return Err(Errno::EOPNOTSUPP);
    }
    if protocolo != 0 && protocolo != af::UNIX {
        return Err(Errno::EPROTONOSUPPORT);
    }
    let clase = if clase == tipo::CRUDO { tipo::DATAGRAMA } else { clase };
    if !matches!(clase, tipo::FLUJO | tipo::DATAGRAMA | tipo::PAQUETES) {
        return Err(Errno::ESOCKTNOSUPPORT);
    }
    let c = h.credenciales();
    let comun = || {
        let nuevo = Comun::nuevo(dominio, clase, 0, c.fsuid, c.fsgid);
        *nuevo.red.tomar() = espacios::red(h);
        nuevo
    };
    let (a, b) = unix::par(h, comun(), comun());
    let uno = instalar(h, Box::new(a), banderas)?;
    let dos = match instalar(h, Box::new(b), banderas) {
        Ok(d) => d,
        Err(e) => {
            let _ = h.descriptores().cerrar(h, uno);
            return Err(e);
        }
    };
    if let Err(e) = usuario::escribir(salida, &[uno, dos]) {
        let _ = h.descriptores().cerrar(h, uno);
        let _ = h.descriptores().cerrar(h, dos);
        return Err(e);
    }
    Ok(0)
}

fn aceptar(h: &Hilo, fd: i32, dir: u64, largo: u64, banderas: u32) -> Res {
    if banderas & !(o::SIN_ESPERAR | o::CERRAR_AL_EJECUTAR) != 0 {
        return Err(Errno::EINVAL);
    }
    let abierto = h.descriptores().obtener(fd)?;
    let (p, nombre) = socket_de(&abierto)?.p.aceptar(h, abierto.espera())?;
    let nuevo = instalar(h, p, banderas)?;
    if dir != 0
        && let Err(e) = mensajes::escribir_direccion(dir, largo, &nombre)
    {
        let _ = h.descriptores().cerrar(h, nuevo);
        return Err(e);
    }
    Ok(i64::from(nuevo))
}

fn enviar_mensaje(h: &Hilo, abierto: &Abierto, dir: u64, banderas: u32) -> Res {
    let s = socket_de(abierto)?;
    let m = mensajes::Cabecera::leer(dir)?;
    let tramos = m.tramos()?;
    let mut origen = Origen::tramos(&tramos);
    let destino = if m.nombre != 0 && m.largo_nombre != 0 { Some(mensajes::leer_direccion(m.nombre, u64::from(m.largo_nombre))?) } else { None };
    let control = mensajes::leer_control(h, m.control, m.largo_control)?;
    let mut e = Envio { destino, control, banderas };
    let espera = abierto.espera() && banderas & msg::DONTWAIT == 0;
    s.enviar_con_senal(h, &mut origen, &mut e, espera).map(|n| n as i64)
}

fn recibir_mensaje(h: &Hilo, abierto: &Abierto, dir: u64, banderas: u32) -> Res {
    let s = socket_de(abierto)?;
    let m = mensajes::Cabecera::leer(dir)?;
    let tramos = m.tramos()?;
    let mut destino = Destino::tramos(&tramos);
    if banderas & msg::ERRQUEUE != 0 {
        // Los errores llegan por `SO_ERROR`; la cola de errores está vacía.
        return Err(Errno::EAGAIN);
    }
    let espera = abierto.espera() && banderas & msg::DONTWAIT == 0;
    let mut r = s.p.recibir(h, &mut destino, banderas, espera)?;
    if m.nombre != 0 {
        let nombre = r.nombre.as_deref().unwrap_or(&[]);
        let n = nombre.len().min(m.largo_nombre as usize);
        usuario::escribir_bytes(m.nombre, &nombre[..n])?;
        usuario::escribir(dir + 8, &(nombre.len() as u32))?;
    }
    let control: Vec<Control> = core::mem::take(&mut r.control);
    let (usado, cortado) = mensajes::escribir_control(h, m.control, m.largo_control, control, banderas & msg::CMSG_CLOEXEC != 0)?;
    usuario::escribir(dir + 40, &(usado as u64))?;
    let salida = r.banderas | if cortado { msg::CTRUNC } else { 0 } | banderas & msg::CMSG_CLOEXEC;
    usuario::escribir(dir + 48, &salida)?;
    Ok(r.devuelto(banderas))
}

/// Bytes de `struct mmsghdr`.
const MMSG: u64 = 64;

fn enviar_varios(h: &Hilo, fd: i32, dir: u64, cuantos: u32, banderas: u32) -> Res {
    let abierto = h.descriptores().obtener(fd)?;
    socket_de(&abierto)?;
    let mut hechos = 0;
    for i in 0..u64::from(cuantos.min(1024)) {
        let m = dir.checked_add(i * MMSG).ok_or(Errno::EFAULT)?;
        match enviar_mensaje(h, &abierto, m, banderas) {
            Ok(n) => usuario::escribir(m + 56, &(n as u32))?,
            Err(e) if hechos == 0 => return Err(e),
            Err(_) => break,
        }
        hechos += 1;
    }
    Ok(hechos)
}

fn recibir_varios(h: &Hilo, fd: i32, dir: u64, cuantos: u32, banderas: u32, plazo: u64) -> Res {
    let abierto = h.descriptores().obtener(fd)?;
    socket_de(&abierto)?;
    // El plazo se mira entre mensaje y mensaje, como en Linux.
    let limite = if plazo != 0 {
        let [s, ns]: [i64; 2] = usuario::leer(plazo)?;
        if s < 0 || !(0..1_000_000_000).contains(&ns) {
            return Err(Errno::EINVAL);
        }
        Some(Instante::ahora().mas(Duracion::desde_ns((s as u64).saturating_mul(1_000_000_000).saturating_add(ns as u64))))
    } else {
        None
    };
    let mut hechos = 0;
    let mut extra = 0;
    for i in 0..u64::from(cuantos.min(1024)) {
        let m = dir.checked_add(i * MMSG).ok_or(Errno::EFAULT)?;
        match recibir_mensaje(h, &abierto, m, (banderas & !msg::WAITFORONE) | extra) {
            Ok(n) => usuario::escribir(m + 56, &(n as u32))?,
            Err(e) if hechos == 0 => return Err(e),
            Err(e) => {
                if e != Errno::EAGAIN && e != Errno::REINICIAR && e != Errno::EINTR {
                    socket_de(&abierto)?.p.comun().poner_error(e);
                }
                break;
            }
        }
        hechos += 1;
        if banderas & msg::WAITFORONE != 0 {
            extra = msg::DONTWAIT;
        }
        if limite.is_some_and(|l| l.vencido()) {
            break;
        }
    }
    Ok(hechos)
}

fn duracion_de(valor: &[u8]) -> Res<Option<Duracion>> {
    let (Some(s), Some(us)) = (mensajes::largo(valor, 0), mensajes::largo(valor, 8)) else { return Err(Errno::EINVAL) };
    if !(0..1_000_000).contains(&us) {
        return Err(Errno::EDOM);
    }
    if s < 0 || (s == 0 && us == 0) {
        return Ok(None);
    }
    Ok(Some(Duracion::desde_ns((s as u64).saturating_mul(1_000_000_000).saturating_add(us as u64 * 1000))))
}

fn duracion_a(d: Option<Duracion>) -> Vec<u8> {
    let ns = d.map_or(0, |d| d.como_ns());
    let mut v = ((ns / 1_000_000_000) as i64).to_le_bytes().to_vec();
    v.extend_from_slice(&((ns % 1_000_000_000 / 1000) as i64).to_le_bytes());
    v
}

/// Opciones que afinan algo que aquí no cambia: se guardan y se devuelven, con
/// este valor mientras nadie las ponga. `None` = no existe.
fn afinado(c: &Comun, nivel: i32, nombre: i32) -> Option<i32> {
    let v4 = c.dominio == af::INET;
    let inet = matches!(c.dominio, af::INET | af::INET6);
    let tcp = inet && c.tipo == tipo::FLUJO;
    Some(match (nivel, nombre) {
        (sol::SOCKET, so::DEBUG | so::DONTROUTE | so::OOBINLINE | so::NO_CHECK | so::PRIORITY | so::BSDCOMPAT) => 0,
        (sol::SOCKET, so::PASSSEC | so::MARK | so::TIMESTAMPING | so::RXQ_OVFL | so::BUSY_POLL | so::INCOMING_CPU | so::ZEROCOPY) => 0,
        (sol::SOCKET, so::TIMESTAMP | so::TIMESTAMPNS) => 0,
        (sol::SOCKET, so::SNDLOWAT) => 1,
        // TOS, RECVERR, PKTINFO, MTU_DISCOVER, RECVTTL, RECVTOS, FREEBIND, TRANSPARENT,
        // BIND_ADDRESS_NO_PORT, LOCAL_PORT_RANGE, HDRINCL, RECVOPTS, RETOPTS.
        (sol::IP, 1 | 3 | 6 | 7 | 8 | 11 | 12 | 13 | 15 | 19 | 24 | 51) if inet => 0,
        (sol::IP, 10) if inet => 1,
        (sol::IP, 2) if inet => 64,
        (sol::IP, 33 | 34 | 49) if inet => 1,
        (sol::IPV6, 16) if inet && !v4 => 64,
        (sol::IPV6, 18 | 19 | 29) if inet && !v4 => 1,
        (sol::IPV6, 23) if inet && !v4 => 1,
        (sol::IPV6, 25 | 49 | 51 | 62 | 66 | 67 | 70 | 72) if inet && !v4 => 0,
        (sol::ICMPV6, 1) if inet && !v4 => 0,
        (sol::TCP, 3 | 9 | 10 | 12 | 18 | 23 | 30) if tcp => 0,
        (sol::TCP, 1) if tcp => 0,
        (sol::TCP, 4) if tcp => 7200,
        (sol::TCP, 5) if tcp => 75,
        (sol::TCP, 6) if tcp => 9,
        (sol::TCP, 7) if tcp => 6,
        (sol::TCP, 8) if tcp => 60,
        (sol::TCP, 25) if tcp => -1,
        _ => return None,
    })
}

fn fijar_opcion(h: &Hilo, s: &Socket, nivel: i32, nombre: i32, valor: &[u8]) -> Res<()> {
    if let Some(r) = s.p.fijar_opcion(h, nivel, nombre, valor) {
        return r;
    }
    let c = s.p.comun();
    let entero = || mensajes::entero(valor).ok_or(Errno::EINVAL);
    if nivel == sol::SOCKET {
        match nombre {
            so::RCVTIMEO | so::RCVTIMEO_NUEVO => c.op.tomar().plazo_recibir = duracion_de(valor)?,
            so::SNDTIMEO | so::SNDTIMEO_NUEVO => c.op.tomar().plazo_enviar = duracion_de(valor)?,
            so::REUSEADDR => c.op.tomar().reusar_direccion = entero()? != 0,
            so::REUSEPORT => c.op.tomar().reusar_puerto = entero()? != 0,
            so::BROADCAST => c.op.tomar().difundir = entero()? != 0,
            so::KEEPALIVE => c.op.tomar().vivo = entero()? != 0,
            so::PASSCRED => c.op.tomar().pasar_cred = entero()? != 0,
            so::PASSPIDFD => c.op.tomar().pasar_pidfd = entero()? != 0,
            so::RCVLOWAT => c.op.tomar().minimo = entero()?.max(1),
            so::LINGER => {
                let (Some(puesto), Some(s)) = (mensajes::entero(valor), valor.get(4..).and_then(mensajes::entero)) else {
                    return Err(Errno::EINVAL);
                };
                c.op.tomar().demora = (puesto != 0).then_some(s.max(0));
            }
            // Linux guarda el doble de lo pedido.
            so::SNDBUF | so::SNDBUFFORCE => c.op.tomar().envio = (entero()?.max(0) as usize).saturating_mul(2).clamp(4608, BUFER_MAXIMO),
            so::RCVBUF | so::RCVBUFFORCE => c.op.tomar().recepcion = (entero()?.max(0) as usize).saturating_mul(2).clamp(2304, BUFER_MAXIMO),
            // Los segmentos de TCP los ve el servicio, no la personalidad.
            so::ATTACH_FILTER | so::DETACH_FILTER if matches!(c.dominio, af::INET | af::INET6) && c.tipo == tipo::FLUJO => {
                return Err(Errno::ENOPROTOOPT);
            }
            so::ATTACH_FILTER => {
                let nuevo = filtro::Filtro::leer(valor)?;
                let mut f = c.filtro.tomar();
                if f.1 {
                    return Err(Errno::EPERM);
                }
                f.0 = Some(nuevo);
            }
            so::DETACH_FILTER => {
                let mut f = c.filtro.tomar();
                if f.1 {
                    return Err(Errno::EPERM);
                }
                f.0.take().ok_or(Errno::ENOENT)?;
            }
            so::LOCK_FILTER => {
                let v = entero()? != 0;
                let mut f = c.filtro.tomar();
                if f.1 && !v {
                    return Err(Errno::EPERM);
                }
                f.1 = v;
            }
            _ => return guardar(c, nivel, nombre, valor),
        }
        return Ok(());
    }
    guardar(c, nivel, nombre, valor)
}

fn guardar(c: &Comun, nivel: i32, nombre: i32, valor: &[u8]) -> Res<()> {
    if afinado(c, nivel, nombre).is_none() {
        return Err(Errno::ENOPROTOOPT);
    }
    if valor.is_empty() || valor.len() > 64 {
        return Err(Errno::EINVAL);
    }
    c.op.tomar().otras.insert((nivel, nombre), valor.to_vec());
    Ok(())
}

fn opcion(h: &Hilo, s: &Socket, nivel: i32, nombre: i32) -> Res<Vec<u8>> {
    if let Some(r) = s.p.opcion(h, nivel, nombre) {
        return r;
    }
    let c = s.p.comun();
    let entero = |v: i32| Ok(v.to_le_bytes().to_vec());
    if nivel == sol::SOCKET {
        match nombre {
            so::TYPE => return entero(c.tipo),
            so::DOMAIN => return entero(c.dominio),
            so::PROTOCOL => return entero(c.protocolo),
            so::ERROR => return entero(c.tomar_error().map_or(0, |e| e.0)),
            so::ACCEPTCONN => return entero(i32::from(s.p.escuchando())),
            so::RCVTIMEO | so::RCVTIMEO_NUEVO => return Ok(duracion_a(c.op.tomar().plazo_recibir)),
            so::SNDTIMEO | so::SNDTIMEO_NUEVO => return Ok(duracion_a(c.op.tomar().plazo_enviar)),
            so::REUSEADDR => return entero(i32::from(c.op.tomar().reusar_direccion)),
            so::REUSEPORT => return entero(i32::from(c.op.tomar().reusar_puerto)),
            so::BROADCAST => return entero(i32::from(c.op.tomar().difundir)),
            so::KEEPALIVE => return entero(i32::from(c.op.tomar().vivo)),
            so::PASSCRED => return entero(i32::from(c.op.tomar().pasar_cred)),
            so::PASSPIDFD => return entero(i32::from(c.op.tomar().pasar_pidfd)),
            so::RCVLOWAT => return entero(c.op.tomar().minimo),
            so::SNDBUF => return entero(c.op.tomar().envio.min(i32::MAX as usize) as i32),
            so::RCVBUF => return entero(c.op.tomar().recepcion.min(i32::MAX as usize) as i32),
            so::LINGER => {
                let d = c.op.tomar().demora;
                let mut v = i32::from(d.is_some()).to_le_bytes().to_vec();
                v.extend_from_slice(&d.unwrap_or(0).to_le_bytes());
                return Ok(v);
            }
            so::LOCK_FILTER => return entero(i32::from(c.filtro.tomar().1)),
            so::PEERNAME => return s.p.nombre_par(),
            // Sin módulo de seguridad ni credenciales del otro lado.
            so::PEERCRED => {
                let mut v = 0i32.to_le_bytes().to_vec();
                v.extend_from_slice(&[0xff; 8]);
                return Ok(v);
            }
            _ => {}
        }
    }
    if let Some(v) = c.op.tomar().otras.get(&(nivel, nombre)) {
        return Ok(v.clone());
    }
    entero(afinado(c, nivel, nombre).ok_or(Errno::ENOPROTOOPT)?)
}
