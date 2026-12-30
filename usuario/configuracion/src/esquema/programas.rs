//! Los programas de Nuvarok: `[programa]` para todos y `[programa.NOMBRE]` para
//! uno, una sección por cada control, sus atajos y el resaltado del editor.

use alloc::string::String;

use super::{Abierta, Seccion, Tema, Tipo::*, clave, sin_fabrica};

const ESTADOS: &[&str] = &["encima", "apretado", "foco", "elegido", "apagado"];

/// Todo lo que un atajo de un programa puede pedir.
const ACCIONES: &[&str] = &[
    "nada", "abrir", "abrir_con", "abrir_terminal", "actualizar", "adelante", "arriba", "volver", "subir", "nueva_carpeta",
    "nuevo_archivo", "renombrar", "copiar", "cortar", "pegar", "borrar", "ocultos", "discos", "ruta", "imprimir", "vista",
    "lugares", "vista_previa", "propiedades", "guardar", "guardar_como", "deshacer", "rehacer", "buscar", "siguiente",
    "anterior", "todo", "cerrar", "distribuciones", "numeros", "ajuste", "espacios", "ir_a", "terminar", "aplicar",
    "descartar", "encender", "desconectar", "oculta", "guardadas", "punto", "detalles", "pais", "energia", "otra_tarjeta",
    "conectar", "opciones", "ajustes", "olvidar", "expulsar", "instalar", "quitar", "registrar", "ver", "foto",
    "sintonizar", "programas", "parar", "agregar", "escanear", "estado", "predeterminada", "cancelar", "impresoras",
    "escaneres", "trabajos", "menu", "unidos", "visible", "emparejar", "enviar", "recibir", "usar_red", "dar_red", "entrar",
    "super_sudo", "ajustar", "enviar_sms", "itinerancia", "mensajes", "operador", "otro_modem", "pin", "radio", "redes",
    "armar", "armar_leer", "comprobar", "dar_disco", "sacar", "soltar", "camara", "tv", "permisos", "dispositivo", "modo",
    "sintonizador", "sistema", "polarizacion", "ver_permisos", "permitir", "negar", "preguntar", "ver_programa",
];

