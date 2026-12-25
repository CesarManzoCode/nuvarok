//! Errores de PCI Express (AER, capacidad extendida 0x0001).
//!
//! El núcleo atiende los errores de los puertos raíz cuyo puente raíz le
//! cedió el control por `_OSC` (y que la HEST no marca como «primero el
//! firmware»). En cada uno: limpia los estados viejos, apaga el error del
//! sistema (SERR) por mensajes de error en el control de raíz, habilita el
//! informe de errores en el control de aparato de toda función debajo, tapa
//! el aviso no fatal (`Advisory Non-Fatal`, como lo deja la especificación al
//! encender), programa su MSI o MSI-X al vector `VECTOR_ERRORES_PCIE` (por la
//! tabla de remapeo de la IOMMU si la hay) y habilita el comando de errores de
//! raíz. Lo demás de las máscaras y la severidad queda como lo dejó el
//! firmware.
//!
//! Hilo «errores-pcie»: la interrupción solo lo despierta; además revisa cada
//! 5 s (cada 1 s si algún puerto no tiene interrupción). En cada vuelta, por
//! cada puerto atendido, lee el estado de raíz y el identificador de origen,
//! y en el puerto y cada función debajo lee y limpia los estados corregible y
//! no corregible (con el encabezado del paquete) y el estado de aparato.
//! Cada error queda completo en el registro y se avisa con `paquete::APARATO`
//! (`evento_aparato::ERROR_CORREGIBLE`, `ERROR_NO_CORREGIBLE`) a los suscritos
//! de `AparatoEventos` y al dueño suscrito con `AparatoErrores`.
//!
//! Un error fatal reinicia el enlace: el puente de arriba (o el propio puerto
//! si el error es de él) hace reinicio del bus secundario; a las funciones
//! de debajo se les revocan las interrupciones y se apaga su bus maestro
//! antes, y después se les escribe su configuración guardada (la del arranque
//! o la del reparto). Cada una avisa `RECUPERACION` (1 volvió, 0 se perdió).
//! Si el enlace cayó porque se sacó la tarjeta, o lo cortó la contención del
//! puerto (DPC), no hay nada que reiniciar: lo atiende `caliente`.
//!
//! Lo que se conecta después del arranque debajo de un puerto atendido se
//! prepara igual (`agregar_tardia`).
//!
//! Registros (PCI Express Base 5.0, 7.8.4 y 7.5.3): AER +0x04 estado no
//! corregible, +0x08 máscara, +0x0C severidad (1 = fatal), +0x10 estado
//! corregible, +0x14 máscara, +0x18 capacidades y control (bits 4:0 primer
//! error), +0x1C..+0x28 encabezado, +0x2C comando de raíz, +0x30 estado de
//! raíz, +0x34 identificador de origen. Capacidad PCIe +0x08 control de
//! aparato (bits 3:0 informe de errores), +0x0A estado de aparato (bits 3:0,
//! se limpian con 1), +0x1C control de raíz (bits 2:0 SERR por mensajes).
//!
//! # Orden de candados
//! `SUSCRIPCIONES_DUENO` nunca con el estado de una función tomado. El hilo
//! no tiene candados giratorios tomados al dormir ni al avisar; al reiniciar un
//! enlace tiene la topología (`caliente::tomar`).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{EstadoAer, Error, Paquete, evento_aparato, interrupcion_aer, paquete};

use super::aparato::{Aparato, desciende_de};
use super::iommu::{self, TablaInterrupciones};
use super::msi::{self, Mensaje, TablaMsix};
use super::pci::{Direccion, Funcion, comando, control_puente, reg};
use super::registro::{self, ListaEterna};
use super::{caliente, funcion, funciones, interrupcion, presencia};
use crate::objetos::{Objeto, Puerto};
use crate::sinc::{Candado, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible, dormir_ns};

/// Registros de la capacidad AER.
mod aer {
    pub const UNC_ESTADO: u16 = 0x04;
    pub const UNC_MASCARA: u16 = 0x08;
    pub const UNC_SEVERIDAD: u16 = 0x0C;
    pub const COR_ESTADO: u16 = 0x10;
    pub const COR_MASCARA: u16 = 0x14;
    pub const CONTROL: u16 = 0x18;
    pub const CABECERA: u16 = 0x1C;
    pub const RAIZ_COMANDO: u16 = 0x2C;
    pub const RAIZ_ESTADO: u16 = 0x30;
    pub const FUENTE: u16 = 0x34;
    /// Aviso no fatal (corregible, bit 13).
    pub const COR_AVISO_NO_FATAL: u32 = 1 << 13;
    /// Comando de raíz: informar corregibles, no fatales y fatales.
    pub const RAIZ_TODOS: u32 = 0b111;
    /// Bits de estado de raíz que se limpian con 1.
    pub const RAIZ_ESTADO_BITS: u32 = 0x7F;
}

/// Registros de la capacidad PCIe que se usan aquí.
mod pcie {
    pub const CONTROL_APARATO: u16 = 0x08;
    pub const ESTADO_APARATO: u16 = 0x0A;
    pub const CONTROL_RAIZ: u16 = 0x1C;
    /// Informe de corregibles, no fatales, fatales y pedidos no admitidos.
    pub const INFORME_ERRORES: u16 = 0xF;
    /// SERR por mensajes de error corregible, no fatal y fatal.
    pub const SERR_POR_MENSAJES: u16 = 0b111;
}

