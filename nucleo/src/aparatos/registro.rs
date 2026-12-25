//! Registro de funciones PCI y de grupos, que crece con lo que se conecta.
//!
//! Se lee sin candados desde cualquier contexto (también una interrupción):
//! una función publicada no se mueve ni se libera nunca, y su índice es suyo
//! para siempre. Una función cuyo lugar ocupó otro aparato queda **ida**: deja
//! de aparecer en `funciones` y en `buscar`, sus lecturas de configuración dan
//! todo unos y sus escrituras se descartan, así que una manija vieja no puede
//! tocar al aparato nuevo. Si vuelve a hacer falta una igual en la misma
//! dirección y nadie la usa, se aprovecha la misma entrada.
//!
//! Solo agrega y cambia el que tiene la topología (`caliente::TOPOLOGIA`), o
//! `aparatos::iniciar` en el arranque.

use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use comun::llamadas::Error;

use super::grupos::Grupo;
use super::pci::{Direccion, Funcion};
use crate::sinc::Candado;

const POR_TROZO: usize = 256;
const TROZOS: usize = 256;
const CUBETAS: usize = 256;

/// Lista que solo crece, de elementos que viven para siempre. Leerla no toma
/// candados.
pub(super) struct ListaEterna<T: 'static> {
    /// Cada trozo es un arreglo de `POR_TROZO` punteros.
    trozos: [AtomicPtr<AtomicPtr<T>>; TROZOS],
    cantidad: AtomicUsize,
    alta: Candado<()>,
}

/// Deja `valor` en memoria para siempre.
fn eternizar<T>(valor: T) -> Result<*mut T, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(1).map_err(|_| Error::SinMemoria)?;
    v.push(valor);
    Ok(v.leak().as_mut_ptr())
}

impl<T: Send + Sync + 'static> ListaEterna<T> {
    pub const fn nueva() -> ListaEterna<T> {
        ListaEterna {
            trozos: [const { AtomicPtr::new(ptr::null_mut()) }; TROZOS],
            cantidad: AtomicUsize::new(0),
            alta: Candado::new(()),
        }
    }

    pub fn cantidad(&self) -> usize {
        self.cantidad.load(Ordering::Acquire)
    }

    pub fn obtener(&self, i: usize) -> Option<&'static T> {
        if i >= self.cantidad() {
            return None;
        }
        let trozo = self.trozos.get(i / POR_TROZO)?.load(Ordering::Acquire);
        if trozo.is_null() {
            return None;
        }
        // SEGURIDAD: un trozo publicado tiene `POR_TROZO` punteros y no se
        // libera; el elemento se publicó antes de subir `cantidad` y tampoco.
        unsafe { (*trozo.add(i % POR_TROZO)).load(Ordering::Acquire).as_ref() }
    }

    /// Agrega al final y devuelve el índice.
    pub fn agregar(&self, valor: T) -> Result<usize, Error> {
        let elemento = eternizar(valor)?;
        let _alta = self.alta.lock();
        let i = self.cantidad.load(Ordering::Relaxed);
        let lugar = self.trozos.get(i / POR_TROZO).ok_or(Error::SinRecursos)?;
        let mut trozo = lugar.load(Ordering::Acquire);
        if trozo.is_null() {
            let mut v: Vec<AtomicPtr<T>> = Vec::new();
            v.try_reserve_exact(POR_TROZO).map_err(|_| Error::SinMemoria)?;
            v.resize_with(POR_TROZO, || AtomicPtr::new(ptr::null_mut()));
            trozo = v.leak().as_mut_ptr();
            lugar.store(trozo, Ordering::Release);
        }
        // SEGURIDAD: como en `obtener`; el lugar `i` está dentro del trozo.
        unsafe { (*trozo.add(i % POR_TROZO)).store(elemento, Ordering::Release) };
        self.cantidad.store(i + 1, Ordering::Release);
        Ok(i)
    }
}

static FUNCIONES: ListaEterna<Funcion> = ListaEterna::nueva();
static GRUPOS: ListaEterna<Grupo> = ListaEterna::nueva();
/// Funciones por dirección: listas enlazadas por `Funcion::siguiente`.
static POR_DIRECCION: [AtomicPtr<Funcion>; CUBETAS] = [const { AtomicPtr::new(ptr::null_mut()) }; CUBETAS];

fn cubeta(d: Direccion) -> &'static AtomicPtr<Funcion> {
    let id = usize::from(d.id_aparato());
    &POR_DIRECCION[(id ^ (id >> 8) ^ usize::from(d.segmento)) % CUBETAS]
}

