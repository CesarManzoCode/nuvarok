//! El VBIOS: de dónde se lee, sus imágenes y sus tablas BIT.
//!
//! Se lee de la PROM de la placa (BAR0 0x300000) y, si no se puede, de la copia
//! que el firmware de la máquina dejó en la VRAM (ventana PRAMIN). Todo lo que
//! sale de aquí es un dato ajeno: ninguna lectura se sale de la imagen (fuera de
//! ella se lee cero) y quien recorre una tabla acota sus cuentas.

pub mod dcb;
pub mod guiones;
pub mod pll;
pub mod salidas;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::mmio::Registros;

use crate::chip::{Chip, Familia};

/// Lo más que ocupa un VBIOS: la ventana de la PROM es de 1 MiB.
const MAXIMO: usize = 0x10_0000;
const PROM: usize = 0x30_0000;
/// `NV_PBUS_PCI_NV_20`: el bit 0 tapa la PROM con la copia de la ROM PCI.
const SOMBRA_ROM: usize = 0x08_8050;
/// «NVGI»: la cabecera IFR que precede a la imagen PCI en las placas nuevas.
const FIRMA_IFR: u32 = 0x4947_564e;
/// «RFRD»: el directorio de la ROM de una IFR de versión 3.
const FIRMA_DIRECTORIO: u32 = 0x4452_4652;

/// Una entrada de la tabla BIT.
#[derive(Clone, Copy, Debug)]
pub struct Bit {
    pub version: u8,
    pub largo: usize,
    pub datos: usize,
}

pub struct Bios {
    datos: Vec<u8>,
    /// Largo de la primera imagen (la de x86).
    imagen0: usize,
    /// Dónde está la imagen de datos (tipo 0xE0), a la que apuntan los
    /// desplazamientos que pasan de la primera.
    imagen_datos: usize,
    bit: usize,
    /// De dónde se leyó, para el diario.
    pub origen: &'static str,
}

impl Bios {
    fn fisico(&self, d: usize) -> usize {
        if d >= self.imagen0 && self.imagen_datos != 0 {
            d.saturating_sub(self.imagen0).saturating_add(self.imagen_datos)
        } else {
            d
        }
    }

    pub fn r8(&self, d: usize) -> u8 {
        self.datos.get(self.fisico(d)).copied().unwrap_or(0)
    }

    pub fn r16(&self, d: usize) -> u16 {
        u16::from_le_bytes([self.r8(d), self.r8(d.saturating_add(1))])
    }

    pub fn r32(&self, d: usize) -> u32 {
        u32::from(self.r16(d)) | u32::from(self.r16(d.saturating_add(2))) << 16
    }

    pub fn largo(&self) -> usize {
        self.datos.len()
    }

    /// El trozo `[d, d+largo)`, si cabe entero.
    pub fn trozo(&self, d: usize, largo: usize) -> Option<&[u8]> {
        let f = self.fisico(d);
        self.datos.get(f..f.checked_add(largo)?)
    }

    /// La entrada BIT con ese identificador (`'I'`, `'U'`, `'d'`, `'C'`…).
    pub fn bit(&self, id: u8) -> Option<Bit> {
        if self.bit == 0 {
            return None;
        }
        let cabecera = self.bit;
        let largo_entrada = usize::from(self.r8(cabecera.saturating_add(9)));
        let cuantas = usize::from(self.r8(cabecera.saturating_add(10)));
        let mut e = cabecera.saturating_add(12);
        for _ in 0..cuantas {
            if self.r8(e) == id {
                return Some(Bit {
                    version: self.r8(e.saturating_add(1)),
                    largo: usize::from(self.r16(e.saturating_add(2))),
                    datos: usize::from(self.r16(e.saturating_add(4))),
                });
            }
            e = e.saturating_add(largo_entrada.max(6));
        }
        None
    }

    /// La versión del VBIOS, como la escriben las herramientas de NVIDIA.
    pub fn version(&self) -> String {
        match self.bit(b'i') {
            Some(i) if i.largo >= 5 => format!(
                "{:02x}.{:02x}.{:02x}.{:02x}.{:02x}",
                self.r8(i.datos + 3),
                self.r8(i.datos + 2),
                self.r8(i.datos + 1),
                self.r8(i.datos),
                self.r8(i.datos + 4)
            ),
            _ => String::from("sin versión"),
        }
    }

