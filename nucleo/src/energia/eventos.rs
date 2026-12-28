//! Eventos de ACPI: la interrupción SCI, los eventos fijos (botón de
//! encendido, botón de reposo, alarma del reloj), los eventos de propósito
//! general (GPE) con sus métodos `_Lxx`/`_Exx`, las notificaciones del AML y
//! la entrega a los programas.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), secciones 6 y 8.
//!
//! # Camino de un evento
//! 1. La SCI llega a la CPU de arranque (línea de la FADT, por nivel y activa
//!    en bajo salvo sobrescritura de la MADT). El manejador, con las
//!    interrupciones apagadas, no ejecuta AML: limpia los eventos fijos y los
//!    anota; cada GPE activo se deshabilita (si es por flanco, además se
//!    limpia su estado) y se anota. Un GPE reclamado por una pieza del núcleo
//!    se deshabilita y se le pasa a su dueña.
//! 2. El hilo del núcleo «energia» atiende lo anotado: evalúa `\_GPE._Lxx` o
//!    `\_GPE._Exx`; si es por nivel limpia el estado después; y vuelve a
//!    habilitar el GPE. Después saca las notificaciones del AML.
//! 3. Lo que es de los programas se entrega: cada proceso suscrito
//!    (`EnergiaEventosObtener`) tiene un evento con la señal `ENERGIA` y una
//!    máscara de pendientes que lee y limpia con `EnergiaEventos`.
//!
//! El botón de encendido no apaga por sí solo: es del usuario (D-029). Si
//! ningún programa lo escucha (ninguna suscripción viva con su manija
//! abierta), se apaga en orden.
//!
//! # GPE de despertar
//! Los GPE nombrados en un `_PRW` son de despertar y no se habilitan en
//! marcha, salvo los de botones y tapa (PNP0C0C, PNP0C0E, PNP0C0D), que
//! también avisan en marcha. Para S3 se habilitan solo los de esos aparatos
//! cuyo `_PRW` permite despertar desde S3, más el botón de encendido fijo y,
//! si se pidió, la alarma del reloj. A esos se suman los que arme el
//! controlador de cada aparato (`armar_despertador`), que además se habilitan
//! en marcha si tienen método.
//!
//! Un GPE sin método que un `_PRW` nombra es implícito: su atención es
//! `Notify(aparato, 2)`.
//!
//! # Tormentas
//! Un GPE que se atiende `TORMENTA_GPE` veces en un segundo queda apagado
//! hasta que pase `PAUSA_TORMENTA_NS`: no acapara el hilo.
//!
//! # Hardware reducido
//! Sin PM1, GPE ni SCI: los eventos llegan por los aparatos ACPI0013
//! (`generador`) y por los pines de `_AEI` (`aparatos::acpi::gpio`).

use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PLAZO_INFINITO, Paquete, evento_energia, senales};

use super::registros_acpi::{self, pm1};
use super::reposo_activo::{self, Causa};
use crate::acpi::aml::{self, TipoObjeto, Valor};
use crate::acpi::fadt::{self, BANDERA_SIN_BOTON_ENCENDIDO, BANDERA_SIN_BOTON_SUSPENSION};
use crate::acpi::{Disparo, Polaridad};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu;
use crate::objetos::{Evento, Objeto, Puerto};
use crate::sinc::{Candado, Una};
use crate::tareas::Proceso;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// El sistema va a suspender (ver `comun::llamadas::evento_energia`).
pub const EVENTO_SUSPENDIENDO: u32 = comun::llamadas::evento_energia::SUSPENDIENDO;
/// Tipo de paquete de una notificación del AML (ver `comun::llamadas::paquete`).
pub const PAQUETE_NOTIFICACION_ACPI: u32 = comun::llamadas::paquete::NOTIFICACION_ACPI;

/// Cuánto se espera la conformidad de los programas antes de suspender.
pub const PLAZO_CONFORMIDAD_NS: i64 = 5_000_000_000;

const MAX_GPE: usize = 256;
const PALABRAS_GPE: usize = MAX_GPE / 64;

/// Notificación de «cambió el estado» de botones y tapa.
const NOTIFICACION_ESTADO: u8 = 0x80;

/// `_HID` comprimidos (EISA) de los botones y la tapa.
const HID_BOTON_ENCENDIDO: u64 = 0x0C0C_D041;
const HID_BOTON_REPOSO: u64 = 0x0E0C_D041;
const HID_TAPA: u64 = 0x0D0C_D041;

// Clase de cada GPE.
const GPE_SIN_METODO: u8 = 0;
const GPE_NIVEL: u8 = 1;
const GPE_FLANCO: u8 = 2;

static CLASE_GPE: [AtomicU32; MAX_GPE] = [const { AtomicU32::new(GPE_SIN_METODO as u32) }; MAX_GPE];
/// GPE que deben quedar habilitados en marcha.
static EN_MARCHA: [AtomicU64; PALABRAS_GPE] = [const { AtomicU64::new(0) }; PALABRAS_GPE];
/// GPE anotados por la SCI y no atendidos todavía.
static PENDIENTES_GPE: [AtomicU64; PALABRAS_GPE] = [const { AtomicU64::new(0) }; PALABRAS_GPE];
/// Eventos fijos anotados (bits de PM1).
static PENDIENTES_FIJOS: AtomicU32 = AtomicU32::new(0);
/// Hay notificaciones del AML por sacar.
static REVISAR_NOTIFICACIONES: AtomicBool = AtomicBool::new(false);
/// Eventos fijos habilitados en marcha.
static PM1_EN_MARCHA: AtomicU32 = AtomicU32::new(0);
/// Interrupciones SCI atendidas.
static SCI_ATENDIDAS: AtomicU64 = AtomicU64::new(0);

