//! El lanzador, el menú de salida, los avisos y su centro, el indicador en
//! pantalla, la ventana de candidatas, la pantalla de bloqueo y la inactividad.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

/// Las claves de una sección que además lleva las de caja que no están en
/// `CAJA`: marcas, ajustar y renglones.
macro_rules! con_texto {
    ($($c:expr),* $(,)?) => {
        &[
            clave("marcas", SiNo, "no", "Entender marcas en el texto.", "Con `si`, `<b>negrita</b>` y las demás marcas se aplican en vez de escribirse.", &["marcas = si"]),
            clave("ajustar", SiNo, "no", "Partir en renglones lo que no quepa.", "Con `si`, el texto largo sigue en el renglón de abajo.", &["ajustar = si"]),
            clave("renglones", Entero(0, 100), "0", "Renglones como mucho.", "0 = sin límite.", &["renglones = 3"]),
            $($c),*
        ]
    };
}

const LUGARES: &[&str] = &[
    "arriba_izquierda", "arriba", "arriba_derecha", "izquierda", "centro", "derecha", "abajo_izquierda", "abajo", "abajo_derecha", "tercio",
];
const NIVELES: &[&str] = &["arriba", "encima"];

/// Lo mismo, más dónde se pone en la pantalla.
macro_rules! con_lugar {
    ($fabrica:literal, $x:literal, $y:literal, $monitor:literal, $($c:expr),* $(,)?) => {
        con_texto![
            clave("lugar", Opcion(LUGARES), $fabrica, "Dónde se pone en la pantalla.", "`tercio` es centrado a lo ancho y a un tercio de lo alto.", &["lugar = centro"]),
            clave("x", Texto, $x, "Separación horizontal.", "En puntos o en tanto por ciento de la pantalla (`10%`); se pueden sumar (`50% -20`).", &["x = 12"]),
            clave("y", Texto, $y, "Separación vertical.", "En puntos o en tanto por ciento de la pantalla.", &["y = 5%"]),
            clave("monitor", Texto, $monitor, "En qué monitor.", "`foco`, `principal`, `todos` o su número desde 1.", &["monitor = 2"]),
            $($c),*
        ]
    };
}

const DIFUMINAR: Clave = clave("difuminar", Opcion(&["si", "no", "como_escritorio"]), "como_escritorio", "Desenfocar lo que se ve detrás.",
    "`como_escritorio` sigue a `escritorio.desenfoque` en los menús y no desenfoca lo demás.", &["difuminar = no"]);

