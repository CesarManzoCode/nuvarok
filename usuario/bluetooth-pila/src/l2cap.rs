//! L2CAP (volumen 3, parte A): canales sobre cada enlace ACL, en modo básico,
//! ERTM, continuo y con créditos, sus señales y los canales fijos.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::datos::{Lector, juntar, u16_en};
use crate::ertm::{Ertm, Trama, fcs};
use crate::hci::{Hci, orden};

pub mod cid {
    pub const SENALES: u16 = 0x0001;
    pub const SIN_CONEXION: u16 = 0x0002;
    pub const ATT: u16 = 0x0004;
    pub const SENALES_LE: u16 = 0x0005;
    pub const SMP: u16 = 0x0006;
    pub const SMP_BREDR: u16 = 0x0007;
    pub const PRIMERO_DINAMICO: u16 = 0x0040;
}

mod codigo {
    pub const RECHAZO: u8 = 0x01;
    pub const CONEXION: u8 = 0x02;
    pub const CONEXION_RESPUESTA: u8 = 0x03;
    pub const CONFIGURAR: u8 = 0x04;
    pub const CONFIGURAR_RESPUESTA: u8 = 0x05;
    pub const DESCONEXION: u8 = 0x06;
    pub const DESCONEXION_RESPUESTA: u8 = 0x07;
    pub const ECO: u8 = 0x08;
    pub const ECO_RESPUESTA: u8 = 0x09;
    pub const INFORMACION: u8 = 0x0a;
    pub const INFORMACION_RESPUESTA: u8 = 0x0b;
    pub const PARAMETROS: u8 = 0x12;
    pub const PARAMETROS_RESPUESTA: u8 = 0x13;
    pub const CREDITOS_CONEXION: u8 = 0x14;
    pub const CREDITOS_RESPUESTA: u8 = 0x15;
    pub const CREDITOS: u8 = 0x16;
    pub const VARIOS_CONEXION: u8 = 0x17;
    pub const VARIOS_RESPUESTA: u8 = 0x18;
    pub const RECONFIGURAR: u8 = 0x19;
    pub const RECONFIGURAR_RESPUESTA: u8 = 0x1a;
}

/// Lo más largo que se admite recibir en un canal.
pub const MTU_PROPIO: u16 = 4096;
/// Carga de cada trama ERTM que se pide.
const MPS_ERTM: u16 = 1010;
/// Tramas ERTM que se pueden recibir seguidas.
const VENTANA_ERTM: u8 = 8;
/// Créditos que se le dan al otro, y cuándo se reponen.
const CREDITOS_DADOS: u16 = 10;
const CREDITOS_MINIMOS: u16 = 4;
const PLAZO_SENAL_NS: i64 = 40_000_000_000;
const MAX_CANALES: usize = 64;
const MAX_EN_COLA: usize = 64;

/// La seguridad que un enlace tiene o que un servicio exige.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Nivel {
    #[default]
    Libre,
    Cifrado,
    /// Emparejado con protección contra intermediarios.
    Autenticado,
    /// Autenticado y con Secure Connections.
    Seguro,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modo {
    #[default]
    Basico,
    Ertm,
    Continuo,
    /// Canales LE con control de flujo por créditos.
    Creditos,
}

#[derive(Clone, Copy, Debug)]
pub struct Opciones {
    /// Lo más largo que este lado recibe.
    pub mtu: u16,
    pub modo: Modo,
    pub nivel: Nivel,
}

impl Default for Opciones {
    fn default() -> Opciones {
        Opciones { mtu: 672, modo: Modo::Basico, nivel: Nivel::Cifrado }
    }
}

/// Quién usa un canal dentro de la pila.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dueno {
    Perfil,
    Sdp,
    Rfcomm,
    Att,
}

/// Un canal: el enlace y el identificador de este lado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IdCanal {
    pub enlace: u16,
    pub cid: u16,
}

#[derive(Debug)]
pub enum EventoL2cap {
    /// Datos de un canal fijo.
    Fijo { enlace: u16, cid: u16, datos: Vec<u8> },
    Abierto { id: IdCanal, psm: u16, dueno: Dueno, entrante: bool },
    Datos { id: IdCanal, dueno: Dueno, datos: Vec<u8> },
    Cerrado { id: IdCanal, psm: u16, dueno: Dueno, motivo: String },
    PideSeguridad { enlace: u16, nivel: Nivel },
    /// El otro dijo qué canales fijos tiene.
    CanalesFijos { enlace: u16, mascara: u64 },
}

