//! La inicialización del MAC 802.11ax con el firmware ya arrancado: banda base
//! y radio alimentadas, reparto definitivo de la memoria de paquetes, control
//! de flujo, motores de datos (DMAC) y de control (CMAC) y ajustes del bus.

use controlador::buses::usb::Velocidad;
use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::chip::Chip;
use crate::enlace;
use crate::transporte::Bus;

/// Cómo se reparten los búferes en funcionamiento normal.
struct Paginas {
    /// (enlazadas, sueltas) de 64 bytes.
    wde: (u16, u16),
    /// (enlazadas, sueltas) de 128 bytes.
    ple: (u16, u16),
    /// Cuotas WDE: interfaz, procesador, entrada y entrada/salida.
    wde_cuota: [u16; 4],
    ple_min: &'static [u16; 12],
    ple_max: &'static [u16; 12],
}

/// Los doce canales de envío: (páginas mínimas, máximas, grupo).
type Canales = [(u16, u16, u8); 12];

struct Flujo {
    canales: &'static Canales,
    /// Páginas comunes: grupo 0, grupo 1, máximo y umbral de informes.
    comunes: (u16, u16, u16, u16),
    /// Adelanto de páginas: datos, órdenes, informes 0-7 e informes 8-11.
    adelanto: [u16; 4],
    /// Condiciones de lleno, en el mismo orden.
    lleno: [u32; 4],
}

macro_rules! cuota {
    ($($n:ident = [$($v:expr),*];)*) => { $(const $n: [u16; 12] = [$($v),*];)* };
}

cuota! {
    PLE2 = [1536, 0, 16, 20, 13, 26, 360, 0, 32, 40, 8, 0];
    PLE3 = [1536, 0, 1149, 20, 64, 1159, 1493, 0, 64, 128, 120, 0];
    PLE34 = [320, 0, 16, 16, 26, 0, 178, 0, 16, 1, 8, 0];
    PLE35 = [320, 0, 123, 16, 133, 0, 285, 0, 123, 1, 24, 0];
    PLE4 = [264, 0, 16, 20, 26, 13, 356, 0, 32, 40, 8, 0];
    PLE5 = [264, 0, 32, 20, 64, 13, 1101, 0, 64, 128, 120, 0];
    PLE18 = [147, 0, 16, 20, 17, 13, 89, 0, 32, 14, 8, 0];
    PLE58 = [147, 0, 16, 20, 157, 13, 229, 0, 172, 14, 24, 0];
    PLE25 = [1536, 0, 16, 48, 13, 13, 360, 0, 32, 40, 8, 0];
    PLE26 = [2654, 0, 1134, 48, 64, 13, 1478, 0, 64, 128, 120, 0];
    PLE27 = [1040, 0, 16, 48, 13, 13, 178, 0, 32, 14, 8, 0];
    PLE28 = [1040, 0, 32, 48, 43, 13, 208, 0, 62, 14, 24, 0];
    PLE42 = [1068, 0, 16, 48, 4, 13, 178, 0, 16, 1, 8, 16];
    PLE43 = [3068, 0, 32, 48, 4, 13, 178, 0, 16, 1, 8, 16];
    PLE46 = [525, 0, 16, 20, 13, 13, 178, 0, 32, 62, 8, 16];
    PLE47 = [525, 0, 32, 20, 1034, 13, 1199, 0, 1053, 62, 160, 1037];
    PLE57 = [147, 0, 16, 20, 13, 13, 178, 0, 32, 14, 8, 0];
    PLE59 = [147, 0, 32, 20, 1860, 13, 2025, 0, 1879, 14, 24, 0];
    PLE61 = [858, 0, 16, 48, 4, 13, 370, 0, 32, 14, 8, 0];
    PLE62 = [858, 0, 32, 48, 37, 13, 403, 0, 65, 14, 24, 0];
    PLE78 = [1560, 0, 16, 48, 13, 13, 390, 0, 32, 38, 8, 16];
    PLE79 = [1560, 0, 32, 48, 1253, 13, 1630, 0, 1272, 38, 120, 1256];
}

