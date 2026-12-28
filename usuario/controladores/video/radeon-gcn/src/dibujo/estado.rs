//! El estado de la tubería gráfica de GCN 1 a 4. Cada trabajo parte del estado
//! limpio (`CLEAR_STATE`, que pone el anillo antes de correr las órdenes), así
//! que aquí va solo lo que el dibujo necesita distinto. Direcciones y campos:
//! `gfx_6_0_d.h`, `gfx_7_0_d.h`, `gfx_8_0_d.h` y sus `sh_mask`.

use alloc::vec::Vec;

use controlador::familias::video::cuadro::{Comparacion, Descarte, Llamada, Mezcla, Programa, Rectangulo, Ventana};
use controlador::familias::video::{FormatoPixel, Superficie};

use super::recursos::{DATOS_2_10_10_10, DATOS_8888, MODO_LINEAL};
use super::sombreadores;
use crate::chip::{Chip, Familia};
use crate::fabrica_datos;
use crate::pm4::{self, poner};

// Contexto.
const DB_RENDER_OVERRIDE: u32 = 0xa003;
const DB_HTILE_DATA_BASE: u32 = 0xa005;
const DB_DEPTH_VIEW: u32 = 0xa002;
const DB_DEPTH_INFO: u32 = 0xa00f;
const PA_SC_SCREEN_SCISSOR_TL: u32 = 0xa00c;
const PA_SC_WINDOW_OFFSET: u32 = 0xa080;
const CB_TARGET_MASK: u32 = 0xa08e;
const PA_SC_GENERIC_SCISSOR_TL: u32 = 0xa090;
const PA_SC_VPORT_SCISSOR_0_TL: u32 = 0xa094;
const PA_SC_VPORT_ZMIN_0: u32 = 0xa0b4;
const VGT_MAX_VTX_INDX: u32 = 0xa100;
const PA_CL_VPORT_XSCALE: u32 = 0xa10f;
const SPI_PS_INPUT_CNTL_0: u32 = 0xa191;
const SPI_VS_OUT_CONFIG: u32 = 0xa1b1;
const SPI_PS_INPUT_ENA: u32 = 0xa1b3;
const SPI_PS_IN_CONTROL: u32 = 0xa1b6;
const SPI_SHADER_POS_FORMAT: u32 = 0xa1c3;
const SPI_SHADER_Z_FORMAT: u32 = 0xa1c4;
const CB_BLEND0_CONTROL: u32 = 0xa1e0;
const DB_DEPTH_CONTROL: u32 = 0xa200;
const CB_COLOR_CONTROL: u32 = 0xa202;
const DB_SHADER_CONTROL: u32 = 0xa203;
const PA_CL_CLIP_CNTL: u32 = 0xa204;
const PA_SU_SC_MODE_CNTL: u32 = 0xa205;
const PA_CL_VTE_CNTL: u32 = 0xa206;
const PA_SC_MODE_CNTL_0: u32 = 0xa292;
const IA_MULTI_VGT_PARAM: u32 = 0xa2aa;
const PA_SU_VTX_CNTL: u32 = 0xa2f9;
const CB_COLOR0_BASE: u32 = 0xa318;
const CB_COLOR0_DCC_CONTROL: u32 = 0xa31e;
const CB_COLOR0_CMASK: u32 = 0xa31f;
const CB_COLOR0_DCC_BASE: u32 = 0xa325;
// Sombreadores.
const SPI_SHADER_PGM_RSRC3_PS: u32 = 0x2c07;
const SPI_SHADER_PGM_LO_PS: u32 = 0x2c08;
const SPI_SHADER_USER_DATA_PS_0: u32 = 0x2c0c;
const SPI_SHADER_PGM_RSRC3_VS: u32 = 0x2c46;
const SPI_SHADER_LATE_ALLOC_VS: u32 = 0x2c47;
const SPI_SHADER_PGM_LO_VS: u32 = 0x2c48;
const SPI_SHADER_USER_DATA_VS_0: u32 = 0x2c4c;
// Tipo de primitiva: de configuración en Southern Islands y de usuario después.
const VGT_PRIMITIVE_TYPE_SI: u32 = 0x2256;
const VGT_PRIMITIVE_TYPE: u32 = 0xc242;
const LISTA_TRIANGULOS: u32 = 4;

/// Sucesos de `EVENT_WRITE`: que terminen los píxeles y que las cachés de color y
/// profundidad bajen.
const FIN_DE_PIXELES: u32 = 0x10 | 4 << 8;
const VACIAR_COLOR_Z: u32 = 0x16;

