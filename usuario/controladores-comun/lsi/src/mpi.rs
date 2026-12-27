//! Lo que comparten las generaciones MPI (Fusion-MPT 1, MPI 2.x y, en las
//! respuestas, MPI3): las listas de tramos con sus cadenas y cómo se lee el
//! final de una orden SCSI.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use controlador::pci::Tramo;
use scsi::Resultado;

use crate::memoria::{poner, poner32, poner64};

// --- Listas de tramos --------------------------------------------------------

const MPI_ULTIMO_DEL_SEGMENTO: u8 = 0x80;
const MPI_FIN_DE_BUFER: u8 = 0x40;
const MPI_SIMPLE: u8 = 0x10;
const MPI_CADENA: u8 = 0x30;
const MPI_AL_APARATO: u8 = 0x04;
const MPI_DIRECCION64: u8 = 0x02;
const MPI_FIN_DE_LISTA: u8 = 0x01;
/// Bytes de un elemento de 64 bits, simple o de cadena.
const MPI_ELEMENTO: usize = 12;
/// El largo de un elemento simple son 24 bits.
pub const MPI_BYTES_ELEMENTO: u32 = 1 << 20;

const IEEE_CADENA: u8 = 0x80;
const IEEE_FIN_DE_LISTA: u8 = 0x40;
const IEEE_ELEMENTO: usize = 16;

/// Dónde se arma una lista: la trama de la orden y el área de sus cadenas.
pub struct Lista<'a> {
    /// La trama de la orden; la lista empieza en `desde`.
    pub trama: &'a mut [u8],
    pub desde: usize,
    /// Segmentos de cadena, seguidos, de `segmento` bytes, y dónde los ve el aparato.
    pub cadenas: &'a mut [u8],
    pub cadenas_bus: u64,
    pub segmento: usize,
}

/// Cuántos tramos caben con elementos de `elemento` bytes: cada segmento que no
/// sea el último da uno a la cadena.
pub fn caben(principal: usize, segmento: usize, segmentos: usize, elemento: usize) -> usize {
    let en_principal = principal / elemento;
    let por_segmento = segmento / elemento;
    if segmentos == 0 || por_segmento == 0 {
        return en_principal;
    }
    en_principal.saturating_sub(1) + segmentos.saturating_mul(por_segmento - 1) + 1
}

pub const fn elemento_mpi() -> usize {
    MPI_ELEMENTO
}

pub const fn elemento_ieee() -> usize {
    IEEE_ELEMENTO
}

/// Cuántos elementos van en cada segmento, el principal primero. Los que no son
/// el último reservan su hueco para la cadena. `None` si no caben.
fn repartir(total: usize, principal: usize, por_segmento: usize, segmentos: usize) -> Option<Vec<usize>> {
    let mut reparto = Vec::new();
    let mut quedan = total;
    let mut cabe = principal;
    loop {
        if quedan <= cabe {
            reparto.push(quedan);
            return Some(reparto);
        }
        if reparto.len() >= segmentos || cabe < 2 {
            return None;
        }
        reparto.push(cabe - 1);
        quedan -= cabe - 1;
        cabe = por_segmento;
    }
}

fn no_cabe(n: usize) -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos no caben en la lista de la orden", n))
}

