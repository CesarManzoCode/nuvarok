//! Puertos: colas de paquetes, esperas asíncronas y paquetes reservados.
//!
//! Un puerto junta en un solo lugar todo lo que un programa espera: paquetes
//! de usuario (`PuertoEncolar`), esperas asíncronas sobre señales de objetos
//! (`ObjetoEsperarAsincrono`), interrupciones vinculadas y peticiones de
//! paginadores (I-011, sección 4). Principios de Zircon (espacio del paquete
//! reservado al registrar), de epoll (modo nivel que se reevalúa al sacar) y
//! de IOCP (sacar en lote).
//!
//! # Dos colas sin memoria dinámica al encolar
//! - `valores`: paquetes por valor (`encolar`, `encolar_usuario`). Su
//!   capacidad crece solo desde una llamada al núcleo (`encolar_usuario`);
//!   `encolar` nunca reserva memoria: si no hay lugar devuelve `SinRecursos`.
//!   Por eso `encolar` se puede llamar desde una interrupción.
//! - `ranuras`: esperas asíncronas y reservas (`ReservaPaquete`). Cada una
//!   reserva su lugar en la cola al crearse y está a lo sumo una vez en la
//!   cola; si ya está, el paquete nuevo se suma al que espera (cuenta en
//!   `datos[1]`). Encolarlas nunca reserva memoria.
//!
//! Cada paquete lleva un número de secuencia y al sacar se mezclan las dos
//! colas en orden de llegada.
//!
//! # Señal `LEGIBLE`
//! Activa mientras haya paquetes. Se cambia siempre con el candado interno
//! tomado, así que nunca queda en desacuerdo con las colas. Cada paquete
//! nuevo la activa (actividad), lo que permite esperar un puerto desde otro
//! (epoll dentro de epoll).
//!
//! # Puertos anidados
//! Registrar un puerto como objeto observado por otro puerto se comprueba con
//! un candado global: no se admiten ciclos (`ArgumentoInvalido`) ni cadenas de
//! más de `MAX_ANIDAMIENTO` puertos (`FueraDeRango`). Así el orden de candados
//! entre puertos sigue el grafo, que no tiene ciclos.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{Error, Instante, Paquete, TipoObjeto, derechos, modo_espera, paquete, senales};

use super::senales::Observador;
use super::{Objeto, Senales, como, nuevo_id};
use crate::sinc::Candado;

/// Máximo de paquetes por valor en un puerto.
pub const MAX_PAQUETES: usize = 4096;
/// Lugar para paquetes por valor reservado al crear el puerto.
const CAPACIDAD_INICIAL: usize = 16;
/// Máximo de esperas asíncronas registradas en un puerto.
pub const MAX_ESPERAS: usize = 1 << 16;
/// Máximo de paquetes que devuelve una sola espera.
pub const MAX_LOTE: usize = 1024;
/// Máximo de puertos en una cadena de puertos que se observan.
pub const MAX_ANIDAMIENTO: usize = 4;
/// Máximo de puertos que recorre la comprobación de anidamiento.
const MAX_VISITADOS: usize = 4096;

/// Serializa los registros de un puerto dentro de otro (comprobación de ciclos).
static ANIDAMIENTO: Candado<()> = Candado::new(());

/// Puerto. Ver la documentación del módulo.
pub struct Puerto {
    id: u64,
    senales: Senales,
    interno: Candado<EstadoPuerto>,
}

struct EstadoPuerto {
    valores: VecDeque<(u64, Paquete)>,
    ranuras: VecDeque<(u64, Pendiente)>,
    /// Esperas asíncronas activas (el puerto las mantiene vivas).
    registros: Vec<Arc<EsperaAsincrona>>,
    /// Reservas de paquete activas.
    reservas: usize,
    secuencia: u64,
    /// La última manija se cerró: no se encola nada más.
    cerrado: bool,
}

