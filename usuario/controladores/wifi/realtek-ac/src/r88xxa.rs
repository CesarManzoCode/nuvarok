//! Los RTL8812A y RTL8821A/8811A: la primera generación 802.11ac, solo por
//! USB. Se encienden de otra manera que los demás (la tabla de páginas la arma
//! el controlador antes del firmware) y su banda base cambia de banda a mano.

use alloc::format;

use controlador::espera::{self, pausa_ms, pausa_us};
use controlador::fallo::Fallo;
use realtek_wifi::{Via, secuencia};

use crate::canal::Sintonia;
use crate::chip::Chip;
use crate::efuse::Efuse;
use crate::equipo::Equipo;
use crate::mac;
use crate::phy::{self, Radio, aplicar, campo, escribir_rf, leer_rf};
use crate::reg;

const BLOQUE_ENCENDER: u16 = 20;
const BLOQUE_APAGAR: u16 = 21;
const BLOQUE_REPOSO: u16 = 22;
/// Ajustes de ganancia del 8812A para las bandas baja y alta de 5 GHz.
const BLOQUE_GANANCIA_BAJA: u16 = 10;
const BLOQUE_GANANCIA_ALTA: u16 = 11;
const RXFF_C2H: u32 = 0x80;

pub fn es(chip: Chip) -> bool {
    matches!(chip, Chip::R8812a | Chip::R8821a)
}

/// Lo que la memoria de fábrica dice de los amplificadores y de la placa.
pub fn interpretar_fabrica(e: &mut Equipo, ef: &mut Efuse) {
    if e.chip() == Chip::R8821a {
        ef.coexistencia = e.regs.l32(0x0068) & (1 << 18) != 0;
        ef.rfe = 0;
        ef.placa_bits = u8::from(ef.coexistencia) << 4;
        return;
    }
    let [pa, lna2, lna5] = ef.amplificadores;
    let pa_2g = pa & 0x30 == 0x30;
    let lna_2g = lna2 & 0x88 == 0x88;
    let pa_5g = pa & 0x03 == 0x03;
    let lna_5g = lna5 & 0x88 == 0x88;
    let par = |v: u8| ((v >> 6) & 1) << 2 | (v >> 2) & 1;
    let doble = |v: u8| ((v >> 4) & 3) << 2 | v & 3;
    ef.tipos = [
        if lna_2g { doble(lna2) } else { 0 },
        if pa_2g { par(lna2) } else { 0 },
        if lna_5g { doble(lna5) } else { 0 },
        if pa_5g { par(lna5) } else { 0 },
    ];
    let via = e.regs.via();
    let opcion = ef.rfe;
    ef.rfe = if opcion == 0xff {
        match via {
            Via::Usb => 0,
            Via::Pcie => 2,
            Via::Sdio => 4,
        }
    } else if opcion & 0x80 != 0 {
        match (lna_5g, pa_5g) {
            (true, true) if lna_2g && pa_2g => 3,
            (true, true) => 0,
            (true, false) => 2,
            (false, _) => 4,
        }
    } else {
        // Hay aparatos vendidos con un 4 mal grabado.
        match (opcion & 0x3f, pa_2g || pa_5g || lna_2g || lna_5g, via) {
            (4, true, Via::Usb) => 0,
            (4, true, Via::Pcie) => 2,
            (v, _, _) => v,
        }
    };
    ef.placa_bits =
        u8::from(lna_2g) | u8::from(pa_2g) << 1 | u8::from(lna_5g) << 2 | u8::from(pa_5g) << 3 | u8::from(ef.coexistencia) << 4;
}

fn correr(e: &mut Equipo, bloque: u16) -> Result<(), Fallo> {
    let pasos = e
        .par
        .contenedor()
        .and_then(|c| c.bloque(bloque))
        .ok_or_else(|| Fallo::protocolo(format!("faltan las secuencias de energía de {}", e.par.nombre)))?;
    let corte = e.corte;
    secuencia::ejecutar(&mut e.regs, pasos, corte, false)
}

