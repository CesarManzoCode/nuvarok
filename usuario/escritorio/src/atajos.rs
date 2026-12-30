//! Los atajos: los de `[atajos]` (la combinación es la clave y la acción el valor) y
//! los de `[atajo.NOMBRE]`, con sus condiciones. Valen para teclas, botones y rueda.
//! Aquí se decide qué se dispara; cumplirlo es del bucle.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;
use entorno::terminal::Tecla;

pub use crate::acciones::*;
use crate::reglas::Patron;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combinacion {
    pub superior: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub mayus: bool,
    /// Código HID de la tecla, o uno de `especial`.
    pub codigo: u16,
    /// Otra tecla que ya tiene que estar apretada (0: ninguna).
    pub con: u16,
}

/// Lo que no es una tecla, con números que ninguna usa.
pub mod especial {
    /// Más el número del botón, desde 0.
    pub const BOTON: u16 = 0xf000;
    /// Más: 0 arriba, 1 abajo, 2 izquierda, 3 derecha.
    pub const RUEDA: u16 = 0xf100;
    /// Los modificadores sin nada más.
    pub const SOLOS: u16 = 0xf200;
    /// La que sea.
    pub const CUALQUIERA: u16 = 0xf201;
}

// Signos con el código que tienen en la distribución inglesa; `buscar` lleva
// a él la tecla que los escribe en las demás.
const MENOS: u16 = 0x2d;
const MAS: u16 = 0x2e;

const NOMBRES: [(&str, u16); 58] = [
    ("enter", 0x28),
    ("entrar", 0x28),
    ("intro", 0x28),
    ("escape", 0x29),
    ("esc", 0x29),
    ("retroceso", 0x2a),
    ("borrar", 0x2a),
    ("tab", 0x2b),
    ("tabulador", 0x2b),
    ("espacio", 0x2c),
    ("menos", MENOS),
    ("mas", MAS),
    ("coma", 0x36),
    ("punto", 0x37),
    ("bloq_mayus", 0x39),
    ("imprimir", 0x46),
    ("bloq_despl", 0x47),
    ("pausa", 0x48),
    ("insertar", 0x49),
    ("inicio", 0x4a),
    ("repag", 0x4b),
    ("suprimir", 0x4c),
    ("supr", 0x4c),
    ("fin", 0x4d),
    ("avpag", 0x4e),
    ("derecha", 0x4f),
    ("izquierda", 0x50),
    ("abajo", 0x51),
    ("arriba", 0x52),
    ("num_entre", 0x54),
    ("num_por", 0x55),
    ("num_menos", 0x56),
    ("num_mas", 0x57),
    ("num_enter", 0x58),
    ("num_1", 0x59),
    ("num_2", 0x5a),
    ("num_3", 0x5b),
    ("num_4", 0x5c),
    ("num_5", 0x5d),
    ("num_6", 0x5e),
    ("num_7", 0x5f),
    ("num_8", 0x60),
    ("num_9", 0x61),
    ("num_0", 0x62),
    ("num_punto", 0x63),
    ("menu", 0x65),
    ("0", 0x27),
    ("raton_izquierdo", especial::BOTON),
    ("raton_derecho", especial::BOTON + 1),
    ("raton_medio", especial::BOTON + 2),
    ("raton_atras", especial::BOTON + 3),
    ("raton_adelante", especial::BOTON + 4),
    ("rueda_arriba", especial::RUEDA),
    ("rueda_abajo", especial::RUEDA + 1),
    ("rueda_izquierda", especial::RUEDA + 2),
    ("rueda_derecha", especial::RUEDA + 3),
    ("cualquiera", especial::CUALQUIERA),
    ("solo", especial::SOLOS),
];

/// El código HID de una tecla por su nombre (en minúsculas).
fn codigo(nombre: &str) -> Option<u16> {
    if let Some(n) = NOMBRES.iter().find(|n| n.0 == nombre) {
        return Some(n.1);
    }
    // Por su lugar en el teclado: `tecla_53` es el código 0x35.
    if let Some(n) = nombre.strip_prefix("tecla_") {
        return n.parse::<u16>().ok().filter(|n| (4..0xe0).contains(n));
    }
    if let Some(n) = nombre.strip_prefix("raton_") {
        return n.parse::<u16>().ok().filter(|n| (1..=32).contains(n)).map(|n| especial::BOTON + n - 1);
    }
    let mut letras = nombre.chars();
    match (letras.next()?, letras.as_str()) {
        (c @ 'a'..='z', "") => Some(4 + c as u16 - 'a' as u16),
        (c @ '1'..='9', "") => Some(0x1e + c as u16 - '1' as u16),
        ('f', n) => match n.parse::<u16>().ok()? {
            n @ 1..=12 => Some(0x39 + n),
            n @ 13..=24 => Some(0x68 + n - 13),
            _ => None,
        },
        _ => None,
    }
}

