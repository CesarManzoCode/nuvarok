//! Avisos asíncronos, excepciones de programas y modo huésped.
//!
//! Un aviso es un número 1..=63 con un dato que se entrega a un hilo (I-011,
//! sección 5). Cada hilo tiene una máscara de 64 bits (el bit 0 siempre
//! puesto) y un conjunto de pendientes; dos avisos iguales pendientes se
//! juntan en uno (se conserva el dato del primero). Si el hilo instaló un
//! manejador (`AvisoConfigurar`), al volver a usuario el núcleo arma un
//! `MarcoAviso` en su pila (o en su pila alterna) y salta al manejador; si
//! no, los avisos quedan pendientes, interrumpen sus esperas con
//! `Interrumpido` y se leen con `AvisoPendientes` y `AvisoTomar`.
//!
//! Las excepciones del procesador que el núcleo no resuelve siguen el orden
//! de `excepciones::excepcion_de_usuario`. El modo huésped está en `huesped`.

pub mod excepciones;
pub mod huesped;
pub mod marco;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};

use comun::arranque::disposicion::USUARIO_FIN;
use comun::llamadas::{Error, estado_hilo};

use crate::cpu::entradas::es_canonica;
use crate::cpu::registros::{self, msr};
use crate::cpu::{MarcoInterrupcion, apic, percpu};
use crate::objetos::Canal;
use crate::sinc::Candado;
use crate::tareas::{self, Hilo, Proceso};

pub use excepciones::excepcion_de_usuario;

/// Mayor número de aviso.
pub const MAX_AVISO: u32 = 63;
/// Rangos de reparo por proceso.
pub const MAX_RANGOS_REPARO: usize = 16;

/// Excepción del procesador en un programa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Excepcion {
    pub vector: u8,
    /// Código de error de la excepción (0 si no tiene).
    pub codigo: u64,
    /// CR2 en fallos de página; la instrucción en las demás.
    pub direccion: u64,
    /// `comun::llamadas::motivo_fallo::*` en fallos de página.
    pub motivo_fallo: u32,
}

/// Bit de un número de aviso válido.
fn bit(numero: u32) -> Result<u64, Error> {
    if numero == 0 || numero > MAX_AVISO {
        return Err(Error::ArgumentoInvalido);
    }
    Ok(1u64 << numero)
}

#[derive(Clone, Copy)]
struct DatoAviso {
    dato: u64,
    remitente: u64,
}

/// Manejador de avisos instalado por un hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manejador {
    pub entrada: u64,
    pub pila: u64,
    pub tamano_pila: u64,
}

/// Estado de avisos de un hilo. Lo guarda `tareas::Hilo` y lo expone con `avisos()`.
pub struct EstadoAvisos {
    mascara: AtomicU64,
    pendientes: AtomicU64,
    expulsion: AtomicBool,
    datos: Candado<[DatoAviso; 64]>,
    manejador: Candado<Option<Manejador>>,
}

impl EstadoAvisos {
    /// Todos los avisos enmascarados, ninguno pendiente, sin manejador.
    pub const fn nuevo() -> EstadoAvisos {
        EstadoAvisos {
            mascara: AtomicU64::new(u64::MAX),
            pendientes: AtomicU64::new(0),
            expulsion: AtomicBool::new(false),
            datos: Candado::new([DatoAviso { dato: 0, remitente: 0 }; 64]),
            manejador: Candado::new(None),
        }
    }

    /// Hay algún aviso pendiente que la máscara no bloquea.
    #[inline]
    pub fn hay_pendiente_no_enmascarado(&self) -> bool {
        self.pendientes.load(Ordering::Acquire) & !self.mascara.load(Ordering::Acquire) != 0
    }

    /// Hay una expulsión del modo huésped pendiente.
    #[inline]
    pub fn expulsion_pendiente(&self) -> bool {
        self.expulsion.load(Ordering::Acquire)
    }

    pub fn mascara(&self) -> u64 {
        self.mascara.load(Ordering::Acquire)
    }

    pub fn pendientes(&self) -> u64 {
        self.pendientes.load(Ordering::Acquire)
    }

    /// Bloquea `bloquear` y después desbloquea `desbloquear`. Devuelve la
    /// máscara anterior. El bit 0 queda siempre puesto.
    pub fn cambiar_mascara(&self, bloquear: u64, desbloquear: u64) -> u64 {
        let mut actual = self.mascara.load(Ordering::Acquire);
        loop {
            let nueva = ((actual | bloquear) & !desbloquear) | 1;
            match self.mascara.compare_exchange_weak(actual, nueva, Ordering::AcqRel, Ordering::Acquire) {
                Ok(anterior) => return anterior,
                Err(visto) => actual = visto,
            }
        }
    }