/// Atenciones de un GPE en un segundo que son una tormenta.
const TORMENTA_GPE: u32 = 1_000;
const VENTANA_TORMENTA_NS: i64 = 1_000_000_000;
const PAUSA_TORMENTA_NS: i64 = 1_000_000_000;
/// Por GPE: inicio de la ventana y atenciones en ella. Solo del hilo «energia».
static ATENCIONES: Candado<[(i64, u32); MAX_GPE]> = Candado::new([(0, 0); MAX_GPE]);
/// GPE apagados por tormenta, y cuándo se vuelven a habilitar.
static APLAZADOS: [AtomicU64; PALABRAS_GPE] = [const { AtomicU64::new(0) }; PALABRAS_GPE];
static FIN_APLAZADOS: AtomicI64 = AtomicI64::new(0);

/// Notificación de «el aparato pide que lo despierten».
const NOTIFICACION_DESPERTAR: u8 = 0x02;

/// Cola donde duerme el hilo «energia».
static TRABAJO: ColaEspera = ColaEspera::nueva();

fn bit(tabla: &[AtomicU64; PALABRAS_GPE], n: u32) -> bool {
    tabla[(n / 64) as usize].load(Ordering::Acquire) & (1 << (n % 64)) != 0
}

fn poner(tabla: &[AtomicU64; PALABRAS_GPE], n: u32, valor: bool) {
    let palabra = &tabla[(n / 64) as usize];
    if valor {
        palabra.fetch_or(1 << (n % 64), Ordering::AcqRel);
    } else {
        palabra.fetch_and(!(1 << (n % 64)), Ordering::AcqRel);
    }
}

// --- GPE reclamados por otras piezas ------------------------------------------------------

#[derive(Clone, Copy)]
struct Dueno {
    funcion: fn(u32, usize),
    dato: usize,
}

static DUENOS: Candado<[Option<Dueno>; MAX_GPE]> = Candado::new([None; MAX_GPE]);

/// Reclama el GPE `numero` para una pieza del núcleo (por ejemplo, el
/// controlador embebido). Desde entonces la SCI no evalúa su método: cuando
/// se activa, lo deshabilita y llama a `funcion(numero, dato)` con las
/// interrupciones apagadas. La dueña, cuando terminó, llama a `rearmar_gpe`.
pub fn reclamar_gpe(numero: u32, funcion: fn(u32, usize), dato: usize) -> Result<(), Error> {
    if numero as usize >= MAX_GPE || !registros_acpi::gpe_numeros().any(|n| n == numero) {
        return Err(Error::NoEncontrado);
    }
    {
        let mut duenos = DUENOS.lock();
        let lugar = &mut duenos[numero as usize];
        if lugar.is_some() {
            return Err(Error::Ocupado);
        }
        *lugar = Some(Dueno { funcion, dato });
    }
    poner(&EN_MARCHA, numero, true);
    registros_acpi::gpe_limpiar(numero)?;
    registros_acpi::gpe_habilitar(numero, true)
}

/// Limpia el estado del GPE reclamado `numero` y lo vuelve a habilitar.
pub fn rearmar_gpe(numero: u32) -> Result<(), Error> {
    if numero as usize >= MAX_GPE || DUENOS.lock()[numero as usize].is_none() {
        return Err(Error::EstadoIncorrecto);
    }
    registros_acpi::gpe_limpiar(numero)?;
    registros_acpi::gpe_habilitar(numero, true)
}

/// Suelta un GPE reclamado: vuelve a atenderlo su método, si tiene.
pub fn soltar_gpe(numero: u32) -> Result<(), Error> {
    if numero as usize >= MAX_GPE {
        return Err(Error::NoEncontrado);
    }
    registros_acpi::gpe_habilitar(numero, false)?;
    if DUENOS.lock()[numero as usize].take().is_none() {
        return Err(Error::EstadoIncorrecto);
    }
    let con_metodo = CLASE_GPE[numero as usize].load(Ordering::Relaxed) != u32::from(GPE_SIN_METODO);
    let despertar = DESPERTADORES.intentar_obtener().is_some_and(|d| d.iter().any(|x| x.gpe == numero && !x.boton));
    let en_marcha = con_metodo && !despertar;
    poner(&EN_MARCHA, numero, en_marcha);
    registros_acpi::gpe_limpiar(numero)?;
    if en_marcha {
        registros_acpi::gpe_habilitar(numero, true)?;
    }
    Ok(())
}

// --- SCI --------------------------------------------------------------------------------

/// Manejador de la SCI (interrupciones apagadas; no ejecuta AML).
fn atender_sci(_marco: &mut MarcoInterrupcion, _dato: usize) {
    SCI_ATENDIDAS.fetch_add(1, Ordering::Relaxed);
    let mut hubo = false;
    if let (Ok(estado), Ok(habilitados)) = (registros_acpi::pm1_estado(), registros_acpi::pm1_habilitacion()) {
        let activos = estado & habilitados & pm1::HABILITACIONES;
        if activos != 0 {
            let _ = registros_acpi::pm1_limpiar(activos);
            PENDIENTES_FIJOS.fetch_or(u32::from(activos), Ordering::AcqRel);
            hubo = true;
        }
    }
    let _ = registros_acpi::gpe_activos(|n| {
        let _ = registros_acpi::gpe_habilitar(n, false);
        if n as usize >= MAX_GPE {
            let _ = registros_acpi::gpe_limpiar(n);
            return;
        }
        // El candado se suelta antes de llamar a la dueña.
        let dueno = DUENOS.lock()[n as usize];
        match dueno {
            Some(d) => (d.funcion)(n, d.dato),
            None => {
                if CLASE_GPE[n as usize].load(Ordering::Relaxed) != u32::from(GPE_NIVEL) {
                    let _ = registros_acpi::gpe_limpiar(n);
                }
                poner(&PENDIENTES_GPE, n, true);
                hubo = true;
            }
        }
    });
    if hubo {
        TRABAJO.despertar_todos();
    }
}

/// GSI, disparo y polaridad de la SCI: la línea de la FADT, por nivel y
/// activa en bajo, salvo que la MADT la sobrescriba.
fn linea_sci(irq: u16) -> (u32, Disparo, Polaridad) {
    for s in crate::acpi::madt::sobrescrituras() {
        if s.bus == 0 && u16::from(s.irq_origen) == irq {
            let disparo = match s.disparo {
                Disparo::Defecto => Disparo::Nivel,
                otro => otro,
            };
            let polaridad = match s.polaridad {
                Polaridad::Defecto => Polaridad::Baja,
                otra => otra,
            };
            return (s.gsi, disparo, polaridad);
        }
    }
    (u32::from(irq), Disparo::Nivel, Polaridad::Baja)
}

