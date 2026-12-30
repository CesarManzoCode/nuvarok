//! El menú que se filtra y se recorre: el lanzador en sus modos y, con otra
//! forma, el menú de salida. Aquí se arma y se sabe qué hay en cada sitio; lo
//! que hace cada tecla y cada entrada lo decide el bucle.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Que};
use aspecto::{Caja, Recursos, medir_texto};
use dibujo::Rect;
use entorno::ajustes::Ajustes;

use crate::atajos::{Accion, Combinacion};
use crate::estilo::Estilo;
use crate::lamina::{self, Lamina, con_alfa};
use crate::widgets::expresiones;

/// La clave de la ventana, la de las entradas y la de las pestañas en el árbol.
const VENTANA: u64 = 1;
const ENTRADAS: u64 = 1 << 20;
const PESTANAS: u64 = 1 << 30;
/// Entradas que se miden para saber el ancho.
const MEDIDAS: usize = 600;
const FILTRO: usize = 256;

#[derive(Clone, Debug)]
pub struct Entrada {
    pub texto: String,
    pub accion: Accion,
    /// La distribución de Linux de donde viene: su sección del lanzador.
    pub distribucion: Option<String>,
}

/// Lo que una entrada hace y no es una acción del escritorio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Interno {
    /// Abrirlo en el editor.
    Archivo(String),
    /// Seguir dentro.
    Carpeta(String),
    Copiar(String),
    /// Una orden del intérprete.
    Orden(String),
    /// Una acción escrita, del escritorio o de un panel.
    Accion(String),
    /// Ir a esa ventana.
    Ventana(u32),
}

/// Lo que una entrada lleva además de su texto y su acción.
#[derive(Clone, Debug, Default)]
pub struct Extra {
    /// Cómo se llama en la configuración: su objeto de aspecto y su cuenta de uso.
    pub nombre: String,
    pub icono: Option<String>,
    pub detalle: String,
    pub tecla: Option<Combinacion>,
    pub confirmar: bool,
    pub interno: Option<Interno>,
}

/// Lo que se ha elegido.
#[derive(Clone, Debug)]
pub struct Elegido {
    pub texto: String,
    pub nombre: String,
    pub accion: Accion,
    pub interno: Option<Interno>,
    pub confirmar: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GolpeMenu {
    Fuera,
    Dentro,
    Entrada(usize),
    Seccion(Option<String>),
}

const GENERAL: &str = "General";

/// El título de una sección: el nombre con mayúscula inicial.
fn seccion(distribucion: Option<&str>) -> String {
    let mut letras = distribucion.unwrap_or(GENERAL).chars();
    letras.next().map(|c| c.to_uppercase().chain(letras).collect()).unwrap_or_default()
}

/// Como se compara al buscar.
fn normal(t: &str, mayusculas: bool, sin_acentos: bool) -> String {
    let t = if mayusculas { t.to_string() } else { t.to_lowercase() };
    if !sin_acentos {
        return t;
    }
    t.chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            'ñ' => 'n',
            'Á' => 'A',
            'É' => 'E',
            'Í' => 'I',
            'Ó' => 'O',
            'Ú' | 'Ü' => 'U',
            'Ñ' => 'N',
            c => c,
        })
        .collect()
}

/// Cuánto se parece; `None` si no coincide, y menos es mejor.
fn coincide(como: &str, texto: &str, filtro: &str) -> Option<usize> {
    match como {
        "prefijo" => texto.starts_with(filtro).then_some(0),
        "partes" => filtro.split_whitespace().all(|p| texto.contains(p)).then_some(0),
        "difusa" => {
            let mut resto = texto.chars().enumerate();
            let (mut desde, mut hasta) = (None, 0);
            for c in filtro.chars() {
                let (i, _) = resto.find(|x| x.1 == c)?;
                desde.get_or_insert(i);
                hasta = i;
            }
            // Las que van juntas y empiezan antes, primero.
            let largo = desde.map_or(0, |d| hasta - d + 1);
            Some(largo.saturating_sub(filtro.chars().count()).min(4095) * 4096 + desde.unwrap_or(0).min(4095))
        }
        _ => texto.contains(filtro).then_some(0),
    }
}