#[derive(Clone, Copy, Debug)]
pub struct Servicio {
    pub dueno: Dueno,
    pub opciones: Opciones,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Estado {
    /// Entrante a la espera de que el enlace tenga la seguridad del servicio.
    EsperandoSeguridad(u8),
    /// Se pidió la conexión, con la señal de este número.
    Conectando(u8),
    Configurando,
    Abierto,
    Cerrando,
}

struct Canal {
    remoto: u16,
    psm: u16,
    dueno: Dueno,
    entrante: bool,
    estado: Estado,
    opciones: Opciones,
    /// Lo que admite el otro.
    mtu_salida: u16,
    mps_salida: u16,
    modo: Modo,
    ertm: Option<Ertm>,
    /// El otro aceptó la configuración de este lado, y este la suya.
    aceptada: bool,
    aceptado: bool,
    /// Créditos para mandar y los que le quedan al otro.
    creditos: u16,
    creditos_dados: u16,
    cola: VecDeque<Vec<u8>>,
    /// Lo que falta mandar de la SDU en curso (créditos).
    a_medias: VecDeque<Vec<u8>>,
    sdu: Vec<u8>,
    largo_sdu: usize,
    vence: Option<i64>,
}

struct Enlace {
    le: bool,
    central: bool,
    nivel: Nivel,
    canales: BTreeMap<u16, Canal>,
    ident: u8,
    funciones: u32,
    reensamblado: Vec<u8>,
}

#[derive(Default)]
pub struct L2cap {
    enlaces: BTreeMap<u16, Enlace>,
    /// Por `(le, psm)`.
    servicios: BTreeMap<(bool, u16), Servicio>,
    pub eventos: VecDeque<EventoL2cap>,
    /// El BR/EDR admite paquetes sin vaciado automático.
    pub sin_vaciado: bool,
}

/// Manda un PDU por el canal `cid_remoto`.
fn pdu(hci: &mut Hci, sin_vaciado: bool, le: bool, enlace: u16, destino: u16, carga: &[u8]) -> bool {
    let datos = juntar(&[&(carga.len() as u16).to_le_bytes(), &destino.to_le_bytes(), carga]);
    let inicio = if le || sin_vaciado { 0 } else { 2 };
    hci.enviar_acl(enlace, &datos, inicio)
}

fn pdu_ertm(hci: &mut Hci, sin_vaciado: bool, enlace: u16, destino: u16, t: &Trama) {
    let control = t.0.to_le_bytes();
    let largo = (t.1.len() + 4) as u16;
    let suma = fcs(&[&largo.to_le_bytes(), &destino.to_le_bytes(), &control, &t.1]);
    pdu(hci, sin_vaciado, false, enlace, destino, &juntar(&[&control, &t.1, &suma.to_le_bytes()]));
}

impl Canal {
    fn nuevo(psm: u16, remoto: u16, dueno: Dueno, entrante: bool, estado: Estado, opciones: Opciones) -> Canal {
        Canal {
            remoto,
            psm,
            dueno,
            entrante,
            estado,
            opciones,
            mtu_salida: 672,
            mps_salida: 0,
            modo: opciones.modo,
            ertm: None,
            aceptada: false,
            aceptado: false,
            creditos: 0,
            creditos_dados: 0,
            cola: VecDeque::new(),
            a_medias: VecDeque::new(),
            sdu: Vec::new(),
            largo_sdu: 0,
            vence: None,
        }
    }

    /// Manda lo que los créditos o la ventana dejen.
    fn bombear(&mut self, hci: &mut Hci, sin_vaciado: bool, le: bool, enlace: u16, ahora: i64) {
        if self.estado != Estado::Abierto {
            return;
        }
        match self.modo {
            Modo::Basico => {
                while hci.en_cola(enlace) < MAX_EN_COLA {
                    let Some(sdu) = self.cola.pop_front() else { break };
                    pdu(hci, sin_vaciado, le, enlace, self.remoto, &sdu);
                }
            }
            Modo::Creditos => {
                while self.creditos > 0 && hci.en_cola(enlace) < MAX_EN_COLA {
                    if self.a_medias.is_empty() {
                        let Some(sdu) = self.cola.pop_front() else { break };
                        let mps = usize::from(self.mps_salida.max(23));
                        // El primer trozo lleva delante el largo de la SDU.
                        let entera = juntar(&[&(sdu.len() as u16).to_le_bytes(), &sdu]);
                        self.a_medias.extend(entera.chunks(mps).map(<[u8]>::to_vec));
                    }
                    let Some(trozo) = self.a_medias.pop_front() else { break };
                    self.creditos -= 1;
                    pdu(hci, sin_vaciado, le, enlace, self.remoto, &trozo);
                }
            }
            Modo::Ertm | Modo::Continuo => {
                let Some(e) = &mut self.ertm else { return };
                while let Some(sdu) = self.cola.front() {
                    if !e.agregar(sdu) {
                        break;
                    }
                    self.cola.pop_front();
                }
                for t in e.salida(ahora) {
                    pdu_ertm(hci, sin_vaciado, enlace, self.remoto, &t);
                }
            }
        }
    }
}

impl Enlace {
    fn identificador(&mut self) -> u8 {
        self.ident = self.ident.checked_add(1).unwrap_or(1);
        self.ident
    }

    fn cid_libre(&self) -> Option<u16> {
        if self.canales.len() >= MAX_CANALES {
            return None;
        }
        (cid::PRIMERO_DINAMICO..=0x007f).find(|c| !self.canales.contains_key(c))
    }

    fn senales(&self) -> u16 {
        if self.le { cid::SENALES_LE } else { cid::SENALES }
    }
}

impl L2cap {
    pub fn registrar(&mut self, le: bool, psm: u16, s: Servicio) {
        self.servicios.insert((le, psm), s);
    }

    pub fn quitar_servicio(&mut self, le: bool, psm: u16) {
        self.servicios.remove(&(le, psm));
    }

    /// Todos los enlaces se fueron (el chip se reinició).
    pub fn olvidar_enlaces(&mut self) {
        let ids: Vec<u16> = self.enlaces.keys().copied().collect();
        for e in ids {
            self.quitar_enlace(e);
        }
    }

    pub fn agregar_enlace(&mut self, hci: &mut Hci, enlace: u16, le: bool, central: bool) {
        self.enlaces.insert(
            enlace,
            Enlace {
                le,
                central,
                nivel: Nivel::Libre,
                canales: BTreeMap::new(),
                ident: 0,
                funciones: 0,
                reensamblado: Vec::new(),
            },
        );
        if !le {
            // Funciones y canales fijos del otro.
            for tipo in [2u16, 3] {
                self.senal(hci, enlace, codigo::INFORMACION, None, &tipo.to_le_bytes());
            }
        }
    }

