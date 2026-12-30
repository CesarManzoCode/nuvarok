//! Los temas de la máquina: viven en `/sistema/configuracion/`.

use super::{Clave, Seccion, Tema, Tipo::*, clave};

const ENTRADA: &str = "la próxima vez que alguien entre";
const ESCRITORIO: &str = "al momento si el escritorio está abierto";

const C_SISTEMA: &[Clave] = &[
    clave("nombre", NombreMaquina, "nuvarok", "Nombre de esta máquina.",
        "El nombre con que la máquina se presenta a la persona (en el indicador de la consola y al preguntar el estado) y en la red.",
        &["nombre = taller"]),
    clave("personalidad", Opcion(&["linux", "ninguna"]), "linux", "Personalidad de la máquina: qué programas, además de los de Nuvarok, puede correr.",
        "Con `linux` corren los programas de Linux y se pueden instalar sus gestores de paquetes. Con `ninguna` la máquina es solo Nuvarok: nada de Linux se carga, se busca ni se ofrece; lo que hubiera descargado se queda en el disco, y vuelve al elegir `linux`.",
        &["personalidad = ninguna"]).cuando("en lo que se abra después"),
    clave("entrada_automatica", Persona, "", "Cuenta que entra sola al arrancar, sin contraseña; vacío = preguntar.",
        "Si tiene el nombre de una cuenta, al encender se abre su sesión sin preguntar nombre ni contraseña: cualquiera que encienda la máquina queda dentro. Vacío es lo normal: se pregunta quién es.",
        &["entrada_automatica = ana", "entrada_automatica ="]).cuando("en el siguiente arranque"),
    clave("escritorio_al_entrar", SiNo, "no", "Abrir el escritorio gráfico al entrar.",
        "Con `no`, al entrar queda la consola de texto y el escritorio se abre escribiendo `escritorio`. Con `si`, se abre solo; al salir de él vuelve la consola.",
        &["escritorio_al_entrar = si"]).cuando(ENTRADA),
    clave("bloquear_tras", Entero(0, 1440), "0", "Minutos sin usar la máquina antes de bloquear la sesión (0 = nunca).",
        "Se desbloquea con la contraseña de quien tiene la sesión. Sin instalación no hay contraseña y no se bloquea.",
        &["bloquear_tras = 10"]),
    clave("bloquear_al_suspender", SiNo, "si", "Bloquear la sesión al suspender.",
        "Con `si`, al volver se pide la contraseña.",
        &["bloquear_al_suspender = no"]),
    clave("al_entrar", Texto, "", "Órdenes del intérprete que se ejecutan al entrar, separadas por `;`.",
        "Cada orden se ejecuta como si la persona la escribiera en la consola al entrar, en el orden dado. Vacío = nada.",
        &["al_entrar = hora; red", "al_entrar ="]).cuando(ENTRADA),
];

const C_MEMORIA: &[Clave] = &[
    clave("respaldo", SiNo, "no", "Usar espacio de respaldo cuando falte memoria.",
        "Con `si`, lo que la memoria no alcance a guardar puede pasar a un respaldo, que es más lento. Con `no`, al llenarse la memoria las peticiones de más fallan.",
        &["respaldo = si"]),
];

const C_MEDICION: &[Clave] = &[
    clave("activa", SiNo, "no", "Medir la velocidad de todo lo que hace la máquina.",
        "Con `si`, se anota en qué se va el tiempo: el procesador, los discos, los programas y cada cuadro del escritorio. Se enciende y se apaga al momento; al apagarla, o al apagar la máquina, se guarda lo último. Si queda en `si`, el siguiente arranque se mide desde el principio. Se guarda en `/sistema/mediciones`; sin instalación, en la memoria USB de arranque.",
        &["activa = si"]),
    clave("limite_mb", Entero(32, 65536), "1024", "Megabytes que ocupan las mediciones guardadas, como mucho.",
        "Lo nuevo no reemplaza lo anterior: se va sumando, y al llegar a este tamaño se borra lo más viejo.",
        &["limite_mb = 4096"]),
];