/// El reparto para una sola red, según el chip y la velocidad del bus.
fn paginas(chip: Chip, via: Via, super_: bool) -> Option<Paginas> {
    let p = |wde, ple, wde_cuota, ple_min, ple_max| Some(Paginas { wde, ple, wde_cuota, ple_min, ple_max });
    if via == Via::Sdio {
        return match chip {
            Chip::R8852a => p((768, 0), (3184, 16), [512, 196, 0, 60], &PLE2, &PLE3),
            Chip::R8852b | Chip::R8851b => p((126, 2), (688, 16), [112, 8, 0, 6], &PLE34, &PLE35),
            _ => None,
        };
    }
    let usb = via == Via::Usb;
    match (chip, usb) {
        (Chip::R8852a, false) => p((4095, 1), (1520, 16), [3792, 196, 0, 107], &PLE4, &PLE5),
        (Chip::R8852a, true) => p((768, 0), (3184, 16), [512, 196, 0, 60], &PLE25, &PLE26),
        (Chip::R8852b, false) => p((510, 2), (496, 16), [446, 48, 0, 16], &PLE18, &PLE58),
        (Chip::R8852b, true) => p((220, 36), (1392, 16), [210, 2, 0, 8], &PLE27, &PLE28),
        (Chip::R8851b, false) => p((512, 0), (496, 16), [448, 48, 0, 16], &PLE18, &PLE58),
        (Chip::R8851b, true) if super_ => p((220, 36), (1392, 16), [210, 2, 0, 8], &PLE27, &PLE28),
        (Chip::R8851b, true) => p((220, 36), (1396, 12), [210, 2, 0, 8], &PLE61, &PLE62),
        (Chip::R8852bt, false) => p((1022, 2), (2288, 16), [958, 48, 0, 16], &PLE57, &PLE59),
        (Chip::R8852c, false) => p((3328, 0), (1904, 16), [3228, 60, 0, 40], &PLE46, &PLE47),
        (Chip::R8852c, true) if super_ => p((354, 30), (3368, 24), [344, 2, 0, 8], &PLE42, &PLE43),
        (Chip::R8852c, true) => p((384, 0), (3374, 18), [338, 6, 0, 40], &PLE78, &PLE79),
        _ => None,
    }
}

/// Los canales con las mismas cuotas en los ocho de acceso y en los cuatro de
/// gestión, que es como se reparten todos.
const fn canales(acceso: [(u16, u16); 8], gestion: [(u16, u16); 4], grupos: u16) -> Canales {
    let mut c = [(0, 0, 0); 12];
    let mut i = 0;
    while i < 12 {
        let (min, max) = if i < 8 { acceso[i] } else { gestion[i - 8] };
        c[i] = (min, max, (grupos >> i & 1) as u8);
        i += 1;
    }
    c
}

const NADA: (u16, u16) = (0, 0);
/// Canales 4 a 7 y el segundo par de gestión en el segundo grupo.
const DOS_GRUPOS: u16 = 0b1100_1111_0000;

static C8852A_PCIE: Canales = canales([(128, 1896); 8], [(32, 1896), (128, 1896), (32, 1896), (128, 1896)], DOS_GRUPOS);
static C8852A_USB: Canales = canales(
    [(22, 402), NADA, (22, 402), NADA, (22, 402), NADA, (22, 402), NADA],
    [(22, 402), NADA, (22, 402), NADA],
    0,
);
static C8852B_PCIE: Canales = canales(
    [(5, 341), (5, 341), (4, 342), (4, 342), NADA, NADA, NADA, NADA],
    [(4, 342), (4, 342), NADA, NADA],
    0,
);
static C8852B_USB: Canales = canales(
    [(18, 210), (18, 210), (18, 210), (18, 210), NADA, NADA, NADA, NADA],
    [(18, 210), (18, 210), NADA, NADA],
    0,
);
static C8851B_PCIE: Canales = canales(
    [(5, 343), (5, 343), (5, 343), (5, 343), NADA, NADA, NADA, NADA],
    [(4, 344), (4, 344), NADA, NADA],
    0,
);
static C8852BT_PCIE: Canales = canales(
    [(16, 742), (16, 742), (16, 742), (16, 742), NADA, NADA, NADA, NADA],
    [(15, 743), (15, 743), NADA, NADA],
    0,
);
static C8852C_PCIE: Canales = canales([(13, 1614); 8], [(13, 1614); 4], DOS_GRUPOS);
static C8852C_USB: Canales = canales(
    [(18, 344), NADA, (18, 344), NADA, (18, 344), NADA, (18, 344), NADA],
    [(18, 344), NADA, (18, 344), NADA],
    0,
);

