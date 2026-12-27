//! De un mapa de calor a dedos: se quita el nivel de reposo, se suaviza, cada
//! máximo local crece hasta donde la señal baja, y el centro pesado de lo que
//! abarca es el contacto. Los números siguen al más cercano de la vez anterior.

use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::entrada::Contacto;

use super::{Medidas, X_MAXIMA, Y_MAXIMA};

pub const MAXIMO: usize = 10;
/// Sobre el reposo, en una señal de 0 a 255: donde nace un contacto y donde
/// acaba.
const NACE: u8 = 40;
const ACABA: u8 = 36;
/// Lo que puede moverse un contacto entre dos mapas y seguir siendo él.
const SALTO: i64 = 1500;
/// Más ancho que esto, en centésimas de milímetro o en celdas, no es un dedo.
const PALMA_CENTESIMAS: i64 = 2500;
const PALMA_CELDAS: usize = 6;

pub struct Rejilla {
    pub filas: usize,
    pub columnas: usize,
    pub minimo: u8,
    pub maximo: u8,
}

#[derive(Default)]
pub struct Seguidos {
    antes: Vec<Contacto>,
    siguiente: u32,
}

/// El mapa como señal: 0 en reposo, más cuanto más cerca el dedo.
fn senal(mapa: &[u8], r: &Rejilla) -> Vec<u8> {
    let alcance = u32::from(r.maximo.saturating_sub(r.minimo)).max(1);
    // El aparato la manda invertida: lo tocado es lo bajo.
    let mut s: Vec<u8> = mapa
        .iter()
        .map(|&v| (u32::from(r.maximo.saturating_sub(v)).min(alcance) * 255 / alcance) as u8)
        .collect();
    let mut cuentas = [0u32; 256];
    for &v in &s {
        cuentas[usize::from(v)] += 1;
    }
    let reposo = (0..=255u8).max_by_key(|&v| cuentas[usize::from(v)]).unwrap_or(0);
    for v in &mut s {
        *v = v.saturating_sub(reposo);
    }
    s
}

/// Los vecinos de una celda que están dentro.
fn vecinos(i: usize, r: &Rejilla) -> impl Iterator<Item = (isize, isize, usize)> {
    let (f, c) = ((i / r.columnas) as isize, (i % r.columnas) as isize);
    let (filas, columnas) = (r.filas as isize, r.columnas as isize);
    (-1..=1).flat_map(move |df| {
        (-1..=1).filter_map(move |dc| {
            let (nf, nc) = (f + df, c + dc);
            ((df, dc) != (0, 0) && nf >= 0 && nf < filas && nc >= 0 && nc < columnas)
                .then(|| (df, dc, (nf * columnas + nc) as usize))
        })
    })
}

/// Suavizado gaussiano de 3×3; en los bordes se reparte entre lo que hay.
fn suavizar(s: &[u8], r: &Rejilla) -> Vec<u8> {
    (0..s.len())
        .map(|i| {
            let (mut suma, mut peso) = (u32::from(s[i]) * 59, 59u32);
            for (df, dc, j) in vecinos(i, r) {
                let p = if df == 0 || dc == 0 { 24 } else { 10 };
                suma += u32::from(s[j]) * p;
                peso += p;
            }
            (suma / peso) as u8
        })
        .collect()
}

/// Un máximo local; con las igualdades a un solo lado, para no contarlo dos veces.
fn es_maximo(s: &[u8], i: usize, r: &Rejilla) -> bool {
    s[i] > NACE
        && vecinos(i, r).all(|(df, dc, j)| {
            let antes = df < 0 && dc <= 0 || df == 0 && dc < 0 || df > 0 && dc < 0;
            if antes { s[j] < s[i] } else { s[j] <= s[i] }
        })
}

struct Mancha {
    peso: u64,
    columna: u64,
    fila: u64,
    ancho: usize,
    alto: usize,
}