/// Lo de fábrica de un menú: la ventana del escritorio de siempre.
pub fn vestir(a: &mut Ajustes, tipo: &str, estilo: &Estilo, escala_c: i32) {
    let pt = |px: i32| (px * 100 / escala_c.max(1)).to_string();
    let e = estilo.escala;
    let fila = pt(16 * e + 12);
    let radio = pt(estilo.radio);
    let medio = pt(estilo.radio / 2);
    let cero = String::from("0");
    let alfa = if estilo.desenfoque { 0xe0 } else { 0xf8 };
    let fondo = con_alfa(estilo.fondo(), alfa);
    let borde = format!("lineal(135, {}, {})", lamina::color(estilo.borde_activo), lamina::color(estilo.borde_activo_2));
    let mut pon = |objeto: &str, estado: &str, clave: &str, valor: &str| lamina::defecto(a, tipo, objeto, estado, clave, valor);
    pon("ventana", "", "fondo", &fondo);
    pon("ventana", "", "radio", &radio);
    pon("ventana", "", "borde", &pt(estilo.borde.max(1)));
    pon("ventana", "", "borde_color", &borde);
    // Contado desde la orilla, con el borde dentro.
    let sin_borde = |px: i32| pt((px - estilo.borde.max(1)).max(0));
    pon("ventana", "", "relleno", &format!("{} {} {} {}", sin_borde(4), sin_borde(8), sin_borde(12), sin_borde(8)));
    if estilo.sombra {
        pon("ventana", "", "sombra", "0 6 24 0 #00000078");
    }
    pon("titulo", "", "color", &lamina::color(estilo.acento()));
    pon("titulo", "", "relleno", &format!("0 {}", pt(8)));
    pon("titulo", "", "alto_minimo", &fila);
    if tipo == "salida" {
        pon("titulo", "", "margen", &format!("0 0 {} 0", pt(4)));
    }
    pon("pestana", "", "color", &lamina::color(estilo.tenue()));
    pon("pestana", "", "alto_minimo", &fila);
    pon("pestana", "", "margen", &format!("0 {}", pt(6)));
    pon("pestana", "", "relleno", &format!("0 {}", pt(6)));
    pon("pestana", "", "borde", &format!("0 {} {} {}", cero, pt(2), cero));
    pon("pestana", "", "alinear", "centro");
    pon("pestana", "elegida", "color", &lamina::color(estilo.acento()));
    pon("pestana", "elegida", "borde_color", &lamina::color(estilo.acento()));
    pon("campo", "", "fondo", &lamina::color(estilo.realce()));
    pon("campo", "", "radio", &medio);
    pon("campo", "", "alto_minimo", &fila);
    pon("campo", "", "margen", &format!("{} 0", pt(4)));
    pon("campo", "", "relleno", &format!("0 {}", pt(8)));
    pon("campo", "vacio", "color", &lamina::color(estilo.tenue()));
    pon("fila", "", "radio", &medio);
    pon("fila", "", "relleno", &format!("0 {}", pt(10)));
    pon("fila", "elegida", "fondo", &lamina::color(estilo.realce()));
    pon("texto", "elegida", "color", &lamina::color(estilo.acento()));
    pon("detalle", "", "color", &lamina::color(estilo.tenue()));
    pon("vacio", "", "color", &lamina::color(estilo.tenue()));
    pon("vacio", "", "relleno", &format!("0 {}", pt(10)));
    // Al final: puesto antes, taparía el color de cada parte.
    lamina::base(a, tipo, estilo.texto());
}

pub struct Menu {
    /// `lanzador` o `salida`.
    pub tipo: &'static str,
    titulo: String,
    /// Lo que se escribe filtra la lista.
    pub filtrable: bool,
    entradas: Vec<Entrada>,
    extras: BTreeMap<String, Extra>,
    pub filtro: String,
    /// La sección a la vista: una distribución o, sin ella, la general.
    seccion: Option<String>,
    /// Posición dentro de las filtradas.
    pub elegida: usize,
    /// El primer renglón a la vista.
    primera: usize,
    /// La ventana, en el plano.
    pub rect: Rect,
    /// Lo de fábrica encima de la configuración.
    pub a: Ajustes,
    /// Las que pasan el filtro, por índice.
    visibles: Vec<usize>,
    /// Lo que sale de lo escrito: un cálculo o una orden.
    dinamica: Option<(Entrada, Extra)>,
    pantalla: Rect,
    columnas: usize,
    filas: usize,
    ancho: i32,
    /// El ancho de la ventana sale de lo que hay en ella: nadie lo escribió.
    ancho_propio: bool,
    pub lamina: Lamina,
    /// Hay que volver a pintarlo.
    pub sucio: bool,
}

