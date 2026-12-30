//! El escritorio, los colores de las aplicaciones y los atajos: temas
//! personales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Abierta, Clave, Seccion, Tema, Tipo, Tipo::*, clave};

const ESCRITORIO: &str = "al momento si el escritorio está abierto";

const C_ESCRITORIO: &[Clave] = &[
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
        ("super+mayus+h", "restaurar"),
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
    "arriba", "abajo", "imprimir", "menos", "mas", "coma", "punto", "bloq_mayus", "bloq_despl", "pausa", "menu", "f1", "f2", "f3", "f4", "f5", "f6",
    "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14", "f15", "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24", "num_0", "num_1",
    "num_2", "num_3", "num_4", "num_5", "num_6", "num_7", "num_8", "num_9", "num_punto", "num_enter", "num_mas", "num_menos", "num_por",
    "num_entre", "raton_izquierdo", "raton_derecho", "raton_medio", "raton_atras", "raton_adelante", "rueda_arriba", "rueda_abajo",
    "rueda_izquierda", "rueda_derecha", "cualquiera",
];
/// Otros nombres de lo mismo.
const OTROS_NOMBRES: [(&str, &str); 14] = [
    ("entrar", "enter"),
    ("intro", "enter"),
    ("esc", "escape"),
    ("borrar", "retroceso"),
    ("tabulador", "tab"),
    ("supr", "suprimir"),
    ("meta", "super"),
    ("control", "ctrl"),
    ("shift", "mayus"),
    ("raton_1", "raton_izquierdo"),
    ("raton_2", "raton_derecho"),
    ("raton_3", "raton_medio"),
    ("raton_4", "raton_atras"),
    ("raton_5", "raton_adelante"),
];

/// Una letra, un dígito, una con nombre, `tecla_N` (por su lugar en el teclado) o
/// `raton_N`.
fn es_tecla(t: &str) -> bool {
    let numero = |antes: &str, a: u32, b: u32| {
        t.strip_prefix(antes).filter(|n| n.bytes().all(|x| x.is_ascii_digit())).and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| (a..=b).contains(&n))
    };
    (t.len() == 1 && t.bytes().all(|b| b.is_ascii_alphanumeric())) || TECLAS.contains(&t) || numero("tecla_", 4, 223) || numero("raton_", 1, 32)
}

/// La combinación en su forma canónica: minúsculas y los modificadores en orden. Lleva
/// una tecla, dos (la primera ya apretada) o solo modificadores.
pub(super) fn combinacion(texto: &str) -> Result<String, String> {
    let t = texto.to_ascii_lowercase();
    let partes: Vec<&str> =
        t.split('+').map(str::trim).map(|p| OTROS_NOMBRES.iter().find(|o| o.0 == p).map_or(p, |o| o.1)).collect();
    let teclas: Vec<&str> = partes.iter().copied().filter(|p| !MODIFICADORES.contains(p)).collect();
    if let Some(mala) = teclas.iter().find(|p| !es_tecla(p)) {
        return Err(format!(
            "«{}» no es una tecla ni un modificador ({}): es una letra, un dígito, `tecla_N`, `raton_N` o una de {}",
            mala,
            MODIFICADORES.join(", "),
            TECLAS.join(", ")
        ));
    }
    if teclas.len() > 2 {
        return Err(format!("«{}» lleva más de dos teclas; para una tras otra está `[atajo.NOMBRE]`", texto));
    }
    let en_orden: Vec<&str> = MODIFICADORES.into_iter().filter(|m| partes.contains(m)).chain(teclas).collect();
    Ok(en_orden.join("+"))
}

