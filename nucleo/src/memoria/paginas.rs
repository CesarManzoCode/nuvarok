//! Tablas de páginas x86_64 de 4 niveles (PML4, PDPT, PD, PT), recorridas a
//! través del mapa directo (I-009, sección 4).
//!
//! # Reglas
//! - La mitad alta (entradas 256..512 del PML4) es del núcleo y se comparte:
//!   la tabla maestra tiene las 256 entradas siempre presentes y cada tabla de
//!   usuario las copia al nacer. Un mapeo nuevo del núcleo se hace en la
//!   maestra, por debajo del PML4, y lo ven todos los espacios sin trabajo extra.
//!   Por eso una tabla de usuario no puede tocar la mitad alta.
//! - Toda hoja de la mitad alta lleva GLOBAL (`mapear` lo agrega en la maestra):
//!   así `tlb::vaciar_nucleo` alcanza con INVLPG aunque haya PCID.
//! - Las tablas intermedias de usuario llevan PRESENTE+ESCRIBIR+USUARIO, sin
//!   NX; el control fino va en la hoja. Las del núcleo, PRESENTE+ESCRIBIR.
//! - En la mitad alta no hay páginas escribibles y ejecutables a la vez (W^X).
//!   En la mitad baja lo decide el dueño del espacio.
//! - Ninguna operación vacía el TLB: quien cambia o quita una hoja presente lo
//!   hace con `tlb` (o un `LoteTlb`) antes de reutilizar el marco.
//!
//! # Concurrencia
//! `TablaPaginas` no es `Sync`: sus operaciones de cambio piden `&mut self` y
//! su dueño la guarda detrás de un candado (el `Espacio` de la segunda mitad;
//! la maestra detrás de `TablaPaginas::nucleo`). Las entradas son atómicas
//! porque el procesador pone solo los bits ACCEDIDA y SUCIA, y porque otras CPU
//! las leen al recorrer.

use core::cell::Cell;
use core::fmt;
use core::marker::PhantomData;
use core::ops::{BitOr, BitOrAssign};
use core::sync::atomic::{AtomicU64, Ordering};

use comun::arranque::{disposicion, pat};
use comun::llamadas::{Cache, Error};

use super::fisica::{self, EstadoMarco};
use super::tlb::LoteTlb;
use super::{DirFisica, DirVirtual, PAGINA, fisica_a_virtual};
use crate::sinc::Candado;

/// Bits de una entrada de tabla de páginas.
pub mod bits {
    pub const PRESENTE: u64 = 1 << 0;
    pub const ESCRIBIBLE: u64 = 1 << 1;
    pub const USUARIO: u64 = 1 << 2;
    pub const PWT: u64 = 1 << 3;
    pub const PCD: u64 = 1 << 4;
    pub const ACCEDIDA: u64 = 1 << 5;
    pub const SUCIA: u64 = 1 << 6;
    /// PS: la entrada de PDPT o PD es una página grande.
    pub const GRANDE: u64 = 1 << 7;
    /// Bit PAT en una hoja de 4 KiB.
    pub const PAT_4K: u64 = 1 << 7;
    pub const GLOBAL: u64 = 1 << 8;
    /// Bits 9..11, libres para el software.
    pub const SOFTWARE_BAJOS: u64 = 0b111 << 9;
    /// Bit PAT en una hoja de 2 MiB o 1 GiB.
    pub const PAT_GRANDE: u64 = 1 << 12;
    /// Bits 52..58, libres para el software.
    pub const SOFTWARE_ALTOS: u64 = 0x7f << 52;
    /// Bits 59..62: clave de protección (PKU) en hojas de usuario.
    pub const CLAVE_PROTECCION: u64 = 0xf << 59;
    pub const NO_EJECUTAR: u64 = 1 << 63;
    /// Dirección física en una hoja de 4 KiB o en una entrada intermedia.
    pub const DIRECCION: u64 = 0x000f_ffff_ffff_f000;
    pub const DIRECCION_2M: u64 = 0x000f_ffff_ffe0_0000;
    pub const DIRECCION_1G: u64 = 0x000f_ffff_c000_0000;
}

use bits::*;

const ENTRADAS: usize = 512;
type Tabla = [AtomicU64; ENTRADAS];

/// Tamaño de una hoja.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tamano {
    Pagina4K,
    Pagina2M,
    Pagina1G,
}

impl Tamano {
    pub const fn bytes(self) -> u64 {
        match self {
            Tamano::Pagina4K => 1 << 12,
            Tamano::Pagina2M => 1 << 21,
            Tamano::Pagina1G => 1 << 30,
        }
    }

    /// Nivel de la tabla que contiene la hoja (0 = PT, 1 = PD, 2 = PDPT).
    const fn nivel(self) -> u32 {
        match self {
            Tamano::Pagina4K => 0,
            Tamano::Pagina2M => 1,
            Tamano::Pagina1G => 2,
        }
    }

    const fn de_nivel(nivel: u32) -> Tamano {
        match nivel {
            0 => Tamano::Pagina4K,
            1 => Tamano::Pagina2M,
            _ => Tamano::Pagina1G,
        }
    }

    /// Máscara de la dirección física en una hoja de este tamaño.
    const fn mascara_direccion(self) -> u64 {
        match self {
            Tamano::Pagina4K => DIRECCION,
            Tamano::Pagina2M => DIRECCION_2M,
            Tamano::Pagina1G => DIRECCION_1G,
        }
    }
}

// ---------------------------------------------------------------------------
// Permisos y caché
// ---------------------------------------------------------------------------

/// Permisos de un mapeo. `LEER` es implícito en todo mapeo presente.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Permisos(u8);

