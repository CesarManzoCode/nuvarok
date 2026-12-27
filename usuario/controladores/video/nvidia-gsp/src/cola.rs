//! Los canales con que los motores reciben órdenes: qué motores hay, el anillo
//! de cada canal y las marcas con que se sabe hasta dónde llegó.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use controlador::pci::dma::{Coherente, Tramo, barrera};
use controlador::{Causa, Fallo, espera};

use crate::chip::Generacion;
use crate::datos::Datos;
use crate::memoria::{BuferVideo, PAGINA, Video};
use crate::mmu::{Clase, Espacio, Permisos};
use crate::rm::{Cliente, Rm};

/// Los canales que admite el planificador; el primero es del RM.
const CANALES: u32 = 2048;
const RESERVADOS: u32 = 1;
/// Los que comparten una página de punteros.
const POR_PAGINA: u32 = 8;

/// El objeto de un canal lleva su número.
const CANAL: u32 = 0xf1f0_0000;

/// La página de registros con el timbre.
const TIMBRE: usize = 0x3_0090;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Graficos,
    Copia,
    Decodificador,
    Codificador,
}

/// Un motor con su lista de canales.
#[derive(Clone, Copy, Debug)]
pub struct Motor {
    pub tipo: Tipo,
    pub numero: u32,
    /// Cómo lo llama el RM en los objetos (`NV2080_ENGINE_TYPE`).
    pub nombre: u32,
    pub lista: u32,
    /// Cómo lo llama el RM por dentro.
    interno: u32,
}

pub struct Motores {
    pub todos: Vec<Motor>,
    /// Lo que un motor guarda de un canal que falló.
    fallos: usize,
    usados: RefCell<BTreeSet<u32>>,
}

impl Motores {
    pub fn leer(rm: &Rm) -> Result<Motores, Fallo> {
        const LARGO: usize = 0xc8c;
        let mut todos: Vec<Motor> = Vec::new();
        let mut desde = 0;
        // La tabla llega de a 32.
        for _ in 0..8 {
            let d = rm.interno(0x2080_1112, &Datos::nuevos(LARGO).con(&[(0, desde)])).map_err(|f| f.en("la tabla de motores"))?;
            let cuantas = d.n32(4).min(32);
            for n in 0..cuantas as usize {
                let e = 0xc + n * 0x64;
                let (cual, lista) = (d.n32(e + 2 * 4), d.n32(e + 3 * 4));
                let (tipo, numero, nombre) = match cual {
                    1 => (Tipo::Graficos, 0, 1),
                    0x09..=0x1c => {
                        let n = cual - 9;
                        (Tipo::Copia, n, if n < 10 { 9 + n } else { 0x34 + n - 10 })
                    }
                    0x1d..=0x24 => (Tipo::Decodificador, cual - 0x1d, 0x13 + cual - 0x1d),
                    0x25..=0x27 => (Tipo::Codificador, cual - 0x25, 0x1b + cual - 0x25),
                    0x28 => (Tipo::Codificador, 3, 0x3f),
                    _ => continue,
                };
                todos.push(Motor { tipo, numero, nombre, lista, interno: d.n32(e) });
            }
            desde += cuantas;
            if d.n8(8) == 0 || cuantas == 0 {
                break;
            }
        }
        // Un motor de copia de los gráficos sin gráficos en su lista no copia.
        let de_graficos = if rm.b.chip.generacion >= Generacion::Gb20x { rm.b.r.leer32(0x10_40d8) & 0x3ff } else { 0 };
        let listas: Vec<u32> = todos.iter().filter(|m| m.tipo == Tipo::Graficos).map(|m| m.lista).collect();
        todos.retain(|m| m.tipo != Tipo::Copia || m.numero >= 32 || de_graficos >> m.numero & 1 == 0 || listas.contains(&m.lista));
        let fallos = rm.interno(0x2080_2a08, &Datos::nuevos(4)).map_err(|f| f.en("lo que guarda un motor de copia"))?.n32(0) as usize;
        if fallos > 16 << 20 {
            return Err(Fallo::protocolo(format!("el RM pide {} bytes por canal para sus fallos", fallos)));
        }
        Ok(Motores { todos, fallos: fallos.next_multiple_of(PAGINA as usize), usados: RefCell::new(BTreeSet::new()) })
    }

    pub fn primero(&self, tipo: Tipo) -> Option<Motor> {
        self.todos.iter().copied().find(|m| m.tipo == tipo)
    }

