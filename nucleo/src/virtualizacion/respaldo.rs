//! Interfaz entre lo general de la virtualización y lo de cada fabricante.
//!
//! `procesador` lleva el ciclo de ejecución, los eventos pendientes, el
//! estado vectorial y XCR0; un `Respaldo` (`amd::procesador` con SVM,
//! `intel::procesador` con VT-x) tiene la estructura de control del
//! procesador, entra y sale del invitado y traduce las salidas a los
//! formatos de `formatos`.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::formatos::evento;
use super::interfaz::{ControlInvitado, DetalleSalida, RegistrosInvitado, SistemaInvitado};
use super::maquina::Maquina;
use super::numeracion::Asid;
use crate::cpu::caracteristicas;
use crate::cpu::fpu;
use crate::cpu::registros::msr;

pub const SYSENTER_CS: u32 = 0x174;
pub const SYSENTER_ESP: u32 = 0x175;
pub const SYSENTER_EIP: u32 = 0x176;

/// Excepciones que el núcleo intercepta siempre: #DB (1), #AC (17) y #MC (18).
pub const EXCEPCIONES_NUCLEO: u32 = (1 << 1) | (1 << 17) | (1 << 18);
pub const VECTOR_DB: u64 = 1;
pub const VECTOR_UD: u64 = 6;
pub const VECTOR_GP: u64 = 13;
pub const VECTOR_AC: u64 = 17;

/// Habilitaciones de puntos de parada de DR7 (L0..G3, LE, GE).
pub const DR7_PUNTOS: u64 = 0x3FF;
/// Bit 10 de DR7, siempre en uno.
pub const DR7_FIJO: u64 = 0x400;
pub const DR6_INICIAL: u64 = 0xFFFF_0FF0;
/// CR0 inicial: solo ET (sin CD ni NW, para no correr sin caché).
pub const CR0_INICIAL: u64 = 1 << 4;
/// PAT de reinicio: WB, WT, UC-, UC repetido.
pub const PAT_INICIAL: u64 = 0x0007_0406_0007_0406;

/// Lo que del procesador real llega al invitado sin pasar por el usuario.
#[derive(Clone, Copy, Debug)]
pub struct Capacidades {
    /// Hay IA32_SPEC_CTRL.
    pub spec_ctrl: bool,
    /// Bits de SPEC_CTRL que el procesador admite.
    pub bits_spec_ctrl: u64,
    /// Hay IBPB (IA32_PRED_CMD).
    pub ibpb: bool,
}

/// Por qué terminó una tanda del ciclo de ejecución.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motivo {
    /// La salida va al usuario (`DetalleSalida` ya registrado).
    Usuario,
    /// Fallo de la tabla anidada que hay que llenar fuera del ciclo.
    Fallo { gpa: u64, escritura: bool, ejecucion: bool },
    /// Reprogramación pendiente, o trabajo del respaldo fuera del ciclo:
    /// pasar por el planificador y volver.
    Revisar,
    /// Aviso, terminación o suspensión del hilo.
    Interrumpido,
    /// Se pidió expulsar al procesador virtual.
    Expulsado,
    /// La virtualización dejó de estar activa en esta CPU.
    SinSoporte,
}

/// Estado del procesador virtual que no depende del fabricante.
pub struct Comun {
    pub control: ControlInvitado,
    /// Mapa de MSR pedido por el usuario (el efectivo le suma lo forzado).
    pub mapa_pedido: Vec<u8>,
    pub xcr0: u64,
    pub tsc_aux: u64,
    /// SPEC_CTRL del invitado (con SPEC_CTRL virtual de SVM, vive en la VMCB).
    pub spec_ctrl: u64,
    pub asid: Asid,
    /// Generación anidada de la máquina con la que se entró por última vez.
    pub generacion_vista: u64,
    /// Hay que vaciar el TLB del ASID en la próxima entrada.
    pub vaciar_tlb: bool,
    /// Evento por inyectar antes que cualquier otro (formato EVENTINJ).
    pub inyectar: u64,
    pub detalle: DetalleSalida,
}

/// Interrupciones externas y NMI pendientes; se piden desde cualquier hilo.
pub struct Cola {
    vectores: [AtomicU64; 4],
    nmi: AtomicBool,
}

