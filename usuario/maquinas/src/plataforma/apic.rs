//! El APIC local de un procesador virtual (xAPIC por MMIO y x2APIC por MSR),
//! con su temporizador en los tres modos. Solo estado: el tejido
//! (`interrupciones`) lo guarda bajo su candado y reparte lo que pide.

use super::mapa;

/// Frecuencia del reloj del bus que ve el temporizador (un tic por ns).
pub const FRECUENCIA_BUS_HZ: u64 = 1_000_000_000;
/// Periodo mínimo del temporizador: uno más corto ahogaría al invitado.
const PERIODO_MINIMO_NS: i64 = 20_000;

/// Bits del MSR `IA32_APIC_BASE`.
pub const BASE_BSP: u64 = 1 << 8;
pub const BASE_X2APIC: u64 = 1 << 10;
pub const BASE_HABILITADO: u64 = 1 << 11;

/// Versión 0x14 con 6 entradas LVT.
const VERSION: u32 = 0x0005_0014;
const ENMASCARADA: u32 = 1 << 16;

const LVT_TEMPORIZADOR: usize = 0;
const LVT_LINT0: usize = 3;
const LVT_LINT1: usize = 4;
/// Bits que se guardan en cada entrada LVT (temporizador, térmica,
/// rendimiento, LINT0, LINT1, error).
const MASCARAS_LVT: [u32; 6] = [0x0007_00FF, 0x0001_07FF, 0x0001_07FF, 0x0001_A7FF, 0x0001_A7FF, 0x0001_00FF];

/// Un mensaje de interrupción entre APIC (IPI, IOAPIC o MSI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entrega {
    pub destino: u32,
    pub logico: bool,
    /// Modo de entrega de x86: 0 fija, 1 menor prioridad, 2 SMI, 4 NMI,
    /// 5 INIT, 6 SIPI, 7 ExtINT.
    pub modo: u8,
    pub vector: u8,
    pub por_nivel: bool,
}

/// Lo que pide hacer una escritura en el APIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pedido {
    Nada,
    /// IPI con su atajo de destino (0 ninguno, 1 a sí mismo, 2 todos, 3 todos
    /// menos sí mismo).
    Ipi { entrega: Entrega, atajo: u8 },
    /// EOI de una interrupción por nivel: se difunde al IOAPIC.
    FinDeNivel(u8),
    /// Cambió el plazo del temporizador.
    Temporizador,
    /// Cambió LINT0 o el APIC se habilitó: hay que mirar el PIC.
    Cableado,
}

/// Registro de 256 bits (IRR, ISR, TMR).
#[derive(Clone, Copy, Debug, Default)]
struct Vectores([u32; 8]);

impl Vectores {
    fn poner(&mut self, v: u8) {
        self.0[usize::from(v / 32)] |= 1 << (v % 32);
    }
    fn quitar(&mut self, v: u8) {
        self.0[usize::from(v / 32)] &= !(1 << (v % 32));
    }
    fn tiene(&self, v: u8) -> bool {
        self.0[usize::from(v / 32)] & (1 << (v % 32)) != 0
    }
    fn mayor(&self) -> Option<u8> {
        self.0.iter().enumerate().rev().find(|(_, p)| **p != 0).map(|(i, p)| (i as u32 * 32 + 31 - p.leading_zeros()) as u8)
    }
}

#[derive(Clone, Debug)]
pub struct Apic {
    pub id: u32,
    pub base: u64,
    pub tpr: u8,
    ldr: u32,
    dfr: u32,
    svr: u32,
    isr: Vectores,
    tmr: Vectores,
    irr: Vectores,
    esr: u32,
    errores: u32,
    icr: u64,
    lvt: [u32; 6],
    cuenta_inicial: u32,
    divisor: u32,
    inicio: i64,
    proximo: Option<i64>,
    plazo_tsc: u64,
}

impl Apic {
    /// APIC en el estado de encendido.
    pub fn nuevo(id: u32) -> Apic {
        Apic {
            id,
            base: mapa::APIC_LOCAL | BASE_HABILITADO | if id == 0 { BASE_BSP } else { 0 },
            tpr: 0,
            ldr: 0,
            dfr: u32::MAX,
            svr: 0xFF,
            isr: Vectores::default(),
            tmr: Vectores::default(),
            irr: Vectores::default(),
            esr: 0,
            errores: 0,
            icr: 0,
            lvt: [ENMASCARADA; 6],
            cuenta_inicial: 0,
            divisor: 0,
            inicio: 0,
            proximo: None,
            plazo_tsc: 0,
        }
    }