const C_PROGRAMA: &[super::Clave] = &[
    clave("fondo", Pintura, "", "Fondo de la ventana.",
        "Un color, un degradado, una imagen o `nada`; con transparencia deja ver lo de detrás.",
        &["fondo = #1a1b26e0", "fondo = lineal(90, #1a1b26, #283457)"]).hereda("colores.fondo"),
    clave("color", Pintura, "", "Color del texto.", "El del texto del programa.", &["color = #c0caf5"]).hereda("colores.texto"),
    clave("tenue", Color, "", "Texto secundario.", "Ayudas y detalles.", &["tenue = #777777"]).hereda("colores.tenue"),
    clave("acento", Color, "", "Color de lo destacado.", "El foco y lo principal.", &["acento = #9ece6a"]).hereda("colores.acento"),
    clave("realce", Color, "", "Fondo de lo seleccionado.", "Detrás de lo elegido.", &["realce = #333333"]).hereda("colores.realce"),
    clave("error", Color, "", "Color de los errores.", "Los fallos y avisos.", &["error = #ff0000"]).hereda("colores.error"),
    clave("aumento", Decimal(1, 4), "", "Escala del programa.", "Admite decimales.", &["aumento = 1.25"]).hereda("escritorio.escala"),
    clave("emergentes", SiNo, "no", "Decir el atajo al señalar un botón.", "Un texto junto al puntero.", &["emergentes = si"]),
    clave("textos", Textos, "", "Textos de los botones.",
        "`nombre=Texto`, separados por comas; el nombre es el texto de fábrica en minúsculas, sin acentos y con `_`.",
        &["textos = nueva_carpeta=Crear carpeta, borrar=Eliminar"]),
    clave("botones", Textos, "", "Qué botones se ven y en qué orden.",
        "Nombres de acciones; vacío = todos. Para ninguno, quite `botones` de `partes`.", &["botones = subir,copiar,pegar"]),
    clave("partes", Textos, "", "Qué partes se ven y en qué orden.",
        "Vacío = las de fábrica. Cada programa tiene las suyas: botones, lista, estado, cabecera…", &["partes = lista,estado"]),
    clave("columnas", Textos, "", "Qué columnas se ven, en qué orden y de qué ancho.",
        "`nombre` o `nombre:ANCHO` en caracteres; 0 = lo que quede.", &["columnas = nombre,tamano:12"]),
    clave("orden", Texto, "", "Por qué se ordena la lista.", "El nombre de una columna; con `-` delante, al revés.",
        &["orden = -tamano"]),
    clave("cada", Entero(0, 3_600_000), "0", "Cada cuánto se actualiza, en milisegundos.", "0 = lo del programa.", &["cada = 2000"]),
    clave("confirmar", SiNo, "si", "Preguntar antes de lo que se pierde.", "Con `no`, se hace sin preguntar.", &["confirmar = no"]),
    clave("clic", Texto, "", "Qué hace un clic en la lista.", "El nombre de una acción del programa, o `nada`.", &["clic = abrir"]),
    clave("clic_doble", Texto, "", "Qué hace un doble clic.", "Como `clic`.", &["clic_doble = abrir"]),
    clave("clic_derecho", Texto, "", "Qué hace un clic derecho.", "Como `clic`; `menu` abre el menú.", &["clic_derecho = menu"]),
    clave("clic_medio", Texto, "", "Qué hace un clic con la rueda.", "Como `clic`.", &["clic_medio = abrir_con"]),
    clave("ancho_inicial", Entero(0, 16384), "0", "Ancho al abrirse.", "En puntos; 0 = el del programa.", &["ancho_inicial = 900"]),
    clave("alto_inicial", Entero(0, 16384), "0", "Alto al abrirse.", "En puntos; 0 = el del programa.", &["alto_inicial = 600"]),
    // Editor.
    clave("numeros", Opcion(&["absolutos", "relativos", "no"]), "absolutos", "Editor: números de renglón.",
        "Con `relativos`, los demás renglones dicen a cuántos están del actual.", &["numeros = relativos"]),
    clave("renglon_actual", SiNo, "no", "Editor: resaltar el renglón del cursor.", "Con el color de `realce`.",
        &["renglon_actual = si"]),
    clave("guias", SiNo, "no", "Editor: guías de sangría.", "Una raya en cada nivel.", &["guias = si"]),
    clave("espacios_visibles", SiNo, "no", "Editor: mostrar espacios y tabuladores.", "Con marcas tenues.",
        &["espacios_visibles = si"]),
    clave("tabulador", Entero(1, 16), "4", "Editor: columnas de un tabulador.", "Lo que avanza en pantalla.", &["tabulador = 8"]),
    clave("sangria", Opcion(&["tabulador", "espacios"]), "tabulador", "Editor: qué pone la tecla Tab.",
        "Con `espacios`, los que falten hasta el siguiente tabulador.", &["sangria = espacios"]),
    clave("sangria_sola", SiNo, "no", "Editor: repetir la sangría al pasar de renglón.", "Al pulsar Entrar.", &["sangria_sola = si"]),
    clave("ajuste_renglon", SiNo, "no", "Editor: partir los renglones largos.", "Se ven enteros sin desplazar a lo ancho.",
        &["ajuste_renglon = si"]),
    clave("columna_guia", Entero(0, 400), "0", "Editor: columna marcada.", "0 = ninguna.", &["columna_guia = 100"]),
    clave("cursor", Opcion(&["bloque", "raya", "subrayado"]), "bloque", "Editor: forma del cursor.", "Cómo se ve.",
        &["cursor = raya"]),
    clave("resaltado", SiNo, "no", "Editor: resaltar la sintaxis.", "El lenguaje se sabe por la extensión o el nombre.",
        &["resaltado = si"]),
    clave("tema_sintaxis", Texto, "", "Editor: tema del resaltado.", "El nombre de un `[sintaxis.NOMBRE]`; vacío = los colores del tema.",
        &["tema_sintaxis = noche"]),
    clave("parentesis", SiNo, "no", "Editor: marcar el paréntesis que hace par.", "También llaves y corchetes.", &["parentesis = si"]),
    clave("guardar_solo", Entero(0, 3600), "0", "Editor: guardar solo tras estos segundos sin escribir.", "0 = no.",
        &["guardar_solo = 5"]),
    clave("finales", Opcion(&["conservar", "lf", "crlf"]), "conservar", "Editor: finales de renglón al guardar.",
        "`conservar` deja los que traía el archivo.", &["finales = lf"]),
    clave("formato_estado", Texto, "", "Editor: qué dice la barra de estado.",
        "Con {marca}, {linea}, {columna}, {total}, {lenguaje}, {ruta} y {estado}.", &["formato_estado = {linea}:{columna} {ruta}"]),
    // Archivos.
    clave("vista", Opcion(&["lista", "rejilla", "arbol"]), "lista", "Archivos: cómo se ven.", "Lista, rejilla o árbol.",
        &["vista = rejilla"]),
    clave("ocultos", SiNo, "no", "Archivos: mostrar los ocultos.", "Los que empiezan con punto.", &["ocultos = si"]),
    clave("iconos", SiNo, "no", "Archivos: un icono según el tipo.", "Delante del nombre.", &["iconos = si"]),
    clave("carpetas_primero", SiNo, "si", "Archivos: las carpetas juntas y antes.", "Con `no`, mezcladas.",
        &["carpetas_primero = no"]),
    clave("abrir_con", Textos, "", "Archivos: con qué se abre cada tipo.",
        "`extension=programa`; un programa de Linux es `linux DISTRIBUCION ORDEN`. Lo demás, con el editor.",
        &["abrir_con = txt=editor, png=linux arch feh"]),
    clave("panel_lugares", SiNo, "no", "Archivos: el panel de lugares.", "A la izquierda.", &["panel_lugares = si"]),
    clave("lugares", Textos, "", "Archivos: qué lugares salen en el panel.", "Rutas; vacío = la casa y la raíz.",
        &["lugares = /,/personas/ana/documentos"]),
    clave("panel_previa", SiNo, "no", "Archivos: la vista previa.", "Texto o imagen de lo señalado, a la derecha.",
        &["panel_previa = si"]),
    // Monitor.
    clave("graficas", Lista(&["procesador", "memoria"]), "procesador", "Monitor: qué gráficas se ven.", "En su orden.",
        &["graficas = procesador,memoria"]),
    clave("segundos", Entero(10, 3600), "60", "Monitor: cuánto tiempo abarcan las gráficas.", "En segundos.", &["segundos = 300"]),
    // Cámara y TV.
    clave("frecuencia", Texto, "", "Cámara y TV: la frecuencia al abrirse.", "En MHz.", &["frecuencia = 474.166"]),
    clave("ver_al_abrir", SiNo, "si", "Cámara y TV: ver la cámara al abrirse.", "Con `no`, se pulsa «Ver».", &["ver_al_abrir = no"]),
];

