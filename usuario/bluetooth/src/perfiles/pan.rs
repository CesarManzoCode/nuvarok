//! Red personal (PAN sobre BNEP): usar la conexión de un aparato (un teléfono
//! que comparte la suya) o darle la de esta máquina. Cada enlace es una
//! interfaz Ethernet que este servicio ofrece a `red`.
//!
//! Los números son los de BNEP 1.0 y PAN 1.0.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::{Canal, Puerto};
use bluetooth_pila::Suceso;
use bluetooth_pila::datos::{Direccion, Uuid};
use bluetooth_pila::l2cap::{IdCanal, Modo, Nivel, Opciones};
use bluetooth_pila::sdp::{Elemento, Registro};
use red::ofrecida::AVISO;
use red::{InterfazOfrecida, Oferta};

use crate::perfil::{Contexto, Perfil};

pub const PERFIL: &str = "red";

const PSM: u16 = 0x000f;
const UUID_BNEP: u16 = 0x000f;
const PANU: u16 = 0x1115;
const NAP: u16 = 0x1116;
/// El mínimo que pide BNEP al canal.
const MTU_BNEP: u16 = 1691;
const MTU_RED: u16 = 1500;
/// Tramas que se sacan de `red` de una vez.
const TANDA: usize = 32;
const PLAZO_CONECTAR: i64 = 30_000_000_000;
const PLAZO_ARRANQUE: i64 = 10_000_000_000;
const INTENTOS: u8 = 3;

/// Tipos de paquete BNEP (7 bits) y el bit de «sigue una extensión».
mod tipo {
    pub const GENERAL: u8 = 0x00;
    pub const CONTROL: u8 = 0x01;
    pub const COMPRIMIDO: u8 = 0x02;
    pub const SOLO_ORIGEN: u8 = 0x03;
    pub const SOLO_DESTINO: u8 = 0x04;
    pub const EXTENSION: u8 = 0x80;
}

mod control {
    pub const NO_ENTENDIDO: u8 = 0x00;
    pub const PEDIR_CONEXION: u8 = 0x01;
    pub const RESPUESTA_CONEXION: u8 = 0x02;
    pub const FILTRO_TIPOS: u8 = 0x03;
    pub const RESPUESTA_TIPOS: u8 = 0x04;
    pub const FILTRO_GRUPOS: u8 = 0x05;
    pub const RESPUESTA_GRUPOS: u8 = 0x06;
}

/// Respuestas al pedir conexión.
const BIEN: u16 = 0x0000;
const SERVICIO_NO_VALIDO: u16 = 0x0003;
/// Respuesta a un filtro que no se aplica.
const FILTRO_NO_ADMITIDO: u16 = 0x0001;

fn opciones() -> Opciones {
    Opciones { mtu: MTU_BNEP, modo: Modo::Basico, nivel: Nivel::Cifrado }
}

/// La dirección de Bluetooth como MAC (el byte más significativo primero).
fn mac(mut b: [u8; 6]) -> [u8; 6] {
    b.reverse();
    b
}

struct Enlace {
    canal: Option<IdCanal>,
    /// Lo abrió el otro: se le da la red de aquí.
    sirviendo: bool,
    listo: bool,
    interfaz: Option<InterfazOfrecida>,
    /// La MAC de la interfaz de este lado.
    mac: [u8; 6],
    ficha: u32,
    observada: bool,
    plazo: Option<i64>,
    intentos: u8,
}

#[derive(Default)]
pub struct Pan {
    red: Option<red::Cliente>,
    enlaces: BTreeMap<Direccion, Enlace>,
    /// A quiénes se les da la red si la piden.
    permitidos: BTreeSet<Direccion>,
    /// Lo último que pasó con cada uno.
    notas: BTreeMap<Direccion, String>,
    /// Esperas que hay que cancelar.
    soltar: Vec<u32>,
    siguiente: u32,
    anunciado: bool,
}