impl Menu {
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(tipo: &'static str, a: Ajustes, pantalla: Rect, titulo: &str, entradas: Vec<Entrada>, filtrable: bool, extras: BTreeMap<String, Extra>) -> Menu {
        let mut m = Menu {
            tipo,
            titulo: String::from(titulo),
            filtrable,
            entradas,
            extras,
            filtro: String::new(),
            seccion: None,
            elegida: 0,
            primera: 0,
            rect: Rect::default(),
            a,
            visibles: Vec::new(),
            dinamica: None,
            pantalla,
            columnas: 1,
            filas: 1,
            ancho: 0,
            ancho_propio: false,
            lamina: Lamina::nueva(1),
            sucio: true,
        };
        m.refiltrar();
        m
    }

    fn texto(&self, clave: &str) -> &str {
        self.a.texto(&format!("{}.{clave}", self.tipo)).unwrap_or("")
    }

    fn si(&self, clave: &str, defecto: bool) -> bool {
        self.a.si(&format!("{}.{clave}", self.tipo), defecto)
    }

    fn entero(&self, clave: &str, defecto: i64) -> i64 {
        self.a.entero(&format!("{}.{clave}", self.tipo), defecto)
    }

    fn pestanas_puestas(&self) -> bool {
        self.filtrable && self.si("pestanas", true)
    }

    /// Agrega entradas, cada una en su sección (las generales primero), sin perder
    /// lo escrito, la sección ni lo elegido.
    pub fn agregar(&mut self, _estilo: &Estilo, pantalla: Rect, nuevas: Vec<Entrada>) {
        let elegida = self.accion(self.elegida);
        self.entradas.extend(nuevas);
        self.entradas.sort_by(|a, b| a.distribucion.cmp(&b.distribucion));
        (self.pantalla, self.ancho) = (pantalla, 0);
        let primera = self.primera;
        self.refiltrar();
        self.primera = primera;
        if let Some(i) = elegida.and_then(|t| self.filtradas().iter().position(|x| x.accion == t)) {
            self.elegida = i;
        }
        self.mover(0);
    }

    /// Cambia lo que se ofrece (otro modo, otra carpeta) y empieza de nuevo.
    pub fn cambiar(&mut self, titulo: &str, entradas: Vec<Entrada>, extras: BTreeMap<String, Extra>) {
        (self.titulo, self.entradas, self.extras) = (String::from(titulo), entradas, extras);
        self.filtro.clear();
        (self.seccion, self.ancho) = (None, 0);
        self.refiltrar();
    }

    /// Lo que pasa el filtro cambió.
    fn refiltrar(&mut self) {
        (self.elegida, self.primera, self.sucio) = (0, 0, true);
        self.dinamica = None;
        let modo = String::from(self.texto("modo"));
        let calculo = modo == "calculo" || self.si("calculo_en_programas", false) && self.filtro.starts_with('=');
        if calculo {
            let expresion = self.filtro.strip_prefix('=').unwrap_or(&self.filtro);
            if let Some(v) = expresiones::evaluar(expresion, &|_| None) {
                let v = v.texto();
                let entrada = Entrada { texto: format!("= {v}"), accion: Accion::Nada, distribucion: self.seccion.clone() };
                let extra = Extra { interno: Some(Interno::Copiar(v)), ..Extra::default() };
                self.dinamica = Some((entrada, extra));
            }
            self.visibles.clear();
            return;
        }
        let (mayus, acentos) = (self.si("distingue_mayusculas", false), self.si("sin_acentos", false));
        let como = String::from(self.texto("busqueda"));
        let filtro = normal(&self.filtro, mayus, acentos);
        let mut v: Vec<(usize, usize)> = self
            .entradas
            .iter()
            .enumerate()
            .filter(|(_, x)| x.distribucion == self.seccion)
            .filter_map(|(i, x)| {
                if filtro.is_empty() {
                    return Some((0, i));
                }
                coincide(&como, &normal(&x.texto, mayus, acentos), &filtro).map(|p| (p, i))
            })
            .collect();
        v.sort_by_key(|x| x.0);
        self.visibles = v.into_iter().map(|x| x.1).collect();
        if modo == "ordenes" && self.visibles.is_empty() && !self.filtro.trim().is_empty() {
            let entrada = Entrada { texto: self.filtro.clone(), accion: Accion::Nada, distribucion: None };
            let extra = Extra { interno: Some(Interno::Orden(self.filtro.clone())), ..Extra::default() };
            self.dinamica = Some((entrada, extra));
        }
    }

