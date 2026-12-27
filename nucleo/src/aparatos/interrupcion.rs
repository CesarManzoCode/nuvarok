//! Interrupciones entregadas a modo usuario.
//!
//! Al arrancar se reservan hasta `VECTORES_POR_CPU` vectores de aparatos de la
//! IDT; cada uno tiene una ranura por CPU, así que el mismo vector sirve a
//! interrupciones distintas en CPU distintas. Una ranura apunta a lo que la
//! recibe: una interrupción de mensaje (MSI o MSI-X) o una línea del IOAPIC,
//! que puede tener varios INTx y líneas de aparatos ACPI (compartida) o una
//! sola interrupción de la plataforma (exclusiva). La de un pin GPIO no tiene
//! ranura: la dispara el controlador de los pines desde modo usuario.
//!
//! Al dispararse, la interrupción anota el instante, activa `LEGIBLE` y, si
//! está vinculada a un puerto, encola su paquete reservado: nada pide memoria
//! dentro de la interrupción. Lo que es por nivel queda apagado en su origen
//! (INTx con el bit del comando, línea de la plataforma con la máscara del
//! IOAPIC, GPE con su habilitación, pin con lo que le pide a su controlador)
//! hasta que el dueño confirma. Una línea compartida con aparatos ACPI, que
//! no tienen cómo decir cuál la pidió, se abre cuando confirmaron todos.
//!
//! Orden de candados: estado de la función → estado de la interrupción →
//! líneas → asignación de ranuras → ranura → candado de acceso de la función
//! → IOAPIC. La interrupción solo toma: ranura, miembros de la línea, acceso
//! (y lo suelta), IOAPIC (y lo suelta), estado de la interrupción, puerto.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use comun::llamadas::{
    Error, Instante, ModoInterrupcion, PlataformaInterrupcion, TipoObjeto, derechos, paquete, senales,
};

use super::aparato::EstadoFuncion;
use super::msi::{self, Mensaje, TablaMsix};
use super::pci::{Funcion, comando, reg};
use super::{funcion, iommu};
use crate::acpi::{Disparo, Polaridad};
use crate::cpu::{MAX_CPUS, MarcoInterrupcion, idt, ioapic, percpu};
use crate::objetos::{Objeto, Puerto, ReservaPaquete, Senales, nuevo_id};
use crate::sinc::{Candado, Una};

/// Vectores que se reservan para interrupciones de usuario.
pub const VECTORES_POR_CPU: usize = 128;
/// Interrupciones seguidas de una línea por nivel que nadie reclama antes de
/// enmascararla.
const LIMITE_SIN_RECLAMAR: u32 = 10_000;

// --- Vectores y ranuras ------------------------------------------------------------------

#[derive(Clone)]
enum Receptor {
    Mensaje(Arc<InterrupcionUsuario>),
    Linea(Arc<LineaGsi>),
}

struct Ranura {
    receptor: Candado<Option<Receptor>>,
    /// Ejecuciones en curso (para que liberar espere).
    en_curso: AtomicU32,
}

/// Vector de cada índice local.
static VECTORES: Una<Vec<u8>> = Una::new();
/// Ranuras de cada CPU (se arman la primera vez que la CPU recibe una).
static RANURAS: [Una<Vec<Ranura>>; MAX_CPUS] = [const { Una::new() }; MAX_CPUS];
/// Ranuras ocupadas por CPU (para repartir).
static OCUPADAS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// Serializa la búsqueda y ocupación de ranuras libres.
static ASIGNACION: Candado<()> = Candado::new(());

/// Una ranura ocupada: CPU, índice local, vector y APIC de destino.
#[derive(Clone, Copy, Debug)]
struct Destino {
    cpu: usize,
    local: usize,
    vector: u8,
    apic: u32,
}

/// Reserva los vectores. Devuelve cuántos.
pub(super) fn iniciar() -> usize {
    let mut vectores = Vec::new();
    if vectores.try_reserve_exact(VECTORES_POR_CPU).is_err() {
        crate::error!("aparatos: sin memoria para la tabla de vectores");
        return 0;
    }
    while vectores.len() < VECTORES_POR_CPU {
        let Ok(v) = idt::reservar_vector() else {
            break;
        };
        if let Err(e) = idt::registrar(v, atender, vectores.len()) {
            crate::error!("aparatos: no se pudo registrar el vector {:#04x}: {:?}", v, e);
            idt::liberar_vector(v);
            break;
        }
        vectores.push(v);
    }
    let cantidad = vectores.len();
    if VECTORES.iniciar(vectores).is_err() {
        crate::error!("aparatos: los vectores ya estaban reservados");
    }
    cantidad
}

/// Vectores reservados para interrupciones de usuario en cada CPU (0 si no
/// se reservó ninguno). No toma candados.
pub fn vectores_reservados() -> usize {
    VECTORES.intentar_obtener().map_or(0, Vec::len)
}

/// Ranuras de interrupciones de usuario ocupadas en la CPU `cpu` (0 si no
/// existe). No toma candados.
pub fn ranuras_ocupadas(cpu: usize) -> u32 {
    OCUPADAS.get(cpu).map_or(0, |ocupadas| ocupadas.load(Ordering::Relaxed))
}

fn ranuras_de(cpu: usize) -> Option<&'static [Ranura]> {
    let cantidad = VECTORES.intentar_obtener()?.len();
    let una = RANURAS.get(cpu)?;
    Some(
        una.obtener_o_iniciar(|| {
            (0..cantidad).map(|_| Ranura { receptor: Candado::new(None), en_curso: AtomicU32::new(0) }).collect()
        })
        .as_slice(),
    )
}

