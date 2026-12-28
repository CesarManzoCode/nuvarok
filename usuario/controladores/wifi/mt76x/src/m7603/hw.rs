//! Lo que se hace por registros: eFuse, arranque del MAC y del planificador,
//! tabla de estaciones (WTBL), tiempos, sensibilidad y balizas.

use alloc::vec::Vec;

use controlador::familias::wifi::{Edca, Mac};
use controlador::{Fallo, espera};
use mediatek_wifi::registros::{Bus, esperar, hubo};

use super::bus::Tarjeta;
use super::regs as r;

pub const FILAS: u8 = 128;
/// La fila de difusión sin interfaz.
pub const FILA_RESERVADA: u8 = 127;
pub const INTERFACES: u8 = 4;
pub const EEPROM: usize = 1024;

/// La fila de grupo de la interfaz `n`.
pub const fn fila_de_interfaz(n: u8) -> u8 {
    FILA_RESERVADA - 1 - (n & 3)
}

/// El eFuse entero.
pub fn leer_efuse(t: &mut Tarjeta) -> Result<Vec<u8>, Fallo> {
    let p = &mut t.pcie;
    if p.leer(r::EFUSE) & 1 << 30 != 0 {
        return Err(Fallo::protocolo("el eFuse está vacío y la tarjeta no trae otra EEPROM"));
    }
    let control = r::EFUSE + 8;
    let mut d = Vec::with_capacity(EEPROM);
    for bloque in (0..EEPROM as u32).step_by(16) {
        let v = p.leer(control) & !(0x3ff << 16 | 3 << 6);
        p.escribir(control, v | bloque << 16 | 1 << 30);
        esperar(p, "la lectura del eFuse", 1_000_000, control, 1 << 30, 0)?;
        espera::pausa_us(2);
        let v = p.leer(control);
        let vacio = v & 0x3f == 0x3f || v & 1 << 29 == 0;
        for i in 0..4 {
            let palabra = if vacio { u32::MAX } else { p.leer(r::EFUSE + 0x30 + i * 4) };
            d.extend_from_slice(&palabra.to_le_bytes());
        }
    }
    if p.ausente() {
        return Err(Fallo::ausente("leer la EEPROM"));
    }
    Ok(d)
}

fn cambiar_campo(b: &mut dyn Bus, registro: u32, mascara: u32, valor: u32) {
    b.cambiar(registro, mascara, valor << mascara.trailing_zeros() & mascara);
}

// --- Detener y arrancar el MAC -------------------------------------------------------------

pub fn parar_mac(b: &mut dyn Bus) {
    b.poner(r::ARB_SCR, r::ARB_SCR_TX_NO | r::ARB_SCR_RX_NO);
    b.escribir(r::ARB_TX_START_0, 0);
    b.quitar(r::ARB_RQCR, 1);
}

pub fn andar_mac(b: &mut dyn Bus) {
    b.quitar(r::ARB_SCR, r::ARB_SCR_TX_NO | r::ARB_SCR_RX_NO);
    b.escribir(r::ARB_TX_START_0, u32::MAX);
    b.poner(r::ARB_RQCR, 1);
}

/// El reparto de páginas de memoria del chip entre colas.
pub fn planificador(b: &mut dyn Bus, e2: bool) {
    let paginas = b.leer(r::PSE_FC_P0) >> 16 & 0xfff;
    let (amsdu, mcu, baliza, difusion) = (32u32, 32u32, 120u32, 56u32);
    b.escribir(r::PSE_FRP, 7 | 6 << 3 | 4 << 12);
    b.escribir(r::ALTA_PRIORIDAD_1, 0x5555_5553);
    b.escribir(r::ALTA_PRIORIDAD_2, 0x7855_5555);
    b.escribir(r::COLA_PRIORIDAD_1, 0x2b1a_096e);
    b.escribir(r::COLA_PRIORIDAD_2, 0x785f_4d3c);
    b.escribir(r::MASCARA_PRIORIDAD, u32::MAX);
    b.escribir(r::SCH_1, paginas | 2 << 28);
    b.escribir(r::SCH_2, amsdu);
    for i in 0..5 {
        b.escribir(r::PAGE_COUNT + i * 4, amsdu);
    }
    b.escribir(r::PAGE_COUNT + 5 * 4, mcu);
    b.escribir(r::PAGE_COUNT + 7 * 4, baliza);
    b.escribir(r::PAGE_COUNT + 8 * 4, difusion);
    b.escribir(r::RSV_MAX_THRESH, paginas);
    if e2 {
        b.escribir(r::GROUP_THRESH, paginas.saturating_sub(baliza + mcu));
        b.escribir(r::GROUP_THRESH + 4, baliza);
        b.escribir(r::BMAP_0, 0x0080_ff5f);
        b.escribir(r::GROUP_THRESH + 8, mcu);
        b.escribir(r::BMAP_1, 0x20);
    } else {
        b.escribir(r::GROUP_THRESH, paginas);
        b.escribir(r::BMAP_0, 0xffff);
    }
    b.escribir(r::SCH_4, 0);
    for i in 0..16 {
        b.escribir(r::TXTIME_THRESH + i * 4, 0xf_ffff);
    }
    b.poner(r::SCH_4, 1 << 6);
}

