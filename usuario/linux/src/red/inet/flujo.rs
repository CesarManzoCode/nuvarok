//! TCP: conectar, escuchar y mover los bytes.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use biblioteca::interfaz::senales;
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, monotonico, plazo_en};

use ::red::protocolo::{estado_tcp, opcion_tcp, opciones_tcp};
use ::red::trama::DirIp;
use ::red::trama6::es_mapeada_v4;
use ::red::{ConexionTcp, DirSocket, ErrorRed, EscuchaTcp};

use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::Hilo;
use crate::reactor::{Observacion, Observador};
use crate::usuario::{Destino, Origen};

use super::super::mensajes::{self, Envio, Recibido};
use super::super::{Comun, Fila, Listable, Protocolo, anotar, bloquear, cliente, errno_de, msg, so, sol};
use super::direcciones::{self, AF_INET, AF_INET6};
use super::{Pendiente, pedir};

/// Lo más que se mueve por cada mensaje del canal.
const TROZO: usize = 32 * 1024;

struct Lado {
    c: ConexionTcp,
    /// Lo que llegó y no se ha leído.
    buf: VecDeque<u8>,
    /// No llegarán más datos.
    fin: bool,
    /// El error que aún no se dijo.
    error: Option<Errno>,
    /// La conexión ya no sirve.
    rota: bool,
    /// Un envío no cupo: avisar cuando haya lugar.
    lleno: bool,
}

/// Una conexión establecida.
struct Conexion {
    lado: Mutex<Lado>,
    comun: Arc<Comun>,
    obs: Mutex<Option<Observacion>>,
    local: DirSocket,
    remoto: DirSocket,
    id: u32,
}

impl Conexion {
    fn nueva(c: ConexionTcp, comun: Arc<Comun>) -> Res<Arc<Conexion>> {
        let (local, remoto, id) = (c.local(), c.remoto(), c.id());
        let esta = Arc::new(Conexion {
            lado: Mutex::new(Lado { c, buf: VecDeque::new(), fin: false, error: None, rota: false, lleno: false }),
            comun,
            obs: Mutex::new(None),
            local,
            remoto,
            id,
        });
        let quien: Arc<dyn Observador> = esta.clone();
        let o = crate::reactor::observar(
            esta.lado.tomar().c.canal(),
            senales::LEGIBLE | senales::ESCRIBIBLE | senales::PAR_CERRADO,
            &quien,
        )?;
        *esta.obs.tomar() = Some(o);
        esta.bombear();
        Ok(esta)
    }

    /// Pasa lo que llegó al búfer propio, hasta donde quepa. `true` si cambió algo.
    fn bombear(&self) -> bool {
        let limite = self.comun.op.tomar().recepcion;
        let mut l = self.lado.tomar();
        let mut cambio = false;
        let mut trozo = alloc::vec![0u8; 4096];
        while !l.fin && l.buf.len() < limite {
            match l.c.leer(&mut trozo) {
                Ok(0) => {
                    l.fin = true;
                    cambio = true;
                }
                Ok(n) => {
                    l.buf.extend(&trozo[..n]);
                    cambio = true;
                }
                Err(ErrorRed::Sistema(biblioteca::Error::DebeEsperar)) => break,
                Err(ErrorRed::Cerrada) | Err(ErrorRed::Sistema(biblioteca::Error::ParCerrado)) => {
                    l.fin = true;
                    cambio = true;
                }
                Err(e) => {
                    l.error = Some(errno_de(e));
                    l.rota = true;
                    l.fin = true;
                    cambio = true;
                }
            }
        }
        cambio
    }

    /// El canal admite otro mensaje.
    fn hay_lugar(l: &Lado) -> bool {
        l.c.canal().esperar(senales::ESCRIBIBLE | senales::PAR_CERRADO, monotonico()).is_ok()
    }
}

impl Observador for Conexion {
    fn paso(&self, _senales: u32) {
        let mut eventos = 0;
        if self.bombear() {
            eventos |= ev::LECTURA | ev::PAR_COLGADO;
        }
        {
            let mut l = self.lado.tomar();
            if l.error.is_some() {
                eventos |= ev::ERROR | ev::ESCRITURA;
            }
            if l.lleno && Conexion::hay_lugar(&l) {
                l.lleno = false;
                eventos |= ev::ESCRITURA;
            }
        }
        if eventos != 0 {
            self.comun.cola.despertar(eventos);
        }
    }
}

/// Un puerto que escucha. Los sockets que lo comparten (`SO_REUSEPORT`) usan el mismo.
struct Escucha {
    escucha: EscuchaTcp,
    /// Una conexión ya tomada del servicio: así `poll` dice la verdad.
    lista: Mutex<VecDeque<ConexionTcp>>,
    despertar: Mutex<Vec<Weak<Comun>>>,
    obs: Mutex<Option<Observacion>>,
}

