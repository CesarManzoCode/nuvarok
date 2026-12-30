//! Los widgets: ventanas libres hechas de partes (`[parte.NOMBRE]`) que se
//! alimentan de variables (`[variable.NOMBRE]`). Aquí se arman sus árboles y se
//! sabe qué hace cada sitio; las órdenes y las acciones las corre el bucle.

pub mod expresiones;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::arbol::{ClaseGrafica, Nodo, Que};
use entorno::ajustes::Ajustes;

use crate::lamina;
use expresiones::{Valor, evaluar, plantilla};

const WIDGETS: usize = 32;
const VARIABLES: usize = 64;
/// Partes que caben en un árbol y lo hondo que puede ser.
const PARTES: usize = 512;
const HONDO: u32 = 12;
const HIJAS: usize = 64;
const REPETIDAS: usize = 128;
const VALOR: usize = 16 * 1024;

#[derive(Clone, Debug)]
pub struct Widget {
    pub nombre: String,
    partes: Vec<String>,
    disposicion: String,
    separacion: i32,
    pub monitor: String,
    pub capa: String,
    pub lugar: String,
    pub x: String,
    pub y: String,
    visible: String,
    pub difuminar: bool,
    pub raton: bool,
    pub abierto: bool,
}

#[derive(Clone, Debug)]
pub struct Variable {
    pub nombre: String,
    pub clase: String,
    pub orden: String,
    pub cada_ns: u64,
    fuente: String,
    mientras: String,
    valor: String,
    /// Cuándo toca correr su orden otra vez.
    pub proxima: u64,
    /// Su orden está corriendo.
    pub corriendo: bool,
}

/// Lo que se puede hacer en un sitio de un widget.
#[derive(Clone, Debug, Default)]
pub struct Zona {
    pub accion: String,
    pub medio: String,
    pub derecho: String,
    pub rueda_arriba: String,
    pub rueda_abajo: String,
    pub al_cambiar: String,
    pub al_desmarcar: String,
    /// Del deslizador: de cuánto a cuánto y si va de abajo arriba.
    pub deslizador: Option<(i32, i32, bool)>,
    /// De la casilla: cómo está.
    pub casilla: Option<bool>,
    /// Del campo: el nombre de la parte que escribe.
    pub campo: Option<String>,
}

#[derive(Default)]
pub struct Widgets {
    pub lista: Vec<Widget>,
    pub variables: Vec<Variable>,
    /// Lo que se ha escrito en cada campo.
    pub escrito: BTreeMap<String, String>,
    pub enfocado: Option<String>,
    /// Los valores de cada gráfica, en milésimas.
    graficas: BTreeMap<String, VecDeque<i32>>,
    /// Lo cambiado con `widget abrir` y `widget cerrar`.
    abiertos: BTreeMap<String, bool>,
}

/// Lo que da una expresión además de las variables declaradas.
pub type Sistema<'a> = &'a dyn Fn(&str) -> Option<Valor>;

/// Lo que hace falta mientras se arma un árbol.
struct Armado<'a> {
    a: &'a Ajustes,
    sistema: Sistema<'a>,
    zonas: &'a mut Vec<Zona>,
    item: Option<(Valor, usize)>,
    van: usize,
}

impl Widgets {
    pub fn configurar(&mut self, a: &Ajustes) {
        self.lista = a
            .objetos("widget")
            .into_iter()
            .take(WIDGETS)
            .map(|nombre| {
                let o = a.objeto("widget", nombre, "");
                let t = |k: &str, d: &str| String::from(o.texto(k).unwrap_or(d));
                Widget {
                    nombre: String::from(nombre),
                    partes: nombres(&t("partes", "")),
                    disposicion: t("disposicion", "vertical"),
                    separacion: o.entero("separacion", 0).clamp(0, 1000) as i32,
                    monitor: t("monitor", "principal"),
                    capa: t("capa", "abajo"),
                    lugar: t("lugar", "arriba_izquierda"),
                    x: t("x", "0"),
                    y: t("y", "0"),
                    visible: t("visible", ""),
                    difuminar: o.si("difuminar", false),
                    raton: o.si("raton", true),
                    abierto: self.abiertos.get(nombre).copied().unwrap_or_else(|| o.si("activo", true)),
                }
            })
            .collect();
        let antes = core::mem::take(&mut self.variables);
        self.variables = a
            .objetos("variable")
            .into_iter()
            .take(VARIABLES)
            .map(|nombre| {
                let o = a.objeto("variable", nombre, "");
                let t = |k: &str, d: &str| String::from(o.texto(k).unwrap_or(d));
                let previa = antes.iter().find(|v| v.nombre == nombre);
                Variable {
                    nombre: String::from(nombre),
                    clase: t("clase", "fija"),
                    orden: t("orden", ""),
                    cada_ns: o.entero("cada", 2000).clamp(100, 86_400_000) as u64 * 1_000_000,
                    fuente: t("fuente", "hora"),
                    mientras: t("mientras", ""),
                    valor: previa.map_or_else(|| t("valor", ""), |v| v.valor.clone()),
                    proxima: 0,
                    corriendo: previa.is_some_and(|v| v.corriendo && v.orden == t("orden", "")),
                }
            })
            .collect();
    }

