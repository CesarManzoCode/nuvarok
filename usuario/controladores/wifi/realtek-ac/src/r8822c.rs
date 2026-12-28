//! La banda base y la radio del RTL8822C (dos cadenas, 2,4 y 5 GHz).

use controlador::espera::{self, pausa_ms};
use controlador::fallo::{Causa, Fallo};

use crate::canal::{self, SUB_ARRIBA, Sintonia};
use crate::equipo::Equipo;
use crate::ordenes;
use crate::tx8822c::{self, Correcciones};
use crate::phy::{self, RF_TODO, Radio, aplicar, campo, escribir_rf, leer_rf};

const EFUSE_LISTO: u32 = 1 << 31;

/// Vuelve a tomar la ganancia inicial de las dos cadenas.
fn sacudir_ganancia(e: &mut Equipo) {
    let igi = e.regs.campo32(0x1d70, 0x7f);
    campo(e, 0x1d70, 0x7f, igi.wrapping_sub(2));
    campo(e, 0x1d70, 0x7f00, igi.wrapping_sub(2));
    campo(e, 0x1d70, 0x7f, igi);
    campo(e, 0x1d70, 0x7f00, igi);
}

fn reiniciar_banda_base(e: &mut Equipo) {
    e.regs.poner16(0x0002, 1);
    e.regs.quitar16(0x0002, 1);
    e.regs.poner16(0x0002, 1);
}

/// Qué cadenas transmiten y reciben.
pub fn antenas(e: &mut Equipo, r: &Radio) {
    let (tx, rx) = (r.antena_tx, r.antena_rx);
    campo(e, 0x1800, 0xf_ffff, if (tx | rx) & 1 != 0 { 0x3_3312 } else { 0x1_1111 });
    campo(e, 0x4100, 0xf_ffff, if (tx | rx) & 2 != 0 { 0x3_3312 } else { 0x1_1111 });
    let dos = rx == 3;
    aplicar(e, &[(0x1a2c, 0x0006_0000, u32::from(dos)), (0x1a2c, 0x0060_0000, u32::from(dos))]);
    campo(e, 0x1a04, 0x0f00_0000, match rx {
        1 => 0,
        2 => 5,
        _ => 1,
    });
    let v = u32::from(dos);
    aplicar(e, &[(0x1d30, 0x300, v), (0x1d30, 0x0060_0000, v), (0x0c44, 1 << 17, v), (0x0c54, 1 << 20, v), (0x0c38, 1 << 24, v)]);
    campo(e, 0x0824, 0x0f00_0000, u32::from(rx));
    campo(e, 0x0824, 0x000f_0000, u32::from(rx));
    campo(e, 0x1a04, 0xf000_0000, if tx == 2 { 4 } else { 8 });
    reiniciar_banda_base(e);
    match tx {
        1 => aplicar(e, &[(0x0820, 0xff, 0x11), (0x1e2c, 0xff, 0)]),
        2 => aplicar(e, &[(0x0820, 0xff, 0x12), (0x1e2c, 0xff, 0)]),
        // Con las dos, un solo flujo sale por la A.
        _ => aplicar(e, &[(0x0820, 0xff, 0x31), (0x1e2c, 0xffff, 0x0400)]),
    }
    reiniciar_banda_base(e);
    sacudir_ganancia(e);
}

/// Con las dos cadenas en marcha, por cuál sale un solo flujo.
pub fn un_flujo_por(e: &mut Equipo, la_b: bool) {
    campo(e, 0x1a04, 0xf000_0000, if la_b { 4 } else { 8 });
    reiniciar_banda_base(e);
    aplicar(e, &[(0x0820, 0xff, if la_b { 0x32 } else { 0x31 }), (0x1e2c, 0xffff, 0x0400)]);
    reiniciar_banda_base(e);
}

fn inicio_de_tablas(e: &mut Equipo, antes: bool) {
    for registro in [0x180c, 0x410c] {
        e.regs.poner32(registro, 0x03);
        e.regs.poner32(registro, 1 << 28);
    }
    if antes {
        e.regs.quitar32(0x1c3c, 0x03);
    } else {
        e.regs.poner32(0x1c3c, 0x03);
    }
}

// Calibración del desfase de continua de los conversores (DACK).

/// Los registros que toca y hay que devolver.
const DACK_RESGUARDO: [u32; 16] =
    [0x180c, 0x1810, 0x410c, 0x4110, 0x1c3c, 0x1c24, 0x1d70, 0x09b4, 0x1a00, 0x1a14, 0x1d58, 0x1c38, 0x1e24, 0x1e28, 0x1860, 0x4160];
const MUESTRAS: usize = 100;

fn con_signo(v: u32) -> i32 {
    ((v << 22) as i32) >> 22
}