/// `super+mayus+q`; con dos teclas, la primera ya está apretada: `super+a+b`. Solo
/// modificadores: `super`.
pub fn combinacion(texto: &str) -> Option<Combinacion> {
    let mut c = Combinacion { superior: false, ctrl: false, alt: false, mayus: false, codigo: 0, con: 0 };
    for parte in texto.split('+').map(str::trim) {
        match parte.to_lowercase().as_str() {
            "super" | "meta" => c.superior = true,
            "ctrl" | "control" => c.ctrl = true,
            "alt" => c.alt = true,
            "mayus" | "shift" => c.mayus = true,
            otra if c.codigo == 0 => c.codigo = codigo(otra)?,
            otra if c.con == 0 => (c.con, c.codigo) = (c.codigo, codigo(otra)?),
            _ => return None,
        }
    }
    if c.codigo == 0 && (c.superior || c.ctrl || c.alt || c.mayus) {
        c.codigo = especial::SOLOS;
    }
    (c.codigo != 0).then_some(c)
}

impl Combinacion {
    /// Las mismas teclas, sin contar los modificadores.
    fn misma_tecla(&self, otra: &Combinacion) -> bool {
        self.codigo == otra.codigo || self.codigo == especial::CUALQUIERA && otra.codigo < especial::BOTON
    }

    fn mismos_modificadores(&self, o: &Combinacion) -> bool {
        (self.superior, self.ctrl, self.alt, self.mayus) == (o.superior, o.ctrl, o.alt, o.mayus)
    }

    pub fn texto(&self) -> String {
        let mut t = String::new();
        for (esta, nombre) in [(self.superior, "super"), (self.ctrl, "ctrl"), (self.alt, "alt"), (self.mayus, "mayus")] {
            if esta {
                t.push_str(nombre);
                t.push('+');
            }
        }
        if self.codigo == especial::SOLOS {
            t.pop();
            return t;
        }
        for c in [self.con, self.codigo].into_iter().filter(|c| *c != 0) {
            match NOMBRES.iter().find(|n| n.1 == c) {
                Some(n) => t.push_str(n.0),
                None => t.push_str(&match c {
                    0x04..=0x1d => String::from(char::from(b'a' + (c - 4) as u8)),
                    0x1e..=0x26 => format!("{}", c - 0x1d),
                    0x3a..=0x45 => format!("f{}", c - 0x39),
                    0x68..=0x73 => format!("f{}", c - 0x68 + 13),
                    _ if c >= especial::BOTON => format!("raton_{}", c - especial::BOTON + 1),
                    _ => format!("tecla_{}", c),
                }),
            }
            t.push('+');
        }
        t.pop();
        t
    }
}

/// Cuándo corre la acción de un atajo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cuando {
    #[default]
    Apretar,
    Soltar,
    /// Después de tenerlo apretado ese rato (milisegundos).
    Sostener(u32),
    /// Al soltar el botón sin haber movido el ratón, o habiéndolo movido.
    Clic,
    Arrastre,
}

#[derive(Clone, Debug)]
pub struct Atajo {
    /// Una detrás de otra; casi siempre es una sola.
    pub teclas: Vec<Combinacion>,
    pub accion: Accion,
    /// La acción como se escribió.
    pub texto: String,
    /// Vacío si es de `[atajos]`.
    pub nombre: String,
    pub descripcion: String,
    pub cuando: Cuando,
    /// Vacío: el normal.
    pub modo: String,
    pub en_todos_los_modos: bool,
    /// Con la tecla sostenida vuelve a correr; `None`: según la acción.
    pub repetir: Option<bool>,
    pub con_bloqueo: bool,
    /// La tecla también llega a la ventana; `si_falla`: solo si la acción no pudo.
    pub sin_consumir: bool,
    pub si_falla: bool,
    pub sin_modificadores: bool,
    /// Corre aunque otro use las mismas teclas.
    pub siempre: bool,
    /// Aunque la ventana haya pedido los atajos para ella, o tenga el ratón capturado.
    pub aunque_los_pida: bool,
    pub con_captura: bool,
    /// Solo con el aparato que se llame así.
    pub dispositivo: Option<Patron>,
}

