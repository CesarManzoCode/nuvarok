//! Machine check en cada CPU: configuración de los bancos, sondeo periódico,
//! interrupción de umbral y de errores diferidos, y la cola de registros.
//!
//! Todo lo de aquí corre con las interrupciones apagadas (llamada remota,
//! temporizador o interrupción) y no pide memoria: solo lee y escribe MSR de
//! esta CPU y deja copias crudas en `COLA`. El hilo «errores» (`super`)
//! decodifica, cuenta, registra y avisa.
//!
//! # Registros (AMD64 vol. 2 cap. 9; PPR de la familia 19h, SMCA)
//! - `MCG_CAP` (0x179): bits 7:0 cantidad de bancos, bit 8 existe `MCG_CTL`.
//! - `MCG_CTL` (0x17B): todo en 1 habilita la notificación de cada banco.
//! - Banco `b` de SMCA: `0xC000_2000 + 0x10·b` + 0 `CTL`, 1 `STATUS`, 2 `ADDR`,
//!   3 `MISC0`, 4 `CONFIG`, 5 `IPID`, 6 `SYND`, 8 `DESTAT`, 9 `DEADDR`.
//! - `MCA_CONFIG`: bit 5 admite elegir el tipo de interrupción de diferidos,
//!   bits 38:37 ese tipo (01 = APIC), bit 10 hay interrupción de umbral, bit 40
//!   la habilita, bit 32 `McaX` (el sistema conoce los registros de SMCA).
//! - `MCA_MISC0`: bit 63 válido, 62 hay contador, 61 bloqueado (del firmware),
//!   51 contador habilitado, 50:49 tipo de interrupción (01 = APIC), 48
//!   desborde, 43:32 contador (interrumpe al pasar de 0xFFF).
//! - Banco `b` sin SMCA: `0x400 + 4·b` + 0 `CTL`, 1 `STATUS`, 2 `ADDR`, 3 `MISC`.
//!   En las familias 10h a 16h de AMD ese `MISC` tiene el mismo contador de
//!   umbral, con la LVT extendida en los bits 55:52.
//! - Intel (I-061): `MCi_CTL2` (`0x280 + b`) bit 30 pide la interrupción de
//!   corregidos (CMCI) y bits 14:0 su umbral. Un banco que comparten varias CPU
//!   es de la primera que pone el bit: las demás lo leen ya puesto.
//! - `MCG_EXT_CTL` (0x4D0) bit 0: los machine check de una sola CPU le llegan
//!   solo a ella (LMCE), si el firmware lo permite en `FEAT_CTL` (0x3A).
//! - `MCA_INTR_CFG` (0xC000_0410), solo se lee: bits 15:12 la LVT extendida del
//!   APIC del umbral, bits 7:4 la de los errores diferidos (las elige el firmware).

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::{apei, bancos};
use crate::cpu::msr as msr_reparado;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, cpuid, cr4};
use crate::reloj::temporizadores::Temporizador;
use crate::sinc::Candado;

const MSR_MCG_CAP: u32 = 0x179;
const MSR_MCG_CTL: u32 = 0x17B;
const MSR_MCA_INTR_CFG: u32 = 0xC000_0410;
const MSR_MCG_EXT_CTL: u32 = 0x4D0;
const MSR_FEAT_CTL: u32 = 0x3A;
/// `MCi_CTL2` del banco 0.
const MSR_CTL2: u32 = 0x280;

/// `MCG_CAP`: hay CMCI, hay LMCE.
const CAP_CMCI: u64 = 1 << 10;
const CAP_LMCE: u64 = 1 << 27;
/// `FEAT_CTL`: cerrado por el firmware, con LMCE permitido.
const FEAT_LMCE: u64 = 1 << 0 | 1 << 20;
const CTL2_CMCI: u64 = 1 << 30;
const CTL2_UMBRAL: u64 = 0x7FFF;

const CTL: u32 = 0;
const STATUS: u32 = 1;
const ADDR: u32 = 2;
const MISC0: u32 = 3;
const CONFIG: u32 = 4;
const IPID: u32 = 5;
const SYND: u32 = 6;
const DESTAT: u32 = 8;
const DEADDR: u32 = 9;

