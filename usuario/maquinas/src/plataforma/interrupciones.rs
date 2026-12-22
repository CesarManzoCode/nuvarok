//! El tejido de interrupciones de la PC virtual: los APIC locales, el IOAPIC
//! y el PIC bajo un candado, las líneas que les llegan y el despertar de los
//! procesadores virtuales.
//!
//! El núcleo no lleva ningún controlador: el hilo de cada procesador virtual
//! pregunta aquí qué vector inyectar justo antes de entrar. Quien levanta una
//! interrupción desde otro hilo marca el aviso del destino y, si está en el
//! invitado, lo expulsa; así ninguna se pierde.
//!
//! Orden de candados: el de un aparato puede estar tomado al entrar aquí; este
//! nunca llama a un aparato.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use biblioteca as nv;
use nv::ProcesadorVirtual;
use nv::interfaz::virtualizacion::interrupcion;
use nv::sinc::{Condvar, GuardaMutex, Mutex};

use super::apic::{Apic, BASE_BSP, BASE_HABILITADO, BASE_X2APIC, Entrega, Pedido};
use super::ioapic::{IoApic, PATILLAS, Salientes};
use super::mapa;
use super::pic::Pic;
use super::reloj::{Reloj, Temporizado};
use crate::interfaz::{Linea, Mensajes};

/// Por dónde entra una línea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fuente {
    pic: Option<u8>,
    patilla: u8,
    /// La apaga el reemplazo heredado del HPET (PIT en la IRQ 0, RTC en la 8).
    sustituible: bool,
}

impl Fuente {
    /// Una IRQ heredada: al PIC y al IOAPIC.
    pub fn isa(irq: u8) -> Fuente {
        Fuente { pic: (irq < 16).then_some(irq), patilla: mapa::gsi_de_irq(irq), sustituible: false }
    }

    /// Una patilla del IOAPIC; las menores de 16 son también la IRQ del PIC.
    pub fn gsi(gsi: u32) -> Fuente {
        match gsi {
            2 => Fuente::isa(0),
            0..=15 => Fuente::isa(gsi as u8),
            _ => Fuente { pic: None, patilla: gsi.min(255) as u8, sustituible: false },
        }
    }

    /// Solo la patilla del IOAPIC, sin el PIC (rutas del HPET).
    pub fn patilla(patilla: u8) -> Fuente {
        Fuente { pic: None, patilla, sustituible: false }
    }

    /// La misma fuente, que el HPET puede reemplazar.
    pub fn sustituible(mut self) -> Fuente {
        self.sustituible = true;
        self
    }
}

#[derive(Default)]
struct Cpu {
    procesador: Option<Arc<ProcesadorVirtual>>,
    corriendo: bool,
    /// Llegó algo desde que el hilo preparó la entrada.
    aviso: bool,
    init: bool,
    sipi: Option<u8>,
    nmi: bool,
}

struct Estado {
    apics: Vec<Apic>,
    cpus: Vec<Cpu>,
    ioapic: IoApic,
    pic: Pic,
    pic_pedia: bool,
    /// Cuántas fuentes afirman cada línea (suma lógica cableada).
    en_pic: [u32; 16],
    en_patilla: [u32; PATILLAS],
    hpet_reemplaza: bool,
}

/// Qué despertó a un procesador virtual que esperaba arrancar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Senal {
    Init,
    Sipi(u8),
}

pub struct Interrupciones {
    estado: Mutex<Estado>,
    avisos: Vec<Condvar>,
    /// Los procesadores deben salir (apagado, reinicio o fallo).
    pub salir: AtomicBool,
    pub pausa: AtomicBool,
    /// Cambia cuando se pide un volcado de los procesadores virtuales.
    pub volcado: AtomicU32,
    /// Cambia en cada RESET: invalida lo que las líneas creían afirmar.
    generacion: AtomicU32,
    reloj: Arc<Reloj>,
}

fn estado_inicial(procesadores: u32) -> Estado {
    let mut apics: Vec<Apic> = (0..procesadores).map(Apic::nuevo).collect();
    if let Some(bsp) = apics.first_mut() {
        bsp.como_firmware();
    }
    Estado {
        apics,
        cpus: (0..procesadores).map(|_| Cpu::default()).collect(),
        ioapic: IoApic::nuevo(procesadores),
        pic: Pic::nuevo(),
        pic_pedia: false,
        en_pic: [0; 16],
        en_patilla: [0; PATILLAS],
        hpet_reemplaza: false,
    }
}

