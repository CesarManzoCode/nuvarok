//! Lo que comparten los protocolos y los datos: el puerto del hilo, el gestor,
//! los controladores y los enlaces con `red`. Mientras un protocolo espera una
//! respuesta, `girar` sigue moviendo paquetes y atendiendo interrupciones.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use controlador::cargador::Cargado;
use controlador::familias::modem::{Modem, Novedades};
use controlador::gestor::{ANCHO, Cambio, Clave, Gestor};
use modem::ethernet::{Puente, Salida};
use modem::ppp::{Fase, Ppp};
use modem::{Canal, ConfigIp, ErrorModem, R};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Error, Puerto, eprintln};
use red::Cliente as Red;
use red::cliente::{InterfazOfrecida, Oferta};

/// Claves del puerto del hilo; las del gestor empiezan en 0.
pub const CLAVE_COLA: u64 = ANCHO;
const CLAVES_RED: u64 = 2 * ANCHO;
/// Las de las conexiones de los programas (`clientes`).
pub const CLAVES_CLIENTE: u64 = 1 << 62;

const MS: i64 = 1_000_000;
/// Cada cuánto repite PPP lo que no le contestaron.
const PPP_NS: i64 = 3000 * MS;
/// Paquetes que esperan al módem antes de descartar.
const TOPE_COLA: usize = 512;
const POR_VUELTA: usize = 64;
/// Las redes celulares se prefieren menos que el cable y el wifi.
const METRICA: u32 = 700;

/// Un controlador en marcha: una función del aparato.
pub struct Parte {
    pub id: u32,
    pub nombre: String,
    pub ubicacion: String,
    pub ctl: Cargado<Modem>,
}

/// Por dónde van los paquetes de un enlace.
pub enum Via {
    /// El camino de datos del controlador.
    Datos(u32),
    /// PPP sobre un puerto serie.
    Ppp { parte: u32, puerto: usize, ppp: Ppp },
}

/// Una conexión de datos en marcha.
pub struct Enlace {
    pub modem: String,
    pub sesion: u8,
    pub via: Via,
    clave: u64,
    interfaz: Option<InterfazOfrecida>,
    pub puente: Puente,
    cola: VecDeque<Vec<u8>>,
    pub descartados: u64,
}

impl Enlace {
    fn entrante(&mut self, paquete: &[u8]) {
        if let (Some(i), Some(t)) = (&mut self.interfaz, self.puente.entrante(paquete))
            && i.entregar(&t).is_err()
        {
            self.descartados = self.descartados.saturating_add(1);
        }
    }

    pub fn en_red(&self) -> Option<u32> {
        self.interfaz.as_ref().map(InterfazOfrecida::id)
    }
}

const NOTAS: usize = 50;

pub struct Nucleo {
    pub puerto: Puerto,
    pub gestor: Gestor<Modem>,
    pub partes: Vec<Parte>,
    pub enlaces: Vec<Enlace>,
    /// Lo que el gestor contó y el bucle todavía no miró.
    pub cambios: VecDeque<Cambio<Modem>>,
    pub hay_pedidos: bool,
    /// Conexiones de programas con algo que leer.
    pub clientes_listos: Vec<u64>,
    /// La cadena de modelo del SMBIOS, para el desbloqueo FCC.
    pub modelo_smbios: Option<Vec<u8>>,
    /// Aparatos (por ubicación) con algo en sus puertos de control.
    pub avisados: BTreeSet<String>,
    pub reiniciados: BTreeSet<String>,
    /// Enlaces que se cayeron solos: aparato y sesión.
    pub caidos: Vec<(String, u8)>,
    /// Lo que contó el gestor: «modem estado» lo enseña.
    notas: VecDeque<String>,
    /// El canal de `red` del programa, y la conexión propia cuando se pide.
    pub red_del_programa: Option<nv::Canal>,
    red: Option<Red>,
    siguiente: u64,
    proximo_ppp: i64,
}

impl Nucleo {
    pub fn nuevo(puerto: Puerto, gestor: Gestor<Modem>, red_del_programa: Option<nv::Canal>) -> Nucleo {
        Nucleo {
            puerto,
            gestor,
            partes: Vec::new(),
            enlaces: Vec::new(),
            cambios: VecDeque::new(),
            hay_pedidos: false,
            clientes_listos: Vec::new(),
            modelo_smbios: None,
            avisados: BTreeSet::new(),
            reiniciados: BTreeSet::new(),
            caidos: Vec::new(),
            notas: VecDeque::new(),
            red_del_programa,
            red: None,
            siguiente: CLAVES_RED,
            proximo_ppp: i64::MAX,
        }
    }

