//! Las dos correcciones de transmisión que solo lleva el RTL8822C: GAPK, que
//! mide cuánto se aparta cada escalón de ganancia de la radio y retoca su
//! tabla, y DPK, que deforma la señal antes del amplificador para compensar su
//! falta de linealidad. La predistorsión además se corrige con la temperatura.

use alloc::format;
use alloc::string::String;

use controlador::espera::{self, pausa_ms, pausa_us};
use controlador::fallo::Fallo;

use crate::coex;
use crate::equipo::Equipo;
use crate::ordenes;
use crate::phy::{RF_TODO, escribir_rf, leer_rf};

/// Escalones de ganancia de la radio.
const ESCALONES: usize = 11;
/// Bandas con tabla propia: 2,4 GHz (CCK y OFDM) y los tres tramos de 5 GHz.
const BANDAS: usize = 5;
const COEFICIENTES: usize = 20;
const NCTL: u32 = 0x1b00;
/// El convertidor mientras se calibra y en su uso normal.
const AFE_CALIBRANDO: [u32; 18] = [
    0x700f_0001, 0x700f_0001, 0x701f_0001, 0x702f_0001, 0x703f_0001, 0x704f_0001, 0x705f_0001, 0x706f_0001,
    0x707f_0001, 0x708f_0001, 0x709f_0001, 0x70af_0001, 0x70bf_0001, 0x70cf_0001, 0x70df_0001, 0x70ef_0001,
    0x70ff_0001, 0x70ff_0001,
];
const AFE_NORMAL: [u32; 16] = [
    0x700b_8041, 0x7014_4041, 0x7024_4041, 0x7034_4041, 0x7044_4041, 0x705b_8041, 0x7064_4041, 0x707b_8041,
    0x708b_8041, 0x709b_8041, 0x70ab_8041, 0x70bb_8041, 0x70cb_8041, 0x70db_8041, 0x70eb_8041, 0x70fb_8041,
];

/// Lo que hay que recordar entre calibraciones.
#[derive(Default)]
pub struct Correcciones {
    /// Las ganancias de fábrica de cada escalón, leídas una sola vez.
    ganancias: Option<[[[u32; ESCALONES]; 2]; BANDAS]>,
    /// El Bluetooth no soltó su propia calibración: no se vuelve a esperar.
    bt_no_contesta: bool,
    /// Canal de la última predistorsión; 0 si no se ha hecho ninguna.
    canal: u8,
    ancho_80: bool,
    g5: bool,
    bien: [bool; 2],
    potencia: [u8; 2],
    coeficientes: [[u32; COEFICIENTES]; 2],
    escala: [u32; 2],
    termico: [u32; 2],
    deriva: [u32; 2],
    /// Media móvil del termómetro, con 10 bits de fracción.
    media: [u32; 2],
    aplicado: [u32; 2],
}

fn w(e: &mut Equipo, d: u32, v: u32) {
    e.regs.e32(d, v);
}

fn campo(e: &mut Equipo, d: u32, mascara: u32, v: u32) {
    e.regs.poner_campo32(d, mascara, v);
}

fn leer(e: &mut Equipo, d: u32, mascara: u32) -> u32 {
    e.regs.campo32(d, mascara)
}

fn rf(e: &mut Equipo, camino: usize, d: u32, mascara: u32, v: u32) {
    escribir_rf(e, camino, d, mascara, v);
}

fn esperar(e: &mut Equipo, d: u32, mascara: u32, valor: u32, plazo_us: u64) -> bool {
    espera::hasta(plazo_us, || e.regs.campo32(d, mascara) == valor)
}

/// Apunta el acceso por páginas del motor de calibración a un camino.
fn subpagina(e: &mut Equipo, camino: usize) {
    campo(e, NCTL, 0xf, 0x8 | (camino as u32) << 1);
}

fn pagina_comun(e: &mut Equipo) {
    campo(e, NCTL, 0xf, 0xc);
}

/// El motor de calibración no duerme mientras trabaja.
pub fn ahorro_de_calibracion(e: &mut Equipo, activo: bool) {
    for camino in 0..2 {
        campo(e, NCTL, 0x6, camino);
        campo(e, 0x1b08, 1 << 7, u32::from(!activo));
    }
}

/// Avisa al Bluetooth, por medio del firmware, de que el wifi va a calibrar.
fn avisar_calibracion(e: &mut Equipo, c: &mut Correcciones, empieza: bool) -> Result<(), Fallo> {
    if empieza && !c.bt_no_contesta && !esperar(e, 0x00a8, 0x0060_0000, 0, 600_000) {
        c.bt_no_contesta = true;
        e.anotar(String::from("el Bluetooth no terminó su propia calibración; se calibra igual"));
    }
    ordenes::casilla(e, [0x6d, u8::from(empieza), 0, 0, 0, 0, 0, 0])?;
    if !esperar(e, 0x049c, 0x1, 1, 100_000) && empieza {
        e.anotar(String::from("el firmware no confirmó el aviso de calibración"));
    }
    Ok(())
}

// --- GAPK -------------------------------------------------------------------

/// Los escalones altos ya van al máximo y no se corrigen.
fn al_tope(ganancia: u32) -> bool {
    (ganancia >> 8) & 0xf >= 0xc && (ganancia >> 4) & 0xf >= 0xe
}

