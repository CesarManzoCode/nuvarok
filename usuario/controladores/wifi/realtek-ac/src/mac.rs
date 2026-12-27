//! La puesta en marcha del MAC con el firmware ya andando: el mapa de colas, el
//! reparto del búfer de envío, la cola de órdenes, los pasos propios del chip y
//! lo que cada vía necesita.

use alloc::format;

use controlador::fallo::Fallo;
use realtek_wifi::datos::palabra;
use realtek_wifi::{Via, sdio};

use crate::chip::Chip;
use crate::equipo::{Equipo, Memoria};
use crate::reg;

/// Páginas que se reservan para lo del firmware en los 3081.
const PAGINAS_ORDENES_INFO: u16 = 24;
const PAGINAS_ORDENES_ESTACIONES: u16 = 8;
const PAGINAS_ORDENES: u16 = 8;
const PAGINAS_ENVIO_FW: u16 = 4;
/// Búfer de recepción que se deja para los mensajes del firmware.
const BUFER_C2H: u32 = 256;
const BUFER_C2H_8051: u32 = 128;

const BLOQUE_INICIO: u16 = 40;
const BLOQUE_DESPUES: u16 = 41;

/// Corre los pasos de registros que el fabricante da para el chip.
fn pasos(e: &mut Equipo, bloque: u16) -> Result<(), Fallo> {
    let Some(datos) = e.par.contenedor().and_then(|c| c.bloque(bloque)) else {
        return Ok(());
    };
    for p in datos.chunks_exact(16) {
        let (operacion, ancho) = (p[0], usize::from(p[1]));
        let (dir, mascara, valor) = (palabra(p, 4), palabra(p, 8), palabra(p, 12));
        match operacion {
            0 => match ancho {
                1 => e.regs.e8(dir, valor as u8),
                2 => e.regs.e16(dir, valor as u16),
                _ => e.regs.e32(dir, valor),
            },
            1 => match ancho {
                1 => {
                    let v = e.regs.l8(dir);
                    e.regs.e8(dir, (v & !(mascara as u8)) | valor as u8);
                }
                2 => {
                    let v = e.regs.l16(dir);
                    e.regs.e16(dir, (v & !(mascara as u16)) | valor as u16);
                }
                _ => {
                    let v = e.regs.l32(dir);
                    e.regs.e32(dir, (v & !mascara) | valor);
                }
            },
            2 => controlador::espera::pausa_us(u64::from(dir)),
            n => return Err(Fallo::protocolo(format!("paso de inicio desconocido: {}", n))),
        }
    }
    e.regs.comprobar("los pasos de inicio del MAC")
}

fn mapa_de_colas(e: &mut Equipo) -> Result<(), Fallo> {
    let (reparto, _) = e.reparto()?;
    let [vo, vi, be, bk, mg, hi] = reparto.map(|x| u16::from(x & 3));
    e.regs.e16(reg::TXDMA_PQ_MAP, (vo << 4) | (vi << 6) | (be << 8) | (bk << 10) | (mg << 12) | (hi << 14));
    e.regs.e8(reg::CR, 0);
    e.regs.e8(reg::CR, reg::TRX_ENABLE);
    if e.es_3081() {
        e.regs.e32(reg::H2CQ_CSR, reg::H2CQ_FULL);
    }
    match e.regs.via() {
        Via::Sdio => {
            e.regs.l32(sdio::FREE_TXPG);
            e.regs.e32(0x1025_0000, 0);
        }
        Via::Usb => e.regs.poner8(reg::TXDMA_PQ_MAP, reg::RXDMA_ARBBW_EN),
        Via::Pcie => {}
    }
    e.regs.comprobar("el mapa de colas")
}

/// Cómo se parte el búfer de envío.
pub fn memoria(e: &Equipo) -> Result<Memoria, Fallo> {
    let total = u16::try_from(e.par.txff / e.par.pagina).unwrap_or(u16::MAX);
    let propias = e.par.paginas_reservadas;
    let reservadas = if e.es_3081() {
        propias + PAGINAS_ORDENES_INFO + PAGINAS_ORDENES_ESTACIONES + PAGINAS_ORDENES + PAGINAS_ENVIO_FW + e.par.paginas_csi
    } else {
        propias
    };
    let limite = total.checked_sub(reservadas).ok_or_else(|| Fallo::protocolo("el búfer de envío no alcanza para las páginas reservadas"))?;
    let ordenes = total.saturating_sub(e.par.paginas_csi + PAGINAS_ENVIO_FW + PAGINAS_ORDENES);
    Ok(Memoria { total, reservadas, limite, ordenes })
}

/// Páginas donde el firmware arma sus propios envíos, contadas desde el límite.
pub fn limite_envio_firmware(m: &Memoria, paginas_csi: u16) -> u16 {
    m.total.saturating_sub(paginas_csi + PAGINAS_ENVIO_FW).saturating_sub(m.limite)
}

