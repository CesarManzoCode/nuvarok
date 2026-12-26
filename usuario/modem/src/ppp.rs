//! PPP sobre un puerto serie: tramas HDLC (RFC 1662), LCP (RFC 1661), PAP
//! (RFC 1334), CHAP con MD5 (RFC 1994), IPCP con los DNS (RFC 1332 y 1877) e
//! IPV6CP (RFC 5072). Es una máquina sin reloj ni puerto: se le dan los bytes
//! que llegan y devuelve los que hay que escribir.

use alloc::string::String;
use alloc::vec::Vec;

use crate::bytes::u16_be;
use crate::md5::md5;
use crate::tipos::*;

const BANDERA: u8 = 0x7e;
const ESCAPE: u8 = 0x7d;
const BUENA: u16 = 0xf0b8;

const IPV4: u16 = 0x0021;
const IPV6: u16 = 0x0057;
const IPCP: u16 = 0x8021;
const IPV6CP: u16 = 0x8057;
const LCP: u16 = 0xc021;
const PAP: u16 = 0xc023;
const CHAP: u16 = 0xc223;

const PEDIR: u8 = 1;
const ACEPTAR: u8 = 2;
const CORREGIR: u8 = 3;
const RECHAZAR: u8 = 4;
const TERMINAR: u8 = 5;
const TERMINADO: u8 = 6;
const RECHAZO_PROTOCOLO: u8 = 8;
const ECO: u8 = 9;
const RESPUESTA_ECO: u8 = 10;

const INTENTOS: u8 = 10;
const MRU: u16 = 1500;
const TOPE_TRAMA: usize = 4096;

/// La suma de comprobación de RFC 1662.
fn fcs(d: &[u8]) -> u16 {
    d.iter().fold(0xffffu16, |f, b| {
        let mut x = (f ^ u16::from(*b)) & 0xff;
        for _ in 0..8 {
            x = if x & 1 != 0 { (x >> 1) ^ 0x8408 } else { x >> 1 };
        }
        (f >> 8) ^ x
    })
}

/// Una trama lista para el puerto.
fn entramar(protocolo: u16, datos: &[u8]) -> Vec<u8> {
    let mut t = alloc::vec![0xff, 0x03];
    t.extend_from_slice(&protocolo.to_be_bytes());
    t.extend_from_slice(datos);
    let suma = fcs(&t) ^ 0xffff;
    t.extend_from_slice(&suma.to_le_bytes());
    let mut r = Vec::with_capacity(t.len() + 8);
    r.push(BANDERA);
    for b in t {
        // Se escapan los de control: el otro extremo puede filtrarlos.
        if b == BANDERA || b == ESCAPE || b < 0x20 {
            r.push(ESCAPE);
            r.push(b ^ 0x20);
        } else {
            r.push(b);
        }
    }
    r.push(BANDERA);
    r
}

fn paquete(codigo: u8, id: u8, cuerpo: &[u8]) -> Vec<u8> {
    let mut r = alloc::vec![codigo, id];
    r.extend_from_slice(&((cuerpo.len() + 4) as u16).to_be_bytes());
    r.extend_from_slice(cuerpo);
    r
}

fn opciones(mut d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut r = Vec::new();
    while let (Some(&t), Some(&l)) = (d.first(), d.get(1)) {
        let Some(v) = d.get(2..usize::from(l).max(2)) else { break };
        r.push((t, v));
        d = d.get(usize::from(l).max(2)..).unwrap_or_default();
    }
    r
}

fn opcion(r: &mut Vec<u8>, tipo: u8, valor: &[u8]) {
    r.push(tipo);
    r.push((valor.len() + 2) as u8);
    r.extend_from_slice(valor);
}

/// Un protocolo de control: lo que se pide y si cada lado aceptó.
#[derive(Default)]
struct Control {
    activo: bool,
    id: u8,
    intentos: u8,
    nos_aceptaron: bool,
    aceptamos: bool,
}