    /// Como lo deja el firmware en el procesador de arranque: habilitado, con
    /// el PIC cableado a LINT0 (modo de hilo virtual) y la NMI en LINT1.
    pub fn como_firmware(&mut self) {
        self.svr = 0x1FF;
        self.lvt[LVT_LINT0] = 0x700;
        self.lvt[LVT_LINT1] = 0x400;
    }

    /// INIT: todo vuelve al encendido salvo el identificador y la base.
    pub fn iniciar(&mut self) {
        let base = self.base;
        *self = Apic::nuevo(self.id);
        self.base = base;
    }

    pub fn habilitado(&self) -> bool {
        self.base & BASE_HABILITADO != 0
    }

    pub fn x2apic(&self) -> bool {
        self.habilitado() && self.base & BASE_X2APIC != 0
    }

    fn activo(&self) -> bool {
        self.habilitado() && self.svr & 0x100 != 0
    }

    /// La salida del PIC llega a este procesador por LINT0.
    pub fn acepta_pic(&self) -> bool {
        // Apagado por completo, el pin INTR es LINT0 directo.
        !self.habilitado() || (self.lvt[LVT_LINT0] & ENMASCARADA == 0 && (self.lvt[LVT_LINT0] >> 8) & 7 == 7)
    }

    fn ppr(&self) -> u8 {
        let en_servicio = self.isr.mayor().unwrap_or(0);
        if self.tpr >> 4 >= en_servicio >> 4 { self.tpr } else { en_servicio & 0xF0 }
    }

    /// Entra una interrupción fija.
    pub fn aceptar(&mut self, vector: u8, por_nivel: bool) -> bool {
        if !self.activo() {
            return false;
        }
        if vector < 16 {
            // Vector ilegal recibido.
            self.errores |= 1 << 6;
            return false;
        }
        self.irr.poner(vector);
        if por_nivel {
            self.tmr.poner(vector);
        } else {
            self.tmr.quitar(vector);
        }
        true
    }

    /// El vector que el procesador tomaría ahora (sin mirar IF).
    pub fn entregable(&self) -> Option<u8> {
        if !self.activo() {
            return None;
        }
        self.irr.mayor().filter(|v| v >> 4 > self.ppr() >> 4)
    }

    /// Hay algo pendiente que solo el TPR detiene.
    pub fn detenida_por_tpr(&self) -> bool {
        let en_servicio = self.isr.mayor().unwrap_or(0);
        self.irr.mayor().is_some_and(|v| v >> 4 <= self.tpr >> 4 && v >> 4 > en_servicio >> 4)
    }

    /// El procesador toma `vector`: de IRR a ISR.
    pub fn reconocer(&mut self, vector: u8) {
        self.irr.quitar(vector);
        self.isr.poner(vector);
    }

    fn fin(&mut self) -> Pedido {
        let Some(v) = self.isr.mayor() else {
            return Pedido::Nada;
        };
        self.isr.quitar(v);
        if self.tmr.tiene(v) { Pedido::FinDeNivel(v) } else { Pedido::Nada }
    }

    /// Identificador lógico que ve el invitado.
    fn ldr_visible(&self) -> u32 {
        if self.x2apic() { ((self.id >> 4) << 16) | (1 << (self.id & 0xF)) } else { self.ldr }
    }

    /// Este APIC es destino de un mensaje.
    pub fn es_destino(&self, destino: u32, logico: bool) -> bool {
        if !self.habilitado() {
            return false;
        }
        if destino == u32::MAX || (!self.x2apic() && destino & 0xFF == 0xFF) {
            return true;
        }
        if !logico {
            return destino == self.id;
        }
        let ldr = self.ldr_visible();
        if self.x2apic() {
            destino >> 16 == ldr >> 16 && destino & ldr & 0xFFFF != 0
        } else {
            let propio = ldr >> 24;
            let destino = destino & 0xFF;
            if self.dfr >> 28 == 0xF {
                destino & propio != 0
            } else {
                destino >> 4 == propio >> 4 && destino & propio & 0xF != 0
            }
        }
    }

    /// Prioridad para la entrega de menor prioridad.
    pub fn prioridad(&self) -> u8 {
        self.ppr()
    }

    // --- Temporizador ----------------------------------------------------------

    fn modo_temporizador(&self) -> u32 {
        (self.lvt[LVT_TEMPORIZADOR] >> 17) & 3
    }