impl Interrupciones {
    pub fn nuevo(procesadores: u32, reloj: Arc<Reloj>) -> Interrupciones {
        Interrupciones {
            estado: Mutex::new(estado_inicial(procesadores)),
            avisos: (0..procesadores).map(|_| Condvar::new()).collect(),
            salir: AtomicBool::new(false),
            pausa: AtomicBool::new(false),
            volcado: AtomicU32::new(0),
            generacion: AtomicU32::new(1),
            reloj,
        }
    }

    pub fn procesadores(&self) -> u32 {
        self.avisos.len() as u32
    }

    /// RESET de la placa (sin procesadores registrados).
    pub fn reiniciar(&self) {
        let mut e = self.estado.tomar();
        self.generacion.fetch_add(1, Ordering::SeqCst);
        *e = estado_inicial(self.procesadores());
    }

    // --- Despertar ---------------------------------------------------------------

    fn despertar(&self, e: &mut Estado, cpu: usize) {
        let c = &mut e.cpus[cpu];
        c.aviso = true;
        if c.corriendo
            && let Some(p) = &c.procesador
        {
            // Si falla, el procesador virtual ya no existe: no hay a quién sacar.
            let _ = p.interrumpir(interrupcion::EXPULSAR as u32);
        }
        self.avisos[cpu].avisar_todos();
    }

    /// Saca a todos (para que vean `salir` o `pausa`).
    pub fn despertar_todos(&self) {
        let mut e = self.estado.tomar();
        for cpu in 0..e.cpus.len() {
            self.despertar(&mut e, cpu);
        }
    }

    fn mirar_pic(&self, e: &mut Estado) {
        let pide = e.pic.hay();
        if pide && !e.pic_pedia {
            self.despertar(e, 0);
        }
        e.pic_pedia = pide;
    }

    // --- Entrega -------------------------------------------------------------------

    fn entregar_a(&self, e: &mut Estado, cpu: usize, m: &Entrega) {
        match m.modo {
            0 | 1 => {
                if !e.apics[cpu].aceptar(m.vector, m.por_nivel) {
                    return;
                }
            }
            4 => e.cpus[cpu].nmi = true,
            5 => {
                e.apics[cpu].iniciar();
                let c = &mut e.cpus[cpu];
                c.init = true;
                c.sipi = None;
                c.nmi = false;
            }
            6 => e.cpus[cpu].sipi = Some(m.vector),
            // SMI no hay a quién; ExtINT llega por el PIC.
            _ => return,
        }
        self.despertar(e, cpu);
    }

    fn entregar(&self, e: &mut Estado, m: &Entrega) {
        let destinos = e.apics.iter().enumerate().filter(|(_, a)| a.es_destino(m.destino, m.logico));
        if m.modo == 1 {
            if let Some((cpu, _)) = destinos.min_by_key(|(_, a)| a.prioridad()) {
                self.entregar_a(e, cpu, m);
            }
            return;
        }
        let elegidos: Vec<usize> = destinos.map(|(i, _)| i).collect();
        for cpu in elegidos {
            self.entregar_a(e, cpu, m);
        }
    }

    fn repartir(&self, e: &mut Estado, salientes: &Salientes) {
        for m in salientes {
            self.entregar(e, m);
        }
    }

    fn atender_pedido(&self, e: &mut Estado, cpu: usize, pedido: Pedido) {
        match pedido {
            Pedido::Nada => {}
            Pedido::Ipi { entrega, atajo } => match atajo {
                0 => self.entregar(e, &entrega),
                1 => self.entregar_a(e, cpu, &entrega),
                _ => {
                    for otra in 0..e.cpus.len() {
                        if atajo == 2 || otra != cpu {
                            self.entregar_a(e, otra, &entrega);
                        }
                    }
                }
            },
            Pedido::FinDeNivel(vector) => {
                let mut s = Salientes::new();
                e.ioapic.fin(vector, &mut s);
                self.repartir(e, &s);
            }
            Pedido::Temporizador => self.reloj.avisar(),
            Pedido::Cableado => {
                e.pic_pedia = false;
                self.mirar_pic(e);
            }
        }
    }

    // --- APIC local --------------------------------------------------------------

    /// Lectura de MMIO del APIC de `cpu` (todos unos en modo x2APIC o apagado).
    pub fn leer_apic(&self, cpu: usize, desplazamiento: u64) -> u32 {
        let ahora = self.reloj.ahora();
        let mut e = self.estado.tomar();
        let a = &mut e.apics[cpu];
        if !a.habilitado() || a.x2apic() {
            return u32::MAX;
        }
        a.leer((desplazamiento & 0xFF0) as u32, ahora)
    }

