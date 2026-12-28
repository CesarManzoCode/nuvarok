//! Cliente del servicio `red`: cada operación del protocolo como una función,
//! sobre un canal con el servicio; más los tipos que usa quien le entrega una
//! interfaz externa (`InterfazExterna`), quien abre sockets UDP (`Socket` para
//! IPv4 de siempre, `SocketIp` para cualquiera de las dos familias) y quien usa
//! TCP (`EscuchaTcp`, `ConexionTcp`); más lo de IPv6 (direcciones, rutas,
//! configuración, orden de candidatas) y la caché de DNS compartida.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::mem::size_of;

use administrador::{bytes_de, fijar_texto, leer};
use biblioteca as nv;
use nv::canal::{Adjunto, Mensaje};
use nv::interfaz::{Instante, TipoObjeto, senales};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error};

use crate::protocolo::{
    CabeceraDatagrama, CabeceraDatagramaIp, CabeceraTcp, CabeceraTrama, CuerpoAbrirUdp, CuerpoCacheDns, CuerpoConectarTcp, CuerpoConfig6,
    CuerpoEnviar, CuerpoEscucharTcp, CuerpoLigarUdp, CuerpoOfrecer, EntradaVecino, UDP_REUSAR, CuerpoFijar, CuerpoOpcionTcp, CuerpoPing, CuerpoPingIp, CuerpoRegistrar, DireccionSocket, EntradaDireccion6,
    CuerpoReenvio, CuerpoSecreto6, EntradaDns, EntradaDnsIp, EntradaDominio, EntradaOrden, EntradaPrefijo6, EntradaRuta, EntradaRuta6, EventoRed,
    InfoConexionTcp, InfoInterfaz, InfoReenvio, InfoTcp,
    MAX_CARGA_UDP_FRAGMENTADA, MAX_DATOS_TCP, Peticion, Respuesta, accion_config6, familia, motivo, opcion_tcp, operacion, tipo_datagrama,
    tipo_tcp, tipo_trama,
};
use crate::ofrecida::{CASILLAS, EstadoMedio, Extremo, FalloAnillo};
use crate::trama6::texto_ip6;
use crate::trama::{DirIp, Ip4, Mac};

/// Por qué falló una operación: el motivo del servicio si lo hay, o el error
/// del núcleo (del canal, de la memoria…).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorRed {
    /// Un error del núcleo (el canal se cerró, venció la espera…).
    Sistema(Error),
    /// La interfaz no tiene enlace.
    SinEnlace,
    /// La interfaz no tiene dirección IPv4.
    SinDireccion,
    /// Ninguna ruta lleva al destino.
    SinRuta,
    /// El destino no contestó a ARP.
    ArpSinRespuesta,
    /// Venció el plazo del ping.
    SinRespuesta,
    /// Ya hay un socket en ese puerto.
    PuertoOcupado,
    SocketInexistente,
    InterfazInexistente,
    /// La carga no cabe en un datagrama sin fragmentar.
    DatagramaGrande,
    /// Un router dijo que el destino no se alcanza.
    Inalcanzable,
    /// La cola de la interfaz o del canal está llena.
    ColaLlena,
    /// El medio de la interfaz falló al enviar.
    FalloDeEnvio,
    /// Demasiadas interfaces, sockets o pings pendientes.
    Limite,
    /// El otro lado rechazó la conexión TCP (contestó RST al SYN).
    ConexionRechazada,
    /// El otro lado reinició la conexión TCP (RST).
    ConexionReiniciada,
    /// La conexión TCP no tuvo respuesta a tiempo (reintentos o keepalive).
    TiempoAgotado,
    /// La conexión TCP ya terminó.
    Cerrada,
    /// El socket no está en un estado que admita la operación.
    EstadoInvalido,
    /// La familia de direcciones no es ni IPv4 ni IPv6.
    FamiliaNoSoportada,
    /// Un ICMP dijo que en ese puerto del destino no hay nadie (UDP).
    PuertoInalcanzable,
    /// La interfaz no tiene IPv6 (apagado o sin dirección).
    SinIpv6,
    /// La dirección propia y la del otro extremo son de familias distintas.
    FamiliaIncompatible,
    /// Una dirección de enlace local necesita decir por qué interfaz (ámbito).
    FaltaAmbito,
    /// DHCPv6 no consiguió dirección.
    Dhcp6Fallo,
    /// No hay puertos libres.
    SinPuertos,
    /// Venció el plazo de la espera (conectar o aceptar).
    PlazoVencido,
    /// El servicio contestó algo que este cliente no entiende.
    Formato,
    /// Un motivo que esta versión del cliente no conoce.
    Otro(u32),
}

impl ErrorRed {
    pub fn nombre(&self) -> &'static str {
        match self {
            ErrorRed::Sistema(e) => e.nombre(),
            ErrorRed::SinEnlace => "SinEnlace",
            ErrorRed::SinDireccion => "SinDireccion",
            ErrorRed::SinRuta => "SinRuta",
            ErrorRed::ArpSinRespuesta => "ArpSinRespuesta",
            ErrorRed::SinRespuesta => "SinRespuesta",
            ErrorRed::PuertoOcupado => "PuertoOcupado",
            ErrorRed::SocketInexistente => "SocketInexistente",
            ErrorRed::InterfazInexistente => "InterfazInexistente",
            ErrorRed::DatagramaGrande => "DatagramaGrande",
            ErrorRed::Inalcanzable => "Inalcanzable",
            ErrorRed::ColaLlena => "ColaLlena",
            ErrorRed::FalloDeEnvio => "FalloDeEnvio",
            ErrorRed::Limite => "Limite",
            ErrorRed::ConexionRechazada => "ConexionRechazada",
            ErrorRed::ConexionReiniciada => "ConexionReiniciada",
            ErrorRed::TiempoAgotado => "TiempoAgotado",
            ErrorRed::Cerrada => "Cerrada",
            ErrorRed::EstadoInvalido => "EstadoInvalido",
            ErrorRed::FamiliaNoSoportada => "FamiliaNoSoportada",
            ErrorRed::PuertoInalcanzable => "PuertoInalcanzable",
            ErrorRed::SinIpv6 => "SinIpv6",
            ErrorRed::FamiliaIncompatible => "FamiliaIncompatible",
            ErrorRed::FaltaAmbito => "FaltaAmbito",
            ErrorRed::Dhcp6Fallo => "Dhcp6Fallo",
            ErrorRed::SinPuertos => "SinPuertos",
            ErrorRed::PlazoVencido => "PlazoVencido",
            ErrorRed::Formato => "Formato",
            ErrorRed::Otro(_) => "Otro",
        }
    }

    /// El motivo del servicio (`protocolo::motivo`) como error.
    pub fn desde_motivo(m: u32) -> ErrorRed {
        match m {
            motivo::SIN_ENLACE => ErrorRed::SinEnlace,
            motivo::SIN_DIRECCION => ErrorRed::SinDireccion,
            motivo::SIN_RUTA => ErrorRed::SinRuta,
            motivo::ARP_SIN_RESPUESTA => ErrorRed::ArpSinRespuesta,
            motivo::SIN_RESPUESTA => ErrorRed::SinRespuesta,
            motivo::PUERTO_OCUPADO => ErrorRed::PuertoOcupado,
            motivo::SOCKET_INEXISTENTE => ErrorRed::SocketInexistente,
            motivo::INTERFAZ_INEXISTENTE => ErrorRed::InterfazInexistente,
            motivo::DATAGRAMA_GRANDE => ErrorRed::DatagramaGrande,
            motivo::INALCANZABLE => ErrorRed::Inalcanzable,
            motivo::COLA_LLENA => ErrorRed::ColaLlena,
            motivo::FALLO_DE_ENVIO => ErrorRed::FalloDeEnvio,
            motivo::LIMITE => ErrorRed::Limite,
            motivo::CONEXION_RECHAZADA => ErrorRed::ConexionRechazada,
            motivo::CONEXION_REINICIADA => ErrorRed::ConexionReiniciada,
            motivo::TIEMPO_AGOTADO => ErrorRed::TiempoAgotado,
            motivo::CERRADA => ErrorRed::Cerrada,
            motivo::ESTADO_INVALIDO => ErrorRed::EstadoInvalido,
            motivo::FAMILIA_NO_SOPORTADA => ErrorRed::FamiliaNoSoportada,
            motivo::SIN_PUERTOS => ErrorRed::SinPuertos,
            motivo::PLAZO_VENCIDO => ErrorRed::PlazoVencido,
            motivo::PUERTO_INALCANZABLE => ErrorRed::PuertoInalcanzable,
            motivo::SIN_IPV6 => ErrorRed::SinIpv6,
            motivo::FAMILIA_INCOMPATIBLE => ErrorRed::FamiliaIncompatible,
            motivo::FALTA_AMBITO => ErrorRed::FaltaAmbito,
            motivo::DHCP6_FALLO => ErrorRed::Dhcp6Fallo,
            otro => ErrorRed::Otro(otro),
        }
    }
}

impl From<Error> for ErrorRed {
    fn from(e: Error) -> ErrorRed {
        ErrorRed::Sistema(e)
    }
}

impl fmt::Display for ErrorRed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorRed::Sistema(e) => write!(f, "{} ({:?})", e.nombre(), e),
            ErrorRed::Otro(m) => write!(f, "motivo {} desconocido", m),
            otro => f.write_str(otro.nombre()),
        }
    }
}

/// Una dirección IPv4 como texto (`192.168.1.2`).
pub fn texto_ip(ip: &Ip4) -> String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

/// Una dirección Ethernet como texto (`02:00:5e:00:00:01`).
pub fn texto_mac(mac: &Mac) -> String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5])
}

/// Dirección fija de una interfaz (`Cliente::fijar`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ConfigFija {
    pub direccion: Ip4,
    pub mascara: Ip4,
    /// `[0; 4]` si no hay puerta de enlace.
    pub puerta: Ip4,
    /// Servidores DNS; los `[0; 4]` no cuentan.
    pub dns: [Ip4; 3],
}

/// Qué pedir en un ping.
#[derive(Clone, Copy, Debug)]
pub struct OpcionesPing {
    /// Cuánto se espera el eco.
    pub plazo: Duracion,
    pub identificador: u16,
    pub secuencia: u16,
    /// Bytes de carga del eco.
    pub largo: u16,
}

