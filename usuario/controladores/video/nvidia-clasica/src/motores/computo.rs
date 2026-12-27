//! Lanzar los sombreadores del módulo por la clase de cómputo: el estado que
//! necesitan, el descriptor de cada lanzamiento (QMD) y las órdenes. Campos y
//! métodos: I-128.

use controlador::Fallo;
use controlador::pci::mmio::Registros;

use crate::chip::{Chip, Familia};
use crate::mem::Vram;
use crate::motores::canales::Ordenes;
use crate::motores::mmu;
use crate::motores::sombreador::{self, CONSTANTES, Codigo, Constante, Cual};

/// Dónde ve cada canal el código del módulo y sus lanzamientos. Todo lo del
/// módulo queda por debajo de lo que pueden pedir los clientes.
pub const VA_CODIGO: u64 = 0x0800_0000;
pub const VA_LANZAMIENTOS: u64 = 0x0810_0000;
/// Ventanas de 16 MiB por las que un sombreador vería su memoria local y la
/// compartida; los del módulo no usan ninguna de las dos.
const VENTANA_LOCAL: u64 = 0x0e00_0000;
const VENTANA_COMPARTIDA: u64 = 0x0f00_0000;

/// Lo que ocupa el código de los tres sombreadores.
pub const LARGO_CODIGO: u64 = 0x8000;
/// Un lanzamiento: 256 bytes de QMD y 512 de constantes.
pub const LARGO_LANZAMIENTO: u64 = 0x300;
const CONSTANTES_EN: u64 = 0x100;
const LARGO_CONSTANTES: u32 = 0x200;

pub const SUBCANAL_COMPUTO: u32 = 1;
/// Lado del grupo de hilos de los sombreadores.
const LADO: u32 = 8;

/// La clase de cómputo del chip.
pub fn clase(chip: &Chip) -> u32 {
    match chip.familia {
        Familia::Kepler if matches!(chip.conjunto, 0xe4 | 0xe6 | 0xe7) => 0xa0c0,
        Familia::Kepler => 0xa1c0,
        Familia::Maxwell1 => 0xb0c0,
        Familia::Maxwell2 => 0xb1c0,
        Familia::Pascal if chip.conjunto == 0x130 => 0xc0c0,
        Familia::Pascal => 0xc1c0,
        Familia::Volta => 0xc3c0,
    }
}

fn codigo_de(clase: u32) -> Codigo {
    match clase {
        0xa0c0 => Codigo::Gk104,
        0xa1c0 => Codigo::Gk110,
        0xc3c0 => Codigo::Gv100,
        _ => Codigo::Gm107,
    }
}

/// El valor de cada constante de un lanzamiento.
#[derive(Clone)]
pub struct Constantes(pub [u32; CONSTANTES]);

impl Constantes {
    pub fn vacias() -> Constantes {
        Constantes([0; CONSTANTES])
    }
    pub fn n(&mut self, c: Constante, v: u32) {
        self.0[c as usize] = v;
    }
    pub fn i(&mut self, c: Constante, v: i32) {
        self.n(c, v as u32);
    }
    pub fn f(&mut self, c: Constante, v: f32) {
        self.n(c, v.to_bits());
    }
}

/// El código copiado a la VRAM y cómo lanzarlo en este chip.
pub struct Computo {
    pub clase: u32,
    /// Dónde está en la VRAM.
    pub codigo: u64,
    /// Desplazamiento y registros de cada sombreador.
    programas: [(u64, u32); 3],
}

impl Computo {
    pub fn nuevo(regs: &Registros, chip: &Chip, vram: &mut Vram) -> Result<Computo, Fallo> {
        let clase = clase(chip);
        let codigo = vram.reservar(LARGO_CODIGO, 0x1000)?;
        let mut c = Computo { clase, codigo, programas: [(0, 0); 3] };
        if let Err(f) = c.copiar(vram).and_then(|()| crate::mem::asentar(regs)) {
            c.soltar(vram);
            return Err(f);
        }
        Ok(c)
    }

    /// Copia el código, también después de perderse la VRAM.
    pub fn copiar(&mut self, vram: &Vram) -> Result<(), Fallo> {
        mmu::limpiar(vram, self.codigo, LARGO_CODIGO)?;
        let mut d = 0u64;
        for (p, cual) in self.programas.iter_mut().zip(sombreador::TODOS) {
            let s = sombreador::sombreador(codigo_de(self.clase), cual);
            let bytes: alloc::vec::Vec<u8> = s.codigo.iter().flat_map(|w| w.to_le_bytes()).collect();
            // Con sitio detrás: el motor lee código por adelantado.
            let sigue = (d + bytes.len() as u64 + 0x100).next_multiple_of(0x100);
            if sigue > LARGO_CODIGO {
                return Err(Fallo::protocolo("los sombreadores del módulo no caben en su memoria"));
            }
            mmu::volcar(vram, self.codigo + d, &bytes)?;
            *p = (d, s.registros);
            d = sigue;
        }
        Ok(())
    }

    pub fn soltar(&self, vram: &mut Vram) {
        vram.liberar(self.codigo, LARGO_CODIGO);
    }