    pub fn escribir_apic(&self, cpu: usize, desplazamiento: u64, valor: u32) {
        let ahora = self.reloj.ahora();
        let mut e = self.estado.tomar();
        let a = &mut e.apics[cpu];
        if !a.habilitado() || a.x2apic() || desplazamiento & 0xF != 0 {
            return;
        }
        let pedido = a.escribir((desplazamiento & 0xFF0) as u32, valor, ahora);
        self.atender_pedido(&mut e, cpu, pedido);
    }

    /// MSR de x2APIC (`None` = #GP).
    pub fn leer_apic_msr(&self, cpu: usize, msr: u32) -> Option<u64> {
        let ahora = self.reloj.ahora();
        self.estado.tomar().apics[cpu].leer_msr(msr, ahora)
    }

    pub fn escribir_apic_msr(&self, cpu: usize, msr: u32, valor: u64) -> Option<()> {
        let ahora = self.reloj.ahora();
        let mut e = self.estado.tomar();
        let pedido = e.apics[cpu].escribir_msr(msr, valor, ahora)?;
        self.atender_pedido(&mut e, cpu, pedido);
        Some(())
    }

    pub fn base_apic(&self, cpu: usize) -> u64 {
        self.estado.tomar().apics[cpu].base
    }

    /// `IA32_APIC_BASE`. La base no se mueve; `None` = #GP.
    pub fn fijar_base_apic(&self, cpu: usize, valor: u64, con_x2apic: bool) -> Option<()> {
        let mut e = self.estado.tomar();
        let actual = e.apics[cpu].base;
        let validos = BASE_BSP | BASE_HABILITADO | if con_x2apic { BASE_X2APIC } else { 0 };
        let apagado = valor & BASE_HABILITADO == 0;
        if valor & !validos != mapa::APIC_LOCAL
            || (valor & BASE_X2APIC != 0 && apagado)
            // De x2APIC solo se sale apagando.
            || (actual & BASE_X2APIC != 0 && valor & BASE_X2APIC == 0 && !apagado)
        {
            return None;
        }
        e.apics[cpu].base = (valor & !BASE_BSP) | (actual & BASE_BSP);
        e.pic_pedia = false;
        self.mirar_pic(&mut e);
        Some(())
    }

    pub fn plazo_tsc(&self, cpu: usize) -> u64 {
        self.estado.tomar().apics[cpu].plazo_tsc()
    }

    pub fn fijar_plazo_tsc(&self, cpu: usize, plazo: u64, tsc: u64, hz: u64) {
        let ahora = self.reloj.ahora();
        self.estado.tomar().apics[cpu].fijar_plazo_tsc(plazo, ahora, tsc, hz);
        self.reloj.avisar();
    }

    /// El TPR visto como CR8 (4 bits).
    pub fn cr8(&self, cpu: usize) -> u64 {
        u64::from(self.estado.tomar().apics[cpu].tpr >> 4)
    }

    pub fn fijar_cr8(&self, cpu: usize, valor: u64) {
        self.estado.tomar().apics[cpu].tpr = ((valor & 0xF) as u8) << 4;
    }

    // --- IOAPIC y PIC ------------------------------------------------------------

    pub fn leer_ioapic(&self, desplazamiento: u64) -> u32 {
        self.estado.tomar().ioapic.leer(desplazamiento)
    }

    pub fn escribir_ioapic(&self, desplazamiento: u64, valor: u32) {
        let mut e = self.estado.tomar();
        let mut s = Salientes::new();
        e.ioapic.escribir(desplazamiento, valor, &mut s);
        self.repartir(&mut e, &s);
    }

    pub fn leer_pic(&self, puerto: u16) -> u8 {
        let mut e = self.estado.tomar();
        let v = e.pic.leer(puerto);
        self.mirar_pic(&mut e);
        v
    }

    pub fn escribir_pic(&self, puerto: u16, valor: u8) {
        let mut e = self.estado.tomar();
        e.pic.escribir(puerto, valor);
        self.mirar_pic(&mut e);
    }

    // --- Líneas y mensajes ---------------------------------------------------------

