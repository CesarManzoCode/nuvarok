//! `AF_NETLINK`: `NETLINK_ROUTE` (enlaces, direcciones, rutas, vecinos y sus
//! avisos), `NETLINK_SOCK_DIAG` (`diag.rs`) y `NETLINK_KOBJECT_UEVENT`, que no
//! tiene nada que avisar.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;

use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::Hilo;
use crate::procesos::espacios::EspacioRed;
use crate::reactor::{Observacion, Observador};
use crate::usuario::{Destino, Origen};

mod diag;

use super::aislado::{self, manda};
use super::interfaces::{self, Interfaz, Ruta};
use super::mensajes::{Control, Credencial, Envio, Recibido};
use super::{Comun, Fila, Listable, Protocolo, anotar, bloquear, cliente, misma_red, msg, sol};

const RUTA: i32 = 0;
const DIAG: i32 = 4;
const UEVENT: i32 = 15;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_DELLINK: u16 = 17;
const RTM_GETLINK: u16 = 18;
const RTM_SETLINK: u16 = 19;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;
const RTM_NEWNEIGH: u16 = 28;
const RTM_GETNEIGH: u16 = 30;

const PETICION: u16 = 1;
const PARTE: u16 = 2;
const CONFIRMAR: u16 = 4;
const VOLCADO: u16 = 0x300;

/// Máscaras de grupos (`RTMGRP_*`).
const G_ENLACE: u64 = 0x1;
const G_DIRECCION4: u64 = 0x10;
const G_RUTA4: u64 = 0x40;
const G_DIRECCION6: u64 = 0x100;
const G_RUTA6: u64 = 0x400;

/// Bytes de un datagrama de un volcado: los que caben en el búfer más chico que se usa.
const DATAGRAMA: usize = 3776;
const MAX_COLA: usize = 1 << 20;

struct Estado {
    puerto: u32,
    grupos: u64,
    /// Datagramas con los grupos por los que llegaron.
    cola: VecDeque<(Vec<u8>, u32)>,
    bytes: usize,
}

struct Nucleo {
    comun: Arc<Comun>,
    m: Mutex<Estado>,
}

impl Listable for Nucleo {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn fila(&self) -> Option<Fila> {
        let m = self.m.tomar();
        Some(Fila::Netlink { protocolo: self.comun.protocolo, puerto: m.puerto, grupos: m.grupos, rx: m.bytes, inodo: self.comun.inodo })
    }
}

pub(crate) struct Netlink {
    n: Arc<Nucleo>,
}

static VIVOS: Mutex<Vec<Weak<Nucleo>>> = Mutex::new(Vec::new());

fn vivos() -> Vec<Arc<Nucleo>> {
    let mut v = VIVOS.tomar();
    v.retain(|w| w.strong_count() != 0);
    v.iter().filter_map(Weak::upgrade).collect()
}

pub(crate) fn crear(comun: Arc<Comun>) -> Res<Box<dyn Protocolo>> {
    if !matches!(comun.protocolo, RUTA | DIAG | UEVENT) {
        return Err(Errno::EPROTONOSUPPORT);
    }
    let n = Arc::new(Nucleo { comun, m: Mutex::new(Estado { puerto: 0, grupos: 0, cola: VecDeque::new(), bytes: 0 }) });
    let d: Weak<Nucleo> = Arc::downgrade(&n);
    VIVOS.tomar().push(d.clone());
    anotar(d);
    Ok(Box::new(Netlink { n }))
}

impl Nucleo {
    fn poner(&self, mut datos: Vec<u8>, grupos: u32) {
        if !self.comun.filtrar(&[], &mut datos) {
            return;
        }
        {
            let mut m = self.m.tomar();
            if m.bytes + datos.len() > MAX_COLA {
                drop(m);
                // Se perdió un aviso: quien escucha tiene que volver a preguntar.
                self.comun.poner_error(Errno::ENOBUFS);
                self.comun.cola.despertar(ev::ERROR);
                return;
            }
            m.bytes += datos.len();
            m.cola.push_back((datos, grupos));
        }
        self.comun.cola.despertar(ev::LECTURA);
    }