fn reiniciar_8051(e: &mut Equipo) {
    let bit = if e.chip() == Chip::R8812a { 1 << 3 } else { 1 << 0 };
    let r = &mut e.regs;
    r.quitar8(0x001c, 1 << 1);
    r.quitar8(0x001d, bit);
    let v = r.l8(0x0003);
    r.e8(0x0003, v & !0x04);
    r.quitar8(0x001c, 1 << 1);
    r.poner8(0x001d, bit);
    r.e8(0x0003, v | 0x04);
}

/// Si quedó firmware corriendo de antes, se deja el chip como recién puesto.
fn reinicio_fisico(e: &mut Equipo) -> Result<(), Fallo> {
    if e.regs.l8(0x0080) & 0x80 == 0 {
        return Ok(());
    }
    reiniciar_8051(e);
    let r = &mut e.regs;
    r.e8(0x0080, 0);
    r.poner32(0x08b4, 1 << 6);
    r.quitar8(0x0002, 0x03);
    r.e8(0x001f, 0);
    r.e16(0x0100, 0);
    r.poner8(0x0005, 0x02);
    r.esperar8("apagar el MAC", 5_000, 0x0005, 0x02, 0)?;
    r.poner8(0x0005, 0x01);
    r.quitar8(0x0003, 0x90);
    r.poner8(0x0003, 0x90);
    r.comprobar("reiniciar el chip")
}

pub fn encender(e: &mut Equipo) -> Result<(), Fallo> {
    if e.regs.via() != Via::Usb {
        return Err(Fallo::no_soportado("este chip solo se maneja por USB"));
    }
    if e.chip() == Chip::R8812a {
        for (d, v) in [(0x001f, 5), (0x001f, 7), (0x0076, 5), (0x0076, 7)] {
            e.regs.e8(d, v);
        }
    }
    reinicio_fisico(e)?;
    correr(e, BLOQUE_ENCENDER)?;
    e.regs.e16(0x0100, 0);
    e.regs.poner16(0x0100, 0x063f);
    if e.chip() == Chip::R8821a && e.regs.l8(0x00f3) & 0x01 != 0 {
        e.regs.poner8(0x007c, 1 << 6);
    }
    e.regs.comprobar("encender el chip")
}

pub fn apagar(e: &mut Equipo) -> Result<(), Fallo> {
    let cr = e.regs.l8(0x0100);
    if cr == 0 || cr == 0xea {
        return e.regs.comprobar("mirar si el chip está encendido");
    }
    if e.par.contenedor().and_then(|c| c.bloque(BLOQUE_REPOSO)).is_none() {
        return Err(Fallo::protocolo("falta la secuencia de reposo"));
    }
    if e.regs.bus.velocidad_usb() >= 3 {
        e.regs.poner8(0xf008, 0x18);
    }
    let r = &mut e.regs;
    r.e32(0x00b4, u32::MAX);
    r.e32(0x00bc, u32::MAX);
    r.e32(0x00b0, 0);
    r.e32(0x00b8, 0);
    let fsmco = r.l16(0x0004);
    r.e16(0x0004, fsmco & !0x8000);
    r.quitar8(0x04ec, 1 << 1);
    r.e8(0x0100, 0);
    correr(e, BLOQUE_REPOSO)?;
    if e.regs.l8(0x0080) & 0x80 != 0 {
        reiniciar_8051(e);
    }
    e.regs.quitar8(0x0003, 1 << 2);
    e.regs.e8(0x0080, 0);
    correr(e, BLOQUE_APAGAR)?;
    if fsmco & 0x8000 != 0 {
        e.regs.poner16(0x0004, 0x8000);
    }
    e.regs.comprobar("apagar el chip")
}

