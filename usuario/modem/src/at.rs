//! Órdenes AT (3GPP TS 27.007 y 27.005) sobre un puerto serie, con las
//! variantes de ICCID de cada fabricante y la marcación para PPP.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::bytes::{a_hex, de_hex};
use crate::fcc::{Metodo, RetoAt};
use crate::protocolo::{Canal, Protocolo};
use crate::tipos::*;

const PLAZO_MS: u32 = 5_000;
const PLAZO_LARGO_MS: u32 = 180_000;
/// Lo que se espera el `OK` que sigue a un rechazo suelto.
const PLAZO_RECHAZO_MS: u32 = 1_000;
/// Lo más que se acumula de un módem que no termina de contestar.
const TOPE: usize = 64 * 1024;

/// Junta los bytes del puerto en líneas.
#[derive(Default)]
struct Lineas {
    bytes: Vec<u8>,
}

impl Lineas {
    fn meter(&mut self, d: &[u8]) {
        if self.bytes.len() + d.len() > TOPE {
            self.bytes.clear();
        }
        self.bytes.extend_from_slice(d);
    }

    fn sacar(&mut self) -> Option<String> {
        loop {
            // El aviso para escribir un mensaje no lleva fin de línea.
            if self.bytes.starts_with(b"> ") {
                self.bytes.drain(..2);
                return Some(String::from(">"));
            }
            let fin = self.bytes.iter().position(|b| *b == b'\n' || *b == b'\r')?;
            let linea: Vec<u8> = self.bytes.drain(..=fin).collect();
            let t = String::from_utf8_lossy(&linea[..fin]).trim().to_string();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
}

enum Fin {
    Bien,
    Conectado,
    Escriba,
    Mal(String),
}

fn fin_de(l: &str) -> Option<Fin> {
    Some(match l {
        "OK" => Fin::Bien,
        ">" => Fin::Escriba,
        "ERROR" | "NO CARRIER" | "NO DIALTONE" | "BUSY" | "NO ANSWER" => Fin::Mal(l.to_string()),
        _ if l.starts_with("CONNECT") => Fin::Conectado,
        _ if l.starts_with("+CME ERROR:") || l.starts_with("+CMS ERROR:") => Fin::Mal(l.to_string()),
        _ => return None,
    })
}

/// Un rechazo con el prefijo escrito de otra forma (`+CME Error:`). El módem manda
/// después su `OK`, así que no es el final de la respuesta.
fn rechazo_suelto(l: &str) -> bool {
    l.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("+CME ERROR:") || p.eq_ignore_ascii_case("+CMS ERROR:"))
}

fn error_at(orden: &str, l: &str) -> ErrorModem {
    let clase = match l.rsplit(':').next().map(str::trim) {
        // 11 falta el PIN, 12 el PUK, 16 clave incorrecta.
        Some("11" | "12" | "16") if l.starts_with("+CME") => Clase::Pin,
        Some("4") if l.starts_with("+CME") => Clase::NoSoportado,
        _ => Clase::Rechazado,
    };
    ErrorModem::nuevo(clase, format!("{}: el módem contestó {}", orden, l))
}

/// Los campos de una respuesta, separados por comas fuera de comillas y sin
/// las comillas.
fn campos(t: &str) -> Vec<&str> {
    let mut r = Vec::new();
    let (mut desde, mut dentro) = (0, false);
    for (i, c) in t.char_indices() {
        match c {
            '"' => dentro = !dentro,
            ',' if !dentro => {
                r.push(t[desde..i].trim().trim_matches('"'));
                desde = i + 1;
            }
            _ => {}
        }
    }
    r.push(t[desde..].trim().trim_matches('"'));
    r
}

fn tras<'a>(lineas: &'a [String], prefijo: &str) -> Option<&'a str> {
    lineas.iter().find_map(|l| l.strip_prefix(prefijo)).map(str::trim)
}

fn numero(c: &[&str], n: usize) -> Option<u32> {
    c.get(n)?.trim().parse().ok()
}

/// Un texto que va entre comillas en una orden: sin comillas ni controles.
fn citado(t: &str) -> R<&str> {
    if t.chars().any(|c| c == '"' || c.is_control()) {
        return Err(ErrorModem::nuevo(Clase::Argumento, "el texto no puede llevar comillas ni caracteres de control"));
    }
    Ok(t)
}