const C_LANZADOR: &[Clave] = con_lugar![
        "tercio", "0", "0", "foco",
        DIFUMINAR,
        clave("capa", Opcion(NIVELES), "encima", "Encima de qué va.", "`encima` se ve también sobre una ventana a pantalla completa.", &["capa = arriba"]),
        clave("modo", Texto, "programas", "Con qué se abre.", "`programas`, `ventanas`, `ordenes`, `archivos`, `calculo` o `lista NOMBRE` (una `[lanzador_lista.NOMBRE]`).", &["modo = ventanas"]),
        clave("modos", Textos, "programas", "Los modos entre los que se pasa sin cerrarlo.", "Con las acciones `modo_siguiente` y `modo_anterior` de `[lanzador_tecla]`.", &["modos = programas, ventanas, archivos"]),
        clave("disposicion", Opcion(&["lista", "rejilla"]), "lista", "Lista o rejilla.", "En rejilla se usan `columnas`.", &["disposicion = rejilla"]),
        clave("columnas", Entero(1, 12), "1", "Columnas.", "Cuántas entradas por renglón.", &["columnas = 4"]),
        clave("filas", Entero(1, 60), "14", "Renglones a la vista como mucho.", "Los demás se alcanzan moviéndose.", &["filas = 8"]),
        clave("ancho_base", Entero(0, 16384), "360", "Ancho mínimo en puntos.", "Si lo que hay es más largo, se ensancha; el `ancho` de `[lanzador.ventana]` lo fija.", &["ancho_base = 600"]),
        clave("busqueda", Opcion(&["contiene", "prefijo", "difusa", "partes"]), "contiene", "Cómo se busca.", "`prefijo`: por el principio; `difusa`: las letras en orden aunque haya otras; `partes`: cada palabra en cualquier sitio.", &["busqueda = difusa"]),
        clave("distingue_mayusculas", SiNo, "no", "Distinguir mayúsculas al buscar.", "Con `no`, da igual cómo se escriban.", &["distingue_mayusculas = si"]),
        clave("sin_acentos", SiNo, "no", "Ignorar acentos al buscar.", "`camara` encuentra «Cámara».", &["sin_acentos = si"]),
        clave("orden", Opcion(&["como_esta", "uso", "alfabetico"]), "como_esta", "En qué orden.", "`uso`: lo que más se elige, primero (se recuerda entre sesiones).", &["orden = uso"]),
        clave("iconos", SiNo, "no", "Mostrar iconos.", "De la carpeta de iconos o del `icono` de cada entrada.", &["iconos = si"]),
        clave("carpeta_iconos", Ruta, "", "Dónde están los iconos.", "Se busca `NOMBRE.svg` y `NOMBRE.png` del programa.", &["carpeta_iconos = ~/iconos"]),
        clave("tamano_icono", Entero(8, 512), "20", "Lado de cada icono en puntos.", "Vale para todos.", &["tamano_icono = 48"]),
        clave("icono_arriba", SiNo, "no", "El icono encima del texto.", "Para la rejilla.", &["icono_arriba = si"]),
        clave("pestanas", SiNo, "si", "Pestañas por sección.", "Una sección por distribución de Linux y la general (D-062).", &["pestanas = no"]),
        clave("circular", SiNo, "si", "Dar la vuelta en los extremos.", "Al bajar de la última se va a la primera.", &["circular = no"]),
        clave("titulo", Texto, "", "Título.", "Vacío = el del modo.", &["titulo = Abrir"]),
        clave("pista", Texto, "escriba para buscar", "Lo que dice el campo vacío.", "Puede quedar vacío.", &["pista = buscar…"]),
        clave("texto_vacio", Texto, "nada coincide", "Lo que se dice sin resultados.", "Puede quedar vacío.", &["texto_vacio = nada"]),
        clave("cursor", Texto, "", "Cursor tras lo escrito.", "Se pega al final del filtro.", &["cursor = _"]),
        clave("mostrar_titulo", SiNo, "si", "Mostrar el título.", "Con `no`, desaparece.", &["mostrar_titulo = no"]),
        clave("mostrar_busqueda", SiNo, "si", "Mostrar el campo de búsqueda.", "Se puede escribir aunque no se vea.", &["mostrar_busqueda = no"]),
        clave("altura_fija", SiNo, "si", "No cambiar de alto al filtrar.", "Con `no`, el alto sigue a los resultados.", &["altura_fija = no"]),
        clave("detalle", SiNo, "no", "Mostrar la descripción de cada entrada.", "La de la aplicación de Linux o la de la entrada propia.", &["detalle = si"]),
        clave("cerrar_fuera", SiNo, "si", "Cerrar al pulsar fuera.", "Con `no`, solo con Escape o eligiendo.", &["cerrar_fuera = no"]),
        clave("elegir_unico", SiNo, "no", "Elegir solo cuando queda una.", "Al escribir, si queda un resultado se abre.", &["elegir_unico = si"]),
        clave("calculo_en_programas", SiNo, "no", "Calcular lo que empiece por `=`.", "Enter copia el resultado.", &["calculo_en_programas = si"]),
        clave("minimizadas", SiNo, "si", "Listar las ventanas minimizadas.", "Para restaurarlas desde la lista de programas.", &["minimizadas = no"]),
        clave("salir", SiNo, "si", "La entrada «Salir, apagar, reiniciar…».", "Abre el menú de salida.", &["salir = no"]),
        clave("carpeta", Ruta, "~", "Dónde empieza el modo de archivos.", "Se entra en las carpetas eligiéndolas.", &["carpeta = ~/documentos"]),
        clave("ocultos", SiNo, "no", "Mostrar archivos ocultos.", "Los que empiezan por punto.", &["ocultos = si"]),
];

