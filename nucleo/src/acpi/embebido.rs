//! Controlador embebido (EC) de las portátiles (ACPI 6.5, capítulo 12):
//! batería, temperatura, teclas, tapa y ventilador pasan por él.
//!
//! # Quién lo usa
//! - El AML, por las regiones `EmbeddedControl`: cada acceso es una o varias
//!   transacciones sondeadas con plazo.
//! - Sus eventos: el GPE del EC (la SCI) dice que hay algo, el hilo
//!   «embebido» pregunta qué (`QR_EC`) y evalúa `_Qxx`.
//!
//! Toda transacción se hace con el intérprete AML tomado
//! (`aml::en_exclusiva`, o desde el propio AML), y con el candado global del
//! firmware si `_GLK` lo pide: nunca hay dos a la vez.
//!
//! # Cuándo está listo
//! Con una tabla ECDT, antes de los `_INI` (el firmware puede usarlo ahí). Sin
//! ella, cuando arranca `energia`, con lo que declara el aparato `PNP0C09`:
//! los puertos en `_CRS` (datos y después órdenes), el GPE en `_GPE`.
//!
//! # Si la interrupción no anda
//! Sin GPE utilizable, o si se activa miles de veces sin ningún evento
//! detrás, se deja apagado y el hilo pregunta cada `PERIODO_SONDEO_NS`. Un
//! acceso del AML que ve un evento pendiente también despierta al hilo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PLAZO_INFINITO};
use comun::recursos_acpi::recursos;

use super::aml::{self, AccesoRegion, ClaseErrorAml, ErrorAml, ManejadorRegion, Valor, espacios};
use super::espacios::pausar;
use super::fadt::DireccionGenerica;
use crate::sinc::{Candado, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Identificador del controlador embebido.
const HID_EC: &str = "PNP0C09";

// Registro de estado (lectura del puerto de órdenes).
const OBF: u8 = 1 << 0;
const IBF: u8 = 1 << 1;
const BURST: u8 = 1 << 4;
const SCI_EVT: u8 = 1 << 5;

// Órdenes.
const RD_EC: u8 = 0x80;
const WR_EC: u8 = 0x81;
const BE_EC: u8 = 0x82;
const BD_EC: u8 = 0x83;
const QR_EC: u8 = 0x84;
/// Lo que responde el EC al aceptar el modo de ráfaga.
const ACUSE_RAFAGA: u8 = 0x90;

/// Plazo de cada paso de una transacción y veces que se repite entera.
const PLAZO_PASO_NS: u64 = 500_000_000;
const INTENTOS: u32 = 3;
const PASO_CORTO_NS: u64 = 2_000;
const PASO_LARGO_NS: u64 = 100_000;
/// Hasta cuándo se gira antes de dormir entre lecturas del estado.
const GIRO_NS: u64 = 1_000_000;
/// Eventos que se sacan de una vez.
const MAX_EVENTOS: usize = 32;
const PERIODO_SONDEO_NS: i64 = 250_000_000;
/// Activaciones del GPE sin evento, en un segundo, que son una tormenta.
const TORMENTA: u32 = 2_000;
const VENTANA_TORMENTA_NS: i64 = 1_000_000_000;

struct Registros {
    ordenes: DireccionGenerica,
    datos: DireccionGenerica,
}

static REGISTROS: Una<Registros> = Una::new();
/// Ruta del aparato en el espacio de nombres.
static RUTA: Una<String> = Una::new();
/// GPE del EC (`SIN_GPE` si no tiene).
static GPE: AtomicU32 = AtomicU32::new(SIN_GPE);
const SIN_GPE: u32 = u32::MAX;
/// `_GLK`: el firmware también lo usa por su cuenta.
static CON_CANDADO: AtomicBool = AtomicBool::new(false);
static PENDIENTE: AtomicBool = AtomicBool::new(false);
static SONDEAR: AtomicBool = AtomicBool::new(false);
static SUSPENDIDO: AtomicBool = AtomicBool::new(false);
/// El hilo está sacando o atendiendo eventos.
static ATENDIENDO: AtomicBool = AtomicBool::new(false);
static TRABAJO: ColaEspera = ColaEspera::nueva();
/// Inicio de la ventana y activaciones vacías en ella.
static TORMENTAS: Candado<(i64, u32)> = Candado::new((0, 0));
static EVENTOS: AtomicU64 = AtomicU64::new(0);

/// `true` si ese puerto es del EC (no se entrega a programas).
pub fn usa_puerto(puerto: u32) -> bool {
    REGISTROS.intentar_obtener().is_some_and(|r| {
        [&r.ordenes, &r.datos]
            .iter()
            .any(|d| d.espacio == super::fadt::ESPACIO_PUERTOS && d.direccion == u64::from(puerto))
    })
}

/// `true` si hay un controlador embebido.
pub fn presente() -> bool {
    REGISTROS.esta_iniciada()
}

/// Ruta del aparato, si se conoce (lo atiende el núcleo: no se entrega).
pub fn ruta() -> Option<&'static str> {
    RUTA.intentar_obtener().map(String::as_str)
}

