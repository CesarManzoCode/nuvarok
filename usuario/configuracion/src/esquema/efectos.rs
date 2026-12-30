//! Los efectos: bordes, sombras, resplandor, desenfoque, opacidad, movimiento,
//! capas, y lo que se le hace a la pantalla entera y al puntero.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const TRAZOS: &[&str] = &["solido", "rayas", "puntos", "doble"];
const VARIANTES: &[&str] = &["ninguna", "acrilico", "aurora", "gotas", "frasco", "vidrio", "bruma", "calor", "onda", "agua"];

const C_BORDE: &[Clave] = &[
    clave("grosor", Entero(0, 64), "2", "Grosor del borde de las ventanas.", "En puntos; 0 = sin borde.", &["grosor = 1"]),
    clave("activo", Pintura, "#7aa2f7", "Borde de la ventana con el teclado.",
        "Un color o un degradado; con `[animacion.borde_giro]` el degradado gira. Un color solo hace pareja con `activo_2`.",
        &["activo = lineal(45, #33ccff, #00ff99)", "activo = conico(0, #ff0080, #7928ca, #ff0080)"]),
    clave("activo_2", Pintura, "#bb9af7", "Segundo color del borde activo.",
        "Si `activo` es un solo color, el borde pasa de ese a este en diagonal. `nada` = un solo color.", &["activo_2 = nada"]),
    clave("inactivo", Pintura, "#3b4261", "Borde de las demás ventanas.", "Un color o un degradado.", &["inactivo = #44444480"]),
    clave("sin_grupo_activo", Pintura, "", "Borde activo de una ventana que no puede ir en un grupo.", "Sin poner, el de las demás.", &["sin_grupo_activo = #ff00ff"]),
    clave("sin_grupo", Pintura, "", "Borde inactivo de una ventana que no puede ir en un grupo.", "Sin poner, el de las demás.", &["sin_grupo = #ffaaff"]),
    clave("estilo", Opcion(TRAZOS), "solido", "Trazo del borde.", "`doble` necesita 3 puntos de grosor o más.", &["estilo = rayas"]),
    clave("radio", Entero(0, 100), "12", "Redondeo de las esquinas.", "Radio en puntos; 0 = esquinas rectas.", &["radio = 0"]),
    clave("potencia", Decimal(1, 10), "2", "Forma de la esquina.",
        "2 es un círculo; más, una esquina más cuadrada y suave; 1, un corte recto.", &["potencia = 4"]),
    clave("parte_de_la_ventana", SiNo, "si", "El radio cuenta desde la orilla de fuera del borde.",
        "Con `no`, cuenta desde el contenido y el borde lo rodea por fuera de esa curva.", &["parte_de_la_ventana = no"]),
];

const C_SOMBRA: &[Clave] = &[
    clave("poner", SiNo, "si", "Sombra bajo las ventanas.", "Las separa del fondo.", &["poner = no"]),
    clave("color", Pintura, "#00000078", "Color de la sombra.", "Su transparencia es la fuerza. Admite degradados.", &["color = #1a1a1aee"]),
    clave("color_inactiva", Pintura, "", "Color de la sombra de las ventanas sin el teclado.", "Sin poner, el mismo.", &["color_inactiva = #00000030"]),
    clave("alcance", Entero(0, 128), "24", "Hasta dónde llega, en puntos.", "0 no la deja ver.", &["alcance = 8"]),
    clave("potencia", Decimal(0, 10), "2", "Cómo se apaga.", "Más = se apaga antes.", &["potencia = 3"]),
    clave("x", Entero(-256, 256), "0", "Cuánto se corre a la derecha.", "En puntos.", &["x = 8"]),
    clave("y", Entero(-256, 256), "6", "Cuánto se corre hacia abajo.", "En puntos.", &["y = 0"]),
    clave("escala", Entero(0, 200), "100", "Tamaño de la sombra respecto del de la ventana.", "En tanto por ciento.", &["escala = 95"]),
    clave("nitida", SiNo, "no", "Sombra de orilla recta.", "Sin apagarse poco a poco.", &["nitida = si"]),
];

