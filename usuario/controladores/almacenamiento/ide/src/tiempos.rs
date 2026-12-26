//! Los tiempos de cada modo de transferencia ATA y los modos que admite un
//! aparato según su IDENTIFY.

/// Tiempos en ns (o, cuantizados, en ciclos del reloj del chip).
#[derive(Clone, Copy, Debug, Default)]
pub struct Tiempos {
    pub preparacion: u32,
    pub activo8: u32,
    pub recupera8: u32,
    pub ciclo8: u32,
    pub activo: u32,
    pub recupera: u32,
    pub ciclo: u32,
    pub udma: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoDma {
    Palabras(u8),
    Ultra(u8),
}

impl ModoDma {
    /// El número que lleva SET FEATURES.
    pub fn codigo(self) -> u8 {
        match self {
            ModoDma::Palabras(n) => 0x20 + n,
            ModoDma::Ultra(n) => 0x40 + n,
        }
    }
}

const fn t(preparacion: u32, activo8: u32, recupera8: u32, ciclo8: u32, activo: u32, recupera: u32, ciclo: u32) -> Tiempos {
    Tiempos { preparacion, activo8, recupera8, ciclo8, activo, recupera, ciclo, udma: 0 }
}

const PIO: [Tiempos; 5] = [
    t(70, 290, 240, 600, 165, 150, 600),
    t(50, 290, 93, 383, 125, 100, 383),
    t(30, 290, 40, 330, 100, 90, 240),
    t(30, 80, 70, 180, 80, 70, 180),
    t(25, 70, 25, 120, 70, 25, 120),
];
const PALABRAS: [Tiempos; 3] = [t(60, 0, 0, 0, 215, 215, 480), t(45, 0, 0, 0, 80, 50, 150), t(25, 0, 0, 0, 70, 25, 120)];
const ULTRA: [u32; 7] = [120, 80, 60, 45, 30, 20, 15];

/// Lo que dice el IDENTIFY que sabe el aparato.
#[derive(Clone, Copy, Debug, Default)]
pub struct Admite {
    pub pio: u8,
    pub palabras: Option<u8>,
    pub ultra: Option<u8>,
    pub iordy: bool,
    /// Ciclos propios en ns (palabras 65, 67 y 68).
    ciclo_dma: u32,
    ciclo_pio: u32,
    ciclo_iordy: u32,
    /// El disco vio un cable de 80 hilos (palabra 93).
    pub cable80: bool,
    pub serie: bool,
}

pub fn palabra(id: &[u8], n: usize) -> u16 {
    match id.get(2 * n..2 * n + 2) {
        Some(p) => u16::from_le_bytes([p[0], p[1]]),
        None => 0,
    }
}

fn mayor(bits: u16, hasta: u8) -> Option<u8> {
    (0..=hasta).rev().find(|&n| bits & 1 << n != 0)
}

impl Admite {
    pub fn de(id: &[u8]) -> Admite {
        let p53 = palabra(id, 53);
        let ampliado = p53 & 2 != 0;
        let p64 = if ampliado { palabra(id, 64) } else { 0 };
        let pio = if p64 & 2 != 0 {
            4
        } else if p64 & 1 != 0 {
            3
        } else {
            (palabra(id, 51) >> 8).min(2) as u8
        };
        let p93 = palabra(id, 93);
        Admite {
            pio,
            palabras: mayor(palabra(id, 63), 2),
            ultra: if p53 & 4 != 0 { mayor(palabra(id, 88), 6) } else { None },
            iordy: palabra(id, 49) & 1 << 11 != 0,
            ciclo_dma: if ampliado { u32::from(palabra(id, 65)) } else { 0 },
            ciclo_pio: if ampliado { u32::from(palabra(id, 67)) } else { 0 },
            ciclo_iordy: if ampliado { u32::from(palabra(id, 68)) } else { 0 },
            cable80: p93 & 0xc000 == 0x4000 && p93 & 1 << 13 != 0,
            // Un disco SATA no tiene la palabra de cable y sí la 76.
            serie: !matches!(palabra(id, 76), 0 | 0xffff),
        }
    }

    pub fn tiempos_pio(&self, pio: u8) -> Tiempos {
        let mut r = PIO[usize::from(pio.min(4))];
        let propio = match pio {
            0..=2 => self.ciclo_pio,
            _ => self.ciclo_iordy,
        };
        r.ciclo = r.ciclo.max(propio);
        r.ciclo8 = r.ciclo8.max(propio);
        r
    }

    /// Los del modo DMA, sin ser nunca más rápidos que los de su PIO.
    pub fn tiempos_dma(&self, modo: ModoDma, pio: u8) -> Tiempos {
        let mut r = match modo {
            ModoDma::Palabras(n) => {
                let mut r = PALABRAS[usize::from(n.min(2))];
                r.ciclo = r.ciclo.max(self.ciclo_dma);
                r
            }
            ModoDma::Ultra(n) => Tiempos { udma: ULTRA[usize::from(n.min(6))], ..Tiempos::default() },
        };
        let p = self.tiempos_pio(pio);
        r.preparacion = r.preparacion.max(p.preparacion);
        r.activo8 = r.activo8.max(p.activo8);
        r.recupera8 = r.recupera8.max(p.recupera8);
        r.ciclo8 = r.ciclo8.max(p.ciclo8);
        r.activo = r.activo.max(p.activo);
        r.recupera = r.recupera.max(p.recupera);
        r.ciclo = r.ciclo.max(p.ciclo);
        r
    }
}

impl Tiempos {
    /// En ciclos de reloj de `t` picosegundos (`ut` para el reloj de UDMA), y
    /// con activo más recuperación cubriendo el ciclo.
    pub fn en_relojes(&self, t: u32, ut: u32) -> Tiempos {
        let q = |v: u32, t: u32| v.saturating_mul(1000).div_ceil(t.max(1));
        let mut r = Tiempos {
            preparacion: q(self.preparacion, t),
            activo8: q(self.activo8, t),
            recupera8: q(self.recupera8, t),
            ciclo8: q(self.ciclo8, t),
            activo: q(self.activo, t),
            recupera: q(self.recupera, t),
            ciclo: q(self.ciclo, t),
            udma: q(self.udma, ut),
        };
        let repartir = |a: &mut u32, b: &mut u32, c: &mut u32| {
            if a.saturating_add(*b) < *c {
                *a += (*c - (*a + *b)) / 2;
                *b = *c - *a;
            }
            *c = (*c).max(a.saturating_add(*b));
        };
        repartir(&mut r.activo8, &mut r.recupera8, &mut r.ciclo8);
        repartir(&mut r.activo, &mut r.recupera, &mut r.ciclo);
        r
    }

    /// El tiempo de 8 bits que sirve para los dos aparatos del canal.
    pub fn juntar8(&mut self, otro: &Tiempos) {
        self.activo8 = self.activo8.max(otro.activo8);
        self.recupera8 = self.recupera8.max(otro.recupera8);
    }
}