    pub fn hay_abiertos(&self) -> bool {
        self.lista.iter().any(|w| w.abierto)
    }

    /// `abrir`, `cerrar` o `alternar`; `false` si no hay tal widget.
    pub fn abrir(&mut self, nombre: &str, como: &str) -> bool {
        let Some(w) = self.lista.iter_mut().find(|w| w.nombre == nombre) else { return false };
        w.abierto = match como {
            "abrir" => true,
            "cerrar" => false,
            _ => !w.abierto,
        };
        self.abiertos.insert(w.nombre.clone(), w.abierto);
        true
    }

    pub fn cerrar_todo(&mut self) {
        for w in &mut self.lista {
            w.abierto = false;
            self.abiertos.insert(w.nombre.clone(), false);
        }
    }

    pub fn valor(&self, nombre: &str, sistema: Sistema<'_>) -> Option<Valor> {
        if nombre == "abierto" {
            return Some(Valor::Si(self.hay_abiertos()));
        }
        match self.variables.iter().find(|v| v.nombre == nombre) {
            Some(v) if v.clase == "sistema" => sistema(&v.fuente),
            Some(v) => Some(Valor::Texto(v.valor.clone())),
            None => sistema(nombre),
        }
    }

    /// `true` si cambió.
    pub fn poner(&mut self, nombre: &str, valor: &str) -> bool {
        let Some(v) = self.variables.iter_mut().find(|v| v.nombre == nombre) else { return false };
        let mut fin = valor.len().min(VALOR);
        while !valor.is_char_boundary(fin) {
            fin -= 1;
        }
        let valor = &valor[..fin];
        if v.valor == valor {
            return false;
        }
        v.valor = String::from(valor);
        true
    }

    /// Si a esa variable le toca actualizarse.
    pub fn atendida(&self, v: &Variable, sistema: Sistema<'_>) -> bool {
        v.mientras.is_empty() || evaluar(&v.mientras, &|n| self.valor(n, sistema)).is_some_and(|x| x.cierto())
    }

    pub fn visible(&self, w: &Widget, sistema: Sistema<'_>) -> bool {
        w.abierto && (w.visible.is_empty() || evaluar(&w.visible, &|n| self.valor(n, sistema)).is_none_or(|x| x.cierto()))
    }

    /// Un valor nuevo en cada gráfica que ya se ha visto.
    pub fn muestrear(&mut self, a: &Ajustes, sistema: Sistema<'_>) {
        let partes: Vec<String> = self.graficas.keys().cloned().collect();
        for p in partes {
            let o = a.objeto("parte", &p, "");
            let largo = o.entero("muestras", 60).clamp(2, 512) as usize;
            let v = self.milesimas(a, &p, sistema, None);
            if let Some(g) = self.graficas.get_mut(&p) {
                g.push_back(v);
                while g.len() > largo {
                    g.pop_front();
                }
            }
        }
    }

    fn milesimas(&self, a: &Ajustes, p: &str, sistema: Sistema<'_>, item: Option<&(Valor, usize)>) -> i32 {
        let o = a.objeto("parte", p, "");
        let de = |n: &str| match (n, item) {
            ("item", Some(i)) => Some(i.0.clone()),
            ("indice", Some(i)) => Some(Valor::Num(i.1 as f64)),
            _ => self.valor(n, sistema),
        };
        let v = o.texto("valor").and_then(|t| evaluar(t, &de)).map_or(0.0, |v| v.numero());
        let (min, max) = rango(a, p);
        (((v - f64::from(min)) * 1000.0 / f64::from(max - min)) as i64).clamp(0, 1000) as i32
    }

    /// El árbol de un widget, o de unas partes sueltas; deja en `zonas` lo que
    /// hace cada clave (la clave es su sitio más 1, sumado a `base`).
    pub fn arbol(&mut self, a: &Ajustes, nombre: &str, sistema: Sistema<'_>, zonas: &mut Vec<Zona>) -> Option<Nodo> {
        let w = self.lista.iter().find(|w| w.nombre == nombre)?.clone();
        let mut armado = Armado { a, sistema, zonas, item: None, van: 0 };
        let hijos = w.partes.iter().take(HIJAS).filter_map(|p| self.parte(&mut armado, p, 0)).collect();
        let mut caja = Nodo::caja("widget", &w.nombre, hijos);
        caja.vertical = w.disposicion != "horizontal";
        caja.encimar = w.disposicion == "encimadas";
        caja.separacion = w.separacion;
        Some(lamina::enmarcar(&format!("widget_{}", w.nombre), caja))
    }