pub(super) const ST_VAL: u64 = 1 << 63;
pub(super) const ST_OVER: u64 = 1 << 62;
pub(super) const ST_UC: u64 = 1 << 61;
pub(super) const ST_EN: u64 = 1 << 60;
pub(super) const ST_MISCV: u64 = 1 << 59;
pub(super) const ST_ADDRV: u64 = 1 << 58;
pub(super) const ST_PCC: u64 = 1 << 57;
pub(super) const ST_SYNDV: u64 = 1 << 53;
pub(super) const ST_DIFERIDO: u64 = 1 << 44;

const CONFIG_MCAX: u64 = 1 << 32;
const CONFIG_ADMITE_TIPO_DIFERIDO: u64 = 1 << 5;
const CONFIG_TIPO_DIFERIDO: u64 = 0b11 << 37;
const CONFIG_DIFERIDO_APIC: u64 = 0b01 << 37;
const CONFIG_HAY_UMBRAL: u64 = 1 << 10;
const CONFIG_UMBRAL_HABILITADO: u64 = 1 << 40;

const MISC_VALIDO: u64 = 1 << 63;
const MISC_CONTADOR: u64 = 1 << 62;
const MISC_BLOQUEADO: u64 = 1 << 61;
const MISC_CONTADOR_HABILITADO: u64 = 1 << 51;
const MISC_TIPO_INTERRUPCION: u64 = 0b11 << 49;
const MISC_INTERRUPCION_APIC: u64 = 0b01 << 49;
const MISC_DESBORDE: u64 = 1 << 48;
const MISC_CUENTA: u64 = 0xFFF << 32;
const CUENTA_MAXIMA: u64 = 0xFFF;

/// Errores corregidos por banco antes de que el umbral interrumpa.
const UMBRAL: u64 = 16;
/// Umbral cuando un banco interrumpe demasiado seguido (tormenta).
const UMBRAL_TORMENTA: u64 = CUENTA_MAXIMA;
/// Interrupciones por segundo en una CPU que se consideran tormenta.
const TORMENTA_POR_SEGUNDO: u32 = 50;
/// Bancos que se leen como mucho.
pub(super) const MAX_BANCOS: usize = 32;
/// Periodo del sondeo en cada CPU.
pub(super) const PERIODO_SONDEO_NS: i64 = 5_000_000_000;
const HOLGURA_SONDEO_NS: u64 = 1_000_000_000;
/// Registros que caben en la cola.
const LARGO_COLA: usize = 64;

/// De dónde salió un registro.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origen {
    /// Quedó en los bancos de antes de configurar (arranque anterior o firmware).
    Arranque,
    Sondeo,
    Interrupcion,
}

impl Origen {
    pub(super) fn nombre(self) -> &'static str {
        match self {
            Origen::Arranque => "quedó de antes del arranque",
            Origen::Sondeo => "sondeo",
            Origen::Interrupcion => "interrupción de umbral o de diferidos",
        }
    }
}

/// Copia cruda de un banco con error.
#[derive(Clone, Copy)]
pub(super) struct Registro {
    pub cpu: u16,
    pub banco: u8,
    pub origen: Origen,
    /// Vino de `MCA_DESTAT`/`MCA_DEADDR` (error diferido guardado aparte).
    pub de_destat: bool,
    pub status: u64,
    pub addr: u64,
    pub misc: u64,
    pub ipid: u64,
    pub synd: u64,
}

impl Registro {
    const VACIO: Registro = Registro {
        cpu: 0,
        banco: 0,
        origen: Origen::Sondeo,
        de_destat: false,
        status: 0,
        addr: 0,
        misc: 0,
        ipid: 0,
        synd: 0,
    };
}

struct Cola {
    registros: [Registro; LARGO_COLA],
    inicio: usize,
    largo: usize,
}

/// Registros por procesar. El candado apaga las interrupciones; además, se
/// toma mientras se lee y se limpia cada banco, así dos CPU que miran un
/// banco compartido (controlador de memoria, caché L3) no cuentan dos veces
/// el mismo error.
static COLA: Candado<Cola> = Candado::new(Cola { registros: [Registro::VACIO; LARGO_COLA], inicio: 0, largo: 0 });