/// Elemento de la cola de ranuras.
enum Pendiente {
    Espera(Arc<EsperaAsincrona>),
    Reserva(Arc<ReservaPaquete>),
}

/// Espera asíncrona de un objeto sobre un puerto (`ObjetoEsperarAsincrono`).
pub(crate) struct EsperaAsincrona {
    /// Nodo en la lista de observadores de `objeto`.
    observador: Observador,
    puerto: Arc<Puerto>,
    objeto: Arc<dyn Objeto>,
    clave: u64,
    mascara: u32,
    modo: u32,
    /// Sigue registrada en el puerto. Cambia con el candado del puerto.
    activa: AtomicBool,
    /// Está en la cola de ranuras. Cambia con el candado del puerto.
    en_cola: AtomicBool,
    /// Paquete que se entrega (hoja: se toma con el candado del puerto).
    paquete: Candado<Paquete>,
}

/// Paquete reservado de antemano en un puerto, para quien encola desde una
/// interrupción o sin poder pedir memoria (interrupciones vinculadas,
/// paginadores). Quien la crea la retira con `retirar` cuando ya no la usa.
pub struct ReservaPaquete {
    puerto: Arc<Puerto>,
    clave: u64,
    tipo: u32,
    /// Sigue reservada. Cambia con el candado del puerto.
    activa: AtomicBool,
    /// Está en la cola. Cambia con el candado del puerto.
    en_cola: AtomicBool,
    paquete: Candado<Paquete>,
}

impl EstadoPuerto {
    fn siguiente_secuencia(&mut self) -> u64 {
        self.secuencia = self.secuencia.wrapping_add(1);
        self.secuencia
    }

    fn vacio(&self) -> bool {
        self.valores.is_empty() && self.ranuras.is_empty()
    }

    /// Asegura lugar en `ranuras` para `necesarias` elementos.
    fn reservar_ranuras(&mut self, necesarias: usize) -> Result<(), Error> {
        if self.ranuras.capacity() < necesarias {
            let faltan = necesarias - self.ranuras.len();
            self.ranuras.try_reserve(faltan).map_err(|_| Error::SinMemoria)?;
        }
        Ok(())
    }

    /// Saca una espera de `registros` (y la marca inactiva).
    fn quitar_registro(&mut self, espera: &EsperaAsincrona) -> Option<Arc<EsperaAsincrona>> {
        let posicion = self.registros.iter().position(|e| ptr::eq(Arc::as_ptr(e), espera))?;
        let quitada = self.registros.swap_remove(posicion);
        quitada.activa.store(false, Ordering::Release);
        Some(quitada)
    }
}

impl Puerto {
    /// Puerto nuevo y vacío.
    pub fn nuevo() -> Result<Arc<Puerto>, Error> {
        let mut valores = VecDeque::new();
        valores.try_reserve(CAPACIDAD_INICIAL).map_err(|_| Error::SinMemoria)?;
        Ok(Arc::new(Puerto {
            id: nuevo_id(),
            senales: Senales::new(0),
            interno: Candado::new(EstadoPuerto {
                valores,
                ranuras: VecDeque::new(),
                registros: Vec::new(),
                reservas: 0,
                secuencia: 0,
                cerrado: false,
            }),
        }))
    }

    /// Encola un paquete por valor sin pedir memoria: se puede llamar desde
    /// una interrupción. `SinRecursos` si no hay lugar, `EstadoIncorrecto` si
    /// el puerto ya no tiene manijas.
    pub fn encolar(&self, paquete: Paquete) -> Result<(), Error> {
        let mut estado = self.interno.lock();
        if estado.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        if estado.valores.len() >= estado.valores.capacity() {
            return Err(Error::SinRecursos);
        }
        let secuencia = estado.siguiente_secuencia();
        estado.valores.push_back((secuencia, paquete));
        self.senales.activar(senales::LEGIBLE);
        Ok(())
    }

