//! Estado de la tubería gráfica de RDNA, con el lugar que cada registro tiene en
//! su generación.

use alloc::vec::Vec;

use super::super::estado::{SalidaColor, TODAS_LAS_ONDAS};
use super::super::pm4::{self, Ordenes, alta, baja};
use super::super::recursos::Zona;
use super::super::sombreadores::Programa;
use super::{POSICIONES, PRIMITIVAS, Rdna};
use crate::interfaz::{FormatoPixel, Superficie};
use crate::motor::paquetes;
use crate::motor::perfil::Gen;

const DESNORMALES: u32 = 0xc0 << 12;

/// Estado limpio de gráficos y de cómputo en el anillo de gráficos. `anillos` es
/// la memoria de los de atributos, posiciones y primitivas.
pub fn limpiar_graficos(o: &mut Ordenes, r: &Rdna, anillos: u64) {
    let (t, g) = (r.tabla, r.gen_);
    let l = &t.lugar;
    // Sin cargar ni guardar registros en memoria de sombra.
    o.paquete(pm4::CONTROL_CONTEXTO, &[1 << 31, 1 << 31]);
    if r.con_anillos() {
        poner_anillos(o, r, anillos);
    }
    paquetes::tomar_memoria(&mut o.palabras);

    for (primero, cuenta) in t.tramos {
        let valores: Vec<u32> = (*primero..primero + cuenta).map(|a| t.limpio(a)).collect();
        o.contexto(*primero, &valores);
    }
    // Con dos tuberías, la cerca del recorrido de casillas es menor.
    if r.medidas.tuberias == 2 {
        o.contexto(l.sc_modo1, &[t.limpio(l.sc_modo1) & !(7 << 4) | 2 << 4]);
    }
    if g < Gen::G11 {
        o.contexto(l.sc_lotes, &[t.limpio(l.sc_lotes) | (r.lineas() / 3 - 1)]);
    }
    if g != Gen::G12 && !r.cobertura_vieja() {
        const CODIGO_NUEVO: u32 = 1 << 28;
        o.contexto(l.sc_muestras, &[CODIGO_NUEVO]);
    }
    // Colores constantes sin comprimir, en los que lo hacen mal.
    if l.cb_dcc != 0 && r.gc <= (11, 5, 0) {
        o.contexto(l.cb_dcc, &[1 << 9]);
    }

    for (registro, indice, valor) in t.usuario {
        match indice {
            0 => o.usuario(*registro, &[*valor]),
            _ => o.usuario_indice(*registro, *indice, *valor),
        }
    }
    let (ondas, unidades) = r.reserva_tardia();
    if l.ge_atributos != 0 {
        // Con reserva tardía, un cuarto de la caché de parámetros de sobra.
        let sobra = if ondas > 0 { r.lineas() / 4 } else { 0 };
        o.usuario(l.ge_atributos, &[if sobra > 0 { 1 | (sobra - 1) << 1 } else { 0 }]);
    }

    for (registro, valores) in t.sombreado {
        o.sombreado(*registro, valores);
    }
    // Los píxeles, en tantas unidades como tiene el arreglo que menos tiene.
    const TODAS: u32 = 0xffff;
    let de_pixeles = r.unidades_de_pixeles() & TODAS;
    o.sombreado(
        l.ps_recursos3,
        &[match g {
            Gen::G12 => TODAS,
            Gen::G11 => de_pixeles | TODAS_LAS_ONDAS | 1 << 22,
            _ => de_pixeles | TODAS_LAS_ONDAS,
        }],
    );
    o.sombreado(l.ps_recursos4, &[pixeles4(r, 0)]);
    o.sombreado(l.gs_recursos3, &[if g == Gen::G12 { 0xffff_fdfd } else { unidades | TODAS_LAS_ONDAS }]);
    o.sombreado(l.gs_recursos4, &[vertices4(r, 0)]);
    registros_computo(o, r);

    if r.con_anillos() {
        // Qué RB cuentan los píxeles que pasan la prueba.
        const CONTAR: u32 = 56 | 1 << 8;
        const CADA_16_BYTES: u32 = 2 << 9;
        let salidas = 1u64.checked_shl(r.medidas.salidas).map_or(u64::MAX, |v| v - 1);
        o.paquete(pm4::EVENTO, &[CONTAR, CADA_16_BYTES | (salidas << 11) as u32, (salidas >> 21) as u32]);
    }
}