fn instalar_sci() -> Result<(), Error> {
    let f = fadt::fadt().ok_or(Error::NoEncontrado)?;
    let (gsi, disparo, polaridad) = linea_sci(f.sci_int);
    let destino = percpu::de(0).ok_or(Error::EstadoIncorrecto)?.id_apic();
    let vector = crate::cpu::idt::reservar_vector()?;
    crate::cpu::idt::registrar(vector, atender_sci, 0)?;
    crate::cpu::ioapic::enrutar(gsi, vector, destino, disparo, polaridad)?;
    crate::cpu::ioapic::desenmascarar(gsi)?;
    crate::info!("energía: SCI en la línea {} (GSI {}, {:?}, {:?}), vector {:#x}", f.sci_int, gsi, disparo, polaridad, vector);
    Ok(())
}

// --- Aparatos que despiertan ---------------------------------------------------------------

/// Un aparato con `_PRW` sobre un GPE de los bloques de la FADT.
struct Despertador {
    /// Ruta del aparato (sin `._PRW`).
    ruta: String,
    gpe: u32,
    /// Estado de reposo más hondo desde el que puede despertar.
    mas_hondo: u8,
    /// Botón o tapa: despierta de S3 y avisa en marcha.
    boton: bool,
}

static DESPERTADORES: Una<Vec<Despertador>> = Una::new();
/// Los que armó el controlador de su aparato (`armar_despertador`).
static ARMADOS: Candado<Vec<Despertador>> = Candado::new(Vec::new());
/// Habilitación de los GPE en marcha, guardada al suspender (sin pedir memoria).
static GUARDADO_GPE: Candado<Vec<u8>> = Candado::new(Vec::new());

/// El aparato `ruta` puede despertar al sistema con el GPE `gpe` desde
/// `mas_hondo`. Su `_DSW` y sus recursos ya los preparó quien llama.
pub fn armar_despertador(ruta: &str, gpe: u32, mas_hondo: u8) -> Result<(), Error> {
    if gpe as usize >= MAX_GPE || !registros_acpi::gpe_numeros().any(|n| n == gpe) {
        return Err(Error::NoEncontrado);
    }
    let nuevo = Despertador { ruta: String::from(ruta), gpe, mas_hondo, boton: false };
    {
        let mut armados = ARMADOS.lock();
        if armados.iter().any(|d| d.ruta == ruta) {
            return Ok(());
        }
        armados.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        armados.push(nuevo);
    }
    if CLASE_GPE[gpe as usize].load(Ordering::Relaxed) != u32::from(GPE_SIN_METODO) && !bit(&EN_MARCHA, gpe) {
        poner(&EN_MARCHA, gpe, true);
        registros_acpi::gpe_limpiar(gpe)?;
        registros_acpi::gpe_habilitar(gpe, true)?;
    }
    Ok(())
}

/// El estado de reposo más hondo desde el que despierta `ruta`, si está armado
/// con `armar_despertador`.
pub fn alcance_despertador(ruta: &str) -> Option<u8> {
    ARMADOS.lock().iter().find(|d| d.ruta == ruta).map(|d| d.mas_hondo)
}

/// Deshace `armar_despertador`.
pub fn desarmar_despertador(ruta: &str) {
    let (quitado, otro) = {
        let mut armados = ARMADOS.lock();
        let Some(i) = armados.iter().position(|d| d.ruta == ruta) else { return };
        let quitado = armados.swap_remove(i);
        let otro = armados.iter().any(|d| d.gpe == quitado.gpe);
        (quitado, otro)
    };
    let n = quitado.gpe;
    let lista = DESPERTADORES.intentar_obtener();
    let solo_de_despertar = lista.is_some_and(|l| {
        l.iter().any(|d| d.gpe == n && !d.boton) && !l.iter().any(|d| d.gpe == n && d.boton)
    });
    if !otro && solo_de_despertar && DUENOS.lock()[n as usize].is_none() {
        poner(&EN_MARCHA, n, false);
        if let Err(e) = registros_acpi::gpe_habilitar(n, false) {
            crate::error!("energía: no se pudo deshabilitar el GPE {}: {:?}", n, e);
        }
    }
}

/// Qué es el aparato de `ruta`, por su `_HID`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clase {
    BotonEncendido,
    BotonReposo,
    Tapa,
    Otro,
}

fn clase_de(ruta: &str) -> Clase {
    let hid = match aml::evaluar(&format!("{}._HID", ruta), &[]) {
        Ok(v) => v,
        Err(_) => return Clase::Otro,
    };
    match hid {
        Valor::Entero(HID_BOTON_ENCENDIDO) => Clase::BotonEncendido,
        Valor::Entero(HID_BOTON_REPOSO) => Clase::BotonReposo,
        Valor::Entero(HID_TAPA) => Clase::Tapa,
        Valor::Cadena(ref c) if c == "PNP0C0C" => Clase::BotonEncendido,
        Valor::Cadena(ref c) if c == "PNP0C0E" => Clase::BotonReposo,
        Valor::Cadena(ref c) if c == "PNP0C0D" => Clase::Tapa,
        _ => Clase::Otro,
    }
}

/// Lee un `_PRW`: (GPE, estado más hondo). `None` si el GPE es de un bloque
/// GPE propio (no de la FADT) o el paquete no tiene la forma esperada.
fn leer_prw(ruta_prw: &str) -> Option<(u32, u8)> {
    let valor = match aml::evaluar(ruta_prw, &[]) {
        Ok(v) => v,
        Err(e) => {
            crate::aviso!("energía: no se pudo evaluar {}: {}", ruta_prw, e);
            return None;
        }
    };
    let paquete = valor.como_paquete()?;
    let gpe = match paquete.first()? {
        Valor::Entero(n) => u32::try_from(*n).ok()?,
        _ => {
            crate::aviso!("energía: {} usa un bloque GPE propio; no se atiende", ruta_prw);
            return None;
        }
    };
    let mas_hondo = paquete.get(1)?.como_entero()? as u8;
    Some((gpe, mas_hondo))
}

