//! La cola de trabajos y los clientes, cada uno en su espacio de la gráfica.
//!
//! Los trabajos de un anillo terminan en el orden en que se mandaron. Cuando el
//! primero no termina a tiempo se recupera el motor y todos se vuelven a mandar:
//! delante podía haber trabajo de otra parte del manejador, así que un trabajo
//! es culpable cuando tropieza por segunda vez, o a la primera si su espacio dio
//! un fallo de memoria. Solo su cliente queda perdido.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::cuadro::{self, Cuadro, Sombreado, Uso};
use super::pm4::{self, Ordenes};
use super::recursos::Zona;
use super::sombreadores;
use super::rdna::TRAMO_ANILLO;
use super::{Grafica, escribir, estado, revisor};
use crate::interfaz::{Bufer, Clase, EspacioGpu, Falla, MemoriaVideo, Motor, R, Valla};

/// Direcciones que un cliente puede mapear. Lo de abajo es del dibujo: los
/// sombreadores incluidos y las órdenes ya revisadas.
pub use controlador::familias::video::{FIN_CLIENTE, INICIO_CLIENTE};
const LUGAR_INCLUIDOS: u64 = 0x10_0000;
const LUGAR_RANURAS: u64 = 0x20_0000;
/// Donde un cliente de RDNA 3 y 4 ve sus anillos de geometría.
const LUGAR_ANILLOS: u64 = 0x100_0000;
const PAGINA: u64 = 4096;

/// Cada ranura guarda las órdenes de un trabajo y detrás sus tablas.
const LARGO_ORDENES: usize = 96 * 1024;
const LARGO_TABLAS: usize = 128 * 1024;
const LARGO_RANURA: usize = LARGO_ORDENES + LARGO_TABLAS;
/// Trabajos que un cliente puede tener en curso a la vez.
const RANURAS: usize = 8;
const RANURAS_SERVICIO: usize = 4;
/// Palabras que caben en una orden de cliente, dejando sitio para el estado
/// limpio que va delante y el cierre.
pub const PALABRAS_MAXIMAS: usize = LARGO_ORDENES / 4 - 2048;

/// Lo que se espera a un trabajo cuando ya es el primero de su anillo.
const LIMITE_TRABAJO_US: u64 = 2_000_000;
/// Resultados que se recuerdan.
const RESULTADOS: usize = 256;

/// El propio servicio, que dibuja en el espacio del manejador.
const SERVICIO: u32 = 0;

#[derive(Clone, Debug)]
pub enum Estado {
    EnCurso,
    Terminado,
    Fallido(Falla),
}

struct Mapa {
    zona: Zona,
    escribir: bool,
    ejecutar: bool,
    /// Mantiene viva la memoria mientras la gráfica la alcance.
    _bufer: Rc<dyn Bufer>,
}

struct Ranura {
    bufer: Box<dyn Bufer>,
    /// Dirección en el espacio donde corren sus trabajos.
    direccion: u64,
    trabajo: Option<u64>,
}

struct Cliente {
    // Se suelta antes que la memoria que tiene mapeada.
    espacio: Option<Box<dyn EspacioGpu>>,
    /// Por donde sus vértices pasan los atributos en RDNA 3 y 4, y su dirección
    /// en ese espacio.
    anillos: Option<(Box<dyn Bufer>, u64)>,
    mapas: Vec<Mapa>,
    ranuras: Vec<Ranura>,
    perdido: Option<Falla>,
}

impl Cliente {
    fn vmid(&self) -> u32 {
        self.espacio.as_ref().map_or(0, |e| e.vmid())
    }

    fn anillos(&self) -> u64 {
        self.anillos.as_ref().map_or(0, |&(_, direccion)| direccion)
    }

    fn vivo(&self) -> R<()> {
        match &self.perdido {
            Some(f) => Err(Falla::nueva(format!("dibujo: el espacio del cliente ya no recibe trabajos: {}", f))),
            None => Ok(()),
        }
    }
}

