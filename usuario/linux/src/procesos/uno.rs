//! El proceso 1 de una distribución (E-447): la propia personalidad, padre de lo que
//! se quedó sin padre. No es un proceso de la tabla ni corre un programa de Linux:
//! aquí está lo que contestan de él las llamadas; su carpeta de `/proc` la arma
//! `archivos::virtuales::uno`. Dentro de un espacio de procesos aparte, el 1 es
//! el primero de ese espacio y esto no interviene.

use super::espacios::puede_sobre;
use super::landlock;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::senales::num;
use crate::sistema::identidad::cap;

/// Su número en la distribución. `proceso::TABLA` empieza en el siguiente.
pub const UNO: i32 = 1;

const CAP_KILL: u32 = 5;
const CAP_SYS_PTRACE: u32 = 19;

/// Si el número `visto` que dio el programa de `h` es el suyo.
pub fn es(h: &Hilo, visto: i32) -> bool {
    visto == UNO && h.global(visto) == Ok(UNO)
}

/// Lo que de un proceso solo ve quien puede depurarlo.
pub fn puede_mirar(h: &Hilo) -> Res<()> {
    if puede_sobre(&h.credenciales(), None, CAP_SYS_PTRACE) && landlock::alcanza_fuera(h) { Ok(()) } else { Err(Errno::EACCES) }
}

/// Mandarle `s`. Como el primero de Linux, no atiende ninguna: a quien puede
/// mandársela se le contesta que sí y no pasa nada.
pub fn senal(h: &Hilo, s: i32) -> Res {
    if !(0..=num::MAXIMA).contains(&s) {
        return Err(Errno::EINVAL);
    }
    let c = h.credenciales();
    let puede = puede_sobre(&c, None, CAP_KILL) || c.euid == 0 || c.uid == 0;
    if puede && landlock::puede_avisar_fuera(h) { Ok(0) } else { Err(Errno::EPERM) }
}

/// Cambiarle algo (planificación, límites): nadie puede, es de Nuvarok.
pub const NO_SE_CAMBIA: Errno = Errno::EPERM;

/// Sus capacidades, en el orden de `Credenciales::capacidades`.
pub const CAPACIDADES: [u64; 5] = [cap::TODAS, cap::TODAS, 0, cap::TODAS, 0];