    /// El de turno entre los de un tipo.
    pub fn por_turno(&self, tipo: Tipo, turno: u32) -> Option<Motor> {
        let cuantos = self.todos.iter().filter(|m| m.tipo == tipo).count();
        self.todos.iter().copied().filter(|m| m.tipo == tipo).nth(turno as usize % cuantos.max(1))
    }

    /// Lo que un motor de video guarda por canal al cambiar de uno a otro.
    pub fn guardado(&self, rm: &Rm, motor: &Motor) -> Result<u64, Fallo> {
        const CUANTOS: usize = 0x40;
        let d = rm.interno(0x2080_01b0, &Datos::nuevos(4 + CUANTOS * 0x14)).map_err(|f| f.en("lo que guardan los motores de video"))?;
        let cuantos = (d.n32(0) as usize).min(CUANTOS);
        let suyo = (0..cuantos).map(|n| 4 + n * 0x14).find(|e| d.n32(*e) == motor.interno).map(|e| u64::from(d.n32(e + 8)));
        match suyo {
            Some(n) if n != 0 && n <= 16 << 20 => Ok(n),
            n => Err(Fallo::protocolo(format!("el RM no dice bien cuánto guarda el motor {:?} {}: {:?}", motor.tipo, motor.numero, n))),
        }
    }

    /// El motor de copia que atiende dentro de la lista de los gráficos.
    pub fn copia_de(&self, lista: u32) -> Option<Motor> {
        self.todos.iter().copied().find(|m| m.tipo == Tipo::Copia && m.lista == lista)
    }

    /// Un motor de copia que anda aparte de los gráficos.
    pub fn copia_suelta(&self) -> Option<Motor> {
        let graficos = self.primero(Tipo::Graficos).map(|m| m.lista);
        self.todos.iter().copied().find(|m| m.tipo == Tipo::Copia && Some(m.lista) != graficos)
    }

    fn tomar_numero(&self) -> Result<u32, Fallo> {
        let mut usados = self.usados.borrow_mut();
        let n = (RESERVADOS..CANALES).find(|n| !usados.contains(n)).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan canales"))?;
        usados.insert(n);
        Ok(n)
    }

    pub fn describir(&self) -> String {
        let v: Vec<String> = self.todos.iter().map(|m| format!("{:?} {} (lista {})", m.tipo, m.numero, m.lista)).collect();
        format!("motores: {}", v.join(", "))
    }
}

/// El número de un canal, que vuelve al soltarlo.
struct Numero {
    motores: Rc<Motores>,
    n: u32,
}

impl Drop for Numero {
    fn drop(&mut self) {
        self.motores.usados.borrow_mut().remove(&self.n);
    }
}

const ENTRADAS: usize = 512;
/// Dónde va cada cosa en la memoria del canal, que ve igual el motor.
const ORDENES: usize = 0x2000;
const LARGO_ORDENES: usize = 0x3_e000;
const MARCAS: usize = 0x1000;
/// Lo que ocupa un canal en su espacio de direcciones.
pub const LARGO_CANAL: u64 = 0x4_0000;

/// Lo más largo que se manda de una vez, en palabras.
pub const PALABRAS_MAXIMAS: usize = LARGO_ORDENES / 8;

/// El espacio de un canal; lo comparten los canales de un mismo dueño.
pub type Compartido = Rc<RefCell<Espacio>>;

pub struct Canal {
    pub espacio: Compartido,
    cliente: Rc<Cliente>,
    numero: Numero,
    pub motor: Motor,
    timbre: u32,
    va: u64,
    memoria: Coherente,
    punteros: BuferVideo,
    _instancia: BuferVideo,
    _fallos: Option<Coherente>,
    /// Entrada del anillo que sigue, y byte de órdenes que sigue.
    entrada: Cell<usize>,
    lugar: Cell<usize>,
    /// Lo mandado que todavía no se vio terminar: marca y byte donde empieza.
    mandado: RefCell<VecDeque<(u64, usize)>>,
    marca: Cell<u64>,
    caido: RefCell<Option<Fallo>>,
}

/// Cómo es un canal.
pub struct Pedido {
    pub motor: Motor,
    /// Dónde va en el espacio; `None` no le pone anillo: solo sirve para que el
    /// RM prepare algo con él.
    pub va: Option<u64>,
    /// Puede usar memoria privada: solo para lo del propio módulo.
    pub privado: bool,
}

