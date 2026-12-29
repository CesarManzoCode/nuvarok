//! La única fuente de lo que se puede configurar: cada clave con su tipo, su
//! valor de fábrica y su explicación. De aquí salen la comprobación, el archivo
//! inicial y la guía que lee una IA.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::formato::{Documento, sin_comentario};

#[derive(Clone, Copy, Debug)]
pub enum Tipo {
    SiNo,
    Entero(i64, i64),
    Color,
    Opcion(&'static [&'static str]),
    /// Nombres separados por comas; con opciones, solo esos. Puede quedar vacía.
    Lista(&'static [&'static str]),
    /// El nombre de una distribución de teclado.
    Distribucion,
    /// Varias, separadas por comas; puede quedar vacía.
    Distribuciones,
    /// `tecla=papel` separados por comas.
    Reasignaciones,
    /// `tecla=acción` separadas por comas.
    Especiales,
    NombreMaquina,
    /// Nombre de una cuenta, o vacío.
    Persona,
    Texto,
    Modo,
    Direccion,
    /// Dirección IPv4, o vacío.
    Ip,
    Ips,
    Servidores,
    Zona,
    /// La palabra que deja elegir al sistema, o el nombre de un monitor o de un aparato.
    Elegido(&'static str),
    /// La lista de `entorno::pantallas`.
    Monitores,
    /// Lo de `entorno::grafica`: el ventilador, el límite de consumo y los
    /// topes de un reloj.
    Ventilador,
    Potencia,
    Tramo,
}

impl Tipo {
    pub fn descripcion(&self) -> String {
        let s = match self {
            Tipo::SiNo => "`si` o `no`",
            Tipo::Entero(a, b) => return format!("entero de {} a {}", a, b),
            Tipo::Color => "color `#RRGGBB`, o `#RRGGBBAA` con transparencia (AA: 00 invisible, ff opaco)",
            Tipo::Opcion(o) => return format!("una de: {}", o.join(", ")),
            Tipo::Lista([]) => "nombres de programas separados por comas (puede quedar vacía)",
            Tipo::Lista(o) => return format!("lista separada por comas, en el orden en que se muestran, de: {} (puede quedar vacía)", o.join(", ")),
            Tipo::Distribucion => "el nombre de una distribución (la orden `teclado lista` las da todas)",
            Tipo::Distribuciones => "nombres de distribuciones separados por comas (puede quedar vacía)",
            Tipo::Reasignaciones => "cambios `tecla=papel` separados por comas: el papel es otra tecla, `altgr`, `nivel5`, `componer` o `nada` (puede quedar vacía)",
            Tipo::Especiales => return format!(
                "cambios `tecla=acción` separados por comas (puede quedar vacía). Teclas: {}. Acciones: nada, volumen_mas, volumen_menos, silencio, microfono, brillo_mas, brillo_menos, avion, suspender, apagar, lanzador, `abrir PROGRAMA`",
                teclado::especiales::TECLAS.iter().map(|t| t.0).collect::<Vec<_>>().join(", ")
            ),
            Tipo::NombreMaquina => "de 1 a 63 letras sin acentos, dígitos o guiones",
            Tipo::Persona => "nombre de una cuenta (minúsculas, dígitos, `.`, `-`, `_`), o vacío",
            Tipo::Texto => "texto libre de hasta 1024 bytes, sin comillas (puede quedar vacío)",
            Tipo::Modo => "`automatico` o `ANCHOxALTO@HZ` (el `@HZ` se puede omitir)",
            Tipo::Direccion => "`automatica` o una dirección IPv4 con su prefijo, como `192.168.1.5/24`",
            Tipo::Ip => "una dirección IPv4, o vacío",
            Tipo::Ips => "direcciones IPv4 separadas por comas, o vacío",
            Tipo::Servidores => "nombres o direcciones separados por comas, o vacío",
            Tipo::Zona => "diferencia con UTC como `-06:00` o `+05:30`",
            Tipo::Elegido(automatico) => return format!("`{}` o un nombre como lo da la orden `pantallas`", automatico),
            Tipo::Ventilador => "`automatico`, un por ciento (`60%`), o una curva `GRADOS:PORCIENTO` separada por comas, en orden de temperatura (`40:30, 70:60, 85:100`)",
            Tipo::Potencia => "`fabrica` o un número de vatios",
            Tipo::Tramo => "`fabrica` o `MINIMO-MAXIMO` en MHz",
            Tipo::Monitores => {
                "monitores separados por comas (puede quedar vacía); cada uno es su nombre como lo da la orden `pantallas` y sus opciones \
                 separadas por espacios: `apagado=si`, `modo=ANCHOxALTO@HZ`, `lugar=` (`izquierda`, `derecha`, `arriba`, `abajo` o `X:Y`), \
                 `escala=` (50 a 400, en porcentaje), `giro=` (90, 180 o 270, hacia la derecha), `bits=` (6, 8, 10, 12 o 16), `hdr=si` y `variable=si`"
            }
        };
        String::from(s)
    }
}

pub struct Clave {
    /// `seccion.nombre`.
    pub nombre: &'static str,
    pub tipo: Tipo,
    pub fabrica: &'static str,
    /// Cuándo se nota un cambio.
    pub cuando: &'static str,
    /// Lo que va en el comentario del archivo.
    pub corta: &'static str,
    pub explica: &'static str,
    pub ejemplos: &'static [&'static str],
}

/// Cambiarla pide super sudo.
pub fn protegida(clave: &str) -> bool {
    clave.starts_with("ancla.") || clave.starts_with("grafica.") || clave == "sistema.entrada_automatica"
}

pub const SECCIONES: &[(&str, &str)] = &[
    ("sistema", "La máquina y lo que pasa al entrar."),
    ("ancla", "Qué está protegido. Con `si`, hacer eso pide el super sudo (la llave del dueño, que se define al instalar)."),
    ("wifi", "La radio Wi-Fi."),
    ("modem", "Los datos móviles."),
    ("radios", "El modo avión."),
    ("camara", "Qué programas pueden usar las cámaras."),
    ("television", "Qué programas pueden usar los sintonizadores de televisión."),
    ("teclado", "El teclado."),
    ("raton", "El ratón y el panel táctil."),
    ("pantalla", "El monitor."),
    ("grafica", "El ventilador, el consumo y los relojes de la tarjeta gráfica. Cambiarlos pide super sudo."),
    ("impresion", "Lo que el diálogo de impresión trae puesto."),
    ("energia", "Consumo, suspensión y el botón de encendido."),
    ("hora", "Zona horaria y sincronización del reloj."),
    ("red", "La conexión de red."),
    ("sonido", "El sonido."),
    ("bluetooth", "Bluetooth."),
    ("memoria", "La memoria."),
    ("cuentas", "Las reglas de las contraseñas."),
    ("linux", "Los programas de Linux."),
    ("escritorio", "El escritorio gráfico (se abre con la orden `escritorio`; sin él la máquina trabaja en la consola de texto)."),
    ("colores", "Colores del texto y de las aplicaciones de Nuvarok."),
    ("atajos", "Combinaciones de teclas del escritorio. Aquí las claves son libres: la combinación = la acción."),
];

const YA: &str = "al momento";
const ENTRADA: &str = "la próxima vez que alguien entre";
const ESCRITORIO: &str = "al momento si el escritorio está abierto";

