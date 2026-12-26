//! Tasas: cómo las escribe el firmware y, donde él no las elige, cuál usar.
//!
//! Hay tres maneras de escribir una tasa en 32 bits. Hasta la serie 9000 (y en
//! todos los DVM) es la 1; las series con tasas en el firmware usan la 2 y, las
//! más nuevas, la 3, que solo cambia de lugar el bit de los dos flujos.
//!
//! `Escala` elige: guarda cuánto éxito tuvo cada tasa y cada tanto prueba una
//! más rápida. El firmware recibe una tabla de 16 intentos y la recorre solo.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, TASAS_LEGADAS, Tasa};

use crate::datos::en16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escrita {
    V1,
    V2,
    V3,
}

impl Escrita {
    /// La que usa un firmware según la versión de su orden de envío.
    pub fn de_envio(version: u8) -> Escrita {
        match version {
            0..=7 => Escrita::V1,
            8..=10 => Escrita::V2,
            _ => Escrita::V3,
        }
    }
}

/// Los códigos de la versión 1, en el orden de `TASAS_LEGADAS`.
const PLCP: [u8; 12] = [10, 20, 55, 110, 13, 15, 5, 7, 9, 11, 1, 3];

const V1_HT: u32 = 1 << 8;
const V1_CCK: u32 = 1 << 9;
const V1_HE: u32 = 1 << 10;
const V1_GI_CORTO: u32 = 1 << 13;
const V1_VHT: u32 = 1 << 26;
const V1_LDPC: u32 = 1 << 27;
const ANCHO: u32 = 11;
const ANTENAS: u32 = 14;
const LDPC: u32 = 1 << 16;
const DCM: u32 = 1 << 18;
const GI: u32 = 20;

fn codigo_ancho(a: Ancho) -> u32 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M80Mas80 | Ancho::M160 => 3,
        Ancho::M320 => 4,
    }
}

fn ancho_de(codigo: u32) -> Ancho {
    match codigo {
        0 => Ancho::M20,
        1 => Ancho::M40,
        2 => Ancho::M80,
        3 => Ancho::M160,
        _ => Ancho::M320,
    }
}

/// `t` como la quiere el firmware, por esas antenas (un bit por cada una).
pub fn al_chip(t: &Tasa, antenas: u8, ldpc: bool, v: Escrita) -> u32 {
    let antenas = u32::from(antenas & 7) << ANTENAS;
    if v == Escrita::V1 {
        let con = |ancho: Ancho, corto: bool| codigo_ancho(ancho).min(3) << ANCHO | if corto { V1_GI_CORTO } else { 0 } | if ldpc { V1_LDPC } else { 0 };
        return antenas
            | match *t {
                Tasa::Legado { x100k, .. } => {
                    let i = TASAS_LEGADAS.iter().position(|r| *r == x100k).unwrap_or(4);
                    u32::from(PLCP[i]) | if i < 4 { V1_CCK } else { 0 }
                }
                Tasa::Ht { mcs, ancho, gi_corto } => V1_HT | u32::from(mcs & 0x1f) | con(ancho, gi_corto),
                Tasa::Vht { mcs, flujos, ancho, gi_corto } => V1_VHT | u32::from(mcs & 0xf) | u32::from(flujos.saturating_sub(1) & 3) << 4 | con(ancho, gi_corto),
                // Ninguno de los que la usan transmite HE con tasa del equipo.
                Tasa::He { .. } | Tasa::Eht { .. } => u32::from(PLCP[4]),
            };
    }
    let dos = |flujos: u8| match (flujos > 1, v) {
        (false, _) => 0,
        (true, Escrita::V3) => 0x20,
        (true, _) => 0x10,
    };
    let codigo = if ldpc { LDPC } else { 0 };
    antenas
        | match *t {
            Tasa::Legado { x100k, preambulo_corto } => {
                let i = TASAS_LEGADAS.iter().position(|r| *r == x100k).unwrap_or(4) as u32;
                if i < 4 { i | u32::from(preambulo_corto) << GI } else { 1 << 8 | (i - 4) }
            }
            Tasa::Ht { mcs, ancho, gi_corto } => 2 << 8 | u32::from(mcs & 7) | dos(mcs / 8 + 1) | codigo_ancho(ancho) << ANCHO | u32::from(gi_corto) << GI | codigo,
            Tasa::Vht { mcs, flujos, ancho, gi_corto } => 3 << 8 | u32::from(mcs & 0xf) | dos(flujos) | codigo_ancho(ancho) << ANCHO | u32::from(gi_corto) << GI | codigo,
            Tasa::He { mcs, flujos, ancho, gi, dcm } => {
                4 << 8 | u32::from(mcs & 0xf) | dos(flujos) | codigo_ancho(ancho) << ANCHO | (u32::from(gi.min(2)) + 1) << GI | if dcm { DCM } else { 0 } | codigo
            }
            Tasa::Eht { mcs, flujos, ancho, gi } => {
                let gi = [0u32, 1, 3][usize::from(gi.min(2))];
                5 << 8 | u32::from(mcs & 0xf) | dos(flujos) | codigo_ancho(ancho) << ANCHO | gi << GI | codigo
            }
        }
}