/// Un registro PAN: L2CAP, BNEP 1.0 con los tipos de trama, y el perfil.
fn registro(clase: u16, nombre: &str) -> Registro {
    let u = Uuid::de16;
    let tipos = Elemento::Secuencia(vec![Elemento::u16(0x0800), Elemento::u16(0x0806), Elemento::u16(0x86dd)]);
    let encima = [Elemento::Uuid(u(UUID_BNEP)), Elemento::u16(0x0100), tipos];
    let mut r = Registro::l2cap(&[u(clase)], PSM, &encima, nombre, Some((u(clase), 0x0100)));
    // Seguridad: la del enlace.
    r.0.insert(0x030a, Elemento::u16(0x0001));
    r
}

fn respuesta(tipo: u8, codigo: u16) -> Vec<u8> {
    let [a, b] = codigo.to_be_bytes();
    vec![tipo::CONTROL, tipo, a, b]
}

/// Salta las extensiones que siguen a una cabecera con el bit puesto.
fn sin_extensiones(mut d: &[u8], mut hay: bool) -> Option<&[u8]> {
    while hay {
        let (&[t, largo], resto) = d.split_first_chunk::<2>()?;
        d = resto.get(usize::from(largo)..)?;
        hay = t & tipo::EXTENSION != 0;
    }
    Some(d)
}

impl Pan {
    fn quitar(&mut self, ctx: &mut Contexto, d: Direccion, motivo: &str) {
        let Some(mut e) = self.enlaces.remove(&d) else { return };
        if e.observada {
            self.soltar.push(e.ficha);
        }
        // Soltar la interfaz la quita de `red`.
        e.interfaz = None;
        if let Some(c) = e.canal.take() {
            ctx.pila.cerrar(c, ctx.ahora);
        }
        ctx.avisos.push(format!("{d}: red: {motivo}"));
        self.notas.insert(d, String::from(motivo));
    }

    fn nuevo(&mut self, sirviendo: bool, mac: [u8; 6], plazo: i64) -> Enlace {
        self.siguiente = self.siguiente.wrapping_add(1);
        Enlace {
            canal: None,
            sirviendo,
            listo: false,
            interfaz: None,
            mac,
            ficha: self.siguiente,
            observada: false,
            plazo: Some(plazo),
            intentos: 0,
        }
    }

