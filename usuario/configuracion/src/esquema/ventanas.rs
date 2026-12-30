//! Las ventanas y los espacios: acomodo, huecos, foco, grupos, título, reglas,
//! atajos con opciones y gestos.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const SI_O_NO: &[&str] = &["si", "no"];
/// En una regla, `nada` quita lo que puso otra.
const SI_NO_NADA: &[&str] = &["si", "no", "nada"];
const ACOMODOS: &[&str] = &["mosaico", "maestro", "columnas", "una", "rejilla", "flotante"];

const C_VENTANAS: &[Clave] = &[
    clave("acomodo", Opcion(ACOMODOS), "mosaico", "Cómo se colocan las ventanas.",
        "`mosaico`: cada nueva parte en dos a otra; `maestro`: una grande y las demás en pila; `columnas`: una cinta que se corre de lado; `una`: solo se ve la del foco; `rejilla`: todas iguales; `flotante`: cada una donde se deje.",
        &["acomodo = flotante", "acomodo = maestro"]),
    clave("separacion", Medidas, "8", "Puntos entre ventanas.", "Uno para los cuatro lados, o por lado.", &["separacion = 0", "separacion = 4 8"]),
    clave("margen", Medidas, "12", "Puntos entre las ventanas y la orilla.", "Uno para los cuatro lados, o por lado.", &["margen = 0", "margen = 0 12 12 12"]),
    clave("margen_flotantes", Medidas, "0", "Puntos que dejan libres las que flotan al colocarse solas.", "Contra las orillas de la pantalla.", &["margen_flotantes = 20"]),
    clave("proporcion_sola", Texto, "", "Proporción de una ventana sola en su espacio.", "`ANCHO:ALTO`; vacío = llena la pantalla.", &["proporcion_sola = 16:9"]),
    clave("proporcion_sola_tolerancia", Decimal(0, 1), "0.1", "Cuánto puede faltarle para dejarla llena.", "Parte del ancho o del alto.", &["proporcion_sola_tolerancia = 0"]),
    clave("agarre_del_borde", Entero(0, 100), "5", "Puntos alrededor del borde que sirven para estirar.", "Más grande = más fácil de tomar con el ratón.", &["agarre_del_borde = 12"]),
    clave("estirar_en_bordes", SiNo, "si", "Estirar arrastrando el borde.", "Con `no`, solo con atajos o con súper y el botón derecho.", &["estirar_en_bordes = no"]),
    clave("esquina_al_estirar", Opcion(&["arriba_izquierda", "arriba_derecha", "abajo_derecha", "abajo_izquierda"]), "", "Esquina que se mueve al estirar.",
        "Vacío = la más cercana al ratón.", &["esquina_al_estirar = abajo_derecha"]),
    clave("umbral_de_arrastre", Entero(0, 500), "4", "Puntos que hay que mover el ratón para que un clic sea un arrastre.", "Evita mover una ventana sin querer.", &["umbral_de_arrastre = 10"]),
    clave("arrastrar_centrada", SiNo, "no", "Al arrastrarla, ponerla centrada en el ratón.", "Con `no`, sigue tomada de donde se agarró.", &["arrastrar_centrada = si"]),
    clave("limites_en_mosaico", SiNo, "no", "Respetar el tamaño mínimo y máximo también en el mosaico.", "Los de las reglas `tamano_minimo` y `tamano_maximo`.", &["limites_en_mosaico = si"]),
    clave("nuevas_dentro", SiNo, "si", "Las que flotan se abren enteras dentro de la pantalla.", "Con `no`, donde diga su regla aunque se salgan.", &["nuevas_dentro = no"]),
    clave("siempre_dentro", SiNo, "no", "Las que flotan no pueden salirse de la pantalla.", "Ni al arrastrarlas.", &["siempre_dentro = si"]),
    clave("tragar_terminal", SiNo, "no", "La ventana que abre una terminal toma su lugar.", "La terminal vuelve al cerrarla; la acción `tragada` la muestra.", &["tragar_terminal = si"]),
    clave("tragar_programas", Texto, "", "Qué programas cuentan como terminal.", "Un patrón con `*`, varios con `|`; vacío = `terminal`.", &["tragar_programas = terminal|kitty"]),
    clave("tragar_salvo", Texto, "", "Títulos de terminal que no se tragan.", "Un patrón con `*`.", &["tragar_salvo = *registro*"]),
    clave("bajo_completa", Opcion(&["ignorar", "relevar", "salir"]), "salir", "Qué pasa al abrir otra con una a pantalla completa.",
        "`ignorar`: queda detrás; `relevar`: la nueva ocupa la pantalla; `salir`: la completa vuelve a su sitio.", &["bajo_completa = ignorar"]),
    clave("heredar_completa", SiNo, "no", "Al cerrar una completa, la que sigue queda completa.", "También con las maximizadas.", &["heredar_completa = si"]),
    clave("paso_al_mover", Entero(0, 2000), "0", "Puntos que avanza una que flota con `mover`.", "0 = un dieciseisavo de la pantalla.", &["paso_al_mover = 50"]),
    clave("mover_a_otra_pantalla", SiNo, "si", "`mover` pasa a la pantalla de al lado si no hay más ventanas.", "Con `no`, se queda en la suya.", &["mover_a_otra_pantalla = no"]),
    clave("cascada", Entero(0, 200), "28", "Puntos que se corre cada nueva que flota.", "Para que no tapen a la anterior.", &["cascada = 0"]),
    clave("super_arrastra", SiNo, "si", "Mover y estirar con súper y el ratón.", "Izquierdo mueve y derecho estira, desde cualquier punto de la ventana.", &["super_arrastra = no"]),
    clave("super_rueda", SiNo, "si", "Cambiar de espacio con súper y la rueda.", "Un atajo con `rueda_arriba` o `rueda_abajo` va antes.", &["super_rueda = no"]),
    clave("espera_de_la_rueda", Entero(0, 5000), "0", "Milisegundos entre dos atajos de la rueda.", "Para que una rueda suelta no dispare muchos.", &["espera_de_la_rueda = 200"]),
    clave("clic_en_el_fondo", Accion, "", "Acción del clic izquierdo en el fondo.", "Vacío = ninguna.", &["clic_en_el_fondo = lanzador"]),
    clave("clic_derecho_en_el_fondo", Accion, "lanzador", "Acción del clic derecho en el fondo.", "`nada` = ninguna.", &["clic_derecho_en_el_fondo = nada"]),
    clave("clic_medio_en_el_fondo", Accion, "", "Acción del clic medio en el fondo.", "Vacío = ninguna.", &["clic_medio_en_el_fondo = abrir terminal"]),
    clave("raton_enciende", SiNo, "si", "Mover el ratón enciende las pantallas apagadas.", "Un clic o una tecla las encienden siempre.", &["raton_enciende = no"]),
];

