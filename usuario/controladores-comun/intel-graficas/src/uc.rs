//! El firmware de los microcontroladores de la gráfica: el GuC, que reparte los
//! trabajos entre los motores, y el HuC, que ayuda a los de video. Aquí se lee
//! su archivo y se copia a la memoria protegida (WOPCM), de donde arrancan. Lo
//! firma Intel y lo comprueba el propio hardware.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::gt::Gt;
use crate::memoria::{Bufer, Gestor, Vista};
use crate::mmio::{Mmio, con_mascara, sin_mascara};

/// Lo que mide la cabecera que lleva todo firmware firmado.
const CABECERA: usize = 128;
/// La marca de los que vienen dentro de un paquete con varias partes.
const PAQUETE: &[u8; 4] = b"$CPD";
const ENTRADA_PAQUETE: usize = 24;

const DMA_ORIGEN: u32 = 0xc300;
const DMA_DESTINO: u32 = 0xc308;
const DMA_LARGO: u32 = 0xc310;
const DMA_CONTROL: u32 = 0xc314;
const DMA_ARRANCAR: u32 = 1 << 0;
const DMA_ES_GUC: u32 = 1 << 4;
const DMA_ES_HUC: u32 = 1 << 9;
const DMA_EN_GGTT: u32 = 8 << 16;
const DMA_EN_WOPCM: u32 = 7 << 16;
/// Dónde quiere el GuC su código, dentro de su parte.
const GUC_EN_WOPCM: u32 = 0x2000;

const WOPCM_INICIO: u32 = 0xc340;
const WOPCM_INICIO_VALIDO: u32 = 1 << 0;
const WOPCM_CARGA_GUC: u32 = 1 << 1;
const WOPCM_INICIO_MASCARA: u32 = 0xffff_c000;
const WOPCM_LARGO: u32 = 0xc050;
const WOPCM_LARGO_FIJO: u32 = 1 << 0;
const WOPCM_LARGO_MASCARA: u32 = 0xffff_f000;
const KIB: u32 = 1024;
/// Lo que el hardware aparta arriba para los contextos.
const WOPCM_CONTEXTOS: u32 = 36 * KIB;
const WOPCM_APARTADO: u32 = 16 * KIB;
/// Lo que el GuC usa además de su código: lo apartado y su pila.
const GUC_DE_MAS: u32 = 24 * KIB;

/// Los archivos de cada gráfica, por orden de preferencia: el GuC y el HuC.
pub fn nombres(chip: &Chip) -> (&'static [&'static str], &'static [&'static str]) {
    match chip.familia {
        Familia::Dg2 => (&["i915/dg2_guc_70.bin"], &["i915/dg2_huc_gsc.bin"]),
        Familia::MeteorLake | Familia::ArrowLake => (&["i915/mtl_guc_70.bin"], &["i915/mtl_huc_gsc.bin"]),
        Familia::LunarLake => (&["xe/lnl_guc_70.bin"], &["xe/lnl_huc.bin"]),
        Familia::Battlemage => (&["xe/bmg_guc_70.bin"], &["xe/bmg_huc.bin"]),
        Familia::PantherLake => (&["xe/ptl_guc_70.bin"], &["xe/ptl_huc.bin"]),
        _ => (&[], &[]),
    }
}

/// Un archivo leído: su nombre y lo que trae.
pub type Archivo = (String, Vec<u8>);

/// Un firmware ya comprobado.
pub struct Imagen {
    pub nombre: String,
    pub datos: Vec<u8>,
    /// Dónde empieza su parte firmada, y cuánto mide el código.
    css: usize,
    codigo: usize,
    /// Mayor, menor y parche.
    pub version: (u32, u32, u32),
    /// Memoria propia que pide el GuC.
    pub privada: u32,
}

