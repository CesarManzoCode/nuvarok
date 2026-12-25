//! Objeto `Maquina`: memoria física de un invitado (tabla anidada con
//! mapeos de objetos de memoria) y sus trampas de MMIO y de puertos.
//!
//! # Mapeos
//! Cada `MaquinaMapear` es una ranura: un rango de direcciones físicas del
//! invitado respaldado por un rango de un `ObjetoMemoria`. Las páginas se
//! fijan y se instalan en la tabla anidada por trozos de 2 MiB del espacio
//! del invitado, la primera vez que el invitado toca el trozo (fallo de la
//! tabla anidada resuelto por el núcleo) o todas al mapear con
//! `mapeo::CONFIRMAR`. Mientras una página está en la tabla está fijada: no
//! se recupera, no se mueve y no se copia al escribir. Una ranura se quita
//! entera con `MaquinaDesmapear`.
//!
//! # Quitar traducciones
//! Al quitar entradas de la tabla, la máquina sube su generación anidada y
//! espera con una llamada remota a que salga del invitado cada CPU que corre
//! uno de sus procesadores virtuales; cada procesador virtual vacía su ASID
//! en su próxima entrada si la generación cambió. Solo después se sueltan
//! las fijaciones (y las páginas pueden volver al asignador).
//!
//! # Orden de candados
//! `memoria` (durmiente) → `trampas` (giratorio de lectura). Nunca se espera
//! una llamada remota ni se fija memoria con un candado tomado.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use comun::llamadas::{Cache, Error, Paquete, TipoObjeto, derechos, mapeo, paquete};

use super::activacion;
use super::interfaz::{DESPLAZAMIENTO_TIPO_PAQUETE, trampa};
use super::tabla::TablaAnidada;
use crate::cpu::{MascaraCpus, ipi};
use crate::memoria::objeto::{Fijacion, ObjetoMemoria};
use crate::memoria::PAGINA;
use crate::objetos::{Objeto, Puerto, Senales, nuevo_id};
use crate::sinc::{CandadoLectura, Cerrojo};
use crate::tareas::Grupo;

/// Tamaño de un trozo de fijación (2 MiB del espacio del invitado).
const TROZO: u64 = 1 << 21;
/// Más ranuras de memoria por máquina.
pub const MAX_MAPEOS: usize = 4096;
/// Más trampas por máquina.
pub const MAX_TRAMPAS: usize = 1024;
/// Más procesadores virtuales por máquina.
pub const MAX_PROCESADORES: u32 = 256;
/// Opciones que acepta `MaquinaMapear`.
const OPCIONES_MAPEO: u32 = mapeo::PERMISOS | mapeo::CONFIRMAR;

/// Una ranura de memoria del invitado.
struct Mapeo {
    id: u64,
    inicio: u64,
    /// Fin exclusivo.
    fin: u64,
    objeto: Arc<ObjetoMemoria>,
    desplazamiento: u64,
    permisos: u32,
    cache: Cache,
    /// Fijación de cada trozo de 2 MiB (índice relativo al trozo de `inicio`).
    trozos: Vec<Option<Fijacion>>,
}

impl Mapeo {
    fn trozo_de(&self, gpa: u64) -> usize {
        ((gpa / TROZO) - (self.inicio / TROZO)) as usize
    }

    /// Rango `[desde, hasta)` del trozo `indice`, recortado a la ranura.
    fn rango_trozo(&self, indice: usize) -> (u64, u64) {
        let base = (self.inicio / TROZO + indice as u64) * TROZO;
        (base.max(self.inicio), (base + TROZO).min(self.fin))
    }
}

struct MemoriaInvitado {
    /// Ordenados por `inicio`, sin traslapes.
    mapeos: Vec<Mapeo>,
    tabla: TablaAnidada,
}

