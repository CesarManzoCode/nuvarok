//! Procesador de energía (SMU 12): buzón de mensajes con un argumento, relojes,
//! temperatura y el encendido de los motores. Tiene otro buzón igual para los
//! relojes de la pantalla.

use crate::gpu::registros::*;
use crate::interfaz::{Bufer, Falla, R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PLAZO_US: u64 = 2_000_000;
const RESPUESTA_BIEN: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mensaje {
    Version = 0x02,
    VersionInterfaz = 0x03,
    NegarGfxoff = 0x08,
    ApagarVcn = 0x0b,
    EncenderVcn = 0x0c,
    ApagarSdma = 0x0d,
    EncenderSdma = 0x0e,
    TablaAlta = 0x1a,
    TablaBaja = 0x1b,
    TablaTraer = 0x1c,
    RelojGrafico = 0x2a,
    RelojMemoria = 0x2b,
    RelojGraficoMinimo = 0x2c,
    RelojGraficoMaximo = 0x2d,
    /// En MHz; la SMU puede ir más alto, no más bajo.
    FijarGraficoMinimo = 0x31,
    ApagarJpeg = 0x3b,
    EncenderJpeg = 0x3c,
}

/// Relojes de la pantalla que pone la SMU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RelojPantalla {
    /// DISPCLK: composición de la pantalla.
    Composicion = 0x04,
    /// DPREFCLK: referencia de los codificadores.
    Referencia = 0x05,
    /// DPPCLK: tuberías de píxeles.
    Tuberias = 0x07,
    /// DCFCLK mínimo: lectura de la memoria.
    LecturaMinimo = 0x08,
    /// DCFCLK mínimo en reposo profundo.
    LecturaReposo = 0x09,
    /// PHYCLK: reloj del enlace, con el que la SMU fija la tensión.
    Enlace = 0x0a,
}

fn resultado(codigo: u32) -> &'static str {
    match codigo {
        0 => "sin respuesta",
        0xff => "falló",
        0xfe => "mensaje desconocido",
        0xfd => "falta un requisito",
        0xfc => "ocupada",
        _ => "código desconocido",
    }
}

pub(crate) fn hablar(regs: &dyn Registros, buzon: (Reg, Reg, Reg), que: &str, mensaje: u32, argumento: u32) -> R<u32> {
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
                    "SMU: sin respuesta {cuando} «{que}» ({mensaje:#x}, argumento {argumento:#x}) en {PLAZO_US} us; último mensaje {:#x}, argumento {:#x}",
                    orden.leer(regs),
                    dato.leer(regs)
                )));
            }
            regs.pausa_us(10);
            pasado += 10;
        }
    };
    // El buzón es uno solo: primero debe haber terminado el mensaje anterior.
    esperar("antes de")?;
    respuesta.escribir(regs, 0);
    dato.escribir(regs, argumento);
    orden.escribir(regs, mensaje);
    let r = esperar("a")?;
    if r != RESPUESTA_BIEN {
        return Err(Falla::nueva(format!(
            "SMU: «{que}» ({mensaje:#x}, argumento {argumento:#x}) respondió {r:#x}: {}",
            resultado(r)
        )));
    }
    Ok(dato.leer(regs))
}

pub fn mandar(regs: &dyn Registros, mensaje: Mensaje, argumento: u32) -> R<u32> {
    hablar(regs, (SMU_MENSAJE, SMU_ARGUMENTO, SMU_RESPUESTA), &format!("{mensaje:?}"), mensaje as u32, argumento)
}

/// Pide un reloj de la pantalla de al menos `khz` y devuelve el que quedó, en
/// kHz. No necesita nada más de esta parte: sirve aunque el motor gráfico no
/// haya arrancado.
pub fn reloj_pantalla(regs: &dyn Registros, reloj: RelojPantalla, khz: u32) -> R<u32> {
    let buzon = (SMU_PANTALLA_MENSAJE, SMU_PANTALLA_ARGUMENTO, SMU_PANTALLA_RESPUESTA);
    let mhz = hablar(regs, buzon, &format!("reloj de pantalla {reloj:?}"), reloj as u32, khz.div_ceil(1000))?;
    Ok(mhz * 1000)
}

/// Le dice a la SMU cuántas pantallas hay encendidas (con 0 puede apagar más).
pub fn pantallas_encendidas(regs: &dyn Registros, cuantas: u32) -> R<()> {
    let buzon = (SMU_PANTALLA_MENSAJE, SMU_PANTALLA_ARGUMENTO, SMU_PANTALLA_RESPUESTA);
    hablar(regs, buzon, "cantidad de pantallas", 0x0c, cuantas).map(|_| ())
}