fn enlazar_pagina(e: &mut Equipo, pagina: u32, siguiente: u32) -> Result<(), Fallo> {
    e.regs.e32(0x01e0, 1 << 30 | pagina << 8 | siguiente);
    e.regs.esperar32("armar la tabla de páginas", 5_000, 0x01e0, 0xc000_0000, 0)
}

/// La lista enlazada de páginas del búfer de envío: las de datos terminan en
/// `0xff` y las reservadas forman un anillo.
pub fn antes_del_firmware(e: &mut Equipo) -> Result<(), Fallo> {
    e.memoria = mac::memoria(e)?;
    let limite = u32::from(e.memoria.limite);
    for i in 0..limite.saturating_sub(1) {
        enlazar_pagina(e, i, i + 1)?;
    }
    enlazar_pagina(e, limite.saturating_sub(1), 0xff)?;
    for i in limite..255 {
        enlazar_pagina(e, i, i + 1)?;
    }
    enlazar_pagina(e, 255, limite)?;
    e.regs.poner32(0x020c, 1 << 9);
    e.regs.comprobar("armar la tabla de páginas")
}

fn colas(e: &mut Equipo) -> Result<(), Fallo> {
    let m = e.memoria;
    let (reparto, paginas) = e.reparto()?;
    let [alta, normal, baja, extra, reserva] = *paginas;
    let publicas = m
        .limite
        .checked_sub(alta + normal + baja + extra + reserva)
        .ok_or_else(|| Fallo::protocolo("el reparto de páginas pide más de las que hay"))?;
    e.regs.e32(0x0214, u32::from(normal) | u32::from(extra) << 16);
    e.regs.e32(0x0200, 1 << 31 | u32::from(alta & 0xff) | u32::from(baja & 0xff) << 8 | u32::from(publicas & 0xff) << 16);
    let limite = m.limite as u8;
    for d in [0x0424, 0x0425, 0x045d, 0x0114, 0x0209] {
        e.regs.e8(d, limite);
    }
    let [vo, vi, be, bk, mg, hi] = reparto.map(|x| u16::from(x & 3));
    let antes = e.regs.l16(reg::TXDMA_PQ_MAP) & 0x07;
    e.regs.e16(reg::TXDMA_PQ_MAP, antes | vo << 4 | vi << 6 | be << 8 | bk << 10 | mg << 12 | hi << 14);
    if e.regs.bus.salidas() == 4 {
        e.regs.e8(0x05a7, 0xff);
    }
    e.regs.e16(0x0116, (e.par.rxff - RXFF_C2H - 1) as u16);
    if e.chip() == Chip::R8812a {
        e.regs.e8(0x0104, 0x30);
    }
    e.regs.comprobar("repartir las colas")
}

