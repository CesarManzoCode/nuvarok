//! El decodificador de video. Cada códec tiene su propio espacio de
//! direcciones, que ningún programa ve, con dos canales: el del decodificador,
//! que escribe los cuadros en bloques y los guarda como referencia, y el de una
//! copia que deja cada cuadro en el búfer que se pidió.

mod bits;
mod h264;
pub mod prueba;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use controlador::familias::video::Formato;
use controlador::pci::dma::{Coherente, Tramo, Tramos};
use controlador::{Causa, Fallo};

use self::h264::{CUADROS, Cuadro, Lector, Secuencia};
use crate::chip::{Chip, Generacion};
use crate::clientes::{Almacen, Equipo};
use crate::cola::{Canal, Compartido, Motor, PLAZO_US, Pedido, Tanda};
use crate::datos::Datos;
use crate::memoria::{BuferVideo, Video};
use crate::mmu::{Clase, EN_BLOQUES, Espacio, Permisos};
use crate::rm::Rm;

/// Lado máximo de un cuadro y ancho mínimo.
pub const LADO: u32 = 4096;
const ANCHO_MINIMO: u32 = 48;
/// Bytes de un cuadro comprimido.
const FLUJO_MAXIMO: usize = 64 << 20;

/// El subcanal del decodificador y el de la copia, cada uno en su canal.
const SUBCANAL: u32 = 4;

// El espacio de un códec.
const ANILLO: u64 = 0x20_0000;
const ANILLO_COPIA: u64 = 0x40_0000;
const GUARDADO: u64 = 0x1000_0000;
const TRABAJO: u64 = 0x1_0000_0000;
const FOTOS: u64 = 0x2_0000_0000;
const PASO_FOTO: u64 = 0x1000_0000;
const PUESTOS: u64 = 0x10_0000_0000;
const PASO_PUESTO: u64 = 0x4000_0000;
const FLUJO: u64 = 0x1000_0000;
const DESTINO: u64 = 0x2000_0000;

/// Cuadros en camino a la vez.
const EN_CAMINO: u64 = 4;
/// La hoja del cuadro, dónde empiezan sus trozos y lo que contesta el motor.
const HOJA: usize = 0;
const LUGARES: usize = 0x1000;
const ESTADO: usize = 0x2000;
const LARGO_FIJO: usize = 0x3000;

const CASILLA: u64 = 0x1_0000;

/// Solo están publicadas las órdenes de Turing a Ada.
pub fn sabe(chip: &Chip) -> bool {
    chip.generacion < Generacion::Gb10x && chip.clases.decodificador != 0
}

/// Dónde se deja un cuadro.
pub struct Salida {
    pub almacen: Almacen,
    pub formato: Formato,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
}

struct Puesto {
    va: u64,
    fijo: Coherente,
    flujo: Option<Tramos>,
    /// Lo mandado y todavía no recogido: el búfer, la marca de la copia y el
    /// número del cuadro.
    mandado: Option<(Almacen, u64, u32)>,
}

/// La memoria de los cuadros de una secuencia.
struct Fotos {
    paso: u32,
    alto: u32,
    /// Dónde empieza la crominancia dentro de cada una.
    croma: u64,
    trabajo: BuferVideo,
    todas: Vec<BuferVideo>,
}

pub struct Codec {
    // Los canales se sueltan antes que la memoria que usan.
    pub lectura: Canal,
    pub copia: Canal,
    lector: Lector,
    fotos: Option<Fotos>,
    puestos: VecDeque<Puesto>,
    /// La última copia que leyó cada foto.
    leida: [u64; CUADROS],
    notas: Vec<String>,
    _guardado: BuferVideo,
    espacio: Compartido,
    rm: Rc<Rm>,
    video: Rc<Video>,
}

const TODO: Permisos = Permisos { escribir: true, privado: false };

