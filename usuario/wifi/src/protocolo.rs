//! Lo que viaja entre el servicio `wifi` y sus clientes, con el formato de
//! `entorno::codec` (enteros en little endian y trozos con su largo delante).
//! `cliente::Cliente` lo habla por quien lo use.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;
use controlador::familias::wifi::{Ancho, Banda, Mac};
use entorno::codec::{Escritor, Lector};

/// Nombre del canal del servicio y del programa.
pub const NOMBRE_CANAL: &str = "wifi";
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";

/// Las operaciones. Las que llevan tarjeta empiezan con su `u32`.
pub mod operacion {
    /// → lista de `Tarjeta`.
    pub const TARJETAS: u32 = 1;
    /// Tarjeta: empieza a buscar; al terminar sale el aviso `aviso::REDES`.
    pub const BUSCAR: u32 = 2;
    /// Tarjeta → lista de `RedVista`, la mejor primero.
    pub const REDES: u32 = 3;
    /// Tarjeta, `Perfil` y `u32` 1 si se guarda. Contesta al empezar; el resultado
    /// llega como aviso y queda en `ESTADO`.
    pub const CONECTAR: u32 = 4;
    /// Tarjeta y `u32` id de una guardada.
    pub const CONECTAR_GUARDADA: u32 = 5;
    /// Tarjeta. No se vuelve a conectar sola hasta que se pida o se reinicie.
    pub const DESCONECTAR: u32 = 6;
    /// → lista de `Guardada`, sin sus secretos.
    pub const GUARDADAS: u32 = 7;
    /// `Perfil`. Reemplaza a la que tenga el mismo nombre y clase. Conserva el
    /// secreto y las raíces que tenía si vienen vacíos (las raíces, además, sin
    /// huella): `GUARDADAS` no los devuelve.
    pub const GUARDAR: u32 = 8;
    /// `u32` id.
    pub const OLVIDAR: u32 = 9;
    /// `u32` id, `i32` prioridad y `u32` 1 si se conecta sola.
    pub const PRIORIDAD: u32 = 10;
    /// Tarjeta → `Estado`.
    pub const ESTADO: u32 = 11;
    /// Tarjeta y `u32`: enciende (1) o apaga (0) la radio.
    pub const ENCENDER: u32 = 12;
    /// Un canal: por él llega un `Aviso` por mensaje.
    pub const SUSCRIBIR: u32 = 13;
    /// Tarjeta y `PuntoAcceso`: ofrece una red propia.
    pub const PUNTO: u32 = 14;
    /// Tarjeta: deja de ofrecerla.
    pub const QUITAR_PUNTO: u32 = 15;
    /// Tarjeta → lista de `EstacionUnida`.
    pub const ESTACIONES: u32 = 16;
    /// Tarjeta y MAC: la saca del punto propio.
    pub const EXPULSAR: u32 = 17;
    /// Tarjeta, `u32` MHz y `u32` ancho en MHz → un canal por el que llega cada
    /// trama con su cabecera radiotap; lo que se escriba en él se inyecta. Al
    /// soltarlo termina. Con 0 MHz oye el canal de la conexión sin quitarla.
    pub const MONITOR: u32 = 18;
    /// Dos letras del país, o vacío para deducirlo.
    pub const PAIS: u32 = 19;
    /// `u32`: ahorro de energía apagado (0), normal (1) o el máximo (2, que además
    /// acuerda con el punto cuándo despertar: gasta menos y tarda más en contestar).
    pub const AHORRO: u32 = 20;
    /// Un canal con `archivos`, donde se guardan las redes. Solo la conexión con
    /// que arrancó el servicio y las que se abran desde ella. Se puede repetir si
    /// cambia: lo que ya estaba guardado pasa al nuevo.
    pub const ALMACEN: u32 = 21;
    /// Tarjeta → texto con todo lo que se sabe de ella.
    pub const DETALLE: u32 = 22;
    /// `u32` id de una guardada → `AjustesRed`.
    pub const AJUSTES: u32 = 23;
    /// `u32` id y `AjustesRed`. Si la red está en uso, rige al momento.
    pub const FIJAR_AJUSTES: u32 = 24;
    /// → `Panel`: lo que cabe en un indicador, en una sola pregunta.
    pub const PANEL: u32 = 25;
    /// `u32`: con el equipo dormido, no hacer caso de la red (0) o que lo despierte un
    /// paquete mágico (1), en las tarjetas que saben.
    pub const DESPERTAR: u32 = 26;
    /// → `u32` del ahorro y `u32` de `DESPERTAR`: lo puesto para todas las tarjetas.
    pub const PREFERENCIAS: u32 = 27;
    /// Un canal por el que pedir lo que el firmware del equipo dice de una tarjeta que
    /// se conecte en marcha (`del_equipo::atender`). Solo las conexiones de `ALMACEN`.
    pub const LECTOR_DEL_EQUIPO: u32 = 28;
}