const C_RESPLANDOR: &[Clave] = &[
    clave("poner", SiNo, "no", "Resplandor por dentro de las ventanas.", "Una luz que entra desde el borde.", &["poner = si"]),
    clave("color", Pintura, "#1a1a1aee", "Color del resplandor.", "Admite degradados.", &["color = #7aa2f7aa"]),
    clave("color_inactiva", Pintura, "", "El de las ventanas sin el teclado.", "Sin poner, el mismo.", &["color_inactiva = nada"]),
    clave("alcance", Entero(1, 128), "10", "Hasta dónde entra, en puntos.", "Desde el borde.", &["alcance = 24"]),
    clave("potencia", Decimal(0, 10), "3", "Cómo se apaga.", "Más = se apaga antes.", &["potencia = 1.5"]),
];

const C_DESENFOQUE: &[Clave] = &[
    clave("poner", SiNo, "si", "Desenfocar lo que se ve a través.", "Difumina lo que queda detrás de lo transparente; cuesta algo de procesador.", &["poner = no"]),
    clave("tamano", Entero(0, 256), "12", "Cuánto difumina.", "Radio en puntos.", &["tamano = 6"]),
    clave("pasadas", Entero(1, 8), "3", "Veces que se difumina.", "Más = más suave y más trabajo.", &["pasadas = 1"]),
    clave("ruido", Entero(0, 100), "0", "Grano sobre lo difuminado.", "En niveles de color.", &["ruido = 3"]),
    clave("contraste", Entero(0, 200), "100", "Contraste de lo difuminado.", "En tanto por ciento; 100 no cambia nada.", &["contraste = 89"]),
    clave("brillo", Entero(0, 200), "100", "Brillo de lo difuminado.", "En tanto por ciento; 100 no cambia nada.", &["brillo = 80"]),
    clave("viveza", Entero(0, 100), "0", "Aviva los colores apagados.", "En tanto por ciento.", &["viveza = 17"]),
    clave("oscurecido", Entero(0, 100), "0", "Oscurece lo que la viveza avivó.", "En tanto por ciento; sin efecto con `viveza = 0`.", &["oscurecido = 50"]),
    clave("del_fondo", SiNo, "no", "Se ve solo el fondo de pantalla, no las ventanas de en medio.", "Cuesta menos.", &["del_fondo = si"]),
    clave("segun_opacidad", SiNo, "no", "Cuanto más transparente la ventana, menos difumina.", "Con `no`, difumina siempre igual.", &["segun_opacidad = si"]),
    clave("hijas", SiNo, "no", "Difuminar detrás de los menús de los programas.", "Los que tienen partes transparentes.", &["hijas = si"]),
    clave("hijas_minimo", Entero(0, 100), "20", "Opacidad desde la que se difumina detrás de un menú.", "Lo más transparente (su sombra) queda sin difuminar.", &["hijas_minimo = 50"]),
    clave("metodo_de_entrada", SiNo, "no", "Difuminar detrás de la lista de candidatas al escribir en chino, japonés o coreano.", "Se nota si esa lista es transparente.", &["metodo_de_entrada = si"]),
    clave("variante", Opcion(VARIANTES), "ninguna", "Cómo se ve lo difuminado.",
        "`acrilico`, `vidrio` y `bruma` son quietas; `aurora`, `gotas`, `frasco` y `calor` se mueven solas y repintan sin parar; `onda` responde a los clics y `agua` al paso del puntero. Lo propio de cada una va en `[vidrio]`.",
        &["variante = acrilico"]),
];

