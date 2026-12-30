//! El fondo de pantalla.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const TIPOS: &[&str] = &["degradado", "color", "pintura", "imagen"];
const AJUSTES: &[&str] = &["cubrir", "contener", "estirar", "repetir", "centrar"];
const ORDENES: &[&str] = &["normal", "azar", "baraja", "ascendente", "descendente", "nuevas", "viejas"];
const PAUSAS: &[&str] = &["nunca", "completa", "maximizada", "activa"];
const TRANSICIONES: &[&str] = &[
    "ninguna", "fundido", "izquierda", "derecha", "arriba", "abajo", "barrido", "onda", "crecer", "centro", "encoger", "cualquiera",
    "azar", "empujar_izquierda", "empujar_derecha", "empujar_arriba", "empujar_abajo", "pixeles",
];

const C_FONDO: &[Clave] = &[
    clave("monitores", Textos, "", "En qué monitores.",
        "Nombres separados por comas (`principal`, el del conector o su número). Sin poner, en todos. Solo cuenta en `[fondo.NOMBRE]`.", &["monitores = HDMI-A-1"]),
    clave("espacios", Textos, "", "En qué espacios.", "Números o nombres separados por comas. Sin poner, en todos. Solo cuenta en `[fondo.NOMBRE]`.", &["espacios = 1, web"]),
    clave("tipo", Opcion(TIPOS), "degradado", "Qué se ve.",
        "`color` usa `color_1`; `degradado`, de `color_1` arriba a `color_2` abajo; `pintura`, lo que diga `pintura`; `imagen`, lo que diga `ruta`.", &["tipo = imagen"]),
    clave("color_1", Color, "#1b1f3b", "Color del fondo, o el de arriba en un degradado.", "Se usa con `tipo = color` y `tipo = degradado`.", &["color_1 = #000000"]),
    clave("color_2", Color, "#0b0d17", "El de abajo en un degradado.", "Con `tipo = color` no cuenta.", &["color_2 = #202040"]),
    clave("pintura", Pintura, "", "Cualquier color o degradado.", "Con `tipo = pintura`.", &["pintura = radial(#283457, #0b0d17)", "pintura = lineal(45, #ff0080, #7928ca 60%, #000000)"]),
    clave("ruta", Ruta, "", "Una imagen, o una carpeta con varias.",
        "PNG, JPEG, GIF, WebP, BMP o SVG. Si no empieza por `/` ni `~`, cuenta desde la carpeta de la persona.", &["ruta = ~/Imágenes/fondos"]),
    clave("ajuste", Opcion(AJUSTES), "cubrir", "Cómo se acomoda la imagen a la pantalla.",
        "`cubrir` la llena recortando lo que sobre; `contener` la muestra entera; `estirar` la deforma; `repetir` la pone en mosaico; `centrar` la deja a su tamaño.", &["ajuste = contener"]),
    clave("relleno", Color, "#000000", "Color de lo que la imagen no cubre.", "Se ve con `contener` y `centrar`, y a través de lo transparente.", &["relleno = #1a1b26"]),
    clave("cada", Entero(0, 604_800), "30", "Cada cuántos segundos cambia la imagen de una carpeta.", "0 = solo con la acción `fondo siguiente`.", &["cada = 600"]),
    clave("orden", Opcion(ORDENES), "normal", "En qué orden salen las de una carpeta.",
        "`normal`: como las da el disco; `azar`: cualquiera cada vez; `baraja`: al azar sin repetir hasta terminar; por nombre, `ascendente` o `descendente`; por fecha, `nuevas` o `viejas` primero.", &["orden = baraja"]),
    clave("subcarpetas", SiNo, "no", "Contar las imágenes de las carpetas de dentro.", "Hasta ocho niveles.", &["subcarpetas = si"]),
    clave("animar", SiNo, "si", "Mover las imágenes animadas.", "Con `no` se queda el primer cuadro.", &["animar = no"]),
    clave("velocidad", Decimal(0, 10), "1", "Velocidad de las imágenes animadas.", "2 = el doble; 0 = quietas.", &["velocidad = 0.5"]),
    clave("pausar", Opcion(PAUSAS), "completa", "Cuándo se detienen las animadas.",
        "`completa`: con una ventana a pantalla completa delante; `maximizada`: también con una maximizada; `activa`: con cualquier ventana a la vista.", &["pausar = activa"]),
    clave("pausar_con", Textos, "", "Programas que las detienen mientras estén abiertos.", "Nombres separados por comas.", &["pausar_con = steam, obs"]),
    clave("soltar_al_pausar", SiNo, "no", "Soltar la memoria de la animación mientras está detenida.", "Al volver empieza desde el principio.", &["soltar_al_pausar = si"]),
    clave("transicion", Opcion(TRANSICIONES), "ninguna", "Cómo se pasa de un fondo a otro.",
        "`izquierda`, `derecha`, `arriba` y `abajo` barren hacia ese lado; `barrido` y `onda`, según `transicion_angulo`; `crecer` y `encoger`, desde `transicion_posicion`; `centro` crece desde el medio; `cualquiera` crece o encoge desde un punto al azar; `azar` elige una cada vez.",
        &["transicion = onda"]),
    clave("transicion_ms", Entero(0, 60_000), "", "Duración del paso.", "En milisegundos. Sin poner, la de `[animacion.fondo]`.", &["transicion_ms = 1500"]),
    clave("transicion_curva", Curva, "", "Ritmo del paso.", "Sin poner, la de `[animacion.fondo]`.", &["transicion_curva = suave"]),
    clave("transicion_posicion", Texto, "50 50", "Desde qué punto crece o encoge.", "Horizontal y vertical, en tanto por ciento de la pantalla.", &["transicion_posicion = 100 0"]),
    clave("transicion_angulo", Entero(0, 360), "90", "Hacia dónde va un barrido o una onda.", "En grados: 0 hacia arriba, 90 a la derecha.", &["transicion_angulo = 30"]),
    clave("transicion_crestas", Entero(1, 64), "5", "Crestas de la onda.", "A lo largo de su borde.", &["transicion_crestas = 12"]),
    clave("transicion_alto", Entero(0, 50), "5", "Alto de la onda.", "En tanto por ciento de la pantalla.", &["transicion_alto = 2"]),
    clave("transicion_cuadros", Entero(0, 1000), "0", "Cuadros por segundo del paso, como mucho.", "0 = los del monitor.", &["transicion_cuadros = 30"]),
    clave("transicion_suavidad", Entero(0, 100), "3", "Cuánto del borde que avanza va fundido.", "En tanto por ciento.", &["transicion_suavidad = 20"]),
];

