//! Memoria física: metadatos por marco, asignador por compañeros (buddy) con
//! dos zonas, listas por CPU y reserva de emergencia (I-009, secciones 1 y 2).
//!
//! # Diseño
//! - **Segmentos.** La RAM no es contigua: cada tramo continuo de RAM
//!   administrada (tipos `Libre`, `Recuperable`, `DatosArranque`, `Nucleo` y
//!   `AcpiRecuperable`) es un segmento con su arreglo de `Marco`. Los arreglos
//!   se sacan, al iniciar, del tope de la propia memoria libre (asignador de
//!   arranque que solo entrega). Cada marco tiene además un índice global `u32`
//!   (contiguo dentro de un segmento) que usan los enlaces de las listas, para
//!   que el `Marco` mida 32 bytes. Se administran hasta 2^32 - 1 marcos (16 TiB).
//! - **Compañeros.** Bloques de 2^orden páginas, órdenes 0..=`MAX_ORDEN` (10:
//!   bloques de 4 MiB, que alcanzan para páginas grandes de 2 MiB alineadas y
//!   dejan un orden de margen para fusionar). Solo la cabeza de un bloque libre
//!   lleva `estado = Libre` y su orden; las demás páginas del bloque llevan
//!   `ORDEN_INTERIOR`. Dos compañeros se fusionan solo si el otro es cabeza
//!   libre del mismo orden: un bloque nunca cruza 4 GiB (está alineado a su
//!   tamaño) ni el borde de un segmento.
//! - **Zonas.** `Dma32` (bajo 4 GiB) y `Normal`. Una petición `Normal` cae a
//!   `Dma32` solo si `Normal` se agotó. Cada zona tiene su candado.
//! - **Nodos.** Con varios nodos de memoria (`nodos`), cada uno tiene sus dos
//!   zonas y un bloque nunca es de dos. Una petición sin política sale del nodo
//!   de la CPU y, agotado, del más cercano; la memoria bajo 4 GiB, al final.
//!   Las listas por CPU solo reciben páginas del nodo de su CPU.
//! - **Listas por CPU.** Páginas de orden 0 que cada CPU entrega y recibe sin el
//!   candado de la zona; se reponen y devuelven de a `LOTE_CPU`.
//! - **Reserva de emergencia.** `RESERVA_EMERGENCIA` páginas apartadas que solo
//!   entrega `reservar_pagina_emergencia`, para que el manejador de falta de
//!   memoria y los paginadores puedan correr con la memoria agotada. Se rellena
//!   sola con las páginas que se liberan.
//! - Bajo 1 MiB y la página 0 nunca se entregan. Nada se pone a cero al
//!   liberar; `reservar_pagina_cero` pone a cero al entregar.
//!
//! # Orden de candados
//! lista por CPU → zona; reserva de emergencia y candado del arranque son hojas
//! (el del arranque toma zonas dentro). Nunca se toma una lista por CPU con una
//! zona tomada.

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use comun::arranque::{InfoArranque, MAX_REGIONES, TipoRegion};
use comun::llamadas::Error;

use super::{
    DirFisica, EscrituraUnica, LIMITE_DMA32, MEMORIA_BAJA, MapaFisico, NumeroMarco, PAGINA, PAGINA_USIZE, cpu_actual,
    fisica_a_virtual, nodos, virtual_a_fisica_directa,
};
use crate::cpu::percpu::{MAX_CPUS, PorCpu};
use crate::sinc::Candado;
use nodos::{MAX_NODOS, Politica};

/// Mayor orden del asignador por compañeros (bloques de 4 MiB).
pub const MAX_ORDEN: u32 = 10;
const ORDENES: usize = MAX_ORDEN as usize + 1;
/// `orden` de una página que no es cabeza de su bloque.
pub const ORDEN_INTERIOR: u8 = 0xff;
/// `orden` de la cabeza de un rango de `reservar_contiguas`.
pub const ORDEN_CONTIGUAS: u8 = 0xfe;
/// Enlace vacío de las listas de marcos.
const NINGUNO: u32 = u32::MAX;

const PFN_DMA32: u64 = LIMITE_DMA32 / PAGINA;
const PFN_MEMORIA_BAJA: u64 = MEMORIA_BAJA / PAGINA;

/// Páginas que una CPU toma o devuelve de una vez.
const LOTE_CPU: u64 = 32;
/// Páginas por encima de las cuales una CPU devuelve un lote a su zona.
const MAXIMO_CPU: u64 = 4 * LOTE_CPU;
/// Páginas de la reserva de emergencia (4 MiB), o 1/64 de la libre si es menos.
pub const RESERVA_EMERGENCIA: u64 = 1024;

/// Máximo de segmentos de RAM (uno por región del cargador en el peor caso).
const MAX_SEGMENTOS: usize = MAX_REGIONES;
/// Máximo de tramos que el asignador de arranque puede recortar.
const MAX_RECORTES: usize = 64;

// ---------------------------------------------------------------------------
// Marco
// ---------------------------------------------------------------------------

/// Estado de un marco físico.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstadoMarco {
    /// En el asignador por compañeros (cabeza o interior de un bloque libre).
    Libre = 0,
    /// En la lista de una CPU, o de paso mientras se libera.
    CacheCpu = 1,
    /// Entregado al núcleo (estado inicial de toda reserva).
    Nucleo = 2,
    /// Tabla de páginas.
    TablasPaginas = 3,
    /// Losa o bloque grande del montón.
    Monton = 4,
    /// Página de un objeto de memoria (`dueno` y `desplazamiento` la ubican).
    ObjetoMemoria = 5,
    /// Fijada para DMA: no se mueve, no se recupera, no se copia.
    Fijada = 6,
    /// Nunca se entrega (memoria baja, trampolín).
    Reservada = 7,
    /// Datos del arranque o ACPI recuperable aún sin liberar.
    Arranque = 8,
    /// Datos del arranque que alguien sigue usando (`retener_rango`).
    Retenida = 9,
    /// En la reserva de emergencia.
    Emergencia = 10,
}

/// Cantidad de estados (largo de `EstadisticasFisica::por_estado`).
pub const CANTIDAD_ESTADOS: usize = 11;

impl EstadoMarco {
    fn desde(valor: u8) -> EstadoMarco {
        match valor {
            0 => EstadoMarco::Libre,
            1 => EstadoMarco::CacheCpu,
            2 => EstadoMarco::Nucleo,
            3 => EstadoMarco::TablasPaginas,
            4 => EstadoMarco::Monton,
            5 => EstadoMarco::ObjetoMemoria,
            6 => EstadoMarco::Fijada,
            7 => EstadoMarco::Reservada,
            8 => EstadoMarco::Arranque,
            9 => EstadoMarco::Retenida,
            10 => EstadoMarco::Emergencia,
            otro => panic!("memoria: estado de marco imposible ({otro}): metadatos corruptos"),
        }
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            EstadoMarco::Libre => "libre",
            EstadoMarco::CacheCpu => "en lista de CPU",
            EstadoMarco::Nucleo => "núcleo",
            EstadoMarco::TablasPaginas => "tabla de páginas",
            EstadoMarco::Monton => "montón",
            EstadoMarco::ObjetoMemoria => "objeto de memoria",
            EstadoMarco::Fijada => "fijada",
            EstadoMarco::Reservada => "reservada",
            EstadoMarco::Arranque => "datos del arranque",
            EstadoMarco::Retenida => "retenida",
            EstadoMarco::Emergencia => "reserva de emergencia",
        }
    }

    /// Estados de un marco entregado por el asignador (los que se liberan).
    pub const fn esta_entregado(self) -> bool {
        matches!(
            self,
            EstadoMarco::Nucleo
                | EstadoMarco::TablasPaginas
                | EstadoMarco::Monton
                | EstadoMarco::ObjetoMemoria
                | EstadoMarco::Fijada
        )
    }

    /// Estados que cuentan como memoria libre (no se llevan en los contadores).
    const fn es_libre(self) -> bool {
        matches!(self, EstadoMarco::Libre | EstadoMarco::CacheCpu)
    }
}

/// Banderas de `Marco::banderas`.
pub mod banderas {
    /// El marco está enlazado en una `ListaMarcos` (lo maneja la lista).
    pub const EN_LISTA: u16 = 1 << 15;
    /// Bits 0..15 libres para el dueño del marco (sucia, accedida, esperando…).
    pub const DEL_DUENO: u16 = !EN_LISTA;
}

/// Metadatos de un marco físico de 4 KiB. 32 bytes; los campos se comparten
/// según el estado:
///
/// | campo | `Libre`/`CacheCpu` | `Monton` (losa) | `ObjetoMemoria` (segunda mitad) |
/// |---|---|---|---|
/// | `referencias` | 0 | objetos en uso | referencias/mapeos |
/// | `fijaciones` | 0 | 0 | fijaciones para DMA |
/// | `desplazamiento` | 0 | clase del montón | página dentro del objeto |
/// | `siguiente`/`anterior` | lista de la zona o CPU | lista de losas parciales | lista de recuperación |
/// | `dueno` | 0 | primer objeto libre (virtual) | puntero opaco al objeto |
///
/// Todos los campos son atómicos: el hardware y otras CPU pueden leerlos.
/// Quien cambia los enlaces lo hace bajo el candado de la lista donde está.
#[repr(C, align(32))]
pub struct Marco {
    estado: AtomicU8,
    orden: AtomicU8,
    banderas: AtomicU16,
    referencias: AtomicU32,
    fijaciones: AtomicU32,
    desplazamiento: AtomicU32,
    siguiente: AtomicU32,
    anterior: AtomicU32,
    dueno: AtomicU64,
}

