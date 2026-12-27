//! XMMRPC, el control de datos y de radio de los módems Intel XMM7360 por PCIe:
//! llamadas remotas a la pila del módem por su propio puerto. La SIM, la red y
//! los SMS van por el puerto AT; lo que AT no puede en este módem (la radio, el
//! desbloqueo FCC y abrir el canal de datos), por aquí.
//!
//! Formato, números de llamada y secuencia, del proyecto `xmm7360-pci` (BSD);
//! ficha I-106.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Canal;
use crate::at::At;
use crate::fcc::{self, Metodo};
use crate::protocolo::Protocolo;
use crate::tipos::*;

mod llamada {
    pub const SIM_ABRIR: u32 = 0x01;
    pub const LLAMADAS_CS_INICIAR: u32 = 0x24;
    pub const CBS_INICIAR: u32 = 0x25;
    pub const SS_INICIAR: u32 = 0x26;
    pub const SMS_INICIAR: u32 = 0x30;
    pub const PS_INICIAR: u32 = 0x3a;
    pub const PS_DNS: u32 = 0x47;
    pub const PS_DIRECCION: u32 = 0x49;
    pub const PS_CONECTAR: u32 = 0x51;
    pub const RED_ABRIR: u32 = 0x53;
    pub const RED_ADJUNTAR: u32 = 0x5c;
    pub const PS_PREPARAR_CANAL: u32 = 0x7d;
    pub const PS_CANAL_DE_DATOS: u32 = 0x7e;
    pub const MODO: u32 = 0x12f;
    pub const FCC_CONSULTAR: u32 = 0x18e;
    pub const FCC_RETO: u32 = 0x190;
    pub const FCC_VERIFICAR: u32 = 0x192;
    pub const APN_DE_ADJUNTO: u32 = 0x1af;
}

/// Avisos que interesan.
mod aviso {
    pub const PS_DESACTIVADO: u32 = 0x50;
    pub const PS_DESADJUNTO: u32 = 0x6a;
    pub const ADJUNTAR_PERMITIDO: u32 = 0x6c;
    pub const MODO_PUESTO: u32 = 0x12d;
}

/// La palabra de una llamada corriente y la de una que contesta más tarde.
const SERIE: u32 = 0x1100_0100;
const SERIE_DIFERIDA: u32 = 0x1100_0101;
/// El número que acompaña al cambio de modo.
const SERIE_MODO: u32 = 15;
const MODO_ENCENDIDO: u32 = 1;
const MODO_AVION: u32 = 4;
/// El canal de datos 0 del multiplexor de IOSM.
const CANAL_DE_DATOS: &[u8] = b"/sioscc/PCIE/IOSM/IPS/0\0";
const PLAZO_MS: u32 = 10_000;
const PLAZO_ADJUNTAR_MS: u32 = 60_000;
/// Cuántas veces se pide la dirección, una por segundo.
const INTENTOS_DIRECCION: u32 = 30;

fn mal(que: &str) -> ErrorModem {
    ErrorModem::nuevo(Clase::Formato, format!("XMMRPC: {}", que))
}

/// Los argumentos: enteros como en BER y búferes de largo fijo con relleno.
#[derive(Default)]
struct Argumentos(Vec<u8>);

impl Argumentos {
    fn b(mut self, v: u8) -> Self {
        self.0.extend_from_slice(&[2, 1, v]);
        self
    }

    fn h(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&[2, 2]);
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn l(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&[2, 4]);
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Un búfer de `campo` bytes del que valen los primeros `validos.len()`.
    fn s(mut self, validos: &[u8], campo: usize) -> Self {
        let validos = &validos[..validos.len().min(campo)];
        let n = validos.len();
        self.0.push(0x55);
        match n {
            0..0x80 => self.0.push(n as u8),
            0x80..0x100 => self.0.extend_from_slice(&[0x81, n as u8]),
            _ => self.0.extend_from_slice(&[0x82, n as u8, (n >> 8) as u8]),
        }
        self = self.l(campo as u32).l((campo - n) as u32);
        self.0.extend_from_slice(validos);
        self.0.resize(self.0.len() + (campo - n), 0);
        self
    }
}

#[derive(Debug)]
enum Valor {
    Entero(u32),
    Bytes(Vec<u8>),
}

impl Valor {
    fn entero(&self) -> Option<u32> {
        match self {
            Valor::Entero(v) => Some(*v),
            Valor::Bytes(_) => None,
        }
    }
}

