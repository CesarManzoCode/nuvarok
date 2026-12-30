//! Las barras y sus módulos.

use super::{Seccion, Tema, Tipo::*, clave};

const C_BARRA: &[super::Clave] = &[
    clave("activa", SiNo, "si", "Si la barra se muestra.",
        "Con `no` la barra no existe: no pide datos ni reserva sitio.", &["activa = no"]),
    clave("lado", Opcion(&["arriba", "abajo", "izquierda", "derecha", "no"]), "arriba", "A qué orilla se pega.",
        "La barra `principal` viene de fábrica; `no` la quita. Cada `[barra.NOMBRE]` que se escriba es otra.", &["lado = abajo"]),
    clave("grosor", Entero(16, 256), "32", "Grosor de la barra, en puntos.",
        "El alto si está arriba o abajo; el ancho si está a un lado.", &["grosor = 28"]),
    clave("largo", Texto, "completo", "Cuánto mide a lo largo.",
        "`completo` (toda la pantalla), `contenido` (lo que ocupen sus módulos), un número de puntos o un porcentaje como `60%`.",
        &["largo = contenido", "largo = 80%"]),
    clave("alineacion", Opcion(&["inicio", "centro", "fin"]), "centro", "Dónde va si no ocupa toda la orilla.",
        "Sin efecto con `largo = completo`.", &["alineacion = inicio"]),
    clave("monitor", Texto, "principal", "En qué pantalla.",
        "`principal`, `todos` o el número de la pantalla (1 es la principal).", &["monitor = todos", "monitor = 2"]),
    clave("nivel", Opcion(&["fondo", "abajo", "arriba", "encima"]), "arriba", "Delante o detrás de las ventanas.",
        "`arriba` la tapa una ventana a pantalla completa; `encima` queda sobre todo.", &["nivel = encima"]),
    clave("reservar", SiNo, "si", "Apartar su sitio para que las ventanas no la tapen.",
        "Con `no`, las ventanas pasan por debajo.", &["reservar = no"]),
    clave("modo", Opcion(&["normal", "oculta", "invisible", "superpuesta"]), "normal", "Cómo se presenta.",
        "`normal`; `oculta`: asoma al llevar el ratón a la orilla; `invisible`: no se ve ni se pulsa; `superpuesta`: encima de todo y sin atender el ratón.",
        &["modo = oculta"]),
    clave("ocultar", Opcion(&["no", "sola", "ventanas"]), "no", "Cuándo se esconde.",
        "`sola`: siempre que el ratón no esté en ella; `ventanas`: cuando el espacio a la vista tiene ventanas.", &["ocultar = sola"]),
    clave("ocultar_ms", Entero(0, 60000), "500", "Cuánto espera antes de esconderse.",
        "En milisegundos, desde que el ratón sale de ella.", &["ocultar_ms = 1000"]),
    clave("separacion", Entero(0, 256), "2", "Espacio entre módulos.", "En puntos.", &["separacion = 8"]),
    clave("inicio", Textos, "programas, espacios", "Módulos del principio (izquierda o arriba).",
        "Nombres de `[modulo.NOMBRE]` en orden; el nombre de un tipo vale sin declararlo.", &["inicio = programas, espacios, ventanas"]),
    clave("centro", Textos, "titulo", "Módulos del centro.", "Como `inicio`.", &["centro = reloj"]),
    clave("fin", Textos, "super, bluetooth, estado, reloj, wifi, movil, salir", "Módulos del final (derecha o abajo).",
        "Como `inicio`.", &["fin = sonido, bateria, reloj"]),
    clave("partes", Lista(&["espacios", "titulo", "estado", "reloj"]), "espacios,titulo,estado,reloj", "Cuáles de las partes de siempre se muestran.",
        "Quita de la barra los módulos `espacios`, `titulo`, `estado` o `reloj` que no estén en la lista.", &["partes = espacios,reloj"]),
];

/// Los tipos de módulo.
pub const TIPOS_DE_MODULO: &[&str] = &[
    "programas", "salir", "boton", "espacios", "titulo", "ventanas", "modo", "reloj", "estado", "procesador", "memoria",
    "carga", "disco", "temperatura", "bateria", "brillo", "sonido", "microfono", "red", "wifi", "movil", "bluetooth",
    "teclado", "luz_teclado", "bloqueos", "usuario", "encendido", "perfil", "no_suspender", "privacidad", "super", "avisos", "grupo",
    "imagen", "separador", "grafica", "propio",
];

