//! El hilo de un procesador virtual: su estado, lo que se inyecta antes de
//! cada entrada y lo que se hace con cada salida.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::SalidaInvitado;
use nv::interfaz::virtualizacion::{
    ControlInvitado, EventosInvitado, RegistrosInvitado, SegmentoInvitado, SistemaInvitado, control, estado,
};
use nv::{Error, ProcesadorVirtual};

use super::cpuid::{self, Vista};
use super::{Cuenta, Placa};
use crate::plataforma::carga::{GDT, GDT_LIMITE, Partida};
use crate::plataforma::interrupciones::Senal;

pub const RFLAGS_TF: u64 = 1 << 8;
pub const RFLAGS_IF: u64 = 1 << 9;

/// EVENTINJ: válido, excepción y con código de error.
const EVENTO_VALIDO: u64 = 1 << 31;
const EVENTO_EXCEPCION: u64 = 3 << 8;
const EVENTO_CON_CODIGO: u64 = 1 << 11;

/// Códigos de salida de SVM (manual de AMD, apéndice C).
pub mod salida {
    pub const LEER_DR: u64 = 0x20;
    pub const ESCRIBIR_DR: u64 = 0x30;
    pub const FIN_DR: u64 = 0x3F;
    pub const ESCRIBIR_CR8: u64 = 0x18;
    pub const RDPMC: u64 = 0x6F;
    pub const CPUID: u64 = 0x72;
    pub const RSM: u64 = 0x73;
    pub const INVD: u64 = 0x76;
    pub const HLT: u64 = 0x78;
    pub const INVLPGA: u64 = 0x7A;
    pub const PUERTOS: u64 = 0x7B;
    pub const MSR: u64 = 0x7C;
    pub const APAGADO: u64 = 0x7F;
    pub const VMRUN: u64 = 0x80;
    pub const SKINIT: u64 = 0x86;
    pub const WBINVD: u64 = 0x89;
    pub const MONITOR: u64 = 0x8A;
    pub const MWAIT_ARMADO: u64 = 0x8C;
    pub const NPF: u64 = 0x400;
}

pub const VECTOR_DB: u8 = 1;
pub const VECTOR_UD: u8 = 6;
pub const VECTOR_GP: u8 = 13;
pub const VECTOR_PF: u8 = 14;

/// Los bytes de un estado del procesador virtual.
fn bytes<T: Copy>(v: &T) -> &[u8] {
    // SEGURIDAD: las estructuras de estado son `repr(C)`, sin relleno oculto
    // (sus `_relleno` son campos).
    unsafe { core::slice::from_raw_parts((v as *const T).cast(), size_of::<T>()) }
}

fn bytes_mut<T: Copy>(v: &mut T) -> &mut [u8] {
    // SEGURIDAD: como en `bytes`; además, cualquier patrón de bits es válido
    // (solo enteros).
    unsafe { core::slice::from_raw_parts_mut((v as *mut T).cast(), size_of::<T>()) }
}

fn leer<T: Copy + Default>(pv: &ProcesadorVirtual, tipo: u32) -> Result<T, String> {
    let mut v = T::default();
    pv.leer_estado(tipo, bytes_mut(&mut v)).map_err(|e| format!("ProcesadorVirtualLeerEstado({}): {}", tipo, e.nombre()))?;
    Ok(v)
}

fn escribir(pv: &ProcesadorVirtual, tipo: u32, datos: &[u8]) -> Result<(), String> {
    pv.escribir_estado(tipo, datos).map_err(|e| format!("ProcesadorVirtualEscribirEstado({}): {}", tipo, e.nombre()))
}