const _: () = assert!(core::mem::size_of::<Marco>() == 32, "Marco debe medir 32 bytes");

impl Marco {
    const fn nuevo(estado: EstadoMarco, orden: u8) -> Marco {
        Marco {
            estado: AtomicU8::new(estado as u8),
            orden: AtomicU8::new(orden),
            banderas: AtomicU16::new(0),
            referencias: AtomicU32::new(0),
            fijaciones: AtomicU32::new(0),
            desplazamiento: AtomicU32::new(0),
            siguiente: AtomicU32::new(NINGUNO),
            anterior: AtomicU32::new(NINGUNO),
            dueno: AtomicU64::new(0),
        }
    }

    /// Deja el marco como recién iniciado, con `estado` y `orden`.
    fn reiniciar(&self, estado: EstadoMarco, orden: u8) {
        self.orden.store(orden, Ordering::Relaxed);
        self.banderas.store(0, Ordering::Relaxed);
        self.referencias.store(0, Ordering::Relaxed);
        self.fijaciones.store(0, Ordering::Relaxed);
        self.desplazamiento.store(0, Ordering::Relaxed);
        self.siguiente.store(NINGUNO, Ordering::Relaxed);
        self.anterior.store(NINGUNO, Ordering::Relaxed);
        self.dueno.store(0, Ordering::Relaxed);
        self.estado.store(estado as u8, Ordering::Release);
    }

    pub fn estado(&self) -> EstadoMarco {
        EstadoMarco::desde(self.estado.load(Ordering::Acquire))
    }

    /// Orden del bloque si es su cabeza; `ORDEN_INTERIOR` o `ORDEN_CONTIGUAS` si no.
    pub fn orden(&self) -> u8 {
        self.orden.load(Ordering::Relaxed)
    }

    pub fn banderas(&self) -> &AtomicU16 {
        &self.banderas
    }

    pub fn referencias(&self) -> &AtomicU32 {
        &self.referencias
    }

    pub fn fijaciones(&self) -> &AtomicU32 {
        &self.fijaciones
    }

    pub fn desplazamiento(&self) -> &AtomicU32 {
        &self.desplazamiento
    }

    pub fn dueno(&self) -> &AtomicU64 {
        &self.dueno
    }

    /// Suma una referencia y devuelve la cuenta nueva.
    pub fn obtener_referencia(&self) -> u32 {
        let previa = self.referencias.fetch_add(1, Ordering::Relaxed);
        assert!(previa != u32::MAX, "memoria: desborde de la cuenta de referencias de un marco");
        previa + 1
    }

    /// Resta una referencia y devuelve la cuenta nueva (0: ya nadie la tiene).
    pub fn soltar_referencia(&self) -> u32 {
        let previa = self.referencias.fetch_sub(1, Ordering::AcqRel);
        assert!(previa != 0, "memoria: se soltó una referencia de un marco que no tenía ninguna");
        previa - 1
    }

    /// Fija el marco (DMA). Falla con `SinRecursos` si la cuenta se satura.
    pub fn fijar(&self) -> Result<(), Error> {
        self.fijaciones
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |f| f.checked_add(1))
            .map(|_| ())
            .map_err(|_| Error::SinRecursos)
    }

    /// Suelta una fijación.
    pub fn soltar_fijacion(&self) {
        let previa = self.fijaciones.fetch_sub(1, Ordering::AcqRel);
        assert!(previa != 0, "memoria: se soltó una fijación de un marco que no estaba fijado");
    }

    pub fn esta_fijado(&self) -> bool {
        self.fijaciones.load(Ordering::Acquire) != 0
    }
}

// ---------------------------------------------------------------------------
// Segmentos
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Segmento {
    pfn_inicio: u64,
    paginas: u64,
    indice_base: u32,
    /// Dirección virtual (mapa directo) del arreglo de `paginas` marcos.
    metadatos: usize,
}

impl Segmento {
    const VACIO: Segmento = Segmento { pfn_inicio: 0, paginas: 0, indice_base: 0, metadatos: 0 };

    fn fin(&self) -> u64 {
        self.pfn_inicio + self.paginas
    }

    fn marco(&self, pfn: u64) -> &'static Marco {
        debug_assert!(pfn >= self.pfn_inicio && pfn < self.fin());
        // SEGURIDAD: `metadatos` apunta a un arreglo de `paginas` marcos
        // iniciados en `iniciar`, en memoria que nunca se libera; `pfn` está
        // dentro del segmento, así que el elemento existe.
        unsafe { &*(self.metadatos as *const Marco).add((pfn - self.pfn_inicio) as usize) }
    }
}

struct TablaSegmentos {
    segmentos: [Segmento; MAX_SEGMENTOS],
    cantidad: usize,
    /// Índice del segmento con más páginas: se prueba antes que la búsqueda,
    /// porque casi todos los marcos son suyos.
    mayor: usize,
    total_paginas: u64,
}

impl TablaSegmentos {
    fn lista(&self) -> &[Segmento] {
        &self.segmentos[..self.cantidad]
    }

    fn por_pfn(&self, pfn: u64) -> Option<&Segmento> {
        let mayor = &self.segmentos[self.mayor];
        if pfn.wrapping_sub(mayor.pfn_inicio) < mayor.paginas {
            return Some(mayor);
        }
        let lista = self.lista();
        let i = lista.partition_point(|g| g.pfn_inicio <= pfn);
        if i == 0 {
            return None;
        }
        let g = &lista[i - 1];
        (pfn < g.fin()).then_some(g)
    }

    fn por_indice(&self, indice: u32) -> &Segmento {
        let mayor = &self.segmentos[self.mayor];
        if u64::from(indice.wrapping_sub(mayor.indice_base)) < mayor.paginas {
            return mayor;
        }
        let lista = self.lista();
        let i = lista.partition_point(|g| g.indice_base <= indice);
        assert!(i > 0, "memoria: índice de marco {indice} fuera de todo segmento");
        let g = &lista[i - 1];
        assert!(
            ((indice - g.indice_base) as u64) < g.paginas,
            "memoria: índice de marco {indice} fuera de todo segmento"
        );
        g
    }
}

static SEGMENTOS: EscrituraUnica<TablaSegmentos> = EscrituraUnica::new(TablaSegmentos {
    segmentos: [Segmento::VACIO; MAX_SEGMENTOS],
    cantidad: 0,
    mayor: 0,
    total_paginas: 0,
});

#[inline]
fn segmentos() -> &'static TablaSegmentos {
    SEGMENTOS.leer().expect("memoria: se usó la memoria física antes de iniciarla")
}

#[inline]
fn marco_pfn(pfn: u64) -> Option<&'static Marco> {
    SEGMENTOS.leer()?.por_pfn(pfn).map(|g| g.marco(pfn))
}

#[inline]
fn indice_de_pfn(pfn: u64) -> Option<u32> {
    segmentos().por_pfn(pfn).map(|g| g.indice_base + (pfn - g.pfn_inicio) as u32)
}

#[inline]
fn pfn_de_indice(indice: u32) -> u64 {
    let g = segmentos().por_indice(indice);
    g.pfn_inicio + (indice - g.indice_base) as u64
}

#[inline]
fn marco_de_indice(indice: u32) -> &'static Marco {
    let g = segmentos().por_indice(indice);
    g.marco(g.pfn_inicio + (indice - g.indice_base) as u64)
}

/// Recorre los tramos de RAM administrada, en orden de dirección:
/// `f(primer_pfn, paginas)`. Sin candados ni memoria dinámica: sirve con las
/// interrupciones apagadas y las demás CPU detenidas (la instantánea de la
/// hibernación).
pub fn recorrer_tramos(mut f: impl FnMut(u64, u64)) {
    if let Some(tabla) = SEGMENTOS.leer() {
        for g in tabla.lista() {
            f(g.pfn_inicio, g.paginas);
        }
    }
}

/// Estado del marco `pfn`; `None` si no es RAM administrada. Sin candados.
pub fn estado_pfn(pfn: u64) -> Option<EstadoMarco> {
    marco_pfn(pfn).map(Marco::estado)
}

/// Metadatos del marco que contiene `dir`; `None` si no es RAM administrada.
pub fn marco(dir: DirFisica) -> Option<&'static Marco> {
    marco_pfn(dir.0 / PAGINA)
}

// ---------------------------------------------------------------------------
// Listas de marcos
// ---------------------------------------------------------------------------

/// Lista doblemente enlazada de marcos, sin memoria propia: los enlaces viven
/// en `Marco::siguiente`/`anterior`. Un marco está en una sola lista a la vez
/// (lo vigila `banderas::EN_LISTA`). Quien tiene la lista la protege con su
/// candado; la usan el asignador, el montón y los dueños de páginas.
pub struct ListaMarcos {
    cabeza: u32,
    cola: u32,
    cuenta: u64,
}

impl ListaMarcos {
    pub const fn nueva() -> ListaMarcos {
        ListaMarcos { cabeza: NINGUNO, cola: NINGUNO, cuenta: 0 }
    }

    pub fn cuenta(&self) -> u64 {
        self.cuenta
    }

    pub fn esta_vacia(&self) -> bool {
        self.cabeza == NINGUNO
    }

    pub fn poner_frente(&mut self, marco: NumeroMarco) {
        self.poner_frente_indice(indice_obligatorio(marco));
    }

    pub fn poner_final(&mut self, marco: NumeroMarco) {
        self.poner_final_indice(indice_obligatorio(marco));
    }

