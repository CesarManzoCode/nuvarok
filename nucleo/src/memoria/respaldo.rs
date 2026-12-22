//! Respaldo de la memoria anónima (I-039): el mecanismo con que las páginas
//! anónimas frías salen hacia un programa que las guarda y vuelven cuando
//! alguien las toca. Dónde se guardan y cuándo se empieza lo decide ese
//! programa (`RespaldoPolitica`).
//!
//! # Piezas
//! - **Respaldo** (`Respaldo`, uno por `RespaldoCrear`): ofrece *ranuras* de
//!   una página. Cada ranura ocupada lleva una cuenta: una por cada entrada de
//!   un objeto que la apunta (los clones la comparten) y una por el pedido en
//!   vuelo que la usa. Al llegar a cero se le dice al programa con `SOLTAR` y
//!   solo vuelve a repartirse después de entregado ese pedido.
//! - **Vuelo:** un pedido de guardar o de cargar sin terminar. Viven en una
//!   tabla fija, reservada con el primer respaldo: sacar una página nunca pide
//!   memoria. Los de cargar tienen su propia cuota, así que muchos guardados
//!   no impiden traer.
//! - **Central** (`CENTRAL`): respaldos y vuelos, bajo un solo candado hoja.
//!
//! # Vida de una página (entradas del árbol de su objeto, ver `objeto`)
//! presente → *guardándose* (fuera de todas las tablas, con el TLB vaciado, y
//! el marco todavía suyo) → guardada (sin marco) → *pedida* (con el marco ya
//! reservado dentro del vuelo) → presente. Tocar una página guardándose la
//! devuelve a presente en el acto, sin esperar a nadie: el vuelo descubre al
//! terminar que la entrada ya no lleva su número y suelta la ranura. El número
//! de un vuelo no se repite hasta que termina, así que no se confunden.
//!
//! # Falta de memoria
//! El marco de una carga se reserva al pedirla: si no hay, quien tocó la
//! página espera a que salgan otras (`Paciencia`) y el programa del respaldo
//! nunca recibe una página que no tiene dónde ir. El proceso que atiende un
//! respaldo queda excluido (sus páginas no salen) y usa la reserva de
//! emergencia.
//!
//! # Si el programa muere
//! Cerrar la última manija marca el respaldo muerto; el hilo «respaldo»
//! devuelve a las listas lo que se estaba guardando, deja fallidas las páginas
//! guardadas (`ParCerrado` a quien las toque), despierta a los que esperaban y
//! registra cuántas eran y de quién.
//!
//! # Orden de candados
//! cerrojo de un objeto → `REGISTRO` → `CENTRAL` → puerto del respaldo. Con
//! `CENTRAL` tomado no se suelta ninguna referencia a un objeto. Nunca se
//! espera al programa ni se copia de o a él con un cerrojo de memoria tomado.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{
    Error, InfoRespaldo, Instante, PedidoRespaldo, PoliticaRespaldo, ResultadoRespaldo, TipoObjeto, derechos, paquete, respaldo as tipo,
    senales,
};

use super::espacio::Espacio;
use super::objeto::{Falta, ObjetoMemoria, preferencia};
use super::{DirFisica, PAGINA, PAGINA_USIZE, fisica, fisica_a_virtual, presion};
use crate::cpu::usuario as bajo;
use crate::llamadas::usuario;
use crate::objetos::puerto::ReservaPaquete;
use crate::objetos::{Objeto, Puerto, Senales};
use crate::sinc::{Candado, Cerrojo};
use crate::tareas::Grupo;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Respaldos a la vez.
const MAX_ALMACENES: usize = 32;
/// Vuelos de guardar y de cargar como mucho.
const MAX_GUARDANDO: u32 = 3072;
const MAX_CARGANDO: u32 = 1024;
const VUELOS: usize = (MAX_GUARDANDO + MAX_CARGANDO) as usize;
/// Páginas vecinas que se piden juntas como mucho.
const MAX_ADELANTADA: u32 = 63;
/// Guardados fallidos seguidos tras los que se deja descansar a un respaldo.
const RACHA_FALLOS: u32 = 64;
const RETROCESO_MINIMO_NS: i64 = 100_000_000;
const RETROCESO_MAXIMO_NS: i64 = 10_000_000_000;
/// Cuánto se espera, al pausar, a que el programa termine lo que ya tomó.
const PLAZO_PAUSA_NS: i64 = 5_000_000_000;
/// Cada cuánto repasa su trabajo pendiente el hilo «respaldo».
const PASO_HILO_NS: i64 = 20_000_000;
/// Sin que ningún vuelo termine en este tiempo, falta memoria de verdad.
const PLAZO_SIN_AVANCE_NS: i64 = 10_000_000_000;
/// Lo mismo para un proceso excluido, del que puede depender que se avance:
/// después usa la reserva de emergencia.
const PLAZO_EXCLUIDO_NS: i64 = 500_000_000;
/// Lo mismo cuando no hay nada guardándose ni se encuentra qué sacar.
const PLAZO_SIN_FRIAS_NS: i64 = 2_000_000_000;
/// Lo más que se espera por una página, aunque los vuelos avancen.
const PLAZO_TOTAL_NS: i64 = 60_000_000_000;
/// Intentos seguidos que pueden fallar habiendo memoria libre antes de
/// concluir que lo que falta no lo da sacar páginas.
const INTENTOS_CON_LIBRE: u32 = 8;
/// Cada cuánto vuelve a intentar quien espera memoria.
const PASO_PACIENCIA_NS: i64 = 100_000_000;
/// Intentos que se aguantan durante una pausa (suspender, hibernar).
const INTENTOS_EN_PAUSA: u32 = (PLAZO_TOTAL_NS / PASO_PACIENCIA_NS) as u32;
/// Páginas que saca de una vez quien se quedó sin memoria.
const LOTE_FALTA: u64 = 64;

const NADA: u16 = u16::MAX;

// ---------------------------------------------------------------------------
// Política
// ---------------------------------------------------------------------------

static EMPEZAR: AtomicU32 = AtomicU32::new(60);
static PARAR: AtomicU32 = AtomicU32::new(90);
static PREFERENCIA: AtomicU32 = AtomicU32::new(60);
static MAXIMO_EN_VUELO: AtomicU32 = AtomicU32::new(32);
static ADELANTADA: AtomicU32 = AtomicU32::new(7);

/// `RespaldoPolitica`. El máximo en vuelo y la lectura adelantada se recortan
/// a lo que admite la tabla de vuelos.
pub fn fijar_politica(p: &PoliticaRespaldo) -> Result<(), Error> {
    if p.empezar_milesimas > 1000
        || p.parar_milesimas > 1000
        || p.parar_milesimas < p.empezar_milesimas
        || p.preferencia_anonimas > 200
        || p.maximo_en_vuelo == 0
        || p._relleno != 0
    {
        return Err(Error::ArgumentoInvalido);
    }
    EMPEZAR.store(p.empezar_milesimas, Ordering::Relaxed);
    PARAR.store(p.parar_milesimas, Ordering::Relaxed);
    PREFERENCIA.store(p.preferencia_anonimas, Ordering::Relaxed);
    MAXIMO_EN_VUELO.store(p.maximo_en_vuelo.min(MAX_GUARDANDO), Ordering::Relaxed);
    ADELANTADA.store(p.lectura_adelantada.min(MAX_ADELANTADA), Ordering::Relaxed);
    presion::despertar();
    Ok(())
}

/// Política vigente.
pub fn politica() -> PoliticaRespaldo {
    PoliticaRespaldo {
        empezar_milesimas: EMPEZAR.load(Ordering::Relaxed),
        parar_milesimas: PARAR.load(Ordering::Relaxed),
        preferencia_anonimas: PREFERENCIA.load(Ordering::Relaxed),
        maximo_en_vuelo: MAXIMO_EN_VUELO.load(Ordering::Relaxed),
        lectura_adelantada: ADELANTADA.load(Ordering::Relaxed),
        _relleno: 0,
    }
}

// ---------------------------------------------------------------------------
// Ranuras
// ---------------------------------------------------------------------------

/// Bits que guardan el número de respaldo y la ranura en una entrada del
/// árbol (dentro de los de dirección, que una página guardada no usa).
const DESPLAZAMIENTO_RANURA: u32 = 12;
const BITS_RANURA: u32 = 30;
const DESPLAZAMIENTO_ALMACEN: u32 = DESPLAZAMIENTO_RANURA + BITS_RANURA;
/// Ranuras de un respaldo como mucho (4 TiB).
const MAX_RANURAS: u64 = (1 << BITS_RANURA) - 1;