    pub fn anotar(&mut self, texto: String) {
        // Un reintento que falla igual no ocupa otra línea.
        if self.notas.contains(&texto) {
            return;
        }
        if self.notas.len() >= NOTAS {
            self.notas.pop_front();
        }
        self.notas.push_back(texto);
    }

    pub fn notas(&self) -> impl Iterator<Item = &String> {
        self.notas.iter()
    }

    pub fn parte(&mut self, id: u32) -> Option<&mut Parte> {
        self.partes.iter_mut().find(|p| p.id == id)
    }

    /// Espera hasta `hasta` (o hasta que pase algo) y atiende lo que llegue.
    pub fn girar(&mut self, hasta: i64) {
        let plazo = self
            .partes
            .iter()
            .map(|p| p.ctl.proximo_plazo())
            .chain([hasta, self.gestor.proximo_plazo(), self.proximo_ppp])
            .min()
            .unwrap_or(i64::MAX);
        match self.puerto.esperar_varios(64, plazo) {
            Ok(paquetes) => {
                for p in &paquetes {
                    self.atender(p);
                }
            }
            Err(Error::Interrumpido | Error::PlazoVencido) => {}
            Err(e) => eprintln!("modem: PuertoEsperar falló: {} ({:?})", e.nombre(), e),
        }
        let ahora = monotonico();
        let vencidas: Vec<u32> = self.partes.iter().filter(|p| p.ctl.proximo_plazo() <= ahora).map(|p| p.id).collect();
        for id in vencidas {
            let Some(n) = self.parte(id).map(|p| p.ctl.vencer()) else { continue };
            self.aplicar(id, n);
        }
        if self.proximo_ppp <= ahora {
            self.vencer_ppp(ahora);
        }
        if self.gestor.proximo_plazo() <= ahora {
            let c = self.gestor.vencer();
            self.cambios.extend(c);
        }
    }

    fn atender(&mut self, p: &Paquete) {
        if p.clave == CLAVE_COLA {
            self.hay_pedidos = true;
        } else if p.clave >= CLAVES_CLIENTE {
            let _ = self.puerto.cancelar_espera(p.clave);
            self.clientes_listos.push(p.clave);
        } else if p.clave >= CLAVES_RED {
            if let Some(i) = self.enlaces.iter().position(|e| e.clave == p.clave) {
                self.de_red(i);
            }
        } else {
            match self.gestor.clave(p.clave) {
                Clave::Aviso { id, numero } => {
                    if let Some(n) = self.parte(id).map(|x| x.ctl.atender(numero, p)) {
                        self.aplicar(id, n);
                    }
                }
                Clave::Propia => {
                    let c = self.gestor.atender(p.clave);
                    self.cambios.extend(c);
                }
                Clave::Ajena => {}
            }
        }
    }

    fn aplicar(&mut self, id: u32, n: Novedades) {
        let Some(ubicacion) = self.parte(id).map(|p| p.ubicacion.clone()) else { return };
        let con_ppp = self.enlaces.iter().any(|e| matches!(e.via, Via::Ppp { parte, .. } if parte == id));
        if n.datos || (n.control && con_ppp) {
            self.del_modem(id);
        }
        if n.puede_enviar {
            for i in 0..self.enlaces.len() {
                self.vaciar(i);
            }
        }
        if n.control {
            self.avisados.insert(ubicacion.clone());
        }
        if n.reiniciado {
            self.reiniciados.insert(ubicacion);
        }
    }

    /// Lo que llegó del módem, hacia `red`.
    pub fn del_modem(&mut self, id: u32) {
        let Some(k) = self.partes.iter().position(|p| p.id == id) else { return };
        for (sesion, paquete) in self.partes[k].ctl.recibir_ip() {
            let modem = &self.partes[k].ubicacion;
            if let Some(e) = self.enlaces.iter_mut().find(|e| e.sesion == sesion && &e.modem == modem) {
                e.entrante(&paquete);
            }
        }
        for e in &mut self.enlaces {
            let Via::Ppp { parte, puerto, ppp } = &mut e.via else { continue };
            if *parte != id {
                continue;
            }
            let puerto = *puerto;
            let mut llegados = Vec::new();
            for _ in 0..256 {
                let Ok(Some(d)) = self.partes[k].ctl.leer(puerto) else { break };
                let s = ppp.meter(&d);
                if !s.escribir.is_empty() {
                    let _ = self.partes[k].ctl.escribir(puerto, &s.escribir);
                }
                llegados.extend(s.paquetes);
            }
            let cayo = ppp.fase() == Fase::Terminado;
            for p in llegados {
                e.entrante(&p);
            }
            if cayo && e.interfaz.is_some() {
                self.caidos.push((e.modem.clone(), e.sesion));
            }
        }
    }