/// El «AcT» de TS 27.007.
fn tecnologia(n: u32) -> Tecnologia {
    match n {
        0 | 1 => Tecnologia::Gsm,
        3 | 8 => Tecnologia::Edge,
        2 => Tecnologia::Umts,
        4..=6 => Tecnologia::Hspa,
        7 | 9 | 10 => Tecnologia::Lte,
        11 | 12 => Tecnologia::Nr,
        13 => Tecnologia::NrNoAutonomo,
        _ => Tecnologia::Ninguna,
    }
}

/// Una dirección de `+CGCONTRDP`: 4 números (IPv4) o 16 (IPv6) con puntos, a
/// veces seguidos de otros tantos de máscara.
fn direccion(t: &str) -> Option<(Vec<u8>, Option<u8>)> {
    let v: Option<Vec<u8>> = t.split('.').map(|x| x.parse().ok()).collect();
    let v = v?;
    let n = match v.len() {
        4 | 8 => 4,
        16 | 32 => 16,
        _ => return None,
    };
    let prefijo = (v.len() == 2 * n).then(|| v[n..].iter().map(|b| b.leading_ones()).sum::<u32>() as u8);
    Some((v[..n].to_vec(), prefijo))
}

/// Marca el contexto `cid` en un puerto de datos. Al volver, el puerto habla PPP.
pub fn marcar<C: Canal>(canal: &mut C, cid: u8, apn: &Apn) -> R<()> {
    let tipo = tipo_pdp(apn.tipo);
    let ordenes = [
        String::from("ATE0"),
        format!("AT+CGDCONT={},\"{}\",\"{}\"", cid, tipo, citado(&apn.nombre)?),
        format!("ATD*99***{}#", cid),
    ];
    let mut lineas = Lineas::default();
    for (i, orden) in ordenes.iter().enumerate() {
        canal.enviar(format!("{}\r", orden).as_bytes())?;
        let mut queda = 30_000u32;
        loop {
            match lineas.sacar().as_deref().and_then(fin_de) {
                Some(Fin::Bien) if i < 2 => break,
                Some(Fin::Conectado) if i == 2 => return Ok(()),
                Some(Fin::Mal(l)) => return Err(error_at(orden, &l)),
                _ => {}
            }
            if !lineas.bytes.iter().any(|b| *b == b'\r' || *b == b'\n') {
                match canal.recibir(200)? {
                    Some(d) => lineas.meter(&d),
                    None => {
                        queda = queda.saturating_sub(200);
                        if queda == 0 {
                            return Err(ErrorModem::plazo(orden));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn tipo_pdp(t: TipoIp) -> &'static str {
    match t {
        TipoIp::V4 => "IP",
        TipoIp::V6 => "IPV6",
        TipoIp::V4V6 => "IPV4V6",
    }
}

pub struct At<C> {
    canal: C,
    lineas: Lineas,
    avisos: VecDeque<String>,
}

impl<C: Canal> At<C> {
    pub fn nuevo(canal: C) -> At<C> {
        At { canal, lineas: Lineas::default(), avisos: VecDeque::new() }
    }

    fn guardar_aviso(&mut self, l: String) {
        if self.avisos.len() >= 64 {
            self.avisos.pop_front();
        }
        self.avisos.push_back(l);
    }

    /// Lee hasta el final de la respuesta. Devuelve las líneas anteriores.
    fn esperar(&mut self, orden: &str, plazo: u32) -> R<(Vec<String>, Fin)> {
        let mut r = Vec::new();
        let mut rechazo = None;
        let mut queda = plazo;
        loop {
            while let Some(l) = self.lineas.sacar() {
                // El eco de la orden, si no se pudo apagar.
                if l == orden {
                    continue;
                }
                if let Some(f) = fin_de(&l) {
                    return Ok((r, rechazo.map_or(f, Fin::Mal)));
                }
                if rechazo_suelto(&l) {
                    rechazo = Some(l);
                    queda = queda.min(PLAZO_RECHAZO_MS);
                    continue;
                }
                if l.starts_with("+CMTI:") || l == "RING" {
                    self.guardar_aviso(l);
                } else if r.len() < 1024 {
                    r.push(l);
                }
            }
            match self.canal.recibir(200)? {
                Some(d) => self.lineas.meter(&d),
                None => {
                    queda = queda.saturating_sub(200);
                    if queda == 0 {
                        return match rechazo {
                            Some(l) => Ok((r, Fin::Mal(l))),
                            None => Err(ErrorModem::plazo(orden)),
                        };
                    }
                }
            }
        }
    }

    /// Una orden que termina en OK; devuelve lo que contestó antes.
    pub fn orden(&mut self, orden: &str, plazo: u32) -> R<Vec<String>> {
        // Lo que hubiera llegado solo no es respuesta de esta orden.
        self.sondear();
        self.canal.enviar(format!("{}\r", orden).as_bytes())?;
        match self.esperar(orden, plazo)? {
            (r, Fin::Bien) => Ok(r),
            (_, Fin::Mal(l)) => Err(error_at(orden, &l)),
            _ => Err(ErrorModem::formato(format!("{}: el módem esperaba datos", orden))),
        }
    }

    fn sondear(&mut self) {
        for _ in 0..32 {
            match self.canal.recibir(0) {
                Ok(Some(d)) => self.lineas.meter(&d),
                _ => break,
            }
        }
        while let Some(l) = self.lineas.sacar() {
            if l.starts_with('+') || l == "RING" {
                self.guardar_aviso(l);
            }
        }
    }

    /// La primera línea útil de una orden de identidad.
    fn dato(&mut self, orden: &str) -> String {
        let prefijo = format!("{}:", &orden[2..]);
        self.orden(orden, PLAZO_MS)
            .ok()
            .and_then(|r| r.into_iter().next())
            .map(|l| String::from(l.strip_prefix(prefijo.as_str()).unwrap_or(&l).trim().trim_matches('"')))
            .unwrap_or_default()
    }

    fn iccid(&mut self) -> String {
        // Cada fabricante usa su nombre.
        for (orden, prefijo) in [("AT+CCID", "+CCID:"), ("AT+ICCID", "+ICCID:"), ("AT+QCCID", "+QCCID:"), ("AT^ICCID?", "^ICCID:")] {
            if let Ok(r) = self.orden(orden, PLAZO_MS)
                && let Some(t) = tras(&r, prefijo).or_else(|| r.first().map(String::as_str))
            {
                let d: String = t.trim_matches('"').chars().take_while(char::is_ascii_alphanumeric).collect();
                if d.len() >= 18 {
                    return d.trim_end_matches(['F', 'f']).to_string();
                }
            }
        }
        String::new()
    }

    /// El desbloqueo FCC con reto. `hash` sale de la cadena de modelo.
    fn reto_fcc(&mut self, tipo: RetoAt, hash: [u8; 4]) -> R<()> {
        let r = self.orden("at+gtfcclockgen", PLAZO_MS)?;
        let reto = r
            .iter()
            .find_map(|l| l.split_once("0x").map(|(_, h)| h))
            .and_then(|h| {
                let h: String = h.chars().take_while(char::is_ascii_hexdigit).collect();
                u32::from_str_radix(&h, 16).ok()
            })
            .ok_or_else(|| ErrorModem::formato(format!("el módem no dio el reto FCC: {}", r.join(" / "))))?;
        let ver = format!("at+gtfcclockver={}", crate::fcc::respuesta_at(tipo, reto, hash));
        match tipo {
            RetoAt::Rw101 => {
                // La respuesta a la orden no se mira: decide el estado.
                let _ = self.orden(&ver, PLAZO_MS);
                let r = self.orden("AT+GTFCCEFFSTATUS?", PLAZO_MS)?;
                let v = r.first().map(|l| l.rsplit([':', '=']).next().unwrap_or("").trim()).unwrap_or("");
                if matches!(v, "" | "0" | "00" | "0x0") {
                    return Err(ErrorModem::rechazado(format!("sigue bloqueado: {}", r.join(" / "))));
                }
            }
            RetoAt::Fm350 => {
                let r = self.orden(&ver, PLAZO_MS)?;
                if tras(&r, "+GTFCCLOCKVER:") != Some("1") {
                    return Err(ErrorModem::rechazado(format!("respuesta FCC no aceptada: {}", r.join(" / "))));
                }
            }
            RetoAt::Xmm7560 => {
                let r = self.orden(&ver, PLAZO_MS)?;
                if !r.iter().any(|l| l.ends_with('1')) {
                    return Err(ErrorModem::rechazado(format!("respuesta FCC no aceptada: {}", r.join(" / "))));
                }
                self.orden("at+gtfcclockmodeunlock", PLAZO_MS)?;
            }
        }
        Ok(())
    }

    fn contexto_activo(&mut self, cid: u32) -> R<ConfigIp> {
        let orden = format!("AT+CGCONTRDP={}", cid);
        let r = self.orden(&orden, PLAZO_MS)?;
        let mut config = ConfigIp::default();
        for l in r.iter().filter_map(|l| l.strip_prefix("+CGCONTRDP:")) {
            let c = campos(l);
            let Some((d, mascara)) = c.get(3).and_then(|t| direccion(t)) else { continue };
            // El formato anterior a la versión 9.4 trae la máscara aparte.
            let (mascara, corre) = match (mascara, d.len(), c.get(4).and_then(|t| direccion(t))) {
                (None, 4, Some((m, _))) if m.first() == Some(&255) => (Some(m.iter().map(|b| b.leading_ones()).sum::<u32>() as u8), 1),
                (m, ..) => (m, 0),
            };
            let puerta = c.get(4 + corre).and_then(|t| direccion(t)).map(|x| x.0);
            let dns: Vec<Vec<u8>> = [5 + corre, 6 + corre].iter().filter_map(|i| c.get(*i).and_then(|t| direccion(t)).map(|x| x.0)).collect();
            if let Ok(d4) = <[u8; 4]>::try_from(d.as_slice()) {
                config.v4 = Some(ConfigIp4 {
                    direccion: d4,
                    prefijo: mascara.unwrap_or(32),
                    puerta: puerta.and_then(|p| p.try_into().ok()).unwrap_or_default(),
                    dns: dns.iter().filter_map(|d| <[u8; 4]>::try_from(d.as_slice()).ok()).filter(|d| *d != [0; 4]).collect(),
                });
            } else if let Ok(d6) = <[u8; 16]>::try_from(d.as_slice()) {
                config.v6 = Some(ConfigIp6 {
                    direccion: d6,
                    prefijo: mascara.unwrap_or(64),
                    puerta: puerta.and_then(|p| p.try_into().ok()).unwrap_or_default(),
                    dns: dns.iter().filter_map(|d| <[u8; 16]>::try_from(d.as_slice()).ok()).collect(),
                });
            }
        }
        if config.v4.is_none() && config.v6.is_none() {
            return Err(ErrorModem::formato(format!("{}: sin direcciones: {}", orden, r.join(" / "))));
        }
        Ok(config)
    }
}

impl<C: Canal> Protocolo for At<C> {
    fn nombre(&self) -> &'static str {
        "AT"
    }

    fn iniciar(&mut self) -> R<()> {
        // El primer intento puede perderse mientras el puerto despierta.
        let _ = self.orden("AT", 1000);
        self.orden("ATE0", PLAZO_MS)?;
        // Errores con número, PDU y avisos de SMS y de registro.
        for orden in ["AT+CMEE=1", "AT+CMGF=0", "AT+CNMI=2,1", "AT+CEREG=2", "AT+CGREG=2", "AT+CREG=2", "AT+C5GREG=2"] {
            let _ = self.orden(orden, PLAZO_MS);
        }
        Ok(())
    }

    fn cerrar(&mut self) {}

    fn identidad(&mut self) -> R<Identidad> {
        Ok(Identidad {
            fabricante: self.dato("AT+CGMI"),
            modelo: self.dato("AT+CGMM"),
            revision: self.dato("AT+CGMR"),
            imei: self.dato("AT+CGSN"),
            imsi: self.dato("AT+CIMI"),
            iccid: self.iccid(),
            numero: self
                .orden("AT+CNUM", PLAZO_MS)
                .ok()
                .and_then(|r| tras(&r, "+CNUM:").and_then(|t| campos(t).get(1).map(|s| s.to_string())))
                .unwrap_or_default(),
        })
    }

    fn sim(&mut self) -> R<EstadoSim> {
        match self.orden("AT+CPIN?", PLAZO_MS) {
            Ok(r) => Ok(match tras(&r, "+CPIN:") {
                Some("READY") => EstadoSim::Lista,
                Some("SIM PIN") => EstadoSim::PinRequerido(None),
                Some("SIM PUK") => EstadoSim::PukRequerido(None),
                Some(otro) => EstadoSim::Bloqueada(otro.to_string()),
                None => EstadoSim::Desconocido,
            }),
            // 10: sin tarjeta; 13 a 15: tarjeta mala u ocupada.
            Err(e) if e.texto.ends_with("+CME ERROR: 10") => Ok(EstadoSim::Ausente),
            Err(e) if e.texto.ends_with("+CME ERROR: 13") || e.texto.ends_with("+CME ERROR: 15") => Ok(EstadoSim::Mala),
            Err(e) => Err(e),
        }
    }

    fn pin(&mut self, op: &OpPin) -> R<()> {
        let orden = match op {
            OpPin::Ingresar(p) => format!("AT+CPIN=\"{}\"", citado(p)?),
            OpPin::Desbloquear { puk, nuevo } => format!("AT+CPIN=\"{}\",\"{}\"", citado(puk)?, citado(nuevo)?),
            OpPin::Cambiar { viejo, nuevo } => format!("AT+CPWD=\"SC\",\"{}\",\"{}\"", citado(viejo)?, citado(nuevo)?),
            OpPin::Exigir { pin, exigir } => format!("AT+CLCK=\"SC\",{},\"{}\"", u8::from(*exigir), citado(pin)?),
        };
        // El error no repite la orden: llevaría el PIN.
        self.orden(&orden, 30_000).map(|_| ()).map_err(|e| {
            let dicho = e.texto.rsplit("contestó ").next().unwrap_or("").to_string();
            ErrorModem::nuevo(e.clase, format!("PIN: {}", dicho))
        })
    }

    fn radio(&mut self, encender: Option<bool>) -> R<(bool, bool)> {
        if let Some(e) = encender {
            // 1 funcionamiento pleno, 4 sin radio.
            self.orden(if e { "AT+CFUN=1" } else { "AT+CFUN=4" }, 30_000)?;
        }
        let r = self.orden("AT+CFUN?", PLAZO_MS)?;
        let n = tras(&r, "+CFUN:").and_then(|t| numero(&campos(t), 0)).ok_or_else(|| ErrorModem::formato("AT+CFUN? sin respuesta"))?;
        Ok((true, n == 1))
    }

    fn registro(&mut self) -> R<InfoRegistro> {
        let mut info = InfoRegistro::default();
        // El más moderno que diga estar registrado manda.
        for (orden, prefijo) in [("AT+C5GREG?", "+C5GREG:"), ("AT+CEREG?", "+CEREG:"), ("AT+CGREG?", "+CGREG:"), ("AT+CREG?", "+CREG:")] {
            let Ok(r) = self.orden(orden, PLAZO_MS) else { continue };
            let Some(t) = tras(&r, prefijo) else { continue };
            let c = campos(t);
            let estado = match numero(&c, 1) {
                Some(0) => Registro::SinRegistro,
                Some(1 | 6) => Registro::Local,
                Some(2) => Registro::Buscando,
                Some(3) => Registro::Denegado,
                Some(5 | 7) => Registro::Itinerancia,
                _ => Registro::Desconocido,
            };
            if estado.registrado() || info.estado == Registro::Desconocido {
                info.estado = estado;
                info.tecnologia = numero(&c, 4).map_or(Tecnologia::Ninguna, tecnologia);
            }
            if info.estado.registrado() {
                break;
            }
        }
        // El operador, en número y con nombre.
        for (formato, numerico) in [("AT+COPS=3,2", true), ("AT+COPS=3,0", false)] {
            if self.orden(formato, PLAZO_MS).is_err() {
                continue;
            }
            if let Ok(r) = self.orden("AT+COPS?", PLAZO_MS)
                && let Some(t) = tras(&r, "+COPS:")
            {
                let c = campos(t);
                let dicho = c.get(2).map(|s| s.to_string()).unwrap_or_default();
                if numerico {
                    info.operador = dicho;
                } else {
                    info.nombre = dicho;
                }
                if info.tecnologia == Tecnologia::Ninguna {
                    info.tecnologia = numero(&c, 3).map_or(Tecnologia::Ninguna, tecnologia);
                }
            }
        }
        Ok(info)
    }

    fn registrar(&mut self, operador: Option<&str>) -> R<()> {
        let orden = match operador {
            None => String::from("AT+COPS=0"),
            Some(o) => format!("AT+COPS=1,2,\"{}\"", citado(o)?),
        };
        self.orden(&orden, PLAZO_LARGO_MS).map(|_| ())
    }

    fn buscar_redes(&mut self) -> R<Vec<RedVisible>> {
        let r = self.orden("AT+COPS=?", PLAZO_LARGO_MS)?;
        let Some(t) = tras(&r, "+COPS:") else { return Ok(Vec::new()) };
        let mut redes = Vec::new();
        for grupo in t.split('(').skip(1).take(64) {
            let Some((dentro, _)) = grupo.split_once(')') else { continue };
            let c = campos(dentro);
            // Los grupos finales (modos y formatos) no traen nombres.
            if c.len() < 4 {
                continue;
            }
            let Some(estado) = numero(&c, 0) else { continue };
            redes.push(RedVisible {
                operador: c[3].to_string(),
                nombre: c[1].to_string(),
                actual: estado == 2,
                prohibida: estado == 3,
                tecnologia: numero(&c, 4).map_or(Tecnologia::Ninguna, tecnologia),
            });
        }
        Ok(redes)
    }

    fn senal(&mut self) -> R<Senal> {
        let mut s = Senal::default();
        if let Ok(r) = self.orden("AT+CSQ", PLAZO_MS)
            && let Some(n) = tras(&r, "+CSQ:").and_then(|t| numero(&campos(t), 0))
            && n <= 31
        {
            s.rssi_dbm = Some(-113 + 2 * n as i32);
        }
        if let Ok(r) = self.orden("AT+CESQ", PLAZO_MS)
            && let Some(t) = tras(&r, "+CESQ:")
        {
            let c = campos(t);
            if let Some(q) = numero(&c, 4).filter(|q| *q <= 34) {
                s.rsrq_db = Some(-20 + q as i32 / 2);
            }
            if let Some(p) = numero(&c, 5).filter(|p| *p <= 97) {
                s.rsrp_dbm = Some(-141 + p as i32);
            }
        }
        Ok(s)
    }

    fn conectar(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp> {
        let cid = u32::from(sesion) + 1;
        let _ = self.orden(&format!("AT+CGACT=0,{}", cid), 30_000);
        self.orden(&format!("AT+CGDCONT={},\"{}\",\"{}\"", cid, tipo_pdp(apn.tipo), citado(&apn.nombre)?), PLAZO_MS)?;
        let auth = match apn.autenticacion {
            Autenticacion::Ninguna => None,
            Autenticacion::Pap => Some(1),
            Autenticacion::Chap => Some(2),
        };
        if let Some(a) = auth {
            let orden = format!("AT+CGAUTH={},{},\"{}\",\"{}\"", cid, a, citado(&apn.usuario)?, citado(&apn.clave)?);
            // Sin repetir la orden en el error: lleva la clave.
            self.orden(&orden, PLAZO_MS).map_err(|e| ErrorModem::nuevo(e.clase, "el módem no aceptó la autenticación del APN"))?;
        }
        self.orden(&format!("AT+CGACT=1,{}", cid), PLAZO_LARGO_MS)?;
        self.contexto_activo(cid)
    }

    fn desconectar(&mut self, sesion: u8) -> R<()> {
        self.orden(&format!("AT+CGACT=0,{}", u32::from(sesion) + 1), 30_000).map(|_| ())
    }

    fn configuracion(&mut self, sesion: u8) -> R<ConfigIp> {
        self.contexto_activo(u32::from(sesion) + 1)
    }

    fn trafico(&mut self, _sesion: u8) -> R<Trafico> {
        Err(ErrorModem::no_soportado("los datos usados por órdenes AT"))
    }

    fn sms_listar(&mut self) -> R<Vec<SmsGuardado>> {
        let r = self.orden("AT+CMGL=4", 30_000)?;
        let mut lista = Vec::new();
        let mut it = r.iter();
        while let Some(l) = it.next() {
            let Some(t) = l.strip_prefix("+CMGL:") else { continue };
            let c = campos(t);
            let (Some(indice), Some(estado)) = (numero(&c, 0), numero(&c, 1)) else { continue };
            let Some(pdu) = it.next().and_then(|p| de_hex(p)) else { continue };
            // 0: recibido sin leer.
            lista.push(SmsGuardado { indice, leido: estado != 0, pdu });
        }
        Ok(lista)
    }

    fn sms_enviar(&mut self, pdu: &[u8]) -> R<()> {
        // El largo de la orden no cuenta el centro de servicio.
        let smsc = usize::from(*pdu.first().unwrap_or(&0)) + 1;
        let largo = pdu.len().checked_sub(smsc).ok_or_else(|| ErrorModem::nuevo(Clase::Argumento, "PDU sin mensaje"))?;
        let orden = format!("AT+CMGS={}", largo);
        self.canal.enviar(format!("{}\r", orden).as_bytes())?;
        match self.esperar(&orden, 30_000)? {
            (_, Fin::Escriba) => {}
            (_, Fin::Mal(l)) => return Err(error_at(&orden, &l)),
            _ => return Err(ErrorModem::formato("el módem no pidió el mensaje")),
        }
        let mut datos = a_hex(pdu).into_bytes();
        // Control-Z cierra el mensaje.
        datos.push(0x1a);
        self.canal.enviar(&datos)?;
        match self.esperar(&orden, PLAZO_LARGO_MS)? {
            (_, Fin::Bien) => Ok(()),
            (_, Fin::Mal(l)) => Err(error_at("enviar el SMS", &l)),
            _ => Err(ErrorModem::formato("enviar el SMS: respuesta inesperada")),
        }
    }

    fn sms_borrar(&mut self, indice: u32) -> R<()> {
        self.orden(&format!("AT+CMGD={}", indice), 30_000).map(|_| ())
    }

    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8> {
        let orden = format!("AT+CCHO=\"{}\"", a_hex(aid));
        let r = self.orden(&orden, 30_000)?;
        // Con prefijo o el número solo.
        r.iter()
            .find_map(|l| l.strip_prefix("+CCHO:").unwrap_or(l).trim().parse().ok())
            .ok_or_else(|| ErrorModem::formato("la tarjeta no dio el canal"))
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>> {
        let h = a_hex(apdu);
        let r = self.orden(&format!("AT+CGLA={},{},\"{}\"", canal, h.len(), h), 30_000)?;
        tras(&r, "+CGLA:")
            .and_then(|t| campos(t).get(1).and_then(|h| de_hex(h)))
            .ok_or_else(|| ErrorModem::formato("APDU sin respuesta"))
    }

    fn canal_cerrar(&mut self, canal: u8) -> R<()> {
        self.orden(&format!("AT+CCHC={}", canal), PLAZO_MS).map(|_| ())
    }

    fn desbloquear(&mut self, metodo: &Metodo) -> R<()> {
        let Metodo::At(tipo, equipo) = metodo else {
            return Err(ErrorModem::no_soportado("ese desbloqueo FCC con órdenes AT"));
        };
        let _ = self.orden("ate0", PLAZO_MS);
        let mut ultimo = ErrorModem::no_soportado("desbloqueo FCC sin claves conocidas");
        for hash in equipo.iter().chain(crate::fcc::hashes(*tipo)) {
            match self.reto_fcc(*tipo, *hash) {
                Ok(()) => return Ok(()),
                Err(e) => ultimo = e,
            }
        }
        Err(ultimo)
    }

    fn eventos(&mut self) -> Vec<Evento> {
        self.sondear();
        let mut r = Vec::new();
        while let Some(l) = self.avisos.pop_front() {
            if l.starts_with("+CMTI:") {
                r.push(Evento::SmsNuevo);
            } else if l.contains("REG:") {
                r.push(Evento::Registro);
            } else if l.starts_with("+CPIN:") {
                r.push(Evento::Sim);
            }
        }
        r
    }

    fn suspender(&mut self, despertar: bool) -> R<()> {
        // Solo los SMS pueden despertar; sin eso, ningún aviso.
        if !despertar {
            let _ = self.orden("AT+CNMI=0", PLAZO_MS);
        }
        for orden in ["AT+CEREG=0", "AT+CGREG=0", "AT+CREG=0", "AT+C5GREG=0"] {
            let _ = self.orden(orden, PLAZO_MS);
        }
        Ok(())
    }

    fn reanudar(&mut self) -> R<()> {
        self.lineas.bytes.clear();
        self.iniciar()
    }
}