impl Atajo {
    fn simple(c: Combinacion, accion: Accion, texto: String) -> Atajo {
        Atajo {
            teclas: alloc::vec![c],
            accion,
            texto,
            nombre: String::new(),
            descripcion: String::new(),
            cuando: Cuando::Apretar,
            modo: String::new(),
            en_todos_los_modos: false,
            repetir: None,
            con_bloqueo: false,
            sin_consumir: false,
            si_falla: false,
            sin_modificadores: false,
            siempre: false,
            aunque_los_pida: false,
            con_captura: false,
            dispositivo: None,
        }
    }

    fn repite(&self) -> bool {
        // Una tecla sostenida no cierra ni abre una cosa tras otra.
        self.repetir.unwrap_or(matches!(self.accion, Accion::Foco(_) | Accion::Mover(_)))
    }
}

/// Un modo: mientras rige, solo valen sus atajos.
#[derive(Clone, Debug)]
pub struct Modo {
    pub nombre: String,
    /// A cuál se pasa después de una acción; `None`, a ninguno.
    pub despues: Option<String>,
    /// Una tecla que no es de nadie lo termina.
    pub salir_con_otra: bool,
}

/// Los de fábrica (los de `configuracion`); `flechas` y `1..9` valen por las
/// cuatro y las nueve teclas.
const FABRICA: [(&str, &str); 16] = [
    ("super+enter", "abrir terminal"),
    ("super+e", "abrir archivos"),
    ("super+d", "lanzador"),
    ("super+q", "cerrar"),
    ("super+f", "pantalla_completa"),
    ("super+v", "flotante"),
    ("super+h", "minimizar"),
    ("super+mayus+h", "restaurar"),
    ("super+flechas", "foco"),
    ("super+mayus+flechas", "mover"),
    ("super+1..9", "espacio"),
    ("super+mayus+1..9", "llevar"),
    ("super+tab", "siguiente"),
    ("super+o", "otra_pantalla"),
    ("super+mayus+o", "llevar_a_otra_pantalla"),
    ("super+mayus+e", "salir"),
];

/// La lista, si la distribución es la inglesa (dónde caen `menos` y `mas`) y los modos.
#[derive(Clone, Debug, Default)]
pub struct Atajos(pub Vec<Atajo>, pub bool, pub Vec<Modo>);

/// Lo que se apretó, soltó o repitió.
#[derive(Clone, Copy, Debug)]
pub struct Golpe<'a> {
    pub c: Combinacion,
    pub repetida: bool,
    pub bloqueada: bool,
    /// La ventana con el foco pidió los atajos para ella.
    pub pedidos: bool,
    pub captada: bool,
    pub dispositivo: &'a str,
}

/// Lo que hay que hacer con un golpe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resultado {
    /// Las acciones y si, de no poder, la tecla sigue a la ventana.
    pub acciones: Vec<(Accion, bool)>,
    /// No le llega a la ventana.
    pub tragar: bool,
}

/// Lo que está a medias: secuencias, teclas sostenidas y el modo.
#[derive(Clone, Debug, Default)]
pub struct Mano {
    modo: String,
    seguidas: Vec<Combinacion>,
    /// Hasta cuándo se espera la que sigue.
    vence: u64,
    /// Lo que corre al soltar esa tecla, y si es de clic, dónde se apretó.
    al_soltar: Vec<(u16, Cuando, (i32, i32), Accion)>,
    /// Lo que corre si sigue apretada.
    sostenidas: Vec<(u16, u64, Accion)>,
    /// Los modificadores apretados sin nada más.
    solos: Option<Combinacion>,
}

/// Cuánto se espera la tecla que sigue de una secuencia.
const ESPERA_NS: u64 = 1_500_000_000;

impl Mano {
    pub fn modo(&self) -> &str {
        &self.modo
    }

    pub fn poner_modo(&mut self, modo: &str) {
        self.modo = String::from(modo);
        self.seguidas.clear();
    }

    /// Lo que falta para que venza algo, para despertar entonces.
    pub fn plazo(&self) -> Option<u64> {
        let espera = (!self.seguidas.is_empty()).then_some(self.vence);
        self.sostenidas.iter().map(|s| s.1).chain(espera).min()
    }

