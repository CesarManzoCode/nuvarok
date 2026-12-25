//! Procesador virtual sobre VT-x: su VMCS, su mapa de MSR, su página del APIC
//! virtual (solo por el TPR), las listas de MSR y la copia del estado del
//! invitado.
//!
//! El VMCS está activo en una CPU solo durante una tanda (`empezar` a
//! `terminar`): al terminar se escribe en memoria con VMCLEAR, así que
//! cualquier otra CPU lo puede tomar en la próxima.
//!
//! # Entrada y salida del invitado (zona protegida)
//! En VT-x no hay GIF: con IF = 0 las interrupciones quedan pendientes y sacan
//! al invitado apenas entra. `entrar`: CR del anfitrión → lo que cambió del
//! invitado → listas de MSR → guarda DR6 y DR7 → vacía la L1 de datos →
//! `vmx::correr` (VERW, VMLAUNCH o VMRESUME, llenado del RSB) → restaura DR6
//! y DR7 → lee la salida → entrega la NMI del anfitrión si fue la causa. El
//! procesador repone CR0, CR3, CR4, segmentos, SYSENTER, PAT y EFER desde el
//! VMCS, y los demás MSR desde la lista de salida.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;

use comun::llamadas::Error;

use super::super::anfitrion;
use super::super::formatos::evento;
use super::super::interfaz::{ControlInvitado, RegistrosInvitado, SistemaInvitado, TAMANO_MAPA_MSR, control};
use super::super::maquina::Maquina;
use super::super::numeracion;
use super::super::respaldo::{
    Capacidades, Cola, Comun, DR7_FIJO, DR7_PUNTOS, EXCEPCIONES_NUCLEO, Motivo, Respaldo, SYSENTER_CS, SYSENTER_EIP,
    SYSENTER_ESP, Vuelta, componer_mapa_msr,
};
use super::activacion::{self, CR0_CD, CR0_NW, Soporte};
use super::estado::{self, CS, DS, ES, Estado, FS, GS, LDTR, SS, TR};
use super::vmx::{
    self, Corrida, FALLO_DE_ENTRADA, Invept, Invvpid, RegistrosAsm, actividad, campo, info_evento, interruptibilidad,
    primarios, secundarios,
};
use crate::cpu::gdt::{self, SELECTOR_CODIGO_NUCLEO, SELECTOR_DATOS_NUCLEO, SELECTOR_TSS};
use crate::cpu::registros::{self, cr0, msr, rflags};
use crate::cpu::caracteristicas;
use crate::memoria::fisica;
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::tareas::Grupo;

/// Páginas propias: VMCS, mapa de MSR, APIC virtual y listas de MSR.
const PAGINAS_PROPIAS: usize = 4;
/// VPID que se reparten (16 bits; el 0 es del anfitrión).
const CANTIDAD_VPID: u32 = 1 << 16;
/// VTPR en la página del APIC virtual.
const VTPR: usize = 0x80;
/// Lugar de la lista de MSR del anfitrión en la página de listas.
const LISTA_ANFITRION: u64 = 2048;

/// MSR que cambian con las listas, en su orden. Los dos últimos solo si existen.
const MSR_FIJOS: [u32; 5] = [msr::KERNEL_GS_BASE, msr::STAR, msr::LSTAR, msr::CSTAR, msr::SFMASK];
const LUGAR_KERNEL_GS: usize = 0;
const LUGAR_STAR: usize = 1;
const LUGAR_LSTAR: usize = 2;
const LUGAR_CSTAR: usize = 3;
const LUGAR_SFMASK: usize = 4;

/// Páginas propias del procesador virtual, cargadas a su grupo.
struct PaginasPropias {
    vmcs: DirFisica,
    mapa_msr: DirFisica,
    apic: DirFisica,
    listas: DirFisica,
    grupo: Arc<Grupo>,
}

impl PaginasPropias {
    fn reservar(grupo: Arc<Grupo>) -> Result<PaginasPropias, Error> {
        grupo.cargar_memoria(PAGINAS_PROPIAS as u64 * PAGINA)?;
        let mut dirs = [DirFisica(0); PAGINAS_PROPIAS];
        for k in 0..PAGINAS_PROPIAS {
            match fisica::reservar_pagina_cero() {
                Ok(dir) => dirs[k] = dir,
                Err(error) => {
                    for &dir in &dirs[..k] {
                        fisica::liberar_pagina(dir);
                    }
                    grupo.descargar_memoria(PAGINAS_PROPIAS as u64 * PAGINA);
                    return Err(error);
                }
            }
        }
        let [vmcs, mapa_msr, apic, listas] = dirs;
        Ok(PaginasPropias { vmcs, mapa_msr, apic, listas, grupo })
    }

    /// Entrada `lugar` de la lista del invitado o del anfitrión: índice y valor.
    fn entrada_msr(&self, del_anfitrion: bool, lugar: usize) -> *mut u64 {
        let base = if del_anfitrion { LISTA_ANFITRION } else { 0 };
        fisica_a_virtual(DirFisica(self.listas.0 + base + lugar as u64 * 16)).cast::<u64>()
    }

    fn leer_msr(&self, lugar: usize) -> u64 {
        // SEGURIDAD: palabra de la página propia de listas (8 lugares como
        // mucho), que el procesador solo toca durante la entrada y la salida.
        unsafe { self.entrada_msr(false, lugar).add(1).read_volatile() }
    }

    fn escribir_msr(&mut self, del_anfitrion: bool, lugar: usize, numero: u32, valor: u64) {
        let entrada = self.entrada_msr(del_anfitrion, lugar);
        // SEGURIDAD: como en `leer_msr`.
        unsafe {
            entrada.write_volatile(u64::from(numero));
            entrada.add(1).write_volatile(valor);
        }
    }