macro_rules! claves {
    ($($nombre:literal $tipo:expr, $fabrica:literal, $cuando:expr, $corta:literal, $explica:literal, [$($ej:literal),+];)+) => {
        pub const CLAVES: &[Clave] = &[$(Clave { nombre: $nombre, tipo: $tipo, fabrica: $fabrica, cuando: $cuando, corta: $corta, explica: $explica, ejemplos: &[$($ej),+] }),+];
    };
}

use Tipo::*;

claves! {
    "sistema.nombre" NombreMaquina, "nuvarok", YA, "Nombre de esta máquina.",
        "El nombre con que la máquina se presenta a la persona (en el indicador de la consola y al preguntar el estado) y en la red.",
        ["nombre = taller"];
    "sistema.personalidad" Opcion(&["linux", "ninguna"]), "linux", "en lo que se abra después", "Personalidad de la máquina: qué programas, además de los de Nuvarok, puede correr.",
        "Con `linux` corren los programas de Linux y se pueden instalar sus gestores de paquetes. Con `ninguna` la máquina es solo Nuvarok: nada de Linux se carga, se busca ni se ofrece; lo que hubiera descargado se queda en el disco, y vuelve al elegir `linux`.",
        ["personalidad = ninguna"];
    "sistema.entrada_automatica" Persona, "", "en el siguiente arranque", "Cuenta que entra sola al arrancar, sin contraseña; vacío = preguntar.",
        "Si tiene el nombre de una cuenta, al encender se abre su sesión sin preguntar nombre ni contraseña: cualquiera que encienda la máquina queda dentro. Vacío es lo normal: se pregunta quién es.",
        ["entrada_automatica = ana", "entrada_automatica ="];
    "sistema.escritorio_al_entrar" SiNo, "no", ENTRADA, "Abrir el escritorio gráfico al entrar.",
        "Con `no`, al entrar queda la consola de texto y el escritorio se abre escribiendo `escritorio`. Con `si`, se abre solo; al salir de él vuelve la consola.",
        ["escritorio_al_entrar = si"];
    "sistema.bloquear_tras" Entero(0, 1440), "0", YA, "Minutos sin usar la máquina antes de bloquear la sesión (0 = nunca).",
        "Se desbloquea con la contraseña de quien tiene la sesión. Sin instalación no hay contraseña y no se bloquea.",
        ["bloquear_tras = 10"];
    "sistema.bloquear_al_suspender" SiNo, "si", YA, "Bloquear la sesión al suspender.",
        "Con `si`, al volver se pide la contraseña.",
        ["bloquear_al_suspender = no"];
    "sistema.al_entrar" Texto, "", ENTRADA, "Órdenes del intérprete que se ejecutan al entrar, separadas por `;`.",
        "Cada orden se ejecuta como si la persona la escribiera en la consola al entrar, en el orden dado. Vacío = nada.",
        ["al_entrar = hora; red", "al_entrar ="];

    "ancla.discos" SiNo, "si", "al momento, una vez aprobado", "Proteger escribir en discos en crudo (particiones, formatos, montajes).",
        "Con `si`, particionar, formatear o montar un volumen con escritura pide super sudo: es lo que puede borrar discos enteros. Con `no`, cualquier sesión puede.",
        ["discos = no"];
    "ancla.sistema" SiNo, "si", "al momento, una vez aprobado", "Proteger lo del sistema y lo de otras personas.",
        "Con `si`, escribir en /sistema o en los archivos de otra persona pide super sudo, y también lo pide cambiar las claves protegidas de este archivo.",
        ["sistema = si"];
    "ancla.arranque" SiNo, "si", "al momento, una vez aprobado", "Proteger lo que hace arrancar la máquina.",
        "Con `si`, tocar la partición de arranque o las variables de UEFI pide super sudo: un error ahí deja la máquina sin arrancar.",
        ["arranque = si"];
    "ancla.aparatos" SiNo, "si", "al momento, una vez aprobado", "Proteger el acceso directo a los aparatos.",
        "Con `si`, que un programa hable directamente con el hardware (PCI, puertos, memoria física) pide super sudo, y también fijar el ventilador, el consumo o los relojes de una gráfica (`grafica.*`).",
        ["aparatos = si"];
    "ancla.cuentas" SiNo, "si", "al momento, una vez aprobado", "Proteger las cuentas de otras personas.",
        "Con `si`, crear, borrar o cambiar la cuenta de otra persona pide super sudo.",
        ["cuentas = si"];
    "ancla.base" SiNo, "si", "al momento, una vez aprobado", "Proteger las protecciones del propio núcleo.",
        "Con `si`, desactivar para un programa las protecciones de memoria y procesador del núcleo pide super sudo.",
        ["base = si"];
    "ancla.gestores" SiNo, "si", "al momento, una vez aprobado", "Proteger tener más de un gestor de paquetes.",
        "Con `si`, instalar una distribución de Linux cuando ya hay otra pide super sudo: varios gestores a la vez pueden confundir de dónde salió cada programa. La primera es libre.",
        ["gestores = si"];
    "ancla.minutos" Entero(0, 1440), "15", "en el siguiente super sudo", "Minutos que dura un super sudo levantado (0 = hasta cerrar la sesión).",
        "Tras escribir el super sudo, lo protegido queda abierto este tiempo y después se cierra solo. Con 0 dura hasta cerrar la sesión.",
        ["minutos = 5", "minutos = 0"];
    "ancla.aviso" SiNo, "si", YA, "Avisar mientras haya protecciones levantadas.",
        "Con `si`, la barra del escritorio y el indicador del intérprete dicen `super` mientras la sesión tenga el super sudo levantado, para no olvidarlo abierto.",
        ["aviso = no"];

    "linux.distribucion" Texto, "", YA, "Distribución de Linux que se usa primero.",
        "Al escribir una orden que Nuvarok no tiene, se busca primero en esta distribución (arch, debian o fedora) y después en las demás instaladas. Vacío = la primera que se instaló.",
        ["distribucion = arch", "distribucion ="];

    "teclado.distribucion" Distribucion, "latinoamericano", YA, "Distribución del teclado.",
        "Dice qué carácter escribe cada tecla. Tiene que coincidir con lo impreso en las teclas. `latinoamericano`, `espanol` e `ingles` son las de siempre; hay además las de xkeyboard-config (`de(neo)`, `us(dvorak)`, `ru`…) y las de CLDR (`win:…`): `teclado lista` las da.",
        ["distribucion = espanol", "distribucion = us(colemak)"];
    "teclado.distribuciones" Distribuciones, "", YA, "Otras distribuciones entre las que se cambia con el atajo.",
        "Se suman a `distribucion` en la vuelta del atajo de `cambiar_con`.",
        ["distribuciones = ru, gr", "distribuciones ="];
    "teclado.metodo" Lista(&["coreano_2", "coreano_3", "japones", "pinyin", "zhuyin"]), "", YA, "Métodos de entrada en la vuelta del atajo.",
        "Coreano de dos o tres juegos, japonés por romaji con conversión a kanji, chino por pinyin (simplificado) o zhuyin (tradicional). Con candidatas: espacio pasa a la siguiente, 1 a 9 eligen, Entrar escribe lo puesto y Escape deshace.",
        ["metodo = japones", "metodo ="];
    "teclado.activa" Texto, "", YA, "La distribución o método puesto; lo escribe el atajo.",
        "Vacío = `distribucion`. No hace falta tocarla.",
        ["activa ="];
    "teclado.cambiar_con" Opcion(&teclado::opciones::ATAJOS), "super+espacio", YA, "Atajo para pasar a la siguiente distribución o método.",
        "Sin nada en `distribuciones` ni en `metodo` no intercepta ninguna tecla.",
        ["cambiar_con = alt+mayus"];
    "teclado.bloq_mayus" Opcion(&teclado::opciones::BLOQ_MAYUS), "bloq_mayus", YA, "Qué hace la tecla de bloqueo de mayúsculas.",
        "Lo de fábrica es lo que diga la distribución.",
        ["bloq_mayus = escape"];
    "teclado.componer" Opcion(&teclado::opciones::COMPONER), "ninguna", YA, "Tecla de componer.",
        "Tras ella, dos o más teclas dan un carácter: componer, o, c da ©.",
        ["componer = alt_der"];
    "teclado.reasignar" Reasignaciones, "", YA, "Teclas que hacen de otra.",
        "Las teclas se dicen por nombre (`bloq_mayus`, `ctrl_der`, `menu`, `f13`, una letra o un dígito) o por su uso HID (`0x39`).",
        ["reasignar = bloq_mayus=escape, menu=ctrl_der", "reasignar ="];
    "teclado.especiales" Especiales, "", YA, "Qué hacen las teclas multimedia y demás especiales.",
        "Solo se escribe lo que cambia respecto a fábrica.",
        ["especiales = calculadora=abrir monitor, correo=nada", "especiales ="];
    "teclado.fisico" Opcion(&teclado::opciones::FISICOS), "automatico", YA, "Forma del teclado físico.",
        "Las teclas de cada forma (ISO, ANSI, ABNT, JIS) ya se reconocen; esta clave es la que se declara a los programas de Linux.",
        ["fisico = iso"];
    "teclado.repeticion_espera" Entero(100, 3000), "500", YA, "Milisegundos antes de que una tecla sostenida se repita.",
        "Cuánto se espera con la tecla apretada antes de la primera repetición.",
        ["repeticion_espera = 300"];
    "teclado.repeticion_ritmo" Entero(0, 100), "30", YA, "Repeticiones por segundo (0 = no repetir).",
        "Cuántas veces por segundo se repite después de la espera.",
        ["repeticion_ritmo = 20"];
    "teclado.pegajosas" SiNo, "no", YA, "Teclas pegajosas: los modificadores se quedan puestos.",
        "Apretar y soltar un modificador lo deja puesto para la tecla siguiente; dos veces, fijo; tres, fuera.",
        ["pegajosas = si"];
    "teclado.lentas_ms" Entero(0, 5000), "0", YA, "Teclas lentas: cuánto hay que sostener una para que cuente (0 = nada).",
        "Para quien roza teclas sin querer: solo escribe la que se sostiene ese tiempo.",
        ["lentas_ms = 300"];
    "teclado.rebote_ms" Entero(0, 5000), "0", YA, "Teclas de rebote: se ignora la misma tecla repetida tan pronto (0 = nada).",
        "Para quien aprieta dos veces sin querer: dentro de ese tiempo la segunda no cuenta.",
        ["rebote_ms = 100"];

    "raton.velocidad" Entero(10, 1000), "100", YA, "Velocidad del puntero, en centésimas (100 = normal).",
        "Cuánto avanza el puntero por cada movimiento del ratón: 50 es la mitad, 200 el doble.",
        ["velocidad = 150"];
    "raton.rueda" Entero(1, 50), "3", YA, "Renglones que avanza cada paso de la rueda.",
        "Cuántos renglones se desplaza el texto con cada muesca de la rueda del ratón.",
        ["rueda = 5"];
    "raton.invertir_rueda" SiNo, "no", YA, "Invertir el sentido de la rueda.",
        "Con `si`, girar la rueda hacia abajo mueve el contenido hacia abajo (como en una pantalla táctil).",
        ["invertir_rueda = si"];
    "raton.foco_sigue_al_raton" SiNo, "no", ESCRITORIO, "La ventana bajo el puntero recibe el teclado.",
        "Con `si`, basta pasar el puntero sobre una ventana para escribir en ella; con `no` hay que hacerle clic.",
        ["foco_sigue_al_raton = si"];

    "impresion.papel" Opcion(&["impresora", "a4", "carta", "oficio", "a3", "a5", "a6", "ejecutivo", "tabloide", "10x15"]), "impresora", YA, "Papel que propone el diálogo de impresión.",
        "`impresora` deja el que tenga cada impresora (se le pone con su «ajustar»). Se puede cambiar en cada impresión.",
        ["papel = carta"];
    "impresion.color" Opcion(&["impresora", "color", "gris"]), "impresora", YA, "Color que propone el diálogo de impresión.",
        "`impresora` deja lo que tenga cada impresora. Se puede cambiar en cada impresión.",
        ["color = gris"];
    "impresion.duplex" Opcion(&["impresora", "no", "largo", "corto"]), "impresora", YA, "Caras que propone el diálogo de impresión.",
        "`no` imprime por una cara; `largo` y `corto`, por las dos girando por ese borde; `impresora`, lo que tenga cada una.",
        ["duplex = largo"];

    "pantalla.modo" Modo, "automatico", YA, "Resolución y frecuencia del monitor.",
        "`automatico` usa lo que el monitor prefiere. Un modo que el monitor no admite no se pone y queda el anterior.",
        ["modo = 1920x1080@60", "modo = automatico"];
    "pantalla.brillo" Entero(10, 100), "100", YA, "Brillo, en porcentaje.",
        "Oscurece la imagen; 100 es sin cambios.",
        ["brillo = 70"];
    "pantalla.gama" Entero(50, 250), "100", YA, "Gama, en centésimas (100 = sin cambios).",
        "Aclara (más de 100) u oscurece (menos de 100) los tonos medios sin cambiar el blanco ni el negro.",
        ["gama = 120"];
    "pantalla.principal" Elegido("automatico"), "automatico", YA, "El monitor principal, si hay varios.",
        "En él van la barra, los avisos y la consola. `automatico` deja el que ya mostraba imagen al encender. El nombre lo da la orden `pantallas`.",
        ["principal = HDMI-1", "principal = automatico"];
    "grafica.ventilador" Ventilador, "automatico", YA, "Cómo se mueve el ventilador de la gráfica.",
        "`automatico` lo deja a la tarjeta. Un por ciento lo deja fijo; una curva sigue la temperatura. Vale para las tarjetas cuyo controlador lo admite (las integradas lo gobierna la placa). Si el controlador deja de atender o la tarjeta se calienta de más, vuelve a automático.",
        ["ventilador = automatico", "ventilador = 40:30, 70:60, 85:100"];
    "grafica.potencia" Potencia, "fabrica", YA, "Cuánto puede consumir la gráfica.",
        "En vatios. La tarjeta rechaza lo que pase de lo que admite.",
        ["potencia = fabrica", "potencia = 150"];
    "grafica.reloj_graficos" Tramo, "fabrica", YA, "Topes del reloj de gráficos.",
        "Mínimo y máximo en MHz, dentro de lo que admite la tarjeta.",
        ["reloj_graficos = fabrica", "reloj_graficos = 500-1800"];
    "grafica.reloj_memoria" Tramo, "fabrica", YA, "Topes del reloj de la memoria de video.",
        "Mínimo y máximo en MHz, dentro de lo que admite la tarjeta.",
        ["reloj_memoria = fabrica", "reloj_memoria = 96-1000"];
    "pantalla.monitores" Monitores, "", YA, "Cómo va cada monitor, si hay varios.",
        "Lo que no se diga queda de fábrica: encendido, en el modo que prefiera, a la derecha del anterior, sin escala ni giro. Para el principal, `modo` va antes que `pantalla.modo` y `lugar` no se usa: los demás se colocan alrededor de él. Si dos gráficas tienen un monitor con el mismo nombre, se escribe `aparato/NOMBRE`.",
        ["monitores = HDMI-2 lugar=izquierda escala=150", "monitores = DP-1 modo=2560x1440@144 variable=si, HDMI-2 giro=90 lugar=arriba", "monitores = HDMI-2 apagado=si"];
    "pantalla.grafica" Elegido("automatica"), "automatica", YA, "La gráfica principal, si hay varias.",
        "Es la que dibuja y la que tiene el monitor principal. `automatica` deja la que ya mostraba imagen al encender. El nombre del aparato lo da la orden `pantallas`; tiene que tener un monitor conectado.",
        ["grafica = automatica"];
    "pantalla.dedicada" Opcion(&["encendida", "apagada"]), "encendida", YA, "Las gráficas que no son la principal.",
        "Con `apagada`, una que no muestre nada ni la use ningún programa baja su consumo al mínimo, y lo que se le conecte no se verá hasta volver a `encendida`.",
        ["dedicada = apagada"];

    "energia.perfil" Opcion(&["ahorro", "equilibrado", "rendimiento"]), "equilibrado", YA, "Perfil de consumo del procesador.",
        "`ahorro` gasta y calienta menos, `rendimiento` mantiene el procesador rápido, `equilibrado` sube solo cuando hace falta.",
        ["perfil = rendimiento"];
    "energia.suspender_minutos" Entero(0, 1440), "0", YA, "Minutos sin usar la máquina antes de suspender (0 = nunca).",
        "Tras este tiempo sin teclado ni ratón la máquina se suspende: se apaga casi todo y vuelve donde estaba al despertarla.",
        ["suspender_minutos = 30"];
    "energia.boton_encendido" Opcion(&["apagar", "suspender", "hibernar", "reiniciar", "nada"]), "apagar", YA, "Qué hace el botón de encendido.",
        "Lo que pasa al pulsar una vez el botón físico de encendido con la máquina andando.",
        ["boton_encendido = suspender"];

    "hora.zona" Zona, "-06:00", YA, "Zona horaria, como diferencia con UTC.",
        "La hora que se muestra es la universal (UTC) más esta diferencia. El centro de México es -06:00; la España peninsular +01:00 (+02:00 en verano).",
        ["zona = -06:00", "zona = +01:00"];
    "hora.servidores" Servidores, "", YA, "Servidores de hora; vacío = los de fábrica.",
        "De dónde se toma la hora exacta por la red (NTP).",
        ["servidores = pool.ntp.org, time.cloudflare.com", "servidores ="];
    "hora.sincronizar" SiNo, "si", YA, "Poner el reloj en hora por la red.",
        "Con `no`, el reloj sigue el de la máquina y no se consulta ningún servidor.",
        ["sincronizar = no"];

    "red.direccion" Direccion, "automatica", YA, "Dirección de la máquina en la red.",
        "`automatica` la pide a la red (DHCP). Una dirección fija lleva el prefijo de la máscara (/24 = 255.255.255.0) y suele necesitar también `puerta` y `dns`.",
        ["direccion = 192.168.1.5/24", "direccion = automatica"];
    "red.puerta" Ip, "", YA, "Puerta de enlace con dirección fija.",
        "La dirección del aparato que saca a Internet (normalmente el módem). Solo se usa con `direccion` fija.",
        ["puerta = 192.168.1.1", "puerta ="];
    "red.dns" Ips, "", YA, "Servidores de nombres (DNS).",
        "Quién traduce nombres como ejemplo.org a direcciones. Vacío = los que dé la red.",
        ["dns = 1.1.1.1, 8.8.8.8", "dns ="];
    "red.reenvio" SiNo, "no", YA, "Reenviar paquetes de otras máquinas.",
        "Con `si`, esta máquina pasa tráfico de una red a otra (hace de enrutador). Casi siempre `no`.",
        ["reenvio = si"];

    "wifi.encendido" Opcion(&["como_quedo", "si", "no"]), "como_quedo", YA, "La radio Wi-Fi al arrancar.",
        "`como_quedo` deja la radio como se haya dejado la última vez; `si` o `no` mandan al arrancar y al cambiarlo. Las redes y sus contraseñas no van en este archivo: se manejan con la orden `wifi` o la ventana de Wi-Fi.",
        ["encendido = no", "encendido = como_quedo"];
    "wifi.pais" Texto, "", YA, "País, que decide canales y potencia.",
        "Dos letras, como MX. Vacío deja el que se haya puesto o lo deduce de los puntos de acceso cercanos.",
        ["pais = MX", "pais ="];
    "wifi.ahorro" Opcion(&["como_quedo", "apagado", "normal", "maximo"]), "como_quedo", YA, "Ahorro de energía de la radio.",
        "`maximo` gasta menos y tarda más en contestar.",
        ["ahorro = apagado"];
    "wifi.despertar" Opcion(&["como_quedo", "si", "no"]), "como_quedo", YA, "Despertar el equipo por la red Wi-Fi.",
        "Con `si`, el equipo suspendido sigue unido a la red y lo despierta un paquete mágico, en las tarjetas que saben. De fábrica no lo hace.",
        ["despertar = si"];
    "wifi.mac_aleatoria" SiNo, "no", YA, "Dirección MAC al azar en las redes nuevas.",
        "Con `si`, lo que se guarde desde ahora usa una dirección inventada, siempre la misma para cada red, en vez de la de fábrica. Cada red puede cambiarlo.",
        ["mac_aleatoria = si"];

    "radios.avion" SiNo, "no", YA, "Modo avión: apaga Wi-Fi, Bluetooth y los datos móviles.",
        "Lo cambia la tecla de avión; se recuerda al reiniciar.",
        ["avion = si"];
    "radios.avion_antes" Texto, "", YA, "Cómo estaban los radios antes del modo avión; lo escribe la tecla.",
        "Con esto se reponen al quitarlo.",
        ["avion_antes = wifi.encendido=si"];
    "modem.encendido" Opcion(&["como_quedo", "si", "no"]), "como_quedo", YA, "La radio celular al arrancar.",
        "`como_quedo` la deja como se haya dejado la última vez. El PIN no va en este archivo: se da con la orden `modem` o la ventana de datos móviles.",
        ["encendido = no"];
    "modem.itinerancia" Opcion(&["como_quedo", "si", "no"]), "como_quedo", YA, "Datos fuera de la red propia.",
        "Con `no`, fuera de la red del operador no se conectan los datos.",
        ["itinerancia = si"];
    "modem.operador" Texto, "", YA, "Operador al que registrarse.",
        "Su MCCMNC, o `auto`. Vacío deja el que se haya puesto.",
        ["operador = auto", "operador ="];
    "modem.apn" Texto, "", YA, "APN con el que conectar los datos al arrancar.",
        "Vacío no conecta nada por sí solo.",
        ["apn = internet", "apn ="];

    "camara.permiso" Opcion(&["como_quedo", "permitir", "preguntar", "negar"]), "como_quedo", YA, "Si un programa sin regla propia puede usar las cámaras.",
        "`como_quedo` deja lo que se haya decidido con la orden `camara` o la aplicación (de fábrica se permite). `preguntar` hace que el dueño conteste cada vez que un programa nuevo las pida. Los programas del sistema siempre pueden.",
        ["permiso = preguntar"];
    "camara.permitidos" Lista(&[]), "", YA, "Programas que siempre pueden usar las cámaras.",
        "Nombres como los muestra `camara permisos`; los de Linux van como `linux:firefox`. Vale más que lo decidido a mano.",
        ["permitidos = linux:firefox"];
    "camara.negados" Lista(&[]), "", YA, "Programas que nunca pueden usar las cámaras.",
        "Como `permitidos`. Lo que tengan abierto se corta.",
        ["negados = linux:zoom"];
    "camara.preguntar" Lista(&[]), "", YA, "Programas por los que se pregunta antes de dejarles usar las cámaras.",
        "Como `permitidos`.",
        ["preguntar = linux:obs"];

    "television.permiso" Opcion(&["como_quedo", "permitir", "preguntar", "negar"]), "como_quedo", YA, "Si un programa sin regla propia puede usar la televisión.",
        "`como_quedo` deja lo que se haya decidido con la orden `camara` o la aplicación (de fábrica se permite). `preguntar` hace que el dueño conteste cada vez que un programa nuevo las pida. Los programas del sistema siempre pueden.",
        ["permiso = preguntar"];
    "television.permitidos" Lista(&[]), "", YA, "Programas que siempre pueden usar la televisión.",
        "Nombres como los muestra `camara permisos`; los de Linux van como `linux:firefox`. Vale más que lo decidido a mano.",
        ["permitidos = linux:firefox"];
    "television.negados" Lista(&[]), "", YA, "Programas que nunca pueden usar la televisión.",
        "Como `permitidos`. Lo que tengan abierto se corta.",
        ["negados = linux:zoom"];
    "television.preguntar" Lista(&[]), "", YA, "Programas por los que se pregunta antes de dejarles usar la televisión.",
        "Como `permitidos`.",
        ["preguntar = linux:obs"];

    "sonido.volumen" Entero(0, 100), "70", YA, "Volumen de salida, en porcentaje.",
        "El volumen general de todo lo que suena.",
        ["volumen = 40"];
    "sonido.silencio" SiNo, "no", YA, "Silenciar todo.",
        "Con `si` no suena nada; `volumen` se conserva para cuando se quite.",
        ["silencio = si"];

    "bluetooth.encendido" SiNo, "si", YA, "Usar el adaptador Bluetooth.",
        "Con `no`, el chip se suelta y queda apagado.",
        ["encendido = no"];
    "bluetooth.nombre" Texto, "", YA, "Nombre con que la máquina se presenta por Bluetooth.",
        "Vacío usa el de `sistema.nombre`.",
        ["nombre = Escritorio de casa"];
    "bluetooth.visible" SiNo, "no", YA, "Que otros aparatos la encuentren y se emparejen.",
        "Con `no` solo vuelven a conectarse los ya emparejados.",
        ["visible = si"];

    "memoria.respaldo" SiNo, "no", YA, "Usar espacio de respaldo cuando falte memoria.",
        "Con `si`, lo que la memoria no alcance a guardar puede pasar a un respaldo, que es más lento. Con `no`, al llenarse la memoria las peticiones de más fallan.",
        ["respaldo = si"];

    "cuentas.intentos" Entero(1, 100), "5", YA, "Contraseñas mal escritas antes de tener que esperar.",
        "Tras estos fallos seguidos desde el mismo lugar hay que esperar para volver a probar.",
        ["intentos = 3"];
    "cuentas.espera_segundos" Entero(0, 3600), "10", YA, "Espera tras agotar los intentos.",
        "Segundos de la primera espera; con más fallos crece.",
        ["espera_segundos = 30"];
    "cuentas.largo_minimo" Entero(1, 128), "8", "en la siguiente contraseña que se ponga", "Largo mínimo de una contraseña, en bytes.",
        "Las contraseñas que ya existen no cambian.",
        ["largo_minimo = 12"];

    "escritorio.acomodo" Opcion(&["mosaico", "flotante"]), "mosaico", ESCRITORIO, "Cómo se colocan las ventanas.",
        "`mosaico`: las ventanas se reparten la pantalla sin encimarse, solas. `flotante`: cada una se mueve y cambia de tamaño con el ratón y pueden encimarse.",
        ["acomodo = flotante"];
    "escritorio.escala" Entero(1, 4), "1", ESCRITORIO, "Cuánto se agranda todo.",
        "Con 2, letras y controles miden el doble; sirve en pantallas de muchos puntos.",
        ["escala = 2"];
    "escritorio.fondo" Opcion(&["color", "degradado"]), "degradado", ESCRITORIO, "Tipo de fondo de pantalla.",
        "`color` usa solo `fondo_color_1`; `degradado` pasa de `fondo_color_1` (arriba) a `fondo_color_2` (abajo).",
        ["fondo = color"];
    "escritorio.fondo_color_1" Color, "#1b1f3b", ESCRITORIO, "Primer color del fondo.",
        "El color del fondo liso, o el de arriba del degradado.",
        ["fondo_color_1 = #202020"];
    "escritorio.fondo_color_2" Color, "#0b0d17", ESCRITORIO, "Segundo color del degradado.",
        "El color de abajo del degradado; sin efecto con `fondo = color`.",
        ["fondo_color_2 = #000000"];
    "escritorio.separacion" Entero(0, 100), "8", ESCRITORIO, "Puntos entre ventanas en mosaico.",
        "El hueco que queda entre una ventana y otra.",
        ["separacion = 0"];
    "escritorio.margen" Entero(0, 200), "12", ESCRITORIO, "Puntos entre las ventanas y la orilla.",
        "El hueco alrededor de todo el mosaico, contra los bordes de la pantalla.",
        ["margen = 0"];
    "escritorio.borde" Entero(0, 20), "2", ESCRITORIO, "Grosor del borde de las ventanas.",
        "En puntos; 0 = sin borde.",
        ["borde = 1"];
    "escritorio.borde_activo" Color, "#7aa2f7", ESCRITORIO, "Color del borde de la ventana con el teclado.",
        "Marca cuál ventana recibe lo que se escribe.",
        ["borde_activo = #ff8800"];
    "escritorio.borde_activo_2" Color, "#bb9af7", ESCRITORIO, "Segundo color del borde activo.",
        "El borde activo pasa de `borde_activo` a este en degradado; igual al primero = un solo color.",
        ["borde_activo_2 = #7aa2f7"];
    "escritorio.borde_inactivo" Color, "#3b4261", ESCRITORIO, "Color del borde de las demás ventanas.",
        "El borde de las ventanas sin el teclado.",
        ["borde_inactivo = #444444"];
    "escritorio.radio" Entero(0, 64), "12", ESCRITORIO, "Redondeo de las esquinas.",
        "Radio en puntos; 0 = esquinas rectas.",
        ["radio = 0"];
    "escritorio.opacidad_activa" Entero(20, 100), "100", ESCRITORIO, "Opacidad de la ventana con el teclado.",
        "100 = no se ve nada detrás.",
        ["opacidad_activa = 95"];
    "escritorio.opacidad_inactiva" Entero(20, 100), "92", ESCRITORIO, "Opacidad de las demás ventanas.",
        "Menos de 100 deja ver el fondo a través de las ventanas sin el teclado.",
        ["opacidad_inactiva = 100"];
    "escritorio.sombra" SiNo, "si", ESCRITORIO, "Sombra bajo las ventanas.",
        "Adorno que separa las ventanas del fondo.",
        ["sombra = no"];
    "escritorio.desenfoque" SiNo, "si", ESCRITORIO, "Desenfocar lo que se ve a través.",
        "Difumina lo que queda detrás de las partes transparentes; cuesta algo de procesador.",
        ["desenfoque = no"];
    "escritorio.animaciones" SiNo, "si", ESCRITORIO, "Animar ventanas y espacios.",
        "Con `no`, todo aparece y cambia de golpe.",
        ["animaciones = no"];
    "escritorio.animacion_ms" Entero(0, 2000), "180", ESCRITORIO, "Duración de cada animación, en milisegundos.",
        "Menor = más rápido.",
        ["animacion_ms = 100"];
    "escritorio.barra" Opcion(&["arriba", "abajo", "no"]), "arriba", ESCRITORIO, "Dónde va la barra, si la hay.",
        "La barra es la franja con los espacios, el título, el estado y el reloj. `no` la quita.",
        ["barra = no"];
    "escritorio.barra_alto" Entero(16, 128), "32", ESCRITORIO, "Alto de la barra, en puntos.",
        "Sin efecto con `barra = no`.",
        ["barra_alto = 24"];
    "escritorio.barra_partes" Lista(&["espacios", "titulo", "estado", "reloj"]), "espacios,titulo,estado,reloj", ESCRITORIO, "Qué muestra la barra.",
        "`espacios`: los espacios de trabajo; `titulo`: el de la ventana activa; `estado`: memoria y procesador en uso; `reloj`: la hora.",
        ["barra_partes = espacios,reloj"];
    "escritorio.espacios" Entero(1, 9), "9", ESCRITORIO, "Cuántos espacios de trabajo hay.",
        "Cada espacio es una pantalla aparte con sus propias ventanas.",
        ["espacios = 4"];
    "escritorio.barra_de_titulo" SiNo, "si", ESCRITORIO, "Franja con el título en cada ventana.",
        "Con `no`, las ventanas son solo su contenido y su borde.",
        ["barra_de_titulo = no"];
    "escritorio.al_iniciar" Lista(&[]), "terminal", "la próxima vez que se abra el escritorio", "Programas que se abren con el escritorio.",
        "Cada uno se abre en su ventana al arrancar el escritorio. Vacío = ninguno.",
        ["al_iniciar = terminal,archivos", "al_iniciar ="];
    "escritorio.mostrar_terminal" SiNo, "no", ESCRITORIO, "Mostrar la terminal al abrir un programa de Linux desde la ventana de aplicaciones.",
        "Con `si`, junto a un programa con ventana propia (un navegador, por ejemplo) sale una terminal con los mensajes que escribe; sirve para desarrollar. Con `no`, solo sale si el programa falla antes de abrir una ventana. Los programas que son de terminal la muestran siempre, y lo que se abre desde una terminal escribe en ella.",
        ["mostrar_terminal = si"];

    "colores.fondo" Color, "#1a1b26", YA, "Fondo de las aplicaciones.",
        "El color de fondo de la terminal y de las aplicaciones de Nuvarok.",
        ["fondo = #000000"];
    "colores.texto" Color, "#c0caf5", YA, "Color del texto.",
        "Debe contrastar con `fondo`.",
        ["texto = #ffffff"];
    "colores.tenue" Color, "#565f89", YA, "Texto secundario.",
        "Ayudas, detalles y lo desactivado.",
        ["tenue = #777777"];
    "colores.acento" Color, "#7aa2f7", YA, "Color de lo destacado.",
        "Lo que tiene el foco, los enlaces y los botones principales.",
        ["acento = #9ece6a"];
    "colores.realce" Color, "#283457", YA, "Fondo de lo seleccionado.",
        "Detrás del renglón o texto elegido.",
        ["realce = #333333"];
    "colores.error" Color, "#f7768e", YA, "Color de los errores.",
        "Los mensajes de error y los avisos graves.",
        ["error = #ff0000"];
}