    /// Lo que se sostuvo el rato que pedía.
    pub fn vencer(&mut self, ahora: u64) -> Vec<Accion> {
        if !self.seguidas.is_empty() && ahora >= self.vence {
            self.seguidas.clear();
        }
        let mut listas = Vec::new();
        self.sostenidas.retain(|s| {
            if ahora >= s.1 {
                listas.push(s.2.clone());
            }
            ahora < s.1
        });
        listas
    }

    /// Al bloquear, o si se perdieron avisos.
    pub fn olvidar(&mut self) {
        self.seguidas.clear();
        self.al_soltar.clear();
        self.sostenidas.clear();
        self.solos = None;
    }

    /// Se soltó una tecla o un botón: lo que esperaba eso.
    pub fn soltar(&mut self, codigo: u16, punto: (i32, i32), umbral: i32) -> Vec<Accion> {
        self.sostenidas.retain(|s| s.0 != codigo);
        let mut listas = Vec::new();
        self.al_soltar.retain(|(c, cuando, desde, accion)| {
            if *c != codigo {
                return true;
            }
            let movido = (punto.0 - desde.0).abs() + (punto.1 - desde.1).abs() > umbral;
            if match cuando {
                Cuando::Clic => !movido,
                Cuando::Arrastre => movido,
                _ => true,
            } {
                listas.push(accion.clone());
            }
            false
        });
        listas
    }
}

impl Atajos {
    pub fn fabrica() -> Atajos {
        Atajos::de(FABRICA.iter().copied()).0
    }

