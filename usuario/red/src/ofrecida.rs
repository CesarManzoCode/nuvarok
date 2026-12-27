//! Una interfaz de red que maneja otro servicio: sus tramas Ethernet pasan por dos
//! anillos en memoria compartida, sin copiarlas por el núcleo ni una llamada por
//! trama. Sirve para cualquier medio (wifi, Bluetooth PAN, módems, máquinas
//! virtuales); `red` no sabe cuál es.
//!
//! # Memoria (la crea `red`; los dos la tienen puesta)
//! Una página de control y tras ella las casillas: primero las del anillo hacia
//! `red` y luego las del anillo que sale de `red`. Cada anillo tiene en el control:
//! - `escrito` y `leido`: cuántas tramas se han puesto y sacado, desde siempre
//!   (módulo 2³²). La casilla es el número módulo la cantidad, potencia de dos.
//! - `duerme`: quien saca lo pone en 1 cuando se va a esperar; quien pone una trama
//!   lo cambia por 0 y, si estaba en 1, avisa.
//!
//! Cada casilla: largo (u32), 4 bytes libres y la trama completa sin CRC.
//!
//! El estado del medio (enlace, velocidad, dúplex, MAC y contadores) está en la misma
//! página y solo lo escribe el proveedor: `version` es impar mientras lo cambia.
//!
//! # Avisos
//! Un par de eventos: `USUARIO_0` en el extremo de quien tiene algo que mirar. Si un
//! lado lo suelta, el otro ve `PAR_CERRADO` y la interfaz se acabó.
//!
//! El otro lado es otro proceso: nada de lo que se lee de la memoria compartida se
//! usa sin comprobar, y se copia antes de mirarlo.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use biblioteca as nv;
use nv::interfaz::{mapeo, senales};
use nv::{Error, Memoria, ParEventos};

use crate::trama::Mac;

const PAGINA: usize = 4096;
/// Bytes de cada casilla antes de la trama.
const CABECERA: usize = 8;
/// Lo que mide Ethernet además de la carga: cabecera y una etiqueta VLAN.
const ETHERNET: usize = 18;

pub const MTU_MENOR: u16 = 576;
pub const MTU_MAYOR: u16 = 9000;
pub const CASILLAS: u32 = 256;
pub const MAX_CASILLAS: u32 = 4096;

/// La señal con que un lado le avisa al otro.
pub const AVISO: u32 = senales::USUARIO_0;

// Desplazamientos en la página de control. Cada índice va en su línea de caché.
const HACIA_RED: usize = 0;
const DE_RED: usize = 192;
const ESCRITO: usize = 0;
const LEIDO: usize = 64;
const DUERME: usize = 128;
const VERSION: usize = 384;
const ENLACE: usize = 388;
const VELOCIDAD: usize = 392;
const DUPLEX: usize = 396;
const MAC_0: usize = 400;
const MAC_1: usize = 404;
const CONTADORES: usize = 408;

/// El medio, como lo informa su proveedor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoMedio {
    pub arriba: bool,
    /// Mbit/s (0 si no se sabe).
    pub velocidad: u32,
    /// 0 no se sabe, 1 medio, 2 completo.
    pub duplex: u8,
    pub mac: Mac,
}

/// Lo que el proveedor cuenta de su medio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContadoresMedio {
    pub errores_rx: u64,
    pub errores_tx: u64,
    pub perdidas_rx: u64,
    pub perdidas_tx: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FalloAnillo {
    /// No hay lugar: la trama no se puso.
    Lleno,
    /// La trama no cabe en una casilla.
    Grande,
    /// El otro lado dejó números imposibles: no se puede seguir.
    Roto,
}

/// Cuánto mide cada casilla para ese MTU.
fn medida(mtu: u16) -> usize {
    (usize::from(mtu) + ETHERNET + CABECERA).next_multiple_of(64)
}

/// Lo que ocupa todo.
fn total(mtu: u16, casillas: u32) -> usize {
    (PAGINA + 2 * medida(mtu) * casillas as usize).next_multiple_of(PAGINA)
}

/// Uno de los dos extremos.
#[derive(Debug)]
pub struct Extremo {
    direccion: usize,
    largo: usize,
    medida: usize,
    casillas: u32,
    /// Dónde está el control del anillo en que pone, y dónde empiezan sus casillas.
    pone: (usize, usize),
    saca: (usize, usize),
    /// Los índices propios: los de la memoria los puede cambiar el otro.
    escrito: u32,
    leido: u32,
    version: u32,
    eventos: ParEventos,
}

