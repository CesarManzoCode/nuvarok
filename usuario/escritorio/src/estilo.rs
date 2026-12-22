//! Lo que la configuración dice del escritorio. Una clave que falta o no vale
//! toma su valor de fábrica; los estilos `sencillo` y `crudo` apagan encima lo
//! que les toca.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::configuracion::color;
use entorno::ventanas::Tema;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspecto {
    Estetico,
    Sencillo,
    Crudo,
}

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

/// Azul de un enlace sin estilos.
pub const ENLACE: u32 = 0xff00_00ee;
/// Espacios de trabajo como mucho.
pub const MAX_ESPACIOS: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Estilo {
    pub aspecto: Aspecto,
    pub flotante: bool,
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
    /// Fondo, texto, tenue, acento, realce y error.
    pub colores: [u32; 6],
    pub raton_velocidad: i32,
    pub raton_rueda: i32,
    pub raton_invertir: bool,
    pub foco_sigue: bool,
    pub distribucion: String,
    pub modo: String,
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

        let aspecto = match buscar("escritorio.estilo").map(str::trim) {
            Some("sencillo") => Aspecto::Sencillo,
            Some("crudo") => Aspecto::Crudo,
            _ => Aspecto::Estetico,
        };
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
        let escala = numero("escritorio.escala", 1, 1, 4) as i32;
        let mut e = Estilo {
            aspecto,
            flotante: buscar("escritorio.acomodo").map(str::trim) == Some("flotante"),
            escala,
            degradado: buscar("escritorio.fondo").map(str::trim) != Some("color"),
            fondo_1: tinte("escritorio.fondo_color_1", 0xff1b_1f3b),
            fondo_2: tinte("escritorio.fondo_color_2", 0xff0b_0d17),
            separacion: numero("escritorio.separacion", 8, 0, 200) as i32,
            margen: numero("escritorio.margen", 12, 0, 300) as i32,
            borde: numero("escritorio.borde", 2, 0, 32) as i32,
            borde_activo: tinte("escritorio.borde_activo", 0xff7a_a2f7),
            borde_activo_2: tinte("escritorio.borde_activo_2", 0xffbb_9af7),
            borde_inactivo: tinte("escritorio.borde_inactivo", 0xff3b_4261),
            radio: numero("escritorio.radio", 12, 0, 64) as i32,
            opacidad_activa: opacidad("escritorio.opacidad_activa", 100),
            opacidad_inactiva: opacidad("escritorio.opacidad_inactiva", 92),
            sombra: si("escritorio.sombra", true),
            desenfoque: si("escritorio.desenfoque", true),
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
            modo: texto("pantalla.modo", "automatico"),
            brillo: numero("pantalla.brillo", 100, 5, 100) as u32,
            gama: numero("pantalla.gama", 100, 30, 300) as u32,
            zona: zona(buscar("hora.zona").unwrap_or("-06:00")).unwrap_or(-360),
        };
        if aspecto != Aspecto::Estetico {
            e.radio = 0;
            e.sombra = false;
            e.desenfoque = false;
            e.animaciones = false;
            e.opacidad_activa = 255;
            e.opacidad_inactiva = 255;
            e.borde_activo_2 = e.borde_activo;
        }
        if aspecto == Aspecto::Crudo {
            // Como una página sin estilos.
            e.degradado = false;
            (e.fondo_1, e.fondo_2) = (0xffff_ffff, 0xffff_ffff);
            (e.borde, e.separacion, e.margen) = (2, 8, 8);
            e.barra_de_titulo = true;
            (e.borde_activo, e.borde_activo_2, e.borde_inactivo) = (0xff00_0000, 0xff00_0000, 0xff80_8080);
            e.colores = [0xffff_ffff, 0xff00_0000, 0xff66_6666, ENLACE, 0xffdd_dddd, 0xffcc_0000];
        }
        e
    }

    pub fn crudo(&self) -> bool {
        self.aspecto == Aspecto::Crudo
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
