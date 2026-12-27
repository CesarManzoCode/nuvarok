//! La terminal: las distribuciones de teclado, el renglón que lee
//! `entorno::Terminal`, y lo que el intérprete y el instalador deciden sin
//! tocar ningún servicio ni disco.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::terminal::{Entrada, Terminal, tecla};
use entorno::{Lector, Tecla};
use interprete::analisis::{self, Letra, Redireccion};
use interprete::{completar, documento::Documento, permisos, rutas};
use nv::Canal;
use teclado::Teclado;
use usb::{EventoUsb, estado_tecla, modificador, pagina, tipo_evento};

use crate::informe::{Con, Falla, Informe, R, exigir};

fn evento(codigo: u16, estado: u8, modificadores: u8) -> EventoUsb {
    EventoUsb { tipo: tipo_evento::TECLA, pagina: pagina::TECLADO, codigo, estado, modificadores, ..EventoUsb::default() }
}

/// Lo que escribe una serie de pulsaciones (posición y modificadores).
fn teclear(t: &mut Teclado, pulsaciones: &[(u16, u8)]) -> String {
    pulsaciones
        .iter()
        .filter_map(|&(c, m)| {
            let k = t.traducir(&evento(c, estado_tecla::PRESIONADA, m));
            t.traducir(&evento(c, estado_tecla::SOLTADA, m));
            k.and_then(|k| k.caracter)
        })
        .collect()
}

fn igual(hay: &str, esperado: &str, que: &str) -> Result<(), Falla> {
    exigir(hay == esperado, || format!("{}: se esperaba «{}» y salió «{}»", que, esperado, hay))
}

const MAYUS: u8 = modificador::MAYUS_IZQ;
const ALTGR: u8 = modificador::ALT_DER;

fn distribuciones() -> R {
    let mut l = Teclado::nueva("latinoamericano");
    // ñ Ñ ¿ ¡ @ \ ~ ^ ` € { [ } ] | °
    let s = teclear(&mut l, &[(0x33, 0), (0x33, MAYUS), (0x2e, 0), (0x2e, MAYUS), (0x14, ALTGR), (0x2d, ALTGR), (0x30, ALTGR)]);
    igual(&s, "ñÑ¿¡@\\~", "latinoamericano")?;
    let s = teclear(&mut l, &[(0x34, ALTGR), (0x31, ALTGR), (0x08, ALTGR), (0x34, 0), (0x34, MAYUS), (0x31, 0), (0x31, MAYUS), (0x35, 0), (0x35, MAYUS)]);
    igual(&s, "^`€{[}]|°", "latinoamericano")?;
    // Acento y diéresis: á é í ó ú ü Á, el signo solo y lo que no compone.
    let s = teclear(
        &mut l,
        &[(0x2f, 0), (0x04, 0), (0x2f, 0), (0x08, 0), (0x2f, 0), (0x0c, 0), (0x2f, 0), (0x12, 0), (0x2f, 0), (0x18, 0), (0x2f, MAYUS), (0x18, 0), (0x2f, 0), (0x04, MAYUS)],
    );
    igual(&s, "áéíóúüÁ", "teclas muertas")?;
    let s = teclear(&mut l, &[(0x2f, 0), (0x2c, 0), (0x2f, 0), (0x2f, 0), (0x2f, 0), (0x05, 0)]);
    igual(&s, "´´b", "acento solo")?;
    let mut e = Teclado::nueva("espanol");
    let s = teclear(
        &mut e,
        &[(0x2f, 0), (0x04, 0), (0x2f, MAYUS), (0x08, 0), (0x21, ALTGR), (0x11, 0), (0x34, MAYUS), (0x0c, 0), (0x33, 0), (0x2e, 0), (0x2e, MAYUS), (0x1f, ALTGR), (0x31, 0), (0x2f, ALTGR)],
    );
    igual(&s, "àêñïñ¡¿@ç[", "espanol")?;
    let mut i = Teclado::nueva("ingles");
    let s = teclear(&mut i, &[(0x33, 0), (0x34, MAYUS), (0x1f, MAYUS), (0x35, 0), (0x38, MAYUS)]);
    igual(&s, ";\"@`?", "ingles")?;
    let der = i.traducir(&evento(0x04, estado_tecla::PRESIONADA, ALTGR));
    exigir(der.is_some_and(|k| k.alt), || String::from("en inglés la tecla alt derecha es alt"))?;
    exigir(teclado::distribuciones().len() > 3 && teclado::existe("us(dvorak)") && teclado::existe("ru"), || format!("hay {} distribuciones, sin us(dvorak) o ru", teclado::distribuciones().len()))?;
    let mut d = Teclado::nueva("us(dvorak)");
    let s = teclear(&mut d, &[(0x16, 0), (0x07, 0), (0x09, 0)]);
    igual(&s, "oeu", "dvorak")?;
    let mut r = Teclado::nueva("ru");
    let s = teclear(&mut r, &[(0x14, 0), (0x1a, 0), (0x14, MAYUS)]);
    igual(&s, "йцЙ", "ruso")?;
    Ok(String::from("latinoamericano, espanol e ingles: símbolos, AltGr y teclas muertas"))
}

