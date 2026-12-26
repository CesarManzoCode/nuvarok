//! Controladores de anfitrión USB4 y Thunderbolt (el NHI): los usa el servicio
//! `buses`, un dominio por cada uno.
//!
//! El controlador solo mueve tramas: las de control por el anillo 0 y las de
//! datos entre equipos por los demás. Qué dicen esas tramas (enrutadores,
//! túneles, seguridad, el diálogo con el firmware) lo sabe el crate `usb4`, que
//! es igual para todos los chips. Un solo hilo lo llama.
//!
//! **Lo mínimo**: arrancar con el anillo de control andando, `informacion`,
//! `atender`, `control_enviar` y `control_recibir`. Lo demás se anuncia en
//! `InformacionNhi` y sin eso da `Fallo::no_soportado`.
//!
//! Lo que se recibe viene de un aparato ajeno: nada de su contenido se da por
//! bueno aquí ni arriba.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!` y para el servicio.
pub struct Thunderbolt;

impl Familia for Thunderbolt {
    const NOMBRE: &'static str = "thunderbolt";
    type Controlador = Box<dyn ControladorThunderbolt>;
}

/// Lo más que mide una trama de control, con su CRC.
pub const TRAMA_CONTROL_MAXIMA: usize = 256;

/// Lo más que mide una trama de datos.
pub const TRAMA_DATOS_MAXIMA: usize = 4096;

/// En qué dialecto habla el firmware del chip que puede administrar las
/// conexiones por su cuenta (ICM), si lo tiene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialectoFirmware {
    /// No tiene: las conexiones las administra siempre el sistema.
    #[default]
    Ninguno,
    /// Alpine Ridge: ubica los aparatos por enlace y profundidad.
    AlpineRidge,
    /// Titan Ridge: los ubica por ruta.
    TitanRidge,
    /// Ice Lake: como Titan Ridge, con el identificador en la configuración PCI
    /// y sin aprobación de aparatos.
    IceLake,
    /// Tiger Lake en adelante y Maple Ridge: como Ice Lake, y solo si el
    /// firmware dice que se comprobó.
    TigerLake,
    /// Maple Ridge: como Tiger Lake con la espera de Titan Ridge.
    MapleRidge,
}

/// Lo que se sabe del chip sin preguntarle a ningún enrutador.
#[derive(Clone, Debug, Default)]
pub struct InformacionNhi {
    /// Nombre del chip, para mostrarlo.
    pub chip: String,
    pub fabricante: u16,
    pub dispositivo: u16,
    /// Cuántos anillos de cada sentido tiene, contando el de control.
    pub anillos: u32,
    /// Versión de la interfaz: 1 o 2.
    pub version: u8,
    /// Los anillos de datos saben frenar al otro extremo.
    pub control_de_flujo: bool,
    pub firmware: DialectoFirmware,
    /// Está dentro del procesador.
    pub integrado: bool,
    /// Los 8 bytes bajos del identificador del equipo, si el chip los da fuera
    /// del enrutador.
    pub identificador: Option<u64>,
    /// Al arrancar se reinició el enrutador del equipo: no queda ningún túnel de
    /// los que hubiera hecho el firmware del equipo.
    pub reiniciado: bool,
}

/// Una trama de control recibida, ya completa y con su CRC al final.
#[derive(Clone, Debug)]
pub struct TramaControl {
    /// Qué clase de paquete es (el campo de fin de trama).
    pub tipo: u8,
    pub datos: Vec<u8>,
}

/// Cómo abrir un anillo de recepción de datos.
#[derive(Clone, Copy, Debug)]
pub struct Recepcion {
    /// Tramas que caben.
    pub entradas: u32,
    /// Con qué marcas de comienzo (bit n = marca n) empieza una trama.
    pub comienzos: u16,
    /// Con qué marcas de fin termina.
    pub finales: u16,
    /// Anillo de envío propio por el que se manda el control de flujo.
    pub flujo_por: Option<u32>,
}

/// Lo que acompaña a una trama de datos recibida.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarcaTrama {
    pub largo: usize,
    pub comienzo: u8,
    pub fin: u8,
    pub error_crc: bool,
    pub desborde: bool,
}

