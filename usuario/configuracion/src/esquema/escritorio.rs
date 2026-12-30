//! El escritorio, los colores de las aplicaciones y los atajos: temas
//! personales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Abierta, Clave, Seccion, Tema, Tipo, Tipo::*, clave};

const ESCRITORIO: &str = "al momento si el escritorio está abierto";

const C_ESCRITORIO: &[Clave] = &[
    clave("acomodo", Opcion(&["mosaico", "flotante"]), "mosaico", "Cómo se colocan las ventanas.",
        "`mosaico`: las ventanas se reparten la pantalla sin encimarse, solas. `flotante`: cada una se mueve y cambia de tamaño con el ratón y pueden encimarse.",
        &["acomodo = flotante"]).cuando(ESCRITORIO),
    clave("escala", Entero(1, 4), "1", "Cuánto se agranda todo.",
        "Con 2, letras y controles miden el doble; sirve en pantallas de muchos puntos.",
        &["escala = 2"]).cuando(ESCRITORIO),
    clave("fondo", Opcion(&["color", "degradado"]), "degradado", "Tipo de fondo de pantalla.",
        "`color` usa solo `fondo_color_1`; `degradado` pasa de `fondo_color_1` (arriba) a `fondo_color_2` (abajo).",
        &["fondo = color"]).cuando(ESCRITORIO),
    clave("fondo_color_1", Color, "#1b1f3b", "Primer color del fondo.",
        "El color del fondo liso, o el de arriba del degradado.",
        &["fondo_color_1 = #202020"]).cuando(ESCRITORIO),
    clave("fondo_color_2", Color, "#0b0d17", "Segundo color del degradado.",
        "El color de abajo del degradado; sin efecto con `fondo = color`.",
        &["fondo_color_2 = #000000"]).cuando(ESCRITORIO),
    clave("separacion", Entero(0, 100), "8", "Puntos entre ventanas en mosaico.",
        "El hueco que queda entre una ventana y otra.",
        &["separacion = 0"]).cuando(ESCRITORIO),
    clave("margen", Entero(0, 200), "12", "Puntos entre las ventanas y la orilla.",
        "El hueco alrededor de todo el mosaico, contra los bordes de la pantalla.",
        &["margen = 0"]).cuando(ESCRITORIO),
    clave("borde", Entero(0, 20), "2", "Grosor del borde de las ventanas.",
        "En puntos; 0 = sin borde.",
        &["borde = 1"]).cuando(ESCRITORIO),
    clave("borde_activo", Color, "#7aa2f7", "Color del borde de la ventana con el teclado.",
        "Marca cuál ventana recibe lo que se escribe.",
        &["borde_activo = #ff8800"]).cuando(ESCRITORIO),
    clave("borde_activo_2", Color, "#bb9af7", "Segundo color del borde activo.",
        "El borde activo pasa de `borde_activo` a este en degradado; igual al primero = un solo color.",
        &["borde_activo_2 = #7aa2f7"]).cuando(ESCRITORIO),
    clave("borde_inactivo", Color, "#3b4261", "Color del borde de las demás ventanas.",
        "El borde de las ventanas sin el teclado.",
        &["borde_inactivo = #444444"]).cuando(ESCRITORIO),
    clave("radio", Entero(0, 64), "12", "Redondeo de las esquinas.",
        "Radio en puntos; 0 = esquinas rectas.",
        &["radio = 0"]).cuando(ESCRITORIO),
    clave("opacidad_activa", Entero(20, 100), "100", "Opacidad de la ventana con el teclado.",
        "100 = no se ve nada detrás.",
        &["opacidad_activa = 95"]).cuando(ESCRITORIO),
    clave("opacidad_inactiva", Entero(20, 100), "92", "Opacidad de las demás ventanas.",
        "Menos de 100 deja ver el fondo a través de las ventanas sin el teclado.",
        &["opacidad_inactiva = 100"]).cuando(ESCRITORIO),
    clave("sombra", SiNo, "si", "Sombra bajo las ventanas.",
        "Adorno que separa las ventanas del fondo.",
        &["sombra = no"]).cuando(ESCRITORIO),
    clave("desenfoque", SiNo, "si", "Desenfocar lo que se ve a través.",
        "Difumina lo que queda detrás de las partes transparentes; cuesta algo de procesador.",
        &["desenfoque = no"]).cuando(ESCRITORIO),
    clave("animaciones", SiNo, "si", "Animar ventanas y espacios.",
        "Con `no`, todo aparece y cambia de golpe.",
        &["animaciones = no"]).cuando(ESCRITORIO),
    clave("animacion_ms", Entero(0, 2000), "180", "Duración de cada animación, en milisegundos.",
        "Menor = más rápido.",
        &["animacion_ms = 100"]).cuando(ESCRITORIO),
    clave("barra", Opcion(&["arriba", "abajo", "no"]), "arriba", "Dónde va la barra, si la hay.",
        "La barra es la franja con los espacios, el título, el estado y el reloj. `no` la quita.",
        &["barra = no"]).cuando(ESCRITORIO),
    clave("barra_alto", Entero(16, 128), "32", "Alto de la barra, en puntos.",
        "Sin efecto con `barra = no`.",
        &["barra_alto = 24"]).cuando(ESCRITORIO),
    clave("barra_partes", Lista(&["espacios", "titulo", "estado", "reloj"]), "espacios,titulo,estado,reloj", "Qué muestra la barra.",
        "`espacios`: los espacios de trabajo; `titulo`: el de la ventana activa; `estado`: memoria y procesador en uso; `reloj`: la hora.",
        &["barra_partes = espacios,reloj"]).cuando(ESCRITORIO),
    clave("espacios", Entero(1, 9), "9", "Cuántos espacios de trabajo hay.",
        "Cada espacio es una pantalla aparte con sus propias ventanas.",
        &["espacios = 4"]).cuando(ESCRITORIO),
    clave("barra_de_titulo", SiNo, "si", "Franja con el título en cada ventana.",
        "Con `no`, las ventanas son solo su contenido y su borde.",
        &["barra_de_titulo = no"]).cuando(ESCRITORIO),
    clave("al_iniciar", Lista(&[]), "terminal", "Programas que se abren con el escritorio.",
        "Cada uno se abre en su ventana al arrancar el escritorio. Vacío = ninguno.",
        &["al_iniciar = terminal,archivos", "al_iniciar ="]).cuando("la próxima vez que se abra el escritorio"),
    clave("mostrar_terminal", SiNo, "no", "Mostrar la terminal al abrir un programa de Linux desde la ventana de aplicaciones.",
        "Con `si`, junto a un programa con ventana propia (un navegador, por ejemplo) sale una terminal con los mensajes que escribe; sirve para desarrollar. Con `no`, solo sale si el programa falla antes de abrir una ventana. Los programas que son de terminal la muestran siempre, y lo que se abre desde una terminal escribe en ella.",
        &["mostrar_terminal = si"]).cuando(ESCRITORIO),
];