/// El modo de la profundidad (1D, micro-mosaico de profundidad) en la tabla de
/// modos: 4 en Southern Islands y 5 después.
fn modo_de_profundidad(familia: Familia) -> usize {
    if familia == Familia::Si { 4 } else { 5 }
}

fn contexto(v: &mut Vec<u32>, registro: u32, valores: &[u32]) {
    v.push(pm4::paquete(pm4::PONER_CONTEXTO, valores.len() + 1));
    v.push(registro - pm4::BASE_DE_CONTEXTO);
    v.extend_from_slice(valores);
}

fn sombreador(v: &mut Vec<u32>, registro: u32, valores: &[u32]) {
    v.push(pm4::paquete(pm4::PONER_SOMBREADOR, valores.len() + 1));
    v.push(registro - pm4::BASE_DE_SOMBREADOR);
    v.extend_from_slice(valores);
}

/// Lo que vale para todo el cuadro.
pub fn empezar(v: &mut Vec<u32>, chip: Chip) {
    let familia = chip.familia();
    poner(v, pm4::SUCESO, &[VACIAR_COLOR_Z]);
    // Recorte con profundidad de 0 a w y atributos lineales; escala y
    // desplazamiento en los tres ejes con w en el vértice.
    contexto(v, PA_CL_CLIP_CNTL, &[1 << 19 | 1 << 24]);
    contexto(v, PA_CL_VTE_CNTL, &[0x3f | 1 << 10]);
    // Las ventanas recortan.
    contexto(v, PA_SC_MODE_CNTL_0, &[1 << 1]);
    contexto(v, PA_SC_WINDOW_OFFSET, &[0]);
    contexto(v, VGT_MAX_VTX_INDX, &[u32::MAX, 0, 0]);
    // Sin compresión de profundidad jerárquica.
    contexto(v, DB_RENDER_OVERRIDE, &[2 | 2 << 2 | 2 << 4]);
    // Grupos de 128 primitivas; cambio de motor al fin del paquete.
    let mut grupos = 127 | 1 << 17;
    if familia != Familia::Si {
        grupos |= 1 << 20;
    }
    if familia == Familia::Vi {
        grupos |= 2 << 28;
    }
    contexto(v, IA_MULTI_VGT_PARAM, &[grupos]);
    if familia == Familia::Si {
        poner(v, pm4::PONER_CONFIGURACION, &[VGT_PRIMITIVE_TYPE_SI - pm4::BASE_DE_CONFIGURACION, LISTA_TRIANGULOS]);
    } else {
        poner(v, pm4::PONER_DE_USUARIO, &[VGT_PRIMITIVE_TYPE - pm4::BASE_DE_USUARIO, LISTA_TRIANGULOS]);
        // Todas las unidades de cómputo, sin límite de ondas ni reserva tardía.
        const TODAS: u32 = 0xffff | 0x3f << 16;
        sombreador(v, SPI_SHADER_PGM_RSRC3_PS, &[TODAS]);
        sombreador(v, SPI_SHADER_PGM_RSRC3_VS, &[TODAS]);
        sombreador(v, SPI_SHADER_LATE_ALLOC_VS, &[0]);
    }
    poner(v, pm4::INSTANCIAS, &[1]);
}

/// La superficie de color 0, lineal.
pub fn destino(v: &mut Vec<u32>, familia: Familia, s: &Superficie) {
    let (datos, sin_alfa) = match s.formato {
        FormatoPixel::Xrgb8888 => (DATOS_8888, 1),
        FormatoPixel::Argb8888 => (DATOS_8888, 0),
        FormatoPixel::Xrgb2101010 => (DATOS_2_10_10_10, 1),
    };
    let base = (s.direccion >> 8) as u32;
    let paso = s.paso / 4;
    let casillas = (u64::from(paso) * u64::from(s.alto)).div_ceil(64).saturating_sub(1) as u32;
    let mut paso_en_casillas = paso / 8 - 1;
    if familia != Familia::Si {
        // El paso de la FMASK que no hay.
        paso_en_casillas |= paso_en_casillas << 20;
    }
    // Formato, orden azul primero, mezcla limitada y coma flotante simple.
    let formato = datos << 2 | 1 << 11 | 1 << 15 | 1 << 17;
    let atributos = MODO_LINEAL | MODO_LINEAL << 5 | sin_alfa << 17;
    contexto(v, CB_COLOR0_BASE, &[base, paso_en_casillas, casillas, 0, formato, atributos]);
    // CMASK y FMASK sin uso: apuntan a la propia superficie.
    contexto(v, CB_COLOR0_CMASK, &[base, 0, base, casillas]);
    if familia == Familia::Vi {
        contexto(v, CB_COLOR0_DCC_CONTROL, &[0]);
        contexto(v, CB_COLOR0_DCC_BASE, &[0]);
    }
    let esquina = s.ancho | s.alto << 16;
    contexto(v, PA_SC_SCREEN_SCISSOR_TL, &[0, esquina]);
    contexto(v, PA_SC_GENERIC_SCISSOR_TL, &[1 << 31, esquina]);
}

