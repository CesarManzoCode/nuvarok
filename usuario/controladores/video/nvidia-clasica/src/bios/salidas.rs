//! Las tablas de guiones de cada salida: la de pantalla (BIT «U»), que dice qué
//! guion corre en cada interrupción de un cambio de modo, y la de DisplayPort
//! (BIT «d»), con los guiones del entrenamiento y los niveles eléctricos.
//! Formatos: datos de hardware tomados de nouveau (I-091).

use super::Bios;

/// El registro de una salida en la tabla de pantalla.
#[derive(Clone, Copy, Debug)]
pub struct Guiones {
    donde: usize,
    cabecera: usize,
    cuantas: usize,
    /// Guion de arranque, el de `OffInt1` y el de `OffInt2`.
    pub guion: [u16; 3],
}

/// El registro de DisplayPort de una salida.
#[derive(Clone, Copy, Debug)]
pub struct Dp {
    version: u8,
    donde: usize,
    cabecera: usize,
    cuantas: usize,
    largo: usize,
    /// Antes de entrenar, después, con dispersión de reloj, sin ella, al apagar.
    pub guion: [u16; 5],
    /// Tabla de guiones por velocidad de enlace.
    pub por_velocidad: u16,
    pub banderas: u8,
}

/// Niveles eléctricos de un carril para una combinación de voltaje y preénfasis.
#[derive(Clone, Copy, Debug, Default)]
pub struct Niveles {
    pub post_cursor: u8,
    pub corriente: u8,
    pub preenfasis: u8,
    pub transmisor: u8,
}

fn coincide(tipo: u16, mascara: u32, hasht: u16, hashm: u16) -> bool {
    tipo == hasht && mascara & u32::from(hashm) == u32::from(hashm)
}

impl Guiones {
    /// El de la salida con esas señas (`Salida::hasht`, cabeza, enlace y OR).
    pub fn buscar(bios: &Bios, hasht: u16, hashm: u16) -> Option<Guiones> {
        let u = bios.bit(b'U')?;
        if u.version != 1 {
            return None;
        }
        let tabla = usize::from(bios.r16(u.datos));
        let version = bios.r8(tabla);
        if tabla == 0 || !(0x20..=0x22).contains(&version) {
            return None;
        }
        let cabecera = usize::from(bios.r8(tabla + 1));
        let largo = usize::from(bios.r8(tabla + 2));
        let cuantas = usize::from(bios.r8(tabla + 3));
        let cabecera_salida = usize::from(bios.r8(tabla + 4));
        if largo < 2 || cabecera_salida < 0x0a {
            return None;
        }
        for i in 0..cuantas {
            let d = usize::from(bios.r16(tabla + cabecera + i * largo));
            if d == 0 {
                continue;
            }
            let tipo = bios.r16(d);
            let mut mascara = bios.r32(d + 2);
            if version <= 0x20 {
                mascara |= 0x00c0;
            }
            if coincide(tipo, mascara, hasht, hashm) {
                return Some(Guiones {
                    donde: d,
                    cabecera: cabecera_salida,
                    cuantas: usize::from(bios.r8(d + 5)),
                    guion: [
                        bios.r16(d + 6),
                        bios.r16(d + 8),
                        if cabecera_salida >= 0x0c { bios.r16(d + 0x0a) } else { 0 },
                    ],
                });
            }
        }
        None
    }

    /// El guion `OnInt2` (`cual` 0) u `OnInt3` (1) para ese protocolo de SOR, esas
    /// banderas (1: doble enlace; 2: 24 bits en LVDS) y ese reloj de píxel.
    pub fn por_reloj(&self, bios: &Bios, protocolo: u8, banderas: u16, cual: usize, khz: u32) -> Option<u16> {
        for i in 0..self.cuantas {
            let d = self.donde + self.cabecera + i * 6;
            let p = bios.r8(d);
            if (p != protocolo && p != 0xff) || bios.r16(d + 1) != banderas {
                continue;
            }
            let mut comparacion = usize::from(bios.r16(d + 2 + cual * 2));
            for _ in 0..32 {
                if comparacion == 0 {
                    break;
                }
                if khz / 10 >= u32::from(bios.r16(comparacion)) {
                    let guion = bios.r16(comparacion + 2);
                    return (guion != 0).then_some(guion);
                }
                comparacion += 4;
            }
            return None;
        }
        None
    }
}

impl Dp {
    fn tabla(bios: &Bios) -> Option<(u8, usize, usize, usize, usize)> {
        let d = bios.bit(b'd')?;
        if d.version != 1 || d.largo < 2 {
            return None;
        }
        let t = usize::from(bios.r16(d.datos));
        let version = bios.r8(t);
        if t == 0 || !matches!(version, 0x20 | 0x21 | 0x30 | 0x40 | 0x41 | 0x42) {
            return None;
        }
        let cabecera = usize::from(bios.r8(t + 1));
        let largo = usize::from(bios.r8(t + 2));
        let cuantas = usize::from(bios.r8(t + 3));
        Some((version, t, cabecera, largo, cuantas))
    }

