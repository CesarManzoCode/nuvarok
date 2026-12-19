//! Registros fijos de ACPI que maneja energía: PM1 (estado, habilitación y
//! control), los bloques GPE, el temporizador PM y los registros de reposo de
//! hardware reducido.
//!
//! Todas las direcciones salen de la FADT ([I-013](../../../docs/investigacion/externa/I-013.md),
//! sección 6); no hay puertos de una placa escritos en el código. Las
//! direcciones derivadas (estado y habilitación de cada bloque, cada byte de
//! GPE) se arman una sola vez en `iniciar` y se leen una vez ahí mismo: así,
//! si están en espacio de memoria, quedan mapeadas antes de que las use una
//! interrupción.
//!
//! Los registros de estado se limpian escribiendo 1 en el bit; los de
//! habilitación se cambian con leer-modificar-escribir bajo `HABILITACION`.

use alloc::vec::Vec;

use comun::llamadas::Error;

use crate::acpi::fadt::{self, DireccionGenerica, Fadt};
use crate::cpu::registros;
use crate::sinc::{Candado, Una};

/// Bits de PM1 (estado y habilitación comparten posiciones; control aparte).
pub mod pm1 {
    pub const TMR: u16 = 1 << 0;
    pub const BM: u16 = 1 << 4;
    pub const GBL: u16 = 1 << 5;
    pub const BOTON_ENCENDIDO: u16 = 1 << 8;
    pub const BOTON_REPOSO: u16 = 1 << 9;
    pub const RTC: u16 = 1 << 10;
    /// En estado: despertar por PCI Express. En habilitación es
    /// `PCIEXP_WAKE_DIS` (1 = apagado) y se conserva como lo dejó el firmware.
    pub const PCIEXP_WAKE: u16 = 1 << 14;
    pub const WAK: u16 = 1 << 15;
    /// Todos los bits de estado definidos.
    pub const ESTADOS: u16 = TMR | BM | GBL | BOTON_ENCENDIDO | BOTON_REPOSO | RTC | PCIEXP_WAKE | WAK;
    /// Bits de habilitación que energía usa.
    pub const HABILITACIONES: u16 = TMR | GBL | BOTON_ENCENDIDO | BOTON_REPOSO | RTC;

    // Control.
    pub const SCI_EN: u16 = 1 << 0;
    pub const GBL_RLS: u16 = 1 << 2;
    pub const SLP_TYP_DESPLAZAMIENTO: u32 = 10;
    pub const SLP_TYP: u16 = 0b111 << 10;
    pub const SLP_EN: u16 = 1 << 13;
}

/// Hardware reducido: SLEEP_CONTROL (SLP_TYP en los bits 4:2, SLP_EN el 5)
/// y SLEEP_STATUS (WAK_STS el 7).
const HR_SLP_TYP_DESPLAZAMIENTO: u32 = 2;
const HR_SLP_EN: u64 = 1 << 5;
const HR_WAK_STS: u64 = 1 << 7;

/// Cuánto se espera a que el firmware entre en modo ACPI.
const ESPERA_MODO_ACPI_MS: u32 = 3000;

/// Estado y habilitación de un bloque PM1 (a o b).
struct BloquePm1 {
    estado: DireccionGenerica,
    habilitacion: DireccionGenerica,
}

/// Un byte de un bloque GPE: 8 eventos.
struct ByteGpe {
    /// Número de GPE del bit 0.
    primero: u32,
    estado: DireccionGenerica,
    habilitacion: DireccionGenerica,
}

struct Registros {
    fadt: &'static Fadt,
    pm1: Vec<BloquePm1>,
    gpe: Vec<ByteGpe>,
}

static REGISTROS: Una<Registros> = Una::new();
/// Protege los leer-modificar-escribir de los registros de habilitación.
static HABILITACION: Candado<()> = Candado::new(());