/// Una lectura de los conversores; `None` si está fuera de lo creíble.
fn muestra(e: &mut Equipo) -> Option<(i32, i32)> {
    let v = e.regs.campo32(0x2dbc, 0x003f_ffff);
    let (i, q) = (con_signo((v >> 12) & 0x3ff), con_signo(v & 0x3ff));
    (i.abs() <= 0x64 && q.abs() <= 0x64).then_some((i, q))
}

/// El promedio de las muestras centrales, en complemento a dos de 10 bits.
fn medir(e: &mut Equipo) -> Result<(u32, u32), Fallo> {
    let mut i = [0i32; MUESTRAS];
    let mut q = [0i32; MUESTRAS];
    let mut n = 0;
    for _ in 0..10_000 {
        if let Some((a, b)) = muestra(e) {
            i[n] = a;
            q[n] = b;
            n += 1;
            if n == MUESTRAS {
                break;
            }
        }
    }
    e.regs.comprobar("medir los conversores")?;
    if n < MUESTRAS {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "los conversores no dan muestras creíbles"));
    }
    for _ in 0..100 {
        i.sort_unstable();
        q.sort_unstable();
        if i[MUESTRAS - 1] - i[0] <= 5 && q[MUESTRAS - 1] - q[0] <= 5 {
            break;
        }
        for k in [0, MUESTRAS - 1] {
            let v = e.regs.campo32(0x2dbc, 0x003f_ffff);
            i[k] = con_signo((v >> 12) & 0x3ff);
            q[k] = con_signo(v & 0x3ff);
        }
    }
    let media = |v: &[i32; MUESTRAS]| {
        let suma: i32 = v[10..MUESTRAS - 10].iter().sum();
        (suma / (MUESTRAS as i32 - 20)) as u32 & 0x3ff
    };
    Ok((media(&i), media(&q)))
}

/// Cuánto se aparta de cero un valor de 10 bits.
fn magnitud(v: u32) -> u32 {
    if v >= 0x200 { 0x400 - v } else { v }
}

fn opuesto(v: u32) -> u32 {
    if v == 0 { 0 } else { 0x400 - v }
}

/// Compensa el desfase de los conversores de recepción y devuelve las dos
/// correcciones y lo que queda escrito.
fn dack_recepcion(e: &mut Equipo, cadena: usize) -> Result<(u32, u32, u32), Fallo> {
    let base = [0x1800u32, 0x4100][cadena];
    let seleccion = [0x000a_0000u32, 0x0008_0000][cadena];
    campo(e, base + 0x30, 1 << 30, 0);
    if cadena == 1 {
        e.regs.e32(base + 0x30, 0x30db_8041);
    }
    for (d, v) in [(0x60, 0xf004_0ff0u32), (0x0c, 0xdff0_0220), (0x10, 0x02dd_08c4), (0x0c, 0x1000_0260)] {
        e.regs.e32(base + d, v);
    }
    escribir_rf(e, 0, 0x00, RF_TODO, 0x10000);
    escribir_rf(e, 1, 0x00, RF_TODO, 0x10000);
    let (mut ci, mut cq, mut escrito) = (0, 0, 0);
    for _ in 0..10 {
        e.regs.e32(0x1c3c, seleccion + 0x8003);
        e.regs.e32(0x1c24, 0x0001_0002);
        let (i, q) = medir(e)?;
        let (i, q) = (opuesto(i), opuesto(q));
        if i != 0 {
            ci = i;
        }
        if q != 0 {
            cq = q;
        }
        escrito = (i & 0x3ff) | ((q & 0x3ff) << 10);
        e.regs.e32(base + 0x68, escrito);
        e.regs.e32(0x1c3c, seleccion + 0x8103);
        let (i, q) = medir(e)?;
        if magnitud(i) < 5 && magnitud(q) < 5 {
            break;
        }
    }
    e.regs.e32(0x1c3c, 0x0000_0003);
    e.regs.e32(base + 0x0c, 0x1000_0260);
    e.regs.e32(base + 0x10, 0x02d5_08c4);
    // Suelta el interruptor que lleva a masa el camino I/Q.
    escribir_rf(e, cadena, 0x8f, 1 << 13, 1);
    Ok((ci, cq, escrito))
}

/// Arranca el convertidor con los parámetros dados hasta antes de disparar.
fn dack_disparar(e: &mut Equipo, base: u32, ajuste: impl FnOnce(&mut Equipo)) {
    ajuste(e);
    e.regs.e32(base + 0xb0, 0x0a11_fb89);
    e.regs.e32(base + 0xcc, 0x0a11_fb89);
    pausa_ms(1);
    e.regs.e32(base + 0xb8, 0x6200_0000);
    e.regs.e32(base + 0xd4, 0x6200_0000);
    pausa_ms(20);
}