const C_CUENTAS: &[Clave] = &[
    clave("intentos", Entero(1, 100), "5", "Contraseñas mal escritas antes de tener que esperar.",
        "Tras estos fallos seguidos desde el mismo lugar hay que esperar para volver a probar.",
        &["intentos = 3"]),
    clave("espera_segundos", Entero(0, 3600), "10", "Espera tras agotar los intentos.",
        "Segundos de la primera espera; con más fallos crece.",
        &["espera_segundos = 30"]),
    clave("largo_minimo", Entero(1, 128), "8", "Largo mínimo de una contraseña, en bytes.",
        "Las contraseñas que ya existen no cambian.",
        &["largo_minimo = 12"]).cuando("en la siguiente contraseña que se ponga"),
];

const C_LINUX: &[Clave] = &[
    clave("distribucion", Texto, "", "Distribución de Linux que se usa primero.",
        "Al escribir una orden que Nuvarok no tiene, se busca primero en esta distribución (arch, debian o fedora) y después en las demás instaladas. Vacío = la primera que se instaló.",
        &["distribucion = arch", "distribucion ="]),
];

const C_ANCLA: &[Clave] = &[
    clave("discos", SiNo, "si", "Proteger escribir en discos en crudo (particiones, formatos, montajes).",
        "Con `si`, particionar, formatear o montar un volumen con escritura pide super sudo: es lo que puede borrar discos enteros. Con `no`, cualquier sesión puede.",
        &["discos = no"]).cuando("al momento, una vez aprobado"),
    clave("sistema", SiNo, "si", "Proteger lo del sistema y lo de otras personas.",
        "Con `si`, escribir en /sistema o en los archivos de otra persona pide super sudo, y también lo pide cambiar las claves protegidas de este archivo.",
        &["sistema = si"]).cuando("al momento, una vez aprobado"),
    clave("arranque", SiNo, "si", "Proteger lo que hace arrancar la máquina.",
        "Con `si`, tocar la partición de arranque o las variables de UEFI pide super sudo: un error ahí deja la máquina sin arrancar.",
        &["arranque = si"]).cuando("al momento, una vez aprobado"),
    clave("aparatos", SiNo, "si", "Proteger el acceso directo a los aparatos.",
        "Con `si`, que un programa hable directamente con el hardware (PCI, puertos, memoria física) pide super sudo, y también fijar el ventilador, el consumo o los relojes de una gráfica (`grafica.*`).",
        &["aparatos = si"]).cuando("al momento, una vez aprobado"),
    clave("cuentas", SiNo, "si", "Proteger las cuentas de otras personas.",
        "Con `si`, crear, borrar o cambiar la cuenta de otra persona pide super sudo.",
        &["cuentas = si"]).cuando("al momento, una vez aprobado"),
    clave("base", SiNo, "si", "Proteger las protecciones del propio núcleo.",
        "Con `si`, desactivar para un programa las protecciones de memoria y procesador del núcleo pide super sudo.",
        &["base = si"]).cuando("al momento, una vez aprobado"),
    clave("gestores", SiNo, "si", "Proteger tener más de un gestor de paquetes.",
        "Con `si`, instalar una distribución de Linux cuando ya hay otra pide super sudo: varios gestores a la vez pueden confundir de dónde salió cada programa. La primera es libre.",
        &["gestores = si"]).cuando("al momento, una vez aprobado"),
    clave("minutos", Entero(0, 1440), "15", "Minutos que dura un super sudo levantado (0 = hasta cerrar la sesión).",
        "Tras escribir el super sudo, lo protegido queda abierto este tiempo y después se cierra solo. Con 0 dura hasta cerrar la sesión.",
        &["minutos = 5", "minutos = 0"]).cuando("en el siguiente super sudo"),
    clave("aviso", SiNo, "si", "Avisar mientras haya protecciones levantadas.",
        "Con `si`, la barra del escritorio y el indicador del intérprete dicen `super` mientras la sesión tenga el super sudo levantado, para no olvidarlo abierto.",
        &["aviso = no"]),
];