fn bloqueos_y_atajos() -> R {
    let mut t = Teclado::nueva("latinoamericano");
    teclear(&mut t, &[(0x39, 0)]);
    let s = teclear(&mut t, &[(0x04, 0), (0x33, 0), (0x04, MAYUS), (0x1e, 0), (0x2e, 0)]);
    igual(&s, "AÑa1¿", "bloqueo de mayúsculas")?;
    teclear(&mut t, &[(0x39, 0)]);
    let s = teclear(&mut t, &[(0x59, 0), (0x63, 0), (0x57, 0)]);
    igual(&s, "1.+", "teclado numérico")?;
    teclear(&mut t, &[(0x53, 0)]);
    let k = t.traducir(&evento(0x5f, estado_tecla::PRESIONADA, 0));
    exigir(k.is_some_and(|k| k.codigo == tecla::INICIO && k.caracter.is_none()), || format!("7 sin bloqueo numérico: {:?}", k))?;
    let k = t.traducir(&evento(0x06, estado_tecla::PRESIONADA, modificador::CTRL_DER));
    exigir(k.is_some_and(|k| k.es_ctrl('c')), || format!("ctrl+c: {:?}", k))?;
    let k = t.traducir(&evento(0x06, estado_tecla::REPETIDA, modificador::ALT_IZQ | modificador::META_IZQ));
    exigir(k.is_some_and(|k| k.alt && k.superior && k.presionada && k.caracter == Some('c')), || format!("alt+super+c repetida: {:?}", k))?;
    let k = t.traducir(&evento(0x06, estado_tecla::SOLTADA, 0));
    exigir(k.is_some_and(|k| !k.presionada && !k.ctrl), || format!("soltada: {:?}", k))?;
    // Perder avisos deshace la composición pendiente.
    teclear(&mut t, &[(0x2f, 0)]);
    t.traducir(&EventoUsb { tipo: tipo_evento::RESINCRONIZADO, ..EventoUsb::default() });
    igual(&teclear(&mut t, &[(0x04, 0)]), "a", "tras resincronizar")?;
    Ok(String::from("mayúsculas, teclado numérico, ctrl, alt, super y resincronizado"))
}

