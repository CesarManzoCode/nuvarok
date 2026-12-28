//! Los anillos de envío por PCIe: los cuatro de acceso, gestión y alta, y en
//! los 802.11be la gestión de la segunda banda. Cada descriptor de búfer apunta a una página con el descriptor de
//! envío, el número de la página y dónde está la trama; el chip devuelve ese
//! número en el informe de entrega y ahí se libera la página.

use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use controlador::pci::{Coherente, Dma, dma};
use realtek_wifi::Via;
use realtek_wifi::pcie::Mmio;

use crate::chip::Chip;
use crate::descriptor::{self, Descriptor};

const CANALES: [u8; 6] = [0, 1, 2, 3, 8, 9];
const CANALES_BE: [u8; 7] = [0, 1, 2, 3, 8, 9, 10];
/// Los bits de parada de estos canales en el registro de paradas.
pub const BITS_DE_PARADA: u32 = 0x0003_0f00;
/// El doble que páginas: el anillo nunca se llena.
const ENTRADAS: usize = 128;
const PAGINAS: usize = 64;
const PAGINA: usize = 128;
/// Lo más que ocupa una trama.
pub const TRAMA_MAXIMA: usize = 2560;
/// Lo más que declara cada trozo de datos del 8852C.
const TROZO_V1: usize = 2044;

/// Para quién es el informe de una trama.
#[derive(Clone, Copy, Default)]
pub struct Marca {
    /// La del servicio; 0 si no quiere aviso.
    pub marca: u32,
    pub estacion: Option<u16>,
}

/// Cómo acabó una trama.
#[derive(Clone, Copy)]
pub struct Entrega {
    pub para: Marca,
    pub acusada: bool,
}

#[derive(Clone, Copy)]
struct EnVuelo {
    para: Marca,
    /// Vueltas de revisión que lleva sin informe.
    edad: u8,
}

struct Canal {
    numero: u8,
    anillo: Coherente,
    paginas: Coherente,
    datos: Coherente,
    escribe: usize,
    libres: Vec<u8>,
    en_vuelo: [Option<EnVuelo>; PAGINAS],
}

pub struct Salidas {
    canales: Vec<Canal>,
    /// Informes que no corresponden a nada enviado.
    pub raros: u64,
}

/// Número, índice, base y reparto de memoria de descriptores de un canal.
struct Registro {
    numero: u32,
    indice: u32,
    base: u32,
    /// Reparto de la memoria de descriptores: (registro, valor). Los 802.11be
    /// no lo llevan.
    reparto: Option<(u32, u32)>,
}

fn registro(chip: Chip, canal: u8) -> Registro {
    let c = u32::from(canal);
    if chip.es_be() {
        let (numero, indice, base) = match canal {
            0..=3 => (0xb030 + 2 * c, 0xb100 + 4 * c, 0xb200 + 8 * c),
            8 => (0xb040, 0xb120, 0xb240),
            10 => (0xb044, 0xb128, 0xb250),
            _ => (0xb042, 0xb124, 0xb248),
        };
        return Registro { numero, indice, base, reparto: None };
    }
    let v1 = chip == Chip::R8852c;
    // Los chips con una sola banda a la vez tienen menos memoria de
    // descriptores: (desde, máximo, mínimo).
    let doble = matches!(chip, Chip::R8852a | Chip::R8852c);
    let (desde, maximo, minimo) = match canal {
        0..=3 => (5 * c, 5, 2),
        8 => (if doble { 40 } else { 20 }, if doble { 5 } else { 4 }, 1),
        _ => (if doble { 45 } else { 24 }, if doble { 5 } else { 4 }, 1),
    };
    let (numero, indice) = match canal {
        0..=3 => (0x1024 + 2 * c, 0x1058 + 4 * c),
        8 => (0x1034, 0x1078),
        _ => (0x1036, 0x107c),
    };
    Registro {
        numero,
        indice,
        base: if v1 { 0x1230 } else { 0x1110 } + 8 * c,
        reparto: Some((if v1 { 0x1300 } else { 0x1200 } + 4 * c, desde | maximo << 8 | minimo << 16)),
    }
}

impl Salidas {
    pub fn nuevas(asignador: &Dma, chip: Chip) -> Result<Salidas, Fallo> {
        let numeros: &[u8] = if chip.es_be() { &CANALES_BE } else { &CANALES };
        let mut canales = Vec::with_capacity(numeros.len());
        for &numero in numeros {
            canales.push(Canal {
                numero,
                anillo: asignador.coherente(ENTRADAS * 8)?,
                paginas: asignador.coherente(PAGINAS * PAGINA)?,
                datos: asignador.coherente(PAGINAS * TRAMA_MAXIMA)?,
                escribe: 0,
                libres: Vec::new(),
                en_vuelo: [None; PAGINAS],
            });
        }
        Ok(Salidas { canales, raros: 0 })
    }

    /// Escribe los anillos en el chip, con los canales parados y vacíos.
    pub fn montar(&mut self, mmio: &Mmio, chip: Chip) -> Result<(), Fallo> {
        for c in &mut self.canales {
            c.escribe = 0;
            c.libres = (0..PAGINAS as u8).rev().collect();
            c.en_vuelo = [None; PAGINAS];
            c.anillo.poner_cero(0, ENTRADAS * 8);
            let r = registro(chip, c.numero);
            mmio.escribir(r.numero, 2, ENTRADAS as u32)?;
            if let Some((registro, valor)) = r.reparto {
                mmio.escribir(registro, 4, valor)?;
            }
            mmio.escribir(r.base, 4, c.anillo.bus() as u32)?;
            mmio.escribir(r.base + 4, 4, 0)?;
        }
        Ok(())
    }