impl Default for OpcionesPing {
    fn default() -> OpcionesPing {
        OpcionesPing { plazo: Duracion::desde_s(2), identificador: 0x4e56, secuencia: 1, largo: 32 }
    }
}

/// El eco que volvió.
#[derive(Clone, Copy, Debug)]
pub struct RespuestaPing {
    /// Tiempo entre enviar la solicitud y recibir la respuesta.
    pub ida_y_vuelta: Duracion,
    /// TTL del paquete de respuesta.
    pub ttl: u8,
    /// Bytes de carga del eco.
    pub bytes: u16,
}

/// El eco que volvió de un ping de cualquiera de las dos familias.
#[derive(Clone, Copy, Debug)]
pub struct RespuestaPingIp {
    pub ida_y_vuelta: Duracion,
    /// TTL o límite de saltos del paquete de respuesta.
    pub limite: u8,
    /// Bytes de carga del eco.
    pub bytes: u16,
    /// Quién contestó.
    pub de: Option<DirIp>,
}

/// Una dirección candidata en el orden en que conviene intentarla (RFC 6724).
#[derive(Clone, Copy, Debug)]
pub struct Candidata {
    pub destino: DirSocket,
    /// La dirección propia con que se saldría.
    pub origen: DirIp,
    /// El lugar que tenía en la lista que se pidió.
    pub posicion: usize,
}

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta (los pings suman su propio plazo).
    pub espera: Duracion,
}