/// Lo que dice un `Aviso`.
pub mod aviso {
    /// Apareció o se fue una tarjeta, o cambió su radio.
    pub const TARJETA: u32 = 1;
    /// Terminó una búsqueda.
    pub const REDES: u32 = 2;
    /// Cambió la conexión: hay que leer `ESTADO`.
    pub const ESTADO: u32 = 3;
    /// Cambió la señal en al menos 5 puntos de calidad; `valor` es la nueva.
    pub const SENAL: u32 = 4;
    /// Cambiaron las redes guardadas.
    pub const GUARDADAS: u32 = 5;
    /// Entró o salió una estación del punto propio, o cambió él.
    pub const PUNTO: u32 = 6;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aviso {
    /// `aviso::*`.
    pub tipo: u32,
    pub tarjeta: u32,
    pub valor: u32,
}

/// La clase de seguridad de una red, como la ve una persona.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Clase {
    /// Sin contraseña (también OWE, que cifra sin pedir nada).
    #[default]
    Abierta = 0,
    Wep = 1,
    /// Una contraseña para todos: WPA, WPA2 y WPA3.
    Personal = 2,
    /// Un usuario o un certificado por persona (802.1X).
    Empresa = 3,
}

impl Clase {
    pub fn de(n: u32) -> Result<Clase, Error> {
        Ok(match n {
            0 => Clase::Abierta,
            1 => Clase::Wep,
            2 => Clase::Personal,
            3 => Clase::Empresa,
            _ => return Err(Error::FormatoInvalido),
        })
    }
}

/// Cómo identificarse en una red de empresa.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Empresa {
    /// 0 el que proponga la red, 1 TLS, 2 TTLS, 3 PEAP.
    pub metodo: u32,
    /// Dentro del túnel: 0 MSCHAPv2, 1 PAP, 2 GTC, 3 MD5.
    pub interno: u32,
    pub usuario: String,
    /// La identidad que ve cualquiera; vacía: el usuario.
    pub anonima: String,
    /// El certificado propio con su clave, en PEM (para TLS).
    pub certificado: Vec<u8>,
    /// Las raíces con que se comprueba al servidor, en PEM.
    pub raices: Vec<u8>,
    /// El nombre que tiene que llevar el certificado del servidor.
    pub servidor: String,
    /// Sin raíces: el SHA-256 del certificado del servidor que se acepta. Si no hay
    /// ni raíces ni huella, la conexión falla y el texto del fallo dice la huella
    /// que mostró el servidor, para que la persona decida.
    pub huella: Vec<u8>,
}