/// Las acciones que un atajo (o cualquier clave de tipo acción) admite. Las
/// palabras en mayúsculas se reemplazan: PROGRAMA, DIRECCION, N, NUMERO,
/// NOMBRE y TEXTO (todo lo que sigue).
const ACCIONES: &[(&str, &str)] = &[
    ("abrir PROGRAMA", "abre ese programa en una ventana nueva (por ejemplo `abrir terminal`)"),
    ("ejecutar TEXTO", "corre una orden sin ventana; con `[flotante = si; espacio = 3]` delante, reglas para la ventana que abra"),
    ("lista TEXTO", "varias acciones seguidas, separadas por `;`"),
    ("sobre TEXTO", "una acción sobre otra ventana, sin darle el foco: `sobre programa:firefox cerrar`. La ventana es activa, puntero, flotante, mosaico, ventana:N, programa:…, titulo:… o etiqueta:…"),
    ("lanzador", "abre la lista de programas"),
    ("cerrar", "cierra la ventana activa"),
    ("matar", "termina el programa de la ventana activa sin preguntarle"),
    ("elegir_y_matar", "termina el programa de la ventana en que se haga el siguiente clic"),
    ("pantalla_completa", "la ventana activa ocupa toda la pantalla, o vuelve"),
    ("pantalla_completa TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("maximizar", "la ventana activa ocupa el lugar de todas, con la barra a la vista, o vuelve"),
    ("maximizar TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("cubrir TEXTO", "lo que cubre y lo que se le dice al programa: dos de `nada`, `maximizada` y `completa`"),
    ("flotante", "la ventana activa sale del mosaico, o vuelve a él"),
    ("flotante TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("fijar", "la ventana activa flota y se ve en todos los espacios, o deja de hacerlo"),
    ("fijar TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("seudo", "la ventana activa guarda su tamaño dentro del mosaico, o lo llena"),
    ("seudo TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("centrar", "pone al centro la ventana activa, si flota"),
    ("minimizar", "guarda la ventana activa; vuelve con `restaurar` o desde la lista de programas"),
    ("restaurar", "vuelve a mostrar la última minimizada; otra vez, la anterior"),
    ("restaurar NUMERO", "vuelve a mostrar una minimizada, por su número"),
    ("adelante", "pone la ventana activa delante de las que flotan"),
    ("atras", "pone la ventana activa detrás de las que flotan"),
    ("mover_a TEXTO", "lleva la que flota a un punto: `100 50` o `10% 10%`"),
    ("mover_por NUMERO NUMERO", "corre la que flota esos puntos a la derecha y abajo"),
    ("medir TEXTO", "le da un tamaño: `640 480` o `50% 60%`"),
    ("crecer NUMERO NUMERO", "la agranda esos puntos de ancho y de alto; negativos la encogen"),
    ("arrastrar", "mueve la ventana bajo el ratón mientras siga apretado el atajo"),
    ("estirar", "estira la ventana bajo el ratón mientras siga apretado el atajo"),
    ("estirar con_proporcion", "lo mismo, guardando su proporción"),
    ("etiquetar TEXTO", "`+x` pone la etiqueta x a la ventana activa, `-x` la quita y `x` la cambia"),
    ("sin_etiquetas", "le quita todas las etiquetas"),
    ("propiedad NOMBRE TEXTO", "cambia en la ventana activa una clave de `[regla.NOMBRE]`: `propiedad opacidad 80`; `nada` la quita"),
    ("tragada", "muestra u oculta la terminal que quedó detrás de la ventana activa"),
    ("foco DIRECCION", "pasa el teclado a la ventana de la izquierda, derecha, arriba o abajo"),
    ("mover DIRECCION", "mueve la ventana activa hacia la izquierda, derecha, arriba o abajo"),
    ("mover_con_grupo DIRECCION", "como `mover`, y entra al grupo de ese lado o sale del suyo"),
    ("intercambiar TEXTO", "cambia de lugar con la de un lado, `siguiente`, `anterior` u otra ventana"),
    ("siguiente", "pasa el teclado a la ventana siguiente"),
    ("ventana_siguiente", "pasa el teclado a la siguiente de este espacio"),
    ("ventana_siguiente NOMBRE", "solo entre las `flotantes` o las del `mosaico`"),
    ("ventana_anterior", "pasa el teclado a la anterior de este espacio"),
    ("ventana_anterior NOMBRE", "solo entre las `flotantes` o las del `mosaico`"),
    ("enfocar TEXTO", "pasa el teclado a una ventana, dicha como en `sobre`"),
    ("enfocar_ultima", "vuelve a la ventana que tuvo antes el teclado"),
    ("enfocar_urgente", "va a la que pide atención o, si ninguna, a la última"),
    ("acomodo TEXTO", "le habla al acomodo: `usar maestro`, `usar configurado`, `ciclo mosaico columnas`, `preseleccionar derecha`, `girar`, `voltear`, `agregar_maestra`, `enfocar_maestra`, `lado siguiente`, `ancho +lista`, `juntar`, `separar`, `centrar`…"),
    ("grupo", "hace un grupo con la ventana activa, o lo deshace"),
    ("grupo TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("grupo_siguiente", "pasa a la pestaña siguiente"),
    ("grupo_anterior", "pasa a la pestaña anterior"),
    ("grupo_pestana NUMERO", "va a esa pestaña (1 es la primera)"),
    ("grupo_recorrer", "corre la pestaña un lugar adelante"),
    ("grupo_recorrer NOMBRE", "lo mismo, `adelante` o `atras`"),
    ("grupo_meter DIRECCION", "mete la ventana activa al grupo de ese lado"),
    ("grupo_meter_o_crear DIRECCION", "lo mismo, y si no hay grupo lo hace"),
    ("grupo_sacar", "saca la ventana activa de su grupo"),
    ("grupo_sacar DIRECCION", "la saca hacia ese lado"),
    ("grupo_bloquear", "nadie entra al grupo ni sale de él, o vuelve a dejar"),
    ("grupo_bloquear TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("grupos_bloquear", "bloquea todos los grupos, o los deja"),
    ("grupos_bloquear TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("grupo_prohibir", "la ventana activa no puede entrar a grupos, o vuelve a poder"),
    ("grupo_prohibir TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("grupos_ignorar_bloqueo", "no se hace caso de los bloqueos, o vuelve a hacerse"),
    ("grupos_ignorar_bloqueo TEXTO", "lo mismo, diciendo cuál: `si` o `no`"),
    ("espacio N", "va al espacio de trabajo N (1 a 9)"),
    ("espacio TEXTO", "va a un espacio: `+1`, `-1`, `abierto+1`, `pantalla+1`, `pantalla_vacios+1`, `anterior`, `anterior_pantalla`, `vacio`, `vacio_siguiente`, `vacio_pantalla`, `nombre:NOMBRE` o `especial:NOMBRE`"),
    ("llevar N", "manda la ventana activa al espacio N"),
    ("llevar TEXTO", "la manda a un espacio dicho como en `espacio`"),
    ("llevar_y_seguir TEXTO", "la manda a un espacio y va con ella"),
    ("traer_espacio TEXTO", "muestra ese espacio en esta pantalla, aunque se vea en otra"),
    ("mostrar_espacio TEXTO", "lo muestra en su pantalla sin ir a él"),
    ("espacio_especial", "muestra u oculta el espacio especial encima del de ahora"),
    ("espacio_especial TEXTO", "lo mismo con el especial de ese nombre"),
    ("espacio_a_pantalla TEXTO", "lleva un espacio a una pantalla: `espacio_a_pantalla 3 2`; sin espacio, el de ahora. La pantalla es un número, un nombre, un lado, `+1` o `actual`"),
    ("nombrar_espacio", "le quita el nombre al espacio de ahora"),
    ("nombrar_espacio TEXTO", "le pone nombre al espacio de ahora"),
    ("numerar_espacio NUMERO", "le cambia el número al espacio de ahora por uno vacío"),
    ("intercambiar_pantallas TEXTO", "dos pantallas cambian sus espacios: `intercambiar_pantallas 1 2`"),
    ("otra_pantalla", "pasa el teclado al monitor siguiente"),
    ("llevar_a_otra_pantalla", "manda la ventana activa al monitor siguiente"),
    ("foco_a_pantalla TEXTO", "pasa el teclado a esa pantalla"),
    ("llevar_a_pantalla TEXTO", "manda la ventana activa a esa pantalla; con `sin_seguir` detrás, sin ir con ella"),
    ("pantallas", "apaga la imagen de los monitores, o la enciende"),
    ("pantallas NOMBRE", "lo mismo, diciendo cuál: `encender`, `apagar` o `alternar`"),
    ("puntero_a NUMERO NUMERO", "lleva el ratón a ese punto"),
    ("puntero_a_esquina NUMERO", "lleva el ratón a una esquina de la ventana activa: 0 abajo a la izquierda, 1 abajo a la derecha, 2 arriba a la derecha y 3 arriba a la izquierda"),
    ("modo NOMBRE", "rigen los atajos de ese modo; `normal` vuelve a los de siempre"),
    ("pasar_tecla", "la tecla del atajo le llega también a la ventana"),
    ("enviar_atajo TEXTO", "le manda esa combinación a la ventana activa"),
    ("apretar_tecla TEXTO", "le aprieta esa combinación sin soltarla"),
    ("soltar_tecla TEXTO", "le suelta esa combinación"),
    ("soltar_captura", "le quita el ratón a la ventana que lo tiene capturado"),
    ("suceso TEXTO", "manda un suceso `propio` a quien oiga con `escritorio sucesos`"),
    ("recargar", "vuelve a leer la configuración y quita lo cambiado al vuelo"),
    ("repintar", "vuelve a dibujar todo"),
    ("bloquear", "bloquea la sesión"),
    ("suspender", "suspende la máquina"),
    ("apagar", "apaga la máquina"),
    ("reiniciar", "reinicia la máquina"),
    ("menu_de_salir", "abre el menú de salir"),
    ("salir", "cierra el escritorio y vuelve a la consola"),
    ("nada", "desactiva esa combinación (para anular un atajo de fábrica)"),
];

const C_ATAJO: &[Clave] = &[
    clave("activo", SiNo, "si", "Que el atajo rija.", "Con `no`, es como si no estuviera.", &["activo = no"]),
    clave("teclas", Texto, "", "La combinación.", "Como en `[atajos]`; varias separadas por espacios se aprietan una tras otra.", &["teclas = super+k", "teclas = super+x super+c", "teclas = super+raton_atras"]),
    clave("accion", Accion, "", "Qué hace.", "Como en `[atajos]`.", &["accion = maximizar"]),
    clave("descripcion", Texto, "", "Para qué es.", "Sale en `escritorio atajos`.", &["descripcion = Terminal flotante"]),
    clave("cuando", Opcion(&["apretar", "soltar", "sostener", "clic", "arrastre"]), "apretar", "En qué momento corre.",
        "`soltar`: al soltarla; `sostener`: tras tenerla `sostener_ms`; `clic`: al soltar el botón sin haberse movido; `arrastre`: al soltarlo tras moverse.", &["cuando = soltar"]),
    clave("sostener_ms", Entero(50, 10000), "500", "Cuánto hay que tenerla apretada.", "En milisegundos, con `cuando = sostener`.", &["sostener_ms = 800"]),
    clave("modo", Texto, "", "En qué modo rige.", "El nombre que pone la acción `modo`; vacío = en el normal.", &["modo = tamano"]),
    clave("en_todos_los_modos", SiNo, "no", "Rige en cualquier modo.", "También en el normal.", &["en_todos_los_modos = si"]),
    clave("repetir", Opcion(&["si", "no"]), "", "Repetirse mientras siga apretada.", "Vacío = solo `foco`, `mover` y parecidas.", &["repetir = si"]),
    clave("con_bloqueo", SiNo, "no", "Rige con la pantalla bloqueada.", "Ninguno puede quitar el bloqueo ni mandarle nada a una ventana.", &["con_bloqueo = si"]),
    clave("tambien_a_la_ventana", SiNo, "no", "La tecla le llega también a la ventana.", "Con `no`, se queda en el atajo.", &["tambien_a_la_ventana = si"]),
    clave("a_la_ventana_si_falla", SiNo, "no", "Le llega si la acción no pudo hacerse.", "Por ejemplo `foco` sin nada de ese lado.", &["a_la_ventana_si_falla = si"]),
    clave("sin_modificadores", SiNo, "no", "No importan los modificadores apretados.", "Rige con cualquiera.", &["sin_modificadores = si"]),
    clave("siempre", SiNo, "no", "Rige aunque otro atajo use la misma tecla.", "Corren los dos.", &["siempre = si"]),
    clave("aunque_los_pida", SiNo, "no", "Rige aunque la ventana se quede con los atajos.", "Una máquina virtual, por ejemplo.", &["aunque_los_pida = si"]),
    clave("con_captura", SiNo, "no", "Rige aunque la ventana tenga capturado el ratón.", "Un juego, por ejemplo.", &["con_captura = si"]),
    clave("dispositivo", Texto, "", "Solo con este teclado o ratón.", "Un patrón con `*` de su nombre, como lo da `escritorio aparatos`; vacío = con cualquiera.", &["dispositivo = *Logitech*"]),
];

const C_MODO: &[Clave] = &[
    clave("despues", Texto, "", "A qué modo se pasa tras usar uno de sus atajos.", "`normal` u otro; vacío = se queda.", &["despues = normal"]),
    clave("salir_con_otra", SiNo, "no", "Cualquier tecla sin atajo sale del modo.", "Con `no`, se queda en él.", &["salir_con_otra = si"]),
];

const C_GESTO: &[Clave] = &[
    clave("activo", SiNo, "si", "Que el gesto rija.", "Con `no`, es como si no estuviera.", &["activo = no"]),
    clave("dedos", Entero(2, 9), "3", "Con cuántos dedos.", "En el panel táctil.", &["dedos = 4"]),
    clave("hacia", Opcion(&["cualquiera", "horizontal", "vertical", "izquierda", "derecha", "arriba", "abajo", "pellizco", "juntar", "separar"]), "cualquiera", "Hacia dónde.",
        "`pellizco` vale por juntar y separar.", &["hacia = horizontal"]),
    clave("con", Texto, "", "Con qué modificadores apretados.", "Vacío = con cualquiera.", &["con = super"]),
    clave("accion", Texto, "", "Qué hace.",
        "Sigue a los dedos: `espacios`, `columnas`, `mover_ventana`, `estirar_ventana` o `acercar`; o una acción como las de `[atajos]`, una vez.", &["accion = espacios", "accion = espacio_especial"]),
    clave("escala", Decimal(0, 10), "1", "Cuánto se mueve por lo que corren los dedos.", "De 0.1 a 10; 2 = el doble.", &["escala = 1.5"]),
    clave("aunque_los_pida", SiNo, "no", "Rige aunque la ventana se quede con los atajos.", "Una máquina virtual, por ejemplo.", &["aunque_los_pida = si"]),
];

const C_GESTOS: &[Clave] = &[
    clave("distancia", Entero(1, 500), "40", "Milímetros que recorren los dedos para pasar una pantalla.", "Menos = más rápido.", &["distancia = 25"]),
    clave("invertir", SiNo, "si", "El contenido sigue a los dedos.", "Con `no`, va al revés.", &["invertir = no"]),
    clave("parte_para_cambiar", Decimal(0, 1), "0.5", "Parte de la pantalla que hay que correr para cambiar de espacio.", "Con menos, vuelve.", &["parte_para_cambiar = 0.3"]),
    clave("velocidad_minima", Entero(0, 2000), "80", "Milímetros por segundo con que cambia aunque se corra poco.", "0 = nunca por la velocidad.", &["velocidad_minima = 50"]),
    clave("pasar_a_vacios", SiNo, "si", "Se puede pasar a un espacio vacío.", "Con `no`, solo entre los que tienen ventanas.", &["pasar_a_vacios = no"]),
    clave("sin_tope", SiNo, "no", "Un gesto puede pasar varios espacios.", "Con `no`, uno.", &["sin_tope = si"]),
    clave("fijar_sentido", SiNo, "si", "Una vez empezado, no cambia de sentido.", "Con `no`, se decide a cada momento.", &["fijar_sentido = no"]),
    clave("umbral_de_sentido", Entero(1, 500), "2", "Milímetros para decidir el sentido.", "Más = menos equivocaciones.", &["umbral_de_sentido = 5"]),
    clave("encajar_columnas", SiNo, "si", "Al soltar, la cinta de columnas se encaja.", "Con `no`, queda donde se dejó.", &["encajar_columnas = no"]),
];

const S_ESCRITORIO: &[Seccion] = &[Seccion::nueva("escritorio", "El escritorio gráfico (se abre con la orden `escritorio`; sin él la máquina trabaja en la consola de texto).", C_ESCRITORIO)];
const S_COLORES: &[Seccion] = &[Seccion::nueva("colores", "Colores del texto y de las aplicaciones de Nuvarok. Se pueden agregar otros con el nombre que se quiera.", C_COLORES)
    .abierta(Abierta { clave: super::nombre_libre, valor: Tipo::Color, fabrica: super::sin_fabrica })];
const S_ATAJOS: &[Seccion] = &[
    Seccion::nueva("atajos", "Combinaciones de teclas del escritorio. Aquí las claves son libres: la combinación = la acción.", &[]).abierta(Abierta {
        clave: combinacion,
        valor: Tipo::Accion,
        fabrica: atajos_de_fabrica,
    }),
    Seccion::nueva("atajo", "Un atajo con opciones, en su `[atajo.NOMBRE]`.", C_ATAJO).con_objetos(),
    Seccion::nueva("modo", "Un modo de atajos, en su `[modo.NOMBRE]`; se entra con la acción `modo NOMBRE`.", C_MODO).con_objetos(),
    Seccion::nueva("gesto", "Un gesto del panel táctil, en su `[gesto.NOMBRE]`.", C_GESTO).con_objetos(),
    Seccion::nueva("gestos", "Lo de todos los gestos.", C_GESTOS),
];

pub const TEMAS: &[Tema] = &[
    Tema::nuevo("escritorio.txt", "El escritorio gráfico.", true, S_ESCRITORIO),
    Tema::nuevo("colores.txt", "Los colores de las aplicaciones.", true, S_COLORES),
    Tema::nuevo("atajos.txt", "Los atajos de teclado y de ratón, sus modos y los gestos.", true, S_ATAJOS).con_acciones(ACCIONES),
];