const C_MODULO: &[super::Clave] = &[
    clave("tipo", Texto, "", "Qué módulo es.",
        "Uno de: programas, salir, boton, espacios, titulo, ventanas, modo, reloj, estado, procesador, memoria, carga, disco, temperatura, bateria, brillo, sonido, microfono, red, wifi, movil, bluetooth, teclado, luz_teclado, bloqueos, usuario, encendido, perfil, no_suspender, privacidad, super, avisos, grupo, imagen, separador, grafica, propio. Sin escribir, el nombre del módulo (sin las cifras del final).",
        &["tipo = reloj"]),
    clave("formato", Texto, "", "Qué escribe.",
        "Texto con marcadores entre llaves (`{uso}`, `{porcentaje}`, `{icono}`…); `{uso:>3}` alinea a la derecha en 3, `<` a la izquierda y `^` al centro. Sin escribir, el de su tipo. Cada estado puede tener el suyo.",
        &["formato = cpu {uso}%", "formato = {hora:>2}:{minuto}"]),
    clave("formato_alterno", Texto, "", "El otro formato.", "Se cambia con la acción `modulo alternar NOMBRE`.", &["formato_alterno = {dia}/{mes}/{anio}"]),
    clave("icono", Texto, "", "Lo que vale `{icono}`.", "Cada estado puede tener el suyo.", &["icono = ♪"]),
    clave("iconos", Textos, "", "Iconos por nivel.", "De menor a mayor; `{icono}` toma el que toque según el porcentaje.", &["iconos = ▁, ▄, █"]),
    clave("umbrales", Textos, "", "Estados según el valor.",
        "`estado:número`: desde ese valor se pone el estado (en batería, hasta ese valor). Estados: baja, media, alta, aviso, critica.",
        &["umbrales = aviso:70, critica:90"]),
    clave("largo_minimo", Entero(0, 512), "0", "Mínimo de caracteres.", "Se rellena con espacios.", &["largo_minimo = 5"]),
    clave("largo_maximo", Entero(0, 1024), "0", "Máximo de caracteres (0 = sin tope).", "Lo que sobra se corta con `…`.", &["largo_maximo = 60"]),
    clave("giro", Opcion(&["0", "90", "180", "270"]), "0", "Giro del texto, en grados.", "Para barras a un lado.", &["giro = 90"]),
    clave("emergente", SiNo, "no", "Mostrar el texto emergente al dejar el ratón encima.", "Con `no` no sale.", &["emergente = si"]),
    clave("emergente_formato", Texto, "", "El texto emergente.", "Con los mismos marcadores; `\\n` parte el renglón.", &["emergente_formato = {usada} de {total}"]),
    clave("menu", Textos, "", "Menú del módulo.",
        "Entradas `Texto=acción` separadas por comas. Se abre con el clic derecho (o `modulo menu NOMBRE`).",
        &["menu = Bloquear=bloquear, Salir=salir"]),
    clave("al_clic", Accion, "", "Al pulsar.", "Sin escribir, lo propio del módulo; `nada` lo quita.", &["al_clic = abrir monitor"]),
    clave("al_doble_clic", Accion, "", "Al pulsar dos veces.", "", &["al_doble_clic = abrir archivos"]),
    clave("al_clic_derecho", Accion, "", "Al pulsar con el botón derecho.", "", &["al_clic_derecho = modulo menu reloj"]),
    clave("al_clic_medio", Accion, "", "Al pulsar con el botón del medio.", "", &["al_clic_medio = cerrar"]),
    clave("al_atras", Accion, "", "Al pulsar el botón lateral de atrás.", "", &["al_atras = siguiente"]),
    clave("al_adelante", Accion, "", "Al pulsar el botón lateral de adelante.", "", &["al_adelante = siguiente"]),
    clave("al_rueda_arriba", Accion, "", "Al girar la rueda hacia arriba.", "Sin escribir, lo propio del módulo.", &["al_rueda_arriba = modulo mas brillo"]),
    clave("al_rueda_abajo", Accion, "", "Al girar la rueda hacia abajo.", "", &["al_rueda_abajo = modulo menos brillo"]),
    clave("al_encima", Accion, "", "Al pasar el ratón por encima.", "", &["al_encima = modulo emergente reloj"]),
    clave("paso", Entero(1, 50), "5", "Cuánto cambia cada paso de rueda.", "En volumen y brillo, en puntos de porcentaje.", &["paso = 2"]),
    clave("intervalo", Entero(0, 86400), "0", "Cada cuántos segundos se actualiza (0 = lo de su tipo).", "", &["intervalo = 10"]),
    clave("deslizador", SiNo, "no", "Mostrar un deslizador en la barra.", "En volumen, micrófono y brillo.", &["deslizador = si"]),
    clave("indicador", Opcion(&["no", "horizontal", "vertical", "circular"]), "no", "Barra de progreso junto al texto.", "Para lo que es un porcentaje.", &["indicador = circular"]),
    clave("cuantos", Entero(1, 9), "9", "Cuántos espacios de trabajo hay.", "Solo en `espacios`. Cada espacio tiene sus propias ventanas.", &["cuantos = 4"]),
    clave("nombres", Textos, "", "Rótulo de cada espacio, en orden.", "Solo en `espacios`; `{nombre}` e `{indice}` en el formato.", &["nombres = web, código, música"]),
    clave("mostrar", Opcion(&["todos", "ocupados"]), "todos", "Qué espacios se ven.", "`ocupados`: los que tienen ventanas y el actual.", &["mostrar = ocupados"]),
    clave("persistentes", Textos, "", "Espacios que se ven siempre.", "Números, con `mostrar = ocupados`.", &["persistentes = 1, 2, 3"]),
    clave("por_ventana", Textos, "", "Icono de cada ventana en su espacio.",
        "`parte del título=icono`; lo que no coincide usa el icono de `*=…`. `{ventanas}` en el formato los junta.",
        &["por_ventana = navegador=W, terminal=T, *=•"]),
    clave("arrastrar", SiNo, "si", "Mover una ventana de espacio arrastrándola.", "Se arrastra de la lista de ventanas a un espacio.", &["arrastrar = no"]),
    clave("zonas", Textos, "", "Zonas del reloj.",
        "`-06:00 México`; la rueda o `modulo mas` pasa a la siguiente. Sin escribir, la de `hora.zona`.", &["zonas = -06:00 México, +01:00 Madrid"]),
    clave("semana_empieza", Opcion(&["lunes", "domingo"]), "lunes", "Primer día en el calendario.", "", &["semana_empieza = domingo"]),
    clave("ruta", Ruta, "", "Ruta del volumen (disco) o de la imagen.", "En `disco`, el punto de montaje; en `imagen`, el archivo.", &["ruta = /"]),
    clave("dato", Opcion(&["procesador", "memoria", "temperatura", "bajada", "subida", "bateria"]), "procesador", "Qué dibuja la gráfica.", "", &["dato = memoria"]),
    clave("grafica", Opcion(&["linea", "area", "barras"]), "linea", "Cómo se dibuja la gráfica.", "", &["grafica = area"]),
    clave("puntos", Entero(8, 240), "60", "Cuántos valores guarda la gráfica.", "", &["puntos = 30"]),
    clave("modulos", Textos, "", "Los módulos del grupo.", "Nombres, en orden.", &["modulos = procesador, memoria, temperatura"]),
    clave("cajon", SiNo, "no", "El grupo se abre y se cierra.", "Con `si` solo se ve el primero hasta que el ratón pasa por encima.", &["cajon = si"]),
    clave("expandir", SiNo, "no", "Ocupar el sitio que sobre en su zona.", "", &["expandir = si"]),
    clave("invertir_rueda", SiNo, "no", "Invertir el sentido de la rueda sobre el módulo.", "", &["invertir_rueda = si"]),
    clave("sensor", Texto, "", "Qué sensor de temperatura.", "Parte de su nombre; sin escribir, el más caliente.", &["sensor = cpu"]),
    clave("interfaz", Texto, "", "Qué interfaz de red.", "Su nombre; sin escribir, la que tiene la salida.", &["interfaz = eth0"]),
    clave("orden", Texto, "", "La orden del módulo propio.", "Del intérprete o de Linux; corre sin ventana.", &["orden = fecha"]),
    clave("ejecucion", Opcion(&["intervalo", "continua", "senal"]), "intervalo", "Cuándo corre la orden.",
        "`intervalo`: cada `intervalo` segundos (0 = una vez); `continua`: una sola vez y cada renglón es un valor; `senal`: con `modulo senal N`.",
        &["ejecucion = continua"]),
    clave("senal", Entero(0, 64), "0", "Número de señal que lo actualiza.", "Con `modulo senal N`.", &["senal = 8"]),
    clave("salida", Opcion(&["texto", "json"]), "texto", "Qué escribe la orden.",
        "`texto`: el primer renglón es el texto, el segundo el emergente y el tercero el estado; `json`: un objeto con `texto`, `emergente`, `estado` y `porcentaje` (o `text`, `tooltip`, `class`, `percentage`).",
        &["salida = json"]),
];

