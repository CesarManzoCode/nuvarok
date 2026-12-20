//! Canales: pares de extremos que se pasan mensajes de bytes y manijas.
//!
//! Cada extremo guarda la cola de los mensajes que se pueden leer en él; un
//! extremo escribe en la cola de su par (I-011, sección 3):
//!
//! - **Límites.** La cola de un extremo admite `MAX_MENSAJES_COLA` mensajes y
//!   `MAX_BYTES_COLA` bytes contados (`COSTO_FIJO + bytes + COSTO_MANIJA` por
//!   manija). Lo contado se carga al grupo del proceso que escribió
//!   (`Grupo::cargar_memoria`) hasta que el mensaje se lee o se descarta. Con
//!   la cola llena, escribir da `DebeEsperar` y el extremo escritor pierde
//!   `ESCRIBIBLE` hasta que haya lugar.
//! - **Todo o nada.** Escribir reserva primero el lugar en la cola del par,
//!   después saca las manijas de la tabla del emisor (todas o ninguna) y al
//!   final pone el mensaje. Si el par se cerró entre medio, el mensaje se
//!   descarta (sus manijas se cierran) y vuelve `ParCerrado`.
//! - **Leer.** Si el primer mensaje no cabe, vuelve `BuferChico` sin
//!   consumirlo. Si la copia a usuario falla, el mensaje vuelve al frente de
//!   la cola: su lugar quedó reservado mientras se copiaba (`Lectura`).
//! - **Par cerrado.** Cuando se cierra la última manija de un extremo, el
//!   otro recibe `PAR_CERRADO` y pierde `ESCRIBIBLE`; lo que tenga en su cola
//!   se sigue leyendo.
//! - **Llamadas.** `CanalLlamar` pone en los 4 primeros bytes un
//!   identificador de transacción del núcleo (bit 31 encendido), registra la
//!   llamada en el extremo que llama y espera: una respuesta que empiece con
//!   ese identificador va directo a quien llamó, sin pasar por la cola.
//! - **Cierres en cadena.** Un mensaje puede llevar manijas de canales cuyas
//!   colas tienen más mensajes con más canales. Para no recorrer esa cadena
//!   con recursión, los extremos cerrados se encolan en un cementerio global y
//!   una sola llamada los vacía uno por uno.
//!
//! Orden de candados: estado de un extremo → señales (de cualquiera de los
//! dos extremos) → cola de espera de una llamada. El cementerio se toma solo
//! y antes del candado de enlace de un extremo.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{Error, Instante, MAX_BYTES_MENSAJE, MAX_MANIJAS_MENSAJE, TipoObjeto, derechos, senales};

use super::manijas::ManijaEnVuelo;
use super::{Objeto, Senales, nuevo_id};
use crate::sinc::{Candado, Una};
use crate::tareas::Grupo;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Máximo de mensajes en la cola de un extremo.
pub const MAX_MENSAJES_COLA: usize = 1024;
/// Máximo de bytes contados en la cola de un extremo.
pub const MAX_BYTES_COLA: u64 = 4 * 1024 * 1024;
/// Lo que cuenta un mensaje además de sus bytes.
pub const COSTO_FIJO: u64 = 64;
/// Lo que cuenta cada manija de un mensaje.
pub const COSTO_MANIJA: u64 = 16;
/// Bit de los identificadores de transacción que pone el núcleo.
pub const TXID_NUCLEO: u32 = 1 << 31;
/// Llamadas pendientes a la vez en un extremo.
pub const MAX_LLAMADAS: usize = 1024;

/// Mensaje de un canal.
pub struct Mensaje {
    bytes: Vec<u8>,
    manijas: Vec<ManijaEnVuelo>,
    costo: u64,
    /// Grupo al que está cargado `costo`.
    grupo: Option<Arc<Grupo>>,
}

impl Mensaje {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn cantidad_manijas(&self) -> usize {
        self.manijas.len()
    }

    /// Saca las manijas del mensaje (para ponerlas en una tabla).
    pub fn tomar_manijas(&mut self) -> Vec<ManijaEnVuelo> {
        core::mem::take(&mut self.manijas)
    }

    /// Devuelve manijas que no se pudieron entregar.
    pub fn devolver_manijas(&mut self, manijas: Vec<ManijaEnVuelo>) {
        assert!(self.manijas.is_empty(), "canal: se devolvieron manijas a un mensaje que ya tenía");
        self.manijas = manijas;
    }