    fn cr8(&self) -> u64 {
        // SEGURIDAD: byte de la página propia del APIC virtual.
        u64::from(unsafe { fisica_a_virtual(self.apic).add(VTPR).read_volatile() } >> 4)
    }

    fn fijar_cr8(&mut self, valor: u64) {
        // SEGURIDAD: como en `cr8`.
        unsafe { fisica_a_virtual(self.apic).add(VTPR).write_volatile(((valor & 0xF) as u8) << 4) };
    }

    /// Escribe el mapa de VT-x (cuatro de 1 KiB: lectura baja, lectura alta,
    /// escritura baja y escritura alta) desde uno con el formato de SVM. Los
    /// MSR `C001xxxx` no tienen lugar en él: salen siempre.
    fn escribir_mapa_msr(&mut self, svm: &[u8]) {
        // SEGURIDAD: página propia de 4 KiB; el procesador solo la lee
        // mientras corre el invitado, que ahora está detenido.
        let mapa = unsafe { core::slice::from_raw_parts_mut(fisica_a_virtual(self.mapa_msr), PAGINA as usize) };
        let (lectura, escritura) = mapa.split_at_mut(2048);
        for (k, (l, e)) in lectura.iter_mut().zip(escritura.iter_mut()).enumerate() {
            // Cada byte de VT-x son 8 MSR: dos bytes de SVM, con dos bits por MSR.
            let par = u16::from_le_bytes([svm[2 * k], svm[2 * k + 1]]);
            (*l, *e) = (0, 0);
            for bit in 0..8 {
                *l |= (((par >> (2 * bit)) & 1) as u8) << bit;
                *e |= (((par >> (2 * bit + 1)) & 1) as u8) << bit;
            }
        }
    }
}

impl Drop for PaginasPropias {
    fn drop(&mut self) {
        for dir in [self.vmcs, self.mapa_msr, self.apic, self.listas] {
            fisica::liberar_pagina(dir);
        }
        self.grupo.descargar_memoria(PAGINAS_PROPIAS as u64 * PAGINA);
    }
}

/// Descriptor de GDTR o IDTR en memoria.
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
struct DescriptorTabla {
    limite: u16,
    base: u64,
}

/// Lo del anfitrión que hay que reponer al terminar una tanda.
#[derive(Clone, Copy, Default)]
struct Anfitrion {
    gdtr: DescriptorTabla,
    idtr: DescriptorTabla,
    /// CR0, CR3 y CR4 que tiene escritos el VMCS.
    cr: [u64; 3],
    vaciar_l1d: bool,
    limpiar_con_verw: bool,
}

/// Lo que dice el VMCS de una salida.
#[derive(Clone, Copy, Debug, Default)]
pub struct Salida {
    pub motivo: u32,
    pub calificacion: u64,
    pub fisica: u64,
    pub evento: u32,
    pub codigo_evento: u32,
    pub original: u32,
    pub codigo_original: u32,
    pub largo: u32,
    pub detalle: u32,
}

/// Lo que el ciclo deja para hacer donde se puede dormir. Mientras está
/// pendiente el RIP sigue en la instrucción: olvidarlo solo la repite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pendiente {
    Nada,
    /// Escritura del invitado a una trampa de MMIO.
    Escritura { gpa: u64 },
    /// El procesador rechazó la tabla extendida en `gpa`: hay que mostrarla.
    TablaMala { gpa: u64 },
    /// Escritura de CR0 o CR4 que el usuario no pidió ver.
    Cr { numero: u8, valor: u64, largo: u32 },
}

/// Estado propio de VT-x de un procesador virtual.
pub struct RespaldoVmx {
    pub(super) soporte: &'static Soporte,
    eptp: u64,
    paginas: PaginasPropias,
    /// Mapa de MSR efectivo con el formato de SVM.
    mapa: Vec<u8>,
    pub(super) e: Estado,
    pub(super) registros: RegistrosAsm,
    pub(super) salida: Salida,
    pub(super) corrida: Corrida,
    pub(super) pendiente: Pendiente,
    /// Hay que leer los PDPTE de la memoria del invitado antes de entrar.
    pub(super) pdpte_por_cargar: bool,
    /// Veces que ya se mostró el VMCS entero.
    pub(super) volcados: u32,

    // Lugares de la lista de MSR que dependen del procesador.
    cantidad_msr: usize,
    lugar_tsc_aux: Option<usize>,
    lugar_spec_ctrl: Option<usize>,

    // Controles según lo que pidió el usuario.
    primarios: u32,
    secundarios: u32,
    excepciones: u32,
    mascara_cr0: u64,
    mascara_cr4: u64,
    desplazamiento_tsc: u64,

    // Qué falta escribir en el VMCS.
    configurado: bool,
    controles_sucios: bool,
    pub(super) cr_sucios: bool,
    pub(super) sistema_sucio: bool,

    // De la tanda.
    cpu: usize,
    lanzada: bool,
    epoca: u64,
    /// CPU y época en las que se vació lo derivado de la tabla extendida.
    ept_vista: Option<(usize, u64)>,
    anfitrion: Anfitrion,
    /// Evento que lleva la entrada, por si no llega a entrar (formato EVENTINJ).
    inyectado: u64,
}

