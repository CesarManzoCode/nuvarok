//! El servicio USB como función de biblioteca (modo usuario).
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.
//!
//! Pide al administrador los controladores USB (clase 0x0C, subclase 0x03) y
//! arma con cada uno un `nucleo::Controlador`. Los xHCI los maneja el servicio
//! y son los primeros, sin depender de nada más: por ahí puede venir el disco de
//! arranque. Los demás (EHCI, OHCI y UHCI) son módulos del catálogo, que se
//! cargan en otro hilo: el catálogo puede estar esperando a ese disco.
//!
//! El protocolo está en la biblioteca del crate (`lib.rs`); lo que cada pieza
//! promete, en `docs/declaraciones/usb.md`.
//!
//! Lo demás corre en un solo hilo: espera en un puerto los avisos de los canales
//! y las interrupciones de los controladores, y como mucho cada 100 ms (o
//! cuando vence el plazo de un manejador, o 5 ms si algún controlador no tiene
//! interrupciones) revisa los controladores. Las órdenes de almacenamiento no
//! lo detienen: quedan en `Servicio::almacen`, se mandan (una a la vez por
//! aparato, en el orden en que llegaron) y se contestan cuando terminan;
//! mientras tanto se atiende todo lo demás.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::Cliente as ClienteAdministrador;
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::usb::Usb;
use controlador::{AparatoModulo, Avisos, Fallo, Firmware};
use nv::canal::Peticion as PeticionCanal;
use nv::energia::{self, Oyente, REANUDADO, SUSPENDIENDO};
use nv::interfaz::{Paquete, TipoObjeto, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Puerto, eprintln};
use usb::{
    EntradaUsb, EventoUsb, InfoAlmacen, MAX_BYTES_ALMACEN, MAX_ENTRADAS_RESPUESTA, Peticion, PeticionAlmacen, Respuesta, bytes_de,
    estado_almacen, fijar_texto, leer, mascara, operacion, tipo_evento,
};

use crate::clases;
use crate::clases::masa::{InfoMasa, Orden, Resultado, Termino};
use crate::registro;
use crate::nucleo::{Anfitrion, BASE_CLAVE_REMOTA, Controlador, Origen};
use crate::xhci::Xhci;

/// Interfaces de programación de los controladores USB (PCI).
const UHCI: u8 = 0x00;
const OHCI: u8 = 0x10;
const EHCI: u8 = 0x20;
const XHCI: u8 = 0x30;

/// `true` si este servicio maneja el aparato: un controlador USB (clase 0x0C,
/// subclase 0x03) que el administrador conoce. La usa el `anfitrion` para saber
/// qué grupos de aislamiento toca el servicio.
pub fn usa(e: &administrador::EntradaAparato) -> bool {
    e.clase == 0x0c && e.subclase == 0x03 && matches!(e.interfaz, UHCI | OHCI | EHCI | XHCI) && !e.desconocido()
}

/// Las conexiones con clientes usan claves desde aquí.
const PRIMERA_CLAVE_CONEXION: u64 = 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 1 << 30;
/// La clave del evento de energía en el puerto: arriba de las de las conexiones
/// (que empiezan en `PRIMERA_CLAVE_CONEXION`) y debajo de las de los
/// manejadores de clase (`clases::BASE_CLAVE_MANEJADOR`).
const CLAVE_ENERGIA: u64 = 1 << 31;
/// Un módulo terminó de arrancar, o no pudo.
const CLAVE_LLEGADA: u64 = CLAVE_ENERGIA + 1;
/// Los avisos de los anfitriones: `POR_APARATO` por cada uno.
const BASE_CLAVE_AVISOS: u64 = 1 << 40;
/// Controladores como mucho: el identificador de un aparato lleva el suyo en un byte.
const MAX_CONTROLADORES: usize = 256;
/// Lo que se espera, al suspender, a que los controladores de otros procesos
/// digan que sus aparatos están quietos.
const ESPERA_CLIENTES: Duracion = Duracion::desde_s(2);
/// Pila del hilo que carga los módulos: la de un programa.
const PILA_CARGA: usize = 1 << 20;

static MODULOS: Modulos = Modulos::nuevos();
/// Cada cuánto se mira el puerto mientras el servicio está quieto por una
/// suspensión: solo para atender la reanudación, sin dar vueltas en vacío.
const ESPERA_QUIETO: Duracion = Duracion::desde_ms(5);
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "usb";
/// Revisión de respaldo de los controladores con interrupciones.
const REVISION: Duracion = Duracion::desde_ms(100);
/// Revisión de los controladores que se sondean.
const REVISION_SONDEO: Duracion = Duracion::desde_ms(5);
/// Lo mismo con una orden de almacenamiento en curso: por si se pierde la
/// interrupción que la termina, y sin interrupciones.
const REVISION_ALMACEN: Duracion = Duracion::desde_ms(5);
const SONDEO_ALMACEN: Duracion = Duracion::desde_us(100);
/// Pedidos de almacenamiento sin contestar que se guardan; con más, los
/// siguientes esperan en su canal, que frena a quien los manda.
const MAX_PEDIDOS_ALMACEN: usize = 64;
/// Bytes de registro por respuesta.
const BYTES_REGISTRO: usize = crate::MAX_TEXTO;

struct Conexion {
    clave: u64,
    canal: Canal,
}

struct Suscriptor {
    canal: nv::canal::Buzon,
    mascara: u32,
}