    /// La última manija se cerró: ya no se encola nada.
    pub fn esta_cerrado(&self) -> bool {
        self.interno.lock().cerrado
    }

    /// Encola un paquete de un programa (`PuertoEncolar`): puede hacer crecer
    /// la cola hasta `MAX_PAQUETES`. Solo desde una llamada al núcleo.
    pub fn encolar_usuario(&self, paquete: Paquete) -> Result<(), Error> {
        let mut estado = self.interno.lock();
        if estado.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        if estado.valores.len() >= MAX_PAQUETES {
            return Err(Error::SinRecursos);
        }
        estado.valores.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let secuencia = estado.siguiente_secuencia();
        estado.valores.push_back((secuencia, paquete));
        self.senales.activar(senales::LEGIBLE);
        Ok(())
    }

    /// Reserva un paquete con `clave` y `tipo` (`comun::llamadas::paquete`).
    pub fn reservar(self: &Arc<Self>, clave: u64, tipo: u32) -> Result<Arc<ReservaPaquete>, Error> {
        let mut estado = self.interno.lock();
        if estado.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        let necesarias = estado.registros.len() + estado.reservas + 1;
        estado.reservar_ranuras(necesarias)?;
        estado.reservas += 1;
        Ok(Arc::new(ReservaPaquete {
            puerto: self.clone(),
            clave,
            tipo,
            activa: AtomicBool::new(true),
            en_cola: AtomicBool::new(false),
            paquete: Candado::new(Paquete::default()),
        }))
    }

    /// Espera paquetes hasta `plazo` y devuelve entre 1 y `capacidad` (como
    /// mucho `MAX_LOTE`). Interrumpible por avisos.
    pub fn esperar(&self, capacidad: usize, plazo: Instante) -> Result<Vec<Paquete>, Error> {
        if capacidad == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        loop {
            let lote = self.sacar(capacidad)?;
            if !lote.is_empty() {
                return Ok(lote);
            }
            self.senales.esperar(senales::LEGIBLE, plazo)?;
        }
    }

    /// Saca hasta `maximo` paquetes en orden de llegada. Las esperas de nivel
    /// se reevalúan: si sus señales ya no están activas, su paquete se
    /// descarta; si siguen activas, se entrega y se vuelve a encolar. Las de
    /// una vez se retiran al entregarse.
    fn sacar(&self, maximo: usize) -> Result<Vec<Paquete>, Error> {
        // La señal nunca está en desacuerdo con las colas: sin ella no hay nada.
        if self.senales.estado() & senales::LEGIBLE == 0 {
            return Ok(Vec::new());
        }
        // Se mide lo que hay, se reserva sin el candado y se saca solo de eso: lo
        // que llegue entre medias, o lo de nivel que se vuelve a encolar, lleva una
        // secuencia mayor que `limite` y queda para la próxima.
        let (cantidad, ranuras, limite) = {
            let estado = self.interno.lock();
            let ranuras = estado.ranuras.len();
            ((estado.valores.len() + ranuras).min(maximo).min(MAX_LOTE), ranuras, estado.secuencia)
        };
        let mut salida: Vec<Paquete> = Vec::new();
        salida.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        // Lo que se suelta sin el candado: las esperas de una vez, después de
        // quitar su observador, y las reservas (si su dueño ya la soltó, esta es la
        // última referencia y su `Drop` toma el candado).
        let mut soltar: Vec<Pendiente> = Vec::new();
        soltar.try_reserve_exact(ranuras.min(cantidad)).map_err(|_| Error::SinMemoria)?;
        {
            let mut estado = self.interno.lock();
            while salida.len() < cantidad {
                let valor = estado.valores.front().map(|v| v.0);
                let ranura = estado.ranuras.front().map(|r| r.0);
                let (tomar_valor, secuencia) = match (valor, ranura) {
                    (None, None) => break,
                    (Some(v), None) => (true, v),
                    (None, Some(r)) => (false, r),
                    (Some(v), Some(r)) => (v < r, v.min(r)),
                };
                if secuencia > limite {
                    break;
                }
                if tomar_valor {
                    if let Some((_, paquete)) = estado.valores.pop_front() {
                        salida.push(paquete);
                    }
                    continue;
                }
                let Some((_, pendiente)) = estado.ranuras.pop_front() else {
                    break;
                };
                match pendiente {
                    Pendiente::Reserva(reserva) => {
                        reserva.en_cola.store(false, Ordering::Release);
                        salida.push(*reserva.paquete.lock());
                        soltar.push(Pendiente::Reserva(reserva));
                    }
                    Pendiente::Espera(espera) => {
                        espera.en_cola.store(false, Ordering::Release);
                        let mut paquete = *espera.paquete.lock();
                        match espera.modo {
                            modo_espera::NIVEL => {
                                let actuales = espera.objeto.senales().estado() & espera.mascara;
                                if actuales != 0 {
                                    paquete.datos[0] = u64::from(actuales);
                                    salida.push(paquete);
                                    if espera.activa.load(Ordering::Acquire) {
                                        self.poner_espera(&mut estado, espera);
                                    }
                                }
                            }
                            modo_espera::UNA_VEZ => {
                                salida.push(paquete);
                                if let Some(quitada) = estado.quitar_registro(&espera) {
                                    soltar.push(Pendiente::Espera(quitada));
                                }
                            }
                            _ => salida.push(paquete),
                        }
                    }
                }
            }
            if estado.vacio() {
                self.senales.limpiar(senales::LEGIBLE);
            }
        }
        for pendiente in &soltar {
            if let Pendiente::Espera(espera) = pendiente {
                espera.objeto.senales().quitar_observador(&espera.observador);
            }
        }
        Ok(salida)
    }

