//! El bucle del servicio: un solo hilo que mueve paquetes entre el chip y la
//! pila, atiende a los clientes y da sus sucesos a los perfiles.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use bluetooth::perfil::{Contexto, Perfil};
use bluetooth::perfiles;
use bluetooth::protocolo::{self, APARATOS_POR_RESPUESTA, Aparato, Aviso, Escritor, Estado, operacion};
use bluetooth_pila::datos::{Direccion, Lector};
use bluetooth_pila::seguridad::{Capacidad, Pregunta, Respuesta};
use bluetooth_pila::{Pila, Suceso};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::Comun;
use controlador::familias::bluetooth::{ErrorEnvio, FormatoVoz, Novedades};
use controlador::gestor::Clave;
use nv::canal::{Buzon, ManijaRecibida};
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::tiempo::monotonico;
use nv::{Canal, Error, Puerto, eprintln};

use crate::adaptador::{Adaptador, Paso};
use crate::almacen::Almacen;

const CLAVE_ENERGIA: u64 = 5 << 16;
const CLAVE_SALIDA: u64 = 9 << 16;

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
    /// El último guardado no se pudo.
    almacen_falla: bool,
    /// Hay vínculos sin guardar.
    cambiado: bool,
    averias: u32,
    primera_averia: i64,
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
    let adaptador = Adaptador::nuevo(&puerto, administrador, catalogo);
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
        almacen_falla: false,
        cambiado: false,
        averias: 0,
        primera_averia: 0,
    };
    if let Err(e) = s.agregar_conexion(primero) {
        eprintln!("bluetooth: no se puede atender al primer cliente: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    let mut ctx = Contexto { pila: &mut s.pila, ahora: monotonico(), avisos: &mut s.textos };
    for p in &mut s.perfiles {
        p.instalar(&mut ctx);
    }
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
            self.mandar();
            self.persistir();
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut().map(|s| &mut s.buzon));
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
                clave => self.atender_conexion(clave),
            },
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
        let mut ctx = Contexto { pila: &mut self.pila, ahora, avisos: &mut self.textos };
        for p in &mut self.perfiles {
            if p.plazo().is_some_and(|t| ahora >= t) {
                p.tic(&mut ctx);
            }
        }
        let paso = self.adaptador.vencer();
        self.paso(paso);
    }

    fn persistir(&mut self) {
        let Some(a) = &self.almacen else { return };
        if !core::mem::take(&mut self.cambiado) {
            return;
        }
        let hecho = a.guardar(&self.pila.guardar_vinculos());
        self.almacen_falla = hecho.is_err();
        if let Err(t) = hecho {
            eprintln!("bluetooth: no se guardaron los vínculos: {t}");
            self.contar(&Aviso::Texto(format!("Bluetooth: no se guardaron los vínculos: {t}")));
        }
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
        let c = self.suscriptores.last().map_or(Capacidad::Nada, |s| s.capacidad);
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
        let mut ctx = Contexto { pila: &mut self.pila, ahora: monotonico(), avisos: &mut self.textos };
        self.perfiles.iter_mut().any(|p| p.suceso(&mut ctx, s))
    }

    fn suceso(&mut self, s: Suceso) {
        if self.a_perfiles(&s) {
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
                let mut ctx = Contexto { pila: &mut self.pila, ahora: monotonico(), avisos: &mut self.textos };
                for p in &mut self.perfiles {
                    p.conectado(&mut ctx, d);
                }
                self.decir_aparato(d);
            }
            Suceso::Desconectado(d, _) => {
                let mut ctx = Contexto { pila: &mut self.pila, ahora: monotonico(), avisos: &mut self.textos };
                for p in &mut self.perfiles {
                    p.desconectado(&mut ctx, d);
                }
                self.decir_aparato(d);
            }
            Suceso::FalloConexion(d, t) => self.contar(&Aviso::Texto(format!("{d}: no se conectó: {t}"))),
            Suceso::Preguntar(d, p) => {
                let solo_muestra = matches!(p, Pregunta::Mostrar(_));
                self.contar(&Aviso::Pregunta(d, p));
                // No hay a quién preguntar. Lo que solo se muestra se deja.
                if self.suscriptores.is_empty() && !solo_muestra {
                    self.pila.responder(d, &Respuesta::No, monotonico());
                }
            }
            Suceso::Emparejado(d, r) => {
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
            let mut salida = Escritor::default();
            match self.operar(&peticion.datos, peticion.manijas) {
                Ok(datos) => {
                    salida.u32(0);
                    salida.0.extend_from_slice(&datos);
                }
                Err(t) => {
                    salida.u32(1).texto(&t);
                }
            }
            if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave)
                && let Err(e) = c.canal.responder(peticion.id, &salida.0)
            {
                eprintln!("bluetooth: no se pudo responder: {} ({:?})", e.nombre(), e);
            }
            self.sucesos();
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
                self.pila.olvidar(d, ahora);
                self.vistos.remove(&d);
            }
            operacion::SUSCRIBIR => {
                let capacidad = Capacidad::de(l.u8().ok_or_else(falta)?);
                let buzon = Buzon::nuevo(canal_recibido(manijas)?);
                self.suscriptores.push(Suscriptor { buzon, capacidad });
                self.fijar_capacidad();
            }
            operacion::ALMACEN => {
                let canal = canal_recibido(manijas)?;
                // Un almacén que funciona no se cambia: ningún cliente puede
                // desviar las claves a otro lado.
                if self.almacen.is_some() && !self.almacen_falla {
                    return Ok(r.0);
                }
                let (almacen, guardado) = Almacen::abrir(canal)?;
                if let Some(g) = guardado
                    && !self.pila.cargar_vinculos(&g, ahora)
                {
                    // No se pisa lo que no se entiende.
                    return Err(String::from("los vínculos guardados no se entienden; no se tocan"));
                }
                self.almacen = Some(almacen);
                self.almacen_falla = false;
                self.cambiado = !self.pila.vinculos().0.is_empty();
            }
            operacion::DETALLE => {
                let d = direccion(&mut l)?;
                r.texto(&self.detalle(d));
            }
            operacion::PERFIL => {
                let nombre = protocolo::texto(&mut l).ok_or_else(falta)?;
                let d = direccion(&mut l)?;
                let datos = protocolo::bytes(&mut l).ok_or_else(falta)?;
                let mut ctx = Contexto { pila: &mut self.pila, ahora, avisos: &mut self.textos };
                let perfil = self
                    .perfiles
                    .iter_mut()
                    .find(|p| p.nombre() == nombre)
                    .ok_or_else(|| format!("no hay un perfil «{nombre}»"))?;
                r.bytes(&perfil.pedir(&mut ctx, d, datos)?);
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
        }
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
