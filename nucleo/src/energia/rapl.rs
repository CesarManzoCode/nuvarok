//! Energía que gasta el procesador y sus límites de potencia (RAPL).
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 3.
//!
//! Los contadores del procesador son de 32 bits y dan la vuelta en minutos. La
//! primera vez que alguien pide la energía nace el hilo «consumo», que los pliega
//! cada `ENTRE_PLIEGUES_NS`; antes no se lee nada. Los del paquete los lee la
//! primera CPU de cada paquete, y los de los núcleos de AMD, que son de cada
//! núcleo, la primera CPU de cada uno.
//!
//! AMD solo tiene lectura: el límite de potencia lo maneja el firmware.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::{Error, LimitePotencia, MedicionEnergia, dominio_energia as dominio};

use crate::cpu::caracteristicas;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::cpuid;
use crate::cpu::{ipi, msr};
use crate::sinc::{Cerrojo, Una};
use crate::tareas::topologia;

const INTEL_UNIDADES: u32 = 0x606;
const INTEL_LIMITE_PAQUETE: u32 = 0x610;
const INTEL_POTENCIA_PAQUETE: u32 = 0x614;
/// Energía de cada dominio, en el orden de `dominio_energia`.
const INTEL_ENERGIA: [u32; dominio::CANTIDAD] = [0x611, 0x639, 0x641, 0x619, 0x64D];
const AMD_UNIDADES: u32 = 0xC001_0299;
const AMD_ENERGIA_NUCLEO: u32 = 0xC001_029A;
const AMD_ENERGIA_PAQUETE: u32 = 0xC001_029B;

// Campos de `INTEL_LIMITE_PAQUETE`, para cada mitad de 32 bits.
const LIMITE_POTENCIA: u64 = 0x7FFF;
const LIMITE_ACTIVO: u64 = 1 << 15;
const LIMITE_RECORTAR: u64 = 1 << 16;
const LIMITE_VENTANA: u32 = 17;
const LIMITE_CERRADO: u64 = 1 << 63;

/// Con 65 kJ por vuelta, a 400 W dan para 160 s.
const ENTRE_PLIEGUES_NS: u64 = 60_000_000_000;
const MAX_PAQUETES: usize = 16;

/// Cómo se pasa un contador a energía.
#[derive(Clone, Copy)]
enum Unidad {
    /// 1 / 2ⁿ J.
    FraccionDeJulio(u8),
    /// 2ⁿ µJ (los Atom de Silvermont y Airmont).
    Microjulios(u8),
}

impl Unidad {
    fn a_uj(self, cuenta: u64) -> u64 {
        match self {
            Unidad::FraccionDeJulio(n) => ((u128::from(cuenta) * 1_000_000) >> n.min(63)) as u64,
            Unidad::Microjulios(n) => cuenta.saturating_mul(1 << n.min(31)),
        }
    }
}

struct Rapl {
    amd: bool,
    energia: Unidad,
    /// Unidad propia de la memoria y de la plataforma en los servidores.
    memoria: Unidad,
    plataforma: Unidad,
    /// Exponentes de vatio y de segundo; `atom` cambia su sentido.
    potencia: u8,
    tiempo: u8,
    atom: bool,
    dominios: u32,
}

static RAPL: Una<Option<Rapl>> = Una::new();

struct Paquete {
    /// Identificador del paquete más 1 (0: libre).
    id: AtomicU64,
    /// Lo contado en cada dominio, en unidades del procesador.
    total: [AtomicU64; dominio::CANTIDAD],
    /// Última lectura más 1 (0: ninguna).
    ultima: [AtomicU64; dominio::CANTIDAD],
}

static PAQUETES: [Paquete; MAX_PAQUETES] = [const {
    Paquete {
        id: AtomicU64::new(0),
        total: [const { AtomicU64::new(0) }; dominio::CANTIDAD],
        ultima: [const { AtomicU64::new(0) }; dominio::CANTIDAD],
    }
}; MAX_PAQUETES];
/// Última lectura más 1 del contador de cada núcleo, en AMD.
static ULTIMA_NUCLEO: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
static HILO: AtomicBool = AtomicBool::new(false);
/// Serializa los cambios de límite.
static CAMBIO: Cerrojo<()> = Cerrojo::new(());

