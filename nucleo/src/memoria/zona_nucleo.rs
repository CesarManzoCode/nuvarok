//! Zona virtual del núcleo (`ZONA_NUCLEO_INICIO..ZONA_NUCLEO_FIN`): pilas del
//! núcleo con página de guarda, mapeos de registros de aparatos (MMIO) y de
//! tablas en memoria reservada (I-009, sección 3), y memoria seguida más grande
//! que lo que da el montón (`Seguida`).
//!
//! La zona se divide en dos partes con su propio asignador de rangos: el
//! primer TiB para pilas (así un fallo en esa parte se reconoce como desborde
//! de pila sin buscar mucho) y el resto para lo general. Cada rango reservado
//! lleva una página de guarda sin mapear al principio; el siguiente rango
//! empieza justo después, así que también hay guarda al final.
//!
//! Los asignadores son listas ordenadas de rangos libres y usados en `Vec`
//! (con `try_reserve`, para devolver `SinMemoria` en vez de abortar). La lista
//! de libres guarda siempre capacidad para un rango más que los usados que
//! hubo, de modo que soltar un rango nunca necesita memoria.
//!
//! Orden de candados: rangos → tabla maestra → memoria física. El vaciado del
//! TLB se hace sin ningún candado tomado.

use alloc::vec::Vec;

use comun::arranque::disposicion::{ZONA_NUCLEO_FIN, ZONA_NUCLEO_INICIO};
use comun::llamadas::{Cache, Error};

use super::fisica;
use super::paginas::{Permisos, TablaPaginas, raiz_nucleo, traducir_en};
use super::tlb::LoteTlb;
use super::{DirFisica, DirVirtual, PAGINA, alinear_abajo, alinear_arriba, toca_mapa_directo};
use crate::sinc::Candado;

/// Parte de la zona para pilas del núcleo (1 TiB).
pub const ZONA_PILAS_INICIO: u64 = ZONA_NUCLEO_INICIO;
pub const ZONA_PILAS_FIN: u64 = ZONA_NUCLEO_INICIO + (1 << 40);
/// Mayor pila del núcleo, en páginas (1 MiB).
pub const MAX_PAGINAS_PILA: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Uso {
    Pila,
    Mmio,
    Seguida,
}

/// Rango usado: `[inicio, inicio + paginas * PAGINA)`, guarda incluida.
#[derive(Clone, Copy)]
struct Usado {
    inicio: u64,
    paginas: u64,
    uso: Uso,
    /// Páginas de pila sombra al principio del rango (0 = sin pila sombra);
    /// si hay, les sigue una segunda página de guarda antes de la pila.
    sombra: u64,
}

struct Rangos {
    /// Rangos libres `[a, b)`, ordenados y sin adyacentes.
    libres: Vec<(u64, u64)>,
    /// Rangos usados, ordenados por inicio.
    usados: Vec<Usado>,
}

impl Rangos {
    const fn nuevos() -> Rangos {
        Rangos { libres: Vec::new(), usados: Vec::new() }
    }

    fn iniciar(&mut self, inicio: u64, fin: u64) -> Result<(), Error> {
        self.libres.try_reserve(2).map_err(|_| Error::SinMemoria)?;
        self.libres.clear();
        self.usados.clear();
        self.libres.push((inicio, fin));
        Ok(())
    }

    /// Reserva `utiles` páginas más una de guarda delante. Devuelve la
    /// dirección de la primera página útil.
    fn reservar(&mut self, utiles: u64, uso: Uso) -> Result<u64, Error> {
        self.reservar_con_sombra(utiles, uso, 0)
    }

    /// Como `reservar`, anotando cuántas de las páginas útiles son de pila sombra.
    fn reservar_con_sombra(&mut self, utiles: u64, uso: Uso, sombra: u64) -> Result<u64, Error> {
        let paginas = utiles.checked_add(1).ok_or(Error::ArgumentoInvalido)?;
        let largo = paginas.checked_mul(PAGINA).ok_or(Error::ArgumentoInvalido)?;
        self.usados.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let necesaria = self.usados.len() + 2;
        if self.libres.capacity() < necesaria {
            self.libres.try_reserve(necesaria - self.libres.len()).map_err(|_| Error::SinMemoria)?;
        }
        let i = self.libres.iter().position(|&(a, b)| b - a >= largo).ok_or(Error::SinRecursos)?;
        let (a, b) = self.libres[i];
        if b - a == largo {
            self.libres.remove(i);
        } else {
            self.libres[i].0 = a + largo;
        }
        let posicion = self.usados.partition_point(|u| u.inicio < a);
        self.usados.insert(posicion, Usado { inicio: a, paginas, uso, sombra });
        Ok(a + PAGINA)
    }