fn renglon() -> R {
    let (suyo, mio) = Canal::crear().en("CanalCrear")?;
    let mandar = |codigo: u16, caracter: Option<char>, ctrl: bool| {
        let k = Tecla { codigo, caracter, ctrl, presionada: true, ..Tecla::default() };
        mio.escribir(&Entrada::Tecla(k).bytes()).en("escribir la tecla")
    };
    let mandar_texto = |s: &str| s.chars().try_for_each(|c| mandar(0, Some(c), false));
    mio.escribir(&Entrada::Tamano(100, 30).bytes()).en("escribir el tamaño")?;
    let t = Terminal::nueva(suyo);
    let leer = |pregunta: &str, oculto: bool| t.leer_linea(pregunta, oculto).en("leer_linea");
    mandar_texto("hla")?;
    mandar(tecla::IZQUIERDA, None, false)?;
    mandar(tecla::IZQUIERDA, None, false)?;
    mandar_texto("o")?;
    mandar(tecla::ENTRAR, None, false)?;
    let a = leer("> ", false)?;
    igual(a.as_deref().unwrap_or("(nada)"), "hola", "editar en medio")?;
    exigir(t.tamano() == (100, 30), || format!("tamaño: {:?}", t.tamano()))?;
    mandar(tecla::ARRIBA, None, false)?;
    mandar(tecla::RETROCESO, None, false)?;
    mandar(tecla::ENTRAR_NUM, None, false)?;
    let b = leer("> ", false)?;
    igual(b.as_deref().unwrap_or("(nada)"), "hol", "historia")?;
    // Se vacía lo que la terminal recibió hasta aquí.
    while mio.leer().is_ok() {}
    mandar_texto("secreto")?;
    mandar(tecla::ENTRAR, None, false)?;
    let c = leer("clave: ", true)?;
    igual(c.as_deref().unwrap_or("(nada)"), "secreto", "oculto")?;
    let mut visto = Vec::new();
    while let Ok(m) = mio.leer() {
        visto.extend(m.datos);
    }
    let visto = String::from_utf8_lossy(&visto);
    exigir(!visto.contains('s'), || format!("lo oculto se escribió en la terminal: {:?}", visto))?;
    mandar(0, Some('c'), true)?;
    let d = leer("> ", false)?;
    exigir(d.is_none(), || format!("ctrl+c debía dar nada: {:?}", d))?;
    let mut l = Lector(&[1, 0, 0]);
    exigir(l.u32().is_err(), || String::from("un cuerpo corto se leyó entero"))?;
    Ok(String::from("edición, historia, renglón oculto y ctrl+C por un canal"))
}

fn analisis() -> R {
    let falla = |e: String| Falla::texto(e);
    let t = analisis::analizar("x=1; escribir \"a $x\" 'b*' c* > s.txt && ver <s.txt | contar # fin").map_err(falla)?;
    exigir(t.len() == 3, || format!("tuberías: {}", t.len()))?;
    let escribir = &t[1].ordenes[0];
    let v = |n: &str| if n == "x" { String::from("1") } else { String::new() };
    let palabras: Vec<String> = escribir.palabras.iter().map(|p| p.texto(&v)).collect();
    igual(&palabras.join("|"), "escribir|a 1|b*|c*", "palabras")?;
    exigir(!escribir.palabras[2].expandir(&v).iter().any(|l| l.comodin), || String::from("un * entre comillas es comodín"))?;
    exigir(escribir.palabras[3].expandir(&v).iter().any(|l| l.comodin), || String::from("un * suelto no es comodín"))?;
    exigir(escribir.redirecciones.len() == 1 && escribir.redirecciones[0].0 == Redireccion::Hacia, || String::from("redirección"))?;
    exigir(t[2].si_bien && t[2].ordenes.len() == 2 && t[0].ordenes[0].asignaciones.len() == 1, || format!("&&, | o asignación: {:?}", t))?;
    for mal in ["escribir 'a", "ver |", "&& ver", "ver >", "a || b", "a &", "${x"] {
        exigir(analisis::analizar(mal).is_err(), || format!("«{}» se aceptó", mal))?;
    }
    Ok(String::from("comillas, variables, ; && | < > y errores de sintaxis"))
}

