//! La pila Bluetooth sin hardware (Core 5.4): HCI, GAP, L2CAP, SMP, SSP,
//! ATT/GATT, SDP, RFCOMM, voz y canales isócronos.
//!
//! No hace entradas ni salidas: quien la usa le entrega los paquetes HCI que
//! llegan ([`Pila::recibir`]), manda los que ella arma ([`Pila::salida`]),
//! la despierta en [`Pila::plazo`] y atiende lo que cuenta ([`Pila::suceso`]).

#![no_std]

extern crate alloc;

pub mod anuncio;
pub mod arranque;
pub mod att;
pub mod datos;
pub mod ertm;
pub mod gap;
pub mod gatt;
pub mod hci;
pub mod iso;
pub mod l2cap;
pub mod rfcomm;
pub mod sdp;
pub mod seguridad;
pub mod smp;
pub mod vinculos;
pub mod voz;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::familias::bluetooth::{PaqueteHci, TipoHci};

use crate::arranque::{Arranque, Avance, Info};
use crate::att::{Att, EventoAtt, Pedido, Resultado, Salida, Seguridad};
use crate::datos::{Direccion, Lector, TipoDireccion, Uuid, u16_en};
use crate::gap::{Conexion, Difusion, EventoGap, Gap, Hallazgo};
use crate::gatt::{Base, Caracteristica, Servicio as ServicioGatt, propiedad};
use crate::hci::{Hci, evento, orden, texto_error};
use crate::iso::{EventoIso, Iso};
use crate::l2cap::{Dueno, EventoL2cap, IdCanal, L2cap, MTU_PROPIO, Modo, Nivel, Opciones, Servicio, cid};
use crate::rfcomm::{EventoRfcomm, Sesion};
use crate::sdp::{Consulta, Registro};
use crate::seguridad::{Azar, Capacidad, Clasico, EventoSeg, Pregunta, Respuesta};
use crate::smp::{Marco, Smp};
use crate::vinculos::Vinculos;
use crate::voz::CodecVoz;

const PSM_SDP: u16 = 0x0001;
const PSM_RFCOMM: u16 = 0x0003;
const PSM_ATT: u16 = 0x001f;
/// Lo que se guarda de sucesos sin recoger.
const MAX_SUCESOS: usize = 512;

/// Lo que la pila cuenta.
#[derive(Debug)]
pub enum Suceso {
    /// El controlador quedó configurado.
    Listo,
    /// El controlador no responde o se averió: hay que recuperarlo.
    Averia(String),
    Hallado(Hallazgo),
    /// Un anuncio de una difusión de audio (llega repetido mientras se busca).
    Difusion(Difusion),
    Nombre(Direccion, String),
    Conectado(Direccion),
    FalloConexion(Direccion, String),
    Desconectado(Direccion, String),
    Preguntar(Direccion, Pregunta),
    Emparejado(Direccion, Result<(), String>),
    /// Cambió lo que hay que guardar.
    Vinculos,
    /// Cambió la seguridad de la conexión.
    Seguridad(Direccion, Nivel),
    CanalAbierto { de: Direccion, id: IdCanal, psm: u16, entrante: bool },
    CanalDatos { id: IdCanal, datos: Vec<u8> },
    CanalCerrado { id: IdCanal, psm: u16, motivo: String },
    /// `entrante`: lo abrió el otro, sobre un canal propio ofrecido.
    RfcommAbierto { de: Direccion, canal: u8, dlci: u8, entrante: bool },
    RfcommDatos { de: Direccion, dlci: u8, datos: Vec<u8> },
    RfcommCerrado { de: Direccion, dlci: u8 },
    /// Lo que respondió SDP.
    Servicios(Direccion, Result<Vec<Registro>, String>),
    Gatt { de: Direccion, id: u32, resultado: Resultado },
    GattAviso { de: Direccion, handle: u16, valor: Vec<u8> },
    GattEscrito { de: Direccion, handle: u16, valor: Vec<u8> },
    GattSuscripcion { de: Direccion, handle: u16, valor: u16 },
    /// El otro quiere abrir la voz: [`Pila::voz_aceptar`] o `voz_rechazar`.
    PideVoz(Direccion),
    /// `transparente`: el anfitrión codifica la voz (mSBC).
    Voz { de: Direccion, resultado: Result<u16, String>, transparente: bool },
    VozDatos { enlace: u16, datos: Vec<u8> },
    VozCerrada { enlace: u16 },
    Iso(EventoIso),
    /// Un evento LE que la pila no usa (anuncios periódicos y lo demás).
    EventoLe { sub: u8, datos: Vec<u8> },
    /// La respuesta a una orden mandada con [`Pila::orden`].
    Orden { codigo: u16, datos: Vec<u8> },
}

/// Lo que espera a que el enlace tenga seguridad.
struct Pendiente {
    enlace: u16,
    psm: u16,
    dueno: Dueno,
    opciones: Opciones,
}

struct SesionRf {
    canal: IdCanal,
    sesion: Option<Sesion>,
    /// Canales por abrir cuando exista la sesión.
    por_abrir: Vec<u8>,
}

pub struct Pila {
    hci: Hci,
    arranque: Arranque,
    gap: Gap,
    l2cap: L2cap,
    att: Att,
    base: Base,
    smp: Smp,
    clasico: Clasico,
    sdp: sdp::Servidor,
    iso: Iso,
    vinculos: Vinculos,
    consultas: BTreeMap<IdCanal, Consulta>,
    /// Búsquedas que esperan su canal.
    por_consultar: Vec<(u16, Uuid)>,
    rfcomm: BTreeMap<u16, SesionRf>,
    ofrecidos: BTreeSet<u8>,
    pendientes: Vec<Pendiente>,
    quiere_emparejar: BTreeSet<Direccion>,
    canales_fijos: BTreeMap<u16, u64>,
    voces: BTreeSet<u16>,
    crudas: BTreeSet<u16>,
    sucesos: VecDeque<Suceso>,
    clase: u32,
    visible: bool,
    /// El handle del valor del nombre en el servicio GAP.
    nombre_gatt: u16,
}

