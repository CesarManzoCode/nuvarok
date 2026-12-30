//! La pantalla de bloqueo: fondo, y partes puestas donde se diga. La
//! contraseña la comprueba el sistema; aquí solo se ve cuántas letras van. Con
//! la configuración rota o vacía el campo se ve igual.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Que, Vista};
use aspecto::{Caja, Recursos};
use dibujo::efectos::Imagen;
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;

use crate::lamina;
use crate::widgets::expresiones::{self, Valor};

/// El negro de debajo, para que nunca se vea la sesión sin pedirlo.
const BASE: u32 = 0xff10_1418;
const PARTES: usize = 32;
const CAMPO: &str = "campo";

/// Cómo va el desbloqueo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Estado {
    pub persona: String,
    pub puntos: u32,
    pub mensaje: String,
    pub comprobando: bool,
    pub fallo: bool,
    pub intentos: u32,
    pub mayus: bool,
    pub num: bool,
}

fn de_fabrica(nombre: &str) -> &'static str {
    match nombre {
        "titulo" => "Bloqueado: {persona}",
        CAMPO => "Contraseña: {puntos}",
        "mensaje" => "{mensaje}",
        _ => "",
    }
}

/// Lo de fábrica: letra blanca y centrada, a un tercio de la pantalla, como
/// siempre. `partes` son las que hay.
pub fn vestir(a: &mut Ajustes, r: &mut Recursos, escala_c: i32) -> Vec<String> {
    let mut partes: Vec<String> = a
        .texto("bloqueo.partes")
        .unwrap_or("titulo, campo, mensaje")
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .take(PARTES)
        .map(String::from)
        .collect();
    if !partes.iter().any(|p| p == CAMPO || a.texto(&format!("bloqueo.{p}.clase")) == Some(CAMPO)) {
        partes.push(String::from(CAMPO));
    }
    lamina::base(a, "bloqueo", 0xffff_ffff);
    lamina::defecto(a, "bloqueo", "fondo", "", "fondo", &lamina::color(BASE));
    for p in &partes {
        lamina::defecto(a, "bloqueo", p, "", "alinear", "centro");
        lamina::hacer_sitio(a, &format!("bloqueo_{p}"), "bloqueo", p, r, escala_c);
    }
    // El campo no puede quedar invisible, fuera de la vista ni sin tamaño.
    for p in partes.iter().filter(|p| es_campo(a, p)).cloned().collect::<Vec<_>>() {
        let c = Caja::de(&a.objeto("bloqueo", &p, ""), escala_c, r);
        let texto_apagado = match c.color.de {
            aspecto::Fuente::Color(v) => v >> 24 < 0x60,
            aspecto::Fuente::Nada => true,
            _ => false,
        };
        let diminuto = c.ancho.is_some_and(|v| v < 32) || c.alto.is_some_and(|v| v < 8) || c.letra.tamano < 800;
        if texto_apagado || diminuto || c.opacidad < 40 || c.desplazar != (0, 0) || c.tamano_visto < 50 {
            for (clave, valor) in
                [("color", "#ffffff"), ("opacidad", "100"), ("desplazar", "0 0"), ("escala", "100"), ("ancho", "auto"), ("alto", "auto"), ("letra_tamano", "16")]
            {
                a.completar(format!("bloqueo.{p}:forzado.{clave}"), String::from(valor));
            }
        }
    }
    partes
}

fn es_campo(a: &Ajustes, p: &str) -> bool {
    p == CAMPO || a.texto(&format!("bloqueo.{p}.clase")) == Some(CAMPO)
}

/// Lo escrito para esa parte, o lo de su tipo si no es lo de fábrica.
fn propio<'a>(a: &'a Ajustes, p: &str, clave: &str, fabrica: &str) -> Option<&'a str> {
    a.texto(&format!("bloqueo.{p}.{clave}"))
        .or_else(|| a.texto(&format!("bloqueo.{clave}")).filter(|v| *v != fabrica))
        .filter(|v| !v.is_empty())
}

/// Las vistas de una pantalla, que se guardan entre cuadros.
#[derive(Default)]
pub struct Pantalla {
    fondo: Vista,
    partes: Vec<Vista>,
}