/// Cadenas de radio; `mascara` es 1 o 3.
pub fn iniciar_phy(b: &mut dyn Bus, mascara: u8) {
    b.cambiar(r::RMCR, 3 << 20 | 7 << 22, 3 << 20 | u32::from(mascara) << 22);
    cambiar_campo(b, r::TMAC_TCR, 3 << 16, mascara.count_ones() - 1);
}

pub fn iniciar_mac(b: &mut dyn Bus) {
    b.escribir(r::AGG_BA_SIZE_0, 0x100c_0804);
    b.escribir(r::AGG_BA_SIZE_1, 0x201c_1814);
    b.escribir(r::AGG_LIMIT, 0x1818_1818);
    b.escribir(r::AGG_LIMIT_1, 0x1818_1818);
    b.escribir(r::AGG_CONTROL, 0x4b << 20 | 0x69 << 4 | 1 << 1);
    b.escribir(r::AGG_RETRY, 1 << 12 | 15 << 7);
    b.escribir(r::DCR0, 1 << 17 | 4096);
    b.cambiar(r::VCFR0, 1, 1 << 13);
    b.cambiar(r::TMCFR0, 3, 1 << 13);
    b.quitar(r::TMR_PA, 1 << 31);
    b.poner(r::RMACDR, 1 << 30);
    b.cambiar(r::MAXMINLEN, 0xff_ffff, 0x1_9000);
    b.escribir(r::RFCR1, 0);
    b.poner(r::TMAC_TCR, 1 << 23);
    // La plantilla de descriptor de las respuestas que arma el chip.
    for (i, v) in [0, 0xf << 11, 0, 1 << 13, 0].into_iter().enumerate() {
        b.escribir(r::CLIENT_TMAC_TEMPLATE + i as u32 * 4, v);
    }
    b.poner(r::CLIENT_RXINF, 0x7);
    b.poner(r::DCR1, 0x7 << 11);
    cambiar_campo(b, r::AGG_PCR_RTS, 0x7f << 25, 3);
    b.poner(r::TMAC_PCR, 1 << 23);
    cambiar_campo(b, r::TXREQ, 3 << 30, 2);
    b.escribir(r::RXREQ, 4);
    b.escribir(r::RCFR0, 0xc000_0000);
    b.escribir(r::TCFR0, 1 << 16 | 0x1f00);
    b.escribir(r::TCFR1, 1 << 16 | 0x1f00 | 0x7f);
    b.escribir(r::REMAP_1, r::PSE_WTBL2);
    for i in 0..FILAS {
        limpiar_fila(b, i);
    }
    poner_fila(b, FILA_RESERVADA, None, &[0xff; 6]);
    cambiar_campo(b, r::LPON_BTEIR, 7 << 29, 2);
    cambiar_campo(b, r::RMACDR, 3 << 24, 2);
    b.escribir(r::AGG_ARUCR, 0x1111_2227);
    b.escribir(r::AGG_ARDCR, 0x1111_1111);
    b.escribir(r::AGG_ARCR, 2 << 8 | 1 << 19 | 1 << 16 | 4 << 20);
    b.poner(r::WTBL_RMVTCR, 1 << 23);
    b.quitar(r::SEC_SCR, 3 | 1 << 18);
    cambiar_campo(b, r::LPON_SBTOR, 0xf_ffff, 5 * (20 + 4096));
}

// --- Tabla de estaciones -------------------------------------------------------------------

fn wtbl1(fila: u8) -> u32 {
    r::WTBL1 + u32::from(fila) * 32
}

fn wtbl2(fila: u8) -> u32 {
    r::WTBL2 + u32::from(fila) * 64
}

fn wtbl3(fila: u8) -> u32 {
    r::WTBL2 + u32::from(FILAS) * 64 + u32::from(fila) * 64
}