// --- Transacciones ------------------------------------------------------------------------
// Todas con el intérprete tomado (ver el módulo).

fn registros() -> Result<&'static Registros, Error> {
    REGISTROS.intentar_obtener().ok_or(Error::NoSoportado)
}

fn estado(r: &Registros) -> Result<u8, Error> {
    Ok(r.ordenes.leer()? as u8)
}

/// Espera a que los bits `mascara` del estado valgan `valor`.
fn esperar(r: &Registros, mascara: u8, valor: u8) -> Result<(), Error> {
    let inicio = crate::reloj::monotonico();
    loop {
        if estado(r)? & mascara == valor {
            return Ok(());
        }
        let pasado = crate::reloj::monotonico().saturating_sub(inicio).max(0) as u64;
        if pasado >= PLAZO_PASO_NS {
            return Err(Error::PlazoVencido);
        }
        if pasado < GIRO_NS {
            crate::reloj::esperar_ns(PASO_CORTO_NS);
        } else {
            pausar(PASO_LARGO_NS);
        }
    }
}

fn mandar_orden(r: &Registros, orden: u8) -> Result<(), Error> {
    esperar(r, IBF, 0)?;
    // Un byte que quedó de una transacción cortada se confundiría con la
    // respuesta de esta.
    if estado(r)? & OBF != 0 {
        let _ = r.datos.leer()?;
    }
    r.ordenes.escribir(u64::from(orden))
}

fn mandar_dato(r: &Registros, dato: u8) -> Result<(), Error> {
    esperar(r, IBF, 0)?;
    r.datos.escribir(u64::from(dato))
}

fn recibir(r: &Registros) -> Result<u8, Error> {
    esperar(r, OBF, OBF)?;
    Ok(r.datos.leer()? as u8)
}

fn leer_una(r: &Registros, direccion: u8) -> Result<u8, Error> {
    mandar_orden(r, RD_EC)?;
    mandar_dato(r, direccion)?;
    recibir(r)
}

fn escribir_una(r: &Registros, direccion: u8, valor: u8) -> Result<(), Error> {
    mandar_orden(r, WR_EC)?;
    mandar_dato(r, direccion)?;
    mandar_dato(r, valor)?;
    esperar(r, IBF, 0)
}

/// Repite una transacción que venció; el EC puede estar ocupado con lo suyo.
fn con_intentos<T>(mut f: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
    let mut resultado = f();
    for _ in 1..INTENTOS {
        if !matches!(resultado, Err(Error::PlazoVencido)) {
            break;
        }
        resultado = f();
    }
    resultado
}

/// Corre `f` en modo de ráfaga si el EC lo acepta: no se dedica a otra cosa
/// entre un byte y el siguiente. Si no lo acepta, corre igual.
fn en_rafaga<T>(r: &Registros, f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    let aceptada = mandar_orden(r, BE_EC).and_then(|()| recibir(r)).is_ok_and(|a| a == ACUSE_RAFAGA);
    let resultado = f();
    if aceptada && estado(r)? & BURST != 0 {
        mandar_orden(r, BD_EC)?;
        esperar(r, IBF, 0)?;
    }
    resultado
}