fn ajustes_del_mac(e: &mut Equipo, con_bt: bool) {
    let es_8821a = e.chip() == Chip::R8821a;
    let super_veloz = e.regs.bus.velocidad_usb() >= 3;
    let agregados = e.par.agregados_usb;
    let r = &mut e.regs;
    r.e8(0x060f, 0x04);
    r.e32(0x00b0, 0);
    r.e32(0x00b8, 0);
    r.poner_campo32(0x0100, 0x0003_0000, 2);
    // Qué tramas se entregan y todos los grupos.
    r.e16(0x06a0, 0xffff);
    r.e16(0x06a2, 0x0400);
    r.e16(0x06a4, 0xffff);
    r.e32(0x0620, u32::MAX);
    r.e32(0x0624, u32::MAX);
    r.poner_campo32(0x0440, 0x000f_ffff, 0x000f_fff1);
    r.e16(0x042a, 0x3030);
    r.e16(0x0428, 0x100a);
    r.e16(0x063a, 0x100a);
    r.e16(0x0514, 0x100a);
    r.e16(0x0516, 0x100a);
    r.e32(0x0508, 0x005e_a42b);
    r.e32(0x050c, 0x0000_a44f);
    r.e32(0x0504, 0x005e_a324);
    r.e32(0x0500, 0x002f_a226);
    r.e8(0x055c, 0x50);
    r.e8(0x0638, 0x50);
    r.poner8(0x0420, 0x80);
    r.e8(0x0640, 0x80);
    r.poner_campo32(0x0208, 0xf0, u32::from(agregados));
    if es_8821a {
        r.e8(0x0228, agregados << 1);
    }
    r.e16(0x0550, 0x1010 | if con_bt { 0x08 } else { 0 });
    r.poner_campo32(0x0540, 0x000f_ffff, 0x6404);
    r.e8(0x0558, 0x05);
    r.e8(0x0559, 0x02);
    r.e16(0x0510, 0x4413);
    r.e8(0x055d, 0xff);
    r.e8(0xf050, 0x01);
    r.e16(0x0288, 0x7400);
    r.e8(0x0289, 0xf5);
    r.e8(0x0456, if es_8821a { 0x5e } else { 0x70 });
    r.e32(0x0458, u32::MAX);
    if super_veloz {
        r.quitar8(0xf008, 0x18);
    }
    r.poner8(0x04c7, 0x80);
    r.e8(0x060c, 0x18);
    r.e8(0x0512, 0x00);
    r.e16(0x04ca, 0x1f1f);
    if es_8821a {
        r.e8(0x0420, 0x80);
        r.e32(0x0460, 0x0308_7777);
    } else {
        r.quitar8(0x0420, 0x80);
    }
    r.poner8(0x001c, 0x60);
    for (d, v) in [
        (0x0444, 0x0000_0010),
        (0x0448, 0xffff_f000),
        (0x044c, 0x0000_0010),
        (0x0450, 0x003f_f000),
        (0x048c, 0x0000_0015),
        (0x0490, 0x003f_f000),
        (0x0494, 0x0000_0015),
        (0x0498, 0xffcf_f000),
    ] {
        r.e32(d, v);
    }
    r.poner8(0x0100, 0xc0);
}

/// Lo del MAC tras cargar el firmware.
pub fn iniciar_mac(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    e.regs.e8(0x01cc, 0x0f);
    phy::tabla_mac(e, r)?;
    colas(e)?;
    ajustes_del_mac(e, r.efuse.coexistencia);
    mac::informe_de_recepcion(e)?;
    mac::propio_de_la_via(e)
}

/// El interruptor de antena de las placas del 8821A sin Bluetooth.
fn conmutador_externo(e: &mut Equipo, g5: bool) {
    aplicar(
        e,
        &[
            (0x004c, 1 << 23, 0),
            (0x004c, 1 << 24, 1),
            (0x0cb4, 0x0f, 7),
            (0x0cb4, 0xf0, 7),
            (0x0cb4, 0x3000_0000, if g5 { 2 } else { 1 }),
        ],
    );
}

/// Los pines del frente de radio del 8821A.
fn frente_8821a(e: &mut Equipo, g5: bool) {
    if g5 {
        aplicar(e, &[(0x0cb0, 0xf000, 5), (0x0cb0, 0x00f0, 4)]);
    } else {
        aplicar(e, &[(0x0cb0, 0xf000, 7), (0x0cb0, 0x00f0, 7)]);
    }
    // Sin amplificador de bajo ruido externo de 2,4 GHz.
    aplicar(e, &[(0x0cb4, 1 << 20, 0), (0x0cb4, 1 << 22, 0), (0x0cb0, 0x0007, 7), (0x0cb0, 0x0700, 7)]);
}