const C_ENTRADA: &[Clave] = &[
    clave("texto", Texto, "", "Lo que se lee.", "Sin él, el nombre de la sección.", &["texto = Mi nota"]),
    clave("accion", Texto, "", "Qué hace.", "Una acción del escritorio.", &["accion = abrir editor"]),
    clave("icono", Ruta, "", "Su icono.", "Una imagen.", &["icono = ~/iconos/nota.svg"]),
    clave("seccion", Texto, "", "En qué pestaña.", "Vacío = la general.", &["seccion = mios"]),
    clave("detalle", Texto, "", "Descripción.", "Se ve con `lanzador.detalle`.", &["detalle = la nota de hoy"]),
];

const C_LISTA: &[Clave] = &[
    clave("titulo", Texto, "", "Título de la lista.", "Sin él, su nombre.", &["titulo = Temas"]),
    clave("elementos", Textos, "", "Lo que se ofrece.", "Separado por comas.", &["elementos = claro, oscuro"]),
    clave("orden", Texto, "", "Orden que da los elementos.", "Cada renglón de su salida es uno; corre aparte.", &["orden = ls ~/temas"]),
    clave("accion", Texto, "", "Qué se hace con el elegido.", "`{}` es el elemento. Vacío = copiarlo.", &["accion = ejecutar aplicar-tema {}"]),
];

const C_TECLA: &[Clave] = &[
    clave("tecla", Texto, "", "La combinación.", "Como en los atajos: `ctrl+n`, `alt+1`, `inicio`.", &["tecla = ctrl+n"]),
    clave("accion", Texto, "", "Qué hace en el lanzador.", "`subir`, `bajar`, `izquierda`, `derecha`, `pagina_arriba`, `pagina_abajo`, `primero`, `ultimo`, `elegir`, `elegir_texto`, `elegir N`, `cerrar`, `borrar`, `borrar_palabra`, `borrar_todo`, `seccion_siguiente`, `seccion_anterior`, `modo_siguiente`, `modo_anterior`, `completar`, `pegar` o una acción del escritorio.", &["accion = bajar"]),
];

const C_SALIDA: &[Clave] = con_lugar![
        "tercio", "0", "0", "foco",
        DIFUMINAR,
        clave("capa", Opcion(NIVELES), "encima", "Encima de qué va.", "`encima` se ve también sobre una ventana a pantalla completa.", &["capa = arriba"]),
        clave("botones", Textos, "salir, bloquear, suspender, reiniciar, apagar, cancelar", "Los botones, en orden.", "Los de fábrica o los de `[salida.NOMBRE]` propios.", &["botones = bloquear, apagar"]),
        clave("disposicion", Opcion(&["lista", "rejilla", "fila"]), "lista", "Cómo se reparten.", "En rejilla se usan `columnas`.", &["disposicion = fila"]),
        clave("columnas", Entero(1, 12), "3", "Columnas de la rejilla.", "Sin efecto en lista o fila.", &["columnas = 2"]),
        clave("titulo", Texto, "Salir", "Título.", "Vacío = sin título.", &["titulo = ¿Qué hacemos?"]),
        clave("iconos", SiNo, "no", "Mostrar iconos.", "El `icono` de cada botón.", &["iconos = si"]),
        clave("tamano_icono", Entero(8, 512), "48", "Lado de cada icono en puntos.", "Vale para todos.", &["tamano_icono = 64"]),
        clave("mostrar_tecla", SiNo, "no", "Escribir la tecla de cada botón.", "Entre paréntesis.", &["mostrar_tecla = si"]),
        clave("cerrar_fuera", SiNo, "si", "Cerrar al pulsar fuera.", "Con `no`, solo con Escape o eligiendo.", &["cerrar_fuera = no"]),
        clave("confirmar_salir", SiNo, "si", "Preguntar al salir con otras ventanas abiertas.", "Cuando lo pide un programa.", &["confirmar_salir = no"]),
        clave("texto", Texto, "", "Lo que dice el botón.", "En `[salida.NOMBRE]`.", &["texto = Apagar ya"]),
        clave("accion", Texto, "", "Qué hace el botón.", "`cerrar_sesion`, `bloquear`, `suspender`, `reiniciar`, `apagar`, `cancelar` o una acción del escritorio.", &["accion = apagar"]),
        clave("icono", Ruta, "", "Icono del botón.", "Una imagen.", &["icono = ~/iconos/apagar.svg"]),
        clave("tecla", Texto, "", "Tecla del botón.", "Con el menú abierto, lo elige.", &["tecla = a"]),
        clave("confirmar", SiNo, "no", "Preguntar antes.", "Pide confirmación al elegirlo.", &["confirmar = si"]),
];

