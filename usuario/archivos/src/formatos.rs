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
//! formato_de_crate!("fat", fat),
//! ```
//!
//! Los formatos que explican por qué no montan o por qué montaron de solo
//! lectura (D-035) dan, además, cómo montar explicando y cómo sacar la
//! explicación de un volumen montado; el servicio las entrega completas a
//! quien montó, sea cual sea el formato:
//!
//! ```ignore
//! formato_de_crate!("ext4", ext4,
//!     |a, o| ext4::montar_explicado(a, o).map_err(|f| FalloMontaje { error: f.error, motivo: f.motivo }),
//!     |v| Explicacion::de(v.motivo_solo_lectura(), v.avisos())),
//! ```
//!
//! El orden de la lista es el orden en que se prueba `reconocer`; si más de
//! un formato reconoce el mismo aparato el servicio no adivina: rechaza el
//! montaje con `ArgumentoInvalido` y pide que se nombre el formato.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::{ErrorArchivos, OpcionesMontaje, SistemaArchivos};

use crate::bloques::CacheBloques;

/// Por qué no se pudo montar un volumen, completo (D-035): el error de la
/// interfaz y el texto con todo lo que el formato sabe del daño o de lo que no
/// soporta (qué estructura, en qué bloque, qué se esperaba y qué se encontró).
#[derive(Clone, Debug)]
pub struct FalloMontaje {
    pub error: ErrorArchivos,
    pub motivo: String,
}

impl FalloMontaje {
    /// Un fallo de un formato que solo da el error: el motivo es el texto del
    /// error.
    pub fn sin_motivo(error: ErrorArchivos) -> FalloMontaje {
        let motivo = format!("{}", error);
        FalloMontaje { error, motivo }
    }
}

/// Lo que un volumen recién montado dice de sí mismo: por qué está de solo
/// lectura si se pidió con escritura, y lo que hizo al montar (un diario
/// reproducido, huérfanos recogidos, reemplazos terminados…).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explicacion {
    pub solo_lectura: Option<String>,
    pub avisos: Vec<String>,
}

impl Explicacion {
    pub fn vacia() -> Explicacion {
        Explicacion::default()
    }

    pub fn de(solo_lectura: Option<&str>, avisos: &[String]) -> Explicacion {
        Explicacion { solo_lectura: solo_lectura.map(String::from), avisos: avisos.to_vec() }
    }

    pub fn es_vacia(&self) -> bool {
        self.solo_lectura.is_none() && self.avisos.is_empty()
    }
}

/// Un volumen montado, sin saber de qué formato es.
pub trait VolumenMontado {
    /// El volumen como sistema de archivos.
    fn como_sistema(&mut self) -> &mut dyn SistemaArchivos;

    /// Nombre del formato.
    fn formato(&self) -> &'static str;

    /// Lo que el volumen dice de su montaje (ver [`Explicacion`]).
    fn explicacion(&self) -> Explicacion {
        Explicacion::vacia()
    }

    /// Desmonta: la barrera final del formato (`en_aparato`) y suelta el
    /// aparato. El servicio hace antes `vaciar` y cierra la caché de bloques.
    fn desmontar(self: Box<Self>);
}

/// Un formato conocido.
#[derive(Clone, Copy)]
pub struct Formato {
    pub nombre: &'static str,
    /// Dice, leyendo solamente, si el aparato tiene este formato.
    /// Con sesiones, en la última (`OpcionesMontaje::sesion`).
    pub reconocer: fn(&mut CacheBloques, &OpcionesMontaje) -> bool,
    /// Monta el aparato (la caché de bloques) con las opciones dadas.
    pub montar: fn(CacheBloques, OpcionesMontaje) -> Result<Box<dyn VolumenMontado>, FalloMontaje>,
    /// Lo que solo mira se puede cortar en cualquier lectura del aparato
    /// (`ErrorBloques::Pendiente`) y repetir entero: el error sale tal cual, sin
    /// tomarse por un daño ni probar con otra copia, y no queda nada a medias.
    pub repetible: bool,
    /// Un disco que no es óptico también se lee con un hilo aparte (solo si es
    /// `repetible`).
    pub lector: bool,
    /// Solo se prueba si ningún otro lo reconoce, y gana el primero de la lista:
    /// los discos que traen ISO 9660 y UDF a la vez, o lo que quedó de una
    /// imagen bajo un formato nuevo.
    pub cede: bool,
}

/// Un volumen de un formato concreto `V`, con la manera de desmontarlo.
pub struct Envoltura<V: SistemaArchivos> {
    volumen: V,
    nombre: &'static str,
    /// Desmonta el volumen y devuelve el aparato (`Volumen::en_aparato`);
    /// `None` para los que no tienen aparato (el sistema en memoria).
    fin: Option<fn(V) -> CacheBloques>,
    /// Saca del volumen lo que dice de su montaje.
    explicar: fn(&V) -> Explicacion,
}

impl<V: SistemaArchivos> Envoltura<V> {
    pub fn nuevo(
        nombre: &'static str,
        volumen: V,
        fin: fn(V) -> CacheBloques,
        explicar: fn(&V) -> Explicacion,
    ) -> Envoltura<V> {
        Envoltura { volumen, nombre, fin: Some(fin), explicar }
    }