/// Manejador de todos los vectores reservados.
fn atender(_marco: &mut MarcoInterrupcion, local: usize) {
    let cpu = percpu::indice();
    let Some(ranura) = RANURAS.get(cpu).and_then(Una::intentar_obtener).and_then(|r| r.get(local)) else {
        return;
    };
    let receptor = {
        let r = ranura.receptor.lock();
        let receptor = r.clone();
        if receptor.is_some() {
            ranura.en_curso.fetch_add(1, Ordering::Acquire);
        }
        receptor
    };
    let Some(receptor) = receptor else {
        // Llegó por un vector ya liberado (un mensaje en vuelo al mover o
        // soltar la interrupción): no hay a quién avisar.
        return;
    };
    match &receptor {
        Receptor::Mensaje(i) => i.disparar(),
        Receptor::Linea(l) => l.atender(),
    }
    // La referencia se suelta antes de bajar la cuenta: la última siempre la
    // suelta `liberar`, nunca la interrupción.
    drop(receptor);
    ranura.en_curso.fetch_sub(1, Ordering::Release);
}

/// CPU elegibles: en línea y con APIC ID de 8 bits (lo que entienden el
/// IOAPIC, MSI sin remapeo y la tabla de remapeo de 32 bits).
fn elegible(cpu: usize) -> Option<u32> {
    let datos = percpu::de(cpu)?;
    let apic = datos.id_apic();
    (cpu < percpu::cantidad() && datos.en_linea() && apic < 0xFF).then_some(apic)
}

/// Ocupa una ranura libre en la CPU menos cargada de `permitidas` (o de
/// todas si `None`).
fn ocupar(receptor: Receptor, permitidas: Option<&[bool]>) -> Result<Destino, Error> {
    let vectores = VECTORES.intentar_obtener().ok_or(Error::NoSoportado)?;
    let _asignacion = ASIGNACION.lock();
    let mut candidatas: Vec<(u32, usize, u32)> = Vec::new();
    for cpu in 0..percpu::cantidad().min(MAX_CPUS) {
        if permitidas.is_some_and(|p| !p.get(cpu).copied().unwrap_or(false)) {
            continue;
        }
        if let Some(apic) = elegible(cpu) {
            candidatas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            candidatas.push((OCUPADAS[cpu].load(Ordering::Relaxed), cpu, apic));
        }
    }
    if candidatas.is_empty() {
        return Err(if permitidas.is_some() { Error::ArgumentoInvalido } else { Error::NoSoportado });
    }
    candidatas.sort_unstable();
    for (_, cpu, apic) in candidatas {
        let Some(ranuras) = ranuras_de(cpu) else {
            continue;
        };
        for (local, ranura) in ranuras.iter().enumerate() {
            let mut r = ranura.receptor.lock();
            if r.is_none() && ranura.en_curso.load(Ordering::Acquire) == 0 {
                *r = Some(receptor);
                OCUPADAS[cpu].fetch_add(1, Ordering::Relaxed);
                return Ok(Destino { cpu, local, vector: vectores[local], apic });
            }
        }
    }
    Err(Error::SinRecursos)
}

/// Libera una ranura y espera a que su manejador termine en otra CPU.
fn liberar(d: Destino) {
    let Some(ranura) = ranuras_de(d.cpu).and_then(|r| r.get(d.local)) else {
        return;
    };
    let viejo = ranura.receptor.lock().take();
    while ranura.en_curso.load(Ordering::Acquire) != 0 {
        crate::cpu::registros::pausa();
    }
    if viejo.is_some() {
        OCUPADAS[d.cpu].fetch_sub(1, Ordering::Relaxed);
    }
    drop(viejo);
}

// --- Interrupción de usuario --------------------------------------------------------------

/// De dónde viene una interrupción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fuente {
    Msi { funcion: usize, indice: u16 },
    MsiX { funcion: usize, indice: u16 },
    Intx { funcion: usize },
    Gsi { gsi: u32 },
    Gpe { numero: u32 },
    /// Un pin de un controlador GPIO de modo usuario (`aparatos::acpi`).
    Gpio { controlador: u64, pin: u32 },
    /// Un suceso que avisa el anfitrión de una máquina virtual (`anfitriones`):
    /// el puerto de Xen, o 0 para el SINT del SynIC. Por flanco.
    Anfitrion { puerto: u32 },
}

struct EstadoInterrupcion {
    /// Disparos sin retirar (sin puerto vinculado).
    disparos: u64,
    instante: Instante,
    vinculo: Option<Arc<ReservaPaquete>>,
    esperando_confirmacion: bool,
    revocada: bool,
    /// Ranura (mensajes).
    destino: Option<Destino>,
    /// Línea del IOAPIC (INTx y GSI).
    linea: Option<Arc<LineaGsi>>,
}

/// Objeto `Interrupcion`.
pub struct InterrupcionUsuario {
    id: u64,
    senales: Senales,
    fuente: Fuente,
    /// Hay que confirmar cada disparo (por nivel).
    nivel: bool,
    /// Saca al sistema del reposo activo.
    despierta: AtomicBool,
    estado: Candado<EstadoInterrupcion>,
}

impl InterrupcionUsuario {
    fn nueva(fuente: Fuente, nivel: bool) -> Arc<InterrupcionUsuario> {
        Arc::new(InterrupcionUsuario {
            id: nuevo_id(),
            senales: Senales::new(0),
            fuente,
            nivel,
            despierta: AtomicBool::new(false),
            estado: Candado::new(EstadoInterrupcion {
                disparos: 0,
                instante: 0,
                vinculo: None,
                esperando_confirmacion: false,
                revocada: false,
                destino: None,
                linea: None,
            }),
        })
    }

    pub fn fuente(&self) -> Fuente {
        self.fuente
    }

    /// La interrupción de un pin GPIO; su controlador la arma y la dispara.
    pub(super) fn de_pin(controlador: u64, pin: u32, nivel: bool) -> Arc<InterrupcionUsuario> {
        InterrupcionUsuario::nueva(Fuente::Gpio { controlador, pin }, nivel)
    }