fn tabla_de_banda_base(e: &mut Equipo, ganancias: &[[[u32; ESCALONES]; 2]; BANDAS]) {
    for (banda, caminos) in ganancias.iter().enumerate() {
        for (camino, escalones) in caminos.iter().enumerate() {
            campo(e, NCTL, 0x6, camino as u32);
            let seleccion = match banda {
                1 => Some(0),
                2 => Some(2),
                3 => Some(3),
                4 => Some(4),
                _ => None,
            };
            if let Some(s) = seleccion {
                campo(e, 0x1b98, 0x7000, s);
            }
            campo(e, 0x1b9c, 0xff, 0x88);
            let mut tope = None;
            for (i, &g) in escalones.iter().enumerate() {
                let v = if al_tope(g) { *tope.get_or_insert(g) } else { g };
                campo(e, 0x1b98, 0x0fff, v);
                campo(e, 0x1b98, 0x000f_0000, i as u32);
                campo(e, 0x1b98, 1 << 15, 1);
                campo(e, 0x1b98, 1 << 15, 0);
            }
        }
    }
}

fn leer_ganancias(e: &mut Equipo) -> [[[u32; ESCALONES]; 2]; BANDAS] {
    // (canal, banda de la radio, si es CCK).
    const PUNTOS: [(u32, u32, u32); BANDAS] = [(1, 0, 1), (1, 0, 0), (36, 1, 0), (100, 3, 0), (149, 5, 0)];
    let mut todas = [[[0u32; ESCALONES]; 2]; BANDAS];
    for (&(canal, banda, cck), caminos) in PUNTOS.iter().zip(todas.iter_mut()) {
        for (camino, escalones) in caminos.iter_mut().enumerate() {
            let sintonia = leer_rf(e, camino, 0x18, RF_TODO);
            let tres_hilos = [0x180c, 0x410c][camino];
            campo(e, tres_hilos, 0x3, 0);
            rf(e, camino, 0x18, 0xff, canal);
            rf(e, camino, 0x18, 0x0007_0000, banda);
            rf(e, camino, 0x1a, 1 << 1, cck);
            rf(e, camino, 0x1a, 1 << 16, cck);
            for (i, g) in escalones.iter_mut().enumerate() {
                rf(e, camino, 0x00, 0xff, 1 + 3 * i as u32);
                *g = leer_rf(e, camino, 0x5f, RF_TODO) & 0x0fff;
            }
            rf(e, camino, 0x18, RF_TODO, sintonia);
            campo(e, tres_hilos, 0x3, 0x3);
        }
    }
    todas
}

/// Para el envío y deja la banda base y el convertidor del camino listos.
fn entrar_en_medida(e: &mut Equipo, camino: usize) {
    campo(e, 0x1e24, 1 << 17, 1);
    campo(e, 0x1cd0, 0x7000_0000, 0x7);
    campo(e, 0x1cd0, 1 << 31, 0);
    campo(e, 0x1d58, 0x0ff8, 0x1ff);
    let [gck, tres_hilos, escala] =
        if camino == 0 { [0x1864, 0x180c, 0x186c] } else { [0x4164, 0x410c, 0x416c] };
    campo(e, gck, 1 << 31, 1);
    campo(e, tres_hilos, 1 << 27, 1);
    campo(e, escala, 1 << 7, 1);
    campo(e, tres_hilos, 0x3, 0);
    campo(e, 0x1a00, 0x6, 0x2);
    w(e, 0x1c38, u32::MAX);
    let afe = if camino == 0 { 0x1830 } else { 0x4130 };
    for v in AFE_CALIBRANDO {
        w(e, afe, v);
    }
}

fn salir_de_medida(e: &mut Equipo, camino: usize) {
    rf(e, camino, 0x00, 0x000f_0000, 0x3);
    rf(e, camino, 0xde, 1 << 2, 0);
    rf(e, camino, 0x8f, 1 << 1, 0);
    w(e, 0x1c38, 0xffa1_005e);
    let afe = if camino == 0 { 0x1830 } else { 0x4130 };
    for v in AFE_NORMAL {
        w(e, afe, v);
    }
    rf(e, camino, 0xde, 1 << 16, 0);
    rf(e, camino, 0x9e, 1 << 5, 0);
    rf(e, camino, 0x9e, 1 << 10, 0);
    for otro in [0, 1] {
        campo(e, NCTL, 0x6, otro);
        campo(e, 0x1b20, 0xc000_0000, 0);
        campo(e, 0x1bb8, 1 << 20, 0);
        campo(e, 0x1bcc, 0xff, 0);
    }
    campo(e, NCTL, 0x6, 0);
    campo(e, 0x1d58, 0x0ff8, 0);
    let [gck, tres_hilos, escala] =
        if camino == 0 { [0x1864, 0x180c, 0x186c] } else { [0x4164, 0x410c, 0x416c] };
    campo(e, gck, 1 << 31, 0);
    campo(e, tres_hilos, 1 << 27, 0);
    campo(e, escala, 1 << 7, 0);
    campo(e, tres_hilos, 0x3, 0x3);
    campo(e, 0x1a00, 0x6, 0);
    campo(e, 0x1b20, 0x0700_0000, 0x5);
}