/// Los del 8812A, que dependen de la placa.
fn frente_8812a(e: &mut Equipo, r: &Radio, g5: bool) {
    const INV: u32 = 0x3ff0_0000;
    let placa = r.efuse.rfe;
    let con_bt = r.efuse.coexistencia;
    // (pines A y B, inversión).
    let normal = |e: &mut Equipo, pines: u32, inv: u32| {
        e.regs.e32(0x0cb0, pines);
        e.regs.e32(0x0eb0, pines);
        campo(e, 0x0cb4, INV, inv);
        campo(e, 0x0eb4, INV, inv);
    };
    match (placa, g5) {
        (0 | 2, false) => normal(e, 0x7777_7777, 0x000),
        (1, false) if !con_bt => normal(e, 0x7777_7777, 0x000),
        (0, true) => normal(e, 0x7733_7717, 0x010),
        (1, true) if !con_bt => normal(e, 0x7733_7717, 0x000),
        (1, _) => {
            // Con Bluetooth, los pines de arriba de A son suyos.
            campo(e, 0x0cb0, 0x00ff_ffff, if g5 { 0x0033_7717 } else { 0x0077_7777 });
            e.regs.e32(0x0eb0, if g5 { 0x7733_7717 } else { 0x7777_7777 });
            campo(e, 0x0cb4, 0x33f0_0000, 0x000);
            campo(e, 0x0eb4, INV, 0x000);
        }
        (2 | 4, true) => normal(e, 0x7733_7777, 0x010),
        (3, _) => {
            normal(e, if g5 { 0x5433_7717 } else { 0x5433_7770 }, 0x010);
            campo(e, 0x0900, 0x0303, 0x1);
        }
        (4, false) => normal(e, 0x7777_7777, 0x001),
        (5, _) => {
            e.regs.e8(0x0cb2, if g5 { 0x33 } else { 0x77 });
            e.regs.e32(0x0eb0, if g5 { 0x7733_7777 } else { 0x7777_7777 });
            if g5 {
                e.regs.poner8(0x0cb7, 0x01);
            } else {
                e.regs.quitar8(0x0cb7, 0x01);
            }
            campo(e, 0x0eb4, INV, if g5 { 0x010 } else { 0x000 });
        }
        (6, _) => {
            let pines = if g5 { 0x0773_7717 } else { 0x0777_2770 };
            e.regs.e32(0x0cb0, pines);
            e.regs.e32(0x0eb0, pines);
            e.regs.e32(0x0cb4, 0x0000_0077);
            e.regs.e32(0x0eb4, 0x0000_0077);
        }
        _ => {}
    }
}

/// La escala digital de salida por cadena, como la grabó la fábrica.
fn escala(e: &mut Equipo, r: &Radio, g5: bool) {
    const VALORES: [u32; 4] = [0x200, 0x16a, 0x101, 0x0b6];
    let v = r.efuse.escala_cruda[usize::from(g5)];
    campo(e, 0x0c1c, 0xffe0_0000, VALORES[usize::from(v & 3)]);
    campo(e, 0x0e1c, 0xffe0_0000, VALORES[usize::from((v >> 2) & 3)]);
}