    /// La de un suceso del anfitrión; la dispara `anfitriones`.
    pub(crate) fn del_anfitrion(puerto: u32) -> Arc<InterrupcionUsuario> {
        InterrupcionUsuario::nueva(Fuente::Anfitrion { puerto }, false)
    }

    /// Desde ahora sus disparos sacan (o no) al sistema del reposo activo.
    pub(super) fn fijar_despertar(&self, activo: bool) {
        self.despierta.store(activo, Ordering::Relaxed);
    }

    /// Registra un disparo. Corre dentro de la interrupción.
    pub(crate) fn disparar(&self) {
        self.disparar_con(|| {});
    }

    /// Igual que `disparar`; llama a `queda_esperando` (con el estado tomado)
    /// si desde ahora falta una confirmación que antes no faltaba.
    fn disparar_con(&self, queda_esperando: impl FnOnce()) {
        if let Fuente::Msi { funcion: indice, .. } | Fuente::MsiX { funcion: indice, .. } | Fuente::Intx { funcion: indice } =
            self.fuente
            && let Some(f) = funcion(indice)
        {
            f.interrupciones.fetch_add(1, Ordering::Relaxed);
        }
        if self.despierta.load(Ordering::Relaxed) {
            crate::energia::reposo_activo::despertar(crate::energia::reposo_activo::Causa::Aparato);
        }
        let ahora = crate::reloj::monotonico();
        let mut e = self.estado.lock();
        if e.revocada {
            return;
        }
        if self.nivel && !e.esperando_confirmacion {
            e.esperando_confirmacion = true;
            queda_esperando();
        }
        e.instante = ahora;
        match &e.vinculo {
            Some(reserva) => {
                // Si el paquete anterior sigue en la cola, se conserva: el
                // dueño ya sabe que hay algo que atender.
                if let Err(error) = reserva.encolar(0, [ahora as u64, 0, 0, 0]) {
                    crate::depurar!("aparatos: no se pudo encolar el paquete de una interrupción: {:?}", error);
                }
            }
            None => e.disparos = e.disparos.saturating_add(1),
        }
        self.senales.activar(senales::LEGIBLE);
    }

    /// `InterrupcionEsperar`: espera un disparo hasta `plazo`. Devuelve el
    /// instante del último y cuántos hubo desde la espera anterior.
    pub fn esperar(&self, plazo: Instante) -> Result<(Instante, u64), Error> {
        loop {
            {
                let mut e = self.estado.lock();
                if e.vinculo.is_some() {
                    return Err(Error::EstadoIncorrecto);
                }
                if e.disparos > 0 {
                    let resultado = (e.instante, e.disparos);
                    e.disparos = 0;
                    self.senales.limpiar(senales::LEGIBLE);
                    return Ok(resultado);
                }
                if e.revocada {
                    return Err(Error::ParCerrado);
                }
                self.senales.limpiar(senales::LEGIBLE);
            }
            self.senales.esperar(senales::LEGIBLE | senales::PAR_CERRADO, plazo)?;
        }
    }

    /// `InterrupcionConfirmar`: vuelve a abrir el origen de una interrupción
    /// por nivel. En una de mensaje no hace nada (siempre está abierta).
    pub fn confirmar(&self) -> Result<(), Error> {
        let mut e = self.estado.lock();
        if e.revocada {
            return Err(Error::ParCerrado);
        }
        if !core::mem::take(&mut e.esperando_confirmacion) {
            return Ok(());
        }
        // Se abre con el estado tomado: así no se cruza con `revocar`, que
        // cierra el origen después de marcarla revocada.
        match self.fuente {
            Fuente::Intx { funcion: i } => {
                if let Some(f) = funcion(i) {
                    f.modificar16(reg::COMANDO, comando::SIN_INTX, 0);
                }
                Ok(())
            }
            Fuente::Gsi { gsi } => match &e.linea {
                Some(l) => l.confirmada(),
                None => ioapic::desenmascarar(gsi),
            },
            Fuente::Gpe { numero } => gpe::rearmar(numero),
            Fuente::Gpio { controlador, pin } => super::acpi::gpio::abrir(controlador, pin),
            Fuente::Msi { .. } | Fuente::MsiX { .. } | Fuente::Anfitrion { .. } => Ok(()),
        }
    }

    /// `InterrupcionVincular`: cada disparo encola un paquete en `puerto` con
    /// `clave` (tipo `INTERRUPCION`, `datos[0]` = instante). Lo que estaba
    /// pendiente se entrega por el puerto.
    pub fn vincular(&self, puerto: &Arc<Puerto>, clave: u64) -> Result<(), Error> {
        let reserva = puerto.reservar(clave, paquete::INTERRUPCION)?;
        let viejo = {
            let mut e = self.estado.lock();
            if e.revocada {
                drop(e);
                reserva.retirar();
                return Err(Error::ParCerrado);
            }
            if e.disparos > 0 {
                let _ = reserva.encolar(0, [e.instante as u64, 0, 0, 0]);
                e.disparos = 0;
            }
            e.vinculo.replace(reserva)
        };
        if let Some(v) = viejo {
            v.retirar();
        }
        Ok(())
    }

    /// `InterrupcionAfinidad`: mueve la interrupción a una de las CPU de la
    /// máscara (la menos cargada).
    pub fn afinidad(&self, permitidas: &[bool]) -> Result<(), Error> {
        match self.fuente {
            Fuente::Msi { funcion: i, indice } | Fuente::MsiX { funcion: i, indice } => {
                let f = funcion(i).ok_or(Error::Interno)?;
                let mut est = f.estado.lock();
                self.mover_mensaje(f, &mut est, indice, permitidas)
            }
            Fuente::Intx { .. } | Fuente::Gsi { .. } => self.mover_linea(permitidas),
            Fuente::Gpe { .. } | Fuente::Gpio { .. } | Fuente::Anfitrion { .. } => Err(Error::NoSoportado),
        }
    }

