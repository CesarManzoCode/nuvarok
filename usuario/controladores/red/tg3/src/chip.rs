//! El reinicio del chip y la puesta a punto de sus bloques.

use alloc::format;

use controlador::pci::Capacidades;
use controlador::{Con, Fallo, espera};

use crate::acceso::Acceso;
use crate::ident::{Asic, Tso};
use crate::regs::*;

/// Con quién comparte el chip y cómo está el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gestion {
    /// El firmware de gestión ASF usa el puerto.
    pub asf: bool,
    /// El firmware de arranque contestó a la firma.
    pub arranque: bool,
}

/// Espera a que el firmware de gestión tome el aviso anterior y le manda otro.
pub fn aviso_fw(a: &Acceso, orden: u32, dato: Option<u32>) {
    let libre = || a.leer(0x6810) & 0x4000 == 0;
    espera::hasta(2500, libre);
    a.sram_escribir(0xb78, orden);
    if let Some(d) = dato {
        a.sram_escribir(0xb7c, 4);
        a.sram_escribir(0xb80, d);
    }
    a.poner(0x6810, 0x4000);
}

/// Antes de reiniciar: se le avisa al firmware qué pasa (`estado`: `DRV_*`).
pub fn avisar_antes(a: &Acceso, g: Gestion, estado: u32) {
    if g.asf && a.ape.is_none() {
        // Que pause mientras se reinicia.
        aviso_fw(a, 2, None);
        espera::hasta(2500, || a.leer(0x6810) & 0x4000 == 0);
    }
    a.sram_escribir(SRAM_FW_MBOX, FIRMA_FW);
    if g.asf && a.chip.g5750() {
        a.sram_escribir(SRAM_FW_DRV_STATE, estado);
    }
}

/// Reinicia el núcleo del chip y espera al firmware de arranque.
pub fn reiniciar(a: &Acceso, fibra: bool) -> Result<Gestion, Fallo> {
    let chip = a.chip;
    let presente = a.config_leer(0)?;
    if presente == u32::MAX {
        return Err(Fallo::ausente("reiniciar el chip"));
    }
    a.ape_tomar(1);
    let mut guardado = [0u32; 15];
    for (i, g) in guardado.iter_mut().enumerate() {
        *g = a.config_leer(4 + 4 * i as u32)?;
    }
    let host = a.config_leer(PCI_MISC_HOST_CTRL)?;
    let memarb = a.leer(MEMARB_MODE);
    if chip.asic == Asic::A5752 || chip.g5755() {
        a.escribir(GRC_FASTBOOT_PC, 0);
    }
    let mut v = MISC_CORECLK_RESET;
    if a.pcie && chip.rev != 0x4000 {
        a.escribir(GRC_MISC_CFG, 1 << 29);
        v |= 1 << 29;
    }
    if chip.asic == Asic::A5906 {
        a.poner(VCPU_STATUS, VCPU_DRV_RESET);
        a.quitar(GRC_VCPU_EXT_CTRL, VCPU_HALT_CPU);
    }
    if chip.g5705() && !chip.cpmu() {
        v |= MISC_KEEP_GPHY_POWER;
    }
    a.escribir(GRC_MISC_CFG, v);
    espera::pausa_us(120);
    let _ = a.config_leer(PCI_ORDEN);
    espera::pausa_us(120);
    for (i, g) in guardado.iter().enumerate() {
        a.config_escribir(4 + 4 * i as u32, *g)?;
    }
    a.config_escribir(PCI_MISC_HOST_CTRL, host)?;
    if a.pcie {
        if let Some(c) = Capacidades::de(&a.aparato).buscar(0x10)? {
            let caps = Capacidades::de(&a.aparato);
            // Sin orden relajado, sin «no snoop» y, donde no hay CPMU, carga de
            // 128 bytes; después se borran los errores anotados.
            let mut control = caps.leer16(c + 8)? & !(1 << 4 | 1 << 11);
            if !chip.cpmu() {
                control &= !(7 << 5);
            }
            caps.escribir16(c + 8, control)?;
            caps.escribir16(c + 0xa, 0xf)?;
        }
    }
    let modo = if chip.clase_5780() { memarb } else { 0 };
    a.escribir(MEMARB_MODE, modo | 2);

    let arranque = if chip.asic == Asic::A5906 {
        espera::exigir("que el firmware del BCM5906 arranque", 20_000, || a.leer(VCPU_STATUS) & VCPU_INIT_DONE != 0)?;
        true
    } else {
        // Sin firmware de arranque el chip funciona igual: se anota.
        espera::hasta(1_000_000, || a.sram_leer(SRAM_FW_MBOX) == !FIRMA_FW)
    };
    a.escribir(GRC_MODE, GRC_SWAP);
    a.fijar(MAC_MODE, if fibra { MODE_PORT_TBI } else { 0 }, 40);
    a.ape_soltar(1);
    if a.pcie && chip.rev != 0x4000 && chip.asic != Asic::A5785 && !chip.g57765() {
        a.poner(0x7c00, 1 << 25);
    }
    if chip.asic == Asic::A5762 {
        a.poner(CPMU_CLOCK_ORIDE, 1 << 13);
    }
    let asf = a.sram_leer(SRAM_DATA_SIG) == FIRMA_FW && a.sram_leer(SRAM_DATA_CFG) & CFG_ASF != 0;
    Ok(Gestion { asf, arranque })
}