pub struct Vcpu<'a> {
    pub placa: &'a Placa,
    pub id: usize,
    pub pv: Arc<ProcesadorVirtual>,
    /// Estado de sistema y vectorial recién creado (el de INIT).
    inicial: SistemaInvitado,
    vectorial: Vec<u8>,
    pub g: RegistrosInvitado,
    pub ev: EventosInvitado,
    pub s: SistemaInvitado,
    ctl: ControlInvitado,
    pub g_sucio: bool,
    pub ev_sucio: bool,
    pub s_sucio: bool,
    ctl_sucio: bool,
    /// CR8 que tiene ahora el invitado.
    cr8: u64,
    /// DR0 a DR3 y DR7 (el invitado no usa los del hardware).
    pub dr: [u64; 4],
    pub dr7: u64,
    /// MSR que solo se guardan y se devuelven.
    pub msr: BTreeMap<u32, u64>,
    pub ajuste_tsc: u64,
    en_hlt: bool,
    esperando_sipi: bool,
    volcados_vistos: u32,
    pub ultima: SalidaInvitado,
}

fn segmento(selector: u16, atributos: u16, limite: u32, base: u64) -> SegmentoInvitado {
    SegmentoInvitado { selector, atributos, limite, base }
}

impl<'a> Vcpu<'a> {
    pub fn crear(placa: &'a Placa, id: usize, partida: Partida) -> Result<Vcpu<'a>, String> {
        let entrada = match partida {
            Partida::Real { entrada } if id == 0 => entrada,
            _ => 0,
        };
        let pv = Arc::new(
            placa.maquina.crear_procesador(entrada).map_err(|e| format!("ProcesadorVirtualCrear: {}", e.nombre()))?,
        );
        let s: SistemaInvitado = leer(&pv, estado::SISTEMA)?;
        let g: RegistrosInvitado = leer(&pv, estado::GENERAL)?;
        let ev: EventosInvitado = leer(&pv, estado::EVENTOS)?;
        let ctl: ControlInvitado = leer(&pv, estado::CONTROL)?;
        let mut vectorial = alloc::vec![0u8; 576];
        // El área vectorial mide lo que diga el núcleo.
        loop {
            match pv.leer_estado(estado::VECTORIAL, &mut vectorial) {
                Ok(()) => break,
                Err(Error::BuferChico) if vectorial.len() < 1 << 16 => vectorial.resize(vectorial.len() + 64, 0),
                Err(Error::ArgumentoInvalido) if vectorial.len() < 1 << 16 => vectorial.resize(vectorial.len() + 64, 0),
                Err(e) => return Err(format!("leer el estado vectorial: {}", e.nombre())),
            }
        }
        placa.tejido.registrar(id, pv.clone());
        let mut v = Vcpu {
            placa,
            id,
            pv,
            inicial: s,
            vectorial,
            g,
            ev,
            s,
            ctl,
            g_sucio: false,
            ev_sucio: false,
            s_sucio: false,
            ctl_sucio: true,
            cr8: s.cr8,
            dr: [0; 4],
            dr7: 0x400,
            msr: BTreeMap::new(),
            ajuste_tsc: 0,
            en_hlt: false,
            esperando_sipi: id != 0,
            volcados_vistos: placa.tejido.volcado.load(Ordering::SeqCst),
            ultima: SalidaInvitado::default(),
        };
        v.ctl.instrucciones = control::CPUID | control::HLT;
        if id == 0 {
            v.partir(partida);
        }
        Ok(v)
    }

    /// El estado del procesador de arranque según el protocolo de la imagen.
    fn partir(&mut self, partida: Partida) {
        self.g.rflags = 2;
        match partida {
            Partida::Real { .. } => self.g.rsp = 0x7000,
            Partida::Protegido { entrada, rbx, rsi } => {
                // Modo protegido plano sin paginación.
                self.s.cr0 = 0x11;
                self.s.cs = segmento(0x10, 0xC9B, u32::MAX, 0);
                let datos = segmento(0x18, 0xC93, u32::MAX, 0);
                (self.s.ds, self.s.es, self.s.fs, self.s.gs, self.s.ss) = (datos, datos, datos, datos, datos);
                self.s.tr = segmento(0, 0x8B, 0x67, 0);
                self.s.gdtr = segmento(0, 0, GDT_LIMITE, GDT);
                self.s.idtr = segmento(0, 0, 0, 0);
                self.s_sucio = true;
                self.g.rip = entrada;
                self.g.rbx = rbx;
                self.g.rsi = rsi;
            }
        }
        self.g_sucio = true;
    }

    /// Lo que hace INIT: el estado de reinicio, esperando el SIPI.
    fn iniciar(&mut self) -> Result<(), String> {
        self.s = self.inicial;
        self.g = RegistrosInvitado { rflags: 2, rdx: u64::from(cpuid::invitado(1, 0, &self.vista())[0]), ..Default::default() };
        self.ev = EventosInvitado::default();
        self.dr = [0; 4];
        self.dr7 = 0x400;
        self.msr.clear();
        self.cr8 = 0;
        self.en_hlt = false;
        (self.g_sucio, self.ev_sucio, self.s_sucio) = (true, true, true);
        escribir(&self.pv, estado::VECTORIAL, &self.vectorial)
    }

    pub fn vista(&self) -> Vista {
        Vista {
            apic_id: self.id as u32,
            procesadores: self.placa.tejido.procesadores(),
            apic_activo: self.placa.tejido.base_apic(self.id) & crate::plataforma::apic::BASE_HABILITADO != 0,
            cr4: self.s.cr4,
            xcr0: self.s.xcr0,
            xcr0_anfitrion: self.placa.xcr0,
            plazo_tsc: self.placa.tsc_hz != 0,
        }
    }

    pub fn desplazamiento_tsc(&self) -> u64 {
        self.placa.desfase_tsc.load(Ordering::SeqCst).wrapping_add(self.ajuste_tsc)
    }

    /// Lee el estado que puede haber cambiado en el invitado.
    fn cargar(&mut self) -> Result<(), String> {
        self.g = leer(&self.pv, estado::GENERAL)?;
        self.ev = leer(&self.pv, estado::EVENTOS)?;
        self.s = leer(&self.pv, estado::SISTEMA)?;
        if self.s.cr8 != self.cr8 {
            // El invitado escribió CR8 sin salir.
            self.cr8 = self.s.cr8;
            self.placa.tejido.fijar_cr8(self.id, self.cr8);
        }
        Ok(())
    }

    fn preparar_entrada(&mut self) -> Result<(), String> {
        let tejido = &self.placa.tejido;
        if tejido.tomar_nmi(self.id) {
            self.ev.nmi_pendiente = 1;
            self.ev_sucio = true;
        }
        let puede = self.g.rflags & RFLAGS_IF != 0 && self.ev.sombra == 0 && self.ev.inyectar & EVENTO_VALIDO == 0;
        if puede && let Some(vector) = tejido.reconocer(self.id) {
            self.ev.inyectar = EVENTO_VALIDO | u64::from(vector);
            self.ev_sucio = true;
        }
        // Lo que quede por entregar pide ventana; lo que tape el TPR, que se
        // vigilen las escrituras de CR8.
        let ventana = if tejido.hay_interrupcion(self.id) { control::VENTANA } else { 0 };
        let cr8 = if tejido.detenida_por_tpr(self.id) { 1 << 8 } else { 0 };
        let instrucciones = control::CPUID | control::HLT | ventana;
        let desplazamiento = self.desplazamiento_tsc();
        if instrucciones != self.ctl.instrucciones || cr8 != self.ctl.escrituras_cr || desplazamiento != self.ctl.desplazamiento_tsc {
            self.ctl.instrucciones = instrucciones;
            self.ctl.escrituras_cr = cr8;
            self.ctl.desplazamiento_tsc = desplazamiento;
            self.ctl_sucio = true;
        }
        let tpr = tejido.cr8(self.id);
        if tpr != self.s.cr8 {
            self.s.cr8 = tpr;
            self.s_sucio = true;
        }
        self.cr8 = tpr;
        self.volcar_estado()
    }

    /// Escribe en el núcleo lo cambiado.
    fn volcar_estado(&mut self) -> Result<(), String> {
        if core::mem::take(&mut self.s_sucio) {
            escribir(&self.pv, estado::SISTEMA, bytes(&self.s))?;
        }
        if core::mem::take(&mut self.g_sucio) {
            escribir(&self.pv, estado::GENERAL, bytes(&self.g))?;
        }
        if core::mem::take(&mut self.ev_sucio) {
            escribir(&self.pv, estado::EVENTOS, bytes(&self.ev))?;
        }
        if core::mem::take(&mut self.ctl_sucio) {
            escribir(&self.pv, estado::CONTROL, bytes(&self.ctl))?;
        }
        Ok(())
    }

    /// Corre hasta que la máquina pida salir.
    pub fn correr(&mut self) -> Result<(), String> {
        let tejido = self.placa.tejido.clone();
        loop {
            if tejido.salir.load(Ordering::SeqCst) {
                return Ok(());
            }
            let volcados = tejido.volcado.load(Ordering::SeqCst);
            if volcados != self.volcados_vistos {
                self.volcados_vistos = volcados;
                let v = self.volcado("volcado pedido");
                self.placa.control.anotar_volcado(v);
            }
            if tejido.pausa.load(Ordering::SeqCst) {
                self.placa.control.aparcar();
                continue;
            }
            tejido.preparar(self.id);
            match tejido.tomar_senal(self.id) {
                Some(Senal::Init) => {
                    // INIT al procesador de arranque reinicia la placa.
                    if self.id == 0 {
                        self.placa.control.pedir_reinicio_de_placa();
                    } else {
                        self.iniciar()?;
                        self.esperando_sipi = true;
                    }
                    continue;
                }
                Some(Senal::Sipi(vector)) => {
                    if self.esperando_sipi {
                        self.esperando_sipi = false;
                        self.s.cs.selector = u16::from(vector) << 8;
                        self.s.cs.base = u64::from(vector) << 12;
                        self.g.rip = 0;
                        (self.s_sucio, self.g_sucio) = (true, true);
                    }
                    continue;
                }
                None => {}
            }
            if self.esperando_sipi {
                tejido.esperar_arranque(self.id, self.volcados_vistos);
                continue;
            }
            if self.en_hlt {
                let con_if = self.g.rflags & RFLAGS_IF != 0;
                if !tejido.despierta_de_hlt(self.id, con_if) {
                    tejido.esperar_interrupcion(self.id, con_if, self.volcados_vistos);
                    continue;
                }
                self.en_hlt = false;
            }
            self.preparar_entrada()?;
            if !tejido.entrar(self.id) {
                continue;
            }
            let resultado = self.pv.correr();
            tejido.salio(self.id);
            match resultado {
                Ok(s) => {
                    self.cargar()?;
                    self.ultima = s;
                    self.placa.contar(Cuenta::Salidas);
                    self.atender(s)?;
                }
                Err(Error::Cancelado | Error::Interrumpido) => self.cargar()?,
                Err(e) => return Err(self.volcado(&format!("ProcesadorVirtualCorrer: {}", e.nombre()))),
            }
        }
    }

    pub fn reg(&self, n: u8) -> u64 {
        let g = &self.g;
        [g.rax, g.rcx, g.rdx, g.rbx, g.rsp, g.rbp, g.rsi, g.rdi, g.r8, g.r9, g.r10, g.r11, g.r12, g.r13, g.r14, g.r15]
            [usize::from(n & 15)]
    }

    /// Escribe `tamano` bytes de un registro como lo hace el procesador (4
    /// bytes borran la mitad alta).
    pub fn fijar_reg(&mut self, n: u8, alto: bool, tamano: u8, valor: u64) {
        let viejo = self.reg(n);
        let nuevo = match (tamano, alto) {
            (1, true) => (viejo & !0xFF00) | ((valor & 0xFF) << 8),
            (1, false) => (viejo & !0xFF) | (valor & 0xFF),
            (2, _) => (viejo & !0xFFFF) | (valor & 0xFFFF),
            (4, _) => valor & 0xFFFF_FFFF,
            _ => valor,
        };
        let g = &mut self.g;
        let destino = match n & 15 {
            0 => &mut g.rax,
            1 => &mut g.rcx,
            2 => &mut g.rdx,
            3 => &mut g.rbx,
            4 => &mut g.rsp,
            5 => &mut g.rbp,
            6 => &mut g.rsi,
            7 => &mut g.rdi,
            8 => &mut g.r8,
            9 => &mut g.r9,
            10 => &mut g.r10,
            11 => &mut g.r11,
            12 => &mut g.r12,
            13 => &mut g.r13,
            14 => &mut g.r14,
            _ => &mut g.r15,
        };
        *destino = nuevo;
        self.g_sucio = true;
    }

    /// Termina una instrucción emulada: RIP a la siguiente, sin sombra, y con
    /// TF la #DB de paso a paso.
    pub fn avanzar(&mut self, rip: u64) {
        self.g.rip = rip;
        self.g_sucio = true;
        if self.ev.sombra != 0 {
            self.ev.sombra = 0;
            self.ev_sucio = true;
        }
        if self.g.rflags & RFLAGS_TF != 0 && self.ev.inyectar & EVENTO_VALIDO == 0 {
            self.s.dr6 |= 1 << 14;
            self.s_sucio = true;
            self.excepcion(VECTOR_DB, None);
        }
    }

    pub fn excepcion(&mut self, vector: u8, codigo: Option<u32>) {
        let mut e = EVENTO_VALIDO | EVENTO_EXCEPCION | u64::from(vector);
        if let Some(c) = codigo {
            e |= EVENTO_CON_CODIGO | (u64::from(c) << 32);
        }
        self.ev.inyectar = e;
        self.ev_sucio = true;
    }

    fn atender(&mut self, s: SalidaInvitado) -> Result<(), String> {
        match s.codigo {
            salida::CPUID => {
                self.placa.contar(Cuenta::Cpuid);
                let r = cpuid::invitado(self.g.rax as u32, self.g.rcx as u32, &self.vista());
                [self.g.rax, self.g.rbx, self.g.rcx, self.g.rdx] = r.map(u64::from);
                self.avanzar(s.rip_siguiente);
            }
            salida::HLT => {
                self.placa.contar(Cuenta::Hlt);
                self.avanzar(s.rip_siguiente);
                self.en_hlt = true;
            }
            salida::MSR => {
                self.placa.contar(Cuenta::Msr);
                self.atender_msr(s.info1 == 1, s.rip_siguiente);
            }
            salida::PUERTOS => {
                self.placa.contar(Cuenta::Puertos);
                self.atender_puertos(s.info1, s.info2)?;
            }
            salida::NPF => {
                self.placa.contar(Cuenta::Mmio);
                self.atender_mmio(s.info1, s.direccion_fisica)?;
            }
            control::SALIDA_VENTANA => self.placa.contar(Cuenta::Ventanas),
            salida::ESCRIBIR_CR8 => self.atender_cr8(s)?,
            salida::LEER_DR..=salida::FIN_DR => self.atender_dr(s)?,
            salida::INVD | salida::WBINVD => self.avanzar(s.rip_siguiente),
            salida::VMRUN..=salida::SKINIT
            | salida::MONITOR..=salida::MWAIT_ARMADO
            | salida::INVLPGA
            | salida::RSM => self.excepcion(VECTOR_UD, None),
            salida::RDPMC => self.excepcion(VECTOR_GP, Some(0)),
            salida::APAGADO => {
                if self.placa.reiniciar_ante_triple_fallo {
                    self.placa.control.pedir_reinicio_de_placa();
                } else {
                    return Err(self.volcado("triple fallo del invitado"));
                }
            }
            u64::MAX => return Err(self.volcado("el procesador rechazó el estado del invitado (VMEXIT_INVALID)")),
            _ => return Err(self.volcado(&format!("salida sin atender: código {:#x}", s.codigo))),
        }
        Ok(())
    }
}