    /// Las partes con esos nombres, para quien las pone dentro de otra cosa.
    pub fn sueltas(&mut self, a: &Ajustes, nombres: &[String], sistema: Sistema<'_>, zonas: &mut Vec<Zona>) -> Vec<Nodo> {
        let mut armado = Armado { a, sistema, zonas, item: None, van: 0 };
        nombres.iter().take(HIJAS).filter_map(|p| self.parte(&mut armado, p, 0)).collect()
    }

    fn hijas(&mut self, x: &mut Armado<'_>, partes: &[String], hondo: u32) -> Vec<Nodo> {
        partes.iter().take(HIJAS).filter_map(|p| self.parte(x, p, hondo + 1)).collect()
    }

    fn parte(&mut self, x: &mut Armado<'_>, nombre: &str, hondo: u32) -> Option<Nodo> {
        x.van += 1;
        if hondo > HONDO || x.van > PARTES {
            return None;
        }
        let a = x.a;
        let o = a.objeto("parte", nombre, "");
        let t = |k: &str| o.texto(k).unwrap_or("");
        let item = x.item.clone();
        let sistema = x.sistema;
        let (texto, estado, imagen, expresion, visible, revelar);
        let mut acciones: [String; 7];
        {
            let de = |n: &str| match (n, &item) {
                ("item", Some(i)) => Some(i.0.clone()),
                ("indice", Some(i)) => Some(Valor::Num(i.1 as f64)),
                _ => self.valor(n, sistema),
            };
            visible = t("visible").is_empty() || evaluar(t("visible"), &de).is_none_or(|v| v.cierto());
            if !visible {
                return None;
            }
            texto = plantilla(t("texto"), &de);
            estado = plantilla(t("estado"), &de);
            imagen = plantilla(t("imagen"), &de);
            expresion = evaluar(t("valor"), &de).unwrap_or_default();
            revelar = t("revelar").is_empty() || evaluar(t("revelar"), &de).is_some_and(|v| v.cierto());
            // `{}` es el valor nuevo: se pone al usarlo.
            acciones = ["accion", "accion_medio", "accion_derecho", "rueda_arriba", "rueda_abajo", "al_cambiar", "al_desmarcar"]
                .map(|k| plantilla(&t(k).replace("{}", "{{}}"), &de));
        }
        let clase = match t("clase") {
            "" => "texto",
            c => c,
        };
        let vertical = t("disposicion") == "vertical";
        let hijas = nombres(t("partes"));
        let mut n = Nodo { tipo: "parte", objeto: String::from(nombre), ..Nodo::default() };
        let mut zona = Zona {
            accion: core::mem::take(&mut acciones[0]),
            medio: core::mem::take(&mut acciones[1]),
            derecho: core::mem::take(&mut acciones[2]),
            rueda_arriba: core::mem::take(&mut acciones[3]),
            rueda_abajo: core::mem::take(&mut acciones[4]),
            al_cambiar: core::mem::take(&mut acciones[5]),
            al_desmarcar: core::mem::take(&mut acciones[6]),
            ..Zona::default()
        };
        n.estados.extend(estado.split_whitespace().take(3).map(String::from));
        n.crece = o.si("crece", false);
        n.separacion = o.entero("separacion", 0).clamp(0, 1000) as i32;
        n.vertical = vertical;
        n.encimar = t("disposicion") == "encimadas";
        match clase {
            "caja" => n.hijos = self.hijas(x, &hijas, hondo),
            "boton" => {
                if hijas.is_empty() {
                    n.que = Que::Texto(texto);
                } else {
                    n.hijos = self.hijas(x, &hijas, hondo);
                }
            }
            "revelador" => {
                if revelar {
                    n.hijos = self.hijas(x, &hijas, hondo);
                }
            }
            "imagen" => n.que = Que::Imagen(imagen),
            "deslizador" => {
                let (min, max) = rango(a, nombre);
                n.que = Que::Deslizador { milesimas: self.milesimas(a, nombre, sistema, item.as_ref()), vertical };
                zona.deslizador = Some((min, max, vertical));
            }
            "avance" => n.que = Que::Progreso { milesimas: self.milesimas(a, nombre, sistema, item.as_ref()), vertical },
            "circular" => {
                n.que = Que::Circular { milesimas: self.milesimas(a, nombre, sistema, item.as_ref()) };
                n.hijos = self.hijas(x, &hijas, hondo);
            }
            "grafica" => {
                let valor = self.milesimas(a, nombre, sistema, item.as_ref());
                let g = self.graficas.entry(String::from(nombre)).or_insert_with(|| VecDeque::from([valor]));
                let clase = match t("grafica") {
                    "area" => ClaseGrafica::Area,
                    "barras" => ClaseGrafica::Barras,
                    _ => ClaseGrafica::Linea,
                };
                n.que = Que::Grafica { valores: g.iter().copied().collect(), clase };
            }
            "campo" => {
                let escrito = self.escrito.entry(String::from(nombre)).or_insert_with(|| expresion.texto());
                let enfocado = self.enfocado.as_deref() == Some(nombre);
                if escrito.is_empty() && !enfocado {
                    n.estados.push(String::from("vacio"));
                    n.que = Que::Texto(String::from(t("pista")));
                } else {
                    if enfocado {
                        n.estados.push(String::from("activo"));
                    }
                    n.que = Que::Texto(format!("{escrito}{}", if enfocado { "_" } else { "" }));
                }
                zona.campo = Some(String::from(nombre));
            }
            "casilla" => {
                let marcada = expresion.cierto();
                if marcada {
                    n.estados.push(String::from("marcada"));
                }
                n.que = Que::Texto(format!("[{}] {texto}", if marcada { "x" } else { " " }));
                zona.casilla = Some(marcada);
            }
            "lista" | "repetir" => {
                let plantilla_de = String::from(t("plantilla"));
                let de = |v: &str| match (v, &item) {
                    ("item", Some(i)) => Some(i.0.clone()),
                    _ => self.valor(v, sistema),
                };
                let elementos = evaluar(t("lista"), &de).map(|v| v.elementos()).unwrap_or_default();
                if plantilla_de.is_empty() {
                    n.hijos = self.hijas(x, &hijas, hondo);
                } else if plantilla_de != nombre {
                    let antes = x.item.clone();
                    for (i, e) in elementos.into_iter().take(REPETIDAS).enumerate() {
                        x.item = Some((e, i));
                        n.hijos.extend(self.parte(x, &plantilla_de, hondo + 1));
                    }
                    x.item = antes;
                }
                n.vertical = clase == "lista" || vertical;
            }
            "calendario" => calendario(&mut n, sistema),
            _ => n.que = Que::Texto(texto),
        }
        let pulsable = !zona.accion.is_empty()
            || !zona.medio.is_empty()
            || !zona.derecho.is_empty()
            || !zona.rueda_arriba.is_empty()
            || !zona.rueda_abajo.is_empty()
            || zona.deslizador.is_some()
            || zona.casilla.is_some()
            || zona.campo.is_some();
        if pulsable && x.zonas.len() < PARTES {
            x.zonas.push(zona);
            n.clave = x.zonas.len() as u64;
        }
        Some(n)
    }
}

