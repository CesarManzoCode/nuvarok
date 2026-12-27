//! Un módem: con qué protocolo se le habla, sus conexiones de datos y cómo se
//! recupera cuando se caen.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use controlador::familias::modem::Habla;
use modem::at::{self, At};
use modem::fcc::{self, Metodo};
use modem::mando::InfoModem;
use modem::mbim::Mbim;
use modem::ppp::{Fase, Ppp};
use modem::qmi::Qmi;
use modem::xmmrpc::XmmRpc;
use modem::{Apn, Clase, ConfigIp, ErrorModem, EstadoSim, Evento, FormatoDatos, Identidad, Protocolo, R, Registro};
use nv::eprintln;
use nv::tiempo::monotonico;

use super::guardado::Guardado;
use super::nucleo::{CanalModem, Nucleo, Via};

const S: i64 = 1_000_000_000;
/// La primera espera para reconectar; se dobla hasta `ESPERA_MAXIMA_NS`.
const ESPERA_NS: i64 = 5 * S;
const ESPERA_MAXIMA_NS: i64 = 300 * S;
/// Cada cuánto se miran los avisos aunque nada los anuncie.
const REVISION_NS: i64 = 30 * S;
/// Tantos plazos vencidos seguidos y se reinicia el módem.
const PLAZOS_PARA_REINICIAR: u8 = 4;
const PPP_PLAZO_NS: i64 = 45 * S;
const DIARIO: usize = 100;

/// Una conexión que el usuario quiere tener.
pub struct Deseada {
    pub sesion: u8,
    pub apn: Apn,
    pub conectada: bool,
    pub config: ConfigIp,
    reintento: i64,
    fallos: u32,
}

impl Deseada {
    pub fn nueva(sesion: u8, apn: Apn, reintento: i64) -> Deseada {
        Deseada { sesion, apn, conectada: false, config: ConfigIp::default(), reintento, fallos: 0 }
    }

    pub fn reintentar(&mut self, cuando: i64) {
        self.reintento = cuando;
        self.fallos = 0;
    }
}

pub struct Aparato {
    pub ubicacion: String,
    /// «modem0»…
    pub nombre: String,
    nucleo: Rc<RefCell<Nucleo>>,
    pub principal: Option<Box<dyn Protocolo>>,
    /// Órdenes AT además del protocolo principal, si el aparato tiene el puerto.
    pub auxiliar: Option<At<CanalModem>>,
    /// El controlador y el puerto del principal.
    principal_en: Option<(u32, usize)>,
    pub identidad: Identidad,
    pub deseadas: Vec<Deseada>,
    /// Si se permite usar datos en itinerancia.
    pub itinerancia: bool,
    /// Si el módem puede despertar al equipo.
    pub despertar: bool,
    pub diario: VecDeque<String>,
    plazos: u8,
    revision: i64,
    datos_activos: bool,
    qmap: u8,
    /// Lo que se recuerda entre arranques, común a todos los módems.
    pub guardado: Rc<RefCell<Guardado>>,
    /// La última foto del estado y cuándo se sacó (0: hay que sacarla).
    /// El canal de la eUICC que un programa tiene abierto.
    pub canal_esim: Option<u8>,
    pub info: InfoModem,
    pub info_en: i64,
}

impl Aparato {
    pub fn nuevo(ubicacion: String, nombre: String, nucleo: Rc<RefCell<Nucleo>>, guardado: Rc<RefCell<Guardado>>) -> Aparato {
        Aparato {
            ubicacion,
            nombre,
            nucleo,
            principal: None,
            auxiliar: None,
            principal_en: None,
            identidad: Identidad::default(),
            deseadas: Vec::new(),
            itinerancia: false,
            despertar: false,
            diario: VecDeque::new(),
            plazos: 0,
            revision: 0,
            datos_activos: false,
            qmap: 0,
            guardado,
            canal_esim: None,
            info: InfoModem::default(),
            info_en: 0,
        }
    }

    pub fn anotar(&mut self, texto: String) {
        eprintln!("modem: {}: {}", self.nombre, texto);
        if self.diario.len() >= DIARIO {
            self.diario.pop_front();
        }
        self.diario.push_back(texto);
    }

