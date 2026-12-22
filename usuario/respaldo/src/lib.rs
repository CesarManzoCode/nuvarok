//! Servicio de memoria de respaldo e intercambio: guarda las páginas anónimas
//! frías que el núcleo le entrega y decide la política de memoria.
//! Declaración: `docs/declaraciones/respaldo.md`.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar`. Cada petición empieza con
//! `Peticion` y cada respuesta con `Respuesta` (`estado` = 0 o `-(Error)`; con
//! error, el cuerpo es el texto de la causa).
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `AGREGAR_COMPRIMIDA` | `a` = límite en bytes (0 = el de la política), `prioridad` | `valor` = id |
//! | `AGREGAR_MEMORIA` | `a` = MiB; un aparato en la memoria del servicio | `valor` = id |
//! | `AGREGAR_DISCO` | canal de `disco`; `a` disco, `b` partición (`u64::MAX` = el disco), `c` primer sector, `d` sectores (0 = hasta el final) | `valor` = id |
//! | `AGREGAR_USB` | canal de `usb`; `a` aparato, `b` tamaño de bloque, `c` primer bloque, `d` bloques | `valor` = id |
//! | `QUITAR` | `id` | cuando todo volvió; `valor` = páginas perdidas |
//! | `POLITICA` / `FIJAR_POLITICA` | — / `Politica` | `Politica` / — |
//! | `ALMACENES` | — | `cantidad` × `InfoAlmacen` |
//! | `EXCLUIR` | manija de proceso; `opciones::EXCLUIR` | — |
//! | `EXPULSAR` | manija de proceso o de grupo, o ninguna (todos); `a` = páginas | `valor` = páginas pedidas |
//! | `VIGILAR` | manija de proceso o grupo y su nombre; `opciones::EXCLUIR` | `valor` = número |
//! | `DEJAR_DE_VIGILAR` | `id` = número | — |
//! | `LIMITE_GRUPO` | manija de grupo, `a` = bytes (0 = quitar) | — |
//! | `DECISIONES` | — | el registro de lo que el servicio decidió |
//! | `DESCARGAR` | `id` = memoria comprimida, `a` = páginas | `valor` = páginas que pasaron al aparato |
//! | `PROVOCAR_FALLO` | `id` de un almacén de la memoria, `a` = primera palabra | — ; las páginas que empiecen así quedan dañadas |
//! | `CONECTAR` | canal | — ; queda como otra conexión |
//! | `SUSCRIBIR` | canal | — ; llega un mensaje de texto por cada aviso |
//! | `ENERGIA` | — | `InformeEnergia` |

#![no_std]

extern crate alloc;

mod aparato;
mod comprimida;
pub mod lz;
pub mod politica;
mod reconocer;
mod reserva;
mod servicio;
mod suma;
pub mod testigo;

pub use aparato::FIRMA;
pub use politica::{Politica, accion};
pub use reconocer::reconocer;
pub use servicio::{Recursos, servir};

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
pub use disco::{Plano, bytes_de, fijar_texto, leer, texto};
use nv::canal::Adjunto;
use nv::{Canal, Error, Grupo, Manija, Proceso};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "respaldo";
/// Nombre del programa en el paquete de arranque.
pub const NOMBRE_ARCHIVO: &str = "respaldo.elf";
/// Nombre del recurso `RespaldoMemoria` en el mensaje inicial.
pub const RECURSO_RESPALDO: &str = "respaldo";
/// Nombre del recurso `Mediciones` en el mensaje inicial (para saber la memoria
/// total y cuándo es crítica).
pub const RECURSO_MEDICIONES: &str = "mediciones";

pub mod operacion {
    pub const AGREGAR_COMPRIMIDA: u32 = 1;
    pub const AGREGAR_MEMORIA: u32 = 2;
    pub const AGREGAR_DISCO: u32 = 3;
    pub const AGREGAR_USB: u32 = 4;
    pub const QUITAR: u32 = 5;
    pub const POLITICA: u32 = 6;
    pub const FIJAR_POLITICA: u32 = 7;
    pub const ALMACENES: u32 = 8;
    pub const EXCLUIR: u32 = 9;
    pub const EXPULSAR: u32 = 10;
    pub const VIGILAR: u32 = 11;
    pub const DEJAR_DE_VIGILAR: u32 = 12;
    pub const LIMITE_GRUPO: u32 = 13;
    pub const DECISIONES: u32 = 14;
    pub const DESCARGAR: u32 = 15;
    pub const PROVOCAR_FALLO: u32 = 16;
    pub const CONECTAR: u32 = 17;
    pub const SUSCRIBIR: u32 = 18;
    pub const ENERGIA: u32 = 19;
}

