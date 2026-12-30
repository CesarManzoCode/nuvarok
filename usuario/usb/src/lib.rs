//! USB de modo usuario: el protocolo del servicio `usb` y su cliente.
//!
//! El servicio (`main.rs`) maneja los controladores USB de la máquina, enumera lo que se conecta (también detrás de concentradores),
//! maneja teclados y ratones HID y atiende a sus clientes por canales. Esta
//! parte la comparten el servicio y sus clientes.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar` (la biblioteca pone el
//! identificador de transacción). Cada petición empieza con `Peticion`; cada
//! respuesta con `Respuesta` (`estado` = 0 o `-(Error)`).
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `LISTAR` | `desde` = primera entrada | `total`, `cantidad` y `cantidad` × `EntradaUsb` |
//! | `SUSCRIBIR` | `mascara` de `mascara::*` y una manija de canal (copia) | — ; el servicio escribe un `EventoUsb` por mensaje en ese canal |
//! | `CONECTAR` | una manija de canal (copia) | — ; ese canal queda como otra conexión |
//! | `REGISTRO` | `desde` = número de la primera línea | `total` = número de la línea siguiente, `cantidad` líneas y su texto |
//! | `ALMACENES`, `ALMACEN_LEER`, `ALMACEN_ESCRIBIR`, `ALMACEN_VACIAR` | ver el módulo `almacen` | ver el módulo `almacen` |
//! | `DETALLE` | — | texto: estado, contadores y mensajes de cada manejador que los cuente (hoy `rndis`) |
//! | `LUCES` | `desde` = aparato (0, todos) y `mascara` = LED | — |
//! | `DESCRIPTORES` | `desde` = aparato | `total` bytes de descriptores, `cantidad` = configuración puesta, y su número de serie |
//! | `ENERGIA` | — | 40 bytes de `biblioteca::energia::InformeEnergia` (si el servicio oye los eventos de energía y cuántas veces suspendió, reanudó y volvió a tomar sus controladores) |
//!
//! # Lo que se ve
//! - `LISTAR` da el árbol: primero cada controlador (`tipo_entrada::CONTROLADOR`)
//!   y debajo, con `padre`, los aparatos que cuelgan de él, de un puerto raíz
//!   o de un concentrador.
//! - Un `EventoUsb` de entrada trae una tecla (código USB HID de su página, con
//!   los modificadores vigentes y si se presionó, se soltó o se repite) o un
//!   movimiento del ratón (desplazamientos, rueda, botones). Uno de conexión
//!   trae la entrada del aparato que apareció o desapareció.

#![no_std]
// La interfaz de la capa de clases (enviar, recibir, cancelar, el resumen de
// los descriptores…) existe para las clases que se agreguen después; mientras
// solo está HID, parte de ella no se usa.
#![allow(dead_code)]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `usb::…` (los usaba
// `main.rs`, que es otro crate).
extern crate self as usb;

// `registro` define los macros `error!` y `nota!`: va antes de quien los usa.
#[macro_use]
mod registro;

mod almacen;
mod clases;
mod descriptores;
mod dma;
mod error;
mod manejador;
mod nucleo;
mod xhci;

pub use almacen::{
    Bloques as BloquesUsb, ErrorAlmacen, InfoAlmacen, LARGO_ERROR_ALMACEN, MAX_BYTES_ALMACEN, PeticionAlmacen, estado_almacen,
};
pub use manejador::{servir, usa};

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::interfaz::Instante;
use nv::{Canal, Error};

pub use administrador::{Plano, bytes_de, fijar_texto, leer, texto};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "usb";
/// Nombre del canal que lleva a una conexión con el administrador de aparatos
/// en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
/// Nombre del canal que lleva a una conexión con el servicio `red` en el
/// mensaje inicial (`papel::CANAL`). Es opcional: sin él, las interfaces
/// RNDIS se listan pero no se registran en la red.
pub const NOMBRE_CANAL_RED: &str = "red";

