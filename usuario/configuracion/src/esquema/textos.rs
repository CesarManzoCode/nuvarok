//! Los archivos iniciales, la guía y el LEEME, escritos a partir del esquema.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use super::{Clave, Seccion, Tema, actual, archivo_de, buscar_clave, fabrica, protegida, seccion, secciones, temas};
use crate::formato::Documento;

fn linea(nombre: &str, valor: &str) -> String {
    if valor.is_empty() { format!("{} =", nombre) } else { format!("{} = {}", nombre, valor) }
}

/// Las claves que tienen un nombre nuevo ya no se ofrecen con el viejo.
fn vigente(s: &Seccion, c: &Clave) -> bool {
    let completa = format!("{}.{}", s.nombre, c.nombre);
    actual(&completa) == completa
}

fn cabeza(t: &Tema) -> String {
    format!(
        "# {}\n# Cada cambio vale en cuanto se guarda el archivo. Cada clave, explicada en la guía: {}/{}\n\
         # Formato: [seccion], nombre = valor. Un comentario empieza con «#» y un espacio.\n",
        t.para,
        entorno::configuracion::CARPETA_GUIA,
        t.archivo
    )
}

/// Los archivos de la máquina con cada clave puesta; `cambios` son pares (clave
/// completa, valor) que sustituyen a los de fábrica, o agregan el archivo que
/// les toque.
pub fn archivos_iniciales(cambios: &[(&str, &str)]) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = Vec::new();
    for t in temas().filter(|t| !t.personal && !t.secciones.is_empty()) {
        let mut s = cabeza(t);
        for sec in t.secciones {
            let _ = write!(s, "\n# {}\n[{}]\n", sec.para, sec.nombre);
            for c in sec.claves.iter().filter(|c| vigente(sec, c)) {
                let completa = format!("{}.{}", sec.nombre, c.nombre);
                let de_fabrica = if c.fabrica.is_empty() { "vacío" } else { c.fabrica };
                let marca = if protegida(&completa) { "; protegida: cambiarla pide super sudo" } else { "" };
                let _ = write!(s, "# {} {}{}{})\n{}\n", c.corta, DE_FABRICA, de_fabrica, marca, linea(c.nombre, c.fabrica));
            }
        }
        v.push((t.archivo, s));
    }
    for (k, valor) in cambios {
        let (Some((cabecera, nombre)), Some(archivo)) = (k.rsplit_once('.'), archivo_de(k)) else { continue };
        let i = v.iter().position(|x| x.0 == archivo).unwrap_or_else(|| {
            let t = temas().find(|t| t.archivo == archivo);
            v.push((archivo, t.map(cabeza).unwrap_or_default()));
            v.len() - 1
        });
        let mut doc = Documento::leer(&v[i].1);
        doc.fijar(cabecera, nombre, valor);
        v[i].1 = doc.texto();
    }
    v
}

/// Los archivos de una persona: cada clave comentada con su valor de fábrica,
/// para que cambiarla sea quitar el `#`.
pub fn archivos_personales() -> Vec<(&'static str, String)> {
    let rigen = fabrica();
    let valor = |k: &str| rigen.get(k).map_or("", String::as_str);
    let mut v = Vec::new();
    for t in temas().filter(|t| t.personal && !t.vacio()) {
        let mut s = cabeza(t);
        s.push_str("# Lo suyo: para cambiar una clave, quite el «#» que tiene pegado y ponga su valor.\n");
        for sec in t.secciones {
            let _ = write!(s, "\n# {}\n", sec.para);
            if sec.objetos {
                let _ = writeln!(s, "# [{}] vale para todos; uno solo se cambia en [{}.NOMBRE].", sec.nombre, sec.nombre);
            }
            if !sec.estados.is_empty() {
                let _ = writeln!(s, "# Estados, como [{}:{}]: {}.", sec.nombre, sec.estados[0], sec.estados.join(", "));
            }
            let _ = writeln!(s, "[{}]", sec.nombre);
            for c in sec.todas().filter(|c| vigente(sec, c)) {
                let completa = format!("{}.{}", sec.nombre, c.nombre);
                let hereda = if c.hereda.is_empty() { String::new() } else { format!(" (si no, como {})", c.hereda) };
                let _ = write!(s, "# {}{}\n#{}\n", c.corta, hereda, linea(c.nombre, valor(&completa)));
            }
            if let Some(a) = &sec.abierta
                && !sec.objetos
            {
                for (n, x) in (a.fabrica)() {
                    let _ = writeln!(s, "#{}", linea(&n, &x));
                }
            }
            // Lo que de fábrica es distinto en un estado o en un objeto.
            let mut antes = "";
            for (entrada, _) in sec.de_fabrica.iter().filter(|(n, _)| n.starts_with([':', '.'])) {
                let Some((prefijo, nombre)) = entrada.rsplit_once('.') else { continue };
                if prefijo != antes {
                    let _ = write!(s, "\n[{}{}]\n", sec.nombre, prefijo);
                    antes = prefijo;
                }
                let _ = writeln!(s, "#{}", linea(nombre, valor(&format!("{}{}", sec.nombre, entrada))));
            }
        }
        s.push_str(t.ejemplo);
        v.push((t.archivo, s));
    }
    v
}