    /// Lo que `red` quiere mandar por el enlace `i`.
    fn de_red(&mut self, i: usize) {
        let Some(e) = self.enlaces.get_mut(i) else { return };
        let Some(interfaz) = &mut e.interfaz else { return };
        let tramas = if interfaz.cerrada() { None } else { interfaz.sacar(POR_VUELTA).ok() };
        let Some(tramas) = tramas else {
            // `red` se fue o los anillos se rompieron: la interfaz se acabó.
            let _ = self.puerto.cancelar_espera(e.clave);
            e.interfaz = None;
            self.caidos.push((e.modem.clone(), e.sesion));
            return;
        };
        for t in tramas {
            match e.puente.saliente(&t) {
                Salida::AlModem(p) if e.cola.len() < TOPE_COLA => e.cola.push_back(p),
                Salida::AlModem(_) => e.descartados = e.descartados.saturating_add(1),
                Salida::Respuesta(r) => {
                    let _ = interfaz.entregar(&r);
                }
                Salida::Nada => {}
            }
        }
        self.vaciar(i);
    }

    fn vaciar(&mut self, i: usize) {
        let Some(e) = self.enlaces.get_mut(i) else { return };
        match &mut e.via {
            Via::Datos(parte) => {
                let parte = *parte;
                let Some(p) = self.partes.iter_mut().find(|p| p.id == parte) else { return };
                while !e.cola.is_empty() {
                    let lote: Vec<&[u8]> = e.cola.iter().take(POR_VUELTA).map(Vec::as_slice).collect();
                    match p.ctl.enviar_ip(e.sesion, &lote) {
                        Ok(0) => break,
                        Ok(n) => {
                            let n = n.min(e.cola.len());
                            e.cola.drain(..n);
                        }
                        Err(_) => {
                            e.descartados = e.descartados.saturating_add(e.cola.len() as u64);
                            e.cola.clear();
                        }
                    }
                }
            }
            Via::Ppp { parte, puerto, ppp } => {
                let (parte, puerto) = (*parte, *puerto);
                let Some(p) = self.partes.iter_mut().find(|p| p.id == parte) else { return };
                let maximo = p.ctl.puertos().get(puerto).map_or(512, |x| x.maximo.max(64));
                while let Some(paquete) = e.cola.pop_front() {
                    let Some(t) = ppp.enviar_ip(&paquete) else { continue };
                    if t.chunks(maximo).any(|c| p.ctl.escribir(puerto, c).is_err()) {
                        e.descartados = e.descartados.saturating_add(1);
                        break;
                    }
                }
            }
        }
    }

    fn vencer_ppp(&mut self, ahora: i64) {
        let mut pendiente = false;
        for e in &mut self.enlaces {
            let Via::Ppp { parte, puerto, ppp } = &mut e.via else { continue };
            if matches!(ppp.fase(), Fase::Abierto | Fase::Terminado) {
                continue;
            }
            pendiente = true;
            let t = ppp.vencer();
            if let Some(p) = self.partes.iter_mut().find(|p| p.id == *parte)
                && !t.is_empty()
            {
                let _ = p.ctl.escribir(*puerto, &t);
            }
        }
        self.proximo_ppp = if pendiente { ahora.saturating_add(PPP_NS) } else { i64::MAX };
    }

    /// Si el puerto lo tiene tomado PPP.
    pub fn ocupado(&self, parte: u32, puerto: usize) -> bool {
        self.enlaces.iter().any(|e| matches!(e.via, Via::Ppp { parte: p, puerto: n, .. } if p == parte && n == puerto))
    }

