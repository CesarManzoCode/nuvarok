//! La lógica de los programas con ventana (`usuario/aplicaciones`), sin
//! ventanas: el texto del editor, deshacer, buscar, las rutas, el orden de la
//! lista y las claves protegidas. No toca ningún archivo ni aparato.

use alloc::format;
use alloc::string::String;
use alloc::vec;

use aplicaciones::texto::{Buffer, Pos};
use aplicaciones::{protegidas, rutas};

use crate::informe::{Informe, R, dice, exigir};

fn p(linea: usize, columna: usize) -> Pos {
    Pos { linea, columna }
}

fn editor() -> R {
    let mut b = Buffer::nuevo("uno\r\ndos ñandú\r\n");
    exigir(b.lineas() == 3 && b.largo(1) == 9 && !b.modificado(), || format!("al cargar: {} renglones", b.lineas()))?;
    let fin = b.reemplazar(p(0, 3), p(1, 3), "\nX\n", p(0, 3), false);
    exigir(b.texto() == "uno\r\nX\r\n ñandú\r\n" && fin == p(2, 0), || format!("al reemplazar: {:?} {:?}", b.texto(), fin))?;
    exigir(b.deshacer() == Some(p(0, 3)) && b.texto() == "uno\r\ndos ñandú\r\n" && !b.modificado(), || {
        format!("al deshacer: {:?}", b.texto())
    })?;
    b.rehacer();
    exigir(b.texto() == "uno\r\nX\r\n ñandú\r\n" && b.modificado(), || format!("al rehacer: {:?}", b.texto()))?;
    let mut t = Buffer::nuevo("");
    let mut c = p(0, 0);
    for letra in ["h", "o", "y", " ", "s", "i"] {
        c = t.reemplazar(c, c, letra, c, true);
    }
    t.deshacer();
    exigir(t.texto() == "hoy", || format!("deshacer lo tecleado por palabras dejó {:?}", t.texto()))?;
    t.marcar_guardado();
    t.reemplazar(p(0, 3), p(0, 3), "!", p(0, 3), true);
    exigir(t.modificado(), || String::from("un cambio tras guardar no cuenta"))?;
    t.deshacer();
    exigir(!t.modificado(), || String::from("deshacer hasta lo guardado sigue diciendo modificado"))?;
    Ok(dice("reemplazar varios renglones, deshacer, rehacer y saber si está guardado", "con ñ y CRLF"))
}

fn buscar_y_columnas() -> R {
    let b = Buffer::nuevo("Árbol\n\tárbol árbol");
    let q = "áRBOL";
    let pasos = [
        (b.buscar(q, p(0, 0), false), p(0, 0)),
        (b.buscar(q, p(0, 5), false), p(1, 1)),
        (b.buscar(q, p(1, 6), false), p(1, 7)),
        (b.buscar(q, p(1, 12), false), p(0, 0)),
        (b.buscar(q, p(1, 7), true), p(1, 1)),
        (b.buscar(q, p(0, 0), true), p(1, 7)),
    ];
    for (i, (hallado, esperado)) in pasos.iter().enumerate() {
        exigir(hallado.map(|h| h.0) == Some(*esperado), || format!("búsqueda {}: {:?}, se esperaba {:?}", i, hallado, esperado))?;
    }
    exigir(b.visual(1, 1) == 4 && b.columna(1, 2) == 0 && b.columna(1, 5) == 2, || String::from("columnas con tabulador mal"))?;
    exigir(b.a_la_vista(1, 2, 4) == "  ár", || format!("a la vista: {:?}", b.a_la_vista(1, 2, 4)))?;
    Ok(dice("buscar hacia los dos lados con vuelta y columnas con tabulador", format!("{} búsquedas", pasos.len())))
}

fn lista_y_rutas() -> R {
    let mut l = vec![(false, "b10"), (false, "B2"), (true, "zeta"), (false, "a"), (true, ".config")];
    l.sort_by(|a, b| rutas::comparar(a.0, a.1, b.0, b.1));
    let orden: alloc::vec::Vec<&str> = l.iter().map(|x| x.1).collect();
    exigir(orden == [".config", "zeta", "a", "B2", "b10"], || format!("orden: {:?}", orden))?;
    exigir(rutas::normalizar("/a/b", "../c/./d//") == "/a/c/d" && rutas::normalizar("/a", "/..") == "/", || {
        String::from("normalizar rutas falla")
    })?;
    exigir(rutas::padre("/a") == "/" && rutas::nombre("/a/b/") == "b", || String::from("padre o nombre fallan"))?;
    exigir(rutas::dentro("/a/b", "/a") && !rutas::dentro("/ab", "/a"), || String::from("«dentro de» falla"))?;
    let libre = rutas::nombre_libre("n.txt", |n| n == "n.txt" || n == "n (copia).txt");
    exigir(libre == "n (copia 2).txt", || format!("nombre de copia: {}", libre))?;
    let (t, f) = (rutas::tamano(1536), rutas::fecha(0, rutas::zona("-06:00")));
    exigir(t == "1.5 KiB" && f == "1969-12-31 18:00", || format!("tamaño {} y fecha {}", t, f))?;
    Ok(dice("orden de la lista, rutas, nombre de copia, tamaño y fecha con zona", format!("{:?}", orden)))
}

fn claves_protegidas() -> R {
    let escritas = protegidas::escritas("[ancla]\ndiscos = no # fuera\n#base = no\n[sistema]\nentrada_automatica = ana\n");
    let valor = |c: &str| escritas.iter().find(|x| x.0 == c).map(|x| x.1.as_str());
    exigir(
        valor("ancla.discos") == Some("no") && valor("ancla.base") == Some("si") && valor("sistema.entrada_automatica") == Some("ana"),
        || format!("leídas: {:?}", escritas),
    )?;
    exigir(protegidas::iguales("015", "15") && !protegidas::iguales("no", "si"), || String::from("comparar valores falla"))?;
    Ok(dice("lee del archivo las claves que piden super sudo", format!("{} claves", escritas.len())))
}

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("aplicaciones (lógica de los programas con ventana)");
    informe.probar("Texto del editor: cambios, deshacer y rehacer", editor);
    informe.probar("Texto del editor: buscar y columnas", buscar_y_columnas);
    informe.probar("Lista de archivos: orden y rutas", lista_y_rutas);
    informe.probar("Configuración: claves protegidas", claves_protegidas);
}