/// Calibra los conversores de transmisión de una cadena. Devuelve lo que queda
/// de desfase.
fn dack_transmision(e: &mut Equipo, cadena: usize, ci: u32, cq: u32, escrito: u32) -> Result<(u32, u32), Fallo> {
    let base = [0x1800u32, 0x4100][cadena];
    let lectura = [0x2800u32, 0x4500][cadena];
    // Primera pasada: la máquina del chip con los valores de partida.
    e.regs.e32(base + 0x68, escrito);
    e.regs.e32(base + 0x0c, 0xdff0_0220);
    if cadena == 0 {
        e.regs.e32(base + 0x60, 0xf004_0ff0);
        e.regs.e32(0x1c38, u32::MAX);
    }
    e.regs.e32(base + 0x10, 0x02d5_08c5);
    e.regs.e32(0x09b4, 0xdb66_db00);
    for (d, v) in [(0xb0, 0x0a11_fb88u32), (0xbc, 0x0008_ff81), (0xc0, 0x0003_d208), (0xcc, 0x0a11_fb88), (0xd8, 0x0008_ff81), (0xdc, 0x0003_d208), (0xb8, 0x6000_0000)] {
        e.regs.e32(base + d, v);
    }
    pausa_ms(2);
    dack_disparar(e, base, |e| {
        e.regs.e32(base + 0xbc, 0x000a_ff8d);
        pausa_ms(2);
    });
    let pronto = e.regs.esperar32("la calibración de los conversores", 10_000, lectura + 0x08, 0x007f_ff80, 0xffff << 7).and_then(|()| {
        e.regs.esperar32("la calibración de los conversores", 10_000, lectura + 0x34, 0x007f_ff80, 0xffff << 7)
    });
    if let Err(f) = pronto {
        e.anotar(f.texto);
    }
    e.regs.e32(base + 0xb8, 0x0200_0000);
    pausa_ms(1);
    e.regs.e32(base + 0xbc, 0x0008_ff87);
    e.regs.e32(0x09b4, 0xdb6d_b600);
    e.regs.e32(base + 0x10, 0x02d5_08c5);
    e.regs.e32(base + 0xbc, 0x0008_ff87);
    e.regs.e32(base + 0x60, 0xf000_0000);

    // Medir con eso y calcular el código de cada conversor.
    for d in [0xbc, 0xd8] {
        campo(e, base + d, 0xf000_0000, 0);
    }
    campo(e, base + 0xc0, 0x0f, 8);
    campo(e, base + 0xdc, 0x0f, 8);
    e.regs.e32(0x1b00, 0x0000_0008);
    e.regs.e8(0x1bcc, 0x3f);
    e.regs.e32(base + 0x0c, 0xdff0_0220);
    e.regs.e32(base + 0x10, 0x02d5_08c5);
    e.regs.e32(0x1c3c, 0x0008_8103);
    let (mi, mq) = medir(e)?;
    let codigo = |v: u32| {
        let v = opuesto(v);
        if v < 0x300 { v * 2 * 6 / 5 + 0x80 } else { 0x7fu32.wrapping_sub((0x400 - v) * 2 * 6 / 5) }
    };
    let (ic, qc) = (codigo(mi), codigo(mq));

    // Segunda pasada con esos códigos.
    e.regs.e32(base + 0x0c, 0xdff0_0220);
    e.regs.e32(base + 0x10, 0x02d5_08c5);
    e.regs.e32(0x09b4, 0xdb66_db00);
    for (d, v) in [(0xb0, 0x0a11_fb88u32), (0xbc, 0xc008_ff81), (0xc0, 0x0003_d208)] {
        e.regs.e32(base + d, v);
    }
    campo(e, base + 0xbc, 0xf000_0000, ic & 0x0f);
    campo(e, base + 0xc0, 0x0f, (ic & 0xf0) >> 4);
    for (d, v) in [(0xcc, 0x0a11_fb88u32), (0xd8, 0xe008_ff81), (0xdc, 0x0003_d208)] {
        e.regs.e32(base + d, v);
    }
    campo(e, base + 0xd8, 0xf000_0000, qc & 0x0f);
    campo(e, base + 0xdc, 0x0f, (qc & 0xf0) >> 4);
    e.regs.e32(base + 0xb8, 0x6000_0000);
    pausa_ms(2);
    dack_disparar(e, base, |e| {
        campo(e, base + 0xbc, 0x0e, 6);
        pausa_ms(2);
    });
    let puesto = e
        .regs
        .esperar32("el vector de los conversores", 10_000, lectura + 0x24, 0x07f8_0000, (ic & 0xff) << 19)
        .and_then(|()| e.regs.esperar32("el vector de los conversores", 10_000, lectura + 0x50, 0x07f8_0000, (qc & 0xff) << 19));
    if let Err(f) = puesto {
        e.anotar(f.texto);
    }
    e.regs.e32(base + 0xb8, 0x0200_0000);
    pausa_ms(1);
    campo(e, base + 0xbc, 0x0e, 3);
    e.regs.e32(0x09b4, 0xdb6d_b600);
    e.regs.e32(base + 0x68, (ci.wrapping_add(0x10) & 0x3ff) | ((cq.wrapping_add(0x10) & 0x3ff) << 10));
    e.regs.e32(base + 0x10, 0x02d5_08c5);
    e.regs.e32(base + 0x60, 0xf000_0000);
    let (i, q) = medir(e)?;
    // Se descuenta el desplazamiento de 0x10 con que se midió.
    Ok((i.wrapping_sub(0x10) & 0x3ff, q.wrapping_sub(0x10) & 0x3ff))
}