    fn aplicar(&self, e: &mut Estado, fuente: Fuente) {
        let apagada = fuente.sustituible && e.hpet_reemplaza;
        if let Some(irq) = fuente.pic {
            let nivel = e.en_pic[usize::from(irq)] > 0 && !apagada;
            e.pic.linea(irq, nivel);
            self.mirar_pic(e);
        }
        let patilla = usize::from(fuente.patilla);
        if patilla < PATILLAS {
            let nivel = e.en_patilla[patilla] > 0 && !apagada;
            let mut s = Salientes::new();
            e.ioapic.patilla(patilla, nivel, &mut s);
            self.repartir(e, &s);
        }
    }

    fn contar(e: &mut Estado, fuente: Fuente, afirma: bool) {
        let paso = |n: &mut u32| {
            *n = if afirma { n.saturating_add(1) } else { n.saturating_sub(1) };
        };
        if let Some(irq) = fuente.pic {
            paso(&mut e.en_pic[usize::from(irq)]);
        }
        if usize::from(fuente.patilla) < PATILLAS {
            paso(&mut e.en_patilla[usize::from(fuente.patilla)]);
        }
    }

    /// Una fuente empieza o deja de afirmar su línea. `memoria` guarda lo que
    /// afirmaba (generación en los bits altos, nivel en el 0).
    pub fn nivel(&self, fuente: Fuente, memoria: &AtomicU32, alto: bool) {
        let mut e = self.estado.tomar();
        let generacion = self.generacion.load(Ordering::SeqCst) << 1;
        let antes = memoria.swap(generacion | u32::from(alto), Ordering::SeqCst);
        let antes = antes & !1 == generacion && antes & 1 != 0;
        if antes == alto {
            return;
        }
        Self::contar(&mut e, fuente, alto);
        self.aplicar(&mut e, fuente);
    }

    /// Un flanco (subida y bajada) de una fuente por flanco.
    pub fn pulso(&self, fuente: Fuente) {
        let mut e = self.estado.tomar();
        Self::contar(&mut e, fuente, true);
        self.aplicar(&mut e, fuente);
        Self::contar(&mut e, fuente, false);
        self.aplicar(&mut e, fuente);
    }

    pub fn fijar_reemplazo_hpet(&self, reemplaza: bool) {
        let mut e = self.estado.tomar();
        if e.hpet_reemplaza == reemplaza {
            return;
        }
        e.hpet_reemplaza = reemplaza;
        for irq in [0, 8] {
            self.aplicar(&mut e, Fuente::isa(irq).sustituible());
        }
    }

    /// Entrega un MSI: dirección `0xFEEddxxx` y dato con vector y modo.
    pub fn mensaje(&self, direccion: u64, dato: u32) {
        if direccion & !0xF_FFFF != mapa::APIC_LOCAL {
            return;
        }
        let m = Entrega {
            destino: ((direccion >> 12) & 0xFF) as u32,
            logico: direccion & 4 != 0,
            modo: ((dato >> 8) & 7) as u8,
            vector: dato as u8,
            por_nivel: dato & (1 << 15) != 0,
        };
        let mut e = self.estado.tomar();
        self.entregar(&mut e, &m);
    }

    // --- Lado del procesador virtual -----------------------------------------------

    pub fn registrar(&self, cpu: usize, procesador: Arc<ProcesadorVirtual>) {
        self.estado.tomar().cpus[cpu].procesador = Some(procesador);
    }

    pub fn quitar(&self, cpu: usize) {
        let viejo = {
            let mut e = self.estado.tomar();
            e.cpus[cpu].corriendo = false;
            e.cpus[cpu].procesador.take()
        };
        drop(viejo);
    }

    /// Empieza a preparar una entrada: lo que llegue desde ahora la repite.
    pub fn preparar(&self, cpu: usize) {
        self.estado.tomar().cpus[cpu].aviso = false;
    }

    /// Va a correr el invitado. `false` si llegó algo y hay que repetir.
    pub fn entrar(&self, cpu: usize) -> bool {
        let mut e = self.estado.tomar();
        if e.cpus[cpu].aviso || self.salir.load(Ordering::SeqCst) || self.pausa.load(Ordering::SeqCst) {
            return false;
        }
        e.cpus[cpu].corriendo = true;
        true
    }

    pub fn salio(&self, cpu: usize) {
        self.estado.tomar().cpus[cpu].corriendo = false;
    }

    fn por_pic(e: &Estado, cpu: usize) -> bool {
        cpu == 0 && e.pic.hay() && e.apics[0].acepta_pic()
    }

    fn hay(e: &Estado, cpu: usize) -> bool {
        e.apics[cpu].entregable().is_some() || Self::por_pic(e, cpu)
    }

