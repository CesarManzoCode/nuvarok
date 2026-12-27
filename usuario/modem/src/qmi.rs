//! QMI sobre QMUX: CTL, DMS, NAS, WDS, WDA, UIM y WMS. Va directo por el canal
//! de control del aparato o dentro de MBIM (`PorMbim`).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::bytes::{poner16, poner32, trozo, u16_le, u32_le, u64_le};
use crate::fcc::Metodo;
use crate::mbim::Mbim;
use crate::protocolo::{Canal, Protocolo};
use crate::tipos::*;

mod servicio {
    pub const CTL: u8 = 0x00;
    pub const WDS: u8 = 0x01;
    pub const DMS: u8 = 0x02;
    pub const NAS: u8 = 0x03;
    pub const WMS: u8 = 0x05;
    pub const UIM: u8 = 0x0b;
    pub const WDA: u8 = 0x1a;
}

mod error_qmi {
    pub const PIN_INCORRECTO: u16 = 12;
    pub const SIN_EFECTO: u16 = 26;
    pub const PIN_BLOQUEADO: u16 = 35;
    pub const NO_SOPORTADO: u16 = 94;
    pub const ORDEN_NO_VALIDA: u16 = 71;
}

/// Una lista de campos tipo-largo-valor.
#[derive(Default)]
pub struct Campos(Vec<u8>);

impl Campos {
    pub fn new() -> Campos {
        Campos(Vec::new())
    }

    pub fn campo(mut self, tipo: u8, valor: &[u8]) -> Campos {
        self.0.push(tipo);
        poner16(&mut self.0, valor.len().min(usize::from(u16::MAX)) as u16);
        self.0.extend_from_slice(valor);
        self
    }

    pub fn u8(self, tipo: u8, v: u8) -> Campos {
        self.campo(tipo, &[v])
    }

    pub fn u32(self, tipo: u8, v: u32) -> Campos {
        self.campo(tipo, &v.to_le_bytes())
    }
}

/// El campo `tipo` de una lista.
pub fn campo(tlv: &[u8], tipo: u8) -> Option<&[u8]> {
    let mut en = 0usize;
    loop {
        let t = *tlv.get(en)?;
        let l = usize::from(u16_le(tlv, en + 1)?);
        let v = trozo(tlv, en + 3, l)?;
        if t == tipo {
            return Some(v);
        }
        en += 3 + l;
    }
}

/// Un mensaje QMUX recibido.
pub struct Mensaje<'a> {
    pub servicio: u8,
    pub cliente: u8,
    pub indicacion: bool,
    pub transaccion: u16,
    pub id: u16,
    pub campos: &'a [u8],
}

pub fn leer(d: &[u8]) -> Option<Mensaje<'_>> {
    if *d.first()? != 1 {
        return None;
    }
    let largo = usize::from(u16_le(d, 1)?);
    let d = d.get(..largo.checked_add(1)?)?;
    let (servicio, cliente, banderas) = (*d.get(4)?, *d.get(5)?, *d.get(6)?);
    // En CTL la transacción es de un byte y las banderas cambian.
    let (indicacion, transaccion, en) = if servicio == servicio::CTL {
        (banderas & 0x02 != 0, u16::from(*d.get(7)?), 8)
    } else {
        (banderas & 0x04 != 0, u16_le(d, 7)?, 9)
    };
    let id = u16_le(d, en)?;
    let n = usize::from(u16_le(d, en + 2)?);
    Some(Mensaje { servicio, cliente, indicacion, transaccion, id, campos: trozo(d, en + 4, n)? })
}

fn armar(servicio: u8, cliente: u8, transaccion: u16, id: u16, campos: &[u8]) -> Vec<u8> {
    let corto = servicio == servicio::CTL;
    let largo = 5 + if corto { 2 } else { 3 } + 4 + campos.len();
    let mut m = Vec::with_capacity(largo + 1);
    m.push(1);
    poner16(&mut m, largo as u16);
    m.extend_from_slice(&[0, servicio, cliente, 0]);
    if corto {
        m.push(transaccion as u8);
    } else {
        poner16(&mut m, transaccion);
    }
    poner16(&mut m, id);
    poner16(&mut m, campos.len() as u16);
    m.extend_from_slice(campos);
    m
}

/// El canal QMI de un módem MBIM: cada mensaje va en una orden y su respuesta
/// vuelve en la contestación.
pub struct PorMbim<M> {
    mbim: M,
    cola: VecDeque<Vec<u8>>,
}

impl<M> PorMbim<M> {
    pub fn nuevo(mbim: M) -> PorMbim<M> {
        PorMbim { mbim, cola: VecDeque::new() }
    }
}

impl<M, C> Canal for PorMbim<M>
where
    M: core::borrow::BorrowMut<Mbim<C>>,
    C: Canal,
{
    fn enviar(&mut self, datos: &[u8]) -> R<()> {
        let r = self.mbim.borrow_mut().qmi(datos)?;
        self.cola.push_back(r);
        Ok(())
    }

    fn recibir(&mut self, _plazo_ms: u32) -> R<Option<Vec<u8>>> {
        if self.cola.is_empty() {
            let m = self.mbim.borrow_mut();
            // Recoge lo que el canal de MBIM tenga sin leer.
            m.sondear();
            self.cola.extend(m.indicaciones_qmi());
        }
        Ok(self.cola.pop_front())
    }
}

/// Las respuestas de MBIM no caben en el mismo trait: el desbloqueo abre su
/// propio cliente QMI sobre la sesión y lo suelta.
pub fn desbloquear_por_mbim<C: Canal>(mbim: &mut Mbim<C>, metodo: &Metodo) -> R<()> {
    let mut q = Qmi::nuevo(PorMbim::<&mut Mbim<C>>::nuevo(mbim));
    let r = q.desbloquear(metodo);
    q.soltar_clientes();
    r
}

