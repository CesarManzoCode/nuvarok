//! Estado del invitado en VT-x: la copia que guarda el núcleo entre salidas y
//! su paso por los campos del VMCS, con los atributos de segmento en el
//! formato de la interfaz (12 bits, el de la VMCB).

use super::super::formatos::atributos;
use super::super::interfaz::SegmentoInvitado;
use super::super::decodificar::Modo;
use super::super::respaldo::{CR0_INICIAL, DR6_INICIAL, DR7_FIJO, PAT_INICIAL};
use super::activacion::{CR0_CD, CR0_NW, Soporte};
use super::vmx::{SEGMENTO_INUTILIZABLE, actividad, campo, entrada, escribir, interruptibilidad, leer};
use crate::cpu::registros::{cr0, cr4, efer, rflags};
use crate::cpu::{caracteristicas, fpu};

/// Lugar de cada segmento en `Estado::segmentos`, en el orden de los campos del VMCS.
pub const ES: usize = 0;
pub const CS: usize = 1;
pub const SS: usize = 2;
pub const DS: usize = 3;
pub const FS: usize = 4;
pub const GS: usize = 5;
pub const LDTR: usize = 6;
pub const TR: usize = 7;

/// Bits de atributos en formato VMCB.
const ACCEDIDO: u16 = 1 << 0;
const CODIGO: u16 = 1 << 3;
const PRESENTE: u16 = 1 << 7;
const GRANULARIDAD: u16 = 1 << 11;
const DPL: u16 = 3 << 5;
/// Datos, presentes, accedidos, DPL 3: lo que exige un segmento en virtual 8086.
const DERECHOS_V86: u16 = 0xF3;

/// Bits de CR4 que existen y el invitado puede usar si el procesador los
/// tiene: 0 a 12 (de VME a LA57), FSGSBASE, PCIDE, OSXSAVE, SMEP, SMAP y PKE.
const CR4_INVITADO: u64 =
    0x1FFF | cr4::FSGSBASE | cr4::PCIDE | cr4::OSXSAVE | cr4::SMEP | cr4::SMAP | cr4::PKE;
/// Bits de CR0 que existen.
pub const CR0_EXISTENTES: u64 = cr0::PE
    | cr0::MP
    | cr0::EM
    | cr0::TS
    | CR0_INICIAL
    | cr0::NE
    | cr0::WP
    | cr0::AM
    | CR0_NW
    | CR0_CD
    | cr0::PG;

/// Bits de CR4 que un invitado puede poner en esta máquina.
pub fn cr4_permitidos(soporte: &Soporte) -> u64 {
    let c = caracteristicas();
    let mut bits = CR4_INVITADO & soporte.cr4_posibles;
    if !c.xsave {
        bits &= !cr4::OSXSAVE;
    }
    if fpu::xcr0() & fpu::XCR0_PKRU == 0 {
        bits &= !cr4::PKE;
    }
    bits
}

/// Bits de CR4 del procesador que el invitado no cambia solo: los que no
/// puede usar, VMXE (obligado) y MCE (siempre en uno, para que una #MC del
/// anfitrión no apague el procesador).
pub fn mascara_cr4(soporte: &Soporte) -> u64 {
    !cr4_permitidos(soporte) | soporte.cr4_fijos | cr4::VMXE | cr4::MCE
}

/// CR4 real de un invitado que ve `visto`.
pub fn cr4_real(soporte: &Soporte, visto: u64) -> u64 {
    (visto & cr4_permitidos(soporte)) | soporte.cr4_fijos | cr4::VMXE | cr4::MCE
}

/// Copia del estado del invitado.
#[derive(Clone, Copy, Debug)]
pub struct Estado {
    pub segmentos: [SegmentoInvitado; 8],
    pub gdtr: SegmentoInvitado,
    pub idtr: SegmentoInvitado,
    /// CR0 y CR4 como los ve el invitado.
    pub cr0: u64,
    pub cr3: u64,
    pub cr4: u64,
    /// LMA siempre es LME y PG.
    pub efer: u64,
    /// El invitado no toca los registros de depuración del procesador.
    pub dr6: u64,
    pub dr7: u64,
    pub sysenter_cs: u64,
    pub sysenter_esp: u64,
    pub sysenter_eip: u64,
    pub pat: u64,
    pub pdpte: [u64; 4],
    pub rsp: u64,
    pub rip: u64,
    pub rflags: u64,
    pub interruptibilidad: u32,
    pub actividad: u32,
    pub depuracion_pendiente: u64,
}