    /// Recorre las imágenes PCI de una ROM que empieza en `datos[0]`. `pedir`
    /// trae bytes hasta ese largo. Devuelve el largo total, el de la primera
    /// imagen y dónde está la de datos.
    fn imagenes(
        datos: &mut Vec<u8>,
        pedir: &mut dyn FnMut(&mut Vec<u8>, usize) -> bool,
    ) -> Option<(usize, usize, usize)> {
        let mut base = 0usize;
        let mut imagen0 = 0;
        let mut imagen_datos = 0;
        for indice in 0..16 {
            if !pedir(datos, base.checked_add(0x1000)?) {
                break;
            }
            let r16 = |datos: &[u8], d: usize| -> u16 {
                datos.get(d..d.saturating_add(2)).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
            };
            let r32 = |datos: &[u8], d: usize| -> u32 {
                u32::from(r16(datos, d)) | u32::from(r16(datos, d.saturating_add(2))) << 16
            };
            if !matches!(r16(datos, base), 0xaa55 | 0xbb77 | 0x4e56) {
                break;
            }
            // Estructura PCIR (o sus variantes «NPDS» y «RGIS»).
            let p = usize::from(r16(datos, base + 0x18));
            if p == 0 {
                break;
            }
            let p = base + p;
            if !matches!(r32(datos, p), 0x5249_4350 | 0x5349_4752 | 0x5344_504e) {
                break;
            }
            let largo_cabecera = usize::from(r16(datos, p + 0x0a));
            let mut largo = usize::from(r16(datos, p + 0x10)) * 512;
            let tipo = datos.get(p + 0x14).copied().unwrap_or(0);
            let mut ultima = datos.get(p + 0x15).copied().unwrap_or(0x80) & 0x80 != 0;
            if tipo != 0x70 {
                // «NPDE»: la extensión de NVIDIA manda sobre la PCIR.
                let n = (p + largo_cabecera + 0x0f) & !0x0f;
                if r32(datos, n) == 0x4544_504e {
                    largo = usize::from(r16(datos, n + 0x08)) * 512;
                    ultima = datos.get(n + 0x0a).copied().unwrap_or(0x80) & 0x80 != 0;
                }
            } else {
                ultima = true;
            }
            if largo == 0 || base.checked_add(largo)? > MAXIMO {
                break;
            }
            if indice == 0 {
                imagen0 = largo;
            } else if tipo == 0xe0 && imagen_datos == 0 {
                imagen_datos = base;
            }
            base += largo;
            if ultima {
                break;
            }
        }
        if base == 0 || !pedir(datos, base) {
            return None;
        }
        datos.truncate(base);
        Some((base, imagen0, imagen_datos))
    }

    fn armar(mut datos: Vec<u8>, imagen0: usize, imagen_datos: usize, origen: &'static str) -> Option<Bios> {
        datos.shrink_to_fit();
        // La firma de la tabla BIT: 0xFF 0xB8 «BIT».
        let bit = datos.windows(5).position(|v| v == [0xff, 0xb8, b'B', b'I', b'T'])?;
        Some(Bios { datos, imagen0, imagen_datos, bit, origen })
    }

    fn de_prom(regs: &Registros) -> Result<Bios, String> {
        let sombra = regs.leer32(SOMBRA_ROM);
        regs.escribir32(SOMBRA_ROM, sombra & !1);
        let leido = Self::prom_sin_sombra(regs);
        regs.escribir32(SOMBRA_ROM, sombra);
        leido
    }

