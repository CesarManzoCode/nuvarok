//! RFCOMM: puertos serie sobre L2CAP (TS 07.10 como lo usa Bluetooth), con
//! control de flujo por créditos.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec;
use alloc::vec::Vec;

use crate::datos::juntar;

const SABM: u8 = 0x2f;
const UA: u8 = 0x63;
const DM: u8 = 0x0f;
const DISC: u8 = 0x43;
const UIH: u8 = 0xef;
/// El bit P/F del control.
const PF: u8 = 0x10;

// Tipos de los mensajes del canal de control.
const PN: u8 = 0x20;
const PRUEBA: u8 = 0x08;
const FCON: u8 = 0x28;
const FCOFF: u8 = 0x18;
const MSC: u8 = 0x38;
const RPN: u8 = 0x24;
const RLS: u8 = 0x14;
const NSC: u8 = 0x04;

// Señales V.24 de MSC.
const V24_FC: u8 = 0x02;
const V24_PROPIAS: u8 = 0x04 | 0x08 | 0x80;

const CREDITOS_INICIALES: u8 = 7;
const CREDITOS_META: u16 = 32;
const PLAZO_NS: i64 = 30_000_000_000;
/// Lo que se guarda por canal esperando créditos.
const MAX_COLA: usize = 64 * 1024;
const MAX_DLC: usize = 61;

fn tabla(mut c: u8, b: u8) -> u8 {
    c ^= b;
    for _ in 0..8 {
        c = if c & 1 != 0 { (c >> 1) ^ 0xe0 } else { c >> 1 };
    }
    c
}

fn crc(datos: &[u8]) -> u8 {
    datos.iter().fold(0xff, |c, &b| tabla(c, b))
}

fn direccion(cr: bool, dlci: u8) -> u8 {
    (dlci & 0x3f) << 2 | u8::from(cr) << 1 | 1
}