    /// Apareció o se fue una de sus funciones: se abre (de nuevo) en `espera`,
    /// salvo que haya conexiones en marcha.
    pub fn aparece(&mut self, espera: i64) {
        if !self.deseadas.iter().any(|d| d.conectada) {
            self.cerrar();
        }
        self.revision = monotonico().saturating_add(espera);
    }

    /// Los puertos de todos sus controladores: (controlador, índice, habla, máximo).
    fn puertos(&self) -> Vec<(u32, usize, Habla, usize)> {
        let n = self.nucleo.borrow();
        n.partes
            .iter()
            .filter(|p| p.ubicacion == self.ubicacion)
            .flat_map(|p| p.ctl.puertos().into_iter().enumerate().map(move |(i, x)| (p.id, i, x.habla, x.maximo)))
            .collect()
    }

    fn canal(&self, parte: u32, puerto: usize, maximo: usize) -> CanalModem {
        CanalModem { nucleo: Rc::clone(&self.nucleo), parte, puerto, maximo }
    }

    fn partes(&self) -> Vec<u32> {
        self.nucleo.borrow().partes.iter().filter(|p| p.ubicacion == self.ubicacion).map(|p| p.id).collect()
    }

    pub fn identificador(&self) -> (u16, u16) {
        self.nucleo.borrow().partes.iter().find(|p| p.ubicacion == self.ubicacion).map_or((0, 0), |p| p.ctl.identificador())
    }

    pub fn modelo(&self) -> String {
        self.nucleo.borrow().partes.iter().find(|p| p.ubicacion == self.ubicacion).map(|p| p.ctl.modelo()).unwrap_or_default()
    }

    /// Elige el protocolo: MBIM, si no QMI, si no AT; y deja AT de auxiliar.
    pub fn abrir(&mut self) {
        self.cerrar();
        let puertos = self.puertos();
        for habla in [Habla::Mbim, Habla::Qmi, Habla::XmmRpc, Habla::At] {
            for &(parte, puerto, _, maximo) in puertos.iter().filter(|p| p.2 == habla) {
                let canal = self.canal(parte, puerto, maximo);
                let mut p: Box<dyn Protocolo> = match habla {
                    Habla::Mbim => Box::new(Mbim::nuevo(canal)),
                    Habla::Qmi => Box::new(Qmi::nuevo(canal)),
                    Habla::At => Box::new(At::nuevo(canal)),
                    Habla::XmmRpc => {
                        let Some(&(p_at, i_at, _, m_at)) = puertos.iter().find(|p| p.2 == Habla::At) else { continue };
                        Box::new(XmmRpc::nuevo(canal, At::nuevo(self.canal(p_at, i_at, m_at))))
                    }
                };
                match p.iniciar() {
                    Ok(()) => {
                        self.principal_en = Some((parte, puerto));
                        self.principal = Some(p);
                        break;
                    }
                    Err(e) => self.anotar(format!("el puerto {} no habla {}: {}", puerto, p.nombre(), e)),
                }
            }
            if self.principal.is_some() {
                break;
            }
        }
        let Some(nombre) = self.principal.as_ref().map(|p| p.nombre()) else {
            return self.anotar(String::from("ningún puerto de control contesta"));
        };
        // XMMRPC ya lleva el puerto AT dentro.
        if nombre != "AT" && !puertos.iter().any(|p| p.2 == Habla::XmmRpc) {
            for &(parte, puerto, _, maximo) in puertos.iter().filter(|p| p.2 == Habla::At) {
                let mut a = At::nuevo(self.canal(parte, puerto, maximo));
                if a.iniciar().is_ok() {
                    self.auxiliar = Some(a);
                    break;
                }
            }
        }
        if let Some(p) = &mut self.principal {
            match p.identidad() {
                Ok(i) => self.identidad = i,
                Err(e) => self.anotar(format!("identidad: {}", e)),
            }
        }
        let sim = self.principal.as_mut().map(|p| p.sim().map_or_else(|e| e.texto, |s| s.texto())).unwrap_or_default();
        self.anotar(format!("{} {} por {}; SIM: {}", self.identidad.fabricante, self.identidad.modelo, nombre, sim));
        self.info_en = 0;
        self.aplicar_guardado();
        self.revision = monotonico().saturating_add(REVISION_NS);
    }

