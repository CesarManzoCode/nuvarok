//! La familia de módems celulares: carga sus controladores, junta las funciones
//! de un mismo aparato, habla con cada módem (crate `modem`) y ofrece sus
//! conexiones de datos al servicio de red como interfaces.
//!
//! Corre en su propio hilo, con su puerto: buscar redes o registrarse tarda
//! minutos y los demás buses no esperan por eso. Lo que pide el servicio le
//! llega por una cola.
//!
//! # Órdenes
//! `modem ayuda` las lista.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use controlador::cargador::Modulos;
use controlador::familias::modem::Modem;
use controlador::gestor::{Ajustes, Cambio, Gestor, Politica};
use controlador::{Con, Fallo};
use nv::interfaz::Paquete;
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, monotonico, plazo_en};
use nv::{Canal, Puerto, Recurso, eprintln, hilo};

use crate::familias::{AlDespertar, Entorno, Hospedada, Responder};

mod aparato;
mod clientes;
mod guardado;
mod nucleo;
mod ordenes;
mod recuerdo;
mod reinicio;

use aparato::Aparato;
use clientes::Clientes;
use guardado::Guardado;
use nucleo::{CLAVE_COLA, Nucleo, Parte};

const APAGADO: &str = "los módems no están en marcha: la consola dice por qué";
const PLAZO_ENERGIA_MS: u64 = 20_000;
const PLAZO_ESTADO_MS: u64 = 2_000;
/// Lo que se espera al disco antes de dormir.
const PLAZO_DISCO_MS: u64 = 1_000;
/// Lo que se espera a que aparezcan las demás funciones de un aparato.
const JUNTAR_NS: i64 = 700_000_000;

/// La conexión con el servicio de red que le da el programa que aloja el
/// servicio.
static RED: Mutex<Option<Canal>> = Mutex::new(None);

/// Antes de `servir`. Sin ella no hay datos, pero sí SIM, SMS y señal.
pub fn preparar(red: Canal) {
    *RED.tomar() = Some(red);
}

static MODULOS: Modulos = Modulos::nuevos();

enum Pedido {
    Dormir(Arc<Espera<()>>),
    Despertar(Arc<Espera<AlDespertar>>),
    Describir(Arc<Espera<String>>),
    Orden(String, Responder),
    /// El canal, si va limitado y la marca con que se le quita.
    Conectar(Canal, bool, Option<u32>),
    Revocar(u32),
    Almacen(Canal),
    /// Lo que había guardado.
    Leido(Result<Guardado, String>),
}

impl Pedido {
    fn sin_nadie(self) {
        match self {
            Pedido::Dormir(e) => e.dar(()),
            Pedido::Despertar(e) => e.dar(AlDespertar::default()),
            Pedido::Describir(e) => e.dar(String::from(APAGADO)),
            Pedido::Orden(_, r) => r.dar(APAGADO),
            // El programa ve su canal cerrado.
            Pedido::Conectar(..) | Pedido::Revocar(_) | Pedido::Almacen(_) | Pedido::Leido(_) => {}
        }
    }
}

struct Espera<T> {
    valor: Mutex<Option<T>>,
    aviso: Condvar,
}

impl<T> Espera<T> {
    fn nueva() -> Arc<Espera<T>> {
        Arc::new(Espera { valor: Mutex::new(None), aviso: Condvar::new() })
    }

    fn dar(&self, valor: T) {
        *self.valor.tomar() = Some(valor);
        self.aviso.avisar_todos();
    }

    fn obtener(&self, plazo_ms: u64) -> Option<T> {
        let plazo = plazo_en(Duracion::desde_ms(plazo_ms));
        let mut v = self.valor.tomar();
        loop {
            if let Some(x) = v.take() {
                return Some(x);
            }
            let (guarda, vencio) = self.aviso.esperar_hasta(v, plazo);
            v = guarda;
            if vencio {
                return v.take();
            }
        }
    }
}

/// `None` cuando el hilo terminó.
type Cola = Mutex<Option<VecDeque<Pedido>>>;

/// La familia, vista desde el servicio que la aloja.
struct Servicio {
    puerto: Puerto,
    cola: Arc<Cola>,
}