/// Lo que dice una tasa del firmware; `None` si no es de las que se conocen.
pub fn del_chip(r: u32, v: Escrita) -> Option<Tasa> {
    let legada = |i: u32, preambulo_corto: bool| TASAS_LEGADAS.get(i as usize).map(|x| Tasa::Legado { x100k: *x, preambulo_corto });
    if v == Escrita::V1 {
        let ancho = ancho_de(r >> ANCHO & 3);
        let gi_corto = r & V1_GI_CORTO != 0;
        if r & V1_HT != 0 {
            return Some(Tasa::Ht { mcs: (r & 0x1f) as u8, ancho, gi_corto });
        }
        let (mcs, flujos) = ((r & 0xf) as u8, (r >> 4 & 3) as u8 + 1);
        if r & V1_VHT != 0 {
            return Some(Tasa::Vht { mcs, flujos, ancho, gi_corto });
        }
        if r & V1_HE != 0 {
            let gi = intervalo_he(r >> 22 & 3, (r >> GI & 3) + u32::from(r >> 22 & 3 <= 1 && r >> GI & 3 == 3 && gi_corto));
            return Some(Tasa::He { mcs, flujos, ancho, gi, dcm: r & DCM != 0 });
        }
        let codigo = (r & 0xff) as u8;
        let (desde, hasta) = if r & V1_CCK != 0 { (0, 4) } else { (4, 12) };
        return (desde..hasta).find(|i| PLCP[*i] == codigo).and_then(|i| legada(i as u32, false));
    }
    let dos = if v == Escrita::V3 { 0x20 } else { 0x10 };
    let flujos = if r & dos != 0 { 2 } else { 1 };
    let mcs = (r & if v == Escrita::V3 { 0x1f } else { 0xf }) as u8;
    let ancho = ancho_de(r >> ANCHO & 7);
    let gi = r >> GI & 7;
    let tipo = r >> 23 & 3;
    match r >> 8 & 7 {
        0 => legada(r & 3, gi & 1 == 1),
        1 => legada((r & 7) + 4, false),
        2 => Some(Tasa::Ht { mcs: (r & 7) as u8 + 8 * (flujos - 1), ancho, gi_corto: gi & 1 == 1 }),
        3 => Some(Tasa::Vht { mcs, flujos, ancho, gi_corto: gi & 1 == 1 }),
        4 => Some(Tasa::He { mcs, flujos, ancho, gi: intervalo_he(tipo, gi), dcm: r & DCM != 0 }),
        5 => {
            let gi = if tipo == 3 { intervalo_he(3, gi) } else { [0, 1, 0, 2][(gi & 3) as usize] };
            Some(Tasa::Eht { mcs, flujos, ancho, gi })
        }
        _ => None,
    }
}

/// El intervalo de guarda según el tipo de trama HE (0 y 1 de una estación, 2 de
/// varias, 3 pedida por disparo).
fn intervalo_he(tipo: u32, codigo: u32) -> u8 {
    match (tipo, codigo) {
        (0 | 1, 2) | (2, 2) => 1,
        (0..=2, 3) => 2,
        (3, 2) => 2,
        (3, _) => 1,
        _ => 0,
    }
}

// --- Elegir --------------------------------------------------------------------------------------

/// Lo que se sabe de la otra estación, ya cruzado con lo propio.
#[derive(Clone, Copy, Debug)]
pub struct Pareja<'a> {
    /// Bits de `TASAS_LEGADAS`.
    pub tasas: u16,
    pub ht: Option<&'a [u8; 26]>,
    pub vht: Option<&'a [u8; 12]>,
    pub ancho: Ancho,
    /// Los que reciben allá y transmiten aquí: el menor.
    pub flujos: u8,
}

struct Candidata {
    tasa: Tasa,
    /// De mil intentos, cuántos salen bien; `None` sin haberla probado.
    exito: Option<u32>,
    intentos: u32,
    buenos: u32,
    /// Vueltas que faltan para volver a probarla, y de cuánto fue la última espera.
    espera: u16,
    castigo: u16,
}

pub const INTENTOS: usize = 16;

/// La tabla que recibe el firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tabla {
    pub tasas: [u32; INTENTOS],
    /// Cuántas del comienzo son de varios flujos.
    pub varios_flujos: u8,
}

