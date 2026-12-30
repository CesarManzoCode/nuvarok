//! Los widgets del escritorio: ventanas libres hechas de partes y variables que
//! las alimentan.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const LUGARES: &[&str] = &[
    "arriba_izquierda", "arriba", "arriba_derecha", "izquierda", "centro", "derecha", "abajo_izquierda", "abajo", "abajo_derecha", "tercio",
];

const C_WIDGET: &[Clave] = &[
    clave("activo", SiNo, "si", "Se abre con el escritorio.", "Con `no`, solo con `widget abrir NOMBRE`.", &["activo = no"]),
    clave("partes", Textos, "", "Lo que lleva dentro.", "Nombres de `[parte.NOMBRE]`.", &["partes = reloj, fecha"]),
    clave("disposicion", Opcion(&["vertical", "horizontal", "encimadas"]), "vertical", "Cómo se colocan las partes.", "`encimadas`: una sobre otra.", &["disposicion = horizontal"]),
    clave("separacion", Entero(0, 1000), "0", "Puntos entre partes.", "Hueco entre una y otra.", &["separacion = 8"]),
    clave("monitor", Texto, "principal", "En qué monitor.", "`principal`, `foco`, `todos` o su número.", &["monitor = 2"]),
    clave("capa", Opcion(&["fondo", "abajo", "arriba", "encima"]), "abajo", "A qué altura.", "`fondo` y `abajo` van bajo las ventanas; `arriba` sobre ellas; `encima` también sobre pantalla completa.", &["capa = arriba"]),
    clave("lugar", Opcion(LUGARES), "arriba_izquierda", "Dónde se ancla.", "En la pantalla.", &["lugar = abajo_derecha"]),
    clave("x", Texto, "0", "Separación horizontal.", "Puntos o tanto por ciento.", &["x = 40"]),
    clave("y", Texto, "0", "Separación vertical.", "Puntos o tanto por ciento.", &["y = 10%"]),
    clave("visible", Texto, "", "Cuándo se ve.", "Una expresión; vacía = siempre.", &["visible = bateria < 20"]),
    clave("difuminar", SiNo, "no", "Desenfocar lo de detrás.", "Se nota con un fondo transparente.", &["difuminar = si"]),
    clave("raton", SiNo, "si", "Atender el ratón.", "Con `no`, los clics pasan a lo de debajo.", &["raton = no"]),
];

const C_PARTE: &[Clave] = &[
    clave("marcas", SiNo, "no", "Entender marcas en el texto.", "`<b>negrita</b>` y las demás.", &["marcas = si"]),
    clave("ajustar", SiNo, "no", "Partir en renglones.", "El texto largo baja de renglón.", &["ajustar = si"]),
    clave("renglones", Entero(0, 100), "0", "Renglones como mucho.", "0 = sin límite.", &["renglones = 3"]),
    clave("clase", Opcion(&["caja", "texto", "imagen", "boton", "deslizador", "avance", "circular", "grafica", "campo", "casilla", "lista", "revelador", "repetir", "calendario"]), "texto", "Qué es.", "Caja con partes, texto, imagen, botón, deslizador, barra de avance, anillo, gráfica, campo de escritura, casilla, lista, revelador, repetición o calendario.", &["clase = boton"]),
    clave("texto", Texto, "", "Lo que dice.", "Con `{expresiones}`.", &["texto = {hora}:{minutos}"]),
    clave("imagen", Texto, "", "Ruta de la imagen.", "Con `{expresiones}`.", &["imagen = ~/foto.png"]),
    clave("partes", Textos, "", "Lo que lleva dentro.", "De una caja, botón, lista o revelador.", &["partes = icono, nombre"]),
    clave("disposicion", Opcion(&["vertical", "horizontal", "encimadas"]), "horizontal", "Cómo se colocan sus partes.", "Y la dirección del deslizador y del avance.", &["disposicion = vertical"]),
    clave("separacion", Entero(0, 1000), "0", "Puntos entre sus partes.", "Hueco.", &["separacion = 4"]),
    clave("crece", SiNo, "no", "Tomar el sitio que sobre.", "A lo largo de su caja.", &["crece = si"]),
    clave("visible", Texto, "", "Cuándo se ve.", "Una expresión; vacía = siempre.", &["visible = ventanas > 0"]),
    clave("estado", Texto, "", "En qué estado está.", "Da `activo`, `alerta`, `elegida`, `inactivo`, `marcada` o `vacio` (o nada): con él se viste `[parte.NOMBRE:ESTADO]`.", &["estado = {bateria < 15 ? \"alerta\" : \"\"}"]),
    clave("valor", Texto, "", "El valor.", "Expresión, de deslizador, avance, anillo, gráfica, casilla y campo.", &["valor = volumen"]),
    clave("minimo", Entero(-1000000, 1000000), "0", "Valor mínimo.", "Del deslizador y las barras.", &["minimo = 10"]),
    clave("maximo", Entero(-1000000, 1000000), "100", "Valor máximo.", "Del deslizador y las barras.", &["maximo = 200"]),
    clave("accion", Texto, "", "Al pulsarlo.", "Una acción del escritorio; con `{expresiones}`.", &["accion = ejecutar musica.sh"]),
    clave("accion_medio", Texto, "", "Con el botón del medio.", "Una acción.", &["accion_medio = cerrar"]),
    clave("accion_derecho", Texto, "", "Con el botón derecho.", "Una acción.", &["accion_derecho = lanzador"]),
    clave("rueda_arriba", Texto, "", "Con la rueda hacia arriba.", "Una acción.", &["rueda_arriba = ejecutar subir.sh"]),
    clave("rueda_abajo", Texto, "", "Con la rueda hacia abajo.", "Una acción.", &["rueda_abajo = ejecutar bajar.sh"]),
    clave("al_cambiar", Texto, "", "Al mover o marcar.", "`{}` es el valor nuevo. Para un campo, al dar Enter.", &["al_cambiar = ejecutar brillo {}"]),
    clave("al_desmarcar", Texto, "", "Al desmarcar la casilla.", "Vacío = `al_cambiar` con `no`.", &["al_desmarcar = ejecutar apagar.sh"]),
    clave("pista", Texto, "", "Lo que dice el campo vacío.", "Texto de ayuda.", &["pista = buscar…"]),
    clave("revelar", Texto, "", "Cuándo se muestra lo de dentro.", "Del revelador: una expresión.", &["revelar = abierto"]),
    clave("lista", Texto, "", "Sobre qué se repite.", "Expresión que da un JSON o un texto separado por comas o renglones; en cada parte, `item` e `indice`.", &["lista = discos"]),
    clave("plantilla", Texto, "", "La parte que se repite.", "Nombre de una `[parte.NOMBRE]`.", &["plantilla = disco"]),
    clave("muestras", Entero(2, 512), "60", "Valores que guarda la gráfica.", "El último es el más nuevo.", &["muestras = 120"]),
    clave("grafica", Opcion(&["linea", "area", "barras"]), "linea", "Cómo se dibuja la gráfica.", "Línea, área o barras.", &["grafica = area"]),
];