impl Servicio {
    fn pedir(&self, p: Pedido) {
        let sobra = match &mut *self.cola.tomar() {
            Some(c) => {
                c.push_back(p);
                None
            }
            None => Some(p),
        };
        if let Some(p) = sobra {
            return p.sin_nadie();
        }
        if let Err(e) = self.puerto.encolar_usuario(CLAVE_COLA, [0; 4]) {
            eprintln!("modem: no se pudo avisar a su hilo: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Hospedada for Servicio {
    /// Todo lo suyo llega a su propio puerto.
    fn atender(&mut self, _paquete: &Paquete) {}

    fn suspender(&mut self) {
        let e = Espera::nueva();
        self.pedir(Pedido::Dormir(Arc::clone(&e)));
        if e.obtener(PLAZO_ENERGIA_MS).is_none() {
            eprintln!("modem: no terminó de prepararse para dormir en {} s", PLAZO_ENERGIA_MS / 1000);
        }
    }

    fn reanudar(&mut self) -> AlDespertar {
        let e = Espera::nueva();
        self.pedir(Pedido::Despertar(Arc::clone(&e)));
        e.obtener(PLAZO_ENERGIA_MS).unwrap_or_else(|| {
            eprintln!("modem: sigue despertando después de {} s", PLAZO_ENERGIA_MS / 1000);
            AlDespertar { retomados: 0, fallidos: 1 }
        })
    }

    fn describir(&self) -> String {
        let e = Espera::nueva();
        self.pedir(Pedido::Describir(Arc::clone(&e)));
        e.obtener(PLAZO_ESTADO_MS).unwrap_or_else(|| String::from("ocupado con un módem: no contestó a tiempo"))
    }

    fn orden(&mut self, linea: &str, responder: Responder) {
        self.pedir(Pedido::Orden(String::from(linea), responder));
    }

    fn conectar(&mut self, canal: Canal) {
        self.pedir(Pedido::Conectar(canal, false, None));
    }

    fn conectar_con(&mut self, canal: Canal, limitada: bool, marca: Option<u32>) -> bool {
        self.pedir(Pedido::Conectar(canal, limitada, marca));
        true
    }

    fn revocar(&mut self, marca: u32) {
        self.pedir(Pedido::Revocar(marca));
    }

    fn almacen(&mut self, archivos: Canal) {
        self.pedir(Pedido::Almacen(archivos));
    }
}

pub(crate) fn crear(e: &mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo> {
    let puerto = Puerto::crear().con("PuertoCrear")?;
    let suyo = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto")?);
    let cola: Arc<Cola> = Arc::new(Mutex::new(Some(VecDeque::new())));
    let de_el = Arc::clone(&cola);
    let ajustes = Ajustes {
        servicio: "modem",
        que: "módem celular",
        base: 0,
        politica: Politica::CRECIENTE,
        gpio: e.lineas.clone(),
        vecino_propio: e.vecino_propio(),
        entregar: None,
    };
    let administrador = e.conectar()?;
    let catalogo = Arc::clone(&e.catalogo);
    let red = RED.tomar().take();
    let acpi = e
        .recursos
        .iter()
        .find(|(n, _)| n == crate::thunderbolt::RECURSO_ACPI)
        .and_then(|(_, r)| r.duplicar_igual().ok())
        .map(Recurso::desde_manija);
    hilo::lanzar("modem", move || {
        let codigo = match Gestor::nuevo(ajustes, &suyo, Some(administrador), Some(catalogo), &MODULOS) {
            Ok(gestor) => {
                let mut h = Hilo::nuevo(Nucleo::nuevo(suyo, gestor, red), Arc::clone(&de_el));
                h.nucleo.borrow_mut().modelo_smbios = acpi
                    .as_ref()
                    .and_then(|a| a.smbios().ok())
                    .and_then(|t| modem::fcc::modelo_de_smbios(&t).map(<[u8]>::to_vec));
                h.acpi = acpi;
                h.bucle()
            }
            Err(f) => {
                eprintln!("modem: no arrancó: al crear el gestor de aparatos: {}", f.nombre());
                -1
            }
        };
        // Lo que quedó en la cola no lo va a contestar nadie más.
        let quedaron = de_el.tomar().take();
        for p in quedaron.into_iter().flatten() {
            p.sin_nadie();
        }
        codigo
    })
    .con("al crear el hilo de los módems")?;
    Ok(Box::new(Servicio { puerto, cola }))
}

struct Hilo {
    nucleo: Rc<RefCell<Nucleo>>,
    aparatos: Vec<Aparato>,
    cola: Arc<Cola>,
    /// El número del próximo «modemN».
    siguiente: u32,
    clientes: Clientes,
    guardado: Rc<RefCell<Guardado>>,
    /// Órdenes y programas que esperan a lo leído.
    retenidos: Vec<Pedido>,
    en_espera: Vec<u64>,
    /// Para `_RST`: el recurso del ACPI y la función PCI de cada aparato PCI.
    acpi: Option<Recurso>,
    funciones: Vec<(u32, u64)>,
}

impl Hilo {
    fn nuevo(nucleo: Nucleo, cola: Arc<Cola>) -> Hilo {
        Hilo {
            nucleo: Rc::new(RefCell::new(nucleo)),
            aparatos: Vec::new(),
            cola,
            siguiente: 0,
            clientes: Clientes::default(),
            guardado: Rc::default(),
            retenidos: Vec::new(),
            en_espera: Vec::new(),
            acpi: None,
            funciones: Vec::new(),
        }
    }

    fn bucle(&mut self) -> i64 {
        {
            let mut n = self.nucleo.borrow_mut();
            let c = n.gestor.descubrir();
            n.cambios.extend(c);
        }
        loop {
            self.cambios();
            let plazo = self.aparatos.iter().filter(|a| self.presente(&a.ubicacion)).map(Aparato::proximo_plazo).min();
            let pendiente = {
                let n = self.nucleo.borrow();
                n.hay_pedidos || !n.clientes_listos.is_empty() || !n.cambios.is_empty() || !n.avisados.is_empty() || !n.reiniciados.is_empty() || !n.caidos.is_empty()
            };
            self.nucleo.borrow_mut().girar(if pendiente { 0 } else { plazo.unwrap_or(i64::MAX) });
            self.cambios();
            self.novedades();
            self.pedidos();
            let listos = core::mem::take(&mut self.nucleo.borrow_mut().clientes_listos);
            self.en_espera.extend(listos);
            if !self.guardado.borrow().cargando() {
                for clave in core::mem::take(&mut self.en_espera) {
                    self.clientes.atender(clave, &mut self.aparatos, &self.nucleo, &self.guardado);
                }
            }
            let ahora = monotonico();
            for i in 0..self.aparatos.len() {
                if self.presente(&self.aparatos[i].ubicacion) && self.aparatos[i].proximo_plazo() <= ahora {
                    self.aparatos[i].vencer();
                }
            }
        }
    }

    fn presente(&self, ubicacion: &str) -> bool {
        self.nucleo.borrow().partes.iter().any(|p| p.ubicacion == ubicacion)
    }

    fn cambios(&mut self) {
        loop {
            let c = self.nucleo.borrow_mut().cambios.pop_front();
            let Some(c) = c else { return };
            self.cambio(c);
        }
    }

    fn cambio(&mut self, c: Cambio<Modem>) {
        match c {
            Cambio::Nuevo(n) => {
                if n.entrada.es_pci() {
                    self.funciones.retain(|f| f.0 != n.id);
                    self.funciones.push((n.id, u64::from(n.entrada.direccion)));
                }
                let nombre = format!("modem-funcion{}", n.id);
                let mut nucleo = self.nucleo.borrow_mut();
                let c = nucleo.gestor.adoptar(&n, &nombre);
                nucleo.cambios.extend(c);
            }
            Cambio::Arrancado { id, controlador, notas } => {
                for t in notas {
                    eprintln!("modem: función {}: {}", id, t);
                }
                let ubicacion = controlador.ubicacion();
                let nombre = format!("modem-funcion{}", id);
                self.nucleo.borrow_mut().partes.push(Parte { id, nombre, ubicacion: ubicacion.clone(), ctl: controlador });
                let i = match self.aparatos.iter().position(|a| a.ubicacion == ubicacion) {
                    Some(i) => i,
                    None => {
                        let nombre = format!("modem{}", self.siguiente);
                        self.siguiente = self.siguiente.saturating_add(1);
                        self.aparatos.push(Aparato::nuevo(ubicacion, nombre, Rc::clone(&self.nucleo), Rc::clone(&self.guardado)));
                        self.aparatos.len() - 1
                    }
                };
                self.aparatos[i].aparece(JUNTAR_NS);
            }
            Cambio::Soltar { id } => {
                self.soltar(id);
                let mut n = self.nucleo.borrow_mut();
                let c = n.gestor.soltado(id);
                n.cambios.extend(c);
            }
            Cambio::Quitado { id } => self.soltar(id),
            Cambio::Nota { id, texto, .. } => {
                // Lo que urge ya lo escribió el gestor en la consola.
                let texto = match id {
                    Some(id) => format!("función {}: {}", id, texto),
                    None => texto,
                };
                self.nucleo.borrow_mut().anotar(texto);
            }
        }
    }

    /// Se va un controlador: su aparato se vuelve a abrir con lo que le quede.
    fn soltar(&mut self, id: u32) {
        let Some(ubicacion) = self.nucleo.borrow_mut().parte(id).map(|p| p.ubicacion.clone()) else { return };
        if let Some(a) = self.aparatos.iter_mut().find(|a| a.ubicacion == ubicacion) {
            a.abandonar();
        }
        let parte = {
            let mut n = self.nucleo.borrow_mut();
            let i = n.partes.iter().position(|p| p.id == id);
            i.map(|i| n.partes.remove(i))
        };
        // Fuera del préstamo: soltarlo puede tardar.
        drop(parte);
        if let Some(i) = self.aparatos.iter().position(|a| a.ubicacion == ubicacion) {
            if self.presente(&ubicacion) {
                self.aparatos[i].aparece(JUNTAR_NS);
            } else if self.aparatos[i].deseadas.is_empty() {
                self.aparatos.remove(i);
            } else {
                // Puede volver (reinicio del módem): se guarda lo pedido.
                self.aparatos[i].anotar(String::from("el módem ya no está; se reconectará si vuelve"));
            }
        }
    }

    fn novedades(&mut self) {
        let (ausentes, reiniciados, avisados, caidos) = {
            let mut n = self.nucleo.borrow_mut();
            let ausentes: Vec<u32> = n.partes.iter().filter(|p| p.ctl.ausente()).map(|p| p.id).collect();
            (ausentes, core::mem::take(&mut n.reiniciados), core::mem::take(&mut n.avisados), core::mem::take(&mut n.caidos))
        };
        for id in ausentes {
            let metodo = self.nucleo.borrow_mut().parte(id).and_then(|p| p.ctl.reinicio_fisico());
            self.soltar(id);
            // Ya sin dueño, y antes de que el gestor lo vuelva a pedir.
            if let Some(metodo) = metodo {
                self.reiniciar_fisico(id, metodo);
            }
            let mut n = self.nucleo.borrow_mut();
            let c = n.gestor.soltado(id);
            n.cambios.extend(c);
        }
        for a in &mut self.aparatos {
            if reiniciados.contains(&a.ubicacion) {
                a.anotar(String::from("el módem se reinició"));
                a.cerrar();
                a.aparece(JUNTAR_NS);
            } else if avisados.contains(&a.ubicacion) && a.principal.is_some() {
                a.eventos();
            }
        }
        for (ubicacion, sesion) in caidos {
            if let Some(a) = self.aparatos.iter_mut().find(|a| a.ubicacion == ubicacion) {
                a.caida(sesion);
            }
        }
    }

    fn reiniciar_fisico(&mut self, id: u32, metodo: &str) {
        let funcion = self.funciones.iter().find(|f| f.0 == id).map(|f| f.1);
        let r = match (&self.acpi, funcion) {
            (None, _) => Err(String::from("el servicio no tiene el recurso del ACPI")),
            (_, None) => Err(String::from("no es un aparato PCI")),
            (Some(a), Some(f)) => reinicio::evaluar(a, f, metodo),
        };
        match r {
            Ok(()) => eprintln!("modem: función {}: reiniciada con {}", id, metodo),
            Err(t) => eprintln!("modem: función {}: no se pudo reiniciar con {}: {}", id, metodo, t),
        }
    }

    /// Manda leer lo guardado; llega como `Pedido::Leido`.
    fn abrir_guardado(&mut self, archivos: Canal) -> Result<(), String> {
        let puerto = self.nucleo.borrow().puerto.duplicar_igual().map_err(|e| format!("duplicar el puerto: {} ({:?})", e.nombre(), e))?;
        let familia = Servicio { puerto: Puerto::desde_manija(puerto), cola: Arc::clone(&self.cola) };
        let archivos = archivos_cliente::Cliente::nuevo(archivos);
        self.guardado.borrow_mut().abrir(archivos, move |leido| familia.pedir(Pedido::Leido(leido)))
    }

    fn pedidos(&mut self) {
        self.nucleo.borrow_mut().hay_pedidos = false;
        loop {
            let p = self.cola.tomar().as_mut().and_then(VecDeque::pop_front);
            let Some(p) = p else { return };
            // Antes de saber lo guardado, una orden decidiría sobre nada.
            if matches!(p, Pedido::Orden(..)) && self.guardado.borrow().cargando() {
                self.retenidos.push(p);
                continue;
            }
            match p {
                Pedido::Dormir(e) => {
                    self.dormir();
                    if !self.guardado.borrow().terminar(PLAZO_DISCO_MS) {
                        eprintln!("modem: queda por guardar");
                    }
                    e.dar(());
                }
                Pedido::Despertar(e) => e.dar(self.despertar()),
                Pedido::Describir(e) => e.dar(ordenes::describir(&mut self.aparatos, &self.nucleo)),
                Pedido::Orden(linea, r) => {
                    // Solo se espera por lo que escriba esta orden.
                    self.guardado.borrow().despues(|_| {});
                    let texto = ordenes::ejecutar(&mut self.aparatos, &self.nucleo, &linea);
                    self.guardado.borrow().despues(move |fallo| match fallo {
                        None => r.dar(&texto),
                        Some(t) => r.fallar(nv::Error::Hardware, &format!("{}\nno se guardó: {}", texto, t)),
                    });
                }
                Pedido::Conectar(c, limitada, marca) => self.clientes.agregar(&self.nucleo.borrow().puerto, c, limitada, marca),
                Pedido::Revocar(marca) => self.clientes.revocar(&self.nucleo.borrow().puerto, marca),
                Pedido::Almacen(c) => {
                    if let Err(t) = self.abrir_guardado(c) {
                        eprintln!("modem: lo guardado no se usa: {}", t);
                    }
                }
                Pedido::Leido(leido) => {
                    let r = self.guardado.borrow_mut().estrenar(leido);
                    if let Err(t) = r {
                        eprintln!("modem: lo guardado no se usa: {}", t);
                    }
                    for a in &mut self.aparatos {
                        a.aplicar_guardado();
                    }
                    // Lo retenido vuelve delante, en su orden.
                    if let Some(c) = self.cola.tomar().as_mut() {
                        for p in core::mem::take(&mut self.retenidos).into_iter().rev() {
                            c.push_front(p);
                        }
                    }
                }
            }
        }
    }

    fn dormir(&mut self) {
        self.nucleo.borrow_mut().gestor.dormir();
        for a in &mut self.aparatos {
            a.suspender();
        }
        let mut n = self.nucleo.borrow_mut();
        for p in &mut n.partes {
            let despertar = self.aparatos.iter().any(|a| a.despertar && a.ubicacion == p.ubicacion);
            if despertar && let Err(e) = p.ctl.despertar_remoto(true) {
                eprintln!("modem: {}: no puede despertar al equipo: {}", p.nombre, e);
            }
            for t in p.ctl.suspender() {
                eprintln!("modem: {}: al dormir: {}", p.nombre, t);
            }
        }
        n.gestor.dormidos();
    }

    fn despertar(&mut self) -> AlDespertar {
        let mut cuenta = AlDespertar::default();
        let mut perdidos = Vec::new();
        {
            let mut n = self.nucleo.borrow_mut();
            n.gestor.despertar();
            for p in &mut n.partes {
                match p.ctl.reanudar() {
                    Ok(r) => {
                        cuenta.retomados = cuenta.retomados.saturating_add(u32::from(r.retomado));
                        for t in r.notas {
                            eprintln!("modem: {}: al despertar: {}", p.nombre, t);
                        }
                    }
                    Err(f) => {
                        eprintln!("modem: {}: no volvió al despertar: {}", p.nombre, f);
                        cuenta.fallidos = cuenta.fallidos.saturating_add(1);
                        perdidos.push(p.id);
                    }
                }
            }
        }
        for id in perdidos {
            self.soltar(id);
            let mut n = self.nucleo.borrow_mut();
            let c = n.gestor.soltado(id);
            n.cambios.extend(c);
        }
        for a in &mut self.aparatos {
            if self.nucleo.borrow().partes.iter().any(|p| p.ubicacion == a.ubicacion) {
                a.reanudar();
            }
        }
        cuenta
    }
}
