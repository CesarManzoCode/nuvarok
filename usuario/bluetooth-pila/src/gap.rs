//! GAP: buscar, anunciarse, conectarse y los enlaces que hay.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::anuncio;
use crate::arranque::Info;
use crate::datos::{Direccion, Lector, TipoDireccion, Uuid, juntar, u16_en};
use crate::hci::{Clase, Hci, evento, orden, texto_error};
use crate::vinculos::Vinculos;

/// Una conexión directa de LE que no llega se abandona.
const PLAZO_CONEXION_NS: i64 = 30_000_000_000;
/// Aparatos sin nombre que se guardan para preguntárselo.
const MAX_NOMBRES: usize = 32;
/// Aparatos vistos que se recuerdan.
const MAX_VISTOS: usize = 256;

/// Lo que se encontró buscando.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hallazgo {
    /// La de identidad si se pudo resolver.
    pub direccion: Direccion,
    pub nombre: Option<String>,
    pub rssi: Option<i8>,
    /// Clase de aparato de BR/EDR.
    pub clase: Option<u32>,
    pub apariencia: Option<u16>,
    pub servicios: Vec<Uuid>,
    pub conectable: bool,
    pub fabricante: Option<(u16, Vec<u8>)>,
}

impl Hallazgo {
    fn nuevo(direccion: Direccion) -> Hallazgo {
        Hallazgo {
            direccion,
            nombre: None,
            rssi: None,
            clase: None,
            apariencia: None,
            servicios: Vec::new(),
            conectable: true,
            fabricante: None,
        }
    }

    fn con_datos(mut self, datos: &[u8]) -> Hallazgo {
        let d = anuncio::leer(datos);
        self.nombre = d.nombre;
        self.apariencia = d.apariencia;
        self.servicios = d.servicios;
        self.fabricante = d.fabricante;
        self
    }
}

/// El anuncio extendido de una difusión de audio (Broadcast Audio
/// Announcement, servicio 0x1852), con anuncios periódicos detrás.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difusion {
    /// La dirección y su tipo tal como viajan (lo que pide la sincronía).
    pub direccion: [u8; 6],
    pub tipo: u8,
    /// El conjunto de anuncios.
    pub serie: u8,
    /// El identificador de la difusión.
    pub id: [u8; 3],
    /// Su nombre (Broadcast_Name) o el del aparato.
    pub nombre: Option<String>,
    pub rssi: i8,
    /// Lo dice el anuncio público (PBP): va cifrada.
    pub cifrada: bool,
}

/// Lo que un anuncio dice de una difusión.
fn difusion(datos: &[u8]) -> Option<([u8; 3], Option<String>, bool)> {
    let (mut id, mut nombre, mut propio, mut cifrada) = (None, None, None, false);
    let mut resto = datos;
    while let [largo, cola @ ..] = resto
        && *largo > 0
        && let Some((campo, sigue)) = cola.split_at_checked(usize::from(*largo))
    {
        resto = sigue;
        match campo {
            // Service Data de 16 bits.
            [0x16, 0x52, 0x18, a, b, c, ..] => id = Some([*a, *b, *c]),
            [0x16, 0x56, 0x18, banderas, ..] => cifrada = banderas & 1 != 0,
            [0x30, t @ ..] => nombre = Some(String::from_utf8_lossy(t).into_owned()),
            [0x08 | 0x09, t @ ..] => propio = Some(String::from_utf8_lossy(t).into_owned()),
            _ => {}
        }
    }
    Some((id?, nombre.or(propio), cifrada))
}

/// Un enlace ACL abierto.
#[derive(Clone, Debug)]
pub struct Conexion {
    pub enlace: u16,
    /// La de identidad si se conoce.
    pub direccion: Direccion,
    /// La que se usó para conectar.
    pub en_el_aire: Direccion,
    /// La propia con que quedó hecha la conexión.
    pub central: bool,
    pub cifrado: bool,
    /// El emparejamiento protege contra intermediarios.
    pub autenticado: bool,
    /// Secure Connections.
    pub seguro: bool,
    pub tamano_clave: u8,
    /// PHY de envío y recepción de LE (1: 1M, 2: 2M, 3: codificada).
    pub phy: (u8, u8),
    /// Bytes de datos por paquete de radio de LE.
    pub largo_de_datos: u16,
}