impl Codec {
    pub fn nuevo(e: &Equipo, motor: Motor) -> Result<Codec, Fallo> {
        let chip = &e.rm.b.chip;
        if !sabe(chip) {
            return Err(Fallo::no_soportado("no hay especificación pública del decodificador de video de esta gráfica"));
        }
        let de_copia = e.motores.copia_suelta().ok_or_else(|| Fallo::no_soportado("no hay un motor de copia aparte para sacar los cuadros"))?;
        let guardado = e.video.reservar(e.motores.guardado(e.rm, &motor)?, 0x1000)?;
        let espacio = Rc::new(RefCell::new(Espacio::nuevo(e.rm, e.video)?));
        espacio.borrow_mut().mapear_video(GUARDADO, &guardado, TODO)?;

        let canal = |motor, va| Canal::nuevo(e.rm, e.video, e.motores, &espacio, &Pedido { motor, va: Some(va), privado: false });
        let lectura = canal(motor, ANILLO)?;
        let clase = chip.clases.decodificador;
        entregar(&lectura, &guardado)?;
        lectura
            .crear(clase, &Datos::nuevos(0xc).con(&[(0, 0xc), (8, motor.numero)]))
            .map_err(|f| f.en("el objeto del decodificador"))?;
        let copia = canal(de_copia, ANILLO_COPIA)?;
        copia.crear(chip.clases.copia, &Canal::de_copia(&de_copia))?;
        for (c, clase) in [(&lectura, clase), (&copia, chip.clases.copia)] {
            let mut t = Tanda::nueva();
            t.poner(SUBCANAL, 0, &[clase]);
            let marca = c.mandar(&t.palabras)?;
            c.esperar(marca, PLAZO_US).map_err(|f| f.en("la primera tanda del códec"))?;
        }
        let mut puestos = VecDeque::new();
        for n in 0..EN_CAMINO {
            let va = PUESTOS + n * PASO_PUESTO;
            let fijo = e.rm.b.dma.coherente(LARGO_FIJO)?;
            let tramo = Tramo { bus: fijo.bus(), largo: LARGO_FIJO };
            espacio.borrow_mut().mapear(va, &[tramo], Clase::Sistema, TODO)?;
            puestos.push_back(Puesto { va, fijo, flujo: None, mandado: None });
        }
        Ok(Codec {
            lectura,
            copia,
            lector: Lector::default(),
            fotos: None,
            puestos,
            leida: [0; CUADROS],
            notas: Vec::new(),
            _guardado: guardado,
            espacio,
            rm: e.rm.clone(),
            video: e.video.clone(),
        })
    }

    pub fn canales(&self) -> [&Canal; 2] {
        [&self.lectura, &self.copia]
    }

