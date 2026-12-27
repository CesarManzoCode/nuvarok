//! El volcado que un chip de Qualcomm manda al fallar: sucesos (o paquetes ACL
//! con el manejador 0x2edd) numerados, el último con 0xffff.

use alloc::boxed::Box;
use alloc::format;

use bluetooth_transporte::vigilado::{Vigia, Vigilia};
use controlador::familias::bluetooth::TipoHci;

/// Bytes del primer trozo que se muestran.
const MUESTRA: usize = 64;

pub fn vigia() -> Vigia {
    let mut bytes = 0usize;
    let mut primero = alloc::string::String::new();
    Box::new(move |p| {
        let trozo = match (p.tipo, p.datos.as_slice()) {
            (TipoHci::Evento, [0xff, _, resto @ ..]) => resto,
            (TipoHci::Acl, [0xdd, 0x2e, _, _, 0xff, _, resto @ ..]) => resto,
            _ => return Vigilia::Pasa,
        };
        // Clase 0x01, mensaje 0x08 y número de secuencia.
        let [0x01, 0x08, bajo, alto, ..] = trozo else { return Vigilia::Pasa };
        if primero.is_empty() {
            primero = format!("{:02x?}", trozo.get(..MUESTRA.min(trozo.len())).unwrap_or(trozo));
        }
        bytes = bytes.saturating_add(trozo.len());
        if u16::from_le_bytes([*bajo, *alto]) != 0xffff {
            return Vigilia::Consumir;
        }
        let texto = format!("el chip Qualcomm mandó un volcado de {bytes} bytes; empieza {primero}");
        bytes = 0;
        primero.clear();
        Vigilia::Averia(texto)
    })
}