const C_RED: &[Clave] = &[
    clave("direccion", Direccion, "automatica", "Dirección de la máquina en la red.",
        "`automatica` la pide a la red (DHCP). Una dirección fija lleva el prefijo de la máscara (/24 = 255.255.255.0) y suele necesitar también `puerta` y `dns`.",
        &["direccion = 192.168.1.5/24", "direccion = automatica"]),
    clave("puerta", Ip, "", "Puerta de enlace con dirección fija.",
        "La dirección del aparato que saca a Internet (normalmente el módem). Solo se usa con `direccion` fija.",
        &["puerta = 192.168.1.1", "puerta ="]),
    clave("dns", Ips, "", "Servidores de nombres (DNS).",
        "Quién traduce nombres como ejemplo.org a direcciones. Vacío = los que dé la red.",
        &["dns = 1.1.1.1, 8.8.8.8", "dns ="]),
    clave("reenvio", SiNo, "no", "Reenviar paquetes de otras máquinas.",
        "Con `si`, esta máquina pasa tráfico de una red a otra (hace de enrutador). Casi siempre `no`.",
        &["reenvio = si"]),
];

const C_RADIOS: &[Clave] = &[
    clave("avion", SiNo, "no", "Modo avión: apaga Wi-Fi, Bluetooth y los datos móviles.",
        "Lo cambia la tecla de avión; se recuerda al reiniciar.",
        &["avion = si"]),
    clave("avion_antes", Texto, "", "Cómo estaban los radios antes del modo avión; lo escribe la tecla.",
        "Con esto se reponen al quitarlo.",
        &["avion_antes = wifi.encendido=si"]),
];

const C_MODEM: &[Clave] = &[
    clave("encendido", Opcion(&["como_quedo", "si", "no"]), "como_quedo", "La radio celular al arrancar.",
        "`como_quedo` la deja como se haya dejado la última vez. El PIN no va en este archivo: se da con la orden `modem` o la ventana de datos móviles.",
        &["encendido = no"]),
    clave("itinerancia", Opcion(&["como_quedo", "si", "no"]), "como_quedo", "Datos fuera de la red propia.",
        "Con `no`, fuera de la red del operador no se conectan los datos.",
        &["itinerancia = si"]),
    clave("operador", Texto, "", "Operador al que registrarse.",
        "Su MCCMNC, o `auto`. Vacío deja el que se haya puesto.",
        &["operador = auto", "operador ="]),
    clave("apn", Texto, "", "APN con el que conectar los datos al arrancar.",
        "Vacío no conecta nada por sí solo.",
        &["apn = internet", "apn ="]),
];

const C_WIFI: &[Clave] = &[
    clave("encendido", Opcion(&["como_quedo", "si", "no"]), "como_quedo", "La radio Wi-Fi al arrancar.",
        "`como_quedo` deja la radio como se haya dejado la última vez; `si` o `no` mandan al arrancar y al cambiarlo. Las redes y sus contraseñas no van en este archivo: se manejan con la orden `wifi` o la ventana de Wi-Fi.",
        &["encendido = no", "encendido = como_quedo"]),
    clave("pais", Texto, "", "País, que decide canales y potencia.",
        "Dos letras, como MX. Vacío deja el que se haya puesto o lo deduce de los puntos de acceso cercanos.",
        &["pais = MX", "pais ="]),
    clave("ahorro", Opcion(&["como_quedo", "apagado", "normal", "maximo"]), "como_quedo", "Ahorro de energía de la radio.",
        "`maximo` gasta menos y tarda más en contestar.",
        &["ahorro = apagado"]),
    clave("despertar", Opcion(&["como_quedo", "si", "no"]), "como_quedo", "Despertar el equipo por la red Wi-Fi.",
        "Con `si`, el equipo suspendido sigue unido a la red y lo despierta un paquete mágico, en las tarjetas que saben. De fábrica no lo hace.",
        &["despertar = si"]),
    clave("mac_aleatoria", SiNo, "no", "Dirección MAC al azar en las redes nuevas.",
        "Con `si`, lo que se guarde desde ahora usa una dirección inventada, siempre la misma para cada red, en vez de la de fábrica. Cada red puede cambiarlo.",
        &["mac_aleatoria = si"]),
];

