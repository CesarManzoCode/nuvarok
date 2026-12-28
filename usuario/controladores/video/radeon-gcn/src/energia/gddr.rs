//! La memoria gráfica de Southern y Sea Islands: los divisores de su PLL, el
//! estado de sus DLL y la tabla de registros del controlador de memoria que el
//! BIOS de video trae para cada reloj (`VRAM_Info`), que el SMC pone al
//! cambiar de nivel. Datos de `radeon` en `I-130`.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

use crate::mmio::Mmio;
use crate::ordenes::PllDeMemoria;

const VRAM_INFO: usize = 28;
/// El módulo de memoria que montó la placa (bits 16 a 23).
const BIOS_SCRATCH_4: u32 = 0x5cd;

const MC_SEQ_MISC0: u32 = 0x0a80;
const MC_SEQ_MISC1: u16 = 0x0a81;
const MC_SEQ_RESERVE_M: u16 = 0x0a82;
const MC_PMG_CMD_EMRS: u16 = 0x0a83;
const MC_SEQ_MISC5: u32 = 0x0a95;
const MC_SEQ_MISC6: u32 = 0x0a96;
const MC_SEQ_MISC7: u32 = 0x0a99;
const MC_PMG_CMD_MRS: u16 = 0x0aab;
const MC_PMG_CMD_MRS1: u16 = 0x0ad1;
const MC_PMG_AUTO_CMD: u16 = 0x0a34;
const MC_SEQ_PMG_CMD_EMRS_LP: u16 = 0x0aa1;
const MC_SEQ_PMG_CMD_MRS_LP: u16 = 0x0aa2;
const MC_SEQ_PMG_CMD_MRS1_LP: u16 = 0x0ad2;
const MC_SEQ_IO_DEBUG_INDEX: u32 = 0x0a91;
const MC_SEQ_IO_DEBUG_DATA: u32 = 0x0a92;

/// Cada registro de la memoria y su copia de bajo consumo, en la que el SMC
/// deja preparado el valor del siguiente nivel.
const PARES: [(u16, u16); 20] = [
    (0x0a28, 0x0a9b), // RAS_TIMING
    (0x0a29, 0x0a9c), // CAS_TIMING
    (0x0d8e, 0x0d8f), // DLL_STBY
    (0x0d83, 0x0d84), // G5PDX_CMD0
    (0x0d85, 0x0d86), // G5PDX_CMD1
    (0x0d81, 0x0d82), // G5PDX_CTRL
    (0x0d8c, 0x0d8d), // PMG_DVS_CMD
    (0x0d8a, 0x0d8b), // PMG_DVS_CTL
    (0x0a2a, 0x0a9d), // MISC_TIMING
    (0x0a2b, 0x0a9e), // MISC_TIMING2
    (MC_PMG_CMD_EMRS, MC_SEQ_PMG_CMD_EMRS_LP),
    (MC_PMG_CMD_MRS, MC_SEQ_PMG_CMD_MRS_LP),
    (MC_PMG_CMD_MRS1, MC_SEQ_PMG_CMD_MRS1_LP),
    (0x0a2f, 0x0a9f), // WR_CTL_D0
    (0x0a30, 0x0aa0), // WR_CTL_D1
    (0x0a2d, 0x0ac7), // RD_CTL_D0
    (0x0a2e, 0x0ac8), // RD_CTL_D1
    (0x0a2c, 0x0ad3), // PMG_TIMING
    (0x0ad7, 0x0ad8), // PMG_CMD_MRS2
    (0x0ad5, 0x0ad6), // WR_CTL_2
];

/// Cuántos registros admite la tabla del SMC.
pub const REGISTROS_DE_MC: usize = 16;
const REGISTROS_DEL_BIOS: usize = 32;
const TRAMOS_DEL_BIOS: usize = 20;

const MCLK_PWRMGT_CNTL: u32 = 0x0ae8;
const DLL_CNTL: u32 = 0x0ae9;
const MPLL_FUNC_CNTL: u32 = 0x0aed;
const MPLL_FUNC_CNTL_1: u32 = 0x0aee;
const MPLL_FUNC_CNTL_2: u32 = 0x0aef;
const MPLL_AD_FUNC_CNTL: u32 = 0x0af0;
const MPLL_DQ_FUNC_CNTL: u32 = 0x0af1;
const MPLL_SS1: u32 = 0x0af3;
const MPLL_SS2: u32 = 0x0af4;