const CLIC: &str = "`cerrar`, `cerrar_todo`, `accion`, `cerrar_grupo`, `centro`, `no_molestar`, `nada` o una acción del escritorio.";

const C_AVISOS: &[Clave] = con_lugar![
        "arriba_derecha", "0", "0", "principal",
        DIFUMINAR,
        clave("capa", Opcion(NIVELES), "encima", "Encima de qué van.", "Con `arriba`, una ventana a pantalla completa los tapa.", &["capa = arriba"]),
        clave("maximo", Entero(0, 50), "4", "Avisos a la vez.", "Los demás esperan; 0 = no se muestran.", &["maximo = 2"]),
        clave("orden", Opcion(&["llegada", "nuevos_primero", "urgencia"]), "llegada", "En qué orden.", "`llegada`: el nuevo al final.", &["orden = nuevos_primero"]),
        clave("al_llenar", Opcion(&["quitar_viejo", "esperar"]), "quitar_viejo", "Qué pasa con uno de más.", "`quitar_viejo`: se cierra el más antiguo; `esperar`: aguarda turno.", &["al_llenar = esperar"]),
        clave("separacion", Entero(0, 200), "8", "Puntos entre un aviso y otro.", "Hueco vertical.", &["separacion = 4"]),
        clave("agrupar", Opcion(&["no", "aplicacion", "igual"]), "no", "Juntar avisos.", "`igual`: los repetidos se cuentan; `aplicacion`: uno por programa, con el último.", &["agrupar = igual"]),
        clave("duracion", Entero(0, 600000), "6000", "Milisegundos a la vista.", "0 = hasta cerrarlo.", &["duracion = 4000"]),
        clave("duracion_baja", Entero(0, 600000), "6000", "La de los de poca urgencia.", "0 = hasta cerrarlo.", &["duracion_baja = 3000"]),
        clave("duracion_critica", Entero(0, 600000), "6000", "La de los críticos.", "0 = hasta cerrarlo.", &["duracion_critica = 0"]),
        clave("formato_titulo", Texto, "{titulo}", "Qué dice el título.", "`{titulo}`, `{cuerpo}`, `{aplicacion}`, `{categoria}`, `{progreso}`, `{hora}`, `{cuantos}`.", &["formato_titulo = {aplicacion}: {titulo}"]),
        clave("formato_cuerpo", Texto, "{cuerpo}", "Qué dice debajo.", "Las mismas marcas; vacío = nada.", &["formato_cuerpo = {cuerpo} ({hora})"]),
        clave("columnas", Entero(8, 200), "44", "Letras por renglón.", "Para el ancho de fábrica; el `ancho` de `[avisos.caja]` lo fija.", &["columnas = 60"]),
        clave("renglones_cuerpo", Entero(0, 50), "6", "Renglones del cuerpo.", "Los demás se cortan.", &["renglones_cuerpo = 3"]),
        clave("iconos", SiNo, "si", "Mostrar el icono del aviso.", "Si lo trae.", &["iconos = no"]),
        clave("icono_lado", Opcion(&["izquierda", "derecha", "arriba"]), "izquierda", "Dónde va el icono.", "Respecto del texto.", &["icono_lado = derecha"]),
        clave("tamano_icono", Entero(8, 512), "32", "Lado del icono en puntos.", "Vale para todos.", &["tamano_icono = 64"]),
        clave("carpeta_iconos", Ruta, "", "Dónde buscar iconos por nombre.", "`NOMBRE.svg` o `NOMBRE.png`.", &["carpeta_iconos = ~/iconos"]),
        clave("barra", SiNo, "si", "Mostrar la barra de avance.", "Cuando el aviso trae progreso.", &["barra = no"]),
        clave("botones", SiNo, "si", "Mostrar los botones de sus acciones.", "Cuando trae acciones.", &["botones = no"]),
        clave("clic_izquierdo", Texto, "cerrar", "Al pulsar con el botón izquierdo.", CLIC, &["clic_izquierdo = accion"]),
        clave("clic_medio", Texto, "cerrar", "Con el del medio.", CLIC, &["clic_medio = cerrar_todo"]),
        clave("clic_derecho", Texto, "cerrar", "Con el derecho.", CLIC, &["clic_derecho = centro"]),
        clave("pausar_encima", SiNo, "no", "No vencer con el ratón encima.", "El tiempo se detiene.", &["pausar_encima = si"]),
        clave("contador_ocultos", SiNo, "no", "Decir cuántos esperan.", "Cuando hay más que `maximo`.", &["contador_ocultos = si"]),
        clave("historial", Entero(0, 500), "50", "Avisos cerrados que se guardan.", "Se ven en el centro.", &["historial = 0"]),
        clave("no_molestar", SiNo, "no", "Empezar sin mostrar avisos.", "Se guardan en el historial.", &["no_molestar = si"]),
        clave("criticos_pasan", SiNo, "si", "Los críticos se ven aun así.", "Con no molestar puesto.", &["criticos_pasan = no"]),
];