static C8852A_SDIO: Canales = canales([(2, 490); 8], [(2, 490); 4], 0);
static C8852B_SDIO: Canales = canales(
    [(2, 102), (2, 102), (2, 102), (2, 102), NADA, NADA, NADA, NADA],
    [(2, 102), (2, 102), NADA, NADA],
    DOS_GRUPOS,
);

fn flujo(chip: Chip, via: Via) -> Option<Flujo> {
    if via == Via::Sdio {
        let (canales, comunes): (&'static Canales, _) = match chip {
            Chip::R8852a => (&C8852A_SDIO, (512, 0, 512, 104)),
            Chip::R8852b | Chip::R8851b => (&C8852B_SDIO, (112, 0, 112, 0)),
            _ => return None,
        };
        return Some(Flujo { canales, comunes, adelanto: [1, 40, 0, 0], lleno: [0; 4] });
    }
    let usb = via == Via::Usb;
    let (canales, comunes, adelanto_usb): (&'static Canales, _, _) = match (chip, usb) {
        (Chip::R8852a, false) => (&C8852A_PCIE, (1896, 1896, 3792, 0), [0; 4]),
        (Chip::R8852a, true) => (&C8852A_USB, (512, 0, 512, 104), [11, 32, 76, 25]),
        (Chip::R8852b, false) => (&C8852B_PCIE, (446, 0, 446, 0), [0; 4]),
        (Chip::R8852b, true) => (&C8852B_USB, (210, 0, 210, 0), [9, 32, 64, 24]),
        (Chip::R8851b, false) => (&C8851B_PCIE, (448, 0, 448, 0), [0; 4]),
        (Chip::R8851b, true) => (&C8852B_USB, (210, 0, 210, 0), [9, 32, 64, 24]),
        (Chip::R8852bt, false) => (&C8852BT_PCIE, (958, 0, 958, 0), [0; 4]),
        (Chip::R8852c, false) => (&C8852C_PCIE, (1614, 1614, 3228, 0), [0; 4]),
        (Chip::R8852c, true) => (&C8852C_USB, (344, 0, 344, 0), [9, 32, 146, 146]),
        _ => return None,
    };
    Some(if usb {
        Flujo { canales, comunes, adelanto: adelanto_usb, lleno: [1; 4] }
    } else {
        Flujo { canales, comunes, adelanto: [2, 40, 0, 0], lleno: [1, 0, 0, 0] }
    })
}

/// Corta la alimentación de la banda base y la radio.
pub fn apagar_radio(r: &mut Regs<Bus>) {
    r.quitar8(0x0002, 0x3);
    r.quitar32(0x02f0, 0x8000 | 0x200 | 0x80 | 0x2);
    r.quitar8(0x8040, 0x8);
}

/// Alimenta la banda base y la radio.
pub fn encender_radio(r: &mut Regs<Bus>) {
    r.poner8(0x0002, 0x3);
    r.poner32(0x02f0, 0x8000 | 0x200 | 0x80 | 0x2);
    r.poner8(0x8040, 0x8);
}

/// Las funciones de los dos motores del MAC.
fn funciones(r: &mut Regs<Bus>, chip: Chip) {
    let mut dmac: u32 = 1 << 30
        | 1 << 29
        | 1 << 16
        | 1 << 18
        | 1 << 19
        | 1 << 20
        | 1 << 21
        | 1 << 22
        | 1 << 24
        | 1 << 25
        | 1 << 27
        | 1 << 28
        | 1 << 31;
    if chip == Chip::R8852c {
        dmac |= 1 << 14;
    }
    r.e32(0x8400, dmac);
    let mut reloj: u32 = 1 << 16 | 1 << 17 | 1 << 18 | 1 << 19 | 1 << 20 | 1 << 24 | 1 << 25 | 1 << 27;
    if chip == Chip::R8852bt {
        reloj |= 1 << 9;
    }
    r.e32(0x8404, reloj);
    r.poner32(0xc004, 1 << 30 | 0x3f);
    r.poner32(0xc000, 1 << 31 | 1 << 30 | 1 << 29 | 1 << 28 | 0x3f);
    if chip != Chip::R8852c {
        r.poner32(0x0200, 0xe000);
    }
}