fn tomar<'a>(d: &mut &'a [u8], n: usize) -> R<&'a [u8]> {
    let (a, resto) = d.split_at_checked(n).ok_or_else(|| mal("una respuesta cortada"))?;
    *d = resto;
    Ok(a)
}

fn byte(d: &mut &[u8]) -> R<u8> {
    tomar(d, 1).map(|b| b.first().copied().unwrap_or(0))
}

fn entero(d: &mut &[u8]) -> R<u32> {
    if byte(d)? != 2 {
        return Err(mal("se esperaba un número"));
    }
    let n = usize::from(byte(d)?);
    Ok(tomar(d, n)?.iter().fold(0, |v, &b| v << 8 | u32::from(b)))
}

/// Todos los valores de un cuerpo.
fn valores(mut d: &[u8]) -> R<Vec<Valor>> {
    let mut v = Vec::new();
    while let Some(&tipo) = d.first() {
        match tipo {
            2 => v.push(Valor::Entero(entero(&mut d)?)),
            0x55..=0x57 => {
                byte(&mut d)?;
                let mut n = usize::from(byte(&mut d)?);
                if n & 0x80 != 0 {
                    let cuantos = n & 0xf;
                    if cuantos > 4 {
                        return Err(mal("un largo imposible"));
                    }
                    n = tomar(&mut d, cuantos)?.iter().rev().fold(0, |a, &b| a << 8 | usize::from(b));
                }
                let n = n.checked_shl(u32::from(tipo - 0x55)).ok_or_else(|| mal("un largo imposible"))?;
                entero(&mut d)?;
                let relleno = entero(&mut d)? as usize;
                let todo = tomar(&mut d, n.checked_add(relleno).ok_or_else(|| mal("un largo imposible"))?)?;
                v.push(Valor::Bytes(todo.get(..n).unwrap_or_default().to_vec()));
            }
            _ => return Err(mal("un tipo de valor desconocido")),
        }
    }
    Ok(v)
}

fn numero(v: &[Valor], i: usize) -> R<u32> {
    v.get(i).and_then(Valor::entero).ok_or_else(|| mal("falta un número en la respuesta"))
}

fn u32_le(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
}

struct Mensaje {
    codigo: u32,
    serie: u32,
    cuerpo: Vec<u8>,
}

impl Mensaje {
    /// Largo (LE), largo otra vez, código y serie, y el cuerpo.
    fn leer(d: &[u8]) -> R<Mensaje> {
        let largo = u32_le(d, 0).ok_or_else(|| mal("un mensaje demasiado corto"))?;
        let mut resto = d.get(4..).unwrap_or_default();
        if entero(&mut resto)? != largo {
            return Err(mal("los dos largos no coinciden"));
        }
        let codigo = entero(&mut resto)?;
        let serie = tomar(&mut resto, 4)?.iter().fold(0, |v, &b| v << 8 | u32::from(b));
        Ok(Mensaje { codigo, serie, cuerpo: resto.to_vec() })
    }

    fn es_aviso(&self) -> bool {
        self.serie & 0xffff_ff00 != SERIE
    }
}

pub struct XmmRpc<C: Canal, D: Canal> {
    canal: C,
    at: At<D>,
    avisos: Vec<Evento>,
    adjuntar_permitido: bool,
    modo_puesto: Option<u32>,
    config: ConfigIp,
}

impl<C: Canal, D: Canal> XmmRpc<C, D> {
    pub fn nuevo(canal: C, at: At<D>) -> XmmRpc<C, D> {
        XmmRpc { canal, at, avisos: Vec::new(), adjuntar_permitido: false, modo_puesto: None, config: ConfigIp::default() }
    }

    fn anotar_aviso(&mut self, m: &Mensaje) {
        let v = valores(&m.cuerpo).unwrap_or_default();
        match m.codigo {
            aviso::PS_DESACTIVADO | aviso::PS_DESADJUNTO => self.avisos.push(Evento::Desconectado(0)),
            aviso::ADJUNTAR_PERMITIDO => self.adjuntar_permitido = v.get(2).and_then(Valor::entero).unwrap_or(0) != 0,
            aviso::MODO_PUESTO => self.modo_puesto = v.first().and_then(Valor::entero),
            _ => {}
        }
    }