/// Lee la desviación medida de cada escalón (4 bits con signo).
fn leer_desvios(e: &mut Equipo, camino: usize, canal: u8) -> [i8; ESCALONES] {
    let (orden, directo, ruta) =
        if camino == 0 { (0x0d18, 0x001c, 0x1800) } else { (0x0d2a, 0x00ec, 0x4100) };
    campo(e, 0x0820, 0x3, camino as u32 + 1);
    w(e, 0x1e2c, 0xe4e4_0000);
    campo(e, 0x1e28, 0xf, 0x3);
    campo(e, ruta, 0x000f_ffff, 0x33312);
    campo(e, ruta, 1 << 31, 1);
    campo(e, directo, 0xc000_0000, 0);
    rf(e, camino, 0xdf, 1 << 4, 1);
    rf(e, camino, 0x58, 0x000f_ff00, 0x820);
    campo(e, NCTL, 0x6, camino as u32);
    campo(e, 0x1b10, 0xff, 0);
    campo(e, 0x1b2c, 0xff, 0x018);
    pausa_ms(1);
    campo(e, 0x1bcc, 0xff, if canal <= 14 { 0x2d } else { 0x36 });
    pausa_ms(1);
    w(e, NCTL, orden);
    w(e, NCTL, orden + 1);
    if !esperar(e, 0x2d9c, 0xff, 0x55, 100_000) {
        e.anotar(format!("GAPK: el camino {} no terminó su medida", camino));
    }
    campo(e, directo, 0xc000_0000, 0x2);
    campo(e, NCTL, 0x6, camino as u32);
    campo(e, 0x1bd4, 1 << 21, 1);
    campo(e, 0x1bd4, 0x001f_0000, 0x12);
    let mut desvios = [0i8; ESCALONES];
    campo(e, 0x1b9c, 0x0f00, 0x3);
    let primeros = e.regs.l32(0x1bfc);
    campo(e, 0x1b9c, 0x0f00, 0x4);
    let resto = e.regs.l32(0x1bfc);
    for (i, d) in desvios.iter_mut().enumerate().take(10) {
        let palabra = if i < 8 { primeros } else { resto };
        let v = (palabra >> (4 * (i % 8))) as u8 & 0xf;
        *d = ((v << 4) as i8) >> 4;
    }
    desvios
}

fn medir_desvios(e: &mut Equipo, camino: usize, canal: u8) -> [i8; ESCALONES] {
    const GUARDAR: [u32; 5] = [0x0820, 0x1e2c, 0x1e28, 0x1800, 0x4100];
    let guardados = GUARDAR.map(|d| e.regs.l32(d));
    campo(e, 0x1bb8, 1 << 20, 0);
    campo(e, NCTL, 0x6, camino as u32);
    campo(e, 0x1bcc, 0x3f, 0x3f);
    campo(e, 0x1b20, 0xc000_0000, 0);
    rf(e, camino, 0xde, 1 << 16, 1);
    if canal <= 14 {
        rf(e, camino, 0x00, RF_TODO, 0x5000f);
        rf(e, camino, 0x55, 0x1c, 0);
        rf(e, camino, 0x87, 1 << 18, 1);
        rf(e, camino, 0x00, 0x3e0, 0x0f);
        rf(e, camino, 0xde, 1 << 2, 1);
        rf(e, camino, 0x1a, 0x7000, 1);
        rf(e, camino, 0x1a, 0x0c00, 0);
        rf(e, camino, 0x8f, 1 << 1, 1);
        campo(e, 0x1b10, 0xff, 0);
        campo(e, 0x1b98, 0x7000, 0);
    } else {
        rf(e, camino, 0x00, RF_TODO, 0x50011);
        rf(e, camino, 0x63, 0xc000, 0x3);
        rf(e, camino, 0x63, 0x001c, 0x3);
        rf(e, camino, 0x63, 0x3000, 0x1);
        rf(e, camino, 0x8a, 0x0018, 0x2);
        rf(e, camino, 0x00, 0x3e0, 0x12);
        rf(e, camino, 0xde, 1 << 2, 1);
        rf(e, camino, 0x1a, 0x0c00, 0);
        rf(e, camino, 0x8f, 1 << 1, 1);
        rf(e, camino, 0x00, 0x000f_0000, 0x5);
        campo(e, 0x1b10, 0xff, 0);
        let tramo = match canal {
            36..=64 => 2,
            100..=144 => 3,
            _ => 4,
        };
        campo(e, 0x1b98, 0x7000, tramo);
    }
    let desvios = leer_desvios(e, camino, canal);
    for (d, v) in GUARDAR.into_iter().zip(guardados) {
        w(e, d, v);
    }
    desvios
}

/// Reescribe en la radio la tabla de ganancia del tramo puesto, repartiendo la
/// desviación de cada escalón sobre los que tiene por debajo.
fn escribir_ganancias(
    e: &mut Equipo,
    ganancias: &[[[u32; ESCALONES]; 2]; BANDAS],
    desvios: &[[i8; ESCALONES]; 2],
    canal: u8,
) {
    let (primera, banda) = match canal {
        1..=14 => (0x20, 1),
        36..=64 => (0x200, 2),
        100..=144 => (0x280, 3),
        149..=177 => (0x300, 4),
        _ => return e.anotar(format!("GAPK: el canal {} no tiene tabla de ganancia", canal)),
    };
    let Some(tramo) = ganancias.get(banda) else { return };
    for (camino, (escalones, desvio)) in tramo.iter().zip(desvios).enumerate() {
        rf(e, camino, 0xee, RF_TODO, 0x1_0000);
        let mut acumulado = [0i8; ESCALONES];
        let mut suma = 0i8;
        for (i, (g, d)) in escalones.iter().zip(desvio).enumerate().rev() {
            if !al_tope(*g) {
                suma = suma.saturating_add(*d);
            }
            if let Some(a) = acumulado.get_mut(i) {
                *a = suma;
            }
        }
        for (i, (&g, &a)) in escalones.iter().zip(&acumulado).enumerate() {
            let nueva = if al_tope(g) {
                g
            } else {
                // La desviación va en medios pasos; el medio queda en el bit 12.
                let doble = (g << 1).saturating_add_signed(i32::from(a));
                (doble >> 1) | (doble & 1) << 12
            };
            rf(e, camino, 0x33, RF_TODO, primera + i as u32);
            rf(e, camino, 0x3f, 0x1fff, nueva);
        }
        rf(e, camino, 0xee, RF_TODO, 0);
    }
}