const C_VIDRIO: &[Clave] = &[
    clave("acrilico_refraccion", Entero(0, 48), "24", "Cuánto desvía la luz el borde del acrílico.", "En puntos.", &["acrilico_refraccion = 12"]),
    clave("acrilico_borde", Entero(4, 256), "48", "Ancho del borde curvo del acrílico.", "En puntos.", &["acrilico_borde = 24"]),
    clave("acrilico_claridad", Entero(0, 100), "82", "Cuánto del fondo sin difuminar atraviesa el acrílico.", "En tanto por ciento.", &["acrilico_claridad = 40"]),
    clave("acrilico_aberracion", Entero(0, 25), "3", "Cuánto separa los colores el borde del acrílico.", "En tanto por ciento.", &["acrilico_aberracion = 0"]),
    clave("acrilico_tinte", Color, "#eef5ff14", "Color del acrílico.", "Su transparencia es la fuerza.", &["acrilico_tinte = #7aa2f720"]),
    clave("aurora_color_1", Color, "#f0a0ff29", "Primer color de la aurora.", "Su transparencia es la fuerza.", &["aurora_color_1 = #00ff9940"]),
    clave("aurora_color_2", Color, "#4dffff7a", "Segundo color de la aurora.", "Su transparencia es la fuerza.", &["aurora_color_2 = #7aa2f780"]),
    clave("aurora_intensidad", Entero(0, 100), "35", "Fuerza de la aurora.", "En tanto por ciento.", &["aurora_intensidad = 70"]),
    clave("aurora_velocidad", Decimal(0, 10), "1", "Velocidad de la aurora.", "0 = quieta.", &["aurora_velocidad = 0.5"]),
    clave("gotas_velocidad", Decimal(0, 10), "3", "Velocidad de las gotas.", "0 = quietas.", &["gotas_velocidad = 1"]),
    clave("frasco_color", Color, "#3399ffcc", "Color del líquido.", "Su transparencia deja ver lo de detrás.", &["frasco_color = #ff880080"]),
    clave("frasco_distorsion", Entero(0, 48), "8", "Cuánto mueve el líquido lo que hay detrás.", "En puntos.", &["frasco_distorsion = 3"]),
    clave("frasco_lleno", Entero(0, 100), "50", "Hasta dónde llena la ventana.", "En tanto por ciento.", &["frasco_lleno = 90"]),
    clave("frasco_turbulencia", Entero(0, 500), "120", "Altura de sus olas.", "En tanto por ciento.", &["frasco_turbulencia = 40"]),
    clave("frasco_velocidad", Decimal(0, 10), "3.7", "Velocidad de sus olas.", "0 = quieto.", &["frasco_velocidad = 1"]),
    clave("vidrio_refraccion", Entero(0, 64), "20", "Cuánto desvía la luz el vidrio.", "En puntos.", &["vidrio_refraccion = 8"]),
    clave("vidrio_relieve", Entero(0, 500), "100", "Relieve del vidrio.", "En tanto por ciento.", &["vidrio_relieve = 50"]),
    clave("vidrio_tamano", Entero(4, 512), "40", "Tamaño del dibujo del vidrio.", "En puntos.", &["vidrio_tamano = 16"]),
    clave("bruma_intensidad", Entero(0, 100), "35", "Fuerza de la bruma.", "En tanto por ciento.", &["bruma_intensidad = 60"]),
    clave("bruma_irisado", Entero(0, 100), "70", "Cuánto cambia de color la bruma.", "En tanto por ciento.", &["bruma_irisado = 0"]),
    clave("calor_velocidad", Decimal(0, 10), "1", "Velocidad del aire caliente.", "0 = quieto.", &["calor_velocidad = 2"]),
    clave("onda_ms", Entero(50, 5000), "450", "Duración del aro de un clic.", "En milisegundos.", &["onda_ms = 800"]),
    clave("onda_radio", Entero(8, 2000), "400", "Hasta dónde llega el aro.", "En puntos.", &["onda_radio = 200"]),
    clave("onda_fuerza", Entero(0, 64), "30", "Cuánto mueve lo que toca.", "En puntos.", &["onda_fuerza = 10"]),
    clave("onda_ancho", Entero(2, 256), "32", "Ancho del aro.", "En puntos.", &["onda_ancho = 64"]),
    clave("agua_ms", Entero(100, 12000), "4000", "Lo que tardan en irse los aros del puntero.", "En milisegundos.", &["agua_ms = 1500"]),
    clave("agua_radio", Entero(2, 256), "20", "Ancho de esos aros.", "En puntos.", &["agua_radio = 40"]),
    clave("agua_fuerza", Entero(0, 64), "32", "Cuánto mueven lo que tocan.", "En puntos.", &["agua_fuerza = 12"]),
    clave("agua_velocidad", Entero(0, 2000), "120", "A qué velocidad se abren.", "En puntos por segundo.", &["agua_velocidad = 300"]),
    clave("agua_amortiguacion", Entero(0, 100), "95", "Cuánto antes se apagan.", "En tanto por ciento.", &["agua_amortiguacion = 50"]),
];