    /// Índice del rango usado cuya primera página útil es `base`.
    fn buscar(&self, base: u64) -> Option<usize> {
        let inicio = base.checked_sub(PAGINA)?;
        self.usados.binary_search_by_key(&inicio, |u| u.inicio).ok()
    }

    /// Quita un rango de los usados (queda reservado hasta `devolver`).
    fn quitar(&mut self, indice: usize) -> Usado {
        self.usados.remove(indice)
    }

    /// Devuelve a los libres un rango ya quitado, fusionando con los vecinos.
    /// No necesita memoria (ver la capacidad reservada en `reservar`).
    fn devolver(&mut self, usado: Usado) {
        let (a, b) = (usado.inicio, usado.inicio + usado.paginas * PAGINA);
        let pos = self.libres.partition_point(|&(x, _)| x < a);
        let izquierda = pos > 0 && self.libres[pos - 1].1 == a;
        let derecha = pos < self.libres.len() && self.libres[pos].0 == b;
        match (izquierda, derecha) {
            (true, true) => {
                self.libres[pos - 1].1 = self.libres[pos].1;
                self.libres.remove(pos);
            }
            (true, false) => self.libres[pos - 1].1 = b,
            (false, true) => self.libres[pos].0 = a,
            (false, false) => {
                assert!(self.libres.len() < self.libres.capacity(), "memoria: la lista de rangos libres se quedó sin capacidad");
                self.libres.insert(pos, (a, b));
            }
        }
    }
}

static PILAS: Candado<Rangos> = Candado::new(Rangos::nuevos());
static GENERAL: Candado<Rangos> = Candado::new(Rangos::nuevos());

pub(super) fn iniciar() -> Result<(), Error> {
    PILAS.lock().iniciar(ZONA_PILAS_INICIO, ZONA_PILAS_FIN)?;
    GENERAL.lock().iniciar(ZONA_PILAS_FIN, ZONA_NUCLEO_FIN)
}

/// Desmapea `paginas` páginas desde `base`, vacía el TLB en todas las CPU,
/// libera los marcos si `con_marcos` y devuelve el rango virtual.
fn deshacer(base: u64, paginas: u64, con_marcos: bool, rangos: &Candado<Rangos>, usado: Usado) {
    let mut lote = LoteTlb::nuevo();
    TablaPaginas::nucleo(|maestra| {
        for i in 0..paginas {
            if let Some((marco, _)) = maestra.desmapear(DirVirtual(base + i * PAGINA)) {
                if con_marcos {
                    lote.liberar_despues(marco, 0);
                }
            }
        }
    });
    lote.agregar_rango(DirVirtual(base), DirVirtual(base + paginas * PAGINA));
    lote.ejecutar_nucleo();
    rangos.lock().devolver(usado);
}

/// Quita del registro el rango cuya primera página útil es `base`.
fn quitar_registro(rangos: &Candado<Rangos>, base: u64) -> Usado {
    let mut r = rangos.lock();
    let i = r.buscar(base).unwrap_or_else(|| panic!("memoria: el rango {base:#x} de la zona del núcleo no está registrado"));
    r.quitar(i)
}

// ---------------------------------------------------------------------------
// Pilas
// ---------------------------------------------------------------------------

/// Pila del núcleo: `paginas` páginas físicas sueltas mapeadas de forma
/// contigua, con una página de guarda sin mapear debajo. Se libera al soltarla.
///
/// Si la pila sombra del núcleo está elegida (`cpu::pila_sombra`), el mismo
/// rango lleva debajo su pila sombra, del mismo tamaño, con su propia guarda:
///
/// ```text
/// [guarda][pila sombra: `sombra` páginas][guarda][pila: `paginas` páginas]
/// ```
///
/// La pila sombra se mapea como tal (solo lectura y sucia, `Permisos::PILA_SOMBRA`)
/// y nace con el testigo del supervisor en su última palabra (`token_sombra`).
/// La primera palabra de la pila (la más baja) lleva el canario del pie
/// (`seguridad::canario`), que el cambio de hilo comprueba.
pub struct PilaNucleo {
    base: DirVirtual,
    paginas: usize,
    /// Páginas de pila sombra (0 = sin pila sombra).
    sombra: usize,
}

impl PilaNucleo {
    /// Dirección más baja de la pila (justo encima de la guarda).
    pub fn base(&self) -> DirVirtual {
        self.base
    }

