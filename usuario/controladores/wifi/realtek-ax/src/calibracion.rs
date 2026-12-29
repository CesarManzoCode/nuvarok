//! Cuándo se hace cada calibración. Acá están las cortas del 8852B y el 8852BT:
//! la constante RC del filtro (RCK), la continua de los convertidores (DACK,
//! la del 8852BT está aparte) y la continua de recepción (RXDCK, en cada canal).
//! Las de los demás chips están en sus módulos.

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{self, TODO_RF, campo, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::calibracion_8851b;
use crate::calibracion_8852a;
use crate::calibracion_8852bt;
use crate::calibracion_8852c;
use crate::chip::Chip;
use crate::dpd;
use crate::dpd_8852a;
use crate::dpd_juegos;
use crate::iqk_8851b;
use crate::iqk_8852a;
use crate::iqk_8852b;
use crate::iqk_8852bt;
use crate::iqk_8852c;
use crate::ordenes::Ordenes;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;
use crate::tssi;

/// Espera a que un registro de la radio cumpla `listo`; los fallos de lectura
/// cortan la espera.
pub(crate) fn esperar_rf(
    r: &mut Regs<Bus>,
    chip: Chip,
    cadena: u8,
    (dir, mascara): (u32, u32),
    plazo_us: u64,
    listo: impl Fn(u32) -> bool,
) -> Result<bool, Fallo> {
    let mut falla = None;
    let bien = espera::hasta(plazo_us, || match rf_leer(r, chip, cadena, dir, mascara) {
        Ok(v) => listo(v),
        Err(f) => {
            falla = Some(f);
            true
        }
    });
    falla.map_or(Ok(bien), Err)
}

/// Lo que se mide de los convertidores de envío de una cadena: por cada
/// componente (I y Q), dieciséis correcciones de sus bits altos, su sesgo y su
/// continua.
pub(crate) struct Medidas {
    bits: [[u8; 16]; 2],
    sesgo: [u32; 2],
    continua: [u8; 2],
}

/// Lee lo que midió la DACK (8852BT y 8851B), con el banco de la cadena
/// abierto; `suma` se añade a la continua leída.
pub(crate) fn leer_medidas(r: &mut Regs<Bus>, cadena: u8, suma: u8) -> Medidas {
    let base = 0xc000 + u32::from(cadena) * 0x100;
    let mut bits = [[0u8; 16]; 2];
    for i in 0..16 {
        poner_campo(r, base, 0x1e, i as u32);
        bits[0][i] = campo(r, base + 0x5c, 0xff00_0000) as u8;
        poner_campo(r, base + 0x20, 0x1e, i as u32);
        bits[1][i] = campo(r, base + 0x80, 0xff00_0000) as u8;
    }
    let sesgo = [campo(r, base + 0x48, 0xffc), campo(r, base + 0x6c, 0xffc)];
    let continua = [base + 0x60, base + 0x84].map(|d| (campo(r, d, 0xff00_0000) as u8).wrapping_add(suma));
    Medidas { bits, sesgo, continua }
}

/// Fija lo medido, para que el convertidor lo use sin volver a calibrarse.
pub(crate) fn cargar_medidas(r: &mut Regs<Bus>, cadena: u8, m: &Medidas) {
    for (componente, medidos) in m.bits.iter().enumerate() {
        let desfase = componente as u32 * 0x14 + u32::from(cadena) * 0x28;
        for d in [0xc004, 0xc024, 0xc104, 0xc124] {
            poner(r, d, 1 << 17);
        }
        // Los grupos van del más alto al más bajo.
        for (grupo, cuatro) in medidos.chunks_exact(4).rev().enumerate() {
            let v = u32::from_le_bytes([cuatro[0], cuatro[1], cuatro[2], cuatro[3]]);
            banda_base::escribir(r, 0xc200 + desfase + 4 * grupo as u32, v);
        }
        let v = m.sesgo[componente] << 22 | u32::from(m.continua[componente]) << 14;
        banda_base::escribir(r, 0xc210 + desfase, v);
        poner(r, 0xc210 + desfase, 0x1);
    }
}

/// Ajusta la constante RC de cada cadena.
fn rck(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    for cadena in 0..banda_base::cadenas(chip) {
        let encendida = rf_leer(r, chip, cadena, 0x05, TODO_RF)?;
        rf_escribir(r, chip, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, chip, cadena, 0x00, 0xf_0000, 0x3)?;
        rf_escribir(r, chip, cadena, 0x1b, TODO_RF, 0x240)?;
        if !esperar_rf(r, chip, cadena, (0x1c, 0x8), 30, |v| v != 0)? {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración RC de la cadena {cadena} no terminó")));
        }
        let medido = rf_leer(r, chip, cadena, 0x1b, 0x7c00)?;
        rf_escribir(r, chip, cadena, 0x1b, TODO_RF, medido)?;
        rf_escribir(r, chip, cadena, 0x05, TODO_RF, encendida)?;
    }
    Ok(())
}

/// La configuración de los convertidores antes de la DACK del 8852B.
const CONVERTIDORES: [(u32, u32); 10] = [
    (0xc0d4, 0x4486_888c),
    (0xc0d8, 0xc6ba_10e0),
    (0xc0dc, 0x30c5_2868),
    (0xc0e0, 0x0500_8128),
    (0xc0e4, 0x0000_272b),
    (0xc1d4, 0x4486_888c),
    (0xc1d8, 0xc6ba_10e0),
    (0xc1dc, 0x30c5_2868),
    (0xc1e0, 0x0500_8128),
    (0xc1e4, 0x0000_272b),
];

fn esperar_bb(r: &mut Regs<Bus>, dir: u32, mascara: u32, que: &str) -> Result<(), Fallo> {
    if espera::hasta(10_000, || campo(r, dir, mascara) != 0) {
        return Ok(());
    }
    r.comprobar(que)?;
    Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración no terminó: {que}")))
}

/// La continua de los convertidores de recepción de las dos cadenas, medida por
/// el chip y vuelta a cargar a mano.
fn continua_de_recepcion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner_campo(r, 0xc0f4, 0x30, 0);
    poner_campo(r, 0xc1d4, 0x30, 0);
    for (base, banco) in [(0xc000u32, 0x12b8u32), (0xc100, 0x32b8)] {
        poner(r, banco, 1 << 30);
        quitar(r, 0x032c, 1 << 30);
        quitar(r, 0x032c, 1 << 22);
        poner(r, 0x032c, 1 << 22);
        poner_campo(r, 0x030c, 0x0f00_0000, 0xf);
        quitar(r, 0x032c, 1 << 16);
        poner(r, base + 0xd4, 0x2);
        poner_campo(r, 0x030c, 0x0f00_0000, 0x3);
        poner(r, base + 0xf4, 0x800);
        quitar(r, base + 0xf4, 0x800);
        espera::pausa_us(1);
        poner_campo(r, base + 0xf4, 0x300, 0x1);
        esperar_bb(r, base + 0xfc, 0x1, "la continua de los convertidores de recepción")?;
        quitar(r, base + 0xd4, 0x2);
        poner(r, 0x032c, 1 << 16);
        poner_campo(r, 0x030c, 0x0f00_0000, 0xc);
        poner(r, 0x032c, 1 << 30);
        quitar(r, banco, 1 << 30);
    }
    // Leer lo medido y fijarlo.
    for base in [0xc000u32, 0xc100] {
        poner_campo(r, base + 0xf4, 0x300, 0);
        let i = campo(r, base + 0xfc, 0x000f_fc00);
        let q = campo(r, base + 0xfc, 0x3ff);
        poner_campo(r, base + 0xf0, 0x03ff_0000, i);
        poner_campo(r, base + 0xf4, 0xf, q >> 6);
        poner_campo(r, base + 0xf0, 0xfc00_0000, q & 0x3f);
        poner_campo(r, base + 0xf4, 0x30, 0x3);
    }
    r.comprobar("calibrar la continua de recepción")
}