impl Permisos {
    pub const LEER: Permisos = Permisos(1 << 0);
    pub const ESCRIBIR: Permisos = Permisos(1 << 1);
    pub const EJECUTAR: Permisos = Permisos(1 << 2);
    pub const USUARIO: Permisos = Permisos(1 << 3);
    pub const GLOBAL: Permisos = Permisos(1 << 4);
    /// Página de pila sombra (CET): solo lectura para accesos normales y
    /// escribible solo por las instrucciones de pila sombra. En la hoja es
    /// R/W = 0 con D = 1 (I-022). Nunca va con `ESCRIBIR` ni `EJECUTAR`.
    pub const PILA_SOMBRA: Permisos = Permisos(1 << 5);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contiene(self, otros: Permisos) -> bool {
        self.0 & otros.0 == otros.0
    }

    pub const fn union(self, otros: Permisos) -> Permisos {
        Permisos(self.0 | otros.0)
    }

    pub const fn sin(self, otros: Permisos) -> Permisos {
        Permisos(self.0 & !otros.0)
    }

    /// Bits de hoja que dependen de los permisos.
    const fn a_entrada(self) -> u64 {
        let mut e = PRESENTE;
        if self.contiene(Permisos::ESCRIBIR) {
            e |= ESCRIBIBLE;
        }
        if self.contiene(Permisos::USUARIO) {
            e |= USUARIO;
        }
        if self.contiene(Permisos::GLOBAL) {
            e |= GLOBAL;
        }
        if !self.contiene(Permisos::EJECUTAR) {
            e |= NO_EJECUTAR;
        }
        if self.contiene(Permisos::PILA_SOMBRA) {
            // R/W = 0 y D = 1 es lo que marca una página de pila sombra.
            e = (e & !ESCRIBIBLE) | SUCIA;
        }
        e
    }

    const fn de_entrada(e: u64) -> Permisos {
        let mut p = Permisos::LEER.0;
        if e & ESCRIBIBLE != 0 {
            p |= Permisos::ESCRIBIR.0;
        }
        if e & NO_EJECUTAR == 0 {
            p |= Permisos::EJECUTAR.0;
        }
        if e & USUARIO != 0 {
            p |= Permisos::USUARIO.0;
        }
        if e & GLOBAL != 0 {
            p |= Permisos::GLOBAL.0;
        }
        if e & (ESCRIBIBLE | SUCIA) == SUCIA {
            p |= Permisos::PILA_SOMBRA.0;
        }
        Permisos(p)
    }
}

impl BitOr for Permisos {
    type Output = Permisos;
    fn bitor(self, otros: Permisos) -> Permisos {
        self.union(otros)
    }
}

impl BitOrAssign for Permisos {
    fn bitor_assign(&mut self, otros: Permisos) {
        *self = self.union(otros);
    }
}

impl fmt::Debug for Permisos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letra = |p: Permisos, c: char| if self.contiene(p) { c } else { '-' };
        write!(
            f,
            "{}{}{}{}{}{}",
            letra(Permisos::LEER, 'r'),
            letra(Permisos::ESCRIBIR, 'w'),
            letra(Permisos::EJECUTAR, 'x'),
            letra(Permisos::USUARIO, 'u'),
            letra(Permisos::GLOBAL, 'g'),
            letra(Permisos::PILA_SOMBRA, 's')
        )
    }
}

/// Índice de la tabla PAT para una política de caché (`comun::arranque::pat`).
const fn indice_pat(cache: Cache) -> u8 {
    match cache {
        Cache::Normal => pat::INDICE_NORMAL,
        Cache::CombinarEscrituras => pat::INDICE_COMBINAR,
        Cache::SinCache => pat::INDICE_SIN_CACHE,
        Cache::EscrituraDirecta => pat::INDICE_ESCRITURA_DIRECTA,
    }
}

/// Bits PWT/PCD/PAT de una hoja con esa política.
const fn bits_cache(cache: Cache, tamano: Tamano) -> u64 {
    let i = indice_pat(cache);
    let mut e = 0;
    if i & 1 != 0 {
        e |= PWT;
    }
    if i & 2 != 0 {
        e |= PCD;
    }
    if i & 4 != 0 {
        e |= match tamano {
            Tamano::Pagina4K => PAT_4K,
            _ => PAT_GRANDE,
        };
    }
    e
}

/// Política de caché de una hoja, leyendo el tipo programado en la PAT.
const fn cache_de_entrada(e: u64, tamano: Tamano) -> Cache {
    let bit_pat = match tamano {
        Tamano::Pagina4K => PAT_4K,
        _ => PAT_GRANDE,
    };
    let indice = (e & PWT != 0) as u64 | ((e & PCD != 0) as u64) << 1 | ((e & bit_pat != 0) as u64) << 2;
    // Tipos de memoria de la PAT: 0 UC, 1 WC, 4 WT, 5 WP, 6 WB, 7 UC-.
    match (pat::VALOR_MSR >> (indice * 8)) & 0xff {
        6 => Cache::Normal,
        1 => Cache::CombinarEscrituras,
        4 | 5 => Cache::EscrituraDirecta,
        _ => Cache::SinCache,
    }
}

const fn bits_hoja(fisica: u64, permisos: Permisos, cache: Cache, tamano: Tamano) -> u64 {
    let grande = match tamano {
        Tamano::Pagina4K => 0,
        _ => GRANDE,
    };
    fisica | permisos.a_entrada() | bits_cache(cache, tamano) | grande
}

const fn bits_intermedios(usuario: bool) -> u64 {
    if usuario { PRESENTE | ESCRIBIBLE | USUARIO } else { PRESENTE | ESCRIBIBLE }
}

// ---------------------------------------------------------------------------
// Acceso a las tablas
// ---------------------------------------------------------------------------