/// Lugar de una página guardada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Lugar {
    almacen: u8,
    ranura: u32,
}

impl Lugar {
    pub(super) fn a_bits(self) -> u64 {
        (u64::from(self.ranura) << DESPLAZAMIENTO_RANURA) | (u64::from(self.almacen) << DESPLAZAMIENTO_ALMACEN)
    }

    pub(super) fn de_bits(e: u64) -> Lugar {
        Lugar {
            almacen: ((e >> DESPLAZAMIENTO_ALMACEN) & (MAX_ALMACENES as u64 - 1)) as u8,
            ranura: ((e >> DESPLAZAMIENTO_RANURA) & MAX_RANURAS) as u32,
        }
    }

    pub(super) fn almacen(self) -> u8 {
        self.almacen
    }
}

/// Celda de una ranura: dos bits de estado y 30 de dato.
mod celda {
    pub const ESTADO: u32 = 3 << 30;
    pub const DATO: u32 = !ESTADO;
    /// En uso: el dato es la cuenta de referencias.
    pub const EN_USO: u32 = 0;
    /// Libre: el dato es la siguiente de la fila.
    pub const LIBRE: u32 = 1 << 30;
    /// Por decirle al programa que ya no hace falta: el dato es la siguiente.
    pub const POR_SOLTAR: u32 = 2 << 30;
    /// Entregándose su `SOLTAR`.
    pub const ENTREGANDO: u32 = 3 << 30;
    /// Fin de una fila.
    pub const FIN: u32 = DATO;
}

const CELDAS_POR_PAGINA: u32 = (PAGINA / 4) as u32;

/// Fila de ranuras enlazadas por sus celdas.
#[derive(Clone, Copy)]
struct Fila {
    primera: u32,
    ultima: u32,
    cuenta: u64,
}

impl Fila {
    const VACIA: Fila = Fila { primera: celda::FIN, ultima: celda::FIN, cuenta: 0 };
}

/// Estado de las ranuras de un respaldo, en páginas reservadas al crearlo.
struct Mapa {
    paginas: Vec<DirFisica>,
    total: u32,
    /// Las ranuras desde esta nunca se usaron (y su celda no está escrita):
    /// se reparten en orden, lo que deja seguidas en el disco las páginas que
    /// salen juntas.
    nuevas: u32,
    libres: Fila,
    por_soltar: Fila,
    /// Ranuras en uso.
    ocupadas: u64,
}

impl Mapa {
    fn nuevo(total: u32) -> Result<Mapa, Error> {
        let cantidad = total.div_ceil(CELDAS_POR_PAGINA) as usize;
        let mut mapa =
            Mapa { paginas: Vec::new(), total, nuevas: 0, libres: Fila::VACIA, por_soltar: Fila::VACIA, ocupadas: 0 };
        mapa.paginas.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        for i in 0..cantidad {
            // Si falla, `Drop` devuelve las que ya se reservaron.
            mapa.paginas.push(fisica::reservar_pagina_cero()?);
            if i % 64 == 63 {
                preferencia();
            }
        }
        Ok(mapa)
    }

    fn celda(&self, ranura: u32) -> &AtomicU32 {
        assert!(ranura < self.total, "memoria: ranura {ranura} fuera de un respaldo de {}", self.total);
        let pagina = self.paginas[(ranura / CELDAS_POR_PAGINA) as usize];
        // SEGURIDAD: la página es de este mapa hasta su `Drop`, es RAM del
        // mapa directo y el índice queda dentro de ella; `AtomicU32` tiene la
        // disposición de `u32`.
        unsafe { &*fisica_a_virtual(pagina).cast::<AtomicU32>().add((ranura % CELDAS_POR_PAGINA) as usize) }
    }

    fn leer(&self, ranura: u32) -> u32 {
        self.celda(ranura).load(Ordering::Relaxed)
    }

    fn poner(&self, ranura: u32, valor: u32) {
        self.celda(ranura).store(valor, Ordering::Relaxed);
    }

    fn encolar(&self, mut fila: Fila, ranura: u32, estado: u32) -> Fila {
        self.poner(ranura, estado | celda::FIN);
        if fila.cuenta == 0 {
            fila.primera = ranura;
        } else {
            self.poner(fila.ultima, estado | ranura);
        }
        fila.ultima = ranura;
        fila.cuenta += 1;
        fila
    }

    fn desencolar(&self, mut fila: Fila) -> Option<(Fila, u32)> {
        if fila.cuenta == 0 {
            return None;
        }
        let ranura = fila.primera;
        fila.primera = self.leer(ranura) & celda::DATO;
        fila.cuenta -= 1;
        if fila.cuenta == 0 {
            fila = Fila::VACIA;
        }
        Some((fila, ranura))
    }

    fn hay_libre(&self) -> bool {
        self.nuevas < self.total || self.libres.cuenta > 0
    }

    /// Toma una ranura libre, con una referencia.
    fn tomar(&mut self) -> Option<u32> {
        let ranura = if self.nuevas < self.total {
            self.nuevas += 1;
            self.nuevas - 1
        } else {
            let (fila, ranura) = self.desencolar(self.libres)?;
            self.libres = fila;
            ranura
        };
        self.poner(ranura, celda::EN_USO | 1);
        self.ocupadas += 1;
        Some(ranura)
    }

    fn sumar(&self, ranura: u32) -> Result<(), Error> {
        let v = self.leer(ranura);
        assert!(v & celda::ESTADO == celda::EN_USO && v != 0, "memoria: referencia a la ranura {ranura}, que no está en uso ({v:#x})");
        if v & celda::DATO == celda::DATO {
            return Err(Error::SinRecursos);
        }
        self.poner(ranura, v + 1);
        Ok(())
    }

    /// Resta una referencia. Con la última la ranura pasa a la fila de por
    /// soltar, o directo a libre si el programa nunca la recibió o no la
    /// guardó (`escrita` falso).
    fn restar(&mut self, ranura: u32, escrita: bool) {
        let v = self.leer(ranura);
        assert!(v & celda::ESTADO == celda::EN_USO && v != 0, "memoria: se soltó la ranura {ranura}, que no está en uso ({v:#x})");
        if v > 1 {
            self.poner(ranura, v - 1);
            return;
        }
        self.ocupadas -= 1;
        if escrita {
            self.por_soltar = self.encolar(self.por_soltar, ranura, celda::POR_SOLTAR);
        } else {
            self.libres = self.encolar(self.libres, ranura, celda::LIBRE);
        }
    }
}

impl Drop for Mapa {
    fn drop(&mut self) {
        for &p in &self.paginas {
            fisica::liberar_pagina(p);
        }
    }
}

// ---------------------------------------------------------------------------
// Vuelos y respaldos
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paso {
    Libre,
    /// Con número y ranura, todavía sin publicar (su dueño saca la página de las tablas).
    Preparando,
    EnCola,
    /// Lo tiene el programa.
    Tomado,
    /// Un hilo lo está terminando: nadie más lo toca.
    Terminando,
}

struct Vuelo {
    generacion: u32,
    paso: Paso,
    carga: bool,
    /// Lo pidió la lectura adelantada, no quien lo necesita.
    adelantada: bool,
    lugar: Lugar,
    objeto: Weak<ObjetoMemoria>,
    pagina: u64,
    /// Marco donde llega la carga (sin referencias: es del vuelo).
    marco: DirFisica,
    siguiente: u16,
}

/// Lo que hace falta de un vuelo para terminarlo fuera del candado.
struct Datos {
    indice: u16,
    carga: bool,
    adelantada: bool,
    lugar: Lugar,
    objeto: Weak<ObjetoMemoria>,
    pagina: u64,
    marco: DirFisica,
}

/// Cola de vuelos enlazados por `siguiente`.
#[derive(Clone, Copy)]
struct Cola {
    primero: u16,
    ultimo: u16,
    cuenta: u32,
}

