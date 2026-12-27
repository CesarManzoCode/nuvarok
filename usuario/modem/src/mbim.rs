//! MBIM 1.0 (USB-IF) con las extensiones de Microsoft: MBIMEx 2.0, control de
//! acceso a la UICC y los servicios de fabricante para el desbloqueo de radio.
//! También lleva QMI dentro (servicio «QMI»).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::bytes::{a_utf16_le, fijar32, poner32, trozo, u32_le, u64_le, utf16_le};
use crate::fcc::Metodo;
use crate::protocolo::{Canal, Protocolo};
use crate::tipos::*;

pub type Uuid = [u8; 16];

pub const CONEXION_BASICA: Uuid = [0xa2, 0x89, 0xcc, 0x33, 0xbc, 0xbb, 0x8b, 0x4f, 0xb6, 0xb0, 0x13, 0x3e, 0xc2, 0xaa, 0xe6, 0xdf];
pub const SMS: Uuid = [0x53, 0x3f, 0xbe, 0xeb, 0x14, 0xfe, 0x44, 0x67, 0x9f, 0x90, 0x33, 0xa2, 0x23, 0xe5, 0x6c, 0x3f];
pub const MS_EXTENSIONES: Uuid = [0x3d, 0x01, 0xdc, 0xc5, 0xfe, 0xf5, 0x4d, 0x05, 0x0d, 0x3a, 0xbe, 0xf7, 0x05, 0x8e, 0x9a, 0xaf];
pub const MS_UICC: Uuid = [0xc2, 0xf6, 0x58, 0x8e, 0xf0, 0x37, 0x4b, 0xc9, 0x86, 0x65, 0xf4, 0xd4, 0x4b, 0xd0, 0x93, 0x67];
pub const QMI: Uuid = [0xd1, 0xa3, 0x0b, 0xc2, 0xf9, 0x7a, 0x6e, 0x43, 0xbf, 0x65, 0xc7, 0xe2, 0x4f, 0xb0, 0xf0, 0xd3];
pub const QUECTEL: Uuid = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x11];
pub const INTEL_AUTENTICACION: Uuid = [0xf8, 0x5d, 0x46, 0xef, 0xab, 0x26, 0x40, 0x81, 0x98, 0x68, 0x4d, 0x18, 0x3c, 0x0a, 0x3a, 0xec];
/// El contexto de Internet de `Connect`.
const CONTEXTO_INTERNET: Uuid = [0x7e, 0x5e, 0x2a, 0x7e, 0x4e, 0x6f, 0x72, 0x72, 0x73, 0x6b, 0x65, 0x6e, 0x7e, 0x5e, 0x2a, 0x7e];

mod tipo_mensaje {
    pub const ABRIR: u32 = 1;
    pub const CERRAR: u32 = 2;
    pub const ORDEN: u32 = 3;
    pub const ABIERTO: u32 = 0x8000_0001;
    pub const CERRADO: u32 = 0x8000_0002;
    pub const HECHA: u32 = 0x8000_0003;
    pub const ERROR_FUNCION: u32 = 0x8000_0004;
    pub const AVISO: u32 = 0x8000_0007;
}

/// Identificadores de orden (CID) de cada servicio.
mod cid {
    pub const CAPACIDADES: u32 = 1;
    pub const SUSCRIPTOR: u32 = 2;
    pub const RADIO: u32 = 3;
    pub const PIN: u32 = 4;
    pub const REDES_VISIBLES: u32 = 8;
    pub const REGISTRO: u32 = 9;
    pub const PAQUETES: u32 = 10;
    pub const SENAL: u32 = 11;
    pub const CONECTAR: u32 = 12;
    pub const CONFIG_IP: u32 = 15;
    pub const SERVICIOS: u32 = 16;
    pub const SUSCRIBIR: u32 = 19;
    pub const ESTADISTICAS: u32 = 20;
    // SMS
    pub const SMS_CONFIGURACION: u32 = 1;
    pub const SMS_LEER: u32 = 2;
    pub const SMS_ENVIAR: u32 = 3;
    pub const SMS_BORRAR: u32 = 4;
    pub const SMS_ALMACEN: u32 = 5;
    // Extensiones de Microsoft
    pub const VERSION: u32 = 15;
    pub const REINICIAR: u32 = 10;
    // UICC
    pub const ABRIR_CANAL: u32 = 2;
    pub const CERRAR_CANAL: u32 = 3;
    pub const APDU: u32 = 4;
}

const CABECERA: usize = 12;
/// Cabecera más la de fragmentación.
const CON_FRAGMENTO: usize = 20;
/// Un mensaje armado no pasa de aquí: uno mayor es basura.
const MAXIMO_ARMADO: usize = 256 * 1024;

fn texto_estado(e: u32) -> &'static str {
    match e {
        1 => "ocupado",
        2 => "falló",
        3 => "no hay SIM",
        4 => "la SIM no sirve",
        5 => "hace falta el PIN",
        6 => "el PIN está desactivado",
        7 => "no está registrado",
        8 => "no se encontraron operadores",
        9 => "el módem no lo admite",
        10 => "el operador no se ve",
        11 => "esa tecnología no está disponible",
        12 => "el servicio de paquetes no está adjunto",
        13 => "demasiados contextos activos",
        14 => "todavía no está inicializado",
        16 => "el contexto no está activado",
        17 => "el servicio no está activado",
        18 => "APN no válido",
        19 => "usuario o clave no válidos",
        20 => "la radio está apagada",
        21 => "parámetros no válidos",
        28 => "operación no permitida",
        30 => "índice de memoria no válido",
        31 => "memoria llena",
        0x8743_0001 => "la tarjeta no tiene canales lógicos libres",
        0x8743_0002 => "la tarjeta no aceptó la selección de la aplicación",
        0x8743_0003 => "canal lógico no válido",
        _ => "error",
    }
}