/// Arma una trama; `creditos` solo en UIH de datos.
fn trama(dir: u8, control: u8, creditos: Option<u8>, datos: &[u8]) -> Vec<u8> {
    let mut t = vec![dir, control];
    if datos.len() < 128 {
        t.push((datos.len() as u8) << 1 | 1);
    } else {
        t.extend_from_slice(&((datos.len() as u16) << 1).to_le_bytes());
    }
    // La comprobación cubre dirección y control; fuera de UIH, también el largo.
    let cubierto = if control & !PF == UIH { 2 } else { 3 };
    let fcs = 0xff - crc(&t[..cubierto]);
    if let Some(c) = creditos {
        t.push(c);
    }
    t.extend_from_slice(datos);
    t.push(fcs);
    t
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Estado {
    /// Falta que se abra el canal de control.
    Esperando,
    /// Se negocian los parámetros.
    Negociando,
    /// Se mandó SABM.
    Abriendo,
    Abierto,
    Cerrando,
}

struct Dlc {
    estado: Estado,
    mtu: usize,
    con_creditos: bool,
    creditos_tx: u16,
    creditos_rx: u16,
    detenido: bool,
    cola: VecDeque<u8>,
    vence: Option<i64>,
}

impl Dlc {
    fn nuevo(estado: Estado, mtu: usize) -> Dlc {
        Dlc {
            estado,
            mtu,
            con_creditos: false,
            creditos_tx: 0,
            creditos_rx: 0,
            detenido: false,
            cola: VecDeque::new(),
            vence: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EventoRfcomm {
    Abierto(u8),
    Datos(u8, Vec<u8>),
    Cerrado(u8),
    /// Se acabó la sesión: hay que cerrar el canal L2CAP.
    SesionCerrada,
}

/// Una sesión: un canal L2CAP con un canal de control y los de datos.
pub struct Sesion {
    iniciador: bool,
    /// Lo más que lleva una trama.
    mtu: usize,
    lista: bool,
    dlcs: BTreeMap<u8, Dlc>,
    /// Tramas por mandar por L2CAP.
    pub salida: VecDeque<Vec<u8>>,
    pub eventos: VecDeque<EventoRfcomm>,
    vence: Option<i64>,
    detenida: bool,
}

impl Sesion {
    /// `mtu_l2cap` es el del canal; el iniciador abre el canal de control.
    pub fn nueva(iniciador: bool, mtu_l2cap: u16, ahora: i64) -> Sesion {
        let mut s = Sesion {
            iniciador,
            mtu: usize::from(mtu_l2cap).saturating_sub(5).clamp(23, 32_767),
            lista: false,
            dlcs: BTreeMap::new(),
            salida: VecDeque::new(),
            eventos: VecDeque::new(),
            vence: None,
            detenida: false,
        };
        if iniciador {
            s.salida.push_back(trama(direccion(true, 0), SABM | PF, None, &[]));
            s.vence = Some(ahora.saturating_add(PLAZO_NS));
        }
        s
    }

    fn respuesta(&mut self, dlci: u8, control: u8) {
        self.salida.push_back(trama(direccion(!self.iniciador, dlci), control | PF, None, &[]));
    }

    fn orden(&mut self, dlci: u8, control: u8) {
        self.salida.push_back(trama(direccion(self.iniciador, dlci), control | PF, None, &[]));
    }

    /// Un mensaje por el canal de control.
    fn control(&mut self, tipo: u8, es_orden: bool, datos: &[u8]) {
        let n = datos.len().min(127);
        let m = juntar(&[&[tipo << 2 | u8::from(es_orden) << 1 | 1, (n as u8) << 1 | 1], &datos[..n]]);
        self.salida.push_back(trama(direccion(self.iniciador, 0), UIH, None, &m));
    }

    fn parametros(&mut self, dlci: u8, es_orden: bool) {
        let Some(d) = self.dlcs.get(&dlci) else { return };
        // 0xF0 pide créditos y 0xE0 los acepta.
        let flujo = if es_orden {
            0xf0
        } else if d.con_creditos {
            0xe0
        } else {
            0
        };
        let creditos = if flujo != 0 { CREDITOS_INICIALES } else { 0 };
        let [a, b] = (d.mtu as u16).to_le_bytes();
        self.control(PN, es_orden, &[dlci, flujo, 7, 0, a, b, 0, creditos]);
    }

    fn senales(&mut self, dlci: u8, es_orden: bool, v24: u8) {
        self.control(MSC, es_orden, &[direccion(true, dlci), v24 | 1]);
    }

    /// El bit de dirección de los DLCI que abre el otro (canales propios); el
    /// de los que se abren desde aquí es el contrario.
    pub fn bit_entrante(&self) -> u8 {
        u8::from(self.iniciador)
    }

    /// Abre un canal de servidor del otro; devuelve su DLCI.
    pub fn abrir(&mut self, canal: u8, ahora: i64) -> Option<u8> {
        if !(1..=30).contains(&canal) || self.dlcs.len() >= MAX_DLC {
            return None;
        }
        // El bit de dirección apunta al lado que no inició la sesión.
        let dlci = canal << 1 | u8::from(!self.iniciador);
        if self.dlcs.contains_key(&dlci) {
            return None;
        }
        let mut d = Dlc::nuevo(Estado::Esperando, self.mtu);
        d.vence = Some(ahora.saturating_add(PLAZO_NS));
        self.dlcs.insert(dlci, d);
        if self.lista {
            self.negociar(dlci);
        }
        Some(dlci)
    }

    fn negociar(&mut self, dlci: u8) {
        if let Some(d) = self.dlcs.get_mut(&dlci) {
            d.estado = Estado::Negociando;
        }
        self.parametros(dlci, true);
    }

    pub fn cerrar(&mut self, dlci: u8, ahora: i64) {
        let Some(d) = self.dlcs.get_mut(&dlci) else { return };
        if d.estado == Estado::Esperando {
            self.quitar(dlci);
            return;
        }
        d.estado = Estado::Cerrando;
        d.vence = Some(ahora.saturating_add(PLAZO_NS));
        self.orden(dlci, DISC);
    }

    fn quitar(&mut self, dlci: u8) {
        if self.dlcs.remove(&dlci).is_some() {
            self.eventos.push_back(EventoRfcomm::Cerrado(dlci));
        }
        if self.dlcs.is_empty() && self.lista {
            self.lista = false;
            self.orden(0, DISC);
            self.eventos.push_back(EventoRfcomm::SesionCerrada);
        }
    }

    fn terminar(&mut self) {
        let todos: Vec<u8> = self.dlcs.keys().copied().collect();
        self.dlcs.clear();
        for d in todos {
            self.eventos.push_back(EventoRfcomm::Cerrado(d));
        }
        self.lista = false;
        self.vence = None;
        self.eventos.push_back(EventoRfcomm::SesionCerrada);
    }

    pub fn enviar(&mut self, dlci: u8, datos: &[u8]) -> Result<(), &'static str> {
        let d = self.dlcs.get_mut(&dlci).filter(|d| d.estado == Estado::Abierto).ok_or("el canal no está abierto")?;
        if d.cola.len() + datos.len() > MAX_COLA {
            return Err("el otro no está recibiendo: cola llena");
        }
        d.cola.extend(datos);
        self.bombear(dlci);
        Ok(())
    }

    /// Manda lo que los créditos permitan.
    fn bombear(&mut self, dlci: u8) {
        let dir = direccion(self.iniciador, dlci);
        let detenida = self.detenida;
        let Some(d) = self.dlcs.get_mut(&dlci) else { return };
        while d.estado == Estado::Abierto
            && !d.cola.is_empty()
            && (if d.con_creditos { d.creditos_tx > 0 } else { !d.detenido && !detenida })
        {
            // El byte de créditos que pueda llevar la trama se descuenta.
            let n = d.cola.len().min(d.mtu.saturating_sub(1).max(1));
            let datos: Vec<u8> = d.cola.drain(..n).collect();
            if d.con_creditos {
                d.creditos_tx -= 1;
            }
            self.salida.push_back(trama(dir, UIH, None, &datos));
        }
    }

    /// Devuelve créditos al otro cuando le quedan pocos.
    fn reponer(&mut self, dlci: u8) {
        let dir = direccion(self.iniciador, dlci);
        let Some(d) = self.dlcs.get_mut(&dlci) else { return };
        if d.con_creditos && d.estado == Estado::Abierto && d.creditos_rx < CREDITOS_META / 2 {
            let dar = CREDITOS_META - d.creditos_rx;
            d.creditos_rx = CREDITOS_META;
            self.salida.push_back(trama(dir, UIH | PF, Some(dar as u8), &[]));
        }
    }

    fn abierto(&mut self, dlci: u8) {
        if let Some(d) = self.dlcs.get_mut(&dlci) {
            d.estado = Estado::Abierto;
            d.vence = None;
        }
        self.senales(dlci, true, V24_PROPIAS);
        self.eventos.push_back(EventoRfcomm::Abierto(dlci));
        self.reponer(dlci);
    }

    /// Una trama llegada por L2CAP. `ofrecidos`: los canales de este equipo.
    pub fn recibir(&mut self, datos: &[u8], ofrecidos: &BTreeSet<u8>) {
        let Some((&fcs, resto)) = datos.split_last() else { return };
        let [dir, control, l0, carga @ ..] = resto else { return };
        let mut carga = carga;
        let (dir, control, l0) = (*dir, *control, *l0);
        let mut largo = usize::from(l0 >> 1);
        let mut cabeza = 3;
        if l0 & 1 == 0 {
            let Some((&l1, sigue)) = carga.split_first() else { return };
            largo |= usize::from(l1) << 7;
            carga = sigue;
            cabeza = 4;
        }
        let tipo = control & !PF;
        let cubierto = if tipo == UIH { 2 } else { cabeza };
        if datos.get(..cubierto).map(|c| 0xff - crc(c)) != Some(fcs) {
            return;
        }
        let dlci = dir >> 2;
        match tipo {
            SABM => {
                if dlci == 0 {
                    self.lista = true;
                    self.vence = None;
                    self.respuesta(0, UA);
                } else if self.dlcs.contains_key(&dlci) || self.acepta(dlci, ofrecidos) {
                    self.dlcs.entry(dlci).or_insert_with(|| Dlc::nuevo(Estado::Abriendo, 127));
                    self.respuesta(dlci, UA);
                    self.abierto(dlci);
                } else {
                    self.respuesta(dlci, DM);
                }
            }
            UA => {
                if dlci == 0 {
                    if !self.lista && self.iniciador {
                        self.lista = true;
                        self.vence = None;
                        let pendientes: Vec<u8> = self.dlcs.keys().copied().collect();
                        for d in pendientes {
                            self.negociar(d);
                        }
                    }
                } else {
                    match self.dlcs.get(&dlci).map(|d| d.estado) {
                        Some(Estado::Abriendo) => self.abierto(dlci),
                        Some(Estado::Cerrando) => self.quitar(dlci),
                        _ => {}
                    }
                }
            }
            DM => {
                if dlci == 0 {
                    self.terminar();
                } else {
                    self.quitar(dlci);
                }
            }
            DISC => {
                self.respuesta(dlci, UA);
                if dlci == 0 {
                    self.terminar();
                } else {
                    self.quitar(dlci);
                }
            }
            UIH => {
                let creditos = dlci != 0
                    && control & PF != 0
                    && self.dlcs.get(&dlci).is_some_and(|d| d.con_creditos);
                if creditos {
                    let Some((&n, sigue)) = carga.split_first() else { return };
                    carga = sigue;
                    if let Some(d) = self.dlcs.get_mut(&dlci) {
                        d.creditos_tx = d.creditos_tx.saturating_add(n.into());
                    }
                }
                if carga.len() != largo {
                    return;
                }
                if dlci == 0 {
                    self.mensaje(carga, ofrecidos);
                } else {
                    match self.dlcs.get_mut(&dlci) {
                        Some(d) if d.estado == Estado::Abierto => {
                            if !carga.is_empty() {
                                d.creditos_rx = d.creditos_rx.saturating_sub(1);
                                self.eventos.push_back(EventoRfcomm::Datos(dlci, carga.to_vec()));
                                self.reponer(dlci);
                            }
                            self.bombear(dlci);
                        }
                        Some(_) => {}
                        None => self.respuesta(dlci, DM),
                    }
                }
            }
            _ => {}
        }
    }

    /// Si un canal que abre el otro es uno de los ofrecidos.
    fn acepta(&self, dlci: u8, ofrecidos: &BTreeSet<u8>) -> bool {
        dlci & 1 == u8::from(self.iniciador) && ofrecidos.contains(&(dlci >> 1)) && self.dlcs.len() < MAX_DLC
    }

    fn mensaje(&mut self, m: &[u8], ofrecidos: &BTreeSet<u8>) {
        let [tipo, largo, datos @ ..] = m else { return };
        let (tipo, es_orden) = (*tipo, tipo & 2 != 0);
        let n = usize::from(largo >> 1);
        let Some(datos) = datos.get(..n) else { return };
        match tipo >> 2 {
            PN => {
                let &[dlci, flujo, _, _, a, b, _, creditos] = datos else { return };
                let dlci = dlci & 0x3f;
                if dlci == 0 {
                    return;
                }
                if !self.dlcs.contains_key(&dlci) {
                    if !es_orden {
                        return;
                    }
                    if !self.acepta(dlci, ofrecidos) {
                        return self.respuesta(dlci, DM);
                    }
                    self.dlcs.insert(dlci, Dlc::nuevo(Estado::Negociando, self.mtu));
                }
                let propio = self.mtu;
                let Some(d) = self.dlcs.get_mut(&dlci) else { return };
                let suyo = usize::from(u16::from_le_bytes([a, b]));
                d.mtu = suyo.clamp(23, propio);
                d.con_creditos = flujo == if es_orden { 0xf0 } else { 0xe0 };
                if d.con_creditos {
                    d.creditos_tx = u16::from(creditos & 7);
                    d.creditos_rx = CREDITOS_INICIALES.into();
                }
                if es_orden {
                    self.parametros(dlci, false);
                } else if d.estado == Estado::Negociando {
                    d.estado = Estado::Abriendo;
                    self.orden(dlci, SABM);
                }
            }
            MSC => {
                let [dlci, v24, ..] = datos else { return };
                let (dlci, v24) = (dlci >> 2, *v24);
                if es_orden {
                    if let Some(d) = self.dlcs.get_mut(&dlci) {
                        d.detenido = v24 & V24_FC != 0;
                    }
                    self.senales(dlci, false, v24);
                    self.bombear(dlci);
                }
            }
            RPN if es_orden => {
                // Sin puerto físico: se acepta lo que proponga; si pregunta,
                // 9600 8N1 sin control de flujo.
                match datos {
                    [dlci] => self.control(RPN, false, &[*dlci, 0x03, 0x03, 0x00, 0x11, 0x13, 0x7f, 0x3f]),
                    _ => self.control(RPN, false, datos),
                }
            }
            RLS if es_orden => self.control(RLS, false, datos),
            PRUEBA if es_orden => self.control(PRUEBA, false, datos),
            FCON | FCOFF if es_orden => {
                self.detenida = tipo >> 2 == FCOFF;
                self.control(tipo >> 2, false, &[]);
                let todos: Vec<u8> = self.dlcs.keys().copied().collect();
                for d in todos {
                    self.bombear(d);
                }
            }
            PRUEBA | FCON | FCOFF | RPN | RLS | NSC => {}
            _ if es_orden => self.control(NSC, false, &[tipo]),
            _ => {}
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.vence.into_iter().chain(self.dlcs.values().filter_map(|d| d.vence)).min()
    }

    pub fn tic(&mut self, ahora: i64) {
        if self.vence.is_some_and(|v| ahora >= v) {
            return self.terminar();
        }
        let vencidos: Vec<u8> =
            self.dlcs.iter().filter(|(_, d)| d.vence.is_some_and(|v| ahora >= v)).map(|(&c, _)| c).collect();
        for c in vencidos {
            self.quitar(c);
        }
    }
}