    /// Quita un marco que está en esta lista.
    pub fn quitar(&mut self, marco: NumeroMarco) {
        self.quitar_indice(indice_obligatorio(marco));
    }

    pub fn sacar_frente(&mut self) -> Option<NumeroMarco> {
        self.sacar_frente_indice().map(|i| NumeroMarco(pfn_de_indice(i)))
    }

    pub fn sacar_final(&mut self) -> Option<NumeroMarco> {
        let i = self.cola;
        if i == NINGUNO {
            return None;
        }
        self.quitar_indice(i);
        Some(NumeroMarco(pfn_de_indice(i)))
    }

    pub fn frente(&self) -> Option<NumeroMarco> {
        (self.cabeza != NINGUNO).then(|| NumeroMarco(pfn_de_indice(self.cabeza)))
    }

    /// El que sigue a `marco` en esta lista (para recorrerla).
    pub fn siguiente_de(&self, marco: NumeroMarco) -> Option<NumeroMarco> {
        let s = marco_de_indice(indice_obligatorio(marco)).siguiente.load(Ordering::Relaxed);
        (s != NINGUNO).then(|| NumeroMarco(pfn_de_indice(s)))
    }

    fn marcar_entrada(indice: u32) -> &'static Marco {
        let m = marco_de_indice(indice);
        let previas = m.banderas.fetch_or(banderas::EN_LISTA, Ordering::Relaxed);
        assert!(
            previas & banderas::EN_LISTA == 0,
            "memoria: el marco {:#x} ya estaba en una lista",
            pfn_de_indice(indice) * PAGINA
        );
        m
    }

    fn poner_frente_indice(&mut self, indice: u32) {
        let m = Self::marcar_entrada(indice);
        m.anterior.store(NINGUNO, Ordering::Relaxed);
        m.siguiente.store(self.cabeza, Ordering::Relaxed);
        if self.cabeza != NINGUNO {
            marco_de_indice(self.cabeza).anterior.store(indice, Ordering::Relaxed);
        } else {
            self.cola = indice;
        }
        self.cabeza = indice;
        self.cuenta += 1;
    }

    fn poner_final_indice(&mut self, indice: u32) {
        let m = Self::marcar_entrada(indice);
        m.siguiente.store(NINGUNO, Ordering::Relaxed);
        m.anterior.store(self.cola, Ordering::Relaxed);
        if self.cola != NINGUNO {
            marco_de_indice(self.cola).siguiente.store(indice, Ordering::Relaxed);
        } else {
            self.cabeza = indice;
        }
        self.cola = indice;
        self.cuenta += 1;
    }

    fn quitar_indice(&mut self, indice: u32) {
        let m = marco_de_indice(indice);
        assert!(
            m.banderas.load(Ordering::Relaxed) & banderas::EN_LISTA != 0,
            "memoria: se quitó de una lista el marco {:#x}, que no estaba en ninguna",
            pfn_de_indice(indice) * PAGINA
        );
        let siguiente = m.siguiente.load(Ordering::Relaxed);
        let anterior = m.anterior.load(Ordering::Relaxed);
        if anterior != NINGUNO {
            marco_de_indice(anterior).siguiente.store(siguiente, Ordering::Relaxed);
        } else {
            assert!(self.cabeza == indice, "memoria: el marco quitado no es de esta lista");
            self.cabeza = siguiente;
        }
        if siguiente != NINGUNO {
            marco_de_indice(siguiente).anterior.store(anterior, Ordering::Relaxed);
        } else {
            assert!(self.cola == indice, "memoria: el marco quitado no es de esta lista");
            self.cola = anterior;
        }
        m.siguiente.store(NINGUNO, Ordering::Relaxed);
        m.anterior.store(NINGUNO, Ordering::Relaxed);
        m.banderas.fetch_and(!banderas::EN_LISTA, Ordering::Relaxed);
        self.cuenta -= 1;
    }

    fn sacar_frente_indice(&mut self) -> Option<u32> {
        let i = self.cabeza;
        if i == NINGUNO {
            return None;
        }
        self.quitar_indice(i);
        Some(i)
    }
}

fn indice_obligatorio(marco: NumeroMarco) -> u32 {
    indice_de_pfn(marco.0)
        .unwrap_or_else(|| panic!("memoria: {:#x} no es RAM administrada", marco.0 * PAGINA))
}

// ---------------------------------------------------------------------------
// Zonas y compañeros
// ---------------------------------------------------------------------------

/// Zona física.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zona {
    /// Bajo 4 GiB, para aparatos que solo direccionan 32 bits.
    Dma32,
    /// El resto.
    Normal,
}

impl Zona {
    const fn indice(self) -> usize {
        match self {
            Zona::Dma32 => 0,
            Zona::Normal => 1,
        }
    }

    /// Zonas a probar, en orden, para una petición de esta zona.
    const fn caida(self) -> &'static [Zona] {
        match self {
            Zona::Normal => &[Zona::Normal, Zona::Dma32],
            Zona::Dma32 => &[Zona::Dma32],
        }
    }

    /// Rango de marcos de la zona `[desde, hasta)`.
    const fn rango_pfn(self) -> (u64, u64) {
        match self {
            Zona::Dma32 => (0, PFN_DMA32),
            Zona::Normal => (PFN_DMA32, u64::MAX),
        }
    }
}

fn zona_de_pfn(pfn: u64) -> Zona {
    if pfn < PFN_DMA32 { Zona::Dma32 } else { Zona::Normal }
}

struct ListasZona {
    listas: [ListaMarcos; ORDENES],
    libres: u64,
}

impl ListasZona {
    const fn nueva() -> ListasZona {
        ListasZona { listas: [const { ListaMarcos::nueva() }; ORDENES], libres: 0 }
    }
}

/// Zonas de cada nodo. Con un solo nodo se usan las del 0.
static ZONAS: [[Candado<ListasZona>; 2]; MAX_NODOS] =
    [const { [const { Candado::new(ListasZona::nueva()) }; 2] }; MAX_NODOS];
/// Reflejo sin candado de `ListasZona::libres`, para estadísticas.
static LIBRES_ZONA: [[AtomicU64; 2]; MAX_NODOS] = [const { [const { AtomicU64::new(0) }; 2] }; MAX_NODOS];
/// Páginas administradas por zona (crece al liberar datos del arranque).
static TOTAL_ZONA: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn reflejar(nodo: usize, zona: Zona, l: &ListasZona) {
    LIBRES_ZONA[nodo][zona.indice()].store(l.libres, Ordering::Relaxed);
}

/// Páginas libres de una zona, en todos los nodos.
fn libres_en_zona(zona: Zona) -> u64 {
    (0..nodos::cantidad()).map(|n| LIBRES_ZONA[n][zona.indice()].load(Ordering::Relaxed)).sum()
}

/// Dónde buscar, en orden, para una petición de `zona` hecha desde `nodo`.
fn lugares(zona: Zona, nodo: usize) -> impl Iterator<Item = (usize, Zona)> {
    zona.caida().iter().flat_map(move |&z| nodos::por_cercania(nodo).iter().map(move |&n| (usize::from(n), z)))
}

/// Nodo de la CPU que ejecuta.
#[inline]
fn nodo_actual() -> usize {
    if nodos::varios() { nodos::de_cpu(cpu_actual()) } else { 0 }
}

/// Una cabeza que se acaba de sacar de su lista deja de parecer libre antes de soltar el
/// candado de la zona. Si no, quien devuelva a su compañero mientras el llamador la marca
/// la tomaría por libre (E-461).
fn dejar_de_ser_libre(indice: u32) {
    let m = marco_de_indice(indice);
    m.estado.store(EstadoMarco::CacheCpu as u8, Ordering::Release);
    m.orden.store(ORDEN_INTERIOR, Ordering::Relaxed);
}

/// Saca un bloque de `orden` de la zona, partiendo uno mayor si hace falta.
/// Devuelve el índice de su cabeza, que queda en `CacheCpu` hasta que el llamador la
/// marque.
fn tomar(l: &mut ListasZona, orden: u32) -> Option<u32> {
    for o in orden..=MAX_ORDEN {
        if let Some(indice) = l.listas[o as usize].sacar_frente_indice() {
            let mut actual = o;
            while actual > orden {
                actual -= 1;
                // El bloque está entero en un segmento: los índices son contiguos.
                let mitad = indice + (1u32 << actual);
                let m = marco_de_indice(mitad);
                m.orden.store(actual as u8, Ordering::Relaxed);
                m.estado.store(EstadoMarco::Libre as u8, Ordering::Release);
                l.listas[actual as usize].poner_frente_indice(mitad);
            }
            l.libres -= 1 << orden;
            dejar_de_ser_libre(indice);
            return Some(indice);
        }
    }
    None
}