fn error_estado(que: &str, estado: u32) -> ErrorModem {
    let clase = match estado {
        5 => Clase::Pin,
        9 => Clase::NoSoportado,
        _ => Clase::Rechazado,
    };
    ErrorModem::nuevo(clase, format!("{}: el módem contestó {} ({:#x})", que, texto_estado(estado), estado))
}

/// Arma un búfer de información: la parte fija y, detrás, lo de largo variable.
/// Los desplazamientos son desde el comienzo.
struct Armador {
    fija: Vec<u8>,
    /// Dónde va cada desplazamiento pendiente y qué datos apunta.
    pendientes: Vec<(usize, Vec<u8>)>,
}

impl Armador {
    fn new() -> Armador {
        Armador { fija: Vec::new(), pendientes: Vec::new() }
    }

    fn u32(mut self, n: u32) -> Armador {
        poner32(&mut self.fija, n);
        self
    }

    fn fijo(mut self, d: &[u8]) -> Armador {
        self.fija.extend_from_slice(d);
        self
    }

    /// Par (desplazamiento, largo) de datos que van detrás.
    fn variable(mut self, d: Vec<u8>) -> Armador {
        let en = self.fija.len();
        poner32(&mut self.fija, 0);
        poner32(&mut self.fija, d.len() as u32);
        if !d.is_empty() {
            self.pendientes.push((en, d));
        }
        self
    }

    /// Par (largo, desplazamiento), como los arreglos del control de la UICC.
    fn variable_uicc(mut self, d: Vec<u8>) -> Armador {
        poner32(&mut self.fija, d.len() as u32);
        let en = self.fija.len();
        poner32(&mut self.fija, 0);
        if !d.is_empty() {
            self.pendientes.push((en, d));
        }
        self
    }

    fn texto(self, t: &str) -> Armador {
        self.variable(a_utf16_le(t))
    }

    fn terminar(mut self) -> Vec<u8> {
        for (en, d) in core::mem::take(&mut self.pendientes) {
            while self.fija.len() % 4 != 0 {
                self.fija.push(0);
            }
            let donde = self.fija.len() as u32;
            fijar32(&mut self.fija, en, donde);
            self.fija.extend_from_slice(&d);
        }
        while self.fija.len() % 4 != 0 {
            self.fija.push(0);
        }
        self.fija
    }
}

/// Un búfer de información recibido.
#[derive(Clone, Copy)]
struct Info<'a>(&'a [u8]);

impl<'a> Info<'a> {
    fn u32(self, en: usize) -> R<u32> {
        u32_le(self.0, en).ok_or_else(|| ErrorModem::formato(format!("respuesta MBIM corta: {} bytes, hacía falta el campo en {}", self.0.len(), en)))
    }

    fn u64(self, en: usize) -> R<u64> {
        u64_le(self.0, en).ok_or_else(|| ErrorModem::formato("respuesta MBIM corta"))
    }

    /// Los datos de un par (desplazamiento, largo) en `en`.
    fn variable(self, en: usize) -> R<&'a [u8]> {
        let (d, l) = (self.u32(en)? as usize, self.u32(en.saturating_add(4))? as usize);
        if l == 0 {
            return Ok(&[]);
        }
        trozo(self.0, d, l).ok_or_else(|| ErrorModem::formato("un dato de la respuesta MBIM se sale del mensaje"))
    }

    /// Como `variable`, con el par al revés (largo, desplazamiento).
    fn variable_uicc(self, en: usize) -> R<&'a [u8]> {
        let (l, d) = (self.u32(en)? as usize, self.u32(en.saturating_add(4))? as usize);
        if l == 0 {
            return Ok(&[]);
        }
        trozo(self.0, d, l).ok_or_else(|| ErrorModem::formato("un dato de la respuesta MBIM se sale del mensaje"))
    }

    fn texto(self, en: usize) -> R<String> {
        self.variable(en).map(utf16_le)
    }

    /// Lo que hay desde el desplazamiento guardado en `en` (0 = nada).
    fn desde(self, en: usize) -> R<&'a [u8]> {
        let d = self.u32(en)? as usize;
        if d == 0 {
            return Ok(&[]);
        }
        self.0.get(d..).ok_or_else(|| ErrorModem::formato("un desplazamiento MBIM se sale del mensaje"))
    }
}

struct Aviso {
    servicio: Uuid,
    cid: u32,
    info: Vec<u8>,
}

/// Lo que se está armando de los fragmentos.
struct Armando {
    tipo: u32,
    transaccion: u32,
    total: u32,
    siguiente: u32,
    datos: Vec<u8>,
}

enum Recibido {
    Abierto(u32),
    Cerrado,
    Hecha { transaccion: u32, servicio: Uuid, cid: u32, estado: u32, info: Vec<u8> },
    Aviso,
}

/// Una sesión MBIM sobre su canal.
pub struct Mbim<C> {
    canal: C,
    transaccion: u32,
    abierta: bool,
    armando: Option<Armando>,
    avisos: VecDeque<Aviso>,
    /// La versión de MBIMEx acordada (0 = solo 1.0).
    version_ex: u16,
    /// Las sesiones activadas.
    activas: Vec<u8>,
    despertar_sms: bool,
    /// Qué pide la red como tamaño de mensaje.
    maximo: usize,
}