const C_BLUETOOTH: &[Clave] = &[
    clave("encendido", SiNo, "si", "Usar el adaptador Bluetooth.",
        "Con `no`, el chip se suelta y queda apagado.",
        &["encendido = no"]),
    clave("nombre", Texto, "", "Nombre con que la máquina se presenta por Bluetooth.",
        "Vacío usa el de `sistema.nombre`.",
        &["nombre = Escritorio de casa"]),
    clave("visible", SiNo, "no", "Que otros aparatos la encuentren y se emparejen.",
        "Con `no` solo vuelven a conectarse los ya emparejados.",
        &["visible = si"]),
];

const C_ENERGIA: &[Clave] = &[
    clave("perfil", Opcion(&["ahorro", "equilibrado", "rendimiento"]), "equilibrado", "Perfil de consumo del procesador.",
        "`ahorro` gasta y calienta menos, `rendimiento` mantiene el procesador rápido, `equilibrado` sube solo cuando hace falta.",
        &["perfil = rendimiento"]),
    clave("suspender_minutos", Entero(0, 1440), "0", "Minutos sin usar la máquina antes de suspender (0 = nunca).",
        "Tras este tiempo sin teclado ni ratón la máquina se suspende: se apaga casi todo y vuelve donde estaba al despertarla.",
        &["suspender_minutos = 30"]),
    clave("boton_encendido", Opcion(&["apagar", "suspender", "hibernar", "reiniciar", "nada"]), "apagar", "Qué hace el botón de encendido.",
        "Lo que pasa al pulsar una vez el botón físico de encendido con la máquina andando.",
        &["boton_encendido = suspender"]),
];

const C_HORA: &[Clave] = &[
    clave("zona", Zona, "-06:00", "Zona horaria, como diferencia con UTC.",
        "La hora que se muestra es la universal (UTC) más esta diferencia. El centro de México es -06:00; la España peninsular +01:00 (+02:00 en verano).",
        &["zona = -06:00", "zona = +01:00"]),
    clave("servidores", Servidores, "", "Servidores de hora; vacío = los de fábrica.",
        "De dónde se toma la hora exacta por la red (NTP).",
        &["servidores = pool.ntp.org, time.cloudflare.com", "servidores ="]),
    clave("sincronizar", SiNo, "si", "Poner el reloj en hora por la red.",
        "Con `no`, el reloj sigue el de la máquina y no se consulta ningún servidor.",
        &["sincronizar = no"]),
];

