//! BMI (*Bootloader Messaging Interface*): lo que entiende la ROM de ath6kl y
//! ath10k antes de que arranque el firmware.

use alloc::format;

use controlador::Fallo;

use crate::le::{Armado, u32_en};

const DONE: u32 = 1;
const READ_MEMORY: u32 = 2;
const WRITE_MEMORY: u32 = 3;
const EXECUTE: u32 = 4;
const SET_APP_START: u32 = 5;
const READ_SOC: u32 = 6;
const WRITE_SOC: u32 = 7;
const TARGET_INFO: u32 = 8;
const LZ_STREAM_START: u32 = 13;
const LZ_DATA: u32 = 14;

/// Lo más que lleva un mensaje.
const DATOS_MAX: usize = 256;

/// Manda un pedido y, si `respuesta` no está vacía, recibe hasta llenarla;
/// devuelve cuántos bytes llegaron. Con el pedido vacío solo recibe (lo que
/// quede de la respuesta anterior). Cada bus lo hace a su manera.
pub trait CanalBmi {
    /// `true` si las respuestas son un flujo que se lee por pedazos (SDIO).
    fn es_flujo(&self) -> bool {
        false
    }

    fn intercambiar(&mut self, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo>;
}

/// Lo que la ROM dice de sí.
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoObjetivo {
    pub version: u32,
    pub tipo: u32,
}

fn mandar(c: &mut dyn CanalBmi, m: &Armado, que: &str) -> Result<(), Fallo> {
    c.intercambiar(&m.0, &mut []).map(|_| ()).map_err(|e| e.en(que))
}

fn pedir32(c: &mut dyn CanalBmi, m: &Armado, que: &str) -> Result<u32, Fallo> {
    let mut r = [0u8; 4];
    let n = c.intercambiar(&m.0, &mut r).map_err(|e| e.en(que))?;
    u32_en(&r[..n.min(4)], 0).ok_or_else(|| Fallo::protocolo(format!("{}: la ROM contestó {} bytes", que, n)))
}

/// Las ROM que hablan por SDIO pueden anteponer esta palabra a la respuesta.
const CENTINELA: u32 = 0xffff_ffff;

fn palabra_de(c: &mut dyn CanalBmi, pedido: &[u8]) -> Result<u32, Fallo> {
    let mut r = [0u8; 4];
    let n = c.intercambiar(pedido, &mut r).map_err(|e| e.en("BMI_GET_TARGET_INFO"))?;
    u32_en(&r[..n.min(4)], 0).ok_or_else(|| Fallo::protocolo(format!("BMI_GET_TARGET_INFO: la ROM contestó {} bytes", n)))
}

/// La respuesta es `{largo = 12, versión, tipo}`. Por un bus de flujo (SDIO)
/// se lee por pedazos; por los demás, de una vez.
pub fn info(c: &mut dyn CanalBmi) -> Result<InfoObjetivo, Fallo> {
    let mut m = Armado::nuevo();
    m.u32(TARGET_INFO);
    if !c.es_flujo() {
        let mut r = [0u8; 12];
        let n = c.intercambiar(&m.0, &mut r).map_err(|e| e.en("BMI_GET_TARGET_INFO"))?;
        let r = &r[..n.min(12)];
        return match (u32_en(r, 4), u32_en(r, 8)) {
            (Some(version), Some(tipo)) => Ok(InfoObjetivo { version, tipo }),
            _ => Err(Fallo::protocolo(format!("BMI_GET_TARGET_INFO: la ROM contestó {} bytes", n))),
        };
    }
    let mut largo = palabra_de(c, &m.0)?;
    if largo == CENTINELA {
        largo = palabra_de(c, &[])?;
    }
    if largo != 12 {
        return Err(Fallo::protocolo(format!("BMI_GET_TARGET_INFO: la ROM anuncia {} bytes y se esperaban 12", largo)));
    }
    let mut r = [0u8; 8];
    c.intercambiar(&[], &mut r).map_err(|e| e.en("BMI_GET_TARGET_INFO"))?;
    match (u32_en(&r, 0), u32_en(&r, 4)) {
        (Some(version), Some(tipo)) => Ok(InfoObjetivo { version, tipo }),
        _ => Err(Fallo::protocolo("BMI_GET_TARGET_INFO: respuesta incompleta")),
    }
}

pub fn leer_soc(c: &mut dyn CanalBmi, direccion: u32) -> Result<u32, Fallo> {
    let mut m = Armado::nuevo();
    m.u32(READ_SOC).u32(direccion);
    pedir32(c, &m, "BMI_READ_SOC_REGISTER")
}

pub fn escribir_soc(c: &mut dyn CanalBmi, direccion: u32, valor: u32) -> Result<(), Fallo> {
    let mut m = Armado::nuevo();
    m.u32(WRITE_SOC).u32(direccion).u32(valor);
    mandar(c, &m, "BMI_WRITE_SOC_REGISTER")
}

pub fn leer_memoria(c: &mut dyn CanalBmi, direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
    let mut hecho = 0usize;
    while hecho < destino.len() {
        let n = (destino.len() - hecho).min(DATOS_MAX);
        let mut m = Armado::nuevo();
        m.u32(READ_MEMORY).u32(direccion.wrapping_add(hecho as u32)).u32(n as u32);
        let leidos = c.intercambiar(&m.0, &mut destino[hecho..hecho + n]).map_err(|e| e.en("BMI_READ_MEMORY"))?;
        if leidos < n {
            return Err(Fallo::protocolo(format!("BMI_READ_MEMORY: llegaron {} de {} bytes", leidos, n)));
        }
        hecho += n;
    }
    Ok(())
}

pub fn leer32(c: &mut dyn CanalBmi, direccion: u32) -> Result<u32, Fallo> {
    let mut r = [0u8; 4];
    leer_memoria(c, direccion, &mut r)?;
    Ok(u32::from_le_bytes(r))
}

pub fn escribir_memoria(c: &mut dyn CanalBmi, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
    // Cabecera de 12 bytes; el largo que se declara va redondeado a 4.
    let trozo = DATOS_MAX - 12;
    for (i, parte) in datos.chunks(trozo).enumerate() {
        let largo = parte.len().next_multiple_of(4);
        let mut m = Armado::nuevo();
        m.u32(WRITE_MEMORY).u32(direccion.wrapping_add((i * trozo) as u32)).u32(largo as u32).fijo(parte, largo);
        mandar(c, &m, "BMI_WRITE_MEMORY")?;
    }
    Ok(())
}

pub fn escribir32(c: &mut dyn CanalBmi, direccion: u32, valor: u32) -> Result<(), Fallo> {
    escribir_memoria(c, direccion, &valor.to_le_bytes())
}

pub fn ejecutar(c: &mut dyn CanalBmi, direccion: u32, parametro: u32) -> Result<u32, Fallo> {
    let mut m = Armado::nuevo();
    m.u32(EXECUTE).u32(direccion).u32(parametro);
    pedir32(c, &m, "BMI_EXECUTE")
}

pub fn fijar_arranque(c: &mut dyn CanalBmi, direccion: u32) -> Result<(), Fallo> {
    let mut m = Armado::nuevo();
    m.u32(SET_APP_START).u32(direccion);
    mandar(c, &m, "BMI_SET_APP_START")
}

fn lz_empezar(c: &mut dyn CanalBmi, direccion: u32) -> Result<(), Fallo> {
    let mut m = Armado::nuevo();
    m.u32(LZ_STREAM_START).u32(direccion);
    mandar(c, &m, "BMI_LZ_STREAM_START")
}

fn lz_datos(c: &mut dyn CanalBmi, datos: &[u8]) -> Result<(), Fallo> {
    // Cabecera de 8 bytes; los trozos son múltiplos de 4.
    for parte in datos.chunks(DATOS_MAX - 8) {
        let mut m = Armado::nuevo();
        m.u32(LZ_DATA).u32(parte.len() as u32).bytes(parte);
        mandar(c, &m, "BMI_LZ_DATA")?;
    }
    Ok(())
}

/// Sube una imagen comprimida con LZ (la ROM la descomprime en `direccion`).
pub fn subir_comprimido(c: &mut dyn CanalBmi, direccion: u32, imagen: &[u8]) -> Result<(), Fallo> {
    let entera = imagen.len() & !3;
    lz_empezar(c, direccion)?;
    lz_datos(c, &imagen[..entera])?;
    if entera < imagen.len() {
        let mut cola = [0u8; 4];
        cola[..imagen.len() - entera].copy_from_slice(&imagen[entera..]);
        lz_datos(c, &cola)?;
    }
    // Cierra el flujo.
    lz_empezar(c, 0)
}

/// Termina la fase de arranque: la ROM salta al firmware.
pub fn terminar(c: &mut dyn CanalBmi) -> Result<(), Fallo> {
    let mut m = Armado::nuevo();
    m.u32(DONE);
    mandar(c, &m, "BMI_DONE")
}