pub const MRDCK_PDNB: u32 = 3 << 8;
pub const MRDCK_RESET: u32 = 3 << 16;
pub const MRDCK_BYPASS: u32 = 3 << 24;

pub fn es_gddr5(mmio: &Mmio) -> bool {
    mmio.leer(MC_SEQ_MISC0) >> 28 == 5
}

/// Los registros del reloj de memoria como los dejó el arranque. El orden es el
/// de los niveles de las tablas del SMC.
#[derive(Clone, Copy)]
pub struct Registros {
    pub func: u32,
    pub func_1: u32,
    pub func_2: u32,
    pub ad: u32,
    pub dq: u32,
    pub mclk_pwrmgt: u32,
    pub dll: u32,
    pub ss1: u32,
    pub ss2: u32,
}

impl Registros {
    pub fn leer(mmio: &Mmio) -> Registros {
        Registros {
            func: mmio.leer(MPLL_FUNC_CNTL),
            func_1: mmio.leer(MPLL_FUNC_CNTL_1),
            func_2: mmio.leer(MPLL_FUNC_CNTL_2),
            ad: mmio.leer(MPLL_AD_FUNC_CNTL),
            dq: mmio.leer(MPLL_DQ_FUNC_CNTL),
            mclk_pwrmgt: mmio.leer(MCLK_PWRMGT_CNTL),
            dll: mmio.leer(DLL_CNTL),
            ss1: mmio.leer(MPLL_SS1),
            ss2: mmio.leer(MPLL_SS2),
        }
    }

    /// En el orden de la tabla del SMC.
    pub fn en_orden(&self) -> [u32; 9] {
        [self.func, self.func_1, self.func_2, self.ad, self.dq, self.mclk_pwrmgt, self.dll, self.ss1, self.ss2]
    }

    /// Los registros para un reloj con los divisores del BIOS. El espectro
    /// ensanchado se deja como está.
    pub fn para(&self, pll: &PllDeMemoria, gddr5: bool, dll_encendida: bool) -> Registros {
        let mut r = *self;
        r.func = r.func & !(0xff << 20) | u32::from(pll.bwcntl) << 20;
        r.func_1 = r.func_1 & !0xffff_fff3
            | u32::from(pll.vco_mode & 3)
            | u32::from(pll.clkfrac & 0x0fff) << 4
            | u32::from(pll.clkf) << 16;
        r.ad = r.ad & !7 | u32::from(pll.post_div & 7);
        if gddr5 {
            r.dq = r.dq & !0x17 | u32::from(pll.yclk_sel) << 4 | u32::from(pll.post_div & 7);
        }
        r.mclk_pwrmgt = r.mclk_pwrmgt & !0x1f | u32::from(pll.dll_speed & 0x1f);
        if dll_encendida {
            r.mclk_pwrmgt |= MRDCK_PDNB;
        } else {
            r.mclk_pwrmgt &= !MRDCK_PDNB;
        }
        r
    }
}

/// El índice de tiempos de la memoria para un reloj, en decenas de kHz.
pub fn relacion_gddr5(khz10: u32, estrobo: bool) -> u8 {
    let (desde, hasta, base, paso) =
        if estrobo { (12_500, 47_500, 10_000, 2_500) } else { (65_000, 135_000, 60_000, 5_000) };
    if khz10 < desde {
        0
    } else if khz10 > hasta {
        0x0f
    } else {
        (khz10.saturating_sub(base) / paso).min(0x0f) as u8
    }
}

pub fn relacion_ddr3(khz10: u32) -> u8 {
    if khz10 < 10_000 {
        0
    } else if khz10 >= 80_000 {
        0x0f
    } else {
        (((khz10 - 10_000) / 5_000) + 1).min(0x0f) as u8
    }
}