impl MemoriaInvitado {
    /// Índice de la ranura que contiene `gpa`.
    fn buscar(&self, gpa: u64) -> Option<usize> {
        let posicion = self.mapeos.partition_point(|m| m.inicio <= gpa);
        let indice = posicion.checked_sub(1)?;
        (gpa < self.mapeos[indice].fin).then_some(indice)
    }

    /// Hay una ranura que se traslapa con `[inicio, fin)`.
    fn traslapa(&self, inicio: u64, fin: u64) -> bool {
        let posicion = self.mapeos.partition_point(|m| m.inicio < fin);
        posicion.checked_sub(1).is_some_and(|i| self.mapeos[i].fin > inicio)
    }

    /// Quita de la tabla las páginas de los trozos fijados de una ranura.
    fn quitar_de_tabla(&mut self, indice: usize) {
        let MemoriaInvitado { mapeos, tabla } = self;
        let m = &mapeos[indice];
        for (t, trozo) in m.trozos.iter().enumerate() {
            if trozo.is_some() {
                let (desde, hasta) = m.rango_trozo(t);
                tabla.quitar(desde, hasta);
            }
        }
    }
}

/// Una trampa de escrituras.
struct Trampa {
    tipo: u32,
    inicio: u64,
    /// Fin exclusivo.
    fin: u64,
    puerto: Arc<Puerto>,
    clave: u64,
}

/// Resultado de resolver un fallo de la tabla anidada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallo {
    /// Ya hay traducción: el invitado puede reintentar.
    Resuelto,
    /// El núcleo no lo resuelve: sale al usuario.
    AlUsuario,
}

/// Máquina virtual.
pub struct Maquina {
    id: u64,
    senales: Senales,
    raiz: u64,
    /// Primera dirección física del invitado que la tabla anidada no cubre.
    limite: u64,
    memoria: Cerrojo<MemoriaInvitado>,
    trampas: CandadoLectura<Vec<Trampa>>,
    /// Sube cada vez que se quitan traducciones de la tabla anidada.
    generacion_anidada: AtomicU64,
    /// CPU que están corriendo un procesador virtual de esta máquina.
    en_invitado: MascaraCpus,
    procesadores: AtomicU32,
    siguiente_mapeo: AtomicU64,
}

fn nada(_: usize) {}