/// El reparto definitivo de la memoria de paquetes.
fn memoria(r: &mut Regs<Bus>, chip: Chip, p: &Paginas) -> Result<(), Fallo> {
    let dle: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, dle);
    r.poner32(0x8404, if chip == Chip::R8851b { dle | 1 << 9 } else { dle });

    let v = r.l32(0x8c08) & !(0x3 | 0x3f00 | 0x1fff_0000);
    r.e32(0x8c08, v | u32::from(p.wde.0) << 16);
    let borde = (u32::from(p.wde.0) + u32::from(p.wde.1)) * 64 / 0x2000;
    let v = r.l32(0x9008) & !(0x3 | 0x3f00 | 0x1fff_0000);
    r.e32(0x9008, v | 0x1 | (borde & 0x3f) << 8 | u32::from(p.ple.0) << 16);

    // La cuota mínima y la máxima de WDE son iguales en este reparto.
    for (d, c) in [0x8c40u32, 0x8c44, 0x8c4c, 0x8c50].into_iter().zip(p.wde_cuota) {
        r.e32(d, u32::from(c) | u32::from(c) << 16);
    }
    let cuantas = if chip == Chip::R8852c { 12 } else { 11 };
    for (i, (min, max)) in p.ple_min.iter().zip(p.ple_max).enumerate().take(cuantas) {
        r.e32(0x9040 + 4 * i as u32, u32::from(*min) | u32::from(*max) << 16);
    }
    r.poner32(0x8400, dle);
    r.esperar32("repartir la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    r.esperar32("repartir la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)
}

/// El control de flujo de las páginas que gasta cada canal de envío.
fn control_de_flujo(r: &mut Regs<Bus>, chip: Chip, f: &Flujo) -> Result<(), Fallo> {
    let c = chip == Chip::R8852c;
    let (control, adelanto, canal, comun, maximo, informe, umbral) = if c {
        (0x1700, 0x1704, 0x1710, 0x1790, 0x1794, 0x17a0, 0x17a4)
    } else {
        (0x8a00, 0x8a04, 0x8a10, 0x8a90, 0x8a94, 0x8aa0, 0x8aa4)
    };
    r.quitar32(control, 0x9);
    // Los chips de una sola tanda de canales no tienen los de acceso 4 a 7 ni
    // el segundo par de gestión.
    let sin_canales: u16 = if matches!(chip, Chip::R8852a | Chip::R8852c) { 0 } else { DOS_GRUPOS };
    for (i, &(min, max, grupo)) in f.canales.iter().enumerate() {
        if sin_canales >> i & 1 == 0 {
            let v = u32::from(min) | u32::from(max) << 16 | u32::from(grupo) << 31;
            r.e32(canal + 4 * i as u32, v);
        }
    }
    let (g0, g1, tope, wp) = f.comunes;
    r.e32(comun, u32::from(g0) | u32::from(g1) << 16);
    r.e32(umbral, u32::from(wp));
    r.e32(adelanto, u32::from(f.adelanto[0]) | u32::from(f.adelanto[1]) << 16);
    r.e32(maximo, u32::from(tope));
    r.e32(informe, u32::from(f.adelanto[2]) | u32::from(f.adelanto[3]) << 16);
    let modo = match r.via() {
        Via::Pcie => 0,
        Via::Usb => 1,
        Via::Sdio => 2,
    };
    let v = r.l32(control) & !(0x3 << 1 | 0x3 << 4 | 0x3 << 10 | 0x3 << 6 | 0x3 << 8);
    let [datos, ordenes, informes, informes_altos] = f.lleno;
    r.e32(control, v | modo << 1 | datos << 4 | ordenes << 10 | informes << 6 | informes_altos << 8);
    r.poner32(control, 0x1 | 0x8);
    espera::pausa_us(10);
    r.bus.repartir_paginas(f.canales, wp);
    r.comprobar("preparar el control de flujo")
}