    /// El número de puerto, poniéndole uno si no tiene: el del proceso y, si ya
    /// está usado, uno negativo.
    fn puerto(&self, h: &Hilo, pedido: u32) -> Res<u32> {
        let ya = self.m.tomar().puerto;
        if ya != 0 {
            return if pedido == 0 || pedido == ya { Ok(ya) } else { Err(Errno::EINVAL) };
        }
        // Cada espacio de red tiene sus puertos.
        let red = self.comun.red();
        let usados: Vec<u32> =
            vivos()
                .iter()
                .filter(|n| n.comun.protocolo == self.comun.protocolo && misma_red(n.comun.red().as_ref(), red.as_ref()))
                .map(|n| n.m.tomar().puerto)
                .collect();
        let p = if pedido != 0 {
            if usados.contains(&pedido) {
                return Err(Errno::EADDRINUSE);
            }
            pedido
        } else {
            let mut p = h.visto(h.proceso.pid) as u32;
            let mut otro = -4097i32 as u32;
            while usados.contains(&p) {
                p = otro;
                otro = otro.wrapping_sub(1);
            }
            p
        };
        self.m.tomar().puerto = p;
        Ok(p)
    }
}

fn direccion(puerto: u32, grupos: u32) -> Vec<u8> {
    let mut v = alloc::vec![16u8, 0, 0, 0];
    v.extend_from_slice(&puerto.to_le_bytes());
    v.extend_from_slice(&grupos.to_le_bytes());
    v
}