const C_SINTAXIS: &[super::Clave] = &[
    clave("palabra", Color, "", "Palabras del lenguaje.", "Las que reserva.", &["palabra = #bb9af7"]),
    clave("tipo", Color, "", "Tipos.", "Los nombres de tipos.", &["tipo = #2ac3de"]),
    clave("cadena", Color, "", "Textos entre comillas.", "Las cadenas.", &["cadena = #9ece6a"]),
    clave("numero", Color, "", "Números.", "Las cifras.", &["numero = #ff9e64"]),
    clave("comentario", Color, "", "Comentarios.", "Lo que no se ejecuta.", &["comentario = #565f89"]),
    clave("funcion", Color, "", "Funciones.", "Un nombre seguido de paréntesis.", &["funcion = #7aa2f7"]),
    clave("titulo", Color, "", "Títulos y secciones.", "En Markdown, TOML y la configuración.", &["titulo = #7aa2f7"]),
    clave("simbolo", Color, "", "Signos.", "Operadores y puntuación.", &["simbolo = #89ddff"]),
];

const C_LENGUAJE: &[super::Clave] = &[
    clave("extensiones", Textos, "", "Extensiones de sus archivos.", "Sin el punto.", &["extensiones = lua,luau"]),
    clave("nombres", Textos, "", "Nombres de archivo que son suyos.", "Enteros.", &["nombres = Makefile"]),
    clave("comentario", Texto, "", "Lo que abre un comentario hasta el fin del renglón.",
        "Para la almohadilla se escribe `almohadilla`.", &["comentario = --"]),
    clave("bloque", Texto, "", "Lo que abre y cierra un comentario de varios renglones.", "Dos signos separados por un espacio.",
        &["bloque = /* */"]),
    clave("cadenas", Texto, "", "Las comillas.", "Los signos que abren y cierran textos.", &["cadenas = \"'"]),
    clave("palabras", Textos, "", "Palabras reservadas.", "Separadas por comas.", &["palabras = if,else,while"]),
    clave("tipos", Textos, "", "Tipos.", "Separados por comas.", &["tipos = int,float"]),
];