fn colas(e: &mut Equipo) -> Result<(), Fallo> {
    let m = memoria(e)?;
    e.memoria = m;
    let (_, p) = e.reparto()?;
    let [alta, normal, baja, extra, reserva] = *p;
    let de_datos = m.total - m.reservadas;
    let publicas = de_datos
        .checked_sub(alta + normal + baja + extra + reserva)
        .ok_or_else(|| Fallo::protocolo("el reparto de páginas pide más de las que hay"))?;
    if e.es_3081() {
        e.regs.e16(reg::FIFOPAGE_INFO, alta);
        e.regs.e16(reg::FIFOPAGE_INFO + 4, baja);
        e.regs.e16(reg::FIFOPAGE_INFO + 8, normal);
        e.regs.e16(reg::FIFOPAGE_INFO + 12, extra);
        e.regs.e16(reg::FIFOPAGE_INFO + 16, publicas);
        e.regs.poner32(reg::RQPN_CTRL_2, reg::LD_RQPN);
        e.regs.e16(reg::FIFOPAGE_CTRL_2, m.limite);
        e.regs.poner8(reg::FWHW_TXQ_CTRL + 2, 0x10);
        e.regs.e16(reg::BCNQ_BDNY_V1, m.limite);
        e.regs.e16(reg::FIFOPAGE_CTRL_2 + 2, m.limite);
        e.regs.e16(reg::BCNQ1_BDNY_V1, m.limite);
        e.regs.e32(0x011c, e.par.rxff - BUFER_C2H - 1);
        if e.regs.via() == Via::Usb {
            let n = e.par.agregados_usb;
            let v = e.regs.l8(reg::AUTO_LLT_V1);
            e.regs.e8(reg::AUTO_LLT_V1, (v & 0x0f) | (n << 4));
            e.regs.e8(reg::AUTO_LLT_V1 + 3, n);
            e.regs.poner8(reg::TXDMA_OFFSET_CHK + 1, 1 << 1);
        }
        e.regs.poner8(reg::AUTO_LLT_V1, reg::AUTO_INIT_LLT_V1 as u8);
        e.regs.esperar32("repartir las páginas", 10_000, reg::AUTO_LLT_V1, reg::AUTO_INIT_LLT_V1, 0)?;
        e.regs.e8(reg::CR + 3, 0);
    } else {
        e.regs.e32(0x0214, u32::from(normal) | (u32::from(extra) << 16));
        e.regs.e32(0x0200, reg::LD_RQPN | u32::from(alta & 0xff) | (u32::from(baja & 0xff) << 8) | (u32::from(publicas & 0xff) << 16));
        let limite = m.limite as u8;
        e.regs.e8(reg::TRXFF_BNDY, limite);
        e.regs.e16(reg::TRXFF_BNDY + 2, (e.par.rxff - BUFER_C2H_8051 - 1) as u16);
        e.regs.e8(reg::AUTO_LLT_V1 + 1, limite);
        e.regs.e8(reg::BCNQ_BDNY_V1, limite);
        e.regs.e8(0x0425, limite);
        e.regs.e8(0x045d, limite);
        e.regs.poner32(0x0224, 1 << 16);
        e.regs.esperar32("repartir las páginas", 10_000, 0x0224, 1 << 16, 0)?;
    }
    e.regs.comprobar("el reparto de páginas")
}

fn cola_de_ordenes(e: &mut Equipo) -> Result<(), Fallo> {
    if !e.es_3081() {
        return Ok(());
    }
    let pagina = e.par.pagina;
    let inicio = u32::from(e.memoria.ordenes) * pagina;
    let tamano = u32::from(PAGINAS_ORDENES) * pagina;
    let r = &mut e.regs;
    let v = (r.l32(reg::H2C_HEAD) & 0xfffc_0000) | inicio;
    r.e32(reg::H2C_HEAD, v);
    let v = (r.l32(reg::H2C_READ_ADDR) & 0xfffc_0000) | inicio;
    r.e32(reg::H2C_READ_ADDR, v);
    let v = (r.l32(reg::H2C_TAIL) & 0xfffc_0000) | (inicio + tamano);
    r.e32(reg::H2C_TAIL, v);
    r.poner_campo8(reg::H2C_INFO, 0x03, 1);
    r.poner_campo8(reg::H2C_INFO, 0x04, 1);
    r.poner8(reg::TXDMA_OFFSET_CHK + 1, 0x80);
    let escribe = r.l32(reg::H2C_PKT_WRITEADDR) & 0x3ffff;
    let lee = r.l32(reg::H2C_PKT_READADDR) & 0x3ffff;
    r.comprobar("la cola de órdenes")?;
    let libre = if escribe >= lee { tamano.wrapping_sub(escribe - lee) } else { lee - escribe };
    if libre != tamano {
        return Err(Fallo::protocolo(format!("la cola de órdenes quedó descuadrada ({} libres de {})", libre, tamano)));
    }
    Ok(())
}