fn quitar_respuesta(mensaje: &Mensaje) -> Result<Respuesta, ErrorRed> {
    leer::<Respuesta>(&mensaje.datos).map_err(|_| ErrorRed::Formato)
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: Duracion::desde_s(5) }
    }

    /// Hace una operación: la petición, su cuerpo y, si hay, una manija de
    /// canal (copia). Devuelve la respuesta y el mensaje entero (la respuesta
    /// va al principio de `datos`).
    fn llamar(
        &self,
        peticion: &Peticion,
        cuerpo: &[u8],
        adjunta: Option<&Canal>,
        extra: Duracion,
    ) -> Result<(Respuesta, Mensaje), ErrorRed> {
        let mut bytes = Vec::with_capacity(size_of::<Peticion>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(peticion));
        bytes.extend_from_slice(cuerpo);
        let plazo = plazo_en(self.espera.suma_saturada(extra));
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(&bytes, &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(&bytes, plazo)?,
        };
        let respuesta = quitar_respuesta(&mensaje)?;
        if respuesta.estado != 0 {
            if respuesta.motivo != motivo::NINGUNO {
                return Err(ErrorRed::desde_motivo(respuesta.motivo));
            }
            return Err(match nv::interfaz::resultado(i64::from(respuesta.estado)) {
                Ok(_) => ErrorRed::Formato,
                Err(e) => ErrorRed::Sistema(e),
            });
        }
        Ok((respuesta, mensaje))
    }

    fn simple(&self, operacion: u32, interfaz: u32, socket: u32, valor: u32) -> Result<Respuesta, ErrorRed> {
        let p = Peticion { operacion, interfaz, socket, valor };
        Ok(self.llamar(&p, &[], None, Duracion::CERO)?.0)
    }

    /// Todas las interfaces.
    pub fn interfaces(&self) -> Result<Vec<InfoInterfaz>, ErrorRed> {
        let mut lista: Vec<InfoInterfaz> = Vec::new();
        loop {
            let p = Peticion { operacion: operacion::INTERFACES, valor: lista.len() as u32, ..Peticion::default() };
            let (r, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
            let cuerpo = &m.datos[size_of::<Respuesta>()..];
            let cantidad = r.cantidad as usize;
            if cuerpo.len() < cantidad * size_of::<InfoInterfaz>() {
                return Err(ErrorRed::Formato);
            }
            for k in 0..cantidad {
                lista.push(leer::<InfoInterfaz>(&cuerpo[k * size_of::<InfoInterfaz>()..]).map_err(|_| ErrorRed::Formato)?);
            }
            if cantidad == 0 || lista.len() >= r.total as usize {
                return Ok(lista);
            }
        }
    }

    /// Una interfaz por su nombre (`ethernet0`, `rndis0`…).
    pub fn interfaz(&self, nombre: &str) -> Result<Option<InfoInterfaz>, ErrorRed> {
        Ok(self.interfaces()?.into_iter().find(|i| i.nombre() == nombre))
    }

    /// El texto de detalle de una interfaz: chip, versión, registros,
    /// anillos, interrupción, contadores y el diario de su arranque.
    pub fn detalle(&self, interfaz: u32) -> Result<String, ErrorRed> {
        let p = Peticion { operacion: operacion::DETALLE, interfaz, ..Peticion::default() };
        let (_, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        Ok(String::from_utf8_lossy(&m.datos[size_of::<Respuesta>()..]).into_owned())
    }

    /// Si el servicio oye los eventos de energía (`suscrito`) y cuántas veces los
    /// recibió y volvió a tomar la Ethernet integrada.
    pub fn energia(&self) -> Result<nv::energia::InformeEnergia, ErrorRed> {
        let p = Peticion { operacion: operacion::ENERGIA, ..Peticion::default() };
        let (_, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let cuerpo = m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?;
        nv::energia::InformeEnergia::desde_bytes(cuerpo).ok_or(ErrorRed::Formato)
    }

    /// Le entrega al servicio una interfaz que maneja quien llama. Devuelve
    /// el extremo del canal de tramas (ver `protocolo`, «Protocolo de
    /// tramas»). Hasta que se informe el enlace (`informar_enlace`), la
    /// interfaz cuenta como sin enlace.
    pub fn registrar_externa(&self, nombre: &str, mac: Mac, mtu: u16) -> Result<InterfazExterna, ErrorRed> {
        let (nuestro, suyo) = Canal::crear()?;
        let mut cuerpo = CuerpoRegistrar { mac, mtu, ..CuerpoRegistrar::default() };
        fijar_texto(&mut cuerpo.nombre, nombre);
        let p = Peticion { operacion: operacion::REGISTRAR, ..Peticion::default() };
        let (r, _) = self.llamar(&p, bytes_de(&cuerpo), Some(&suyo), Duracion::CERO)?;
        Ok(InterfazExterna { id: r.a as u32, canal: nuestro })
    }

    /// Ofrece una interfaz cuyas tramas pasan por anillos en memoria compartida. Existe
    /// mientras viva lo que devuelve; empieza sin enlace.
    pub fn ofrecer(&self, o: &Oferta) -> Result<InterfazOfrecida, ErrorRed> {
        let casillas = if o.casillas == 0 { CASILLAS } else { o.casillas };
        let mut cuerpo = CuerpoOfrecer { mac: o.mac, mtu: o.mtu, metrica: o.metrica, casillas, ..CuerpoOfrecer::default() };
        fijar_texto(&mut cuerpo.nombre, o.nombre);
        fijar_texto(&mut cuerpo.controlador, o.controlador);
        fijar_texto(&mut cuerpo.chip, o.chip);
        let p = Peticion { operacion: operacion::OFRECER, ..Peticion::default() };
        let (r, mut m) = self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        let (Some(eventos), Some(memoria)) = (m.manijas.pop(), m.manijas.pop()) else { return Err(ErrorRed::Formato) };
        if eventos.tipo != Some(TipoObjeto::ParEventos) || memoria.tipo != Some(TipoObjeto::Memoria) {
            return Err(ErrorRed::Sistema(Error::TipoIncorrecto));
        }
        let memoria = nv::Memoria::desde_manija(memoria.manija);
        let extremo = Extremo::del_proveedor(&memoria, nv::ParEventos::desde_manija(eventos.manija), o.mtu, r.b as u32)?;
        Ok(InterfazOfrecida { id: r.a as u32, extremo, estado: EstadoMedio { mac: o.mac, ..EstadoMedio::default() } })
    }

    /// Abre un socket UDP en `puerto` (0 = uno libre). Con `interfaz` ≠ 0 solo
    /// recibe lo que llega por esa interfaz y envía por ella.
    pub fn abrir_udp(&self, puerto: u16, interfaz: u32) -> Result<Socket, ErrorRed> {
        let p = Peticion { operacion: operacion::ABRIR_UDP, interfaz, valor: u32::from(puerto), ..Peticion::default() };
        let (r, mut m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let recibida = m.manijas.pop().ok_or(ErrorRed::Formato)?;
        if recibida.tipo != Some(nv::interfaz::TipoObjeto::Canal) {
            return Err(ErrorRed::Sistema(Error::TipoIncorrecto));
        }
        Ok(Socket { id: r.a as u32, puerto: r.b as u16, canal: Canal::desde_manija(recibida.manija) })
    }

    /// Envía un datagrama por el servicio y espera su resultado: a diferencia
    /// de `Socket::enviar_a`, dice por qué no salió.
    pub fn enviar_udp(&self, socket: &Socket, destino: Ip4, puerto: u16, datos: &[u8]) -> Result<(), ErrorRed> {
        if datos.len() > MAX_CARGA_UDP_FRAGMENTADA {
            return Err(ErrorRed::DatagramaGrande);
        }
        let p = Peticion { operacion: operacion::ENVIAR_UDP, socket: socket.id, ..Peticion::default() };
        let cuerpo = CuerpoEnviar { direccion: destino, puerto, _relleno: 0 };
        let mut bytes = Vec::with_capacity(size_of::<CuerpoEnviar>() + datos.len());
        bytes.extend_from_slice(bytes_de(&cuerpo));
        bytes.extend_from_slice(datos);
        self.llamar(&p, &bytes, None, Duracion::CERO)?;
        Ok(())
    }

    /// Cierra un socket y libera su puerto antes de volver.
    pub fn cerrar_udp(&self, socket: Socket) -> Result<(), ErrorRed> {
        self.simple(operacion::CERRAR_UDP, 0, socket.id, 0)?;
        Ok(())
    }

    /// Un eco ICMP a `destino`: espera hasta `opciones.plazo`.
    pub fn ping(&self, destino: Ip4, opciones: &OpcionesPing) -> Result<RespuestaPing, ErrorRed> {
        let p = Peticion { operacion: operacion::PING, ..Peticion::default() };
        let cuerpo = CuerpoPing {
            direccion: destino,
            plazo_ms: opciones.plazo.como_ms().min(u64::from(u32::MAX)) as u32,
            identificador: opciones.identificador,
            secuencia: opciones.secuencia,
            largo: opciones.largo,
            _relleno: 0,
        };
        let (r, _) = self.llamar(&p, bytes_de(&cuerpo), None, opciones.plazo)?;
        Ok(RespuestaPing {
            ida_y_vuelta: Duracion::desde_ns(r.a),
            ttl: (r.b & 0xff) as u8,
            bytes: ((r.b >> 16) & 0xffff) as u16,
        })
    }

    /// Descarta la dirección de la interfaz y la vuelve a pedir por DHCP.
    pub fn dhcp(&self, interfaz: u32) -> Result<(), ErrorRed> {
        self.simple(operacion::DHCP, interfaz, 0, 0)?;
        Ok(())
    }

    /// La métrica de las rutas de la interfaz: a igual prefijo gana la menor. Con
    /// 0 vuelve a la de su tipo.
    pub fn metrica(&self, interfaz: u32, metrica: u32) -> Result<(), ErrorRed> {
        self.simple(operacion::METRICA, interfaz, 0, metrica)?;
        Ok(())
    }

    /// Le pone a la interfaz una dirección fija (y deja el DHCP).
    pub fn fijar(&self, interfaz: u32, config: &ConfigFija) -> Result<(), ErrorRed> {
        let cuerpo = CuerpoFijar { direccion: config.direccion, mascara: config.mascara, puerta: config.puerta, dns: config.dns };
        let p = Peticion { operacion: operacion::FIJAR, interfaz, ..Peticion::default() };
        self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        Ok(())
    }

    /// Comparte la conexión con los vecinos de una interfaz ofrecida (o deja de
    /// hacerlo). Devuelve la dirección que le quedó.
    pub fn compartir(&self, interfaz: u32, si: bool) -> Result<Ip4, ErrorRed> {
        let p = Peticion { operacion: operacion::COMPARTIR, interfaz, valor: u32::from(si), ..Peticion::default() };
        let (r, _) = self.llamar(&p, &[], None, Duracion::CERO)?;
        Ok((r.a as u32).to_be_bytes())
    }

    /// Los servidores DNS de una interfaz en lugar de los de su red; vacío: los de
    /// la red.
    pub fn fijar_dns(&self, interfaz: u32, dns: &[Ip4]) -> Result<(), ErrorRed> {
        let mut cuerpo = CuerpoFijar::default();
        for (lugar, d) in cuerpo.dns.iter_mut().zip(dns) {
            *lugar = *d;
        }
        let p = Peticion { operacion: operacion::FIJAR_DNS, interfaz, ..Peticion::default() };
        self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        Ok(())
    }

    /// Quita la dirección fija y vuelve a pedirla por DHCP.
    pub fn quitar_fija(&self, interfaz: u32) -> Result<(), ErrorRed> {
        self.fijar(interfaz, &ConfigFija::default())
    }

    /// La tabla de rutas.
    pub fn rutas(&self) -> Result<Vec<EntradaRuta>, ErrorRed> {
        let p = Peticion { operacion: operacion::RUTAS, ..Peticion::default() };
        let (r, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let cuerpo = &m.datos[size_of::<Respuesta>()..];
        let mut rutas = Vec::new();
        for k in 0..r.cantidad as usize {
            let desde = k * size_of::<EntradaRuta>();
            if cuerpo.len() < desde + size_of::<EntradaRuta>() {
                return Err(ErrorRed::Formato);
            }
            rutas.push(leer::<EntradaRuta>(&cuerpo[desde..]).map_err(|_| ErrorRed::Formato)?);
        }
        Ok(rutas)
    }

    /// Los servidores DNS recibidos, en el orden en que se consultan (primero
    /// los de la interfaz de la mejor ruta por defecto).
    pub fn dns(&self) -> Result<Vec<EntradaDns>, ErrorRed> {
        let p = Peticion { operacion: operacion::DNS, ..Peticion::default() };
        let (r, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let cuerpo = &m.datos[size_of::<Respuesta>()..];
        let mut lista = Vec::new();
        for k in 0..r.cantidad as usize {
            let desde = k * size_of::<EntradaDns>();
            if cuerpo.len() < desde + size_of::<EntradaDns>() {
                return Err(ErrorRed::Formato);
            }
            lista.push(leer::<EntradaDns>(&cuerpo[desde..]).map_err(|_| ErrorRed::Formato)?);
        }
        Ok(lista)
    }

    // --- IPv6 y las dos familias ---------------------------------------------------------------------

    /// Abre un socket UDP de la familia pedida (`familia::IPV4`, `familia::IPV6` o 0 = las dos)
    /// en `puerto` (0 = uno libre). Con `interfaz` ≠ 0 se liga a esa interfaz.
    pub fn abrir_udp_ip(&self, puerto: u16, interfaz: u32, familia: u32) -> Result<SocketIp, ErrorRed> {
        let cuerpo = CuerpoAbrirUdp { familia, _relleno: 0 };
        let p = Peticion { operacion: operacion::ABRIR_UDP_IP, interfaz, valor: u32::from(puerto), ..Peticion::default() };
        let (r, mut m) = self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        let canal = Self::canal_de_respuesta(&mut m)?;
        Ok(SocketIp { id: r.a as u32, puerto: r.b as u16, canal })
    }

    /// Abre un socket UDP ligado a `local` (dirección en 0 = cualquiera, puerto 0 =
    /// uno libre; familia como `abrir_udp_ip`). `reusar` comparte el puerto.
    pub fn abrir_udp_en(&self, local: DireccionSocket, interfaz: u32, reusar: bool) -> Result<SocketIp, ErrorRed> {
        let cuerpo = CuerpoLigarUdp { local, banderas: if reusar { UDP_REUSAR } else { 0 }, _relleno: 0 };
        let p = Peticion { operacion: operacion::ABRIR_UDP_EN, interfaz, ..Peticion::default() };
        let (r, mut m) = self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        let canal = Self::canal_de_respuesta(&mut m)?;
        Ok(SocketIp { id: r.a as u32, puerto: r.b as u16, canal })
    }

    /// El socket entra al grupo de multidifusión (o sale) por `interfaz` (0 = la
    /// elige el servicio).
    pub fn grupo_udp(&self, socket: &SocketIp, grupo: DireccionSocket, interfaz: u32, entra: bool) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::GRUPO_UDP, interfaz, socket: socket.id, valor: u32::from(entra) };
        self.llamar(&p, bytes_de(&grupo), None, Duracion::CERO)?;
        Ok(())
    }

    /// Los vecinos (ARP y NDP) de todas las interfaces.
    pub fn vecinos(&self) -> Result<Vec<EntradaVecino>, ErrorRed> {
        self.lista(operacion::VECINOS, 0)
    }

    /// Un eco ICMP o ICMPv6 a `destino` (el puerto no cuenta; una dirección de enlace local lleva
    /// su ámbito). `interfaz` ≠ 0 fuerza la interfaz de salida.
    pub fn ping_ip(&self, destino: DirSocket, interfaz: u32, opciones: &OpcionesPing) -> Result<RespuestaPingIp, ErrorRed> {
        let cuerpo = CuerpoPingIp {
            destino: destino.a_protocolo(),
            plazo_ms: opciones.plazo.como_ms().min(u64::from(u32::MAX)) as u32,
            identificador: opciones.identificador,
            secuencia: opciones.secuencia,
            largo: opciones.largo,
            _relleno: 0,
            limite: 0,
        };
        let p = Peticion { operacion: operacion::PING_IP, interfaz, ..Peticion::default() };
        let (r, m) = self.llamar(&p, bytes_de(&cuerpo), None, opciones.plazo)?;
        let de = m
            .datos
            .get(size_of::<Respuesta>()..)
            .and_then(|c| leer::<DireccionSocket>(c).ok())
            .and_then(|d| d.dir_ip());
        Ok(RespuestaPingIp { ida_y_vuelta: Duracion::desde_ns(r.a), limite: (r.b & 0xff) as u8, bytes: ((r.b >> 16) & 0xffff) as u16, de })
    }

    fn lista<T: administrador::Plano>(&self, operacion: u32, interfaz: u32) -> Result<Vec<T>, ErrorRed> {
        let p = Peticion { operacion, interfaz, ..Peticion::default() };
        let (r, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let cuerpo = m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?;
        let mut lista = Vec::new();
        for k in 0..r.cantidad as usize {
            let desde = k * size_of::<T>();
            if cuerpo.len() < desde + size_of::<T>() {
                return Err(ErrorRed::Formato);
            }
            lista.push(leer::<T>(&cuerpo[desde..]).map_err(|_| ErrorRed::Formato)?);
        }
        Ok(lista)
    }

    /// Las direcciones IPv6 de una interfaz (0 = todas), de cualquier estado.
    pub fn direcciones6(&self, interfaz: u32) -> Result<Vec<EntradaDireccion6>, ErrorRed> {
        self.lista(operacion::DIRECCIONES6, interfaz)
    }

    /// La tabla de rutas de IPv6.
    pub fn rutas6(&self) -> Result<Vec<EntradaRuta6>, ErrorRed> {
        self.lista(operacion::RUTAS6, 0)
    }

    /// Los servidores DNS de las dos familias, en el orden en que se consultan.
    pub fn dns_ip(&self) -> Result<Vec<EntradaDnsIp>, ErrorRed> {
        self.lista(operacion::DNS_IP, 0)
    }

    /// La lista de búsqueda de dominios (DHCP, DHCPv6 y anuncios de router), en el orden en que se prueban.
    pub fn dominios(&self) -> Result<Vec<EntradaDominio>, ErrorRed> {
        self.lista(operacion::DOMINIOS, 0)
    }

    /// Los servidores NTP que dio DHCP (opción 42), sin repetir.
    pub fn servidores_ntp(&self) -> Result<Vec<EntradaDns>, ErrorRed> {
        self.lista(operacion::SERVIDORES_NTP, 0)
    }

    /// Los prefijos que DHCPv6 delegó a una interfaz (0 = todas).
    pub fn prefijos6(&self, interfaz: u32) -> Result<Vec<EntradaPrefijo6>, ErrorRed> {
        self.lista(operacion::PREFIJOS6, interfaz)
    }

    /// Si el servicio reenvía paquetes entre interfaces y cuántos reenvió o descartó.
    pub fn reenvio(&self) -> Result<InfoReenvio, ErrorRed> {
        let p = Peticion { operacion: operacion::REENVIO, valor: 0, ..Peticion::default() };
        let (_, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        leer::<InfoReenvio>(m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?).map_err(|_| ErrorRed::Formato)
    }

    /// Enciende o apaga el reenvío de paquetes (apagado por omisión) de IPv4 y de IPv6. Solo lo puede
    /// hacer la conexión con la que arrancó el servicio; otra recibe `SinDerechos`.
    pub fn fijar_reenvio(&self, ipv4: bool, ipv6: bool) -> Result<InfoReenvio, ErrorRed> {
        let cuerpo = CuerpoReenvio { ipv4: u32::from(ipv4), ipv6: u32::from(ipv6) };
        let p = Peticion { operacion: operacion::REENVIO, valor: 1, ..Peticion::default() };
        let (_, m) = self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        leer::<InfoReenvio>(m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?).map_err(|_| ErrorRed::Formato)
    }

    /// El secreto con el que el servicio forma los identificadores de interfaz de IPv6 (RFC 7217) y si
    /// se lo entregó quien lo arrancó (`true`) o lo generó él (`false`). Quien lo arranca lo pide para
    /// guardarlo y entregarlo en el próximo arranque. Solo la conexión con la que arrancó el servicio.
    pub fn secreto6(&self) -> Result<([u8; 16], bool), ErrorRed> {
        let p = Peticion { operacion: operacion::SECRETO6, valor: 0, ..Peticion::default() };
        let (r, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        let c = leer::<CuerpoSecreto6>(m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?).map_err(|_| ErrorRed::Formato)?;
        Ok((c.secreto, r.a != 0))
    }

    /// Le entrega al servicio el secreto de los identificadores de IPv6. Las direcciones que ya había
    /// formado con otro secreto se rehacen. Solo la conexión con la que arrancó el servicio.
    pub fn fijar_secreto6(&self, secreto: [u8; 16]) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::SECRETO6, valor: 1, ..Peticion::default() };
        self.llamar(&p, bytes_de(&CuerpoSecreto6 { secreto }), None, Duracion::CERO)?;
        Ok(())
    }

    /// Pide (o deja de pedir) a DHCPv6 un prefijo delegado en la interfaz.
    pub fn pedir_prefijo6(&self, interfaz: u32, pedir: bool) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::PEDIR_PREFIJO, u32::from(pedir), [0; 16], 0)
    }

    /// Ofrece o no la confirmación rápida (Rapid Commit) en los `SOLICIT` de DHCPv6 de la interfaz.
    pub fn rapid_commit6(&self, interfaz: u32, ofrecer: bool) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::RAPID_COMMIT, u32::from(ofrecer), [0; 16], 0)
    }

    /// Una orden de configuración de IPv6 (`protocolo::accion_config6`).
    pub fn config6(&self, interfaz: u32, accion: u32, a: u32, direccion: [u8; 16], largo: u32) -> Result<(), ErrorRed> {
        let cuerpo = CuerpoConfig6 { accion, a, direccion, largo, _relleno: 0 };
        let p = Peticion { operacion: operacion::CONFIG6, interfaz, ..Peticion::default() };
        self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        Ok(())
    }

    /// Quita lo aprendido por la red en la interfaz y rehace DAD, anuncios de router y DHCPv6.
    pub fn reiniciar6(&self, interfaz: u32) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::REINICIAR, 0, [0; 16], 0)
    }

    /// Enciende o apaga IPv6 en la interfaz.
    pub fn activar6(&self, interfaz: u32, activo: bool) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::ACTIVAR, u32::from(activo), [0; 16], 0)
    }

    /// Activa o quita las direcciones temporales de privacidad.
    pub fn privacidad6(&self, interfaz: u32, activa: bool) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::PRIVACIDAD, u32::from(activa), [0; 16], 0)
    }

    /// Le pone a la interfaz una dirección IPv6 fija con su largo de prefijo.
    pub fn fijar_direccion6(&self, interfaz: u32, direccion: [u8; 16], largo: u8) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::FIJAR_DIRECCION, 0, direccion, u32::from(largo))
    }

    pub fn quitar_direccion6(&self, interfaz: u32, direccion: [u8; 16]) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::QUITAR_DIRECCION, 0, direccion, 0)
    }

    /// Un router por defecto fijo (dirección de enlace local) con su vigencia en segundos.
    pub fn fijar_puerta6(&self, interfaz: u32, router: [u8; 16], vigencia_s: u32) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::FIJAR_PUERTA, vigencia_s, router, 0)
    }

    /// Usa DHCPv6 aunque el router no lo pida (o vuelve a lo que diga el router).
    pub fn forzar_dhcp6(&self, interfaz: u32, forzar: bool) -> Result<(), ErrorRed> {
        self.config6(interfaz, accion_config6::FORZAR_DHCP6, u32::from(forzar), [0; 16], 0)
    }

    /// Ordena direcciones candidatas de un mismo nombre según RFC 6724 (la mejor primero) y deja
    /// fuera las que no tienen cómo salir.
    pub fn ordenar_direcciones(&self, candidatas: &[DirSocket]) -> Result<Vec<Candidata>, ErrorRed> {
        let candidatas = &candidatas[..candidatas.len().min(64)];
        let mut cuerpo = Vec::with_capacity(candidatas.len() * size_of::<DireccionSocket>());
        for c in candidatas {
            cuerpo.extend_from_slice(bytes_de(&c.a_protocolo()));
        }
        let p = Peticion { operacion: operacion::ORDENAR_DIRECCIONES, valor: candidatas.len() as u32, ..Peticion::default() };
        let (r, m) = self.llamar(&p, &cuerpo, None, Duracion::CERO)?;
        let datos = m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?;
        let mut orden = Vec::new();
        for k in 0..r.cantidad as usize {
            let desde = k * size_of::<EntradaOrden>();
            if datos.len() < desde + size_of::<EntradaOrden>() {
                return Err(ErrorRed::Formato);
            }
            let e = leer::<EntradaOrden>(&datos[desde..]).map_err(|_| ErrorRed::Formato)?;
            let destino = DirSocket::desde_protocolo(&e.destino).ok_or(ErrorRed::Formato)?;
            let origen = match destino.ip {
                DirIp::V4(_) => DirIp::V4([e.origen[0], e.origen[1], e.origen[2], e.origen[3]]),
                DirIp::V6(_) => DirIp::V6(e.origen),
            };
            orden.push(Candidata { destino, origen, posicion: e.posicion as usize });
        }
        Ok(orden)
    }

    // --- Caché de DNS compartida ------------------------------------------------------------------

    /// Lo que se guardó en la caché compartida para `nombre` y `tipo` (con los segundos de vida
    /// que le quedan), si está y no venció.
    pub fn cache_dns_buscar(&self, tipo: u32, nombre: &str) -> Result<Option<(Vec<u8>, u32)>, ErrorRed> {
        let p = Peticion { operacion: operacion::CACHE_DNS_BUSCAR, valor: tipo, ..Peticion::default() };
        let (r, m) = self.llamar(&p, nombre.as_bytes(), None, Duracion::CERO)?;
        if r.cantidad == 0 {
            return Ok(None);
        }
        let valor = m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?.to_vec();
        Ok(Some((valor, r.a.min(u64::from(u32::MAX)) as u32)))
    }

    /// Guarda en la caché compartida lo resuelto de `nombre` y `tipo` por `vida_s` segundos (el
    /// servicio acota la vida; 0 borra la entrada).
    pub fn cache_dns_guardar(&self, tipo: u32, nombre: &str, valor: &[u8], vida_s: u32) -> Result<(), ErrorRed> {
        let cab = CuerpoCacheDns { vida_s, largo_nombre: nombre.len() as u32 };
        let mut cuerpo = Vec::with_capacity(size_of::<CuerpoCacheDns>() + nombre.len() + valor.len());
        cuerpo.extend_from_slice(bytes_de(&cab));
        cuerpo.extend_from_slice(nombre.as_bytes());
        cuerpo.extend_from_slice(valor);
        let p = Peticion { operacion: operacion::CACHE_DNS_GUARDAR, valor: tipo, ..Peticion::default() };
        self.llamar(&p, &cuerpo, None, Duracion::CERO)?;
        Ok(())
    }

    /// Vacía la caché de DNS compartida.
    pub fn cache_dns_limpiar(&self) -> Result<(), ErrorRed> {
        self.simple(operacion::CACHE_DNS_LIMPIAR, 0, 0, 0)?;
        Ok(())
    }

    // --- TCP ---------------------------------------------------------------------------------------

    fn canal_de_respuesta(m: &mut Mensaje) -> Result<Canal, ErrorRed> {
        let recibida = m.manijas.pop().ok_or(ErrorRed::Formato)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(ErrorRed::Sistema(Error::TipoIncorrecto));
        }
        Ok(Canal::desde_manija(recibida.manija))
    }

    /// Abre un puerto TCP que escucha. `local.ip` en `0.0.0.0` = cualquier
    /// dirección propia; `puerto` 0 = uno libre. `cola` = conexiones que
    /// esperan ser aceptadas como mucho (0 = 128). `opciones` son
    /// `protocolo::opciones_tcp::*` que heredan las conexiones aceptadas.
    pub fn escuchar_tcp(&self, local: DirSocket, cola: u32, opciones: u32) -> Result<EscuchaTcp, ErrorRed> {
        let cuerpo = CuerpoEscucharTcp { local: local.a_protocolo(), cola, opciones };
        let p = Peticion { operacion: operacion::ESCUCHAR_TCP, ..Peticion::default() };
        let (r, mut m) = self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        let canal = Self::canal_de_respuesta(&mut m)?;
        let mut dir = local;
        dir.puerto = r.b as u16;
        Ok(EscuchaTcp { id: r.a as u32, local: dir, canal })
    }

    fn conexion_de_respuesta(r: &Respuesta, mut m: Mensaje) -> Result<ConexionTcp, ErrorRed> {
        let canal = Self::canal_de_respuesta(&mut m)?;
        let info = leer::<InfoConexionTcp>(m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?).map_err(|_| ErrorRed::Formato)?;
        Ok(ConexionTcp {
            id: r.a as u32,
            canal,
            local: DirSocket::desde_protocolo(&info.local).ok_or(ErrorRed::Formato)?,
            remoto: DirSocket::desde_protocolo(&info.remoto).ok_or(ErrorRed::Formato)?,
            pendiente: Vec::new(),
            desde: 0,
            fin: false,
            terminal: None,
        })
    }

    /// Acepta una conexión del puerto que escucha. `espera` = cuánto espera
    /// una conexión (`Duracion::CERO` = solo si ya hay una, `Duracion::MAXIMA`
    /// = sin límite). El servicio sigue atendiendo a todos mientras tanto.
    pub fn aceptar(&self, escucha: &EscuchaTcp, espera: Duracion) -> Result<ConexionTcp, ErrorRed> {
        let p = Peticion { operacion: operacion::ACEPTAR_TCP, socket: escucha.id, valor: plazo_ms(espera), ..Peticion::default() };
        let (r, m) = self.llamar(&p, &[], None, espera)?;
        Self::conexion_de_respuesta(&r, m)
    }

    /// Abre una conexión TCP a `remoto`. `local` (con todo en 0 si no importa)
    /// fija dirección y puerto propios; `opciones` son `protocolo::opciones_tcp::*`.
    /// Espera hasta `plazo` a que se establezca (`Duracion::CERO` = lo que decide el
    /// servicio, 2 minutos; `Duracion::MAXIMA` = sin límite).
    pub fn conectar_tcp(&self, remoto: DirSocket, local: Option<DirSocket>, opciones: u32, plazo: Duracion) -> Result<ConexionTcp, ErrorRed> {
        let cuerpo = CuerpoConectarTcp {
            remoto: remoto.a_protocolo(),
            local: local.map_or_else(DireccionSocket::ninguna, |l| l.a_protocolo()),
            opciones,
            _relleno: 0,
        };
        let p = Peticion { operacion: operacion::CONECTAR_TCP, valor: if plazo == Duracion::CERO { 0 } else { plazo_ms(plazo).max(1) }, ..Peticion::default() };
        let (r, m) = self.llamar(&p, bytes_de(&cuerpo), None, if plazo == Duracion::CERO { Duracion::desde_s(125) } else { plazo })?;
        Self::conexion_de_respuesta(&r, m)
    }

    /// Lo que el servicio sabe de una conexión o de un puerto que escucha:
    /// estado, direcciones, ventanas, RTT, retransmisiones, contadores.
    pub fn estado_tcp(&self, id: u32) -> Result<InfoTcp, ErrorRed> {
        let p = Peticion { operacion: operacion::ESTADO_TCP, socket: id, ..Peticion::default() };
        let (_, m) = self.llamar(&p, &[], None, Duracion::CERO)?;
        leer::<InfoTcp>(m.datos.get(size_of::<Respuesta>()..).ok_or(ErrorRed::Formato)?).map_err(|_| ErrorRed::Formato)
    }

    /// Cambia una opción de la conexión (`protocolo::opcion_tcp::*`).
    pub fn opcion_tcp(&self, id: u32, opcion: u32, a: u32, b: u32, c: u32, d: u32) -> Result<(), ErrorRed> {
        let cuerpo = CuerpoOpcionTcp { opcion, a, b, c, d, _relleno: 0 };
        let p = Peticion { operacion: operacion::OPCION_TCP, socket: id, ..Peticion::default() };
        self.llamar(&p, bytes_de(&cuerpo), None, Duracion::CERO)?;
        Ok(())
    }

    /// Quita o pone Nagle en la conexión.
    pub fn sin_retraso(&self, conexion: &ConexionTcp, activo: bool) -> Result<(), ErrorRed> {
        self.opcion_tcp(conexion.id, opcion_tcp::SIN_RETRASO, u32::from(activo), 0, 0, 0)
    }

    /// Activa o quita el keepalive (`0` en un valor = el de omisión: 2 h, 75 s, 9 sondas).
    pub fn keepalive(&self, conexion: &ConexionTcp, activo: bool, inactivo_s: u32, intervalo_s: u32, sondas: u32) -> Result<(), ErrorRed> {
        self.opcion_tcp(conexion.id, opcion_tcp::KEEPALIVE, u32::from(activo), inactivo_s, intervalo_s, sondas)
    }

    /// Cierra la conexión: lo escrito se entrega, se manda el FIN y termina sola.
    /// Devuelve cuando el servicio ya tomó todo lo que se había escrito.
    pub fn cerrar_tcp(&self, conexion: ConexionTcp) -> Result<(), ErrorRed> {
        self.simple(operacion::CERRAR_TCP, 0, conexion.id, 0)?;
        Ok(())
    }

    /// Como `cerrar_udp` para un `SocketIp` (el canal se suelta aparte).
    pub fn cerrar_udp_ip(&self, socket: &SocketIp) -> Result<(), ErrorRed> {
        self.simple(operacion::CERRAR_UDP, 0, socket.id, 0)?;
        Ok(())
    }

    /// Como `cerrar_escucha` cuando el que escucha se suelta aparte.
    pub fn soltar_escucha(&self, escucha: &EscuchaTcp) -> Result<(), ErrorRed> {
        self.simple(operacion::CERRAR_TCP, 0, escucha.id, 0)?;
        Ok(())
    }

    /// Cierra el puerto que escucha; lo que no se aceptó se reinicia.
    pub fn cerrar_escucha(&self, escucha: EscuchaTcp) -> Result<(), ErrorRed> {
        self.simple(operacion::CERRAR_TCP, 0, escucha.id, 0)?;
        Ok(())
    }

    /// Se suscribe a los avisos de cambios (interfaces, enlace, direcciones).
    pub fn suscribir(&self) -> Result<Suscripcion, ErrorRed> {
        let (nuestro, suyo) = Canal::crear()?;
        let p = Peticion { operacion: operacion::SUSCRIBIR, ..Peticion::default() };
        self.llamar(&p, &[], Some(&suyo), Duracion::CERO)?;
        Ok(Suscripcion { canal: nuestro })
    }

    /// Abre otra conexión con el servicio.
    pub fn conectar(&self) -> Result<Cliente, ErrorRed> {
        Ok(Cliente::nuevo(self.conectar_canal()?))
    }

    /// Abre otra conexión con el servicio y devuelve su extremo de canal, para
    /// dárselo a otro programa (que lo envuelve con `Cliente::nuevo`).
    pub fn conectar_canal(&self) -> Result<Canal, ErrorRed> {
        let (nuestro, suyo) = Canal::crear()?;
        self.atender_canal(&suyo)?;
        Ok(nuestro)
    }

    /// Como `conectar_canal`, con una marca para quitarla con `revocar`.
    pub fn conectar_canal_marcado(&self, marca: u32) -> Result<Canal, ErrorRed> {
        let (nuestro, suyo) = Canal::crear()?;
        let p = Peticion { operacion: operacion::CONECTAR, valor: marca, ..Peticion::default() };
        self.llamar(&p, &[], Some(&suyo), Duracion::CERO)?;
        Ok(nuestro)
    }

    /// Le da al servicio su conexión con `archivos` para lo que recuerda.
    pub fn almacen(&self, archivos: &Canal) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::ALMACEN, ..Peticion::default() };
        self.llamar(&p, &[], Some(archivos), Duracion::CERO).map(drop)
    }

    /// Olvida los aparatos emparejados (los teléfonos).
    pub fn olvidar_emparejados(&self) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::OLVIDAR_EMPAREJADOS, ..Peticion::default() };
        self.llamar(&p, &[], None, Duracion::CERO).map(drop)
    }

    /// Cierra las conexiones con esa marca.
    pub fn revocar(&self, marca: u32) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::REVOCAR, valor: marca, ..Peticion::default() };
        self.llamar(&p, &[], None, Duracion::CERO).map(drop)
    }

    /// Le da al servicio el extremo de una conexión que otro ya tiene en uso: lo
    /// que haya pedido lo espera en el canal.
    pub fn atender_canal(&self, suyo: &Canal) -> Result<(), ErrorRed> {
        let p = Peticion { operacion: operacion::CONECTAR, ..Peticion::default() };
        self.llamar(&p, &[], Some(suyo), Duracion::CERO).map(drop)
    }
}