// Lo que dejó la calibración de continua se guarda y se vuelve a escribir al
// encender de nuevo, que es mucho más rápido que repetirla.

/// Pasos de cada vector de los conversores de transmisión.
const PASOS_VECTOR: usize = 15;

#[derive(Clone, Copy)]
pub struct Continua {
    /// Los vectores I y Q de cada cadena.
    vectores: [[[u16; PASOS_VECTOR]; 2]; 2],
    /// Los códigos de los conversores, en el orden de `CODIGOS`.
    codigos: [u32; 8],
}

/// Dónde queda cada código: I y Q de la cadena A y después de la B.
const CODIGOS: [(u32, u32); 8] = [
    (0x18bc, 0xf000_0000),
    (0x18c0, 0x0f),
    (0x18d8, 0xf000_0000),
    (0x18dc, 0x0f),
    (0x41bc, 0xf000_0000),
    (0x41c0, 0x0f),
    (0x41d8, 0xf000_0000),
    (0x41dc, 0x0f),
];

/// Los registros de reloj que cambian al guardar y al reponer.
const RELOJ: [u32; 3] = [0x1860, 0x4160, 0x09b4];

/// Por cadena: base de escritura y de lectura.
const CONVERSORES: [(u32, u32); 2] = [(0x1800, 0x2800), (0x4100, 0x4500)];

fn guardar_continua(e: &mut Equipo, caminos: usize) -> Result<Continua, Fallo> {
    let reloj = RELOJ.map(|d| (d, e.regs.l32(d)));
    e.regs.e32(0x09b4, 0xdb66_db00);
    let mut c = Continua { vectores: [[[0; PASOS_VECTOR]; 2]; 2], codigos: [0; 8] };
    for (cadena, &(escritura, lectura)) in CONVERSORES.iter().enumerate().take(caminos) {
        campo(e, escritura + 0x30, 1 << 30, 0);
        campo(e, escritura + 0x60, 0xfc00_0000, 0x3c);
        for q in 0..2u32 {
            for (paso, v) in c.vectores[cadena][q as usize].iter_mut().enumerate() {
                campo(e, escritura + 0xb0 + 0x1c * q, 0xf000_0000, paso as u32);
                *v = e.regs.campo32(lectura + 0x10 + 0x2c * q, 0x07fc_0000) as u16;
            }
        }
    }
    for (v, &(registro, mascara)) in c.codigos.iter_mut().zip(&CODIGOS) {
        *v = e.regs.campo32(registro, mascara);
    }
    for &(escritura, _) in CONVERSORES.iter().take(caminos) {
        campo(e, escritura + 0x30, 1 << 30, 1);
    }
    for (d, v) in reloj {
        e.regs.e32(d, v);
    }
    e.regs.comprobar("guardar la calibración de los conversores")?;
    Ok(c)
}

/// Deja los conversores listos para recibir lo guardado.
fn preparar_reposicion(e: &mut Equipo, c: &Continua) {
    e.regs.e32(0x09b4, 0xdb66_db00);
    for d in [0x18b0, 0x18cc, 0x41b0, 0x41cc] {
        campo(e, d, 1 << 27, 0);
    }
    for (base, _) in CONVERSORES {
        aplicar(e, &[(base + 0x30, 1 << 30, 0), (base + 0x60, 0xfc00_0000, 0x3c), (base + 0xb4, 1, 1), (base + 0xd0, 1, 1)]);
    }
    for (cadena, (base, _)) in CONVERSORES.into_iter().enumerate() {
        aplicar(
            e,
            &[
                (base + 0xb0, 0x0f00, 0),
                (base + 0xc0, 1 << 14, 0),
                (base + 0xcc, 0x0f00, 0),
                (base + 0xdc, 1 << 14, 0),
                (base + 0xb0, 1, 0),
                (base + 0xcc, 1, 0),
                (base + 0xb0, 1, 1),
                (base + 0xcc, 1, 1),
            ],
        );
        // Los códigos van entre medias, los de las dos cadenas juntos.
        if cadena == 0 {
            for d in [0x18bc, 0x18d8, 0x41bc, 0x41d8] {
                e.regs.poner32(d, 1 << 19);
            }
            for (&v, (registro, mascara)) in c.codigos.iter().zip(CODIGOS) {
                campo(e, registro, mascara, v);
            }
            for d in [0x18c0, 0x18dc, 0x41c0, 0x41dc] {
                campo(e, d, 0x0003_8000, 7);
            }
        }
        aplicar(e, &[(base + 0xb8, 0x0600_0000, 1), (base + 0xd4, 0x0600_0000, 1)]);
    }
}