    /// El mensaje siguiente; los avisos quedan anotados al pasar.
    fn recibir(&mut self, plazo_ms: u32) -> R<Option<Mensaje>> {
        let Some(d) = self.canal.recibir(plazo_ms)? else { return Ok(None) };
        let m = Mensaje::leer(&d)?;
        if m.es_aviso() {
            self.anotar_aviso(&m);
        }
        Ok(Some(m))
    }

    /// Una llamada y su respuesta. Con `diferida`, el módem acusa recibo y
    /// contesta después.
    fn llamar(&mut self, codigo: u32, argumentos: Argumentos, diferida: bool, plazo_ms: u32) -> R<Vec<u8>> {
        let cuerpo = argumentos.0;
        let total = u32::try_from(cuerpo.len() + 16 + if diferida { 6 } else { 0 }).map_err(|_| mal("una llamada enorme"))?;
        let serie = if diferida { SERIE_DIFERIDA } else { SERIE };
        let mut m = Vec::new();
        m.extend_from_slice(&total.to_le_bytes());
        m.extend(Argumentos::default().l(total).l(codigo).0);
        m.extend_from_slice(&serie.to_be_bytes());
        if diferida {
            m.extend(Argumentos::default().l(serie).0);
        }
        m.extend(cuerpo);
        if m.len() > self.canal.maximo() {
            return Err(mal("la llamada no cabe en el puerto"));
        }
        self.canal.enviar(&m)?;
        loop {
            let Some(r) = self.recibir(plazo_ms)? else {
                return Err(ErrorModem::plazo(&format!("la llamada XMMRPC {:#x}", codigo)));
            };
            if r.serie != serie {
                continue;
            }
            if !diferida {
                return Ok(r.cuerpo);
            }
            // Desde 2000 es el acuse; la respuesta repite la serie delante.
            if r.codigo < 2000 {
                return Ok(r.cuerpo.get(6..).unwrap_or_default().to_vec());
            }
        }
    }

    /// Una llamada sin más argumento que un cero.
    fn simple(&mut self, codigo: u32) -> R<()> {
        self.llamar(codigo, Argumentos::default().l(0), false, PLAZO_MS).map(drop)
    }

    fn modo(&mut self, modo: u32) -> R<()> {
        self.modo_puesto = None;
        let r = self.llamar(llamada::MODO, Argumentos::default().l(0).l(SERIE_MODO).l(modo), false, PLAZO_MS)?;
        if numero(&valores(&r)?, 0)? != 0 {
            return Err(ErrorModem::rechazado("el módem no acepta ese modo de radio"));
        }
        while self.modo_puesto.is_none() {
            if self.recibir(PLAZO_MS)?.is_none() {
                return Err(ErrorModem::plazo("el cambio de modo de radio"));
            }
        }
        if self.modo_puesto != Some(modo) {
            return Err(ErrorModem::rechazado("la radio no cambió: puede faltar el desbloqueo («modem fcc»)"));
        }
        Ok(())
    }

    fn desbloquear_fcc(&mut self, hash: [u8; 4]) -> R<()> {
        let cero = || Argumentos::default().l(0);
        let v = valores(&self.llamar(llamada::FCC_CONSULTAR, cero(), true, PLAZO_MS)?)?;
        // (resultado, ya desbloqueado, hay bloqueo).
        if numero(&v, 2)? == 0 || numero(&v, 1)? != 0 {
            return Ok(());
        }
        let v = valores(&self.llamar(llamada::FCC_RETO, cero(), true, PLAZO_MS)?)?;
        let respuesta = fcc::respuesta_intel(numero(&v, 1)?, hash);
        let v = valores(&self.llamar(llamada::FCC_VERIFICAR, Argumentos::default().l(respuesta), true, PLAZO_MS)?)?;
        if numero(&v, 0)? != 1 {
            return Err(ErrorModem::rechazado("el módem no acepta la respuesta del desbloqueo FCC"));
        }
        Ok(())
    }

    /// El APN con que el módem se adjunta. Son cuatro juegos de parámetros; los
    /// dos primeros van vacíos.
    fn apn_de_adjunto(apn: &[u8]) -> Argumentos {
        let mut a = Argumentos::default().b(0);
        for juego in 0..4 {
            let lleno = juego >= 2;
            a = a.s(&[0; 257], 260).l(0).s(&[0; 65], 66).s(&[0; 65], 65).s(&[0; 250], 250).b(0).s(&[0; 250], 252).h(0);
            for i in 0..21 {
                let v = match (lleno, i) {
                    (true, 4 | 12 | 16 | 18) => 1,
                    (true, 15) => 0x404,
                    _ => 0,
                };
                a = a.l(v);
            }
            let mut nombre = [0u8; 101];
            if lleno {
                let n = apn.len().min(100);
                nombre[..n].copy_from_slice(&apn[..n]);
            }
            a = a.s(&[0; 20], 20).l(if lleno { 3 } else { 0 }).s(&nombre, if juego == 3 { 103 } else { 104 });
        }
        a.b(3).l(0)
    }

