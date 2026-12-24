//! `poll`, `ppoll`, `select` y `pselect6`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;

use super::base::{self, NS};
use crate::archivo::{Abierto, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar_mirado, ev};
use crate::hilo::Hilo;
use crate::usuario;

/// Un descriptor vigilado y lo que se quiere de él.
struct Vigilado {
    abierto: Option<Arc<Abierto>>,
    quiere: u32,
    visto: u32,
}

/// Anota lo que tiene cada uno y devuelve cuántos tienen algo.
fn mirar(h: &Hilo, v: &mut [Vigilado]) -> usize {
    let mut n = 0;
    for x in v {
        if let Some(a) = &x.abierto {
            x.visto = a.archivo.listo(h) & x.quiere;
        }
        n += usize::from(x.visto != 0);
    }
    n
}

/// Espera a que alguno tenga algo y devuelve cuántos.
fn sondear(h: &Hilo, v: &mut [Vigilado], plazo: Option<Instante>) -> Res<usize> {
    // Las colas solo hacen falta para dormir.
    let n = mirar(h, v);
    if n > 0 || base::ya_vencio(plazo) {
        return Ok(n);
    }
    // Los abiertos en una lista aparte: las colas los toman prestados mientras
    // se escribe lo visto.
    let abiertos: Vec<Option<Arc<Abierto>>> = v.iter().map(|x| x.abierto.clone()).collect();
    let mut colas: Vec<(&Cola, u32)> = Vec::new();
    for (a, x) in abiertos.iter().zip(v.iter()) {
        if let Some(a) = a {
            colas.extend(base::colas_de(h, &*a.archivo).into_iter().map(|c| (c, x.quiere)));
        }
    }
    let r = esperar_mirado(h, &colas, plazo, || {
        let n = mirar(h, v);
        (n > 0).then_some(Ok(n))
    });
    if r == Err(Errno::ETIMEDOUT) { Ok(0) } else { r }
}

fn leer_pollfd(h: &Hilo, dir: u64, cuantos: u64) -> Res<Vec<Vigilado>> {
    if cuantos > base::limite_descriptores(h) {
        return Err(Errno::EINVAL);
    }
    let crudos = usuario::leer_lista::<[u32; 2]>(dir, cuantos as usize)?;
    let tabla = h.descriptores();
    let v = crudos
        .iter()
        .map(|[fd, pedido]| {
            let fd = *fd as i32;
            let quiere = (pedido & 0xffff) | ev::ERROR | ev::COLGADO | ev::INVALIDO;
            if fd < 0 {
                return Vigilado { abierto: None, quiere, visto: 0 };
            }
            match tabla.obtener(fd) {
                Ok(a) if a.banderas() & o::RUTA == 0 => Vigilado { abierto: Some(a), quiere, visto: 0 },
                _ => Vigilado { abierto: None, quiere, visto: ev::INVALIDO },
            }
        })
        .collect();
    Ok(v)
}

fn escribir_pollfd(dir: u64, v: &[Vigilado]) -> Res<()> {
    for (i, x) in v.iter().enumerate() {
        // `revents` son los dos bytes altos de la segunda palabra.
        usuario::escribir(dir + (i * 8) as u64 + 6, &(x.visto as u16))?;
    }
    Ok(())
}

fn hacer_poll(h: &Hilo, dir: u64, cuantos: u64, plazo: Option<Instante>) -> Res {
    let mut v = leer_pollfd(h, dir, cuantos)?;
    let n = sondear(h, &mut v, plazo)?;
    escribir_pollfd(dir, &v)?;
    Ok(n as i64)
}

/// `poll` cortado sin manejador sigue con el plazo que tenía (`restart_syscall`).
fn poll_hasta(h: &Hilo, dir: u64, cuantos: u64, plazo: Option<Instante>) -> Res {
    match hacer_poll(h, dir, cuantos, plazo) {
        Err(Errno::REINICIAR) => {
            *h.reinicio.tomar() = Some(alloc::boxed::Box::new(move |h| poll_hasta(h, dir, cuantos, plazo)));
            Err(Errno::REINICIAR_BLOQUE)
        }
        r => r,
    }
}

pub fn poll(h: &Hilo, dir: u64, cuantos: u64, milisegundos: i32) -> Res {
    let plazo = (milisegundos >= 0).then(|| base::dentro_de(i64::from(milisegundos) * 1_000_000));
    poll_hasta(h, dir, cuantos, plazo)
}

