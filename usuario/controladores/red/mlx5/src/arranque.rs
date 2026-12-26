//! El arranque del firmware y su apagado (PRM, «Initialization and Teardown»):
//! cola de órdenes, `ENABLE_HCA`, `ISSI`, páginas, capacidades e `INIT_HCA`.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo, espera};

use crate::campos::{self, Entrada, be32};
use crate::fw::Firmware;
use crate::ordenes::{ColaOrdenes, op};
use crate::paginas::Paginas;

/// Registros del segmento de arranque (BAR 0).
const REVISION_FW: usize = 0x00;
const REVISION_ORDENES: usize = 0x04;
const COLA_ALTA: usize = 0x10;
const COLA_BAJA: usize = 0x14;
const INICIANDO: usize = 0x1fc;
/// Búfer de salud y contador de vida.
const SALUD: usize = 0x200;
pub const VIDA: usize = 0x1010;
/// La interfaz de órdenes que se sabe hablar.
const REVISION_CONOCIDA: u32 = 5;
/// Plazos: el firmware al encenderse y sus órdenes.
const PLAZO_PREVIO_US: u64 = 5_000_000;
const PLAZO_INICIO_US: u64 = 30_000_000;
const PLAZO_ORDEN_INICIO_US: u64 = 60_000_000;
pub const PLAZO_ORDEN_US: u64 = 10_000_000;
/// Versión que se le dice al firmware.
const VERSION: &[u8] = b"Nuvarok,ctl-red-mlx5,1.0";

/// Registro de 32 bits del segmento de arranque, que es big-endian.
pub fn leer(regs: &Registros, en: usize) -> u32 {
    u32::from_be(regs.leer32(en))
}

/// Versión del firmware: mayor, menor y revisión.
pub fn version(regs: &Registros) -> (u32, u32, u32) {
    let a = leer(regs, REVISION_FW);
    let b = leer(regs, REVISION_ORDENES);
    (a & 0xffff, a >> 16, b & 0xffff)
}

/// `true` si el aparato dice que la interfaz del NIC está apagada: pasó algo
/// grave.
pub fn interfaz_apagada(regs: &Registros) -> bool {
    // Bits 10:8: 0 entera, 1 apagada, 2 sin memoria propia, 7 reinicio.
    matches!(leer(regs, COLA_BAJA) >> 8 & 7, 1 | 7)
}

/// El motivo que dejó el firmware en su búfer de salud, si pide reinicio o hay
/// un síndrome; con todo lo que trae.
pub fn salud(regs: &Registros) -> Option<alloc::string::String> {
    let pide = leer(regs, SALUD + 0x38) >> 31 != 0;
    let indices = leer(regs, SALUD + 0x3c);
    let sindrome = indices >> 16 & 0xff;
    if sindrome == 0 || indices == u32::MAX {
        return None;
    }
    let afirmaciones: Vec<u32> = (0..5).map(|i| leer(regs, SALUD + i * 4)).collect();
    Some(format!(
        "síndrome {:#04x} (extendido {:#06x}, irisc {}), {}assert {:#010x?}, salida {:#010x}, llamada {:#010x}, firmware {:#010x}, equipo {:#010x}",
        sindrome,
        indices & 0xffff,
        indices >> 24,
        if pide { "pide reinicio, " } else { "" },
        afirmaciones,
        leer(regs, SALUD + 0x20),
        leer(regs, SALUD + 0x24),
        leer(regs, SALUD + 0x30),
        leer(regs, SALUD + 0x34)
    ))
}

/// El firmware pide que se reinicie la función: deja un síndrome y el bit de
/// pedido. Un síndrome sin ese bit es solo un aviso.
pub fn pide_reinicio(regs: &Registros) -> bool {
    let indices = leer(regs, SALUD + 0x3c);
    indices != u32::MAX && indices >> 16 & 0xff != 0 && leer(regs, SALUD + 0x38) >> 31 != 0
}

fn esperar_firmware(regs: &Registros, plazo: u64) -> Result<(), Fallo> {
    espera::exigir("el firmware no terminó de arrancar", plazo, || leer(regs, INICIANDO) >> 31 == 0)
}

/// Capacidades vigentes del tipo `tipo` (0 generales, 1 Ethernet, 7 tablas de
/// flujo del NIC): los bytes de la unión de capacidades.
pub fn capacidades(fw: &mut Firmware, tipo: u16) -> Result<Vec<u8>, Fallo> {
    let r = fw.orden(Entrada::nueva(op::QUERY_HCA_CAP, 16).modo(tipo << 1 | 1), 0x1010)?;
    Ok(r.get(16..).map(<[u8]>::to_vec).unwrap_or_default())
}