    /// Identificador de transacción (primeros 4 bytes), si los tiene.
    fn txid(&self) -> Option<u32> {
        let cabeza: [u8; 4] = self.bytes.get(..4)?.try_into().ok()?;
        Some(u32::from_le_bytes(cabeza))
    }
}

impl Drop for Mensaje {
    fn drop(&mut self) {
        if let Some(grupo) = self.grupo.take() {
            grupo.descargar_memoria(self.costo);
        }
        // Las manijas en vuelo se cierran al soltarse el vector.
    }
}

/// Costo contado de un mensaje.
pub fn costo_de(largo: usize, manijas: usize) -> Result<u64, Error> {
    if largo > MAX_BYTES_MENSAJE || manijas > MAX_MANIJAS_MENSAJE {
        return Err(Error::FueraDeRango);
    }
    Ok(COSTO_FIJO + largo as u64 + COSTO_MANIJA * manijas as u64)
}

/// Por qué falló una lectura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FalloLectura {
    Error(Error),
    /// El primer mensaje no cabe: necesita estos bytes y manijas.
    BuferChico { bytes: usize, manijas: usize },
}

impl From<Error> for FalloLectura {
    fn from(error: Error) -> FalloLectura {
        FalloLectura::Error(error)
    }
}

/// Llamada que espera su respuesta.
struct LlamadaPendiente {
    txid: u32,
    cola: ColaEspera,
    listo: AtomicBool,
    respuesta: Candado<Option<Result<Mensaje, Error>>>,
}

impl LlamadaPendiente {
    /// Entrega el resultado y despierta a quien espera. Se llama una sola
    /// vez, con el candado del extremo tomado y en el mismo tramo en que la
    /// llamada sale de su lista: quien no la encuentra en la lista sabe que
    /// ya está lista.
    fn terminar(&self, resultado: Result<Mensaje, Error>) {
        *self.respuesta.lock() = Some(resultado);
        self.listo.store(true, Ordering::Release);
        self.cola.despertar_todos();
    }
}

struct EstadoCanal {
    cola: VecDeque<Mensaje>,
    /// Mensajes con lugar reservado fuera de la cola (escrituras en curso y
    /// lecturas que todavía copian). Siempre `cola.capacity() >= cola.len() + reservados`.
    reservados: usize,
    /// Bytes contados de la cola y de lo reservado.
    bytes: u64,
    /// La última manija se cerró (o el extremo se liberó).
    cerrado: bool,
    llamadas: Vec<Arc<LlamadaPendiente>>,
    siguiente_txid: u32,
}

impl EstadoCanal {
    fn lleno_para(&self, costo: u64) -> bool {
        self.cola.len() + self.reservados >= MAX_MENSAJES_COLA || self.bytes + costo > MAX_BYTES_COLA
    }

    /// Hay lugar para al menos un mensaje mínimo.
    fn hay_lugar(&self) -> bool {
        !self.lleno_para(COSTO_FIJO)
    }
}

/// Extremo de un canal.
pub struct Canal {
    id: u64,
    id_par: u64,
    senales: Senales,
    par: Una<Weak<Canal>>,
    yo: Una<Weak<Canal>>,
    interno: Candado<EstadoCanal>,
    /// Enlace en el cementerio.
    siguiente_cementerio: Candado<Option<Arc<Canal>>>,
}

struct Cementerio {
    primero: Option<Arc<Canal>>,
    vaciando: bool,
}

static CEMENTERIO: Candado<Cementerio> = Candado::new(Cementerio { primero: None, vaciando: false });

/// Encola un extremo cerrado para vaciar su cola. Si nadie está vaciando,
/// esta llamada vacía el cementerio entero.
fn enterrar(canal: Arc<Canal>) {
    {
        let mut cementerio = CEMENTERIO.lock();
        *canal.siguiente_cementerio.lock() = cementerio.primero.take();
        cementerio.primero = Some(canal);
        if cementerio.vaciando {
            return;
        }
        cementerio.vaciando = true;
    }
    loop {
        let canal = {
            let mut cementerio = CEMENTERIO.lock();
            match cementerio.primero.take() {
                None => {
                    cementerio.vaciando = false;
                    return;
                }
                Some(canal) => {
                    cementerio.primero = canal.siguiente_cementerio.lock().take();
                    canal
                }
            }
        };
        let cola = {
            let mut estado = canal.interno.lock();
            core::mem::take(&mut estado.cola)
        };
        // Soltar los mensajes puede cerrar más extremos: se encolan en el
        // cementerio y este mismo bucle los vacía.
        for mensaje in cola {
            let costo = mensaje.costo;
            drop(mensaje);
            canal.interno.lock().bytes -= costo;
        }
        drop(canal);
    }
}