const C_MOSAICO: &[Clave] = &[
    clave("lado_nuevo", Opcion(&["raton", "antes", "despues"]), "despues", "De qué lado queda la ventana nueva.",
        "`raton`: en la mitad donde esté; `antes`: a la izquierda o arriba; `despues`: a la derecha o abajo.", &["lado_nuevo = raton"]),
    clave("conservar_division", SiNo, "no", "Las divisiones no cambian de sentido solas.", "Con `no`, se parte por el lado más largo.", &["conservar_division = si"]),
    clave("division_lista", SiNo, "no", "Partir hacia el borde más cercano al ratón.", "Decide el sentido y el lado.", &["division_lista = si"]),
    clave("estirar_listo", SiNo, "si", "Al estirar se mueve el borde más cercano al ratón.", "Con `no`, siempre la división de la ventana.", &["estirar_listo = no"]),
    clave("preseleccion_fija", SiNo, "no", "La preselección vale para todas las que sigan.", "La pone `acomodo preseleccionar`; con `no`, vale una vez.", &["preseleccion_fija = si"]),
    clave("relacion", Decimal(0, 10), "1", "Cuánto más ancha que alta ha de ser para partirla de lado.", "De 0.1 a 10; más grande = más divisiones de arriba abajo.", &["relacion = 1.5"]),
    clave("partir_activa", SiNo, "si", "Se parte la ventana con el foco.", "Con `no`, la que esté bajo el ratón.", &["partir_activa = no"]),
    clave("proporcion", Decimal(0, 1), "0.5", "Parte que se lleva cada división nueva.", "De 0.1 a 0.9.", &["proporcion = 0.6"]),
    clave("proporcion_para", Opcion(&["primera", "nueva"]), "primera", "De quién es `proporcion`.", "De la de la izquierda o arriba, o de la ventana nueva.", &["proporcion_para = nueva"]),
    clave("soltar_exacto", SiNo, "no", "Al soltar una arrastrada, decide el punto exacto.", "Queda del lado de la ventana en que se soltó.", &["soltar_exacto = si"]),
];

const C_MAESTRO: &[Clave] = &[
    clave("divididas", SiNo, "no", "Varias maestras se reparten del otro lado.", "Con `no`, van una sobre otra.", &["divididas = si"]),
    clave("proporcion", Decimal(0, 1), "0.55", "Parte de la pantalla para las maestras.", "De 0.05 a 0.95.", &["proporcion = 0.6"]),
    clave("nueva", Opcion(&["pila", "maestra", "hereda"]), "pila", "Dónde entra la ventana nueva.", "`hereda`: donde esté la del foco.", &["nueva = maestra"]),
    clave("nueva_arriba", SiNo, "no", "La nueva va al principio de la pila.", "Con `no`, al final.", &["nueva_arriba = si"]),
    clave("nueva_junto_a_la_activa", Opcion(&["no", "antes", "despues"]), "no", "La nueva va junto a la del foco.", "Va antes que `nueva_arriba`.", &["nueva_junto_a_la_activa = despues"]),
    clave("lado", Opcion(&["izquierda", "derecha", "arriba", "abajo", "centro"]), "izquierda", "Dónde van las maestras.", "`centro`: con la pila a los dos lados.", &["lado = centro"]),
    clave("centro_minimo", Entero(0, 10), "2", "Ventanas en la pila para ponerlas al centro.", "Con menos se usa `centro_si_no`.", &["centro_minimo = 0"]),
    clave("centro_si_no", Opcion(&["izquierda", "derecha", "arriba", "abajo"]), "izquierda", "Dónde van las maestras si no llegan a `centro_minimo`.", "Solo con `lado = centro`.", &["centro_si_no = derecha"]),
    clave("estirar_listo", SiNo, "si", "Al estirar se mueve el borde más cercano al ratón.", "Con `no`, siempre el de la maestra.", &["estirar_listo = no"]),
    clave("soltar_en_el_punto", SiNo, "si", "Una arrastrada queda donde se suelta.", "Con `no`, vuelve a la pila.", &["soltar_en_el_punto = no"]),
    clave("siempre_en_su_lugar", SiNo, "no", "Una maestra sola guarda su tamaño.", "Con `no`, sin pila llena la pantalla.", &["siempre_en_su_lugar = si"]),
    clave("enfocar_al_cerrar", SiNo, "no", "Al cerrar una, el foco pasa a la maestra.", "Con `no`, según `foco.al_cerrar`.", &["enfocar_al_cerrar = si"]),
];