impl Conexion {
    fn nueva(enlace: u16, direccion: Direccion, en_el_aire: Direccion, central: bool) -> Conexion {
        Conexion {
            enlace,
            direccion,
            en_el_aire,
            central,
            cifrado: false,
            autenticado: false,
            seguro: false,
            tamano_clave: 0,
            phy: (1, 1),
            largo_de_datos: 27,
        }
    }

    pub fn le(&self) -> bool {
        self.direccion.es_le()
    }
}

#[derive(Debug)]
pub enum EventoGap {
    Hallado(Hallazgo),
    Difusion(Difusion),
    Nombre(Direccion, String),
    Conectado(u16),
    FalloConexion(Direccion, String),
    Desconectado { enlace: u16, direccion: Direccion, motivo: u8 },
}

#[derive(Default, PartialEq, Eq)]
enum Iniciando {
    #[default]
    Nada,
    /// A un aparato, hasta el instante dado.
    Directo(Direccion, i64),
    /// A cualquiera de la lista de aceptados.
    Lista,
    /// Cancelando; llega como conexión fallida.
    Cancelando,
}

#[derive(Default)]
pub struct Gap {
    pub buscando: bool,
    pub visible: bool,
    pub nombre: String,
    pub clase: u32,
    pub apariencia: u16,
    /// Servicios que se anuncian.
    pub servicios: Vec<Uuid>,
    pub conexiones: BTreeMap<u16, Conexion>,
    pub eventos: VecDeque<EventoGap>,
    iniciando: Iniciando,
    cola_le: VecDeque<Direccion>,
    conectando_bredr: Option<Direccion>,
    cola_bredr: VecDeque<Direccion>,
    /// Aparatos LE a los que se conecta apenas se anuncien.
    esperados: Vec<Direccion>,
    /// Dirección de identidad → la última con que se la vio.
    vistos: BTreeMap<Direccion, Direccion>,
    sin_nombre: VecDeque<(Direccion, u8, u16)>,
    preguntados: BTreeSet<Direccion>,
    preguntando: Option<Direccion>,
}

impl Gap {
    /// Un chip recién puesto en marcha no tiene nada: se olvidan los enlaces y
    /// se le vuelve a decir nombre, visibilidad y a quién esperar.
    pub fn reponer(&mut self, hci: &mut Hci, info: &Info, vinculos: &Vinculos) {
        for c in core::mem::take(&mut self.conexiones).into_values() {
            self.eventos.push_back(EventoGap::Desconectado { enlace: c.enlace, direccion: c.direccion, motivo: 0x16 });
        }
        self.iniciando = Iniciando::Nada;
        self.cola_le.clear();
        self.cola_bredr.clear();
        self.conectando_bredr = None;
        self.sin_nombre.clear();
        self.preguntando = None;
        self.decir_nombre(hci, info);
        self.ver(hci, info);
        self.cargar_lista(hci, info, vinculos);
        if self.buscando {
            self.buscar(hci, info, true);
        }
    }

    pub fn nombrar(&mut self, hci: &mut Hci, info: &Info, nombre: &str) {
        let mut n = nombre.len().min(247);
        while !nombre.is_char_boundary(n) {
            n -= 1;
        }
        self.nombre = String::from(&nombre[..n]);
        self.decir_nombre(hci, info);
        if self.visible {
            self.ver(hci, info);
        }
    }

    fn decir_nombre(&self, hci: &mut Hci, info: &Info) {
        if !info.bredr() {
            return;
        }
        let mut n = [0u8; 248];
        n[..self.nombre.len()].copy_from_slice(self.nombre.as_bytes());
        hci.mandar(orden::WRITE_LOCAL_NAME, &n);
        // Respuesta ampliada: un byte de corrección de errores y 240 de datos.
        let mut eir = [0u8; 241];
        let d = anuncio::armar(240, None, &self.nombre, 0, &self.servicios);
        eir[1..1 + d.len()].copy_from_slice(&d);
        hci.mandar(orden::WRITE_EIR, &eir);
    }

    /// Aplica la visibilidad en los dos transportes.
    fn ver(&mut self, hci: &mut Hci, info: &Info) {
        if info.bredr() {
            // Con la búsqueda de llamadas siempre pueden volver los conocidos.
            hci.mandar(orden::WRITE_SCAN_ENABLE, &[if self.visible { 3 } else { 2 }]);
        }
        if info.le() {
            self.anunciar(hci, info, self.visible);
        }
    }