/// Operaciones.
pub mod operacion {
    pub const LISTAR: u32 = 1;
    pub const SUSCRIBIR: u32 = 2;
    pub const CONECTAR: u32 = 3;
    pub const REGISTRO: u32 = 4;
    /// Si el servicio oye los eventos de energía y lo que ha hecho con ellos
    /// (`biblioteca::energia::InformeEnergia`, 40 bytes tras la `Respuesta`).
    pub const ENERGIA: u32 = 5;
    /// Los aparatos de almacenamiento masivo (`almacen`).
    pub const ALMACENES: u32 = 6;
    /// Leer bloques de un aparato de almacenamiento masivo.
    pub const ALMACEN_LEER: u32 = 7;
    /// Escribir bloques en un aparato de almacenamiento masivo.
    pub const ALMACEN_ESCRIBIR: u32 = 8;
    /// Vaciar la memoria intermedia de un aparato de almacenamiento masivo.
    pub const ALMACEN_VACIAR: u32 = 9;
    /// Lo que los manejadores de clase saben de sus aparatos (texto tras la
    /// `Respuesta`; hoy, el de la red del celular).
    pub const DETALLE: u32 = 10;
    /// Fija las luces de los teclados: `Peticion::desde` es el identificador
    /// del aparato (0, todos) y `mascara` los LED (bit 0 Bloq Num, 1 Bloq
    /// Mayús, 2 Bloq Despl, 3 Composición, 4 Kana).
    pub const LUCES: u32 = 11;
    /// Los descriptores del aparato `Peticion::desde` como él los dio: tras la
    /// `Respuesta`, `total` bytes (el del aparato y los de sus configuraciones) y
    /// su número de serie en texto; `cantidad` es la configuración puesta.
    pub const DESCRIPTORES: u32 = 12;
}

/// Qué avisos pide un suscriptor (`Peticion::mascara`).
pub mod mascara {
    /// Teclas y ratón.
    pub const ENTRADA: u32 = 1 << 0;
    /// Conexión y desconexión de aparatos.
    pub const CONEXION: u32 = 1 << 1;
    pub const TODO: u32 = ENTRADA | CONEXION;
}

/// `EventoUsb::tipo`.
pub mod tipo_evento {
    pub const TECLA: u32 = 1;
    pub const RATON: u32 = 2;
    pub const CONEXION: u32 = 3;
    pub const DESCONEXION: u32 = 4;
    /// Se perdieron avisos (la cola del suscriptor se llenó): quien lleve una
    /// copia del árbol debe volver a `LISTAR`.
    pub const RESINCRONIZADO: u32 = 100;
}

/// `EventoUsb::estado` de una tecla.
pub mod estado_tecla {
    pub const SOLTADA: u8 = 0;
    pub const PRESIONADA: u8 = 1;
    /// Repetición automática de una tecla que sigue presionada.
    pub const REPETIDA: u8 = 2;
}

/// Páginas de uso HID de `EventoUsb::pagina`.
pub mod pagina {
    /// Escritorio genérico (teclas de control del sistema).
    pub const ESCRITORIO: u16 = 0x01;
    /// Teclado: el código es el de la tabla de teclado USB HID.
    pub const TECLADO: u16 = 0x07;
    /// Control del consumidor (volumen, reproducción…).
    pub const CONSUMIDOR: u16 = 0x0c;
}

/// Bits de `EventoUsb::modificadores` (los del byte de modificadores del
/// reporte de teclado de arranque).
pub mod modificador {
    pub const CTRL_IZQ: u8 = 1 << 0;
    pub const MAYUS_IZQ: u8 = 1 << 1;
    pub const ALT_IZQ: u8 = 1 << 2;
    pub const META_IZQ: u8 = 1 << 3;
    pub const CTRL_DER: u8 = 1 << 4;
    pub const MAYUS_DER: u8 = 1 << 5;
    pub const ALT_DER: u8 = 1 << 6;
    pub const META_DER: u8 = 1 << 7;
}

