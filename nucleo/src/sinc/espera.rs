//! Vigilancia de las esperas giratorias.
//!
//! Una espera giratoria que dura más de `LIMITE_ESPERA_NS` es un bloqueo: la
//! CPU que tiene el candado está trabada o nunca lo va a soltar. En vez de
//! colgarse en silencio, la espera lo detecta y llama a
//! `fallos::bloqueo_candado`, que muestra el fallo completo (D-035).
//!
//! El reloj se mira cada `VUELTAS_ENTRE_LECTURAS` vueltas para que la
//! vigilancia no encarezca la espera, y el plazo se mide con el TSC, que no
//! necesita candados ni memoria.

use crate::cpu::registros;

/// Plazo de una espera giratoria antes de considerarla un bloqueo: 5 s.
pub const LIMITE_ESPERA_NS: u64 = 5_000_000_000;

/// Frecuencia del TSC que se supone mientras el reloj aún no la calibró.
/// Con un TSC más rápido el plazo real es menor que 5 s, con uno más lento es
/// mayor; en los dos casos sigue siendo de segundos.
const FRECUENCIA_SUPUESTA_HZ: u64 = 3_000_000_000;

/// Vueltas de espera entre dos lecturas del TSC.
const VUELTAS_ENTRE_LECTURAS: u32 = 1024;

/// Estado de una espera giratoria en curso.
pub(crate) struct Vigilancia {
    /// TSC de la primera lectura; vale solo si `limite_ciclos != 0`.
    inicio: u64,
    /// Ciclos del TSC que equivalen a `LIMITE_ESPERA_NS`; 0 = aún sin leer.
    limite_ciclos: u64,
    vueltas: u32,
}

impl Vigilancia {
    pub(crate) const fn nueva() -> Vigilancia {
        Vigilancia { inicio: 0, limite_ciclos: 0, vueltas: 0 }
    }

    /// Una vuelta de espera: le avisa a la CPU que está girando (`pause`) y,
    /// cada tanto, mira el reloj. Devuelve `true` si ya se superó el plazo.
    #[inline]
    pub(crate) fn vuelta(&mut self) -> bool {
        registros::pausa();
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas % VUELTAS_ENTRE_LECTURAS != 0 {
            return false;
        }
        let ahora = registros::leer_tsc();
        if self.limite_ciclos == 0 {
            self.inicio = ahora;
            self.limite_ciclos = ciclos_del_limite();
            return false;
        }
        ahora.wrapping_sub(self.inicio) > self.limite_ciclos
    }
}

/// Ciclos del TSC que dura `LIMITE_ESPERA_NS`.
fn ciclos_del_limite() -> u64 {
    let frecuencia = match crate::reloj::frecuencia_tsc() {
        0 => FRECUENCIA_SUPUESTA_HZ,
        f => f,
    };
    // frecuencia (Hz) × 5 s; no desborda para ninguna frecuencia real.
    frecuencia.saturating_mul(LIMITE_ESPERA_NS / 1_000_000_000)
}