const C_PANTALLA: &[Clave] = &[
    clave("modo", Modo, "automatico", "Resolución y frecuencia del monitor.",
        "`automatico` usa lo que el monitor prefiere. Un modo que el monitor no admite no se pone y queda el anterior.",
        &["modo = 1920x1080@60", "modo = automatico"]),
    clave("brillo", Entero(10, 100), "100", "Brillo, en porcentaje.",
        "Oscurece la imagen; 100 es sin cambios.",
        &["brillo = 70"]),
    clave("gama", Entero(50, 250), "100", "Gama, en centésimas (100 = sin cambios).",
        "Aclara (más de 100) u oscurece (menos de 100) los tonos medios sin cambiar el blanco ni el negro.",
        &["gama = 120"]),
    clave("principal", Elegido("automatico"), "automatico", "El monitor principal, si hay varios.",
        "En él van la barra, los avisos y la consola. `automatico` deja el que ya mostraba imagen al encender. El nombre lo da la orden `pantallas`.",
        &["principal = HDMI-1", "principal = automatico"]),
    clave("monitores", Monitores, "", "Cómo va cada monitor, si hay varios.",
        "Lo que no se diga queda de fábrica: encendido, en el modo que prefiera, a la derecha del anterior, sin escala ni giro. Para el principal, `modo` va antes que `pantalla.modo` y `lugar` no se usa: los demás se colocan alrededor de él. Si dos gráficas tienen un monitor con el mismo nombre, se escribe `aparato/NOMBRE`.",
        &["monitores = HDMI-2 lugar=izquierda escala=150", "monitores = DP-1 modo=2560x1440@144 variable=si, HDMI-2 giro=90 lugar=arriba", "monitores = HDMI-2 apagado=si"]),
    clave("grafica", Elegido("automatica"), "automatica", "La gráfica principal, si hay varias.",
        "Es la que dibuja y la que tiene el monitor principal. `automatica` deja la que ya mostraba imagen al encender. El nombre del aparato lo da la orden `pantallas`; tiene que tener un monitor conectado.",
        &["grafica = automatica"]),
    clave("dedicada", Opcion(&["encendida", "apagada"]), "encendida", "Las gráficas que no son la principal.",
        "Con `apagada`, una que no muestre nada ni la use ningún programa baja su consumo al mínimo, y lo que se le conecte no se verá hasta volver a `encendida`.",
        &["dedicada = apagada"]),
];

const C_GRAFICA: &[Clave] = &[
    clave("ventilador", Ventilador, "automatico", "Cómo se mueve el ventilador de la gráfica.",
        "`automatico` lo deja a la tarjeta. Un por ciento lo deja fijo; una curva sigue la temperatura. Vale para las tarjetas cuyo controlador lo admite (las integradas lo gobierna la placa). Si el controlador deja de atender o la tarjeta se calienta de más, vuelve a automático.",
        &["ventilador = automatico", "ventilador = 40:30, 70:60, 85:100"]),
    clave("potencia", Potencia, "fabrica", "Cuánto puede consumir la gráfica.",
        "En vatios. La tarjeta rechaza lo que pase de lo que admite.",
        &["potencia = fabrica", "potencia = 150"]),
    clave("reloj_graficos", Tramo, "fabrica", "Topes del reloj de gráficos.",
        "Mínimo y máximo en MHz, dentro de lo que admite la tarjeta.",
        &["reloj_graficos = fabrica", "reloj_graficos = 500-1800"]),
    clave("reloj_memoria", Tramo, "fabrica", "Topes del reloj de la memoria de video.",
        "Mínimo y máximo en MHz, dentro de lo que admite la tarjeta.",
        &["reloj_memoria = fabrica", "reloj_memoria = 96-1000"]),
];

const C_SONIDO: &[Clave] = &[
    clave("volumen", Entero(0, 100), "70", "Volumen de salida, en porcentaje.",
        "El volumen general de todo lo que suena.",
        &["volumen = 40"]),
    clave("silencio", SiNo, "no", "Silenciar todo.",
        "Con `si` no suena nada; `volumen` se conserva para cuando se quite.",
        &["silencio = si"]),
];