/// La DACK de una cadena del 8852B: `analogico` es su registro de reloj
/// (0x12a0 o 0x32a0) y `base` sus convertidores.
fn dack_de(r: &mut Regs<Bus>, analogico: u32, banco: u32, base: u32) -> Result<(), Fallo> {
    poner(r, analogico, 1 << 15);
    poner_campo(r, analogico, 0x7000, 0x3);
    poner(r, banco, 1 << 30);
    poner(r, 0x030c, 1 << 28);
    quitar(r, 0x032c, 1 << 31);
    poner(r, base + 0xd8, 1 << 16);
    poner_campo(r, base + 0xdc, 0x0c00_0000, 0x3);
    quitar(r, base + 0x04, 1 << 30);
    quitar(r, base + 0x24, 1 << 30);
    poner_campo(r, base + 0x04, 0x3ff0_0000, 0x30);
    poner_campo(r, base + 0x04, 0xc000_0000, 0);
    for d in [base + 0x04, base + 0x24] {
        poner(r, d, 1 << 17);
    }
    for d in [base + 0x0c, base + 0x2c] {
        quitar(r, d, 1 << 2);
    }
    for d in [base + 0x04, base + 0x24] {
        poner(r, d, 1);
    }
    espera::pausa_us(1);

    // La cadena A espera a sus dos mitades; a la B le basta con una.
    let a = base == 0xc000;
    let esperar = |r: &mut Regs<Bus>, uno: u32, otro: u32, mascara: u32| -> Result<(), Fallo> {
        let listo = espera::hasta(10_000, || {
            let (x, y) = (campo(r, uno, mascara) != 0, campo(r, otro, mascara) != 0);
            if a { x && y } else { x || y }
        });
        r.comprobar("calibrar los convertidores de envío")?;
        if listo {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::PlazoVencido, "la calibración de los convertidores de envío no terminó"))
        }
    };
    esperar(r, base + 0x40, base + 0x64, 1 << 31)?;
    poner_campo(r, base + 0xdc, 0x0c00_0000, 0);
    for d in [base + 0x0c, base + 0x2c] {
        poner(r, d, 1 << 2);
    }
    if !a {
        espera::pausa_us(1);
    }
    esperar(r, base + 0x5c, base + 0x80, 0x4)?;
    for d in [base + 0x04, base + 0x24] {
        quitar(r, d, 1);
    }
    quitar(r, base + 0xd8, 1 << 16);
    quitar(r, analogico, 1 << 15);
    poner_campo(r, analogico, 0x7000, 0x7);
    quitar(r, banco, 1 << 30);
    r.comprobar("calibrar los convertidores de envío")
}