/// Las funciones publicadas, idas incluidas, en orden de índice (un puente
/// siempre antes de lo que cuelga de él).
pub(super) fn todas() -> impl Iterator<Item = &'static Funcion> + Clone {
    (0..FUNCIONES.cantidad()).filter_map(|i| FUNCIONES.obtener(i))
}

/// Funciones publicadas, idas incluidas.
pub(super) fn publicadas() -> usize {
    FUNCIONES.cantidad()
}

/// La función `indice`, aunque se haya ido.
pub fn funcion(indice: usize) -> Option<&'static Funcion> {
    FUNCIONES.obtener(indice)
}

fn en_direccion(d: Direccion) -> impl Iterator<Item = &'static Funcion> {
    let mut p = cubeta(d).load(Ordering::Acquire);
    core::iter::from_fn(move || {
        // SEGURIDAD: las funciones publicadas no se liberan; el enlace se
        // escribe antes de publicarlas y no cambia.
        let f: &'static Funcion = unsafe { p.as_ref() }?;
        p = f.siguiente.load(Ordering::Acquire);
        Some(f)
    })
    .filter(move |f| f.direccion == d)
}

/// La función vigente en esa dirección. No toma candados.
pub(super) fn en(d: Direccion) -> Option<&'static Funcion> {
    en_direccion(d).find(|f| !f.ida())
}

/// Publica una función. Su `padre` y su `indice` tienen que ser los del
/// registro.
pub(super) fn publicar(f: Funcion) -> Result<usize, Error> {
    if f.indice != FUNCIONES.cantidad() {
        crate::error!("aparatos: {} se quiso publicar con el índice {} y toca {}", f.direccion, f.indice, FUNCIONES.cantidad());
        return Err(Error::Interno);
    }
    let lugar = cubeta(f.direccion);
    f.siguiente.store(lugar.load(Ordering::Acquire), Ordering::Relaxed);
    let i = FUNCIONES.agregar(f)?;
    if let Some(f) = FUNCIONES.obtener(i) {
        lugar.store(ptr::from_ref(f).cast_mut(), Ordering::Release);
    }
    Ok(i)
}

/// Una entrada ida, igual en todo lo fijo a `nueva` y que ya nadie usa.
pub(super) fn aprovechable(nueva: &Funcion) -> Option<&'static Funcion> {
    en_direccion(nueva.direccion).find(|f| f.ida() && f.mismo_molde(nueva) && !f.en_uso())
}

pub(super) fn grupo(numero: u32) -> Option<&'static Grupo> {
    GRUPOS.obtener(usize::try_from(numero).ok()?.checked_sub(1)?)
}

pub(super) fn cantidad_grupos() -> usize {
    GRUPOS.cantidad()
}

/// Agrega un grupo vacío y devuelve su número.
pub(super) fn grupo_nuevo() -> Result<u32, Error> {
    let numero = u32::try_from(GRUPOS.cantidad() + 1).map_err(|_| Error::SinRecursos)?;
    GRUPOS.agregar(Grupo::nuevo(numero))?;
    Ok(numero)
}

/// El registro y, a continuación, funciones todavía sin publicar: lo que ven
/// la enumeración y el reparto de recursos.
#[derive(Clone, Copy)]
pub(super) struct Vista<'a> {
    pub base: usize,
    pub nuevas: &'a [Funcion],
}

impl<'a> Vista<'a> {
    pub fn obtener(self, i: usize) -> Option<&'a Funcion> {
        if i < self.base { funcion(i) } else { self.nuevas.get(i - self.base) }
    }

    /// Todas, idas incluidas.
    pub fn todas(self) -> impl Iterator<Item = &'a Funcion> {
        (0..self.base + self.nuevas.len()).filter_map(move |i| self.obtener(i))
    }

    /// Lo que cuelga directamente de `p` (`None` = de un puente del anfitrión).
    pub fn hijas(self, p: Option<usize>) -> impl Iterator<Item = &'a Funcion> {
        self.todas().filter(move |f| f.padre == p && !f.ida())
    }

    /// `i` es `ancestro` o cuelga de él.
    pub fn desciende(self, mut i: usize, ancestro: usize) -> bool {
        loop {
            if i == ancestro {
                return true;
            }
            match self.obtener(i).and_then(|f| f.padre) {
                Some(p) => i = p,
                None => return false,
            }
        }
    }
}
