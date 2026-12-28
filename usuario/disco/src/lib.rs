//! Disco: el protocolo del servicio `disco` y el cliente que lo habla.
//!
//! El servicio (`manejador::servir`, que corre `main.rs` o el `anfitrion`) toma
//! del `administrador` los aparatos a los que el catálogo les da un módulo de la
//! familia `almacenamiento`, los pone en marcha, lee la tabla GPT de cada disco y
//! atiende por un canal. Esta parte la comparten el servicio y sus clientes.
//! Declaración: `docs/declaraciones/disco.md`.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar` (la biblioteca pone el
//! identificador de transacción). Cada petición empieza con `Peticion`; cada
//! respuesta con `Respuesta` (`estado` = 0 o `-(Error)`).
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `LISTAR` | — | `cantidad` × `InfoDisco` |
//! | `IDENTIFICAR` | `disco` | `InfoDisco` y los 512 bytes de IDENTIFY DEVICE (en ceros si no es ATA) |
//! | `PARTICIONES` | `disco` | `InfoGpt` y `cantidad` × `InfoParticion` (se vuelve a leer la tabla) |
//! | `LEER` | `disco`, `particion`, `lba`, `largo` | los `largo` bytes |
//! | `ESCRIBIR` | `disco`, `particion`, `lba`, los bytes tras la cabecera; `opciones::FUA` | `valor` = bytes escritos |
//! | `VACIAR` | `disco` | — |
//! | `CONECTAR` | una manija de canal; `opciones::SOLO_LECTURA` | — ; ese canal queda como otra conexión |
//! | `LEER_MEMORIA` | `disco`, `particion`, `lba`, `largo`, `desplazamiento` y una manija de memoria | `valor` = bytes leídos |
//! | `ESCRIBIR_MEMORIA` | ídem; `opciones::FUA` | `valor` = bytes escritos |
//! | `ERRORES` | `disco` | texto con los últimos errores del disco |
//! | `ENERGIA` | — | `InformeEnergia` |
//! | `DETALLE` | `disco` | la `InfoUnidad` (`mensajes::poner_unidad`) |
//! | `SALUD` | `disco` | la `Salud` (`mensajes::poner_salud`) |
//! | `DESCARTAR` | `disco`, `particion` y rangos `RangoSectores` | — |
//! | `CEROS` | `disco`, `particion` y un `RangoSectores` | — |
//! | `CRUDA` | `disco`, `largo` = plazo en ms o 0; la `Cruda`, y los bytes que van al aparato o tantos ceros como se quieran recibir | `valor` = bytes movidos; la `RespuestaCruda` y los bytes recibidos |
//! | `CRUDA` con memoria | además `lba` = bytes de datos, `desplazamiento`, y la memoria adjunta; la `Cruda` sola | igual, sin bytes: quedan en la memoria |
//! | `MEDIO` | `disco`; `particion` = `medio::*` | — |
//! | `AHORRAR` | `disco`; `particion` = `ahorro::*` | — |
//! | `REINICIAR` | `disco` | — ; reinicia la unidad |
//! | `BUSCAR` | — | — ; cada controlador busca unidades nuevas |
//! | `SUSCRIBIR` | una manija de canal | — ; por ese canal llega un `EventoDisco` por cambio |
//!
//! `lba` cuenta sectores lógicos del disco, o de la partición si `particion`
//! no es `SIN_PARTICION` (el servicio comprueba que el pedido cabe en ella).
//! `largo` es un múltiplo del tamaño de sector. `LEER`, `ESCRIBIR` mueven a
//! lo más `MAX_BYTES_DATOS` por mensaje; `LEER_MEMORIA` y `ESCRIBIR_MEMORIA`
//! mueven cualquier largo directamente entre el disco y la memoria del
//! cliente (el desplazamiento y el largo en múltiplos de página).
//!
//! Una conexión `SOLO_LECTURA` (la que derivan `Cliente::conectar` con ese
//! indicador) rechaza con `SinDerechos`, sin tocar el disco, `ESCRIBIR`,
//! `ESCRIBIR_MEMORIA`, `VACIAR`, `DESCARTAR`, `CEROS`, `CRUDA`, `MEDIO`,
//! `AHORRAR` y `REINICIAR`; y solo puede derivar conexiones de solo lectura.
//!
//! El número de un disco no cambia ni se vuelve a usar mientras viva el
//! servicio: el mismo disco desenchufado y vuelto a poner es otro.
//!
//! `Cliente::bloques` da un `AparatoBloques` (`comun::bloques`) sobre un disco
//! o una partición, para montar un sistema de archivos encima.

#![no_std]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `disco::…` (los usaba
// `main.rs`, que es otro crate).
extern crate self as disco;

pub use ::ata;
pub mod gpt;

mod a_medias;
mod concesion;
mod fijacion;
mod manejador;
mod mensajes;
mod motor;
mod ofrecidos;
mod servicio;
mod unidades;

/// Los tipos de la familia que cruzan tal cual por el protocolo.
pub use controlador::familias::almacenamiento::{
    Ahorro, Cruda, InfoUnidad, Medio, ProtocoloAta, RegistrosAta, RespuestaCruda, Salud, Sentido, TipoUnidad, Transporte, estado as estado_unidad,
    sabe,
};
pub use manejador::servir;
pub use unidades::Unidad;

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::mem::size_of;

use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use nv::canal::Adjunto;
use nv::{Canal, Error, Memoria};