    fn prom_sin_sombra(regs: &Registros) -> Result<Bios, String> {
        let en = |d: usize| if d < MAXIMO { regs.leer32(PROM + (d & !3)) } else { 0 };
        let mut inicio = 0usize;
        let primero = en(0);
        if primero == FIRMA_IFR {
            let fijo1 = en(4);
            match (fijo1 >> 8) & 0xff {
                1 | 2 => {
                    let largo = ((fijo1 >> 16) & 0x7fff) as usize;
                    inicio = en(largo + 4) as usize;
                }
                3 => {
                    let largo = (en(8) & 0x000f_ffff) as usize;
                    let d = (en(largo) as usize).saturating_add(4096);
                    if en(d) != FIRMA_DIRECTORIO {
                        return Err(format!("PROM: la IFR no tiene directorio en {d:#x}"));
                    }
                    inicio = en(d.saturating_add(8)) as usize;
                }
                v => return Err(format!("PROM: cabecera IFR de versión {v}, desconocida")),
            }
        }
        if inicio >= MAXIMO || inicio % 4 != 0 {
            return Err(format!("PROM: la imagen PCI empieza en {inicio:#x}, fuera de la ventana"));
        }
        let mut pedir = |datos: &mut Vec<u8>, largo: usize| {
            if inicio.saturating_add(largo) > MAXIMO {
                return false;
            }
            while datos.len() < largo {
                let d = datos.len();
                datos.extend_from_slice(&regs.leer32(PROM + inicio + d).to_le_bytes());
            }
            true
        };
        let mut datos = Vec::new();
        let (_, imagen0, imagen_datos) = Self::imagenes(&mut datos, &mut pedir).ok_or_else(|| {
            format!("PROM: sin imagen PCI válida en {inicio:#x} (primera palabra {primero:#010x})")
        })?;
        Self::armar(datos, imagen0, imagen_datos, "PROM").ok_or_else(|| String::from("PROM: sin tabla BIT"))
    }

    /// La copia que el firmware de la máquina dejó en la VRAM para la pantalla.
    fn de_vram(regs: &Registros, chip: &Chip) -> Result<Bios, String> {
        // Si la pantalla está deshabilitada no hay puntero que leer.
        let estado = match chip.familia {
            Familia::Kepler => regs.leer32(0x02_2500),
            _ => regs.leer32(0x02_1c04),
        };
        if estado & 1 != 0 {
            return Err(String::from("PRAMIN: la placa no tiene motor de pantalla"));
        }
        let ventana = if chip.familia == Familia::Volta { 0x62_5f04 } else { 0x61_9f04 };
        let puntero = regs.leer32(ventana);
        if puntero & 0x8 == 0 || puntero & 0x3 != 1 {
            return Err(format!("PRAMIN: la copia del VBIOS no está en la VRAM ({puntero:#010x})"));
        }
        let mut direccion = u64::from(puntero & 0xffff_ff00) << 8;
        let antes = regs.leer32(0x00_1700);
        if direccion == 0 {
            direccion = (u64::from(antes) << 16).wrapping_add(0xf_0000);
        }
        regs.escribir32(0x00_1700, (direccion >> 16) as u32);
        let mut pedir = |datos: &mut Vec<u8>, largo: usize| {
            // La ventana PRAMIN es de 1 MiB.
            if largo > MAXIMO {
                return false;
            }
            while datos.len() < largo {
                let d = datos.len();
                datos.extend_from_slice(&regs.leer32(0x70_0000 + d).to_le_bytes());
            }
            true
        };
        let mut datos = Vec::new();
        let leido = Self::imagenes(&mut datos, &mut pedir);
        regs.escribir32(0x00_1700, antes);
        let (_, imagen0, imagen_datos) =
            leido.ok_or_else(|| format!("PRAMIN: sin imagen PCI válida en VRAM {direccion:#x}"))?;
        Self::armar(datos, imagen0, imagen_datos, "PRAMIN").ok_or_else(|| String::from("PRAMIN: sin tabla BIT"))
    }

    pub fn leer(regs: &Registros, chip: &Chip) -> Result<Bios, Fallo> {
        let prom = match Self::de_prom(regs) {
            Ok(b) => return Ok(b),
            Err(e) => e,
        };
        match Self::de_vram(regs, chip) {
            Ok(b) => Ok(b),
            Err(vram) => Err(Fallo::protocolo(format!("no se pudo leer el VBIOS: {prom}; {vram}"))),
        }
    }
}