const C_OPACIDAD: &[Clave] = &[
    clave("activa", Entero(10, 100), "100", "Opacidad de la ventana con el teclado.", "100 = no se ve nada detrás.", &["activa = 95"]),
    clave("inactiva", Entero(10, 100), "92", "Opacidad de las demás ventanas.", "Menos de 100 deja ver el fondo a través.", &["inactiva = 100"]),
    clave("completa", Entero(10, 100), "100", "Opacidad de una ventana a pantalla completa.", "100 = no se ve nada detrás.", &["completa = 90"]),
    clave("bloqueo_deja_ver", SiNo, "no", "Con la sesión bloqueada se sigue viendo el escritorio detrás.",
        "Solo donde la pantalla de bloqueo es transparente. Quien pase puede leer lo que haya abierto; `desenfoque` en `[capa.bloqueo]` lo difumina.", &["bloqueo_deja_ver = si"]),
];

const C_OSCURECER: &[Clave] = &[
    clave("inactivas", SiNo, "no", "Oscurecer las ventanas sin el teclado.", "Cuánto lo dice `cuanto`.", &["inactivas = si"]),
    clave("cuanto", Entero(0, 100), "50", "Cuánto se oscurecen.", "En tanto por ciento.", &["cuanto = 20"]),
    clave("tras_dialogos", SiNo, "no", "Oscurecer lo que queda bajo un diálogo con el teclado.", "Cuánto lo dice `cuanto`.", &["tras_dialogos = si"]),
    clave("tras_especial", Entero(0, 100), "0", "Oscurecer lo que queda bajo un espacio especial abierto.", "En tanto por ciento; 0 = no.", &["tras_especial = 20"]),
    clave("detras", Entero(0, 100), "40", "Cuánto se oscurece alrededor de una ventana cuya regla lo pide.", "La regla es `oscurecer_alrededor = si`.", &["detras = 60"]),
    clave("color", Color, "#000000", "Con qué color se oscurece.", "Su transparencia no cuenta: cuánto lo dicen las otras claves.", &["color = #101020"]),
];

const C_ESTELA: &[Clave] = &[
    clave("poner", SiNo, "no", "Estela de una ventana que se mueve.", "La difumina en el sentido en que va.", &["poner = si"]),
    clave("muestras", Entero(2, 32), "7", "Copias que hacen la estela.", "Más = más suave y más trabajo.", &["muestras = 12"]),
];

const C_ELASTICO: &[Clave] = &[
    clave("poner", SiNo, "no", "Las ventanas se deforman como gelatina al moverse.", "Se estiran hacia atrás y vuelven solas a su forma.", &["poner = si"]),
    clave("malla", Entero(2, 24), "12", "Partes por lado en que se deforma.", "Más = más suave.", &["malla = 8"]),
    clave("rigidez", Entero(1, 2000), "200", "Fuerza con que vuelve a su forma.", "Más = vuelve antes.", &["rigidez = 400"]),
    clave("freno", Entero(0, 200), "12", "Cuánto se frena.", "Menos = rebota más.", &["freno = 6"]),
    clave("masa", Decimal(0, 100), "1", "Lo que pesa.", "Más = más lenta.", &["masa = 2"]),
    clave("intensidad", Entero(0, 100), "20", "Cuánto la deforma cada movimiento.", "En tanto por ciento.", &["intensidad = 60"]),
    clave("umbral_lugar", Decimal(0, 10), "0.25", "Corrida menos que esto, se da por quieta.", "En puntos.", &["umbral_lugar = 1"]),
    clave("umbral_velocidad", Decimal(0, 100), "2", "Y si va más lenta que esto.", "En puntos por segundo.", &["umbral_velocidad = 5"]),
];