pub struct Escala {
    candidatas: Vec<Candidata>,
    mejor: usize,
    /// La que se está probando en vez de la mejor.
    prueba: Option<usize>,
    /// A cuál corresponde cada intento de la tabla en uso.
    orden: [usize; INTENTOS],
    desde: i64,
    antenas: u8,
    ldpc: bool,
    escrita: Escrita,
}

const VUELTA_NS: i64 = 100_000_000;
const MINIMO: u32 = 4;

impl Escala {
    pub fn nueva(p: &Pareja, antenas: u8, escrita: Escrita, ahora: i64) -> Escala {
        let mut lista: Vec<Tasa> = Vec::new();
        for (i, x) in TASAS_LEGADAS.iter().enumerate() {
            if p.tasas >> i & 1 == 1 {
                lista.push(Tasa::Legado { x100k: *x, preambulo_corto: false });
            }
        }
        if lista.is_empty() {
            lista.push(Tasa::Legado { x100k: 60, preambulo_corto: false });
        }
        let flujos = p.flujos.clamp(1, antenas.count_ones().clamp(1, 3) as u8);
        let mut anchos: Vec<Ancho> = Vec::new();
        anchos.push(Ancho::M20);
        if p.ancho.mhz() > 20 {
            anchos.push(p.ancho);
        }
        let mut ldpc = false;
        if let Some(v) = p.vht {
            let capa = u32::from(en16(v, 0));
            ldpc = capa & 1 << 4 != 0;
            let mapa = en16(v, 4);
            for f in 1..=flujos {
                let tope = match mapa >> (2 * (f - 1)) & 3 {
                    0 => 7,
                    1 => 8,
                    2 => 9,
                    _ => continue,
                };
                for ancho in &anchos {
                    let corto = match ancho {
                        Ancho::M80 => capa & 1 << 5 != 0,
                        Ancho::M160 | Ancho::M80Mas80 => capa & 1 << 6 != 0,
                        otro => p.ht.is_some_and(|h| ht_corto(h, *otro)),
                    };
                    for mcs in 0..=tope {
                        // En 20 MHz el 9 no existe con uno ni con dos flujos.
                        if mcs == 9 && *ancho == Ancho::M20 && f != 3 {
                            continue;
                        }
                        lista.push(Tasa::Vht { mcs, flujos: f, ancho: *ancho, gi_corto: corto });
                    }
                }
            }
        } else if let Some(h) = p.ht {
            ldpc = h[0] & 1 != 0;
            for f in 0..flujos {
                for ancho in &anchos {
                    let ancho = if ancho.mhz() > 40 { Ancho::M40 } else { *ancho };
                    for m in (0..8u8).filter(|m| h[3 + usize::from(f)] >> m & 1 == 1) {
                        lista.push(Tasa::Ht { mcs: f * 8 + m, ancho, gi_corto: ht_corto(h, ancho) });
                    }
                }
            }
        }
        lista.sort_by_key(|t| t.x100k());
        let candidatas: Vec<Candidata> = lista.into_iter().map(|tasa| Candidata { tasa, exito: None, intentos: 0, buenos: 0, espera: 0, castigo: 1 }).collect();
        // Empieza prudente: al final del primer cuarto.
        let mejor = candidatas.len() / 4;
        let mut e = Escala { candidatas, mejor, prueba: None, orden: [0; INTENTOS], desde: ahora, antenas, ldpc, escrita };
        e.ordenar();
        e
    }

    /// La más lenta, para lo que tiene que llegar.
    fn baja(&self) -> usize {
        0
    }

    fn varios(t: &Tasa) -> bool {
        match *t {
            Tasa::Legado { .. } => false,
            Tasa::Ht { mcs, .. } => mcs > 7,
            Tasa::Vht { flujos, .. } | Tasa::He { flujos, .. } | Tasa::Eht { flujos, .. } => flujos > 1,
        }
    }

    /// Lo que rinde: tramas de 1500 bytes por segundo, contando lo que se pierde y
    /// lo que cuesta cada acceso al canal.
    fn rinde(&self, i: usize) -> u32 {
        let Some(c) = self.candidatas.get(i) else { return 0 };
        let exito = c.exito.unwrap_or(0);
        if exito < 100 {
            return 0;
        }
        let us = 60 + 120_000 / c.tasa.x100k().max(1);
        exito * 1000 / us
    }

    /// Reparte los 16 intentos: la que se prueba o la mejor, las que siguen hacia
    /// abajo y, al final, la más lenta.
    fn ordenar(&mut self) {
        let mut pasos: Vec<(usize, usize)> = Vec::with_capacity(6);
        if let Some(p) = self.prueba {
            pasos.push((p, 1));
        }
        pasos.push((self.mejor, 3));
        for (resta, veces) in [(1, 2), (3, 2), (6, 2)] {
            pasos.push((self.mejor.saturating_sub(resta), veces));
        }
        let mut n = 0;
        let mut solo_uno = false;
        for (i, veces) in pasos {
            let varios = self.candidatas.get(i).is_some_and(|c| Escala::varios(&c.tasa));
            // Las de varios flujos van todas al comienzo.
            if varios && solo_uno {
                continue;
            }
            solo_uno |= !varios;
            for _ in 0..veces {
                if n < INTENTOS {
                    self.orden[n] = i;
                    n += 1;
                }
            }
        }
        let baja = self.baja();
        for o in self.orden.iter_mut().skip(n) {
            *o = baja;
        }
    }