    /// Fija la máscara entera (bit 0 siempre puesto).
    pub fn fijar_mascara(&self, mascara: u64) {
        self.mascara.store(mascara | 1, Ordering::Release);
    }

    /// Marca un aviso pendiente. Devuelve `true` si no lo estaba.
    fn marcar(&self, numero: u32, dato: u64, remitente: u64) -> Result<bool, Error> {
        let bit = bit(numero)?;
        let mut datos = self.datos.lock();
        let anterior = self.pendientes.fetch_or(bit, Ordering::AcqRel);
        if anterior & bit != 0 {
            return Ok(false);
        }
        datos[numero as usize] = DatoAviso { dato, remitente };
        Ok(true)
    }

    /// Consume el aviso pendiente de menor número dentro de `mascara`.
    /// Devuelve (número, dato, remitente).
    pub fn tomar(&self, mascara: u64) -> Option<(u32, u64, u64)> {
        let datos = self.datos.lock();
        let elegibles = self.pendientes.load(Ordering::Acquire) & mascara & !1;
        if elegibles == 0 {
            return None;
        }
        let numero = elegibles.trailing_zeros();
        self.pendientes.fetch_and(!(1u64 << numero), Ordering::AcqRel);
        let dato = datos[numero as usize];
        Some((numero, dato.dato, dato.remitente))
    }

    /// Instala (o con `entrada == 0` quita) el manejador de avisos.
    pub fn configurar(&self, entrada: u64, pila: u64, tamano_pila: u64) -> Result<(), Error> {
        if entrada == 0 {
            *self.manejador.lock() = None;
            return Ok(());
        }
        if entrada >= USUARIO_FIN {
            return Err(Error::DireccionInvalida);
        }
        if pila != 0 || tamano_pila != 0 {
            let fin = pila.checked_add(tamano_pila).ok_or(Error::DireccionInvalida)?;
            if pila == 0 || tamano_pila == 0 || fin > USUARIO_FIN {
                return Err(Error::DireccionInvalida);
            }
        }
        *self.manejador.lock() = Some(Manejador { entrada, pila, tamano_pila });
        Ok(())
    }

    /// Manejador instalado.
    pub fn manejador(&self) -> Option<Manejador> {
        *self.manejador.lock()
    }

    /// Deja pendiente una expulsión del modo huésped. La barrera es la pareja
    /// de la de `huesped::entrar`: o quien expulsa ve al hilo en modo huésped,
    /// o el hilo ve la expulsión antes de volver a usuario (E-239).
    pub fn pedir_expulsion(&self) {
        self.expulsion.store(true, Ordering::Release);
        fence(Ordering::SeqCst);
    }

    /// Consume la expulsión pendiente, si hay.
    pub fn consumir_expulsion(&self) -> bool {
        self.expulsion.swap(false, Ordering::AcqRel)
    }
}

impl Default for EstadoAvisos {
    fn default() -> EstadoAvisos {
        EstadoAvisos::nuevo()
    }
}

/// Bases de FS y GS que un programa puede pedir: canónicas y en la mitad de usuario.
pub fn validar_bases(fs_base: u64, gs_base: u64) -> Result<(), Error> {
    for base in [fs_base, gs_base] {
        if !es_canonica(base) || base >= USUARIO_FIN {
            return Err(Error::ArgumentoInvalido);
        }
    }
    Ok(())
}

/// Bases de FS y GS de usuario del hilo actual: las que tiene la CPU (el
/// programa puede cambiarlas con `wrfsbase`/`wrgsbase`; dentro del núcleo la
/// base de GS de usuario está en `KERNEL_GS_BASE`). `tareas` las guarda y las
/// repone en cada cambio de hilo.
pub fn bases_actuales() -> (u64, u64) {
    (registros::leer_base_fs(), registros::leer_msr(msr::KERNEL_GS_BASE))
}

/// Carga en la CPU las bases de FS y GS de usuario del hilo actual. Valida
/// con `validar_bases` antes de cambiar nada.
pub fn fijar_bases_actuales(fs_base: u64, gs_base: u64) -> Result<(), Error> {
    cambiar_bases(bases_actuales(), (fs_base, gs_base))
}

/// `fijar_bases_actuales` para quien ya sabe cuáles están cargadas (`cargadas`,
/// de `bases_actuales`): solo escribe las que cambian. El huésped y su anfitrión
/// suelen tener la misma de GS, y escribir su MSR es de lo más caro de la vuelta.
fn cambiar_bases(cargadas: (u64, u64), nuevas: (u64, u64)) -> Result<(), Error> {
    validar_bases(nuevas.0, nuevas.1)?;
    // SEGURIDAD: valores canónicos de la mitad de usuario (validados arriba),
    // así que escribirlos no falla; FS_BASE y KERNEL_GS_BASE solo los usa el
    // programa del hilo actual (el núcleo no usa FS y su GS está en GS_BASE).
    unsafe {
        if nuevas.0 != cargadas.0 {
            registros::escribir_base_fs(nuevas.0);
        }
        if nuevas.1 != cargadas.1 {
            registros::escribir_msr(msr::KERNEL_GS_BASE, nuevas.1);
        }
    }
    Ok(())
}