const C_CAPA: &[Clave] = &[
    clave("para", Textos, "", "A qué capas se aplica.",
        "Nombres separados por comas; `*` al final vale por lo que siga (`barra.*`). Sin poner, la que se llama como la regla.", &["para = barra.*, avisos"]),
    clave("opacidad", Entero(0, 100), "", "Opacidad de la capa.", "Multiplica a la que ya tenga.", &["opacidad = 90"]),
    clave("desenfoque", SiNo, "", "Difuminar lo de detrás.", "Donde la capa es transparente.", &["desenfoque = si"]),
    clave("desenfoque_minimo", Entero(0, 100), "", "Opacidad desde la que se difumina.", "Deja fuera las sombras de la capa. Sin poner, 20.", &["desenfoque_minimo = 0"]),
    clave("desenfoque_del_fondo", SiNo, "", "Se ve solo el fondo de pantalla, no las ventanas.", "Cuesta menos.", &["desenfoque_del_fondo = si"]),
    clave("animar", SiNo, "", "Animar al aparecer y al irse.", "Con `no`, de golpe.", &["animar = no"]),
    clave("oscurecer_detras", Entero(0, 100), "", "Oscurecer lo de detrás mientras está.", "En tanto por ciento.", &["oscurecer_detras = 40"]),
    clave("orden", Entero(-1000, 1000), "", "Cuál va encima entre las de su nivel.", "La de más orden queda más arriba.", &["orden = 10"]),
];

const C_ZOOM: &[Clave] = &[
    clave("factor", Decimal(1, 10), "1", "Cuánto se acerca la pantalla.", "1 = nada. Con las acciones `zoom mas` y `zoom menos` se cambia al momento.", &["factor = 2"]),
    clave("paso", Decimal(0, 10), "0.5", "Lo que suman `zoom mas` y `zoom menos`.", "1 es una vez el tamaño de la pantalla.", &["paso = 0.25"]),
    clave("seguimiento", Opcion(&["proporcional", "centrado", "orilla"]), "proporcional", "Cómo sigue la vista al puntero.",
        "`proporcional`: se corre con él, y en la orilla de la pantalla se ve la orilla. `centrado`: el puntero queda en medio. `orilla`: solo se corre cuando el puntero va a salirse.", &["seguimiento = centrado"]),
    clave("suave", SiNo, "si", "Suavizar lo acercado.", "Con `no` se ven los puntos.", &["suave = no"]),
];

const C_FILTRO: &[Clave] = &[
    clave("poner", SiNo, "si", "Aplicar los filtros de la pantalla.", "Sin ninguno escrito no hace nada.", &["poner = no"]),
    clave("colores", Texto, "", "Filtros de color de toda la pantalla.",
        "Seguidos, separados por `;`: `brillo 120`, `contraste 90`, `saturacion 150`, `gris 100`, `inversion 100`, `sepia 60`, `tono 90`, `tinte #ff8800 30` y `matriz` con doce números (tres filas de rojo, verde, azul y lo que se suma).",
        &["colores = gris 100", "colores = saturacion 130; contraste 105"]),
    clave("temperatura", Entero(0, 20000), "0", "Temperatura del blanco, en kelvin.", "6500 es neutro y menos es más cálido; 0 = no tocar.", &["temperatura = 4500"]),
    clave("gama", Entero(0, 200), "100", "Luz de la pantalla, en tanto por ciento.", "Se suma a la de `[pantalla]`; no pasa de `gama_maxima`.", &["gama = 80"]),
    clave("gama_maxima", Entero(0, 200), "100", "Tope de la luz.", "En tanto por ciento.", &["gama_maxima = 150"]),
];

