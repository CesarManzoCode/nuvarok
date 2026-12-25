//! Objeto `ProcesadorVirtual`: una CPU de una máquina virtual.
//!
//! Cada procesador virtual tiene lo propio de su fabricante (`Respaldo`), su
//! área vectorial y el estado que el núcleo le agrega (`Comun`: XCR0,
//! TSC_AUX, SPEC_CTRL, evento por inyectar). Lo corre y lo lee o escribe solo
//! el hilo que lo creó; desde cualquier hilo se le piden interrupciones o se
//! lo expulsa.
//!
//! # Entrada y salida del invitado (zona protegida)
//! `ciclo_interno` corre con interrupciones apagadas y el estado vectorial
//! del invitado cargado; nada en él duerme ni cambia de hilo. Cada vuelta:
//! publica la CPU en la máquina → retiene los eventos (AMD) → revisa
//! expulsión, avisos, terminación, suspensión y reprogramación → vaciado del
//! TLB e inyección → XCR0 del invitado → `Respaldo::entrar` → XCR0 del
//! anfitrión → retira la CPU de la máquina → suelta los eventos → abre IF una
//! instrucción para que se atiendan las interrupciones del anfitrión que
//! sacaron al invitado → atiende la salida. Las salidas que el núcleo
//! resuelve sin dormir siguen en el ciclo; un fallo de la tabla anidada que
//! hay que llenar, o lo que el respaldo deja para `completar`, sale del
//! ciclo, se resuelve (puede dormir) y se vuelve a entrar; lo demás va al
//! usuario.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering, fence};

use comun::llamadas::{Error, SalidaInvitado, TipoObjeto, derechos, senales};

use super::formatos::{evento, salida};
use super::interfaz::{
    ControlInvitado, DetalleSalida, EventosInvitado, RegistrosInvitado, SistemaInvitado, TAMANO_MAPA_MSR, control,
    estado, interrupcion,
};
use super::maquina::{Fallo, Maquina};
use super::numeracion::Asid;
use super::respaldo::{Cola, Comun, Motivo, Respaldo, Vuelta, xcr0_valido};
use super::{activacion, anfitrion};
use crate::cpu::fpu::{self, AreaVectorial};
use crate::cpu::interrupciones::VECTOR_REVISAR;
use crate::cpu::registros::{self, efer};
use crate::cpu::{apic, caracteristicas, percpu};
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::tareas::{self, Hilo};

/// Bits de `ControlInvitado::excepciones` que no se aceptan.
const EXCEPCIONES_PROHIBIDAS: u32 = (1 << 2) | (1 << 9) | (1 << 18);
/// Primer vector de interrupción externa que se acepta.
const VECTOR_MINIMO: u64 = 16;
/// Bits de RFLAGS que existen (el resto debe ser cero).
const RFLAGS_VALIDOS: u64 = 0x003F_7FD7;
/// Bits de EFER que el invitado puede tener (SVME lo pone el núcleo).
const EFER_VALIDOS: u64 = efer::SCE | efer::LME | efer::LMA | efer::NXE;

/// Un lugar en la cuenta de procesadores de la máquina (se devuelve al soltarlo).
struct Cupo(Arc<Maquina>);

impl Drop for Cupo {
    fn drop(&mut self) {
        self.0.restar_procesador();
    }
}

/// Estado que solo toca el hilo dueño con `en_uso` tomado.
struct EstadoProcesador {
    comun: Comun,
    /// Lo propio del fabricante: estructura de control, registros y entrada.
    respaldo: Box<dyn Respaldo>,
    area_invitado: AreaVectorial,
    /// Lugar donde se guarda el estado vectorial del hilo mientras corre el invitado.
    area_anfitrion: AreaVectorial,
}