impl Lista<'_> {
    fn repartir(&self, n: usize, elemento: usize) -> Result<Vec<usize>, FalloOrden> {
        let principal = self.trama.len().saturating_sub(self.desde) / elemento;
        let por_segmento = self.segmento / elemento;
        let segmentos = if self.segmento == 0 { 0 } else { self.cadenas.len() / self.segmento };
        repartir(n, principal, por_segmento, segmentos).ok_or_else(|| no_cabe(n))
    }

    /// Elementos MPI de 64 bits (MPI 1 y 2.0). `escribir`: los datos van al
    /// aparato. Devuelve el `ChainOffset` de la trama, en palabras de 32 bits.
    /// Sin tramos deja un elemento vacío que cierra la lista.
    pub fn mpi(&mut self, tramos: &[Tramo], escribir: bool) -> Result<u8, FalloOrden> {
        let sentido = if escribir { MPI_AL_APARATO } else { 0 };
        let fin = MPI_SIMPLE | MPI_ULTIMO_DEL_SEGMENTO | MPI_FIN_DE_BUFER | MPI_FIN_DE_LISTA | MPI_DIRECCION64;
        if tramos.is_empty() {
            poner32(self.trama, self.desde, u32::from(fin) << 24);
            return Ok(0);
        }
        let reparto = self.repartir(tramos.len(), MPI_ELEMENTO)?;
        let mut tramo = tramos.iter();
        let mut desplazamiento_cadena = 0;
        for (s, &n) in reparto.iter().enumerate() {
            let ultimo = s + 1 == reparto.len();
            let base = if s == 0 { self.desde } else { 0 };
            let destino: &mut [u8] = if s == 0 {
                self.trama
            } else {
                let inicio = (s - 1) * self.segmento;
                self.cadenas.get_mut(inicio..inicio + self.segmento).ok_or_else(|| no_cabe(tramos.len()))?
            };
            for i in 0..n {
                let Some(t) = tramo.next() else { break };
                let marcas = match (i + 1 == n, ultimo) {
                    (true, true) => fin,
                    (true, false) => MPI_SIMPLE | MPI_ULTIMO_DEL_SEGMENTO | MPI_DIRECCION64,
                    _ => MPI_SIMPLE | MPI_DIRECCION64,
                } | sentido;
                let d = base + i * MPI_ELEMENTO;
                poner32(destino, d, u32::from(marcas) << 24 | (t.largo as u32 & 0x00ff_ffff));
                poner64(destino, d + 4, t.bus);
            }
            if !ultimo {
                // La cadena dice cuánto mide el segmento siguiente y dónde está su cadena.
                let siguiente = reparto[s + 1];
                let tiene_cadena = s + 2 < reparto.len();
                let bytes = (siguiente + usize::from(tiene_cadena)) * MPI_ELEMENTO;
                let proxima = if tiene_cadena { (siguiente * MPI_ELEMENTO / 4) as u8 } else { 0 };
                let d = base + n * MPI_ELEMENTO;
                poner(destino, d, &(bytes as u16).to_le_bytes());
                poner(destino, d + 2, &[proxima, MPI_CADENA | MPI_DIRECCION64]);
                poner64(destino, d + 4, self.cadenas_bus + (s * self.segmento) as u64);
                if s == 0 {
                    desplazamiento_cadena = (d / 4) as u8;
                }
            }
        }
        Ok(desplazamiento_cadena)
    }

    /// Elementos IEEE de 64 bits (MPI 2.5 y 2.6). Devuelve el `ChainOffset` de
    /// la trama, en unidades de 16 bytes.
    pub fn ieee(&mut self, tramos: &[Tramo]) -> Result<u8, FalloOrden> {
        if tramos.is_empty() {
            poner(self.trama, self.desde + 15, &[IEEE_FIN_DE_LISTA]);
            return Ok(0);
        }
        let reparto = self.repartir(tramos.len(), IEEE_ELEMENTO)?;
        let mut tramo = tramos.iter();
        let mut desplazamiento_cadena = 0;
        for (s, &n) in reparto.iter().enumerate() {
            let ultimo = s + 1 == reparto.len();
            let base = if s == 0 { self.desde } else { 0 };
            let destino: &mut [u8] = if s == 0 {
                self.trama
            } else {
                let inicio = (s - 1) * self.segmento;
                self.cadenas.get_mut(inicio..inicio + self.segmento).ok_or_else(|| no_cabe(tramos.len()))?
            };
            for i in 0..n {
                let Some(t) = tramo.next() else { break };
                let d = base + i * IEEE_ELEMENTO;
                poner64(destino, d, t.bus);
                poner32(destino, d + 8, t.largo as u32);
                poner32(destino, d + 12, 0);
                if i + 1 == n && ultimo {
                    poner(destino, d + 15, &[IEEE_FIN_DE_LISTA]);
                }
            }
            if !ultimo {
                let siguiente = reparto[s + 1];
                let tiene_cadena = s + 2 < reparto.len();
                let bytes = (siguiente + usize::from(tiene_cadena)) * IEEE_ELEMENTO;
                let d = base + n * IEEE_ELEMENTO;
                poner64(destino, d, self.cadenas_bus + (s * self.segmento) as u64);
                poner32(destino, d + 8, bytes as u32);
                poner32(destino, d + 12, 0);
                // Largo, dos reservados, desplazamiento de la siguiente y marcas.
                poner(destino, d + 14, &[if tiene_cadena { siguiente as u8 } else { 0 }, IEEE_CADENA]);
                if s == 0 {
                    desplazamiento_cadena = (d / IEEE_ELEMENTO) as u8;
                }
            }
        }
        Ok(desplazamiento_cadena)
    }
}