/// Los anillos se cambian con la tubería vacía: se espera a que termine lo
/// anterior, también en el procesador que adelanta órdenes.
fn poner_anillos(o: &mut Ordenes, r: &Rdna, direccion: u64) {
    let l = &r.tabla.lugar;
    const FIN_DE_TUBERIA: u32 = 40 | 5 << 8;
    const CON_CUENTA: u32 = 1 << 31;
    o.paquete(pm4::SOLTAR_MEMORIA, &[FIN_DE_TUBERIA | CON_CUENTA, 0, 0, 0, 0, 0, 0]);
    const ESPERAR_EN_PFP: u32 = 5 << 11 | 1 << 17;
    o.paquete(pm4::TOMAR_MEMORIA, &[ESPERAR_EN_PFP, u32::MAX, 0x01ff_ffff, 0, 0, CON_CUENTA, 0]);

    let tramo = |a: u64| (a >> 16) as u32;
    const EN_L1: u32 = 1 << 17;
    o.usuario(l.anillo_atributos, &[0x1235_5123, 0x1544d, tramo(direccion), (tramo(r.por_motor()) - 1) | EN_L1]);
    if r.gen_ == Gen::G12 {
        let (posiciones, primitivas, _) = r.lugares();
        // Todo el aparato lo ve; se guarda en caché al escribir y se descarta al leer.
        const CACHES: u32 = 2 << 16 | 3 << 18 | 3 << 21 | 1 << 26 | 1 << 27;
        o.usuario(
            l.anillo_posiciones,
            &[tramo(direccion + posiciones), POSICIONES, tramo(direccion + primitivas), PRIMITIVAS | CACHES],
        );
    }
}

fn registros_computo(o: &mut Ordenes, r: &Rdna) {
    for (registro, valores) in r.tabla.computo {
        o.sombreado(*registro, valores);
    }
}

/// Estado limpio en un anillo de cómputo.
pub fn limpiar_computo(o: &mut Ordenes, r: &Rdna) {
    paquetes::tomar_memoria(&mut o.palabras);
    registros_computo(o, r);
}

/// Las etapas terminan; la valla del anillo vacía color, profundidad y cachés.
pub fn cerrar_graficos(o: &mut Ordenes) {
    o.paquete(pm4::EVENTO, &[pm4::EVENTO_FIN_COMPUTO | pm4::INDICE_ESPERA]);
    o.paquete(pm4::EVENTO, &[pm4::EVENTO_FIN_PIXELES | pm4::INDICE_ESPERA]);
    o.rellenar();
}

/// Superficie de color 0, lineal y sin comprimir.
pub fn destino(o: &mut Ordenes, r: &Rdna, s: &Superficie) {
    let (l, g) = (&r.tabla.lugar, r.gen_);
    let (lo, hi) = (baja(s.direccion >> 8), alta(s.direccion >> 8) & 0xff);
    const DATOS_8888: u32 = 10;
    const DATOS_2_10_10_10: u32 = 9;
    let (datos, sin_alfa) = match s.formato {
        FormatoPixel::Xrgb8888 => (DATOS_8888, 1),
        FormatoPixel::Argb8888 => (DATOS_8888, 0),
        FormatoPixel::Xrgb2101010 => (DATOS_2_10_10_10, 1),
    };
    const AZUL_ABAJO: u32 = 1 << 11;
    const LIMITAR_MEZCLA: u32 = 1 << 15;
    const FLOTANTE_SIMPLE: u32 = 1 << 17;
    const DOS_DIMENSIONES: u32 = 1 << 24;
    let formato = if g < Gen::G11 { datos << 2 } else { datos };
    // El ancho es el paso; lo que pase de la imagen lo quita el recorte.
    let (ancho, alto) = (s.paso / 4 - 1, s.alto - 1);
    o.contexto(l.cb_base, &[lo]);
    o.contexto(l.cb_base_alta, &[hi]);
    o.contexto(l.cb_info, &[formato | AZUL_ABAJO | LIMITAR_MEZCLA | FLOTANTE_SIMPLE]);
    o.contexto(l.cb_atributos, &[if g < Gen::G11 { sin_alfa << 17 } else { sin_alfa << 2 }]);
    o.contexto(l.cb_atributos2, &[if g == Gen::G12 { alto | ancho << 16 } else { alto | ancho << 14 }]);
    // CMASK alineada a las tuberías y nivel del recurso, solo en RDNA 1 y 2.
    let viejos = if g < Gen::G11 { 1 << 26 | 1 << 27 } else { 0 };
    o.contexto(l.cb_atributos3, &[DOS_DIMENSIONES | viejos]);
    if l.cb_cmask != 0 {
        // CMASK y FMASK sin uso: apuntan a la propia superficie.
        o.contexto(l.cb_cmask, &[lo]);
        o.contexto(l.cb_cmask_alta, &[hi]);
        o.contexto(l.cb_fmask, &[lo]);
        o.contexto(l.cb_fmask_alta, &[hi]);
    }
    if l.cb_dcc0 != 0 {
        const BLOQUES_DE_256: u32 = 1 << 2;
        const FRAGMENTOS_FIJOS: u32 = 1 << 28;
        o.contexto(l.cb_dcc0, &[BLOQUES_DE_256 | FRAGMENTOS_FIJOS]);
    }
    // En RDNA 4 la esquina es el último píxel, no el siguiente.
    let menos = u32::from(g == Gen::G12);
    o.contexto(l.sc_ventana_fin, &[(s.ancho - menos) | (s.alto - menos) << 16]);
}