/// Registros que no cupieron en la cola.
pub(super) static PERDIDOS: AtomicU64 = AtomicU64::new(0);
pub(super) static SONDEOS: AtomicU64 = AtomicU64::new(0);
pub(super) static INTERRUPCIONES: AtomicU64 = AtomicU64::new(0);
/// Bancos de la CPU de arranque (0 si no hay MCA) y si tiene SMCA.
pub(super) static BANCOS: AtomicU32 = AtomicU32::new(0);
pub(super) static SMCA: AtomicBool = AtomicBool::new(false);
/// CPU con la configuración al día y CPU con interrupción de umbral y diferidos.
pub(super) static CONFIGURADAS: AtomicU32 = AtomicU32::new(0);
pub(super) static CON_INTERRUPCION: AtomicU32 = AtomicU32::new(0);
/// Sube al despertar de S3: cada CPU vuelve a configurarse en su próximo sondeo.
static GENERACION: AtomicU64 = AtomicU64::new(1);

/// Por CPU: generación con la que se configuró (0 = nunca), qué falló al
/// configurar (bits de `fallo_config`), si está en modo tormenta, y la
/// ventana de interrupciones (segundo << 32 | cantidad).
static CONFIGURADA: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
pub(super) static FALLO_CONFIG: PorCpu<AtomicU32> = PorCpu([const { AtomicU32::new(0) }; MAX_CPUS]);
static TORMENTA: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);
static VENTANA: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// Bancos cuya CMCI es de esta CPU (solo Intel).
static PROPIOS: PorCpu<AtomicU32> = PorCpu([const { AtomicU32::new(0) }; MAX_CPUS]);
static TEMPORIZADOR: PorCpu<Temporizador> = PorCpu([const { Temporizador::new() }; MAX_CPUS]);

/// Lo que no se pudo configurar en una CPU (para el registro).
pub(super) mod fallo_config {
    /// No tiene MCA.
    pub const SIN_MCA: u32 = 1 << 0;
    /// AMD sin SMCA ni contador de umbral: solo se sondea.
    pub const SIN_SMCA: u32 = 1 << 1;
    /// Sin SUCCOR o sin espacio extendido del APIC: no hay interrupción.
    pub const SIN_LVT: u32 = 1 << 2;
    /// La LVT extendida del umbral está en uso por otra fuente.
    pub const LVT_UMBRAL_OCUPADA: u32 = 1 << 3;
    /// La LVT extendida de los diferidos está en uso por otra fuente.
    pub const LVT_DIFERIDOS_OCUPADA: u32 = 1 << 4;
    /// Intel sin CMCI: solo se sondea.
    pub const SIN_CMCI: u32 = 1 << 5;
    /// La HEST deja los corregidos al firmware: ni CMCI ni sondeo de ellos.
    pub const PRIMERO_FIRMWARE: u32 = 1 << 6;
}

fn msr(banco: usize, registro: u32, smca: bool) -> u32 {
    let b = banco as u32;
    if smca {
        0xC000_2000 + 0x10 * b + registro
    } else {
        // MCA clásica: CTL, STATUS, ADDR, MISC cada 4 desde 0x400.
        0x400 + 4 * b + registro
    }
}

fn es_amd() -> bool {
    crate::cpu::caracteristicas().sigue_a_amd()
}

/// `MCG_CAP` anuncia los bits S y AR de los Intel.
fn con_ser() -> bool {
    crate::cpu::caracteristicas().es_intel() && registros::leer_msr(MSR_MCG_CAP) & bancos::CAP_SER != 0
}

/// Lo que se habilita en `MCi_CTL`; `None` si no se debe escribir.
fn control_de(banco: usize, smca: bool) -> Option<u64> {
    let c = crate::cpu::caracteristicas();
    if c.es_intel() && c.familia == 6 && c.modelo < 0x1A && banco == 0 {
        // Es un registro del firmware con otro nombre (SDM vol. 3B, 16.3.2.1).
        return None;
    }
    if !smca && es_amd() && c.familia == 0xF && banco == 4 {
        // K8: el bit 10 informa los fallos normales de la tabla de la GART.
        return Some(!(1 << 10));
    }
    Some(u64::MAX)
}