    /// Un volumen que no tiene aparato debajo.
    pub fn sin_aparato(nombre: &'static str, volumen: V) -> Envoltura<V> {
        Envoltura { volumen, nombre, fin: None, explicar: |_| Explicacion::vacia() }
    }
}

impl<V: SistemaArchivos> VolumenMontado for Envoltura<V> {
    fn como_sistema(&mut self) -> &mut dyn SistemaArchivos {
        &mut self.volumen
    }

    fn formato(&self) -> &'static str {
        self.nombre
    }

    fn explicacion(&self) -> Explicacion {
        (self.explicar)(&self.volumen)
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
///
/// Con solo el nombre y el crate, el motivo de un fallo es el texto del error
/// y el volumen no dice nada de su montaje. Con dos cierres más, el formato
/// monta explicando (`|aparato, opciones| -> Result<Volumen, FalloMontaje>`)
/// y saca la explicación de su volumen (`|volumen| -> Explicacion`).
#[macro_export]
macro_rules! formato_de_crate {
    ($nombre:expr, $crate_:ident) => {
        $crate::formato_de_crate!(
            $nombre,
            $crate_,
            |aparato, opciones| $crate_::montar(aparato, opciones).map_err($crate::formatos::FalloMontaje::sin_motivo),
            |_volumen| $crate::formatos::Explicacion::vacia()
        )
    };
    ($nombre:expr, $crate_:ident, $montar:expr, $explicar:expr) => {
        $crate::formatos::Formato {
            nombre: $nombre,
            reconocer: |aparato, _| $crate_::reconocer(aparato),
            montar: |aparato, opciones| {
                let volumen = ($montar)(aparato, opciones)?;
                Ok(::alloc::boxed::Box::new($crate::formatos::Envoltura::nuevo(
                    $nombre,
                    volumen,
                    |v| v.en_aparato(),
                    $explicar,
                )) as ::alloc::boxed::Box<dyn $crate::formatos::VolumenMontado>)
            },
            repetible: false,
            lector: false,
            cede: false,
        }
    };
}

/// Los formatos que el servicio sabe montar, en el orden en que se prueban.
/// Todos explican su montaje: por qué no montaron (D-035) y por qué quedaron de
/// solo lectura.
pub fn formatos_del_sistema() -> Vec<Formato> {
    alloc::vec![
        Formato {
            repetible: true,
            ..formato_de_crate!(
                "fat",
                fat,
                |aparato, opciones| fat::montar(aparato, opciones).map_err(FalloMontaje::sin_motivo),
                |v| Explicacion::de(v.motivo_solo_lectura(), v.avisos())
            )
        },
        Formato {
            repetible: true,
            lector: true,
            ..formato_de_crate!(
                "ext4",
                ext4,
                |aparato, opciones| ext4::montar_explicado(aparato, opciones)
                    .map_err(|f| FalloMontaje { error: f.error, motivo: f.motivo }),
                |v| Explicacion::de(v.motivo_solo_lectura(), v.avisos())
            )
        },
        Formato {
            repetible: true,
            ..formato_de_crate!(
                "btrfs",
                btrfs,
                |aparato, opciones| btrfs::montar_explicado(aparato, opciones)
                    .map_err(|f| FalloMontaje { error: f.error, motivo: f.motivo }),
                |v| Explicacion::de(v.motivo_solo_lectura(), v.avisos())
            )
        },
        Formato {
            repetible: true,
            ..formato_de_crate!(
                "ntfs",
                ntfs,
                |aparato, opciones| ntfs::Volumen::montar_detallado(aparato, opciones)
                    .map_err(|f| FalloMontaje { error: f.error, motivo: f.detalle }),
                |v| Explicacion::de(v.motivo_solo_lectura(), &[])
            )
        },
        Formato {
            cede: true,
            repetible: true,
            lector: true,
            reconocer: |aparato, o| udf::reconocer_sesion(aparato, o.sesion),
            ..formato_de_crate!("udf", udf)
        },
        Formato {
            cede: true,
            repetible: true,
            lector: true,
            reconocer: |aparato, o| iso9660::reconocer_sesion(aparato, o.sesion),
            ..formato_de_crate!("iso9660", iso9660)
        },
    ]
}

/// De la lista, los que reconocen el aparato. Si a la caché le faltó algo
/// (`CacheBloques::falto`) no vale lo que dé.
pub fn reconocer_entre(formatos: &[Formato], cache: &CacheBloques, opciones: &OpcionesMontaje) -> Vec<&'static str> {
    let reconoce = |f: &&Formato| !cache.falto() && (f.reconocer)(&mut cache.clone(), opciones);
    let nombres: Vec<&'static str> = formatos.iter().filter(|f| !f.cede).filter(reconoce).map(|f| f.nombre).collect();
    if !nombres.is_empty() {
        return nombres;
    }
    formatos.iter().filter(|f| f.cede).find(reconoce).map(|f| f.nombre).into_iter().collect()
}