const C_COLUMNAS: &[Clave] = &[
    clave("una_llena", SiNo, "si", "Una columna sola llena la pantalla.", "Con `no`, guarda su ancho.", &["una_llena = no"]),
    clave("ancho", Decimal(0, 1), "0.5", "Ancho de una columna nueva.", "Parte de la pantalla, de 0.1 a 1.", &["ancho = 0.667"]),
    clave("ajuste", Opcion(&["centrar", "justo", "centrar_dentro"]), "justo", "Cómo se trae a la vista una columna.",
        "`justo`: lo que falte para verla entera; `centrar`: al centro; `centrar_dentro`: al centro sin pasarse de los extremos.", &["ajuste = centrar"]),
    clave("seguir_foco", Opcion(&["no", "aposta", "si"]), "aposta", "Cuándo la cinta sigue al foco.",
        "`aposta`: con atajos y clics siempre, y al pasar el ratón solo si se ve bastante; `si`: siempre.", &["seguir_foco = si"]),
    clave("visible_minimo", Decimal(0, 1), "0.4", "Parte a la vista que ya es bastante.", "Con `seguir_foco = aposta`.", &["visible_minimo = 1"]),
    clave("anchos", Textos, "0.333,0.5,0.667,1", "Anchos que recorren `acomodo ancho +lista` y `-lista`.", "Partes de la pantalla.", &["anchos = 0.5, 1"]),
    clave("foco_da_vuelta", SiNo, "si", "El foco pasa del final al principio.", "Con `acomodo foco`.", &["foco_da_vuelta = no"]),
    clave("cambio_da_vuelta", SiNo, "si", "Al cambiar columnas de lugar, del final al principio.", "Con `acomodo cambiar`.", &["cambio_da_vuelta = no"]),
    clave("sentido", Opcion(&["izquierda", "derecha", "arriba", "abajo"]), "derecha", "Hacia dónde crece la cinta.", "Arriba y abajo la ponen de pie.", &["sentido = abajo"]),
];

const C_REJILLA: &[Clave] = &[
    clave("columnas", Entero(0, 64), "0", "Cuántas columnas.", "0 = las que hagan falta para que quede cuadrada.", &["columnas = 3"]),
    clave("llenar", SiNo, "si", "El último renglón se reparte todo el ancho.", "Con `no`, deja huecos.", &["llenar = no"]),
    clave("por_columnas", SiNo, "no", "Se llena por columnas.", "Con `no`, por renglones.", &["por_columnas = si"]),
];

const C_FOCO: &[Clave] = &[
    clave("sigue_al_raton", Opcion(&["no", "si", "nunca"]), "no", "El foco pasa a la ventana bajo el ratón.",
        "`no`: hace falta un clic; `si`: basta pasar; `nunca`: ni el clic lo cambia, solo los atajos.", &["sigue_al_raton = si"]).hereda("raton.foco_sigue_al_raton"),
    clave("umbral", Entero(0, 1000), "0", "Puntos que hay que mover el ratón para que el foco lo siga.", "Desde el último cambio de foco.", &["umbral = 40"]),
    clave("encoger", Entero(0, 300), "0", "Puntos de la orilla de cada ventana que no toman el foco.", "Al pasar el ratón.", &["encoger = 10"]),
    clave("reenfocar", SiNo, "si", "Mover el ratón dentro de una ventana le devuelve el foco.", "Con `no`, solo al entrar en ella.", &["reenfocar = no"]),
    clave("primer_clic_solo_enfoca", SiNo, "no", "El clic que da el foco no llega al programa.", "Con `no`, hace las dos cosas.", &["primer_clic_solo_enfoca = si"]),
    clave("al_cerrar", Opcion(&["anterior", "siguiente", "bajo_el_puntero"]), "anterior", "A cuál pasa el foco al cerrar una.",
        "`anterior`: la que lo tuvo antes; `siguiente`: la que sigue en el acomodo.", &["al_cerrar = bajo_el_puntero"]),
    clave("al_pedirlo", SiNo, "si", "Un programa puede traer al frente su ventana.", "Con `no`, queda como urgente.", &["al_pedirlo = no"]),
    clave("al_flotar_bajo_el_puntero", SiNo, "no", "Al soltarla del mosaico, el foco va a la que quede bajo el ratón.", "Y al volver a él.", &["al_flotar_bajo_el_puntero = si"]),
    clave("preferir", Opcion(&["reciente", "borde"]), "reciente", "Con varias de ese lado, cuál toma el foco.", "`borde`: la que comparte más borde.", &["preferir = borde"]),
    clave("salta_de_pantalla", SiNo, "si", "`foco` pasa a la pantalla de al lado.", "Si no hay más ventanas de ese lado.", &["salta_de_pantalla = no"]),
    clave("da_la_vuelta", SiNo, "no", "`foco` pasa de la última a la primera.", "Si no hay más ventanas ni pantallas de ese lado.", &["da_la_vuelta = si"]),
    clave("desde_completa", SiNo, "no", "`foco` desde una completa pone completa a la que sigue.", "Con `no`, el foco pasa y ya.", &["desde_completa = si"]),
    clave("raton_cambia_pantalla", SiNo, "no", "Pasar el ratón a otra pantalla la hace la del foco.", "Con `no`, hace falta un clic.", &["raton_cambia_pantalla = si"]),
    clave("llevar_puntero", SiNo, "no", "El ratón salta a la ventana que toma el foco.", "Con los atajos.", &["llevar_puntero = si"]),
    clave("puntero_a_su_sitio", SiNo, "no", "Al saltar, vuelve a donde estaba en esa ventana.", "Con `no`, a su centro.", &["puntero_a_su_sitio = si"]),
    clave("puntero_al_cambiar_espacio", SiNo, "no", "El ratón salta al cambiar de espacio.", "A la ventana con el foco.", &["puntero_al_cambiar_espacio = si"]),
    clave("puntero_al_cambiar_pantalla", SiNo, "no", "El ratón salta al cambiar de pantalla.", "A la ventana con el foco.", &["puntero_al_cambiar_pantalla = si"]),
    clave("madre_bloqueada", SiNo, "no", "Con un diálogo abierto, la ventana que lo abrió no toma el foco.", "Va al diálogo.", &["madre_bloqueada = si"]),
    clave("rueda_fuera", SiNo, "no", "La rueda sobre el título o el borde también le llega al programa.", "Con `no`, no hace nada ahí.", &["rueda_fuera = si"]),
];