/// Peticiones que no se esperan: se envían y la respuesta llega por el canal
/// (que se puede observar en un puerto) cuando el servicio la tenga. Cada una
/// lleva una etiqueta menor que 2^31 que la identifica. Sirve para conectar y
/// hacer ping sin un hilo por cada uno.
#[derive(Debug)]
pub struct Diferidas {
    canal: Canal,
}

/// Lo que contestó una petición diferida.
pub struct Contestada {
    pub etiqueta: u32,
    respuesta: Respuesta,
    mensaje: Mensaje,
}

impl Contestada {
    fn fallo(&self) -> Option<ErrorRed> {
        let r = &self.respuesta;
        if r.estado == 0 {
            return None;
        }
        Some(if r.motivo != motivo::NINGUNO {
            ErrorRed::desde_motivo(r.motivo)
        } else {
            match nv::interfaz::resultado(i64::from(r.estado)) {
                Ok(_) => ErrorRed::Formato,
                Err(e) => ErrorRed::Sistema(e),
            }
        })
    }

    /// El resultado de un `conectar_tcp`.
    pub fn conexion(self) -> Result<ConexionTcp, ErrorRed> {
        match self.fallo() {
            Some(e) => Err(e),
            None => Cliente::conexion_de_respuesta(&self.respuesta, self.mensaje),
        }
    }