impl Pantalla {
    /// Pinta el bloqueo entero en una imagen de `tam`. `pantalla` es su número
    /// y `activa`, la del foco.
    #[allow(clippy::too_many_arguments)]
    pub fn pintar(
        &mut self,
        pixeles: &mut [u32],
        tam: (i32, i32),
        monitor: (usize, usize, usize),
        a: &Ajustes,
        partes: &[String],
        estado: &Estado,
        variables: &dyn Fn(&str) -> Option<Valor>,
        r: &mut Recursos,
        escala_c: i32,
        ahora_ns: u64,
    ) {
        let (w, h) = tam;
        let Some(mut l) = Lienzo::nuevo(pixeles, w.max(0) as u32, h.max(0) as u32, w.max(0) as usize) else { return };
        let todo = Rect::nuevo(0, 0, w, h);
        if a.si("bloqueo.ver_detras", false) {
            l.poner(todo, 0);
        } else {
            l.llenar(todo, BASE);
        }
        let mut fondo = Nodo::caja("bloqueo", "fondo", Vec::new());
        fondo.crece = true;
        self.fondo.poner(fondo, tam, a, r, escala_c, ahora_ns / 1_000_000);
        self.fondo.pintar(&mut l, r);

        let (esta, cuantas, activa) = monitor;
        self.partes.resize_with(partes.len(), Vista::default);
        for (p, vista) in partes.iter().zip(&mut self.partes) {
            let campo = es_campo(a, p);
            let donde = propio(a, p, "monitor", "todos").unwrap_or("todos");
            // El campo, donde no esté puesto en ninguna pantalla, en todas.
            let aqui = lamina::pantallas(donde, cuantas, activa).contains(&esta);
            let visible = propio(a, p, "visible", "si").is_none_or(|v| expresiones::evaluar(v, variables).is_none_or(|v| v.cierto()));
            if !campo && (!aqui || !visible) {
                continue;
            }
            let Some(nodo) = parte(a, p, campo, estado, variables) else { continue };
            let medido = vista.poner(lamina::enmarcar(&format!("bloqueo_{p}"), nodo), (w, h), a, r, escala_c, ahora_ns / 1_000_000);
            let (pw, ph) = (medido.0.min(w), medido.1.min(h));
            let Some(mut suyo) = lamina::lienzo_limpio(pw, ph) else { continue };
            if let Some(mut s) = Lienzo::nuevo(&mut suyo, pw as u32, ph as u32, pw as usize) {
                vista.pintar(&mut s, r);
            }
            let dentro = vista.rect_de(1).unwrap_or(Rect::nuevo(0, 0, pw, ph));
            // Un tercio de lo que dejan libre la barra y los márgenes de fábrica.
            let y_fabrica = match p.as_str() {
                CAMPO => format!("33.333% 26 {}", (16 * escala_c / 100 + 8) * 100 / escala_c.max(1)),
                "mensaje" => format!("33.333% 26 {}", 2 * (16 * escala_c / 100 + 8) * 100 / escala_c.max(1)),
                "titulo" => String::from("33.333% 26"),
                _ => String::from("0"),
            };
            let lugar = propio(a, p, "lugar", "arriba").and_then(lamina::lugar).unwrap_or(lamina::Lugar { h: 1, v: 0 });
            let x = lamina::medida(propio(a, p, "x", "0").unwrap_or("0"), w, escala_c);
            let y = lamina::medida(propio(a, p, "y", "0").unwrap_or(&y_fabrica), h, escala_c);
            let sitio = lamina::situar(todo, (dentro.ancho, dentro.alto), lugar, x, y);
            if let Some(img) = Imagen::nueva(&suyo, pw as u32, ph as u32, pw as usize) {
                l.imagen_redonda(sitio.x - dentro.x, sitio.y - dentro.y, 0, &img, 255);
            }
        }
    }

    pub fn en_marcha(&self) -> bool {
        self.fondo.en_marcha() || self.partes.iter().any(Vista::en_marcha)
    }

    pub fn avanzar(&mut self, ahora_ns: u64) -> bool {
        let ms = ahora_ns / 1_000_000;
        let mut cambio = self.fondo.avanzar(ms).is_some();
        for v in &mut self.partes {
            cambio |= v.avanzar(ms).is_some();
        }
        cambio
    }
}

fn parte(a: &Ajustes, p: &str, campo: bool, e: &Estado, variables: &dyn Fn(&str) -> Option<Valor>) -> Option<Nodo> {
    let clase = if campo { CAMPO } else { a.texto(&format!("bloqueo.{p}.clase")).or_else(|| a.texto("bloqueo.clase")).unwrap_or("texto") };
    let punto = a.texto(&format!("bloqueo.{p}.punto")).or_else(|| a.texto("bloqueo.punto")).unwrap_or("•");
    let puntos = punto.chars().take(4).collect::<String>().repeat(e.puntos.min(256) as usize);
    let de = |n: &str| match n {
        "persona" => Some(Valor::Texto(e.persona.clone())),
        "mensaje" => Some(Valor::Texto(e.mensaje.clone())),
        "intentos" => Some(Valor::Num(f64::from(e.intentos))),
        "puntos" => Some(Valor::Texto(puntos.clone())),
        "letras" => Some(Valor::Num(f64::from(e.puntos))),
        "mayus" => Some(Valor::Si(e.mayus)),
        "num" => Some(Valor::Si(e.num)),
        otro => variables(otro),
    };
    let mut texto = propio(a, p, "texto", "").unwrap_or(de_fabrica(p));
    if campo {
        let otro = |clave| propio(a, p, clave, "");
        let segun = if e.comprobando {
            otro("texto_comprobando")
        } else if e.puntos == 0 && e.fallo {
            otro("texto_fallo")
        } else if e.puntos == 0 {
            otro("texto_vacio")
        } else {
            None
        };
        texto = segun.unwrap_or(texto);
    }
    let texto = expresiones::plantilla(texto, &de);
    let mut n = match clase {
        "imagen" => Nodo::nuevo(1, "bloqueo", p, Que::Imagen(expresiones::plantilla(propio(a, p, "imagen", "")?, &de))),
        "forma" => Nodo::nuevo(1, "bloqueo", p, Que::Nada),
        _ => Nodo::texto(1, "bloqueo", p, &texto),
    };
    if campo {
        for (si, estado) in [(e.puntos == 0, "vacio"), (e.comprobando, "comprobando"), (e.fallo, "fallo"), (e.mayus, "mayus"), (e.num, "numerico"), (true, "forzado")] {
            if si {
                n.estados.push(estado.to_string());
            }
        }
    }
    Some(n)
}