/// Bits de `EventoUsb::botones` del ratón (botón 1 = bit 0).
pub mod boton {
    pub const IZQUIERDO: u32 = 1 << 0;
    pub const DERECHO: u32 = 1 << 1;
    pub const MEDIO: u32 = 1 << 2;
    pub const ATRAS: u32 = 1 << 3;
    pub const ADELANTE: u32 = 1 << 4;
}

/// `EntradaUsb::tipo`.
pub mod tipo_entrada {
    /// Un controlador USB.
    pub const CONTROLADOR: u8 = 0;
    /// Un aparato USB.
    pub const APARATO: u8 = 1;
    /// Un concentrador (hub, clase 9).
    pub const CONCENTRADOR: u8 = 2;
}

/// `EntradaUsb::velocidad`: los mismos números que los identificadores de
/// velocidad por omisión de xHCI.
pub mod velocidad {
    pub const DESCONOCIDA: u8 = 0;
    /// 12 Mb/s.
    pub const PLENA: u8 = 1;
    /// 1,5 Mb/s.
    pub const BAJA: u8 = 2;
    /// 480 Mb/s.
    pub const ALTA: u8 = 3;
    /// 5 Gb/s.
    pub const SUPER: u8 = 4;
    /// 10 Gb/s o más.
    pub const SUPER_PLUS: u8 = 5;
}

/// `EntradaUsb::estado`.
pub mod estado_entrada {
    /// Direccionado y con su descriptor leído.
    pub const DIRECCIONADO: u8 = 1 << 0;
    /// Con una configuración puesta (`SET_CONFIGURATION`).
    pub const CONFIGURADO: u8 = 1 << 1;
    /// Algún manejador de clase lo atiende.
    pub const ATENDIDO: u8 = 1 << 2;
    /// El controlador está en marcha (solo en controladores).
    pub const EN_MARCHA: u8 = 1 << 3;
    /// El controlador usa interrupciones MSI o MSI-X (solo en controladores).
    pub const CON_INTERRUPCION: u8 = 1 << 4;
}

/// `EntradaUsb::padre` de un controlador.
pub const SIN_PADRE: u32 = u32::MAX;

/// Entradas de `LISTAR` como mucho por respuesta.
pub const MAX_ENTRADAS_RESPUESTA: usize = 90;
/// Interfaces que resume cada entrada.
pub const MAX_INTERFACES_RESUMEN: usize = 4;
/// Largo de los textos de una entrada.
pub const LARGO_APARATO: usize = 16;
pub const LARGO_PRODUCTO: usize = 32;
pub const LARGO_FABRICANTE: usize = 24;
pub const LARGO_MANEJADOR: usize = 32;

/// Cabecera de una petición.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Peticion {
    pub operacion: u32,
    /// `LISTAR`, `REGISTRO`: primera entrada o línea.
    pub desde: u32,
    /// `SUSCRIBIR`: `mascara::*`.
    pub mascara: u32,
    pub _relleno: u32,
}

/// Cabecera de una respuesta.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    /// 0 bien; `-(Error as i32)` si no.
    pub estado: i32,
    /// `LISTAR`: entradas en total. `REGISTRO`: número de la línea siguiente.
    pub total: u32,
    /// `LISTAR`: entradas en esta respuesta. `REGISTRO`: líneas.
    pub cantidad: u32,
    /// `REGISTRO`: líneas que quedan por leer después de esta respuesta.
    pub restantes: u32,
    /// Generación del árbol: sube con cada conexión o desconexión.
    pub generacion: u64,
}

/// Resumen de una interfaz de un aparato.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ResumenInterfaz {
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    /// 1 si algún manejador la atiende.
    pub atendida: u8,
}