    /// El resultado de un `ping`.
    pub fn eco(self) -> Result<RespuestaPingIp, ErrorRed> {
        if let Some(e) = self.fallo() {
            return Err(e);
        }
        let de = self.mensaje.datos.get(size_of::<Respuesta>()..).and_then(|c| leer::<DireccionSocket>(c).ok()).and_then(|d| d.dir_ip());
        let r = &self.respuesta;
        Ok(RespuestaPingIp { ida_y_vuelta: Duracion::desde_ns(r.a), limite: (r.b & 0xff) as u8, bytes: ((r.b >> 16) & 0xffff) as u16, de })
    }
}

impl Diferidas {
    /// Sobre una conexión propia con el servicio (`Cliente::conectar_canal`): nadie
    /// más la usa.
    pub fn nuevo(canal: Canal) -> Diferidas {
        Diferidas { canal }
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    fn enviar(&self, etiqueta: u32, peticion: &Peticion, cuerpo: &[u8]) -> Result<(), ErrorRed> {
        let mut bytes = Vec::with_capacity(4 + size_of::<Peticion>() + cuerpo.len());
        bytes.extend_from_slice(&etiqueta.to_le_bytes());
        bytes.extend_from_slice(bytes_de(peticion));
        bytes.extend_from_slice(cuerpo);
        self.canal.escribir(&bytes).map_err(ErrorRed::from)
    }

    /// Como `Cliente::conectar_tcp`.
    pub fn conectar_tcp(&self, etiqueta: u32, remoto: DirSocket, local: Option<DirSocket>, opciones: u32) -> Result<(), ErrorRed> {
        let cuerpo = CuerpoConectarTcp {
            remoto: remoto.a_protocolo(),
            local: local.map_or_else(DireccionSocket::ninguna, |l| l.a_protocolo()),
            opciones,
            _relleno: 0,
        };
        let p = Peticion { operacion: operacion::CONECTAR_TCP, ..Peticion::default() };
        self.enviar(etiqueta, &p, bytes_de(&cuerpo))
    }

    /// Como `Cliente::ping_ip`.
    pub fn ping(&self, etiqueta: u32, destino: DirSocket, interfaz: u32, opciones: &OpcionesPing) -> Result<(), ErrorRed> {
        let cuerpo = CuerpoPingIp {
            destino: destino.a_protocolo(),
            plazo_ms: opciones.plazo.como_ms().min(u64::from(u32::MAX)) as u32,
            identificador: opciones.identificador,
            secuencia: opciones.secuencia,
            largo: opciones.largo,
            _relleno: 0,
            limite: 0,
        };
        let p = Peticion { operacion: operacion::PING_IP, interfaz, ..Peticion::default() };
        self.enviar(etiqueta, &p, bytes_de(&cuerpo))
    }

    /// La próxima respuesta, si ya llegó.
    pub fn recoger(&self) -> Option<Contestada> {
        loop {
            let mut mensaje = self.canal.leer().ok()?;
            let Some(etiqueta) = mensaje.datos.get(..4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes) else { continue };
            mensaje.datos.drain(..4);
            let Ok(respuesta) = quitar_respuesta(&mensaje) else { continue };
            return Some(Contestada { etiqueta, respuesta, mensaje });
        }
    }
}

/// Una suscripción: el canal por el que llegan los `EventoRed`.
#[derive(Debug)]
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    /// Espera el próximo aviso hasta el plazo (instante monotónico absoluto).
    pub fn esperar(&self, plazo: Instante) -> Result<EventoRed, ErrorRed> {
        let m = self.canal.esperar_mensaje(plazo)?;
        leer::<EventoRed>(&m.datos).map_err(|_| ErrorRed::Formato)
    }