/// Carga el arreglo del 5701 A0 en sus dos procesadores (`tigon/tg3.bin`:
/// versión, dirección, largo y palabras, en orden de red).
pub fn firmware_5701_a0(a: &Acceso, imagen: &[u8]) -> Result<(), Fallo> {
    let palabra = |n: usize| imagen.get(4 * n..4 * n + 4).and_then(|t| t.try_into().ok()).map(u32::from_be_bytes);
    let (Some(base), Some(datos)) = (palabra(1), imagen.get(12..)) else {
        return Err(Fallo::protocolo("tigon/tg3.bin es más corto que su cabecera"));
    };
    if datos.len() as u64 + u64::from(base & 0xffff) > u64::from(CPU_SCRATCH_LARGO) {
        return Err(Fallo::protocolo(format!("tigon/tg3.bin no cabe: {} bytes en {:#x}", datos.len(), base)));
    }
    for (cpu, memoria) in [(RX_CPU, RX_CPU_SCRATCH), (TX_CPU, TX_CPU_SCRATCH)] {
        detener_cpu(a, cpu)?;
        for d in (0..CPU_SCRATCH_LARGO).step_by(4) {
            a.indirecto_escribir(memoria + d, 0);
        }
        a.escribir(cpu + CPU_STATE, u32::MAX);
        a.poner(cpu + CPU_MODE, CPU_HALT);
        for (n, t) in datos.chunks_exact(4).enumerate() {
            let v = t.try_into().map(u32::from_be_bytes).unwrap_or(0);
            a.indirecto_escribir(memoria + (base & 0xffff) + 4 * n as u32, v);
        }
    }
    let arrancado = espera::hasta(5000, || {
        a.escribir(RX_CPU + CPU_STATE, u32::MAX);
        if a.leer(RX_CPU + CPU_PC) == base {
            return true;
        }
        a.escribir(RX_CPU + CPU_MODE, CPU_HALT);
        a.fijar(RX_CPU + CPU_PC, base, 1000);
        false
    });
    if !arrancado {
        return Err(Fallo::protocolo(format!(
            "el procesador de recepción no toma el firmware: PC {:#x}, se esperaba {:#x}",
            a.leer(RX_CPU + CPU_PC),
            base
        )));
    }
    a.escribir(RX_CPU + CPU_STATE, u32::MAX);
    a.fijar(RX_CPU + CPU_MODE, 0, 10);
    Ok(())
}

/// El programa de segmentación y su cabecera (`versión, dirección, largo`).
/// El largo incluye las variables sin valor inicial, que no vienen.
pub fn programa_tso(imagen: &[u8]) -> Option<(u32, u32)> {
    let palabra = |n: usize| imagen.get(4 * n..4 * n + 4).and_then(|t| t.try_into().ok()).map(u32::from_be_bytes);
    let (base, largo) = (palabra(1)?, palabra(2)?);
    let datos = u32::try_from(imagen.len().checked_sub(12)?).ok()?;
    let fin = (base & 0xffff).checked_add(largo)?;
    (datos % 4 == 0 && datos <= largo && fin <= CPU_SCRATCH_LARGO).then_some((base, largo))
}