    fn pedir_conexion(ctx: &mut Contexto, e: &mut Enlace) -> Result<(), &'static str> {
        let Some(c) = e.canal else { return Ok(()) };
        let [a, b] = NAP.to_be_bytes();
        let [x, y] = PANU.to_be_bytes();
        e.intentos = e.intentos.saturating_add(1);
        e.plazo = Some(ctx.ahora.saturating_add(PLAZO_ARRANQUE));
        // Largo de cada UUID, destino y origen.
        ctx.pila.enviar(c, &[tipo::CONTROL, control::PEDIR_CONEXION, 2, a, b, x, y], ctx.ahora)
    }

    /// El enlace quedó acordado: se ofrece la interfaz a `red`.
    fn levantar(&mut self, ctx: &mut Contexto, d: Direccion) {
        let Some(e) = self.enlaces.get_mut(&d) else { return };
        e.listo = true;
        e.plazo = None;
        let Some(red) = &self.red else { return self.quitar(ctx, d, "no hay servicio de red en esta máquina") };
        let nombre = format!("bnep{}", e.ficha);
        let chip = format!("{d}");
        let oferta =
            Oferta { nombre: &nombre, mac: e.mac, mtu: MTU_RED, metrica: 0, casillas: 0, controlador: "bluetooth", chip: &chip };
        match red.ofrecer(&oferta) {
            Ok(mut i) => {
                i.informar_enlace(true, 0, 2);
                if e.sirviendo
                    && let Err(f) = red.compartir(i.id(), true)
                {
                    ctx.avisos.push(format!("{d}: red: no se le puede repartir dirección: {f}"));
                }
                e.interfaz = Some(i);
                let texto = if e.sirviendo { "usa la red de esta máquina" } else { "conectada a su red" };
                ctx.avisos.push(format!("{d}: red: {texto} (interfaz {nombre})"));
                self.notas.insert(d, format!("{texto} (interfaz {nombre})"));
            }
            Err(f) => {
                let t = format!("`red` no aceptó la interfaz: {f}");
                self.quitar(ctx, d, &t);
            }
        }
    }

    fn controlar(&mut self, ctx: &mut Contexto, d: Direccion, c: IdCanal, que: u8, datos: &[u8]) {
        match que {
            control::PEDIR_CONEXION => {
                let Some(e) = self.enlaces.get(&d).filter(|e| e.sirviendo) else { return };
                let listo = e.listo;
                // [largo][destino][origen]; del UUID cuentan los 16 bits.
                let pide = datos.split_first().and_then(|(&n, r)| {
                    let corto = |u: &[u8]| match u.len() {
                        2 => Some(u16::from_be_bytes([u[0], u[1]])),
                        4 | 16 => Some(u16::from_be_bytes([u[2], u[3]])),
                        _ => None,
                    };
                    let n = usize::from(n);
                    Some((corto(r.get(..n)?)?, corto(r.get(n..n.checked_mul(2)?)?)?))
                });
                let codigo = if pide == Some((NAP, PANU)) { BIEN } else { SERVICIO_NO_VALIDO };
                let _ = ctx.pila.enviar(c, &respuesta(control::RESPUESTA_CONEXION, codigo), ctx.ahora);
                // Si repite la petición, ya está levantada.
                if codigo == BIEN && !listo {
                    self.levantar(ctx, d);
                }
            }
            control::RESPUESTA_CONEXION => {
                if self.enlaces.get(&d).is_none_or(|e| e.sirviendo || e.listo) {
                    return;
                }
                match datos.first_chunk::<2>().map(|b| u16::from_be_bytes(*b)) {
                    Some(BIEN) => self.levantar(ctx, d),
                    r => {
                        let t = format!("el aparato no dio la conexión (BNEP {:#06x})", r.unwrap_or(0xffff));
                        self.quitar(ctx, d, &t);
                    }
                }
            }
            // No se filtra: se le dice que no, y manda todo.
            control::FILTRO_TIPOS => {
                let _ = ctx.pila.enviar(c, &respuesta(control::RESPUESTA_TIPOS, FILTRO_NO_ADMITIDO), ctx.ahora);
            }
            control::FILTRO_GRUPOS => {
                let _ = ctx.pila.enviar(c, &respuesta(control::RESPUESTA_GRUPOS, FILTRO_NO_ADMITIDO), ctx.ahora);
            }
            control::NO_ENTENDIDO | control::RESPUESTA_TIPOS | control::RESPUESTA_GRUPOS => {}
            otro => {
                let _ = ctx.pila.enviar(c, &[tipo::CONTROL, control::NO_ENTENDIDO, otro], ctx.ahora);
            }
        }
    }

    /// Un paquete BNEP que llegó por el enlace de `d`.
    fn recibido(&mut self, ctx: &mut Contexto, d: Direccion, datos: &[u8]) {
        let Some((&primero, resto)) = datos.split_first() else { return };
        let extension = primero & tipo::EXTENSION != 0;
        let Some(e) = self.enlaces.get_mut(&d) else { return };
        let Some(c) = e.canal else { return };
        if primero & !tipo::EXTENSION == tipo::CONTROL {
            let Some((&que, resto)) = resto.split_first() else { return };
            self.controlar(ctx, d, c, que, resto);
            return;
        }
        // La trama Ethernet: las direcciones que falten son las del enlace.
        let propia = mac(ctx.pila.info().direccion);
        let suya = mac(d.bytes);
        let partido = match primero & !tipo::EXTENSION {
            tipo::GENERAL => resto.split_first_chunk::<12>().map(|(a, r)| {
                let (mut para, mut de) = ([0; 6], [0; 6]);
                para.copy_from_slice(&a[..6]);
                de.copy_from_slice(&a[6..]);
                (para, de, r)
            }),
            tipo::COMPRIMIDO => Some((e.mac, suya, resto)),
            tipo::SOLO_ORIGEN => resto.split_first_chunk::<6>().map(|(a, r)| (e.mac, *a, r)),
            tipo::SOLO_DESTINO => resto.split_first_chunk::<6>().map(|(a, r)| (*a, suya, r)),
            _ => None,
        };
        let Some((para, de, resto)) = partido else { return };
        let Some((protocolo, resto)) = resto.split_first_chunk::<2>() else { return };
        let Some(carga) = sin_extensiones(resto, extension) else { return };
        let Some(i) = &mut e.interfaz else { return };
        let para = if para == propia { e.mac } else { para };
        let mut trama = Vec::with_capacity(14 + carga.len());
        trama.extend_from_slice(&para);
        trama.extend_from_slice(&de);
        trama.extend_from_slice(protocolo);
        trama.extend_from_slice(carga);
        // Con el anillo lleno se pierde, como en cualquier tarjeta.
        let _ = i.entregar(&trama);
    }
}