// --- Cómo terminó una orden SCSI --------------------------------------------

pub const IOC_BIEN: u16 = 0x0000;
pub const IOC_OCUPADA: u16 = 0x0002;
pub const IOC_SIN_RECURSOS: u16 = 0x0006;
pub const IOC_RECUPERADO: u16 = 0x0040;
const IOC_BUS_INVALIDO: u16 = 0x0041;
const IOC_DESTINO_INVALIDO: u16 = 0x0042;
const IOC_NO_ESTA: u16 = 0x0043;
const IOC_DE_MAS: u16 = 0x0044;
pub const IOC_DE_MENOS: u16 = 0x0045;
const IOC_ERROR_DE_DATOS: u16 = 0x0046;
const IOC_PROTOCOLO: u16 = 0x0047;
const IOC_TAREA_TERMINADA: u16 = 0x0048;
const IOC_RESTO_NO_CUADRA: u16 = 0x0049;
const IOC_TERMINADA_POR_IOC: u16 = 0x004b;
const IOC_TERMINADA_DE_FUERA: u16 = 0x004c;

/// `SCSIState`.
const SENTIDO_VALIDO: u8 = 0x01;
const SIN_ESTADO: u8 = 0x04;
const TERMINADA: u8 = 0x08;

/// Lo que dice una respuesta SCSI.
pub struct Final<'a> {
    pub ioc: u16,
    pub registro: u32,
    pub estado: u8,
    pub situacion: u8,
    pub transferidos: u32,
    pub sentido: &'a [u8],
}

/// La respuesta de una orden de `largo` bytes, en términos SCSI.
pub fn resultado(largo: u32, f: &Final) -> Result<Resultado, FalloOrden> {
    let ioc = f.ioc & 0x7fff;
    let texto = |que: &str| format!("{} (IOCStatus {:#06x}, LogInfo {:#010x}, SCSIState {:#04x})", que, ioc, f.registro, f.situacion);
    let fallo = |clase, que: &str| Err(FalloOrden::nuevo(clase, texto(que)));
    match ioc {
        IOC_BIEN | IOC_RECUPERADO | IOC_DE_MENOS => {
            if f.situacion & TERMINADA != 0 {
                return fallo(ClaseFallo::Enlace, "la controladora terminó la orden");
            }
            if f.situacion & SIN_ESTADO != 0 {
                return fallo(ClaseFallo::Enlace, "el disco no contestó con un estado");
            }
            let sentido = if f.situacion & SENTIDO_VALIDO != 0 { f.sentido.to_vec() } else { Vec::new() };
            Ok(Resultado { estado: f.estado, sentido, resto: largo.saturating_sub(f.transferidos) })
        }
        IOC_OCUPADA | IOC_SIN_RECURSOS => fallo(ClaseFallo::NoLista, "la controladora está ocupada"),
        IOC_BUS_INVALIDO | IOC_DESTINO_INVALIDO | IOC_NO_ESTA => fallo(ClaseFallo::Ausente, "el disco no está"),
        IOC_DE_MAS => fallo(ClaseFallo::Enlace, "el disco mandó más de lo pedido"),
        IOC_ERROR_DE_DATOS | IOC_PROTOCOLO | IOC_RESTO_NO_CUADRA => fallo(ClaseFallo::Enlace, "error en la transferencia"),
        IOC_TAREA_TERMINADA | IOC_TERMINADA_POR_IOC | IOC_TERMINADA_DE_FUERA => fallo(ClaseFallo::Cancelada, "la orden fue abortada"),
        _ => fallo(ClaseFallo::Aparato, "la controladora rechazó la orden"),
    }
}