fn cambiar_banda(e: &mut Equipo, r: &Radio, g5: bool, ancho: u8) -> Result<(), Fallo> {
    let es_8821a = e.chip() == Chip::R8821a;
    if es_8821a && !r.efuse.coexistencia {
        conmutador_externo(e, g5);
    }
    if !g5 {
        e.regs.poner32(0x0808, 0x3000_0000);
        if es_8821a {
            frente_8821a(e, false);
            campo(e, 0x0c1c, 0x0f00, 0);
        } else {
            campo(e, 0x0834, 0x3, 1);
            campo(e, 0x0830, 0x0003_e000, 0x17);
            let sin_lna = r.efuse.placa_bits & 1 == 0;
            campo(e, 0x0830, 0x0e, if ancho == 0 && r.caminos == 1 && sin_lna { 2 } else { 4 });
            campo(e, 0x082c, 0x3, 0);
            frente_8812a(e, r, false);
        }
        aplicar(e, &[(0x080c, 0xf0, 0x1), (0x0a04, 0x0f00_0000, 0x1), (0x0440, 0x000f_ffff, 0x15f)]);
        e.regs.quitar8(0x0454, 0x80);
    } else {
        if es_8821a {
            frente_8821a(e, true);
        }
        e.regs.poner8(0x0454, 0x80);
        let mut ultimo = 0;
        if !espera::hasta(2_500, || {
            ultimo = e.regs.l16(0x041a);
            ultimo & 0x30 == 0x30
        }) {
            e.anotar(format!("el MAC no confirmó el cambio a 5 GHz (0x41a = {:#06x})", ultimo));
        }
        e.regs.poner32(0x0808, 0x3000_0000);
        if es_8821a {
            campo(e, 0x0c1c, 0x0f00, 1);
        } else {
            aplicar(e, &[(0x0834, 0x3, 2), (0x0830, 0x0003_e000, 0x15), (0x0830, 0x0e, 0x04), (0x082c, 0x3, 1)]);
            frente_8812a(e, r, true);
        }
        aplicar(e, &[(0x080c, 0xf0, 0x0), (0x0a04, 0x0f00_0000, 0xf), (0x0440, 0x000f_ffff, 0x150)]);
    }
    escala(e, r, g5);
    e.regs.comprobar("cambiar de banda")
}

/// Recalibra el lazo del sintetizador del 8812A, sin transmitir mientras dura.
fn calibrar_lazo(e: &mut Equipo) -> Result<(), Fallo> {
    let continuo = e.regs.campo32(0x0914, 0x0007_0000) != 0;
    let antes = leer_rf(e, 0, 0x18, phy::RF_TODO);
    if !continuo {
        e.regs.e8(0x0522, 0xff);
    }
    escribir_rf(e, 0, 0xb4, 0x4000, 1);
    escribir_rf(e, 0, 0x18, 0x08000, 1);
    pausa_ms(150);
    for _ in 0..5 {
        if leer_rf(e, 0, 0x18, 0x08000) != 1 {
            break;
        }
        pausa_ms(10);
    }
    escribir_rf(e, 0, 0x18, phy::RF_TODO, antes);
    escribir_rf(e, 0, 0xb4, 0x4000, 0);
    if !continuo {
        e.regs.e8(0x0522, 0);
    }
    escribir_rf(e, 0, 0x18, phy::RF_TODO, antes);
    e.regs.comprobar("calibrar el sintetizador")
}

/// Banda base y radio, y la radio queda en 2,4 GHz.
pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    let es_8812a = e.chip() == Chip::R8812a;
    let v = e.regs.l8(0x0002) | 0x04;
    e.regs.e8(0x0002, v);
    e.regs.e8(0x0002, v | 0x03);
    e.regs.e8(0x001f, 0x07);
    e.regs.e8(0x0076, 0x07);
    pausa_us(10);
    phy::tablas_de_radio(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x3f);
    let cristal = cristal | cristal << 6;
    if es_8812a {
        campo(e, 0x002c, 0x7ff8_0000, cristal);
        if r.caminos == 1 {
            aplicar(
                e,
                &[
                    (0x0808, 0xff, 0x11),
                    (0x080c, 0xffff, 0x1111),
                    (0x0a04, 0x0c00_0000, 0x0),
                    (0x08bc, 0xc000_0060, 0x4),
                    (0x0e00, 0x0f, 0x4),
                    (0x0e90, u32::MAX, 0),
                    (0x0e60, u32::MAX, 0),
                    (0x0e64, u32::MAX, 0),
                ],
            );
        }
    } else {
        campo(e, 0x002c, 0x00ff_f000, cristal);
    }
    cambiar_banda(e, r, false, 0)?;
    let m = &mut e.regs;
    m.e32(0x0670, 0xc000_0000);
    m.e8(0x0423, 0xff);
    m.e32(0x04cc, 0x0201_ffff);
    m.e8(0x0652, 0);
    m.quitar8(0x0040, 0x20);
    m.quitar8(0x04c6, 0x08);
    m.e8(0x0421, 0x0f);
    m.e8(0x02bf, 0x01);
    m.e16(0x04f0, 0x3df0);
    m.e8(0x0070, 0x00);
    m.e8(0x003e, 0x00);
    m.e8(0xfe58, 0);
    m.poner32(0x0420, 0x1000);
    if es_8812a {
        calibrar_lazo(e)?;
    }
    e.regs.comprobar("preparar la banda base")
}