/// La tabla de páginas en `fisica`, vista por el mapa directo.
fn tabla<'a>(fisica: DirFisica) -> &'a Tabla {
    debug_assert!(fisica.esta_alineada(PAGINA));
    // SEGURIDAD: `fisica` es una página de tabla viva (de la tabla que se está
    // recorriendo, protegida por su dueño, o de la mitad alta, que nunca se
    // libera), RAM dentro del mapa directo y alineada a 4096; `AtomicU64` tiene
    // la misma disposición que `u64`, y el acceso atómico es correcto aunque el
    // procesador escriba a la vez los bits A y D.
    unsafe { &*(fisica_a_virtual(fisica) as *const Tabla) }
}

/// Reserva una tabla nueva, a cero.
fn nueva_tabla() -> Result<DirFisica, Error> {
    let dir = fisica::reservar_pagina_cero()?;
    fisica::cambiar_estado(dir, 1, EstadoMarco::TablasPaginas);
    Ok(dir)
}

/// Con las tablas separadas (Meltdown), toda raíz son dos páginas seguidas: la
/// del núcleo y la de usuario (`cpu::entradas_blindadas`).
fn aislar() -> bool {
    crate::cpu::mitigaciones::plan().aislar
}

const fn orden_raiz(aislar: bool) -> u32 {
    if aislar { 1 } else { 0 }
}

/// Reserva una raíz a cero, con su pareja si las tablas van separadas.
fn nueva_raiz() -> Result<DirFisica, Error> {
    if !aislar() {
        return nueva_tabla();
    }
    let dir = fisica::reservar(orden_raiz(true), fisica::Zona::Normal)?;
    for pagina in [dir, raiz_usuario(dir)] {
        for celda in tabla(pagina) {
            celda.store(0, Ordering::Relaxed);
        }
    }
    fisica::cambiar_estado(dir, 2, EstadoMarco::TablasPaginas);
    Ok(dir)
}

/// La raíz de usuario, pareja de `raiz`.
const fn raiz_usuario(raiz: DirFisica) -> DirFisica {
    DirFisica(raiz.0 + PAGINA)
}

/// Escribe la entrada `indice` de la mitad baja de una raíz, y la misma en su
/// pareja si las tablas van separadas.
fn escribir_raiz(raiz: DirFisica, indice: usize, valor: u64) {
    tabla(raiz)[indice].store(valor, Ordering::Release);
    if aislar() {
        tabla(raiz_usuario(raiz))[indice].store(valor, Ordering::Release);
    }
}

/// Suma los bits altos a una dirección de la mitad alta.
const fn canonica(v: u64) -> u64 {
    if v & (1 << 47) != 0 { v | 0xffff_0000_0000_0000 } else { v }
}

/// Ranura más profunda que corresponde a `virt`: la hoja presente que la
/// traduce (de cualquier tamaño) o, si la PT existe, su ranura de 4 KiB
/// aunque no esté presente. `None` si falta una tabla intermedia.
fn buscar_ranura<'a>(raiz: DirFisica, virt: u64) -> Option<(&'a AtomicU64, Tamano)> {
    let mut actual = raiz;
    for nivel in (0..4u32).rev() {
        let ranura = &tabla(actual)[DirVirtual(virt).indice(nivel)];
        if nivel == 0 {
            return Some((ranura, Tamano::Pagina4K));
        }
        let e = ranura.load(Ordering::Acquire);
        if e & PRESENTE == 0 {
            return None;
        }
        if e & GRANDE != 0 {
            // PS en el PML4 es un bit reservado: no traduce nada.
            return (nivel < 3).then_some((ranura, Tamano::de_nivel(nivel)));
        }
        actual = DirFisica(e & DIRECCION);
    }
    None
}

/// Hoja presente que traduce `virt`.
fn buscar_hoja<'a>(raiz: DirFisica, virt: u64) -> Option<(&'a AtomicU64, Tamano)> {
    buscar_ranura(raiz, virt).filter(|(r, _)| r.load(Ordering::Acquire) & PRESENTE != 0)
}

/// Traducción de `virt` en la tabla de raíz `raiz`, sin candado. Solo es
/// segura para la mitad alta (sus tablas nunca se liberan) o con la tabla
/// protegida por su dueño.
pub(crate) fn traducir_en(raiz: DirFisica, virt: DirVirtual) -> Option<(DirFisica, Permisos, Cache)> {
    if !virt.es_canonica() {
        return None;
    }
    let (ranura, tamano) = buscar_hoja(raiz, virt.0)?;
    let e = ranura.load(Ordering::Acquire);
    let base = e & tamano.mascara_direccion();
    Some((DirFisica(base + (virt.0 & (tamano.bytes() - 1))), Permisos::de_entrada(e), cache_de_entrada(e, tamano)))
}

// ---------------------------------------------------------------------------
// Entrada de hoja
// ---------------------------------------------------------------------------

/// Acceso a la ranura de una hoja, para leer y limpiar los bits ACCEDIDA y
/// SUCIA (recuperación de páginas y escritura de vuelta) o reemplazarla.
/// Vive mientras dure el préstamo exclusivo de la tabla.
pub struct EntradaHoja<'a> {
    celda: &'a AtomicU64,
    tamano: Tamano,
}