    fn adjuntar(&mut self) -> R<u32> {
        let a = Argumentos::default().b(0).l(0).l(0).l(0).l(0).h(0xffff).h(0xffff).l(0).l(0);
        let r = self.llamar(llamada::RED_ADJUNTAR, a, true, PLAZO_ADJUNTAR_MS)?;
        numero(&valores(&r)?, 1)
    }

    /// La dirección IPv4 (la última no nula de las tres) y los DNS.
    fn direccion(&mut self) -> R<Option<ConfigIp>> {
        let nada = || Argumentos::default().b(0).l(0).l(0);
        let v = valores(&self.llamar(llamada::PS_DIRECCION, nada(), true, PLAZO_MS)?)?;
        let Some(Valor::Bytes(d)) = v.get(1) else { return Err(mal("no vino la dirección")) };
        let Some(direccion) = d.chunks_exact(4).take(3).filter_map(|c| <[u8; 4]>::try_from(c).ok()).filter(|c| *c != [0; 4]).last()
        else {
            return Ok(None);
        };
        let v = valores(&self.llamar(llamada::PS_DNS, nada(), true, PLAZO_MS)?)?;
        let (mut dns, mut dns6) = (Vec::new(), Vec::new());
        // Dieciséis pares (dirección, tipo) después del resultado.
        for i in 0..16 {
            let (Some(Valor::Bytes(d)), Some(Valor::Entero(tipo))) = (v.get(1 + 2 * i), v.get(2 + 2 * i)) else { break };
            match tipo {
                1 => dns.extend(d.get(..4).and_then(|c| <[u8; 4]>::try_from(c).ok())),
                2 => dns6.extend(d.get(..16).and_then(|c| <[u8; 16]>::try_from(c).ok())),
                _ => {}
            }
        }
        Ok(Some(ConfigIp {
            v4: Some(ConfigIp4 { direccion, prefijo: 32, puerta: [0; 4], dns }),
            // Solo los DNS: la dirección IPv6 no la da esta llamada.
            v6: (!dns6.is_empty()).then(|| ConfigIp6 { dns: dns6, ..ConfigIp6::default() }),
            mtu: None,
        }))
    }

    fn abrir_canal_de_datos(&mut self) -> R<()> {
        let a = Argumentos::default().b(0).l(6).l(0).l(0);
        let conexion = self.llamar(llamada::PS_CONECTAR, a, true, PLAZO_ADJUNTAR_MS)?;
        let a = Argumentos::default().s(CANAL_DE_DATOS, CANAL_DE_DATOS.len());
        let canal = self.llamar(llamada::PS_CANAL_DE_DATOS, a, false, PLAZO_MS)?;
        // La conexión sin su último número, el canal y un cero.
        let mut a = Argumentos(conexion.get(..conexion.len().saturating_sub(6)).unwrap_or_default().to_vec());
        a.0.extend_from_slice(&canal);
        self.llamar(llamada::PS_PREPARAR_CANAL, a.l(0), false, PLAZO_MS).map(drop)
    }
}