const PUERTO_RAIZ: u8 = 0x4;
/// `_OSC`: control de AER (bit 3) y de la capacidad PCIe (bit 4); soporte de
/// configuración extendida (bit 0), segmentos (bit 3) y MSI (bit 4).
const OSC_CONTROL_AER: u32 = (1 << 3) | (1 << 4);
const OSC_SOPORTE: u32 = (1 << 0) | (1 << 3) | (1 << 4);
/// Periodo de revisión con y sin puertos sin interrupción.
const PERIODO_NS: i64 = 5_000_000_000;
const PERIODO_SONDEO_NS: i64 = 1_000_000_000;
/// Corregibles por segundo de una función que se consideran tormenta.
const TORMENTA_POR_SEGUNDO: u32 = 100;
/// Espera tras soltar el reinicio del bus y plazo para que vuelva cada función.
const ESPERA_ENLACE_NS: u64 = 100_000_000;
const PLAZO_VUELTA_NS: u64 = 1_000_000_000;
/// Suscripciones de dueños como mucho.
const MAX_SUSCRIPCIONES: usize = 64;
/// Bit 31 del detalle: la función no tiene AER (bits 3:0 = estado de aparato).
const DETALLE_SIN_AER: u32 = 1 << 31;

const NOMBRES_NO_CORREGIBLES: [(u32, &str); 18] = [
    (1 << 4, "protocolo de enlace de datos"),
    (1 << 5, "caída inesperada del enlace"),
    (1 << 12, "TLP envenenado"),
    (1 << 13, "protocolo de control de flujo"),
    (1 << 14, "plazo de terminación vencido"),
    (1 << 15, "terminación abortada"),
    (1 << 16, "terminación inesperada"),
    (1 << 17, "desborde del receptor"),
    (1 << 18, "TLP mal formado"),
    (1 << 19, "ECRC"),
    (1 << 20, "pedido no admitido"),
    (1 << 21, "violación de ACS"),
    (1 << 22, "error interno no corregible"),
    (1 << 23, "TLP de multidifusión bloqueado"),
    (1 << 24, "operación atómica bloqueada a la salida"),
    (1 << 25, "TLP con prefijo bloqueado"),
    (1 << 26, "TLP envenenado bloqueado a la salida"),
    (1 << 27, "escritura DMWr bloqueada a la salida"),
];

const NOMBRES_CORREGIBLES: [(u32, &str); 8] = [
    (1 << 0, "error del receptor"),
    (1 << 6, "TLP dañado"),
    (1 << 7, "DLLP dañado"),
    (1 << 8, "vuelta del contador de repeticiones"),
    (1 << 12, "plazo de repetición vencido"),
    (1 << 13, "aviso no fatal"),
    (1 << 14, "error interno corregido"),
    (1 << 15, "desborde del registro de encabezados"),
];

/// Cuentas y lo último visto de una función.
struct Cuentas {
    corregibles: AtomicU64,
    no_fatales: AtomicU64,
    fatales: AtomicU64,
    recuperaciones: AtomicU64,
    perdidas: AtomicU64,
    ultimo_corregible: AtomicU32,
    ultimo_no_corregible: AtomicU32,
    ultima_cabecera: [AtomicU32; 4],
    /// El núcleo atiende sus errores (está debajo de un puerto atendido).
    nativo: AtomicBool,
    /// Ventana de corregibles: segundo << 32 | cantidad.
    ventana: AtomicU64,
}

impl Cuentas {
    fn nueva() -> Cuentas {
        Cuentas {
            corregibles: AtomicU64::new(0),
            no_fatales: AtomicU64::new(0),
            fatales: AtomicU64::new(0),
            recuperaciones: AtomicU64::new(0),
            perdidas: AtomicU64::new(0),
            ultimo_corregible: AtomicU32::new(0),
            ultimo_no_corregible: AtomicU32::new(0),
            ultima_cabecera: [const { AtomicU32::new(0) }; 4],
            nativo: AtomicBool::new(false),
            ventana: AtomicU64::new(0),
        }
    }
}

/// Cómo llegan las interrupciones de un puerto atendido.
enum Mensajes {
    Ninguno,
    Msi { mensaje: Mensaje },
    MsiX { mensajes: Vec<Mensaje> },
}

/// Un puerto raíz atendido.
struct PuertoRaiz {
    indice: usize,
    aer: u16,
    pcie: u16,
    mensajes: Mensajes,
    /// Tabla de remapeo propia (vive mientras viva el puerto: para siempre).
    _tabla: Option<TablaInterrupciones>,
}

impl PuertoRaiz {
    fn modo(&self) -> u8 {
        match self.mensajes {
            Mensajes::Ninguno => interrupcion_aer::SONDEO,
            Mensajes::Msi { .. } => interrupcion_aer::MSI,
            Mensajes::MsiX { .. } => interrupcion_aer::MSIX,
        }
    }
}

struct SuscripcionDueno {
    indice: usize,
    aparato: u64,
    puerto: Arc<Puerto>,
    clave: u64,
    secuencia: u64,
}

static CUENTAS: ListaEterna<Cuentas> = ListaEterna::nueva();
/// Control que cedió cada puente del anfitrión: (segmento, bus, bits de `_OSC`).
static CONCEDIDO: Candado<Vec<(u16, u8, u32)>> = Candado::new(Vec::new());
static PUERTOS: Una<Vec<PuertoRaiz>> = Una::new();
static NATIVO: AtomicBool = AtomicBool::new(false);
static INTERRUPCIONES: AtomicU64 = AtomicU64::new(0);
static PENDIENTE: AtomicBool = AtomicBool::new(false);
static TRABAJO: ColaEspera = ColaEspera::nueva();
static SUSCRIPCIONES_DUENO: Candado<Vec<SuscripcionDueno>> = Candado::new(Vec::new());

static PARTICIPANTE: crate::energia::Participante = crate::energia::Participante {
    nombre: "errores de PCIe (AER)",
    antes_de_suspender: || Ok(()),
    al_despertar: || {
        if let Some(puertos) = PUERTOS.intentar_obtener() {
            for p in puertos {
                preparar_hardware(p);
            }
        }
        Ok(())
    },
};

/// Totales para `ErroresContadores`.
pub struct Totales {
    pub puertos: u32,
    pub nativo: bool,
    pub corregibles: u64,
    pub no_fatales: u64,
    pub fatales: u64,
    pub recuperados: u64,
    pub perdidos: u64,
}