const C_IMAN: &[Clave] = &[
    clave("activo", SiNo, "no", "Las que flotan se pegan al arrastrarlas cerca.", "A otras ventanas y a las orillas.", &["activo = si"]),
    clave("ventana", Entero(0, 100), "10", "Puntos a los que se pegan entre ellas.", "0 = no se pegan.", &["ventana = 20"]),
    clave("pantalla", Entero(0, 100), "10", "Puntos a los que se pegan a la orilla.", "0 = no se pegan.", &["pantalla = 20"]),
    clave("encimar_bordes", SiNo, "no", "Al pegarse, los bordes se enciman.", "Queda uno solo entre las dos.", &["encimar_bordes = si"]),
    clave("respetar_huecos", SiNo, "no", "Al pegarse dejan `separacion` y `margen`.", "Como en el mosaico.", &["respetar_huecos = si"]),
];

const C_ESPACIOS: &[Clave] = &[
    clave("ida_y_vuelta", Opcion(&["no", "si", "por_pantalla"]), "no", "Ir al espacio en que ya se está vuelve al anterior.", "`por_pantalla`: al anterior de esa pantalla.", &["ida_y_vuelta = si"]),
    clave("recordar_ciclos", SiNo, "si", "Volver al anterior cuenta como una ida.", "Así `espacio anterior` va y viene entre dos; con `no`, sigue hacia atrás.", &["recordar_ciclos = no"]),
    clave("ocultar_especial_al_cambiar", SiNo, "no", "Cambiar de espacio esconde el especial.", "Con `no`, sigue encima.", &["ocultar_especial_al_cambiar = si"]),
    clave("cerrar_especial_vacio", SiNo, "si", "Un especial sin ventanas se esconde solo.", "Al cerrar la última.", &["cerrar_especial_vacio = no"]),
    clave("foco_bajo_el_especial", SiNo, "no", "El ratón puede dar el foco a lo que se ve bajo el especial.", "Con `no`, el foco se queda en él.", &["foco_bajo_el_especial = si"]),
    clave("separacion", Entero(0, 500), "0", "Puntos entre dos espacios mientras se cambian.", "Se ve en la animación de deslizar.", &["separacion = 50"]),
];

const C_GRUPOS: &[Clave] = &[
    clave("entrar_solas", SiNo, "si", "Una ventana nueva entra al grupo de la que tiene el foco.", "Si no está bloqueado.", &["entrar_solas = no"]),
    clave("al_arrastrar", Opcion(&["si", "no", "en_la_barra"]), "si", "Soltar una ventana sobre un grupo la mete.", "`en_la_barra`: solo sobre las pestañas.", &["al_arrastrar = en_la_barra"]),
    clave("enfocar_la_sacada", SiNo, "si", "La que sale del grupo se queda con el foco.", "Con `no`, sigue en el grupo.", &["enfocar_la_sacada = no"]),
    clave("entrar_al_llevar", SiNo, "no", "Llevar una a otro espacio la mete al grupo de allá.", "El de la última que tuvo el foco.", &["entrar_al_llevar = si"]),
    clave("tras_la_actual", SiNo, "si", "La que entra va junto a la pestaña de ahora.", "Con `no`, al final.", &["tras_la_actual = no"]),
    clave("flotante_en_mosaico", SiNo, "no", "Una que flota entra al soltarla en un grupo del mosaico.", "En el título o las pestañas entra siempre.", &["flotante_en_mosaico = si"]),
    clave("fundir_al_arrastrar", SiNo, "si", "Soltar un grupo sobre otro los une.", "Con `no`, cambian de lugar.", &["fundir_al_arrastrar = no"]),
    clave("fundir_en_la_barra", SiNo, "si", "Soltar un grupo en las pestañas de otro los une.", "Con `no`, cambian de lugar.", &["fundir_en_la_barra = no"]),
    clave("ignorar_bloqueo", SiNo, "no", "Los grupos bloqueados se portan como los demás.", "Lo cambia también `grupos_ignorar_bloqueo`.", &["ignorar_bloqueo = si"]),
    clave("foco_recorre_pestanas", SiNo, "no", "`foco izquierda` y `foco derecha` pasan primero por las pestañas.", "Y en los extremos salen del grupo.", &["foco_recorre_pestanas = si"]),
    clave("barra", SiNo, "si", "Mostrar las pestañas.", "Se ven según `[pestanas]` y `[pestana_de_grupo]`.", &["barra = no"]),
    clave("barra_alto", Entero(0, 200), "0", "Alto de las pestañas.", "0 = como la barra de título.", &["barra_alto = 28"]),
    clave("apiladas", SiNo, "no", "Una pestaña por renglón.", "Con `no`, todas en uno.", &["apiladas = si"]),
    clave("sola_sin_barra", SiNo, "no", "Un grupo de una no muestra pestañas.", "Salen al entrar otra.", &["sola_sin_barra = si"]),
    clave("rueda", SiNo, "si", "La rueda sobre las pestañas las recorre.", "Con `no`, no hace nada.", &["rueda = no"]),
    clave("cerrar_con_el_medio", SiNo, "si", "El clic medio en una pestaña la cierra.", "Con `no`, no hace nada.", &["cerrar_con_el_medio = no"]),
    clave("separacion", Entero(0, 100), "0", "Puntos entre pestañas.", "Y entre renglones si van apiladas.", &["separacion = 4"]),
    clave("borde_activo", Pintura, "", "Borde de la que está en un grupo, con el foco.", "Vacío = el de todas.", &["borde_activo = #e0af68"]),
    clave("borde_inactivo", Pintura, "", "Borde de la que está en un grupo, sin el foco.", "Vacío = el de todas.", &["borde_inactivo = #565f89"]),
    clave("borde_bloqueado_activo", Pintura, "", "Borde con el foco en un grupo bloqueado.", "Vacío = el de todas.", &["borde_bloqueado_activo = #f7768e"]),
    clave("borde_bloqueado_inactivo", Pintura, "", "Borde sin el foco en un grupo bloqueado.", "Vacío = el de todas.", &["borde_bloqueado_inactivo = #565f89"]),
];

