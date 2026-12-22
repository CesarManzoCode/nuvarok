//! El monitor: arma la PC virtual, corre un hilo por procesador virtual y uno
//! de temporizadores, y lleva la vida de la máquina (arranque, pausa,
//! reinicio, apagado y fallos).

mod cpuid;
mod decodificador;
mod emulacion;
mod msr;
mod paginacion;
mod procesador;
mod volcado;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca as nv;
use nv::hilo::{self, HiloUnido};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{self, Duracion};
use nv::{Error, MaquinaVirtual, Recurso};

use crate::interfaz::{AparatoVirtual, Bus, EspacioBus, Linea, MemoriaInvitado, Mensajes};
use crate::plataforma::acpi::Descripcion;
use crate::plataforma::bus::{BusVirtual, Isa, agregar_isa};
use crate::plataforma::carga::{self, Arranque, Partida};
use crate::plataforma::hpet::Hpet;
use crate::plataforma::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use crate::plataforma::mapa;
use crate::plataforma::memoria::Ram;
use crate::plataforma::pit::Pit;
use crate::plataforma::pm::{BloquePm, Pm};
use crate::plataforma::ps2::Ps2;
use crate::plataforma::reloj::{Reloj, Temporizado};
use crate::plataforma::rtc::Rtc;
use crate::plataforma::serie::Serie;
use crate::plataforma::sistema::{Mandos, Sistema};

/// Más procesadores virtuales por máquina (identificadores xAPIC de 8 bits).
pub const PROCESADORES_MAXIMOS: u32 = 254;

/// Lo que define una máquina.
pub struct Configuracion {
    /// Recurso que permite `TipoRecurso::Virtualizacion`.
    pub recurso: Recurso,
    /// Bytes de memoria (múltiplo de 4 KiB, al menos 2 MiB).
    pub memoria: u64,
    pub procesadores: u32,
    pub arranque: Arranque,
    /// Un triple fallo reinicia la máquina, como en una PC; si no, la detiene
    /// con su volcado.
    pub reiniciar_ante_triple_fallo: bool,
}

/// En qué está la máquina.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Estado {
    Creada,
    Corriendo,
    Pausada,
    /// El invitado la apagó.
    Apagada,
    /// La detuvo el anfitrión.
    Detenida,
    /// El invitado hizo algo que no se puede atender: el volcado completo.
    Fallo(String),
}

impl Estado {
    /// Ya no va a correr más.
    pub fn final_(&self) -> bool {
        matches!(self, Estado::Apagada | Estado::Detenida | Estado::Fallo(_))
    }
}

#[derive(Debug)]
pub struct ErrorMaquina {
    pub causa: String,
    /// El error del núcleo, si vino de una llamada.
    pub error: Option<Error>,
}

impl ErrorMaquina {
    fn texto(causa: impl Into<String>) -> ErrorMaquina {
        ErrorMaquina { causa: causa.into(), error: None }
    }

    fn nucleo(que: &str, error: Error) -> ErrorMaquina {
        ErrorMaquina { causa: String::from(que), error: Some(error) }
    }
}

impl fmt::Display for ErrorMaquina {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.error {
            Some(e) => write!(f, "{}: {:?} ({})", self.causa, e, e.nombre()),
            None => f.write_str(&self.causa),
        }
    }
}

/// Salidas y sucesos desde que se creó la máquina.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contadores {
    pub salidas: u64,
    pub cpuid: u64,
    pub hlt: u64,
    pub msr: u64,
    pub msr_desconocidos: u64,
    pub puertos: u64,
    pub mmio: u64,
    pub ventanas: u64,
    pub reinicios: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum Cuenta {
    Salidas,
    Cpuid,
    Hlt,
    Msr,
    MsrDesconocidos,
    Puertos,
    Mmio,
    Ventanas,
    Reinicios,
}

const CUENTAS: usize = 9;

#[derive(Clone, Debug)]
enum Pedido {
    Reinicio,
    Apagado,
    Detener,
    Fallo(String),
}

struct Situacion {
    estado: Estado,
    pedido: Option<Pedido>,
    /// Hilos de procesador vivos y, de ellos, los detenidos por la pausa.
    vivos: u32,
    aparcados: u32,
    volcados: Vec<String>,
}

/// La vida de la máquina, compartida con los aparatos que la reinician o
/// apagan.
pub(crate) struct Control {
    situacion: Mutex<Situacion>,
    cambio: Condvar,
    tejido: Arc<Interrupciones>,
}