/// Devuelve a la zona el bloque de `orden` que empieza en `pfn`, fusionándolo
/// con sus compañeros. Todas sus páginas ya están marcadas `Libre` con
/// `ORDEN_INTERIOR` (así ninguna se confunde con una cabeza libre).
fn devolver_bloque(l: &mut ListasZona, pfn: u64, orden: u32) {
    let mut cabeza = pfn;
    let mut o = orden;
    let nodo = nodos::de_pfn(pfn);
    while o < MAX_ORDEN {
        let companero = cabeza ^ (1u64 << o);
        // El de otro nodo está en otras listas, con otro candado.
        if nodos::de_pfn(companero) != nodo {
            break;
        }
        let Some(indice_c) = indice_de_pfn(companero) else {
            break;
        };
        let mc = marco_de_indice(indice_c);
        if mc.estado() != EstadoMarco::Libre || mc.orden() as u32 != o {
            break;
        }
        l.listas[o as usize].quitar_indice(indice_c);
        let alto = cabeza.max(companero);
        marco_pfn(alto)
            .expect("memoria: compañero sin metadatos")
            .orden
            .store(ORDEN_INTERIOR, Ordering::Relaxed);
        cabeza = cabeza.min(companero);
        o += 1;
    }
    let indice = indice_de_pfn(cabeza).expect("memoria: bloque libre sin metadatos");
    let m = marco_de_indice(indice);
    m.orden.store(o as u8, Ordering::Relaxed);
    m.estado.store(EstadoMarco::Libre as u8, Ordering::Release);
    l.listas[o as usize].poner_frente_indice(indice);
    l.libres += 1 << orden;
}

/// Devuelve `[a, b)` (dentro de una zona, páginas ya marcadas libres) en
/// bloques alineados lo más grandes posible.
fn devolver_rango(l: &mut ListasZona, a: u64, b: u64) {
    let mut p = a;
    while p < b {
        let mut o = MAX_ORDEN;
        while o > 0 && (p & ((1u64 << o) - 1) != 0 || p + (1u64 << o) > b) {
            o -= 1;
        }
        devolver_bloque(l, p, o);
        p += 1u64 << o;
    }
}

/// Marca `[a, b)` como libre interior (fuera de candado es seguro: con
/// `ORDEN_INTERIOR` nadie las toma por cabeza libre).
fn marcar_libres(a: u64, b: u64) {
    for p in a..b {
        marco_pfn(p).expect("memoria: página libre sin metadatos").reiniciar(EstadoMarco::Libre, ORDEN_INTERIOR);
    }
}

/// Entrega `[a, b)` (ya marcado libre) al asignador, partiéndolo por zonas y
/// por nodos.
fn insertar_rango_libre(a: u64, b: u64) {
    for zona in [Zona::Dma32, Zona::Normal] {
        let (desde, hasta) = zona.rango_pfn();
        let (x, y) = (a.max(desde), b.min(hasta));
        let mut p = x;
        while p < y {
            let fin = nodos::fin_de_tramo(p).min(y);
            let nodo = nodos::de_pfn(p);
            let mut l = ZONAS[nodo][zona.indice()].lock();
            devolver_rango(&mut l, p, fin);
            reflejar(nodo, zona, &l);
            p = fin;
        }
    }
}

fn sumar_total(a: u64, b: u64) {
    for zona in [Zona::Dma32, Zona::Normal] {
        let (desde, hasta) = zona.rango_pfn();
        let (x, y) = (a.max(desde), b.min(hasta));
        if x < y {
            TOTAL_ZONA[zona.indice()].fetch_add(y - x, Ordering::Relaxed);
        }
    }
}

// ---------------------------------------------------------------------------
// Contadores por estado (por CPU, sin rebote de líneas de caché)
// ---------------------------------------------------------------------------

static CONTADORES: PorCpu<[AtomicI64; CANTIDAD_ESTADOS]> =
    PorCpu([const { [const { AtomicI64::new(0) }; CANTIDAD_ESTADOS] }; MAX_CPUS]);

fn contar(estado: EstadoMarco, paginas: i64) {
    if estado.es_libre() {
        return;
    }
    CONTADORES.0[cpu_actual()][estado as usize].fetch_add(paginas, Ordering::Relaxed);
}

fn paginas_en_estado(estado: EstadoMarco) -> u64 {
    let total: i64 = (0..MAX_CPUS)
        .map(|cpu| CONTADORES.0[cpu][estado as usize].load(Ordering::Relaxed))
        .sum();
    total.max(0) as u64
}

/// Marca un bloque recién sacado como entregado en `estado`.
fn marcar_entregado(indice: u32, orden: u32, estado: EstadoMarco) {
    for i in 0..(1u32 << orden) {
        let o = if i == 0 { orden as u8 } else { ORDEN_INTERIOR };
        marco_de_indice(indice + i).reiniciar(estado, o);
    }
    contar(estado, 1 << orden);
}

// ---------------------------------------------------------------------------
// Listas por CPU y reserva de emergencia
// ---------------------------------------------------------------------------

static LISTAS_CPU: PorCpu<Candado<ListaMarcos>> = PorCpu([const { Candado::new(ListaMarcos::nueva()) }; MAX_CPUS]);
/// Reflejo de la cuenta de cada lista por CPU, para estadísticas.
static CUENTA_CPU: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);

static EMERGENCIA: Candado<ListaMarcos> = Candado::new(ListaMarcos::nueva());
static OBJETIVO_EMERGENCIA: AtomicU64 = AtomicU64::new(0);
/// Páginas que le faltan a la reserva (evita tomar su candado al liberar).
static FALTAN_EMERGENCIA: AtomicU64 = AtomicU64::new(0);

static INICIADA: AtomicBool = AtomicBool::new(false);

/// Llena una lista por CPU vacía desde las zonas (`Normal` y, si se agotó,
/// `Dma32`), empezando por el nodo de esta CPU.
fn reponer(lista: &mut ListaMarcos) {
    for (nodo, zona) in lugares(Zona::Normal, nodo_actual()) {
        // De otro nodo, solo si no hay ninguna: las que se traigan de más las
        // usaría esta CPU aunque su nodo vuelva a tener.
        if nodo != nodo_actual() && !lista.esta_vacia() {
            break;
        }
        let mut l = ZONAS[nodo][zona.indice()].lock();
        while lista.cuenta() < LOTE_CPU {
            let Some(indice) = tomar(&mut l, 0) else {
                break;
            };
            marco_de_indice(indice).reiniciar(EstadoMarco::CacheCpu, 0);
            lista.poner_frente_indice(indice);
        }
        reflejar(nodo, zona, &l);
        if lista.cuenta() >= LOTE_CPU {
            break;
        }
    }
}

/// Devuelve a sus zonas hasta `cantidad` páginas de la cola (las más frías)
/// de una lista por CPU.
fn devolver_lote(lista: &mut ListaMarcos, cantidad: u64) {
    let mut lote = [0u32; LOTE_CPU as usize];
    let mut n = 0;
    while n < lote.len() && (n as u64) < cantidad {
        let i = lista.cola;
        if i == NINGUNO {
            break;
        }
        lista.quitar_indice(i);
        lote[n] = i;
        n += 1;
    }
    for nodo in 0..nodos::cantidad() {
        for zona in [Zona::Dma32, Zona::Normal] {
            let mut guarda = None;
            for &indice in &lote[..n] {
                let pfn = pfn_de_indice(indice);
                if zona_de_pfn(pfn) != zona || nodos::de_pfn(pfn) != nodo {
                    continue;
                }
                let l = guarda.get_or_insert_with(|| ZONAS[nodo][zona.indice()].lock());
                marco_de_indice(indice).reiniciar(EstadoMarco::Libre, ORDEN_INTERIOR);
                devolver_bloque(l, pfn, 0);
            }
            if let Some(l) = guarda {
                reflejar(nodo, zona, &l);
            }
        }
    }
}