/// Suma de todas las funciones.
pub fn totales() -> Totales {
    let mut t = Totales {
        puertos: PUERTOS.intentar_obtener().map_or(0, |p| p.len() as u32),
        nativo: NATIVO.load(Ordering::Relaxed),
        corregibles: 0,
        no_fatales: 0,
        fatales: 0,
        recuperados: 0,
        perdidos: 0,
    };
    for c in (0..CUENTAS.cantidad()).filter_map(cuentas) {
        t.corregibles += c.corregibles.load(Ordering::Relaxed);
        t.no_fatales += c.no_fatales.load(Ordering::Relaxed);
        t.fatales += c.fatales.load(Ordering::Relaxed);
        t.recuperados += c.recuperaciones.load(Ordering::Relaxed);
        t.perdidos += c.perdidas.load(Ordering::Relaxed);
    }
    t
}

/// Interrupción del vector `VECTOR_ERRORES_PCIE`: solo despierta al hilo, y
/// al de las ranuras si alguna la usa (un puerto manda todo al mismo vector).
pub fn interrupcion() {
    INTERRUPCIONES.fetch_add(1, Ordering::Relaxed);
    PENDIENTE.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
    caliente::interrupcion();
}

fn cuentas(i: usize) -> Option<&'static Cuentas> {
    CUENTAS.obtener(i)
}

// --- Inicio ----------------------------------------------------------------------------

/// Pide el control de AER a cada puente raíz y prepara sus puertos raíz.
/// Va en un hilo del núcleo, después de `aparatos::iniciar` y del intérprete
/// AML. Sin control (o sin puertos con AER) no toca nada y solo deja leer el
/// estado con `ErroresAer`.
pub fn iniciar() -> Result<(), Error> {
    let resultado = preparar();
    // Pase lo que pase aquí: el control de las ranuras se pide después.
    caliente::control_listo();
    resultado
}

/// Bits del control de `_OSC` que cedió el puente del anfitrión de ese bus raíz.
pub(super) fn control_concedido(segmento: u16, bus: u8) -> u32 {
    CONCEDIDO.lock().iter().find(|c| (c.0, c.1) == (segmento, bus)).map_or(0, |c| c.2)
}

/// El puerto `i` manda sus interrupciones a `VECTOR_ERRORES_PCIE`.
pub(super) fn con_mensajes(i: usize) -> bool {
    PUERTOS
        .intentar_obtener()
        .is_some_and(|l| l.iter().any(|p| p.indice == i && !matches!(p.mensajes, Mensajes::Ninguno)))
}

/// Una función que se publicó después del arranque: le da sus cuentas y, si
/// cuelga de un puerto atendido, la prepara como a las demás.
pub(super) fn agregar_tardia(i: usize) {
    while CUENTAS.cantidad() <= i {
        if let Err(e) = CUENTAS.agregar(Cuentas::nueva()) {
            crate::error!("aparatos: sin lugar para las cuentas de errores de la función {} ({:?})", i, e);
            return;
        }
    }
    let Some(g) = funcion(i) else { return };
    let atendida = PUERTOS.intentar_obtener().is_some_and(|l| l.iter().any(|p| desciende_de(i, p.indice)));
    if let Some(c) = cuentas(i) {
        c.nativo.store(atendida, Ordering::Relaxed);
    }
    if atendida {
        preparar_funcion(g);
        limpiar_estados(g);
    }
}

fn preparar() -> Result<(), Error> {
    if CUENTAS.cantidad() != 0 {
        return Err(Error::EstadoIncorrecto);
    }
    for _ in 0..registro::publicadas() {
        CUENTAS.agregar(Cuentas::nueva())?;
    }

    // Puentes raíz con control de AER concedido: (segmento, bus).
    let mut concedidos: Vec<(u16, u8)> = Vec::new();
    for puente in crate::acpi::aml::puentes_raiz() {
        match crate::acpi::aml::osc_pcie(&puente.ruta, OSC_SOPORTE, OSC_CONTROL_AER) {
            Ok(crate::acpi::aml::ControlOsc::Concedido(c)) if c & OSC_CONTROL_AER == OSC_CONTROL_AER => {
                crate::info!(
                    "aparatos: {} ({:04x}:{:02x}) cedió el control de AER por _OSC (concedido {:#x})",
                    puente.ruta,
                    puente.segmento,
                    puente.bus,
                    c
                );
                concedidos.push((puente.segmento, puente.bus));
                CONCEDIDO.lock().push((puente.segmento, puente.bus, c));
            }
            Ok(crate::acpi::aml::ControlOsc::Concedido(c)) => crate::aviso!(
                "aparatos: {} no cedió el control de AER por _OSC (concedido {:#x} de {:#x}): sus errores de PCIe los atiende el firmware",
                puente.ruta,
                c,
                OSC_CONTROL_AER
            ),
            Ok(crate::acpi::aml::ControlOsc::Rechazado(e)) => crate::aviso!(
                "aparatos: el _OSC de {} devolvió error {:#x}: sus errores de PCIe los atiende el firmware",
                puente.ruta,
                e
            ),
            Ok(crate::acpi::aml::ControlOsc::SinOsc) => crate::aviso!(
                "aparatos: {} no tiene _OSC: el firmware no cede AER y el núcleo no lo toca",
                puente.ruta
            ),
            Err(e) => crate::error!("aparatos: el _OSC de {} falló: {}", puente.ruta, e),
        }
    }

    let mut puertos = Vec::new();
    for f in funciones() {
        let i = f.indice;
        if f.caps.tipo_puerto != PUERTO_RAIZ || f.padre.is_some() {
            continue;
        }
        let (Some(aer_o), Some(pcie_o)) = (f.caps.aer, f.caps.pcie) else {
            crate::info!("aparatos: el puerto raíz {} no tiene capacidad AER", f.direccion);
            continue;
        };
        if !concedidos.contains(&(f.direccion.segmento, f.direccion.bus)) {
            continue;
        }
        if primero_firmware(f.direccion) {
            crate::aviso!("aparatos: la HEST dice que los errores de {} los atiende primero el firmware; no se tocan", f.direccion);
            continue;
        }
        let (mensajes, tabla) = preparar_mensajes(f);
        let p = PuertoRaiz { indice: i, aer: aer_o, pcie: pcie_o, mensajes, _tabla: tabla };
        marcar_nativo(i);
        preparar_hardware(&p);
        crate::info!(
            "aparatos: errores de PCIe de {} y lo que cuelga de él atendidos por el núcleo ({})",
            f.direccion,
            match p.modo() {
                interrupcion_aer::MSI => "MSI",
                interrupcion_aer::MSIX => "MSI-X",
                _ => "sin interrupción: revisión cada segundo",
            }
        );
        puertos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        puertos.push(p);
    }
    NATIVO.store(!concedidos.is_empty(), Ordering::Relaxed);
    let cantidad = puertos.len();
    if PUERTOS.iniciar(puertos).is_err() {
        return Err(Error::EstadoIncorrecto);
    }
    if cantidad == 0 {
        crate::aviso!("aparatos: ningún puerto raíz con errores de PCIe atendidos por el núcleo; ErroresAer solo lee");
        return Ok(());
    }
    if let Err(e) = crate::energia::registrar_participante(&PARTICIPANTE) {
        crate::aviso!("aparatos: AER sin registro para S3 ({:?}): tras despertar quedará como lo deje el firmware", e);
    }
    crate::tareas::hilo_del_nucleo("errores-pcie", hilo, 0)?;
    Ok(())
}

