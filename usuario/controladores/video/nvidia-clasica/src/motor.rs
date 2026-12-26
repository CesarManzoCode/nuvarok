//! El motor de pantalla (PDISP): qué tiene, cómo se lo toma del firmware, sus
//! errores y el supervisor.
//!
//! El módulo no pide interrupciones: el supervisor y los errores se miran
//! mientras se espera un cambio, y el blanqueo se sigue por la línea del
//! barrido. Registros: I-091.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::espera;
use controlador::pci::mmio::Registros;

use crate::canal::{Generacion, Instancia};

/// Cuántas cabezas, salidas y ventanas tiene la placa.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recursos {
    /// Máscara de las cabezas.
    pub cabezas: u32,
    /// Máscara de los codificadores digitales (SOR).
    pub sores: u32,
    /// Máscara de las ventanas (NVDisplay).
    pub ventanas: u32,
}

impl Recursos {
    pub fn leer(regs: &Registros, generacion: Generacion) -> Recursos {
        match generacion {
            Generacion::NvDisplay => {
                let v = regs.leer32(0x61_0060);
                Recursos { cabezas: v & 0x0f, sores: (v & 0xff00) >> 8, ventanas: regs.leer32(0x61_0064) & 0xff }
            }
            _ => {
                let v = regs.leer32(0x61_2004);
                Recursos { cabezas: v & 0x0f, sores: (v & 0xff00) >> 8, ventanas: 0 }
            }
        }
    }

    pub fn cabezas(&self) -> impl Iterator<Item = u8> + use<> {
        let m = self.cabezas;
        (0..8u8).filter(move |&i| m & (1 << i) != 0)
    }

    pub fn sores(&self) -> impl Iterator<Item = u8> + use<> {
        let m = self.sores;
        (0..8u8).filter(move |&i| m & (1 << i) != 0)
    }

    pub fn ventanas(&self) -> impl Iterator<Item = u8> + use<> {
        let m = self.ventanas;
        (0..8u8).filter(move |&i| m & (1 << i) != 0)
    }
}

/// Toma la pantalla de manos del firmware sin cambiar lo que se ve: le dice al
/// motor qué sabe hacer el hardware y dónde está su memoria de instancia.
pub fn preparar(regs: &Registros, generacion: Generacion, recursos: &Recursos, instancia: &Instancia) -> Result<(), Fallo> {
    match generacion {
        Generacion::NvDisplay => preparar_nvdisplay(regs, recursos, instancia),
        _ => preparar_evo(regs, recursos, instancia),
    }
}

fn preparar_evo(regs: &Registros, recursos: &Recursos, instancia: &Instancia) -> Result<(), Fallo> {
    // Las capacidades de cada parte se copian a donde EVO las lee.
    for h in recursos.cabezas() {
        let d = usize::from(h) * 0x800;
        for (de, a) in [(0x61_6104, 0x61_01b4), (0x61_6108, 0x61_01b8), (0x61_610c, 0x61_01bc)] {
            regs.escribir32(a + d, regs.leer32(de + d));
        }
    }
    let dacs = (regs.leer32(0x61_2004) & 0xf0) >> 4;
    for i in 0..4usize {
        if dacs & (1 << i) != 0 {
            regs.escribir32(0x61_01c0 + i * 0x800, regs.leer32(0x61_a000 + i * 0x800));
        }
    }
    for s in recursos.sores() {
        let d = usize::from(s) * 0x800;
        regs.escribir32(0x63_01c4 + d, regs.leer32(0x61_c000 + d));
    }
    // Se le quita al firmware (VBIOS).
    if regs.leer32(0x61_00ac) & 0x0000_0100 != 0 {
        regs.escribir32(0x61_00ac, 0x0000_0100);
        regs.cambiar32(0x61_94e8, 0x0000_0001, 0);
        espera::bits("el firmware no suelta la pantalla", 2_000_000, 0x0000_0002, 0, || regs.leer32(0x61_94e8))?;
    }
    regs.escribir32(0x61_0010, (instancia.direccion >> 8) as u32 | 9);
    regs.escribir32(0x61_0090, 0);
    regs.escribir32(0x61_00a0, 0);
    regs.escribir32(0x61_00b0, 0x0000_0307);
    // Sin avisos de falta de datos: algunas Kepler los traen encendidos.
    for h in recursos.cabezas() {
        regs.cambiar32(0x61_6308 + usize::from(h) * 0x800, 0x0000_0111, 0x0000_0010);
    }
    Ok(())
}

