//! Las órdenes del firmware de entrada del IPU7 y sus respuestas. Un flujo por
//! cámara que captura a la vez, cada uno con una salida de RAW10 a memoria.

use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, Registros, Tramo};
use controlador::{Fallo, espera};

use super::arranque::{Enlace, LARGO_RESPUESTA};
use super::phy::RAW10;
use crate::entrada::SIMULTANEAS;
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
/// La configuración de un flujo y un juego de búferes; el IPU8 usa formas más
/// largas, con las salidas de cuatro en cuatro.
const LARGO_FLUJO: usize = 216;
const LARGO_JUEGO: usize = 72;
const LARGO_FLUJO_OCHO: usize = 280;
const LARGO_JUEGO_OCHO: usize = 88;
const JUEGOS: usize = 512;
const PASO_JUEGO: usize = 128;
pub const MAXIMO_BUFERES: usize = 32;
/// Cada flujo tiene su parte de la memoria de órdenes.
const POR_FLUJO: usize = 8192;
const PAGINAS: usize = SIMULTANEAS * POR_FLUJO / 4096;

#[derive(Clone, Copy)]
pub struct Flujo {
    pub puerto: u8,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
}

pub struct Respuesta {
    pub flujo: u8,
    pub tipo: u8,
    pub juego: u8,
    pub direccion: u32,
    pub grupo: u32,
    pub codigo: u32,
}

impl Respuesta {
    fn leer(b: &[u8; LARGO_RESPUESTA]) -> Respuesta {
        let u = |d: usize| u32::from_le_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]);
        Respuesta { flujo: b[58], tipo: b[56], juego: b[60], direccion: u(16), grupo: u(24), codigo: u(28) }
    }
}

pub struct Ordenes {
    memoria: Coherente,
    direccion: u32,
    ocho: bool,
    /// Respuestas de otros flujos que llegaron mientras se esperaba una.
    pendientes: Vec<Respuesta>,
}

impl Ordenes {
    pub fn nuevas(dma: &Dma, mmu: &mut Mmu, ocho: bool) -> Result<Ordenes, Fallo> {
        let memoria = dma.coherente(PAGINAS * 4096)?;
        let direccion = mmu.mapear(dma, &[Tramo { bus: memoria.bus(), largo: PAGINAS * 4096 }])?;
        memoria.poner_cero(0, PAGINAS * 4096);
        Ok(Ordenes { memoria, direccion, ocho, pendientes: Vec::new() })
    }

    /// Olvida lo que quedara de antes de apagar la entrada.
    pub fn olvidar(&mut self) {
        self.pendientes.clear();
    }

    pub fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    /// Las respuestas guardadas mientras se esperaba la de otro flujo.
    pub fn pendientes(&mut self) -> Vec<Respuesta> {
        core::mem::take(&mut self.pendientes)
    }

    /// Manda una orden del flujo `n`; `desde` es su lugar dentro de la parte del flujo.
    fn mandar(&self, e: &mut Enlace, r: &Registros, n: usize, tipo: u8, desde: usize, datos: &[u8]) -> Result<(), Fallo> {
        let desde = n * POR_FLUJO + desde;
        if !datos.is_empty() {
            self.memoria.copiar_a(desde, datos);
            self.memoria.vaciar_cache(desde, datos.len());
        }
        let direccion = if datos.is_empty() { 0 } else { self.direccion.wrapping_add(desde as u32) };
        e.mandar(r, n as u8, tipo, direccion)
    }