/// Una red a la que conectarse.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Perfil {
    pub ssid: Vec<u8>,
    pub clase: Clase,
    /// La contraseña (o la PSK en 64 cifras hexadecimales); en WEP, 5 o 13 letras o
    /// 10 o 26 cifras hexadecimales.
    pub contrasena: Vec<u8>,
    /// El identificador de la contraseña de SAE, si la red usa varias.
    pub identificador: String,
    pub empresa: Empresa,
    /// No dice su nombre: hay que preguntar por ella.
    pub oculta: bool,
    /// Solo por este punto, y solo en esta banda (0 cualquiera, 2, 5 o 6).
    pub bssid: Option<Mac>,
    pub banda: u32,
    pub automatica: bool,
    /// La mayor se prefiere.
    pub prioridad: i32,
    /// Usar una dirección al azar, siempre la misma para esta red, en vez de la de
    /// fábrica.
    pub mac_propia: bool,
}

/// Una red guardada, sin su secreto.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guardada {
    pub id: u32,
    pub perfil: Perfil,
    /// Por qué falló la última vez; vacío si no falló.
    pub fallo: String,
    /// Hora de pared (ns desde 1970) de la última conexión; 0 nunca.
    pub ultima: u64,
}

/// Una red a la vista. Los puntos con el mismo nombre y clase cuentan como una.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedVista {
    pub ssid: Vec<u8>,
    pub clase: Clase,
    /// Como se le dice: `WPA3`, `WPA2/WPA3`…
    pub seguridad: String,
    /// De 0 a 100, y en dBm: las del punto que mejor se oye.
    pub calidad: u32,
    pub senal: i32,
    pub mhz: u32,
    /// En MHz.
    pub ancho: u32,
    pub bssid: Mac,
    /// 802.11n es 4, ac 5, ax 6 y be 7; 0 las anteriores.
    pub generacion: u32,
    /// Cuántos puntos la ofrecen.
    pub puntos: u32,
    /// El id con que está guardada, o 0.
    pub guardada: u32,
    pub conectada: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tarjeta {
    pub id: u32,
    pub nombre: String,
    pub chip: String,
    pub controlador: String,
    pub mac: Mac,
    /// El controlador arrancó.
    pub lista: bool,
    pub encendida: bool,
    /// Apagada por su interruptor o su tecla.
    pub interruptor: bool,
    /// Bandas (bit 0: 2.4 GHz, 1: 5, 2: 6).
    pub bandas: u32,
    pub punto_acceso: bool,
    pub monitor: bool,
    pub pais: String,
    /// Por qué no funciona, completo; vacío si funciona.
    pub fallo: String,
}

/// En qué va la conexión.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Fase {
    #[default]
    Desconectada = 0,
    Buscando = 1,
    Autenticando = 2,
    Asociando = 3,
    /// Acordando claves o identificándose.
    Claves = 4,
    Conectada = 5,
    Apagada = 6,
}