/// Hace que el chip tome los vectores y los escribe uno por uno.
fn reponer_vector(e: &mut Equipo, escritura: u32, lectura: u32, vector: &[u16; PASOS_VECTOR]) -> Result<(), Fallo> {
    let listo = (0..=100).any(|_| {
        campo(e, escritura + 0x08, 0x0600_0000, 0);
        campo(e, escritura + 0x08, 0x0600_0000, 2);
        e.regs.l32(lectura) & 0x0f == 6
    });
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "los conversores no admiten el vector guardado"));
    }
    for (paso, &v) in vector.iter().enumerate() {
        campo(e, escritura + 0x04, 1 << 2, 0);
        campo(e, escritura + 0x04, 0x0ff8, u32::from(v));
        campo(e, escritura, 0xf000_0000, paso as u32);
        campo(e, escritura + 0x04, 1 << 2, 1);
    }
    campo(e, escritura + 0x04, 1 << 2, 0);
    Ok(())
}

fn reponer_vectores(e: &mut Equipo, caminos: usize, c: &Continua) -> Result<(), Fallo> {
    for d in [0x2808, 0x2834, 0x4508, 0x4534] {
        e.regs.esperar32("los conversores", 10_000, d, 0x007f_ff80, 0xffff << 7)?;
    }
    for (cadena, &(base, lectura)) in CONVERSORES.iter().enumerate().take(caminos) {
        let [i, q] = &c.vectores[cadena];
        let (ei, eq) = (base + 0xb0, base + 0xb0 + 0x1c);
        reponer_vector(e, ei, lectura + 0x08, i)?;
        reponer_vector(e, eq, lectura + 0x08 + 0x2c, q)?;
        campo(e, ei + 0x08, 0x0600_0000, 0);
        campo(e, eq + 0x08, 0x0600_0000, 0);
        campo(e, ei + 0x04, 1, 0);
        campo(e, eq + 0x04, 1, 0);
    }
    Ok(())
}

/// Vuelve a escribir lo guardado. Ante un error hay que calibrar de nuevo.
fn reponer_continua(e: &mut Equipo, caminos: usize, c: &Continua) -> Result<(), Fallo> {
    let reloj = RELOJ.map(|d| (d, e.regs.l32(d)));
    preparar_reposicion(e, c);
    let r = reponer_vectores(e, caminos, c);
    for (base, _) in CONVERSORES {
        campo(e, base + 0x30, 1 << 30, 1);
    }
    for (d, v) in &reloj[..2] {
        e.regs.e32(*d, *v);
    }
    if r.is_ok() {
        for d in [0x18b0, 0x18cc, 0x41b0, 0x41cc] {
            campo(e, d, 1 << 27, 1);
        }
    }
    e.regs.e32(reloj[2].0, reloj[2].1);
    r.and_then(|()| e.regs.comprobar("reponer la calibración de los conversores"))
}

fn dack(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    if let Some(c) = r.continua {
        match reponer_continua(e, r.caminos, &c) {
            Ok(()) => return Ok(()),
            Err(f) => e.anotar(f.texto),
        }
    }
    let resguardo = DACK_RESGUARDO.map(|d| (d, e.regs.l32(d)));
    let rf = [leer_rf(e, 0, 0x8f, RF_TODO), leer_rf(e, 1, 0x8f, RF_TODO)];
    for (registro, mascara, valor) in [(0x1d58, 0x0ff8, 0x1ff), (0x1a00, 0x03, 2), (0x1a14, 0x300, 3)] {
        campo(e, registro, mascara, valor);
    }
    e.regs.e32(0x1d70, 0x7e7e_7e7e);
    campo(e, 0x180c, 0x03, 0);
    campo(e, 0x410c, 0x03, 0);
    for v in [0x0000_0008u32, 0x0000_000a] {
        e.regs.e32(0x1b00, v);
        e.regs.e8(0x1bcc, 0x3f);
    }
    campo(e, 0x1e24, 1 << 31, 0);
    campo(e, 0x1e28, 0x0f, 3);
    let mut resultado: Result<(), Fallo> = Ok(());
    for cadena in 0..r.caminos {
        resultado = resultado.and_then(|()| {
            let (ci, cq, escrito) = dack_recepcion(e, cadena)?;
            for _ in 0..10 {
                let (i, q) = dack_transmision(e, cadena, ci, cq, escrito)?;
                if magnitud(i) < 5 && magnitud(q) < 5 {
                    break;
                }
            }
            let base = [0x1800u32, 0x4100][cadena];
            e.regs.e32(base + 0x68, 0);
            e.regs.e32(base + 0x10, 0x02d5_08c4);
            campo(e, base + 0xbc, 0x01, 0);
            campo(e, base + 0x30, 1 << 30, 1);
            Ok(())
        });
    }
    e.regs.e32(0x1b00, 0x0000_0008);
    campo(e, 0x4130, 1 << 30, 1);
    e.regs.e8(0x1bcc, 0);
    e.regs.e32(0x1b00, 0x0000_000a);
    e.regs.e8(0x1bcc, 0);
    for (d, v) in resguardo {
        e.regs.e32(d, v);
    }
    for (cadena, v) in rf.into_iter().enumerate().take(r.caminos) {
        escribir_rf(e, cadena, 0x8f, RF_TODO, v);
    }
    resultado?;
    e.regs.comprobar("calibrar los conversores")?;
    r.continua = guardar_continua(e, r.caminos).ok();
    Ok(())
}

