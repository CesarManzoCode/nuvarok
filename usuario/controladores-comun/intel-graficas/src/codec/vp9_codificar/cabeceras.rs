//! Las dos cabeceras de un cuadro VP9 que se codifica: la sin comprimir, que
//! escribe el módulo con los sitios que el PAK repasa, y las decisiones de la
//! comprimida, que el PAK codifica con su aritmética.

use alloc::vec::Vec;

use crate::codec::escrito::Escrito;

/// Lo que las cabeceras dicen del video.
pub(super) struct Medidas {
    pub visible: (u32, u32),
    pub diez_bits: bool,
}

/// Lo que cambia de un cuadro a otro.
pub(super) struct Cambios {
    pub clave: bool,
    /// El índice de cuantizador.
    pub q: u32,
    /// El nivel del filtro de bloques.
    pub filtro: u32,
}

/// En qué bit de la cabecera empieza cada cosa que `HCP_VP9_PIC_STATE` señala.
#[derive(Clone, Copy, Default)]
pub(super) struct Bits {
    pub nivel: u32,
    pub por_referencia: u32,
    pub por_modo: u32,
    pub cuantizador: u32,
    pub largo_comprimida: u32,
}

/// La cabecera sin comprimir. Cada cuadro refresca los ocho sitios y se predice
/// del primero; ninguno guarda probabilidades: sin el HuC, el PAK solo codifica
/// con las de partida.
pub(super) fn sin_comprimir(m: &Medidas, c: &Cambios) -> (Escrito, Bits) {
    let mut e = Escrito::default();
    let mut b = Bits::default();
    let bit = |e: &Escrito| e.cuantos() as u32;
    e.u(2, 2);
    // El perfil, con su bit bajo primero: 0, o 2 si es de 10 bits.
    e.u(u32::from(m.diez_bits), 2);
    // No repite otro cuadro; su tipo; se ve; sin resistencia a pérdidas.
    e.u(0, 1);
    e.u(u32::from(!c.clave), 1);
    e.u(1, 1);
    e.u(0, 1);
    if c.clave {
        e.u(0x0049_8342, 24);
        if m.diez_bits {
            e.u(0, 1); // diez, no doce
        }
        e.u(0, 3); // espacio de color sin decir
        e.u(0, 1); // márgenes de estudio
        tamano(&mut e, m);
    } else {
        e.u(0, 2); // no reinicia contextos
        e.u(0xff, 8);
        // La última, la dorada y la alterna: el sitio 0, hacia delante.
        e.u(0, 12);
        // El tamaño no viene de ninguna referencia.
        e.u(0, 3);
        tamano(&mut e, m);
        e.u(0, 1); // vectores a un cuarto
        e.u(0, 1); // un solo filtro de interpolación
        e.u(1, 2); // el normal, de ocho muestras
    }
    // Ni guarda las probabilidades ni las adapta; el contexto 0.
    e.u(0, 1);
    e.u(1, 1);
    e.u(0, 2);

    b.nivel = bit(&e);
    e.u(c.filtro, 6);
    e.u(0, 3);
    // Los ajustes por referencia y por modo, escritos todos y en cero.
    e.u(3, 2);
    b.por_referencia = bit(&e);
    for _ in 0..4 {
        e.u(1 << 7, 8);
    }
    b.por_modo = bit(&e);
    for _ in 0..2 {
        e.u(1 << 7, 8);
    }
    b.cuantizador = bit(&e);
    e.u(c.q, 8);
    e.u(0, 3); // sin diferencias para la continua ni la crominancia
    e.u(0, 1); // sin segmentos

    // Una sola columna de mosaicos, si había dónde elegir, y una sola fila.
    if m.visible.0.div_ceil(64) >= 8 {
        e.u(0, 1);
    }
    e.u(0, 1);
    // El largo de la comprimida lo pone el PAK.
    b.largo_comprimida = bit(&e);
    e.u(0, 16);
    e.alinear();
    (e, b)
}

fn tamano(e: &mut Escrito, m: &Medidas) {
    e.u(m.visible.0 - 1, 16);
    e.u(m.visible.1 - 1, 16);
    e.u(0, 1); // se muestra a ese tamaño
}

/// Los elementos de la cabecera comprimida que el PAK sabe leer, y los bytes
/// de su búfer: dos por byte y ceros detrás.
const ELEMENTOS: usize = 4033;
pub(super) const COMPRIMIDA: usize = 32 * 64;

/// Un elemento de cuatro bits: vale, va con su probabilidad (la mitad o 252
/// sobre 256) y su valor.
const VALE: u8 = 3;
const DE_252: u8 = 1 << 2;
const UNO: u8 = 1 << 3;

/// Los «no cambia» de cada grupo de probabilidades: el primero, cuántos y cada
/// cuánto. Los que lleva cualquier cuadro.
#[rustfmt::skip]
const DE_TODOS: [(usize, usize, usize); 4] = [
    (3, 2, 2), (7, 4, 2), (15, 6, 2), // transformadas de 8, 16 y 32
    (3199, 3, 2),                     // bloques saltados
];

/// Los que solo lleva un cuadro P con un filtro fijo y una referencia.
#[rustfmt::skip]
const DE_INTER: [(usize, usize, usize); 10] = [
    (3205, 21, 2),                    // modos inter
    (3263, 4, 2),                     // intra o inter
    (3283, 10, 2),                    // cuál referencia
    (3313, 36, 2),                    // modos intra
    (3385, 48, 2),                    // particiones
    (3481, 3, 8),                     // qué componentes tiene un vector
    (3505, 22, 8), (3681, 22, 8),     // signo, clase y parte entera de cada una
    (3857, 9, 8), (3929, 9, 8),       // su fracción
];

/// Dónde empiezan los coeficientes de cada tamaño de transformada.
const COEFICIENTES: [usize; 4] = [27, 820, 1613, 2406];

/// Las decisiones de la cabecera comprimida: el tamaño de transformada se elige
/// por bloque y ninguna probabilidad cambia.
pub(super) fn comprimida(clave: bool) -> Vec<u8> {
    let mut elementos = [0u8; ELEMENTOS + 1];
    let mut poner = |i: usize, v: u8| {
        if let Some(e) = elementos.get_mut(i) {
            *e = VALE | v;
        }
    };
    for i in 0..3 {
        poner(i, UNO);
    }
    for i in COEFICIENTES {
        poner(i, 0);
    }
    let de_inter: &[_] = if clave { &[] } else { &DE_INTER };
    for &(desde, cuantos, paso) in DE_TODOS.iter().chain(de_inter) {
        for n in 0..cuantos {
            poner(desde + n * paso, DE_252);
        }
    }
    let mut bytes: Vec<u8> = elementos.chunks_exact(2).map(|p| p[1] << 4 | p[0]).collect();
    bytes.resize(COMPRIMIDA, 0);
    bytes
}