/// Procesador virtual nuevo de `maquina`, en modo real desde `entrada`.
pub fn crear_respaldo(soporte: &'static Soporte, maquina: &Maquina, grupo: Arc<Grupo>, entrada: u64) -> Result<Box<dyn Respaldo>, Error> {
    let mut mapa = Vec::new();
    mapa.try_reserve_exact(TAMANO_MAPA_MSR).map_err(|_| Error::SinMemoria)?;
    mapa.resize(TAMANO_MAPA_MSR, 0xFF);
    let mut paginas = PaginasPropias::reservar(grupo)?;
    activacion::escribir_revision(paginas.vmcs, soporte.revision);
    paginas.escribir_mapa_msr(&mapa);
    for (lugar, &numero) in MSR_FIJOS.iter().enumerate() {
        paginas.escribir_msr(false, lugar, numero, 0);
    }
    let c = caracteristicas();
    let mut cantidad_msr = MSR_FIJOS.len();
    let mut siguiente = |hay: bool| {
        hay.then(|| {
            cantidad_msr += 1;
            cantidad_msr - 1
        })
    };
    let lugar_tsc_aux = siguiente(c.rdtscp || c.rdpid);
    let lugar_spec_ctrl = siguiente(soporte.spec_ctrl);
    Ok(Box::new(RespaldoVmx {
        soporte,
        eptp: maquina.raiz(),
        paginas,
        mapa,
        e: Estado::inicial(entrada),
        registros: RegistrosAsm::default(),
        salida: Salida::default(),
        corrida: Corrida::Salio,
        pendiente: Pendiente::Nada,
        pdpte_por_cargar: false,
        volcados: 0,
        cantidad_msr,
        lugar_tsc_aux,
        lugar_spec_ctrl,
        primarios: soporte.primarios,
        secundarios: soporte.secundarios,
        excepciones: EXCEPCIONES_NUCLEO,
        mascara_cr0: mascara_cr0_minima(soporte),
        mascara_cr4: estado::mascara_cr4(soporte),
        desplazamiento_tsc: 0,
        configurado: false,
        controles_sucios: true,
        cr_sucios: true,
        sistema_sucio: true,
        cpu: 0,
        lanzada: false,
        epoca: 0,
        ept_vista: None,
        anfitrion: Anfitrion::default(),
        inyectado: 0,
    }))
}

/// Bits de CR0 que el invitado no cambia solo: los de caché y los que VMX
/// obliga (NE), salvo PE y PG.
fn mascara_cr0_minima(soporte: &Soporte) -> u64 {
    CR0_CD | CR0_NW | (soporte.cr0_fijos & !(cr0::PE | cr0::PG))
}

/// Dirección canónica con los bits virtuales del procesador.
fn canonica(direccion: u64) -> bool {
    let sobrantes = 64 - u32::from(caracteristicas().bits_virtuales).clamp(48, 64);
    ((direccion << sobrantes) as i64 >> sobrantes) as u64 == direccion
}

impl RespaldoVmx {
    /// Escribe en el VMCS nuevo lo que no cambia nunca.
    ///
    /// # Seguridad
    /// En operación VMX e IF = 0, con el VMCS propio actual.
    unsafe fn configurar(&mut self) {
        let s = self.soporte;
        let cantidad = self.cantidad_msr as u64;
        // SEGURIDAD: por contrato; las direcciones son páginas propias que
        // viven tanto como el VMCS.
        unsafe {
            vmx::escribir(campo::PINES, u64::from(s.pines));
            vmx::escribir(campo::CONTROLES_SALIDA, u64::from(s.salida));
            vmx::escribir(campo::PF_MASCARA, 0);
            vmx::escribir(campo::PF_VALOR, 0);
            vmx::escribir(campo::CANTIDAD_CR3, 0);
            vmx::escribir(campo::EPTP, self.eptp);
            vmx::escribir(campo::MAPA_MSR, self.paginas.mapa_msr.0);
            vmx::escribir(campo::APIC_VIRTUAL, self.paginas.apic.0);
            vmx::escribir(campo::SALIDA_GUARDAR_MSR, self.paginas.listas.0);
            vmx::escribir(campo::SALIDA_CANTIDAD_GUARDAR, cantidad);
            vmx::escribir(campo::SALIDA_CARGAR_MSR, self.paginas.listas.0 + LISTA_ANFITRION);
            vmx::escribir(campo::SALIDA_CANTIDAD_CARGAR, cantidad);
            vmx::escribir(campo::ENTRADA_CARGAR_MSR, self.paginas.listas.0);
            vmx::escribir(campo::ENTRADA_CANTIDAD_CARGAR, cantidad);
            vmx::escribir(campo::ENLACE, u64::MAX);
            vmx::escribir(campo::DEBUGCTL, 0);
            vmx::escribir(campo::CODIGO_INYECTADO, 0);
            vmx::escribir(campo::LARGO_INYECTADO, 0);
            if s.secundarios & secundarios::ENCLS != 0 {
                vmx::escribir(campo::MAPA_ENCLS, u64::MAX);
            }
        }
    }