/// La calibración de los convertidores del 8852B.
fn dack(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    let modo = [rf_leer(r, chip, 0, 0x00, TODO_RF)?, rf_leer(r, chip, 1, 0x00, TODO_RF)?];
    r.e32(0x8040, 0xf);
    for (d, v) in CONVERTIDORES {
        crate::banda_base::escribir(r, d, v);
    }
    // La constante de continua del reloj.
    poner(r, 0xc0cc, 0x40);
    esperar_bb(r, 0xc0d0, 0x8, "la resistencia de los convertidores")?;
    quitar(r, 0xc0cc, 0x40);
    poner(r, 0xc094, 0x200);
    espera::pausa_us(1);
    quitar(r, 0xc094, 0x200);
    let medido = campo(r, 0xc0d0, 0x000f_8000);
    quitar(r, 0xc0cc, 0x200);
    poner_campo(r, 0xc0cc, 0x1f, medido);

    for cadena in 0..2 {
        rf_escribir(r, chip, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, chip, cadena, 0x00, TODO_RF, 0x3_37e1)?;
    }
    continua_de_recepcion(r)?;
    for cadena in 0..2 {
        rf_escribir(r, chip, cadena, 0x01, TODO_RF, 0)?;
    }
    dack_de(r, 0x12a0, 0x12b8, 0xc000)?;
    dack_de(r, 0x32a0, 0x32b8, 0xc100)?;
    for (cadena, v) in (0u8..).zip(modo) {
        rf_escribir(r, chip, cadena, 0x00, TODO_RF, v)?;
        rf_escribir(r, chip, cadena, 0x05, 0x1, 1)?;
    }
    Ok(())
}

