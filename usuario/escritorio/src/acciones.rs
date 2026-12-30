//! Las acciones del escritorio y cómo se escriben. Son las mismas en un atajo, un
//! botón, un gesto, la barra o la orden `escritorio accion`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::reglas::{Medida, Patron};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direccion {
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
}

pub(crate) const DIRECCIONES: [(&str, Direccion); 4] = [
    ("izquierda", Direccion::Izquierda),
    ("derecha", Direccion::Derecha),
    ("arriba", Direccion::Arriba),
    ("abajo", Direccion::Abajo),
];

impl Direccion {
    pub fn de(texto: &str) -> Option<Direccion> {
        DIRECCIONES.iter().find(|d| d.0 == texto).map(|d| d.1)
    }
}

/// Sin decir cuál, pasa de una a la otra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cambio {
    Alternar,
    Si,
    No,
}

impl Cambio {
    fn de(t: &str) -> Result<Cambio, String> {
        Ok(match t {
            "" | "alternar" => Cambio::Alternar,
            "si" => Cambio::Si,
            "no" => Cambio::No,
            _ => return Err(format!("«{}» no vale: `si`, `no` o nada", t)),
        })
    }

    pub fn a(self, antes: bool) -> bool {
        match self {
            Cambio::Alternar => !antes,
            Cambio::Si => true,
            Cambio::No => false,
        }
    }
}

/// De qué ventana se habla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// La que tiene el foco.
    Activa,
    Id(u32),
    Programa(Patron),
    Titulo(Patron),
    Etiqueta(Patron),
    /// La primera que flota, o que está en el mosaico, en el espacio del foco.
    Flotante,
    Mosaico,
    BajoElPuntero,
}

impl Selector {
    pub fn de(t: &str) -> Result<Selector, String> {
        Ok(match t.split_once(':') {
            Some(("ventana", n)) => Selector::Id(n.parse().map_err(|_| format!("«{}» no es el número de una ventana", n))?),
            Some(("programa", p)) => Selector::Programa(Patron::de(p)),
            Some(("titulo", p)) => Selector::Titulo(Patron::de(p)),
            Some(("etiqueta", p)) => Selector::Etiqueta(Patron::de(p)),
            _ => match t {
                "activa" => Selector::Activa,
                "flotante" => Selector::Flotante,
                "mosaico" => Selector::Mosaico,
                "puntero" => Selector::BajoElPuntero,
                _ if t.parse::<u32>().is_ok() => Selector::Id(t.parse().unwrap_or(0)),
                _ => {
                    return Err(format!(
                        "«{}» no dice qué ventana: activa, puntero, flotante, mosaico, ventana:N, programa:…, titulo:… o etiqueta:…",
                        t
                    ));
                }
            },
        })
    }
}

/// Un espacio, por su número, su nombre o respecto al de ahora.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destino {
    /// Desde 0.
    Numero(usize),
    Relativo(i32),
    /// Entre los que tienen ventanas o se ven, de cualquier pantalla.
    Abierto(i32),
    /// Entre los abiertos de esta pantalla.
    Pantalla(i32),
    /// Y también los vacíos que siguen.
    PantallaConVacios(i32),
    Anterior,
    AnteriorDePantalla,
    Vacio,
    /// El primero vacío después del de ahora.
    VacioSiguiente,
    VacioDePantalla,
    Nombre(String),
    /// Vacío, el que no tiene nombre.
    Especial(String),
}