/// Bits de `Peticion::opciones`.
pub mod opciones {
    /// `AGREGAR_DISCO`, `AGREGAR_USB`: escribir una cabecera nueva.
    pub const PREPARAR: u32 = 1 << 0;
    /// Con `PREPARAR`: aunque haya un volumen conocido.
    pub const FORZAR: u32 = 1 << 1;
    /// `EXCLUIR`, `VIGILAR`: excluido.
    pub const EXCLUIR: u32 = 1 << 2;
}

/// Tipos de almacén (`InfoAlmacen::tipo`).
pub mod tipo_almacen {
    pub const COMPRIMIDA: u32 = 1;
    pub const APARATO: u32 = 2;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Peticion {
    pub operacion: u32,
    pub opciones: u32,
    pub id: u32,
    pub prioridad: u32,
    pub a: u64,
    pub b: u64,
    pub c: u64,
    pub d: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    pub estado: i32,
    pub cantidad: u32,
    pub valor: u64,
}

/// Un almacén y sus cuentas.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoAlmacen {
    pub id: u32,
    /// `tipo_almacen::*`.
    pub tipo: u32,
    pub prioridad: u32,
    pub retirando: u32,
    /// Lugares que ofrece al núcleo.
    pub ranuras: u64,
    /// Los que el núcleo tiene ocupados.
    pub ocupadas: u64,
    pub guardadas: u64,
    pub cargadas: u64,
    pub soltadas: u64,
    pub fallos_guardar: u64,
    pub fallos_cargar: u64,
    /// Bytes que ocupa lo guardado (memoria de la reserva, o el aparato).
    pub bytes: u64,
    /// Límite en bytes.
    pub limite_bytes: u64,
    /// Comprimida: páginas de un solo valor, comprimidas y en un aparato.
    pub iguales: u64,
    pub comprimidas: u64,
    /// Comprimida: páginas suyas que están en un aparato. Aparato: páginas que
    /// guarda de la memoria comprimida.
    pub descargadas: u64,
}

macro_rules! plano {
    ($($t:ty),*) => {$(
        // SEGURIDAD: `repr(C)`, solo enteros y sin relleno implícito (el tamaño
        // se comprueba abajo): cualquier contenido es un valor válido.
        unsafe impl Plano for $t {}
    )*};
}

plano!(Peticion, Respuesta, InfoAlmacen, Politica);

const _: () = {
    assert!(size_of::<Peticion>() == 48);
    assert!(size_of::<Respuesta>() == 16);
    assert!(size_of::<InfoAlmacen>() == 16 + 12 * 8);
    assert!(size_of::<Politica>() == 14 * 4);
};

/// Largo máximo del texto de `DECISIONES`.
pub const MAX_TEXTO: usize = 24 * 1024;

/// Por qué falló un pedido: el error y lo que dijo el servicio.
#[derive(Debug)]
pub struct FalloRespaldo {
    pub error: Error,
    pub texto: String,
}

impl core::fmt::Display for FalloRespaldo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({:?}): {}", self.error.nombre(), self.error, self.texto)
    }
}

impl From<Error> for FalloRespaldo {
    fn from(error: Error) -> FalloRespaldo {
        FalloRespaldo { error, texto: String::new() }
    }
}

type R<T> = Result<T, FalloRespaldo>;