/// Recorre el espacio de nombres: métodos de GPE y aparatos con `_PRW`.
fn descubrir() -> Vec<Despertador> {
    let mut metodos: Vec<(u32, u8)> = Vec::new();
    let mut prw: Vec<String> = Vec::new();
    aml::recorrer(|ruta, tipo| {
        if tipo == TipoObjeto::Metodo
            && let Some(nombre) = ruta.strip_prefix("\\_GPE._")
            && nombre.len() == 3
        {
            let clase = match nombre.as_bytes()[0] {
                b'L' => GPE_NIVEL,
                b'E' => GPE_FLANCO,
                _ => return,
            };
            if let Ok(n) = u32::from_str_radix(&nombre[1..], 16) {
                metodos.push((n, clase));
            }
        } else if let Some(dispositivo) = ruta.strip_suffix("._PRW") {
            prw.push(String::from(dispositivo));
        }
    });
    for (n, clase) in metodos {
        if (n as usize) < MAX_GPE {
            CLASE_GPE[n as usize].store(u32::from(clase), Ordering::Relaxed);
        }
    }
    let mut despertadores = Vec::new();
    for ruta in prw {
        let Some((gpe, mas_hondo)) = leer_prw(&format!("{}._PRW", ruta)) else { continue };
        let boton = clase_de(&ruta) != Clase::Otro;
        despertadores.push(Despertador { ruta, gpe, mas_hondo, boton });
    }
    despertadores
}

/// Evalúa `_DSW` (o `_PSW` si no hay) de los aparatos que despiertan desde
/// `estado`: los arma (`activo`) o los desarma. Contexto de hilo.
pub fn armar_despertadores(estado: u8, activo: bool) {
    let Some(lista) = DESPERTADORES.intentar_obtener() else { return };
    for d in lista.iter().filter(|d| d.boton && d.mas_hondo >= estado) {
        let dsw = format!("{}._DSW", d.ruta);
        let resultado = if aml::existe(&dsw) {
            let args = [Valor::Entero(u64::from(activo)), Valor::Entero(if activo { u64::from(estado) } else { 0 }), Valor::Entero(0)];
            aml::evaluar(&dsw, &args).map(|_| ())
        } else {
            let psw = format!("{}._PSW", d.ruta);
            if aml::existe(&psw) {
                aml::evaluar(&psw, &[Valor::Entero(u64::from(activo))]).map(|_| ())
            } else {
                Ok(())
            }
        };
        if let Err(e) = resultado {
            crate::aviso!("energía: no se pudo {} el despertar de {}: {}", if activo { "armar" } else { "desarmar" }, d.ruta, e);
        }
    }
}

/// `true` si el GPE `n` despierta desde `estado`.
fn despierta(n: u32, estado: u8) -> bool {
    let sirve = |d: &Despertador| d.gpe == n && d.mas_hondo >= estado;
    DESPERTADORES.intentar_obtener().is_some_and(|l| l.iter().any(|d| d.boton && sirve(d))) || ARMADOS.lock().iter().any(sirve)
}

/// Para el reposo activo (S0 de baja energía): quedan habilitados los GPE
/// que despiertan, los que atiende una pieza del núcleo (el controlador
/// embebido sigue dando sus eventos), los dos botones fijos y, con `alarma`,
/// el reloj. Se sale con `volver_a_marcha`.
pub fn habilitar_reposo_activo(alarma: bool) -> Result<(), Error> {
    crate::cpu::registros::sin_interrupciones(|| {
        {
            let mut guardado = GUARDADO_GPE.lock();
            registros_acpi::gpe_guardar_habilitacion(&mut guardado)?;
        }
        registros_acpi::gpe_fijar_todas(|n| {
            (n as usize) < MAX_GPE && (despierta(n, 0) || DUENOS.lock()[n as usize].is_some() && bit(&EN_MARCHA, n))
        })?;
        let fijos = PM1_EN_MARCHA.load(Ordering::Relaxed) as u16 | if alarma { pm1::RTC } else { 0 };
        registros_acpi::pm1_limpiar(pm1::RTC)?;
        registros_acpi::pm1_fijar_habilitacion(fijos)
    })
}

/// Deja habilitado solo lo que despierta de `estado` (GPE de botones y
/// tapa, botón de encendido fijo y, con `alarma`, el reloj) y limpia todos
/// los estados. Guarda la habilitación en marcha. Interrupciones apagadas.
pub fn habilitar_solo_despertar(estado: u8, alarma: bool) -> Result<(), Error> {
    {
        let mut guardado = GUARDADO_GPE.lock();
        registros_acpi::gpe_guardar_habilitacion(&mut guardado)?;
    }
    registros_acpi::gpe_fijar_todas(|n| despierta(n, estado))?;
    registros_acpi::gpe_limpiar_todas()?;
    let mut pm1_despertar = 0u16;
    if let Some(f) = fadt::fadt()
        && f.banderas & BANDERA_SIN_BOTON_ENCENDIDO == 0
    {
        pm1_despertar |= pm1::BOTON_ENCENDIDO;
    }
    if alarma {
        pm1_despertar |= pm1::RTC;
    }
    registros_acpi::pm1_fijar_habilitacion(pm1_despertar)?;
    registros_acpi::pm1_limpiar(pm1::ESTADOS & !pm1::WAK)
}

/// Vuelve a la habilitación en marcha (la guardada) tras despertar o tras
/// cancelar. Devuelve el estado de PM1 que encontró (la causa del
/// despertar) y lo limpia. Interrupciones apagadas.
pub fn volver_a_marcha() -> Result<u16, Error> {
    let estado = registros_acpi::pm1_estado()?;
    registros_acpi::pm1_limpiar(pm1::ESTADOS & !pm1::WAK)?;
    {
        let guardado = GUARDADO_GPE.lock();
        registros_acpi::gpe_restaurar_habilitacion(&guardado)?;
    }
    registros_acpi::pm1_fijar_habilitacion(PM1_EN_MARCHA.load(Ordering::Relaxed) as u16)?;
    Ok(estado)
}