fn detectar() -> Option<Rapl> {
    let c = caracteristicas::caracteristicas();
    if c.es_amd() {
        // CPUID 0x80000007 EDX bit 14: energía por MSR.
        if c.hoja_extendida_maxima < 0x8000_0007 || cpuid(0x8000_0007, 0).edx & (1 << 14) == 0 {
            return None;
        }
        let v = msr::leer_aqui(AMD_UNIDADES)?;
        let energia = Unidad::FraccionDeJulio(((v >> 8) & 0x1F) as u8);
        return Some(Rapl {
            amd: true,
            energia,
            memoria: energia,
            plataforma: energia,
            potencia: 0,
            tiempo: 0,
            atom: false,
            dominios: 1 << dominio::PAQUETE | 1 << dominio::NUCLEOS,
        });
    }
    if &c.fabricante != b"GenuineIntel" || c.familia != 6 {
        return None;
    }
    let v = msr::leer_aqui(INTEL_UNIDADES)?;
    let exponente = ((v >> 8) & 0x1F) as u8;
    let atom = matches!(c.modelo, 0x37 | 0x4A | 0x5A | 0x4C);
    let energia = if atom { Unidad::Microjulios(exponente) } else { Unidad::FraccionDeJulio(exponente) };
    let mut dominios = 0;
    for (n, &registro) in INTEL_ENERGIA.iter().enumerate() {
        // Un dominio que no existe da #GP o se queda siempre en 0.
        if msr::leer_aqui(registro).is_some_and(|v| v & 0xFFFF_FFFF != 0) {
            dominios |= 1 << n;
        }
    }
    if dominios & (1 << dominio::PAQUETE) == 0 {
        return None;
    }
    Some(Rapl {
        amd: false,
        energia,
        memoria: match c.modelo {
            0x3F | 0x4F | 0x55 | 0x56 | 0x57 | 0x6A | 0x6C | 0x85 => Unidad::FraccionDeJulio(16),
            _ => energia,
        },
        plataforma: if matches!(c.modelo, 0x8F | 0xCF) { Unidad::FraccionDeJulio(0) } else { energia },
        potencia: (v & 0xF) as u8,
        tiempo: ((v >> 16) & 0xF) as u8,
        atom,
        dominios,
    })
}

fn rapl() -> Result<&'static Rapl, Error> {
    RAPL.obtener_o_iniciar(detectar).as_ref().ok_or(Error::NoSoportado)
}

/// La casilla de un paquete, tomándola si es la primera vez.
fn casilla(paquete: u32) -> Option<&'static Paquete> {
    let id = u64::from(paquete) + 1;
    PAQUETES.iter().find(|p| {
        let actual = p.id.load(Ordering::Acquire);
        actual == id
            || (actual == 0
                && match p.id.compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => true,
                    Err(otro) => otro == id,
                })
    })
}

/// Suma a `total` lo que avanzó un contador de 32 bits desde `ultima`.
fn plegar_contador(registro: u32, ultima: &AtomicU64, total: &AtomicU64) {
    let Some(v) = msr::leer_aqui(registro) else { return };
    let ahora = v & 0xFFFF_FFFF;
    let antes = ultima.swap(ahora + 1, Ordering::Relaxed);
    if antes != 0 {
        total.fetch_add(ahora.wrapping_sub(antes - 1) & 0xFFFF_FFFF, Ordering::Relaxed);
    }
}

/// Pliega los contadores que le tocan a esta CPU. Interrupciones apagadas.
fn plegar_aqui(_: usize) {
    let Some(Some(r)) = RAPL.intentar_obtener() else { return };
    let cpu = percpu::indice();
    let Some(lugar) = topologia::de(cpu) else { return };
    let Some(p) = casilla(lugar.paquete) else { return };
    if r.amd && topologia::hermanas(cpu).all(|otra| otra >= cpu) {
        plegar_contador(AMD_ENERGIA_NUCLEO, &ULTIMA_NUCLEO.0[cpu], &p.total[dominio::NUCLEOS]);
    }
    let primera = (0..cpu).all(|otra| topologia::de(otra).is_none_or(|l| l.paquete != lugar.paquete));
    if !primera {
        return;
    }
    if r.amd {
        plegar_contador(AMD_ENERGIA_PAQUETE, &p.ultima[dominio::PAQUETE], &p.total[dominio::PAQUETE]);
        return;
    }
    for (n, &registro) in INTEL_ENERGIA.iter().enumerate() {
        if r.dominios & (1 << n) != 0 {
            plegar_contador(registro, &p.ultima[n], &p.total[n]);
        }
    }
}

fn hilo_de_consumo(_: usize) {
    loop {
        crate::tareas::espera::dormir_ns(ENTRE_PLIEGUES_NS);
        ipi::llamar_en_todas(plegar_aqui, 0, true);
    }
}

impl Rapl {
    fn a_mw(&self, campo: u64) -> u32 {
        let mw = if self.atom {
            // En los Atom la unidad es de 2ⁿ mW.
            campo << self.potencia
        } else {
            (campo * 1000) >> self.potencia
        };
        u32::try_from(mw).unwrap_or(u32::MAX)
    }

    /// Ventana de 7 bits: 2^Y · (1 + F/4) unidades de tiempo.
    fn a_us(&self, campo: u64) -> u32 {
        let (y, f) = (campo & 0x1F, (campo >> 5) & 0b11);
        let us = ((u128::from(4 + f) * 1_000_000) << y) >> (2 + u32::from(self.tiempo));
        u32::try_from(us).unwrap_or(u32::MAX)
    }

