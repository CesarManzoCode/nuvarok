//! Traducción de las salidas de VT-x al formato de la interfaz (códigos,
//! EXITINFO y EXITINTINFO de SVM) y lo que el núcleo resuelve sin el usuario.
//!
//! Lo que puede leer memoria del invitado (y por eso dormir) queda en
//! `Pendiente` y se hace en `completar_pendiente`, fuera del ciclo.

use core::mem::replace;

use comun::llamadas::Error;

use super::super::anfitrion;
use super::super::decodificar::{self, Modo};
use super::super::formatos::{ACCESO_POR_MOV, cambio_tarea, evento, ioio, npf, salida};
use super::super::interfaz::{DetalleSalida, control, trampa};
use super::super::maquina::Maquina;
use super::super::respaldo::{
    CR0_INICIAL, Comun, Motivo, VECTOR_AC, VECTOR_DB, VECTOR_GP, VECTOR_UD, Vuelta, excepcion, xcr0_valido,
};
use super::activacion::{CR0_CD, CR0_NW, activa};
use super::estado::{self, CR0_EXISTENTES, CS, Estado, TR};
use super::procesador::{Pendiente, RespaldoVmx};
use super::recorrido;
use super::vmx::{self, Corrida, FALLO_DE_ENTRADA, FalloVmx, campo, info_evento, interruptibilidad, secundarios};
use super::volcado;
use crate::cpu::registros::{self, Cpuid, cpuid, cr0, cr4, rflags};
use crate::cpu::{caracteristicas, fpu};

/// Causas básicas de salida (apéndice C).
mod causa {
    pub const EXCEPCION_O_NMI: u32 = 0;
    pub const INTERRUPCION_EXTERNA: u32 = 1;
    pub const TRIPLE_FALLO: u32 = 2;
    pub const INIT: u32 = 3;
    pub const VENTANA_INTERRUPCION: u32 = 7;
    pub const VENTANA_NMI: u32 = 8;
    pub const CAMBIO_TAREA: u32 = 9;
    pub const CPUID: u32 = 10;
    pub const GETSEC: u32 = 11;
    pub const HLT: u32 = 12;
    pub const INVD: u32 = 13;
    pub const INVLPG: u32 = 14;
    pub const RDPMC: u32 = 15;
    pub const RDTSC: u32 = 16;
    pub const RSM: u32 = 17;
    pub const VMCALL: u32 = 18;
    pub const VMCLEAR: u32 = 19;
    pub const VMXON: u32 = 27;
    pub const ACCESO_CR: u32 = 28;
    pub const ACCESO_DR: u32 = 29;
    pub const PUERTO: u32 = 30;
    pub const RDMSR: u32 = 31;
    pub const WRMSR: u32 = 32;
    pub const ESTADO_INVALIDO: u32 = 33;
    pub const MSR_INVALIDO: u32 = 34;
    pub const MWAIT: u32 = 36;
    pub const MONITOR: u32 = 39;
    pub const PAUSE: u32 = 40;
    pub const MACHINE_CHECK_AL_ENTRAR: u32 = 41;
    pub const TPR_BAJO: u32 = 43;
    pub const GDTR_IDTR: u32 = 46;
    pub const LDTR_TR: u32 = 47;
    pub const VIOLACION_EPT: u32 = 48;
    pub const MALA_CONFIGURACION_EPT: u32 = 49;
    pub const INVEPT: u32 = 50;
    pub const RDTSCP: u32 = 51;
    pub const TEMPORIZADOR: u32 = 52;
    pub const INVVPID: u32 = 53;
    pub const WBINVD: u32 = 54;
    pub const XSETBV: u32 = 55;
    pub const INVPCID: u32 = 58;
    pub const VMFUNC: u32 = 59;
    pub const ENCLS: u32 = 60;
    pub const SEAMCALL: u32 = 76;
    pub const TDCALL: u32 = 77;
}

/// Bits de la calificación de una violación de EPT.
mod violacion {
    pub const ESCRITURA: u64 = 1 << 1;
    pub const EJECUCION: u64 = 1 << 2;
    /// Permisos que daba la tabla; todos en cero = no presente.
    pub const PERMISOS: u64 = 7 << 3;
    pub const LINEAL_VALIDA: u64 = 1 << 7;
    /// Con lineal válida: el acceso final, no el recorrido de las tablas del invitado.
    pub const FINAL: u64 = 1 << 8;
    pub const NMI_DESBLOQUEADA: u64 = 1 << 12;
}

/// Veces que se muestra el VMCS entero por procesador virtual.
const MAX_VOLCADOS: u32 = 4;
/// Bits de DR6 que informa una #DB: B0 a B3, BD y BS.
const DR6_PUNTOS: u64 = 0xF;
const DR6_INFORMADOS: u64 = DR6_PUNTOS | (1 << 13) | (1 << 14);
const DR7_GD: u64 = 1 << 13;
const VECTOR_DF: u32 = 8;
const VECTOR_PF: u32 = 14;
const VECTOR_MC: u32 = 18;