struct SesionDatos {
    sesion: u8,
    /// El cliente WDS de cada familia y su identificador de conexión.
    v4: Option<(u8, u32)>,
    v6: Option<(u8, u32)>,
}

pub struct Qmi<C> {
    canal: C,
    transaccion: u16,
    clientes: Vec<(u8, u8)>,
    sesiones: Vec<SesionDatos>,
    eventos: Vec<Evento>,
    formato: FormatoDatos,
    /// La aplicación USIM y la ranura, de la última consulta de la tarjeta.
    aid: Vec<u8>,
    ranura: u8,
}

const PLAZO_MS: u32 = 10_000;
const PLAZO_LARGO_MS: u32 = 180_000;

fn ip4(v: &[u8]) -> Option<[u8; 4]> {
    u32_le(v, 0).map(u32::to_be_bytes)
}

fn texto(v: &[u8]) -> String {
    String::from(String::from_utf8_lossy(v).trim_matches('\0'))
}

/// Un texto precedido por su largo en un byte.
fn con_largo(v: &mut Vec<u8>, t: &[u8]) {
    let t = &t[..t.len().min(255)];
    v.push(t.len() as u8);
    v.extend_from_slice(t);
}

fn plmn(mcc: u16, mnc: u16, tres: bool) -> String {
    if tres || mnc > 99 { format!("{:03}{:03}", mcc, mnc) } else { format!("{:03}{:02}", mcc, mnc) }
}

fn tecnologia(radio: u8) -> Tecnologia {
    match radio {
        1 | 2 => Tecnologia::Cdma,
        4 => Tecnologia::Gsm,
        5 | 9 => Tecnologia::Umts,
        8 => Tecnologia::Lte,
        12 => Tecnologia::Nr,
        _ => Tecnologia::Ninguna,
    }
}

impl<C: Canal> Qmi<C> {
    pub fn nuevo(canal: C) -> Qmi<C> {
        Qmi { canal, transaccion: 0, clientes: Vec::new(), sesiones: Vec::new(), eventos: Vec::new(), formato: FormatoDatos::default(), aid: Vec::new(), ranura: 1 }
    }

    fn indicacion(&mut self, m: &Mensaje<'_>) {
        match (m.servicio, m.id) {
            (servicio::NAS, 0x0024) | (servicio::NAS, 0x004e) => self.eventos.push(Evento::Registro),
            (servicio::NAS, 0x0051) => {
                if let Some(s) = leer_senal(m.campos) {
                    self.eventos.push(Evento::Senal(s));
                }
            }
            (servicio::UIM, 0x0032) => self.eventos.push(Evento::Sim),
            (servicio::WMS, 0x0001) => self.eventos.push(Evento::SmsNuevo),
            (servicio::WDS, 0x0022) => {
                // Estado 1: desconectado.
                if campo(m.campos, 0x01).and_then(|v| v.first()) == Some(&1)
                    && let Some(s) = self.sesiones.iter().find(|s| [s.v4, s.v6].iter().flatten().any(|(c, _)| *c == m.cliente))
                {
                    self.eventos.push(Evento::Desconectado(s.sesion));
                }
            }
            _ => {}
        }
    }

    /// Manda y espera la respuesta; devuelve los campos y el error del módem.
    fn pedir(&mut self, que: &str, servicio: u8, cliente: u8, id: u16, campos: Campos, plazo: u32) -> R<(Vec<u8>, u16)> {
        self.transaccion = self.transaccion.wrapping_add(1);
        if self.transaccion & 0xff == 0 {
            self.transaccion = self.transaccion.wrapping_add(1);
        }
        let t = if servicio == servicio::CTL { self.transaccion & 0xff } else { self.transaccion };
        self.canal.enviar(&armar(servicio, cliente, t, id, &campos.0))?;
        let mut queda = plazo;
        loop {
            let paso = queda.min(200);
            let Some(d) = self.canal.recibir(paso)? else {
                queda = queda.saturating_sub(paso);
                if queda == 0 {
                    return Err(ErrorModem::plazo(que));
                }
                continue;
            };
            let Some(m) = leer(&d) else { continue };
            if m.indicacion {
                self.indicacion(&m);
                continue;
            }
            if m.servicio != servicio || m.cliente != cliente || m.transaccion != t || m.id != id {
                continue;
            }
            let r = campo(m.campos, 0x02).ok_or_else(|| ErrorModem::formato(format!("{}: respuesta QMI sin resultado", que)))?;
            let (mal, codigo) = (u16_le(r, 0).unwrap_or(1), u16_le(r, 2).unwrap_or(0));
            return Ok((m.campos.to_vec(), if mal == 0 { 0 } else { codigo.max(1) }));
        }
    }

    fn fallo(que: &str, e: u16) -> ErrorModem {
        let clase = match e {
            error_qmi::PIN_INCORRECTO | error_qmi::PIN_BLOQUEADO => Clase::Pin,
            error_qmi::NO_SOPORTADO | error_qmi::ORDEN_NO_VALIDA => Clase::NoSoportado,
            _ => Clase::Rechazado,
        };
        ErrorModem::nuevo(clase, format!("{}: error QMI {}", que, e))
    }

    fn cliente(&mut self, s: u8) -> R<u8> {
        if let Some((_, c)) = self.clientes.iter().find(|(x, _)| *x == s) {
            return Ok(*c);
        }
        let c = self.pedir_cliente(s)?;
        self.clientes.push((s, c));
        Ok(c)
    }

    fn pedir_cliente(&mut self, s: u8) -> R<u8> {
        let (r, e) = self.pedir("pedir un cliente QMI", servicio::CTL, 0, 0x0022, Campos::new().u8(0x01, s), PLAZO_MS)?;
        if e != 0 {
            return Err(Self::fallo(&format!("pedir un cliente del servicio QMI {:#04x}", s), e));
        }
        campo(&r, 0x01).and_then(|v| v.get(1)).copied().ok_or_else(|| ErrorModem::formato("asignación de cliente QMI vacía"))
    }

