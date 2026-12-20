//! Transporte del depurador entregado a modo usuario (I-030).
//!
//! Un programa con un recurso `Depuracion` se conecta (`DepuracionConectar`)
//! y recibe un objeto `TransporteDepuracion`. Desde entonces el depurador
//! habla también por él: los bytes del protocolo remoto de gdb o del monitor
//! entran por `DepuracionIntercambiar` a un anillo de entrada y salen por un
//! anillo de salida. El puerto serie sigue como estaba.
//!
//! - **Con la máquina en marcha** los paquetes completos los atiende la misma
//!   llamada del transporte, en la CPU que llama (`super::atender_en_marcha`):
//!   leer y escribir memoria, poner y quitar puntos, consultas, registros de
//!   esa CPU en ese momento y Ctrl-C.
//! - **Una parada por el transporte** detiene solo a la CPU que se detuvo: las
//!   demás siguen corriendo para que el programa del transporte, el servicio
//!   de red y su manejador puedan pasar los bytes. La CPU detenida atiende el
//!   protocolo leyendo el anillo de entrada, con las interrupciones apagadas,
//!   y mientras espera atiende las llamadas remotas que le lleguen
//!   (invalidaciones de TLB).
//! - **Señal de vida**: cada intercambio la renueva. Si durante una parada el
//!   programa no llama en `ESPERA_LATIDO_NS` (el núcleo ya no puede correrlo:
//!   la CPU detenida tiene algo que él necesita, o él mismo no corre), la
//!   parada vuelve al puerto serie y lo dice en pantalla.
//! - **Si el núcleo cae**, el transporte queda caído para siempre
//!   (`al_caer`) y la pantalla de fallo lo dice.
//!
//! - **Por la red, solo si el usuario lo pide**: un transporte que va a salir
//!   por la red se conecta con el bit `modo_depurador::RED`, y el núcleo solo
//!   lo acepta con la opción de arranque `depuracion_red=<clave>`
//!   (`leer_opcion_red`); entonces le entrega la clave, con la que el
//!   programa autentica cada datagrama. Sin la opción, como un Linux normal,
//!   el depurador del núcleo no se expone por la red. La clave no se escribe
//!   nunca en el registro ni en la pantalla.
//!
//! Exclusión: los anillos tienen un solo productor y un solo consumidor por
//! sentido. Del lado del programa, una sola llamada a la vez (`EN_LLAMADA`).
//! Del lado del núcleo, o atiende la llamada en marcha (`ATENDIENDO` = su CPU)
//! o atiende la CPU de la parada (`SESION`), nunca las dos: la llamada marca
//! `ATENDIENDO` y después mira `SESION`; la parada marca `SESION` y después
//! espera a que `ATENDIENDO` se suelte (los dos con orden secuencial).

use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use comun::llamadas::senales as bits;
use comun::llamadas::{Error, MAX_CLAVE_DEPURACION_RED, MIN_CLAVE_DEPURACION_RED, TipoObjeto, derechos, modo_depurador};

use crate::cpu::ipi;
use crate::cpu::percpu::{self, MascaraCpus};
use crate::cpu::registros;
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::reloj::{self, Temporizador};
use crate::opciones;
use crate::sinc::{Candado, Una};

use super::{NINGUNA, SESION};

/// Bytes del anillo de entrada (del programa al depurador).
const CAPACIDAD_ENTRADA: usize = 16 * 1024;
/// Bytes del anillo de salida (del depurador al programa).
const CAPACIDAD_SALIDA: usize = 64 * 1024;
/// Sin un intercambio en este plazo durante una parada, el transporte se da
/// por perdido y la parada vuelve al puerto serie.
pub(super) const ESPERA_LATIDO_NS: u64 = 3_000_000_000;
/// Cada cuánto duerme un intercambio que espera salida.
const PASO_ESPERA_NS: u64 = 1_000_000;

// --- Anillos ---------------------------------------------------------------------------------

