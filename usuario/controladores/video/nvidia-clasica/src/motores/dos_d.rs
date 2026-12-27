//! Las operaciones 2D con la clase 902D: llenar, copiar, escalar y convertir.
//! Métodos: I-128.

use alloc::format;

use controlador::Fallo;
use controlador::familias::video::Formato;

use crate::motores::canales::Ordenes;
use crate::motores::dibujo::Imagen;

pub const CLASE: u32 = 0x902d;
const SUBCANAL: u32 = 3;

/// Un rectángulo: esquina y tamaño.
#[derive(Clone, Copy, Debug)]
pub struct Zona {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// El número de la clase para cada formato.
fn formato(f: Formato) -> Result<u32, Fallo> {
    Ok(match f {
        Formato::Rgb565 => 0xe8,
        Formato::Xrgb8888 => 0xe6,
        Formato::Argb8888 => 0xcf,
        Formato::Xbgr8888 => 0xf9,
        Formato::Abgr8888 => 0xd5,
        // No hay uno de 10 bits sin alfa: se usa el que lo tiene.
        Formato::Xrgb2101010 | Formato::Argb2101010 => 0xdf,
        Formato::Xbgr2101010 | Formato::Abgr2101010 => 0xd1,
        _ => return Err(Fallo::no_soportado(&format!("el formato {f:?} en el motor 2D"))),
    })
}

/// Si el alfa del origen, que el motor va a leer, no dice nada y el destino sí
/// lo guarda.
fn alfa_inventado(origen: Formato, destino: Formato) -> bool {
    matches!(origen, Formato::Xrgb2101010 | Formato::Xbgr2101010)
        && matches!(destino, Formato::Argb8888 | Formato::Abgr8888 | Formato::Argb2101010 | Formato::Abgr2101010)
}

fn destino(o: &mut Ordenes, d: &Imagen, f: u32) {
    o.poner(SUBCANAL, 0x0000, &[CLASE]);
    // Lo anterior termina, y nada de condiciones, recortes ni claves.
    o.poner(SUBCANAL, 0x0110, &[0]);
    o.poner(SUBCANAL, 0x026c, &[1]);
    o.poner(SUBCANAL, 0x0290, &[0]);
    o.poner(SUBCANAL, 0x029c, &[0]);
    // Copiar tal cual, sin compresión.
    o.poner(SUBCANAL, 0x02ac, &[3]);
    o.poner(SUBCANAL, 0x02d4, &[0]);
    // Lineal.
    o.poner(SUBCANAL, 0x0200, &[f, 1]);
    o.poner(SUBCANAL, 0x0214, &[d.paso, d.ancho, d.alto, (d.direccion >> 32) as u32, d.direccion as u32]);
}

/// Llena `z` con `color`, en el formato del destino.
pub fn llenar(o: &mut Ordenes, d: &Imagen, z: Zona, color: u32) -> Result<(), Fallo> {
    let f = formato(d.formato)?;
    destino(o, d, f);
    // Rectángulos por dos esquinas.
    o.poner(SUBCANAL, 0x0580, &[4]);
    o.poner(SUBCANAL, 0x0584, &[f, color]);
    o.poner(SUBCANAL, 0x0600, &[z.x, z.y, z.x + z.ancho, z.y + z.alto]);
    Ok(())
}

/// Lleva `desde` a `hasta`, con el tamaño y el formato que tenga cada uno.
pub fn trasladar(o: &mut Ordenes, s: &Imagen, desde: Zona, d: &Imagen, hasta: Zona, bilineal: bool) -> Result<(), Fallo> {
    let (fs, fd) = (formato(s.formato)?, formato(d.formato)?);
    if alfa_inventado(s.formato, d.formato) {
        return Err(Fallo::no_soportado(&format!("pasar de {:?} a {:?}: el motor 2D no tiene un formato de 10 bits sin alfa", s.formato, d.formato)));
    }
    destino(o, d, fd);
    // Olvidar lo que se haya leído antes.
    o.poner(SUBCANAL, 0x0240, &[2]);
    o.poner(SUBCANAL, 0x0230, &[fs, 1]);
    // La superficie acaba donde acaba la zona: el filtro no lee más allá.
    let (ancho, alto) = (desde.x + desde.ancho, desde.y + desde.alto);
    o.poner(SUBCANAL, 0x0244, &[s.paso, ancho, alto, (s.direccion >> 32) as u32, s.direccion as u32]);
    // Muestras en el centro de cada píxel.
    o.poner(SUBCANAL, 0x0888, &[1, if bilineal { 1 << 4 } else { 0 }]);
    // Lo que avanza el origen por píxel del destino, en 32.32.
    let avance = |de: u32, a: u32| (u64::from(de) << 32) / u64::from(a.max(1));
    let (dx, dy) = (avance(desde.ancho, hasta.ancho), avance(desde.alto, hasta.alto));
    o.poner(
        SUBCANAL,
        0x08b0,
        &[
            hasta.x,
            hasta.y,
            hasta.ancho,
            hasta.alto,
            dx as u32,
            (dx >> 32) as u32,
            dy as u32,
            (dy >> 32) as u32,
            0,
            desde.x,
            0,
            // Escribir este último lo pone en marcha.
            desde.y,
        ],
    );
    Ok(())
}