fn palabra(v: &[u8], desde: usize) -> u32 {
    v.get(desde..desde + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

/// Un mensaje: cabecera, cuerpo fijo y atributos.
struct Mensaje {
    v: Vec<u8>,
}

impl Mensaje {
    fn nuevo(tipo: u16, banderas: u16, secuencia: u32, puerto: u32, cuerpo: &[u8]) -> Mensaje {
        let mut v = alloc::vec![0u8; 4];
        v.extend_from_slice(&tipo.to_le_bytes());
        v.extend_from_slice(&banderas.to_le_bytes());
        v.extend_from_slice(&secuencia.to_le_bytes());
        v.extend_from_slice(&puerto.to_le_bytes());
        v.extend_from_slice(cuerpo);
        v.resize((v.len() + 3) & !3, 0);
        Mensaje { v }
    }

    fn atributo(&mut self, clase: u16, datos: &[u8]) {
        self.v.extend_from_slice(&(4 + datos.len() as u16).to_le_bytes());
        self.v.extend_from_slice(&clase.to_le_bytes());
        self.v.extend_from_slice(datos);
        self.v.resize((self.v.len() + 3) & !3, 0);
    }

    fn terminar(mut self) -> Vec<u8> {
        let n = (self.v.len() as u32).to_le_bytes();
        self.v[..4].copy_from_slice(&n);
        self.v
    }
}

fn texto(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn enlace(i: &Interfaz, tipo: u16, banderas: u16, sec: u32, puerto: u32) -> Vec<u8> {
    let mut c = [0u8; 16];
    c[2..4].copy_from_slice(&(if i.bucle { 772u16 } else { 1 }).to_le_bytes());
    c[4..8].copy_from_slice(&i.indice.to_le_bytes());
    c[8..12].copy_from_slice(&i.banderas.to_le_bytes());
    let mut m = Mensaje::nuevo(tipo, banderas, sec, puerto, &c);
    let con_enlace = i.banderas & interfaces::IFF_LOWER_UP != 0;
    m.atributo(3, &texto(&i.nombre));
    m.atributo(13, &1000u32.to_le_bytes());
    // IFLA_OPERSTATE: el bucle no sabe; lo demás, arriba o abajo.
    m.atributo(16, &[if i.bucle { 0 } else if con_enlace { 6 } else { 2 }]);
    m.atributo(17, &[0]);
    m.atributo(4, &i.mtu.to_le_bytes());
    m.atributo(27, &0u32.to_le_bytes());
    m.atributo(31, &1u32.to_le_bytes());
    m.atributo(32, &1u32.to_le_bytes());
    m.atributo(33, &[u8::from(con_enlace)]);
    m.atributo(6, &texto(if i.bucle { "noqueue" } else { "fifo" }));
    m.atributo(1, &i.mac);
    m.atributo(2, &if i.bucle { [0u8; 6] } else { [0xff; 6] });
    // `rtnl_link_stats64` y la de 32 bits.
    let orden = [i.rx[0], i.tx[0], i.rx[1], i.tx[1], i.rx[2], i.tx[2], i.rx[3], i.tx[3]];
    let mut largas = Vec::with_capacity(24 * 8);
    let mut cortas = Vec::with_capacity(24 * 4);
    for k in 0..24 {
        let v = orden.get(k).copied().unwrap_or(0);
        largas.extend_from_slice(&v.to_le_bytes());
        cortas.extend_from_slice(&(v as u32).to_le_bytes());
    }
    m.atributo(23, &largas);
    m.atributo(7, &cortas);
    m.terminar()
}

fn direccion_de(i: &Interfaz, d: &interfaces::Direccion, tipo: u16, banderas: u16, sec: u32, puerto: u32) -> Vec<u8> {
    let mut c = [0u8; 8];
    c[0] = if d.v6 { 10 } else { 2 };
    c[1] = d.prefijo;
    c[2] = d.banderas as u8;
    c[3] = d.ambito;
    c[4..8].copy_from_slice(&i.indice.to_le_bytes());
    let mut m = Mensaje::nuevo(tipo, banderas, sec, puerto, &c);
    let ip = &d.ip[..if d.v6 { 16 } else { 4 }];
    m.atributo(1, ip);
    if !d.v6 {
        m.atributo(2, ip);
        if let Some(b) = d.difusion {
            m.atributo(4, &b);
        }
        m.atributo(3, &texto(&i.nombre));
    }
    m.atributo(8, &d.banderas.to_le_bytes());
    let mut vida = [0xffu8; 16];
    vida[8..].fill(0);
    m.atributo(6, &vida);
    m.terminar()
}

fn ruta_de(r: &Ruta, origen: Option<&[u8]>, tipo: u16, banderas: u16, sec: u32, puerto: u32) -> Vec<u8> {
    let largo = if r.v6 { 16 } else { 4 };
    let mut c = [0u8; 12];
    c[0] = if r.v6 { 10 } else { 2 };
    c[1] = r.prefijo;
    c[4] = 254;
    // RTPROT_KERNEL para lo conectado; RTPROT_DHCP o RTPROT_RA para lo demás.
    c[5] = match r.puerta {
        None => 2,
        Some(_) if r.v6 => 9,
        Some(_) => 16,
    };
    c[6] = if r.puerta.is_none() && !r.v6 { interfaces::ENLACE } else { interfaces::UNIVERSO };
    c[7] = 1;
    let mut m = Mensaje::nuevo(tipo, banderas, sec, puerto, &c);
    m.atributo(15, &254u32.to_le_bytes());
    if r.prefijo != 0 {
        m.atributo(1, &r.destino[..largo]);
    }
    m.atributo(6, &r.metrica.to_le_bytes());
    if let Some(o) = origen {
        m.atributo(7, o);
    }
    if let Some(p) = r.puerta {
        m.atributo(5, &p[..largo]);
    }
    m.atributo(4, &r.indice.to_le_bytes());
    m.terminar()
}

fn coincide(r: &Ruta, ip: &[u8]) -> bool {
    let bits = usize::from(r.prefijo);
    ip.iter().zip(r.destino.iter()).enumerate().all(|(k, (a, b))| {
        let quedan = bits.saturating_sub(k * 8).min(8);
        let mascara = if quedan == 0 { 0 } else { 0xffu8 << (8 - quedan) };
        (a ^ b) & mascara == 0
    })
}

/// La familia pedida en el primer byte del cuerpo (0 = todas).
fn pedida(familia: u8, v6: bool) -> bool {
    familia == 0 || familia == if v6 { 10 } else { 2 }
}

/// Los mensajes de un volcado o de una consulta. `Err` = el error que se contesta.
fn responder(h: &Hilo, red: Option<&Arc<EspacioRed>>, tipo: u16, banderas: u16, sec: u32, puerto: u32, cuerpo: &[u8]) -> Res<Vec<Vec<u8>>> {
    let volcado = banderas & VOLCADO == VOLCADO;
    let parte = if volcado { PARTE } else { 0 };
    let familia = cuerpo.first().copied().unwrap_or(0);
    let mut salida = Vec::new();
    match tipo {
        RTM_GETLINK => {
            let lista = interfaces::foto_en(red);
            if volcado {
                salida.extend(lista.iter().map(|i| enlace(i, RTM_NEWLINK, parte, sec, puerto)));
            } else {
                let indice = palabra(cuerpo, 4);
                // Por número o por nombre (`IFLA_IFNAME`).
                let nombre = atributos(cuerpo.get(16..).unwrap_or(&[])).find(|a| a.0 == 3).map(|a| a.1.split(|b| *b == 0).next().unwrap_or(&[]));
                let i = lista
                    .iter()
                    .find(|i| indice != 0 && i.indice == indice || indice == 0 && nombre == Some(i.nombre.as_bytes()))
                    .ok_or(Errno::ENODEV)?;
                salida.push(enlace(i, RTM_NEWLINK, 0, sec, puerto));
            }
        }
        RTM_GETADDR if volcado => {
            for i in interfaces::foto_en(red) {
                salida.extend(i.direcciones.iter().filter(|d| pedida(familia, d.v6)).map(|d| direccion_de(&i, d, RTM_NEWADDR, parte, sec, puerto)));
            }
        }
        RTM_GETROUTE => {
            let rutas = interfaces::rutas_en(red);
            if volcado {
                salida.extend(rutas.iter().filter(|r| pedida(familia, r.v6)).map(|r| ruta_de(r, None, RTM_NEWROUTE, parte, sec, puerto)));
            } else {
                // `ip route get`: la mejor ruta a `RTA_DST`.
                let v6 = familia == 10;
                let destino = atributos(cuerpo.get(12..).unwrap_or(&[])).find(|a| a.0 == 1).map(|a| a.1).ok_or(Errno::EINVAL)?;
                if destino.len() != if v6 { 16 } else { 4 } {
                    return Err(Errno::EINVAL);
                }
                let mut r = rutas
                    .iter()
                    .filter(|r| r.v6 == v6 && coincide(r, destino))
                    .max_by_key(|r| (r.prefijo, u32::MAX - r.metrica))
                    .ok_or(Errno::ENETUNREACH)?
                    .clone();
                r.destino = [0; 16];
                r.destino[..destino.len()].copy_from_slice(destino);
                r.prefijo = destino.len() as u8 * 8;
                let lista = interfaces::foto_en(red);
                let origen = lista
                    .iter()
                    .find(|i| i.indice == r.indice)
                    .and_then(|i| i.direcciones.iter().filter(|d| d.v6 == v6).min_by_key(|d| d.ambito))
                    .map(|d| d.ip);
                salida.push(ruta_de(&r, origen.as_ref().map(|o| &o[..destino.len()]), RTM_NEWROUTE, 0, sec, puerto));
            }
        }
        RTM_GETNEIGH if volcado => {
            let vecinos = cliente().filter(|_| red.is_none()).and_then(|c| c.vecinos().ok()).unwrap_or_default();
            for v in vecinos {
                let v6 = v.familia == ::red::protocolo::familia::IPV6;
                if !pedida(familia, v6) {
                    continue;
                }
                let mut c = [0u8; 12];
                c[0] = if v6 { 10 } else { 2 };
                c[4..8].copy_from_slice(&interfaces::indice_de(v.interfaz).to_le_bytes());
                c[8..10].copy_from_slice(&u16::from(v.estado).to_le_bytes());
                c[11] = 1;
                let mut m = Mensaje::nuevo(RTM_NEWNEIGH, parte, sec, puerto, &c);
                m.atributo(1, &v.direccion[..if v6 { 16 } else { 4 }]);
                if v.mac != [0; 6] {
                    m.atributo(2, &v.mac);
                }
                salida.push(m.terminar());
            }
        }
        // Lo que cambia la red de la distribución es del sistema; en un espacio
        // aparte, de quien manda en él.
        RTM_NEWLINK | RTM_DELLINK | RTM_SETLINK | RTM_NEWADDR | RTM_DELADDR | RTM_NEWROUTE | RTM_DELROUTE | RTM_NEWNEIGH | 29 => {
            let e = manda(h, red)?;
            match tipo {
                RTM_NEWLINK | RTM_SETLINK => cambiar_enlace(e, cuerpo)?,
                RTM_NEWADDR | RTM_DELADDR => cambiar_direccion(e, tipo == RTM_NEWADDR, cuerpo)?,
                _ => return Err(Errno::EOPNOTSUPP),
            }
            cambio(e);
        }
        _ => return Err(Errno::EOPNOTSUPP),
    }
    Ok(salida)
}

/// `RTM_NEWLINK` y `RTM_SETLINK` sobre `lo`: encenderla, apagarla y su MTU.
fn cambiar_enlace(e: &Arc<EspacioRed>, cuerpo: &[u8]) -> Res<()> {
    if cuerpo.len() < 16 {
        return Err(Errno::EINVAL);
    }
    let resto = &cuerpo[16..];
    let indice = palabra(cuerpo, 4);
    let nombre = atributos(resto).find(|a| a.0 == 3).map(|a| a.1.split(|b| *b == 0).next().unwrap_or(&[]));
    match (indice, nombre) {
        (aislado::INDICE, None) | (0 | aislado::INDICE, Some(b"lo")) => {}
        // Cambiarle el nombre, o crear otra interfaz (`IFLA_LINKINFO`).
        (aislado::INDICE, Some(_)) => return Err(Errno::EOPNOTSUPP),
        _ if atributos(resto).any(|a| a.0 & 0x3fff == 18) => return Err(Errno::EOPNOTSUPP),
        _ => return Err(Errno::ENODEV),
    }
    let (banderas, cuales) = (palabra(cuerpo, 8), palabra(cuerpo, 12));
    let mut lazo = e.lazo.tomar();
    if let Some((_, mtu)) = atributos(resto).find(|a| a.0 == 4) {
        lazo.fijar_mtu(palabra(mtu, 0));
    }
    // Sin máscara, las banderas van enteras.
    if banderas | cuales != 0 && (cuales == 0 || cuales & interfaces::IFF_UP != 0) {
        lazo.encender(banderas & interfaces::IFF_UP != 0);
    }
    Ok(())
}

/// `RTM_NEWADDR` y `RTM_DELADDR` sobre `lo`.
fn cambiar_direccion(e: &Arc<EspacioRed>, poner: bool, cuerpo: &[u8]) -> Res<()> {
    if cuerpo.len() < 8 {
        return Err(Errno::EINVAL);
    }
    let (v6, prefijo, ambito) = (cuerpo[0] == 10, cuerpo[1], cuerpo[3]);
    if !v6 && cuerpo[0] != 2 {
        return Err(Errno::EOPNOTSUPP);
    }
    let largo = if v6 { 16 } else { 4 };
    if usize::from(prefijo) > largo * 8 {
        return Err(Errno::EINVAL);
    }
    if palabra(cuerpo, 4) != aislado::INDICE {
        return Err(Errno::ENODEV);
    }
    // `IFA_LOCAL`, y si no viene, `IFA_ADDRESS`.
    let de = |clase: u16| atributos(&cuerpo[8..]).find(|a| a.0 == clase).map(|a| a.1);
    let dada = de(2).or_else(|| de(1)).filter(|d| d.len() == largo).ok_or(Errno::EINVAL)?;
    let mut ip = [0; 16];
    ip[..largo].copy_from_slice(dada);
    let mut lazo = e.lazo.tomar();
    if !poner {
        return lazo.quitar(v6, ip, prefijo).map(|_| ());
    }
    let difusion = de(4).filter(|_| !v6).and_then(|d| d.try_into().ok());
    let ambito = if v6 && ip[..15] == [0; 15] && ip[15] == 1 { interfaces::MAQUINA } else { ambito };
    lazo.agregar(interfaces::Direccion { v6, ip, prefijo, ambito, banderas: interfaces::PERMANENTE, difusion })
}

/// Avisa a quien escucha en `e` de cómo quedó `lo`.
pub(super) fn cambio(e: &Arc<EspacioRed>) {
    let i = e.lazo.tomar().interfaz();
    avisar(Some(e), G_ENLACE, enlace(&i, RTM_NEWLINK, 0, 0, 0));
    for d in &i.direcciones {
        avisar(Some(e), if d.v6 { G_DIRECCION6 } else { G_DIRECCION4 }, direccion_de(&i, d, RTM_NEWADDR, 0, 0, 0));
    }
}

fn atributos(mut v: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    core::iter::from_fn(move || {
        let largo = usize::from(u16::from_le_bytes([*v.first()?, *v.get(1)?]));
        let clase = u16::from_le_bytes([*v.get(2)?, *v.get(3)?]);
        let datos = v.get(4..largo)?;
        v = v.get((largo + 3) & !3..).unwrap_or(&[]);
        Some((clase, datos))
    })
}

impl Netlink {
    fn atender(&self, h: &Hilo, puerto: u32, pedido: &[u8]) {
        let red = self.n.comun.red();
        let mut desde = 0;
        while pedido.len() - desde >= 16 {
            let m = &pedido[desde..];
            let largo = palabra(m, 0) as usize;
            if largo < 16 || largo > m.len() {
                return;
            }
            let tipo = u16::from_le_bytes([m[4], m[5]]);
            let banderas = u16::from_le_bytes([m[6], m[7]]);
            let sec = palabra(m, 8);
            desde = (desde + ((largo + 3) & !3)).min(pedido.len());
            if banderas & PETICION == 0 || tipo < 16 {
                continue;
            }
            let error = |codigo: i32| {
                let mut c = codigo.to_le_bytes().to_vec();
                // Con error se devuelve el pedido entero; la confirmación, solo su cabecera.
                c.extend_from_slice(&m[..if codigo == 0 { 16 } else { largo }]);
                Mensaje::nuevo(NLMSG_ERROR, if codigo == 0 { 0x100 } else { 0 }, sec, puerto, &c).terminar()
            };
            let respuesta = if self.n.comun.protocolo == DIAG {
                diag::responder(red.as_ref(), tipo, banderas, sec, puerto, &m[16..largo])
            } else {
                responder(h, red.as_ref(), tipo, banderas, sec, puerto, &m[16..largo])
            };
            match respuesta {
                Ok(mensajes) if banderas & VOLCADO == VOLCADO => {
                    let mut datagrama: Vec<u8> = Vec::new();
                    for msj in mensajes {
                        if !datagrama.is_empty() && datagrama.len() + msj.len() > DATAGRAMA {
                            self.n.poner(core::mem::take(&mut datagrama), 0);
                        }
                        datagrama.extend_from_slice(&msj);
                    }
                    if !datagrama.is_empty() {
                        self.n.poner(datagrama, 0);
                    }
                    self.n.poner(Mensaje::nuevo(NLMSG_DONE, PARTE, sec, puerto, &0u32.to_le_bytes()).terminar(), 0);
                }
                Ok(mensajes) => {
                    for msj in mensajes {
                        self.n.poner(msj, 0);
                    }
                    if banderas & CONFIRMAR != 0 {
                        self.n.poner(error(0), 0);
                    }
                }
                Err(e) => self.n.poner(error(-e.0), 0),
            }
        }
    }
}

impl Protocolo for Netlink {
    fn comun(&self) -> &Arc<Comun> {
        &self.n.comun
    }

    fn ligar(&self, h: &Hilo, dir: &[u8]) -> Res<()> {
        if dir.len() < 12 {
            return Err(Errno::EINVAL);
        }
        if u16::from_le_bytes([dir[0], dir[1]]) != 16 {
            return Err(Errno::EINVAL);
        }
        self.n.puerto(h, palabra(dir, 4))?;
        let grupos = u64::from(palabra(dir, 8));
        self.n.m.tomar().grupos = grupos;
        if grupos != 0 && self.n.comun.protocolo == RUTA && self.n.comun.red().is_none() {
            vigilar();
        }
        Ok(())
    }

    fn conectar(&self, h: &Hilo, dir: &[u8], _espera: bool) -> Res<()> {
        if dir.len() >= 2 && u16::from_le_bytes([dir[0], dir[1]]) == 0 {
            return Ok(());
        }
        if dir.len() < 12 {
            return Err(Errno::EINVAL);
        }
        // Entre programas no se habla por netlink: solo con el sistema.
        if palabra(dir, 4) != 0 {
            return Err(Errno::EPERM);
        }
        self.n.puerto(h, 0).map(|_| ())
    }

    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, _espera: bool) -> Res<usize> {
        if let Some(d) = &e.destino
            && (d.len() < 12 || palabra(d, 4) != 0)
        {
            return Err(Errno::EPERM);
        }
        let n = o.restante();
        if n > 32 * 1024 {
            return Err(Errno::EMSGSIZE);
        }
        let mut pedido = alloc::vec![0u8; n];
        o.sacar(&mut pedido)?;
        let puerto = self.n.puerto(h, 0)?;
        if self.n.comun.protocolo != UEVENT {
            self.atender(h, puerto, &pedido);
        }
        Ok(n)
    }

    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido> {
        let mirar = banderas & msg::PEEK != 0;
        let plazo = self.n.comun.op.tomar().plazo_recibir;
        let (datos, grupos) = bloquear(h, &self.n.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || {
            if let Some(e) = self.n.comun.tomar_error() {
                return Some(Err(e));
            }
            let mut m = self.n.m.tomar();
            let uno = if mirar {
                m.cola.front().cloned()
            } else {
                let uno = m.cola.pop_front();
                if let Some((v, _)) = &uno {
                    m.bytes -= v.len();
                }
                uno
            };
            uno.map(Ok)
        })?;
        let n = d.poner(&datos)?;
        let mut r = Recibido::mensaje(n, datos.len());
        r.nombre = Some(direccion(0, grupos));
        if self.n.comun.op.tomar().pasar_cred {
            r.control.push(Control::Credencial(Credencial::default()));
        }
        // NETLINK_PKTINFO.
        if self.n.comun.entero(sol::NETLINK, 3, 0) != 0 {
            let grupo = if grupos == 0 { 0 } else { grupos.trailing_zeros() + 1 };
            r.control.push(Control::Otro { nivel: sol::NETLINK, clase: 3, datos: grupo.to_le_bytes().to_vec() });
        }
        Ok(r)
    }

    fn nombre_propio(&self) -> Vec<u8> {
        let m = self.n.m.tomar();
        direccion(m.puerto, m.grupos as u32)
    }

    fn nombre_par(&self) -> Res<Vec<u8>> {
        Ok(direccion(0, 0))
    }

    fn fijar_opcion(&self, _h: &Hilo, nivel: i32, nombre: i32, valor: &[u8]) -> Option<Res<()>> {
        if nivel != sol::NETLINK {
            return None;
        }
        let Some(v) = super::mensajes::entero(valor) else { return Some(Err(Errno::EINVAL)) };
        Some(match nombre {
            // NETLINK_ADD_MEMBERSHIP y DROP_MEMBERSHIP.
            1 | 2 => match u32::try_from(v) {
                Ok(g @ 1..=64) => {
                    let bit = 1u64 << (g - 1);
                    let mut m = self.n.m.tomar();
                    m.grupos = if nombre == 1 { m.grupos | bit } else { m.grupos & !bit };
                    drop(m);
                    if nombre == 1 && self.n.comun.protocolo == RUTA && self.n.comun.red().is_none() {
                        vigilar();
                    }
                    Ok(())
                }
                _ => Err(Errno::EINVAL),
            },
            // PKTINFO, BROADCAST_ERROR, NO_ENOBUFS, LISTEN_ALL, CAP_ACK, EXT_ACK, GET_STRICT_CHK.
            3 | 4 | 5 | 8 | 10 | 11 | 12 => {
                self.n.comun.op.tomar().otras.insert((nivel, nombre), valor.to_vec());
                Ok(())
            }
            _ => Err(Errno::ENOPROTOOPT),
        })
    }

    fn opcion(&self, _h: &Hilo, nivel: i32, nombre: i32) -> Option<Res<Vec<u8>>> {
        if nivel != sol::NETLINK {
            return None;
        }
        Some(Ok(self.n.comun.entero(nivel, nombre, 0).to_le_bytes().to_vec()))
    }

    fn listo(&self) -> u32 {
        let mut e = ev::ESCRITURA;
        if !self.n.m.tomar().cola.is_empty() {
            e |= ev::LECTURA;
        }
        if self.n.comun.hay_error() {
            e |= ev::ERROR;
        }
        e
    }

    fn por_leer(&self) -> usize {
        self.n.m.tomar().cola.front().map_or(0, |(v, _)| v.len())
    }
}

// --- Avisos de cambios -----------------------------------------------------------

struct Vigia {
    avisos: ::red::Suscripcion,
    /// Lo último que se vio, para decir solo lo que cambió.
    antes: Mutex<(Vec<Interfaz>, Vec<Ruta>)>,
}

static VIGIA: Mutex<Option<(Arc<Vigia>, Observacion)>> = Mutex::new(None);

/// Se suscribe a los cambios de la red la primera vez que alguien los pide.
fn vigilar() {
    if VIGIA.tomar().is_some() {
        return;
    }
    let Some(c) = cliente() else { return };
    let avisos = match c.suscribir() {
        Ok(a) => a,
        Err(e) => {
            biblioteca::eprintln!("linux: red no aceptó la suscripción a sus avisos: {}", e);
            return;
        }
    };
    let antes = (interfaces::foto(), interfaces::rutas());
    let v = Arc::new(Vigia { avisos, antes: Mutex::new(antes) });
    let quien: Arc<dyn Observador> = v.clone();
    match crate::reactor::observar(v.avisos.canal(), biblioteca::interfaz::senales::LEGIBLE, &quien) {
        Ok(o) => {
            let mut g = VIGIA.tomar();
            if g.is_none() {
                *g = Some((v, o));
            }
        }
        Err(e) => biblioteca::eprintln!("linux: no se pudo observar los avisos de red: {} ({:?})", e.nombre(), e),
    }
}

fn avisar(red: Option<&Arc<EspacioRed>>, grupo: u64, mensaje: Vec<u8>) {
    let numero = grupo.trailing_zeros() + 1;
    for n in vivos() {
        if n.comun.protocolo == RUTA && misma_red(n.comun.red().as_ref(), red) && n.m.tomar().grupos & grupo != 0 {
            n.poner(mensaje.clone(), 1u32.checked_shl(numero - 1).unwrap_or(0));
        }
    }
}

impl Observador for Vigia {
    fn paso(&self, _senales: u32) {
        let mut hubo = false;
        while self.avisos.esperar(0).is_ok() {
            hubo = true;
        }
        if !hubo {
            return;
        }
        let ahora = (interfaces::foto(), interfaces::rutas());
        let antes = core::mem::replace(&mut *self.antes.tomar(), ahora.clone());
        for i in &ahora.0 {
            let viejo = antes.0.iter().find(|v| v.indice == i.indice);
            if viejo.is_none_or(|v| v.banderas != i.banderas || v.mtu != i.mtu || v.nombre != i.nombre) {
                avisar(None, G_ENLACE, enlace(i, RTM_NEWLINK, 0, 0, 0));
            }
            for d in &i.direcciones {
                if viejo.is_none_or(|v| !v.direcciones.contains(d)) {
                    avisar(None, if d.v6 { G_DIRECCION6 } else { G_DIRECCION4 }, direccion_de(i, d, RTM_NEWADDR, 0, 0, 0));
                }
            }
        }
        for v in &antes.0 {
            let nuevo = ahora.0.iter().find(|i| i.indice == v.indice);
            for d in &v.direcciones {
                if nuevo.is_none_or(|i| !i.direcciones.iter().any(|x| x.ip == d.ip && x.v6 == d.v6)) {
                    avisar(None, if d.v6 { G_DIRECCION6 } else { G_DIRECCION4 }, direccion_de(v, d, RTM_DELADDR, 0, 0, 0));
                }
            }
            if nuevo.is_none() {
                avisar(None, G_ENLACE, enlace(v, RTM_DELLINK, 0, 0, 0));
            }
        }
        for r in antes.1.iter().filter(|r| !ahora.1.contains(r)) {
            avisar(None, if r.v6 { G_RUTA6 } else { G_RUTA4 }, ruta_de(r, None, RTM_DELROUTE, 0, 0, 0));
        }
        for r in ahora.1.iter().filter(|r| !antes.1.contains(r)) {
            avisar(None, if r.v6 { G_RUTA6 } else { G_RUTA4 }, ruta_de(r, None, RTM_NEWROUTE, 0, 0, 0));
        }
    }
}
