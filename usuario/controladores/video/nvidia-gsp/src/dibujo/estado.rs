//! Lo que el motor 3D necesita saber y no cambia de un dibujo a otro. Se pone
//! entero en cada cuadro: las órdenes propias del cliente van por el mismo canal
//! y pueden haberlo cambiado.

use crate::chip::Generacion;
use crate::cola::Tanda;
use crate::graficos::DIBUJO;

const UNO: u32 = 0x3f80_0000;

/// (método, datos en métodos seguidos).
const FIJO: &[(u32, &[u32])] = &[
    // Siempre dibuja, sin condición.
    (0x1558, &[1]),
    (0x030c, &[0]),
    // Sin compresión ni descarte adelantado por zonas.
    (0x19cc, &[0]),
    (0x111c, &[0]),
    (0x19e0, &[0]),
    (0x1968, &[1]),
    (0x196c, &[0]),
    (0x1590, &[0x3f]),
    (0x151c, &[1]),
    // Cómo se van las cosas de la caché: las viejas primero.
    (0x1000, &[0x10]),
    (0x0218, &[0x10]),
    (0x10fc, &[0x10]),
    (0x1290, &[0x10]),
    (0x12d8, &[0x10, 0x10]),
    // Versiones de los encabezados de los sombreadores.
    (0x16a8, &[0x0003_0003]),
    (0x1794, &[0x0002_0002]),
    // Umbrales con que se da por igual un color.
    (0x0d9c, &[0]),
    (0x10cc, &[4]),
    (0x10e0, &[0xff, 0xff, 0x3f, 0xff, 4]),
    // Los registros de entrada y salida de los sombreadores.
    (0x0d64, &[8]),
    (0x1610, &[0b00_1110]),
    (0x164c, &[1 << 12]),
    (0x0300, &[3]),
    (0x0f90, &[1]),
    (0x135c, &[0]),
    (0x0fac, &[1]),
    (0x0240, &[0x3_3333; 8]),
    (0x077c, &[0xff00_0000]),
    (0x1454, &[0x1000_0080]),
    (0x0360, &[0x2016_4010, 0x20]),
    (0x0210, &[0]),
    (0x0f1c, &[0]),
    (0x114c, &[0]),
    (0x0744, &[0]),
    // Una muestra por píxel, en el centro.
    (0x1534, &[1]),
    (0x15d0, &[0]),
    (0x1138, &[1]),
    (0x0754, &[1]),
    (0x153c, &[0]),
    (0x16b4, &[1]),
    (0x11e0, &[0x8888_8888; 4]),
    (0x0fbc, &[0xffff; 4]),
    // Un tono por píxel: el mismo orden de muestras que sin él.
    (0x0280, &[
        0xa23e_b139,
        0xfb72_ea61,
        0xd950_c843,
        0x88fa_c4e5,
        0x1ab3_e1b6,
        0xa98f_edc2,
        0x2107_654b,
        0xe053_9773,
        0x698b_adcf,
        0x7103_2547,
        0xdef0_5397,
        0x5678_9abc,
        0x1234,
    ]),
    // Mezcla por destino, sin operación lógica.
    (0x1140, &[0x10]),
    (0x0fdc, &[1]),
    (0x19c0, &[1]),
    (0x12e4, &[1]),
    (0x133c, &[1]),
    (0x19c4, &[0]),
    (0x12ec, &[0]),
    (0x2600, &[1]),
    (0x13a8, &[0]),
    // Triángulos llenos, sin líneas, puntos, plantilla ni planos de corte.
    (0x12d4, &[0x1d01]),
    (0x020c, &[1]),
    (0x1688, &[0]),
    (0x1518, &[UNO]),
    (0x1910, &[1]),
    (0x1520, &[1]),
    (0x165c, &[0]),
    (0x1658, &[0]),
    (0x113c, &[0]),
    (0x0db4, &[0]),
    (0x15e4, &[1]),
    (0x0dac, &[0x1b02, 0x1b02]),
    (0x0dc8, &[0]),
    (0x037c, &[1]),
    (0x1594, &[1]),
    (0x1380, &[0]),
    (0x19bc, &[0]),
    (0x1510, &[0]),
    (0x1940, &[0]),
    (0x1514, &[0]),
    (0x0d68, &[0]),
    // Las ventanas dicen escala y lugar; el origen está arriba a la izquierda.
    (0x1924, &[0]),
    (0x192c, &[1]),
    (0x193c, &[0x18]),
    (0x0d7c, &[1]),
    (0x13ac, &[0]),
    (0x0df8, &[0, 0]),
    (0x194c, &[0]),
    (0x197c, &[0]),
    (0x15cc, &[0]),
    (0x11f0, &[0]),
    // Lista de triángulos con índices desde cero, sin corte de tiras.
    (0x1948, &[1]),
    (0x1970, &[4]),
    (0x0de8, &[0]),
    (0x1644, &[0]),
    (0x1434, &[0, 0]),
    // La textura y su muestreador se eligen por separado.
    (0x1234, &[0]),
];

/// Atributos que admite el motor.
const ATRIBUTOS: u32 = 16;

pub fn poner(t: &mut Tanda, g: Generacion) {
    for (metodo, datos) in FIJO {
        t.poner(DIBUJO, *metodo, datos);
    }
    if g >= Generacion::Ampere {
        t.poner(DIBUJO, 0x02d0, &[0x3f]);
        t.poner(DIBUJO, 0x02cc, &[0]);
    }
    if g >= Generacion::Ada {
        t.poner(DIBUJO, 0x0d94, &[1]);
    }
    if g >= Generacion::Gb10x {
        t.poner(DIBUJO, 0x07ac, &[1]);
    }
    for j in 0..16 {
        t.poner(DIBUJO, 0x2a00 + j * 16, &[0]);
    }
    // Los vértices vienen todos de un búfer: posición, color y coordenadas.
    const FLOTANTE: u32 = 7 << 27;
    const CUATRO: u32 = 1 << 21;
    const DOS: u32 = 4 << 21;
    for n in 0..ATRIBUTOS {
        let a = match n {
            0 => CUATRO | FLOTANTE,
            1 => 16 << 7 | CUATRO | FLOTANTE,
            2 => 32 << 7 | DOS | FLOTANTE,
            _ => 1 << 6 | CUATRO | FLOTANTE,
        };
        t.poner(DIBUJO, 0x1160 + n * 4, &[a]);
    }
    t.poner(DIBUJO, 0x1c0c, &[0]);
    t.poner(DIBUJO, 0x1880, &[0]);
}