/// Un byte de la memoria física de fábrica, donde están los recortes.
fn efuse_fisica(e: &mut Equipo, dir: u32) -> Result<u8, Fallo> {
    campo(e, 0x0030, 0x0003_ff00, dir);
    e.regs.quitar32(0x0030, EFUSE_LISTO);
    e.regs.esperar32("leer un recorte de fábrica", 100_000, 0x0030, EFUSE_LISTO, EFUSE_LISTO)?;
    Ok(e.regs.l32(0x0030) as u8)
}

/// Los ajustes finos que la fábrica midió en este chip: temperatura, ganancia y
/// polarización del amplificador.
fn recortes(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    let caminos = r.caminos.min(2);
    for (cadena, dir) in [0x1ef, 0x1b0].into_iter().enumerate().take(caminos) {
        let v = efuse_fisica(e, dir)?;
        if v == 0xff {
            break;
        }
        escribir_rf(e, cadena, 0x43, 0xf0000, u32::from(((v >> 1) & 7) | ((v & 1) << 3)));
    }
    let mut ganancia = [[0u8; 8]; 2];
    let mut hay = false;
    for (i, dir) in [0x1d4, 0x1ee, 0x1d2].into_iter().enumerate() {
        let v = efuse_fisica(e, dir)?;
        if v != 0xff {
            hay = true;
            ganancia[0][i] = v & 0x0f;
            ganancia[1][i] = v >> 4;
        }
    }
    let en_5 = [[0x1ec, 0x1e8, 0x1e4, 0x1e0, 0x1dc], [0x1eb, 0x1e7, 0x1e3, 0x1df, 0x1db]];
    for (cadena, fila) in en_5.iter().enumerate().take(caminos) {
        for (i, &dir) in fila.iter().enumerate() {
            let v = efuse_fisica(e, dir)?;
            if v != 0xff {
                hay = true;
                ganancia[cadena][3 + i] = v & 0x1f;
            }
        }
    }
    if hay {
        // Entrada de la tabla de ganancia → cuál de los ocho recortes lleva.
        const CUAL: [usize; 15] = [0, 1, 2, 2, 3, 4, 5, 6, 7, 3, 4, 5, 6, 7, 7];
        for (cadena, g) in ganancia.iter().enumerate().take(caminos) {
            escribir_rf(e, cadena, 0xee, 1 << 19, 1);
            for (entrada, &i) in CUAL.iter().enumerate() {
                escribir_rf(e, cadena, 0x33, RF_TODO, entrada as u32);
                escribir_rf(e, cadena, 0x3f, RF_TODO, u32::from(g[i]));
            }
            escribir_rf(e, cadena, 0xee, 1 << 19, 0);
        }
    }
    campo(e, 0x0a70, 0x03ff, 0x03ff);
    for (cadena, dir) in [0x1d6, 0x1d5].into_iter().enumerate().take(caminos) {
        let v = efuse_fisica(e, dir)?;
        if v == 0xff {
            return e.regs.comprobar("aplicar los recortes de fábrica");
        }
        escribir_rf(e, cadena, 0x60, 0xf000, u32::from(v & 0x0f));
    }
    for (cadena, dir) in [0x1d8, 0x1d7].into_iter().enumerate().take(caminos) {
        let v = efuse_fisica(e, dir)?;
        escribir_rf(e, cadena, 0x60, 0xf0000, u32::from(v & 0x0f));
    }
    e.regs.comprobar("aplicar los recortes de fábrica")
}

pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    e.regs.poner8(0x0002, 0x03);
    e.regs.poner8(0x001f, 0x07);
    e.regs.poner32(0x00ec, 7 << 24);
    campo(e, 0x0a70, 0x03ff, 0x03ff);
    inicio_de_tablas(e, true);
    phy::tablas(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x7f);
    campo(e, 0x1040, 0x00ff_fc00, cristal | (cristal << 7));
    inicio_de_tablas(e, false);
    antenas(e, r);
    e.regs.comprobar("preparar la banda base")?;
    dack(e, r)?;
    pausa_ms(1);
    // Si el multiplicador de la radio sigue ocupado, se vuelve a arrancar.
    if leer_rf(e, 0, 0xb8, 0x8000) == 1 {
        for (d, v) in [(0xb8, 0xc4440), (0xba, 0x6840d), (0xb8, 0x80440)] {
            escribir_rf(e, 0, d, RF_TODO, v);
        }
        pausa_ms(1);
    }
    recortes(e, r)
}

fn banda_base(e: &mut Equipo, s: &Sintonia) {
    let c = s.central;
    if !s.g5 {
        e.regs.quitar32(0x1a14, 0x300);
        e.regs.poner32(0x1a9c, 1 << 20);
        e.regs.quitar32(0x0454, 0x80);
        e.regs.quitar32(0x1a80, 1 << 18);
        campo(e, 0x1c80, 0x3f00_0000, 0x0f);
        if s.ancho == 0 {
            aplicar(e, &[(0x18ac, 0xf000, 5), (0x41ac, 0xf000, 5), (0x18ac, 0x1f0, 6), (0x41ac, 0x1f0, 6)]);
        } else if s.ancho == 1 {
            aplicar(e, &[(0x18ac, 0xf000, 4), (0x41ac, 0xf000, 4), (0x18ac, 0x1f0, 0), (0x41ac, 0x1f0, 0)]);
        }
        campo(e, 0x0c30, 0x0fff, match c {
            13 | 14 => 0x969,
            11 | 12 => 0x96a,
            _ => 0x9aa,
        });
        // El filtro de transmisión CCK: el canal 14 tiene el suyo.
        let v: [u32; 8] = if c == 14 {
            [0x3da0, 0x4962_c931, 0x6aa3, 0xaa7b, 0xf3d7, 0, 0xff01_2455, 0xffff]
        } else {
            [0x5284, 0x3e18_fec8, 0x0a88, 0xacc4, 0xc8b2, 0x00fa_f0de, 0x0012_2344, 0x0fff_ffff]
        };
        let donde: [(u32, u32); 8] = [
            (0x1a20, 0xffff_0000),
            (0x1a24, u32::MAX),
            (0x1a28, 0xffff),
            (0x1a98, 0xffff_0000),
            (0x1a9c, 0xffff),
            (0x1aa0, u32::MAX),
            (0x1aac, u32::MAX),
            (0x1ab0, u32::MAX),
        ];
        for ((registro, mascara), valor) in donde.into_iter().zip(v) {
            campo(e, registro, mascara, valor);
        }
        campo(e, 0x0808, 0x70, if c == 13 { 3 } else { 1 });
    } else {
        e.regs.poner32(0x1a80, 1 << 18);
        e.regs.poner32(0x0454, 0x80);
        e.regs.poner32(0x1a14, 0x300);
        e.regs.quitar32(0x1a9c, 1 << 20);
        campo(e, 0x1c80, 0x3f00_0000, 0x22);
        campo(e, 0x0808, 0x70, 3);
        let grupo = match c {
            0..=64 => 1,
            65..=144 => 2,
            _ => 3,
        };
        campo(e, 0x18ac, 0x1f0, grupo);
        campo(e, 0x41ac, 0x1f0, grupo);
        campo(e, 0x0c30, 0x0fff, match c {
            0..=51 => 0x494,
            52..=55 => 0x493,
            56..=111 => 0x453,
            112..=119 => 0x452,
            120..=172 => 0x412,
            _ => 0x411,
        });
    }
    let idx = u32::from(s.sub);
    match s.ancho {
        0 => aplicar(
            e,
            &[
                (0x0810, 0x3ff0, 0x19b),
                (0x09b0, 0x0f, 0),
                (0x09b0, 0xffc0, 0),
                (0x09b4, 0x700, 7),
                (0x09b4, 0x0070_0000, 6),
                (0x1abc, 1 << 30, 0),
                (0x088c, 0xf000, 1),
                (0x0cbc, 1 << 21, 0),
            ],
        ),
        1 => aplicar(
            e,
            &[
                (0x1a00, 0x10, u32::from(s.sub == SUB_ARRIBA)),
                (0x09b0, 0x0f, 5),
                (0x09b0, 0xc0, 0),
                (0x09b0, 0xff00, idx | (idx << 4)),
                (0x1abc, 1 << 30, 1),
                (0x088c, 0xf000, 1),
                (0x0cbc, 1 << 21, 1),
            ],
        ),
        _ => aplicar(
            e,
            &[
                (0x09b0, 0x0f, 0x0a),
                (0x09b0, 0xc0, 0),
                (0x09b0, 0xff00, idx | (idx << 4)),
                (0x088c, 0xf000, 6),
                (0x0cbc, 1 << 21, 1),
            ],
        ),
    }
}

