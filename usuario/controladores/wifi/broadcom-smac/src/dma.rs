//! Los anillos de DMA del núcleo 802.11: cinco de envío (las cuatro categorías
//! y la de grupo) y uno de recepción. Cada trama que sale ocupa dos
//! descriptores: su cabecera de envío y ella. Los motores direccionan 30, 32 o
//! 64 bits y llegan a la memoria del equipo por la ventana del puente, que se
//! marca en los dos bits altos de la dirección.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma};
use controlador::{Fallo, espera};

use crate::d11::D11;

/// Los de envío, en el orden de `Acceso`, y el de grupo.
pub const COLAS: usize = 5;
pub const COLA_GRUPO: usize = 4;
/// Tramas por anillo de envío.
const TRAMAS: usize = 32;
const RANURAS_RX: usize = 128;
/// Bytes para la cabecera de envío y para la trama.
const HUECO_CABECERA: usize = 128;
const HUECO_TRAMA: usize = 2432;
const HUECO_ENVIO: usize = HUECO_CABECERA + HUECO_TRAMA;
pub const TRAMA_MAXIMA: usize = HUECO_TRAMA;
const BUFER_RX: usize = 2560;

const BASES_32: [usize; 5] = [0x200, 0x220, 0x240, 0x260, 0x280];
const BASES_64: [usize; 5] = [0x200, 0x240, 0x280, 0x2C0, 0x300];

const CONTROL_HABILITAR: u32 = 0x0000_0001;
const CONTROL_SUSPENDER: u32 = 0x0000_0002;
const CONTROL_SIN_PARIDAD: u32 = 0x0000_0800;
const CONTROL_EXTENSION: u32 = 0x0003_0000;
const RX_DIRECTA_A_PIO: u32 = 0x0000_0100;

const DESC_FIN_DE_TABLA: u32 = 0x1000_0000;
const DESC_AVISAR: u32 = 0x2000_0000;
const DESC_FIN: u32 = 0x4000_0000;
const DESC_INICIO: u32 = 0x8000_0000;

const TMSHIGH_DMA64: u32 = 0x1000_0000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motor {
    D30,
    D32,
    D64,
}

impl Motor {
    pub fn de(d: &D11) -> Result<Motor, Fallo> {
        if d.tmshigh()? & TMSHIGH_DMA64 != 0 {
            return Ok(Motor::D64);
        }
        // Los de 32 bits guardan los dos bits de extensión; los de 30 no.
        d.w32(BASES_32[0], CONTROL_EXTENSION);
        let guarda = d.r32(BASES_32[0]) & CONTROL_EXTENSION != 0;
        d.w32(BASES_32[0], 0);
        Ok(if guarda { Motor::D32 } else { Motor::D30 })
    }

    pub fn bits(self) -> u32 {
        match self {
            Motor::D30 => 30,
            Motor::D32 => 32,
            Motor::D64 => 64,
        }
    }

    fn descriptor(self) -> usize {
        match self {
            Motor::D64 => 16,
            _ => 8,
        }
    }

    pub fn base(self, cola: usize) -> usize {
        let t = if self == Motor::D64 { BASES_64 } else { BASES_32 };
        t.get(cola).copied().unwrap_or(t[0])
    }

    // Posiciones de los registros dentro de la base de un anillo.
    fn tx_indice(self) -> usize {
        if self == Motor::D64 { 0x04 } else { 0x08 }
    }

    fn tx_estado(self) -> usize {
        if self == Motor::D64 { 0x10 } else { 0x0C }
    }

    fn rx_control(self) -> usize {
        if self == Motor::D64 { 0x20 } else { 0x10 }
    }

    fn rx_indice(self) -> usize {
        if self == Motor::D64 { 0x24 } else { 0x18 }
    }

    fn rx_estado(self) -> usize {
        if self == Motor::D64 { 0x30 } else { 0x1C }
    }

    /// La parte del registro de estado que dice en qué anda el motor.
    fn en_que_anda(self, estado: u32) -> u32 {
        if self == Motor::D64 { estado >> 28 } else { (estado >> 12) & 0xF }
    }

    fn puntero(self, estado: u32) -> usize {
        let mascara = if self == Motor::D64 { 0x1FFF } else { 0x0FFF };
        (estado & mascara) as usize / self.descriptor()
    }
}

