//! Objeto `ProcesadorVirtual`: una CPU de una máquina virtual.
//!
//! Cada procesador virtual tiene su VMCB de 4 KiB, su mapa de MSR de 8 KiB,
//! los registros generales que VMRUN no guarda, su área vectorial y el
//! estado que el núcleo le agrega (XCR0, TSC_AUX, SPEC_CTRL, evento por
//! inyectar, bloqueo de NMI). Lo corre y lo lee o escribe solo el hilo que
//! lo creó; desde cualquier hilo se le piden interrupciones o se lo expulsa.
//!
//! # Entrada y salida del invitado (zona protegida)
//! `ciclo_interno` corre con interrupciones apagadas y el estado vectorial
//! del invitado cargado; nada en él duerme ni cambia de hilo. Cada vuelta:
//! publica la CPU en la máquina → CLGI → revisa expulsión, avisos,
//! terminación, suspensión y reprogramación → ASID y vaciado del TLB →
//! inyección → cambia XCR0, TSC_AUX y SPEC_CTRL → guarda DR6 y DR7 →
//! `svm::correr` → restaura DR6, DR7, SPEC_CTRL, TSC_AUX y XCR0 → retira la
//! CPU de la máquina → STGI → abre IF una instrucción para que se atiendan
//! las interrupciones del anfitrión que sacaron al invitado → atiende la
//! salida. Las salidas que el núcleo resuelve sin dormir (interrupciones,
//! NMI, ventana de interrupción, IRET, #MC, #DB y #AC reinyectados, XSETBV,
//! escrituras a trampas) siguen en el ciclo; un fallo de la tabla anidada
//! que hay que llenar sale del ciclo, se resuelve (puede dormir) y se vuelve
//! a entrar; lo demás va al usuario.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

use comun::llamadas::{Error, SalidaInvitado, TipoObjeto, derechos, senales};

use super::activacion::{self, Asid, Soporte};
use super::decodificar::{self, Modo};
use super::interfaz::{
    ControlInvitado, DetalleSalida, EventosInvitado, RegistrosInvitado, SegmentoInvitado, SistemaInvitado,
    TAMANO_MAPA_MSR, control, estado, interrupcion, trampa,
};
use super::maquina::{Fallo, Maquina};
use super::svm::{
    self, RegistrosAsm, Vmcb, atributos, evento, intercepta3, intercepta4, ioio, npf, salida, tlb, virtual_intr, vmcb,
};
use crate::cpu::fpu::{self, AreaVectorial};
use crate::cpu::interrupciones::VECTOR_REVISAR;
use crate::cpu::registros::{self, cr0, cr4, efer, msr, rflags};
use crate::cpu::{apic, barrera_prediccion, caracteristicas, percpu};
use crate::memoria::fisica::{self, Zona};
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::tareas::{self, Grupo, Hilo};

/// Orden del bloque del mapa de MSR (8 KiB).
const ORDEN_MAPA_MSR: u32 = 1;
/// Páginas propias de un procesador virtual (VMCB y mapa de MSR), cargadas al grupo.
const PAGINAS_PROPIAS: u64 = 3;

const SYSENTER_CS: u32 = 0x174;
const SYSENTER_ESP: u32 = 0x175;
const SYSENTER_EIP: u32 = 0x176;

/// Excepciones que el núcleo intercepta siempre: #DB (1), #AC (17) y #MC (18).
const EXCEPCIONES_NUCLEO: u32 = (1 << 1) | (1 << 17) | (1 << 18);
/// Bits de `ControlInvitado::excepciones` que no se aceptan.
const EXCEPCIONES_PROHIBIDAS: u32 = (1 << 2) | (1 << 9) | (1 << 18);
const VECTOR_DB: u64 = 1;
const VECTOR_UD: u64 = 6;
const VECTOR_GP: u64 = 13;
const VECTOR_AC: u64 = 17;
/// Primer vector de interrupción externa que se acepta.
const VECTOR_MINIMO: u64 = 16;
/// EXITINFO1 de un fallo de la tabla anidada: el fallo fue en la traducción
/// final del acceso (no en el recorrido de las tablas del invitado).
const NPF_TRADUCCION_FINAL: u64 = 1 << 32;
/// Código de salida de #PF.
const SALIDA_EXCEPCION_PF: u64 = salida::EXCEPCION_0 + 14;

/// Intercepciones del vector 3 que el núcleo pone siempre.
const FORZADAS_3: u32 = intercepta3::INTR
    | intercepta3::NMI
    | intercepta3::SMI
    | intercepta3::INIT
    | intercepta3::RDPMC
    | intercepta3::RSM
    | intercepta3::INVD
    | intercepta3::INVLPGA
    | intercepta3::IOIO
    | intercepta3::MSR
    | intercepta3::CAMBIO_TAREA
    | intercepta3::FERR_FREEZE
    | intercepta3::APAGADO;
/// Intercepciones del vector 3 que el núcleo maneja en cada entrada.
const DINAMICAS_3: u32 = intercepta3::VINTR | intercepta3::IRET;
/// Intercepciones del vector 4 que el núcleo pone siempre.
const FORZADAS_4: u32 = intercepta4::VMRUN
    | intercepta4::VMMCALL
    | intercepta4::VMLOAD
    | intercepta4::VMSAVE
    | intercepta4::STGI
    | intercepta4::CLGI
    | intercepta4::SKINIT
    | intercepta4::WBINVD
    | intercepta4::MONITOR
    | intercepta4::MWAIT
    | intercepta4::XSETBV;

/// Bits de RFLAGS que existen (el resto debe ser cero).
const RFLAGS_VALIDOS: u64 = 0x003F_7FD7;
/// Bits de EFER que el invitado puede tener (SVME lo pone el núcleo).
const EFER_VALIDOS: u64 = efer::SCE | efer::LME | efer::LMA | efer::NXE;
/// Habilitaciones de puntos de parada de DR7 (L0..G3, LE, GE).
const DR7_PUNTOS: u64 = 0x3FF;
/// Bit 10 de DR7, siempre en uno.
const DR7_FIJO: u64 = 0x400;
const DR6_INICIAL: u64 = 0xFFFF_0FF0;
/// CR0 inicial: solo ET (sin CD ni NW, para no correr sin caché).
const CR0_INICIAL: u64 = 1 << 4;
/// PAT de reinicio: WB, WT, UC-, UC repetido.
const PAT_INICIAL: u64 = 0x0007_0406_0007_0406;
/// Bit de la sombra de interrupciones en el campo SOMBRA.
const SOMBRA_INTERRUPCIONES: u64 = 1;

/// Por qué terminó una tanda de `ciclo_interno`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motivo {
    /// La salida va al usuario (`DetalleSalida` ya registrado).
    Usuario,
    /// Fallo de la tabla anidada que hay que llenar fuera del ciclo.
    Fallo { gpa: u64, escritura: bool, ejecucion: bool },
    /// Reprogramación pendiente: pasar por el planificador y volver.
    Revisar,
    /// Aviso, terminación o suspensión del hilo.
    Interrumpido,
    /// Se pidió expulsar al procesador virtual.
    Expulsado,
}

/// Páginas propias del procesador virtual, cargadas a su grupo.
struct PaginasPropias {
    vmcb: DirFisica,
    mapa_msr: DirFisica,
    grupo: Arc<Grupo>,
}