    fn divisor_efectivo(&self) -> i64 {
        let v = (self.divisor & 3) | ((self.divisor >> 1) & 4);
        if v == 7 { 1 } else { 2 << v }
    }

    fn periodo_ns(&self) -> i64 {
        i64::from(self.cuenta_inicial) * self.divisor_efectivo()
    }

    fn cuenta_actual(&self, ahora: i64) -> u32 {
        if self.cuenta_inicial == 0 || self.modo_temporizador() == 2 {
            return 0;
        }
        let transcurridos = (ahora - self.inicio).max(0) / self.divisor_efectivo();
        let inicial = i64::from(self.cuenta_inicial);
        if self.modo_temporizador() == 1 {
            (inicial - transcurridos % inicial) as u32
        } else {
            (inicial - transcurridos).max(0) as u32
        }
    }

    fn armar(&mut self, ahora: i64) {
        self.inicio = ahora;
        self.proximo = (self.cuenta_inicial != 0).then(|| {
            let periodo = self.periodo_ns();
            ahora.saturating_add(if self.modo_temporizador() == 1 { periodo.max(PERIODO_MINIMO_NS) } else { periodo })
        });
    }

    /// `IA32_TSC_DEADLINE`: `tsc` y `hz` son el contador que ve el invitado.
    pub fn fijar_plazo_tsc(&mut self, plazo: u64, ahora: i64, tsc: u64, hz: u64) {
        if self.modo_temporizador() != 2 || hz == 0 {
            return;
        }
        self.plazo_tsc = plazo;
        self.proximo = (plazo != 0).then(|| {
            let faltan = u128::from(plazo.saturating_sub(tsc)) * 1_000_000_000 / u128::from(hz);
            ahora.saturating_add(i64::try_from(faltan).unwrap_or(i64::MAX))
        });
    }

    pub fn plazo_tsc(&self) -> u64 {
        self.plazo_tsc
    }

    pub fn proximo(&self) -> Option<i64> {
        self.proximo
    }

    /// El temporizador venció. `true` si hay una interrupción nueva.
    pub fn vencer(&mut self, ahora: i64) -> bool {
        let Some(proximo) = self.proximo else {
            return false;
        };
        if proximo > ahora {
            return false;
        }
        if self.modo_temporizador() == 1 {
            let periodo = self.periodo_ns().max(PERIODO_MINIMO_NS);
            // Los periodos que se perdieron se juntan en una interrupción.
            self.proximo = Some(ahora + periodo - (ahora - proximo) % periodo);
        } else {
            self.proximo = None;
            self.plazo_tsc = 0;
        }
        let lvt = self.lvt[LVT_TEMPORIZADOR];
        lvt & ENMASCARADA == 0 && self.aceptar(lvt as u8, false)
    }

    // --- Registros -------------------------------------------------------------

    /// Lee el registro de 32 bits en `desplazamiento` (múltiplo de 16).
    pub fn leer(&mut self, desplazamiento: u32, ahora: i64) -> u32 {
        let banco = |v: &Vectores| v.0[((desplazamiento >> 4) & 7) as usize];
        match desplazamiento {
            0x20 => {
                if self.x2apic() { self.id } else { self.id << 24 }
            }
            0x30 => VERSION,
            0x80 => u32::from(self.tpr),
            0xA0 => u32::from(self.ppr()),
            0xD0 => self.ldr_visible(),
            0xE0 => {
                if self.x2apic() { 0 } else { self.dfr }
            }
            0xF0 => self.svr,
            0x100..=0x170 => banco(&self.isr),
            0x180..=0x1F0 => banco(&self.tmr),
            0x200..=0x270 => banco(&self.irr),
            0x280 => self.esr,
            0x300 => self.icr as u32,
            0x310 => (self.icr >> 32) as u32,
            0x320..=0x370 => self.lvt[((desplazamiento - 0x320) >> 4) as usize],
            0x380 => self.cuenta_inicial,
            0x390 => self.cuenta_actual(ahora),
            0x3E0 => self.divisor,
            _ => 0,
        }
    }

    fn ipi(&self) -> Pedido {
        let bajo = self.icr as u32;
        let alto = (self.icr >> 32) as u32;
        let entrega = Entrega {
            destino: if self.x2apic() { alto } else { alto >> 24 },
            logico: bajo & (1 << 11) != 0,
            modo: ((bajo >> 8) & 7) as u8,
            vector: bajo as u8,
            por_nivel: false,
        };
        // INIT con disparo por nivel y sin afirmar: solo sincroniza
        // identificadores de arbitraje.
        if entrega.modo == 5 && bajo & (1 << 15) != 0 && bajo & (1 << 14) == 0 {
            return Pedido::Nada;
        }
        Pedido::Ipi { entrega, atajo: ((bajo >> 18) & 3) as u8 }
    }

