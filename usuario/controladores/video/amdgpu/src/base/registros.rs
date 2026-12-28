//! Registros de la gráfica: el BAR 5 (registros), el BAR 2 (campanas) y las
//! bases de cada bloque según la tabla de descubrimiento. Lo que no cabe en el
//! BAR se alcanza por el par índice/dato de NBIF. El manejador atiende todo en
//! un solo hilo: el par de índice no necesita candado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use super::{Mapa, sfence};
use crate::dcn::generacion::{self, Generacion};
use crate::dcn::vista::{TAL_CUAL, Vista};
use crate::interfaz::{Bloque, Registros, RegistrosAbsolutos};

/// Palabra absoluta del índice indirecto de NBIF (recibe una dirección en
/// bytes) y la de su dato.
const INDICE_PCIE: u32 = 0x0e;
const DATO_PCIE: u32 = 0x0f;
/// Palabras absolutas del índice sobre la memoria de video (MM_INDEX, su dato
/// y la parte alta del índice).
const INDICE_MM: u32 = 0x00;
const DATO_MM: u32 = 0x01;
const INDICE_MM_ALTO: u32 = 0x06;
/// Bit del índice MM que dice que la dirección es de memoria de video.
const MM_EN_VIDEO: u32 = 1 << 31;

/// Cantidad de bloques de `Bloque`.
pub const BLOQUES: usize = 17;
/// Todos los bloques, en el orden de su discriminante.
pub const TODOS: [Bloque; BLOQUES] = [
    Bloque::Gc,
    Bloque::Mmhub,
    Bloque::Athub,
    Bloque::Hdp,
    Bloque::Osssys,
    Bloque::Sdma0,
    Bloque::Mp0,
    Bloque::Mp1,
    Bloque::Dmu,
    Bloque::Nbif,
    Bloque::Clka,
    Bloque::Clkb,
    Bloque::Thm,
    Bloque::Smuio,
    Bloque::Df,
    Bloque::Fuse,
    Bloque::Vcn,
];

/// Cuántos accesos a bloques que no existen se guardan para el informe.
const MAX_FALTAS: usize = 16;
/// Desde cuántos microsegundos la pausa duerme en lugar de girar.
const PAUSA_DORMIDA_US: u64 = 2000;

pub struct Mmio {
    registros: Mapa,
    campanas: Mapa,
    /// Bases en palabras de cada segmento de cada bloque; vacío si el bloque no
    /// está en la tabla de descubrimiento.
    bases: [Vec<u32>; BLOQUES],
    faltas: RefCell<Vec<String>>,
    /// En las gráficas que no son DCN 2.1, dónde está cada registro de pantalla.
    vista: Option<Vista>,
}

impl Mmio {
    pub fn nuevo(registros: Mapa, campanas: Mapa) -> Mmio {
        Mmio { registros, campanas, bases: Default::default(), faltas: RefCell::new(Vec::new()), vista: None }
    }

    /// Fija las bases de cada bloque (después de leer la tabla de descubrimiento).
    pub fn fijar_bases(&mut self, bases: [Vec<u32>; BLOQUES]) {
        self.bases = bases;
    }

    /// Desde aquí la pantalla se ve como una DCN 2.1. Lo anterior (la ROM del
    /// BIOS por SMUIO) ya debe estar leído. `cristal_khz`: la referencia de la
    /// pantalla según ese BIOS.
    pub fn poner_vista(&mut self, mut vista: Vista, cristal_khz: u32) {
        vista.medir(self, cristal_khz);
        self.vista = Some(vista);
    }

    /// Lee un registro del aparato sin pasar por la vista.
    pub fn leer_directo(&self, bloque: Bloque, segmento: usize, registro: u32) -> u32 {
        match self.palabra(bloque, segmento, registro) {
            Some(p) => self.leer_absoluto(p),
            None => u32::MAX,
        }
    }

    pub fn escribir_directo(&self, bloque: Bloque, segmento: usize, registro: u32, valor: u32) {
        if let Some(p) = self.palabra(bloque, segmento, registro) {
            self.escribir_absoluto(p, valor);
        }
    }

    /// El BAR de registros (dirección y largo en bytes), para quien lo use
    /// desde otro hilo mientras conserve este `Mmio`.
    pub fn vista_del_bar(&self) -> (usize, usize) {
        let largo = self.registros.largo();
        (self.registros.en(0, largo) as usize, largo)
    }

    /// Dónde está un registro dentro del BAR, en bytes, si se alcanza directo.
    pub fn en_bar(&self, bloque: Bloque, segmento: usize, registro: u32) -> Option<usize> {
        self.palabra(bloque, segmento, registro).and_then(|p| self.directo(p))
    }