/// Estado y habilitación de un bloque PM1 de la FADT.
fn bloque_pm1(bloque: Option<&DireccionGenerica>, largo: u8, nombre: &str) -> Option<BloquePm1> {
    let bloque = bloque?;
    if largo < 4 || largo % 2 != 0 {
        crate::aviso!("energía: {} de la FADT tiene largo {}; se ignora", nombre, largo);
        return None;
    }
    let mitad = u64::from(largo / 2);
    let ancho = (mitad * 8).min(64) as u8;
    Some(BloquePm1 {
        estado: bloque.con_desplazamiento(0, ancho),
        habilitacion: bloque.con_desplazamiento(mitad, ancho),
    })
}

/// Agrega los bytes de un bloque GPE.
fn bytes_gpe(destino: &mut Vec<ByteGpe>, bloque: Option<&DireccionGenerica>, largo: u8, base: u32) -> Result<(), Error> {
    let Some(bloque) = bloque else {
        return Ok(());
    };
    let mitad = u64::from(largo / 2);
    destino.try_reserve(mitad as usize).map_err(|_| Error::SinMemoria)?;
    for i in 0..mitad {
        destino.push(ByteGpe {
            primero: base + (i as u32) * 8,
            estado: bloque.con_desplazamiento(i, 8),
            habilitacion: bloque.con_desplazamiento(mitad + i, 8),
        });
    }
    Ok(())
}

/// Arma los registros desde la FADT y los lee una vez (mapea los de memoria).
/// Una vez, en la CPU de arranque, con ACPI ya iniciado.
pub fn iniciar() -> Result<(), Error> {
    if REGISTROS.esta_iniciada() {
        return Ok(());
    }
    let fadt = fadt::fadt().ok_or(Error::NoEncontrado)?;
    let mut pm1 = Vec::new();
    pm1.try_reserve(2).map_err(|_| Error::SinMemoria)?;
    if let Some(a) = bloque_pm1(fadt.pm1a_evt_blk.as_ref(), fadt.pm1_evt_len, "PM1a_EVT") {
        pm1.push(a);
    }
    if let Some(b) = bloque_pm1(fadt.pm1b_evt_blk.as_ref(), fadt.pm1_evt_len, "PM1b_EVT") {
        pm1.push(b);
    }
    let mut gpe = Vec::new();
    bytes_gpe(&mut gpe, fadt.gpe0_blk.as_ref(), fadt.gpe0_blk_len, 0)?;
    bytes_gpe(&mut gpe, fadt.gpe1_blk.as_ref(), fadt.gpe1_blk_len, u32::from(fadt.gpe1_base))?;

    // Una lectura de cada uno: deja mapeados los de memoria y prueba que respondan.
    for (i, b) in pm1.iter().enumerate() {
        if let Err(e) = b.estado.leer().and_then(|_| b.habilitacion.leer()) {
            crate::error!("energía: no se pudo leer PM1{} ({:?})", if i == 0 { 'a' } else { 'b' }, e);
        }
    }
    for b in &gpe {
        if let Err(e) = b.estado.leer().and_then(|_| b.habilitacion.leer()) {
            crate::error!("energía: no se pudo leer el byte de GPE {}..{} ({:?})", b.primero, b.primero + 7, e);
        }
    }
    for registro in [&fadt.pm1a_cnt_blk, &fadt.pm1b_cnt_blk, &fadt.pm_tmr_blk].into_iter().flatten() {
        if let Err(e) = registro.leer() {
            crate::error!("energía: no se pudo leer el registro {:#x} de la FADT ({:?})", registro.direccion, e);
        }
    }
    crate::info!(
        "energía: PM1 con {} bloque(s), {} GPE, SCI en la línea {}, modo ACPI {}",
        pm1.len(),
        gpe.len() * 8,
        fadt.sci_int,
        if fadt.hw_reducido() { "de hardware reducido" } else if modo_acpi_de(fadt) { "activo" } else { "apagado" }
    );
    let _ = REGISTROS.iniciar(Registros { fadt, pm1, gpe });
    Ok(())
}