/// Para o suelta la interfaz serie de la radio.
fn tres_hilos(e: &mut Equipo, activa: bool) {
    campo(e, 0x1c90, 1 << 8, u32::from(activa));
    if activa {
        campo(e, 0x1830, 1 << 29, 1);
        campo(e, 0x4130, 1 << 29, 1);
    }
}

fn radio(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    let mut r18 = leer_rf(e, 0, 0x18, RF_TODO) & !(0x10300 | 0xff | 0x60000 | 0xc00);
    r18 |= if s.g5 { 0x10100 } else { 0 };
    r18 |= u32::from(c);
    if c >= 149 {
        r18 |= 0x40000;
    } else if c >= 100 {
        r18 |= 0x20000;
    }
    let (bits, banda_rx) = match s.ancho {
        1 => (0x800, 0x10),
        2 => (0x400, 0x08),
        _ => (0xc00, 0x18),
    };
    r18 |= bits;
    tres_hilos(e, false);
    for cadena in 0..r.caminos.min(2) {
        escribir_rf(e, cadena, 0xee, 0x04, 1);
        escribir_rf(e, cadena, 0x33, 0x1f, 0x12);
        escribir_rf(e, cadena, 0x3f, RF_TODO, banda_rx);
        escribir_rf(e, cadena, 0xee, 0x04, 0);
    }
    for cadena in 0..r.caminos.min(2) {
        escribir_rf(e, cadena, 0x18, RF_TODO, r18);
    }
    tres_hilos(e, true);
}

pub fn sintonizar(e: &mut Equipo, r: &Radio, s: &Sintonia) -> Result<(), Fallo> {
    banda_base(e, s);
    canal::del_mac(e, s)?;
    radio(e, r, s);
    sacudir_ganancia(e);
    e.regs.comprobar("sintonizar el canal")
}

/// El chip guarda una referencia por cadena (11 Mb/s y MCS7) y, por cada cuatro
/// tasas, la diferencia con ella, común a las dos cadenas.
pub fn poner_potencias(e: &mut Equipo, indices: &[&[u8]; 2], caminos: usize) {
    let en = |c: usize, t: u32| indices[c].get(t as usize).copied().unwrap_or(0);
    for cadena in 0..caminos.min(2) {
        campo(e, 0x1c90, 1 << 15, 0);
        campo(e, [0x18a0, 0x41a0][cadena], 0x007f_0000, u32::from(en(cadena, 3)));
        campo(e, 0x1c90, 1 << 15, 0);
        campo(e, [0x18e8, 0x41e8][cadena], 0x0001_fc00, u32::from(en(cadena, 19)));
    }
    for grupo in [0u32, 4, 8, 12, 16, 20, 24, 44, 48, 52, 56, 60] {
        let mut palabra = 0u32;
        for i in 0..4 {
            let t = grupo + i;
            let referencia = if t <= 3 { 3 } else { 19 };
            let da = i16::from(en(0, t)) - i16::from(en(0, referencia));
            let db = if caminos > 1 { i16::from(en(1, t)) - i16::from(en(1, referencia)) } else { da };
            palabra |= (da.min(db) as u32 & 0x7f) << (8 * i);
        }
        campo(e, 0x1c90, 1 << 15, 0);
        e.regs.e32(0x3a00 + grupo, palabra);
    }
}

/// Equilibrio I/Q por el firmware.
/// Calibra el canal puesto: la ganancia de transmisión (GAPK), el equilibrio
/// I/Q (lo hace el firmware) y la predistorsión (DPK). El fallo de una no deja
/// sin hacer las otras.
pub fn calibrar(e: &mut Equipo, c: &mut Correcciones, tipo_seguimiento: u8) -> Result<(), Fallo> {
    tx8822c::ahorro_de_calibracion(e, false);
    let ganancia = tx8822c::antes_de_iq(e, c, tipo_seguimiento);
    let equilibrio = equilibrio_iq(e);
    let predistorsion = tx8822c::despues_de_iq(e, c);
    tx8822c::ahorro_de_calibracion(e, true);
    ganancia.and(equilibrio).and(predistorsion)
}

fn equilibrio_iq(e: &mut Equipo) -> Result<(), Fallo> {
    ordenes::calibrar_iq(e, true, false)?;
    let listo = espera::hasta(300_000, || e.regs.l8(0x2d9c) == 0xaa);
    e.regs.e8(0x1b10, 0);
    e.regs.comprobar("calibrar el equilibrio I/Q")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no terminó la calibración I/Q"));
    }
    Ok(())
}