const C_COLORES: &[Clave] = &[
    clave("fondo", Color, "#1a1b26", "Fondo de las aplicaciones.",
        "El color de fondo de la terminal y de las aplicaciones de Nuvarok.",
        &["fondo = #000000"]),
    clave("texto", Color, "#c0caf5", "Color del texto.",
        "Debe contrastar con `fondo`.",
        &["texto = #ffffff"]),
    clave("tenue", Color, "#565f89", "Texto secundario.",
        "Ayudas, detalles y lo desactivado.",
        &["tenue = #777777"]),
    clave("acento", Color, "#7aa2f7", "Color de lo destacado.",
        "Lo que tiene el foco, los enlaces y los botones principales.",
        &["acento = #9ece6a"]),
    clave("realce", Color, "#283457", "Fondo de lo seleccionado.",
        "Detrás del renglón o texto elegido.",
        &["realce = #333333"]),
    clave("error", Color, "#f7768e", "Color de los errores.",
        "Los mensajes de error y los avisos graves.",
        &["error = #ff0000"]),
];

/// Los atajos que rigen si el archivo no dice otra cosa.
pub fn atajos_de_fabrica() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = [
        ("super+enter", "abrir terminal"),
        ("super+e", "abrir archivos"),
        ("super+d", "lanzador"),
        ("super+q", "cerrar"),
        ("super+f", "pantalla_completa"),
        ("super+v", "flotante"),
        ("super+h", "minimizar"),
        ("super+tab", "siguiente"),
        ("super+o", "otra_pantalla"),
        ("super+mayus+o", "llevar_a_otra_pantalla"),
        ("super+mayus+e", "salir"),
    ]
    .iter()
    .map(|(a, b)| (String::from(*a), String::from(*b)))
    .collect();
    for d in DIRECCIONES {
        v.push((format!("super+{}", d), format!("foco {}", d)));
        v.push((format!("super+mayus+{}", d), format!("mover {}", d)));
    }
    for n in 1..=9 {
        v.push((format!("super+{}", n), format!("espacio {}", n)));
        v.push((format!("super+mayus+{}", n), format!("llevar {}", n)));
    }
    v
}

