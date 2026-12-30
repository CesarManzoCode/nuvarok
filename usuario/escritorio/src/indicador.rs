//! El indicador en pantalla (volumen, brillo, micrófono, distribución y
//! bloqueos) y la ventana de candidatas del método de entrada.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Que};
use entorno::ajustes::Ajustes;

use crate::estilo::Estilo;
use crate::lamina;

pub const CUALES: [&str; 6] = ["volumen", "silencio", "microfono", "brillo", "distribucion", "bloqueos"];

/// Lo que se indica.
#[derive(Clone, Debug, Default)]
pub struct Indicacion {
    pub nombre: String,
    pub valor: String,
    /// Cuánto va de la barra, de 0 a 100.
    pub barra: Option<i32>,
}

/// Si ese aviso de cambio está puesto.
pub fn puesto(a: &Ajustes, cual: &str) -> bool {
    a.si("indicador.activo", false)
        && a.texto("indicador.cuales").is_none_or(|l| l.split(',').any(|c| c.trim() == cual))
}

pub fn arbol(a: &Ajustes, i: &Indicacion, icono: Option<String>) -> Nodo {
    let formato = a.texto("indicador.formato").unwrap_or("{nombre} {valor}");
    let texto = formato.replace("{nombre}", &i.nombre).replace("{valor}", &i.valor);
    let mut columna = alloc::vec![Nodo::texto(0, "indicador", "texto", texto.trim())];
    if let Some(v) = i.barra.filter(|_| a.si("indicador.barra", true)) {
        columna.push(Nodo::nuevo(0, "indicador", "barra", Que::Progreso { milesimas: v.clamp(0, 100) * 10, vertical: false }));
    }
    let mut columna = Nodo::caja("indicador", "partes", columna);
    (columna.vertical, columna.crece, columna.separacion) = (true, true, 8);
    let mut fila = alloc::vec![columna];
    if let Some(r) = icono {
        fila.insert(0, Nodo::nuevo(0, "indicador", "icono", Que::Imagen(r)));
    }
    let mut ventana = Nodo::caja("indicador", "ventana", fila);
    ventana.separacion = 12;
    lamina::enmarcar("indicador", ventana)
}

pub fn vestir(a: &mut Ajustes, estilo: &Estilo, escala_c: i32) {
    let pt = |px: i32| (px * 100 / escala_c.max(1)).to_string();
    let mut pon = |objeto: &str, clave: &str, valor: &str| lamina::defecto(a, "indicador", objeto, "", clave, valor);
    pon("ventana", "fondo", &lamina::con_alfa(estilo.fondo(), 0xf0));
    pon("ventana", "radio", &pt(estilo.radio));
    pon("ventana", "borde", &pt(estilo.borde.max(1)));
    pon("ventana", "borde_color", &lamina::color(estilo.acento()));
    pon("ventana", "relleno", "12 16");
    pon("ventana", "ancho", "240");
    pon("texto", "alinear", "centro");
    pon("barra", "color", &lamina::color(estilo.acento()));
    pon("barra", "fondo", &lamina::color(estilo.realce()));
    pon("barra", "radio", "4");
    pon("barra", "alto", "8");
    pon("icono", "ancho", "32");
    pon("icono", "alto", "32");
    // Al final: puesto antes, taparía el color de cada parte.
    lamina::base(a, "indicador", estilo.texto());
}

/// La ventana de candidatas: lo que se compone y las candidatas, numeradas
/// como se eligen.
pub fn candidatas(a: &Ajustes, panel: &teclado::Panel) -> Nodo {
    let formato = a.texto("candidatas.formato").unwrap_or("{metodo}  {preedicion}");
    let numeradas = a.si("candidatas.numeradas", true);
    let mut partes = Vec::new();
    if !formato.is_empty() {
        let titulo = formato.replace("{metodo}", panel.metodo).replace("{preedicion}", &panel.preedicion);
        partes.push(Nodo::texto(0, "candidatas", "titulo", &titulo));
    }
    let opciones = panel
        .candidatas
        .iter()
        .take(32)
        .enumerate()
        .map(|(i, c)| {
            let texto = if numeradas { format!("{}. {}", i + 1, c) } else { c.to_string() };
            let mut n = Nodo::texto(0, "candidatas", "opcion", &texto);
            if i == panel.elegida {
                n.estados.push(String::from("elegida"));
            }
            n
        })
        .collect();
    let mut lista = Nodo::caja("candidatas", "lista", opciones);
    lista.vertical = a.texto("candidatas.disposicion") != Some("horizontal");
    partes.push(lista);
    let mut ventana = Nodo::caja("candidatas", "ventana", partes);
    ventana.vertical = true;
    lamina::enmarcar("candidatas", ventana)
}

pub fn vestir_candidatas(a: &mut Ajustes, estilo: &Estilo, escala_c: i32) {
    let pt = |px: i32| (px * 100 / escala_c.max(1)).to_string();
    let e = estilo.escala;
    let acento = lamina::color(estilo.acento());
    let mut pon = |objeto: &str, estado: &str, clave: &str, valor: &str| lamina::defecto(a, "candidatas", objeto, estado, clave, valor);
    pon("ventana", "", "fondo", &lamina::con_alfa(estilo.fondo(), 0xf8));
    pon("ventana", "", "radio", &pt(estilo.radio));
    pon("ventana", "", "borde", &pt(estilo.borde.max(1)));
    pon("ventana", "", "borde_color", &acento);
    pon("ventana", "", "relleno", &format!("{} {}", pt(8), pt(10)));
    pon("ventana", "", "ancho_minimo", &pt(160 * e));
    pon("titulo", "", "color", &acento);
    pon("titulo", "", "alto_minimo", &pt(16 * e + 4));
    pon("titulo", "", "relleno", &format!("0 {}", pt(4)));
    pon("opcion", "", "alto_minimo", &pt(16 * e + 4));
    pon("opcion", "", "relleno", &format!("0 {}", pt(3)));
    pon("opcion", "", "borde", &pt(1));
    pon("opcion", "elegida", "borde_color", &acento);
    // Al final: puesto antes, taparía el color de cada parte.
    lamina::base(a, "candidatas", estilo.texto());
}
