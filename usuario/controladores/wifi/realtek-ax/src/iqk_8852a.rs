//! Calibración de fase y cuadratura (IQK) del 8852A, en cada canal y por
//! cadena: la fuga del oscilador local, el envío en cuatro potencias y la
//! recepción (de banda angosta en 2,4 GHz y en cuatro ganancias en 5 GHz).

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::iqk_8852b::Cadena;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852a;
const TODO: u32 = 0xffff_ffff;

const DE_BANDA: [u32; 3] = [0x2344, 0x58f0, 0x78f0];
const DE_RADIO: [u32; 8] = [0xef, 0xde, 0x00, 0x1e, 0x02, 0x85, 0x90, 0x05];

/// La banda base y los convertidores puestos para calibrar: registro, máscara y
/// valor de cada campo.
const PARA_CALIBRAR: [(u32, u32, u32); 34] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x5864, 0x1800_0000, 3),
    (0x7864, 0x1800_0000, 3),
    (0x12b8, 0x4000_0000, 1),
    (0x32b8, 0x4000_0000, 1),
    (0x030c, 0xff00_0000, 0x13),
    (0x032c, 0xffff_0000, 1),
    (0x12b8, 0x1000_0000, 1),
    (0x58c8, 0x0100_0000, 1),
    (0x78c8, 0x0100_0000, 1),
    (0x5864, 0xc000_0000, 3),
    (0x7864, 0xc000_0000, 3),
    (0x2008, 0x01ff_ffff, 0x01ff_ffff),
    (0x0c1c, 0x0000_0004, 1),
    (0x0700, 0x0800_0000, 1),
    (0x0c70, 0x0000_03ff, 0x3ff),
    (0x0c60, 0x0000_0003, 3),
    (0x0c6c, 0x0000_0001, 1),
    (0x58ac, 0x0800_0000, 1),
    (0x78ac, 0x0800_0000, 1),
    (0x0c3c, 0x0000_0200, 1),
    (0x2344, 0x8000_0000, 1),
    (0x4490, 0x8000_0000, 1),
    (0x12a0, 0x0000_7000, 7),
    (0x12a0, 0x0000_8000, 1),
    (0x12a0, 0x0007_0000, 3),
    (0x12a0, 0x0008_0000, 1),
    (0x32a0, 0x0007_0000, 3),
    (0x32a0, 0x0008_0000, 1),
    (0x0700, 0x0100_0000, 1),
    (0x0700, 0x0600_0000, 2),
    (0x20fc, 0xffff_0000, 0x3333),
    (0x58f0, 0x0008_0000, 0),
    (0x78f0, 0x0008_0000, 0),
];

/// Y de vuelta al funcionamiento.
const DE_VUELTA: [(u32, u32, u32); 20] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 0x4000_0000, 0),
    (0x32b8, 0x4000_0000, 0),
    (0x5864, 0xc000_0000, 0),
    (0x7864, 0xc000_0000, 0),
    (0x2008, 0x01ff_ffff, 0),
    (0x0c1c, 0x0000_0004, 0),
    (0x0700, 0x0800_0000, 0),
    (0x0c70, 0x0000_001f, 3),
    (0x0c70, 0x0000_03e0, 3),
    (0x12a0, 0x000f_f000, 0),
    (0x32a0, 0x000f_f000, 0),
    (0x0700, 0x0700_0000, 0),
    (0x5864, 0x2000_0000, 0),
    (0x7864, 0x2000_0000, 0),
    (0x0c3c, 0x0000_0200, 0),
    (0x2320, 0x0000_0001, 0),
    (0x20fc, 0xffff_0000, 0),
    (0x58c8, 0x0100_0000, 0),
    (0x78c8, 0x0100_0000, 0),
];

/// Las órdenes del secuenciador.
#[derive(Clone, Copy)]
enum Medida {
    FugaGruesa,
    FugaFina,
    Envio,
    Recepcion,
    RecepcionAngosta,
}

/// Dispara una medida. El secuenciador no informa el fallo; solo si terminó.
fn medir(c: &mut Cadena<'_>, que: Medida) -> bool {
    let n = u32::from(c.n);
    let propia = 1u32 << (4 + n);
    let ancho = u32::from(c.ancho);
    // Si la radio queda para la banda base, y el tono de la medida.
    let (orden, radio, tono) = match que {
        Medida::FugaGruesa => (0x108, 1, (0x0000_0fff, 0x009)),
        Medida::FugaFina => (0x208, 1, (0x0000_0fff, 0x009)),
        Medida::Envio => (0x008 | (0x8 + ancho) << 8, 0, (0x0000_0fff, 0x025)),
        Medida::Recepcion => (0x008 | (0xb + ancho) << 8, 1, (0x0fff_0000, 0x011)),
        Medida::RecepcionAngosta => (0x608, 1, (0x0fff_0000, 0x011)),
    };
    let control = 0x5864 + (n << 13);
    poner_campo(c.r, control, 1 << 29, radio);
    poner_campo(c.r, 0x802c, tono.0, tono.1);
    escribir(c.r, 0x8000, (orden | propia) + 1);
    poner_campo(c.r, 0x80b0, 1 << 28, 1);
    espera::pausa_us(1);
    let r = &mut *c.r;
    let listo = espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
    poner_campo(r, 0x8010, 0xff, 0);
    poner_campo(r, control, 1 << 29, 0);
    listo
}

