//! El aspecto general: la escala, la letra de todos, las curvas y los
//! fotogramas.

use alloc::format;
use alloc::string::String;

use super::{Abierta, Clave, Seccion, Tema, Tipo, Tipo::*, clave, sin_fabrica};

const C_ASPECTO: &[Clave] = &[
    clave("escala", Decimal(0, 4), "1", "Cuánto se agranda todo.",
        "Con 2, letras y controles miden el doble; sirve en pantallas de muchos puntos. De 0.5 a 4, con decimales.", &["escala = 1.25"]),
    clave("letra", Letra, "puntos", "La letra de todo lo que no diga otra.",
        "Familias en orden de preferencia; `puntos` es la de fábrica y siempre está.", &["letra = JetBrains Mono, puntos"]),
    clave("letra_tamano", Decimal(1, 512), "16", "Tamaño de esa letra.", "En puntos.", &["letra_tamano = 14"]),
];

const C_CURVA: &[Clave] = &[
    clave("puntos", Texto, "", "Los dos puntos que la doblan: `x1, y1, x2, y2`.",
        "Una curva de Bézier de (0, 0) a (1, 1); las `y` pueden pasarse, y entonces rebota.", &["puntos = 0.05, 0.9, 0.1, 1.05"]),
    clave("resorte", Texto, "", "Un resorte: `RIGIDEZ, FRENO` o `RIGIDEZ, FRENO, MASA`.", "Con menos freno rebota más. Solo cuenta sin `puntos`.", &["resorte = 200, 14"]),
];

/// `0` a `100`: en qué parte de la animación.
fn punto(n: &str) -> Result<String, String> {
    match n.parse::<u32>() {
        Ok(v) if v <= 100 => Ok(format!("{}", v)),
        _ => Err(format!("«{}» no es una parte de la animación: de 0 a 100", n)),
    }
}

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("aspecto", "Lo que vale para todo lo que se ve.", C_ASPECTO),
    Seccion::nueva("curva", "Curvas propias, cada una en su `[curva.NOMBRE]`; se usan con su nombre donde se pida una curva.", C_CURVA).con_objetos(),
    Seccion::nueva("fotogramas", "Animaciones propias, cada una en su `[fotogramas.NOMBRE]`: `0`, `50` o `100` = lo que cambia en ese punto, como `opacidad: 50; escala: 90`.", &[])
        .con_objetos()
        .abierta(Abierta { clave: punto, valor: Tipo::Texto, fabrica: sin_fabrica }),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("aspecto.txt", "El aspecto general: escala, letra, curvas y fotogramas.", true, SECCIONES)
    .con_alias(&[("escritorio.escala", "aspecto.escala")])];