/// Los atajos que rigen si el archivo no dice otra cosa.
pub fn atajos_de_fabrica() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = [
        ("super+enter", "abrir terminal"),
        ("super+e", "abrir archivos"),
        ("super+d", "lanzador"),
        ("super+q", "cerrar"),
        ("super+f", "pantalla_completa"),
        ("super+v", "flotante"),
        ("super+h", "minimizar"),
        ("super+tab", "siguiente"),
        ("super+o", "otra_pantalla"),
        ("super+mayus+o", "llevar_a_otra_pantalla"),
        ("super+mayus+e", "salir"),
    ]
    .iter()
    .map(|(a, b)| (String::from(*a), String::from(*b)))
    .collect();
    for d in DIRECCIONES {
        v.push((format!("super+{}", d), format!("foco {}", d)));
        v.push((format!("super+mayus+{}", d), format!("mover {}", d)));
    }
    for n in 1..=9 {
        v.push((format!("super+{}", n), format!("espacio {}", n)));
        v.push((format!("super+mayus+{}", n), format!("llevar {}", n)));
    }
    v
}

const DIRECCIONES: [&str; 4] = ["izquierda", "derecha", "arriba", "abajo"];
const MODIFICADORES: [&str; 4] = ["super", "ctrl", "alt", "mayus"];
const TECLAS: &[&str] = &[
    "enter", "tab", "espacio", "escape", "retroceso", "suprimir", "insertar", "inicio", "fin", "repag", "avpag", "izquierda", "derecha",
    "arriba", "abajo", "imprimir", "menos", "mas", "coma", "punto", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
];
/// Para la guía.
const ACCIONES: &[(&str, &str)] = &[
    ("abrir PROGRAMA", "abre ese programa en una ventana nueva (por ejemplo `abrir terminal`)"),
    ("lanzador", "abre la lista de programas"),
    ("cerrar", "cierra la ventana activa"),
    ("pantalla_completa", "la ventana activa ocupa toda la pantalla, o vuelve"),
    ("flotante", "la ventana activa sale del mosaico, o vuelve a él"),
    ("minimizar", "guarda la ventana activa; se restaura desde la lista de programas"),
    ("foco DIRECCION", "pasa el teclado a la ventana de la izquierda, derecha, arriba o abajo"),
    ("mover DIRECCION", "mueve la ventana activa hacia la izquierda, derecha, arriba o abajo"),
    ("espacio N", "va al espacio de trabajo N (1 a 9)"),
    ("llevar N", "manda la ventana activa al espacio N"),
    ("siguiente", "pasa el teclado a la ventana siguiente"),
    ("otra_pantalla", "pasa el teclado al monitor siguiente"),
    ("llevar_a_otra_pantalla", "manda la ventana activa al monitor siguiente"),
    ("salir", "cierra el escritorio y vuelve a la consola"),
    ("nada", "desactiva esa combinación (para anular un atajo de fábrica)"),
];