    pub fn filtradas(&self) -> Vec<&Entrada> {
        match &self.dinamica {
            Some((e, _)) => alloc::vec![e],
            None => self.visibles.iter().filter_map(|&i| self.entradas.get(i)).collect(),
        }
    }

    pub fn cuantas(&self) -> usize {
        if self.dinamica.is_some() { 1 } else { self.visibles.len() }
    }

    fn en(&self, i: usize) -> Option<&Entrada> {
        match &self.dinamica {
            Some((e, _)) => (i == 0).then_some(e),
            None => self.visibles.get(i).and_then(|&i| self.entradas.get(i)),
        }
    }

    pub fn elegido(&self, i: usize) -> Option<Elegido> {
        let e = self.en(i)?;
        let extra = match &self.dinamica {
            Some((_, x)) => Some(x),
            None => self.extras.get(&e.texto),
        };
        let x = extra.cloned().unwrap_or_default();
        Some(Elegido { texto: e.texto.clone(), nombre: x.nombre, accion: e.accion.clone(), interno: x.interno, confirmar: x.confirmar })
    }

    /// La entrada que tiene esa tecla.
    pub fn de_tecla(&self, c: impl Fn(&Combinacion) -> bool) -> Option<usize> {
        (0..self.cuantas()).find(|&i| self.en(i).and_then(|e| self.extras.get(&e.texto)).and_then(|x| x.tecla.as_ref()).is_some_and(&c))
    }

    /// Las secciones que tienen algo, la general primero.
    fn secciones(&self) -> Vec<Option<&str>> {
        self.entradas.chunk_by(|a, b| a.distribucion == b.distribucion).filter_map(|c| c.first()).map(|x| x.distribucion.as_deref()).collect()
    }

    /// Pasa a otra sección, con lo mismo escrito.
    pub fn ir(&mut self, seccion: Option<String>) {
        self.seccion = seccion;
        self.refiltrar();
    }

    /// La sección de al lado; da la vuelta en los extremos.
    pub fn otra_seccion(&mut self, pasos: i32) {
        if !self.filtrable {
            return;
        }
        let nueva = {
            let v = self.secciones();
            let Some(i) = v.iter().position(|s| *s == self.seccion.as_deref()) else { return };
            v[(i as i32 + pasos).rem_euclid(v.len() as i32) as usize].map(String::from)
        };
        self.ir(nueva);
    }

    pub fn accion(&self, i: usize) -> Option<Accion> {
        self.en(i).map(|x| x.accion.clone())
    }

    pub fn columnas(&self) -> i32 {
        self.columnas as i32
    }

    /// Los renglones que se ven.
    pub fn pagina(&self) -> i32 {
        (self.filas * self.columnas) as i32
    }

    pub fn mover(&mut self, pasos: i32) {
        let n = self.cuantas() as i32;
        if n == 0 {
            return;
        }
        let a = self.elegida as i32 + pasos;
        self.elegida = if self.si("circular", true) { a.rem_euclid(n) } else { a.clamp(0, n - 1) } as usize;
        let renglon = self.elegida / self.columnas.max(1);
        self.primera = self.primera.min(renglon).max((renglon + 1).saturating_sub(self.filas));
        self.sucio = true;
    }

    /// La rueda corre la lista sin dar la vuelta.
    pub fn rueda(&mut self, pasos: i32) {
        let n = self.cuantas() as i32;
        if n > 0 {
            let a = (self.elegida as i32 + pasos * self.columnas as i32).clamp(0, n - 1);
            self.mover(a - self.elegida as i32);
        }
    }