/// Carga la segmentación por firmware: en el 5705 la ejecuta el procesador de
/// recepción; en el 5703 y el 5704, el de envío.
pub fn firmware_tso(a: &Acceso, imagen: &[u8]) -> Result<(), Fallo> {
    let Some((base, largo)) = programa_tso(imagen) else {
        return Err(Fallo::protocolo("el firmware de segmentación no cuadra con su cabecera"));
    };
    let en_bufers = a.chip.asic == Asic::A5705;
    let (cpu, memoria, borrar) = if en_bufers {
        (RX_CPU, SRAM_MBUF_5705, largo)
    } else {
        (TX_CPU, TX_CPU_SCRATCH, CPU_SCRATCH_LARGO)
    };
    let escribir = |d: u32, v: u32| {
        if en_bufers {
            a.sram_escribir(d, v)
        } else {
            a.indirecto_escribir(d, v)
        }
    };
    detener_cpu(a, cpu)?;
    for d in (0..borrar).step_by(4) {
        escribir(memoria + d, 0);
    }
    a.escribir(cpu + CPU_STATE, u32::MAX);
    a.poner(cpu + CPU_MODE, CPU_HALT);
    for (n, t) in imagen.get(12..).unwrap_or(&[]).chunks_exact(4).enumerate() {
        let v = t.try_into().map(u32::from_be_bytes).unwrap_or(0);
        escribir(memoria + (base & 0xffff) + 4 * n as u32, v);
    }
    a.escribir(cpu + CPU_STATE, u32::MAX);
    a.fijar(cpu + CPU_PC, base, 40);
    let puesto = espera::hasta(5000, || {
        if a.leer(cpu + CPU_PC) == base {
            return true;
        }
        a.escribir(cpu + CPU_STATE, u32::MAX);
        a.escribir(cpu + CPU_MODE, CPU_HALT);
        a.fijar(cpu + CPU_PC, base, 1000);
        false
    });
    if !puesto {
        return Err(Fallo::protocolo(format!(
            "el procesador del chip no toma el firmware de segmentación: PC {:#x}, se esperaba {:#x}",
            a.leer(cpu + CPU_PC),
            base
        )));
    }
    a.escribir(cpu + CPU_STATE, u32::MAX);
    a.fijar(cpu + CPU_MODE, 0, 40);
    Ok(())
}

fn detener_cpu(a: &Acceso, cpu: usize) -> Result<(), Fallo> {
    let bien = espera::hasta(10_000, || {
        a.escribir(cpu + CPU_STATE, u32::MAX);
        a.escribir(cpu + CPU_MODE, CPU_HALT);
        a.leer(cpu + CPU_MODE) & CPU_HALT != 0
    });
    if !bien {
        return Err(Fallo::plazo(&format!("detener el procesador en {:#x}", cpu)));
    }
    a.escribir(NVRAM_SWARB, SWARB_CLR0);
    Ok(())
}

/// Apaga en orden los bloques que mueven datos. Los que no paren a tiempo se
/// dicen y los deja quietos el reinicio.
pub fn detener(a: &Acceso) -> Option<alloc::string::String> {
    const BLOQUES: [usize; 14] = [
        RCVBDI_MODE, RCVLPC_MODE, RCVDBDI_MODE, RCVDCC_MODE, RCVCC_MODE, SNDBDS_MODE, SNDBDI_MODE, SNDDATAI_MODE, RDMAC_MODE,
        SNDDATAC_MODE, SNDBDC_MODE, HOSTCC_MODE, WDMAC_MODE, MBFREE_MODE,
    ];
    a.quitar(MAC_RX_MODE, RX_MODE_ENABLE);
    a.fijar(MAC_MODE, a.leer(MAC_MODE) & !(MODE_TDE | MODE_RDE | MODE_FHDE), 40);
    a.quitar(MAC_TX_MODE, TX_MODE_ENABLE);
    let mut pegados = alloc::string::String::new();
    for b in BLOQUES {
        // Los chips 5705 en adelante no tienen este.
        if b == MBFREE_MODE && a.chip.g5705() {
            continue;
        }
        a.quitar(b, 2);
        if !espera::hasta(1000, || a.leer(b) & 2 == 0) {
            pegados.push_str(&format!(" {:#x}", b));
        }
    }
    a.escribir(FTQ_RESET, u32::MAX);
    a.escribir(FTQ_RESET, 0);
    (!pegados.is_empty()).then(|| format!("no pararon los bloques en:{}", pegados))
}