/// Toma la interrupción de corregidos de los bancos de un Intel que ninguna
/// otra CPU tomó. Devuelve los `fallo_config`.
fn tomar_cmci(cantidad: usize, umbral: u64) -> u32 {
    if registros::leer_msr(MSR_MCG_CAP) & CAP_CMCI == 0
        || !crate::cpu::apic::programar_cmci(crate::cpu::idt::VECTOR_ERRORES_MCA)
    {
        return fallo_config::SIN_CMCI;
    }
    for b in 0..cantidad {
        let registro = MSR_CTL2 + b as u32;
        let mio = PROPIOS.actual().load(Ordering::Relaxed) & (1 << b) != 0;
        let Some(ctl2) = msr_reparado::leer_aqui(registro) else { continue };
        if ctl2 & CTL2_CMCI != 0 && !mio {
            continue;
        }
        let nuevo = (ctl2 & !CTL2_UMBRAL) | CTL2_CMCI | umbral.clamp(1, CTL2_UMBRAL);
        // SEGURIDAD: solo cambia el umbral y la interrupción del banco, que ya
        // tiene su LVT; un banco sin CMCI lee el bit 30 en 0.
        let escrito = unsafe { msr_reparado::escribir_aqui(registro, nuevo) };
        if escrito && msr_reparado::leer_aqui(registro).is_some_and(|v| v & CTL2_CMCI != 0) {
            PROPIOS.actual().fetch_or(1 << b, Ordering::Relaxed);
        }
    }
    0
}

/// Pide que los machine check de una sola CPU no paren a las demás.
fn activar_lmce() {
    if registros::leer_msr(MSR_MCG_CAP) & CAP_LMCE == 0
        || msr_reparado::leer_aqui(MSR_FEAT_CTL).is_none_or(|v| v & FEAT_LMCE != FEAT_LMCE)
    {
        return;
    }
    if let Some(valor) = msr_reparado::leer_aqui(MSR_MCG_EXT_CTL) {
        // SEGURIDAD: LMCE anunciado y permitido por el firmware; el bit 0 solo
        // cambia a quién se entrega el #MC.
        unsafe { msr_reparado::escribir_aqui(MSR_MCG_EXT_CTL, valor | 1) };
    }
}

/// CPUID 0x80000007 EBX: bit 1 SUCCOR, bit 3 SMCA. Solo AMD y los que lo siguen.
fn ras() -> (bool, bool) {
    if !es_amd() || cpuid(0x8000_0000, 0).eax < 0x8000_0007 {
        return (false, false);
    }
    let ebx = cpuid(0x8000_0007, 0).ebx;
    (ebx & (1 << 1) != 0, ebx & (1 << 3) != 0)
}

/// Cantidad de bancos de esta CPU (0 si no hay MCA).
fn cuantos() -> usize {
    let c = crate::cpu::caracteristicas();
    // CPUID 1 EDX bit 7 (MCE) y bit 14 (MCA).
    let edx = cpuid(1, 0).edx;
    if c.hoja_maxima < 1 || edx & (1 << 7) == 0 || edx & (1 << 14) == 0 {
        return 0;
    }
    ((registros::leer_msr(MSR_MCG_CAP) & 0xFF) as usize).min(MAX_BANCOS)
}