    pub fn tabla(&self) -> Tabla {
        let mut t = Tabla { tasas: [0; INTENTOS], varios_flujos: 0 };
        let mut turno = 0u32;
        for (n, i) in self.orden.iter().enumerate() {
            let Some(c) = self.candidatas.get(*i) else { continue };
            let varios = Escala::varios(&c.tasa);
            let antenas = if varios {
                t.varios_flujos = n as u8 + 1;
                self.antenas
            } else {
                // Con un flujo se turnan, por si una oye mejor que otra.
                turno += 1;
                let cual = turno % self.antenas.count_ones().max(1);
                (0..8).filter(|b| self.antenas >> b & 1 == 1).nth(cual as usize).map_or(self.antenas, |b| 1 << b)
            };
            let ldpc = self.ldpc && !matches!(c.tasa, Tasa::Legado { .. });
            t.tasas[n] = al_chip(&c.tasa, antenas, ldpc, self.escrita);
        }
        t
    }

    /// La que se usa ahora, para informar.
    pub fn actual(&self) -> Tasa {
        self.candidatas.get(self.mejor).map_or(Tasa::default(), |c| c.tasa)
    }

    fn contar(&mut self, i: usize, intentos: u32, buenos: u32) {
        if let Some(c) = self.candidatas.get_mut(i) {
            c.intentos = c.intentos.saturating_add(intentos);
            c.buenos = c.buenos.saturating_add(buenos);
        }
    }

    /// Una trama suelta terminó tras fallar `fallos` veces: recorrió la tabla.
    pub fn anotar(&mut self, fallos: u8, acusada: bool) {
        let orden = self.orden;
        for i in orden.iter().take(usize::from(fallos)) {
            self.contar(*i, 1, 0);
        }
        if acusada && let Some(i) = orden.get(usize::from(fallos)) {
            self.contar(*i, 1, 1);
        }
    }

    /// Una agregación, que sale toda con la primera de la tabla.
    pub fn anotar_lote(&mut self, tramas: u16, acusadas: u16) {
        self.contar(self.orden[0], u32::from(tramas), u32::from(acusadas.min(tramas)));
    }

    /// Hace las cuentas si ya toca. `true`: la tabla cambió y hay que mandarla.
    pub fn decidir(&mut self, ahora: i64) -> bool {
        if ahora.saturating_sub(self.desde) < VUELTA_NS {
            return false;
        }
        self.desde = ahora;
        let mut hubo = false;
        for (i, c) in self.candidatas.iter_mut().enumerate() {
            c.espera = c.espera.saturating_sub(1);
            if c.intentos < MINIMO && Some(i) != self.prueba || c.intentos == 0 {
                continue;
            }
            hubo = true;
            let nuevo = c.buenos.saturating_mul(1000) / c.intentos;
            c.exito = Some(c.exito.map_or(nuevo, |v| (v * 3 + nuevo) / 4));
            (c.intentos, c.buenos) = (0, 0);
        }
        if let Some(p) = self.prueba
            && let Some(c) = self.candidatas.get_mut(p)
        {
            // Una que falla se vuelve a probar cada vez más tarde.
            c.castigo = if c.exito.is_some_and(|e| e > 700) { 1 } else { (c.castigo * 2).min(64) };
            c.espera = c.castigo * 2;
        }
        if !hubo && self.prueba.is_none() {
            return false;
        }
        let antes = self.orden;
        let ganadora = (0..self.candidatas.len()).max_by_key(|i| self.rinde(*i)).filter(|i| self.rinde(*i) > 0);
        self.mejor = match ganadora {
            Some(g) => g,
            // Nada llega: hacia abajo.
            None => self.mejor.saturating_sub(3),
        };
        self.prueba = if self.prueba.is_none() {
            let base = self.rinde(self.mejor);
            (self.mejor + 1..self.candidatas.len()).take(6).find(|i| {
                let c = &self.candidatas[*i];
                c.espera == 0 && 1_000_000 / (60 + 120_000 / c.tasa.x100k().max(1)) > base
            })
        } else {
            None
        };
        self.ordenar();
        antes != self.orden
    }
}

fn ht_corto(h: &[u8; 26], ancho: Ancho) -> bool {
    let bit = if ancho.mhz() > 20 { 6 } else { 5 };
    h[0] >> bit & 1 == 1
}