fn wtbl4(fila: u8) -> u32 {
    r::WTBL2 + u32::from(FILAS) * 128 + u32::from(fila) * 32
}

fn actualizar(b: &mut dyn Bus, fila: u8, que: u32) {
    b.cambiar(r::WTBL_UPDATE, 0xff, u32::from(fila) | que);
    let _ = hubo(b, 5000, r::WTBL_UPDATE, r::WTBL_UPDATE_OCUPADO, 0);
}

/// Las cuatro colas de datos en el árbitro.
const COLAS_AC: u32 = 0xf_3def;

/// Deja una fila sin estación, apuntando a sus otras tres partes.
pub fn limpiar_fila(b: &mut dyn Bus, fila: u8) {
    let n = u32::from(fila);
    let _ = hubo(b, 5000, r::WTBL_UPDATE, r::WTBL_UPDATE_OCUPADO, 0);
    let a = wtbl1(fila);
    b.escribir(a, 1 << 22 | 1 << 29 | 1 << 28);
    b.escribir(a + 4, 0);
    b.escribir(a + 8, 0);
    b.poner(r::WTBL1_OR, r::WTBL1_OR_PSM);
    // Páginas de 128 bytes: la 2 y la 3 de dos en dos, la 4 de cuatro en cuatro.
    b.escribir(a + 12, n / 2 | (n % 2) << 11 | (128 + n / 4) << 16 | 1 << 29 | 1 << 28);
    b.escribir(a + 16, (64 + n / 2) | (n % 2 * 2) << 11 | (n % 4) << 17);
    b.quitar(r::WTBL1_OR, r::WTBL1_OR_PSM);
    let a = wtbl2(fila);
    b.escribir(a + 15 * 4, 0);
    b.poner(r::ARB_TX_STOP_0, COLAS_AC);
    for i in 2..=4 {
        b.escribir(a + i * 4, 0);
    }
    actualizar(b, fila, r::WTBL_UPDATE_WTBL2);
    b.poner(r::ARB_TX_START_0, COLAS_AC);
    actualizar(b, fila, r::WTBL_UPDATE_RX);
    actualizar(b, fila, r::WTBL_UPDATE_TX);
    actualizar(b, fila, r::WTBL_UPDATE_ADM);
}

/// Pone una estación (o la difusión de `interfaz`) en una fila limpia.
pub fn poner_fila(b: &mut dyn Bus, fila: u8, interfaz: Option<u8>, mac: &Mac) {
    let mut w0 = u32::from(u16::from_le_bytes([mac[4], mac[5]]));
    let w1 = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    if let Some(n) = interfaz {
        w0 |= 1 << 22 | u32::from(n) << 16;
    }
    let _ = hubo(b, 5000, r::WTBL_UPDATE, r::WTBL_UPDATE_OCUPADO, 0);
    let a = wtbl1(fila);
    b.poner(a, w0);
    b.poner(a + 4, w1);
    b.poner(a + 8, 1 << 30);
    b.poner(r::ARB_TX_STOP_0, COLAS_AC);
    for i in 0..16 {
        b.escribir(wtbl2(fila) + i * 4, 0);
    }
    actualizar(b, fila, r::WTBL_UPDATE_WTBL2);
    b.poner(r::ARB_TX_START_0, COLAS_AC);
    for i in 0..16 {
        b.escribir(wtbl3(fila) + i * 4, 0);
    }
    for i in 0..8 {
        b.escribir(wtbl4(fila) + i * 4, 0);
    }
    actualizar(b, fila, r::WTBL_UPDATE_ADM);
}

/// Lo que la estación sabe hacer (del elemento HT).
pub fn capacidades_de_fila(b: &mut dyn Bus, fila: u8, ht: Option<[u8; 26]>) {
    let a = wtbl1(fila);
    // Se conservan el tipo de clave y el control de admisión.
    let mut v = b.leer(a + 8) & (0xf << 3 | 1 << 30);
    let mut gi = 0;
    if let Some(h) = ht {
        v |= u32::from(h[2] & 3) << 11 | u32::from(h[2] >> 2 & 7) | 1 << 28;
        if h[0] & 0x20 != 0 {
            gi |= 1 << 16;
        }
        if h[0] & 0x40 != 0 {
            gi |= 1 << 17;
        }
    }
    b.escribir(a + 8, v | 1 << 20);
    b.cambiar(wtbl2(fila) + 9 * 4, 7 << 16, gi);
}