fn registros() -> Result<&'static Registros, Error> {
    REGISTROS.intentar_obtener().ok_or(Error::EstadoIncorrecto)
}

/// `true` si `iniciar` ya armó los registros.
pub fn listos() -> bool {
    REGISTROS.esta_iniciada()
}

// --- PM1 ---------------------------------------------------------------------------------

/// Estado de PM1 (a | b).
pub fn pm1_estado() -> Result<u16, Error> {
    let r = registros()?;
    let mut estado = 0u16;
    for b in &r.pm1 {
        estado |= b.estado.leer()? as u16;
    }
    Ok(estado)
}

/// Limpia los bits de estado `bits` de PM1 (escribe 1 en cada uno).
pub fn pm1_limpiar(bits: u16) -> Result<(), Error> {
    let r = registros()?;
    for b in &r.pm1 {
        b.estado.escribir(u64::from(bits & pm1::ESTADOS))?;
    }
    Ok(())
}

/// Habilitación de PM1 (la del bloque a; el b se escribe igual).
pub fn pm1_habilitacion() -> Result<u16, Error> {
    let r = registros()?;
    match r.pm1.first() {
        Some(b) => Ok(b.habilitacion.leer()? as u16),
        None => Ok(0),
    }
}

/// Deja habilitados en PM1 exactamente los eventos `bits` (de
/// `pm1::HABILITACIONES`), conservando `PCIEXP_WAKE_DIS` y lo reservado.
pub fn pm1_fijar_habilitacion(bits: u16) -> Result<(), Error> {
    let r = registros()?;
    let _guarda = HABILITACION.lock();
    for b in &r.pm1 {
        let actual = b.habilitacion.leer()? as u16;
        let nuevo = (actual & !pm1::HABILITACIONES) | (bits & pm1::HABILITACIONES);
        if nuevo != actual {
            b.habilitacion.escribir(u64::from(nuevo))?;
        }
    }
    Ok(())
}

/// `true` si hubo actividad de un aparato que domina el bus (BM_STS); lo
/// limpia. Lo usa el reposo antes de un estado C3.
pub fn actividad_bus_maestro() -> bool {
    match pm1_estado() {
        Ok(estado) if estado & pm1::BM != 0 => {
            let _ = pm1_limpiar(pm1::BM);
            true
        }
        _ => false,
    }
}

/// Lee el temporizador PM. Tras entrar a un estado C por puerto, la lectura
/// asegura que el procesador ya se detuvo antes de seguir (el chipset puede
/// tardar en detenerlo).
pub fn leer_temporizador_pm() {
    if let Ok(r) = registros()
        && let Some(temporizador) = r.fadt.pm_tmr_blk.as_ref()
    {
        let _ = temporizador.leer();
    }
}

fn modo_acpi_de(fadt: &Fadt) -> bool {
    if fadt.hw_reducido() {
        return true;
    }
    match fadt.pm1a_cnt_blk.as_ref() {
        Some(control) => control.leer().is_ok_and(|v| v as u16 & pm1::SCI_EN != 0),
        None => false,
    }
}

/// `true` si el sistema está en modo ACPI (SCI_EN puesto, o hardware reducido).
pub fn modo_acpi_activo() -> bool {
    registros().is_ok_and(|r| modo_acpi_de(r.fadt))
}