    fn mover_mensaje(&self, f: &Funcion, est: &mut EstadoFuncion, indice: u16, permitidas: &[bool]) -> Result<(), Error> {
        let propia = est
            .interrupciones
            .activas
            .iter()
            .find(|(i, _)| *i == indice)
            .and_then(|(_, w)| w.upgrade())
            .ok_or(Error::ParCerrado)?;
        let mut e = self.estado.lock();
        if e.revocada {
            return Err(Error::ParCerrado);
        }
        let viejo = e.destino.ok_or(Error::Interno)?;
        if let Fuente::Msi { .. } = self.fuente
            && est.interrupciones.remapeo.is_none()
            && !f.caps.msi_mascara
        {
            // Sin remapeo ni máscara por vector, reescribir el mensaje con
            // MSI encendido puede mandar uno a medias.
            return Err(Error::NoSoportado);
        }
        let nuevo = ocupar(Receptor::Mensaje(propia), Some(permitidas))?;
        if let Err(error) = programar_mensaje(f, est, self.fuente, nuevo) {
            liberar(nuevo);
            return Err(error);
        }
        e.destino = Some(nuevo);
        drop(e);
        liberar(viejo);
        Ok(())
    }

    fn mover_linea(&self, permitidas: &[bool]) -> Result<(), Error> {
        // El estado de la interrupción no se tiene tomado mientras se toman
        // los miembros de la línea: la interrupción los toma al revés.
        let linea = {
            let e = self.estado.lock();
            if e.revocada {
                return Err(Error::ParCerrado);
            }
            e.linea.clone().ok_or(Error::Interno)?
        };
        if linea.miembros.lock().len() > 1 {
            // La línea es compartida: moverla movería a los demás.
            return Err(Error::Ocupado);
        }
        let mut ranura = linea.destino.lock();
        let viejo = *ranura;
        let nuevo = ocupar(Receptor::Linea(linea.clone()), Some(permitidas))?;
        // `enrutar` deja la línea enmascarada; se abre después, con el estado
        // tomado, para no cruzarse con `confirmar`.
        let programada = linea.programar(nuevo);
        if programada.is_ok() {
            *ranura = nuevo;
        } else {
            let _ = linea.programar(viejo);
        }
        drop(ranura);
        {
            let e = self.estado.lock();
            linea.abrir_si_corresponde(e.esperando_confirmacion);
        }
        match programada {
            Ok(()) => {
                liberar(viejo);
                Ok(())
            }
            Err(error) => {
                liberar(nuevo);
                Err(error)
            }
        }
    }

    /// Revoca la interrupción: cierra su origen, suelta su ranura y su
    /// vínculo, y despierta a quien espera (`PAR_CERRADO`). Si es de una
    /// función, `est` es el estado de esa función ya tomado.
    pub(super) fn revocar_con(&self, est: Option<&mut EstadoFuncion>) {
        let (destino, vinculo, linea, esperaba) = {
            let mut e = self.estado.lock();
            if e.revocada {
                return;
            }
            e.revocada = true;
            let esperaba = core::mem::take(&mut e.esperando_confirmacion);
            (e.destino.take(), e.vinculo.take(), e.linea.take(), esperaba)
        };
        self.senales.activar(senales::PAR_CERRADO);
        match (self.fuente, est) {
            (Fuente::MsiX { funcion: i, indice }, Some(est)) => {
                if let Some(f) = funcion(i) {
                    if let Some(t) = f.tabla_msix() {
                        let _ = t.enmascarar(indice, true);
                    }
                    cerrar_remapeo(f, est, indice);
                    quitar_activa(f, est, indice);
                }
            }
            (Fuente::Msi { funcion: i, indice }, Some(est)) => {
                if let Some(f) = funcion(i) {
                    msi::msi_enmascarar(f, indice, true);
                    cerrar_remapeo(f, est, indice);
                    quitar_activa(f, est, indice);
                }
            }
            (Fuente::Intx { funcion: i }, Some(est)) => {
                if let Some(f) = funcion(i) {
                    f.modificar16(reg::COMANDO, 0, comando::SIN_INTX);
                    quitar_activa(f, est, 0);
                }
            }
            (Fuente::Gpe { numero }, _) => gpe::soltar(numero),
            (Fuente::Gpio { controlador, pin }, _) => super::acpi::gpio::desarmar(controlador, pin, self.id),
            _ => {}
        }
        if let Some(l) = linea {
            l.quitar(self);
            if esperaba && !l.exclusiva && matches!(self.fuente, Fuente::Gsi { .. }) {
                // Los demás de la línea no esperan a quien ya no está.
                let _ = l.confirmada();
            }
        }
        if let Some(d) = destino {
            liberar(d);
        }
        if let Some(v) = vinculo {
            v.retirar();
        }
    }

    /// Revoca tomando el estado de la función si hace falta. Para quien creó
    /// la interrupción y no pudo entregarla (sin manija nunca se cerraría).
    pub fn revocar(&self) {
        match self.fuente {
            Fuente::Msi { funcion: i, .. } | Fuente::MsiX { funcion: i, .. } | Fuente::Intx { funcion: i } => {
                match funcion(i) {
                    Some(f) => {
                        let mut est = f.estado.lock();
                        self.revocar_con(Some(&mut *est));
                    }
                    None => self.revocar_con(None),
                }
            }
            Fuente::Gsi { .. } | Fuente::Gpe { .. } | Fuente::Gpio { .. } | Fuente::Anfitrion { .. } => {
                self.revocar_con(None)
            }
        }
    }
}