/// Con qué dice un archivo inicial el valor de fábrica de cada clave: distingue lo que
/// escribió el servicio.
pub const DE_FABRICA: &str = "(fábrica: ";

/// Con lo que empieza el `LEEME.txt` que escribe el servicio.
pub const LEEME_EMPIEZA: &str = "CONFIGURACIÓN DE NUVAROK";

/// El `LEEME.txt` de la carpeta de la máquina o de la de una persona.
pub fn leeme(personal: bool) -> String {
    let donde = if personal {
        "Esta es la configuración de una persona. «sistema/» es la de la máquina entera y «guia/» explica cada clave.\n\
         Orden: fábrica < sistema/ < esta carpeta (que solo admite secciones personales)."
    } else {
        "Esta es la configuración de la máquina. Cada persona tiene además la suya en ~/.config/nuvarok/.\n\
         «guia/» explica cada clave."
    };
    let mut s = format!("{} (no es Linux)\n\n{}\n\nCÓMO SE CAMBIA\n\
         Cada tema tiene su archivo, ya con todas sus claves: se edita ahí mismo, en su sitio, y no en un archivo aparte.\n\
         No se añaden archivos: uno que no esté en esta lista no se lee, y se dice como problema.\n\
         \nARCHIVOS\n", LEEME_EMPIEZA, donde);
    for t in temas().filter(|t| !t.vacio()) {
        if personal || !t.personal {
            let _ = writeln!(s, "  {}{}: {}", if personal && !t.personal { "sistema/" } else { "" }, t.archivo, t.para);
        }
    }
    s.push_str(
        "\nFORMATO\n\
         [seccion] y debajo nombre = valor. «#» seguido de un espacio es comentario; #RRGGBB es un color.\n\
         Objetos: [tipo.nombre] es un objeto y [tipo] a secas vale para todos los de ese tipo.\n\
         Estados: [tipo.nombre:estado] y [tipo:estado]. Gana la primera que esté: tipo.nombre:estado, tipo:estado, tipo.nombre, tipo.\n\
         [variables] con nombre = valor, que se usa como $nombre en cualquier valor.\n\
         \nEl cambio vale al guardar, sin reiniciar. Un problema se dice con archivo y línea: «configuracion problemas».\n",
    );
    s
}

const PRINCIPIO: &str = "\
GUÍA DE LA CONFIGURACIÓN DE NUVAROK

Para quien ayude a configurar esta máquina sin conocer Nuvarok. Nuvarok es un sistema operativo propio, no es Linux: \
no hay otros archivos de configuración ni órdenes de Linux. Todo lo que se decide está en archivos de texto .txt: los de \
la máquina en /sistema/configuracion/ y los de cada persona en ~/.config/nuvarok/ (/personas/NOMBRE/.config/nuvarok/), \
donde «sistema» es un enlace a los de la máquina.

FORMATO
- Secciones entre corchetes, `[red]`, y debajo `nombre = valor`. La clave completa es `seccion.nombre`.
- Los valores van sin comillas. Sí y no se escriben `si` y `no` (sin acento). Las listas se separan con comas.
- Comentarios con `#` al principio de la línea, o tras el valor con un espacio antes y otro después del `#`: `brillo = 70  # de noche`.
  Un `#` seguido de 6 u 8 cifras hexadecimales es un color, no un comentario: `fondo = #1a1b26`.