    pub fn escribir(&mut self, c: char) {
        if self.filtrable && self.filtro.chars().count() < FILTRO && !c.is_control() {
            self.filtro.push(c);
            self.refiltrar();
        }
    }

    pub fn borrar(&mut self) {
        self.filtro.pop();
        self.refiltrar();
    }

    pub fn borrar_palabra(&mut self) {
        let corte = self.filtro.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
        self.filtro.truncate(corte);
        self.refiltrar();
    }

    pub fn borrar_todo(&mut self) {
        self.filtro.clear();
        self.refiltrar();
    }

    /// Lo escrito pasa a ser lo elegido.
    pub fn completar(&mut self) {
        if let Some(t) = self.en(self.elegida).map(|e| e.texto.clone())
            && self.filtrable
        {
            self.filtro = t.chars().take(FILTRO).collect();
            self.refiltrar();
        }
    }

    pub fn golpe(&self, x: i32, y: i32) -> GolpeMenu {
        if !self.rect.contiene(x, y) {
            return GolpeMenu::Fuera;
        }
        match self.lamina.vista.golpe(x - self.lamina.rect.x, y - self.lamina.rect.y) {
            Some(k) if k >= PESTANAS => {
                let s = self.secciones().get((k - PESTANAS) as usize).copied().flatten().map(String::from);
                GolpeMenu::Seccion(s)
            }
            Some(k) if k >= ENTRADAS => GolpeMenu::Entrada((k - ENTRADAS) as usize),
            _ => GolpeMenu::Dentro,
        }
    }