const C_TITULO: &[Clave] = &[
    clave("visible", SiNo, "si", "Franja con el título en cada ventana.", "Con `no`, las ventanas son solo su contenido y su borde.", &["visible = no"]),
    clave("alto", Entero(0, 200), "0", "Alto de la franja, en puntos.", "0 = el que pide la letra.", &["alto = 28"]),
    clave("botones_izquierda", Textos, "", "Botones de la izquierda, en orden.", "cerrar, completa, flotar, maximizar, minimizar, fijar, menu o el nombre de un `[boton_de_titulo.NOMBRE]`.", &["botones_izquierda = cerrar, minimizar"]),
    clave("botones_derecha", Textos, "flotar,completa,cerrar", "Botones de la derecha, en orden.", "Como `botones_izquierda`.", &["botones_derecha = cerrar"]),
    clave("formato", Texto, "{titulo}", "Qué dice.", "Con `{titulo}`, `{programa}`, `{espacio}` y `{numero}`.", &["formato = {programa}: {titulo}"]),
    clave("accion_derecho", Accion, "", "Acción del clic derecho.", "Vacío = ninguna.", &["accion_derecho = flotante"]),
    clave("accion_medio", Accion, "minimizar", "Acción del clic medio.", "`nada` = ninguna.", &["accion_medio = cerrar"]),
    clave("accion_doble", Accion, "", "Acción del doble clic.", "Vacío = ninguna.", &["accion_doble = maximizar"]),
    clave("rueda_arriba", Accion, "", "Acción de la rueda hacia arriba.", "Vacío = ninguna.", &["rueda_arriba = grupo_anterior"]),
    clave("rueda_abajo", Accion, "", "Acción de la rueda hacia abajo.", "Vacío = ninguna.", &["rueda_abajo = grupo_siguiente"]),
];

const C_BOTON: &[Clave] = &[
    clave("icono", Opcion(&["disco", "cuadro", "aro", "raya", "punto", "renglones", "nada"]), "", "Su dibujo.", "Vacío = el del botón conocido, o su `texto`.", &["icono = aro"]),
    clave("texto", Texto, "", "Lo que dice.", "En lugar del dibujo.", &["texto = ×"]),
    clave("accion", Accion, "", "Qué hace.", "Sobre su ventana. Vacío = lo del botón conocido.", &["accion = fijar"]),
    clave("accion_derecho", Accion, "", "Acción del clic derecho.", "Vacío = ninguna.", &["accion_derecho = matar"]),
    clave("accion_medio", Accion, "", "Acción del clic medio.", "Vacío = ninguna.", &["accion_medio = matar"]),
    clave("ancho", Entero(0, 400), "0", "Ancho, en puntos.", "0 = cuadrado.", &["ancho = 40"]),
];

const C_PESTANA: &[Clave] = &[clave("formato", Texto, "{titulo}", "Qué dice cada pestaña.", "Como `titulo.formato`.", &["formato = {programa}"])];

const TITULO_DE_FABRICA: &[(&str, &str)] = &[
    ("fondo", "=colores.fondo"),
    ("color", "=colores.tenue"),
    ("alinear", "centro"),
    ("relleno", "0 10"),
    (":activa.fondo", "=colores.realce"),
    (":activa.color", "=colores.texto"),
    (":urgente.color", "=colores.error"),
];

const PESTANA_DE_FABRICA: &[(&str, &str)] = &[
    ("fondo", "=colores.fondo"),
    ("color", "=colores.tenue"),
    ("alinear", "centro"),
    ("relleno", "0 8"),
    (":activa.fondo", "=colores.realce"),
    (":activa.color", "=colores.texto"),
    (":bloqueada_activa.fondo", "=colores.realce"),
    (":bloqueada_activa.color", "=colores.texto"),
    (":encima.color", "=colores.texto"),
    (":urgente.color", "=colores.error"),
];

const PATRON: &str = "`*` vale por lo que sea y `|` separa varios; sin importar mayúsculas.";
const CRITERIO: &str = "Vacío = da igual.";

