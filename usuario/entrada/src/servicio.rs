//! El estado del servicio: los módulos en marcha, los aparatos de entrada que
//! hay (los de sus módulos y los que `usb` maneja por sí mismo), los
//! suscriptores y el reparto de cada suceso.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato, Obtenido, bytes_de};
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo;
use controlador::familias::Comun;
use controlador::familias::entrada::{Ajuste, Capacidades, Conexion, Entrada, InfoAparato, Salida, clase, luz};
use controlador::gestor::{Ajustes, Cambio, Entrega, Gestor, Politica};
use controlador::remoto::acpi::{FuenteGpio, SinGpio};
use controlador::remoto::gpio::PorAdministrador;
use controlador::{AparatoModulo, Fallo};
use nv::canal::Buzon;
use nv::energia::Oyente;
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::tiempo::Instante;
use nv::{Canal, Error, Puerto, eprintln};
use usb::{EntradaUsb, EventoUsb, mascara as mascara_usb, tipo_entrada, tipo_evento};

use crate::config::Config;
use crate::recuerdo::Recuerdo;
use crate::red::{AparatoRed, EjeRed, Evento, MAX_BOTONES, MAX_EJES, rasgo, tipo};
use crate::teclado::Teclado;
use crate::traducir::Estado;
use crate::{mascara, tipo_basico};

/// Los módulos de controlador cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();

/// Las claves del puerto.
pub const CLAVE_ENERGIA: u64 = 0;
pub const CLAVE_USB: u64 = 1;
pub const CLAVE_SALIDA: u64 = 2;
/// Lo guardado, cuando termina de leerse.
pub const CLAVE_LEIDO: u64 = 3;
/// Las conexiones con clientes, desde aquí.
const PRIMERA_CONEXION: u64 = 16;
/// Las del gestor, por encima de todas.
const BASE_GESTOR: u64 = 1 << 50;
/// Los identificadores de los aparatos de módulos en `EventoUsb::dispositivo`
/// no chocan con los de `usb`.
pub const DISPOSITIVO_MODULO: u32 = 1 << 30;
const MAX_DIARIO: usize = 128;
const MAX_CLIENTES: usize = 64;
const MAX_APARATOS: usize = 128;
const NOMBRE_ENERGIA: &str = "entrada";

/// De dónde salió un aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    /// Del controlador de `gid` en el gestor, con su número allí.
    Modulo { gid: u32, local: u16 },
    /// De `usb`, con su identificador.
    Usb(u32),
}

pub struct Aparato {
    pub id: u32,
    pub origen: Origen,
    pub info: InfoAparato,
    /// Lo que se lleva de él para traducir sus sucesos.
    pub estado: Estado,
    pub bateria: Option<u8>,
    pub cargando: Option<bool>,
}

struct Modulo {
    gid: u32,
    nombre: String,
    controlador: Cargado<Entrada>,
}

struct Usb {
    cliente: usb::Cliente,
    suscripcion: Option<usb::Suscripcion>,
}

/// Quien pidió la vista básica (`usb::operacion::SUSCRIBIR`) o la completa.
pub struct Suscriptor {
    pub buzon: Buzon,
    pub mascara: u32,
}

pub struct ClienteCanal {
    pub clave: u64,
    pub canal: Canal,
}

pub struct Servicio {
    pub puerto: Puerto,
    pub gestor: Gestor<Entrada>,
    modulos: Vec<Modulo>,
    pub aparatos: Vec<Aparato>,
    siguiente: u32,
    usb: Option<Usb>,
    pub basicos: Vec<Suscriptor>,
    pub completos: Vec<Suscriptor>,
    pub conexiones: Vec<ClienteCanal>,
    siguiente_conexion: u64,
    pub teclado: Teclado,
    pub config: Config,
    pub recuerdo: Recuerdo,
    diario: Vec<String>,
    pub energia: Option<Oyente>,
    pub generacion: u64,
}