struct EnVuelo {
    trabajo: u64,
    cliente: u32,
    motor: Motor,
    valla: Valla,
    ib: u64,
    palabras: u32,
    /// Ya se volvió a mandar una vez por ser el primero sin terminar.
    tropezo: bool,
}

pub struct Dibujo {
    clientes: BTreeMap<u32, Cliente>,
    /// En el orden en que se mandaron.
    en_vuelo: Vec<EnVuelo>,
    resultados: BTreeMap<u64, Option<Falla>>,
    /// Motores que no volvieron tras un cuelgue, con su causa.
    caidos: Vec<(Motor, Falla)>,
    /// Clientes cerrados con un motor caído: lo que corría puede seguir tocando
    /// su memoria, así que no se suelta hasta que el motor vuelva.
    retenidos: Vec<Cliente>,
    incluidos: Rc<dyn Bufer>,
    forma: estado::Forma,
    siguiente_trabajo: u64,
    siguiente_cliente: u32,
}

fn ranuras(mem: &dyn MemoriaVideo, cuantas: usize) -> R<Vec<Ranura>> {
    (0..cuantas)
        .map(|_| {
            let bufer = mem.reservar(Clase::Video, LARGO_RANURA, PAGINA as usize)?;
            Ok(Ranura { direccion: bufer.direccion(), bufer, trabajo: None })
        })
        .collect()
}

fn anillos(mem: &dyn MemoriaVideo, forma: &estado::Forma) -> R<Option<Box<dyn Bufer>>> {
    let largo = forma.rdna.map_or(0, |r| r.largo_anillos());
    if largo == 0 {
        return Ok(None);
    }
    mem.reservar(Clase::Video, largo as usize, TRAMO_ANILLO as usize).map(Some)
}

fn comprobar_usos(usos: &[Uso], zonas: &[(Zona, bool, bool)]) -> R<()> {
    for u in usos {
        let bien = zonas.iter().any(|(z, escribir, ejecutar)| z.contiene(&u.zona) && (*escribir || !u.escribe) && (*ejecutar || !u.ejecuta));
        if !bien {
            return Err(Falla::nueva(format!(
                "dibujo: {} ({:#x}, {} bytes{}{}) no está entero en una memoria entregada con ese permiso",
                u.que,
                u.zona.direccion,
                u.zona.largo,
                if u.escribe { ", se escribe" } else { "" },
                if u.ejecuta { ", se ejecuta" } else { "" }
            )));
        }
    }
    Ok(())
}

impl Dibujo {
    pub fn nuevo(gpu: &dyn Grafica, mem: &dyn MemoriaVideo) -> R<Dibujo> {
        if gpu.anillo(Motor::Graficos).is_none() {
            return Err(Falla::nueva("dibujo: el anillo de gráficos no está en marcha"));
        }
        let forma = gpu.forma()?;
        let anillos = anillos(mem, &forma)?.map(|b| {
            let direccion = b.direccion();
            (b, direccion)
        });
        let servicio = Cliente { espacio: None, anillos, mapas: Vec::new(), ranuras: ranuras(mem, RANURAS_SERVICIO)?, perdido: None };
        Ok(Dibujo {
            clientes: BTreeMap::from([(SERVICIO, servicio)]),
            en_vuelo: Vec::new(),
            resultados: BTreeMap::new(),
            caidos: Vec::new(),
            retenidos: Vec::new(),
            incluidos: Rc::from(sombreadores::cargar(mem, forma)?),
            forma,
            siguiente_trabajo: 1,
            siguiente_cliente: SERVICIO + 1,
        })
    }

    /// Dibuja un cuadro del propio servicio. Todo lo que usa tiene que estar en
    /// `memorias`, que tienen que seguir vivas hasta que el trabajo termine. Los
    /// sombreadores propios no se aceptan: correrían en el espacio del manejador,
    /// que alcanza toda la memoria de la gráfica.
    pub fn dibujar(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo, cuadro: &Cuadro, memorias: &[&dyn Bufer]) -> R<u64> {
        if cuadro.dibujos.iter().any(|d| matches!(d.sombreado, Sombreado::Propios(_))) {
            return Err(Falla::nueva("dibujo: los sombreadores propios solo corren en el espacio de un cliente"));
        }
        let zonas: Vec<_> = memorias.iter().map(|b| (Zona::nueva(b.direccion(), b.largo() as u64), true, false)).collect();
        comprobar_usos(&cuadro::usos(cuadro)?, &zonas)?;
        let incluidos = self.incluidos.direccion();
        self.mandar_cuadro(gpu, mem, SERVICIO, cuadro, incluidos)
    }