    /// Lee un cuadro y lo deja en `salida`. Da la marca del canal de la copia.
    pub fn decodificar(&mut self, datos: &[u8], salida: Salida) -> Result<u64, Fallo> {
        if let Some(f) = self.canales().into_iter().find_map(Canal::caido) {
            return Err(f.en("el códec se cayó y hay que abrir otro"));
        }
        if datos.len() > FLUJO_MAXIMO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {} bytes: caben {}", datos.len(), FLUJO_MAXIMO)));
        }
        let Some(c) = self.lector.leer(datos)? else {
            return Err(Fallo::nuevo(Causa::Argumento, "los datos solo traen cabeceras, que ya quedaron leídas, y ningún cuadro"));
        };
        revisar(&c.secuencia, &salida)?;
        self.preparar(&c.secuencia)?;
        let mut p = self.puestos.pop_front().ok_or_else(|| Fallo::protocolo("el códec no tiene puestos"))?;
        let r = self.mandar(&mut p, &c, salida);
        self.puestos.push_back(p);
        let marca = r?;
        self.lector.terminar(&c);
        Ok(marca)
    }

    fn mandar(&mut self, p: &mut Puesto, c: &Cuadro, salida: Salida) -> Result<u64, Fallo> {
        if let Some((_, marca, _)) = &p.mandado {
            self.copia.esperar(*marca, PLAZO_US)?;
        }
        self.recoger(p)?;
        self.subir(p, c)?;
        let destino = p.va + DESTINO;
        salida.almacen.mapear(&mut self.espacio.borrow_mut(), destino, true)?;
        // Desde aquí el puesto lo tiene, aunque no llegue a mandarse.
        p.mandado = Some((salida.almacen.clone(), 0, c.numero));
        self.video.asentar();

        let f = self.fotos.as_ref().ok_or_else(|| Fallo::protocolo("el códec no tiene dónde escribir"))?;
        let leida = self.leida.get(c.foto).copied().unwrap_or(0);
        let mut t = Tanda::nueva();
        if leida != 0 {
            self.copia.aguardar(&mut t, leida);
        }
        f.leer(&mut t, p.va, c);
        let leido = self.lectura.mandar(&t.palabras)?;

        let mut t = Tanda::nueva();
        self.lectura.aguardar(&mut t, leido);
        f.sacar(&mut t, c, &salida, destino);
        // Sin su copia el cuadro no se entrega, y el motor sigue en el puesto.
        let marca = self.copia.mandar(&t.palabras).inspect_err(|f| self.lectura.caer(f.clone()))?;
        p.mandado = Some((salida.almacen, marca, c.numero));
        if let Some(x) = self.leida.get_mut(c.foto) {
            *x = marca;
        }
        Ok(marca)
    }

    /// Pone en la memoria del puesto lo que lee el motor.
    fn subir(&self, p: &mut Puesto, c: &Cuadro) -> Result<(), Fallo> {
        if p.flujo.as_ref().is_none_or(|f| f.largo() < c.flujo.len()) {
            let mut e = self.espacio.borrow_mut();
            if let Some(viejo) = p.flujo.take() {
                e.desmapear(p.va + FLUJO, viejo.largo() as u64)?;
            }
            let nuevo = self.rm.b.dma.tramos(c.flujo.len().max(1 << 20).next_power_of_two())?;
            e.mapear(p.va + FLUJO, nuevo.tramos(), Clase::Sistema, TODO)?;
            p.flujo = Some(nuevo);
        }
        if let Some(f) = &p.flujo {
            f.copiar_a(0, &c.flujo);
        }
        p.fijo.poner_cero(0, LARGO_FIJO);
        p.fijo.copiar_a(HOJA, &c.hoja.0);
        for (n, x) in c.lugares.iter().take(h264::TROZOS).enumerate() {
            p.fijo.escribir(LUGARES + n * 4, *x);
        }
        Ok(())
    }

    /// Suelta el búfer de un cuadro que ya terminó y mira qué contestó el motor.
    fn recoger(&mut self, p: &mut Puesto) -> Result<(), Fallo> {
        let Some((almacen, marca, numero)) = p.mandado.take() else { return Ok(()) };
        self.espacio.borrow_mut().desmapear(p.va + DESTINO, almacen.largo())?;
        // Macrobloques malos, el error del cuadro y el de sus cabeceras.
        let [malos, error, cabecera] = [0x4, 0xc, 0x34].map(|d| p.fijo.leer32(ESTADO + d));
        if marca != 0 && (malos | error | cabecera) != 0 && self.notas.len() < 16 {
            self.notas.push(format!("el cuadro {} salió con {} bloques malos (error {:#x}, de cabecera {:#x})", numero, malos, error, cabecera));
        }
        Ok(())
    }

    /// Recoge lo que ya terminó y da lo que haya que contar.
    pub fn repasar(&mut self) -> Vec<String> {
        let hecho = self.copia.hecho();
        let mut puestos = core::mem::take(&mut self.puestos);
        for p in &mut puestos {
            let listo = p.mandado.as_ref().is_some_and(|m| m.1 <= hecho);
            if listo && let Err(f) = self.recoger(p) {
                self.notas.push(format!("al soltar un cuadro: {}", f));
            }
        }
        self.puestos = puestos;
        core::mem::take(&mut self.notas)
    }

    /// La memoria para una secuencia, si la que hay no sirve.
    fn preparar(&mut self, s: &Secuencia) -> Result<(), Fallo> {
        let (paso, alto) = (s.paso(), s.alto * 16);
        if self.fotos.as_ref().is_some_and(|f| f.paso == paso && f.alto == alto && f.todas.len() == s.cupo()) {
            return Ok(());
        }
        for c in self.canales() {
            c.esperar(c.ultima(), PLAZO_US).map_err(|f| f.en("terminar la secuencia anterior"))?;
        }
        if let Some(f) = self.fotos.take() {
            let mut e = self.espacio.borrow_mut();
            e.desmapear(TRABAJO, f.trabajo.largo())?;
            for (n, x) in f.todas.iter().enumerate() {
                e.desmapear(FOTOS + n as u64 * PASO_FOTO, x.largo())?;
            }
        }
        self.leida = [0; CUADROS];
        let t = s.trabajo();
        let trabajo = self.oculta(TRABAJO, t.movimiento + t.bloques + u64::from(t.historia), 0)?;
        // Los bloques son de 16 filas.
        let croma = (u64::from(paso) * u64::from(alto.next_multiple_of(16))).next_multiple_of(CASILLA);
        let largo = croma + u64::from(paso) * u64::from((alto / 2).next_multiple_of(16));
        let mut todas = Vec::new();
        for n in 0..s.cupo() {
            let va = FOTOS + n as u64 * PASO_FOTO;
            match self.oculta(va, largo, EN_BLOQUES) {
                Ok(b) => todas.push(b),
                Err(f) => {
                    // Nada de lo que se suelta puede quedar mapeado.
                    let mut e = self.espacio.borrow_mut();
                    let _ = e.desmapear(TRABAJO, trabajo.largo());
                    for (n, x) in todas.iter().enumerate() {
                        let _ = e.desmapear(FOTOS + n as u64 * PASO_FOTO, x.largo());
                    }
                    return Err(f);
                }
            }
        }
        self.fotos = Some(Fotos { paso, alto, croma, trabajo, todas });
        Ok(())
    }

    /// Memoria de video en `va`, limpia: puede traer lo de otro programa.
    fn oculta(&self, va: u64, largo: u64, tipo: u8) -> Result<BuferVideo, Fallo> {
        let b = self.video.reservar_oculta(largo.next_multiple_of(CASILLA), CASILLA)?;
        let tramo = Tramo { bus: b.inicio(), largo: b.largo() as usize };
        self.espacio.borrow_mut().mapear_tipo(va, &[tramo], Clase::Video, TODO, tipo)?;
        let mut t = Tanda::nueva();
        // Ceros de a cuatro bytes, en filas de una casilla.
        t.poner(SUBCANAL, 0x700, &[0]);
        t.poner(SUBCANAL, 0x708, &[4 | 4 << 4 | 4 << 8 | 4 << 12 | 3 << 16]);
        t.direccion(SUBCANAL, 0x408, va);
        t.poner(SUBCANAL, 0x414, &[CASILLA as u32, CASILLA as u32 / 4, (b.largo() / CASILLA) as u32]);
        t.poner(SUBCANAL, 0x300, &[2 | 1 << 2 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 10]);
        let limpia = self.copia.mandar(&t.palabras).and_then(|m| self.copia.esperar(m, PLAZO_US));
        if let Err(f) = limpia {
            self.copia.caer(f.clone());
            let _ = self.espacio.borrow_mut().desmapear(va, b.largo());
            return Err(f.en("limpiar la memoria del códec"));
        }
        Ok(b)
    }
}