/// Devuelve a las zonas todas las páginas de las listas por CPU (de todas las
/// CPU), para que se puedan fusionar. Se usa antes de declarar falta de memoria.
pub fn drenar_listas_cpu() {
    for cpu in 0..MAX_CPUS {
        let mut lista = LISTAS_CPU.0[cpu].lock();
        while !lista.esta_vacia() {
            devolver_lote(&mut lista, LOTE_CPU);
        }
        CUENTA_CPU.0[cpu].store(0, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// API de reserva
// ---------------------------------------------------------------------------

fn direccion_de_indice(indice: u32) -> DirFisica {
    DirFisica(pfn_de_indice(indice) * PAGINA)
}

fn tomar_de_zonas(orden: u32, zona: Zona) -> Option<u32> {
    tomar_de_nodos(orden, zona, nodo_actual(), u64::MAX)
}

/// Un bloque de alguno de los nodos `permitidos`, del más cercano a `nodo` al
/// más lejano.
fn tomar_de_nodos(orden: u32, zona: Zona, nodo: usize, permitidos: u64) -> Option<u32> {
    for (n, z) in lugares(zona, nodo) {
        if permitidos & (1 << n) == 0 {
            continue;
        }
        let mut l = ZONAS[n][z.indice()].lock();
        let tomado = tomar(&mut l, orden);
        reflejar(n, z, &l);
        if tomado.is_some() {
            return tomado;
        }
    }
    None
}

/// Reserva una página de donde diga `politica`. `turno` reparte las páginas de
/// una memoria intercalada (su número dentro del objeto). `Atar` falla con
/// `SinMemoria` si sus nodos se agotaron, aunque otros tengan.
pub fn reservar_pagina_con(politica: Politica, turno: u64) -> Result<DirFisica, Error> {
    if !nodos::varios() {
        return reservar_pagina();
    }
    let propio = nodo_actual();
    let (primero, pedidos, solo) = match politica {
        Politica::Cercana => return reservar_pagina(),
        Politica::Preferir(m) if m & (1 << propio) != 0 => return reservar_pagina(),
        Politica::Preferir(m) => (propio, m, false),
        Politica::Atar(m) => (propio, m, true),
        Politica::Intercalar(m) => {
            let n = nodos::turno_de(m, turno);
            (n, 1 << n, false)
        }
    };
    if !INICIADA.load(Ordering::Acquire) {
        return Err(Error::SinMemoria);
    }
    let buscar = || {
        tomar_de_nodos(0, Zona::Normal, primero, pedidos)
            .or_else(|| if solo { None } else { tomar_de_nodos(0, Zona::Normal, primero, u64::MAX) })
    };
    let indice = match buscar() {
        Some(i) => i,
        None => {
            drenar_listas_cpu();
            buscar().ok_or(Error::SinMemoria)?
        }
    };
    marcar_entregado(indice, 0, EstadoMarco::Nucleo);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::MEMORIA, crate::medicion::traza::tipo::RESERVA_PAGINAS, 1, 0);
    Ok(direccion_de_indice(indice))
}

/// Reserva un bloque de 2^`orden` páginas contiguas, alineado a su tamaño, en
/// `zona` (`Normal` cae a `Dma32` si hace falta). Queda en estado `Nucleo`.
pub fn reservar(orden: u32, zona: Zona) -> Result<DirFisica, Error> {
    if orden > MAX_ORDEN {
        return Err(Error::ArgumentoInvalido);
    }
    if !INICIADA.load(Ordering::Acquire) {
        return Err(Error::SinMemoria);
    }
    if orden == 0 && zona == Zona::Normal {
        return reservar_pagina();
    }
    for intento in 0..2 {
        if let Some(indice) = tomar_de_zonas(orden, zona) {
            marcar_entregado(indice, orden, EstadoMarco::Nucleo);
            crate::medicion::traza::registrar(crate::medicion::traza::categoria::MEMORIA, crate::medicion::traza::tipo::RESERVA_PAGINAS, 1 << orden, orden);
            return Ok(direccion_de_indice(indice));
        }
        if intento == 0 {
            drenar_listas_cpu();
        }
    }
    Err(Error::SinMemoria)
}

/// Reserva una página (camino rápido por CPU; zona `Normal` con caída a `Dma32`).
pub fn reservar_pagina() -> Result<DirFisica, Error> {
    if !INICIADA.load(Ordering::Acquire) {
        return Err(Error::SinMemoria);
    }
    let cpu = cpu_actual();
    let tomado = {
        let mut lista = LISTAS_CPU.0[cpu].lock();
        if lista.esta_vacia() {
            reponer(&mut lista);
        }
        let tomado = lista.sacar_frente_indice();
        CUENTA_CPU.0[cpu].store(lista.cuenta(), Ordering::Relaxed);
        tomado
    };
    let indice = match tomado {
        Some(i) => i,
        None => {
            drenar_listas_cpu();
            tomar_de_zonas(0, Zona::Normal).ok_or(Error::SinMemoria)?
        }
    };
    marcar_entregado(indice, 0, EstadoMarco::Nucleo);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::MEMORIA, crate::medicion::traza::tipo::RESERVA_PAGINAS, 1, 0);
    Ok(direccion_de_indice(indice))
}

/// Pone a cero una página entregada.
fn poner_a_cero(dir: DirFisica) {
    // SEGURIDAD: `dir` es una página recién entregada a quien llama, RAM
    // administrada y por eso dentro del mapa directo; nadie más la usa.
    unsafe { core::ptr::write_bytes(fisica_a_virtual(dir), 0, PAGINA_USIZE) };
}

/// Como `reservar_pagina`, con la página puesta a cero.
pub fn reservar_pagina_cero() -> Result<DirFisica, Error> {
    let dir = reservar_pagina()?;
    poner_a_cero(dir);
    Ok(dir)
}

/// Reserva una página; si no hay, la toma de la reserva de emergencia. Solo
/// para el manejador de falta de memoria, los paginadores y lo que ellos
/// necesitan para avanzar.
pub fn reservar_pagina_emergencia() -> Result<DirFisica, Error> {
    if let Ok(dir) = reservar_pagina() {
        return Ok(dir);
    }
    let (indice, quedan) = {
        let mut reserva = EMERGENCIA.lock();
        let indice = reserva.sacar_frente_indice().ok_or(Error::SinMemoria)?;
        let quedan = reserva.cuenta();
        FALTAN_EMERGENCIA.store(OBJETIVO_EMERGENCIA.load(Ordering::Relaxed) - quedan, Ordering::Relaxed);
        (indice, quedan)
    };
    contar(EstadoMarco::Emergencia, -1);
    marcar_entregado(indice, 0, EstadoMarco::Nucleo);
    crate::aviso!("memoria: se entregó una página de la reserva de emergencia; quedan {quedan}");
    Ok(direccion_de_indice(indice))
}

fn log2_arriba(n: u64) -> u32 {
    if n <= 1 { 0 } else { 64 - (n - 1).leading_zeros() }
}

/// Reserva `paginas` páginas físicamente contiguas en `zona`, con la
/// dirección inicial múltiplo de `alineacion` bytes (potencia de 2; menos de
/// una página cuenta como una página). Para DMA. Se liberan con
/// `liberar_contiguas`. Las que pasan de 4 MiB se buscan recorriendo los
/// metadatos con el candado de la zona tomado: es lento y conviene pedirlas
/// temprano, como hacen los grandes.
pub fn reservar_contiguas(paginas: usize, zona: Zona, alineacion: u64) -> Result<DirFisica, Error> {
    reservar_contiguas_bajo(paginas, zona, alineacion, u64::MAX)
}

/// Como `reservar_contiguas`, con todo el rango por debajo de la dirección
/// física `tope` (`u64::MAX`: sin más límite que la zona), para los aparatos que
/// no llegan al final de su zona. Con un tope se busca siempre desde abajo,
/// recorriendo los metadatos.
pub fn reservar_contiguas_bajo(paginas: usize, zona: Zona, alineacion: u64, tope: u64) -> Result<DirFisica, Error> {
    if paginas == 0 || !alineacion.is_power_of_two() {
        return Err(Error::ArgumentoInvalido);
    }
    if !INICIADA.load(Ordering::Acquire) {
        return Err(Error::SinMemoria);
    }
    let paginas = paginas as u64;
    let alineacion_paginas = (alineacion / PAGINA).max(1);
    let orden = log2_arriba(paginas);
    for intento in 0..2 {
        // Las listas por orden dan cualquier bloque de la zona: con tope no sirven.
        let hallado = if tope == u64::MAX && orden <= MAX_ORDEN && alineacion_paginas <= 1u64 << orden {
            contiguas_por_orden(paginas, orden, zona)
        } else {
            contiguas_por_busqueda(paginas, alineacion_paginas, zona, tope / PAGINA)
        };
        if let Some(pfn) = hallado {
            marcar_contiguas(pfn, paginas);
            return Ok(DirFisica(pfn * PAGINA));
        }
        if intento == 0 {
            drenar_listas_cpu();
        }
    }
    Err(Error::SinMemoria)
}

fn marcar_contiguas(pfn: u64, paginas: u64) {
    for p in pfn..pfn + paginas {
        let o = if p == pfn { ORDEN_CONTIGUAS } else { ORDEN_INTERIOR };
        marco_pfn(p).expect("memoria: página contigua sin metadatos").reiniciar(EstadoMarco::Nucleo, o);
    }
    contar(EstadoMarco::Nucleo, paginas as i64);
}

fn contiguas_por_orden(paginas: u64, orden: u32, zona: Zona) -> Option<u64> {
    for (nodo, z) in lugares(zona, nodo_actual()) {
        let mut l = ZONAS[nodo][z.indice()].lock();
        if let Some(indice) = tomar(&mut l, orden) {
            let pfn = pfn_de_indice(indice);
            let fin_bloque = pfn + (1u64 << orden);
            if pfn + paginas < fin_bloque {
                marcar_libres(pfn + paginas, fin_bloque);
                devolver_rango(&mut l, pfn + paginas, fin_bloque);
            }
            reflejar(nodo, z, &l);
            return Some(pfn);
        }
    }
    None
}

/// Bloque libre (cabeza, orden) que contiene `pfn`, si lo hay.
fn bloque_libre_que_contiene(pfn: u64) -> Option<(u64, u32)> {
    (0..=MAX_ORDEN).find_map(|o| {
        let cabeza = pfn & !((1u64 << o) - 1);
        let m = marco_pfn(cabeza)?;
        (m.estado() == EstadoMarco::Libre && m.orden() as u32 == o).then_some((cabeza, o))
    })
}

fn contiguas_por_busqueda(paginas: u64, alineacion: u64, zona: Zona, tope_pfn: u64) -> Option<u64> {
    for (nodo, z) in lugares(zona, nodo_actual()) {
        let (desde, hasta) = z.rango_pfn();
        let hasta = hasta.min(tope_pfn);
        let mut l = ZONAS[nodo][z.indice()].lock();
        for g in segmentos().lista() {
            let (mut a, b) = (g.pfn_inicio.max(desde), g.fin().min(hasta));
            // Solo lo de este nodo: lo demás está bajo otro candado.
            while a < b {
                let fin = nodos::fin_de_tramo(a).min(b);
                if nodos::de_pfn(a) == nodo
                    && let Some(inicio) = tomar_en_tramo(&mut l, a, fin, paginas, alineacion)
                {
                    reflejar(nodo, z, &l);
                    return Some(inicio);
                }
                a = fin;
            }
        }
    }
    None
}

/// Busca y saca `paginas` libres seguidas dentro de `[a, b)`.
fn tomar_en_tramo(l: &mut ListasZona, a: u64, b: u64, paginas: u64, alineacion: u64) -> Option<u64> {
    let mut inicio = super::alinear_arriba(a, alineacion)?;
    while inicio.checked_add(paginas).is_some_and(|fin| fin <= b) {
        match rango_libre(inicio, inicio + paginas) {
            Ok(()) => {
                tomar_rango(l, inicio, inicio + paginas);
                return Some(inicio);
            }
            Err(ocupada) => inicio = super::alinear_arriba(ocupada + 1, alineacion)?,
        }
    }
    None
}

/// `Ok` si todo `[a, b)` está en bloques libres; si no, la primera página ocupada.
fn rango_libre(a: u64, b: u64) -> Result<(), u64> {
    let mut p = a;
    while p < b {
        match bloque_libre_que_contiene(p) {
            Some((cabeza, o)) => p = cabeza + (1u64 << o),
            None => return Err(p),
        }
    }
    Ok(())
}

/// Saca de las listas los bloques que cubren `[a, b)` y devuelve lo que sobra
/// a los costados.
fn tomar_rango(l: &mut ListasZona, a: u64, b: u64) {
    let mut p = a;
    let mut izquierda = None;
    let mut fin_derecha = b;
    while p < b {
        let (cabeza, o) = bloque_libre_que_contiene(p).expect("memoria: el rango verificado dejó de estar libre");
        let indice = indice_de_pfn(cabeza).expect("memoria: bloque libre sin metadatos");
        l.listas[o as usize].quitar_indice(indice);
        l.libres -= 1 << o;
        dejar_de_ser_libre(indice);
        if cabeza < a {
            izquierda = Some(cabeza);
        }
        p = cabeza + (1u64 << o);
        fin_derecha = fin_derecha.max(p);
    }
    if let Some(cabeza) = izquierda {
        marcar_libres(cabeza, a);
        devolver_rango(l, cabeza, a);
    }
    if fin_derecha > b {
        marcar_libres(b, fin_derecha);
        devolver_rango(l, b, fin_derecha);
    }
}

// ---------------------------------------------------------------------------
// API de liberación
// ---------------------------------------------------------------------------

/// Comprueba una liberación y deja la cabeza en `CacheCpu` (de paso) con un
/// intercambio atómico, para que una doble liberación simultánea se detecte.
fn validar_liberacion(dir: DirFisica, orden: u8) -> (u32, EstadoMarco) {
    let pfn = dir.0 / PAGINA;
    let indice = indice_de_pfn(pfn).unwrap_or_else(|| panic!("memoria: se liberó {dir:?}, que no es RAM administrada"));
    let m = marco_de_indice(indice);
    let estado = m.estado();
    assert!(
        estado.esta_entregado(),
        "memoria: se liberó {dir:?} en estado «{}» (doble liberación o marco ajeno)",
        estado.nombre()
    );
    assert!(m.orden() == orden, "memoria: {dir:?} se reservó con orden {} y se libera con orden {orden}", m.orden());
    assert!(!m.esta_fijado(), "memoria: se liberó {dir:?} con {} fijaciones", m.fijaciones.load(Ordering::Relaxed));
    if m
        .estado
        .compare_exchange(estado as u8, EstadoMarco::CacheCpu as u8, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        panic!("memoria: {dir:?} se liberó dos veces a la vez");
    }
    (indice, estado)
}

/// Libera una página reservada con `reservar_pagina` (o `reservar(0, _)`).
/// No la pone a cero. Quien la usó ya vació el TLB si estuvo mapeada.
pub fn liberar_pagina(dir: DirFisica) {
    let (indice, estado) = validar_liberacion(dir, 0);
    contar(estado, -1);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::MEMORIA, crate::medicion::traza::tipo::LIBERACION_PAGINAS, 1, 0);
    let m = marco_de_indice(indice);

    if FALTAN_EMERGENCIA.load(Ordering::Relaxed) > 0 {
        let mut reserva = EMERGENCIA.lock();
        let objetivo = OBJETIVO_EMERGENCIA.load(Ordering::Relaxed);
        if reserva.cuenta() < objetivo {
            m.reiniciar(EstadoMarco::Emergencia, 0);
            reserva.poner_frente_indice(indice);
            FALTAN_EMERGENCIA.store(objetivo - reserva.cuenta(), Ordering::Relaxed);
            contar(EstadoMarco::Emergencia, 1);
            return;
        }
    }

    let cpu = cpu_actual();
    if nodos::varios() {
        let pfn = dir.0 / PAGINA;
        let nodo = nodos::de_pfn(pfn);
        if nodo != nodos::de_cpu(cpu) {
            let zona = zona_de_pfn(pfn);
            m.reiniciar(EstadoMarco::Libre, ORDEN_INTERIOR);
            let mut l = ZONAS[nodo][zona.indice()].lock();
            devolver_bloque(&mut l, pfn, 0);
            reflejar(nodo, zona, &l);
            return;
        }
    }
    let mut lista = LISTAS_CPU.0[cpu].lock();
    m.reiniciar(EstadoMarco::CacheCpu, 0);
    lista.poner_frente_indice(indice);
    if lista.cuenta() > MAXIMO_CPU {
        devolver_lote(&mut lista, LOTE_CPU);
    }
    CUENTA_CPU.0[cpu].store(lista.cuenta(), Ordering::Relaxed);
}