/// El 8812A de corte C desplaza un espurio con el reloj de los convertidores.
fn espurio_8812a(e: &mut Equipo, s: &Sintonia) {
    let c = s.central;
    // El corte del 8812A se cuenta desde uno.
    if e.corte + 1 == 2 {
        campo(e, 0x08ac, 0x0c00, if s.ancho == 1 && c == 11 { 0x3 } else { 0x2 });
        if s.ancho == 0 && (c == 13 || c == 14) {
            aplicar(e, &[(0x08ac, 0x0300, 0x3), (0x08c4, 1 << 30, 1)]);
        } else if s.ancho == 1 && c == 11 {
            campo(e, 0x08c4, 1 << 30, 1);
        } else if s.ancho != 2 {
            aplicar(e, &[(0x08ac, 0x0300, 0x2), (0x08c4, 1 << 30, 0)]);
        }
    } else if s.ancho == 0 && (c == 13 || c == 14) {
        campo(e, 0x08ac, 0x0300, 0x3);
    } else if c <= 14 {
        campo(e, 0x08ac, 0x0300, 0x2);
    }
}

fn canal_de_radio(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    let zona = match c {
        36..=48 => 0x494,
        50..=64 => 0x453,
        100..=116 => 0x452,
        118.. => 0x412,
        _ => 0x96a,
    };
    campo(e, 0x0860, 0x1ffe_0000, zona);
    let tramo = match c {
        36..=64 => 0x101,
        100..=140 => 0x301,
        141.. => 0x501,
        _ => 0x000,
    };
    for camino in 0..r.caminos.min(2) {
        escribir_rf(e, camino, 0x18, 0x0007_0300, tramo);
        if e.chip() == Chip::R8812a {
            espurio_8812a(e, s);
        }
        escribir_rf(e, camino, 0x18, 0xff, u32::from(c));
    }
}

/// El ancho en el MAC y en la banda base.
fn ancho_de_banda(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let v = e.regs.l16(0x0668) & !0x0180;
    let modo = match s.ancho {
        2 => 0x0100,
        1 => 0x0080,
        _ => 0,
    };
    e.regs.e16(0x0668, v | modo);
    let txsc20 = u32::from(s.sub);
    let txsc40 = match (s.ancho, s.sub) {
        (2, 1 | 3) => 0x9,
        (2, _) => 0xa,
        _ => 0,
    };
    let txsc = (txsc20 & 0x0f) | (txsc40 << 4);
    e.regs.e8(0x0483, txsc as u8);
    let filtro_alto = e.regs.l8(0x0837) & 0x04 != 0;
    let dos = r.caminos >= 2;
    match s.ancho {
        0 => aplicar(e, &[(0x08ac, 0x0030_03c3, 0x0030_0200), (0x08c4, 1 << 30, 0), (0x0848, 0x03c0_0000, if dos { 7 } else { 8 })]),
        1 => {
            aplicar(e, &[(0x08ac, 0x0030_03c3, 0x0030_0201), (0x08c4, 1 << 30, 0), (0x08ac, 0x3c, txsc), (0x0838, 0xf000_0000, txsc)]);
            let v = if filtro_alto { 6 } else if dos { 7 } else { 8 };
            campo(e, 0x0848, 0x03c0_0000, v);
            if txsc == 1 {
                e.regs.poner32(0x0a00, 0x10);
            } else {
                e.regs.quitar32(0x0a00, 0x10);
            }
        }
        _ => {
            aplicar(e, &[(0x08ac, 0x0030_03c3, 0x0030_0202), (0x08c4, 1 << 30, 1), (0x08ac, 0x3c, txsc), (0x0838, 0xf000_0000, txsc)]);
            let v = if filtro_alto { 5 } else if dos { 6 } else { 7 };
            campo(e, 0x0848, 0x03c0_0000, v);
        }
    }
}