const ESTADOS_MODULO: &[&str] = &[
    "encima", "apretado", "activo", "ocupado", "vacio", "urgente", "alterno", "apagado", "silencio", "cargando",
    "enchufado", "llena", "conectado", "desconectado", "bloqueado", "abierto", "baja", "media", "alta", "aviso", "critica",
];

const SECCIONES: &[Seccion] = &[
    Seccion::nueva("barra", "Las barras: tantas como `[barra.NOMBRE]` se escriban, además de `principal`.", C_BARRA)
        .con_objetos()
        .con_estados(&["encima"])
        .con_caja()
        .con_fabrica(&[
            ("fondo", "#1a1b26d8"),
            ("color", "=colores.texto"),
            ("relleno", "0 4"),
            (".principal.lado", "=barra.lado"),
            (".principal.grosor", "=barra.grosor"),
            (".principal.partes", "=barra.partes"),
        ]),
    Seccion::nueva("zona", "Las tres zonas de una barra: `[zona.inicio]`, `[zona.centro]` y `[zona.fin]`.", &[
        clave("separacion", Entero(0, 256), "", "Espacio entre sus módulos.", "Sin escribir, la de la barra.", &["separacion = 8"]),
    ])
    .con_objetos()
    .con_estados(&["encima"])
    .con_caja()
    .con_fabrica(&[(".fin.separacion", "8")]),
    Seccion::nueva("modulo", "Los módulos de las barras.", C_MODULO)
        .con_objetos()
        .con_estados(ESTADOS_MODULO)
        .con_caja()
        .con_fabrica(&[
            ("relleno", "0 6"),
            ("margen", "3 0"),
            ("alinear", "centro"),
            (":activo.fondo", "=colores.realce"),
            (".espacios.cuantos", "=modulo.cuantos"),
            (".espacios.relleno", "0"),
            (".programas.color", "=colores.acento"),
            (".salir.color", "=colores.error"),
            (".estado.color", "=colores.tenue"),
            (".programas.ancho_minimo", "30"),
            (".wifi.ancho_minimo", "30"),
            (".reloj.al_clic", "nada"),
            (".super.radio", "6"),
            (".super.fondo", "=colores.acento"),
            (".super.color", "=colores.fondo"),
        ]),
    Seccion::nueva("pieza", "Las piezas de un módulo: `[pieza.espacio]`, `[pieza.ventana]`, `[pieza.dia]`, `[pieza.entrada]`, `[pieza.emergente]` y `[pieza.progreso]`.", &[])
        .con_objetos()
        .con_estados(&["encima", "apretado", "activo", "ocupado", "vacio", "urgente", "hoy", "otro_mes", "arrastrando"])
        .con_caja()
        .con_fabrica(&[
            (".espacio.relleno", "0 6"),
            (".espacio.alinear", "centro"),
            (".espacio.ancho_minimo", "26"),
            (".espacio.radio", "6"),
            (".espacio:activo.fondo", "=colores.acento"),
            (".espacio:activo.color", "=colores.fondo"),
            (".espacio:vacio.color", "=colores.tenue"),
            (".espacio:urgente.fondo", "=colores.error"),
            (".ventana.relleno", "0 6"),
            (".ventana.radio", "4"),
            (".ventana.ancho_maximo", "200"),
            (".ventana:activo.fondo", "=colores.realce"),
            (".dia.relleno", "2 4"),
            (".dia.alinear", "derecha"),
            (".dia:hoy.fondo", "=colores.acento"),
            (".dia:hoy.color", "=colores.fondo"),
            (".dia:otro_mes.color", "=colores.tenue"),
            (".entrada.relleno", "4 10"),
            (".entrada:encima.fondo", "=colores.realce"),
            (".emergente.fondo", "=colores.fondo"),
            (".emergente.color", "=colores.texto"),
            (".emergente.borde", "1"),
            (".emergente.borde_color", "=colores.realce"),
            (".emergente.radio", "6"),
            (".emergente.relleno", "6 8"),
        ]),
];