const C_REGLA: &[Clave] = &[
    clave("activa", SiNo, "si", "Que la regla rija.", "Con `no`, es como si no estuviera.", &["activa = no"]),
    clave("si_titulo", Texto, "", "Solo si el título es este.", PATRON, &["si_titulo = *Mozilla*"]),
    clave("si_titulo_inicial", Texto, "", "Solo si se abrió con este título.", PATRON, &["si_titulo_inicial = Abrir*"]),
    clave("si_programa", Texto, "", "Solo si es de este programa.", PATRON, &["si_programa = firefox|chromium"]),
    clave("si_distribucion", Texto, "", "Solo si es de esta distribución de Linux.", PATRON, &["si_distribucion = arch"]),
    clave("si_etiqueta", Texto, "", "Solo si lleva esta etiqueta.", PATRON, &["si_etiqueta = trabajo"]),
    clave("si_contenido", Texto, "", "Solo si su contenido es de esta clase.", "`foto`, `video` o `juego`.", &["si_contenido = juego"]),
    clave("si_espacio", Texto, "", "Solo en este espacio.", PATRON, &["si_espacio = 3"]),
    clave("si_pantalla", Texto, "", "Solo en esta pantalla.", PATRON, &["si_pantalla = principal"]),
    clave("si_flotante", Opcion(SI_O_NO), "", "Solo si flota, o si no.", CRITERIO, &["si_flotante = si"]),
    clave("si_completa", Opcion(SI_O_NO), "", "Solo si está a pantalla completa, o si no.", CRITERIO, &["si_completa = si"]),
    clave("si_maximizada", Opcion(SI_O_NO), "", "Solo si está maximizada, o si no.", CRITERIO, &["si_maximizada = si"]),
    clave("si_fijada", Opcion(SI_O_NO), "", "Solo si está fijada, o si no.", CRITERIO, &["si_fijada = si"]),
    clave("si_en_grupo", Opcion(SI_O_NO), "", "Solo si está en un grupo, o si no.", CRITERIO, &["si_en_grupo = si"]),
    clave("si_foco", Opcion(SI_O_NO), "", "Solo si tiene el foco, o si no.", CRITERIO, &["si_foco = no"]),
    clave("si_dialogo", Opcion(SI_O_NO), "", "Solo si es un diálogo, o si no.", CRITERIO, &["si_dialogo = si"]),
    clave("si_sin_marco", Opcion(SI_O_NO), "", "Solo si pidió no llevar marco, o si no.", CRITERIO, &["si_sin_marco = si"]),
    clave("si_urgente", Opcion(SI_O_NO), "", "Solo si pide atención, o si no.", CRITERIO, &["si_urgente = si"]),
    // Al abrirse.
    clave("flotante", Opcion(SI_O_NO), "", "Se abre flotando, o en el mosaico.", "Al abrirse.", &["flotante = si"]),
    clave("completa", Opcion(SI_O_NO), "", "Se abre a pantalla completa.", "Al abrirse.", &["completa = si"]),
    clave("maximizada", Opcion(SI_O_NO), "", "Se abre maximizada.", "Al abrirse.", &["maximizada = si"]),
    clave("minimizada", Opcion(SI_O_NO), "", "Se abre minimizada.", "Al abrirse.", &["minimizada = si"]),
    clave("fijada", Opcion(SI_O_NO), "", "Se ve en todos los espacios.", "Al abrirse; flota.", &["fijada = si"]),
    clave("seudo", Opcion(SI_O_NO), "", "En el mosaico guarda su tamaño.", "Al abrirse.", &["seudo = si"]),
    clave("centrar", Opcion(SI_O_NO), "", "Se abre al centro.", "Si flota.", &["centrar = si"]),
    clave("lugar", Texto, "", "Dónde se abre.", "`X Y` en puntos o en tanto por ciento, o `raton`. Si flota.", &["lugar = 100 50", "lugar = 10% 10%", "lugar = raton"]),
    clave("tamano", Texto, "", "Con qué tamaño se abre.", "`ANCHO ALTO` en puntos o en tanto por ciento. Si flota.", &["tamano = 60% 70%"]),
    clave("ancho_de_columna", Texto, "", "Ancho de su columna.", "Parte de la pantalla, en el acomodo `columnas`.", &["ancho_de_columna = 0.667"]),
    clave("sin_foco_inicial", Opcion(SI_O_NO), "", "Se abre sin tomar el foco.", "Al abrirse.", &["sin_foco_inicial = si"]),
    clave("no_cerrar_por", Entero(0, 3_600_000), "", "Milisegundos desde que se abre en que `cerrar` no la cierra.", "Para no cerrarla sin querer.", &["no_cerrar_por = 2000"]),
    clave("contenido", Opcion(&["nada", "foto", "video", "juego"]), "", "Qué clase de contenido muestra.", "Para otras reglas y para la pantalla.", &["contenido = video"]),
    clave("pantalla", Texto, "", "En qué pantalla se abre.", "Su número o su nombre; con `sin_foco` detrás, sin ir a ella.", &["pantalla = 2"]),
    clave("espacio", Texto, "", "En qué espacio se abre.", "Como en la acción `espacio`; con `sin_foco` detrás, sin ir a él.", &["espacio = 3 sin_foco", "espacio = especial:musica"]),
    clave("grupo", Textos, "", "Cómo entra a los grupos.", "`nuevo`: hace el suyo; `siempre`: también si se lleva a otro lado; `bloqueado`; `prohibido`: a ninguno; `entrar`: al del foco; `aparte`: a ninguno al abrirse.", &["grupo = nuevo, bloqueado"]),
    // Mientras se cumpla.
    clave("opacidad", Texto, "", "Opacidad.", "De 0 a 100; `nada` quita lo de otra regla.", &["opacidad = 90"]),
    clave("opacidad_activa", Texto, "", "Opacidad con el foco.", "De 0 a 100.", &["opacidad_activa = 100"]),
    clave("opacidad_inactiva", Texto, "", "Opacidad sin el foco.", "De 0 a 100.", &["opacidad_inactiva = 80"]),
    clave("opacidad_completa", Texto, "", "Opacidad a pantalla completa.", "De 0 a 100.", &["opacidad_completa = 100"]),
    clave("opaca", Opcion(SI_NO_NADA), "", "Sin nada de transparencia.", "Ni la del programa.", &["opaca = si"]),
    clave("transparencia", Opcion(SI_NO_NADA), "", "Respetar la transparencia que pinta el programa.", "Con `no`, su fondo es opaco.", &["transparencia = no"]),
    clave("borde", Texto, "", "Grosor del borde.", "En puntos, de 0 a 100.", &["borde = 0"]),
    clave("borde_activo", Pintura, "", "Borde con el foco.", "Color o degradado.", &["borde_activo = #9ece6a"]),
    clave("borde_inactivo", Pintura, "", "Borde sin el foco.", "Color o degradado.", &["borde_inactivo = #414868"]),
    clave("radio", Texto, "", "Redondeo de las esquinas.", "En puntos.", &["radio = 0"]),
    clave("radio_potencia", Texto, "", "Forma de las esquinas.", "2 = redondas; más, más cuadradas.", &["radio_potencia = 4"]),
    clave("sombra", Opcion(SI_NO_NADA), "", "Que lleve sombra.", "Como la de todas.", &["sombra = no"]),
    clave("resplandor", Opcion(SI_NO_NADA), "", "Que lleve resplandor.", "Como el de todas.", &["resplandor = no"]),
    clave("desenfoque", Opcion(SI_NO_NADA), "", "Desenfocar lo que se ve a través de ella.", "Si es transparente.", &["desenfoque = no"]),
    clave("desenfoque_del_fondo", Opcion(SI_NO_NADA), "", "Desenfocar solo el fondo, no las de atrás.", "Cuesta menos.", &["desenfoque_del_fondo = si"]),
    clave("oscurecer", Opcion(SI_NO_NADA), "", "Oscurecerla sin el foco.", "Si `[oscurecer]` está puesto.", &["oscurecer = no"]),
    clave("oscurecer_alrededor", Opcion(SI_NO_NADA), "", "Oscurecer lo demás mientras se vea.", "Para diálogos.", &["oscurecer_alrededor = si"]),
    clave("animar", Opcion(SI_NO_NADA), "", "Animarla.", "Con `no`, aparece y cambia de golpe.", &["animar = no"]),
    clave("animacion", Texto, "", "Cómo aparece y se va.", "Un estilo, como en `[animacion.NOMBRE]`.", &["animacion = deslizar abajo"]),
    clave("adornos", Opcion(SI_NO_NADA), "", "Borde, sombra y título.", "Con `no`, solo su contenido.", &["adornos = no"]),
    clave("barra_de_titulo", Opcion(SI_NO_NADA), "", "Que lleve barra de título.", "Aunque las demás no.", &["barra_de_titulo = no"]),
    clave("confinar_puntero", Opcion(SI_NO_NADA), "", "El ratón no sale de ella con el foco.", "Con súper apretado sí sale.", &["confinar_puntero = si"]),
    clave("enfocar_al_pedir", Opcion(SI_NO_NADA), "", "Que pueda traerse al frente.", "Va antes que `foco.al_pedirlo`.", &["enfocar_al_pedir = no"]),
    clave("impedir_inactividad", Opcion(&["no", "siempre", "con_foco", "completa", "nada"]), "", "Cuándo no deja bloquear ni suspender por inactividad.", "`completa`: a pantalla completa y a la vista.", &["impedir_inactividad = completa"]),
    clave("mantener_proporcion", Opcion(SI_NO_NADA), "", "Al estirarla guarda su proporción.", "Si flota.", &["mantener_proporcion = si"]),
    clave("tamano_minimo", Texto, "", "Lo menos que mide.", "`ANCHO ALTO`.", &["tamano_minimo = 400 300"]),
    clave("tamano_maximo", Texto, "", "Lo más que mide.", "`ANCHO ALTO`.", &["tamano_maximo = 1200 900"]),
    clave("sin_tamano_maximo", Opcion(SI_NO_NADA), "", "Puede pasar de su máximo.", "Quita el de otra regla.", &["sin_tamano_maximo = si"]),
    clave("sin_foco", Opcion(SI_NO_NADA), "", "Nunca toma el foco.", "Ni con un clic.", &["sin_foco = si"]),
    clave("sin_foco_del_raton", Opcion(SI_NO_NADA), "", "No toma el foco al pasar el ratón.", "Con un clic, sí.", &["sin_foco_del_raton = si"]),
    clave("mantener_foco", Opcion(SI_NO_NADA), "", "Mientras se vea, el foco no sale de ella.", "Para contraseñas y avisos.", &["mantener_foco = si"]),
    clave("atajos_suyos", Opcion(SI_NO_NADA), "", "Los atajos le llegan a ella.", "Menos los que lleven `aunque_los_pida`. Con `no`, tampoco si lo pide.", &["atajos_suyos = si"]),
    clave("arrastrar", Opcion(SI_NO_NADA), "", "Que se deje mover y estirar con el ratón.", "Con `no`, solo con atajos.", &["arrastrar = no"]),
    clave("recordar_tamano", Opcion(SI_NO_NADA), "", "Se abre con el último tamaño que tuvo.", "Mientras el escritorio siga abierto.", &["recordar_tamano = si"]),
    clave("rueda", Texto, "", "Cuánto corre la rueda en ella.", "1 = igual; 2 = el doble.", &["rueda = 0.5"]),
    clave("completa_como_pida", Opcion(SI_NO_NADA), "", "Al programa se le dice siempre lo que pidió.", "Aunque no se vea así.", &["completa_como_pida = si"]),
    clave("ignorar", Textos, "", "Lo que pide y no se le hace.", "completa, maximizar, enfocar, minimizar.", &["ignorar = maximizar, enfocar"]),
    clave("etiquetas", Textos, "", "Etiquetas que se le ponen.", "`+x` la pone, `-x` la quita y `x` la cambia.", &["etiquetas = +trabajo"]),
];