// --- Suscripciones de los programas ---------------------------------------------------------

struct Suscripcion {
    proceso: Weak<Proceso>,
    id_proceso: u64,
    evento: Arc<Evento>,
    pendientes: AtomicU32,
    /// Generación de suspensión avisada (0 = ninguna).
    avisada: AtomicU64,
    /// Generación de suspensión confirmada.
    confirmada: AtomicU64,
}

impl Suscripcion {
    /// Hay un proceso vivo que puede oír el evento.
    fn escucha(&self) -> bool {
        self.proceso.upgrade().is_some_and(|p| !p.esta_terminado()) && self.evento.senales().manijas_abiertas() > 0
    }

    fn entregar(&self, bits: u32) {
        self.pendientes.fetch_or(bits, Ordering::AcqRel);
        self.evento.senales().activar(senales::ENERGIA);
    }
}

static SUSCRIPCIONES: Candado<Vec<Arc<Suscripcion>>> = Candado::new(Vec::new());
/// Cola donde espera quien suspende la conformidad de los programas.
static CONFORMIDAD: ColaEspera = ColaEspera::nueva();

/// Quita las suscripciones de procesos que ya no existen. Las quitadas se
/// sueltan fuera del candado.
fn podar() {
    let mut quitadas = Vec::new();
    {
        let mut lista = SUSCRIPCIONES.lock();
        let mut i = 0;
        while i < lista.len() {
            if lista[i].proceso.strong_count() == 0 || lista[i].proceso.upgrade().is_some_and(|p| p.esta_terminado()) {
                if quitadas.try_reserve(1).is_err() {
                    break;
                }
                quitadas.push(lista.swap_remove(i));
            } else {
                i += 1;
            }
        }
    }
    drop(quitadas);
}