impl Fase {
    pub fn de(n: u32) -> Result<Fase, Error> {
        Ok(match n {
            0 => Fase::Desconectada,
            1 => Fase::Buscando,
            2 => Fase::Autenticando,
            3 => Fase::Asociando,
            4 => Fase::Claves,
            5 => Fase::Conectada,
            6 => Fase::Apagada,
            _ => return Err(Error::FormatoInvalido),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Estado {
    pub fase: Fase,
    pub ssid: Vec<u8>,
    pub bssid: Mac,
    pub mhz: u32,
    pub ancho: u32,
    pub calidad: u32,
    pub senal: i32,
    pub ruido: i32,
    /// En unidades de 100 kbit/s; 0 si no se sabe.
    pub tasa_envio: u32,
    pub tasa_recepcion: u32,
    pub generacion: u32,
    pub seguridad: String,
    /// Enlaces en uso (802.11be).
    pub enlaces: u32,
    /// La interfaz en el servicio `red` (0 si no está).
    pub interfaz: u32,
    /// Segundos conectada.
    pub desde_s: u64,
    /// El último fallo, completo.
    pub fallo: String,
    /// El punto propio, si está puesto.
    pub punto: Option<EstadoPunto>,
    /// Lo que dice `red` de la interfaz de la conexión: dirección (todo en 0 si
    /// no tiene), bits de la máscara, puerta y servidores DNS en uso.
    pub direccion: [u8; 4],
    pub prefijo: u32,
    pub puerta: [u8; 4],
    pub dns: Vec<[u8; 4]>,
    /// La red está marcada como de datos medidos.
    pub medida: bool,
}

/// La parte de una red guardada que no es de la radio: cómo se le pone dirección y
/// cómo se trata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AjustesRed {
    /// `false`: la dirección la da la red (DHCP).
    pub fija: bool,
    pub direccion: [u8; 4],
    /// Bits de la máscara, de 1 a 32.
    pub prefijo: u32,
    pub puerta: [u8; 4],
    /// Hasta tres. Vacío con DHCP: los de la red.
    pub dns: Vec<[u8; 4]>,
    /// Se paga por lo que se usa: se prefiere cualquier otra conexión.
    pub medida: bool,
}

impl AjustesRed {
    /// Lo que no puede ser, dicho.
    pub fn revisar(&self) -> Result<(), &'static str> {
        let unica = |d: &[u8; 4]| *d != [0; 4] && d[0] != 127 && d[0] < 224;
        if self.dns.len() > 3 || !self.dns.iter().all(unica) {
            return Err("los servidores DNS son hasta tres direcciones de una sola máquina");
        }
        if !self.fija {
            return Ok(());
        }
        if !unica(&self.direccion) {
            return Err("la dirección fija no es la de una máquina");
        }
        if !(1..=32).contains(&self.prefijo) {
            return Err("la máscara va de 1 a 32 bits");
        }
        if self.puerta != [0; 4] && !unica(&self.puerta) {
            return Err("la puerta de enlace no es la dirección de una máquina");
        }
        Ok(())
    }
}

/// Lo que se ve en un indicador: de la tarjeta conectada o, sin ninguna, de la primera.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    /// Cuántas tarjetas hay (0: no hay ninguna).
    pub tarjetas: u32,
    /// La primera arrancó.
    pub lista: bool,
    pub encendida: bool,
    pub fase: Fase,
    pub ssid: Vec<u8>,
    /// De 0 a 100.
    pub calidad: u32,
    /// Conectada pero sin dirección desde hace rato.
    pub sin_direccion: bool,
    /// Hay un punto de acceso propio.
    pub punto: bool,
    /// El último fallo, completo.
    pub fallo: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EstadoPunto {
    pub ssid: Vec<u8>,
    pub mhz: u32,
    pub ancho: u32,
    pub estaciones: u32,
    /// La interfaz en `red`.
    pub interfaz: u32,
    /// Oyendo si hay radares antes de empezar.
    pub esperando: bool,
}

/// La red propia que se ofrece.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PuntoAcceso {
    pub ssid: Vec<u8>,
    /// Vacía: abierta (con OWE no: ver «Lo que falta»).
    pub contrasena: Vec<u8>,
    /// 0 WPA2 y WPA3, 1 solo WPA2, 2 solo WPA3.
    pub seguridad: u32,
    pub oculta: bool,
    /// 0: que elija; o el primario y el ancho.
    pub mhz: u32,
    pub ancho: u32,
    /// Con `mhz` en 0, la banda (2, 5 o 6; 0 cualquiera).
    pub banda: u32,
    /// Que las estaciones no se vean entre ellas.
    pub aislar: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstacionUnida {
    pub mac: Mac,
    pub senal: i32,
    pub tasa: u32,
    pub desde_s: u64,
    pub bytes_rx: u64,
    pub bytes_tx: u64,
    pub autorizada: bool,
    pub duerme: bool,
}

pub(crate) fn banda_de(n: u32) -> Option<Banda> {
    match n {
        2 => Some(Banda::G2),
        5 => Some(Banda::G5),
        6 => Some(Banda::G6),
        _ => None,
    }
}

pub(crate) fn ancho_de(mhz: u32) -> Option<Ancho> {
    Some(match mhz {
        20 => Ancho::M20,
        40 => Ancho::M40,
        80 => Ancho::M80,
        160 => Ancho::M160,
        320 => Ancho::M320,
        _ => return None,
    })
}

/// Lo que se escribe y se lee de un cuerpo.
pub trait Viaja: Sized {
    fn escribir(&self, e: &mut Escritor);
    fn leer(l: &mut Lector<'_>) -> Result<Self, Error>;
}

fn si(e: &mut Escritor, v: bool) {
    e.u32(u32::from(v));
}

fn es(l: &mut Lector<'_>) -> Result<bool, Error> {
    Ok(l.u32()? != 0)
}

pub(crate) fn poner_mac(e: &mut Escritor, m: &Mac) {
    e.trozo(m);
}

pub(crate) fn leer_mac(l: &mut Lector<'_>) -> Result<Mac, Error> {
    l.trozo()?.try_into().map_err(|_| Error::FormatoInvalido)
}

fn leer_ip(l: &mut Lector<'_>) -> Result<[u8; 4], Error> {
    l.trozo()?.try_into().map_err(|_| Error::FormatoInvalido)
}

fn leer_ips(l: &mut Lector<'_>) -> Result<Vec<[u8; 4]>, Error> {
    Ok(l.trozo()?.chunks_exact(4).filter_map(|d| d.try_into().ok()).collect())
}

/// Una lista: cuántos y cada uno.
pub fn poner_lista<T: Viaja>(e: &mut Escritor, lista: &[T]) {
    e.u32(lista.len() as u32);
    for x in lista {
        x.escribir(e);
    }
}

pub fn leer_lista<T: Viaja>(l: &mut Lector<'_>) -> Result<Vec<T>, Error> {
    let n = l.u32()? as usize;
    // Cada uno ocupa al menos cuatro bytes: una cuenta mayor es mentira.
    if n > l.0.len() / 4 {
        return Err(Error::FormatoInvalido);
    }
    (0..n).map(|_| T::leer(l)).collect()
}

impl Viaja for Aviso {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.tipo).u32(self.tarjeta).u32(self.valor);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Aviso, Error> {
        Ok(Aviso { tipo: l.u32()?, tarjeta: l.u32()?, valor: l.u32()? })
    }
}

impl Viaja for Empresa {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.metodo).u32(self.interno).texto(&self.usuario).texto(&self.anonima);
        e.trozo(&self.certificado).trozo(&self.raices).texto(&self.servidor).trozo(&self.huella);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Empresa, Error> {
        Ok(Empresa {
            metodo: l.u32()?,
            interno: l.u32()?,
            usuario: l.texto()?,
            anonima: l.texto()?,
            certificado: l.trozo()?.to_vec(),
            raices: l.trozo()?.to_vec(),
            servidor: l.texto()?,
            huella: l.trozo()?.to_vec(),
        })
    }
}

impl Viaja for Perfil {
    fn escribir(&self, e: &mut Escritor) {
        e.trozo(&self.ssid).u32(self.clase as u32).trozo(&self.contrasena).texto(&self.identificador);
        self.empresa.escribir(e);
        si(e, self.oculta);
        e.trozo(self.bssid.as_ref().map_or(&[], |m| &m[..])).u32(self.banda);
        si(e, self.automatica);
        e.i32(self.prioridad);
        si(e, self.mac_propia);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Perfil, Error> {
        Ok(Perfil {
            ssid: l.trozo()?.to_vec(),
            clase: Clase::de(l.u32()?)?,
            contrasena: l.trozo()?.to_vec(),
            identificador: l.texto()?,
            empresa: Empresa::leer(l)?,
            oculta: es(l)?,
            bssid: match l.trozo()? {
                [] => None,
                m => Some(m.try_into().map_err(|_| Error::FormatoInvalido)?),
            },
            banda: l.u32()?,
            automatica: es(l)?,
            prioridad: l.i32()?,
            mac_propia: es(l)?,
        })
    }
}

impl Viaja for Guardada {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.id);
        self.perfil.escribir(e);
        e.texto(&self.fallo).u64(self.ultima);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Guardada, Error> {
        Ok(Guardada { id: l.u32()?, perfil: Perfil::leer(l)?, fallo: l.texto()?, ultima: l.u64()? })
    }
}

impl Viaja for RedVista {
    fn escribir(&self, e: &mut Escritor) {
        e.trozo(&self.ssid).u32(self.clase as u32).texto(&self.seguridad).u32(self.calidad).i32(self.senal);
        e.u32(self.mhz).u32(self.ancho);
        poner_mac(e, &self.bssid);
        e.u32(self.generacion).u32(self.puntos).u32(self.guardada);
        si(e, self.conectada);
    }