    /// Espera la respuesta de tipo `quiero` del flujo `n`. Las de los demás
    /// flujos se guardan para `atender`; las otras de este se descartan.
    fn esperar(&mut self, e: &mut Enlace, r: &Registros, n: usize, quiero: u8, que: &str) -> Result<(), Fallo> {
        let mut llegada = None;
        let ajenas = &mut self.pendientes;
        espera::hasta(1_000_000, || {
            while let Some(b) = e.recibir(r) {
                let p = Respuesta::leer(&b);
                if usize::from(p.flujo) != n {
                    if ajenas.len() < 4 * MAXIMO_BUFERES {
                        ajenas.push(p);
                    }
                } else if p.tipo == quiero {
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

    pub fn abrir_flujo(&mut self, e: &mut Enlace, r: &Registros, n: usize, f: &Flujo) -> Result<(), Fallo> {
        let ocho = self.ocho;
        let mut c = [0u8; LARGO_FLUJO_OCHO];
        let mut poner = |d: usize, v: &[u8]| c[d..d + v.len()].copy_from_slice(v);
        // Entrada: tamaño, avisos de comienzo de cuadro, RAW10 sin desempaquetar.
        poner(0, &f.ancho.to_le_bytes());
        poner(4, &f.alto.to_le_bytes());
        poner(8, &0x55u16.to_le_bytes());
        poner(10, &[RAW10, 1, 0, 0x40]);
        // Salida 0: a memoria, sin enlace con otros bloques y con la caché al día.
        poner(64 + 4, &u16::MAX.to_le_bytes());
        poner(64 + 9, &[255, 255, 0, 1, 1]);
        // Lo que sigue al enlace: en el IPU8 el recorte es del doble y detrás de
        // la compresión hay un tubo de proceso, que no se usa.
        let salida = if ocho { 64 + 40 } else { 64 + 24 };
        poner(salida, &f.paso.to_le_bytes());
        poner(salida + 4, &FORMATO_RAW10.to_le_bytes());
        if ocho {
            // Sin tubo de proceso, con aviso y de la entrada 0.
            poner(salida + 6, &[0, 1, 0]);
        } else {
            poner(salida + 6, &[1, 0]);
        }
        let cola = if ocho { 64 + 4 * 52 } else { 64 + 4 * 36 };
        poner(cola, &0x3ffu16.to_le_bytes());
        poner(cola + 2, &[f.puerto, 0, 1, 1]);
        let c = &c[..if ocho { LARGO_FLUJO_OCHO } else { LARGO_FLUJO }];
        self.mandar(e, r, n, ABRIR, 0, c)?;
        self.esperar(e, r, n, R_ABIERTO, "abrir el flujo del IPU7")
    }

    /// El juego de búferes de `indice` del flujo `n`, que se escribe en `bufer`.
    fn juego(&self, e: &mut Enlace, r: &Registros, n: usize, tipo: u8, indice: usize, bufer: u32) -> Result<(), Fallo> {
        let desde = JUEGOS + (indice % MAXIMO_BUFERES) * PASO_JUEGO;
        let mut c = [0u8; LARGO_JUEGO_OCHO];
        c[..8].copy_from_slice(&u64::from(self.direccion.wrapping_add((n * POR_FLUJO + desde) as u32)).to_le_bytes());
        c[8..12].copy_from_slice(&bufer.to_le_bytes());
        // Tras las cuatro salidas (en el IPU8, cada una con una palabra más):
        // qué avisar y el número de cuadro.
        let (cola, largo) = if self.ocho { (4 * 20, LARGO_JUEGO_OCHO) } else { (4 * 16, LARGO_JUEGO) };
        c[cola] = 0x3f;
        c[cola + 1] = indice as u8;
        self.mandar(e, r, n, tipo, desde, &c[..largo])
    }

    /// Empieza el flujo con su primer búfer.
    pub fn empezar(&mut self, e: &mut Enlace, r: &Registros, n: usize, indice: usize, bufer: u32) -> Result<(), Fallo> {
        self.juego(e, r, n, EMPEZAR_Y_CAPTURAR, indice, bufer)?;
        self.esperar(e, r, n, R_EMPEZADO, "empezar la captura del IPU7")
    }

    pub fn capturar(&self, e: &mut Enlace, r: &Registros, n: usize, indice: usize, bufer: u32) -> Result<(), Fallo> {
        self.juego(e, r, n, CAPTURAR, indice, bufer)
    }

    pub fn vaciar(&mut self, e: &mut Enlace, r: &Registros, n: usize) -> Result<(), Fallo> {
        self.mandar(e, r, n, VACIAR, 0, &[])?;
        self.esperar(e, r, n, R_VACIADO, "vaciar el flujo del IPU7")
    }

    pub fn cerrar_flujo(&mut self, e: &mut Enlace, r: &Registros, n: usize) -> Result<(), Fallo> {
        self.mandar(e, r, n, CERRAR, 0, &[])?;
        self.esperar(e, r, n, R_CERRADO, "cerrar el flujo del IPU7")
    }

    pub fn respuesta(&self, e: &mut Enlace, r: &Registros) -> Option<Respuesta> {
        e.recibir(r).map(|b| Respuesta::leer(&b))
    }
}