fn comodines() -> R {
    let letras = |s: &str| -> Vec<Letra> { s.chars().map(|c| Letra { c, comodin: c == '*' || c == '?' }).collect() };
    for (patron, nombre, si) in [("*.txt", "a.txt", true), ("*.txt", "a.txt.bak", false), ("a?c", "abc", true), ("a*b*c", "axxbyyc", true), ("a*", "b", false), ("*", "", true)] {
        exigir(rutas::coincide(&letras(patron), nombre) == si, || format!("«{}» con «{}»", patron, nombre))?;
    }
    let mut listar = |d: &str| -> Vec<String> {
        let v: &[&str] = match d {
            "/casa" => &["b.txt", "a.txt", ".oculto.txt", "fotos"],
            "/casa/fotos" => &["uno.jpg"],
            _ => &[],
        };
        v.iter().map(|s| s.to_string()).collect()
    };
    let mut expandir = |p: &str| rutas::expandir(&letras(p), "/casa", &mut listar).join(" ");
    igual(&expandir("*.txt"), "a.txt b.txt", "relativo y sin ocultos")?;
    igual(&expandir(".*"), ".oculto.txt", "ocultos")?;
    igual(&expandir("/casa/f*/*.jpg"), "/casa/fotos/uno.jpg", "dos tramos")?;
    igual(&expandir("*.no"), "*.no", "sin coincidencias")?;
    igual(&rutas::absoluta("/a/b", "../c/./d/.."), "/a/c", "ruta")?;
    igual(&rutas::absoluta("/", ".."), "/", "sobre la raíz")?;
    Ok(String::from("*, ?, ocultos, varios tramos y rutas"))
}

fn completado_permisos_y_texto() -> R {
    let c = |s: &str| completar::sitio(&s.chars().collect::<Vec<_>>());
    let s = c("ver a.txt && lis");
    exigir(s.es_orden && s.palabra == "lis" && s.desde == 13, || format!("orden: {:?}", s))?;
    let s = c("ver \"mis co");
    exigir(!s.es_orden && s.palabra == "mis co" && s.comilla == Some('"'), || format!("comillas: {:?}", s))?;
    let v = completar::candidatos(&["listar", "lanzar", "limpiar", "ver"], "li");
    igual(&completar::comun(&v), "li", "prefijo común")?;
    igual(&completar::escapar("a b*", None), "a\\ b\\*", "escapar")?;
    for (modo, antes, despues) in [("755", 0o000, 0o755), ("u+x", 0o644, 0o744), ("go-r", 0o644, 0o600), ("a=r", 0o777, 0o444), ("u+s,o+t", 0o755, 0o5755)] {
        let r = permisos::aplicar(modo, antes, false).map_err(Falla::texto)?;
        exigir(r == despues, || format!("{} sobre {:o} dio {:o}", modo, antes, r))?;
    }
    exigir(permisos::aplicar("rojo", 0, false).is_err(), || String::from("«rojo» se aceptó como modo"))?;
    igual(&permisos::texto(0o4750), "rwsr-x---", "permisos en letras")?;
    let mut d = Documento::de_texto("uno\n  dos\n");
    d.ir(1, 5);
    d.entrar();
    d.insertar('x');
    d.borrar_atras();
    igual(&d.texto(), "uno\n  dos\n  \n", "partir con sangría")?;
    d.cortar();
    exigir(d.buscar("n") && (d.fila, d.columna) == (0, 1), || format!("buscar dando la vuelta: {} {}", d.fila, d.columna))?;
    d.ir(1, 0);
    d.borrar_atras();
    igual(&d.texto(), "uno  dos\n", "unir renglones")?;
    Ok(String::from("tabulador, modos de permisos y el texto del editor"))
}