    pub fn buscar(bios: &Bios, hasht: u16, hashm: u16) -> Option<Dp> {
        let (version, t, cabecera, largo, cuantas) = Self::tabla(bios)?;
        for i in 0..cuantas {
            let d = usize::from(bios.r16(t + cabecera + i * largo));
            if d == 0 {
                continue;
            }
            let tipo = bios.r16(d);
            let mut mascara = u32::from(bios.r16(d + 2));
            if version == 0x20 {
                mascara |= 0x00c0;
            }
            if !coincide(tipo, mascara, hasht, hashm) {
                continue;
            }
            let sub_cabecera = usize::from(bios.r8(t + 4));
            return Some(if version >= 0x40 {
                Dp {
                    version,
                    donde: d,
                    cabecera: sub_cabecera,
                    cuantas: 0,
                    largo: 0,
                    banderas: bios.r8(d + 4),
                    guion: [
                        bios.r16(d + 5),
                        bios.r16(d + 7),
                        bios.r16(d + 0x0b),
                        bios.r16(d + 0x0d),
                        bios.r16(d + 0x0f),
                    ],
                    por_velocidad: bios.r16(d + 9),
                }
            } else {
                let largo = usize::from(bios.r8(t + 5));
                let opcional = |hace_falta: usize, desp: usize| if largo >= hace_falta { bios.r16(d + desp) } else { 0 };
                Dp {
                    version,
                    donde: d,
                    cabecera: sub_cabecera,
                    cuantas: usize::from(bios.r8(d + 4)),
                    largo,
                    banderas: bios.r8(d + 5),
                    guion: [
                        bios.r16(d + 6),
                        bios.r16(d + 8),
                        opcional(0x0f, 0x0c),
                        opcional(0x0f, 0x0e),
                        opcional(0x11, 0x10),
                    ],
                    por_velocidad: opcional(0x0c, 0x0a),
                }
            });
        }
        None
    }

    /// El guion que prepara la salida para una velocidad de enlace (`velocidad`
    /// en unidades de 0,27 Gbit/s).
    pub fn para_velocidad(&self, bios: &Bios, velocidad: u8) -> Option<u16> {
        let mut d = usize::from(self.por_velocidad);
        if d == 0 {
            return None;
        }
        for _ in 0..32 {
            // Cada fila: la velocidad (en 100 kHz antes de la 3.0) y el guion.
            if self.version < 0x30 {
                if u32::from(velocidad) * 2700 >= u32::from(bios.r16(d)) {
                    return Some(bios.r16(d + 2));
                }
                d += 4;
            } else {
                if velocidad >= bios.r8(d) {
                    return Some(bios.r16(d + 1));
                }
                d += 3;
            }
        }
        None
    }

    /// Los niveles para `voltaje` y `preenfasis` (0 a 3), y `post` cursor.
    pub fn niveles(&self, bios: &Bios, post: u8, voltaje: u8, preenfasis: u8) -> Option<Niveles> {
        let (voltaje, preenfasis) = (voltaje & 3, preenfasis & 3);
        let d = if self.version >= 0x30 {
            const POR_VOLTAJE: [usize; 4] = [0, 4, 7, 9];
            let mut indice =
                usize::from(post & 3) * 10 + POR_VOLTAJE[usize::from(voltaje)] + usize::from(preenfasis);
            if (0x40..=0x41).contains(&self.version) && self.cabecera >= 0x12 {
                indice += usize::from(bios.r8(self.donde + 0x11)) * 40;
            } else if self.version >= 0x42 {
                indice += usize::from(bios.r8(self.donde + 0x11)) * 10;
            }
            if self.version >= 0x40 {
                // Una sola tabla de niveles para todas las salidas, tras ellas.
                let (_, t, cabecera, largo, cuantas) = Self::tabla(bios)?;
                let largo_nivel = usize::from(bios.r8(t + 6));
                let total = usize::from(bios.r8(t + 7)) * usize::from(bios.r8(t + 5));
                if indice >= total {
                    return None;
                }
                t + cabecera + largo * cuantas + indice * largo_nivel
            } else {
                if indice >= self.cuantas {
                    return None;
                }
                self.donde + self.cabecera + indice * self.largo
            }
        } else {
            (0..self.cuantas)
                .map(|i| self.donde + self.cabecera + i * self.largo)
                .find(|&d| bios.r8(d) == voltaje && bios.r8(d + 1) == preenfasis)?
        };
        Some(match self.version {
            0x20 | 0x21 => Niveles {
                post_cursor: 0,
                corriente: bios.r8(d + 2),
                preenfasis: bios.r8(d + 3),
                transmisor: bios.r8(d + 4),
            },
            0x42 => Niveles {
                post_cursor: 0,
                corriente: bios.r8(d),
                preenfasis: bios.r8(d + 1),
                transmisor: bios.r8(d + 2),
            },
            _ => Niveles {
                post_cursor: bios.r8(d),
                corriente: bios.r8(d + 1),
                preenfasis: bios.r8(d + 2),
                transmisor: bios.r8(d + 3),
            },
        })
    }
}