    /// Pone una espera en la cola de ranuras (con el candado tomado).
    fn poner_espera(&self, estado: &mut EstadoPuerto, espera: Arc<EsperaAsincrona>) {
        assert!(
            estado.ranuras.len() < estado.ranuras.capacity(),
            "puerto: una espera asíncrona no tiene su lugar reservado en la cola"
        );
        let secuencia = estado.siguiente_secuencia();
        espera.en_cola.store(true, Ordering::Release);
        estado.ranuras.push_back((secuencia, Pendiente::Espera(espera)));
        self.senales.activar(senales::LEGIBLE);
    }

    /// Encola (o acumula) el paquete de una espera que se cumplió. Corre
    /// dentro del aviso de las señales del objeto observado; no pide memoria.
    fn encolar_espera(&self, espera: &EsperaAsincrona, observadas: u32, contar: bool) {
        let mut estado = self.interno.lock();
        if estado.cerrado || !espera.activa.load(Ordering::Acquire) {
            return;
        }
        if espera.en_cola.load(Ordering::Acquire) {
            let mut paquete = espera.paquete.lock();
            paquete.datos[0] |= u64::from(observadas);
            if contar {
                paquete.datos[1] = paquete.datos[1].saturating_add(1);
            }
            return;
        }
        *espera.paquete.lock() = Paquete {
            clave: espera.clave,
            tipo: paquete::SENAL,
            estado: 0,
            datos: [u64::from(observadas), 1, 0, 0],
        };
        let puntero = ptr::from_ref(espera);
        // SEGURIDAD: la espera está activa, así que `registros` tiene un `Arc`
        // de ella (o quien la está retirando todavía lo tiene en la mano y
        // espera a que termine este aviso para quitar el observador); sumar
        // una referencia fuerte y armar otro `Arc` desde el mismo puntero es válido.
        let propia = unsafe {
            Arc::increment_strong_count(puntero);
            Arc::from_raw(puntero)
        };
        self.poner_espera(&mut estado, propia);
    }

