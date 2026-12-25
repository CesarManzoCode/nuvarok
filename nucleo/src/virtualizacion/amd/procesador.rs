//! Procesador virtual sobre SVM: su VMCB de 4 KiB, su mapa de MSR de 8 KiB,
//! los registros generales que VMRUN no guarda y lo que el núcleo agrega
//! (TSC_AUX, SPEC_CTRL, bloqueo de NMI).
//!
//! # Entrada y salida del invitado (zona protegida)
//! `retener` hace CLGI y `soltar` STGI. `entrar`: cambia TSC_AUX y SPEC_CTRL →
//! guarda DR6 y DR7 → `svm::correr` → restaura DR6, DR7, SPEC_CTRL y TSC_AUX.
//! Las salidas que el núcleo resuelve sin dormir (interrupciones, NMI,
//! ventana de interrupción, IRET, #MC, #DB y #AC reinyectados, XSETBV,
//! escrituras a trampas) siguen en el ciclo; un fallo de la tabla anidada
//! que hay que llenar sale del ciclo; lo demás va al usuario.

use alloc::boxed::Box;
use alloc::sync::Arc;

use comun::llamadas::Error;

use super::super::anfitrion;
use super::super::decodificar::{self, Modo};
use super::super::formatos::{atributos, evento, ioio, npf, salida};
use super::super::interfaz::{
    ControlInvitado, DetalleSalida, RegistrosInvitado, SegmentoInvitado, SistemaInvitado, TAMANO_MAPA_MSR, control,
    trampa,
};
use super::super::maquina::Maquina;
use super::super::numeracion;
use super::super::respaldo::{
    CR0_INICIAL, Capacidades, Cola, Comun, DR6_INICIAL, DR7_FIJO, DR7_PUNTOS, EXCEPCIONES_NUCLEO, Motivo, PAT_INICIAL,
    Respaldo, VECTOR_AC, VECTOR_DB, VECTOR_GP, VECTOR_UD, Vuelta, componer_mapa_msr, excepcion, xcr0_valido,
};
use super::activacion::{self, Soporte};
use super::svm::{self, RegistrosAsm, Vmcb, intercepta3, intercepta4, tlb, virtual_intr, vmcb};
use crate::cpu::registros::{self, cr0, cr4, efer, msr, rflags};
use crate::cpu::{barrera_prediccion, caracteristicas};
use crate::memoria::fisica::{self, Zona};
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::tareas::Grupo;

/// Orden del bloque del mapa de MSR (8 KiB).
const ORDEN_MAPA_MSR: u32 = 1;
/// Páginas propias de un procesador virtual (VMCB y mapa de MSR), cargadas al grupo.
const PAGINAS_PROPIAS: u64 = 3;
/// Código de salida de #PF.
const SALIDA_EXCEPCION_PF: u64 = salida::EXCEPCION_0 + 14;
/// Bit de la sombra de interrupciones en el campo SOMBRA.
const SOMBRA_INTERRUPCIONES: u64 = 1;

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

/// Estado propio de SVM de un procesador virtual.
struct RespaldoSvm {
    soporte: &'static Soporte,
    vmcb: Vmcb,
    paginas: PaginasPropias,
    registros: RegistrosAsm,
    nmi_bloqueadas: bool,
    /// RIP del IRET interceptado que terminará el bloqueo de NMI.
    rip_iret: Option<u64>,
    /// TLB_CONTROL de la última entrada.
    control_tlb: u8,
    // Del anfitrión, leído en `empezar` y válido hasta `terminar`.
    vmcb_anfitrion: DirFisica,
    tsc_aux_anfitrion: Option<u64>,
    spec_ctrl_manual: bool,
    spec_ctrl_anfitrion: u64,
}