/// El motor de datos: planificador, procesado de tramas y cifrado.
fn motor_de_datos(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    r.poner8(0x9e10, 0x1);
    r.esperar32("preparar el planificador de estaciones", 2_000, 0x9e10, 1 << 31, 1 << 31)?;
    r.poner32(0x9e10, 1 << 29);
    r.quitar32(0x9e10, 1 << 28);
    if chip == Chip::R8852c {
        r.poner_campo32(0x9e50, 0x3f00, 0xa);
    }

    r.e32(0x9c04, 0x02a9_5a95);
    r.e32(0x9c14, 0xaa55);
    r.poner32(0x9c00, 0x3);
    r.e32(0x9c40, 0x010e_05f0);

    // Cifrado y descifrado en el chip.
    let mut v = r.l32(0x9d00) | 0x700 | 0x3 | 0xc;
    if chip == Chip::R8852c {
        v |= 0x10;
    }
    if matches!(chip, Chip::R8852a | Chip::R8852b | Chip::R8851b) || (chip == Chip::R8852c && r.via() == Via::Usb) {
        v &= !0x800;
    }
    r.e32(0x9d00, v);
    r.poner32(0x9d04, 0x3);
    if chip == Chip::R8852c {
        r.poner_campo32(0x9d1c, 0xc000_0000, 2);
    }
    r.comprobar("preparar el motor de datos")
}

/// El motor de control de la primera banda: planificador, filtros, detección de
/// canal, NAV, tiempos de respuesta y colas.
fn motor_de_control(r: &mut Regs<Bus>, chip: Chip, corte: u8, paginas: &Paginas) -> Result<(), Fallo> {
    let c = chip == Chip::R8852c;
    let a = chip == Chip::R8852a;
    let ocho = matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b);

    r.poner_campo32(0xc33c, 0x7f, if c { 0x41 } else { 0x47 });
    if ocho {
        r.poner32(0xc3fc, 0x2);
    }
    r.quitar32(0xc340, 0x20);
    if !c || r.l32(0x9d00) & 0x800 == 0 {
        r.poner_campo32(0xc338, 0x1f, 0x18);
    }

    // Vaciar la memoria de direcciones.
    r.poner32(0xce34, 0x7f << 16 | 0x100 | 0x1);
    let limpia = espera::hasta(2_000, || r.l16(0xce34) & 0x100 == 0);
    r.comprobar("vaciar la memoria de direcciones")?;
    if !limpia {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la memoria de direcciones del chip no terminó de vaciarse"));
    }

    // Todas las tramas de gestión, control y datos van al equipo.
    for d in [0xce28, 0xce24, 0xce2c] {
        r.e32(d, 0x5555_5555);
    }
    r.e32(0xce20, FILTRO_RECEPCION);
    r.e16(0xce04, 0x7f);

    // Qué detecciones de canal ocupado frenan el envío.
    let v = r.l32(0xc390) | 0x7000_0000 | 0x0100_0000 | 0x0020_0000 | 0x0001_0000 | 0xff;
    r.e32(0xc390, v & !(0x8000_0000 | 0x0800_0000 | 0x0400_0000 | 0x0200_0000 | 0x000e_0000 | 0x100 | 0x0010_0000));
    let (nav, cca): (u32, u32) = (0x0038_0000, 0x1f80_0000);
    if a || chip == Chip::R8852b {
        r.quitar32(0xcc00, nav);
        r.quitar32(0xcc04, cca);
    } else {
        r.poner32(0xcc00, nav);
        r.poner32(0xcc04, cca);
    }

    r.poner32(0xcc80, 0x20000 | 0x10000 | 0x0400_0000);
    r.poner_campo32(0xcc80, 0xff00, 0xc4);
    // Reutilización espacial apagada.
    r.quitar8(0xce4a, 0x1);
    r.poner8(0xce4b, 0x1);
    r.quitar32(0xcc20, 0x1);
    r.poner_campo32(0xca00, 0x007f_0000, 0x6);
    r.poner_campo32(0xca1c, 0xf000, 0x7);
    r.poner_campo32(0xca1c, 0x0f00, 0x7);

    // Esperas de respuesta (SIFS) y tasas de las respuestas.
    let v = r.l32(0xcc04) & !0xffff;
    r.e32(0xcc04, v | 0xa | (if a { 0x15 } else { 0x11 }) << 8);
    r.poner32(0xccb0, 0x0010_0000);
    r.poner_campo32(0xcc08, 1 << 9, 0);
    if c {
        r.poner_campo32(0xc090, 0xc0, 2);
    } else {
        r.poner_campo32(0xcc08, 0xc00, 2);
    }

    // Recepción: agregación (BA), tamaños máximos y avisos.
    r.poner_campo32(0xce3c, 0x3, 0x2);
    let vacia = espera::hasta(1_000, || r.l32(0xce3c) & 0x3 == 0);
    r.comprobar("vaciar la memoria de agregación")?;
    if !vacia {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la memoria de agregación del chip no terminó de vaciarse"));
    }
    r.poner8(0xce3c, 0x4);
    let mut v = r.l16(0xce02) & !0xfff0;
    v |= 0xf << 4 | 0x20 << 8;
    if chip == Chip::R8852bt {
        v |= 0x2;
    }
    r.e16(0xce02, v);
    r.poner_campo8(0xce00, 0x0f, 0x1);
    let largo = (u32::from(paginas.ple_min[6]).min(0x7f) * 128).min(0x2ebe) / 512;
    r.poner_campo32(0xce20, 0x003f_0000, largo);
    if a && corte == 1 {
        let v = r.l16(0xce02);
        r.e16(0xce02, v & 0x00ff);
        r.poner16(0xce00, 0x1000);
    }
    r.quitar8(0xce04, 0x10);

    let v = r.l32(0xc088);
    r.e32(0xc088, v & !0xfff);
    if a || ocho {
        r.poner_campo32(0xc090, 0xf00, 0x3);
    }

    // Colas de envío del motor de control.
    if r.via() == Via::Pcie {
        let v = r.l32(0xc624) & !(0xff00_0000 | 0x00fc_0000);
        r.e32(0xc624, v | 4 << 24 | 1 << 18 | 0x10000);
        let v = r.l32(0xc6e8) & !(0x3f | 0x40);
        r.e32(0xc6e8, v | 0x3f);
    }
    r.poner8(0xc600, 0x3);
    r.quitar8(0xc600, 0x1c);
    r.poner_campo8(0xc660, 0x30, 0x1);
    if a || ocho {
        r.poner_campo32(0xc618, 0xf_ffff, 0x3_ff80);
    }
    if ocho {
        r.quitar8(0xc804, 0x3f);
    }
    r.comprobar("preparar el motor de control")
}