    /// Mide y coloca: deja la lámina armada y dice dónde va.
    pub fn armar(&mut self, r: &mut Recursos, escala: i32, escala_c: i32, ahora_ns: u64) -> Rect {
        let tipo = self.tipo;
        let pt = |px: i32| (i64::from(px) * 100 / i64::from(escala_c.max(1))) as i32;
        let px = |pt: i64| (pt.clamp(0, 16384) * i64::from(escala_c) / 100) as i32;
        let fila_base = 16 * escala + 12;
        let iconos = self.si("iconos", false);
        let icono = if iconos { px(self.entero("tamano_icono", 20)) } else { 0 };
        let arriba = self.si("icono_arriba", false) && iconos;
        let detalle = self.si("detalle", false);
        let extra_detalle = if detalle { 16 * escala } else { 0 };
        let fila = if arriba { icono + fila_base + extra_detalle } else { (fila_base + extra_detalle).max(icono + 8) };
        // Lo que de verdad ocupan una fila, sus letras y la ventana con lo que se haya
        // escrito: de fábrica sale lo de siempre.
        let caja_de = |objeto: &str, r: &mut Recursos| Caja::de(&self.a.objeto(tipo, objeto, ""), escala_c, r);
        let (caja_fila, caja_texto, ventana) = (caja_de("fila", r), caja_de("texto", r), caja_de("ventana", r));
        let lados = |c: &Caja| {
            let l = |i: usize| c.borde[i] + c.relleno[i] + c.margen[i];
            (l(1) + l(3), l(0) + l(2))
        };
        let (fila_x, fila_y) = lados(&caja_fila);
        let (texto_x, texto_y) = lados(&caja_texto);
        let ventana_x = ventana.borde[1] + ventana.borde[3] + ventana.relleno[1] + ventana.relleno[3];
        let mut letras_y = medir_texto("Ág", &caja_texto, r).1 + texto_y;
        if detalle {
            let c = caja_de("detalle", r);
            letras_y += medir_texto("Ág", &c, r).1 + lados(&c).1;
        }
        let contenido = if arriba { icono + letras_y } else { letras_y.max(icono) };
        let fila = fila.max(contenido + fila_y);

        let disposicion = String::from(self.texto("disposicion"));
        self.columnas = match disposicion.as_str() {
            "rejilla" => self.entero("columnas", 1).clamp(1, 12) as usize,
            "fila" => self.entradas.len().clamp(1, 24),
            _ => 1,
        };
        let en_celdas = matches!(disposicion.as_str(), "rejilla" | "fila");

        let pestanas = self.pestanas_puestas();
        let nombres: Vec<String> = if pestanas { self.secciones().into_iter().map(seccion).collect() } else { Vec::new() };
        let letra_pestana = Caja::de(&self.a.objeto(tipo, "pestana", ""), escala_c, r);
        let anchos: Vec<i32> = nombres.iter().map(|n| medir_texto(n, &letra_pestana, r).0 + 24).collect();
        if self.ancho == 0 {
            let mut largo = 0;
            for e in self.entradas.iter().take(MEDIDAS) {
                largo = largo.max(medir_texto(&e.texto, &caja_texto, r).0);
            }
            largo += texto_x;
            let junto = if arriba { largo.max(icono) } else { largo + if icono > 0 { icono + px(8) } else { 0 } } + fila_x;
            let base = px(self.entero("ancho_base", 360));
            self.ancho = if en_celdas {
                let celda = if arriba { largo.max(icono) + 24 } else { largo + icono + 32 }.max(junto);
                let minimo = if disposicion == "rejilla" { base } else { 0 };
                (celda.saturating_mul(self.columnas as i32) + ventana_x).max(minimo)
            } else {
                (largo + icono + 80).max(junto + ventana_x).max(base)
            };
            if pestanas {
                self.ancho = self.ancho.max(anchos.iter().sum::<i32>() + ventana_x);
            }
            // Lo puesto aquí la vez anterior no es lo escrito: se vuelve a calcular.
            self.ancho_propio |= ventana.ancho.is_none();
            let escrito = ventana.ancho.filter(|_| !self.ancho_propio);
            self.ancho = escrito.unwrap_or(self.ancho).min(self.pantalla.ancho).max(1);
            if self.ancho_propio {
                self.a.sustituir(&format!("{tipo}.ventana.ancho"), &pt(self.ancho).to_string());
            }
            if en_celdas {
                let celda = (self.ancho - ventana_x) / self.columnas as i32 - caja_fila.margen[1] - caja_fila.margen[3];
                lamina::defecto(&mut self.a, tipo, "fila", "", "ancho", &pt(celda.max(1)).to_string());
            }
            lamina::defecto(&mut self.a, tipo, "renglon", "", "alto_minimo", &pt(fila).to_string());
            if icono > 0 {
                for clave in ["ancho", "alto"] {
                    lamina::defecto(&mut self.a, tipo, "icono", "", clave, &pt(icono).to_string());
                }
            }
            lamina::hacer_sitio(&mut self.a, tipo, tipo, "ventana", r, escala_c);
        }

        let con_titulo = self.si("mostrar_titulo", true) && !self.titulo.is_empty();
        let con_campo = self.filtrable && self.si("mostrar_busqueda", true);
        let cabecera = fila_base * (i32::from(con_titulo) + i32::from(pestanas) + i32::from(con_campo)) + 16;
        let cabe = ((self.pantalla.alto * 3 / 4 - cabecera) / fila.max(1)).max(1) as usize;
        let tope = cabe.min(self.entero("filas", if tipo == "lanzador" { 14 } else { 60 }).clamp(1, 60) as usize);
        let renglones = |n: usize| n.div_ceil(self.columnas);
        let mas_larga = self.entradas.chunk_by(|a, b| a.distribucion == b.distribucion).map(<[Entrada]>::len).max().unwrap_or(0);
        self.filas = if self.si("altura_fija", true) { renglones(mas_larga) } else { renglones(self.cuantas()) }.clamp(1, tope);
        self.primera = self.primera.min(renglones(self.cuantas()).saturating_sub(self.filas));

        let mut partes = Vec::new();
        if con_titulo {
            partes.push(Nodo::texto(0, tipo, "titulo", &self.titulo));
        }
        if pestanas {
            // Si no caben todas, se corren para que se vea la elegida.
            let secciones = self.secciones();
            let actual = secciones.iter().position(|s| *s == self.seccion.as_deref()).unwrap_or(0);
            let hueco = self.ancho - ventana_x;
            let mut desde = 0;
            while desde < actual && anchos[desde..=actual].iter().sum::<i32>() > hueco {
                desde += 1;
            }
            let mut hijos = Vec::new();
            let mut van = 0;
            for (i, nombre) in nombres.iter().enumerate().skip(desde) {
                van += anchos[i];
                if van > hueco && i > actual {
                    break;
                }
                let mut n = Nodo::texto(PESTANAS + i as u64, tipo, "pestana", nombre);
                if i == actual {
                    n.estados.push(String::from("elegida"));
                }
                hijos.push(n);
            }
            partes.push(Nodo::caja(tipo, "pestanas", hijos));
        }
        if con_campo {
            let vacio = self.filtro.is_empty();
            let texto = if vacio { String::from(self.texto("pista")) } else { format!("{}{}", self.filtro, self.texto("cursor")) };
            let mut n = Nodo::texto(0, tipo, "campo", &texto);
            if vacio {
                n.estados.push(String::from("vacio"));
            }
            partes.push(n);
        }

        let mut lista = Vec::new();
        for f in 0..self.filas {
            let mut celdas = Vec::new();
            for c in 0..self.columnas {
                let i = (self.primera + f) * self.columnas + c;
                let Some(e) = self.en(i) else { break };
                celdas.push(self.celda(i, e, arriba, icono > 0, detalle));
            }
            if f == 0 && self.cuantas() == 0 {
                celdas.push(Nodo::texto(0, tipo, "vacio", self.texto("texto_vacio")));
            }
            let mut renglon = Nodo::caja(tipo, "renglon", celdas);
            renglon.vertical = !en_celdas;
            lista.push(renglon);
        }
        let mut lista = Nodo::caja(tipo, "lista", lista);
        lista.vertical = true;
        partes.push(lista);

        let mut ventana = Nodo::caja(tipo, "ventana", partes);
        (ventana.vertical, ventana.clave) = (true, VENTANA);
        let raiz = lamina::enmarcar(tipo, ventana);
        let hueco = (self.pantalla.ancho + 1024, self.pantalla.alto + 1024);
        let tam = self.lamina.medir(raiz, hueco, &self.a, r, escala_c, ahora_ns);
        let dentro = self.lamina.vista.rect_de(VENTANA).unwrap_or_default();
        let lugar = lamina::lugar(self.texto("lugar")).unwrap_or(lamina::Lugar { h: 1, v: 3 });
        let x = lamina::medida(self.texto("x"), self.pantalla.ancho, escala_c);
        let y = lamina::medida(self.texto("y"), self.pantalla.alto, escala_c);
        self.rect = lamina::situar(self.pantalla, (dentro.ancho, dentro.alto), lugar, x, y);
        Rect::nuevo(self.rect.x - dentro.x, self.rect.y - dentro.y, tam.0, tam.1)
    }