    pub fn paginas(&self) -> usize {
        self.paginas
    }

    /// Dirección inicial del puntero de pila (la pila crece hacia abajo).
    pub fn tope(&self) -> DirVirtual {
        DirVirtual(self.base.0 + self.paginas as u64 * PAGINA)
    }

    pub fn contiene(&self, dir: DirVirtual) -> bool {
        dir.0 >= self.base.0 && dir.0 < self.tope().0
    }

    /// Indica si `dir` cae en la página de guarda de esta pila.
    pub fn es_guarda(&self, dir: DirVirtual) -> bool {
        dir.0 >= self.base.0 - PAGINA && dir.0 < self.base.0
    }

    /// Dirección del testigo del supervisor de la pila sombra (su última
    /// palabra), o `None` si la pila no tiene pila sombra.
    pub fn token_sombra(&self) -> Option<u64> {
        (self.sombra > 0).then(|| self.base.0 - PAGINA - 8)
    }

    /// Rango `[base, tope)` de la pila sombra, si tiene.
    pub fn rango_sombra(&self) -> Option<(u64, u64)> {
        (self.sombra > 0).then(|| {
            let tope = self.base.0 - PAGINA;
            (tope - self.sombra as u64 * PAGINA, tope)
        })
    }

    /// Indica si el canario del pie de la pila sigue intacto.
    pub fn canario_intacto(&self) -> bool {
        // SEGURIDAD: la primera palabra de la pila está mapeada mientras
        // exista `self`; se lee volátil porque la escribe código ajeno.
        let valor = unsafe { core::ptr::read_volatile(self.base.0 as *const u64) };
        valor == crate::seguridad::canario::valor_pie()
    }

    /// Valor que hay en el pie de la pila (para mostrarlo si el canario se rompió).
    pub fn valor_pie(&self) -> u64 {
        // SEGURIDAD: igual que `canario_intacto`.
        unsafe { core::ptr::read_volatile(self.base.0 as *const u64) }
    }

    /// Primera página del rango reservado (la guarda de abajo de todo).
    fn inicio_registro(&self) -> u64 {
        if self.sombra > 0 {
            self.base.0 - (self.sombra as u64 + 1) * PAGINA
        } else {
            self.base.0
        }
    }
}

impl Drop for PilaNucleo {
    fn drop(&mut self) {
        let inicio = self.inicio_registro();
        let paginas = self.paginas as u64 + if self.sombra > 0 { self.sombra as u64 + 1 } else { 0 };
        if self.sombra > 0 {
            crate::seguridad::pila_sombra_nucleo_soltada();
        }
        let usado = quitar_registro(&PILAS, inicio);
        deshacer(inicio, paginas, true, &PILAS, usado);
    }
}

/// Reserva una pila del núcleo de `paginas` páginas (1..=`MAX_PAGINAS_PILA`),
/// con su pila sombra si la pila sombra del núcleo está elegida, y el
/// canario en su pie.
pub fn reservar_pila(paginas: usize) -> Result<PilaNucleo, Error> {
    if paginas == 0 || paginas > MAX_PAGINAS_PILA {
        return Err(Error::ArgumentoInvalido);
    }
    let sombra = if crate::cpu::pila_sombra::nucleo_elegida() { paginas } else { 0 };
    // Con pila sombra: sus páginas, la guarda del medio y la pila.
    let utiles = paginas as u64 + if sombra > 0 { sombra as u64 + 1 } else { 0 };
    let inicio = PILAS.lock().reservar_con_sombra(utiles, Uso::Pila, sombra as u64)?;
    let base = inicio + if sombra > 0 { (sombra as u64 + 1) * PAGINA } else { 0 };
    let mapeo = TablaPaginas::nucleo(|maestra| -> Result<(), Error> {
        for i in 0..sombra as u64 {
            let marco = fisica::reservar_pagina()?;
            let virt = inicio + i * PAGINA;
            if i + 1 == sombra as u64 {
                // Testigo del supervisor en la última palabra: su propia
                // dirección, sin el bit de ocupado. Se escribe por el mapa
                // directo porque la página es de solo lectura para escrituras
                // normales.
                let token = virt + PAGINA - 8;
                // SEGURIDAD: marco recién reservado y propio; el mapa directo lo
                // cubre; la palabra queda dentro de la página.
                unsafe {
                    super::fisica_a_virtual(marco).add(PAGINA as usize - 8).cast::<u64>().write_volatile(token);
                }
            }
            if let Err(e) = maestra.mapear(DirVirtual(virt), marco, Permisos::PILA_SOMBRA, Cache::Normal) {
                fisica::liberar_pagina(marco);
                return Err(e);
            }
        }
        for i in 0..paginas as u64 {
            let marco = fisica::reservar_pagina()?;
            if let Err(e) = maestra.mapear(DirVirtual(base + i * PAGINA), marco, Permisos::ESCRIBIR, Cache::Normal) {
                fisica::liberar_pagina(marco);
                return Err(e);
            }
        }
        Ok(())
    });
    if let Err(e) = mapeo {
        let usado = quitar_registro(&PILAS, inicio);
        deshacer(inicio, utiles, true, &PILAS, usado);
        return Err(e);
    }
    // SEGURIDAD: la primera palabra de la pila está mapeada y es escribible.
    unsafe { core::ptr::write_volatile(base as *mut u64, crate::seguridad::canario::valor_pie()) };
    if sombra > 0 {
        crate::seguridad::pila_sombra_nucleo_creada();
    }
    Ok(PilaNucleo { base: DirVirtual(base), paginas, sombra })
}

