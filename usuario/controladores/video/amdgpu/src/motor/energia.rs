//! Lo que el motor gráfico le pide al procesador de energía (SMU): que no lo
//! apague mientras se usa (GFXOFF), que lo encienda donde lo hace su IMU, y el
//! reinicio de modo 2 de las integradas. Medir y los relojes son de `smu`.

use super::perfil::Perfil;
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;
use alloc::string::String;

const PLAZO_US: u64 = 2_000_000;
const BIEN: u32 = 1;
/// Argumento del reinicio: modo 2, solo gráficos y cómputo.
const MODO_2: u32 = 2;
/// Argumento con el que la IMU enciende el motor y deja permitido el GFXOFF.
const IMU_CON_GFXOFF: u32 = 1;

/// Mensaje, argumento y respuesta.
type Buzon = (Reg, Reg, Reg);

const fn mp1(segmento: usize, registro: u32) -> Reg {
    Reg(Bloque::Mp1, segmento, registro)
}

/// Los números de cada mensaje en una versión de la SMU.
struct Mensajes {
    buzon: Buzon,
    permitir: u32,
    negar: u32,
    modo2: Option<u32>,
    imu: Option<u32>,
    copias: Option<u32>,
}

/// Vega no apaga su motor gráfico: `None`.
fn mensajes(p: &Perfil) -> Option<Mensajes> {
    let comun = (mp1(0, 0x282), mp1(0, 0x292), mp1(0, 0x29a));
    let en_uno = (mp1(1, 0x282), mp1(1, 0x292), mp1(1, 0x29a));
    let m = |buzon, permitir, negar| Mensajes { buzon, permitir, negar, modo2: None, imu: None, copias: None };
    Some(match p.mp1 {
        (10, 0, _) => Mensajes { modo2: Some(0x1e), copias: Some(0xe), ..m(comun, 0x7, 0x8) },
        (11, 0, 0 | 5 | 9) => m(comun, 0x29, 0x2a),
        (11, 0, 7 | 11 | 12 | 13) => m(comun, 0x28, 0x29),
        (11, 5, 0 | 2) => Mensajes { modo2: Some(0x14), ..m(comun, 0x1d, 0x1e) },
        (13, 0, 0 | 7 | 10) => m(comun, 0x28, 0x29),
        (13, 0, 1 | 3 | 8) => Mensajes { modo2: Some(0x11), ..m(comun, 0x19, 0x1a) },
        (13, 0, 4 | 11) => Mensajes { modo2: Some(0x11), imu: Some(0x16), ..m(en_uno, 0x19, 0x1a) },
        (13, 0, 5) => {
            let suyo = (mp1(0, 0xea_e142), mp1(0, 0xea_e262), mp1(0, 0xea_e261));
            Mensajes { modo2: Some(10), ..m(suyo, 22, 23) }
        }
        (14, 0, 0 | 1 | 4 | 5) => Mensajes { modo2: Some(0x11), imu: Some(0x16), ..m(comun, 0x19, 0x1a) },
        (14, 0, 2 | 3) => m((mp1(1, 0x82), mp1(1, 0x92), mp1(1, 0x9a)), 0x28, 0x29),
        _ => return None,
    })
}

fn mandar(regs: &dyn Registros, buzon: Buzon, que: &str, mensaje: u32, argumento: u32) -> R<()> {
    let (orden, dato, respuesta) = buzon;
    let esperar = |cuando: &str| -> R<u32> {
        let mut pasado = 0;
        loop {
            let v = respuesta.leer(regs);
            if v != 0 {
                return Ok(v);
            }
            if pasado >= PLAZO_US {
                return Err(Falla::nueva(format!(
                    "SMU: sin respuesta {cuando} «{que}» ({mensaje:#x}, argumento {argumento:#x}) en {PLAZO_US} us; último mensaje {:#x}",
                    orden.leer(regs)
                )));
            }
            regs.pausa_us(10);
            pasado += 10;
        }
    };
    esperar("antes de")?;
    respuesta.escribir(regs, 0);
    dato.escribir(regs, argumento);
    orden.escribir(regs, mensaje);
    match esperar("a")? {
        BIEN => Ok(()),
        r => {
            let porque = match r {
                0xff => "falló",
                0xfe => "no conoce ese mensaje",
                0xfd => "ahora no se puede",
                0xfc => "está ocupada",
                _ => "respuesta desconocida",
            };
            Err(Falla::nueva(format!("SMU: «{que}» ({mensaje:#x}, argumento {argumento:#x}) respondió {r:#x}: {porque}")))
        }
    }
}

/// Deja el motor gráfico encendido mientras se use. En las tarjetas, cuya SMU
/// arranca con ese ahorro apagado, que no lo acepte solo se dice.
pub fn encender(regs: &dyn Registros, p: &Perfil) -> R<String> {
    let Some(m) = mensajes(p) else { return Ok(String::from("este chip no apaga solo su motor gráfico")) };
    let mut s = String::from("GFXOFF negado");
    if let Err(e) = mandar(regs, m.buzon, "negar GFXOFF", m.negar, 0) {
        if p.integrada && m.imu.is_none() && p.mp1.0 != 10 {
            return Err(e);
        }
        s = format!("GFXOFF sin negar ({e})");
    }
    if let Some(n) = m.copias {
        mandar(regs, m.buzon, "encender el SDMA", n, 0)?;
        s += ", SDMA encendido";
    }
    Ok(s)
}

/// Donde el motor lo enciende su IMU, con el microcódigo ya repartido.
pub fn encender_por_imu(regs: &dyn Registros, p: &Perfil) -> R<String> {
    let Some(Mensajes { buzon, imu: Some(n), negar, .. }) = mensajes(p) else {
        return Ok(String::from("lo enciende el PSP"));
    };
    mandar(regs, buzon, "encender el motor gráfico por la IMU", n, IMU_CON_GFXOFF)?;
    mandar(regs, buzon, "negar GFXOFF", negar, 0)?;
    Ok(String::from("encendido por la IMU, GFXOFF negado"))
}

/// Con los motores detenidos, la SMU puede apagarlo.
pub fn permitir_apagado(regs: &dyn Registros, p: &Perfil) -> R<()> {
    match mensajes(p) {
        // Las tarjetas no lo tienen encendido: no hay nada que devolver.
        Some(m) if p.integrada => mandar(regs, m.buzon, "permitir GFXOFF", m.permitir, 0),
        _ => Ok(()),
    }
}

/// Reinicio de modo 2: gráficos, cómputo y copias, sin tocar la pantalla ni la
/// memoria. Solo lo tienen las integradas.
pub fn modo2(regs: &dyn Registros, p: &Perfil) -> R<()> {
    let Some(Mensajes { buzon, modo2: Some(n), .. }) = mensajes(p) else {
        return Err(Falla::nueva(format!("no soportado: reinicio de modo 2 con la SMU {:?}", p.mp1)));
    };
    let r = mandar(regs, buzon, "reinicio de modo 2", n, MODO_2);
    regs.dormir_us(10_000);
    if p.mp1.0 == 11 {
        // Van Gogh no siempre contesta: su manejador no espera la respuesta.
        return Ok(());
    }
    r
}

/// En Vega 10 y 12, avisa de que la tarjeta entra en BACO.
pub fn avisar_baco(regs: &dyn Registros, mensaje: u32) -> R<()> {
    mandar(regs, (mp1(0, 0x282), mp1(0, 0x292), mp1(0, 0x29a)), "entrar en BACO", mensaje, 0)
}
