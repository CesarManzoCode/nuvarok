//! La memoria prestada (HMC): el chip guarda en la del equipo el contexto de
//! cada cola. Se le da un descriptor de segmento paginado con una sola página,
//! que sobra para las colas de un puerto. Los formatos se cotejaron con los
//! encabezados de datos de Intel (I-077).

use alloc::format;

use controlador::pci::dma::publicar;
use controlador::pci::{Coherente, Dma, Registros};
use controlador::Fallo;

const LANTXOBJSZ: usize = 0xc2004;
const LANQMAX: usize = 0xc2008;
const LANRXOBJSZ: usize = 0xc200c;
const SDCMD: usize = 0xc0000;
const SDDATALOW: usize = 0xc0100;
const SDDATAHIGH: usize = 0xc0200;
const PDINV: usize = 0xc0300;
const SD_ESCRIBIR: u32 = 1 << 31;
/// Páginas que describe el descriptor de segmento.
const PAGINAS_POR_SD: u32 = 512;

/// Bytes de un contexto de envío y de uno de recepción.
pub const CTX_TX: usize = 128;
pub const CTX_RX: usize = 32;

/// Pone `ancho` bits de `valor` desde el bit `desde` de `b`.
pub fn poner_bits(b: &mut [u8], desde: usize, ancho: usize, valor: u64) {
    for i in 0..ancho.min(64) {
        let bit = desde + i;
        let Some(byte) = b.get_mut(bit / 8) else { return };
        let m = 1u8 << (bit % 8);
        if valor >> i & 1 != 0 {
            *byte |= m;
        } else {
            *byte &= !m;
        }
    }
}

pub struct Hmc {
    directorio: Coherente,
    pagina: Coherente,
}

impl Hmc {
    pub fn nueva(dma: &Dma) -> Result<Hmc, Fallo> {
        Ok(Hmc { directorio: dma.coherente(4096)?, pagina: dma.coherente(4096)? })
    }

    /// Dónde empieza el contexto de recepción dentro de la página.
    fn base_rx(colas: u16) -> usize {
        (usize::from(colas) * CTX_TX).next_multiple_of(512)
    }

    /// Reparte la memoria entre `colas` pares y la entrega al chip.
    pub fn programar(&self, r: &Registros, pf: u32, colas: u16) -> Result<(), Fallo> {
        let tx = r.leer32(LANTXOBJSZ) & 0xf;
        let rx = r.leer32(LANRXOBJSZ) & 0xf;
        let maximo = r.leer32(LANQMAX) & 0x7ff;
        if 1usize << tx != CTX_TX || 1usize << rx != CTX_RX || u32::from(colas) > maximo {
            return Err(Fallo::no_soportado(&format!(
                "la memoria de contextos de este chip (tamaños 2^{tx} y 2^{rx}, hasta {maximo} colas)"
            )));
        }
        let base_rx = Hmc::base_rx(colas);
        if base_rx + usize::from(colas) * CTX_RX > 4096 {
            return Err(Fallo::no_soportado("tantas colas en una sola página de contextos"));
        }
        self.pagina.poner_cero(0, 4096);
        self.directorio.poner_cero(0, 4096);
        self.directorio.escribir(0, self.pagina.bus() | 1);
        publicar();
        // Las bases van en unidades de 512 bytes.
        let pf = pf as usize & 0xf;
        r.escribir32(0xc6200 + pf * 4, 0);
        r.escribir32(0xc6300 + pf * 4, u32::from(colas));
        r.escribir32(0xc6400 + pf * 4, (base_rx / 512) as u32);
        r.escribir32(0xc6500 + pf * 4, u32::from(colas));
        // Sin FCoE: sus dos regiones quedan vacías, detrás de las nuestras.
        for (base, cuenta) in [(0xc6600, 0xc6700), (0xc6800, 0xc6900)] {
            r.escribir32(base + pf * 4, 8);
            r.escribir32(cuenta + pf * 4, 0);
        }
        let d = self.directorio.bus();
        r.escribir32(SDDATAHIGH, (d >> 32) as u32);
        r.escribir32(SDDATALOW, d as u32 | PAGINAS_POR_SD << 2 | 1);
        r.escribir32(SDCMD, SD_ESCRIBIR);
        r.escribir32(PDINV, 0);
        r.asentar(LANQMAX);
        Ok(())
    }

    /// Retira el descriptor: el chip deja de tocar la memoria.
    pub fn retirar(&self, r: &Registros) {
        r.escribir32(SDDATAHIGH, 0);
        r.escribir32(SDDATALOW, PAGINAS_POR_SD << 2);
        r.escribir32(SDCMD, SD_ESCRIBIR);
        r.asentar(LANQMAX);
    }

    pub fn contexto_tx(&self, cola: u16, ctx: &[u8; CTX_TX]) {
        self.pagina.copiar_a(usize::from(cola) * CTX_TX, ctx);
        publicar();
    }

    pub fn contexto_rx(&self, colas: u16, cola: u16, ctx: &[u8; CTX_RX]) {
        self.pagina.copiar_a(Hmc::base_rx(colas) + usize::from(cola) * CTX_RX, ctx);
        publicar();
    }
}
