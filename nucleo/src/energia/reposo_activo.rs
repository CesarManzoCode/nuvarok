//! Reposo activo: la «suspensión moderna» (S0 de baja energía, S0ix, S0i3).
//!
//! El sistema no entra a ningún estado S: se detiene todo lo que corre, los
//! procesadores van a su reposo más hondo y la plataforma, al ver que todo
//! está quieto, apaga lo demás por su cuenta. La memoria y el reloj siguen.
//!
//! # Secuencia (en el hilo que lo pide)
//! 1. Aviso a los programas y espera de su conformidad, como en S3: los
//!    controladores dejan quietos sus aparatos.
//! 2. `_DSM` del coordinador: pantalla apagada.
//! 3. Se congelan los hilos de todos los procesos.
//! 4. Alarma, y solo quedan habilitados los eventos que despiertan
//!    (`eventos::habilitar_reposo_activo`).
//! 5. `_DSM`: entrada al sueño y a la baja energía.
//! 6. Los procesadores quedan sin nada que correr: su hilo inactivo elige el
//!    estado más hondo, y como el reloj no tiene tic, duermen hasta que llegue
//!    un evento. Uno que no despierta (cargó la batería, se cerró la tapa) se
//!    atiende en el hilo «energia» y se vuelve a dormir.
//! 7. Al despertar, todo en orden inverso.
//!
//! # Coordinador
//! El firmware lo ofrece como un aparato PNP0D80 con `_DSM`; el UUID que
//! contesta dice de quién es. Cada función se llama solo si su
//! máscara (función 0) la anuncia. Si el del fabricante y el general de
//! Microsoft tienen el mismo aviso, se manda el del fabricante.
//!
//! # Cuánto se logró
//! La tabla LPIT (Intel) da contadores de cuánto estuvo quieta la plataforma:
//! se leen antes y después. Que no avancen quiere decir que algo no la dejó.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use comun::aparatos_acpi::InfoReposoActivo;
use comun::llamadas::{Error, PLAZO_INFINITO, evento_energia};

use super::eventos::{self, SinConformidad};
use super::{hibernacion, reposo, suspension};
use crate::acpi::aml::{self, Valor};
use crate::acpi::fadt::{self, DireccionGenerica};
use crate::sinc::{Candado, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Por qué se salió.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Causa {
    BotonEncendido = 1,
    BotonReposo,
    Tapa,
    Alarma,
    /// Un aparato con el despertar armado.
    Aparato,
}

impl Causa {
    fn nombre(codigo: u32) -> &'static str {
        match codigo {
            1 => "botón de encendido",
            2 => "botón de reposo",
            3 => "tapa",
            4 => "alarma",
            5 => "un aparato",
            _ => "nada",
        }
    }
}

static EN_REPOSO: AtomicBool = AtomicBool::new(false);
/// `Causa` que lo terminó (0 = ninguna todavía).
static CAUSA: AtomicU32 = AtomicU32::new(0);
static DESPERTO: ColaEspera = ColaEspera::nueva();

/// `true` mientras el sistema está en reposo activo.
pub fn en_reposo() -> bool {
    EN_REPOSO.load(Ordering::Acquire)
}

/// Termina el reposo activo, si lo hay. Desde cualquier contexto.
pub fn despertar(causa: Causa) {
    if en_reposo() && CAUSA.compare_exchange(0, causa as u32, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        DESPERTO.despertar_todos();
    }
}

// --- Coordinador (`_DSM`) -------------------------------------------------------------------

/// UUID con los bytes en el orden de `ToUUID`.
const UUID_INTEL: [u8; 16] =
    [0xa0, 0x40, 0xeb, 0xc4, 0xd2, 0x6c, 0xe2, 0x11, 0xbc, 0xfd, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66];
const UUID_AMD: [u8; 16] =
    [0x52, 0x24, 0xf3, 0xe3, 0xbc, 0xfe, 0xce, 0x43, 0x90, 0x39, 0x93, 0x21, 0x22, 0xd3, 0x77, 0x21];