/// Anillo de bytes con un productor y un consumidor. `escritos` y `leidos`
/// cuentan bytes desde el principio (con vuelta), así que ocupado =
/// escritos - leídos.
pub(super) struct Anillo<const N: usize> {
    bytes: UnsafeCell<[u8; N]>,
    escritos: AtomicUsize,
    leidos: AtomicUsize,
}

// SEGURIDAD: un solo productor escribe en `[escritos, leidos + N)` y publica
// con `escritos` (liberar); un solo consumidor lee en `[leidos, escritos)` y
// libera con `leidos`. Nunca tocan el mismo byte a la vez.
unsafe impl<const N: usize> Sync for Anillo<N> {}

impl<const N: usize> Anillo<N> {
    const fn nuevo() -> Anillo<N> {
        Anillo { bytes: UnsafeCell::new([0; N]), escritos: AtomicUsize::new(0), leidos: AtomicUsize::new(0) }
    }

    pub(super) fn ocupado(&self) -> usize {
        self.escritos.load(Ordering::Acquire).wrapping_sub(self.leidos.load(Ordering::Acquire))
    }

    pub(super) fn libre(&self) -> usize {
        N - self.ocupado()
    }

    /// Productor: agrega lo que quepa; devuelve cuántos bytes agregó.
    fn poner(&self, datos: &[u8]) -> usize {
        let escritos = self.escritos.load(Ordering::Relaxed);
        let cuantos = datos.len().min(self.libre());
        let base = self.bytes.get().cast::<u8>();
        for (i, &byte) in datos[..cuantos].iter().enumerate() {
            // SEGURIDAD: la posición está libre (ver `Sync`) y dentro del arreglo.
            unsafe { base.add(escritos.wrapping_add(i) % N).write(byte) };
        }
        self.escritos.store(escritos.wrapping_add(cuantos), Ordering::Release);
        cuantos
    }

    /// Consumidor: el byte `i` desde el primero sin leer, sin sacarlo.
    pub(super) fn mirar(&self, i: usize) -> Option<u8> {
        if i >= self.ocupado() {
            return None;
        }
        let leidos = self.leidos.load(Ordering::Relaxed);
        // SEGURIDAD: la posición está ocupada (publicada por el productor).
        Some(unsafe { self.bytes.get().cast::<u8>().add(leidos.wrapping_add(i) % N).read() })
    }

    /// Consumidor: descarta los `n` primeros bytes.
    pub(super) fn descartar(&self, n: usize) {
        let n = n.min(self.ocupado());
        self.leidos.fetch_add(n, Ordering::Release);
    }

    /// Consumidor: saca un byte.
    fn sacar(&self) -> Option<u8> {
        let byte = self.mirar(0)?;
        self.descartar(1);
        Some(byte)
    }

    /// Consumidor: saca hasta llenar `destino`.
    fn sacar_en(&self, destino: &mut [u8]) -> usize {
        let cuantos = destino.len().min(self.ocupado());
        for (i, lugar) in destino[..cuantos].iter_mut().enumerate() {
            *lugar = self.mirar(i).unwrap_or(0);
        }
        self.descartar(cuantos);
        cuantos
    }

    /// Consumidor: descarta todo.
    fn vaciar(&self) {
        self.descartar(self.ocupado());
    }
}

pub(super) static ENTRADA: Anillo<CAPACIDAD_ENTRADA> = Anillo::nuevo();
static SALIDA: Anillo<CAPACIDAD_SALIDA> = Anillo::nuevo();

// --- Estado ----------------------------------------------------------------------------------