    pub fn bases(&self, bloque: Bloque) -> &[u32] {
        &self.bases[bloque as usize]
    }

    /// Accesos a bloques o segmentos que la tabla no tiene, para el informe.
    pub fn faltas(&self) -> Vec<String> {
        self.faltas.borrow().clone()
    }

    fn palabra(&self, bloque: Bloque, segmento: usize, registro: u32) -> Option<u32> {
        let palabra = self.bases[bloque as usize].get(segmento).map(|b| b.wrapping_add(registro));
        if palabra.is_none() {
            let mut faltas = self.faltas.borrow_mut();
            let texto = format!("{:?}[{}]+{:#x}: la tabla de descubrimiento no tiene ese bloque o segmento", bloque, segmento, registro);
            if faltas.len() < MAX_FALTAS && !faltas.contains(&texto) {
                faltas.push(texto);
            }
        }
        palabra
    }

    /// Desplazamiento en el BAR, si la palabra cabe en él.
    fn directo(&self, palabra: u32) -> Option<usize> {
        let byte = (palabra as usize).checked_mul(4)?;
        (byte + 4 <= self.registros.largo()).then_some(byte)
    }

    /// Lee una palabra de la memoria de video por el índice MM (para lo que el
    /// BAR 0 no alcanza).
    pub fn leer_video_por_indice(&self, desplazamiento: u64) -> u32 {
        self.escribir_absoluto(INDICE_MM, (desplazamiento as u32) | MM_EN_VIDEO);
        self.escribir_absoluto(INDICE_MM_ALTO, (desplazamiento >> 31) as u32);
        self.leer_absoluto(DATO_MM)
    }
}

impl RegistrosAbsolutos for Mmio {
    fn leer_absoluto(&self, palabra: u32) -> u32 {
        match self.directo(palabra) {
            Some(d) => self.registros.leer32(d),
            None => {
                self.registros.escribir32(INDICE_PCIE as usize * 4, palabra.wrapping_mul(4));
                // Leer el índice asegura que llegó antes de usar el dato.
                let _ = self.registros.leer32(INDICE_PCIE as usize * 4);
                self.registros.leer32(DATO_PCIE as usize * 4)
            }
        }
    }

    fn escribir_absoluto(&self, palabra: u32, valor: u32) {
        match self.directo(palabra) {
            Some(d) => self.registros.escribir32(d, valor),
            None => {
                self.registros.escribir32(INDICE_PCIE as usize * 4, palabra.wrapping_mul(4));
                let _ = self.registros.leer32(INDICE_PCIE as usize * 4);
                self.registros.escribir32(DATO_PCIE as usize * 4, valor);
                let _ = self.registros.leer32(DATO_PCIE as usize * 4);
            }
        }
    }

    fn pausa_us(&self, us: u64) {
        if us >= PAUSA_DORMIDA_US {
            nv::hilo::dormir(Duracion::desde_us(us));
            return;
        }
        let fin = Instante::ahora().mas(Duracion::desde_us(us));
        while !fin.vencido() {
            core::hint::spin_loop();
        }
    }
}

impl Registros for Mmio {
    // Sin vista (Renoir y Cezanne) las direcciones ya son las suyas, y `TAL_CUAL`
    // solo se quita del segmento.
    fn leer(&self, bloque: Bloque, segmento: usize, registro: u32) -> u32 {
        match self.vista.as_ref().filter(|v| v.atiende(bloque)) {
            Some(v) => v.leer(self, bloque, segmento, registro),
            None => self.leer_directo(bloque, segmento & !TAL_CUAL, registro),
        }
    }

    fn escribir(&self, bloque: Bloque, segmento: usize, registro: u32, valor: u32) {
        match self.vista.as_ref().filter(|v| v.atiende(bloque)) {
            Some(v) => v.escribir(self, bloque, segmento, registro, valor),
            None => self.escribir_directo(bloque, segmento & !TAL_CUAL, registro, valor),
        }
    }

    fn campana32(&self, indice: u32, valor: u32) {
        let d = indice as usize * 4;
        if d + 4 <= self.campanas.largo() {
            self.campanas.escribir32(d, valor);
            sfence();
        }
    }

    fn campana64(&self, indice: u32, valor: u64) {
        let d = indice as usize * 4;
        if d + 8 <= self.campanas.largo() {
            self.campanas.escribir64(d, valor);
            sfence();
        }
    }

    fn generacion(&self) -> &Generacion {
        self.vista.as_ref().map_or(&generacion::CEZANNE, Vista::generacion)
    }

    fn dormir_us(&self, us: u64) {
        nv::hilo::dormir(Duracion::desde_us(us));
    }

    fn ahora_ns(&self) -> u64 {
        Instante::ahora().como_ns() as u64
    }
}
