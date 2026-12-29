//! Las interfaces de red como las ve Linux (una foto de lo que dice `red`) y
//! sus `ioctl`. Sin `red` queda solo el bucle.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use ::red::protocolo::{estado_direccion6, flags6, tipo_interfaz};

use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::procesos::espacios::EspacioRed;
use crate::usuario;

use super::cliente;

pub(crate) const IFF_UP: u32 = 0x1;
pub(crate) const IFF_BROADCAST: u32 = 0x2;
pub(crate) const IFF_LOOPBACK: u32 = 0x8;
pub(crate) const IFF_RUNNING: u32 = 0x40;
pub(crate) const IFF_MULTICAST: u32 = 0x1000;
pub(crate) const IFF_LOWER_UP: u32 = 0x10000;

/// Ámbitos de Linux (`rt_scope_t`).
pub(crate) const UNIVERSO: u8 = 0;
pub(crate) const ENLACE: u8 = 253;
pub(crate) const MAQUINA: u8 = 254;

/// Banderas de una dirección (`IFA_F_*`).
const TEMPORAL: u32 = 0x1;
const DEPRECADA: u32 = 0x20;
const TENTATIVA: u32 = 0x40;
pub(crate) const PERMANENTE: u32 = 0x80;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Direccion {
    pub v6: bool,
    /// Una IPv4 va en los primeros 4 bytes.
    pub ip: [u8; 16],
    pub prefijo: u8,
    pub ambito: u8,
    pub banderas: u32,
    pub difusion: Option<[u8; 4]>,
}

#[derive(Clone)]
pub(crate) struct Interfaz {
    /// El número que ve Linux: el bucle es el 1.
    pub indice: u32,
    pub nombre: String,
    pub mac: [u8; 6],
    pub mtu: u32,
    pub banderas: u32,
    pub bucle: bool,
    pub direcciones: Vec<Direccion>,
    /// Tramas, bytes, errores y descartes: recibidos y enviados.
    pub rx: [u64; 4],
    pub tx: [u64; 4],
}

impl Interfaz {
    pub fn primera4(&self) -> Option<&Direccion> {
        self.direcciones.iter().find(|d| !d.v6)
    }
}

/// El id que el servicio da al bucle (0 mientras no se sabe).
static ID_BUCLE: AtomicU32 = AtomicU32::new(0);

fn averiguar_bucle() -> u32 {
    let ya = ID_BUCLE.load(Ordering::Relaxed);
    if ya != 0 {
        return ya;
    }
    let id = cliente().and_then(|c| c.interfaces().ok()).and_then(|l| l.iter().find(|i| i.tipo == tipo_interfaz::BUCLE).map(|i| i.id));
    if let Some(id) = id {
        ID_BUCLE.store(id, Ordering::Relaxed);
    }
    id.unwrap_or(0)
}

/// Número de Linux de la interfaz `id` del servicio (0 = ninguna).
pub(crate) fn indice_de(id: u32) -> u32 {
    match id {
        0 => 0,
        i if i == averiguar_bucle() => 1,
        i => i.saturating_add(1),
    }
}

/// El id del servicio del número de Linux (0 = ninguna).
pub(crate) fn id_de(indice: u32) -> u32 {
    match indice {
        0 => 0,
        1 => averiguar_bucle(),
        i => i - 1,
    }
}

pub(crate) fn mascara(prefijo: u8) -> [u8; 4] {
    u32::MAX.checked_shl(32 - u32::from(prefijo.min(32))).unwrap_or(0).to_be_bytes()
}

fn en4(ip: [u8; 4]) -> [u8; 16] {
    let mut v = [0; 16];
    v[..4].copy_from_slice(&ip);
    v
}

fn bucle_solo() -> Interfaz {
    Interfaz {
        indice: 1,
        nombre: String::from("lo"),
        mac: [0; 6],
        mtu: 16384,
        banderas: IFF_UP | IFF_LOOPBACK | IFF_RUNNING | IFF_LOWER_UP,
        bucle: true,
        direcciones: alloc::vec![Direccion { v6: false, ip: en4([127, 0, 0, 1]), prefijo: 8, ambito: MAQUINA, banderas: PERMANENTE, difusion: None }],
        rx: [0; 4],
        tx: [0; 4],
    }
}