/// Coincidencia con la dirección propia, difusión, multidifusión, tablas de
/// direcciones, ahorro, medida de distancia y balizas; el filtro de
/// identificadores en 3.
pub const FILTRO_RECEPCION: u32 =
    1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 7 | 1 << 10 | 1 << 14 | 3 << 24;

/// Deja el MAC listo para recibir órdenes y datos. Se llama con el firmware
/// arrancado.
pub fn iniciar(r: &mut Regs<Bus>, chip: Chip, corte: u8) -> Result<(), Fallo> {
    let via = r.via();
    let velocidad = r.bus.velocidad();
    let super_ = velocidad.is_some_and(|v| v >= Velocidad::Super);
    let (Some(p), Some(f)) = (paginas(chip, via, super_), flujo(chip, via)) else {
        return Err(Fallo::no_soportado("este chip por este bus"));
    };
    encender_radio(r);
    funciones(r, chip);
    r.comprobar("encender los motores del MAC")?;
    memoria(r, chip, &p)?;
    // Solo el 8852C por PCIe adelanta páginas a cada cola agregada.
    if chip == Chip::R8852c && via == Via::Pcie {
        r.poner_campo32(0x9f48, 0x03ff_0000, 10 * 52);
        r.poner32(0x9f48, 1 << 31);
        r.poner_campo32(0x9f4c, 0x0f00, 1);
        r.poner_campo32(0x9f4c, 0x00ff, 52);
    }
    control_de_flujo(r, chip, &f)?;
    motor_de_datos(r, chip)?;
    motor_de_control(r, chip, corte, &p)?;

    // Adónde van los informes de envío.
    if via == Via::Pcie {
        r.poner_campo32(0x9408, 0x3, 0);
        r.poner32(0x9410, 0x0f00_0000);
    } else {
        r.poner_campo32(0x9408, 0x3, 1);
        r.quitar32(0x9410, 0x0f00_0000);
    }
    r.poner_campo32(0x9414, 0xff, 30);
    r.poner_campo32(0x9414, 0x00ff_0000, 255);
    if chip == Chip::R8852c {
        r.quitar32(0xcc00, 1 << 30);
    }
    r.comprobar("preparar los informes de envío")?;
    crate::averias::habilitar(r, false);

    match velocidad {
        None if via == Via::Sdio => enlace::sdio_despues(r, chip),
        Some(v) => enlace::usb_despues(r, chip, v),
        None => enlace::pcie_despues(r, chip),
    }
}