fn instalacion() -> R {
    let (a, b) = ([1; 16], [2; 16]);
    let v = instalador::anteriores(&[(1, b), (3, a), (4, a)], &a);
    exigir(v == [3, 4], || format!("anteriores: {:?}", v))?;
    let mib = (1 << 20) / 512;
    let libres = [(2048, 100 * mib), (900 * mib, 600 * mib), (3000 * mib, 600 * mib)];
    let elegido = instalador::elegir(&libres, 512).map_err(Falla::texto)?;
    exigir(elegido == libres[1], || format!("elegido: {:?}", elegido))?;
    exigir(instalador::elegir(&[(2048, 511 * mib)], 512).is_err(), || String::from("511 MiB alcanzaron"))?;
    exigir(instalador::elegir(&[], 512).is_err(), || String::from("sin huecos se eligió uno"))?;
    let elegidos = ["1", " 2 ", "0", "3", "", "x"].map(|t| instalador::elegido(t, 2));
    exigir(elegidos == [Some(0), Some(1), None, None, None, None], || format!("disco elegido: {:?}", elegidos))?;
    exigir(instalador::comprobar_clave(b"corta", 8, 1024).is_err() && instalador::comprobar_clave(b"bastante", 8, 1024).is_ok(), || String::from("largo de la clave"))?;
    exigir(instalador::PLAN.last() == Some(&instalador::Paso::Terminar), || String::from("el plan no termina entrando"))?;
    let (arranque, resto) = instalador::separar((2048, 2048 * mib), 512, instalador::MINIMO_ARRANQUE).map_err(Falla::texto)?;
    exigir(arranque.1 == 512 * mib && resto.0 == arranque.0 + arranque.1, || format!("separar: {:?} {:?}", arranque, resto))?;
    exigir(instalador::separar(libres[1], 512, instalador::MINIMO_ARRANQUE).is_err(), || String::from("600 MiB alcanzaron para las dos particiones"))?;

    let tamanos = [100u64 << 20, 1000 << 20].map(|n| instalador::tamano_arranque(n) >> 20);
    exigir(tamanos == [512, 1250], || format!("tamaño de la partición de arranque: {:?} MiB", tamanos))?;

    use instalador::uefi;
    let ruta = "\\EFI\\NUVAROK\\BOOTX64.EFI";
    let lugar = uefi::Lugar { numero: 1, primero: 2048, cantidad: 2 * mib, unica: a, ruta };
    let opcion = uefi::opcion("Nuvarok", &lugar);
    exigir(uefi::apunta_a(&opcion, &a, ruta) && uefi::apunta_a(&opcion, &a, &ruta.to_ascii_lowercase()), || format!("la opción de arranque no se reconoce: {:?}", opcion))?;
    exigir(!uefi::apunta_a(&opcion, &b, ruta) && !uefi::apunta_a(&opcion, &a, "\\EFI\\BOOT\\BOOTX64.EFI"), || String::from("reconoció otra partición u otro archivo"))?;
    let numeros = ["Boot0001", "Boot00aF", "BootOrder", "Boot001", "Boot00011"].map(uefi::numero);
    exigir(numeros == [Some(1), Some(0xAF), None, None, None], || format!("números de opción: {:?}", numeros))?;
    let ordenes = [uefi::orden(&[1, 0, 2, 0], 2, true), uefi::orden(&[1, 0, 2, 0], 2, false), uefi::orden(&[1, 0], 3, false)];
    exigir(ordenes == [[2, 0, 1, 0], [1, 0, 2, 0], [1, 0, 3, 0]], || format!("orden de arranque: {:?}", ordenes))?;
    Ok(String::from("partición anterior, espacio libre, claves, plan y opción de arranque (sin tocar discos)"))
}

fn gestores() -> R {
    let hay = ["pacman", "apt"];
    let elegidos = ["1", " apt ", "ninguno", "3", "yum", ""].map(|t| instalador::gestor_elegido(t, &hay));
    exigir(elegidos == [Some(Some(0)), Some(Some(1)), Some(None), None, None, None], || format!("{:?}", elegidos))?;
    Ok(String::from("número, nombre, «ninguno» y lo que no está"))
}

fn personalidades() -> R {
    let elegidas = ["1", " ninguna ", "linux", "2", "3", "windows", ""].map(instalador::personalidad_elegida);
    exigir(elegidas == [Some("linux"), Some("ninguna"), Some("linux"), Some("ninguna"), None, None, None], || format!("{:?}", elegidas))?;
    Ok(String::from("número, nombre y lo que no está"))
}

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("terminal: teclado, renglón, intérprete e instalador");
    informe.probar("Distribuciones de teclado", distribuciones);
    informe.probar("Bloqueos y atajos", bloqueos_y_atajos);
    informe.probar("Renglón de la terminal", renglon);
    informe.probar("Análisis de órdenes", analisis);
    informe.probar("Comodines y rutas", comodines);
    informe.probar("Completado, permisos y editor", completado_permisos_y_texto);
    informe.probar("Plan de la instalación", instalacion);
    informe.probar("Personalidad en la instalación", personalidades);
    informe.probar("Gestor de paquetes en la instalación", gestores);
}