/// Libera un bloque reservado con `reservar(orden, _)`.
pub fn liberar(dir: DirFisica, orden: u32) {
    assert!(orden <= MAX_ORDEN, "memoria: liberación con orden {orden} inválido");
    assert!(dir.esta_alineada(PAGINA << orden), "memoria: {dir:?} no está alineada a su orden {orden}");
    if orden == 0 {
        return liberar_pagina(dir);
    }
    let (_, estado) = validar_liberacion(dir, orden as u8);
    contar(estado, -(1i64 << orden));
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::MEMORIA, crate::medicion::traza::tipo::LIBERACION_PAGINAS, 1 << orden, orden);
    let pfn = dir.0 / PAGINA;
    marcar_libres(pfn, pfn + (1u64 << orden));
    let (nodo, zona) = (nodos::de_pfn(pfn), zona_de_pfn(pfn));
    let mut l = ZONAS[nodo][zona.indice()].lock();
    devolver_bloque(&mut l, pfn, orden);
    reflejar(nodo, zona, &l);
}

/// Libera un rango reservado con `reservar_contiguas`.
pub fn liberar_contiguas(dir: DirFisica, paginas: usize) {
    let (_, estado) = validar_liberacion(dir, ORDEN_CONTIGUAS);
    let pfn = dir.0 / PAGINA;
    let fin = pfn + paginas as u64;
    for p in pfn + 1..fin {
        let m = marco_pfn(p).unwrap_or_else(|| panic!("memoria: rango contiguo en {dir:?} más largo que lo reservado"));
        assert!(
            m.orden() == ORDEN_INTERIOR && m.estado().esta_entregado() && !m.esta_fijado(),
            "memoria: el rango contiguo en {dir:?} no coincide con lo reservado (página {:#x})",
            p * PAGINA
        );
    }
    contar(estado, -(paginas as i64));
    marcar_libres(pfn, fin);
    insertar_rango_libre(pfn, fin);
}

/// Bandera (de las del dueño) de una página de objeto con memoria dañada.
const DANADA: u16 = 1 << 14;

/// Retiene para siempre la página de objeto `dir` con una referencia de más: al
/// soltarla su dueño, nunca llega a cero ni vuelve al asignador. `Ok(false)` si
/// ya lo estaba; `Err` con lo que es, si no es de un objeto.
pub fn apartar(dir: DirFisica) -> Result<bool, &'static str> {
    let Some(m) = marco_pfn(dir.0 / PAGINA) else { return Err("no es memoria administrada") };
    if m.estado() != EstadoMarco::ObjetoMemoria {
        return Err(m.estado().nombre());
    }
    if m.banderas.fetch_or(DANADA, Ordering::AcqRel) & DANADA != 0 {
        return Ok(false);
    }
    // Con cuenta 0 alguien la está liberando: ya no se puede retener.
    m.referencias
        .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n != 0).then(|| n.saturating_add(1)))
        .map(|_| true)
        .map_err(|_| "se estaba liberando")
}

/// Cambia el estado de `paginas` páginas entregadas a partir de `dir` (por
/// ejemplo `Nucleo` → `TablasPaginas`, `ObjetoMemoria` → `Fijada`).
pub fn cambiar_estado(dir: DirFisica, paginas: u64, nuevo: EstadoMarco) {
    assert!(nuevo.esta_entregado(), "memoria: cambio al estado «{}», que no es de un marco entregado", nuevo.nombre());
    let pfn = dir.0 / PAGINA;
    for p in pfn..pfn + paginas {
        let m = marco_pfn(p).unwrap_or_else(|| panic!("memoria: cambio de estado de {:#x}, que no es RAM administrada", p * PAGINA));
        let anterior = EstadoMarco::desde(m.estado.swap(nuevo as u8, Ordering::AcqRel));
        assert!(
            anterior.esta_entregado(),
            "memoria: cambio de estado de {:#x}, que estaba «{}»",
            p * PAGINA,
            anterior.nombre()
        );
        contar(anterior, -1);
        contar(nuevo, 1);
    }
}

// ---------------------------------------------------------------------------
// Datos del arranque
// ---------------------------------------------------------------------------

/// Serializa retener y liberar datos del arranque.
static ARRANQUE: Candado<()> = Candado::new(());

fn paginas_de_rango(inicio: DirFisica, largo: u64) -> Result<(u64, u64), Error> {
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let fin = inicio.0.checked_add(largo).ok_or(Error::FueraDeRango)?;
    let fin = super::alinear_arriba(fin, PAGINA).ok_or(Error::FueraDeRango)?;
    Ok((inicio.0 / PAGINA, fin / PAGINA))
}