/// Qué trajo una interrupción.
#[derive(Clone, Debug, Default)]
pub struct NovedadesNhi {
    /// Hay tramas de control por recoger.
    pub control: bool,
    /// Anillos de recepción con tramas.
    pub recepcion: Vec<u32>,
    /// Anillos de envío que tienen lugar otra vez.
    pub envio: Vec<u32>,
    /// Anillos de recepción que perdieron tramas por falta de lugar.
    pub desbordes: Vec<u32>,
}

/// Cómo está el firmware que administra conexiones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoFirmware {
    /// Está corriendo.
    pub corriendo: bool,
    /// Su imagen se comprobó y ya atiende.
    pub comprobado: bool,
}

/// En qué modo quedó el firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoFirmware {
    /// Su imagen no sirve y solo admite que se la cambien.
    Seguro,
    Comprobacion,
    Extremo,
    /// Administra las conexiones.
    Administrador,
    Otro(u8),
}

/// Órdenes al firmware por su buzón.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdenFirmware {
    /// Recordar los aparatos conectados antes de dormir.
    GuardarAparatos,
    /// Deshacer todos los túneles PCIe.
    SoltarPcie,
    /// El sistema deja de atenderlo.
    ControladorSeVa,
    /// Cortar los caminos entre equipos del puerto físico 0 o 1.
    CortarPuerto(u8),
    /// Aceptar aparatos de cualquier fabricante.
    AdmitirTodos,
}

/// Lo que el chip necesita saber de su dominio para apagarse bien.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dormida {
    /// Hay algún enrutador conectado.
    pub hay_conectados: bool,
    /// Las conexiones las administra el firmware.
    pub por_firmware: bool,
    /// El equipo se suspende con su firmware (S3 o S4) y no solo queda en reposo.
    pub profunda: bool,
    /// Lo conectado puede despertar al equipo.
    pub despertar: bool,
}

pub trait ControladorThunderbolt: Comun {
    fn informacion(&self) -> InformacionNhi;

    /// Llegó el aviso `numero`: mira los anillos y vuelve a habilitar la
    /// interrupción. No espera.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> NovedadesNhi;

    /// Manda una trama de control de la clase `tipo`, ya con su CRC. No espera a
    /// que salga; con el anillo lleno falla.
    fn control_enviar(&mut self, tipo: u8, datos: &[u8]) -> Result<(), Fallo>;

    /// La siguiente trama de control recibida. Se puede llamar sin que haya
    /// llegado un aviso, para esperar una respuesta.
    fn control_recibir(&mut self) -> Option<TramaControl>;

    /// Abre un anillo de envío de `entradas` tramas y da su número.
    fn abrir_envio(&mut self, _entradas: u32, _control_de_flujo: bool) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("mandar datos entre equipos"))
    }

    /// Abre un anillo de recepción y da su número. Ya puede recibir.
    fn abrir_recepcion(&mut self, _como: &Recepcion) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("recibir datos entre equipos"))
    }

    /// Detiene y suelta un anillo. Lo que tuviera en curso se pierde.
    fn cerrar_envio(&mut self, _anillo: u32) {}

    fn cerrar_recepcion(&mut self, _anillo: u32) {}

    /// Tramas que caben ahora en un anillo de envío.
    fn lugar(&mut self, _anillo: u32) -> usize {
        0
    }

    /// Pone una trama en un anillo de envío, con sus marcas de comienzo y fin.
    fn enviar(&mut self, _anillo: u32, _comienzo: u8, _fin: u8, _datos: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("mandar datos entre equipos"))
    }

    /// Recoge la siguiente trama de un anillo de recepción: la deja al final de
    /// `destino` y devuelve lo que la acompaña.
    fn recibir(&mut self, _anillo: u32, _destino: &mut Vec<u8>) -> Option<MarcaTrama> {
        None
    }

    fn firmware_estado(&self) -> EstadoFirmware {
        EstadoFirmware::default()
    }

    fn firmware_modo(&self) -> Result<ModoFirmware, Fallo> {
        Err(Fallo::no_soportado("el modo del firmware"))
    }

    /// Da una orden al firmware y espera a que la tome (medio segundo).
    fn firmware_orden(&mut self, _orden: OrdenFirmware, _dato: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las órdenes al firmware"))
    }

    /// Lo que va a pasar, justo antes de `Comun::suspender`.
    fn anunciar_dormida(&mut self, _como: Dormida) {}
}