const PLAZO_MS: u32 = 10_000;
/// Conectar y buscar redes tardan.
const PLAZO_LARGO_MS: u32 = 180_000;

impl<C: Canal> Mbim<C> {
    pub fn nuevo(canal: C) -> Mbim<C> {
        let maximo = canal.maximo().clamp(64, 0x8000);
        Mbim { canal, transaccion: 0, abierta: false, armando: None, avisos: VecDeque::new(), version_ex: 0, activas: Vec::new(), despertar_sms: false, maximo }
    }

    pub fn canal(&mut self) -> &mut C {
        &mut self.canal
    }

    fn siguiente(&mut self) -> u32 {
        self.transaccion = self.transaccion.wrapping_add(1).max(1);
        self.transaccion
    }

    fn mensaje(&mut self, tipo: u32, transaccion: u32, cuerpo: &[u8]) -> R<()> {
        let mut m = Vec::new();
        poner32(&mut m, tipo);
        poner32(&mut m, (CABECERA + cuerpo.len()) as u32);
        poner32(&mut m, transaccion);
        m.extend_from_slice(cuerpo);
        self.canal.enviar(&m)
    }

    /// Manda una orden, partida en fragmentos si hace falta.
    fn mandar(&mut self, servicio: &Uuid, orden: u32, escritura: bool, info: &[u8]) -> R<u32> {
        let t = self.siguiente();
        let mut cuerpo = Vec::new();
        cuerpo.extend_from_slice(servicio);
        poner32(&mut cuerpo, orden);
        poner32(&mut cuerpo, u32::from(escritura));
        poner32(&mut cuerpo, info.len() as u32);
        cuerpo.extend_from_slice(info);
        let por_fragmento = self.maximo.saturating_sub(CON_FRAGMENTO).max(1);
        let total = cuerpo.len().div_ceil(por_fragmento).max(1);
        for (n, parte) in cuerpo.chunks(por_fragmento).enumerate() {
            let mut f = Vec::new();
            poner32(&mut f, total as u32);
            poner32(&mut f, n as u32);
            f.extend_from_slice(parte);
            self.mensaje(tipo_mensaje::ORDEN, t, &f)?;
        }
        Ok(t)
    }

    /// Un mensaje del módem, si completa uno.
    fn tomar(&mut self, m: &[u8]) -> R<Option<Recibido>> {
        let corto = || ErrorModem::formato(format!("mensaje MBIM de {} bytes, demasiado corto", m.len()));
        let (tipo, largo, transaccion) = (u32_le(m, 0).ok_or_else(corto)?, u32_le(m, 4).ok_or_else(corto)? as usize, u32_le(m, 8).ok_or_else(corto)?);
        let m = m.get(..largo).filter(|m| m.len() >= CABECERA).ok_or_else(corto)?;
        match tipo {
            tipo_mensaje::ABIERTO => Ok(Some(Recibido::Abierto(u32_le(m, 12).ok_or_else(corto)?))),
            tipo_mensaje::CERRADO => Ok(Some(Recibido::Cerrado)),
            tipo_mensaje::ERROR_FUNCION => {
                let e = u32_le(m, 12).unwrap_or(0);
                // 4 = no abierto: el módem se reinició.
                if e == 5 {
                    self.abierta = false;
                }
                Err(ErrorModem::rechazado(format!("el módem informa un error de MBIM {}", e)))
            }
            tipo_mensaje::HECHA | tipo_mensaje::AVISO => {
                let (total, actual) = (u32_le(m, 12).ok_or_else(corto)?, u32_le(m, 16).ok_or_else(corto)?);
                let parte = m.get(CON_FRAGMENTO..).ok_or_else(corto)?;
                if actual == 0 {
                    self.armando = Some(Armando { tipo, transaccion, total, siguiente: 0, datos: Vec::new() });
                }
                let Some(a) = &mut self.armando else { return Err(ErrorModem::formato("fragmento MBIM sin su comienzo")) };
                if a.tipo != tipo || a.transaccion != transaccion || a.total != total || a.siguiente != actual || a.datos.len() + parte.len() > MAXIMO_ARMADO {
                    self.armando = None;
                    return Err(ErrorModem::formato("fragmentos MBIM desordenados"));
                }
                a.datos.extend_from_slice(parte);
                a.siguiente = actual.wrapping_add(1);
                if a.siguiente < total {
                    return Ok(None);
                }
                let Some(a) = self.armando.take() else { return Ok(None) };
                let d = a.datos.as_slice();
                let servicio: Uuid = d.get(..16).and_then(|s| s.try_into().ok()).ok_or_else(corto)?;
                let cid = u32_le(d, 16).ok_or_else(corto)?;
                let (estado, en) = if tipo == tipo_mensaje::HECHA { (u32_le(d, 20).ok_or_else(corto)?, 24) } else { (0, 20) };
                let n = u32_le(d, en).ok_or_else(corto)? as usize;
                let info = trozo(d, en + 4, n).ok_or_else(corto)?.to_vec();
                if tipo == tipo_mensaje::HECHA {
                    Ok(Some(Recibido::Hecha { transaccion, servicio, cid, estado, info }))
                } else {
                    if self.avisos.len() < 64 {
                        self.avisos.push_back(Aviso { servicio, cid, info });
                    }
                    Ok(Some(Recibido::Aviso))
                }
            }
            _ => Ok(None),
        }
    }