/// Un rango que se quiere usar como almacén (bloques del aparato).
#[derive(Clone, Copy, Debug)]
pub struct Rango {
    pub desde: u64,
    /// 0 = hasta el final (solo discos).
    pub cantidad: u64,
}

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta (quitar un almacén lleno tarda).
    pub espera: nv::tiempo::Duracion,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: nv::tiempo::Duracion::desde_s(30) }
    }

    fn llamar(&self, p: &Peticion, cuerpo: &[u8], adjunta: Option<&Manija>) -> R<(Respuesta, Vec<u8>)> {
        let mut bytes = Vec::with_capacity(size_of::<Peticion>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(p));
        bytes.extend_from_slice(cuerpo);
        let adjuntas: Vec<Adjunto<'_>> = adjunta.into_iter().map(Adjunto::igual).collect();
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mut m = self.canal.llamar_con_capacidad(&bytes, &adjuntas, MAX_TEXTO + 1024, 4, plazo)?;
        let r = leer::<Respuesta>(&m.datos)?;
        let resto = m.datos.split_off(size_of::<Respuesta>());
        if r.estado != 0 {
            let error = nv::interfaz::resultado(i64::from(r.estado)).err().unwrap_or(Error::FormatoInvalido);
            return Err(FalloRespaldo { error, texto: String::from_utf8_lossy(&resto).into_owned() });
        }
        Ok((r, resto))
    }

    fn agregar(&self, p: Peticion, canal: Option<&Canal>) -> R<u32> {
        let (r, _) = self.llamar(&p, &[], canal.map(|c| &**c))?;
        Ok(r.valor as u32)
    }

    /// Agrega memoria comprimida (`limite_bytes` 0 = el de la política).
    pub fn agregar_comprimida(&self, limite_bytes: u64, prioridad: u32) -> R<u32> {
        let p = Peticion { operacion: operacion::AGREGAR_COMPRIMIDA, a: limite_bytes, prioridad, ..Peticion::default() };
        self.agregar(p, None)
    }

    /// Agrega un aparato hecho de `mib` MiB de la memoria del servicio.
    pub fn agregar_memoria(&self, mib: u64, prioridad: u32) -> R<u32> {
        let p = Peticion { operacion: operacion::AGREGAR_MEMORIA, a: mib, prioridad, ..Peticion::default() };
        self.agregar(p, None)
    }

    /// Agrega un disco, una partición o un rango suyo. `conexion` es un canal
    /// propio con el servicio `disco` (`disco::Cliente::conectar_canal(false)`).
    pub fn agregar_disco(
        &self,
        conexion: &Canal,
        disco: u32,
        particion: Option<u32>,
        rango: Rango,
        prioridad: u32,
        opciones: u32,
    ) -> R<u32> {
        let p = Peticion {
            operacion: operacion::AGREGAR_DISCO,
            a: u64::from(disco),
            b: particion.map_or(u64::MAX, u64::from),
            c: rango.desde,
            d: rango.cantidad,
            prioridad,
            opciones,
            id: 0,
        };
        self.agregar(p, Some(conexion))
    }

    /// Agrega un rango de una memoria USB. `conexion` es un canal propio con el
    /// servicio `usb` (`usb::Cliente::conectar_canal`).
    pub fn agregar_usb(&self, conexion: &Canal, id: u32, tamano_bloque: u32, rango: Rango, prioridad: u32, opciones: u32) -> R<u32> {
        let p = Peticion {
            operacion: operacion::AGREGAR_USB,
            a: u64::from(id),
            b: u64::from(tamano_bloque),
            c: rango.desde,
            d: rango.cantidad,
            prioridad,
            opciones,
            id: 0,
        };
        self.agregar(p, Some(conexion))
    }

    /// Quita un almacén: vuelve cuando todo lo que tenía está de nuevo en
    /// memoria (o en otro aparato). Devuelve las páginas que no se pudieron traer.
    pub fn quitar(&self, id: u32) -> R<u64> {
        let p = Peticion { operacion: operacion::QUITAR, id, ..Peticion::default() };
        Ok(self.llamar(&p, &[], None)?.0.valor)
    }

    pub fn politica(&self) -> R<Politica> {
        let p = Peticion { operacion: operacion::POLITICA, ..Peticion::default() };
        Ok(leer::<Politica>(&self.llamar(&p, &[], None)?.1)?)
    }

    pub fn fijar_politica(&self, politica: &Politica) -> R<()> {
        let p = Peticion { operacion: operacion::FIJAR_POLITICA, ..Peticion::default() };
        self.llamar(&p, bytes_de(politica), None)?;
        Ok(())
    }

    pub fn almacenes(&self) -> R<Vec<InfoAlmacen>> {
        let p = Peticion { operacion: operacion::ALMACENES, ..Peticion::default() };
        let (r, cuerpo) = self.llamar(&p, &[], None)?;
        let mut v = Vec::new();
        for k in 0..r.cantidad as usize {
            v.push(leer::<InfoAlmacen>(cuerpo.get(k * size_of::<InfoAlmacen>()..).ok_or(Error::FormatoInvalido)?)?);
        }
        Ok(v)
    }

    /// Las páginas de `proceso` no van nunca a un respaldo (los procesos del
    /// camino al disco se excluyen así al lanzarlos), y nunca se le termina.
    pub fn excluir(&self, proceso: &Proceso, excluir: bool) -> R<()> {
        let p = Peticion {
            operacion: operacion::EXCLUIR,
            opciones: if excluir { opciones::EXCLUIR } else { 0 },
            ..Peticion::default()
        };
        self.llamar(&p, &[], Some(proceso))?;
        Ok(())
    }

    fn expulsar(&self, objetivo: Option<&Manija>, paginas: u64) -> R<u64> {
        let p = Peticion { operacion: operacion::EXPULSAR, a: paginas, ..Peticion::default() };
        Ok(self.llamar(&p, &[], objetivo)?.0.valor)
    }

    pub fn expulsar_proceso(&self, proceso: &Proceso, paginas: u64) -> R<u64> {
        self.expulsar(Some(proceso), paginas)
    }

    pub fn expulsar_grupo(&self, grupo: &Grupo, paginas: u64) -> R<u64> {
        self.expulsar(Some(grupo), paginas)
    }

    pub fn expulsar_todos(&self, paginas: u64) -> R<u64> {
        self.expulsar(None, paginas)
    }

    /// Declara un proceso o un grupo entre los que se pueden terminar si la
    /// memoria es crítica (o que nunca, con `excluido`).
    pub fn vigilar(&self, objetivo: &Manija, nombre: &str, excluido: bool) -> R<u32> {
        let p = Peticion {
            operacion: operacion::VIGILAR,
            opciones: if excluido { opciones::EXCLUIR } else { 0 },
            ..Peticion::default()
        };
        Ok(self.llamar(&p, nombre.as_bytes(), Some(objetivo))?.0.valor as u32)
    }

    pub fn dejar_de_vigilar(&self, numero: u32) -> R<()> {
        let p = Peticion { operacion: operacion::DEJAR_DE_VIGILAR, id: numero, ..Peticion::default() };
        self.llamar(&p, &[], None)?;
        Ok(())
    }

    /// Cuando `grupo` pasa de `bytes` residentes, se expulsa lo que sobra.
    pub fn limite_grupo(&self, grupo: &Grupo, bytes: u64) -> R<()> {
        let p = Peticion { operacion: operacion::LIMITE_GRUPO, a: bytes, ..Peticion::default() };
        self.llamar(&p, &[], Some(grupo))?;
        Ok(())
    }

    pub fn decisiones(&self) -> R<String> {
        let p = Peticion { operacion: operacion::DECISIONES, ..Peticion::default() };
        Ok(String::from_utf8_lossy(&self.llamar(&p, &[], None)?.1).into_owned())
    }

    pub fn descargar(&self, id: u32, paginas: u64) -> R<u64> {
        let p = Peticion { operacion: operacion::DESCARGAR, id, a: paginas, ..Peticion::default() };
        Ok(self.llamar(&p, &[], None)?.0.valor)
    }

    pub fn provocar_fallo(&self, id: u32, primera_palabra: u64) -> R<()> {
        let p = Peticion { operacion: operacion::PROVOCAR_FALLO, id, a: primera_palabra, ..Peticion::default() };
        self.llamar(&p, &[], None)?;
        Ok(())
    }

    /// Abre otra conexión y devuelve su extremo.
    pub fn conectar_canal(&self) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        let p = Peticion { operacion: operacion::CONECTAR, ..Peticion::default() };
        self.llamar(&p, &[], Some(&suyo))?;
        Ok(nuestro)
    }

    /// Un canal por el que llegan los avisos del servicio, en texto.
    pub fn suscribir(&self) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        let p = Peticion { operacion: operacion::SUSCRIBIR, ..Peticion::default() };
        self.llamar(&p, &[], Some(&suyo))?;
        Ok(nuestro)
    }

    pub fn energia(&self) -> R<nv::energia::InformeEnergia> {
        let p = Peticion { operacion: operacion::ENERGIA, ..Peticion::default() };
        let (_, cuerpo) = self.llamar(&p, &[], None)?;
        Ok(nv::energia::InformeEnergia::desde_bytes(&cuerpo).ok_or(Error::FormatoInvalido)?)
    }
}