macro_rules! control {
    ($nombre:literal, $para:literal) => {
        Seccion::nueva($nombre, $para, &[]).con_objetos().con_estados(ESTADOS).con_caja()
    };
}

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("programa", "Los programas de Nuvarok: [programa] para todos y [programa.NOMBRE] para uno.", C_PROGRAMA)
        .con_objetos()
        .con_caja(),
    control!("boton", "Los botones de los programas."),
    control!("campo", "Los campos de texto."),
    control!("lista", "El fondo de las listas."),
    control!("fila", "Cada renglón de una lista (`alto` es su altura)."),
    control!("encabezado", "Los rótulos de las columnas."),
    control!("pestana", "Las pestañas."),
    control!("casilla", "Las casillas."),
    control!("menu", "Los menús contextuales."),
    control!("dialogo", "Los diálogos."),
    control!("desplazamiento", "Las barras de desplazamiento (`ancho` es su grosor y `color` el de la marca)."),
    control!("barra_estado", "La barra de estado."),
    control!("separador", "Las rayas entre partes (`alto` es su grosor; sin él no hay)."),
    control!("medidor", "Las barras de avance y ocupación (`color` es lo lleno)."),
    control!("grafico", "Las gráficas (`color` es la curva)."),
    control!("emergente", "El texto que sale al señalar."),
    Seccion::nueva("atajos_de", "Atajos de un programa, en [atajos_de.PROGRAMA]: la combinación = la acción.", &[])
        .con_objetos()
        .abierta(Abierta { clave: combinacion, valor: Opcion(ACCIONES), fabrica: sin_fabrica }),
    Seccion::nueva("sintaxis", "Temas de resaltado del editor, en [sintaxis.NOMBRE].", C_SINTAXIS).con_objetos(),
    Seccion::nueva("lenguaje", "Lenguajes del editor, en [lenguaje.NOMBRE]: agregan o cambian los de fábrica.", C_LENGUAJE)
        .con_objetos(),
];

fn combinacion(texto: &str) -> Result<String, String> {
    super::escritorio::combinacion(texto)
}

macro_rules! ejemplo {
    ($archivo:literal, $para:literal, $nombre:literal, $resto:literal) => {
        Tema::nuevo($archivo, $para, true, &[]).con_ejemplo(concat!(
            "\n# Todo lo de [programa] vale aquí solo para este programa.\n#[programa.",
            $nombre,
            "]\n",
            $resto,
            "#[atajos_de.",
            $nombre,
            "]\n"
        ))
    };
}

pub const TEMAS: &[Tema] = &[
    Tema::nuevo("programas.txt", "Los programas de Nuvarok: aspecto, controles y opciones.", true, SECCIONES),
    ejemplo!("editor.txt", "El editor.", "editor",
        "#numeros = relativos\n#resaltado = si\n#tabulador = 4\n#sangria = espacios\n#guardar_solo = 5\n"),
    ejemplo!("archivos.txt", "Los archivos.", "archivos",
        "#vista = rejilla\n#panel_lugares = si\n#panel_previa = si\n#columnas = nombre,tamano,fecha\n#abrir_con = txt=editor\n"),
    ejemplo!("monitor.txt", "El monitor.", "monitor", "#graficas = procesador,memoria\n#segundos = 300\n#orden = -cpu\n"),
    ejemplo!("wifi.txt", "La ventana del Wi-Fi.", "wifi", "#cada = 2000\n"),
    ejemplo!("pantallas.txt", "La ventana de las pantallas.", "pantallas", "#confirmar = si\n"),
    ejemplo!("modem.txt", "La ventana del módem.", "modem", "#cada = 3000\n"),
    ejemplo!("impresoras.txt", "La ventana de impresoras y escáneres.", "impresoras", "#cada = 2000\n"),
    ejemplo!("bluetooth.txt", "La ventana del Bluetooth.", "bluetooth", "#botones =\n"),
    ejemplo!("huellas.txt", "La ventana de las huellas.", "huellas", "#botones =\n"),
    ejemplo!("camara.txt", "La ventana de la cámara y la televisión.", "camara", "#ver_al_abrir = no\n"),
    ejemplo!("raid.txt", "La ventana de los RAID.", "raid", "#cada = 5000\n"),
    ejemplo!("distribuciones.txt", "La ventana de las distribuciones.", "distribuciones", "#botones =\n"),
];
