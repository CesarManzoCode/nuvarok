//! La barra de título y las pestañas de un grupo: con qué aspecto se pintan. Cada
//! ventana guarda la suya pintada y solo se rehace cuando cambia algo de ella.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::valores::Alinear;
use aspecto::{Caja, Pintura, Recursos, medir_texto, pintar, pintar_texto};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;

use crate::atajos::{Accion, accion};
use crate::estilo::Estilo;
use crate::gestor::{Contenido, Gestor, Ventana, Zona};

/// Lo que se dibuja en un botón.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icono {
    Disco,
    Cuadro,
    Aro,
    Raya,
    Punto,
    Renglones,
    /// Solo su texto.
    Nada,
}

/// Los de siempre y los que se sabe qué hacen por su nombre: icono, cuál de los
/// colores del estilo y acción.
const CONOCIDOS: [(&str, Icono, usize, &str); 7] = [
    ("cerrar", Icono::Disco, 5, "cerrar"),
    ("completa", Icono::Cuadro, 3, "pantalla_completa"),
    ("flotar", Icono::Aro, 2, "flotante"),
    ("maximizar", Icono::Cuadro, 2, "maximizar"),
    ("minimizar", Icono::Raya, 2, "minimizar"),
    ("fijar", Icono::Punto, 2, "fijar"),
    ("menu", Icono::Renglones, 2, "lanzador"),
];

/// Qué hace cada botón del ratón: izquierdo, derecho y medio.
type Clics = [Option<Accion>; 3];

struct DeBoton {
    icono: Icono,
    texto: String,
    /// Normal, con el foco, con el puntero encima y apretado.
    cajas: [Caja; 4],
    clics: Clics,
}

pub struct Adornos {
    /// Sin el foco, con él y llamando la atención.
    titulos: [Caja; 3],
    /// Las mismas, solo para el texto.
    textos: [Caja; 3],
    formato: String,
    botones: Vec<DeBoton>,
    pub clics_del_titulo: Clics,
    pub doble_clic: Option<Accion>,
    /// Hacia arriba y hacia abajo.
    pub rueda: [Option<Accion>; 2],
    /// La tira donde van las pestañas.
    tira: Caja,
    /// En el orden de `estado_de_pestana`.
    pestanas: [Caja; 6],
    formato_pestana: String,
    /// Cambia con la configuración, para que todo se vuelva a pintar.
    version: u64,
    escala: i32,
    /// Lo que está bajo el puntero, y si se tiene apretado.
    encima: Option<(u32, Zona)>,
    apretado: bool,
}

const PESTANAS: [&str; 6] = ["", "activa", "bloqueada", "bloqueada_activa", "urgente", "encima"];