impl Estado {
    /// Modo real desde `entrada`, como tras un reinicio.
    pub fn inicial(entrada: u64) -> Estado {
        let base_cs = entrada & !0xFFFF;
        let datos = SegmentoInvitado { selector: 0, atributos: 0x93, limite: 0xFFFF, base: 0 };
        let tabla = SegmentoInvitado { selector: 0, atributos: 0, limite: 0xFFFF, base: 0 };
        let mut segmentos = [datos; 8];
        segmentos[CS] = SegmentoInvitado {
            selector: ((base_cs >> 4) & 0xFFFF) as u16,
            atributos: 0x9B,
            limite: 0xFFFF,
            base: base_cs,
        };
        segmentos[LDTR].atributos = 0x82;
        segmentos[TR].atributos = 0x8B;
        Estado {
            segmentos,
            gdtr: tabla,
            idtr: tabla,
            cr0: CR0_INICIAL,
            cr3: 0,
            cr4: 0,
            efer: 0,
            dr6: DR6_INICIAL,
            dr7: DR7_FIJO,
            sysenter_cs: 0,
            sysenter_esp: 0,
            sysenter_eip: 0,
            pat: PAT_INICIAL,
            pdpte: [0; 4],
            rsp: 0,
            rip: entrada & 0xFFFF,
            rflags: rflags::RESERVADO_1,
            interruptibilidad: 0,
            actividad: actividad::ACTIVO,
            depuracion_pendiente: 0,
        }
    }

    pub fn cpl(&self) -> u8 {
        ((self.segmentos[SS].atributos & DPL) >> 5) as u8
    }

    /// Modo largo activo (EFER.LMA).
    pub fn largo(&self) -> bool {
        self.efer & efer::LMA != 0
    }

    pub fn protegido(&self) -> bool {
        self.cr0 & cr0::PE != 0
    }

    /// Paginación PAE de 32 bits: usa los PDPTE.
    pub fn pae(&self) -> bool {
        self.cr0 & cr0::PG != 0 && self.cr4 & cr4::PAE != 0 && !self.largo()
    }

    pub fn en_sombra(&self) -> bool {
        self.interruptibilidad & interruptibilidad::SOMBRA != 0
    }

    pub fn nmi_bloqueadas(&self) -> bool {
        self.interruptibilidad & interruptibilidad::NMI != 0
    }

    /// Modo de código (para decodificar y para el ancho de RIP).
    pub fn modo(&self) -> Modo {
        if !self.protegido() || self.rflags & rflags::VM != 0 {
            return Modo::Bits16;
        }
        let cs = self.segmentos[CS].atributos;
        if self.largo() && cs & atributos::L != 0 {
            Modo::Bits64
        } else if cs & atributos::D != 0 {
            Modo::Bits32
        } else {
            Modo::Bits16
        }
    }

    /// `rip` más `largo` bytes, con el ancho del modo.
    pub fn rip_mas(&self, largo: u32) -> u64 {
        let suma = self.rip.wrapping_add(u64::from(largo));
        if self.modo() == Modo::Bits64 { suma } else { suma & 0xFFFF_FFFF }
    }

    /// Avanza a `rip` como si la instrucción hubiera corrido: termina la
    /// sombra y RF, y con TF queda pendiente la trampa de paso a paso.
    pub fn avanzar(&mut self, rip: u64) {
        self.rip = rip;
        self.interruptibilidad &= !interruptibilidad::SOMBRA;
        self.actividad = actividad::ACTIVO;
        self.rflags &= !rflags::RF;
        if self.rflags & rflags::TF != 0 {
            self.depuracion_pendiente |= super::vmx::PENDIENTE_BS;
        }
    }

    /// Recalcula EFER.LMA.
    pub fn ajustar_lma(&mut self) {
        self.efer &= !efer::LMA;
        if self.efer & efer::LME != 0 && self.cr0 & cr0::PG != 0 {
            self.efer |= efer::LMA;
        }
    }

    // --- Hacia el VMCS -------------------------------------------------------------