/// Un pedido `ALMACEN_LEER`, `ALMACEN_ESCRIBIR` o `ALMACEN_VACIAR` sin contestar.
struct PedidoAlmacen {
    /// La conexión que lo hizo y su identificador de transacción.
    clave: u64,
    id: u32,
    operacion: u32,
    peticion: PeticionAlmacen,
    /// La petición entera: tras su cabecera, lo que se escribe.
    datos: Vec<u8>,
    en_curso: Option<EnCurso>,
}

/// La orden de un pedido que ya se mandó al aparato.
struct EnCurso {
    controlador: usize,
    ranura: u8,
    info: InfoMasa,
    limite: Instante,
    /// Cuándo se mandó (`biblioteca::medir::ahora`).
    desde: i64,
}

impl PedidoAlmacen {
    fn nombre(&self) -> &'static str {
        match self.operacion {
            operacion::ALMACEN_LEER => "lectura",
            operacion::ALMACEN_ESCRIBIR => "escritura",
            _ => "vaciado",
        }
    }
}

/// Un anfitrión del catálogo que terminó de arrancar.
struct Llegado {
    /// Cuáles son sus avisos.
    avisos: usize,
    origen: Origen,
    anfitrion: Cargado<Usb>,
}

/// Un controlador que falta arrancar con un módulo.
struct Pendiente {
    avisos: usize,
    entrada: administrador::EntradaAparato,
}