pub use administrador::{Plano, bytes_de, fijar_texto, leer, texto};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "disco";
/// Nombre del canal por el que el servicio le habla al `administrador`
/// (`papel::CANAL` de su mensaje inicial).
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
/// Nombre del canal con el catálogo de controladores.
pub const NOMBRE_CANAL_CATALOGO: &str = "catalogo";
/// El recurso con que se le conceden sus puertos fijos a un IDE en modo
/// compatible.
pub const RECURSO_PUERTOS: &str = "puertos-disco";
/// El que le concede las interrupciones 14 y 15.
pub const RECURSO_INTERRUPCIONES: &str = "interrupciones-disco";
/// Solo para leer al arrancar a qué líneas van esas dos; se cierra enseguida.
pub const RECURSO_ACPI: &str = "acpi-disco";
/// Los recursos que pide el servicio (`papel::RECURSO`).
pub const RECURSOS: [(nv::interfaz::TipoRecurso, &str); 3] = [
    (nv::interfaz::TipoRecurso::PuertosEs, RECURSO_PUERTOS),
    (nv::interfaz::TipoRecurso::Interrupciones, RECURSO_INTERRUPCIONES),
    (nv::interfaz::TipoRecurso::Acpi, RECURSO_ACPI),
];

/// Operaciones.
pub mod operacion {
    pub const LISTAR: u32 = 1;
    pub const IDENTIFICAR: u32 = 2;
    pub const PARTICIONES: u32 = 3;
    pub const LEER: u32 = 4;
    pub const ESCRIBIR: u32 = 5;
    pub const VACIAR: u32 = 6;
    pub const CONECTAR: u32 = 7;
    pub const LEER_MEMORIA: u32 = 8;
    pub const ESCRIBIR_MEMORIA: u32 = 9;
    pub const ERRORES: u32 = 10;
    /// Si el servicio oye los eventos de energía y lo que ha hecho con ellos
    /// (`biblioteca::energia::InformeEnergia`, 40 bytes tras la `Respuesta`).
    pub const ENERGIA: u32 = 11;
    pub const DETALLE: u32 = 12;
    pub const SALUD: u32 = 13;
    pub const DESCARTAR: u32 = 14;
    pub const CEROS: u32 = 15;
    pub const CRUDA: u32 = 16;
    pub const MEDIO: u32 = 17;
    pub const AHORRAR: u32 = 18;
    pub const SUSCRIBIR: u32 = 19;
    pub const REINICIAR: u32 = 20;
    pub const BUSCAR: u32 = 21;
}

/// `MEDIO`: qué hacer.
pub mod medio {
    pub const EXPULSAR: u32 = 1;
    pub const CARGAR: u32 = 2;
    pub const BLOQUEAR: u32 = 3;
    pub const PERMITIR: u32 = 4;
}

/// `AHORRAR`: cuánto (`Ahorro`).
pub mod ahorro {
    pub const COMO_ESTABA: u32 = 0;
    pub const NINGUNO: u32 = 1;
    pub const MEDIO: u32 = 2;
    pub const MAXIMO: u32 = 3;
    pub const DORMIR_YA: u32 = 4;
}

/// `EventoDisco::evento`.
pub mod evento_disco {
    pub const NUEVO: u32 = 1;
    /// Pudo cambiar su medio, su tamaño o su estado.
    pub const CAMBIO: u32 = 2;
    pub const RETIRADO: u32 = 3;
}

/// Bits de `Peticion::opciones`.
pub mod opciones {
    /// `CONECTAR`: la nueva conexión no puede escribir ni vaciar.
    pub const SOLO_LECTURA: u32 = 1 << 0;
    /// `ESCRIBIR`, `ESCRIBIR_MEMORIA`: no vuelve hasta que lo escrito está en
    /// el medio (FUA).
    pub const FUA: u32 = 1 << 1;
    /// `CONECTAR`: la conexión solo ve y usa la unidad `disco`. La segunda manija,
    /// si viene, es un canal: cuando se cierre su otro extremo, la conexión deja
    /// de servir.
    pub const UNA_UNIDAD: u32 = 1 << 2;
    /// `CONECTAR` con `SOLO_LECTURA`: puede además expulsar, cargar y bloquear.
    pub const MOVER_MEDIO: u32 = 1 << 3;
    /// `CONECTAR` con ese canal: al cerrarse, lo que la conexión tenga empezado en
    /// la unidad (grabar, borrar, leer una cinta) termina; nada nuevo empieza.
    pub const TERMINAR: u32 = 1 << 4;
}

/// `Peticion::particion` cuando el pedido es sobre el disco entero.
pub const SIN_PARTICION: u32 = u32::MAX;

/// Bytes de datos como mucho en un mensaje de `LEER` o `ESCRIBIR`. Divide a
/// 512 y a 4096, así que es un número entero de sectores de cualquier disco.
pub const MAX_BYTES_DATOS: usize = 32 * 1024;

/// Bytes de datos como mucho en una `CRUDA` por memoria.
pub const MAX_BYTES_CRUDA: u32 = 4 << 20;

/// Tipos de aparato (`InfoDisco::tipo`).
pub mod tipo_disco {
    /// Un disco de sectores, sea ATA, NVMe, SCSI o USB (`Cliente::detalle` dice
    /// cuál).
    pub const ATA: u32 = 1;
    /// Lectora óptica: se leen sus sectores.
    pub const ATAPI: u32 = 2;
    /// Cinta, caja de discos u otra cosa: solo órdenes crudas.
    pub const OTRO: u32 = 3;
}