fn marcar_nativo(raiz: usize) {
    for i in 0..registro::publicadas() {
        if i == raiz || desciende_de(i, raiz) {
            if let Some(c) = cuentas(i) {
                c.nativo.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// La HEST marca como «primero el firmware» los errores del puerto raíz
/// (estructura AER de puerto raíz, tipo 6, global o con su dirección).
fn primero_firmware(d: Direccion) -> bool {
    let Some(t) = crate::acpi::otras::hest() else { return false };
    let u16_en = |o: usize| t.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let u32_en = |o: usize| t.get(o..o + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let cantidad = u32_en(36);
    let mut o = 40usize;
    for _ in 0..cantidad.min(1024) {
        if o + 8 > t.len() {
            break;
        }
        let tipo = u16_en(o);
        let largo = match tipo {
            0 => 40 + 28 * usize::from(t.get(o + 32).copied().unwrap_or(0)),
            1 | 11 => 48 + 28 * usize::from(t.get(o + 44).copied().unwrap_or(0)),
            2 => 20,
            6 => 48,
            7 => 44,
            8 => 56,
            9 => 64,
            10 => 92,
            _ => {
                crate::aviso!("aparatos: HEST con una estructura de tipo {} desconocida; se deja de leer", tipo);
                break;
            }
        };
        if tipo == 6 && o + largo <= t.len() {
            let banderas = t[o + 6];
            let global = banderas & (1 << 1) != 0;
            let bus = u32_en(o + 16);
            let coincide = (bus & 0xFF) as u8 == d.bus
                && ((bus >> 8) & 0xFFFF) as u16 == d.segmento
                && u16_en(o + 20) == u16::from(d.dispositivo)
                && u16_en(o + 22) == u16::from(d.funcion);
            if banderas & 1 != 0 && (global || coincide) {
                return true;
            }
        }
        o += largo;
    }
    false
}

/// Destino de las interrupciones del núcleo: la CPU de arranque.
fn destino() -> u32 {
    crate::cpu::percpu::de(0).map_or_else(crate::cpu::apic::id_local, |c| c.id_apic())
}

/// Elige y prepara cómo llegan las interrupciones del puerto: MSI (un solo
/// mensaje: el número de mensaje de AER es 0) o MSI-X (cada entrada al mismo
/// vector, porque el número lo elige el puerto). Con remapeo, por una tabla
/// propia del puerto. Si nada sirve, sondeo.
fn preparar_mensajes(f: &Funcion) -> (Mensajes, Option<TablaInterrupciones>) {
    let vector = crate::cpu::idt::VECTOR_ERRORES_PCIE;
    let apic = destino();
    let remapea = iommu::remapea(f);
    if remapea && f.comparte_solicitante() {
        crate::aviso!("aparatos: {} comparte su identificador ante la IOMMU; sus errores se revisan sin interrupción", f.direccion);
        return (Mensajes::Ninguno, None);
    }
    let entradas = if f.caps.msi.is_some() {
        1
    } else if f.caps.msix.is_some() {
        f.caps.msix_vectores.min(32)
    } else {
        crate::aviso!("aparatos: el puerto raíz {} no tiene MSI ni MSI-X; sus errores se revisan sin interrupción", f.direccion);
        return (Mensajes::Ninguno, None);
    };
    let tabla = if remapea {
        let preparada = TablaInterrupciones::nueva(entradas).and_then(|t| {
            for k in 0..entradas {
                t.fijar(k, vector, apic)?;
            }
            iommu::poner_interrupciones(f, Some(&t))?;
            Ok(t)
        });
        match preparada {
            Ok(t) => Some(t),
            Err(e) => {
                crate::error!("aparatos: no se pudo preparar el remapeo de la interrupción de AER de {} ({:?}); sin interrupción", f.direccion, e);
                return (Mensajes::Ninguno, None);
            }
        }
    } else {
        None
    };
    let mensaje = |k: u16| if tabla.is_some() { Mensaje::remapeado(k) } else { Mensaje::directo(apic, vector) };
    if f.caps.msi.is_some() {
        return (Mensajes::Msi { mensaje: mensaje(0) }, tabla);
    }
    if f.tabla_msix().is_none() {
        match TablaMsix::mapear(f) {
            Ok(t) => f.fijar_tabla_msix(t),
            Err(e) => {
                crate::error!("aparatos: no se pudo mapear la tabla MSI-X de {} ({:?}); sin interrupción", f.direccion, e);
                return (Mensajes::Ninguno, tabla);
            }
        }
    }
    let mut mensajes = Vec::new();
    if mensajes.try_reserve_exact(usize::from(entradas)).is_err() {
        return (Mensajes::Ninguno, tabla);
    }
    for k in 0..entradas {
        mensajes.push(mensaje(k));
    }
    (Mensajes::MsiX { mensajes }, tabla)
}

/// Deja el puerto y lo de debajo listos (al iniciar y al despertar de S3):
/// sin SERR por mensajes, estados limpios, informe habilitado, mensajes
/// programados y comando de raíz encendido. No duerme ni pide memoria.
fn preparar_hardware(p: &PuertoRaiz) {
    let Some(f) = funcion(p.indice) else { return };
    f.escribir32(p.aer + aer::RAIZ_COMANDO, 0);
    f.modificar16(p.pcie + pcie::CONTROL_RAIZ, pcie::SERR_POR_MENSAJES, 0);
    for g in funciones() {
        let i = g.indice;
        if i == p.indice || desciende_de(i, p.indice) {
            preparar_funcion(g);
            limpiar_estados(g);
        }
    }
    match &p.mensajes {
        Mensajes::Ninguno => {}
        Mensajes::Msi { mensaje } => {
            if let Some(o) = f.caps.msi {
                // El MSI de un puerto es una escritura suya: necesita bus maestro.
                if f.leer16(reg::COMANDO) & comando::BUS_MAESTRO == 0 {
                    f.modificar16(reg::COMANDO, 0, comando::BUS_MAESTRO);
                }
                msi::msi_escribir(f.direccion, o, f.caps.msi_64, *mensaje);
                if f.caps.msi_mascara {
                    msi::msi_enmascarar(f, 0, false);
                }
                msi::msi_habilitar(f, true, 0);
            }
        }
        Mensajes::MsiX { mensajes } => {
            if let Some(t) = f.tabla_msix() {
                if f.leer16(reg::COMANDO) & comando::BUS_MAESTRO == 0 {
                    f.modificar16(reg::COMANDO, 0, comando::BUS_MAESTRO);
                }
                msi::msix_habilitar(f, true);
                for (k, m) in mensajes.iter().enumerate() {
                    if t.escribir(k as u16, *m).is_ok() {
                        let _ = t.enmascarar(k as u16, false);
                    }
                }
                msi::msix_mascara_funcion(f, false);
            }
        }
    }
    f.escribir32(p.aer + aer::RAIZ_ESTADO, aer::RAIZ_ESTADO_BITS);
    f.escribir32(p.aer + aer::RAIZ_COMANDO, aer::RAIZ_TODOS);
}

/// Informe de errores en el control de aparato y aviso no fatal tapado.
fn preparar_funcion(g: &Funcion) {
    if g.virtual_de.is_some() {
        // El informe de errores de una función virtual lo manda la física.
        return;
    }
    if let Some(o) = g.caps.pcie {
        g.modificar16(o + pcie::CONTROL_APARATO, 0, pcie::INFORME_ERRORES);
    }
    if let Some(o) = g.caps.aer {
        let m = g.leer32(o + aer::COR_MASCARA);
        if m != u32::MAX && m & aer::COR_AVISO_NO_FATAL == 0 {
            g.escribir32(o + aer::COR_MASCARA, m | aer::COR_AVISO_NO_FATAL);
        }
    }
}

/// Limpia (con 1) los estados de AER y de aparato.
fn limpiar_estados(g: &Funcion) {
    if let Some(o) = g.caps.aer {
        let u = g.leer32(o + aer::UNC_ESTADO);
        if u != 0 && u != u32::MAX {
            g.escribir32(o + aer::UNC_ESTADO, u);
        }
        let c = g.leer32(o + aer::COR_ESTADO);
        if c != 0 && c != u32::MAX {
            g.escribir32(o + aer::COR_ESTADO, c);
        }
    }
    if let Some(o) = g.caps.pcie {
        let e = g.leer16(o + pcie::ESTADO_APARATO);
        if e != u16::MAX && e & 0xF != 0 {
            g.escribir16(o + pcie::ESTADO_APARATO, e & 0xF);
        }
    }
}

// --- Revisión ---------------------------------------------------------------------------

fn hilo(_dato: usize) {
    loop {
        let sondeo = PUERTOS.intentar_obtener().is_some_and(|p| p.iter().any(|x| matches!(x.mensajes, Mensajes::Ninguno)));
        let periodo = if sondeo { PERIODO_SONDEO_NS } else { PERIODO_NS };
        let plazo = crate::reloj::monotonico().saturating_add(periodo);
        let _ = TRABAJO.esperar_mientras(|| !PENDIENTE.load(Ordering::Acquire), plazo, Interrumpible::No);
        PENDIENTE.store(false, Ordering::Release);
        revisar();
    }
}

fn revisar() {
    let Some(puertos) = PUERTOS.intentar_obtener() else { return };
    for p in puertos {
        let Some(f) = funcion(p.indice) else { continue };
        let raiz = f.leer32(p.aer + aer::RAIZ_ESTADO);
        if raiz == u32::MAX {
            continue;
        }
        let fuente = f.leer32(p.aer + aer::FUENTE);
        let mut fatales: Vec<usize> = Vec::new();
        let mut vistos = 0usize;
        for g in funciones() {
            let i = g.indice;
            if i != p.indice && !desciende_de(i, p.indice) {
                continue;
            }
            if g.estado.lock().reiniciando {
                continue;
            }
            vistos += revisar_funcion(i, g, &mut fatales);
        }
        if raiz & aer::RAIZ_ESTADO_BITS != 0 {
            f.escribir32(p.aer + aer::RAIZ_ESTADO, raiz & aer::RAIZ_ESTADO_BITS);
            if vistos == 0 {
                crate::aviso!(
                    "aparatos: {} recibió mensajes de error (estado de raíz {:#x}; origen corregible {}, no corregible {}) sin estado en ninguna función de debajo",
                    f.direccion,
                    raiz,
                    Direccion::desde_id(f.direccion.segmento, fuente as u16),
                    Direccion::desde_id(f.direccion.segmento, (fuente >> 16) as u16)
                );
            }
        }
        let mut puentes: Vec<usize> = Vec::new();
        for i in fatales {
            let Some(g) = funcion(i) else { continue };
            let puente = if g.es_puente() { Some(i) } else { g.padre };
            match puente {
                Some(b) if !puentes.contains(&b) => {
                    puentes.push(b);
                    recuperar(b, i);
                }
                Some(_) => {}
                None => {
                    // Sin puente arriba: no hay enlace que reiniciar.
                    let vuelve = g.leer32(reg::FABRICANTE) != u32::MAX;
                    terminar_recuperacion(i, g, vuelve);
                }
            }
        }
    }
}

fn ids_de(f: &Funcion) -> u32 {
    u32::from(f.fabricante) | (u32::from(f.aparato) << 16)
}

/// Proceso dueño de la función (0 si no está entregada).
fn dueno(f: &Funcion) -> u64 {
    let est = f.estado.lock();
    if est.entregado { est.proceso } else { 0 }
}

fn escribir_nombres(texto: &mut alloc::string::String, bits: u32, nombres: &[(u32, &str)]) {
    use core::fmt::Write;
    let mut resto = bits;
    for &(bit, nombre) in nombres {
        if bits & bit != 0 {
            if !texto.is_empty() {
                texto.push_str(", ");
            }
            texto.push_str(nombre);
            resto &= !bit;
        }
    }
    if resto != 0 {
        if !texto.is_empty() {
            texto.push_str(", ");
        }
        let _ = write!(texto, "otros bits {:#x}", resto);
    }
}

/// Lee y limpia los errores de una función; los registra y avisa. Devuelve
/// cuántos tipos de error encontró; anota en `fatales` si hubo uno fatal.
fn revisar_funcion(i: usize, g: &'static Funcion, fatales: &mut Vec<usize>) -> usize {
    let Some(o_pcie) = g.caps.pcie else { return 0 };
    let mut corregible = 0u32;
    let mut no_corregible = 0u32;
    let mut fatal = false;
    let mut cabecera = [0u32; 4];
    let mut primero = 0u32;
    let mut severidad = 0u32;
    let estado = g.leer16(o_pcie + pcie::ESTADO_APARATO);
    if estado == u16::MAX {
        return 0;
    }
    if estado & 0xF != 0 {
        g.escribir16(o_pcie + pcie::ESTADO_APARATO, estado & 0xF);
    }
    match g.caps.aer {
        Some(o) => {
            let cor = g.leer32(o + aer::COR_ESTADO);
            if cor == u32::MAX {
                return 0;
            }
            let cor_mascara = g.leer32(o + aer::COR_MASCARA);
            if cor != 0 {
                g.escribir32(o + aer::COR_ESTADO, cor);
                corregible = cor & !cor_mascara;
                if corregible != 0 && tormenta(i) {
                    g.escribir32(o + aer::COR_MASCARA, cor_mascara | corregible);
                    crate::error!(
                        "aparatos: {} da más de {} errores corregibles por segundo; se taparon en su máscara ({:#x})",
                        g.direccion,
                        TORMENTA_POR_SEGUNDO,
                        corregible
                    );
                }
            }
            let unc = g.leer32(o + aer::UNC_ESTADO);
            if unc != 0 {
                let mascara = g.leer32(o + aer::UNC_MASCARA);
                severidad = g.leer32(o + aer::UNC_SEVERIDAD);
                primero = g.leer32(o + aer::CONTROL) & 0x1F;
                for (k, c) in cabecera.iter_mut().enumerate() {
                    *c = g.leer32(o + aer::CABECERA + 4 * k as u16);
                }
                g.escribir32(o + aer::UNC_ESTADO, unc);
                no_corregible = unc & !mascara;
                fatal = no_corregible & severidad != 0;
            }
        }
        None => {
            // Sin AER solo se sabe la clase, por el estado de aparato.
            if estado & 0b001 != 0 {
                corregible = DETALLE_SIN_AER | u32::from(estado & 0xF);
            }
            if estado & 0b110 != 0 {
                no_corregible = DETALLE_SIN_AER | u32::from(estado & 0xF);
                fatal = estado & 0b100 != 0;
            }
        }
    }
    let mut vistos = 0;
    let c = cuentas(i);
    if corregible != 0 {
        vistos += 1;
        if let Some(c) = c {
            c.corregibles.fetch_add(1, Ordering::Relaxed);
            c.ultimo_corregible.store(corregible, Ordering::Relaxed);
        }
        let mut nombres = alloc::string::String::new();
        if corregible & DETALLE_SIN_AER != 0 {
            nombres.push_str("sin AER: solo el estado de aparato");
        } else {
            escribir_nombres(&mut nombres, corregible, &NOMBRES_CORREGIBLES);
        }
        crate::aviso!(
            "aparatos: error de PCIe corregible en {} ({:04x}:{:04x}): {} (estado {:#x}, estado de aparato {:#x})",
            g.direccion,
            g.fabricante,
            g.aparato,
            nombres,
            corregible,
            estado
        );
        avisar(i, g, evento_aparato::ERROR_CORREGIBLE, corregible, 0);
    }
    if no_corregible != 0 {
        vistos += 1;
        if let Some(c) = c {
            if fatal {
                c.fatales.fetch_add(1, Ordering::Relaxed);
            } else {
                c.no_fatales.fetch_add(1, Ordering::Relaxed);
            }
            c.ultimo_no_corregible.store(no_corregible, Ordering::Relaxed);
            for (k, v) in cabecera.iter().enumerate() {
                c.ultima_cabecera[k].store(*v, Ordering::Relaxed);
            }
        }
        let mut nombres = alloc::string::String::new();
        if no_corregible & DETALLE_SIN_AER != 0 {
            nombres.push_str("sin AER: solo el estado de aparato");
        } else {
            escribir_nombres(&mut nombres, no_corregible, &NOMBRES_NO_CORREGIBLES);
        }
        crate::error!(
            "aparatos: error de PCIe NO corregible {} en {} ({:04x}:{:04x}), dueño {}: {} (estado {:#x}, severidad {:#x}, primer error bit {}, encabezado {:08x} {:08x} {:08x} {:08x}, estado de aparato {:#x}){}",
            if fatal { "FATAL" } else { "no fatal" },
            g.direccion,
            g.fabricante,
            g.aparato,
            dueno(g),
            nombres,
            no_corregible,
            severidad,
            primero,
            cabecera[0],
            cabecera[1],
            cabecera[2],
            cabecera[3],
            estado,
            if fatal { "; se reinicia el enlace" } else { "" }
        );
        avisar(i, g, evento_aparato::ERROR_NO_CORREGIBLE, no_corregible, if fatal { 1 << 63 } else { 0 });
        if fatal {
            fatales.push(i);
        }
    }
    vistos
}

/// Cuenta un corregible en la ventana de la función; `true` si pasó la tormenta.
fn tormenta(i: usize) -> bool {
    let Some(c) = cuentas(i) else { return false };
    let segundo = (crate::reloj::monotonico() / 1_000_000_000) as u64;
    let anterior = c.ventana.load(Ordering::Relaxed);
    let cuenta = if anterior >> 32 == segundo { (anterior & 0xFFFF_FFFF) as u32 + 1 } else { 1 };
    c.ventana.store((segundo << 32) | u64::from(cuenta), Ordering::Relaxed);
    cuenta == TORMENTA_POR_SEGUNDO + 1
}

/// Avisa a los suscritos de `AparatoEventos` y al dueño suscrito.
fn avisar(i: usize, g: &Funcion, evento: u32, detalle: u32, extra: u64) {
    let proceso = dueno(g);
    let datos = presencia::avisar(evento, g.direccion, ids_de(g), detalle, proceso | extra);
    avisar_dueno(i, g, datos);
}

fn avisar_dueno(i: usize, g: &Funcion, mut datos: [u64; 4]) {
    let (entregado, aparato) = {
        let est = g.estado.lock();
        (est.entregado, est.aparato)
    };
    let mut lista = SUSCRIPCIONES_DUENO.lock();
    lista.retain_mut(|s| {
        if s.puerto.esta_cerrado() {
            return false;
        }
        if s.indice != i {
            return true;
        }
        if !entregado || s.aparato != aparato {
            // La entrega terminó: la suscripción terminó con ella.
            return false;
        }
        s.secuencia += 1;
        datos[1] = s.secuencia;
        !matches!(
            s.puerto.encolar_usuario(Paquete { clave: s.clave, tipo: paquete::APARATO, estado: 0, datos }),
            Err(Error::EstadoIncorrecto)
        )
    });
}

/// `AparatoErrores`: el dueño suscribe `puerto` a los errores de su aparato.
/// Devuelve 0: los avisos traen en `datos[1]` una secuencia propia de la
/// suscripción que empieza en 1.
pub fn suscribir_dueno(a: &Aparato, puerto: Arc<Puerto>, clave: u64) -> Result<u64, Error> {
    let indice = a.indice();
    a.funcion().estado.lock().vigente(a.id())?;
    let mut lista = SUSCRIPCIONES_DUENO.lock();
    lista.retain(|s| !s.puerto.esta_cerrado());
    if lista.len() >= MAX_SUSCRIPCIONES {
        return Err(Error::SinRecursos);
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(SuscripcionDueno { indice, aparato: a.id(), puerto, clave, secuencia: 0 });
    Ok(0)
}

// --- Recuperación ------------------------------------------------------------------------

/// Reinicia el bus secundario del puente `b` tras un error fatal de `fuente`:
/// marca y aquieta lo de debajo, reinicia, espera a que cada función vuelva
/// con los mismos identificadores y le escribe su configuración guardada.
fn recuperar(b: usize, fuente: usize) {
    let Some(p) = funcion(b) else { return };
    let _topologia = caliente::tomar();
    if p.ausente() || caliente::enlace_cortado(p) {
        crate::aviso!("aparatos: el enlace de {} está cortado; lo que había debajo lo revisa la vigilancia de ranuras", p.direccion);
        caliente::pedir_revision();
        return;
    }
    let debajo: Vec<usize> = funciones().map(|g| g.indice).filter(|&k| desciende_de(k, b)).collect();
    let mut marcadas: Vec<usize> = Vec::new();
    for &k in &debajo {
        let Some(g) = funcion(k) else { continue };
        let mut est = g.estado.lock();
        if est.reiniciando {
            drop(est);
            crate::error!("aparatos: no se reinicia el enlace de {}: {} ya se está reiniciando", p.direccion, g.direccion);
            for &m in &marcadas {
                if let Some(h) = funcion(m) {
                    h.estado.lock().reiniciando = false;
                }
            }
            return;
        }
        est.reiniciando = true;
        if est.entregado {
            interrupcion::revocar_todas(g, &mut est);
        }
        drop(est);
        g.apagar_bus_maestro();
        marcadas.push(k);
    }
    let puerto = PUERTOS.intentar_obtener().and_then(|l| l.iter().find(|x| x.indice == b));
    if let Some(x) = puerto {
        p.escribir32(x.aer + aer::RAIZ_COMANDO, 0);
    }
    crate::error!(
        "aparatos: reinicio del enlace de {} ({} funciones debajo) por el error fatal de {}",
        p.direccion,
        debajo.len(),
        funcion(fuente).map_or(p.direccion, |f| f.direccion)
    );
    p.modificar16(reg::CONTROL_PUENTE, 0, control_puente::REINICIO_SECUNDARIO);
    dormir_ns(2_000_000);
    p.modificar16(reg::CONTROL_PUENTE, control_puente::REINICIO_SECUNDARIO, 0);
    dormir_ns(ESPERA_ENLACE_NS);

    let mut resultados: Vec<(usize, bool)> = Vec::new();
    let mut esperado_total = 0u64;
    for &k in &debajo {
        let Some(g) = funcion(k) else { continue };
        // Una función virtual lee todo unos en su fabricante por especificación.
        let volvio = || if g.virtual_de.is_some() { super::aparato::responde(g) } else { g.leer32(reg::FABRICANTE) == g.identidad.ids };
        while !volvio() && esperado_total < PLAZO_VUELTA_NS {
            dormir_ns(10_000_000);
            esperado_total += 10_000_000;
        }
        let vuelve = volvio();
        if vuelve {
            g.reponer_config();
            let entregado = g.estado.lock().entregado;
            if entregado {
                // Como al entregarlo: decodifica, sin bus maestro ni INTx.
                g.modificar16(
                    reg::COMANDO,
                    comando::BUS_MAESTRO | comando::ES | comando::MEMORIA,
                    g.decodificacion_necesaria() | comando::SIN_INTX,
                );
            }
            preparar_funcion(g);
        }
        if resultados.try_reserve(1).is_ok() {
            resultados.push((k, vuelve));
        }
    }
    // El reinicio deja errores propios (caída del enlace): se limpian.
    limpiar_estados(p);
    for &k in &debajo {
        if let Some(g) = funcion(k) {
            limpiar_estados(g);
        }
    }
    if let Some(x) = puerto {
        p.escribir32(x.aer + aer::RAIZ_ESTADO, aer::RAIZ_ESTADO_BITS);
        p.escribir32(x.aer + aer::RAIZ_COMANDO, aer::RAIZ_TODOS);
    }
    for &m in &marcadas {
        if let Some(h) = funcion(m) {
            h.estado.lock().reiniciando = false;
        }
    }
    let mut perdidas = false;
    for (k, vuelve) in resultados {
        if let Some(g) = funcion(k) {
            perdidas |= !vuelve;
            terminar_recuperacion(k, g, vuelve);
        }
    }
    if fuente == b {
        terminar_recuperacion(b, p, !perdidas);
    }
    if perdidas {
        caliente::pedir_revision();
    }
}

fn terminar_recuperacion(i: usize, g: &Funcion, vuelve: bool) {
    if let Some(c) = cuentas(i) {
        if vuelve {
            c.recuperaciones.fetch_add(1, Ordering::Relaxed);
        } else {
            c.perdidas.fetch_add(1, Ordering::Relaxed);
        }
    }
    if vuelve {
        crate::info!("aparatos: {} volvió tras el reinicio del enlace, con su configuración guardada", g.direccion);
    } else {
        crate::error!("aparatos: {} no volvió tras el reinicio del enlace: se perdió", g.direccion);
    }
    avisar(i, g, evento_aparato::RECUPERACION, u32::from(vuelve), 0);
}

// --- Consulta ------------------------------------------------------------------------

/// `ErroresAer`: registros actuales (solo lectura) y cuentas de la función.
pub fn estado(d: Direccion) -> Result<EstadoAer, Error> {
    let i = super::buscar(d).ok_or(Error::NoEncontrado)?;
    let f = funcion(i).ok_or(Error::NoEncontrado)?;
    let mut e = EstadoAer {
        direccion: d.empacada(),
        presente: u8::from(f.caps.aer.is_some()),
        tipo_puerto: f.caps.tipo_puerto,
        ..EstadoAer::default()
    };
    if let Some(o) = f.caps.pcie {
        e.estado_aparato = u32::from(f.leer16(o + pcie::ESTADO_APARATO));
    }
    if let Some(o) = f.caps.aer {
        e.no_corregibles = f.leer32(o + aer::UNC_ESTADO);
        e.mascara_no_corregibles = f.leer32(o + aer::UNC_MASCARA);
        e.severidad = f.leer32(o + aer::UNC_SEVERIDAD);
        e.corregibles = f.leer32(o + aer::COR_ESTADO);
        e.mascara_corregibles = f.leer32(o + aer::COR_MASCARA);
        e.control = f.leer32(o + aer::CONTROL);
        for k in 0..4 {
            e.cabecera[k] = f.leer32(o + aer::CABECERA + 4 * k as u16);
        }
        if f.caps.tipo_puerto == PUERTO_RAIZ {
            e.raiz_comando = f.leer32(o + aer::RAIZ_COMANDO);
            e.raiz_estado = f.leer32(o + aer::RAIZ_ESTADO);
            e.fuente = f.leer32(o + aer::FUENTE);
        }
    }
    e.interrupcion = PUERTOS
        .intentar_obtener()
        .and_then(|l| l.iter().find(|p| p.indice == i))
        .map_or(interrupcion_aer::NINGUNA, PuertoRaiz::modo);
    if let Some(c) = cuentas(i) {
        e.nativo = u8::from(c.nativo.load(Ordering::Relaxed));
        e.ultimo_corregible = c.ultimo_corregible.load(Ordering::Relaxed);
        e.ultimo_no_corregible = c.ultimo_no_corregible.load(Ordering::Relaxed);
        for k in 0..4 {
            e.ultima_cabecera[k] = c.ultima_cabecera[k].load(Ordering::Relaxed);
        }
        e.corregibles_vistos = c.corregibles.load(Ordering::Relaxed);
        e.no_fatales_vistos = c.no_fatales.load(Ordering::Relaxed);
        e.fatales_vistos = c.fatales.load(Ordering::Relaxed);
        e.recuperaciones = c.recuperaciones.load(Ordering::Relaxed);
        e.perdidas = c.perdidas.load(Ordering::Relaxed);
    }
    Ok(e)
}

/// Interrupciones de AER recibidas desde el arranque.
pub fn interrupciones() -> u64 {
    INTERRUPCIONES.load(Ordering::Relaxed)
}