impl Fotos {
    /// Las órdenes con que el motor lee el cuadro.
    fn leer(&self, t: &mut Tanda, puesto: u64, c: &Cuadro) {
        // Las direcciones van de a 256 bytes.
        let en = |va: u64| (va >> 8) as u32;
        let trabajo = c.secuencia.trabajo();
        let bloques = TRABAJO + trabajo.movimiento;
        // Cuál es entre los que repara si le falta algo.
        let turno = c.numero % c.secuencia.referencias.max(1);
        t.poner(SUBCANAL, 0x200, &[3]);
        // H.264, con plazos por cuadro y por bloque, tapando lo que venga mal.
        t.poner(SUBCANAL, 0x400, &[3 | 1 << 4 | 1 << 6 | turno << 7 | 1 << 13]);
        t.poner(
            SUBCANAL,
            0x404,
            &[
                en(puesto + HOJA as u64),
                en(puesto + FLUJO),
                c.numero,
                en(puesto + LUGARES as u64),
                en(TRABAJO),
                en(bloques + trabajo.bloques),
            ],
        );
        t.poner(SUBCANAL, 0x424, &[en(puesto + ESTADO as u64)]);
        let foto = |n: usize, mas: u64| if n < self.todas.len() { en(FOTOS + n as u64 * PASO_FOTO + mas) } else { 0 };
        let luma: [u32; CUADROS] = core::array::from_fn(|n| foto(n, 0));
        let croma: [u32; CUADROS] = core::array::from_fn(|n| foto(n, self.croma));
        t.poner(SUBCANAL, 0x430, &luma);
        t.poner(SUBCANAL, 0x474, &croma);
        t.poner(SUBCANAL, 0x500, &[en(bloques)]);
        t.poner(SUBCANAL, 0x300, &[0]);
    }