/// Indica si `dir` es la página de guarda de alguna pila del núcleo (o de su
/// pila sombra), para que un fallo ahí se informe como desborde de pila.
/// Sirve desde un manejador de fallos: si el candado de las pilas está
/// tomado, decide por la parte de la zona y porque la página no esté mapeada.
pub fn es_guarda_de_pila(dir: DirVirtual) -> bool {
    if dir.0 < ZONA_PILAS_INICIO || dir.0 >= ZONA_PILAS_FIN {
        return false;
    }
    let pagina = alinear_abajo(dir.0, PAGINA);
    match PILAS.try_lock() {
        Some(r) => {
            let i = r.usados.partition_point(|u| u.inicio <= pagina);
            if i == 0 {
                return false;
            }
            let u = r.usados[i - 1];
            u.uso == Uso::Pila
                && (u.inicio == pagina || (u.sombra > 0 && u.inicio + (u.sombra + 1) * PAGINA == pagina))
        }
        None => traducir_en(raiz_nucleo(), dir).is_none(),
    }
}

/// Indica si `dir` cae en la pila sombra de alguna pila del núcleo (para
/// decir en la pantalla de fallos qué es esa dirección). Igual de seguro
/// que `es_guarda_de_pila` desde un manejador de fallos.
pub fn es_pila_sombra(dir: DirVirtual) -> bool {
    if dir.0 < ZONA_PILAS_INICIO || dir.0 >= ZONA_PILAS_FIN {
        return false;
    }
    let Some(r) = PILAS.try_lock() else {
        return false;
    };
    let i = r.usados.partition_point(|u| u.inicio <= dir.0);
    if i == 0 {
        return false;
    }
    let u = r.usados[i - 1];
    u.uso == Uso::Pila && u.sombra > 0 && dir.0 >= u.inicio + PAGINA && dir.0 < u.inicio + (u.sombra + 1) * PAGINA
}

// ---------------------------------------------------------------------------
// Memoria seguida
// ---------------------------------------------------------------------------

/// Páginas que se mapean o se quitan con la tabla maestra tomada una vez.
const PAGINAS_POR_VUELTA: u64 = 256;

/// Bytes seguidos solo en direcciones, sobre páginas físicas sueltas: para lo
/// que pasa de los 4 MiB seguidos que da el montón (E-266). Nace en cero y se
/// libera al soltarla.
pub struct Seguida {
    base: u64,
    largo: usize,
    /// Páginas ya mapeadas, desde la primera.
    mapeadas: u64,
}

impl Seguida {
    pub fn nueva(largo: usize) -> Result<Seguida, Error> {
        if largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let paginas = (largo as u64).div_ceil(PAGINA);
        let base = GENERAL.lock().reservar(paginas, Uso::Seguida)?;
        // Desde aquí, si algo falla, soltarla devuelve lo que ya tenga.
        let mut nueva = Seguida { base, largo, mapeadas: 0 };
        while nueva.mapeadas < paginas {
            let tope = paginas.min(nueva.mapeadas + PAGINAS_POR_VUELTA);
            TablaPaginas::nucleo(|maestra| -> Result<(), Error> {
                while nueva.mapeadas < tope {
                    let marco = fisica::reservar_pagina_cero()?;
                    let virt = DirVirtual(base + nueva.mapeadas * PAGINA);
                    if let Err(e) = maestra.mapear(virt, marco, Permisos::ESCRIBIR, Cache::Normal) {
                        fisica::liberar_pagina(marco);
                        return Err(e);
                    }
                    nueva.mapeadas += 1;
                }
                Ok(())
            })?;
        }
        Ok(nueva)
    }
}