impl Maquina {
    /// Máquina vacía, cargada al grupo del proceso actual.
    pub fn crear() -> Result<Arc<Maquina>, Error> {
        let soporte = activacion::soporte()?;
        let proceso = crate::tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
        let grupo: Arc<Grupo> = proceso.grupo().clone();
        let tabla = TablaAnidada::nueva(soporte, grupo)?;
        let raiz = tabla.raiz();
        let limite = tabla.limite();
        Ok(Arc::new(Maquina {
            id: nuevo_id(),
            senales: Senales::new(0),
            raiz,
            limite,
            memoria: Cerrojo::new(MemoriaInvitado { mapeos: Vec::new(), tabla }),
            trampas: CandadoLectura::new(Vec::new()),
            generacion_anidada: AtomicU64::new(1),
            en_invitado: MascaraCpus::vacia(),
            procesadores: AtomicU32::new(0),
            siguiente_mapeo: AtomicU64::new(1),
        }))
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Raíz de la tabla anidada (N_CR3 o EPTP); no cambia en la vida de la máquina.
    pub fn raiz(&self) -> u64 {
        self.raiz
    }

    pub fn generacion_anidada(&self) -> u64 {
        self.generacion_anidada.load(Ordering::SeqCst)
    }

    /// CPU que corren un procesador virtual de esta máquina.
    pub fn en_invitado(&self) -> &MascaraCpus {
        &self.en_invitado
    }

    /// Cuenta un procesador virtual nuevo (`SinRecursos` sobre el máximo).
    pub fn sumar_procesador(&self) -> Result<(), Error> {
        let mut actual = self.procesadores.load(Ordering::Acquire);
        loop {
            if actual >= MAX_PROCESADORES {
                return Err(Error::SinRecursos);
            }
            match self.procesadores.compare_exchange_weak(actual, actual + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Ok(()),
                Err(visto) => actual = visto,
            }
        }
    }

    pub fn restar_procesador(&self) {
        self.procesadores.fetch_sub(1, Ordering::AcqRel);
    }

    // --- Memoria ---------------------------------------------------------------

    /// `MaquinaMapear`: mapea `[desplazamiento, desplazamiento + largo)` de
    /// `objeto` en `[gpa, gpa + largo)` del invitado con `opciones`
    /// (`mapeo::LEER` obligatorio, `ESCRIBIR`, `EJECUTAR`, `CONFIRMAR`).
    pub fn mapear(&self, objeto: Arc<ObjetoMemoria>, desplazamiento: u64, gpa: u64, largo: u64, opciones: u32) -> Result<(), Error> {
        if opciones & !OPCIONES_MAPEO != 0 || opciones & mapeo::LEER == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        if largo == 0 || largo % PAGINA != 0 || gpa % PAGINA != 0 || desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let fin = gpa.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if fin > self.limite {
            return Err(Error::FueraDeRango);
        }
        let fin_objeto = desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if fin_objeto > objeto.tamano() {
            return Err(Error::FueraDeRango);
        }
        let cantidad_trozos = ((fin - 1) / TROZO - gpa / TROZO + 1) as usize;
        let mut trozos: Vec<Option<Fijacion>> = Vec::new();
        trozos.try_reserve_exact(cantidad_trozos).map_err(|_| Error::SinMemoria)?;
        trozos.resize_with(cantidad_trozos, || None);
        let id = self.siguiente_mapeo.fetch_add(1, Ordering::Relaxed);
        let cache = objeto.cache();
        {
            let mut memoria = self.memoria.lock();
            if memoria.traslapa(gpa, fin) || self.trampa_traslapa(trampa::MMIO, gpa, fin) {
                return Err(Error::YaExiste);
            }
            if memoria.mapeos.len() >= MAX_MAPEOS {
                return Err(Error::SinRecursos);
            }
            memoria.mapeos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            let posicion = memoria.mapeos.partition_point(|m| m.inicio < gpa);
            memoria.mapeos.insert(
                posicion,
                Mapeo {
                    id,
                    inicio: gpa,
                    fin,
                    objeto,
                    desplazamiento,
                    permisos: opciones & mapeo::PERMISOS,
                    cache,
                    trozos,
                },
            );
        }
        if opciones & mapeo::CONFIRMAR != 0 {
            for trozo in 0..cantidad_trozos {
                if let Err(error) = self.llenar_trozo(gpa, id, trozo) {
                    // La ranura queda como si no se hubiera pedido: se quita entera.
                    self.quitar_ranura(id, gpa);
                    return Err(error);
                }
                crate::tareas::planificador::punto_de_preferencia();
            }
        }
        Ok(())
    }

    /// `MaquinaDesmapear`: quita las ranuras contenidas en `[gpa, gpa + largo)`.
    /// `NoEncontrado` si no hay ninguna; `ArgumentoInvalido` si una ranura
    /// queda cortada por el rango (se quitan enteras).
    pub fn desmapear(&self, gpa: u64, largo: u64) -> Result<(), Error> {
        if largo == 0 || largo % PAGINA != 0 || gpa % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let fin = gpa.checked_add(largo).ok_or(Error::FueraDeRango)?;
        let quitados: Vec<Mapeo> = {
            let mut memoria = self.memoria.lock();
            let desde = memoria.mapeos.partition_point(|m| m.fin <= gpa);
            let hasta = memoria.mapeos.partition_point(|m| m.inicio < fin);
            if desde >= hasta {
                return Err(Error::NoEncontrado);
            }
            if memoria.mapeos[desde].inicio < gpa || memoria.mapeos[hasta - 1].fin > fin {
                return Err(Error::ArgumentoInvalido);
            }
            let mut quitados = Vec::new();
            quitados.try_reserve_exact(hasta - desde).map_err(|_| Error::SinMemoria)?;
            for indice in desde..hasta {
                memoria.quitar_de_tabla(indice);
            }
            quitados.extend(memoria.mapeos.drain(desde..hasta));
            quitados
        };
        self.vaciar_invitados();
        // Recién ahora ninguna CPU puede traducir hacia esas páginas.
        drop(quitados);
        Ok(())
    }

    /// Quita la ranura `id` que empieza en `inicio`, si sigue ahí.
    fn quitar_ranura(&self, id: u64, inicio: u64) {
        let quitada = {
            let mut memoria = self.memoria.lock();
            let Some(indice) = memoria.buscar(inicio) else {
                return;
            };
            if memoria.mapeos[indice].id != id || memoria.mapeos[indice].inicio != inicio {
                return;
            }
            memoria.quitar_de_tabla(indice);
            memoria.mapeos.remove(indice)
        };
        self.vaciar_invitados();
        drop(quitada);
    }

    /// Sube la generación anidada y espera a que salga del invitado toda CPU
    /// que corre un procesador virtual de esta máquina. Sin candados tomados.
    fn vaciar_invitados(&self) {
        self.generacion_anidada.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let destinos = MascaraCpus::vacia();
        for cpu in self.en_invitado.iterar() {
            destinos.poner(cpu);
        }
        if !destinos.esta_vacia() {
            ipi::llamar_en(&destinos, nada, 0, true);
        }
    }

    /// Fija e instala el trozo `trozo` de la ranura que empieza en `inicio`
    /// con identificador `id`. Devuelve `Ok(true)` si quedó instalado (o ya
    /// lo estaba) y `Ok(false)` si la ranura cambió mientras tanto.
    fn llenar_trozo(&self, inicio: u64, id: u64, trozo: usize) -> Result<bool, Error> {
        let (objeto, desplazamiento, desde, hasta) = {
            let memoria = self.memoria.lock();
            let Some(indice) = memoria.buscar(inicio) else {
                return Ok(false);
            };
            let m = &memoria.mapeos[indice];
            if m.id != id || m.inicio != inicio {
                return Ok(false);
            }
            if m.trozos[trozo].is_some() {
                return Ok(true);
            }
            let (desde, hasta) = m.rango_trozo(trozo);
            (m.objeto.clone(), m.desplazamiento + (desde - m.inicio), desde, hasta)
        };
        // Fijar puede dormir (paginador, falta de memoria): sin candados.
        let fijacion = objeto.fijar(desplazamiento, hasta - desde)?;
        if fijacion.paginas().len() as u64 != (hasta - desde) / PAGINA {
            crate::error!(
                "virtualizacion: la fijación de {:#x}..{:#x} devolvió {} páginas",
                desde,
                hasta,
                fijacion.paginas().len()
            );
            return Err(Error::Interno);
        }
        let mut memoria = self.memoria.lock();
        let Some(indice) = memoria.buscar(inicio) else {
            return Ok(false);
        };
        let MemoriaInvitado { mapeos, tabla } = &mut *memoria;
        let m = &mut mapeos[indice];
        if m.id != id || m.inicio != inicio {
            return Ok(false);
        }
        if m.trozos[trozo].is_some() {
            return Ok(true);
        }
        if let Err(error) = tabla.instalar(desde, fijacion.paginas(), m.permisos, m.cache) {
            drop(memoria);
            // Otra CPU pudo usar las entradas recién puestas.
            self.vaciar_invitados();
            drop(fijacion);
            return Err(error);
        }
        m.trozos[trozo] = Some(fijacion);
        Ok(true)
    }

    /// Resuelve un fallo de la tabla anidada en `gpa` (lectura, escritura o
    /// ejecución según los indicadores). Puede dormir.
    pub fn resolver_fallo(&self, gpa: u64, escritura: bool, ejecucion: bool) -> Result<Fallo, Error> {
        let pagina = gpa & !(PAGINA - 1);
        let (inicio, id, trozo) = {
            let memoria = self.memoria.lock();
            let Some(indice) = memoria.buscar(pagina) else {
                return Ok(Fallo::AlUsuario);
            };
            let m = &memoria.mapeos[indice];
            if (escritura && m.permisos & mapeo::ESCRIBIR == 0) || (ejecucion && m.permisos & mapeo::EJECUTAR == 0) {
                return Ok(Fallo::AlUsuario);
            }
            let trozo = m.trozo_de(pagina);
            if m.trozos[trozo].is_some() {
                // Otro procesador virtual lo instaló, o la traducción vieja
                // del TLB ya se vació: si la hoja permite el acceso, se reintenta.
                let permite = memoria.tabla.permite(pagina, escritura, ejecucion);
                return Ok(if permite { Fallo::Resuelto } else { Fallo::AlUsuario });
            }
            (m.inicio, m.id, trozo)
        };
        match self.llenar_trozo(inicio, id, trozo) {
            Ok(_) => Ok(Fallo::Resuelto),
            Err(Error::SinMemoria) => Err(Error::SinMemoria),
            Err(error) => {
                crate::aviso!(
                    "virtualizacion: máquina {}: no se pudo fijar la memoria del invitado en {:#x} ({}); sale al usuario",
                    self.id,
                    pagina,
                    error.nombre()
                );
                Ok(Fallo::AlUsuario)
            }
        }
    }

    /// Lee `destino.len()` bytes de la memoria del invitado desde `gpa`, sin
    /// pasar de una ranura. `NoEncontrado` si no hay memoria ahí. Puede dormir.
    pub fn leer_memoria(&self, gpa: u64, destino: &mut [u8]) -> Result<(), Error> {
        let fin = gpa.checked_add(destino.len() as u64).ok_or(Error::FueraDeRango)?;
        let (objeto, desplazamiento) = {
            let memoria = self.memoria.lock();
            let indice = memoria.buscar(gpa).ok_or(Error::NoEncontrado)?;
            let m = &memoria.mapeos[indice];
            if fin > m.fin {
                return Err(Error::NoEncontrado);
            }
            (m.objeto.clone(), m.desplazamiento + (gpa - m.inicio))
        };
        objeto.leer(desplazamiento, destino)
    }

    /// Entradas de la tabla anidada que cubren `gpa`, de la raíz a la hoja
    /// (para mostrarlas cuando el procesador las rechaza). Puede dormir.
    pub fn entradas_anidadas(&self, gpa: u64) -> [u64; 5] {
        self.memoria.lock().tabla.entradas(gpa)
    }

    // --- Trampas ---------------------------------------------------------------

    fn trampa_traslapa(&self, tipo: u32, inicio: u64, fin: u64) -> bool {
        self.trampas.leer().iter().any(|t| t.tipo == tipo && t.inicio < fin && inicio < t.fin)
    }

    /// Indica si `direccion` cae en una trampa de `tipo`. No duerme.
    pub fn hay_trampa(&self, tipo: u32, direccion: u64) -> bool {
        self.trampa_traslapa(tipo, direccion, direccion.saturating_add(1))
    }

    /// Valida y devuelve el fin exclusivo de un rango de trampa.
    fn rango_trampa(&self, tipo: u32, inicio: u64, largo: u64) -> Result<u64, Error> {
        let fin = inicio.checked_add(largo).ok_or(Error::FueraDeRango)?;
        match tipo {
            trampa::MMIO => {
                if largo == 0 || inicio % PAGINA != 0 || largo % PAGINA != 0 {
                    return Err(Error::ArgumentoInvalido);
                }
                if fin > self.limite {
                    return Err(Error::FueraDeRango);
                }
            }
            trampa::PUERTOS => {
                if largo == 0 || fin > 0x1_0000 {
                    return Err(Error::FueraDeRango);
                }
            }
            _ => return Err(Error::ArgumentoInvalido),
        }
        Ok(fin)
    }

    /// `MaquinaTrampa` con puerto: las escrituras del invitado en el rango se
    /// encolan en `puerto` con `clave`.
    pub fn poner_trampa(&self, tipo: u32, inicio: u64, largo: u64, puerto: Arc<Puerto>, clave: u64) -> Result<(), Error> {
        let fin = self.rango_trampa(tipo, inicio, largo)?;
        // Orden de candados: memoria antes que trampas (una trampa de MMIO no
        // se puede traslapar con memoria mapeada).
        let memoria = self.memoria.lock();
        if tipo == trampa::MMIO && memoria.traslapa(inicio, fin) {
            return Err(Error::YaExiste);
        }
        let mut trampas = self.trampas.escribir();
        if trampas.iter().any(|t| t.tipo == tipo && t.inicio < fin && inicio < t.fin) {
            return Err(Error::YaExiste);
        }
        if trampas.len() >= MAX_TRAMPAS {
            return Err(Error::SinRecursos);
        }
        trampas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let posicion = trampas.partition_point(|t| (t.tipo, t.inicio) < (tipo, inicio));
        trampas.insert(posicion, Trampa { tipo, inicio, fin, puerto, clave });
        drop(trampas);
        drop(memoria);
        Ok(())
    }

    /// `MaquinaTrampa` con `puerto = 0`: quita las trampas de `tipo`
    /// contenidas en el rango.
    pub fn quitar_trampas(&self, tipo: u32, inicio: u64, largo: u64) -> Result<(), Error> {
        let fin = self.rango_trampa(tipo, inicio, largo)?;
        let quitadas: Vec<Trampa> = {
            let mut trampas = self.trampas.escribir();
            if trampas.iter().any(|t| t.tipo == tipo && t.inicio < fin && inicio < t.fin && (t.inicio < inicio || t.fin > fin)) {
                return Err(Error::ArgumentoInvalido);
            }
            let antes = trampas.len();
            let mut quitadas = Vec::new();
            quitadas.try_reserve_exact(antes).map_err(|_| Error::SinMemoria)?;
            let mut i = 0;
            while i < trampas.len() {
                if trampas[i].tipo == tipo && trampas[i].inicio >= inicio && trampas[i].fin <= fin {
                    quitadas.push(trampas.remove(i));
                } else {
                    i += 1;
                }
            }
            if quitadas.is_empty() {
                return Err(Error::NoEncontrado);
            }
            quitadas
        };
        // Los puertos se sueltan fuera del candado.
        drop(quitadas);
        Ok(())
    }

    /// Encola en su puerto una escritura de `tamano` bytes con `valor` en
    /// `direccion`, si cae entera en una trampa de `tipo`. Devuelve `true` si
    /// la entregó. No duerme ni pide memoria (corre con el estado vectorial
    /// del invitado cargado).
    pub fn entregar_escritura(&self, tipo: u32, direccion: u64, tamano: u8, valor: u64, procesador: u64) -> bool {
        let Some(fin) = direccion.checked_add(u64::from(tamano)) else {
            return false;
        };
        let (puerto, clave) = {
            let trampas = self.trampas.leer();
            let posicion = trampas.partition_point(|t| (t.tipo, t.inicio) <= (tipo, direccion));
            let Some(t) = posicion.checked_sub(1).map(|i| &trampas[i]) else {
                return false;
            };
            if t.tipo != tipo || direccion < t.inicio || fin > t.fin {
                return false;
            }
            (t.puerto.clone(), t.clave)
        };
        let paquete = Paquete {
            clave,
            tipo: paquete::TRAMPA_INVITADO,
            estado: 0,
            datos: [direccion, valor, u64::from(tamano) | (u64::from(tipo) << DESPLAZAMIENTO_TIPO_PAQUETE), procesador],
        };
        // Sin lugar en el puerto, o puerto cerrado: la escritura sale al usuario.
        puerto.encolar(paquete).is_ok()
    }
}

impl Objeto for Maquina {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::MaquinaVirtual
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::ESCRIBIR
            | derechos::ESPERAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}
