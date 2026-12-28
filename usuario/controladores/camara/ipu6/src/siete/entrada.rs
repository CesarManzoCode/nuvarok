//! Las órdenes del firmware de entrada del IPU7 y sus respuestas. Se usa un
//! solo flujo, el 0, con una salida de RAW10 a memoria.

use controlador::pci::{Coherente, Dma, Registros, Tramo};
use controlador::{Fallo, espera};

use super::arranque::{Enlace, LARGO_RESPUESTA};
use super::phy::RAW10;
use crate::mmu::Mmu;

const ABRIR: u8 = 0;
const EMPEZAR_Y_CAPTURAR: u8 = 1;
const CAPTURAR: u8 = 2;
const VACIAR: u8 = 4;
const CERRAR: u8 = 5;

const R_ABIERTO: u8 = 0;
const R_EMPEZADO: u8 = 1;
const R_VACIADO: u8 = 4;
const R_CERRADO: u8 = 5;
pub const R_DATOS: u8 = 6;
pub const R_COMIENZO: u8 = 7;

/// Errores del grupo de captura que solo avisan de un cuadro descartado.
pub const G_CAPTURA: u32 = 3;
pub const CUADRO_DESCARTADO: u32 = 10;

/// El formato de RAW10 empaquetado para la salida.
const FORMATO_RAW10: u16 = 21;
const LARGO_FLUJO: usize = 216;
const LARGO_JUEGO: usize = 72;
const JUEGOS: usize = 512;
const PASO_JUEGO: usize = 128;
pub const MAXIMO_BUFERES: usize = 32;
const PAGINAS: usize = 2;

#[derive(Clone, Copy)]
pub struct Flujo {
    pub puerto: u8,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
}

pub struct Respuesta {
    pub tipo: u8,
    pub juego: u8,
    pub direccion: u32,
    pub grupo: u32,
    pub codigo: u32,
}

impl Respuesta {
    fn leer(b: &[u8; LARGO_RESPUESTA]) -> Respuesta {
        let u = |d: usize| u32::from_le_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]);
        Respuesta { tipo: b[56], juego: b[60], direccion: u(16), grupo: u(24), codigo: u(28) }
    }
}

pub struct Ordenes {
    memoria: Coherente,
    direccion: u32,
}

impl Ordenes {
    pub fn nuevas(dma: &Dma, mmu: &mut Mmu) -> Result<Ordenes, Fallo> {
        let memoria = dma.coherente(PAGINAS * 4096)?;
        let direccion = mmu.mapear(dma, &[Tramo { bus: memoria.bus(), largo: PAGINAS * 4096 }])?;
        memoria.poner_cero(0, PAGINAS * 4096);
        Ok(Ordenes { memoria, direccion })
    }

    fn mandar(&self, e: &mut Enlace, r: &Registros, tipo: u8, desde: usize, datos: &[u8]) -> Result<(), Fallo> {
        if !datos.is_empty() {
            self.memoria.copiar_a(desde, datos);
            self.memoria.vaciar_cache(desde, datos.len());
        }
        let direccion = if datos.is_empty() { 0 } else { self.direccion.wrapping_add(desde as u32) };
        e.mandar(r, 0, tipo, direccion)
    }

    /// Espera la respuesta de tipo `quiero`; las demás se descartan.
    fn esperar(&self, e: &mut Enlace, r: &Registros, quiero: u8, que: &str) -> Result<(), Fallo> {
        let mut llegada = None;
        espera::hasta(1_000_000, || {
            while let Some(b) = e.recibir(r) {
                let p = Respuesta::leer(&b);
                if p.tipo == quiero {
                    llegada = Some(p);
                    return true;
                }
            }
            false
        });
        match llegada {
            None => Err(Fallo::plazo(que)),
            Some(p) if p.codigo != 0 => Err(Fallo::protocolo(alloc::format!("{que}: error {} del grupo {}", p.codigo, p.grupo))),
            Some(_) => Ok(()),
        }
    }

    pub fn abrir_flujo(&self, e: &mut Enlace, r: &Registros, f: &Flujo) -> Result<(), Fallo> {
        let mut c = [0u8; LARGO_FLUJO];
        let mut poner = |d: usize, v: &[u8]| c[d..d + v.len()].copy_from_slice(v);
        // Entrada: tamaño, avisos de comienzo de cuadro, RAW10 sin desempaquetar.
        poner(0, &f.ancho.to_le_bytes());
        poner(4, &f.alto.to_le_bytes());
        poner(8, &0x55u16.to_le_bytes());
        poner(10, &[RAW10, 1, 0, 0x40]);
        // Salida 0: a memoria, sin enlace con otros bloques y con la caché al día.
        poner(64 + 4, &u16::MAX.to_le_bytes());
        poner(64 + 9, &[255, 255, 0, 1, 1]);
        poner(64 + 24, &f.paso.to_le_bytes());
        poner(64 + 28, &FORMATO_RAW10.to_le_bytes());
        poner(64 + 30, &[1, 0]);
        poner(208, &0x3ffu16.to_le_bytes());
        poner(210, &[f.puerto, 0, 1, 1]);
        self.mandar(e, r, ABRIR, 0, &c)?;
        self.esperar(e, r, R_ABIERTO, "abrir el flujo del IPU7")
    }

    /// El juego de búferes de `indice`, que se escribe en `bufer`.
    fn juego(&self, e: &mut Enlace, r: &Registros, tipo: u8, indice: usize, bufer: u32) -> Result<(), Fallo> {
        let desde = JUEGOS + (indice % MAXIMO_BUFERES) * PASO_JUEGO;
        let mut c = [0u8; LARGO_JUEGO];
        c[..8].copy_from_slice(&u64::from(self.direccion.wrapping_add(desde as u32)).to_le_bytes());
        c[8..12].copy_from_slice(&bufer.to_le_bytes());
        c[64] = 0x3f;
        c[65] = indice as u8;
        self.mandar(e, r, tipo, desde, &c)
    }

    /// Empieza el flujo con su primer búfer.
    pub fn empezar(&self, e: &mut Enlace, r: &Registros, indice: usize, bufer: u32) -> Result<(), Fallo> {
        self.juego(e, r, EMPEZAR_Y_CAPTURAR, indice, bufer)?;
        self.esperar(e, r, R_EMPEZADO, "empezar la captura del IPU7")
    }

    pub fn capturar(&self, e: &mut Enlace, r: &Registros, indice: usize, bufer: u32) -> Result<(), Fallo> {
        self.juego(e, r, CAPTURAR, indice, bufer)
    }

    pub fn vaciar(&self, e: &mut Enlace, r: &Registros) -> Result<(), Fallo> {
        self.mandar(e, r, VACIAR, 0, &[])?;
        self.esperar(e, r, R_VACIADO, "vaciar el flujo del IPU7")
    }

    pub fn cerrar_flujo(&self, e: &mut Enlace, r: &Registros) -> Result<(), Fallo> {
        self.mandar(e, r, CERRAR, 0, &[])?;
        self.esperar(e, r, R_CERRADO, "cerrar el flujo del IPU7")
    }

    pub fn respuesta(&self, e: &mut Enlace, r: &Registros) -> Option<Respuesta> {
        e.recibir(r).map(|b| Respuesta::leer(&b))
    }
}