    fn esperar(&mut self, que: &str, plazo_ms: u32, mut es: impl FnMut(&Recibido) -> bool) -> R<Recibido> {
        // Con trozos cortos se ve a tiempo que el módem se fue.
        let mut queda = plazo_ms;
        loop {
            let paso = queda.min(200);
            match self.canal.recibir(paso)? {
                Some(m) => {
                    if let Some(r) = self.tomar(&m)?
                        && es(&r)
                    {
                        return Ok(r);
                    }
                }
                None => {
                    queda = queda.saturating_sub(paso);
                    if queda == 0 {
                        return Err(ErrorModem::plazo(que));
                    }
                }
            }
        }
    }

    /// Una orden y su respuesta, sin mirar el estado.
    fn pedir(&mut self, que: &str, servicio: &Uuid, orden: u32, escritura: bool, info: &[u8], plazo: u32) -> R<(u32, Vec<u8>)> {
        let t = self.mandar(servicio, orden, escritura, info)?;
        let r = self.esperar(que, plazo, |r| matches!(r, Recibido::Hecha { transaccion, servicio: s, cid, .. } if *transaccion == t && s == servicio && *cid == orden))?;
        match r {
            Recibido::Hecha { estado, info, .. } => Ok((estado, info)),
            _ => Err(ErrorModem::formato("respuesta MBIM inesperada")),
        }
    }

    /// Una orden que tiene que salir bien.
    fn orden(&mut self, que: &str, servicio: &Uuid, orden: u32, escritura: bool, info: &[u8], plazo: u32) -> R<Vec<u8>> {
        let (estado, info) = self.pedir(que, servicio, orden, escritura, info, plazo)?;
        if estado != 0 {
            return Err(error_estado(que, estado));
        }
        Ok(info)
    }

    fn consulta(&mut self, que: &str, servicio: &Uuid, orden: u32) -> R<Vec<u8>> {
        self.orden(que, servicio, orden, false, &[], PLAZO_MS)
    }

    /// Los CID que el módem anuncia de un servicio.
    fn cids(&mut self, servicio: &Uuid) -> R<Vec<u32>> {
        let info = self.consulta("servicios del módem", &CONEXION_BASICA, cid::SERVICIOS)?;
        let i = Info(&info);
        let n = i.u32(0)?.min(64) as usize;
        for k in 0..n {
            let s = i.variable(8 + 8 * k)?;
            if s.get(..16) == Some(servicio.as_slice()) {
                let cuantos = u32_le(s, 24).unwrap_or(0).min(128) as usize;
                return Ok((0..cuantos).filter_map(|j| u32_le(s, 28 + 4 * j)).collect());
            }
        }
        Ok(Vec::new())
    }

    /// Acuerda MBIMEx 2.0 si el módem la ofrece.
    fn acordar_version(&mut self) -> R<()> {
        if !self.cids(&MS_EXTENSIONES)?.contains(&cid::VERSION) {
            return Ok(());
        }
        // MBIM 1.0 y extensiones 2.0, en BCD.
        let info = [0x00, 0x01, 0x00, 0x02];
        let r = self.orden("versión de MBIMEx", &MS_EXTENSIONES, cid::VERSION, false, &info, PLAZO_MS)?;
        self.version_ex = crate::bytes::u16_le(&r, 2).unwrap_or(0);
        Ok(())
    }

    fn suscribir(&mut self, todo: bool) -> R<()> {
        let basicos: &[u32] = if todo {
            &[cid::SUSCRIPTOR, cid::RADIO, cid::REGISTRO, cid::PAQUETES, cid::SENAL, cid::CONECTAR, cid::CONFIG_IP]
        } else {
            &[]
        };
        let sms: &[u32] = if todo || self.despertar_sms { &[cid::SMS_LEER, cid::SMS_ALMACEN] } else { &[] };
        let entradas: Vec<(Uuid, &[u32])> = [(CONEXION_BASICA, basicos), (SMS, sms)].into_iter().filter(|(_, c)| !c.is_empty()).collect();
        let mut a = Armador::new().u32(entradas.len() as u32);
        for (s, cids) in &entradas {
            let mut e = s.to_vec();
            poner32(&mut e, cids.len() as u32);
            for c in *cids {
                poner32(&mut e, *c);
            }
            a = a.variable(e);
        }
        let info = a.terminar();
        self.orden("suscripción a los avisos", &CONEXION_BASICA, cid::SUSCRIBIR, true, &info, PLAZO_MS)?;
        Ok(())
    }

    fn suscriptor(&mut self) -> R<(u32, String, String, String)> {
        let r = self.consulta("estado de la SIM", &CONEXION_BASICA, cid::SUSCRIPTOR)?;
        let i = Info(&r);
        let numero = if i.u32(24)? > 0 { i.texto(28)? } else { String::new() };
        Ok((i.u32(0)?, i.texto(4)?, i.texto(12)?, numero))
    }

    fn leer_radio(info: &[u8]) -> R<(bool, bool)> {
        let i = Info(info);
        Ok((i.u32(0)? == 1, i.u32(4)? == 1))
    }

    fn tecnologia(clases: u32) -> Tecnologia {
        let mejor = [
            (1 << 7, Tecnologia::Nr),
            (1 << 6, Tecnologia::NrNoAutonomo),
            (1 << 5, Tecnologia::Lte),
            (1 << 4 | 1 << 3, Tecnologia::Hspa),
            (1 << 2, Tecnologia::Umts),
            (1 << 1, Tecnologia::Edge),
            (1, Tecnologia::Gprs),
            (0x7f << 16, Tecnologia::Cdma),
        ];
        mejor.iter().find(|(b, _)| clases & b != 0).map_or(Tecnologia::Ninguna, |(_, t)| *t)
    }

