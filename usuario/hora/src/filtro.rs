//! De las muestras a una hora: el filtro de cada servidor (RFC 5905, 10), la
//! intersección que separa a los que mienten (11.2.1), el agrupamiento que
//! quita los más dispersos (11.2.2) y la combinación (11.2.3).
//!
//! Una muestra no guarda el desfase contra el reloj de pared, sino contra el
//! **monotónico** (`desfase_mono` = hora del servidor − monotónico): así sigue
//! valiendo después de que el reloj de pared salte o se corrija, y la
//! diferencia entre muestras de distinto momento es la deriva de la máquina.

use alloc::vec::Vec;

/// Muestras que se conservan por servidor.
pub const MUESTRAS: usize = 8;
/// Error mínimo que se le supone a cualquier servidor (MINDISP).
const DISTANCIA_MINIMA_NS: i64 = 5_000_000;
/// Cuánto envejece una muestra: PHI = 15 ppm.
const PHI_PPM: i64 = 15;
/// Supervivientes por debajo de los que el agrupamiento no quita más (NMIN).
const MINIMO_AGRUPADOS: usize = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Muestra {
    pub desfase_mono: i64,
    /// Ida y vuelta menos lo que tardó el servidor.
    pub retardo: i64,
    /// Precisión de las dos partes al tomarla.
    pub dispersion: i64,
    pub retardo_raiz: i64,
    pub dispersion_raiz: i64,
    /// Instante monotónico en que llegó.
    pub instante: i64,
    pub estrato: u8,
    pub li: u8,
}

/// Lo que un servidor aporta a la selección, proyectado al instante actual.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estimacion {
    pub desfase_mono: i64,
    pub retardo: i64,
    pub dispersion: i64,
    pub variacion: i64,
    /// Semiancho del intervalo en que puede estar la hora verdadera.
    pub distancia: i64,
    /// Instante de la muestra que se eligió.
    pub instante: i64,
    pub estrato: u8,
    pub li: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Filtro {
    muestras: [Option<Muestra>; MUESTRAS],
    siguiente: usize,
}

fn envejecido(edad_ns: i64) -> i64 {
    edad_ns.max(0) / 1_000_000 * PHI_PPM
}

/// Lo que se mueve `desfase_mono` en `edad_ns` con esa deriva.
fn proyeccion(deriva_ppb: i64, edad_ns: i64) -> i64 {
    (i128::from(deriva_ppb) * i128::from(edad_ns) / 1_000_000_000) as i64
}

fn media_cuadratica(diferencias: impl Iterator<Item = i64>) -> i64 {
    let (mut suma, mut n) = (0u128, 0u128);
    for d in diferencias {
        let d = u128::from(d.unsigned_abs());
        suma = suma.saturating_add(d * d);
        n += 1;
    }
    suma.checked_div(n).map_or(0, |m| m.isqrt() as i64)
}

impl Filtro {
    pub fn agregar(&mut self, muestra: Muestra) {
        self.muestras[self.siguiente] = Some(muestra);
        self.siguiente = (self.siguiente + 1) % MUESTRAS;
    }

    pub fn vaciar(&mut self) {
        *self = Filtro::default();
    }

    /// Mueve todas las muestras (un segundo intercalar).
    pub fn desplazar(&mut self, ns: i64) {
        for m in self.muestras.iter_mut().flatten() {
            m.desfase_mono = m.desfase_mono.saturating_add(ns);
        }
    }

    /// La muestra de menor retardo (contando lo que envejeció) es la que menos
    /// pudo equivocarse por una ida y una vuelta desiguales.
    pub fn estimar(&self, ahora: i64, deriva_ppb: i64) -> Option<Estimacion> {
        let costo = |m: &&Muestra| m.retardo / 2 + m.dispersion + envejecido(ahora - m.instante);
        let elegida = *self.muestras.iter().flatten().min_by_key(costo)?;
        let proyectado = |m: &Muestra| m.desfase_mono.saturating_add(proyeccion(deriva_ppb, ahora - m.instante));
        let desfase_mono = proyectado(&elegida);
        let variacion = media_cuadratica(
            self.muestras
                .iter()
                .flatten()
                .filter(|m| m.instante != elegida.instante)
                .map(|m| proyectado(m).saturating_sub(desfase_mono)),
        );
        let dispersion = elegida.dispersion + envejecido(ahora - elegida.instante);
        let distancia = ((elegida.retardo_raiz + elegida.retardo) / 2 + elegida.dispersion_raiz + dispersion + variacion)
            .max(DISTANCIA_MINIMA_NS);
        Some(Estimacion {
            desfase_mono,
            retardo: elegida.retardo,
            dispersion,
            variacion,
            distancia,
            instante: elegida.instante,
            estrato: elegida.estrato,
            li: elegida.li,
        })
    }
}

/// Qué fue de cada servidor en la selección.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Papel {
    /// Todavía no tiene con qué participar.
    #[default]
    SinDatos,
    /// Su intervalo no toca el de la mayoría.
    Falso,
    /// Dice la verdad, pero se aparta más que los demás.
    Apartado,
    /// Entra en la combinación.
    Combinado,
    /// El mejor de los combinados: da el estrato y la distancia.
    Elegido,
}

#[derive(Clone, Debug, Default)]
pub struct Seleccion {
    /// Uno por candidato, en su orden.
    pub papeles: Vec<Papel>,
    /// Ausente si no hay mayoría que se ponga de acuerdo.
    pub resultado: Option<Combinada>,
}