- Objetos: `[tipo.objeto]`; `[tipo]` a secas da los valores de todos los objetos de ese tipo.
- Estados: `[tipo.objeto:estado]` y `[tipo:estado]`. Vale la primera que esté: `tipo.objeto:estado`, `tipo:estado`, \
`tipo.objeto`, `tipo`.
- `[variables]` con `nombre = valor`, usable como `$nombre` dentro de cualquier valor.
- Capas, de menos a más: fábrica, la carpeta de la máquina y la de la persona (que solo admite secciones personales).
- Una clave que no está en ningún archivo vale lo de fábrica. Si está repetida, vale la última (los archivos van por nombre).
- Lo que no se entienda se dice con su archivo y su línea y no rompe nada: esa clave conserva su último valor bueno.

CÓMO APLICAR UN CAMBIO
- Editar el archivo del tema, que ya existe, en su sitio. No crear archivos: uno que no sea de un tema no se lee, y se dice como problema.
- Guardar el archivo. Se lee solo en un par de segundos; no hay que reiniciar ni reconstruir nada.
- Cada persona cambia sus archivos. Los de la máquina, el dueño y los miembros del grupo `configuracion`.
- Cambiar solo las líneas que hagan falta y conservar el resto y sus comentarios.

CLAVES PROTEGIDAS
- Las de [ancla], [grafica] y `sistema.entrada_automatica` deciden la seguridad de la máquina. Editadas a mano quedan PENDIENTES: \
sigue rigiendo el valor anterior hasta que la persona lo apruebe levantando el super sudo y aplicando la configuración. \
No le pida la contraseña a la persona: que la escriba ella en su máquina.

SI HAY UN PROBLEMA
- El sistema lo muestra con el archivo, la línea y la razón. Corregir esa línea y guardar.
- Ante la duda, quitar la línea de la clave: vuelve a su valor de fábrica.
- Si la carpeta de la máquina queda sin archivos, se vuelven a escribir con lo que regía.
";

const RECETAS: &str = "\
RECETAS COMPLETAS (poner o cambiar estas líneas; lo demás queda como está). Antes de cada parte va el archivo donde se escribe.

Escritorio con todos sus efectos y las ventanas en mosaico, que se abre al entrar:
sistema.txt, de la máquina:
[sistema]
escritorio_al_entrar = si
ventanas.txt:
[ventanas]
acomodo = mosaico
separacion = 8
margen = 12
fondo.txt:
[fondo]
tipo = degradado
efectos.txt:
[borde]
radio = 12
[sombra]
poner = si
[desenfoque]
poner = si
[opacidad]
inactiva = 92
animaciones.txt:
[animaciones]
activas = si
barra.txt:
[barra.principal]
lado = arriba

Medir en qué se va el tiempo, para buscar lo que va lento (vale al guardarse; con «no» se guarda lo último y se detiene):
sistema.txt, de la máquina:
[medicion]
activa = si

Equipo sin escritorio (solo consola de texto, por ejemplo un servidor); los tres archivos son de la máquina:
sistema.txt:
[sistema]
escritorio_al_entrar = no
energia.txt:
[energia]
suspender_minutos = 0
sonido.txt:
[sonido]
silencio = si
(Sin abrir el escritorio nada de sus archivos se usa; no hay que borrarlos.)

Red con dirección fija, en red.txt, de la máquina (ajustar las direcciones a las de la red de la persona):
[red]
direccion = 192.168.1.5/24
puerta = 192.168.1.1
dns = 1.1.1.1,8.8.8.8

Volver a la dirección automática, en red.txt:
[red]
direccion = automatica
puerta =
dns =
";

fn guia_de_clave(s: &mut String, sec: &Seccion, c: &Clave) {
    let completa = format!("{}.{}", sec.nombre, c.nombre);
    let fabrica = if !c.hereda.is_empty() && c.fabrica.is_empty() {
        format!("lo de {}", c.hereda)
    } else if c.fabrica.is_empty() {
        String::from("vacío")
    } else {
        String::from(c.fabrica)
    };
    let _ = write!(
        s,
        "\n{}{}\n  Para qué: {} {}\n  Valores: {}. De fábrica: {}. Se nota {}.\n",
        completa,
        if protegida(&completa) { "  (PROTEGIDA)" } else { "" },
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
         unidos con `+`; la tecla es una letra, un dígito o una de: {}. `super` es la tecla con el logotipo. Se nota al momento si el \
         escritorio está abierto.\n  Acciones:\n",
        super::escritorio::MODIFICADORES.join(", "),
        super::escritorio::TECLAS.join(", "),
    );
    for (a, q) in super::acciones() {
        let _ = writeln!(s, "    {}: {}", a, q);
    }
    s.push_str("  Ejemplo: super+t = abrir terminal\n  Ejemplo: ctrl+alt+suprimir = salir\n  Ejemplo: super+q = nada\n  De fábrica:\n");
    for (k, v) in super::atajos_de_fabrica() {
        let _ = writeln!(s, "    {} = {}", k, v);
    }
}