impl core::ops::Deref for Seguida {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SEGURIDAD: `nueva` solo entrega la memoria con sus `largo` bytes
        // mapeados y en cero; son solo suyos hasta que se suelta.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.largo) }
    }
}

impl core::ops::DerefMut for Seguida {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SEGURIDAD: igual que `deref`, y `&mut self` es la única referencia.
        unsafe { core::slice::from_raw_parts_mut(self.base as *mut u8, self.largo) }
    }
}

impl Drop for Seguida {
    fn drop(&mut self) {
        let usado = quitar_registro(&GENERAL, self.base);
        let mut hechas = 0;
        while hechas < self.mapeadas {
            let tope = self.mapeadas.min(hechas + PAGINAS_POR_VUELTA);
            let mut lote = LoteTlb::nuevo();
            TablaPaginas::nucleo(|maestra| {
                for i in hechas..tope {
                    if let Some((marco, _)) = maestra.desmapear(DirVirtual(self.base + i * PAGINA)) {
                        lote.liberar_despues(marco, 0);
                    }
                }
            });
            lote.agregar_rango(DirVirtual(self.base + hechas * PAGINA), DirVirtual(self.base + tope * PAGINA));
            lote.ejecutar_nucleo();
            hechas = tope;
        }
        GENERAL.lock().devolver(usado);
    }
}

// ---------------------------------------------------------------------------
// MMIO
// ---------------------------------------------------------------------------

/// Mapea `[fisica, fisica + largo)` en la zona del núcleo con la política de
/// caché dada, en páginas de 4 KiB, legible y escribible, sin ejecución.
/// Devuelve la dirección virtual que corresponde a `fisica` (con su
/// desplazamiento dentro de la página). Con caché distinta de `Normal` no se
/// aceptan rangos de RAM del mapa directo: el mismo marco con dos tipos de
/// caché tiene comportamiento indefinido.
pub fn mapear_mmio(fisica: DirFisica, largo: u64, cache: Cache) -> Result<DirVirtual, Error> {
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let fin = fisica.0.checked_add(largo).ok_or(Error::FueraDeRango)?;
    if !DirFisica(fin - 1).es_valida() {
        return Err(Error::FueraDeRango);
    }
    if cache != Cache::Normal && toca_mapa_directo(fisica, largo) {
        crate::error!(
            "memoria: se pidió mapear {:#x}..{:#x} con caché {:?}, pero es RAM del mapa directo (que es normal)",
            fisica.0,
            fin,
            cache
        );
        return Err(Error::ArgumentoInvalido);
    }
    let a = alinear_abajo(fisica.0, PAGINA);
    let b = alinear_arriba(fin, PAGINA).ok_or(Error::FueraDeRango)?;
    let paginas = (b - a) / PAGINA;
    let base = GENERAL.lock().reservar(paginas, Uso::Mmio)?;
    let mapeo = TablaPaginas::nucleo(|maestra| -> Result<(), Error> {
        for i in 0..paginas {
            maestra.mapear(DirVirtual(base + i * PAGINA), DirFisica(a + i * PAGINA), Permisos::ESCRIBIR, cache)?;
        }
        Ok(())
    });
    if let Err(e) = mapeo {
        let usado = quitar_registro(&GENERAL, base);
        deshacer(base, paginas, false, &GENERAL, usado);
        return Err(e);
    }
    Ok(DirVirtual(base + (fisica.0 - a)))
}

/// Deshace un `mapear_mmio`: `virt` y `largo` son los mismos que devolvió y
/// recibió. Vacía el TLB en todas las CPU antes de soltar el rango virtual.
pub fn desmapear(virt: DirVirtual, largo: u64) -> Result<(), Error> {
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let base = alinear_abajo(virt.0, PAGINA);
    let fin = virt.0.checked_add(largo).and_then(|f| alinear_arriba(f, PAGINA)).ok_or(Error::FueraDeRango)?;
    let paginas = (fin - base) / PAGINA;
    let usado = {
        let mut r = GENERAL.lock();
        let i = r.buscar(base).ok_or(Error::NoEncontrado)?;
        let u = r.usados[i];
        if u.uso != Uso::Mmio || u.paginas != paginas + 1 {
            return Err(Error::ArgumentoInvalido);
        }
        r.quitar(i)
    };
    deshacer(base, paginas, false, &GENERAL, usado);
    Ok(())
}
