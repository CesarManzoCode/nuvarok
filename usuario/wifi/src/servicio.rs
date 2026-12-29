//! El servicio: las tarjetas que le da el administrador, sus clientes, sus
//! interfaces en `red` y la energía. Un solo hilo.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;

use administrador::publicado::codigo_bus;
use administrador::{Cliente as Administrador, EntradaAparato, Obtenido};
use biblioteca as nv;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::Identidad;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::concesion::{PCI_CON_FIRMWARE, PciConFirmware, SDIO_CON_EQUIPO, SdioConEquipo};
use controlador::fallo::{Con, Fallo as Falla};
use controlador::familias::wifi::Wifi;
use controlador::gestor::{Ajustes, Cambio, Clave, Entrega, Entregar, Gestor, Nuevo, Politica, VecinoPropio};
use controlador::modulo::{AparatoModulo, Familia};
use controlador::remoto;
use controlador::remoto::acpi::{FuenteGpio, Local, SinGpio};
use controlador::remoto::gpio::PorAdministrador;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Atender, BASE_APARTE, Contestacion, Servidor, canal_adjunto};
use nv::canal::{Buzon, ManijaRecibida, vaciar_buzones};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Instante, Paquete, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error, eprintln};
use red::{ErrorRed, Oferta};
use red::ofrecida::AVISO;

use crate::buscar::Motivo;
use crate::conexion::{Meta, validar};
use crate::del_equipo::Fuente;
use crate::guardadas::{Guardadas, sin_secretos};
use crate::protocolo::{
    AjustesRed, Aviso, Clase, Estado, Fase, Guardada, NOMBRE_CANAL, Panel, Perfil, PuntoAcceso, Tarjeta, Viaja, ancho_de, aviso, leer_mac, operacion, poner_lista,
};
use crate::radio::{PUNTO, Radio, SEGUNDO};

const CLAVE_ENERGIA: u64 = 1;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 2;
/// Las interfaces en `red`: dos por tarjeta.
const BASE_BOCA: u64 = 1 << 16;
const BASE_MONITOR: u64 = 1 << 26;
/// Cada cuánto se vuelve a ofrecer una interfaz que `red` no aceptó.
const ENTRE_OFERTAS: i64 = 5 * SEGUNDO;
const TRAMAS_POR_TANDA: usize = 64;
/// Lo que cabe en una contestación, con margen.
const MAX_TEXTO: usize = 56 * 1024;
const MAX_NOTAS: usize = 32;
/// Cada cuánto se mira si ya llegó lo guardado.
const MIRAR_LECTURA: i64 = SEGUNDO / 20;
/// Lo que se espera al disco antes de dormir.
const PLAZO_DISCO_MS: u64 = 1_000;

/// Los módulos de controlador cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();

struct Puesto {
    /// El del gestor.
    id: u32,
    nombre: String,
    controlador: String,
    /// Lo que se anotó antes de que hubiera radio, y por qué no la hay.
    notas: Vec<String>,
    radio: Option<Radio>,
    /// Lo de su red que se le puso a su interfaz.
    puesta: crate::direccion::Puesto,
}

struct Servicio {
    gestor: Gestor<Wifi>,
    puestos: Vec<Puesto>,
    red: Option<red::Cliente>,
    proxima_oferta: i64,
    guardadas: Rc<RefCell<Guardadas>>,
    suscriptores: Vec<Buzon>,
    energia: Option<Oyente>,
    /// La conexión con que arrancó y las que se abrieron desde ella: solo esas dan
    /// el almacén.
    duenas: Vec<u64>,
    del_equipo: Arc<Fuente>,
}

fn mal(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Error::ArgumentoInvalido, texto)
}

/// Lo que la tarjeta no puede hacer ahora.
fn no_puede(texto: String) -> Fallo {
    Fallo::nuevo(Error::EstadoIncorrecto, texto)
}

fn oyente(s: &Servidor) -> Option<Oyente> {
    let r = energia::oyente(NOMBRE_CANAL).and_then(|o| s.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO).map(|()| o));
    match r {
        Ok(o) => Some(o),
        Err(e) => {
            eprintln!("wifi: sin los eventos de energía: {} ({:?}); no sabrá cuándo dormir ni cuándo reanudar", e.nombre(), e);
            None
        }
    }
}