impl Extremo {
    /// Crea la memoria y el par de eventos. Devuelve el extremo de `red` y lo que se
    /// le entrega al proveedor.
    pub fn crear(mtu: u16, casillas: u32) -> Result<(Extremo, Memoria, ParEventos), Error> {
        if !valido(mtu, casillas) {
            return Err(Error::ArgumentoInvalido);
        }
        let memoria = Memoria::crear(total(mtu, casillas) as u64)?;
        let (mio, suyo) = ParEventos::crear()?;
        let e = Extremo::poner_en(&memoria, mio, mtu, casillas, true)?;
        // Al principio los dos esperan: la primera trama avisa.
        e.palabra(HACIA_RED + DUERME).store(1, Ordering::Relaxed);
        e.palabra(DE_RED + DUERME).store(1, Ordering::SeqCst);
        Ok((e, memoria, suyo))
    }

    /// El extremo del proveedor, con lo que entregó `red`.
    pub fn del_proveedor(memoria: &Memoria, eventos: ParEventos, mtu: u16, casillas: u32) -> Result<Extremo, Error> {
        if !valido(mtu, casillas) || memoria.tamano()? < total(mtu, casillas) as u64 {
            return Err(Error::FormatoInvalido);
        }
        Extremo::poner_en(memoria, eventos, mtu, casillas, false)
    }