    fn leer(l: &mut Lector<'_>) -> Result<RedVista, Error> {
        Ok(RedVista {
            ssid: l.trozo()?.to_vec(),
            clase: Clase::de(l.u32()?)?,
            seguridad: l.texto()?,
            calidad: l.u32()?,
            senal: l.i32()?,
            mhz: l.u32()?,
            ancho: l.u32()?,
            bssid: leer_mac(l)?,
            generacion: l.u32()?,
            puntos: l.u32()?,
            guardada: l.u32()?,
            conectada: es(l)?,
        })
    }
}

impl Viaja for Tarjeta {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.id).texto(&self.nombre).texto(&self.chip).texto(&self.controlador);
        poner_mac(e, &self.mac);
        si(e, self.lista);
        si(e, self.encendida);
        si(e, self.interruptor);
        e.u32(self.bandas);
        si(e, self.punto_acceso);
        si(e, self.monitor);
        e.texto(&self.pais).texto(&self.fallo);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Tarjeta, Error> {
        Ok(Tarjeta {
            id: l.u32()?,
            nombre: l.texto()?,
            chip: l.texto()?,
            controlador: l.texto()?,
            mac: leer_mac(l)?,
            lista: es(l)?,
            encendida: es(l)?,
            interruptor: es(l)?,
            bandas: l.u32()?,
            punto_acceso: es(l)?,
            monitor: es(l)?,
            pais: l.texto()?,
            fallo: l.texto()?,
        })
    }
}