impl Destino {
    pub fn de(t: &str) -> Result<Destino, String> {
        let malo = || {
            format!(
                "«{}» no es un espacio: un número, +1, -1, abierto+1, pantalla+1, pantalla_vacios+1, anterior, anterior_pantalla, vacio, vacio_siguiente, vacio_pantalla, nombre:… o especial[:…]",
                t
            )
        };
        let pasos = |r: &str| {
            let n = r.starts_with(['+', '-']).then(|| r.parse::<i32>().ok()).flatten();
            n.filter(|n| (-1000..=1000).contains(n))
        };
        if let Some(n) = pasos(t) {
            return Ok(Destino::Relativo(n));
        }
        if let Ok(n) = t.parse::<usize>() {
            return if n >= 1 { Ok(Destino::Numero(n - 1)) } else { Err(malo()) };
        }
        if let Some(n) = t.strip_prefix("nombre:").filter(|n| !n.is_empty()) {
            return Ok(Destino::Nombre(n.chars().take(64).collect()));
        }
        if let Some(n) = t.strip_prefix("especial:") {
            return Ok(Destino::Especial(n.chars().take(64).collect()));
        }
        Ok(match t {
            "anterior" => Destino::Anterior,
            "anterior_pantalla" => Destino::AnteriorDePantalla,
            "vacio" => Destino::Vacio,
            "vacio_siguiente" => Destino::VacioSiguiente,
            "vacio_pantalla" => Destino::VacioDePantalla,
            "especial" => Destino::Especial(String::new()),
            _ => {
                if let Some(n) = t.strip_prefix("abierto").and_then(pasos) {
                    Destino::Abierto(n)
                } else if let Some(n) = t.strip_prefix("pantalla_vacios").and_then(pasos) {
                    Destino::PantallaConVacios(n)
                } else if let Some(n) = t.strip_prefix("pantalla").and_then(pasos) {
                    Destino::Pantalla(n)
                } else {
                    return Err(malo());
                }
            }
        })
    }
}

/// Una pantalla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CualPantalla {
    /// La del foco.
    Actual,
    /// Desde 0.
    Numero(usize),
    Relativa(i32),
    Hacia(Direccion),
    Nombre(String),
}

impl CualPantalla {
    pub fn de(t: &str) -> CualPantalla {
        if let Some(d) = Direccion::de(t) {
            return CualPantalla::Hacia(d);
        }
        if t.starts_with(['+', '-'])
            && let Ok(n) = t.parse::<i32>()
        {
            return CualPantalla::Relativa(n.clamp(-64, 64));
        }
        match t.parse::<usize>() {
            Ok(n) if n >= 1 => CualPantalla::Numero(n - 1),
            _ if t == "actual" => CualPantalla::Actual,
            _ => CualPantalla::Nombre(String::from(t)),
        }
    }
}

/// Con cuál se intercambia una ventana.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Con {
    Hacia(Direccion),
    Siguiente,
    Anterior,
    Ventana(Selector),
}

/// Lo que se hace con el grupo de una ventana.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeGrupo {
    /// Hacer uno con ella, o deshacer el suyo.
    Formar(Cambio),
    Siguiente,
    Anterior,
    /// Desde 0.
    Pestana(usize),
    Recorrer { atras: bool },
    Meter(Direccion),
    MeterOCrear(Direccion),
    Sacar(Option<Direccion>),
    Bloquear(Cambio),
    BloquearTodos(Cambio),
    Prohibir(Cambio),
    IgnorarBloqueo(Cambio),
}

/// Lo que cubre una ventana.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cubre {
    #[default]
    Nada,
    /// El lugar del mosaico, con la barra a la vista.
    Maximizada,
    Completa,
}