impl Cola {
    pub fn vacia() -> Cola {
        Cola { vectores: [const { AtomicU64::new(0) }; 4], nmi: AtomicBool::new(false) }
    }

    /// Pide la interrupción `vector` (0..=255).
    pub fn pedir(&self, vector: u64) {
        self.vectores[(vector / 64) as usize].fetch_or(1u64 << (vector % 64), Ordering::AcqRel);
    }

    pub fn pedir_nmi(&self) {
        self.nmi.store(true, Ordering::Release);
    }

    pub fn hay(&self) -> bool {
        self.hay_nmi() || self.vectores.iter().any(|p| p.load(Ordering::Acquire) != 0)
    }

    pub fn hay_nmi(&self) -> bool {
        self.nmi.load(Ordering::Acquire)
    }

    /// Toma la NMI pendiente, si hay.
    pub fn tomar_nmi(&self) -> bool {
        self.nmi.swap(false, Ordering::AcqRel)
    }

    /// Mayor vector pendiente.
    pub fn mayor(&self) -> Option<u64> {
        for (i, palabra) in self.vectores.iter().enumerate().rev() {
            let bits = palabra.load(Ordering::Acquire);
            if bits != 0 {
                return Some(i as u64 * 64 + 63 - u64::from(bits.leading_zeros()));
            }
        }
        None
    }

    pub fn quitar(&self, vector: u64) {
        self.vectores[(vector / 64) as usize].fetch_and(!(1u64 << (vector % 64)), Ordering::AcqRel);
    }

    pub fn copiar(&self) -> [u64; 4] {
        [
            self.vectores[0].load(Ordering::Acquire),
            self.vectores[1].load(Ordering::Acquire),
            self.vectores[2].load(Ordering::Acquire),
            self.vectores[3].load(Ordering::Acquire),
        ]
    }

    pub fn reemplazar(&self, vectores: &[u64; 4], nmi: bool) {
        for (actual, &nuevo) in self.vectores.iter().zip(vectores.iter()) {
            actual.store(nuevo, Ordering::Release);
        }
        self.nmi.store(nmi, Ordering::Release);
    }
}

/// Dónde y para quién corre una vuelta del ciclo.
pub struct Vuelta<'a> {
    pub maquina: &'a Maquina,
    /// Identificador del procesador virtual.
    pub procesador: u64,
    pub cpu: usize,
    /// Generación anidada con la que se preparó la entrada.
    pub generacion: u64,
}

/// Lo que hace el fabricante con un procesador virtual. Desde `empezar` hasta
/// `terminar` todo corre con interrupciones apagadas, en la misma CPU, con el
/// estado vectorial del invitado cargado y sin dormir.
///
/// Cada vuelta: `retener` → (revisión de avisos) → `preparar` → XCR0 del
/// invitado → `entrar` → XCR0 del anfitrión → `soltar` → ventana de
/// interrupciones → `atender_salida`.
pub trait Respaldo: Send {
    /// Toma la CPU `cpu` para una tanda (antes de cambiar el estado
    /// vectorial): `NoSoportado` si la virtualización no está activa en ella.
    fn empezar(&mut self, comun: &mut Comun, maquina: &Maquina, cpu: usize) -> Result<(), Error>;

    /// Retiene los eventos del anfitrión hasta la entrada, si hace falta.
    fn retener(&mut self);

    /// Deshace `retener`, con el estado del anfitrión completo.
    fn soltar(&mut self);

    /// Vaciado del TLB e inyección de la próxima entrada.
    fn preparar(&mut self, comun: &mut Comun, cola: &Cola, cpu: usize, generacion: u64);

    /// Corre el invitado hasta la próxima salida y repone el estado del anfitrión.
    fn entrar(&mut self, comun: &mut Comun);

