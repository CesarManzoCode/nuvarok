//! El estado 3D de Broadwell y Cherryview (gen 8): direcciones de 64 bits,
//! tubería de píxeles repartida en más órdenes y sombreador de vértices en
//! SIMD8.

use alloc::vec::Vec;

use controlador::Fallo;

use super::Paquete;
use super::estado::*;

const PIPELINE_3D: u32 = 0x6904_0000;
const INSTPM: u32 = 0x20c0;
const CONSTANTES_ABSOLUTAS: u32 = 0x0040_0040;

fn superficie(h: &mut Hoja, i: &Imagen) -> Result<u32, Fallo> {
    let mut s = [0u32; 16];
    let fijas = [
        // 2D, lineal, con las alineaciones mínimas de gen 8 (4 y 4).
        1 << 29 | i.formato << 18 | 1 << 16 | 1 << 14,
        0,
        i.alto.saturating_sub(1) << 16 | i.ancho.saturating_sub(1),
        i.paso.saturating_sub(1),
        0,
        0,
        0,
        CANALES,
        i.direccion as u32,
        (i.direccion >> 32) as u32,
    ];
    for (a, b) in s.iter_mut().zip(fijas) {
        *a = b;
    }
    h.poner(&s, 64)
}

fn partes(v: u64) -> (u32, u32) {
    (v as u32, (v >> 32) as u32)
}

pub fn emitir(c: &mut Vec<u32>, h: &mut Hoja, paquete: &Paquete, t: &Trabajo) -> Result<(), Fallo> {
    let (bajo, alto) = partes(h.direccion(0));
    let borrador = h.borrador();
    pipe_control(c, 8, 0x0010_1021, 0);
    pipe_control(c, 8, 0x0010_0c0e, 0);
    c.push(PIPELINE_3D);
    // STATE_BASE_ADDRESS: superficies, estado dinámico e instrucciones en la
    // hoja; lo demás en 0, con sus tamaños al máximo.
    c.extend_from_slice(&[0x6101_000e, 1, 0, 0, bajo | 1, alto, bajo | 1, alto, 1, 0, bajo | 1, alto]);
    c.extend_from_slice(&[0xffff_f001, 0xffff_f001, 0xffff_f001, 0xffff_f001]);
    cargar(c, INSTPM, CONSTANTES_ABSOLUTAS);
    c.extend_from_slice(&[0x790a_0001, 0, 0, 0x7906_0000, 0]);
    c.extend_from_slice(&[0x791c_0007, 0, 0, 0, 0, 0xf1bf_173d, 0x53d9_7b95, 0xae2a_e662, 0x0088_44cc]);
    c.extend_from_slice(&[0x784c_0000, 0, 0x7852_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7912_0000, 6, 0x7913_0000, 6 << 16 | 6, 0x7914_0000, 12 << 16 | 6]);
    c.extend_from_slice(&[0x7915_0000, 18 << 16 | 6, 0x7916_0000, 24 << 16 | 8]);
    c.push(0x680b_0001);
    // 64 entradas de 64 bytes a partir de los 32 KiB; las demás etapas, sin.
    c.extend_from_slice(&[0x7830_0000, 4 << 25 | 64]);
    c.extend_from_slice(&[0x7831_0000, 4 << 25, 0x7832_0000, 4 << 25, 0x7833_0000, 4 << 25]);
    c.extend_from_slice(&[0x780d_0000, 0, 0x7818_0000, 1]);
    c.extend_from_slice(&[0x7817_0009, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x781e_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7811_0008, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x781b_0007, 0, 0, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x781c_0002, 0, 0, 0]);
    c.extend_from_slice(&[0x781d_0007, 0, 0, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x784b_0000, 4]);
    profundidad(c, t);
    rectangulo(c, &t.destino);
    for (n, d) in t.dibujos.iter().enumerate() {
        if n > 0 {
            pipe_control(c, 8, PARAR_Y_ESPERAR, 0);
            pipe_control(c, 8, PARAR_PROFUNDIDAD | ESCRIBIR_AL_TERMINAR, borrador);
        }
        dibujo(c, h, paquete, t, d)?;
    }
    Ok(())
}

fn profundidad(c: &mut Vec<u32>, t: &Trabajo) {
    pipe_control(c, 8, PARAR_PROFUNDIDAD, 0);
    pipe_control(c, 8, VACIAR_PROFUNDIDAD, 0);
    pipe_control(c, 8, PARAR_PROFUNDIDAD, 0);
    match t.profundidad {
        Some(d) => {
            let paso = t.destino.ancho.next_multiple_of(32).saturating_mul(4);
            let medidas = t.destino.alto.saturating_sub(1) << 18 | t.destino.ancho.saturating_sub(1) << 4;
            let filas = t.destino.alto.next_multiple_of(32) >> 2;
            let (bajo, alto) = partes(d);
            c.extend_from_slice(&[
                0x7805_0006,
                1 << 29 | 1 << 28 | 1 << 18 | paso.saturating_sub(1),
                bajo,
                alto,
                medidas,
                0,
                0,
                filas,
            ]);
        }
        None => c.extend_from_slice(&[0x7805_0006, 7 << 29 | 1 << 18, 0, 0, 0, 0, 0, 0]),
    }
    c.extend_from_slice(&[0x7806_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7807_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7804_0001, 0, 0]);
}