/// Si el EC tiene un evento, avisa al hilo. Se mira después de cada acceso.
fn mirar_evento(r: &Registros) {
    if !ATENDIENDO.load(Ordering::Acquire) && estado(r).is_ok_and(|e| e & SCI_EVT != 0) {
        PENDIENTE.store(true, Ordering::Release);
        TRABAJO.despertar_todos();
    }
}

// --- Región EmbeddedControl -----------------------------------------------------------------

struct Region;

impl Region {
    fn rango(acceso: &AccesoRegion<'_>) -> Result<(u8, u8), ErrorAml> {
        let bytes = (acceso.ancho_bits / 8).clamp(1, 8);
        match u8::try_from(acceso.direccion) {
            Ok(d) if d.checked_add(bytes - 1).is_some() => Ok((d, bytes)),
            _ => Err(ErrorAml::nuevo(
                ClaseErrorAml::FueraDeRango,
                format!("acceso de {} bytes en {:#x} del controlador embebido, que tiene 256", bytes, acceso.direccion),
            )),
        }
    }

    fn fallo(que: &str, direccion: u8, e: Error) -> ErrorAml {
        let clase = if e == Error::PlazoVencido { ClaseErrorAml::TiempoAgotado } else { ClaseErrorAml::Hardware };
        ErrorAml::nuevo(clase, format!("no se pudo {} {:#04x} del controlador embebido: {:?}", que, direccion, e))
    }
}

/// El candado global ya lo toma el campo si es `Lock`; si no lo es y `_GLK`
/// lo pide, lo tiene que declarar el firmware en sus campos.
impl ManejadorRegion for Region {
    fn leer(&mut self, acceso: &AccesoRegion<'_>) -> Result<u64, ErrorAml> {
        let (direccion, bytes) = Region::rango(acceso)?;
        let r = registros().map_err(|e| Region::fallo("leer", direccion, e))?;
        let todos = || -> Result<u64, Error> {
            let mut valor = 0u64;
            for i in 0..bytes {
                let byte = con_intentos(|| leer_una(r, direccion + i))?;
                valor |= u64::from(byte) << (8 * u32::from(i));
            }
            Ok(valor)
        };
        let resultado = if bytes > 1 { en_rafaga(r, todos) } else { todos() };
        mirar_evento(r);
        resultado.map_err(|e| Region::fallo("leer", direccion, e))
    }

    fn escribir(&mut self, acceso: &AccesoRegion<'_>, valor: u64) -> Result<(), ErrorAml> {
        let (direccion, bytes) = Region::rango(acceso)?;
        let r = registros().map_err(|e| Region::fallo("escribir", direccion, e))?;
        let todos = || -> Result<(), Error> {
            for i in 0..bytes {
                let byte = (valor >> (8 * u32::from(i))) as u8;
                con_intentos(|| escribir_una(r, direccion + i, byte))?;
            }
            Ok(())
        };
        let resultado = if bytes > 1 { en_rafaga(r, todos) } else { todos() };
        mirar_evento(r);
        resultado.map_err(|e| Region::fallo("escribir", direccion, e))
    }

    fn transferir(&mut self, _: &AccesoRegion<'_>, _: &mut Vec<u8>, _: bool) -> Result<(), ErrorAml> {
        Err(ErrorAml::nuevo(
            ClaseErrorAml::TipoInvalido,
            String::from("el controlador embebido no tiene transacciones de búfer"),
        ))
    }
}

// --- Acceso pedido desde fuera del AML -------------------------------------------------------

