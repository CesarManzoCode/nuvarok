//! El estado 3D de Ivy Bridge, Valleyview y Haswell (gen 7 y 7.5). La matriz
//! va como constantes empujadas: Ivy Bridge las toma por el búfer 0 y Haswell
//! por el 3. La L3 se reparte antes, desde el anillo (`ordenes`).

use alloc::vec::Vec;

use controlador::Fallo;

use super::Paquete;
use super::estado::*;
use crate::chip::Plataforma;

const PIPELINE_3D: u32 = 0x6904_0000;
const INSTPM: u32 = 0x20c0;
/// Las direcciones de las constantes empujadas son absolutas (con máscara).
const CONSTANTES_ABSOLUTAS: u32 = 0x0040_0040;

fn superficie(h: &mut Hoja, plataforma: Plataforma, i: &Imagen) -> Result<u32, Fallo> {
    let canales = if es_haswell(plataforma) { CANALES } else { 0 };
    h.poner(
        &[
            1 << 29 | i.formato << 18,
            i.direccion as u32,
            i.alto.saturating_sub(1) << 16 | i.ancho.saturating_sub(1),
            i.paso.saturating_sub(1),
            0,
            0,
            0,
            canales,
        ],
        32,
    )
}

pub fn emitir(
    c: &mut Vec<u32>,
    h: &mut Hoja,
    plataforma: Plataforma,
    paquete: &Paquete,
    t: &Trabajo,
) -> Result<(), Fallo> {
    let base = h.direccion(0) as u32;
    let borrador = h.borrador();
    // Vaciar y parar antes de elegir la tubería; invalidar después.
    pipe_control(c, 7, 0x0010_1021, 0);
    pipe_control(c, 7, 0x0010_0c0e, 0);
    c.push(PIPELINE_3D);
    cargar(c, INSTPM, CONSTANTES_ABSOLUTAS);
    c.extend_from_slice(&[0x790a_0001, 0, 0, 0x7906_0000, 0]);
    // El espacio de constantes: 3 KiB por etapa y 4 para los píxeles.
    c.extend_from_slice(&[0x7912_0000, 3, 0x7913_0000, 3 << 16 | 3, 0x7914_0000, 6 << 16 | 3]);
    c.extend_from_slice(&[0x7915_0000, 9 << 16 | 3, 0x7916_0000, 12 << 16 | 4]);
    pipe_control(c, 7, 1 << 20 | ESCRIBIR_AL_TERMINAR, borrador);
    c.extend_from_slice(&[0x6101_0008, 1, base | 1, base | 1, 1, base | 1, 1, 0xffff_f001, 1, 1]);
    c.push(0x680b_0001);
    // Antes de tocar lo del sombreador de vértices.
    pipe_control(c, 7, PARAR_PROFUNDIDAD | ESCRIBIR_AL_TERMINAR, borrador);
    // 64 entradas de 64 bytes a partir de los 16 KiB; las demás etapas, sin.
    c.extend_from_slice(&[0x7830_0000, 2 << 25 | 64]);
    c.extend_from_slice(&[0x7831_0000, 2 << 25, 0x7832_0000, 2 << 25, 0x7833_0000, 2 << 25]);
    c.extend_from_slice(&[0x790d_0002, 0, 0x88, 0]);
    c.extend_from_slice(&[0x7818_0000, 1]);
    c.extend_from_slice(&[0x7817_0005, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x781e_0001, 0, 0]);
    c.extend_from_slice(&[0x7811_0005, 0, 0, 0, 0x401, 0x400, 0]);
    c.extend_from_slice(&[0x781b_0005, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x781c_0002, 0, 0, 0]);
    c.extend_from_slice(&[0x781d_0004, 0, 0, 0, 0, 0]);
    profundidad(c, t);
    rectangulo(c, &t.destino);
    for (n, d) in t.dibujos.iter().enumerate() {
        if n > 0 {
            pipe_control(c, 7, PARAR_Y_ESPERAR, 0);
            pipe_control(c, 7, PARAR_PROFUNDIDAD | ESCRIBIR_AL_TERMINAR, borrador);
        }
        dibujo(c, h, plataforma, paquete, t, d)?;
    }
    Ok(())
}

