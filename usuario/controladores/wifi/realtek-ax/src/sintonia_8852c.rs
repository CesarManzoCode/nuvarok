//! La sintonía de canal del RTL8852C, en 2,4, 5 y 6 GHz: ganancias de
//! recepción, frecuencia y anchura en la banda base, espurios, por qué cadenas
//! se envía y la radio. Hasta 160 MHz.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::sintonia::{
    FILTRO_14, FILTRO_CCK, PASOS_LNA, PASOS_TIA, Sintonia, Sintonizador, mascara_de_5_mhz, tono_de_muesca, tono_fino,
};
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852c;

/// Los umbrales del CCK de cada canal de 2,4 GHz en este chip no son los de
/// los demás.
const BARKER: [u32; 14] = [
    0x1fe4f, 0x1ff5e, 0x2006c, 0x2017b, 0x2028a, 0x20399, 0x204a8, 0x205b6, 0x206c5, 0x207d4, 0x208e3, 0x209f2,
    0x20b00, 0x20d8a,
];
const CCK: [u32; 14] = [
    0x2bdac, 0x2bf21, 0x2c095, 0x2c209, 0x2c37e, 0x2c4f2, 0x2c666, 0x2c7db, 0x2c94f, 0x2cac3, 0x2cc38, 0x2cdac,
    0x2cf21, 0x2d29e,
];

/// La ganancia con la primera etapa puenteada: (registro en 2,4 GHz, máscara,
/// registro en 5 y 6, máscara). La cadena B va 0xc4 más arriba.
const PUENTE: [(u32, u32, u32, u32); 7] = [
    (0x4bb8, 0xff00_0000, 0x4bb4, 0x0000_00ff),
    (0x4bbc, 0x0000_00ff, 0x4bb4, 0x0000_ff00),
    (0x4bbc, 0x0000_ff00, 0x4bb4, 0x00ff_0000),
    (0x4bbc, 0x00ff_0000, 0x4bb4, 0xff00_0000),
    (0x4bbc, 0xff00_0000, 0x4bb8, 0x0000_00ff),
    (0x4bc0, 0x0000_00ff, 0x4bb8, 0x0000_ff00),
    (0x4bc0, 0x0000_ff00, 0x4bb8, 0x00ff_0000),
];

/// Las ganancias de cada cadena, tomadas de la tabla del firmware.
fn ganancias(r: &mut Regs<Bus>, sint: &Sintonizador, s: &Sintonia) {
    let Some(cadenas) = sint.tramos.get(s.tramo()) else { return };
    for (cadena, g) in cadenas.iter().enumerate() {
        for (pasos, valores) in [(&PASOS_LNA[..], &g.lna[..]), (&PASOS_TIA[..], &g.tia[..])] {
            for (&(dos, cinco, mascara), &v) in pasos.iter().zip(valores) {
                let registros = if s.cinco { cinco } else { dos };
                if let Some(&d) = registros.get(cadena) {
                    poner_campo(r, d, mascara, u32::from(v));
                }
            }
        }
        let c = cadena as u32;
        for (&(dos, mascara_dos, cinco, mascara_cinco), &v) in PUENTE.iter().zip(&g.puente) {
            let (d, mascara) = if s.cinco { (cinco, mascara_cinco) } else { (dos, mascara_dos) };
            poner_campo(r, d + c * 0xc4, mascara, u32::from(v));
        }
        if !s.cinco {
            continue;
        }
        // Los siete pasos van de cuatro por registro.
        let salto = c * 0xe4;
        for i in 0..7u32 {
            let mascara = 0xffu32 << (8 * (i % 4));
            let alto = (i / 4) * 4;
            let lugar = i as usize;
            poner_campo(r, 0x4668 + alto + salto, mascara, u32::from(g.compresion_lna[lugar]));
            poner_campo(r, 0x4670 + alto + salto, mascara, u32::from(g.compresion_tia[lugar]));
        }
        poner_campo(r, 0x4674 + salto, 0xff00_0000, u32::from(g.compresion_tia[7]));
    }
}