/// Configura el machine check de esta CPU: bancos y `MCG_CTL` habilitados,
/// `MCA_CONFIG` con McaX, diferidos por APIC y umbral, contadores de umbral,
/// LVT extendidas del APIC y CR4.MCE. Antes guarda en la cola lo que quedó en
/// los bancos. Interrupciones apagadas (llamada remota o temporizador).
pub(super) fn configurar_esta_cpu(_dato: usize) {
    let cpu = percpu::indice();
    let mut fallos = 0u32;
    let amd = es_amd();
    let intel = crate::cpu::caracteristicas().es_intel();
    let n = cuantos();
    if n == 0 {
        FALLO_CONFIG.actual().store(fallo_config::SIN_MCA, Ordering::Relaxed);
        CONFIGURADA.actual().store(GENERACION.load(Ordering::Acquire), Ordering::Release);
        return;
    }
    let (succor, smca) = ras();
    // Tras S3 los registros vuelven a cero y los bancos se reparten otra vez.
    if CONFIGURADA.actual().load(Ordering::Relaxed) != GENERACION.load(Ordering::Acquire) {
        PROPIOS.actual().store(0, Ordering::Relaxed);
    }
    if cpu == 0 {
        BANCOS.store(n as u32, Ordering::Relaxed);
        SMCA.store(smca, Ordering::Relaxed);
    }
    // Lo que el firmware o el arranque anterior dejaron, antes de tocar nada.
    escanear(Origen::Arranque);

    let lvt = if smca && succor { crate::cpu::apic::lvt_extendidas() } else { 0 };
    let (mut umbral_lvt, mut diferidos_lvt) = (false, false);
    if smca && succor && lvt > 0 {
        let cfg = registros::leer_msr(MSR_MCA_INTR_CFG);
        let lvt_umbral = ((cfg >> 12) & 0xF) as u32;
        let lvt_diferidos = ((cfg >> 4) & 0xF) as u32;
        umbral_lvt = crate::cpu::apic::programar_lvt_extendida(lvt_umbral, crate::cpu::idt::VECTOR_ERRORES_MCA);
        if !umbral_lvt {
            fallos |= fallo_config::LVT_UMBRAL_OCUPADA;
        }
        diferidos_lvt = crate::cpu::apic::programar_lvt_extendida(lvt_diferidos, crate::cpu::idt::VECTOR_ERRORES_MCA);
        if !diferidos_lvt {
            fallos |= fallo_config::LVT_DIFERIDOS_OCUPADA;
        }
    } else if smca {
        fallos |= fallo_config::SIN_LVT;
    }

    let tormenta = TORMENTA.actual().load(Ordering::Relaxed);
    if registros::leer_msr(MSR_MCG_CAP) & (1 << 8) != 0 {
        // SEGURIDAD: MCG_CTL existe (MCG_CAP bit 8); todo en 1 habilita la
        // notificación de todos los bancos, como pide el manual.
        unsafe { registros::escribir_msr(MSR_MCG_CTL, u64::MAX) };
    }
    for b in 0..n {
        if smca && registros::leer_msr(msr(b, IPID, true)) == 0 {
            // Banco sin bloque detrás: no se toca.
            continue;
        }
        if let Some(control) = control_de(b, smca) {
            // SEGURIDAD: el banco existe (b < MCG_CAP.Count); MCA_CTL en 1 habilita
            // el informe de todos sus tipos de error (los que el firmware no quiera
            // los tapa en MCA_CTL_MASK, que no se toca).
            unsafe { registros::escribir_msr(msr(b, CTL, smca), control) };
        }
        if !smca {
            if amd && armar_umbral_heredado(b) {
                umbral_lvt = true;
            }
            continue;
        }
        let config = registros::leer_msr(msr(b, CONFIG, true));
        let mut nueva = config | CONFIG_MCAX;
        if diferidos_lvt && config & CONFIG_ADMITE_TIPO_DIFERIDO != 0 && config & CONFIG_TIPO_DIFERIDO == 0 {
            nueva |= CONFIG_DIFERIDO_APIC;
        }
        if umbral_lvt && config & CONFIG_HAY_UMBRAL != 0 {
            nueva |= CONFIG_UMBRAL_HABILITADO;
        }
        if nueva != config {
            // SEGURIDAD: solo se ponen McaX, el tipo de interrupción de
            // diferidos (si el banco lo admite y estaba sin elegir) y la
            // habilitación del umbral (si el banco lo tiene); el resto queda.
            unsafe { registros::escribir_msr(msr(b, CONFIG, true), nueva) };
        }
        armar_umbral(b, umbral_lvt, if tormenta { UMBRAL_TORMENTA } else { UMBRAL }, true);
    }
    if amd && !smca && !umbral_lvt {
        fallos |= fallo_config::SIN_SMCA;
    }
    if intel {
        fallos |= if apei::corregidos_del_firmware() { fallo_config::PRIMERO_FIRMWARE } else { tomar_cmci(n, 1) };
        umbral_lvt = fallos & (fallo_config::SIN_CMCI | fallo_config::PRIMERO_FIRMWARE) == 0;
        activar_lmce();
    }
    // SEGURIDAD: CR4.MCE solo habilita la excepción #MC, que ya atiende
    // `fallos::machine_check` en su pila IST; sin él un error no corregido
    // apaga el procesador sin dejar rastro.
    unsafe { registros::escribir_cr4(registros::leer_cr4() | cr4::MCE) };

    FALLO_CONFIG.actual().store(fallos, Ordering::Relaxed);
    if CONFIGURADA.actual().swap(GENERACION.load(Ordering::Acquire), Ordering::AcqRel) == 0 {
        CONFIGURADAS.fetch_add(1, Ordering::Relaxed);
        if umbral_lvt || diferidos_lvt {
            CON_INTERRUPCION.fetch_add(1, Ordering::Relaxed);
        }
    }
    let plazo = crate::reloj::monotonico().saturating_add(PERIODO_SONDEO_NS);
    TEMPORIZADOR.actual().armar(plazo, HOLGURA_SONDEO_NS, sondear, 0);
}

