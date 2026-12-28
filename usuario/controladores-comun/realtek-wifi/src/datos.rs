//! Los datos del fabricante, en un contenedor compacto: «NVRD», versión, cuántos
//! bloques, y por cada uno su número, su desplazamiento y su largo. Y la
//! condición con que Realtek marca qué pares de sus tablas valen para qué
//! tarjeta.

/// Un contenedor de bloques numerados.
#[derive(Clone, Copy)]
pub struct Contenedor<'a>(&'a [u8]);

impl<'a> Contenedor<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Option<Contenedor<'a>> {
        (datos.get(..6)? == b"NVRD\x01\x00").then_some(Contenedor(datos))
    }

    pub fn bloque(&self, numero: u16) -> Option<&'a [u8]> {
        let cuantos = usize::from(u16::from_le_bytes([*self.0.get(6)?, *self.0.get(7)?]));
        (0..cuantos).find_map(|i| {
            let e = self.0.get(8 + i * 12..8 + i * 12 + 12)?;
            if u16::from_le_bytes([e[0], e[1]]) != numero {
                return None;
            }
            let desde = usize::try_from(palabra(e, 4)).ok()?;
            let largo = usize::try_from(palabra(e, 8)).ok()?;
            self.0.get(desde..desde.checked_add(largo)?)
        })
    }
}

/// Lee una palabra de 32 bits; 0 si no cabe.
pub fn palabra(datos: &[u8], desde: usize) -> u32 {
    match datos.get(desde..desde.wrapping_add(4)) {
        Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// Lo de la tarjeta contra lo que se compara cada condición de las tablas de
/// rtw88. `intf` es un bit: 1 PCIe, 2 USB, 4 SDIO.
#[derive(Clone, Copy, Debug, Default)]
pub struct Condicion {
    pub corte: u8,
    pub paquete: u8,
    pub intf: u8,
    pub rfe: u8,
    /// Tipos de los amplificadores (glna, gpa, alna, apa) de 8812A/8821A.
    pub tipos: [u8; 4],
    /// En 8812A/8821A el `rfe` es un juego de bits y no un número.
    pub por_bits: bool,
}

impl Condicion {
    fn cumple(&self, cond: u32, tipos: u32) -> bool {
        let rfe = cond as u8;
        let intf = ((cond >> 8) & 0xf) as u8;
        let paquete = ((cond >> 12) & 0xf) as u8;
        let corte = ((cond >> 24) & 0xf) as u8;
        if (corte != 0 && corte != self.corte) || (paquete != 0 && paquete != self.paquete) || (intf != 0 && intf != self.intf) {
            return false;
        }
        if !self.por_bits {
            return rfe == self.rfe;
        }
        if rfe & 0x0f == 0 {
            return true;
        }
        if rfe & self.rfe != rfe {
            return false;
        }
        let tipos = tipos.to_le_bytes();
        (0..4).all(|i| rfe & (1 << i) == 0 || tipos[i] == self.tipos[i])
    }

    /// Recorre una tabla de pares (dirección, dato) con sus `if`/`else if`/`else`
    /// y entrega los pares que valen.
    pub fn recorrer(&self, tabla: &[u8], mut hacer: impl FnMut(u32, u32)) {
        const IF_FIN: u32 = 3;
        const IF_SI_NO: u32 = 2;
        let (mut cond, mut tipos) = (0, 0);
        let (mut vale, mut saltar) = (true, false);
        for par in tabla.chunks_exact(8) {
            let (a, b) = (palabra(par, 0), palabra(par, 4));
            if a >> 31 != 0 {
                match (a >> 28) & 3 {
                    IF_FIN => (vale, saltar) = (true, false),
                    IF_SI_NO => vale = !saltar,
                    _ => (cond, tipos) = (a, b),
                }
            } else if a & (1 << 30) != 0 {
                if !saltar {
                    let si = self.cumple(cond, tipos);
                    (vale, saltar) = (si, si);
                } else {
                    vale = false;
                }
            } else if vale {
                hacer(a, b);
            }
        }
    }
}