impl Viaja for EstadoPunto {
    fn escribir(&self, e: &mut Escritor) {
        e.trozo(&self.ssid).u32(self.mhz).u32(self.ancho).u32(self.estaciones).u32(self.interfaz);
        si(e, self.esperando);
    }

    fn leer(l: &mut Lector<'_>) -> Result<EstadoPunto, Error> {
        Ok(EstadoPunto {
            ssid: l.trozo()?.to_vec(),
            mhz: l.u32()?,
            ancho: l.u32()?,
            estaciones: l.u32()?,
            interfaz: l.u32()?,
            esperando: es(l)?,
        })
    }
}

impl Viaja for Estado {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.fase as u32).trozo(&self.ssid);
        poner_mac(e, &self.bssid);
        e.u32(self.mhz).u32(self.ancho).u32(self.calidad).i32(self.senal).i32(self.ruido);
        e.u32(self.tasa_envio).u32(self.tasa_recepcion).u32(self.generacion).texto(&self.seguridad);
        e.u32(self.enlaces).u32(self.interfaz).u64(self.desde_s).texto(&self.fallo);
        si(e, self.punto.is_some());
        if let Some(p) = &self.punto {
            p.escribir(e);
        }
        e.trozo(&self.direccion).u32(self.prefijo).trozo(&self.puerta).trozo(&self.dns.concat());
        si(e, self.medida);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Estado, Error> {
        Ok(Estado {
            fase: Fase::de(l.u32()?)?,
            ssid: l.trozo()?.to_vec(),
            bssid: leer_mac(l)?,
            mhz: l.u32()?,
            ancho: l.u32()?,
            calidad: l.u32()?,
            senal: l.i32()?,
            ruido: l.i32()?,
            tasa_envio: l.u32()?,
            tasa_recepcion: l.u32()?,
            generacion: l.u32()?,
            seguridad: l.texto()?,
            enlaces: l.u32()?,
            interfaz: l.u32()?,
            desde_s: l.u64()?,
            fallo: l.texto()?,
            punto: if es(l)? { Some(EstadoPunto::leer(l)?) } else { None },
            direccion: leer_ip(l)?,
            prefijo: l.u32()?,
            puerta: leer_ip(l)?,
            dns: leer_ips(l)?,
            medida: es(l)?,
        })
    }
}