pub const TEMAS: &[Tema] = &[Tema::nuevo("barra.txt", "Las barras y sus módulos.", true, SECCIONES)
    .con_alias(&[
        ("escritorio.barra", "barra.principal.lado"),
        ("escritorio.barra_alto", "barra.principal.grosor"),
        ("escritorio.barra_partes", "barra.principal.partes"),
        ("escritorio.espacios", "modulo.espacios.cuantos"),
    ])
    .con_acciones(&[
        ("barra mostrar NOMBRE", "muestra la barra"),
        ("barra ocultar NOMBRE", "esconde la barra"),
        ("barra alternar NOMBRE", "muestra o esconde la barra"),
        ("barra alternar", "muestra o esconde todas las barras"),
        ("barra modo NOMBRE NOMBRE", "cambia el modo: normal, oculta, invisible o superpuesta"),
        ("modulo alternar NOMBRE", "cambia al formato alterno"),
        ("modulo menu NOMBRE", "abre el menú del módulo"),
        ("modulo emergente NOMBRE", "abre su texto emergente, calendario o deslizador"),
        ("modulo mas NOMBRE", "sube lo que el módulo controle"),
        ("modulo menos NOMBRE", "baja lo que el módulo controle"),
        ("modulo conmutar NOMBRE", "enciende o apaga lo que el módulo controle"),
        ("modulo actualizar NOMBRE", "vuelve a pedir su dato"),
        ("modulo senal NUMERO", "actualiza los módulos propios que esperan esa señal"),
        ("modulo poner NOMBRE TEXTO", "pone el texto de un módulo"),
        ("nada", "no hacer nada"),
    ])];