impl Control {
    fn abierto(&self) -> bool {
        self.activo && self.nos_aceptaron && self.aceptamos
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fase {
    Enlace,
    Autenticacion,
    Red,
    Abierto,
    Terminado,
}

/// Lo que sale de meter bytes: qué escribir en el puerto y qué paquetes IP
/// llegaron.
#[derive(Default)]
pub struct Salida {
    pub escribir: Vec<u8>,
    pub paquetes: Vec<Vec<u8>>,
}

pub struct Ppp {
    usuario: String,
    clave: String,
    trama: Vec<u8>,
    escapado: bool,
    fase: Fase,
    causa: String,
    lcp: Control,
    ipcp: Control,
    ipv6cp: Control,
    magico: u32,
    pedir_magico: bool,
    pedir_accm: bool,
    /// Lo que pidió el otro para autenticarnos: 0, PAP o CHAP.
    autenticar: u16,
    ip: [u8; 4],
    dns: [[u8; 4]; 2],
    pedir_dns: [bool; 2],
    puerta: [u8; 4],
    interfaz: [u8; 8],
}

impl Ppp {
    pub fn nuevo(apn: &Apn, magico: u32) -> Ppp {
        let mut p = Ppp {
            usuario: apn.usuario.clone(),
            clave: apn.clave.clone(),
            trama: Vec::new(),
            escapado: false,
            fase: Fase::Enlace,
            causa: String::new(),
            lcp: Control::default(),
            ipcp: Control::default(),
            ipv6cp: Control::default(),
            magico,
            pedir_magico: true,
            pedir_accm: true,
            autenticar: 0,
            ip: [0; 4],
            dns: [[0; 4]; 2],
            pedir_dns: [true; 2],
            puerta: [0; 4],
            interfaz: [0; 8],
        };
        p.lcp.activo = true;
        p.ipcp.activo = apn.tipo.quiere_v4();
        p.ipv6cp.activo = apn.tipo.quiere_v6();
        p.interfaz[4..].copy_from_slice(&magico.to_be_bytes());
        p.interfaz[3] = 1;
        p
    }

    pub fn fase(&self) -> Fase {
        self.fase
    }

    pub fn causa(&self) -> &str {
        &self.causa
    }

    /// La primera petición.
    pub fn empezar(&mut self) -> Vec<u8> {
        self.pedir(LCP)
    }

    fn pedir(&mut self, protocolo: u16) -> Vec<u8> {
        let mut o = Vec::new();
        let id = match protocolo {
            LCP => {
                opcion(&mut o, 1, &MRU.to_be_bytes());
                if self.pedir_accm {
                    opcion(&mut o, 2, &[0; 4]);
                }
                if self.pedir_magico {
                    opcion(&mut o, 5, &self.magico.to_be_bytes());
                }
                &mut self.lcp.id
            }
            IPCP => {
                opcion(&mut o, 3, &self.ip);
                for (i, tipo) in [129u8, 131].into_iter().enumerate() {
                    if self.pedir_dns[i] {
                        opcion(&mut o, tipo, &self.dns[i]);
                    }
                }
                &mut self.ipcp.id
            }
            _ => {
                opcion(&mut o, 1, &self.interfaz);
                &mut self.ipv6cp.id
            }
        };
        *id = id.wrapping_add(1);
        entramar(protocolo, &paquete(PEDIR, *id, &o))
    }

    fn terminar_con(&mut self, causa: &str) {
        self.fase = Fase::Terminado;
        self.causa = causa.into();
    }

    /// Repite lo que no tuvo respuesta. Llamar cada unos 3 segundos mientras
    /// no esté abierto.
    pub fn vencer(&mut self) -> Vec<u8> {
        let mut r = Vec::new();
        let pendientes: &[u16] = match self.fase {
            Fase::Enlace => &[LCP],
            Fase::Autenticacion if self.autenticar == PAP => &[PAP],
            Fase::Autenticacion => &[],
            Fase::Red => &[IPCP, IPV6CP],
            Fase::Abierto | Fase::Terminado => &[],
        };
        for &p in pendientes {
            if p == PAP {
                r.extend(self.pap());
                continue;
            }
            let c = match p {
                LCP => &mut self.lcp,
                IPCP => &mut self.ipcp,
                _ => &mut self.ipv6cp,
            };
            if !c.activo || c.nos_aceptaron {
                continue;
            }
            c.intentos = c.intentos.saturating_add(1);
            if c.intentos > INTENTOS {
                self.terminar_con("el otro extremo de PPP no contesta");
                break;
            }
            r.extend(self.pedir(p));
        }
        r
    }

    fn pap(&mut self) -> Vec<u8> {
        let mut c = Vec::new();
        for t in [&self.usuario, &self.clave] {
            let t = &t.as_bytes()[..t.len().min(255)];
            c.push(t.len() as u8);
            c.extend_from_slice(t);
        }
        entramar(PAP, &paquete(1, 1, &c))
    }

    fn a_la_red(&mut self, r: &mut Vec<u8>) {
        self.fase = Fase::Red;
        if self.ipcp.activo {
            r.extend(self.pedir(IPCP));
        }
        if self.ipv6cp.activo {
            r.extend(self.pedir(IPV6CP));
        }
    }

    fn revisar_abierto(&mut self) {
        let esperando = |c: &Control| c.activo && !c.abierto();
        if self.fase == Fase::Red && !esperando(&self.ipcp) && !esperando(&self.ipv6cp) {
            if self.ipcp.abierto() || self.ipv6cp.abierto() {
                self.fase = Fase::Abierto;
            } else {
                self.terminar_con("la red no aceptó ni IPv4 ni IPv6");
            }
        }
    }

    pub fn meter(&mut self, d: &[u8]) -> Salida {
        let mut s = Salida::default();
        for &b in d {
            match b {
                BANDERA => {
                    let t = core::mem::take(&mut self.trama);
                    self.escapado = false;
                    if t.len() >= 4 && fcs(&t) == BUENA {
                        self.trama_recibida(&t[..t.len() - 2], &mut s);
                    }
                }
                ESCAPE => self.escapado = true,
                _ => {
                    let b = if core::mem::take(&mut self.escapado) { b ^ 0x20 } else { b };
                    if self.trama.len() >= TOPE_TRAMA {
                        self.trama.clear();
                    }
                    self.trama.push(b);
                }
            }
        }
        s
    }

    fn trama_recibida(&mut self, t: &[u8], s: &mut Salida) {
        // Dirección, control y protocolo pueden venir abreviados.
        let t = t.strip_prefix(&[0xff, 0x03]).unwrap_or(t);
        let (protocolo, datos) = match t.first() {
            Some(&p) if p & 1 != 0 => (u16::from(p), &t[1..]),
            _ => match u16_be(t, 0) {
                Some(p) => (p, &t[2..]),
                None => return,
            },
        };
        match protocolo {
            IPV4 | IPV6 => s.paquetes.push(datos.to_vec()),
            LCP | IPCP | IPV6CP => self.control(protocolo, datos, s),
            PAP => match datos.first() {
                Some(2) if self.fase == Fase::Autenticacion => self.a_la_red(&mut s.escribir),
                Some(3) => self.terminar_con("la red rechazó el usuario o la clave (PAP)"),
                _ => {}
            },
            CHAP => self.chap(datos, s),
            otro => {
                // Protocolo que no hablamos (compresión y demás).
                let mut c = otro.to_be_bytes().to_vec();
                c.extend_from_slice(&datos[..datos.len().min(64)]);
                self.lcp.id = self.lcp.id.wrapping_add(1);
                s.escribir.extend(entramar(LCP, &paquete(RECHAZO_PROTOCOLO, self.lcp.id, &c)));
            }
        }
    }

    fn chap(&mut self, d: &[u8], s: &mut Salida) {
        let (Some(&codigo), Some(&id)) = (d.first(), d.get(1)) else { return };
        match codigo {
            1 => {
                let Some(n) = d.get(4).map(|n| usize::from(*n)) else { return };
                let Some(reto) = d.get(5..5 + n) else { return };
                let mut firmado = alloc::vec![id];
                firmado.extend_from_slice(self.clave.as_bytes());
                firmado.extend_from_slice(reto);
                let mut c = alloc::vec![16];
                c.extend_from_slice(&md5(&firmado));
                c.extend_from_slice(self.usuario.as_bytes());
                s.escribir.extend(entramar(CHAP, &paquete(2, id, &c)));
            }
            3 if self.fase == Fase::Autenticacion => self.a_la_red(&mut s.escribir),
            4 => self.terminar_con("la red rechazó el usuario o la clave (CHAP)"),
            _ => {}
        }
    }

    fn control(&mut self, protocolo: u16, d: &[u8], s: &mut Salida) {
        let (Some(&codigo), Some(&id), Some(largo)) = (d.first(), d.get(1), u16_be(d, 2)) else { return };
        let Some(cuerpo) = d.get(4..usize::from(largo).max(4)) else { return };
        let activo = match protocolo {
            IPCP => self.ipcp.activo,
            IPV6CP => self.ipv6cp.activo,
            _ => true,
        };
        if !activo {
            if codigo == PEDIR {
                s.escribir.extend(entramar(protocolo, &paquete(TERMINADO, id, &[])));
            }
            return;
        }
        match codigo {
            PEDIR => self.piden(protocolo, id, cuerpo, s),
            ACEPTAR => {
                let c = match protocolo {
                    LCP => &mut self.lcp,
                    IPCP => &mut self.ipcp,
                    _ => &mut self.ipv6cp,
                };
                if id == c.id {
                    c.nos_aceptaron = true;
                }
            }
            CORREGIR | RECHAZAR => {
                for (tipo, v) in opciones(cuerpo) {
                    match (protocolo, tipo, codigo) {
                        (LCP, 2, RECHAZAR) => self.pedir_accm = false,
                        (LCP, 5, RECHAZAR) => self.pedir_magico = false,
                        (IPCP, 3, CORREGIR) => {
                            if let Ok(v) = <[u8; 4]>::try_from(v) {
                                self.ip = v;
                            }
                        }
                        (IPCP, 129 | 131, _) => {
                            let i = usize::from(tipo == 131);
                            match <[u8; 4]>::try_from(v) {
                                Ok(v) if codigo == CORREGIR => self.dns[i] = v,
                                _ => self.pedir_dns[i] = false,
                            }
                        }
                        (IPV6CP, 1, CORREGIR) => {
                            if let Ok(v) = <[u8; 8]>::try_from(v) {
                                self.interfaz = v;
                            }
                        }
                        (IPV6CP, 1, RECHAZAR) => self.ipv6cp.activo = false,
                        _ => {}
                    }
                }
                let c = match protocolo {
                    LCP => &mut self.lcp,
                    IPCP => &mut self.ipcp,
                    _ => &mut self.ipv6cp,
                };
                c.intentos = c.intentos.saturating_add(1);
                if c.intentos > INTENTOS {
                    self.terminar_con("PPP no llega a un acuerdo");
                    return;
                }
                if c.activo {
                    s.escribir.extend(self.pedir(protocolo));
                }
            }
            TERMINAR => {
                s.escribir.extend(entramar(protocolo, &paquete(TERMINADO, id, &[])));
                if protocolo == LCP {
                    self.terminar_con("la red cerró el enlace PPP");
                }
            }
            ECO if protocolo == LCP => {
                let mut c = self.magico.to_be_bytes().to_vec();
                c.extend_from_slice(cuerpo.get(4..).unwrap_or_default());
                s.escribir.extend(entramar(LCP, &paquete(RESPUESTA_ECO, id, &c)));
            }
            RECHAZO_PROTOCOLO if protocolo == LCP => match u16_be(cuerpo, 0) {
                Some(IPCP) => self.ipcp.activo = false,
                Some(IPV6CP) => self.ipv6cp.activo = false,
                _ => {}
            },
            _ => {}
        }
        match (self.fase, protocolo) {
            (Fase::Enlace, LCP) if self.lcp.abierto() => match self.autenticar {
                PAP => {
                    self.fase = Fase::Autenticacion;
                    s.escribir.extend(self.pap());
                }
                CHAP => self.fase = Fase::Autenticacion,
                _ => self.a_la_red(&mut s.escribir),
            },
            _ => self.revisar_abierto(),
        }
    }

    /// El otro pide sus opciones: se aceptan las que se entienden.
    fn piden(&mut self, protocolo: u16, id: u8, cuerpo: &[u8], s: &mut Salida) {
        let mut rechazadas = Vec::new();
        let mut corregidas = Vec::new();
        for (tipo, v) in opciones(cuerpo) {
            match (protocolo, tipo) {
                // MRU, ACCM, número mágico y las compresiones de cabecera.
                (LCP, 1 | 2 | 5 | 7 | 8) => {}
                (LCP, 3) => match u16_be(v, 0) {
                    Some(PAP) => self.autenticar = PAP,
                    Some(CHAP) if v.get(2) == Some(&5) => self.autenticar = CHAP,
                    // Otra cosa: se propone CHAP con MD5.
                    _ => opcion(&mut corregidas, 3, &[0xc2, 0x23, 5]),
                },
                (IPCP, 3) if v.len() == 4 => self.puerta.copy_from_slice(v),
                (IPV6CP, 1) if v.len() == 8 => {}
                _ => opcion(&mut rechazadas, tipo, v),
            }
        }
        let (codigo, respuesta) = if !rechazadas.is_empty() {
            (RECHAZAR, rechazadas)
        } else if !corregidas.is_empty() {
            (CORREGIR, corregidas)
        } else {
            (ACEPTAR, cuerpo.to_vec())
        };
        let c = match protocolo {
            LCP => &mut self.lcp,
            IPCP => &mut self.ipcp,
            _ => &mut self.ipv6cp,
        };
        c.aceptamos = codigo == ACEPTAR;
        s.escribir.extend(entramar(protocolo, &paquete(codigo, id, &respuesta)));
    }

    /// Pide cerrar el enlace.
    pub fn cerrar(&mut self) -> Vec<u8> {
        self.fase = Fase::Terminado;
        self.lcp.id = self.lcp.id.wrapping_add(1);
        entramar(LCP, &paquete(TERMINAR, self.lcp.id, &[]))
    }

    /// Un paquete IP hacia la red; nada si el enlace no está abierto.
    pub fn enviar_ip(&self, p: &[u8]) -> Option<Vec<u8>> {
        if self.fase != Fase::Abierto {
            return None;
        }
        match p.first()? >> 4 {
            4 if self.ipcp.abierto() => Some(entramar(IPV4, p)),
            6 if self.ipv6cp.abierto() => Some(entramar(IPV6, p)),
            _ => None,
        }
    }

    pub fn configuracion(&self) -> ConfigIp {
        let mut c = ConfigIp { mtu: Some(MRU), ..ConfigIp::default() };
        if self.ipcp.abierto() {
            c.v4 = Some(ConfigIp4 {
                direccion: self.ip,
                prefijo: 32,
                puerta: self.puerta,
                dns: self.dns.iter().copied().filter(|d| *d != [0; 4]).collect(),
            });
        }
        if self.ipv6cp.abierto() {
            // Solo la de enlace local; la global la anuncia la red (RA).
            let mut d = [0u8; 16];
            d[..2].copy_from_slice(&[0xfe, 0x80]);
            d[8..].copy_from_slice(&self.interfaz);
            c.v6 = Some(ConfigIp6 { direccion: d, prefijo: 64, puerta: [0; 16], dns: Vec::new() });
        }
        c
    }
}