/// Si las DLL de la memoria van encendidas a un reloj.
pub fn dll_encendida(mmio: &Mmio, khz10: u32, estrobo: bool, gddr5: bool) -> bool {
    if !gddr5 {
        return mmio.leer(MC_SEQ_MISC5) & 2 != 0;
    }
    if !estrobo {
        return false;
    }
    let desde = mmio.leer(MC_SEQ_MISC7) >> 16 & 0xf;
    let registro = if u32::from(relacion_gddr5(khz10, true)) >= desde { MC_SEQ_MISC5 } else { MC_SEQ_MISC6 };
    mmio.leer(registro) & 2 != 0
}

struct Tramo {
    /// Hasta qué reloj vale, en decenas de kHz.
    hasta: u32,
    valores: Vec<u32>,
}

/// La tabla de registros del controlador de memoria por reloj.
pub struct TablaMc {
    /// (registro de bajo consumo, registro).
    direcciones: Vec<(u16, u16)>,
    tramos: Vec<Tramo>,
    /// Los registros que cambian de un tramo a otro.
    cambian: Vec<usize>,
}

fn corta(e: atom::Falla) -> Fallo {
    Fallo::protocolo(format!("VRAM_Info: {}", e.texto))
}

impl TablaMc {
    /// Copia los tiempos en uso a las copias de bajo consumo y lee la tabla del
    /// módulo de memoria de la placa. Con `hawaii_con_hynix`, además, el ajuste
    /// de esas memorias. Southern Islands (`si`) no tiene todas las copias.
    pub fn leer(atom: &Atom, mmio: &Mmio, gddr5: bool, hawaii_con_hynix: bool, si: bool) -> Result<TablaMc, Fallo> {
        // Los de la DLL en reposo y la salida de G5 son de Sea Islands.
        let pares = PARES.iter().enumerate().filter(|&(n, _)| !si || !(2..8).contains(&n)).map(|(_, p)| *p);
        for (registro, copia) in pares.clone() {
            mmio.escribir(u32::from(copia), mmio.leer(u32::from(registro)));
        }
        let modulo = mmio.leer(BIOS_SCRATCH_4) >> 16 & 0xff;
        let t = atom.tabla_datos(VRAM_INFO).map_err(corta)?;
        if !matches!(t.formato, 1 | 2) || t.contenido != 1 {
            return Err(Fallo::no_soportado(&format!("VRAM_Info {}.{}", t.formato, t.contenido)));
        }
        let i = Imagen(t.bytes);
        if modulo >= u32::from(i.u8(16).map_err(corta)?) {
            return Err(Fallo::protocolo(format!("VRAM_Info: no está el módulo de memoria {modulo}")));
        }
        let bloque = usize::from(i.u16(6).map_err(corta)?);
        let largo_indices = usize::from(i.u16(bloque).map_err(corta)?);
        let paso = usize::from(i.u16(bloque + 2).map_err(corta)?);
        let cuantos = (largo_indices / 3).saturating_sub(1);
        if bloque == 0 || paso < 4 || cuantos == 0 || cuantos > REGISTROS_DEL_BIOS {
            return Err(Fallo::protocolo(format!("VRAM_Info: {cuantos} registros de memoria")));
        }
        let mut registros = Vec::new();
        for n in 0..cuantos {
            let en = bloque + 4 + n * 3;
            let como = i.u8(en + 2).map_err(corta)?;
            if como & 0x80 != 0 {
                break;
            }
            registros.push((i.u16(en).map_err(corta)?, como & 0x0f));
        }
        let mut tramos: Vec<Tramo> = Vec::new();
        let mut en = bloque + 4 + largo_indices;
        loop {
            let id = i.u32(en).map_err(corta)?;
            if id == 0 {
                break;
            }
            if tramos.len() >= TRAMOS_DEL_BIOS {
                return Err(Fallo::protocolo("VRAM_Info: demasiados tramos de reloj"));
            }
            if id >> 24 == modulo {
                let mut valores: Vec<u32> = Vec::with_capacity(registros.len());
                let mut dato = en + 4;
                for &(_, como) in &registros {
                    let valor = match como {
                        // Trae su propio valor.
                        4 => {
                            let v = i.u32(dato).map_err(corta)?;
                            dato += 4;
                            v
                        }
                        // Repite el anterior.
                        0 => valores.last().copied().unwrap_or(0),
                        _ => 0,
                    };
                    valores.push(valor);
                }
                tramos.push(Tramo { hasta: id & 0x00ff_ffff, valores });
            }
            en += paso;
        }
        if tramos.is_empty() || registros.len() > REGISTROS_DE_MC {
            return Err(Fallo::protocolo(format!(
                "VRAM_Info: {} tramos y {} registros para el módulo {modulo}",
                tramos.len(),
                registros.len()
            )));
        }
        let mut tabla = TablaMc {
            direcciones: registros
                .iter()
                .map(|&(r, _)| (pares.clone().find(|p| p.0 == r).map_or(r, |p| p.1), r))
                .collect(),
            tramos,
            cambian: Vec::new(),
        };
        if hawaii_con_hynix {
            mmio.escribir(MC_SEQ_IO_DEBUG_INDEX, 3);
            let v = mmio.leer(MC_SEQ_IO_DEBUG_DATA) & 0xfff8_ffff | 1 << 16;
            mmio.escribir(MC_SEQ_IO_DEBUG_INDEX, 3);
            mmio.escribir(MC_SEQ_IO_DEBUG_DATA, v);
        }
        tabla.ordenes_de_modo(mmio, gddr5)?;
        tabla.cambian = (0..tabla.direcciones.len())
            .filter(|&r| tabla.tramos.windows(2).any(|p| p[0].valores.get(r) != p[1].valores.get(r)))
            .collect();
        Ok(tabla)
    }

