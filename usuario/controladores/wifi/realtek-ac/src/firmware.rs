//! La carga del firmware. En los chips con 3081 va por las páginas reservadas y
//! un DMA interno lo copia a sus memorias; en los de 8051 se escribe por páginas
//! en una ventana de registros.

use alloc::format;
use alloc::string::String;

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Via;
use realtek_wifi::datos::palabra;

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::reg;

const CABECERA_3081: usize = 64;
const SUMA: usize = 8;
const TROZO: usize = 0x1000;
const CABECERA_8051: usize = 32;
const PAGINA_8051: usize = 0x1000;
const VENTANA_8051: u32 = 0x1000;
const PLAZO_DDMA: u64 = 10_000;

/// Versión que dice la cabecera del archivo.
pub fn version(datos: &[u8]) -> String {
    let b = |i: usize| datos.get(i).copied().unwrap_or(0);
    format!("{}.{}", u16::from_le_bytes([b(4), b(5)]), b(6))
}

fn habilitar_cpu(e: &mut Equipo, si: bool) {
    let r = &mut e.regs;
    if si {
        r.poner8(reg::RSV_CTRL + 1, reg::WLMCU_IOIF);
        r.poner8(reg::SYS_FUNC_EN + 1, reg::FEN_CPUEN);
    } else {
        r.quitar8(reg::SYS_FUNC_EN + 1, reg::FEN_CPUEN);
        r.quitar8(reg::RSV_CTRL + 1, reg::WLMCU_IOIF);
    }
}

fn esperar_coexistencia(e: &mut Equipo) -> Result<(), Fallo> {
    e.regs.esperar32("el acceso a la coexistencia LTE", PLAZO_DDMA, reg::LTECOEX_CTRL, reg::LTECOEX_READY, reg::LTECOEX_READY)
}

/// Lo que se cambia mientras dura la descarga, para devolverlo después.
struct Resguardo {
    pq: u8,
    cr: u8,
    pagina1: u16,
    rqpn: u32,
    baliza: u8,
}

fn resguardar(e: &mut Equipo) -> Resguardo {
    let sdio = e.regs.via() == Via::Sdio;
    let r = &mut e.regs;
    let pq = r.l8(reg::TXDMA_PQ_MAP + 1);
    // La cola alta por el mapeo alto, que es por donde van las órdenes.
    r.e8(reg::TXDMA_PQ_MAP + 1, 3 << 6);
    let cr = r.l8(reg::CR);
    r.e8(reg::CR, 0x05);
    r.e32(reg::H2CQ_CSR, reg::H2CQ_FULL);
    let pagina1 = r.l16(reg::FIFOPAGE_INFO);
    let rqpn = r.l32(reg::RQPN_CTRL_2) | reg::LD_RQPN;
    r.e16(reg::FIFOPAGE_INFO, 0x0200);
    r.e32(reg::RQPN_CTRL_2, rqpn);
    if sdio {
        r.l32(realtek_wifi::sdio::FREE_TXPG);
    }
    let baliza = r.l8(reg::BCN_CTRL);
    r.e8(reg::BCN_CTRL, (baliza & !reg::EN_BCN_FUNCTION) | reg::DIS_TSF_UDT);
    Resguardo { pq, cr, pagina1, rqpn, baliza }
}

fn devolver(e: &mut Equipo, g: &Resguardo) {
    let r = &mut e.regs;
    r.e8(reg::TXDMA_PQ_MAP + 1, g.pq);
    r.e8(reg::CR, g.cr);
    r.e32(reg::H2CQ_CSR, reg::H2CQ_FULL);
    r.e16(reg::FIFOPAGE_INFO, g.pagina1);
    r.e32(reg::RQPN_CTRL_2, g.rqpn);
    r.e8(reg::BCN_CTRL, g.baliza);
}

