//! Los plazos sin tocar nada: cada `[inactividad.NOMBRE]` hace algo al
//! cumplirse y, si quiere, al volver.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;

struct Plazo {
    nombre: String,
    ns: u64,
    al_cumplirse: String,
    al_volver: String,
    ignora: bool,
    /// `bloqueada`, `abierta` o `siempre`.
    cuando: String,
    cumplido: bool,
}

#[derive(Default)]
pub struct Inactividad {
    plazos: Vec<Plazo>,
    ultima: u64,
    /// Desde cuándo nada la detiene.
    libre: u64,
    /// `bloqueo inhibir si`.
    pub inhibida: bool,
    pub por_completa: bool,
    pub por_captura: bool,
}

impl Inactividad {
    pub fn configurar(&mut self, a: &Ajustes, ahora: u64) {
        let activa = a.si("inactividad.activa", true);
        let antes = core::mem::take(&mut self.plazos);
        let por = a.texto("inactividad.detenida_por").unwrap_or("pantalla_completa,captura");
        self.por_completa = por.split(',').any(|p| p.trim() == "pantalla_completa");
        self.por_captura = por.split(',').any(|p| p.trim() == "captura");
        if !activa {
            return;
        }
        for nombre in a.objetos("inactividad").into_iter().take(32) {
            let o = a.objeto("inactividad", nombre, "");
            let segundos = o.entero("segundos", 0).clamp(0, 604_800) as u64;
            if segundos == 0 || !o.si("activa", true) {
                continue;
            }
            let t = |k: &str| o.texto(k).unwrap_or("").to_string();
            self.plazos.push(Plazo {
                nombre: String::from(nombre),
                ns: segundos * 1_000_000_000,
                al_cumplirse: t("al_cumplirse"),
                al_volver: t("al_volver"),
                ignora: o.si("ignora_inhibidores", false),
                cuando: t("cuando"),
                cumplido: antes.iter().any(|p| p.cumplido && p.nombre == nombre),
            });
        }
        if self.ultima == 0 {
            (self.ultima, self.libre) = (ahora, ahora);
        }
    }

    pub fn hay(&self) -> bool {
        !self.plazos.is_empty()
    }

    /// Se tocó algo: lo que haya que hacer al volver.
    pub fn actividad(&mut self, ahora: u64) -> Vec<String> {
        self.ultima = ahora;
        let mut v = Vec::new();
        for p in &mut self.plazos {
            if core::mem::take(&mut p.cumplido) && !p.al_volver.is_empty() {
                v.push(p.al_volver.clone());
            }
        }
        v
    }

    /// Lo que se cumple ahora.
    pub fn avanzar(&mut self, ahora: u64, detenida: bool, bloqueada: bool) -> Vec<String> {
        let detenida = detenida || self.inhibida;
        if detenida {
            self.libre = ahora;
        }
        let (quieto, desde) = (self.ultima, self.ultima.max(self.libre));
        let mut v = Vec::new();
        for p in &mut self.plazos {
            let cuando = match p.cuando.as_str() {
                "bloqueada" => bloqueada,
                "abierta" => !bloqueada,
                _ => true,
            };
            let base = if p.ignora { quieto } else { desde };
            if !p.cumplido && cuando && (!detenida || p.ignora) && ahora.saturating_sub(base) >= p.ns {
                p.cumplido = true;
                v.push(p.al_cumplirse.clone());
            }
        }
        v
    }

    /// Cuándo se cumple el siguiente.
    pub fn plazo(&self) -> Option<u64> {
        let desde = self.ultima.max(self.libre);
        self.plazos.iter().filter(|p| !p.cumplido).map(|p| if p.ignora { self.ultima } else { desde }.saturating_add(p.ns)).min()
    }
}
