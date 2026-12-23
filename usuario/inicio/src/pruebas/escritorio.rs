//! El escritorio sin tomar la pantalla: el mosaico, el daño, la rejilla de la
//! terminal, el dibujo píxel a píxel, los atajos, la lectura de estilos, las
//! ventanas, y cuánto tarda en componer un cuadro de 1920×1080.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use ::escritorio::atajos::{Accion, Atajos, Direccion};
use ::escritorio::compositor::{Compositor, Escena};
use ::escritorio::cursor::{self, Forma};
use ::escritorio::dano::Danos;
use ::escritorio::dibujo::efectos::{Desenfoque, Sentido, Sombra, caja};
use ::escritorio::dibujo::rejilla::Rejilla;
use ::escritorio::dibujo::{Lienzo, Rect, mezclar, mezclar_opaco};
use ::escritorio::entorno::Tecla;
use ::escritorio::estilo::{Aspecto, Estilo};
use ::escritorio::gestor::{Contenido, Gestor, Medidas, Zona};
use ::escritorio::mosaico::Arbol;
use ::escritorio::paneles::{Avisos, DatosBarra, armar_barra};
use biblioteca as nv;
use nv::tiempo::Instante;

use crate::informe::{Falla, Informe, R, dice, exigir};

const ANCHO: i32 = 1920;
const ALTO: i32 = 1080;

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("escritorio (sin tomar la pantalla)");
    informe.probar("mosaico: partir, repartir y cerrar", mosaico);
    informe.probar("daño: juntar y recortar", dano);
    informe.probar("rejilla de la terminal: texto, colores e historia", rejilla);
    informe.probar("dibujo: mezcla sin dividir igual a la exacta", mezcla);
    informe.probar("dibujo: formas, sombra y desenfoque", formas);
    informe.probar("atajos: de fábrica y configurados", atajos);
    informe.probar("estilos: estético, sencillo y crudo", estilos);
    informe.probar("ventanas: foco, espacios y pantalla completa", ventanas);
    informe.probar("composición: píxeles exactos en estilo sencillo", exacta);
    informe.probar_con("composición 1920×1080 con tres ventanas y todos los efectos", medir);
}

fn mosaico() -> R {
    let area = Rect::nuevo(0, 0, 1000, 600);
    let mut a = Arbol::default();
    a.insertar(1, None);
    a.insertar(2, Some(1));
    a.insertar(3, Some(2));
    let v = a.repartir(area, 10);
    let de = |id: u32| v.iter().find(|x| x.0 == id).map(|x| x.1).unwrap_or_default();
    let (uno, dos, tres) = (de(1), de(2), de(3));
    exigir(v.len() == 3, || format!("repartió {} lugares, no 3", v.len()))?;
    for (r, otro) in [(uno, dos), (uno, tres), (dos, tres)] {
        exigir(r.cruzar(&otro).vacio(), || format!("se pisan {:?} y {:?}", r, otro))?;
    }
    exigir(v.iter().all(|x| x.1.cruzar(&area) == x.1), || String::from("alguno sale del área"))?;
    exigir(dos.x == uno.derecha() + 10, || format!("separación entre 1 y 2: {}", dos.x - uno.derecha()))?;
    exigir(tres.y == dos.abajo() + 10, || format!("la mitad alta no se partió a lo alto: {:?} {:?}", dos, tres))?;
    a.quitar(2);
    let v = a.repartir(area, 10);
    let tres = v.iter().find(|x| x.0 == 3).map(|x| x.1).unwrap_or_default();
    exigir(v.len() == 2 && tres.alto == 600, || format!("al cerrar la 2 quedó {:?}", v))?;
    Ok(dice("tres ventanas y cerrar la segunda", format!("{:?}", tres)))
}

fn dano() -> R {
    let mut d = Danos::nuevos(1000, 1000);
    d.agregar(Rect::nuevo(0, 0, 10, 10));
    d.agregar(Rect::nuevo(500, 500, 10, 10));
    exigir(d.zonas().len() == 2, || format!("dos lejanos dieron {:?}", d.zonas()))?;
    d.agregar(Rect::nuevo(5, 5, 10, 10));
    exigir(d.zonas().len() == 2 && d.zonas().contains(&Rect::nuevo(0, 0, 15, 15)), || format!("uno que pisa: {:?}", d.zonas()))?;
    d.agregar(Rect::nuevo(2000, 0, 10, 10));
    exigir(d.zonas().len() == 2, || String::from("lo de fuera de la pantalla no se descartó"))?;
    for i in 0..40 {
        d.agregar(Rect::nuevo(i * 23 % 900, 20 + i * 97 % 900, 2, 2));
    }
    exigir(d.zonas().len() <= 12, || format!("quedaron {} zonas", d.zonas().len()))?;
    d.todo();
    exigir(d.zonas() == [Rect::nuevo(0, 0, 1000, 1000)], || format!("todo: {:?}", d.zonas()))?;
    Ok(dice("43 rectángulos", "nunca más de 12 zonas"))
}