/// Prepara el contador de umbral de `MCA_MISC0` del banco (si existe, tiene
/// contador y el firmware no lo bloqueó): cuenta en `0xFFF - umbral`, sin
/// desborde, interrupción por APIC si `interrupcion`, contador habilitado.
fn armar_umbral(banco: usize, interrupcion: bool, umbral: u64, smca: bool) {
    let c = crate::cpu::caracteristicas();
    // Zen y Zen+ (modelos 10h a 2Fh): el contador de este bloque sube con
    // errores que no son (ver `bancos::es_falso`).
    if smca
        && c.familia == 0x17
        && matches!(c.modelo, 0x10..=0x2F)
        && bancos::es_busqueda_de_instrucciones(registros::leer_msr(msr(banco, IPID, true)))
    {
        return;
    }
    let registro = msr(banco, MISC0, smca);
    let misc = registros::leer_msr(registro);
    if misc & MISC_VALIDO == 0 || misc & MISC_CONTADOR == 0 || misc & MISC_BLOQUEADO != 0 {
        return;
    }
    let mut nuevo = misc & !(MISC_CUENTA | MISC_DESBORDE | MISC_TIPO_INTERRUPCION);
    nuevo |= ((CUENTA_MAXIMA - umbral.min(CUENTA_MAXIMA)) << 32) | MISC_CONTADOR_HABILITADO;
    if interrupcion {
        nuevo |= MISC_INTERRUPCION_APIC;
    }
    // SEGURIDAD: MISC0 válido, con contador y sin bloquear; solo se cambian
    // cuenta, desborde, tipo de interrupción y habilitación del contador (el
    // desplazamiento de la LVT no se escribe en SMCA).
    unsafe { registros::escribir_msr(registro, nuevo) };
}

/// Umbral de un banco de las familias 10h a 16h: `MISC` trae el mismo contador
/// y la LVT extendida que eligió el firmware. En la 15h no se usa: el del banco
/// 4 no sirve. Devuelve si va a interrumpir.
fn armar_umbral_heredado(banco: usize) -> bool {
    if !matches!(crate::cpu::caracteristicas().familia, 0x10 | 0x12 | 0x14 | 0x16) {
        return false;
    }
    let misc = registros::leer_msr(msr(banco, MISC0, false));
    if misc & MISC_VALIDO == 0 || misc & MISC_CONTADOR == 0 || misc & MISC_BLOQUEADO != 0 {
        return false;
    }
    let lvt = ((misc >> 52) & 0xF) as u32;
    let interrumpe = crate::cpu::apic::programar_lvt_extendida(lvt, crate::cpu::idt::VECTOR_ERRORES_MCA);
    armar_umbral(banco, interrumpe, UMBRAL, false);
    interrumpe
}