impl Control {
    fn pedir(&self, pedido: Pedido) {
        let mut s = self.situacion.tomar();
        // Un reinicio cede ante lo que termina la máquina.
        if matches!(s.pedido, None | Some(Pedido::Reinicio)) {
            s.pedido = Some(pedido);
        }
        self.tejido.salir.store(true, Ordering::SeqCst);
        self.cambio.avisar_todos();
        drop(s);
        self.tejido.despertar_todos();
    }

    pub(crate) fn pedir_reinicio_de_placa(&self) {
        self.pedir(Pedido::Reinicio);
    }

    pub(crate) fn anotar_volcado(&self, v: String) {
        self.situacion.tomar().volcados.push(v);
        self.cambio.avisar_todos();
    }

    /// Un procesador se detiene mientras dure la pausa.
    pub(crate) fn aparcar(&self) {
        let mut s = self.situacion.tomar();
        s.aparcados += 1;
        self.cambio.avisar_todos();
        while self.tejido.pausa.load(Ordering::SeqCst) && !self.tejido.salir.load(Ordering::SeqCst) {
            s = self.cambio.esperar(s);
        }
        s.aparcados -= 1;
    }
}

impl Mandos for Control {
    fn pedir_reinicio(&self) {
        self.pedir(Pedido::Reinicio);
    }

    fn pedir_apagado(&self) {
        self.pedir(Pedido::Apagado);
    }
}

/// Los registros del PIC como aparato de puertos.
struct PuertosPic(Arc<Interrupciones>);

impl Isa for PuertosPic {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        self.0.leer_pic(puerto)
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        self.0.escribir_pic(puerto, valor);
    }
}

struct MmioIoApic(Arc<Interrupciones>);

