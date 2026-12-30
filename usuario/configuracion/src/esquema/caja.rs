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
    clave("margen", Medidas, "", "Espacio por fuera de la caja.", "Entre su borde y lo que la rodea.", &["margen = 4 8"]),
    clave("relleno", Medidas, "", "Espacio por dentro de la caja.", "Entre su borde y su contenido.", &["relleno = 4 12"]),
    clave("sombra", Sombra, "", "Sombra por fuera.", "Se pueden poner varias.", &["sombra = 0 4 12 0 #00000080"]),
    clave("sombra_interior", Sombra, "", "Sombra por dentro.", "Se pueden poner varias.", &["sombra_interior = 0 1 4 0 #00000060"]),
    clave("letra", Letra, "", "Letra.", "Familias en orden de preferencia; `puntos` es la de fábrica.", &["letra = JetBrains Mono, puntos"]),
    clave("letra_tamano", Decimal(1, 512), "", "Tamaño de la letra.", "En puntos.", &["letra_tamano = 14"]),
    clave("letra_peso", Entero(1, 1000), "", "Grosor de la letra.", "400 es normal y 700 negrita.", &["letra_peso = 700"]),
    clave("letra_cursiva", SiNo, "", "Letra cursiva.", "Inclina la letra.", &["letra_cursiva = si"]),
    clave("letra_espaciado", Decimal(-100, 100), "", "Espacio extra entre letras.", "En puntos; negativo las junta.", &["letra_espaciado = 0.5"]),
    clave("letra_adorno", Opcion(ADORNOS), "", "Línea sobre el texto.", "Subrayado o tachado.", &["letra_adorno = subrayado"]),
    clave("texto_sombra", Sombra, "", "Sombra del texto.", "La misma forma que `sombra`.", &["texto_sombra = 1 1 0 0 #000000"]),
    clave("alinear", Opcion(ALINEADOS), "", "Dónde se pone el contenido.", "A lo ancho de la caja.", &["alinear = centro"]),
    clave("ancho", Entero(0, 16384), "", "Ancho fijo.", "En puntos; sin poner, el que pida el contenido.", &["ancho = 320"]),
    clave("alto", Entero(0, 16384), "", "Alto fijo.", "En puntos; sin poner, el que pida el contenido.", &["alto = 32"]),
    clave("ancho_minimo", Entero(0, 16384), "", "Ancho mínimo.", "En puntos.", &["ancho_minimo = 100"]),
    clave("ancho_maximo", Entero(0, 16384), "", "Ancho máximo.", "En puntos.", &["ancho_maximo = 600"]),
    clave("desenfoque", Entero(0, 100), "", "Desenfoque de lo que se ve detrás.", "Radio en puntos; 0 = nítido.", &["desenfoque = 8"]),
    clave("transicion", Entero(0, 10000), "", "Duración del paso de un estado a otro.", "En milisegundos; 0 = de golpe.", &["transicion = 150"]),
    clave("transicion_curva", Curva, "", "Ritmo de la transición.", "La curva con que avanza.", &["transicion_curva = suave"]),
    clave("animacion", Animacion, "", "Animación de la caja.", "Los fotogramas se definen en `[fotogramas.NOMBRE]`.", &["animacion = latido 1000 suave infinito"]),
    clave("puntero", Texto, "", "Forma del puntero encima.", "El nombre de una forma de puntero.", &["puntero = mano"]),
];