/// El evento de energía del proceso actual (lo crea la primera vez).
pub fn suscribir() -> Result<Arc<Evento>, Error> {
    let proceso = crate::tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    podar();
    let id = proceso.id();
    if let Some(s) = SUSCRIPCIONES.lock().iter().find(|s| s.id_proceso == id) {
        return Ok(s.evento.clone());
    }
    let nueva = Arc::new(Suscripcion {
        proceso: Arc::downgrade(&proceso),
        id_proceso: id,
        evento: Evento::nuevo(),
        pendientes: AtomicU32::new(0),
        avisada: AtomicU64::new(0),
        confirmada: AtomicU64::new(0),
    });
    let mut lista = SUSCRIPCIONES.lock();
    if let Some(s) = lista.iter().find(|s| s.id_proceso == id) {
        return Ok(s.evento.clone());
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    let evento = nueva.evento.clone();
    lista.push(nueva);
    Ok(evento)
}

/// Lee y limpia los eventos pendientes del proceso actual. Si tenía avisada
/// una suspensión y ya la había leído, esta lectura es su conformidad.
pub fn leer_eventos() -> Result<u32, Error> {
    let proceso = crate::tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    let id = proceso.id();
    let suscripcion = SUSCRIPCIONES.lock().iter().find(|s| s.id_proceso == id).cloned().ok_or(Error::NoEncontrado)?;
    suscripcion.evento.senales().limpiar(senales::ENERGIA);
    let mascara = suscripcion.pendientes.swap(0, Ordering::AcqRel);
    let avisada = suscripcion.avisada.load(Ordering::Acquire);
    if avisada != 0 && mascara & EVENTO_SUSPENDIENDO == 0 && suscripcion.confirmada.load(Ordering::Acquire) != avisada {
        suscripcion.confirmada.store(avisada, Ordering::Release);
        CONFORMIDAD.despertar_todos();
    }
    Ok(mascara)
}

/// Los procesos vivos que escuchan los eventos de energía (los que tienen que
/// contestar antes de suspender).
pub(super) fn procesos_suscritos() -> Result<Vec<Arc<Proceso>>, Error> {
    let lista = SUSCRIPCIONES.lock();
    let mut procesos = Vec::new();
    procesos.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
    procesos.extend(lista.iter().filter(|s| s.escucha()).filter_map(|s| s.proceso.upgrade()));
    Ok(procesos)
}

/// Entrega `bits` a todos los procesos suscritos.
pub fn entregar(bits: u32) {
    podar();
    for s in SUSCRIPCIONES.lock().iter() {
        s.entregar(bits);
    }
}

/// Lo que pide el anfitrión de una máquina virtual: quien decide la energía lo
/// recibe como evento; sin nadie que escuche, se hace en orden.
pub fn anfitrion_pide(reiniciar: bool) {
    if hay_receptores() {
        entregar(if reiniciar { evento_energia::REINICIO_PEDIDO } else { evento_energia::APAGADO_PEDIDO });
        return;
    }
    if reiniciar {
        crate::info!("energía: el anfitrión pide reiniciar y no hay programa que lo reciba: se reinicia");
        super::apagado::reiniciar();
    }
    crate::info!("energía: el anfitrión pide apagar y no hay programa que lo reciba: se apaga en orden");
    let Err(e) = super::apagado::apagar();
    crate::error!("energía: no se pudo apagar: {:?}", e);
}

/// `true` si algún programa escucha los eventos de energía.
pub fn hay_receptores() -> bool {
    SUSCRIPCIONES.lock().iter().any(|s| s.escucha())
}

/// Por qué no llegó la conformidad de todos.
pub enum SinConformidad {
    /// Venció el plazo; los procesos que no respondieron («nombre (id)»).
    Vencido(Vec<String>),
    /// La espera terminó con este error (por ejemplo, un aviso al que suspende).
    Error(Error),
}

/// Avisa la suspensión `generacion` a todos los que escuchan salvo al
/// proceso `excluido` (el que la pidió) y espera su conformidad hasta el plazo.
pub fn avisar_suspension(generacion: u64, excluido: u64) -> Result<(), SinConformidad> {
    podar();
    for s in SUSCRIPCIONES.lock().iter().filter(|s| s.id_proceso != excluido && s.escucha()) {
        s.avisada.store(generacion, Ordering::Release);
        s.entregar(EVENTO_SUSPENDIENDO);
    }
    let falta = || {
        SUSCRIPCIONES.lock().iter().any(|s| {
            s.avisada.load(Ordering::Acquire) == generacion && s.confirmada.load(Ordering::Acquire) != generacion && s.escucha()
        })
    };
    let plazo = crate::reloj::monotonico().saturating_add(PLAZO_CONFORMIDAD_NS);
    match CONFORMIDAD.esperar_mientras(falta, plazo, Interrumpible::Si) {
        Ok(()) => Ok(()),
        Err(Error::PlazoVencido) => {
            let mut nombres = Vec::new();
            for s in SUSCRIPCIONES.lock().iter() {
                if s.avisada.load(Ordering::Acquire) == generacion && s.confirmada.load(Ordering::Acquire) != generacion {
                    let nombre = match s.proceso.upgrade() {
                        Some(p) => format!("{} ({})", p.nombre(), s.id_proceso),
                        None => format!("({})", s.id_proceso),
                    };
                    if nombres.try_reserve(1).is_ok() {
                        nombres.push(nombre);
                    }
                }
            }
            Err(SinConformidad::Vencido(nombres))
        }
        Err(e) => Err(SinConformidad::Error(e)),
    }
}

/// Termina el aviso de suspensión: ninguna lectura cuenta ya como conformidad.
pub fn terminar_aviso() {
    for s in SUSCRIPCIONES.lock().iter() {
        s.avisada.store(0, Ordering::Release);
    }
}

// --- Notificaciones del AML -------------------------------------------------------------

struct Receptor {
    puerto: Arc<Puerto>,
    clave: u64,
}

static RECEPTOR_NOTIFICACIONES: Candado<Option<Receptor>> = Candado::new(None);

/// Registra el puerto que recibe las notificaciones del AML que no son de
/// botones ni tapa (una por paquete, de tipo `PAQUETE_NOTIFICACION_ACPI`).
/// Reemplaza al anterior.
pub fn registrar_puerto_notificaciones(puerto: Arc<Puerto>, clave: u64) {
    *RECEPTOR_NOTIFICACIONES.lock() = Some(Receptor { puerto, clave });
}

/// Pide al hilo «energia» que saque las notificaciones del AML. La llama
/// cualquier pieza después de evaluar AML (desde cualquier contexto).
pub fn revisar_notificaciones() {
    REVISAR_NOTIFICACIONES.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Arma el paquete de una notificación (ver `PAQUETE_NOTIFICACION_ACPI`).
pub fn paquete_de_notificacion(ruta: &str, valor: u8, clave: u64) -> Paquete {
    let segmentos: Vec<&str> = ruta.trim_start_matches('\\').split('.').filter(|s| !s.is_empty()).collect();
    let maximo = 6;
    let desde = segmentos.len().saturating_sub(maximo);
    let usados = &segmentos[desde..];
    let mut bytes = [0u8; 24];
    for (i, s) in usados.iter().enumerate() {
        for (j, b) in s.bytes().take(4).enumerate() {
            bytes[i * 4 + j] = b;
        }
    }
    let palabra = |k: usize| u64::from_le_bytes([
        bytes[k], bytes[k + 1], bytes[k + 2], bytes[k + 3], bytes[k + 4], bytes[k + 5], bytes[k + 6], bytes[k + 7],
    ]);
    Paquete {
        clave,
        tipo: PAQUETE_NOTIFICACION_ACPI,
        estado: 0,
        datos: [
            u64::from(valor) | ((usados.len() as u64) << 8) | (u64::from(desde > 0) << 16),
            palabra(0),
            palabra(8),
            palabra(16),
        ],
    }
}

/// Notificaciones de ACPI que dicen que algo pudo aparecer o desaparecer:
/// revisar el bus, revisar el aparato y pedido de expulsión.
const NOTIFICACION_REVISAR_BUS: u8 = 0x00;
const NOTIFICACION_REVISAR_APARATO: u8 = 0x01;
const NOTIFICACION_EXPULSION: u8 = 0x03;

/// Límites que cambian en un procesador o en una zona térmica. La notificación
/// sigue después su camino al receptor.
fn atender_del_procesador(ruta: &str, valor: u8) {
    const RENDIMIENTO: u8 = 0x80;
    const ESTADOS_C: u8 = 0x81;
    const ESTRANGULAMIENTO: u8 = 0x82;
    if !matches!(valor, RENDIMIENTO | ESTADOS_C | ESTRANGULAMIENTO) {
        return;
    }
    let mut tipo = None;
    aml::recorrer(|otra, suyo| {
        if otra == ruta {
            tipo = Some(suyo);
        }
    });
    match tipo {
        // 0x80: cambió la temperatura; 0x81: cambiaron los puntos de la zona.
        Some(TipoObjeto::ZonaTermica) => super::termico::al_notificar_zona(valor == ESTADOS_C),
        Some(TipoObjeto::Procesador | TipoObjeto::Dispositivo)
            if crate::cpu::percpu::todas()
                .any(|d| aml::ruta_de_procesador(d.uid_acpi()).is_some_and(|r| r == ruta)) =>
        {
            match valor {
                RENDIMIENTO => super::frecuencia::al_cambiar_limite(),
                ESTRANGULAMIENTO => super::termico::al_cambiar_limite(),
                _ => crate::aviso!("energía: el firmware cambió los estados C de {ruta}; se siguen usando los del arranque"),
            }
        }
        _ => {}
    }
}

fn atender_notificaciones() {
    for n in aml::notificaciones() {
        if matches!(n.valor, NOTIFICACION_REVISAR_BUS | NOTIFICACION_REVISAR_APARATO | NOTIFICACION_EXPULSION) {
            // Los aparatos revisan su presencia y sus ranuras; la notificación
            // sigue su camino al receptor de notificaciones.
            crate::aparatos::caliente::notificacion(&n.ruta, n.valor);
        }
        entregar_notificacion(&n.ruta, n.valor);
    }
}

/// Lleva una notificación a quien corresponde: el controlador que tenga
/// abierto el aparato y, según qué sea, los botones, la tapa o el receptor
/// general.
fn entregar_notificacion(ruta: &str, valor: u8) {
    crate::aparatos::acpi::notificar(ruta, valor);
    atender_del_procesador(ruta, valor);
    if reposo_activo::en_reposo() && ARMADOS.lock().iter().any(|d| d.ruta == ruta) {
        reposo_activo::despertar(Causa::Aparato);
    }
    {
        match (clase_de(ruta), valor) {
            (Clase::BotonEncendido, NOTIFICACION_ESTADO) => boton_encendido(),
            (Clase::BotonReposo, NOTIFICACION_ESTADO) => boton_reposo(),
            (Clase::Tapa, NOTIFICACION_ESTADO) => {
                // Cerrarla no despierta; abrirla sí.
                let abierta = || matches!(aml::evaluar(&format!("{}._LID", ruta), &[]), Ok(Valor::Entero(v)) if v != 0);
                if reposo_activo::en_reposo() && abierta() {
                    reposo_activo::despertar(Causa::Tapa);
                }
                entregar(evento_energia::TAPA);
            }
            _ => {
                let mut receptor = RECEPTOR_NOTIFICACIONES.lock();
                match receptor.as_ref() {
                    Some(r) => match r.puerto.encolar(paquete_de_notificacion(ruta, valor, r.clave)) {
                        Ok(()) => {}
                        Err(Error::EstadoIncorrecto) => {
                            *receptor = None;
                            crate::depurar!("energía: el puerto de notificaciones se cerró");
                        }
                        Err(e) => crate::aviso!("energía: notificación {:#x} de {} perdida: {:?}", valor, ruta, e),
                    },
                    None => crate::depurar!("energía: notificación {:#x} de {} sin receptor", valor, ruta),
                }
            }
        }
    }
}

// --- Hilo «energia» -------------------------------------------------------------------------

fn boton_encendido() {
    if reposo_activo::en_reposo() {
        // Como en S3: el botón que despierta no es además un pedido de apagar.
        reposo_activo::despertar(Causa::BotonEncendido);
        return;
    }
    if hay_receptores() {
        entregar(evento_energia::BOTON_ENCENDIDO);
        return;
    }
    crate::info!("energía: botón de encendido sin programa que lo reciba: se apaga en orden");
    let Err(e) = super::apagado::apagar();
    crate::error!("energía: no se pudo apagar: {:?}", e);
}

fn boton_reposo() {
    if reposo_activo::en_reposo() {
        reposo_activo::despertar(Causa::BotonReposo);
        return;
    }
    entregar(evento_energia::BOTON_REPOSO);
}

/// Aparatos cuyo `_PRW` nombra el GPE.
fn aparatos_del_gpe(numero: u32) -> Vec<String> {
    DESPERTADORES
        .intentar_obtener()
        .map(|l| l.iter().filter(|d| d.gpe == numero).map(|d| d.ruta.clone()).collect())
        .unwrap_or_default()
}

/// Cuenta una atención del GPE. `true` si va en tormenta: se deja apagado un rato.
fn en_tormenta(numero: u32) -> bool {
    let ahora = crate::reloj::monotonico();
    {
        let mut atenciones = ATENCIONES.lock();
        let a = &mut atenciones[numero as usize];
        if ahora.saturating_sub(a.0) > VENTANA_TORMENTA_NS {
            *a = (ahora, 0);
        }
        a.1 = a.1.saturating_add(1);
        if a.1 < TORMENTA_GPE {
            return false;
        }
        *a = (0, 0);
    }
    crate::aviso!(
        "energía: el GPE {} se activó {} veces en un segundo; se deja apagado {} ms",
        numero,
        TORMENTA_GPE,
        PAUSA_TORMENTA_NS / 1_000_000
    );
    poner(&APLAZADOS, numero, true);
    FIN_APLAZADOS.store(ahora.saturating_add(PAUSA_TORMENTA_NS), Ordering::Release);
    true
}

fn hay_aplazados() -> bool {
    APLAZADOS.iter().any(|p| p.load(Ordering::Acquire) != 0)
}

/// Vuelve a habilitar los GPE cuya pausa terminó.
fn soltar_aplazados() {
    if !hay_aplazados() || crate::reloj::monotonico() < FIN_APLAZADOS.load(Ordering::Acquire) {
        return;
    }
    for n in 0..MAX_GPE as u32 {
        if bit(&APLAZADOS, n) {
            poner(&APLAZADOS, n, false);
            if bit(&EN_MARCHA, n)
                && let Err(e) = registros_acpi::gpe_habilitar(n, true)
            {
                crate::error!("energía: no se pudo volver a habilitar el GPE {}: {:?}", n, e);
            }
        }
    }
}

/// Ruta del método de un GPE: `\_GPE._Lxx` o `\_GPE._Exx`.
fn ruta_metodo(numero: u32, clase: u8) -> String {
    format!("\\_GPE._{}{:02X}", if clase == GPE_NIVEL { 'L' } else { 'E' }, numero)
}

fn atender_gpe(numero: u32) {
    let clase = CLASE_GPE[numero as usize].load(Ordering::Relaxed) as u8;
    if reposo_activo::en_reposo() && ARMADOS.lock().iter().any(|d| d.gpe == numero) {
        reposo_activo::despertar(Causa::Aparato);
    }
    let implicitos = if clase == GPE_SIN_METODO { aparatos_del_gpe(numero) } else { Vec::new() };
    if !implicitos.is_empty() {
        for ruta in &implicitos {
            entregar_notificacion(ruta, NOTIFICACION_DESPERTAR);
        }
        if let Err(e) = registros_acpi::gpe_limpiar(numero) {
            crate::error!("energía: no se pudo limpiar el GPE {}: {:?}", numero, e);
        }
        if bit(&EN_MARCHA, numero)
            && !en_tormenta(numero)
            && let Err(e) = registros_acpi::gpe_habilitar(numero, true)
        {
            crate::error!("energía: no se pudo volver a habilitar el GPE {}: {:?}", numero, e);
        }
        return;
    }
    if clase == GPE_SIN_METODO {
        crate::aviso!("energía: el GPE {} se activó y no tiene método; queda deshabilitado", numero);
        let _ = registros_acpi::gpe_limpiar(numero);
        poner(&EN_MARCHA, numero, false);
        return;
    }
    let ruta = ruta_metodo(numero, clase);
    if let Err(e) = aml::evaluar(&ruta, &[]) {
        crate::error!("energía: {} falló: {}", ruta, e);
    }
    if clase == GPE_NIVEL
        && let Err(e) = registros_acpi::gpe_limpiar(numero)
    {
        crate::error!("energía: no se pudo limpiar el GPE {}: {:?}", numero, e);
    }
    if bit(&EN_MARCHA, numero)
        && !en_tormenta(numero)
        && let Err(e) = registros_acpi::gpe_habilitar(numero, true)
    {
        crate::error!("energía: no se pudo volver a habilitar el GPE {}: {:?}", numero, e);
    }
}

fn hay_trabajo() -> bool {
    PENDIENTES_FIJOS.load(Ordering::Acquire) != 0
        || REVISAR_NOTIFICACIONES.load(Ordering::Acquire)
        || PENDIENTES_GPE.iter().any(|p| p.load(Ordering::Acquire) != 0)
}

fn hilo_eventos(_dato: usize) {
    loop {
        // Sin interrupción, y con plazo solo si hay GPE en pausa: la despierta
        // la SCI o `revisar_notificaciones`.
        let plazo = if hay_aplazados() { FIN_APLAZADOS.load(Ordering::Acquire) } else { PLAZO_INFINITO };
        let _ = TRABAJO.esperar_mientras(|| !hay_trabajo(), plazo, Interrumpible::No);
        soltar_aplazados();

        let fijos = PENDIENTES_FIJOS.swap(0, Ordering::AcqRel) as u16;
        if fijos & pm1::BOTON_ENCENDIDO != 0 {
            boton_encendido();
        }
        if fijos & pm1::BOTON_REPOSO != 0 {
            boton_reposo();
        }
        if fijos & pm1::RTC != 0 {
            if reposo_activo::en_reposo() {
                reposo_activo::despertar(Causa::Alarma);
            }
            entregar(evento_energia::ALARMA_RELOJ);
        }

        for (indice, palabra) in PENDIENTES_GPE.iter().enumerate() {
            let mut resto = palabra.swap(0, Ordering::AcqRel);
            while resto != 0 {
                let b = resto.trailing_zeros();
                resto &= resto - 1;
                atender_gpe(indice as u32 * 64 + b);
            }
        }

        REVISAR_NOTIFICACIONES.store(false, Ordering::Release);
        atender_notificaciones();
    }
}

// --- Inicio ----------------------------------------------------------------------------------

/// Inicia los eventos: modo ACPI, GPE en marcha, eventos fijos, SCI e hilo.
/// En la CPU de arranque, con AML, IOAPIC y tareas listos.
pub fn iniciar() -> Result<(), Error> {
    let f = fadt::fadt().ok_or(Error::NoEncontrado)?;
    if let Err(e) = registros_acpi::activar_modo_acpi() {
        crate::error!("energía: sin modo ACPI no hay eventos de energía ({:?})", e);
        return Err(e);
    }
    // Todo apagado y limpio antes de abrir la SCI.
    registros_acpi::gpe_fijar_todas(|_| false)?;
    registros_acpi::gpe_limpiar_todas()?;
    registros_acpi::pm1_fijar_habilitacion(0)?;
    registros_acpi::pm1_limpiar(pm1::ESTADOS & !pm1::WAK)?;

    let despertadores = descubrir();
    for n in registros_acpi::gpe_numeros() {
        if n as usize >= MAX_GPE {
            continue;
        }
        let con_metodo = CLASE_GPE[n as usize].load(Ordering::Relaxed) != u32::from(GPE_SIN_METODO);
        let de_despertar = despertadores.iter().any(|d| d.gpe == n && !d.boton);
        poner(&EN_MARCHA, n, con_metodo && !de_despertar);
    }
    let en_marcha: u32 = EN_MARCHA.iter().map(|p| p.load(Ordering::Relaxed).count_ones()).sum();
    crate::info!(
        "energía: {} GPE con método en marcha, {} aparatos con _PRW ({} botones o tapa)",
        en_marcha,
        despertadores.len(),
        despertadores.iter().filter(|d| d.boton).count()
    );
    let _ = DESPERTADORES.iniciar(despertadores);
    {
        let mut guardado = GUARDADO_GPE.lock();
        guardado.try_reserve(registros_acpi::gpe_bytes()).map_err(|_| Error::SinMemoria)?;
    }

    let mut fijos = 0u16;
    if f.banderas & BANDERA_SIN_BOTON_ENCENDIDO == 0 {
        fijos |= pm1::BOTON_ENCENDIDO;
    }
    if f.banderas & BANDERA_SIN_BOTON_SUSPENSION == 0 {
        fijos |= pm1::BOTON_REPOSO;
    }
    PM1_EN_MARCHA.store(u32::from(fijos), Ordering::Relaxed);

    crate::tareas::hilo_del_nucleo("energia", hilo_eventos, 0)?;
    if f.hw_reducido() {
        crate::info!("energía: hardware reducido: sin SCI, los eventos llegan por ACPI0013 y por pines");
        return Ok(());
    }
    instalar_sci()?;
    registros_acpi::gpe_fijar_todas(|n| (n as usize) < MAX_GPE && bit(&EN_MARCHA, n))?;
    registros_acpi::pm1_fijar_habilitacion(fijos)?;
    Ok(())
}

/// Interrupciones SCI atendidas desde el arranque.
pub fn sci_atendidas() -> u64 {
    SCI_ATENDIDAS.load(Ordering::Relaxed)
}