const C_LUZ: &[Clave] = &[
    clave("hora", Texto, "", "Desde qué hora rige, como `21:30`.", "Rige hasta la hora de otro perfil.", &["hora = 19:30"]),
    clave("temperatura", Entero(1000, 20000), "6000", "Temperatura del blanco, en kelvin.", "Menos es más cálido.", &["temperatura = 3500"]),
    clave("gama", Entero(0, 200), "100", "Luz de la pantalla, en tanto por ciento.", "100 no cambia nada.", &["gama = 80"]),
    clave("identidad", SiNo, "no", "No tocar la temperatura.", "Solo cambia la luz.", &["identidad = si"]),
    clave("transicion", Entero(0, 7_200_000), "0", "Lo que tarda en llegar, en milisegundos.", "0 = de golpe.", &["transicion = 1800000"]),
    clave("al_activarse", Accion, "", "Qué hacer cuando empieza.", "Una acción, como la de un atajo.", &["al_activarse = fondo siguiente"]),
];

const C_SOMBREADOR: &[Clave] = &[
    clave("poner", SiNo, "si", "Aplicar el sombreador.", "Sin programa no hace nada.", &["poner = no"]),
    clave("programa", Texto, "", "Lo que se le hace a cada punto de la pantalla.",
        "Expresiones `nombre = valor` separadas por `;`. Lo que quede en `rojo`, `verde` y `azul` (de 0 a 1) es el punto. Se puede leer además `x`, `y` (de 0 a 1), `columna`, `renglon`, `ancho`, `alto` y `tiempo` (segundos). Hay `+ - * / %`, `< <= > >= ==` y las funciones abs, seno, coseno (el ángulo en vueltas), raiz, piso, fraccion, minimo, maximo, potencia, paso, mezcla, limitar, si, suave, rojo_en, verde_en y azul_en (el color del punto a esa distancia). Con `tiempo` repinta sin parar.",
        &["programa = linea = 0.9 + 0.1 * seno(renglon / 3); rojo = rojo * linea; verde = verde * linea; azul = azul * linea",
          "programa = rojo = 1 - rojo; verde = 1 - verde; azul = 1 - azul"]),
];

const C_CURSOR: &[Clave] = &[
    clave("tamano", Entero(1, 64), "", "Alto del puntero, en puntos.", "Sin poner, el de siempre según la escala.", &["tamano = 32"]),
    clave("color", Color, "#ffffff", "Color claro del puntero: el de dentro de la flecha.", "Con una imagen propia no cuenta.", &["color = #7aa2f7"]),
    clave("borde", Color, "#000000", "Color oscuro: la orilla de la flecha.", "Con una imagen propia no cuenta.", &["borde = #ffffff"]),
    clave("sombra", Color, "#00000000", "Color de su sombra.", "Transparente = sin sombra.", &["sombra = #00000080"]),
    clave("sombra_alcance", Entero(0, 16), "3", "Hasta dónde llega su sombra.", "En puntos.", &["sombra_alcance = 6"]),
    clave("visible", SiNo, "si", "Mostrar el puntero.", "Con `no` no se ve nunca.", &["visible = no"]),
    clave("ocultar_tras", Decimal(0, 3600), "0", "Segundos sin moverlo para que se oculte.", "0 = nunca.", &["ocultar_tras = 3"]),
    clave("ocultar_al_escribir", SiNo, "no", "Ocultarlo al pulsar una tecla, hasta que se mueva.", "Vuelve al mover el ratón.", &["ocultar_al_escribir = si"]),
    clave("de_la_grafica", Opcion(&["automatico", "no"]), "automatico", "Quién lo dibuja.",
        "`automatico`: la gráfica, si puede; no cuesta nada moverlo. `no`: el escritorio.", &["de_la_grafica = no"]),
];