    /// El campo de ventana que más se acerca a `us` sin pasarlo.
    fn de_us(&self, us: u32) -> u64 {
        (0..0x80u64).filter(|&campo| self.a_us(campo) <= us).max_by_key(|&campo| self.a_us(campo)).unwrap_or(0)
    }

    /// Los límites se manejan en todos menos en los Atom, donde la ventana
    /// tiene otra forma, y en AMD, que no los da por registro.
    fn con_limites(&self) -> bool {
        !self.amd && !self.atom
    }
}

/// Llena la parte de energía de `m` para el paquete de la CPU `cpu`. Desde un hilo.
pub fn medir(cpu: usize, m: &mut MedicionEnergia) -> Result<(), Error> {
    let r = rapl()?;
    let paquete = topologia::de(cpu).ok_or(Error::FueraDeRango)?.paquete;
    ipi::llamar_en_todas(plegar_aqui, 0, true);
    if !HILO.swap(true, Ordering::AcqRel)
        && let Err(e) = crate::tareas::hilo_del_nucleo("consumo", hilo_de_consumo, 0)
    {
        HILO.store(false, Ordering::Release);
        return Err(e);
    }
    let p = casilla(paquete).ok_or(Error::SinRecursos)?;
    for n in 0..dominio::CANTIDAD {
        let unidad = match n {
            dominio::MEMORIA => r.memoria,
            dominio::PLATAFORMA => r.plataforma,
            _ => r.energia,
        };
        m.energia_uj[n] = unidad.a_uj(p.total[n].load(Ordering::Relaxed));
    }
    m.dominios = r.dominios;
    if !r.con_limites() {
        return Ok(());
    }
    let limite = msr::leer(cpu, INTEL_LIMITE_PAQUETE)?;
    m.limites_modificables = u32::from(limite & LIMITE_CERRADO == 0);
    for (cual, destino) in m.limites.iter_mut().enumerate() {
        let mitad = limite >> (32 * cual);
        *destino = LimitePotencia {
            cual: cual as u32,
            activo: u32::from(mitad & LIMITE_ACTIVO != 0),
            milivatios: r.a_mw(mitad & LIMITE_POTENCIA),
            ventana_us: r.a_us((mitad >> LIMITE_VENTANA) & 0x7F),
        };
    }
    // No todos lo tienen.
    if let Ok(potencia) = msr::leer(cpu, INTEL_POTENCIA_PAQUETE) {
        m.potencia_diseno_mw = r.a_mw(potencia & LIMITE_POTENCIA);
    }
    Ok(())
}

/// Fija un límite de potencia del paquete de la CPU `cpu`. Desde un hilo.
pub fn limitar(cpu: usize, l: &LimitePotencia) -> Result<(), Error> {
    let r = rapl()?;
    if !r.con_limites() {
        return Err(Error::NoSoportado);
    }
    if l.cual > 1 || l.activo > 1 || (l.activo == 1 && l.milivatios == 0) {
        return Err(Error::ArgumentoInvalido);
    }
    let _cambio = CAMBIO.lock();
    let actual = msr::leer(cpu, INTEL_LIMITE_PAQUETE)?;
    if actual & LIMITE_CERRADO != 0 {
        crate::aviso!("energía: el firmware cerró los límites de potencia; no se pueden cambiar hasta reiniciar");
        return Err(Error::EstadoIncorrecto);
    }
    let corre = 32 * l.cual;
    let mut mitad = (actual >> corre) & 0xFFFF_FFFF;
    if l.activo == 1 {
        let campo = (u64::from(l.milivatios) << r.potencia) / 1000;
        if campo == 0 || campo > LIMITE_POTENCIA {
            return Err(Error::FueraDeRango);
        }
        mitad = mitad & !LIMITE_POTENCIA | campo | LIMITE_ACTIVO | LIMITE_RECORTAR;
        if l.ventana_us != 0 {
            mitad = mitad & !(0x7F << LIMITE_VENTANA) | r.de_us(l.ventana_us) << LIMITE_VENTANA;
        }
    } else {
        mitad &= !(LIMITE_ACTIVO | LIMITE_RECORTAR);
    }
    let nuevo = actual & !(0xFFFF_FFFF << corre) | mitad << corre;
    msr::escribir(cpu, INTEL_LIMITE_PAQUETE, nuevo)?;
    // Lo que no se acepta se lee distinto.
    if msr::leer(cpu, INTEL_LIMITE_PAQUETE)? != nuevo {
        crate::aviso!("energía: el procesador no aceptó el límite de potencia {nuevo:#x}");
        return Err(Error::Hardware);
    }
    crate::info!(
        "energía: límite de potencia {} del paquete de la CPU {cpu}: {} mW, {}",
        l.cual,
        l.milivatios,
        if l.activo == 1 { "activo" } else { "apagado" }
    );
    Ok(())
}