/// Superficie de profundidad de 32 bits en coma flotante, en casillas de 64 KiB,
/// sin datos comprimidos.
pub fn profundidad(o: &mut Ordenes, r: &Rdna, zona: Zona, ancho: u32, alto: u32) {
    let (l, g) = (&r.tabla.lugar, r.gen_);
    const Z32_FLOTANTE: u32 = 3;
    const PRECISION_EN_UNO: u32 = 1 << 31;
    const ITERAR_256: u32 = 1 << 20;
    const SIN_CASILLAS_DE_PLANTILLA: u32 = 1 << 29;
    let (lo, hi) = (baja(zona.direccion >> 8), alta(zona.direccion >> 8) & 0xff);
    o.contexto(l.db_tamano, &[(ancho - 1) | (alto - 1) << 16]);
    if g == Gen::G12 {
        const CASILLAS_64K: u32 = 3;
        o.contexto(l.db_z_info, &[Z32_FLOTANTE | CASILLAS_64K << 4, SIN_CASILLAS_DE_PLANTILLA]);
        o.contexto(l.db_bases, &[lo, hi, lo, hi, lo, hi, lo, hi]);
        return;
    }
    const CASILLAS_64K_Z: u32 = 24;
    let iterar = if g == Gen::G11 { ITERAR_256 } else { 0 };
    o.contexto(l.db_z_info, &[Z32_FLOTANTE | CASILLAS_64K_Z << 4 | PRECISION_EN_UNO | iterar, iterar]);
    o.contexto(l.db_bases, &[lo; 4]);
    o.contexto(l.db_bases_altas, &[hi; 4]);
}

/// Lo que se adelanta de un programa al empezar cada onda, en líneas de 128
/// bytes (desde RDNA 3).
fn adelanto(r: &Rdna, largo: u32) -> u32 {
    match r.gen_ {
        Gen::G11 => largo.div_ceil(128).min(63),
        Gen::G12 => largo.div_ceil(128).min(255),
        _ => 0,
    }
}

fn vertices4(r: &Rdna, largo: u32) -> u32 {
    let (ondas, _) = r.reserva_tardia();
    let unidades = match r.gen_ {
        Gen::G12 => return 0x3ff | 1 << 11 | 127 << 16 | adelanto(r, largo) << 23,
        Gen::G11 => 1,
        _ => 0xffff,
    };
    unidades | ondas << 16 | adelanto(r, largo) << 23
}

fn pixeles4(r: &Rdna, largo: u32) -> u32 {
    let unidades = if r.gen_ == Gen::G12 { 0x3ff | 1 << 10 } else { r.unidades_de_pixeles() >> 16 };
    unidades | adelanto(r, largo) << 16
}

/// Primera palabra de recursos de un programa gráfico; los registros
/// vectoriales se cuentan de 8 en 8 en ondas de 32 y de 4 en 4 en las de 64.
fn recursos1(r: &Rdna, p: &Programa, grano: u32) -> u32 {
    const LIMITAR_A_UNO: u32 = 1 << 21;
    const MEMORIA_EN_ORDEN: u32 = 1 << 25;
    let viejos = if r.gen_ == Gen::G12 { 0 } else { LIMITAR_A_UNO | MEMORIA_EN_ORDEN };
    (u32::from(p.vectoriales).div_ceil(grano).max(1) - 1) | DESNORMALES | viejos
}

