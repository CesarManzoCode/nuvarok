//! RTC CMOS (puertos 0x70 y 0x71): hora de pared, calendario y alarma.
//!
//! La hora del RTC se interpreta en UTC, como en un Linux normal. El bit 7 del
//! puerto de índice (que apaga las NMI) nunca se toca: siempre se escribe en 0.
//! La alarma sirve para despertar de la suspensión; el bit RTC_EN de PM1 lo
//! maneja energía.

use comun::llamadas::Error;

use crate::acpi;
use crate::cpu::registros::{entrada_puerto_8, salida_puerto_8};
use crate::sinc::Candado;

const PUERTO_INDICE: u16 = 0x70;
const PUERTO_DATO: u16 = 0x71;

const REG_SEGUNDOS: u8 = 0x00;
const REG_ALARMA_SEGUNDOS: u8 = 0x01;
const REG_MINUTOS: u8 = 0x02;
const REG_ALARMA_MINUTOS: u8 = 0x03;
const REG_HORA: u8 = 0x04;
const REG_ALARMA_HORA: u8 = 0x05;
const REG_DIA_SEMANA: u8 = 0x06;
const REG_DIA: u8 = 0x07;
const REG_MES: u8 = 0x08;
const REG_ANIO: u8 = 0x09;
const REG_A: u8 = 0x0A;
const REG_B: u8 = 0x0B;
const REG_C: u8 = 0x0C;
const REG_D: u8 = 0x0D;

/// Registro A: actualización en curso.
const A_ACTUALIZANDO: u8 = 0x80;
/// Registro B.
const B_CONGELAR: u8 = 0x80;
const B_ALARMA_HABILITADA: u8 = 0x20;
const B_24_HORAS: u8 = 0x02;
const B_BINARIO: u8 = 0x04;
/// Registro C: la alarma sonó.
const C_ALARMA: u8 = 0x20;
/// Registro D: la batería está bien.
const D_BATERIA_VALIDA: u8 = 0x80;

/// El primer registro que puede ser el siglo (los anteriores son del reloj).
const PRIMER_REGISTRO_LIBRE: u8 = 0x0E;
/// Lecturas del indicador de actualización antes de rendirse (la
/// actualización dura menos de 2 ms).
const ESPERAS_ACTUALIZACION: u32 = 20_000;
/// Veces que se repite la lectura hasta que dos coincidan.
const INTENTOS_LECTURA: u32 = 8;
const SEGUNDOS_POR_DIA: i64 = 86_400;

/// Protege el par índice/dato del CMOS.
static CMOS: Candado<()> = Candado::new(());

/// Fecha y hora del calendario gregoriano (UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FechaHora {
    pub anio: i32,
    pub mes: u8,
    pub dia: u8,
    pub hora: u8,
    pub minuto: u8,
    pub segundo: u8,
}

// --- Calendario gregoriano -------------------------------------------------------------

/// Días desde 1970-01-01 para una fecha civil (algoritmo de días por eras).
fn dias_desde_civil(anio: i64, mes: i64, dia: i64) -> i64 {
    let anio = if mes <= 2 { anio - 1 } else { anio };
    let era = anio.div_euclid(400);
    let anio_de_era = anio - era * 400;
    let mes_desde_marzo = if mes > 2 { mes - 3 } else { mes + 9 };
    let dia_del_anio = (153 * mes_desde_marzo + 2) / 5 + dia - 1;
    let dia_de_era = anio_de_era * 365 + anio_de_era / 4 - anio_de_era / 100 + dia_del_anio;
    era * 146_097 + dia_de_era - 719_468
}

/// Fecha civil (año, mes, día) de un número de días desde 1970-01-01.
fn civil_desde_dias(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dia_de_era = z - era * 146_097;
    let anio_de_era = (dia_de_era - dia_de_era / 1460 + dia_de_era / 36_524 - dia_de_era / 146_096) / 365;
    let anio = anio_de_era + era * 400;
    let dia_del_anio = dia_de_era - (365 * anio_de_era + anio_de_era / 4 - anio_de_era / 100);
    let mp = (5 * dia_del_anio + 2) / 153;
    let dia = dia_del_anio - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    (if mes <= 2 { anio + 1 } else { anio }, mes, dia)
}