    /// El canal (para esperarlo junto con otras cosas en un puerto).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

/// Un datagrama UDP recibido.
#[derive(Clone, Debug)]
pub struct Datagrama {
    /// De quién vino.
    pub direccion: Ip4,
    pub puerto: u16,
    /// A qué dirección propia iba.
    pub local: Ip4,
    pub puerto_local: u16,
    /// Por qué interfaz llegó.
    pub interfaz: u16,
    pub datos: Vec<u8>,
}

/// Un socket UDP: el extremo de canal que entrega el servicio. Soltarlo lo
/// cierra (el servicio lo nota al ver el canal cerrado); `Cliente::cerrar_udp`
/// lo cierra y espera a que el puerto quede libre.
#[derive(Debug)]
pub struct Socket {
    id: u32,
    puerto: u16,
    canal: Canal,
}

fn leer_datagrama(m: Mensaje) -> Result<Datagrama, ErrorRed> {
    let cabecera = leer::<CabeceraDatagrama>(&m.datos).map_err(|_| ErrorRed::Formato)?;
    match cabecera.tipo {
        tipo_datagrama::RECIBIDO => Ok(Datagrama {
            direccion: cabecera.direccion,
            puerto: cabecera.puerto,
            local: cabecera.local,
            puerto_local: cabecera.puerto_local,
            interfaz: cabecera.interfaz,
            datos: m.datos[size_of::<CabeceraDatagrama>()..].to_vec(),
        }),
        tipo_datagrama::ERROR => Err(ErrorRed::desde_motivo(cabecera.valor)),
        _ => Err(ErrorRed::Formato),
    }
}

impl Socket {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// El puerto propio (el elegido si se pidió 0).
    pub fn puerto(&self) -> u16 {
        self.puerto
    }

    /// El canal del socket (para esperarlo junto con otras cosas en un
    /// puerto: es `LEGIBLE` cuando hay un datagrama).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Envía un datagrama sin esperar su resultado. Si no se pudo enviar (sin
    /// enlace, sin ruta…), el motivo llega después como error de la próxima
    /// lectura (`recibir`/`leer`). Para saberlo al momento, `Cliente::enviar_udp`.
    pub fn enviar_a(&self, destino: Ip4, puerto: u16, datos: &[u8]) -> Result<(), ErrorRed> {
        self.enviar_por(0, destino, puerto, datos)
    }

    /// Como `enviar_a`, forzando la interfaz (`0` = por ruta).
    pub fn enviar_por(&self, interfaz: u16, destino: Ip4, puerto: u16, datos: &[u8]) -> Result<(), ErrorRed> {
        if datos.len() > MAX_CARGA_UDP_FRAGMENTADA {
            return Err(ErrorRed::DatagramaGrande);
        }
        let cabecera = CabeceraDatagrama {
            tipo: tipo_datagrama::ENVIAR,
            puerto,
            direccion: destino,
            interfaz,
            ..CabeceraDatagrama::default()
        };
        let mut bytes = Vec::with_capacity(size_of::<CabeceraDatagrama>() + datos.len());
        bytes.extend_from_slice(bytes_de(&cabecera));
        bytes.extend_from_slice(datos);
        self.canal.escribir(&bytes).map_err(ErrorRed::from)
    }

    /// Espera un datagrama hasta el plazo (instante monotónico absoluto).
    /// Un aviso de error de un envío anterior sale como `Err`.
    pub fn recibir(&self, plazo: Instante) -> Result<Datagrama, ErrorRed> {
        leer_datagrama(self.canal.esperar_mensaje(plazo)?)
    }

    /// Lee un datagrama si ya llegó (`Sistema(DebeEsperar)` si no).
    pub fn leer(&self) -> Result<Datagrama, ErrorRed> {
        leer_datagrama(self.canal.leer()?)
    }
}

/// Un datagrama UDP recibido por un `SocketIp`.
#[derive(Clone, Debug)]
pub struct DatagramaIp {
    /// De quién vino.
    pub remoto: DirSocket,
    /// A qué dirección y puerto propios iba.
    pub local: DirSocket,
    /// Por qué interfaz llegó.
    pub interfaz: u16,
    /// Límite de saltos con que llegó.
    pub limite: u8,
    pub datos: Vec<u8>,
}

/// Un socket UDP de IPv4, de IPv6 o de las dos. Soltarlo lo cierra.
#[derive(Debug)]
pub struct SocketIp {
    id: u32,
    puerto: u16,
    canal: Canal,
}

fn leer_datagrama_ip(m: Mensaje) -> Result<DatagramaIp, ErrorRed> {
    let cab = leer::<CabeceraDatagramaIp>(&m.datos).map_err(|_| ErrorRed::Formato)?;
    match cab.tipo {
        tipo_datagrama::RECIBIDO => Ok(DatagramaIp {
            remoto: DirSocket::desde_protocolo(&cab.remoto).ok_or(ErrorRed::Formato)?,
            local: DirSocket::desde_protocolo(&cab.local).ok_or(ErrorRed::Formato)?,
            interfaz: cab.interfaz,
            limite: (cab.valor & 0xff) as u8,
            datos: m.datos[size_of::<CabeceraDatagramaIp>()..].to_vec(),
        }),
        tipo_datagrama::ERROR => Err(ErrorRed::desde_motivo(cab.valor)),
        _ => Err(ErrorRed::Formato),
    }
}

impl SocketIp {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// El puerto propio (el elegido si se pidió 0).
    pub fn puerto(&self) -> u16 {
        self.puerto
    }

    /// El canal del socket (`LEGIBLE` cuando hay un datagrama).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Envía un datagrama sin esperar su resultado (si no sale, el motivo llega como error de la
    /// próxima lectura).
    pub fn enviar_a(&self, destino: DirSocket, datos: &[u8]) -> Result<(), ErrorRed> {
        self.enviar_desde(0, destino, None, datos)
    }

    /// Como `enviar_a`, con la interfaz de salida (`0` = por ruta) y, si se quiere, la dirección propia de origen.
    pub fn enviar_desde(&self, interfaz: u16, destino: DirSocket, origen: Option<DirIp>, datos: &[u8]) -> Result<(), ErrorRed> {
        self.enviar_con(interfaz, destino, origen, 0, datos)
    }

    /// Como `enviar_desde`, con límite de saltos y banderas (`protocolo::envio_udp`).
    pub fn enviar_con(&self, interfaz: u16, destino: DirSocket, origen: Option<DirIp>, valor: u32, datos: &[u8]) -> Result<(), ErrorRed> {
        if datos.len() > MAX_CARGA_UDP_FRAGMENTADA {
            return Err(ErrorRed::DatagramaGrande);
        }
        let local = origen.map_or_else(DireccionSocket::ninguna, |o| DireccionSocket::de_dir(o, 0, 0));
        let cab = CabeceraDatagramaIp { tipo: tipo_datagrama::ENVIAR, interfaz, valor, remoto: destino.a_protocolo(), local };
        let mut bytes = Vec::with_capacity(size_of::<CabeceraDatagramaIp>() + datos.len());
        bytes.extend_from_slice(bytes_de(&cab));
        bytes.extend_from_slice(datos);
        self.canal.escribir(&bytes).map_err(ErrorRed::from)
    }

