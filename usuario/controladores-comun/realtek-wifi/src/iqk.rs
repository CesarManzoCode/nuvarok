//! Lo que tiene en común la calibración I/Q de los Realtek con banda base
//! 802.11n (también el 8723D y el 8703B): guardar y reponer lo que la
//! calibración toca, juzgar cada medida, exigir que dos pasadas coincidan y
//! escribir la corrección. Cómo se emite el tono lo pone cada chip.

use crate::regs::{Camino, Regs};

/// El acceso a registros que necesita la calibración.
pub trait Banco {
    fn leer8(&mut self, d: u32) -> u8;
    fn leer32(&mut self, d: u32) -> u32;
    fn escribir8(&mut self, d: u32, v: u8);
    fn escribir32(&mut self, d: u32, v: u32);

    /// Cambia los bits de `mascara` por los de `valor`, ya en su sitio.
    fn fundir(&mut self, d: u32, mascara: u32, valor: u32) {
        let v = self.leer32(d);
        self.escribir32(d, (v & !mascara) | (valor & mascara));
    }
}

impl<T: Camino + ?Sized> Banco for Regs<T> {
    fn leer8(&mut self, d: u32) -> u8 {
        self.l8(d)
    }

    fn leer32(&mut self, d: u32) -> u32 {
        self.l32(d)
    }

    fn escribir8(&mut self, d: u32, v: u8) {
        self.e8(d, v);
    }

    fn escribir32(&mut self, d: u32, v: u32) {
        self.e32(d, v);
    }
}

/// Los registros de los conversores (ADDA) que se fuerzan encendidos.
pub const ADDA: [u32; 16] = [
    0x085c, 0x0e6c, 0x0e70, 0x0e74, 0x0e78, 0x0e7c, 0x0e80, 0x0e84, 0x0e88, 0x0e8c, 0x0ed0, 0x0ed4, 0x0ed8, 0x0edc,
    0x0ee0, 0x0eec,
];
/// Pausa de envío y las dos configuraciones de baliza.
const MAC8: [u32; 3] = [0x0522, 0x0550, 0x0551];
const MAC32: u32 = 0x0040;
const BB: [u32; 8] = [0x0c04, 0x0c08, 0x0874, 0x0b68, 0x0b6c, 0x0870, 0x0860, 0x0864];

/// El estado anterior a la calibración.
pub struct Guardado {
    adda: [u32; 16],
    pub mac8: [u8; 3],
    pub mac32: u32,
    bb: [u32; 8],
    /// El noveno registro de banda base cambia según el chip.
    ultimo: (u32, u32),
}

impl Guardado {
    pub fn tomar<B: Banco + ?Sized>(b: &mut B, ultimo: u32) -> Guardado {
        let mut adda = [0; 16];
        for (v, d) in adda.iter_mut().zip(ADDA) {
            *v = b.leer32(d);
        }
        let mut mac8 = [0; 3];
        for (v, d) in mac8.iter_mut().zip(MAC8) {
            *v = b.leer8(d);
        }
        let mac32 = b.leer32(MAC32);
        let mut bb = [0; 8];
        for (v, d) in bb.iter_mut().zip(BB) {
            *v = b.leer32(d);
        }
        let ultimo = (ultimo, b.leer32(ultimo));
        Guardado { adda, mac8, mac32, bb, ultimo }
    }

    pub fn reponer<B: Banco + ?Sized>(&self, b: &mut B) {
        for (v, d) in self.adda.iter().zip(ADDA) {
            b.escribir32(d, *v);
        }
        for (v, d) in self.mac8.iter().zip(MAC8) {
            b.escribir8(d, *v);
        }
        b.escribir32(MAC32, self.mac32);
        for (v, d) in self.bb.iter().zip(BB) {
            b.escribir32(d, *v);
        }
        b.escribir32(self.ultimo.0, self.ultimo.1);
    }
}

/// El dato de 10 bits que la banda base deja en los bits 16 a 25.
pub fn campo_medida(v: u32) -> u32 {
    (v >> 16) & 0x3ff
}

/// Valores de 10 bits con signo.
pub fn con_signo(v: u32) -> i32 {
    ((v << 22) as i32) >> 22
}

/// Un tono de envío salió bien si no hay marca de fallo ni valores de relleno.
pub fn envio_bien(eac: u32, marca: u32, antes: u32, despues: u32) -> bool {
    eac & marca == 0 && campo_medida(antes) != 0x142 && campo_medida(despues) != 0x42
}

pub fn recepcion_bien(eac: u32, marca: u32, antes: u32, despues: u32) -> bool {
    eac & marca == 0 && campo_medida(antes) != 0x132 && campo_medida(despues) != 0x36
}

/// Lo que mide cada pasada: envío y recepción de A, y envío y recepción de B.
pub type Medida = [u32; 8];

/// Cuánto pueden diferir dos medidas para darse por iguales.
const TOLERANCIA: i32 = 5;

