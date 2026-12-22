//! El camino por procesador: las mismas cuentas enteras que los
//! sombreadores, píxel por píxel, para que dé lo mismo que la gráfica.
//!
//! Los punteros son válidos porque las tareas salen de imágenes comprobadas:
//! cada lectura y escritura cae dentro de `Plano::largo`.

use super::plan::{BILINEAL, DESTINO_10, DESTINO_ALFA, MEZCLAR, Muestreo, ORIGEN_10, ORIGEN_ALFA, TRANSPUESTO, Tarea};
use super::imagen::Plano;

fn leer8(p: &Plano, desplazamiento: usize) -> u32 {
    // SAFETY: ver la nota del módulo.
    u32::from(unsafe { p.cpu.add(desplazamiento).read_volatile() })
}

fn leer16(p: &Plano, desplazamiento: usize) -> u32 {
    // SAFETY: ver la nota del módulo; los pares UV están alineados a 2.
    u32::from(unsafe { p.cpu.add(desplazamiento).cast::<u16>().read_volatile() })
}

fn leer32(p: &Plano, x: u32, y: u32) -> u32 {
    let d = y as usize * p.paso as usize + x as usize * 4;
    // SAFETY: ver la nota del módulo; las imágenes empiezan alineadas a 4.
    unsafe { p.cpu.add(d).cast::<u32>().read_volatile() }
}

fn escribir32(p: &Plano, x: u32, y: u32, valor: u32) {
    let d = y as usize * p.paso as usize + x as usize * 4;
    // SAFETY: ver la nota del módulo.
    unsafe { p.cpu.add(d).cast::<u32>().write_volatile(valor) }
}

/// `x/255` redondeado como lo hace el sombreador.
fn dividir255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8) + (t >> 16)) >> 8
}

/// El punto del origen para el píxel `(x, y)` del destino.
fn punto(m: &Muestreo, transpuesto: bool, x: u32, y: u32) -> (i32, i32) {
    let (p, q) = if transpuesto { (y, x) } else { (x, y) };
    (
        m.u0.wrapping_add((p as i32).wrapping_mul(m.du)),
        m.v0.wrapping_add((q as i32).wrapping_mul(m.dv)),
    )
}

/// Las cuatro muestras de un punto y sus pesos de 8 bits.
struct Vecindad {
    i0: u32,
    i1: u32,
    j0: u32,
    j1: u32,
    fx: u32,
    fy: u32,
}

fn vecindad(u: i32, v: i32, limite_x: u32, limite_y: u32) -> Vecindad {
    let u = u.clamp(0, (limite_x << 16) as i32) as u32;
    let v = v.clamp(0, (limite_y << 16) as i32) as u32;
    let (i0, j0) = (u >> 16, v >> 16);
    Vecindad {
        i0,
        i1: (i0 + 1).min(limite_x),
        j0,
        j1: (j0 + 1).min(limite_y),
        fx: u >> 8 & 0xff,
        fy: v >> 8 & 0xff,
    }
}

impl Vecindad {
    fn mezclar(&self, muestras: &[u32; 4], desplazamiento: u32, ancho: u32) -> u32 {
        let canal = |p: u32| p >> desplazamiento & ((1 << ancho) - 1);
        let arriba = canal(muestras[0]) * (256 - self.fx) + canal(muestras[1]) * self.fx;
        let abajo = canal(muestras[2]) * (256 - self.fx) + canal(muestras[3]) * self.fx;
        (arriba * (256 - self.fy) + abajo * self.fy + 0x8000) >> 16
    }
}

#[allow(clippy::too_many_arguments)]
fn componer(origen: &Plano, destino: &Plano, ancho: u32, alto: u32, m: &Muestreo, banderas: u32, alfa: u8) {
    let origen10 = banderas & ORIGEN_10 != 0;
    let destino10 = banderas & DESTINO_10 != 0;
    let bits = if origen10 { 10 } else { 8 };
    let (subir, repetir, bajar) = match (origen10, destino10) {
        (false, true) => (2, 6, 0),
        (true, false) => (0, 31, 2),
        _ => (0, 31, 0),
    };
    let bits_destino = if destino10 { 10 } else { 8 };
    let maximo = (1u32 << bits_destino) - 1;
    let alfa = u32::from(alfa);
    for y in 0..alto {
        for x in 0..ancho {
            let (u, v) = punto(m, banderas & TRANSPUESTO != 0, x, y);
            let mut c = [0u32; 4];
            c[3] = 255;
            if banderas & BILINEAL != 0 {
                let n = vecindad(u, v, m.limite_x, m.limite_y);
                let muestras = [
                    leer32(origen, n.i0, n.j0),
                    leer32(origen, n.i1, n.j0),
                    leer32(origen, n.i0, n.j1),
                    leer32(origen, n.i1, n.j1),
                ];
                for (k, canal) in c.iter_mut().take(3).enumerate() {
                    *canal = n.mezclar(&muestras, k as u32 * bits, bits);
                }
                if banderas & ORIGEN_ALFA != 0 {
                    c[3] = n.mezclar(&muestras, 24, 8);
                }
            } else {
                let i = (u >> 16).clamp(0, m.limite_x as i32) as u32;
                let j = (v >> 16).clamp(0, m.limite_y as i32) as u32;
                let p = leer32(origen, i, j);
                for (k, canal) in c.iter_mut().take(3).enumerate() {
                    *canal = p >> (k as u32 * bits) & ((1 << bits) - 1);
                }
                if banderas & ORIGEN_ALFA != 0 {
                    c[3] = p >> 24;
                }
            }
            for canal in c.iter_mut().take(3) {
                *canal = ((*canal << subir) | (*canal >> repetir)) >> bajar;
            }
            for canal in c.iter_mut() {
                *canal = dividir255(*canal * alfa);
            }
            if banderas & MEZCLAR != 0 {
                let d = leer32(destino, x, y);
                let queda = 255 - c[3];
                let alfa_destino = if banderas & DESTINO_ALFA != 0 { d >> 24 } else { 255 };
                for (k, canal) in c.iter_mut().take(3).enumerate() {
                    let fondo = d >> (k as u32 * bits_destino) & maximo;
                    *canal = (*canal + dividir255(fondo * queda)).min(maximo);
                }
                c[3] = (c[3] + dividir255(alfa_destino * queda)).min(255);
            }
            let color = c[0] | c[1] << bits_destino | c[2] << (2 * bits_destino);
            let entero = if destino10 {
                color | 0xc000_0000
            } else if banderas & DESTINO_ALFA != 0 {
                color | c[3] << 24
            } else {
                color | 0xff00_0000
            };
            escribir32(destino, x, y, entero);
        }
    }
}