impl Objeto for InterrupcionUsuario {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Interrupcion
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        self.revocar();
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::ESPERAR
            | derechos::LEER_PROPIEDADES
    }
}

// --- Interrupciones de una función ---------------------------------------------------------

/// Interrupciones en uso de una función entregada.
#[derive(Default)]
pub(super) struct EstadoInterrupciones {
    pub modo: Option<ModoInterrupcion>,
    pub activas: Vec<(u16, Weak<InterrupcionUsuario>)>,
    /// Tabla de remapeo mientras hay un modo de mensajes en uso.
    pub remapeo: Option<iommu::TablaInterrupciones>,
}

/// Vectores que la función admite en `modo` (lo que `AparatoInterrupcion`
/// acepta como índice).
pub fn capacidad(f: &Funcion, modo: ModoInterrupcion) -> u16 {
    match modo {
        ModoInterrupcion::Linea => u16::from(f.pin != 0 && f.intx.is_some()),
        ModoInterrupcion::Msi => match f.caps.msi {
            None => 0,
            // Sin remapeo, varios mensajes MSI necesitan vectores contiguos
            // en una CPU: se ofrece uno solo.
            Some(_) if !remapea(f) => 1,
            Some(_) => f.caps.msi_vectores,
        },
        ModoInterrupcion::MsiX => {
            if f.caps.msix.is_some() {
                f.caps.msix_vectores
            } else {
                0
            }
        }
    }
}

/// La función usa tabla de remapeo propia. Una función cuyo DeviceID
/// comparte otra no puede: las dos usarían la misma tabla.
fn remapea(f: &Funcion) -> bool {
    iommu::remapea(f) && !f.comparte_solicitante()
}

fn quitar_activa(f: &Funcion, est: &mut EstadoFuncion, indice: u16) {
    est.interrupciones.activas.retain(|(i, w)| *i != indice && w.strong_count() > 0);
    if est.interrupciones.activas.is_empty() {
        desactivar_modo(f, est);
    }
}

fn cerrar_remapeo(f: &Funcion, est: &mut EstadoFuncion, indice: u16) {
    if let Some(t) = &est.interrupciones.remapeo {
        let _ = t.limpiar(indice);
        if let Err(e) = iommu::invalidar_interrupciones(f, t) {
            crate::error!("aparatos: {}: no se confirmó la invalidación de su tabla de remapeo ({:?})", f.direccion, e);
        }
    }
}

/// Apaga el modo de interrupciones en uso de la función.
pub(super) fn desactivar_modo(f: &Funcion, est: &mut EstadoFuncion) {
    match est.interrupciones.modo.take() {
        Some(ModoInterrupcion::MsiX) => {
            if let Some(t) = f.tabla_msix() {
                t.enmascarar_todas();
            }
            msi::msix_habilitar(f, false);
        }
        Some(ModoInterrupcion::Msi) => msi::msi_habilitar(f, false, 0),
        Some(ModoInterrupcion::Linea) | None => {}
    }
    f.modificar16(reg::COMANDO, 0, comando::SIN_INTX);
    if let Some(t) = est.interrupciones.remapeo.take() {
        match iommu::quitar_interrupciones(f, &t) {
            Ok(()) => drop(t),
            Err(e) => {
                // La unidad puede seguir leyendo la tabla: no se reutiliza.
                crate::error!(
                    "aparatos: {}: no se confirmó el retiro de su tabla de remapeo ({:?}); se deja sin liberar",
                    f.direccion,
                    e
                );
                core::mem::forget(t);
            }
        }
    }
}

/// Revoca todas las interrupciones de la función (al soltarla o reiniciarla).
pub(super) fn revocar_todas(f: &Funcion, est: &mut EstadoFuncion) {
    let activas = core::mem::take(&mut est.interrupciones.activas);
    for (_, w) in activas {
        if let Some(i) = w.upgrade() {
            i.revocar_con(Some(&mut *est));
        }
    }
    desactivar_modo(f, est);
}

/// Programa el mensaje de una interrupción hacia `d`.
fn programar_mensaje(f: &Funcion, est: &mut EstadoFuncion, fuente: Fuente, d: Destino) -> Result<(), Error> {
    let (indice, es_msix) = match fuente {
        Fuente::Msi { indice, .. } => (indice, false),
        Fuente::MsiX { indice, .. } => (indice, true),
        _ => return Err(Error::Interno),
    };
    let mensaje = match &est.interrupciones.remapeo {
        Some(t) => {
            t.fijar(indice, d.vector, d.apic)?;
            iommu::invalidar_interrupciones(f, t)?;
            // MSI: el aparato suma el número de mensaje al dato base 0.
            t.mensaje(if es_msix { indice } else { 0 })
        }
        None => Mensaje::directo(d.apic, d.vector),
    };
    if es_msix {
        let t = f.tabla_msix().ok_or(Error::Interno)?;
        t.escribir(indice, mensaje)?;
        t.enmascarar(indice, false)?;
    } else {
        let o = f.caps.msi.ok_or(Error::Interno)?;
        let cambiar_mensaje = est.interrupciones.remapeo.is_none() || !msi_encendido(f);
        if cambiar_mensaje {
            let enmascarado = msi::msi_enmascarar(f, indice, true);
            msi::msi_escribir(f.direccion, o, f.caps.msi_64, mensaje);
            if enmascarado {
                msi::msi_enmascarar(f, indice, false);
            }
        }
        if !msi_encendido(f) {
            let log2 = if est.interrupciones.remapeo.is_some() {
                f.caps.msi_vectores.trailing_zeros() as u8
            } else {
                0
            };
            // Con máscara por vector, se abren solo los pedidos.
            if f.caps.msi_mascara {
                for i in 0..f.caps.msi_vectores.min(32) {
                    msi::msi_enmascarar(f, i, i != indice);
                }
            }
            msi::msi_habilitar(f, true, log2);
        } else {
            msi::msi_enmascarar(f, indice, false);
        }
    }
    Ok(())
}