impl EntradaHoja<'_> {
    pub fn valor(&self) -> u64 {
        self.celda.load(Ordering::Acquire)
    }

    pub fn tamano(&self) -> Tamano {
        self.tamano
    }

    pub fn presente(&self) -> bool {
        self.valor() & PRESENTE != 0
    }

    /// Dirección física de la página (base de la hoja).
    pub fn direccion(&self) -> DirFisica {
        DirFisica(self.valor() & self.tamano.mascara_direccion())
    }

    pub fn permisos(&self) -> Permisos {
        Permisos::de_entrada(self.valor())
    }

    pub fn cache(&self) -> Cache {
        cache_de_entrada(self.valor(), self.tamano)
    }

    pub fn accedida(&self) -> bool {
        self.valor() & ACCEDIDA != 0
    }

    pub fn sucia(&self) -> bool {
        self.valor() & SUCIA != 0
    }

    /// Limpia ACCEDIDA y dice si estaba puesta. Para que la próxima lectura
    /// del procesador la vuelva a poner hay que vaciar el TLB de esa página.
    pub fn limpiar_accedida(&self) -> bool {
        self.celda.fetch_and(!ACCEDIDA, Ordering::AcqRel) & ACCEDIDA != 0
    }

    /// Limpia SUCIA y dice si estaba puesta (mismo cuidado con el TLB).
    pub fn limpiar_sucia(&self) -> bool {
        self.celda.fetch_and(!SUCIA, Ordering::AcqRel) & SUCIA != 0
    }

    pub fn poner_bits(&self, bits: u64) {
        self.celda.fetch_or(bits, Ordering::AcqRel);
    }

    /// Quita bits de la hoja. Quitar `ESCRIBIBLE` quita también `SUCIA`: una
    /// hoja de solo lectura con D = 1 es una página de pila sombra para el
    /// procesador (I-022), y una página que fue escribible no debe volverse
    /// pila sombra con lo que el programa dejó escrito.
    pub fn quitar_bits(&self, bits: u64) {
        let bits = if bits & ESCRIBIBLE != 0 { bits | SUCIA } else { bits };
        self.celda.fetch_and(!bits, Ordering::AcqRel);
    }

    /// Cambia la entrada entera y devuelve la anterior (con sus A y D finales).
    pub fn reemplazar(&self, nueva: u64) -> u64 {
        self.celda.swap(nueva, Ordering::AcqRel)
    }
}

// ---------------------------------------------------------------------------
// TablaPaginas
// ---------------------------------------------------------------------------

/// Un árbol de tablas de páginas. Ver la documentación del módulo.
pub struct TablaPaginas {
    raiz: DirFisica,
    /// La tabla maestra del núcleo (nunca se destruye).
    nucleo: bool,
    /// `Cell` no es `Sync`: la tabla no se comparte sin el candado del dueño.
    _no_sync: PhantomData<Cell<()>>,
}

static MAESTRA: Candado<TablaPaginas> =
    Candado::new(TablaPaginas { raiz: DirFisica(0), nucleo: true, _no_sync: PhantomData });
static RAIZ_NUCLEO: AtomicU64 = AtomicU64::new(0);

/// Raíz física de la tabla maestra del núcleo (lo que se carga en CR3 cuando
/// no hay un espacio de usuario).
pub fn raiz_nucleo() -> DirFisica {
    DirFisica(RAIZ_NUCLEO.load(Ordering::Acquire))
}

impl TablaPaginas {
    /// Da acceso exclusivo a la tabla maestra del núcleo, con su candado tomado
    /// (interrupciones apagadas: nada de esperas largas ni IPI adentro).
    pub fn nucleo<R>(f: impl FnOnce(&mut TablaPaginas) -> R) -> R {
        let mut maestra = MAESTRA.lock();
        assert!(maestra.raiz.0 != 0, "memoria: se usó la tabla maestra antes de iniciarla");
        f(&mut *maestra)
    }

    /// Tabla nueva para un espacio de usuario: PML4 propio con la mitad alta
    /// copiada de la maestra y la mitad baja vacía.
    pub fn nueva_usuario() -> Result<TablaPaginas, Error> {
        let maestra = raiz_nucleo();
        assert!(maestra.0 != 0, "memoria: se creó una tabla de usuario antes de la maestra");
        let expuesto = DirFisica(EXPUESTO.load(Ordering::Acquire));
        if aislar() && expuesto.0 == 0 {
            crate::error!("memoria: se pidió una tabla de usuario antes de separar las del núcleo");
            return Err(Error::EstadoIncorrecto);
        }
        let raiz = nueva_raiz()?;
        if aislar() {
            let (origen, destino) = (tabla(expuesto), tabla(raiz_usuario(raiz)));
            for i in ENTRADAS / 2..ENTRADAS {
                destino[i].store(origen[i].load(Ordering::Relaxed), Ordering::Relaxed);
            }
        }
        let (origen, destino) = (tabla(maestra), tabla(raiz));
        for i in ENTRADAS / 2..ENTRADAS {
            destino[i].store(origen[i].load(Ordering::Relaxed), Ordering::Relaxed);
        }
        Ok(TablaPaginas { raiz, nucleo: false, _no_sync: PhantomData })
    }

    /// Raíz física (lo que va en CR3).
    pub fn raiz(&self) -> DirFisica {
        self.raiz
    }

    /// Indica si es la tabla maestra del núcleo.
    pub fn es_nucleo(&self) -> bool {
        self.nucleo
    }

    /// Comprueba dirección y permisos para esta tabla; devuelve los permisos
    /// que se escriben (la mitad alta de la maestra suma GLOBAL).
    fn validar(&self, virt: DirVirtual, tamano: Tamano, permisos: Permisos) -> Result<Permisos, Error> {
        if !virt.es_canonica() || !virt.esta_alineada(tamano.bytes()) {
            return Err(Error::ArgumentoInvalido);
        }
        if virt.es_del_nucleo() {
            if !self.nucleo {
                return Err(Error::DireccionInvalida);
            }
            if permisos.contiene(Permisos::USUARIO)
                || permisos.contiene(Permisos::ESCRIBIR.union(Permisos::EJECUTAR))
            {
                if permisos.contiene(Permisos::ESCRIBIR.union(Permisos::EJECUTAR)) {
                    crate::seguridad::registrar_w_x(permisos.bits() as u64, virt.0, tamano.bytes());
                }
                return Err(Error::ArgumentoInvalido);
            }
            if permisos.contiene(Permisos::PILA_SOMBRA)
                && (permisos.contiene(Permisos::ESCRIBIR) || permisos.contiene(Permisos::EJECUTAR))
            {
                return Err(Error::ArgumentoInvalido);
            }
            return Ok(permisos | Permisos::GLOBAL);
        }
        if permisos.contiene(Permisos::GLOBAL) {
            return Err(Error::ArgumentoInvalido);
        }
        Ok(permisos)
    }