/// Pone un registro en la cola (con la cola tomada).
fn poner(cola: &mut Cola, r: Registro) {
    if cola.largo == LARGO_COLA {
        PERDIDOS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let i = (cola.inicio + cola.largo) % LARGO_COLA;
    cola.registros[i] = r;
    cola.largo += 1;
}

/// Lee los bancos de esta CPU, guarda en la cola los errores y los limpia.
/// Un error que atiende el #MC no se toca salvo en el arranque, cuando ya es
/// viejo; tampoco uno corregido que la HEST deja al firmware. Devuelve cuántos guardó.
pub(super) fn escanear(origen: Origen) -> usize {
    let n = cuantos();
    if n == 0 {
        return 0;
    }
    let smca = ras().1;
    let intel = crate::cpu::caracteristicas().es_intel();
    let ser = con_ser();
    let del_firmware = intel && apei::corregidos_del_firmware();
    let cpu = percpu::indice() as u16;
    let mut guardados = 0;
    for b in 0..n {
        let mut cola = COLA.lock();
        let status = registros::leer_msr(msr(b, STATUS, smca));
        let mut diferido_en_status = false;
        if status & ST_VAL != 0 {
            let ajeno = if intel {
                match bancos::gravedad_intel(status, ser) {
                    bancos::Gravedad::Corregido => del_firmware,
                    bancos::Gravedad::SinUsar => false,
                    _ => status & ST_EN != 0,
                }
            } else {
                status & ST_UC != 0 && status & ST_EN != 0 && status & ST_DIFERIDO == 0
            };
            if !ajeno || origen == Origen::Arranque {
                let addr = if status & ST_ADDRV != 0 { registros::leer_msr(msr(b, ADDR, smca)) } else { 0 };
                let misc = if status & ST_MISCV != 0 { registros::leer_msr(msr(b, MISC0, smca)) } else { 0 };
                let ipid = if smca { registros::leer_msr(msr(b, IPID, true)) } else { 0 };
                let synd = if smca && status & ST_SYNDV != 0 { registros::leer_msr(msr(b, SYND, true)) } else { 0 };
                if !bancos::es_falso(b, status, ipid) {
                    poner(&mut cola, Registro { cpu, banco: b as u8, origen, de_destat: false, status, addr, misc, ipid, synd });
                    guardados += 1;
                }
                diferido_en_status = smca && status & ST_DIFERIDO != 0;
                // Solo se limpia si sigue el mismo error (otro pudo llegar mientras).
                if registros::leer_msr(msr(b, STATUS, smca)) == status {
                    // SEGURIDAD: escribir 0 en STATUS es reconocer el error
                    // (AMD64 vol. 2, 9.3.2.2).
                    unsafe { registros::escribir_msr(msr(b, STATUS, smca), 0) };
                }
            }
        }
        if smca && registros::leer_msr(msr(b, IPID, true)) != 0 {
            let destat = registros::leer_msr(msr(b, DESTAT, true));
            if destat & ST_VAL != 0 {
                if !diferido_en_status {
                    let addr = if destat & ST_ADDRV != 0 { registros::leer_msr(msr(b, DEADDR, true)) } else { 0 };
                    let ipid = registros::leer_msr(msr(b, IPID, true));
                    poner(
                        &mut cola,
                        Registro { cpu, banco: b as u8, origen, de_destat: true, status: destat, addr, misc: 0, ipid, synd: 0 },
                    );
                    guardados += 1;
                }
                // SEGURIDAD: igual que STATUS: 0 reconoce el diferido guardado aparte.
                unsafe { registros::escribir_msr(msr(b, DESTAT, true), 0) };
            }
        }
    }
    guardados
}

/// Saca de la cola todos los registros (para el hilo «errores»).
pub(super) fn sacar(destino: &mut alloc::vec::Vec<Registro>) {
    let mut cola = COLA.lock();
    // La reserva se hace antes del candado en `super`; si no alcanza, lo que
    // no cabe queda para la próxima vuelta.
    while cola.largo > 0 && destino.len() < destino.capacity() {
        let r = cola.registros[cola.inicio];
        cola.inicio = (cola.inicio + 1) % LARGO_COLA;
        cola.largo -= 1;
        destino.push(r);
    }
}

/// Temporizador de sondeo de esta CPU.
fn sondear(_dato: usize) {
    if CONFIGURADA.actual().load(Ordering::Acquire) != GENERACION.load(Ordering::Acquire) {
        // Despertó de S3 (o nunca se configuró): se vuelve a configurar.
        configurar_esta_cpu(0);
    }
    SONDEOS.fetch_add(1, Ordering::Relaxed);
    if escanear(Origen::Sondeo) > 0 || crate::fallos::hay_paginas_por_apartar() {
        super::despertar();
    }
    // Cada CPU tiene su lugar en el periodo: todas a la vez se esperarían en el
    // candado de la cola, dentro de una interrupción.
    let cantidad = percpu::cantidad().max(1) as i64;
    let lugar = PERIODO_SONDEO_NS / cantidad * (percpu::indice() as i64 % cantidad);
    let desde = crate::reloj::monotonico().saturating_sub(lugar);
    let plazo = desde - desde.rem_euclid(PERIODO_SONDEO_NS) + PERIODO_SONDEO_NS + lugar;
    TEMPORIZADOR.actual().armar(plazo, HOLGURA_SONDEO_NS, sondear, 0);
}

/// Interrupción del vector `VECTOR_ERRORES_MCA` (umbral o diferido): guarda
/// los errores, rearma los contadores que desbordaron y despierta al hilo.
/// Si llegan demasiadas por segundo, esta CPU pasa a umbral máximo.
pub(super) fn interrupcion() {
    INTERRUPCIONES.fetch_add(1, Ordering::Relaxed);
    let segundo = (crate::reloj::monotonico() / 1_000_000_000) as u64;
    let ventana = VENTANA.actual();
    let anterior = ventana.load(Ordering::Relaxed);
    let cuenta = if anterior >> 32 == segundo { (anterior & 0xFFFF_FFFF) as u32 + 1 } else { 1 };
    ventana.store((segundo << 32) | u64::from(cuenta), Ordering::Relaxed);
    let tormenta = cuenta > TORMENTA_POR_SEGUNDO;
    if tormenta {
        TORMENTA.actual().store(true, Ordering::Relaxed);
    }
    escanear(Origen::Interrupcion);
    if crate::cpu::caracteristicas().es_intel() {
        if tormenta {
            // Los bancos propios esperan al umbral mayor; el sondeo los sigue leyendo.
            tomar_cmci(cuantos(), CTL2_UMBRAL);
        }
    } else if !ras().1 {
        for b in 0..cuantos() {
            let misc = registros::leer_msr(msr(b, MISC0, false));
            if misc & (MISC_VALIDO | MISC_CONTADOR | MISC_DESBORDE) == MISC_VALIDO | MISC_CONTADOR | MISC_DESBORDE {
                let umbral = if tormenta { UMBRAL_TORMENTA } else { UMBRAL };
                armar_umbral(b, misc & MISC_TIPO_INTERRUPCION == MISC_INTERRUPCION_APIC, umbral, false);
            }
        }
    }
    if ras().1 {
        let umbral = if TORMENTA.actual().load(Ordering::Relaxed) { UMBRAL_TORMENTA } else { UMBRAL };
        for b in 0..cuantos() {
            if registros::leer_msr(msr(b, IPID, true)) == 0 {
                continue;
            }
            let misc = registros::leer_msr(msr(b, MISC0, true));
            if misc & MISC_DESBORDE != 0 || tormenta {
                armar_umbral(b, misc & MISC_TIPO_INTERRUPCION == MISC_INTERRUPCION_APIC, umbral, true);
            }
        }
    }
    super::despertar();
}

/// Al despertar de S3: esta CPU (la de arranque) se configura ya; las demás
/// en su próximo sondeo.
pub(super) fn al_despertar() {
    GENERACION.fetch_add(1, Ordering::AcqRel);
    configurar_esta_cpu(0);
}

/// CPU que entró en modo tormenta (umbral máximo).
pub(super) fn en_tormenta(cpu: usize) -> bool {
    TORMENTA.de(cpu).is_some_and(|t| t.load(Ordering::Relaxed))
}

/// Lee `MCA_IPID` de cada banco de esta CPU (0 si no hay SMCA).
pub(super) fn ipids(destino: &mut [u64; MAX_BANCOS]) -> usize {
    if !ras().1 || !es_amd() {
        return 0;
    }
    let n = cuantos();
    for (b, d) in destino.iter_mut().enumerate().take(n) {
        *d = registros::leer_msr(msr(b, IPID, true));
    }
    n
}