fn preparar_nvdisplay(regs: &Registros, recursos: &Recursos, instancia: &Instancia) -> Result<(), Fallo> {
    if regs.leer32(0x62_54e8) & 0x0000_0002 != 0 {
        regs.cambiar32(0x62_54e8, 0x0000_0001, 0);
        espera::bits("el firmware no suelta la pantalla", 2_000_000, 0x0000_0002, 0, || regs.leer32(0x62_54e8))?;
    }
    regs.escribir32(0x64_0008, regs.leer32(0x61_0068));
    for s in recursos.sores() {
        let i = usize::from(s);
        let cap = regs.leer32(0x61_c000 + i * 0x800);
        regs.cambiar32(0x64_0000, 0x0000_0100 << i, 0x0000_0100 << i);
        regs.escribir32(0x64_0144 + i * 8, cap);
    }
    for h in recursos.cabezas() {
        let i = usize::from(h);
        regs.escribir32(0x64_0048 + i * 0x20, regs.leer32(0x61_6300 + i * 0x800));
        for j in (0..24).step_by(4) {
            regs.escribir32(0x64_0030 + i * 0x20 + j, regs.leer32(0x61_6100 + i * 0x800 + j));
        }
    }
    for v in recursos.ventanas() {
        let i = usize::from(v);
        regs.cambiar32(0x64_0004, 1 << i, 1 << i);
        for j in (0..24).step_by(4) {
            regs.escribir32(0x64_01e4 + i * 0x20 + j, regs.leer32(0x63_0050 + i * 0x800 + j));
        }
    }
    for i in 0..4usize {
        regs.escribir32(0x64_0010 + i * 4, regs.leer32(0x62_e000 + i * 4));
    }
    regs.cambiar32(0x61_0078, 0x0000_0001, 0x0000_0001);
    regs.escribir32(0x61_0010, 0x0000_0008 | 0x0000_0001);
    regs.escribir32(0x61_0014, (instancia.direccion >> 16) as u32);
    regs.escribir32(0x61_1cf0, 0x0000_0187);
    regs.escribir32(0x61_1db0, 0x0000_0187);
    regs.escribir32(0x61_1cec, recursos.cabezas << 16 | 0x0000_0001);
    regs.escribir32(0x61_1dac, 0);
    regs.escribir32(0x61_1ce8, recursos.ventanas);
    regs.escribir32(0x61_1da8, 0);
    regs.escribir32(0x61_1ce4, recursos.ventanas);
    regs.escribir32(0x61_1da4, 0);
    for h in recursos.cabezas() {
        let d = usize::from(h) * 4;
        regs.escribir32(0x61_1cc0 + d, 0x0000_0004);
        regs.escribir32(0x61_1d80 + d, 0);
    }
    regs.escribir32(0x61_1cf4, 0);
    regs.escribir32(0x61_1db4, 0);
    Ok(())
}

/// Deja de pedir avisos.
pub fn callar(regs: &Registros, generacion: Generacion) {
    match generacion {
        Generacion::NvDisplay => regs.escribir32(0x61_1db0, 0),
        _ => regs.escribir32(0x61_00b0, 0),
    }
}

/// Las partes del supervisor que están esperando (bits 0 a 2).
pub fn supervisor(regs: &Registros, generacion: Generacion) -> u32 {
    match generacion {
        Generacion::NvDisplay => {
            let estado = regs.leer32(0x61_1c30) & 0x07;
            if estado != 0 {
                regs.escribir32(0x61_1860, estado);
            }
            estado
        }
        _ => {
            let estado = regs.leer32(0x61_00ac) & 0x07;
            if estado != 0 {
                regs.escribir32(0x61_00ac, estado);
            }
            estado
        }
    }
}