impl<C: Canal, D: Canal> Protocolo for XmmRpc<C, D> {
    fn nombre(&self) -> &'static str {
        "XMMRPC y AT"
    }

    fn iniciar(&mut self) -> R<()> {
        self.at.iniciar()?;
        for c in [
            llamada::SMS_INICIAR,
            llamada::CBS_INICIAR,
            llamada::RED_ABRIR,
            llamada::LLAMADAS_CS_INICIAR,
            llamada::PS_INICIAR,
            llamada::SS_INICIAR,
            llamada::SIM_ABRIR,
        ] {
            self.simple(c)?;
        }
        Ok(())
    }

    fn cerrar(&mut self) {
        self.at.cerrar();
    }

    fn identidad(&mut self) -> R<Identidad> {
        self.at.identidad()
    }

    fn sim(&mut self) -> R<EstadoSim> {
        self.at.sim()
    }

    fn pin(&mut self, op: &OpPin) -> R<()> {
        self.at.pin(op)
    }

    fn radio(&mut self, encender: Option<bool>) -> R<(bool, bool)> {
        if let Some(si) = encender {
            self.modo(if si { MODO_ENCENDIDO } else { MODO_AVION })?;
        }
        self.at.radio(None)
    }

    fn registro(&mut self) -> R<InfoRegistro> {
        self.at.registro()
    }

    fn registrar(&mut self, operador: Option<&str>) -> R<()> {
        self.at.registrar(operador)
    }

    fn buscar_redes(&mut self) -> R<Vec<RedVisible>> {
        self.at.buscar_redes()
    }

    fn senal(&mut self) -> R<Senal> {
        self.at.senal()
    }

    fn preferir(&mut self, p: &Preferencia) -> R<()> {
        self.at.preferir(p)
    }

    fn bandas(&mut self) -> R<String> {
        self.at.bandas()
    }

    fn conectar(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp> {
        if sesion != 0 {
            return Err(ErrorModem::nuevo(Clase::Argumento, "este módem lleva una sola conexión de datos"));
        }
        if !apn.usuario.is_empty() || !apn.clave.is_empty() {
            return Err(ErrorModem::no_soportado("un APN con usuario y clave por XMMRPC"));
        }
        if apn.nombre.len() > 100 {
            return Err(ErrorModem::nuevo(Clase::Argumento, "el APN es demasiado largo"));
        }
        let peticion = Self::apn_de_adjunto(apn.nombre.as_bytes());
        self.llamar(llamada::APN_DE_ADJUNTO, peticion, true, PLAZO_MS)?;
        if self.adjuntar()? == u32::MAX {
            // Todavía no la deja: se espera a que avise que sí.
            while !self.adjuntar_permitido {
                if self.recibir(PLAZO_ADJUNTAR_MS)?.is_none() {
                    break;
                }
            }
            if self.adjuntar()? == u32::MAX {
                return Err(ErrorModem::rechazado("la red no deja adjuntar el servicio de datos (revise el APN)"));
            }
        }
        let mut config = None;
        for _ in 0..INTENTOS_DIRECCION {
            config = self.direccion()?;
            if config.is_some() {
                break;
            }
            let _ = self.recibir(1000)?;
        }
        let config = config.ok_or_else(|| ErrorModem::plazo("la dirección IP"))?;
        self.abrir_canal_de_datos()?;
        self.config = config.clone();
        Ok(config)
    }

    fn desconectar(&mut self, _sesion: u8) -> R<()> {
        self.config = ConfigIp::default();
        // 3GPP TS 27.007: salir del servicio de paquetes cierra sus contextos.
        self.at.orden("AT+CGATT=0", PLAZO_MS).map(drop)
    }

    fn configuracion(&mut self, _sesion: u8) -> R<ConfigIp> {
        Ok(self.direccion()?.unwrap_or_else(|| self.config.clone()))
    }

    fn trafico(&mut self, sesion: u8) -> R<Trafico> {
        self.at.trafico(sesion)
    }

    fn sms_listar(&mut self) -> R<Vec<SmsGuardado>> {
        self.at.sms_listar()
    }

    fn sms_enviar(&mut self, pdu: &[u8]) -> R<()> {
        self.at.sms_enviar(pdu)
    }

    fn sms_borrar(&mut self, indice: u32) -> R<()> {
        self.at.sms_borrar(indice)
    }

    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8> {
        self.at.canal_abrir(aid)
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>> {
        self.at.apdu(canal, apdu)
    }

    fn canal_cerrar(&mut self, canal: u8) -> R<()> {
        self.at.canal_cerrar(canal)
    }

    fn desbloquear(&mut self, metodo: &Metodo) -> R<()> {
        match metodo {
            Metodo::XmmRpc { hash } => self.desbloquear_fcc(*hash),
            _ => Err(ErrorModem::no_soportado("ese desbloqueo FCC en el XMM7360")),
        }
    }

    fn eventos(&mut self) -> Vec<Evento> {
        // Lo que haya llegado, sin esperar.
        for _ in 0..64 {
            if !matches!(self.recibir(0), Ok(Some(_))) {
                break;
            }
        }
        let mut e = self.at.eventos();
        e.append(&mut self.avisos);
        e
    }

    fn suspender(&mut self, despertar: bool) -> R<()> {
        self.at.suspender(despertar)
    }

    fn reanudar(&mut self) -> R<()> {
        self.at.reanudar()
    }
}