pub fn informe_de_recepcion(e: &mut Equipo) -> Result<(), Fallo> {
    let es_3081 = e.es_3081();
    let r = &mut e.regs;
    // El estado PHY ocupa 32 bytes delante de cada trama.
    r.e8(reg::RX_DRVINFO_SZ, 4);
    if es_3081 {
        let v = (r.l8(reg::TRXFF_BNDY + 1) & 0xf0) | 0x0f;
        r.e8(reg::TRXFF_BNDY + 1, v);
    }
    r.poner32(reg::RCR, reg::RCR_APP_PHYSTS);
    r.quitar32(reg::WMAC_OPTION_FUNCTION + 4, (1 << 8) | (1 << 9));
    r.comprobar("el informe de recepción")
}

pub fn propio_de_la_via(e: &mut Equipo) -> Result<(), Fallo> {
    let chip = e.chip();
    match e.regs.via() {
        Via::Pcie => {
            if chip == Chip::R8822c && e.corte >= 3 {
                e.regs.poner32(0x03fc, 1 << 26);
            }
        }
        Via::Usb => usb(e),
        Via::Sdio => {
            e.regs.l32(sdio::FREE_TXPG);
            let v = e.regs.l32(0x1025_0000) & 0xfff8;
            e.regs.e32(0x1025_0000, v);
            let (tamano, plazo): (u16, u16) = match chip {
                Chip::R8703b | Chip::R8821a | Chip::R8812a => (6, 6),
                Chip::R8723d => {
                    e.regs.poner8(reg::RXDMA_AGG_PG_TH + 3, 1 << 7);
                    (0x0a, 3)
                }
                _ => (0xff, 1),
            };
            e.regs.poner32(reg::RXDMA_AGG_PG_TH, 1 << 29);
            e.regs.poner8(reg::TXDMA_PQ_MAP, reg::RXDMA_AGG_EN);
            e.regs.e16(reg::RXDMA_AGG_PG_TH, tamano | (plazo << 8));
            e.regs.poner8(reg::RXDMA_MODE, 1 << 1);
        }
    }
    e.regs.comprobar("la configuración de la vía")
}

/// Ráfagas y agregación de recepción por USB.
fn usb(e: &mut Equipo) {
    let chip = e.chip();
    // Modo DMA, tres ráfagas y su tamaño según el bulk del bus.
    let velocidad = e.regs.bus.velocidad_usb();
    let tamano: u8 = match velocidad {
        3.. => 0,
        2 => 1,
        _ => 2,
    };
    e.regs.e8(reg::RXDMA_MODE, (1 << 1) | (3 << 2) | (tamano << 4));
    e.regs.poner16(reg::TXDMA_OFFSET_CHK, reg::DROP_DATA_EN);
    match chip {
        Chip::R8822c | Chip::R8822b | Chip::R8821c | Chip::R8814a => {
            e.regs.poner8(reg::TXDMA_PQ_MAP, reg::RXDMA_AGG_EN);
            e.regs.quitar8(reg::RXDMA_AGG_PG_TH + 3, 1 << 7);
            e.regs.e16(reg::RXDMA_AGG_PG_TH, 0x05 | (0x20 << 8));
        }
        Chip::R8812a | Chip::R8821a => {
            let v: u16 = if velocidad >= 3 { 0x06 | (0x1a << 8) } else { 0x05 | (0x20 << 8) };
            e.regs.e16(reg::RXDMA_AGG_PG_TH, v);
            e.regs.poner8(reg::TXDMA_PQ_MAP, reg::RXDMA_AGG_EN);
        }
        // Al 8723D la agregación no le sienta.
        Chip::R8723d | Chip::R8703b => {}
    }
}

/// Todo lo del MAC que va tras cargar el firmware y antes de la banda base.
pub fn iniciar(e: &mut Equipo) -> Result<(), Fallo> {
    mapa_de_colas(e)?;
    colas(e)?;
    cola_de_ordenes(e)?;
    pasos(e, BLOQUE_INICIO)?;
    informe_de_recepcion(e)?;
    propio_de_la_via(e)
}

/// Lo que algunos chips piden después de la banda base.
pub fn despues(e: &mut Equipo) -> Result<(), Fallo> {
    pasos(e, BLOQUE_DESPUES)
}

/// El motor de cifrado del MAC, con las claves de grupo buscadas por índice.
pub fn motor_de_cifrado(e: &mut Equipo) -> Result<(), Fallo> {
    e.regs.poner16(reg::CR, reg::SEC_ENGINE_EN);
    e.regs.poner16(reg::SEC_CONFIG, 0x04 | 0x08 | 0x01 | 0x02 | 0x40 | 0x80);
    e.regs.comprobar("encender el cifrado")
}