/// Corrige la ganancia informada con lo medido en fábrica.
fn correccion_de_fabrica(r: &mut Regs<Bus>, sint: &Sintonizador, s: &Sintonia) {
    let Some(f) = sint.ajuste.fabrica else { return };
    // La fila 0 es la de CCK, la 1 la de OFDM en 2,4 GHz, de la 2 a la 4 las
    // de 5 GHz y de la 5 en adelante las ocho partes de 6 GHz.
    let fila = if s.seis { 5 + usize::from(s.central.saturating_sub(1) / 32) } else { s.tramo() + 1 };
    let Some(&ofdm) = f.get(fila) else { return };
    let base = i32::from(sint.base_ganancia);
    let byte = |v: i32| u32::from(v.clamp(-128, 127) as i8 as u8);
    for (cadena, (rssi, informe, tabla)) in
        [(0x4694u32, 0x0000_ff00u32, 0x0000_00ffu32), (0x4778, 0x00ff_0000, 0x0000_ff00)].into_iter().enumerate()
    {
        if !s.cinco {
            let v = ((-i32::from(f[0][cadena])) << 3) + (base >> 1);
            poner_campo(r, 0x2340, 0x7f00, v.clamp(-64, 63) as u32 & 0x7f);
        }
        let desfase = -i32::from(ofdm[cadena]);
        poner_campo(r, rssi, 0x00ff_0000, byte(-((desfase << 2) + (base >> 2))));
        let v = byte(desfase << 4);
        poner_campo(r, 0x4e0c, informe, v);
        poner_campo(r, 0x4e2c, tabla, v);
    }
}

/// La frecuencia central, la banda y lo que depende de ellas.
fn frecuencia(r: &mut Regs<Bus>, sint: &Sintonizador, s: &Sintonia) {
    if !s.cinco {
        let i = usize::from(s.primario.saturating_sub(1)).min(13);
        poner_campo(r, 0x4a1c, 0x7_ffff, BARKER[i]);
        poner_campo(r, 0x4a20, 0x7_ffff, CCK[i]);
    }
    ganancias(r, sint, s);
    correccion_de_fabrica(r, sint, s);
    let dos = u32::from(!s.cinco);
    poner_campo(r, 0x4738, 1 << 17, dos);
    poner_campo(r, 0x4aa4, 1 << 17, dos);
    quitar(r, 0x4970, 1 << 1);
    let mhz = u32::from(s.centro_mhz).max(1);
    poner_campo(r, 0x4e30, 0x1fff, mhz);
    poner_campo(r, 0x4974, 0x7f, ((1 << 18) + mhz / 2) / mhz);
    if !s.cinco {
        let filtro = if s.central == 14 { &FILTRO_14 } else { &FILTRO_CCK };
        for (d, &v) in [0x45bc, 0x45cc, 0x45d0, 0x45d4, 0x45d8, 0x45c0, 0x45c4, 0x45c8].into_iter().zip(filtro) {
            poner_campo(r, d, 0x00ff_ffff, v);
        }
    }
    poner_campo(r, 0x0734, 0x00ff_0000, u32::from(s.codigo(s.primario)));
}

fn anchura(r: &mut Regs<Bus>, s: &Sintonia) {
    let lugar = if s.ancho == 0 { 0 } else { u32::from(s.lugar) };
    // Retardo de muestreo y filtro de cada cadena.
    let (retardo, filtro) = match s.ancho {
        3 => (0x1, 0xb),
        2 => (0x2, 0xd),
        _ => (0x3, 0xf),
    };
    poner_campo(r, 0x4974, 0xc000_0000, u32::from(s.ancho));
    poner_campo(r, 0x4978, 0x3000, 0);
    poner_campo(r, 0x4978, 0x0f00, lugar);
    for base in [0u32, 0x100] {
        poner_campo(r, 0xc0d4 + base, 0x0c00_0000, retardo);
        poner_campo(r, 0xc0d8 + base, 0x1e0, filtro);
    }
    let cuarenta = u32::from(s.ancho == 1);
    poner_campo(r, 0x4e30, 1 << 26, cuarenta);
    poner_campo(r, 0x4424, 1 << 2, cuarenta);
    for base in [0u32, 0x100] {
        poner_campo(r, 0xc0ec + base, 0x6000, 0);
        poner_campo(r, 0xc0e4 + base, 0x30, 2);
    }
    // Con 20 MHz el canal ocupado se mira entero.
    poner_campo(r, 0x0c9c, 0x000f_f000, if s.ancho == 0 { 0xff } else { 0 });
    poner_campo(r, 0x0ca0, 0x000f_f000, 0);
}

/// El CCK solo existe en 2,4 GHz.
fn cck(r: &mut Regs<Bus>, s: &Sintonia) {
    poner_campo(r, 0x0700, 0x20, u32::from(!s.cinco));
    poner_campo(r, 0x2320, 1, u32::from(s.cinco));
    poner_campo(r, 0x0c80, 1 << 31, u32::from(s.cinco));
}

/// El armónico del reloj que cae dentro del canal, en MHz.
fn espurio(s: &Sintonia) -> Option<i32> {
    match (s.cinco, s.seis, s.central, s.ancho) {
        (false, _, 5..=8 | 13, 0) => Some(if s.central == 13 { 2480 } else { 2440 }),
        (false, _, 3..=10, 1) => Some(2440),
        (true, false, 151 | 153 | 155 | 163, _) => Some(5760),
        (true, true, 195 | 197 | 199 | 207, _) => Some(6920),
        _ => None,
    }
}