/// Si dos pasadas coinciden en sus `n` valores (4 con un camino, 8 con dos).
/// Lo que coincida de forma parcial se guarda en `resto`, que sirve de último
/// recurso. `con_fase` compara con signo los términos de fase y agrupa por
/// pares (I, Q) en vez de por camino.
pub fn coinciden(a: &Medida, b: &Medida, resto: &mut Medida, n: usize, con_fase: bool) -> bool {
    let n = n.min(8);
    let mut distintos = 0u32;
    let mut sustituto: [Option<&Medida>; 2] = [None, None];
    for i in 0..n {
        let valor = |m: &Medida| if con_fase && i & 1 == 1 { con_signo(m[i]) } else { m[i] as i32 };
        if valor(a).saturating_sub(valor(b)).saturating_abs() <= TOLERANCIA {
            continue;
        }
        if (i == 2 || i == 6) && distintos == 0 {
            if a[i].wrapping_add(a[i + 1]) == 0 {
                sustituto[i / 4] = Some(b);
            } else if b[i].wrapping_add(b[i + 1]) == 0 {
                sustituto[i / 4] = Some(a);
            } else {
                distintos |= 1 << i;
            }
        } else {
            distintos |= 1 << i;
        }
    }
    if distintos == 0 {
        for (k, s) in sustituto.iter().enumerate() {
            if let Some(s) = s {
                for j in k * 4..k * 4 + 2 {
                    resto[j] = s[j];
                }
                return false;
            }
        }
        return true;
    }
    let paso = if con_fase { 2 } else { 4 };
    for desde in (0..n).step_by(paso) {
        let mascara = ((1u32 << paso) - 1) << desde;
        if distintos & mascara == 0 {
            resto[desde..desde + paso].copy_from_slice(&a[desde..desde + paso]);
        }
    }
    false
}

/// Hace hasta tres pasadas y devuelve la primera medida que otra confirme o,
/// en su defecto, lo que haya coincidido en parte. `None` si nada coincidió.
pub fn elegir<F>(mut resto: Medida, n: usize, con_fase: bool, mut pasada: F) -> Option<Medida>
where
    F: FnMut(usize, &mut Medida),
{
    let mut m = [[0u32; 8]; 3];
    for t in 0..3 {
        pasada(t, &mut m[t]);
        if t == 1 && coinciden(&m[0], &m[1], &mut resto, n, con_fase) {
            return Some(m[0]);
        }
    }
    if coinciden(&m[0], &m[2], &mut resto, n, con_fase) {
        return Some(m[0]);
    }
    if coinciden(&m[1], &m[2], &mut resto, n, con_fase) {
        return Some(m[1]);
    }
    resto.iter().any(|&v| v != 0).then_some(resto)
}

/// Corrige el término `valor` (10 bits con signo) con la ganancia que ya había:
/// devuelve el resultado y el bit de medio paso que la banda base guarda aparte.
pub fn escalar(valor: u32, anterior: u32) -> (u32, bool) {
    let producto = (con_signo(valor) as u32).wrapping_mul(anterior);
    ((producto >> 8) & 0x3ff, (producto >> 7) & 1 != 0)
}

/// Escribe la corrección de envío de un camino en la banda base OFDM. Devuelve
/// `false` si la medida no trae nada que aplicar.
pub fn aplicar_envio<B: Banco + ?Sized>(b: &mut B, m: &Medida, camino_b: bool) -> bool {
    let base = if camino_b { 4 } else { 0 };
    let (x, y) = (m[base], m[base + 1]);
    if x == 0 {
        return false;
    }
    let (tx, alto_tx, marca_x, marca_y) =
        if camino_b { (0x0c88, 0x0c9c, 1u32 << 27, 1u32 << 25) } else { (0x0c80, 0x0c94, 1u32 << 31, 1u32 << 29) };
    let anterior = b.leer32(tx) >> 22;
    let (a, medio) = escalar(x, anterior);
    b.fundir(tx, 0x3ff, a);
    b.fundir(0x0c4c, marca_x, if medio { marca_x } else { 0 });
    let (c, medio) = escalar(y, anterior);
    b.fundir(alto_tx, 0xf000_0000, ((c & 0x3c0) >> 6) << 28);
    b.fundir(tx, 0x003f_0000, (c & 0x3f) << 16);
    b.fundir(0x0c4c, marca_y, if medio { marca_y } else { 0 });
    true
}

/// Escribe las correcciones de envío y de recepción de un camino. Sin medida de
/// recepción solo se corrige el envío.
pub fn aplicar_matriz<B: Banco + ?Sized>(b: &mut B, m: &Medida, camino_b: bool) {
    if !aplicar_envio(b, m, camino_b) {
        return;
    }
    let base = if camino_b { 4 } else { 0 };
    let (rx_i, rx_q) = (m[base + 2], m[base + 3]);
    if rx_i == 0 {
        return;
    }
    let rx = if camino_b { 0x0c1c } else { 0x0c14 };
    b.fundir(rx, 0x3ff, rx_i & 0x3ff);
    b.fundir(rx, 0xfc00, (rx_q << 10) & 0xfc00);
    let alto = (rx_q >> 6) & 0xf;
    if camino_b {
        b.fundir(0x0c78, 0xf000, alto << 12);
    } else {
        b.fundir(0x0ca0, 0xf000_0000, alto << 28);
    }
}
