//! El microcódigo del video lo carga el PSP: en estos chips su procesador no
//! ejecuta uno que no haya pasado por él. El archivo trae la cabecera común de
//! AMD y detrás el código, que es lo que se le entrega al PSP.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::motor::motores::Motores;
use crate::interfaz::{Falla, MemoriaVideo, R};

/// Si hay a quién pedirle la carga: los motores en marcha con el PSP abierto.
pub fn psp_disponible(motores: Option<&Motores>) -> bool {
    motores.and_then(Motores::sesion_psp).is_some()
}

/// De qué procesador es un microcódigo: el PSP los carga como tipos distintos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pieza {
    Vcn,
    Uvd,
    Vce,
}

impl Pieza {
    /// Su tipo para el PSP (GFX_FW_TYPE_*).
    fn tipo(self) -> u32 {
        match self {
            Pieza::Vcn => 13,
            Pieza::Uvd => 14,
            Pieza::Vce => 15,
        }
    }
}

/// El PSP copia un microcódigo del video a su memoria protegida y dice en qué
/// dirección de la gráfica quedó. Es el único punto de contacto con él.
pub fn psp_cargar_video(motores: Option<&Motores>, mem: &dyn MemoriaVideo, pieza: Pieza, imagen: &[u8]) -> R<u64> {
    let motores = motores.ok_or_else(|| Falla::nueva("video: sin los motores de la gráfica no hay PSP que cargue su microcódigo"))?;
    let (lugar, estado) = motores.cargar_aparte(mem, pieza.tipo(), imagen)?;
    // Con UVD y VCE hay versiones que dejan un código aunque cargaron; con VCN
    // un código es un fallo.
    if lugar == 0 || (pieza == Pieza::Vcn && estado != 0) {
        return Err(Falla::nueva(format!("video: el PSP no cargó el microcódigo de {pieza:?}: estado {estado:#x}, lugar {lugar:#x}")));
    }
    Ok(lugar)
}

/// Los archivos del microcódigo, leídos y sin entregar.
pub struct Archivos {
    pub nombre: String,
    pub archivo: Vec<u8>,
    /// El del codificador aparte, el VCE de Vega.
    pub codificador: Option<R<(&'static str, Vec<u8>)>>,
}

/// El microcódigo del video ya entregado al PSP.
pub struct Cargado {
    pub nombre: String,
    pub archivo: Vec<u8>,
    /// Dónde quedó el del decodificador.
    pub lugar: u64,
    /// El del codificador aparte, el VCE de Vega: nombre, archivo y lugar.
    pub codificador: Option<R<(&'static str, Vec<u8>, u64)>>,
}

impl Cargado {
    /// Le entrega al PSP el decodificador y, si el chip lo lleva, el
    /// codificador. Sin el segundo se decodifica igual.
    pub fn entregar(motores: Option<&Motores>, mem: &dyn MemoriaVideo, pieza: Pieza, archivos: Archivos) -> R<Cargado> {
        let Archivos { nombre, archivo, codificador } = archivos;
        let lugar = psp_cargar_video(motores, mem, pieza, codigo(&nombre, &archivo)?)?;
        let codificador = codificador.map(|c| -> R<(&'static str, Vec<u8>, u64)> {
            let (nombre, archivo) = c?;
            let lugar = psp_cargar_video(motores, mem, Pieza::Vce, codigo(nombre, &archivo)?)?;
            Ok((nombre, archivo, lugar))
        });
        Ok(Cargado { nombre, archivo, lugar, codificador })
    }

    /// Los archivos, para entregarlos otra vez.
    pub fn archivos(self) -> Archivos {
        let codificador = self.codificador.map(|r| r.map(|(nombre, archivo, _)| (nombre, archivo)));
        Archivos { nombre: self.nombre, archivo: self.archivo, codificador }
    }
}

/// La versión que declara el archivo en su cabecera.
pub fn version(nombre: &str, archivo: &[u8]) -> R<u32> {
    let b = archivo.get(16..20).ok_or_else(|| Falla::nueva(format!("video: «{nombre}» está cortado")))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// El código dentro del archivo de microcódigo.
pub fn codigo<'a>(nombre: &str, archivo: &'a [u8]) -> R<&'a [u8]> {
    let palabra = |desde: usize| -> R<usize> {
        let b = archivo.get(desde..desde + 4).ok_or_else(|| Falla::nueva(format!("video: «{nombre}» está cortado")))?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let (largo, desde) = (palabra(20)?, palabra(24)?);
    desde
        .checked_add(largo)
        .and_then(|fin| archivo.get(desde..fin))
        .filter(|c| !c.is_empty())
        .ok_or_else(|| Falla::nueva(format!("video: el código de «{nombre}» ({desde:#x}, +{largo:#x}) no cabe en el archivo")))
}
