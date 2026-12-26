//! Las órdenes de los DL-1x0 y DL-1x5: todo va por el punto bulk de salida y
//! empieza con 0xaf. Se escriben registros y líneas de píxeles de 16 bits
//! comprimidas por repetición; el aparato guarda la imagen.

use alloc::vec::Vec;

const INICIO: u8 = 0xaf;
const ESCRIBIR_REGISTRO: u8 = 0x20;
const COPIAR_16: u8 = 0x6a;
const COMPRIMIDO_16: u8 = 0x6b;

/// Píxeles que entran en una orden.
const PIXELES_POR_ORDEN: usize = 256;

pub const APAGADO: u8 = 0x07;
pub const VISIBLE: u8 = 0x00;

pub fn registro(d: &mut Vec<u8>, numero: u8, valor: u8) {
    d.extend_from_slice(&[INICIO, ESCRIBIR_REGISTRO, numero, valor]);
}

/// Dos registros seguidos, primero el byte alto.
fn doble(d: &mut Vec<u8>, numero: u8, valor: u16) {
    let [alto, bajo] = valor.to_be_bytes();
    registro(d, numero, alto);
    registro(d, numero + 1, bajo);
}

/// Los comparadores del aparato cuentan con un registro de desplazamiento
/// realimentado: se le da el estado al que llega desde 0xffff en `cuenta` pasos.
fn realimentado(cuenta: u16) -> u16 {
    let mut v: u16 = 0xffff;
    for _ in 0..cuenta {
        let bit = (v >> 15 ^ v >> 4 ^ v >> 2 ^ v >> 1) & 1;
        v = v << 1 | bit;
    }
    v
}

fn cuenta(d: &mut Vec<u8>, numero: u8, valor: u32) {
    doble(d, numero, realimentado(valor as u16));
}

/// Los tiempos de un modo. `h` y `v` son activos, comienzo y fin del pulso y
/// total; `reloj_khz` va en unidades de 5 kHz.
pub struct Tiempos {
    pub h: [u32; 4],
    pub v: [u32; 4],
    pub reloj_khz: u32,
}

/// Toda la orden para encender un modo de 16 bits con la imagen en cero.
pub fn modo(t: &Tiempos) -> Vec<u8> {
    let [ancho, h_inicio, h_fin, h_total] = t.h;
    let [alto, v_inicio, v_fin, v_total] = t.v;
    let mut d = Vec::new();
    // Se traba la carga de los registros de video.
    registro(&mut d, 0xff, 0x00);
    // 16 bits por píxel.
    registro(&mut d, 0x00, 0x00);
    // La imagen de 16 bits desde cero; la de los bits que sobran, detrás.
    for (numero, base) in [(0x20u8, 0u32), (0x26, 2 * ancho * alto)] {
        for (i, b) in (0u8..).zip(base.to_be_bytes().into_iter().skip(1)) {
            registro(&mut d, numero + i, b);
        }
    }
    let x = h_total - h_inicio;
    let y = v_total - v_inicio;
    cuenta(&mut d, 0x01, x);
    cuenta(&mut d, 0x03, x + ancho);
    cuenta(&mut d, 0x05, y);
    cuenta(&mut d, 0x07, y + alto);
    cuenta(&mut d, 0x09, h_total - 1);
    cuenta(&mut d, 0x0b, 1);
    cuenta(&mut d, 0x0d, h_fin - h_inicio + 1);
    doble(&mut d, 0x0f, ancho as u16);
    cuenta(&mut d, 0x11, v_total);
    cuenta(&mut d, 0x13, 0);
    cuenta(&mut d, 0x15, v_fin - v_inicio);
    doble(&mut d, 0x17, alto as u16);
    // El reloj va con el byte bajo primero.
    let [bajo, alto_reloj] = ((t.reloj_khz / 5) as u16).to_le_bytes();
    registro(&mut d, 0x1b, bajo);
    registro(&mut d, 0x1c, alto_reloj);
    registro(&mut d, 0x1f, VISIBLE);
    registro(&mut d, 0xff, 0xff);
    nada(&mut d);
    d
}

pub fn apagar() -> Vec<u8> {
    let mut d = Vec::new();
    registro(&mut d, 0xff, 0x00);
    registro(&mut d, 0x1f, APAGADO);
    registro(&mut d, 0xff, 0xff);
    nada(&mut d);
    d
}

/// Una copia de un píxel sobre sí mismo: empuja lo anterior.
fn nada(d: &mut Vec<u8>) {
    d.extend_from_slice(&[INICIO, COPIAR_16, 0, 0, 0, 1, 0, 0, 0]);
}

pub fn rgb565(p: u32) -> u16 {
    (((p >> 8) & 0xf800) | ((p >> 5) & 0x07e0) | ((p >> 3) & 0x001f)) as u16
}

/// Agrega las órdenes que dejan `puntos` desde el píxel `desde` de la imagen.
/// Cada orden: cabecera, dirección en bytes, cuántos píxeles (0 es 256) y
/// tramos de «cuántos sueltos, los sueltos, cuántas veces más el último».
pub fn linea(d: &mut Vec<u8>, desde: u32, puntos: &[u32]) {
    let mut direccion = desde * 2;
    let mut valores = [0u16; PIXELES_POR_ORDEN];
    for trozo in puntos.chunks(PIXELES_POR_ORDEN) {
        for (v, &p) in valores.iter_mut().zip(trozo) {
            *v = rgb565(p);
        }
        let n = trozo.len();
        let [_, a, b, c] = direccion.to_be_bytes();
        d.extend_from_slice(&[INICIO, COMPRIMIDO_16, a, b, c, n as u8]);
        let mut i = 0;
        while i < n {
            let hueco = d.len();
            d.push(0);
            let primero = i;
            loop {
                let actual = valores[i];
                d.extend_from_slice(&actual.to_be_bytes());
                let repetido = i;
                i += 1;
                while i < n && valores[i] == actual {
                    i += 1;
                }
                if i > repetido + 1 {
                    d[hueco] = (repetido - primero + 1) as u8;
                    d.push((i - repetido - 1) as u8);
                    break;
                }
                if i == n {
                    d[hueco] = (i - primero) as u8;
                    break;
                }
            }
        }
        direccion += n as u32 * 2;
    }
}