const UUID_GENERAL: [u8; 16] =
    [0x56, 0x0d, 0xe0, 0x11, 0x64, 0xce, 0xce, 0x47, 0x83, 0x7b, 0x1f, 0x89, 0x8f, 0x9a, 0xa4, 0x61];

/// El general, y los que lo son aunque no declaren el general en su `_CID`.
const IDENTIFICADORES: [&str; 4] = ["PNP0D80", "INT33A1", "AMDI0005", "AMDI0007"];

/// Los avisos, en el orden en que se mandan al entrar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aviso {
    PantallaApagada,
    EntraAlSueno,
    EntraABajaEnergia,
    SaleDeBajaEnergia,
    SaleDelSueno,
    PantallaEncendida,
}

const COORDINADOR_NINGUNO: u32 = 0;
const COORDINADOR_INTEL: u32 = 1;
const COORDINADOR_AMD: u32 = 2;
const COORDINADOR_GENERAL: u32 = 3;

impl Aviso {
    /// Función del UUID general de Microsoft. Intel usa los mismos números
    /// para los cuatro que tiene.
    fn general(self) -> u32 {
        match self {
            Aviso::PantallaApagada => 3,
            Aviso::PantallaEncendida => 4,
            Aviso::EntraABajaEnergia => 5,
            Aviso::SaleDeBajaEnergia => 6,
            Aviso::EntraAlSueno => 7,
            Aviso::SaleDelSueno => 8,
        }
    }