    /// Anota un enlace todavía sin interfaz.
    pub fn crear_enlace(&mut self, modem: &str, sesion: u8, via: Via, semilla: u32) {
        let clave = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1);
        let ppp = matches!(via, Via::Ppp { .. });
        self.enlaces.push(Enlace {
            modem: String::from(modem),
            sesion,
            via,
            clave,
            interfaz: None,
            puente: Puente::nuevo(semilla, ConfigIp::default()),
            cola: VecDeque::new(),
            descartados: 0,
        });
        if ppp {
            self.proximo_ppp = monotonico().saturating_add(PPP_NS);
        }
    }

    /// Ofrece a `red` la interfaz de un enlace ya configurado.
    pub fn publicar(&mut self, modem: &str, sesion: u8, nombre: &str, chip: &str, config: ConfigIp) -> Result<(), String> {
        let Some(i) = self.enlaces.iter().position(|e| e.modem == modem && e.sesion == sesion) else {
            return Err(String::from("el enlace se cerró mientras se configuraba"));
        };
        if self.red.is_none() {
            let canal = self.red_del_programa.as_ref().ok_or("sin conexión con el servicio de red")?;
            let copia = nv::Canal::desde_manija(canal.duplicar_igual().map_err(|e| format!("duplicar el canal de red: {}", e.nombre()))?);
            let propio = Red::nuevo(copia).conectar_canal().map_err(|e| format!("conectar con el servicio de red: {}", e))?;
            self.red = Some(Red::nuevo(propio));
        }
        let Some(red) = &self.red else { return Err(String::from("sin conexión con el servicio de red")) };
        let e = &mut self.enlaces[i];
        let mtu = config.mtu.unwrap_or(1500).clamp(red::ofrecida::MTU_MENOR, red::ofrecida::MTU_MAYOR);
        e.puente.configurar(config);
        let oferta = Oferta { nombre, mac: e.puente.mac, mtu, metrica: METRICA, casillas: 0, controlador: "modem", chip };
        let mut interfaz = red.ofrecer(&oferta).map_err(|x| format!("el servicio de red no aceptó la interfaz: {}", x))?;
        self.puerto
            .observar(interfaz.eventos(), e.clave, red::ofrecida::AVISO | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|x| format!("observar la interfaz: {}", x.nombre()))?;
        interfaz.informar_enlace(true, 0, 2);
        if let Some(a) = e.puente.anuncio() {
            let _ = interfaz.entregar(&a);
        }
        e.interfaz = Some(interfaz);
        Ok(())
    }

    /// La red cambió la configuración de un enlace ya publicado.
    pub fn reconfigurar(&mut self, modem: &str, sesion: u8, config: ConfigIp) {
        if let Some(e) = self.enlaces.iter_mut().find(|e| e.sesion == sesion && e.modem == modem) {
            e.puente.configurar(config);
            if let (Some(i), Some(a)) = (&mut e.interfaz, e.puente.anuncio()) {
                let _ = i.entregar(&a);
            }
        }
    }

    /// Cierra los enlaces de un aparato (uno o todos). Al soltar la interfaz,
    /// `red` la quita.
    pub fn quitar_enlaces(&mut self, modem: &str, sesion: Option<u8>) {
        let mut i = 0;
        while i < self.enlaces.len() {
            let e = &mut self.enlaces[i];
            if e.modem != modem || sesion.is_some_and(|s| s != e.sesion) {
                i += 1;
                continue;
            }
            if e.interfaz.is_some() {
                let _ = self.puerto.cancelar_espera(e.clave);
            }
            if let Via::Ppp { parte, puerto, ppp } = &mut e.via {
                let t = ppp.cerrar();
                if let Some(p) = self.partes.iter_mut().find(|p| p.id == *parte) {
                    let _ = p.ctl.escribir(*puerto, &t);
                }
            }
            self.enlaces.remove(i);
        }
    }
}

/// El canal de control de un protocolo: un puerto de un controlador.
pub struct CanalModem {
    pub nucleo: Rc<RefCell<Nucleo>>,
    pub parte: u32,
    pub puerto: usize,
    pub maximo: usize,
}

impl Canal for CanalModem {
    fn enviar(&mut self, datos: &[u8]) -> R<()> {
        let mut n = self.nucleo.borrow_mut();
        if n.ocupado(self.parte, self.puerto) {
            return Err(ErrorModem::rechazado("el puerto está en uso por la conexión PPP"));
        }
        let Some(p) = n.parte(self.parte) else { return Err(ErrorModem::nuevo(modem::Clase::Ausente, "el módem ya no está")) };
        for c in datos.chunks(self.maximo.max(1)) {
            p.ctl.escribir(self.puerto, c).map_err(|f| ErrorModem::rechazado(format!("escribir al módem: {}", f)))?;
        }
        Ok(())
    }

    fn recibir(&mut self, plazo_ms: u32) -> R<Option<Vec<u8>>> {
        let hasta = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(MS));
        loop {
            let mut n = self.nucleo.borrow_mut();
            if n.ocupado(self.parte, self.puerto) {
                return Ok(None);
            }
            let Some(p) = n.parte(self.parte) else { return Err(ErrorModem::nuevo(modem::Clase::Ausente, "el módem ya no está")) };
            if let Some(d) = p.ctl.leer(self.puerto).map_err(|f| ErrorModem::rechazado(format!("leer del módem: {}", f)))? {
                return Ok(Some(d));
            }
            if monotonico() >= hasta {
                return Ok(None);
            }
            // Como mucho 50 ms: un aviso pudo llegar entre leer y esperar.
            n.girar(hasta.min(monotonico().saturating_add(50 * MS)));
        }
    }

    fn maximo(&self) -> usize {
        self.maximo
    }
}
