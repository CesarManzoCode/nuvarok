//! El OpRegion: la zona de 8 KiB que el firmware deja en memoria, cuya
//! dirección está en el registro ASLS de la gráfica (configuración PCI 0xfc).
//! Trae el VBT, el EDID del panel que sabe el firmware y los buzones por los que
//! el ACPI pide cambiar el brillo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Aparato, Memoria, Recurso};
use controlador::pci::Registros;
use controlador::{Causa, Con, Fallo};

const ASLS: u32 = 0xfc;
const PAGINA: u64 = 4096;
const LARGO: usize = 8 * 1024;
/// Lo más que puede medir el VBT aparte.
const VBT_MAXIMO: u32 = 64 * 1024;

const FIRMA: &[u8; 16] = b"IntelGraphicsMem";
const VERSION: usize = 20;
const BUZONES: usize = 88;
const BUZON_ACPI: u32 = 1 << 0;
const BUZON_ASLE: u32 = 1 << 2;
const BUZON_ASLE_EXT: u32 = 1 << 4;

const ACPI: usize = 0x100;
const ACPI_LISTO: usize = ACPI;
const ACPI_ESTADO: usize = ACPI + 4;
/// «El controlador maneja la conexión en caliente».
const ACPI_CONEXION: usize = ACPI + 0x80 + 0x20 + 8;
const ASLE: usize = 0x300;
const ASLE_LISTO: usize = ASLE;
const ASLE_PEDIDO: usize = ASLE + 4;
const ASLE_HAY: usize = ASLE + 8;
const ASLE_BRILLO_PEDIDO: usize = ASLE + 16;
const ASLE_BRILLO_ACTUAL: usize = ASLE + 24;
/// Sin alinear: la estructura va empaquetada.
const ASLE_RVDA: usize = ASLE + 186;
const ASLE_RVDS: usize = ASLE + 194;
const VBT: usize = 0x400;
const EXTENSION: usize = 0x1c00;

const PIDE_BRILLO: u32 = 1 << 1;
const PEDIDOS: u32 = 0x1ff;
const HAY_BRILLO: u32 = 1 << 1;
const VALIDO: u32 = 1 << 31;

/// Lo que pide el firmware por el buzón ASLE.
#[derive(Clone, Copy, Debug)]
pub struct Pedido {
    /// Los bits pedidos, para contestarlos.
    bits: u32,
    /// Brillo, de 0 a 255, si lo pidió.
    pub brillo: Option<u8>,
}

pub struct OpRegion {
    regs: Registros,
    /// Dirección física, para lo que el OpRegion diga en relación a sí mismo.
    fisica: u64,
    pub version: (u8, u8),
    buzones: u32,
}

fn mapear(recurso: &Recurso, fisica: u64, largo: usize) -> Result<Registros, Fallo> {
    let base = fisica & !(PAGINA - 1);
    let antes = (fisica - base) as usize;
    let entero = (antes + largo).next_multiple_of(PAGINA as usize);
    let memoria = Memoria::fisica(recurso, base, entero as u64).con(&format!("MemoriaFisica({:#x})", fisica))?;
    Registros::desde(memoria, antes, largo)
}

impl OpRegion {
    /// `None` si el firmware no dejó ninguno (ASLS en cero).
    pub fn abrir(aparato: &Aparato, memoria_fisica: Option<&Recurso>) -> Result<Option<OpRegion>, Fallo> {
        let fisica = aparato.config_leer(ASLS, 4).con("AparatoConfigLeer(ASLS)")? & 0xffff_ffff;
        if fisica == 0 || fisica == 0xffff_ffff {
            return Ok(None);
        }
        let recurso = memoria_fisica.ok_or_else(|| {
            Fallo::nuevo(Causa::Argumento, "no hay recurso de memoria física para leer el OpRegion")
        })?;
        let regs = mapear(recurso, fisica, LARGO)?;
        let mut firma = [0u8; 16];
        for (i, b) in firma.iter_mut().enumerate() {
            *b = regs.leer8(i);
        }
        if &firma != FIRMA {
            return Err(Fallo::protocolo(format!("el OpRegion en {:#x} no tiene su firma: {:02x?}", fisica, firma)));
        }
        let version = (regs.leer8(VERSION + 3), regs.leer8(VERSION + 2));
        let buzones = regs.leer32(BUZONES);
        Ok(Some(OpRegion { regs, fisica, version, buzones }))
    }

    fn bytes(&self, desde: usize, largo: usize) -> Vec<u8> {
        (desde..desde + largo).map(|i| self.regs.leer8(i)).collect()
    }

    fn entero(&self, desde: usize, bytes: usize) -> u64 {
        (0..bytes).rev().fold(0, |v, i| v << 8 | u64::from(self.regs.leer8(desde + i)))
    }

