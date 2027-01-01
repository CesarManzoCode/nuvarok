//! `rseq`: secciones que se repiten si algo las corta.
//!
//! El núcleo no dice cuándo le quita el procesador a un hilo, así que `cpu_id`
//! se deja sin iniciar (-1): quien lo use sabe que tiene que tomar el camino
//! normal. Las secciones que aun así se marquen se abortan al interrumpirlas
//! una señal o una expulsión.

use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::senales::{self, Info, num};
use crate::usuario;

/// Bytes de `struct rseq` que este sistema llena, y su alineación
/// (`AT_RSEQ_FEATURE_SIZE`, `AT_RSEQ_ALIGN`).
pub const TAMANO: u64 = 28;
pub const ALINEACION: u64 = 32;

const SIN_INICIAR: i32 = -1;
/// Donde está el puntero a la sección en curso.
const SECCION: u64 = 8;

/// `rseq(dir, largo, banderas, firma)`.
pub fn registrar(h: &Hilo, dir: u64, largo: u32, banderas: u32, firma: u32) -> Res {
    const QUITAR: u32 = 1;
    let mut actual = h.rseq.tomar();
    if banderas & QUITAR != 0 {
        if banderas != QUITAR {
            return Err(Errno::EINVAL);
        }
        let Some((d, l, f)) = *actual else {
            return Err(Errno::EINVAL);
        };
        if (d, l) != (dir, largo) {
            return Err(Errno::EINVAL);
        }
        if f != firma {
            return Err(Errno::EPERM);
        }
        usuario::escribir(dir, &[0i32, SIN_INICIAR])?;
        *actual = None;
        return Ok(0);
    }
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    if let Some((d, l, f)) = *actual {
        return Err(if (d, l) != (dir, largo) {
            Errno::EINVAL
        } else if f != firma {
            Errno::EPERM
        } else {
            Errno::EBUSY
        });
    }
    if u64::from(largo) < ALINEACION || dir % ALINEACION != 0 {
        return Err(Errno::EINVAL);
    }
    usuario::comprobar(dir, largo as usize)?;
    usuario::escribir(dir, &[0i32, SIN_INICIAR])?;
    // Nodo de memoria y número de concurrencia.
    usuario::escribir(dir + 20, &[0u32; 2])?;
    *actual = Some((dir, largo, firma));
    Ok(0)
}

/// Algo cortó al programa: si estaba en una sección, sigue en su salida.
pub fn al_interrumpir(h: &Hilo) {
    let Some((dir, _, firma)) = *h.rseq.tomar() else {
        return;
    };
    if abortar(h, dir, firma).is_err() {
        // Una sección mal formada, como en Linux.
        senales::forzar(h, Info::del_sistema(num::SEGV));
    }
}

fn abortar(h: &Hilo, dir: u64, firma: u32) -> Res<()> {
    let seccion = usuario::leer::<u64>(dir + SECCION)?;
    if seccion == 0 {
        return Ok(());
    }
    let [version, inicio, largo, salida] = usuario::leer::<[u64; 4]>(seccion)?;
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let r = &mut unsafe { h.propio() }.huesped.registros;
    if version as u32 != 0 || usuario::comprobar(inicio, largo as usize).is_err() || usuario::tramo(salida).is_none() {
        return Err(Errno::EINVAL);
    }
    if salida.wrapping_sub(inicio) < largo {
        return Err(Errno::EINVAL);
    }
    let dentro = r.rip.wrapping_sub(inicio) < largo;
    if dentro && usuario::leer::<u32>(salida.wrapping_sub(4))? != firma {
        return Err(Errno::EINVAL);
    }
    usuario::escribir(dir + SECCION, &0u64)?;
    if dentro {
        r.rip = salida;
    }
    Ok(())
}