/// Cómo se le escribe a un motor una dirección de la memoria del equipo.
#[derive(Clone, Copy)]
pub struct Traduccion {
    marca: u32,
    en_la_baja: bool,
}

impl Traduccion {
    pub fn de(motor: Motor, pcie: bool, chip: u32) -> Traduccion {
        let especial = matches!(chip, 0x4322 | 43221 | 43231 | 43222);
        let marca = if (pcie && motor == Motor::D64) || especial { 0x8000_0000 } else { 0x4000_0000 };
        Traduccion { marca, en_la_baja: !(pcie && motor == Motor::D64) }
    }

    /// (baja, alta, los dos bits que se desplazaron).
    fn partir(self, bus: u64) -> (u32, u32, u32) {
        let (mut baja, mut alta) = (bus as u32, (bus >> 32) as u32);
        let extension = if self.en_la_baja { baja >> 30 } else { alta >> 30 };
        if self.en_la_baja {
            baja = (baja & 0x3FFF_FFFF) | self.marca;
        } else {
            alta = (alta & 0x3FFF_FFFF) | self.marca;
        }
        (baja, alta, extension)
    }
}

/// Una tabla de descriptores, alineada como pide su motor.
struct Tabla {
    memoria: Coherente,
    inicio: usize,
    cuantos: usize,
    motor: Motor,
    traduccion: Traduccion,
}

impl Tabla {
    fn nueva(dma: &Dma, motor: Motor, traduccion: Traduccion, cuantos: usize) -> Result<Tabla, Fallo> {
        let memoria = dma.coherente(16384)?;
        // El motor de 64 bits numera dentro de 8 KiB y el de 32 dentro de 4.
        let alineacion: u64 = if motor == Motor::D64 { 8192 } else { 4096 };
        let inicio = (memoria.bus().next_multiple_of(alineacion) - memoria.bus()) as usize;
        Ok(Tabla { memoria, inicio, cuantos, motor, traduccion })
    }

    fn bus(&self) -> u64 {
        self.memoria.bus() + self.inicio as u64
    }

    fn poner(&self, ranura: usize, bus: u64, largo: usize, mut marcas: u32) {
        if ranura >= self.cuantos {
            return;
        }
        if ranura == self.cuantos - 1 {
            marcas |= DESC_FIN_DE_TABLA;
        }
        let (baja, alta, extension) = self.traduccion.partir(bus);
        let largo = (largo & 0x1FFF) as u32;
        let d = self.inicio + ranura * self.motor.descriptor();
        if self.motor == Motor::D64 {
            self.memoria.escribir(d, marcas);
            self.memoria.escribir(d + 4, largo | extension << 16);
            self.memoria.escribir(d + 8, baja);
            self.memoria.escribir(d + 12, alta);
        } else {
            self.memoria.escribir(d, marcas | largo | extension << 16);
            self.memoria.escribir(d + 4, baja);
        }
    }

    /// Los dos registros de dirección de la tabla y sus bits de extensión.
    fn direccion(&self) -> (u32, u32, u32) {
        self.traduccion.partir(self.bus())
    }
}

struct AnilloTx {
    base: usize,
    tabla: Tabla,
    datos: Coherente,
    /// Tramas puestas y devueltas, sin volver a cero.
    puestas: usize,
    devueltas: usize,
    /// La marca de quien la mandó.
    cookies: [u16; TRAMAS],
}

impl AnilloTx {
    fn nuevo(d: &D11, dma: &Dma, motor: Motor, tr: Traduccion, cola: usize) -> Result<AnilloTx, Fallo> {
        let tabla = Tabla::nueva(dma, motor, tr, TRAMAS * 2)?;
        let datos = dma.coherente(TRAMAS * HUECO_ENVIO)?;
        let base = motor.base(cola);
        let (baja, alta, extension) = tabla.direccion();
        let mut control = CONTROL_HABILITAR | (extension << 16 & CONTROL_EXTENSION);
        // Los chips con el plano de fondo antiguo comprueban paridad.
        if !d.chip.sb {
            control |= CONTROL_SIN_PARIDAD;
        }
        d.w32(base, control);
        if motor == Motor::D64 {
            d.w32(base + 0x08, baja);
            d.w32(base + 0x0C, alta);
        } else {
            d.w32(base + 0x04, baja);
        }
        Ok(AnilloTx { base, tabla, datos, puestas: 0, devueltas: 0, cookies: [0; TRAMAS] })
    }