impl Pila {
    /// `clase` es la clase de aparato de BR/EDR y `apariencia` la de LE.
    pub fn nueva(azar: Azar, nombre: &str, clase: u32, apariencia: u16) -> Pila {
        let mut base = Base::default();
        // Los servicios GAP (nombre y apariencia) y GATT (cambios).
        let gap_handles = base.agregar(ServicioGatt {
            uuid: Uuid::de16(0x1800),
            caracteristicas: Vec::from([
                Caracteristica::nueva(Uuid::de16(0x2a00), propiedad::LEER, nombre.as_bytes()),
                Caracteristica::nueva(Uuid::de16(0x2a01), propiedad::LEER, &apariencia.to_le_bytes()),
            ]),
        });
        base.agregar(ServicioGatt {
            uuid: Uuid::de16(0x1801),
            caracteristicas: Vec::from([Caracteristica::nueva(Uuid::de16(0x2a05), propiedad::INDICAR, &[])]),
        });
        let mut gap = Gap::default();
        gap.nombre = nombre.to_string();
        gap.clase = clase;
        gap.apariencia = apariencia;
        Pila {
            hci: Hci::default(),
            arranque: Arranque::default(),
            gap,
            l2cap: L2cap::default(),
            att: Att::default(),
            base,
            smp: Smp::nuevo(azar),
            clasico: Clasico::default(),
            sdp: sdp::Servidor::default(),
            iso: Iso::default(),
            vinculos: Vinculos::default(),
            consultas: BTreeMap::new(),
            por_consultar: Vec::new(),
            rfcomm: BTreeMap::new(),
            ofrecidos: BTreeSet::new(),
            pendientes: Vec::new(),
            quiere_emparejar: BTreeSet::new(),
            canales_fijos: BTreeMap::new(),
            voces: BTreeSet::new(),
            crudas: BTreeSet::new(),
            sucesos: VecDeque::new(),
            clase,
            visible: false,
            nombre_gatt: gap_handles.first().copied().unwrap_or(0),
        }
    }

    fn contar(&mut self, s: Suceso) {
        if self.sucesos.len() < MAX_SUCESOS {
            self.sucesos.push_back(s);
        }
    }

    pub fn suceso(&mut self) -> Option<Suceso> {
        self.sucesos.pop_front()
    }

    /// Pone en marcha (o vuelve a poner) un controlador recién reiniciado.
    /// `ajustes` son órdenes del fabricante que se mandan tras el reinicio.
    pub fn empezar(&mut self, ajustes: Vec<Vec<u8>>, ahora: i64) {
        self.olvidar_enlaces(ahora);
        self.hci.olvidar_todo();
        self.arranque = Arranque::default();
        self.arranque.empezar(&mut self.hci, ajustes, self.clase);
    }

    /// Se perdió el controlador: todo lo que había abierto terminó.
    pub fn olvidar_enlaces(&mut self, ahora: i64) {
        let conexiones: Vec<(u16, Direccion)> =
            self.gap.conexiones.values().map(|c| (c.enlace, c.direccion)).collect();
        for (enlace, de) in conexiones {
            self.gap.conexiones.remove(&enlace);
            self.enlace_perdido(enlace, de, String::from("se perdió el controlador"), ahora);
        }
        self.iso.olvidar_todo();
        self.voces.clear();
        self.crudas.clear();
        self.quiere_emparejar.clear();
    }

    pub fn listo(&self) -> bool {
        self.arranque.listo()
    }

    pub fn info(&self) -> &Info {
        &self.arranque.info
    }

    pub fn vinculos(&self) -> &Vinculos {
        &self.vinculos
    }

    /// Carga los vínculos guardados (los hechos antes de cargarlos se
    /// conservan); `false` si no se entienden.
    pub fn cargar_vinculos(&mut self, bytes: &[u8], ahora: i64) -> bool {
        let Some(mut v) = Vinculos::de_bytes(bytes) else { return false };
        for nuevo in core::mem::take(&mut self.vinculos.0) {
            v.0.retain(|x| !vinculos::mismo(x.direccion, nuevo.direccion));
            v.0.push(nuevo);
        }
        self.vinculos = v;
        self.esperar(ahora);
        true
    }

    pub fn guardar_vinculos(&self) -> Vec<u8> {
        self.vinculos.a_bytes()
    }

    /// Vuelve a decir a quién se espera (los de confianza).
    fn esperar(&mut self, ahora: i64) {
        if self.listo() {
            self.gap.esperar_a(&mut self.hci, &self.arranque.info, &self.vinculos, ahora);
        }
    }

    pub fn conexiones(&self) -> impl Iterator<Item = &Conexion> {
        self.gap.conexiones.values()
    }

    pub fn nombre(&self) -> &str {
        &self.gap.nombre
    }