/// Las que se hacen una vez al encender.
pub fn al_encender(r: &mut Regs<Bus>, chip: Chip, rfe: u8) -> Result<(), Fallo> {
    if chip == Chip::R8851b {
        calibracion_8851b::aack(r)?;
        rck(r, chip)?;
        return calibracion_8851b::dack(r);
    }
    if chip == Chip::R8852a {
        calibracion_8852a::rck(r)?;
        return calibracion_8852a::dack(r);
    }
    if chip == Chip::R8852c {
        return calibracion_8852c::al_encender(r);
    }
    rck(r, chip)?;
    if chip == Chip::R8852bt {
        calibracion_8852bt::dack(r, rfe)
    } else {
        dack(r, chip)
    }
}

/// Las que se repiten en cada canal: la continua de recepción, la de fase y
/// cuadratura y el lazo de potencia (`lazo`). El envío queda detenido mientras duran.
/// Con `completa` en falso (mientras se recorren canales) solo la primera.
pub fn en_el_canal(
    r: &mut Regs<Bus>,
    chip: Chip,
    ordenes: &mut Ordenes,
    s: &Sintonia,
    rfe: u8,
    mut lazo: Option<&mut tssi::Datos>,
    corte: u8,
    completa: bool,
) -> Result<Option<dpd::Seguimiento>, Fallo> {
    let hay_lazo = lazo.is_some();
    let activas = r.l16(0xc348);
    ordenes.colas_de_envio(r, chip, 0)?;
    let mut resultado = match chip {
        Chip::R8851b => calibracion_8851b::continua_de_recepcion(r),
        Chip::R8852a => calibracion_8852a::continua_de_recepcion(r),
        Chip::R8852c => calibracion_8852c::continua_de_recepcion(r),
        _ => continua_de_radio(r, chip),
    };
    if completa && resultado.is_ok() {
        resultado = match chip {
            Chip::R8852b => iqk_8852b::calibrar(r, s.cinco, s.ancho),
            Chip::R8852bt => iqk_8852bt::calibrar(r, s.cinco, s.ancho, rfe),
            Chip::R8852c => iqk_8852c::calibrar(r, s),
            Chip::R8852a => iqk_8852a::calibrar(r, s),
            Chip::R8851b => iqk_8851b::calibrar(r, s),
            _ => Ok(()),
        };
    }
    // El lazo de potencia se prepara en cada canal, también al recorrerlos.
    if let Some(datos) = lazo.take().filter(|_| resultado.is_ok()) {
        resultado = tssi::poner_canal(r, chip, datos, s, completa);
    }
    let mut predistorsion = None;
    if completa && resultado.is_ok() {
        resultado = match chip {
            Chip::R8852a => dpd_8852a::calibrar(r, s, hay_lazo, rfe, corte).map(|d| predistorsion = Some(d)),
            Chip::R8852b | Chip::R8852bt => {
                dpd::calibrar(r, chip, s, hay_lazo, corte).map(|d| predistorsion = Some(d))
            }
            Chip::R8851b => dpd_juegos::calibrar(r, chip, s, hay_lazo, corte)
                .map(|[t, _]| predistorsion = t.map(dpd::Seguimiento::Una)),
            // Solo el primer corte corre la curva con la temperatura.
            Chip::R8852c => dpd_juegos::calibrar(r, chip, s, hay_lazo, corte).map(|t| {
                predistorsion = (corte == 0).then_some(dpd::Seguimiento::PrimerCorte(t));
            }),
            _ => Ok(()),
        };
    }
    let vuelta = ordenes.colas_de_envio(r, chip, activas);
    resultado.and(vuelta).map(|()| predistorsion)
}