/// Comprueba que la SMU responde y deja encendidos el motor gráfico y el SDMA,
/// sin apagado automático: con él, un registro del GC leído a destiempo no
/// contesta.
pub fn encender_motores(regs: &dyn Registros) -> R<String> {
    let version = mandar(regs, Mensaje::Version, 0)?;
    let interfaz = mandar(regs, Mensaje::VersionInterfaz, 0)?;
    mandar(regs, Mensaje::NegarGfxoff, 0)?;
    GFXOFF_ESTADO.esperar(regs, "motor gráfico fuera de GFXOFF", 6, 2 << 1, 500_000)?;
    mandar(regs, Mensaje::EncenderSdma, 0)?;
    let b = version.to_be_bytes();
    Ok(format!("SMU {}.{}.{}, interfaz {interfaz:#x}, motores encendidos, GFXOFF negado", b[1], b[2], b[3]))
}

/// Lo que la SMU mide.
#[derive(Clone, Debug, Default)]
pub struct Medidas {
    pub grafico_mhz: u32,
    pub memoria_mhz: u32,
    pub pantalla_mhz: u32,
    /// Centésimas de grado.
    pub temperatura_grafica: u32,
    pub temperatura_soc: u32,
    /// Centésimas de por ciento.
    pub actividad: u32,
    pub soc_mw: u32,
    /// En vatios o milivatios según la versión de la SMU; tal cual lo da.
    pub consumo_total: u32,
    pub frenos: u32,
}

const TABLA_MEDIDAS: u32 = 7;
/// Lugar que debe tener la tabla de medidas.
pub const TABLA_LARGO: usize = 4096;

/// Trae las medidas a `tabla`, un búfer en memoria de video.
pub fn medir(regs: &dyn Registros, tabla: &dyn Bufer) -> R<Medidas> {
    let d = tabla.direccion();
    mandar(regs, Mensaje::TablaAlta, (d >> 32) as u32)?;
    mandar(regs, Mensaje::TablaBaja, d as u32)?;
    vaciar_hdp(regs);
    mandar(regs, Mensaje::TablaTraer, TABLA_MEDIDAS)?;
    invalidar_hdp(regs);
    // La tabla es de números de 16 bits; aquí, por índice.
    let v: Vec<u32> = (0..40).flat_map(|i| {
        let p = sacar32(tabla, i * 4);
        [p & 0xffff, p >> 16]
    }).collect();
    Ok(Medidas {
        pantalla_mhz: v[11],
        memoria_mhz: v[15],
        grafico_mhz: v[17],
        actividad: v[22],
        soc_mw: v[29],
        consumo_total: v[31],
        temperatura_grafica: v[60],
        temperatura_soc: v[61],
        frenos: v[62],
    })
}

pub fn informe(regs: &dyn Registros, tabla: &dyn Bufer) -> String {
    let limites = (mandar(regs, Mensaje::RelojGraficoMinimo, 0), mandar(regs, Mensaje::RelojGraficoMaximo, 0));
    let limites = match limites {
        (Ok(a), Ok(b)) => format!("{a} a {b} MHz"),
        (Err(e), _) | (_, Err(e)) => format!("{e}"),
    };
    let ahora = match (mandar(regs, Mensaje::RelojGrafico, 0), mandar(regs, Mensaje::RelojMemoria, 0)) {
        (Ok(g), Ok(m)) => format!("ahora gráfico {g} y tejido {m}"),
        (Err(e), _) | (_, Err(e)) => format!("{e}"),
    };
    match medir(regs, tabla) {
        Ok(m) => format!(
            "SMU: gráfico {} MHz (límites {limites}; {ahora}), tejido {} MHz, pantalla {} MHz, {}.{:02} °C (SoC {}.{:02} °C), actividad {}.{:02} %, SoC {} mW, consumo total {}, frenos {:#x}",
            m.grafico_mhz,
            m.memoria_mhz,
            m.pantalla_mhz,
            m.temperatura_grafica / 100,
            m.temperatura_grafica % 100,
            m.temperatura_soc / 100,
            m.temperatura_soc % 100,
            m.actividad / 100,
            m.actividad % 100,
            m.soc_mw,
            m.consumo_total,
            m.frenos
        ),
        Err(e) => format!("SMU: límites {limites}; {ahora}; medidas: {e}"),
    }
}
