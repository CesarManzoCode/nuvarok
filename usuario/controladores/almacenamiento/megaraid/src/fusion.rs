//! Las Fusion (SAS2208 en adelante): IOC INIT, tramas de petición de 256 bytes,
//! cola de respuestas y las órdenes MFI envueltas en una petición.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{FalloOrden, Sentido};
use controlador::pci::{Coherente, Dma, Registros, Tramo};
use controlador::{Fallo, espera};
use lsi::memoria::{poner, poner16, poner32, poner64};
use lsi::mpi::{Lista, elemento_ieee};

use crate::chip::{self, Modelo};
use crate::ordenes::{INIT, NO_PONER_EN_COLA, SIN_ESTADO};

/// Bytes de una trama de petición; los datos se listan desde `LISTA`.
pub const TRAMA: usize = 256;
pub const LISTA: usize = 0x80;
/// Bytes de los segmentos de cadena: lo que todo firmware admite.
pub const CADENA: usize = 1024;

pub const FUNCION_SCSI_TAREA: u8 = 0x01;
pub const FUNCION_MFI: u8 = 0xf0;
pub const FUNCION_VOLUMEN: u8 = 0xf1;

/// Tipos de petición (bits 1 a 4 del descriptor).
pub const PETICION_SCSI: u8 = 0x00 << 1;
const PETICION_MFA: u8 = 0x01 << 1;
pub const PETICION_PRIORITARIA: u8 = 0x03 << 1;
pub const PETICION_VOLUMEN: u8 = 0x07 << 1;

pub struct Colas {
    /// Trama 0 sin uso: la del SMID n está en `n * TRAMA`.
    pub tramas: Coherente,
    pub cadenas: Coherente,
    respuestas: Coherente,
    profundidad: usize,
    siguiente: usize,
    pub combinadas: bool,
}

/// Prepara las colas y manda IOC INIT. `ordenes`: las que el firmware admite;
/// `fichas`: las que se usarán.
pub fn iniciar(r: &Registros, m: Modelo, dma: &Dma, ordenes: u32, fichas: u16) -> Result<Colas, Fallo> {
    let profundidad = (ordenes.min(8192) as usize).next_multiple_of(16) * 2;
    let smids = usize::from(fichas) + 4;
    let colas = Colas {
        tramas: dma.coherente((smids + 1) * TRAMA)?,
        cadenas: dma.coherente(usize::from(fichas) * CADENA)?,
        respuestas: dma.coherente(profundidad * 8)?,
        profundidad,
        siguiente: 0,
        // Con muchos vectores el índice de respuestas va por otro registro.
        combinadas: {
            let con_msix = chip::estado(r)? & 0x0400_0000 != 0;
            let vectores = ((r.leer32(chip::DATOS_2) & 0x003f_c000) >> 14) + 1;
            con_msix && match m {
                Modelo::Invader => vectores > 8,
                Modelo::Ventura => vectores > 16,
                _ => false,
            }
        },
    };
    for i in 0..profundidad {
        colas.respuestas.escribir(i * 8, u64::MAX);
    }
    // El mensaje IOC INIT y, delante, la trama MFI que lo lleva.
    let arranque = dma.coherente(4096)?;
    let mut ioc = [0u8; 0x48];
    ioc[0] = 0x04; // controlador del equipo
    ioc[3] = 0x02; // IOC INIT
    poner16(&mut ioc, 0x0c, 0x0200);
    poner16(&mut ioc, 0x0e, 0x1000);
    ioc[0x16] = 12;
    ioc[0x17] = 1;
    poner16(&mut ioc, 0x1a, (TRAMA / 4) as u16);
    poner16(&mut ioc, 0x1c, profundidad as u16);
    poner64(&mut ioc, 0x28, colas.tramas.bus());
    poner64(&mut ioc, 0x30, colas.respuestas.bus());
    arranque.copiar_a(1024, &ioc);
    let mut mfi = [0u8; 64];
    mfi[0] = INIT;
    mfi[2] = SIN_ESTADO;
    // Capacidades: más vectores (bit 1) y órdenes de seguridad (bit 6).
    let capacidades = if m == Modelo::Thunderbolt { 1 << 6 } else { 1 << 1 | 1 << 6 };
    poner32(&mut mfi, 0x04, capacidades);
    poner16(&mut mfi, 0x10, NO_PONER_EN_COLA);
    poner32(&mut mfi, 0x14, ioc.len() as u32);
    poner32(&mut mfi, 0x18, (arranque.bus() + 1024) as u32);
    arranque.copiar_a(0, &mfi);
    controlador::pci::dma::publicar();
    chip::avisos(r, m, false);
    chip::entregar_fusion(r, arranque.bus() as u32 | u32::from(PETICION_MFA), 0);
    let mut fin = [SIN_ESTADO];
    let llego = espera::hasta(180_000_000, || {
        controlador::pci::dma::recoger();
        arranque.copiar_de(2, &mut fin);
        fin[0] != SIN_ESTADO
    });
    if !llego {
        return Err(Fallo::plazo("IOC INIT"));
    }
    if fin[0] != 0 {
        return Err(Fallo::protocolo(format!("IOC INIT: el firmware contestó {:#04x}", fin[0])));
    }
    Ok(colas)
}