const URGENCIAS: &[&str] = &["baja", "normal", "critica"];

const C_REGLA: &[Clave] = con_texto![
    clave("aplicacion", Texto, "", "De qué programa.", "`*` vale por cualquier cosa.", &["aplicacion = navegador*"]),
    clave("titulo", Texto, "", "Con qué título.", "`*` vale por cualquier cosa.", &["titulo = *batería*"]),
    clave("cuerpo", Texto, "", "Con qué texto.", "`*` vale por cualquier cosa.", &["cuerpo = *error*"]),
    clave("categoria", Texto, "", "De qué categoría.", "`*` vale por cualquier cosa.", &["categoria = red*"]),
    clave("urgencia", Opcion(URGENCIAS), "", "Con qué urgencia llega.", "Vacío = cualquiera.", &["urgencia = critica"]),
    clave("activa", SiNo, "si", "La regla cuenta.", "Se cambia con `avisos regla NOMBRE no`.", &["activa = no"]),
    clave("mostrar", SiNo, "si", "Mostrarlo.", "Con `no`, solo va al historial.", &["mostrar = no"]),
    clave("guardar", SiNo, "si", "Guardarlo en el historial.", "Con `no`, se ve y se olvida.", &["guardar = no"]),
    clave("urgencia_nueva", Opcion(URGENCIAS), "", "Cambiarle la urgencia.", "Vacío = la suya.", &["urgencia_nueva = baja"]),
    clave("duracion", Entero(0, 600000), "", "Milisegundos a la vista.", "0 = hasta cerrarlo.", &["duracion = 0"]),
    clave("ejecutar", Texto, "", "Acción al llegar.", "Una acción del escritorio.", &["ejecutar = ejecutar sonar.sh"]),
];

const C_CENTRO: &[Clave] = con_lugar![
        "arriba_derecha", "0", "0", "foco",
        DIFUMINAR,
        clave("partes", Textos, "titulo, no_molestar, avisos, vaciar", "Lo que lleva, en orden.", "`titulo`, `no_molestar`, `avisos`, `vaciar` y cualquier `[parte.NOMBRE]` de los widgets (textos, botones, deslizadores, calendario…).", &["partes = titulo, volumen, avisos"]),
        clave("titulo", Texto, "Avisos", "Título.", "Puede quedar vacío.", &["titulo = Recientes"]),
        clave("texto_vacio", Texto, "No hay avisos", "Sin avisos.", "Puede quedar vacío.", &["texto_vacio = nada nuevo"]),
        clave("texto_vaciar", Texto, "Borrar todo", "El botón de vaciar.", "Puede quedar vacío.", &["texto_vaciar = limpiar"]),
        clave("texto_no_molestar", Texto, "No molestar", "El interruptor.", "Puede quedar vacío.", &["texto_no_molestar = silencio"]),
        clave("hora", Opcion(&["relativa", "hora", "no"]), "relativa", "La hora de cada aviso.", "`relativa`: hace cuánto.", &["hora = hora"]),
        clave("agrupar", SiNo, "no", "Juntar por programa.", "El programa una vez y sus avisos debajo.", &["agrupar = si"]),
        clave("maximo", Entero(1, 100), "8", "Avisos a la vista.", "Los demás se alcanzan con la rueda.", &["maximo = 20"]),
        clave("cerrar_fuera", SiNo, "si", "Cerrar al pulsar fuera.", "Con `no`, con Escape o su acción.", &["cerrar_fuera = no"]),
];