/// Bytes de la profundidad de una superficie: casillas de 8×8 sin comprimir.
pub fn largo_profundidad(ancho: u32, alto: u32) -> u64 {
    u64::from(ancho.next_multiple_of(8)) * u64::from(alto.next_multiple_of(8)) * 4
}

/// Superficie de profundidad de 32 bits en coma flotante, en mosaico 1D (el motor
/// no acepta profundidad lineal) y sin datos comprimidos.
pub fn profundidad(v: &mut Vec<u32>, chip: Chip, direccion: u64, ancho: u32, alto: u32) {
    const Z32_FLOTANTE: u32 = 3;
    /// Más precisión cerca del uno, que es el valor con que se suele limpiar.
    const PRECISION_EN_UNO: u32 = 1 << 31;
    let familia = chip.familia();
    let (paso, filas) = (ancho.next_multiple_of(8), alto.next_multiple_of(8));
    let modo = modo_de_profundidad(familia);
    let mosaico = fabrica_datos::mosaico(chip).modos.get(modo).copied().unwrap_or(0);
    let (informacion, z) = if familia == Familia::Si {
        (0, Z32_FLOTANTE | (modo as u32) << 20 | PRECISION_EN_UNO)
    } else {
        // Sea Islands en adelante copia la forma del mosaico a los registros.
        let forma = (mosaico >> 2 & 0xf) << 4 | (mosaico >> 6 & 0x1f) << 8;
        (forma, Z32_FLOTANTE | (mosaico >> 11 & 7) << 13 | PRECISION_EN_UNO)
    };
    let base = (direccion >> 8) as u32;
    let tamano = (paso / 8 - 1) | (filas / 8 - 1) << 11;
    let casillas = (u64::from(paso) * u64::from(filas) / 64).saturating_sub(1) as u32;
    contexto(v, DB_DEPTH_VIEW, &[0]);
    contexto(v, DB_HTILE_DATA_BASE, &[0]);
    // Información, Z, plantilla, bases de lectura y de escritura, y tamaños.
    contexto(v, DB_DEPTH_INFO, &[informacion, z, 0, base, base, base, base, tamano, casillas]);
}

/// Mezcla, profundidad y caras.
pub fn salida(v: &mut Vec<u32>, chip: Chip, d: &Llamada, descarta: bool) {
    const CERO: u32 = 0;
    const UNO: u32 = 1;
    const ALFA: u32 = 4;
    const UNO_MENOS_ALFA: u32 = 5;
    let mezcla = |color: (u32, u32), alfa: (u32, u32)| {
        color.0 | color.1 << 8 | alfa.0 << 16 | alfa.1 << 24 | 1 << 29 | 1 << 30
    };
    let m = match d.mezcla {
        Mezcla::Ninguna => CERO,
        Mezcla::Premultiplicada => mezcla((UNO, UNO_MENOS_ALFA), (UNO, UNO_MENOS_ALFA)),
        Mezcla::Recta => mezcla((ALFA, UNO_MENOS_ALFA), (UNO, UNO_MENOS_ALFA)),
        Mezcla::Suma => mezcla((UNO, UNO), (UNO, UNO)),
    };
    contexto(v, CB_BLEND0_CONTROL, &[m]);
    contexto(v, CB_TARGET_MASK, &[if d.escribir_color { 0xf } else { 0 }, 0xf]);
    // Modo normal y copia como operación lógica. Stoney va sin cuadros dobles.
    let dobles = u32::from(chip == Chip::Stoney);
    contexto(v, CB_COLOR_CONTROL, &[1 << 4 | 0xcc << 16 | dobles]);
    // Escribir sin prueba también exige la prueba encendida: pasa siempre.
    let z = if d.prueba.is_some() || d.escribir_z {
        1 << 1 | u32::from(d.escribir_z) << 2 | (d.prueba.unwrap_or(Comparacion::Siempre) as u32) << 4
    } else {
        0
    };
    contexto(v, DB_DEPTH_CONTROL, &[z]);
    // Z temprana y luego tardía; descarte; y sin cuadros dobles en Stoney.
    contexto(v, DB_SHADER_CONTROL, &[1 << 4 | u32::from(descarta) << 6 | dobles << 15]);
    let caras = match d.descarte {
        Descarte::Ninguno => 0,
        Descarte::Frontales => 1,
        Descarte::Traseras => 2,
    };
    // Frontal: sentido del reloj. Los dos lados se rellenan como triángulos.
    contexto(v, PA_SU_SC_MODE_CNTL, &[caras | 1 << 2 | 2 << 5 | 2 << 8]);
}