/// Las marcas de agua del reparto de búferes internos.
fn marcas(a: &Acceso, grande: bool) -> (u32, u32, u32) {
    let c = a.chip;
    if c.g57765() {
        if grande { (0, 0x7e, 0xea) } else { (0, 0x2a, 0xa0) }
    } else if c.g5705() {
        if grande {
            (0, 0x4b, 0x96)
        } else if c.asic == Asic::A5906 {
            (0, 4, 0x10)
        } else {
            (0, 0x10, 0x60)
        }
    } else if grande {
        (0x130, 0x98, 0x17c)
    } else {
        (0x50, 0x20, 0x60)
    }
}

/// El control de DMA según el bus.
fn dma_rw(a: &Acceso) -> u32 {
    let c = a.chip;
    let mut v = 0x7 << 28 | 0x6 << 24;
    if c.g57765() {
        return v;
    }
    let pcix = !a.pcie && a.config_leer(PCI_PCISTATE as u32).is_ok_and(|e| e & PCISTATE_CONV_PCI == 0);
    if a.pcie {
        v |= 0x0018_0000;
    } else if !pcix {
        v |= if matches!(c.asic, Asic::A5705 | Asic::A5750) { 0x003f_0000 } else { 0x003f_000f };
    } else if matches!(c.asic, Asic::A5703 | Asic::A5704) {
        let lectura = if c.asic == Asic::A5703 { 4 } else { 7 };
        v |= lectura << 16 | 3 << 19 | 1 << 23;
        v &= !0xf;
    } else if c.asic == Asic::A5780 {
        v |= 0x0014_4000;
    } else if c.asic == Asic::A5714 {
        v |= 0x0014_8000;
    } else {
        v |= 0x001b_000f;
    }
    if c.viejo() {
        v |= 0x00c0_0000;
    }
    v
}

/// Relojes y enlace PCIe antes de encender los bloques.
pub fn preparar_bus(a: &Acceso) {
    let c = a.chip;
    // 5784 A: sin ahorro que mire el enlace, y el reloj del MAC a 6,25 MHz.
    if c.rev >> 8 == 0x57840 {
        a.quitar(CPMU_CTRL, 0x0600);
        for r in [0x3604, 0x3610, 0x361c] {
            a.escribir(r, a.leer(r) & !0x001f_0000 | 0x0013_0000);
        }
    }
    if c.asic == Asic::A57780 {
        a.escribir(0x7d28, a.leer(0x7d28) & !0xff00 | 0xff00 | 0x0100_0000);
        a.escribir(0x7e70, a.leer(0x7e70) & !0x1f | 0x0c);
        a.escribir(0x0110, u32::MAX);
        a.escribir(0x7d54, a.leer(0x7d54) & !0x0008 | 0x0080);
    }
    if c.clase_57765() {
        a.escribir(0x3604, a.leer(0x3604) & !0x001f_0000 | 0x0013_0000);
    }
    if !c.cpmu() && !a.pcie {
        a.fijar(PCI_CLOCK_CTRL, a.leer(PCI_CLOCK_CTRL) | 0x8000_0000, 0);
    }
    if a.ape.is_some() {
        a.poner(PCI_PCISTATE, PCISTATE_APE_ALLOW);
    }
    // 5704 B: bits de la MSI.
    if c.rev >> 8 == 0x21 {
        a.poner(0x64, 1 << 26 | 1 << 28 | 1 << 29);
    }
}