fn gapk(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    let ganancias = match c.ganancias {
        Some(g) => {
            tabla_de_banda_base(e, &g);
            g
        }
        None => {
            let g = leer_ganancias(e);
            tabla_de_banda_base(e, &g);
            e.regs.comprobar("leer las ganancias de la radio")?;
            c.ganancias = Some(g);
            g
        }
    };
    let guardados = [e.regs.l32(0x0520), e.regs.l32(0x1e70)];
    e.regs.e8(0x0522, 0xff);
    campo(e, 0x1e70, 0xf, 0x2);
    if !espera::hasta(5_000, || (0..2).all(|camino| leer_rf(e, camino, 0x00, 0x000f_0000) != 2)) {
        e.anotar(String::from("GAPK: la radio no dejó de transmitir"));
    }
    let mut desvios = [[0i8; ESCALONES]; 2];
    let mut canal = 0;
    for (camino, d) in desvios.iter_mut().enumerate() {
        canal = leer_rf(e, camino, 0x18, 0xff) as u8;
        entrar_en_medida(e, camino);
        *d = medir_desvios(e, camino, canal);
        salir_de_medida(e, camino);
    }
    escribir_ganancias(e, &ganancias, &desvios, canal);
    w(e, 0x0520, guardados[0]);
    w(e, 0x1e70, guardados[1]);
    e.regs.comprobar("calibrar la ganancia de transmisión")
}

// --- DPK --------------------------------------------------------------------

/// Pasos del motor de predistorsión.
#[derive(Clone, Copy)]
enum Accion {
    Perdida,
    Calibrar,
    Encender,
    Ganancia,
    Potencia,
}

/// Cede la antena al wifi mientras dura un disparo del motor.
fn disparo(e: &mut Equipo, c: &Correcciones, camino: usize, accion: Accion) -> Result<bool, Fallo> {
    let ruta = e.regs.l32(0x0070);
    let permisos = coex::leer_indirecto(e, 0x38)?;
    campo(e, 0x0070, 1 << 26, 1);
    coex::indirecto(e, 0x38, 0xff00, 0x77)?;

    let bw = if c.ancho_80 { 2 } else { 0 };
    let p = camino as u32;
    let orden = match accion {
        Accion::Perdida => Some(0x14 + p),
        Accion::Calibrar => Some(0x16 + p + bw),
        Accion::Encender => Some(0x1a + p),
        Accion::Ganancia => Some(0x1c + p + bw),
        Accion::Potencia => None,
    };
    let bien = match orden {
        None => {
            campo(e, 0x1bb4, 1 << 12, 1);
            campo(e, 0x1bb4, 1 << 12, 0);
            campo(e, 0x1bd4, 0x001f_0000, 0);
            pausa_ms(10);
            esperar(e, 0x1bfc, 1 << 31, 1, 20_000)
        }
        Some(orden) => {
            subpagina(e, camino);
            campo(e, 0x1bcc, 0x3f, 0x9);
            let orden = orden << 8 | 0x48;
            w(e, NCTL, orden);
            w(e, NCTL, orden + 1);
            pausa_ms(10);
            let bien = esperar(e, 0x2d9c, 0xff, 0x55, 20_000);
            subpagina(e, camino);
            campo(e, 0x1bcc, 0x3f, 0);
            bien
        }
    };

    coex::indirecto(e, 0x38, u32::MAX, permisos)?;
    w(e, 0x0070, ruta);
    e.regs.e8(0x1b10, 0);
    Ok(bien)
}

fn termometro(e: &mut Equipo, camino: usize) -> u32 {
    for v in [1, 0, 1] {
        rf(e, camino, 0x42, 1 << 19, v);
    }
    pausa_us(15);
    leer_rf(e, camino, 0x42, 0x7e)
}

fn nivel_digital(e: &mut Equipo) -> u32 {
    pagina_comun(e);
    campo(e, 0x1bd4, 0x00ff_0000, 0);
    leer(e, 0x1bfc, 0x0fff_0000)
}

fn continua_de_recepcion(e: &mut Equipo, camino: usize) {
    for v in [0x84800, 0x84801, 0x84800] {
        rf(e, camino, 0x92, RF_TODO, v);
        pausa_us(if v == 0x84801 { 600 } else { 5 });
    }
}

/// `true` si la continua residual o la correlación quedaron fuera de rango.
fn continua_mala(e: &mut Equipo) -> bool {
    w(e, 0x1bd4, 0x0009_00f0);
    let magnitud = |v: u32| if v & 0x800 != 0 { 0x1000 - v } else { v };
    let i = magnitud(leer(e, 0x1bfc, 0x0fff_0000));
    let q = magnitud(leer(e, 0x1bfc, 0x0000_0fff));
    w(e, 0x1bd4, 0x0000_00f0);
    let correlacion = leer(e, 0x1bfc, 0xff);
    i > 200 || q > 200 || !(40..=65).contains(&correlacion)
}