    pub fn escribir(&mut self, desplazamiento: u32, valor: u32, ahora: i64) -> Pedido {
        match desplazamiento {
            0x20 if !self.x2apic() => {}
            0x80 => self.tpr = valor as u8,
            0xB0 => return self.fin(),
            0xD0 if !self.x2apic() => self.ldr = valor & 0xFF00_0000,
            0xE0 if !self.x2apic() => self.dfr = valor | 0x0FFF_FFFF,
            0xF0 => {
                self.svr = valor & 0x3FF;
                if valor & 0x100 == 0 {
                    for lvt in &mut self.lvt {
                        *lvt |= ENMASCARADA;
                    }
                }
                return Pedido::Cableado;
            }
            0x280 => {
                self.esr = self.errores;
                self.errores = 0;
            }
            0x300 => {
                self.icr = (self.icr & !0xFFFF_FFFF) | u64::from(valor);
                return self.ipi();
            }
            0x310 => self.icr = (self.icr & 0xFFFF_FFFF) | (u64::from(valor) << 32),
            0x320..=0x370 => {
                let i = ((desplazamiento - 0x320) >> 4) as usize;
                let modo_antes = self.modo_temporizador();
                let apagado = if self.svr & 0x100 == 0 { ENMASCARADA } else { 0 };
                self.lvt[i] = (valor & MASCARAS_LVT[i]) | apagado;
                if i == LVT_TEMPORIZADOR && (modo_antes == 2) != (self.modo_temporizador() == 2) {
                    self.proximo = None;
                    self.plazo_tsc = 0;
                    self.cuenta_inicial = 0;
                    return Pedido::Temporizador;
                }
                if i == LVT_LINT0 {
                    return Pedido::Cableado;
                }
            }
            0x380 if self.modo_temporizador() != 2 => {
                self.cuenta_inicial = valor;
                self.armar(ahora);
                return Pedido::Temporizador;
            }
            0x3E0 => self.divisor = valor & 0xB,
            _ => {}
        }
        Pedido::Nada
    }

    /// Lectura por MSR en modo x2APIC (`None` = #GP).
    pub fn leer_msr(&mut self, msr: u32, ahora: i64) -> Option<u64> {
        if !self.x2apic() {
            return None;
        }
        let desplazamiento = (msr - 0x800) << 4;
        match desplazamiento {
            0x20 | 0x30 | 0x80 | 0xA0 | 0xD0 | 0xF0 | 0x100..=0x270 | 0x280 | 0x320..=0x390 | 0x3E0 => {
                Some(u64::from(self.leer(desplazamiento, ahora)))
            }
            0x300 => Some(self.icr),
            _ => None,
        }
    }

    /// Escritura por MSR en modo x2APIC (`None` = #GP).
    pub fn escribir_msr(&mut self, msr: u32, valor: u64, ahora: i64) -> Option<Pedido> {
        if !self.x2apic() {
            return None;
        }
        let desplazamiento = (msr - 0x800) << 4;
        match desplazamiento {
            0x300 => {
                self.icr = valor;
                Some(self.ipi())
            }
            // IPI a sí mismo.
            0x3F0 => Some(Pedido::Ipi {
                entrega: Entrega { destino: self.id, logico: false, modo: 0, vector: valor as u8, por_nivel: false },
                atajo: 1,
            }),
            0x80 | 0xF0 | 0x320..=0x370 | 0x380 | 0x3E0 if valor >> 32 == 0 => Some(self.escribir(desplazamiento, valor as u32, ahora)),
            0xB0 | 0x280 if valor == 0 => Some(self.escribir(desplazamiento, 0, ahora)),
            _ => None,
        }
    }

    /// Resumen para el volcado.
    pub fn resumen(&self) -> alloc::string::String {
        alloc::format!(
            "apic {} base {:#x} svr {:#x} tpr {:#x} ppr {:#x} irr {:08x?} isr {:08x?} lvt {:x?} cuenta {} divisor {:#x} plazo_tsc {:#x}",
            self.id,
            self.base,
            self.svr,
            self.tpr,
            self.ppr(),
            self.irr.0,
            self.isr.0,
            self.lvt,
            self.cuenta_inicial,
            self.divisor,
            self.plazo_tsc
        )
    }
}