    /// Escribe en el VMCS el estado del anfitrión de esta CPU y anota lo que
    /// la salida no repone.
    ///
    /// # Seguridad
    /// Como `configurar`.
    unsafe fn anotar_anfitrion(&mut self) {
        let mut gdtr = DescriptorTabla::default();
        let mut idtr = DescriptorTabla::default();
        // SEGURIDAD: SGDT y SIDT solo escriben 10 bytes en estas variables.
        unsafe {
            asm!("sgdt [{}]", in(reg) &raw mut gdtr, options(nostack, preserves_flags));
            asm!("sidt [{}]", in(reg) &raw mut idtr, options(nostack, preserves_flags));
        }
        let (vaciar_l1d, limpiar_con_verw) = activacion::limpiezas(self.cpu);
        let cr = [registros::leer_cr0(), registros::leer_cr3(), registros::leer_cr4()];
        // SEGURIDAD: por contrato; cada valor es el que tiene esta CPU.
        unsafe {
            for selector in [campo::ANFITRION_SELECTOR_ES, campo::ANFITRION_SELECTOR_SS, campo::ANFITRION_SELECTOR_DS] {
                vmx::escribir(selector, u64::from(SELECTOR_DATOS_NUCLEO));
            }
            vmx::escribir(campo::ANFITRION_SELECTOR_CS, u64::from(SELECTOR_CODIGO_NUCLEO));
            vmx::escribir(campo::ANFITRION_SELECTOR_FS, 0);
            vmx::escribir(campo::ANFITRION_SELECTOR_GS, 0);
            vmx::escribir(campo::ANFITRION_SELECTOR_TR, u64::from(SELECTOR_TSS));
            vmx::escribir(campo::ANFITRION_BASE_FS, registros::leer_msr(msr::FS_BASE));
            vmx::escribir(campo::ANFITRION_BASE_GS, registros::leer_msr(msr::GS_BASE));
            vmx::escribir(campo::ANFITRION_BASE_TR, gdt::base_tss());
            vmx::escribir(campo::ANFITRION_BASE_GDTR, gdtr.base);
            vmx::escribir(campo::ANFITRION_BASE_IDTR, idtr.base);
            vmx::escribir(campo::ANFITRION_SYSENTER_CS, registros::leer_msr(SYSENTER_CS));
            vmx::escribir(campo::ANFITRION_SYSENTER_ESP, registros::leer_msr(SYSENTER_ESP));
            vmx::escribir(campo::ANFITRION_SYSENTER_EIP, registros::leer_msr(SYSENTER_EIP));
            vmx::escribir(campo::ANFITRION_PAT, registros::leer_msr(msr::PAT));
            vmx::escribir(campo::ANFITRION_EFER, registros::leer_msr(msr::EFER));
            vmx::escribir(campo::ANFITRION_CR0, cr[0]);
            vmx::escribir(campo::ANFITRION_CR3, cr[1]);
            vmx::escribir(campo::ANFITRION_CR4, cr[2]);
        }
        for (lugar, &numero) in MSR_FIJOS.iter().enumerate() {
            self.paginas.escribir_msr(true, lugar, numero, registros::leer_msr(numero));
        }
        for (lugar, numero) in [(self.lugar_tsc_aux, msr::TSC_AUX), (self.lugar_spec_ctrl, msr::SPEC_CTRL)] {
            if let Some(lugar) = lugar {
                self.paginas.escribir_msr(true, lugar, numero, registros::leer_msr(numero));
            }
        }
        self.anfitrion = Anfitrion { gdtr, idtr, cr, vaciar_l1d, limpiar_con_verw };
    }

    /// Vacía del TLB lo que haga falta y elige VPID.
    fn preparar_tlb(&mut self, comun: &mut Comun, cpu: usize, generacion: u64) {
        let vista = Some((cpu, self.epoca));
        let s = self.soporte;
        if self.ept_vista != vista || generacion != comun.generacion_vista {
            // SEGURIDAD: en operación VMX (`empezar`); el tipo está anunciado.
            let hecho = unsafe { vmx::invept(if s.invept_uno { Invept::Uno(self.eptp) } else { Invept::Todos }) };
            if let Err(fallo) = hecho {
                crate::error!("virtualizacion: INVEPT de {:#x} falló ({:?})", self.eptp, fallo);
            }
            self.ept_vista = vista;
        }
        comun.generacion_vista = generacion;
        if s.vpid {
            let (asid, vaciar_todo) = numeracion::asid_para(cpu, comun.asid, false, CANTIDAD_VPID);
            let nuevo = asid != comun.asid;
            comun.asid = asid;
            let que = if vaciar_todo || (comun.vaciar_tlb && !nuevo && !s.invvpid_uno) {
                Some(Invvpid::Todos)
            } else if comun.vaciar_tlb && !nuevo {
                Some(Invvpid::Uno(asid.asid as u16))
            } else {
                None
            };
            if let Some(que) = que {
                // SEGURIDAD: en operación VMX; tipos anunciados.
                match unsafe { vmx::invvpid(que) } {
                    Ok(()) if que == Invvpid::Todos => numeracion::vaciado_hecho(cpu),
                    Ok(()) => {}
                    Err(fallo) => crate::error!("virtualizacion: INVVPID {:?} falló ({:?})", que, fallo),
                }
            }
            // SEGURIDAD: en operación VMX con el VMCS propio actual.
            unsafe { vmx::escribir(campo::VPID, u64::from(asid.asid)) };
        }
        // Sin VPID, cada entrada y cada salida vacían el TLB solas.
        comun.vaciar_tlb = false;
    }

    /// Traduce un evento con formato EVENTINJ a los campos de inyección:
    /// información, código de error y largo. `None` si no se puede inyectar así.
    fn traducir_inyeccion(&self, inyectar: u64, rip_siguiente: u64) -> Option<(u32, u32, u32)> {
        let vector = (inyectar & evento::VECTOR) as u32;
        let tipo = (inyectar & evento::TIPO) as u32;
        let mut info = info_evento::VALIDO | tipo | vector;
        let mut codigo = 0;
        let mut largo = 0;
        if tipo == info_evento::TIPO_EXCEPCION {
            // Con código exactamente cuando el vector lo lleva y hay modo protegido.
            let lleva = matches!(vector, 8 | 10..=14 | 17);
            let pedido = inyectar & evento::EV != 0;
            if self.e.protegido() && (if self.soporte.codigo_libre { pedido } else { lleva }) {
                info |= info_evento::CON_CODIGO;
                codigo = (inyectar >> evento::DESPLAZAMIENTO_CODIGO) as u32 & 0xFFFF;
            }
        } else if tipo == info_evento::TIPO_INTERRUPCION_SOFTWARE {
            // El procesador apila RIP + largo: la instrucción siguiente que
            // dio la última salida, o el RIP mismo con largo 0.
            largo = match rip_siguiente.wrapping_sub(self.e.rip) {
                l @ 1..=15 if rip_siguiente != 0 => l as u32,
                _ if self.soporte.largo_cero => 0,
                _ => return None,
            };
        }
        Some((info, codigo, largo))
    }