    fn soltar_cliente(&mut self, s: u8, c: u8) {
        let _ = self.pedir("soltar un cliente QMI", servicio::CTL, 0, 0x0023, Campos::new().campo(0x01, &[s, c]), 2000);
    }

    pub fn soltar_clientes(&mut self) {
        for (s, c) in core::mem::take(&mut self.clientes) {
            self.soltar_cliente(s, c);
        }
    }

    /// Una orden a un servicio con su cliente, que tiene que salir bien.
    fn orden(&mut self, que: &str, s: u8, id: u16, campos: Campos, plazo: u32) -> R<Vec<u8>> {
        let c = self.cliente(s)?;
        let (r, e) = self.pedir(que, s, c, id, campos, plazo)?;
        if e != 0 && e != error_qmi::SIN_EFECTO {
            return Err(Self::fallo(que, e));
        }
        Ok(r)
    }

    fn sesion_uim(&self) -> Vec<u8> {
        // Sesión de abastecimiento GW primaria (0), sin AID.
        alloc::vec![0, 0]
    }

    fn tarjeta(&mut self) -> R<EstadoSim> {
        let r = self.orden("estado de la tarjeta", servicio::UIM, 0x002f, Campos::new(), PLAZO_MS)?;
        let d = campo(&r, 0x10).ok_or_else(|| ErrorModem::formato("estado de la tarjeta sin datos"))?;
        let ranuras = usize::from(*d.get(8).unwrap_or(&0));
        let mut en = 9usize;
        let mut respuesta = EstadoSim::Ausente;
        for ranura in 0..ranuras.min(5) {
            let estado = *d.get(en).ok_or_else(|| ErrorModem::formato("tarjeta truncada"))?;
            let apps = usize::from(*d.get(en + 5).unwrap_or(&0));
            en += 6;
            for _ in 0..apps.min(16) {
                let (tipo, e_app) = (*d.get(en).unwrap_or(&0), *d.get(en + 1).unwrap_or(&0));
                let l = usize::from(*d.get(en + 6).unwrap_or(&0));
                let aid = trozo(d, en + 7, l).ok_or_else(|| ErrorModem::formato("aplicación de la tarjeta truncada"))?;
                let base = en + 7 + l;
                let (pin1, puk1) = (d.get(base + 2).copied(), d.get(base + 3).copied());
                en = base + 7;
                // USIM (2) o SIM (1); la primera que aparezca manda.
                if (tipo == 2 || tipo == 1) && respuesta == EstadoSim::Ausente {
                    self.aid = aid.to_vec();
                    self.ranura = ranura as u8 + 1;
                    respuesta = match e_app {
                        2 => EstadoSim::PinRequerido(pin1),
                        3 => EstadoSim::PukRequerido(puk1),
                        4 => EstadoSim::Bloqueada(String::from("personalización de operador o de aparato")),
                        5 | 6 => EstadoSim::Mala,
                        7 => EstadoSim::Lista,
                        _ => EstadoSim::Desconocido,
                    };
                }
            }
            if respuesta == EstadoSim::Ausente {
                respuesta = match estado {
                    1 => EstadoSim::SinPerfil,
                    2 => EstadoSim::Mala,
                    _ => EstadoSim::Ausente,
                };
                self.ranura = ranura as u8 + 1;
            }
        }
        Ok(respuesta)
    }

    fn modo(&mut self) -> R<(u8, bool)> {
        let r = self.orden("modo de la radio", servicio::DMS, 0x002d, Campos::new(), PLAZO_MS)?;
        let modo = campo(&r, 0x01).and_then(|v| v.first()).copied().unwrap_or(0xff);
        let restringido = campo(&r, 0x11).and_then(|v| v.first()) == Some(&1);
        Ok((modo, restringido))
    }

    fn texto_dms(&mut self, id: u16, tipo: u8) -> String {
        self.orden("identidad", servicio::DMS, id, Campos::new(), PLAZO_MS).ok().and_then(|r| campo(&r, tipo).map(texto)).unwrap_or_default()
    }

    /// Activa una familia de la sesión con su cliente WDS.
    fn arrancar_red(&mut self, apn: &Apn, familia: u8, sesion: u8) -> R<(u8, u32)> {
        let c = self.pedir_cliente(servicio::WDS)?;
        let r = (|| -> R<u32> {
            if self.formato.qmap != 0 {
                let mut punto = Vec::new();
                poner32(&mut punto, self.formato.enlace);
                poner32(&mut punto, self.formato.interfaz);
                let campos = Campos::new().campo(0x10, &punto).u8(0x11, sesion.saturating_add(1)).u32(0x13, 1);
                let (_, e) = self.pedir("asociar el canal de datos", servicio::WDS, c, 0x00a2, campos, PLAZO_MS)?;
                if e != 0 {
                    return Err(Self::fallo("asociar el canal de datos QMAP", e));
                }
            }
            let (_, e) = self.pedir("elegir la familia IP", servicio::WDS, c, 0x004d, Campos::new().u8(0x01, familia), PLAZO_MS)?;
            if e != 0 && e != error_qmi::SIN_EFECTO {
                return Err(Self::fallo("elegir la familia IP", e));
            }
            let mut campos = Campos::new().u8(0x19, familia);
            if !apn.nombre.is_empty() {
                campos = campos.campo(0x14, apn.nombre.as_bytes());
            }
            let auth = match apn.autenticacion {
                Autenticacion::Ninguna => 0,
                Autenticacion::Pap => 1,
                Autenticacion::Chap => 2,
            };
            if auth != 0 {
                campos = campos.u8(0x16, auth).campo(0x17, apn.usuario.as_bytes()).campo(0x18, apn.clave.as_bytes());
            }
            let (r, e) = self.pedir("activar el contexto de datos", servicio::WDS, c, 0x0020, campos, PLAZO_LARGO_MS)?;
            if e != 0 {
                let causa = campo(&r, 0x11).map(|v| format!("causa tipo {} razón {}", u16_le(v, 0).unwrap_or(0), u16_le(v, 2).unwrap_or(0))).unwrap_or_default();
                return Err(Self::fallo("activar el contexto de datos", e).en(&causa));
            }
            campo(&r, 0x01).and_then(|v| u32_le(v, 0)).ok_or_else(|| ErrorModem::formato("conexión sin identificador"))
        })();
        match r {
            Ok(h) => Ok((c, h)),
            Err(e) => {
                self.soltar_cliente(servicio::WDS, c);
                Err(e)
            }
        }
    }