/// La combinación en su forma canónica: minúsculas y los modificadores en orden.
fn combinacion(texto: &str) -> Result<String, String> {
    let t = texto.to_ascii_lowercase();
    let mut partes: Vec<&str> = t.split('+').collect();
    let tecla = partes.pop().unwrap_or("");
    let letra = tecla.len() == 1 && tecla.bytes().all(|b| b.is_ascii_alphanumeric());
    if !letra && !TECLAS.contains(&tecla) {
        return Err(format!("«{}» no es una tecla: es una letra, un dígito o una de {}", tecla, TECLAS.join(", ")));
    }
    if let Some(m) = partes.iter().find(|p| !MODIFICADORES.contains(p)) {
        return Err(format!("«{}» no es un modificador: son {}", m, MODIFICADORES.join(", ")));
    }
    let mut s = String::new();
    for m in MODIFICADORES {
        if partes.contains(&m) {
            s.push_str(m);
            s.push('+');
        }
    }
    s.push_str(tecla);
    Ok(s)
}

fn nombre_de_programa(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn accion(texto: &str) -> Result<String, String> {
    let palabras: Vec<&str> = texto.split_whitespace().collect();
    let buena = match palabras[..] {
        ["lanzador" | "cerrar" | "pantalla_completa" | "flotante" | "minimizar" | "siguiente" | "otra_pantalla" | "llevar_a_otra_pantalla" | "salir" | "nada"] => true,
        ["abrir", p] => nombre_de_programa(p),
        ["foco" | "mover", d] => DIRECCIONES.contains(&d),
        ["espacio" | "llevar", n] => matches!(n.parse::<u32>(), Ok(1..=9)),
        _ => false,
    };
    if buena {
        Ok(palabras.join(" "))
    } else {
        let nombres: Vec<&str> = ACCIONES.iter().map(|a| a.0).collect();
        Err(format!("«{}» no es una acción: son {}", texto, nombres.join(", ")))
    }
}

pub fn clave(nombre: &str) -> Option<&'static Clave> {
    CLAVES.iter().find(|c| c.nombre == nombre)
}