    pub fn quitar_enlace(&mut self, enlace: u16) {
        let Some(e) = self.enlaces.remove(&enlace) else { return };
        for (local, c) in e.canales {
            self.eventos.push_back(EventoL2cap::Cerrado {
                id: IdCanal { enlace, cid: local },
                psm: c.psm,
                dueno: c.dueno,
                motivo: String::from("se cerró la conexión"),
            });
        }
    }

    /// Manda una señal; sin identificador toma el siguiente y lo devuelve.
    fn senal(&mut self, hci: &mut Hci, enlace: u16, que: u8, ident: Option<u8>, datos: &[u8]) -> u8 {
        let sin_vaciado = self.sin_vaciado;
        let Some(e) = self.enlaces.get_mut(&enlace) else { return 0 };
        let ident = ident.unwrap_or_else(|| e.identificador());
        let carga = juntar(&[&[que, ident], &(datos.len() as u16).to_le_bytes(), datos]);
        pdu(hci, sin_vaciado, e.le, enlace, e.senales(), &carga);
        ident
    }

    pub fn enviar_fijo(&mut self, hci: &mut Hci, enlace: u16, canal: u16, datos: &[u8]) -> bool {
        let Some(e) = self.enlaces.get(&enlace) else { return false };
        pdu(hci, self.sin_vaciado, e.le, enlace, canal, datos)
    }

    /// Abre un canal hacia el servicio `psm` del otro.
    pub fn abrir(
        &mut self,
        hci: &mut Hci,
        enlace: u16,
        psm: u16,
        dueno: Dueno,
        opciones: Opciones,
        ahora: i64,
    ) -> Result<IdCanal, &'static str> {
        let Some(e) = self.enlaces.get_mut(&enlace) else { return Err("no hay conexión") };
        let local = e.cid_libre().ok_or("no quedan canales en la conexión")?;
        let le = e.le;
        let mut opciones = opciones;
        if le {
            opciones.modo = Modo::Creditos;
            opciones.mtu = opciones.mtu.max(23);
        } else if opciones.modo == Modo::Creditos {
            opciones.modo = Modo::Basico;
        }
        let mut c = Canal::nuevo(psm, 0, dueno, false, Estado::Conectando(0), opciones);
        c.vence = Some(ahora.saturating_add(PLAZO_SENAL_NS));
        if le {
            c.creditos_dados = CREDITOS_DADOS;
        }
        e.canales.insert(local, c);
        if le {
            let mps = opciones.mtu.min(MPS_ERTM);
            let d: [u16; 5] = [psm, local, opciones.mtu, mps, CREDITOS_DADOS];
            let d: Vec<u8> = d.iter().flat_map(|v| v.to_le_bytes()).collect();
            let ident = self.senal(hci, enlace, codigo::CREDITOS_CONEXION, None, &d);
            self.numerar(IdCanal { enlace, cid: local }, ident);
        } else {
            let d = juntar(&[&psm.to_le_bytes(), &local.to_le_bytes()]);
            let ident = self.senal(hci, enlace, codigo::CONEXION, None, &d);
            self.numerar(IdCanal { enlace, cid: local }, ident);
        }
        Ok(IdCanal { enlace, cid: local })
    }

    fn numerar(&mut self, id: IdCanal, ident: u8) {
        if let Some(c) = self.canal(id) {
            c.estado = Estado::Conectando(ident);
        }
    }

    fn pedir_configuracion(&mut self, hci: &mut Hci, id: IdCanal) {
        let Some(c) = self.canal(id) else { return };
        let remoto = c.remoto;
        let mut o = juntar(&[&remoto.to_le_bytes(), &[0, 0]]);
        o.extend_from_slice(&[0x01, 2]);
        o.extend_from_slice(&c.opciones.mtu.to_le_bytes());
        if matches!(c.modo, Modo::Ertm | Modo::Continuo) {
            let modo = if c.modo == Modo::Ertm { 3 } else { 4 };
            // Modo, ventana, envíos, dos plazos en cero (los pone quien
            // contesta) y carga máxima.
            let (ventana, envios) = if modo == 3 { (VENTANA_ERTM, 3) } else { (0, 0) };
            o.extend_from_slice(&[0x04, 9, modo, ventana, envios, 0, 0, 0, 0]);
            o.extend_from_slice(&MPS_ERTM.to_le_bytes());
        }
        self.senal(hci, id.enlace, codigo::CONFIGURAR, None, &o);
    }

    fn canal(&mut self, id: IdCanal) -> Option<&mut Canal> {
        self.enlaces.get_mut(&id.enlace)?.canales.get_mut(&id.cid)
    }

    /// Lo más largo que admite el otro en un canal abierto.
    pub fn mtu(&self, id: IdCanal) -> u16 {
        self.enlaces.get(&id.enlace).and_then(|e| e.canales.get(&id.cid)).map_or(0, |c| c.mtu_salida)
    }

    /// Si hay lugar para mandar más sin acumular.
    pub fn libre(&self, id: IdCanal) -> bool {
        self.enlaces.get(&id.enlace).and_then(|e| e.canales.get(&id.cid)).is_some_and(|c| c.cola.len() < 8)
    }