/// Modos generales, reparto de memoria interna y marcas. `grande`: MTU mayor
/// que 1500.
pub fn preparar_memoria(a: &Acceso, grande: bool, programa: Option<u32>) -> Result<(), Fallo> {
    let c = a.chip;
    if c.g57765() {
        let mut v = a.leer(PCI_DMA_RW_CTRL) & !1;
        if c.rev == 0x5778_5000 {
            v &= !0x0380;
        }
        if !c.clase_57765() && !matches!(c.asic, Asic::A5717 | Asic::A5762) {
            v |= 0x80;
        }
        a.escribir(PCI_DMA_RW_CTRL, v | dma_rw(a));
    } else if !matches!(c.asic, Asic::A5784 | Asic::A5761) {
        a.escribir(PCI_DMA_RW_CTRL, dma_rw(a));
    }
    let mut grc = GRC_SWAP | GRC_HOST_STACKUP | GRC_HOST_SENDBDS | GRC_NO_TX_PHDR | GRC_IRQ_ON_MAC_ATTN;
    if matches!(c.rev, 0x0571_9000 | 0x0572_0000) {
        grc |= GRC_IRQ_ON_FLOW_ATTN;
    }
    a.escribir(GRC_MODE, grc);
    // Preescalador para el reloj de 66 MHz.
    a.escribir(GRC_MISC_CFG, a.leer(GRC_MISC_CFG) & !0xff | 65 << 1);
    if !c.g5750() && c.asic != Asic::A5705 {
        a.escribir(BUFMGR_MB_POOL_ADDR, 0x8000);
        a.escribir(BUFMGR_MB_POOL_SIZE, if c.asic == Asic::A5704 { 0x10000 } else { 0x18000 });
        a.escribir(BUFMGR_DESC_POOL_ADDR, 0x2000);
        a.escribir(BUFMGR_DESC_POOL_SIZE, 0x2000);
    } else if c.asic == Asic::A5705
        && let Some(n) = programa
    {
        let n = n.min(SRAM_MBUF_5705_LARGO / 2).next_multiple_of(0x80);
        a.escribir(BUFMGR_MB_POOL_ADDR, SRAM_MBUF_5705 + n);
        a.escribir(BUFMGR_MB_POOL_SIZE, SRAM_MBUF_5705_LARGO - n - 0xa00);
    }
    let (rdma, macrx, alta) = marcas(a, grande);
    a.escribir(BUFMGR_MB_RDMA_LOW, rdma);
    a.escribir(BUFMGR_MB_MACRX_LOW, macrx);
    a.escribir(BUFMGR_MB_HIGH, alta);
    a.escribir(BUFMGR_DMA_LOW, 5);
    a.escribir(BUFMGR_DMA_HIGH, 10);
    let mut v = 2 | 4;
    if c.asic == Asic::A5719 {
        v |= 0x8000_0000;
    }
    if matches!(c.asic, Asic::A5717 | Asic::A5762) || matches!(c.rev, 0x0571_9000 | 0x0572_0000) {
        v |= 0x10;
    }
    a.escribir(BUFMGR_MODE, v);
    espera::exigir("que el reparto de búferes del chip encienda", 20_000, || a.leer(BUFMGR_MODE) & 2 != 0)
        .con("BUFMGR")?;
    if c.rev == 0xc001 {
        a.escribir(ISO_PKT_TX, a.leer(ISO_PKT_TX) & !3 | 2);
    }
    Ok(())
}

/// El modo del motor de lectura según el chip.
fn modo_rdma(a: &Acceso, grande: bool, tso: Option<Tso>) -> u32 {
    let c = a.chip;
    let mut v = 0x03fe;
    if c.asic == Asic::A5717 {
        v |= 0x0100_0000;
    }
    if matches!(c.asic, Asic::A5784 | Asic::A5785 | Asic::A57780) {
        v |= 0x3800;
    }
    if c.asic == Asic::A5705 && c.rev != 0x3000 {
        if tso == Some(Tso::Firmware) {
            v |= 0x0002_0000;
        } else if a.leer(PCI_PCISTATE) & 0x08 == 0 {
            v |= 0x0003_0000;
        }
    }
    if a.pcie {
        v |= 0x0003_0000;
    }
    if c.asic == Asic::A57766 && !grande {
        v |= 0x0080_0000;
    }
    if matches!(tso, Some(Tso::Uno | Tso::Dos | Tso::Tres)) {
        v |= 0x0800_0000;
    }
    if c.g57765() || matches!(c.asic, Asic::A5785 | Asic::A57780) {
        v |= 0x1000_0000;
    }
    if matches!(c.asic, Asic::A5720 | Asic::A5762) {
        v |= a.leer(RDMAC_MODE) & 0x2000_0000;
    }
    v
}