    /// Ranura de nivel `nivel_hoja` para `virt`, creando las tablas que falten.
    fn ranura_para(&mut self, virt: u64, nivel_hoja: u32) -> Result<&AtomicU64, Error> {
        let usuario = !DirVirtual(virt).es_del_nucleo();
        let mut actual = self.raiz;
        let mut nivel = 3;
        while nivel > nivel_hoja {
            let ranura = &tabla(actual)[DirVirtual(virt).indice(nivel)];
            let e = ranura.load(Ordering::Acquire);
            actual = if e & PRESENTE == 0 {
                assert!(
                    usuario || nivel < 3,
                    "memoria: falta la entrada {} de la mitad alta del PML4 (la maestra debe tenerlas todas)",
                    DirVirtual(virt).indice(3)
                );
                let nueva = nueva_tabla()?;
                let valor = nueva.0 | bits_intermedios(usuario);
                if nivel == 3 {
                    escribir_raiz(actual, DirVirtual(virt).indice(3), valor);
                } else {
                    ranura.store(valor, Ordering::Release);
                }
                nueva
            } else if e & GRANDE != 0 {
                return Err(Error::YaExiste);
            } else {
                DirFisica(e & DIRECCION)
            };
            nivel -= 1;
        }
        Ok(&tabla(actual)[DirVirtual(virt).indice(nivel_hoja)])
    }

    /// Mapea una página de 4 KiB. Falla con `YaExiste` si ya había una hoja.
    pub fn mapear(&mut self, virt: DirVirtual, fisica: DirFisica, permisos: Permisos, cache: Cache) -> Result<(), Error> {
        self.mapear_grande(virt, fisica, Tamano::Pagina4K, permisos, cache)
    }

    /// Mapea una hoja del tamaño dado (2 MiB o 1 GiB alineadas; 4 KiB también vale).
    pub fn mapear_grande(
        &mut self,
        virt: DirVirtual,
        fisica: DirFisica,
        tamano: Tamano,
        permisos: Permisos,
        cache: Cache,
    ) -> Result<(), Error> {
        let permisos = self.validar(virt, tamano, permisos)?;
        if !fisica.es_valida() || !fisica.esta_alineada(tamano.bytes()) {
            return Err(Error::ArgumentoInvalido);
        }
        if tamano == Tamano::Pagina1G && !super::cpu_tiene(|c| c.paginas_1g) {
            return Err(Error::NoSoportado);
        }
        let ranura = self.ranura_para(virt.0, tamano.nivel())?;
        if ranura.load(Ordering::Acquire) & PRESENTE != 0 {
            return Err(Error::YaExiste);
        }
        ranura.store(bits_hoja(fisica.0, permisos, cache, tamano), Ordering::Release);
        Ok(())
    }

    /// Quita la hoja que traduce `virt` (de cualquier tamaño) y devuelve la
    /// dirección física de su base y la entrada que tenía (con A y D finales).
    /// No vacía el TLB ni libera tablas intermedias.
    pub fn desmapear(&mut self, virt: DirVirtual) -> Option<(DirFisica, u64)> {
        if !virt.es_canonica() || (virt.es_del_nucleo() && !self.nucleo) {
            return None;
        }
        let (ranura, tamano) = buscar_hoja(self.raiz, virt.0)?;
        let vieja = ranura.swap(0, Ordering::AcqRel);
        Some((DirFisica(vieja & tamano.mascara_direccion()), vieja))
    }

    /// Traducción de `virt`: dirección física exacta, permisos y caché.
    pub fn traducir(&self, virt: DirVirtual) -> Option<(DirFisica, Permisos, Cache)> {
        if virt.es_del_nucleo() && !self.nucleo {
            return traducir_en(raiz_nucleo(), virt);
        }
        traducir_en(self.raiz, virt)
    }

    /// Cambia los permisos de la hoja que traduce `virt` (conserva dirección,
    /// caché y bits A/D). Devuelve el tamaño de la hoja, que es lo que cambia.
    /// Restringir exige vaciar el TLB después.
    pub fn proteger(&mut self, virt: DirVirtual, permisos: Permisos) -> Result<Tamano, Error> {
        let permisos = self.validar(virt.alinear_abajo(PAGINA), Tamano::Pagina4K, permisos)?;
        let (ranura, tamano) = buscar_hoja(self.raiz, virt.0).ok_or(Error::NoEncontrado)?;
        let mascara = ESCRIBIBLE | USUARIO | GLOBAL | NO_EJECUTAR;
        let nuevos = permisos.a_entrada() & mascara;
        // Sin escritura, D se limpia (salvo en pila sombra, que lo necesita):
        // una hoja de solo lectura con D = 1 sería una pila sombra (I-022).
        let sucia = if permisos.contiene(Permisos::PILA_SOMBRA) {
            Some(true)
        } else if !permisos.contiene(Permisos::ESCRIBIR) {
            Some(false)
        } else {
            None
        };
        // El cierre siempre devuelve `Some`: `fetch_update` no puede fallar.
        let _ = ranura.fetch_update(Ordering::AcqRel, Ordering::Acquire, |e| {
            let e = (e & !mascara) | nuevos;
            Some(match sucia {
                Some(true) => e | SUCIA,
                Some(false) => e & !SUCIA,
                None => e,
            })
        });
        Ok(tamano)
    }