    fn leer_registro(info: &[u8]) -> R<InfoRegistro> {
        let i = Info(info);
        let estado = match i.u32(4)? {
            1 => Registro::SinRegistro,
            2 => Registro::Buscando,
            3 => Registro::Local,
            4 | 5 => Registro::Itinerancia,
            6 => Registro::Denegado,
            _ => Registro::Desconocido,
        };
        Ok(InfoRegistro {
            estado,
            operador: i.texto(20)?,
            nombre: i.texto(28)?,
            tecnologia: Self::tecnologia(i.u32(12)?),
            causa: i.u32(0)?,
        })
    }

    /// RSSI codificado de 0 a 31 (99 = no se sabe).
    fn rssi(v: u32) -> Option<i32> {
        (v <= 31).then(|| -113 + 2 * v as i32)
    }

    fn leer_senal(&self, info: &[u8]) -> R<Senal> {
        let i = Info(info);
        let mut s = Senal { rssi_dbm: Self::rssi(i.u32(0)?), ..Senal::default() };
        // MBIMEx 2.0: una lista de RSRP y SNR por tecnología.
        if self.version_ex >= 0x200
            && let Ok(lista) = i.variable(20)
            && let Some(n) = u32_le(lista, 0)
        {
            for k in 0..(n.min(8) as usize) {
                let base = 4 + 20 * k;
                if let Some(p) = u32_le(lista, base).filter(|p| *p <= 126) {
                    s.rsrp_dbm = Some(p as i32 - 157);
                }
                if let Some(q) = u32_le(lista, base + 4).filter(|q| *q <= 127) {
                    s.snr_db_x10 = Some(q as i32 * 5 - 235);
                }
            }
        }
        Ok(s)
    }

    fn pin_estado(&mut self) -> R<(u32, bool, u32)> {
        let r = self.consulta("estado del PIN", &CONEXION_BASICA, cid::PIN)?;
        let i = Info(&r);
        Ok((i.u32(0)?, i.u32(4)? == 1, i.u32(8)?))
    }

    /// Adjunta el servicio de paquetes.
    fn adjuntar(&mut self) -> R<()> {
        let info = Armador::new().u32(0).terminar();
        let (estado, r) = self.pedir("adjuntar el servicio de paquetes", &CONEXION_BASICA, cid::PAQUETES, true, &info, PLAZO_LARGO_MS)?;
        if estado != 0 {
            let causa = u32_le(&r, 0).unwrap_or(0);
            return Err(error_estado("adjuntar el servicio de paquetes", estado).en(&format!("causa de la red {}", causa)));
        }
        Ok(())
    }

    fn leer_config_ip(info: &[u8]) -> R<ConfigIp> {
        let i = Info(info);
        let (hay4, hay6) = (i.u32(4)?, i.u32(8)?);
        let mut c = ConfigIp::default();
        if hay4 & 1 != 0 && i.u32(12)? > 0 {
            let e = i.desde(16)?;
            let prefijo = u32_le(e, 0).unwrap_or(32).min(32) as u8;
            if let Some(d) = trozo(e, 4, 4).and_then(|d| <[u8; 4]>::try_from(d).ok()) {
                let mut v4 = ConfigIp4 { direccion: d, prefijo, ..ConfigIp4::default() };
                if hay4 & 2 != 0 {
                    v4.puerta = i.desde(28)?.get(..4).and_then(|d| d.try_into().ok()).unwrap_or_default();
                }
                if hay4 & 4 != 0 {
                    let n = i.u32(36)?.min(4) as usize;
                    v4.dns = i.desde(40)?.chunks_exact(4).take(n).filter_map(|d| d.try_into().ok()).collect();
                }
                c.v4 = Some(v4);
            }
        }
        if hay6 & 1 != 0 && i.u32(20)? > 0 {
            let e = i.desde(24)?;
            let prefijo = u32_le(e, 0).unwrap_or(64).min(128) as u8;
            if let Some(d) = trozo(e, 4, 16).and_then(|d| <[u8; 16]>::try_from(d).ok()) {
                let mut v6 = ConfigIp6 { direccion: d, prefijo, ..ConfigIp6::default() };
                if hay6 & 2 != 0 {
                    v6.puerta = i.desde(32)?.get(..16).and_then(|d| d.try_into().ok()).unwrap_or_default();
                }
                if hay6 & 4 != 0 {
                    let n = i.u32(44)?.min(4) as usize;
                    v6.dns = i.desde(48)?.chunks_exact(16).take(n).filter_map(|d| d.try_into().ok()).collect();
                }
                c.v6 = Some(v6);
            }
        }
        let mtu = if hay4 & 8 != 0 { i.u32(52)? } else if hay6 & 8 != 0 { i.u32(56)? } else { 0 };
        c.mtu = u16::try_from(mtu).ok().filter(|m| *m >= 576);
        Ok(c)
    }