    pub fn enviar(&mut self, hci: &mut Hci, id: IdCanal, sdu: &[u8], ahora: i64) -> Result<(), &'static str> {
        let sin_vaciado = self.sin_vaciado;
        let e = self.enlaces.get_mut(&id.enlace).ok_or("no hay conexión")?;
        let le = e.le;
        let c = e.canales.get_mut(&id.cid).ok_or("el canal no existe")?;
        if c.estado != Estado::Abierto {
            return Err("el canal no está abierto");
        }
        if sdu.len() > usize::from(c.mtu_salida) {
            return Err("el dato pasa del máximo que admite el otro");
        }
        if c.cola.len() >= MAX_EN_COLA {
            return Err("la cola del canal está llena");
        }
        c.cola.push_back(sdu.to_vec());
        c.bombear(hci, sin_vaciado, le, id.enlace, ahora);
        Ok(())
    }

    /// Con créditos o lugar nuevos, sigue lo que esperaba.
    pub fn bombear(&mut self, hci: &mut Hci, ahora: i64) {
        for (&enlace, e) in &mut self.enlaces {
            for c in e.canales.values_mut() {
                c.bombear(hci, self.sin_vaciado, e.le, enlace, ahora);
            }
        }
    }

    pub fn cerrar(&mut self, hci: &mut Hci, id: IdCanal, ahora: i64) {
        let Some(c) = self.canal(id) else { return };
        if c.estado == Estado::Cerrando {
            return;
        }
        if c.remoto == 0 {
            self.soltar(id, "cancelado");
            return;
        }
        c.estado = Estado::Cerrando;
        c.vence = Some(ahora.saturating_add(PLAZO_SENAL_NS));
        let d = juntar(&[&c.remoto.to_le_bytes(), &id.cid.to_le_bytes()]);
        self.senal(hci, id.enlace, codigo::DESCONEXION, None, &d);
    }

    fn soltar(&mut self, id: IdCanal, motivo: &str) {
        let Some(e) = self.enlaces.get_mut(&id.enlace) else { return };
        if let Some(c) = e.canales.remove(&id.cid) {
            self.eventos.push_back(EventoL2cap::Cerrado { id, psm: c.psm, dueno: c.dueno, motivo: String::from(motivo) });
        }
    }

    fn abierto(&mut self, id: IdCanal) {
        let Some(c) = self.canal(id) else { return };
        c.estado = Estado::Abierto;
        c.vence = None;
        let e = EventoL2cap::Abierto { id, psm: c.psm, dueno: c.dueno, entrante: c.entrante };
        self.eventos.push_back(e);
    }

    /// El enlace cambió de seguridad: se contestan las conexiones que esperaban.
    /// Con `fallo`, se rechazan las que no alcanzan.
    pub fn fijar_seguridad(&mut self, hci: &mut Hci, enlace: u16, nivel: Nivel, fallo: bool) {
        let Some(e) = self.enlaces.get_mut(&enlace) else { return };
        e.nivel = nivel;
        let le = e.le;
        let esperando: Vec<(u16, u8, u16, Nivel)> = e
            .canales
            .iter()
            .filter_map(|(&local, c)| match c.estado {
                Estado::EsperandoSeguridad(ident) => Some((local, ident, c.remoto, c.opciones.nivel)),
                _ => None,
            })
            .collect();
        for (local, ident, remoto, pide) in esperando {
            let id = IdCanal { enlace, cid: local };
            if nivel >= pide {
                self.aceptar(hci, id, ident, le);
            } else if fallo {
                let r = juntar(&[&local.to_le_bytes(), &remoto.to_le_bytes(), &[3, 0, 0, 0]]);
                self.senal(hci, enlace, codigo::CONEXION_RESPUESTA, Some(ident), &r);
                self.soltar(id, "seguridad insuficiente");
            }
        }
    }

    /// Contesta que sí a una conexión entrante de BR/EDR y empieza a configurar.
    fn aceptar(&mut self, hci: &mut Hci, id: IdCanal, ident: u8, le: bool) {
        let Some(c) = self.canal(id) else { return };
        if le {
            return;
        }
        c.estado = Estado::Configurando;
        let r = juntar(&[&id.cid.to_le_bytes(), &c.remoto.to_le_bytes(), &[0, 0, 0, 0]]);
        self.senal(hci, id.enlace, codigo::CONEXION_RESPUESTA, Some(ident), &r);
        self.pedir_configuracion(hci, id);
    }

    pub fn recibir_acl(&mut self, hci: &mut Hci, enlace: u16, marca: u8, datos: &[u8], ahora: i64) {
        let Some(e) = self.enlaces.get_mut(&enlace) else { return };
        if marca == 1 {
            if e.reensamblado.is_empty() {
                return;
            }
        } else {
            e.reensamblado.clear();
        }
        e.reensamblado.extend_from_slice(datos);
        if e.reensamblado.len() < 4 {
            return;
        }
        let total = usize::from(u16_en(&e.reensamblado, 0)) + 4;
        if e.reensamblado.len() < total {
            return;
        }
        let entero = core::mem::take(&mut e.reensamblado);
        let Some(carga) = entero.get(4..total) else { return };
        let destino = u16_en(&entero, 2);
        match destino {
            cid::SENALES | cid::SENALES_LE => self.senales(hci, enlace, carga, ahora),
            cid::SIN_CONEXION => {}
            c if c < cid::PRIMERO_DINAMICO => {
                self.eventos.push_back(EventoL2cap::Fijo { enlace, cid: c, datos: carga.to_vec() });
            }
            c => self.datos_de_canal(hci, IdCanal { enlace, cid: c }, &entero[..total], ahora),
        }
    }

    fn datos_de_canal(&mut self, hci: &mut Hci, id: IdCanal, entero: &[u8], ahora: i64) {
        let sin_vaciado = self.sin_vaciado;
        let Some(c) = self.enlaces.get_mut(&id.enlace).and_then(|e| e.canales.get_mut(&id.cid)) else { return };
        if !matches!(c.estado, Estado::Abierto | Estado::Configurando) {
            return;
        }
        let carga = entero.get(4..).unwrap_or(&[]);
        let mut sdu = None;
        let mut roto = false;
        let mut reponer = None;
        match c.modo {
            Modo::Basico => sdu = (carga.len() <= usize::from(c.opciones.mtu)).then(|| carga.to_vec()),
            Modo::Ertm | Modo::Continuo => {
                let Some(e) = &mut c.ertm else { return };
                let Some(fin) = entero.len().checked_sub(2).filter(|&f| f >= 6) else { return };
                if fcs(&[&entero[..fin]]) != u16_en(entero, fin) {
                    return;
                }
                let r = e.recibir(u16_en(entero, 4), &entero[6..fin], ahora);
                for t in &r.tramas {
                    pdu_ertm(hci, sin_vaciado, id.enlace, c.remoto, t);
                }
                (sdu, roto) = (r.sdu, r.roto);
            }
            Modo::Creditos => {
                if c.creditos_dados == 0 {
                    roto = true;
                } else {
                    c.creditos_dados -= 1;
                    let mut trozo = carga;
                    if c.largo_sdu == 0 {
                        match carga.split_first_chunk::<2>() {
                            Some((largo, resto)) => {
                                c.largo_sdu = usize::from(u16::from_le_bytes(*largo));
                                c.sdu.clear();
                                trozo = resto;
                            }
                            None => roto = true,
                        }
                    }
                    c.sdu.extend_from_slice(trozo);
                    if c.largo_sdu > usize::from(c.opciones.mtu) || c.sdu.len() > c.largo_sdu {
                        roto = true;
                    } else if c.sdu.len() == c.largo_sdu {
                        sdu = Some(core::mem::take(&mut c.sdu));
                        c.largo_sdu = 0;
                    }
                    if c.creditos_dados <= CREDITOS_MINIMOS {
                        let n = CREDITOS_DADOS - c.creditos_dados;
                        c.creditos_dados = CREDITOS_DADOS;
                        reponer = Some(n);
                    }
                }
            }
        }
        let dueno = c.dueno;
        if let Some(n) = reponer {
            let d = juntar(&[&id.cid.to_le_bytes(), &n.to_le_bytes()]);
            self.senal(hci, id.enlace, codigo::CREDITOS, None, &d);
        }
        if let Some(datos) = sdu {
            self.eventos.push_back(EventoL2cap::Datos { id, dueno, datos });
        }
        if roto {
            self.cerrar(hci, id, ahora);
        }
    }

    /// Un PDU de señales puede traer varias.
    fn senales(&mut self, hci: &mut Hci, enlace: u16, datos: &[u8], ahora: i64) {
        let mut l = Lector::nuevo(datos);
        while let (Some(que), Some(ident), Some(largo)) = (l.u8(), l.u8(), l.u16()) {
            let Some(d) = l.bytes(usize::from(largo)) else { break };
            self.senal_llegada(hci, enlace, que, ident, d, ahora);
        }
    }

    fn rechazar(&mut self, hci: &mut Hci, enlace: u16, ident: u8, razon: u16) {
        self.senal(hci, enlace, codigo::RECHAZO, Some(ident), &razon.to_le_bytes());
    }

    fn senal_llegada(&mut self, hci: &mut Hci, enlace: u16, que: u8, ident: u8, d: &[u8], ahora: i64) {
        let Some(e) = self.enlaces.get(&enlace) else { return };
        let (le, central, nivel) = (e.le, e.central, e.nivel);
        match que {
            codigo::CONEXION if !le => self.conexion_pedida(hci, enlace, ident, d),
            codigo::CONEXION_RESPUESTA if !le => {
                let (remoto, local, resultado) = (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4));
                let id = IdCanal { enlace, cid: local };
                let Some(c) = self.canal(id).filter(|c| matches!(c.estado, Estado::Conectando(_))) else { return };
                match resultado {
                    0 => {
                        c.remoto = remoto;
                        c.estado = Estado::Configurando;
                        self.pedir_configuracion(hci, id);
                    }
                    1 => c.vence = Some(ahora.saturating_add(PLAZO_SENAL_NS)),
                    r => self.soltar(id, &format!("el otro rechazó el canal (resultado {r:#06x})")),
                }
            }
            codigo::CONFIGURAR if !le => self.configuracion_pedida(hci, enlace, ident, d),
            codigo::CONFIGURAR_RESPUESTA if !le => {
                let (local, marcas, resultado) = (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4));
                let id = IdCanal { enlace, cid: local };
                let Some(c) = self.canal(id).filter(|c| c.estado == Estado::Configurando) else { return };
                match resultado {
                    0 if marcas & 1 == 0 => {
                        c.aceptada = true;
                        self.quiza_abierto(id);
                    }
                    0 | 4 => {}
                    // Propone otro modo: se cae al básico si era opcional.
                    1 if c.modo == Modo::Ertm => {
                        c.modo = Modo::Basico;
                        c.ertm = None;
                        self.pedir_configuracion(hci, id);
                    }
                    _ => self.cerrar(hci, id, ahora),
                }
            }
            codigo::DESCONEXION => {
                let (local, remoto) = (u16_en(d, 0), u16_en(d, 2));
                let id = IdCanal { enlace, cid: local };
                if self.canal(id).is_some_and(|c| c.remoto == remoto) {
                    self.senal(hci, enlace, codigo::DESCONEXION_RESPUESTA, Some(ident), d.get(..4).unwrap_or(d));
                    self.soltar(id, "el otro cerró el canal");
                } else {
                    self.rechazar(hci, enlace, ident, 2);
                }
            }
            codigo::DESCONEXION_RESPUESTA => {
                let id = IdCanal { enlace, cid: u16_en(d, 2) };
                if self.canal(id).is_some_and(|c| c.estado == Estado::Cerrando) {
                    self.soltar(id, "cerrado");
                }
            }
            codigo::ECO => {
                self.senal(hci, enlace, codigo::ECO_RESPUESTA, Some(ident), d);
            }
            codigo::INFORMACION => self.informacion_pedida(hci, enlace, ident, u16_en(d, 0)),
            codigo::INFORMACION_RESPUESTA => {
                let (tipo, resultado) = (u16_en(d, 0), u16_en(d, 2));
                if resultado != 0 {
                    return;
                }
                let resto = d.get(4..).unwrap_or(&[]);
                if tipo == 2
                    && let Some(f) = resto.first_chunk::<4>()
                    && let Some(e) = self.enlaces.get_mut(&enlace)
                {
                    e.funciones = u32::from_le_bytes(*f);
                } else if tipo == 3
                    && let Some(m) = resto.first_chunk::<8>()
                {
                    let mascara = u64::from_le_bytes(*m);
                    self.eventos.push_back(EventoL2cap::CanalesFijos { enlace, mascara });
                }
            }
            // Solo el central cambia los parámetros de la conexión.
            codigo::PARAMETROS if le && central => {
                let (min, max, latencia, plazo) = (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4), u16_en(d, 6));
                let valido = (6..=3200).contains(&min)
                    && (min..=3200).contains(&max)
                    && latencia <= 499
                    && (10..=3200).contains(&plazo);
                self.senal(hci, enlace, codigo::PARAMETROS_RESPUESTA, Some(ident), &u16::from(!valido).to_le_bytes());
                if valido {
                    let p = juntar(&[&enlace.to_le_bytes(), &d[..8], &[0, 0, 0, 0]]);
                    hci.mandar(orden::LE_CONNECTION_UPDATE, &p);
                }
            }
            codigo::PARAMETROS_RESPUESTA => {}
            codigo::CREDITOS_CONEXION if le => {
                let (psm, remoto, mtu, mps, creditos) =
                    (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4), u16_en(d, 6), u16_en(d, 8));
                let r = self.entrante_con_creditos(enlace, psm, remoto, mtu, mps, creditos, nivel);
                let (local, propio_mtu, resultado) = match r {
                    Ok((id, mtu)) => (id.cid, mtu, 0),
                    Err(r) => (0, 0, r),
                };
                let datos: [u16; 5] = [local, propio_mtu, propio_mtu.min(MPS_ERTM), CREDITOS_DADOS, resultado];
                let datos: Vec<u8> = datos.iter().flat_map(|v| v.to_le_bytes()).collect();
                self.senal(hci, enlace, codigo::CREDITOS_RESPUESTA, Some(ident), &datos);
                if resultado == 0 {
                    self.abierto(IdCanal { enlace, cid: local });
                } else if matches!(resultado, 5 | 8) {
                    let nivel = self.servicios.get(&(true, psm)).map_or(Nivel::Cifrado, |s| s.opciones.nivel);
                    self.eventos.push_back(EventoL2cap::PideSeguridad { enlace, nivel });
                }
            }
            codigo::CREDITOS_RESPUESTA if le => {
                let (remoto, mtu, mps, creditos, resultado) =
                    (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4), u16_en(d, 6), u16_en(d, 8));
                // La respuesta no dice el canal: lo dice el número de la señal.
                let Some(local) = self.enlaces.get(&enlace).and_then(|e| {
                    e.canales.iter().find(|(_, c)| c.estado == Estado::Conectando(ident)).map(|(&l, _)| l)
                }) else {
                    return;
                };
                let id = IdCanal { enlace, cid: local };
                if resultado != 0 {
                    self.soltar(id, &format!("el otro rechazó el canal (resultado {resultado:#06x})"));
                    return;
                }
                if let Some(c) = self.canal(id) {
                    (c.remoto, c.mtu_salida, c.mps_salida, c.creditos) = (remoto, mtu, mps, creditos);
                }
                self.abierto(id);
            }
            codigo::CREDITOS => {
                let (remoto, mas) = (u16_en(d, 0), u16_en(d, 2));
                let sin_vaciado = self.sin_vaciado;
                let Some(e) = self.enlaces.get_mut(&enlace) else { return };
                if let Some(c) = e.canales.values_mut().find(|c| c.remoto == remoto && c.modo == Modo::Creditos) {
                    c.creditos = c.creditos.saturating_add(mas);
                    c.bombear(hci, sin_vaciado, le, enlace, ahora);
                }
            }
            codigo::VARIOS_CONEXION => {
                let (psm, mtu, mps, creditos) = (u16_en(d, 0), u16_en(d, 2), u16_en(d, 4), u16_en(d, 6));
                let mut locales = Vec::new();
                let mut resultado = 0;
                let mut propio = 0;
                for par in d.get(8..).unwrap_or(&[]).chunks_exact(2).take(5) {
                    let remoto = u16::from_le_bytes([par[0], par[1]]);
                    match self.entrante_con_creditos(enlace, psm, remoto, mtu, mps, creditos, nivel) {
                        Ok((id, m)) => {
                            locales.push(id.cid);
                            propio = m;
                        }
                        Err(r) => {
                            locales.push(0);
                            resultado = r;
                        }
                    }
                }
                let mut datos: Vec<u8> = [propio, propio.min(MPS_ERTM), CREDITOS_DADOS, resultado]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                datos.extend(locales.iter().flat_map(|c| c.to_le_bytes()));
                self.senal(hci, enlace, codigo::VARIOS_RESPUESTA, Some(ident), &datos);
                for c in locales.into_iter().filter(|&c| c != 0) {
                    self.abierto(IdCanal { enlace, cid: c });
                }
            }
            codigo::RECONFIGURAR => {
                let (mtu, mps) = (u16_en(d, 0), u16_en(d, 2));
                if let Some(e) = self.enlaces.get_mut(&enlace) {
                    for par in d.get(4..).unwrap_or(&[]).chunks_exact(2) {
                        let remoto = u16::from_le_bytes([par[0], par[1]]);
                        if let Some(c) = e.canales.values_mut().find(|c| c.remoto == remoto) {
                            (c.mtu_salida, c.mps_salida) = (mtu, mps);
                        }
                    }
                }
                self.senal(hci, enlace, codigo::RECONFIGURAR_RESPUESTA, Some(ident), &[0, 0]);
            }
            codigo::RECHAZO | codigo::ECO_RESPUESTA | codigo::VARIOS_RESPUESTA | codigo::RECONFIGURAR_RESPUESTA => {}
            _ => self.rechazar(hci, enlace, ident, 0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn entrante_con_creditos(
        &mut self,
        enlace: u16,
        psm: u16,
        remoto: u16,
        mtu: u16,
        mps: u16,
        creditos: u16,
        nivel: Nivel,
    ) -> Result<(IdCanal, u16), u16> {
        let s = *self.servicios.get(&(true, psm)).ok_or(2u16)?;
        if nivel < s.opciones.nivel {
            return Err(if nivel == Nivel::Libre { 8 } else { 5 });
        }
        if mtu < 23 || mps < 23 {
            return Err(0x0b);
        }
        let e = self.enlaces.get_mut(&enlace).ok_or(4u16)?;
        if e.canales.values().any(|c| c.remoto == remoto) {
            return Err(0x0a);
        }
        if remoto < cid::PRIMERO_DINAMICO {
            return Err(9);
        }
        let local = e.cid_libre().ok_or(4u16)?;
        let mut opciones = s.opciones;
        opciones.modo = Modo::Creditos;
        opciones.mtu = opciones.mtu.max(23);
        let mut c = Canal::nuevo(psm, remoto, s.dueno, true, Estado::Abierto, opciones);
        (c.mtu_salida, c.mps_salida, c.creditos, c.creditos_dados) = (mtu, mps, creditos, CREDITOS_DADOS);
        e.canales.insert(local, c);
        Ok((IdCanal { enlace, cid: local }, opciones.mtu))
    }

    fn conexion_pedida(&mut self, hci: &mut Hci, enlace: u16, ident: u8, d: &[u8]) {
        let (psm, remoto) = (u16_en(d, 0), u16_en(d, 2));
        let servicio = self.servicios.get(&(false, psm)).copied();
        let Some(e) = self.enlaces.get_mut(&enlace) else { return };
        let repetido = e.canales.values().any(|c| c.remoto == remoto);
        let resultado: u16 = match (&servicio, e.cid_libre()) {
            (None, _) => 2,
            _ if remoto < cid::PRIMERO_DINAMICO => 6,
            _ if repetido => 7,
            (_, None) => 4,
            _ => 0,
        };
        let (Some(s), Some(local), 0) = (servicio, e.cid_libre(), resultado) else {
            let r = juntar(&[&[0, 0], &remoto.to_le_bytes(), &resultado.to_le_bytes(), &[0, 0]]);
            self.senal(hci, enlace, codigo::CONEXION_RESPUESTA, Some(ident), &r);
            return;
        };
        let nivel = e.nivel;
        let c = Canal::nuevo(psm, remoto, s.dueno, true, Estado::EsperandoSeguridad(ident), s.opciones);
        e.canales.insert(local, c);
        let id = IdCanal { enlace, cid: local };
        if nivel >= s.opciones.nivel {
            self.aceptar(hci, id, ident, false);
        } else {
            // Pendiente, por autenticación.
            let r = juntar(&[&local.to_le_bytes(), &remoto.to_le_bytes(), &[1, 0, 1, 0]]);
            self.senal(hci, enlace, codigo::CONEXION_RESPUESTA, Some(ident), &r);
            self.eventos.push_back(EventoL2cap::PideSeguridad { enlace, nivel: s.opciones.nivel });
        }
    }

    fn configuracion_pedida(&mut self, hci: &mut Hci, enlace: u16, ident: u8, d: &[u8]) {
        let (local, marcas) = (u16_en(d, 0), u16_en(d, 2));
        let id = IdCanal { enlace, cid: local };
        let admite_ertm = self.enlaces.get(&enlace).map_or(0, |e| e.funciones);
        let Some(c) = self.canal(id).filter(|c| matches!(c.estado, Estado::Configurando | Estado::Abierto)) else {
            self.rechazar(hci, enlace, ident, 2);
            return;
        };
        let remoto = c.remoto;
        let mut o = Lector::nuevo(d.get(4..).unwrap_or(&[]));
        let mut resultado: u16 = 0;
        let mut contesta = Vec::new();
        let mut rfc: Option<[u8; 9]> = None;
        while let (Some(tipo), Some(largo)) = (o.u8(), o.u8()) {
            let Some(v) = o.bytes(usize::from(largo)) else { break };
            match tipo & 0x7f {
                0x01 if v.len() == 2 => {
                    let mtu = u16_en(v, 0);
                    if mtu < 48 {
                        resultado = 1;
                        contesta.extend_from_slice(&[0x01, 2, 48, 0]);
                    } else {
                        c.mtu_salida = mtu;
                        contesta.extend_from_slice(&[0x01, 2]);
                        contesta.extend_from_slice(v);
                    }
                }
                0x04 => rfc = v.try_into().ok(),
                // Vaciado, calidad, FCS, EFS y ventana extendida: se aceptan
                // los valores por defecto (el FCS va siempre en ERTM).
                0x02 | 0x03 | 0x05 => {}
                _ if tipo & 0x80 != 0 => {}
                otro => {
                    resultado = 3;
                    contesta = vec![otro];
                    break;
                }
            }
        }
        if resultado == 0 {
            let pedido = rfc.map_or(0, |r| r[0]);
            match (pedido, c.modo) {
                (3, Modo::Ertm) | (4, Modo::Continuo) => {
                    let r = rfc.unwrap_or_default();
                    let mps = u16::from_le_bytes([r[7], r[8]]).min(MPS_ERTM);
                    c.ertm = Some(Ertm::nuevo(pedido == 4, r[1], r[2], mps, c.opciones.mtu));
                    // Los plazos los fija quien contesta: 2 s y 12 s.
                    let mut r2 = r;
                    if pedido == 3 {
                        r2[3..5].copy_from_slice(&2000u16.to_le_bytes());
                        r2[5..7].copy_from_slice(&12000u16.to_le_bytes());
                    }
                    r2[7..9].copy_from_slice(&mps.to_le_bytes());
                    contesta.extend_from_slice(&[0x04, 9]);
                    contesta.extend_from_slice(&r2);
                }
                (0, Modo::Basico) => {}
                (0, Modo::Ertm) => c.modo = Modo::Basico,
                // Un modo que este canal no usa: se propone el propio.
                _ => {
                    resultado = 1;
                    let propio = match c.modo {
                        Modo::Ertm if admite_ertm & 0x08 != 0 => 3,
                        Modo::Continuo => 4,
                        _ => 0,
                    };
                    contesta = vec![0x04, 9, propio, 0, 0, 0, 0, 0, 0, 0, 0];
                }
            }
        }
        let mut r = juntar(&[&remoto.to_le_bytes(), &[0, 0], &resultado.to_le_bytes()]);
        r.extend_from_slice(&contesta);
        let termina = resultado == 0 && marcas & 1 == 0;
        if termina {
            c.aceptado = true;
        }
        self.senal(hci, enlace, codigo::CONFIGURAR_RESPUESTA, Some(ident), &r);
        if termina {
            self.quiza_abierto(id);
        }
    }

    fn quiza_abierto(&mut self, id: IdCanal) {
        let Some(c) = self.canal(id) else { return };
        if c.aceptada && c.aceptado && c.estado == Estado::Configurando {
            if matches!(c.modo, Modo::Ertm | Modo::Continuo) && c.ertm.is_none() {
                return;
            }
            self.abierto(id);
        }
    }

    fn informacion_pedida(&mut self, hci: &mut Hci, enlace: u16, ident: u8, tipo: u16) {
        let mut r = juntar(&[&tipo.to_le_bytes(), &[0, 0]]);
        match tipo {
            // ERTM, continuo, FCS y canales fijos.
            2 => r.extend_from_slice(&0x0000_00b8u32.to_le_bytes()),
            // Señales, sin conexión y SMP de BR/EDR.
            3 => r.extend_from_slice(&0x86u64.to_le_bytes()),
            _ => r[2] = 1,
        }
        self.senal(hci, enlace, codigo::INFORMACION_RESPUESTA, Some(ident), &r);
    }

    pub fn plazo(&self) -> Option<i64> {
        self.enlaces
            .values()
            .flat_map(|e| e.canales.values())
            .filter_map(|c| {
                let a = c.ertm.as_ref().and_then(Ertm::plazo);
                match (a, c.vence) {
                    (Some(x), Some(y)) => Some(x.min(y)),
                    (x, y) => x.or(y),
                }
            })
            .min()
    }

    pub fn tic(&mut self, hci: &mut Hci, ahora: i64) {
        let mut vencidos = Vec::new();
        let mut rotos = Vec::new();
        let sin_vaciado = self.sin_vaciado;
        for (&enlace, e) in &mut self.enlaces {
            for (&local, c) in &mut e.canales {
                let id = IdCanal { enlace, cid: local };
                if c.vence.is_some_and(|v| ahora >= v) {
                    vencidos.push(id);
                }
                if let Some(ertm) = &mut c.ertm {
                    let r = ertm.tic(ahora);
                    for t in &r.tramas {
                        pdu_ertm(hci, sin_vaciado, enlace, c.remoto, t);
                    }
                    if r.roto {
                        rotos.push(id);
                    }
                }
            }
        }
        for id in vencidos {
            self.soltar(id, "el otro no contestó a tiempo");
        }
        for id in rotos {
            self.cerrar(hci, id, ahora);
        }
    }
}