struct Servicio {
    puerto: Puerto,
    administrador: Arc<ClienteAdministrador>,
    /// De quién son los avisos de cada número: el índice en `controladores`.
    de_avisos: Vec<Option<usize>>,
    /// Los anfitriones que dejó listos el hilo de carga.
    llegados: Arc<Mutex<Vec<Llegado>>>,
    /// Avisos que llegaron con todo quieto: se atienden al reanudar.
    guardados: Vec<Paquete>,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None`
    /// si el proceso no recibió el recurso de energía.
    energia: Option<Oyente>,
    /// El sistema va a dormir (o durmió): ningún controlador se toca hasta
    /// que llegue `REANUDADO`.
    quieto: bool,
    controladores: Vec<Controlador>,
    conexiones: Vec<Conexion>,
    suscriptores: Vec<Suscriptor>,
    /// Los pedidos de almacenamiento sin contestar, en el orden en que llegaron.
    almacen: Vec<PedidoAlmacen>,
    /// Aparatos de los que ya se dijo que no atienden la orden de vaciar.
    sin_vaciado: Vec<u32>,
    siguiente_clave: u64,
}

/// Corre el servicio USB en el hilo que lo llama: pide a `administrador` (una
/// conexión con el administrador de aparatos) cada controlador USB y atiende
/// a los clientes por `canal` (su primera conexión). `red` es, si la hay, una
/// conexión con el servicio `red`, donde se registran las interfaces RNDIS del
/// celular; sin ella las interfaces RNDIS se listan pero no se registran en la
/// red. `catalogo` da los módulos de los controladores que no son xHCI y el
/// firmware; sin él, solo hay xHCI. No vuelve mientras el servicio viva. Si no
/// puede arrancar o el puerto falla, lo escribe completo en pantalla y devuelve
/// `-(Error)`.
pub fn servir(canal: Canal, administrador: Canal, red: Option<Canal>, catalogo: Option<Arc<Catalogo>>) -> i64 {
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("usb: PuertoCrear falló: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let energia = Servicio::oyente_de_energia(&puerto);
    let mut servicio = Servicio {
        puerto,
        administrador: Arc::new(ClienteAdministrador::nuevo(administrador)),
        de_avisos: Vec::new(),
        llegados: Arc::new(Mutex::new(Vec::new())),
        guardados: Vec::new(),
        energia,
        quieto: false,
        controladores: Vec::new(),
        conexiones: Vec::new(),
        suscriptores: Vec::new(),
        almacen: Vec::new(),
        sin_vaciado: Vec::new(),
        siguiente_clave: PRIMERA_CLAVE_CONEXION,
    };
    if let Err(e) = servicio.agregar_conexion(canal) {
        eprintln!("usb: no se pudo observar el canal del servicio: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    match red {
        Some(c) => {
            clases::rndis::fijar_red(red::Cliente::nuevo(c));
            nota!("conexión con el servicio red recibida: las interfaces RNDIS se registran en la red");
        }
        None => nota!("sin conexión con el servicio red: las interfaces RNDIS se listan pero no se registran en la red"),
    }
    servicio.buscar_controladores(catalogo);
    servicio.atender()
}

impl Servicio {
    fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal });
        Ok(())
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía (el proceso no lo recibió) o sin poder observarlo, el
    /// servicio corre igual y lo dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(puerto: &Puerto) -> Option<Oyente> {
        match energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => {
                    nota!("suscrito a los eventos de energía: SUSPENDIENDO deja quietos los controladores y REANUDADO los comprueba o los vuelve a tomar");
                    Some(o)
                }
                Err(e) => {
                    error!("no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                error!("el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar los controladores tras dormir o hibernar");
                None
            }
            Err(e) => {
                error!("no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                None
            }
        }
    }

    /// Pide al administrador los controladores USB: arma los xHCI y deja los
    /// demás al hilo de carga. Lo que falle se anota completo y se sigue con el
    /// siguiente.
    fn buscar_controladores(&mut self, catalogo: Option<Arc<Catalogo>>) {
        let lista = match self.administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                error!("no se pudo listar los aparatos del administrador: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        let mut con_modulo = Vec::new();
        for entrada in lista.iter().filter(|e| usa(e) && !e.retirado()) {
            if self.de_avisos.len() >= MAX_CONTROLADORES {
                error!("{}: demasiados controladores; se ignora", entrada.nombre());
                continue;
            }
            let avisos = self.de_avisos.len();
            self.de_avisos.push(None);
            if entrada.interfaz != XHCI {
                con_modulo.push(Pendiente { avisos, entrada: *entrada });
                continue;
            }
            if let Err(e) = self.arrancar_xhci(entrada, avisos, catalogo.as_ref()) {
                error!("{}: no se pudo iniciar el controlador: {}", entrada.nombre(), e);
            }
        }
        nota!("{} controladores xHCI en marcha", self.controladores.len());
        if con_modulo.is_empty() {
            return;
        }
        let Some(catalogo) = catalogo else {
            error!("sin conexión con el catálogo de controladores: {} controladores que no son xHCI quedan sin manejar", con_modulo.len());
            return;
        };
        if let Err(f) = self.cargar_aparte(con_modulo, catalogo) {
            error!("no se pudieron arrancar los controladores que no son xHCI: {}", f);
        }
    }

    fn avisos(&self, numero: usize) -> Result<Avisos, Fallo> {
        Avisos::nuevos(&self.puerto, BASE_CLAVE_AVISOS + numero as u64 * u64::from(POR_APARATO))
    }

    fn origen(entrada: &administrador::EntradaAparato) -> Origen {
        Origen {
            // Lo pone `agregar_controlador`.
            indice: 0,
            nombre: String::from(entrada.nombre()),
            pci: (entrada.fabricante, entrada.aparato),
            direccion: entrada.direccion,
            ruta: String::from(entrada.ruta()),
        }
    }

    fn arrancar_xhci(&mut self, entrada: &administrador::EntradaAparato, avisos: usize, catalogo: Option<&Arc<Catalogo>>) -> Result<(), String> {
        let nombre = String::from(entrada.nombre());
        let aparato = self
            .administrador
            .obtener(&nombre)
            .map_err(|e| format!("el administrador no entregó el aparato: {} ({:?})", e.nombre(), e))?;
        nota!("{}: entregado por el administrador ({:04x}:{:04x}, ruta {})", nombre, entrada.fabricante, entrada.aparato, entrada.ruta());
        let firmware = match catalogo {
            Some(c) => Firmware::de(c.clone()),
            None => Firmware::ninguno(),
        };
        let suyos = self.avisos(avisos).map_err(|f| format!("{}", f))?;
        let xhci = Xhci::iniciar(nombre, (entrada.fabricante, entrada.aparato), aparato, suyos, firmware).map_err(|e| format!("{}", e))?;
        self.agregar_controlador(avisos, Self::origen(entrada), Anfitrion::Propio(Box::new(xhci)))
    }

    fn agregar_controlador(&mut self, avisos: usize, mut origen: Origen, anfitrion: Anfitrion) -> Result<(), String> {
        origen.indice = self.controladores.len();
        let c = Controlador::nuevo(origen, anfitrion, &self.puerto, Arc::clone(&self.administrador)).map_err(|e| format!("{}", e))?;
        if let Some(a) = self.de_avisos.get_mut(avisos) {
            *a = Some(self.controladores.len());
        }
        self.controladores.push(c);
        Ok(())
    }

    /// Arranca los que llevan módulo, uno tras otro, en un hilo aparte. Los EHCI
    /// van antes que sus compañeros: al tomar los puertos les quitarían un
    /// aparato ya enumerado.
    fn cargar_aparte(&self, mut lista: Vec<Pendiente>, catalogo: Arc<Catalogo>) -> Result<(), Fallo> {
        lista.sort_by_key(|p| p.entrada.interfaz != EHCI);
        let lista = lista.into_iter().map(|p| self.avisos(p.avisos).map(|a| (p, a))).collect::<Result<Vec<_>, Fallo>>()?;
        let administrador = Arc::clone(&self.administrador);
        let llegados = Arc::clone(&self.llegados);
        let puerto = Puerto::desde_manija(self.puerto.duplicar_igual().map_err(|e| Fallo::sistema("ManijaDuplicar del puerto", e))?);
        let cuerpo = move || -> i64 {
            for (p, avisos) in lista {
                let nombre = String::from(p.entrada.nombre());
                match cargar(&administrador, &catalogo, &p.entrada, &avisos) {
                    Ok(anfitrion) => {
                        llegados.tomar().push(Llegado { avisos: p.avisos, origen: Self::origen(&p.entrada), anfitrion });
                        if let Err(e) = puerto.encolar_usuario(CLAVE_LLEGADA, [0; 4]) {
                            error!("{}: avisar que arrancó: {} ({:?})", nombre, e.nombre(), e);
                        }
                    }
                    Err(f) => error!("{}: no se pudo iniciar el controlador: {}", nombre, f),
                }
            }
            0
        };
        nv::hilo::crear("carga usb", PILA_CARGA, Box::new(cuerpo)).map(drop).map_err(|e| Fallo::sistema("HiloCrear para cargar los módulos USB", e))
    }

    /// Pone en marcha los anfitriones que dejó el hilo de carga.
    fn recoger_llegados(&mut self) {
        let llegados = core::mem::take(&mut *self.llegados.tomar());
        for l in llegados {
            let nombre = l.origen.nombre.clone();
            match self.agregar_controlador(l.avisos, l.origen, Anfitrion::Modulo(l.anfitrion)) {
                Ok(()) => nota!("{}: en marcha", nombre),
                Err(e) => error!("{}: no se pudo poner en marcha: {}", nombre, e),
            }
        }
    }

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    fn atender(&mut self) -> i64 {
        loop {
            let ahora = Instante::ahora();
            let sondeo = self.controladores.iter().any(|c| c.necesita_sondeo());
            let mut plazo = ahora.mas(if sondeo { REVISION_SONDEO } else { REVISION });
            for c in &self.controladores {
                if let Some(p) = c.proximo_plazo() {
                    plazo = plazo.min(p);
                }
            }
            if self.quieto {
                plazo = ahora.mas(ESPERA_QUIETO);
            }
            if self.almacen_en_curso() {
                plazo = plazo.min(ahora.mas(if sondeo { SONDEO_ALMACEN } else { REVISION_ALMACEN }));
            }
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut().map(|s| &mut s.canal));
            let paquetes = match self.puerto.esperar_varios(64, plazo.plazo()) {
                Ok(p) => p,
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("usb: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            self.despachar(paquetes);
            if !self.quieto || !self.almacen.is_empty() {
                self.servir_controladores();
            }
            self.recoger_almacen();
            self.lanzar_almacen();
        }
    }

    fn despachar(&mut self, paquetes: Vec<Paquete>) {
        for p in paquetes {
            match p.clave {
                CLAVE_ENERGIA => self.atender_energia(),
                CLAVE_LLEGADA => self.recoger_llegados(),
                c if c >= BASE_CLAVE_REMOTA => {
                    // Quieto: los controladores de otros procesos esperan.
                    let indice = (c >> 32) & 0xff;
                    if !self.quieto
                        && let Some(k) = self.controladores.get_mut(indice as usize)
                    {
                        k.senal_remota(c as u32);
                    }
                }
                c if c >= BASE_CLAVE_AVISOS => {
                    if self.quieto {
                        self.guardados.push(p);
                    } else {
                        self.aviso(&p);
                    }
                }
                c => match clases::manejador_de_clave(c) {
                    // Quieto: los canales de las clases (que tocan el hardware) esperan.
                    Some(_) if self.quieto => {}
                    Some((controlador, ranura, manejador)) => self.despertar_manejador(c, controlador, ranura, manejador),
                    None => self.atender_conexion(c),
                },
            }
        }
    }

    /// Un aviso de un anfitrión (su interrupción, casi siempre).
    fn aviso(&mut self, p: &Paquete) {
        let n = p.clave - BASE_CLAVE_AVISOS;
        let cual = self.de_avisos.get((n / u64::from(POR_APARATO)) as usize).copied().flatten();
        if let Some(c) = cual.and_then(|k| self.controladores.get_mut(k)) {
            c.aviso((n % u64::from(POR_APARATO)) as u32, p);
        }
    }

    // --- Energía ----------------------------------------------------------------------

    /// Lo que llegó de los eventos de energía: `SUSPENDIENDO` (dejar quietos los
    /// controladores y dar la conformidad) y `REANUDADO` (comprobar cada
    /// controlador y, si perdió lo que se le programó, volver a tomarlo).
    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & SUSPENDIENDO != 0 {
            self.preparar_suspension();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            self.reanudar();
        }
    }

    /// El sistema va a dormir. Se atiende lo que ya llegó (eventos y
    /// terminadas) y desde aquí hasta `REANUDADO` ningún controlador se toca:
    /// no se atienden interrupciones, ni cambios de puerto, ni los canales de
    /// las clases. El controlador no se detiene: así, si la suspensión se
    /// cancela, los aparatos siguen como estaban; si durmió de verdad,
    /// `reanudar` lo ve en sus registros.
    fn preparar_suspension(&mut self) {
        if self.quieto {
            return;
        }
        self.servir_controladores();
        // Los que manejan aparatos desde otros procesos los dejan quietos antes.
        let limite = Instante::ahora().mas(ESPERA_CLIENTES);
        while !self.controladores.iter().all(|c| c.clientes_quietos()) {
            if limite.vencido() {
                error!("SUSPENDIENDO: hay controladores de otros procesos que no dijeron que sus aparatos están quietos; se sigue");
                break;
            }
            let paquetes = self.puerto.esperar_varios(64, Instante::ahora().mas(ESPERA_QUIETO).plazo()).unwrap_or_default();
            self.despachar(paquetes);
            self.servir_controladores();
        }
        // Las órdenes de almacenamiento que ya se mandaron terminan antes de dormir.
        self.recoger_almacen();
        while self.almacen_en_curso() {
            self.esperar_almacen();
        }
        for c in &mut self.controladores {
            c.suspender();
        }
        self.quieto = true;
        nota!("SUSPENDIENDO: controladores quietos hasta REANUDADO");
    }

    /// Despertó (de S3 o de S4), o se canceló una suspensión o una
    /// hibernación: cada controlador comprueba que conserva lo que se le
    /// programó y, si no, se vuelve a tomar y se enumera otra vez. Lo que pasa
    /// queda en el registro; lo que falla, completo en la consola (D-035).
    fn reanudar(&mut self) {
        self.quieto = false;
        nota!("REANUDADO: se comprueban {} controladores", self.controladores.len());
        let (mut retomados, mut fallidos) = (0u32, 0u32);
        for k in 0..self.controladores.len() {
            let nombre = self.controladores[k].nombre.clone();
            match self.controladores[k].reanudar() {
                Ok(r) => {
                    for n in &r.notas {
                        nota!("{}: al reanudar: {}", nombre, n);
                    }
                    if r.retomado {
                        retomados += 1;
                        eprintln!("usb: {}: reanudado: volvió a tomar el controlador: {}", nombre, r.notas.join("; "));
                    }
                }
                Err(e) => {
                    fallidos += 1;
                    error!("{}: no se pudo reanudar el controlador: {}", nombre, e);
                }
            }
        }
        if let Some(o) = &self.energia {
            for _ in 0..retomados {
                o.anotar_reanudado(true, false);
            }
            for _ in 0..fallidos {
                o.anotar_reanudado(false, true);
            }
            if retomados == 0 && fallidos == 0 {
                o.anotar_reanudado(false, false);
            }
        }
        for p in core::mem::take(&mut self.guardados) {
            self.aviso(&p);
        }
        // Lo que se publicó al quitar los aparatos y lo que hay que enumerar.
        self.servir_controladores();
    }

    /// Un canal que observa un manejador de clase (el de tramas de una interfaz
    /// RNDIS) tiene algo que atender.
    fn despertar_manejador(&mut self, clave: u64, controlador: usize, ranura: u8, manejador: usize) {
        if let Some(c) = self.controladores.get_mut(controlador) {
            c.llamar_manejador(ranura, manejador, |obj, ctx| obj.senal(ctx, clave));
        }
    }

    fn servir_controladores(&mut self) {
        for k in 0..self.controladores.len() {
            self.controladores[k].servir();
            let eventos: Vec<EventoUsb> = self.controladores[k].salida.drain(..).collect();
            for e in &eventos {
                self.repartir(e);
            }
        }
    }

    /// Manda un evento a cada suscriptor que lo pidió; a quien va lento se le
    /// guarda. El que cerró, o no lee en absoluto, deja de estar suscrito.
    fn repartir(&mut self, evento: &EventoUsb) {
        let bit = match evento.tipo {
            tipo_evento::TECLA | tipo_evento::RATON => mascara::ENTRADA,
            tipo_evento::CONEXION | tipo_evento::DESCONEXION => mascara::CONEXION,
            _ => mascara::TODO,
        };
        self.suscriptores.retain_mut(|s| s.mascara & bit == 0 || s.canal.enviar(bytes_de(evento)).is_ok());
    }

    // --- Conexiones ---------------------------------------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        loop {
            while self.almacen.len() >= MAX_PEDIDOS_ALMACEN {
                self.lanzar_almacen();
                self.esperar_almacen();
            }
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    let conexion = self.conexiones.remove(posicion);
                    let _ = self.puerto.cancelar_espera(conexion.clave);
                    return;
                }
                Err(e) => {
                    error!("no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        let id = p.id;
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => {
                self.responder_error(posicion, id, e);
                return;
            }
        };
        let resultado = match cabecera.operacion {
            operacion::LISTAR => self.listar(posicion, id, cabecera.desde),
            operacion::SUSCRIBIR => self.suscribir(posicion, id, p.manijas, cabecera.mascara),
            operacion::CONECTAR => self.conectar(posicion, id, p.manijas),
            operacion::REGISTRO => self.registro(posicion, id, cabecera.desde),
            operacion::ENERGIA => self.informe_energia(posicion, id),
            operacion::DETALLE => self.detalle(posicion, id),
            operacion::LUCES => self.luces(posicion, id, cabecera.desde, cabecera.mascara),
            operacion::DESCRIPTORES => self.descriptores(posicion, id, cabecera.desde),
            operacion::ALMACENES => self.almacenes(posicion, id),
            operacion::ALMACEN_LEER | operacion::ALMACEN_ESCRIBIR | operacion::ALMACEN_VACIAR => {
                self.pedido_almacen(posicion, id, cabecera.operacion, p.datos)
            }
            _ => Err(Error::NoSoportado),
        };
        if let Err(e) = resultado {
            self.responder_error(posicion, id, e);
        }
    }

    fn generacion(&self) -> u64 {
        self.controladores.iter().map(|c| c.generacion).sum()
    }

    fn respuesta(&self) -> Respuesta {
        Respuesta { generacion: self.generacion(), ..Respuesta::default() }
    }

    fn responder_error(&self, posicion: usize, id: u32, error: Error) {
        let r = Respuesta { estado: -(error as i32), ..self.respuesta() };
        let _ = self.conexiones[posicion].canal.responder(id, bytes_de(&r));
    }

    fn listar(&self, posicion: usize, id: u32, desde: u32) -> Result<(), Error> {
        let todo: Vec<EntradaUsb> = self.controladores.iter().flat_map(|c| c.arbol()).collect();
        let desde = (desde as usize).min(todo.len());
        let parte = &todo[desde..(desde + MAX_ENTRADAS_RESPUESTA).min(todo.len())];
        let r = Respuesta { total: todo.len() as u32, cantidad: parte.len() as u32, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + parte.len() * size_of::<EntradaUsb>());
        bytes.extend_from_slice(bytes_de(&r));
        for e in parte {
            bytes.extend_from_slice(bytes_de(e));
        }
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    fn canal_recibido(manijas: Vec<nv::canal::ManijaRecibida>) -> Result<Canal, Error> {
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(Error::TipoIncorrecto);
        }
        Ok(Canal::desde_manija(recibida.manija))
    }

    fn suscribir(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>, mascara: u32) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        self.suscriptores.push(Suscriptor { canal: nv::canal::Buzon::nuevo(canal), mascara });
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    fn conectar(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        self.agregar_conexion(canal)?;
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    /// `DETALLE`: lo que los manejadores saben de sus aparatos, como texto.
    fn detalle(&self, posicion: usize, id: u32) -> Result<(), Error> {
        let texto: String = self.controladores.iter().map(|c| c.detalles()).collect();
        let mut largo = texto.len().min(BYTES_REGISTRO);
        while !texto.is_char_boundary(largo) {
            largo -= 1;
        }
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + largo);
        bytes.extend_from_slice(bytes_de(&self.respuesta()));
        bytes.extend_from_slice(&texto.as_bytes()[..largo]);
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    /// `DESCRIPTORES`: los de un aparato, como él los dio.
    fn descriptores(&self, posicion: usize, id: u32, aparato: u32) -> Result<(), Error> {
        let (crudos, configuracion, serie) =
            self.controladores.iter().find_map(|c| c.descriptores_de(aparato)).ok_or(Error::NoEncontrado)?;
        if crudos.len() + serie.len() > BYTES_REGISTRO {
            return Err(Error::BuferChico);
        }
        let r = Respuesta { total: crudos.len() as u32, cantidad: u32::from(configuracion), ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + crudos.len() + serie.len());
        bytes.extend_from_slice(bytes_de(&r));
        bytes.extend_from_slice(&crudos);
        bytes.extend_from_slice(serie.as_bytes());
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    /// `LUCES`: los LED de un teclado, o de todos los que tengan (puede que ninguno).
    fn luces(&mut self, posicion: usize, id: u32, aparato: u32, luces: u32) -> Result<(), Error> {
        let (mut cuantos, mut fallo) = (0u32, false);
        for c in &mut self.controladores {
            let (n, f) = c.luces(aparato, luces as u8);
            cuantos = cuantos.saturating_add(n);
            fallo |= f.is_some();
        }
        if cuantos == 0 && (fallo || aparato != 0) {
            return Err(if fallo { Error::FormatoInvalido } else { Error::NoEncontrado });
        }
        self.conexiones[posicion].canal.responder(id, bytes_de(&Respuesta { cantidad: cuantos, ..self.respuesta() }))
    }

    /// `ENERGIA`: si el servicio oye los eventos de energía y lo que ha hecho con
    /// ellos (`biblioteca::energia::InformeEnergia`).
    fn informe_energia(&self, posicion: usize, id: u32) -> Result<(), Error> {
        let informe = match &self.energia {
            Some(o) => o.informe(),
            None => energia::InformeEnergia::default(),
        };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + energia::BYTES_INFORME);
        bytes.extend_from_slice(bytes_de(&self.respuesta()));
        bytes.extend_from_slice(&informe.a_bytes());
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    fn registro(&self, posicion: usize, id: u32, desde: u32) -> Result<(), Error> {
        let (texto, cantidad, siguiente, restantes) = registro::leer(desde, BYTES_REGISTRO);
        let r = Respuesta { total: siguiente, cantidad, restantes, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + texto.len());
        bytes.extend_from_slice(bytes_de(&r));
        bytes.extend_from_slice(&texto);
        self.conexiones[posicion].canal.responder(id, &bytes)
    }
}

/// Aparatos de almacenamiento que caben en una respuesta de `ALMACENES`.
const MAX_ALMACENES_RESPUESTA: usize = 64;
/// Cuánto espera el servicio el fin de una orden de almacenamiento (la clase
/// `masa` tiene sus propios plazos, más cortos).
const ESPERA_ORDEN_ALMACEN: Duracion = Duracion::desde_s(45);

impl Servicio {
    /// `ALMACENES`: los aparatos de almacenamiento masivo.
    fn almacenes(&mut self, posicion: usize, id: u32) -> Result<(), Error> {
        let mut lista: Vec<InfoAlmacen> = Vec::new();
        for c in self.controladores.iter_mut() {
            for (ranura, fabricante, producto, info) in c.almacenes() {
                let mut a = InfoAlmacen {
                    id: c.id_de(ranura),
                    estado: if info.listo { estado_almacen::LISTO } else { 0 } | if info.fallo.is_some() { estado_almacen::FALLIDO } else { 0 },
                    tamano_bloque: info.tamano_bloque,
                    bloques: info.bloques,
                    fabricante,
                    producto,
                    ..InfoAlmacen::default()
                };
                fijar_texto(&mut a.vendedor, &info.vendedor);
                fijar_texto(&mut a.modelo, &info.producto);
                fijar_texto(&mut a.revision, &info.revision);
                if let Some(f) = &info.fallo {
                    fijar_texto(&mut a.error, f);
                }
                lista.push(a);
            }
        }
        let total = lista.len();
        lista.truncate(MAX_ALMACENES_RESPUESTA);
        let r = Respuesta { total: total as u32, cantidad: lista.len() as u32, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + lista.len() * size_of::<InfoAlmacen>());
        bytes.extend_from_slice(bytes_de(&r));
        for a in &lista {
            bytes.extend_from_slice(bytes_de(a));
        }
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    /// Responde a la conexión `clave`, si sigue abierta.
    fn responder_almacen(&self, clave: u64, id: u32, bytes: &[u8]) {
        if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) {
            let _ = c.canal.responder(id, bytes);
        }
    }

    /// Responde con un error y, tras la cabecera, el texto completo de la causa.
    fn responder_error_texto(&self, clave: u64, id: u32, error: Error, texto: &str) {
        eprintln!("usb: almacenamiento: {} ({:?})", texto, error);
        nota!("ERROR almacenamiento: {} ({:?})", texto, error);
        let r = Respuesta { estado: -(error as i32), ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + texto.len());
        bytes.extend_from_slice(bytes_de(&r));
        let mut largo = texto.len().min(8 * 1024);
        while !texto.is_char_boundary(largo) {
            largo -= 1;
        }
        bytes.extend_from_slice(&texto.as_bytes()[..largo]);
        self.responder_almacen(clave, id, &bytes);
    }

    /// `ALMACEN_LEER`, `ALMACEN_ESCRIBIR` y `ALMACEN_VACIAR`: el pedido queda
    /// en la lista; lo manda `lanzar_almacen` y lo contesta `recoger_almacen`.
    fn pedido_almacen(&mut self, posicion: usize, id: u32, operacion: u32, datos: Vec<u8>) -> Result<(), Error> {
        let peticion = leer::<PeticionAlmacen>(&datos)?;
        let clave = self.conexiones[posicion].clave;
        self.almacen.push(PedidoAlmacen { clave, id, operacion, peticion, datos, en_curso: None });
        Ok(())
    }

    fn almacen_en_curso(&self) -> bool {
        self.almacen.iter().any(|p| p.en_curso.is_some())
    }

    /// Una vuelta de espera por las órdenes en curso cuando no se puede volver
    /// a la espera del puerto.
    fn esperar_almacen(&mut self) {
        nv::hilo::dormir_ns(SONDEO_ALMACEN.como_ns());
        self.servir_controladores();
        self.recoger_almacen();
    }

    /// Manda el primer pedido de cada aparato que no tenga una orden en curso.
    fn lanzar_almacen(&mut self) {
        let mut i = 0;
        while i < self.almacen.len() {
            let aparato = self.almacen[i].peticion.dispositivo;
            if self.almacen[..=i].iter().any(|p| p.en_curso.is_some() && p.peticion.dispositivo == aparato) {
                i += 1;
                continue;
            }
            let mut pedido = self.almacen.remove(i);
            match self.empezar_almacen(&pedido) {
                Ok(en_curso) => {
                    pedido.en_curso = Some(en_curso);
                    // Ya está en la orden: no hace falta mientras se espera.
                    pedido.datos = Vec::new();
                    self.almacen.insert(i, pedido);
                    i += 1;
                }
                Err((error, texto)) => self.responder_error_texto(pedido.clave, pedido.id, error, &format!("{}: {}", pedido.nombre(), texto)),
            }
        }
    }

    /// Comprueba un pedido y se lo manda a su aparato, que no tiene otro.
    fn empezar_almacen(&mut self, pedido: &PedidoAlmacen) -> Result<EnCurso, (Error, String)> {
        let peticion = &pedido.peticion;
        // Un aparato es `controlador << 8 | ranura`; los controladores llevan el bit 31.
        let dispositivo = peticion.dispositivo;
        let k = (dispositivo >> 8) as usize;
        let ranura = (dispositivo & 0xff) as u8;
        if dispositivo & 0x8000_0000 != 0 || k >= self.controladores.len() {
            return Err((Error::NoEncontrado, format!("el identificador {:#010x} no es de un aparato", dispositivo)));
        }
        let Some(info) = self.controladores[k].info_masa(ranura) else {
            return Err((Error::NoEncontrado, format!("el aparato {:#010x} no es de almacenamiento masivo o ya no está", dispositivo)));
        };
        if !info.listo {
            let motivo = info.fallo.unwrap_or_else(|| String::from("todavía se está preparando"));
            return Err((Error::EstadoIncorrecto, format!("el aparato «{} {}» no está listo: {}", info.vendedor, info.producto, motivo)));
        }
        let tamano = info.tamano_bloque as usize;
        let orden = if pedido.operacion == operacion::ALMACEN_VACIAR {
            Orden::vaciar()
        } else {
            let bloques = u64::from(peticion.bloques);
            if bloques == 0 || bloques > u64::from(u16::MAX) || bloques as usize * tamano > MAX_BYTES_ALMACEN {
                return Err((
                    Error::ArgumentoInvalido,
                    format!("{} bloques de {} bytes no caben en un pedido (máximo {} bytes)", bloques, tamano, MAX_BYTES_ALMACEN),
                ));
            }
            let fin = peticion.lba.checked_add(bloques);
            if fin.is_none_or(|f| f > info.bloques) || peticion.lba > u64::from(u32::MAX) {
                return Err((
                    Error::FueraDeRango,
                    format!("los bloques {}..+{} no caben en el aparato, que tiene {}", peticion.lba, bloques, info.bloques),
                ));
            }
            if pedido.operacion == operacion::ALMACEN_LEER {
                Orden::leer(peticion.lba as u32, bloques as u16, info.tamano_bloque)
            } else {
                let cuerpo = &pedido.datos[size_of::<PeticionAlmacen>()..];
                if cuerpo.len() != bloques as usize * tamano {
                    return Err((
                        Error::ArgumentoInvalido,
                        format!("vienen {} bytes y {} bloques de {} bytes son {}", cuerpo.len(), bloques, tamano, bloques as usize * tamano),
                    ));
                }
                Orden::escribir(peticion.lba as u32, bloques as u16, cuerpo.to_vec())
            }
        };
        // El resultado de una orden que se dejó de esperar no es de esta.
        let _ = self.controladores[k].resultado_masa(ranura);
        let desde = nv::medir::ahora();
        self.controladores[k].pedir_masa(ranura, orden).map_err(|texto| (Error::Ocupado, texto))?;
        Ok(EnCurso { controlador: k, ranura, info, limite: Instante::ahora().mas(ESPERA_ORDEN_ALMACEN), desde })
    }

    /// Contesta los pedidos cuya orden terminó (o ya no va a terminar).
    fn recoger_almacen(&mut self) {
        let mut i = 0;
        while i < self.almacen.len() {
            let Some(e) = &self.almacen[i].en_curso else {
                i += 1;
                continue;
            };
            let c = &mut self.controladores[e.controlador];
            let fin = if let Some(r) = c.resultado_masa(e.ranura) {
                Ok(r)
            } else if !c.masa_ocupada(e.ranura) {
                Err(String::from("el aparato de almacenamiento desapareció mientras se esperaba la orden"))
            } else if e.limite.vencido() {
                Err(format!("la orden no terminó en {} s", ESPERA_ORDEN_ALMACEN.como_s()))
            } else {
                i += 1;
                continue;
            };
            let mut pedido = self.almacen.remove(i);
            if let Some(e) = pedido.en_curso.take() {
                self.terminar_almacen(&pedido, &e, fin);
            }
        }
    }

    /// Contesta un pedido con lo que dejó su orden.
    fn terminar_almacen(&mut self, pedido: &PedidoAlmacen, en_curso: &EnCurso, fin: Result<Resultado, String>) {
        let (clave, id, peticion, info) = (pedido.clave, pedido.id, &pedido.peticion, &en_curso.info);
        let resultado = match fin {
            Ok(r) => r,
            Err(texto) => return self.responder_error_texto(clave, id, Error::PlazoVencido, &format!("{}: {}", pedido.nombre(), texto)),
        };
        if let Some(ns) = nv::medir::desde(en_curso.desde) {
            let que = match pedido.operacion {
                operacion::ALMACEN_LEER => 0u8,
                operacion::ALMACEN_ESCRIBIR => 1,
                _ => 2,
            };
            let mut nota = [0u8; 21];
            nota[0] = que;
            nota[1..5].copy_from_slice(&peticion.dispositivo.to_le_bytes());
            nota[5..13].copy_from_slice(&peticion.lba.to_le_bytes());
            nota[13..17].copy_from_slice(&peticion.bloques.to_le_bytes());
            nota[17..].copy_from_slice(&info.tamano_bloque.to_le_bytes());
            nv::medir::anotar(nv::medir::nota::USB_ORDEN, ns, &nota);
        }
        match resultado.termino {
            Termino::Bien => {
                let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + resultado.datos.len());
                let r = Respuesta { cantidad: peticion.bloques, ..self.respuesta() };
                bytes.extend_from_slice(bytes_de(&r));
                if pedido.operacion == operacion::ALMACEN_LEER {
                    let pedidos = peticion.bloques as usize * info.tamano_bloque as usize;
                    if resultado.datos.len() != pedidos {
                        let texto = format!("lectura: el aparato entregó {} bytes y se pidieron {}", resultado.datos.len(), pedidos);
                        return self.responder_error_texto(clave, id, Error::Hardware, &texto);
                    }
                    bytes.extend_from_slice(&resultado.datos);
                }
                self.responder_almacen(clave, id, &bytes);
            }
            // Un aparato que no sabe vaciar su memoria intermedia no la tiene que vaciar. Unos lo dicen con
            // «petición ilegal» y otros rechazan la orden sin dar ninguna causa (E-143).
            Termino::Fallo(Some(s)) if pedido.operacion == operacion::ALMACEN_VACIAR && (s.clave == 5 || s.sin_causa()) => {
                // Una vez por aparato: repetido, tapaba el resto del registro (E-215).
                if !self.sin_vaciado.contains(&peticion.dispositivo) {
                    self.sin_vaciado.push(peticion.dispositivo);
                    nota!("el aparato {:#010x} no atiende SYNCHRONIZE CACHE ({}): cada vaciado se da por hecho", peticion.dispositivo, s);
                }
                self.responder_almacen(clave, id, bytes_de(&self.respuesta()));
            }
            otro => {
                let texto = format!(
                    "{} de {} bloques desde el {} del aparato «{} {}»: {}",
                    pedido.nombre(),
                    peticion.bloques,
                    peticion.lba,
                    info.vendedor,
                    info.producto,
                    otro
                );
                self.responder_error_texto(clave, id, Error::Hardware, &texto);
            }
        }
    }
}

/// Arranca un anfitrión con el primero de sus módulos que pueda.
fn cargar(
    administrador: &ClienteAdministrador,
    catalogo: &Arc<Catalogo>,
    entrada: &administrador::EntradaAparato,
    avisos: &Avisos,
) -> Result<Cargado<Usb>, Fallo> {
    let identidad = entrada.identidad();
    let mut fallos: Vec<String> = Vec::new();
    for candidato in catalogo.candidatos(&identidad)? {
        let modulo = candidato.modulo.clone();
        // Se pide cada vez: el módulo que falló lo soltó.
        let aparato = administrador.obtener(entrada.nombre()).map_err(|e| Fallo::sistema("pedir el aparato al administrador", e))?;
        let pedido = Pedido {
            nombre: String::from(entrada.nombre()),
            candidato,
            identidad: identidad.clone(),
            aparato: AparatoModulo::Pci(aparato),
            avisos: avisos.duplicar()?,
        };
        match arrancar::<Usb>(Arc::clone(catalogo), &MODULOS, pedido) {
            Ok(a) => return Ok(a),
            Err(f) => fallos.push(format!("{}: {}", modulo, f)),
        }
    }
    if fallos.is_empty() {
        return Err(Fallo::no_soportado(&format!("{}: ningún módulo lo conoce", identidad.describir())));
    }
    Err(Fallo::protocolo(fallos.join("; ")))
}