    fn del_fabricante(self, coordinador: u32) -> Option<u32> {
        match (coordinador, self) {
            (_, Aviso::EntraAlSueno | Aviso::SaleDelSueno) => None,
            (COORDINADOR_INTEL, a) => Some(a.general()),
            (COORDINADOR_AMD, Aviso::EntraABajaEnergia) => Some(2),
            (COORDINADOR_AMD, Aviso::SaleDeBajaEnergia) => Some(3),
            (COORDINADOR_AMD, Aviso::PantallaApagada) => Some(4),
            (COORDINADOR_AMD, Aviso::PantallaEncendida) => Some(5),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Coordinador {
    tipo: u32,
    ruta: String,
    revision: u64,
    funciones: u32,
    generales: u32,
}

static COORDINADOR: Una<Coordinador> = Una::new();

fn buscar_coordinador() -> Coordinador {
    let mut c = Coordinador::default();
    for ruta in aml::aparatos_con_id(&IDENTIFICADORES) {
        let generales = aml::funciones_dsm(&ruta, &UUID_GENERAL, 0);
        for (tipo, uuid) in [(COORDINADOR_AMD, &UUID_AMD), (COORDINADOR_INTEL, &UUID_INTEL)] {
            // Los de AMD más nuevos solo contestan a la revisión 2.
            let revisiones: &[u64] = if tipo == COORDINADOR_AMD { &[0, 2] } else { &[0] };
            let hallada = revisiones.iter().map(|&r| (r, aml::funciones_dsm(&ruta, uuid, r))).find(|x| x.1 != 0);
            if let Some((revision, funciones)) = hallada {
                return Coordinador { tipo, ruta, revision, funciones, generales };
            }
        }
        if generales != 0 && c.tipo == COORDINADOR_NINGUNO {
            c = Coordinador { tipo: COORDINADOR_GENERAL, ruta, revision: 0, funciones: 0, generales };
        }
    }
    c
}

/// Manda un aviso al coordinador. Un fallo no detiene la entrada: se muestra.
fn avisar(aviso: Aviso) {
    let Some(c) = COORDINADOR.intentar_obtener() else { return };
    let uuid = if c.tipo == COORDINADOR_AMD { &UUID_AMD } else { &UUID_INTEL };
    let propia = aviso.del_fabricante(c.tipo).filter(|f| c.funciones & (1 << f) != 0);
    let (uuid, revision, funcion) = match propia {
        Some(f) => (uuid, c.revision, f),
        None if c.generales & (1 << aviso.general()) != 0 => (&UUID_GENERAL, 0, aviso.general()),
        None => return,
    };
    if let Err(e) = aml::dsm(&c.ruta, uuid, revision, u64::from(funcion), Valor::Paquete(Vec::new())) {
        crate::error!("energía: la función {} del _DSM de {} falló: {}", funcion, c.ruta, e);
    }
}

// --- Contadores (LPIT) ------------------------------------------------------------------------

const LARGO_CABECERA: usize = 36;
/// Descriptor de estado que se entra con una instrucción del procesador.
const TIPO_INSTRUCCION: u32 = 0;
const LARGO_DESCRIPTOR: usize = 56;
const LPIT_DESHABILITADO: u32 = 1 << 0;
const LPIT_SIN_CONTADOR: u32 = 1 << 1;
/// Espacio «hardware fijo»: el contador es un MSR.
const ESPACIO_FFH: u8 = 0x7F;

struct Contador {
    registro: DireccionGenerica,
    /// Cuentas por segundo.
    frecuencia: u64,
    residencia_us: u32,
}

static CONTADORES: Una<Vec<Contador>> = Una::new();

fn leer_lpit() -> Vec<Contador> {
    let mut contadores = Vec::new();
    let Some(t) = crate::acpi::tabla(*b"LPIT", 0) else { return contadores };
    let mut resto = t.get(LARGO_CABECERA..).unwrap_or(&[]);
    let n32 = |b: &[u8], i: usize| b.get(i..i + 4).and_then(|x| x.try_into().ok()).map(u32::from_le_bytes);
    while let (Some(tipo), Some(largo)) = (n32(resto, 0), n32(resto, 4)) {
        let Some(d) = resto.get(..largo as usize).filter(|d| d.len() >= 8) else {
            crate::error!("energía: la tabla LPIT tiene un descriptor de {} bytes que no cabe", largo);
            break;
        };
        resto = &resto[d.len()..];
        if tipo != TIPO_INSTRUCCION || d.len() < LARGO_DESCRIPTOR {
            continue;
        }
        let banderas = n32(d, 12).unwrap_or(LPIT_DESHABILITADO);
        if banderas & (LPIT_DESHABILITADO | LPIT_SIN_CONTADOR) != 0 {
            continue;
        }
        let Some(registro) = DireccionGenerica::desde_bytes(&d[36..48]) else { continue };
        let frecuencia = u64::from(n32(d, 48).unwrap_or(0)) | (u64::from(n32(d, 52).unwrap_or(0)) << 32);
        contadores.push(Contador { registro, frecuencia, residencia_us: n32(d, 28).unwrap_or(0) });
    }
    contadores.sort_by_key(|c| c.residencia_us);
    contadores
}

/// El contador del estado más hondo que se deja leer.
fn contador_hondo() -> Option<(&'static Contador, u64)> {
    CONTADORES.intentar_obtener()?.iter().rev().find_map(|c| {
        let valor = if c.registro.espacio == ESPACIO_FFH {
            crate::cpu::msr::leer(0, u32::try_from(c.registro.direccion).ok()?).ok()?
        } else {
            c.registro.leer().ok()?
        };
        Some((c, valor))
    })
}

fn cuentas_a_ns(c: &Contador, antes: u64, despues: u64) -> u64 {
    let bits = u32::from(c.registro.ancho_bits).clamp(1, 64);
    let mascara = if bits == 64 { u64::MAX } else { (1 << bits) - 1 };
    let cuentas = despues.wrapping_sub(antes) & mascara;
    if c.frecuencia == 0 {
        return crate::reloj::tsc_a_ns(cuentas);
    }
    u64::try_from(u128::from(cuentas) * 1_000_000_000 / u128::from(c.frecuencia)).unwrap_or(u64::MAX)
}

// --- Entrada y salida ---------------------------------------------------------------------

static CUENTAS: Candado<InfoReposoActivo> = Candado::new(InfoReposoActivo {
    preferido: 0,
    coordinador: 0,
    funciones_fabricante: 0,
    funciones_generales: 0,
    contadores: 0,
    reservado: 0,
    entradas: 0,
    ns_total: 0,
    ns_ultima: 0,
    ns_hondo_ultima: 0,
    ns_hondo_total: 0,
});

/// La suspensión automática es esta: la FADT dice que ahorra tanto o más que
/// S3, o no hay S3.
pub fn preferido() -> bool {
    fadt::fadt().is_some_and(|f| f.bajo_consumo_s0()) || !suspension::disponible()
}

/// `AcpiReposoInfo`.
pub fn info() -> InfoReposoActivo {
    let mut i = *CUENTAS.lock();
    i.preferido = u32::from(preferido());
    if let Some(c) = COORDINADOR.intentar_obtener() {
        i.coordinador = c.tipo;
        i.funciones_fabricante = c.funciones;
        i.funciones_generales = c.generales;
    }
    i.contadores = CONTADORES.intentar_obtener().map_or(0, |c| c.len() as u32);
    i
}

/// Lee el coordinador y los contadores. Con el intérprete y los hilos listos.
pub fn iniciar() {
    let c = buscar_coordinador();
    let contadores = leer_lpit();
    if c.tipo != COORDINADOR_NINGUNO || !contadores.is_empty() || preferido() {
        crate::info!(
            "energía: reposo activo {}: coordinador {} (funciones {:#x} y {:#x}), {} contadores en la LPIT",
            if preferido() { "preferido" } else { "disponible" },
            if c.ruta.is_empty() { "ninguno" } else { c.ruta.as_str() },
            c.funciones,
            c.generales,
            contadores.len()
        );
    }
    let _ = COORDINADOR.iniciar(c);
    let _ = CONTADORES.iniciar(contadores);
}

/// Entra y vuelve cuando algo despierta al sistema. Contexto de hilo.
pub fn suspender(despertar_segundos: u32) -> Result<(), Error> {
    let turno = suspension::tomar_turno()?;
    let generacion = suspension::nueva_generacion(&turno);
    let propio = crate::tareas::proceso_actual().map_or(0, |p| p.id());
    crate::info!("energía: reposo activo pedido; aviso a los programas");
    if let Err(e) = eventos::procesos_suscritos().and_then(|p| suspension::detener_respaldo(&p)) {
        crate::aviso!("energía: se sigue con el reposo activo con memoria sin traer de su respaldo ({:?})", e);
    }
    let conformes = eventos::avisar_suspension(generacion, propio);
    if let Err(motivo) = conformes {
        let error = match motivo {
            SinConformidad::Vencido(nombres) => {
                crate::error!("energía: reposo activo cancelado: no confirmaron a tiempo: {:?}", nombres);
                Error::PlazoVencido
            }
            SinConformidad::Error(e) => {
                crate::aviso!("energía: reposo activo cancelado mientras se esperaba a los programas: {:?}", e);
                e
            }
        };
        terminar(evento_energia::REANUDADO);
        return Err(error);
    }

    avisar(Aviso::PantallaApagada);
    crate::aparatos::despertar::armar(0);
    let resultado = con_todo_congelado(propio, despertar_segundos);
    crate::aparatos::despertar::desarmar();
    avisar(Aviso::PantallaEncendida);
    let bits = match resultado {
        Ok(causa) if causa == Causa::Alarma as u32 => evento_energia::REANUDADO | evento_energia::ALARMA_RELOJ,
        _ => evento_energia::REANUDADO,
    };
    terminar(bits);
    resultado.map(|_| ())
}

fn terminar(bits: u32) {
    eventos::terminar_aviso();
    eventos::entregar(bits);
    eventos::revisar_notificaciones();
}

/// Congela, duerme y descongela. Devuelve la causa del despertar.
fn con_todo_congelado(propio: u64, despertar_segundos: u32) -> Result<u32, Error> {
    // Al soltar las suspensiones, todo vuelve a correr.
    let (suspensiones, procesos) = hibernacion::congelar(&[propio])?;
    // También los demás hilos de quien lo pide.
    let mut hermanos = Vec::new();
    if let Some(p) = crate::tareas::proceso_actual() {
        let yo = crate::tareas::hilo_actual().id();
        for h in p.hilos()?.iter().filter(|h| h.id() != yo) {
            if let Ok(s) = h.suspender() {
                hermanos.push(s);
            }
        }
    }
    crate::info!("energía: entrando al reposo activo con {} procesos congelados", procesos);
    let resultado = dormir(despertar_segundos);
    drop(hermanos);
    drop(suspensiones);
    resultado
}

fn dormir(despertar_segundos: u32) -> Result<u32, Error> {
    let con_alarma = despertar_segundos > 0;
    // El reloj de tiempo real despierta aunque la plataforma apague los
    // temporizadores del procesador; si no se puede usar, queda el plazo.
    let alarma_fija = con_alarma
        && match crate::reloj::rtc::programar_alarma(despertar_segundos) {
            Ok(()) => true,
            Err(e) => {
                crate::aviso!("energía: sin alarma del reloj de tiempo real ({:?}); se usa el temporizador del procesador", e);
                false
            }
        };
    CAUSA.store(0, Ordering::Release);
    EN_REPOSO.store(true, Ordering::Release);
    let resultado = eventos::habilitar_reposo_activo(alarma_fija);
    let causa = match resultado {
        Ok(()) => Ok(esperar_causa(despertar_segundos)),
        Err(e) => {
            crate::error!("energía: no se pudieron preparar los eventos que despiertan: {:?}", e);
            Err(e)
        }
    };
    EN_REPOSO.store(false, Ordering::Release);
    if let Err(e) = crate::cpu::registros::sin_interrupciones(eventos::volver_a_marcha) {
        crate::error!("energía: no se pudieron volver a habilitar los eventos en marcha: {:?}", e);
    }
    if alarma_fija && let Err(e) = crate::reloj::rtc::cancelar_alarma() {
        crate::aviso!("energía: no se pudo cancelar la alarma del reloj: {:?}", e);
    }
    causa
}

fn esperar_causa(despertar_segundos: u32) -> u32 {
    avisar(Aviso::EntraAlSueno);
    avisar(Aviso::EntraABajaEnergia);
    let antes = contador_hondo();
    let inicio = crate::reloj::monotonico();
    let plazo = if despertar_segundos == 0 {
        PLAZO_INFINITO
    } else {
        inicio.saturating_add(i64::from(despertar_segundos) * 1_000_000_000)
    };
    reposo::fijar_hondo(true);
    let espera = DESPERTO.esperar_mientras(|| CAUSA.load(Ordering::Acquire) == 0, plazo, Interrumpible::No);
    reposo::fijar_hondo(false);
    if espera == Err(Error::PlazoVencido) {
        despertar(Causa::Alarma);
    }
    let causa = CAUSA.load(Ordering::Acquire);
    let dormido = crate::reloj::monotonico().saturating_sub(inicio).max(0) as u64;
    let hondo = match (antes, contador_hondo()) {
        (Some((c, a)), Some((_, d))) => Some(cuentas_a_ns(c, a, d)),
        _ => None,
    };
    avisar(Aviso::SaleDeBajaEnergia);
    avisar(Aviso::SaleDelSueno);
    {
        let mut c = CUENTAS.lock();
        c.entradas = c.entradas.saturating_add(1);
        c.ns_ultima = dormido;
        c.ns_total = c.ns_total.saturating_add(dormido);
        c.ns_hondo_ultima = hondo.unwrap_or(0);
        c.ns_hondo_total = c.ns_hondo_total.saturating_add(hondo.unwrap_or(0));
    }
    match hondo {
        Some(0) => crate::aviso!(
            "energía: salió del reposo activo por {} a los {} ms, y la plataforma nunca llegó a su estado más hondo: algo siguió activo",
            Causa::nombre(causa),
            dormido / 1_000_000
        ),
        Some(ns) => crate::info!(
            "energía: salió del reposo activo por {} a los {} ms ({} ms en el estado más hondo)",
            Causa::nombre(causa),
            dormido / 1_000_000,
            ns / 1_000_000
        ),
        None => crate::info!("energía: salió del reposo activo por {} a los {} ms", Causa::nombre(causa), dormido / 1_000_000),
    }
    causa
}