/// Deja en `dir` lo que falta; si no se puede escribir, no es un error.
fn dejar_resto(dir: u64, plazo: Option<Instante>, microsegundos: bool) {
    if let Some(p) = plazo {
        let ns = (p - Instante::ahora()).como_ns().min(i64::MAX as u64) as i64;
        let fraccion = if microsegundos { ns % NS / 1000 } else { ns % NS };
        let _ = usuario::escribir(dir, &[ns / NS, fraccion]);
    }
}

fn interrumpido(e: Errno) -> Errno {
    if e == Errno::REINICIAR { Errno::REINICIAR_SIN_MANEJADOR } else { e }
}

pub fn ppoll(h: &Hilo, dir: u64, cuantos: u64, tiempo: u64, mascara: u64, largo: u64) -> Res {
    let plazo = if tiempo == 0 { None } else { Some(base::dentro_de(base::leer_ns(tiempo)?)) };
    if mascara != 0 {
        crate::senales::con_mascara(h, mascara, largo)?;
    }
    let r = hacer_poll(h, dir, cuantos, plazo);
    dejar_resto(tiempo, plazo, false);
    r.map_err(interrumpido)
}

const ENTRADA_SELECT: u32 = ev::LECTURA | ev::ENTRADA_BANDA | ev::COLGADO | ev::ERROR;
const SALIDA_SELECT: u32 = ev::ESCRITURA | ev::SALIDA_BANDA | ev::ERROR;
const URGENTE_SELECT: u32 = ev::URGENTE;

fn elegir(h: &Hilo, n: i32, conjuntos: [u64; 3], plazo: Option<Instante>) -> Res {
    let n = usize::try_from(n).map_err(|_| Errno::EINVAL)?.min(1 << 20);
    let palabras = n.div_ceil(64);
    let mut pedidos: [Vec<u64>; 3] = Default::default();
    for (p, dir) in pedidos.iter_mut().zip(conjuntos) {
        *p = if dir == 0 { alloc::vec![0; palabras] } else { usuario::leer_lista::<u64>(dir, palabras)? };
    }
    let tabla = h.descriptores();
    let mut v = Vec::new();
    let mut numeros = Vec::new();
    for fd in 0..n {
        let bit = 1u64 << (fd % 64);
        let en = [0, 1, 2].map(|i| pedidos[i][fd / 64] & bit != 0);
        if en == [false; 3] {
            continue;
        }
        let abierto = tabla.obtener(fd as i32)?;
        let mut quiere = 0;
        for (pedido, mascara) in en.iter().zip([ENTRADA_SELECT, SALIDA_SELECT, URGENTE_SELECT]) {
            if *pedido {
                quiere |= mascara;
            }
        }
        v.push(Vigilado { abierto: Some(abierto), quiere, visto: 0 });
        numeros.push((fd, en));
    }
    sondear(h, &mut v, plazo)?;
    let mut salida: [Vec<u64>; 3] = [(); 3].map(|()| alloc::vec![0; palabras]);
    let mut total = 0;
    for ((fd, en), x) in numeros.iter().zip(&v) {
        for (i, mascara) in [ENTRADA_SELECT, SALIDA_SELECT, URGENTE_SELECT].into_iter().enumerate() {
            if en[i] && x.visto & mascara != 0 {
                salida[i][fd / 64] |= 1 << (fd % 64);
                total += 1;
            }
        }
    }
    for (s, dir) in salida.iter().zip(conjuntos) {
        if dir != 0 {
            for (i, palabra) in s.iter().enumerate() {
                usuario::escribir(dir + (i * 8) as u64, palabra)?;
            }
        }
    }
    Ok(total)
}

pub fn select(h: &Hilo, n: i32, conjuntos: [u64; 3], tiempo: u64) -> Res {
    let plazo = if tiempo == 0 {
        None
    } else {
        let [s, us] = usuario::leer::<[i64; 2]>(tiempo)?;
        if s < 0 || us < 0 {
            return Err(Errno::EINVAL);
        }
        Some(base::dentro_de(s.saturating_mul(NS).saturating_add(us.saturating_mul(1000))))
    };
    let r = elegir(h, n, conjuntos, plazo);
    dejar_resto(tiempo, plazo, true);
    r.map_err(interrumpido)
}

pub fn pselect6(h: &Hilo, n: i32, conjuntos: [u64; 3], tiempo: u64, mascara: u64) -> Res {
    let plazo = if tiempo == 0 { None } else { Some(base::dentro_de(base::leer_ns(tiempo)?)) };
    if mascara != 0 {
        let [dir, largo] = usuario::leer::<[u64; 2]>(mascara)?;
        if dir != 0 {
            crate::senales::con_mascara(h, dir, largo)?;
        }
    }
    let r = elegir(h, n, conjuntos, plazo);
    dejar_resto(tiempo, plazo, false);
    r.map_err(interrumpido)
}