/// Un controlador o un aparato del árbol USB.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EntradaUsb {
    /// Identificador: `0x8000_0000 | controlador` si es un controlador;
    /// `controlador << 8 | ranura` si es un aparato. Vale mientras el aparato
    /// siga conectado.
    pub id: u32,
    /// Identificador de lo que lo sostiene (`SIN_PADRE` en un controlador).
    pub padre: u32,
    pub controlador: u8,
    /// `tipo_entrada::*`.
    pub tipo: u8,
    /// `velocidad::*`.
    pub velocidad: u8,
    /// Profundidad: 0 el controlador, 1 los aparatos de un puerto raíz, 2 los
    /// de un concentrador de ese puerto…
    pub nivel: u8,
    /// Ranura del controlador (0 en un controlador).
    pub ranura: u8,
    /// Puerto raíz por el que cuelga (1…).
    pub puerto_raiz: u8,
    /// Puerto del concentrador (o puerto raíz) al que está conectado.
    pub puerto: u8,
    /// `estado_entrada::*`.
    pub estado: u8,
    /// Ruta por concentradores (un grupo de 4 bits por nivel, el del primer
    /// concentrador abajo).
    pub ruta: u32,
    pub _relleno: u32,
    /// Fabricante (VID); en un controlador, el de su función PCI.
    pub fabricante: u16,
    /// Producto (PID); en un controlador, el de su función PCI.
    pub producto: u16,
    /// Versión de USB (BCD): 0x0200, 0x0300…
    pub bcd_usb: u16,
    /// Versión del aparato (BCD).
    pub bcd_dispositivo: u16,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    pub interfaces: u8,
    pub resumen: [ResumenInterfaz; MAX_INTERFACES_RESUMEN],
    /// Puertos del concentrador (o del controlador).
    pub puertos: u8,
    /// Luces de teclado que tiene (bits en el orden de los LED de HID); 0 si
    /// ninguna, aunque tenga teclas.
    pub luces: u8,
    pub _relleno2: [u8; 2],
    /// Controlador: su nombre en el administrador de aparatos (`usb0`).
    pub aparato: [u8; LARGO_APARATO],
    /// Cadena de producto del aparato, si la tiene.
    pub cadena_producto: [u8; LARGO_PRODUCTO],
    /// Cadena de fabricante del aparato, si la tiene.
    pub cadena_fabricante: [u8; LARGO_FABRICANTE],
    /// Manejadores que lo atienden, separados por espacio (`hid-teclado hub`).
    pub manejador: [u8; LARGO_MANEJADOR],
}

impl EntradaUsb {
    pub fn aparato(&self) -> &str {
        texto(&self.aparato)
    }

    pub fn producto_texto(&self) -> &str {
        texto(&self.cadena_producto)
    }

    pub fn fabricante_texto(&self) -> &str {
        texto(&self.cadena_fabricante)
    }

    pub fn manejador(&self) -> &str {
        texto(&self.manejador)
    }

    pub fn es_controlador(&self) -> bool {
        self.tipo == tipo_entrada::CONTROLADOR
    }
}

/// Lo que contesta `DESCRIPTORES`.
#[derive(Clone, Debug, Default)]
pub struct Descriptores {
    /// El del aparato (18 bytes) y los de cada configuración, seguidos.
    pub bytes: Vec<u8>,
    /// Valor de la configuración puesta; 0 si ninguna.
    pub configuracion: u8,
    pub serie: String,
}