impl RespaldoVmx {
    /// Registra la salida con el formato de la interfaz y la atiende si se
    /// puede sin dormir. `None` = volver a entrar.
    pub(super) fn traducir_salida(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        if let Corrida::NoEntro(_) | Corrida::SinRetorno = self.corrida {
            return Some(self.rechazada(comun, vuelta));
        }
        let causa = self.salida.motivo & 0xFFFF;
        if self.salida.motivo & FALLO_DE_ENTRADA != 0 {
            if causa == causa::MACHINE_CHECK_AL_ENTRAR {
                // SEGURIDAD: la salida cargó el estado del anfitrión e IF = 0.
                unsafe { anfitrion::entregar_machine_check() };
                return None;
            }
            return Some(self.rechazada(comun, vuelta));
        }
        self.recuperar_evento(comun);
        self.recuperar_bloqueo_nmi(causa);

        let s = self.salida;
        let instrucciones = comun.control.instrucciones;
        let siguiente = self.e.rip_mas(s.largo);
        match causa {
            causa::EXCEPCION_O_NMI => self.atender_excepcion(comun),
            causa::INTERRUPCION_EXTERNA | causa::VENTANA_NMI | causa::TPR_BAJO | causa::TEMPORIZADOR => None,
            causa::INIT => {
                crate::aviso!("virtualizacion: una señal INIT sacó al procesador virtual {}; se ignora", vuelta.procesador);
                None
            }
            // La ventana que pidió el usuario le llega; la del núcleo se
            // resuelve en la próxima entrada.
            causa::VENTANA_INTERRUPCION if instrucciones & control::VENTANA != 0 => {
                self.al_usuario(comun, salida::VINTR, 0, 0, 0)
            }
            causa::VENTANA_INTERRUPCION => None,
            causa::TRIPLE_FALLO => self.al_usuario(comun, salida::APAGADO, 0, 0, 0),
            causa::CAMBIO_TAREA => self.cambio_de_tarea(comun),
            causa::CPUID if instrucciones & control::CPUID == 0 => {
                self.cpuid_nativo(comun);
                self.e.avanzar(siguiente);
                None
            }
            causa::CPUID => self.al_usuario(comun, salida::CPUID, 0, 0, siguiente),
            causa::HLT => self.al_usuario(comun, salida::HLT, 0, 0, siguiente),
            causa::INVD => self.al_usuario(comun, salida::INVD, 0, 0, siguiente),
            causa::INVLPG => self.al_usuario(comun, salida::INVLPG, s.calificacion, 0, siguiente),
            causa::RDPMC => self.al_usuario(comun, salida::RDPMC, 0, 0, siguiente),
            causa::RDTSC if instrucciones & control::RDTSC == 0 => self.tsc_nativo(comun, false, siguiente),
            causa::RDTSC => self.al_usuario(comun, salida::RDTSC, 0, 0, siguiente),
            causa::RDTSCP if instrucciones & control::RDTSCP == 0 => self.tsc_nativo(comun, true, siguiente),
            causa::RDTSCP => self.al_usuario(comun, salida::RDTSCP, 0, 0, siguiente),
            causa::RSM => self.al_usuario(comun, salida::RSM, 0, 0, siguiente),
            causa::VMCALL => self.al_usuario(comun, salida::VMMCALL, 0, 0, siguiente),
            // Instrucciones que el invitado no tiene: VMX, SMX, SGX y TDX.
            causa::GETSEC
            | causa::VMCLEAR..=causa::VMXON
            | causa::INVEPT
            | causa::INVVPID
            | causa::VMFUNC
            | causa::ENCLS
            | causa::SEAMCALL
            | causa::TDCALL => {
                comun.inyectar = excepcion(VECTOR_UD, None);
                None
            }
            causa::ACCESO_CR => self.acceso_cr(comun, siguiente),
            causa::ACCESO_DR => {
                let numero = s.calificacion & 7;
                let base = if s.calificacion & (1 << 4) != 0 { salida::LECTURA_DR0 } else { salida::ESCRITURA_DR0 };
                self.al_usuario(comun, base + numero, ACCESO_POR_MOV | registro_general(s.calificacion), 0, siguiente)
            }
            causa::PUERTO => self.atender_puerto(comun, vuelta, siguiente),
            causa::RDMSR => self.al_usuario(comun, salida::MSR, 0, 0, siguiente),
            causa::WRMSR => self.al_usuario(comun, salida::MSR, 1, 0, siguiente),
            causa::MWAIT => self.al_usuario(comun, salida::MWAIT, 0, 0, siguiente),
            causa::MONITOR => self.al_usuario(comun, salida::MONITOR, 0, 0, siguiente),
            causa::PAUSE => self.al_usuario(comun, salida::PAUSE, 0, 0, siguiente),
            causa::GDTR_IDTR => {
                let codigo = match (s.detalle >> 28) & 3 {
                    0 => salida::LECTURA_GDTR,
                    1 => salida::LECTURA_IDTR,
                    2 => salida::ESCRITURA_GDTR,
                    _ => salida::ESCRITURA_IDTR,
                };
                self.al_usuario(comun, codigo, 0, 0, siguiente)
            }
            causa::LDTR_TR => {
                let codigo = match (s.detalle >> 28) & 3 {
                    0 => salida::LECTURA_LDTR,
                    1 => salida::LECTURA_TR,
                    2 => salida::ESCRITURA_LDTR,
                    _ => salida::ESCRITURA_TR,
                };
                self.al_usuario(comun, codigo, 0, 0, siguiente)
            }
            causa::VIOLACION_EPT => self.atender_violacion(comun, vuelta),
            causa::MALA_CONFIGURACION_EPT => {
                // Leer la tabla toma un cerrojo durmiente: va fuera del ciclo.
                self.fallo_anidado(comun, npf::PRESENTE | npf::RESERVADO, s.fisica);
                self.pendiente = Pendiente::TablaMala { gpa: s.fisica };
                Some(Motivo::Revisar)
            }
            causa::WBINVD => self.al_usuario(comun, salida::WBINVD, 0, 0, siguiente),
            causa::XSETBV => {
                self.emular_xsetbv(comun, siguiente);
                None
            }
            causa::INVPCID => {
                self.emular_invpcid(comun, siguiente);
                None
            }
            _ => {
                crate::error!(
                    "virtualizacion: VT-x dio una causa de salida que el núcleo no conoce ({}) en el procesador virtual {}",
                    causa,
                    vuelta.procesador
                );
                self.volcar(vuelta);
                self.al_usuario(comun, salida::INVALIDO, u64::from(s.motivo), s.calificacion, 0)
            }
        }
    }