/// Antes de quitar una estación: tira lo que tenga encolado.
pub fn tirar_envios(b: &mut dyn Bus, interfaz: u8, fila: u8) {
    let a = wtbl1(fila) + 12;
    b.poner(a, 1 << 31);
    b.escribir(r::TX_ABORT, 1 | u32::from(fila) << 8);
    let vaciar = (1u32 | 1 << 5 | 1 << 10 | 1 << 16) << interfaz;
    b.escribir(r::ARB_TX_FLUSH_0, vaciar);
    let _ = hubo(b, 20_000, r::ARB_TX_FLUSH_0, vaciar, 0);
    b.escribir(r::ARB_TX_START_0, vaciar);
    b.escribir(r::TX_ABORT, 0);
    for cola in 0..4u32 {
        // A la cola libre del PSE.
        b.escribir(r::FQCR0, r::FQCR0_OCUPADO | u32::from(fila) | cola << 16 | 3 << 22 | 8 << 24);
        let _ = hubo(b, 5000, r::FQCR0, r::FQCR0_OCUPADO, 0);
    }
    b.quitar(a, 1 << 31);
}

/// La clave de una fila: `cifrado` es el número del chip (0: quitarla).
pub fn clave_de_fila(b: &mut dyn Bus, fila: u8, cifrado: u32, indice: u8, material: &[u8; 32]) {
    for (i, c) in material.chunks_exact(4).enumerate() {
        b.escribir(wtbl3(fila) + i as u32 * 4, u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    let a = wtbl1(fila);
    cambiar_campo(b, a + 8, 0xf << 3, cifrado);
    if cifrado != 0 {
        cambiar_campo(b, a, 3 << 23, u32::from(indice));
    }
    cambiar_campo(b, a, 1 << 26, u32::from(cifrado != 0));
}

/// Acepta de nuevo la agregación de un TID que se empieza a recibir.
pub fn reiniciar_recepcion_ba(b: &mut dyn Bus, mac: &Mac, tid: u8) {
    b.escribir(r::BA_CONTROL_0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
    b.escribir(r::BA_CONTROL_1, u32::from(u16::from_le_bytes([mac[4], mac[5]])) | u32::from(tid) << 16 | r::BA_REINICIO);
}

/// La agregación al enviar de un TID (`ventana` 0: sin ella). Devuelve la que
/// queda: de 4 a 32 en pasos de 4.
pub fn envio_ba(b: &mut dyn Bus, fila: u8, tid: u8, ventana: u16) -> u16 {
    let a = wtbl2(fila) + 15 * 4;
    let corrimiento = u32::from(tid) * 3;
    let mascara = 1 << (24 + u32::from(tid)) | 7 << corrimiento;
    if ventana < 4 {
        b.quitar(a, mascara);
        return 0;
    }
    let paso = u32::from((ventana / 4).min(8)) - 1;
    b.cambiar(a, mascara, 1 << (24 + u32::from(tid)) | paso << corrimiento);
    (paso as u16 + 1) * 4
}

// --- Tiempos, sensibilidad y WMM -----------------------------------------------------------

pub fn tiempos(b: &mut dyn Bus, ranura: u32) {
    b.poner(r::ARB_SCR, r::ARB_SCR_TX_NO | r::ARB_SCR_RX_NO);
    espera::pausa_us(1);
    b.escribir(r::TIMEOUT_CCK, 231 | 48 << 16);
    b.escribir(r::TIMEOUT_OFDM, 60 | 24 << 16);
    b.escribir(r::IFS, 360 | 2 << 10 | 10 << 16 | ranura << 24);
    cambiar_campo(b, r::AGG_CONTROL, r::AGG_CFEND, if ranura < 20 { 0x69 } else { 0x03 });
    b.quitar(r::ARB_SCR, r::ARB_SCR_TX_NO | r::ARB_SCR_RX_NO);
}

/// La detección de energía, sin las restricciones europeas.
pub fn energia_detectada(b: &mut dyn Bus) {
    cambiar_campo(b, r::RXTD8, 0x3f, 0x23);
    b.quitar(r::MIB_CTL, 7 << 28);
    b.escribir(r::RXTD6, 0xd7c8_0000 | 0x34 << 8 | 0x10);
    b.quitar(r::RXTD13, 1);
}

pub fn reiniciar_cuenta_cca(b: &mut dyn Bus) {
    b.poner(r::PHYCTRL2, 1 << 6);
    b.quitar(r::PHYCTRL2, 1 << 6);
    b.poner(r::PHYCTRL2, 1 << 7);
}

/// Detecciones falsas desde la última vez.
pub fn falsas_detecciones(b: &mut dyn Bus) -> u32 {
    let detectadas = b.leer(r::PHYCTRL_STAT_PD);
    let buenas = b.leer(r::PHYCTRL_STAT_MDRDY);
    reiniciar_cuenta_cca(b);
    let ofdm = (detectadas >> 16).saturating_sub(buenas >> 16);
    ofdm.saturating_add((detectadas & 0xffff).saturating_sub(buenas & 0xffff))
}

/// Pone el umbral de recepción (`dbm` 0: el de fábrica, `agc0` y `agc3`).
pub fn sensibilidad(b: &mut dyn Bus, dbm: i32, fabrica: (u32, u32)) {
    let (mut agc0, mut agc3) = fabrica;
    if dbm != 0 && dbm >= -100 {
        if dbm <= -84 {
            let a = (7 + (dbm + 92) / 2).clamp(0, 15) as u32;
            agc0 = 0x56f0_076f | a << 12 | a << 16;
            agc3 = 0x81d0_d5e3;
        } else if dbm <= -72 {
            let a = (7 + (dbm + 80) / 2).clamp(0, 15) as u32;
            agc0 = 0x6af0_006f | a << 8 | a << 12 | a << 16;
            agc3 = 0x8181_d5e3;
        } else {
            let a = (7 + (dbm.min(-54) + 80) / 2).clamp(0, 15) as u32;
            agc0 = 0x7ff0_000f | a << 4 | a << 8 | a << 12 | a << 16;
            agc3 = 0x8181_81e3;
        }
    }
    b.escribir(r::AGC0, agc0);
    b.escribir(r::AGC1_0, agc0);
    b.escribir(r::AGC3, agc3);
    b.escribir(r::AGC1_3, agc3);
}

/// Los parámetros de contienda de una cola del chip (0 fondo a 3 voz).
pub fn edca(b: &mut dyn Bus, cola: u32, e: &Edca) {
    let txop = r::WMM_TXOP + (((cola / 2) ^ 1) << 2);
    cambiar_campo(b, txop, 0xffff << ((cola & 1) * 16), u32::from(e.txop));
    cambiar_campo(b, r::WMM_AIFSN, 0xf << (cola * 4), u32::from(e.aifsn));
    cambiar_campo(b, r::WMM_CWMIN, 0xff << (cola * 8), u32::from(e.cw_min.min(255)));
    cambiar_campo(b, r::WMM_CWMAX + ((cola / 2) << 2), 0xffff << ((cola & 1) * 16), u32::from(e.cw_max));
}

// --- Balizas -------------------------------------------------------------------------------

/// Enciende (`intervalo` en TU) o apaga el reloj de balizas de las interfaces
/// de `mascara`.
pub fn reloj_de_balizas(b: &mut dyn Bus, mascara: u8, intervalo: u16) {
    if mascara == 0 {
        b.quitar(r::ARB_SCR, 3);
        b.escribir(r::HW_INT_MASK_3, 0);
        return;
    }
    b.escribir(r::TBTT, u32::from(intervalo) | 1 << 31);
    b.escribir(r::TBTT_TIMER_CFG, 0x99);
    b.cambiar(r::ARB_SCR, 3 | r::ARB_SCR_TBTT_BCN, 1 | r::ARB_SCR_TBTT_BCAST);
    // El aviso llega 5 ms antes, en pasos de 64 µs.
    b.escribir(r::PRE_TBTT, 5000 / 64);
    b.poner(r::HW_INT_MASK_3, r::HW_INT3_PRE_TBTT0 | r::HW_INT3_TBTT0);
    b.poner(r::ARB_BCN_START, 1 | u32::from(mascara >> 1) << 16);
    if mascara & !1 != 0 {
        b.poner(r::LPON_SBTOR, r::SBTOR_SUB_BSS);
    } else {
        b.quitar(r::LPON_SBTOR, r::SBTOR_SUB_BSS);
    }
}

/// Saca de las colas la baliza anterior de la interfaz y lo de grupo que quedó.
pub fn retirar_baliza(b: &mut dyn Bus, interfaz: u8) -> bool {
    let om = u32::from(if interfaz == 0 { 0 } else { interfaz | 0x10 });
    let base = r::FQCR0_OCUPADO | r::FQCR0_MODO | om << 8 | 3 << 22 | 8 << 24;
    [7u32, 8].into_iter().all(|cola| {
        b.escribir(r::FQCR0, base | cola << 16);
        hubo(b, 5000, r::FQCR0, r::FQCR0_OCUPADO, 0)
    })
}