    pub fn buscando(&self) -> bool {
        self.gap.buscando
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn nombrar(&mut self, nombre: &str) {
        self.base.fijar(self.nombre_gatt, nombre.as_bytes());
        if self.listo() {
            self.gap.nombrar(&mut self.hci, &self.arranque.info, nombre);
        } else {
            self.gap.nombre = nombre.to_string();
        }
    }

    /// Visible y abierto a que otros se emparejen.
    pub fn fijar_visible(&mut self, si: bool) {
        self.visible = si;
        self.smp.emparejable = si;
        if self.listo() {
            self.gap.fijar_visible(&mut self.hci, &self.arranque.info, si);
        }
    }

    /// Con qué puede preguntar quien está delante.
    pub fn fijar_capacidad(&mut self, c: Capacidad) {
        self.smp.capacidad = c;
        self.clasico.capacidad = c;
    }

    /// Los servicios que se anuncian.
    pub fn anunciar_servicios(&mut self, servicios: Vec<Uuid>) {
        self.gap.servicios = servicios;
        self.fijar_visible(self.visible);
    }

    pub fn buscar(&mut self, si: bool) {
        if self.listo() {
            self.gap.buscar(&mut self.hci, &self.arranque.info, si);
        }
    }

    pub fn conectar(&mut self, d: Direccion, ahora: i64) {
        if self.listo() && self.gap.enlace_de(d).is_none() {
            self.gap.conectar(&mut self.hci, &self.arranque.info, d, ahora);
        }
    }

    pub fn desconectar(&mut self, d: Direccion) {
        self.quiere_emparejar.remove(&d);
        match self.gap.enlace_de(d) {
            // El usuario de este equipo cortó.
            Some(e) => self.gap.desconectar(&mut self.hci, e, 0x13),
            None => self.gap.cancelar(&mut self.hci, d),
        }
    }

    pub fn emparejar(&mut self, d: Direccion, ahora: i64) {
        match self.gap.enlace_de(d) {
            Some(e) => self.emparejar_enlace(e, ahora),
            None => {
                self.quiere_emparejar.insert(d);
                self.conectar(d, ahora);
            }
        }
        self.procesar(ahora);
    }

    fn emparejar_enlace(&mut self, enlace: u16, ahora: i64) {
        if self.gap.conexiones.get(&enlace).is_some_and(Conexion::le) {
            let (smp, mut m) = self.marco(ahora);
            smp.asegurar(&mut m, enlace, Nivel::Cifrado, true);
        } else {
            self.clasico.autenticar(&mut self.hci, enlace, true);
        }
    }

    fn marco(&mut self, ahora: i64) -> (&mut Smp, Marco<'_>) {
        let m = Marco { hci: &mut self.hci, l2cap: &mut self.l2cap, vinculos: &mut self.vinculos, ahora };
        (&mut self.smp, m)
    }

    /// Contesta lo que se preguntó al usuario.
    pub fn responder(&mut self, d: Direccion, r: &Respuesta, ahora: i64) -> bool {
        let hecho = self.clasico.responder(&mut self.hci, d, r) || {
            let (smp, mut m) = self.marco(ahora);
            smp.responder(&mut m, d, r)
        };
        self.procesar(ahora);
        hecho
    }

    /// Un aparato de confianza se conecta solo cuando aparece.
    pub fn confiar(&mut self, d: Direccion, si: bool, ahora: i64) -> bool {
        let Some(v) = self.vinculos.buscar_mut(d) else { return false };
        v.confiado = si;
        self.contar(Suceso::Vinculos);
        self.esperar(ahora);
        true
    }

    /// Borra las claves de un aparato y lo desconecta.
    pub fn olvidar(&mut self, d: Direccion, ahora: i64) {
        self.desconectar(d);
        self.vinculos.quitar(d);
        self.contar(Suceso::Vinculos);
        self.esperar(ahora);
    }

    fn nivel(&self, enlace: u16) -> Nivel {
        self.clasico.enlaces.get(&enlace).map_or_else(|| self.smp.nivel(enlace).0, |e| e.nivel)
    }

    /// Pide que la conexión alcance un nivel de seguridad.
    pub fn asegurar(&mut self, d: Direccion, nivel: Nivel, ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        self.asegurar_enlace(e, nivel, ahora);
        self.procesar(ahora);
        Ok(())
    }

    fn asegurar_enlace(&mut self, enlace: u16, nivel: Nivel, ahora: i64) {
        let actual = self.nivel(enlace);
        if actual >= nivel {
            self.l2cap.fijar_seguridad(&mut self.hci, enlace, actual, false);
        } else if self.clasico.enlaces.contains_key(&enlace) {
            // Ya cifrado con menos: autenticar otra vez no sube el nivel.
            if actual >= Nivel::Cifrado {
                self.l2cap.fijar_seguridad(&mut self.hci, enlace, actual, true);
            } else {
                self.clasico.autenticar(&mut self.hci, enlace, false);
            }
        } else {
            let (smp, mut m) = self.marco(ahora);
            smp.asegurar(&mut m, enlace, nivel, false);
        }
    }

    // ----- L2CAP -----

    /// Ofrece un PSM a los demás.
    pub fn escuchar(&mut self, le: bool, psm: u16, opciones: Opciones) {
        self.l2cap.registrar(le, psm, Servicio { dueno: Dueno::Perfil, opciones });
    }

    pub fn dejar_de_escuchar(&mut self, le: bool, psm: u16) {
        self.l2cap.quitar_servicio(le, psm);
    }

    fn abrir_con(&mut self, enlace: u16, psm: u16, dueno: Dueno, opciones: Opciones, ahora: i64) -> Result<(), &'static str> {
        if self.nivel(enlace) < opciones.nivel {
            self.pendientes.push(Pendiente { enlace, psm, dueno, opciones });
            self.asegurar_enlace(enlace, opciones.nivel, ahora);
            return Ok(());
        }
        self.l2cap.abrir(&mut self.hci, enlace, psm, dueno, opciones, ahora).map(|_| ())
    }

    /// Abre un canal hacia el PSM de un aparato conectado; llega
    /// [`Suceso::CanalAbierto`].
    pub fn abrir_canal(&mut self, d: Direccion, psm: u16, opciones: Opciones, ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        self.abrir_con(e, psm, Dueno::Perfil, opciones, ahora)?;
        self.procesar(ahora);
        Ok(())
    }