impl Cola {
    const VACIA: Cola = Cola { primero: NADA, ultimo: NADA, cuenta: 0 };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Estado {
    Vivo,
    /// `RespaldoRetirar`: no recibe nada y se pide todo de vuelta.
    Retirando,
    /// Ya devolvió todo.
    Retirado,
    /// Se cerró su última manija.
    Muerto,
}

struct Almacen {
    objeto: Weak<Respaldo>,
    /// `Respaldo::id`: el número de almacén se vuelve a usar, este no.
    id: u64,
    aviso: Arc<ReservaPaquete>,
    prioridad: u32,
    estado: Estado,
    mapa: Mapa,
    cargas: Cola,
    guardar: Cola,
    /// Vuelos de este respaldo que no están libres.
    vuelos: u32,
    /// Los que tiene el programa o se están terminando.
    fuera: u32,
    /// Ya se encoló el paquete y el programa todavía no vació lo pendiente.
    avisado: bool,
    racha_fallos: u32,
    retroceso_ns: i64,
    descansa_hasta: Instante,
    /// Ya se registró lo que se perdió con su muerte.
    contado: bool,
    guardadas: u64,
    cargadas: u64,
    soltadas: u64,
    fallos_guardar: u64,
    fallos_cargar: u64,
}

impl Almacen {
    /// Pedidos que el programa puede tomar ahora. En pausa solo las cargas:
    /// lo que hay en el disco tiene que seguir valiendo para la imagen.
    fn visibles(&self) -> u64 {
        let otros = if en_pausa() { 0 } else { self.mapa.por_soltar.cuenta + u64::from(self.guardar.cuenta) };
        u64::from(self.cargas.cuenta) + otros
    }

    /// Avisa al programa si pasó de no haber pedidos a haberlos.
    fn avisar(&mut self) {
        let n = self.visibles();
        if n == 0 || self.avisado || self.estado == Estado::Muerto {
            return;
        }
        // Un puerto cerrado no recibe nada: el programa todavía puede tomar
        // sin aviso, y si se fue su manija se cierra.
        self.avisado = self.aviso.encolar(0, [n, 0, 0, 0]).is_ok();
    }
}

struct Central {
    almacenes: [Option<Almacen>; MAX_ALMACENES],
    vuelos: Vec<Vuelo>,
    libres: u16,
}

static CENTRAL: Candado<Central> =
    Candado::new(Central { almacenes: [const { None }; MAX_ALMACENES], vuelos: Vec::new(), libres: NADA });

/// Respaldos que aceptan páginas.
static VIVOS: AtomicU32 = AtomicU32::new(0);
static GUARDANDO: AtomicU32 = AtomicU32::new(0);
static CARGANDO: AtomicU32 = AtomicU32::new(0);
static CANCELADAS: AtomicU64 = AtomicU64::new(0);
static PERDIDAS: AtomicU64 = AtomicU64::new(0);
static PAUSA: AtomicBool = AtomicBool::new(false);

/// Sube cada vez que un vuelo queda libre: hay un hueco en la tabla y, si era
/// un guardado, quizá un marco más.
static AVANCE: AtomicU64 = AtomicU64::new(0);
static COLA_AVANCE: ColaEspera = ColaEspera::nueva();

fn en_pausa() -> bool {
    PAUSA.load(Ordering::Acquire)
}

/// Indica si hay algún respaldo que acepte páginas.
pub fn hay() -> bool {
    VIVOS.load(Ordering::Acquire) != 0
}

/// Páginas guardándose ahora.
pub(super) fn guardando() -> u64 {
    u64::from(GUARDANDO.load(Ordering::Relaxed))
}

fn avance() -> u64 {
    AVANCE.load(Ordering::Acquire)
}

fn avanzar() {
    AVANCE.fetch_add(1, Ordering::AcqRel);
    COLA_AVANCE.despertar_todos();
}

/// Espera a que termine algún vuelo después de `visto`.
pub(super) fn esperar_avance(visto: u64, plazo: Instante, modo: Interrumpible) -> Result<(), Error> {
    COLA_AVANCE.esperar_mientras(|| avance() == visto, plazo, modo)
}

impl Central {
    fn almacen(&mut self, numero: u8) -> &mut Almacen {
        self.almacenes[usize::from(numero)].as_mut().expect("memoria: una ranura o un vuelo apunta a un respaldo que ya no existe")
    }

    /// El respaldo de `r`, si no terminó de desmontarse.
    fn de(&mut self, r: &Respaldo) -> Option<&mut Almacen> {
        self.almacenes[usize::from(r.numero)].as_mut().filter(|a| a.id == r.id)
    }

    fn encolar_vuelo(&mut self, indice: u16, al_frente: bool) {
        let (numero, carga) = {
            let v = &mut self.vuelos[usize::from(indice)];
            v.paso = Paso::EnCola;
            v.siguiente = NADA;
            (v.lugar.almacen, v.carga)
        };
        let a = self.almacen(numero);
        let mut cola = if carga { a.cargas } else { a.guardar };
        if cola.cuenta == 0 {
            cola.primero = indice;
            cola.ultimo = indice;
        } else if al_frente {
            self.vuelos[usize::from(indice)].siguiente = cola.primero;
            cola.primero = indice;
        } else {
            self.vuelos[usize::from(cola.ultimo)].siguiente = indice;
            cola.ultimo = indice;
        }
        cola.cuenta += 1;
        let a = self.almacen(numero);
        if carga {
            a.cargas = cola;
        } else {
            a.guardar = cola;
        }
    }

    /// Saca el primero de la cola de cargas o de guardados y lo deja en `paso`.
    fn sacar_vuelo(&mut self, numero: u8, carga: bool, paso: Paso) -> Option<u16> {
        let a = self.almacen(numero);
        let mut cola = if carga { a.cargas } else { a.guardar };
        if cola.cuenta == 0 {
            return None;
        }
        let indice = cola.primero;
        let v = &mut self.vuelos[usize::from(indice)];
        cola.primero = v.siguiente;
        v.siguiente = NADA;
        v.paso = paso;
        cola.cuenta -= 1;
        if cola.cuenta == 0 {
            cola = Cola::VACIA;
        }
        let a = self.almacen(numero);
        if carga {
            a.cargas = cola;
        } else {
            a.guardar = cola;
        }
        a.fuera += 1;
        Some(indice)
    }

    fn nuevo_vuelo(&mut self, carga: bool, adelantada: bool, lugar: Lugar, objeto: Weak<ObjetoMemoria>, pagina: u64, marco: DirFisica) -> u16 {
        let indice = self.libres;
        assert!(indice != NADA, "memoria: sin vuelos libres dentro de las cuotas de guardar y cargar");
        let v = &mut self.vuelos[usize::from(indice)];
        self.libres = v.siguiente;
        *v = Vuelo { generacion: v.generacion.wrapping_add(1), paso: Paso::Preparando, carga, adelantada, lugar, objeto, pagina, marco, siguiente: NADA };
        if carga { &CARGANDO } else { &GUARDANDO }.fetch_add(1, Ordering::Relaxed);
        self.almacen(lugar.almacen).vuelos += 1;
        indice
    }

    /// Datos de un vuelo que quien llama acaba de dejar `Terminando`.
    fn datos(&mut self, indice: u16) -> Datos {
        let v = &mut self.vuelos[usize::from(indice)];
        Datos {
            indice,
            carga: v.carga,
            adelantada: v.adelantada,
            lugar: v.lugar,
            objeto: core::mem::take(&mut v.objeto),
            pagina: v.pagina,
            marco: v.marco,
        }
    }

    /// Libera un vuelo en `Terminando` (o `Preparando`, que no cuenta en `fuera`).
    fn liberar_vuelo(&mut self, indice: u16) {
        let v = &mut self.vuelos[usize::from(indice)];
        let (paso, carga, numero) = (v.paso, v.carga, v.lugar.almacen);
        v.paso = Paso::Libre;
        v.siguiente = self.libres;
        self.libres = indice;
        if carga { &CARGANDO } else { &GUARDANDO }.fetch_sub(1, Ordering::Relaxed);
        let a = self.almacen(numero);
        a.vuelos -= 1;
        if paso != Paso::Preparando {
            a.fuera -= 1;
        }
    }

