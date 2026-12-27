//! Tuberías y transcodificadores: los tiempos del modo, encender y apagar, y
//! el contador de cuadros.

use controlador::espera;
use controlador::fallo::Fallo;
use controlador::familias::video::Modo;

use crate::mmio::Mmio;

/// Dónde están los registros de cada transcodificador.
pub const TRANS_A: u32 = 0x60000;
pub const TRANS_EDP: u32 = 0x6f000;

pub const fn trans(n: u8) -> u32 {
    TRANS_A + n as u32 * 0x1000
}

/// Desplazamiento de los registros de la tubería `n`.
pub const fn tub(n: u8) -> u32 {
    n as u32 * 0x1000
}

const HTOTAL: u32 = 0x00;
const HBLANK: u32 = 0x04;
const HSYNC: u32 = 0x08;
const VTOTAL: u32 = 0x0c;
const VBLANK: u32 = 0x10;
const VSYNC: u32 = 0x14;
const VSYNCSHIFT: u32 = 0x28;
/// Respecto de la base del transcodificador: TRANSCONF.
const CONF: u32 = 0x10008;
pub const CONF_ENCENDIDO: u32 = 1 << 31;
const CONF_EN_MARCHA: u32 = 1 << 30;
const PIPESRC: u32 = 0x6001c;
const CONTADOR: u32 = 0x70040;

pub fn transconf(t: u32) -> u32 {
    t + CONF
}

pub fn encendido(m: &Mmio, t: u32) -> bool {
    m.leer(transconf(t)) & CONF_ENCENDIDO != 0
}

fn par(alto: u32, bajo: u32) -> u32 {
    (alto.saturating_sub(1) << 16) | (bajo.saturating_sub(1) & 0xffff)
}

fn partes(v: u32) -> (u32, u32) {
    ((v >> 16) + 1, (v & 0xffff) + 1)
}

/// Escribe los tiempos de `modo` en el transcodificador `t`. El reloj y las
/// polaridades van aparte.
pub fn escribir(m: &Mmio, t: u32, modo: &Modo) {
    m.escribir(t + HTOTAL, par(modo.h_total, modo.ancho));
    m.escribir(t + HBLANK, par(modo.h_total, modo.ancho));
    m.escribir(t + HSYNC, par(modo.h_sinc_fin, modo.h_sinc_inicio));
    m.escribir(t + VTOTAL, par(modo.v_total, modo.alto));
    m.escribir(t + VBLANK, par(modo.v_total, modo.alto));
    m.escribir(t + VSYNC, par(modo.v_sinc_fin, modo.v_sinc_inicio));
    m.escribir(t + VSYNCSHIFT, 0);
}

/// El tamaño de la imagen que entra en la tubería (antes del escalador).
pub fn origen(m: &Mmio, tuberia: u8, ancho: u32, alto: u32) {
    m.escribir(PIPESRC + tub(tuberia), par(ancho, alto));
}

pub fn leer_origen(m: &Mmio, tuberia: u8) -> (u32, u32) {
    partes(m.leer(PIPESRC + tub(tuberia)))
}

/// El modo que está programado en `t`, sin reloj ni polaridades.
pub fn leer(m: &Mmio, t: u32) -> Modo {
    let (h_total, ancho) = partes(m.leer(t + HTOTAL));
    let (h_sinc_fin, h_sinc_inicio) = partes(m.leer(t + HSYNC));
    let (v_total, alto) = partes(m.leer(t + VTOTAL));
    let (v_sinc_fin, v_sinc_inicio) = partes(m.leer(t + VSYNC));
    Modo { ancho, alto, h_total, h_sinc_inicio, h_sinc_fin, v_total, v_sinc_inicio, v_sinc_fin, ..Modo::default() }
}

/// Que los tiempos caben en los registros y tienen sentido.
pub fn valido(modo: &Modo) -> Result<(), Fallo> {
    let bien = modo.ancho >= 64
        && modo.alto >= 64
        && modo.ancho <= modo.h_sinc_inicio
        && modo.h_sinc_inicio < modo.h_sinc_fin
        && modo.h_sinc_fin <= modo.h_total
        && modo.alto <= modo.v_sinc_inicio
        && modo.v_sinc_inicio < modo.v_sinc_fin
        && modo.v_sinc_fin <= modo.v_total
        && modo.h_total <= 0x10000
        && modo.v_total <= 0x10000
        && modo.reloj_khz > 0
        && !modo.entrelazado;
    if bien {
        Ok(())
    } else {
        Err(Fallo::no_soportado(&alloc::format!("los tiempos del modo {}×{} a {} kHz (o es entrelazado)", modo.ancho, modo.alto, modo.reloj_khz)))
    }
}

pub fn encender(m: &Mmio, t: u32) -> Result<(), Fallo> {
    let r = transconf(t);
    m.cambiar(r, 0, CONF_ENCENDIDO);
    m.asentar(r);
    m.esperar("la tubería no arrancó", r, CONF_EN_MARCHA, CONF_EN_MARCHA, 100_000).map(|_| ())
}

pub fn apagar(m: &Mmio, t: u32) -> Result<(), Fallo> {
    let r = transconf(t);
    if m.leer(r) & (CONF_ENCENDIDO | CONF_EN_MARCHA) == 0 {
        return Ok(());
    }
    m.cambiar(r, CONF_ENCENDIDO, 0);
    m.esperar("la tubería no se detuvo", r, CONF_EN_MARCHA, 0, 100_000).map(|_| ())
}

pub fn cuadro(m: &Mmio, tuberia: u8) -> u32 {
    m.leer(CONTADOR + tub(tuberia))
}

/// Espera a que empiece otro cuadro, 100 ms como mucho.
pub fn esperar_cuadro(m: &Mmio, tuberia: u8) -> Result<(), Fallo> {
    let antes = cuadro(m, tuberia);
    espera::exigir("no llegó el blanqueo de la pantalla", 100_000, || cuadro(m, tuberia) != antes)
}

/// Cuadros por segundo medidos, en milihercios: de ahí sale el reloj de lo que
/// encendió el firmware sin tener que leer su PLL.
pub fn medir_milihertz(m: &Mmio, tuberia: u8) -> Result<u32, Fallo> {
    const CUADROS: u32 = 4;
    esperar_cuadro(m, tuberia)?;
    let inicio = biblioteca::tiempo::monotonico();
    let primero = cuadro(m, tuberia);
    espera::exigir("la tubería no avanza", 500_000, || cuadro(m, tuberia).wrapping_sub(primero) >= CUADROS)?;
    let pasado = u64::try_from(biblioteca::tiempo::monotonico().saturating_sub(inicio)).unwrap_or(0);
    let cuadros = u64::from(cuadro(m, tuberia).wrapping_sub(primero));
    Ok(cuadros.saturating_mul(1_000_000_000_000).checked_div(pasado).map_or(0, |v| v as u32))
}