    /// De pares (combinación, acción); devuelve además lo que no se entendió.
    pub fn de<'a>(pares: impl Iterator<Item = (&'a str, &'a str)>) -> (Atajos, Vec<String>) {
        let mut atajos = Atajos::default();
        let mut problemas = Vec::new();
        for (clave, valor) in pares {
            if valor.trim().is_empty() || valor.trim() == "nada" {
                continue;
            }
            let grupo: Vec<(String, String)> = if let Some(antes) = clave.strip_suffix("flechas") {
                let verbo = valor.split_whitespace().next().unwrap_or("");
                DIRECCIONES.iter().map(|d| (format!("{}{}", antes, d.0), format!("{} {}", verbo, d.0))).collect()
            } else if let Some(antes) = clave.strip_suffix("1..9") {
                let verbo = valor.split_whitespace().next().unwrap_or("");
                (1..=9).map(|n| (format!("{}{}", antes, n), format!("{} {}", verbo, n))).collect()
            } else {
                alloc::vec![(String::from(clave), String::from(valor))]
            };
            for (c, a) in grupo {
                match (combinacion(&c), accion(&a)) {
                    (Some(c), Ok(hace)) => {
                        atajos.0.retain(|x| x.teclas != [c]);
                        atajos.0.push(Atajo::simple(c, hace, a));
                    }
                    (None, _) => problemas.push(format!("atajos: «{}» no es una combinación", c)),
                    (_, Err(e)) => problemas.push(format!("atajos: {}: {}", c, e)),
                }
            }
        }
        (atajos, problemas)
    }

    /// Agrega los de `[atajo.NOMBRE]` y los modos; devuelve lo que no se entendió.
    pub fn completar(&mut self, a: &Ajustes) -> Vec<String> {
        let mut problemas = Vec::new();
        for n in a.objetos("modo") {
            let o = a.objeto("modo", n, "");
            self.2.push(Modo {
                nombre: String::from(n),
                despues: o.texto("despues").filter(|d| !d.is_empty()).map(|d| String::from(if d == "normal" { "" } else { d })),
                salir_con_otra: o.si("salir_con_otra", false),
            });
        }
        for n in a.objetos("atajo").into_iter().take(1024) {
            let o = a.objeto("atajo", n, "");
            if !o.si("activo", true) {
                continue;
            }
            let texto = o.texto("accion").unwrap_or("").trim();
            let teclas: Option<Vec<Combinacion>> =
                o.texto("teclas").unwrap_or("").split([' ', ',']).filter(|t| !t.is_empty()).map(combinacion).collect();
            let Some(teclas) = teclas.filter(|t| !t.is_empty() && t.len() <= 8) else {
                problemas.push(format!("[atajo.{}] teclas: «{}» no es una combinación", n, o.texto("teclas").unwrap_or("")));
                continue;
            };
            let hace = match accion(texto) {
                Ok(a) => a,
                Err(e) => {
                    problemas.push(format!("[atajo.{}] accion: {}", n, e));
                    continue;
                }
            };
            let si = |clave: &str| o.si(clave, false);
            self.0.push(Atajo {
                cuando: match o.texto("cuando").unwrap_or("") {
                    "soltar" => Cuando::Soltar,
                    "sostener" => Cuando::Sostener(o.entero("sostener_ms", 500).clamp(50, 10_000) as u32),
                    "clic" => Cuando::Clic,
                    "arrastre" => Cuando::Arrastre,
                    _ => Cuando::Apretar,
                },
                teclas,
                accion: hace,
                texto: String::from(texto),
                nombre: String::from(n),
                descripcion: String::from(o.texto("descripcion").unwrap_or("")),
                modo: String::from(o.texto("modo").filter(|m| *m != "normal").unwrap_or("")),
                en_todos_los_modos: si("en_todos_los_modos"),
                repetir: o.texto("repetir").filter(|r| !r.is_empty()).map(|r| r == "si"),
                con_bloqueo: si("con_bloqueo"),
                sin_consumir: si("tambien_a_la_ventana"),
                si_falla: si("a_la_ventana_si_falla"),
                sin_modificadores: si("sin_modificadores"),
                siempre: si("siempre"),
                aunque_los_pida: si("aunque_los_pida"),
                con_captura: si("con_captura"),
                dispositivo: o.texto("dispositivo").filter(|d| !d.is_empty()).map(Patron::de),
            });
        }
        for x in self.0.iter().filter(|x| !x.modo.is_empty()) {
            if !self.0.iter().any(|y| matches!(y.accion, Accion::Modo(_)) && (y.modo == x.modo || y.en_todos_los_modos))
                && !self.2.iter().any(|m| m.nombre == x.modo && (m.despues.is_some() || m.salir_con_otra))
            {
                let p = format!("el modo «{}» no tiene un atajo que salga de él; escape lo termina", x.modo);
                if !problemas.contains(&p) {
                    problemas.push(p);
                }
            }
        }
        problemas
    }

    /// La combinación de una tecla, con `menos` y `mas` donde caigan.
    pub fn de_tecla(&self, t: &Tecla) -> Combinacion {
        let codigo = match t.codigo {
            _ if t.es_entrar() => 0x28,
            0x56 => MENOS,
            0x57 => MAS,
            0x38 if !self.1 => MENOS,
            0x30 if !self.1 => MAS,
            MENOS | MAS if !self.1 => 0,
            otro => otro,
        };
        Combinacion { superior: t.superior, ctrl: t.ctrl, alt: t.alt, mayus: t.mayus, codigo, con: 0 }
    }

    pub fn buscar(&self, t: &Tecla) -> Option<&Accion> {
        let buscada = self.de_tecla(t);
        self.0.iter().rev().find(|a| a.modo.is_empty() && a.teclas == [buscada]).map(|a| &a.accion)
    }

    /// Si algún atajo usa los modificadores solos, para no mirarlos si no.
    pub fn hay_solos(&self) -> bool {
        self.0.iter().any(|a| a.teclas.iter().any(|t| t.codigo == especial::SOLOS))
    }

    /// Una tecla (con las que ya están apretadas), un botón o la rueda.
    pub fn golpear(&self, mano: &mut Mano, g: &Golpe<'_>, crudo: u16, apretadas: &[u16], punto: (i32, i32), ahora: u64) -> Resultado {
        let mut r = Resultado::default();
        if g.c.codigo != especial::SOLOS {
            mano.solos = None;
        }
        if g.c.codigo == 0 {
            return r;
        }
        if !mano.seguidas.is_empty() && ahora >= mano.vence {
            mano.seguidas.clear();
        }
        // De un modo siempre se puede salir.
        if !mano.modo.is_empty() && g.c.codigo == 0x29 && !self.0.iter().any(|a| a.modo == mano.modo && a.teclas[0].codigo == 0x29) {
            mano.poner_modo("");
            r.tragar = true;
            return r;
        }
        let vale = |a: &Atajo, i: usize, modo: &str| {
            let t = &a.teclas[i];
            (a.modo == modo || a.en_todos_los_modos)
                && t.misma_tecla(&g.c)
                && (a.sin_modificadores || t.mismos_modificadores(&g.c))
                && (t.con == 0 || apretadas.contains(&t.con))
                && (!g.bloqueada || a.con_bloqueo)
                && (!g.pedidos || a.aunque_los_pida)
                && (!g.captada || a.con_captura || t.superior)
                && a.dispositivo.as_ref().is_none_or(|d| d.casa(g.dispositivo))
        };
        let hechas = mano.seguidas.len();
        let empieza_igual = |a: &Atajo| a.teclas.len() > hechas && a.teclas[..hechas] == mano.seguidas[..];
        let encuentra = |hechas: usize, igual: &dyn Fn(&Atajo) -> bool| -> (Vec<usize>, bool) {
            let van = |a: &&Atajo| igual(a) && vale(a, hechas, &mano.modo);
            let mut completos: Vec<usize> = Vec::new();
            let mut a_medias = false;
            for (i, a) in self.0.iter().enumerate().filter(|(_, a)| van(a)) {
                if a.teclas.len() == hechas + 1 {
                    completos.push(i);
                } else {
                    a_medias = true;
                }
            }
            // Una tecla propia manda sobre `cualquiera`; de las iguales, la última.
            if completos.iter().any(|i| self.0[*i].teclas[hechas].codigo != especial::CUALQUIERA) {
                completos.retain(|i| self.0[*i].teclas[hechas].codigo != especial::CUALQUIERA || self.0[*i].siempre);
            }
            let ultima = completos.iter().rev().find(|i| !self.0[**i].siempre).copied();
            completos.retain(|i| self.0[*i].siempre || Some(*i) == ultima || self.0[*i].cuando != ultima.map_or(Cuando::Apretar, |u| self.0[u].cuando));
            (completos, a_medias)
        };
        let (mut completos, mut a_medias) = encuentra(hechas, &empieza_igual);
        let mut desde_cero = hechas == 0;
        if completos.is_empty() && !a_medias && hechas > 0 {
            (completos, a_medias) = encuentra(0, &|_| true);
            desde_cero = true;
        }
        if completos.is_empty() {
            if a_medias && !g.repetida {
                if desde_cero {
                    mano.seguidas.clear();
                }
                mano.seguidas.push(g.c);
                mano.vence = ahora + ESPERA_NS;
            } else if !a_medias && !g.repetida {
                mano.seguidas.clear();
                if let Some(m) = self.2.iter().find(|m| m.nombre == mano.modo && m.salir_con_otra)
                    && g.c.codigo < especial::BOTON
                {
                    mano.modo = m.despues.clone().unwrap_or_default();
                }
            }
            r.tragar = a_medias;
            return r;
        }
        let mut corrio = false;
        for i in completos {
            let a = &self.0[i];
            r.tragar |= !a.sin_consumir;
            if g.repetida {
                if a.repite() && a.cuando == Cuando::Apretar {
                    r.acciones.push((a.accion.clone(), false));
                }
                continue;
            }
            corrio = true;
            match a.cuando {
                Cuando::Apretar => r.acciones.push((a.accion.clone(), a.si_falla)),
                Cuando::Sostener(ms) => mano.sostenidas.push((crudo, ahora + u64::from(ms) * 1_000_000, a.accion.clone())),
                cuando => mano.al_soltar.push((crudo, cuando, punto, a.accion.clone())),
            }
        }
        if corrio {
            mano.seguidas.clear();
            if let Some(d) = self.2.iter().find(|m| m.nombre == mano.modo).and_then(|m| m.despues.clone()) {
                mano.modo = d;
            }
        }
        r
    }

    /// Un modificador se apretó o se soltó; si se soltaron sin usarse con nada, lo que
    /// dispara tenerlos solos.
    pub fn modificador(&self, mano: &mut Mano, c: Combinacion, apretado: bool, g: &Golpe<'_>, ahora: u64) -> Resultado {
        if apretado {
            mano.solos = Some(c);
            return Resultado::default();
        }
        let Some(solos) = mano.solos.take() else { return Resultado::default() };
        self.golpear(mano, &Golpe { c: solos, ..*g }, especial::SOLOS, &[], (0, 0), ahora)
    }

    /// La acción de una combinación escrita, para quien la enseña.
    pub fn iter(&self) -> impl Iterator<Item = &Atajo> {
        self.0.iter()
    }
}