/// Lo que cambian `[espacio.…]` y `[monitor.…]`, tras los criterios de cada uno.
macro_rules! de_espacio {
    ($($antes:expr),* $(,)?) => {
        &[
            $($antes,)*
            clave("nombre", Texto, "", "Con qué nombre se ve.", "Hasta 64 letras.", &["nombre = correo"]),
            clave("predeterminado", Opcion(SI_O_NO), "", "Es el primero que muestra su pantalla.", "Al abrir el escritorio.", &["predeterminado = si"]),
            clave("persistente", Opcion(SI_O_NO), "", "Está siempre, aunque no tenga ventanas.", "Los de nombre se van al vaciarse.", &["persistente = si"]),
            clave("acomodo", Opcion(ACOMODOS), "", "Su acomodo.", "Vacío = `ventanas.acomodo`.", &["acomodo = columnas"]),
            clave("separacion", Medidas, "", "Puntos entre sus ventanas.", "Vacío = `ventanas.separacion`.", &["separacion = 0"]),
            clave("margen", Medidas, "", "Puntos hasta la orilla.", "Vacío = `ventanas.margen`.", &["margen = 0"]),
            clave("margen_flotantes", Medidas, "", "Margen de las que flotan.", "Vacío = `ventanas.margen_flotantes`.", &["margen_flotantes = 20"]),
            clave("borde", Entero(0, 100), "", "Grosor del borde de sus ventanas.", "Vacío = el de todas.", &["borde = 0"]),
            clave("con_borde", Opcion(SI_O_NO), "", "Que sus ventanas lleven borde.", "`no` = grosor 0.", &["con_borde = no"]),
            clave("redondeo", Opcion(SI_O_NO), "", "Que tengan las esquinas redondas.", "`no` = rectas.", &["redondeo = no"]),
            clave("sombra", Opcion(SI_O_NO), "", "Que lleven sombra.", "Vacío = como todas.", &["sombra = no"]),
            clave("adornos", Opcion(SI_O_NO), "", "Que lleven borde, sombra y título.", "Vacío = como todas.", &["adornos = no"]),
            clave("barra_de_titulo", Opcion(SI_O_NO), "", "Que lleven barra de título.", "Vacío = como todas.", &["barra_de_titulo = no"]),
            clave("animacion", Texto, "", "Cómo entra y sale.", "Un estilo, como en `[animacion.NOMBRE]`.", &["animacion = deslizar_vertical"]),
            clave("si_vacio", Texto, "", "Lo que se hace al entrar si está vacío.", "Una acción, o una orden.", &["si_vacio = abrir terminal"]),
            clave("opciones", Texto, "", "Opciones de los acomodos que cambian aquí.", "`clave: valor`, separadas por `;`.", &["opciones = maestro.lado: arriba; maestro.proporcion: 0.7"]),
        ]
    };
}