    // --- Detalle de la salida ---------------------------------------------------------

    /// Registra la salida para el usuario.
    fn al_usuario(&self, comun: &mut Comun, codigo: u64, info1: u64, info2: u64, rip_siguiente: u64) -> Option<Motivo> {
        self.registrar(comun, codigo, info1, info2, rip_siguiente);
        Some(Motivo::Usuario)
    }

    fn registrar(&self, comun: &mut Comun, codigo: u64, info1: u64, info2: u64, rip_siguiente: u64) {
        comun.detalle = DetalleSalida {
            codigo,
            info1,
            info2,
            info_interrupcion: self.evento_original(),
            rip_siguiente,
            ..DetalleSalida::default()
        };
    }

    /// Registra un fallo de la tabla anidada en `gpa`.
    fn fallo_anidado(&self, comun: &mut Comun, info1: u64, gpa: u64) {
        self.registrar(comun, salida::NPF, info1 | npf::USUARIO, gpa, 0);
        comun.detalle.direccion_fisica = gpa;
    }

    /// Evento que se estaba entregando, con el formato de EXITINTINFO (0 = ninguno).
    fn evento_original(&self) -> u64 {
        let o = self.salida.original;
        if self.salida.motivo & FALLO_DE_ENTRADA != 0 || o & info_evento::VALIDO == 0 {
            return 0;
        }
        // En SVM, INT1, INT3 e INTO son excepciones.
        let tipo = match o & info_evento::TIPO {
            info_evento::TIPO_INT1 | info_evento::TIPO_EXCEPCION_SOFTWARE => evento::TIPO_EXCEPCION,
            otro => u64::from(otro),
        };
        let mut e = evento::VALIDO | tipo | u64::from(o & info_evento::VECTOR);
        if o & info_evento::CON_CODIGO != 0 {
            e |= evento::EV | (u64::from(self.salida.codigo_original) << evento::DESPLAZAMIENTO_CODIGO);
        }
        e
    }

    /// Deja para la próxima entrada el evento que la salida interrumpió. Los
    /// que produjo una instrucción no: el RIP sigue en ella y los repite.
    fn recuperar_evento(&mut self, comun: &mut Comun) {
        let tipo = self.salida.original & info_evento::TIPO;
        let por_software = matches!(
            tipo,
            info_evento::TIPO_INTERRUPCION_SOFTWARE | info_evento::TIPO_INT1 | info_evento::TIPO_EXCEPCION_SOFTWARE
        );
        let original = self.evento_original();
        if original != 0 && !por_software {
            comun.inyectar = original;
        }
    }

    /// Si IRET terminó el bloqueo de NMI y después falló, el bloqueo sigue:
    /// el IRET se va a repetir (SDM vol. 3, 30.2.3).
    fn recuperar_bloqueo_nmi(&mut self, causa: u32) {
        let s = &self.salida;
        let desbloqueada = match causa {
            causa::EXCEPCION_O_NMI => {
                s.evento & info_evento::NMI_DESBLOQUEADA != 0 && s.evento & info_evento::VECTOR != VECTOR_DF
            }
            causa::VIOLACION_EPT => s.calificacion & violacion::NMI_DESBLOQUEADA != 0,
            _ => false,
        };
        if desbloqueada && s.original & info_evento::VALIDO == 0 {
            self.e.interruptibilidad |= interruptibilidad::NMI;
        }
    }