fn renglon_de(r: &Rejilla, fila: u32) -> String {
    let (columnas, _) = r.tamano();
    let s: String = (0..columnas).map(|c| r.celda(c, fila).c).collect();
    String::from(s.trim_end())
}

fn rejilla() -> R {
    let mut r = Rejilla::nueva(20, 5);
    r.colores(0xffc0_caf5, 0xff1a_1b26);
    r.escribir("hola\r\n\x1b[31mrojo\x1b[0m\tfin\r\nabc\x08X");
    exigir(renglon_de(&r, 0) == "hola", || format!("renglón 0: «{}»", renglon_de(&r, 0)))?;
    exigir(renglon_de(&r, 1) == "rojo    fin", || format!("renglón 1: «{}»", renglon_de(&r, 1)))?;
    exigir(renglon_de(&r, 2) == "abX", || format!("renglón 2: «{}»", renglon_de(&r, 2)))?;
    let (rojo, propio) = (r.celda(0, 1).frente, r.celda(9, 1).frente);
    exigir(rojo == 0xffaa_0000 && propio == 0xffc0_caf5, || format!("colores {:#x} y {:#x}", rojo, propio))?;
    exigir(r.cursor() == Some((3, 2)), || format!("cursor en {:?}", r.cursor()))?;
    r.escribir("\x1b[2J\x1b[1;1H");
    for i in 0..30 {
        r.escribir(&format!("\r\nn{}", i));
    }
    exigir(renglon_de(&r, 4) == "n29", || format!("último renglón «{}»", renglon_de(&r, 4)))?;
    r.desplazar(3);
    exigir(renglon_de(&r, 4) == "n26" && r.cursor().is_none(), || format!("3 atrás: «{}»", renglon_de(&r, 4)))?;
    r.desplazar(-3);
    r.cambiar_tamano(10, 3);
    exigir(renglon_de(&r, 2) == "n29", || format!("al encoger: «{}»", renglon_de(&r, 2)))?;
    Ok(dice("secuencias, historia y cambio de tamaño", "como se esperaba"))
}

fn mezcla() -> R {
    let colores = [0xff00_0000, 0xffff_ffff, 0xff12_80fe, 0x80ff_0040, 0x0140_c07f, 0xfe33_6699];
    let mut n = 0u32;
    for debajo in colores.map(|c| c | 0xff00_0000) {
        for encima in colores {
            for cobertura in 0..=255 {
                let (a, b) = (mezclar(debajo, encima, cobertura), mezclar_opaco(debajo, encima, cobertura));
                exigir(a == b, || format!("{:#010x} sobre {:#010x} al {}: {:#010x} y {:#010x}", encima, debajo, cobertura, a, b))?;
                n += 1;
            }
        }
    }
    Ok(dice("comparar mezclas", format!("{} iguales", n)))
}

