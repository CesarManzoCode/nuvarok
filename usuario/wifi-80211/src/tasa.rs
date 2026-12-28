//! Con qué tasa mandar cada trama, para el chip que no lo decide solo.
//!
//! De cada tasa se lleva la fracción de tramas que llegan, promediada, y se usa la
//! que más datos entrega. De vez en cuando se prueba otra para saber cómo está
//! ahora; las que rinden menos que la mejor sin pérdidas no se prueban.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, EnlaceEstacion, Intento, TASAS_LEGADAS, Tasa};

use crate::capacidades::Topes;

/// Las fracciones van en milésimas.
const ENTERO: u32 = 1000;
/// Cada cuánto se rehacen las cuentas (ns).
const PERIODO: i64 = 100_000_000;
/// Una de cada tantas tramas prueba otra tasa.
const PROBAR: u32 = 16;

struct Entrada {
    tasa: Tasa,
    x100k: u32,
    /// Promedio de lo que llega; al principio se supone la mitad.
    llega: u32,
    enviadas: u32,
    acusadas: u32,
    /// Cuentas seguidas sin haberla usado.
    ociosa: u16,
}

impl Entrada {
    /// Lo que entrega. Una que pierde más de nueve de cada diez no sirve.
    fn rinde(&self) -> u32 {
        // Lo fijo de cada trama (preámbulo, acuse) pesa más en las rápidas.
        let util = self.x100k.saturating_mul(10_000) / (10_000 + self.x100k);
        if self.llega < ENTERO / 10 { 0 } else { util.saturating_mul(self.llega) / ENTERO }
    }
}

/// La elección para una estación en un enlace.
pub struct Control {
    lista: Vec<Entrada>,
    /// Índices: la que más rinde, la segunda y la que más llega.
    mejor: usize,
    segunda: usize,
    segura: usize,
    cuando: i64,
    tramas: u32,
    siguiente: usize,
}

impl Control {
    pub fn nuevo(e: &EnlaceEstacion, senal: i8) -> Control {
        let t = Topes(e);
        let mut tasas: Vec<Tasa> = Vec::new();
        let flujos = if t.una_antena() && e.ht.is_some() && e.flujos > 1 && e.vht.is_none() { 1 } else { e.flujos.max(1) };
        for n in 1..=flujos {
            if let Some(m) = t.eht(n) {
                tasas.extend((0..=m).map(|mcs| Tasa::Eht { mcs, flujos: n, ancho: e.ancho, gi: 0 }));
            } else if let Some(m) = t.he(n) {
                tasas.extend((0..=m).map(|mcs| Tasa::He { mcs, flujos: n, ancho: e.ancho, gi: 0, dcm: false }));
            } else if let Some(m) = t.vht(n) {
                let gi_corto = t.corto(e.ancho);
                tasas.extend((0..=m).map(|mcs| Tasa::Vht { mcs, flujos: n, ancho: e.ancho, gi_corto }));
            } else if n <= 4 {
                let ancho = e.ancho.min(Ancho::M40);
                let gi_corto = t.corto(ancho);
                let mapa = t.ht(n);
                tasas.extend((0..8).filter(|m| mapa >> m & 1 != 0).map(|m| Tasa::Ht { mcs: (n - 1) * 8 + m, ancho, gi_corto }));
            }
        }
        // Las legadas, siempre: son el último recurso.
        let legadas = TASAS_LEGADAS.iter().enumerate().filter(|(n, _)| e.tasas >> n & 1 != 0);
        let hay_modernas = !tasas.is_empty();
        tasas.extend(legadas.filter(|(_, x)| !hay_modernas || **x <= 110 || **x == 60).map(|(_, x)| Tasa::Legado { x100k: *x, preambulo_corto: false }));
        if tasas.is_empty() {
            tasas.push(Tasa::default());
        }
        let mut lista: Vec<Entrada> = tasas
            .into_iter()
            .map(|tasa| Entrada { tasa, x100k: tasa.x100k(), llega: ENTERO / 2, enviadas: 0, acusadas: 0, ociosa: 0 })
            .filter(|x| x.x100k != 0)
            .collect();
        lista.sort_by_key(|x| x.x100k);
        let ultimo = lista.len().saturating_sub(1);
        // Empieza cerca de lo que la señal deja esperar.
        let parte = (i32::from(if senal == 0 { -70 } else { senal }) + 90).clamp(0, 45) as usize;
        let mejor = ultimo * parte / 45;
        Control { lista, mejor, segunda: mejor / 2, segura: 0, cuando: 0, tramas: 0, siguiente: 0 }
    }