fn a_memoria(e: &mut Equipo, datos: &[u8], destino: u32) -> Result<(), Fallo> {
    let desc = e.par.desc_tx as u32;
    let v = e.regs.l32(reg::DDMA_CH0CTRL);
    e.regs.e32(reg::DDMA_CH0CTRL, v | reg::DDMA_RESET_CHKSUM_STS);
    for (n, trozo) in datos.chunks(TROZO).enumerate() {
        // Por USB un envío de múltiplo de 512 se quedaría esperando: se alarga.
        let largo = if e.regs.via() == Via::Usb && (trozo.len() + e.par.desc_tx) % 512 == 0 { trozo.len() + 1 } else { trozo.len() };
        let mut relleno = alloc::vec![0u8; largo];
        if let Some(d) = relleno.get_mut(..trozo.len()) {
            d.copy_from_slice(trozo);
        }
        e.escribir_reservada(0, &relleno, 0)?;
        e.regs.esperar32("el DMA interno", PLAZO_DDMA, reg::DDMA_CH0CTRL, reg::DDMA_OWN, 0)?;
        let mut control = reg::DDMA_CHKSUM_EN | reg::DDMA_OWN | (trozo.len() as u32 & 0x3ffff);
        if n != 0 {
            control |= reg::DDMA_CHKSUM_CONT;
        }
        e.regs.e32(reg::DDMA_CH0SA, reg::OCPBASE_TXBUF + desc);
        e.regs.e32(reg::DDMA_CH0DA, destino.wrapping_add((n * TROZO) as u32));
        e.regs.e32(reg::DDMA_CH0CTRL, control);
        e.regs.esperar32("el DMA interno", PLAZO_DDMA, reg::DDMA_CH0CTRL, reg::DDMA_OWN, 0)?;
    }
    let mal = e.regs.l32(reg::DDMA_CH0CTRL) & reg::DDMA_CHKSUM_STS != 0;
    let (bajada, suma) = if destino < 0x20_0000 { (1u8 << 3, 1u8 << 4) } else { (1 << 5, 1 << 6) };
    let v = e.regs.l8(reg::MCUFW_CTRL);
    e.regs.e8(reg::MCUFW_CTRL, if mal { (v | bajada) & !suma } else { v | bajada | suma });
    e.regs.comprobar("copiar el firmware")?;
    if mal {
        return Err(Fallo::protocolo(format!("la suma de comprobación del firmware no cuadra en la sección de {:#x}", destino)));
    }
    Ok(())
}

/// Las secciones de la imagen: (desde, largo con su suma, dirección de destino).
fn secciones(datos: &[u8]) -> Result<[(usize, usize, u32); 3], Fallo> {
    if datos.len() < CABECERA_3081 {
        return Err(Fallo::protocolo("firmware más corto que su cabecera"));
    }
    let con_suma = |n: u32| (n as usize).saturating_add(SUMA);
    let dmem = con_suma(palabra(datos, 0x24));
    let imem = con_suma(palabra(datos, 0x30));
    let emem = if datos[0x18] & 0x10 != 0 && palabra(datos, 0x34) != 0 { con_suma(palabra(datos, 0x34)) } else { 0 };
    let total = CABECERA_3081.saturating_add(dmem).saturating_add(imem).saturating_add(emem);
    if total != datos.len() {
        return Err(Fallo::protocolo(format!("el firmware mide {} bytes y su cabecera dice {}", datos.len(), total)));
    }
    let destino = |i: usize| palabra(datos, i) & !(1 << 31);
    Ok([
        (CABECERA_3081, dmem, destino(0x20)),
        (CABECERA_3081 + dmem, imem, destino(0x3c)),
        (CABECERA_3081 + dmem + imem, emem, destino(0x38)),
    ])
}

fn cargar_3081(e: &mut Equipo, datos: &[u8]) -> Result<(), Fallo> {
    let partes = secciones(datos)?;
    esperar_coexistencia(e)?;
    e.regs.e32(reg::LTECOEX_CTRL, 0x800f_0000 | 0x38);
    let coexistencia = e.regs.l32(reg::LTECOEX_RDATA);
    habilitar_cpu(e, false);
    let resguardo = resguardar(e);
    e.regs.quitar8(reg::CPU_DMEM_CON + 2, 1);
    e.regs.quitar8(reg::SYS_CLK_CTRL + 1, (reg::CPU_CLK_EN >> 8) as u8);
    e.regs.poner8(reg::CPU_DMEM_CON + 2, 1);
    e.regs.poner8(reg::SYS_CLK_CTRL + 1, (reg::CPU_CLK_EN >> 8) as u8);
    let v = e.regs.l16(reg::MCUFW_CTRL) & 0x3800;
    e.regs.e16(reg::MCUFW_CTRL, v | u16::from(reg::MCUFWDL_EN));
    let mut copiado = e.regs.comprobar("preparar la descarga");
    for (desde, largo, destino) in partes {
        if largo != 0 && copiado.is_ok() {
            let trozo = datos.get(desde..desde + largo).ok_or_else(|| Fallo::protocolo("sección de firmware fuera del archivo"));
            copiado = trozo.and_then(|t| a_memoria(e, t, destino));
        }
    }
    if let Err(f) = copiado {
        e.regs.quitar8(reg::MCUFW_CTRL, reg::MCUFWDL_EN);
        e.regs.poner8(reg::SYS_FUNC_EN + 1, reg::FEN_CPUEN);
        return Err(f);
    }
    devolver(e, &resguardo);
    e.regs.e32(reg::TXDMA_STATUS, reg::BTI_PAGE_OVF);
    let control = e.regs.l16(reg::MCUFW_CTRL);
    if control & reg::MCUFW_CHECKSUM_OK == reg::MCUFW_CHECKSUM_OK {
        e.regs.e16(reg::MCUFW_CTRL, (control | reg::FWDL_DESCARGA_LISTA) & !u16::from(reg::MCUFWDL_EN));
    }
    habilitar_cpu(e, true);
    esperar_coexistencia(e)?;
    e.regs.e32(reg::LTECOEX_WDATA, coexistencia);
    e.regs.e32(reg::LTECOEX_CTRL, 0xc00f_0000 | 0x38);
    let r = e.regs.esperar32("el arranque del firmware", 100_000, reg::MCUFW_CTRL, reg::FW_LISTO_MASCARA, reg::FW_LISTO);
    if r.is_err() {
        let dbg = e.regs.l32(reg::FW_DBG7);
        if dbg & 0xffff_ff00 == 0xfaaa_aa00 {
            return Err(Fallo::protocolo("el chip rechazó la clave del firmware"));
        }
    }
    r
}