fn mezcla(a: u64, b: &[u8]) -> u64 {
    b.iter().fold(a ^ 0xff, |f, &x| (f ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

fn clic(texto: Option<&str>, fabrica: &str, problemas: &mut Vec<String>, donde: &str) -> Option<Accion> {
    let t = texto.unwrap_or(fabrica).trim();
    if t.is_empty() || t == "nada" {
        return None;
    }
    accion(t).map_err(|e| problemas.push(alloc::format!("{}: {}", donde, e))).ok()
}

impl Adornos {
    /// Los de la configuración; lo que no se entienda queda en `problemas`. Se llama
    /// después de `Gestor::configurar`: los botones son los de su conducta.
    pub fn leer(a: &Ajustes, e: &Estilo, g: &Gestor, r: &mut Recursos, version: u64, problemas: &mut Vec<String>) -> Adornos {
        let mut caja = |tipo: &str, objeto: &str, estado: &str, fondo: Option<u32>, color: u32| {
            let o = a.objeto(tipo, objeto, estado);
            let mut c = Caja::de(&o, e.escala_c, r);
            if let Some(f) = fondo.filter(|_| o.texto("fondo").is_none_or(str::is_empty)) {
                c.fondo = Pintura::color(f);
            }
            if o.texto("color").is_none_or(str::is_empty) {
                c.color = Pintura::color(color);
            }
            // El tamaño lo dan las ventanas, no la caja.
            (c.ancho, c.alto) = (None, None);
            // Un título es de quien lo escribió: nada de marcas.
            (c.marcas, c.ajustar, c.renglones) = (false, false, 1);
            c
        };
        let titulos = [
            caja("titulo", "", "", Some(e.fondo()), e.tenue()),
            caja("titulo", "", "activa", Some(e.realce()), e.texto()),
            caja("titulo", "", "urgente", Some(e.fondo()), e.error()),
        ];
        let tira = caja("pestanas", "", "", Some(e.fondo()), e.texto());
        let pestanas = PESTANAS.map(|estado| {
            let activa = matches!(estado, "activa" | "bloqueada_activa");
            let color = match estado {
                "urgente" => e.error(),
                _ if activa || estado == "encima" => e.texto(),
                _ => e.tenue(),
            };
            caja("pestana_de_grupo", "", estado, Some(if activa { e.realce() } else { e.fondo() }), color)
        });
        let mut botones = Vec::new();
        for b in &g.conducta.botones {
            let sabido = CONOCIDOS.iter().find(|c| c.0 == b.nombre);
            let o = a.objeto("boton_de_titulo", &b.nombre, "");
            let texto = String::from(o.texto("texto").unwrap_or(""));
            let icono = match o.texto("icono").unwrap_or("") {
                "disco" => Icono::Disco,
                "cuadro" => Icono::Cuadro,
                "aro" => Icono::Aro,
                "raya" => Icono::Raya,
                "punto" => Icono::Punto,
                "renglones" => Icono::Renglones,
                "nada" => Icono::Nada,
                _ if texto.is_empty() => sabido.map_or(Icono::Punto, |c| c.1),
                _ => Icono::Nada,
            };
            let color = e.colores[sabido.map_or(2, |c| c.2)];
            let donde = |cual: &str| alloc::format!("[boton_de_titulo.{}] {}", b.nombre, cual);
            botones.push(DeBoton {
                icono,
                texto,
                cajas: ["", "activa", "encima", "apretado"].map(|estado| {
                    let mut c = caja("boton_de_titulo", &b.nombre, estado, None, color);
                    c.alinear = Alinear::Centro;
                    c
                }),
                clics: [
                    clic(o.texto("accion").filter(|t| !t.is_empty()), sabido.map_or("", |c| c.3), problemas, &donde("accion")),
                    clic(o.texto("accion_derecho"), "", problemas, &donde("accion_derecho")),
                    clic(o.texto("accion_medio"), "", problemas, &donde("accion_medio")),
                ],
            });
        }
        let textos = titulos.clone().map(|mut c| {
            (c.borde, c.relleno, c.ancho, c.alto) = ([0; 4], [0; 4], None, None);
            (c.ancho_minimo, c.ancho_maximo, c.alto_minimo, c.alto_maximo) = (None, None, None, None);
            c
        });
        let mut del_titulo = |clave: &str, fabrica: &str| clic(a.texto(&alloc::format!("titulo.{}", clave)), fabrica, problemas, clave);
        let formato = |clave: &str| String::from(a.texto(clave).filter(|f| !f.is_empty()).unwrap_or("{titulo}"));
        Adornos {
            clics_del_titulo: [None, del_titulo("accion_derecho", ""), del_titulo("accion_medio", "minimizar")],
            doble_clic: del_titulo("accion_doble", ""),
            rueda: [del_titulo("rueda_arriba", ""), del_titulo("rueda_abajo", "")],
            titulos,
            textos,
            formato: formato("titulo.formato"),
            botones,
            tira,
            pestanas,
            formato_pestana: formato("pestana_de_grupo.formato"),
            version,
            escala: e.escala,
            encima: None,
            apretado: false,
        }
    }

    /// Lo que hace apretar ahí con ese botón (0 izquierdo, 1 derecho, 2 medio).
    pub fn de_boton(&self, cual: usize, b: usize) -> Option<&Accion> {
        self.botones.get(cual)?.clics.get(b)?.as_ref()
    }

    /// Dónde está el puntero; vale solo para botones y pestañas.
    pub fn puntero(&mut self, en: Option<(u32, Zona)>, apretado: bool) {
        self.encima = en.filter(|(_, z)| matches!(z, Zona::Boton(_) | Zona::Pestana(_)));
        self.apretado = apretado && self.encima.is_some();
    }

    /// Lo que se ve de una ventana, resumido: si no cambia, no se vuelve a pintar.
    fn huella(&self, g: &Gestor, v: &Ventana, ancho: i32, alto: i32, foco: Option<u32>) -> u64 {
        let mut h = mezcla(self.version, &ancho.to_le_bytes());
        h = mezcla(h, &alto.to_le_bytes());
        let una = |h: u64, v: &Ventana| {
            let h = mezcla(mezcla(h, v.titulo.as_bytes()), v.programa.as_bytes());
            let h = v.etiquetas.iter().fold(h, |h, e| mezcla(h, e.as_bytes()));
            mezcla(mezcla(h, v.distribucion.as_bytes()), &[u8::from(foco == Some(v.id)), u8::from(v.urgente)])
        };
        h = una(mezcla(h, g.nombre_de_espacio(v.espacio).as_bytes()), v);
        if let Some((_, z)) = self.encima.filter(|e| e.0 == v.id) {
            let (clase, n) = match z {
                Zona::Boton(n) => (1, n),
                Zona::Pestana(n) => (2, n),
                _ => (0, 0),
            };
            h = mezcla(h, &[clase, n as u8, u8::from(self.apretado)]);
        }
        if let Some(grupo) = v.grupo.and_then(|x| g.grupo(x)) {
            h = mezcla(h, &[grupo.activa as u8, u8::from(grupo.bloqueado || g.grupos_bloqueados)]);
            h = grupo.miembros.iter().filter_map(|m| g.ventana(*m)).fold(h, una);
        }
        h.max(1)
    }

    /// Pinta el adorno de una ventana si cambió; `true` si lo hizo. `en` es el que tiene
    /// y `de` la huella con que se pintó.
    pub fn poner(
        &self,
        g: &Gestor,
        v: &Ventana,
        foco: Option<u32>,
        r: &mut Recursos,
        en: &mut Contenido,
        de: &mut u64,
    ) -> bool {
        let b = g.borde_de(v);
        let marco = if v.estirando() { v.marco } else { v.visto };
        let (ancho, alto) = ((marco.ancho - 2 * b).clamp(0, 16_384), g.titulo_de(v).clamp(0, 2048));
        if alto == 0 || ancho == 0 {
            *de = 0;
            let habia = !en.pixeles.is_empty();
            if habia {
                *en = Contenido::default();
            }
            return habia;
        }
        let huella = self.huella(g, v, ancho, alto, foco);
        if huella == *de {
            return false;
        }
        let n = ancho as usize * alto as usize;
        en.pixeles.clear();
        if en.pixeles.try_reserve(n).is_err() {
            return false;
        }
        en.pixeles.resize(n, 0);
        (en.ancho, en.alto) = (ancho, alto);
        en.marca.toda();
        *de = huella;
        if let Some(mut l) = Lienzo::nuevo(&mut en.pixeles, ancho as u32, alto as u32, ancho as usize) {
            // Todo se coloca como en el marco, y se dibuja desde la esquina del adorno.
            let aqui = |x: Rect| Rect::nuevo(x.x - marco.x - b, x.y - marco.y - b, x.ancho, x.alto);
            self.pintar_pestanas(&mut l, g, v, marco, &aqui, foco, r);
            self.pintar_titulo(&mut l, g, v, marco, &aqui, foco, r);
        }
        en.translucido = !dibujo::opaco(&en.pixeles);
        true
    }

    fn pintar_titulo(
        &self,
        l: &mut Lienzo<'_>,
        g: &Gestor,
        v: &Ventana,
        marco: Rect,
        aqui: &dyn Fn(Rect) -> Rect,
        foco: Option<u32>,
        r: &mut Recursos,
    ) {
        let alto = g.barra_de_titulo(v);
        if alto == 0 {
            return;
        }
        let activa = foco == Some(v.id);
        let cual = if v.urgente { 2 } else { usize::from(activa) };
        let caja = &self.titulos[cual];
        let barra = Rect::nuevo(0, g.alto_de_pestanas(v), l.todo().ancho, alto);
        pintar(l, barra, caja, r);
        let dentro = caja.dentro(barra);
        let (mut desde, mut hasta) = (dentro.x.max(barra.x), dentro.derecha().min(barra.derecha()));
        for (i, b) in self.botones.iter().enumerate() {
            let lugar = aqui(g.lugar_de_boton(v, marco, i));
            if g.conducta.botones.get(i).is_some_and(|c| c.a_la_derecha) {
                hasta = hasta.min(lugar.x - 6);
            } else {
                desde = desde.max(lugar.derecha() + 6);
            }
            let estado = match self.encima {
                Some((id, Zona::Boton(n))) if id == v.id && n == i => 2 + usize::from(self.apretado),
                _ => usize::from(activa),
            };
            let c = &b.cajas[estado];
            pintar(l, lugar, c, r);
            dibujar(l, b.icono, c.dentro(lugar), self.escala, tinta(c));
            if !b.texto.is_empty() {
                pintar_texto(l, lugar, &b.texto, c, r);
            }
        }
        let texto = escrito(&self.formato, g, v);
        let c = &self.textos[cual];
        let ancho = medir_texto(&texto, c, r).0.min(hasta - desde);
        if ancho > 0 {
            // Centrado en toda la ventana, no en lo que dejan los botones.
            let x = match caja.alinear {
                Alinear::Izquierda => desde,
                Alinear::Centro => ((barra.ancho - ancho) / 2).clamp(desde, hasta - ancho),
                Alinear::Derecha => hasta - ancho,
            };
            pintar_texto(l, Rect::nuevo(x, barra.y, ancho, alto), &texto, c, r);
        }
    }

    fn pintar_pestanas(
        &self,
        l: &mut Lienzo<'_>,
        g: &Gestor,
        v: &Ventana,
        marco: Rect,
        aqui: &dyn Fn(Rect) -> Rect,
        foco: Option<u32>,
        r: &mut Recursos,
    ) {
        let alto = g.alto_de_pestanas(v);
        let Some(grupo) = v.grupo.and_then(|x| g.grupo(x)).filter(|_| alto > 0) else { return };
        pintar(l, Rect::nuevo(0, 0, l.todo().ancho, alto), &self.tira, r);
        let bloqueado = grupo.bloqueado || g.grupos_bloqueados;
        for (i, m) in grupo.miembros.iter().filter_map(|m| g.ventana(*m)).enumerate() {
            let activa = i == grupo.activa && foco == Some(v.id);
            let encima = matches!(self.encima, Some((id, Zona::Pestana(n))) if id == v.id && n == i);
            let cual = match (encima, m.urgente) {
                (true, _) => 5,
                (_, true) => 4,
                // Sin el foco, la que se ve sigue siendo la suya.
                _ => usize::from(activa || i == grupo.activa) + if bloqueado { 2 } else { 0 },
            };
            let c = &self.pestanas[cual];
            let lugar = aqui(g.lugar_de_pestana(v, marco, i));
            let lugar = Rect::nuevo(
                lugar.x + c.margen[3],
                lugar.y + c.margen[0],
                lugar.ancho - c.margen[1] - c.margen[3],
                lugar.alto - c.margen[0] - c.margen[2],
            );
            pintar(l, lugar, c, r);
            pintar_texto(l, lugar, &escrito(&self.formato_pestana, g, m), c, r);
        }
    }
}

/// El color de los iconos de una caja: el de su texto, si es uno solo.
fn tinta(c: &Caja) -> u32 {
    match c.color.de {
        aspecto::Fuente::Color(k) => k,
        _ => 0xffff_ffff,
    }
}

fn dibujar(l: &mut Lienzo<'_>, icono: Icono, en: Rect, e: i32, color: u32) {
    let (cx, cy) = (en.x + en.ancho / 2, en.y + en.alto / 2);
    let (lado, grueso) = (5 * e, e.max(1) + 1);
    let caja = Rect::nuevo(cx - lado, cy - lado, 2 * lado, 2 * lado);
    match icono {
        Icono::Disco => l.redondo(caja, lado, color),
        Icono::Cuadro => l.marco(caja, 2 * e, grueso, color),
        Icono::Aro => l.marco(caja, lado, grueso, color),
        Icono::Raya => l.llenar(Rect::nuevo(cx - lado, cy + lado - grueso, 2 * lado, grueso), color),
        Icono::Punto => l.redondo(Rect::nuevo(cx - 3 * e, cy - 3 * e, 6 * e, 6 * e), 3 * e, color),
        Icono::Renglones => {
            for i in -1..=1 {
                l.llenar(Rect::nuevo(cx - lado, cy + i * 4 * e - grueso / 2, 2 * lado, grueso), color);
            }
        }
        Icono::Nada => {}
    }
}

/// `{titulo} — {programa}` con lo de esa ventana.
fn escrito(formato: &str, g: &Gestor, v: &Ventana) -> String {
    let mut t = String::new();
    let mut resto = formato;
    while let Some((antes, sigue)) = resto.split_once('{') {
        t.push_str(antes);
        let Some((que, tras)) = sigue.split_once('}') else {
            t.push('{');
            resto = sigue;
            break;
        };
        match que {
            "titulo" => t.push_str(&v.titulo),
            "titulo_inicial" => t.push_str(&v.titulo_inicial),
            "programa" => t.push_str(&v.programa),
            "distribucion" => t.push_str(&v.distribucion),
            "espacio" => t.push_str(g.nombre_de_espacio(v.espacio)),
            "numero" => t.push_str(&v.id.to_string()),
            "etiquetas" => t.push_str(&v.etiquetas.join(", ")),
            // Lo que no se conoce se ve como se escribió.
            otra => t.extend(["{", otra, "}"]),
        }
        resto = tras;
    }
    t.push_str(resto);
    t
}