fn msi_encendido(f: &Funcion) -> bool {
    f.caps.msi.is_some_and(|o| f.leer16(o + 2) & 1 != 0)
}

/// `AparatoInterrupcion`: interrupción `indice` del `modo` de la función
/// `fi`, que debe seguir entregada con la entrega `aparato`.
pub(super) fn crear(
    fi: usize,
    aparato: u64,
    modo: ModoInterrupcion,
    indice: u16,
) -> Result<Arc<InterrupcionUsuario>, Error> {
    let f = funcion(fi).ok_or(Error::NoEncontrado)?;
    if indice >= capacidad(f, modo) {
        return Err(if capacidad(f, modo) == 0 { Error::NoSoportado } else { Error::FueraDeRango });
    }
    if modo != ModoInterrupcion::Linea && iommu::remapea(f) && f.comparte_solicitante() {
        crate::aviso!(
            "aparatos: {} comparte su DeviceID ante la IOMMU con otra función; sus mensajes no se pueden remapear",
            f.direccion
        );
        return Err(Error::NoSoportado);
    }
    // La tabla MSI-X se mapea antes de tomar el estado (mapear puede tardar).
    if modo == ModoInterrupcion::MsiX && f.tabla_msix().is_none() {
        let t = TablaMsix::mapear(f)?;
        f.fijar_tabla_msix(t);
    }
    let mut est = f.estado.lock();
    est.vigente(aparato)?;
    est.interrupciones.activas.retain(|(_, w)| w.strong_count() > 0);
    if est.interrupciones.modo.is_some_and(|m| m != modo) {
        if !est.interrupciones.activas.is_empty() {
            return Err(Error::Ocupado);
        }
        desactivar_modo(f, &mut est);
    }
    if est.interrupciones.activas.iter().any(|(i, _)| *i == indice) {
        return Err(Error::YaExiste);
    }
    est.interrupciones.activas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    if est.interrupciones.modo.is_none() {
        activar_modo(f, &mut est, modo)?;
    }
    let resultado = match modo {
        ModoInterrupcion::Linea => crear_intx(fi, f),
        ModoInterrupcion::Msi | ModoInterrupcion::MsiX => {
            let fuente = if modo == ModoInterrupcion::Msi {
                Fuente::Msi { funcion: fi, indice }
            } else {
                Fuente::MsiX { funcion: fi, indice }
            };
            crear_mensaje(f, &mut est, fuente)
        }
    };
    match resultado {
        Ok(i) => {
            est.interrupciones.activas.push((indice, Arc::downgrade(&i)));
            Ok(i)
        }
        Err(e) => {
            if est.interrupciones.activas.is_empty() {
                desactivar_modo(f, &mut est);
            }
            Err(e)
        }
    }
}

fn activar_modo(f: &Funcion, est: &mut EstadoFuncion, modo: ModoInterrupcion) -> Result<(), Error> {
    if modo != ModoInterrupcion::Linea {
        // Con mensajes, el INTx queda apagado.
        f.modificar16(reg::COMANDO, 0, comando::SIN_INTX);
        if remapea(f) {
            let t = iommu::TablaInterrupciones::nueva(f, capacidad(f, modo))?;
            if let Err(e) = iommu::poner_interrupciones(f, &t) {
                // Si tampoco se puede sacar, la unidad puede seguir leyéndola.
                match iommu::quitar_interrupciones(f, &t) {
                    Ok(()) => drop(t),
                    Err(_) => core::mem::forget(t),
                }
                return Err(e);
            }
            est.interrupciones.remapeo = Some(t);
        }
        if modo == ModoInterrupcion::MsiX {
            let t = f.tabla_msix().ok_or(Error::Interno)?;
            t.enmascarar_todas();
            msi::msix_habilitar(f, true);
            msi::msix_mascara_funcion(f, false);
        }
    }
    est.interrupciones.modo = Some(modo);
    Ok(())
}

fn crear_mensaje(f: &Funcion, est: &mut EstadoFuncion, fuente: Fuente) -> Result<Arc<InterrupcionUsuario>, Error> {
    let i = InterrupcionUsuario::nueva(fuente, false);
    let d = ocupar(Receptor::Mensaje(i.clone()), None)?;
    if let Err(e) = programar_mensaje(f, est, fuente, d) {
        liberar(d);
        return Err(e);
    }
    i.estado.lock().destino = Some(d);
    Ok(i)
}

fn crear_intx(fi: usize, f: &Funcion) -> Result<Arc<InterrupcionUsuario>, Error> {
    let l = f.intx.ok_or(Error::NoSoportado)?;
    let i = InterrupcionUsuario::nueva(Fuente::Intx { funcion: fi }, true);
    let linea = unir_a_linea(&i, l.gsi, l.nivel, l.baja, false)?;
    i.estado.lock().linea = Some(linea);
    f.modificar16(reg::COMANDO, comando::SIN_INTX, 0);
    Ok(i)
}

// --- Líneas del IOAPIC ---------------------------------------------------------------------

/// Una línea del IOAPIC con sus miembros.
pub struct LineaGsi {
    gsi: u32,
    nivel: bool,
    baja: bool,
    /// Una interrupción de la plataforma: no se comparte.
    exclusiva: bool,
    destino: Candado<Destino>,
    miembros: Candado<Vec<Arc<InterrupcionUsuario>>>,
    sin_reclamar: AtomicU32,
    /// Se enmascaró por interrupciones que nadie reclamó.
    cortada: AtomicBool,
    /// Confirmaciones que faltan para volver a abrir una línea compartida.
    por_confirmar: AtomicU32,
    /// Tiene algún miembro que no puede decir si la interrupción es suya.
    con_aparatos: AtomicBool,
    /// Quedó sin miembros y salió de la lista: no se vuelve a abrir.
    miembros_cerrados: AtomicBool,
}