    /// Espera un datagrama hasta el plazo (instante monotónico absoluto). Un aviso de error de
    /// un envío anterior (o un «puerto inalcanzable» del otro lado) sale como `Err`.
    pub fn recibir(&self, plazo: Instante) -> Result<DatagramaIp, ErrorRed> {
        leer_datagrama_ip(self.canal.esperar_mensaje(plazo)?)
    }

    /// Lee un datagrama si ya llegó (`Sistema(DebeEsperar)` si no).
    pub fn leer(&self) -> Result<DatagramaIp, ErrorRed> {
        leer_datagrama_ip(self.canal.leer()?)
    }
}

/// Una interfaz que maneja quien la registró: el extremo del canal de tramas.
#[derive(Debug)]
pub struct InterfazExterna {
    id: u32,
    canal: Canal,
}

impl InterfazExterna {
    /// El id que le dio el servicio (el de `InfoInterfaz::id`).
    pub fn id(&self) -> u32 {
        self.id
    }

    /// El canal de tramas (para esperarlo junto con otras cosas en un puerto).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Entrega al servicio una trama Ethernet que llegó por el medio.
    pub fn entregar_trama(&self, trama: &[u8]) -> Result<(), ErrorRed> {
        let cabecera = CabeceraTrama { tipo: tipo_trama::TRAMA, ..CabeceraTrama::default() };
        let mut bytes = Vec::with_capacity(size_of::<CabeceraTrama>() + trama.len());
        bytes.extend_from_slice(bytes_de(&cabecera));
        bytes.extend_from_slice(trama);
        self.canal.escribir(&bytes).map_err(ErrorRed::from)
    }

    /// Informa el estado del enlace del medio: `duplex` 0 no se sabe, 1
    /// medio, 2 completo; velocidad en Mbit/s (0 si no se sabe).
    pub fn informar_enlace(&self, arriba: bool, velocidad: u16, duplex: u8) -> Result<(), ErrorRed> {
        let valor = u32::from(arriba) | (u32::from(duplex & 3) << 8) | (u32::from(velocidad) << 16);
        let cabecera = CabeceraTrama { tipo: tipo_trama::ENLACE, _relleno: 0, valor };
        self.canal.escribir(bytes_de(&cabecera)).map_err(ErrorRed::from)
    }

    fn trama_de(m: Mensaje) -> Result<Option<Vec<u8>>, ErrorRed> {
        let cabecera = leer::<CabeceraTrama>(&m.datos).map_err(|_| ErrorRed::Formato)?;
        if cabecera.tipo != tipo_trama::TRAMA {
            return Ok(None);
        }
        Ok(Some(m.datos[size_of::<CabeceraTrama>()..].to_vec()))
    }

    /// Espera una trama que el servicio quiere sacar por el medio.
    pub fn esperar_trama(&self, plazo: Instante) -> Result<Vec<u8>, ErrorRed> {
        loop {
            if let Some(t) = Self::trama_de(self.canal.esperar_mensaje(plazo)?)? {
                return Ok(t);
            }
        }
    }

    /// La próxima trama para el medio si ya hay una (`Sistema(DebeEsperar)`
    /// si no).
    pub fn leer_trama(&self) -> Result<Vec<u8>, ErrorRed> {
        loop {
            if let Some(t) = Self::trama_de(self.canal.leer()?)? {
                return Ok(t);
            }
        }
    }
}

// --- Interfaces por anillos --------------------------------------------------------------------------

/// Lo que se dice al ofrecer una interfaz.
#[derive(Clone, Copy, Debug)]
pub struct Oferta<'a> {
    pub nombre: &'a str,
    pub mac: Mac,
    /// De 576 a 9000.
    pub mtu: u16,
    /// 0 = la de siempre (200).
    pub metrica: u32,
    /// 0 = las de siempre.
    pub casillas: u32,
    pub controlador: &'a str,
    pub chip: &'a str,
}

/// Una interfaz que maneja quien la ofreció. Al soltarla, `red` la quita.
#[derive(Debug)]
pub struct InterfazOfrecida {
    id: u32,
    extremo: Extremo,
    estado: EstadoMedio,
}

impl InterfazOfrecida {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Lo que se espera en un puerto, por `ofrecida::AVISO | PAR_CERRADO` y por nivel.
    pub fn eventos(&self) -> &nv::ParEventos {
        self.extremo.eventos()
    }

    /// `red` terminó.
    pub fn cerrada(&self) -> bool {
        self.extremo.cerrado()
    }

    /// Entrega a `red` una trama Ethernet que llegó por el medio.
    pub fn entregar(&mut self, trama: &[u8]) -> Result<(), FalloAnillo> {
        self.extremo.poner(trama)
    }

    /// Lo que `red` quiere sacar, hasta `n` tramas. Si queda más, el aviso sigue
    /// encendido.
    pub fn sacar(&mut self, n: usize) -> Result<Vec<Vec<u8>>, FalloAnillo> {
        self.extremo.despertar();
        let mut r = Vec::new();
        loop {
            while r.len() < n {
                match self.extremo.sacar()? {
                    Some(t) => r.push(t),
                    None => break,
                }
            }
            if r.len() >= n {
                self.extremo.seguir();
                return Ok(r);
            }
            if self.extremo.dormir() {
                return Ok(r);
            }
        }
    }

    /// Informa el enlace: velocidad en Mbit/s (0 si no se sabe) y dúplex (0 no se
    /// sabe, 1 medio, 2 completo).
    pub fn informar_enlace(&mut self, arriba: bool, velocidad: u32, duplex: u8) {
        let e = EstadoMedio { arriba, velocidad, duplex, ..self.estado };
        if e != self.estado {
            self.estado = e;
            self.extremo.informar(&e);
        }
    }

    /// El medio cambió de dirección: `red` rehace todo lo que dependía de ella.
    pub fn cambiar_mac(&mut self, mac: Mac) {
        if mac != self.estado.mac {
            self.estado.mac = mac;
            self.extremo.informar(&self.estado);
        }
    }

    pub fn contar(&self, c: &crate::ofrecida::ContadoresMedio) {
        self.extremo.contar(c);
    }
}

// --- Direcciones y sockets TCP -------------------------------------------------------------------

/// Lo más que `ConexionTcp` guarda de lo que llegó mientras miraba si la conexión seguía viva
/// (más allá de esto deja los mensajes en el canal, donde el servicio los frena por ventana).
const MAX_PENDIENTE_CLIENTE: usize = 256 * 1024;

/// Los milisegundos de una espera para el protocolo (`u32::MAX` = sin límite).
fn plazo_ms(d: Duracion) -> u32 {
    if d == Duracion::MAXIMA { u32::MAX } else { d.como_ms().min(u64::from(u32::MAX - 1)) as u32 }
}

/// Dirección y puerto de un extremo de un socket, de cualquiera de las dos familias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirSocket {
    pub ip: DirIp,
    pub puerto: u16,
    /// El id de la interfaz de una dirección IPv6 de enlace local (0 en las demás).
    pub ambito: u32,
    /// Las dos familias a la vez (`DirSocket::ambas`, solo para escuchar): `ip` no cuenta.
    pub ambas: bool,
}

impl DirSocket {
    pub fn v4(ip: Ip4, puerto: u16) -> DirSocket {
        DirSocket { ip: DirIp::V4(ip), puerto, ambito: 0, ambas: false }
    }

    pub fn v6(ip: [u8; 16], puerto: u16) -> DirSocket {
        DirSocket { ip: DirIp::V6(ip), puerto, ambito: 0, ambas: false }
    }

    /// Una dirección IPv6 de enlace local con la interfaz a la que pertenece.
    pub fn v6_ambito(ip: [u8; 16], puerto: u16, ambito: u32) -> DirSocket {
        DirSocket { ip: DirIp::V6(ip), puerto, ambito, ambas: false }
    }

    /// Una dirección de cualquiera de las dos familias.
    pub fn de_ip(ip: DirIp, puerto: u16) -> DirSocket {
        DirSocket { ip, puerto, ambito: 0, ambas: false }
    }

    /// Cualquier dirección propia IPv6 y un puerto libre.
    pub fn cualquiera6() -> DirSocket {
        DirSocket::v6([0; 16], 0)
    }

    /// Cualquier dirección propia de las dos familias y un puerto libre (solo para escuchar).
    pub fn ambas() -> DirSocket {
        DirSocket { ip: DirIp::V4([0; 4]), puerto: 0, ambito: 0, ambas: true }
    }

    /// Cualquier dirección propia y un puerto libre.
    pub fn cualquiera() -> DirSocket {
        DirSocket::v4([0; 4], 0)
    }

    pub fn a_protocolo(&self) -> DireccionSocket {
        if self.ambas {
            return DirSocket::escucha(familia::NINGUNA, self.puerto);
        }
        match self.ip {
            DirIp::V4(a) => DireccionSocket::v4(a, self.puerto),
            DirIp::V6(a) => DireccionSocket { familia: familia::IPV6, puerto: self.puerto, ambito: self.ambito, direccion: a },
        }
    }

    /// La dirección para escuchar en la familia que se diga (`0` = las dos).
    pub fn escucha(familia_pedida: u16, puerto: u16) -> DireccionSocket {
        DireccionSocket { familia: familia_pedida, puerto, ambito: 0, direccion: [0; 16] }
    }

    pub fn desde_protocolo(d: &DireccionSocket) -> Option<DirSocket> {
        match d.familia {
            familia::IPV4 => Some(DirSocket { ip: DirIp::V4(d.ip4()?), puerto: d.puerto, ambito: 0, ambas: false }),
            familia::IPV6 => Some(DirSocket { ip: DirIp::V6(d.direccion), puerto: d.puerto, ambito: d.ambito, ambas: false }),
            _ => None,
        }
    }
}