    /// Registra la salida y la atiende si se puede sin dormir. `None` = volver a entrar.
    fn atender_salida(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo>;

    /// Deja la CPU al terminar la tanda.
    fn terminar(&mut self);

    /// Hace fuera del ciclo lo que quedó pendiente y puede dormir. `None` =
    /// se puede entrar.
    fn completar(&mut self, _comun: &mut Comun, _maquina: &Maquina, _procesador: u64) -> Result<Option<Motivo>, Error> {
        Ok(None)
    }

    fn leer_generales(&self) -> RegistrosInvitado;
    fn escribir_generales(&mut self, g: &RegistrosInvitado);
    fn leer_sistema(&self, comun: &Comun) -> SistemaInvitado;
    /// Escribe el estado de sistema, ya validado en lo general.
    fn escribir_sistema(&mut self, comun: &mut Comun, s: &SistemaInvitado) -> Result<(), Error>;
    /// Aplica qué sale del invitado (`NoSoportado` si el procesador no puede
    /// sacar algo de lo pedido; entonces no cambia nada).
    fn aplicar_control(&mut self, c: &ControlInvitado) -> Result<(), Error>;
    /// Arma el mapa de MSR efectivo desde `pedido`.
    fn aplicar_mapa_msr(&mut self, pedido: &[u8], capacidades: &Capacidades);
    /// Mapa de MSR efectivo, en el formato de SVM.
    fn mapa_msr(&mut self) -> &[u8];
    /// NMI bloqueadas y sombra de interrupciones.
    fn bloqueos(&self) -> (bool, bool);
    fn fijar_bloqueos(&mut self, nmi: bool, sombra: bool);
}

/// Índice del bit de lectura de `msr` en el mapa de MSR (el de escritura es el siguiente).
fn bit_msr(msr: u32) -> Option<usize> {
    let base = match msr {
        0..=0x1FFF => 0,
        0xC000_0000..=0xC000_1FFF => 0x800 * 8,
        0xC001_0000..=0xC001_1FFF => 0x1000 * 8,
        _ => return None,
    };
    Some(base + (msr as usize & 0x1FFF) * 2)
}

fn dejar_pasar(mapa: &mut [u8], msr: u32, lectura: bool, escritura: bool) {
    if let Some(bit) = bit_msr(msr) {
        if lectura {
            mapa[bit / 8] &= !(1 << (bit % 8));
        }
        if escritura {
            mapa[(bit + 1) / 8] &= !(1 << ((bit + 1) % 8));
        }
    }
}

/// Escribe en `mapa` el mapa de MSR efectivo: todo sale salvo el estado que
/// la entrada y la salida del invitado cambian, SPEC_CTRL, la escritura de
/// PRED_CMD y la lectura de TSC_AUX; a eso se le suma lo que pidió el usuario.
pub fn componer_mapa_msr(mapa: &mut [u8], pedido: &[u8], capacidades: &Capacidades) {
    let c = caracteristicas();
    mapa.fill(0xFF);
    for m in [
        msr::FS_BASE,
        msr::GS_BASE,
        msr::KERNEL_GS_BASE,
        msr::STAR,
        msr::LSTAR,
        msr::CSTAR,
        msr::SFMASK,
        SYSENTER_CS,
        SYSENTER_ESP,
        SYSENTER_EIP,
    ] {
        dejar_pasar(mapa, m, true, true);
    }
    if capacidades.spec_ctrl {
        dejar_pasar(mapa, msr::SPEC_CTRL, true, true);
    }
    if capacidades.ibpb {
        dejar_pasar(mapa, msr::PRED_CMD, false, true);
    }
    if c.rdtscp || c.rdpid {
        dejar_pasar(mapa, msr::TSC_AUX, true, false);
    }
    for (efectivo, &extra) in mapa.iter_mut().zip(pedido.iter()) {
        *efectivo |= extra;
    }
}

/// Comprueba un valor de XCR0 pedido para el invitado.
pub fn xcr0_valido(valor: u64) -> bool {
    if !caracteristicas().xsave {
        return valor == fpu::XCR0_X87;
    }
    valor & fpu::XCR0_X87 != 0
        && valor & !fpu::xcr0() == 0
        && (valor & fpu::XCR0_AVX == 0 || valor & fpu::XCR0_SSE != 0)
        && (valor & fpu::XCR0_AVX512 == 0
            || valor & fpu::XCR0_AVX512 == fpu::XCR0_AVX512 && valor & fpu::XCR0_AVX != 0)
}

/// Excepción para inyectar.
pub fn excepcion(vector: u64, codigo: Option<u32>) -> u64 {
    let base = evento::VALIDO | evento::TIPO_EXCEPCION | vector;
    match codigo {
        Some(c) => base | evento::EV | (u64::from(c) << evento::DESPLAZAMIENTO_CODIGO),
        None => base,
    }
}
