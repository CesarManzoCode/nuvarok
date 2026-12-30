//! Las opciones de cada acomodo, ya leídas: `[mosaico]`, `[maestro]`,
//! `[columnas]` y `[rejilla]`, con lo que cada espacio o pantalla cambie.

use alloc::vec::Vec;

use dibujo::Rect;

use super::borde_cercano;
use crate::atajos::Direccion;
use crate::mosaico::Entrada;

/// Un número con hasta tres decimales, en milésimas.
pub fn milesimas(texto: &str) -> Option<i64> {
    let t = texto.trim();
    let (signo, t) = match t.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    let (entera, parte) = t.split_once('.').unwrap_or((t, ""));
    let cifras = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !cifras(entera) || !cifras(parte) || parte.len() > 3 || entera.len() > 9 || (entera.is_empty() && parte.is_empty()) {
        return None;
    }
    let entera: i64 = if entera.is_empty() { 0 } else { entera.parse().ok()? };
    let mut decimal = 0;
    for i in 0..3 {
        decimal = decimal * 10 + parte.as_bytes().get(i).map_or(0, |b| i64::from(b - b'0'));
    }
    Some(signo * (entera * 1000 + decimal))
}

/// De qué lado de la que se parte va la nueva.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LadoNuevo {
    /// En la mitad donde esté el ratón.
    Raton,
    /// A la izquierda o arriba.
    Antes,
    Despues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Estado {
    Maestra,
    Pila,
    /// Lo que sea la que tiene el foco.
    Hereda,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DondeNueva {
    No,
    Antes,
    Despues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lado {
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
    Centro,
}

impl Lado {
    pub fn de(t: &str) -> Option<Lado> {
        Some(match t {
            "izquierda" => Lado::Izquierda,
            "derecha" => Lado::Derecha,
            "arriba" => Lado::Arriba,
            "abajo" => Lado::Abajo,
            "centro" => Lado::Centro,
            _ => return None,
        })
    }
}

/// Cómo se trae a la vista una columna.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ajuste {
    Centrar,
    /// Lo justo para que se vea entera.
    Justo,
    /// Al centro, sin pasarse de los extremos.
    CentrarDentro,
}

/// Cuándo el foco corre la cinta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seguir {
    No,
    /// Y un clic o un atajo, siempre.
    Aposta,
    Si,
}

/// Hacia dónde aparecen las columnas nuevas.
pub type Sentido = Direccion;

#[derive(Clone, Debug, PartialEq)]
pub struct Opciones {
    /// Proporción de una ventana sola y cuánto se tolera (milésimas); (0, 0) = no hay.
    pub proporcion_sola: (i32, i32),
    pub tolerancia_sola: i32,

    pub lado_nuevo: LadoNuevo,
    pub conservar: bool,
    /// El triángulo de la ventana donde está el ratón dice hacia dónde se parte.
    pub division_lista: bool,
    pub estirar_listo: bool,
    pub preseleccion_fija: bool,
    pub relacion: i32,
    pub partir_activa: bool,
    pub proporcion: i32,
    /// La proporción es de la nueva y no de la de la izquierda o arriba.
    pub proporcion_de_la_nueva: bool,
    pub soltar_exacto: bool,

    pub maestro_divididas: bool,
    pub maestro_razon: i32,
    pub maestro_nueva: Estado,
    pub maestro_arriba: bool,
    pub maestro_junto: DondeNueva,
    pub maestro_lado: Lado,
    pub maestro_centro_minimo: usize,
    pub maestro_centro_si_no: Lado,
    pub maestro_estirar_listo: bool,
    pub maestro_soltar_en_el_punto: bool,
    pub maestro_en_su_lugar: bool,
    pub maestro_enfocar_al_cerrar: bool,