impl Viaja for PuntoAcceso {
    fn escribir(&self, e: &mut Escritor) {
        e.trozo(&self.ssid).trozo(&self.contrasena).u32(self.seguridad);
        si(e, self.oculta);
        e.u32(self.mhz).u32(self.ancho).u32(self.banda);
        si(e, self.aislar);
    }

    fn leer(l: &mut Lector<'_>) -> Result<PuntoAcceso, Error> {
        Ok(PuntoAcceso {
            ssid: l.trozo()?.to_vec(),
            contrasena: l.trozo()?.to_vec(),
            seguridad: l.u32()?,
            oculta: es(l)?,
            mhz: l.u32()?,
            ancho: l.u32()?,
            banda: l.u32()?,
            aislar: es(l)?,
        })
    }
}

impl Viaja for EstacionUnida {
    fn escribir(&self, e: &mut Escritor) {
        poner_mac(e, &self.mac);
        e.i32(self.senal).u32(self.tasa).u64(self.desde_s).u64(self.bytes_rx).u64(self.bytes_tx);
        si(e, self.autorizada);
        si(e, self.duerme);
    }

    fn leer(l: &mut Lector<'_>) -> Result<EstacionUnida, Error> {
        Ok(EstacionUnida {
            mac: leer_mac(l)?,
            senal: l.i32()?,
            tasa: l.u32()?,
            desde_s: l.u64()?,
            bytes_rx: l.u64()?,
            bytes_tx: l.u64()?,
            autorizada: es(l)?,
            duerme: es(l)?,
        })
    }
}

impl Viaja for AjustesRed {
    fn escribir(&self, e: &mut Escritor) {
        si(e, self.fija);
        e.trozo(&self.direccion).u32(self.prefijo).trozo(&self.puerta).trozo(&self.dns.concat());
        si(e, self.medida);
    }

    fn leer(l: &mut Lector<'_>) -> Result<AjustesRed, Error> {
        Ok(AjustesRed { fija: es(l)?, direccion: leer_ip(l)?, prefijo: l.u32()?, puerta: leer_ip(l)?, dns: leer_ips(l)?, medida: es(l)? })
    }
}

impl Viaja for Panel {
    fn escribir(&self, e: &mut Escritor) {
        e.u32(self.tarjetas);
        si(e, self.lista);
        si(e, self.encendida);
        e.u32(self.fase as u32).trozo(&self.ssid).u32(self.calidad);
        si(e, self.sin_direccion);
        si(e, self.punto);
        e.texto(&self.fallo);
    }

    fn leer(l: &mut Lector<'_>) -> Result<Panel, Error> {
        Ok(Panel {
            tarjetas: l.u32()?,
            lista: es(l)?,
            encendida: es(l)?,
            fase: Fase::de(l.u32()?)?,
            ssid: l.trozo()?.to_vec(),
            calidad: l.u32()?,
            sin_direccion: es(l)?,
            punto: es(l)?,
            fallo: l.texto()?,
        })
    }
}