impl Escucha {
    fn rellenar(&self) {
        if !self.lista.tomar().is_empty() {
            return;
        }
        let Some(c) = cliente() else { return };
        if let Ok(nueva) = c.aceptar(&self.escucha, Duracion::CERO) {
            self.lista.tomar().push_back(nueva);
            let interesados: Vec<Arc<Comun>> = {
                let mut d = self.despertar.tomar();
                d.retain(|w| w.strong_count() != 0);
                d.iter().filter_map(Weak::upgrade).collect()
            };
            for comun in interesados {
                comun.cola.despertar(ev::LECTURA);
            }
        }
    }
}

impl Drop for Escucha {
    fn drop(&mut self) {
        // Se espera a que el puerto quede libre; si el servicio ya no está, no hay qué liberar.
        if let Some(c) = cliente() {
            let _ = c.soltar_escucha(&self.escucha);
        }
    }
}

impl Observador for Escucha {
    fn paso(&self, _senales: u32) {
        while self.escucha.canal().leer().is_ok() {}
        self.rellenar();
    }
}

enum Fase {
    Libre,
    /// Con la etiqueta de la petición.
    Conectando(u32),
    Conectada(Arc<Conexion>),
    Escuchando(Arc<Escucha>),
}

struct Estado {
    solo_v6: bool,
    /// La dirección a la que se ligó.
    local: Option<DirSocket>,
    /// Con la que se saldría, mientras no se sabe la de verdad.
    origen: Option<DirIp>,
    remoto: Option<DirSocket>,
    fase: Fase,
    sin_leer: bool,
    sin_escribir: bool,
}

pub(super) struct Nucleo {
    comun: Arc<Comun>,
    v6: bool,
    m: Mutex<Estado>,
}

/// Los sockets con puerto ligado, para los choques y el reparto.
static LIGADOS: Mutex<Vec<Weak<Nucleo>>> = Mutex::new(Vec::new());

fn ligados() -> Vec<Arc<Nucleo>> {
    let mut l = LIGADOS.tomar();
    l.retain(|w| w.strong_count() != 0);
    l.iter().filter_map(Weak::upgrade).collect()
}

fn se_tocan(a: &DirSocket, b: &DirSocket, a_solo6: bool, b_solo6: bool) -> bool {
    match (a.ip, b.ip) {
        (DirIp::V4(x), DirIp::V4(y)) => x == y || x == [0; 4] || y == [0; 4],
        (DirIp::V6(x), DirIp::V6(y)) => x == y || x == [0; 16] || y == [0; 16],
        (DirIp::V6(x), DirIp::V4(_)) => x == [0; 16] && !a_solo6,
        (DirIp::V4(_), DirIp::V6(y)) => y == [0; 16] && !b_solo6,
    }
}

impl Listable for Nucleo {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn fila(&self) -> Option<Fila> {
        let m = self.m.tomar();
        let mut local = m.local.unwrap_or_else(|| direcciones::ninguna(self.v6, 0));
        let mut conexion = None;
        let (remoto, estado, rx) = match &m.fase {
            Fase::Libre => return None,
            Fase::Conectando(_) => (m.remoto, 2, 0),
            Fase::Conectada(c) => {
                local = c.local;
                conexion = Some(c.id);
                let l = c.lado.tomar();
                (Some(c.remoto), if l.fin { 8 } else { 1 }, l.buf.len())
            }
            Fase::Escuchando(e) => (None, 10, e.lista.tomar().len()),
        };
        drop(m);
        // Lo que falta por salir lo sabe el servicio: se le pregunta sin candados.
        let tx = conexion.map_or(0, por_salir);
        let (envio, recepcion) = {
            let o = self.comun.op.tomar();
            (o.envio, o.recepcion)
        };
        Some(Fila::Tcp { v6: self.v6, local, remoto, estado, tx, rx, uid: self.comun.uid, inodo: self.comun.inodo, envio, recepcion, conexion })
    }
}

/// Lo escrito en la conexión `id` que el otro aún no confirma.
fn por_salir(id: u32) -> usize {
    cliente().and_then(|x| x.estado_tcp(id).ok()).map_or(0, |i| i.en_vuelo.saturating_add(i.en_cola_envio) as usize)
}

pub(super) struct Tcp {
    n: Arc<Nucleo>,
}

fn nuevo_nucleo(comun: Arc<Comun>, v6: bool, fase: Fase) -> Arc<Nucleo> {
    let n = Arc::new(Nucleo {
        comun,
        v6,
        m: Mutex::new(Estado { solo_v6: false, local: None, origen: None, remoto: None, fase, sin_leer: false, sin_escribir: false }),
    });
    let d: Weak<Nucleo> = Arc::downgrade(&n);
    anotar(d);
    n
}