    /// Arma la inyección, el umbral del TPR y las ventanas de la próxima entrada.
    fn preparar_inyeccion(&mut self, comun: &mut Comun, cola: &Cola) {
        let mut ventanas = 0;
        let mut umbral = 0;
        let mut inyeccion = 0;
        let sombra = self.e.en_sombra();
        // La sombra de STI no retiene una NMI, y la ventana de NMI sale en ella.
        let sombra_nmi = self.e.interruptibilidad & interruptibilidad::MOV_SS != 0;
        let con_if = self.e.rflags & rflags::IF != 0;
        if comun.inyectar & evento::VALIDO != 0 {
            // Una externa exige IF y ninguna sombra; una NMI, no estar en la de MOV SS.
            match comun.inyectar & evento::TIPO {
                evento::TIPO_INTR if !con_if || sombra => ventanas |= primarios::VENTANA_INTERRUPCION,
                evento::TIPO_NMI if sombra_nmi => {
                    self.e.interruptibilidad &= !interruptibilidad::NMI;
                    ventanas |= primarios::VENTANA_NMI;
                }
                _ => inyeccion = core::mem::take(&mut comun.inyectar),
            }
        } else if !self.e.nmi_bloqueadas() && !sombra_nmi && cola.tomar_nmi() {
            inyeccion = evento::VALIDO | evento::TIPO_NMI | 2;
        }
        let retenido = comun.inyectar & evento::VALIDO != 0;
        if let Some(vector) = cola.mayor() {
            let prioridad = vector >> 4;
            if prioridad <= self.paginas.cr8() {
                // Sale cuando el invitado baje su TPR de esa prioridad.
                umbral = prioridad;
            } else if inyeccion == 0 && !retenido && con_if && !sombra {
                cola.quitar(vector);
                inyeccion = evento::VALIDO | evento::TIPO_INTR | vector;
            } else {
                ventanas |= primarios::VENTANA_INTERRUPCION;
            }
        }
        if cola.hay_nmi() {
            ventanas |= primarios::VENTANA_NMI;
        }
        if comun.control.instrucciones & control::VENTANA != 0 {
            ventanas |= primarios::VENTANA_INTERRUPCION;
        }
        let mut campos = (0, 0, 0);
        if inyeccion != 0 {
            match self.traducir_inyeccion(inyeccion, comun.detalle.rip_siguiente) {
                Some(c) => {
                    campos = c;
                    self.e.interruptibilidad &= !interruptibilidad::SOMBRA;
                    self.e.actividad = actividad::ACTIVO;
                    if inyeccion & evento::TIPO == evento::TIPO_NMI {
                        // La entrada las bloquea al inyectarla y exige que no lo estén.
                        self.e.interruptibilidad &= !interruptibilidad::NMI;
                    }
                }
                None => {
                    crate::error!(
                        "virtualizacion: el procesador no inyecta la interrupción por software {:#x} sin el largo de la instrucción; se descarta",
                        inyeccion
                    );
                    inyeccion = 0;
                }
            }
        }
        self.inyectado = inyeccion;
        // SEGURIDAD: en operación VMX (`empezar`) con el VMCS propio actual.
        unsafe {
            vmx::escribir(campo::EVENTO_INYECTADO, u64::from(campos.0));
            if inyeccion != 0 {
                vmx::escribir(campo::CODIGO_INYECTADO, u64::from(campos.1));
                vmx::escribir(campo::LARGO_INYECTADO, u64::from(campos.2));
            }
            vmx::escribir(campo::UMBRAL_TPR, umbral);
            vmx::escribir(campo::PRIMARIOS, u64::from(self.primarios | ventanas));
        }
    }

    /// Escribe en el VMCS lo que cambió desde la última entrada.
    ///
    /// # Seguridad
    /// Como `configurar`.
    unsafe fn escribir_cambios(&mut self) {
        // SEGURIDAD: por contrato; los CR del anfitrión son los de esta CPU.
        unsafe {
            let cr = [registros::leer_cr0(), registros::leer_cr3(), registros::leer_cr4()];
            let campos = [campo::ANFITRION_CR0, campo::ANFITRION_CR3, campo::ANFITRION_CR4];
            for ((escrito, &actual), campo) in self.anfitrion.cr.iter_mut().zip(&cr).zip(campos) {
                if *escrito != actual {
                    vmx::escribir(campo, actual);
                    *escrito = actual;
                }
            }
            if self.controles_sucios {
                vmx::escribir(campo::SECUNDARIOS, u64::from(self.secundarios));
                vmx::escribir(campo::EXCEPCIONES, u64::from(self.excepciones));
                vmx::escribir(campo::MASCARA_CR0, self.mascara_cr0);
                vmx::escribir(campo::MASCARA_CR4, self.mascara_cr4);
                vmx::escribir(campo::DESPLAZAMIENTO_TSC, self.desplazamiento_tsc);
                self.controles_sucios = false;
            }
            if self.cr_sucios {
                self.e.escribir_control(self.soporte);
                self.cr_sucios = false;
            }
            if self.sistema_sucio {
                self.e.escribir_sistema();
                self.sistema_sucio = false;
            }
            self.e.escribir_corrida(self.soporte);
        }
    }