    pub fn fijar_visible(&mut self, hci: &mut Hci, info: &Info, si: bool) {
        self.visible = si;
        self.ver(hci, info);
    }

    /// Anuncio conectable y descubrible.
    fn anunciar(&mut self, hci: &mut Hci, info: &Info, si: bool) {
        // Descubrible general; sin BR/EDR si el chip no lo tiene.
        let banderas = if info.bredr() { 0x02 } else { 0x06 };
        let datos = anuncio::armar(31, Some(banderas), &self.nombre, self.apariencia, &self.servicios);
        if info.anuncios_extendidos() {
            hci.mandar(orden::LE_SET_EXT_ADV_ENABLE, &[0, 1, 0, 0, 0, 0]);
            if !si {
                return;
            }
            let p: [&[u8]; 14] = [
                &[0],
                // PDU heredados, conectable y explorable.
                &0x0013u16.to_le_bytes(),
                &[0xa0, 0, 0],
                &[0xf0, 0, 0],
                &[7],
                &[0],
                &[0],
                &[0; 6],
                &[0],
                &[0x7f],
                &[1],
                &[0],
                &[1],
                &[0, 0],
            ];
            hci.mandar(orden::LE_SET_EXT_ADV_PARAMETERS, &juntar(&p));
            let cuerpo = juntar(&[&[0, 3, 1, datos.len() as u8], &datos]);
            hci.mandar(orden::LE_SET_EXT_ADV_DATA, &cuerpo);
            // Una serie, sin duración ni tope de eventos.
            hci.mandar(orden::LE_SET_EXT_ADV_ENABLE, &[1, 1, 0, 0, 0, 0]);
        } else {
            hci.mandar(orden::LE_SET_ADV_ENABLE, &[0]);
            if !si {
                return;
            }
            let p: [&[u8]; 8] =
                [&0x00a0u16.to_le_bytes(), &0x00f0u16.to_le_bytes(), &[0, 0, 0], &[0; 6], &[7], &[0], &[], &[]];
            hci.mandar(orden::LE_SET_ADV_PARAMETERS, &juntar(&p));
            let mut cuerpo = [0u8; 32];
            cuerpo[0] = datos.len() as u8;
            cuerpo[1..1 + datos.len()].copy_from_slice(&datos);
            hci.mandar(orden::LE_SET_ADV_DATA, &cuerpo);
            hci.mandar(orden::LE_SET_ADV_ENABLE, &[1]);
        }
    }

    pub fn buscar(&mut self, hci: &mut Hci, info: &Info, si: bool) {
        let antes = core::mem::replace(&mut self.buscando, si);
        if si {
            self.preguntados.clear();
            if info.bredr() {
                // LAP de búsqueda general, 12,8 s, sin tope de respuestas.
                hci.mandar(orden::INQUIRY, &[0x33, 0x8b, 0x9e, 10, 0]);
            }
        } else if antes && info.bredr() {
            hci.mandar(orden::INQUIRY_CANCEL, &[]);
            self.sin_nombre.clear();
        }
        if info.le() {
            self.explorar(hci, info, si);
        }
    }

    fn explorar(&mut self, hci: &mut Hci, info: &Info, si: bool) {
        if info.busqueda_extendida() {
            if si {
                let codificada = info.phy_codificada();
                let phys = if codificada { 0x05 } else { 0x01 };
                // Activa, intervalo 60 ms, ventana 30 ms, por cada PHY.
                let phy: &[u8] = &[1, 0x60, 0, 0x30, 0];
                let p = juntar(&[&[0, 0, phys], phy, if codificada { phy } else { &[] }]);
                hci.mandar(orden::LE_SET_EXT_SCAN_PARAMETERS, &p);
                hci.mandar(orden::LE_SET_EXT_SCAN_ENABLE, &[1, 0, 0, 0, 0, 0]);
            } else {
                hci.mandar(orden::LE_SET_EXT_SCAN_ENABLE, &[0, 0, 0, 0, 0, 0]);
            }
        } else if si {
            hci.mandar(orden::LE_SET_SCAN_PARAMETERS, &[1, 0x60, 0, 0x30, 0, 0, 0]);
            hci.mandar(orden::LE_SET_SCAN_ENABLE, &[1, 0]);
        } else {
            hci.mandar(orden::LE_SET_SCAN_ENABLE, &[0, 0]);
        }
    }