/// Identificador del transporte conectado, 0 si no hay.
static CONECTADO: AtomicU64 = AtomicU64::new(0);
/// Proceso del programa que lo conectó (para mostrarlo).
static PROCESO: AtomicU64 = AtomicU64::new(0);
/// Protocolo que habla el transporte (`modo_depurador`).
static MODO: AtomicU32 = AtomicU32::new(modo_depurador::GDB);
/// TSC del último intercambio.
static LATIDO: AtomicU64 = AtomicU64::new(0);
/// El núcleo cayó: el programa ya no correrá.
static CAIDO: AtomicBool = AtomicBool::new(false);
/// Una llamada de intercambio en curso (del lado del programa, una a la vez).
static EN_LLAMADA: AtomicBool = AtomicBool::new(false);
/// CPU que atiende paquetes dentro de una llamada (máquina en marcha), o `NINGUNA`.
static ATENDIENDO: AtomicUsize = AtomicUsize::new(NINGUNA);
/// La CPU de la parada puede activar la señal del objeto (estaba con
/// interrupciones encendidas al detenerse: no tiene ningún candado giratorio).
static SENALAR_SEGURO: AtomicBool = AtomicBool::new(false);
/// El objeto conectado, para activar su señal.
static OBJETO: Candado<Option<Arc<Transporte>>> = Candado::new(None);
/// Temporizador que detiene una CPU a pedido de Ctrl-C por el transporte.
static PARADA_PEDIDA: Temporizador = Temporizador::new();

/// El transporte conectado sale por la red (`modo_depurador::RED`).
static POR_RED: AtomicBool = AtomicBool::new(false);

/// Clave de la depuración por red (opción de arranque `depuracion_red`).
struct ClaveRed {
    bytes: [u8; MAX_CLAVE_DEPURACION_RED],
    largo: usize,
}

/// Puesta solo si el usuario encendió la depuración por red con una clave válida.
static CLAVE_RED: Una<ClaveRed> = Una::new();

// Contadores (para el registro y la prueba).
static BYTES_ENTRADA: AtomicU64 = AtomicU64::new(0);
static BYTES_SALIDA: AtomicU64 = AtomicU64::new(0);

/// El objeto del transporte.
pub struct Transporte {
    id: u64,
    senales: Senales,
}

impl Objeto for Transporte {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::TransporteDepuracion
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        desconectar(self);
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::TRANSFERIR | derechos::LEER | derechos::ESCRIBIR | derechos::ESPERAR | derechos::LEER_PROPIEDADES
    }
}

/// Si hay un transporte conectado y el núcleo no cayó.
pub(super) fn conectado() -> bool {
    CONECTADO.load(Ordering::Acquire) != 0 && !CAIDO.load(Ordering::Acquire)
}

/// Si hubo un transporte conectado hasta que el núcleo cayó.
pub(super) fn estuvo_conectado() -> bool {
    CONECTADO.load(Ordering::Acquire) != 0
}

/// Protocolo que habla el transporte.
pub(super) fn modo() -> u32 {
    MODO.load(Ordering::Acquire)
}

/// Cambia el protocolo (orden `gdb` del monitor).
pub(super) fn cambiar_modo(modo: u32) {
    MODO.store(modo, Ordering::Release);
}

/// Proceso del programa conectado.
pub(super) fn proceso() -> u64 {
    PROCESO.load(Ordering::Relaxed)
}

fn latido_fresco() -> bool {
    let limite = match reloj::frecuencia_tsc() {
        0 => ESPERA_LATIDO_NS.saturating_mul(3),
        _ => reloj::ns_a_tsc(ESPERA_LATIDO_NS),
    };
    registros::leer_tsc().wrapping_sub(LATIDO.load(Ordering::Acquire)) <= limite
}