    /// La entrada falló: su evento sigue sin entregar.
    fn devolver_evento(&mut self, comun: &mut Comun) {
        if self.inyectado != 0 {
            comun.inyectar = self.inyectado;
        }
    }
}

/// Lee lo que el VMCS dice de la salida.
///
/// # Seguridad
/// En operación VMX e IF = 0, después de una salida.
unsafe fn leer_salida() -> Salida {
    // SEGURIDAD: por contrato de la función.
    unsafe {
        Salida {
            motivo: vmx::leer(campo::MOTIVO) as u32,
            calificacion: vmx::leer(campo::CALIFICACION),
            fisica: vmx::leer(campo::DIRECCION_FISICA),
            evento: vmx::leer(campo::EVENTO_SALIDA) as u32,
            codigo_evento: vmx::leer(campo::CODIGO_SALIDA) as u32,
            original: vmx::leer(campo::EVENTO_ORIGINAL) as u32,
            codigo_original: vmx::leer(campo::CODIGO_ORIGINAL) as u32,
            largo: vmx::leer(campo::LARGO_INSTRUCCION) as u32,
            detalle: vmx::leer(campo::DETALLE_INSTRUCCION) as u32,
        }
    }
}

impl Respaldo for RespaldoVmx {
    fn empezar(&mut self, _comun: &mut Comun, maquina: &Maquina, cpu: usize) -> Result<(), Error> {
        if !activacion::activa(cpu) {
            return Err(Error::NoSoportado);
        }
        if !self.configurado {
            // La página nueva solo tiene su revisión: VMCLEAR la inicia.
            activacion::soltar(cpu, self.paginas.vmcs);
        }
        activacion::tomar(cpu, self.paginas.vmcs)?;
        self.cpu = cpu;
        self.epoca = activacion::epoca(cpu);
        self.lanzada = false;
        // SEGURIDAD: en operación VMX con el VMCS propio recién tomado e IF = 0.
        unsafe {
            if !self.configurado {
                self.configurar();
                self.configurado = true;
            }
            self.anotar_anfitrion();
        }
        if numeracion::cambiar_maquina(cpu, maquina.id()) && self.soporte.capacidades().ibpb {
            // SEGURIDAD: PRED_CMD existe (CPUID.7:EDX[26]); el bit 0 solo vacía el predictor.
            unsafe { registros::escribir_msr(msr::PRED_CMD, 1) };
        }
        Ok(())
    }

    // Sin GIF: con IF = 0, lo que llegue antes de entrar saca al invitado
    // apenas entra, y una NMI la atiende el anfitrión en el acto.
    fn retener(&mut self) {}

    fn soltar(&mut self) {}

    fn preparar(&mut self, comun: &mut Comun, cola: &Cola, cpu: usize, generacion: u64) {
        // Una suspensión en la ventana de interrupciones deja otra época.
        let epoca = activacion::epoca(cpu);
        if epoca != self.epoca {
            self.epoca = epoca;
            self.lanzada = false;
        }
        self.preparar_tlb(comun, cpu, generacion);
        self.preparar_inyeccion(comun, cola);
    }

    fn entrar(&mut self, comun: &mut Comun) {
        // SEGURIDAD: en operación VMX con el VMCS propio actual e IF = 0.
        unsafe { self.escribir_cambios() };
        if let Some(lugar) = self.lugar_tsc_aux {
            self.paginas.escribir_msr(false, lugar, msr::TSC_AUX, comun.tsc_aux);
        }
        if let Some(lugar) = self.lugar_spec_ctrl {
            self.paginas.escribir_msr(false, lugar, msr::SPEC_CTRL, comun.spec_ctrl);
        }
        let (dr6, dr7) = anfitrion::leer_depuracion();
        if self.anfitrion.vaciar_l1d {
            // SEGURIDAD: solo se pide si CPUID anuncia la orden.
            unsafe { vmx::vaciar_l1d() };
        }

        // SEGURIDAD: IF = 0, en operación VMX, con el VMCS que armó el núcleo
        // (controles exigidos, EPT, estado del anfitrión de esta CPU).
        self.corrida = unsafe { vmx::correr(&mut self.registros, self.lanzada, self.anfitrion.limpiar_con_verw) };

        // SEGURIDAD: valores de esta CPU leídos antes de entrar (la salida deja DR7 en 0x400).
        unsafe { anfitrion::restaurar_depuracion(dr6, dr7) };
        if self.corrida != Corrida::Salio {
            self.devolver_evento(comun);
            return;
        }
        // SEGURIDAD: hubo salida: el VMCS sigue actual e IF = 0.
        self.salida = unsafe { leer_salida() };
        if self.salida.motivo & FALLO_DE_ENTRADA != 0 {
            // No llegó a correr: el estado del invitado es el mismo.
            self.devolver_evento(comun);
            return;
        }
        self.lanzada = true;
        // SEGURIDAD: igual que arriba.
        unsafe { self.e.leer_corrida(self.mascara_cr0, self.mascara_cr4) };
        if let Some(lugar) = self.lugar_spec_ctrl {
            comun.spec_ctrl = self.paginas.leer_msr(lugar);
        }
        if self.salida.motivo & 0xFFFF == 0
            && self.salida.evento & info_evento::VALIDO != 0
            && self.salida.evento & info_evento::TIPO == info_evento::TIPO_NMI
        {
            // SEGURIDAD: estado del anfitrión completo (la salida cargó GS, TR
            // e IDT) e IF = 0; el `iretq` del manejador termina el bloqueo.
            unsafe { anfitrion::entregar_nmi() };
        }
    }