impl Colas {
    /// Escribe la trama de `smid` y la entrega con su descriptor.
    pub fn entregar(&self, r: &Registros, smid: u16, trama: &[u8], tipo: u8, asa: u16) {
        let desde = usize::from(smid) * TRAMA;
        self.tramas.poner_cero(desde, TRAMA);
        self.tramas.copiar_a(desde, &trama[..trama.len().min(TRAMA)]);
        controlador::pci::dma::publicar();
        let [a, b] = smid.to_le_bytes();
        chip::entregar_fusion(r, u32::from_le_bytes([tipo, 0, a, b]), u32::from(asa) << 16);
    }

    /// Envuelve la trama MFI que está en `mfi_bus`.
    pub fn envolver(&self, r: &Registros, smid: u16, mfi_bus: u64) {
        let mut t = [0u8; TRAMA];
        t[2] = (LISTA / 16) as u8;
        t[3] = FUNCION_MFI;
        t[0x14] = (LISTA / 4) as u8;
        poner64(&mut t, LISTA, mfi_bus);
        poner32(&mut t, LISTA + 8, CADENA as u32);
        // Elemento de cadena a memoria del equipo vista por el IOC.
        poner(&mut t, LISTA + 15, &[0x83]);
        self.entregar(r, smid, &t, PETICION_SCSI, 0);
    }

    /// Los SMID contestados; avanza la cola.
    pub fn respuestas(&mut self, r: &Registros) -> Vec<u16> {
        let mut smids = Vec::new();
        controlador::pci::dma::recoger();
        while smids.len() < self.profundidad {
            let d = self.siguiente * 8;
            let (bajo, alto) = (self.respuestas.leer32(d), self.respuestas.leer32(d + 4));
            if bajo as u8 & 0x0f == 0x0f || bajo == u32::MAX || alto == u32::MAX {
                break;
            }
            smids.push((bajo >> 16) as u16);
            self.respuestas.escribir(d, u64::MAX);
            self.siguiente = (self.siguiente + 1) % self.profundidad;
        }
        if !smids.is_empty() {
            chip::puestas(r, self.combinadas, self.siguiente as u32);
        }
        smids
    }

    /// `(estado, estado SCSI)` que el firmware dejó en la trama de `smid`.
    pub fn final_de(&self, smid: u16) -> (u8, u8) {
        let mut b = [0u8; 2];
        self.tramas.copiar_de(usize::from(smid) * TRAMA + 0x60 + 22, &mut b);
        (b[1], b[0])
    }