    /// Escribe lo que cambia en cada salida.
    ///
    /// # Seguridad
    /// En operación VMX e IF = 0, con el VMCS de este procesador virtual actual.
    pub unsafe fn escribir_corrida(&mut self, soporte: &Soporte) {
        // Lo que la entrada comprueba: sombra de STI solo con IF, detención
        // solo con el nivel 0 y sin sombra, y BS igual a TF con cualquiera de las dos.
        if self.interruptibilidad & interruptibilidad::STI != 0
            && (self.rflags & rflags::IF == 0 || self.interruptibilidad & interruptibilidad::MOV_SS != 0)
        {
            self.interruptibilidad =
                (self.interruptibilidad & !interruptibilidad::STI) | interruptibilidad::MOV_SS;
        }
        if self.en_sombra() || self.cpl() != 0 || !soporte.actividad_hlt {
            self.actividad = actividad::ACTIVO;
        }
        if self.en_sombra() || self.actividad != actividad::ACTIVO {
            self.depuracion_pendiente &= !super::vmx::PENDIENTE_BS;
            if self.rflags & rflags::TF != 0 {
                self.depuracion_pendiente |= super::vmx::PENDIENTE_BS;
            }
        }
        // SEGURIDAD: por contrato de la función; campos del invitado.
        unsafe {
            escribir(campo::RSP, self.rsp);
            escribir(campo::RIP, self.rip);
            escribir(campo::RFLAGS, self.rflags);
            escribir(campo::INTERRUPTIBILIDAD, u64::from(self.interruptibilidad));
            escribir(campo::ACTIVIDAD, u64::from(self.actividad));
            escribir(campo::DEPURACION_PENDIENTE, self.depuracion_pendiente);
        }
    }

    /// Escribe los registros de control, EFER, los controles de entrada y los PDPTE.
    ///
    /// # Seguridad
    /// Como `escribir_corrida`.
    pub unsafe fn escribir_control(&self, soporte: &Soporte) {
        let ia32e = if self.largo() { entrada::INVITADO_IA32E } else { 0 };
        // SEGURIDAD: por contrato de la función; campos del invitado.
        unsafe {
            escribir(campo::CR0, soporte.cr0_real(self.cr0));
            escribir(campo::SOMBRA_CR0, self.cr0);
            escribir(campo::CR3, self.cr3);
            escribir(campo::CR4, cr4_real(soporte, self.cr4));
            escribir(campo::SOMBRA_CR4, self.cr4);
            escribir(campo::EFER, self.efer);
            escribir(campo::CONTROLES_ENTRADA, u64::from(soporte.entrada | ia32e));
            for (k, &valor) in self.pdpte.iter().enumerate() {
                escribir(campo::PDPTE0 + 2 * k as u32, valor);
            }
        }
    }

    /// Escribe segmentos, tablas, SYSENTER, PAT y DR7.
    ///
    /// # Seguridad
    /// Como `escribir_corrida`.
    pub unsafe fn escribir_sistema(&self) {
        let v86 = self.rflags & rflags::VM != 0;
        // SEGURIDAD: por contrato de la función; campos del invitado.
        unsafe {
            for (k, s) in self.segmentos.iter().enumerate() {
                let (selector, base, limite, derechos) = segmento_a_vmcs(k, s, v86);
                let k = 2 * k as u32;
                escribir(campo::SELECTOR_ES + k, u64::from(selector));
                escribir(campo::BASE_ES + k, base);
                escribir(campo::LIMITE_ES + k, u64::from(limite));
                escribir(campo::DERECHOS_ES + k, u64::from(derechos));
            }
            escribir(campo::BASE_GDTR, self.gdtr.base);
            escribir(campo::LIMITE_GDTR, u64::from(self.gdtr.limite & 0xFFFF));
            escribir(campo::BASE_IDTR, self.idtr.base);
            escribir(campo::LIMITE_IDTR, u64::from(self.idtr.limite & 0xFFFF));
            escribir(campo::SYSENTER_CS, self.sysenter_cs);
            escribir(campo::SYSENTER_ESP, self.sysenter_esp);
            escribir(campo::SYSENTER_EIP, self.sysenter_eip);
            escribir(campo::PAT, self.pat);
            escribir(campo::DR7, self.dr7);
        }
    }

    // --- Desde el VMCS -------------------------------------------------------------

    /// Lee lo que hace falta para atender una salida.
    ///
    /// # Seguridad
    /// Como `escribir_corrida`, después de una salida.
    pub unsafe fn leer_corrida(&mut self, mascara_cr0: u64, mascara_cr4: u64) {
        // SEGURIDAD: por contrato de la función.
        unsafe {
            self.rsp = leer(campo::RSP);
            self.rip = leer(campo::RIP);
            self.rflags = leer(campo::RFLAGS);
            self.interruptibilidad = leer(campo::INTERRUPTIBILIDAD) as u32;
            self.actividad = leer(campo::ACTIVIDAD) as u32;
            self.depuracion_pendiente = leer(campo::DEPURACION_PENDIENTE);
            // De los bits que el invitado no maneja vale lo que ya veía.
            self.cr0 = (leer(campo::CR0) & !mascara_cr0) | (self.cr0 & mascara_cr0);
            self.cr4 = (leer(campo::CR4) & !mascara_cr4) | (self.cr4 & mascara_cr4);
            self.cr3 = leer(campo::CR3);
            self.efer = leer(campo::EFER);
            for k in [CS, SS] {
                self.segmentos[k].atributos = derechos_a_atributos(leer(campo::DERECHOS_ES + 2 * k as u32) as u32);
            }
        }
    }