fn profundidad(c: &mut Vec<u32>, t: &Trabajo) {
    pipe_control(c, 7, PARAR_PROFUNDIDAD, 0);
    pipe_control(c, 7, VACIAR_PROFUNDIDAD, 0);
    pipe_control(c, 7, PARAR_PROFUNDIDAD, 0);
    match t.profundidad {
        Some(d) => {
            let paso = t.destino.ancho.next_multiple_of(32).saturating_mul(4);
            let medidas = t.destino.alto.saturating_sub(1) << 18 | t.destino.ancho.saturating_sub(1) << 4;
            c.extend_from_slice(&[
                0x7805_0005,
                1 << 29 | 1 << 28 | 1 << 18 | paso.saturating_sub(1),
                d as u32,
                medidas,
                0,
                0,
                0,
            ]);
        }
        None => c.extend_from_slice(&[0x7805_0005, 7 << 29 | 1 << 18, 0, 0, 0, 0, 0]),
    }
    c.extend_from_slice(&[0x7806_0001, 0, 0]);
    c.extend_from_slice(&[0x7807_0001, 0, 0]);
    c.extend_from_slice(&[0x7804_0001, 0, 0]);
}

fn dibujo(
    c: &mut Vec<u32>,
    h: &mut Hoja,
    plataforma: Plataforma,
    paquete: &Paquete,
    t: &Trabajo,
    d: &Dibujado,
) -> Result<(), Fallo> {
    let p = paquete.programa(d.programa)?;
    let haswell = es_haswell(plataforma);
    let mezcla = factores(d.mezcla);
    let (so, sd, ao, ad) = mezcla.unwrap_or(SIN_MEZCLA);
    let separado = u32::from(so != ao || sd != ad);
    let sin_color = if d.color { 0 } else { 0xf << 24 };
    let entrada = u32::from(mezcla.is_some()) << 31 | separado << 30 | ao << 20 | ad << 15 | so << 5 | sd;
    let bs = h.poner(&[entrada, 2 << 2 | 1 << 1 | 1 | sin_color], 64)?;
    let cc = h.poner(&[1, 0, 0, 0, 0, 0], 64)?;
    let prueba = d.profundidad.map_or(0, |(f, escribir)| 1 << 31 | f << 27 | u32::from(escribir) << 26);
    let ds = h.poner(&[0, 0, prueba], 64)?;
    let v = ventana(&d.encuadre);
    let g = guarda(&d.encuadre);
    let sfclip = h.flotantes(&[v[0], v[1], v[2], v[3], v[4], v[5], 0.0, 0.0, g[0], g[1], g[2], g[3], 0.0, 0.0, 0.0, 0.0], 64)?;
    let ccvp = h.flotantes(&limites_z(&d.encuadre), 32)?;
    let tijera = h.poner(&[d.recorte.y0 << 16 | d.recorte.x0, d.recorte.y1 << 16 | d.recorte.x1], 32)?;
    let muestreador = muestreador_7(d);
    let mut dos = [0u32; 8];
    for (i, v) in dos.iter_mut().enumerate() {
        *v = muestreador.get(i % 4).copied().unwrap_or(0);
    }
    let sam = h.poner(&dos, 32)?;
    let constantes = h.poner(&d.constantes, 32)?;
    let constantes = h.direccion(constantes) as u32;
    let mut tabla = Vec::with_capacity(3);
    tabla.push(superficie(h, plataforma, &t.destino)?);
    for i in &d.texturas {
        tabla.push(superficie(h, plataforma, i)?);
    }
    let tabla_ps = h.poner(&tabla, 32)?;
    let tabla_vs = h.poner(&[0], 32)?;
    let (vertices, largo) = h.vertices(&d.vertices)?;

    c.extend_from_slice(&[0x7823_0000, ccvp, 0x7821_0000, sfclip]);
    c.extend_from_slice(&[0x7824_0000, bs | 1, 0x780e_0000, cc | 1, 0x7825_0000, ds | 1]);
    // Tres registros de 32 bytes: la matriz y el tinte.
    if haswell {
        c.extend_from_slice(&[0x7815_0005, 0, 3 << 16, 0, 0, 0, constantes]);
    } else {
        c.extend_from_slice(&[0x7815_0005, 3, 0, constantes, 0, 0, 0]);
    }
    c.extend_from_slice(&[0x7826_0000, tabla_vs, 0x782a_0000, tabla_ps]);
    c.extend_from_slice(&[0x782b_0000, 0, 0x782f_0000, sam]);
    c.extend_from_slice(&[0x780f_0000, tijera]);
    let hilos_vs = if haswell { 63 << 23 } else { 35 << 25 };
    c.extend_from_slice(&[0x7810_0004, p.vs, 0, 0, p.vs_datos << 20 | p.vs_lee << 11, hilos_vs | 1 << 10 | 1]);
    // Recorte: estadísticas, descarte temprano, modo D3D (z de 0 a w).
    c.extend_from_slice(&[0x7812_0002, 1 << 18 | d.descarte << 16 | 1 << 10, 0x9c00_0026 | 1 << 30, 0x0003_ffe0]);
    let formato_z = if t.profundidad.is_some() { 1 << 12 } else { 0 };
    c.extend_from_slice(&[
        0x7813_0005,
        formato_z | 1 << 10 | 1 << 1,
        d.descarte << 29 | 1 << 25 | 1 << 11,
        0x4c00_4808,
        0,
        0,
        0,
    ]);
    c.extend_from_slice(&[0x7814_0001, 0xa000_0844, 0]);
    let mut sbe = [0u32; 14];
    let fijas = [0x781f_000c, d.atributos() << 22 | 1 << 21 | 1 << 20 | 1 << 11 | 1 << 4, 0x0001_0000];
    for (a, b) in sbe.iter_mut().zip(fijas) {
        *a = b;
    }
    c.extend_from_slice(&sbe);
    // Hilos de píxeles: Haswell los da con un bit menos y pide la máscara.
    let hilos_ps = if haswell { 101 << 23 | 1 << 12 } else { 47 << 24 };
    c.extend_from_slice(&[
        0x7820_0006,
        p.ps,
        d.superficies() << 18,
        0,
        hilos_ps | 1 << 10 | 1,
        p.ps_datos << 16,
        p.ps,
        p.ps,
    ]);
    let pitch = if plataforma == Plataforma::Valleyview || haswell || plataforma == Plataforma::IvyBridge {
        1 << 14 | 40
    } else {
        40
    };
    c.extend_from_slice(&[0x7808_0003, pitch, vertices as u32, vertices.wrapping_add(largo).wrapping_sub(1) as u32, 0]);
    c.extend_from_slice(&[0x7809_0005, 1 << 25, 0x1111_0000, 1 << 25 | 16, 0x1111_0000]);
    c.extend_from_slice(&[1 << 25 | R32G32_FLOAT << 16 | 32, 0x1123_0000]);
    let mut aleatorio = 0;
    if let Some(i) = d.indices {
        let fin = i.direccion.wrapping_add(u64::from(d.cuenta) * u64::from(i.ancho)).wrapping_sub(1);
        c.extend_from_slice(&[0x780a_0001 | (i.ancho / 2) << 8, i.direccion as u32, fin as u32]);
        aleatorio = 1 << 8;
    }
    if haswell {
        c.extend_from_slice(&[0x780c_0000, 0]);
    }
    c.extend_from_slice(&[0x7b00_0005, 4 | aleatorio, d.cuenta, 0, 1, 0, 0]);
    Ok(())
}