fn formas() -> R {
    let mut p = vec![0xff00_0000u32; 100 * 100];
    let mut l = Lienzo::nuevo(&mut p, 100, 100, 100).ok_or_else(|| Falla::texto("no hay lienzo"))?;
    l.redondo(Rect::nuevo(10, 10, 40, 40), 10, 0xffff_0000);
    l.llenar(Rect::nuevo(60, 60, 10, 10), 0x80ff_ffff);
    l.degradado(Rect::nuevo(0, 80, 100, 20), 0xff20_2020, 0xff20_2020, Sentido::Diagonal);
    exigir(p[30 * 100 + 30] == 0xffff_0000, || format!("centro redondo {:#x}", p[30 * 100 + 30]))?;
    exigir(p[10 * 100 + 10] == 0xff00_0000, || format!("esquina redonda {:#x}", p[10 * 100 + 10]))?;
    exigir(p[65 * 100 + 65] == 0xff80_8080, || format!("blanco a medias {:#x}", p[65 * 100 + 65]))?;
    exigir(p[90 * 100 + 37] == 0xff20_2020, || format!("degradado de un color {:#x}", p[90 * 100 + 37]))?;

    let mut q = vec![0xffff_ffffu32; 100 * 100];
    let mut l = Lienzo::nuevo(&mut q, 100, 100, 100).ok_or_else(|| Falla::texto("no hay lienzo"))?;
    Sombra::nueva(8, 16, 120).dibujar(&mut l, Rect::nuevo(30, 30, 40, 40), 0);
    let (cerca, lejos) = (q[50 * 100 + 28] & 0xff, q[50 * 100 + 16] & 0xff);
    exigir(q[50 * 100 + 50] == 0xffff_ffff, || String::from("la sombra oscureció bajo la ventana"))?;
    exigir(cerca < lejos && q[2 * 100 + 2] == 0xffff_ffff, || format!("sombra: cerca {} lejos {}", cerca, lejos))?;

    let mut uno = vec![0xff40_8020u32; 64 * 48];
    let mut aux = Vec::new();
    caja(&mut uno, 64, 48, 5, 3, &mut aux);
    exigir(uno.iter().all(|&c| c == 0xff40_8020), || String::from("la caja cambia un color liso"))?;
    let mut borroso = Vec::new();
    Desenfoque::default().aplicar(&uno, 64, Rect::nuevo(3, 3, 41, 33), &mut borroso);
    exigir(borroso.len() == 41 * 33 && borroso.iter().all(|&c| c == 0xff40_8020), || String::from("el desenfoque cambia un color liso"))?;
    Ok(dice("redondo, mezcla, degradado, sombra y desenfoque", "píxeles exactos"))
}

fn tecla(codigo: u16, superior: bool, mayus: bool) -> Tecla {
    Tecla { codigo, superior, mayus, presionada: true, ..Tecla::default() }
}

fn atajos() -> R {
    let f = Atajos::fabrica();
    let casos = [
        (tecla(0x28, true, false), Accion::Abrir(String::from("terminal"))),
        (tecla(0x14, true, false), Accion::Cerrar),
        (tecla(0x50, true, false), Accion::Foco(Direccion::Izquierda)),
        (tecla(0x4f, true, true), Accion::Mover(Direccion::Derecha)),
        (tecla(0x20, true, false), Accion::Espacio(2)),
        (tecla(0x26, true, true), Accion::Llevar(8)),
        (tecla(0x08, true, true), Accion::SalirDelEscritorio),
    ];
    for (t, debe) in &casos {
        exigir(f.buscar(t) == Some(debe), || format!("código {:#x}: {:?} y no {:?}", t.codigo, f.buscar(t), debe))?;
    }
    exigir(f.buscar(&tecla(0x14, false, false)).is_none(), || String::from("q sin super es un atajo"))?;
    let configurados = [("super+q", "abrir editor"), ("super+menos", "cerrar"), ("super+zz", "cerrar"), ("super+a", "volar")];
    let (mios, problemas) = Atajos::de(configurados.into_iter());
    // Sin ser la inglesa, el menos está donde la inglesa tiene la barra.
    exigir(mios.buscar(&tecla(0x38, true, false)) == Some(&Accion::Cerrar), || String::from("super+menos no se reconoce"))?;
    let q = mios.buscar(&tecla(0x14, true, false));
    exigir(q == Some(&Accion::Abrir(String::from("editor"))), || format!("super+q configurado: {:?}", q))?;
    exigir(problemas.len() == 2, || format!("problemas: {:?}", problemas))?;
    Ok(dice("atajos", format!("{} de fábrica; lo mal escrito se dice", f.0.len())))
}

fn de_pares<'a>(pares: &'a [(&'a str, &'a str)]) -> Estilo {
    Estilo::de(|c| pares.iter().find(|p| p.0 == c).map(|p| p.1))
}

fn estilos() -> R {
    let f = Estilo::fabrica();
    exigir(f.aspecto == Aspecto::Estetico && f.separacion == 8 && f.radio == 12 && f.desenfoque, || format!("fábrica: {:?}", f))?;
    let mio = de_pares(&[("escritorio.separacion", "3"), ("escritorio.borde_activo", "#ff0000"), ("hora.zona", "+05:30")]);
    exigir(mio.separacion == 3 && mio.borde_activo == 0xffff_0000 && mio.zona == 330, || {
        format!("leído: {} {:#x} {}", mio.separacion, mio.borde_activo, mio.zona)
    })?;
    let s = de_pares(&[("escritorio.estilo", "sencillo")]);
    exigir(s.radio == 0 && !s.sombra && !s.desenfoque && !s.animaciones && s.opacidad_inactiva == 255, || {
        String::from("sencillo conserva efectos")
    })?;
    let c = de_pares(&[("escritorio.estilo", "crudo")]);
    exigir(c.fondo() == 0xffff_ffff && c.texto() == 0xff00_0000 && !c.degradado && c.radio == 0, || {
        format!("crudo: fondo {:#x} texto {:#x}", c.fondo(), c.texto())
    })?;
    let malo = de_pares(&[("escritorio.separacion", "mucha"), ("escritorio.escala", "90")]);
    exigir(malo.separacion == 8 && malo.escala == 4, || format!("valores malos: {} {}", malo.separacion, malo.escala))?;
    Ok(dice("tres estilos y valores mal escritos", "leídos"))
}