    /// La dirección con que llamar a un aparato: la última que se le vio.
    fn en_el_aire(&self, d: Direccion) -> Direccion {
        self.vistos.get(&d).copied().unwrap_or(d)
    }

    pub fn enlace_de(&self, d: Direccion) -> Option<u16> {
        self.conexiones.values().find(|c| c.direccion == d || c.en_el_aire == d).map(|c| c.enlace)
    }

    pub fn conectar(&mut self, hci: &mut Hci, info: &Info, d: Direccion, ahora: i64) {
        if let Some(e) = self.enlace_de(d) {
            self.eventos.push_back(EventoGap::Conectado(e));
            return;
        }
        if d.es_le() {
            if !self.cola_le.contains(&d) {
                self.cola_le.push_back(d);
            }
            if self.iniciando == Iniciando::Lista {
                self.iniciando = Iniciando::Cancelando;
                hci.mandar(orden::LE_CREATE_CONNECTION_CANCEL, &[]);
            }
            self.seguir_le(hci, info, ahora);
        } else {
            if self.conectando_bredr != Some(d) && !self.cola_bredr.contains(&d) {
                self.cola_bredr.push_back(d);
            }
            self.seguir_bredr(hci);
        }
    }

    fn seguir_bredr(&mut self, hci: &mut Hci) {
        if self.conectando_bredr.is_some() {
            return;
        }
        let Some(d) = self.cola_bredr.pop_front() else { return };
        self.conectando_bredr = Some(d);
        // Todos los tipos de paquete, y se admite el cambio de papel.
        let p = juntar(&[&d.bytes, &0xcc18u16.to_le_bytes(), &[2, 0, 0, 0, 1]]);
        hci.mandar(orden::CREATE_CONNECTION, &p);
    }

    /// Empieza la siguiente conexión LE, directa o a la lista.
    fn seguir_le(&mut self, hci: &mut Hci, info: &Info, ahora: i64) {
        if self.iniciando != Iniciando::Nada || !info.le() {
            return;
        }
        if let Some(d) = self.cola_le.pop_front() {
            let aire = self.en_el_aire(d);
            self.iniciando = Iniciando::Directo(d, ahora.saturating_add(PLAZO_CONEXION_NS));
            self.crear_le(hci, info, Some(aire));
        } else if self.esperados.iter().any(|&d| self.enlace_de(d).is_none()) {
            self.iniciando = Iniciando::Lista;
            self.crear_le(hci, info, None);
        }
    }

    /// `LE_Create_Connection`: a `Some`, o a la lista de aceptados.
    fn crear_le(&self, hci: &mut Hci, info: &Info, a: Option<Direccion>) {
        let filtro = u8::from(a.is_none());
        let (tipo, bytes) = a.map_or((0, [0; 6]), |d| (d.tipo.le(), d.bytes));
        // Intervalo de exploración y ventana; intervalo de conexión de 30 a
        // 50 ms, sin latencia y 4 s de supervisión.
        let conexion: [u16; 8] = [0x0060, 0x0030, 0x0018, 0x0028, 0, 0x0190, 0, 0];
        let conexion: Vec<u8> = conexion.iter().flat_map(|v| v.to_le_bytes()).collect();
        if info.conexion_extendida() {
            let codificada = info.phy_codificada();
            let phys = if codificada { 0x05 } else { 0x01 };
            let p = juntar(&[&[filtro, 0, tipo], &bytes, &[phys], &conexion, if codificada { &conexion } else { &[] }]);
            hci.mandar(orden::LE_EXT_CREATE_CONNECTION, &p);
        } else {
            let p = juntar(&[&conexion[..4], &[filtro, tipo], &bytes, &[0], &conexion[4..]]);
            hci.mandar(orden::LE_CREATE_CONNECTION, &p);
        }
    }