/// Procesador virtual nuevo de `maquina`, en modo real desde `entrada`.
pub fn crear_respaldo(soporte: &'static Soporte, maquina: &Maquina, grupo: Arc<Grupo>, entrada: u64) -> Result<Box<dyn Respaldo>, Error> {
    let paginas = PaginasPropias::reservar(grupo)?;
    let mut r = RespaldoSvm {
        soporte,
        vmcb: Vmcb::desde_pagina(paginas.vmcb),
        paginas,
        registros: RegistrosAsm::default(),
        nmi_bloqueadas: false,
        rip_iret: None,
        control_tlb: tlb::NADA,
        vmcb_anfitrion: DirFisica(0),
        tsc_aux_anfitrion: None,
        spec_ctrl_manual: false,
        spec_ctrl_anfitrion: 0,
    };
    r.preparar_vmcb(maquina, entrada);
    Ok(Box::new(r))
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

impl RespaldoSvm {
    /// Estado inicial: modo real, como tras un reinicio.
    fn preparar_vmcb(&mut self, maquina: &Maquina, entrada: u64) {
        let mapa_msr = self.paginas.mapa_msr;
        let v = &mut self.vmcb;
        v.escribir64(vmcb::IOPM, activacion::mapa_puertos().0);
        v.escribir64(vmcb::MSRPM, mapa_msr.0);
        v.escribir64(vmcb::INTERRUPCION_VIRTUAL, virtual_intr::V_INTR_MASKING);
        v.escribir64(vmcb::NP_ENABLE, 1);
        v.escribir64(vmcb::N_CR3, maquina.raiz());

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

    /// Elige ASID y vaciado del TLB para entrar en `cpu`. Devuelve el TLB_CONTROL usado.
    fn preparar_asid(&mut self, comun: &mut Comun, cpu: usize, generacion: u64) -> u8 {
        let cambio = generacion != comun.generacion_vista || comun.vaciar_tlb;
        let pedir_nuevo = cambio && !self.soporte.vaciado_por_asid;
        let (asid, vaciar_todo) = numeracion::asid_para(cpu, comun.asid, pedir_nuevo, self.soporte.asids);
        let nuevo = asid != comun.asid;
        comun.asid = asid;
        let control_tlb = if vaciar_todo {
            tlb::TODO
        } else if cambio && !nuevo {
            tlb::ASID
        } else {
            tlb::NADA
        };
        self.vmcb.escribir32(vmcb::ASID, asid.asid);
        self.vmcb.escribir8(vmcb::TLB_CONTROL, control_tlb);
        // Bits de limpieza en cero: el procesador recarga toda la VMCB en cada
        // VMRUN (una página de VMCB liberada y reusada nunca hereda nada).
        self.vmcb.escribir32(vmcb::LIMPIEZA, 0);
        control_tlb
    }

    /// Arma EVENTINJ y la ventana de interrupción para la próxima entrada.
    fn preparar_inyeccion(&mut self, comun: &mut Comun, cola: &Cola) {
        let v = &mut self.vmcb;
        let sombra = v.leer64(vmcb::SOMBRA) & SOMBRA_INTERRUPCIONES != 0;
        let mut virtual_ = v.leer64(vmcb::INTERRUPCION_VIRTUAL)
            & !(virtual_intr::V_IRQ | virtual_intr::V_INTR_PRIO | virtual_intr::V_IGN_TPR | virtual_intr::V_INTR_VECTOR);
        let mut i3 = v.leer32(vmcb::INTERCEPTA_3) & !intercepta3::VINTR;
        let mut inyeccion = 0;
        if comun.inyectar & evento::VALIDO != 0 {
            inyeccion = comun.inyectar;
            comun.inyectar = 0;
        } else if !self.nmi_bloqueadas && !sombra && cola.tomar_nmi() {
            inyeccion = evento::VALIDO | evento::TIPO_NMI | 2;
            self.nmi_bloqueadas = true;
            self.rip_iret = None;
            i3 |= intercepta3::IRET;
        }
        if let Some(vector) = cola.mayor() {
            let prioridad = vector >> 4;
            let tpr = virtual_ & virtual_intr::V_TPR;
            let banderas = v.leer64(vmcb::RFLAGS);
            if inyeccion == 0 && banderas & rflags::IF != 0 && !sombra && prioridad > tpr {
                cola.quitar(vector);
                inyeccion = evento::VALIDO | evento::TIPO_INTR | vector;
            } else {
                // Ventana: VINTR sale cuando el invitado podría tomar una
                // interrupción de esa prioridad (IF, sin sombra, sobre su TPR).
                virtual_ |= virtual_intr::V_IRQ | (prioridad << 16);
                i3 |= intercepta3::VINTR;
            }
        }
        if comun.control.instrucciones & control::VENTANA != 0 {
            // Ventana que pidió el usuario: una interrupción virtual que no
            // mira el TPR, interceptada antes de entregarse.
            virtual_ |= virtual_intr::V_IRQ | virtual_intr::V_IGN_TPR | virtual_intr::V_INTR_PRIO;
            i3 |= intercepta3::VINTR;
        }
        v.escribir64(vmcb::INTERRUPCION_VIRTUAL, virtual_);
        v.escribir32(vmcb::INTERCEPTA_3, i3);
        v.escribir64(vmcb::EVENTINJ, inyeccion);
    }

    fn registrar_salida(&self, comun: &mut Comun, codigo: u64) {
        let v = &self.vmcb;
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
        if self.soporte.decodificacion_asistida && (codigo == salida::NPF || codigo == SALIDA_EXCEPCION_PF) {
            let (cantidad, bytes) = v.instruccion();
            d.bytes_instruccion = cantidad as u32;
            d.instruccion = bytes;
        }
        comun.detalle = d;
    }

    /// Avanza el RIP del invitado tras emular una instrucción (termina la
    /// sombra de interrupciones, como la instrucción misma).
    fn avanzar(&mut self, rip: u64) {
        self.vmcb.escribir64(vmcb::RIP, rip);
        self.vmcb.cambiar64(vmcb::SOMBRA, SOMBRA_INTERRUPCIONES, 0);
    }

    /// XSETBV: XCR0 del invitado, validado como lo haría la CPU.
    fn emular_xsetbv(&mut self, comun: &mut Comun) {
        let v = &self.vmcb;
        if !caracteristicas().xsave || v.leer64(vmcb::CR4) & cr4::OSXSAVE == 0 {
            comun.inyectar = excepcion(VECTOR_UD, None);
            return;
        }
        let valor = (v.leer64(vmcb::RAX) & 0xFFFF_FFFF) | ((self.registros.rdx & 0xFFFF_FFFF) << 32);
        if self.registros.rcx as u32 != 0 || v.leer8(vmcb::CPL) != 0 || !xcr0_valido(valor) {
            comun.inyectar = excepcion(VECTOR_GP, Some(0));
            return;
        }
        comun.xcr0 = valor;
        let siguiente = v.leer64(vmcb::NRIP);
        self.avanzar(siguiente);
    }

    /// Registros generales en el orden de la codificación x86.
    fn registros_x86(&self) -> decodificar::Registros {
        let r = &self.registros;
        [
            self.vmcb.leer64(vmcb::RAX),
            r.rcx,
            r.rdx,
            r.rbx,
            self.vmcb.leer64(vmcb::RSP),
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
    fn atender_fallo_anidado(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        let info1 = comun.detalle.info1;
        let gpa = comun.detalle.info2;
        if info1 & npf::RESERVADO != 0 {
            crate::error!(
                "virtualizacion: la tabla anidada de la máquina {} tiene bits reservados en {:#x} (código {:#x})",
                vuelta.maquina.id(),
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
            && info1 & npf::TRADUCCION_FINAL != 0
            && self.soporte.decodificacion_asistida
            && self.vmcb.leer64(vmcb::RFLAGS) & rflags::TF == 0
        {
            let (cantidad, bytes) = (comun.detalle.bytes_instruccion as usize, comun.detalle.instruccion);
            let registros = self.registros_x86();
            if let Some(e) = decodificar::escritura(&bytes, cantidad, modo_invitado(&self.vmcb), &registros)
                // Solo accesos alineados a su tamaño: uno que cruzara desde
                // una página normal no empezaría en `gpa`.
                && gpa % u64::from(e.tamano) == 0
                && vuelta.maquina.entregar_escritura(trampa::MMIO, gpa, e.tamano, e.valor, vuelta.procesador)
            {
                let rip = self.vmcb.leer64(vmcb::RIP).wrapping_add(u64::from(e.largo));
                self.avanzar(rip);
                return None;
            }
        }
        Some(Motivo::Fallo { gpa, escritura, ejecucion })
    }

    /// IOIO: un `OUT` simple a una trampa de puertos se entrega y se sigue;
    /// todo lo demás va al usuario.
    fn atender_puerto(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        let info1 = comun.detalle.info1;
        if info1 & (ioio::ENTRADA | ioio::CADENA | ioio::REPETIDA) != 0
            || self.vmcb.leer64(vmcb::RFLAGS) & rflags::TF != 0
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
        let valor = self.vmcb.leer64(vmcb::RAX) & mascara;
        if vuelta.maquina.entregar_escritura(trampa::PUERTOS, puerto, tamano, valor, vuelta.procesador) {
            let siguiente = comun.detalle.info2;
            self.avanzar(siguiente);
            return None;
        }
        Some(Motivo::Usuario)
    }
}

impl Respaldo for RespaldoSvm {
    fn empezar(&mut self, _comun: &mut Comun, maquina: &Maquina, cpu: usize) -> Result<(), Error> {
        self.vmcb_anfitrion = activacion::paginas_cpu(cpu)?.vmcb_anfitrion;
        let c = caracteristicas();
        self.tsc_aux_anfitrion = (c.rdtscp || c.rdpid).then(|| registros::leer_msr(msr::TSC_AUX));
        self.spec_ctrl_manual = self.soporte.spec_ctrl && !self.soporte.spec_ctrl_virtual;
        self.spec_ctrl_anfitrion = if self.spec_ctrl_manual { registros::leer_msr(msr::SPEC_CTRL) } else { 0 };
        if numeracion::cambiar_maquina(cpu, maquina.id()) {
            barrera_prediccion();
        }
        Ok(())
    }

    fn retener(&mut self) {
        // SEGURIDAD: SVME está activo en esta CPU (`paginas_cpu` lo comprobó);
        // se vuelve a encender GIF en esta misma vuelta sin dormir.
        unsafe { svm::clgi() };
    }

    fn soltar(&mut self) {
        // SEGURIDAD: SVME activo y estado del anfitrión restaurado por completo.
        unsafe { svm::stgi() };
    }

    fn preparar(&mut self, comun: &mut Comun, cola: &Cola, cpu: usize, generacion: u64) {
        self.control_tlb = self.preparar_asid(comun, cpu, generacion);
        self.preparar_inyeccion(comun, cola);
    }

    fn entrar(&mut self, comun: &mut Comun) {
        // Estado del invitado que VMRUN no cambia, con GIF = 0.
        let cambiar_tsc_aux = self.tsc_aux_anfitrion.is_some_and(|a| a != comun.tsc_aux);
        if cambiar_tsc_aux {
            // SEGURIDAD: TSC_AUX existe (RDTSCP o RDPID); valor de 32 bits validado.
            unsafe { registros::escribir_msr(msr::TSC_AUX, comun.tsc_aux) };
        }
        if self.spec_ctrl_manual && comun.spec_ctrl != self.spec_ctrl_anfitrion {
            // SEGURIDAD: SPEC_CTRL existe; solo bits que la CPU admite (validado).
            unsafe { registros::escribir_msr(msr::SPEC_CTRL, comun.spec_ctrl) };
        }
        let (dr6, dr7) = anfitrion::leer_depuracion();

        // SEGURIDAD: GIF = 0 e IF = 0; SVME y VM_HSAVE_PA puestos en esta
        // CPU; la VMCB la armó el núcleo (VMRUN interceptado, tablas
        // anidadas, ASID distinto de cero) y el anfitrión es la página de
        // esta CPU.
        unsafe { svm::correr(self.vmcb.fisica(), self.vmcb_anfitrion, &mut self.registros) };

        // SEGURIDAD: valores de esta CPU leídos antes de VMRUN.
        unsafe { anfitrion::restaurar_depuracion(dr6, dr7) };
        if self.spec_ctrl_manual {
            comun.spec_ctrl = registros::leer_msr(msr::SPEC_CTRL);
            if comun.spec_ctrl != self.spec_ctrl_anfitrion {
                // SEGURIDAD: valor del anfitrión leído al empezar.
                unsafe { registros::escribir_msr(msr::SPEC_CTRL, self.spec_ctrl_anfitrion) };
            }
        }
        if cambiar_tsc_aux && let Some(aux) = self.tsc_aux_anfitrion {
            // SEGURIDAD: valor del anfitrión leído al empezar.
            unsafe { registros::escribir_msr(msr::TSC_AUX, aux) };
        }
    }

    fn atender_salida(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        let codigo = self.vmcb.leer64(vmcb::EXITCODE);
        if codigo != salida::INVALIDO {
            comun.generacion_vista = vuelta.generacion;
            comun.vaciar_tlb = false;
            if self.control_tlb == tlb::TODO {
                numeracion::vaciado_hecho(vuelta.cpu);
            }
        }
        self.registrar_salida(comun, codigo);
        if codigo == salida::INVALIDO {
            return Some(Motivo::Usuario);
        }

        // Evento que se estaba entregando: se completa en la próxima entrada.
        // Las interrupciones por software, #BP y #OF no se reinyectan: el RIP
        // sigue en la instrucción, que al volver a ejecutarse las produce otra vez.
        let info = comun.detalle.info_interrupcion;
        if info & evento::VALIDO != 0 {
            let vector = info & evento::VECTOR;
            let tipo = info & evento::TIPO;
            let por_software = tipo == evento::TIPO_SOFTWARE || (tipo == evento::TIPO_EXCEPCION && (vector == 3 || vector == 4));
            if !por_software {
                comun.inyectar = info & !evento::RESERVADOS;
            }
        }
        let rip = self.vmcb.leer64(vmcb::RIP);
        if self.nmi_bloqueadas && self.rip_iret.is_some_and(|r| r != rip) {
            self.nmi_bloqueadas = false;
            self.rip_iret = None;
        }

        let excepciones = comun.control.excepciones;
        match codigo {
            // La ventana que pidió el usuario le llega; la del núcleo (para
            // sus pendientes) se resuelve en la próxima entrada.
            salida::VINTR if comun.control.instrucciones & control::VENTANA != 0 => Some(Motivo::Usuario),
            salida::INTR | salida::NMI | salida::SMI | salida::INIT | salida::VINTR => None,
            salida::IRET => {
                self.rip_iret = Some(rip);
                self.vmcb.cambiar32(vmcb::INTERCEPTA_3, intercepta3::IRET, 0);
                None
            }
            salida::EXCEPCION_MC => {
                // SEGURIDAD: GIF = 1 y estado del anfitrión completo.
                unsafe { anfitrion::entregar_machine_check() };
                None
            }
            salida::EXCEPCION_DB if excepciones & (1 << VECTOR_DB) == 0 => {
                comun.inyectar = excepcion(VECTOR_DB, None);
                None
            }
            salida::EXCEPCION_AC if excepciones & (1 << VECTOR_AC) == 0 => {
                comun.inyectar = excepcion(VECTOR_AC, Some(0));
                None
            }
            salida::XSETBV => {
                self.emular_xsetbv(comun);
                None
            }
            salida::NPF => self.atender_fallo_anidado(comun, vuelta),
            salida::IOIO => self.atender_puerto(comun, vuelta),
            _ => Some(Motivo::Usuario),
        }
    }

    fn terminar(&mut self) {}

    fn leer_generales(&self) -> RegistrosInvitado {
        let v = &self.vmcb;
        let r = &self.registros;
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
    }

    fn escribir_generales(&mut self, g: &RegistrosInvitado) {
        let v = &mut self.vmcb;
        v.escribir64(vmcb::RAX, g.rax);
        v.escribir64(vmcb::RSP, g.rsp);
        v.escribir64(vmcb::RIP, g.rip);
        v.escribir64(vmcb::RFLAGS, g.rflags | rflags::RESERVADO_1);
        self.registros = RegistrosAsm {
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
    }

    fn leer_sistema(&self, comun: &Comun) -> SistemaInvitado {
        let v = &self.vmcb;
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
            xcr0: comun.xcr0,
            tsc_aux: comun.tsc_aux,
            spec_ctrl: if self.soporte.spec_ctrl_virtual { v.leer64(vmcb::SPEC_CTRL) } else { comun.spec_ctrl },
            cpl: u32::from(v.leer8(vmcb::CPL)),
            _relleno: 0,
        }
    }

    fn escribir_sistema(&mut self, comun: &mut Comun, s: &SistemaInvitado) -> Result<(), Error> {
        let v = &mut self.vmcb;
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
        if self.soporte.spec_ctrl_virtual {
            v.escribir64(vmcb::SPEC_CTRL, s.spec_ctrl);
        }
        comun.spec_ctrl = s.spec_ctrl;
        comun.xcr0 = s.xcr0;
        comun.tsc_aux = s.tsc_aux;
        comun.vaciar_tlb = true;
        Ok(())
    }

    fn aplicar_control(&mut self, c: &ControlInvitado) -> Result<(), Error> {
        let v = &mut self.vmcb;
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
        Ok(())
    }

    fn aplicar_mapa_msr(&mut self, pedido: &[u8], capacidades: &Capacidades) {
        componer_mapa_msr(self.paginas.bytes_mapa_msr(), pedido, capacidades);
    }

    fn mapa_msr(&mut self) -> &[u8] {
        self.paginas.bytes_mapa_msr()
    }

    fn bloqueos(&self) -> (bool, bool) {
        (self.nmi_bloqueadas, self.vmcb.leer64(vmcb::SOMBRA) & SOMBRA_INTERRUPCIONES != 0)
    }

    fn fijar_bloqueos(&mut self, nmi: bool, sombra: bool) {
        self.nmi_bloqueadas = nmi;
        self.rip_iret = None;
        // Con NMI bloqueadas, el próximo IRET las desbloquea.
        let iret = if nmi { intercepta3::IRET } else { 0 };
        self.vmcb.cambiar32(vmcb::INTERCEPTA_3, intercepta3::IRET, iret);
        self.vmcb.cambiar64(vmcb::SOMBRA, SOMBRA_INTERRUPCIONES, u64::from(sombra));
    }
}