/// Lo que el RM necesita saber de un canal.
struct Ficha<'a> {
    motor: &'a Motor,
    numero: u32,
    instancia: u64,
    punteros: u64,
    fallos: Option<(u64, u64)>,
    anillo: (u64, u32),
    privado: bool,
}

fn crear_objeto(c: &Cliente, clase: u32, d: &Ficha) -> Result<u32, Fallo> {
    let objeto = CANAL | d.numero;
    let mut p = Datos::nuevos(0x170);
    p.p64(0x08, d.anillo.0);
    p.p32(0x10, d.anillo.1);
    // En qué lugar de su página de punteros está, y cuál es la página. Los que
    // no son del módulo no usan direcciones físicas con el motor de copia.
    let banderas = (d.numero % POR_PAGINA) << 8 | (d.numero / POR_PAGINA) << 12 | 1 << 21;
    p.p32(0x14, banderas | if d.privado { 1 << 5 } else { 1 << 7 });
    p.p32(0x1c, Espacio::OBJETO);
    p.p32(0x80, d.motor.nombre);
    let mut memoria = |en: usize, base: u64, largo: u64, donde: u32, cache: u32| {
        p.p64(en, base);
        p.p64(en + 8, largo);
        p.p32(en + 0x10, donde);
        p.p32(en + 0x14, cache);
    };
    memoria(0x90, d.instancia, PAGINA, 2, 1);
    memoria(0xa8, d.punteros, 0x200, 2, 1);
    memoria(0xc0, d.instancia, 0x200, 2, 1);
    if let Some((bus, largo)) = d.fallos {
        memoria(0xd8, bus, largo, 1, 0);
    }
    // Sin avisos de error aparte: llegan por la cola del GSP.
    p.p32(0xf4, u32::from(d.privado) | 1 << 2 | 1 << 4);
    c.crear(Cliente::APARATO, objeto, clase, &p).map_err(|f| f.en(&format!("el canal {} de {:?}", d.numero, d.motor.tipo)))?;
    Ok(objeto)
}

impl Canal {
    pub fn nuevo(rm: &Rc<Rm>, video: &Rc<Video>, motores: &Rc<Motores>, espacio: &Compartido, pedido: &Pedido) -> Result<Canal, Fallo> {
        let numero = Numero { motores: motores.clone(), n: motores.tomar_numero()? };
        let n = numero.n;
        let instancia = video.reservar(PAGINA, PAGINA)?;
        let punteros = video.reservar(PAGINA, PAGINA)?;
        let fallos = if motores.fallos == 0 { None } else { Some(rm.b.dma.coherente(motores.fallos)?) };
        let memoria = rm.b.dma.coherente(LARGO_CANAL as usize)?;
        let va = pedido.va.unwrap_or(0);
        if pedido.va.is_some() {
            let tramo = Tramo { bus: memoria.bus(), largo: LARGO_CANAL as usize };
            espacio.borrow_mut().mapear(va, &[tramo], Clase::Sistema, Permisos { escribir: true, privado: false })?;
        }
        video.asentar();
        let cliente = espacio.borrow().cliente.clone();
        let clase = rm.b.chip.clases.canal;
        let d = Ficha {
            motor: &pedido.motor,
            numero: n,
            instancia: instancia.inicio(),
            punteros: punteros.inicio() + u64::from(n % POR_PAGINA) * 0x200,
            fallos: fallos.as_ref().map(|f| (f.bus(), f.largo() as u64)),
            anillo: (va, if pedido.va.is_some() { ENTRADAS as u32 } else { PAGINA as u32 / 8 }),
            privado: pedido.privado,
        };
        let creado = crear_objeto(&cliente, clase, &d);
        if creado.is_err() && pedido.va.is_some() {
            let _ = espacio.borrow_mut().desmapear(va, LARGO_CANAL);
        }
        let objeto = creado?;
        // Desde Blackwell el timbre dice, además, que el número es de esta gráfica.
        let extra = if rm.b.chip.generacion >= Generacion::Gb20x { 1 << 30 } else { 0 };
        let canal = Canal {
            espacio: espacio.clone(),
            cliente,
            numero,
            motor: pedido.motor,
            timbre: extra | pedido.motor.lista << 16 | n,
            va,
            memoria,
            punteros,
            _instancia: instancia,
            _fallos: fallos,
            entrada: Cell::new(0),
            lugar: Cell::new(0),
            mandado: RefCell::new(VecDeque::new()),
            marca: Cell::new(0),
            caido: RefCell::new(None),
        };
        if pedido.va.is_some() {
            canal.cliente.control(objeto, 0xa06f_0104, &Datos::nuevos(4).con(&[(0, pedido.motor.nombre)])).map_err(|f| f.en("atar un canal a su motor"))?;
            let mut p = Datos::nuevos(2);
            p.p8(0, 1);
            canal.cliente.control(objeto, 0xa06f_0103, &p).map_err(|f| f.en("poner a andar un canal"))?;
        }
        Ok(canal)
    }