impl AparatoVirtual for MmioIoApic {
    fn nombre(&self) -> &str {
        "ioapic"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        let v = self.0.leer_ioapic(desplazamiento & !3).to_le_bytes();
        for (i, b) in datos.iter_mut().enumerate() {
            *b = v.get((desplazamiento & 3) as usize + i).copied().unwrap_or(0);
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        // Los registros se escriben de a 32 bits.
        if desplazamiento % 4 == 0 && datos.len() >= 4 {
            self.0.escribir_ioapic(desplazamiento, u32::from_le_bytes([datos[0], datos[1], datos[2], datos[3]]));
        }
    }
}

/// Todo lo que comparten los hilos de una máquina.
pub(crate) struct Placa {
    pub maquina: MaquinaVirtual,
    pub ram: Arc<Ram>,
    pub bus: Arc<BusVirtual>,
    pub tejido: Arc<Interrupciones>,
    reloj: Arc<Reloj>,
    pub control: Arc<Control>,
    pit: Arc<Pit>,
    rtc: Arc<Rtc>,
    hpet: Arc<Hpet>,
    pm: Arc<Pm>,
    ps2: Arc<Ps2>,
    serie: Arc<Serie>,
    sistema: Arc<Sistema>,
    arranque: Arranque,
    pub reiniciar_ante_triple_fallo: bool,
    pub tsc_hz: u64,
    pub xcr0: u64,
    /// Lo que se suma al TSC del anfitrión para el del invitado.
    pub desfase_tsc: AtomicU64,
    cuentas: [AtomicU64; CUENTAS],
}

impl Placa {
    pub(crate) fn contar(&self, c: Cuenta) {
        self.cuentas[c as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// Lectura física del invitado: memoria, APIC local o el bus.
    pub(crate) fn fisica_leer(&self, cpu: usize, direccion: u64, datos: &mut [u8]) {
        if self.ram.contiene(direccion) && MemoriaInvitado::leer(&*self.ram, direccion, datos).is_ok() {
            return;
        }
        if direccion & !0xFFF == mapa::APIC_LOCAL {
            let v = self.tejido.leer_apic(cpu, direccion & 0xFF0).to_le_bytes();
            for (i, b) in datos.iter_mut().enumerate() {
                *b = v.get((direccion & 0xF) as usize + i).copied().unwrap_or(0);
            }
        } else if datos.len().is_power_of_two() {
            self.bus.leer(EspacioBus::Mmio, direccion, datos);
        } else {
            for (i, b) in datos.iter_mut().enumerate() {
                self.bus.leer(EspacioBus::Mmio, direccion + i as u64, core::slice::from_mut(b));
            }
        }
    }

    pub(crate) fn fisica_escribir(&self, cpu: usize, direccion: u64, datos: &[u8]) {
        if self.ram.contiene(direccion) && MemoriaInvitado::escribir(&*self.ram, direccion, datos).is_ok() {
            return;
        }
        if direccion & !0xFFF == mapa::APIC_LOCAL {
            // El APIC solo admite escrituras de 32 bits alineadas.
            if let Ok(v) = <[u8; 4]>::try_from(datos) {
                self.tejido.escribir_apic(cpu, direccion & 0xFFF, u32::from_le_bytes(v));
            }
        } else if datos.len().is_power_of_two() {
            self.bus.escribir(EspacioBus::Mmio, direccion, datos);
        } else {
            for (i, b) in datos.iter().enumerate() {
                self.bus.escribir(EspacioBus::Mmio, direccion + i as u64, core::slice::from_ref(b));
            }
        }
    }

    pub(crate) fn puerto_leer(&self, puerto: u16, tamano: u8) -> u32 {
        let mut b = [0u8; 4];
        let n = usize::from(tamano.min(4));
        if puerto == mapa::CONTROL_REINICIO && n == 1 {
            b[0] = self.sistema.leer_reinicio();
        } else {
            self.bus.leer(EspacioBus::Puertos, u64::from(puerto), &mut b[..n]);
        }
        u32::from_le_bytes(b)
    }

    pub(crate) fn puerto_escribir(&self, puerto: u16, tamano: u8, valor: u32) {
        let b = valor.to_le_bytes();
        let n = usize::from(tamano.min(4));
        // El byte de 0xCF9 es del control de reinicio, dentro del rango que
        // PCI usa de a 32 bits.
        if puerto == mapa::CONTROL_REINICIO && n == 1 {
            self.sistema.escribir_reinicio(b[0]);
        } else {
            self.bus.escribir(EspacioBus::Puertos, u64::from(puerto), &b[..n]);
        }
    }

    fn descripcion(&self) -> Descripcion {
        let ecam = self.bus.hay(EspacioBus::Mmio, mapa::ECAM_BASE);
        Descripcion {
            procesadores: self.tejido.procesadores(),
            pci: ecam || self.bus.hay(EspacioBus::Puertos, mapa::PCI_CONFIGURACION),
            ecam,
        }
    }

    fn cargar(&self) -> Result<Partida, String> {
        self.desfase_tsc.store(0u64.wrapping_sub(msr::tsc()), Ordering::SeqCst);
        carga::cargar(&self.ram, &self.arranque, &self.descripcion())
    }

    /// Los controladores de interrupciones y lo que no se atendió.
    pub(crate) fn resumen(&self) -> String {
        format!(
            "{}último POST {:#04x}, accesos sin aparato {}\n",
            self.tejido.resumen(),
            self.sistema.post(),
            self.bus.accesos_sin_aparato()
        )
    }
}

/// El hilo de un procesador virtual.
fn procesador_virtual(placa: &Placa, id: usize, partida: Partida) {
    let fallo = procesador::Vcpu::crear(placa, id, partida).and_then(|mut v| v.correr());
    placa.tejido.quitar(id);
    if let Err(e) = fallo {
        placa.control.pedir(Pedido::Fallo(e));
    }
    let mut s = placa.control.situacion.tomar();
    s.vivos -= 1;
    placa.control.cambio.avisar_todos();
}

/// Arranca los procesadores, espera un pedido, los recoge y lo cumple.
fn supervisar(placa: &Arc<Placa>, mut partida: Partida) {
    let control = &placa.control;
    let fin = loop {
        let mut hilos = Vec::new();
        for id in 0..placa.tejido.procesadores() as usize {
            let p = placa.clone();
            control.situacion.tomar().vivos += 1;
            match hilo::lanzar("procesador-virtual", move || {
                procesador_virtual(&p, id, partida);
                0
            }) {
                Ok(h) => hilos.push(h),
                Err(e) => {
                    control.situacion.tomar().vivos -= 1;
                    control.pedir(Pedido::Fallo(format!("no se pudo crear el hilo del procesador {}: {}", id, e.nombre())));
                    break;
                }
            }
        }
        {
            let mut s = control.situacion.tomar();
            while s.pedido.is_none() {
                s = control.cambio.esperar(s);
            }
        }
        for h in hilos {
            if let Err(e) = h.unir() {
                nv::println!("maquinas: no se pudo unir un procesador virtual: {}", e.nombre());
            }
        }
        let mut s = control.situacion.tomar();
        match s.pedido.take() {
            Some(Pedido::Reinicio) => {}
            Some(Pedido::Apagado) => break Estado::Apagada,
            Some(Pedido::Detener) | None => break Estado::Detenida,
            Some(Pedido::Fallo(t)) => break Estado::Fallo(t),
        }
        // RESET de la placa y la imagen de nuevo.
        placa.bus.reiniciar_aparatos();
        placa.tejido.reiniciar();
        placa.contar(Cuenta::Reinicios);
        match placa.cargar() {
            Ok(p) => partida = p,
            Err(e) => break Estado::Fallo(e),
        }
        // Un pedido que llegó durante el reinicio se cumple en la vuelta
        // siguiente, que no llega a correr.
        placa.tejido.salir.store(s.pedido.is_some(), Ordering::SeqCst);
        drop(s);
        placa.reloj.avisar();
    };
    control.situacion.tomar().estado = fin;
    control.cambio.avisar_todos();
    placa.reloj.terminar();
}

/// Una máquina virtual completa.
pub struct Maquina {
    placa: Arc<Placa>,
    hilos: Mutex<Vec<HiloUnido>>,
}

impl Maquina {
    /// Arma la máquina (memoria y aparatos de la placa). La imagen se carga al
    /// correr, con los aparatos que se hayan agregado al bus.
    pub fn nueva(configuracion: Configuracion) -> Result<Maquina, ErrorMaquina> {
        let c = configuracion;
        if c.procesadores == 0 || c.procesadores > PROCESADORES_MAXIMOS {
            return Err(ErrorMaquina::texto(format!("son {} procesadores y admite de 1 a {}", c.procesadores, PROCESADORES_MAXIMOS)));
        }
        let maquina = c.recurso.crear_maquina().map_err(|e| ErrorMaquina::nucleo("MaquinaCrear", e))?;
        let ram = Arc::new(Ram::nueva(c.memoria, &maquina).map_err(|(que, e)| ErrorMaquina::nucleo(que, e))?);
        let reloj = Arc::new(Reloj::nuevo());
        let tejido = Arc::new(Interrupciones::nuevo(c.procesadores, reloj.clone()));
        let control = Arc::new(Control {
            situacion: Mutex::new(Situacion { estado: Estado::Creada, pedido: None, vivos: 0, aparcados: 0, volcados: Vec::new() }),
            cambio: Condvar::new(),
            tejido: tejido.clone(),
        });
        let bus = Arc::new(BusVirtual::default());
        let pit = Arc::new(Pit::nuevo(reloj.clone(), tejido.clone()));
        let rtc = Arc::new(Rtc::nuevo(reloj.clone(), tejido.clone()));
        let hpet = Arc::new(Hpet::nuevo(reloj.clone(), tejido.clone()));
        let pm = Arc::new(Pm::nuevo(reloj.clone(), tejido.clone()));
        let ps2 = Arc::new(Ps2::nuevo(tejido.clone()));
        let serie = Arc::new(Serie::nueva(tejido.clone(), 4));
        let sistema = Arc::new(Sistema::default());
        let mandos: Arc<dyn Mandos> = control.clone();
        pm.conectar(mandos.clone());
        ps2.conectar(mandos.clone());
        sistema.conectar(mandos);

        let pic = Arc::new(PuertosPic(tejido.clone()));
        let mut bien = agregar_isa(&bus, "pic", 0x20, 2, &pic)
            & agregar_isa(&bus, "pic", 0xA0, 2, &pic)
            & agregar_isa(&bus, "elcr", 0x4D0, 2, &pic)
            & agregar_isa(&bus, "pit", 0x40, 4, &pit)
            & agregar_isa(&bus, "puerto-61", 0x61, 1, &pit)
            & agregar_isa(&bus, "8042", 0x60, 1, &ps2)
            & agregar_isa(&bus, "8042", 0x64, 1, &ps2)
            & agregar_isa(&bus, "rtc", 0x70, 2, &rtc)
            & agregar_isa(&bus, "serie", 0x3F8, 8, &serie)
            & agregar_isa(&bus, "post", 0x80, 1, &sistema)
            & agregar_isa(&bus, "control-a", 0x92, 1, &sistema);
        for (base, largo) in [(mapa::PM1_EVENTOS, 4), (mapa::PM1_CONTROL, 2), (mapa::PM_TEMPORIZADOR, 4)] {
            bien &= bus.agregar(EspacioBus::Puertos, u64::from(base), largo, Arc::new(BloquePm { pm: pm.clone(), base }));
        }
        bien &= bus.agregar(EspacioBus::Mmio, mapa::IOAPIC, 0x1000, Arc::new(MmioIoApic(tejido.clone())));
        bien &= bus.agregar(EspacioBus::Mmio, mapa::HPET, 0x400, hpet.clone());
        if !bien {
            return Err(ErrorMaquina::texto("dos aparatos de la placa se pisan"));
        }

        let tsc_hz = tiempo::frecuencia_tsc_hz();
        Ok(Maquina {
            placa: Arc::new(Placa {
                maquina,
                ram,
                bus,
                tejido,
                reloj,
                control,
                pit,
                rtc,
                hpet,
                pm,
                ps2,
                serie,
                sistema,
                arranque: c.arranque,
                reiniciar_ante_triple_fallo: c.reiniciar_ante_triple_fallo,
                tsc_hz,
                xcr0: cpuid::xcr0_anfitrion(),
                desfase_tsc: AtomicU64::new(0),
                cuentas: [const { AtomicU64::new(0) }; CUENTAS],
            }),
            hilos: Mutex::new(Vec::new()),
        })
    }

    /// El bus, para agregar aparatos antes de `correr`.
    pub fn bus(&self) -> Arc<dyn Bus> {
        self.placa.bus.clone()
    }

    pub fn memoria(&self) -> Arc<dyn MemoriaInvitado> {
        self.placa.ram.clone()
    }

    /// Entrega de MSI y MSI-X.
    pub fn mensajes(&self) -> Arc<dyn Mensajes> {
        self.placa.tejido.clone()
    }

    /// Una fuente de interrupción en el GSI dado (los menores de 16 son las IRQ
    /// heredadas). Cada llamada da una fuente propia; las del mismo GSI se
    /// suman.
    pub fn linea(&self, gsi: u32) -> Arc<dyn Linea> {
        Arc::new(LineaVirtual::nueva(self.placa.tejido.clone(), Fuente::gsi(gsi)))
    }

    /// El puerto serie COM1.
    pub fn serie(&self) -> &Serie {
        &self.placa.serie
    }

    /// Teclado y ratón.
    pub fn ps2(&self) -> &Ps2 {
        &self.placa.ps2
    }

    pub fn boton_encendido(&self) {
        self.placa.pm.boton_encendido();
    }

    /// Carga la imagen y arranca.
    pub fn correr(&self) -> Result<(), ErrorMaquina> {
        let p = &self.placa;
        {
            let mut s = p.control.situacion.tomar();
            if s.estado != Estado::Creada {
                return Err(ErrorMaquina::texto("la máquina ya se corrió"));
            }
            s.estado = Estado::Corriendo;
        }
        let volver = |e: ErrorMaquina| {
            p.control.situacion.tomar().estado = Estado::Creada;
            e
        };
        let partida = p.cargar().map_err(|e| volver(ErrorMaquina::texto(e)))?;
        let relojes = p.clone();
        let temporizadores = hilo::lanzar("temporizadores", move || {
            let aparatos: [Arc<dyn Temporizado>; 5] = [
                relojes.tejido.clone(),
                relojes.pit.clone(),
                relojes.rtc.clone(),
                relojes.hpet.clone(),
                relojes.pm.clone(),
            ];
            relojes.reloj.atender(&aparatos);
            0
        })
        .map_err(|e| volver(ErrorMaquina::nucleo("crear el hilo de temporizadores", e)))?;
        self.hilos.tomar().push(temporizadores);
        let supervisor = p.clone();
        match hilo::lanzar("maquina-virtual", move || {
            supervisar(&supervisor, partida);
            0
        }) {
            Ok(h) => self.hilos.tomar().push(h),
            Err(e) => {
                p.reloj.terminar();
                return Err(volver(ErrorMaquina::nucleo("crear el hilo de la máquina", e)));
            }
        }
        Ok(())
    }

    pub fn estado(&self) -> Estado {
        self.placa.control.situacion.tomar().estado.clone()
    }

    /// Espera a lo más `ms` a que la máquina termine; devuelve cómo está.
    pub fn esperar(&self, ms: u64) -> Estado {
        let plazo = tiempo::plazo_en(Duracion::desde_ms(ms));
        let mut s = self.placa.control.situacion.tomar();
        while !s.estado.final_() {
            let (guarda, vencido) = self.placa.control.cambio.esperar_hasta(s, plazo);
            s = guarda;
            if vencido {
                break;
            }
        }
        s.estado.clone()
    }

    /// Detiene los procesadores y el tiempo del invitado.
    pub fn pausar(&self) -> Result<(), ErrorMaquina> {
        let c = &self.placa.control;
        if self.estado() != Estado::Corriendo {
            return Err(ErrorMaquina::texto("solo se pausa una máquina que corre"));
        }
        c.tejido.pausa.store(true, Ordering::SeqCst);
        c.tejido.despertar_todos();
        let plazo = tiempo::plazo_en(Duracion::desde_ms(2000));
        let mut s = c.situacion.tomar();
        while s.aparcados < s.vivos {
            let (guarda, vencido) = c.cambio.esperar_hasta(s, plazo);
            s = guarda;
            if vencido {
                c.tejido.pausa.store(false, Ordering::SeqCst);
                c.cambio.avisar_todos();
                return Err(ErrorMaquina::texto(format!("se detuvieron {} de {} procesadores en 2 s", s.aparcados, s.vivos)));
            }
        }
        self.placa.reloj.pausar();
        s.estado = Estado::Pausada;
        Ok(())
    }

    pub fn reanudar(&self) {
        let p = &self.placa;
        if self.estado() != Estado::Pausada {
            return;
        }
        let pausa = p.reloj.reanudar();
        // El TSC del invitado tampoco cuenta la pausa.
        let tics = (pausa.max(0) as u128 * u128::from(p.tsc_hz) / 1_000_000_000) as u64;
        p.desfase_tsc.fetch_sub(tics, Ordering::SeqCst);
        let mut s = p.control.situacion.tomar();
        s.estado = Estado::Corriendo;
        p.tejido.pausa.store(false, Ordering::SeqCst);
        p.control.cambio.avisar_todos();
    }

    /// RESET de la placa.
    pub fn reiniciar(&self) {
        if self.estado() == Estado::Corriendo {
            self.placa.control.pedir(Pedido::Reinicio);
        }
    }

    /// El volcado de todos los procesadores virtuales, sin detener la máquina.
    pub fn volcar(&self, ms: u64) -> String {
        let c = &self.placa.control;
        c.situacion.tomar().volcados.clear();
        c.tejido.volcado.fetch_add(1, Ordering::SeqCst);
        c.tejido.despertar_todos();
        let plazo = tiempo::plazo_en(Duracion::desde_ms(ms));
        let mut s = c.situacion.tomar();
        while s.volcados.len() < s.vivos as usize {
            let (guarda, vencido) = c.cambio.esperar_hasta(s, plazo);
            s = guarda;
            if vencido {
                break;
            }
        }
        if s.volcados.is_empty() {
            return self.placa.resumen();
        }
        core::mem::take(&mut s.volcados).concat()
    }

    pub fn contadores(&self) -> Contadores {
        let c = |i: Cuenta| self.placa.cuentas[i as usize].load(Ordering::Relaxed);
        Contadores {
            salidas: c(Cuenta::Salidas),
            cpuid: c(Cuenta::Cpuid),
            hlt: c(Cuenta::Hlt),
            msr: c(Cuenta::Msr),
            msr_desconocidos: c(Cuenta::MsrDesconocidos),
            puertos: c(Cuenta::Puertos),
            mmio: c(Cuenta::Mmio),
            ventanas: c(Cuenta::Ventanas),
            reinicios: c(Cuenta::Reinicios),
        }
    }

    /// Detiene la máquina y suelta los aparatos del bus.
    pub fn detener(&self) {
        let p = &self.placa;
        let creada = {
            let mut s = p.control.situacion.tomar();
            let creada = s.estado == Estado::Creada;
            if creada {
                s.estado = Estado::Detenida;
            }
            creada
        };
        if !creada && !self.estado().final_() {
            // La pausa se levanta para que los hilos vean el pedido.
            p.control.pedir(Pedido::Detener);
            p.tejido.pausa.store(false, Ordering::SeqCst);
            p.control.cambio.avisar_todos();
        }
        let hilos = core::mem::take(&mut *self.hilos.tomar());
        // El supervisor va antes que los temporizadores, a los que él termina.
        for h in hilos.into_iter().rev() {
            if let Err(e) = h.unir() {
                nv::println!("maquinas: no se pudo unir un hilo de la máquina: {}", e.nombre());
            }
        }
        p.bus.vaciar();
    }
}

impl Drop for Maquina {
    fn drop(&mut self) {
        self.detener();
    }
}