/// Hace que `hilo` revise sus avisos: lo despierta si duerme (la espera
/// comprueba la causa) y, si corre en otra CPU, la interrumpe para que pase
/// por la vuelta a usuario.
pub(crate) fn revisar(hilo: &Arc<Hilo>) {
    tareas::planificador::despertar(hilo);
    if let Some(cpu) = hilo.cpu_actual()
        && cpu as usize != percpu::indice()
        && let Some(datos) = percpu::de(cpu as usize)
    {
        apic::enviar_ipi(datos.id_apic(), crate::cpu::interrupciones::VECTOR_REVISAR);
    }
}

/// Envía el aviso `numero` con `dato` a `hilo`. `remitente` es el
/// identificador del hilo que lo envía (0 si lo genera el núcleo). Se puede
/// llamar desde una interrupción: no pide memoria ni duerme.
pub fn enviar(hilo: &Arc<Hilo>, numero: u32, dato: u64, remitente: u64) -> Result<(), Error> {
    if hilo.estado() == estado_hilo::TERMINADO {
        return Err(Error::EstadoIncorrecto);
    }
    let avisos = hilo.avisos();
    if avisos.marcar(numero, dato, remitente)? && avisos.mascara() & (1u64 << numero) == 0 {
        revisar(hilo);
    }
    Ok(())
}

/// Elige el hilo de `proceso` que recibe un aviso de proceso: el actual si es
/// de ese proceso y no lo bloquea; si no, el primero vivo que no lo bloquee;
/// si todos lo bloquean, el primero vivo.
pub fn elegir_hilo(proceso: &Arc<Proceso>, numero: u32) -> Result<Arc<Hilo>, Error> {
    let bit = bit(numero)?;
    if let Some(actual) = tareas::hilo_actual_opcional()
        && Arc::ptr_eq(actual.proceso(), proceso)
        && actual.avisos().mascara() & bit == 0
    {
        return Ok(actual);
    }
    let hilos = proceso.hilos()?;
    let vivos = || hilos.iter().filter(|hilo| hilo.estado() != estado_hilo::TERMINADO);
    if let Some(hilo) = vivos().find(|hilo| hilo.avisos().mascara() & bit == 0) {
        return Ok(hilo.clone());
    }
    vivos().next().cloned().ok_or(Error::EstadoIncorrecto)
}

/// Al volver a usuario (lo llama `tareas::al_volver_a_usuario`, con
/// interrupciones apagadas): sale del modo huésped si hay un aviso o una
/// expulsión, y entrega al manejador los avisos que la máscara permite.
/// Habilita interrupciones mientras trabaja y vuelve con ellas apagadas.
pub fn al_volver_a_usuario(marco: &mut MarcoInterrupcion) {
    if !marco.es_usuario() {
        return;
    }
    // SEGURIDAD: nulo, o el hilo actual, que vive mientras corre.
    let Some(actual) = (unsafe { tareas::hilo_actual_crudo().as_ref() }) else {
        return;
    };
    let avisos = actual.avisos();
    let en_huesped = actual.huesped().en_huesped();
    if !avisos.hay_pendiente_no_enmascarado() && !(en_huesped && avisos.expulsion_pendiente()) {
        return;
    }
    // SEGURIDAD: se vuelve a usuario sin candados tomados, en la pila del
    // núcleo del hilo; habilitar interrupciones aquí es lo mismo que durante
    // una llamada. Se apagan de nuevo antes de volver.
    unsafe { crate::cpu::registros::habilitar_interrupciones() };
    if en_huesped {
        if avisos.consumir_expulsion() {
            huesped::salir(marco, comun::llamadas::SalidaHuesped::Expulsado);
        } else if avisos.hay_pendiente_no_enmascarado() {
            huesped::salir(marco, comun::llamadas::SalidaHuesped::Aviso);
        }
    }
    if !actual.huesped().en_huesped() {
        marco::entregar_pendientes(&tareas::hilo_actual(), marco);
    }
    crate::cpu::registros::deshabilitar_interrupciones();
}

/// `AvisoVolver` del hilo actual: restaura el estado del marco de aviso en
/// `direccion`.
pub fn volver(marco: &mut MarcoInterrupcion, direccion: u64) -> Result<(), Error> {
    let hilo = tareas::hilo_actual();
    marco::volver(&hilo, marco, direccion)
}