/// Un aviso a los suscriptores: un mensaje por aviso.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventoUsb {
    /// `tipo_evento::*`.
    pub tipo: u32,
    /// Identificador del aparato que lo originó (como `EntradaUsb::id`).
    pub dispositivo: u32,
    /// Instante monotónico (ns) en que el servicio lo recibió.
    pub instante_ns: u64,
    /// Tecla: página de uso (`pagina::*`).
    pub pagina: u16,
    /// Tecla: código de uso HID (en `pagina::TECLADO`, el de la tabla de teclado).
    pub codigo: u16,
    /// Tecla: `estado_tecla::*`.
    pub estado: u8,
    /// Tecla: `modificador::*` vigentes después de este aviso.
    pub modificadores: u8,
    pub _relleno: u16,
    /// Ratón: desplazamiento horizontal (positivo a la derecha).
    pub dx: i32,
    /// Ratón: desplazamiento vertical (positivo hacia abajo).
    pub dy: i32,
    /// Ratón: rueda vertical (positivo hacia arriba).
    pub rueda: i32,
    /// Ratón: rueda horizontal (positivo hacia la derecha).
    pub rueda_h: i32,
    /// Ratón: botones presionados (`boton::*`, botón 1 = bit 0).
    pub botones: u32,
    /// Ratón: botones que cambiaron con este aviso.
    pub cambiados: u32,
    /// Conexión y desconexión: el aparato.
    pub aparato: EntradaUsb,
}

const _: () = {
    assert!(size_of::<Peticion>() == 16);
    assert!(size_of::<Respuesta>() == 24);
    assert!(size_of::<EntradaUsb>() == 160);
    assert!(size_of::<EventoUsb>() == 48 + 160);
};

// SEGURIDAD: los cuatro son `repr(C)` y solo tienen enteros y arreglos de enteros.
unsafe impl Plano for Peticion {}
unsafe impl Plano for Respuesta {}
unsafe impl Plano for EntradaUsb {}
unsafe impl Plano for EventoUsb {}

// --- Nombres ----------------------------------------------------------------------------

/// Nombre de una velocidad (`velocidad::*`).
pub fn nombre_velocidad(velocidad: u8) -> &'static str {
    match velocidad {
        velocidad::BAJA => "baja 1,5 Mb/s",
        velocidad::PLENA => "plena 12 Mb/s",
        velocidad::ALTA => "alta 480 Mb/s",
        velocidad::SUPER => "super 5 Gb/s",
        velocidad::SUPER_PLUS => "super+ 10 Gb/s",
        _ => "velocidad desconocida",
    }
}

/// Nombre de una clase USB (la del descriptor de aparato o de interfaz).
pub fn nombre_clase(clase: u8) -> &'static str {
    match clase {
        0x00 => "por interfaz",
        0x01 => "audio",
        0x02 => "comunicaciones",
        0x03 => "HID",
        0x05 => "física",
        0x06 => "imagen",
        0x07 => "impresora",
        0x08 => "almacenamiento",
        0x09 => "concentrador",
        0x0a => "datos CDC",
        0x0b => "tarjeta inteligente",
        0x0d => "seguridad",
        0x0e => "video",
        0x0f => "salud personal",
        0x10 => "audio/video",
        0x11 => "pantalla",
        0xdc => "diagnóstico",
        0xe0 => "inalámbrico",
        0xef => "miscelánea",
        0xfe => "específica de aplicación",
        0xff => "del fabricante",
        _ => "otra",
    }
}