    fn libre(&self) -> bool {
        self.puestas.wrapping_sub(self.devueltas) < TRAMAS
    }
}

struct AnilloRx {
    base: usize,
    tabla: Tabla,
    datos: Coherente,
    siguiente: usize,
    /// Donde va la trama dentro de su búfer.
    inicio: usize,
}

pub struct Anillos {
    pub motor: Motor,
    tx: Vec<AnilloTx>,
    rx: AnilloRx,
}

impl Anillos {
    pub fn nuevos(d: &D11, inicio_rx: usize) -> Result<Anillos, Fallo> {
        let motor = Motor::de(d)?;
        let tr = Traduccion::de(motor, d.t.pcie, d.chip.id);
        let dma = Dma::nuevo(&d.t.aparato, motor.bits())?;
        let mut tx = Vec::with_capacity(COLAS);
        for cola in 0..COLAS {
            tx.push(AnilloTx::nuevo(d, &dma, motor, tr, cola)?);
        }
        let tabla = Tabla::nueva(&dma, motor, tr, RANURAS_RX)?;
        let datos = dma.coherente(RANURAS_RX * BUFER_RX)?;
        for i in 0..RANURAS_RX {
            datos.poner_cero(i * BUFER_RX, 64);
            tabla.poner(i, datos.bus_en(i * BUFER_RX), BUFER_RX, 0);
        }
        let base = motor.base(0);
        let (baja, alta, extension) = tabla.direccion();
        let mut control = CONTROL_HABILITAR | (inicio_rx as u32) << 1 | (extension << 16 & CONTROL_EXTENSION);
        if !d.chip.sb {
            control |= CONTROL_SIN_PARIDAD;
        }
        publicar();
        d.w32(base + motor.rx_control(), control);
        if motor == Motor::D64 {
            d.w32(base + 0x28, baja);
            d.w32(base + 0x2C, alta);
        } else {
            d.w32(base + 0x14, baja);
        }
        d.w32(base + motor.rx_indice(), (RANURAS_RX * motor.descriptor()) as u32);
        Ok(Anillos { motor, tx, rx: AnilloRx { base, tabla, datos, siguiente: 0, inicio: inicio_rx } })
    }

    pub fn cabe(&self, cola: usize) -> bool {
        self.tx.get(cola).is_some_and(AnilloTx::libre)
    }

    /// Cuántas tramas más caben en la cola.
    pub fn huecos(&self, cola: usize) -> usize {
        self.tx.get(cola).map_or(0, |a| TRAMAS.saturating_sub(a.puestas.wrapping_sub(a.devueltas)))
    }

    /// Pone una trama con su cabecera. `cookie` vuelve en su estado de envío.
    pub fn enviar(&mut self, d: &D11, cola: usize, cabecera: &[u8], trama: &[u8], cookie: u16) -> bool {
        let puesta = self.poner(cola, cabecera, trama, cookie);
        if puesta {
            self.avisar(d, cola);
        }
        puesta
    }

    /// Escribe una trama en el anillo sin avisar al motor: las de un A-MPDU se
    /// entregan juntas.
    pub fn poner(&mut self, cola: usize, cabecera: &[u8], trama: &[u8], cookie: u16) -> bool {
        let Some(a) = self.tx.get_mut(cola) else { return false };
        if !a.libre() || cabecera.len() > HUECO_CABECERA || trama.len() > HUECO_TRAMA {
            return false;
        }
        let k = a.puestas % TRAMAS;
        let en = k * HUECO_ENVIO;
        a.datos.copiar_a(en, cabecera);
        a.datos.copiar_a(en + HUECO_CABECERA, trama);
        a.tabla.poner(2 * k, a.datos.bus_en(en), cabecera.len(), DESC_INICIO);
        a.tabla.poner(2 * k + 1, a.datos.bus_en(en + HUECO_CABECERA), trama.len(), DESC_FIN | DESC_AVISAR);
        a.cookies[k] = cookie;
        a.puestas = a.puestas.wrapping_add(1);
        true
    }

    /// Entrega al motor todo lo escrito en la cola.
    pub fn avisar(&mut self, d: &D11, cola: usize) {
        let motor = self.motor;
        let Some(a) = self.tx.get_mut(cola) else { return };
        publicar();
        let hasta = (2 * (a.puestas % TRAMAS)) % (TRAMAS * 2);
        d.w32(a.base + motor.tx_indice(), (hasta * motor.descriptor()) as u32);
    }

