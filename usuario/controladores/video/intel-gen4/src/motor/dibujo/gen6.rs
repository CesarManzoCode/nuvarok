//! El estado 3D de Sandy Bridge (gen 6). Los vértices pasan por el
//! sombreador, que lee la matriz por el puerto de datos (una superficie de
//! búfer en su tabla), y los píxeles van en SIMD8.

use alloc::vec::Vec;

use controlador::Fallo;

use super::Paquete;
use super::estado::*;

const PIPELINE_3D: u32 = 0x6904_0000;

/// El destino y las texturas.
fn superficie(h: &mut Hoja, i: &Imagen) -> Result<u32, Fallo> {
    h.poner(
        &[
            1 << 29 | i.formato << 18,
            i.direccion as u32,
            i.alto.saturating_sub(1) << 19 | i.ancho.saturating_sub(1) << 6,
            i.paso.saturating_sub(1) << 3,
            0,
            0,
        ],
        32,
    )
}

/// La marca de gen 6 antes de cambiar estado no canalizado.
fn previo(c: &mut Vec<u32>, borrador: u64) {
    pipe_control(c, 6, PARAR_Y_ESPERAR, 0);
    pipe_control(c, 6, ESCRIBIR_AL_TERMINAR, borrador);
}

pub fn emitir(c: &mut Vec<u32>, h: &mut Hoja, paquete: &Paquete, t: &Trabajo) -> Result<(), Fallo> {
    let base = h.direccion(0) as u32;
    let borrador = h.borrador();
    previo(c, borrador);
    c.push(PIPELINE_3D);
    c.extend_from_slice(&[0x790a_0001, 0, 0]);
    // Superficies, estado dinámico e instrucciones empiezan en la hoja.
    c.extend_from_slice(&[0x6101_0008, 1, base | 1, base | 1, 1, base | 1, 1, 0xffff_f001, 1, 1]);
    c.push(0x680b_0001);
    c.extend_from_slice(&[0x7805_0001, 64, 0]);
    c.extend_from_slice(&[0x790d_0001, 0, 0xae2a_e662]);
    c.extend_from_slice(&[0x7818_0000, 1]);
    c.extend_from_slice(&[0x7815_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7816_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7811_0005, 0, 0, 0, 1, 0x500, 0]);
    c.extend_from_slice(&[0x7817_0003, 0, 0, 0, 0]);
    profundidad(c, h, t)?;
    rectangulo(c, &t.destino);
    for (n, d) in t.dibujos.iter().enumerate() {
        if n > 0 {
            previo(c, borrador);
        }
        dibujo(c, h, paquete, t, d)?;
    }
    Ok(())
}

fn profundidad(c: &mut Vec<u32>, h: &mut Hoja, t: &Trabajo) -> Result<(), Fallo> {
    pipe_control(c, 6, PARAR_PROFUNDIDAD, 0);
    pipe_control(c, 6, VACIAR_PROFUNDIDAD, 0);
    pipe_control(c, 6, PARAR_PROFUNDIDAD, 0);
    previo(c, h.borrador());
    match t.profundidad {
        // D32_FLOAT, en mosaico Y.
        Some(d) => {
            let paso = t.destino.ancho.next_multiple_of(32).saturating_mul(4);
            let medidas = t.destino.alto.saturating_sub(1) << 19 | t.destino.ancho.saturating_sub(1) << 6;
            c.extend_from_slice(&[
                0x7905_0005,
                1 << 29 | 1 << 27 | 1 << 26 | 1 << 18 | paso.saturating_sub(1),
                d as u32,
                medidas,
                0,
                0,
                0,
            ]);
        }
        None => c.extend_from_slice(&[0x7905_0005, 7 << 29 | 1 << 18, 0, 0, 0, 0, 0]),
    }
    c.extend_from_slice(&[0x790e_0001, 0, 0]);
    c.extend_from_slice(&[0x790f_0001, 0, 0]);
    c.extend_from_slice(&[0x7910_0000, 0]);
    Ok(())
}

