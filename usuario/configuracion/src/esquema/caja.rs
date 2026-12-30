//! Las claves de aspecto de una caja: un tipo las agrega todas con
//! `Seccion::con_caja`. Sin escribir (ni heredar) quedan sin poner.

use super::{Clave, Tipo::*, clave};

const BORDES: &[&str] = &["solido", "rayas", "puntos", "doble"];
const ADORNOS: &[&str] = &["nada", "subrayado", "tachado"];
const ALINEADOS: &[&str] = &["izquierda", "centro", "derecha"];

pub const CAJA: &[Clave] = &[
    clave("fondo", Pintura, "", "Fondo de la caja.", "Lo que se pinta detrás del contenido.", &["fondo = lineal(90, #1a1b26, #283457)"]),
    clave("color", Pintura, "", "Color del texto y de los iconos.", "Con qué se pinta lo de dentro.", &["color = #c0caf5"]),
    clave("opacidad", Entero(0, 100), "", "Opacidad de toda la caja.", "100 no deja ver nada detrás; 0 la hace invisible.", &["opacidad = 90"]),
    clave("borde", Medidas, "", "Grosor del borde.", "En puntos, por lado.", &["borde = 2"]),
    clave("borde_color", Pintura, "", "Color del borde.", "Admite degradados.", &["borde_color = lineal(45, #7aa2f7, #bb9af7)"]),
    clave("borde_estilo", Opcion(BORDES), "", "Trazo del borde.", "Cómo se dibuja la línea.", &["borde_estilo = rayas"]),
    clave("radio", Medidas, "", "Redondeo de las esquinas.", "De 1 a 4 valores, en puntos; 0 = rectas.", &["radio = 12"]),
    clave("radio_potencia", Decimal(1, 10), "", "Forma de las esquinas.", "2 = redondas; 4 = más cuadradas; 1 = en chaflán.", &["radio_potencia = 4"]),
    clave("margen", Medidas, "", "Espacio por fuera de la caja.", "Entre su borde y lo que la rodea.", &["margen = 4 8"]),
    clave("relleno", Medidas, "", "Espacio por dentro de la caja.", "Entre su borde y su contenido.", &["relleno = 4 12"]),
    clave("sombra", Sombra, "", "Sombra por fuera.", "Se pueden poner varias.", &["sombra = 0 4 12 0 #00000080"]),
    clave("sombra_interior", Sombra, "", "Sombra por dentro.", "Se pueden poner varias.", &["sombra_interior = 0 1 4 0 #00000060"]),
    clave("letra", Letra, "", "Letra.", "Familias en orden de preferencia; `puntos` es la de fábrica.", &["letra = JetBrains Mono, puntos"]),
    clave("letra_tamano", Decimal(1, 512), "", "Tamaño de la letra.", "En puntos.", &["letra_tamano = 14"]),
    clave("letra_peso", Entero(1, 1000), "", "Grosor de la letra.", "400 es normal y 700 negrita.", &["letra_peso = 700"]),
    clave("letra_cursiva", SiNo, "", "Letra cursiva.", "Inclina la letra.", &["letra_cursiva = si"]),
    clave("letra_espaciado", Decimal(-100, 100), "", "Espacio extra entre letras.", "En puntos; negativo las junta.", &["letra_espaciado = 0.5"]),
    clave("letra_ligaduras", SiNo, "", "Unir las letras que la letra une.", "Como `fi` o `=>` en algunas.", &["letra_ligaduras = no"]),
    clave("letra_adorno", Opcion(ADORNOS), "", "Línea sobre el texto.", "Subrayado o tachado.", &["letra_adorno = subrayado"]),
    clave("color_subrayado", Color, "", "Color de la línea del adorno.", "Sin poner, el del texto.", &["color_subrayado = #f7768e"]),
    clave("grosor_adorno", Entero(1, 32), "", "Grosor de la línea del adorno.", "En puntos.", &["grosor_adorno = 2"]),
    clave("texto_sombra", Sombra, "", "Sombra del texto.", "La misma forma que `sombra`.", &["texto_sombra = 1 1 0 0 #000000"]),
    clave("alinear", Opcion(ALINEADOS), "", "Dónde se pone el contenido.", "A lo ancho de la caja.", &["alinear = centro"]),
    clave("ajustar", SiNo, "", "Partir en renglones lo que no quepa.", "Con `no`, se corta con puntos suspensivos.", &["ajustar = si"]),
    clave("renglones", Entero(0, 1000), "", "Renglones como mucho.", "0 = sin límite.", &["renglones = 3"]),
    clave("separacion_renglones", Entero(0, 256), "", "Espacio extra entre renglones.", "En puntos.", &["separacion_renglones = 4"]),
    clave("marcas", SiNo, "", "Entender marcas en el texto.", "`<b>negrita</b>` y las demás.", &["marcas = si"]),
    clave("ancho", Entero(0, 16384), "", "Ancho fijo.", "En puntos; sin poner, el que pida el contenido.", &["ancho = 320"]),
    clave("alto", Entero(0, 16384), "", "Alto fijo.", "En puntos; sin poner, el que pida el contenido.", &["alto = 32"]),
    clave("ancho_minimo", Entero(0, 16384), "", "Ancho mínimo.", "En puntos.", &["ancho_minimo = 100"]),
    clave("ancho_maximo", Entero(0, 16384), "", "Ancho máximo.", "En puntos.", &["ancho_maximo = 600"]),
    clave("alto_minimo", Entero(0, 16384), "", "Alto mínimo.", "En puntos.", &["alto_minimo = 24"]),
    clave("alto_maximo", Entero(0, 16384), "", "Alto máximo.", "En puntos.", &["alto_maximo = 400"]),
    clave("desplazar", Texto, "", "Correrla sin mover a las demás.", "A la derecha y abajo, en puntos.", &["desplazar = 0 -2"]),
    clave("escala", Entero(0, 1000), "", "Tamaño con que se ve.", "En tanto por ciento, desde su centro; no cambia el sitio que ocupa.", &["escala = 110"]),
    clave("giro", Decimal(-36000, 36000), "", "Girarla sobre su centro.", "En grados, como las agujas del reloj.", &["giro = 5"]),
    clave("filtro", Texto, "", "Filtros de color, seguidos y separados por `;`.",
        "`brillo 120`, `contraste 90`, `saturacion 150`, `gris 100`, `inversion 100`, `sepia 60`, `tono 90`, `tinte #ff8800 30`, `matriz` con doce números, o `nada`.", &["filtro = gris 100"]),
    clave("desenfoque", Texto, "", "Desenfoque de lo que se ve detrás.", "`TAMANO` en puntos y, si se quiere, `PASADAS` de 1 a 8; 0 = nítido.", &["desenfoque = 8", "desenfoque = 6 4"]),
    clave("desenfoque_ruido", Entero(0, 100), "", "Grano del desenfoque.", "En niveles de color; esconde las franjas.", &["desenfoque_ruido = 12"]),
    clave("desenfoque_contraste", Entero(0, 1000), "", "Contraste del desenfoque.", "En tanto por ciento; 100 = igual.", &["desenfoque_contraste = 90"]),
    clave("desenfoque_brillo", Entero(0, 1000), "", "Brillo del desenfoque.", "En tanto por ciento; 100 = igual.", &["desenfoque_brillo = 80"]),
    clave("desenfoque_viveza", Entero(0, 100), "", "Viveza del desenfoque.", "Cuánto se avivan los colores apagados, en tanto por ciento.", &["desenfoque_viveza = 20"]),
    clave("desenfoque_oscurecido", Entero(0, 100), "", "Cuánto se avivan también las partes oscuras.", "En tanto por ciento.", &["desenfoque_oscurecido = 10"]),
    clave("transicion", Entero(0, 10000), "", "Duración del paso de un estado a otro.", "En milisegundos; 0 = de golpe.", &["transicion = 150"]),
    clave("transicion_curva", Curva, "", "Ritmo de la transición.", "La curva con que avanza.", &["transicion_curva = suave"]),
    clave("animacion", Animacion, "", "Animación de la caja.", "Los fotogramas se definen en `[fotogramas.NOMBRE]`.", &["animacion = latido 1000 suave infinito"]),
    clave("puntero", Texto, "", "Forma del puntero encima.", "El nombre de una forma de puntero.", &["puntero = mano"]),
];
