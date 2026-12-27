//! Las conexiones por las que se habla con un equipo, vistas como un flujo de bytes:
//! TCP, TLS y (en `local`) un canal HTTP por USB.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use paquetes::tls::{Config, Conexion, Confianza, Opciones};
use paquetes::x509::Raices;
use red::cliente::{Cliente as Red, ConexionTcp, DirSocket, texto_ip};
use red::trama::DirIp;

use crate::uri::Uri;

/// Lo que se espera la conexión y, después, cada lectura o escritura.
const PLAZO_CONEXION: Duracion = Duracion::desde_s(10);
pub const PLAZO_NORMAL: Duracion = Duracion::desde_s(30);
/// Mientras imprime o escanea, el equipo puede tardar en aceptar o en contestar.
pub const PLAZO_LARGO: Duracion = Duracion::desde_s(600);

pub trait Flujo {
    /// Lee algo; 0, el otro lado cerró.
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String>;
    /// Lo manda todo.
    fn escribir(&mut self, datos: &[u8]) -> Result<(), String>;
    /// Cuánto se espera en adelante cada lectura o escritura.
    fn plazo(&mut self, espera: Duracion);
    /// La conexión quedó a medias y no sirve para otro pedido.
    fn estropear(&mut self) {}
}

pub fn texto_de(ip: &DirIp) -> String {
    match ip {
        DirIp::V4(a) => texto_ip(a),
        DirIp::V6(a) => red::trama6::texto_ip6(a),
    }
}

pub fn ipv4(texto: &str) -> Option<[u8; 4]> {
    let mut partes = texto.split('.');
    let mut a = [0u8; 4];
    for b in &mut a {
        let p = partes.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *b = p.parse().ok()?;
    }
    partes.next().is_none().then_some(a)
}

/// Las direcciones de un equipo escrito como dirección, nombre `.local` (mDNS) o
/// nombre de DNS. Una IPv6 de enlace local lleva `%` y el número de su interfaz.
pub fn direcciones(red: &Red, equipo: &str, puerto: u16) -> Result<Vec<DirSocket>, String> {
    let (equipo, ambito) = match equipo.split_once('%') {
        Some((e, a)) => (e, a.parse().map_err(|_| format!("el ámbito «%{}» no es un número de interfaz", a))?),
        None => (equipo, 0u32),
    };
    if let Some(a) = ipv4(equipo) {
        return Ok(alloc::vec![DirSocket::v4(a, puerto)]);
    }
    if let Some(a) = red::trama6::analizar_ip6(equipo) {
        return Ok(alloc::vec![DirSocket::v6_ambito(a, puerto, ambito)]);
    }
    let local = equipo.strip_suffix('.').unwrap_or(equipo);
    if local.len() > 6 && local.get(local.len() - 6..).is_some_and(|f| f.eq_ignore_ascii_case(".local")) {
        return crate::buscar::resolver_local(red, local, puerto);
    }
    let ips = red::dns::Resolutor::nuevo()
        .resolver_direcciones(red, equipo, Duracion::desde_s(5))
        .map_err(|e| format!("no se encontró «{}»: {}", equipo, e))?;
    Ok(ips.into_iter().map(|ip| DirSocket::de_ip(ip, puerto)).collect())
}

pub struct TcpFlujo {
    red: Red,
    conexion: Option<ConexionTcp>,
    espera: Duracion,
}

impl TcpFlujo {
    /// Conecta con la primera dirección del equipo que responda. La conexión a la
    /// red es propia: el flujo se usa desde cualquier hilo.
    pub fn conectar(red: &Red, equipo: &str, puerto: u16) -> Result<TcpFlujo, String> {
        TcpFlujo::conectar_desde(red, equipo, puerto, &[])
    }

    /// Como `conectar`, probando antes a salir por los puertos de `propios`.
    pub fn conectar_desde(red: &Red, equipo: &str, puerto: u16, propios: &[u16]) -> Result<TcpFlujo, String> {
        let red = red.conectar().map_err(|e| format!("no se pudo abrir otra conexión con la red: {}", e))?;
        let mut fallo = format!("«{}» no tiene direcciones", equipo);
        for remoto in direcciones(&red, equipo, puerto)? {
            let locales = propios.iter().map(|&p| {
                Some(match remoto.ip {
                    DirIp::V4(_) => DirSocket::v4([0; 4], p),
                    DirIp::V6(_) => DirSocket::v6([0; 16], p),
                })
            });
            for local in locales.chain([None]) {
                match red.conectar_tcp(remoto, local, 0, PLAZO_CONEXION) {
                    Ok(c) => return Ok(TcpFlujo { red, conexion: Some(c), espera: PLAZO_NORMAL }),
                    Err(e) => fallo = format!("no se pudo conectar con {} puerto {}: {}", texto_de(&remoto.ip), puerto, e),
                }
            }
        }
        Err(fallo)
    }

    /// Dice que no se mandará más (el otro lado todavía puede contestar).
    pub fn terminar_envio(&mut self) -> Result<(), String> {
        let plazo = Instante::ahora().mas(self.espera).plazo();
        match &mut self.conexion {
            Some(c) => c.cerrar_escritura(plazo).map_err(|e| format!("al terminar el envío: {}", e)),
            None => Ok(()),
        }
    }
}