/// Deja la radio en lazo para medir y devuelve la ganancia de banda base que
/// tenía.
fn preparar_radio(e: &mut Equipo, c: &Correcciones, camino: usize) -> u32 {
    rf(e, camino, 0x00, RF_TODO, 0x50017);
    let original = leer_rf(e, camino, 0x56, RF_TODO);
    rf(e, camino, 0xde, 1 << 16, 1);
    rf(e, camino, 0xde, 1 << 19, 1);
    rf(e, camino, 0x55, 0x0007_c000, 0);
    rf(e, camino, 0x56, RF_TODO, original);
    if !c.g5 {
        rf(e, camino, 0x55, 0x1c, 0x1);
        rf(e, camino, 0x87, 1 << 18, 0);
    } else {
        rf(e, camino, 0x63, 0xc000, 0);
        rf(e, camino, 0x63, 0x001c, 0x6);
        rf(e, camino, 0x63, 0x3000, 0x1);
        rf(e, camino, 0x8a, 0x0018, 0);
    }
    rf(e, camino, 0x00, 0x3e0, 0xf);
    rf(e, camino, 0xde, 1 << 2, 1);
    rf(e, camino, 0x1a, 0x0c00, 0);
    rf(e, camino, 0x1a, 0x7000, if c.ancho_80 { 2 } else { 1 });
    rf(e, camino, 0x8f, 1 << 1, 1);
    pausa_us(100);
    original & 0x1f
}

/// La potencia de la señal que vuelve por el lazo.
fn potencia_devuelta(e: &mut Equipo, camino: usize) -> u32 {
    w(e, NCTL, 0x8 | (camino as u32) << 1);
    campo(e, 0x1b48, 1 << 14, 0);
    w(e, 0x1bd4, 0x0006_0001);
    w(e, 0x1b4c, 0);
    w(e, 0x1b4c, 0x0008_0000);
    let v = e.regs.l32(0x1bfc);
    let magnitud = |x: u32| if x & 0x8000 != 0 { 0x1_0000 - x } else { x };
    let (q, i) = (magnitud(v >> 16), magnitud(v & 0xffff));
    w(e, 0x1b4c, 0);
    i.wrapping_mul(i).wrapping_add(q.wrapping_mul(q))
}

/// Logaritmo en base 2, en centésimas.
fn log2_centesimas(v: u32) -> u32 {
    const FRACCION: [u32; 21] = [0, 432, 332, 274, 232, 200, 174, 151, 132, 115, 100, 86, 74, 62, 51, 42, 32, 23, 15, 7, 0];
    if v == 0 {
        return 0;
    }
    let entero = 32 - v.leading_zeros();
    let proporcion = (u64::from(v) * 100) >> entero;
    let i = (proporcion as usize / 5).min(FRACCION.len() - 1);
    (entero * 100).wrapping_sub(FRACCION.get(i).copied().unwrap_or(0))
}

/// Busca la ganancia de transmisión con la que el amplificador comprime lo
/// justo. Devuelve la ganancia de banda base elegida.
fn buscar_ganancia(e: &mut Equipo, c: &Correcciones, camino: usize, solo_perdida: bool) -> Result<u32, Fallo> {
    #[derive(Clone, Copy, PartialEq)]
    enum Paso {
        MirarGanancia,
        NivelBajo,
        NivelAlto,
        BajaBase,
        SubeBase,
        MirarPerdida,
        Listo,
    }
    let mut paso = Paso::MirarGanancia;
    let mut base = 0;
    let mut pga = 0;
    let mut pga_al_limite = false;
    let mut vueltas = 0;
    for _ in 0..64 {
        paso = match paso {
            Paso::MirarGanancia => {
                base = leer_rf(e, camino, 0x56, 0x1f);
                pga = leer_rf(e, camino, 0x00, 0x3e0);
                let siguiente = if solo_perdida {
                    Paso::MirarPerdida
                } else {
                    disparo(e, c, camino, Accion::Ganancia)?;
                    let nivel = nivel_digital(e);
                    if nivel > 1535 && !pga_al_limite {
                        Paso::NivelAlto
                    } else if nivel < 768 && !pga_al_limite {
                        Paso::NivelBajo
                    } else {
                        Paso::MirarPerdida
                    }
                };
                vueltas += 1;
                if vueltas >= 6 { Paso::Listo } else { siguiente }
            }
            // La ganancia de recepción se mueve por sus tres tramos.
            Paso::NivelBajo => {
                match pga {
                    0x0f.. => rf(e, camino, 0x00, 0x3e0, 0xc),
                    0x0c..=0x0e => rf(e, camino, 0x00, 0x3e0, 0),
                    _ => pga_al_limite = true,
                }
                Paso::MirarGanancia
            }
            Paso::NivelAlto => {
                match pga {
                    ..0x0c => rf(e, camino, 0x00, 0x3e0, 0xc),
                    0x0c..=0x0e => rf(e, camino, 0x00, 0x3e0, 0xf),
                    _ => pga_al_limite = true,
                }
                Paso::MirarGanancia
            }
            Paso::BajaBase if base == 0 => Paso::Listo,
            Paso::BajaBase => {
                base = base.saturating_sub(2);
                rf(e, camino, 0x56, 0x1f, base);
                pga_al_limite = false;
                Paso::MirarGanancia
            }
            Paso::SubeBase if base == 0x1f => Paso::Listo,
            Paso::SubeBase => {
                base = (base + 3).min(0x1f);
                rf(e, camino, 0x56, 0x1f, base);
                pga_al_limite = false;
                Paso::MirarGanancia
            }
            Paso::MirarPerdida => {
                disparo(e, c, camino, Accion::Perdida)?;
                let devuelta = potencia_devuelta(e, camino);
                let perdida = 3u32.wrapping_mul(log2_centesimas(devuelta >> 13)).wrapping_sub(3870);
                if devuelta < 0x0400_0000 || perdida < 250 {
                    Paso::SubeBase
                } else if perdida > 1000 {
                    Paso::BajaBase
                } else {
                    Paso::Listo
                }
            }
            Paso::Listo => break,
        };
    }
    Ok(base)
}