    pub fn objeto(&self) -> u32 {
        CANAL | self.numero.n
    }

    pub fn numero(&self) -> u32 {
        self.numero.n
    }

    pub fn cliente(&self) -> &Rc<Cliente> {
        &self.cliente
    }

    /// Crea en el canal un objeto de un motor.
    pub fn crear(&self, clase: u32, parametros: &Datos) -> Result<(), Fallo> {
        let objeto = clase << 16 | self.numero.n;
        self.cliente.crear(self.objeto(), objeto, clase, parametros).map(|_| ())
    }

    /// Los parámetros de un objeto de copia: a qué motor va.
    pub fn de_copia(motor: &Motor) -> Datos {
        Datos::nuevos(8).con(&[(0, 1), (4, motor.nombre)])
    }

    /// El canal se cayó: nada de lo que quedaba va a terminar.
    pub fn caer(&self, f: Fallo) {
        self.caido.borrow_mut().get_or_insert(f);
    }

    pub fn caido(&self) -> Option<Fallo> {
        self.caido.borrow().clone()
    }

    /// Hasta qué marca llegó.
    pub fn hecho(&self) -> u64 {
        let v = self.memoria.leer64(MARCAS);
        let mut mandado = self.mandado.borrow_mut();
        while mandado.front().is_some_and(|m| m.0 <= v) {
            mandado.pop_front();
        }
        v.min(self.marca.get())
    }

    pub fn ultima(&self) -> u64 {
        self.marca.get()
    }

    /// Hay algo que todavía no terminó.
    pub fn ocupado(&self) -> bool {
        self.hecho() < self.marca.get()
    }

    /// Un tramo libre de `largo` bytes seguidos en las órdenes, si lo hay ya.
    fn hueco(&self, largo: usize) -> Option<usize> {
        self.hecho();
        let mandado = self.mandado.borrow();
        if mandado.len() + 2 > ENTRADAS {
            return None;
        }
        let lugar = self.lugar.get();
        // Lo más viejo sin terminar empieza donde terminó lo anterior a él.
        let Some(&(_, inicio)) = mandado.front() else { return Some(if lugar + largo <= LARGO_ORDENES { lugar } else { 0 }) };
        if inicio < lugar {
            if lugar + largo <= LARGO_ORDENES {
                return Some(lugar);
            }
            return (largo < inicio).then_some(0);
        }
        (lugar + largo < inicio).then_some(lugar)
    }