fn dibujo(c: &mut Vec<u32>, h: &mut Hoja, paquete: &Paquete, t: &Trabajo, d: &Dibujado) -> Result<(), Fallo> {
    let p = paquete.programa(d.programa)?;
    let mezcla = factores(d.mezcla);
    let activa = u32::from(mezcla.is_some());
    let (so, sd, ao, ad) = mezcla.unwrap_or(SIN_MEZCLA);
    let separado = u32::from(so != ao || sd != ad);
    let sin_color = if d.color { 0 } else { 0xf };
    let entrada = activa << 31 | so << 26 | sd << 21 | ao << 13 | ad << 8 | sin_color;
    let bs = h.poner(&[separado << 30, entrada, 2 << 2 | 1 << 1 | 1], 64)?;
    let cc = h.poner(&[1, 0, 0, 0, 0, 0], 64)?;
    let v = ventana(&d.encuadre);
    let g = guarda(&d.encuadre);
    let ancho = t.destino.ancho.saturating_sub(1) as f32;
    let alto = t.destino.alto.saturating_sub(1) as f32;
    let sfclip = h.flotantes(
        &[v[0], v[1], v[2], v[3], v[4], v[5], 0.0, 0.0, g[0], g[1], g[2], g[3], 0.0, ancho, 0.0, alto],
        64,
    )?;
    let ccvp = h.flotantes(&limites_z(&d.encuadre), 32)?;
    let tijera = h.poner(&[d.recorte.y0 << 16 | d.recorte.x0, d.recorte.y1 << 16 | d.recorte.x1], 32)?;
    let muestreador = muestreador_7(d);
    let mut dos = [0u32; 8];
    for (i, v) in dos.iter_mut().enumerate() {
        *v = muestreador.get(i % 4).copied().unwrap_or(0);
    }
    let sam = h.poner(&dos, 32)?;
    let constantes = h.poner(&d.constantes, 32)?;
    let (cbajo, calto) = partes(h.direccion(constantes));
    let mut tabla = Vec::with_capacity(3);
    tabla.push(superficie(h, &t.destino)?);
    for i in &d.texturas {
        tabla.push(superficie(h, i)?);
    }
    let tabla_ps = h.poner(&tabla, 32)?;
    let tabla_vs = h.poner(&[0], 32)?;
    let (vertices, largo) = h.vertices(&d.vertices)?;

    c.extend_from_slice(&[0x7823_0000, ccvp, 0x7821_0000, sfclip]);
    c.extend_from_slice(&[0x7824_0000, bs | 1, 0x780e_0000, cc | 1]);
    // Las constantes van en el búfer 3.
    c.extend_from_slice(&[0x7815_0009, 0, 3 << 16, 0, 0, 0, 0, 0, 0, cbajo, calto]);
    c.extend_from_slice(&[0x7826_0000, tabla_vs, 0x782a_0000, tabla_ps]);
    c.extend_from_slice(&[0x782b_0000, 0, 0x782f_0000, sam]);
    c.extend_from_slice(&[0x780f_0000, tijera]);
    c.extend_from_slice(&[
        0x7810_0007,
        p.vs,
        0,
        0,
        0,
        0,
        p.vs_datos << 20 | p.vs_lee << 11,
        63 << 23 | 1 << 10 | 1 << 2 | 1,
        0,
    ]);
    c.extend_from_slice(&[0x7812_0002, 1 << 18 | 1 << 17 | 1 << 10, 0x9400_0026 | 1 << 30, 0x0003_ffe0]);
    // Descarte, recorte en z y tijera; es frontal lo que gira como el reloj.
    c.extend_from_slice(&[0x7850_0003, d.descarte << 16 | 1 << 1 | 1, 0, 0, 0]);
    c.extend_from_slice(&[0x7813_0002, 1 << 10 | 1 << 1, 0, 0x4c00_4808]);
    c.extend_from_slice(&[0x7814_0000, 0x8000_0844]);
    let atributos = d.atributos();
    c.extend_from_slice(&[0x781f_0002, 0x3000_0000 | atributos << 22 | 1 << 21 | 1 << 11 | 1 << 5, 0, 0]);
    c.extend_from_slice(&[0x7851_0009, 0x0001_0000, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[
        0x7820_000a,
        p.ps,
        0,
        1 << 30 | d.superficies() << 18,
        0,
        0,
        62 << 23 | 1,
        p.ps_datos << 16,
        p.ps,
        0,
        p.ps,
        0,
    ]);
    c.extend_from_slice(&[0x784f_0000, 0x8000_0100]);
    c.extend_from_slice(&[
        0x784d_0000,
        1 << 30 | activa << 29 | ao << 24 | ad << 19 | so << 14 | sd << 9 | separado << 7,
    ]);
    let prueba = d.profundidad.map_or(0, |(f, escribir)| f << 5 | 1 << 1 | u32::from(escribir));
    c.extend_from_slice(&[0x784e_0001, prueba, 0]);
    let (vbajo, valto) = partes(vertices);
    c.extend_from_slice(&[0x7808_0003, 1 << 14 | 40, vbajo, valto, largo.min(u64::from(u32::MAX)) as u32]);
    c.extend_from_slice(&[0x7809_0005, 1 << 25, 0x1111_0000, 1 << 25 | 16, 0x1111_0000]);
    c.extend_from_slice(&[1 << 25 | R32G32_FLOAT << 16 | 32, 0x1123_0000]);
    for elemento in 0..3 {
        c.extend_from_slice(&[0x7849_0001, elemento, 0]);
    }
    c.extend_from_slice(&[0x784a_0000, 0, 0x780c_0000, 0]);
    let mut aleatorio = 0;
    if let Some(i) = d.indices {
        let (ibajo, ialto) = partes(i.direccion);
        let bytes = d.cuenta.saturating_mul(i.ancho);
        c.extend_from_slice(&[0x780a_0003, (i.ancho / 2) << 8, ibajo, ialto, bytes]);
        aleatorio = 1 << 8;
    }
    c.extend_from_slice(&[0x7b00_0005, 4 | aleatorio, d.cuenta, 0, 1, 0, 0]);
    Ok(())
}