/// Enciende el motor de interrupciones, el DMA y las colas internas.
pub fn encender_bloques(a: &Acceso, grande: bool, anillo_largo: bool, tso: Option<Tso>, varias_de_envio: bool) {
    let c = a.chip;
    let rdma = modo_rdma(a, grande, tso);
    if matches!(c.asic, Asic::A5761 | Asic::A5784 | Asic::A5785 | Asic::A57780) || c.g57765() {
        let r = if c.asic == Asic::A5762 { RDMA_RSRVCTRL_2 } else { RDMA_RSRVCTRL };
        let mut v = a.leer(r);
        if c.rev == 0x0571_9000 || c.asic == Asic::A5762 {
            v &= !(0xffe0_0000 | 0x000f_f000 | 0x0ff0);
            v |= 0x2800_0000 | 0x000c_0000 | 0x0c00;
        }
        a.escribir(r, v | 4);
    }
    if matches!(c.asic, Asic::A5719 | Asic::A5720 | Asic::A5762) {
        let r = if c.asic == Asic::A5762 { LSO_CRPTEN_2 } else { LSO_CRPTEN };
        a.poner(r, 0x0003_0000 | 0x000c_0000);
    }
    if c.g5750() {
        a.quitar(RCVLPC_STATS_ENABLE, 0x0004_0000);
    } else {
        a.escribir(RCVLPC_STATS_ENABLE, 0x00ff_ffff);
    }
    a.escribir(RCVLPC_STATSCTRL, 1);
    a.escribir(SNDDATAI_STATSENAB, 0x00ff_ffff);
    a.escribir(SNDDATAI_STATSCTRL, 3);
    a.escribir(RCVCC_MODE, 2 | 4);
    a.escribir(RCVLPC_MODE, 2);
    if !c.g5705() {
        a.escribir(RCVLSC_MODE, 2 | 4);
        a.fijar(DMAC_MODE, 2, 40);
    }
    let mut w = 0x03fe;
    if c.asic == Asic::A5705
        && c.rev != 0x3000
        && a.leer(PCI_PCISTATE) & 0x08 == 0
    {
        w |= 0x400;
    }
    if c.g5755() {
        w |= 0x2000_0000;
    }
    if c.asic == Asic::A5785 {
        w |= 0xc000_0000;
    }
    a.fijar(WDMAC_MODE, w, 40);
    a.fijar(RDMAC_MODE, rdma, 40);
    // 5719 y 5720: con un canal que anuncia más que la trama mayor, su motor
    // de lectura necesita el arreglo.
    if matches!(c.asic, Asic::A5719 | Asic::A5720) && (0..4).any(|i| a.leer(RDMA_LENGTH + 4 * i) > 9000) {
        a.poner(LSO_CRPTEN, if c.asic == Asic::A5719 { 0x0001_0000 } else { 0x0002_0000 });
    }
    a.escribir(RCVDCC_MODE, 2 | 4);
    if !c.g5705() {
        a.escribir(MBFREE_MODE, 2);
    }
    a.escribir(SNDDATAC_MODE, if c.asic == Asic::A5761 { 2 | 0x10 } else { 2 });
    a.escribir(SNDBDC_MODE, 2 | 4);
    a.escribir(RCVBDI_MODE, 2 | 4);
    let mut v = 2 | 0x10;
    if anillo_largo {
        v |= 0x0001_0000;
    }
    a.escribir(RCVDBDI_MODE, v);
    let por_hardware = matches!(tso, Some(Tso::Uno | Tso::Dos | Tso::Tres));
    a.escribir(SNDDATAI_MODE, if por_hardware { 2 | 8 } else { 2 });
    a.escribir(SNDBDI_MODE, if varias_de_envio { 2 | 4 | 0x20 } else { 2 | 4 });
    a.escribir(SNDBDS_MODE, 2 | 4);
}