    /// Deja la clase de cómputo lista en el canal. Lo que hubiera en vuelo
    /// termina antes, y nada de lo que se escribió antes queda en las cachés.
    pub fn preparar(&self, o: &mut Ordenes) {
        let s = SUBCANAL_COMPUTO;
        let par = |v: u64| [(v >> 32) as u32, v as u32];
        o.poner(s, 0x0000, &[self.clase]);
        o.poner(s, 0x0110, &[0]);
        if self.clase >= 0xc3c0 {
            o.poner(s, 0x02a0, &par(VENTANA_COMPARTIDA));
            o.poner(s, 0x07b0, &par(VENTANA_LOCAL));
        } else {
            o.poner(s, 0x0214, &[VENTANA_COMPARTIDA as u32]);
            o.poner(s, 0x077c, &[VENTANA_LOCAL as u32]);
            o.poner(s, 0x1608, &par(VA_CODIGO));
        }
        // Que se lance siempre, sin condición.
        o.poner(s, 0x1558, &[1]);
        if self.clase >= 0xb1c0 {
            // Los QMD que el planificador recuerda.
            o.poner(s, 0x0298, &[0]);
        }
        // Instrucciones, cerrojos, datos (y su vaciado) y constantes.
        o.poner(s, 0x021c, &[1 | 1 << 1 | 1 << 2 | 1 << 4 | 1 << 12]);
    }

    /// Espera a lo lanzado y olvida los datos leídos.
    pub fn barrera(&self, o: &mut Ordenes) {
        o.poner(SUBCANAL_COMPUTO, 0x0110, &[0]);
        o.poner(SUBCANAL_COMPUTO, 0x021c, &[1 << 2 | 1 << 4]);
    }

    /// Lanza el sitio `sitio` de los lanzamientos del canal.
    pub fn lanzar(&self, o: &mut Ordenes, sitio: u64) {
        let qmd = VA_LANZAMIENTOS + sitio * LARGO_LANZAMIENTO;
        o.poner(SUBCANAL_COMPUTO, 0x02b4, &[(qmd >> 8) as u32]);
        // Invalidar lo que recuerde de ese QMD y ponerlo en marcha.
        o.poner(SUBCANAL_COMPUTO, 0x02bc, &[3]);
    }

    /// Los bytes de un lanzamiento: el QMD y sus constantes.
    pub fn lanzamiento(&self, sitio: u64, cual: Cual, c: &Constantes) -> [u32; (LARGO_LANZAMIENTO / 4) as usize] {
        let mut t = [0u32; (LARGO_LANZAMIENTO / 4) as usize];
        let (ancho, alto) = (c.0[Constante::Ancho as usize], c.0[Constante::Alto as usize]);
        let constantes = VA_LANZAMIENTOS + sitio * LARGO_LANZAMIENTO + CONSTANTES_EN;
        let (d, registros) = self.programas[cual as usize];
        let mut q = |bajo: usize, bits: u32, v: u32| poner(&mut t, bajo, bits, v);
        let version: (u32, u32) = match self.clase {
            0xa0c0 => (0, 6),
            0xa1c0 | 0xb0c0 | 0xb1c0 => (1, 7),
            0xc3c0 => (2, 2),
            _ => (2, 1),
        };
        q(576, 4, version.1);
        q(580, 4, version.0);
        // Sin tope de llamadas anidadas.
        q(378, 1, 1);
        // Grupos y hilos de cada grupo.
        q(384, 32, ancho.div_ceil(LADO));
        q(416, 16, alto.div_ceil(LADO));
        q(if version.0 == 2 { 448 } else { 432 }, 16, 1);
        q(592, 16, LADO);
        q(608, 16, LADO);
        q(624, 16, 1);
        // El bloque de constantes 0.
        q(640, 1, 1);
        if version.0 == 2 {
            // Global con caché en cada SM.
            q(134, 1, 1);
            q(1024, 32, constantes as u32);
            q(1056, 17, (constantes >> 32) as u32);
            q(1075, 13, LARGO_CONSTANTES >> 4);
        } else {
            q(928, 32, constantes as u32);
            q(960, 8, (constantes >> 32) as u32);
            q(975, 17, LARGO_CONSTANTES);
            // L1 repartida con la memoria compartida en su mínimo, 16 KiB.
            q(669, 3, 1);
            q(1528, 8, 0x30);
        }
        match version {
            (2, 2) => {
                let programa = VA_CODIGO + d;
                q(1536, 32, programa as u32);
                q(1568, 17, (programa >> 32) as u32);
                q(648, 9, registros.max(4));
                // Memoria compartida por SM: de 0 a 96 KiB, y 0 si se puede.
                q(562, 7, 1);
                q(569, 7, 25);
                q(657, 7, 1);
            }
            (2, _) => {
                q(256, 32, d as u32);
                q(984, 8, registros.max(4));
            }
            _ => {
                q(256, 32, d as u32);
                q(1496, 8, registros.max(4));
            }
        }
        for (hueco, v) in t.iter_mut().skip((CONSTANTES_EN / 4) as usize).zip(c.0) {
            *hueco = v;
        }
        t
    }
}

/// Pone un campo de `bits` bits desde el bit `bajo`; ninguno cruza de palabra.
fn poner(t: &mut [u32], bajo: usize, bits: u32, v: u32) {
    let (p, d) = (bajo / 32, bajo % 32);
    let mascara = u32::MAX >> (32 - bits);
    if let Some(w) = t.get_mut(p) {
        *w = *w & !(mascara << d) | (v & mascara) << d;
    }
}