const C_TECLADO: &[Clave] = &[
    clave("distribucion", Distribucion, "latinoamericano", "Distribución del teclado.",
        "Dice qué carácter escribe cada tecla. Tiene que coincidir con lo impreso en las teclas. `latinoamericano`, `espanol` e `ingles` son las de siempre; hay además las de xkeyboard-config (`de(neo)`, `us(dvorak)`, `ru`…) y las de CLDR (`win:…`): `teclado lista` las da.",
        &["distribucion = espanol", "distribucion = us(colemak)"]),
    clave("distribuciones", Distribuciones, "", "Otras distribuciones entre las que se cambia con el atajo.",
        "Se suman a `distribucion` en la vuelta del atajo de `cambiar_con`.",
        &["distribuciones = ru, gr", "distribuciones ="]),
    clave("metodo", Lista(&["coreano_2", "coreano_3", "japones", "pinyin", "zhuyin"]), "", "Métodos de entrada en la vuelta del atajo.",
        "Coreano de dos o tres juegos, japonés por romaji con conversión a kanji, chino por pinyin (simplificado) o zhuyin (tradicional). Con candidatas: espacio pasa a la siguiente, 1 a 9 eligen, Entrar escribe lo puesto y Escape deshace.",
        &["metodo = japones", "metodo ="]),
    clave("activa", Texto, "", "La distribución o método puesto; lo escribe el atajo.",
        "Vacío = `distribucion`. No hace falta tocarla.",
        &["activa ="]),
    clave("cambiar_con", Opcion(&teclado::opciones::ATAJOS), "super+espacio", "Atajo para pasar a la siguiente distribución o método.",
        "Sin nada en `distribuciones` ni en `metodo` no intercepta ninguna tecla.",
        &["cambiar_con = alt+mayus"]),
    clave("bloq_mayus", Opcion(&teclado::opciones::BLOQ_MAYUS), "bloq_mayus", "Qué hace la tecla de bloqueo de mayúsculas.",
        "Lo de fábrica es lo que diga la distribución.",
        &["bloq_mayus = escape"]),
    clave("componer", Opcion(&teclado::opciones::COMPONER), "ninguna", "Tecla de componer.",
        "Tras ella, dos o más teclas dan un carácter: componer, o, c da ©.",
        &["componer = alt_der"]),
    clave("reasignar", Reasignaciones, "", "Teclas que hacen de otra.",
        "Las teclas se dicen por nombre (`bloq_mayus`, `ctrl_der`, `menu`, `f13`, una letra o un dígito) o por su uso HID (`0x39`).",
        &["reasignar = bloq_mayus=escape, menu=ctrl_der", "reasignar ="]),
    clave("especiales", Especiales, "", "Qué hacen las teclas multimedia y demás especiales.",
        "Solo se escribe lo que cambia respecto a fábrica.",
        &["especiales = calculadora=abrir monitor, correo=nada", "especiales ="]),
    clave("fisico", Opcion(&teclado::opciones::FISICOS), "automatico", "Forma del teclado físico.",
        "Las teclas de cada forma (ISO, ANSI, ABNT, JIS) ya se reconocen; esta clave es la que se declara a los programas de Linux.",
        &["fisico = iso"]),
    clave("repeticion_espera", Entero(100, 3000), "500", "Milisegundos antes de que una tecla sostenida se repita.",
        "Cuánto se espera con la tecla apretada antes de la primera repetición.",
        &["repeticion_espera = 300"]),
    clave("repeticion_ritmo", Entero(0, 100), "30", "Repeticiones por segundo (0 = no repetir).",
        "Cuántas veces por segundo se repite después de la espera.",
        &["repeticion_ritmo = 20"]),
    clave("pegajosas", SiNo, "no", "Teclas pegajosas: los modificadores se quedan puestos.",
        "Apretar y soltar un modificador lo deja puesto para la tecla siguiente; dos veces, fijo; tres, fuera.",
        &["pegajosas = si"]),
    clave("lentas_ms", Entero(0, 5000), "0", "Teclas lentas: cuánto hay que sostener una para que cuente (0 = nada).",
        "Para quien roza teclas sin querer: solo escribe la que se sostiene ese tiempo.",
        &["lentas_ms = 300"]),
    clave("rebote_ms", Entero(0, 5000), "0", "Teclas de rebote: se ignora la misma tecla repetida tan pronto (0 = nada).",
        "Para quien aprieta dos veces sin querer: dentro de ese tiempo la segunda no cuenta.",
        &["rebote_ms = 100"]),
];