/// El nombre canónico de una clave que existe (o puede existir, en `atajos`).
pub fn nombre_canonico(nombre: &str) -> Result<String, String> {
    if let Some(c) = nombre.strip_prefix("atajos.") {
        return Ok(format!("atajos.{}", combinacion(c)?));
    }
    match clave(nombre) {
        Some(c) => Ok(String::from(c.nombre)),
        None => Err(format!("«{}» no es una clave de la configuración", nombre)),
    }
}

fn ipv4(t: &str) -> bool {
    let mut n = 0;
    t.split('.').all(|p| {
        n += 1;
        !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u8>().is_ok()
    }) && n == 4
}

fn en_rango(t: &str, a: i64, b: i64) -> Option<i64> {
    t.parse::<i64>().ok().filter(|v| (a..=b).contains(v))
}

fn elementos(t: &str) -> Vec<&str> {
    t.split(',').map(str::trim).filter(|x| !x.is_empty()).collect()
}

fn canonico(tipo: &Tipo, v: &str) -> Option<String> {
    let igual = |ok: bool| ok.then(|| String::from(v));
    match tipo {
        SiNo => match v {
            "si" | "sí" => Some("si".to_string()),
            "no" => Some("no".to_string()),
            _ => None,
        },
        Entero(a, b) => en_rango(v, *a, *b).map(|n| n.to_string()),
        Color => entorno::configuracion::color(v).map(|_| v.to_ascii_lowercase()),
        Opcion(o) => igual(o.contains(&v)),
        Lista(opciones) => {
            let l = elementos(v);
            let buena = l.iter().enumerate().all(|(i, x)| {
                if opciones.is_empty() { nombre_de_programa(x) } else { opciones.contains(x) && !l[..i].contains(x) }
            });
            buena.then(|| l.join(","))
        }
        Distribucion => igual(teclado::existe(v)),
        Distribuciones => {
            let l = elementos(v);
            l.iter().all(|x| teclado::existe(x)).then(|| l.join(","))
        }
        Reasignaciones => igual(teclado::opciones::reasignaciones(v).1.is_empty()),
        Especiales => igual(teclado::especiales::cambios(v).1.is_empty()),
        NombreMaquina => igual((1..=63).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
        Persona => igual(v.len() <= 32 && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))),
        Texto => igual(v.len() <= 1024),
        Modo => {
            if v == "automatico" {
                return igual(true);
            }
            let (medida, hz) = v.split_once('@').map_or((v, None), |(m, h)| (m, Some(h)));
            let (ancho, alto) = medida.split_once('x')?;
            igual(en_rango(ancho, 320, 16384).is_some() && en_rango(alto, 200, 16384).is_some() && hz.is_none_or(|h| en_rango(h, 1, 1000).is_some()))
        }
        Direccion => igual(v == "automatica" || v.split_once('/').is_some_and(|(d, p)| ipv4(d) && en_rango(p, 1, 32).is_some())),
        Ip => igual(v.is_empty() || ipv4(v)),
        Ips => {
            let l = elementos(v);
            l.iter().all(|x| ipv4(x)).then(|| l.join(","))
        }
        Servidores => {
            let l = elementos(v);
            l.iter().all(|x| x.len() <= 253 && x.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))).then(|| l.join(","))
        }
        Zona => {
            let resto = v.strip_prefix('+').or_else(|| v.strip_prefix('-'))?;
            let (h, m) = resto.split_once(':')?;
            igual(h.len() == 2 && m.len() == 2 && en_rango(h, 0, 14).is_some() && en_rango(m, 0, 59).is_some())
        }
        Elegido(automatico) => {
            igual(v == *automatico || (!v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))))
        }
        Monitores => entorno::pantallas::leer(v).ok().map(|l| entorno::pantallas::escribir(&l)),
        Ventilador => entorno::grafica::ventilador(v).map(|x| entorno::grafica::escribir_ventilador(&x)),
        Potencia => igual(entorno::grafica::potencia(v).is_some()),
        Tramo => igual(entorno::grafica::tramo(v).is_some()),
    }
}