const C_FORMA: &[Clave] = &[
    clave("imagen", Ruta, "", "Imagen del puntero con esa forma.", "PNG, SVG o cualquiera de las que se abren; hasta 64 puntos de lado.", &["imagen = ~/.local/share/punteros/flecha.svg"]),
    clave("punta", Texto, "0 0", "El punto que señala, desde la esquina de la imagen.", "En puntos de la imagen original.", &["punta = 4 2"]),
];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("borde", "El borde y las esquinas de las ventanas.", C_BORDE),
    Seccion::nueva("sombra", "La sombra de las ventanas.", C_SOMBRA),
    Seccion::nueva("resplandor", "La luz que entra desde el borde de las ventanas.", C_RESPLANDOR),
    Seccion::nueva("desenfoque", "Lo que se ve a través de las ventanas, difuminado.", C_DESENFOQUE),
    Seccion::nueva("vidrio", "Lo propio de cada `variante` de `[desenfoque]`; solo cuenta lo de la elegida.", C_VIDRIO),
    Seccion::nueva("opacidad", "Cuánto dejan ver las ventanas.", C_OPACIDAD),
    Seccion::nueva("oscurecer", "Oscurecer lo que no tiene la atención.", C_OSCURECER),
    Seccion::nueva("estela", "La estela al mover ventanas.", C_ESTELA),
    Seccion::nueva("elastico", "Las ventanas de gelatina.", C_ELASTICO),
    Seccion::nueva("capa", "Reglas de lo que no son ventanas (barras, menús, avisos, widgets, bloqueo), cada una en su `[capa.NOMBRE]`.", C_CAPA).con_objetos(),
    Seccion::nueva("zoom", "Acercar la pantalla.", C_ZOOM),
    Seccion::nueva("filtro", "Los colores de toda la pantalla.", C_FILTRO),
    Seccion::nueva("luz_nocturna", "Perfiles de luz por hora, cada uno en su `[luz_nocturna.NOMBRE]`. Mientras haya alguno, manda sobre la temperatura y la gama de `[filtro]`.", C_LUZ).con_objetos(),
    Seccion::nueva("sombreador", "Un programa que cambia cada punto de la pantalla.", C_SOMBREADOR),
    Seccion::nueva("cursor", "El puntero.", C_CURSOR),
    Seccion::nueva("forma", "Una imagen para cada forma del puntero, en `[forma.NOMBRE]`: flecha, mover, horizontal, vertical, diagonal_principal, diagonal_contraria, texto, mano, espera, prohibido y cruz.", C_FORMA).con_objetos(),
];

const ALIAS: &[(&str, &str)] = &[
    ("escritorio.borde", "borde.grosor"),
    ("escritorio.borde_activo", "borde.activo"),
    ("escritorio.borde_activo_2", "borde.activo_2"),
    ("escritorio.borde_inactivo", "borde.inactivo"),
    ("escritorio.radio", "borde.radio"),
    ("escritorio.opacidad_activa", "opacidad.activa"),
    ("escritorio.opacidad_inactiva", "opacidad.inactiva"),
    ("escritorio.sombra", "sombra.poner"),
    ("escritorio.desenfoque", "desenfoque.poner"),
];

const ACCIONES: &[(&str, &str)] = &[
    ("zoom mas", "acerca la pantalla"),
    ("zoom menos", "aleja la pantalla"),
    ("zoom quitar", "vuelve al tamaño de siempre"),
    ("zoom factor NUMERO", "acerca la pantalla ese tanto por ciento (200 = el doble)"),
    ("filtro alternar", "quita los filtros de la pantalla, o los vuelve a poner"),
    ("filtro temperatura NUMERO", "pone esa temperatura del blanco, en kelvin"),
    ("filtro temperatura_mas NUMERO", "la sube esos kelvin"),
    ("filtro temperatura_menos NUMERO", "la baja esos kelvin"),
    ("filtro gama NUMERO", "pone esa luz, en tanto por ciento"),
    ("filtro gama_mas NUMERO", "la sube"),
    ("filtro gama_menos NUMERO", "la baja"),
    ("filtro identidad", "quita la temperatura"),
    ("filtro volver", "vuelve a lo que diga la configuración o el perfil de la hora"),
    ("filtro volver_temperatura", "vuelve solo la temperatura"),
    ("filtro volver_gama", "vuelve solo la luz"),
    ("filtro perfil", "dice qué perfil de luz rige"),
    ("cursor ocultar", "oculta el puntero hasta que se mueva"),
    ("cursor mostrar", "vuelve a mostrar el puntero"),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("efectos.txt", "Los efectos: bordes, sombras, desenfoque, opacidad, zoom, filtros y puntero.", true, SECCIONES)
    .con_alias(ALIAS)
    .con_acciones(ACCIONES)];