    /// Abre un cliente con un espacio vacío y devuelve su número.
    pub fn abrir(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo) -> R<u32> {
        let mut ranuras = ranuras(mem, RANURAS)?;
        let anillos = anillos(mem, &self.forma)?;
        let espacio = gpu.espacio_nuevo()?;
        // Fallos del dueño anterior de este VMID.
        gpu.fallos_de(espacio.vmid());
        espacio.mapear(LUGAR_INCLUIDOS, &*self.incluidos, false, true)?;
        for (n, r) in ranuras.iter_mut().enumerate() {
            r.direccion = LUGAR_RANURAS + (n * LARGO_RANURA) as u64;
            // Solo lectura: lo revisado no se cambia desde un sombreador. Con
            // ejecución: el CP pide las órdenes con ese permiso (E-205).
            espacio.mapear(r.direccion, &*r.bufer, false, true)?;
        }
        if let Some(a) = &anillos {
            espacio.mapear(LUGAR_ANILLOS, &**a, true, false)?;
        }
        let anillos = anillos.map(|a| (a, LUGAR_ANILLOS));
        let id = self.siguiente_cliente;
        self.siguiente_cliente += 1;
        self.clientes.insert(id, Cliente { espacio: Some(espacio), anillos, mapas: Vec::new(), ranuras, perdido: None });
        Ok(id)
    }

    pub fn forma(&self) -> estado::Forma {
        self.forma
    }

    fn cliente(&mut self, id: u32) -> R<&mut Cliente> {
        match self.clientes.get_mut(&id) {
            Some(c) if id != SERVICIO => Ok(c),
            _ => Err(Falla::nueva(format!("dibujo: no hay cliente {}", id))),
        }
    }

    /// Mapea `bufer` entero en el espacio del cliente.
    pub fn mapear(&mut self, id: u32, direccion: u64, bufer: Rc<dyn Bufer>, escribir: bool, ejecutar: bool) -> R<()> {
        let c = self.cliente(id)?;
        c.vivo()?;
        let zona = Zona::nueva(direccion, (bufer.largo() as u64).next_multiple_of(PAGINA));
        if direccion % PAGINA != 0 || direccion < INICIO_CLIENTE || zona.fin().is_none_or(|f| f > FIN_CLIENTE) || zona.largo == 0 {
            return Err(Falla::nueva(format!(
                "dibujo: {:x?} no va alineada a página entre {:#x} y {:#x}",
                zona, INICIO_CLIENTE, FIN_CLIENTE
            )));
        }
        if let Some(m) = c.mapas.iter().find(|m| m.zona.cruza(&zona)) {
            return Err(Falla::nueva(format!("dibujo: {:x?} se cruza con lo ya mapeado en {:x?}", zona, m.zona)));
        }
        if let Some(e) = &c.espacio {
            e.mapear(direccion, &*bufer, escribir, ejecutar)?;
        }
        c.mapas.push(Mapa { zona, escribir, ejecutar, _bufer: bufer });
        Ok(())
    }

    /// Quita lo mapeado en `direccion`, cuando terminen los trabajos del cliente.
    pub fn desmapear(&mut self, gpu: &dyn Grafica, id: u32, direccion: u64) -> R<()> {
        self.cliente(id)?;
        self.vaciar(gpu, id);
        self.con_motores_en_pie()?;
        let c = self.cliente(id)?;
        let Some(n) = c.mapas.iter().position(|m| m.zona.direccion == direccion) else {
            return Err(Falla::nueva(format!("dibujo: el cliente {} no tiene nada mapeado en {:#x}", id, direccion)));
        };
        if let Some(e) = &c.espacio {
            e.desmapear(direccion, c.mapas[n].zona.largo)?;
        }
        c.mapas.remove(n);
        Ok(())
    }