fn nv12(t: &Tarea) {
    let Tarea::Nv12 {
        ref origen,
        uv,
        ref destino,
        ancho,
        alto,
        muestreo: ref m,
        matriz,
        bilineal,
        transpuesto,
        destino_10,
    } = *t
    else {
        return;
    };
    let [negro, ky, krv, kgu, kgv, kbu] = matriz.coeficientes();
    let (bajar, redondeo, maximo) = if destino_10 { (14, 8192, 1023) } else { (16, 32768, 255) };
    let paso = origen.paso as usize;
    let luma = |i: u32, j: u32| leer8(origen, j as usize * paso + i as usize);
    let croma = |i: u32, j: u32| leer16(origen, uv as usize + j as usize * paso + i as usize * 2);
    for y in 0..alto {
        for x in 0..ancho {
            let (u, v) = punto(m, transpuesto, x, y);
            let (yy, cb, cr) = if bilineal {
                let n = vecindad(u, v, m.limite_x, m.limite_y);
                let muestras = [luma(n.i0, n.j0), luma(n.i1, n.j0), luma(n.i0, n.j1), luma(n.i1, n.j1)];
                let yy = n.mezclar(&muestras, 0, 8);
                // La crominancia va centrada entre las muestras de luminancia.
                let c = vecindad((u >> 1) - 0x4000, (v >> 1) - 0x4000, m.limite_x >> 1, m.limite_y >> 1);
                let muestras = [croma(c.i0, c.j0), croma(c.i1, c.j0), croma(c.i0, c.j1), croma(c.i1, c.j1)];
                (yy, c.mezclar(&muestras, 0, 8), c.mezclar(&muestras, 8, 8))
            } else {
                let i = (u >> 16).clamp(0, m.limite_x as i32) as u32;
                let j = (v >> 16).clamp(0, m.limite_y as i32) as u32;
                let par = croma(i >> 1, j >> 1);
                (luma(i, j), par & 0xff, par >> 8)
            };
            let c = yy as i32 - negro;
            let d = cb as i32 - 128;
            let e = cr as i32 - 128;
            let base = ky * c + redondeo;
            let ajustar = |v: i32| (v >> bajar).clamp(0, maximo) as u32;
            let r = ajustar(base + e * krv);
            let g = ajustar(base - (kgu * d + e * kgv));
            let b = ajustar(base + d * kbu);
            let entero = if destino_10 {
                0xc000_0000 | r << 20 | g << 10 | b
            } else {
                0xff00_0000 | r << 16 | g << 8 | b
            };
            escribir32(destino, x, y, entero);
        }
    }
}

/// Hace la tarea con el procesador.
pub(crate) fn ejecutar(tarea: &Tarea) {
    match *tarea {
        Tarea::Llenar { ref destino, ancho, alto, valor } => {
            for y in 0..alto {
                let fila = destino.cpu.wrapping_add(y as usize * destino.paso as usize).cast::<u32>();
                for x in 0..ancho as usize {
                    // SAFETY: ver la nota del módulo.
                    unsafe { fila.add(x).write_volatile(valor) };
                }
            }
        }
        Tarea::Copiar { ref origen, ref destino, ancho, alto } => {
            for y in 0..alto as usize {
                let de = origen.cpu.wrapping_add(y * origen.paso as usize);
                let a = destino.cpu.wrapping_add(y * destino.paso as usize);
                // SAFETY: ver la nota del módulo; `copy` admite solape.
                unsafe { core::ptr::copy(de.cast::<u32>(), a.cast::<u32>(), ancho as usize) };
            }
        }
        Tarea::Componer {
            ref origen,
            ref destino,
            ancho,
            alto,
            ref muestreo,
            banderas,
            alfa,
        } => componer(origen, destino, ancho, alto, muestreo, banderas, alfa),
        Tarea::Nv12 { .. } => nv12(tarea),
    }
}
