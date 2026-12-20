//! Promedios de utilización con decaimiento (estilo PELT) e histograma de
//! latencia del planificador (I-010, secciones 12 y 13).
//!
//! # Promedio con decaimiento
//! El tiempo se mide en unidades de 1024 ns y se agrupa en ventanas de 1024
//! unidades (~1 ms). La contribución de cada ventana pasada decae con un
//! factor `y` tal que `y³² = ½` (vida media de 32 ventanas). La suma máxima
//! posible (`SUMA_MAXIMA`, ventanas llenas para siempre) es `1024 / (1 − y)`;
//! el promedio es `suma / (SUMA_MAXIMA − 1024 + parcial)` multiplicado por el
//! factor de la contribución. Todo con enteros: `y` y sus potencias están en
//! punto fijo 0.32 y se calculan al compilar por bisección.
//!
//! # Histograma
//! Log-lineal: cuatro subcubetas por potencia de 2 entre 256 ns y 2³⁴ ns
//! (~17 s), más una cubeta para lo menor y otra para lo mayor. Contadores
//! atómicos relajados sin candado.

use core::sync::atomic::{AtomicU64, Ordering};

/// Unidades de 1024 ns por ventana.
const UNIDADES_POR_VENTANA: u64 = 1024;

/// Producto en punto fijo 0.32.
const fn producto(a: u64, b: u64) -> u64 {
    ((a as u128 * b as u128) >> 32) as u64
}

/// `y` en punto fijo 0.32: el menor valor con `y³² ≥ ½` (`y³²` crece con `y`).
const fn calcular_y() -> u64 {
    let mut bajo: u64 = 1 << 31;
    let mut alto: u64 = 1 << 32;
    while alto - bajo > 1 {
        let medio = bajo + (alto - bajo) / 2;
        let mut p = medio;
        let mut i = 0;
        while i < 5 {
            p = producto(p, p);
            i += 1;
        }
        if p >= (1 << 31) {
            alto = medio;
        } else {
            bajo = medio;
        }
    }
    alto
}

const fn calcular_potencias() -> [u64; 32] {
    let y = calcular_y();
    let mut tabla = [0u64; 32];
    tabla[0] = 1 << 32;
    let mut i = 1;
    while i < 32 {
        tabla[i] = producto(tabla[i - 1], y);
        i += 1;
    }
    tabla
}

/// `yⁿ` en punto fijo 0.32, n en 0..32.
const POTENCIAS_Y: [u64; 32] = calcular_potencias();

/// Decae `valor` por `ventanas` ventanas: `valor · y^ventanas`.
const fn decaer(valor: u64, ventanas: u64) -> u64 {
    if ventanas >= 32 * 64 {
        return 0;
    }
    let mitades = (ventanas / 32) as u32;
    let valor = if mitades >= 64 { 0 } else { valor >> mitades };
    producto(valor, POTENCIAS_Y[(ventanas % 32) as usize])
}

const fn calcular_suma_maxima() -> u64 {
    let mut suma = 0u64;
    let mut i = 0;
    while i < 4096 {
        let siguiente = decaer(suma, 1) + UNIDADES_POR_VENTANA;
        if siguiente == suma {
            break;
        }
        suma = siguiente;
        i += 1;
    }
    suma
}

/// Suma de ventanas llenas para siempre: `1024 / (1 − y)` con el redondeo de
/// las potencias (unos 47 700).
const SUMA_MAXIMA: u64 = calcular_suma_maxima();

const _: () = {
    assert!(SUMA_MAXIMA > 40_000 && SUMA_MAXIMA < 50_000, "tareas: la suma máxima del promedio está fuera de lo previsto");
};

/// Promedio con decaimiento de una señal (utilización o carga).
#[derive(Clone, Copy, Debug)]
pub(super) struct Pelt {
    /// Último instante contado, en ns, múltiplo de 1024.
    ultimo: u64,
    /// Unidades ya contadas de la ventana en curso (0..1024).
    parcial: u64,
    suma: u64,
    promedio: u64,
}

impl Pelt {
    pub(super) const fn nuevo() -> Pelt {
        Pelt { ultimo: 0, parcial: 0, suma: 0, promedio: 0 }
    }