    /// Acceso a la ranura de `virt`: la hoja presente o, si existe su PT, la
    /// ranura de 4 KiB aunque no esté presente (para estados propios del dueño
    /// en entradas no presentes).
    pub fn entrada_mut(&mut self, virt: DirVirtual) -> Option<EntradaHoja<'_>> {
        if !virt.es_canonica() || (virt.es_del_nucleo() && !self.nucleo) {
            return None;
        }
        buscar_ranura(self.raiz, virt.0).map(|(celda, tamano)| EntradaHoja { celda, tamano })
    }

    /// Parte la hoja grande que contiene `virt` en hojas del tamaño siguiente
    /// con los mismos permisos y caché. Exige vaciar el TLB después.
    pub fn dividir(&mut self, virt: DirVirtual) -> Result<(), Error> {
        let (ranura, tamano) = buscar_hoja(self.raiz, virt.0).ok_or(Error::NoEncontrado)?;
        let hijo = match tamano {
            Tamano::Pagina4K => return Ok(()),
            Tamano::Pagina2M => Tamano::Pagina4K,
            Tamano::Pagina1G => Tamano::Pagina2M,
        };
        let e = ranura.load(Ordering::Acquire);
        let base = e & tamano.mascara_direccion();
        let banderas = e & !tamano.mascara_direccion();
        let banderas_hijo = if hijo == Tamano::Pagina4K {
            let mut b = banderas & !(GRANDE | PAT_GRANDE);
            if banderas & PAT_GRANDE != 0 {
                b |= PAT_4K;
            }
            b
        } else {
            banderas
        };
        let nueva = nueva_tabla()?;
        let t = tabla(nueva);
        for (i, celda) in t.iter().enumerate() {
            celda.store((base + i as u64 * hijo.bytes()) | banderas_hijo, Ordering::Relaxed);
        }
        ranura.store(nueva.0 | bits_intermedios(!virt.es_del_nucleo()), Ordering::Release);
        Ok(())
    }

    /// Llama a `f` por cada hoja presente que toca `[inicio, fin)`. Una tabla
    /// de usuario solo se recorre en su mitad baja.
    pub fn recorrer(&mut self, inicio: DirVirtual, fin: DirVirtual, f: &mut dyn FnMut(DirVirtual, EntradaHoja<'_>)) {
        let fin = if self.nucleo { fin.0 } else { fin.0.min(disposicion::MITAD_ALTA) };
        recorrer_tabla(self.raiz, 3, 0, inicio.0, fin, f);
    }

    /// Quita y entrega al lote las tablas intermedias de la mitad baja que
    /// quedaron enteramente en cero dentro de `[inicio, fin)`. Los marcos se
    /// liberan cuando el lote confirme el vaciado del TLB en todas las CPU
    /// (las cachés de recorrido del procesador pueden tener esas tablas).
    pub fn liberar_tablas_vacias(&mut self, inicio: DirVirtual, fin: DirVirtual, lote: &mut LoteTlb) {
        let fin = fin.0.min(disposicion::USUARIO_FIN);
        podar(self.raiz, 3, 0, inicio.0, fin, lote);
    }

    /// Como `liberar_tablas_vacias`, pero nunca quita entradas del PML4: las
    /// tablas de nivel 3 se quedan (pueden estar compartidas con otras raíces,
    /// ver `compartir_entrada_raiz`) y solo se podan las de nivel 2 y 1.
    pub fn liberar_tablas_vacias_bajo_raiz(&mut self, inicio: DirVirtual, fin: DirVirtual, lote: &mut LoteTlb) {
        let fin = fin.0.min(disposicion::USUARIO_FIN);
        let raiz = tabla(self.raiz);
        let primera = (inicio.0 >> 39) as usize;
        for (i, celda) in raiz[..ENTRADAS / 2].iter().enumerate().skip(primera) {
            let desde = (i as u64) << 39;
            if desde >= fin {
                break;
            }
            let e = celda.load(Ordering::Acquire);
            if e & PRESENTE == 0 || e & GRANDE != 0 {
                continue;
            }
            podar(DirFisica(e & DIRECCION), 2, desde, inicio.0, fin, lote);
        }
    }

    /// Entrada `indice` (0..256, mitad baja) del PML4, tal como está.
    pub fn entrada_raiz(&self, indice: usize) -> u64 {
        assert!(indice < ENTRADAS / 2, "memoria: ranura {indice} del PML4 fuera de la mitad baja");
        tabla(self.raiz)[indice].load(Ordering::Acquire)
    }

    /// Crea, si falta, la tabla de nivel 3 de la ranura `indice` (mitad baja)
    /// y devuelve la entrada del PML4 que la apunta, para compartir esa tabla
    /// con otras raíces (`compartir_entrada_raiz`).
    pub fn preparar_entrada_raiz(&mut self, indice: usize) -> Result<u64, Error> {
        assert!(
            !self.nucleo && indice < ENTRADAS / 2,
            "memoria: preparar la ranura {indice} del PML4 solo vale en la mitad baja de una tabla de usuario"
        );
        let ranura = &tabla(self.raiz)[indice];
        let e = ranura.load(Ordering::Acquire);
        if e & PRESENTE != 0 {
            return Ok(e);
        }
        let nueva = nueva_tabla()?;
        let e = nueva.0 | bits_intermedios(true);
        escribir_raiz(self.raiz, indice, e);
        Ok(e)
    }

    /// Pone en la ranura `indice` (mitad baja) una entrada que apunta a la
    /// tabla de nivel 3 de otra raíz. Desde ahí, todo mapeo bajo esa ranura
    /// hecho en cualquiera de las dos se ve en ambas.
    ///
    /// # Seguridad
    /// `entrada` la devolvió `preparar_entrada_raiz` de otra tabla de usuario,
    /// que mantiene viva esa tabla de nivel 3 mientras esta la apunte; antes
    /// de destruir cualquiera de las dos que no sea la dueña, la ranura se
    /// suelta con `soltar_entrada_raiz` (si no, `destruir` liberaría tablas
    /// ajenas).
    pub unsafe fn compartir_entrada_raiz(&mut self, indice: usize, entrada: u64) {
        assert!(
            !self.nucleo && indice < ENTRADAS / 2,
            "memoria: compartir la ranura {indice} del PML4 solo vale en la mitad baja de una tabla de usuario"
        );
        assert!(
            entrada & PRESENTE != 0 && entrada & GRANDE == 0 && entrada & USUARIO != 0,
            "memoria: entrada {entrada:#x} para compartir en el PML4 no apunta a una tabla de usuario"
        );
        let ranura = &tabla(self.raiz)[indice];
        let previa = ranura.load(Ordering::Acquire);
        assert!(
            previa == 0 || previa == entrada,
            "memoria: la ranura {indice} del PML4 ya apuntaba a otra tabla ({previa:#x})"
        );
        escribir_raiz(self.raiz, indice, entrada);
    }

    /// Quita la ranura `indice` (mitad baja) del PML4 sin liberar la tabla de
    /// nivel 3, que es de otra raíz. No vacía el TLB. Devuelve la entrada que había.
    pub fn soltar_entrada_raiz(&mut self, indice: usize) -> u64 {
        assert!(
            !self.nucleo && indice < ENTRADAS / 2,
            "memoria: soltar la ranura {indice} del PML4 solo vale en la mitad baja de una tabla de usuario"
        );
        let previa = tabla(self.raiz)[indice].load(Ordering::Acquire);
        escribir_raiz(self.raiz, indice, 0);
        previa
    }

    /// Libera las tablas intermedias de la mitad baja y el PML4. Las hojas no
    /// se tocan: sus marcos son de sus dueños, que ya debieron soltarlos.
    /// Ninguna CPU puede tener esta tabla cargada.
    pub fn destruir(mut self) {
        self.liberar_mitad_baja();
    }

    fn liberar_mitad_baja(&mut self) {
        if self.nucleo || self.raiz.0 == 0 {
            return;
        }
        let mut hojas = 0u64;
        let raiz = tabla(self.raiz);
        for ranura in &raiz[..ENTRADAS / 2] {
            let e = ranura.load(Ordering::Acquire);
            if e & PRESENTE != 0 {
                liberar_subarbol(DirFisica(e & DIRECCION), 2, &mut hojas);
            }
        }
        fisica::liberar(self.raiz, orden_raiz(aislar()));
        if hojas != 0 {
            crate::aviso!(
                "memoria: se destruyó la tabla {:?} con {hojas} hojas presentes (sus marcos quedan a cargo de su dueño)",
                self.raiz
            );
        }
        self.raiz = DirFisica(0);
    }
}