pub fn sintonizar(e: &mut Equipo, r: &Radio, s: &Sintonia) -> Result<(), Fallo> {
    let estaba_en_5 = e.regs.l8(0x0454) & 0x80 != 0;
    if s.g5 != estaba_en_5 {
        cambiar_banda(e, r, s.g5, s.ancho)?;
    }
    canal_de_radio(e, r, s);
    ancho_de_banda(e, r, s);
    if e.chip() == Chip::R8812a {
        espurio_8812a(e, s);
    }
    let bits = match s.ancho {
        1 => 1,
        2 => 0,
        _ => 3,
    };
    for camino in 0..r.caminos.min(2) {
        escribir_rf(e, camino, 0x18, 0x0c00, bits);
    }
    if e.chip() == Chip::R8812a && s.g5 {
        let bloque = match s.central {
            36..=64 => Some(BLOQUE_GANANCIA_BAJA),
            100.. => Some(BLOQUE_GANANCIA_ALTA),
            _ => None,
        };
        if let Some(t) = bloque.and_then(|b| e.par.contenedor().and_then(|c| c.bloque(b))) {
            r.cond.recorrer(t, |dir, dato| e.regs.e32(dir, dato));
        }
    }
    e.regs.comprobar("sintonizar el canal")
}

/// Cuatro tasas por palabra, por cadena. Las VHT van 16 posiciones antes de lo
/// que su número diría. Termina con los niveles de entrenamiento, derivados de
/// la potencia de MCS7.
pub fn poner_potencias(e: &mut Equipo, r: &Radio, indices: [&[u8]; 2], g5: bool) -> Result<(), Fallo> {
    const BASE: [u32; 2] = [0x0c20, 0x0e20];
    const ENTRENAMIENTO: [u32; 2] = [0x0c54, 0x0e54];
    let una = r.caminos < 2;
    for camino in 0..r.caminos.min(2) {
        let de = indices[camino];
        let valor = |t: usize| u32::from(de.get(t).copied().unwrap_or(0));
        let mut palabra = 0u32;
        // CCK, OFDM, HT de 1 y 2 flujos, VHT de 1 y 2 flujos.
        for (seccion, desde, hasta) in [(0, 0, 4), (1, 4, 12), (2, 12, 20), (3, 20, 28), (4, 44, 54), (5, 54, 64)] {
            if (una && (seccion == 3 || seccion == 5)) || (g5 && seccion == 0) {
                continue;
            }
            for tasa in desde..hasta {
                let corrido = tasa & 3;
                palabra |= valor(tasa) << (8 * corrido);
                let solo_mitad = tasa == 0x35 && una;
                if corrido == 3 || solo_mitad {
                    let mut lugar = (tasa & 0xfc) as u32;
                    if tasa >= 0x2c {
                        lugar -= 0x10;
                    }
                    campo(e, BASE[camino] + lugar, if solo_mitad { 0xffff } else { u32::MAX }, palabra);
                    palabra = 0;
                }
            }
        }
        let mut nivel = valor(19);
        let mut entrenamiento = 0u32;
        for (i, menos) in [10, 8, 6].into_iter().enumerate() {
            nivel = nivel.saturating_sub(menos);
            entrenamiento |= nivel.max(2) << (8 * i);
        }
        campo(e, ENTRENAMIENTO[camino], 0x00ff_ffff, entrenamiento);
    }
    e.regs.comprobar("poner las potencias")
}