impl Canal {
    /// Crea los dos extremos de un canal.
    pub fn crear_par() -> Result<(Arc<Canal>, Arc<Canal>), Error> {
        let id_a = nuevo_id();
        let id_b = nuevo_id();
        let a = Arc::new(Canal::nuevo(id_a, id_b));
        let b = Arc::new(Canal::nuevo(id_b, id_a));
        let unir = |canal: &Arc<Canal>, otro: &Arc<Canal>| {
            if canal.par.iniciar(Arc::downgrade(otro)).is_err() || canal.yo.iniciar(Arc::downgrade(canal)).is_err() {
                panic!("canal: extremo recién creado ya estaba unido");
            }
        };
        unir(&a, &b);
        unir(&b, &a);
        Ok((a, b))
    }

    fn nuevo(id: u64, id_par: u64) -> Canal {
        Canal {
            id,
            id_par,
            senales: Senales::new(senales::ESCRIBIBLE),
            par: Una::new(),
            yo: Una::new(),
            interno: Candado::new(EstadoCanal {
                cola: VecDeque::new(),
                reservados: 0,
                bytes: 0,
                cerrado: false,
                llamadas: Vec::new(),
                siguiente_txid: 0,
            }),
            siguiente_cementerio: Candado::new(None),
        }
    }

    /// El otro extremo, si todavía existe.
    pub fn par(&self) -> Option<Arc<Canal>> {
        self.par.intentar_obtener().and_then(Weak::upgrade)
    }

    /// Reserva lugar en la cola del par para un mensaje de `largo` bytes y
    /// `manijas` manijas, cargado a `grupo`.
    pub fn reservar_envio(
        self: &Arc<Self>,
        largo: usize,
        manijas: usize,
        grupo: Option<Arc<Grupo>>,
    ) -> Result<ReservaEnvio, Error> {
        let costo = costo_de(largo, manijas)?;
        let destino = self.par().ok_or(Error::ParCerrado)?;
        if let Some(grupo) = &grupo {
            grupo.cargar_memoria(costo)?;
        }
        let resultado = {
            let mut estado = destino.interno.lock();
            if estado.cerrado {
                Err(Error::ParCerrado)
            } else if estado.lleno_para(costo) {
                self.senales.limpiar(senales::ESCRIBIBLE);
                Err(Error::DebeEsperar)
            } else {
                let adicionales = estado.reservados + 1;
                match estado.cola.try_reserve(adicionales) {
                    Err(_) => Err(Error::SinMemoria),
                    Ok(()) => {
                        estado.reservados += 1;
                        estado.bytes += costo;
                        Ok(())
                    }
                }
            }
        };
        match resultado {
            Ok(()) => Ok(ReservaEnvio { origen: self.clone(), destino, costo, grupo, usada: false }),
            Err(error) => {
                if let Some(grupo) = &grupo {
                    grupo.descargar_memoria(costo);
                }
                Err(error)
            }
        }
    }

    /// Escribe un mensaje armado por el núcleo (excepciones, mensaje
    /// inicial). Las manijas se abren al ponerse en el mensaje.
    pub fn escribir_nucleo(self: &Arc<Self>, bytes: Vec<u8>, manijas: Vec<(Arc<dyn Objeto>, u32)>) -> Result<(), Error> {
        let mut en_vuelo: Vec<ManijaEnVuelo> = Vec::new();
        en_vuelo.try_reserve_exact(manijas.len()).map_err(|_| Error::SinMemoria)?;
        for (objeto, derechos_manija) in manijas {
            en_vuelo.push(ManijaEnVuelo::nueva(objeto, derechos_manija));
        }
        self.escribir_nucleo_en_vuelo(bytes, en_vuelo)
    }