fn ventanas() -> R {
    let estilo = de_pares(&[("escritorio.animaciones", "no")]);
    let mut g = Gestor::nuevo(Medidas::de(&estilo, ANCHO, ALTO));
    let uno = g.crear("uno", (600, 400), false, 0);
    let dos = g.crear("dos", (600, 400), false, 0);
    let marco = |g: &Gestor, id| g.ventana(id).map(|v| v.marco).unwrap_or_default();
    let (a, b) = (marco(&g, uno), marco(&g, dos));
    let area = g.medidas.area();
    exigir(a.cruzar(&b).vacio() && a.x < b.x && a.cruzar(&area) == a && b.cruzar(&area) == b, || format!("{:?} {:?}", a, b))?;
    exigir(g.foco() == Some(dos), || format!("foco {:?}", g.foco()))?;
    g.foco_hacia(Direccion::Izquierda, 0);
    exigir(g.foco() == Some(uno), || format!("foco a la izquierda: {:?}", g.foco()))?;
    g.mover_hacia(Direccion::Derecha, 0);
    exigir(marco(&g, uno).x > marco(&g, dos).x, || String::from("mover no intercambió"))?;
    let centro = marco(&g, uno);
    let golpe = g.golpe(centro.x + centro.ancho / 2, centro.y + centro.alto / 2);
    exigir(matches!(golpe, Some((id, Zona::Contenido(..))) if id == uno), || format!("golpe en el centro: {:?}", golpe))?;
    g.alternar_completa(uno, 0);
    exigir(marco(&g, uno) == g.medidas.pantalla, || format!("completa: {:?}", marco(&g, uno)))?;
    g.alternar_completa(uno, 0);
    g.llevar(uno, 1, 0);
    exigir(marco(&g, dos) == area, || format!("la que queda no llena: {:?}", marco(&g, dos)))?;
    g.ir_a(1, 0);
    exigir(g.foco() == Some(uno), || format!("en el espacio 2: {:?}", g.foco()))?;
    let dialogo = g.crear("diálogo", (300, 200), true, 0);
    exigir(g.ventana(dialogo).is_some_and(|v| v.flotante), || String::from("el diálogo no flota"))?;
    g.quitar(dialogo, 0);
    g.quitar(uno, 0);
    exigir(g.foco().is_none() && g.cuantas() == 1, || format!("al cerrar quedan {}", g.cuantas()))?;
    Ok(dice("mosaico, mover, pantalla completa, espacios y diálogo", "como se esperaba"))
}

fn contenido(g: &mut Gestor, id: u32, color: u32) -> Result<(), Falla> {
    let (ancho, alto) = g.tamano_cliente(id).ok_or_else(|| Falla::texto("la ventana no existe"))?;
    let v = g.ventana_mut(id).ok_or_else(|| Falla::texto("la ventana no existe"))?;
    v.contenido = Contenido { pixeles: vec![color; (ancho * alto) as usize], ancho, alto, translucido: false };
    Ok(())
}

fn exacta() -> R {
    let estilo = de_pares(&[("escritorio.estilo", "sencillo"), ("escritorio.fondo", "color")]);
    let mut g = Gestor::nuevo(Medidas::de(&estilo, 640, 480));
    let id = g.crear("x", (300, 200), false, 0);
    contenido(&mut g, id, 0xff11_2233)?;
    let mut items = Vec::new();
    g.escena(0, &mut items);
    let avisos = Avisos::default();
    let escena = Escena { estilo: &estilo, gestor: &g, items: &items, barra: None, menu: None, hijas: &[], avisos: &avisos, puntero: None };
    let mut c = Compositor::nuevo(640, 480, &estilo).ok_or_else(|| Falla::texto("sin memoria"))?;
    let mut d = Danos::nuevos(640, 480);
    d.todo();
    c.preparar(&escena, &mut d);
    c.pintar(&escena, &d);
    let v = g.ventana(id).ok_or_else(|| Falla::texto("la ventana no existe"))?;
    let (marco, area) = (v.marco, g.cliente(v, v.marco));
    let en = |x: i32, y: i32| c.pixeles()[(y * 640 + x) as usize];
    let margen = en(2, 478);
    exigir(margen == estilo.fondo_1, || format!("margen {:#x}", margen))?;
    let dentro = en(area.x + area.ancho / 2, area.y + area.alto / 2);
    exigir(dentro == 0xff11_2233, || format!("contenido {:#x}", dentro))?;
    let borde = en(marco.x, marco.y + marco.alto / 2);
    exigir(borde == estilo.borde_activo, || format!("borde {:#x}", borde))?;
    Ok(dice("fondo, borde y contenido", "sus colores exactos"))
}