    fn atender_salida(&mut self, comun: &mut Comun, vuelta: &Vuelta) -> Option<Motivo> {
        if !activacion::activa(vuelta.cpu) {
            // VMX no volvió de una suspensión en la ventana de interrupciones.
            return Some(Motivo::SinSoporte);
        }
        self.traducir_salida(comun, vuelta)
    }

    fn terminar(&mut self) {
        if activacion::activa(self.cpu) {
            // SEGURIDAD: en operación VMX con el VMCS propio actual e IF = 0.
            // Lo sucio nunca llegó al VMCS: vale la copia.
            unsafe {
                if !self.sistema_sucio {
                    self.e.leer_sistema(!self.cr_sucios);
                }
            }
            activacion::soltar(self.cpu, self.paginas.vmcs);
        }
        let Anfitrion { gdtr, idtr, .. } = self.anfitrion;
        // SEGURIDAD: los mismos GDTR e IDTR que tenía esta CPU, con su límite
        // (la salida lo deja en 0xFFFF); IF = 0 y la GDT es la de esta CPU.
        unsafe {
            asm!("lgdt [{}]", in(reg) &raw const gdtr, options(readonly, nostack, preserves_flags));
            asm!("lidt [{}]", in(reg) &raw const idtr, options(readonly, nostack, preserves_flags));
            gdt::recargar_tr();
        }
    }

    fn completar(&mut self, comun: &mut Comun, maquina: &Maquina, procesador: u64) -> Result<Option<Motivo>, Error> {
        self.completar_pendiente(comun, maquina, procesador)
    }

    fn leer_generales(&self) -> RegistrosInvitado {
        let r = &self.registros;
        RegistrosInvitado {
            rax: r.rax,
            rbx: r.rbx,
            rcx: r.rcx,
            rdx: r.rdx,
            rsi: r.rsi,
            rdi: r.rdi,
            rbp: r.rbp,
            rsp: self.e.rsp,
            r8: r.r8,
            r9: r.r9,
            r10: r.r10,
            r11: r.r11,
            r12: r.r12,
            r13: r.r13,
            r14: r.r14,
            r15: r.r15,
            rip: self.e.rip,
            rflags: self.e.rflags,
        }
    }

    fn escribir_generales(&mut self, g: &RegistrosInvitado) {
        self.pendiente = Pendiente::Nada;
        self.registros = RegistrosAsm {
            rax: g.rax,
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
            cr2: self.registros.cr2,
        };
        self.e.rsp = g.rsp;
        if g.rip != self.e.rip {
            // Quien mueve el RIP emuló la instrucción o llevó al invitado a
            // otro lado: ya no está detenido en HLT.
            self.e.actividad = actividad::ACTIVO;
        }
        self.e.rip = g.rip;
        // Virtual 8086 cambia la forma de los segmentos.
        self.sistema_sucio |= (self.e.rflags ^ g.rflags) & rflags::VM != 0;
        self.e.rflags = g.rflags | rflags::RESERVADO_1;
    }

    fn leer_sistema(&self, comun: &Comun) -> SistemaInvitado {
        let e = &self.e;
        let p = &self.paginas;
        SistemaInvitado {
            es: e.segmentos[ES],
            cs: e.segmentos[CS],
            ss: e.segmentos[SS],
            ds: e.segmentos[DS],
            fs: e.segmentos[FS],
            gs: e.segmentos[GS],
            gdtr: e.gdtr,
            ldtr: e.segmentos[LDTR],
            idtr: e.idtr,
            tr: e.segmentos[TR],
            cr0: e.cr0,
            cr2: self.registros.cr2,
            cr3: e.cr3,
            cr4: e.cr4,
            cr8: p.cr8(),
            efer: e.efer,
            dr6: e.dr6,
            dr7: e.dr7,
            star: p.leer_msr(LUGAR_STAR),
            lstar: p.leer_msr(LUGAR_LSTAR),
            cstar: p.leer_msr(LUGAR_CSTAR),
            sfmask: p.leer_msr(LUGAR_SFMASK),
            kernel_gs_base: p.leer_msr(LUGAR_KERNEL_GS),
            sysenter_cs: e.sysenter_cs,
            sysenter_esp: e.sysenter_esp,
            sysenter_eip: e.sysenter_eip,
            pat: e.pat,
            xcr0: comun.xcr0,
            tsc_aux: comun.tsc_aux,
            spec_ctrl: comun.spec_ctrl,
            cpl: u32::from(e.cpl()),
            _relleno: 0,
        }
    }