    fn poner_en(memoria: &Memoria, eventos: ParEventos, mtu: u16, casillas: u32, red: bool) -> Result<Extremo, Error> {
        let largo = total(mtu, casillas);
        let medida = medida(mtu);
        let direccion = nv::memoria::mapear(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        let hacia_red = (HACIA_RED, PAGINA);
        let de_red = (DE_RED, PAGINA + medida * casillas as usize);
        let (pone, saca) = if red { (de_red, hacia_red) } else { (hacia_red, de_red) };
        Ok(Extremo { direccion, largo, medida, casillas, pone, saca, escrito: 0, leido: 0, version: 0, eventos })
    }

    fn palabra(&self, en: usize) -> &AtomicU32 {
        // SEGURIDAD: `en` es una de las constantes de arriba, alineada a 4 y dentro de
        // la página de control, que vive lo que `self`; ahí solo hay atómicos.
        unsafe { AtomicU32::from_ptr((self.direccion + en) as *mut u32) }
    }

    fn contador(&self, n: usize) -> &AtomicU64 {
        // SEGURIDAD: como `palabra`; `n` es de 0 a 3 y queda alineado a 8.
        unsafe { AtomicU64::from_ptr((self.direccion + CONTADORES + 8 * n) as *mut u64) }
    }

    fn casilla(&self, base: usize, numero: u32) -> *mut u8 {
        let n = (numero & (self.casillas - 1)) as usize;
        (self.direccion + base + n * self.medida) as *mut u8
    }

    /// El evento propio: se espera por `AVISO | PAR_CERRADO`.
    pub fn eventos(&self) -> &ParEventos {
        &self.eventos
    }

    /// Pone una trama y, si el otro duerme, le avisa.
    pub fn poner(&mut self, trama: &[u8]) -> Result<(), FalloAnillo> {
        if trama.len() > self.medida - CABECERA {
            return Err(FalloAnillo::Grande);
        }
        let (control, base) = self.pone;
        let leido = self.palabra(control + LEIDO).load(Ordering::Acquire);
        let dentro = self.escrito.wrapping_sub(leido);
        if dentro > self.casillas {
            return Err(FalloAnillo::Roto);
        }
        if dentro == self.casillas {
            return Err(FalloAnillo::Lleno);
        }
        let c = self.casilla(base, self.escrito);
        // SEGURIDAD: la casilla está dentro del mapeo y la trama cabe en ella (se
        // comprobó); el otro lado no la mira hasta ver `escrito`, y si lo hace antes
        // solo lee bytes que él mismo copia y comprueba.
        unsafe {
            c.cast::<u32>().write_volatile(trama.len() as u32);
            core::ptr::copy_nonoverlapping(trama.as_ptr(), c.add(CABECERA), trama.len());
        }
        self.escrito = self.escrito.wrapping_add(1);
        self.palabra(control + ESCRITO).store(self.escrito, Ordering::Release);
        fence(Ordering::SeqCst);
        if self.palabra(control + DUERME).swap(0, Ordering::SeqCst) != 0 {
            self.avisar();
        }
        Ok(())
    }

    /// Saca la siguiente, si hay.
    pub fn sacar(&mut self) -> Result<Option<Vec<u8>>, FalloAnillo> {
        let (control, base) = self.saca;
        let escrito = self.palabra(control + ESCRITO).load(Ordering::Acquire);
        let hay = escrito.wrapping_sub(self.leido);
        if hay == 0 {
            return Ok(None);
        }
        if hay > self.casillas {
            return Err(FalloAnillo::Roto);
        }
        let c = self.casilla(base, self.leido);
        // SEGURIDAD: la casilla está dentro del mapeo; el largo se lee una sola vez y
        // se comprueba antes de copiar, y se copia a memoria propia.
        let trama = unsafe {
            let largo = c.cast::<u32>().read_volatile() as usize;
            if largo > self.medida - CABECERA {
                return Err(FalloAnillo::Roto);
            }
            let mut t: Vec<u8> = Vec::with_capacity(largo);
            core::ptr::copy_nonoverlapping(c.add(CABECERA).cast_const(), t.as_mut_ptr(), largo);
            t.set_len(largo);
            t
        };
        self.leido = self.leido.wrapping_add(1);
        self.palabra(control + LEIDO).store(self.leido, Ordering::Release);
        Ok(Some(trama))
    }

    /// Antes de mirar los anillos tras un aviso.
    pub fn despertar(&self) {
        let _ = self.eventos.senalar(AVISO, 0);
    }

    /// Al terminar de mirar. `false`: llegó algo mientras tanto y hay que seguir.
    pub fn dormir(&self) -> bool {
        let control = self.saca.0;
        self.palabra(control + DUERME).store(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.palabra(control + ESCRITO).load(Ordering::Acquire) == self.leido
    }

    /// Deja el aviso propio encendido: quedó algo por sacar.
    pub fn seguir(&self) {
        let _ = self.eventos.senalar(0, AVISO);
    }

    fn avisar(&self) {
        let _ = self.eventos.senalar_par(0, AVISO);
    }

    /// El otro lado soltó su extremo.
    pub fn cerrado(&self) -> bool {
        self.eventos.esperar(senales::PAR_CERRADO, 0).is_ok_and(|s| s & senales::PAR_CERRADO != 0)
    }

    /// Escribe el estado del medio (el proveedor) y avisa.
    pub fn informar(&mut self, e: &EstadoMedio) {
        let v = self.version.wrapping_add(1) | 1;
        self.palabra(VERSION).store(v, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.palabra(ENLACE).store(u32::from(e.arriba), Ordering::Relaxed);
        self.palabra(VELOCIDAD).store(e.velocidad, Ordering::Relaxed);
        self.palabra(DUPLEX).store(u32::from(e.duplex), Ordering::Relaxed);
        let [a, b, c, d, f, g] = e.mac;
        self.palabra(MAC_0).store(u32::from_le_bytes([a, b, c, d]), Ordering::Relaxed);
        self.palabra(MAC_1).store(u32::from_le_bytes([f, g, 0, 0]), Ordering::Relaxed);
        self.version = v.wrapping_add(1);
        self.palabra(VERSION).store(self.version, Ordering::Release);
        self.avisar();
    }

    /// El estado del medio, si cambió desde la última vez (`red`). Si se lee a medio
    /// cambiar no devuelve nada: el aviso del cambio llega después.
    pub fn estado(&mut self) -> Option<EstadoMedio> {
        let antes = self.palabra(VERSION).load(Ordering::Acquire);
        if antes == self.version || antes & 1 != 0 {
            return None;
        }
        let [a, b, c, d] = self.palabra(MAC_0).load(Ordering::Relaxed).to_le_bytes();
        let [f, g, _, _] = self.palabra(MAC_1).load(Ordering::Relaxed).to_le_bytes();
        let e = EstadoMedio {
            arriba: self.palabra(ENLACE).load(Ordering::Relaxed) & 1 != 0,
            velocidad: self.palabra(VELOCIDAD).load(Ordering::Relaxed),
            duplex: self.palabra(DUPLEX).load(Ordering::Relaxed).min(2) as u8,
            mac: [a, b, c, d, f, g],
        };
        fence(Ordering::Acquire);
        if self.palabra(VERSION).load(Ordering::Relaxed) != antes {
            return None;
        }
        self.version = antes;
        Some(e)
    }

    pub fn contar(&self, c: &ContadoresMedio) {
        for (n, v) in [c.errores_rx, c.errores_tx, c.perdidas_rx, c.perdidas_tx].into_iter().enumerate() {
            self.contador(n).store(v, Ordering::Relaxed);
        }
    }

    pub fn contadores(&self) -> ContadoresMedio {
        let v = |n| self.contador(n).load(Ordering::Relaxed);
        ContadoresMedio { errores_rx: v(0), errores_tx: v(1), perdidas_rx: v(2), perdidas_tx: v(3) }
    }

    /// Cómo están los anillos, para `DETALLE`.
    pub fn describir(&self) -> alloc::string::String {
        let c = self.contadores();
        alloc::format!(
            "anillos de {} casillas de {} bytes: puestas {}, sacadas {}\ndel medio: {} recibidas con error, {} envíos con error, {} recibidas perdidas, {} envíos perdidos\n",
            self.casillas,
            self.medida,
            self.escrito,
            self.leido,
            c.errores_rx,
            c.errores_tx,
            c.perdidas_rx,
            c.perdidas_tx
        )
    }
}

impl Drop for Extremo {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y nadie guarda punteros a él.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// `true` si el MTU y la cantidad de casillas se admiten.
pub fn valido(mtu: u16, casillas: u32) -> bool {
    (MTU_MENOR..=MTU_MAYOR).contains(&mtu) && casillas.is_power_of_two() && (16..=MAX_CASILLAS).contains(&casillas)
}