fn palabra(datos: &[u8], d: usize) -> Option<u32> {
    let b = datos.get(d..d.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Dónde está una parte de un paquete.
pub fn parte(datos: &[u8], nombre: &str) -> Option<usize> {
    if datos.get(..4)? != PAQUETE {
        return None;
    }
    let cuantas = palabra(datos, 4)? as usize;
    let cabecera = usize::from(*datos.get(10)?);
    (0..cuantas.min(64)).find_map(|i| {
        let d = cabecera + i * ENTRADA_PAQUETE;
        let suyo = datos.get(d..d + 12)?;
        let largo = suyo.iter().position(|&b| b == 0).unwrap_or(12);
        (&suyo[..largo] == nombre.as_bytes()).then(|| palabra(datos, d + 12).map(|o| (o & 0x1ff_ffff) as usize)).flatten()
    })
}

impl Imagen {
    pub fn leer(nombre: &str, datos: Vec<u8>) -> Result<Imagen, Fallo> {
        let malo = |que: &str| Fallo::protocolo(format!("el firmware «{nombre}» {que}"));
        // El del HuC viene en un paquete; el del GuC, suelto.
        let css = if datos.starts_with(PAQUETE) { parte(&datos, "huc_fw").ok_or_else(|| malo("no trae la parte «huc_fw»"))? } else { 0 };
        let p = |i: usize| palabra(&datos, css.checked_add(i * 4)?);
        let campos = || Some((p(1)?, p(6)?, p(7)?, p(8)?, p(9)?, p(16)?, p(30)?));
        let (cabecera, total, clave, modulo, exponente, version, privada) = campos().ok_or_else(|| malo("está cortado"))?;
        let fija = cabecera.checked_sub(clave).and_then(|x| x.checked_sub(modulo)).and_then(|x| x.checked_sub(exponente));
        if fija != Some(CABECERA as u32 / 4) {
            return Err(malo(&format!("tiene una cabecera de {cabecera} palabras que no cuadra con su firma")));
        }
        let codigo = total.checked_sub(cabecera).ok_or_else(|| malo("mide menos que su cabecera"))? as usize * 4;
        if css + CABECERA + codigo + clave as usize * 4 > datos.len() {
            return Err(malo("está cortado"));
        }
        let version = (version >> 16 & 0xff, version >> 8 & 0xff, version & 0xff);
        Ok(Imagen { nombre: nombre.to_string(), datos, css, codigo, version, privada })
    }

    /// Lo que ocupa en la memoria protegida.
    fn ocupa(&self) -> u32 {
        (CABECERA + self.codigo) as u32
    }

    /// Dónde está su firma, desde el principio del archivo.
    pub fn firma(&self) -> u32 {
        (self.css + CABECERA + self.codigo) as u32
    }

    /// La deja en un búfer que los microcontroladores alcanzan.
    pub fn subir(&self, mmio: &Mmio, gestor: &mut Gestor) -> Result<Bufer, Fallo> {
        let b = gestor.crear(mmio, self.datos.len() as u64, true)?;
        match Vista::nueva(&b.memoria, b.bytes) {
            Ok(v) => {
                for (i, t) in self.datos.chunks(4).enumerate() {
                    let mut p = [0u8; 4];
                    p[..t.len()].copy_from_slice(t);
                    v.escribir32(i * 4, u32::from_le_bytes(p));
                }
                Ok(b)
            }
            Err(f) => {
                gestor.soltar(mmio, b);
                Err(f)
            }
        }
    }

    /// Copia el código a la memoria protegida. Hay que estar despierto.
    fn copiar(&self, gt: &Gt, en: &Bufer, destino: u32, cual: u32) -> Result<(), Fallo> {
        let origen = en.ggtt + self.css as u64;
        controlador::pci::dma::barrera();
        gt.escribir(DMA_ORIGEN, origen as u32);
        gt.escribir(DMA_ORIGEN + 4, (origen >> 32) as u32 | DMA_EN_GGTT);
        gt.escribir(DMA_DESTINO, destino);
        gt.escribir(DMA_DESTINO + 4, DMA_EN_WOPCM);
        gt.escribir(DMA_LARGO, self.ocupa());
        gt.escribir(DMA_CONTROL, con_mascara(cual | DMA_ARRANCAR));
        let fin = gt.esperar(&format!("copiar «{}» a la memoria protegida", self.nombre), DMA_CONTROL, DMA_ARRANCAR, 0, 100_000);
        gt.escribir(DMA_CONTROL, sin_mascara(cual));
        fin.map(|_| ())
    }

    pub fn copiar_guc(&self, gt: &Gt, en: &Bufer) -> Result<(), Fallo> {
        self.copiar(gt, en, GUC_EN_WOPCM, DMA_ES_GUC)
    }

    pub fn copiar_huc(&self, gt: &Gt, en: &Bufer) -> Result<(), Fallo> {
        self.copiar(gt, en, 0, DMA_ES_HUC)
    }
}

/// Reparte la memoria protegida entre los dos. Solo se puede una vez por
/// encendido: si ya está hecho, se comprueba que sirva. Hay que estar despierto.
pub fn repartir(gt: &Gt, chip: &Chip, guc: &Imagen, huc: Option<&Imagen>) -> Result<(), Fallo> {
    let pide_guc = guc.ocupa() + GUC_DE_MAS;
    let pide_huc = huc.map_or(0, Imagen::ocupa) + WOPCM_APARTADO;
    let (inicio, largo) = (gt.leer(WOPCM_INICIO), gt.leer(WOPCM_LARGO));
    if inicio & WOPCM_INICIO_VALIDO != 0 && largo & WOPCM_LARGO_FIJO != 0 {
        let (inicio, largo) = (inicio & WOPCM_INICIO_MASCARA, largo & WOPCM_LARGO_MASCARA);
        if largo < pide_guc || inicio < pide_huc {
            return Err(Fallo::protocolo(format!(
                "la memoria protegida quedó repartida en {inicio:#x} + {largo:#x} y el firmware pide {pide_huc:#x} y {pide_guc:#x}"
            )));
        }
        return Ok(());
    }
    let total = if chip.discreta || matches!(chip.familia, Familia::MeteorLake | Familia::ArrowLake) { 4096 * KIB } else { 2048 * KIB };
    let techo = total - WOPCM_CONTEXTOS;
    let inicio = pide_huc.next_multiple_of(16 * KIB).min(techo & WOPCM_INICIO_MASCARA);
    let largo = (techo - inicio) & WOPCM_LARGO_MASCARA;
    if largo < pide_guc || inicio < pide_huc {
        return Err(Fallo::protocolo(format!("no caben el GuC ({pide_guc:#x}) y el HuC ({pide_huc:#x}) en {total:#x} de memoria protegida")));
    }
    let agente = if huc.is_some() { WOPCM_CARGA_GUC } else { 0 };
    gt.escribir(WOPCM_LARGO, largo);
    gt.escribir(WOPCM_INICIO, inicio | agente);
    let puesto = espera::hasta(1_000, || {
        gt.leer(WOPCM_LARGO) & (WOPCM_LARGO_MASCARA | WOPCM_LARGO_FIJO) == largo | WOPCM_LARGO_FIJO
            && gt.leer(WOPCM_INICIO) & (WOPCM_INICIO_MASCARA | WOPCM_INICIO_VALIDO) == inicio | WOPCM_INICIO_VALIDO
    });
    if !puesto {
        return Err(Fallo::protocolo(format!(
            "la memoria protegida no tomó el reparto: inicio {:#x}, largo {:#x}",
            gt.leer(WOPCM_INICIO),
            gt.leer(WOPCM_LARGO)
        )));
    }
    Ok(())
}
