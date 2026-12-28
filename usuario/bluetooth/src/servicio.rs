//! El bucle del servicio: un solo hilo que mueve paquetes entre el chip y la
//! pila, atiende a los clientes y da sus sucesos a los perfiles.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Apertura, Cliente as Administrador, Testigo};
use biblioteca as nv;
use bluetooth::gattcache::{self, Cache};
use bluetooth::perfil::{Accion, Contexto, Guardado, Perfil, Puentes, SucesoPuente};
use bluetooth::perfiles;
use bluetooth::protocolo::{self, APARATOS_POR_RESPUESTA, Aparato, Aviso, Escritor, Estado, operacion};
use bluetooth_pila::att::{Pedido, Resultado};
use bluetooth_pila::datos::{Direccion, Lector};
use bluetooth_pila::gatt::ServicioRemoto;
use bluetooth_pila::l2cap::Nivel;
use bluetooth_pila::seguridad::{Capacidad, Pregunta, Respuesta};
use bluetooth_pila::{Pila, Suceso};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::bluetooth::{ErrorEnvio, FormatoVoz, Novedades};
use controlador::gestor::Clave;
use nv::canal::{Buzon, ManijaRecibida, Peticion};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error, Puerto, eprintln};

use crate::adaptador::{Adaptador, Paso};
use crate::almacen::{Almacen, Cargado, Hecho};

const CLAVE_ENERGIA: u64 = 5 << 16;
const CLAVE_SALIDA: u64 = 9 << 16;
/// El hilo del disco terminó algo.
const CLAVE_DISCO: u64 = 7 << 16;
/// Peticiones que esperan a que lleguen los vínculos.
const MAX_RETENIDAS: usize = 32;
/// Lo que se espera al disco antes de dormir.
const PLAZO_DISCO_MS: u64 = 1_000;
/// Dos claves por aparato publicado: la del proveedor y la del cliente.
const BASE_PUENTES: u64 = 1 << 56;
/// Las esperas que ponen los perfiles; cada uno tiene su tramo.
const BASE_PERFILES: u64 = 1 << 48;
const TRAMO_PERFIL: u64 = 1 << 32;
const UUID_L2CAP: bluetooth_pila::datos::Uuid = bluetooth_pila::sdp::UUID_L2CAP;

const NOMBRE: &str = "Nuvarok";
/// Clase de aparato: computadora de escritorio.
const CLASE: u32 = 0x00_0104;
/// Apariencia: computadora genérica.
const APARIENCIA: u16 = 0x0080;
/// Averías seguidas en este plazo antes de dejar el chip.
const MAX_AVERIAS: u32 = 3;
const VENTANA_AVERIAS: i64 = 120_000_000_000;
/// Aparatos encontrados que se recuerdan.
const MAX_VISTOS: usize = 256;

fn azar(destino: &mut [u8]) {
    for trozo in destino.chunks_mut(256) {
        // Sin azar no se generan claves: cualquiera las adivinaría.
        if let Err(e) = nv::llamada::azar_obtener(trozo) {
            panic!("bluetooth: no hay números al azar: {} ({:?})", e.nombre(), e);
        }
    }
}

struct Conexion {
    clave: u64,
    canal: Canal,
}

struct Suscriptor {
    buzon: Buzon,
    capacidad: Capacidad,
    /// Contesta preguntas; si no, solo mira.
    contesta: bool,
}

struct Publicado {
    ficha: u32,
    perfil: &'static str,
    /// El número en el administrador.
    id: u32,
    proveedor: Canal,
    cliente: Option<(Buzon, Testigo)>,
    /// Sus mensajes no llevan número de petición.
    crudo: bool,
}

/// Lo que se averigua de cada conexión, una sola vez.
#[derive(Default)]
struct Averiguado {
    sdp: bool,
    /// Ya se descubrió GATT; `true` si fue con el enlace cifrado.
    gatt: Option<bool>,
    /// El pedido de descubrimiento en curso.
    pedido: Option<u32>,
    /// La lectura del «Database Hash» en curso.
    huella: Option<u32>,
    cambiado: u16,
}

struct Visto {
    nombre: String,
    clase: u32,
    apariencia: u16,
    rssi: i8,
}

struct Servicio {
    puerto: Puerto,
    energia: Option<Oyente>,
    adaptador: Adaptador,
    pila: Pila,
    perfiles: Vec<Box<dyn Perfil>>,
    /// Lo que los perfiles quieren contar.
    textos: Vec<String>,
    conexiones: Vec<Conexion>,
    siguiente: u64,
    suscriptores: Vec<Suscriptor>,
    vistos: BTreeMap<Direccion, Visto>,
    almacen: Option<Almacen>,
    /// Lo guardado aún no llegó: no se escribe ni se toca un vínculo.
    cargando: bool,
    /// Quién dio el almacén y espera saber si sirve.
    esperan_almacen: Vec<(u64, u32)>,
    retenidas: Vec<(u64, Peticion)>,
    /// La petición en curso se contesta después.
    aplazar: bool,
    /// El último guardado no se pudo.
    almacen_falla: bool,
    /// Hay vínculos sin guardar.
    cambiado: bool,
    averias: u32,
    primera_averia: i64,
    puentes: Puentes,
    guardado: Guardado,
    publicador: Option<Administrador>,
    publicados: Vec<Publicado>,
    gatt: Cache,
    averiguado: BTreeMap<Direccion, Averiguado>,
}

/// El `Contexto` de los perfiles, con préstamos separados de cada campo.
macro_rules! contexto {
    ($s:expr, $ahora:expr) => {
        Contexto {
            pila: &mut $s.pila,
            ahora: $ahora,
            avisos: &mut $s.textos,
            puentes: &mut $s.puentes,
            guardado: &mut $s.guardado,
        }
    };
}