const C_INDICADOR: &[Clave] = con_lugar![
        "abajo", "0", "80", "foco",
        DIFUMINAR,
        clave("activo", SiNo, "no", "Mostrar el indicador.", "Al cambiar volumen, brillo y lo demás.", &["activo = si"]),
        clave("cuales", Lista(&["volumen", "silencio", "microfono", "brillo", "distribucion", "bloqueos"]), "volumen,silencio,microfono,brillo,distribucion,bloqueos", "Qué se indica.", "Cada uno se apaga quitándolo.", &["cuales = volumen,brillo"]),
        clave("duracion", Entero(100, 60000), "1500", "Milisegundos a la vista.", "Cada cambio vuelve a contar.", &["duracion = 800"]),
        clave("barra", SiNo, "si", "Barra con el valor.", "En volumen y brillo.", &["barra = no"]),
        clave("formato", Texto, "{nombre} {valor}", "Qué dice.", "`{nombre}` y `{valor}`.", &["formato = {valor}"]),
        clave("carpeta_iconos", Ruta, "", "Iconos.", "`volumen.svg`, `silencio.svg`, `microfono.svg`, `brillo.svg`, `distribucion.svg`, `mayus.svg`, `num.svg`.", &["carpeta_iconos = ~/iconos"]),
];

const C_CANDIDATAS: &[Clave] = con_lugar![
        "abajo", "0", "16", "principal",
        DIFUMINAR,
        clave("disposicion", Opcion(&["vertical", "horizontal"]), "vertical", "Una candidata por renglón o todas en uno.", "La del método de entrada.", &["disposicion = horizontal"]),
        clave("formato", Texto, "{metodo}  {preedicion}", "El renglón de arriba.", "Vacío = sin él.", &["formato = {preedicion}"]),
        clave("numeradas", SiNo, "si", "Numerar las candidatas.", "Como se eligen.", &["numeradas = no"]),
];