impl Tcp {
    pub fn nuevo(comun: Arc<Comun>, v6: bool) -> Tcp {
        Tcp { n: nuevo_nucleo(comun, v6, Fase::Libre) }
    }

    fn conexion(&self) -> Option<Arc<Conexion>> {
        match &self.n.m.tomar().fase {
            Fase::Conectada(c) => Some(c.clone()),
            _ => None,
        }
    }

    fn puerto_libre(&self, local: &DirSocket, solo_v6: bool) -> bool {
        let (reusar_dir, reusar_puerto) = {
            let o = self.n.comun.op.tomar();
            (o.reusar_direccion, o.reusar_puerto)
        };
        ligados().iter().filter(|o| !Arc::ptr_eq(o, &self.n)).all(|o| {
            let (otra, otro_solo6, escucha) = {
                let m = o.m.tomar();
                match m.local {
                    Some(l) => (l, m.solo_v6, matches!(m.fase, Fase::Escuchando(_))),
                    None => return true,
                }
            };
            if otra.puerto != local.puerto || !se_tocan(local, &otra, solo_v6, otro_solo6) {
                return true;
            }
            let (su_dir, su_puerto) = {
                let op = o.comun.op.tomar();
                (op.reusar_direccion, op.reusar_puerto)
            };
            reusar_puerto && su_puerto && o.comun.uid == self.n.comun.uid || !escucha && reusar_dir && su_dir
        })
    }

    /// Un puerto efímero sin usar en esta sesión.
    fn elegir_puerto(&self, mut local: DirSocket, solo_v6: bool) -> Res<DirSocket> {
        for _ in 0..512 {
            let mut azar = [0u8; 2];
            biblioteca::llamada::azar_obtener(&mut azar)?;
            local.puerto = 32768 + u16::from_le_bytes(azar) % 28232;
            if self.puerto_libre(&local, solo_v6) {
                return Ok(local);
            }
        }
        Err(Errno::EADDRINUSE)
    }

    fn opciones_de_apertura(&self) -> u32 {
        let mut o = 0;
        if self.n.comun.entero(sol::TCP, 1, 0) != 0 {
            o |= opciones_tcp::SIN_RETRASO;
        }
        if self.n.comun.op.tomar().vivo {
            o |= opciones_tcp::KEEPALIVE;
        }
        o
    }

    /// Lleva a la conexión las opciones que el servicio tiene de verdad.
    fn aplicar(n: &Nucleo, id: u32) {
        let Some(c) = cliente() else { return };
        let (vivo, envio, recepcion) = {
            let o = n.comun.op.tomar();
            (o.vivo, o.envio, o.recepcion)
        };
        let sin_retraso = n.comun.entero(sol::TCP, 1, 0) != 0;
        let (inactivo, intervalo, sondas) =
            (n.comun.entero(sol::TCP, 4, 0), n.comun.entero(sol::TCP, 5, 0), n.comun.entero(sol::TCP, 6, 0));
        // Afinan: si el servicio no las toma, la conexión sigue como está.
        let _ = c.opcion_tcp(id, opcion_tcp::SIN_RETRASO, u32::from(sin_retraso), 0, 0, 0);
        let _ = c.opcion_tcp(id, opcion_tcp::KEEPALIVE, u32::from(vivo), inactivo.max(0) as u32, intervalo.max(0) as u32, sondas.max(0) as u32);
        if envio != super::super::BUFER_PREDETERMINADO {
            let _ = c.opcion_tcp(id, opcion_tcp::BUFER_ENVIO, envio as u32, 0, 0, 0);
        }
        if recepcion != super::super::BUFER_PREDETERMINADO {
            let _ = c.opcion_tcp(id, opcion_tcp::BUFER_RECEPCION, recepcion as u32, 0, 0, 0);
        }
    }

    fn informacion(&self) -> Res<Vec<u8>> {
        let (conexion, fase) = match &self.n.m.tomar().fase {
            Fase::Libre => (None, 7),
            Fase::Conectando(_) => (None, 2),
            Fase::Escuchando(_) => (None, 10),
            Fase::Conectada(c) => (Some(c.id), 1),
        };
        informacion(fase, conexion)
    }
}