const C_VARIABLE: &[Clave] = &[
    clave("clase", Opcion(&["fija", "orden", "intervalo", "continua", "sistema"]), "fija", "De dónde sale.", "`fija`: cambia con `widget poner`; `orden`: una vez; `intervalo`: cada `cada`; `continua`: cada renglón de una orden que sigue; `sistema`: de la máquina.", &["clase = intervalo"]),
    clave("valor", Texto, "", "Valor inicial.", "Hasta que haya otro.", &["valor = 0"]),
    clave("orden", Texto, "", "La orden.", "Del intérprete o de Linux; corre aparte.", &["orden = uptime"]),
    clave("cada", Entero(100, 86400000), "2000", "Milisegundos entre veces.", "Con `clase = intervalo`.", &["cada = 10000"]),
    clave("fuente", Opcion(&["reloj", "hora", "minutos", "segundos", "fecha", "dia", "memoria", "procesador", "persona", "maquina", "titulo", "espacio", "ventanas", "distribucion", "mayus", "num", "volumen", "silencio", "brillo"]), "reloj", "Qué de la máquina.", "Con `clase = sistema`. Todas están además disponibles por su nombre sin declararlas.", &["fuente = memoria"]),
    clave("mientras", Texto, "", "Cuándo se actualiza.", "Una expresión; vacía = siempre que algún widget esté a la vista.", &["mientras = abierto"]),
];

const ESTADOS: &[&str] = &["activo", "alerta", "elegida", "inactivo", "marcada", "vacio", "encima", "apretado"];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("widget", "Ventanas libres del escritorio.", C_WIDGET).con_objetos().con_caja(),
    Seccion::nueva("parte", "Las partes de que están hechos los widgets y el centro de avisos.", C_PARTE).con_objetos().con_estados(ESTADOS).con_caja(),
    Seccion::nueva("variable", "Lo que alimenta a los widgets.", C_VARIABLE).con_objetos(),
];

const ACCIONES: &[(&str, &str)] = &[
    ("widget abrir NOMBRE", "muestra ese widget"),
    ("widget cerrar NOMBRE", "lo quita"),
    ("widget alternar NOMBRE", "lo muestra o lo quita"),
    ("widget cerrar_todo", "quita todos"),
    ("widget poner NOMBRE TEXTO", "da valor a una variable"),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("widgets.txt", "Los widgets del escritorio.", true, SECCIONES).con_acciones(ACCIONES)];
