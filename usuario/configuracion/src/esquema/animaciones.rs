//! Las animaciones. Sus curvas y fotogramas propios están en `aspecto`.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const ESTILOS: &str = "`crecer [N%]`, `deslizar [LADO]`, `deslizar_vertical`, `persiana`, `fundir`, `deslizar_y_fundir [N%]`, `deslizar_y_fundir_vertical [N%]` y, para los giros, `una_vez` o `sin_fin`.";

const C_ANIMACIONES: &[Clave] = &[
    clave("activas", SiNo, "si", "Animar ventanas, espacios y lo demás.", "Con `no`, todo aparece y cambia de golpe.", &["activas = no"]),
    clave("ms", Entero(0, 2000), "180", "Duración de cada animación, en milisegundos.", "La de cada rama la cambia su `[animacion.NOMBRE]`.", &["ms = 100"]),
    clave("curva", Curva, "", "Ritmo de todas.", "Vacío = rápida al principio y suave al final.", &["curva = resorte"]),
    clave("espacios_dan_la_vuelta", SiNo, "no", "Del último espacio al primero se desliza como al que sigue.", "Con `no`, vuelve por donde vino.", &["espacios_dan_la_vuelta = si"]),
    clave("al_estirar", SiNo, "no", "Animar mientras se estira con el ratón.", "Con `no`, sigue al ratón exacto.", &["al_estirar = si"]),
    clave("al_arrastrar", SiNo, "no", "Animar mientras se arrastra con el ratón.", "Con `no`, sigue al ratón exacto.", &["al_arrastrar = si"]),
];

const C_ANIMACION: &[Clave] = &[
    clave("activa", Opcion(&["si", "no"]), "", "Que se mueva.", "Vacío = como la rama de que sale.", &["activa = no"]),
    clave("ms", Entero(0, 60000), "", "Cuánto dura, en milisegundos.", "Vacío = como la rama de que sale.", &["ms = 300"]),
    clave("curva", Curva, "", "Su ritmo.", "Vacío = como la rama de que sale.", &["curva = entrar_y_salir"]),
    clave("estilo", Texto, "", "Cómo se mueve.", ESTILOS, &["estilo = crecer 80%", "estilo = deslizar abajo"]),
];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("animaciones", "Lo de todas las animaciones.", C_ANIMACIONES),
    Seccion::nueva(
        "animacion",
        "Una rama en su `[animacion.NOMBRE]`; lo que no diga lo toma de la de que sale. todas: ventanas (ventana_abrir, ventana_cerrar, ventana_mover), capas (capa_abrir, capa_cerrar), fundidos (fundido_abrir, fundido_cerrar, fundido_foco, fundido_sombra, fundido_resplandor, fundido_oscurecer, fundido_apagar, fundido_capas (fundido_capa_abrir, fundido_capa_cerrar), fundido_hijas (fundido_hija_abrir, fundido_hija_cerrar)), borde, borde_giro, sombra_giro, resplandor_giro, espacios (espacio_entrar, espacio_salir, especial (especial_entrar, especial_salir)), acercamiento, pantalla_nueva, fondo, pestanas, titulo, cursor y filtro. De fábrica se mueven las de ventanas, fundido_abrir, fundido_cerrar, las de espacios, acercamiento y fondo.",
        C_ANIMACION,
    )
    .con_objetos(),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("animaciones.txt", "Las animaciones, sus curvas y sus fotogramas.", true, SECCIONES)
    .con_alias(&[("escritorio.animaciones", "animaciones.activas"), ("escritorio.animacion_ms", "animaciones.ms")])];