/// A la tarjeta cuyo módulo pide lo que el equipo dice de ella (`PCI_CON_FIRMWARE`)
/// se le da junto con la función; las demás la reciben sola.
fn al_entregar(administrador: Administrador, catalogo: Arc<Catalogo>, gpio: Arc<dyn FuenteGpio>, fuente: Arc<Fuente>) -> Entregar {
    Arc::new(move |_id: u32, e: &EntradaAparato, que: Obtenido| -> Result<Entrega, Falla> {
        let aparato = match que {
            Obtenido::Pci(a) => a,
            Obtenido::Remoto(canal) if e.bus == codigo_bus::SDIO => {
                return con_equipo(&administrador, &catalogo, e, canal, &fuente);
            }
            otro => return Ok(Entrega::Igual(otro)),
        };
        let id = Identidad::otro(PCI_CON_FIRMWARE, &[&format!("{:04x}:{:04x}", e.fabricante, e.aparato)]);
        if !catalogo.candidatos(&id)?.iter().any(|c| c.familia == Wifi::NOMBRE) {
            return Ok(Entrega::Igual(Obtenido::Pci(aparato)));
        }
        let dicho = fuente.para(e);
        let mut fallos = dicho.fallos;
        let acpi = match administrador.acompanante(e) {
            Ok(a) => a.map(|a| Box::new(Local::nuevo(a, None, Arc::clone(&gpio))) as Box<dyn AparatoAcpi>),
            Err(x) => {
                fallos.push(format!("tomar su aparato del ACPI: {} ({:?})", x.nombre(), x));
                None
            }
        };
        let conexion = PciConFirmware { aparato, acpi, equipo: dicho.equipo, variables: dicho.variables, fallos };
        Ok(Entrega::Modulo(AparatoModulo::Otro { bus: String::from(PCI_CON_FIRMWARE), conexion: Box::new(conexion) }))
    })
}

/// Una función SDIO con el nombre del equipo, si su módulo la pide así.
fn con_equipo(administrador: &Administrador, catalogo: &Catalogo, e: &EntradaAparato, canal: Canal, fuente: &Fuente) -> Result<Entrega, Falla> {
    let identidad = administrador.identidad(e).con("administrador: IDENTIDAD")?;
    let (Some(fabricante), Some(aparato)) = (identidad.valores.first(), identidad.valores.get(1)) else {
        return Ok(Entrega::Igual(Obtenido::Remoto(canal)));
    };
    let id = Identidad::otro(SDIO_CON_EQUIPO, &[&format!("{:04x}:{:04x}", fabricante, aparato)]);
    if !catalogo.candidatos(&id)?.iter().any(|c| c.familia == Wifi::NOMBRE) {
        return Ok(Entrega::Igual(Obtenido::Remoto(canal)));
    }
    let sdio = Box::new(remoto::sdio::Cliente::nuevo(canal)?);
    let dicho = fuente.para(e);
    for f in &dicho.fallos {
        eprintln!("wifi: {}", f);
    }
    let conexion = SdioConEquipo { sdio, equipo: dicho.equipo };
    Ok(Entrega::Modulo(AparatoModulo::Otro { bus: String::from(SDIO_CON_EQUIPO), conexion: Box::new(conexion) }))
}

pub fn correr(
    canal: Canal,
    administrador: Option<Canal>,
    catalogo: Option<Arc<Catalogo>>,
    red: Option<Canal>,
    del_equipo: Option<nv::Memoria>,
    vecino_propio: Option<VecinoPropio>,
) -> i64 {
    let mut s = match Servidor::nuevo(NOMBRE_CANAL) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("wifi: no se pudo crear su puerto: {} ({:?}); el servicio no arranca", e.nombre(), e);
            return -(e as i64);
        }
    };
    let administrador = administrador.map(Administrador::nuevo);
    // Las líneas GPIO de una tarjeta son de quien maneja los pines.
    let gpio: Arc<dyn FuenteGpio> = match administrador.as_ref().map(Administrador::conectar) {
        Some(Ok(a)) => Arc::new(PorAdministrador::nuevo(a)),
        _ => Arc::new(SinGpio),
    };
    let del_equipo = Arc::new(Fuente::nueva(del_equipo.as_ref()));
    let entregar = match (administrador.as_ref().map(Administrador::conectar), &catalogo) {
        (Some(Ok(a)), Some(c)) => Some(al_entregar(a, Arc::clone(c), Arc::clone(&gpio), Arc::clone(&del_equipo))),
        (Some(Err(e)), _) => {
            eprintln!("wifi: sin otra conexión con el administrador: {} ({:?}); las tarjetas no sabrán los límites de potencia del equipo", e.nombre(), e);
            None
        }
        _ => None,
    };
    let ajustes = Ajustes { servicio: NOMBRE_CANAL, que: "Wi-Fi", base: BASE_APARTE, politica: Politica::CRECIENTE, gpio, vecino_propio, entregar };
    let gestor = match Gestor::nuevo(ajustes, &s.puerto, administrador, catalogo, &MODULOS) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("wifi: no se pudo duplicar su puerto: {} ({:?}); el servicio no arranca", e.nombre(), e);
            return -(e as i64);
        }
    };
    let mut quien = Servicio {
        gestor,
        puestos: Vec::new(),
        red: red.map(red::Cliente::nuevo),
        proxima_oferta: 0,
        guardadas: Rc::new(RefCell::new(Guardadas::nuevas())),
        suscriptores: Vec::new(),
        energia: oyente(&s),
        duenas: Vec::new(),
        del_equipo,
    };
    s.atender(canal, &mut quien)
}