    fn orden_conectar(&mut self, sesion: u8, activar: bool, apn: &Apn) -> R<Vec<u8>> {
        let auth = match apn.autenticacion {
            Autenticacion::Ninguna => 0,
            Autenticacion::Pap => 1,
            Autenticacion::Chap => 2,
        };
        let ip = match apn.tipo {
            TipoIp::V4 => 1,
            TipoIp::V6 => 2,
            TipoIp::V4V6 => 3,
        };
        let info = Armador::new()
            .u32(u32::from(sesion))
            .u32(u32::from(activar))
            .texto(&apn.nombre)
            .texto(&apn.usuario)
            .texto(&apn.clave)
            .u32(0)
            .u32(auth)
            .u32(ip)
            .fijo(&CONTEXTO_INTERNET)
            .terminar();
        let que = if activar { "activar el contexto de datos" } else { "desactivar el contexto de datos" };
        let (estado, r) = self.pedir(que, &CONEXION_BASICA, cid::CONECTAR, true, &info, PLAZO_LARGO_MS)?;
        if estado != 0 {
            let causa = u32_le(&r, 32).unwrap_or(0);
            return Err(error_estado(que, estado).en(&format!("causa de la red {}", causa)));
        }
        Ok(r)
    }

    /// Manda un mensaje QMI dentro de MBIM y devuelve la respuesta QMUX.
    pub fn qmi(&mut self, qmux: &[u8]) -> R<Vec<u8>> {
        self.orden("QMI dentro de MBIM", &QMI, 1, true, qmux, PLAZO_LARGO_MS)
    }

    /// Toma lo que ya esté en el canal, sin esperar.
    pub fn sondear(&mut self) {
        for _ in 0..32 {
            match self.canal.recibir(0) {
                Ok(Some(m)) => {
                    let _ = self.tomar(&m);
                }
                _ => break,
            }
        }
    }

    /// Las indicaciones QMI que hayan llegado.
    pub fn indicaciones_qmi(&mut self) -> Vec<Vec<u8>> {
        let mut r = Vec::new();
        let mut i = 0;
        while i < self.avisos.len() {
            if self.avisos[i].servicio == QMI
                && let Some(a) = self.avisos.remove(i)
            {
                r.push(a.info);
            } else {
                i += 1;
            }
        }
        r
    }

    /// Reinicia el módem (extensión de Microsoft).
    pub fn reiniciar(&mut self) -> R<()> {
        self.orden("reiniciar el módem", &MS_EXTENSIONES, cid::REINICIAR, true, &[], PLAZO_MS)?;
        self.abierta = false;
        Ok(())
    }
}

