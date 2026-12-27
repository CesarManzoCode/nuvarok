//! Órdenes del bus comunes a SD, eMMC y SDIO, el estado R1 y las esperas.

use alloc::format;
use alloc::string::String;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::espera;
use controlador::{Causa, Fallo};

use crate::anfitrion::{Anfitrion, Carga, Clase, Comando, ErrorBus, Formato};

pub const IR_A_REPOSO: u8 = 0;
pub const MMC_OCR: u8 = 1;
pub const TODOS_CID: u8 = 2;
/// CMD3: en SD la tarjeta propone la dirección, en eMMC la pone el anfitrión.
pub const DIRECCION: u8 = 3;
pub const SDIO_OCR: u8 = 5;
/// CMD5 de eMMC: dormir y despertar.
pub const MMC_DORMIR: u8 = 5;
/// CMD6: SWITCH en eMMC, SWITCH_FUNC en SD y ACMD6 (ancho del bus) en SD.
pub const CONMUTAR: u8 = 6;
pub const ELEGIR: u8 = 7;
/// CMD8: SEND_IF_COND en SD, SEND_EXT_CSD en eMMC.
pub const CONDICION: u8 = 8;
pub const LEER_CSD: u8 = 9;
pub const VOLTAJE: u8 = 11;
pub const DETENER: u8 = 12;
pub const ESTADO: u8 = 13;
pub const BLOQUE: u8 = 16;
pub const LEER_UNO: u8 = 17;
pub const LEER_VARIOS: u8 = 18;
pub const AFINAR_SD: u8 = 19;
pub const AFINAR_MMC: u8 = 21;
/// CMD22 de SDUC: los 6 bits altos de la dirección.
pub const DIRECCION_ALTA: u8 = 22;
pub const CUENTA: u8 = 23;
pub const ESCRIBIR_UNO: u8 = 24;
pub const ESCRIBIR_VARIOS: u8 = 25;
pub const BORRAR_DESDE_SD: u8 = 32;
pub const BORRAR_HASTA_SD: u8 = 33;
pub const BORRAR_DESDE_MMC: u8 = 35;
pub const BORRAR_HASTA_MMC: u8 = 36;
pub const BORRAR: u8 = 38;
pub const ACMD_OCR: u8 = 41;
pub const ACMD_SD_STATUS: u8 = 13;
pub const ACMD_SCR: u8 = 51;
pub const EXTENSION_LEER: u8 = 48;
pub const EXTENSION_ESCRIBIR: u8 = 49;
pub const IO_DIRECTA: u8 = 52;
pub const IO_VARIOS: u8 = 53;
pub const APP: u8 = 55;

/// Bits de la palabra de estado R1.
pub mod r1 {
    pub const FUERA_DE_RANGO: u32 = 1 << 31;
    pub const DIRECCION: u32 = 1 << 30;
    pub const LARGO_BLOQUE: u32 = 1 << 29;
    pub const SECUENCIA_BORRADO: u32 = 1 << 28;
    pub const PARAMETRO_BORRADO: u32 = 1 << 27;
    pub const PROTEGIDA: u32 = 1 << 26;
    pub const BLOQUEADA: u32 = 1 << 25;
    pub const CLAVE: u32 = 1 << 24;
    pub const CRC_ORDEN: u32 = 1 << 23;
    pub const ORDEN_ILEGAL: u32 = 1 << 22;
    pub const ECC: u32 = 1 << 21;
    pub const CONTROLADOR: u32 = 1 << 20;
    pub const ERROR: u32 = 1 << 19;
    pub const SOBRESCRITURA: u32 = 1 << 16;
    pub const BORRADO_SALTADO: u32 = 1 << 15;
    pub const LISTA: u32 = 1 << 8;
    pub const ERROR_CONMUTAR: u32 = 1 << 7;
    pub const SUCESO: u32 = 1 << 6;
    pub const APP: u32 = 1 << 5;

    pub const ESTADO_TRAN: u32 = 4;

    /// Estado de la tarjeta (bits 12:9).
    pub fn estado(r: u32) -> u32 {
        (r >> 9) & 0xF
    }

    pub const ERRORES: u32 = FUERA_DE_RANGO
        | DIRECCION
        | LARGO_BLOQUE
        | SECUENCIA_BORRADO
        | PARAMETRO_BORRADO
        | PROTEGIDA
        | CLAVE
        | CRC_ORDEN
        | ORDEN_ILEGAL
        | ECC
        | CONTROLADOR
        | ERROR
        | SOBRESCRITURA
        | ERROR_CONMUTAR;
}

/// Los errores de una palabra de estado, en palabras.
pub fn nombres_r1(r: u32) -> String {
    const NOMBRES: [(u32, &str); 14] = [
        (r1::FUERA_DE_RANGO, "fuera de rango"),
        (r1::DIRECCION, "dirección mal alineada"),
        (r1::LARGO_BLOQUE, "largo de bloque"),
        (r1::SECUENCIA_BORRADO, "secuencia de borrado"),
        (r1::PARAMETRO_BORRADO, "parámetro de borrado"),
        (r1::PROTEGIDA, "protegida contra escritura"),
        (r1::CLAVE, "clave de bloqueo"),
        (r1::CRC_ORDEN, "CRC de la orden"),
        (r1::ORDEN_ILEGAL, "orden ilegal"),
        (r1::ECC, "ECC de la tarjeta no corrigió"),
        (r1::CONTROLADOR, "controlador de la tarjeta"),
        (r1::ERROR, "error general"),
        (r1::SOBRESCRITURA, "CID/CSD"),
        (r1::ERROR_CONMUTAR, "SWITCH rechazado"),
    ];
    let mut s = String::new();
    for (bit, nombre) in NOMBRES {
        if r & bit != 0 {
            if !s.is_empty() {
                s.push_str(", ");
            }
            s.push_str(nombre);
        }
    }
    format!("estado {:#010x}: {}", r, s)
}