/// Lo mismo para uno de cómputo en ondas de 64.
pub fn recursos1_computo(r: &Rdna, vectoriales: u32) -> u32 {
    const LIMITAR_A_UNO: u32 = 1 << 21;
    const MEMORIA_EN_ORDEN: u32 = 1 << 30;
    let viejos = if r.gen_ == Gen::G12 { 0 } else { LIMITAR_A_UNO };
    (vectoriales.div_ceil(4).max(1) - 1) | DESNORMALES | viejos | MEMORIA_EN_ORDEN
}

/// Los dos programas de un dibujo, con su tabla.
pub fn programas(o: &mut Ordenes, r: &Rdna, v: &Programa, p: &Programa, tabla: u64) {
    /// Los dos primeros registros escalares: la dirección de la tabla.
    const DATOS_DE_USUARIO: u32 = 2 << 1;
    let l = &r.tabla.lugar;
    let datos = [baja(tabla), alta(tabla)];
    o.sombreado(l.es_codigo, &[baja(v.direccion >> 8)]);
    o.sombreado(l.es_codigo_alto, &[alta(v.direccion >> 8)]);
    o.sombreado(l.gs_recursos1, &[recursos1(r, v, 8), DATOS_DE_USUARIO]);
    o.sombreado(l.gs_recursos4, &[vertices4(r, v.largo)]);
    o.sombreado(l.gs_datos, &datos);
    o.sombreado(l.ps_codigo, &[baja(p.direccion >> 8), alta(p.direccion >> 8), recursos1(r, p, 4), DATOS_DE_USUARIO]);
    o.sombreado(l.ps_recursos4, &[pixeles4(r, p.largo)]);
    o.sombreado(l.ps_datos, &datos);

    let (salen, entran) = (u32::from(v.parametros).max(1) - 1, u32::from(p.parametros));
    if r.gen_ == Gen::G12 {
        o.sombreado(l.spi_salida, &[salen | entran << 11]);
    } else {
        o.contexto(l.spi_salida, &[salen << 1]);
        o.contexto(l.spi_control, &[entran]);
    }
    if entran > 0 {
        let entradas: Vec<u32> = (0..entran).collect();
        o.contexto(l.spi_entrada, &entradas);
    }
    o.contexto(l.spi_entradas, &[p.entradas, p.entradas]);
    const FLOTANTE_16: u32 = 4;
    // Sin profundidad propia; color en 16 bits de coma flotante.
    o.contexto(l.spi_formatos, &[0, FLOTANTE_16]);
}

/// Mezcla, profundidad y caras, con los campos que ya armó el dibujo.
pub fn salida(o: &mut Ordenes, r: &Rdna, s: &SalidaColor) {
    let l = &r.tabla.lugar;
    o.contexto(l.cb_mezcla, &[s.mezcla]);
    o.contexto(l.cb_mascaras, &[s.mascara, 0xf]);
    o.contexto(l.cb_control, &[s.control_color]);
    o.contexto(l.db_control, &[s.profundidad]);
    const RITMO_FIJO: u32 = 1 << 25 | 2 << 26;
    let ritmo = if s.mezcla != 0 && s.mascara != 0 && r.mezcla_con_choque() { RITMO_FIJO } else { 0 };
    o.contexto(l.db_sombreador, &[s.control_sombreador | ritmo]);
    o.contexto(l.su_modo, &[s.caras]);
}

/// Escalas y desplazamientos de la ventana, sus límites de profundidad y la
/// banda de guarda.
pub fn ventana(o: &mut Ordenes, r: &Rdna, escalas: [u32; 6], z: [u32; 2], banda: [u32; 4]) {
    let l = &r.tabla.lugar;
    o.contexto(l.cl_ventana, &escalas);
    if r.gen_ == Gen::G12 {
        o.contexto(l.cl_ventana + escalas.len() as u32, &z);
    }
    o.contexto(l.cl_banda, &banda);
}

/// Recorte de un dibujo: esquina, ancho y alto, todo dentro del destino.
pub fn recorte(o: &mut Ordenes, r: &Rdna, x: u32, y: u32, ancho: u32, alto: u32) {
    const SIN_DESPLAZAR: u32 = 1 << 31;
    let (marca, menos) = if r.gen_ == Gen::G12 { (0, 1) } else { (SIN_DESPLAZAR, 0) };
    o.contexto(r.tabla.lugar.sc_recorte, &[x | y << 16 | marca, (x + ancho - menos) | (y + alto - menos) << 16]);
}