    /// La entrada no ocurrió: muestra por qué, con el VMCS entero las
    /// primeras veces, y lo devuelve como estado inválido.
    fn rechazada(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Motivo {
        let s = self.salida;
        let causa = s.motivo & 0xFFFF;
        let (info1, info2) = match self.corrida {
            Corrida::Salio => {
                let que = match causa {
                    causa::ESTADO_INVALIDO => match s.calificacion {
                        2 => "estado del invitado inválido: los PDPTE",
                        3 => "estado del invitado inválido: una NMI en la sombra de STI",
                        4 => "estado del invitado inválido: el puntero de enlace del VMCS",
                        _ => "estado del invitado inválido",
                    },
                    causa::MSR_INVALIDO => "no se pudo cargar un MSR del invitado (la calificación es su lugar en la lista, desde 1)",
                    _ => "la entrada falló con una causa que el núcleo no conoce",
                };
                crate::error!(
                    "virtualizacion: procesador virtual {}: {} (motivo {:#x}, calificación {:#x})",
                    vuelta.procesador,
                    que,
                    s.motivo,
                    s.calificacion
                );
                (u64::from(s.motivo), s.calificacion)
            }
            Corrida::NoEntro(fallo) => {
                let numero = match fallo {
                    // SEGURIDAD: en operación VMX (`atender_salida` lo comprobó) e IF = 0.
                    FalloVmx::Valido => unsafe { vmx::intentar_leer(campo::ERROR_INSTRUCCION) }.unwrap_or(0),
                    FalloVmx::Invalido => 0,
                };
                crate::error!(
                    "virtualizacion: procesador virtual {}: el procesador no entró al invitado: {} (error {})",
                    vuelta.procesador,
                    if numero == 0 { "no hay VMCS actual" } else { vmx::texto_error(numero as u32) },
                    numero
                );
                (0, numero)
            }
            Corrida::SinRetorno => {
                crate::error!(
                    "virtualizacion: procesador virtual {}: no se pudo escribir en el VMCS a dónde vuelve la salida",
                    vuelta.procesador
                );
                (0, 0)
            }
        };
        self.volcar(vuelta);
        comun.detalle = DetalleSalida { codigo: salida::INVALIDO, info1, info2, ..DetalleSalida::default() };
        Motivo::Usuario
    }

    fn volcar(&mut self, vuelta: &Vuelta) {
        if self.volcados >= MAX_VOLCADOS || !activa(vuelta.cpu) {
            return;
        }
        self.volcados += 1;
        // SEGURIDAD: en operación VMX (recién comprobado) con el VMCS de este
        // procesador virtual actual e IF = 0.
        unsafe { volcado::mostrar() };
    }

    // --- Salidas que el núcleo atiende ------------------------------------------------

    fn atender_excepcion(&mut self, comun: &mut Comun) -> Option<Motivo> {
        let s = self.salida;
        let vector = s.evento & info_evento::VECTOR;
        let tipo = s.evento & info_evento::TIPO;
        if tipo == info_evento::TIPO_NMI {
            // La del anfitrión, ya entregada en `entrar`.
            return None;
        }
        if vector == VECTOR_MC {
            // SEGURIDAD: estado del anfitrión completo e IF = 0.
            unsafe { anfitrion::entregar_machine_check() };
            return None;
        }
        let por_software = tipo == info_evento::TIPO_INT1 || tipo == info_evento::TIPO_EXCEPCION_SOFTWARE;
        let siguiente = if por_software { self.e.rip_mas(s.largo) } else { 0 };
        if vector == VECTOR_DB as u32 {
            // En una #DB que sale, el procesador no toca DR6 ni DR7.
            self.e.dr6 = (self.e.dr6 & !DR6_PUNTOS) | (s.calificacion & DR6_INFORMADOS);
            self.e.dr7 &= !DR7_GD;
            // SEGURIDAD: en operación VMX con el VMCS propio actual e IF = 0.
            unsafe { vmx::escribir(campo::DR7, self.e.dr7) };
        }
        let pedida = comun.control.excepciones & (1 << vector) != 0;
        if !pedida && vector == VECTOR_DB as u32 {
            if por_software {
                // INT1 es una trampa: su #DB vuelve a la instrucción siguiente.
                self.e.rip = siguiente;
            }
            comun.inyectar = excepcion(VECTOR_DB, None);
            return None;
        }
        if !pedida && vector == VECTOR_AC as u32 {
            comun.inyectar = excepcion(VECTOR_AC, Some(0));
            return None;
        }
        let codigo = if s.evento & info_evento::CON_CODIGO != 0 { u64::from(s.codigo_evento) } else { 0 };
        let info2 = if vector == VECTOR_PF { s.calificacion } else { 0 };
        self.al_usuario(comun, salida::EXCEPCION_0 + u64::from(vector), codigo, info2, siguiente)
    }

    fn cambio_de_tarea(&mut self, comun: &mut Comun) -> Option<Motivo> {
        let s = self.salida;
        let tipo = s.original & info_evento::TIPO;
        let entregando = s.original & info_evento::VALIDO != 0;
        let (mut info2, por_instruccion) = match (s.calificacion >> 30) & 3 {
            0 => (0, true),
            1 => (cambio_tarea::POR_IRET, true),
            2 => (cambio_tarea::POR_SALTO, true),
            // Por la IDT: de una instrucción solo si el evento es por software.
            _ => (0, entregando && tipo >= info_evento::TIPO_INTERRUPCION_SOFTWARE),
        };
        if entregando && s.original & info_evento::CON_CODIGO != 0 {
            info2 |= cambio_tarea::CON_CODIGO | u64::from(s.codigo_original);
        }
        if self.e.rflags & rflags::RF != 0 {
            info2 |= cambio_tarea::RF;
        }
        let siguiente = if por_instruccion { self.e.rip_mas(s.largo) } else { 0 };
        self.al_usuario(comun, salida::CAMBIO_TAREA, s.calificacion & 0xFFFF, info2, siguiente)
    }

    /// CPUID del procesador, sin lo que el invitado no puede usar y con lo
    /// que depende de su CR4 y su XCR0.
    fn cpuid_nativo(&mut self, comun: &Comun) {
        const OSXSAVE: u32 = 1 << 27;
        const VMX_Y_SMX: u32 = (1 << 5) | (1 << 6);
        // EBX de la hoja 7: SGX.
        const SGX: u32 = 1 << 2;
        const INVPCID: u32 = 1 << 10;
        const PKU: u32 = 1 << 3;
        const OSPKE: u32 = 1 << 4;
        // ECX de la hoja 7: WAITPKG, CET_SS, Key Locker, ENQCMD, SGX_LC y PKS.
        const ECX7_SIN: u32 = (1 << 5) | (1 << 7) | (1 << 23) | (1 << 29) | (1 << 30) | (1 << 31);
        // EDX de la hoja 7: UINTR, PCONFIG y CET_IBT.
        const EDX7_SIN: u32 = (1 << 5) | (1 << 18) | (1 << 20);
        const XSAVES: u32 = 1 << 3;

        let (hoja, subhoja) = (self.registros.rax as u32, self.registros.rcx as u32);
        let xcr0_anfitrion = fpu::xcr0();
        let cambiar = caracteristicas().xsave && comun.xcr0 != xcr0_anfitrion;
        if cambiar {
            // La hoja 0xD informa tamaños según XCR0.
            // SEGURIDAD: valor comprobado por `xcr0_valido`; IF = 0 hasta reponerlo.
            unsafe { registros::escribir_xcr0(comun.xcr0) };
        }
        let mut r: Cpuid = cpuid(hoja, subhoja);
        if cambiar {
            // SEGURIDAD: el XCR0 de siempre del anfitrión.
            unsafe { registros::escribir_xcr0(xcr0_anfitrion) };
        }
        match (hoja, subhoja) {
            (1, _) => {
                r.ecx &= !(VMX_Y_SMX | OSXSAVE);
                if self.e.cr4 & cr4::OSXSAVE != 0 {
                    r.ecx |= OSXSAVE;
                }
            }
            (7, 0) => {
                r.ebx &= !SGX;
                if self.soporte.secundarios & secundarios::INVPCID == 0 {
                    r.ebx &= !INVPCID;
                }
                r.ecx &= !(ECX7_SIN | OSPKE);
                if estado::cr4_permitidos(self.soporte) & cr4::PKE == 0 {
                    r.ecx &= !PKU;
                } else if self.e.cr4 & cr4::PKE != 0 {
                    r.ecx |= OSPKE;
                }
                r.edx &= !EDX7_SIN;
            }
            (0xD, 1) => r.eax &= !XSAVES,
            _ => {}
        }
        self.registros.rax = u64::from(r.eax);
        self.registros.rbx = u64::from(r.ebx);
        self.registros.rcx = u64::from(r.ecx);
        self.registros.rdx = u64::from(r.edx);
    }

    /// RDTSC o RDTSCP que salió solo porque el usuario pidió la otra (VT-x
    /// las saca con un mismo control).
    fn tsc_nativo(&mut self, comun: &Comun, con_aux: bool, siguiente: u64) -> Option<Motivo> {
        let tsc = registros::leer_tsc().wrapping_add(comun.control.desplazamiento_tsc);
        self.registros.rax = tsc & 0xFFFF_FFFF;
        self.registros.rdx = tsc >> 32;
        if con_aux {
            self.registros.rcx = comun.tsc_aux;
        }
        self.e.avanzar(siguiente);
        None
    }

    /// XSETBV: XCR0 del invitado, validado como lo haría la CPU.
    fn emular_xsetbv(&mut self, comun: &mut Comun, siguiente: u64) {
        if !caracteristicas().xsave || self.e.cr4 & cr4::OSXSAVE == 0 {
            comun.inyectar = excepcion(VECTOR_UD, None);
            return;
        }
        let valor = (self.registros.rax & 0xFFFF_FFFF) | ((self.registros.rdx & 0xFFFF_FFFF) << 32);
        if self.registros.rcx as u32 != 0 || self.e.cpl() != 0 || !xcr0_valido(valor) {
            comun.inyectar = excepcion(VECTOR_GP, Some(0));
            return;
        }
        comun.xcr0 = valor;
        self.e.avanzar(siguiente);
    }

    /// INVPCID, que sale solo si se pidió INVLPG (en SVM ese bit no la
    /// incluye): cualquiera de sus tipos se cumple vaciando todo el VPID.
    fn emular_invpcid(&mut self, comun: &mut Comun, siguiente: u64) {
        let tipo = registro_x86(self, (self.salida.detalle >> 28) & 0xF);
        if tipo > 3 {
            comun.inyectar = excepcion(VECTOR_GP, Some(0));
            return;
        }
        comun.vaciar_tlb = true;
        self.e.avanzar(siguiente);
    }

    /// Acceso a un registro de control: al usuario si lo pidió; si no, es una
    /// escritura de CR0 o CR4 que toca un bit que el núcleo guarda, y se
    /// emula fuera del ciclo.
    fn acceso_cr(&mut self, comun: &mut Comun, siguiente: u64) -> Option<Motivo> {
        const MOV_A_CR: u64 = 0;
        const MOV_DE_CR: u64 = 1;
        const CLTS: u64 = 2;
        let s = self.salida;
        let numero = s.calificacion & 0xF;
        let general = registro_general(s.calificacion);
        let tipo = (s.calificacion >> 4) & 3;
        let info1 = if tipo <= MOV_DE_CR { ACCESO_POR_MOV | general } else { 0 };
        if tipo == MOV_DE_CR {
            return self.al_usuario(comun, salida::LECTURA_CR0 + numero, info1, 0, siguiente);
        }
        let (numero, valor) = match tipo {
            MOV_A_CR => {
                let valor = registro_x86(self, general as u32);
                (numero, if self.e.modo() == Modo::Bits64 { valor } else { valor & 0xFFFF_FFFF })
            }
            CLTS => (0, self.e.cr0 & !cr0::TS),
            // LMSW cambia PE, MP, EM y TS, y no puede apagar PE.
            _ => {
                let bajos = (s.calificacion >> 16) & 0xF;
                (0, (self.e.cr0 & !(cr0::MP | cr0::EM | cr0::TS)) | bajos)
            }
        };
        let pedida = comun.control.escrituras_cr & (1 << numero) != 0;
        if pedida || !matches!(numero, 0 | 4) {
            return self.al_usuario(comun, salida::ESCRITURA_CR0 + numero, info1, 0, siguiente);
        }
        let selectivo = comun.control.instrucciones & control::CR0_SELECTIVO != 0;
        if numero == 0 && selectivo && (valor ^ self.e.cr0) & !(cr0::TS | cr0::MP) != 0 {
            return self.al_usuario(comun, salida::CR0_SELECTIVO, info1, 0, siguiente);
        }
        self.pendiente = Pendiente::Cr { numero: numero as u8, valor, largo: s.largo };
        Some(Motivo::Revisar)
    }

    /// Violación de EPT: escritura a una trampa de MMIO (se entrega fuera del
    /// ciclo), página por llenar o salida al usuario.
    fn atender_violacion(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        let q = self.salida.calificacion;
        let gpa = self.salida.fisica;
        let escritura = q & violacion::ESCRITURA != 0;
        let ejecucion = q & violacion::EJECUCION != 0;
        let final_ = q & violacion::LINEAL_VALIDA != 0 && q & violacion::FINAL != 0;
        let mut info1 = if final_ { npf::TRADUCCION_FINAL } else { npf::RECORRIDO };
        if escritura {
            info1 |= npf::ESCRITURA;
        }
        if ejecucion {
            info1 |= npf::EJECUCION;
        }
        if q & violacion::PERMISOS != 0 {
            info1 |= npf::PRESENTE;
        }
        self.fallo_anidado(comun, info1, gpa);
        if info1 & npf::PRESENTE != 0 {
            // Permiso que la ranura no da: lo resuelve el usuario.
            return Some(Motivo::Usuario);
        }
        // Con un evento a medio entregar la escritura es de su entrega, no de
        // la instrucción.
        if escritura
            && final_
            && self.salida.original & info_evento::VALIDO == 0
            && self.e.rflags & rflags::TF == 0
            && vuelta.maquina.hay_trampa(trampa::MMIO, gpa)
        {
            self.pendiente = Pendiente::Escritura { gpa };
            return Some(Motivo::Revisar);
        }
        Some(Motivo::Fallo { gpa, escritura, ejecucion })
    }

    /// E/S: un `OUT` simple a una trampa de puertos se entrega y se sigue;
    /// todo lo demás va al usuario.
    fn atender_puerto(&mut self, comun: &mut Comun, vuelta: &Vuelta, siguiente: u64) -> Option<Motivo> {
        let s = self.salida;
        let entrada = s.calificacion & (1 << 3) != 0;
        let cadena = s.calificacion & (1 << 4) != 0;
        let repetida = s.calificacion & (1 << 5) != 0;
        let puerto = (s.calificacion >> 16) & 0xFFFF;
        let (tamano, mut info1): (u8, u64) = match s.calificacion & 7 {
            0 => (1, ioio::TAMANO_8),
            1 => (2, ioio::TAMANO_16),
            _ => (4, ioio::TAMANO_32),
        };
        info1 |= puerto << ioio::DESPLAZAMIENTO_PUERTO;
        if entrada {
            info1 |= ioio::ENTRADA;
        }
        if repetida {
            info1 |= ioio::REPETIDA;
        }
        if cadena {
            info1 |= ioio::CADENA;
            info1 |= match (s.detalle >> 7) & 7 {
                0 => ioio::DIRECCION_16,
                1 => ioio::DIRECCION_32,
                _ => ioio::DIRECCION_64,
            };
            // INS escribe siempre en ES (0); OUTS lee del segmento que diga.
            if !entrada {
                info1 |= u64::from((s.detalle >> 15) & 7) << ioio::DESPLAZAMIENTO_SEGMENTO;
            }
        } else {
            info1 |= match self.e.modo() {
                Modo::Bits64 => ioio::DIRECCION_64,
                Modo::Bits32 => ioio::DIRECCION_32,
                Modo::Bits16 => ioio::DIRECCION_16,
            };
        }
        if !entrada && !cadena && self.e.rflags & rflags::TF == 0 {
            let valor = self.registros.rax & ((1u64 << (u32::from(tamano) * 8)) - 1);
            if vuelta.maquina.entregar_escritura(trampa::PUERTOS, puerto, tamano, valor, vuelta.procesador) {
                self.e.avanzar(siguiente);
                return None;
            }
        }
        self.al_usuario(comun, salida::IOIO, info1, siguiente, siguiente)
    }

    // --- Fuera del ciclo ---------------------------------------------------------------

    /// Hace lo que quedó pendiente. Puede dormir. `None` = se puede entrar.
    pub(super) fn completar_pendiente(
        &mut self,
        comun: &mut Comun,
        maquina: &Maquina,
        procesador: u64,
    ) -> Result<Option<Motivo>, Error> {
        if self.pdpte_por_cargar {
            match leer_pdpte(maquina, self.e.cr3)? {
                Ok(pdpte) => self.e.pdpte = pdpte,
                Err(gpa) => {
                    self.fallo_anidado(comun, npf::RECORRIDO, gpa);
                    // La última salida es vieja: no hay evento interrumpido.
                    comun.detalle.info_interrupcion = 0;
                    return Ok(Some(Motivo::Usuario));
                }
            }
            self.pdpte_por_cargar = false;
            self.cr_sucios = true;
        }
        match replace(&mut self.pendiente, Pendiente::Nada) {
            Pendiente::Nada => Ok(None),
            Pendiente::TablaMala { gpa } => {
                crate::error!(
                    "virtualizacion: el procesador rechazó la tabla extendida de la máquina {} en {:#x}; entradas de la raíz a la hoja: {:#x?}",
                    maquina.id(),
                    gpa,
                    maquina.entradas_anidadas(gpa)
                );
                Ok(Some(Motivo::Usuario))
            }
            Pendiente::Escritura { gpa } => self.completar_escritura(comun, maquina, procesador, gpa),
            Pendiente::Cr { numero, valor, largo } => self.completar_cr(comun, maquina, numero, valor, largo),
        }
    }

    /// Escritura a una trampa de MMIO: lee la instrucción, la decodifica,
    /// entrega el paquete y sigue. Si no se puede, sale como cualquier acceso,
    /// con los bytes de la instrucción en el detalle.
    fn completar_escritura(
        &mut self,
        comun: &mut Comun,
        maquina: &Maquina,
        procesador: u64,
        gpa: u64,
    ) -> Result<Option<Motivo>, Error> {
        let mut bytes = [0u8; recorrido::LARGO_MAXIMO];
        let cantidad = recorrido::leer_instruccion(maquina, &self.e, &mut bytes)?;
        if let Some(e) = decodificar::escritura(&bytes, cantidad, self.e.modo(), &registros_x86(self))
            // Solo accesos alineados a su tamaño: uno que cruzara desde una
            // página normal no empezaría en `gpa`.
            && gpa % u64::from(e.tamano) == 0
            && maquina.entregar_escritura(trampa::MMIO, gpa, e.tamano, e.valor, procesador)
        {
            let siguiente = self.e.rip_mas(u32::from(e.largo));
            self.e.avanzar(siguiente);
            return Ok(None);
        }
        comun.detalle.bytes_instruccion = cantidad as u32;
        comun.detalle.instruccion[..cantidad].copy_from_slice(&bytes[..cantidad]);
        Ok(Some(Motivo::Fallo { gpa, escritura: true, ejecucion: false }))
    }

    /// Escritura de CR0 o CR4 como la haría el procesador: valida, carga los
    /// PDPTE si pasa a PAE de 32 bits, cambia de modo y vacía el TLB.
    fn completar_cr(
        &mut self,
        comun: &mut Comun,
        maquina: &Maquina,
        numero: u8,
        valor: u64,
        largo: u32,
    ) -> Result<Option<Motivo>, Error> {
        let siguiente = self.e.rip_mas(largo);
        let nuevo = if numero == 0 { con_cr0(&self.e, valor) } else { self.con_cr4(valor) };
        let Some(mut nuevo) = nuevo else {
            comun.inyectar = excepcion(VECTOR_GP, Some(0));
            return Ok(None);
        };
        if nuevo.pae() && recarga_pdpte(&self.e, &nuevo) {
            match leer_pdpte(maquina, nuevo.cr3)? {
                Ok(pdpte) if pdpte.iter().any(|&p| self.pdpte_invalido(p)) => {
                    comun.inyectar = excepcion(VECTOR_GP, Some(0));
                    return Ok(None);
                }
                Ok(pdpte) => nuevo.pdpte = pdpte,
                Err(gpa) => {
                    self.fallo_anidado(comun, npf::RECORRIDO, gpa);
                    return Ok(Some(Motivo::Usuario));
                }
            }
        }
        nuevo.avanzar(siguiente);
        self.e = nuevo;
        self.cr_sucios = true;
        comun.vaciar_tlb = true;
        Ok(None)
    }

    /// Un PDPTE presente con bits reservados.
    fn pdpte_invalido(&self, pdpte: u64) -> bool {
        const RESERVADOS: u64 = (3 << 1) | (0xF << 5);
        let altos = !0u64 << self.soporte.bits_fisicos;
        pdpte & 1 != 0 && pdpte & (RESERVADOS | altos) != 0
    }

    /// El estado con `valor` en CR4, o `None` si el procesador daría #GP.
    fn con_cr4(&self, valor: u64) -> Option<Estado> {
        let e = &self.e;
        const LA57: u64 = 1 << 12;
        if valor & !estado::cr4_permitidos(self.soporte) != 0 {
            return None;
        }
        let cambia = valor ^ e.cr4;
        if e.largo() && (valor & cr4::PAE == 0 || cambia & LA57 != 0) {
            return None;
        }
        if cambia & valor & cr4::PCIDE != 0 && (!e.largo() || e.cr3 & 0xFFF != 0) {
            return None;
        }
        Some(Estado { cr4: valor, ..*e })
    }
}

/// El estado con `valor` en CR0, o `None` si el procesador daría #GP.
fn con_cr0(e: &Estado, valor: u64) -> Option<Estado> {
    if valor >> 32 != 0 {
        return None;
    }
    let valor = (valor & CR0_EXISTENTES) | CR0_INICIAL;
    let pagina = valor & cr0::PG != 0;
    if (pagina && valor & cr0::PE == 0) || (valor & CR0_NW != 0 && valor & CR0_CD == 0) {
        return None;
    }
    let mut nuevo = Estado { cr0: valor, ..*e };
    nuevo.ajustar_lma();
    if nuevo.largo() && !e.largo() {
        // Entrar al modo largo exige PAE, un CS que no sea de 64 bits y un TSS de 32 bits.
        let tss_16 = e.segmentos[TR].atributos & 0xF == 3;
        if e.cr4 & cr4::PAE == 0 || estado::es_codigo_64(&e.segmentos[CS]) || tss_16 {
            return None;
        }
    }
    if !pagina && e.cr0 & cr0::PG != 0 && (e.modo() == Modo::Bits64 || e.cr4 & cr4::PCIDE != 0) {
        return None;
    }
    Some(nuevo)
}

/// El paso de `antes` a `ahora` hace que el procesador lea los PDPTE (SDM
/// vol. 3, 5.4.1).
fn recarga_pdpte(antes: &Estado, ahora: &Estado) -> bool {
    const PSE: u64 = 1 << 4;
    !antes.pae()
        || (antes.cr0 ^ ahora.cr0) & (CR0_CD | CR0_NW | cr0::PG) != 0
        || (antes.cr4 ^ ahora.cr4) & (cr4::PAE | cr4::PGE | PSE | cr4::SMEP) != 0
}

/// Lee los cuatro PDPTE a los que apunta `cr3`. `Err(gpa)` adentro si el
/// invitado no tiene memoria ahí. Puede dormir.
fn leer_pdpte(maquina: &Maquina, cr3: u64) -> Result<Result<[u64; 4], u64>, Error> {
    let gpa = cr3 & 0xFFFF_FFE0;
    let mut bytes = [0u8; 32];
    match maquina.leer_memoria(gpa, &mut bytes) {
        Ok(()) => {}
        Err(Error::NoEncontrado | Error::NoSoportado) => return Ok(Err(gpa)),
        Err(error) => return Err(error),
    }
    let mut pdpte = [0u64; 4];
    for (valor, trozo) in pdpte.iter_mut().zip(bytes.as_chunks::<8>().0) {
        *valor = u64::from_le_bytes(*trozo);
    }
    Ok(Ok(pdpte))
}

/// Registro general de un acceso a CR o DR (bits 11:8 de la calificación).
fn registro_general(calificacion: u64) -> u64 {
    (calificacion >> 8) & 0xF
}

/// Registros generales en el orden de la codificación x86.
fn registros_x86(r: &RespaldoVmx) -> decodificar::Registros {
    let g = &r.registros;
    [
        g.rax, g.rcx, g.rdx, g.rbx, r.e.rsp, g.rbp, g.rsi, g.rdi, g.r8, g.r9, g.r10, g.r11, g.r12, g.r13, g.r14, g.r15,
    ]
}

fn registro_x86(r: &RespaldoVmx, numero: u32) -> u64 {
    registros_x86(r)[(numero & 0xF) as usize]
}