/// Nombre de una tecla de la página de teclado (las que no tienen un símbolo
/// propio salen como `0x..`).
pub fn nombre_tecla(pagina: u16, codigo: u16) -> String {
    use alloc::format;
    if pagina != pagina::TECLADO {
        return format!("p{:#04x}:{:#06x}", pagina, codigo);
    }
    let fijo: &str = match codigo {
        0x04..=0x1d => {
            let letra = (b'A' + (codigo - 4) as u8) as char;
            return format!("{}", letra);
        }
        0x1e..=0x26 => {
            let digito = (b'1' + (codigo - 0x1e) as u8) as char;
            return format!("{}", digito);
        }
        0x27 => "0",
        0x28 => "Intro",
        0x29 => "Esc",
        0x2a => "Retroceso",
        0x2b => "Tab",
        0x2c => "Espacio",
        0x2d => "-",
        0x2e => "=",
        0x2f => "[",
        0x30 => "]",
        0x31 => "\\",
        0x33 => ";",
        0x34 => "'",
        0x35 => "`",
        0x36 => ",",
        0x37 => ".",
        0x38 => "/",
        0x39 => "BloqMayus",
        0x3a..=0x45 => {
            return format!("F{}", codigo - 0x3a + 1);
        }
        0x46 => "ImprPant",
        0x47 => "BloqDesp",
        0x48 => "Pausa",
        0x49 => "Insert",
        0x4a => "Inicio",
        0x4b => "RePág",
        0x4c => "Supr",
        0x4d => "Fin",
        0x4e => "AvPág",
        0x4f => "Derecha",
        0x50 => "Izquierda",
        0x51 => "Abajo",
        0x52 => "Arriba",
        0x53 => "BloqNum",
        0xe0 => "CtrlIzq",
        0xe1 => "MayúsIzq",
        0xe2 => "AltIzq",
        0xe3 => "MetaIzq",
        0xe4 => "CtrlDer",
        0xe5 => "MayúsDer",
        0xe6 => "AltDer",
        0xe7 => "MetaDer",
        _ => return format!("{:#04x}", codigo),
    };
    String::from(fijo)
}

// --- Cliente ----------------------------------------------------------------------------

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: nv::tiempo::Duracion,
}

/// Una suscripción: el canal por el que llegan los `EventoUsb`.
#[derive(Debug)]
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    /// Espera el siguiente aviso hasta el plazo.
    pub fn esperar(&self, plazo: Instante) -> Result<EventoUsb, Error> {
        let mensaje = self.canal.esperar_mensaje(plazo)?;
        leer::<EventoUsb>(&mensaje.datos)
    }

    /// El canal (para esperarlo junto con otras cosas en un puerto).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