    /// Fija a qué aparatos LE emparejados se conecta solo: los de confianza.
    /// El controlador Bluetooth recibe sus IRK para reconocer sus direcciones
    /// privadas.
    pub fn esperar_a(&mut self, hci: &mut Hci, info: &Info, vinculos: &Vinculos, ahora: i64) {
        if self.iniciando == Iniciando::Lista {
            self.iniciando = Iniciando::Cancelando;
            hci.mandar(orden::LE_CREATE_CONNECTION_CANCEL, &[]);
        }
        self.cargar_lista(hci, info, vinculos);
        self.seguir_le(hci, info, ahora);
    }

    fn cargar_lista(&mut self, hci: &mut Hci, info: &Info, vinculos: &Vinculos) {
        self.esperados =
            vinculos.0.iter().filter(|v| v.confiado && v.emparejado() && v.direccion.es_le()).map(|v| v.direccion).collect();
        if !info.le() {
            return;
        }
        // Resolución apagada mientras se cambia su lista.
        hci.mandar(orden::LE_SET_ADDRESS_RESOLUTION, &[0]);
        hci.mandar(orden::LE_CLEAR_RESOLVING_LIST, &[]);
        hci.mandar(orden::LE_CLEAR_ACCEPT_LIST, &[]);
        let mut hay_irk = false;
        for v in vinculos.0.iter().filter(|v| v.direccion.es_le()) {
            if let Some(irk) = v.irk {
                let cabeza = [&[v.direccion.tipo.le()][..], &v.direccion.bytes].concat();
                hci.mandar(orden::LE_ADD_RESOLVING_LIST, &juntar(&[&cabeza, &irk, &[0; 16]]));
                // Privacidad de aparato: también vale su dirección de identidad.
                hci.mandar(orden::LE_SET_PRIVACY_MODE, &juntar(&[&cabeza, &[1]]));
                hay_irk = true;
            }
        }
        for &d in &self.esperados {
            hci.mandar(orden::LE_ADD_ACCEPT_LIST, &juntar(&[&[d.tipo.le()], &d.bytes]));
        }
        if hay_irk {
            hci.mandar(orden::LE_SET_ADDRESS_RESOLUTION, &[1]);
        }
    }

    pub fn desconectar(&mut self, hci: &mut Hci, enlace: u16, motivo: u8) {
        if self.conexiones.contains_key(&enlace) {
            hci.mandar(orden::DISCONNECT, &juntar(&[&enlace.to_le_bytes(), &[motivo]]));
        }
    }