    pub fn enviar(&mut self, mmio: &Mmio, chip: Chip, d: &Descriptor, trama: &[u8], para: Marca) -> Result<(), Fallo> {
        if trama.len() > TRAMA_MAXIMA {
            return Err(Fallo::nuevo(Causa::Argumento, "trama más larga que el búfer de envío"));
        }
        let c = self
            .canales
            .iter_mut()
            .find(|c| c.numero == d.canal)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "canal de envío sin anillo"))?;
        let Some(n) = c.libres.pop() else {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan páginas de envío en el canal"));
        };
        let i = usize::from(n);
        let desde_datos = i * TRAMA_MAXIMA;
        c.datos.copiar_a(desde_datos, trama);
        let dir = c.datos.bus_en(desde_datos) as u32;

        // El 8852C y los 802.11be declaran los datos en trozos.
        let v1 = chip == Chip::R8852c || chip.es_be();
        let trozos = if v1 { trama.len().div_ceil(TROZO_V1).max(1) } else { 1 };
        let mut pagina = Vec::with_capacity(PAGINA);
        d.armar(chip, Via::Pcie, trozos as u8, &mut pagina);
        // El número de la página, con su marca de válido, y tres sin usar.
        pagina.extend_from_slice(&(u16::from(n) | 0x8000).to_le_bytes());
        pagina.extend_from_slice(&[0; 6]);
        if v1 {
            let mut resto = trama.len();
            let mut d_trozo = dir;
            for _ in 0..trozos {
                let largo = resto.min(TROZO_V1);
                resto -= largo;
                let opciones = largo as u16 | u16::from(resto == 0) << 15;
                pagina.extend_from_slice(&opciones.to_le_bytes());
                pagina.extend_from_slice(&d_trozo.to_le_bytes());
                d_trozo = d_trozo.wrapping_add(largo as u32);
            }
        } else {
            // Un solo trozo: bit 15, último de la trama; en los bajos, cuántos.
            pagina.extend_from_slice(&(trama.len() as u16).to_le_bytes());
            pagina.extend_from_slice(&(1u16 << 15 | 1).to_le_bytes());
            pagina.extend_from_slice(&dir.to_le_bytes());
        }
        c.paginas.copiar_a(i * PAGINA, &pagina);

        // {largo u16, opciones u16 (bit 14: último)}, dirección.
        c.anillo.escribir::<u32>(c.escribe * 8, pagina.len() as u32 | 1 << 30);
        c.anillo.escribir::<u32>(c.escribe * 8 + 4, c.paginas.bus_en(i * PAGINA) as u32);
        if let Some(v) = c.en_vuelo.get_mut(i) {
            *v = Some(EnVuelo { para, edad: 0 });
        }
        dma::publicar();
        c.escribe = (c.escribe + 1) % ENTRADAS;
        mmio.escribir(registro(chip, c.numero).indice, 2, c.escribe as u32)
    }

    /// Un informe de liberación: `[30:16]` la página, `[15:13]` cómo acabó,
    /// `[12:8]` la cola.
    pub fn informe(&mut self, chip: Chip, palabra: u32, entregas: &mut Vec<Entrega>) {
        let pagina = (palabra >> 16) & 0x7fff;
        let estado = (palabra >> 13) & 0x7;
        let cola = ((palabra >> 8) & 0x1f) as u8;
        let canal = descriptor::canal_de(chip, Via::Pcie, cola);
        let hecho = self.canales.iter_mut().find(|c| c.numero == canal).and_then(|c| {
            let v = c.en_vuelo.get_mut(pagina as usize)?.take()?;
            c.libres.push(pagina as u8);
            Some(v)
        });
        match hecho {
            Some(v) => entregas.push(Entrega { para: v.para, acusada: estado == 0 }),
            None => self.raros = self.raros.saturating_add(1),
        }
    }

    /// Tramas entregadas al chip que aún no tienen informe.
    pub fn pendientes(&self) -> usize {
        self.canales.iter().map(|c| c.en_vuelo.iter().flatten().count()).sum()
    }

    /// Una vuelta de revisión más: `true` si alguna trama lleva demasiadas sin
    /// informe (el canal se atascó).
    pub fn envejecer(&mut self, maximo: u8) -> bool {
        let mut atascado = false;
        for c in &mut self.canales {
            for v in c.en_vuelo.iter_mut().flatten() {
                v.edad = v.edad.saturating_add(1);
                atascado |= v.edad > maximo;
            }
        }
        atascado
    }

    /// Da por perdido todo lo pendiente. Las páginas no vuelven a usarse hasta
    /// montar de nuevo.
    pub fn abandonar(&mut self, entregas: &mut Vec<Entrega>) {
        for c in &mut self.canales {
            c.libres.clear();
            for v in c.en_vuelo.iter_mut() {
                if let Some(v) = v.take() {
                    entregas.push(Entrega { para: v.para, acusada: false });
                }
            }
        }
    }
}