/// Bits de `InfoDisco::banderas`.
pub mod bandera {
    pub const NCQ: u32 = 1 << 0;
    pub const TRIM: u32 = 1 << 1;
    pub const LBA48: u32 = 1 << 2;
    pub const NO_ROTATORIO: u32 = 1 << 3;
    pub const CACHE_ESCRITURA: u32 = 1 << 4;
    pub const CACHE_LECTURA: u32 = 1 << 5;
    pub const VACIAR_EXT: u32 = 1 << 6;
    pub const SEGURIDAD_BLOQUEADA: u32 = 1 << 7;
    pub const RECORTE_DA_CEROS: u32 = 1 << 8;
    pub const RECORTE_DETERMINADO: u32 = 1 << 9;
    /// No está en condiciones de recibir órdenes (falló su recuperación); se
    /// vuelve a intentar con el próximo pedido.
    pub const CAIDO: u32 = 1 << 10;
    /// Las órdenes van con cola NCQ (si no, DMA EXT de a una).
    pub const USA_NCQ: u32 = 1 << 11;
    /// Protegido contra escritura.
    pub const SOLO_LECTURA: u32 = 1 << 12;
    /// Removible sin medio puesto.
    pub const SIN_MEDIO: u32 = 1 << 13;
}

/// Cómo llegan las interrupciones del controlador (`InfoDisco::interrupcion`).
pub mod interrupcion {
    /// Ninguna: el servicio sondea los registros.
    pub const SONDEO: u32 = 0;
    pub const LINEA: u32 = 1;
    pub const MSI: u32 = 2;
    pub const MSIX: u32 = 3;
}

/// Estado de la tabla GPT (`InfoGpt::estado`).
pub mod estado_gpt {
    /// No hay GPT (disco sin tabla, o con MBR).
    pub const SIN_GPT: u32 = 0;
    /// La cabecera primaria y su tabla son válidas.
    pub const VALIDA: u32 = 1;
    /// La primaria no sirve; se usó la de respaldo.
    pub const SOLO_RESPALDO: u32 = 2;
    /// Hay firma de GPT pero ninguna de las dos copias pasa la comprobación.
    pub const INVALIDA: u32 = 3;
}

/// Cabecera de una petición.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Peticion {
    pub operacion: u32,
    /// Número de disco (`InfoDisco::indice`).
    pub disco: u32,
    /// Índice de la entrada en la tabla GPT (`InfoParticion::indice`) o
    /// `SIN_PARTICION`.
    pub particion: u32,
    /// `opciones::*`.
    pub opciones: u32,
    /// Primer sector lógico (del disco o de la partición).
    pub lba: u64,
    /// Bytes que se piden.
    pub largo: u32,
    pub _relleno: u32,
    /// `LEER_MEMORIA`, `ESCRIBIR_MEMORIA`: desplazamiento en la memoria.
    pub desplazamiento: u64,
}

/// Cabecera de una respuesta.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Respuesta {
    /// 0 bien; `-(Error as i32)` si no.
    pub estado: i32,
    /// Entradas en total (`LISTAR`, `PARTICIONES`).
    pub total: u32,
    /// Entradas en esta respuesta.
    pub cantidad: u32,
    pub _relleno: u32,
    /// Bytes movidos (`LEER`, `ESCRIBIR` y sus variantes de memoria).
    pub valor: u64,
}

/// Un disco que el servicio encontró.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoDisco {
    /// Sectores lógicos.
    pub sectores: u64,
    /// Órdenes terminadas bien.
    pub comandos: u64,
    /// Órdenes que fallaron.
    pub errores: u64,
    /// Recuperaciones del puerto (COMRESET) hechas.
    pub recuperaciones: u64,
    pub sectores_leidos: u64,
    pub sectores_escritos: u64,
    /// Número de disco (el que se usa en las peticiones).
    pub indice: u32,
    /// Dirección PCI del controlador (como `InfoAparato::direccion`).
    pub controlador: u32,
    /// Puerto del controlador.
    pub puerto: u32,
    /// `tipo_disco::*`.
    pub tipo: u32,
    /// Bytes de un sector lógico.
    pub tamano_sector: u32,
    /// Bytes de un sector físico.
    pub tamano_fisico: u32,
    /// Sectores lógicos de desfase del primer sector físico alineado.
    pub alineacion: u32,
    /// Órdenes que puede tener en vuelo.
    pub profundidad: u32,
    /// `bandera::*`.
    pub banderas: u32,
    /// Velocidad del enlace en Mb/s (1500, 3000, 6000); 0 si no se sabe.
    pub velocidad: u32,
    /// Revoluciones por minuto (1 = no rotatorio; 0 = no lo dice).
    pub rotacion: u32,
    /// Versión mayor de ATA que declara.
    pub version_ata: u32,
    /// `interrupcion::*`.
    pub interrupcion: u32,
    pub modelo: [u8; 40],
    pub serie: [u8; 20],
    pub firmware: [u8; 8],
}

impl InfoDisco {
    pub fn modelo(&self) -> &str {
        texto(&self.modelo)
    }

    pub fn serie(&self) -> &str {
        texto(&self.serie)
    }

    pub fn firmware(&self) -> &str {
        texto(&self.firmware)
    }

    /// Bytes de capacidad.
    pub fn bytes(&self) -> u64 {
        self.sectores.saturating_mul(u64::from(self.tamano_sector))
    }

    pub fn tiene(&self, bandera: u32) -> bool {
        self.banderas & bandera != 0
    }
}