    /// Los datos de una orden: dos huecos de la trama y una cadena.
    pub fn listar(&self, m: Modelo, trama: &mut [u8; TRAMA], ficha: u16, tramos: &[Tramo]) -> Result<(), FalloOrden> {
        let n = tramos.len();
        let principal = (TRAMA - LISTA) / elemento_ieee();
        let desde = usize::from(ficha) * CADENA;
        let mut cadena = alloc::vec![0u8; CADENA];
        if n <= principal {
            let mut l = Lista { trama: &mut trama[..], desde: LISTA, cadenas: &mut [], cadenas_bus: 0, segmento: 0 };
            l.ieee(tramos)?;
        } else {
            let en_principal = principal - 1;
            if (n - en_principal) * elemento_ieee() > CADENA {
                return Err(FalloOrden::no_soportado("una orden con tantos tramos"));
            }
            for (i, t) in tramos.iter().enumerate() {
                let (destino, d): (&mut [u8], usize) = if i < en_principal {
                    (&mut trama[..], LISTA + i * elemento_ieee())
                } else {
                    (&mut cadena[..], (i - en_principal) * elemento_ieee())
                };
                poner64(destino, d, t.bus);
                poner32(destino, d + 8, t.largo as u32);
                if i + 1 == n {
                    poner(destino, d + 15, &[0x40]);
                }
            }
            let d = LISTA + en_principal * elemento_ieee();
            poner64(trama, d, self.cadenas.bus_en(desde));
            poner32(trama, d + 8, ((n - en_principal) * elemento_ieee()) as u32);
            poner(trama, d + 15, &[if m == Modelo::Thunderbolt { 0x83 } else { 0x80 }]);
            trama[2] = ((TRAMA - elemento_ieee()) / elemento_ieee()) as u8;
            self.cadenas.copiar_a(desde, &cadena);
        }
        // Las de antes de Invader no usan la marca de fin.
        if m == Modelo::Thunderbolt {
            for i in 0..n.min(principal - 1) {
                trama[LISTA + i * elemento_ieee() + 15] = 0;
            }
        }
        Ok(())
    }
}

/// Cuántos tramos caben en una orden.
pub fn tramos_por_orden() -> u32 {
    ((TRAMA - LISTA) / elemento_ieee() - 1 + CADENA / elemento_ieee()) as u32
}

/// La petición de una orden SCSI a un volumen o a un disco expuesto. Devuelve
/// el tipo de descriptor y el asa que van en él.
#[allow(clippy::too_many_arguments)]
pub fn peticion(t: &mut [u8; TRAMA], m: Modelo, volumen: bool, id: u8, lun: u64, cdb: &[u8], sentido: Sentido, largo: u32, sentido_bus: u64, sentido_largo: u8, tramos: usize) -> (u8, u16) {
    // Las lecturas y escrituras de un volumen llevan su propio tipo de petición.
    let entrada_salida = volumen && matches!(cdb.first(), Some(0x08 | 0x0a | 0x28 | 0x2a | 0x88 | 0x8a | 0xa8 | 0xaa));
    let asa = if volumen { u16::from(id) } else { 0xffff };
    poner16(t, 0x00, asa);
    t[3] = FUNCION_VOLUMEN;
    poner32(t, 0x0c, sentido_bus as u32);
    // Direcciones de 64 bits.
    poner16(t, 0x10, 0x0002);
    t[0x12] = sentido_largo;
    t[0x14] = (LISTA / 4) as u8;
    poner32(t, 0x1c, largo);
    poner16(t, 0x24, cdb.len() as u16);
    // El firmware solo mira el byte 1 del LUN.
    t[0x35] = lun.to_be_bytes()[1];
    let direccion = match sentido {
        Sentido::Ninguno => 0,
        Sentido::DelAparato => 0x0200_0000,
        Sentido::AlAparato => 0x0100_0000,
    };
    poner32(t, 0x3c, direccion);
    poner(t, 0x40, cdb);
    // Contexto de RAID, desde 0x60.
    poner16(t, 0x62, 180);
    poner16(t, 0x66, u16::from(id));
    if !volumen {
        // Subtipo «disco del sistema».
        t[0x78] = 1 << 4;
    }
    if entrada_salida && m != Modelo::Thunderbolt {
        // Tipo CUDA y un segmento; el número de secuencia habilitado.
        t[0x60] = 0x12;
        if m == Modelo::Ventura {
            poner16(t, 0x64, 0x0010);
        } else {
            t[0x64] = 0x08;
        }
    }
    if m == Modelo::Ventura {
        poner16(t, 0x7c, tramos.min(0x0fff) as u16);
    } else {
        t[0x79] = tramos as u8;
        t[0x7e] = (tramos >> 8) as u8;
    }
    (if entrada_salida { PETICION_VOLUMEN } else { PETICION_SCSI }, asa)
}