fn completar_bucle(i: &mut Interfaz) {
    if !i.direcciones.iter().any(|d| d.v6) {
        let mut ip = [0; 16];
        ip[15] = 1;
        i.direcciones.push(Direccion { v6: true, ip, prefijo: 128, ambito: MAQUINA, banderas: PERMANENTE, difusion: None });
    }
}

/// Las interfaces del espacio de red `red`.
pub(crate) fn foto_en(red: Option<&Arc<EspacioRed>>) -> Vec<Interfaz> {
    red.map_or_else(foto, |e| alloc::vec![e.lazo.tomar().interfaz()])
}

/// Las interfaces de la distribución con sus direcciones, por número.
pub(crate) fn foto() -> Vec<Interfaz> {
    let mut salida = Vec::new();
    let c = cliente();
    let lista = c.as_ref().and_then(|c| c.interfaces().ok()).unwrap_or_default();
    let v6 = c.as_ref().and_then(|c| c.direcciones6(0).ok()).unwrap_or_default();
    for i in &lista {
        let bucle = i.tipo == tipo_interfaz::BUCLE;
        if bucle {
            ID_BUCLE.store(i.id, Ordering::Relaxed);
        }
        let mut banderas = IFF_UP;
        banderas |= if bucle { IFF_LOOPBACK } else { IFF_BROADCAST | IFF_MULTICAST };
        if i.con_enlace() {
            banderas |= IFF_RUNNING | IFF_LOWER_UP;
        }
        let mut direcciones = Vec::new();
        if i.tiene_direccion() {
            let prefijo = u32::from_be_bytes(i.mascara).leading_ones() as u8;
            let difusion = (!bucle && prefijo < 31).then(|| (u32::from_be_bytes(i.direccion) | !u32::from_be_bytes(i.mascara)).to_be_bytes());
            direcciones.push(Direccion {
                v6: false,
                ip: en4(i.direccion),
                prefijo,
                ambito: if bucle { MAQUINA } else { UNIVERSO },
                banderas: if i.arrendamiento_s == 0 { PERMANENTE } else { 0 },
                difusion,
            });
        }
        for d in v6.iter().filter(|d| d.interfaz == i.id && (bucle || i.flags6 & flags6::ACTIVO != 0)) {
            let ambito = if d.direccion[0] == 0xfe && d.direccion[1] & 0xc0 == 0x80 {
                ENLACE
            } else if bucle {
                MAQUINA
            } else {
                UNIVERSO
            };
            let mut b = match d.estado {
                estado_direccion6::TENTATIVA => TENTATIVA,
                estado_direccion6::DEPRECADA => DEPRECADA,
                _ => 0,
            };
            if d.valida_s == u32::MAX {
                b |= PERMANENTE;
            }
            if d.origen == ::red::protocolo::origen_direccion6::TEMPORAL {
                b |= TEMPORAL;
            }
            direcciones.push(Direccion { v6: true, ip: d.direccion, prefijo: d.largo, ambito, banderas: b, difusion: None });
        }
        let mut nueva = Interfaz {
            indice: indice_de(i.id),
            nombre: String::from(i.nombre()),
            mac: i.mac,
            mtu: u32::from(i.mtu),
            banderas,
            bucle,
            direcciones,
            rx: [i.tramas_rx, i.bytes_rx, u64::from(i.errores_rx), u64::from(i.descartadas)],
            tx: [i.tramas_tx, i.bytes_tx, u64::from(i.errores_tx), 0],
        };
        if bucle {
            completar_bucle(&mut nueva);
        }
        salida.push(nueva);
    }
    if !salida.iter().any(|i| i.bucle) {
        let mut lo = bucle_solo();
        completar_bucle(&mut lo);
        salida.push(lo);
    }
    salida.sort_by_key(|i| i.indice);
    salida
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Ruta {
    pub v6: bool,
    pub destino: [u8; 16],
    pub prefijo: u8,
    pub puerta: Option<[u8; 16]>,
    pub indice: u32,
    pub metrica: u32,
}

/// Las rutas del espacio de red `red`. Uno aparte no tiene más que sus propias
/// direcciones, que no van en la tabla principal.
pub(crate) fn rutas_en(red: Option<&Arc<EspacioRed>>) -> Vec<Ruta> {
    if red.is_some() { Vec::new() } else { rutas() }
}

pub(crate) fn rutas() -> Vec<Ruta> {
    let mut salida = Vec::new();
    let Some(c) = cliente() else { return salida };
    for r in c.rutas().unwrap_or_default() {
        salida.push(Ruta {
            v6: false,
            destino: en4(r.destino),
            prefijo: u32::from_be_bytes(r.mascara).leading_ones() as u8,
            puerta: (r.puerta != [0; 4]).then(|| en4(r.puerta)),
            indice: indice_de(r.interfaz),
            metrica: r.metrica,
        });
    }
    for r in c.rutas6().unwrap_or_default() {
        salida.push(Ruta {
            v6: true,
            destino: r.destino,
            prefijo: r.largo,
            puerta: (r.puerta != [0; 16]).then_some(r.puerta),
            indice: indice_de(r.interfaz),
            metrica: r.metrica,
        });
    }
    salida
}

/// Bytes de `struct ifreq`.
const IFREQ: usize = 40;

fn sockaddr4(ip: [u8; 4]) -> [u8; 16] {
    let mut v = [0; 16];
    v[0] = 2;
    v[4..8].copy_from_slice(&ip);
    v
}

/// Los `ioctl` que cambian una interfaz: solo la de un espacio de red aparte.
fn cambiar(h: &Hilo, red: Option<&Arc<EspacioRed>>, orden: u32, argumento: u64) -> Res {
    let e = super::aislado::manda(h, red)?;
    let mut r = [0u8; IFREQ];
    usuario::leer_bytes(argumento, &mut r)?;
    let n = r[..16].iter().position(|b| *b == 0).unwrap_or(15);
    if &r[..n] != b"lo" {
        return Err(Errno::ENODEV);
    }
    let mut lazo = e.lazo.tomar();
    let vieja = lazo.interfaz().primera4().cloned();
    let pedida = [r[20], r[21], r[22], r[23]];
    match orden {
        0x8914 => lazo.encender(u32::from(u16::from_le_bytes([r[16], r[17]])) & IFF_UP != 0),
        // SIOCSIFADDR: la dirección de `lo` y su red de clase A.
        0x8916 | 0x891c => {
            if orden == 0x8916 && r[16..18] != [2, 0] {
                return Err(Errno::EINVAL);
            }
            let nueva = if orden == 0x8916 {
                Direccion { v6: false, ip: en4(pedida), prefijo: 8, ambito: MAQUINA, banderas: PERMANENTE, difusion: None }
            } else {
                let m = u32::from_be_bytes(pedida);
                if m.leading_ones() + m.trailing_zeros() < 32 {
                    return Err(Errno::EINVAL);
                }
                Direccion { prefijo: m.leading_ones() as u8, ..vieja.clone().ok_or(Errno::EADDRNOTAVAIL)? }
            };
            if let Some(v) = vieja {
                lazo.quitar(false, v.ip, v.prefijo)?;
            }
            lazo.agregar(nueva)?;
        }
        0x8922 => lazo.fijar_mtu(u32::from_le_bytes(pedida_en(&r))),
        _ => return Err(Errno::EOPNOTSUPP),
    }
    drop(lazo);
    super::netlink::cambio(e);
    Ok(0)
}

/// Los primeros 4 bytes de lo que lleva un `ifreq` tras el nombre.
fn pedida_en(r: &[u8; IFREQ]) -> [u8; 4] {
    [r[16], r[17], r[18], r[19]]
}

/// Los `ioctl` de interfaces, sobre un socket del espacio `red`.
pub(crate) fn control(h: &Hilo, red: Option<&Arc<EspacioRed>>, orden: u32, argumento: u64) -> Res {
    const SIOCGIFNAME: u32 = 0x8910;
    const SIOCGIFCONF: u32 = 0x8912;
    const SIOCGIFFLAGS: u32 = 0x8913;
    const SIOCGIFADDR: u32 = 0x8915;
    const SIOCGIFDSTADDR: u32 = 0x8917;
    const SIOCGIFBRDADDR: u32 = 0x8919;
    const SIOCGIFNETMASK: u32 = 0x891b;
    const SIOCGIFMETRIC: u32 = 0x891d;
    const SIOCGIFMTU: u32 = 0x8921;
    const SIOCGIFHWADDR: u32 = 0x8927;
    const SIOCGIFINDEX: u32 = 0x8933;
    const SIOCGIFTXQLEN: u32 = 0x8942;
    const SIOCGIFMAP: u32 = 0x8970;
    match orden {
        SIOCGIFCONF => {
            let largo: i32 = usuario::leer(argumento)?;
            let destino: u64 = usuario::leer(argumento.checked_add(8).ok_or(Errno::EFAULT)?)?;
            let cabe = usize::try_from(largo).unwrap_or(0) / IFREQ;
            let mut usado = 0;
            for i in foto_en(red) {
                let Some(d) = i.primera4() else { continue };
                if destino != 0 {
                    if usado == cabe {
                        break;
                    }
                    let mut r = [0u8; IFREQ];
                    let n = i.nombre.len().min(15);
                    r[..n].copy_from_slice(&i.nombre.as_bytes()[..n]);
                    r[16..32].copy_from_slice(&sockaddr4([d.ip[0], d.ip[1], d.ip[2], d.ip[3]]));
                    usuario::escribir_bytes(destino + (usado * IFREQ) as u64, &r)?;
                }
                usado += 1;
            }
            usuario::escribir(argumento, &((usado * IFREQ) as i32))?;
            Ok(0)
        }
        SIOCGIFNAME => {
            let indice: i32 = usuario::leer(argumento.checked_add(16).ok_or(Errno::EFAULT)?)?;
            let i = foto_en(red).into_iter().find(|i| i.indice as i64 == i64::from(indice)).ok_or(Errno::ENODEV)?;
            let mut nombre = [0u8; 16];
            let n = i.nombre.len().min(15);
            nombre[..n].copy_from_slice(&i.nombre.as_bytes()[..n]);
            usuario::escribir_bytes(argumento, &nombre)?;
            Ok(0)
        }
        SIOCGIFFLAGS | SIOCGIFADDR | SIOCGIFDSTADDR | SIOCGIFBRDADDR | SIOCGIFNETMASK | SIOCGIFMETRIC | SIOCGIFMTU
        | SIOCGIFHWADDR | SIOCGIFINDEX | SIOCGIFTXQLEN | SIOCGIFMAP => {
            let mut r = [0u8; IFREQ];
            usuario::leer_bytes(argumento, &mut r)?;
            let n = r[..16].iter().position(|b| *b == 0).unwrap_or(15);
            let lista = foto_en(red);
            let i = lista.iter().find(|i| i.nombre.as_bytes() == &r[..n]).ok_or(Errno::ENODEV)?;
            let ip = |d: &Direccion| [d.ip[0], d.ip[1], d.ip[2], d.ip[3]];
            r[16..].fill(0);
            match orden {
                SIOCGIFFLAGS => r[16..18].copy_from_slice(&(i.banderas as u16).to_le_bytes()),
                SIOCGIFADDR | SIOCGIFDSTADDR | SIOCGIFBRDADDR | SIOCGIFNETMASK => {
                    let d = i.primera4().ok_or(Errno::EADDRNOTAVAIL)?;
                    let v = match orden {
                        SIOCGIFBRDADDR => d.difusion.unwrap_or([0; 4]),
                        SIOCGIFNETMASK => mascara(d.prefijo),
                        _ => ip(d),
                    };
                    r[16..32].copy_from_slice(&sockaddr4(v));
                }
                SIOCGIFMTU => r[16..20].copy_from_slice(&i.mtu.to_le_bytes()),
                SIOCGIFHWADDR => {
                    let clase: u16 = if i.bucle { 772 } else { 1 };
                    r[16..18].copy_from_slice(&clase.to_le_bytes());
                    r[18..24].copy_from_slice(&i.mac);
                }
                SIOCGIFINDEX => r[16..20].copy_from_slice(&i.indice.to_le_bytes()),
                SIOCGIFTXQLEN => r[16..20].copy_from_slice(&1000u32.to_le_bytes()),
                _ => {}
            }
            usuario::escribir_bytes(argumento, &r)?;
            Ok(0)
        }
        // Cambiar una interfaz de la distribución es del sistema, no de un programa.
        0x8914 | 0x8916 | 0x8918 | 0x891a | 0x891c | 0x8922 | 0x8923 | 0x8924 => cambiar(h, red, orden, argumento),
        0x8946 => Err(Errno::EOPNOTSUPP),
        _ => Err(Errno::ENOTTY),
    }
}
