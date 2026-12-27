//! Los estados con que termina una orden: el campo de la terminación sin su bit
//! de fase (0-7 código, 8-10 tipo, 11-12 demora, 13 hay más en el registro de
//! errores, 14 no reintentar).

use alloc::format;
use alloc::string::String;

use controlador::familias::almacenamiento::ClaseFallo;

pub const HAY_MAS: u16 = 1 << 13;
pub const NO_REINTENTAR: u16 = 1 << 14;
const ABORTADA: u16 = 0x007;

/// Tipo y código juntos.
pub fn codigo(estado: u16) -> u16 {
    estado & 0x7ff
}

/// Cuál de las demoras del controlador pide antes de reintentar; 0 ninguna.
pub fn demora(estado: u16) -> usize {
    usize::from(estado >> 11 & 3)
}

fn que(codigo: u16) -> (&'static str, ClaseFallo) {
    use ClaseFallo::*;
    match codigo {
        0x000 => ("bien", Aparato),
        0x001 => ("orden que no conoce", NoSoportado),
        0x002 => ("un campo de la orden no vale", Argumento),
        0x003 => ("identificador de orden repetido", Aparato),
        0x004 => ("error al transferir los datos", Enlace),
        0x005 => ("abortada porque se corta la corriente", Aparato),
        0x006 => ("error interno", Aparato),
        ABORTADA => ("abortada a pedido", Cancelada),
        0x008 => ("abortada porque se borró su cola", Cancelada),
        0x00b => ("el espacio de nombres no existe o su formato no vale", Argumento),
        0x00c => ("órdenes fuera de secuencia", Argumento),
        0x013 => ("la dirección de los datos no vale", Argumento),
        0x015 => ("operación denegada", Argumento),
        0x01c => ("falló el saneado y hay que repetirlo", Aparato),
        0x01d => ("se está saneando", NoLista),
        0x020 => ("el espacio de nombres está protegido contra escritura", SoloLectura),
        0x021 => ("interrumpida: hay que repetirla", NoLista),
        0x022 => ("error pasajero del transporte", Enlace),
        0x080 => ("sector fuera del espacio de nombres", FueraDeRango),
        0x081 => ("no queda capacidad", SinEspacio),
        0x082 => ("el espacio de nombres no está listo", NoLista),
        0x083 => ("reservado por otro equipo", Reservada),
        0x084 => ("se está formateando", NoLista),
        0x106 => ("ranura de firmware inválida", Argumento),
        0x107 => ("la imagen de firmware no vale", Argumento),
        0x10a => ("formato inválido", Argumento),
        0x10b => ("el firmware quedó puesto y pide reiniciar el equipo", Aparato),
        0x110 => ("el firmware quedó puesto y pide reiniciar el subsistema", Aparato),
        0x111 => ("el firmware quedó puesto y pide reiniciar el controlador", Aparato),
        0x180 => ("atributos en conflicto", Argumento),
        0x181 => ("datos de protección inválidos", Argumento),
        0x182 => ("escritura en un rango de solo lectura", SoloLectura),
        0x280 => ("no se pudo escribir en el medio", Medio),
        0x281 => ("no se pudo leer del medio", Medio),
        0x282 => ("la guarda de los datos no coincide", Proteccion),
        0x283 => ("la etiqueta de aplicación no coincide", Proteccion),
        0x284 => ("la etiqueta de referencia no coincide", Proteccion),
        0x285 => ("los datos comparados difieren", Medio),
        0x286 => ("acceso denegado", Argumento),
        0x287 => ("sector sin escribir o descartado", Medio),
        0x300..=0x3ff => ("falló el camino hasta el espacio de nombres", Enlace),
        0x100..=0x1ff => ("error propio de la orden", Argumento),
        0x200..=0x2ff => ("error del medio", Medio),
        _ => ("error", Aparato),
    }
}

pub fn clase(estado: u16) -> ClaseFallo {
    que(codigo(estado)).1
}

/// El estado entero, en palabras y en número.
pub fn describir(estado: u16) -> String {
    let c = codigo(estado);
    let no = if estado & NO_REINTENTAR != 0 { ", pide no reintentar" } else { "" };
    format!("{} (tipo {:#x}, código {:#04x}{})", que(c).0, c >> 8, c & 0xff, no)
}

/// Si repetir la misma orden puede servir.
pub fn sirve_repetir(estado: u16) -> bool {
    use ClaseFallo::*;
    estado & NO_REINTENTAR == 0 && matches!(clase(estado), Aparato | Enlace | NoLista | Cancelada | Medio)
}