const C_BLOQUEO: &[Clave] = &[
    clave("marcas", SiNo, "no", "Entender marcas en el texto.", "`<b>negrita</b>` y las demás.", &["marcas = si"]),
    clave("ajustar", SiNo, "no", "Partir en renglones lo que no quepa.", "El texto largo baja de renglón.", &["ajustar = si"]),
    clave("renglones", Entero(0, 100), "0", "Renglones como mucho.", "0 = sin límite.", &["renglones = 3"]),
    clave("partes", Textos, "titulo, campo, mensaje", "Lo que se ve, de atrás hacia delante.", "Cada una es una `[bloqueo.NOMBRE]`; el campo de la contraseña se ve siempre. El fondo es `[bloqueo.fondo]`.", &["partes = reloj, fecha, campo, mensaje"]),
    clave("ver_detras", SiNo, "no", "Dejar ver lo de detrás.", "Con `si` y un fondo transparente se ve la sesión desenfocada.", &["ver_detras = si"]),
    clave("ocultar_puntero", SiNo, "no", "Esconder el puntero.", "Mientras está bloqueada.", &["ocultar_puntero = si"]),
    clave("duracion_fallo", Entero(0, 600000), "0", "Milisegundos que se ve el fallo.", "0 = hasta volver a escribir.", &["duracion_fallo = 2000"]),
    clave("clase", Opcion(&["texto", "imagen", "forma", "campo"]), "texto", "Qué es la parte.", "En `[bloqueo.NOMBRE]`.", &["clase = imagen"]),
    clave("texto", Texto, "", "Lo que dice.", "`{reloj}`, `{hora}`, `{hora12}`, `{minutos}`, `{segundos}`, `{fecha}`, `{fecha_larga}`, `{dia}`, `{persona}`, `{mensaje}`, `{intentos}`, `{puntos}`, `{distribucion}`, `{mayus}`, `{num}` y las variables de los widgets.", &["texto = {reloj}"]),
    clave("texto_vacio", Texto, "", "Lo que dice el campo vacío.", "Vacío = el de siempre.", &["texto_vacio = escriba la contraseña"]),
    clave("texto_comprobando", Texto, "", "Lo que dice mientras se comprueba.", "Vacío = el de siempre.", &["texto_comprobando = comprobando…"]),
    clave("texto_fallo", Texto, "", "Lo que dice tras fallar.", "Vacío = el de siempre.", &["texto_fallo = no ({intentos})"]),
    clave("punto", Texto, "•", "Lo que se ve por cada letra.", "Vacío = no se ve cuántas van.", &["punto = *"]),
    clave("imagen", Ruta, "", "La imagen.", "Con `clase = imagen`.", &["imagen = ~/foto.png"]),
    clave("lugar", Opcion(LUGARES), "arriba", "Dónde se ancla.", "En la pantalla.", &["lugar = centro"]),
    clave("x", Texto, "0", "Separación horizontal.", "Puntos o tanto por ciento.", &["x = 10%"]),
    clave("y", Texto, "0", "Separación vertical.", "Puntos o tanto por ciento.", &["y = 33.33%"]),
    clave("monitor", Texto, "todos", "En qué monitor.", "`todos`, `principal`, `foco` o su número.", &["monitor = principal"]),
    clave("visible", SiNo, "si", "La parte se ve.", "El campo se ve siempre.", &["visible = no"]),
];

const C_INACTIVIDAD: &[Clave] = &[
    clave("activa", SiNo, "si", "Contar la inactividad.", "Cada plazo es una `[inactividad.NOMBRE]`.", &["activa = no"]),
    clave("detenida_por", Lista(&["pantalla_completa", "captura"]), "pantalla_completa,captura", "Qué la detiene.", "Una ventana a pantalla completa o un programa con el ratón capturado; además `bloqueo inhibir si`.", &["detenida_por ="]),
    clave("segundos", Entero(0, 604800), "0", "Segundos sin tocar nada.", "0 = el plazo no cuenta.", &["segundos = 300"]),
    clave("al_cumplirse", Texto, "", "Qué se hace entonces.", "`bloquear`, `suspender`, `apagar`, `bloqueo atenuar 60`, `bloqueo apagar_pantalla`, `ejecutar ORDEN` o una acción.", &["al_cumplirse = bloquear"]),
    clave("al_volver", Texto, "", "Qué se hace al volver.", "El velo se quita solo.", &["al_volver = ejecutar reanudar.sh"]),
    clave("ignora_inhibidores", SiNo, "no", "Contar aunque algo la detenga.", "Solo este plazo.", &["ignora_inhibidores = si"]),
    clave("cuando", Opcion(&["siempre", "bloqueada", "abierta"]), "siempre", "Con la sesión cómo.", "Solo bloqueada, solo abierta o siempre.", &["cuando = bloqueada"]),
];