    /// Cuenta el intervalo `[ultimo, ahora_ns]` con contribución `factor`
    /// constante (1024 = CPU ocupada todo el intervalo para la utilización;
    /// el peso de lo que estaba listo para la carga).
    pub(super) fn actualizar(&mut self, ahora_ns: u64, factor: u64) {
        if self.ultimo == 0 || ahora_ns < self.ultimo {
            self.ultimo = ahora_ns & !1023;
            return;
        }
        let delta = (ahora_ns - self.ultimo) >> 10;
        if delta == 0 {
            return;
        }
        self.ultimo += delta << 10;
        let total = self.parcial + delta;
        let ventanas = total / UNIDADES_POR_VENTANA;
        if ventanas == 0 {
            self.suma = self.suma.saturating_add(delta.saturating_mul(factor));
            self.parcial = total;
        } else {
            self.suma = decaer(self.suma, ventanas);
            if factor != 0 {
                // Lo que completa la ventana vieja, decaído; las ventanas
                // enteras de en medio; y lo que va de la nueva.
                let primera = decaer(UNIDADES_POR_VENTANA - self.parcial, ventanas);
                let medio = SUMA_MAXIMA
                    .saturating_sub(decaer(SUMA_MAXIMA, ventanas))
                    .saturating_sub(UNIDADES_POR_VENTANA);
                let ultima = total % UNIDADES_POR_VENTANA;
                let unidades = primera + medio + ultima;
                self.suma = self.suma.saturating_add(unidades.saturating_mul(factor));
            }
            self.parcial = total % UNIDADES_POR_VENTANA;
        }
        let divisor = SUMA_MAXIMA - UNIDADES_POR_VENTANA + self.parcial;
        self.promedio = self.suma / divisor;
    }

    /// Promedio en unidades del factor.
    pub(super) fn promedio(&self) -> u64 {
        self.promedio
    }

    /// Último instante contado (ns).
    pub(super) fn ultimo(&self) -> u64 {
        self.ultimo
    }
}

/// Promedio que se habría alcanzado si desde `desde_ns` hasta `ahora_ns` la
/// contribución hubiera sido 0 (para leer la utilización de una CPU dormida
/// sin despertarla).
pub(super) fn decaido(promedio: u64, desde_ns: u64, ahora_ns: u64) -> u64 {
    let ventanas = ahora_ns.saturating_sub(desde_ns) >> 20;
    decaer(promedio << 10, ventanas) >> 10
}

/// Menor potencia de 2 con cubeta propia (256 ns).
const POTENCIA_MINIMA: u32 = 8;
/// Potencia desde la que todo va a la última cubeta (~17 s).
const POTENCIA_MAXIMA: u32 = 34;
const SUBCUBETAS: usize = 4;
/// Cubetas: la de menos de 256 ns, 4 por potencia y la de 2³⁴ en adelante.
pub(super) const CUBETAS: usize = 2 + (POTENCIA_MAXIMA - POTENCIA_MINIMA) as usize * SUBCUBETAS;

/// Histograma de latencias en ns.
pub(super) struct Histograma {
    cubetas: [AtomicU64; CUBETAS],
    maximo: AtomicU64,
}

impl Histograma {
    pub(super) const fn nuevo() -> Histograma {
        Histograma { cubetas: [const { AtomicU64::new(0) }; CUBETAS], maximo: AtomicU64::new(0) }
    }

    fn indice(ns: u64) -> usize {
        if ns < (1 << POTENCIA_MINIMA) {
            return 0;
        }
        let potencia = 63 - ns.leading_zeros();
        if potencia >= POTENCIA_MAXIMA {
            return CUBETAS - 1;
        }
        let sub = ((ns >> (potencia - 2)) & 3) as usize;
        1 + (potencia - POTENCIA_MINIMA) as usize * SUBCUBETAS + sub
    }

    /// Mayor valor que cae en la cubeta `i` (la última no tiene: el máximo).
    fn limite_superior(i: usize) -> u64 {
        if i == 0 {
            return (1 << POTENCIA_MINIMA) - 1;
        }
        if i >= CUBETAS - 1 {
            return u64::MAX;
        }
        let potencia = POTENCIA_MINIMA + ((i - 1) / SUBCUBETAS) as u32;
        let sub = ((i - 1) % SUBCUBETAS) as u64;
        (1u64 << potencia) + (sub + 1) * (1u64 << (potencia - 2)) - 1
    }

    pub(super) fn registrar(&self, ns: u64) {
        self.cubetas[Self::indice(ns)].fetch_add(1, Ordering::Relaxed);
        self.maximo.fetch_max(ns, Ordering::Relaxed);
    }

    /// Percentiles 50, 90 y 99 (cota superior de su cubeta) y máximo, en ns.
    pub(super) fn percentiles(&self) -> [u64; 4] {
        let copia: [u64; CUBETAS] = core::array::from_fn(|i| self.cubetas[i].load(Ordering::Relaxed));
        let maximo = self.maximo.load(Ordering::Relaxed);
        let total: u64 = copia.iter().sum();
        if total == 0 {
            return [0; 4];
        }
        let mut resultado = [0u64; 4];
        for (r, centesimas) in resultado.iter_mut().zip([50u64, 90, 99]) {
            let objetivo = (u128::from(total) * u128::from(centesimas)).div_ceil(100) as u64;
            let mut acumulado = 0u64;
            for (i, &cuenta) in copia.iter().enumerate() {
                acumulado += cuenta;
                if acumulado >= objetivo.max(1) {
                    *r = Self::limite_superior(i).min(maximo);
                    break;
                }
            }
        }
        resultado[3] = maximo;
        resultado
    }
}