/// Lo que abarca el máximo `desde`, marcándolo en `visto`.
fn crecer(s: &[u8], desde: usize, r: &Rejilla, visto: &mut [bool]) -> Mancha {
    let (mut peso, mut columna, mut fila) = (0u64, 0u64, 0u64);
    let (mut c0, mut c1, mut f0, mut f1) = (usize::MAX, 0usize, usize::MAX, 0usize);
    let mut pila = vec![(desde, u8::MAX)];
    while let Some((i, anterior)) = pila.pop() {
        let v = s[i];
        // Bajado ya del umbral de nacer, no puede volver a subir: es otro dedo.
        if visto[i] || v <= ACABA || (anterior <= NACE && v > anterior) {
            continue;
        }
        visto[i] = true;
        let (f, c) = (i / r.columnas, i % r.columnas);
        peso += u64::from(v);
        columna += u64::from(v) * c as u64;
        fila += u64::from(v) * f as u64;
        (c0, c1, f0, f1) = (c0.min(c), c1.max(c), f0.min(f), f1.max(f));
        for (df, dc, j) in vecinos(i, r) {
            if df == 0 || dc == 0 {
                pila.push((j, v));
            }
        }
    }
    Mancha { peso, columna, fila, ancho: c1.saturating_sub(c0) + 1, alto: f1.saturating_sub(f0) + 1 }
}

impl Seguidos {
    /// Los contactos de un mapa; `None` si no hay ni había.
    pub fn de_mapa(&mut self, mapa: &[u8], r: &Rejilla, m: &Medidas) -> Option<Vec<Contacto>> {
        let crudo = senal(mapa, r);
        let mut nuevos: Vec<Contacto> = Vec::new();
        // Sin nada sobre el umbral no hace falta lo demás: es lo corriente.
        if crudo.iter().any(|&v| v >= ACABA) {
            let s = suavizar(&crudo, r);
            let mut visto = vec![false; s.len()];
            for i in 0..s.len() {
                if nuevos.len() >= MAXIMO || visto[i] || !es_maximo(&s, i, r) {
                    continue;
                }
                let mancha = crecer(&s, i, r, &mut visto);
                if mancha.peso != 0 {
                    nuevos.push(contacto(&mancha, r, m));
                }
            }
        }
        if nuevos.is_empty() && self.antes.is_empty() {
            return None;
        }
        self.numerar(&mut nuevos);
        self.antes = nuevos.clone();
        Some(nuevos)
    }

    /// A cada uno, el número del más cercano de antes que siga libre.
    fn numerar(&mut self, nuevos: &mut [Contacto]) {
        let mut libres = self.antes.clone();
        for c in nuevos {
            let distancia = |a: &Contacto| {
                let (dx, dy) = (i64::from(a.x - c.x), i64::from(a.y - c.y));
                dx * dx + dy * dy
            };
            let cerca = libres.iter().enumerate().min_by_key(|(_, a)| distancia(a)).filter(|(_, a)| distancia(a) <= SALTO * SALTO);
            match cerca.map(|(i, a)| (i, a.id)) {
                Some((i, id)) => {
                    libres.swap_remove(i);
                    c.id = id;
                }
                None => {
                    self.siguiente = self.siguiente.wrapping_add(1);
                    c.id = self.siguiente;
                }
            }
        }
    }

    /// `true` si había contactos puestos.
    pub fn olvidar(&mut self) -> bool {
        let habia = !self.antes.is_empty();
        self.antes.clear();
        habia
    }
}

fn contacto(mancha: &Mancha, r: &Rejilla, m: &Medidas) -> Contacto {
    // El centro de la primera celda es el 0 y el de la última, el máximo.
    let donde = |suma: u64, celdas: usize, maximo: i32| {
        let tramos = (celdas.saturating_sub(1)).max(1) as u64;
        (suma * maximo as u64 / (mancha.peso * tramos)).min(maximo as u64) as i32
    };
    let mut x = donde(mancha.columna, r.columnas, X_MAXIMA);
    let mut y = donde(mancha.fila, r.filas, Y_MAXIMA);
    if m.x_invertida {
        x = X_MAXIMA - x;
    }
    if m.y_invertida {
        y = Y_MAXIMA - y;
    }
    let lado = |celdas: usize, todas: usize, maximo: i32| (celdas as i64 * i64::from(maximo) / todas.max(1) as i64) as i32;
    let grande = |celdas: usize, todas: usize, centesimas: u32| {
        if centesimas == 0 {
            celdas > PALMA_CELDAS
        } else {
            celdas as i64 * i64::from(centesimas) / todas.max(1) as i64 > PALMA_CENTESIMAS
        }
    };
    Contacto {
        id: 0,
        x,
        y,
        presion: 0,
        ancho: lado(mancha.ancho, r.columnas, X_MAXIMA),
        alto: lado(mancha.alto, r.filas, Y_MAXIMA),
        tocando: true,
        confianza: !grande(mancha.ancho, r.columnas, m.ancho) && !grande(mancha.alto, r.filas, m.alto),
    }
}