/// Si la frecuencia del sintetizador de la cadena A va a las dos.
fn sintetizador(r: &mut Regs<Bus>) -> u32 {
    u32::from(campo(r, 0x035c, 0x0c00) == 1)
}

/// La radio puesta para medir la fuga y el envío.
fn radio_de_envio(c: &mut Cadena<'_>, a_las_dos: u32) -> Result<(), Fallo> {
    let n = u32::from(c.n);
    poner_campo(c.r, 0x12b8 + (n << 13), 1 << 30, 1);
    for v in [0x1f, 0x13] {
        poner_campo(c.r, 0x030c, 0xff00_0000, v);
        espera::pausa_us(1);
    }
    for v in [0x0001, 0x0041] {
        poner_campo(c.r, 0x032c, 0xffff_0000, v);
        espera::pausa_us(1);
    }
    for v in [0x0303, 0] {
        poner_campo(c.r, 0x20fc, 0xffff_0000, v);
    }
    if c.cinco {
        c.rf(0x85, 0x3, 0)?;
        c.rf(0xde, 0x000f_e000, 0x3f)?;
        c.rf(0x60, 0x7, 0x7)?;
    } else {
        c.rf(0x90, 0x3, 0)?;
        c.rf(0xde, 0x000f_e000, 0x3f)?;
        c.rf(0x51, 1 << 19, 0)?;
        c.rf(0x51, 1 << 11, 1)?;
        c.rf(0x52, 1 << 11, 1)?;
    }
    c.rf(0x55, 1, 0)?;
    c.rf(0xef, 1 << 2, 1)?;
    c.rf(0xdf, 1 << 2, 0)?;
    c.rf(0x33, 0x3ff, if c.cinco { 0x100 } else { 0 })?;
    c.rf(0x09, TODO_RF, 0x80200)?;
    c.rf(0x08, TODO_RF, 0x80200)?;
    if c.cinco {
        c.rf(0x3f, TODO_RF, 1)?;
        c.rf(0x3f, TODO_RF, 0)?;
    }
    c.rf(0x00, TODO_RF, 0x403e0 | a_las_dos)?;
    espera::pausa_us(1);
    Ok(())
}

/// Las corrientes de la fuga: cada intento usa la siguiente.
fn tabla_de_fuga(c: &mut Cadena<'_>, corriente: u32) -> Result<(), Fallo> {
    c.rf(0xef, TODO_RF, 0x2)?;
    c.rf(0x33, TODO_RF, u32::from(c.cinco))?;
    c.rf(0x3f, TODO_RF, corriente)?;
    c.rf(0xef, TODO_RF, 0)
}

/// Prepara la tabla de coeficientes y deja al secuenciador listo para medir.
fn elegir_grupo(c: &mut Cadena<'_>, para_envio: bool, grupo: u32) {
    c.bb(0x8124, if para_envio { 0x0f00 } else { 0x000f }, 0);
    c.bb(0x8154, 1 << 8, 1);
    c.bb(0x8154, 1 << 3, u32::from(para_envio));
    c.bb(0x8154, 0x3, grupo);
}

/// La fuga del oscilador local. Contesta si quedó dentro de rango.
fn fuga(c: &mut Cadena<'_>, a_las_dos: u32) -> Result<bool, Fallo> {
    let tono = if c.cinco { 0x12 } else { 0x09 };
    c.rf(0x56, 0xffff, if c.cinco { 0xe4e0 } else { 0xe5e0 })?;
    poner_campo(c.r, 0x8034, 0x30, 0x3);
    let modo = c.leer_rf(0x00)?;
    poner_campo(c.r, 0x8020, 0x000f_ffff, modo | a_las_dos);
    elegir_grupo(c, true, 0);
    poner_campo(c.r, 0x0c60, 1 << 1, 1);
    poner_campo(c.r, 0x8010, 0xff, 0);
    c.bb(0x81cc, TODO, tono);
    medir(c, Medida::FugaGruesa);
    espera::pausa_us(10);
    c.bb(0x81cc, TODO, tono);
    medir(c, Medida::FugaFina);
    let resto = c.leer_rf(0x58)?;
    let en_rango = |v: u32| (0x2..=0x1d).contains(&v);
    Ok(en_rango((resto >> 15) & 0x1f) && en_rango((resto >> 10) & 0x1f))
}