const C_RATON: &[Clave] = &[
    clave("velocidad", Entero(10, 1000), "100", "Velocidad del puntero, en centésimas (100 = normal).",
        "Cuánto avanza el puntero por cada movimiento del ratón: 50 es la mitad, 200 el doble.",
        &["velocidad = 150"]),
    clave("rueda", Entero(1, 50), "3", "Renglones que avanza cada paso de la rueda.",
        "Cuántos renglones se desplaza el texto con cada muesca de la rueda del ratón.",
        &["rueda = 5"]),
    clave("invertir_rueda", SiNo, "no", "Invertir el sentido de la rueda.",
        "Con `si`, girar la rueda hacia abajo mueve el contenido hacia abajo (como en una pantalla táctil).",
        &["invertir_rueda = si"]),
    clave("foco_sigue_al_raton", SiNo, "no", "La ventana bajo el puntero recibe el teclado.",
        "Con `si`, basta pasar el puntero sobre una ventana para escribir en ella; con `no` hay que hacerle clic.",
        &["foco_sigue_al_raton = si"]).cuando(ESCRITORIO),
];

const C_CAMARA: &[Clave] = &[
    clave("permiso", Opcion(&["como_quedo", "permitir", "preguntar", "negar"]), "como_quedo", "Si un programa sin regla propia puede usar las cámaras.",
        "`como_quedo` deja lo que se haya decidido con la orden `camara` o la aplicación (de fábrica se permite). `preguntar` hace que el dueño conteste cada vez que un programa nuevo las pida. Los programas del sistema siempre pueden.",
        &["permiso = preguntar"]),
    clave("permitidos", Lista(&[]), "", "Programas que siempre pueden usar las cámaras.",
        "Nombres como los muestra `camara permisos`; los de Linux van como `linux:firefox`. Vale más que lo decidido a mano.",
        &["permitidos = linux:firefox"]),
    clave("negados", Lista(&[]), "", "Programas que nunca pueden usar las cámaras.",
        "Como `permitidos`. Lo que tengan abierto se corta.",
        &["negados = linux:zoom"]),
    clave("preguntar", Lista(&[]), "", "Programas por los que se pregunta antes de dejarles usar las cámaras.",
        "Como `permitidos`.",
        &["preguntar = linux:obs"]),
];

const C_TELEVISION: &[Clave] = &[
    clave("permiso", Opcion(&["como_quedo", "permitir", "preguntar", "negar"]), "como_quedo", "Si un programa sin regla propia puede usar la televisión.",
        "`como_quedo` deja lo que se haya decidido con la orden `camara` o la aplicación (de fábrica se permite). `preguntar` hace que el dueño conteste cada vez que un programa nuevo las pida. Los programas del sistema siempre pueden.",
        &["permiso = preguntar"]),
    clave("permitidos", Lista(&[]), "", "Programas que siempre pueden usar la televisión.",
        "Nombres como los muestra `camara permisos`; los de Linux van como `linux:firefox`. Vale más que lo decidido a mano.",
        &["permitidos = linux:firefox"]),
    clave("negados", Lista(&[]), "", "Programas que nunca pueden usar la televisión.",
        "Como `permitidos`. Lo que tengan abierto se corta.",
        &["negados = linux:zoom"]),
    clave("preguntar", Lista(&[]), "", "Programas por los que se pregunta antes de dejarles usar la televisión.",
        "Como `permitidos`.",
        &["preguntar = linux:obs"]),
];

const C_IMPRESION: &[Clave] = &[
    clave("papel", Opcion(&["impresora", "a4", "carta", "oficio", "a3", "a5", "a6", "ejecutivo", "tabloide", "10x15"]), "impresora", "Papel que propone el diálogo de impresión.",
        "`impresora` deja el que tenga cada impresora (se le pone con su «ajustar»). Se puede cambiar en cada impresión.",
        &["papel = carta"]),
    clave("color", Opcion(&["impresora", "color", "gris"]), "impresora", "Color que propone el diálogo de impresión.",
        "`impresora` deja lo que tenga cada impresora. Se puede cambiar en cada impresión.",
        &["color = gris"]),
    clave("duplex", Opcion(&["impresora", "no", "largo", "corto"]), "impresora", "Caras que propone el diálogo de impresión.",
        "`no` imprime por una cara; `largo` y `corto`, por las dos girando por ese borde; `impresora`, lo que tenga cada una.",
        &["duplex = largo"]),
];