const ESTADOS: &[&str] = &["elegida", "encima", "apretado", "vacio"];
const URGENTES: &[&str] = &["baja", "critica", "encima", "apretado", "vacio"];
const DEL_CAMPO: &[&str] = &["vacio", "comprobando", "fallo", "mayus", "numerico", "encima"];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("lanzador", "El lanzador. Sus partes: ventana, titulo, pestanas, pestana, campo, lista, fila, renglon, icono, texto, detalle, vacio.", C_LANZADOR)
        .con_objetos().con_estados(ESTADOS).con_caja(),
    Seccion::nueva("lanzador_entrada", "Entradas propias del lanzador.", C_ENTRADA).con_objetos(),
    Seccion::nueva("lanzador_lista", "Listas propias del lanzador (`lanzador lista NOMBRE`).", C_LISTA).con_objetos(),
    Seccion::nueva("lanzador_tecla", "Teclas propias dentro del lanzador y del menú de salida.", C_TECLA).con_objetos(),
    Seccion::nueva("salida", "El menú de salida. Sus partes: ventana, titulo, lista, renglon, fila (cada botón, y por su nombre), icono, texto.", C_SALIDA)
        .con_objetos().con_estados(ESTADOS).con_caja(),
    Seccion::nueva("avisos", "Los avisos. Sus partes: pila, caja, titulo, cuerpo, icono, barra, botones, boton, ocultos.", C_AVISOS)
        .con_objetos().con_estados(URGENTES).con_caja(),
    Seccion::nueva("aviso_regla", "Reglas de avisos por programa y texto; sus claves de caja visten esos avisos.", C_REGLA)
        .con_objetos().con_estados(URGENTES).con_caja(),
    Seccion::nueva("centro", "El centro de avisos (`avisos centro`). Sus partes: ventana, titulo, no_molestar, grupo, caja, aplicacion, resumen, cuerpo, hora, vaciar, vacio.", C_CENTRO)
        .con_objetos().con_estados(URGENTES).con_caja(),
    Seccion::nueva("indicador", "El indicador en pantalla. Sus partes: ventana, icono, texto, barra.", C_INDICADOR)
        .con_objetos().con_estados(ESTADOS).con_caja(),
    Seccion::nueva("candidatas", "La ventana de candidatas del método de entrada. Sus partes: ventana, titulo, lista, opcion.", C_CANDIDATAS)
        .con_objetos().con_estados(ESTADOS).con_caja(),
    Seccion::nueva("bloqueo", "La pantalla de bloqueo. La contraseña la comprueba el sistema; aquí solo se ve.", C_BLOQUEO)
        .con_objetos().con_estados(DEL_CAMPO).con_caja(),
    Seccion::nueva("inactividad", "Qué pasa al dejar de usar la máquina con el escritorio abierto.", C_INACTIVIDAD).con_objetos(),
];

const ACCIONES: &[(&str, &str)] = &[
    ("lanzador NOMBRE", "abre el lanzador en ese modo (`programas`, `ventanas`, `ordenes`, `archivos`, `calculo`) o lo cierra con `cerrar`"),
    ("lanzador lista NOMBRE", "abre la lista propia `[lanzador_lista.NOMBRE]`"),
    ("salida", "abre el menú de salida"),
    ("salida NOMBRE", "hace lo de ese botón del menú de salida"),
    ("avisos cerrar", "cierra el aviso más nuevo"),
    ("avisos cerrar_todo", "cierra todos los avisos a la vista"),
    ("avisos accion", "hace la primera acción del aviso más nuevo"),
    ("avisos accion NUMERO", "hace esa acción del aviso más nuevo"),
    ("avisos recuperar", "vuelve a mostrar el último cerrado"),
    ("avisos centro", "abre o cierra el centro de avisos"),
    ("avisos borrar_historial", "olvida los avisos guardados"),
    ("avisos no_molestar", "pone o quita no molestar"),
    ("avisos no_molestar NOMBRE", "`si`, `no` o `alternar`"),
    ("avisos regla NOMBRE NOMBRE", "activa (`si`), desactiva (`no`) o alterna esa regla"),
    ("avisos enviar TEXTO", "muestra un aviso con ese texto"),
    ("bloqueo", "bloquea la sesión"),
    ("bloqueo atenuar NUMERO", "oscurece la pantalla ese tanto por ciento hasta que se use"),
    ("bloqueo apagar_pantalla", "pone la pantalla en negro hasta que se use"),
    ("bloqueo inhibir NOMBRE", "detiene (`si`), reanuda (`no`) o alterna la cuenta de inactividad"),
    ("indicador NOMBRE", "muestra el indicador de `volumen`, `silencio`, `microfono`, `brillo`, `distribucion` o `bloqueos`"),
    ("indicador NOMBRE NUMERO", "muestra un indicador con ese valor"),
];

pub const TEMAS: &[Tema] = &[
    Tema::nuevo("paneles.txt", "El lanzador, los menús, los avisos y el bloqueo.", true, SECCIONES).con_acciones(ACCIONES),
];