    /// Como `escribir_nucleo`, con manijas que ya están en vuelo (tomadas de
    /// la tabla de un programa o creadas por el núcleo). Si falla, las
    /// manijas se sueltan y se cierran.
    pub fn escribir_nucleo_en_vuelo(self: &Arc<Self>, bytes: Vec<u8>, en_vuelo: Vec<ManijaEnVuelo>) -> Result<(), Error> {
        let reserva = self.reservar_envio(bytes.len(), en_vuelo.len(), None)?;
        reserva.enviar(bytes, en_vuelo)
    }

    /// Saca el primer mensaje si cabe en `capacidad_bytes` y
    /// `capacidad_manijas`. Su lugar queda reservado hasta que la `Lectura`
    /// se confirma o se suelta (y entonces vuelve a la cola).
    pub fn leer(&self, capacidad_bytes: usize, capacidad_manijas: usize) -> Result<Lectura<'_>, FalloLectura> {
        let mut estado = self.interno.lock();
        let Some(primero) = estado.cola.front() else {
            let par_cerrado = self.senales.estado() & senales::PAR_CERRADO != 0;
            return Err(FalloLectura::Error(if par_cerrado { Error::ParCerrado } else { Error::DebeEsperar }));
        };
        if primero.bytes.len() > capacidad_bytes || primero.manijas.len() > capacidad_manijas {
            return Err(FalloLectura::BuferChico { bytes: primero.bytes.len(), manijas: primero.manijas.len() });
        }
        let mensaje = match estado.cola.pop_front() {
            Some(mensaje) => mensaje,
            None => panic!("canal: la cola se vació bajo el candado"),
        };
        estado.reservados += 1;
        if estado.cola.is_empty() {
            self.senales.limpiar(senales::LEGIBLE);
        }
        Ok(Lectura { canal: self, mensaje: Some(mensaje), costo: 0 })
    }

    /// Libera el lugar de un mensaje leído.
    fn soltar_lectura(&self, costo: u64) {
        let mut estado = self.interno.lock();
        estado.reservados -= 1;
        estado.bytes -= costo;
        if estado.hay_lugar()
            && let Some(par) = self.par()
            && par.senales.estado() & (senales::ESCRIBIBLE | senales::PAR_CERRADO) == 0
            && !estado.cerrado
        {
            par.senales.activar(senales::ESCRIBIBLE);
        }
    }

    /// Devuelve al frente de la cola un mensaje leído cuya entrega falló.
    fn devolver(&self, mensaje: Mensaje) {
        let descartado = {
            let mut estado = self.interno.lock();
            estado.reservados -= 1;
            if estado.cerrado {
                estado.bytes -= mensaje.costo;
                Some(mensaje)
            } else {
                assert!(
                    estado.cola.len() < estado.cola.capacity(),
                    "canal: un mensaje leído no tenía su lugar reservado"
                );
                estado.cola.push_front(mensaje);
                self.senales.activar(senales::LEGIBLE);
                None
            }
        };
        drop(descartado);
    }

    /// Registra una llamada que espera respuesta en este extremo.
    fn registrar_llamada(&self) -> Result<Arc<LlamadaPendiente>, Error> {
        let mut estado = self.interno.lock();
        if estado.cerrado {
            return Err(Error::EstadoIncorrecto);
        }
        if estado.llamadas.len() >= MAX_LLAMADAS {
            return Err(Error::SinRecursos);
        }
        estado.llamadas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let txid = loop {
            let candidato = TXID_NUCLEO | (estado.siguiente_txid & !TXID_NUCLEO);
            estado.siguiente_txid = estado.siguiente_txid.wrapping_add(1);
            if !estado.llamadas.iter().any(|llamada| llamada.txid == candidato) {
                break candidato;
            }
        };
        let llamada = Arc::new(LlamadaPendiente {
            txid,
            cola: ColaEspera::nueva(),
            listo: AtomicBool::new(false),
            respuesta: Candado::new(None),
        });
        estado.llamadas.push(llamada.clone());
        Ok(llamada)
    }

    /// Quita una llamada de la lista (si sigue ahí) y devuelve su resultado
    /// si ya llegó.
    fn retirar_llamada(&self, llamada: &Arc<LlamadaPendiente>) -> Option<Result<Mensaje, Error>> {
        {
            let mut estado = self.interno.lock();
            if let Some(posicion) = estado.llamadas.iter().position(|l| Arc::ptr_eq(l, llamada)) {
                estado.llamadas.swap_remove(posicion);
                return None;
            }
        }
        // Ya no estaba: quien la sacó de la lista la terminó en el mismo tramo.
        assert!(
            llamada.listo.load(Ordering::Acquire),
            "canal: llamada fuera de su lista sin terminar"
        );
        llamada.respuesta.lock().take()
    }

    /// Avisa al par que este extremo se cerró y le cancela sus llamadas.
    fn avisar_cierre_al_par(&self) {
        let Some(par) = self.par() else {
            return;
        };
        let mut estado = par.interno.lock();
        par.senales.cambiar(senales::ESCRIBIBLE, senales::PAR_CERRADO);
        for llamada in estado.llamadas.drain(..) {
            llamada.terminar(Err(Error::ParCerrado));
        }
    }

    /// Marca el extremo cerrado y cancela sus llamadas. Devuelve `false` si ya lo estaba.
    fn cerrar(&self) -> bool {
        {
            let mut estado = self.interno.lock();
            if estado.cerrado {
                return false;
            }
            estado.cerrado = true;
            self.senales.cambiar(senales::LEGIBLE | senales::ESCRIBIBLE, 0);
            for llamada in estado.llamadas.drain(..) {
                llamada.terminar(Err(Error::Cancelado));
            }
        }
        self.avisar_cierre_al_par();
        true
    }
}

