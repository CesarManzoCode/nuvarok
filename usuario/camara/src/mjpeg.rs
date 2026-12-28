//! JPEG secuencial de 8 bits (ITU-T T.81), que es lo que viaja en MJPEG: Huffman,
//! uno o tres componentes, submuestreo de 1 y 2, e intervalos de reinicio. Muchas
//! cámaras no mandan las tablas de Huffman: se usan las del anexo K.
//!
//! La transformada inversa es la de Loeffler, Ligtenberg y Moschytz con 13 bits
//! de fracción. Lo que llega es de un aparato: todo largo e índice se comprueba.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::imagen::Planos;

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55,
    62, 63,
];

/// Las tablas del anexo K de T.81.
const DC_BRILLO_CUENTAS: [u8; 16] = [
    0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const DC_COLOR_CUENTAS: [u8; 16] = [
    0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const DC_VALORES: [u8; 12] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
];
const AC_BRILLO_CUENTAS: [u8; 16] = [
    0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d,
];
const AC_BRILLO_VALORES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];
const AC_COLOR_CUENTAS: [u8; 16] = [
    0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77,
];
const AC_COLOR_VALORES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// Bits que se miran de una vez al decodificar un código.
const RAPIDOS: u32 = 9;

struct Huffman {
    /// Por los primeros `RAPIDOS` bits: largo << 8 | valor; 0 si es más largo.
    rapida: [u16; 1 << RAPIDOS],
    /// El mayor código de cada largo, o -1; y lo que se le suma para hallar su valor.
    mayor: [i32; 17],
    salto: [i32; 17],
    valores: [u8; 256],
}

impl Huffman {
    /// `cuentas`: cuántos códigos hay de cada largo, de 1 a 16.
    fn nueva(cuentas: &[u8], valores: &[u8]) -> Option<Box<Huffman>> {
        let total: usize = cuentas.iter().map(|&c| usize::from(c)).sum();
        if cuentas.len() != 16 || total > 256 || total > valores.len() {
            return None;
        }
        let mut h = Box::new(Huffman { rapida: [0; 1 << RAPIDOS], mayor: [-1; 17], salto: [0; 17], valores: [0; 256] });
        h.valores[..total].copy_from_slice(&valores[..total]);
        let (mut codigo, mut n) = (0i32, 0usize);
        for largo in 1..=16u32 {
            let cuantos = i32::from(cuentas[largo as usize - 1]);
            if codigo + cuantos > 1 << largo {
                return None;
            }
            h.salto[largo as usize] = n as i32 - codigo;
            for _ in 0..cuantos {
                if largo <= RAPIDOS {
                    let desde = (codigo as usize) << (RAPIDOS - largo);
                    let cuantas = 1usize << (RAPIDOS - largo);
                    for e in h.rapida.get_mut(desde..desde + cuantas)? {
                        *e = (largo as u16) << 8 | u16::from(h.valores[n]);
                    }
                }
                codigo += 1;
                n += 1;
            }
            h.mayor[largo as usize] = if cuantos != 0 { codigo - 1 } else { -1 };
            codigo <<= 1;
        }
        Some(h)
    }
}

/// Los bits de los datos comprimidos, sin los rellenos `FF 00`.
struct Bits<'a> {
    datos: &'a [u8],
    pos: usize,
    acumulado: u32,
    cuantos: u32,
    /// Se llegó a un marcador o al final: lo que sigue son ceros.
    fin: bool,
}

impl<'a> Bits<'a> {
    fn nuevo(datos: &'a [u8]) -> Bits<'a> {
        Bits { datos, pos: 0, acumulado: 0, cuantos: 0, fin: false }
    }

    fn llenar(&mut self) {
        while self.cuantos <= 24 {
            let mut byte = 0u32;
            if !self.fin {
                match self.datos.get(self.pos) {
                    Some(&0xff) => match self.datos.get(self.pos + 1) {
                        Some(&0) => {
                            byte = 0xff;
                            self.pos += 2;
                        }
                        _ => self.fin = true,
                    },
                    Some(&b) => {
                        byte = u32::from(b);
                        self.pos += 1;
                    }
                    None => self.fin = true,
                }
            }
            self.acumulado |= byte << (24 - self.cuantos);
            self.cuantos += 8;
        }
    }

    fn ver(&self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.acumulado >> (32 - n) }
    }