    fn celda(&self, i: usize, e: &Entrada, arriba: bool, iconos: bool, detalle: bool) -> Nodo {
        let tipo = self.tipo;
        let extra = self.extras.get(&e.texto);
        let elegida = i == self.elegida;
        let estado = |mut n: Nodo| {
            if elegida {
                n.estados.push(String::from("elegida"));
            }
            n
        };
        let mut hijos = Vec::new();
        if iconos {
            // El sitio del icono se guarda aunque no lo haya.
            let que = extra.and_then(|x| x.icono.clone()).map_or(Que::Nada, Que::Imagen);
            hijos.push(estado(Nodo::nuevo(0, tipo, "icono", que)));
        }
        let mut texto = estado(Nodo::texto(0, tipo, "texto", &e.texto));
        texto.crece = true;
        match extra.filter(|x| detalle && !x.detalle.is_empty()) {
            Some(x) => {
                let mut columna = Nodo::caja(tipo, "textos", alloc::vec![texto, estado(Nodo::texto(0, tipo, "detalle", &x.detalle))]);
                (columna.vertical, columna.crece) = (true, true);
                hijos.push(columna);
            }
            None => hijos.push(texto),
        }
        let mut fila = estado(Nodo::caja(tipo, "fila", hijos));
        (fila.clave, fila.vertical, fila.crece) = (ENTRADAS + i as u64, arriba, true);
        fila.separacion = if arriba { 0 } else { 8 };
        match extra.filter(|x| tipo == "salida" && !x.nombre.is_empty()) {
            // Cada botón se puede vestir por su nombre.
            Some(x) => {
                let mut n = estado(Nodo::caja(tipo, &x.nombre, alloc::vec![fila]));
                (n.vertical, n.crece) = (true, true);
                n
            }
            None => fila,
        }
    }
}