    pub columnas_una_llena: bool,
    pub columnas_ancho: i32,
    pub columnas_ajuste: Ajuste,
    pub columnas_seguir: Seguir,
    pub columnas_visible: i32,
    pub columnas_anchos: Vec<i32>,
    pub columnas_foco_da_vuelta: bool,
    pub columnas_cambio_da_vuelta: bool,
    pub columnas_sentido: Sentido,

    /// 0 = las que hagan falta para que quede cuadrada.
    pub rejilla_columnas: i32,
    pub rejilla_llenar: bool,
    pub rejilla_por_columnas: bool,
}

impl Opciones {
    pub fn fabrica() -> Opciones {
        Opciones::de(&|_| None)
    }

    /// `buscar` da el texto de una clave (`maestro.razon`), si la hay.
    pub fn de<'a>(buscar: &dyn Fn(&str) -> Option<&'a str>) -> Opciones {
        let si = |clave: &str, fabrica: bool| match buscar(clave) {
            Some("si") => true,
            Some("no") => false,
            _ => fabrica,
        };
        let entero = |clave: &str, fabrica: i32, menor: i32, mayor: i32| {
            buscar(clave).and_then(|v| v.parse::<i32>().ok()).unwrap_or(fabrica).clamp(menor, mayor)
        };
        let parte = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            buscar(clave).and_then(milesimas).unwrap_or(fabrica).clamp(menor, mayor) as i32
        };
        let lado = |clave: &str| buscar(clave).and_then(Lado::de).unwrap_or(Lado::Izquierda);
        let sola = buscar("ventanas.proporcion_sola").unwrap_or("");
        let mut anchos: Vec<i32> = buscar("columnas.anchos")
            .unwrap_or("0.333,0.5,0.667,1")
            .split(',')
            .filter_map(milesimas)
            .map(|v| v.clamp(100, 1000) as i32)
            .take(16)
            .collect();
        anchos.sort_unstable();
        Opciones {
            proporcion_sola: sola
                .split_once(':')
                .and_then(|(a, b)| Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?)))
                .filter(|(a, b)| (1..=1000).contains(a) && (1..=1000).contains(b))
                .unwrap_or((0, 0)),
            tolerancia_sola: parte("ventanas.proporcion_sola_tolerancia", 100, 0, 1000),
            lado_nuevo: match buscar("mosaico.lado_nuevo") {
                Some("raton") => LadoNuevo::Raton,
                Some("antes") => LadoNuevo::Antes,
                _ => LadoNuevo::Despues,
            },
            conservar: si("mosaico.conservar_division", false),
            division_lista: si("mosaico.division_lista", false),
            estirar_listo: si("mosaico.estirar_listo", true),
            preseleccion_fija: si("mosaico.preseleccion_fija", false),
            relacion: parte("mosaico.relacion", 1000, 100, 10_000),
            partir_activa: si("mosaico.partir_activa", true),
            proporcion: parte("mosaico.proporcion", 500, 100, 900),
            proporcion_de_la_nueva: buscar("mosaico.proporcion_para") == Some("nueva"),
            soltar_exacto: si("mosaico.soltar_exacto", false),
            maestro_divididas: si("maestro.divididas", false),
            maestro_razon: parte("maestro.proporcion", 550, 50, 950),
            maestro_nueva: match buscar("maestro.nueva") {
                Some("maestra") => Estado::Maestra,
                Some("hereda") => Estado::Hereda,
                _ => Estado::Pila,
            },
            maestro_arriba: si("maestro.nueva_arriba", false),
            maestro_junto: match buscar("maestro.nueva_junto_a_la_activa") {
                Some("antes") => DondeNueva::Antes,
                Some("despues") => DondeNueva::Despues,
                _ => DondeNueva::No,
            },
            maestro_lado: lado("maestro.lado"),
            maestro_centro_minimo: entero("maestro.centro_minimo", 2, 0, 10) as usize,
            maestro_centro_si_no: match lado("maestro.centro_si_no") {
                Lado::Centro => Lado::Izquierda,
                l => l,
            },
            maestro_estirar_listo: si("maestro.estirar_listo", true),
            maestro_soltar_en_el_punto: si("maestro.soltar_en_el_punto", true),
            maestro_en_su_lugar: si("maestro.siempre_en_su_lugar", false),
            maestro_enfocar_al_cerrar: si("maestro.enfocar_al_cerrar", false),
            columnas_una_llena: si("columnas.una_llena", true),
            columnas_ancho: parte("columnas.ancho", 500, 100, 1000),
            columnas_ajuste: match buscar("columnas.ajuste") {
                Some("centrar") => Ajuste::Centrar,
                Some("centrar_dentro") => Ajuste::CentrarDentro,
                _ => Ajuste::Justo,
            },
            columnas_seguir: match buscar("columnas.seguir_foco") {
                Some("no") => Seguir::No,
                Some("si") => Seguir::Si,
                _ => Seguir::Aposta,
            },
            columnas_visible: parte("columnas.visible_minimo", 400, 0, 1000),
            columnas_anchos: if anchos.is_empty() { alloc::vec![500] } else { anchos },
            columnas_foco_da_vuelta: si("columnas.foco_da_vuelta", true),
            columnas_cambio_da_vuelta: si("columnas.cambio_da_vuelta", true),
            columnas_sentido: buscar("columnas.sentido").and_then(Direccion::de).unwrap_or(Direccion::Derecha),
            rejilla_columnas: entero("rejilla.columnas", 0, 0, 64),
            rejilla_llenar: si("rejilla.llenar", true),
            rejilla_por_columnas: si("rejilla.por_columnas", false),
        }
    }

    /// La razón de una división nueva.
    pub fn razon(&self, nueva_primera: bool) -> i32 {
        if self.proporcion_de_la_nueva && !nueva_primera { 1000 - self.proporcion } else { self.proporcion }
    }

    /// Cómo se parte la ventana que ocupa `marco`.
    pub fn entrada(&self, marco: Rect, puntero: (i32, i32)) -> Entrada {
        if self.division_lista && marco.contiene(puntero.0, puntero.1) {
            let d = borde_cercano(marco, puntero);
            let primera = matches!(d, Direccion::Izquierda | Direccion::Arriba);
            let eje = matches!(d, Direccion::Izquierda | Direccion::Derecha);
            return Entrada { eje: Some(eje), primera, razon: self.razon(primera) };
        }
        let primera = match self.lado_nuevo {
            LadoNuevo::Antes => true,
            LadoNuevo::Despues => false,
            LadoNuevo::Raton => {
                let a_lo_ancho = i64::from(marco.ancho) * 1000 >= i64::from(marco.alto) * i64::from(self.relacion);
                if a_lo_ancho { puntero.0 < marco.x + marco.ancho / 2 } else { puntero.1 < marco.y + marco.alto / 2 }
            }
        };
        Entrada { eje: None, primera, razon: self.razon(primera) }
    }

    /// El lugar de una ventana sola, con su proporción.
    pub fn sola(&self, r: Rect) -> Rect {
        let (a, b) = (i64::from(self.proporcion_sola.0), i64::from(self.proporcion_sola.1));
        if a == 0 || b == 0 || r.vacio() {
            return r;
        }
        let (w, h) = (i64::from(r.ancho), i64::from(r.alto));
        let (ancho, alto) = if w * b > h * a { (h * a / b, h) } else { (w, w * b / a) };
        // Si ya casi la tiene, se queda como está.
        let falta = if ancho < w { (w - ancho) * 1000 / w } else { (h - alto) * 1000 / h };
        if falta <= i64::from(self.tolerancia_sola) {
            return r;
        }
        Rect::nuevo(r.x + ((w - ancho) / 2) as i32, r.y + ((h - alto) / 2) as i32, ancho as i32, alto as i32)
    }
}