    pub fn enviar(&mut self, id: IdCanal, datos: &[u8], ahora: i64) -> Result<(), &'static str> {
        self.l2cap.enviar(&mut self.hci, id, datos, ahora)
    }

    /// Si el canal admite más sin acumular.
    pub fn libre(&self, id: IdCanal) -> bool {
        self.l2cap.libre(id)
    }

    pub fn mtu(&self, id: IdCanal) -> u16 {
        self.l2cap.mtu(id)
    }

    pub fn cerrar(&mut self, id: IdCanal, ahora: i64) {
        self.l2cap.cerrar(&mut self.hci, id, ahora);
        self.procesar(ahora);
    }

    // ----- GATT -----

    /// Ofrece un servicio GATT; devuelve el handle de cada característica.
    pub fn ofrecer_gatt(&mut self, s: ServicioGatt) -> Vec<u16> {
        self.base.agregar(s)
    }

    /// Cambia un valor propio y avisa a quien lo pidió.
    pub fn gatt_fijar(&mut self, handle: u16, valor: &[u8], ahora: i64) {
        self.base.fijar(handle, valor);
        let mut s = Salida { hci: &mut self.hci, l2cap: &mut self.l2cap, ahora };
        self.att.avisar(&mut s, &self.base, handle, valor);
    }

    /// Pide algo al servidor GATT de un aparato; llega [`Suceso::Gatt`].
    pub fn gatt_pedir(&mut self, d: Direccion, pedido: Pedido, ahora: i64) -> Result<u32, &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        let mut s = Salida { hci: &mut self.hci, l2cap: &mut self.l2cap, ahora };
        let id = self.att.pedir(&mut s, e, pedido);
        self.procesar(ahora);
        Ok(id)
    }

    pub fn gatt_escribir_sin_respuesta(&mut self, d: Direccion, handle: u16, valor: &[u8], ahora: i64) {
        let Some(e) = self.gap.enlace_de(d) else { return };
        let mut s = Salida { hci: &mut self.hci, l2cap: &mut self.l2cap, ahora };
        self.att.escribir_sin_respuesta(&mut s, e, handle, valor);
    }

    /// GATT sobre BR/EDR va por un canal L2CAP que hay que abrir antes.
    pub fn gatt_abrir_bredr(&mut self, d: Direccion, ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        let opciones = Opciones { mtu: 517, modo: Modo::Basico, nivel: Nivel::Cifrado };
        self.abrir_con(e, PSM_ATT, Dueno::Att, opciones, ahora)
    }

    // ----- SDP -----

    pub fn publicar(&mut self, r: Registro) -> u32 {
        self.sdp.agregar(r)
    }

    pub fn retirar(&mut self, handle: u32) {
        self.sdp.quitar(handle);
    }

    /// Pregunta por un servicio; llega [`Suceso::Servicios`].
    pub fn consultar(&mut self, d: Direccion, uuid: Uuid, ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        let opciones = Opciones { mtu: MTU_PROPIO, modo: Modo::Basico, nivel: Nivel::Libre };
        self.por_consultar.push((e, uuid));
        self.abrir_con(e, PSM_SDP, Dueno::Sdp, opciones, ahora)
    }

    // ----- RFCOMM -----

    /// Ofrece un canal de servidor (1 a 30).
    pub fn rfcomm_ofrecer(&mut self, canal: u8) {
        self.ofrecidos.insert(canal);
    }

    pub fn rfcomm_retirar(&mut self, canal: u8) {
        self.ofrecidos.remove(&canal);
    }

    pub fn rfcomm_abrir(&mut self, d: Direccion, canal: u8, ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        match self.rfcomm.get_mut(&e) {
            Some(SesionRf { sesion: Some(s), .. }) => {
                s.abrir(canal, ahora).ok_or("ese canal no se puede abrir")?;
                self.bombear_rfcomm(ahora);
            }
            Some(r) => r.por_abrir.push(canal),
            None => {
                let opciones = Opciones { mtu: MTU_PROPIO, modo: Modo::Basico, nivel: Nivel::Cifrado };
                let id = IdCanal { enlace: e, cid: 0 };
                self.rfcomm.insert(e, SesionRf { canal: id, sesion: None, por_abrir: Vec::from([canal]) });
                self.abrir_con(e, PSM_RFCOMM, Dueno::Rfcomm, opciones, ahora)?;
            }
        }
        Ok(())
    }

    pub fn rfcomm_enviar(&mut self, d: Direccion, dlci: u8, datos: &[u8], ahora: i64) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        let s = self.rfcomm.get_mut(&e).and_then(|r| r.sesion.as_mut()).ok_or("no hay sesión RFCOMM")?;
        s.enviar(dlci, datos)?;
        self.bombear_rfcomm(ahora);
        Ok(())
    }

    pub fn rfcomm_cerrar(&mut self, d: Direccion, dlci: u8, ahora: i64) {
        let Some(e) = self.gap.enlace_de(d) else { return };
        if let Some(s) = self.rfcomm.get_mut(&e).and_then(|r| r.sesion.as_mut()) {
            s.cerrar(dlci, ahora);
            self.procesar(ahora);
        }
    }

    // ----- Voz e isócronos -----

    /// Pide la voz. Si el otro la rechaza, se puede repetir con `intento + 1`.
    pub fn voz_pedir(&mut self, d: Direccion, codec: CodecVoz, intento: usize) -> Result<(), &'static str> {
        let e = self.gap.enlace_de(d).ok_or("no hay conexión")?;
        voz::pedir(&mut self.hci, e, codec, intento).then_some(()).ok_or("no quedan combinaciones de voz")
    }

    pub fn voz_aceptar(&mut self, d: Direccion, codec: CodecVoz) {
        voz::aceptar(&mut self.hci, &d.bytes, codec);
    }

    pub fn voz_rechazar(&mut self, d: Direccion) {
        voz::rechazar(&mut self.hci, &d.bytes);
    }

    pub fn voz_enviar(&mut self, enlace: u16, muestras: &[u8]) {
        if self.voces.contains(&enlace) {
            self.hci.enviar_voz(enlace, muestras);
        }
    }

    pub fn voz_colgar(&mut self, enlace: u16) {
        if self.voces.contains(&enlace) {
            let [a, b] = enlace.to_le_bytes();
            self.hci.mandar(orden::DISCONNECT, &[a, b, 0x13]);
        }
    }

    /// El enlace LE de un aparato conectado, para los CIS.
    pub fn enlace_de(&self, d: Direccion) -> Option<u16> {
        self.gap.enlace_de(d)
    }

    /// Los canales isócronos con el HCI donde mandar sus órdenes.
    pub fn isocronos(&mut self) -> (&mut Iso, &mut Hci) {
        (&mut self.iso, &mut self.hci)
    }

    /// Corta un canal isócrono (establecido o pedido).
    pub fn iso_cortar(&mut self, enlace: u16) {
        let [a, b] = enlace.to_le_bytes();
        // Motivo 0x13: lo cortó quien usaba el equipo.
        self.hci.mandar(orden::DISCONNECT, &[a, b, 0x13]);
    }

    pub fn iso_enviar(&mut self, enlace: u16, secuencia: u16, sdu: &[u8]) -> bool {
        self.iso.es(enlace) && self.hci.enviar_iso(enlace, secuencia, sdu)
    }

    /// Una orden HCI que la pila no arma; llega [`Suceso::Orden`].
    pub fn orden(&mut self, codigo: u16, parametros: &[u8]) {
        self.crudas.insert(codigo);
        self.hci.mandar(codigo, parametros);
    }

    // ----- Entradas y salidas -----

    pub fn salida(&mut self, ahora: i64) -> Option<PaqueteHci> {
        self.hci.salida(ahora)
    }

    /// El transporte no tuvo lugar para este paquete.
    pub fn devolver(&mut self, p: PaqueteHci) {
        self.hci.devolver(p);
    }

    pub fn plazo(&self) -> Option<i64> {
        let rf = self.rfcomm.values().filter_map(|r| r.sesion.as_ref()?.plazo()).min();
        [self.hci.plazo(), self.gap.plazo(), self.l2cap.plazo(), self.att.plazo(), self.smp.plazo(), rf]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn tic(&mut self, ahora: i64) {
        if let Some(codigo) = self.hci.vencida(ahora) {
            self.contar(Suceso::Averia(format!("la orden HCI {codigo:#06x} no tuvo respuesta")));
        }
        self.gap.tic(&mut self.hci, ahora);
        self.l2cap.tic(&mut self.hci, ahora);
        self.att.tic(ahora);
        let (smp, mut m) = self.marco(ahora);
        smp.tic(&mut m);
        for r in self.rfcomm.values_mut() {
            if let Some(s) = &mut r.sesion {
                s.tic(ahora);
            }
        }
        self.procesar(ahora);
    }

    pub fn recibir(&mut self, p: &PaqueteHci, ahora: i64) {
        match p.tipo {
            TipoHci::Evento => {
                if let [codigo, largo, resto @ ..] = p.datos.as_slice()
                    && let Some(d) = resto.get(..usize::from(*largo))
                {
                    self.evento(*codigo, d, ahora);
                }
            }
            TipoHci::Acl => {
                let cabeza = u16_en(&p.datos, 0);
                let enlace = cabeza & 0x0fff;
                // Por USB los datos isócronos llegan como ACL.
                if self.iso.es(enlace) {
                    if let Some(e) = self.iso.recibir(&p.datos) {
                        self.contar(Suceso::Iso(e));
                    }
                } else if let Some(d) = p.datos.get(4..4 + usize::from(u16_en(&p.datos, 2))) {
                    let marca = (cabeza >> 12) as u8 & 3;
                    self.l2cap.recibir_acl(&mut self.hci, enlace, marca, d, ahora);
                }
            }
            TipoHci::Sco => {
                let enlace = u16_en(&p.datos, 0) & 0x0fff;
                if self.voces.contains(&enlace)
                    && let Some(d) = p.datos.get(3..)
                {
                    self.contar(Suceso::VozDatos { enlace, datos: d.to_vec() });
                }
            }
            TipoHci::Iso => {
                if let Some(e) = self.iso.recibir(&p.datos) {
                    self.contar(Suceso::Iso(e));
                }
            }
            TipoHci::Orden => {}
        }
        self.procesar(ahora);
    }

    /// La respuesta a una orden: `datos` empieza por el estado.
    fn respuesta(&mut self, codigo: u16, datos: &[u8], completa: bool, ahora: i64) {
        self.hci.contestada(codigo);
        if !self.arranque.listo() {
            match self.arranque.respuesta(&mut self.hci, codigo, datos) {
                Avance::Sigue => {}
                Avance::Listo => self.configurada(ahora),
                Avance::Fallo(orden, estado) => {
                    let t = format!("la orden {orden:#06x} falló al poner en marcha: {}", texto_error(estado));
                    self.contar(Suceso::Averia(t));
                }
            }
            return;
        }
        let estado = datos.first().copied().unwrap_or(0);
        if self.crudas.remove(&codigo) {
            self.contar(Suceso::Orden { codigo, datos: datos.to_vec() });
            return;
        }
        match codigo {
            orden::READ_ENCRYPTION_KEY_SIZE if completa => self.clasico.tamano_leido(&mut self.hci, datos),
            orden::LE_SET_CIG_PARAMETERS if completa => {
                let e = self.iso.cig_creado(datos);
                self.contar(Suceso::Iso(e));
            }
            _ if estado != 0 => {
                self.gap.orden_fallida(&mut self.hci, &self.arranque.info, codigo, estado, ahora)
            }
            _ => {}
        }
    }

    /// El controlador quedó configurado.
    fn configurada(&mut self, ahora: i64) {
        let info = &self.arranque.info;
        self.smp.propia = info.direccion;
        self.l2cap.sin_vaciado = info.sin_vaciado();
        let libre = Opciones { mtu: MTU_PROPIO, modo: Modo::Basico, nivel: Nivel::Libre };
        let cifrado = Opciones { nivel: Nivel::Cifrado, ..libre };
        self.l2cap.registrar(false, PSM_SDP, Servicio { dueno: Dueno::Sdp, opciones: libre });
        self.l2cap.registrar(false, PSM_RFCOMM, Servicio { dueno: Dueno::Rfcomm, opciones: cifrado });
        self.l2cap.registrar(false, PSM_ATT, Servicio { dueno: Dueno::Att, opciones: cifrado });
        self.gap.reponer(&mut self.hci, info, &self.vinculos);
        if self.visible {
            self.gap.fijar_visible(&mut self.hci, info, true);
        }
        self.esperar(ahora);
        self.contar(Suceso::Listo);
    }

    fn evento(&mut self, codigo: u8, d: &[u8], ahora: i64) {
        let mut l = Lector::nuevo(d);
        match codigo {
            evento::COMMAND_COMPLETE => {
                if let (Some(_), Some(op)) = (l.u8(), l.u16())
                    && op != 0
                {
                    self.respuesta(op, l.resto(), true, ahora);
                }
                return;
            }
            evento::COMMAND_STATUS => {
                if let (Some(estado), Some(_), Some(op)) = (l.u8(), l.u8(), l.u16())
                    && op != 0
                {
                    self.respuesta(op, &[estado], false, ahora);
                }
                return;
            }
            evento::NUMBER_OF_COMPLETED_PACKETS => {
                let n = l.u8().unwrap_or(0);
                for _ in 0..n {
                    let (Some(h), Some(c)) = (l.u16(), l.u16()) else { break };
                    self.hci.completados(h & 0x0fff, c);
                }
                self.l2cap.bombear(&mut self.hci, ahora);
                self.bombear_rfcomm(ahora);
                return;
            }
            evento::HARDWARE_ERROR => {
                let c = d.first().copied().unwrap_or(0);
                self.contar(Suceso::Averia(format!("error de hardware {c:#04x} del controlador")));
                return;
            }
            _ => {}
        }
        if !self.arranque.listo() {
            return;
        }
        if self.gap.evento(&mut self.hci, &self.arranque.info, &self.vinculos, codigo, d, ahora) {
            return;
        }
        match codigo {
            evento::LE_META => {
                let Some(sub) = l.u8() else { return };
                let r = l.resto();
                if sub == evento::le::LTK_REQUEST {
                    let enlace = u16_en(r, 0) & 0x0fff;
                    let resto = r.get(2..).unwrap_or(&[]);
                    let (smp, mut m) = self.marco(ahora);
                    smp.ltk_pedida(&mut m, enlace, resto);
                } else if let Some(e) = self.iso.evento_le(&mut self.hci, sub, r) {
                    self.contar(Suceso::Iso(e));
                } else {
                    self.contar(Suceso::EventoLe { sub, datos: r.to_vec() });
                }
            }
            evento::ENCRYPTION_CHANGE | evento::KEY_REFRESH_COMPLETE => {
                let (Some(estado), Some(enlace)) = (l.u8(), l.u16()) else { return };
                let enlace = enlace & 0x0fff;
                if self.clasico.enlaces.contains_key(&enlace) {
                    if codigo == evento::ENCRYPTION_CHANGE {
                        self.clasico.evento(&mut self.hci, &mut self.vinculos, self.visible, codigo, d);
                    }
                } else {
                    let bien = estado == 0 && (codigo == evento::KEY_REFRESH_COMPLETE || l.u8() != Some(0));
                    let (smp, mut m) = self.marco(ahora);
                    smp.cifrado(&mut m, enlace, bien);
                }
            }
            // La voz que pide un aparato conectado.
            evento::CONNECTION_REQUEST => {
                if let Some(b) = l.arreglo::<6>() {
                    self.contar(Suceso::PideVoz(Direccion::nueva(b, TipoDireccion::Bredr)));
                }
            }
            evento::SYNCHRONOUS_COMPLETE => {
                let (Some(estado), Some(enlace), Some(b)) = (l.u8(), l.u16(), l.arreglo::<6>()) else { return };
                let de = Direccion::nueva(b, TipoDireccion::Bredr);
                let resultado = if estado == 0 {
                    self.voces.insert(enlace & 0x0fff);
                    Ok(enlace & 0x0fff)
                } else {
                    Err(format!("{} ({estado:#04x})", texto_error(estado)))
                };
                // Modo aéreo, tras tipo de enlace, intervalos y largos.
                let transparente = d.get(16) == Some(&0x03);
                self.contar(Suceso::Voz { de, resultado, transparente });
            }
            evento::DISCONNECTION_COMPLETE => {
                let (Some(0), Some(enlace), Some(motivo)) = (l.u8(), l.u16(), l.u8()) else { return };
                let enlace = enlace & 0x0fff;
                if self.voces.remove(&enlace) {
                    self.contar(Suceso::VozCerrada { enlace });
                } else if let Some(e) = self.iso.desconectado(&mut self.hci, enlace, motivo) {
                    self.contar(Suceso::Iso(e));
                }
            }
            _ => {
                self.clasico.evento(&mut self.hci, &mut self.vinculos, self.visible, codigo, d);
            }
        }
    }

    fn conectado(&mut self, enlace: u16, ahora: i64) {
        let Some(c) = self.gap.conexiones.get(&enlace) else { return };
        let (de, aire, central, le) = (c.direccion, c.en_el_aire, c.central, c.le());
        self.l2cap.agregar_enlace(&mut self.hci, enlace, le, central);
        self.smp.agregar(enlace, de, aire, central, !le);
        if le {
            self.att.abrir(enlace, None);
        } else {
            self.clasico.agregar(enlace, de);
        }
        self.contar(Suceso::Conectado(de));
        if self.quiere_emparejar.remove(&de) || self.quiere_emparejar.remove(&aire) {
            self.emparejar_enlace(enlace, ahora);
        } else if le && central && self.vinculos.buscar(de).is_some_and(|v| v.ltk.is_some()) {
            // Con clave guardada se cifra enseguida.
            let (smp, mut m) = self.marco(ahora);
            smp.asegurar(&mut m, enlace, Nivel::Cifrado, false);
        }
    }

    fn enlace_perdido(&mut self, enlace: u16, de: Direccion, motivo: String, ahora: i64) {
        self.l2cap.quitar_enlace(enlace);
        self.att.cerrar(enlace);
        self.smp.quitar(enlace);
        self.clasico.quitar(enlace);
        if let Some(mut r) = self.rfcomm.remove(&enlace)
            && let Some(s) = &mut r.sesion
        {
            while let Some(e) = s.eventos.pop_front() {
                if let EventoRfcomm::Cerrado(dlci) = e {
                    self.contar(Suceso::RfcommCerrado { de, dlci });
                }
            }
        }
        self.pendientes.retain(|p| p.enlace != enlace);
        self.por_consultar.retain(|p| p.0 != enlace);
        self.canales_fijos.remove(&enlace);
        self.base.olvidar_enlace(enlace);
        self.contar(Suceso::Desconectado(de, motivo));
        self.esperar(ahora);
    }

    fn direccion_de(&self, enlace: u16) -> Direccion {
        self.gap
            .conexiones
            .get(&enlace)
            .map_or_else(|| Direccion::nueva([0; 6], TipoDireccion::Bredr), |c| c.direccion)
    }

    /// Lleva lo que cada capa dejó por atender hasta que no quede nada.
    fn procesar(&mut self, ahora: i64) {
        loop {
            if let Some(e) = self.gap.eventos.pop_front() {
                self.de_gap(e, ahora);
            } else if let Some(e) = self.l2cap.eventos.pop_front() {
                self.de_l2cap(e, ahora);
            } else if let Some(e) = self.smp.eventos.pop_front().or_else(|| self.clasico.eventos.pop_front()) {
                self.de_seguridad(e, ahora);
            } else if let Some(e) = self.att.eventos.pop_front() {
                self.de_att(e);
            } else {
                break;
            }
        }
        self.bombear_rfcomm(ahora);
    }

    fn de_gap(&mut self, e: EventoGap, ahora: i64) {
        match e {
            EventoGap::Hallado(h) => self.contar(Suceso::Hallado(h)),
            EventoGap::Difusion(d) => self.contar(Suceso::Difusion(d)),
            EventoGap::Nombre(d, n) => {
                if let Some(v) = self.vinculos.buscar_mut(d)
                    && v.nombre != n
                {
                    v.nombre = n.clone();
                    self.contar(Suceso::Vinculos);
                }
                self.contar(Suceso::Nombre(d, n));
            }
            EventoGap::Conectado(enlace) => self.conectado(enlace, ahora),
            EventoGap::FalloConexion(d, t) => {
                self.quiere_emparejar.remove(&d);
                self.contar(Suceso::FalloConexion(d, t));
            }
            EventoGap::Desconectado { enlace, direccion, motivo } => {
                let t = format!("{} ({motivo:#04x})", texto_error(motivo));
                self.enlace_perdido(enlace, direccion, t, ahora);
            }
        }
    }

    fn de_seguridad(&mut self, e: EventoSeg, ahora: i64) {
        match e {
            EventoSeg::Preguntar(d, p) => self.contar(Suceso::Preguntar(d, p)),
            EventoSeg::Emparejado(d, r) => self.contar(Suceso::Emparejado(d, r)),
            EventoSeg::Vinculo(_) => {
                self.contar(Suceso::Vinculos);
                self.esperar(ahora);
            }
            EventoSeg::Seguridad { enlace, fallo } => {
                let nivel = self.nivel(enlace);
                if let Some(c) = self.gap.conexiones.get_mut(&enlace) {
                    c.cifrado = nivel >= Nivel::Cifrado;
                    c.autenticado = nivel >= Nivel::Autenticado;
                    c.seguro = nivel >= Nivel::Seguro;
                    c.tamano_clave =
                        self.clasico.enlaces.get(&enlace).map_or_else(|| self.smp.nivel(enlace).1, |x| x.tamano_clave);
                }
                self.l2cap.fijar_seguridad(&mut self.hci, enlace, nivel, fallo);
                self.contar(Suceso::Seguridad(self.direccion_de(enlace), nivel));
                let mut i = 0;
                while i < self.pendientes.len() {
                    if self.pendientes[i].enlace != enlace || (nivel < self.pendientes[i].opciones.nivel && !fallo) {
                        i += 1;
                        continue;
                    }
                    let p = self.pendientes.remove(i);
                    if nivel >= p.opciones.nivel {
                        // Sin conexión ya no hay a quién abrirle.
                        let _ = self.l2cap.abrir(&mut self.hci, enlace, p.psm, p.dueno, p.opciones, ahora);
                    } else if p.dueno == Dueno::Perfil {
                        let motivo = String::from("no se alcanzó la seguridad que pide el canal");
                        let id = IdCanal { enlace, cid: 0 };
                        self.contar(Suceso::CanalCerrado { id, psm: p.psm, motivo });
                    } else if p.dueno == Dueno::Rfcomm {
                        self.rfcomm.remove(&enlace);
                    }
                }
                if !fallo && nivel >= Nivel::Cifrado && self.clasico.enlaces.contains_key(&enlace) {
                    let fijos = self.canales_fijos.get(&enlace).copied().unwrap_or(0);
                    let (smp, mut m) = self.marco(ahora);
                    smp.bredr_cifrado(&mut m, enlace, fijos);
                }
            }
        }
    }

    fn de_att(&mut self, e: EventoAtt) {
        match e {
            EventoAtt::Resultado { enlace, id, resultado } => {
                let de = self.direccion_de(enlace);
                self.contar(Suceso::Gatt { de, id, resultado });
            }
            EventoAtt::Aviso { enlace, handle, valor } => {
                let de = self.direccion_de(enlace);
                self.contar(Suceso::GattAviso { de, handle, valor });
            }
            EventoAtt::Escrito { enlace, handle, valor } => {
                let de = self.direccion_de(enlace);
                self.contar(Suceso::GattEscrito { de, handle, valor });
            }
            EventoAtt::Suscripcion { enlace, handle, valor } => {
                let de = self.direccion_de(enlace);
                self.contar(Suceso::GattSuscripcion { de, handle, valor });
            }
            EventoAtt::Vinculos => self.contar(Suceso::Vinculos),
        }
    }

    fn a_att(&mut self, enlace: u16, pdu: &[u8], ahora: i64) {
        let par = self.gap.conexiones.get(&enlace).map(|c| c.direccion);
        let emparejado = par.and_then(|d| self.vinculos.buscar(d)).is_some_and(|v| v.emparejado());
        let seg = Seguridad { nivel: self.nivel(enlace), emparejado };
        let mut s = Salida { hci: &mut self.hci, l2cap: &mut self.l2cap, ahora };
        self.att.recibir(&mut s, &mut self.base, &mut self.vinculos, par, seg, enlace, pdu);
    }

    fn de_l2cap(&mut self, e: EventoL2cap, ahora: i64) {
        match e {
            EventoL2cap::Fijo { enlace, cid: canal, datos } => match canal {
                cid::ATT => self.a_att(enlace, &datos, ahora),
                cid::SMP | cid::SMP_BREDR => {
                    let (smp, mut m) = self.marco(ahora);
                    smp.recibir(&mut m, enlace, canal == cid::SMP_BREDR, &datos);
                }
                _ => {}
            },
            EventoL2cap::Abierto { id, psm, dueno, entrante } => match dueno {
                Dueno::Perfil => {
                    let de = self.direccion_de(id.enlace);
                    self.contar(Suceso::CanalAbierto { de, id, psm, entrante });
                }
                Dueno::Sdp if !entrante => {
                    let lugar = self.por_consultar.iter().position(|p| p.0 == id.enlace);
                    if let Some(i) = lugar {
                        let (_, uuid) = self.por_consultar.remove(i);
                        let mut c = Consulta::nueva(uuid);
                        let pedido = c.empezar();
                        self.consultas.insert(id, c);
                        // Si falla, el canal se cierra y lo dice.
                        let _ = self.l2cap.enviar(&mut self.hci, id, &pedido, ahora);
                    }
                }
                Dueno::Sdp => {}
                Dueno::Rfcomm => {
                    let mtu = self.l2cap.mtu(id);
                    let mut s = Sesion::nueva(!entrante, mtu, ahora);
                    let r = self.rfcomm.entry(id.enlace).or_insert(SesionRf { canal: id, sesion: None, por_abrir: Vec::new() });
                    r.canal = id;
                    for canal in r.por_abrir.drain(..) {
                        s.abrir(canal, ahora);
                    }
                    r.sesion = Some(s);
                }
                Dueno::Att => self.att.abrir(id.enlace, Some(id)),
            },
            EventoL2cap::Datos { id, dueno, datos } => match dueno {
                Dueno::Perfil => self.contar(Suceso::CanalDatos { id, datos }),
                Dueno::Sdp => self.de_sdp(id, &datos, ahora),
                Dueno::Rfcomm => {
                    if let Some(s) = self.rfcomm.get_mut(&id.enlace).and_then(|r| r.sesion.as_mut()) {
                        s.recibir(&datos, &self.ofrecidos);
                    }
                    self.bombear_rfcomm(ahora);
                }
                Dueno::Att => self.a_att(id.enlace, &datos, ahora),
            },
            EventoL2cap::Cerrado { id, psm, dueno, motivo } => match dueno {
                Dueno::Perfil => self.contar(Suceso::CanalCerrado { id, psm, motivo }),
                Dueno::Sdp => {
                    if self.consultas.remove(&id).is_some() {
                        let de = self.direccion_de(id.enlace);
                        self.contar(Suceso::Servicios(de, Err(motivo)));
                    }
                }
                Dueno::Rfcomm => {
                    if let Some(mut r) = self.rfcomm.remove(&id.enlace)
                        && let Some(s) = &mut r.sesion
                    {
                        let de = self.direccion_de(id.enlace);
                        while let Some(e) = s.eventos.pop_front() {
                            if let EventoRfcomm::Cerrado(dlci) = e {
                                self.contar(Suceso::RfcommCerrado { de, dlci });
                            }
                        }
                    }
                }
                Dueno::Att => self.att.cerrar(id.enlace),
            },
            EventoL2cap::PideSeguridad { enlace, nivel } => self.asegurar_enlace(enlace, nivel, ahora),
            EventoL2cap::CanalesFijos { enlace, mascara } => {
                self.canales_fijos.insert(enlace, mascara);
            }
        }
    }

    /// SDP: respuesta a una búsqueda propia, o pedido a este equipo.
    fn de_sdp(&mut self, id: IdCanal, datos: &[u8], ahora: i64) {
        let Some(c) = self.consultas.get_mut(&id) else {
            if let Some(r) = self.sdp.atender(datos, self.l2cap.mtu(id)) {
                let _ = self.l2cap.enviar(&mut self.hci, id, &r, ahora);
            }
            return;
        };
        let resultado = match c.respuesta(datos) {
            sdp::Avance::Pedir(p) => {
                let _ = self.l2cap.enviar(&mut self.hci, id, &p, ahora);
                return;
            }
            sdp::Avance::Listo(r) => Ok(r),
            sdp::Avance::Fallo(t) => Err(String::from(t)),
        };
        self.consultas.remove(&id);
        let de = self.direccion_de(id.enlace);
        self.contar(Suceso::Servicios(de, resultado));
        self.l2cap.cerrar(&mut self.hci, id, ahora);
    }

    /// Manda las tramas y cuenta los sucesos de las sesiones RFCOMM.
    fn bombear_rfcomm(&mut self, ahora: i64) {
        let enlaces: Vec<u16> = self.rfcomm.keys().copied().collect();
        for enlace in enlaces {
            let de = self.direccion_de(enlace);
            let Some(r) = self.rfcomm.get_mut(&enlace) else { continue };
            let id = r.canal;
            let Some(s) = &mut r.sesion else { continue };
            while self.l2cap.libre(id) {
                let Some(t) = s.salida.pop_front() else { break };
                // El canal está abierto: la sesión existe mientras lo esté.
                let _ = self.l2cap.enviar(&mut self.hci, id, &t, ahora);
            }
            let eventos: Vec<EventoRfcomm> = s.eventos.drain(..).collect();
            let bit = s.bit_entrante();
            let vacia = s.salida.is_empty();
            for e in eventos {
                match e {
                    EventoRfcomm::Abierto(dlci) => {
                        self.contar(Suceso::RfcommAbierto { de, canal: dlci >> 1, dlci, entrante: dlci & 1 == bit });
                    }
                    EventoRfcomm::Datos(dlci, datos) => self.contar(Suceso::RfcommDatos { de, dlci, datos }),
                    EventoRfcomm::Cerrado(dlci) => self.contar(Suceso::RfcommCerrado { de, dlci }),
                    EventoRfcomm::SesionCerrada => {
                        if vacia {
                            self.rfcomm.remove(&enlace);
                            self.l2cap.cerrar(&mut self.hci, id, ahora);
                        }
                    }
                }
            }
        }
    }
}