/// Una operación de `AcpiEc` (`operacion_ec`): toma el intérprete, y el candado
/// global si `_GLK` lo pide, como cualquier otra transacción. Devuelve el byte
/// que había.
pub fn operar(operacion: u32, direccion: u8, valor: u8, mascara: u8) -> Result<u8, Error> {
    use comun::aparatos_acpi::operacion_ec;
    let r = registros()?;
    if SUSPENDIDO.load(Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    let resultado = aml::en_exclusiva(CON_CANDADO.load(Ordering::Relaxed), || {
        let antes = match operacion {
            operacion_ec::ESCRIBIR => 0,
            operacion_ec::LEER | operacion_ec::CAMBIAR => con_intentos(|| leer_una(r, direccion))?,
            _ => return Err(Error::ArgumentoInvalido),
        };
        let nuevo = match operacion {
            operacion_ec::ESCRIBIR => Some(valor),
            operacion_ec::CAMBIAR => Some((antes & !mascara) | (valor & mascara)),
            _ => None,
        };
        if let Some(n) = nuevo {
            con_intentos(|| escribir_una(r, direccion, n))?;
        }
        Ok(antes)
    })
    .map_err(Error::from)?;
    mirar_evento(r);
    resultado
}

// --- Eventos ------------------------------------------------------------------------------

/// El GPE del EC se activó (interrupciones apagadas; ya está deshabilitado).
fn gpe_activo(_numero: u32, _dato: usize) {
    PENDIENTE.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Saca los códigos de los eventos pendientes.
fn sacar_eventos(codigos: &mut Vec<u8>) -> Result<(), Error> {
    let r = registros()?;
    aml::en_exclusiva(CON_CANDADO.load(Ordering::Relaxed), || -> Result<(), Error> {
        while codigos.len() < MAX_EVENTOS && estado(r)? & SCI_EVT != 0 {
            let codigo = con_intentos(|| {
                mandar_orden(r, QR_EC)?;
                recibir(r)
            })?;
            if codigo == 0 {
                break;
            }
            codigos.push(codigo);
        }
        Ok(())
    })
    .map_err(Error::from)?
}

/// Anota una activación sin evento. `true` si es una tormenta.
fn activacion_vacia() -> bool {
    let ahora = crate::reloj::monotonico();
    let mut t = TORMENTAS.lock();
    if ahora.saturating_sub(t.0) > VENTANA_TORMENTA_NS {
        *t = (ahora, 0);
    }
    t.1 = t.1.saturating_add(1);
    t.1 >= TORMENTA
}

fn rearmar(vacia: bool) {
    let gpe = GPE.load(Ordering::Relaxed);
    if gpe == SIN_GPE || SONDEAR.load(Ordering::Relaxed) {
        return;
    }
    if vacia && activacion_vacia() {
        SONDEAR.store(true, Ordering::Relaxed);
        crate::error!(
            "acpi: el GPE {} del controlador embebido se activa sin eventos ({} veces en un segundo); queda apagado y se le pregunta cada {} ms",
            gpe,
            TORMENTA,
            PERIODO_SONDEO_NS / 1_000_000
        );
        return;
    }
    if let Err(e) = crate::energia::rearmar_gpe(gpe) {
        SONDEAR.store(true, Ordering::Relaxed);
        crate::error!("acpi: no se pudo rearmar el GPE {} del controlador embebido ({:?}); se sondea", gpe, e);
    }
}

fn hilo(_dato: usize) {
    let mut codigos: Vec<u8> = Vec::with_capacity(MAX_EVENTOS);
    loop {
        let plazo = if SONDEAR.load(Ordering::Relaxed) {
            crate::reloj::monotonico().saturating_add(PERIODO_SONDEO_NS)
        } else {
            PLAZO_INFINITO
        };
        let _ = TRABAJO.esperar_mientras(
            || !PENDIENTE.load(Ordering::Acquire) || SUSPENDIDO.load(Ordering::Acquire),
            plazo,
            Interrumpible::No,
        );
        ATENDIENDO.store(true, Ordering::Release);
        if SUSPENDIDO.load(Ordering::Acquire) {
            // Lo pendiente se atiende al reanudar.
            ATENDIENDO.store(false, Ordering::Release);
            continue;
        }
        let avisado = PENDIENTE.swap(false, Ordering::AcqRel);
        codigos.clear();
        if let Err(e) = sacar_eventos(&mut codigos) {
            crate::error!("acpi: el controlador embebido no dijo qué evento tiene: {:?}", e);
        }
        rearmar(avisado && codigos.is_empty());
        // Un evento que llegó entre la última pregunta y el rearme no vuelve
        // a activar un GPE por flanco.
        if registros().and_then(estado).is_ok_and(|e| e & SCI_EVT != 0) && !codigos.is_empty() {
            PENDIENTE.store(true, Ordering::Release);
        }
        for codigo in &codigos {
            EVENTOS.fetch_add(1, Ordering::Relaxed);
            let Some(ruta) = ruta() else { break };
            let metodo = format!("_Q{:02X}", codigo);
            if !aml::existe_en(ruta, &metodo) {
                crate::depurar!("acpi: evento {:#04x} del controlador embebido sin método", codigo);
                continue;
            }
            if let Err(e) = aml::evaluar_valor_en(ruta, &metodo, &[], comun::aparatos_acpi::PLAZO_EVALUAR_MAXIMO_NS) {
                crate::error!("acpi: {}.{} falló: {}", ruta, metodo, e);
            }
        }
        if !codigos.is_empty() {
            crate::energia::revisar_notificaciones();
        }
        ATENDIENDO.store(false, Ordering::Release);
    }
}

/// Antes de dormir: no se empieza ningún evento más, y se espera (con plazo)
/// el que esté en curso.
pub fn suspender() {
    if !presente() {
        return;
    }
    SUSPENDIDO.store(true, Ordering::Release);
    let limite = crate::reloj::monotonico().saturating_add(PLAZO_PASO_NS as i64);
    while ATENDIENDO.load(Ordering::Acquire) && crate::reloj::monotonico() < limite {
        pausar(PASO_LARGO_NS);
    }
}

/// Al volver: se miran los eventos que hubo mientras dormía.
pub fn reanudar() {
    if !presente() {
        return;
    }
    SUSPENDIDO.store(false, Ordering::Release);
    PENDIENTE.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

// --- Inicio -------------------------------------------------------------------------------

/// Lo que dice la tabla ECDT, si hay: registros, GPE y ruta. Devuelve el
/// manejador de su espacio. Lo llama el intérprete antes de los `_INI`.
pub(super) fn desde_ecdt() -> Option<Box<dyn ManejadorRegion>> {
    let t = super::tabla(*b"ECDT", 0)?;
    let ordenes = t.get(36..48).and_then(DireccionGenerica::desde_bytes);
    let datos = t.get(48..60).and_then(DireccionGenerica::desde_bytes);
    let (Some(ordenes), Some(datos)) = (ordenes, datos) else {
        crate::error!("acpi: la tabla ECDT no trae los registros del controlador embebido; se ignora");
        return None;
    };
    if let Some(&gpe) = t.get(64) {
        GPE.store(u32::from(gpe), Ordering::Relaxed);
    }
    let resto = t.get(65..).unwrap_or(&[]);
    let fin = resto.iter().position(|&b| b == 0).unwrap_or(resto.len());
    match core::str::from_utf8(&resto[..fin]) {
        Ok(ruta) if ruta.len() > 1 => {
            let _ = RUTA.iniciar(String::from(ruta));
        }
        _ => crate::aviso!("acpi: la tabla ECDT no dice qué aparato es el controlador embebido"),
    }
    crate::info!(
        "acpi: controlador embebido de la ECDT: órdenes {:#x}, datos {:#x}, GPE {}",
        ordenes.direccion,
        datos.direccion,
        GPE.load(Ordering::Relaxed)
    );
    let _ = REGISTROS.iniciar(Registros { ordenes, datos });
    Some(Box::new(Region))
}

/// Los puertos de `_CRS`: datos primero, órdenes después.
fn registros_de(ruta: &str) -> Result<Registros, Error> {
    let crs = aml::evaluar_valor_en(ruta, "_CRS", &[], comun::aparatos_acpi::PLAZO_EVALUAR_NS)?;
    let plantilla = crs.como_bufer().ok_or(Error::FormatoInvalido)?;
    let mut puertos = recursos(plantilla).filter_map(Result::ok).filter_map(|r| r.puertos());
    let (Some((datos, _)), Some((ordenes, _))) = (puertos.next(), puertos.next()) else {
        return Err(Error::FormatoInvalido);
    };
    Ok(Registros {
        ordenes: DireccionGenerica::puertos(u64::from(ordenes), 8),
        datos: DireccionGenerica::puertos(u64::from(datos), 8),
    })
}

/// Termina de poner en marcha el EC: el aparato, su región si no hubo ECDT,
/// su GPE y el hilo de eventos. Con hilos y los GPE listos.
pub fn iniciar() {
    let encontrados = aml::aparatos_con_id(&[HID_EC]);
    let ruta_ec = match (ruta(), encontrados.first()) {
        (Some(r), _) if aml::ruta_aparato(r).is_ok() => String::from(r),
        (_, Some(r)) => r.clone(),
        _ if presente() => {
            crate::aviso!("acpi: hay ECDT pero ningún aparato {}: el controlador embebido queda sin eventos", HID_EC);
            return;
        }
        _ => return,
    };
    if encontrados.len() > 1 {
        crate::aviso!("acpi: hay {} controladores embebidos; se atiende {}", encontrados.len(), ruta_ec);
    }
    let _ = RUTA.iniciar(ruta_ec.clone());
    if !presente() {
        match registros_de(&ruta_ec) {
            Ok(r) => {
                crate::info!(
                    "acpi: controlador embebido {}: órdenes {:#x}, datos {:#x}",
                    ruta_ec,
                    r.ordenes.direccion,
                    r.datos.direccion
                );
                let _ = REGISTROS.iniciar(r);
            }
            Err(e) => {
                crate::error!("acpi: el _CRS de {} no da sus puertos ({:?}); no se atiende", ruta_ec, e);
                return;
            }
        }
        if let Err(e) = aml::instalar_manejador(espacios::CONTROLADOR_EMBEBIDO, Box::new(Region)) {
            crate::error!("acpi: no se pudo atender el espacio EmbeddedControl: {}", e);
            return;
        }
    }
    let evaluar = |nombre: &str| {
        aml::existe_en(&ruta_ec, nombre)
            .then(|| aml::evaluar_valor_en(&ruta_ec, nombre, &[], comun::aparatos_acpi::PLAZO_EVALUAR_NS).ok())
            .flatten()
    };
    CON_CANDADO.store(matches!(evaluar("_GLK"), Some(Valor::Entero(v)) if v != 0), Ordering::Relaxed);
    match evaluar("_GPE") {
        Some(Valor::Entero(n)) => GPE.store(u32::try_from(n).unwrap_or(SIN_GPE), Ordering::Relaxed),
        Some(otro) => {
            crate::aviso!("acpi: {}._GPE es de un bloque GPE propio ({}); se sondea", ruta_ec, otro);
            GPE.store(SIN_GPE, Ordering::Relaxed);
        }
        None => {}
    }
    if let Err(e) = crate::tareas::hilo_del_nucleo("embebido", hilo, 0) {
        crate::error!("acpi: el controlador embebido queda sin eventos: no hay hilo ({:?})", e);
        return;
    }
    let gpe = GPE.load(Ordering::Relaxed);
    let reclamado = if gpe == SIN_GPE { Err(Error::NoEncontrado) } else { crate::energia::reclamar_gpe(gpe, gpe_activo, 0) };
    if let Err(e) = reclamado {
        SONDEAR.store(true, Ordering::Relaxed);
        crate::aviso!(
            "acpi: el controlador embebido no tiene GPE utilizable ({:?}); se le pregunta cada {} ms",
            e,
            PERIODO_SONDEO_NS / 1_000_000
        );
    }
    // Lo que haya quedado pendiente del arranque.
    PENDIENTE.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Eventos atendidos desde el arranque.
pub fn eventos_atendidos() -> u64 {
    EVENTOS.load(Ordering::Relaxed)
}