pub(super) fn retener_rango(inicio: DirFisica, largo: u64) -> Result<(), Error> {
    let (a, b) = paginas_de_rango(inicio, largo)?;
    let _arranque = ARRANQUE.lock();
    for p in a..b {
        let m = marco_pfn(p).ok_or(Error::FueraDeRango)?;
        if !matches!(m.estado(), EstadoMarco::Arranque | EstadoMarco::Retenida) {
            return Err(Error::EstadoIncorrecto);
        }
    }
    let mut retenidas = 0;
    for p in a..b {
        let m = marco_pfn(p).ok_or(Error::FueraDeRango)?;
        if m.estado() == EstadoMarco::Arranque {
            m.estado.store(EstadoMarco::Retenida as u8, Ordering::Release);
            retenidas += 1;
        }
    }
    contar(EstadoMarco::Arranque, -retenidas);
    contar(EstadoMarco::Retenida, retenidas);
    Ok(())
}

pub(super) fn liberar_rango_retenido(inicio: DirFisica, largo: u64) -> Result<(), Error> {
    let (a, b) = paginas_de_rango(inicio, largo)?;
    let _arranque = ARRANQUE.lock();
    for p in a..b {
        let m = marco_pfn(p).ok_or(Error::FueraDeRango)?;
        if m.estado() != EstadoMarco::Retenida {
            return Err(Error::EstadoIncorrecto);
        }
    }
    contar(EstadoMarco::Retenida, -((b - a) as i64));
    marcar_libres(a, b);
    sumar_total(a, b);
    insertar_rango_libre(a, b);
    Ok(())
}

/// Libera las páginas en estado `Arranque` de las regiones de los tipos dados.
/// Devuelve los bytes liberados.
pub(super) fn liberar_regiones(tipos: &[TipoRegion]) -> u64 {
    let Some(mapa) = super::mapa() else {
        return 0;
    };
    let _arranque = ARRANQUE.lock();
    let mut liberadas = 0u64;
    for r in mapa.regiones().iter().filter(|r| tipos.contains(&r.tipo)) {
        let (a, b) = (r.inicio / PAGINA, r.fin() / PAGINA);
        let mut p = a;
        while p < b {
            if marco_pfn(p).is_none_or(|m| m.estado() != EstadoMarco::Arranque) {
                p += 1;
                continue;
            }
            let inicio = p;
            while p < b && marco_pfn(p).is_some_and(|m| m.estado() == EstadoMarco::Arranque) {
                p += 1;
            }
            contar(EstadoMarco::Arranque, -((p - inicio) as i64));
            marcar_libres(inicio, p);
            sumar_total(inicio, p);
            insertar_rango_libre(inicio, p);
            liberadas += p - inicio;
        }
    }
    liberadas * PAGINA
}

// ---------------------------------------------------------------------------
// Iniciación
// ---------------------------------------------------------------------------

/// Tipos de región con metadatos por marco.
const fn tipo_administrado(tipo: TipoRegion) -> bool {
    matches!(
        tipo,
        TipoRegion::Libre
            | TipoRegion::Recuperable
            | TipoRegion::DatosArranque
            | TipoRegion::Nucleo
            | TipoRegion::AcpiRecuperable
    )
}

/// Asignador de arranque: recorta tramos del tope de las regiones libres más
/// altas (las de `Normal` antes que las escasas bajo 4 GiB) y los entrega por
/// bytes. Solo entrega; lo recortado queda en estado `Nucleo` para siempre.
struct Recortes {
    tramos: [(u64, u64); MAX_RECORTES],
    cantidad: usize,
    posicion: u64,
    fin: u64,
}

impl Recortes {
    const fn nuevo() -> Recortes {
        Recortes { tramos: [(0, 0); MAX_RECORTES], cantidad: 0, posicion: 0, fin: 0 }
    }

    fn tope_de(&self, inicio: u64, fin: u64) -> u64 {
        self.tramos[..self.cantidad]
            .iter()
            .filter(|&&(a, b)| a >= inicio && b <= fin)
            .fold(fin, |tope, &(a, _)| tope.min(a))
    }

    fn reservar(&mut self, mapa: &MapaFisico, bytes: u64) -> Result<DirFisica, Error> {
        let bytes = super::alinear_arriba(bytes, 64).ok_or(Error::SinMemoria)?;
        if self.fin - self.posicion >= bytes {
            let dir = self.posicion;
            self.posicion += bytes;
            return Ok(DirFisica(dir));
        }
        if self.cantidad == MAX_RECORTES {
            return Err(Error::SinRecursos);
        }
        let largo = super::alinear_arriba(bytes, PAGINA).ok_or(Error::SinMemoria)?;
        for r in mapa.regiones().iter().rev() {
            if r.tipo != TipoRegion::Libre {
                continue;
            }
            let base = r.inicio.max(MEMORIA_BAJA);
            let tope = self.tope_de(r.inicio, r.fin());
            if tope >= base && tope - base >= largo {
                let inicio = tope - largo;
                self.tramos[self.cantidad] = (inicio, tope);
                self.cantidad += 1;
                self.posicion = inicio + bytes;
                self.fin = tope;
                return Ok(DirFisica(inicio));
            }
        }
        Err(Error::SinMemoria)
    }
}

fn construir_segmentos(tabla: &mut TablaSegmentos, mapa: &MapaFisico) -> Result<(), Error> {
    for r in mapa.regiones().iter().filter(|r| tipo_administrado(r.tipo)) {
        let (a, b) = (r.inicio / PAGINA, r.fin() / PAGINA);
        if tabla.cantidad > 0 && tabla.segmentos[tabla.cantidad - 1].fin() == a {
            tabla.segmentos[tabla.cantidad - 1].paginas += b - a;
            continue;
        }
        if tabla.cantidad == MAX_SEGMENTOS {
            crate::error!("memoria: más de {MAX_SEGMENTOS} tramos de RAM; el mapa del cargador es inusual");
            return Err(Error::SinRecursos);
        }
        tabla.segmentos[tabla.cantidad] = Segmento { pfn_inicio: a, paginas: b - a, indice_base: 0, metadatos: 0 };
        tabla.cantidad += 1;
    }
    let mut base = 0u64;
    let limite = NINGUNO as u64;
    for i in 0..tabla.cantidad {
        let paginas = tabla.segmentos[i].paginas;
        if base + paginas > limite {
            let restantes: u64 = tabla.segmentos[i..tabla.cantidad].iter().map(|s| s.paginas).sum();
            let ignoradas = restantes - (limite - base);
            crate::aviso!("memoria: se administran hasta {limite} marcos; quedan sin usar {} MiB", ignoradas * PAGINA >> 20);
            tabla.segmentos[i].paginas = limite - base;
            tabla.segmentos[i].indice_base = base as u32;
            tabla.cantidad = if limite == base { i } else { i + 1 };
            base = limite;
            break;
        }
        tabla.segmentos[i].indice_base = base as u32;
        base += paginas;
    }
    tabla.mayor = (0..tabla.cantidad).max_by_key(|&i| tabla.segmentos[i].paginas).unwrap_or(0);
    tabla.total_paginas = base;
    Ok(())
}

/// Estado inicial de las páginas de una región administrada.
fn estado_inicial(tipo: TipoRegion) -> (EstadoMarco, u8) {
    match tipo {
        TipoRegion::Libre => (EstadoMarco::Libre, ORDEN_INTERIOR),
        TipoRegion::Nucleo => (EstadoMarco::Nucleo, 0),
        _ => (EstadoMarco::Arranque, 0),
    }
}

/// Cambia el estado de las páginas administradas de `[a, b)` que estén en
/// `desde`, sumando a `cuentas`.
fn reclasificar(a: u64, b: u64, desde: &[EstadoMarco], hacia: EstadoMarco, cuentas: &mut [i64; CANTIDAD_ESTADOS]) {
    let tabla = segmentos_iniciando();
    for p in a..b {
        let Some(g) = tabla.por_pfn(p) else {
            continue;
        };
        let m = g.marco(p);
        let actual = m.estado();
        if desde.contains(&actual) {
            cuentas[actual as usize] -= 1;
            cuentas[hacia as usize] += 1;
            m.reiniciar(hacia, 0);
        }
    }
}

/// Tabla de segmentos durante la iniciación (antes de publicarla).
fn segmentos_iniciando() -> &'static TablaSegmentos {
    // SEGURIDAD: solo se llama dentro de `iniciar`, en la CPU de arranque,
    // después de terminar de escribir la tabla y sin referencias mutables vivas.
    unsafe { SEGMENTOS.leer_antes_de_publicar() }
}