/// Texto que cabe en una respuesta de `REGISTRO` o `DETALLE`.
pub(crate) const MAX_TEXTO: usize = 32 * 1024;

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
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: nv::tiempo::Duracion::desde_s(5) }
    }

    fn llamar(
        &self,
        peticion: &Peticion,
        adjunta: Option<&Canal>,
    ) -> Result<(Respuesta, nv::canal::Mensaje), Error> {
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(bytes_de(peticion), &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(bytes_de(peticion), plazo)?,
        };
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        estado_a_resultado(respuesta.estado)?;
        Ok((respuesta, mensaje))
    }

    /// Como `llamar`, para las respuestas que traen hasta `MAX_TEXTO` bytes de texto.
    fn llamar_texto(&self, peticion: &Peticion) -> Result<(Respuesta, nv::canal::Mensaje), Error> {
        let plazo = nv::tiempo::plazo_en(self.espera);
        let capacidad = size_of::<Respuesta>() + MAX_TEXTO;
        let mensaje = self.canal.llamar_con_capacidad(bytes_de(peticion), &[], capacidad, 4, plazo)?;
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        estado_a_resultado(respuesta.estado)?;
        Ok((respuesta, mensaje))
    }

    /// El árbol entero (controladores y aparatos) y su generación.
    pub fn listar(&self) -> Result<(Vec<EntradaUsb>, u64), Error> {
        let mut lista = Vec::new();
        let generacion = loop {
            let peticion = Peticion { operacion: operacion::LISTAR, desde: lista.len() as u32, ..Peticion::default() };
            let (respuesta, mensaje) = self.llamar(&peticion, None)?;
            let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
            let cantidad = respuesta.cantidad as usize;
            if cuerpo.len() < cantidad * size_of::<EntradaUsb>() {
                return Err(Error::FormatoInvalido);
            }
            for k in 0..cantidad {
                lista.push(leer::<EntradaUsb>(&cuerpo[k * size_of::<EntradaUsb>()..])?);
            }
            if cantidad == 0 || lista.len() >= respuesta.total as usize {
                break respuesta.generacion;
            }
        };
        Ok((lista, generacion))
    }

    /// Se suscribe a los avisos que diga la máscara (`mascara::*`).
    pub fn suscribir(&self, mascara: u32) -> Result<Suscripcion, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::SUSCRIBIR, mascara, ..Peticion::default() };
        self.llamar(&peticion, Some(&suyo))?;
        Ok(Suscripcion { canal: nuestro })
    }

    /// Abre otra conexión con el servicio (para darla a otro programa).
    pub fn conectar(&self) -> Result<Cliente, Error> {
        Ok(Cliente::nuevo(self.conectar_canal()?))
    }

    /// Como `conectar`, pero devuelve el canal para pasarlo a otro proceso
    /// (que lo envuelve con `Cliente::nuevo`).
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::CONECTAR, ..Peticion::default() };
        self.llamar(&peticion, Some(&suyo))?;
        Ok(nuestro)
    }

    /// Si el servicio oye los eventos de energía (`suscrito`) y cuántas veces
    /// los recibió y volvió a tomar sus controladores.
    pub fn energia(&self) -> Result<nv::energia::InformeEnergia, Error> {
        let peticion = Peticion { operacion: operacion::ENERGIA, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, None)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        nv::energia::InformeEnergia::desde_bytes(cuerpo).ok_or(Error::FormatoInvalido)
    }

    /// Fija las luces de un teclado (`EntradaUsb::id`; 0, todos).
    pub fn luces(&self, aparato: u32, luces: u32) -> Result<(), Error> {
        let peticion = Peticion { operacion: operacion::LUCES, desde: aparato, mascara: luces, ..Peticion::default() };
        self.llamar(&peticion, None).map(drop)
    }

    /// Los descriptores de un aparato (`EntradaUsb::id`).
    pub fn descriptores(&self, aparato: u32) -> Result<Descriptores, Error> {
        let peticion = Peticion { operacion: operacion::DESCRIPTORES, desde: aparato, ..Peticion::default() };
        let (respuesta, mensaje) = self.llamar_texto(&peticion)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        let (bytes, serie) = cuerpo.split_at_checked(respuesta.total as usize).ok_or(Error::FormatoInvalido)?;
        Ok(Descriptores {
            bytes: bytes.to_vec(),
            configuracion: respuesta.cantidad as u8,
            serie: String::from_utf8_lossy(serie).into_owned(),
        })
    }

    /// Lo que los manejadores de clase cuentan de sus aparatos (`DETALLE`), en líneas.
    pub fn detalle(&self) -> Result<Vec<String>, Error> {
        let peticion = Peticion { operacion: operacion::DETALLE, ..Peticion::default() };
        let (_, mensaje) = self.llamar_texto(&peticion)?;
        let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).ok_or(Error::FormatoInvalido)?;
        let texto = core::str::from_utf8(cuerpo).map_err(|_| Error::FormatoInvalido)?;
        Ok(texto.lines().map(String::from).collect())
    }

    /// Las líneas del registro del servicio desde la número `desde` (el
    /// registro guarda las últimas) y el número de la línea siguiente.
    pub fn registro(&self, desde: u32) -> Result<(Vec<String>, u32), Error> {
        let mut lineas = Vec::new();
        let mut siguiente = desde;
        loop {
            let peticion = Peticion { operacion: operacion::REGISTRO, desde: siguiente, ..Peticion::default() };
            let (respuesta, mensaje) = self.llamar_texto(&peticion)?;
            let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
            let texto = core::str::from_utf8(cuerpo).map_err(|_| Error::FormatoInvalido)?;
            for linea in texto.lines() {
                lineas.push(String::from(linea));
            }
            let hay_mas = respuesta.cantidad > 0 && respuesta.restantes > 0;
            siguiente = respuesta.total;
            if !hay_mas {
                break;
            }
        }
        Ok((lineas, siguiente))
    }
}