static LINEAS: Candado<Vec<Arc<LineaGsi>>> = Candado::new(Vec::new());

impl LineaGsi {
    fn programar(&self, d: Destino) -> Result<(), Error> {
        ioapic::enrutar(
            self.gsi,
            d.vector,
            d.apic,
            if self.nivel { Disparo::Nivel } else { Disparo::Flanco },
            if self.baja { Polaridad::Baja } else { Polaridad::Alta },
        )
    }

    /// Abre la línea salvo que su única interrupción espere confirmación.
    fn abrir_si_corresponde(&self, esperando: bool) {
        let exclusiva_esperando = self.exclusiva && self.nivel && esperando;
        if !exclusiva_esperando && self.por_confirmar.load(Ordering::Acquire) == 0 && !self.cortada.load(Ordering::Acquire) {
            let _ = ioapic::desenmascarar(self.gsi);
        }
    }

    /// Uno de sus miembros por nivel confirmó: se abre con el último.
    fn confirmada(&self) -> Result<(), Error> {
        if !self.exclusiva {
            let antes = self
                .por_confirmar
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| Some(n.saturating_sub(1)))
                .unwrap_or(0);
            if antes > 1 {
                return Ok(());
            }
        }
        if self.miembros_cerrados.load(Ordering::Acquire) || self.cortada.load(Ordering::Acquire) {
            return Ok(());
        }
        ioapic::desenmascarar(self.gsi)
    }

    /// Dentro de la interrupción: ve qué miembro la pidió.
    fn atender(&self) {
        let mut reclamada = false;
        let contar = self.nivel && !self.exclusiva && self.con_aparatos.load(Ordering::Acquire);
        if contar {
            // Se cierra antes de avisar y se cuenta uno propio: nadie la abre
            // hasta que se avisó a todos.
            let _ = ioapic::enmascarar(self.gsi);
            self.por_confirmar.fetch_add(1, Ordering::AcqRel);
        }
        {
            let miembros = self.miembros.lock();
            for m in miembros.iter() {
                match m.fuente {
                    Fuente::Intx { funcion: i } => {
                        if funcion(i).is_some_and(Funcion::tomar_intx) {
                            m.disparar();
                            reclamada = true;
                        }
                    }
                    Fuente::Gsi { .. } => {
                        if contar {
                            m.disparar_con(|| {
                                self.por_confirmar.fetch_add(1, Ordering::AcqRel);
                            });
                        } else {
                            if self.nivel {
                                let _ = ioapic::enmascarar(self.gsi);
                            }
                            m.disparar();
                        }
                        reclamada = true;
                    }
                    _ => {}
                }
            }
        }
        if contar {
            let _ = self.confirmada();
        }
        if reclamada || !self.nivel {
            self.sin_reclamar.store(0, Ordering::Relaxed);
            return;
        }
        if self.sin_reclamar.fetch_add(1, Ordering::Relaxed) + 1 == LIMITE_SIN_RECLAMAR {
            let _ = ioapic::enmascarar(self.gsi);
            self.cortada.store(true, Ordering::Release);
            crate::error!(
                "aparatos: la línea GSI {} se disparó {} veces seguidas sin que ningún aparato entregado la pidiera; queda enmascarada hasta que se le sume otro",
                self.gsi,
                LIMITE_SIN_RECLAMAR
            );
        }
    }

    /// Saca a `i` de la línea; si queda vacía, la cierra y la suelta.
    fn quitar(&self, i: &InterrupcionUsuario) {
        let vacia = {
            let mut miembros = self.miembros.lock();
            miembros.retain(|m| !core::ptr::eq(Arc::as_ptr(m), i));
            miembros.is_empty()
        };
        if !vacia {
            return;
        }
        let mut lineas = LINEAS.lock();
        // Otra CPU pudo sumarse a la línea mientras tanto.
        if !self.miembros.lock().is_empty() {
            return;
        }
        self.miembros_cerrados.store(true, Ordering::Release);
        let _ = ioapic::enmascarar(self.gsi);
        let destino = *self.destino.lock();
        lineas.retain(|l| !core::ptr::eq(Arc::as_ptr(l), self));
        drop(lineas);
        liberar(destino);
    }
}

/// Suma `i` a la línea `gsi` (creándola si no existe) y la abre.
fn unir_a_linea(i: &Arc<InterrupcionUsuario>, gsi: u32, nivel: bool, baja: bool, exclusiva: bool) -> Result<Arc<LineaGsi>, Error> {
    let mut lineas = LINEAS.lock();
    let linea = match lineas.iter().find(|l| l.gsi == gsi) {
        Some(l) => {
            if exclusiva || l.exclusiva {
                return Err(Error::Ocupado);
            }
            if l.nivel != nivel || l.baja != baja {
                crate::error!(
                    "aparatos: la línea GSI {} ya está programada con otro disparo o polaridad; no se comparte",
                    gsi
                );
                return Err(Error::Ocupado);
            }
            l.clone()
        }
        None => {
            lineas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            let d = Destino { cpu: 0, local: 0, vector: 0, apic: 0 };
            let l = Arc::new(LineaGsi {
                gsi,
                nivel,
                baja,
                exclusiva,
                destino: Candado::new(d),
                miembros: Candado::new(Vec::new()),
                sin_reclamar: AtomicU32::new(0),
                cortada: AtomicBool::new(false),
                por_confirmar: AtomicU32::new(0),
                con_aparatos: AtomicBool::new(false),
                miembros_cerrados: AtomicBool::new(false),
            });
            let d = ocupar(Receptor::Linea(l.clone()), None)?;
            *l.destino.lock() = d;
            if let Err(e) = l.programar(d) {
                liberar(d);
                return Err(e);
            }
            lineas.push(l.clone());
            l
        }
    };
    {
        let mut miembros = linea.miembros.lock();
        miembros.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        miembros.push(i.clone());
        if matches!(i.fuente, Fuente::Gsi { .. }) {
            linea.con_aparatos.store(true, Ordering::Release);
        }
    }
    linea.cortada.store(false, Ordering::Release);
    linea.sin_reclamar.store(0, Ordering::Relaxed);
    drop(lineas);
    if linea.por_confirmar.load(Ordering::Acquire) == 0 {
        let _ = ioapic::desenmascarar(gsi);
    }
    Ok(linea)
}