/// Comprueba un valor y da la clave y el valor en su forma canónica; `Err`
/// dice el porqué.
pub fn comprobar(nombre: &str, valor: &str) -> Result<(String, String), String> {
    let nombre = nombre_canonico(nombre)?;
    let v = valor.trim();
    if v.chars().any(char::is_control) {
        return Err(format!("«{}»: el valor no puede llevar saltos de línea ni caracteres de control", nombre));
    }
    // Lo que se escribe tiene que leerse igual.
    if sin_comentario(&format!(" {}", v)).trim() != v {
        return Err(format!("«{}»: el valor no puede llevar un espacio seguido de `#`, que abre un comentario", nombre));
    }
    if nombre.starts_with("atajos.") {
        let a = accion(v).map_err(|e| format!("«{}»: {}", nombre, e))?;
        return Ok((nombre, a));
    }
    let tipo = &clave(&nombre).ok_or_else(|| format!("«{}» no es una clave de la configuración", nombre))?.tipo;
    if let (Monitores, Err(e)) = (tipo, entorno::pantallas::leer(v)) {
        return Err(format!("«{}»: {}; es {}", nombre, e, tipo.descripcion()));
    }
    match canonico(tipo, v) {
        Some(c) => Ok((nombre, c)),
        None => Err(format!("«{}» no puede valer «{}»: es {}", nombre, v, tipo.descripcion())),
    }
}