fn dias_del_mes(anio: i32, mes: u8) -> u8 {
    match mes {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let bisiesto = (anio % 4 == 0 && anio % 100 != 0) || anio % 400 == 0;
            if bisiesto { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// Segundos desde 1970-01-01 00:00:00 UTC.
pub fn a_segundos(f: &FechaHora) -> i64 {
    let dias = dias_desde_civil(i64::from(f.anio), i64::from(f.mes), i64::from(f.dia));
    dias * SEGUNDOS_POR_DIA + i64::from(f.hora) * 3600 + i64::from(f.minuto) * 60 + i64::from(f.segundo)
}

/// Fecha y hora de un número de segundos desde 1970-01-01 00:00:00 UTC.
pub fn desde_segundos(segundos: i64) -> FechaHora {
    let dias = segundos.div_euclid(SEGUNDOS_POR_DIA);
    let resto = segundos.rem_euclid(SEGUNDOS_POR_DIA);
    let (anio, mes, dia) = civil_desde_dias(dias);
    FechaHora {
        anio: anio as i32,
        mes: mes as u8,
        dia: dia as u8,
        hora: (resto / 3600) as u8,
        minuto: ((resto % 3600) / 60) as u8,
        segundo: (resto % 60) as u8,
    }
}

// --- Acceso al CMOS ---------------------------------------------------------------------

/// Lee un registro del CMOS. Quien llama tiene `CMOS` tomado.
fn leer_registro(registro: u8) -> u8 {
    // SEGURIDAD: 0x70/0x71 son el par índice/dato del CMOS, que solo maneja
    // esta pieza con `CMOS` tomado (nadie cambia el índice entre las dos
    // operaciones); el bit 7 del índice (NMI) se escribe siempre en 0 y leer
    // un registro del RTC no tiene efectos salvo en C, que se lee a propósito.
    unsafe {
        salida_puerto_8(PUERTO_INDICE, registro & 0x7F);
        entrada_puerto_8(PUERTO_DATO)
    }
}

/// Escribe un registro del CMOS. Quien llama tiene `CMOS` tomado.
fn escribir_registro(registro: u8, valor: u8) {
    // SEGURIDAD: el mismo par índice/dato del CMOS con `CMOS` tomado y el bit
    // de las NMI en 0; quien llama elige un registro del RTC y un valor válido
    // para él (hora, alarma o control).
    unsafe {
        salida_puerto_8(PUERTO_INDICE, registro & 0x7F);
        salida_puerto_8(PUERTO_DATO, valor);
    }
}

/// Lee un byte del CMOS para el AML del firmware (`SystemCMOS`).
pub fn cmos_leer(registro: u8) -> Result<u8, Error> {
    if registro > 0x7F {
        return Err(Error::FueraDeRango);
    }
    comprobar_presente()?;
    let _guarda = CMOS.lock();
    Ok(leer_registro(registro))
}

/// Escribe un byte del CMOS para el AML del firmware. La hora, la alarma y el
/// control (por debajo de 0x0E) son del núcleo.
pub fn cmos_escribir(registro: u8, valor: u8) -> Result<(), Error> {
    if registro > 0x7F {
        return Err(Error::FueraDeRango);
    }
    if registro < PRIMER_REGISTRO_LIBRE {
        return Err(Error::SinDerechos);
    }
    comprobar_presente()?;
    let _guarda = CMOS.lock();
    escribir_registro(registro, valor);
    Ok(())
}

fn comprobar_presente() -> Result<(), Error> {
    match acpi::fadt::fadt() {
        Some(f) if f.sin_cmos_rtc() => Err(Error::NoSoportado),
        _ => Ok(()),
    }
}

/// Registro del siglo según la FADT, si es uno válido.
fn registro_siglo() -> Option<u8> {
    let r = acpi::fadt::fadt()?.siglo;
    if (PRIMER_REGISTRO_LIBRE..0x80).contains(&r) { Some(r) } else { None }
}

/// Espera a que no haya una actualización en curso.
fn esperar_sin_actualizacion() -> Result<(), Error> {
    for _ in 0..ESPERAS_ACTUALIZACION {
        if leer_registro(REG_A) & A_ACTUALIZANDO == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(Error::Hardware)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Crudo {
    segundo: u8,
    minuto: u8,
    hora: u8,
    dia: u8,
    mes: u8,
    anio: u8,
    siglo: u8,
}

fn tomar_crudo(registro_siglo: Option<u8>) -> Crudo {
    Crudo {
        segundo: leer_registro(REG_SEGUNDOS),
        minuto: leer_registro(REG_MINUTOS),
        hora: leer_registro(REG_HORA),
        dia: leer_registro(REG_DIA),
        mes: leer_registro(REG_MES),
        anio: leer_registro(REG_ANIO),
        siglo: registro_siglo.map_or(0, leer_registro),
    }
}

fn de_bcd(valor: u8) -> Result<u8, Error> {
    let alto = valor >> 4;
    let bajo = valor & 0x0F;
    if alto > 9 || bajo > 9 {
        return Err(Error::FormatoInvalido);
    }
    Ok(alto * 10 + bajo)
}

fn a_bcd(valor: u8) -> u8 {
    ((valor / 10) << 4) | (valor % 10)
}

/// Pasa un valor del RTC a binario según el formato del registro B.
fn decodificar(valor: u8, registro_b: u8) -> Result<u8, Error> {
    if registro_b & B_BINARIO != 0 { Ok(valor) } else { de_bcd(valor) }
}

fn codificar(valor: u8, registro_b: u8) -> u8 {
    if registro_b & B_BINARIO != 0 { valor } else { a_bcd(valor) }
}

fn interpretar(crudo: &Crudo, registro_b: u8, con_siglo: bool) -> Result<FechaHora, Error> {
    let en_24_horas = registro_b & B_24_HORAS != 0;
    let es_pm = !en_24_horas && crudo.hora & 0x80 != 0;
    let mut hora = decodificar(crudo.hora & 0x7F, registro_b)?;
    if !en_24_horas {
        hora = hora % 12 + if es_pm { 12 } else { 0 };
    }
    let segundo = decodificar(crudo.segundo, registro_b)?;
    let minuto = decodificar(crudo.minuto, registro_b)?;
    let dia = decodificar(crudo.dia, registro_b)?;
    let mes = decodificar(crudo.mes, registro_b)?;
    let anio_dos_digitos = i32::from(decodificar(crudo.anio, registro_b)?);

    let siglo = if con_siglo {
        match decodificar(crudo.siglo, registro_b) {
            Ok(s) if (19..=99).contains(&s) => Some(i32::from(s)),
            _ => None,
        }
    } else {
        None
    };
    let anio = match siglo {
        Some(s) => s * 100 + anio_dos_digitos,
        // Sin siglo: 70..99 son 1970..1999 y 00..69 son 2000..2069.
        None if anio_dos_digitos >= 70 => 1900 + anio_dos_digitos,
        None => 2000 + anio_dos_digitos,
    };

    if !(1..=12).contains(&mes) || dia < 1 || dia > dias_del_mes(anio, mes) || hora > 23 || minuto > 59 || segundo > 60 {
        return Err(Error::FormatoInvalido);
    }
    Ok(FechaHora {
        anio,
        mes,
        dia,
        hora,
        minuto,
        // Un segundo intercalar (60) se lee como 59.
        segundo: segundo.min(59),
    })
}

/// Lee la fecha y la hora del RTC (UTC). Espera a que no haya actualización en
/// curso y repite hasta que dos lecturas seguidas coincidan.
pub fn leer() -> Result<FechaHora, Error> {
    comprobar_presente()?;
    let siglo = registro_siglo();
    let guarda = CMOS.lock();
    if leer_registro(REG_D) & D_BATERIA_VALIDA == 0 {
        crate::aviso!("RTC: la batería del CMOS está agotada; la hora puede ser incorrecta");
    }
    let registro_b = leer_registro(REG_B);
    esperar_sin_actualizacion()?;
    let mut anterior = tomar_crudo(siglo);
    for _ in 0..INTENTOS_LECTURA {
        esperar_sin_actualizacion()?;
        let actual = tomar_crudo(siglo);
        if actual == anterior {
            drop(guarda);
            return interpretar(&actual, registro_b, siglo.is_some());
        }
        anterior = actual;
    }
    Err(Error::Hardware)
}

/// Segundos desde 1970-01-01 00:00:00 UTC según el RTC.
pub fn segundos_desde_1970() -> Result<i64, Error> {
    Ok(a_segundos(&leer()?))
}

/// Pone la hora del RTC en `segundos` desde 1970 (UTC). Solo admite 1970..2099.
pub fn fijar(segundos: i64) -> Result<(), Error> {
    comprobar_presente()?;
    let f = desde_segundos(segundos);
    if !(1970..=2099).contains(&f.anio) {
        return Err(Error::FueraDeRango);
    }
    let siglo = registro_siglo();
    let dias = segundos.div_euclid(SEGUNDOS_POR_DIA);
    // 1970-01-01 fue jueves; el RTC numera el domingo como 1.
    let dia_semana = ((dias + 4).rem_euclid(7) + 1) as u8;

    let _guarda = CMOS.lock();
    let registro_b = leer_registro(REG_B);
    escribir_registro(REG_B, registro_b | B_CONGELAR);

    let hora = if registro_b & B_24_HORAS != 0 {
        codificar(f.hora, registro_b)
    } else {
        let doce = if f.hora % 12 == 0 { 12 } else { f.hora % 12 };
        codificar(doce, registro_b) | if f.hora >= 12 { 0x80 } else { 0 }
    };
    escribir_registro(REG_SEGUNDOS, codificar(f.segundo, registro_b));
    escribir_registro(REG_MINUTOS, codificar(f.minuto, registro_b));
    escribir_registro(REG_HORA, hora);
    escribir_registro(REG_DIA_SEMANA, codificar(dia_semana, registro_b));
    escribir_registro(REG_DIA, codificar(f.dia, registro_b));
    escribir_registro(REG_MES, codificar(f.mes, registro_b));
    escribir_registro(REG_ANIO, codificar((f.anio % 100) as u8, registro_b));
    if let Some(r) = siglo {
        escribir_registro(r, codificar((f.anio / 100) as u8, registro_b));
    }

    escribir_registro(REG_B, registro_b & !B_CONGELAR);
    Ok(())
}

/// Programa la alarma del RTC para dentro de `segundos_desde_ahora` y la
/// habilita (bit AIE). Con menos de 2 segundos puede perderse si el segundo
/// cambia mientras se programa.
///
/// Sin registro de alarma de día en la FADT el RTC solo compara la hora del
/// día, así que no admite más de 24 horas (`FueraDeRango`).
pub fn programar_alarma(segundos_desde_ahora: u32) -> Result<(), Error> {
    if segundos_desde_ahora == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    comprobar_presente()?;
    let (registro_dia, registro_mes) = match acpi::fadt::fadt() {
        Some(f) => (f.dia_alarma, f.mes_alarma),
        None => (0, 0),
    };
    let tiene_dia = registro_dia >= PRIMER_REGISTRO_LIBRE && registro_dia < 0x80;
    let tiene_mes = registro_mes >= PRIMER_REGISTRO_LIBRE && registro_mes < 0x80;
    if !tiene_dia && i64::from(segundos_desde_ahora) >= SEGUNDOS_POR_DIA {
        return Err(Error::FueraDeRango);
    }
    let objetivo = desde_segundos(segundos_desde_1970()? + i64::from(segundos_desde_ahora));

    let _guarda = CMOS.lock();
    let registro_b = leer_registro(REG_B);
    // Apagar la alarma mientras se cambian sus registros.
    escribir_registro(REG_B, registro_b & !B_ALARMA_HABILITADA);

    let hora = if registro_b & B_24_HORAS != 0 {
        codificar(objetivo.hora, registro_b)
    } else {
        let doce = if objetivo.hora % 12 == 0 { 12 } else { objetivo.hora % 12 };
        codificar(doce, registro_b) | if objetivo.hora >= 12 { 0x80 } else { 0 }
    };
    escribir_registro(REG_ALARMA_SEGUNDOS, codificar(objetivo.segundo, registro_b));
    escribir_registro(REG_ALARMA_MINUTOS, codificar(objetivo.minuto, registro_b));
    escribir_registro(REG_ALARMA_HORA, hora);
    if tiene_dia {
        escribir_registro(registro_dia, codificar(objetivo.dia, registro_b));
        if tiene_mes {
            escribir_registro(registro_mes, codificar(objetivo.mes, registro_b));
        }
    }
    // Limpiar banderas pendientes y habilitar la alarma.
    let _ = leer_registro(REG_C);
    escribir_registro(REG_B, (registro_b | B_ALARMA_HABILITADA) & !B_CONGELAR);
    Ok(())
}

/// Apaga la alarma del RTC.
pub fn cancelar_alarma() -> Result<(), Error> {
    comprobar_presente()?;
    let _guarda = CMOS.lock();
    let registro_b = leer_registro(REG_B);
    escribir_registro(REG_B, registro_b & !B_ALARMA_HABILITADA);
    let _ = leer_registro(REG_C);
    Ok(())
}

/// Dice si la alarma sonó desde la última vez. Leer el registro C limpia la bandera.
pub fn alarma_disparada() -> Result<bool, Error> {
    comprobar_presente()?;
    let _guarda = CMOS.lock();
    Ok(leer_registro(REG_C) & C_ALARMA != 0)
}