/// `struct tcp_info`: el de la conexión `conexion` del servicio; sin ella, solo `fase`.
pub(in crate::red) fn informacion(fase: u8, conexion: Option<u32>) -> Res<Vec<u8>> {
    let mut v = alloc::vec![0u8; 232];
    v[0] = fase;
    if let Some(id) = conexion {
        let i = cliente().ok_or(Errno::ENETDOWN)?.estado_tcp(id);
        match i {
            Ok(i) => {
                v[0] = match i.estado {
                    estado_tcp::ESTABLECIDA => 1,
                    estado_tcp::SYN_ENVIADO => 2,
                    estado_tcp::SYN_RECIBIDO => 3,
                    estado_tcp::FIN_ESPERA_1 => 4,
                    estado_tcp::FIN_ESPERA_2 => 5,
                    estado_tcp::ESPERA_TIEMPO => 6,
                    estado_tcp::ESPERA_CIERRE => 8,
                    estado_tcp::ULTIMO_ACK => 9,
                    estado_tcp::ESCUCHA => 10,
                    estado_tcp::CERRANDO => 11,
                    _ => 7,
                };
                v[5] = i.opciones & 3;
                v[6] = i.escala_envio & 0xf | i.escala_recepcion << 4;
                let mss = i.mss.max(1);
                let mut poner = |d: usize, x: u32| v[d..d + 4].copy_from_slice(&x.to_le_bytes());
                poner(8, i.rto_ms.saturating_mul(1000));
                poner(16, i.mss);
                poner(20, i.mss);
                poner(24, i.en_vuelo / mss);
                poner(60, i.mss + 40);
                poner(68, i.srtt_us);
                poner(72, i.rttvar_us);
                poner(76, i.ssthresh / mss);
                poner(80, i.cwnd / mss);
                poner(84, i.mss);
                poner(96, i.ventana_recepcion);
                poner(100, i.retransmitidos);
                poner(136, i.segmentos_tx as u32);
                poner(140, i.segmentos_rx as u32);
                v[120..128].copy_from_slice(&i.bytes_tx.to_le_bytes());
                v[128..136].copy_from_slice(&i.bytes_rx.to_le_bytes());
            }
            // El servicio ya la soltó.
            Err(_) => v[0] = 7,
        }
    }
    Ok(v)
}

impl Nucleo {
    /// Llegó la respuesta a una conexión pedida.
    pub(super) fn conectado(self: &Arc<Nucleo>, etiqueta: u32, r: Result<ConexionTcp, ErrorRed>) {
        if !matches!(self.m.tomar().fase, Fase::Conectando(e) if e == etiqueta) {
            return;
        }
        let r = r.map_err(errno_de).and_then(|c| Conexion::nueva(c, self.comun.clone()));
        match r {
            Ok(c) => {
                Tcp::aplicar(self, c.id);
                let mut m = self.m.tomar();
                m.local = Some(c.local);
                m.remoto = Some(c.remoto);
                m.fase = Fase::Conectada(c);
                drop(m);
                self.comun.cola.despertar(ev::ESCRITURA);
            }
            Err(e) => {
                self.comun.poner_error(e);
                self.m.tomar().fase = Fase::Libre;
                self.comun.cola.despertar(ev::ESCRITURA | ev::LECTURA | ev::ERROR | ev::COLGADO);
            }
        }
    }