impl fmt::Display for DirSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ambas {
            return write!(f, "*:{}", self.puerto);
        }
        match self.ip {
            DirIp::V4(a) => write!(f, "{}:{}", texto_ip(&a), self.puerto),
            DirIp::V6(a) if self.ambito != 0 => write!(f, "[{}%{}]:{}", texto_ip6(&a), self.ambito, self.puerto),
            DirIp::V6(a) => write!(f, "[{}]:{}", texto_ip6(&a), self.puerto),
        }
    }
}

/// Un puerto TCP que escucha. Soltarlo lo cierra; `Cliente::cerrar_escucha` lo
/// cierra y espera a que quede libre.
#[derive(Debug)]
pub struct EscuchaTcp {
    id: u32,
    local: DirSocket,
    canal: Canal,
}

impl EscuchaTcp {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// La dirección y el puerto en que escucha (con el puerto elegido si se pidió 0).
    pub fn local(&self) -> DirSocket {
        self.local
    }

    pub fn puerto(&self) -> u16 {
        self.local.puerto
    }

    /// El canal (para esperarlo junto con otras cosas en un puerto: es `LEGIBLE`
    /// cuando el servicio avisa que hay una conexión lista).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Espera el aviso de que hay una conexión por aceptar (hasta el plazo,
    /// instante monotónico absoluto). Después se la toma con `Cliente::aceptar`.
    pub fn esperar_aviso(&self, plazo: Instante) -> Result<(), ErrorRed> {
        loop {
            let m = self.canal.esperar_mensaje(plazo)?;
            if leer::<CabeceraTcp>(&m.datos).is_ok_and(|c| c.tipo == tipo_tcp::ENTRANTE) {
                return Ok(());
            }
        }
    }
}

/// Una conexión TCP: el canal de datos que entrega el servicio. Soltarla la
/// cierra (lo escrito se entrega, se manda el FIN y termina sola; con datos sin
/// leer se reinicia); `Cliente::cerrar_tcp` además espera a que el servicio lo
/// haya tomado.
///
/// El servicio mueve los datos por el canal sin perder nada: si quien lee es
/// lento, la ventana de TCP se cierra y el otro lado deja de enviar; si quien
/// escribe es más rápido que la red, `enviar` espera a que haya lugar. Los
/// errores de la conexión (reinicio, tiempo agotado, cierre) llegan por
/// `recibir` y también por `enviar`: antes de escribir y mientras espera lugar
/// se mira lo que el servicio avisó, y si la conexión ya terminó se devuelve su
/// error (los datos que habían llegado se guardan, hasta un tope, para que
/// `recibir` los entregue después). `Cliente::estado_tcp` dice cómo va.
#[derive(Debug)]
pub struct ConexionTcp {
    id: u32,
    canal: Canal,
    local: DirSocket,
    remoto: DirSocket,
    /// Lo que llegó y todavía no se entregó a quien lee, y por dónde va.
    pendiente: Vec<u8>,
    desde: usize,
    /// El otro lado cerró su envío: ya no habrá más datos.
    fin: bool,
    /// Por qué terminó la conexión, si ya se supo.
    terminal: Option<ErrorRed>,
}

impl ConexionTcp {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn local(&self) -> DirSocket {
        self.local
    }

    pub fn remoto(&self) -> DirSocket {
        self.remoto
    }

    /// El canal de datos (para esperarlo junto con otras cosas en un puerto).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Anota un mensaje del servicio.
    fn anotar(&mut self, m: Mensaje) -> Result<(), ErrorRed> {
        let cab = leer::<CabeceraTcp>(&m.datos).map_err(|_| ErrorRed::Formato)?;
        match cab.tipo {
            tipo_tcp::DATOS => {
                if self.desde == self.pendiente.len() {
                    self.pendiente.clear();
                    self.desde = 0;
                }
                self.pendiente.extend_from_slice(&m.datos[size_of::<CabeceraTcp>()..]);
            }
            tipo_tcp::FIN => self.fin = true,
            tipo_tcp::RESET => self.terminal = Some(ErrorRed::ConexionReiniciada),
            tipo_tcp::ERROR => self.terminal = Some(ErrorRed::desde_motivo(cab.valor)),
            tipo_tcp::CERRADA => {
                if !self.fin && self.terminal.is_none() {
                    self.terminal = Some(ErrorRed::Cerrada);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Mira, sin esperar, lo que el servicio avisó de la conexión (reinicio, error, cierre) y lo
    /// que llegó (que guarda hasta el tope).
    fn revisar(&mut self) {
        while self.terminal.is_none() && self.pendiente.len() - self.desde < MAX_PENDIENTE_CLIENTE {
            match self.canal.leer() {
                Ok(m) => {
                    let _ = self.anotar(m);
                }
                Err(_) => break,
            }
        }
    }

    fn tomar(&mut self, destino: &mut [u8], plazo: Option<Instante>) -> Result<usize, ErrorRed> {
        loop {
            if self.desde < self.pendiente.len() {
                let n = destino.len().min(self.pendiente.len() - self.desde);
                destino[..n].copy_from_slice(&self.pendiente[self.desde..self.desde + n]);
                self.desde += n;
                if self.desde == self.pendiente.len() {
                    self.pendiente = Vec::new();
                    self.desde = 0;
                }
                return Ok(n);
            }
            if let Some(e) = self.terminal {
                return Err(e);
            }
            if self.fin {
                return Ok(0);
            }
            if destino.is_empty() {
                return Ok(0);
            }
            let m = match plazo {
                Some(p) => self.canal.esperar_mensaje(p)?,
                None => self.canal.leer()?,
            };
            self.anotar(m)?;
        }
    }

    /// Espera datos hasta el plazo (instante monotónico absoluto) y copia hasta
    /// `destino.len()`. `Ok(0)` = el otro lado cerró su envío (fin de datos).
    /// Un reinicio o un fallo de la conexión salen como `Err` después de los
    /// datos que ya habían llegado.
    pub fn recibir(&mut self, destino: &mut [u8], plazo: Instante) -> Result<usize, ErrorRed> {
        self.tomar(destino, Some(plazo))
    }

    /// Como `recibir` sin esperar: `Sistema(DebeEsperar)` si no hay nada todavía.
    pub fn leer(&mut self, destino: &mut [u8]) -> Result<usize, ErrorRed> {
        self.tomar(destino, None)
    }

    fn escribir_mensaje(&mut self, tipo: u16, datos: &[u8], plazo: Instante) -> Result<(), ErrorRed> {
        let cab = CabeceraTcp { tipo, _relleno: 0, valor: 0 };
        let mut msg = Vec::with_capacity(size_of::<CabeceraTcp>() + datos.len());
        msg.extend_from_slice(bytes_de(&cab));
        msg.extend_from_slice(datos);
        loop {
            self.revisar();
            // Una conexión que ya terminó no admite más: se dice por qué.
            if let Some(e) = self.terminal {
                return Err(e);
            }
            match self.canal.escribir(&msg) {
                Ok(()) => return Ok(()),
                Err(Error::DebeEsperar) => {
                    // Mientras no hay lugar también despierta lo que el servicio avise (un
                    // reinicio, un error), si cabe guardar lo que llegue.
                    let mut quiere = senales::ESCRIBIBLE | senales::PAR_CERRADO;
                    if self.pendiente.len() - self.desde < MAX_PENDIENTE_CLIENTE {
                        quiere |= senales::LEGIBLE;
                    }
                    let observadas = self.canal.esperar(quiere, plazo)?;
                    if observadas & senales::ESCRIBIBLE == 0 && observadas & senales::PAR_CERRADO != 0 {
                        self.revisar();
                        return Err(self.terminal.unwrap_or(ErrorRed::Sistema(Error::ParCerrado)));
                    }
                }
                Err(Error::ParCerrado) => {
                    self.revisar();
                    return Err(self.terminal.unwrap_or(ErrorRed::Sistema(Error::ParCerrado)));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Envía los datos esperando hasta el plazo a que haya lugar. Devuelve cuántos
    /// bytes se entregaron al servicio (todos, salvo que venciera el plazo a la
    /// mitad: entonces los que alcanzaron; si no alcanzó ninguno, `PlazoVencido`).
    pub fn enviar(&mut self, datos: &[u8], plazo: Instante) -> Result<usize, ErrorRed> {
        self.revisar();
        if let Some(e) = self.terminal {
            return Err(e);
        }
        let mut enviado = 0;
        while enviado < datos.len() {
            let trozo = &datos[enviado..(enviado + MAX_DATOS_TCP).min(datos.len())];
            match self.escribir_mensaje(tipo_tcp::DATOS, trozo, plazo) {
                Ok(()) => enviado += trozo.len(),
                Err(ErrorRed::Sistema(Error::PlazoVencido)) if enviado > 0 => return Ok(enviado),
                Err(e) => return Err(e),
            }
        }
        Ok(enviado)
    }

    /// Envía todo o falla: espera hasta el plazo.
    pub fn enviar_todo(&mut self, datos: &[u8], plazo: Instante) -> Result<(), ErrorRed> {
        let mut hecho = 0;
        while hecho < datos.len() {
            let n = self.enviar(&datos[hecho..], plazo)?;
            hecho += n;
            if hecho < datos.len() && n == 0 {
                return Err(ErrorRed::Sistema(Error::PlazoVencido));
            }
        }
        Ok(())
    }

    /// No se enviará más: el FIN sale cuando haya salido lo escrito. Se puede seguir leyendo.
    pub fn cerrar_escritura(&mut self, plazo: Instante) -> Result<(), ErrorRed> {
        self.escribir_mensaje(tipo_tcp::CERRAR_ESCRITURA, &[], plazo)
    }

    /// No se leerá más: lo que llegue se acepta y se descarta.
    pub fn cerrar_lectura(&mut self, plazo: Instante) -> Result<(), ErrorRed> {
        self.pendiente = Vec::new();
        self.desde = 0;
        self.escribir_mensaje(tipo_tcp::CERRAR_LECTURA, &[], plazo)
    }

    /// Reinicia la conexión (RST) y la termina de golpe.
    pub fn abortar(&mut self, plazo: Instante) -> Result<(), ErrorRed> {
        self.escribir_mensaje(tipo_tcp::ABORTAR, &[], plazo)
    }
}