pub(super) const DIRECCIONES: [&str; 4] = ["izquierda", "derecha", "arriba", "abajo"];
pub(super) const MODIFICADORES: [&str; 4] = ["super", "ctrl", "alt", "mayus"];
pub(super) const TECLAS: &[&str] = &[
    "enter", "tab", "espacio", "escape", "retroceso", "suprimir", "insertar", "inicio", "fin", "repag", "avpag", "izquierda", "derecha",
    "arriba", "abajo", "imprimir", "menos", "mas", "coma", "punto", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
];
/// La combinación en su forma canónica: minúsculas y los modificadores en orden.
pub(super) fn combinacion(texto: &str) -> Result<String, String> {
    let t = texto.to_ascii_lowercase();
    let mut partes: Vec<&str> = t.split('+').collect();
    let tecla = partes.pop().unwrap_or("");
    let letra = tecla.len() == 1 && tecla.bytes().all(|b| b.is_ascii_alphanumeric());
    if !letra && !TECLAS.contains(&tecla) {
        return Err(format!("«{}» no es una tecla: es una letra, un dígito o una de {}", tecla, TECLAS.join(", ")));
    }
    if let Some(m) = partes.iter().find(|p| !MODIFICADORES.contains(p)) {
        return Err(format!("«{}» no es un modificador: son {}", m, MODIFICADORES.join(", ")));
    }
    let mut s = String::new();
    for m in MODIFICADORES {
        if partes.contains(&m) {
            s.push_str(m);
            s.push('+');
        }
    }
    s.push_str(tecla);
    Ok(s)
}

/// Las acciones que un atajo (o cualquier clave de tipo acción) admite. Las
/// palabras en mayúsculas se reemplazan: PROGRAMA, DIRECCION, N, NUMERO,
/// NOMBRE y TEXTO (todo lo que sigue).
const ACCIONES: &[(&str, &str)] = &[
    ("abrir PROGRAMA", "abre ese programa en una ventana nueva (por ejemplo `abrir terminal`)"),
    ("lanzador", "abre la lista de programas"),
    ("cerrar", "cierra la ventana activa"),
    ("pantalla_completa", "la ventana activa ocupa toda la pantalla, o vuelve"),
    ("flotante", "la ventana activa sale del mosaico, o vuelve a él"),
    ("minimizar", "guarda la ventana activa; se restaura desde la lista de programas"),
    ("foco DIRECCION", "pasa el teclado a la ventana de la izquierda, derecha, arriba o abajo"),
    ("mover DIRECCION", "mueve la ventana activa hacia la izquierda, derecha, arriba o abajo"),
    ("espacio N", "va al espacio de trabajo N (1 a 9)"),
    ("llevar N", "manda la ventana activa al espacio N"),
    ("siguiente", "pasa el teclado a la ventana siguiente"),
    ("otra_pantalla", "pasa el teclado al monitor siguiente"),
    ("llevar_a_otra_pantalla", "manda la ventana activa al monitor siguiente"),
    ("salir", "cierra el escritorio y vuelve a la consola"),
    ("nada", "desactiva esa combinación (para anular un atajo de fábrica)"),
];

const S_ESCRITORIO: &[Seccion] = &[Seccion::nueva("escritorio", "El escritorio gráfico (se abre con la orden `escritorio`; sin él la máquina trabaja en la consola de texto).", C_ESCRITORIO)];
const S_COLORES: &[Seccion] = &[Seccion::nueva("colores", "Colores del texto y de las aplicaciones de Nuvarok.", C_COLORES)];
const S_ATAJOS: &[Seccion] = &[Seccion::nueva("atajos", "Combinaciones de teclas del escritorio. Aquí las claves son libres: la combinación = la acción.", &[]).abierta(Abierta {
    clave: combinacion,
    valor: Tipo::Accion,
    fabrica: atajos_de_fabrica,
})];

pub const TEMAS: &[Tema] = &[
    Tema::nuevo("escritorio.txt", "El escritorio gráfico.", true, S_ESCRITORIO),
    Tema::nuevo("colores.txt", "Los colores de las aplicaciones.", true, S_COLORES),
    Tema::nuevo("atajos.txt", "Los atajos de teclado.", true, S_ATAJOS).con_acciones(ACCIONES),
];