    fn con_motores_en_pie(&self) -> R<()> {
        match self.caidos.first() {
            Some((m, f)) => Err(Falla::nueva(format!("dibujo: el motor {:?} está caído y puede seguir usando la memoria: {}", m, f))),
            None => Ok(()),
        }
    }

    /// Cierra un cliente cuando terminen sus trabajos y suelta su espacio.
    pub fn cerrar(&mut self, gpu: &dyn Grafica, id: u32) -> R<()> {
        self.cliente(id)?;
        self.vaciar(gpu, id);
        if let Some(c) = self.clientes.remove(&id)
            && !self.caidos.is_empty()
        {
            self.retenidos.push(c);
        }
        Ok(())
    }

    /// Dibuja un cuadro en el espacio de un cliente, con direcciones de ese
    /// espacio.
    pub fn dibujar_cliente(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo, id: u32, cuadro: &Cuadro) -> R<u64> {
        let c = self.cliente(id)?;
        c.vivo()?;
        let zonas: Vec<_> = c.mapas.iter().map(|m| (m.zona, m.escribir, m.ejecutar)).collect();
        comprobar_usos(&cuadro::usos(cuadro)?, &zonas)?;
        self.mandar_cuadro(gpu, mem, id, cuadro, LUGAR_INCLUIDOS)
    }

    /// Manda órdenes en crudo de un cliente. Se revisan y se copian: el cliente
    /// ya no las puede cambiar. En gráficos y cómputo parten de estado limpio.
    pub fn ordenar(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo, id: u32, motor: Motor, palabras: &[u32]) -> R<u64> {
        let c = self.cliente(id)?;
        c.vivo()?;
        let anillos = c.anillos();
        if palabras.len() > PALABRAS_MAXIMAS {
            return Err(Falla::nueva(format!("dibujo: {} palabras en una orden y caben {}", palabras.len(), PALABRAS_MAXIMAS)));
        }
        // Se revisa la copia: el original puede estar en memoria del cliente.
        let palabras = palabras.to_vec();
        revisor::revisar(motor, &palabras, self.forma.rdna.as_ref())?;
        let mut o = Ordenes::nueva();
        match motor {
            Motor::Graficos => {
                estado::limpiar_graficos(&mut o, self.forma, anillos);
                o.palabras.extend_from_slice(&palabras);
                estado::cerrar_graficos(&mut o, self.forma);
            }
            Motor::Computo => {
                estado::limpiar_computo(&mut o, self.forma);
                o.palabras.extend_from_slice(&palabras);
                estado::cerrar_computo(&mut o);
            }
            Motor::Copias => {
                o.palabras.extend_from_slice(&palabras);
                // El cero es la orden vacía del motor de copias.
                o.palabras.resize(palabras.len().next_multiple_of(pm4::MULTIPLO), 0);
            }
        }
        let n = self.apartar(gpu, id)?;
        self.mandar(gpu, mem, id, n, motor, &o.palabras, &[])
    }

    fn mandar_cuadro(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo, id: u32, cuadro: &Cuadro, incluidos: u64) -> R<u64> {
        let n = self.apartar(gpu, id)?;
        let c = &self.clientes[&id];
        let tablas = c.ranuras[n].direccion + LARGO_ORDENES as u64;
        let c = cuadro::componer(cuadro, self.forma, incluidos, tablas, c.anillos())?;
        self.mandar(gpu, mem, id, n, Motor::Graficos, &c.ordenes, &c.tablas)
    }

