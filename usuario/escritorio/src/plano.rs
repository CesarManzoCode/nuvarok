//! El plano donde están las pantallas: dónde va cada una y por dónde pasa el
//! puntero de una a otra. La principal tiene su esquina en (0, 0).

use alloc::vec::Vec;

use dibujo::Rect;
use entorno::pantallas::Lugar;

/// El lugar de cada pantalla, en el orden en que vienen. Las que dicen un punto
/// exacto van primero; las demás se pegan por fuera a las que ya están. Un punto
/// que pisa a otra no vale: va como `Automatico`.
pub fn colocar(principal: Rect, otras: &[(Lugar, (i32, i32))]) -> Vec<Rect> {
    let mut puestas = alloc::vec![principal];
    let mut lugares: Vec<Option<Rect>> = alloc::vec![None; otras.len()];
    for (i, (lugar, (ancho, alto))) in otras.iter().enumerate() {
        if let Lugar::En(x, y) = lugar {
            let r = Rect::nuevo(*x, *y, *ancho, *alto);
            if puestas.iter().all(|p| p.cruzar(&r).vacio()) {
                puestas.push(r);
                lugares[i] = Some(r);
            }
        }
    }
    for (i, (lugar, (ancho, alto))) in otras.iter().enumerate() {
        if lugares[i].is_some() {
            continue;
        }
        let todo = puestas.iter().fold(principal, |a, b| a.unir(b));
        let (x, y) = match lugar {
            Lugar::Izquierda => (todo.x - ancho, principal.y),
            Lugar::Arriba => (principal.x, todo.y - alto),
            Lugar::Abajo => (principal.x, todo.abajo()),
            _ => (todo.derecha(), principal.y),
        };
        let r = Rect::nuevo(x, y, *ancho, *alto);
        puestas.push(r);
        lugares[i] = Some(r);
    }
    lugares.into_iter().flatten().collect()
}

/// Adonde llega el puntero: donde iba si ahí hay pantalla, y si no al borde de
/// la más cercana.
pub fn llevar(pantallas: &[Rect], x: i32, y: i32) -> (i32, i32) {
    if pantallas.iter().any(|p| p.contiene(x, y)) {
        return (x, y);
    }
    pantallas
        .iter()
        .filter(|p| !p.vacio())
        .map(|p| (x.clamp(p.x, p.derecha() - 1), y.clamp(p.y, p.abajo() - 1)))
        .min_by_key(|(a, b)| {
            let (dx, dy) = (i64::from(x) - i64::from(*a), i64::from(y) - i64::from(*b));
            dx * dx + dy * dy
        })
        .unwrap_or((x, y))
}