/// Qué hay que hacer en la cabeza `h` en este paso del supervisor.
pub fn pedido(regs: &Registros, generacion: Generacion, h: u8) -> u32 {
    match generacion {
        Generacion::NvDisplay => regs.leer32(0x61_07ac + usize::from(h) * 4),
        _ => regs.leer32(0x61_01d4 + usize::from(h) * 0x800),
    }
}

/// Termina un paso del supervisor: el motor sigue.
pub fn seguir(regs: &Registros, generacion: Generacion, recursos: &Recursos) {
    for h in recursos.cabezas() {
        match generacion {
            Generacion::NvDisplay => regs.escribir32(0x61_07ac + usize::from(h) * 4, 0),
            _ => regs.escribir32(0x61_01d4 + usize::from(h) * 0x800, 0),
        }
    }
    match generacion {
        Generacion::NvDisplay => regs.escribir32(0x61_07a8, 0x8000_0000),
        _ => regs.escribir32(0x61_01d0, 0x8000_0000),
    }
}

/// Los errores que el motor dio por sus órdenes, ya limpiados.
pub fn errores(regs: &Registros, generacion: Generacion) -> Vec<String> {
    let mut lista = Vec::new();
    match generacion {
        Generacion::NvDisplay => {
            // Excepciones: el núcleo y los punteros (0x611854), las ventanas
            // (0x61184c) y sus posiciones (0x611850).
            let otras = regs.leer32(0x61_1854);
            let ventanas = regs.leer32(0x61_184c);
            let posiciones = regs.leer32(0x61_1850);
            let mut canales = Vec::new();
            if otras & 1 != 0 {
                canales.push(0usize);
            }
            for i in 0..8usize {
                if ventanas & (1 << i) != 0 {
                    canales.push(1 + i);
                }
                if posiciones & (1 << i) != 0 {
                    canales.push(33 + i);
                }
                if otras & (0x1_0000 << i) != 0 {
                    canales.push(73 + i);
                }
            }
            if otras != 0 {
                regs.escribir32(0x61_1854, otras);
            }
            if ventanas != 0 {
                regs.escribir32(0x61_184c, ventanas);
            }
            if posiciones != 0 {
                regs.escribir32(0x61_1850, posiciones);
            }
            for canal in canales {
                let base = 0x61_1020 + canal * 12;
                let estado = regs.leer32(base);
                lista.push(format!(
                    "NVDisplay, canal {canal}: método {:#06x}, motivo {}, dato {:#010x}",
                    (estado & 0x0fff) << 2,
                    (estado & 0x7000) >> 12,
                    regs.leer32(base + 4)
                ));
                regs.escribir32(base, 0x9000_0000);
            }
        }
        _ => {
            let canales = regs.leer32(0x61_009c);
            for canal in 0..17usize {
                if canales & (1 << canal) == 0 {
                    continue;
                }
                let base = 0x61_01f0 + canal * 12;
                let estado = regs.leer32(base);
                lista.push(format!(
                    "EVO, canal {canal}: método {:#06x}, motivo {}, dato {:#010x}, código {:#010x}",
                    estado & 0x0ffc,
                    (estado & 0x7000) >> 12,
                    regs.leer32(base + 4),
                    regs.leer32(base + 8)
                ));
                regs.escribir32(0x61_009c, 1 << canal);
                regs.escribir32(base, 0x9000_0000);
            }
        }
    }
    lista
}

/// Línea que está barriendo la cabeza `h` ahora.
pub fn linea(regs: &Registros, generacion: Generacion, h: u8) -> u32 {
    let base = match generacion {
        Generacion::NvDisplay => 0x61_6330,
        _ => 0x61_6340,
    };
    regs.leer32(base + usize::from(h) * 0x800) & 0xffff
}