fn escribir_pagina(e: &mut Equipo, pagina: u32, datos: &[u8]) -> Result<(), Fallo> {
    e.regs.poner_campo32(reg::MCUFW_CTRL, 7 << 16, pagina);
    let mut dir = VENTANA_8051;
    for p in datos.chunks(4) {
        let mut w = [0u8; 4];
        w[..p.len()].copy_from_slice(p);
        e.regs.e32(dir, u32::from_le_bytes(w));
        dir += 4;
    }
    e.regs.comprobar("escribir una página de firmware")
}

fn cargar_8051(e: &mut Equipo, datos: &[u8]) -> Result<(), Fallo> {
    let cuerpo = datos.get(CABECERA_8051..).filter(|c| !c.is_empty() && c.len() <= 8 * PAGINA_8051);
    let Some(cuerpo) = cuerpo else {
        return Err(Fallo::protocolo(format!("firmware de 8051 de largo imposible: {} bytes", datos.len())));
    };
    if e.chip() == Chip::R8703b && e.regs.l8(reg::MCUFW_CTRL) & 0x80 != 0 {
        e.regs.e8(reg::MCUFW_CTRL, 0);
    }
    habilitar_cpu(e, false);
    habilitar_cpu(e, true);
    e.regs.poner8(reg::MCUFW_CTRL, reg::MCUFWDL_EN);
    let listo = espera::hasta(200_000, || {
        if e.regs.l8(reg::MCUFW_CTRL) & reg::MCUFWDL_EN != 0 {
            return true;
        }
        e.regs.poner8(reg::MCUFW_CTRL, reg::MCUFWDL_EN);
        false
    });
    if !listo {
        return Err(Fallo::protocolo("el 8051 no abrió la descarga del firmware"));
    }
    e.regs.quitar32(reg::MCUFW_CTRL, 1 << 19);
    e.regs.poner8(reg::MCUFW_CTRL, 1 << 2);
    let mut escrito = Ok(());
    for (n, pagina) in cuerpo.chunks(PAGINA_8051).enumerate() {
        escrito = escrito.and_then(|()| escribir_pagina(e, n as u32, pagina));
    }
    let suma = escrito.and_then(|()| e.regs.esperar32("la suma del firmware", 10_000, reg::MCUFW_CTRL, 1 << 2, 1 << 2));
    e.regs.quitar8(reg::MCUFW_CTRL, reg::MCUFWDL_EN);
    suma?;
    let v = e.regs.l32(reg::MCUFW_CTRL);
    e.regs.e32(reg::MCUFW_CTRL, (v | (1 << 1)) & !(1 << 6));
    habilitar_cpu(e, false);
    habilitar_cpu(e, true);
    // Listo, informe de descarga y arranque del 8051.
    e.regs.esperar32("el arranque del firmware", 200_000, reg::MCUFW_CTRL, 0xc6, 0xc6)
}

/// Carga `datos` y deja el firmware corriendo.
pub fn cargar(e: &mut Equipo, datos: &[u8]) -> Result<(), Fallo> {
    let r = if e.es_3081() { cargar_3081(e, datos) } else { cargar_8051(e, datos) };
    r.map_err(|f| f.en("cargar el firmware"))?;
    let v = version(datos);
    e.anotar(format!("firmware {} cargado, versión {}", e.par.firmware, v));
    e.ordenes.reiniciar();
    e.regs.bus.preparar()
}