/// Todas las claves con su valor de fábrica.
pub fn fabrica() -> BTreeMap<String, String> {
    CLAVES
        .iter()
        .map(|c| (String::from(c.nombre), String::from(c.fabrica)))
        .chain(atajos_de_fabrica().into_iter().map(|(k, v)| (format!("atajos.{}", k), v)))
        .collect()
}

fn linea(nombre: &str, valor: &str) -> String {
    if valor.is_empty() { format!("{} =", nombre) } else { format!("{} = {}", nombre, valor) }
}

/// El archivo inicial, con todas las claves explicadas; `cambios` son pares
/// (`seccion.nombre`, valor) que sustituyen a los de fábrica.
pub fn texto_inicial(cambios: &[(&str, &str)]) -> String {
    let mut s = format!(
        "# Configuración de Nuvarok. Todo lo que usted decide está aquí.\n\
         # Cada cambio vale en cuanto se guarda el archivo; no hay que reconstruir nada.\n\
         # Guía completa de cada clave: {}\n\
         # Formato: [seccion], nombre = valor. Un comentario empieza con «#» y un espacio.\n\
         # Las claves marcadas «protegida» piden super sudo.\n",
        entorno::configuracion::RUTA_GUIA
    );
    for (seccion, para) in SECCIONES {
        let _ = write!(s, "\n# {}\n[{}]\n", para, seccion);
        for c in CLAVES.iter().filter(|c| c.nombre.split('.').next() == Some(*seccion)) {
            let nombre = c.nombre.rsplit('.').next().unwrap_or(c.nombre);
            let de_fabrica = if c.fabrica.is_empty() { "vacío" } else { c.fabrica };
            let marca = if protegida(c.nombre) { "; protegida" } else { "" };
            let _ = write!(s, "# {} (fábrica: {}{})\n{}\n", c.corta, de_fabrica, marca, linea(nombre, c.fabrica));
        }
        if *seccion == "atajos" {
            s.push_str("# Combinación = acción. Quitar una línea la deja como de fábrica; «nada» la desactiva.\n");
            for (k, v) in atajos_de_fabrica() {
                let _ = writeln!(s, "{}", linea(&k, &v));
            }
        }
    }
    let mut doc = Documento::leer(&s);
    for (k, v) in cambios {
        if let Some((seccion, nombre)) = k.split_once('.') {
            doc.fijar(seccion, nombre, v);
        }
    }
    doc.texto()
}