    /// Registra una espera asíncrona de `objeto` en este puerto
    /// (`ObjetoEsperarAsincrono`). Si alguna señal pedida ya está activa, el
    /// paquete se encola enseguida, en cualquier modo.
    pub fn esperar_asincrono(
        self: &Arc<Self>,
        objeto: Arc<dyn Objeto>,
        clave: u64,
        mascara: u32,
        modo: u32,
    ) -> Result<(), Error> {
        if modo > modo_espera::ACTIVIDAD || mascara == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let _anidamiento = if objeto.tipo() == TipoObjeto::Puerto {
            let fuente = como::<Puerto>(objeto.clone())?;
            let guarda = ANIDAMIENTO.lock();
            comprobar_anidamiento(&fuente, self)?;
            Some(guarda)
        } else {
            None
        };

        let espera = Arc::new(EsperaAsincrona {
            observador: Observador::para_espera(mascara),
            puerto: self.clone(),
            objeto: objeto.clone(),
            clave,
            mascara,
            modo,
            activa: AtomicBool::new(true),
            en_cola: AtomicBool::new(false),
            paquete: Candado::new(Paquete::default()),
        });
        espera.observador.fijar_espera(Arc::as_ptr(&espera));
        {
            let mut estado = self.interno.lock();
            if estado.cerrado {
                return Err(Error::EstadoIncorrecto);
            }
            if estado.registros.len() >= MAX_ESPERAS {
                return Err(Error::SinRecursos);
            }
            estado.registros.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            let necesarias = estado.registros.len() + 1 + estado.reservas;
            estado.reservar_ranuras(necesarias)?;
            estado.registros.push(espera.clone());
        }
        // SEGURIDAD: la espera vive en un `Arc` (aquí se tiene uno hasta el
        // final y el puerto guarda otro mientras está activa); quien la retira
        // quita el observador antes de soltar su `Arc`.
        unsafe { objeto.senales().agregar_observador(&espera.observador) };
        // Si la retiraron (cancelación o cierre del puerto) entre el registro
        // y el alta del observador, el observador lo quita esta llamada.
        if !espera.activa.load(Ordering::Acquire) {
            objeto.senales().quitar_observador(&espera.observador);
        }
        Ok(())
    }

    /// Cancela las esperas asíncronas con `clave` y saca sus paquetes de la
    /// cola. `NoEncontrado` si no había ninguna.
    pub fn cancelar_esperas(&self, clave: u64) -> Result<(), Error> {
        let mut retiradas: Vec<Arc<EsperaAsincrona>> = Vec::new();
        {
            let mut estado = self.interno.lock();
            let cantidad = estado.registros.iter().filter(|e| e.clave == clave).count();
            if cantidad == 0 {
                return Err(Error::NoEncontrado);
            }
            retiradas.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
            let mut i = 0;
            while i < estado.registros.len() {
                if estado.registros[i].clave == clave {
                    let espera = estado.registros.swap_remove(i);
                    espera.activa.store(false, Ordering::Release);
                    retiradas.push(espera);
                } else {
                    i += 1;
                }
            }
            estado.ranuras.retain(|(_, pendiente)| match pendiente {
                Pendiente::Espera(espera) => espera.activa.load(Ordering::Acquire),
                Pendiente::Reserva(_) => true,
            });
            if estado.vacio() {
                self.senales.limpiar(senales::LEGIBLE);
            }
        }
        for espera in &retiradas {
            espera.en_cola.store(false, Ordering::Release);
            espera.objeto.senales().quitar_observador(&espera.observador);
        }
        Ok(())
    }

    /// Puertos que reciben paquetes de esperas sobre este puerto.
    fn destinos(&self) -> Result<Vec<Arc<Puerto>>, Error> {
        let mut lista: Vec<Arc<Puerto>> = Vec::new();
        let mut fallo = None;
        self.senales.recorrer_asincronos(&mut |espera| {
            if fallo.is_some() {
                return;
            }
            if lista.try_reserve(1).is_err() {
                fallo = Some(Error::SinMemoria);
                return;
            }
            lista.push(espera.puerto.clone());
        });
        match fallo {
            Some(error) => Err(error),
            None => Ok(lista),
        }
    }