    fn esperar_conexion(&self, h: &Hilo, espera: bool) -> Res<()> {
        let plazo = self.comun.op.tomar().plazo_enviar;
        let r = bloquear(h, &self.comun.cola, ev::ESCRITURA | ev::ERROR, espera, plazo, || match self.m.tomar().fase {
            Fase::Conectando(_) => None,
            _ => Some(Ok(())),
        });
        match r {
            // Venció `SO_SNDTIMEO`: la conexión sigue su camino.
            Err(Errno::EAGAIN) => return Err(Errno::EINPROGRESS),
            r => r?,
        }
        match self.comun.tomar_error() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Protocolo for Tcp {
    fn comun(&self) -> &Arc<Comun> {
        &self.n.comun
    }

    fn ligar(&self, _h: &Hilo, dir: &[u8]) -> Res<()> {
        let v6 = self.n.v6;
        let mut local = direcciones::leer(v6, dir)?;
        if v6 && direcciones::familia(dir)? != AF_INET6 {
            return Err(Errno::EAFNOSUPPORT);
        }
        let solo_v6 = {
            let m = self.n.m.tomar();
            if m.local.is_some() || !matches!(m.fase, Fase::Libre) {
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
        if local.puerto != 0 && local.puerto < 1024 && !_h.credenciales().puede(10) {
            return Err(Errno::EACCES);
        }
        if !direcciones::es_propia(&local) {
            return Err(Errno::EADDRNOTAVAIL);
        }
        let local = if local.puerto == 0 {
            self.elegir_puerto(local, solo_v6)?
        } else if self.puerto_libre(&local, solo_v6) {
            local
        } else {
            return Err(Errno::EADDRINUSE);
        };
        self.n.m.tomar().local = Some(local);
        LIGADOS.tomar().push(Arc::downgrade(&self.n));
        Ok(())
    }

    fn escuchar(&self, _h: &Hilo, cola: i32) -> Res<()> {
        let (local, solo_v6) = {
            let m = self.n.m.tomar();
            match m.fase {
                Fase::Libre => (m.local, m.solo_v6),
                Fase::Escuchando(_) => return Ok(()),
                _ => return Err(Errno::EINVAL),
            }
        };
        let local = match local {
            Some(l) => l,
            None => {
                let l = self.elegir_puerto(direcciones::ninguna(self.n.v6, 0), solo_v6)?;
                LIGADOS.tomar().push(Arc::downgrade(&self.n));
                l
            }
        };
        let compartir = self.n.comun.op.tomar().reusar_puerto;
        let compartida = compartir
            .then(|| {
                ligados().iter().filter(|o| !Arc::ptr_eq(o, &self.n) && o.comun.uid == self.n.comun.uid).find_map(|o| {
                    let m = o.m.tomar();
                    match &m.fase {
                        Fase::Escuchando(e) if m.local == Some(local) => Some(e.clone()),
                        _ => None,
                    }
                })
            })
            .flatten();
        let escucha = match compartida {
            Some(e) => e,
            None => {
                let mut donde = local;
                // Un socket de IPv6 que admite IPv4 atiende las dos familias.
                if self.n.v6 && !solo_v6 && direcciones::sin_especificar(&local) {
                    donde = DirSocket { puerto: local.puerto, ..DirSocket::ambas() };
                }
                let c = cliente().ok_or(Errno::ENETDOWN)?;
                let e = c
                    .escuchar_tcp(donde, cola.clamp(1, 4096) as u32, self.opciones_de_apertura())
                    .map_err(errno_de)?;
                let e = Arc::new(Escucha {
                    escucha: e,
                    lista: Mutex::new(VecDeque::new()),
                    despertar: Mutex::new(Vec::new()),
                    obs: Mutex::new(None),
                });
                let quien: Arc<dyn Observador> = e.clone();
                let o = crate::reactor::observar(e.escucha.canal(), senales::LEGIBLE, &quien)?;
                *e.obs.tomar() = Some(o);
                e
            }
        };
        escucha.despertar.tomar().push(Arc::downgrade(&self.n.comun));
        let mut m = self.n.m.tomar();
        m.local = Some(local);
        m.fase = Fase::Escuchando(escucha);
        Ok(())
    }

    fn aceptar(&self, h: &Hilo, espera: bool) -> Res<(Box<dyn Protocolo>, Vec<u8>)> {
        let escucha = match &self.n.m.tomar().fase {
            Fase::Escuchando(e) => e.clone(),
            _ => return Err(Errno::EINVAL),
        };
        let plazo = self.n.comun.op.tomar().plazo_recibir;
        let c = bloquear(h, &self.n.comun.cola, ev::LECTURA, espera, plazo, || {
            if !matches!(self.n.m.tomar().fase, Fase::Escuchando(_)) {
                return Some(Err(Errno::EINVAL));
            }
            escucha.rellenar();
            let una = escucha.lista.tomar().pop_front();
            una.map(Ok)
        })?;
        escucha.rellenar();
        let comun = self.n.comun.heredar();
        let conexion = Conexion::nueva(c, comun.clone())?;
        let (local, remoto, id) = (conexion.local, conexion.remoto, conexion.id);
        let solo_v6 = self.n.m.tomar().solo_v6;
        let n = nuevo_nucleo(comun, self.n.v6, Fase::Conectada(conexion));
        {
            let mut m = n.m.tomar();
            m.solo_v6 = solo_v6;
            m.local = Some(local);
            m.remoto = Some(remoto);
        }
        Tcp::aplicar(&n, id);
        let nombre = direcciones::escribir(self.n.v6, &remoto);
        Ok((Box::new(Tcp { n }), nombre))
    }

    fn conectar(&self, h: &Hilo, dir: &[u8], espera: bool) -> Res<()> {
        let familia = direcciones::familia(dir)?;
        // `AF_UNSPEC` deshace lo que hubiera.
        if familia == 0 {
            let vieja = {
                let mut m = self.n.m.tomar();
                m.remoto = None;
                core::mem::replace(&mut m.fase, Fase::Libre)
            };
            drop(vieja);
            return Ok(());
        }
        let (local, solo_v6) = {
            let m = self.n.m.tomar();
            match m.fase {
                Fase::Libre => (m.local, m.solo_v6),
                Fase::Conectando(_) if espera => {
                    drop(m);
                    return self.n.esperar_conexion(h, true);
                }
                Fase::Conectando(_) => return Err(Errno::EALREADY),
                _ => return Err(Errno::EISCONN),
            }
        };
        if !matches!(familia, AF_INET | AF_INET6) {
            return Err(Errno::EAFNOSUPPORT);
        }
        let destino = direcciones::destino(self.n.v6, solo_v6, dir)?;
        if destino.puerto == 0 {
            return Err(Errno::ECONNREFUSED);
        }
        if direcciones::es_grupo(destino.ip) || direcciones::es_difusion(destino.ip) {
            return Err(Errno::ENETUNREACH);
        }
        // La dirección con que se saldrá, para `getsockname` mientras conecta.
        let origen = direcciones::origen_hacia(destino)?;
        let remoto_igual = matches!((local.map(|l| l.ip), destino.ip), (Some(DirIp::V4(_)), DirIp::V4(_)) | (Some(DirIp::V6(_)), DirIp::V6(_)));
        let pedido_local = local.map(|l| {
            if remoto_igual { l } else { DirSocket { puerto: l.puerto, ..DirSocket::de_ip(origen, l.puerto) } }
        });
        {
            let mut m = self.n.m.tomar();
            m.remoto = Some(destino);
            m.origen = Some(origen);
            m.fase = Fase::Conectando(0);
        }
        self.n.comun.tomar_error();
        let opciones = self.opciones_de_apertura();
        let n = Arc::downgrade(&self.n);
        // La etiqueta se anota antes de enviar: la respuesta puede llegar enseguida.
        let pedida = pedir(Pendiente::Conexion(n), |d, etiqueta| {
            self.n.m.tomar().fase = Fase::Conectando(etiqueta);
            d.conectar_tcp(etiqueta, destino, pedido_local, opciones)
        });
        if let Err(e) = pedida {
            self.n.m.tomar().fase = Fase::Libre;
            return Err(e);
        }
        if !espera {
            return match self.n.m.tomar().fase {
                Fase::Conectando(_) => Err(Errno::EINPROGRESS),
                _ => match self.n.comun.tomar_error() {
                    Some(e) => Err(e),
                    None => Ok(()),
                },
            };
        }
        self.n.esperar_conexion(h, true)
    }

    fn apagar(&self, _h: &Hilo, como: i32) -> Res<()> {
        let (lee, escribe) = (como != 1, como != 0);
        let fase = {
            let mut m = self.n.m.tomar();
            match &m.fase {
                Fase::Conectada(c) => {
                    let c = c.clone();
                    m.sin_leer |= lee;
                    m.sin_escribir |= escribe;
                    Some(c)
                }
                // Apagar lo que escucha o lo que conecta lo suelta.
                Fase::Escuchando(_) | Fase::Conectando(_) => {
                    let vieja = core::mem::replace(&mut m.fase, Fase::Libre);
                    drop(m);
                    drop(vieja);
                    None
                }
                Fase::Libre => return Err(Errno::ENOTCONN),
            }
        };
        if let Some(c) = fase
            && escribe
        {
            let mut l = c.lado.tomar();
            if !l.rota {
                // El FIN va detrás de lo escrito; con el canal lleno se espera un poco.
                if let Err(e) = l.c.cerrar_escritura(plazo_en(Duracion::desde_s(5))) {
                    return Err(errno_de(e));
                }
            }
        }
        self.n.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO | ev::PAR_COLGADO);
        Ok(())
    }

    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize> {
        if e.banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        if let Some(x) = self.n.comun.tomar_error() {
            return Err(x);
        }
        let conectando = matches!(self.n.m.tomar().fase, Fase::Conectando(_));
        if conectando {
            // Como Linux: se espera a que conecte antes de enviar.
            self.n.esperar_conexion(h, espera).map_err(|x| if x == Errno::EINPROGRESS { Errno::EAGAIN } else { x })?;
        }
        let Some(c) = self.conexion() else { return Err(Errno::EPIPE) };
        if self.n.m.tomar().sin_escribir {
            return Err(Errno::EPIPE);
        }
        let plazo = self.n.comun.op.tomar().plazo_enviar;
        let mut hechos = 0;
        let mut trozo: Vec<u8> = Vec::new();
        loop {
            if trozo.is_empty() {
                if o.restante() == 0 {
                    return Ok(hechos);
                }
                trozo = alloc::vec![0; o.restante().min(TROZO)];
                match o.sacar(&mut trozo) {
                    Ok(n) => trozo.truncate(n),
                    Err(_) if hechos > 0 => return Ok(hechos),
                    Err(x) => return Err(x),
                }
            }
            let r = bloquear(h, &self.n.comun.cola, ev::ESCRITURA | ev::ERROR, espera, plazo, || {
                let mut l = c.lado.tomar();
                if let Some(x) = l.error.take() {
                    return Some(Err(x));
                }
                if l.rota {
                    return Some(Err(Errno::EPIPE));
                }
                match l.c.enviar(&trozo, monotonico()) {
                    Ok(n) if n > 0 => Some(Ok(n)),
                    Ok(_) | Err(ErrorRed::PlazoVencido) | Err(ErrorRed::Sistema(biblioteca::Error::PlazoVencido | biblioteca::Error::DebeEsperar)) => {
                        l.lleno = true;
                        drop(l);
                        // Lo que `enviar` leyó del canal ya no lo avisa el
                        // reactor: quien espera leer se entera aquí.
                        if c.bombear() {
                            self.n.comun.cola.despertar(ev::LECTURA);
                        }
                        None
                    }
                    Err(x) => {
                        l.rota = true;
                        Some(Err(match x {
                            ErrorRed::Cerrada | ErrorRed::Sistema(biblioteca::Error::ParCerrado) => Errno::EPIPE,
                            x => errno_de(x),
                        }))
                    }
                }
            });
            // Enviar mira lo que llegó: hay que pasarlo al búfer.
            if c.bombear() {
                self.n.comun.cola.despertar(ev::LECTURA);
            }
            match r {
                Ok(n) => {
                    hechos += n;
                    trozo.drain(..n.min(trozo.len()));
                }
                Err(_) if hechos > 0 => return Ok(hechos),
                Err(x) => return Err(x),
            }
        }
    }

    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido> {
        if banderas & msg::OOB != 0 {
            return Err(Errno::EINVAL);
        }
        let conectando = matches!(self.n.m.tomar().fase, Fase::Conectando(_));
        if conectando {
            self.n.esperar_conexion(h, espera).map_err(|x| if x == Errno::EINPROGRESS { Errno::EAGAIN } else { x })?;
        }
        let Some(c) = self.conexion() else {
            return Err(self.n.comun.tomar_error().unwrap_or(Errno::ENOTCONN));
        };
        let mirar = banderas & msg::PEEK != 0;
        let (plazo, minimo) = {
            let o = self.n.comun.op.tomar();
            (o.plazo_recibir, o.minimo.max(1) as usize)
        };
        let pedidos = d.restante();
        // Con `MSG_WAITALL` se quiere todo; sin él, lo de `SO_RCVLOWAT`.
        let quiere = if banderas & msg::WAITALL != 0 && !mirar { pedidos } else { minimo.min(pedidos) };
        let mut hechos = 0;
        loop {
            let max = d.restante().min(64 * 1024);
            let r = bloquear(h, &self.n.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || {
                let sin_leer = self.n.m.tomar().sin_leer;
                let mut l = c.lado.tomar();
                if !l.buf.is_empty() {
                    let n = max.min(l.buf.len());
                    let v: Vec<u8> = if mirar {
                        l.buf.iter().take(n).copied().collect()
                    } else {
                        l.buf.drain(..n).collect()
                    };
                    return Some(Ok(v));
                }
                if let Some(x) = l.error.take() {
                    return Some(Err(x));
                }
                (l.fin || sin_leer || max == 0).then(|| Ok(Vec::new()))
            });
            let datos = match r {
                Ok(v) => v,
                Err(_) if hechos > 0 => break,
                Err(x) => return Err(x),
            };
            if datos.is_empty() {
                break;
            }
            // `MSG_TRUNC` en TCP descarta sin copiar.
            let n = if banderas & msg::TRUNC != 0 { datos.len() } else { d.poner(&datos)? };
            hechos += n;
            if !mirar {
                // Con lugar otra vez, se toma lo que el canal retenía.
                if c.bombear() {
                    self.n.comun.cola.despertar(ev::LECTURA);
                }
            }
            if mirar || hechos >= quiere || banderas & msg::TRUNC != 0 {
                break;
            }
        }
        Ok(Recibido::de(hechos))
    }

    fn nombre_propio(&self) -> Vec<u8> {
        let m = self.n.m.tomar();
        let mut d = match &m.fase {
            Fase::Conectada(c) => c.local,
            _ => m.local.unwrap_or_else(|| direcciones::ninguna(self.n.v6, 0)),
        };
        if direcciones::sin_especificar(&d)
            && let Some(o) = m.origen
            && !matches!(m.fase, Fase::Escuchando(_))
        {
            d = DirSocket::de_ip(o, d.puerto);
        }
        direcciones::escribir(self.n.v6, &d)
    }

    fn nombre_par(&self) -> Res<Vec<u8>> {
        let m = self.n.m.tomar();
        match &m.fase {
            Fase::Conectada(c) => Ok(direcciones::escribir(self.n.v6, &c.remoto)),
            _ => Err(Errno::ENOTCONN),
        }
    }

    fn opcion(&self, _h: &Hilo, nivel: i32, nombre: i32) -> Option<Res<Vec<u8>>> {
        let entero = |v: i32| Some(Ok(v.to_le_bytes().to_vec()));
        match (nivel, nombre) {
            (sol::TCP, 11) => Some(self.informacion()),
            (sol::TCP, 2) => {
                let c = self.conexion();
                let mss = c.and_then(|c| cliente().and_then(|x| x.estado_tcp(c.id).ok())).map(|i| i.mss);
                entero(mss.unwrap_or(536) as i32)
            }
            (sol::TCP, 13) => Some(Ok(b"cubic\0\0\0\0\0\0\0\0\0\0\0".to_vec())),
            (sol::IPV6, 26) if self.n.v6 => entero(i32::from(self.n.m.tomar().solo_v6)),
            (sol::IP, 14) => entero(1500),
            _ => None,
        }
    }

    fn fijar_opcion(&self, _h: &Hilo, nivel: i32, nombre: i32, valor: &[u8]) -> Option<Res<()>> {
        let n = mensajes::entero(valor);
        match (nivel, nombre) {
            (sol::IPV6, 26) if self.n.v6 => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                let mut m = self.n.m.tomar();
                if m.local.is_some() {
                    return Some(Err(Errno::EINVAL));
                }
                m.solo_v6 = v != 0;
                Some(Ok(()))
            }
            // El algoritmo de congestión es el del servicio.
            (sol::TCP, 13) => Some(match valor.split(|b| *b == 0).next() {
                Some(b"cubic") => Ok(()),
                _ => Err(Errno::ENOENT),
            }),
            // No hay TLS en el transporte.
            (sol::TCP, 31) => Some(Err(Errno::ENOENT)),
            (sol::TCP, 1 | 4 | 5 | 6) | (sol::SOCKET, so::KEEPALIVE | so::SNDBUF | so::RCVBUF) => {
                let Some(v) = n else { return Some(Err(Errno::EINVAL)) };
                {
                    let mut o = self.n.comun.op.tomar();
                    match (nivel, nombre) {
                        (sol::SOCKET, so::KEEPALIVE) => o.vivo = v != 0,
                        (sol::SOCKET, so::SNDBUF) => o.envio = (v.max(0) as usize).saturating_mul(2).clamp(4608, super::super::BUFER_MAXIMO),
                        (sol::SOCKET, so::RCVBUF) => o.recepcion = (v.max(0) as usize).saturating_mul(2).clamp(2304, super::super::BUFER_MAXIMO),
                        _ => {
                            o.otras.insert((nivel, nombre), v.to_le_bytes().to_vec());
                        }
                    }
                }
                if let Some(c) = self.conexion() {
                    Tcp::aplicar(&self.n, c.id);
                }
                Some(Ok(()))
            }
            _ => None,
        }
    }

    fn listo(&self) -> u32 {
        let mut e = 0;
        if self.n.comun.hay_error() {
            e |= ev::ERROR;
        }
        let m = self.n.m.tomar();
        match &m.fase {
            Fase::Libre => e |= ev::ESCRITURA | ev::COLGADO | if e != 0 { ev::LECTURA } else { 0 },
            Fase::Conectando(_) => {}
            Fase::Escuchando(x) => {
                if !x.lista.tomar().is_empty() {
                    e |= ev::LECTURA;
                }
            }
            Fase::Conectada(c) => {
                let mut l = c.lado.tomar();
                if !l.buf.is_empty() || l.fin || l.error.is_some() || m.sin_leer {
                    e |= ev::LECTURA;
                }
                if l.fin || m.sin_leer {
                    e |= ev::PAR_COLGADO;
                }
                if l.rota || (l.fin && m.sin_escribir) || (m.sin_leer && m.sin_escribir) {
                    e |= ev::COLGADO;
                }
                if l.error.is_some() {
                    e |= ev::ERROR;
                }
                if m.sin_escribir || l.rota || Conexion::hay_lugar(&l) {
                    e |= ev::ESCRITURA;
                } else {
                    // Quien pregunta va a esperar a que haya lugar.
                    l.lleno = true;
                }
            }
        }
        e
    }

    fn escuchando(&self) -> bool {
        matches!(self.n.m.tomar().fase, Fase::Escuchando(_))
    }

    fn por_leer(&self) -> usize {
        self.conexion().map_or(0, |c| c.lado.tomar().buf.len())
    }

    fn por_enviar(&self) -> usize {
        let Some(c) = self.conexion() else { return 0 };
        por_salir(c.id)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        let (conexion, escucha) = {
            let mut m = self.n.m.tomar();
            m.local = None;
            match core::mem::replace(&mut m.fase, Fase::Libre) {
                Fase::Conectada(c) => (Some(c), None),
                Fase::Escuchando(e) => (None, Some(e)),
                _ => (None, None),
            }
        };
        if let Some(c) = conexion {
            let demora = self.n.comun.op.tomar().demora;
            let mut l = c.lado.tomar();
            // Cerrar con datos sin leer, o con `SO_LINGER` en cero, es un RST.
            if !l.rota && (!l.buf.is_empty() || demora == Some(0)) {
                // Si el canal está lleno, soltarlo cierra igual.
                let _ = l.c.abortar(monotonico());
            }
        }
        // Al soltar la última referencia se cierra el canal.
        drop(escucha);
    }
}