impl<C: Canal> Protocolo for Mbim<C> {
    fn nombre(&self) -> &'static str {
        if self.version_ex >= 0x200 { "MBIM 1.0 (MBIMEx 2.0)" } else { "MBIM 1.0" }
    }

    fn iniciar(&mut self) -> R<()> {
        let t = self.siguiente();
        let maximo = (self.maximo as u32).to_le_bytes();
        self.mensaje(tipo_mensaje::ABRIR, t, &maximo)?;
        match self.esperar("abrir la sesión MBIM", PLAZO_LARGO_MS / 3, |r| matches!(r, Recibido::Abierto(_)))? {
            Recibido::Abierto(0) => {}
            Recibido::Abierto(e) => return Err(error_estado("abrir la sesión MBIM", e)),
            _ => return Err(ErrorModem::formato("respuesta MBIM inesperada")),
        }
        self.abierta = true;
        // Sin versión acordada o sin avisos se sigue: se consulta a pedido.
        let _ = self.acordar_version();
        self.suscribir(true)
    }

    fn cerrar(&mut self) {
        if self.abierta {
            let t = self.siguiente();
            if self.mensaje(tipo_mensaje::CERRAR, t, &[]).is_ok() {
                let _ = self.esperar("cerrar la sesión MBIM", 2000, |r| matches!(r, Recibido::Cerrado));
            }
            self.abierta = false;
        }
    }

    fn identidad(&mut self) -> R<Identidad> {
        let r = self.consulta("capacidades del módem", &CONEXION_BASICA, cid::CAPACIDADES)?;
        let i = Info(&r);
        let mut id = Identidad { imei: i.texto(40)?, revision: i.texto(48)?, modelo: i.texto(56)?, ..Identidad::default() };
        // Sin SIM esta consulta falla: no es motivo para no identificar al módem.
        if let Ok((_, imsi, iccid, numero)) = self.suscriptor() {
            id.imsi = imsi;
            id.iccid = iccid;
            id.numero = numero;
        }
        Ok(id)
    }

    fn sim(&mut self) -> R<EstadoSim> {
        let (listo, ..) = self.suscriptor()?;
        Ok(match listo {
            1 => EstadoSim::Lista,
            2 => EstadoSim::Ausente,
            3 => EstadoSim::Mala,
            7 => EstadoSim::SinPerfil,
            _ => match self.pin_estado() {
                Ok((2, true, n)) => EstadoSim::PinRequerido(u8::try_from(n).ok()),
                Ok((11, true, n)) => EstadoSim::PukRequerido(u8::try_from(n).ok()),
                Ok((t, true, _)) if t > 2 => EstadoSim::Bloqueada(format!("bloqueo de tipo {}", t)),
                _ => EstadoSim::Desconocido,
            },
        })
    }

    fn pin(&mut self, op: &OpPin) -> R<()> {
        // (tipo, operación, PIN, nuevo)
        let (tipo, que, pin, nuevo): (u32, u32, &str, &str) = match op {
            OpPin::Ingresar(p) => (2, 0, p, ""),
            OpPin::Desbloquear { puk, nuevo } => (11, 0, puk, nuevo),
            OpPin::Cambiar { viejo, nuevo } => (2, 3, viejo, nuevo),
            OpPin::Exigir { pin, exigir } => (2, if *exigir { 1 } else { 2 }, pin, ""),
        };
        let info = Armador::new().u32(tipo).u32(que).texto(pin).texto(nuevo).terminar();
        let (estado, r) = self.pedir("PIN", &CONEXION_BASICA, cid::PIN, true, &info, 30_000)?;
        if estado != 0 {
            let quedan = u32_le(&r, 8).map(|n| format!("quedan {} intentos", n)).unwrap_or_default();
            return Err(ErrorModem::nuevo(Clase::Pin, format!("el PIN no se aceptó: {} ({:#x}); {}", texto_estado(estado), estado, quedan)));
        }
        Ok(())
    }

    fn radio(&mut self, encender: Option<bool>) -> R<(bool, bool)> {
        let r = match encender {
            Some(e) => {
                let info = Armador::new().u32(u32::from(e)).terminar();
                self.orden("cambiar la radio", &CONEXION_BASICA, cid::RADIO, true, &info, 30_000)?
            }
            None => self.consulta("estado de la radio", &CONEXION_BASICA, cid::RADIO)?,
        };
        Self::leer_radio(&r)
    }

    fn registro(&mut self) -> R<InfoRegistro> {
        let r = self.consulta("registro en la red", &CONEXION_BASICA, cid::REGISTRO)?;
        Self::leer_registro(&r)
    }

    fn registrar(&mut self, operador: Option<&str>) -> R<()> {
        let info = Armador::new()
            .texto(operador.unwrap_or(""))
            .u32(u32::from(operador.is_some()))
            // Todas las clases de datos.
            .u32(if operador.is_some() { 0x003f_00ff } else { 0 })
            .terminar();
        self.orden("registrarse", &CONEXION_BASICA, cid::REGISTRO, true, &info, PLAZO_LARGO_MS)?;
        Ok(())
    }

    fn buscar_redes(&mut self) -> R<Vec<RedVisible>> {
        let info = Armador::new().u32(0).terminar();
        let r = self.orden("buscar redes", &CONEXION_BASICA, cid::REDES_VISIBLES, false, &info, PLAZO_LARGO_MS)?;
        let i = Info(&r);
        let n = i.u32(0)?.min(64) as usize;
        let mut redes = Vec::new();
        for k in 0..n {
            let p = Info(i.variable(4 + 8 * k)?);
            let estado = p.u32(8)?;
            redes.push(RedVisible {
                operador: p.texto(0)?,
                nombre: p.texto(12)?,
                actual: estado & 16 != 0,
                prohibida: estado & 2 != 0,
                tecnologia: if p.u32(20)? & 1 != 0 { Tecnologia::Gsm } else { Tecnologia::Cdma },
            });
        }
        Ok(redes)
    }

    fn senal(&mut self) -> R<Senal> {
        let r = self.consulta("señal", &CONEXION_BASICA, cid::SENAL)?;
        self.leer_senal(&r)
    }

    fn conectar(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp> {
        self.adjuntar()?;
        let r = self.orden_conectar(sesion, true, apn)?;
        let activacion = u32_le(&r, 4).unwrap_or(0);
        // 1 activado, 2 activando.
        if activacion != 1 && activacion != 2 {
            return Err(ErrorModem::rechazado(format!("el contexto quedó en el estado {}, causa {}", activacion, u32_le(&r, 32).unwrap_or(0))));
        }
        if !self.activas.contains(&sesion) {
            self.activas.push(sesion);
        }
        self.configuracion(sesion)
    }

    fn desconectar(&mut self, sesion: u8) -> R<()> {
        self.activas.retain(|s| *s != sesion);
        self.orden_conectar(sesion, false, &Apn::default()).map(|_| ())
    }

    fn configuracion(&mut self, sesion: u8) -> R<ConfigIp> {
        let mut info = alloc::vec![0u8; 60];
        fijar32(&mut info, 0, u32::from(sesion));
        let r = self.orden("configuración IP", &CONEXION_BASICA, cid::CONFIG_IP, false, &info, PLAZO_MS)?;
        Self::leer_config_ip(&r)
    }

    fn trafico(&mut self, _sesion: u8) -> R<Trafico> {
        // MBIM cuenta por aparato, no por sesión.
        let r = self.consulta("datos usados", &CONEXION_BASICA, cid::ESTADISTICAS)?;
        let i = Info(&r);
        Ok(Trafico { rx_bytes: i.u64(8)?, rx_paquetes: i.u64(16)?, tx_bytes: i.u64(24)?, tx_paquetes: i.u64(32)? })
    }

    fn sms_listar(&mut self) -> R<Vec<SmsGuardado>> {
        let cfg = self.consulta("almacén de SMS", &SMS, cid::SMS_CONFIGURACION)?;
        if u32_le(&cfg, 0).unwrap_or(0) == 0 {
            return Err(ErrorModem::rechazado("el módem todavía no tiene listo su almacén de SMS"));
        }
        // Formato PDU, todos.
        let info = Armador::new().u32(0).u32(0).u32(0).terminar();
        let r = self.orden("leer los SMS", &SMS, cid::SMS_LEER, false, &info, 30_000)?;
        let i = Info(&r);
        let n = i.u32(4)?.min(512) as usize;
        let mut lista = Vec::new();
        for k in 0..n {
            let registro = Info(i.variable(8 + 8 * k)?);
            lista.push(SmsGuardado { indice: registro.u32(0)?, leido: registro.u32(4)? != 0, pdu: registro.variable(8)?.to_vec() });
        }
        Ok(lista)
    }

    fn sms_enviar(&mut self, pdu: &[u8]) -> R<()> {
        // Formato PDU y el registro (desplazamiento desde su comienzo, largo, datos).
        let mut info = Armador::new().u32(0).u32(8).u32(pdu.len() as u32).fijo(pdu).terminar();
        while info.len() % 4 != 0 {
            info.push(0);
        }
        self.orden("enviar el SMS", &SMS, cid::SMS_ENVIAR, true, &info, PLAZO_LARGO_MS)?;
        Ok(())
    }

    fn sms_borrar(&mut self, indice: u32) -> R<()> {
        // Por índice.
        let info = Armador::new().u32(1).u32(indice).terminar();
        self.orden("borrar el SMS", &SMS, cid::SMS_BORRAR, true, &info, 30_000)?;
        Ok(())
    }

    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8> {
        // P2 0x0C: sin datos de respuesta; grupo de canales 1.
        let info = Armador::new().variable_uicc(aid.to_vec()).u32(0x0c).u32(1).terminar();
        let r = self.orden("abrir un canal a la tarjeta", &MS_UICC, cid::ABRIR_CANAL, true, &info, 30_000)?;
        let i = Info(&r);
        let estado = i.u32(0)?;
        let (sw1, sw2) = (estado as u8, (estado >> 8) as u8);
        if sw1 != 0x90 && sw1 != 0x61 {
            return Err(ErrorModem::rechazado(format!("la tarjeta no abrió el canal: SW {:02X}{:02X}", sw1, sw2)));
        }
        Ok(i.u32(4)? as u8)
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>> {
        // Sin mensajería segura; la clase viene en la orden (extendida).
        let info = Armador::new().u32(u32::from(canal)).u32(0).u32(1).variable_uicc(apdu.to_vec()).terminar();
        let r = self.orden("APDU", &MS_UICC, cid::APDU, true, &info, 30_000)?;
        let i = Info(&r);
        let estado = i.u32(0)?;
        let mut datos = i.variable_uicc(4)?.to_vec();
        datos.push(estado as u8);
        datos.push((estado >> 8) as u8);
        Ok(datos)
    }

    fn canal_cerrar(&mut self, canal: u8) -> R<()> {
        let info = Armador::new().u32(u32::from(canal)).u32(1).terminar();
        self.orden("cerrar el canal de la tarjeta", &MS_UICC, cid::CERRAR_CANAL, true, &info, PLAZO_MS)?;
        Ok(())
    }

    fn desbloquear(&mut self, metodo: &Metodo) -> R<()> {
        match metodo {
            Metodo::Quectel => {
                let info = Armador::new().u32(1).terminar();
                self.orden("desbloqueo de radio (Quectel)", &QUECTEL, 1, true, &info, 30_000)?;
                Ok(())
            }
            Metodo::Intel { hash } => {
                // Pedir el reto (un `set` sin respuesta) y contestarlo.
                let pedir = Armador::new().u32(0).u32(0).terminar();
                let r = self.orden("reto FCC", &INTEL_AUTENTICACION, 1, true, &pedir, PLAZO_MS)?;
                let i = Info(&r);
                if i.u32(0)? == 0 {
                    return Ok(());
                }
                let respuesta = crate::fcc::respuesta_intel(i.u32(4)?, *hash);
                let info = Armador::new().u32(1).u32(respuesta).terminar();
                let r = self.orden("respuesta FCC", &INTEL_AUTENTICACION, 1, true, &info, PLAZO_MS)?;
                // Si sigue pidiendo reto, no la aceptó.
                if Info(&r).u32(0)? != 0 {
                    return Err(ErrorModem::rechazado("el módem no aceptó la respuesta FCC"));
                }
                Ok(())
            }
            Metodo::Dms | Metodo::Foxconn => crate::qmi::desbloquear_por_mbim(self, metodo),
            Metodo::XmmRpc { .. } => Err(ErrorModem::no_soportado("el desbloqueo de XMMRPC desde MBIM")),
            Metodo::At(..) => Err(ErrorModem::no_soportado("el desbloqueo por órdenes AT desde el canal MBIM")),
        }
    }

    fn eventos(&mut self) -> Vec<Evento> {
        self.sondear();
        let mut r = Vec::new();
        while let Some(a) = self.avisos.pop_front() {
            if a.servicio == CONEXION_BASICA {
                match a.cid {
                    cid::SUSCRIPTOR => r.push(Evento::Sim),
                    cid::RADIO => r.push(Evento::Radio),
                    cid::REGISTRO | cid::PAQUETES => r.push(Evento::Registro),
                    cid::SENAL => {
                        if let Ok(s) = self.leer_senal(&a.info) {
                            r.push(Evento::Senal(s));
                        }
                    }
                    cid::CONECTAR => {
                        // 3 desactivado.
                        if u32_le(&a.info, 4) == Some(3)
                            && let Some(s) = u32_le(&a.info, 0).and_then(|s| u8::try_from(s).ok())
                            && self.activas.contains(&s)
                        {
                            self.activas.retain(|x| *x != s);
                            r.push(Evento::Desconectado(s));
                        }
                    }
                    cid::CONFIG_IP => {
                        if let Some(s) = u32_le(&a.info, 0).and_then(|s| u8::try_from(s).ok()) {
                            r.push(Evento::Configuracion(s));
                        }
                    }
                    _ => {}
                }
            } else if a.servicio == SMS {
                r.push(Evento::SmsNuevo);
            }
        }
        r
    }

    fn suspender(&mut self, despertar: bool) -> R<()> {
        self.despertar_sms = despertar;
        self.suscribir(false)
    }

    fn reanudar(&mut self) -> R<()> {
        // El módem puede haber perdido la sesión.
        if self.suscribir(true).is_ok() {
            return Ok(());
        }
        self.armando = None;
        self.iniciar()
    }
}