    /// Respaldo para la próxima página: el vivo de mayor prioridad con lugar.
    /// Una página que ese ya rechazó va al de menor prioridad.
    fn elegir(&self, rechazada: bool) -> Option<u8> {
        let ahora = crate::reloj::monotonico();
        let mut elegido: Option<(u8, u32)> = None;
        for (i, a) in self.almacenes.iter().enumerate() {
            let Some(a) = a else { continue };
            if a.estado != Estado::Vivo || !a.mapa.hay_libre() || a.descansa_hasta > ahora {
                continue;
            }
            let mejor = match elegido {
                None => true,
                Some((_, p)) if rechazada => a.prioridad < p,
                Some((_, p)) => a.prioridad > p,
            };
            if mejor {
                elegido = Some((i as u8, a.prioridad));
            }
        }
        elegido.map(|(i, _)| i)
    }
}

// --- Lo que piden los objetos (con su cerrojo tomado) -----------------------

/// Reserva vuelo y ranura para guardar una página. `dirigida`: la pidió
/// `RespaldoExpulsar`, así que solo la limita la tabla y no la política.
pub(super) fn preparar_guardado(objeto: &Weak<ObjetoMemoria>, pagina: u64, rechazada: bool, dirigida: bool) -> Option<u16> {
    let maximo = if dirigida { MAX_GUARDANDO } else { MAXIMO_EN_VUELO.load(Ordering::Relaxed) };
    if en_pausa() || !hay() {
        return None;
    }
    let mut c = CENTRAL.lock();
    if GUARDANDO.load(Ordering::Relaxed) >= maximo {
        return None;
    }
    let numero = c.elegir(rechazada)?;
    let ranura = c.almacen(numero).mapa.tomar()?;
    Some(c.nuevo_vuelo(false, false, Lugar { almacen: numero, ranura }, objeto.clone(), pagina, DirFisica(0)))
}

/// Publica un guardado cuya página ya salió de todas las tablas. `false` si
/// el respaldo dejó de aceptar mientras tanto: el vuelo queda libre y la
/// página sigue siendo de su objeto.
pub(super) fn publicar_guardado(indice: u16) -> bool {
    let mut c = CENTRAL.lock();
    let lugar = c.vuelos[usize::from(indice)].lugar;
    let a = c.almacen(lugar.almacen);
    if a.estado == Estado::Vivo && !en_pausa() {
        c.encolar_vuelo(indice, false);
        c.almacen(lugar.almacen).avisar();
        return true;
    }
    a.mapa.restar(lugar.ranura, false);
    let objeto = c.datos(indice).objeto;
    c.liberar_vuelo(indice);
    drop(c);
    drop(objeto);
    avanzar();
    false
}

/// Por qué no se pudo pedir una carga.
pub(super) enum SinCarga {
    /// La tabla está llena: hay que esperar desde este avance.
    Llena(u64),
    /// El respaldo murió: el contenido se perdió.
    Perdida,
}

/// Pide de vuelta la página `pagina` de `objeto`, guardada en `lugar`, hacia
/// `marco`. El vuelo toma su propia referencia a la ranura.
pub(super) fn pedir_carga(
    lugar: Lugar,
    objeto: &Weak<ObjetoMemoria>,
    pagina: u64,
    marco: DirFisica,
    adelantada: bool,
) -> Result<(), SinCarga> {
    let mut c = CENTRAL.lock();
    if c.almacen(lugar.almacen).estado == Estado::Muerto {
        return Err(SinCarga::Perdida);
    }
    if CARGANDO.load(Ordering::Relaxed) >= MAX_CARGANDO || c.almacen(lugar.almacen).mapa.sumar(lugar.ranura).is_err() {
        return Err(SinCarga::Llena(avance()));
    }
    let indice = c.nuevo_vuelo(true, adelantada, lugar, objeto.clone(), pagina, marco);
    c.encolar_vuelo(indice, false);
    c.almacen(lugar.almacen).avisar();
    Ok(())
}

/// Páginas vecinas que se piden junto con la tocada.
pub(super) fn adelantada() -> u64 {
    u64::from(ADELANTADA.load(Ordering::Relaxed))
}

/// Un clon apunta también a `lugar`.
pub(super) fn sumar_referencia(lugar: Lugar) -> Result<(), Error> {
    CENTRAL.lock().almacen(lugar.almacen).mapa.sumar(lugar.ranura)
}

/// Una entrada dejó de apuntar a `lugar`.
pub(super) fn soltar_referencia(lugar: Lugar) {
    let mut c = CENTRAL.lock();
    let a = c.almacen(lugar.almacen);
    a.mapa.restar(lugar.ranura, true);
    a.avisar();
}

/// Cuenta una página que se volvió a usar mientras se guardaba.
pub(super) fn contar_cancelada() {
    CANCELADAS.fetch_add(1, Ordering::Relaxed);
}

/// Objetos que tienen o tuvieron páginas guardadas: los que recorre el hilo
/// para traer todo o marcar lo perdido, estén o no mapeados.
static REGISTRO: Cerrojo<Vec<Weak<ObjetoMemoria>>> = Cerrojo::new(Vec::new());

/// Anota un objeto en el registro (una vez en su vida).
pub(super) fn registrar(objeto: &Weak<ObjetoMemoria>) -> Result<(), Error> {
    let mut lista = REGISTRO.lock();
    if lista.len() == lista.capacity() {
        lista.retain(|o| o.strong_count() > 0);
        // Con la mitad libre, el próximo repaso queda lejos: cada alta cuesta
        // en promedio lo mismo.
        let falta = lista.len().max(32);
        lista.try_reserve(falta).map_err(|_| Error::SinMemoria)?;
    }
    lista.push(objeto.clone());
    Ok(())
}

fn registrados() -> Result<Vec<Weak<ObjetoMemoria>>, Error> {
    let lista = REGISTRO.lock();
    let mut copia = Vec::new();
    copia.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
    copia.extend(lista.iter().filter(|o| o.strong_count() > 0).cloned());
    Ok(copia)
}

// --- Terminar un vuelo (sin cerrojos ni candados) ---------------------------

/// Cómo termina un guardado.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Guardado {
    Bien,
    Fallo,
    /// No llegó a hacerse (pausa, muerte del respaldo o página que se volvió a usar).
    Cancelado,
}

fn terminar_guardado(d: Datos, como: Guardado) {
    let acepta = como == Guardado::Bien && CENTRAL.lock().almacen(d.lugar.almacen).estado == Estado::Vivo;
    // Si la entrada pasa a apuntar a la ranura, se queda con la referencia del vuelo.
    let quedo = d
        .objeto
        .upgrade()
        .is_some_and(|o| o.terminar_guardado(d.pagina, d.indice, d.lugar, acepta, como == Guardado::Fallo));
    {
        let mut c = CENTRAL.lock();
        let ahora = crate::reloj::monotonico();
        let a = c.almacen(d.lugar.almacen);
        match como {
            Guardado::Bien => {
                a.guardadas += 1;
                a.racha_fallos = 0;
                a.retroceso_ns = RETROCESO_MINIMO_NS;
            }
            Guardado::Fallo => {
                a.fallos_guardar += 1;
                a.racha_fallos += 1;
                if a.racha_fallos >= RACHA_FALLOS {
                    a.racha_fallos = 0;
                    a.descansa_hasta = ahora.saturating_add(a.retroceso_ns);
                    a.retroceso_ns = (a.retroceso_ns * 2).min(RETROCESO_MAXIMO_NS);
                }
            }
            Guardado::Cancelado => {}
        }
        if !quedo {
            a.mapa.restar(d.lugar.ranura, como == Guardado::Bien);
        }
        a.avisar();
        c.liberar_vuelo(d.indice);
    }
    avanzar();
    presion::vuelo_terminado();
}

fn terminar_carga(d: Datos, resultado: Result<(), Error>) {
    let usado = d
        .objeto
        .upgrade()
        .is_some_and(|o| o.terminar_carga(d.pagina, d.lugar, d.marco, d.adelantada, resultado));
    if !usado {
        fisica::liberar_pagina(d.marco);
    }
    {
        let mut c = CENTRAL.lock();
        let a = c.almacen(d.lugar.almacen);
        match resultado {
            Ok(()) => a.cargadas += 1,
            Err(_) => a.fallos_cargar += 1,
        }
        a.mapa.restar(d.lugar.ranura, true);
        a.avisar();
        c.liberar_vuelo(d.indice);
    }
    avanzar();
}

// ---------------------------------------------------------------------------
// El objeto `Respaldo`
// ---------------------------------------------------------------------------

/// Respaldo de la memoria anónima. Ver la documentación del módulo.
pub struct Respaldo {
    id: u64,
    numero: u8,
    senales: Senales,
}

/// Pedido sacado de las colas para entregarlo.
enum Toma {
    Cargar { id: u64, ranura: u32 },
    Soltar { ranura: u32 },
    Guardar { indice: u16, id: u64, ranura: u32, objeto: Weak<ObjetoMemoria>, pagina: u64 },
}