/// Lo que se sabe de la tabla GPT de un disco.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoGpt {
    pub primer_usable: u64,
    pub ultimo_usable: u64,
    /// Sector de la cabecera que se usó.
    pub lba_cabecera: u64,
    /// Sector de la otra copia, según la cabecera.
    pub lba_respaldo: u64,
    /// `estado_gpt::*`.
    pub estado: u32,
    /// Entradas que caben en la tabla.
    pub entradas: u32,
    /// Bytes de cada entrada.
    pub tamano_entrada: u32,
    /// Particiones en uso.
    pub cantidad: u32,
    /// MBR: 0 ninguno, 1 protector de GPT, 2 con particiones propias.
    pub mbr: u32,
    /// Bit 0: la copia de respaldo también es válida.
    pub banderas: u32,
    pub disco_guid: [u8; 16],
}

/// Una partición de la tabla GPT.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoParticion {
    pub primer_lba: u64,
    pub ultimo_lba: u64,
    pub atributos: u64,
    /// Posición en la tabla (el que se usa en `Peticion::particion`).
    pub indice: u32,
    pub _relleno: u32,
    /// GUID de tipo, en el orden de bytes del disco.
    pub tipo: [u8; 16],
    /// GUID único de la partición.
    pub unica: [u8; 16],
    /// Nombre (UTF-8).
    pub nombre: [u8; 72],
}

impl InfoParticion {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    /// Sectores lógicos de la partición.
    pub fn sectores(&self) -> u64 {
        self.ultimo_lba.saturating_sub(self.primer_lba).saturating_add(1)
    }
}

/// Sectores lógicos del disco o de la partición (`DESCARTAR`, `CEROS`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangoSectores {
    pub lba: u64,
    pub sectores: u64,
}

/// Un aviso a quien se suscribió.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct EventoDisco {
    /// `evento_disco::*`.
    pub evento: u32,
    pub disco: u32,
}

macro_rules! en_ceros {
    ($($t:ty),*) => {$(
        impl Default for $t {
            fn default() -> $t {
                // SEGURIDAD: el tipo es `repr(C)` y solo tiene enteros y
                // arreglos de enteros; todo en ceros es un valor válido.
                unsafe { core::mem::zeroed() }
            }
        }
        // SEGURIDAD: `repr(C)`, solo enteros, sin relleno implícito (los
        // campos `_relleno` lo declaran y el tamaño se comprueba abajo).
        unsafe impl Plano for $t {}
    )*};
}

en_ceros!(Peticion, Respuesta, InfoDisco, InfoGpt, InfoParticion, RangoSectores, EventoDisco);

const _: () = {
    assert!(size_of::<Peticion>() == 40);
    assert!(size_of::<Respuesta>() == 24);
    assert!(size_of::<InfoDisco>() == 168);
    assert!(size_of::<InfoGpt>() == 72);
    assert!(size_of::<InfoParticion>() == 136);
    assert!(size_of::<RangoSectores>() == 16);
    assert!(size_of::<EventoDisco>() == 8);
};

// --- Cliente ----------------------------------------------------------------------------

/// A qué se apunta un pedido: un disco entero o una partición suya.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Objetivo {
    pub disco: u32,
    /// Índice de la entrada de la GPT, o `None` para el disco entero.
    pub particion: Option<u32>,
}

impl Objetivo {
    /// El disco entero.
    pub const fn disco(disco: u32) -> Objetivo {
        Objetivo { disco, particion: None }
    }

    /// Una partición del disco (índice de su entrada en la GPT).
    pub const fn particion(disco: u32, particion: u32) -> Objetivo {
        Objetivo { disco, particion: Some(particion) }
    }

    fn peticion(&self, operacion: u32) -> Peticion {
        Peticion {
            operacion,
            disco: self.disco,
            particion: self.particion.unwrap_or(SIN_PARTICION),
            ..Peticion::default()
        }
    }
}

/// Una conexión con el servicio.
///
/// # Escribir
/// `escribir` y `escribir_memoria` escriben de verdad en el disco: el
/// servicio solo comprueba que el pedido cabe en el disco o, si se nombró una
/// partición, dentro de ella, y que la conexión no es de solo lectura. Quien
/// escribe una imagen (por ejemplo la de hibernación) lo hace sobre su propia
/// partición (`Objetivo::particion`), con `FUA` en la última escritura o con
/// `vaciar` al final, y vuelve a leer lo escrito para comprobarlo.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: nv::tiempo::Duracion,
    solo_lectura: bool,
    /// Bytes de sector de cada disco ya consultado.
    sectores: RefCell<Vec<(u32, u32)>>,
}

fn estado_a_resultado(estado: i32) -> Result<(), Error> {
    if estado == 0 {
        return Ok(());
    }
    match nv::interfaz::resultado(i64::from(estado)) {
        Ok(_) => Err(Error::FormatoInvalido),
        Err(e) => Err(e),
    }
}