impl Drop for Canal {
    fn drop(&mut self) {
        // Un extremo que nunca tuvo manijas (lo guarda el núcleo) avisa al
        // par al liberarse; su cola se suelta aquí, y los extremos que eso
        // cierre pasan por el cementerio.
        if !self.interno.get_mut().cerrado {
            self.interno.get_mut().cerrado = true;
            for llamada in self.interno.get_mut().llamadas.drain(..) {
                llamada.terminar(Err(Error::Cancelado));
            }
            self.avisar_cierre_al_par();
        }
        let cola = core::mem::take(&mut self.interno.get_mut().cola);
        drop(cola);
    }
}

impl Objeto for Canal {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Canal
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.id_par
    }

    fn al_cerrar_ultima_manija(&self) {
        if !self.cerrar() {
            return;
        }
        match self.yo.intentar_obtener().and_then(Weak::upgrade) {
            Some(propio) => enterrar(propio),
            None => {
                let cola = core::mem::take(&mut self.interno.lock().cola);
                drop(cola);
            }
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::ESPERAR
            | derechos::SENALAR
            | derechos::SENALAR_PAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}

/// Lugar reservado en la cola del par para un mensaje. Si se suelta sin
/// usarse, el lugar y lo cargado al grupo se devuelven.
pub struct ReservaEnvio {
    origen: Arc<Canal>,
    destino: Arc<Canal>,
    costo: u64,
    grupo: Option<Arc<Grupo>>,
    usada: bool,
}

impl ReservaEnvio {
    /// Objetos que no pueden viajar en el mensaje: los dos extremos del canal.
    pub fn prohibidos(&self) -> [*const (); 2] {
        [Arc::as_ptr(&self.origen).cast::<()>(), Arc::as_ptr(&self.destino).cast::<()>()]
    }

    fn armar(&mut self, bytes: Vec<u8>, manijas: Vec<ManijaEnVuelo>) -> Mensaje {
        assert!(
            costo_de(bytes.len(), manijas.len()) == Ok(self.costo),
            "canal: el mensaje no coincide con su reserva"
        );
        self.usada = true;
        Mensaje { bytes, manijas, costo: self.costo, grupo: self.grupo.take() }
    }

    /// Pone el mensaje en la cola del par (o lo entrega a la llamada que
    /// espera esa respuesta).
    pub fn enviar(mut self, bytes: Vec<u8>, manijas: Vec<ManijaEnVuelo>) -> Result<(), Error> {
        let mensaje = self.armar(bytes, manijas);
        let destino = self.destino.clone();
        let origen = self.origen.clone();
        drop(self);
        poner(&destino, &origen, mensaje)
    }

    /// Envía el mensaje como llamada y espera la respuesta hasta `plazo`.
    /// Los 4 primeros bytes de `bytes` se reemplazan por el identificador de
    /// transacción.
    pub fn llamar(mut self, mut bytes: Vec<u8>, manijas: Vec<ManijaEnVuelo>, plazo: Instante) -> Result<Mensaje, Error> {
        if bytes.len() < 4 {
            return Err(Error::ArgumentoInvalido);
        }
        let origen = self.origen.clone();
        let llamada = origen.registrar_llamada()?;
        bytes[..4].copy_from_slice(&llamada.txid.to_le_bytes());
        let mensaje = self.armar(bytes, manijas);
        let destino = self.destino.clone();
        drop(self);
        if let Err(error) = poner(&destino, &origen, mensaje) {
            return match origen.retirar_llamada(&llamada) {
                Some(resultado) => resultado,
                None => Err(error),
            };
        }
        let espera = llamada.cola.esperar_mientras(
            || !llamada.listo.load(Ordering::Acquire),
            plazo,
            Interrumpible::Si,
        );
        if llamada.listo.load(Ordering::Acquire) {
            return match llamada.respuesta.lock().take() {
                Some(resultado) => resultado,
                None => panic!("canal: llamada lista sin resultado"),
            };
        }
        // Sin respuesta: la espera terminó por plazo o por aviso (si hubiera
        // terminado bien, la llamada estaría lista).
        let Err(error) = espera else {
            panic!("canal: la espera de una llamada terminó sin respuesta ni error");
        };
        match origen.retirar_llamada(&llamada) {
            Some(resultado) => resultado,
            None => Err(error),
        }
    }
}

/// Pone un mensaje con lugar reservado en `destino`. `origen` es el extremo
/// que escribió (pierde `ESCRIBIBLE` si la cola quedó llena).
fn poner(destino: &Canal, origen: &Canal, mensaje: Mensaje) -> Result<(), Error> {
    let mut descartado = None;
    let resultado = {
        let mut estado = destino.interno.lock();
        estado.reservados -= 1;
        if estado.cerrado {
            estado.bytes -= mensaje.costo;
            descartado = Some(mensaje);
            Err(Error::ParCerrado)
        } else {
            let txid = mensaje.txid().filter(|txid| txid & TXID_NUCLEO != 0);
            let posicion = txid.and_then(|txid| estado.llamadas.iter().position(|l| l.txid == txid));
            match posicion {
                Some(posicion) => {
                    // La respuesta no ocupa la cola: su cuenta pasa a la llamada.
                    estado.bytes -= mensaje.costo;
                    let llamada = estado.llamadas.swap_remove(posicion);
                    llamada.terminar(Ok(mensaje));
                }
                None => {
                    estado.cola.push_back(mensaje);
                    destino.senales.activar(senales::LEGIBLE);
                    if !estado.hay_lugar() {
                        origen.senales.limpiar(senales::ESCRIBIBLE);
                    }
                }
            }
            Ok(())
        }
    };
    drop(descartado);
    resultado
}

impl Drop for ReservaEnvio {
    fn drop(&mut self) {
        if self.usada {
            return;
        }
        {
            let mut estado = self.destino.interno.lock();
            estado.reservados -= 1;
            estado.bytes -= self.costo;
        }
        if let Some(grupo) = self.grupo.take() {
            grupo.descargar_memoria(self.costo);
        }
    }
}

/// Mensaje leído cuyo lugar sigue reservado. `confirmar` lo consume; si se
/// suelta sin confirmar, el mensaje vuelve al frente de la cola.
pub struct Lectura<'a> {
    canal: &'a Canal,
    mensaje: Option<Mensaje>,
    /// Costo del mensaje confirmado (para liberar su lugar al soltar).
    costo: u64,
}

impl Lectura<'_> {
    pub fn mensaje(&self) -> &Mensaje {
        match &self.mensaje {
            Some(mensaje) => mensaje,
            None => panic!("canal: lectura ya confirmada"),
        }
    }

    pub fn mensaje_mut(&mut self) -> &mut Mensaje {
        match &mut self.mensaje {
            Some(mensaje) => mensaje,
            None => panic!("canal: lectura ya confirmada"),
        }
    }

    /// Consume el mensaje: su lugar en la cola se libera.
    pub fn confirmar(mut self) -> Mensaje {
        let mensaje = match self.mensaje.take() {
            Some(mensaje) => mensaje,
            None => panic!("canal: lectura confirmada dos veces"),
        };
        self.costo = mensaje.costo;
        mensaje
    }
}

impl Drop for Lectura<'_> {
    fn drop(&mut self) {
        match self.mensaje.take() {
            Some(mensaje) => self.canal.devolver(mensaje),
            None => self.canal.soltar_lectura(self.costo),
        }
    }
}