/// Se le dice a la banda base qué tono del armónico ignorar y dónde ponerle
/// la muesca en cada cadena.
fn espurios(r: &mut Regs<Bus>, s: &Sintonia) {
    let mhz = espurio(s);
    match mhz {
        Some(mhz) => {
            poner_campo(r, 0x42ac, 0x7ff, tono_fino(mhz, s));
            poner(r, 0x42c4, 1 << 23);
        }
        None => quitar(r, 0x42c4, 1 << 23),
    }
    // A 160 MHz con el primario en los extremos la muesca es fija, haya
    // armónico o no.
    let fija = match (s.ancho, s.lugar) {
        (3, 2 | 7) => Some(0xe7f),
        (3, 1 | 8) => Some(0x280),
        _ => None,
    };
    for (una, otra) in [(0x4c14u32, 0x4c20u32), (0x4cd8, 0x4ce4)] {
        if let Some(v) = fija {
            for d in [una, otra] {
                poner_campo(r, d, 0x1fff, v);
                poner(r, d, 0x1000);
            }
            continue;
        }
        let Some(mhz) = mhz else {
            quitar(r, una, 0x1000);
            continue;
        };
        // A 160 MHz la muesca se mide desde 40 MHz hacia el armónico, y según
        // el lado del primario va en la segunda.
        let mut desde = *s;
        let mut segunda = false;
        if s.ancho == 3 {
            let centro = i32::from(s.centro_mhz);
            let fc = if mhz > centro { centro + 40 } else { centro - 40 };
            desde.centro_mhz = fc as u16;
            segunda = (fc > mhz && s.central < s.primario) || (fc < mhz && s.central > s.primario);
        }
        let (tono, fraccion) = tono_de_muesca(mhz, &desde);
        let (puesta, libre) = if segunda { (otra, una) } else { (una, otra) };
        poner_campo(r, puesta, 0xff, tono);
        poner_campo(r, puesta, 0xc00, fraccion);
        quitar(r, puesta, 0x1000);
        poner(r, puesta, 0x1000);
        quitar(r, libre, 0x1000);
    }
    // La ayuda a la detección se quita con el primario en los extremos.
    if matches!(s.lugar, 7 | 8) {
        quitar(r, 0x49e8, 0x80);
    } else {
        poner(r, 0x49e8, 0x80);
    }
}

/// En 2,4 GHz la cadena B comparte la entrada con el Bluetooth.
fn antena_compartida(r: &mut Regs<Bus>, s: &Sintonia) {
    let dos = !s.cinco;
    poner_campo(r, 0x4738, 1 << 19, u32::from(dos));
    quitar(r, 0x4738, 1 << 22);
    poner_campo(r, 0x476c, 0xff00_0000, if dos { 0x20 } else { 0x1a });
    poner_campo(r, 0x4778, 0x0000_00ff, if dos { 0x30 } else { 0x2a });
    poner_campo(r, 0x4aa4, 1 << 19, u32::from(dos));
    poner_campo(r, 0x4aa4, 1 << 22, u32::from(dos));
    if dos {
        poner_campo(r, 0x0980, 0x001e_0000, 0);
    } else {
        poner_campo(r, 0x0980, 0x001e_0000, 0xf);
        poner_campo(r, 0x0980, 0x3c00_0000, 0x4);
    }
    poner_campo(r, 0x4978, 1 << 14, u32::from(dos));
    poner_campo(r, 0x4974, 0x03c0_0000, if dos { 0x2 } else { 0 });
    poner_campo(r, 0x441c, 1 << 31, u32::from(dos));
    poner_campo(r, 0x0c6c, 1 << 21, u32::from(dos));
}

/// Por qué cadenas salen las tramas. En 6 GHz, solo por la B.
fn cadenas_de_envio(r: &mut Regs<Bus>, s: &Sintonia) {
    poner_campo(r, 0x09a4, 0x1c, 0);
    for d in (0xdc00..=0xddfc).step_by(4) {
        r.e32(d, 0);
    }
    // Los registros que cambian con las cadenas son el 0, el 1, el 2, el 7 y
    // el 8.
    let [c0, c1, c2, c7, c8] = if s.seis {
        [0x1111_1900, 0x2322_2222, 0x0120_9323, 0x3938_3939, 0x0000_3938]
    } else {
        [0x1999_9980, 0x3333_3333, 0x0120_9333, 0x3939_3939, 0x0000_3939]
    };
    let valores = [
        c0, c1, c2, 0x4924_9249, 0x1c9c_9c49, 0x3939_3939, 0x3939_3939, c7, c8, 0x0000_07c0, 0xe000_0000, 0,
    ];
    for (d, v) in (0xd800u32..).step_by(4).zip(valores) {
        r.e32(d, v);
    }
}