/// Enciende la cola de órdenes. Todavía no le presta nada al firmware.
pub fn preparar(regs: Registros, dma: Dma) -> Result<Firmware, Fallo> {
    if leer(&regs, REVISION_FW) == u32::MAX {
        return Err(Fallo::ausente("leer la versión del firmware"));
    }
    esperar_firmware(&regs, PLAZO_PREVIO_US)?;
    let revision = leer(&regs, REVISION_ORDENES) >> 16;
    if revision != REVISION_CONOCIDA {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("la interfaz de órdenes del firmware es la {} y se habla la {}", revision, REVISION_CONOCIDA),
        ));
    }
    let tamanos = leer(&regs, COLA_BAJA) & 0xff;
    let cola = ColaOrdenes::nueva(&dma, tamanos >> 4, tamanos & 0x0f)?;
    let bus = cola.bus();
    // La mitad alta primero; con la interfaz completa (bits 9:8 en 0).
    regs.escribir32(COLA_ALTA, ((bus >> 32) as u32).to_be());
    controlador::pci::dma::barrera();
    regs.escribir32(COLA_BAJA, (bus as u32).to_be());
    controlador::pci::dma::barrera();
    esperar_firmware(&regs, PLAZO_INICIO_US)?;

    Ok(Firmware {
        regs,
        dma,
        cola,
        paginas: Paginas::default(),
        eq: None,
        sucesos: Vec::new(),
        plazo_us: PLAZO_ORDEN_INICIO_US,
        quejas: Vec::new(),
    })
}

/// Deja el firmware listo (`INIT_HCA`) y devuelve sus capacidades generales.
/// Si falla, hay que reiniciar la función antes de soltar `fw`: puede tener
/// páginas prestadas.
pub fn encender(fw: &mut Firmware) -> Result<Vec<u8>, Fallo> {
    fw.orden(Entrada::nueva(op::ENABLE_HCA, 16), 16)?;

    // Versión de la interfaz (ISSI): la 1 si la admite.
    match fw.orden(Entrada::nueva(op::QUERY_ISSI, 16), 0x70) {
        Ok(r) => {
            let admitidas = be32(&r, 0x6c);
            if admitidas & 2 != 0 {
                fw.orden(Entrada::nueva(op::SET_ISSI, 16).campo((0x50, 16), 1), 16)?;
            } else if admitidas & 1 == 0 {
                return Err(Fallo::no_soportado("la versión de la interfaz del firmware (ISSI)"));
            }
        }
        // Un firmware viejo no conoce la orden: habla la 0.
        Err(f) if !fw.cola.rota => fw.quejas.push(format!("sin consulta de ISSI: {}", f)),
        Err(f) => return Err(f),
    }
    fw.satisfacer(1)?;

    let generales = capacidades(fw, 0)?;
    let mut ajuste = Entrada::nueva(op::SET_HCA_CAP, 0x1010);
    campos::bytes(&mut ajuste.0, 16, generales.get(..0x100).unwrap_or(&[]));
    // Sin firma en las órdenes, páginas UAR de 4 KiB y sin UAR de 4 KiB por
    // página del sistema (aquí son lo mismo).
    let en = |bit: usize| 16 * 8 + bit;
    campos::poner(&mut ajuste.0, (en(0x210), 2), 0);
    campos::poner(&mut ajuste.0, (en(0x240), 1), 0);
    campos::poner(&mut ajuste.0, (en(0x490), 16), 0);
    fw.orden(ajuste, 16)?;

    fw.satisfacer(2)?;
    fw.orden(Entrada::nueva(op::INIT_HCA, 16), 16)?;
    // driver_version
    if campos::leer(&generales, (0x261, 1)) != 0 {
        let mut e = Entrada::nueva(op::SET_DRIVER_VERSION, 0x50);
        campos::bytes(&mut e.0, 16, VERSION);
        if let Err(f) = fw.orden(e, 16) {
            fw.quejas.push(format!("no tomó la versión del controlador: {}", f));
        }
    }
    Ok(generales)
}

/// `TEARDOWN_HCA`, la devolución de las páginas y `DISABLE_HCA`. `Err` si algo
/// no quedó devuelto: entonces hay que reiniciar la función antes de soltar su
/// memoria.
pub fn apagar(fw: &mut Firmware) -> Result<(), Fallo> {
    fw.orden(Entrada::nueva(op::TEARDOWN_HCA, 16), 16)?;
    let plazo = biblioteca::tiempo::monotonico().saturating_add(5_000_000_000);
    while fw.paginas.prestadas() != 0 {
        if fw.recuperar_paginas(0, usize::MAX)? == 0 {
            espera::pausa_ms(10);
        }
        if biblioteca::tiempo::monotonico() > plazo {
            return Err(Fallo::protocolo(format!("el firmware no devolvió {} páginas", fw.paginas.prestadas())));
        }
    }
    fw.orden(Entrada::nueva(op::DISABLE_HCA, 16), 16)?;
    Ok(())
}