impl Flujo for TcpFlujo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String> {
        let plazo = Instante::ahora().mas(self.espera).plazo();
        let c = self.conexion.as_mut().ok_or_else(|| String::from("la conexión está cerrada"))?;
        c.recibir(destino, plazo).map_err(|e| format!("al leer del equipo: {}", e))
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<(), String> {
        let c = self.conexion.as_mut().ok_or_else(|| String::from("la conexión está cerrada"))?;
        // El plazo vale por trozo: lo que importa es que siga avanzando.
        for trozo in datos.chunks(64 * 1024) {
            c.enviar_todo(trozo, Instante::ahora().mas(self.espera).plazo()).map_err(|e| format!("al enviar al equipo: {}", e))?;
        }
        Ok(())
    }

    fn plazo(&mut self, espera: Duracion) {
        self.espera = espera;
    }
}

impl Drop for TcpFlujo {
    fn drop(&mut self) {
        if let Some(c) = self.conexion.take() {
            // Si el servicio de red ya no está, no queda nada que cerrar.
            let _ = self.red.cerrar_tcp(c);
        }
    }
}

/// Lo que hay debajo de TLS: el TCP, con el texto de su último fallo y el plazo
/// pedido desde arriba.
struct Debajo {
    tcp: TcpFlujo,
    causa: Arc<Mutex<String>>,
    espera: Arc<Mutex<Duracion>>,
}

impl paquetes::Transporte for Debajo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        self.tcp.plazo(*self.espera.tomar());
        self.tcp.leer(destino).map_err(|t| {
            *self.causa.tomar() = t;
            -1
        })
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        self.tcp.plazo(*self.espera.tomar());
        self.tcp.escribir(datos).map(|()| datos.len()).map_err(|t| {
            *self.causa.tomar() = t;
            -1
        })
    }
}

pub struct TlsFlujo {
    tls: Conexion<Debajo>,
    causa: Arc<Mutex<String>>,
    espera: Arc<Mutex<Duracion>>,
}

fn texto_tls(e: paquetes::tls::ErrorTls, causa: &Mutex<String>) -> String {
    let debajo = causa.tomar().clone();
    if debajo.is_empty() { format!("{}", e) } else { format!("{}: {}", e, debajo) }
}

pub fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn huella_de(texto: &str) -> Option<[u8; 32]> {
    let limpio: Vec<u8> = texto.bytes().filter(|&b| b != b':').collect();
    if limpio.len() != 64 {
        return None;
    }
    let mut h = [0u8; 32];
    for (d, par) in h.iter_mut().zip(limpio.chunks(2)) {
        *d = u8::from_str_radix(core::str::from_utf8(par).ok()?, 16).ok()?;
    }
    Some(h)
}

impl TlsFlujo {
    /// TLS sobre TCP. Los equipos de una red local suelen traer su propio
    /// certificado: vale el que tenga la `huella` fijada; sin ella se rechaza y se
    /// muestra la que mandó, para que se decida si fijarla.
    pub fn conectar(red: &Red, equipo: &str, puerto: u16, huella: Option<[u8; 32]>) -> Result<TlsFlujo, String> {
        let tcp = TcpFlujo::conectar(red, equipo, puerto)?;
        let mut semilla = [0u8; 32];
        nv::llamada::azar_obtener(&mut semilla).map_err(|e| format!("sin azar para TLS: {}", e.nombre()))?;
        let causa = Arc::new(Mutex::new(String::new()));
        let espera = Arc::new(Mutex::new(PLAZO_NORMAL));
        let debajo = Debajo { tcp, causa: causa.clone(), espera: espera.clone() };
        let raices = Raices::nuevas();
        let ahora = u64::try_from(nv::tiempo::pared() / 1_000_000_000).unwrap_or(0);
        let nombre = equipo.split('%').next().unwrap_or(equipo);
        let config = Config { nombre, raices: &raices, ahora, semilla };
        // Ningún equipo local tiene una raíz que lo avale: se hace el saludo sin
        // juzgar quién es y, antes de mandarle nada, se compara su certificado.
        let opciones = Opciones { confianza: Confianza::Ninguna, ..Opciones::default() };
        let tls = Conexion::conectar_con(debajo, &config, &opciones).map_err(|e| texto_tls(e, &causa))?;
        let vista = tls.huella();
        if huella != Some(vista) {
            return Err(format!(
                "El certificado de «{}» no está fijado. Si es de su equipo, confíe en él con «ajustar <nombre> huella={}».",
                nombre,
                hexadecimal(&vista)
            ));
        }
        Ok(TlsFlujo { tls, causa, espera })
    }
}

impl Flujo for TlsFlujo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String> {
        self.tls.recibir(destino).map_err(|e| texto_tls(e, &self.causa))
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<(), String> {
        self.tls.mandar(datos).map_err(|e| texto_tls(e, &self.causa))
    }

    fn plazo(&mut self, espera: Duracion) {
        *self.espera.tomar() = espera;
    }
}

/// El flujo que pide una dirección: cifrado o no.
pub fn abrir(red: Option<&Red>, uri: &Uri, huella: Option<[u8; 32]>) -> Result<alloc::boxed::Box<dyn Flujo>, String> {
    let red = red.ok_or_else(|| String::from("el servicio no tiene conexión con la red"))?;
    Ok(if uri.esquema.cifrado() {
        alloc::boxed::Box::new(TlsFlujo::conectar(red, &uri.equipo, uri.puerto, huella)?)
    } else {
        alloc::boxed::Box::new(TcpFlujo::conectar(red, &uri.equipo, uri.puerto)?)
    })
}