impl Cliente {
    /// Cliente sobre el canal que el servicio dio como suyo (con todos los
    /// derechos).
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente {
            canal,
            espera: nv::tiempo::Duracion::desde_s(30),
            solo_lectura: false,
            sectores: RefCell::new(Vec::new()),
        }
    }

    /// Cliente sobre un canal que el servicio trató como de solo lectura
    /// (`conectar_canal(true)`).
    pub fn nuevo_solo_lectura(canal: Canal) -> Cliente {
        Cliente { solo_lectura: true, ..Cliente::nuevo(canal) }
    }

    /// Si esta conexión no puede escribir.
    pub fn es_solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn llamar(
        &self,
        peticion: &Peticion,
        datos: &[u8],
        adjunta: Option<&nv::Manija>,
        capacidad: usize,
    ) -> Result<(Respuesta, nv::canal::Mensaje), Error> {
        self.llamar_en(self.espera, peticion, datos, adjunta, capacidad)
    }

    fn llamar_en(
        &self,
        espera: nv::tiempo::Duracion,
        peticion: &Peticion,
        datos: &[u8],
        adjunta: Option<&nv::Manija>,
        capacidad: usize,
    ) -> Result<(Respuesta, nv::canal::Mensaje), Error> {
        let mut bytes = Vec::with_capacity(size_of::<Peticion>() + datos.len());
        bytes.extend_from_slice(bytes_de(peticion));
        bytes.extend_from_slice(datos);
        let plazo = nv::tiempo::plazo_en(espera);
        let mensaje = match adjunta {
            Some(m) => self.canal.llamar_con_capacidad(&bytes, &[Adjunto::igual(m)], capacidad, 4, plazo)?,
            None => self.canal.llamar_con_capacidad(&bytes, &[], capacidad, 4, plazo)?,
        };
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        estado_a_resultado(respuesta.estado)?;
        Ok((respuesta, mensaje))
    }

    /// Todos los discos que encontró el servicio.
    pub fn listar(&self) -> Result<Vec<InfoDisco>, Error> {
        let peticion = Peticion { operacion: operacion::LISTAR, ..Peticion::default() };
        let (respuesta, mensaje) = self.llamar(&peticion, &[], None, 16 * 1024)?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        let mut lista = Vec::new();
        for k in 0..respuesta.cantidad as usize {
            let desde = k * size_of::<InfoDisco>();
            lista.push(leer::<InfoDisco>(cuerpo.get(desde..).ok_or(Error::FormatoInvalido)?)?);
        }
        let mut cache = self.sectores.borrow_mut();
        cache.clear();
        cache.extend(lista.iter().map(|d| (d.indice, d.tamano_sector)));
        Ok(lista)
    }

    /// Un disco con todo lo que dice y los 512 bytes de su IDENTIFY DEVICE (en
    /// ceros si no habla ATA).
    pub fn identificar(&self, disco: u32) -> Result<(InfoDisco, [u8; ata::LARGO_IDENTIFICAR]), Error> {
        let peticion = Peticion { operacion: operacion::IDENTIFICAR, disco, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, &[], None, 16 * 1024)?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        let info = leer::<InfoDisco>(cuerpo)?;
        let crudo = cuerpo
            .get(size_of::<InfoDisco>()..size_of::<InfoDisco>() + ata::LARGO_IDENTIFICAR)
            .ok_or(Error::FormatoInvalido)?;
        let mut datos = [0u8; ata::LARGO_IDENTIFICAR];
        datos.copy_from_slice(crudo);
        Ok((info, datos))
    }

    /// La tabla GPT del disco y sus particiones en uso (el servicio la vuelve
    /// a leer del disco).
    pub fn particiones(&self, disco: u32) -> Result<(InfoGpt, Vec<InfoParticion>), Error> {
        let peticion = Peticion { operacion: operacion::PARTICIONES, disco, ..Peticion::default() };
        let (respuesta, mensaje) = self.llamar(&peticion, &[], None, 48 * 1024)?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        let info = leer::<InfoGpt>(cuerpo)?;
        let mut lista = Vec::new();
        for k in 0..respuesta.cantidad as usize {
            let desde = size_of::<InfoGpt>() + k * size_of::<InfoParticion>();
            lista.push(leer::<InfoParticion>(cuerpo.get(desde..).ok_or(Error::FormatoInvalido)?)?);
        }
        Ok((info, lista))
    }

    /// Bytes de un sector lógico del disco.
    pub fn tamano_sector(&self, disco: u32) -> Result<u32, Error> {
        if let Some(&(_, t)) = self.sectores.borrow().iter().find(|(d, _)| *d == disco) {
            return Ok(t);
        }
        self.listar()?
            .iter()
            .find(|d| d.indice == disco)
            .map(|d| d.tamano_sector)
            .ok_or(Error::NoEncontrado)
    }

    /// Lee `destino.len()` bytes (un número entero de sectores) desde `lba`,
    /// en pedazos de `MAX_BYTES_DATOS`.
    pub fn leer(&self, objetivo: Objetivo, lba: u64, destino: &mut [u8]) -> Result<(), Error> {
        let sector = u64::from(self.tamano_sector(objetivo.disco)?);
        if destino.is_empty() || destino.len() as u64 % sector != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let mut hecho = 0usize;
        while hecho < destino.len() {
            let n = (destino.len() - hecho).min(MAX_BYTES_DATOS);
            let peticion = Peticion {
                lba: lba + hecho as u64 / sector,
                largo: n as u32,
                ..objetivo.peticion(operacion::LEER)
            };
            let (_, mensaje) = self.llamar(&peticion, &[], None, size_of::<Respuesta>() + n)?;
            let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
            if cuerpo.len() != n {
                return Err(Error::FormatoInvalido);
            }
            destino[hecho..hecho + n].copy_from_slice(cuerpo);
            hecho += n;
        }
        Ok(())
    }

    /// Escribe `origen` (un número entero de sectores) desde `lba`, en
    /// pedazos de `MAX_BYTES_DATOS`. Con `fua`, cada pedazo vuelve cuando
    /// está en el medio. Ver «Escribir» en `Cliente`.
    pub fn escribir(&self, objetivo: Objetivo, lba: u64, origen: &[u8], fua: bool) -> Result<(), Error> {
        let sector = u64::from(self.tamano_sector(objetivo.disco)?);
        if origen.is_empty() || origen.len() as u64 % sector != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let mut hecho = 0usize;
        while hecho < origen.len() {
            let n = (origen.len() - hecho).min(MAX_BYTES_DATOS);
            let peticion = Peticion {
                lba: lba + hecho as u64 / sector,
                largo: n as u32,
                opciones: if fua { opciones::FUA } else { 0 },
                ..objetivo.peticion(operacion::ESCRIBIR)
            };
            let (respuesta, _) = self.llamar(&peticion, &origen[hecho..hecho + n], None, 1024)?;
            if respuesta.valor != n as u64 {
                return Err(Error::Hardware);
            }
            hecho += n;
        }
        Ok(())
    }

    /// Lleva a su medio permanente todo lo escrito en el disco.
    pub fn vaciar(&self, disco: u32) -> Result<(), Error> {
        let peticion = Peticion { operacion: operacion::VACIAR, disco, ..Peticion::default() };
        self.llamar(&peticion, &[], None, 1024)?;
        Ok(())
    }

    /// Lee `largo` bytes desde `lba` directamente a `memoria` (a partir de
    /// `desplazamiento`): el disco hace DMA sobre las páginas del cliente, sin
    /// pasar por mensajes. `desplazamiento` debe ser múltiplo de página y
    /// `largo` un número entero de sectores. La manija de `memoria` debe
    /// tener derechos de leer y escribir.
    pub fn leer_memoria(
        &self,
        objetivo: Objetivo,
        lba: u64,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u32,
    ) -> Result<(), Error> {
        let peticion = Peticion { lba, largo, desplazamiento, ..objetivo.peticion(operacion::LEER_MEMORIA) };
        let (respuesta, _) = self.llamar(&peticion, &[], Some(memoria), 1024)?;
        if respuesta.valor != u64::from(largo) {
            return Err(Error::Hardware);
        }
        Ok(())
    }

    /// Escribe `largo` bytes de `memoria` (a partir de `desplazamiento`) desde
    /// `lba`, con DMA directo desde las páginas del cliente. Mismas reglas que
    /// `leer_memoria`; con `fua`, vuelve cuando está en el medio. Ver
    /// «Escribir» en `Cliente`.
    pub fn escribir_memoria(
        &self,
        objetivo: Objetivo,
        lba: u64,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u32,
        fua: bool,
    ) -> Result<(), Error> {
        let peticion = Peticion {
            lba,
            largo,
            desplazamiento,
            opciones: if fua { opciones::FUA } else { 0 },
            ..objetivo.peticion(operacion::ESCRIBIR_MEMORIA)
        };
        let (respuesta, _) = self.llamar(&peticion, &[], Some(memoria), 1024)?;
        if respuesta.valor != u64::from(largo) {
            return Err(Error::Hardware);
        }
        Ok(())
    }

    /// Si el servicio oye los eventos de energía (`suscrito`) y cuántas veces
    /// los recibió y volvió a tomar sus controladores.
    pub fn energia(&self) -> Result<nv::energia::InformeEnergia, Error> {
        let peticion = Peticion { operacion: operacion::ENERGIA, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, &[], None, 1024)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        nv::energia::InformeEnergia::desde_bytes(cuerpo).ok_or(Error::FormatoInvalido)
    }

    /// Los últimos errores del disco, un renglón cada uno (vacío si no hubo).
    pub fn errores(&self, disco: u32) -> Result<String, Error> {
        let peticion = Peticion { operacion: operacion::ERRORES, disco, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, &[], None, 40 * 1024)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        Ok(String::from_utf8_lossy(cuerpo).into_owned())
    }

    /// Todo lo que se sabe de la unidad, de la clase que sea (sin `limites`).
    pub fn detalle(&self, disco: u32) -> Result<InfoUnidad, Error> {
        let peticion = Peticion { operacion: operacion::DETALLE, disco, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, &[], None, 40 * 1024)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        mensajes::sacar_unidad(&mut mensajes::Lector(cuerpo)).ok_or(Error::FormatoInvalido)
    }

    /// Le pregunta al disco cómo está: veredicto, temperatura, desgaste, horas.
    pub fn salud(&self, disco: u32) -> Result<Salud, Error> {
        let peticion = Peticion { operacion: operacion::SALUD, disco, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, &[], None, 40 * 1024)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        mensajes::sacar_salud(&mut mensajes::Lector(cuerpo)).ok_or(Error::FormatoInvalido)
    }

    fn con_rangos(&self, objetivo: Objetivo, operacion: u32, rangos: &[RangoSectores]) -> Result<(), Error> {
        let mut datos = Vec::with_capacity(size_of_val(rangos));
        for r in rangos {
            datos.extend_from_slice(bytes_de(r));
        }
        self.llamar(&objetivo.peticion(operacion), &datos, None, 1024).map(|_| ())
    }

    /// Le dice al disco que esos sectores ya no se usan. Lo que se lea de ellos
    /// después solo es cero si `detalle` anuncia `sabe::DESCARTE_EN_CEROS`.
    pub fn descartar(&self, objetivo: Objetivo, rangos: &[RangoSectores]) -> Result<(), Error> {
        for tanda in rangos.chunks(MAX_BYTES_DATOS / size_of::<RangoSectores>()) {
            self.con_rangos(objetivo, operacion::DESCARTAR, tanda)?;
        }
        Ok(())
    }

    /// Escribe ceros sin mandarlos (`NoSoportado` si la unidad no sabe).
    pub fn ceros(&self, objetivo: Objetivo, rango: RangoSectores) -> Result<(), Error> {
        self.con_rangos(objetivo, operacion::CEROS, &[rango])
    }

    /// Una orden con el formato del aparato. `datos` lleva los bytes que van o,
    /// si vienen, el tamaño del lugar; como mucho `MAX_BYTES_DATOS`. Puede
    /// borrar el disco: pide una conexión que escriba. Devuelve lo que contestó,
    /// los bytes recibidos y cuántos dice el controlador que se movieron.
    pub fn cruda(&self, disco: u32, orden: &Cruda, datos: &[u8], plazo_ms: u32) -> Result<(RespuestaCruda, Vec<u8>, u64), Error> {
        let mut cuerpo = mensajes::Escritor::default();
        mensajes::poner_cruda(&mut cuerpo, orden);
        cuerpo.bytes(datos);
        let peticion = Peticion { operacion: operacion::CRUDA, disco, largo: plazo_ms, ..Peticion::default() };
        let espera = self.espera.suma_saturada(nv::tiempo::Duracion::desde_ms(u64::from(plazo_ms)));
        let (respuesta, mensaje) = self.llamar_en(espera, &peticion, &cuerpo.0, None, 40 * 1024)?;
        let mut l = mensajes::Lector(mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?);
        let contesto = mensajes::sacar_respuesta(&mut l).ok_or(Error::FormatoInvalido)?;
        let bytes = l.bytes().ok_or(Error::FormatoInvalido)?.to_vec();
        Ok((contesto, bytes, respuesta.valor))
    }

    /// Como `cruda`, con `largo` bytes de datos (hasta `MAX_BYTES_CRUDA`) que van
    /// o llegan al principio de `memoria`, que tiene que poderse leer y escribir.
    pub fn cruda_memoria(&self, disco: u32, orden: &Cruda, memoria: &Memoria, largo: u32, plazo_ms: u32) -> Result<(RespuestaCruda, u64), Error> {
        let mut cuerpo = mensajes::Escritor::default();
        mensajes::poner_cruda(&mut cuerpo, orden);
        let peticion = Peticion { operacion: operacion::CRUDA, disco, largo: plazo_ms, lba: u64::from(largo), ..Peticion::default() };
        let espera = self.espera.suma_saturada(nv::tiempo::Duracion::desde_ms(u64::from(plazo_ms)));
        let (respuesta, mensaje) = self.llamar_en(espera, &peticion, &cuerpo.0, Some(memoria), 1024)?;
        let mut l = mensajes::Lector(mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?);
        Ok((mensajes::sacar_respuesta(&mut l).ok_or(Error::FormatoInvalido)?, respuesta.valor))
    }

    /// Expulsa, carga, bloquea o suelta el medio de una unidad removible.
    pub fn medio(&self, disco: u32, que: Medio) -> Result<(), Error> {
        let cual = match que {
            Medio::Expulsar => medio::EXPULSAR,
            Medio::Cargar => medio::CARGAR,
            Medio::Bloquear(true) => medio::BLOQUEAR,
            Medio::Bloquear(false) => medio::PERMITIR,
        };
        let peticion = Peticion { operacion: operacion::MEDIO, disco, particion: cual, ..Peticion::default() };
        self.llamar(&peticion, &[], None, 1024).map(|_| ())
    }

    /// Cuánta energía ahorra el disco mientras no se usa.
    pub fn ahorrar(&self, disco: u32, cuanto: Ahorro) -> Result<(), Error> {
        let cual = match cuanto {
            Ahorro::ComoEstaba => ahorro::COMO_ESTABA,
            Ahorro::Ninguno => ahorro::NINGUNO,
            Ahorro::Medio => ahorro::MEDIO,
            Ahorro::Maximo => ahorro::MAXIMO,
            Ahorro::DormirYa => ahorro::DORMIR_YA,
        };
        let peticion = Peticion { operacion: operacion::AHORRAR, disco, particion: cual, ..Peticion::default() };
        self.llamar(&peticion, &[], None, 1024).map(|_| ())
    }

    /// Reinicia una unidad que no responde.
    pub fn reiniciar(&self, disco: u32) -> Result<(), Error> {
        self.llamar(&Peticion { operacion: operacion::REINICIAR, disco, ..Peticion::default() }, &[], None, 1024).map(|_| ())
    }

    /// Hace que los controladores busquen unidades en los buses que no avisan.
    /// Vuelve enseguida: lo que aparezca llega a quien se suscribió.
    pub fn buscar(&self) -> Result<(), Error> {
        self.llamar(&Peticion { operacion: operacion::BUSCAR, ..Peticion::default() }, &[], None, 1024).map(|_| ())
    }

    /// Un canal por el que llega un `EventoDisco` cada vez que un disco aparece,
    /// cambia o se va.
    pub fn suscribir(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::SUSCRIBIR, ..Peticion::default() };
        self.llamar(&peticion, &[], Some(&suyo), 1024)?;
        Ok(nuestro)
    }

    /// Abre otra conexión con el servicio y devuelve su otro extremo ya
    /// conectado, para dárselo a otro programa (que lo envuelve con
    /// `Cliente::nuevo` o `Cliente::nuevo_solo_lectura`).
    pub fn conectar_canal(&self, solo_lectura: bool) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion {
            operacion: operacion::CONECTAR,
            opciones: if solo_lectura { opciones::SOLO_LECTURA } else { 0 },
            ..Peticion::default()
        };
        self.llamar(&peticion, &[], Some(&suyo), 1024)?;
        Ok(nuestro)
    }

    /// Una conexión que solo alcanza la unidad `disco`, para dársela a otro
    /// programa: entera, o solo para mirar y mover el medio. Al cerrarse el canal
    /// que vuelve segundo, deja de servir; la entera, cuando acabe lo que tenga a
    /// medias.
    pub fn conectar_unidad(&self, disco: u32, entera: bool) -> Result<(Canal, Canal), Error> {
        let limites = if entera { opciones::TERMINAR } else { opciones::SOLO_LECTURA | opciones::MOVER_MEDIO };
        self.conectar_con(Peticion { operacion: operacion::CONECTAR, disco, opciones: opciones::UNA_UNIDAD | limites, ..Peticion::default() })
    }

    /// Otra conexión, que se puede cortar desde otro hilo: al cerrarse el canal que
    /// vuelve segundo, lo que se esté leyendo por ella se deja y su cliente recibe
    /// `ParCerrado` sin esperar al aparato.
    pub fn conectar_cortable(&self, solo_lectura: bool) -> Result<(Cliente, Canal), Error> {
        let solo_lectura = solo_lectura || self.solo_lectura;
        let opciones = if solo_lectura { opciones::SOLO_LECTURA } else { 0 };
        let (canal, vida) = self.conectar_con(Peticion { operacion: operacion::CONECTAR, opciones, ..Peticion::default() })?;
        Ok((if solo_lectura { Cliente::nuevo_solo_lectura(canal) } else { Cliente::nuevo(canal) }, vida))
    }

    fn conectar_con(&self, peticion: Peticion) -> Result<(Canal, Canal), Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let (vida, testigo) = Canal::crear()?;
        let plazo = nv::tiempo::plazo_en(self.espera);
        let m = self.canal.llamar_con_capacidad(bytes_de(&peticion), &[Adjunto::igual(&suyo), Adjunto::igual(&testigo)], 1024, 4, plazo)?;
        estado_a_resultado(leer::<Respuesta>(&m.datos)?.estado)?;
        Ok((nuestro, vida))
    }

    /// Abre otra conexión con el servicio. Una conexión de solo lectura solo
    /// puede abrir conexiones de solo lectura (`SinDerechos` si no).
    pub fn conectar(&self, solo_lectura: bool) -> Result<Cliente, Error> {
        let canal = self.conectar_canal(solo_lectura)?;
        Ok(if solo_lectura || self.solo_lectura { Cliente::nuevo_solo_lectura(canal) } else { Cliente::nuevo(canal) })
    }

    /// El disco o la partición como aparato de bloques (`comun::bloques`),
    /// por ejemplo para montar un sistema de archivos.
    pub fn bloques(&self, objetivo: Objetivo) -> Result<Bloques<'_>, Error> {
        let info = self
            .listar()?
            .into_iter()
            .find(|d| d.indice == objetivo.disco)
            .ok_or(Error::NoEncontrado)?;
        let cantidad = match objetivo.particion {
            None => info.sectores,
            Some(p) => {
                let (_, lista) = self.particiones(objetivo.disco)?;
                lista.iter().find(|x| x.indice == p).ok_or(Error::NoEncontrado)?.sectores()
            }
        };
        Ok(Bloques { cliente: self, objetivo, tamano: info.tamano_sector as usize, cantidad })
    }
}