    fn parar_red(&mut self, (c, h): (u8, u32)) {
        let _ = self.pedir("cerrar la conexión", servicio::WDS, c, 0x0021, Campos::new().u32(0x01, h), 30_000);
        self.soltar_cliente(servicio::WDS, c);
    }

    fn ajustes(&mut self, c: u8, config: &mut ConfigIp) -> R<()> {
        // DNS, direcciones, puerta de enlace, MTU y familia.
        let pedido = 1u32 << 4 | 1 << 8 | 1 << 9 | 1 << 13 | 1 << 15;
        let (r, e) = self.pedir("configuración IP", servicio::WDS, c, 0x002d, Campos::new().u32(0x10, pedido), PLAZO_MS)?;
        if e != 0 {
            return Err(Self::fallo("configuración IP", e));
        }
        if let Some(d) = campo(&r, 0x1e).and_then(ip4) {
            let mascara = campo(&r, 0x21).and_then(|v| u32_le(v, 0)).unwrap_or(u32::MAX);
            config.v4 = Some(ConfigIp4 {
                direccion: d,
                prefijo: mascara.leading_ones() as u8,
                puerta: campo(&r, 0x20).and_then(ip4).unwrap_or_default(),
                dns: [0x15, 0x16].iter().filter_map(|t| campo(&r, *t).and_then(ip4)).filter(|d| *d != [0; 4]).collect(),
            });
        }
        if let Some(v) = campo(&r, 0x25)
            && let Some(d) = v.get(..16).and_then(|d| <[u8; 16]>::try_from(d).ok())
        {
            config.v6 = Some(ConfigIp6 {
                direccion: d,
                prefijo: v.get(16).copied().unwrap_or(64).min(128),
                puerta: campo(&r, 0x26).and_then(|v| v.get(..16)).and_then(|d| d.try_into().ok()).unwrap_or_default(),
                dns: [0x27, 0x28].iter().filter_map(|t| campo(&r, *t).and_then(|v| v.get(..16)).and_then(|d| <[u8; 16]>::try_from(d).ok())).collect(),
            });
        }
        if let Some(m) = campo(&r, 0x29).and_then(|v| u32_le(v, 0)).and_then(|m| u16::try_from(m).ok()).filter(|m| *m >= 576) {
            config.mtu = Some(config.mtu.map_or(m, |a| a.min(m)));
        }
        Ok(())
    }
}

fn leer_senal(c: &[u8]) -> Option<Senal> {
    let mut s = Senal::default();
    let i8_en = |v: &[u8], n: usize| v.get(n).map(|b| i32::from(*b as i8));
    let i16_en = |v: &[u8], n: usize| u16_le(v, n).map(|b| i32::from(b as i16));
    if let Some(v) = campo(c, 0x12) {
        s.rssi_dbm = i8_en(v, 0);
    }
    if let Some(v) = campo(c, 0x13) {
        s.rssi_dbm = i8_en(v, 0);
    }
    if let Some(v) = campo(c, 0x14) {
        s.rssi_dbm = i8_en(v, 0);
        s.rsrq_db = i8_en(v, 1);
        s.rsrp_dbm = i16_en(v, 2);
        // La relación señal/ruido de LTE viene en décimas de dB.
        s.snr_db_x10 = i16_en(v, 4);
    }
    // En 5G, −32768 es «sin dato».
    if let Some(v) = campo(c, 0x17) {
        if let Some(p) = i16_en(v, 0).filter(|p| *p != -32768) {
            s.rsrp_dbm = Some(p);
        }
        if let Some(q) = i16_en(v, 2).filter(|p| *p != -32768) {
            s.snr_db_x10 = Some(q);
        }
    }
    (s != Senal::default()).then_some(s)
}