    /// El microcódigo dio por terminada la trama `cookie`: se liberan ella y las
    /// anteriores que no hubiera contado. Contesta si era de ese anillo.
    pub fn terminada(&mut self, cola: usize, cookie: u16) -> bool {
        let Some(a) = self.tx.get_mut(cola) else { return false };
        let en_curso = a.puestas.wrapping_sub(a.devueltas);
        for n in 0..en_curso {
            if a.cookies[a.devueltas.wrapping_add(n) % TRAMAS] == cookie {
                a.devueltas = a.devueltas.wrapping_add(n + 1);
                return true;
            }
        }
        false
    }

    pub fn en_vuelo(&self) -> usize {
        self.tx.iter().map(|a| a.puestas.wrapping_sub(a.devueltas)).sum()
    }

    /// Entrega cada búfer recibido (cabecera de recepción y trama). Contesta
    /// `false` si quedaron sin mirar por llegar al máximo.
    pub fn recibir(&mut self, d: &D11, maximo: usize, mut f: impl FnMut(&[u8])) -> bool {
        let motor = self.motor;
        let r = &mut self.rx;
        let hasta = motor.puntero(d.r32(r.base + motor.rx_estado())) % RANURAS_RX;
        recoger();
        let mut vistos = 0;
        let mut b = vec![0u8; BUFER_RX];
        while r.siguiente != hasta && vistos < maximo {
            let en = r.siguiente * BUFER_RX;
            let mut largo = largo_recibido(&r.datos, en);
            // El motor avisa a veces antes de que la escritura haya llegado.
            for _ in 0..5 {
                if largo != 0 {
                    break;
                }
                espera::pausa_us(2);
                largo = largo_recibido(&r.datos, en);
            }
            let total = r.inicio.saturating_add(largo);
            if largo != 0 && total <= BUFER_RX {
                recoger();
                r.datos.copiar_de(en, &mut b[..total]);
                f(&b[..total]);
            }
            // Listo para la siguiente vuelta.
            r.datos.poner_cero(en, 64);
            r.siguiente = (r.siguiente + 1) % RANURAS_RX;
            vistos += 1;
        }
        publicar();
        d.w32(r.base + motor.rx_indice(), (r.siguiente * motor.descriptor()) as u32);
        let _ = r.tabla.cuantos;
        r.siguiente == hasta
    }

    /// Detiene o suelta los envíos (para cambiar de canal sin tramas en el aire).
    pub fn suspender_envio(&self, d: &D11, si: bool) {
        for a in &self.tx {
            d.ms32(a.base, !CONTROL_SUSPENDER, if si { CONTROL_SUSPENDER } else { 0 });
        }
    }

    /// Detiene los motores antes de soltar su memoria.
    pub fn detener(&mut self, d: &D11) -> Result<(), Fallo> {
        let motor = self.motor;
        let apagado = |x: u32| motor.en_que_anda(x) == 0;
        let mut fallo = Ok(());
        d.w32(self.rx.base + motor.rx_control(), 0);
        if !espera::hasta(10_000, || apagado(d.r32(self.rx.base + motor.rx_estado()))) {
            fallo = Err(Fallo::plazo("el motor de recepción no se detuvo"));
        }
        for (cola, a) in self.tx.iter().enumerate() {
            // Primero se deja terminar lo que está mandando (0 apagado, 2 en
            // espera, 3 detenido).
            espera::hasta(10_000, || matches!(motor.en_que_anda(d.r32(a.base + motor.tx_estado())), 0 | 2 | 3));
            d.w32(a.base, 0);
            if !espera::hasta(10_000, || apagado(d.r32(a.base + motor.tx_estado()))) {
                fallo = Err(Fallo::plazo(&format!("el motor de envío {cola} no se detuvo")));
            }
        }
        espera::pausa_ms(1);
        fallo
    }
}

fn largo_recibido(m: &Coherente, en: usize) -> usize {
    let palabra = m.leer32(en);
    usize::from(palabra as u16)
}

/// Desvía la recepción de un motor a las colas de PIO.
pub fn recibir_por_pio(d: &D11, si: bool) -> Result<(), Fallo> {
    let motor = Motor::de(d)?;
    let reg = motor.base(0) + motor.rx_control();
    d.ms32(reg, !RX_DIRECTA_A_PIO, if si { RX_DIRECTA_A_PIO } else { 0 });
    Ok(())
}
