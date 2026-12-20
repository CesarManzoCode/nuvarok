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
//!
//! El tiempo en que el depurador del núcleo tuvo la máquina detenida no
//! cuenta: cada parada sube `PARADAS` y una espera que lo ve cambiar empieza
//! su plazo de nuevo (una CPU pausada a mitad de una espera no debe creer que
//! esperó segundos que pasó detenida). Mientras dura una parada parcial (por
//! el transporte de modo usuario: solo una CPU detenida, las demás siguen),
//! el plazo tampoco corre: una CPU que espera un candado de la detenida no
//! está ante un bloqueo, y si la parada no avanza el depurador la pasa al
//! puerto serie.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::cpu::registros;

/// Paradas del depurador del núcleo terminadas desde el arranque.
static PARADAS: AtomicU64 = AtomicU64::new(0);

/// La máquina estuvo detenida por el depurador: los plazos de las esperas en
/// curso vuelven a empezar. Lo llama `depurador` al reanudar.
pub(crate) fn contar_parada() {
    PARADAS.fetch_add(1, Ordering::Release);
}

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
    /// `PARADAS` cuando empezó el plazo.
    paradas: u64,
}

impl Vigilancia {
    pub(crate) const fn nueva() -> Vigilancia {
        Vigilancia { inicio: 0, limite_ciclos: 0, vueltas: 0, paradas: 0 }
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
        let paradas = PARADAS.load(Ordering::Acquire);
        if self.limite_ciclos == 0 || paradas != self.paradas || crate::depurador::parada_parcial() {
            self.inicio = ahora;
            self.limite_ciclos = ciclos_del_limite();
            self.paradas = paradas;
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