#[derive(Clone, Copy, Debug)]
pub struct Combinada {
    pub desfase_mono: i64,
    /// Lo que se apartan entre sí los combinados.
    pub variacion: i64,
    pub distancia: i64,
    pub estrato: u8,
    pub li: u8,
}

/// El intervalo que comparten todos menos, como mucho, una minoría.
fn interseccion(candidatos: &[Estimacion]) -> Option<(i64, i64)> {
    let m = candidatos.len();
    let mut bordes: Vec<(i64, i32)> = Vec::with_capacity(3 * m);
    for c in candidatos {
        bordes.push((c.desfase_mono.saturating_sub(c.distancia), -1));
        bordes.push((c.desfase_mono, 0));
        bordes.push((c.desfase_mono.saturating_add(c.distancia), 1));
    }
    bordes.sort_unstable();
    let mut falsos = 0;
    while 2 * falsos < m {
        let hacen_falta = (m - falsos) as i32;
        // Medios que quedan fuera del intervalo por cada lado.
        let mut fuera = 0;
        let mut abiertos = 0;
        let bajo = bordes.iter().find_map(|&(valor, tipo)| {
            abiertos -= tipo;
            if abiertos >= hacen_falta {
                return Some(valor);
            }
            fuera += usize::from(tipo == 0);
            None
        });
        abiertos = 0;
        let alto = bordes.iter().rev().find_map(|&(valor, tipo)| {
            abiertos += tipo;
            if abiertos >= hacen_falta {
                return Some(valor);
            }
            fuera += usize::from(tipo == 0);
            None
        });
        if let (Some(bajo), Some(alto)) = (bajo, alto)
            && fuera <= falsos
            && bajo < alto
        {
            return Some((bajo, alto));
        }
        falsos += 1;
    }
    None
}

/// Selecciona, agrupa y combina.
pub fn seleccionar(candidatos: &[Option<Estimacion>]) -> Seleccion {
    let mut papeles = alloc::vec![Papel::SinDatos; candidatos.len()];
    let usables: Vec<(usize, Estimacion)> = candidatos
        .iter()
        .enumerate()
        .filter_map(|(k, c)| c.filter(|c| c.distancia < crate::ntp::MAX_DISTANCIA_NS).map(|c| (k, c)))
        .collect();
    let solo: Vec<Estimacion> = usables.iter().map(|u| u.1).collect();
    let Some((bajo, alto)) = interseccion(&solo) else {
        for &(k, _) in &usables {
            papeles[k] = Papel::Falso;
        }
        return Seleccion { papeles, resultado: None };
    };
    let mut vivos: Vec<(usize, Estimacion)> = Vec::with_capacity(usables.len());
    for &(k, c) in &usables {
        if c.desfase_mono.saturating_add(c.distancia) < bajo || c.desfase_mono.saturating_sub(c.distancia) > alto {
            papeles[k] = Papel::Falso;
        } else {
            vivos.push((k, c));
        }
    }
    while vivos.len() > MINIMO_AGRUPADOS {
        let apartado = |c: &Estimacion| {
            media_cuadratica(vivos.iter().map(|o| o.1.desfase_mono.saturating_sub(c.desfase_mono)))
        };
        let Some((peor, cuanto)) = vivos.iter().enumerate().map(|(n, v)| (n, apartado(&v.1))).max_by_key(|p| p.1) else { break };
        // Quitar no mejora si ya se apartan menos de lo que varía cada uno.
        if cuanto <= vivos.iter().map(|v| v.1.variacion).min().unwrap_or(0) {
            break;
        }
        papeles[vivos.remove(peor).0] = Papel::Apartado;
    }
    let merito = |c: &Estimacion| i64::from(c.estrato) * crate::ntp::MAX_DISTANCIA_NS + c.distancia;
    let Some(&(mejor, elegida)) = vivos.iter().min_by_key(|v| merito(&v.1)) else {
        return Seleccion { papeles, resultado: None };
    };
    let (mut suma, mut pesos) = (0i128, 0i128);
    for (k, c) in &vivos {
        papeles[*k] = if *k == mejor { Papel::Elegido } else { Papel::Combinado };
        // Peso inverso a la distancia (en microsegundos, que nunca es 0).
        let peso = 1_000_000_000_000 / i128::from((c.distancia / 1000).max(1));
        suma += i128::from(c.desfase_mono.saturating_sub(elegida.desfase_mono)) * peso;
        pesos += peso;
    }
    let desfase_mono = elegida.desfase_mono.saturating_add((suma / pesos.max(1)) as i64);
    let variacion = media_cuadratica(vivos.iter().map(|v| v.1.desfase_mono.saturating_sub(desfase_mono)));
    // El segundo intercalar lo dice la mayoría de los que dicen la verdad.
    let li = [crate::ntp::LI_AGREGAR, crate::ntp::LI_QUITAR]
        .into_iter()
        .find(|&li| 2 * vivos.iter().filter(|v| v.1.li == li).count() > vivos.len())
        .unwrap_or(crate::ntp::LI_NINGUNO);
    Seleccion {
        papeles,
        resultado: Some(Combinada { desfase_mono, variacion, distancia: elegida.distancia, estrato: elegida.estrato, li }),
    }
}