impl Perfil for Pan {
    fn nombre(&self) -> &'static str {
        PERFIL
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        ctx.pila.escuchar(false, PSM, opciones());
        ctx.pila.publicar(registro(PANU, "Personal Ad-hoc User Service"));
    }

    fn red(&mut self, canal: &mut Option<Canal>) {
        if let Some(c) = canal.take() {
            self.red = Some(red::Cliente::nuevo(c));
        }
    }

    fn observar(&mut self, puerto: &Puerto, base: u64) {
        for ficha in self.soltar.drain(..) {
            let _ = puerto.cancelar_espera(base + u64::from(ficha));
        }
        for e in self.enlaces.values_mut().filter(|e| !e.observada) {
            let Some(i) = &e.interfaz else { continue };
            let clave = base + u64::from(e.ficha);
            match puerto.observar(i.eventos(), clave, AVISO | senales::PAR_CERRADO, modo_espera::NIVEL) {
                Ok(()) => e.observada = true,
                Err(f) => biblioteca::eprintln!("bluetooth: no se puede observar la interfaz de red: {}", f.nombre()),
            }
        }
    }

    fn listo(&mut self, ctx: &mut Contexto, ficha: u64) {
        let Some((&d, e)) = self.enlaces.iter_mut().find(|(_, e)| u64::from(e.ficha) == ficha) else { return };
        let (Some(i), Some(c)) = (&mut e.interfaz, e.canal) else { return };
        let tramas = match i.sacar(TANDA) {
            Ok(t) => t,
            Err(f) => {
                let t = format!("los anillos con `red` se rompieron: {f:?}");
                return self.quitar(ctx, d, &t);
            }
        };
        if tramas.is_empty() && i.cerrada() {
            return self.quitar(ctx, d, "`red` quitó la interfaz");
        }
        for t in tramas {
            // Con el canal atascado se pierde: es una red.
            if !ctx.pila.libre(c) {
                break;
            }
            let mut p = Vec::with_capacity(t.len() + 1);
            p.push(tipo::GENERAL);
            p.extend_from_slice(&t);
            if p.len() <= usize::from(ctx.pila.mtu(c)) {
                let _ = ctx.pila.enviar(c, &p, ctx.ahora);
            }
        }
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::CanalAbierto { de, id, psm: PSM, entrante } => {
                if *entrante {
                    if !self.permitidos.contains(de) || self.enlaces.contains_key(de) {
                        ctx.pila.cerrar(*id, ctx.ahora);
                        ctx.avisos.push(format!("{de} pide la red de esta máquina: hay que permitírselo antes"));
                        return true;
                    }
                    let mut m = mac(ctx.pila.info().direccion);
                    let e = self.nuevo(true, m, ctx.ahora.saturating_add(PLAZO_CONECTAR));
                    // Cada interfaz ofrecida necesita su MAC: las demás, locales.
                    if !self.enlaces.is_empty() {
                        m[0] |= 0x02;
                        m[5] ^= e.ficha as u8;
                    }
                    self.enlaces.insert(*de, Enlace { canal: Some(*id), mac: m, ..e });
                } else {
                    match self.enlaces.get_mut(de).filter(|e| !e.sirviendo && e.canal.is_none()) {
                        Some(e) => {
                            e.canal = Some(*id);
                            if let Err(t) = Pan::pedir_conexion(ctx, e) {
                                self.quitar(ctx, *de, t);
                            }
                        }
                        None => ctx.pila.cerrar(*id, ctx.ahora),
                    }
                }
                true
            }
            Suceso::CanalDatos { id, datos } => {
                let Some((&d, _)) = self.enlaces.iter().find(|(_, e)| e.canal == Some(*id)) else { return false };
                self.recibido(ctx, d, datos);
                true
            }
            Suceso::CanalCerrado { id, motivo, .. } => {
                let Some((&d, e)) = self.enlaces.iter_mut().find(|(_, e)| e.canal == Some(*id)) else { return false };
                e.canal = None;
                let t = format!("se cerró el canal: {motivo}");
                self.quitar(ctx, d, &t);
                true
            }
            _ => false,
        }
    }

    fn conectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.enlaces.get(&d).is_some_and(|e| !e.sirviendo && e.canal.is_none())
            && let Err(t) = ctx.pila.abrir_canal(d, PSM, opciones(), ctx.ahora)
        {
            self.quitar(ctx, d, t);
        }
    }

    fn desconectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if let Some(e) = self.enlaces.get_mut(&d) {
            e.canal = None;
            self.quitar(ctx, d, "se perdió la conexión");
        }
    }

    /// `conectar` y `desconectar` (usar su red), `compartir` y `no-compartir`
    /// (darle la de aquí). Devuelve cómo queda, en texto.
    fn pedir(
        &mut self,
        ctx: &mut Contexto,
        d: Direccion,
        datos: &[u8],
        _manijas: Vec<biblioteca::canal::ManijaRecibida>,
    ) -> Result<Vec<u8>, String> {
        let texto = match datos {
            b"conectar" => {
                if self.red.is_none() {
                    return Err(String::from("no hay servicio de red en esta máquina"));
                }
                if self.enlaces.contains_key(&d) {
                    return Err(String::from("ya hay un enlace de red con ese aparato"));
                }
                let propia = mac(ctx.pila.info().direccion);
                let e = self.nuevo(false, propia, ctx.ahora.saturating_add(PLAZO_CONECTAR));
                self.enlaces.insert(d, e);
                ctx.pila.conectar(d, ctx.ahora);
                // Con la conexión ya puesta, el canal se abre ahora; si no, al
                // conectar.
                let _ = ctx.pila.abrir_canal(d, PSM, opciones(), ctx.ahora);
                "conectando a su red…"
            }
            b"desconectar" => {
                self.quitar(ctx, d, "desconectada");
                "desconectada"
            }
            b"compartir" => {
                if self.red.is_none() {
                    return Err(String::from("no hay servicio de red en esta máquina"));
                }
                if !core::mem::replace(&mut self.anunciado, true) {
                    ctx.pila.publicar(registro(NAP, "Network Access Point Service"));
                }
                self.permitidos.insert(d);
                "cuando ese aparato pida la red, la tendrá"
            }
            b"no-compartir" => {
                self.permitidos.remove(&d);
                if self.enlaces.get(&d).is_some_and(|e| e.sirviendo) {
                    self.quitar(ctx, d, "se dejó de compartir");
                }
                "ya no se le comparte"
            }
            b"estado" => return Ok(self.notas.get(&d).cloned().unwrap_or_else(|| String::from("sin red")).into_bytes()),
            _ => return Err(String::from("pedido desconocido")),
        };
        Ok(Vec::from(texto.as_bytes()))
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        self.enlaces.get(&d).filter(|e| e.listo).map(|e| {
            String::from(if e.sirviendo { "usa nuestra red" } else { "en su red" })
        })
    }

    fn plazo(&self) -> Option<i64> {
        self.enlaces.values().filter_map(|e| e.plazo).min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        let vencidos: Vec<Direccion> =
            self.enlaces.iter().filter(|(_, e)| e.plazo.is_some_and(|p| ctx.ahora >= p)).map(|(&d, _)| d).collect();
        for d in vencidos {
            let Some(e) = self.enlaces.get_mut(&d) else { continue };
            // La petición de conexión se repite unas veces.
            if !e.sirviendo && e.canal.is_some() && e.intentos < INTENTOS && Pan::pedir_conexion(ctx, e).is_ok() {
                continue;
            }
            self.quitar(ctx, d, "el aparato no contestó a tiempo");
        }
    }
}