impl Cubre {
    fn de(t: &str) -> Result<Cubre, String> {
        Ok(match t {
            "nada" => Cubre::Nada,
            "maximizada" => Cubre::Maximizada,
            "completa" => Cubre::Completa,
            _ => return Err(format!("«{}» no vale: nada, maximizada o completa", t)),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parte {
    Barra,
    Paneles,
    Efectos,
}

/// Qué parte del escritorio entiende las acciones que empiezan así.
fn parte(verbo: &str) -> Option<Parte> {
    Some(match verbo {
        "barra" | "modulo" => Parte::Barra,
        "lanzador" | "avisos" | "bloqueo" | "salida" | "indicador" | "widget" => Parte::Paneles,
        "fondo" | "zoom" | "filtro" | "cursor" => Parte::Efectos,
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    /// `terminal`, `archivos`, `editor`, `monitor` o un programa del sistema.
    Abrir(String),
    /// Una aplicación de Linux (`entorno::linux::Aplicacion`).
    Linux { nombre: String, distribucion: String, argumentos: Vec<String>, en_terminal: bool },
    /// Una orden del intérprete o de Linux, sin ventana; con reglas para la que abra.
    Ejecutar { orden: String, reglas: Vec<(String, String)> },
    Lista(Vec<Accion>),
    /// La misma acción sobre otra ventana, sin darle el foco.
    Sobre(Selector, Box<Accion>),
    /// De otra parte del escritorio, con sus palabras (la primera, la suya).
    De(Parte, Vec<String>),
    Lanzador,

    Cerrar,
    /// Terminar el programa de la ventana sin preguntarle.
    Matar,
    /// La siguiente en que se haga clic se termina.
    ElegirYMatar,
    PantallaCompleta,
    PonerCompleta(Cambio),
    Maximizar(Cambio),
    /// Lo que cubre y lo que se le dice al programa.
    Cubrir { cubre: Cubre, dicho: Cubre },
    Flotante,
    PonerFlotante(Cambio),
    Fijar(Cambio),
    Seudo(Cambio),
    Centrar,
    Minimizar,
    /// Vuelve a la vista una minimizada; sin decir cuál, la última.
    Restaurar(Option<u32>),
    Adelante,
    Atras,
    MoverA(Medida, Medida),
    MoverPor(i32, i32),
    Medir(Medida, Medida),
    Crecer(i32, i32),
    /// Con el botón apretado: la ventana sigue al ratón.
    Arrastrar,
    Estirar { proporcion: bool },
    Etiquetar(String),
    SinEtiquetas,
    Propiedad(String, String),
    /// Muestra u oculta la que quedó tragada.
    Tragada,

    Foco(Direccion),
    Mover(Direccion),
    /// Como `Mover`, y entra al grupo o sale del suyo.
    MoverConGrupo(Direccion),
    Intercambiar(Con),
    Siguiente,
    /// Solo del espacio; `flotan`: solo las que flotan o solo las que no.
    Recorrer { atras: bool, flotan: Option<bool> },
    Enfocar(Selector),
    EnfocarUltima,
    /// La que pide atención o, si ninguna, la última.
    EnfocarUrgente,
    /// Un mensaje para el acomodo.
    Acomodo(Vec<String>),
    Grupo(DeGrupo),

    /// Desde 0.
    Espacio(usize),
    Llevar(usize),
    IrA(Destino),
    /// En la pantalla del foco aunque se vea en otra.
    TraerAqui(Destino),
    LlevarA { a: Destino, seguir: bool },
    /// Lo muestra en su pantalla sin darle el foco.
    Mostrar(Destino),
    Especial(String),
    EspacioAPantalla(Option<Destino>, CualPantalla),
    NombrarEspacio(String),
    NumerarEspacio(usize),
    IntercambiarPantallas(CualPantalla, CualPantalla),

    /// El foco pasa a la pantalla que sigue.
    OtraPantalla,
    /// Y la ventana con él.
    LlevarAOtraPantalla,
    FocoAPantalla(CualPantalla),
    LlevarAPantalla { a: CualPantalla, seguir: bool },
    /// Apaga o enciende la imagen de los monitores.
    Pantallas(Cambio),

    PunteroA(i32, i32),
    /// 0 a 3, desde abajo a la izquierda en contra del reloj.
    PunteroAEsquina(u8),
    /// Vacío: el normal.
    Modo(String),
    /// La tecla del atajo sigue a la ventana.
    PasarTecla,
    EnviarAtajo(String),
    /// Solo apretar (`true`) o solo soltar.
    EnviarTecla(String, bool),
    SoltarCaptura,
    /// Un suceso para quien esté suscrito.
    Suceso(String),
    Recargar,
    Repintar,

    /// El menú de salir.
    Menu,
    SalirDelEscritorio,
    Apagar,
    Reiniciar,
    Bloquear,
    Suspender,
    /// Cerrar el menú sin hacer nada.
    Nada,
}

fn dos(t: &str) -> Option<(&str, &str)> {
    let (a, b) = t.split_once(' ')?;
    let b = b.trim();
    (!b.contains(' ')).then_some((a, b))
}

fn dos_numeros(t: &str) -> Result<(i32, i32), String> {
    dos(t)
        .and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)))
        .map(|(a, b)| (a.clamp(-32_767, 32_767), b.clamp(-32_767, 32_767)))
        .ok_or_else(|| format!("«{}» no son dos números", t))
}

fn dos_medidas(t: &str) -> Result<(Medida, Medida), String> {
    Medida::dos(t).ok_or_else(|| format!("«{}» no son dos medidas: `640 480` o `50% 60%`", t))
}

pub fn accion(texto: &str) -> Result<Accion, String> {
    leer(texto, 0)
}

fn leer(texto: &str, hondo: u32) -> Result<Accion, String> {
    if hondo > 8 {
        return Err(String::from("hay demasiadas acciones una dentro de otra"));
    }
    // El nombre de un programa se respeta tal como está escrito.
    let texto = texto.trim();
    let (verbo, resto) = texto.split_once(' ').map_or((texto, ""), |(v, r)| (v, r.trim()));
    let falta = |que: &str| format!("a `{}` le falta {}", verbo, que);
    let direccion = |t: &str| Direccion::de(t).ok_or_else(|| falta("la dirección: izquierda, derecha, arriba o abajo"));
    let cambio = || Cambio::de(resto);
    let lleno = |que: &str| if resto.is_empty() { Err(falta(que)) } else { Ok(String::from(resto)) };
    // `… sin_seguir`
    let (con_foco, seguir) = resto.strip_suffix(" sin_seguir").map_or((resto, true), |r| (r.trim(), false));
    let sola = |a: Accion| if resto.is_empty() { Ok(a) } else { Err(format!("`{}` no lleva nada más: sobra «{}»", verbo, resto)) };
    if let Some(p) = parte(verbo)
        && !(verbo == "lanzador" && resto.is_empty())
    {
        return Ok(Accion::De(p, texto.split_whitespace().map(ToString::to_string).collect()));
    }
    Ok(match verbo {
        "abrir" => Accion::Abrir(lleno("el nombre del programa")?),
        "ejecutar" => {
            let (reglas, orden) = match resto.strip_prefix('[').and_then(|r| r.split_once(']')) {
                Some((r, orden)) => (r, orden.trim()),
                None => ("", resto),
            };
            if orden.is_empty() {
                return Err(falta("la orden"));
            }
            let mut pares = Vec::new();
            for uno in reglas.split(';').map(str::trim).filter(|u| !u.is_empty()) {
                let (k, v) = uno.split_once('=').ok_or_else(|| format!("«{}» no es una regla: `clave = valor`", uno))?;
                pares.push((String::from(k.trim()), String::from(v.trim())));
            }
            Accion::Ejecutar { orden: String::from(orden), reglas: pares }
        }
        "lista" => {
            let todas = resto.split(';').map(str::trim).filter(|a| !a.is_empty());
            let l: Result<Vec<Accion>, String> = todas.map(|a| leer(a, hondo + 1)).collect();
            match l? {
                l if l.is_empty() => return Err(falta("las acciones, separadas por `;`")),
                l if l.len() > 64 => return Err(String::from("`lista` lleva hasta 64 acciones")),
                l => Accion::Lista(l),
            }
        }
        "sobre" => {
            // Con espacios en el nombre: `sobre "titulo:Mi programa" cerrar`.
            let (cual, que) = match resto.strip_prefix('"') {
                Some(r) => r.split_once('"'),
                None => resto.split_once(' '),
            }
            .ok_or_else(|| falta("la ventana y la acción"))?;
            Accion::Sobre(Selector::de(cual)?, Box::new(leer(que, hondo + 1)?))
        }
        "lanzador" => Accion::Lanzador,
        "bloquear" => sola(Accion::Bloquear)?,
        "suspender" => sola(Accion::Suspender)?,
        "apagar" => sola(Accion::Apagar)?,
        "reiniciar" => sola(Accion::Reiniciar)?,
        "salir" => sola(Accion::SalirDelEscritorio)?,
        "menu_de_salir" => sola(Accion::Menu)?,
        "nada" => sola(Accion::Nada)?,

        "cerrar" => sola(Accion::Cerrar)?,
        "matar" => sola(Accion::Matar)?,
        "elegir_y_matar" => sola(Accion::ElegirYMatar)?,
        "pantalla_completa" if resto.is_empty() => Accion::PantallaCompleta,
        "pantalla_completa" => Accion::PonerCompleta(cambio()?),
        "maximizar" => Accion::Maximizar(cambio()?),
        "cubrir" => {
            let (a, b) = dos(resto).unwrap_or((resto, resto));
            Accion::Cubrir { cubre: Cubre::de(a)?, dicho: Cubre::de(b)? }
        }
        "flotante" if resto.is_empty() => Accion::Flotante,
        "flotante" => Accion::PonerFlotante(cambio()?),
        "fijar" => Accion::Fijar(cambio()?),
        "seudo" => Accion::Seudo(cambio()?),
        "centrar" => sola(Accion::Centrar)?,
        "minimizar" => sola(Accion::Minimizar)?,
        "restaurar" if resto.is_empty() => Accion::Restaurar(None),
        "restaurar" => Accion::Restaurar(resto.parse().map(Some).map_err(|_| falta("el número de la ventana"))?),
        "adelante" => sola(Accion::Adelante)?,
        "atras" => sola(Accion::Atras)?,
        "mover_a" => {
            let (x, y) = dos_medidas(resto)?;
            Accion::MoverA(x, y)
        }
        "mover_por" => {
            let (x, y) = dos_numeros(resto)?;
            Accion::MoverPor(x, y)
        }
        "medir" => {
            let (x, y) = dos_medidas(resto)?;
            Accion::Medir(x, y)
        }
        "crecer" => {
            let (x, y) = dos_numeros(resto)?;
            Accion::Crecer(x, y)
        }
        "arrastrar" => sola(Accion::Arrastrar)?,
        "estirar" => match resto {
            "" => Accion::Estirar { proporcion: false },
            "con_proporcion" => Accion::Estirar { proporcion: true },
            _ => return Err(format!("`estirar` lleva `con_proporcion` o nada: sobra «{}»", resto)),
        },
        "etiquetar" => Accion::Etiquetar(lleno("la etiqueta")?),
        "sin_etiquetas" => sola(Accion::SinEtiquetas)?,
        "propiedad" => {
            let (k, v) = resto.split_once(' ').ok_or_else(|| falta("la clave y el valor"))?;
            Accion::Propiedad(String::from(k), String::from(v.trim()))
        }
        "tragada" => sola(Accion::Tragada)?,

        "foco" => Accion::Foco(direccion(resto)?),
        "mover" => Accion::Mover(direccion(resto)?),
        "mover_con_grupo" => Accion::MoverConGrupo(direccion(resto)?),
        "intercambiar" => Accion::Intercambiar(match resto {
            "siguiente" => Con::Siguiente,
            "anterior" => Con::Anterior,
            _ => match Direccion::de(resto) {
                Some(d) => Con::Hacia(d),
                None => Con::Ventana(Selector::de(resto)?),
            },
        }),
        "siguiente" => sola(Accion::Siguiente)?,
        "ventana_siguiente" | "ventana_anterior" => Accion::Recorrer {
            atras: verbo == "ventana_anterior",
            flotan: match resto {
                "" => None,
                "flotantes" => Some(true),
                "mosaico" => Some(false),
                _ => return Err(format!("`{}` lleva `flotantes`, `mosaico` o nada", verbo)),
            },
        },
        "enfocar" => Accion::Enfocar(Selector::de(resto.trim_matches('"'))?),
        "enfocar_ultima" => sola(Accion::EnfocarUltima)?,
        "enfocar_urgente" => sola(Accion::EnfocarUrgente)?,
        "acomodo" => Accion::Acomodo(lleno("el mensaje")?.split_whitespace().map(ToString::to_string).collect()),
        "grupo" => Accion::Grupo(DeGrupo::Formar(cambio()?)),
        "grupo_siguiente" => sola(Accion::Grupo(DeGrupo::Siguiente))?,
        "grupo_anterior" => sola(Accion::Grupo(DeGrupo::Anterior))?,
        "grupo_pestana" => Accion::Grupo(DeGrupo::Pestana(
            resto.parse::<usize>().ok().filter(|n| *n >= 1).map(|n| n - 1).ok_or_else(|| falta("el número de la pestaña"))?,
        )),
        "grupo_recorrer" => Accion::Grupo(DeGrupo::Recorrer {
            atras: match resto {
                "" | "adelante" => false,
                "atras" => true,
                _ => return Err(format!("`{}` lleva `adelante` o `atras`", verbo)),
            },
        }),
        "grupo_meter" => Accion::Grupo(DeGrupo::Meter(direccion(resto)?)),
        "grupo_meter_o_crear" => Accion::Grupo(DeGrupo::MeterOCrear(direccion(resto)?)),
        "grupo_sacar" => Accion::Grupo(DeGrupo::Sacar(if resto.is_empty() { None } else { Some(direccion(resto)?) })),
        "grupo_bloquear" => Accion::Grupo(DeGrupo::Bloquear(cambio()?)),
        "grupos_bloquear" => Accion::Grupo(DeGrupo::BloquearTodos(cambio()?)),
        "grupo_prohibir" => Accion::Grupo(DeGrupo::Prohibir(cambio()?)),
        "grupos_ignorar_bloqueo" => Accion::Grupo(DeGrupo::IgnorarBloqueo(cambio()?)),

        "espacio" => match Destino::de(resto)? {
            Destino::Numero(n) => Accion::Espacio(n),
            d => Accion::IrA(d),
        },
        "llevar" => match Destino::de(resto)? {
            Destino::Numero(n) => Accion::Llevar(n),
            a => Accion::LlevarA { a, seguir: false },
        },
        "llevar_y_seguir" => Accion::LlevarA { a: Destino::de(resto)?, seguir: true },
        "traer_espacio" => Accion::TraerAqui(Destino::de(resto)?),
        "mostrar_espacio" => Accion::Mostrar(Destino::de(resto)?),
        "espacio_especial" => Accion::Especial(resto.chars().take(64).collect()),
        "espacio_a_pantalla" => match dos(resto) {
            Some((e, p)) => Accion::EspacioAPantalla(Some(Destino::de(e)?), CualPantalla::de(p)),
            None => Accion::EspacioAPantalla(None, CualPantalla::de(&lleno("la pantalla")?)),
        },
        "nombrar_espacio" => Accion::NombrarEspacio(resto.chars().take(64).collect()),
        "numerar_espacio" => Accion::NumerarEspacio(
            resto.parse::<usize>().ok().filter(|n| *n >= 1).map(|n| n - 1).ok_or_else(|| falta("el número"))?,
        ),
        "intercambiar_pantallas" => {
            let (a, b) = dos(resto).ok_or_else(|| falta("las dos pantallas"))?;
            Accion::IntercambiarPantallas(CualPantalla::de(a), CualPantalla::de(b))
        }
        "otra_pantalla" => sola(Accion::OtraPantalla)?,
        "llevar_a_otra_pantalla" => sola(Accion::LlevarAOtraPantalla)?,
        "foco_a_pantalla" => Accion::FocoAPantalla(CualPantalla::de(&lleno("la pantalla")?)),
        "llevar_a_pantalla" => {
            lleno("la pantalla")?;
            Accion::LlevarAPantalla { a: CualPantalla::de(con_foco), seguir }
        }
        "pantallas" => Accion::Pantallas(match resto {
            "encender" => Cambio::Si,
            "apagar" => Cambio::No,
            "" | "alternar" => Cambio::Alternar,
            _ => return Err(format!("`{}` lleva `encender`, `apagar` o `alternar`", verbo)),
        }),

        "puntero_a" => {
            let (x, y) = dos_numeros(resto)?;
            Accion::PunteroA(x, y)
        }
        "puntero_a_esquina" => {
            Accion::PunteroAEsquina(resto.parse::<u8>().ok().filter(|n| *n < 4).ok_or_else(|| falta("la esquina, de 0 a 3"))?)
        }
        "modo" => Accion::Modo(if resto == "normal" { String::new() } else { lleno("el nombre del modo, o `normal`")? }),
        "pasar_tecla" => sola(Accion::PasarTecla)?,
        "enviar_atajo" => Accion::EnviarAtajo(lleno("la combinación")?),
        "apretar_tecla" => Accion::EnviarTecla(lleno("la combinación")?, true),
        "soltar_tecla" => Accion::EnviarTecla(lleno("la combinación")?, false),
        "soltar_captura" => sola(Accion::SoltarCaptura)?,
        "suceso" => Accion::Suceso(lleno("el texto")?),
        "recargar" => sola(Accion::Recargar)?,
        "repintar" => sola(Accion::Repintar)?,
        _ => return Err(format!("«{}» no es una acción", texto)),
    })
}