/// El envío, en cuatro potencias.
fn envio(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    // Ganancia del amplificador, tono y atenuador del mezclador, por grupo.
    let grupos: [(u32, u32, u32); 4] = if c.cinco {
        [(0xe466, 0x12, 0), (0x646d, 0x12, 0), (0xe4e2, 0x12, 0), (0x64ed, 0x1b, 0)]
    } else {
        [(0x60e8, 0x09, 0), (0x60f0, 0x12, 1), (0x61e8, 0x12, 1), (0x61ed, 0x12, 1)]
    };
    for (g, (ganancia, tono, atenuador)) in grupos.into_iter().enumerate() {
        c.bb(0x8148, 0x1f, if c.cinco { 0x04 } else { 0x08 });
        c.rf(0x56, 0xffff, ganancia)?;
        if !c.cinco {
            c.rf(0x51, 1 << 11, atenuador)?;
            c.rf(0x52, 1 << 11, atenuador)?;
        }
        c.bb(0x81cc, TODO, tono);
        elegir_grupo(c, true, g as u32);
        poner_campo(c.r, 0x8010, 0xff, 0);
        medir(c, Medida::Envio);
    }
    c.bb(0x8124, 0x0f00, 0x5);
    Ok(())
}

/// Los relojes, la banda base y la radio para medir la recepción.
fn preparar_recepcion(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let n = u32::from(c.n);
    let (coeficientes, reloj) = if c.ancho == 2 { (0x4d00_0a08, 2) } else { (0x4400_0a08, 1) };
    c.bb(0x8120, TODO, coeficientes);
    let propio = 0x12a0 + (n << 13);
    poner_campo(c.r, propio, 0x0007_0000, reloj);
    poner_campo(c.r, propio, 1 << 19, 1);
    poner_campo(c.r, 0x0700, 1 << 24, 1);
    poner_campo(c.r, 0x0700, 0x0600_0000, u32::from(c.ancho == 2));

    poner_campo(c.r, 0x12b8 + (n << 13), 1 << 30, 1);
    poner_campo(c.r, 0x030c, 0xff00_0000, 0x3);
    poner_campo(c.r, 0x032c, 0xffff_0000, 0xa041);
    espera::pausa_us(1);
    poner_campo(c.r, 0x030c, 0x0c00_0000, 0x3);
    poner_campo(c.r, 0x032c, 1 << 22, 0);
    espera::pausa_us(1);
    poner_campo(c.r, 0x032c, 1 << 22, 1);
    poner_campo(c.r, 0x030c, 0x0c00_0000, 0);
    espera::pausa_us(1);
    for v in [0x0303, 0] {
        poner_campo(c.r, 0x20fc, 0xffff_0000, v);
    }

    c.rf(0x00, 0x000f_0000, 0x7)?;
    if c.cinco {
        c.rf(0x02, 0x0007_0000, 0x5)?;
        c.rf(0x20, 1 << 7, 1)?;
    } else {
        c.rf(0x20, 1 << 8, 1)?;
    }
    let canal = c.leer_rf(0x18)?;
    c.rf(0x1f, TODO_RF, canal)?;
    c.rf(0x1e, 0x3f, 0x13)?;
    c.rf(0x1e, 1 << 19, 0)?;
    c.rf(0x1e, 1 << 19, 1)?;
    espera::pausa_us(128);
    Ok(())
}

/// Pide una medida de recepción en el grupo `grupo`.
fn medir_recepcion(c: &mut Cadena<'_>, grupo: u32, que: Medida, a_las_dos: u32) -> Result<bool, Fallo> {
    poner_campo(c.r, 0x8034, 0x30, 0x3);
    let modo = c.leer_rf(0x00)?;
    poner_campo(c.r, 0x8024, 0x000f_ffff, modo | a_las_dos);
    escribir(c.r, 0x8018, 0x4001_0100);
    elegir_grupo(c, false, grupo);
    poner_campo(c.r, 0x0c60, 1 << 1, 1);
    poner_campo(c.r, 0x8010, 0xff, 0);
    Ok(medir(c, que))
}

