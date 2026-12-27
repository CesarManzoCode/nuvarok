//! El video comprimido. Todos estos chips traen decodificador y casi todos
//! codificador, pero sus procesadores arrancan vacíos y NVIDIA no publica su
//! microcódigo: solo va dentro de su controlador. Aquí se dice qué archivo
//! falta. Nombres y procedencia: I-128.

use alloc::format;
use alloc::string::String;

use controlador::familias::video::{Norma, PedidoCodec};
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Familia};

/// Los archivos con que nouveau busca el microcódigo de cada procesador de VP5
/// (Kepler): flujo de bits, decodificación y posproceso.
fn de_kepler(chip: &Chip) -> [String; 3] {
    [0x084, 0x085, 0x086].map(|n| format!("nouveau/nv{:02x}_fuc{n:03x}", chip.conjunto))
}

/// Qué falta para decodificar o codificar en este chip.
pub fn falta(chip: &Chip, codifica: bool) -> String {
    let dentro = "NVIDIA solo lo entrega dentro de su controlador propietario (nvidia.ko)";
    match (chip.familia, codifica) {
        (Familia::Kepler, false) => format!("faltan los archivos «{}»: {dentro}", de_kepler(chip).join("», «")),
        (Familia::Kepler, true) => {
            format!("falta el microcódigo de NVENC (MSENC) de {}, que ni siquiera tiene nombre de archivo suelto: {dentro}", chip.nombre())
        }
        (_, codifica) => format!(
            "falta el microcódigo de {} de {}, que no tiene nombre de archivo suelto (en nvidia/ solo está nvdec/scrubber.bin, \
             que limpia memoria y no decodifica): {dentro}",
            if codifica { "NVENC" } else { "NVDEC" },
            chip.nombre()
        ),
    }
}

/// Por qué no se puede abrir un códec.
pub fn abrir(chip: &Chip, pedido: &PedidoCodec) -> Fallo {
    let accion = if pedido.codifica { "codificar" } else { "decodificar" };
    let causa = match pedido.norma {
        Norma::Mpeg2 | Norma::Mpeg4 | Norma::Vc1 | Norma::H264 | Norma::H265 | Norma::Vp8 | Norma::Vp9 => Causa::FaltaFirmware,
        _ => return Fallo::no_soportado(&format!("{accion} {:?}: ningún chip de estas familias tiene con qué", pedido.norma)),
    };
    Fallo::nuevo(causa, format!("{accion} {:?}: {}", pedido.norma, falta(chip, pedido.codifica)))
}