    /// Además de lo general, `ArgumentoInvalido` si CR4 lleva bits que el
    /// invitado no puede usar o una dirección que va a un MSR no es canónica:
    /// la entrada fallaría.
    fn escribir_sistema(&mut self, comun: &mut Comun, s: &SistemaInvitado) -> Result<(), Error> {
        let canonicas = [
            s.lstar,
            s.cstar,
            s.kernel_gs_base,
            s.sysenter_esp,
            s.sysenter_eip,
            s.fs.base,
            s.gs.base,
            s.tr.base,
            s.gdtr.base,
            s.idtr.base,
        ];
        if s.cr4 & !estado::cr4_permitidos(self.soporte) != 0
            || s.sfmask >> 32 != 0
            || s.sysenter_cs >> 32 != 0
            || !canonicas.into_iter().all(canonica)
        {
            return Err(Error::ArgumentoInvalido);
        }
        self.pendiente = Pendiente::Nada;
        let e = &mut self.e;
        e.segmentos = [s.es, s.cs, s.ss, s.ds, s.fs, s.gs, s.ldtr, s.tr];
        estado::fijar_cpl(&mut e.segmentos[SS], s.cpl);
        e.gdtr = s.gdtr;
        e.idtr = s.idtr;
        let paginacion = (e.cr0, e.cr3, e.cr4, e.efer);
        e.cr0 = (s.cr0 & estado::CR0_EXISTENTES) | super::super::respaldo::CR0_INICIAL;
        e.cr3 = s.cr3;
        e.cr4 = s.cr4;
        e.efer = s.efer;
        e.ajustar_lma();
        e.dr6 = s.dr6;
        e.dr7 = (s.dr7 & !DR7_PUNTOS) | DR7_FIJO;
        e.sysenter_cs = s.sysenter_cs;
        e.sysenter_esp = s.sysenter_esp;
        e.sysenter_eip = s.sysenter_eip;
        e.pat = s.pat;
        // Con el mismo CR3 y la misma paginación, los PDPTE cargados siguen valiendo.
        if e.pae() {
            self.pdpte_por_cargar |= paginacion != (e.cr0, e.cr3, e.cr4, e.efer);
        } else {
            self.pdpte_por_cargar = false;
        }
        self.registros.cr2 = s.cr2;
        self.cr_sucios = true;
        self.sistema_sucio = true;
        let p = &mut self.paginas;
        p.fijar_cr8(s.cr8);
        p.escribir_msr(false, LUGAR_KERNEL_GS, msr::KERNEL_GS_BASE, s.kernel_gs_base);
        p.escribir_msr(false, LUGAR_STAR, msr::STAR, s.star);
        p.escribir_msr(false, LUGAR_LSTAR, msr::LSTAR, s.lstar);
        p.escribir_msr(false, LUGAR_CSTAR, msr::CSTAR, s.cstar);
        p.escribir_msr(false, LUGAR_SFMASK, msr::SFMASK, s.sfmask);
        comun.spec_ctrl = s.spec_ctrl;
        comun.xcr0 = s.xcr0;
        comun.tsc_aux = s.tsc_aux;
        comun.vaciar_tlb = true;
        Ok(())
    }

    /// VT-x no saca las lecturas de CR0, CR2 ni CR4, las escrituras de CR2 ni
    /// `INT n`, y saca juntas las lecturas y las escrituras de las tablas de
    /// descriptores: pedir una parte sola da `NoSoportado`.
    fn aplicar_control(&mut self, c: &ControlInvitado) -> Result<(), Error> {
        const CR3: u16 = 1 << 3;
        const CR8: u16 = 1 << 8;
        const CR0: u16 = 1 << 0;
        const CR4: u16 = 1 << 4;
        const TABLAS: u32 = control::LECTURA_TABLAS | control::ESCRITURA_TABLAS;
        // CR1, CR5 a CR7 y CR9 a CR15 no existen: usarlos ya da #UD.
        const LECTURAS_SIN_SALIDA: u16 = CR0 | CR4 | (1 << 2);
        let pide = |bit: u32| c.instrucciones & bit != 0;
        if c.lecturas_cr & LECTURAS_SIN_SALIDA != 0
            || c.escrituras_cr & (1 << 2) != 0
            || pide(control::INTN)
            || (pide(TABLAS) && c.instrucciones & TABLAS != TABLAS)
        {
            return Err(Error::NoSoportado);
        }
        let mut p = self.soporte.primarios;
        for (pedido, bits) in [
            (pide(control::HLT), primarios::HLT),
            (pide(control::RDTSC | control::RDTSCP), primarios::RDTSC),
            (pide(control::PAUSE), primarios::PAUSE),
            (pide(control::INVLPG), primarios::INVLPG),
            (c.lecturas_cr & CR3 != 0, primarios::LECTURA_CR3),
            (c.escrituras_cr & CR3 != 0, primarios::CARGA_CR3),
            (c.lecturas_cr & CR8 != 0, primarios::LECTURA_CR8),
            (c.escrituras_cr & CR8 != 0, primarios::CARGA_CR8),
        ] {
            if pedido {
                p |= bits;
            }
        }
        let mut s = self.soporte.secundarios;
        if pide(TABLAS) {
            s |= secundarios::TABLAS;
        }
        if p & !self.soporte.primarios_posibles != 0 || s & !self.soporte.secundarios_posibles != 0 {
            return Err(Error::NoSoportado);
        }
        self.primarios = p;
        self.secundarios = s;
        self.excepciones = c.excepciones | EXCEPCIONES_NUCLEO;
        self.mascara_cr0 = if c.escrituras_cr & CR0 != 0 {
            u64::MAX
        } else if pide(control::CR0_SELECTIVO) {
            !(cr0::TS | cr0::MP)
        } else {
            mascara_cr0_minima(self.soporte)
        };
        self.mascara_cr4 = if c.escrituras_cr & CR4 != 0 { u64::MAX } else { estado::mascara_cr4(self.soporte) };
        self.desplazamiento_tsc = c.desplazamiento_tsc;
        self.controles_sucios = true;
        // Las sombras tienen que estar al día con las máscaras nuevas.
        self.cr_sucios = true;
        Ok(())
    }

    fn aplicar_mapa_msr(&mut self, pedido: &[u8], capacidades: &Capacidades) {
        componer_mapa_msr(&mut self.mapa, pedido, capacidades);
        self.paginas.escribir_mapa_msr(&self.mapa);
    }

    fn mapa_msr(&mut self) -> &[u8] {
        &self.mapa
    }

    fn bloqueos(&self) -> (bool, bool) {
        (self.e.nmi_bloqueadas(), self.e.en_sombra())
    }

    fn fijar_bloqueos(&mut self, nmi: bool, sombra: bool) {
        self.pendiente = Pendiente::Nada;
        let mut i = 0;
        if nmi {
            i |= interruptibilidad::NMI;
        }
        if sombra {
            i |= interruptibilidad::STI;
        }
        self.e.interruptibilidad = i;
    }
}