/// Un aparato del Bluetooth llega con su canal tal cual: no hay cliente de ese
/// bus, habla el protocolo de quien lo publica.
fn entregar(_: u32, e: &EntradaAparato, que: Obtenido) -> Result<Entrega, Fallo> {
    Ok(match que {
        Obtenido::Remoto(canal) if e.bus == administrador::publicado::codigo_bus::BLUETOOTH => {
            Entrega::Modulo(AparatoModulo::Otro { bus: String::from("bluetooth"), conexion: alloc::boxed::Box::new(canal) })
        }
        que => Entrega::Igual(que),
    })
}

fn capacidades_de_usb(clase_aparato: u32, luces: u8) -> Capacidades {
    let mut c = Capacidades::default();
    if clase_aparato & clase::RATON != 0 {
        c.botones = alloc::vec![1, 2, 3];
    }
    c.luces = u32::from(luces) & (luz::BLOQ_NUM | luz::BLOQ_MAYUS | luz::BLOQ_DESPL);
    c
}

impl Servicio {
    pub fn iniciar(
        aparatos: Canal,
        usb: Option<Canal>,
        catalogo: Option<Arc<catalogo::Cliente>>,
        canal: Canal,
    ) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let admin = Administrador::nuevo(aparatos);
        // Las líneas GPIO de un panel son de quien maneja los pines.
        let gpio: Arc<dyn FuenteGpio> = match admin.conectar() {
            Ok(a) => Arc::new(PorAdministrador::nuevo(a)),
            Err(_) => Arc::new(SinGpio),
        };
        let ajustes = Ajustes {
            servicio: "entrada",
            que: "entrada",
            base: BASE_GESTOR,
            politica: Politica::CRECIENTE,
            gpio,
            vecino_propio: None,
            entregar: Some(Arc::new(entregar)),
        };
        let gestor = Gestor::nuevo(ajustes, &puerto, Some(admin), catalogo, &MODULOS).map_err(|e| ("ManijaDuplicar del puerto", e))?;
        let mut s = Servicio {
            puerto,
            gestor,
            modulos: Vec::new(),
            aparatos: Vec::new(),
            siguiente: 1,
            usb: usb.map(|c| Usb { cliente: usb::Cliente::nuevo(c), suscripcion: None }),
            basicos: Vec::new(),
            completos: Vec::new(),
            conexiones: Vec::new(),
            siguiente_conexion: PRIMERA_CONEXION,
            teclado: Teclado::nuevo(),
            config: Config::default(),
            recuerdo: Recuerdo::default(),
            diario: Vec::new(),
            energia: None,
            generacion: 0,
        };
        s.observar_energia();
        // `usb` antes que el primer cliente: la vista básica depende de ella.
        if !s.suscribir_usb() && s.usb.is_none() {
            s.anotar(String::from("sin conexión con usb: los teclados y ratones USB no pasan por aquí"));
        }
        s.agregar_conexion(canal).map_err(|e| ("PuertoObservar", e))?;
        let cambios = s.gestor.descubrir();
        s.aplicar(cambios);
        Ok(s)
    }

    pub fn anotar(&mut self, texto: String) {
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(MAX_DIARIO / 2);
        }
        self.diario.push(texto);
    }

    /// Un fallo: al diario y a la consola (D-035).
    pub fn fallo(&mut self, texto: String) {
        eprintln!("entrada: {}", texto);
        self.anotar(texto);
    }

    fn observar_energia(&mut self) {
        match nv::energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match self.puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => self.energia = Some(o),
                Err(e) => self.fallo(format!("no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e)),
            },
            Err(e) => self.fallo(format!("sin oyente de energía: {} ({:?}); no volverá a tomar sus aparatos al reanudar", e.nombre(), e)),
        }
    }

    pub fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        if self.conexiones.len() >= MAX_CLIENTES {
            return Err(Error::SinRecursos);
        }
        let clave = self.siguiente_conexion;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_conexion += 1;
        self.conexiones.push(ClienteCanal { clave, canal });
        Ok(())
    }

    pub fn soltar_conexion(&mut self, clave: u64) {
        let _ = self.puerto.cancelar_espera(clave);
        self.conexiones.retain(|c| c.clave != clave);
    }

    // --- usb --------------------------------------------------------------------------------

    fn suscribir_usb(&mut self) -> bool {
        let Some(u) = &mut self.usb else { return false };
        let puerto = &self.puerto;
        let hecho = u.cliente.suscribir(mascara_usb::TODO).and_then(|s| {
            puerto.observar(s.canal(), CLAVE_USB, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
            Ok(s)
        });
        match hecho {
            Ok(s) => {
                u.suscripcion = Some(s);
                self.listar_usb();
                true
            }
            Err(e) => {
                self.fallo(format!("usb no dio sus avisos: {} ({:?})", e.nombre(), e));
                false
            }
        }
    }

    /// Si la vista básica puede prometer todo el teclado y puntero: con `usb`
    /// suscrito, o sin `usb` y con algún aparato propio. Si no, quien la pida se
    /// queda con `usb`.
    pub fn basica_completa(&self) -> bool {
        match &self.usb {
            Some(u) => u.suscripcion.is_some(),
            None => self.aparatos.iter().any(|a| a.info.clase & (clase::TECLADO | clase::RATON | clase::PANEL) != 0),
        }
    }

    /// Pone la lista de los de `usb` al día.
    fn listar_usb(&mut self) {
        let Some(u) = &self.usb else { return };
        let lista = match u.cliente.listar() {
            Ok((l, _)) => l,
            Err(e) => return self.fallo(format!("usb: LISTAR: {} ({:?})", e.nombre(), e)),
        };
        let hid: Vec<&EntradaUsb> = lista.iter().filter(|e| e.tipo == tipo_entrada::APARATO && e.manejador().contains("hid")).collect();
        let idos: Vec<u32> = self
            .aparatos
            .iter()
            .filter(|a| matches!(a.origen, Origen::Usb(d) if !hid.iter().any(|e| e.id == d)))
            .map(|a| a.id)
            .collect();
        for id in idos {
            self.quitar(id);
        }
        for e in hid {
            self.agregar_usb(e);
        }
    }

    fn agregar_usb(&mut self, e: &EntradaUsb) -> Option<u32> {
        if let Some(a) = self.aparatos.iter_mut().find(|a| a.origen == Origen::Usb(e.id)) {
            // Si lo dio a conocer una tecla, sus luces no se sabían.
            a.info.capacidades.luces = capacidades_de_usb(0, e.luces).luces;
            return Some(a.id);
        }
        let manejador = e.manejador();
        let mut que = 0;
        if manejador.contains("teclado") {
            que |= clase::TECLADO;
        }
        if manejador.contains("raton") {
            que |= clase::RATON;
        }
        let nombre = match e.producto_texto() {
            "" => format!("aparato USB {:04x}:{:04x}", e.fabricante, e.producto),
            p => String::from(p),
        };
        let info = InfoAparato {
            id: 0,
            clase: que,
            nombre,
            fabricante: e.fabricante,
            producto: e.producto,
            version: e.bcd_dispositivo,
            conexion: Conexion::Usb,
            ruta: format!("usb{}:{}", e.controlador, e.ranura),
            capacidades: capacidades_de_usb(que, e.luces),
        };
        self.agregar(Origen::Usb(e.id), info)
    }

    /// El aparato de `usb` de un suceso; si no estaba en la lista, se pone.
    fn de_usb(&mut self, dispositivo: u32, que: u32) -> Option<u32> {
        if let Some(a) = self.aparatos.iter_mut().find(|a| a.origen == Origen::Usb(dispositivo)) {
            a.info.clase |= que;
            return Some(a.id);
        }
        let info = InfoAparato {
            clase: que,
            nombre: String::from("aparato USB"),
            conexion: Conexion::Usb,
            capacidades: capacidades_de_usb(que, 0),
            ..InfoAparato::default()
        };
        self.agregar(Origen::Usb(dispositivo), info)
    }

    pub fn atender_usb(&mut self) {
        for _ in 0..512 {
            let Some(s) = self.usb.as_ref().and_then(|u| u.suscripcion.as_ref()) else { return };
            let leido = s.canal().leer();
            match leido {
                Ok(m) => {
                    if let Ok(e) = usb::leer::<EventoUsb>(&m.datos) {
                        self.evento_usb(e);
                    }
                }
                Err(Error::DebeEsperar) => return,
                Err(e) => {
                    let _ = self.puerto.cancelar_espera(CLAVE_USB);
                    if let Some(u) = &mut self.usb {
                        u.suscripcion = None;
                    }
                    // `usb` suelta al que se le llena el canal: otra vez.
                    if self.suscribir_usb() {
                        let aviso = EventoUsb { tipo: tipo_evento::RESINCRONIZADO, ..EventoUsb::default() };
                        self.basico(&aviso, mascara_usb::TODO);
                        self.completo(tipo::PERDIDOS, 0, |_| {}, &[], mascara::SUCESOS);
                    } else {
                        // Sin ella la vista básica ya no está entera: se cierra
                        // y cada cliente vuelve a `usb` por su cuenta.
                        self.basicos.clear();
                        self.fallo(format!("se perdieron los avisos de usb: {} ({:?})", e.nombre(), e));
                    }
                    return;
                }
            }
        }
    }

    fn evento_usb(&mut self, mut e: EventoUsb) {
        match e.tipo {
            tipo_evento::TECLA => {
                let Some(id) = self.de_usb(e.dispositivo, clase::TECLADO) else { return self.basico(&e, mascara_usb::ENTRADA) };
                self.tecla_de_usb(id, &mut e);
                self.basico(&e, mascara_usb::ENTRADA);
            }
            tipo_evento::RATON => match self.de_usb(e.dispositivo, clase::RATON) {
                Some(id) => self.raton_de_usb(id, e),
                None => self.basico(&e, mascara_usb::ENTRADA),
            },
            tipo_evento::CONEXION => {
                if e.aparato.tipo == tipo_entrada::APARATO && e.aparato.manejador().contains("hid") {
                    self.agregar_usb(&e.aparato.clone());
                }
                self.basico(&e, mascara_usb::CONEXION);
            }
            tipo_evento::DESCONEXION => {
                if let Some(id) = self.aparatos.iter().find(|a| a.origen == Origen::Usb(e.dispositivo)).map(|a| a.id) {
                    self.quitar(id);
                }
                self.basico(&e, mascara_usb::CONEXION);
            }
            tipo_evento::RESINCRONIZADO => {
                self.listar_usb();
                self.basico(&e, mascara_usb::TODO);
            }
            _ => {}
        }
    }

    // --- Los módulos ------------------------------------------------------------------------

    pub fn aplicar(&mut self, cambios: Vec<Cambio<Entrada>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => {
                    let nombre = String::from(n.entrada.nombre());
                    let mas = self.gestor.adoptar(&n, &nombre);
                    self.aplicar(mas);
                }
                Cambio::Arrancado { id, controlador, notas } => {
                    for n in notas {
                        self.anotar(n);
                    }
                    let nombre = String::from(controlador.modulo().nombre());
                    self.anotar(format!("{}: {}", nombre, controlador.describir()));
                    self.modulos.retain(|m| m.gid != id);
                    self.modulos.push(Modulo { gid: id, nombre, controlador });
                    self.refrescar(id);
                }
                Cambio::Soltar { id } => {
                    self.soltar_modulo(id);
                    if let Some(Cambio::Nota { texto, .. }) = self.gestor.soltado(id) {
                        self.anotar(texto);
                    }
                }
                Cambio::Quitado { id } => self.soltar_modulo(id),
                Cambio::Nota { id, texto, .. } => {
                    match id.and_then(|id| self.modulos.iter().find(|m| m.gid == id)) {
                        Some(m) => {
                            let texto = format!("{}: {}", m.nombre, texto);
                            self.anotar(texto);
                        }
                        None => self.anotar(texto),
                    }
                }
            }
        }
    }

    fn soltar_modulo(&mut self, gid: u32) {
        let suyos: Vec<u32> = self.aparatos.iter().filter(|a| matches!(a.origen, Origen::Modulo { gid: g, .. } if g == gid)).map(|a| a.id).collect();
        for id in suyos {
            self.quitar(id);
        }
        self.modulos.retain(|m| m.gid != gid);
    }

    /// El aviso `numero` de un controlador.
    pub fn aviso(&mut self, gid: u32, numero: u32, paquete: &Paquete) {
        let mut salida = Salida::new();
        let Some(m) = self.modulos.iter_mut().find(|m| m.gid == gid) else { return };
        let cambios = m.controlador.atender(numero, paquete, &mut salida);
        self.despues(gid, salida, cambios.aparatos, cambios.notas);
    }

    fn despues(&mut self, gid: u32, salida: Salida, aparatos: bool, notas: Vec<String>) {
        for nota in notas {
            let texto = format!("{}: {}", self.nombre_modulo(gid), nota);
            self.fallo(texto);
        }
        // Primero la lista: un suceso puede ser de uno que acaba de aparecer.
        if aparatos {
            self.refrescar(gid);
        }
        for (local, suceso) in salida {
            if let Some(i) = self.aparatos.iter().position(|a| a.origen == Origen::Modulo { gid, local }) {
                self.suceso(i, suceso);
            }
        }
        // Uno que dejó de contestar se suelta y se vuelve a pedir.
        if self.modulos.iter().any(|m| m.gid == gid && m.controlador.ausente()) {
            self.soltar_modulo(gid);
            if let Some(Cambio::Nota { texto, .. }) = self.gestor.soltado(gid) {
                self.anotar(texto);
            }
        }
    }

    fn nombre_modulo(&self, gid: u32) -> String {
        self.modulos.iter().find(|m| m.gid == gid).map_or_else(|| format!("aparato {}", gid), |m| m.nombre.clone())
    }

    /// Pone al día los aparatos de un controlador.
    fn refrescar(&mut self, gid: u32) {
        let Some(m) = self.modulos.iter().find(|m| m.gid == gid) else { return };
        let ahora = m.controlador.aparatos();
        let idos: Vec<u32> = self
            .aparatos
            .iter()
            .filter(|a| matches!(a.origen, Origen::Modulo { gid: g, local } if g == gid && !ahora.iter().any(|i| i.id == local)))
            .map(|a| a.id)
            .collect();
        for id in idos {
            self.quitar(id);
        }
        for info in ahora {
            let origen = Origen::Modulo { gid, local: info.id };
            match self.aparatos.iter().position(|a| a.origen == origen) {
                // El mismo número con otro aparato detrás: se fue uno y llegó otro.
                Some(i) if self.aparatos[i].info.clase != info.clase || self.aparatos[i].info.nombre != info.nombre => {
                    let id = self.aparatos[i].id;
                    self.quitar(id);
                    self.agregar(origen, info);
                }
                // Capacidades que se supieron después (batería, botones).
                Some(i) => self.aparatos[i].info = info,
                None => drop(self.agregar(origen, info)),
            }
        }
        self.poner_luces();
    }

    // --- Aparatos ----------------------------------------------------------------------------

    fn agregar(&mut self, origen: Origen, info: InfoAparato) -> Option<u32> {
        if self.aparatos.len() >= MAX_APARATOS {
            self.fallo(format!("ya hay {} aparatos de entrada: «{}» no se atiende", MAX_APARATOS, info.nombre));
            return None;
        }
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.generacion += 1;
        let estado = Estado::nuevo(&info);
        let volante = info.clase & clase::VOLANTE != 0;
        self.aparatos.push(Aparato { id, origen, info, estado, bateria: None, cargando: None });
        if volante {
            self.girar(id);
        }
        // Lo fijado para este aparato manda sobre lo general.
        self.reponer(id);
        if let Some(a) = self.aparatos.last() {
            let red = descripcion(a);
            self.completo(tipo::APARECIO, id, |_| {}, bytes_de(&red), mascara::APARATOS);
        }
        Some(id)
    }

    /// Pone a un volante el giro configurado, si hay uno.
    fn girar(&mut self, id: u32) {
        let grados = self.config.volante_giro;
        if grados == 0 {
            return;
        }
        if let Some((c, local)) = self.controlador_de(id)
            && let Err(e) = c.ajustar(local, Ajuste::Giro(grados))
        {
            self.fallo(format!("el giro del volante {}: {}", id, e));
        }
    }

    pub fn girar_volantes(&mut self) {
        let volantes: Vec<u32> = self.aparatos.iter().filter(|a| a.info.clase & clase::VOLANTE != 0).map(|a| a.id).collect();
        for id in volantes {
            self.girar(id);
        }
    }

    fn quitar(&mut self, id: u32) {
        let Some(i) = self.aparatos.iter().position(|a| a.id == id) else { return };
        // Antes de irse suelta lo que tuviera apretado.
        self.soltar_todo(i);
        self.aparatos.remove(i);
        self.generacion += 1;
        self.completo(tipo::SE_FUE, id, |_| {}, &[], mascara::APARATOS);
    }

    /// El controlador y el número local de un aparato de módulo.
    pub fn controlador_de(&mut self, id: u32) -> Option<(&mut Cargado<Entrada>, u16)> {
        let Origen::Modulo { gid, local } = self.aparatos.iter().find(|a| a.id == id)?.origen else { return None };
        self.modulos.iter_mut().find(|m| m.gid == gid).map(|m| (&mut m.controlador, local))
    }

    /// El identificador en `usb` de un aparato suyo.
    pub fn aparato_de_usb(&self, id: u32) -> Option<u32> {
        match self.aparatos.iter().find(|a| a.id == id)?.origen {
            Origen::Usb(u) => Some(u),
            Origen::Modulo { .. } => None,
        }
    }

    pub fn luces_de_usb(&mut self, aparato: u32, luces: u32) -> Result<(), Error> {
        let Some(u) = &self.usb else { return Err(Error::NoEncontrado) };
        let hecho = u.cliente.luces(aparato, luces);
        // Lo dice quien las pidió.
        if let Err(e) = &hecho {
            self.anotar(format!("usb: LUCES: {} ({:?})", e.nombre(), e));
        }
        hecho
    }

    /// Enciende en los teclados de los módulos los bloqueos vigentes.
    pub fn poner_luces(&mut self) {
        let luces = self.teclado.luces;
        let mut fallos = Vec::new();
        for a in &self.aparatos {
            let Origen::Modulo { gid, local } = a.origen else { continue };
            let suyas = a.info.capacidades.luces;
            if a.info.clase & clase::TECLADO == 0 || suyas == 0 {
                continue;
            }
            if let Some(m) = self.modulos.iter_mut().find(|m| m.gid == gid)
                && let Err(f) = m.controlador.fijar_luces(local, luces & suyas)
            {
                fallos.push(format!("{}: luces: {}", m.nombre, f));
            }
        }
        for f in fallos {
            self.anotar(f);
        }
    }

    // --- Reparto ------------------------------------------------------------------------------

    /// A la vista básica: a quien pidió esa clase de avisos.
    pub fn basico(&mut self, e: &EventoUsb, clase_de_aviso: u32) {
        let bytes = bytes_de(e);
        // Al que se le llena o se fue se le suelta, como hace `usb`.
        self.basicos.retain_mut(|s| s.mascara & clase_de_aviso == 0 || s.buzon.enviar(bytes).is_ok());
    }

    /// Un suceso de la vista básica hecho aquí.
    pub fn basico_propio(&mut self, id: u32, tipo_de_evento: u32, llenar: impl FnOnce(&mut EventoUsb)) {
        let mut e = EventoUsb {
            tipo: tipo_de_evento,
            dispositivo: id | DISPOSITIVO_MODULO,
            instante_ns: Instante::ahora().como_ns().max(0) as u64,
            ..EventoUsb::default()
        };
        llenar(&mut e);
        self.basico(&e, mascara_usb::ENTRADA);
    }

    /// Un suceso de la vista completa.
    pub fn completo(&mut self, tipo_de_evento: u32, aparato: u32, llenar: impl FnOnce(&mut Evento), cola: &[u8], cual: u32) {
        if !self.completos.iter().any(|s| s.mascara & cual != 0) {
            return;
        }
        let mut e = Evento { tipo: tipo_de_evento, aparato, instante_ns: Instante::ahora().como_ns().max(0) as u64, ..Evento::default() };
        llenar(&mut e);
        let mut bytes = Vec::from(bytes_de(&e));
        bytes.extend_from_slice(cola);
        self.completos.retain_mut(|s| s.mascara & cual == 0 || s.buzon.enviar(&bytes).is_ok());
    }

    /// Un puntero absoluto en la vista básica.
    pub fn absoluto(&mut self, id: u32, x: i32, y: i32, botones: u32, cambiados: u32) {
        self.basico_propio(id, tipo_basico::ABSOLUTO, |e| {
            (e.dx, e.dy, e.botones, e.cambiados) = (x, y, botones, cambiados);
        });
    }

    // --- Plazos -------------------------------------------------------------------------------

    pub fn proximo_plazo(&self) -> Instante {
        let mut plazo = Instante::desde_ns(self.gestor.proximo_plazo());
        let propios = self.modulos.iter().filter_map(|m| m.controlador.proximo_plazo());
        let paneles = self.aparatos.iter().filter_map(|a| a.estado.proximo_plazo());
        for p in propios.chain(paneles).chain(self.teclado.proximo_plazo()) {
            plazo = plazo.min(p);
        }
        plazo
    }

    pub fn vencer(&mut self) {
        let cambios = self.gestor.vencer();
        self.aplicar(cambios);
        let ahora = Instante::ahora();
        let vencidos: Vec<u32> =
            self.modulos.iter().filter(|m| m.controlador.proximo_plazo().is_some_and(|p| p <= ahora)).map(|m| m.gid).collect();
        for gid in vencidos {
            let mut salida = Salida::new();
            let Some(m) = self.modulos.iter_mut().find(|m| m.gid == gid) else { continue };
            let cambios = m.controlador.vencer(ahora, &mut salida);
            self.despues(gid, salida, cambios.aparatos, cambios.notas);
        }
        self.vencer_paneles(ahora);
        if let Some(t) = self.teclado.vencer(ahora) {
            self.repartir_tecla(t);
        }
    }

    // --- Energía ------------------------------------------------------------------------------

    pub fn atender_energia(&mut self) {
        let Some(mascara) = self.energia.as_ref().map(|o| o.leer()) else { return };
        if mascara & nv::energia::SUSPENDIENDO != 0 {
            self.gestor.dormir();
            let mut notas = Vec::new();
            for m in &mut self.modulos {
                notas.extend(m.controlador.suspender().into_iter().map(|n| format!("{}: {}", m.nombre, n)));
            }
            self.gestor.dormidos();
            for n in notas {
                self.anotar(format!("SUSPENDIENDO: {}", n));
            }
            // Nada queda apretado al otro lado del sueño.
            for i in 0..self.aparatos.len() {
                self.soltar_todo(i);
            }
            self.terminar_de_guardar();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & nv::energia::REANUDADO != 0 {
            self.gestor.despertar();
            let mut caidos = Vec::new();
            let mut notas = Vec::new();
            for m in &mut self.modulos {
                match m.controlador.reanudar() {
                    Ok(r) => notas.extend(r.notas.into_iter().map(|n| format!("{}: {}", m.nombre, n))),
                    Err(f) => {
                        notas.push(format!("{}: no se reanudó: {}", m.nombre, f));
                        caidos.push(m.gid);
                    }
                }
                if m.controlador.ausente() {
                    caidos.push(m.gid);
                }
            }
            for n in notas {
                self.anotar(format!("REANUDADO: {}", n));
            }
            caidos.dedup();
            for gid in caidos {
                let texto = format!("{} no volvió tras dormir: se vuelve a pedir", self.nombre_modulo(gid));
                self.fallo(texto);
                self.soltar_modulo(gid);
                if let Some(Cambio::Nota { texto, .. }) = self.gestor.soltado(gid) {
                    self.anotar(texto);
                }
            }
            let quedan: Vec<u32> = self.modulos.iter().map(|m| m.gid).collect();
            for gid in quedan {
                self.refrescar(gid);
            }
            self.reponer_todos();
        }
    }

    /// Lo que `INFORME` contesta.
    pub fn informe(&self) -> String {
        let mut t = String::new();
        t.push_str(match &self.usb {
            Some(Usb { suscripcion: Some(_), .. }) => "usb: suscrito\n",
            Some(_) => "usb: sin avisos\n",
            None => "usb: sin conexión\n",
        });
        t.push_str(&format!("suscriptores: {} básicos, {} completos; hasta {} avisos por controlador\n", self.basicos.len(), self.completos.len(), POR_APARATO));
        for m in &self.modulos {
            t.push_str(&format!("controlador {}: {}\n", m.nombre, m.controlador.describir()));
            for l in m.controlador.diario() {
                t.push_str(&format!("  {}\n", l));
            }
        }
        for a in &self.aparatos {
            t.push_str(&format!("aparato {} «{}»: clases {:#x}, {:?}, {}\n", a.id, a.info.nombre, a.info.clase, a.info.conexion, a.info.ruta));
        }
        for l in &self.diario {
            t.push_str(l);
            t.push('\n');
        }
        t
    }
}