fn medir(detalle: &mut Vec<String>) -> R {
    let estilo = de_pares(&[("escritorio.animacion_ms", "0"), ("escritorio.opacidad_activa", "95")]);
    let desde = Instante::ahora();
    let mut c = Compositor::nuevo(ANCHO, ALTO, &estilo).ok_or_else(|| Falla::texto("sin memoria para 1920×1080"))?;
    let preparar = desde.transcurrido().como_us();
    let mut g = Gestor::nuevo(Medidas::de(&estilo, ANCHO, ALTO));
    let uno = g.crear("Terminal", (900, 900), false, 0);
    let dos = g.crear("Archivos", (900, 900), false, 0);
    // La tercera flota encima: obliga a desenfocar lo que tiene debajo.
    let tres = g.crear("Diálogo", (800, 500), true, 0);
    for (id, color) in [(uno, 0xff1a_1b26), (dos, 0xff24_283b), (tres, 0xff30_3446)] {
        contenido(&mut g, id, color)?;
    }
    let mut items = Vec::new();
    g.escena(0, &mut items);
    let datos = DatosBarra { actual: 0, ocupados: 1, titulo: "Diálogo", uso: Some((12, 3)), hora: Some((12, 34)), levantado: false };
    let barra = armar_barra(&estilo, g.medidas.barra_rect(), &datos);
    let mut avisos = Avisos::default();
    avisos.poner("Aviso", "un aviso a la vista mientras se mide", 0);
    let (imagen, _) = cursor::imagen(Forma::Flecha, 1);
    let escena = Escena {
        hijas: &[],
        estilo: &estilo,
        gestor: &g,
        items: &items,
        barra: Some(&barra),
        menu: None,
        avisos: &avisos,
        puntero: Some((960, 540, &imagen)),
    };
    let mut d = Danos::nuevos(ANCHO, ALTO);
    let mut cuadro = |c: &mut Compositor, zona: Option<Rect>, veces: u64| {
        let desde = Instante::ahora();
        for _ in 0..veces {
            d.limpiar();
            match zona {
                Some(r) => d.agregar(r),
                None => d.todo(),
            }
            c.preparar(&escena, &mut d);
            c.pintar(&escena, &d);
        }
        desde.transcurrido().como_us() / veces
    };
    let entero = cuadro(&mut c, None, 10);
    let mut primero = Vec::new();
    primero.try_reserve_exact(c.pixeles().len()).map_err(|_| Falla::texto("sin memoria para comparar"))?;
    primero.extend_from_slice(c.pixeles());
    let lugar = |id| g.ventana(id).map(|v| v.marco).unwrap_or_default();
    // Un renglón en una ventana sin nada encima, y otro bajo el diálogo.
    let libre = lugar(uno);
    let suelto = cuadro(&mut c, Some(Rect::nuevo(libre.x + 30, libre.y + 40, 200, 16)), 20);
    let debajo = lugar(tres);
    let tapado = cuadro(&mut c, Some(Rect::nuevo(debajo.x + 20, debajo.y + 60, 200, 16)), 20);
    let puntero = cuadro(&mut c, Some(Rect::nuevo(40, 1000, 64, 64)), 50);
    let distintos = primero.iter().zip(c.pixeles()).filter(|(a, b)| a != b).count();
    detalle.push(format!("fondo, desenfoque y sombra calculados una vez: {} µs", preparar));
    detalle.push(format!("renglón sin nada encima: {} µs; bajo el diálogo: {} µs; fondo libre: {} µs", suelto, tapado, puntero));
    exigir(distintos == 0, || format!("repintar por zonas cambió {} píxeles frente al cuadro entero", distintos))?;
    exigir(entero < 200_000, || format!("un cuadro entero tarda {} µs", entero))?;
    Ok(dice("cuadro entero (todo dañado)", format!("{} µs", entero)))
}