impl PaginasPropias {
    fn reservar(grupo: Arc<Grupo>) -> Result<PaginasPropias, Error> {
        grupo.cargar_memoria(PAGINAS_PROPIAS * PAGINA)?;
        let vmcb = match fisica::reservar_pagina_cero() {
            Ok(dir) => dir,
            Err(error) => {
                grupo.descargar_memoria(PAGINAS_PROPIAS * PAGINA);
                return Err(error);
            }
        };
        let mapa_msr = match fisica::reservar(ORDEN_MAPA_MSR, Zona::Normal) {
            Ok(dir) => dir,
            Err(error) => {
                fisica::liberar_pagina(vmcb);
                grupo.descargar_memoria(PAGINAS_PROPIAS * PAGINA);
                return Err(error);
            }
        };
        Ok(PaginasPropias { vmcb, mapa_msr, grupo })
    }

    fn bytes_mapa_msr(&mut self) -> &mut [u8] {
        // SEGURIDAD: bloque propio de 8 KiB (orden 1) del mapa directo; el
        // procesador solo lo lee mientras corre el invitado, y el único que
        // lo escribe es el dueño con el procesador virtual detenido.
        unsafe { core::slice::from_raw_parts_mut(fisica_a_virtual(self.mapa_msr), TAMANO_MAPA_MSR) }
    }
}

impl Drop for PaginasPropias {
    fn drop(&mut self) {
        fisica::liberar_pagina(self.vmcb);
        fisica::liberar(self.mapa_msr, ORDEN_MAPA_MSR);
        self.grupo.descargar_memoria(PAGINAS_PROPIAS * PAGINA);
    }
}

/// Un lugar en la cuenta de procesadores de la máquina (se devuelve al soltarlo).
struct Cupo(Arc<Maquina>);

impl Drop for Cupo {
    fn drop(&mut self) {
        self.0.restar_procesador();
    }
}

/// Estado que solo toca el hilo dueño con `en_uso` tomado.
struct EstadoProcesador {
    vmcb: Vmcb,
    paginas: PaginasPropias,
    registros: RegistrosAsm,
    area_invitado: AreaVectorial,
    /// Lugar donde se guarda el estado vectorial del hilo mientras corre el invitado.
    area_anfitrion: AreaVectorial,
    control: ControlInvitado,
    /// Mapa de MSR pedido por el usuario (el efectivo le suma lo forzado).
    mapa_pedido: Vec<u8>,
    xcr0: u64,
    tsc_aux: u64,
    /// SPEC_CTRL del invitado cuando no hay SPEC_CTRL virtual (si lo hay, vive en la VMCB).
    spec_ctrl: u64,
    asid: Asid,
    /// Generación anidada de la máquina con la que se entró por última vez.
    generacion_vista: u64,
    /// Hay que vaciar el TLB del ASID en la próxima entrada.
    vaciar_tlb: bool,
    /// Evento por inyectar antes que cualquier otro (formato EVENTINJ).
    inyectar: u64,
    nmi_bloqueadas: bool,
    /// RIP del IRET interceptado que terminará el bloqueo de NMI.
    rip_iret: Option<u64>,
    detalle: DetalleSalida,
}

/// Procesador virtual.
pub struct ProcesadorVirtual {
    id: u64,
    senales: Senales,
    /// Identificador del hilo que lo creó, el único que lo corre y lo lee o escribe.
    dueno: u64,
    en_uso: AtomicBool,
    pendientes: [AtomicU64; 4],
    nmi_pendiente: AtomicBool,
    expulsar: AtomicBool,
    /// Índice + 1 de la CPU donde corre el invitado (0 = no corre).
    cpu_en_invitado: AtomicU32,
    estado: UnsafeCell<EstadoProcesador>,
    /// Lugar en la máquina; se suelta después del estado.
    cupo: Cupo,
}

// SEGURIDAD: `estado` solo se toca desde el hilo dueño y con `en_uso` tomado
// (`tomar`), así que nunca hay dos accesos a la vez; lo demás es atómico o
// inmutable.
unsafe impl Sync for ProcesadorVirtual {}

/// Marca de uso exclusivo del estado; lo suelta al soltarse.
struct Uso<'a>(&'a AtomicBool);

impl Drop for Uso<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn leer_segmento(v: &Vmcb, desplazamiento: usize) -> SegmentoInvitado {
    SegmentoInvitado {
        selector: v.leer16(desplazamiento),
        atributos: v.leer16(desplazamiento + 2),
        limite: v.leer32(desplazamiento + 4),
        base: v.leer64(desplazamiento + 8),
    }
}