    /// Copia lo que se ve del cuadro a su búfer, en filas.
    fn sacar(&self, t: &mut Tanda, c: &Cuadro, s: &Salida, destino: u64) {
        let (x, y, ancho, alto) = c.secuencia.recorte;
        let foto = FOTOS + c.foto as u64 * PASO_FOTO;
        let planos = [
            (foto, destino, y, alto, self.alto),
            (foto + self.croma, destino + u64::from(s.paso) * u64::from(s.alto), y / 2, alto / 2, self.alto / 2),
        ];
        for (de, a, y, filas, todas) in planos {
            t.direccion(SUBCANAL, 0x400, de);
            t.direccion(SUBCANAL, 0x408, a);
            t.poner(SUBCANAL, 0x410, &[self.paso, s.paso, ancho, filas]);
            // Bloques de dos, medidas en bytes y filas, una capa.
            t.poner(SUBCANAL, 0x728, &[1 << 4 | 1 << 12, self.paso, todas, 1, 0]);
            t.poner(SUBCANAL, 0x744, &[x, y]);
            // Termina lo anterior, vacía al terminar, de varias filas a lineal.
            t.poner(SUBCANAL, 0x300, &[2 | 1 << 2 | 1 << 8 | 1 << 9]);
        }
    }
}

/// Le dice al RM dónde guarda el motor lo del canal.
fn entregar(c: &Canal, guardado: &BuferVideo) -> Result<(), Fallo> {
    let h = c.cliente().h;
    let mut p = Datos::nuevos(0x230).con(&[(0, c.motor.nombre), (4, h), (8, c.numero()), (0xc, h), (0x10, c.objeto())]);
    p.p64(0x18, GUARDADO);
    p.p64(0x20, guardado.largo());
    c.cliente().sub(0x2080_012b, &p).map(|_| ()).map_err(|f| f.en("entregar lo que guarda el decodificador"))
}

fn revisar(s: &Secuencia, d: &Salida) -> Result<(), Fallo> {
    let (ancho, alto) = (s.ancho * 16, s.alto * 16);
    if !(ANCHO_MINIMO..=LADO).contains(&ancho) || alto > LADO {
        return Err(Fallo::no_soportado(&format!("un video de {}×{}: va de {} de ancho a {} por lado", ancho, alto, ANCHO_MINIMO, LADO)));
    }
    if d.formato != Formato::Nv12 {
        return Err(Fallo::no_soportado(&format!("dejar el video en {:?}: solo en Nv12", d.formato)));
    }
    let (_, _, ancho, alto) = s.recorte;
    let largo = u64::from(d.paso) * (u64::from(d.alto) + u64::from(d.alto.div_ceil(2)));
    if ancho > d.ancho || alto > d.alto || largo > d.almacen.largo() || d.almacen.largo() > PASO_PUESTO - DESTINO {
        return Err(Fallo::nuevo(Causa::Argumento, format!("el cuadro es de {}×{} y el destino de {}×{}", ancho, alto, d.ancho, d.alto)));
    }
    Ok(())
}