    /// Suelta los protocolos y las conexiones (quedan las deseadas).
    pub fn cerrar(&mut self) {
        self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, None);
        if let Some(mut p) = self.principal.take() {
            p.cerrar();
        }
        self.auxiliar = None;
        self.principal_en = None;
        self.canal_esim = None;
        for d in &mut self.deseadas {
            d.conectada = false;
        }
        self.apagar_datos();
    }

    /// Suelta sin hablarle: el aparato ya no está.
    pub fn abandonar(&mut self) {
        self.principal = None;
        self.auxiliar = None;
        self.principal_en = None;
        self.datos_activos = false;
        for d in &mut self.deseadas {
            d.conectada = false;
        }
        self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, None);
    }

    fn apagar_datos(&mut self) {
        if core::mem::take(&mut self.datos_activos) {
            let partes = self.partes();
            let mut n = self.nucleo.borrow_mut();
            for id in partes {
                if let Some(p) = n.parte(id) {
                    p.ctl.desactivar_datos();
                }
            }
        }
    }

    pub fn protocolo(&mut self) -> R<&mut (dyn Protocolo + 'static)> {
        self.principal.as_deref_mut().ok_or_else(|| ErrorModem::nuevo(Clase::Ausente, "ningún puerto de control contesta"))
    }

    /// Un fallo de plazo tras otro: el módem está colgado.
    pub fn vigilar<T>(&mut self, r: R<T>) -> R<T> {
        match &r {
            Err(e) if e.clase == Clase::Plazo => {
                self.plazos = self.plazos.saturating_add(1);
                if self.plazos >= PLAZOS_PARA_REINICIAR {
                    self.plazos = 0;
                    self.reiniciar();
                }
            }
            _ => self.plazos = 0,
        }
        r
    }

    pub fn reiniciar(&mut self) {
        let partes = self.partes();
        let mut hecho = Err(String::from("ningún controlador sabe reiniciarlo"));
        {
            let mut n = self.nucleo.borrow_mut();
            for id in partes {
                let Some(p) = n.parte(id) else { continue };
                match p.ctl.reiniciar_aparato() {
                    Ok(()) => {
                        hecho = Ok(());
                        break;
                    }
                    Err(e) => hecho = Err(format!("{}", e)),
                }
            }
        }
        match hecho {
            Ok(()) => {
                self.cerrar();
                self.anotar(String::from("módem reiniciado"));
                // Volverá a aparecer o avisará que se reinició.
                self.revision = monotonico().saturating_add(ESPERA_NS);
            }
            Err(e) => self.anotar(format!("no se pudo reiniciar el módem: {}", e)),
        }
    }

    /// El desbloqueo FCC, a pedido del usuario.
    pub fn desbloquear(&mut self) -> R<String> {
        let (v, p) = self.identificador();
        let modelo = self.nucleo.borrow().modelo_smbios.clone();
        let metodos = fcc::metodos(v, p, modelo.as_deref());
        if metodos.is_empty() {
            return Err(ErrorModem::no_soportado(&format!("desbloqueo FCC documentado para {:04x}:{:04x}", v, p)));
        }
        let mut ultimo = ErrorModem::no_soportado("desbloqueo FCC: falta el puerto que pide");
        for m in metodos {
            let r = match (m, &mut self.auxiliar, &mut self.principal) {
                (Metodo::At(..), Some(a), _) => a.desbloquear(&m),
                (_, _, Some(p)) => p.desbloquear(&m),
                _ => continue,
            };
            match r {
                Ok(()) => {
                    let radio = self.protocolo()?.radio(Some(true))?;
                    return Ok(format!("desbloqueado; radio {}", if radio.1 { "encendida" } else { "apagada" }));
                }
                Err(e) => ultimo = e,
            }
        }
        Err(ultimo)
    }

    /// Anota la conexión deseada y la intenta.
    pub fn conectar(&mut self, sesion: u8, apn: Apn) -> R<String> {
        let sesiones = {
            let n = self.nucleo.borrow();
            n.partes.iter().filter(|p| p.ubicacion == self.ubicacion).filter_map(|p| p.ctl.datos()).map(|d| d.sesiones).max().unwrap_or(1)
        };
        if sesion >= sesiones.max(1) {
            return Err(ErrorModem::nuevo(Clase::Argumento, format!("este módem admite {} conexiones de datos", sesiones.max(1))));
        }
        self.desconectar(sesion);
        self.deseadas.push(Deseada::nueva(sesion, apn, 0));
        self.intentar(sesion)
    }

    /// Un intento de una conexión deseada.
    fn intentar(&mut self, sesion: u8) -> R<String> {
        let Some(apn) = self.deseadas.iter().find(|d| d.sesion == sesion).map(|d| d.apn.clone()) else {
            return Err(ErrorModem::rechazado("no se pidió esa conexión"));
        };
        self.info_en = 0;
        let r = self.establecer(sesion, &apn);
        let r = self.vigilar(r);
        let ahora = monotonico();
        if let Err(e) = &r {
            self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, Some(sesion));
            self.anotar(format!("conexión {}: {}", sesion, e));
        }
        if let Some(d) = self.deseadas.iter_mut().find(|d| d.sesion == sesion) {
            match &r {
                Ok(c) => {
                    d.conectada = true;
                    d.config = c.clone();
                    d.fallos = 0;
                }
                Err(_) => {
                    d.conectada = false;
                    d.fallos = d.fallos.saturating_add(1);
                    d.reintento = ahora.saturating_add((ESPERA_NS << d.fallos.min(6)).min(ESPERA_MAXIMA_NS));
                }
            }
        }
        r.map(|c| format!("conectado: {}", c.texto()))
    }

    fn establecer(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp> {
        let ubicacion = self.ubicacion.clone();
        let itinerancia = self.itinerancia;
        let p = self.protocolo()?;
        let sim = p.sim()?;
        if sim != EstadoSim::Lista {
            return Err(ErrorModem::nuevo(Clase::Pin, format!("la SIM no está lista: {}", sim.texto())));
        }
        let (fisico, encendida) = p.radio(None)?;
        if !fisico {
            return Err(ErrorModem::rechazado("la radio está apagada por el interruptor del equipo"));
        }
        if !encendida && !p.radio(Some(true))?.1 {
            return Err(ErrorModem::rechazado("la radio no se enciende; algunos equipos piden «modem fcc»"));
        }
        let registro = p.registro()?;
        if !registro.estado.registrado() {
            p.registrar(None)?;
            let ahora = p.registro()?;
            if !ahora.estado.registrado() {
                return Err(ErrorModem::rechazado(format!("sin registro en la red: {}", ahora.estado.texto())));
            }
        }
        if p.registro()?.estado == Registro::Itinerancia && !itinerancia {
            return Err(ErrorModem::rechazado("en itinerancia y los datos en itinerancia están apagados («modem itinerancia si»)"));
        }
        let oferta = {
            let n = self.nucleo.borrow();
            n.partes.iter().filter(|x| x.ubicacion == ubicacion).find_map(|x| x.ctl.datos().map(|d| (x.id, d)))
        };
        let semilla = ubicacion.bytes().chain([sesion]).fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        let (config, mtu) = match oferta {
            Some((parte, oferta)) => {
                if !self.datos_activos {
                    let pedido = FormatoDatos {
                        qmap: match oferta.qmap {
                            0 => 0,
                            5.. => 5,
                            _ => 1,
                        },
                        max_descarga: oferta.max_descarga,
                        max_datagramas: oferta.max_datagramas,
                        enlace: oferta.enlace,
                        interfaz: oferta.interfaz,
                        ethernet: false,
                    };
                    let acordado = match self.protocolo()?.preparar_datos(&pedido) {
                        Ok(f) => f,
                        Err(e) => {
                            self.anotar(format!("el módem no acepta el formato de datos, se usa el simple: {}", e));
                            FormatoDatos { qmap: 0, ..pedido }
                        }
                    };
                    let activado = {
                        let mut n = self.nucleo.borrow_mut();
                        let p = n.parte(parte).ok_or_else(|| ErrorModem::nuevo(Clase::Ausente, "el módem ya no está"))?;
                        p.ctl.activar_datos(acordado.qmap, acordado.max_descarga).and_then(|()| {
                            if acordado.ethernet { p.ctl.tramas_ethernet() } else { Ok(()) }
                        })
                    };
                    activado.map_err(|f| ErrorModem::rechazado(format!("preparar los datos: {}", f)))?;
                    self.datos_activos = true;
                    self.qmap = acordado.qmap;
                }
                self.nucleo.borrow_mut().crear_enlace(&ubicacion, sesion, Via::Datos(parte), semilla);
                (self.protocolo()?.conectar(sesion, apn)?, oferta.mtu)
            }
            None => (self.marcar(sesion, apn, semilla)?, 1500),
        };
        let mut config = config;
        config.mtu = Some(config.mtu.map_or(mtu, |m| m.min(mtu)));
        let (nombre, chip) = (self.nombre.clone(), self.modelo());
        let nombre = if sesion == 0 { nombre } else { format!("{}.{}", nombre, sesion) };
        self.nucleo.borrow_mut().publicar(&ubicacion, sesion, &nombre, &chip, config.clone()).map_err(ErrorModem::rechazado)?;
        Ok(config)
    }

    /// Sin camino de datos propio: PPP por un puerto AT.
    fn marcar(&mut self, sesion: u8, apn: &Apn, semilla: u32) -> R<ConfigIp> {
        let mut puertos: Vec<(u32, usize, Habla, usize)> = self.puertos().into_iter().filter(|p| p.2 == Habla::At).collect();
        // El del protocolo principal, al final: perderlo deja al módem mudo.
        puertos.sort_by_key(|p| Some((p.0, p.1)) == self.principal_en);
        let mut ultimo = ErrorModem::no_soportado("datos: este módem no tiene camino de datos ni puerto AT");
        for (parte, puerto, _, maximo) in puertos {
            if self.nucleo.borrow().ocupado(parte, puerto) {
                continue;
            }
            let mut canal = self.canal(parte, puerto, maximo);
            if let Err(e) = at::marcar(&mut canal, sesion.saturating_add(1), apn) {
                ultimo = e;
                continue;
            }
            let magico = semilla ^ (monotonico() as u32);
            let mut ppp = Ppp::nuevo(apn, magico);
            let primero = ppp.empezar();
            {
                let mut n = self.nucleo.borrow_mut();
                if let Some(p) = n.parte(parte) {
                    p.ctl.escribir(puerto, &primero).map_err(|f| ErrorModem::rechazado(format!("escribir al módem: {}", f)))?;
                }
                n.crear_enlace(&self.ubicacion, sesion, Via::Ppp { parte, puerto, ppp }, semilla);
            }
            let hasta = monotonico().saturating_add(PPP_PLAZO_NS);
            loop {
                let mut n = self.nucleo.borrow_mut();
                n.del_modem(parte);
                let estado = n.enlaces.iter().find(|e| e.sesion == sesion && e.modem == self.ubicacion).and_then(|e| match &e.via {
                    Via::Ppp { ppp, .. } => Some((ppp.fase(), ppp.configuracion(), String::from(ppp.causa()))),
                    Via::Datos(_) => None,
                });
                match estado {
                    Some((Fase::Abierto, config, _)) => return Ok(config),
                    Some((Fase::Terminado, _, causa)) => return Err(ErrorModem::rechazado(format!("PPP: {}", causa))),
                    None => return Err(ErrorModem::rechazado("el enlace PPP se cerró")),
                    _ if monotonico() >= hasta => return Err(ErrorModem::plazo("PPP")),
                    _ => n.girar(monotonico().saturating_add(S / 10)),
                }
            }
        }
        Err(ultimo)
    }

    /// Cierra la conexión y deja de quererla.
    pub fn desconectar(&mut self, sesion: u8) {
        let Some(i) = self.deseadas.iter().position(|d| d.sesion == sesion) else { return };
        let d = self.deseadas.remove(i);
        let ppp = self
            .nucleo
            .borrow()
            .enlaces
            .iter()
            .any(|e| e.modem == self.ubicacion && e.sesion == sesion && matches!(e.via, Via::Ppp { .. }));
        self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, Some(sesion));
        if d.conectada
            && !ppp
            && let Some(p) = &mut self.principal
            && let Err(e) = p.desconectar(sesion)
        {
            self.anotar(format!("desconectar {}: {}", sesion, e));
        }
        if self.deseadas.is_empty() {
            self.apagar_datos();
        }
    }

    /// La red la cerró: queda deseada y se vuelve a intentar.
    pub fn caida(&mut self, sesion: u8) {
        self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, Some(sesion));
        if let Some(d) = self.deseadas.iter_mut().find(|d| d.sesion == sesion) {
            d.conectada = false;
            d.reintento = monotonico().saturating_add(ESPERA_NS);
            self.anotar(format!("se cayó la conexión {}", sesion));
        }
    }

    /// Atiende lo que el módem contó sin que se lo pidieran.
    pub fn eventos(&mut self) {
        let mut eventos = self.principal.as_mut().map(|p| p.eventos()).unwrap_or_default();
        if let Some(a) = &mut self.auxiliar {
            eventos.extend(a.eventos().into_iter().filter(|e| *e == Evento::SmsNuevo && !eventos.contains(e)).collect::<Vec<_>>());
        }
        for e in eventos {
            match e {
                Evento::Sim => {
                    self.info_en = 0;
                    self.ingresar_pin_guardado();
                    let t = self.principal.as_mut().and_then(|p| p.sim().ok()).map(|s| s.texto()).unwrap_or_default();
                    self.anotar(format!("SIM: {}", t));
                }
                Evento::Registro => {
                    let Some(r) = self.principal.as_mut().and_then(|p| p.registro().ok()) else { continue };
                    self.anotar(format!("red: {} {}", r.estado.texto(), r.nombre));
                    if r.estado == Registro::Itinerancia && !self.itinerancia {
                        let abiertas: Vec<u8> = self.deseadas.iter().filter(|d| d.conectada).map(|d| d.sesion).collect();
                        for s in abiertas {
                            if let Some(p) = &mut self.principal {
                                let _ = p.desconectar(s);
                            }
                            self.caida(s);
                        }
                    }
                }
                Evento::Desconectado(s) => self.caida(s),
                Evento::Configuracion(s) => {
                    let Some(c) = self.principal.as_mut().and_then(|p| p.configuracion(s).ok()) else { continue };
                    self.nucleo.borrow_mut().reconfigurar(&self.ubicacion, s, c);
                }
                Evento::SmsNuevo => self.anotar(String::from("llegó un SMS («modem sms listar»)")),
                Evento::Radio | Evento::Senal(_) => {}
            }
        }
    }

    pub fn proximo_plazo(&self) -> i64 {
        let reintentos = self.deseadas.iter().filter(|d| !d.conectada).map(|d| d.reintento);
        reintentos.chain([self.revision]).filter(|p| *p != 0).min().unwrap_or(i64::MAX)
    }

    pub fn vencer(&mut self) {
        let ahora = monotonico();
        if self.revision != 0 && self.revision <= ahora {
            self.revision = ahora.saturating_add(REVISION_NS);
            if self.principal.is_none() {
                self.abrir();
            } else {
                self.eventos();
            }
            let ocioso = self.deseadas.is_empty();
            let partes = self.partes();
            let mut n = self.nucleo.borrow_mut();
            for id in partes {
                if let Some(p) = n.parte(id) {
                    p.ctl.ahorrar(ocioso);
                }
            }
        }
        let pendientes: Vec<u8> = self.deseadas.iter().filter(|d| !d.conectada && d.reintento <= ahora).map(|d| d.sesion).collect();
        for s in pendientes {
            let _ = self.intentar(s);
        }
    }

    /// Antes de dormir: cierra las conexiones y apaga los avisos.
    pub fn suspender(&mut self) {
        let abiertas: Vec<u8> = self.deseadas.iter().filter(|d| d.conectada).map(|d| d.sesion).collect();
        for s in abiertas {
            self.nucleo.borrow_mut().quitar_enlaces(&self.ubicacion, Some(s));
            if let Some(p) = &mut self.principal {
                let _ = p.desconectar(s);
            }
            if let Some(d) = self.deseadas.iter_mut().find(|d| d.sesion == s) {
                d.conectada = false;
                d.reintento = 0;
            }
        }
        self.apagar_datos();
        let despertar = self.despertar;
        if let Some(p) = &mut self.principal
            && let Err(e) = p.suspender(despertar)
        {
            self.anotar(format!("al dormir: {}", e));
        }
        self.revision = 0;
    }

    /// Falso si hubo que darlo por perdido.
    pub fn reanudar(&mut self) -> bool {
        let r = self.principal.as_mut().map(|p| p.reanudar());
        if let Some(Err(e)) = r {
            self.anotar(format!("al despertar: {}; se vuelve a abrir", e));
            self.abrir();
        }
        // Las conexiones se rehacen en la primera vuelta.
        let ahora = monotonico();
        self.revision = ahora;
        for d in &mut self.deseadas {
            d.reintento = ahora;
            d.fallos = 0;
        }
        self.principal.is_some()
    }
}