fn escribir_segmento(v: &mut Vmcb, desplazamiento: usize, s: &SegmentoInvitado) {
    v.escribir16(desplazamiento, s.selector);
    v.escribir16(desplazamiento + 2, s.atributos);
    v.escribir32(desplazamiento + 4, s.limite);
    v.escribir64(desplazamiento + 8, s.base);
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

/// Comprueba un valor de XCR0 pedido para el invitado.
fn xcr0_valido(valor: u64) -> bool {
    if !caracteristicas().xsave {
        return valor == fpu::XCR0_X87;
    }
    valor & fpu::XCR0_X87 != 0
        && valor & !fpu::xcr0() == 0
        && (valor & fpu::XCR0_AVX == 0 || valor & fpu::XCR0_SSE != 0)
        && (valor & fpu::XCR0_AVX512 == 0
            || valor & fpu::XCR0_AVX512 == fpu::XCR0_AVX512 && valor & fpu::XCR0_AVX != 0)
}

/// Comprueba un evento con el formato de EVENTINJ.
fn evento_valido(e: u64) -> bool {
    if e & evento::VALIDO == 0 {
        return e == 0;
    }
    if e & evento::RESERVADOS != 0 {
        return false;
    }
    if e & evento::EV == 0 && e >> evento::DESPLAZAMIENTO_CODIGO != 0 {
        return false;
    }
    let vector = e & evento::VECTOR;
    match e & evento::TIPO {
        evento::TIPO_INTR | evento::TIPO_SOFTWARE => e & evento::EV == 0,
        evento::TIPO_NMI => vector == 2 && e & evento::EV == 0,
        evento::TIPO_EXCEPCION => vector < 32 && vector != 2,
        _ => false,
    }
}

/// Excepción para inyectar.
fn excepcion(vector: u64, codigo: Option<u32>) -> u64 {
    let base = evento::VALIDO | evento::TIPO_EXCEPCION | vector;
    match codigo {
        Some(c) => base | evento::EV | (u64::from(c) << evento::DESPLAZAMIENTO_CODIGO),
        None => base,
    }
}

/// Modo de código del invitado (para decodificar).
fn modo_invitado(v: &Vmcb) -> Modo {
    let banderas = v.leer64(vmcb::RFLAGS);
    if v.leer64(vmcb::CR0) & cr0::PE == 0 || banderas & rflags::VM != 0 {
        return Modo::Bits16;
    }
    let cs = v.leer16(vmcb::CS + 2);
    if v.leer64(vmcb::EFER) & efer::LMA != 0 && cs & atributos::L != 0 {
        Modo::Bits64
    } else if cs & atributos::D != 0 {
        Modo::Bits32
    } else {
        Modo::Bits16
    }
}

/// Abre IF durante una instrucción: se atienden las interrupciones del
/// anfitrión que quedaron pendientes al salir del invitado.
#[inline(always)]
fn atender_interrupciones() {
    // SEGURIDAD: GIF = 1 y el estado del anfitrión está completo (GS, TR,
    // IDT, MSR, XCR0); `sti` abre IF después de la instrucción siguiente, así
    // que el `nop` es la ventana. Los manejadores no tocan el estado vectorial.
    unsafe { asm!("sti", "nop", "cli") };
}

impl ProcesadorVirtual {
    /// Procesador virtual nuevo de `maquina`, en modo real con
    /// CS.base = `entrada & !0xFFFF` e IP = `entrada & 0xFFFF` (con
    /// `entrada = 0xFFFF_FFF0` queda como una CPU recién reiniciada).
    pub fn crear(maquina: Arc<Maquina>, entrada: u64) -> Result<Arc<ProcesadorVirtual>, Error> {
        activacion::soporte()?;
        if entrada > u64::from(u32::MAX) {
            return Err(Error::ArgumentoInvalido);
        }
        let hilo = tareas::hilo_actual();
        let grupo = hilo.proceso().grupo().clone();
        maquina.sumar_procesador()?;
        let cupo = Cupo(maquina);
        let paginas = PaginasPropias::reservar(grupo)?;
        let mut mapa_pedido = Vec::new();
        mapa_pedido.try_reserve_exact(TAMANO_MAPA_MSR).map_err(|_| Error::SinMemoria)?;
        mapa_pedido.resize(TAMANO_MAPA_MSR, 0);
        let mut est = EstadoProcesador {
            vmcb: Vmcb::desde_pagina(paginas.vmcb),
            paginas,
            registros: RegistrosAsm::default(),
            area_invitado: AreaVectorial::nueva()?,
            area_anfitrion: AreaVectorial::nueva()?,
            control: ControlInvitado { instrucciones: control::INICIAL, ..ControlInvitado::default() },
            mapa_pedido,
            xcr0: fpu::XCR0_X87,
            tsc_aux: 0,
            spec_ctrl: 0,
            asid: Asid::default(),
            generacion_vista: 0,
            vaciar_tlb: true,
            inyectar: 0,
            nmi_bloqueadas: false,
            rip_iret: None,
            detalle: DetalleSalida::default(),
        };
        Self::preparar_vmcb(&mut est, &cupo.0, entrada);
        Self::aplicar_control(&mut est);
        Self::escribir_mapa_efectivo(&mut est);
        Ok(Arc::new(ProcesadorVirtual {
            id: nuevo_id(),
            senales: Senales::new(0),
            cupo,
            dueno: hilo.id(),
            en_uso: AtomicBool::new(false),
            pendientes: [const { AtomicU64::new(0) }; 4],
            nmi_pendiente: AtomicBool::new(false),
            expulsar: AtomicBool::new(false),
            cpu_en_invitado: AtomicU32::new(0),
            estado: UnsafeCell::new(est),
        }))
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn maquina(&self) -> &Arc<Maquina> {
        &self.cupo.0
    }

    /// Estado inicial: modo real, como tras un reinicio.
    fn preparar_vmcb(est: &mut EstadoProcesador, maquina: &Maquina, entrada: u64) {
        let mapa_msr = est.paginas.mapa_msr;
        let v = &mut est.vmcb;
        v.escribir64(vmcb::IOPM, activacion::mapa_puertos().0);
        v.escribir64(vmcb::MSRPM, mapa_msr.0);
        v.escribir64(vmcb::INTERRUPCION_VIRTUAL, virtual_intr::V_INTR_MASKING);
        v.escribir64(vmcb::NP_ENABLE, 1);
        v.escribir64(vmcb::N_CR3, maquina.raiz().0);

        let base_cs = entrada & !0xFFFF;
        let cs = SegmentoInvitado {
            selector: ((base_cs >> 4) & 0xFFFF) as u16,
            atributos: 0x9B,
            limite: 0xFFFF,
            base: base_cs,
        };
        let datos = SegmentoInvitado { selector: 0, atributos: 0x93, limite: 0xFFFF, base: 0 };
        let tabla = SegmentoInvitado { selector: 0, atributos: 0, limite: 0xFFFF, base: 0 };
        let ldtr = SegmentoInvitado { selector: 0, atributos: 0x82, limite: 0xFFFF, base: 0 };
        let tr = SegmentoInvitado { selector: 0, atributos: 0x8B, limite: 0xFFFF, base: 0 };
        escribir_segmento(v, vmcb::CS, &cs);
        for desplazamiento in [vmcb::ES, vmcb::SS, vmcb::DS, vmcb::FS, vmcb::GS] {
            escribir_segmento(v, desplazamiento, &datos);
        }
        escribir_segmento(v, vmcb::GDTR, &tabla);
        escribir_segmento(v, vmcb::IDTR, &tabla);
        escribir_segmento(v, vmcb::LDTR, &ldtr);
        escribir_segmento(v, vmcb::TR, &tr);
        v.escribir8(vmcb::CPL, 0);
        v.escribir64(vmcb::EFER, efer::SVME);
        v.escribir64(vmcb::CR0, CR0_INICIAL);
        v.escribir64(vmcb::CR3, 0);
        v.escribir64(vmcb::CR4, 0);
        v.escribir64(vmcb::DR6, DR6_INICIAL);
        v.escribir64(vmcb::DR7, DR7_FIJO);
        v.escribir64(vmcb::RFLAGS, rflags::RESERVADO_1);
        v.escribir64(vmcb::RIP, entrada & 0xFFFF);
        v.escribir64(vmcb::RSP, 0);
        v.escribir64(vmcb::RAX, 0);
        v.escribir64(vmcb::G_PAT, PAT_INICIAL);
    }

    /// Pasa `est.control` a las intercepciones y al desplazamiento del TSC.
    fn aplicar_control(est: &mut EstadoProcesador) {
        let c = est.control;
        let v = &mut est.vmcb;
        v.escribir32(vmcb::INTERCEPTA_CR, u32::from(c.lecturas_cr) | (u32::from(c.escrituras_cr) << 16));
        // Todo acceso a DR0–DR7 sale: el invitado no usa los registros de
        // depuración del hardware (DR0–DR3 son del anfitrión).
        v.escribir32(vmcb::INTERCEPTA_DR, u32::MAX);
        v.escribir32(vmcb::INTERCEPTA_EXCEPCIONES, c.excepciones | EXCEPCIONES_NUCLEO);
        let mut i3 = FORZADAS_3;
        let mut i4 = FORZADAS_4;
        let equivalencias = [
            (control::CPUID, intercepta3::CPUID),
            (control::HLT, intercepta3::HLT),
            (control::RDTSC, intercepta3::RDTSC),
            (control::RDPMC, intercepta3::RDPMC),
            (control::PAUSE, intercepta3::PAUSE),
            (control::INVLPG, intercepta3::INVLPG),
            (control::INTN, intercepta3::INTN),
            (control::LECTURA_TABLAS, intercepta3::LECTURA_TABLAS),
            (control::ESCRITURA_TABLAS, intercepta3::ESCRITURA_TABLAS),
            (control::CR0_SELECTIVO, intercepta3::CR0_SELECTIVO),
        ];
        for (pedido, bits) in equivalencias {
            if c.instrucciones & pedido != 0 {
                i3 |= bits;
            }
        }
        if c.instrucciones & control::RDTSCP != 0 {
            i4 |= intercepta4::RDTSCP;
        }
        let dinamicas = v.leer32(vmcb::INTERCEPTA_3) & DINAMICAS_3;
        v.escribir32(vmcb::INTERCEPTA_3, i3 | dinamicas);
        v.escribir32(vmcb::INTERCEPTA_4, i4);
        v.escribir64(vmcb::TSC_OFFSET, c.desplazamiento_tsc);
    }

    /// Escribe el mapa de MSR efectivo: todo sale salvo el estado que
    /// VMLOAD y VMSAVE cambian, SPEC_CTRL, la escritura de PRED_CMD y la
    /// lectura de TSC_AUX; a eso se le suma lo que pidió el usuario.
    fn escribir_mapa_efectivo(est: &mut EstadoProcesador) {
        let c = caracteristicas();
        let con_spec_ctrl = activacion::soporte().is_ok_and(|s| s.spec_ctrl);
        let pedido = &est.mapa_pedido;
        let mapa = est.paginas.bytes_mapa_msr();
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
        if con_spec_ctrl {
            dejar_pasar(mapa, msr::SPEC_CTRL, true, true);
        }
        if c.ibpb {
            dejar_pasar(mapa, msr::PRED_CMD, false, true);
        }
        if c.rdtscp || c.rdpid {
            dejar_pasar(mapa, msr::TSC_AUX, true, false);
        }
        for (efectivo, &extra) in mapa.iter_mut().zip(pedido.iter()) {
            *efectivo |= extra;
        }
    }

    /// Toma el estado para el hilo dueño (`EstadoIncorrecto` desde otro
    /// hilo, `Ocupado` si ya está tomado).
    fn tomar(&self) -> Result<Uso<'_>, Error> {
        if tareas::hilo_actual().id() != self.dueno {
            return Err(Error::EstadoIncorrecto);
        }
        if self.en_uso.swap(true, Ordering::Acquire) {
            return Err(Error::Ocupado);
        }
        Ok(Uso(&self.en_uso))
    }

    /// Corre `f` con el estado tomado.
    fn con_estado<R>(&self, f: impl FnOnce(&mut EstadoProcesador) -> R) -> Result<R, Error> {
        let _uso = self.tomar()?;
        // SEGURIDAD: `tomar` garantiza un solo acceso a la vez desde el hilo dueño.
        let est = unsafe { &mut *self.estado.get() };
        Ok(f(est))
    }

    // --- Interrupciones y expulsión ----------------------------------------------

    fn hay_pendientes(&self) -> bool {
        self.nmi_pendiente.load(Ordering::Acquire) || self.pendientes.iter().any(|p| p.load(Ordering::Acquire) != 0)
    }

    /// Mayor vector pendiente.
    fn mayor_pendiente(&self) -> Option<u64> {
        for (i, palabra) in self.pendientes.iter().enumerate().rev() {
            let bits = palabra.load(Ordering::Acquire);
            if bits != 0 {
                return Some(i as u64 * 64 + 63 - u64::from(bits.leading_zeros()));
            }
        }
        None
    }

    fn quitar_pendiente(&self, vector: u64) {
        self.pendientes[(vector / 64) as usize].fetch_and(!(1u64 << (vector % 64)), Ordering::AcqRel);
    }

    /// Deja `SENALADO` activo mientras haya interrupciones o NMI pendientes.
    fn actualizar_senal(&self) {
        self.senales.limpiar(senales::SENALADO);
        if self.hay_pendientes() {
            self.senales.activar(senales::SENALADO);
        }
    }

    /// Si el invitado corre en otra CPU, la saca con una IPI.
    fn sacar_de_cpu(&self) {
        fence(Ordering::SeqCst);
        let cpu = self.cpu_en_invitado.load(Ordering::SeqCst);
        if cpu == 0 {
            return;
        }
        let cpu = (cpu - 1) as usize;
        if cpu == percpu::indice() {
            return;
        }
        if let Some(datos) = percpu::de(cpu) {
            apic::enviar_ipi(datos.id_apic(), VECTOR_REVISAR);
        }
    }

    /// `ProcesadorVirtualInterrumpir`: vector 16..=255, `interrupcion::NMI` o
    /// `interrupcion::EXPULSAR`. Desde cualquier hilo.
    pub fn interrumpir(&self, valor: u64) -> Result<(), Error> {
        match valor {
            VECTOR_MINIMO..=interrupcion::VECTOR_MAXIMO => {
                self.pendientes[(valor / 64) as usize].fetch_or(1u64 << (valor % 64), Ordering::AcqRel);
                self.senales.activar(senales::SENALADO);
            }
            interrupcion::NMI => {
                self.nmi_pendiente.store(true, Ordering::Release);
                self.senales.activar(senales::SENALADO);
            }
            interrupcion::EXPULSAR => self.expulsar.store(true, Ordering::SeqCst),
            _ => return Err(Error::ArgumentoInvalido),
        }
        self.sacar_de_cpu();
        Ok(())
    }

    // --- Ejecución -----------------------------------------------------------------

    /// `ProcesadorVirtualCorrer`: corre el invitado hasta una salida que va
    /// al usuario. `Cancelado` si se lo expulsó; `Interrumpido` si el hilo
    /// tiene un aviso no enmascarado, se pidió su terminación o está
    /// suspendido (el invitado sigue donde quedó en la próxima llamada).
    pub fn correr(&self) -> Result<SalidaInvitado, Error> {
        let soporte = activacion::soporte()?;
        let hilo = tareas::hilo_actual();
        let _uso = self.tomar()?;
        // SEGURIDAD: `tomar` garantiza un solo acceso a la vez desde el hilo dueño.
        let est = unsafe { &mut *self.estado.get() };
        let resultado = loop {
            tareas::planificador::punto_de_preferencia();
            if self.expulsar.swap(false, Ordering::AcqRel) {
                break Err(Error::Cancelado);
            }
            if hilo.terminacion_pedida() || hilo.suspendido() || hilo.avisos().hay_pendiente_no_enmascarado() {
                break Err(Error::Interrumpido);
            }
            let grupo = hilo.proceso().grupo();
            if grupo.limitado(crate::reloj::monotonico()) {
                grupo.esperar_cuota();
                continue;
            }
            match self.ciclo_interno(est, soporte, &hilo) {
                Err(error) => break Err(error),
                Ok(Motivo::Revisar) => {}
                Ok(Motivo::Interrumpido) => break Err(Error::Interrumpido),
                Ok(Motivo::Expulsado) => {
                    self.expulsar.store(false, Ordering::Release);
                    break Err(Error::Cancelado);
                }
                Ok(Motivo::Usuario) => break Ok(self.salida_al_usuario(est)),
                Ok(Motivo::Fallo { gpa, escritura, ejecucion }) => {
                    match self.maquina().resolver_fallo(gpa, escritura, ejecucion) {
                        Ok(Fallo::Resuelto) => {}
                        Ok(Fallo::AlUsuario) => break Ok(self.salida_al_usuario(est)),
                        Err(error) => break Err(error),
                    }
                }
            }
        };
        self.actualizar_senal();
        resultado
    }

    fn salida_al_usuario(&self, est: &EstadoProcesador) -> SalidaInvitado {
        let d = &est.detalle;
        if d.codigo == salida::INVALIDO {
            crate::aviso!(
                "virtualizacion: VMRUN rechazó el estado del procesador virtual {} (máquina {}); vuelve al usuario con código {:#x}",
                self.id,
                self.maquina().id(),
                d.codigo
            );
        }
        SalidaInvitado {
            codigo: d.codigo,
            info1: d.info1,
            info2: d.info2,
            rip_siguiente: d.rip_siguiente,
            direccion_fisica: d.direccion_fisica,
        }
    }

    /// Motivo para no entrar al invitado, con GIF = 0.
    fn motivo_para_no_entrar(&self, hilo: &Hilo) -> Option<Motivo> {
        if self.expulsar.load(Ordering::SeqCst) {
            return Some(Motivo::Expulsado);
        }
        if hilo.terminacion_pedida() || hilo.suspendido() || hilo.avisos().hay_pendiente_no_enmascarado() {
            return Some(Motivo::Interrumpido);
        }
        if percpu::actual().reprogramar_pendiente().load(Ordering::Acquire) {
            return Some(Motivo::Revisar);
        }
        None
    }

    /// Corre el invitado hasta un motivo para salir del ciclo. Con
    /// interrupciones apagadas y sin dormir de punta a punta.
    fn ciclo_interno(&self, est: &mut EstadoProcesador, soporte: &Soporte, hilo: &Hilo) -> Result<Motivo, Error> {
        let interrupciones = registros::apagar_interrupciones();
        let cpu = percpu::indice();
        let paginas_cpu = match activacion::paginas_cpu(cpu) {
            Ok(p) => p,
            Err(error) => {
                registros::restaurar_interrupciones(interrupciones);
                return Err(error);
            }
        };
        let c = caracteristicas();
        let xcr0_anfitrion = fpu::xcr0();
        let tsc_aux_anfitrion = (c.rdtscp || c.rdpid).then(|| registros::leer_msr(msr::TSC_AUX));
        let spec_ctrl_manual = soporte.spec_ctrl && !soporte.spec_ctrl_virtual;
        let spec_ctrl_anfitrion = if spec_ctrl_manual { registros::leer_msr(msr::SPEC_CTRL) } else { 0 };
        let maquina = self.maquina();
        if activacion::cambiar_maquina(cpu, maquina.id()) {
            barrera_prediccion();
        }

        est.area_anfitrion.guardar();
        est.area_invitado.restaurar();

        let motivo = loop {
            maquina.en_invitado().poner(cpu);
            self.cpu_en_invitado.store(cpu as u32 + 1, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            // SEGURIDAD: SVME está activo en esta CPU (`paginas_cpu` lo comprobó);
            // se vuelve a encender GIF en esta misma vuelta sin dormir.
            unsafe { svm::clgi() };
            if let Some(m) = self.motivo_para_no_entrar(hilo) {
                self.cpu_en_invitado.store(0, Ordering::Release);
                maquina.en_invitado().quitar(cpu);
                // SEGURIDAD: estado del anfitrión intacto (no se entró).
                unsafe { svm::stgi() };
                break m;
            }
            let generacion = maquina.generacion_anidada();
            let control_tlb = Self::preparar_asid(est, soporte, cpu, generacion);
            self.preparar_inyeccion(est);

            // Estado del invitado que VMRUN no cambia, con GIF = 0.
            let cambiar_xcr0 = c.xsave && est.xcr0 != xcr0_anfitrion;
            if cambiar_xcr0 {
                // SEGURIDAD: CR4.OSXSAVE activo (hay XSAVE); `xcr0_valido` comprobó el valor.
                unsafe { registros::escribir_xcr0(est.xcr0) };
            }
            let cambiar_tsc_aux = tsc_aux_anfitrion.is_some_and(|a| a != est.tsc_aux);
            if cambiar_tsc_aux {
                // SEGURIDAD: TSC_AUX existe (RDTSCP o RDPID); valor de 32 bits validado.
                unsafe { registros::escribir_msr(msr::TSC_AUX, est.tsc_aux) };
            }
            if spec_ctrl_manual && est.spec_ctrl != spec_ctrl_anfitrion {
                // SEGURIDAD: SPEC_CTRL existe; solo bits que la CPU admite (validado).
                unsafe { registros::escribir_msr(msr::SPEC_CTRL, est.spec_ctrl) };
            }
            let (dr6, dr7) = svm::leer_depuracion();

            // SEGURIDAD: GIF = 0 e IF = 0; SVME y VM_HSAVE_PA puestos en esta
            // CPU; la VMCB la armó el núcleo (VMRUN interceptado, tablas
            // anidadas, ASID distinto de cero) y el anfitrión es la página de
            // esta CPU.
            unsafe { svm::correr(est.vmcb.fisica(), paginas_cpu.vmcb_anfitrion, &mut est.registros) };

            // SEGURIDAD: valores de esta CPU leídos antes de VMRUN.
            unsafe { svm::restaurar_depuracion(dr6, dr7) };
            if spec_ctrl_manual {
                est.spec_ctrl = registros::leer_msr(msr::SPEC_CTRL);
                if est.spec_ctrl != spec_ctrl_anfitrion {
                    // SEGURIDAD: valor del anfitrión leído al empezar.
                    unsafe { registros::escribir_msr(msr::SPEC_CTRL, spec_ctrl_anfitrion) };
                }
            }
            if cambiar_tsc_aux && let Some(aux) = tsc_aux_anfitrion {
                // SEGURIDAD: valor del anfitrión leído al empezar.
                unsafe { registros::escribir_msr(msr::TSC_AUX, aux) };
            }
            if cambiar_xcr0 {
                // SEGURIDAD: el XCR0 de siempre del anfitrión.
                unsafe { registros::escribir_xcr0(xcr0_anfitrion) };
            }
            self.cpu_en_invitado.store(0, Ordering::Release);
            maquina.en_invitado().quitar(cpu);
            // SEGURIDAD: estado del anfitrión restaurado por completo.
            unsafe { svm::stgi() };
            atender_interrupciones();

            let codigo = est.vmcb.leer64(vmcb::EXITCODE);
            if codigo != salida::INVALIDO {
                est.generacion_vista = generacion;
                est.vaciar_tlb = false;
                if control_tlb == tlb::TODO {
                    activacion::vaciado_hecho(cpu);
                }
            }
            if let Some(m) = self.atender_salida(est, soporte, codigo) {
                break m;
            }
        };

        est.area_invitado.guardar();
        est.area_anfitrion.restaurar();
        registros::restaurar_interrupciones(interrupciones);
        Ok(motivo)
    }

    /// Elige ASID y vaciado del TLB para entrar en `cpu`. Devuelve el TLB_CONTROL usado.
    fn preparar_asid(est: &mut EstadoProcesador, soporte: &Soporte, cpu: usize, generacion: u64) -> u8 {
        let cambio = generacion != est.generacion_vista || est.vaciar_tlb;
        let pedir_nuevo = cambio && !soporte.vaciado_por_asid;
        let (asid, vaciar_todo) = activacion::asid_para(cpu, est.asid, pedir_nuevo, soporte.asids);
        let nuevo = asid != est.asid;
        est.asid = asid;
        let control_tlb = if vaciar_todo {
            tlb::TODO
        } else if cambio && !nuevo {
            tlb::ASID
        } else {
            tlb::NADA
        };
        est.vmcb.escribir32(vmcb::ASID, asid.asid);
        est.vmcb.escribir8(vmcb::TLB_CONTROL, control_tlb);
        // Bits de limpieza en cero: el procesador recarga toda la VMCB en cada
        // VMRUN (una página de VMCB liberada y reusada nunca hereda nada).
        est.vmcb.escribir32(vmcb::LIMPIEZA, 0);
        control_tlb
    }

    /// Arma EVENTINJ y la ventana de interrupción para la próxima entrada.
    fn preparar_inyeccion(&self, est: &mut EstadoProcesador) {
        let v = &mut est.vmcb;
        let sombra = v.leer64(vmcb::SOMBRA) & SOMBRA_INTERRUPCIONES != 0;
        let mut virtual_ = v.leer64(vmcb::INTERRUPCION_VIRTUAL)
            & !(virtual_intr::V_IRQ | virtual_intr::V_INTR_PRIO | virtual_intr::V_IGN_TPR | virtual_intr::V_INTR_VECTOR);
        let mut i3 = v.leer32(vmcb::INTERCEPTA_3) & !intercepta3::VINTR;
        let mut inyeccion = 0;
        if est.inyectar & evento::VALIDO != 0 {
            inyeccion = est.inyectar;
            est.inyectar = 0;
        } else if !est.nmi_bloqueadas && !sombra && self.nmi_pendiente.swap(false, Ordering::AcqRel) {
            inyeccion = evento::VALIDO | evento::TIPO_NMI | 2;
            est.nmi_bloqueadas = true;
            est.rip_iret = None;
            i3 |= intercepta3::IRET;
        }
        if let Some(vector) = self.mayor_pendiente() {
            let prioridad = vector >> 4;
            let tpr = virtual_ & virtual_intr::V_TPR;
            let banderas = v.leer64(vmcb::RFLAGS);
            if inyeccion == 0 && banderas & rflags::IF != 0 && !sombra && prioridad > tpr {
                self.quitar_pendiente(vector);
                inyeccion = evento::VALIDO | evento::TIPO_INTR | vector;
            } else {
                // Ventana: VINTR sale cuando el invitado podría tomar una
                // interrupción de esa prioridad (IF, sin sombra, sobre su TPR).
                virtual_ |= virtual_intr::V_IRQ | (prioridad << 16);
                i3 |= intercepta3::VINTR;
            }
        }
        if est.control.instrucciones & control::VENTANA != 0 {
            // Ventana que pidió el usuario: una interrupción virtual que no
            // mira el TPR, interceptada antes de entregarse.
            virtual_ |= virtual_intr::V_IRQ | virtual_intr::V_IGN_TPR | virtual_intr::V_INTR_PRIO;
            i3 |= intercepta3::VINTR;
        }
        v.escribir64(vmcb::INTERRUPCION_VIRTUAL, virtual_);
        v.escribir32(vmcb::INTERCEPTA_3, i3);
        v.escribir64(vmcb::EVENTINJ, inyeccion);
    }

    /// Registra la salida y la atiende si el núcleo puede sin dormir.
    /// `None` = volver a entrar.
    fn atender_salida(&self, est: &mut EstadoProcesador, soporte: &Soporte, codigo: u64) -> Option<Motivo> {
        Self::registrar_salida(est, soporte, codigo);
        if codigo == salida::INVALIDO {
            return Some(Motivo::Usuario);
        }

        // Evento que se estaba entregando: se completa en la próxima entrada.
        // Las interrupciones por software, #BP y #OF no se reinyectan: el RIP
        // sigue en la instrucción, que al volver a ejecutarse las produce otra vez.
        let info = est.detalle.info_interrupcion;
        if info & evento::VALIDO != 0 {
            let vector = info & evento::VECTOR;
            let tipo = info & evento::TIPO;
            let por_software = tipo == evento::TIPO_SOFTWARE || (tipo == evento::TIPO_EXCEPCION && (vector == 3 || vector == 4));
            if !por_software {
                est.inyectar = info & !evento::RESERVADOS;
            }
        }
        let rip = est.vmcb.leer64(vmcb::RIP);
        if est.nmi_bloqueadas && est.rip_iret.is_some_and(|r| r != rip) {
            est.nmi_bloqueadas = false;
            est.rip_iret = None;
        }

        let excepciones = est.control.excepciones;
        match codigo {
            // La ventana que pidió el usuario le llega; la del núcleo (para
            // sus pendientes) se resuelve en la próxima entrada.
            salida::VINTR if est.control.instrucciones & control::VENTANA != 0 => Some(Motivo::Usuario),
            salida::INTR | salida::NMI | salida::SMI | salida::INIT | salida::VINTR => None,
            salida::IRET => {
                est.rip_iret = Some(rip);
                est.vmcb.cambiar32(vmcb::INTERCEPTA_3, intercepta3::IRET, 0);
                None
            }
            salida::EXCEPCION_MC => {
                // SEGURIDAD: GIF = 1 y estado del anfitrión completo.
                unsafe { svm::entregar_machine_check() };
                None
            }
            salida::EXCEPCION_DB if excepciones & (1 << VECTOR_DB) == 0 => {
                est.inyectar = excepcion(VECTOR_DB, None);
                None
            }
            salida::EXCEPCION_AC if excepciones & (1 << VECTOR_AC) == 0 => {
                est.inyectar = excepcion(VECTOR_AC, Some(0));
                None
            }
            salida::XSETBV => {
                Self::emular_xsetbv(est);
                None
            }
            salida::NPF => self.atender_fallo_anidado(est, soporte),
            salida::IOIO => self.atender_puerto(est),
            _ => Some(Motivo::Usuario),
        }
    }

    fn registrar_salida(est: &mut EstadoProcesador, soporte: &Soporte, codigo: u64) {
        let v = &est.vmcb;
        let mut d = DetalleSalida {
            codigo,
            info1: v.leer64(vmcb::EXITINFO1),
            info2: v.leer64(vmcb::EXITINFO2),
            info_interrupcion: v.leer64(vmcb::EXITINTINFO),
            rip_siguiente: v.leer64(vmcb::NRIP),
            ..DetalleSalida::default()
        };
        if codigo == salida::NPF {
            d.direccion_fisica = d.info2;
        }
        if soporte.decodificacion_asistida && (codigo == salida::NPF || codigo == SALIDA_EXCEPCION_PF) {
            let (cantidad, bytes) = v.instruccion();
            d.bytes_instruccion = cantidad as u32;
            d.instruccion = bytes;
        }
        est.detalle = d;
    }

    /// Avanza el RIP del invitado tras emular una instrucción (termina la
    /// sombra de interrupciones, como la instrucción misma).
    fn avanzar(est: &mut EstadoProcesador, rip: u64) {
        est.vmcb.escribir64(vmcb::RIP, rip);
        est.vmcb.cambiar64(vmcb::SOMBRA, SOMBRA_INTERRUPCIONES, 0);
    }

    /// XSETBV: XCR0 del invitado, validado como lo haría la CPU.
    fn emular_xsetbv(est: &mut EstadoProcesador) {
        let v = &est.vmcb;
        if !caracteristicas().xsave || v.leer64(vmcb::CR4) & cr4::OSXSAVE == 0 {
            est.inyectar = excepcion(VECTOR_UD, None);
            return;
        }
        let valor = (v.leer64(vmcb::RAX) & 0xFFFF_FFFF) | ((est.registros.rdx & 0xFFFF_FFFF) << 32);
        if est.registros.rcx as u32 != 0 || v.leer8(vmcb::CPL) != 0 || !xcr0_valido(valor) {
            est.inyectar = excepcion(VECTOR_GP, Some(0));
            return;
        }
        est.xcr0 = valor;
        let siguiente = v.leer64(vmcb::NRIP);
        Self::avanzar(est, siguiente);
    }

    /// Registros generales en el orden de la codificación x86.
    fn registros_x86(est: &EstadoProcesador) -> decodificar::Registros {
        let r = &est.registros;
        [
            est.vmcb.leer64(vmcb::RAX),
            r.rcx,
            r.rdx,
            r.rbx,
            est.vmcb.leer64(vmcb::RSP),
            r.rbp,
            r.rsi,
            r.rdi,
            r.r8,
            r.r9,
            r.r10,
            r.r11,
            r.r12,
            r.r13,
            r.r14,
            r.r15,
        ]
    }

    /// Fallo de la tabla anidada: escritura a una trampa de MMIO (se entrega
    /// y se sigue), página por llenar (fuera del ciclo) o salida al usuario.
    fn atender_fallo_anidado(&self, est: &mut EstadoProcesador, soporte: &Soporte) -> Option<Motivo> {
        let info1 = est.detalle.info1;
        let gpa = est.detalle.info2;
        if info1 & npf::RESERVADO != 0 {
            crate::error!(
                "virtualizacion: la tabla anidada de la máquina {} tiene bits reservados en {:#x} (código {:#x})",
                self.maquina().id(),
                gpa,
                info1
            );
            return Some(Motivo::Usuario);
        }
        if info1 & npf::PRESENTE != 0 {
            // Permiso que la ranura no da: lo resuelve el usuario.
            return Some(Motivo::Usuario);
        }
        let escritura = info1 & npf::ESCRITURA != 0;
        let ejecucion = info1 & npf::EJECUCION != 0;
        if escritura
            && !ejecucion
            && info1 & NPF_TRADUCCION_FINAL != 0
            && soporte.decodificacion_asistida
            && est.vmcb.leer64(vmcb::RFLAGS) & rflags::TF == 0
        {
            let (cantidad, bytes) = (est.detalle.bytes_instruccion as usize, est.detalle.instruccion);
            let registros = Self::registros_x86(est);
            if let Some(e) = decodificar::escritura(&bytes, cantidad, modo_invitado(&est.vmcb), &registros)
                // Solo accesos alineados a su tamaño: uno que cruzara desde
                // una página normal no empezaría en `gpa`.
                && gpa % u64::from(e.tamano) == 0
                && self.maquina().entregar_escritura(trampa::MMIO, gpa, e.tamano, e.valor, self.id)
            {
                let rip = est.vmcb.leer64(vmcb::RIP).wrapping_add(u64::from(e.largo));
                Self::avanzar(est, rip);
                return None;
            }
        }
        Some(Motivo::Fallo { gpa, escritura, ejecucion })
    }

    /// IOIO: un `OUT` simple a una trampa de puertos se entrega y se sigue;
    /// todo lo demás va al usuario.
    fn atender_puerto(&self, est: &mut EstadoProcesador) -> Option<Motivo> {
        let info1 = est.detalle.info1;
        if info1 & (ioio::ENTRADA | ioio::CADENA | ioio::REPETIDA) != 0
            || est.vmcb.leer64(vmcb::RFLAGS) & rflags::TF != 0
        {
            return Some(Motivo::Usuario);
        }
        let tamano: u8 = if info1 & ioio::TAMANO_8 != 0 {
            1
        } else if info1 & ioio::TAMANO_16 != 0 {
            2
        } else if info1 & ioio::TAMANO_32 != 0 {
            4
        } else {
            return Some(Motivo::Usuario);
        };
        let puerto = (info1 >> ioio::DESPLAZAMIENTO_PUERTO) & 0xFFFF;
        let mascara = (1u64 << (u32::from(tamano) * 8)) - 1;
        let valor = est.vmcb.leer64(vmcb::RAX) & mascara;
        if self.maquina().entregar_escritura(trampa::PUERTOS, puerto, tamano, valor, self.id) {
            let siguiente = est.detalle.info2;
            Self::avanzar(est, siguiente);
            return None;
        }
        Some(Motivo::Usuario)
    }

    // --- Estado ----------------------------------------------------------------------

    /// Tamaño del estado `tipo` (`ArgumentoInvalido` si no existe).
    pub fn tamano_estado(tipo: u32) -> Result<usize, Error> {
        Ok(match tipo {
            estado::GENERAL => size_of::<RegistrosInvitado>(),
            estado::SISTEMA => size_of::<SistemaInvitado>(),
            estado::VECTORIAL => fpu::tamano_area(),
            estado::CONTROL => size_of::<ControlInvitado>(),
            estado::MSR => TAMANO_MAPA_MSR,
            estado::EVENTOS => size_of::<EventosInvitado>(),
            estado::SALIDA => size_of::<DetalleSalida>(),
            _ => return Err(Error::ArgumentoInvalido),
        })
    }

    pub fn leer_generales(&self) -> Result<RegistrosInvitado, Error> {
        self.con_estado(|est| {
            let v = &est.vmcb;
            let r = &est.registros;
            RegistrosInvitado {
                rax: v.leer64(vmcb::RAX),
                rbx: r.rbx,
                rcx: r.rcx,
                rdx: r.rdx,
                rsi: r.rsi,
                rdi: r.rdi,
                rbp: r.rbp,
                rsp: v.leer64(vmcb::RSP),
                r8: r.r8,
                r9: r.r9,
                r10: r.r10,
                r11: r.r11,
                r12: r.r12,
                r13: r.r13,
                r14: r.r14,
                r15: r.r15,
                rip: v.leer64(vmcb::RIP),
                rflags: v.leer64(vmcb::RFLAGS),
            }
        })
    }

    /// RFLAGS solo con bits que existen (el bit 1 se pone solo).
    pub fn escribir_generales(&self, g: &RegistrosInvitado) -> Result<(), Error> {
        if g.rflags & !RFLAGS_VALIDOS != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| {
            let v = &mut est.vmcb;
            v.escribir64(vmcb::RAX, g.rax);
            v.escribir64(vmcb::RSP, g.rsp);
            v.escribir64(vmcb::RIP, g.rip);
            v.escribir64(vmcb::RFLAGS, g.rflags | rflags::RESERVADO_1);
            est.registros = RegistrosAsm {
                rbx: g.rbx,
                rcx: g.rcx,
                rdx: g.rdx,
                rsi: g.rsi,
                rdi: g.rdi,
                rbp: g.rbp,
                r8: g.r8,
                r9: g.r9,
                r10: g.r10,
                r11: g.r11,
                r12: g.r12,
                r13: g.r13,
                r14: g.r14,
                r15: g.r15,
            };
        })
    }

    pub fn leer_sistema(&self) -> Result<SistemaInvitado, Error> {
        let virtual_spec_ctrl = activacion::soporte()?.spec_ctrl_virtual;
        self.con_estado(|est| {
            let v = &est.vmcb;
            SistemaInvitado {
                es: leer_segmento(v, vmcb::ES),
                cs: leer_segmento(v, vmcb::CS),
                ss: leer_segmento(v, vmcb::SS),
                ds: leer_segmento(v, vmcb::DS),
                fs: leer_segmento(v, vmcb::FS),
                gs: leer_segmento(v, vmcb::GS),
                gdtr: leer_segmento(v, vmcb::GDTR),
                ldtr: leer_segmento(v, vmcb::LDTR),
                idtr: leer_segmento(v, vmcb::IDTR),
                tr: leer_segmento(v, vmcb::TR),
                cr0: v.leer64(vmcb::CR0),
                cr2: v.leer64(vmcb::CR2),
                cr3: v.leer64(vmcb::CR3),
                cr4: v.leer64(vmcb::CR4),
                cr8: v.leer64(vmcb::INTERRUPCION_VIRTUAL) & virtual_intr::V_TPR,
                efer: v.leer64(vmcb::EFER) & !efer::SVME,
                dr6: v.leer64(vmcb::DR6),
                dr7: v.leer64(vmcb::DR7),
                star: v.leer64(vmcb::STAR),
                lstar: v.leer64(vmcb::LSTAR),
                cstar: v.leer64(vmcb::CSTAR),
                sfmask: v.leer64(vmcb::SFMASK),
                kernel_gs_base: v.leer64(vmcb::KERNEL_GS_BASE),
                sysenter_cs: v.leer64(vmcb::SYSENTER_CS),
                sysenter_esp: v.leer64(vmcb::SYSENTER_ESP),
                sysenter_eip: v.leer64(vmcb::SYSENTER_EIP),
                pat: v.leer64(vmcb::G_PAT),
                xcr0: est.xcr0,
                tsc_aux: est.tsc_aux,
                spec_ctrl: if virtual_spec_ctrl { v.leer64(vmcb::SPEC_CTRL) } else { est.spec_ctrl },
                cpl: u32::from(v.leer8(vmcb::CPL)),
                _relleno: 0,
            }
        })
    }

    /// Escribe el estado de sistema; vacía el TLB del invitado en la próxima entrada.
    pub fn escribir_sistema(&self, s: &SistemaInvitado) -> Result<(), Error> {
        let soporte = activacion::soporte()?;
        let c = caracteristicas();
        let pat_valido = s.pat.to_le_bytes().iter().all(|&t| matches!(t, 0 | 1 | 4 | 5 | 6 | 7));
        let valido = s.cpl <= 3
            && s._relleno == 0
            && s.cr0 >> 32 == 0
            && s.cr8 <= 0xF
            && s.efer & !EFER_VALIDOS == 0
            && s.dr6 >> 32 == 0
            && s.dr7 >> 32 == 0
            && pat_valido
            && xcr0_valido(s.xcr0)
            && s.tsc_aux >> 32 == 0
            && (c.rdtscp || c.rdpid || s.tsc_aux == 0)
            && s.spec_ctrl & !soporte.bits_spec_ctrl == 0
            && (soporte.spec_ctrl || s.spec_ctrl == 0);
        if !valido {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| {
            let v = &mut est.vmcb;
            escribir_segmento(v, vmcb::ES, &s.es);
            escribir_segmento(v, vmcb::CS, &s.cs);
            escribir_segmento(v, vmcb::SS, &s.ss);
            escribir_segmento(v, vmcb::DS, &s.ds);
            escribir_segmento(v, vmcb::FS, &s.fs);
            escribir_segmento(v, vmcb::GS, &s.gs);
            escribir_segmento(v, vmcb::GDTR, &s.gdtr);
            escribir_segmento(v, vmcb::LDTR, &s.ldtr);
            escribir_segmento(v, vmcb::IDTR, &s.idtr);
            escribir_segmento(v, vmcb::TR, &s.tr);
            v.escribir64(vmcb::CR0, s.cr0);
            v.escribir64(vmcb::CR2, s.cr2);
            v.escribir64(vmcb::CR3, s.cr3);
            v.escribir64(vmcb::CR4, s.cr4);
            v.cambiar64(vmcb::INTERRUPCION_VIRTUAL, virtual_intr::V_TPR, s.cr8);
            v.escribir64(vmcb::EFER, s.efer | efer::SVME);
            v.escribir64(vmcb::DR6, s.dr6);
            v.escribir64(vmcb::DR7, (s.dr7 & !DR7_PUNTOS) | DR7_FIJO);
            v.escribir64(vmcb::STAR, s.star);
            v.escribir64(vmcb::LSTAR, s.lstar);
            v.escribir64(vmcb::CSTAR, s.cstar);
            v.escribir64(vmcb::SFMASK, s.sfmask);
            v.escribir64(vmcb::KERNEL_GS_BASE, s.kernel_gs_base);
            v.escribir64(vmcb::SYSENTER_CS, s.sysenter_cs);
            v.escribir64(vmcb::SYSENTER_ESP, s.sysenter_esp);
            v.escribir64(vmcb::SYSENTER_EIP, s.sysenter_eip);
            v.escribir64(vmcb::G_PAT, s.pat);
            v.escribir8(vmcb::CPL, s.cpl as u8);
            if soporte.spec_ctrl_virtual {
                v.escribir64(vmcb::SPEC_CTRL, s.spec_ctrl);
            }
            est.spec_ctrl = s.spec_ctrl;
            est.xcr0 = s.xcr0;
            est.tsc_aux = s.tsc_aux;
            est.vaciar_tlb = true;
        })
    }

    pub fn leer_control(&self) -> Result<ControlInvitado, Error> {
        self.con_estado(|est| est.control)
    }

    pub fn escribir_control(&self, c: &ControlInvitado) -> Result<(), Error> {
        if c.excepciones & EXCEPCIONES_PROHIBIDAS != 0 || c.instrucciones & !control::TODAS != 0 || c._relleno != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| {
            est.control = *c;
            Self::aplicar_control(est);
        })
    }

    pub fn leer_eventos(&self) -> Result<EventosInvitado, Error> {
        self.con_estado(|est| EventosInvitado {
            inyectar: est.inyectar,
            pendientes: [
                self.pendientes[0].load(Ordering::Acquire),
                self.pendientes[1].load(Ordering::Acquire),
                self.pendientes[2].load(Ordering::Acquire),
                self.pendientes[3].load(Ordering::Acquire),
            ],
            nmi_pendiente: u32::from(self.nmi_pendiente.load(Ordering::Acquire)),
            nmi_bloqueadas: u32::from(est.nmi_bloqueadas),
            sombra: u32::from(est.vmcb.leer64(vmcb::SOMBRA) & SOMBRA_INTERRUPCIONES != 0),
            _relleno: 0,
        })
    }

    /// Reemplaza los eventos. Los vectores 0..16 no se aceptan como pendientes.
    pub fn escribir_eventos(&self, e: &EventosInvitado) -> Result<(), Error> {
        if !evento_valido(e.inyectar)
            || e.pendientes[0] & 0xFFFF != 0
            || e.nmi_pendiente > 1
            || e.nmi_bloqueadas > 1
            || e.sombra > 1
            || e._relleno != 0
        {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| {
            est.inyectar = e.inyectar;
            for (actual, &nuevo) in self.pendientes.iter().zip(e.pendientes.iter()) {
                actual.store(nuevo, Ordering::Release);
            }
            self.nmi_pendiente.store(e.nmi_pendiente != 0, Ordering::Release);
            est.nmi_bloqueadas = e.nmi_bloqueadas != 0;
            est.rip_iret = None;
            // Con NMI bloqueadas, el próximo IRET las desbloquea.
            let iret = if est.nmi_bloqueadas { intercepta3::IRET } else { 0 };
            est.vmcb.cambiar32(vmcb::INTERCEPTA_3, intercepta3::IRET, iret);
            est.vmcb.cambiar64(vmcb::SOMBRA, SOMBRA_INTERRUPCIONES, u64::from(e.sombra));
        })?;
        self.actualizar_senal();
        Ok(())
    }

    pub fn leer_salida(&self) -> Result<DetalleSalida, Error> {
        self.con_estado(|est| est.detalle)
    }

    /// Copia del área vectorial del invitado (`fpu::tamano_area()` bytes).
    pub fn leer_vectorial(&self) -> Result<Vec<u8>, Error> {
        self.con_estado(|est| -> Result<Vec<u8>, Error> {
            let bytes = est.area_invitado.bytes();
            let mut copia = Vec::new();
            copia.try_reserve_exact(bytes.len()).map_err(|_| Error::SinMemoria)?;
            copia.extend_from_slice(bytes);
            Ok(copia)
        })?
    }

    /// Reemplaza el área vectorial (se valida como un estado de usuario).
    pub fn escribir_vectorial(&self, datos: &[u8]) -> Result<(), Error> {
        if datos.len() != fpu::tamano_area() {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| est.area_invitado.cargar(datos))?
    }

    /// Mapa de MSR efectivo.
    pub fn leer_mapa_msr(&self) -> Result<Vec<u8>, Error> {
        self.con_estado(|est| -> Result<Vec<u8>, Error> {
            let mut copia = Vec::new();
            copia.try_reserve_exact(TAMANO_MAPA_MSR).map_err(|_| Error::SinMemoria)?;
            copia.extend_from_slice(est.paginas.bytes_mapa_msr());
            Ok(copia)
        })?
    }

    /// Reemplaza el mapa de MSR pedido (8 KiB).
    pub fn escribir_mapa_msr(&self, datos: &[u8]) -> Result<(), Error> {
        if datos.len() != TAMANO_MAPA_MSR {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| {
            est.mapa_pedido.copy_from_slice(datos);
            Self::escribir_mapa_efectivo(est);
        })
    }
}

impl Objeto for ProcesadorVirtual {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::ProcesadorVirtual
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    /// La máquina a la que pertenece.
    fn id_relacionado(&self) -> u64 {
        self.maquina().id()
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::EJECUTAR
            | derechos::ESPERAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}