    /// Cancela lo que se esté conectando a `d`.
    pub fn cancelar(&mut self, hci: &mut Hci, d: Direccion) {
        self.cola_le.retain(|&x| x != d);
        self.cola_bredr.retain(|&x| x != d);
        if matches!(self.iniciando, Iniciando::Directo(x, _) if x == d) {
            self.iniciando = Iniciando::Cancelando;
            hci.mandar(orden::LE_CREATE_CONNECTION_CANCEL, &[]);
        }
        if self.conectando_bredr == Some(d) {
            hci.mandar(orden::CREATE_CONNECTION_CANCEL, &d.bytes);
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        match self.iniciando {
            Iniciando::Directo(_, t) => Some(t),
            _ => None,
        }
    }

    pub fn tic(&mut self, hci: &mut Hci, ahora: i64) {
        if let Iniciando::Directo(d, t) = self.iniciando
            && ahora >= t
        {
            self.iniciando = Iniciando::Cancelando;
            hci.mandar(orden::LE_CREATE_CONNECTION_CANCEL, &[]);
            self.eventos.push_back(EventoGap::FalloConexion(d, String::from("el aparato no apareció a tiempo")));
        }
    }

    /// `Command_Status` con error de una orden de conexión.
    pub fn orden_fallida(&mut self, hci: &mut Hci, info: &Info, codigo: u16, estado: u8, ahora: i64) {
        let texto = || format!("no se pudo conectar: {} ({estado:#04x})", texto_error(estado));
        match codigo {
            orden::CREATE_CONNECTION => {
                if let Some(d) = self.conectando_bredr.take() {
                    self.eventos.push_back(EventoGap::FalloConexion(d, texto()));
                }
                self.seguir_bredr(hci);
            }
            orden::LE_CREATE_CONNECTION | orden::LE_EXT_CREATE_CONNECTION => {
                if let Iniciando::Directo(d, _) = self.iniciando {
                    self.eventos.push_back(EventoGap::FalloConexion(d, texto()));
                }
                // Con la lista no se reintenta: fallaría igual una y otra vez.
                let lista = self.iniciando == Iniciando::Lista;
                self.iniciando = Iniciando::Nada;
                if !lista || !self.cola_le.is_empty() {
                    self.seguir_le(hci, info, ahora);
                }
            }
            _ => {}
        }
    }

    fn visto(&mut self, identidad: Direccion, aire: Direccion) {
        if self.vistos.len() >= MAX_VISTOS && !self.vistos.contains_key(&identidad) {
            self.vistos.pop_first();
        }
        self.vistos.insert(identidad, aire);
    }

    fn anuncio_le(&mut self, vinculos: &Vinculos, tipo: u8, bytes: [u8; 6], conectable: bool, rssi: i8, datos: &[u8]) {
        if !self.buscando {
            return;
        }
        let aire = Direccion::nueva(bytes, TipoDireccion::de_le(tipo));
        let identidad = vinculos.identidad(aire);
        self.visto(identidad, aire);
        let mut h = Hallazgo::nuevo(identidad).con_datos(datos);
        h.rssi = (rssi != 127).then_some(rssi);
        h.conectable = conectable;
        self.eventos.push_back(EventoGap::Hallado(h));
    }

    fn respuesta_de_busqueda(&mut self, r: &[u8], con_rssi: bool, datos: &[u8]) {
        let Some(bytes) = r.get(..6).and_then(|b| <[u8; 6]>::try_from(b).ok()) else { return };
        let d = Direccion::nueva(bytes, TipoDireccion::Bredr);
        let pscan = r.get(6).copied().unwrap_or(2);
        let (clase_en, reloj_en) = if con_rssi { (8, 11) } else { (9, 12) };
        let mut h = Hallazgo::nuevo(d).con_datos(datos);
        h.clase = r.get(clase_en..clase_en + 3).map(|c| u32::from_le_bytes([c[0], c[1], c[2], 0]));
        h.rssi = con_rssi.then(|| r.get(13).map(|&v| v as i8)).flatten();
        if h.nombre.is_none() && self.sin_nombre.len() < MAX_NOMBRES && self.preguntados.insert(d) {
            self.sin_nombre.push_back((d, pscan, u16_en(r, reloj_en)));
        }
        self.eventos.push_back(EventoGap::Hallado(h));
    }

    /// Los nombres se preguntan de a uno y solo entre búsquedas.
    fn preguntar_nombre(&mut self, hci: &mut Hci) {
        if self.preguntando.is_some() {
            return;
        }
        if let Some((d, pscan, reloj)) = self.sin_nombre.pop_front() {
            self.preguntando = Some(d);
            let p = juntar(&[&d.bytes, &[pscan, 0], &(reloj | 0x8000).to_le_bytes()]);
            hci.mandar(orden::REMOTE_NAME_REQUEST, &p);
        }
    }

    fn conectado_le(&mut self, hci: &mut Hci, info: &Info, vinculos: &Vinculos, d: &[u8], ampliado: bool, ahora: i64) {
        let mut l = Lector::nuevo(d);
        let (Some(estado), Some(enlace), Some(papel), Some(tipo), Some(bytes)) =
            (l.u8(), l.u16(), l.u8(), l.u8(), l.arreglo::<6>())
        else {
            return;
        };
        let central = papel == 0;
        if estado != 0 {
            // Falló o se canceló la que este equipo iniciaba.
            if let Iniciando::Directo(x, _) = self.iniciando
                && estado != 0x02
            {
                self.eventos.push_back(EventoGap::FalloConexion(x, format!("{} ({estado:#04x})", texto_error(estado))));
            }
            self.iniciando = Iniciando::Nada;
            self.seguir_le(hci, info, ahora);
            return;
        }
        let enlace = enlace & 0x0fff;
        let mut aire = Direccion::nueva(bytes, TipoDireccion::de_le(tipo));
        // Tipos 2 y 3: el controlador Bluetooth ya resolvió la identidad.
        let identidad = if tipo >= 2 { aire } else { vinculos.identidad(aire) };
        if ampliado && tipo >= 2 {
            let mut p = l;
            let (_local, otra) = (p.arreglo::<6>(), p.arreglo::<6>());
            if let Some(b) = otra.filter(|b| *b != [0; 6]) {
                aire = Direccion::nueva(b, TipoDireccion::Aleatoria);
            }
        }
        hci.abrir_enlace(enlace, Clase::Le);
        self.conexiones.insert(enlace, Conexion::nueva(enlace, identidad, aire, central));
        if central {
            self.cola_le.retain(|&x| x != identidad);
            self.iniciando = Iniciando::Nada;
        }
        if info.largo_de_datos() {
            let p = juntar(&[&enlace.to_le_bytes(), &251u16.to_le_bytes(), &2120u16.to_le_bytes()]);
            hci.mandar(orden::LE_SET_DATA_LENGTH, &p);
        }
        self.eventos.push_back(EventoGap::Conectado(enlace));
        // El anuncio se apaga solo al conectarse alguien.
        if !central && self.visible {
            self.anunciar(hci, info, true);
        }
        self.seguir_le(hci, info, ahora);
    }

    /// Atiende un evento propio; `false` si no lo es.
    pub fn evento(
        &mut self,
        hci: &mut Hci,
        info: &Info,
        vinculos: &Vinculos,
        codigo: u8,
        d: &[u8],
        ahora: i64,
    ) -> bool {
        let mut l = Lector::nuevo(d);
        match codigo {
            evento::INQUIRY_RESULT | evento::INQUIRY_RESULT_RSSI => {
                let rssi = codigo == evento::INQUIRY_RESULT_RSSI;
                let n = usize::from(l.u8().unwrap_or(0));
                for r in l.resto().chunks_exact(14).take(n) {
                    self.respuesta_de_busqueda(r, rssi, &[]);
                }
            }
            evento::EXTENDED_INQUIRY_RESULT => {
                if let Some(r) = d.get(1..15) {
                    self.respuesta_de_busqueda(r, true, d.get(15..).unwrap_or(&[]));
                }
            }
            evento::INQUIRY_COMPLETE => {
                self.preguntar_nombre(hci);
                if self.buscando && self.preguntando.is_none() {
                    hci.mandar(orden::INQUIRY, &[0x33, 0x8b, 0x9e, 10, 0]);
                }
            }
            evento::REMOTE_NAME_COMPLETE => {
                let (Some(estado), Some(bytes)) = (l.u8(), l.arreglo::<6>()) else { return true };
                let de = Direccion::nueva(bytes, TipoDireccion::Bredr);
                if estado == 0 {
                    let n = l.resto();
                    let fin = n.iter().position(|&b| b == 0).unwrap_or(n.len());
                    let nombre = String::from_utf8_lossy(&n[..fin]).into_owned();
                    self.eventos.push_back(EventoGap::Nombre(de, nombre));
                }
                if self.preguntando == Some(de) {
                    self.preguntando = None;
                    self.preguntar_nombre(hci);
                    if self.buscando && self.preguntando.is_none() {
                        hci.mandar(orden::INQUIRY, &[0x33, 0x8b, 0x9e, 10, 0]);
                    }
                }
            }
            evento::CONNECTION_REQUEST => {
                let Some(bytes) = l.arreglo::<6>() else { return true };
                let _clase = l.u24();
                if l.u8() == Some(1) {
                    // ACL: se pide ser el central.
                    hci.mandar(orden::ACCEPT_CONNECTION, &juntar(&[&bytes, &[0]]));
                } else {
                    // Voz: la decide quien tiene el enlace ACL abierto.
                    if self.enlace_de(Direccion::nueva(bytes, TipoDireccion::Bredr)).is_some() {
                        return false;
                    }
                    hci.mandar(orden::REJECT_SYNCHRONOUS, &juntar(&[&bytes, &[0x0d]]));
                }
            }
            evento::CONNECTION_COMPLETE => {
                let (Some(estado), Some(enlace), Some(bytes), Some(tipo), Some(cifrado)) =
                    (l.u8(), l.u16(), l.arreglo::<6>(), l.u8(), l.u8())
                else {
                    return true;
                };
                if tipo != 1 {
                    return false;
                }
                let dir = Direccion::nueva(bytes, TipoDireccion::Bredr);
                let iniciada = self.conectando_bredr == Some(dir);
                if iniciada {
                    self.conectando_bredr = None;
                }
                if estado == 0 {
                    let enlace = enlace & 0x0fff;
                    hci.abrir_enlace(enlace, Clase::Bredr);
                    let mut c = Conexion::nueva(enlace, dir, dir, iniciada);
                    c.cifrado = cifrado != 0;
                    self.conexiones.insert(enlace, c);
                    self.eventos.push_back(EventoGap::Conectado(enlace));
                } else if iniciada {
                    let texto = format!("{} ({estado:#04x})", texto_error(estado));
                    self.eventos.push_back(EventoGap::FalloConexion(dir, texto));
                }
                self.seguir_bredr(hci);
            }
            evento::DISCONNECTION_COMPLETE => {
                let (Some(0), Some(enlace), Some(motivo)) = (l.u8(), l.u16(), l.u8()) else { return true };
                let enlace = enlace & 0x0fff;
                let Some(c) = self.conexiones.remove(&enlace) else { return false };
                hci.cerrar_enlace(enlace);
                self.eventos.push_back(EventoGap::Desconectado { enlace, direccion: c.direccion, motivo });
                self.seguir_le(hci, info, ahora);
            }
            evento::LE_META => {
                let Some(sub) = l.u8() else { return true };
                let r = l.resto();
                match sub {
                    evento::le::CONNECTION_COMPLETE => self.conectado_le(hci, info, vinculos, r, false, ahora),
                    evento::le::ENHANCED_CONNECTION_COMPLETE => self.conectado_le(hci, info, vinculos, r, true, ahora),
                    evento::le::ADVERTISING_REPORT => {
                        let n = l.u8().unwrap_or(0);
                        for _ in 0..n {
                            let (Some(clase), Some(tipo), Some(bytes), Some(largo)) =
                                (l.u8(), l.u8(), l.arreglo::<6>(), l.u8())
                            else {
                                break;
                            };
                            let (Some(datos), Some(rssi)) = (l.bytes(usize::from(largo)), l.u8()) else { break };
                            // 0: conectable; 1: dirigido; 4: respuesta de exploración.
                            self.anuncio_le(vinculos, tipo, bytes, matches!(clase, 0 | 1 | 4), rssi as i8, datos);
                        }
                    }
                    evento::le::EXTENDED_ADVERTISING_REPORT => {
                        let n = l.u8().unwrap_or(0);
                        for _ in 0..n {
                            let (Some(clase), Some(tipo), Some(bytes)) = (l.u16(), l.u8(), l.arreglo::<6>()) else {
                                break;
                            };
                            // PHY primaria, secundaria, serie y potencia.
                            let Some(&[_, _, serie, _]) = l.bytes(4) else { break };
                            let Some(rssi) = l.u8() else { break };
                            let Some(periodo) = l.u16() else { break };
                            // La dirección a la que va dirigido.
                            let _ = l.bytes(7);
                            let Some(largo) = l.u8() else { break };
                            let Some(datos) = l.bytes(usize::from(largo)) else { break };
                            if periodo != 0
                                && let Some((id, nombre, cifrada)) = difusion(datos)
                            {
                                let d = Difusion { direccion: bytes, tipo, serie, id, nombre, rssi: rssi as i8, cifrada };
                                self.eventos.push_back(EventoGap::Difusion(d));
                            }
                            if tipo != 0xff {
                                self.anuncio_le(vinculos, tipo, bytes, clase & 1 != 0, rssi as i8, datos);
                            }
                        }
                    }
                    evento::le::CONNECTION_PARAMETER_REQUEST => {
                        // Enlace, mínimo, máximo, latencia y supervisión: se
                        // aceptan los que pide el otro.
                        if let Some(p) = r.get(..10) {
                            hci.mandar(orden::LE_CONN_PARAM_REPLY, &juntar(&[p, &[0, 0, 0, 0]]));
                        }
                    }
                    evento::le::DATA_LENGTH_CHANGE => {
                        if let Some(c) = self.conexiones.get_mut(&(u16_en(r, 0) & 0x0fff)) {
                            c.largo_de_datos = u16_en(r, 2);
                        }
                    }
                    evento::le::PHY_UPDATE_COMPLETE => {
                        if let [0, a, b, tx, rx, ..] = r
                            && let Some(c) = self.conexiones.get_mut(&(u16::from_le_bytes([*a, *b]) & 0x0fff))
                        {
                            c.phy = (*tx, *rx);
                        }
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }
}