pub(super) fn iniciar(mapa: &MapaFisico, info: &InfoArranque) -> Result<(), Error> {
    // 1. Segmentos y metadatos, sacados del tope de la memoria libre.
    let mut recortes = Recortes::nuevo();
    {
        // SEGURIDAD: iniciación en la CPU de arranque, antes de publicar.
        let tabla = unsafe { SEGMENTOS.escribir() };
        construir_segmentos(tabla, mapa)?;
        for i in 0..tabla.cantidad {
            let bytes = tabla.segmentos[i].paginas * core::mem::size_of::<Marco>() as u64;
            let dir = recortes.reservar(mapa, bytes)?;
            tabla.segmentos[i].metadatos = fisica_a_virtual(dir) as usize;
        }
    }

    // 2. Cada marco con su estado inicial.
    let mut cuentas = [0i64; CANTIDAD_ESTADOS];
    let tabla = segmentos_iniciando();
    for r in mapa.regiones().iter().filter(|r| tipo_administrado(r.tipo)) {
        let (estado, orden) = estado_inicial(r.tipo);
        for p in r.inicio / PAGINA..r.fin() / PAGINA {
            let Some(g) = tabla.por_pfn(p) else {
                continue;
            };
            let (estado, orden) = if p < PFN_MEMORIA_BAJA { (EstadoMarco::Reservada, 0) } else { (estado, orden) };
            // SEGURIDAD: el elemento está dentro del arreglo recortado para
            // este segmento (que aún no tiene valores) y nadie más lo usa.
            unsafe { (g.metadatos as *mut Marco).add((p - g.pfn_inicio) as usize).write(Marco::nuevo(estado, orden)) };
            cuentas[estado as usize] += 1;
        }
    }
    // Lo recortado para metadatos, el trampolín y la pila de arranque.
    for &(a, b) in &recortes.tramos[..recortes.cantidad] {
        reclasificar(a / PAGINA, b / PAGINA, &[EstadoMarco::Libre], EstadoMarco::Nucleo, &mut cuentas);
    }
    let trampolin = info.trampolin_fisica / PAGINA;
    reclasificar(
        trampolin,
        trampolin + 1,
        &[EstadoMarco::Libre, EstadoMarco::Arranque],
        EstadoMarco::Reservada,
        &mut cuentas,
    );
    if info.pila_inicial_tamano != 0 {
        let pila = virtual_a_fisica_directa(info.pila_inicial as *const u8).0;
        let fin = super::alinear_arriba(pila + info.pila_inicial_tamano, PAGINA).ok_or(Error::FueraDeRango)?;
        reclasificar(
            pila / PAGINA,
            fin / PAGINA,
            &[EstadoMarco::Arranque, EstadoMarco::Libre],
            EstadoMarco::Retenida,
            &mut cuentas,
        );
    }
    for (estado, &cuenta) in cuentas.iter().enumerate() {
        if !EstadoMarco::desde(estado as u8).es_libre() {
            CONTADORES.0[0][estado].fetch_add(cuenta, Ordering::Relaxed);
        }
    }
    let total_paginas = tabla.total_paginas;
    SEGMENTOS.publicar();

    // 3. Lo libre, al asignador (en tramos de páginas que siguen `Libre`).
    for r in mapa.regiones().iter().filter(|r| r.tipo == TipoRegion::Libre) {
        let (a, b) = (r.inicio / PAGINA, r.fin() / PAGINA);
        let mut p = a;
        while p < b {
            if marco_pfn(p).is_none_or(|m| m.estado() != EstadoMarco::Libre) {
                p += 1;
                continue;
            }
            let inicio = p;
            while p < b && marco_pfn(p).is_some_and(|m| m.estado() == EstadoMarco::Libre) {
                p += 1;
            }
            sumar_total(inicio, p);
            insertar_rango_libre(inicio, p);
        }
    }

    // 4. Reserva de emergencia.
    let libres = libres_en_zona(Zona::Dma32) + libres_en_zona(Zona::Normal);
    let objetivo = RESERVA_EMERGENCIA.min(libres / 64);
    {
        let mut reserva = EMERGENCIA.lock();
        while reserva.cuenta() < objetivo {
            let Some(indice) = tomar_de_zonas(0, Zona::Normal) else {
                break;
            };
            marco_de_indice(indice).reiniciar(EstadoMarco::Emergencia, 0);
            reserva.poner_frente_indice(indice);
        }
        OBJETIVO_EMERGENCIA.store(objetivo, Ordering::Relaxed);
        FALTAN_EMERGENCIA.store(objetivo - reserva.cuenta(), Ordering::Relaxed);
        contar(EstadoMarco::Emergencia, reserva.cuenta() as i64);
    }

    INICIADA.store(true, Ordering::Release);
    crate::info!(
        "memoria: {} segmentos de RAM, {} marcos ({} MiB de metadatos), reserva de emergencia de {} páginas",
        segmentos().cantidad,
        total_paginas,
        total_paginas * core::mem::size_of::<Marco>() as u64 >> 20,
        objetivo
    );
    Ok(())
}

/// Pasa la memoria libre de las zonas del nodo 0 a las del nodo de cada marco.
/// Solo en la CPU de arranque, antes de arrancar otra. `encender` hace que
/// `nodos` empiece a contestar; corre con todas las listas vacías.
pub(super) fn repartir_en_nodos(encender: impl FnOnce()) {
    drenar_listas_cpu();
    let mut viejas = [ListasZona::nueva(), ListasZona::nueva()];
    for zona in [Zona::Dma32, Zona::Normal] {
        let mut l = ZONAS[0][zona.indice()].lock();
        core::mem::swap(&mut *l, &mut viejas[zona.indice()]);
        reflejar(0, zona, &l);
    }
    // Ninguna cabeza se puede tomar por compañera mientras siga en las viejas.
    for lista in viejas.iter().flat_map(|v| v.listas.iter()) {
        let mut i = lista.cabeza;
        while i != NINGUNO {
            let m = marco_de_indice(i);
            m.orden.store(ORDEN_INTERIOR, Ordering::Relaxed);
            i = m.siguiente.load(Ordering::Relaxed);
        }
    }
    encender();
    for v in &mut viejas {
        for (orden, lista) in v.listas.iter_mut().enumerate() {
            while let Some(indice) = lista.sacar_frente_indice() {
                let pfn = pfn_de_indice(indice);
                insertar_rango_libre(pfn, pfn + (1u64 << orden));
            }
        }
    }
}

/// Bytes de RAM administrada de un nodo: total y libre en sus zonas.
pub fn memoria_de_nodo(nodo: usize) -> (u64, u64) {
    let libre = LIBRES_ZONA.get(nodo).map_or(0, |z| z.iter().map(|l| l.load(Ordering::Relaxed)).sum());
    let mut total = 0u64;
    recorrer_tramos(|inicio, paginas| {
        let (mut p, fin) = (inicio, inicio + paginas);
        while p < fin {
            let siguiente = nodos::fin_de_tramo(p).min(fin);
            if nodos::de_pfn(p) == nodo {
                total += siguiente - p;
            }
            p = siguiente;
        }
    });
    (total * PAGINA, libre * PAGINA)
}

/// Páginas de RAM administrada que no cumplen `cubierta`. `fin(p)` da hasta
/// dónde vale la respuesta de `p`.
pub(super) fn paginas_fuera_de(cubierta: impl Fn(u64) -> bool, fin: impl Fn(u64) -> u64) -> u64 {
    let mut fuera = 0u64;
    recorrer_tramos(|inicio, paginas| {
        let (mut p, tope) = (inicio, inicio + paginas);
        while p < tope {
            let siguiente = fin(p).min(tope);
            if !cubierta(p) {
                fuera += siguiente - p;
            }
            p = siguiente;
        }
    });
    fuera
}

// ---------------------------------------------------------------------------
// Estadísticas
// ---------------------------------------------------------------------------

/// Estadísticas de la memoria física, en páginas.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticasFisica {
    /// RAM administrada (con metadatos).
    pub paginas_totales: u64,
    /// Libres: zonas y listas por CPU (sin la reserva de emergencia).
    pub paginas_libres: u64,
    pub paginas_libres_dma32: u64,
    pub paginas_libres_normal: u64,
    pub paginas_totales_dma32: u64,
    pub paginas_totales_normal: u64,
    pub paginas_en_listas_cpu: u64,
    pub paginas_emergencia: u64,
    pub paginas_emergencia_objetivo: u64,
    /// Páginas por estado (índice = `EstadoMarco as usize`; las libres no se cuentan aquí).
    pub por_estado: [u64; CANTIDAD_ESTADOS],
}

/// Bytes de RAM administrada.
pub fn memoria_total() -> u64 {
    SEGMENTOS.leer().map_or(0, |t| t.total_paginas * PAGINA)
}

/// Bytes libres (zonas y listas por CPU).
pub fn memoria_libre() -> u64 {
    let zonas = libres_en_zona(Zona::Dma32) + libres_en_zona(Zona::Normal);
    let cpus: u64 = (0..MAX_CPUS).map(|c| CUENTA_CPU.0[c].load(Ordering::Relaxed)).sum();
    (zonas + cpus) * PAGINA
}

pub fn estadisticas() -> EstadisticasFisica {
    let cpus: u64 = (0..MAX_CPUS).map(|c| CUENTA_CPU.0[c].load(Ordering::Relaxed)).sum();
    let dma32 = libres_en_zona(Zona::Dma32);
    let normal = libres_en_zona(Zona::Normal);
    let mut por_estado = [0u64; CANTIDAD_ESTADOS];
    for (i, cuenta) in por_estado.iter_mut().enumerate() {
        *cuenta = paginas_en_estado(EstadoMarco::desde(i as u8));
    }
    EstadisticasFisica {
        paginas_totales: memoria_total() / PAGINA,
        paginas_libres: dma32 + normal + cpus,
        paginas_libres_dma32: dma32,
        paginas_libres_normal: normal,
        paginas_totales_dma32: TOTAL_ZONA[Zona::Dma32.indice()].load(Ordering::Relaxed),
        paginas_totales_normal: TOTAL_ZONA[Zona::Normal.indice()].load(Ordering::Relaxed),
        paginas_en_listas_cpu: cpus,
        paginas_emergencia: paginas_en_estado(EstadoMarco::Emergencia),
        paginas_emergencia_objetivo: OBJETIVO_EMERGENCIA.load(Ordering::Relaxed),
        por_estado,
    }
}
