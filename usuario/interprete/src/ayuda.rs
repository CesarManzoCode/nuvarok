//! La tabla de órdenes: de ella salen `ayuda` y el completado.

pub struct Ficha {
    pub nombre: &'static str,
    pub otros: &'static [&'static str],
    pub grupo: &'static str,
    pub que: &'static str,
    pub uso: &'static str,
    pub ejemplos: &'static [&'static str],
}

/// Con una de estas, `super-sudo` es la orden que maneja la llave; con
/// cualquier otra palabra, corre lo que sigue.
pub const SUBORDENES_SUPER_SUDO: [&str; 5] = ["estado", "definir", "cambiar", "levantar", "bajar"];

macro_rules! ficha {
    ($n:expr, $o:expr, $g:expr, $q:expr, $u:expr, $e:expr) => {
        Ficha { nombre: $n, otros: &$o, grupo: $g, que: $q, uso: $u, ejemplos: &$e }
    };
}

pub static ORDENES: &[Ficha] = &[
    ficha!("listar", ["ls"], "archivos", "lo que hay en un directorio", "listar [-l] [-a] [ruta…]", ["listar", "listar -la /sistema", "listar *.txt"]),
    ficha!("ver", ["cat"], "archivos", "muestra el contenido de archivos", "ver [archivo…]", ["ver notas.txt", "ver a.txt b.txt > juntos.txt"]),
    ficha!("ir", ["cd"], "archivos", "cambia de directorio", "ir [ruta]   (sin ruta, a su inicio; «ir -» al anterior)", ["ir /sistema", "ir ..", "ir -"]),
    ficha!("donde", ["pwd"], "archivos", "dice el directorio actual", "donde", ["donde"]),
    ficha!("copiar", ["cp"], "archivos", "copia archivos; los directorios piden -r", "copiar [-r] origen… destino", ["copiar a.txt b.txt", "copiar -r fotos respaldo/"]),
    ficha!("mover", ["mv"], "archivos", "mueve o cambia de nombre", "mover origen… destino", ["mover a.txt b.txt", "mover *.jpg fotos/"]),
    ficha!("borrar", ["rm"], "archivos", "borra; un directorio solo con -r", "borrar [-r] ruta…", ["borrar nota.txt", "borrar -r viejo/"]),
    ficha!("crear", ["mkdir"], "archivos", "crea directorios (-p: también los de en medio)", "crear [-p] directorio…", ["crear proyectos", "crear -p a/b/c"]),
    ficha!("enlazar", ["ln"], "archivos", "otro nombre para un archivo; -s enlace simbólico", "enlazar [-s] destino nombre", ["enlazar -s /personas/ana fotos"]),
    ficha!("permisos", ["chmod"], "archivos", "muestra o cambia los permisos", "permisos [modo] ruta…", ["permisos 640 secreto.txt", "permisos u+x,go-w guion"]),
    ficha!("dueño", ["dueno", "chown"], "archivos", "cambia la persona o el grupo dueños", "dueño persona[:grupo] ruta…", ["dueño ana notas.txt", "super-sudo dueño :familia /compartido"]),
    ficha!("buscar", ["grep", "find"], "archivos", "busca en el texto de archivos o por nombre", "buscar texto [-i] <patrón> [ruta…]\n     buscar nombre <patrón> [directorio]", ["buscar texto error /sistema", "buscar nombre '*.txt'", "ver a.txt | buscar texto hola"]),
    ficha!("escribir", ["echo"], "archivos", "escribe sus argumentos (-n: sin salto)", "escribir [-n] texto…", ["escribir hola $persona", "escribir 'una línea' >> notas.txt"]),
    ficha!("contar", ["wc"], "archivos", "cuenta líneas, palabras y bytes", "contar [archivo…]", ["contar notas.txt", "listar | contar"]),
    ficha!("editar", [], "archivos", "editor de pantalla completa", "editar archivo\n     ctrl+s guardar, ctrl+q salir, ctrl+f buscar, ctrl+g siguiente, ctrl+l ir a renglón, ctrl+k cortar renglón, ctrl+u pegar", ["editar notas.txt", "super-sudo editar /sistema/configuracion/ancla.txt"]),
    ficha!("espacio", ["df"], "archivos", "cuánto queda en cada volumen montado", "espacio", ["espacio"]),
    ficha!("teclado", [], "sistema", "las distribuciones de teclado que hay y cuál está puesta", "teclado [lista [texto]] | poner <nombre>\n     (otras distribuciones, métodos de entrada y teclas: sección «teclado» de la configuración)", ["teclado lista español", "teclado poner us(colemak)"]),
    ficha!("configuracion", ["configuración"], "sistema", "todo lo que se puede decidir de la máquina", "configuracion leer <clave> | todo [sección] | fijar <clave> <valor> | quitar <clave>\n     | aplicar | problemas | guia [tema] | editar [archivo]", ["configuracion guia", "configuracion editar colores", "configuracion fijar teclado.distribucion espanol", "configuracion todo escritorio"]),
    ficha!("super-sudo", [], "seguridad", "la llave del dueño: levanta las protecciones", "super-sudo estado | definir | cambiar | levantar [todo|nombres…] [minutos] | bajar\n     super-sudo <orden…>   (levanta, corre la orden y baja)", ["super-sudo borrar /sistema/viejo", "super-sudo levantar discos 10", "super-sudo bajar"]),
    ficha!("sudo", [], "seguridad", "corre una orden de Linux como root de su distribución, con su contraseña", "sudo <orden de Linux…>\n     sudo linux <distribucion> <orden…>\n     (manda solo dentro de la distribución; lo protegido de Nuvarok es de «super-sudo»)", ["sudo apt install htop", "sudo linux arch pacman -S htop"]),
    ficha!("huella", ["huellas"], "personas", "registrar, listar y borrar huellas; entrar y levantar el super sudo con el dedo", "huella [listar [cuenta]] | registrar <nombre> [cuenta] | borrar <número> [cuenta]\n     huella entrar si|no          (entrar con huella; la contraseña sigue valiendo)\n     huella super-sudo si|no      (pide la clave del super sudo)\n     (las de otra cuenta, solo con «super-sudo» delante)", ["huella registrar indice", "huella entrar si", "super-sudo huella listar ana"]),
    ficha!("yo", [], "personas", "quién es esta sesión", "yo", ["yo"]),
    ficha!("contraseña", ["contrasena", "passwd"], "personas", "cambia su contraseña", "contraseña", ["contraseña"]),
    ficha!("usuarios", [], "personas", "cuentas de la máquina", "usuarios [listar] | alta <nombre> | baja <nombre>", ["usuarios", "super-sudo usuarios alta ana"]),
    ficha!("grupos", [], "personas", "grupos de personas", "grupos [listar] | alta <grupo> | baja <grupo> | meter <grupo> <persona> | sacar <grupo> <persona>", ["super-sudo grupos alta familia", "super-sudo grupos meter familia ana"]),
    ficha!("derechos", [], "personas", "derechos con nombre (@nombre es un grupo)", "derechos [ver] | dar <quién> <derecho> | quitar <quién> <derecho>", ["derechos", "super-sudo derechos dar ana maquina.apagar"]),
    ficha!("discos", [], "discos", "los discos y lo montado", "discos", ["discos"]),
    ficha!("particiones", [], "discos", "ver y cambiar la tabla de particiones", "particiones ver <disco> | nueva <disco> | agregar <disco> <tamaño|max> <nombre> [linux|datos|efi|sistema|GUID]\n     | quitar <disco> <número>", ["particiones ver 1", "super-sudo particiones agregar 1 10G datos"]),
    ficha!("formatear", [], "discos", "da formato a una partición (se pierde lo que tenga)", "formatear <ext4|ntfs> <disco> <número> [etiqueta]", ["super-sudo formatear ext4 1 3 RESPALDO"]),
    ficha!("montar", [], "discos", "monta una partición en un directorio", "montar <disco> <número> <punto> [formato] [-l]", ["super-sudo montar 1 3 /respaldo", "super-sudo montar 1 3 /respaldo ext4 -l"]),
    ficha!("desmontar", [], "discos", "desmonta", "desmontar <punto>", ["super-sudo desmontar /respaldo"]),
    ficha!(
        "raid",
        [],
        "discos",
        "los volúmenes que el firmware hizo con varios discos (Intel RST, DDF, Promise)",
        "raid [ver] | armar [volumen] [--leer] [--incompleto] [--forzar] | soltar <volumen>\n     raid agregar <volumen> <disco> | sacar <volumen> <miembro> | comprobar <volumen> [--reparar]\n     (armado, el volumen es un disco más: se monta con «montar»; «agregar» borra el disco que se da)",
        ["raid", "super-sudo raid armar", "super-sudo raid agregar Volume0 4"]
    ),
    ficha!("unidades", [], "discos", "las unidades de CD, DVD y Blu-ray, de cinta y los cambiadores", "unidades", ["unidades"]),
    ficha!("expulsar", ["eject"], "discos", "desmonta y saca el disco óptico, o cierra la bandeja", "expulsar [unidad] [--cerrar]\n     (el disco que se pone aparece solo en /discos)", ["expulsar", "expulsar 2 --cerrar"]),
    ficha!(
        "optica",
        [],
        "discos",
        "mira, copia y extrae el audio de un disco óptico",
        "optica ver | copiar <imagen> | audio <carpeta> [pista] | bloquear | soltar | velocidad <kB/s>   [--unidad n]",
        ["super-sudo optica ver", "optica copiar disco.iso", "super-sudo optica audio musica"]
    ),
    ficha!(
        "grabar",
        [],
        "discos",
        "graba un CD, DVD o Blu-ray",
        "grabar datos <imagen> | audio <pista.wav…> | cue <plano.cue> | borrar [--completo] | formatos | formatear <número>\n     [--unidad n] [--entera] [--simular] [--seguir] [--verificar] [--dentro] [--velocidad kB/s]\n     (--seguir deja el disco abierto a otra sesión; --dentro no lo expulsa al terminar;\n     --entera graba todo de una vez, sin cortes entre pistas: «cue» siempre va así y lleva los títulos del plano)",
        ["super-sudo grabar datos disco.iso --verificar", "super-sudo grabar audio 1.wav 2.wav --entera", "super-sudo grabar cue disco.cue", "super-sudo grabar borrar"]
    ),
    ficha!(
        "cinta",
        [],
        "discos",
        "maneja una unidad de cinta",
        "cinta ver | alertas | rebobinar | cargar | expulsar | bloquear | soltar | final | ir <bloque> [partición]\n     cinta saltar bloques|marcas <n> | marcas <n> | borrar [--completo] | comprimir si|no\n     cinta particiones | particionar <tamaño|resto>…   (800M, 50G, 2T; borra toda la cinta)\n     cinta leer <archivo> | escribir <archivo>   [--bloque bytes]\n     cinta cifrar <algoritmo> [nombre] | descifrar <algoritmo> | sin-cifrar <algoritmo>   [--unidad n]",
        ["super-sudo cinta ver", "super-sudo cinta escribir respaldo.tar", "super-sudo cinta saltar marcas -1"]
    ),
    ficha!(
        "cambiador",
        [],
        "discos",
        "mueve cartuchos en una biblioteca o un cargador",
        "cambiador ver | inventariar | mover <de> <a> | intercambiar <de> <a> <lo que había a>   [--unidad n]",
        ["super-sudo cambiador ver", "super-sudo cambiador mover 1000 1"]
    ),
    ficha!("programas", [], "programas", "los programas que se pueden lanzar", "programas", ["programas"]),
    ficha!("lanzar", [], "programas", "corre un programa (--aparte: sin esperarlo)", "lanzar [--aparte] programa [argumentos…]", ["lanzar aplicaciones"]),
    ficha!("procesos", ["ps"], "programas", "lo que corre en esta sesión", "procesos", ["procesos"]),
    ficha!("terminar", ["kill"], "programas", "termina un proceso", "terminar <id>", ["terminar 12"]),
    ficha!("linux", [], "programas", "corre una orden de una distribución de Linux concreta", "linux <distribucion> <orden…>\n     (sin «linux», una orden que Nuvarok no tiene se busca en las distribuciones instaladas)", ["linux arch pacman -S htop", "sudo linux debian apt install htop"]),
    ficha!("distribuciones", [], "programas", "las distribuciones de Linux y sus gestores de paquetes", "distribuciones [lista] | instalar <id> | quitar <id>\n     (la primera es libre; otra más y quitar piden el super sudo)", ["distribuciones", "distribuciones instalar arch", "super-sudo distribuciones instalar debian"]),
    ficha!("impresora", [], "impresión", "impresoras, escáneres y trabajos; «impresora ayuda» dice todo", "impresora <orden…>", ["impresora buscar", "impresora impresoras", "impresora agregar ipp://impresora.local/ipp/print", "impresora trabajos"]),
    ficha!("imprimir", ["lp"], "impresión", "imprime archivos", "imprimir [impresora=] [copias=] [papel=] [color=si|no] [duplex=no|largo|corto] archivo…", ["imprimir carta.txt", "imprimir impresora=oficina copias=2 plano.pdf"]),
    ficha!("escanear", [], "impresión", "escanea a un archivo (una página por archivo si son varias)", "escanear destino [escaner=] [fuente=plana|alimentador|doble] [color=color|gris|bn] [ppp=] [vista_previa]", ["escanear foto", "escanear acta.pdf fuente=alimentador"]),
    ficha!("periferico", ["periférico"], "periféricos", "puertos, lectores y llaves: qué hay y qué se permite", "periferico [lista] | negar <clase|nombre|aparato> | permitir <clase|nombre|aparato>\n     | cancelar <nombre> | diario <nombre>   (clases: serie, paralelo, tarjetas, nfc, fido, otro)\n     (negar, permitir y diario piden el super sudo)", ["periferico", "super-sudo periferico negar nfc", "super-sudo periferico permitir nfc"]),
    ficha!("serie", [], "periféricos", "una terminal en un puerto serie", "serie lista | serie [puerto] [baudios] [--bits 5..8] [--paridad ninguna|impar|par|marca|espacio]\n     [--paradas 1|1.5|2] [--flujo no|rtscts|dtrdsr|xonxoff] [--fin cr|lf|crlf] [--eco]\n     (para salir: ctrl+a y luego x; con «|» manda eso y muestra lo que contesta)", ["serie", "serie serie0 115200", "escribir AT | serie serie0 9600"]),
    ficha!("tarjeta", [], "periféricos", "tarjetas inteligentes: leer, PIV y OpenPGP", "tarjeta [ver|leer|apdu <hex…>|piv …|openpgp …] [lector]\n     («tarjeta piv x» y «tarjeta openpgp x» dicen lo que admiten)", ["tarjeta", "tarjeta leer", "tarjeta piv info", "tarjeta openpgp importar firma clave.pem"]),
    ficha!("nfc", [], "periféricos", "leer y escribir etiquetas NFC, o presentarse como una", "nfc [leer] | escribir <qué> | emular <qué>\n     (qué: texto <texto…> | uri <uri> | mime <tipo> <archivo> | vacio)", ["nfc", "nfc escribir uri https://ejemplo.org", "nfc escribir texto hola"]),
    ficha!("fido", [], "periféricos", "llaves de seguridad: datos, PIN, credenciales y huellas", "fido [info|pin|credenciales|borrar <id>|huellas …|guiño|restablecer] [llave]", ["fido", "fido pin", "fido credenciales", "fido borrar 3fa2"]),
    ficha!("bluetooth", ["bt"], "equipo", "buscar, emparejar, conectar y olvidar aparatos Bluetooth, ver su batería, pasarles archivos, compartir la red y las difusiones de audio (Auracast)", "bluetooth [estado] | encender | apagar | visible si|no | nombre <nombre>\n     | buscar [segundos] | aparatos | bateria | esperar\n     | emparejar|conectar|desconectar|olvidar|confiar|desconfiar|ver <aparato>\n     | enviar <aparato> <archivo…> | recibir <aparato> [carpeta]\n     | explorar <aparato> [carpeta] | bajar <aparato> <remoto> [carpeta] | subir <aparato> <archivo> [carpeta]\n     | quitar-remoto <aparato> <remoto> | carpeta-remota <aparato> <nombre>\n     | contestar|colgar <teléfono> | marcar <teléfono> <número>\n     | red <aparato> [conectar|desconectar|compartir|no-compartir|estado]\n     | difusiones | difusion difundir [alta] [clave=…] [nombre] | difusion escuchar <nombre> [clave=…] | difusion parar\n     | agenda <aparato> <archivo> | mensajes <aparato> [carpeta] | mensaje <aparato> <id> <archivo>\n     (<aparato>: su número en la lista, su dirección o el comienzo de su nombre)", ["bluetooth buscar", "bluetooth emparejar 1", "bluetooth enviar teléfono foto.jpg"]),
    ficha!("estado", [], "equipo", "memoria, procesador y tiempo encendido", "estado", ["estado"]),
    ficha!("pantallas", ["monitores"], "equipo", "las gráficas y los monitores, con sus modos", "pantallas [monitor]\n     (cómo va cada uno se decide con «configuracion fijar pantalla.monitores …»; el ventilador, el consumo y los relojes de la gráfica con «super-sudo configuracion fijar grafica.ventilador|potencia|reloj_graficos|reloj_memoria …»)", ["pantallas", "pantallas HDMI-1", "super-sudo configuracion fijar grafica.ventilador 40:30, 70:60, 85:100"]),
    ficha!("fecha", ["date"], "equipo", "fecha y hora en su zona", "fecha", ["fecha"]),
    ficha!("apagar", ["poweroff"], "equipo", "apaga la máquina", "apagar", ["apagar"]),
    ficha!("reiniciar", ["reboot"], "equipo", "reinicia", "reiniciar", ["reiniciar"]),
    ficha!("suspender", [], "equipo", "suspende", "suspender", ["suspender"]),
    ficha!("salir", ["exit"], "equipo", "cierra la terminal en el escritorio y la sesión en la consola; si entró con «nuvarok», vuelve a la terminal de Linux", "salir", ["salir"]),
    ficha!("escritorio", [], "equipo", "entra al escritorio; dentro de él, sale (y pregunta antes si hay otras ventanas abiertas). Con algo detrás, lo consulta o lo maneja", "escritorio\n     | ventanas | ventana [cuál] | espacios | espacio | pantallas | grupos | atajos | capas | animaciones | acomodos\n     | aparatos | puntero | modo | opciones | version   [--json]\n     | opcion <clave> [valor]   (con valor, rige hasta «escritorio accion recargar»)\n     | accion <acción…>   (las de los atajos: «configuracion guia atajos»)\n     | sucesos [nombres…] [--json]   (lo que va pasando; ctrl+C termina) | sucesos lista\n     | lote \"<orden> ; <orden> …\"\n     (cuál: activa, puntero, ventana:N, programa:…, titulo:… o etiqueta:…; con la pantalla bloqueada no contesta)", ["escritorio", "escritorio ventanas --json", "escritorio accion espacio 3", "escritorio opcion ventanas.separacion 20", "escritorio sucesos foco espacio", "escritorio lote \"accion espacio 2 ; accion abrir terminal\""]),
    ficha!("bloquear", [], "equipo", "bloquea la sesión", "bloquear", ["bloquear"]),
    ficha!("instalar", [], "equipo", "vuelve a la pregunta de instalación", "instalar", ["instalar"]),
    ficha!("actualizar", [], "equipo", "pone otra versión de Nuvarok en el disco donde está instalado; lo suyo no cambia", "actualizar [imagen]\n     (sin imagen, la versión que está corriendo desde otro disco)", ["actualizar ~/nuvarok.img", "actualizar"]),
    ficha!("entrada", [], "equipo", "mandos, volantes y receptores: verlos, emparejar, giro, SmartShift y luces", "entrada [estado | emparejar N [segundos] | desemparejar N | giro N grados | embrague N 0..255 | color N zona rrggbb | poner clave=valor]", ["entrada", "entrada color 3 1 ff0000", "entrada emparejar 3 30", "entrada giro 5 900", "entrada poner volante.giro=540"]),
    ficha!(
        "wifi",
        [],
        "equipo",
        "redes Wi-Fi: verlas, conectarse, guardarlas y compartir la conexión",
        "wifi [estado|detalles|tarjetas|encender|apagar|buscar|redes|desconectar|guardadas] [--tarjeta wifi0]\n     wifi conectar <red> [--oculta] [--mostrar] [--no-guardar] [--preguntar] [--abierta|--wep] [--banda 2|5|6] [--bssid mac]\n       802.1X: --usuario u [--anonima u] [--metodo auto|tls|ttls|peap] [--interno mschapv2|pap|gtc|md5]\n       [--certificado archivo.pem] [--raices archivo.pem] [--servidor nombre] [--huella sha256]\n     wifi olvidar <red> | prioridad <red> <n> | auto <red> si|no | medida <red> si|no | mac <red> aleatoria|fabrica\n     wifi ip <red> auto | <dirección/bits> [puerta]      wifi dns <red> auto | <dirección…>\n     wifi punto iniciar <nombre> [--mostrar] [--abierta] [--oculta] [--aislar] [--banda b] [--canal MHz] [--ancho MHz] [--seguridad wpa2+wpa3|wpa2|wpa3]\n     wifi punto parar | estaciones | expulsar <mac>\n     wifi pais [XX|auto]      wifi ahorro apagado|normal|maximo\n     wifi despertar [si|no]",
        ["wifi buscar", "wifi conectar casa", "wifi conectar oficina --usuario ana --huella …", "wifi punto iniciar mired"]
    ),
    ficha!(
        "modem",
        [],
        "equipo",
        "módems celulares: SIM y PIN, red, señal, conexión de datos, SMS y eSIM",
        "modem [modemN] [estado|senal|bandas|operadores|usado|fcc|reiniciar]\n     modem pin [PIN [recordar]] | puk | pin-cambiar VIEJO NUEVO | pin-exigir si|no PIN | pin-olvidar\n     modem radio si|no | operador auto|MCCMNC | itinerancia si|no | despertar si|no\n     modem conectar [apn A] [usuario U] [clave C] [auth pap|chap] [tipo v4|v6|v4v6] | desconectar\n     modem sms listar | enviar NUMERO TEXTO | borrar INDICE…\n     modem esim eid|perfiles|habilitar ICCID|deshabilitar ICCID|borrar ICCID|apodar ICCID TEXTO\n     modem esim descargar 'LPA:1$servidor$codigo' [--confirmacion C] [--raices archivo.pem]\n     (lo que cambia el PIN o la eSIM pide el super sudo)",
        ["modem", "modem conectar apn internet", "modem sms listar"]
    ),
    ficha!("iphone", [], "equipo", "olvidar los iPhone y iPad emparejados para anclar por USB", "super-sudo iphone olvidar", ["super-sudo iphone olvidar"]),
    ficha!(
        "camara",
        ["cámara", "camaras"],
        "equipo",
        "cámaras: verlas, tomar fotos, ajustar controles y decidir qué programa las usa",
        "camara [lista] | informe | controles [n] | control <n> <nombre> <valor> | foto [n] [archivo.bmp|.jpg]\n     super-sudo camara permisos | pedidos | permitir|negar|preguntar|olvidar <programa>|--todos [camara|tv]",
        ["camara", "camara foto ~/yo.bmp", "camara control 1 brillo 140", "super-sudo camara negar linux:zoom"]
    ),
    ficha!(
        "tv",
        [],
        "equipo",
        "sintonizadores de televisión: sintonizar, ver sus programas y grabar",
        "tv [frontales] | sintonizar <MHz> [--sistema dvbt|dvbt2|dvbc|qam|dvbs|dvbs2|atsc|isdbt] [--ancho MHz] [--simbolos kBd]\n       [--modulacion m] [--fec 2/3] [--flujo n] [--polarizacion h|v] [--banda-alta] [--puerto 1-4] [--frontal n]\n     tv senal | programas | grabar <programa|todo> <archivo.ts> [segundos]      (para verlos: la aplicación «Cámara y TV»)",
        ["tv sintonizar 514", "tv programas", "tv grabar 1 ~/noticias.ts 1800"]
    ),
    ficha!("limpiar", ["clear"], "equipo", "limpia la pantalla", "limpiar", ["limpiar"]),
    ficha!("ayuda", ["help"], "equipo", "esta ayuda", "ayuda [orden]", ["ayuda", "ayuda buscar"]),
];

/// La ficha de una orden, por su nombre o por otro de los suyos.
pub fn ficha(nombre: &str) -> Option<&'static Ficha> {
    ORDENES.iter().find(|f| f.nombre == nombre || f.otros.contains(&nombre))
}
