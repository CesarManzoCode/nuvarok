//! El aspecto de cada control, leído una vez de la configuración: lo de fábrica
//! sale del tema (así se ve como siempre) y encima va lo escrito en `[programa]`
//! y en la sección de cada control.

use alloc::borrow::Cow;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use aspecto::valores::{Adorno, Alinear};
use aspecto::{CLAVES, Caja, Fuente, Pintura, Recursos};
use dibujo::formas::{CIRCULO, Trazo};
use entorno::ajustes::Ajustes;
use entorno::ventanas::Tema;
use letras::Letra;

/// Cada control tiene su sección, en el orden de `SECCIONES`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Boton,
    Campo,
    Lista,
    Fila,
    Encabezado,
    Pestana,
    Casilla,
    Menu,
    Dialogo,
    Desplazamiento,
    BarraEstado,
    Separador,
    Medidor,
    Grafico,
    Emergente,
}

pub const SECCIONES: [(Control, &str); 15] = [
    (Control::Boton, "boton"),
    (Control::Campo, "campo"),
    (Control::Lista, "lista"),
    (Control::Fila, "fila"),
    (Control::Encabezado, "encabezado"),
    (Control::Pestana, "pestana"),
    (Control::Casilla, "casilla"),
    (Control::Menu, "menu"),
    (Control::Dialogo, "dialogo"),
    (Control::Desplazamiento, "desplazamiento"),
    (Control::BarraEstado, "barra_estado"),
    (Control::Separador, "separador"),
    (Control::Medidor, "medidor"),
    (Control::Grafico, "grafico"),
    (Control::Emergente, "emergente"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Estado {
    Normal,
    Encima,
    Apretado,
    Foco,
    Elegido,
    Apagado,
}

const ESTADOS: [(Estado, &str); 6] = [
    (Estado::Normal, ""),
    (Estado::Encima, "encima"),
    (Estado::Apretado, "apretado"),
    (Estado::Foco, "foco"),
    (Estado::Elegido, "elegido"),
    (Estado::Apagado, "apagado"),
];

/// Una caja que se pinta con las tres operaciones de siempre.
#[derive(Clone, Copy)]
pub struct Sencilla {
    /// 0 = sin fondo.
    pub fondo: u32,
    /// 0 = sin borde.
    pub borde: u32,
    pub grueso: i32,
    pub radio: i32,
}

pub struct Estilo {
    pub caja: Caja,
    pub sencilla: Option<Sencilla>,
    /// Si el texto es la letra de puntos a escala entera, sin adornos.
    pub puntos: bool,
    /// El color del texto y de lo que el control pinta con `color`.
    pub color: u32,
    pub letra: Rc<RefCell<Letra>>,
}

fn liso(p: &Pintura) -> Option<u32> {
    match (&p.de, &p.hacia) {
        (Fuente::Color(c), None) => Some(*c),
        (Fuente::Nada, None) => Some(0),
        _ => None,
    }
}

fn igual_todos(v: [i32; 4]) -> bool {
    v.iter().all(|x| *x == v[0])
}

impl Estilo {
    fn nuevo(caja: Caja, tema: &Tema, recursos: &mut Recursos) -> Estilo {
        let color = liso(&caja.color).unwrap_or(tema.texto);
        let sencilla = (|| {
            let fondo = liso(&caja.fondo)?;
            let borde = if caja.borde == [0; 4] { 0 } else { liso(&caja.borde_color)? };
            let simple = igual_todos(caja.borde)
                && igual_todos(caja.radio)
                && caja.radio_potencia == CIRCULO
                && matches!(caja.borde_estilo, Trazo::Solido)
                && caja.opacidad == 100
                && caja.sombra.lista().is_empty()
                && caja.sombra_interior.lista().is_empty()
                && caja.desenfoque.is_none()
                && caja.desplazar == (0, 0)
                && caja.tamano_visto == 100;
            simple.then_some(Sencilla { fondo, borde, grueso: caja.borde[0], radio: caja.radio[0] })
        })();
        let p = &caja.letra;
        let puntos = caja.escala % 100 == 0
            && p.tamano == 16 * caja.escala
            && p.familias.len() == 1
            && p.familias[0] == "puntos"
            && p.peso == 400
            && !p.cursiva
            && p.espaciado == 0
            && caja.letra_adorno == Adorno::Nada
            && caja.texto_sombra.lista().is_empty()
            && caja.alinear == Alinear::Izquierda
            && caja.opacidad == 100
            && liso(&caja.color).is_some();
        let letra = recursos.letra(&caja.letra);
        Estilo { caja, sencilla, puntos, color, letra }
    }
}

/// Una caja con la imagen de `ruta` entera dentro; `None` si la ruta no se
/// puede escribir como pintura o la imagen no se entiende.
pub fn imagen(ruta: &str, tema: &Tema, recursos: &mut Recursos) -> Option<Rc<Estilo>> {
    if ruta.contains([',', '(', ')']) {
        return None;
    }
    let mut caja = Caja::vacia(100);
    caja.aplicar("fondo", &format!("imagen({}, contener)", ruta), recursos).ok()?;
    Some(Rc::new(Estilo::nuevo(caja, tema, recursos)))
}

/// Todo el aspecto de la ventana, y los textos que la persona cambió.
pub struct Estilos {
    /// El fondo de la ventana.
    pub ventana: Rc<Estilo>,
    /// El texto suelto: la letra del programa.
    pub texto: Rc<Estilo>,
    controles: Vec<[Rc<Estilo>; 6]>,
    /// Qué estados se ven distintos en cada control.
    distintos: Vec<[bool; 6]>,
    textos: Vec<(String, String)>,
    /// Si al pasar por un botón se dice qué hace.
    pub emergentes: bool,
    /// En centésimas.
    pub escala: i32,
}

/// Las claves de letra, que `[programa]` da a todos los controles.
const DE_LETRA: [&str; 8] = [
    "letra",
    "letra_tamano",
    "letra_peso",
    "letra_cursiva",
    "letra_espaciado",
    "letra_adorno",
    "letra_ligaduras",
    "texto_sombra",
];

fn aplicar<'a>(c: &mut Caja, claves: &[&str], dar: impl Fn(&str) -> Option<&'a str>, recursos: &mut Recursos) {
    for k in claves {
        if let Some(v) = dar(k).filter(|v| !v.is_empty())
            && let Err(e) = c.aplicar(k, v, recursos)
        {
            biblioteca::eprintln!("aplicaciones: {}: {}", k, e);
        }
    }
}

/// Lo de fábrica de un control en un estado; `true` si difiere del normal.
fn de_fabrica(c: &mut Caja, control: Control, estado: Estado, t: &Tema, e: i32, radio: i32) -> bool {
    use Control::*;
    let fondo = |c: &mut Caja, v: u32| c.fondo = Pintura::color(v);
    let texto = |c: &mut Caja, v: u32| c.color = Pintura::color(v);
    let borde = |c: &mut Caja, v: u32| {
        c.borde = [e; 4];
        c.borde_color = Pintura::color(v);
    };
    if estado == Estado::Normal {
        c.radio = [radio; 4];
        texto(c, t.texto);
        match control {
            Boton | Pestana | Casilla => fondo(c, t.realce),
            Campo => {
                fondo(c, t.realce);
                borde(c, t.tenue);
            }
            Menu | Dialogo | Emergente => {
                fondo(c, t.fondo);
                borde(c, t.acento);
            }
            Desplazamiento => {
                fondo(c, t.fondo);
                texto(c, t.tenue);
            }
            Encabezado | BarraEstado | Separador => texto(c, t.tenue),
            Medidor | Grafico => {
                fondo(c, t.realce);
                texto(c, t.acento);
                if control == Grafico {
                    c.radio = [0; 4];
                }
            }
            Lista | Fila => {}
        }
        return true;
    }
    match (control, estado) {
        (Boton | Pestana | Casilla, Estado::Foco | Estado::Elegido) => borde(c, t.acento),
        (Campo, Estado::Foco) => borde(c, t.acento),
        (Fila, Estado::Elegido) => fondo(c, t.realce),
        (Desplazamiento, Estado::Elegido | Estado::Apretado) => texto(c, t.acento),
        _ => return false,
    }
    true
}

impl Estilos {
    pub fn nuevos(programa: &str, a: &Ajustes, tema: &Tema, escala: i32, recursos: &mut Recursos) -> Estilos {
        let e = tema.escala.clamp(1, 4) as i32;
        let radio = (tema.radio as i32).max(0);
        let general = a.objeto("programa", programa, "");

        let mut ventana = Caja::vacia(escala);
        ventana.fondo = Pintura::color(tema.fondo);
        ventana.color = Pintura::color(tema.texto);
        aplicar(&mut ventana, &CLAVES, |k| general.texto(k), recursos);
        // El radio de `[programa]` es el de los controles, no el de la ventana.
        let radio_escrito = general.texto("radio").filter(|v| !v.is_empty());

        let mut texto = Caja::vacia(escala);
        texto.color = Pintura::color(tema.texto);
        aplicar(&mut texto, &DE_LETRA, |k| general.texto(k), recursos);

        let ventana = Rc::new(Estilo::nuevo(ventana, tema, recursos));
        let texto = Rc::new(Estilo::nuevo(texto, tema, recursos));

        let mut controles = Vec::with_capacity(SECCIONES.len());
        let mut distintos = Vec::with_capacity(SECCIONES.len());
        for (control, seccion) in SECCIONES {
            let mut base = Caja::vacia(escala);
            de_fabrica(&mut base, control, Estado::Normal, tema, e, radio);
            aplicar(&mut base, &DE_LETRA, |k| general.texto(k), recursos);
            if let Some(r) = radio_escrito {
                aplicar(&mut base, &["radio"], |_| Some(r), recursos);
            }
            let objeto = a.objeto(seccion, programa, "");
            let mut normal = base.clone();
            aplicar(&mut normal, &CLAVES, |k| objeto.texto(k), recursos);
            let normal_hecho = Rc::new(Estilo::nuevo(normal.clone(), tema, recursos));
            let mut suyos: [Rc<Estilo>; 6] = core::array::from_fn(|_| normal_hecho.clone());
            let mut hay = [false; 6];
            for (i, (estado, nombre)) in ESTADOS.iter().enumerate().skip(1) {
                let mut c = normal.clone();
                let de_la_casa = de_fabrica(&mut c, control, *estado, tema, e, radio);
                let escrito = |k: &str| {
                    a.texto(&format!("{}.{}:{}.{}", seccion, programa, nombre, k))
                        .or_else(|| a.texto(&format!("{}:{}.{}", seccion, nombre, k)))
                };
                let escritos = CLAVES.iter().any(|k| escrito(k).is_some());
                if !de_la_casa && !escritos {
                    continue;
                }
                aplicar(&mut c, &CLAVES, escrito, recursos);
                suyos[i] = Rc::new(Estilo::nuevo(c, tema, recursos));
                hay[i] = true;
            }
            controles.push(suyos);
            distintos.push(hay);
        }

        let textos = general
            .texto("textos")
            .unwrap_or("")
            .split(',')
            .filter_map(|p| p.split_once('='))
            .map(|(a, b)| (String::from(a.trim()), String::from(b.trim())))
            .collect();
        let emergentes = general.si("emergentes", false);
        Estilos { ventana, texto, controles, distintos, textos, emergentes, escala }
    }

    /// El estilo de un control; de los estados que se piden vale el primero que
    /// se vea distinto.
    pub fn de(&self, control: Control, estados: &[Estado]) -> Rc<Estilo> {
        let i = control as usize;
        let k = estados.iter().map(|e| *e as usize).find(|&k| self.distintos[i][k]).unwrap_or(0);
        self.controles[i][k].clone()
    }

    /// El texto de un botón, o el que la persona puso en `textos`.
    pub fn rotulo<'a>(&'a self, texto: &'a str) -> Cow<'a, str> {
        if self.textos.is_empty() {
            return Cow::Borrowed(texto);
        }
        let id = identificador(texto);
        match self.textos.iter().find(|t| t.0 == id) {
            Some(t) => Cow::Borrowed(&t.1),
            None => Cow::Borrowed(texto),
        }
    }
}

/// «Nueva carpeta» → `nueva_carpeta`, «Radio sí/no» → `radio_si_no`.
pub fn identificador(texto: &str) -> String {
    let mut s = String::new();
    for c in texto.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.is_empty() && !s.ends_with('_') {
            s.push('_');
        }
    }
    String::from(s.trim_end_matches('_'))
}