/// Identificador de un pedido: generación y número del vuelo.
fn id_de(indice: u16, generacion: u32) -> u64 {
    (u64::from(generacion) << 16) | u64::from(indice)
}

impl Respaldo {
    /// `RespaldoCrear`: `ranuras` lugares de una página cuyos pedidos se
    /// avisan en `puerto` con `clave`. El proceso que llama queda excluido y
    /// crítico para la memoria (lo hace el manejador de la llamada).
    pub fn crear(puerto: &Arc<Puerto>, clave: u64, ranuras: u64, prioridad: u32) -> Result<Arc<Respaldo>, Error> {
        if ranuras == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        if ranuras > MAX_RANURAS {
            return Err(Error::FueraDeRango);
        }
        preparar_tabla()?;
        iniciar_hilo()?;
        let mapa = Mapa::nuevo(ranuras as u32)?;
        let aviso = puerto.reservar(clave, paquete::RESPALDO)?;
        let id = crate::objetos::nuevo_id();
        let mut c = CENTRAL.lock();
        let Some(numero) = c.almacenes.iter().position(Option::is_none) else {
            drop(c);
            return Err(Error::SinRecursos);
        };
        let respaldo = Arc::new(Respaldo { id, numero: numero as u8, senales: Senales::new(0) });
        c.almacenes[numero] = Some(Almacen {
            objeto: Arc::downgrade(&respaldo),
            id,
            aviso,
            prioridad,
            estado: Estado::Vivo,
            mapa,
            cargas: Cola::VACIA,
            guardar: Cola::VACIA,
            vuelos: 0,
            fuera: 0,
            avisado: false,
            racha_fallos: 0,
            retroceso_ns: RETROCESO_MINIMO_NS,
            descansa_hasta: 0,
            contado: false,
            guardadas: 0,
            cargadas: 0,
            soltadas: 0,
            fallos_guardar: 0,
            fallos_cargar: 0,
        });
        VIVOS.fetch_add(1, Ordering::AcqRel);
        drop(c);
        crate::info!("memoria: respaldo {} con {} ranuras y prioridad {}", id, ranuras, prioridad);
        presion::despertar();
        Ok(respaldo)
    }

    /// Saca el próximo pedido: primero las cargas (alguien espera), después
    /// las ranuras por soltar y al final los guardados. Si no queda ninguno,
    /// el siguiente que llegue vuelve a avisar.
    fn siguiente(&self) -> Option<Toma> {
        let mut c = CENTRAL.lock();
        let a = c.de(self)?;
        if a.estado == Estado::Muerto {
            return None;
        }
        if let Some(indice) = c.sacar_vuelo(self.numero, true, Paso::Tomado) {
            let v = &c.vuelos[usize::from(indice)];
            return Some(Toma::Cargar { id: id_de(indice, v.generacion), ranura: v.lugar.ranura });
        }
        if !en_pausa() {
            let a = c.almacen(self.numero);
            if let Some((fila, ranura)) = a.mapa.desencolar(a.mapa.por_soltar) {
                a.mapa.por_soltar = fila;
                a.mapa.poner(ranura, celda::ENTREGANDO);
                return Some(Toma::Soltar { ranura });
            }
            if let Some(indice) = c.sacar_vuelo(self.numero, false, Paso::Tomado) {
                let v = &c.vuelos[usize::from(indice)];
                return Some(Toma::Guardar {
                    indice,
                    id: id_de(indice, v.generacion),
                    ranura: v.lugar.ranura,
                    objeto: v.objeto.clone(),
                    pagina: v.pagina,
                });
            }
        }
        c.almacen(self.numero).avisado = false;
        None
    }

    /// Pasa a `Terminando` el vuelo `id` si lo tiene el programa.
    fn reclamar(&self, id: u64) -> Option<Datos> {
        let mut c = CENTRAL.lock();
        c.de(self)?;
        let indice = (id & 0xffff) as u16;
        let v = c.vuelos.get_mut(usize::from(indice))?;
        if v.paso != Paso::Tomado || v.lugar.almacen != self.numero || id_de(indice, v.generacion) != id {
            return None;
        }
        v.paso = Paso::Terminando;
        Some(c.datos(indice))
    }

    /// Un vuelo reclamado vuelve a manos del programa (`en_cola` falso) o al
    /// frente de su cola. Si el respaldo murió mientras tanto, o es un
    /// guardado que volvería a la cola en una pausa (que espera a que no quede
    /// ninguno), se lo devuelve a quien llama para que lo termine.
    fn devolver(&self, d: Datos, en_cola: bool) -> Option<Datos> {
        let mut c = CENTRAL.lock();
        if c.almacen(self.numero).estado == Estado::Muerto || (en_cola && !d.carga && en_pausa()) {
            return Some(d);
        }
        let v = &mut c.vuelos[usize::from(d.indice)];
        v.objeto = d.objeto;
        if en_cola {
            c.encolar_vuelo(d.indice, true);
            let a = c.almacen(self.numero);
            a.fuera -= 1;
            a.avisar();
        } else {
            v.paso = Paso::Tomado;
        }
        None
    }

    /// `RespaldoTomar`: entrega hasta `cantidad` pedidos en `pedidos`, con el
    /// contenido del guardado `i` en `bufer[i * 4096..]`. Si una copia falla,
    /// ese pedido vuelve a su cola y se devuelven los anteriores.
    pub fn tomar(&self, pedidos: u64, cantidad: usize, bufer: u64) -> Result<u64, Error> {
        let mut n = 0u64;
        while (n as usize) < cantidad {
            let Some(toma) = self.siguiente() else {
                break;
            };
            let (pedido, marco) = match &toma {
                Toma::Cargar { id, ranura, .. } => (PedidoRespaldo { tipo: tipo::CARGAR, _relleno: 0, id: *id, ranura: u64::from(*ranura) }, None),
                Toma::Soltar { ranura } => (PedidoRespaldo { tipo: tipo::SOLTAR, _relleno: 0, id: 0, ranura: u64::from(*ranura) }, None),
                Toma::Guardar { indice, id, ranura, objeto, pagina } => {
                    let marco = objeto.upgrade().and_then(|o| o.tomar_guardando(*pagina, *indice));
                    if marco.is_none() {
                        // Se volvió a usar antes de entregarla.
                        if let Some(d) = self.reclamar(*id) {
                            terminar_guardado(d, Guardado::Cancelado);
                        }
                        continue;
                    }
                    (PedidoRespaldo { tipo: tipo::GUARDAR, _relleno: 0, id: *id, ranura: u64::from(*ranura) }, marco)
                }
            };
            let mut resultado = Ok(());
            if let Some(dir) = marco {
                // SEGURIDAD: el marco es RAM del mapa directo y no se libera:
                // `tomar_guardando` le sumó una referencia. Si alguien vuelve a
                // usar la página durante la copia, lo copiado puede quedar a
                // medias, pero ese guardado ya está cancelado y no se usa.
                resultado = unsafe { bajo::copiar_a_usuario(bufer + n * PAGINA, fisica_a_virtual(dir), PAGINA_USIZE) }
                    .map_err(|()| Error::DireccionInvalida);
                super::objeto::soltar_marco(dir);
            }
            if resultado.is_ok() {
                resultado = usuario::escribir(pedidos + n * size_of::<PedidoRespaldo>() as u64, &pedido);
            }
            self.entregada(toma, resultado.is_ok());
            if let Err(e) = resultado {
                // Devuelve menos de lo que cabía sin haber vaciado las colas:
                // lo que queda se avisa otra vez.
                let mut c = CENTRAL.lock();
                if let Some(a) = c.de(self) {
                    a.avisado = false;
                    a.avisar();
                }
                drop(c);
                return if n == 0 { Err(e) } else { Ok(n) };
            }
            n += 1;
            preferencia();
        }
        Ok(n)
    }

    /// Cierra la entrega de un pedido: con `bien` falso vuelve a donde estaba.
    fn entregada(&self, toma: Toma, bien: bool) {
        match toma {
            Toma::Soltar { ranura } => {
                let mut c = CENTRAL.lock();
                let Some(a) = c.de(self) else { return };
                if bien {
                    a.soltadas += 1;
                    a.mapa.libres = a.mapa.encolar(a.mapa.libres, ranura, celda::LIBRE);
                } else {
                    a.mapa.por_soltar = a.mapa.encolar(a.mapa.por_soltar, ranura, celda::POR_SOLTAR);
                }
            }
            Toma::Cargar { id, .. } | Toma::Guardar { id, .. } => {
                if !bien
                    && let Some(d) = self.reclamar(id)
                    && let Some(d) = self.devolver(d, true)
                {
                    abandonar(d);
                }
            }
        }
    }