    /// La que se está usando.
    pub fn actual(&self) -> Option<Tasa> {
        self.lista.get(self.mejor).map(|e| e.tasa)
    }

    /// Las tasas de la siguiente trama, hasta `n` distintas.
    pub fn elegir(&mut self, n: u8, largo: usize) -> Vec<Intento> {
        self.tramas = self.tramas.wrapping_add(1);
        let prueba = if self.tramas % PROBAR == 0 { self.por_probar() } else { None };
        let mut cuales = Vec::new();
        cuales.extend(prueba);
        cuales.extend([self.mejor, self.segunda, self.segura, 0]);
        let mut r: Vec<Intento> = Vec::new();
        let n = usize::from(n.max(1));
        for i in cuales {
            let Some(e) = self.lista.get(i) else { continue };
            if r.len() < n && !r.iter().any(|x| x.tasa == e.tasa) {
                // Las rápidas y largas se protegen: perderlas cuesta más que el RTS.
                let rts = largo > 2347 && e.x100k > 60;
                r.push(Intento { tasa: e.tasa, veces: if Some(i) == prueba { 1 } else { 3 }, rts, cts: false });
            }
        }
        if let Some(u) = r.last_mut() {
            u.veces = 4;
        }
        r
    }

    /// Una que podría rendir más que la mejor si no perdiera nada.
    fn por_probar(&mut self) -> Option<usize> {
        let piso = self.lista.get(self.mejor)?.rinde();
        for _ in 0..self.lista.len() {
            self.siguiente = (self.siguiente + 1) % self.lista.len();
            let e = &self.lista[self.siguiente];
            // Y no más de un par de pasos arriba si las de en medio fallan.
            let cerca = self.siguiente <= self.mejor + 3 || e.ociosa > 50;
            if self.siguiente != self.mejor && cerca && e.x100k > piso {
                return Some(self.siguiente);
            }
        }
        None
    }

    /// Cómo le fue a una: con qué tasa salió por última vez, cuántas iban y cuántas
    /// llegaron. `intentos` de más se cuentan contra la mejor.
    pub fn informar(&mut self, tasa: Option<Tasa>, intentos: u8, tramas: u16, acusadas: u16) {
        let tramas = u32::from(tramas.max(1));
        let cual = tasa.and_then(|t| self.lista.iter().position(|e| e.tasa == t)).unwrap_or(self.mejor);
        if let Some(e) = self.lista.get_mut(cual) {
            e.enviadas += tramas;
            e.acusadas += u32::from(acusadas).min(tramas);
        }
        let perdidos = u32::from(intentos.saturating_sub(1));
        if let Some(e) = self.lista.get_mut(self.mejor) {
            e.enviadas += perdidos * tramas;
        }
    }

    /// Rehace las cuentas si ya toca.
    pub fn revisar(&mut self, ahora: i64) {
        if ahora.saturating_sub(self.cuando) < PERIODO {
            return;
        }
        self.cuando = ahora;
        for e in &mut self.lista {
            if e.enviadas == 0 {
                e.ociosa = e.ociosa.saturating_add(1);
                continue;
            }
            let esta = e.acusadas.saturating_mul(ENTERO) / e.enviadas;
            e.llega = (e.llega * 3 + esta) / 4;
            (e.enviadas, e.acusadas, e.ociosa) = (0, 0, 0);
        }
        let mejor = |menos: Option<usize>| {
            self.lista.iter().enumerate().filter(|(n, _)| Some(*n) != menos).max_by_key(|(_, e)| e.rinde()).map(|x| x.0)
        };
        let primera = mejor(None).unwrap_or(0);
        let segunda = mejor(Some(primera)).unwrap_or(primera);
        // La segura: la más rápida entre las que llegan casi siempre.
        let segura = self.lista.iter().rposition(|e| e.llega >= 950).unwrap_or(0);
        (self.mejor, self.segunda, self.segura) = (primera, segunda, segura.min(primera));
    }
}