    /// El VBT que trae: el de aparte (RVDA) si lo hay, o el del buzón 4.
    /// Con de dónde salió; los bytes pueden no ser un VBT válido.
    pub fn vbt(&self, memoria_fisica: Option<&Recurso>) -> Result<(Vec<u8>, &'static str), Fallo> {
        if self.version.0 >= 2 && self.buzones & BUZON_ASLE != 0 {
            let direccion = self.entero(ASLE_RVDA, 8);
            let largo = self.entero(ASLE_RVDS, 4) as u32;
            if direccion != 0 && largo != 0 && largo <= VBT_MAXIMO {
                // En 2.0 es física; desde 2.1, relativa al OpRegion.
                let fisica = if self.version == (2, 0) { direccion } else { self.fisica.saturating_add(direccion) };
                let recurso = memoria_fisica
                    .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay recurso de memoria física para el VBT"))?;
                let regs = mapear(recurso, fisica, largo as usize)?;
                let datos: Vec<u8> = (0..largo as usize).map(|i| regs.leer8(i)).collect();
                if datos.starts_with(b"$VBT") {
                    return Ok((datos, "OpRegion (RVDA)"));
                }
            }
        }
        let fin = if self.buzones & BUZON_ASLE_EXT != 0 { EXTENSION } else { LARGO };
        Ok((self.bytes(VBT, fin - VBT), "OpRegion (buzón 4)"))
    }

    /// El EDID del panel que dejó el firmware (buzón 5), si lo hay.
    pub fn edid(&self) -> Option<Vec<u8>> {
        if self.buzones & BUZON_ASLE_EXT == 0 {
            return None;
        }
        let largo = (self.regs.leer32(EXTENSION) & 3) as usize * 128;
        if largo == 0 {
            return None;
        }
        let e = self.bytes(EXTENSION + 4, largo.min(256));
        e.starts_with(&[0, 0xff, 0xff, 0xff]).then_some(e)
    }

    /// Le dice al firmware que el controlador está en marcha: atiende los
    /// pedidos de brillo y la conexión de monitores.
    pub fn listo(&self) {
        if self.buzones & BUZON_ACPI != 0 {
            self.regs.escribir32(ACPI_CONEXION, 1);
            self.regs.escribir32(ACPI_ESTADO, 0);
            self.regs.escribir32(ACPI_LISTO, 1);
        }
        if self.buzones & BUZON_ASLE != 0 {
            self.regs.escribir32(ASLE_HAY, HAY_BRILLO);
            self.regs.escribir32(ASLE_LISTO, 1);
        }
    }

    /// Al soltar el aparato o al dormir.
    pub fn no_listo(&self) {
        if self.buzones & BUZON_ACPI != 0 {
            self.regs.escribir32(ACPI_LISTO, 0);
        }
        if self.buzones & BUZON_ASLE != 0 {
            self.regs.escribir32(ASLE_LISTO, 0);
        }
    }

    /// El pedido del firmware que esté esperando (llega con la interrupción
    /// «GSE» de la gráfica; también se puede sondear).
    pub fn pedido(&self) -> Option<Pedido> {
        if self.buzones & BUZON_ASLE == 0 {
            return None;
        }
        let bits = self.regs.leer32(ASLE_PEDIDO);
        // Los bits contestados quedan por encima de los de pedido.
        if bits & !PEDIDOS != 0 || bits & PEDIDOS == 0 {
            return None;
        }
        let brillo = (bits & PIDE_BRILLO != 0).then(|| self.regs.leer32(ASLE_BRILLO_PEDIDO)).and_then(|v| {
            (v & VALIDO != 0).then(|| u8::try_from(v & !VALIDO).ok()).flatten()
        });
        Some(Pedido { bits: bits & PEDIDOS, brillo })
    }

    /// Contesta un pedido; `brillo_puesto` si el brillo se aplicó.
    pub fn contestar(&self, pedido: &Pedido, brillo_puesto: bool) {
        // Cada pedido que no se atiende tiene su bit de fallo, dos más allá de 8 + su posición.
        let mut respuesta = 0;
        for n in 0..9 {
            let bit = 1 << n;
            let atendido = bit == PIDE_BRILLO && brillo_puesto;
            if pedido.bits & bit != 0 && !atendido {
                respuesta |= 1 << (10 + 2 * n);
            }
        }
        if brillo_puesto && let Some(b) = pedido.brillo {
            self.regs.escribir32(ASLE_BRILLO_ACTUAL, VALIDO | (u32::from(b) * 100).div_ceil(255));
        }
        self.regs.escribir32(ASLE_PEDIDO, respuesta);
    }

    pub fn describir(&self) -> String {
        format!("OpRegion {}.{} en {:#x}, buzones {:#x}", self.version.0, self.version.1, self.fisica, self.buzones)
    }
}