    pub fn hay_interrupcion(&self, cpu: usize) -> bool {
        Self::hay(&self.estado.tomar(), cpu)
    }

    /// El ciclo INTA: el vector que el procesador toma ahora.
    pub fn reconocer(&self, cpu: usize) -> Option<u8> {
        let mut e = self.estado.tomar();
        if let Some(v) = e.apics[cpu].entregable() {
            e.apics[cpu].reconocer(v);
            return Some(v);
        }
        if Self::por_pic(&e, cpu) {
            let v = e.pic.reconocer();
            e.pic_pedia = e.pic.hay();
            return Some(v);
        }
        None
    }

    pub fn detenida_por_tpr(&self, cpu: usize) -> bool {
        self.estado.tomar().apics[cpu].detenida_por_tpr()
    }

    pub fn tomar_nmi(&self, cpu: usize) -> bool {
        core::mem::take(&mut self.estado.tomar().cpus[cpu].nmi)
    }

    /// INIT y SIPI pendientes, en ese orden.
    pub fn tomar_senal(&self, cpu: usize) -> Option<Senal> {
        let mut e = self.estado.tomar();
        let c = &mut e.cpus[cpu];
        if core::mem::take(&mut c.init) {
            return Some(Senal::Init);
        }
        c.sipi.take().map(Senal::Sipi)
    }

    fn esperar(&self, cpu: usize, visto: u32, despierta: impl Fn(&Estado) -> bool) {
        let mut e: GuardaMutex<'_, Estado> = self.estado.tomar();
        while !(self.salir.load(Ordering::SeqCst)
            || self.pausa.load(Ordering::SeqCst)
            || self.volcado.load(Ordering::SeqCst) != visto
            || despierta(&e))
        {
            e = self.avisos[cpu].esperar(e);
        }
    }

    /// Un procesador detenido esperando su SIPI.
    /// `visto` es la cuenta de volcados ya atendida.
    pub fn esperar_arranque(&self, cpu: usize, visto: u32) {
        self.esperar(cpu, visto, |e| e.cpus[cpu].init || e.cpus[cpu].sipi.is_some());
    }

    /// `hlt`: hasta una interrupción (si IF = 1), una NMI o un INIT.
    pub fn esperar_interrupcion(&self, cpu: usize, con_if: bool, visto: u32) {
        self.esperar(cpu, visto, |e| e.cpus[cpu].init || e.cpus[cpu].nmi || (con_if && Self::hay(e, cpu)));
    }

    /// Hay algo que saca de `hlt`.
    pub fn despierta_de_hlt(&self, cpu: usize, con_if: bool) -> bool {
        let e = self.estado.tomar();
        e.cpus[cpu].init || e.cpus[cpu].nmi || (con_if && Self::hay(&e, cpu))
    }

    /// Los controladores, para el volcado.
    pub fn resumen(&self) -> String {
        let e = self.estado.tomar();
        let mut t = String::new();
        for a in &e.apics {
            t.push_str(&a.resumen());
            t.push('\n');
        }
        t.push_str(&format!("{}\n{}\n", e.ioapic.resumen(), e.pic.resumen()));
        t
    }
}

impl Temporizado for Interrupciones {
    fn proximo(&self) -> Option<i64> {
        self.estado.tomar().apics.iter().filter_map(|a| a.proximo()).min()
    }

    fn vencer(&self, ahora: i64) {
        let mut e = self.estado.tomar();
        for cpu in 0..e.apics.len() {
            if e.apics[cpu].vencer(ahora) {
                self.despertar(&mut e, cpu);
            }
        }
    }
}

impl Mensajes for Interrupciones {
    fn enviar(&self, direccion: u64, dato: u32) {
        self.mensaje(direccion, dato);
    }
}

/// Una línea de un aparato: varias sobre la misma patilla se suman (cableadas
/// en O).
pub struct LineaVirtual {
    tejido: Arc<Interrupciones>,
    fuente: Fuente,
    afirmaba: AtomicU32,
}

impl LineaVirtual {
    pub fn nueva(tejido: Arc<Interrupciones>, fuente: Fuente) -> LineaVirtual {
        LineaVirtual { tejido, fuente, afirmaba: AtomicU32::new(0) }
    }

    pub fn pulso(&self) {
        self.tejido.pulso(self.fuente);
    }
}

impl Linea for LineaVirtual {
    fn nivel(&self, alto: bool) {
        self.tejido.nivel(self.fuente, &self.afirmaba, alto);
    }
}