/// Rango de código con reparo.
#[derive(Clone, Copy, Debug, Default)]
struct RangoReparo {
    inicio: u64,
    fin: u64,
    /// 0 = ranura libre.
    reparo: u64,
}

/// Rangos de reparo de un proceso (`RangoReparo`). Lo guarda `tareas::Proceso`.
pub struct RangosReparo {
    rangos: Candado<[RangoReparo; MAX_RANGOS_REPARO]>,
}

impl RangosReparo {
    pub const fn nuevo() -> RangosReparo {
        RangosReparo { rangos: Candado::new([RangoReparo { inicio: 0, fin: 0, reparo: 0 }; MAX_RANGOS_REPARO]) }
    }

    /// Registra `[inicio, fin)` con su `reparo`; con `reparo == 0` quita el
    /// rango `[inicio, fin)`. Un rango nuevo no puede pisar a otro.
    pub fn fijar(&self, inicio: u64, fin: u64, reparo: u64) -> Result<(), Error> {
        if inicio >= fin || fin > USUARIO_FIN || reparo >= USUARIO_FIN {
            return Err(Error::ArgumentoInvalido);
        }
        let mut rangos = self.rangos.lock();
        let mismo = rangos.iter().position(|r| r.reparo != 0 && r.inicio == inicio && r.fin == fin);
        if reparo == 0 {
            let posicion = mismo.ok_or(Error::NoEncontrado)?;
            rangos[posicion] = RangoReparo::default();
            return Ok(());
        }
        if let Some(posicion) = mismo {
            rangos[posicion].reparo = reparo;
            return Ok(());
        }
        if rangos.iter().any(|r| r.reparo != 0 && r.inicio < fin && inicio < r.fin) {
            return Err(Error::YaExiste);
        }
        let libre = rangos.iter().position(|r| r.reparo == 0).ok_or(Error::SinRecursos)?;
        rangos[libre] = RangoReparo { inicio, fin, reparo };
        Ok(())
    }

    /// Reparo del rango que contiene `rip`.
    pub fn buscar(&self, rip: u64) -> Option<u64> {
        let rangos = self.rangos.lock();
        rangos.iter().find(|r| r.reparo != 0 && (r.inicio..r.fin).contains(&rip)).map(|r| r.reparo)
    }
}

impl Default for RangosReparo {
    fn default() -> RangosReparo {
        RangosReparo::nuevo()
    }
}

/// Reparo para un fallo de página sin resolver en `rip` de `proceso` (lo usa
/// `memoria::fallo`: continúa en el reparo con `rax = -DireccionInvalida`).
pub fn buscar_reparo(proceso: &Proceso, rip: u64) -> Option<u64> {
    proceso.rangos_reparo().buscar(rip)
}

/// Canales de excepciones de un proceso, hilo o grupo. El núcleo guarda su
/// extremo; el programa recibe el otro. Una ranura cuyo extremo de programa
/// se cerró cuenta como vacía.
pub struct CanalesExcepcion {
    depurador: Candado<Option<Arc<Canal>>>,
    normal: Candado<Option<Arc<Canal>>>,
}

impl CanalesExcepcion {
    pub const fn nuevo() -> CanalesExcepcion {
        CanalesExcepcion { depurador: Candado::new(None), normal: Candado::new(None) }
    }

    fn ranura(&self, depurador: bool) -> &Candado<Option<Arc<Canal>>> {
        if depurador { &self.depurador } else { &self.normal }
    }

    /// Crea el canal de la ranura y devuelve el extremo del programa.
    /// `YaExiste` si la ranura tiene un canal vivo.
    pub fn crear(&self, depurador: bool) -> Result<Arc<Canal>, Error> {
        let (nucleo, programa) = Canal::crear_par()?;
        let anterior = {
            let mut ranura = self.ranura(depurador).lock();
            if ranura.as_ref().is_some_and(|canal| canal_vivo(canal)) {
                return Err(Error::YaExiste);
            }
            ranura.replace(nucleo)
        };
        drop(anterior);
        Ok(programa)
    }

    /// Extremo del núcleo de la ranura, si el programa no cerró el suyo.
    pub fn obtener(&self, depurador: bool) -> Option<Arc<Canal>> {
        self.ranura(depurador).lock().as_ref().filter(|canal| canal_vivo(canal)).cloned()
    }

    /// Suelta los dos canales (fin del dueño).
    pub fn cerrar(&self) {
        let depurador = self.depurador.lock().take();
        let normal = self.normal.lock().take();
        drop(depurador);
        drop(normal);
    }
}

impl Default for CanalesExcepcion {
    fn default() -> CanalesExcepcion {
        CanalesExcepcion::nuevo()
    }
}

fn canal_vivo(canal: &Canal) -> bool {
    use crate::objetos::Objeto;
    canal.senales().estado() & comun::llamadas::senales::PAR_CERRADO == 0
}