/// Procesador virtual.
pub struct ProcesadorVirtual {
    id: u64,
    senales: Senales,
    /// Identificador del hilo que lo creó, el único que lo corre y lo lee o escribe.
    dueno: u64,
    en_uso: AtomicBool,
    cola: Cola,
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

impl ProcesadorVirtual {
    /// Procesador virtual nuevo de `maquina`, en modo real con
    /// CS.base = `entrada & !0xFFFF` e IP = `entrada & 0xFFFF` (con
    /// `entrada = 0xFFFF_FFF0` queda como una CPU recién reiniciada).
    pub fn crear(maquina: Arc<Maquina>, entrada: u64) -> Result<Arc<ProcesadorVirtual>, Error> {
        let soporte = activacion::soporte()?;
        if entrada > u64::from(u32::MAX) {
            return Err(Error::ArgumentoInvalido);
        }
        let hilo = tareas::hilo_actual();
        let grupo = hilo.proceso().grupo().clone();
        maquina.sumar_procesador()?;
        let cupo = Cupo(maquina);
        let mut mapa_pedido = Vec::new();
        mapa_pedido.try_reserve_exact(TAMANO_MAPA_MSR).map_err(|_| Error::SinMemoria)?;
        mapa_pedido.resize(TAMANO_MAPA_MSR, 0);
        let comun = Comun {
            control: ControlInvitado { instrucciones: control::INICIAL, ..ControlInvitado::default() },
            mapa_pedido,
            xcr0: fpu::XCR0_X87,
            tsc_aux: 0,
            spec_ctrl: 0,
            asid: Asid::default(),
            generacion_vista: 0,
            vaciar_tlb: true,
            inyectar: 0,
            detalle: DetalleSalida::default(),
        };
        let mut respaldo = soporte.crear_respaldo(&cupo.0, grupo, entrada)?;
        respaldo.aplicar_control(&comun.control)?;
        respaldo.aplicar_mapa_msr(&comun.mapa_pedido, &soporte.capacidades());
        let est = EstadoProcesador {
            comun,
            respaldo,
            area_invitado: AreaVectorial::nueva()?,
            area_anfitrion: AreaVectorial::nueva()?,
        };
        Ok(Arc::new(ProcesadorVirtual {
            id: nuevo_id(),
            senales: Senales::new(0),
            cupo,
            dueno: hilo.id(),
            en_uso: AtomicBool::new(false),
            cola: Cola::vacia(),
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

    /// Deja `SENALADO` activo mientras haya interrupciones o NMI pendientes.
    fn actualizar_senal(&self) {
        self.senales.limpiar(senales::SENALADO);
        if self.cola.hay() {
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
                self.cola.pedir(valor);
                self.senales.activar(senales::SENALADO);
            }
            interrupcion::NMI => {
                self.cola.pedir_nmi();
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
        activacion::soporte()?;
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
            let motivo = match est.respaldo.completar(&mut est.comun, self.maquina(), self.id) {
                Ok(None) => self.ciclo_interno(est, &hilo),
                Ok(Some(motivo)) => Ok(motivo),
                Err(error) => Err(error),
            };
            match motivo {
                Err(error) => break Err(error),
                Ok(Motivo::SinSoporte) => break Err(Error::NoSoportado),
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
        let d = &est.comun.detalle;
        if d.codigo == salida::INVALIDO {
            crate::aviso!(
                "virtualizacion: el procesador rechazó el estado del procesador virtual {} (máquina {}); vuelve al usuario con código {:#x}",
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

    /// Motivo para no entrar al invitado, con los eventos retenidos.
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
    fn ciclo_interno(&self, est: &mut EstadoProcesador, hilo: &Hilo) -> Result<Motivo, Error> {
        let interrupciones = registros::apagar_interrupciones();
        let cpu = percpu::indice();
        let maquina: &Maquina = self.maquina();
        let EstadoProcesador { comun, respaldo, area_invitado, area_anfitrion } = est;
        if let Err(error) = respaldo.empezar(comun, maquina, cpu) {
            registros::restaurar_interrupciones(interrupciones);
            return Err(error);
        }
        let con_xsave = caracteristicas().xsave;
        let xcr0_anfitrion = fpu::xcr0();

        area_anfitrion.guardar();
        area_invitado.restaurar();

        let motivo = loop {
            maquina.en_invitado().poner(cpu);
            self.cpu_en_invitado.store(cpu as u32 + 1, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            respaldo.retener();
            if let Some(m) = self.motivo_para_no_entrar(hilo) {
                self.cpu_en_invitado.store(0, Ordering::Release);
                maquina.en_invitado().quitar(cpu);
                respaldo.soltar();
                break m;
            }
            let generacion = maquina.generacion_anidada();
            respaldo.preparar(comun, &self.cola, cpu, generacion);

            let cambiar_xcr0 = con_xsave && comun.xcr0 != xcr0_anfitrion;
            if cambiar_xcr0 {
                // SEGURIDAD: CR4.OSXSAVE activo (hay XSAVE); `xcr0_valido` comprobó el valor.
                unsafe { registros::escribir_xcr0(comun.xcr0) };
            }
            respaldo.entrar(comun);
            if cambiar_xcr0 {
                // SEGURIDAD: el XCR0 de siempre del anfitrión.
                unsafe { registros::escribir_xcr0(xcr0_anfitrion) };
            }
            self.cpu_en_invitado.store(0, Ordering::Release);
            maquina.en_invitado().quitar(cpu);
            respaldo.soltar();
            anfitrion::atender_interrupciones();

            let vuelta = Vuelta { maquina, procesador: self.id, cpu, generacion };
            if let Some(m) = respaldo.atender_salida(comun, &vuelta) {
                break m;
            }
        };

        respaldo.terminar();
        area_invitado.guardar();
        area_anfitrion.restaurar();
        registros::restaurar_interrupciones(interrupciones);
        Ok(motivo)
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
        self.con_estado(|est| est.respaldo.leer_generales())
    }

    /// RFLAGS solo con bits que existen (el bit 1 se pone solo).
    pub fn escribir_generales(&self, g: &RegistrosInvitado) -> Result<(), Error> {
        if g.rflags & !RFLAGS_VALIDOS != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| est.respaldo.escribir_generales(g))
    }

    pub fn leer_sistema(&self) -> Result<SistemaInvitado, Error> {
        self.con_estado(|est| est.respaldo.leer_sistema(&est.comun))
    }

    /// Escribe el estado de sistema; vacía el TLB del invitado en la próxima entrada.
    pub fn escribir_sistema(&self, s: &SistemaInvitado) -> Result<(), Error> {
        let capacidades = activacion::soporte()?.capacidades();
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
            && s.spec_ctrl & !capacidades.bits_spec_ctrl == 0
            && (capacidades.spec_ctrl || s.spec_ctrl == 0);
        if !valido {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| est.respaldo.escribir_sistema(&mut est.comun, s))?
    }

    pub fn leer_control(&self) -> Result<ControlInvitado, Error> {
        self.con_estado(|est| est.comun.control)
    }

    pub fn escribir_control(&self, c: &ControlInvitado) -> Result<(), Error> {
        if c.excepciones & EXCEPCIONES_PROHIBIDAS != 0 || c.instrucciones & !control::TODAS != 0 || c._relleno != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        self.con_estado(|est| -> Result<(), Error> {
            est.respaldo.aplicar_control(c)?;
            est.comun.control = *c;
            Ok(())
        })?
    }

    pub fn leer_eventos(&self) -> Result<EventosInvitado, Error> {
        self.con_estado(|est| {
            let (nmi_bloqueadas, sombra) = est.respaldo.bloqueos();
            EventosInvitado {
                inyectar: est.comun.inyectar,
                pendientes: self.cola.copiar(),
                nmi_pendiente: u32::from(self.cola.hay_nmi()),
                nmi_bloqueadas: u32::from(nmi_bloqueadas),
                sombra: u32::from(sombra),
                _relleno: 0,
            }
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
            est.comun.inyectar = e.inyectar;
            self.cola.reemplazar(&e.pendientes, e.nmi_pendiente != 0);
            est.respaldo.fijar_bloqueos(e.nmi_bloqueadas != 0, e.sombra != 0);
        })?;
        self.actualizar_senal();
        Ok(())
    }

    pub fn leer_salida(&self) -> Result<DetalleSalida, Error> {
        self.con_estado(|est| est.comun.detalle)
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
            copia.extend_from_slice(est.respaldo.mapa_msr());
            Ok(copia)
        })?
    }

    /// Reemplaza el mapa de MSR pedido (8 KiB).
    pub fn escribir_mapa_msr(&self, datos: &[u8]) -> Result<(), Error> {
        if datos.len() != TAMANO_MAPA_MSR {
            return Err(Error::ArgumentoInvalido);
        }
        let capacidades = activacion::soporte()?.capacidades();
        self.con_estado(|est| {
            est.comun.mapa_pedido.copy_from_slice(datos);
            est.respaldo.aplicar_mapa_msr(datos, &capacidades);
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