/// Lee la opción de arranque `depuracion_red=<clave>`. Sin ella (o con `no`,
/// `0`, `false`) la depuración por red queda apagada: ningún transporte con
/// `modo_depurador::RED` se acepta. Una clave fuera de
/// `MIN_CLAVE_DEPURACION_RED..=MAX_CLAVE_DEPURACION_RED` bytes la deja apagada
/// y lo dice. La clave misma no se muestra nunca. La llama `iniciar`.
pub(super) fn leer_opcion_red() {
    let Some(valor) = opciones::opcion("depuracion_red") else {
        if opciones::bandera("depuracion_red") {
            crate::aviso!(
                "depurador: la opción depuracion_red va sin clave (se escribe depuracion_red=<clave>, de {} a {} bytes): la depuración por red queda apagada",
                MIN_CLAVE_DEPURACION_RED,
                MAX_CLAVE_DEPURACION_RED
            );
        }
        return;
    };
    if matches!(valor, "no" | "0" | "false") {
        return;
    }
    let largo = valor.len();
    if !(MIN_CLAVE_DEPURACION_RED..=MAX_CLAVE_DEPURACION_RED).contains(&largo) {
        crate::aviso!(
            "depurador: la clave de la opción depuracion_red tiene {} bytes y hacen falta de {} a {}: la depuración por red queda apagada",
            largo,
            MIN_CLAVE_DEPURACION_RED,
            MAX_CLAVE_DEPURACION_RED
        );
        return;
    }
    let mut bytes = [0u8; MAX_CLAVE_DEPURACION_RED];
    bytes[..largo].copy_from_slice(valor.as_bytes());
    if CLAVE_RED.iniciar(ClaveRed { bytes, largo }).is_ok() {
        crate::info!(
            "depurador: depuración por red encendida por la opción depuracion_red (clave de {} bytes; cada datagrama va autenticado con ella)",
            largo
        );
    }
}

/// La clave de la depuración por red, si el usuario la encendió.
pub(crate) fn clave_red() -> Option<&'static [u8]> {
    CLAVE_RED.intentar_obtener().map(|c| &c.bytes[..c.largo])
}

/// Conecta un transporte nuevo. `modo` es `MONITOR` o `GDB`, con el bit
/// `RED` si va a salir por la red (solo con la opción `depuracion_red`).
pub(crate) fn conectar(modo: u32) -> Result<Arc<Transporte>, Error> {
    let por_red = modo & modo_depurador::RED != 0;
    let modo = modo & !modo_depurador::RED;
    if modo != modo_depurador::MONITOR && modo != modo_depurador::GDB {
        return Err(Error::ArgumentoInvalido);
    }
    if por_red && clave_red().is_none() {
        return Err(Error::NoEncontrado);
    }
    if CAIDO.load(Ordering::Acquire) || crate::fallos::en_curso() {
        return Err(Error::EstadoIncorrecto);
    }
    let objeto = Arc::new(Transporte { id: nuevo_id(), senales: Senales::new(0) });
    if CONECTADO.compare_exchange(0, objeto.id, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Err(Error::YaExiste);
    }
    // Ninguna parada usa los anillos mientras no hay transporte (una parada
    // solo va por el transporte si `CONECTADO` ya estaba puesto).
    ENTRADA.vaciar();
    SALIDA.vaciar();
    MODO.store(modo, Ordering::Release);
    POR_RED.store(por_red, Ordering::Release);
    LATIDO.store(registros::leer_tsc(), Ordering::Release);
    let proceso = crate::tareas::proceso_actual().map_or(0, |p| p.id());
    PROCESO.store(proceso, Ordering::Relaxed);
    super::gdb::olvidar_conexion();
    *OBJETO.lock() = Some(objeto.clone());
    crate::info!(
        "depurador: transporte de modo usuario conectado (proceso {}, protocolo {}{}); el puerto serie sigue como estaba",
        proceso,
        super::nombre_modo(modo),
        if por_red { ", sale por la red con la clave de la opción depuracion_red" } else { "" }
    );
    Ok(objeto)
}