/// Pasa a modo ACPI si el firmware no lo dejó así: escribe `ACPI_ENABLE` en
/// `SMI_CMD` y espera hasta 3 s a que suba SCI_EN.
pub fn activar_modo_acpi() -> Result<(), Error> {
    let r = registros()?;
    let f = r.fadt;
    if modo_acpi_de(f) {
        return Ok(());
    }
    if f.smi_cmd == 0 || f.acpi_enable == 0 {
        crate::error!("energía: SCI_EN está apagado y la FADT no da SMI_CMD/ACPI_ENABLE para encenderlo");
        return Err(Error::NoSoportado);
    }
    let puerto = u16::try_from(f.smi_cmd).map_err(|_| Error::FueraDeRango)?;
    // SEGURIDAD: SMI_CMD es el puerto de órdenes que la FADT reserva para
    // esto, y ACPI_ENABLE es el valor que el firmware pide para pasar a modo ACPI.
    unsafe { registros::salida_puerto_8(puerto, f.acpi_enable) };
    for _ in 0..ESPERA_MODO_ACPI_MS {
        if modo_acpi_de(f) {
            crate::info!("energía: el firmware pasó a modo ACPI");
            return Ok(());
        }
        crate::reloj::esperar_ns(1_000_000);
    }
    crate::error!(
        "energía: el firmware no encendió SCI_EN en {} ms tras escribir {:#x} en el puerto {:#x}",
        ESPERA_MODO_ACPI_MS,
        f.acpi_enable,
        puerto
    );
    Err(Error::Hardware)
}

/// Limpia WAK_STS (de PM1 o, con hardware reducido, de SLEEP_STATUS).
pub fn limpiar_despertar() -> Result<(), Error> {
    let r = registros()?;
    if r.fadt.hw_reducido() {
        if let Some(estado) = r.fadt.sleep_status.as_ref() {
            estado.escribir(HR_WAK_STS)?;
        }
        return Ok(());
    }
    pm1_limpiar(pm1::WAK)
}

/// Entra al estado de reposo con `(SLP_TYPa, SLP_TYPb)`: limpia WAK_STS,
/// escribe el tipo con SLP_EN en 0 y después con SLP_EN en 1 (primero PM1a,
/// después PM1b). Con hardware reducido usa SLEEP_CONTROL. Si vuelve `Ok`,
/// la plataforma recibió la orden; quien llama decide cuánto esperar.
///
/// Se llama con las interrupciones apagadas y la caché ya vaciada.
pub fn escribir_reposo(tipo_a: u8, tipo_b: u8) -> Result<(), Error> {
    let r = registros()?;
    let f = r.fadt;
    if f.hw_reducido() {
        let control = f.sleep_control.as_ref().ok_or(Error::NoSoportado)?;
        if let Some(estado) = f.sleep_status.as_ref() {
            estado.escribir(HR_WAK_STS)?;
        }
        return control.escribir((u64::from(tipo_a & 0b111) << HR_SLP_TYP_DESPLAZAMIENTO) | HR_SLP_EN);
    }
    pm1_limpiar(pm1::WAK)?;
    let a = f.pm1a_cnt_blk.as_ref().ok_or(Error::NoSoportado)?;
    let controles = [(Some(a), tipo_a), (f.pm1b_cnt_blk.as_ref(), tipo_b)];
    let mut valores = [0u64; 2];
    for (i, (control, tipo)) in controles.iter().enumerate() {
        let Some(control) = control else { continue };
        // GBL_RLS es de solo escritura: nunca se vuelve a escribir en 1 aquí.
        let base = control.leer()? & !u64::from(pm1::SLP_TYP | pm1::SLP_EN | pm1::GBL_RLS);
        let valor = base | (u64::from(tipo & 0b111) << pm1::SLP_TYP_DESPLAZAMIENTO);
        control.escribir(valor)?;
        valores[i] = valor;
    }
    for (i, (control, _)) in controles.iter().enumerate() {
        if let Some(control) = control {
            control.escribir(valores[i] | u64::from(pm1::SLP_EN))?;
        }
    }
    Ok(())
}

// --- GPE ---------------------------------------------------------------------------------

/// Números de todos los GPE de los bloques de la FADT.
pub fn gpe_numeros() -> impl Iterator<Item = u32> {
    REGISTROS
        .intentar_obtener()
        .into_iter()
        .flat_map(|r| r.gpe.iter().flat_map(|b| b.primero..b.primero + 8))
}