pub fn servir(primero: Canal, administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("bluetooth: PuertoCrear: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let energia = oyente_de_energia(&puerto);
    let administrador = administrador.map(Administrador::nuevo);
    let publicador = match administrador.as_ref().map(Administrador::conectar) {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => {
            eprintln!("bluetooth: sin conexión propia con el administrador; no se publica nada: {} ({:?})", e.nombre(), e);
            None
        }
        None => None,
    };
    let adaptador = Adaptador::nuevo(&puerto, administrador.map(Administrador::en_canal), catalogo);
    let mut s = Servicio {
        puerto,
        energia,
        adaptador,
        pila: Pila::nueva(azar, NOMBRE, CLASE, APARIENCIA),
        perfiles: perfiles::todos(),
        textos: Vec::new(),
        conexiones: Vec::new(),
        siguiente: 1,
        suscriptores: Vec::new(),
        vistos: BTreeMap::new(),
        almacen: None,
        cargando: false,
        esperan_almacen: Vec::new(),
        retenidas: Vec::new(),
        aplazar: false,
        almacen_falla: false,
        cambiado: false,
        averias: 0,
        primera_averia: 0,
        puentes: Puentes::default(),
        guardado: Guardado::default(),
        publicador,
        publicados: Vec::new(),
        gatt: Cache::default(),
        averiguado: BTreeMap::new(),
    };
    if let Err(e) = s.agregar_conexion(primero) {
        eprintln!("bluetooth: no se puede atender al primer cliente: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    let mut ctx = contexto!(s, monotonico());
    for p in &mut s.perfiles {
        p.instalar(&mut ctx);
    }
    s.despachar();
    let paso = s.adaptador.empezar();
    s.paso(paso);
    s.atender()
}

fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
    let o = match energia::oyente("bluetooth") {
        Ok(o) => o,
        Err(e) => {
            eprintln!("bluetooth: sin eventos de energía: {} ({:?})", e.nombre(), e);
            return None;
        }
    };
    match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
        Ok(()) => Some(o),
        Err(e) => {
            eprintln!("bluetooth: no se pueden observar los eventos de energía: {} ({:?})", e.nombre(), e);
            None
        }
    }
}

fn canal_recibido(manijas: Vec<ManijaRecibida>) -> Result<Canal, String> {
    let m = manijas.into_iter().next().ok_or_else(|| String::from("falta el canal"))?;
    if m.tipo != Some(TipoObjeto::Canal) {
        return Err(String::from("lo adjunto no es un canal"));
    }
    Ok(Canal::desde_manija(m.manija))
}

fn falta() -> String {
    String::from("petición incompleta")
}

fn direccion(l: &mut Lector) -> Result<Direccion, String> {
    protocolo::direccion(l).ok_or_else(falta)
}

fn si(l: &mut Lector) -> Result<bool, String> {
    l.u8().map(|v| v != 0).ok_or_else(falta)
}

impl Servicio {
    fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = self.siguiente;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente = self.siguiente.saturating_add(1);
        self.conexiones.push(Conexion { clave, canal });
        Ok(())
    }

    fn atender(&mut self) -> i64 {
        loop {
            self.sucesos();
            self.despachar();
            self.mandar();
            self.persistir();
            for (n, p) in (0u64..).zip(&mut self.perfiles) {
                p.observar(&self.puerto, BASE_PERFILES + n * TRAMO_PERFIL);
            }
            let clientes = self.publicados.iter_mut().filter_map(|p| p.cliente.as_mut().map(|c| &mut c.0));
            let buzones = self.suscriptores.iter_mut().map(|s| &mut s.buzon).chain(clientes);
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, buzones);
            let plazo = [
                self.pila.plazo(),
                self.adaptador.control.as_ref().and_then(|c| c.plazo()),
                self.adaptador.plazo(),
                self.perfiles.iter().filter_map(|p| p.plazo()).min(),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(i64::MAX);
            let paquetes = match self.puerto.esperar_varios(64, plazo) {
                Ok(p) => p,
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("bluetooth: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                self.paquete(&p);
            }
            self.tiempo();
        }
    }

    fn paquete(&mut self, p: &Paquete) {
        match self.adaptador.clave(p.clave) {
            Clave::Aviso { id, numero } => {
                if self.adaptador.elegido() != Some(id) {
                    return;
                }
                let Some(c) = &mut self.adaptador.control else { return };
                let novedades = c.atender(numero, p);
                self.novedades(novedades);
            }
            Clave::Propia => {
                let paso = self.adaptador.atender(p.clave);
                self.paso(paso);
            }
            Clave::Ajena => match p.clave {
                CLAVE_ENERGIA => self.atender_energia(),
                CLAVE_SALIDA => {}
                CLAVE_DISCO => self.atender_disco(),
                clave if clave >= BASE_PUENTES => self.atender_puente(clave - BASE_PUENTES),
                clave if clave >= BASE_PERFILES => self.atender_perfil(clave - BASE_PERFILES),
                clave => self.atender_conexion(clave),
            },
        }
    }

    fn atender_perfil(&mut self, clave: u64) {
        let (cual, ficha) = (clave / TRAMO_PERFIL, clave % TRAMO_PERFIL);
        let mut ctx = contexto!(self, monotonico());
        if let Some(p) = usize::try_from(cual).ok().and_then(|n| self.perfiles.get_mut(n)) {
            p.listo(&mut ctx, ficha);
        }
    }

    /// Lo que cambió con el chip.
    fn paso(&mut self, paso: Paso) {
        if paso.perdido {
            self.pila.olvidar_enlaces(monotonico());
        }
        if paso.listo {
            self.empezar_pila();
        }
        if paso.perdido || paso.listo {
            self.decir_estado();
        }
    }

    fn empezar_pila(&mut self) {
        let Some(c) = &self.adaptador.control else { return };
        self.pila.empezar(c.ajustes_tras_reinicio(), monotonico());
    }

    fn novedades(&mut self, n: Novedades) {
        let ahora = monotonico();
        for p in n.paquetes {
            self.pila.recibir(&p, ahora);
            // Cada paquete puede liberar créditos o pedir respuesta.
            self.sucesos();
        }
        if let Some(t) = n.averia {
            self.averia(&t);
        }
    }

    /// Lleva la salida de la pila al chip.
    fn mandar(&mut self) {
        let ahora = monotonico();
        let mut averia = None;
        while let Some(p) = self.pila.salida(ahora) {
            let Some(c) = &mut self.adaptador.control else { continue };
            match c.enviar(p.tipo, &p.datos) {
                Ok(()) => {}
                Err(ErrorEnvio::Lleno | ErrorEnvio::Suspendido) => {
                    self.pila.devolver(p);
                    break;
                }
                Err(e @ ErrorEnvio::Ausente) => {
                    averia = Some(String::from(e.texto()));
                    break;
                }
                Err(e) => eprintln!("bluetooth: no se mandó un {}: {}", p.tipo.nombre(), e.texto()),
            }
        }
        if let Some(t) = averia {
            self.averia(&t);
        }
    }

    /// El chip falló: se muestra, se recupera y se vuelve a configurar.
    fn averia(&mut self, texto: &str) {
        eprintln!("bluetooth: {texto}");
        self.contar(&Aviso::Texto(format!("Bluetooth: {texto}")));
        let ahora = monotonico();
        if ahora.saturating_sub(self.primera_averia) > VENTANA_AVERIAS {
            self.primera_averia = ahora;
            self.averias = 0;
        }
        self.averias = self.averias.saturating_add(1);
        let Some(c) = &mut self.adaptador.control else { return };
        if c.ausente() {
            self.pila.olvidar_enlaces(ahora);
            self.adaptador.soltar(texto);
            return;
        }
        if self.averias > MAX_AVERIAS {
            let t = format!("el chip falló {} veces seguidas; último motivo: {texto}", self.averias);
            eprintln!("bluetooth: {t}; apáguelo y enciéndalo para volver a intentar");
            self.pila.olvidar_enlaces(ahora);
            self.adaptador.abandonar(&t);
            return;
        }
        match c.recuperar() {
            Ok(notas) => {
                for n in notas {
                    eprintln!("bluetooth: {n}");
                }
                self.empezar_pila();
            }
            Err(f) => {
                eprintln!("bluetooth: no se pudo recuperar:\n{f}\nse vuelve a tomar el aparato");
                self.pila.olvidar_enlaces(ahora);
                self.adaptador.soltar(texto);
            }
        }
    }

    fn tiempo(&mut self) {
        let ahora = monotonico();
        if let Some(c) = &mut self.adaptador.control
            && c.plazo().is_some_and(|t| ahora >= t)
        {
            let n = c.vencer(ahora);
            self.novedades(n);
        }
        self.pila.tic(ahora);
        let mut ctx = contexto!(self, ahora);
        for p in &mut self.perfiles {
            if p.plazo().is_some_and(|t| ahora >= t) {
                p.tic(&mut ctx);
            }
        }
        let paso = self.adaptador.vencer();
        self.paso(paso);
    }

    /// Lo manda a escribir; cómo fue llega por `atender_disco`.
    fn persistir(&mut self) {
        let Some(a) = self.almacen.as_ref().filter(|_| !self.cargando) else { return };
        // Los datos de los perfiles: si no se pueden guardar, se dice y se
        // vuelve a intentar con el próximo cambio.
        for nombre in core::mem::take(&mut self.guardado.sucios) {
            if let Some(datos) = self.guardado.datos.get(&nombre) {
                a.guardar_de(nombre.clone(), datos.clone());
            }
        }
        if core::mem::take(&mut self.cambiado) {
            a.guardar(self.pila.guardar_vinculos());
        }
    }

    fn atender_disco(&mut self) {
        let Some(a) = &self.almacen else { return };
        for hecho in a.tomar() {
            match hecho {
                Hecho::Cargado(r) => self.cargado(r),
                Hecho::Vinculos(r) => {
                    self.almacen_falla = r.is_err();
                    if let Err(t) = r {
                        eprintln!("bluetooth: no se guardaron los vínculos: {t}");
                        self.contar(&Aviso::Texto(format!("Bluetooth: no se guardaron los vínculos: {t}")));
                    }
                }
                Hecho::Perfil(nombre, r) => {
                    if let Err(t) = r {
                        eprintln!("bluetooth: no se guardó lo de «{nombre}»: {t}");
                    }
                }
            }
        }
    }

    /// Aplica lo leído, contesta a quien dio el almacén y sigue con lo retenido.
    fn cargado(&mut self, leido: Result<Cargado, String>) {
        self.cargando = false;
        let hecho = leido.and_then(|c| self.aplicar(c));
        if let Err(t) = &hecho {
            eprintln!("bluetooth: {t}");
            self.almacen = None;
        }
        for (clave, id) in core::mem::take(&mut self.esperan_almacen) {
            self.responder(clave, id, hecho.clone().map(|()| Vec::new()));
        }
        for (clave, peticion) in core::mem::take(&mut self.retenidas) {
            self.contestar(clave, peticion);
        }
    }

    fn aplicar(&mut self, c: Cargado) -> Result<(), String> {
        let ahora = monotonico();
        for (n, leido) in c.perfiles {
            match leido {
                Ok(Some(d)) => {
                    self.guardado.datos.entry(String::from(n)).or_insert(d);
                }
                Ok(None) => {}
                Err(t) => eprintln!("bluetooth: no se leyó lo de «{n}»: {t}"),
            }
        }
        if let Some(c) = self.guardado.leer("gatt").and_then(Cache::de_bytes) {
            self.gatt = c;
        }
        if let Some(g) = c.vinculos
            && !self.pila.cargar_vinculos(&g, ahora)
        {
            // No se pisa lo que no se entiende.
            return Err(String::from("los vínculos guardados no se entienden; no se tocan"));
        }
        self.almacen_falla = false;
        self.cambiado = !self.pila.vinculos().0.is_empty();
        let mut ctx = contexto!(self, ahora);
        for p in &mut self.perfiles {
            p.cargado(&mut ctx);
        }
        Ok(())
    }

    // ----- Avisos -----

    fn contar(&mut self, aviso: &Aviso) {
        let mut e = Escritor::default();
        aviso.escribir(&mut e);
        // Un aviso que no cabe en el buzón se pierde; uno cerrado se quita.
        let antes = self.suscriptores.len();
        self.suscriptores.retain_mut(|s| !matches!(s.buzon.enviar(&e.0), Err(Error::ParCerrado)));
        if self.suscriptores.len() != antes {
            self.fijar_capacidad();
        }
    }

    /// Pregunta el último que se suscribió; sin ninguno no hay cómo.
    fn fijar_capacidad(&mut self) {
        let c = self.suscriptores.iter().rfind(|s| s.contesta).map_or(Capacidad::Nada, |s| s.capacidad);
        self.pila.fijar_capacidad(c);
    }

    fn estado(&self) -> Estado {
        let listo = self.adaptador.control.is_some() && self.pila.listo();
        let d = self.pila.info().direccion;
        Estado {
            listo,
            encendido: self.adaptador.encendido(),
            visible: self.pila.visible(),
            buscando: self.pila.buscando(),
            nombre: String::from(self.pila.nombre()),
            direccion: if listo {
                format!("{}", Direccion::nueva(d, bluetooth_pila::datos::TipoDireccion::Bredr))
            } else {
                String::new()
            },
            chip: self.adaptador.control.as_ref().map_or_else(String::new, |c| c.chip()),
            problema: self.adaptador.problema.clone(),
        }
    }

    fn decir_estado(&mut self) {
        let e = self.estado();
        self.contar(&Aviso::Estado(e));
    }

    fn aparato(&self, d: Direccion) -> Aparato {
        let v = self.pila.vinculos().buscar(d);
        let visto = self.vistos.get(&d);
        let nombre = visto.map(|x| x.nombre.clone()).filter(|n| !n.is_empty());
        Aparato {
            direccion: d,
            nombre: nombre.or_else(|| v.map(|v| v.nombre.clone())).unwrap_or_default(),
            clase: visto.map_or(0, |x| x.clase),
            apariencia: visto.map_or(0, |x| x.apariencia),
            rssi: visto.map_or(127, |x| x.rssi),
            emparejado: v.is_some_and(|v| v.emparejado()),
            confiado: v.is_some_and(|v| v.confiado),
            conectado: self.pila.enlace_de(d).is_some(),
            bateria: self.perfiles.iter().find_map(|p| p.bateria(d)).unwrap_or(protocolo::SIN_BATERIA),
        }
    }

    fn decir_aparato(&mut self, d: Direccion) {
        let a = self.aparato(d);
        self.contar(&Aviso::Aparato(a));
    }

    /// Los emparejados primero y luego lo encontrado.
    fn aparatos(&self) -> Vec<Aparato> {
        let vinculos = self.pila.vinculos();
        let mut lista: Vec<Aparato> = vinculos.0.iter().map(|v| self.aparato(v.direccion)).collect();
        let otros = self.vistos.keys().filter(|&&d| vinculos.buscar(d).is_none());
        lista.extend(otros.map(|&d| self.aparato(d)));
        lista
    }

    // ----- Sucesos de la pila -----

    fn sucesos(&mut self) {
        while let Some(s) = self.pila.suceso() {
            self.suceso(s);
        }
        for t in core::mem::take(&mut self.textos) {
            self.contar(&Aviso::Texto(t));
        }
    }

    fn a_perfiles(&mut self, s: &Suceso) -> bool {
        let de = match s {
            Suceso::GattAviso { de, .. } => Some(*de),
            _ => None,
        };
        let antes = de.map(|d| self.aparato(d).bateria);
        let mut ctx = contexto!(self, monotonico());
        let tomado = self.perfiles.iter_mut().any(|p| p.suceso(&mut ctx, s));
        // Quien mira tiene que enterarse de la batería.
        if let (Some(d), Some(b)) = (de, antes)
            && self.aparato(d).bateria != b
        {
            self.decir_aparato(d);
        }
        tomado
    }

    fn suceso(&mut self, s: Suceso) {
        if self.propio(&s) || self.a_perfiles(&s) {
            return;
        }
        match s {
            Suceso::Listo => self.decir_estado(),
            Suceso::Averia(t) => self.averia(&t),
            Suceso::Hallado(h) => {
                if self.vistos.len() >= MAX_VISTOS && !self.vistos.contains_key(&h.direccion) {
                    return;
                }
                let v = self.vistos.entry(h.direccion).or_insert(Visto {
                    nombre: String::new(),
                    clase: 0,
                    apariencia: 0,
                    rssi: 127,
                });
                if let Some(n) = h.nombre {
                    v.nombre = n;
                }
                v.clase = h.clase.unwrap_or(v.clase);
                v.apariencia = h.apariencia.unwrap_or(v.apariencia);
                v.rssi = h.rssi.unwrap_or(v.rssi);
                self.decir_aparato(h.direccion);
            }
            Suceso::Nombre(d, n) => {
                if let Some(v) = self.vistos.get_mut(&d) {
                    v.nombre = n;
                }
                self.decir_aparato(d);
            }
            Suceso::Conectado(d) => {
                self.averiguado.insert(d, Averiguado::default());
                let mut ctx = contexto!(self, monotonico());
                for p in &mut self.perfiles {
                    p.conectado(&mut ctx, d);
                }
                let emparejado = self.emparejado(d);
                if d.es_le() {
                    // Con vínculo se espera al cifrado.
                    if !emparejado {
                        self.descubrir_gatt(d, false);
                    }
                } else if emparejado {
                    self.consultar_sdp(d);
                }
                self.decir_aparato(d);
            }
            Suceso::Desconectado(d, _) => {
                self.averiguado.remove(&d);
                let mut ctx = contexto!(self, monotonico());
                for p in &mut self.perfiles {
                    p.desconectado(&mut ctx, d);
                }
                self.decir_aparato(d);
            }
            Suceso::Seguridad(d, nivel) => {
                if nivel >= Nivel::Cifrado && d.es_le() {
                    self.descubrir_gatt(d, true);
                }
            }
            Suceso::Servicios(d, Ok(registros)) => {
                let mut ctx = contexto!(self, monotonico());
                for p in &mut self.perfiles {
                    p.servicios(&mut ctx, d, &registros);
                }
                self.decir_aparato(d);
            }
            Suceso::Servicios(d, Err(t)) => {
                if let Some(a) = self.averiguado.get_mut(&d) {
                    a.sdp = false;
                }
                eprintln!("bluetooth: {d}: no dio sus servicios: {t}");
            }
            Suceso::FalloConexion(d, t) => self.contar(&Aviso::Texto(format!("{d}: no se conectó: {t}"))),
            Suceso::Preguntar(d, p) => {
                let solo_muestra = matches!(p, Pregunta::Mostrar(_));
                self.contar(&Aviso::Pregunta(d, p));
                // No hay a quién preguntar. Lo que solo se muestra se deja.
                if !self.suscriptores.iter().any(|s| s.contesta) && !solo_muestra {
                    self.pila.responder(d, &Respuesta::No, monotonico());
                }
            }
            Suceso::Emparejado(d, r) => {
                if r.is_ok() && self.pila.enlace_de(d).is_some() {
                    if d.es_le() {
                        self.descubrir_gatt(d, true);
                    } else {
                        self.consultar_sdp(d);
                    }
                }
                self.contar(&Aviso::Emparejado(d, r.err().unwrap_or_default()));
                self.decir_aparato(d);
            }
            Suceso::Vinculos => self.cambiado = true,
            Suceso::Voz { resultado, transparente, .. } => {
                let formato = if transparente { FormatoVoz::Transparente } else { FormatoVoz::Cvsd16 };
                if let (Ok(_), Some(c)) = (&resultado, &mut self.adaptador.control)
                    && let Err(f) = c.voz(1, formato)
                {
                    eprintln!("bluetooth: el transporte no lleva la voz: {f}");
                }
            }
            Suceso::VozCerrada { .. } => {
                if let Some(c) = &mut self.adaptador.control
                    && let Err(f) = c.voz(0, FormatoVoz::Cvsd16)
                {
                    eprintln!("bluetooth: no se cerró la voz del transporte: {f}");
                }
            }
            // Ningún perfil la quiso.
            Suceso::PideVoz(d) => self.pila.voz_rechazar(d),
            _ => {}
        }
    }

    // ----- Descubrimiento -----

    fn emparejado(&self, d: Direccion) -> bool {
        self.pila.vinculos().buscar(d).is_some_and(|v| v.emparejado())
    }

    fn consultar_sdp(&mut self, d: Direccion) {
        let ahora = monotonico();
        let Some(a) = self.averiguado.get_mut(&d) else { return };
        if !core::mem::replace(&mut a.sdp, true)
            && let Err(t) = self.pila.consultar(d, UUID_L2CAP, ahora)
        {
            a.sdp = false;
            eprintln!("bluetooth: {d}: no se pudo preguntar por sus servicios: {t}");
        }
    }

    /// Pide los servicios GATT, o los toma de la caché del aparato emparejado.
    fn descubrir_gatt(&mut self, d: Direccion, cifrado: bool) {
        let ahora = monotonico();
        let emparejado = self.emparejado(d);
        let Some(a) = self.averiguado.get_mut(&d) else { return };
        if a.gatt == Some(true) || (a.gatt == Some(false) && !cifrado) || a.pedido.is_some() {
            return;
        }
        a.gatt = Some(cifrado);
        let tipo = d.tipo.le();
        if emparejado && let Some(e) = self.gatt.buscar(d.bytes, tipo) {
            let servicios = e.servicios.clone();
            let huella = !e.huella.is_empty();
            self.entregar_gatt(d, &servicios);
            // Si la base cambió sin avisar, la huella lo dice.
            if huella
                && let Some(h) = manija_de(&servicios, gattcache::HUELLA_DE_BASE)
                && let Some(a) = self.averiguado.get_mut(&d)
            {
                a.huella = self.pila.gatt_pedir(d, Pedido::Leer(h), ahora).ok();
            }
            return;
        }
        match self.pila.gatt_pedir(d, Pedido::Descubrir, ahora) {
            Ok(id) => a.pedido = Some(id),
            Err(t) => eprintln!("bluetooth: {d}: no se pudo descubrir sus servicios: {t}"),
        }
    }

    fn entregar_gatt(&mut self, d: Direccion, servicios: &[ServicioRemoto]) {
        let ahora = monotonico();
        // Se pide que avise si su base cambia.
        if let Some(c) = servicios
            .iter()
            .filter(|s| s.uuid == gattcache::SERVICIO_GATT)
            .flat_map(|s| &s.caracteristicas)
            .find(|c| c.uuid == gattcache::SERVICIO_CAMBIADO)
            && let Some(cccd) = c.cccd
            && let Some(a) = self.averiguado.get_mut(&d)
        {
            a.cambiado = c.valor;
            let _ = self.pila.gatt_pedir(d, Pedido::Escribir(cccd, alloc::vec![2, 0]), ahora);
        }
        let mut ctx = contexto!(self, ahora);
        for p in &mut self.perfiles {
            p.atributos(&mut ctx, d, servicios);
        }
    }

    fn guardar_cache(&mut self) {
        self.guardado.poner("gatt", self.gatt.a_bytes());
    }

    /// Los sucesos que son del servicio y no de los perfiles.
    fn propio(&mut self, s: &Suceso) -> bool {
        match s {
            Suceso::Gatt { de, id, resultado } => {
                let de = *de;
                let Some(a) = self.averiguado.get_mut(&de) else { return false };
                if a.pedido == Some(*id) {
                    a.pedido = None;
                    match resultado {
                        Resultado::Servicios(servicios) => {
                            let tipo = de.tipo.le();
                            if self.emparejado(de) {
                                self.gatt.poner(gattcache::Entrada {
                                    bytes: de.bytes,
                                    tipo,
                                    huella: Vec::new(),
                                    servicios: servicios.clone(),
                                });
                                self.guardar_cache();
                                if let Some(h) = manija_de(servicios, gattcache::HUELLA_DE_BASE) {
                                    let ahora = monotonico();
                                    if let Some(a) = self.averiguado.get_mut(&de) {
                                        a.huella = self.pila.gatt_pedir(de, Pedido::Leer(h), ahora).ok();
                                    }
                                }
                            }
                            self.entregar_gatt(de, servicios);
                        }
                        Resultado::Fallo(t) => {
                            eprintln!("bluetooth: {de}: no dio sus servicios GATT: {t}");
                            if let Some(a) = self.averiguado.get_mut(&de) {
                                a.gatt = None;
                            }
                        }
                        _ => {}
                    }
                    return true;
                }
                if a.huella == Some(*id) {
                    a.huella = None;
                    if let Resultado::Valor(v) = resultado {
                        let tipo = de.tipo.le();
                        match self.gatt.buscar(de.bytes, tipo) {
                            Some(e) if e.huella.is_empty() => {
                                let mut e = e.clone();
                                e.huella = v.clone();
                                self.gatt.poner(e);
                                self.guardar_cache();
                            }
                            Some(e) if &e.huella != v => self.redescubrir(de),
                            _ => {}
                        }
                    }
                    return true;
                }
                false
            }
            Suceso::GattAviso { de, handle, .. }
                if self.averiguado.get(de).is_some_and(|a| a.cambiado == *handle && *handle != 0) =>
            {
                self.redescubrir(*de);
                true
            }
            _ => false,
        }
    }

    fn redescubrir(&mut self, d: Direccion) {
        self.gatt.quitar(d.bytes, d.tipo.le());
        self.guardar_cache();
        if let Some(a) = self.averiguado.get_mut(&d) {
            a.gatt = None;
        }
        self.descubrir_gatt(d, true);
    }

    // ----- Aparatos publicados -----

    /// Lleva a cabo lo que los perfiles pidieron sobre sus aparatos.
    fn despachar(&mut self) {
        while !self.puentes.acciones.is_empty() {
            for a in core::mem::take(&mut self.puentes.acciones) {
                match a {
                    Accion::Publicar { perfil, ficha, aparato, crudo } => self.publicar(perfil, ficha, aparato, crudo),
                    Accion::Retirar(ficha) => self.retirar(ficha),
                    Accion::Enviar(ficha, datos) => {
                        if let Some((buzon, _)) =
                            self.publicados.iter_mut().find(|p| p.ficha == ficha).and_then(|p| p.cliente.as_mut())
                        {
                            // Un aviso que no cabe se pierde; el cierre llega por su clave.
                            let _ = buzon.enviar(&datos);
                        }
                    }
                    Accion::Responder(ficha, id, datos) => {
                        if let Some((buzon, _)) =
                            self.publicados.iter().find(|p| p.ficha == ficha).and_then(|p| p.cliente.as_ref())
                            && let Err(e) = buzon.canal.responder(id, &datos)
                            && e != Error::ParCerrado
                        {
                            eprintln!("bluetooth: no se pudo responder a un módulo: {} ({:?})", e.nombre(), e);
                        }
                    }
                }
            }
        }
    }

    fn publicar(&mut self, perfil: &'static str, ficha: u32, aparato: administrador::AparatoPublicado, crudo: bool) {
        let hecho = (|| -> Result<Publicado, String> {
            let admin = self.publicador.as_ref().ok_or_else(|| String::from("sin administrador de aparatos"))?;
            let (nuestro, suyo) = Canal::crear().map_err(|e| format!("CanalCrear: {}", e.nombre()))?;
            let id = admin.publicar(&aparato, suyo).map_err(|e| format!("PUBLICAR {}: {}", aparato.ruta, e.nombre()))?;
            self.puerto
                .observar(&nuestro, BASE_PUENTES + u64::from(ficha) * 2, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
                .map_err(|e| format!("observar el proveedor: {}", e.nombre()))?;
            Ok(Publicado { ficha, perfil, id, proveedor: nuestro, cliente: None, crudo })
        })();
        match hecho {
            Ok(p) => self.publicados.push(p),
            Err(t) => {
                eprintln!("bluetooth: no se publicó «{}»: {t}", aparato.nombre);
                self.a_perfil(perfil, ficha, SucesoPuente::Fallo(t));
            }
        }
    }

    fn retirar(&mut self, ficha: u32) {
        let Some(i) = self.publicados.iter().position(|p| p.ficha == ficha) else { return };
        let p = self.publicados.remove(i);
        let _ = self.puerto.cancelar_espera(BASE_PUENTES + u64::from(ficha) * 2);
        let _ = self.puerto.cancelar_espera(BASE_PUENTES + u64::from(ficha) * 2 + 1);
        if let Some(a) = &self.publicador
            && let Err(e) = a.retirar(p.id)
            && e != Error::NoEncontrado
        {
            eprintln!("bluetooth: no se retiró un aparato publicado: {} ({:?})", e.nombre(), e);
        }
    }

    fn a_perfil(&mut self, nombre: &str, ficha: u32, s: SucesoPuente) {
        let mut ctx = contexto!(self, monotonico());
        if let Some(p) = self.perfiles.iter_mut().find(|p| p.nombre() == nombre) {
            p.puente(&mut ctx, ficha, s);
        }
    }

    fn atender_puente(&mut self, resto: u64) {
        let (ficha, es_cliente) = ((resto / 2) as u32, resto % 2 == 1);
        let Some(i) = self.publicados.iter().position(|p| p.ficha == ficha) else { return };
        let (perfil, crudo) = (self.publicados[i].perfil, self.publicados[i].crudo);
        if !es_cliente {
            match Apertura::leer(&self.publicados[i].proveedor) {
                Ok(a) => {
                    let clave = BASE_PUENTES + u64::from(ficha) * 2 + 1;
                    let _ = self.puerto.cancelar_espera(clave);
                    if let Err(e) = self.puerto.observar(&a.canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
                        eprintln!("bluetooth: no se puede atender a un módulo: {} ({:?})", e.nombre(), e);
                        return;
                    }
                    self.publicados[i].cliente = Some((Buzon::nuevo(a.canal), a.testigo));
                    self.a_perfil(perfil, ficha, SucesoPuente::Abierto);
                }
                Err(Error::DebeEsperar) => {}
                Err(e) => {
                    // El administrador cerró: el aparato ya no existe.
                    eprintln!("bluetooth: se perdió un aparato publicado: {} ({:?})", e.nombre(), e);
                    self.retirar(ficha);
                }
            }
        } else {
            // Un tope por vuelta, para que un módulo no acapare el bucle.
            for _ in 0..64 {
                let Some((buzon, _)) =
                    self.publicados.iter().find(|p| p.ficha == ficha).and_then(|p| p.cliente.as_ref())
                else {
                    break;
                };
                let leido = if crudo {
                    buzon.canal.leer().map(|m| (0, m.datos))
                } else {
                    buzon.canal.leer_peticion().map(|p| (p.id, p.datos))
                };
                match leido {
                    Ok((id, datos)) => self.a_perfil(perfil, ficha, SucesoPuente::Mensaje { id, datos }),
                    Err(Error::DebeEsperar) => break,
                    Err(Error::FormatoInvalido) => continue,
                    Err(_) => {
                        let _ = self.puerto.cancelar_espera(BASE_PUENTES + u64::from(ficha) * 2 + 1);
                        if let Some(p) = self.publicados.iter_mut().find(|p| p.ficha == ficha) {
                            p.cliente = None;
                        }
                        self.a_perfil(perfil, ficha, SucesoPuente::Cerrado);
                        break;
                    }
                }
                self.despachar();
            }
        }
        self.despachar();
    }

    // ----- Clientes -----

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(pos) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[pos].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("bluetooth: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    }
                    self.conexiones.remove(pos);
                    let _ = self.puerto.cancelar_espera(clave);
                    return;
                }
            };
            self.contestar(clave, peticion);
        }
    }

    fn contestar(&mut self, clave: u64, peticion: Peticion) {
        // Antes de saber lo guardado, tocar un vínculo decidiría sobre nada.
        let de_vinculos = [operacion::EMPAREJAR, operacion::CONFIAR, operacion::OLVIDAR];
        if self.cargando && Lector::nuevo(&peticion.datos).u32().is_some_and(|op| de_vinculos.contains(&op)) {
            if self.retenidas.len() < MAX_RETENIDAS {
                self.retenidas.push((clave, peticion));
            } else {
                self.responder(clave, peticion.id, Err(String::from("todavía se están leyendo los vínculos")));
            }
            return;
        }
        let hecho = self.operar(&peticion.datos, peticion.manijas);
        if core::mem::take(&mut self.aplazar) {
            self.esperan_almacen.push((clave, peticion.id));
            return;
        }
        self.responder(clave, peticion.id, hecho);
        self.sucesos();
    }

    fn responder(&mut self, clave: u64, id: u32, hecho: Result<Vec<u8>, String>) {
        let mut salida = Escritor::default();
        match hecho {
            Ok(datos) => {
                salida.u32(0);
                salida.0.extend_from_slice(&datos);
            }
            Err(t) => {
                salida.u32(1).texto(&t);
            }
        }
        if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave)
            && let Err(e) = c.canal.responder(id, &salida.0)
        {
            eprintln!("bluetooth: no se pudo responder: {} ({:?})", e.nombre(), e);
        }
    }

    fn con_chip(&self) -> Result<(), String> {
        if self.adaptador.control.is_some() && self.pila.listo() {
            Ok(())
        } else if self.adaptador.problema.is_empty() {
            Err(String::from("el adaptador todavía se está poniendo en marcha"))
        } else {
            Err(self.adaptador.problema.clone())
        }
    }

    fn operar(&mut self, datos: &[u8], manijas: Vec<ManijaRecibida>) -> Result<Vec<u8>, String> {
        let mut l = Lector::nuevo(datos);
        let operacion = l.u32().ok_or_else(falta)?;
        let ahora = monotonico();
        let mut r = Escritor::default();
        match operacion {
            operacion::CONECTAR => {
                let canal = canal_recibido(manijas)?;
                self.agregar_conexion(canal).map_err(|e| format!("no se pudo atender la conexión: {}", e.nombre()))?;
            }
            operacion::ESTADO => self.estado().escribir(&mut r),
            operacion::ENCENDER => {
                let encender = si(&mut l)?;
                if encender != self.adaptador.encendido() {
                    if !encender {
                        self.pila.olvidar_enlaces(ahora);
                    }
                    self.averias = 0;
                    let paso = self.adaptador.encender(encender);
                    self.paso(paso);
                    self.decir_estado();
                }
            }
            operacion::VISIBLE => {
                let v = si(&mut l)?;
                self.pila.fijar_visible(v);
                self.decir_estado();
            }
            operacion::NOMBRE => {
                let n = protocolo::texto(&mut l).ok_or_else(falta)?;
                self.pila.nombrar(&n);
                self.decir_estado();
            }
            operacion::BUSCAR => {
                let buscar = si(&mut l)?;
                self.con_chip()?;
                if buscar {
                    self.vistos.clear();
                }
                self.pila.buscar(buscar);
                self.decir_estado();
            }
            operacion::APARATOS => {
                let desde = l.u32().ok_or_else(falta)? as usize;
                let lista = self.aparatos();
                r.u32(lista.len() as u32);
                for a in lista.iter().skip(desde).take(APARATOS_POR_RESPUESTA) {
                    a.escribir(&mut r);
                }
            }
            operacion::EMPAREJAR => {
                let d = direccion(&mut l)?;
                self.con_chip()?;
                self.pila.emparejar(d, ahora);
            }
            operacion::RESPONDER => {
                let d = direccion(&mut l)?;
                let respuesta = match l.u8().ok_or_else(falta)? {
                    1 => Respuesta::Si,
                    2 => Respuesta::No,
                    3 => Respuesta::Clave(l.u32().ok_or_else(falta)?),
                    4 => Respuesta::Pin(protocolo::bytes(&mut l).ok_or_else(falta)?.to_vec()),
                    _ => return Err(falta()),
                };
                if !self.pila.responder(d, &respuesta, ahora) {
                    return Err(String::from("no había ninguna pregunta pendiente de ese aparato"));
                }
            }
            operacion::CONFIAR => {
                let d = direccion(&mut l)?;
                let confiar = si(&mut l)?;
                if !self.pila.confiar(d, confiar, ahora) {
                    return Err(String::from("ese aparato no está emparejado"));
                }
            }
            operacion::CONECTAR_APARATO => {
                let d = direccion(&mut l)?;
                self.con_chip()?;
                self.pila.conectar(d, ahora);
            }
            operacion::DESCONECTAR => {
                let d = direccion(&mut l)?;
                self.pila.desconectar(d);
            }
            operacion::OLVIDAR => {
                let d = direccion(&mut l)?;
                self.gatt.quitar(d.bytes, d.tipo.le());
                self.guardar_cache();
                self.pila.olvidar(d, ahora);
                self.vistos.remove(&d);
            }
            operacion::SUSCRIBIR => {
                let capacidad = Capacidad::de(l.u8().ok_or_else(falta)?);
                let buzon = Buzon::nuevo(canal_recibido(manijas)?);
                self.suscriptores.push(Suscriptor { buzon, capacidad, contesta: true });
                self.fijar_capacidad();
            }
            operacion::SONIDO => {
                let mut canal = Some(canal_recibido(manijas)?);
                for p in &mut self.perfiles {
                    p.salida_de_audio(&mut canal);
                }
            }
            operacion::RED => {
                let mut canal = Some(canal_recibido(manijas)?);
                for p in &mut self.perfiles {
                    p.red(&mut canal);
                }
            }
            operacion::OBSERVAR => {
                let mut buzon = Buzon::nuevo(canal_recibido(manijas)?);
                // Lo que hay ahora, para no empezar en blanco.
                let mut avisos = Vec::from([Aviso::Estado(self.estado())]);
                avisos.extend(self.aparatos().into_iter().filter(|a| a.conectado).map(Aviso::Aparato));
                for a in &avisos {
                    let mut e = Escritor::default();
                    a.escribir(&mut e);
                    let _ = buzon.enviar(&e.0);
                }
                self.suscriptores.push(Suscriptor { buzon, capacidad: Capacidad::Nada, contesta: false });
                self.fijar_capacidad();
            }
            operacion::ALMACEN => {
                let canal = canal_recibido(manijas)?;
                // Un almacén que funciona no se cambia: ningún cliente puede
                // desviar las claves a otro lado.
                if self.cargando {
                    self.aplazar = true;
                    return Ok(r.0);
                }
                if self.almacen.is_some() && !self.almacen_falla {
                    return Ok(r.0);
                }
                let nombres: Vec<&'static str> =
                    self.perfiles.iter().map(|p| p.nombre()).chain(["gatt"]).collect();
                let puerto = self.puerto.duplicar_igual().map_err(|e| format!("duplicar el puerto: {}", e.nombre()))?;
                self.almacen = Some(Almacen::abrir(canal, Puerto::desde_manija(puerto), CLAVE_DISCO, nombres)?);
                self.cargando = true;
                self.aplazar = true;
            }
            operacion::DETALLE => {
                let d = direccion(&mut l)?;
                r.texto(&self.detalle(d));
            }
            operacion::PERFIL => {
                let nombre = protocolo::texto(&mut l).ok_or_else(falta)?;
                let d = direccion(&mut l)?;
                let datos = protocolo::bytes(&mut l).ok_or_else(falta)?;
                let mut ctx = contexto!(self, ahora);
                let perfil = self
                    .perfiles
                    .iter_mut()
                    .find(|p| p.nombre() == nombre)
                    .ok_or_else(|| format!("no hay un perfil «{nombre}»"))?;
                r.bytes(&perfil.pedir(&mut ctx, d, datos, manijas)?);
            }
            otra => return Err(format!("operación {otra} desconocida")),
        }
        Ok(r.0)
    }

    fn detalle(&self, d: Direccion) -> String {
        let a = self.aparato(d);
        let si = |b: bool| if b { "sí" } else { "no" };
        let mut t = format!(
            "{d} «{}»\nemparejado: {}; de confianza: {}; conectado: {}",
            a.nombre,
            si(a.emparejado),
            si(a.confiado),
            si(a.conectado)
        );
        for c in self.pila.conexiones().filter(|c| c.direccion == d) {
            t.push_str(&format!(
                "\nenlace {} ({}): cifrado {}, autenticado {}, Secure Connections {}, clave de {} bytes",
                c.enlace,
                if c.le() { "LE" } else { "BR/EDR" },
                si(c.cifrado),
                si(c.autenticado),
                si(c.seguro),
                c.tamano_clave
            ));
        }
        for p in &self.perfiles {
            if let Some(linea) = p.detalle(d) {
                t.push('\n');
                t.push_str(&linea);
            }
        }
        t
    }

    // ----- Energía -----

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.energia_de_perfiles(true);
            self.persistir();
            if let Some(a) = &self.almacen
                && !a.terminar(PLAZO_DISCO_MS)
            {
                eprintln!("bluetooth: queda por guardar");
            }
            self.adaptador.dormir();
            if let Some(c) = &mut self.adaptador.control {
                for n in c.suspender() {
                    eprintln!("bluetooth: antes de dormir: {n}");
                }
            }
            self.adaptador.dormidos();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.adaptador.despertar();
            self.reanudar();
            self.energia_de_perfiles(false);
        }
    }

    fn energia_de_perfiles(&mut self, dormir: bool) {
        let mut ctx = contexto!(self, monotonico());
        for p in &mut self.perfiles {
            p.energia(&mut ctx, dormir);
        }
        self.despachar();
        self.mandar();
    }

    fn reanudar(&mut self) {
        let Some(c) = &mut self.adaptador.control else { return };
        match c.reanudar() {
            Ok(r) => {
                for n in &r.notas {
                    eprintln!("bluetooth: al reanudar: {n}");
                }
                if r.retomado {
                    self.empezar_pila();
                }
                let Some(c) = &mut self.adaptador.control else { return };
                let n = c.atender(0, &Paquete::default());
                self.novedades(n);
            }
            Err(f) => {
                eprintln!("bluetooth: no reanudó; se vuelve a tomar el aparato:\n{f}");
                self.pila.olvidar_enlaces(monotonico());
                self.adaptador.soltar("no reanudó tras dormir");
            }
        }
    }
}

/// El handle del valor de la primera característica con ese UUID.
fn manija_de(servicios: &[ServicioRemoto], uuid: bluetooth_pila::datos::Uuid) -> Option<u16> {
    servicios.iter().flat_map(|s| &s.caracteristicas).find(|c| c.uuid == uuid).map(|c| c.valor)
}