/// Mide la compresión y devuelve la potencia con la que calibrar.
fn elegir_potencia(e: &mut Equipo, c: &mut Correcciones, camino: usize) -> Result<u32, Fallo> {
    let base_original = preparar_radio(e, c, camino);
    let potencia_original = leer_rf(e, camino, 0x00, 0x1f);
    continua_de_recepcion(e, camino);
    disparo(e, c, camino, Accion::Ganancia)?;
    nivel_digital(e);
    if continua_mala(e) {
        continua_de_recepcion(e, camino);
        disparo(e, c, camino, Accion::Ganancia)?;
        continua_mala(e);
    }
    let antes = termometro(e, camino);
    let mut base = buscar_ganancia(e, c, camino, true)?;
    subpagina(e, camino);
    campo(e, 0x1b48, 1 << 14, 1);
    w(e, 0x1bd4, 0x0006_0000);
    let sobra = leer(e, 0x1bfc, 0xf0);
    campo(e, 0x1b48, 1 << 14, 0);
    base = base.saturating_sub(sobra);
    rf(e, camino, 0x56, 0x1f, base);
    let potencia = potencia_original.wrapping_sub(base_original.wrapping_sub(base)) & 0xff;
    let despues = termometro(e, camino);
    if let Some(d) = c.deriva.get_mut(camino) {
        *d = despues.abs_diff(antes);
    }
    Ok(potencia)
}

fn leer_coeficientes(e: &mut Equipo, camino: usize) -> [u32; COEFICIENTES] {
    const DIRECCIONES: [u32; COEFICIENTES] = [
        0x00, 0x04, 0x08, 0x01, 0x05, 0x09, 0x02, 0x06, 0x0a, 0x03, 0x07, 0x0b, 0x0c, 0x10, 0x0d, 0x11, 0x0e, 0x12,
        0x0f, 0x13,
    ];
    w(e, NCTL, 0x0000_000c);
    campo(e, 0x1bb4, 1 << 24, camino as u32);
    w(e, if camino == 0 { 0x1b04 } else { 0x1b5c }, 0x3000_0080);
    DIRECCIONES.map(|d| {
        w(e, 0x1bd4, d << 24 | 0x0004_00f0);
        let v = e.regs.l32(0x1bfc);
        let i = (v >> 16) & 0x1fff;
        let q = (0x2000u32.wrapping_sub(v & 0x1fff) & 0x1fff).wrapping_sub(1) & 0xffff;
        i << 16 | q
    })
}

/// Un coeficiente saturado delata una calibración que no convergió.
fn coeficientes_validos(k: &[u32; COEFICIENTES]) -> bool {
    k.iter().all(|&v| {
        let saturado = |x: u32| x == 0x1000 || x == 0x0fff;
        !saturado((v >> 16) & 0x1fff) && !saturado(v & 0x1fff)
    })
}

/// Escribe los coeficientes de un camino, o los neutros si no sirvió.
fn escribir_coeficientes(e: &mut Equipo, c: &Correcciones, camino: usize) {
    let (Some(k), Some(&bien)) = (c.coeficientes.get(camino), c.bien.get(camino)) else { return };
    w(e, NCTL, 0x0000_000c);
    w(e, 0x1bd4, 0x0000_00f0);
    let primero = if camino == 0 { 0x1b0c } else { 0x1b64 };
    for (i, &v) in k.iter().enumerate() {
        let neutro = if i == 3 { 0x0400_1fff } else { 0x0000_1fff };
        w(e, primero + 4 * i as u32, if bien { v } else { neutro });
    }
}

fn calibrar_camino(e: &mut Equipo, c: &mut Correcciones, camino: usize) -> Result<(), Fallo> {
    let potencia = elegir_potencia(e, c, camino)?;
    let mut fallo = !disparo(e, c, camino, Accion::Calibrar)?;
    subpagina(e, camino);
    fallo |= e.regs.l32(0x1b08) & (1 << 26) != 0;
    rf(e, camino, 0x00, RF_TODO, 0x33e14);
    let k = leer_coeficientes(e, camino);
    let bien = !fallo && coeficientes_validos(&k);
    subpagina(e, camino);
    e.regs.e8(0x1b67, if bien { potencia.wrapping_sub(6) as u8 } else { 0 });
    let escrita = e.regs.l8(0x1b67);
    if let (Some(a), Some(b), Some(p)) = (c.coeficientes.get_mut(camino), c.bien.get_mut(camino), c.potencia.get_mut(camino)) {
        (*a, *b, *p) = (k, bien, escrita);
    }
    escribir_coeficientes(e, c, camino);
    Ok(())
}