    /// Lee el resto del estado; los PDPTE, solo si `con_pdpte`.
    ///
    /// # Seguridad
    /// Como `leer_corrida`.
    pub unsafe fn leer_sistema(&mut self, con_pdpte: bool) {
        // SEGURIDAD: por contrato de la función.
        unsafe {
            for (k, s) in self.segmentos.iter_mut().enumerate() {
                let k = 2 * k as u32;
                *s = SegmentoInvitado {
                    selector: leer(campo::SELECTOR_ES + k) as u16,
                    atributos: derechos_a_atributos(leer(campo::DERECHOS_ES + k) as u32),
                    limite: leer(campo::LIMITE_ES + k) as u32,
                    base: leer(campo::BASE_ES + k),
                };
            }
            self.gdtr.base = leer(campo::BASE_GDTR);
            self.gdtr.limite = leer(campo::LIMITE_GDTR) as u32;
            self.idtr.base = leer(campo::BASE_IDTR);
            self.idtr.limite = leer(campo::LIMITE_IDTR) as u32;
            self.sysenter_cs = leer(campo::SYSENTER_CS);
            self.sysenter_esp = leer(campo::SYSENTER_ESP);
            self.sysenter_eip = leer(campo::SYSENTER_EIP);
            self.pat = leer(campo::PAT);
            if con_pdpte && self.pae() {
                for (k, valor) in self.pdpte.iter_mut().enumerate() {
                    *valor = leer(campo::PDPTE0 + 2 * k as u32);
                }
            }
        }
    }
}

/// Derechos del VMCS a atributos de 12 bits. Uno inutilizable queda no
/// presente, y conserva el DPL (en SS es el nivel de privilegio).
fn derechos_a_atributos(derechos: u32) -> u16 {
    let a = ((derechos & 0xFF) | ((derechos >> 4) & 0xF00)) as u16;
    if derechos & SEGMENTO_INUTILIZABLE != 0 { a & DPL } else { a }
}

/// Selector, base, límite y derechos para el VMCS del segmento `k`, con lo
/// que la entrada exige: accedido, TSS ocupado, granularidad según el límite
/// y la forma fija de virtual 8086.
fn segmento_a_vmcs(k: usize, s: &SegmentoInvitado, v86: bool) -> (u16, u64, u32, u32) {
    if v86 && k <= GS {
        return (s.selector, u64::from(s.selector) << 4, 0xFFFF, u32::from(DERECHOS_V86));
    }
    if s.atributos & PRESENTE == 0 && k != TR && k != CS {
        return (s.selector, s.base, s.limite, SEGMENTO_INUTILIZABLE | u32::from(s.atributos & DPL));
    }
    let mut a = s.atributos | PRESENTE;
    match k {
        // TSS disponible (1 o 9) a ocupado (3 u 11); sin tipo, uno de 32 bits.
        TR => a = if a & 0x0F == 0 { a | 0x0B } else { a | 0x02 },
        LDTR => {}
        _ => a |= ACCEDIDO,
    }
    let mut limite = s.limite;
    if limite > 0xF_FFFF {
        limite |= 0xFFF;
        a |= GRANULARIDAD;
    } else if limite & 0xFFF != 0xFFF {
        a &= !GRANULARIDAD;
    }
    let derechos = u32::from(a & 0xFF) | (u32::from(a & 0xF00) << 4);
    (s.selector, s.base, limite, derechos)
}

/// Fija el nivel de privilegio, que en VT-x es el DPL de SS.
pub fn fijar_cpl(ss: &mut SegmentoInvitado, cpl: u32) {
    ss.atributos = (ss.atributos & !DPL) | (((cpl & 3) as u16) << 5);
}

/// CS es un segmento de código de 64 bits.
pub fn es_codigo_64(cs: &SegmentoInvitado) -> bool {
    cs.atributos & CODIGO != 0 && cs.atributos & atributos::L != 0
}