pub fn fallo(e: ErrorBus) -> Fallo {
    let causa = match e.clase {
        Clase::SinTarjeta => Causa::Ausente,
        Clase::Plazo => Causa::PlazoVencido,
        _ => Causa::Protocolo,
    };
    Fallo::nuevo(causa, e.texto)
}

pub const PLAZO_ORDEN_MS: u32 = 1000;

pub fn comando(indice: u8, argumento: u32, formato: Formato) -> Comando {
    Comando { indice, argumento, formato, bloque: 0, bloques: 0, detener: false, plazo_ms: PLAZO_ORDEN_MS }
}

/// Orden sin datos.
pub fn orden(a: &mut dyn Anfitrion, indice: u8, argumento: u32, formato: Formato) -> Result<[u32; 4], ErrorBus> {
    a.ejecutar(&comando(indice, argumento, formato), Carga::Nada)
}

/// Orden con respuesta R1 cuyo estado no puede traer errores. Los de CRC y orden
/// ilegal que informan de una orden anterior también cuentan.
pub fn orden_r1(a: &mut dyn Anfitrion, indice: u8, argumento: u32) -> Result<u32, ErrorBus> {
    let r = orden(a, indice, argumento, Formato::R1)?;
    revisar_r1(indice, r[0])
}

pub fn revisar_r1(indice: u8, estado: u32) -> Result<u32, ErrorBus> {
    if estado & r1::ERRORES != 0 {
        return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD{}: {}", indice, nombres_r1(estado))));
    }
    Ok(estado)
}

/// R1b: la orden y la espera de que la tarjeta suelte DAT0.
pub fn orden_r1b(a: &mut dyn Anfitrion, indice: u8, argumento: u32, plazo_ms: u32) -> Result<u32, ErrorBus> {
    let mut c = comando(indice, argumento, Formato::R1b);
    c.plazo_ms = plazo_ms.max(1);
    let r = a.ejecutar(&c, Carga::Nada)?;
    esperar_dat0(a, plazo_ms)?;
    revisar_r1(indice, r[0])
}

/// Espera a que la tarjeta suelte DAT0, si la ranura lo puede ver.
pub fn esperar_dat0(a: &mut dyn Anfitrion, plazo_ms: u32) -> Result<(), ErrorBus> {
    let libre = espera::hasta(u64::from(plazo_ms).saturating_mul(1000), || a.ocupada() != Some(true));
    if libre {
        return Ok(());
    }
    Err(ErrorBus::nuevo(Clase::Plazo, format!("la tarjeta siguió ocupada (DAT0 bajo) {} ms", plazo_ms)))
}

/// CMD13.
pub fn estado(a: &mut dyn Anfitrion, rca: u16) -> Result<u32, ErrorBus> {
    Ok(orden(a, ESTADO, u32::from(rca) << 16, Formato::R1)?[0])
}

/// Espera a que la tarjeta vuelva al estado de transferencia y lista para datos.
/// Devuelve la primera palabra de estado con errores, si la hubo: en una
/// escritura, el fallo aparece aquí.
pub fn esperar_listo(a: &mut dyn Anfitrion, rca: u16, plazo_ms: u32) -> Result<(), ErrorBus> {
    esperar_dat0(a, plazo_ms)?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(u64::from(plazo_ms)));
    let mut errores = 0;
    loop {
        let r = estado(a, rca)?;
        errores |= r & r1::ERRORES;
        if r & r1::LISTA != 0 && r1::estado(r) == r1::ESTADO_TRAN {
            if errores != 0 {
                return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD13: {}", nombres_r1(errores))));
            }
            return Ok(());
        }
        if limite.vencido() {
            return Err(ErrorBus::nuevo(Clase::Plazo, format!("CMD13 a los {} ms: estado {:#010x}, la tarjeta no volvió a transferencia", plazo_ms, r)));
        }
        espera::pausa_us(100);
    }
}

/// CMD55 y la orden de aplicación.
pub fn app(a: &mut dyn Anfitrion, rca: u16, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
    let r = orden(a, APP, u32::from(rca) << 16, Formato::R1)?;
    if r[0] & r1::APP == 0 {
        return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD55 antes de ACMD{}: estado {:#010x} sin APP_CMD", c.indice, r[0])));
    }
    a.ejecutar(c, carga)
}

/// Orden que lee un bloque de registros de `destino.len()` bytes.
pub fn leer_bloque(a: &mut dyn Anfitrion, indice: u8, argumento: u32, destino: &mut [u8]) -> Result<u32, ErrorBus> {
    let mut c = comando(indice, argumento, Formato::R1);
    c.bloque = u16::try_from(destino.len()).unwrap_or(512);
    c.bloques = 1;
    let r = a.ejecutar(&c, Carga::Leer(destino))?;
    revisar_r1(indice, r[0])
}