fn nombres(t: &str) -> Vec<String> {
    t.split(',').map(str::trim).filter(|n| !n.is_empty()).take(HIJAS).map(ToString::to_string).collect()
}

fn rango(a: &Ajustes, p: &str) -> (i32, i32) {
    let o = a.objeto("parte", p, "");
    let min = o.entero("minimo", 0).clamp(-1_000_000, 1_000_000) as i32;
    let max = o.entero("maximo", 100).clamp(-1_000_000, 1_000_000) as i32;
    (min, if max > min { max } else { min + 1 })
}

/// El mes de hoy, por semanas desde el lunes.
fn calendario(n: &mut Nodo, sistema: Sistema<'_>) {
    let numero = |v: &str| sistema(v).map_or(0, |v| v.numero() as i64);
    let (anio, mes, hoy) = (numero("anio"), numero("mes"), numero("dia_del_mes"));
    // Días desde el lunes hasta el primero del mes.
    let semana = numero("dia_semana");
    let primero = (semana - (hoy - 1)).rem_euclid(7);
    let bisiesto = anio % 4 == 0 && anio % 100 != 0 || anio % 400 == 0;
    let dias = match mes {
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(bisiesto),
        _ => 31,
    };
    let mut renglones = alloc::vec![String::from("lu ma mi ju vi sa do")];
    let mut renglon = "   ".repeat(primero as usize);
    for d in 1..=dias {
        // El de hoy, entre ángulos.
        renglon.push_str(&if d == hoy { format!("{d:>2}<") } else { format!("{d:>2} ") });
        if (primero + d) % 7 == 0 || d == dias {
            renglones.push(core::mem::take(&mut renglon));
        }
    }
    n.vertical = true;
    let objeto = format!("{}_renglon", n.objeto);
    n.hijos = renglones.iter().map(|r| Nodo::texto(0, "parte", &objeto, r)).collect();
}