    fn agregar(&mut self, registro: u16, copia: u16, valores: Vec<u32>) -> Result<(), Fallo> {
        if self.direcciones.len() >= REGISTROS_DE_MC {
            return Err(Fallo::protocolo("los registros de memoria no caben en la tabla del SMC"));
        }
        self.direcciones.push((copia, registro));
        for (t, v) in self.tramos.iter_mut().zip(valores) {
            t.valores.push(v);
        }
        Ok(())
    }

    /// Las órdenes de modo de la memoria, que se sacan de `MISC1` y
    /// `RESERVE_M` y van detrás de la tabla.
    fn ordenes_de_modo(&mut self, mmio: &Mmio, gddr5: bool) -> Result<(), Fallo> {
        for n in 0..self.direcciones.len() {
            let registro = self.direcciones[n].1;
            let columna: Vec<u32> = self.tramos.iter().map(|t| t.valores.get(n).copied().unwrap_or(0)).collect();
            let alto = |r: u16| mmio.leer(u32::from(r)) & 0xffff_0000;
            if registro == MC_SEQ_MISC1 {
                let emrs = alto(MC_PMG_CMD_EMRS);
                self.agregar(MC_PMG_CMD_EMRS, MC_SEQ_PMG_CMD_EMRS_LP, columna.iter().map(|v| emrs | v >> 16).collect())?;
                let mrs = alto(MC_PMG_CMD_MRS) | if gddr5 { 0 } else { 0x100 };
                self.agregar(MC_PMG_CMD_MRS, MC_SEQ_PMG_CMD_MRS_LP, columna.iter().map(|v| mrs | v & 0xffff).collect())?;
                if !gddr5 {
                    self.agregar(MC_PMG_AUTO_CMD, MC_PMG_AUTO_CMD, columna.iter().map(|v| v >> 16).collect())?;
                }
            } else if registro == MC_SEQ_RESERVE_M {
                let mrs1 = alto(MC_PMG_CMD_MRS1);
                self.agregar(MC_PMG_CMD_MRS1, MC_SEQ_PMG_CMD_MRS1_LP, columna.iter().map(|v| mrs1 | v & 0xffff).collect())?;
            }
        }
        Ok(())
    }

    /// (registro de bajo consumo, registro) de lo que cambia entre niveles.
    pub fn direcciones(&self) -> impl Iterator<Item = (u16, u16)> + '_ {
        self.cambian.iter().filter_map(|&n| self.direcciones.get(n).copied())
    }

    /// Los valores de lo que cambia, para un reloj de memoria.
    pub fn valores(&self, khz10: u32) -> impl Iterator<Item = u32> + '_ {
        let tramo = self.tramos.iter().find(|t| khz10 <= t.hasta).or_else(|| self.tramos.last());
        self.cambian.iter().map(move |&n| tramo.and_then(|t| t.valores.get(n)).copied().unwrap_or(0))
    }
}