fn guia_de_seccion(s: &mut String, sec: &'static Seccion) {
    let _ = write!(s, "\n== [{}] {}\n", sec.nombre, sec.para);
    if sec.objetos {
        let _ = writeln!(s, "Admite objetos: [{}.NOMBRE].", sec.nombre);
    }
    if !sec.estados.is_empty() {
        let _ = writeln!(s, "Estados: {}.", sec.estados.join(", "));
    }
    // Las de caja se explican aparte, una sola vez.
    for c in sec.claves.iter().filter(|c| vigente(sec, c)) {
        guia_de_clave(s, sec, c);
    }
    if sec.caja {
        let _ = writeln!(s, "\nAdemás, las claves de aspecto de caja (guía «general»).");
        for (entrada, v) in sec.de_fabrica {
            let _ = writeln!(s, "  De fábrica en este tipo: {} = {}", entrada, v.strip_prefix('=').unwrap_or(v));
        }
    }
    if sec.nombre == "atajos" {
        guia_de_atajos(s);
    }
}

fn guia_de_tema(s: &mut String, t: &'static Tema) {
    let donde = if t.personal { "de cada persona (o de la máquina, para todos)" } else { "de la máquina" };
    let _ = write!(s, "\n=== {}: {} Es {}.\n", t.archivo, t.para, donde);
    for sec in t.secciones {
        guia_de_seccion(s, sec);
    }
    s.push_str(t.ejemplo);
}

fn general() -> String {
    let mut s = format!("{}\n{}", PRINCIPIO, RECETAS);
    s.push_str("\nASPECTO DE UNA CAJA\nLos tipos que lo dicen admiten además estas claves; sin escribirlas quedan sin poner.\n");
    for c in super::CAJA {
        let _ = write!(s, "\n{}\n  {} {}\n  Valores: {}.\n", c.nombre, c.corta, c.explica, c.tipo.descripcion());
        for e in c.ejemplos {
            let _ = writeln!(s, "  Ejemplo: {}", e);
        }
    }
    s
}

/// La guía por archivos: `general.txt` y uno por tema.
pub fn guias() -> Vec<(&'static str, String)> {
    let mut v = alloc::vec![("general.txt", general())];
    for t in temas().filter(|t| !t.vacio()) {
        let mut s = String::new();
        guia_de_tema(&mut s, t);
        // Un archivo de la máquina y otro personal pueden llamarse igual.
        match v.iter_mut().find(|x: &&mut (&str, String)| x.0 == t.archivo) {
            Some(x) => x.1.push_str(&s),
            None => v.push((t.archivo, s)),
        }
    }
    v
}

/// La guía entera (`tema` vacío), la de un archivo, una sección o una clave.
pub fn guia(tema: &str) -> Option<String> {
    let mut s = String::new();
    if tema.is_empty() {
        s = general();
        for t in temas().filter(|t| !t.vacio()) {
            guia_de_tema(&mut s, t);
        }
    } else if tema == "general" {
        s = general();
    } else if let Some((_, sec)) = seccion(tema) {
        guia_de_seccion(&mut s, sec);
    } else if temas().any(|t| t.archivo == tema || t.corto() == tema) {
        for t in temas().filter(|t| t.archivo == tema || t.corto() == tema) {
            guia_de_tema(&mut s, t);
        }
    } else if tema.starts_with("atajos.") {
        guia_de_atajos(&mut s);
    } else {
        let c = buscar_clave(tema)?;
        let completa = actual(tema);
        let (cabecera, _) = completa.rsplit_once('.')?;
        let (_, sec) = secciones().find(|(_, x)| x.nombre == super::partir(cabecera).tipo)?;
        guia_de_clave(&mut s, sec, c);
    }
    Some(s)
}