/// Ajusta la escala de la señal predistorsionada.
fn calibrar_escala(e: &mut Equipo, c: &mut Correcciones, camino: usize) -> Result<(), Fallo> {
    let (escala, encendido) = if camino == 0 { (0x1b04, 0x1b08) } else { (0x1b5c, 0x1b60) };
    subpagina(e, camino);
    campo(e, 0x1b20, 1 << 25, 0);
    campo(e, 0x1b20, 0xc000_0000, 0);
    campo(e, 0x1bcc, 0x3f, 0x9);
    campo(e, 0x1bcc, 1 << 21, 1);
    pagina_comun(e);
    campo(e, 0x1bd4, 0xf0, 0xf);
    campo(e, escala, 0x0fff_ffff, 0x106_6680);
    campo(e, encendido, 1 << 31, 1);
    let (serie, modo): ([u32; 4], u32) = if c.ancho_80 {
        ([0x8000_1310, 0x0000_1310, 0x8100_00db, 0x0100_00db], 0x0502_0000)
    } else {
        ([0x8200_190c, 0x0200_190c, 0x8301_ee14, 0x0301_ee14], 0x0502_0008)
    };
    for v in serie {
        w(e, 0x1bf8, v);
    }
    w(e, 0x1bf8, 0x0000_b428);
    w(e, 0x1bf4, modo | (1 << camino) << 28);
    campo(e, 0x1bb4, 0xff00_0000, 0x8 | camino as u32);
    disparo(e, c, camino, Accion::Potencia)?;
    campo(e, 0x1bf4, 0xff00_0000, 0);
    subpagina(e, camino);
    campo(e, 0x1bcc, 0x3f, 0);
    campo(e, 0x1bcc, 1 << 21, 0);
    pagina_comun(e);
    campo(e, escala, 0x0fff_ffff, 0x5b);
    campo(e, 0x1bd4, 0x001f_0000, 0);
    let medida = (leer(e, 0x1bfc, 0x0fff_0000) * 910) >> 10;
    let valor = (medida + 5) / 10;
    campo(e, escala, 0x0fff_ffff, valor);
    if let Some(g) = c.escala.get_mut(camino) {
        *g = valor;
    }
    Ok(())
}

fn encender_camino(e: &mut Equipo, c: &mut Correcciones, camino: usize) -> Result<(), Fallo> {
    disparo(e, c, camino, Accion::Encender)?;
    subpagina(e, camino);
    campo(e, 0x1b20, 0xc000_0000, 0);
    if c.bien.get(camino) == Some(&true) {
        calibrar_escala(e, c, camino)?;
    }
    Ok(())
}

/// Aplica a la señal la escala que corresponde a la de cada camino.
fn compensar_escalas(e: &mut Equipo, c: &Correcciones) {
    pagina_comun(e);
    w(e, 0x1bd4, 0x0000_00f0);
    w(e, NCTL, 0x0000_1148);
    w(e, NCTL, 0x0000_1149);
    if !esperar(e, 0x2d9c, 0xff, 0x55, 20_000) {
        e.anotar(String::from("DPK: el motor no confirmó la escala"));
    }
    e.regs.e8(0x1b10, 0);
    pagina_comun(e);
    for (&g, base) in c.escala.iter().zip([0u32, 0x58]) {
        let inversa = 0x16c00u32.checked_div(g).unwrap_or(0x16c00 / 0x5b);
        campo(e, 0x1b18 + base, 0xffff_0000, inversa);
        for v in [0x9, 0x1, 0x0] {
            campo(e, 0x1b04 + base, 0xf000_0000, v);
        }
        campo(e, 0x1b08 + base, 1 << 14, 0);
    }
}

/// Lo que pide el registro 0x1b60 según la banda.
fn ajuste_de_banda(c: &Correcciones) -> u32 {
    if c.g5 { 0x1f0d_0000 } else { 0x1f10_0000 }
}

/// Vuelve a poner los coeficientes ya medidos para este canal.
fn reponer(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    for camino in 0..2 {
        subpagina(e, camino);
        w(e, 0x1b60, ajuste_de_banda(c));
        e.regs.e8(0x1b67, c.potencia.get(camino).copied().unwrap_or(0));
        escribir_coeficientes(e, c, camino);
        disparo(e, c, camino, Accion::Encender)?;
        pagina_comun(e);
        let escala = c.escala.get(camino).copied().unwrap_or(0x5b);
        campo(e, if camino == 0 { 0x1b04 } else { 0x1b5c }, 0x0fff_ffff, escala);
    }
    compensar_escalas(e, c);
    e.regs.comprobar("reponer la predistorsión")
}

/// Todo lo que hay entre guardar el estado y reponerlo.
fn calibrar_predistorsion(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    // Sin envío.
    e.regs.e8(0x0522, 0xff);
    campo(e, 0x1e70, 0xf, 0x2);
    espera::hasta(5_000, || (0..2).all(|camino| leer_rf(e, camino, 0x00, 0x000f_0000) != 2));

    // La banda base y los convertidores en modo de calibración.
    for (d, mascara, v) in [
        (0x1e24, 1 << 17, 1),
        (0x1d58, 0x0ff8, 0x1ff),
        (0x1864, 1 << 31, 1),
        (0x4164, 1 << 31, 1),
        (0x180c, 1 << 27, 1),
        (0x410c, 1 << 27, 1),
        (0x186c, 1 << 7, 1),
        (0x416c, 1 << 7, 1),
        (0x180c, 0x3, 0),
        (0x410c, 0x3, 0),
        (0x1a14, 0x300, 3),
        (0x080c, 0xf, 8),
        (0x0824, 0x000f_0000, 3),
        (0x0824, 0x0f00_0000, 3),
    ] {
        campo(e, d, mascara, v);
    }
    w(e, 0x1c38, u32::MAX);
    for afe in [0x1830, 0x4130] {
        for v in AFE_CALIBRANDO {
            w(e, afe, v);
        }
    }
    campo(e, 0x18a4, 1 << 7, 1);
    campo(e, 0x41a4, 1 << 7, 1);

    for camino in 0..2 {
        rf(e, camino, 0x19, RF_TODO, 0);
        w(e, NCTL, 0x8 | (camino as u32) << 1);
        w(e, 0x1b60, ajuste_de_banda(c));
        campo(e, 0x1b44, 0x7000, 0x4);
        campo(e, 0x1b20, 0xc000_0000, 0x3);
    }
    pagina_comun(e);
    w(e, 0x1be4, 0x3b23_170b);
    w(e, 0x1be8, 0x775f_5347);

    // Borrar lo anterior y anotar la temperatura de partida.
    for camino in 0..2 {
        subpagina(e, camino);
        campo(e, 0x1b58, 0x7f, 0);
        let grados = termometro(e, camino);
        if let (Some(t), Some(m)) = (c.termico.get_mut(camino), c.media.get_mut(camino)) {
            (*t, *m) = (grados, 0);
        }
    }
    c.bien = [false; 2];
    c.potencia = [0; 2];
    c.escala = [0x5b; 2];
    c.aplicado = [0; 2];

    for camino in 0..2 {
        calibrar_camino(e, c, camino)?;
    }
    for camino in 0..2 {
        encender_camino(e, c, camino)?;
    }
    compensar_escalas(e, c);

    // Los convertidores a su uso normal.
    campo(e, 0x18a4, 1 << 7, 0);
    campo(e, 0x41a4, 1 << 7, 0);
    w(e, 0x1c38, 0xffa1_005e);
    for tramo in [&AFE_NORMAL[..7], &AFE_NORMAL[7..]] {
        for afe in [0x1830, 0x4130] {
            for &v in tramo {
                w(e, afe, v);
            }
        }
    }

    // Activar la corrección por los caminos que salieron.
    pagina_comun(e);
    campo(e, 0x1b08, 1 << 31, 1);
    campo(e, 0x1b60, 1 << 31, 1);
    for (camino, (encendido, escala)) in [(0x1b08, 0x1b04), (0x1b60, 0x1b5c)].into_iter().enumerate() {
        if c.bien.get(camino) == Some(&true) {
            campo(e, encendido, 0xc000, 0);
            e.regs.e8(escala, c.escala.get(camino).copied().unwrap_or(0x5b) as u8);
        }
    }
    Ok(())
}