/// Reinicia la banda base con la escritura serie de la radio parada.
fn reiniciar(r: &mut Regs<Bus>) {
    for d in [0x1200, 0x3200] {
        poner_campo(r, d, 0x7000_0000, 0x7);
    }
    espera::pausa_us(1);
    poner_campo(r, 0x0704, 0x2, 1);
    poner_campo(r, 0x0704, 0x2, 0);
    for d in [0x1200, 0x3200] {
        poner_campo(r, d, 0x7000_0000, 0);
    }
    poner_campo(r, 0x0704, 0x2, 1);
}

fn banda_base_de(r: &mut Regs<Bus>, sint: &Sintonizador, s: &Sintonia) -> Result<(), Fallo> {
    frecuencia(r, sint, s);
    anchura(r, s);
    cck(r, s);
    espurios(r, s);
    antena_compartida(r, s);
    mascara_de_5_mhz(r, CHIP, s);
    // A 160 MHz (salvo el primer corte) se dice en qué mitad cae el primario.
    if s.ancho == 3 && sint.corte != 0 {
        let alta = u32::from(s.primario > s.central);
        quitar(r, 0x09d8, 1 << 26);
        poner_campo(r, 0x2410, 1 << 13, alta);
        r.poner_campo32(0xd848, 1 << 28, alta);
    }
    if s.seis && s.ancho == 3 {
        quitar(r, 0x46c0, 1);
    } else {
        poner(r, 0x46c0, 1);
    }
    for d in [0x58dc, 0x78dc] {
        poner_campo(r, d, 0xc000_0000, 1);
        poner_campo(r, d, 0xc000_0000, 3);
    }
    poner_campo(r, 0x40f8, 1, u32::from(s.seis));
    cadenas_de_envio(r, s);
    reiniciar(r);
    r.comprobar("sintonizar la banda base")
}

/// El canal y la anchura en la radio: en cada cadena hay el registro del lado
/// analógico y el del digital.
fn radio(r: &mut Regs<Bus>, corte: u8, s: &Sintonia) -> Result<(), Fallo> {
    // Los bits de banda: (17:16, 9:8).
    let banda: u32 = match (s.cinco, s.seis) {
        (false, _) => 0,
        (true, false) => 1 << 16 | 1 << 8,
        (true, true) => 3 << 16,
    };
    for cadena in 0..2 {
        for dir in [0x18, 0x1_0018] {
            let v = rf_leer(r, CHIP, cadena, dir, TODO_RF)?;
            let v = (v & !(0x3_0000 | 0x300 | 0xff)) | banda | u32::from(s.central);
            rf_escribir(r, CHIP, cadena, dir, TODO_RF, v)?;
            espera::pausa_us(100);
        }
    }
    let codigo: u32 = match s.ancho {
        0 => 3,
        1 => 2,
        2 => 1,
        _ => 0,
    };
    for cadena in 0..2u8 {
        for dir in [0x18, 0x1_0018] {
            let v = rf_leer(r, CHIP, cadena, dir, TODO_RF)?;
            rf_escribir(r, CHIP, cadena, dir, TODO_RF, (v & !0xc00) | codigo << 10)?;
        }
        // El primer corte necesita que la cadena B se reinicie en el canal.
        if cadena == 1 && corte == 0 {
            rf_escribir(r, CHIP, 1, 0x05, 0x1, 0)?;
            let de_a = rf_leer(r, CHIP, 0, 0x18, TODO_RF)?;
            rf_escribir(r, CHIP, 1, 0x19, 0x30, 0x3)?;
            rf_escribir(r, CHIP, 1, 0x18, TODO_RF, de_a)?;
            espera::pausa_us(100);
            rf_escribir(r, CHIP, 1, 0x05, 0x1, 1)?;
        }
    }
    // El filtro de banda base de cada cadena y el ancho de su amplificador.
    let filtro = match s.ancho {
        0 => 0x1b,
        1 => 0x13,
        2 => 0xb,
        _ => 0x3,
    };
    let amplificador = if s.ancho == 3 { 0 } else { 2 };
    for cadena in 0..2 {
        for (d, mascara, v) in [(0xee, 0x4, 1), (0x33, 0x1f, 0xa), (0x3f, 0x3f, filtro), (0xee, 0x4, 0), (0x8f, 0x60, amplificador)] {
            rf_escribir(r, CHIP, cadena, d, mascara, v)?;
        }
    }
    r.comprobar("sintonizar la radio")
}

pub fn banda_base_y_radio(r: &mut Regs<Bus>, sint: &Sintonizador, s: &Sintonia) -> Result<(), Fallo> {
    banda_base_de(r, sint, s)?;
    radio(r, sint.corte, s)
}