const PRINCIPIO: &str = "\
GUÍA DE LA CONFIGURACIÓN DE NUVAROK

Para quien ayude a configurar esta máquina sin conocer Nuvarok. Nuvarok es un sistema operativo propio, no es Linux: \
no hay otros archivos de configuración ni órdenes de Linux. Todo lo que la persona decide está en un solo archivo de \
texto, /sistema/configuracion.txt, y esta guía lo describe completo.

FORMATO
- Secciones entre corchetes, `[red]`, y debajo `nombre = valor`. La clave completa es `seccion.nombre`.
- Los valores van sin comillas. Sí y no se escriben `si` y `no` (sin acento). Las listas se separan con comas.
- Comentarios con `#` al principio de la línea, o tras el valor con un espacio antes y otro después del `#`: `brillo = 70  # de noche`.
  Un `#` seguido de 6 u 8 cifras hexadecimales es un color, no un comentario: `fondo = #1a1b26`.
- Una clave que no está en el archivo vale lo de fábrica. Si está repetida, vale la última.
- Lo que no se entienda se dice con su número de línea y no rompe nada: esa clave conserva su último valor bueno.

CÓMO APLICAR UN CAMBIO
- Guardar el archivo. Se lee solo en un par de segundos; no hay que reiniciar ni reconstruir nada.
- El archivo lo pueden escribir el dueño de la máquina y los miembros del grupo `configuracion`.
- Cambiar solo las líneas que hagan falta y conservar el resto y sus comentarios.

CLAVES PROTEGIDAS
- Las de [ancla] y `sistema.entrada_automatica` deciden la seguridad de la máquina. Editadas a mano quedan PENDIENTES: \
sigue rigiendo el valor anterior hasta que la persona lo apruebe levantando el super sudo y aplicando la configuración. \
No le pida la contraseña a la persona: que la escriba ella en su máquina.

SI HAY UN PROBLEMA
- El sistema lo muestra en la consola con la línea y la razón. Corregir esa línea y guardar.
- Ante la duda, quitar la línea de la clave: vuelve a su valor de fábrica.
- Si el archivo se borra, se vuelve a escribir con lo que regía.
";

const RECETAS: &str = "\
RECETAS COMPLETAS (poner o cambiar estas líneas; lo demás queda como está)

Escritorio con todos sus efectos y las ventanas en mosaico, que se abre al entrar:
[sistema]
escritorio_al_entrar = si
[escritorio]
acomodo = mosaico
fondo = degradado
separacion = 8
margen = 12
radio = 12
sombra = si
desenfoque = si
animaciones = si
opacidad_inactiva = 92
barra = arriba

Equipo sin escritorio (solo consola de texto, por ejemplo un servidor):
[sistema]
escritorio_al_entrar = no
[energia]
suspender_minutos = 0
[sonido]
silencio = si
(Sin abrir el escritorio nada de [escritorio] ni [atajos] se usa; no hay que borrarlo.)

Red con dirección fija (ajustar las direcciones a las de la red de la persona):
[red]
direccion = 192.168.1.5/24
puerta = 192.168.1.1
dns = 1.1.1.1,8.8.8.8

Volver a la dirección automática:
[red]
direccion = automatica
puerta =
dns =
";

fn guia_de_clave(s: &mut String, c: &Clave) {
    let fabrica = if c.fabrica.is_empty() { "vacío" } else { c.fabrica };
    let _ = write!(
        s,
        "\n{}{}\n  Para qué: {} {}\n  Valores: {}. De fábrica: {}. Se nota {}.\n",
        c.nombre,
        if protegida(c.nombre) { "  (PROTEGIDA)" } else { "" },
        c.corta,
        c.explica,
        c.tipo.descripcion(),
        fabrica,
        c.cuando
    );
    for e in c.ejemplos {
        let _ = writeln!(s, "  Ejemplo: {}", e);
    }
}

fn guia_de_atajos(s: &mut String) {
    let _ = write!(
        s,
        "\natajos.COMBINACION\n  Para qué: qué hace cada combinación de teclas en el escritorio. La combinación son modificadores ({}) y una tecla, \
         unidos con `+`; la tecla es una letra, un dígito o una de: {}. `super` es la tecla con el logotipo. Se nota {}.\n  Acciones:\n",
        MODIFICADORES.join(", "),
        TECLAS.join(", "),
        ESCRITORIO
    );
    for (a, q) in ACCIONES {
        let _ = writeln!(s, "    {}: {}", a, q);
    }
    s.push_str("  Ejemplo: super+t = abrir terminal\n  Ejemplo: ctrl+alt+suprimir = salir\n  Ejemplo: super+q = nada\n  De fábrica:\n");
    for (k, v) in atajos_de_fabrica() {
        let _ = writeln!(s, "    {} = {}", k, v);
    }
}

fn guia_de_seccion(s: &mut String, seccion: &str, para: &str) {
    let _ = write!(s, "\n== [{}] {}\n", seccion, para);
    for c in CLAVES.iter().filter(|c| c.nombre.split('.').next() == Some(seccion)) {
        guia_de_clave(s, c);
    }
    if seccion == "atajos" {
        guia_de_atajos(s);
    }
}

/// La guía entera (`tema` vacío), la de una sección o la de una clave.
pub fn guia(tema: &str) -> Option<String> {
    let mut s = String::new();
    if tema.is_empty() {
        s.push_str(PRINCIPIO);
        s.push('\n');
        s.push_str(RECETAS);
        for (seccion, para) in SECCIONES {
            guia_de_seccion(&mut s, seccion, para);
        }
    } else if let Some((seccion, para)) = SECCIONES.iter().find(|x| x.0 == tema) {
        guia_de_seccion(&mut s, seccion, para);
    } else if tema.starts_with("atajos.") {
        guia_de_atajos(&mut s);
    } else {
        guia_de_clave(&mut s, clave(tema)?);
    }
    Some(s)
}
