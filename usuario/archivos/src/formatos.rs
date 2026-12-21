//! Los formatos de volumen que el servicio sabe montar.
//!
//! Cada formato vive en su propio crate (`fat`, `ext4`, `btrfs`, `ntfs`…) y
//! cumple el contrato de `comun::archivos`: `reconocer(&mut B) -> bool`,
//! `montar(B, OpcionesMontaje) -> Result<Volumen<B>, ErrorArchivos>` y
//! `Volumen<B>::en_aparato(self) -> B`. El servicio los usa sobre un
//! [`CacheBloques`] (la caché de bloques del volumen, que es el aparato que
//! ven), sin saber cuál es: cada uno se anota aquí como un [`Formato`] con la
//! macro [`formato_de_crate!`], y [`formatos_del_sistema`] es la lista que
//! recorre el servicio para reconocer un aparato.
//!
//! Para agregar un formato: poner su crate en `Cargo.toml` de `archivos`, y
//! una línea en `formatos_del_sistema`:
//!
//! ```ignore
//! formato_de_crate!("ext4", ext4),
//! ```
//!
//! El orden de la lista es el orden en que se prueba `reconocer`; si más de
//! un formato reconoce el mismo aparato el servicio no adivina: rechaza el
//! montaje con `ArgumentoInvalido` y pide que se nombre el formato.

use alloc::boxed::Box;
use alloc::vec::Vec;

use comun::archivos::{ErrorArchivos, OpcionesMontaje, SistemaArchivos};

use crate::bloques::CacheBloques;

/// Un volumen montado, sin saber de qué formato es.
pub trait VolumenMontado {
    /// El volumen como sistema de archivos.
    fn como_sistema(&mut self) -> &mut dyn SistemaArchivos;

    /// Nombre del formato.
    fn formato(&self) -> &'static str;

    /// Desmonta: la barrera final del formato (`en_aparato`) y suelta el
    /// aparato. El servicio hace antes `vaciar` y cierra la caché de bloques.
    fn desmontar(self: Box<Self>);
}

/// Un formato conocido.
#[derive(Clone, Copy)]
pub struct Formato {
    pub nombre: &'static str,
    /// Dice, leyendo solamente, si el aparato tiene este formato.
    pub reconocer: fn(&mut CacheBloques) -> bool,
    /// Monta el aparato (la caché de bloques) con las opciones dadas.
    pub montar: fn(CacheBloques, OpcionesMontaje) -> Result<Box<dyn VolumenMontado>, ErrorArchivos>,
}

/// Un volumen de un formato concreto `V`, con la manera de desmontarlo.
pub struct Envoltura<V: SistemaArchivos> {
    volumen: V,
    nombre: &'static str,
    /// Desmonta el volumen y devuelve el aparato (`Volumen::en_aparato`);
    /// `None` para los que no tienen aparato (el sistema en memoria).
    fin: Option<fn(V) -> CacheBloques>,
}

impl<V: SistemaArchivos> Envoltura<V> {
    pub fn nuevo(nombre: &'static str, volumen: V, fin: fn(V) -> CacheBloques) -> Envoltura<V> {
        Envoltura { volumen, nombre, fin: Some(fin) }
    }

    /// Un volumen que no tiene aparato debajo.
    pub fn sin_aparato(nombre: &'static str, volumen: V) -> Envoltura<V> {
        Envoltura { volumen, nombre, fin: None }
    }
}

impl<V: SistemaArchivos> VolumenMontado for Envoltura<V> {
    fn como_sistema(&mut self) -> &mut dyn SistemaArchivos {
        &mut self.volumen
    }

    fn formato(&self) -> &'static str {
        self.nombre
    }

    fn desmontar(self: Box<Self>) {
        let Envoltura { volumen, fin, .. } = *self;
        match fin {
            Some(f) => {
                let _aparato = f(volumen);
            }
            None => drop(volumen),
        }
    }
}

/// Anota un formato que vive en el crate `$crate_` (con `reconocer`, `montar`
/// y `Volumen::en_aparato` según el contrato de `comun::archivos`).
#[macro_export]
macro_rules! formato_de_crate {
    ($nombre:expr, $crate_:ident) => {
        $crate::formatos::Formato {
            nombre: $nombre,
            reconocer: |aparato| $crate_::reconocer(aparato),
            montar: |aparato, opciones| {
                let volumen = $crate_::montar(aparato, opciones)?;
                Ok(::alloc::boxed::Box::new($crate::formatos::Envoltura::nuevo($nombre, volumen, |v| v.en_aparato()))
                    as ::alloc::boxed::Box<dyn $crate::formatos::VolumenMontado>)
            },
        }
    };
}

/// Los formatos que el servicio sabe montar, en el orden en que se prueban.
pub fn formatos_del_sistema() -> Vec<Formato> {
    alloc::vec![formato_de_crate!("fat", fat)]
}

/// De la lista, los que reconocen el aparato.
pub fn reconocer_entre(formatos: &[Formato], cache: &CacheBloques) -> Vec<&'static str> {
    let mut nombres = Vec::new();
    for f in formatos {
        let mut copia = cache.clone();
        if (f.reconocer)(&mut copia) {
            nombres.push(f.nombre);
        }
    }
    nombres
}