fn continua_de_radio(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    // Ninguna cadena puede estar enviando (modo 2).
    for cadena in 0..2 {
        if !esperar_rf(r, chip, cadena, (0x00, 0xf_0000), 5_000, |v| v != 2)? {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la cadena {cadena} no volvió a recibir")));
        }
    }
    for cadena in 0..2 {
        let encendida = rf_leer(r, chip, cadena, 0x05, TODO_RF)?;
        let sintonia = rf_leer(r, chip, cadena, 0x92, 0x2)?;
        rf_escribir(r, chip, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, chip, cadena, 0x92, 0x2, 0)?;
        rf_escribir(r, chip, cadena, 0x00, 0xf_0000, 0x3)?;
        rf_escribir(r, chip, cadena, 0x93, 0xf, 0)?;
        rf_escribir(r, chip, cadena, 0x92, 0x1, 0)?;
        rf_escribir(r, chip, cadena, 0x92, 0x1, 1)?;
        espera::pausa_ms(1);
        rf_escribir(r, chip, cadena, 0x92, 0x2, sintonia)?;
        rf_escribir(r, chip, cadena, 0x05, TODO_RF, encendida)?;
    }
    r.comprobar("calibrar la continua de recepción de la radio")
}

/// El umbral de detección según la señal de quien está más lejos (DIG): con
/// enlace, lo que llegue mucho más débil que eso no ocupa la radio. `senal` en
/// dBm; `None` sin enlace.
pub fn ajustar_ganancia(r: &mut Regs<Bus>, chip: Chip, corte: u8, ancho: u8, senal: Option<i8>, banda_base: u8) {
    // La escala es la señal más 110; sin enlace vale 22.
    let senal = senal.map_or(22, |dbm| (i32::from(dbm) + 110).clamp(0, 110));
    // Los 802.11ax descuentan además 7 por su filtro de banda lateral.
    let descuento = 16 + if chip.es_be() { 0 } else { 7 } + 3 * i32::from(ancho.min(3));
    let umbral = (senal.clamp(8 + descuento, 70 + descuento) - descuento - 8) >> 1;
    let cck = (senal - descuento).max(-18) - 110;
    if chip == Chip::R8922d {
        r.poner_campo32(0x2_6210, 0x07c0, umbral as u32);
        r.poner32(0x2_6210, 1 << 30);
        r.poner32(0x2_6050, 1 << 30);
        r.poner_campo32(0x2_6040, 0xff00_0000, cck as u32 & 0xff);
        return;
    }
    if chip.es_be() {
        // La segunda banda base del 8922A tiene estas páginas 0x1000 más allá.
        let en = u32::from(banda_base & 1) * 0x1000;
        r.poner_campo32(0x2_6a74 + en, 0x07c0, umbral as u32);
        r.poner32(0x2_6a74 + en, 1 << 30);
        r.poner32(0x2_6718 + en, 1 << 30);
        r.poner_campo32(0x2_6708 + en, 0xff00_0000, cck as u32 & 0xff);
        return;
    }
    let (registro, activar) =
        if matches!(chip, Chip::R8852a | Chip::R8852c) { (0x481c, 1 << 29) } else { (0x4860, 1 << 30) };
    poner_campo(r, registro, 0x07c0, umbral as u32);
    poner(r, registro, activar);
    // El de las tasas de 2,4 GHz (CCK), que no tienen los primeros cortes del
    // 8852A ni del 8852B.
    let con_cck = match chip {
        Chip::R8852a => corte > 1,
        Chip::R8852b => corte > 0,
        _ => true,
    };
    if con_cck {
        poner(r, 0x4b74, 1 << 30);
        poner_campo(r, 0x4b64, 0xff00_0000, cck as u32 & 0xff);
    }
}