    /// Puertos observados por esperas registradas en este puerto.
    fn fuentes(&self) -> Result<Vec<Arc<Puerto>>, Error> {
        let estado = self.interno.lock();
        let mut lista: Vec<Arc<Puerto>> = Vec::new();
        for espera in &estado.registros {
            if espera.objeto.tipo() == TipoObjeto::Puerto
                && let Ok(fuente) = como::<Puerto>(espera.objeto.clone())
            {
                lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                lista.push(fuente);
            }
        }
        Ok(lista)
    }
}

/// Comprueba que registrar `fuente` como objeto observado por `destino` no
/// forme un ciclo ni una cadena de más de `MAX_ANIDAMIENTO` puertos. Se llama
/// con `ANIDAMIENTO` tomado.
fn comprobar_anidamiento(fuente: &Arc<Puerto>, destino: &Arc<Puerto>) -> Result<(), Error> {
    if Arc::ptr_eq(fuente, destino) {
        return Err(Error::ArgumentoInvalido);
    }
    let mut visitados = 0usize;
    let arriba = profundidad_destinos(destino, fuente, 1, &mut visitados)?;
    let abajo = profundidad_fuentes(fuente, 1, &mut visitados)?;
    // La cadena nueva tiene `arriba + abajo + 1` enlaces, uno más de puertos.
    if arriba + abajo + 2 > MAX_ANIDAMIENTO {
        return Err(Error::FueraDeRango);
    }
    Ok(())
}

/// Cadena más larga de puertos por encima de `puerto`; `ArgumentoInvalido`
/// si se llega a `prohibido` (ciclo).
fn profundidad_destinos(
    puerto: &Arc<Puerto>,
    prohibido: &Arc<Puerto>,
    nivel: usize,
    visitados: &mut usize,
) -> Result<usize, Error> {
    *visitados += 1;
    if nivel > MAX_ANIDAMIENTO || *visitados > MAX_VISITADOS {
        return Err(Error::FueraDeRango);
    }
    let mut maxima = 0;
    for destino in puerto.destinos()? {
        if Arc::ptr_eq(&destino, prohibido) {
            return Err(Error::ArgumentoInvalido);
        }
        maxima = maxima.max(1 + profundidad_destinos(&destino, prohibido, nivel + 1, visitados)?);
    }
    Ok(maxima)
}

/// Cadena más larga de puertos por debajo de `puerto`.
fn profundidad_fuentes(puerto: &Arc<Puerto>, nivel: usize, visitados: &mut usize) -> Result<usize, Error> {
    *visitados += 1;
    if nivel > MAX_ANIDAMIENTO || *visitados > MAX_VISITADOS {
        return Err(Error::FueraDeRango);
    }
    let mut maxima = 0;
    for fuente in puerto.fuentes()? {
        maxima = maxima.max(1 + profundidad_fuentes(&fuente, nivel + 1, visitados)?);
    }
    Ok(maxima)
}

impl EsperaAsincrona {
    /// Aviso de las señales del objeto observado. Devuelve `true` si el
    /// observador debe salir de la lista (modo `UNA_VEZ` cumplido).
    pub(crate) fn notificar(&self, anterior: u32, nuevo: u32, activadas: u32) -> bool {
        let pedidas = nuevo & self.mascara;
        match self.modo {
            modo_espera::UNA_VEZ => {
                if pedidas == 0 {
                    return false;
                }
                self.puerto.encolar_espera(self, pedidas, false);
                true
            }
            modo_espera::NIVEL => {
                if pedidas != 0 {
                    self.puerto.encolar_espera(self, pedidas, false);
                }
                false
            }
            modo_espera::BORDE => {
                if anterior & self.mascara == 0 && pedidas != 0 {
                    self.puerto.encolar_espera(self, pedidas, true);
                }
                false
            }
            _ => {
                let actividad = activadas & self.mascara;
                if actividad != 0 {
                    self.puerto.encolar_espera(self, pedidas | actividad, true);
                }
                false
            }
        }
    }
}