fn dpk(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    let sintonia = leer_rf(e, 0, 0x18, RF_TODO);
    let canal = sintonia as u8;
    if canal == c.canal {
        return reponer(e, c);
    }
    c.g5 = sintonia & (1 << 16) != 0;
    c.ancho_80 = (sintonia >> 12) & 0x3 == 1;
    c.canal = canal;

    const BANDA_BASE: [u32; 18] = [
        0x0520, 0x0820, 0x0824, 0x1c3c, 0x1d58, 0x1864, 0x4164, 0x180c, 0x410c, 0x186c, 0x416c, 0x1a14, 0x1e70,
        0x080c, 0x1d70, 0x1e7c, 0x18a4, 0x41a4,
    ];
    const RADIO: [u32; 7] = [0x00, 0x1a, 0x55, 0x63, 0x87, 0x8f, 0xde];
    let banda_base = BANDA_BASE.map(|d| e.regs.l32(d));
    let radio = [0, 1].map(|camino| RADIO.map(|d| leer_rf(e, camino, d, RF_TODO)));

    let resultado = calibrar_predistorsion(e, c);

    for (camino, valores) in radio.iter().enumerate() {
        for (&d, &v) in RADIO.iter().zip(valores) {
            rf(e, camino, d, RF_TODO, v);
        }
    }
    for camino in 0..2 {
        continua_de_recepcion(e, camino);
    }
    for (&d, &v) in BANDA_BASE.iter().zip(&banda_base) {
        w(e, d, v);
    }
    pagina_comun(e);
    campo(e, 0x1bd4, 0xf0, 0x4);
    if let Err(f) = resultado {
        c.canal = 0;
        return Err(f);
    }
    e.regs.comprobar("calibrar la predistorsión")?;
    for (camino, bien) in c.bien.iter().enumerate() {
        if !bien {
            e.anotar(format!("DPK: el camino {} queda sin predistorsión", if camino == 0 { 'A' } else { 'B' }));
        }
    }
    Ok(())
}

/// La corrección de ganancia, antes de la calibración I/Q del firmware.
pub fn antes_de_iq(e: &mut Equipo, c: &mut Correcciones, tipo_seguimiento: u8) -> Result<(), Fallo> {
    avisar_calibracion(e, c, true)?;
    // En modo TSSI la potencia la regula el propio chip y GAPK sobra.
    let r = if (4..=7).contains(&tipo_seguimiento) { Ok(()) } else { gapk(e, c) };
    avisar_calibracion(e, c, false)?;
    r
}

/// La predistorsión, después de la calibración I/Q. Necesita las tablas que
/// cargan su motor (el bloque 8 del contenedor).
pub fn despues_de_iq(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    if e.par.contenedor().and_then(|k| k.bloque(8)).is_none() {
        return Ok(());
    }
    dpk(e, c)
}

/// Mueve la corrección de la predistorsión con la temperatura. Se llama en
/// cada revisión periódica.
pub fn seguir(e: &mut Equipo, c: &mut Correcciones) -> Result<(), Fallo> {
    if c.termico == [0, 0] {
        return Ok(());
    }
    for camino in 0..2 {
        let grados = termometro(e, camino);
        let (Some(m), Some(&inicial), Some(&deriva), Some(aplicado)) =
            (c.media.get_mut(camino), c.termico.get(camino), c.deriva.get(camino), c.aplicado.get_mut(camino))
        else {
            continue;
        };
        let v = grados << 10;
        *m = if *m == 0 { v } else { (*m * 3 + v) / 4 };
        let ajuste = inicial.wrapping_sub(*m >> 10).wrapping_sub(deriva) & 0x7f;
        if ajuste != *aplicado {
            *aplicado = ajuste;
            subpagina(e, camino);
            campo(e, 0x1b58, 0x7f, ajuste);
        }
    }
    e.regs.comprobar("seguir la temperatura de la predistorsión")
}
