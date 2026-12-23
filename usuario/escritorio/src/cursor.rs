//! Las formas del puntero: 64×64 píxeles, cada uno opaco o transparente (así
//! vale igual con el alfa premultiplicado que pide el cursor de la gráfica).

use alloc::vec::Vec;

pub const LADO: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forma {
    Flecha,
    Mover,
    Horizontal,
    Vertical,
    /// De arriba a la izquierda a abajo a la derecha.
    DiagonalPrincipal,
    DiagonalContraria,
    Texto,
    Mano,
    Espera,
    Prohibido,
    Cruz,
    Oculto,
    /// La imagen que dio un programa.
    Propia,
}

const FLECHA: [&str; 19] = [
    "#",
    "##",
    "#.#",
    "#..#",
    "#...#",
    "#....#",
    "#.....#",
    "#......#",
    "#.......#",
    "#........#",
    "#.........#",
    "#......#####",
    "#...#..#",
    "#..##..#",
    "#.#  #..#",
    "##   #..#",
    "#     #..#",
    "      #..#",
    "       ##",
];

const NEGRO: u32 = 0xff00_0000;
const BLANCO: u32 = 0xffff_ffff;

const BARRA_I: [&str; 17] = [
    "### ###", "#..#..#", "###.###", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#", "  #.#",
    "  #.#", "###.###", "#..#..#", "### ###",
];

const MANO: [&str; 18] = [
    "    ##", "   #..#", "   #..#", "   #..#", "   #..###", "   #..#..###", "   #..#..#..#", "## #..#..#..##", "#..##.......#.#",
    "#...#.........#", " #............#", "  #...........#", "  #..........#", "   #.........#", "   #........#", "    #.......#",
    "    #.......#", "    #########",
];

const RELOJ: [&str; 17] = [
    "#########", "#.......#", "#########", " #.....#", " #.###.#", "  #.#.#", "   #.#", "    #", "   #.#", "  #...#", " #..#..#",
    " #.###.#", "#########", "#.......#", "#########", "", "",
];

const VETO: [&str; 16] = [
    "     ######", "   ##......##", "  #...####...#", " #...#    #...#", " #....#    #..#", "#..#...#    #..#", "#..##...#   #..#",
    "#..# #...#  #..#", "#..#  #...# #..#", "#..#   #...##..#", " #..#   #.....#", " #...#   #....#", "  #...####...#",
    "   ##......##", "     ######", "",
];

/// La imagen que dio un programa (ARGB sin premultiplicar), hecha de puntos
/// opacos o transparentes como las demás.
pub fn propia(pixeles: &[u32], ancho: usize) -> Vec<u32> {
    let mut p = alloc::vec![0u32; LADO * LADO];
    for (y, fila) in pixeles.chunks(ancho.max(1)).take(LADO).enumerate() {
        for (x, c) in fila.iter().take(LADO).enumerate() {
            if c >> 24 >= 128 {
                p[y * LADO + x] = c | 0xff00_0000;
            }
        }
    }
    p
}

/// La imagen y el punto de ella que señala.
pub fn imagen(forma: Forma, escala: i32) -> (Vec<u32>, (u32, u32)) {
    let mut p = alloc::vec![0u32; LADO * LADO];
    let e = escala.clamp(1, 3);
    let mut poner = |x: i32, y: i32, color: u32| {
        for dy in 0..e {
            for dx in 0..e {
                let (px, py) = (x * e + dx, y * e + dy);
                if (0..LADO as i32).contains(&px) && (0..LADO as i32).contains(&py) {
                    p[py as usize * LADO + px as usize] = color;
                }
            }
        }
    };
    let dibujo: Option<(&[&str], (u32, u32))> = match forma {
        Forma::Flecha => Some((&FLECHA, (0, 0))),
        Forma::Texto => Some((&BARRA_I, (3, 8))),
        Forma::Mano => Some((&MANO, (4, 0))),
        Forma::Espera => Some((&RELOJ, (4, 7))),
        Forma::Prohibido => Some((&VETO, (8, 7))),
        Forma::Oculto | Forma::Propia => return (p, (0, 0)),
        _ => None,
    };
    if let Some((filas, punta)) = dibujo {
        for (y, fila) in filas.iter().enumerate() {
            for (x, c) in fila.chars().enumerate() {
                match c {
                    '#' => poner(x as i32, y as i32, NEGRO),
                    '.' => poner(x as i32, y as i32, BLANCO),
                    _ => {}
                }
            }
        }
        return (p, (punta.0 * e as u32, punta.1 * e as u32));
    }
    // Flechas dobles: un trazo de 3 con punta en cada extremo, en (10, 10).
    let direcciones: &[(i32, i32)] = match forma {
        Forma::Horizontal => &[(1, 0)],
        Forma::Vertical => &[(0, 1)],
        Forma::DiagonalPrincipal => &[(1, 1)],
        Forma::DiagonalContraria => &[(1, -1)],
        Forma::Cruz => &[(1, 0), (0, 1)],
        _ => &[(1, 0), (0, 1)],
    };
    let mut puntos = Vec::new();
    for &(dx, dy) in direcciones {
        for t in -8..=8i32 {
            puntos.push((10 + t * dx, 10 + t * dy));
        }
        // La cruz no lleva puntas.
        for lado in [-1, 1].into_iter().filter(|_| forma != Forma::Cruz) {
            let (fx, fy) = (10 + 8 * dx * lado, 10 + 8 * dy * lado);
            for k in 1..=4 {
                for j in -k..=k {
                    // Hacia atrás desde la punta, abriéndose a lo ancho.
                    puntos.push((fx - lado * dx * k - dy * j / (1 + (dx * dy).abs()), fy - lado * dy * k + dx * j / (1 + (dx * dy).abs())));
                }
            }
        }
    }
    for &(x, y) in &puntos {
        for (i, j) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
            poner(x + i, y + j, BLANCO);
        }
    }
    for &(x, y) in &puntos {
        poner(x, y, NEGRO);
    }
    let centro = (10 * e) as u32;
    (p, (centro, centro))
}