impl<C: Canal> Protocolo for Qmi<C> {
    fn nombre(&self) -> &'static str {
        "QMI"
    }

    fn iniciar(&mut self) -> R<()> {
        // Suelta los clientes que hayan quedado de antes.
        let (_, e) = self.pedir("sincronizar QMI", servicio::CTL, 0, 0x0027, Campos::new(), PLAZO_LARGO_MS / 6)?;
        if e != 0 {
            return Err(Self::fallo("sincronizar QMI", e));
        }
        self.clientes.clear();
        self.sesiones.clear();
        // Sin avisos se sigue consultando.
        let _ = self.orden("avisos de la red", servicio::NAS, 0x0003, Campos::new().u8(0x13, 1).u8(0x19, 1), PLAZO_MS);
        let _ = self.orden("avisos de la tarjeta", servicio::UIM, 0x002e, Campos::new().u32(0x01, 1), PLAZO_MS);
        let _ = self.orden("avisos de SMS", servicio::WMS, 0x0001, Campos::new().u8(0x10, 1), PLAZO_MS);
        self.cliente(servicio::DMS).map(|_| ())
    }

    fn cerrar(&mut self) {
        for s in core::mem::take(&mut self.sesiones) {
            for x in [s.v4, s.v6].into_iter().flatten() {
                self.parar_red(x);
            }
        }
        self.soltar_clientes();
    }

    fn preparar_datos(&mut self, f: &FormatoDatos) -> R<FormatoDatos> {
        let protocolo = match f.qmap {
            0 => 0u32,
            5 => 0x09,
            _ => 0x05,
        };
        let mut punto = Vec::new();
        poner32(&mut punto, f.enlace);
        poner32(&mut punto, f.interfaz);
        // Capa de enlace IP desnuda (2) y la agregación en los dos sentidos.
        let mut campos = Campos::new().u32(0x11, 2).u32(0x12, protocolo).u32(0x13, protocolo).campo(0x17, &punto);
        if f.qmap != 0 {
            campos = campos.u32(0x15, f.max_datagramas).u32(0x16, f.max_descarga);
        }
        // Los de antes no tienen WDA, o no aceptan IP desnuda: por USB siguen
        // con tramas 802.3.
        let viejo = FormatoDatos { qmap: 0, ethernet: true, ..*f };
        let r = match self.orden("formato de los datos", servicio::WDA, 0x0020, campos, PLAZO_MS) {
            Ok(r) => r,
            Err(e) if f.enlace == 2 && matches!(e.clase, Clase::Rechazado | Clase::NoSoportado) => {
                self.formato = viejo;
                return Ok(viejo);
            }
            Err(e) => return Err(e),
        };
        let leido = |t: u8| campo(&r, t).and_then(|v| u32_le(v, 0));
        if leido(0x11).is_some_and(|c| c != 2) {
            if f.enlace != 2 {
                return Err(ErrorModem::rechazado("el módem no acepta la capa de enlace de IP desnuda"));
            }
            self.formato = viejo;
            return Ok(viejo);
        }
        let mut dado = *f;
        if leido(0x13).is_some_and(|p| p != protocolo) {
            dado.qmap = 0;
        }
        dado.max_descarga = leido(0x16).unwrap_or(f.max_descarga);
        dado.max_datagramas = leido(0x15).unwrap_or(f.max_datagramas);
        self.formato = dado;
        Ok(dado)
    }

    fn identidad(&mut self) -> R<Identidad> {
        let mut id = Identidad {
            fabricante: self.texto_dms(0x0021, 0x01),
            modelo: self.texto_dms(0x0022, 0x01),
            revision: self.texto_dms(0x0023, 0x01),
            imei: self.texto_dms(0x0025, 0x11),
            ..Identidad::default()
        };
        // ICCID e IMSI salen de los archivos de la tarjeta.
        if self.tarjeta().is_ok() {
            // EF_ICCID (2FE2) del MF y EF_IMSI (6F07) de la USIM.
            if let Some(d) = self.leer_archivo(0x2fe2, &[0x3f00]) {
                id.iccid = crate::bytes::bcd_invertido(&d);
            }
            if let Some(d) = self.leer_archivo(0x6f07, &[0x3f00, 0x7fff])
                && let Some(l) = d.first()
                && let Some(v) = d.get(1..1 + usize::from(*l).min(8))
            {
                // El primer dígito comparte byte con la paridad.
                id.imsi = crate::bytes::bcd_invertido(v).chars().skip(1).collect();
            }
        }
        Ok(id)
    }

    fn sim(&mut self) -> R<EstadoSim> {
        self.tarjeta()
    }

    fn pin(&mut self, op: &OpPin) -> R<()> {
        // PIN1 es el 1.
        let mut info = alloc::vec![1u8];
        let id = match op {
            OpPin::Ingresar(p) => {
                con_largo(&mut info, p.as_bytes());
                0x0026
            }
            OpPin::Desbloquear { puk, nuevo } => {
                con_largo(&mut info, puk.as_bytes());
                con_largo(&mut info, nuevo.as_bytes());
                0x0027
            }
            OpPin::Cambiar { viejo, nuevo } => {
                con_largo(&mut info, viejo.as_bytes());
                con_largo(&mut info, nuevo.as_bytes());
                0x0028
            }
            OpPin::Exigir { pin, exigir } => {
                info.push(u8::from(*exigir));
                con_largo(&mut info, pin.as_bytes());
                0x0025
            }
        };
        let campos = Campos::new().campo(0x01, &self.sesion_uim()).campo(0x02, &info);
        let c = self.cliente(servicio::UIM)?;
        let (r, e) = self.pedir("PIN", servicio::UIM, c, id, campos, 30_000)?;
        if e != 0 {
            let quedan = campo(&r, 0x10)
                .map(|v| format!("quedan {} intentos de PIN y {} de PUK", v.first().unwrap_or(&0), v.get(1).unwrap_or(&0)))
                .unwrap_or_default();
            return Err(Self::fallo("PIN", e).en(&quedan));
        }
        Ok(())
    }

    fn radio(&mut self, encender: Option<bool>) -> R<(bool, bool)> {
        if let Some(e) = encender {
            // 0 en línea, 1 bajo consumo.
            self.orden("cambiar el modo de la radio", servicio::DMS, 0x002e, Campos::new().u8(0x01, u8::from(!e)), 30_000)?;
        }
        let (modo, restringido) = self.modo()?;
        Ok((!restringido, modo == 0))
    }

    fn registro(&mut self) -> R<InfoRegistro> {
        let r = self.orden("registro en la red", servicio::NAS, 0x0024, Campos::new(), PLAZO_MS)?;
        let s = campo(&r, 0x01).ok_or_else(|| ErrorModem::formato("registro sin datos"))?;
        let itinera = campo(&r, 0x10).and_then(|v| v.first()) == Some(&0);
        let mut i = InfoRegistro {
            estado: match s.first() {
                Some(0) => Registro::SinRegistro,
                Some(1) if itinera => Registro::Itinerancia,
                Some(1) => Registro::Local,
                Some(2) => Registro::Buscando,
                Some(3) => Registro::Denegado,
                _ => Registro::Desconocido,
            },
            tecnologia: s.get(5).map_or(Tecnologia::Ninguna, |r| tecnologia(*r)),
            ..InfoRegistro::default()
        };
        if let Some(p) = campo(&r, 0x12)
            && let (Some(mcc), Some(mnc)) = (u16_le(p, 0), u16_le(p, 2))
        {
            let tres = campo(&r, 0x27).and_then(|v| v.get(4)) == Some(&1);
            i.operador = plmn(mcc, mnc, tres);
            let l = usize::from(p.get(4).copied().unwrap_or(0));
            i.nombre = trozo(p, 5, l).map(texto).unwrap_or_default();
        }
        Ok(i)
    }

    fn registrar(&mut self, operador: Option<&str>) -> R<()> {
        let campos = match operador {
            None => Campos::new().u8(0x01, 1),
            Some(o) => {
                let mal = || ErrorModem::nuevo(Clase::Argumento, format!("«{}» no es un MCC+MNC de 5 o 6 cifras", o));
                if !(5..=6).contains(&o.len()) || !o.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(mal());
                }
                let (mcc, mnc) = o.split_at(3);
                let mut v = Vec::new();
                poner16(&mut v, mcc.parse().map_err(|_| mal())?);
                poner16(&mut v, mnc.parse().map_err(|_| mal())?);
                // LTE: el módem prueba la tecnología que haya.
                v.push(8);
                Campos::new().u8(0x01, 2).campo(0x10, &v).u8(0x12, u8::from(mnc.len() == 3))
            }
        };
        self.orden("registrarse", servicio::NAS, 0x0022, campos, PLAZO_LARGO_MS)?;
        Ok(())
    }

    fn buscar_redes(&mut self) -> R<Vec<RedVisible>> {
        let r = self.orden("buscar redes", servicio::NAS, 0x0021, Campos::new(), PLAZO_LARGO_MS)?;
        let Some(d) = campo(&r, 0x10) else { return Ok(Vec::new()) };
        let n = usize::from(u16_le(d, 0).unwrap_or(0)).min(64);
        let mut en = 2usize;
        let mut redes = Vec::new();
        for _ in 0..n {
            let (Some(mcc), Some(mnc), Some(estado), Some(l)) = (u16_le(d, en), u16_le(d, en + 2), d.get(en + 4), d.get(en + 5)) else { break };
            let l = usize::from(*l);
            redes.push(RedVisible {
                operador: plmn(mcc, mnc, false),
                nombre: trozo(d, en + 6, l).map(texto).unwrap_or_default(),
                actual: estado & 1 != 0,
                prohibida: estado & 0x10 != 0,
                tecnologia: Tecnologia::Ninguna,
            });
            en += 6 + l;
        }
        // La tecnología de cada una va en otro campo, por MCC y MNC.
        if let Some(t) = campo(&r, 0x11) {
            for v in t.get(2..).unwrap_or_default().chunks_exact(5).take(64) {
                let (Some(mcc), Some(mnc)) = (u16_le(v, 0), u16_le(v, 2)) else { continue };
                let p = plmn(mcc, mnc, false);
                if let Some(red) = redes.iter_mut().find(|x| x.operador == p && x.tecnologia == Tecnologia::Ninguna) {
                    red.tecnologia = tecnologia(v.get(4).copied().unwrap_or(0));
                }
            }
        }
        Ok(redes)
    }

    fn senal(&mut self) -> R<Senal> {
        let r = self.orden("señal", servicio::NAS, 0x004f, Campos::new(), PLAZO_MS)?;
        Ok(leer_senal(&r).unwrap_or_default())
    }

    fn preferir(&mut self, p: &Preferencia) -> R<()> {
        let mut campos = Campos::new();
        let mut modos = 0u16;
        for t in &p.tecnologias {
            modos |= match t {
                Tecnologia::Cdma => 0b11,
                Tecnologia::Gsm | Tecnologia::Gprs | Tecnologia::Edge => 1 << 2,
                Tecnologia::Umts | Tecnologia::Hspa => 1 << 3,
                Tecnologia::Lte => 1 << 4,
                Tecnologia::Nr | Tecnologia::NrNoAutonomo => 1 << 6,
                Tecnologia::Ninguna => 0,
            };
        }
        if modos != 0 {
            campos = campos.campo(0x11, &modos.to_le_bytes());
        }
        if !p.bandas_lte.is_empty() {
            let mascara = p.bandas_lte.iter().filter(|b| (1..=64).contains(*b)).fold(0u64, |m, b| m | 1 << (b - 1));
            campos = campos.campo(0x15, &mascara.to_le_bytes());
        }
        if !p.bandas_nr.is_empty() {
            let mut m = [0u64; 8];
            for b in p.bandas_nr.iter().filter(|b| (1..=512).contains(*b)) {
                m[usize::from((b - 1) / 64)] |= 1 << ((b - 1) % 64);
            }
            let v: Vec<u8> = m.iter().flat_map(|x| x.to_le_bytes()).collect();
            campos = campos.campo(0x2f, &v).campo(0x30, &v);
        }
        if campos.0.is_empty() {
            return Err(ErrorModem::nuevo(Clase::Argumento, "no se dijo qué tecnologías o bandas"));
        }
        // Cambio permanente.
        self.orden("preferencia de red", servicio::NAS, 0x0033, campos.u8(0x17, 1), 30_000)?;
        Ok(())
    }

    fn bandas(&mut self) -> R<String> {
        let r = self.orden("bandas en uso", servicio::NAS, 0x0031, Campos::new(), PLAZO_MS)?;
        let d = campo(&r, 0x01).ok_or_else(|| ErrorModem::formato("sin lista de bandas"))?;
        let mut t = String::new();
        for v in d.get(1..).unwrap_or_default().chunks_exact(5).take(16) {
            // La clase de banda es un número propio de QMI: se da tal cual.
            t += &format!(
                "{}: clase de banda {} canal {}\n",
                tecnologia(v[0]).texto(),
                u16::from_le_bytes([v[1], v[2]]),
                u16::from_le_bytes([v[3], v[4]])
            );
        }
        Ok(t)
    }

    fn conectar(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp> {
        self.desconectar(sesion)?;
        let mut s = SesionDatos { sesion, v4: None, v6: None };
        let mut fallo = None;
        if apn.tipo.quiere_v4() {
            match self.arrancar_red(apn, 4, sesion) {
                Ok(x) => s.v4 = Some(x),
                Err(e) => fallo = Some(e),
            }
        }
        if apn.tipo.quiere_v6() {
            match self.arrancar_red(apn, 6, sesion) {
                Ok(x) => s.v6 = Some(x),
                Err(e) => fallo = Some(e),
            }
        }
        // Con una familia basta: hay redes que solo dan una.
        if s.v4.is_none() && s.v6.is_none() {
            return Err(fallo.unwrap_or_else(|| ErrorModem::rechazado("la red no dio ninguna familia IP")));
        }
        self.sesiones.push(s);
        self.configuracion(sesion)
    }

    fn desconectar(&mut self, sesion: u8) -> R<()> {
        while let Some(i) = self.sesiones.iter().position(|s| s.sesion == sesion) {
            let s = self.sesiones.remove(i);
            for x in [s.v4, s.v6].into_iter().flatten() {
                self.parar_red(x);
            }
        }
        Ok(())
    }

    fn configuracion(&mut self, sesion: u8) -> R<ConfigIp> {
        let Some(s) = self.sesiones.iter().find(|s| s.sesion == sesion) else {
            return Err(ErrorModem::rechazado("esa sesión no está conectada"));
        };
        let clientes: Vec<u8> = [s.v4, s.v6].into_iter().flatten().map(|(c, _)| c).collect();
        let mut config = ConfigIp::default();
        for c in clientes {
            self.ajustes(c, &mut config)?;
        }
        Ok(config)
    }

    fn trafico(&mut self, sesion: u8) -> R<Trafico> {
        let Some(s) = self.sesiones.iter().find(|s| s.sesion == sesion) else {
            return Err(ErrorModem::rechazado("esa sesión no está conectada"));
        };
        let clientes: Vec<u8> = [s.v4, s.v6].into_iter().flatten().map(|(c, _)| c).collect();
        let mut t = Trafico::default();
        for c in clientes {
            // Paquetes y bytes bien enviados y recibidos.
            let (r, e) = self.pedir("datos usados", servicio::WDS, c, 0x0024, Campos::new().u32(0x01, 0x01 | 0x02 | 0x40 | 0x80), PLAZO_MS)?;
            if e != 0 {
                return Err(Self::fallo("datos usados", e));
            }
            let u32_de = |tipo| campo(&r, tipo).and_then(|v| u32_le(v, 0)).filter(|v| *v != u32::MAX).map_or(0, u64::from);
            let u64_de = |tipo| campo(&r, tipo).and_then(|v| u64_le(v, 0)).unwrap_or(0);
            t.tx_paquetes = t.tx_paquetes.saturating_add(u32_de(0x10));
            t.rx_paquetes = t.rx_paquetes.saturating_add(u32_de(0x11));
            t.tx_bytes = t.tx_bytes.saturating_add(u64_de(0x19));
            t.rx_bytes = t.rx_bytes.saturating_add(u64_de(0x1a));
        }
        Ok(t)
    }

    fn sms_listar(&mut self) -> R<Vec<SmsGuardado>> {
        let mut lista = Vec::new();
        let mut fallo = None;
        // En la tarjeta (0) y en la memoria del módem (1).
        for almacen in [0u8, 1] {
            let campos = Campos::new().u8(0x01, almacen).u8(0x12, 1);
            let r = match self.orden("lista de SMS", servicio::WMS, 0x0031, campos, 30_000) {
                Ok(r) => r,
                Err(e) => {
                    fallo = Some(e);
                    continue;
                }
            };
            let Some(d) = campo(&r, 0x01) else { continue };
            let n = u32_le(d, 0).unwrap_or(0).min(255) as usize;
            for k in 0..n {
                let Some(indice) = u32_le(d, 4 + 5 * k) else { break };
                let mut quien = alloc::vec![almacen];
                poner32(&mut quien, indice);
                let r = self.orden("leer un SMS", servicio::WMS, 0x0022, Campos::new().campo(0x01, &quien).u8(0x10, 1), 30_000)?;
                let Some(m) = campo(&r, 0x01) else { continue };
                let l = usize::from(u16_le(m, 2).unwrap_or(0));
                if let Some(pdu) = trozo(m, 4, l) {
                    // El almacén va en el bit alto del índice.
                    lista.push(SmsGuardado { indice: indice | u32::from(almacen) << 31, leido: m.first() == Some(&0), pdu: pdu.to_vec() });
                }
            }
        }
        match fallo {
            Some(e) if lista.is_empty() => Err(e),
            _ => Ok(lista),
        }
    }

    fn sms_enviar(&mut self, pdu: &[u8]) -> R<()> {
        // Formato GSM/WCDMA punto a punto (6).
        let mut v = alloc::vec![6u8];
        poner16(&mut v, pdu.len().min(usize::from(u16::MAX)) as u16);
        v.extend_from_slice(pdu);
        self.orden("enviar el SMS", servicio::WMS, 0x0020, Campos::new().campo(0x01, &v), PLAZO_LARGO_MS)?;
        Ok(())
    }

    fn sms_borrar(&mut self, indice: u32) -> R<()> {
        let campos = Campos::new().u8(0x01, (indice >> 31) as u8).u32(0x10, indice & 0x7fff_ffff).u8(0x12, 1);
        self.orden("borrar el SMS", servicio::WMS, 0x0024, campos, 30_000)?;
        Ok(())
    }

    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8> {
        // Para saber en qué ranura está la tarjeta.
        self.tarjeta()?;
        let mut v = Vec::new();
        con_largo(&mut v, aid);
        let campos = Campos::new().u8(0x01, self.ranura).campo(0x10, &v);
        let r = self.orden("abrir un canal a la tarjeta", servicio::UIM, 0x0042, campos, 30_000)?;
        campo(&r, 0x10).and_then(|v| v.first()).copied().ok_or_else(|| ErrorModem::formato("la tarjeta no dio el canal"))
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>> {
        let mut v = Vec::new();
        poner16(&mut v, apdu.len().min(usize::from(u16::MAX)) as u16);
        v.extend_from_slice(apdu);
        let campos = Campos::new().u8(0x01, self.ranura).campo(0x02, &v).u8(0x10, canal);
        let r = self.orden("APDU", servicio::UIM, 0x003b, campos, 30_000)?;
        let d = campo(&r, 0x10).ok_or_else(|| ErrorModem::formato("APDU sin respuesta"))?;
        let l = usize::from(u16_le(d, 0).unwrap_or(0));
        trozo(d, 2, l).map(<[u8]>::to_vec).ok_or_else(|| ErrorModem::formato("respuesta APDU truncada"))
    }

    fn canal_cerrar(&mut self, canal: u8) -> R<()> {
        let campos = Campos::new().u8(0x01, self.ranura).u8(0x11, canal);
        self.orden("cerrar el canal de la tarjeta", servicio::UIM, 0x003f, campos, PLAZO_MS)?;
        Ok(())
    }

    fn desbloquear(&mut self, metodo: &Metodo) -> R<()> {
        match metodo {
            Metodo::Dms => {
                self.orden("desbloqueo FCC (DMS)", servicio::DMS, 0x555f, Campos::new(), 30_000)?;
                Ok(())
            }
            Metodo::Foxconn => {
                let version = |q: &mut Self, tipo: u8| -> R<String> {
                    let r = q.orden("versión del firmware", servicio::DMS, 0x555e, Campos::new().u8(0x01, tipo), PLAZO_MS)?;
                    Ok(campo(&r, 0x01).map(texto).unwrap_or_default())
                };
                // La segunda forma firma las versiones y el IMEI; si falla, la primera.
                let segunda = (|| -> R<()> {
                    let firmware = version(self, crate::fcc::FOXCONN_MCFG)?;
                    let apps = version(self, crate::fcc::FOXCONN_APPS)?;
                    let imei = self.texto_dms(0x0025, 0x11);
                    let magia = crate::fcc::respuesta_foxconn(&firmware, &apps, &imei)
                        .ok_or_else(|| ErrorModem::formato("faltan las versiones o el IMEI"))?;
                    let campos = Campos::new().campo(0x01, magia.as_bytes()).u8(0x02, crate::fcc::FOXCONN_NUMERO);
                    self.orden("desbloqueo FCC (Foxconn v2)", servicio::DMS, 0x5571, campos, 30_000)?;
                    Ok(())
                })();
                if segunda.is_ok() {
                    return Ok(());
                }
                self.orden("desbloqueo FCC (Foxconn v1)", servicio::DMS, 0x5571, Campos::new().u8(0x01, 0), 30_000)?;
                Ok(())
            }
            _ => Err(ErrorModem::no_soportado("ese desbloqueo FCC con QMI")),
        }
    }

    fn eventos(&mut self) -> Vec<Evento> {
        for _ in 0..32 {
            match self.canal.recibir(0) {
                Ok(Some(d)) => {
                    if let Some(m) = leer(&d)
                        && m.indicacion
                    {
                        self.indicacion(&m);
                    }
                }
                _ => break,
            }
        }
        core::mem::take(&mut self.eventos)
    }

    fn suspender(&mut self, despertar: bool) -> R<()> {
        // Sin avisos de la red mientras duerme; los de SMS según se quiera despertar.
        let _ = self.orden("avisos de la red", servicio::NAS, 0x0003, Campos::new().u8(0x13, 0).u8(0x19, 0), PLAZO_MS);
        if !despertar {
            let _ = self.orden("avisos de SMS", servicio::WMS, 0x0001, Campos::new().u8(0x10, 0), PLAZO_MS);
        }
        Ok(())
    }

    fn reanudar(&mut self) -> R<()> {
        let avisos = self.orden("avisos de la red", servicio::NAS, 0x0003, Campos::new().u8(0x13, 1).u8(0x19, 1), PLAZO_MS);
        if avisos.is_err() {
            // El módem se reinició: clientes nuevos.
            self.eventos.extend(self.sesiones.iter().map(|s| Evento::Desconectado(s.sesion)));
            return self.iniciar();
        }
        let _ = self.orden("avisos de SMS", servicio::WMS, 0x0001, Campos::new().u8(0x10, 1), PLAZO_MS);
        Ok(())
    }
}

impl<C: Canal> Qmi<C> {
    /// Un archivo transparente de la tarjeta, por su camino de directorios.
    fn leer_archivo(&mut self, archivo: u16, camino: &[u16]) -> Option<Vec<u8>> {
        let mut f = Vec::new();
        poner16(&mut f, archivo);
        f.push((camino.len() * 2) as u8);
        for d in camino {
            poner16(&mut f, *d);
        }
        // Desde el comienzo y entero.
        let campos = Campos::new().campo(0x01, &self.sesion_uim()).campo(0x02, &f).campo(0x03, &[0, 0, 0, 0]);
        let r = self.orden("leer un archivo de la tarjeta", servicio::UIM, 0x0020, campos, PLAZO_MS).ok()?;
        let d = campo(&r, 0x11)?;
        trozo(d, 2, usize::from(u16_le(d, 0)?)).map(<[u8]>::to_vec)
    }
}