/// La recepción. Contesta la corrección que corresponde dejar.
fn recepcion(c: &mut Cadena<'_>, a_las_dos: u32) -> Result<u32, Fallo> {
    let salida = if c.cinco {
        for (g, (ganancia, fina, gruesa)) in
            [(0x18c, 0x00, 7), (0x1a0, 0x00, 5), (0x28c, 0x07, 1), (0x2a0, 0x30, 1)].into_iter().enumerate()
        {
            c.rf(0x00, 0x3ff0, ganancia)?;
            c.rf(0x8c, 0x03f8, fina)?;
            c.rf(0x8c, 0x1c00, gruesa)?;
            medir_recepcion(c, g as u32, Medida::Recepcion, a_las_dos)?;
        }
        c.bb(0x8124, 0x000f, 0x5);
        0x4000_0000
    } else {
        c.rf(0x00, 0x3ff0, 0x1e0)?;
        c.rf(0x83, 0x0001_fc00, 0x15)?;
        c.rf(0x83, 0x0300, 0)?;
        if medir_recepcion(c, 0, Medida::RecepcionAngosta, a_las_dos)? {
            leer(c.r, 0x813c + (u32::from(c.n) << 8)) | 0x2
        } else {
            0x4000_0002
        }
    };
    c.rf(0x20, if c.cinco { 1 << 7 } else { 1 << 8 }, 0)?;
    c.rf(0x1e, 1 << 19, 0)?;
    if c.cinco {
        c.rf(0x02, 0x0007_0000, 0)?;
    }
    Ok(salida)
}

fn calibrar_cadena(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let a_las_dos = sintetizador(c.r);
    c.bb(0x8104, 0x1, 0);
    c.bb(0x8154, 1 << 2, 0);
    c.rf(0x05, 0x1, 0)?;
    escribir(c.r, 0x8008, 0x0000_0080);
    escribir(c.r, 0x8080, 0);
    escribir(c.r, 0x8088, 0x81ff_010a);
    escribir(c.r, 0x80d0, 0x0020_0000);
    escribir(c.r, 0x8074, 0x8000_0000);
    c.bb(0x81dc, TODO, 0);
    c.bb(0x8120, TODO, 0xce00_0a08);

    for corriente in 1..=3 {
        tabla_de_fuga(c, corriente)?;
        radio_de_envio(c, a_las_dos)?;
        if fuga(c, a_las_dos)? {
            break;
        }
    }
    envio(c)?;
    preparar_recepcion(c)?;
    let de_recepcion = recepcion(c, a_las_dos)?;

    c.bb(0x8138, TODO, 0x4000_0000);
    c.bb(0x813c, TODO, de_recepcion);
    Ok(())
}

/// Saca al secuenciador y a la radio del modo de calibración.
fn cerrar(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    escribir(c.r, 0x8008, 0);
    escribir(c.r, 0x8074, 0);
    escribir(c.r, 0x8088, 0x8000_0000);
    escribir(c.r, 0x80d0, 0);
    poner_campo(c.r, 0x80e0, 1, 0);
    c.bb(0x8120, TODO, 0x1001_0000);
    c.bb(0x8140, 1 << 8, 0);
    c.bb(0x8150, TODO, 0xe4e4_e4e4);
    c.bb(0x8154, 1 << 8, 0);
    c.bb(0x81cc, 0x3f, 0);
    c.bb(0x81dc, TODO, 0x0000_0002);
    c.rf(0xef, 1 << 2, 0)?;
    c.rf(0xde, 0x000f_e000, 0)?;
    c.rf(0x00, 0x000f_0000, 0x3)?;
    c.rf(0x5c, 1 << 19, 0)?;
    c.rf(0x5e, 1 << 19, 0)?;
    c.rf(0x05, 0x1, 1)
}

/// Calibra las dos cadenas en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    escribir(r, 0x9fe0, 0);
    for n in 0..2u8 {
        // El secuenciador lee de acá en qué canal está.
        let propia = 16 * u32::from(n);
        poner_campo(r, 0x9fe0, 0xff00_0000, 0x2a);
        poner_campo(r, 0x9fe4, 0x000f << propia, u32::from(s.cinco));
        poner_campo(r, 0x9fe4, 0x00f0 << propia, u32::from(s.ancho));
        poner_campo(r, 0x9fe4, 0xff00 << propia, u32::from(s.central));
        poner_campo(r, 0x9fe8, 0x00ff, 0x0d);

        let de_banda = DE_BANDA.map(|d| leer(r, d));
        let mut de_radio = [0; DE_RADIO.len()];
        for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
            *v = rf_leer(r, CHIP, n, dir, TODO_RF)?;
        }
        for (dir, mascara, valor) in PARA_CALIBRAR {
            poner_campo(r, dir, mascara, valor);
        }
        let mut c = Cadena { r: &mut *r, chip: CHIP, n, cinco: s.cinco, ancho: s.ancho };
        let salio = calibrar_cadena(&mut c);
        let cerrado = cerrar(&mut c);
        for (dir, mascara, valor) in DE_VUELTA {
            poner_campo(r, dir, mascara, valor);
        }
        for (v, dir) in de_banda.into_iter().zip(DE_BANDA) {
            escribir(r, dir, v);
        }
        for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
            rf_escribir(r, CHIP, n, dir, TODO_RF, v)?;
        }
        salio.and(cerrado)?;
    }
    r.comprobar("calibrar fase y cuadratura")
}
