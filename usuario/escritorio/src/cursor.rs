//! Las formas del puntero: 64×64 píxeles sin premultiplicar (`Pantalla::forma`
//! hace lo que pide el cursor de la gráfica).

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

/// Cómo se viste el puntero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vestido {
    /// Alto de la flecha, en puntos; `None`, el de la escala.
    pub tamano: Option<u32>,
    pub claro: u32,
    pub oscuro: u32,
    pub sombra: u32,
    pub alcance: i32,
}

impl Default for Vestido {
    fn default() -> Vestido {
        Vestido { tamano: None, claro: BLANCO, oscuro: NEGRO, sombra: 0, alcance: 3 }
    }
}

/// Como `imagen`, con ese tamaño, esos colores y esa sombra.
pub fn vestida(forma: Forma, escala: i32, v: &Vestido) -> (Vec<u32>, (u32, u32)) {
    if *v == Vestido::default() || matches!(forma, Forma::Oculto | Forma::Propia) {
        return imagen(forma, escala);
    }
    let alto = FLECHA.len() as u32;
    let exacto = v.tamano.is_none_or(|t| t % alto == 0 && t / alto <= 3);
    let e = match v.tamano {
        Some(t) if exacto => (t / alto) as i32,
        Some(_) => 3,
        None => escala.clamp(1, 3),
    };
    let (mut p, mut punta) = imagen(forma, e);
    for c in &mut p {
        *c = match *c {
            BLANCO => v.claro,
            NEGRO => v.oscuro,
            otro => otro,
        };
    }
    if let Some(t) = v.tamano.filter(|_| !exacto) {
        // De la más grande a la medida pedida.
        let grande = alto * 3;
        let lado = (LADO as u32 * t / grande).max(1);
        let chica = letras::imagen::escalar(&p, LADO as u32, LADO as u32, lado, lado);
        p.fill(0);
        for (a, de) in p.chunks_exact_mut(LADO).zip(chica.chunks_exact(lado as usize)) {
            let n = LADO.min(lado as usize);
            a[..n].copy_from_slice(&de[..n]);
        }
        let en = |x: u32| (x * t / grande).min(LADO as u32 - 1);
        punta = (en(punta.0), en(punta.1));
    }
    (con_sombra(p, v.sombra, v.alcance), punta)
}

/// Pone debajo su sombra, un poco corrida y difuminada en `alcance` puntos.
pub fn con_sombra(p: Vec<u32>, color: u32, alcance: i32) -> Vec<u32> {
    if color >> 24 == 0 {
        return p;
    }
    let lado = LADO as i32;
    let k = alcance.clamp(0, 16);
    let corrida = (k + 1) / 2;
    let alfa = |x: i32, y: i32| {
        if (0..lado).contains(&x) && (0..lado).contains(&y) { p[(y * lado + x) as usize] >> 24 } else { 0 }
    };
    // Primero a lo ancho y luego a lo alto.
    let mut medio = alloc::vec![0u32; LADO * LADO];
    for y in 0..lado {
        for x in 0..lado {
            medio[(y * lado + x) as usize] = (-k..=k).map(|d| alfa(x - corrida + d, y - corrida)).sum();
        }
    }
    let total = ((2 * k + 1) * (2 * k + 1)) as u32;
    let mut salida = p.clone();
    for y in 0..lado {
        for x in 0..lado {
            let suma: u32 = (-k..=k).map(|d| y + d).filter(|v| (0..lado).contains(v)).map(|v| medio[(v * lado + x) as usize]).sum();
            let sombra = (color >> 24) * (suma / total) / 255;
            let i = (y * lado + x) as usize;
            salida[i] = dibujo::mezclar(sombra << 24 | color & 0x00ff_ffff, p[i], 255);
        }
    }
    salida
}

pub const FORMAS: [(&str, Forma); 11] = [
    ("flecha", Forma::Flecha),
    ("mover", Forma::Mover),
    ("horizontal", Forma::Horizontal),
    ("vertical", Forma::Vertical),
    ("diagonal_principal", Forma::DiagonalPrincipal),
    ("diagonal_contraria", Forma::DiagonalContraria),
    ("texto", Forma::Texto),
    ("mano", Forma::Mano),
    ("espera", Forma::Espera),
    ("prohibido", Forma::Prohibido),
    ("cruz", Forma::Cruz),
];

/// La de ese nombre en la configuración.
pub fn de_nombre(nombre: &str) -> Option<Forma> {
    FORMAS.iter().find(|f| f.0 == nombre).map(|f| f.1)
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