impl Drop for TablaPaginas {
    fn drop(&mut self) {
        self.liberar_mitad_baja();
    }
}

fn recorrer_tabla(
    actual: DirFisica,
    nivel: u32,
    base: u64,
    inicio: u64,
    fin: u64,
    f: &mut dyn FnMut(DirVirtual, EntradaHoja<'_>),
) {
    let largo = 1u64 << (12 + 9 * nivel);
    let t = tabla(actual);
    // Las direcciones canónicas suben con el índice, también al pasar a la
    // mitad alta: se recorre solo de la entrada de `inicio` a la de `fin`.
    let primera = if nivel < 3 {
        (inicio.saturating_sub(base) / largo) as usize
    } else if DirVirtual(inicio).es_canonica() {
        DirVirtual(inicio).indice(3)
    } else {
        0
    };
    for (i, celda) in t.iter().enumerate().skip(primera) {
        let desde = canonica(base + i as u64 * largo);
        if desde >= fin {
            break;
        }
        let ultimo = desde + (largo - 1);
        if ultimo < inicio {
            continue;
        }
        let e = celda.load(Ordering::Acquire);
        if e & PRESENTE == 0 {
            continue;
        }
        if nivel == 0 || e & GRANDE != 0 {
            if nivel < 3 {
                f(DirVirtual(desde), EntradaHoja { celda, tamano: Tamano::de_nivel(nivel) });
            }
        } else {
            recorrer_tabla(DirFisica(e & DIRECCION), nivel - 1, desde, inicio, fin, f);
        }
    }
}

/// Poda recursiva de tablas en cero. Devuelve si la tabla `actual` quedó toda en cero.
fn podar(actual: DirFisica, nivel: u32, base: u64, inicio: u64, fin: u64, lote: &mut LoteTlb) -> bool {
    let largo = 1u64 << (12 + 9 * nivel);
    let t = tabla(actual);
    if nivel > 0 {
        let primera = (inicio.saturating_sub(base) / largo) as usize;
        for (i, celda) in t.iter().enumerate().skip(primera) {
            let desde = base + i as u64 * largo;
            if desde >= fin || desde >= disposicion::USUARIO_FIN {
                break;
            }
            let e = celda.load(Ordering::Acquire);
            if e & PRESENTE == 0 || e & GRANDE != 0 {
                continue;
            }
            let hija = DirFisica(e & DIRECCION);
            if podar(hija, nivel - 1, desde, inicio, fin, lote) {
                if nivel == 3 {
                    escribir_raiz(actual, i, 0);
                } else {
                    celda.store(0, Ordering::Release);
                }
                lote.agregar_rango(DirVirtual(desde), DirVirtual(desde + largo));
                lote.liberar_despues(hija, 0);
            }
        }
    }
    t.iter().all(|c| c.load(Ordering::Acquire) == 0)
}

fn liberar_subarbol(actual: DirFisica, nivel: u32, hojas: &mut u64) {
    for celda in tabla(actual).iter() {
        let e = celda.load(Ordering::Acquire);
        if e & PRESENTE == 0 {
            continue;
        }
        if nivel > 0 && e & GRANDE == 0 {
            liberar_subarbol(DirFisica(e & DIRECCION), nivel - 1, hojas);
        } else {
            *hojas += 1;
        }
    }
    fisica::liberar_pagina(actual);
}

// ---------------------------------------------------------------------------
// Iniciación de la maestra
// ---------------------------------------------------------------------------

/// Copia profunda de una entrada intermedia que apunta a una tabla de nivel
/// `nivel` (2 = PDPT, 1 = PD, 0 = PT). Las hojas se copian tal cual.
fn copiar_entrada(e: u64, nivel: u32) -> Result<u64, Error> {
    let origen = tabla(DirFisica(e & DIRECCION));
    let copia = nueva_tabla()?;
    let destino = tabla(copia);
    for (o, d) in origen.iter().zip(destino.iter()) {
        let hijo = o.load(Ordering::Relaxed);
        let valor = if nivel > 0 && hijo & PRESENTE != 0 && hijo & GRANDE == 0 {
            copiar_entrada(hijo, nivel - 1)?
        } else {
            hijo
        };
        d.store(valor, Ordering::Relaxed);
    }
    Ok((e & !DIRECCION) | copia.0)
}

/// Arma la tabla maestra: copia propia de las tablas del cargador (que viven
/// en `DatosArranque` y se liberarán), con las 256 entradas de la mitad alta
/// presentes, y la carga en CR3. La mitad baja (lo que el cargador haya dejado
/// con identidad) se conserva hasta `limpiar_mitad_baja_maestra`.
pub(super) fn iniciar(raiz_cargador: DirFisica) -> Result<(), Error> {
    // La maestra también va en pareja: el bit 12 de CR3 distingue las dos.
    let raiz = nueva_raiz()?;
    let (vieja, nueva) = (tabla(raiz_cargador), tabla(raiz));
    for i in 0..ENTRADAS {
        let e = vieja[i].load(Ordering::Relaxed);
        let valor = if e & PRESENTE != 0 {
            copiar_entrada(e, 2)?
        } else if i >= ENTRADAS / 2 {
            nueva_tabla()?.0 | bits_intermedios(false)
        } else {
            0
        };
        nueva[i].store(valor, Ordering::Relaxed);
    }
    // SEGURIDAD: la tabla nueva traduce todo igual que la del cargador (es una
    // copia), así que el código, la pila y los datos en uso siguen mapeados.
    unsafe { crate::cpu::registros::escribir_cr3(raiz.0) };
    RAIZ_NUCLEO.store(raiz.0, Ordering::Release);
    MAESTRA.lock().raiz = raiz;
    Ok(())
}

/// Raíz modelo de la mitad alta que ven las tablas de usuario separadas (0 =
/// todavía nada expuesto).
static EXPUESTO: AtomicU64 = AtomicU64::new(0);

/// Hace visible en las tablas de usuario (sin permiso para usuario) el rango
/// de la mitad alta `[inicio, inicio + paginas)`, tal como lo tiene la maestra
/// pero en hojas de 4 KiB y nunca GLOBAL. Todo antes de crear la primera tabla
/// de usuario: las ranuras de la raíz se copian al crearla.
pub(crate) fn exponer_a_usuario(inicio: DirVirtual, paginas: u64) -> Result<(), Error> {
    if !inicio.esta_alineada(PAGINA) || !inicio.es_del_nucleo() {
        crate::error!("memoria: {:#x} no se puede exponer a las tablas de usuario", inicio.0);
        return Err(Error::ArgumentoInvalido);
    }
    if EXPUESTO.load(Ordering::Acquire) == 0 {
        EXPUESTO.store(nueva_tabla()?.0, Ordering::Release);
    }
    for n in 0..paginas {
        let virt = DirVirtual(inicio.0 + n * PAGINA);
        let (fisica, permisos, cache) = traducir_en(raiz_nucleo(), virt).ok_or(Error::NoEncontrado)?;
        let mut actual = DirFisica(EXPUESTO.load(Ordering::Acquire));
        for nivel in (1..4u32).rev() {
            let ranura = &tabla(actual)[virt.indice(nivel)];
            let e = ranura.load(Ordering::Acquire);
            actual = if e & PRESENTE != 0 {
                DirFisica(e & DIRECCION)
            } else {
                let nueva = nueva_tabla()?;
                ranura.store(nueva.0 | bits_intermedios(false), Ordering::Release);
                nueva
            };
        }
        let hoja = bits_hoja(fisica.0, permisos, cache, Tamano::Pagina4K) & !(GLOBAL | USUARIO);
        tabla(actual)[virt.indice(0)].store(hoja, Ordering::Release);
    }
    Ok(())
}

/// Quita la mitad baja que la maestra heredó del cargador. Las tablas van al
/// lote, que las libera tras vaciar el TLB en todas las CPU.
pub(super) fn limpiar_mitad_baja_maestra(lote: &mut LoteTlb) {
    TablaPaginas::nucleo(|maestra| {
        let raiz = tabla(maestra.raiz);
        for (i, ranura) in raiz[..ENTRADAS / 2].iter().enumerate() {
            let e = ranura.swap(0, Ordering::AcqRel);
            if e & PRESENTE != 0 {
                let mut hojas = 0;
                encolar_subarbol(DirFisica(e & DIRECCION), 2, lote, &mut hojas);
                let desde = (i as u64) << 39;
                lote.agregar_rango(DirVirtual(desde), DirVirtual(desde + (1 << 39)));
            }
        }
    });
}

fn encolar_subarbol(actual: DirFisica, nivel: u32, lote: &mut LoteTlb, hojas: &mut u64) {
    for celda in tabla(actual).iter() {
        let e = celda.load(Ordering::Acquire);
        if e & PRESENTE == 0 {
            continue;
        }
        if nivel > 0 && e & GRANDE == 0 {
            encolar_subarbol(DirFisica(e & DIRECCION), nivel - 1, lote, hojas);
        } else {
            *hojas += 1;
        }
    }
    lote.liberar_despues(actual, 0);
}