    fn gastar(&mut self, n: u32) {
        self.acumulado = if n >= 32 { 0 } else { self.acumulado << n };
        self.cuantos = self.cuantos.saturating_sub(n);
    }

    fn valor(&mut self, h: &Huffman) -> Option<u8> {
        self.llenar();
        let e = h.rapida[self.ver(RAPIDOS) as usize];
        if e != 0 {
            self.gastar(u32::from(e >> 8));
            return Some(e as u8);
        }
        for largo in RAPIDOS + 1..=16 {
            let codigo = self.ver(largo) as i32;
            if codigo <= h.mayor[largo as usize] {
                self.gastar(largo);
                let i = codigo.checked_add(h.salto[largo as usize])?;
                return h.valores.get(usize::try_from(i).ok()?).copied();
            }
        }
        None
    }

    /// `n` bits como un entero con signo de la categoría `n` (T.81, F.2.2.1).
    fn entero(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        self.llenar();
        let v = self.ver(n) as i32;
        self.gastar(n);
        if v < 1 << (n - 1) { v - (1 << n) + 1 } else { v }
    }

    /// Pasa el marcador de reinicio que tiene que venir aquí.
    fn reiniciar(&mut self) -> bool {
        self.acumulado = 0;
        self.cuantos = 0;
        self.fin = false;
        // Puede haber rellenos FF antes del marcador.
        while self.datos.get(self.pos) == Some(&0xff) && self.datos.get(self.pos + 1) == Some(&0xff) {
            self.pos += 1;
        }
        match (self.datos.get(self.pos), self.datos.get(self.pos + 1)) {
            (Some(0xff), Some(0xd0..=0xd7)) => {
                self.pos += 2;
                true
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Componente {
    id: u8,
    h: usize,
    v: usize,
    cuantizacion: usize,
    dc: usize,
    ac: usize,
    predictor: i32,
}

const F_0_298: i32 = 2446;
const F_0_390: i32 = 3196;
const F_0_541: i32 = 4433;
const F_0_765: i32 = 6270;
const F_0_899: i32 = 7373;
const F_1_175: i32 = 9633;
const F_1_501: i32 = 12299;
const F_1_847: i32 = 15137;
const F_1_961: i32 = 16069;
const F_2_053: i32 = 16819;
const F_2_562: i32 = 20995;
const F_3_072: i32 = 25172;

#[inline]
fn pasada(e: [i32; 8], desplaza: u32) -> [i32; 8] {
    let redondeo = 1i32 << (desplaza - 1);
    let z1 = e[2].wrapping_add(e[6]).wrapping_mul(F_0_541);
    let t2 = z1.wrapping_sub(e[6].wrapping_mul(F_1_847));
    let t3 = z1.wrapping_add(e[2].wrapping_mul(F_0_765));
    let t0 = e[0].wrapping_add(e[4]) << 13;
    let t1 = e[0].wrapping_sub(e[4]) << 13;
    let (a, d) = (t0.wrapping_add(t3), t0.wrapping_sub(t3));
    let (b, c) = (t1.wrapping_add(t2), t1.wrapping_sub(t2));

    let (mut i0, mut i1, mut i2, mut i3) = (e[7], e[5], e[3], e[1]);
    let z1 = i0.wrapping_add(i3);
    let z2 = i1.wrapping_add(i2);
    let z3 = i0.wrapping_add(i2);
    let z4 = i1.wrapping_add(i3);
    let z5 = z3.wrapping_add(z4).wrapping_mul(F_1_175);
    i0 = i0.wrapping_mul(F_0_298);
    i1 = i1.wrapping_mul(F_2_053);
    i2 = i2.wrapping_mul(F_3_072);
    i3 = i3.wrapping_mul(F_1_501);
    let z1 = z1.wrapping_mul(-F_0_899);
    let z2 = z2.wrapping_mul(-F_2_562);
    let z3 = z3.wrapping_mul(-F_1_961).wrapping_add(z5);
    let z4 = z4.wrapping_mul(-F_0_390).wrapping_add(z5);
    i0 = i0.wrapping_add(z1).wrapping_add(z3);
    i1 = i1.wrapping_add(z2).wrapping_add(z4);
    i2 = i2.wrapping_add(z2).wrapping_add(z3);
    i3 = i3.wrapping_add(z1).wrapping_add(z4);

    let s = |v: i32| v.wrapping_add(redondeo) >> desplaza;
    [
        s(a.wrapping_add(i3)),
        s(b.wrapping_add(i2)),
        s(c.wrapping_add(i1)),
        s(d.wrapping_add(i0)),
        s(d.wrapping_sub(i0)),
        s(c.wrapping_sub(i1)),
        s(b.wrapping_sub(i2)),
        s(a.wrapping_sub(i3)),
    ]
}

/// Bloque de coeficientes ya multiplicados a 64 muestras.
fn inversa(bloque: &mut [i32; 64], salida: &mut [u8; 64]) {
    for c in 0..8 {
        let e: [i32; 8] = core::array::from_fn(|f| bloque[f * 8 + c]);
        let r = if e[1..].iter().all(|&v| v == 0) { [e[0] << 2; 8] } else { pasada(e, 11) };
        for f in 0..8 {
            bloque[f * 8 + c] = r[f];
        }
    }
    for f in 0..8 {
        let e: [i32; 8] = core::array::from_fn(|c| bloque[f * 8 + c]);
        let r = pasada(e, 18);
        for c in 0..8 {
            salida[f * 8 + c] = r[c].saturating_add(128).clamp(0, 255) as u8;
        }
    }
}

struct Decodificador {
    cuantizacion: [[u16; 64]; 4],
    dc: [Option<Box<Huffman>>; 4],
    ac: [Option<Box<Huffman>>; 4],
    componentes: Vec<Componente>,
    ancho: usize,
    alto: usize,
    reinicio: usize,
}

fn de16(b: &[u8], i: usize) -> Option<usize> {
    Some(usize::from(*b.get(i)?) << 8 | usize::from(*b.get(i + 1)?))
}

impl Decodificador {
    fn tablas_de_norma(&mut self) {
        let normas: [(bool, usize, &[u8; 16], &[u8]); 4] = [
            (false, 0, &DC_BRILLO_CUENTAS, &DC_VALORES),
            (false, 1, &DC_COLOR_CUENTAS, &DC_VALORES),
            (true, 0, &AC_BRILLO_CUENTAS, &AC_BRILLO_VALORES),
            (true, 1, &AC_COLOR_CUENTAS, &AC_COLOR_VALORES),
        ];
        for (ac, i, cuentas, valores) in normas {
            let destino = if ac { &mut self.ac[i] } else { &mut self.dc[i] };
            if destino.is_none() {
                *destino = Huffman::nueva(cuentas, valores);
            }
        }
    }

    fn dqt(&mut self, mut s: &[u8]) -> Option<()> {
        while let Some((&info, resto)) = s.split_first() {
            let (ancha, id) = (info >> 4 != 0, usize::from(info & 15));
            let n = if ancha { 128 } else { 64 };
            let (tabla, sigue) = resto.split_at_checked(n)?;
            let t = self.cuantizacion.get_mut(id)?;
            for (k, v) in t.iter_mut().enumerate() {
                *v = if ancha { u16::from_be_bytes([tabla[2 * k], tabla[2 * k + 1]]) } else { u16::from(tabla[k]) };
            }
            s = sigue;
        }
        Some(())
    }

    fn dht(&mut self, mut s: &[u8]) -> Option<()> {
        while let Some((&info, resto)) = s.split_first() {
            let (cuentas, resto) = resto.split_at_checked(16)?;
            let total: usize = cuentas.iter().map(|&c| usize::from(c)).sum();
            let (valores, sigue) = resto.split_at_checked(total)?;
            let destino = if info >> 4 != 0 { &mut self.ac } else { &mut self.dc };
            *destino.get_mut(usize::from(info & 15))? = Some(Huffman::nueva(cuentas, valores)?);
            s = sigue;
        }
        Some(())
    }

    fn sof(&mut self, s: &[u8]) -> Option<()> {
        if *s.first()? != 8 {
            return None;
        }
        self.alto = de16(s, 1)?;
        self.ancho = de16(s, 3)?;
        let n = usize::from(*s.get(5)?);
        if !matches!(n, 1 | 3) {
            return None;
        }
        self.componentes.clear();
        for i in 0..n {
            let c = s.get(6 + 3 * i..9 + 3 * i)?;
            let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if !(1..=2).contains(&h) || !(1..=2).contains(&v) || c[2] > 3 {
                return None;
            }
            self.componentes.push(Componente { id: c[0], h, v, cuantizacion: usize::from(c[2]), ..Componente::default() });
        }
        // El brillo lleva el muestreo mayor, como en toda cámara.
        let primero = self.componentes[0];
        if self.componentes.iter().any(|c| c.h > primero.h || c.v > primero.v) {
            return None;
        }
        // Con un solo componente la unidad mínima es un bloque (T.81, A.2.2).
        if n == 1 {
            self.componentes[0].h = 1;
            self.componentes[0].v = 1;
        }
        Some(())
    }

    fn sos(&mut self, s: &[u8]) -> Option<()> {
        let n = usize::from(*s.first()?);
        if n != self.componentes.len() {
            return None;
        }
        for i in 0..n {
            let par = s.get(1 + 2 * i..3 + 2 * i)?;
            let c = self.componentes.iter_mut().find(|c| c.id == par[0])?;
            c.dc = usize::from(par[1] >> 4);
            c.ac = usize::from(par[1] & 15);
            c.predictor = 0;
            if c.dc > 3 || c.ac > 3 {
                return None;
            }
        }
        Some(())
    }

    fn bloque(&mut self, bits: &mut Bits<'_>, k: usize, salida: &mut [u8; 64]) -> Option<()> {
        let c = self.componentes[k];
        let cuantizacion = &self.cuantizacion[c.cuantizacion];
        let dc = self.dc[c.dc].as_deref()?;
        let ac = self.ac[c.ac].as_deref()?;
        let mut bloque = [0i32; 64];
        let categoria = u32::from(bits.valor(dc)?);
        if categoria > 15 {
            return None;
        }
        let predictor = c.predictor.saturating_add(bits.entero(categoria)).clamp(-32768, 32767);
        bloque[0] = predictor * i32::from(cuantizacion[0]).min(32767);
        let mut i = 1usize;
        while i < 64 {
            let v = bits.valor(ac)?;
            let (ceros, categoria) = (usize::from(v >> 4), u32::from(v & 15));
            if categoria == 0 {
                if ceros != 15 {
                    break;
                }
                i += 16;
                continue;
            }
            i += ceros;
            let destino = usize::from(*ZIGZAG.get(i)?);
            bloque[destino] = bits.entero(categoria).wrapping_mul(i32::from(cuantizacion[i])).clamp(-1 << 20, 1 << 20);
            i += 1;
        }
        self.componentes[k].predictor = predictor;
        inversa(&mut bloque, salida);
        Some(())
    }

    fn barrido(&mut self, datos: &[u8], a: &mut Planos) -> Option<()> {
        let (hmax, vmax) = (self.componentes[0].h, self.componentes[0].v);
        let gris = self.componentes.len() == 1;
        let (cw, ch) = if gris {
            (0, 0)
        } else {
            let c = self.componentes[1];
            if self.componentes[2].h != c.h || self.componentes[2].v != c.v {
                return None;
            }
            ((self.ancho * c.h).div_ceil(hmax), (self.alto * c.v).div_ceil(vmax))
        };
        if !a.preparar(self.ancho, self.alto, cw, ch) {
            return None;
        }
        a.completo = true;
        let columnas = self.ancho.div_ceil(8 * hmax);
        let filas = self.alto.div_ceil(8 * vmax);
        let mut bits = Bits::nuevo(datos);
        let mut salida = [0u8; 64];
        let mut unidades = 0usize;
        for fy in 0..filas {
            for fx in 0..columnas {
                if self.reinicio != 0 && unidades != 0 && unidades % self.reinicio == 0 {
                    if !bits.reiniciar() {
                        return None;
                    }
                    for c in &mut self.componentes {
                        c.predictor = 0;
                    }
                }
                unidades += 1;
                for k in 0..self.componentes.len() {
                    let c = self.componentes[k];
                    for by in 0..c.v {
                        for bx in 0..c.h {
                            self.bloque(&mut bits, k, &mut salida)?;
                            let x = (fx * c.h + bx) * 8;
                            let y = (fy * c.v + by) * 8;
                            let (plano, w, h) = match k {
                                0 => (&mut a.y, a.ancho, a.alto),
                                1 => (&mut a.cb, a.color_ancho, a.color_alto),
                                _ => (&mut a.cr, a.color_ancho, a.color_alto),
                            };
                            if x >= w {
                                continue;
                            }
                            let n = (w - x).min(8);
                            for f in 0..8.min(h.saturating_sub(y)) {
                                let d = (y + f) * w + x;
                                if let Some(destino) = plano.get_mut(d..d + n) {
                                    destino.copy_from_slice(&salida[f * 8..f * 8 + n]);
                                }
                            }
                        }
                    }
                }
            }
        }
        Some(())
    }
}

/// Decodifica un cuadro. El error dice en qué parte del archivo falló.
pub fn decodificar(datos: &[u8], a: &mut Planos) -> Result<(), &'static str> {
    if datos.get(..2) != Some(&[0xff, 0xd8]) {
        return Err("MJPEG: el cuadro no empieza como un JPEG");
    }
    let mut d = Decodificador {
        cuantizacion: [[0; 64]; 4],
        dc: [None, None, None, None],
        ac: [None, None, None, None],
        componentes: Vec::new(),
        ancho: 0,
        alto: 0,
        reinicio: 0,
    };
    let mut pos = 2usize;
    loop {
        // Se admiten bytes de relleno entre segmentos.
        while datos.get(pos).is_some_and(|&b| b != 0xff) {
            pos += 1;
        }
        while datos.get(pos) == Some(&0xff) && datos.get(pos + 1) == Some(&0xff) {
            pos += 1;
        }
        let marcador = *datos.get(pos + 1).ok_or("MJPEG: el cuadro termina antes de los datos")?;
        pos += 2;
        match marcador {
            0x01 | 0xd0..=0xd8 => continue,
            0xd9 => return Err("MJPEG: un cuadro sin datos"),
            _ => {}
        }
        let largo = de16(datos, pos).filter(|&l| l >= 2).ok_or("MJPEG: un segmento cortado")?;
        let s = datos.get(pos + 2..pos + largo).ok_or("MJPEG: un segmento más largo que el cuadro")?;
        pos += largo;
        match marcador {
            0xc0 | 0xc1 => d.sof(s).ok_or("MJPEG: una cabecera de cuadro que no se admite")?,
            0xc2..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Err("MJPEG: solo se admite JPEG secuencial con Huffman"),
            0xc4 => d.dht(s).ok_or("MJPEG: una tabla de Huffman mal formada")?,
            0xdb => d.dqt(s).ok_or("MJPEG: una tabla de cuantización mal formada")?,
            0xdd => d.reinicio = de16(s, 0).ok_or("MJPEG: un intervalo de reinicio cortado")?,
            0xda => {
                if d.componentes.is_empty() {
                    return Err("MJPEG: datos antes de la cabecera del cuadro");
                }
                d.tablas_de_norma();
                d.sos(s).ok_or("MJPEG: una cabecera de barrido que no se admite")?;
                let resto = datos.get(pos..).unwrap_or(&[]);
                return d.barrido(resto, a).ok_or("MJPEG: los datos comprimidos están dañados");
            }
            _ => {}
        }
    }
}

/// El cuadro como archivo JPEG: con las tablas del anexo K delante del barrido
/// si la cámara no las manda. Lo que no se entiende queda como llegó.
pub fn con_tablas(datos: &[u8]) -> Vec<u8> {
    let mut pos = 2usize;
    while datos.get(pos) == Some(&0xff) {
        let Some(&marcador) = datos.get(pos + 1) else { break };
        match marcador {
            0xff => pos += 1,
            0x01 | 0xd0..=0xd8 => pos += 2,
            0xc4 | 0xd9 => break,
            0xda => {
                let mut tablas = Vec::new();
                for (clase, cuentas, valores) in [
                    (0x00u8, &DC_BRILLO_CUENTAS, &DC_VALORES[..]),
                    (0x10, &AC_BRILLO_CUENTAS, &AC_BRILLO_VALORES[..]),
                    (0x01, &DC_COLOR_CUENTAS, &DC_VALORES[..]),
                    (0x11, &AC_COLOR_CUENTAS, &AC_COLOR_VALORES[..]),
                ] {
                    tablas.push(clase);
                    tablas.extend_from_slice(cuentas);
                    tablas.extend_from_slice(valores);
                }
                let mut b = Vec::with_capacity(datos.len() + tablas.len() + 4);
                b.extend_from_slice(datos.get(..pos).unwrap_or(&[]));
                b.extend_from_slice(&[0xff, 0xc4]);
                b.extend_from_slice(&((tablas.len() + 2) as u16).to_be_bytes());
                b.extend_from_slice(&tablas);
                b.extend_from_slice(datos.get(pos..).unwrap_or(&[]));
                return b;
            }
            _ => match de16(datos, pos + 2) {
                Some(l) if l >= 2 => pos += 2 + l,
                _ => break,
            },
        }
    }
    datos.to_vec()
}