    /// Una ranura libre del cliente; si están todas ocupadas, espera a su
    /// trabajo más viejo.
    fn apartar(&mut self, gpu: &dyn Grafica, id: u32) -> R<usize> {
        self.atender(gpu);
        loop {
            let c = self.clientes.get(&id).ok_or_else(|| Falla::nueva(format!("dibujo: no hay cliente {}", id)))?;
            c.vivo()?;
            if let Some(n) = c.ranuras.iter().position(|r| r.trabajo.is_none()) {
                return Ok(n);
            }
            match self.en_vuelo.iter().find(|e| e.cliente == id).map(|e| e.trabajo) {
                // Su fallo queda en su resultado; aquí solo hace falta el sitio.
                Some(t) => drop(self.esperar(gpu, t)),
                None => return Err(Falla::nueva(format!("dibujo: el cliente {} tiene ranuras ocupadas sin trabajos en curso", id))),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mandar(&mut self, gpu: &dyn Grafica, mem: &dyn MemoriaVideo, id: u32, n: usize, motor: Motor, ordenes: &[u32], tablas: &[u32]) -> R<u64> {
        if let Some((_, f)) = self.caidos.iter().find(|(m, _)| *m == motor) {
            return Err(Falla::nueva(format!("dibujo: el motor {:?} está caído: {}", motor, f)));
        }
        if ordenes.len() * 4 > LARGO_ORDENES || tablas.len() * 4 > LARGO_TABLAS {
            return Err(Falla::nueva(format!(
                "dibujo: el trabajo ocupa {} palabras de órdenes y {} de tablas; caben {} y {}",
                ordenes.len(),
                tablas.len(),
                LARGO_ORDENES / 4,
                LARGO_TABLAS / 4
            )));
        }
        let anillo = gpu.anillo(motor).ok_or_else(|| Falla::nueva(format!("dibujo: el anillo de {:?} no está en marcha", motor)))?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| Falla::nueva(format!("dibujo: no hay cliente {}", id)))?;
        let vmid = c.vmid();
        let r = &mut c.ranuras[n];
        escribir(&*r.bufer, 0, ordenes)?;
        escribir(&*r.bufer, LARGO_ORDENES, tablas)?;
        mem.vaciar_hdp();
        let palabras = ordenes.len() as u32;
        let valla = anillo.enviar(r.direccion, palabras, vmid)?;
        let trabajo = self.siguiente_trabajo;
        self.siguiente_trabajo += 1;
        r.trabajo = Some(trabajo);
        self.en_vuelo.push(EnVuelo { trabajo, cliente: id, motor, valla, ib: r.direccion, palabras, tropezo: false });
        Ok(trabajo)
    }

    /// Recoge lo que ya terminó, sin esperar.
    pub fn atender(&mut self, gpu: &dyn Grafica) {
        for motor in [Motor::Graficos, Motor::Computo, Motor::Copias] {
            while let Some(n) = self.primero(motor) {
                let valla = self.en_vuelo[n].valla;
                match gpu.anillo(motor) {
                    None => self.caer(motor, Falla::nueva("su anillo dejó de estar en marcha")),
                    Some(a) if !a.terminada(valla) => break,
                    // Terminada: sin plazo, solo dice si se perdió.
                    Some(a) => match a.esperar(valla, 0) {
                        Ok(()) => self.terminar(gpu, n),
                        Err(f) => self.tropezar(gpu, n, f, false),
                    },
                }
            }
        }
    }

    /// El trabajo más viejo de un motor.
    fn primero(&self, motor: Motor) -> Option<usize> {
        self.en_vuelo.iter().position(|e| e.motor == motor)
    }

    /// Cómo va un trabajo, sin esperar.
    pub fn estado(&mut self, gpu: &dyn Grafica, trabajo: u64) -> R<Estado> {
        self.atender(gpu);
        if self.en_vuelo.iter().any(|e| e.trabajo == trabajo) {
            return Ok(Estado::EnCurso);
        }
        match self.resultados.get(&trabajo) {
            Some(None) => Ok(Estado::Terminado),
            Some(Some(f)) => Ok(Estado::Fallido(f.clone())),
            None => Err(Falla::nueva(format!("dibujo: no se conoce el trabajo {} (se recuerdan los últimos {})", trabajo, RESULTADOS))),
        }
    }

    /// Espera a que un trabajo termine. Antes esperan su turno los que van
    /// delante en su anillo, cada uno con su límite: un trabajo que se cuelga se
    /// descubre aquí, sea de quien sea, y solo lo paga su cliente.
    pub fn esperar(&mut self, gpu: &dyn Grafica, trabajo: u64) -> R<()> {
        loop {
            self.atender(gpu);
            let Some(motor) = self.en_vuelo.iter().find(|e| e.trabajo == trabajo).map(|e| e.motor) else { break };
            let (Some(n), Some(anillo)) = (self.primero(motor), gpu.anillo(motor)) else { continue };
            let valla = self.en_vuelo[n].valla;
            // Si terminó, bien o perdido, lo recoge `atender`.
            if let Err(f) = anillo.esperar(valla, LIMITE_TRABAJO_US)
                && !anillo.terminada(valla)
            {
                self.tropezar(gpu, n, f, true);
            }
        }
        match self.estado(gpu, trabajo)? {
            Estado::Fallido(f) => Err(f),
            _ => Ok(()),
        }
    }

    /// Espera a todos los trabajos de un cliente; sus fallos quedan anotados.
    fn vaciar(&mut self, gpu: &dyn Grafica, id: u32) {
        while let Some(t) = self.en_vuelo.iter().find(|e| e.cliente == id).map(|e| e.trabajo) {
            drop(self.esperar(gpu, t));
        }
    }

    fn anotar(&mut self, e: &EnVuelo, falla: Option<Falla>) {
        if let Some(r) = self.clientes.get_mut(&e.cliente).and_then(|c| c.ranuras.iter_mut().find(|r| r.trabajo == Some(e.trabajo))) {
            r.trabajo = None;
        }
        self.resultados.insert(e.trabajo, falla);
        while self.resultados.len() > RESULTADOS {
            self.resultados.pop_first();
        }
    }

    /// Da por perdido al cliente de un trabajo, con todo lo que se sabe. El
    /// servicio no se pierde: falla solo el trabajo.
    fn condenar(&mut self, e: &EnVuelo, causa: String) -> Falla {
        let mut texto = format!("trabajo {} del cliente {} en {:?}: {}; órdenes en {:#x}, {} palabras", e.trabajo, e.cliente, e.motor, causa, e.ib, e.palabras);
        if let Some(c) = self.clientes.get_mut(&e.cliente) {
            let _ = write!(texto, ", VMID {}", c.vmid());
            let falla = Falla::nueva(texto);
            if e.cliente != SERVICIO && c.perdido.is_none() {
                c.perdido = Some(falla.clone());
            }
            return falla;
        }
        Falla::nueva(texto)
    }

    /// Fallos de memoria del espacio de un cliente, juntos en un texto. El
    /// servicio corre en el espacio del manejador, que comparte con otros.
    fn fallos(&self, gpu: &dyn Grafica, cliente: u32) -> Option<String> {
        let vmid = self.clientes.get(&cliente).filter(|_| cliente != SERVICIO)?.vmid();
        let todos = gpu.fallos_de(vmid);
        if todos.is_empty() { None } else { Some(todos.join("; ")) }
    }

    fn perdido(&self, cliente: u32) -> Option<Falla> {
        self.clientes.get(&cliente).and_then(|c| c.perdido.clone())
    }

    /// El trabajo `n` de la cola terminó. Un fallo de memoria no detiene el
    /// anillo (el acceso se descarta), así que se pregunta por él aquí. Uno que se
    /// anote después de la valla cae en el siguiente trabajo del mismo cliente.
    fn terminar(&mut self, gpu: &dyn Grafica, n: usize) {
        let e = self.en_vuelo.remove(n);
        let resultado = match self.fallos(gpu, e.cliente) {
            Some(causa) => Some(self.condenar(&e, causa)),
            None => self.perdido(e.cliente),
        };
        self.anotar(&e, resultado);
    }

    /// El trabajo `n`, primero de su motor, no terminó (`colgado`) o se perdió
    /// porque otro recuperó el motor.
    fn tropezar(&mut self, gpu: &dyn Grafica, n: usize, falla: Falla, colgado: bool) {
        let motor = self.en_vuelo[n].motor;
        let mut causa = format!("no terminó: {}", falla);
        if let Some(f) = self.fallos(gpu, self.en_vuelo[n].cliente) {
            let _ = write!(causa, "; {}", f);
            self.en_vuelo[n].tropezo = true;
        }
        let recuperado = if colgado { gpu.recuperar(motor) } else { Ok(String::from("el motor ya se había recuperado")) };
        let _ = match &recuperado {
            Ok(t) => write!(causa, "; {}", t),
            Err(f) => write!(causa, "; y el motor no volvió: {}", f),
        };
        if self.en_vuelo[n].tropezo {
            let e = self.en_vuelo.remove(n);
            let f = self.condenar(&e, causa);
            self.anotar(&e, Some(f));
        } else {
            self.en_vuelo[n].tropezo = true;
        }
        match recuperado {
            Ok(_) => self.repetir(gpu, motor),
            Err(f) => self.caer(motor, f),
        }
    }

    /// Vuelve a mandar, en su orden, todo lo de un motor recién recuperado.
    fn repetir(&mut self, gpu: &dyn Grafica, motor: Motor) {
        for mut e in self.en_vuelo.extract_if(.., |e| e.motor == motor).collect::<Vec<_>>() {
            if let Some(f) = self.perdido(e.cliente) {
                self.anotar(&e, Some(f));
                continue;
            }
            let vmid = self.clientes.get(&e.cliente).map_or(0, |c| c.vmid());
            let otra = match gpu.anillo(motor) {
                Some(a) => a.enviar(e.ib, e.palabras, vmid),
                None => Err(Falla::nueva("su anillo no volvió")),
            };
            match otra {
                Ok(v) => {
                    e.valla = v;
                    self.en_vuelo.push(e);
                }
                Err(f) => {
                    let t = format!("trabajo {}: no se pudo volver a mandar tras recuperar el motor {:?}: {}", e.trabajo, motor, f);
                    self.anotar(&e, Some(Falla::nueva(t)));
                }
            }
        }
    }

    /// Un motor que no volvió: fallan sus trabajos, sin culpar a sus clientes, y
    /// no recibe más.
    fn caer(&mut self, motor: Motor, causa: Falla) {
        for e in self.en_vuelo.extract_if(.., |e| e.motor == motor).collect::<Vec<_>>() {
            self.anotar(&e, Some(Falla::nueva(format!("trabajo {}: el motor {:?} está caído: {}", e.trabajo, motor, causa))));
        }
        self.caidos.push((motor, causa));
    }

    /// La gráfica se inició de nuevo: los motores caídos vuelven a contar y se
    /// suelta la memoria que se retenía por ellos.
    pub fn motores_repuestos(&mut self) {
        self.caidos.clear();
        self.retenidos.clear();
    }

    pub fn informe(&self) -> String {
        let mut s = format!("dibujo: {} trabajos mandados, {} en curso\n", self.siguiente_trabajo - 1, self.en_vuelo.len());
        for (m, f) in &self.caidos {
            let _ = writeln!(s, "  motor {:?} caído: {}", m, f);
        }
        for (id, c) in &self.clientes {
            let ocupadas = c.ranuras.iter().filter(|r| r.trabajo.is_some()).count();
            let bytes: u64 = c.mapas.iter().map(|m| m.zona.largo).sum();
            let quien = if *id == SERVICIO { String::from("servicio") } else { format!("cliente {}", id) };
            let _ = writeln!(s, "  {}: VMID {}, {} mapas ({} KiB), {} de {} ranuras ocupadas", quien, c.vmid(), c.mapas.len(), bytes / 1024, ocupadas, c.ranuras.len());
            if let Some(f) = &c.perdido {
                let _ = writeln!(s, "    perdido: {}", f);
            }
        }
        if !self.retenidos.is_empty() {
            let _ = writeln!(s, "  {} clientes cerrados con memoria retenida", self.retenidos.len());
        }
        s
    }
}