    /// `RespaldoCompletar`: termina pedidos tomados. Se detiene en el primero
    /// que no vale; los anteriores ya quedaron terminados.
    pub fn completar(&self, resultados: u64, cantidad: usize, bufer: u64) -> Result<(), Error> {
        for i in 0..cantidad as u64 {
            let r: ResultadoRespaldo = usuario::leer(resultados + i * size_of::<ResultadoRespaldo>() as u64)?;
            let d = self.reclamar(r.id).ok_or(Error::ArgumentoInvalido)?;
            let resultado = if r.estado == 0 { Ok(()) } else { Err(Error::desde_codigo(r.estado).unwrap_or(Error::Hardware)) };
            if !d.carga {
                terminar_guardado(d, if resultado.is_ok() { Guardado::Bien } else { Guardado::Fallo });
            } else {
                if resultado.is_ok() {
                    // SEGURIDAD: el marco es del vuelo, que este hilo reclamó:
                    // ningún árbol ni tabla lo tiene y nadie más lo toca.
                    let copia = unsafe { bajo::copiar_desde_usuario(fisica_a_virtual(d.marco), bufer + i * PAGINA, PAGINA_USIZE) };
                    if copia.is_err() {
                        if let Some(d) = self.devolver(d, false) {
                            abandonar(d);
                        }
                        return Err(Error::DireccionInvalida);
                    }
                }
                terminar_carga(d, resultado);
            }
            preferencia();
        }
        Ok(())
    }

    /// `RespaldoInfo`.
    pub fn info(&self) -> Result<InfoRespaldo, Error> {
        let mut c = CENTRAL.lock();
        let a = c.de(self).ok_or(Error::EstadoIncorrecto)?;
        Ok(InfoRespaldo {
            ranuras: u64::from(a.mapa.total),
            ocupadas: a.mapa.ocupadas,
            pendientes: u64::from(a.vuelos) + a.mapa.por_soltar.cuenta,
            guardadas: a.guardadas,
            cargadas: a.cargadas,
            soltadas: a.soltadas,
            fallos_guardar: a.fallos_guardar,
            fallos_cargar: a.fallos_cargar,
        })
    }

    /// `RespaldoRetirar`: deja de recibir páginas y el hilo «respaldo» pide
    /// de vuelta las que tiene. Repetirlo no hace nada.
    pub fn retirar(&self) -> Result<(), Error> {
        {
            let mut c = CENTRAL.lock();
            let a = c.de(self).ok_or(Error::EstadoIncorrecto)?;
            match a.estado {
                Estado::Vivo => {
                    a.estado = Estado::Retirando;
                    VIVOS.fetch_sub(1, Ordering::AcqRel);
                }
                Estado::Retirando | Estado::Retirado => return Ok(()),
                Estado::Muerto => return Err(Error::EstadoIncorrecto),
            }
        }
        despertar_hilo();
        Ok(())
    }
}