/// Un aparato como viaja en `LISTAR` y en `APARECIO`.
pub fn descripcion(a: &Aparato) -> AparatoRed {
    let c = &a.info.capacidades;
    let mut rasgos = 0;
    for (si, bit) in [
        (c.clickpad, rasgo::CLICKPAD),
        (c.presion, rasgo::PRESION),
        (c.tamano, rasgo::TAMANO),
        (c.inclinacion, rasgo::INCLINACION),
        (c.bateria, rasgo::BATERIA),
        (c.despierta, rasgo::DESPIERTA),
        (c.superficie.is_some(), rasgo::SUPERFICIE),
    ] {
        if si {
            rasgos |= bit;
        }
    }
    let superficie = c.superficie.unwrap_or_default();
    let mut ejes = [EjeRed::default(); MAX_EJES];
    for (hueco, e) in ejes.iter_mut().zip(&c.ejes) {
        *hueco = EjeRed::from(*e);
    }
    let mut botones = [0u16; MAX_BOTONES];
    for (hueco, b) in botones.iter_mut().zip(&c.botones) {
        *hueco = *b;
    }
    let mut r = AparatoRed {
        id: a.id,
        clase: a.info.clase,
        conexion: a.info.conexion as u8,
        contactos: c.contactos,
        rasgos,
        motores: c.motores,
        fabricante: a.info.fabricante,
        producto: a.info.producto,
        version: a.info.version,
        total_ejes: c.ejes.len().min(u16::MAX.into()) as u16,
        total_botones: c.botones.len().min(u16::MAX.into()) as u16,
        ranuras_efecto: c.ranuras_efecto,
        luces: c.luces,
        efectos: c.efectos,
        bateria: a.bateria.unwrap_or(255),
        cargando: a.cargando.map_or(255, u8::from),
        _relleno: 0,
        x: EjeRed::from(superficie.x),
        y: EjeRed::from(superficie.y),
        ejes,
        botones,
        nombre: [0; 32],
        ruta: [0; 32],
    };
    administrador::fijar_texto(&mut r.nombre, &a.info.nombre);
    administrador::fijar_texto(&mut r.ruta, &a.info.ruta);
    r
}