const C_ESPACIO: &[Clave] = de_espacio![
    clave("si_espacio", Texto, "", "A qué espacios se aplica.", "Un patrón. Sin ningún `si_`, al que se llama como la sección; un especial es `[espacio.especial-NOMBRE]`.", &["si_espacio = *"]),
    clave("si_pantalla", Texto, "", "Solo en esta pantalla.", PATRON, &["si_pantalla = principal"]),
    clave("si_ventanas", Texto, "", "Solo con tantas ventanas.", "`3`, `2-5` o `2-`.", &["si_ventanas = 1"]),
    clave("si_en_mosaico", Texto, "", "Solo con tantas en el mosaico.", "`3`, `2-5` o `2-`.", &["si_en_mosaico = 1"]),
    clave("si_completa", Opcion(SI_O_NO), "", "Solo con una a pantalla completa, o sin ella.", CRITERIO, &["si_completa = si"]),
    clave("pantalla", Texto, "", "En qué pantalla va.", "Su número o su nombre.", &["pantalla = 2"]),
];
const C_MONITOR: &[Clave] = de_espacio![];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("ventanas", "Cómo se colocan y se mueven las ventanas.", C_VENTANAS),
    Seccion::nueva("mosaico", "El acomodo `mosaico`.", C_MOSAICO),
    Seccion::nueva("maestro", "El acomodo `maestro`.", C_MAESTRO),
    Seccion::nueva("columnas", "El acomodo `columnas`.", C_COLUMNAS),
    Seccion::nueva("rejilla", "El acomodo `rejilla`.", C_REJILLA),
    Seccion::nueva("foco", "Qué ventana recibe el teclado.", C_FOCO),
    Seccion::nueva("iman", "Las que flotan se pegan entre ellas y a las orillas.", C_IMAN),
    Seccion::nueva("espacios", "Los espacios de trabajo.", C_ESPACIOS),
    Seccion::nueva("grupos", "Varias ventanas en el lugar de una, con pestañas.", C_GRUPOS),
    Seccion::nueva("titulo", "La barra de título de las ventanas.", C_TITULO).con_estados(&["activa", "urgente"]).con_caja().con_fabrica(TITULO_DE_FABRICA),
    Seccion::nueva("boton_de_titulo", "Los botones de la barra de título, cada uno en su `[boton_de_titulo.NOMBRE]`.", C_BOTON)
        .con_objetos()
        .con_estados(&["activa", "encima", "apretado"])
        .con_caja(),
    Seccion::nueva("pestanas", "La tira detrás de las pestañas de un grupo.", &[]).con_caja().con_fabrica(&[("fondo", "=colores.fondo")]),
    Seccion::nueva("pestana_de_grupo", "Cada pestaña de un grupo.", C_PESTANA)
        .con_estados(&["activa", "bloqueada", "bloqueada_activa", "urgente", "encima"])
        .con_caja()
        .con_fabrica(PESTANA_DE_FABRICA),
    Seccion::nueva("regla", "Reglas de ventana, cada una en su `[regla.NOMBRE]`: con todos sus `si_` cumplidos, pone lo demás. Las de abajo ganan.", C_REGLA).con_objetos(),
    Seccion::nueva("espacio", "Lo propio de un espacio, en `[espacio.3]` o `[espacio.NOMBRE]`, o de los que cumplan sus `si_`.", C_ESPACIO).con_objetos(),
    Seccion::nueva("monitor", "Lo propio de los espacios de una pantalla, en `[monitor.NOMBRE]`.", C_MONITOR).con_objetos(),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("ventanas.txt", "Las ventanas: acomodo, bordes, huecos y reglas.", true, SECCIONES).con_alias(&[
    ("escritorio.acomodo", "ventanas.acomodo"),
    ("escritorio.separacion", "ventanas.separacion"),
    ("escritorio.margen", "ventanas.margen"),
    ("escritorio.barra_de_titulo", "titulo.visible"),
])];