    /// Manda las órdenes y da la marca que se escribe cuando terminan y se ven
    /// en memoria.
    pub fn mandar(&self, palabras: &[u32]) -> Result<u64, Fallo> {
        if let Some(f) = self.caido() {
            return Err(f);
        }
        if palabras.len() > PALABRAS_MAXIMAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} palabras de una vez: caben {}", palabras.len(), PALABRAS_MAXIMAS)));
        }
        let marca = self.marca.get() + 1;
        let fin = self.cierre(marca);
        let largo = (palabras.len() + fin.len()) * 4;
        let mut lugar = None;
        espera::exigir("que el canal tenga lugar", PLAZO_US, || {
            lugar = self.hueco(largo);
            lugar.is_some()
        })?;
        let Some(lugar) = lugar else { return Err(Fallo::plazo("que el canal tenga lugar")) };
        for (n, v) in palabras.iter().chain(&fin).enumerate() {
            self.memoria.escribir(ORDENES + lugar + n * 4, *v);
        }
        let en = self.va + (ORDENES + lugar) as u64;
        let e = self.entrada.get();
        self.memoria.escribir(e * 8, en as u32);
        self.memoria.escribir(e * 8 + 4, (en >> 32) as u32 | (largo as u32 / 4) << 10);
        self.mandado.borrow_mut().push_back((marca, lugar));
        self.lugar.set(lugar + largo);
        self.marca.set(marca);
        let e = (e + 1) % ENTRADAS;
        self.entrada.set(e);
        barrera();
        let d = (self.numero.n % POR_PAGINA) as usize * 0x200;
        self.punteros.escribir32(d + 0x8c, e as u32);
        self.punteros.video().asentar();
        self.punteros.video().rm.b.r.escribir32(TIMBRE, self.timbre);
        Ok(marca)
    }

    /// Espera al motor, lleva lo escrito a la memoria y deja la marca.
    fn cierre(&self, marca: u64) -> [u32; 13] {
        let en = self.va + MARCAS as u64;
        [
            metodo(0, 0x78, 1),
            1,
            metodo(0, 0x28, 4),
            0,
            0,
            0,
            5 << 27,
            metodo(0, 0x5c, 5),
            en as u32,
            (en >> 32) as u32,
            marca as u32,
            (marca >> 32) as u32,
            // Escribir 64 bits, cuando el motor quede quieto.
            1 | 1 << 20 | 1 << 24,
        ]
    }

    pub fn esperar(&self, marca: u64, plazo_us: u64) -> Result<(), Fallo> {
        if marca > self.marca.get() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la marca {} todavía no se mandó", marca)));
        }
        if espera::hasta(plazo_us, || self.hecho() >= marca || self.caido.borrow().is_some()) && self.hecho() >= marca {
            return Ok(());
        }
        Err(self.caido().unwrap_or_else(|| Fallo::plazo(&format!("la marca {} del canal {} ({})", marca, self.numero.n, self.describir()))))
    }

    /// Para la tanda de otro canal del mismo espacio: no sigue hasta que este
    /// llegue a la marca.
    pub fn aguardar(&self, t: &mut Tanda, marca: u64) {
        let en = self.va + MARCAS as u64;
        // Que lo escrito sea igual o mayor, de 64 bits; mientras, pasa otro.
        t.poner(0, 0x5c, &[en as u32, (en >> 32) as u32, marca as u32, (marca >> 32) as u32, 2 | 1 << 12 | 1 << 24]);
    }

    pub fn describir(&self) -> String {
        let d = (self.numero.n % POR_PAGINA) as usize * 0x200;
        format!(
            "canal {} de {:?} {}: marca {} de {}, anillo {} de {}",
            self.numero.n,
            self.motor.tipo,
            self.motor.numero,
            self.hecho(),
            self.marca.get(),
            self.punteros.leer32(d + 0x88),
            self.entrada.get()
        )
    }
}

/// Plazo de una tanda de órdenes antes de darla por colgada.
pub const PLAZO_US: u64 = 5_000_000;

impl Drop for Canal {
    fn drop(&mut self) {
        if !self.cliente.rm.muerto() {
            let _ = self.cliente.soltar(self.objeto());
        }
        if self.va != 0 {
            let _ = self.espacio.borrow_mut().desmapear(self.va, LARGO_CANAL);
        }
    }
}

/// Encabezado de `cuenta` datos en métodos seguidos desde `en`.
pub const fn metodo(subcanal: u32, en: u32, cuenta: u32) -> u32 {
    1 << 29 | cuenta << 16 | subcanal << 13 | en >> 2
}

/// Encabezado de `cuenta` datos para el mismo método.
pub const fn repetido(subcanal: u32, en: u32, cuenta: u32) -> u32 {
    3 << 29 | cuenta << 16 | subcanal << 13 | en >> 2
}

/// El primer dato al método `en` y los demás al que le sigue.
pub const fn uno_y_repetido(subcanal: u32, en: u32, cuenta: u32) -> u32 {
    5 << 29 | cuenta << 16 | subcanal << 13 | en >> 2
}

/// Una tanda de órdenes.
#[derive(Default)]
pub struct Tanda {
    pub palabras: Vec<u32>,
}

impl Tanda {
    pub fn nueva() -> Tanda {
        Tanda { palabras: Vec::new() }
    }

    /// Escribe `datos` en métodos seguidos.
    pub fn poner(&mut self, subcanal: u32, en: u32, datos: &[u32]) {
        self.palabras.push(metodo(subcanal, en, datos.len() as u32));
        self.palabras.extend_from_slice(datos);
    }

    pub fn repetir(&mut self, subcanal: u32, en: u32, datos: &[u32]) {
        self.palabras.push(repetido(subcanal, en, datos.len() as u32));
        self.palabras.extend_from_slice(datos);
    }

    pub fn direccion(&mut self, subcanal: u32, en: u32, va: u64) {
        self.poner(subcanal, en, &[(va >> 32) as u32, va as u32]);
    }

    /// El motor termina lo suyo antes de seguir.
    pub fn quieto(&mut self) {
        self.poner(0, 0x78, &[1]);
    }
}
