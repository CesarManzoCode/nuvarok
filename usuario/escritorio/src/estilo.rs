//! Lo que la configuración dice del escritorio. Una clave que falta o no vale
//! toma su valor de fábrica.

use alloc::string::String;
use alloc::vec::Vec;

use aspecto::valores::centesimas;
use entorno::configuracion::color;
use entorno::pantallas::{self, Preferencia};
use entorno::ventanas::Tema;

use crate::efectos::Efectos;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barra {
    Arriba,
    Abajo,
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parte {
    Espacios,
    Titulo,
    Estado,
    Reloj,
}

/// Espacios de trabajo como mucho.
pub const MAX_ESPACIOS: usize = 20;

/// Qué quiere la persona de sus monitores y sus gráficas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pantallas {
    /// El monitor principal; `None`, el que ya esté.
    pub principal: Option<String>,
    /// El aparato de la gráfica principal; `None`, la que ya lo sea.
    pub grafica: Option<String>,
    /// Las gráficas que no muestran nada quedan sin corriente.
    pub sin_dedicada: bool,
    pub monitores: Vec<Preferencia>,
}

/// `automatico` o `automatica` es no elegir.
fn elegido(texto: Option<&str>) -> Option<String> {
    texto.map(str::trim).filter(|t| !matches!(*t, "" | "automatico" | "automatica")).map(String::from)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Estilo {
    pub flotante: bool,
    /// En centésimas; `escala` es el entero de arriba, para lo que solo sabe de enteros.
    pub escala_c: i32,
    pub escala: i32,
    pub degradado: bool,
    pub fondo_1: u32,
    pub fondo_2: u32,
    pub separacion: i32,
    pub margen: i32,
    pub borde: i32,
    pub borde_activo: u32,
    pub borde_activo_2: u32,
    pub borde_inactivo: u32,
    pub radio: i32,
    pub efectos: Efectos,
    /// De 0 a 255.
    pub opacidad_activa: u32,
    pub opacidad_inactiva: u32,
    pub sombra: bool,
    pub desenfoque: bool,
    pub animaciones: bool,
    pub animacion_ms: u32,
    pub barra: Barra,
    pub barra_alto: i32,
    pub partes: Vec<Parte>,
    pub espacios: usize,
    pub barra_de_titulo: bool,
    pub al_iniciar: Vec<String>,
    /// La terminal de los programas de Linux que abren su propia ventana.
    pub mostrar_terminal: bool,
    /// Fondo, texto, tenue, acento, realce y error.
    pub colores: [u32; 6],
    pub raton_velocidad: i32,
    pub raton_rueda: i32,
    pub raton_invertir: bool,
    pub foco_sigue: bool,
    pub distribucion: String,
    pub teclado: teclado::Opciones,
    pub modo: String,
    pub pantallas: Pantallas,
    pub brillo: u32,
    pub gama: u32,
    /// Minutos respecto a UTC.
    pub zona: i32,
}

impl Estilo {
    pub fn fabrica() -> Estilo {
        Estilo::de(|_| None)
    }

    /// `buscar` da el texto de una clave (`escritorio.separacion`), si la hay.
    pub fn de<'a>(buscar: impl Fn(&str) -> Option<&'a str>) -> Estilo {
        // Las que cambiaron de nombre se siguen entendiendo con el viejo.
        const VIEJAS: [(&str, &str); 9] = [
            ("aspecto.escala", "escritorio.escala"),
            ("fondo.color_1", "escritorio.fondo_color_1"),
            ("fondo.color_2", "escritorio.fondo_color_2"),
            ("borde.grosor", "escritorio.borde"),
            ("borde.radio", "escritorio.radio"),
            ("opacidad.activa", "escritorio.opacidad_activa"),
            ("opacidad.inactiva", "escritorio.opacidad_inactiva"),
            ("sombra.poner", "escritorio.sombra"),
            ("desenfoque.poner", "escritorio.desenfoque"),
        ];
        let buscar = |clave: &str| -> Option<&'a str> {
            buscar(clave).or_else(|| VIEJAS.iter().find(|v| v.0 == clave).and_then(|v| buscar(v.1)))
        };
        let texto = |clave: &str, fabrica: &'static str| String::from(buscar(clave).unwrap_or(fabrica));
        let numero = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            buscar(clave).and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(fabrica).clamp(menor, mayor)
        };
        let si = |clave: &str, fabrica: bool| match buscar(clave).map(str::trim) {
            Some("si") => true,
            Some("no") => false,
            _ => fabrica,
        };
        let tinte = |clave: &str, fabrica: u32| buscar(clave).and_then(|v| color(v.trim())).unwrap_or(fabrica);
        let lista = |clave: &str, fabrica: &'static str| -> Vec<String> {
            buscar(clave)
                .unwrap_or(fabrica)
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect()
        };
        let opacidad = |clave: &str, fabrica: i64| (numero(clave, fabrica, 10, 100) * 255 / 100) as u32;

        let partes = lista("escritorio.barra_partes", "espacios,titulo,estado,reloj")
            .iter()
            .filter_map(|p| match p.as_str() {
                "espacios" => Some(Parte::Espacios),
                "titulo" => Some(Parte::Titulo),
                "estado" => Some(Parte::Estado),
                "reloj" => Some(Parte::Reloj),
                _ => None,
            })
            .collect();
        let escala_c = buscar("aspecto.escala").and_then(|v| centesimas(v).ok()).unwrap_or(100).clamp(50, 400) as i32;
        let escala = (escala_c + 99) / 100;
        let efectos = Efectos::de(&buscar);
        Estilo {
            flotante: buscar("escritorio.acomodo").map(str::trim) == Some("flotante"),
            escala_c,
            escala,
            degradado: buscar("fondo.tipo").or_else(|| buscar("escritorio.fondo")).map(str::trim) != Some("color"),
            fondo_1: tinte("fondo.color_1", 0xff1b_1f3b),
            fondo_2: tinte("fondo.color_2", 0xff0b_0d17),
            separacion: numero("escritorio.separacion", 8, 0, 200) as i32,
            margen: numero("escritorio.margen", 12, 0, 300) as i32,
            borde: numero("borde.grosor", 2, 0, 64) as i32,
            borde_activo: efectos.borde.activa.colores().0,
            borde_activo_2: efectos.borde.activa.colores().1,
            borde_inactivo: efectos.borde.inactiva.colores().0,
            radio: numero("borde.radio", 12, 0, 100) as i32,
            efectos,
            opacidad_activa: opacidad("opacidad.activa", 100),
            opacidad_inactiva: opacidad("opacidad.inactiva", 92),
            sombra: si("sombra.poner", true),
            desenfoque: si("desenfoque.poner", true),
            animaciones: si("escritorio.animaciones", true),
            animacion_ms: numero("escritorio.animacion_ms", 180, 0, 2000) as u32,
            barra: match buscar("escritorio.barra").map(str::trim) {
                Some("abajo") => Barra::Abajo,
                Some("no") => Barra::No,
                _ => Barra::Arriba,
            },
            barra_alto: (numero("escritorio.barra_alto", 32, 16, 200) as i32).max(16 * escala + 4),
            partes,
            espacios: numero("escritorio.espacios", 9, 1, MAX_ESPACIOS as i64) as usize,
            barra_de_titulo: si("escritorio.barra_de_titulo", true),
            al_iniciar: lista("escritorio.al_iniciar", "terminal"),
            mostrar_terminal: si("escritorio.mostrar_terminal", false),
            colores: [
                tinte("colores.fondo", 0xff1a_1b26),
                tinte("colores.texto", 0xffc0_caf5),
                tinte("colores.tenue", 0xff56_5f89),
                tinte("colores.acento", 0xff7a_a2f7),
                tinte("colores.realce", 0xff28_3457),
                tinte("colores.error", 0xfff7_768e),
            ],
            raton_velocidad: numero("raton.velocidad", 100, 10, 1000) as i32,
            raton_rueda: numero("raton.rueda", 3, 1, 50) as i32,
            raton_invertir: si("raton.invertir_rueda", false),
            foco_sigue: si("raton.foco_sigue_al_raton", false),
            distribucion: texto("teclado.distribucion", "latinoamericano"),
            teclado: teclado::Opciones::de(teclado::opciones::CLAVES.iter().filter_map(|c| Some((*c, buscar(c)?)))),
            modo: texto("pantalla.modo", "automatico"),
            pantallas: Pantallas {
                principal: elegido(buscar(pantallas::CLAVE_PRINCIPAL)),
                grafica: elegido(buscar(pantallas::CLAVE_GRAFICA)),
                sin_dedicada: buscar(pantallas::CLAVE_DEDICADA).map(str::trim) == Some("apagada"),
                monitores: buscar(pantallas::CLAVE_MONITORES).and_then(|t| pantallas::leer(t).ok()).unwrap_or_default(),
            },
            brillo: numero("pantalla.brillo", 100, 5, 100) as u32,
            gama: numero("pantalla.gama", 100, 30, 300) as u32,
            zona: zona(buscar("hora.zona").unwrap_or("-06:00")).unwrap_or(-360),
        }
    }

    pub fn fondo(&self) -> u32 {
        self.colores[0]
    }

    pub fn texto(&self) -> u32 {
        self.colores[1]
    }

    pub fn tenue(&self) -> u32 {
        self.colores[2]
    }

    pub fn acento(&self) -> u32 {
        self.colores[3]
    }

    pub fn realce(&self) -> u32 {
        self.colores[4]
    }

    pub fn error(&self) -> u32 {
        self.colores[5]
    }

    pub fn tema(&self) -> Tema {
        Tema {
            fondo: self.fondo(),
            texto: self.texto(),
            tenue: self.tenue(),
            acento: self.acento(),
            realce: self.realce(),
            error: self.error(),
            escala: self.escala as u32,
            radio: (self.radio / 2) as u32,
        }
    }
}

/// `+HH:MM` o `-HH:MM` en minutos.
pub fn zona(texto: &str) -> Option<i32> {
    let t = texto.trim();
    let (signo, resto) = match t.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    let (h, m) = resto.split_once(':').unwrap_or((resto, "0"));
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    if !(0..=14).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    Some(signo * (h * 60 + m))
}