impl ReservaPaquete {
    /// Encola el paquete reservado con `estado` y `datos`, sin pedir memoria
    /// (se puede llamar desde una interrupción). Si ya estaba en la cola sin
    /// sacar, se conserva el que estaba. `EstadoIncorrecto` si el puerto se
    /// cerró o la reserva se retiró.
    pub fn encolar(self: &Arc<Self>, estado_paquete: i32, datos: [u64; 4]) -> Result<(), Error> {
        let puerto = &self.puerto;
        let mut estado = puerto.interno.lock();
        if estado.cerrado || !self.activa.load(Ordering::Acquire) {
            return Err(Error::EstadoIncorrecto);
        }
        if self.en_cola.load(Ordering::Acquire) {
            return Ok(());
        }
        *self.paquete.lock() = Paquete { clave: self.clave, tipo: self.tipo, estado: estado_paquete, datos };
        assert!(
            estado.ranuras.len() < estado.ranuras.capacity(),
            "puerto: una reserva de paquete no tiene su lugar reservado en la cola"
        );
        let secuencia = estado.siguiente_secuencia();
        self.en_cola.store(true, Ordering::Release);
        estado.ranuras.push_back((secuencia, Pendiente::Reserva(self.clone())));
        puerto.senales.activar(senales::LEGIBLE);
        Ok(())
    }

    /// Retira la reserva: sale de la cola si estaba y libera su lugar.
    pub fn retirar(&self) {
        let mut estado = self.puerto.interno.lock();
        if !self.activa.swap(false, Ordering::AcqRel) {
            return;
        }
        if self.en_cola.swap(false, Ordering::AcqRel) {
            estado.ranuras.retain(|(_, pendiente)| match pendiente {
                Pendiente::Reserva(reserva) => !ptr::eq(Arc::as_ptr(reserva), self),
                Pendiente::Espera(_) => true,
            });
        }
        estado.reservas -= 1;
        if estado.vacio() {
            self.puerto.senales.limpiar(senales::LEGIBLE);
        }
    }

    pub fn clave(&self) -> u64 {
        self.clave
    }

    pub fn activa(&self) -> bool {
        self.activa.load(Ordering::Acquire)
    }

    pub fn puerto(&self) -> &Arc<Puerto> {
        &self.puerto
    }
}

impl Drop for ReservaPaquete {
    fn drop(&mut self) {
        // Si estuviera en la cola, la cola tendría una referencia y esto no
        // correría; `retirar` solo libera su lugar si su dueño no lo hizo.
        self.retirar();
    }
}

impl Objeto for Puerto {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Puerto
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    /// Cancela todas las esperas asíncronas y descarta los paquetes. Las
    /// reservas siguen contadas hasta que sus dueños las retiran.
    fn al_cerrar_ultima_manija(&self) {
        let (retiradas, ranuras) = {
            let mut estado = self.interno.lock();
            estado.cerrado = true;
            estado.valores.clear();
            for (_, pendiente) in &estado.ranuras {
                match pendiente {
                    Pendiente::Espera(espera) => espera.en_cola.store(false, Ordering::Release),
                    Pendiente::Reserva(reserva) => reserva.en_cola.store(false, Ordering::Release),
                }
            }
            for espera in &estado.registros {
                espera.activa.store(false, Ordering::Release);
            }
            self.senales.limpiar(senales::LEGIBLE);
            (core::mem::take(&mut estado.registros), core::mem::take(&mut estado.ranuras))
        };
        // Sin el candado: soltar una reserva puede ser soltar la última referencia.
        drop(ranuras);
        for espera in &retiradas {
            espera.objeto.senales().quitar_observador(&espera.observador);
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::ESPERAR
            | derechos::SENALAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}