// --- Interrupciones de la plataforma ------------------------------------------------------

/// GSI de la SCI (la usa el núcleo).
fn gsi_sci() -> Option<u32> {
    let f = crate::acpi::fadt::fadt()?;
    if f.hw_reducido() {
        // Sin SCI: el campo no vale.
        return None;
    }
    let sci = f.sci_int;
    Some(if sci < 16 { ioapic::gsi_de_irq_isa(sci as u8).0 } else { u32::from(sci) })
}

/// Una línea que declara un aparato ACPI en su `_CRS` (o la de un GED). Si es
/// compartida se suma a las demás de la línea, que deben tener el mismo disparo.
pub(crate) fn linea_declarada(gsi: u32, nivel: bool, baja: bool, exclusiva: bool) -> Result<Arc<InterrupcionUsuario>, Error> {
    if gsi_sci() == Some(gsi) {
        return Err(Error::Ocupado);
    }
    let i = InterrupcionUsuario::nueva(Fuente::Gsi { gsi }, nivel);
    let linea = unir_a_linea(&i, gsi, nivel, baja, exclusiva)?;
    i.estado.lock().linea = Some(linea);
    Ok(i)
}

/// `InterrupcionPlataforma`: una línea del IOAPIC (exclusiva) o un GPE.
pub fn plataforma(p: &PlataformaInterrupcion) -> Result<Arc<InterrupcionUsuario>, Error> {
    match p.tipo {
        0 => {
            let gsi = p.numero;
            if gsi_sci() == Some(gsi) {
                return Err(Error::Ocupado);
            }
            let sobrescritura = crate::acpi::madt::sobrescrituras().find(|s| s.gsi == gsi);
            let nivel = match p.disparo {
                0 => match sobrescritura.map(|s| s.disparo) {
                    Some(Disparo::Nivel) => true,
                    Some(Disparo::Flanco) => false,
                    _ => gsi >= 16,
                },
                1 => false,
                2 => true,
                _ => return Err(Error::ArgumentoInvalido),
            };
            let baja = match p.polaridad {
                0 => match sobrescritura.map(|s| s.polaridad) {
                    Some(Polaridad::Baja) => true,
                    Some(Polaridad::Alta) => false,
                    _ => gsi >= 16,
                },
                1 => false,
                2 => true,
                _ => return Err(Error::ArgumentoInvalido),
            };
            let i = InterrupcionUsuario::nueva(Fuente::Gsi { gsi }, nivel);
            let linea = unir_a_linea(&i, gsi, nivel, baja, true)?;
            i.estado.lock().linea = Some(linea);
            Ok(i)
        }
        1 => {
            if p.disparo != 0 || p.polaridad != 0 {
                return Err(Error::ArgumentoInvalido);
            }
            let i = InterrupcionUsuario::nueva(Fuente::Gpe { numero: p.numero }, true);
            gpe::tomar(p.numero, &i)?;
            Ok(i)
        }
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// GPE de ACPI entregados a modo usuario. `energia` los reclama para esta
/// pieza: su SCI deshabilita el GPE activo y llama a `atender`; el dueño lo
/// vuelve a abrir con `InterrupcionConfirmar` (`rearmar_gpe`).
mod gpe {
    use super::*;
    use crate::energia;

    static TOMADOS: Candado<Vec<(u32, Arc<InterrupcionUsuario>)>> = Candado::new(Vec::new());

    pub(super) fn tomar(numero: u32, i: &Arc<InterrupcionUsuario>) -> Result<(), Error> {
        {
            let mut tomados = TOMADOS.lock();
            if tomados.iter().any(|(n, _)| *n == numero) {
                return Err(Error::Ocupado);
            }
            tomados.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            tomados.push((numero, i.clone()));
        }
        if let Err(e) = energia::reclamar_gpe(numero, atender, 0) {
            quitar(numero);
            return Err(e);
        }
        Ok(())
    }

    /// Lo llama la SCI (interrupciones apagadas) con el GPE ya deshabilitado.
    fn atender(numero: u32, _dato: usize) {
        let i = TOMADOS.lock().iter().find(|(n, _)| *n == numero).map(|(_, i)| i.clone());
        if let Some(i) = i {
            i.disparar();
        }
    }

    pub(super) fn rearmar(numero: u32) -> Result<(), Error> {
        energia::rearmar_gpe(numero)
    }

    /// Devuelve el GPE a `energia` y lo saca de la lista.
    pub(super) fn soltar(numero: u32) {
        if let Err(e) = energia::soltar_gpe(numero) {
            crate::aviso!("aparatos: no se pudo devolver el GPE {:#x} a energia: {:?}", numero, e);
        }
        quitar(numero);
    }

    fn quitar(numero: u32) {
        let quitado = {
            let mut tomados = TOMADOS.lock();
            tomados.iter().position(|(n, _)| *n == numero).map(|p| tomados.swap_remove(p))
        };
        // La referencia se suelta fuera del candado.
        drop(quitado);
    }
}