const S_SISTEMA: &[Seccion] = &[Seccion::nueva("sistema", "La máquina y lo que pasa al entrar.", C_SISTEMA), Seccion::nueva("memoria", "La memoria.", C_MEMORIA), Seccion::nueva("medicion", "La medición de velocidad.", C_MEDICION), Seccion::nueva("cuentas", "Las reglas de las contraseñas.", C_CUENTAS), Seccion::nueva("linux", "Los programas de Linux.", C_LINUX)];
const S_ANCLA: &[Seccion] = &[Seccion::nueva("ancla", "Qué está protegido. Con `si`, hacer eso pide el super sudo (la llave del dueño, que se define al instalar).", C_ANCLA)];
const S_RED: &[Seccion] = &[Seccion::nueva("red", "La conexión de red.", C_RED), Seccion::nueva("radios", "El modo avión.", C_RADIOS), Seccion::nueva("modem", "Los datos móviles.", C_MODEM)];
const S_WIFI: &[Seccion] = &[Seccion::nueva("wifi", "La radio Wi-Fi.", C_WIFI)];
const S_BLUETOOTH: &[Seccion] = &[Seccion::nueva("bluetooth", "Bluetooth.", C_BLUETOOTH)];
const S_ENERGIA: &[Seccion] = &[Seccion::nueva("energia", "Consumo, suspensión y el botón de encendido.", C_ENERGIA)];
const S_HORA: &[Seccion] = &[Seccion::nueva("hora", "Zona horaria y sincronización del reloj.", C_HORA)];
const S_PANTALLA: &[Seccion] = &[Seccion::nueva("pantalla", "El monitor.", C_PANTALLA), Seccion::nueva("grafica", "El ventilador, el consumo y los relojes de la tarjeta gráfica. Cambiarlos pide super sudo.", C_GRAFICA)];
const S_SONIDO: &[Seccion] = &[Seccion::nueva("sonido", "El sonido.", C_SONIDO)];
const S_TECLADO: &[Seccion] = &[Seccion::nueva("teclado", "El teclado.", C_TECLADO)];
const S_RATON: &[Seccion] = &[Seccion::nueva("raton", "El ratón y el panel táctil.", C_RATON)];
const S_CAMARAS: &[Seccion] = &[Seccion::nueva("camara", "Qué programas pueden usar las cámaras.", C_CAMARA), Seccion::nueva("television", "Qué programas pueden usar los sintonizadores de televisión.", C_TELEVISION)];
const S_IMPRESION: &[Seccion] = &[Seccion::nueva("impresion", "Lo que el diálogo de impresión trae puesto.", C_IMPRESION)];

pub const TEMAS: &[Tema] = &[
    Tema::nuevo("sistema.txt", "La máquina, lo que pasa al entrar y las cuentas.", false, S_SISTEMA),
    Tema::nuevo("ancla.txt", "Qué está protegido con el super sudo.", false, S_ANCLA),
    Tema::nuevo("red.txt", "La red, el modo avión y los datos móviles.", false, S_RED),
    Tema::nuevo("wifi.txt", "La radio Wi-Fi.", false, S_WIFI),
    Tema::nuevo("bluetooth.txt", "Bluetooth.", false, S_BLUETOOTH),
    Tema::nuevo("energia.txt", "Consumo y suspensión.", false, S_ENERGIA),
    Tema::nuevo("hora.txt", "Zona horaria y reloj.", false, S_HORA),
    Tema::nuevo("pantalla.txt", "Monitores y tarjeta gráfica.", false, S_PANTALLA),
    Tema::nuevo("sonido.txt", "El sonido.", false, S_SONIDO),
    Tema::nuevo("teclado.txt", "El teclado.", false, S_TECLADO),
    Tema::nuevo("raton.txt", "El ratón y el panel táctil.", false, S_RATON),
    Tema::nuevo("camaras.txt", "Cámaras y sintonizadores de televisión.", false, S_CAMARAS),
    Tema::nuevo("impresion.txt", "La impresión.", false, S_IMPRESION),
];