pub fn programas(vec: &mut Vec<u32>, v: &Programa, p: &Programa, tabla: u64) {
    /// Los dos primeros registros escalares: la dirección de la tabla.
    const DATOS_DE_USUARIO: u32 = 2 << 1;
    let codigo = |q: &Programa| {
        [(q.direccion >> 8) as u32, (q.direccion >> 40) as u32, sombreadores::recursos1(q), DATOS_DE_USUARIO]
    };
    let datos = [tabla as u32, (tabla >> 32) as u32];
    sombreador(vec, SPI_SHADER_PGM_LO_VS, &codigo(v));
    sombreador(vec, SPI_SHADER_USER_DATA_VS_0, &datos);
    sombreador(vec, SPI_SHADER_PGM_LO_PS, &codigo(p));
    sombreador(vec, SPI_SHADER_USER_DATA_PS_0, &datos);

    contexto(vec, SPI_VS_OUT_CONFIG, &[u32::from(v.parametros).saturating_sub(1) << 1]);
    // Una posición de cuatro componentes.
    contexto(vec, SPI_SHADER_POS_FORMAT, &[4]);
    if p.parametros > 0 {
        let entradas: Vec<u32> = (0..u32::from(p.parametros)).collect();
        contexto(vec, SPI_PS_INPUT_CNTL_0, &entradas);
    }
    contexto(vec, SPI_PS_INPUT_ENA, &[p.entradas, p.entradas]);
    contexto(vec, SPI_PS_IN_CONTROL, &[u32::from(p.parametros)]);
    // Sin profundidad propia; color en 16 bits de coma flotante.
    contexto(vec, SPI_SHADER_Z_FORMAT, &[0, 4]);
}

pub fn ventana(v: &mut Vec<u32>, w: Ventana) {
    let (sx, sy) = (w.ancho / 2.0, w.alto / 2.0);
    let (tx, ty) = (w.x + sx, w.y + sy);
    contexto(v, PA_CL_VPORT_XSCALE, &[sx, tx, sy, ty, w.z_lejos - w.z_cerca, w.z_cerca].map(f32::to_bits));
    contexto(v, PA_SC_VPORT_ZMIN_0, &[0f32.to_bits(), 1f32.to_bits()]);
    // Banda de guarda: hasta dónde se pinta fuera de la ventana sin partir el
    // triángulo, dentro de los 16 bits que tiene una posición con signo.
    const POSICION_MAXIMA: f32 = 32767.0;
    let banda = |t: f32, s: f32| {
        let t = if t < 0.0 { -t } else { t };
        (POSICION_MAXIMA - t) / s
    };
    // Centro de píxel en el medio, redondeo al par, 8 bits de fracción.
    let vertice = 1 | 2 << 1 | 5 << 3;
    contexto(v, PA_SU_VTX_CNTL, &[vertice, banda(ty, sy).to_bits(), 1f32.to_bits(), banda(tx, sx).to_bits(), 1f32.to_bits()]);
}

pub fn recorte(v: &mut Vec<u32>, r: Rectangulo) {
    // Sin sumar el desplazamiento de la ventana.
    contexto(v, PA_SC_VPORT_SCISSOR_0_TL, &[r.x | r.y << 16 | 1 << 31, (r.x + r.ancho) | (r.y + r.alto) << 16]);
}

/// Lo último del cuadro: que terminen los píxeles y las cachés de color y
/// profundidad bajen a memoria. La valla del anillo hace el resto.
pub fn terminar(v: &mut Vec<u32>) {
    poner(v, pm4::SUCESO, &[FIN_DE_PIXELES]);
    poner(v, pm4::SUCESO, &[VACIAR_COLOR_Z]);
}