fn byte_de(numero: u32) -> Result<(&'static ByteGpe, u8), Error> {
    let r = registros()?;
    r.gpe
        .iter()
        .find(|b| numero >= b.primero && numero < b.primero + 8)
        .map(|b| (b, 1u8 << (numero - b.primero)))
        .ok_or(Error::NoEncontrado)
}

/// Llama a `f` con cada GPE que tiene estado y habilitación en 1.
pub fn gpe_activos(mut f: impl FnMut(u32)) -> Result<(), Error> {
    let r = registros()?;
    for b in &r.gpe {
        let activos = (b.estado.leer()? & b.habilitacion.leer()?) as u8;
        let mut resto = activos;
        while resto != 0 {
            let bit = resto.trailing_zeros();
            resto &= resto - 1;
            f(b.primero + bit);
        }
    }
    Ok(())
}

/// Llama a `f` con cada GPE que tiene el estado en 1 (habilitado o no).
pub fn gpe_con_estado(mut f: impl FnMut(u32)) -> Result<(), Error> {
    let r = registros()?;
    for b in &r.gpe {
        let mut resto = b.estado.leer()? as u8;
        while resto != 0 {
            let bit = resto.trailing_zeros();
            resto &= resto - 1;
            f(b.primero + bit);
        }
    }
    Ok(())
}

/// Habilita o deshabilita el GPE `numero`.
pub fn gpe_habilitar(numero: u32, activo: bool) -> Result<(), Error> {
    let (b, mascara) = byte_de(numero)?;
    let _guarda = HABILITACION.lock();
    let actual = b.habilitacion.leer()? as u8;
    let nuevo = if activo { actual | mascara } else { actual & !mascara };
    if nuevo != actual {
        b.habilitacion.escribir(u64::from(nuevo))?;
    }
    Ok(())
}

/// Limpia el estado del GPE `numero`.
pub fn gpe_limpiar(numero: u32) -> Result<(), Error> {
    let (b, mascara) = byte_de(numero)?;
    b.estado.escribir(u64::from(mascara))
}

/// Deja habilitados exactamente los GPE para los que `habilitado` dice que sí.
pub fn gpe_fijar_todas(habilitado: impl Fn(u32) -> bool) -> Result<(), Error> {
    let r = registros()?;
    let _guarda = HABILITACION.lock();
    for b in &r.gpe {
        let mut valor = 0u8;
        for bit in 0..8 {
            if habilitado(b.primero + bit) {
                valor |= 1 << bit;
            }
        }
        b.habilitacion.escribir(u64::from(valor))?;
    }
    Ok(())
}

/// Limpia el estado de todos los GPE.
pub fn gpe_limpiar_todas() -> Result<(), Error> {
    let r = registros()?;
    for b in &r.gpe {
        b.estado.escribir(0xFF)?;
    }
    Ok(())
}

/// Copia la habilitación de cada byte de GPE en `destino` (lo vacía antes).
/// `destino` debe tener capacidad para todos los bytes: no se pide memoria.
pub fn gpe_guardar_habilitacion(destino: &mut Vec<u8>) -> Result<(), Error> {
    let r = registros()?;
    destino.clear();
    if destino.capacity() < r.gpe.len() {
        return Err(Error::BuferChico);
    }
    for b in &r.gpe {
        destino.push(b.habilitacion.leer()? as u8);
    }
    Ok(())
}

/// Vuelve a escribir la habilitación guardada por `gpe_guardar_habilitacion`.
pub fn gpe_restaurar_habilitacion(guardado: &[u8]) -> Result<(), Error> {
    let r = registros()?;
    let _guarda = HABILITACION.lock();
    for (b, valor) in r.gpe.iter().zip(guardado) {
        b.habilitacion.escribir(u64::from(*valor))?;
    }
    Ok(())
}

/// Cantidad de bytes de GPE (para reservar lo que pide `gpe_guardar_habilitacion`).
pub fn gpe_bytes() -> usize {
    REGISTROS.intentar_obtener().map_or(0, |r| r.gpe.len())
}