/// Desconecta el transporte si es el conectado. Si el depurador no estaba
/// encendido por opción, quita los puntos que se pusieron por el transporte.
pub(crate) fn desconectar(objeto: &Transporte) {
    if CONECTADO.compare_exchange(objeto.id, 0, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    // Una parada por el transporte en curso nota `CONECTADO` en 0 y vuelve al
    // puerto serie; la llamada en marcha ya terminó (la manija se cerró).
    OBJETO.lock().take();
    super::gdb::olvidar_conexion();
    if super::modo() == modo_depurador::APAGADO && SESION.load(Ordering::Acquire) == NINGUNA {
        super::puntos::quitar_todos();
        super::sincronizar_puntos();
    }
    crate::info!(
        "depurador: transporte de modo usuario desconectado (proceso {}; {} bytes recibidos, {} enviados)",
        PROCESO.load(Ordering::Relaxed),
        BYTES_ENTRADA.load(Ordering::Relaxed),
        BYTES_SALIDA.load(Ordering::Relaxed)
    );
}

/// `DepuracionIntercambiar`: entrega `entrada` al depurador y saca su salida.
/// Devuelve (bytes tomados de `entrada`, bytes escritos en `salida`).
pub(crate) fn intercambiar(
    objeto: &Transporte,
    entrada: &[u8],
    salida: &mut [u8],
    espera_ns: u64,
) -> Result<(usize, usize), Error> {
    if CONECTADO.load(Ordering::Acquire) != objeto.id {
        return Err(Error::ParCerrado);
    }
    if CAIDO.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    if EN_LLAMADA.swap(true, Ordering::AcqRel) {
        return Err(Error::DebeEsperar);
    }
    let estado = registros::apagar_interrupciones();
    let yo = percpu::indice();
    ATENDIENDO.store(yo, Ordering::SeqCst);
    LATIDO.store(registros::leer_tsc(), Ordering::Release);
    let tomados = ENTRADA.poner(entrada);
    BYTES_ENTRADA.fetch_add(tomados as u64, Ordering::Relaxed);
    if SESION.load(Ordering::SeqCst) == NINGUNA {
        super::atender_en_marcha();
    }
    ATENDIENDO.store(NINGUNA, Ordering::SeqCst);
    registros::restaurar_interrupciones(estado);

    // Sin salida todavía: se espera un poco (la CPU de una parada contesta).
    if SALIDA.ocupado() == 0 && espera_ns > 0 && registros::interrupciones_habilitadas() {
        let inicio = reloj::monotonico();
        let espera = i64::try_from(espera_ns).unwrap_or(i64::MAX);
        while SALIDA.ocupado() == 0 && reloj::monotonico().saturating_sub(inicio) < espera {
            crate::tareas::espera::dormir_ns(PASO_ESPERA_NS);
            LATIDO.store(registros::leer_tsc(), Ordering::Release);
        }
    }
    let entregados = SALIDA.sacar_en(salida);
    BYTES_SALIDA.fetch_add(entregados as u64, Ordering::Relaxed);
    if SALIDA.ocupado() == 0 {
        objeto.senales.limpiar(bits::LEGIBLE);
    } else {
        objeto.senales.activar(bits::LEGIBLE);
    }
    EN_LLAMADA.store(false, Ordering::Release);
    Ok((tomados, entregados))
}

// --- Para el depurador ---------------------------------------------------------------------

/// Si la CPU `yo` está atendiendo paquetes dentro de una llamada del transporte.
pub(super) fn procesando_en(yo: usize) -> bool {
    ATENDIENDO.load(Ordering::SeqCst) == yo
}

/// La CPU `yo` acaba de tomar la parada: espera a que termine una llamada
/// del transporte que esté atendiendo paquetes en otra CPU, atendiendo
/// mientras tanto las llamadas remotas (esa llamada puede estar esperando a
/// esta CPU para serializar o recargar los puntos).
pub(super) fn esperar_llamada_en_curso(yo: usize) {
    loop {
        let cpu = ATENDIENDO.load(Ordering::SeqCst);
        if cpu == NINGUNA || cpu == yo {
            return;
        }
        ipi::atender_llamadas_pendientes();
        registros::pausa();
    }
}

/// Si una parada que empieza ahora puede atenderse por el transporte: hay
/// uno conectado, el núcleo no cayó, el programa dio señal de vida hace poco
/// y hay otra CPU en línea que lo pueda correr.
pub(super) fn puede_atender_parada() -> bool {
    conectado() && !crate::fallos::en_curso() && latido_fresco() && MascaraCpus::en_linea().cantidad() >= 2
}

/// Una parada por el transporte empieza. `senalar` dice si esta CPU puede
/// activar la señal del objeto (no tiene candados giratorios).
pub(super) fn al_detenerse(senalar: bool) {
    SENALAR_SEGURO.store(senalar, Ordering::Release);
    avisar();
}

/// Terminó la parada por el transporte.
pub(super) fn al_seguir() {
    SENALAR_SEGURO.store(false, Ordering::Release);
}

/// Activa `LEGIBLE` en el objeto si hay salida y se puede hacerlo sin
/// esperar candados. Si no, el programa lo ve en su próximo intercambio.
fn avisar() {
    if !SENALAR_SEGURO.load(Ordering::Acquire) || SALIDA.ocupado() == 0 {
        return;
    }
    if let Some(guarda) = OBJETO.try_lock()
        && let Some(objeto) = guarda.as_ref()
    {
        objeto.senales.activar(bits::LEGIBLE);
    }
}

/// El transporte ya no sirve para la parada en curso: se desconectó, el
/// núcleo cayó o el programa no dio señal de vida en `ESPERA_LATIDO_NS`.
pub(super) fn perdido() -> bool {
    !conectado() || !latido_fresco()
}

/// Un byte para la CPU de la parada. Mientras no hay, atiende las llamadas
/// remotas que le lleguen.
pub(super) fn recibir() -> Option<u8> {
    ipi::atender_llamadas_pendientes();
    ENTRADA.sacar()
}

/// Bytes hacia el programa. Durante una parada, si el anillo está lleno,
/// espera a que el programa lo vacíe (o a que se pierda el transporte); con
/// la máquina en marcha, quien llama ya comprobó que hay lugar.
pub(super) fn enviar(bytes: &[u8]) {
    let mut hecho = 0;
    while hecho < bytes.len() {
        hecho += SALIDA.poner(&bytes[hecho..]);
        if hecho < bytes.len() {
            if ATENDIENDO.load(Ordering::Relaxed) == percpu::indice() || perdido() {
                return;
            }
            ipi::atender_llamadas_pendientes();
            registros::pausa();
        }
    }
    avisar();
}

/// Lugar libre en la salida (la máquina en marcha no atiende un paquete si
/// su respuesta podría no caber).
pub(super) fn libre_salida() -> usize {
    SALIDA.libre()
}

/// Ctrl-C por el transporte con la máquina en marcha: detiene otra CPU (la de
/// arranque, o la siguiente en línea si el transporte corre en ella). La
/// parada empieza desde un temporizador de esa CPU, donde no tiene candados
/// giratorios. Devuelve la CPU elegida, o `None` si no hay otra en línea.
pub(super) fn pedir_parada_remota() -> Option<usize> {
    let yo = percpu::indice();
    let destino = (0..percpu::cantidad()).find(|&cpu| cpu != yo && percpu::de(cpu).is_some_and(|d| d.en_linea()))?;
    ipi::llamar_en(&MascaraCpus::solo(destino), armar_parada, 0, false);
    Some(destino)
}

fn armar_parada(_: usize) {
    PARADA_PEDIDA.armar(reloj::monotonico(), 0, detener_por_pedido, 0);
}

fn detener_por_pedido(_: usize) {
    if conectado() {
        super::pedir_parada(super::PEDIDA_TRANSPORTE);
    }
}

/// El núcleo cayó: el transporte queda caído para siempre. Devuelve el
/// proceso que lo tenía si había uno conectado.
pub(crate) fn al_caer() -> Option<u64> {
    let estaba = CONECTADO.load(Ordering::Acquire) != 0 && !CAIDO.swap(true, Ordering::AcqRel);
    estaba.then(|| PROCESO.load(Ordering::Relaxed))
}