const SECCIONES: &[Seccion] = &[Seccion::nueva(
    "fondo",
    "El fondo de pantalla. `[fondo]` vale en todas partes; en cada `[fondo.NOMBRE]` va lo distinto para ciertos monitores o espacios, y si casan varias manda la última.",
    C_FONDO,
)
.con_objetos()];

const ALIAS: &[(&str, &str)] =
    &[("escritorio.fondo", "fondo.tipo"), ("escritorio.fondo_color_1", "fondo.color_1"), ("escritorio.fondo_color_2", "fondo.color_2")];

const ACCIONES: &[(&str, &str)] = &[
    ("fondo siguiente", "pasa a la imagen que sigue"),
    ("fondo anterior", "vuelve a la imagen de antes"),
    ("fondo poner TEXTO", "pone esa imagen o carpeta hasta que cambie la configuración"),
    ("fondo volver", "vuelve a lo que dice la configuración"),
    ("fondo pausar", "detiene las animadas y el cambio de imagen, o los sigue"),
    ("fondo cual", "dice qué fondo se ve en cada monitor"),
];

pub const TEMAS: &[Tema] =
    &[Tema::nuevo("fondo.txt", "El fondo de pantalla.", true, SECCIONES).con_alias(ALIAS).con_acciones(ACCIONES)];