impl Objeto for Respaldo {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Respaldo
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    /// Corre sin poder dormir: solo lo marca; el resto lo hace el hilo.
    fn al_cerrar_ultima_manija(&self) {
        {
            let mut c = CENTRAL.lock();
            let Some(a) = c.de(self) else { return };
            if a.estado == Estado::Muerto {
                return;
            }
            if a.estado == Estado::Vivo {
                VIVOS.fetch_sub(1, Ordering::AcqRel);
            }
            a.estado = Estado::Muerto;
        }
        despertar_hilo();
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

/// Termina un vuelo que ya no va a hacer nadie: lo que se guardaba vuelve a
/// usarse y lo que se cargaba queda fallido.
fn abandonar(d: Datos) {
    if d.carga {
        terminar_carga(d, Err(Error::ParCerrado));
    } else {
        terminar_guardado(d, Guardado::Cancelado);
    }
}

/// Reserva la tabla de vuelos con el primer respaldo.
fn preparar_tabla() -> Result<(), Error> {
    if !CENTRAL.lock().vuelos.is_empty() {
        return Ok(());
    }
    let mut vuelos: Vec<Vuelo> = Vec::new();
    vuelos.try_reserve_exact(VUELOS).map_err(|_| Error::SinMemoria)?;
    vuelos.extend((0..VUELOS).map(|i| Vuelo {
        generacion: 0,
        paso: Paso::Libre,
        carga: false,
        adelantada: false,
        lugar: Lugar { almacen: 0, ranura: 0 },
        objeto: Weak::new(),
        pagina: 0,
        marco: DirFisica(0),
        siguiente: if i + 1 < VUELOS { i as u16 + 1 } else { NADA },
    }));
    let mut c = CENTRAL.lock();
    // Otro hilo pudo ponerla a la vez: la que sobra se suelta sin el candado.
    if c.vuelos.is_empty() {
        core::mem::swap(&mut c.vuelos, &mut vuelos);
        c.libres = 0;
    }
    drop(c);
    drop(vuelos);
    Ok(())
}

// ---------------------------------------------------------------------------
// Hilo «respaldo»: retirar, desmontar lo muerto y traer lo de los excluidos
// ---------------------------------------------------------------------------

static HILO_CREADO: AtomicBool = AtomicBool::new(false);
static TRABAJO: AtomicBool = AtomicBool::new(false);
static COLA_HILO: ColaEspera = ColaEspera::nueva();
/// Espacios excluidos cuyas páginas guardadas hay que traer.
static POR_TRAER: Candado<Vec<Weak<Espacio>>> = Candado::new(Vec::new());

fn despertar_hilo() {
    TRABAJO.store(true, Ordering::Release);
    COLA_HILO.despertar_todos();
}

fn iniciar_hilo() -> Result<(), Error> {
    if HILO_CREADO.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    crate::tareas::hilo_del_nucleo("respaldo", bucle, 0)
        .map(|_| ())
        .inspect_err(|_| HILO_CREADO.store(false, Ordering::Release))
}

fn bucle(_dato: usize) {
    let mut pendiente = false;
    let mut avisado_en: Instante = 0;
    loop {
        if !pendiente {
            // Sin plazo solo vuelve cuando hay trabajo.
            let _ = COLA_HILO.esperar_mientras(|| !TRABAJO.load(Ordering::Acquire), comun::llamadas::PLAZO_INFINITO, Interrumpible::No);
        }
        TRABAJO.store(false, Ordering::Release);
        let visto = avance();
        pendiente = traer_excluidos();
        for numero in 0..MAX_ALMACENES as u8 {
            let estado = CENTRAL.lock().almacenes[usize::from(numero)].as_ref().map(|a| a.estado);
            pendiente |= match estado {
                Some(Estado::Muerto) => !desmontar(numero),
                Some(Estado::Retirando) => !devolver_todo(numero, &mut avisado_en),
                _ => false,
            };
        }
        if pendiente {
            let _ = esperar_avance(visto, crate::reloj::monotonico().saturating_add(PASO_HILO_NS), Interrumpible::No);
        }
    }
}

/// Pide que vuelva lo guardado de un espacio recién excluido. No espera.
pub(super) fn traer_despues(espacio: &Arc<Espacio>) {
    if !HILO_CREADO.load(Ordering::Acquire) {
        // Nunca hubo respaldo: no hay nada guardado.
        return;
    }
    {
        let mut lista = POR_TRAER.lock();
        if lista.try_reserve(1).is_err() {
            drop(lista);
            crate::aviso!("memoria: sin memoria para anotar que vuelva lo guardado de un proceso excluido; volverá al tocarse");
            return;
        }
        lista.push(Arc::downgrade(espacio));
    }
    despertar_hilo();
}

/// Trae lo de los excluidos. Devuelve si queda algo por traer.
fn traer_excluidos() -> bool {
    let mut lista = core::mem::take(&mut *POR_TRAER.lock());
    lista.retain(|e| {
        let Some(espacio) = e.upgrade() else { return false };
        espacio.esta_excluido() && !matches!(espacio.traer_guardadas(), Ok(0))
    });
    if lista.is_empty() {
        return false;
    }
    let mut actual = POR_TRAER.lock();
    // Los que llegaron mientras tanto se suman a los que faltan.
    if lista.try_reserve(actual.len()).is_ok() {
        lista.append(&mut *actual);
        core::mem::swap(&mut *actual, &mut lista);
    }
    drop(actual);
    drop(lista);
    true
}

/// Un paso de la retirada. Devuelve si ya terminó.
fn devolver_todo(numero: u8, avisado_en: &mut Instante) -> bool {
    let vacio = {
        let mut c = CENTRAL.lock();
        let a = c.almacen(numero);
        if a.estado == Estado::Retirando && a.mapa.ocupadas == 0 && a.vuelos == 0 {
            a.estado = Estado::Retirado;
            Some(a.objeto.clone())
        } else {
            None
        }
    };
    if let Some(objeto) = vacio {
        if let Some(r) = objeto.upgrade() {
            crate::info!("memoria: el respaldo {} devolvió todo lo que tenía", r.id);
            r.senales.activar(senales::SENALADO);
        }
        return true;
    }
    let Ok(objetos) = registrados() else { return false };
    for o in objetos {
        let Some(o) = o.upgrade() else { continue };
        let (_, falta) = o.traer(0, u64::MAX, Some(numero), true);
        match falta {
            None => {}
            Some(Falta::Memoria(_)) => {
                // Lo que haya en otro respaldo o en páginas limpias hace lugar.
                presion::recuperar_directo();
                presion::expulsar_frias(LOTE_FALTA, false);
                let ahora = crate::reloj::monotonico();
                if ahora.saturating_sub(*avisado_en) > PLAZO_SIN_AVANCE_NS {
                    *avisado_en = ahora;
                    crate::aviso!(
                        "memoria: para retirar un respaldo falta memoria donde poner lo que tiene ({} KiB libres); se sigue intentando",
                        fisica::memoria_libre() / 1024
                    );
                }
                break;
            }
            // Tabla llena: el próximo paso sigue donde quedó.
            Some(_) => break,
        }
        preferencia();
    }
    false
}

/// Un paso del desmontaje de un respaldo muerto. Devuelve si ya no queda nada.
fn desmontar(numero: u8) -> bool {
    let perdidas = {
        let mut c = CENTRAL.lock();
        // La ranura de un guardado en vuelo no guarda nada de nadie todavía.
        let guardandose =
            c.vuelos.iter().filter(|v| v.paso != Paso::Libre && !v.carga && v.lugar.almacen == numero).count() as u64;
        let a = c.almacen(numero);
        let primera = !core::mem::replace(&mut a.contado, true);
        if primera { Some((a.id, a.mapa.ocupadas.saturating_sub(guardandose))) } else { None }
    };
    if let Some((id, n)) = perdidas
        && n != 0
    {
        informar_perdida(id, numero, n);
    }
    // Lo que estaba en vuelo: lo tomado y lo encolado. Lo que otro hilo está
    // terminando o preparando lo cierra ese hilo.
    for indice in 0..VUELOS as u16 {
        let datos = {
            let mut c = CENTRAL.lock();
            let v = &mut c.vuelos[usize::from(indice)];
            if v.lugar.almacen != numero || !matches!(v.paso, Paso::EnCola | Paso::Tomado) {
                continue;
            }
            let en_cola = v.paso == Paso::EnCola;
            v.paso = Paso::Terminando;
            let a = c.almacen(numero);
            // Las colas de un muerto ya no se recorren.
            a.cargas = Cola::VACIA;
            a.guardar = Cola::VACIA;
            if en_cola {
                a.fuera += 1;
            }
            c.datos(indice)
        };
        if datos.carga {
            PERDIDAS.fetch_add(1, Ordering::Relaxed);
        }
        abandonar(datos);
    }
    let ocupadas = CENTRAL.lock().almacen(numero).mapa.ocupadas;
    if ocupadas != 0 {
        let Ok(objetos) = registrados() else { return false };
        for o in objetos {
            if let Some(o) = o.upgrade() {
                PERDIDAS.fetch_add(o.perder_guardadas(numero, Error::ParCerrado), Ordering::Relaxed);
            }
            preferencia();
        }
    }
    let sacado = {
        let mut c = CENTRAL.lock();
        let a = c.almacen(numero);
        if a.mapa.ocupadas == 0 && a.vuelos == 0 { c.almacenes[usize::from(numero)].take() } else { None }
    };
    // Se suelta sin el candado: su `Drop` toca el puerto y libera el mapa.
    sacado.is_some()
}

/// Registra de quién eran las páginas que se perdieron con un respaldo.
fn informar_perdida(id: u64, numero: u8, ocupadas: u64) {
    crate::error!(
        "memoria: el programa del respaldo {} terminó con {} páginas guardadas ({} KiB): quedan fallidas y quien las toque recibe un error",
        id,
        ocupadas,
        ocupadas * PAGINA / 1024
    );
    let procesos = match crate::tareas::grupo_raiz().procesos_de_todo() {
        Ok(p) => p,
        Err(e) => {
            crate::error!("memoria: no se pudo recorrer los procesos para decir de quién eran: {}", e.nombre());
            return;
        }
    };
    for p in procesos {
        match p.espacio().contar_guardadas(numero) {
            Ok(0) => {}
            Ok(n) => crate::error!(
                "memoria: eran de «{}» (proceso {}, grupo {}): {} páginas",
                p.nombre(),
                p.id(),
                p.grupo().id(),
                n
            ),
            Err(e) => crate::error!("memoria: no se pudo contar lo guardado de «{}» ({}): {}", p.nombre(), p.id(), e.nombre()),
        }
    }
}

// ---------------------------------------------------------------------------
// Expulsión a pedido, exclusión y pausa
// ---------------------------------------------------------------------------

/// De quién se sacan páginas con `RespaldoExpulsar`.
pub enum Objetivo {
    Proceso(Arc<Espacio>),
    Grupo(Arc<Grupo>),
    Todos,
}

/// `RespaldoExpulsar`: empieza a guardar hasta `paginas` páginas y devuelve
/// cuántas. No espera a nadie (quien llama suele ser el programa que las
/// guarda): si la tabla de vuelos se llena, devuelve las que entraron.
///
/// Son dos vueltas: la primera saca lo que no se usó desde la última mirada y
/// limpia la marca de uso del resto; la segunda saca lo que nadie tocó entre
/// las dos.
pub fn expulsar(objetivo: &Objetivo, paginas: u64) -> Result<u64, Error> {
    if !hay() {
        return Err(Error::EstadoIncorrecto);
    }
    let mut espacios: Vec<Arc<Espacio>> = Vec::new();
    match objetivo {
        Objetivo::Todos => return Ok(presion::expulsar_de_todos(paginas)),
        Objetivo::Proceso(e) => {
            espacios.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            espacios.push(e.clone());
        }
        Objetivo::Grupo(g) => {
            let procesos = g.procesos_de_todo()?;
            espacios.try_reserve(procesos.len()).map_err(|_| Error::SinMemoria)?;
            espacios.extend(procesos.iter().map(|p| p.espacio().clone()));
        }
    }
    let mut pedidas = 0;
    for _ in 0..2 {
        for e in &espacios {
            if pedidas >= paginas {
                return Ok(pedidas);
            }
            if e.esta_excluido() {
                continue;
            }
            let (n, lleno) = e.expulsar(paginas - pedidas)?;
            pedidas += n;
            if lleno {
                return Ok(pedidas);
            }
        }
    }
    Ok(pedidas)
}

/// Trae y espera lo guardado de `espacios`, hasta `plazo_ns`. Para que un
/// proceso pueda seguir sin el programa del respaldo (suspender, hibernar).
pub fn traer_ahora(espacios: &[Arc<Espacio>], plazo_ns: i64) -> Result<(), Error> {
    if !HILO_CREADO.load(Ordering::Acquire) {
        return Ok(());
    }
    let plazo = crate::reloj::monotonico().saturating_add(plazo_ns);
    loop {
        let visto = avance();
        let mut faltan = 0;
        for e in espacios {
            faltan += e.traer_guardadas()?;
        }
        if faltan == 0 {
            return Ok(());
        }
        let ahora = crate::reloj::monotonico();
        if ahora >= plazo {
            return Err(Error::PlazoVencido);
        }
        let _ = esperar_avance(visto, ahora.saturating_add(PASO_HILO_NS), Interrumpible::No);
    }
}

/// Deja de guardar y de soltar ranuras: se cancelan los guardados que el
/// programa todavía no tomó y se esperan los que sí. Mientras dure, las
/// páginas guardadas siguen valiendo en su ranura (también para la imagen de
/// la hibernación) y solo se traen. `PlazoVencido` si el programa no termina
/// lo que tomó; la pausa queda puesta igual.
pub fn pausar() -> Result<(), Error> {
    PAUSA.store(true, Ordering::Release);
    if !HILO_CREADO.load(Ordering::Acquire) {
        return Ok(());
    }
    for numero in 0..MAX_ALMACENES as u8 {
        loop {
            let datos = {
                let mut c = CENTRAL.lock();
                match &c.almacenes[usize::from(numero)] {
                    Some(a) if a.estado != Estado::Muerto => {}
                    _ => break,
                }
                let Some(indice) = c.sacar_vuelo(numero, false, Paso::Terminando) else { break };
                c.datos(indice)
            };
            terminar_guardado(datos, Guardado::Cancelado);
        }
    }
    let plazo = crate::reloj::monotonico().saturating_add(PLAZO_PAUSA_NS);
    COLA_AVANCE.esperar_mientras(|| GUARDANDO.load(Ordering::Acquire) != 0, plazo, Interrumpible::No)
}

/// Termina la pausa y vuelve a avisar lo que quedó pendiente.
pub fn reanudar() {
    if !PAUSA.swap(false, Ordering::AcqRel) {
        return;
    }
    {
        let mut c = CENTRAL.lock();
        for a in c.almacenes.iter_mut().flatten() {
            a.avisar();
        }
    }
    presion::despertar();
}

// ---------------------------------------------------------------------------
// Esperar memoria
// ---------------------------------------------------------------------------

/// Hay un respaldo que puede hacer lugar ahora.
fn puede_sacar() -> bool {
    !en_pausa() && hay() && (guardando() != 0 || CENTRAL.lock().elegir(false).is_some())
}

/// Lo que se le aguanta a la falta de memoria mientras un respaldo puede
/// sacar páginas. Sin respaldos no cambia nada: `esperar` dice que no.
pub(super) struct Paciencia {
    /// Primera espera.
    inicio: Option<Instante>,
    /// Desde cuándo no avanza ningún vuelo, y el último avance visto.
    desde: Instante,
    visto: u64,
    /// Fallos seguidos con memoria libre.
    con_libre: u32,
    /// Intentos hechos durante una pausa. Se cuentan y no se miden: la
    /// máquina pudo dormir en medio.
    en_pausa: u32,
    reserva: bool,
}

impl Paciencia {
    pub(super) const fn nueva() -> Paciencia {
        Paciencia { inicio: None, desde: 0, visto: 0, con_libre: 0, en_pausa: 0, reserva: false }
    }

    /// El próximo intento puede usar la reserva de emergencia.
    pub(super) fn usar_reserva(&self) -> bool {
        self.reserva
    }

    /// Ya no hay qué esperar: un excluido repite una vez con la reserva.
    fn ultimo_recurso(&mut self, excluido: bool) -> bool {
        excluido && !core::mem::replace(&mut self.reserva, true)
    }

    /// Faltó memoria: saca páginas frías y espera a que alguna quede guardada.
    /// `Ok(true)` si vale la pena repetir el intento, `Ok(false)` si ya no hay
    /// nada que esperar. `de_usuario`: la espera se interrumpe con un aviso (el
    /// acceso se repite solo); si no, solo con la terminación. Sin cerrojos.
    pub(super) fn esperar(&mut self, de_usuario: bool) -> Result<bool, Error> {
        if !hay() {
            return Ok(false);
        }
        let Some(proceso) = crate::tareas::proceso_actual() else {
            return Ok(false);
        };
        // Uno crítico no puede esperar a nadie: quizá él mismo guarda las
        // páginas. Cualquier excluido tiene la reserva como último recurso.
        let excluido = proceso.espacio().esta_excluido();
        let modo = if de_usuario { Interrumpible::Si } else { Interrumpible::SoloTerminar };
        if en_pausa() && !excluido && self.en_pausa < INTENTOS_EN_PAUSA {
            // Nada sale hasta que termine la pausa, pero termina: fallar aquí
            // mataría a un programa solo porque se suspendió la máquina.
            self.en_pausa += 1;
            self.inicio = None;
            self.desde = 0;
            let plazo = crate::reloj::monotonico().saturating_add(PASO_PACIENCIA_NS);
            return match esperar_avance(avance(), plazo, modo) {
                Err(Error::Interrumpido) => Err(Error::Interrumpido),
                _ => Ok(true),
            };
        }
        if proceso.espacio().es_critico_memoria() || !puede_sacar() {
            return Ok(self.ultimo_recurso(excluido));
        }
        let ahora = crate::reloj::monotonico();
        let visto = avance();
        let inicio = *self.inicio.get_or_insert(ahora);
        if self.desde == 0 || visto != self.visto {
            self.desde = ahora;
            self.visto = visto;
        }
        let pedidas = match proceso.grupo().sin_lugar_para(PAGINA) {
            // El límite es de un grupo: salen páginas suyas, no de cualquiera.
            Some(grupo) => expulsar(&Objetivo::Grupo(grupo), LOTE_FALTA).unwrap_or(0),
            None => {
                // Las listas de las otras CPU cuentan como libres sin que esta
                // pueda tomarlas, así que un fallo suelto no dice nada; varios
                // seguidos, que el límite es de otro (el grupo que paga la
                // memoria puede no ser el de quien la toca).
                if fisica::memoria_libre() / PAGINA > LOTE_FALTA * 4 {
                    self.con_libre += 1;
                    if self.con_libre > INTENTOS_CON_LIBRE {
                        return Ok(self.ultimo_recurso(excluido));
                    }
                } else {
                    self.con_libre = 0;
                }
                presion::despertar();
                presion::expulsar_frias(LOTE_FALTA, true).pedidas + presion::recuperar_directo()
            }
        };
        let plazo = if excluido {
            PLAZO_EXCLUIDO_NS
        } else if pedidas == 0 && guardando() == 0 {
            PLAZO_SIN_FRIAS_NS
        } else {
            PLAZO_SIN_AVANCE_NS
        };
        if ahora.saturating_sub(self.desde) > plazo || ahora.saturating_sub(inicio) > PLAZO_TOTAL_NS {
            return Ok(self.ultimo_recurso(excluido));
        }
        match esperar_avance(visto, ahora.saturating_add(PASO_PACIENCIA_NS), modo) {
            Err(Error::Interrumpido) => Err(Error::Interrumpido),
            _ => Ok(true),
        }
    }
}

// ---------------------------------------------------------------------------
// Estadísticas
// ---------------------------------------------------------------------------

/// Resumen de todos los respaldos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Resumen {
    pub respaldos: u64,
    pub ranuras: u64,
    pub ocupadas: u64,
    pub guardadas: u64,
    pub cargadas: u64,
    pub soltadas: u64,
    pub fallos_guardar: u64,
    pub fallos_cargar: u64,
}

/// Resumen de los respaldos que existen, sin esperar el candado: si está
/// tomado, `DebeEsperar`.
pub fn resumen_sin_esperar() -> Result<Resumen, Error> {
    let c = CENTRAL.try_lock().ok_or(Error::DebeEsperar)?;
    let mut r = Resumen::default();
    for a in c.almacenes.iter().flatten() {
        r.respaldos += 1;
        r.ranuras += u64::from(a.mapa.total);
        r.ocupadas += a.mapa.ocupadas;
        r.guardadas += a.guardadas;
        r.cargadas += a.cargadas;
        r.soltadas += a.soltadas;
        r.fallos_guardar += a.fallos_guardar;
        r.fallos_cargar += a.fallos_cargar;
    }
    Ok(r)
}

/// Pedidos en vuelo: guardándose y cargándose.
pub fn en_vuelo() -> (u64, u64) {
    (guardando(), u64::from(CARGANDO.load(Ordering::Relaxed)))
}

/// Páginas que se volvieron a usar mientras se guardaban, desde el arranque.
pub fn canceladas() -> u64 {
    CANCELADAS.load(Ordering::Relaxed)
}

/// Páginas perdidas con la muerte de un respaldo, desde el arranque.
pub fn perdidas() -> u64 {
    PERDIDAS.load(Ordering::Relaxed)
}