fn dibujo(c: &mut Vec<u32>, h: &mut Hoja, paquete: &Paquete, t: &Trabajo, d: &Dibujado) -> Result<(), Fallo> {
    let p = paquete.programa(d.programa)?;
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
    let sf = h.flotantes(&[v[0], v[1], v[2], v[3], v[4], v[5], 0.0, 0.0], 32)?;
    let clip = h.flotantes(&guarda(&d.encuadre), 32)?;
    let ccvp = h.flotantes(&limites_z(&d.encuadre), 32)?;
    let tijera = h.poner(&[d.recorte.y0 << 16 | d.recorte.x0, d.recorte.y1 << 16 | d.recorte.x1], 32)?;
    let muestreador = muestreador_6(d);
    let mut dos = [0u32; 8];
    for (i, v) in dos.iter_mut().enumerate() {
        *v = muestreador.get(i % 4).copied().unwrap_or(0);
    }
    let sam = h.poner(&dos, 32)?;

    let constantes = h.poner(&d.constantes, 32)?;
    // Una superficie de búfer con cinco registros de 16 bytes.
    let bufer = h.poner(
        &[4 << 29 | R32G32B32A32_FLOAT << 18, h.direccion(constantes) as u32, 4 << 6, 15 << 3, 0, 0],
        32,
    )?;
    let tabla_vs = h.poner(&[bufer], 32)?;
    let mut tabla = Vec::with_capacity(3);
    tabla.push(superficie(h, &t.destino)?);
    for i in &d.texturas {
        tabla.push(superficie(h, i)?);
    }
    let tabla_ps = h.poner(&tabla, 32)?;
    let (vertices, largo) = h.vertices(&d.vertices)?;

    c.extend_from_slice(&[0x780d_1c02, clip, sf, ccvp]);
    c.extend_from_slice(&[0x780e_0002, bs | 1, ds | 1, cc | 1]);
    c.extend_from_slice(&[0x7801_1102, tabla_vs, 0, tabla_ps]);
    c.extend_from_slice(&[0x7802_1102, 0, 0, sam]);
    c.extend_from_slice(&[0x780f_0000, tijera]);
    // `API Mode` D3D: z va de 0 a w.
    c.extend_from_slice(&[0x7812_0002, 1 << 10, 0x9c00_0026 | 1 << 30, 0x0003_ffe0]);
    c.extend_from_slice(&[
        0x7810_0004,
        p.vs,
        1 << 18,
        0,
        p.vs_datos << 20 | p.vs_lee << 11,
        23 << 25 | 1 << 10 | 1,
    ]);
    let atributos = d.atributos();
    let mut sfw = [0u32; 20];
    let fijas = [
        0x7813_0012,
        atributos << 22 | 1 << 21 | 1 << 20 | 1 << 11 | 1 << 4,
        1 << 10 | 1 << 1,
        d.descarte << 29 | 1 << 25 | 1 << 11,
        0x4c00_4808,
        0,
        0,
        0,
        0x0001_0000,
    ];
    for (a, b) in sfw.iter_mut().zip(fijas) {
        *a = b;
    }
    c.extend_from_slice(&sfw);
    c.extend_from_slice(&[
        0x7814_0007,
        p.ps,
        d.superficies() << 18,
        0,
        1 << 31 | p.ps_datos << 16,
        39 << 25 | 1 << 19 | 1 << 14 | 1,
        atributos << 20 | 1 << 10 | 1 << 9,
        p.ps,
        p.ps,
    ]);
    c.extend_from_slice(&[0x7808_0003, 40, vertices as u32, vertices.wrapping_add(largo).wrapping_sub(1) as u32, 0]);
    // Posición, color y coordenada (con 0 y 1 detrás).
    c.extend_from_slice(&[0x7809_0005, 1 << 25, 0x1111_0000, 1 << 25 | 16, 0x1111_0000]);
    c.extend_from_slice(&[1 << 25 | R32G32_FLOAT << 16 | 32, 0x1123_0000]);
    let mut aleatorio = 0;
    if let Some(i) = d.indices {
        let fin = i.direccion.wrapping_add(u64::from(d.cuenta) * u64::from(i.ancho)).wrapping_sub(1);
        c.extend_from_slice(&[0x780a_0001 | (i.ancho / 2) << 8, i.direccion as u32, fin as u32]);
        aleatorio = 1 << 15;
    }
    c.extend_from_slice(&[0x7b00_0004 | aleatorio | 4 << 10, d.cuenta, 0, 1, 0, 0]);
    Ok(())
}
