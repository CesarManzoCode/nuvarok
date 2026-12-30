//! Lo de `[terminal]` que vale igual en la consola del escritorio y en la
//! ventana de terminal: colores, historial y forma del cursor.

use alloc::format;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;
use entorno::configuracion::color;

use super::{FormaCursor, RENGLONES_PASADOS, Rejilla, mezcla_por_ciento, paleta_de_fabrica};

/// El historial «sin límite»: lo que quepa con holgura en memoria.
const HISTORIAL_MAXIMO: usize = 200_000;

#[derive(Clone, Debug)]
pub struct Apariencia {
    pub paleta: [u32; 256],
    /// Sin poner, los del tema.
    pub frente: Option<u32>,
    pub fondo: Option<u32>,
    pub historial: usize,
    pub rellenar_al_agrandar: bool,
    pub forma: FormaCursor,
    pub tenue: u32,
    /// En centésimas.
    pub contraste: u32,
    pub negrita_brillante: bool,
    /// (desde, hasta, columnas).
    pub estrechos: Vec<(u32, u32, u32)>,
}

impl Default for Apariencia {
    fn default() -> Apariencia {
        Apariencia {
            paleta: paleta_de_fabrica(),
            frente: None,
            fondo: None,
            historial: RENGLONES_PASADOS,
            rellenar_al_agrandar: true,
            forma: FormaCursor::Bloque,
            tenue: 50,
            contraste: 100,
            negrita_brillante: true,
            estrechos: Vec::new(),
        }
    }
}

/// `E000`, `U+E000` o `E000-F8FF`.
pub fn leer_rango(t: &str) -> Option<(u32, u32)> {
    let uno = |x: &str| {
        let x = x.trim();
        u32::from_str_radix(x.strip_prefix("U+").or_else(|| x.strip_prefix("u+")).unwrap_or(x), 16).ok()
    };
    let (a, b) = match t.split_once('-') {
        Some((a, b)) => (uno(a)?, uno(b)?),
        None => (uno(t)?, uno(t)?),
    };
    (a <= b && b <= 0x10_ffff).then_some((a, b))
}

/// Los colores 16 a 255 sacados de los 16 primeros.
fn generar(p: &mut [u32; 256]) {
    // Las esquinas del cubo son los ocho normales: cada bit, un canal.
    let e: [u32; 8] = core::array::from_fn(|i| p[i]);
    for i in 0..216 {
        let nivel = |n: usize| [0u32, 37, 53, 69, 84, 100][n];
        let (r, g, b) = (nivel(i / 36), nivel(i / 6 % 6), nivel(i % 6));
        let a = mezcla_por_ciento(mezcla_por_ciento(e[0], e[1], r), mezcla_por_ciento(e[2], e[3], r), g);
        let z = mezcla_por_ciento(mezcla_por_ciento(e[4], e[5], r), mezcla_por_ciento(e[6], e[7], r), g);
        p[16 + i] = mezcla_por_ciento(a, z, b);
    }
    for i in 0..24 {
        p[232 + i] = mezcla_por_ciento(e[0], p[15], (i as u32 + 1) * 4);
    }
}

impl Apariencia {
    /// Lo que rige para el perfil (`""` = el de todos).
    pub fn de(a: &Ajustes, perfil: &str) -> Apariencia {
        let t = a.objeto("terminal", perfil, "");
        let colores = a.objeto("terminal_paleta", perfil, "");
        let mut s = Apariencia::default();
        let escrito: Vec<Option<u32>> = (0..256).map(|i| colores.texto(&format!("color{}", i)).and_then(color)).collect();
        for (i, c) in escrito.iter().enumerate().take(16) {
            if let Some(c) = c {
                s.paleta[i] = *c;
            }
        }
        if t.texto("paleta_generar") == Some("de_los_16") {
            generar(&mut s.paleta);
        }
        for (i, c) in escrito.iter().enumerate().skip(16) {
            if let Some(c) = c {
                s.paleta[i] = *c;
            }
        }
        s.frente = t.texto("frente").and_then(color);
        s.fondo = t.texto("fondo").and_then(color);
        let historial = t.entero("historial", RENGLONES_PASADOS as i64);
        s.historial = usize::try_from(historial).map_or(HISTORIAL_MAXIMO, |h| h.min(HISTORIAL_MAXIMO));
        s.rellenar_al_agrandar = t.si("rellenar_al_agrandar", true);
        s.forma = match t.texto("cursor_forma") {
            Some("barra") => FormaCursor::Barra,
            Some("subrayado") => FormaCursor::Subrayado,
            _ => FormaCursor::Bloque,
        };
        s.tenue = t.entero("tenue_opacidad", 50).clamp(0, 100) as u32;
        s.contraste = (t.milesimas("contraste_minimo", 1000) / 10).clamp(100, 2100) as u32;
        s.negrita_brillante = t.si("negrita_brillante", true);
        s.estrechos = t
            .texto("simbolos_estrechos")
            .unwrap_or("")
            .split(',')
            .filter_map(|p| {
                let (r, n) = p.split_once('=')?;
                let (a, b) = leer_rango(r.trim())?;
                Some((a, b, n.trim().parse().ok()?))
            })
            .collect();
        s
    }

    pub fn aplicar(&self, r: &mut Rejilla) {
        r.poner_paleta(&self.paleta);
        r.poner_historial(self.historial, self.rellenar_al_agrandar);
        r.poner_forma(self.forma);
        r.poner_texto(self.tenue, self.contraste, self.negrita_brillante);
        r.poner_estrechos(&self.estrechos);
    }
}