/// Un disco o una partición como `AparatoBloques`.
///
/// Los códigos de `ErrorBloques::Aparato` son los números de `Error` del
/// núcleo (`Error as u64`): `Hardware` (22) es un fallo del disco, que el
/// servicio muestra completo en pantalla y en `Cliente::errores`. Una
/// conexión de solo lectura responde `SoloLectura` a `escribir`.
pub struct Bloques<'a> {
    cliente: &'a Cliente,
    objetivo: Objetivo,
    tamano: usize,
    cantidad: u64,
}

fn a_error_bloques(e: Error) -> ErrorBloques {
    match e {
        Error::SinDerechos => ErrorBloques::SoloLectura,
        otro => ErrorBloques::Aparato(otro as u64),
    }
}

impl AparatoBloques for Bloques<'_> {
    fn tamano_bloque(&self) -> usize {
        self.tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.cantidad, bloque, destino.len())?;
        self.cliente.leer(self.objetivo, bloque, destino).map_err(a_error_bloques)
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.cliente.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano, self.cantidad, bloque, origen.len())?;
        self.cliente.escribir(self.objetivo, bloque, origen, false).map_err(a_error_bloques)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.cliente.solo_lectura {
            return Ok(());
        }
        self.cliente.vaciar(self.objetivo.disco).map_err(a_error_bloques)
    }

    fn identidad(&self) -> Option<u64> {
        // El disco y la partición (si es una) de que habla este aparato: dos
        // conexiones al mismo disco dan la misma identidad.
        Some(u64::from(self.objetivo.disco) << 32 | u64::from(self.objetivo.particion.map_or(0, |p| p + 1)))
    }

    fn solo_lectura(&self) -> bool {
        self.cliente.solo_lectura
    }
}