impl Servicio {
    // --- Tarjetas ---------------------------------------------------------------------------------------

    fn puesto(&mut self, id: u32) -> Option<&mut Puesto> {
        self.puestos.iter_mut().find(|p| p.id == id)
    }

    fn aplicar(&mut self, s: &Servidor, cambios: Vec<Cambio<Wifi>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => self.agregar(s, &n),
                Cambio::Arrancado { id, controlador, notas } => self.poner(id, controlador, notas),
                Cambio::Soltar { id } => self.soltar(s, id),
                Cambio::Quitado { id } => {
                    self.puestos.retain(|p| p.id != id);
                    self.avisar(Aviso { tipo: aviso::TARJETA, tarjeta: id, valor: 0 });
                }
                Cambio::Nota { id, texto, .. } => {
                    if let Some(p) = id.and_then(|id| self.puesto(id)) {
                        p.anotar(texto);
                    }
                    // Las demás ya las escribió el gestor en la consola.
                }
            }
        }
    }

    fn agregar(&mut self, s: &Servidor, n: &Nuevo) {
        // El primer número libre: una que se quitó deja el suyo.
        let nombre = (0u32..).map(|k| format!("wifi{}", k)).find(|x| !self.puestos.iter().any(|p| p.nombre == *x)).unwrap_or_default();
        let modulo = &n.candidato.modulo;
        let e = &n.entrada;
        self.puestos.push(Puesto {
            id: n.id,
            nombre: nombre.clone(),
            controlador: String::from(modulo.strip_prefix("ctl-wifi-").unwrap_or(modulo)),
            notas: alloc::vec![format!("aparato «{}» ({}), {}; módulo «{}»", e.nombre(), e.ruta(), n.identidad.describir(), modulo)],
            radio: None,
            puesta: None,
        });
        let cambios = self.gestor.adoptar(n, &nombre);
        self.aplicar(s, cambios);
        self.avisar(Aviso { tipo: aviso::TARJETA, tarjeta: n.id, valor: 0 });
    }

    fn poner(&mut self, id: u32, c: Cargado<Wifi>, notas: Vec<String>) {
        let guardadas = Rc::clone(&self.guardadas);
        let Some(p) = self.puesto(id) else { return };
        let mut r = Radio::nueva(c, p.nombre.clone(), guardadas);
        for n in notas {
            r.anotar(format!("arrancó mientras el sistema dormía: {}", n));
        }
        p.notas.truncate(1);
        let apagada = r.guardadas.borrow().apagadas.contains(&r.mac);
        if !apagada && !r.interruptor && let Err(e) = r.encender() {
            r.quejarse("encender al arrancar", e);
        }
        r.avisar(aviso::TARJETA, 1);
        p.radio = Some(r);
        self.proxima_oferta = 0;
    }

    /// La tarjeta se fue o dejó de responder: se suelta y el gestor vuelve a pedirla.
    fn soltar(&mut self, s: &Servidor, id: u32) {
        if let Some(p) = self.puesto(id) {
            // Soltar la radio detiene el chip y quita sus interfaces de `red`.
            p.radio = None;
        }
        let nota = self.gestor.soltado(id);
        self.aplicar(s, nota.into_iter().collect());
        self.avisar(Aviso { tipo: aviso::TARJETA, tarjeta: id, valor: 0 });
        self.avisar(Aviso { tipo: aviso::ESTADO, tarjeta: id, valor: 0 });
    }

    fn avisar(&mut self, a: Aviso) {
        let mut e = Escritor::default();
        a.escribir(&mut e);
        self.suscriptores.retain_mut(|b| match b.enviar(&e.0) {
            Ok(()) => true,
            Err(Error::DebeEsperar) => {
                eprintln!("wifi: un suscriptor no lee sus avisos: se pierde uno");
                true
            }
            Err(_) => false,
        });
    }

    // --- Interfaces en `red` --------------------------------------------------------------------------------

    fn ofrecer(&mut self, s: &Servidor, ahora: i64) {
        let Some(red) = &self.red else { return };
        if ahora < self.proxima_oferta {
            return;
        }
        for p in &mut self.puestos {
            let Some(r) = &mut p.radio else { continue };
            for n in 0..r.bocas.len() {
                let Some((nombre, mac, mtu)) = r.bocas[n].quiere.clone().filter(|_| r.bocas[n].ofrecida.is_none()) else { continue };
                let chip = r.chip.chip();
                let oferta = Oferta { nombre: &nombre, mac, mtu, metrica: 0, casillas: 0, controlador: &p.controlador, chip: &chip };
                match red.ofrecer(&oferta) {
                    Ok(o) => {
                        let clave = BASE_BOCA + u64::from(p.id) * 2 + n as u64;
                        let _ = s.puerto.cancelar_espera(clave);
                        if let Err(e) = s.observar(o.eventos(), clave, AVISO | senales::PAR_CERRADO) {
                            r.quejarse("observar la interfaz de red", format!("{} ({:?})", e.nombre(), e));
                            self.proxima_oferta = ahora + ENTRE_OFERTAS;
                            return;
                        }
                        r.anotar(format!("interfaz «{}» puesta en la red", nombre));
                        let (arriba, mbps) = r.bocas[n].enlace;
                        let id = o.id();
                        r.bocas[n].ofrecida = Some(o);
                        r.bocas[n].poner_enlace(arriba, mbps);
                        crate::direccion::compartir(red, r, n, id);
                        r.avisar(aviso::ESTADO, 0);
                    }
                    Err(ErrorRed::Sistema(Error::ParCerrado)) => {
                        r.quejarse("ofrecer la interfaz", "el servicio `red` no corre: esta tarjeta se conecta pero nadie recibe sus datos");
                        self.red = None;
                        return;
                    }
                    Err(e) => {
                        r.anotar(format!("`red` no aceptó la interfaz «{}»: {}; se vuelve a ofrecer", nombre, e));
                        self.proxima_oferta = ahora + ENTRE_OFERTAS;
                        return;
                    }
                }
            }
        }
    }

    fn atender_boca(&mut self, s: &Servidor, clave: u64, ahora: i64) {
        let n = clave - BASE_BOCA;
        let boca = (n % 2) as usize;
        // La interfaz pudo soltarse con su aviso todavía en el puerto.
        let Some(r) = self.puesto((n / 2) as u32).and_then(|p| p.radio.as_mut()).filter(|r| r.bocas[boca].ofrecida.is_some()) else {
            let _ = s.puerto.cancelar_espera(clave);
            return;
        };
        let Some(o) = &mut r.bocas[boca].ofrecida else { return };
        let cerrada = match o.sacar(TRAMAS_POR_TANDA) {
            Ok(tramas) => {
                let cerrada = tramas.is_empty() && o.cerrada();
                for t in tramas {
                    r.salir(boca as u8, t, ahora);
                }
                r.vaciar_colas(ahora);
                cerrada
            }
            Err(f) => {
                r.quejarse("el anillo de la interfaz de red se rompió", format!("{:?}", f));
                true
            }
        };
        if cerrada {
            let _ = s.puerto.cancelar_espera(clave);
            r.bocas[boca].ofrecida = None;
            r.anotar(String::from("`red` quitó la interfaz: se vuelve a ofrecer"));
            self.proxima_oferta = ahora + SEGUNDO;
        }
    }

    // --- Energía --------------------------------------------------------------------------------------------

    fn atender_energia(&mut self, s: &Servidor) {
        let Some(mascara) = self.energia.as_ref().map(|o| o.leer()) else { return };
        if mascara & SUSPENDIENDO != 0 {
            self.gestor.dormir();
            for r in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
                let direccion = if r.despertara() { crate::direccion::propia(self.red.as_ref(), r) } else { None };
                r.suspender(direccion);
            }
            self.gestor.dormidos();
            if !self.guardadas.borrow().terminar(PLAZO_DISCO_MS) {
                eprintln!("wifi: quedan redes por guardar");
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.gestor.despertar();
            let ahora = monotonico();
            let mut resultados = Vec::new();
            let mut fallaron = Vec::new();
            for p in &mut self.puestos {
                let Some(r) = &mut p.radio else { continue };
                match r.reanudar(ahora) {
                    Ok(retomada) => resultados.push((retomada, false)),
                    Err(texto) => {
                        r.quejarse("no se pudo reanudar", &texto);
                        p.anotar(format!("al reanudar falló: {}", texto));
                        fallaron.push(p.id);
                        resultados.push((false, true));
                    }
                }
            }
            for id in fallaron {
                self.soltar(s, id);
            }
            if let Some(o) = &self.energia {
                for (retomada, fallida) in resultados {
                    o.anotar_reanudado(retomada, fallida);
                }
            }
        }
    }

    // --- Peticiones -------------------------------------------------------------------------------------------

    fn radio(&mut self, l: &mut Lector<'_>) -> R<&mut Radio> {
        let id = l.u32()?;
        let p = self.puesto(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa tarjeta ya no está"))?;
        let porque = p.notas.last().cloned().unwrap_or_default();
        p.radio.as_mut().ok_or_else(|| no_puede(format!("la tarjeta no está en marcha: {}", porque)))
    }

    fn escribir_guardadas(&mut self) -> R<()> {
        let r = self.guardadas.borrow().escribir();
        self.avisar(Aviso { tipo: aviso::GUARDADAS, ..Aviso::default() });
        r.map_err(|t| Fallo::nuevo(Error::Hardware, t))
    }

    /// Las que esperan una red guardada vuelven a mirar.
    fn apurar_solas(&mut self) {
        for r in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
            if r.union.is_none() && r.meta == Meta::Sola {
                r.apurar();
            }
        }
    }

    fn conectar(&mut self, l: &mut Lector<'_>) -> R<()> {
        let mut antes = Lector(l.0);
        self.radio(&mut antes)?;
        let tarjeta = l.u32()?;
        let mut p = Perfil::leer(l)?;
        let guardar = l.u32()? != 0;
        let mut g = self.guardadas.borrow_mut();
        // Con el secreto vacío vale el que esté guardado.
        if p.contrasena.is_empty()
            && p.clase != Clase::Abierta
            && let Some(v) = g.cual(&p.ssid, p.clase)
        {
            p.contrasena = v.perfil.contrasena.clone();
            if p.empresa.certificado.is_empty() {
                p.empresa.certificado = v.perfil.empresa.certificado.clone();
            }
        }
        let revisado = validar(&p, true);
        if let Err(t) = revisado {
            drop(g);
            crate::guardadas::limpiar(&mut p);
            return Err(mal(t));
        }
        let id = if guardar { g.guardar(p.clone()) } else { g.cual(&p.ssid, p.clase).map_or(0, |v| v.id) };
        drop(g);
        let escrito = if guardar { self.escribir_guardadas() } else { Ok(()) };
        self.radio(&mut Lector(&tarjeta.to_le_bytes()))?.pedir_conexion(p, id).map_err(no_puede)?;
        // Se conecta aunque no se haya podido guardar, y se dice.
        escrito
    }

    fn encender(&mut self, l: &mut Lector<'_>) -> R<()> {
        let r = self.radio(l)?;
        let si = l.u32()? != 0;
        let mac = r.mac;
        if si {
            r.encender().map_err(no_puede)?;
            r.meta = Meta::Sola;
            r.apurar();
        } else {
            r.apagar();
        }
        let mut g = self.guardadas.borrow_mut();
        g.apagadas.retain(|m| *m != mac);
        if !si {
            g.apagadas.push(mac);
        }
        drop(g);
        self.escribir_guardadas()
    }

    fn almacen(&mut self, manijas: Vec<ManijaRecibida>) -> R<()> {
        let canal = canal_adjunto(manijas)?;
        let r = self.guardadas.borrow_mut().abrir(archivos_cliente::Cliente::nuevo(canal));
        r.map_err(|t| Fallo::nuevo(Error::Hardware, t))
    }

    /// Cuando llega lo guardado, se aplica a lo que ya estaba en marcha.
    fn estrenar_guardadas(&mut self) {
        let Some(r) = self.guardadas.borrow_mut().estrenar() else { return };
        if let Err(t) = r {
            eprintln!("wifi: lo guardado no se usa: {}", t);
        }
        // Lo que se dejó apagado se apaga, aunque ya hubiera encendido.
        let apagadas = self.guardadas.borrow().apagadas.clone();
        let ahorro = self.guardadas.borrow().ahorro;
        for x in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
            if apagadas.contains(&x.mac) {
                x.apagar();
            }
            x.poner_ahorro(ahorro, monotonico());
            x.poner_region();
        }
        // Las de antes quedaron guardadas ahí, quizá con otro número.
        let g = self.guardadas.borrow();
        let numero = |p: &Perfil| g.cual(&p.ssid, p.clase).map_or(0, |v| v.id);
        for x in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
            if let Some(u) = x.union.as_mut().filter(|u| u.id != 0) {
                u.id = numero(&u.perfil);
            }
            if let Meta::Una { perfil, id } = &mut x.meta
                && *id != 0
            {
                *id = numero(perfil);
            }
        }
        drop(g);
        self.apurar_solas();
        self.avisar(Aviso { tipo: aviso::GUARDADAS, ..Aviso::default() });
    }

    fn tarjetas(&self) -> Vec<Tarjeta> {
        let una = |p: &Puesto| {
            let base = p.radio.as_ref().map(|r| r.tarjeta()).unwrap_or_default();
            let fallo = if p.radio.is_some() { String::new() } else { p.notas.last().cloned().unwrap_or_default() };
            Tarjeta { id: p.id, nombre: p.nombre.clone(), controlador: p.controlador.clone(), fallo, ..base }
        };
        self.puestos.iter().map(una).collect()
    }

    fn estado(&mut self, l: &mut Lector<'_>, ahora: i64) -> R<Estado> {
        let id = l.u32()?;
        let red = self.red.as_ref();
        let p = self.puestos.iter_mut().find(|p| p.id == id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa tarjeta ya no está"))?;
        let Some(r) = &p.radio else {
            let porque = p.notas.last().cloned().unwrap_or_default();
            return Ok(Estado { fase: Fase::Desconectada, fallo: format!("la tarjeta no está en marcha: {}", porque), ..Default::default() });
        };
        let mut e = r.estado(ahora);
        crate::direccion::completar(red, r, &mut e);
        Ok(e)
    }

    /// La tarjeta conectada o, sin ninguna, la primera.
    fn panel(&mut self, ahora: i64) -> Panel {
        let mut panel = Panel { tarjetas: self.puestos.len() as u32, ..Panel::default() };
        let conectada = |p: &Puesto| p.radio.as_ref().is_some_and(|r| r.union.as_ref().is_some_and(|u| u.conectada()));
        let Some(p) = self.puestos.iter().find(|p| conectada(p)).or_else(|| self.puestos.first()) else { return panel };
        let Some(r) = &p.radio else {
            panel.fallo = p.notas.last().cloned().unwrap_or_default();
            return panel;
        };
        let mut e = r.estado(ahora);
        crate::direccion::completar(self.red.as_ref(), r, &mut e);
        panel.lista = true;
        panel.encendida = e.fase != Fase::Apagada;
        panel.fase = e.fase;
        panel.sin_direccion = e.fase == Fase::Conectada && e.direccion == [0; 4] && !e.fallo.is_empty();
        panel.ssid = e.ssid;
        panel.calidad = e.calidad;
        panel.punto = e.punto.is_some();
        panel.fallo = e.fallo;
        panel
    }

    fn detalle(&mut self, l: &mut Lector<'_>, ahora: i64) -> R<String> {
        let id = l.u32()?;
        let p = self.puesto(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa tarjeta ya no está"))?;
        let mut t = p.notas.join("\n");
        if let Some(r) = &p.radio {
            t.push('\n');
            t.push_str(&r.describir(ahora));
        }
        let mut corte = t.len().min(MAX_TEXTO);
        while !t.is_char_boundary(corte) {
            corte -= 1;
        }
        t.truncate(corte);
        Ok(t)
    }

    fn monitor(&mut self, s: &Servidor, l: &mut Lector<'_>) -> R<Canal> {
        let id = Lector(l.0).u32()?;
        let r = self.radio(l)?;
        let (mhz, ancho) = (l.u32()?, l.u32()?);
        let canal = if mhz == 0 {
            None
        } else {
            let primario = u16::try_from(mhz).map_err(|_| mal("ese canal no existe"))?;
            let ancho = ancho_de(if ancho == 0 { 20 } else { ancho }).ok_or_else(|| mal("el ancho tiene que ser 20, 40, 80, 160 o 320 MHz"))?;
            Some(wifi_80211::canales::propio(primario, ancho).ok_or_else(|| mal("ese canal no existe con ese ancho"))?)
        };
        let suyo = r.poner_monitor(canal).map_err(no_puede)?;
        let clave = BASE_MONITOR + u64::from(id);
        let _ = s.puerto.cancelar_espera(clave);
        if let Some(m) = &r.monitor
            && let Err(e) = s.observar(&m.canal, clave, senales::LEGIBLE | senales::PAR_CERRADO)
        {
            r.quitar_monitor();
            return Err(e.into());
        }
        Ok(suyo)
    }
}

impl Puesto {
    fn anotar(&mut self, texto: String) {
        if self.notas.len() >= MAX_NOTAS {
            // La primera dice qué aparato es.
            self.notas.remove(1);
        }
        self.notas.push(texto);
    }
}

impl Atender for Servicio {
    fn peticion(&mut self, s: &mut Servidor, conexion: u64, op: u32, l: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let ahora = monotonico();
        let mut e = Escritor::default();
        // Solo se aplaza por lo que escriba esta petición.
        drop(self.guardadas.borrow().por_contestar());
        match op {
            operacion::TARJETAS => poner_lista(&mut e, &self.tarjetas()),
            operacion::BUSCAR => self.radio(l)?.buscar(Motivo::Pedida, None, ahora).map_err(no_puede)?,
            operacion::REDES => poner_lista(&mut e, &self.radio(l)?.redes()),
            operacion::CONECTAR => self.conectar(l)?,
            operacion::CONECTAR_GUARDADA => {
                let tarjeta = Lector(l.0).u32()?;
                self.radio(l)?;
                let id = l.u32()?;
                let mut g = self.guardadas.borrow_mut();
                let v = g.de_mut(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa red ya no está guardada"))?;
                v.fallo.clear();
                let perfil = v.perfil.clone();
                drop(g);
                self.radio(&mut Lector(&tarjeta.to_le_bytes()))?.pedir_conexion(perfil, id).map_err(no_puede)?;
            }
            operacion::DESCONECTAR => {
                let r = self.radio(l)?;
                r.meta = Meta::Nada;
                r.soltar_conexion(Some(wifi_80211::asociar::motivo::SE_VA), "lo pidió un cliente");
            }
            operacion::GUARDADAS => {
                let g = self.guardadas.borrow();
                let lista: Vec<Guardada> =
                    g.redes.iter().map(|g| Guardada { id: g.id, perfil: sin_secretos(&g.perfil), fallo: g.fallo.clone(), ultima: g.ultima }).collect();
                poner_lista(&mut e, &lista);
            }
            operacion::GUARDAR => {
                let p = Perfil::leer(l)?;
                let ya = self.guardadas.borrow().cual(&p.ssid, p.clase).is_some();
                validar(&p, !ya).map_err(mal)?;
                self.guardadas.borrow_mut().guardar(p);
                self.apurar_solas();
                self.escribir_guardadas()?;
            }
            operacion::OLVIDAR => {
                let id = l.u32()?;
                let g = self.guardadas.borrow_mut().olvidar(id);
                let g = g.ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa red ya no está guardada"))?;
                for r in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
                    r.pmksa.olvidar_red(&g.perfil.ssid);
                    if r.union.as_ref().is_some_and(|u| u.id == id) {
                        r.soltar_conexion(Some(wifi_80211::asociar::motivo::SE_VA), "se olvidó la red");
                        r.apurar();
                    }
                    if matches!(r.meta, Meta::Una { id: x, .. } if x == id) {
                        r.meta = Meta::Sola;
                    }
                }
                self.escribir_guardadas()?;
            }
            operacion::PRIORIDAD => {
                let (id, prioridad, automatica) = (l.u32()?, l.i32()?, l.u32()? != 0);
                let mut g = self.guardadas.borrow_mut();
                let v = g.de_mut(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa red ya no está guardada"))?;
                (v.perfil.prioridad, v.perfil.automatica) = (prioridad, automatica);
                drop(g);
                self.apurar_solas();
                self.escribir_guardadas()?;
            }
            operacion::ESTADO => self.estado(l, ahora)?.escribir(&mut e),
            operacion::AJUSTES => {
                let id = l.u32()?;
                let g = self.guardadas.borrow();
                g.de(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa red ya no está guardada"))?;
                g.ajustes_de(id).escribir(&mut e);
            }
            operacion::FIJAR_AJUSTES => {
                let id = l.u32()?;
                let a = AjustesRed::leer(l)?;
                a.revisar().map_err(mal)?;
                let mut g = self.guardadas.borrow_mut();
                g.de(id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa red ya no está guardada"))?;
                g.fijar_ajustes(id, a);
                drop(g);
                self.escribir_guardadas()?;
            }
            operacion::PANEL => self.panel(ahora).escribir(&mut e),
            operacion::ENCENDER => self.encender(l)?,
            operacion::SUSCRIBIR => self.suscriptores.push(Buzon::nuevo(canal_adjunto(manijas)?)),
            operacion::PUNTO => {
                let r = self.radio(l)?;
                let p = PuntoAcceso::leer(l)?;
                r.poner_punto(p, ahora).map_err(no_puede)?;
                self.proxima_oferta = 0;
            }
            operacion::QUITAR_PUNTO => self.radio(l)?.quitar_punto(),
            operacion::ESTACIONES => poner_lista(&mut e, &self.radio(l)?.estaciones(ahora)),
            operacion::EXPULSAR => {
                let r = self.radio(l)?;
                let mac = leer_mac(l)?;
                let id = r.otras.iter().find(|o| o.e.interfaz == PUNTO && o.e.mac == mac).map(|o| o.e.id);
                let id = id.ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "esa estación no está en el punto de acceso"))?;
                r.echar(id, wifi_80211::asociar::motivo::AUTENTICACION, "la expulsó un cliente");
            }
            operacion::MONITOR => return Ok(self.monitor(s, l)?.into()),
            operacion::PAIS => {
                let pais = l.texto()?.to_ascii_uppercase();
                let vale = pais.is_empty() || <[u8; 2]>::try_from(pais.as_bytes()).is_ok_and(wifi_80211::region::conocido);
                if !vale {
                    return Err(mal(format!("no se conoce el país «{}»: son dos letras, como MX", pais)));
                }
                self.guardadas.borrow_mut().pais = pais;
                for r in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
                    r.poner_region();
                }
                self.escribir_guardadas()?;
            }
            operacion::AHORRO => {
                let nivel = l.u32()?;
                if nivel > 2 {
                    return Err(mal("el ahorro es 0, 1 o 2"));
                }
                self.guardadas.borrow_mut().ahorro = nivel;
                for r in self.puestos.iter_mut().filter_map(|p| p.radio.as_mut()) {
                    r.poner_ahorro(nivel, ahora);
                }
                self.escribir_guardadas()?;
            }
            operacion::DESPERTAR => {
                let nivel = l.u32()?;
                if nivel > 1 {
                    return Err(mal("despertar por la red es 0 o 1"));
                }
                self.guardadas.borrow_mut().despertar = nivel;
                self.escribir_guardadas()?;
            }
            operacion::PREFERENCIAS => {
                let g = self.guardadas.borrow();
                e.u32(g.ahorro);
                e.u32(g.despertar);
            }
            operacion::ALMACEN => {
                if !self.duenas.contains(&conexion) {
                    return Err(Fallo::nuevo(Error::SinDerechos, "el almacén solo lo da quien arrancó el servicio"));
                }
                self.almacen(manijas)?;
            }
            operacion::LECTOR_DEL_EQUIPO => {
                if !self.duenas.contains(&conexion) {
                    return Err(Fallo::nuevo(Error::SinDerechos, "quién lee lo del equipo solo lo dice quien arrancó el servicio"));
                }
                self.del_equipo.poner_lector(canal_adjunto(manijas)?);
            }
            operacion::DETALLE => {
                e.texto(&self.detalle(l, ahora)?);
            }
            _ => return Err(Fallo::nuevo(Error::NoSoportado, format!("`wifi` no tiene la operación {}", op))),
        }
        // Lo que mandó a guardar se contesta cuando está en su sitio.
        if let Some((disco, anotado)) = self.guardadas.borrow().por_contestar() {
            s.aplazar = Some(Box::new(move |contestar| {
                disco.hacer(move |_| contestar(anotado.tomar().map_or(Ok(()), |t| Err(Fallo::nuevo(Error::Hardware, t)))));
            }));
        }
        Ok(e.into())
    }

    fn abierta(&mut self, s: &mut Servidor, conexion: u64, de: Option<u64>) {
        let primera = self.duenas.first().copied();
        if de.is_none() || de == primera {
            self.duenas.push(conexion);
        }
        if de.is_none() {
            let cambios = self.gestor.descubrir();
            self.aplicar(s, cambios);
        }
    }

    fn cerrada(&mut self, _s: &mut Servidor, conexion: u64) {
        self.duenas.retain(|c| *c != conexion);
    }

    fn paquete(&mut self, s: &mut Servidor, p: &Paquete) {
        let ahora = monotonico();
        match self.gestor.clave(p.clave) {
            Clave::Aviso { id, numero } => {
                let Some(r) = self.puesto(id).and_then(|x| x.radio.as_mut()) else { return };
                r.atender(numero, p, ahora);
                if r.chip.ausente() {
                    self.soltar(s, id);
                }
            }
            Clave::Propia => {
                let cambios = self.gestor.atender(p.clave);
                self.aplicar(s, cambios);
            }
            Clave::Ajena => match p.clave {
                CLAVE_ENERGIA => self.atender_energia(s),
                CLAVE_SALIDA => {}
                // Lo que se quiere inyectar lo lee `Radio::revisar`; aquí solo despierta.
                c if c >= BASE_MONITOR => {
                    let quien = self.puesto((c - BASE_MONITOR) as u32).and_then(|x| x.radio.as_ref());
                    if quien.is_none_or(|r| r.monitor.is_none()) {
                        let _ = s.puerto.cancelar_espera(c);
                    }
                }
                c if c >= BASE_BOCA => self.atender_boca(s, c, ahora),
                _ => {}
            },
        }
    }

    fn plazo(&self) -> Instante {
        let mut m = self.gestor.proximo_plazo();
        if self.guardadas.borrow().cargando() {
            m = m.min(monotonico().saturating_add(MIRAR_LECTURA));
        }
        for r in self.puestos.iter().filter_map(|p| p.radio.as_ref()) {
            m = m.min(r.plazo());
            if self.red.is_some() && r.bocas.iter().any(|b| b.quiere.is_some() && b.ofrecida.is_none()) {
                m = m.min(self.proxima_oferta);
            }
        }
        m
    }

    fn vuelta(&mut self, s: &mut Servidor) {
        self.estrenar_guardadas();
        let ahora = monotonico();
        let cambios = self.gestor.vencer();
        self.aplicar(s, cambios);
        let mut avisos = Vec::new();
        let mut ausentes = Vec::new();
        for p in &mut self.puestos {
            let Some(r) = &mut p.radio else { continue };
            r.revisar(ahora);
            avisos.extend(core::mem::take(&mut r.avisos).into_iter().map(|(tipo, valor)| Aviso { tipo, tarjeta: p.id, valor }));
            if r.chip.ausente() {
                ausentes.push(p.id);
            }
        }
        for id in ausentes {
            self.soltar(s, id);
        }
        self.ofrecer(s, ahora);
        if let Some(red) = &self.red {
            for p in &mut self.puestos {
                if let Some(r) = &mut p.radio {
                    crate::direccion::ajustar(red, r, &mut p.puesta);
                }
            }
        }
        for a in avisos {
            self.avisar(a);
        }
        vaciar_buzones(&s.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut());
    }
}
