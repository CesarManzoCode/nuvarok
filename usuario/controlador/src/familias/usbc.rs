//! Puertos USB-C: lo que hay conectado, sus papeles de datos y de energía, el
//! contrato de potencia, el cable y los modos alternos.
//!
//! Un controlador maneja uno o varios puertos (un PPM de UCSI, un TCPC). Quien
//! lo usa pide `estado` cuando quiere, le entrega sus avisos con `atender`,
//! llama a `vencer` cuando llega `proximo_plazo` y le manda `Orden`es.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Usbc;

impl Familia for Usbc {
    const NOMBRE: &'static str = "usbc";
    type Controlador = Box<dyn ControladorUsbc>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PapelDatos {
    #[default]
    Ninguno,
    Anfitrion,
    Dispositivo,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PapelEnergia {
    #[default]
    Ninguno,
    Fuente,
    Sumidero,
}

/// Por cuál de los dos lados entró la clavija.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientacion {
    #[default]
    Desconocida,
    Normal,
    Invertida,
}

/// Qué se conectó, según las resistencias de CC o el PPM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Socio {
    #[default]
    Nada,
    /// Entrega energía a esta máquina.
    Fuente,
    /// Toma energía de esta máquina.
    Sumidero,
    CableAlimentado,
    Audio,
    Depuracion,
}

/// De dónde sale el derecho a la corriente del contrato.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Corriente {
    #[default]
    Usb,
    TipoC15,
    TipoC30,
    Bc12,
    Pd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contrato {
    pub clase: Corriente,
    /// 0 si no se sabe.
    pub mv: u32,
    pub ma: u32,
    /// Posición del PDO (0 sin PD).
    pub objeto: u8,
    pub programable: bool,
    pub epr: bool,
    /// Alcanza menos de lo que el equipo necesita.
    pub desajuste: bool,
}

/// Un PDO que ofrece el otro lado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ofrecida {
    pub mv_min: u32,
    pub mv_max: u32,
    pub ma: u32,
    pub mw: u32,
    pub programable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cable {
    pub activo: bool,
    pub ma: u32,
    /// 0 si no se sabe.
    pub mv: u32,
    pub epr: bool,
    /// 0 USB 2.0, 1 Gen 1, 2 Gen 2, 3 USB4 Gen 3, 4 USB4 Gen 4.
    pub velocidad: u8,
}

/// Lo que dijo de sí el otro lado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identidad {
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub tipo: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModoAlterno {
    pub svid: u16,
    pub posicion: u8,
    pub vdo: u32,
    pub activo: bool,
}

/// DisplayPort por el puerto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pantalla {
    /// Letra de la asignación de pines («C», «D», «E»); 0 sin configurar.
    pub pines: char,
    pub hpd: bool,
    /// Cuántos pulsos de HPD llegaron.
    pub irq: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EstadoPuerto {
    pub conectado: bool,
    pub orientacion: Orientacion,
    pub datos: PapelDatos,
    pub energia: PapelEnergia,
    pub vconn: bool,
    pub socio: Socio,
    /// 0 sin PD; si no, la revisión mayor (2 o 3).
    pub revision_pd: u8,
    pub contrato: Option<Contrato>,
    pub ofrecidas: Vec<Ofrecida>,
    pub cable: Option<Cable>,
    pub identidad: Option<Identidad>,
    pub modos: Vec<ModoAlterno>,
    pub pantalla: Option<Pantalla>,
    pub usb4: bool,
    pub thunderbolt: bool,
    /// El último fallo del puerto, completo.
    pub fallo: Option<String>,
}

/// Lo que el puerto sabe hacer y lo que se le puede pedir.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapacidadPuerto {
    pub fuente: bool,
    pub sumidero: bool,
    pub anfitrion: bool,
    pub dispositivo: bool,
    pub usb3: bool,
    pub usb4: bool,
    pub modos_alternos: bool,
    pub cambiar_datos: bool,
    pub cambiar_energia: bool,
    pub cambiar_vconn: bool,
    pub entrar_modos: bool,
    pub reiniciar: bool,
    pub renegociar: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orden {
    Datos(PapelDatos),
    Energia(PapelEnergia),
    Vconn(bool),
    EntrarModo { svid: u16, posicion: u8 },
    SalirModo { svid: u16 },
    Reiniciar { duro: bool },
    /// Vuelve a pedir energía sin pasar de `mv_maximo` (0 = sin tope propio).
    Renegociar { mv_maximo: u32 },
    /// Vuelve a negociar sin pasar de `mw_maximo` (0 = sin tope propio).
    Potencia { mw_maximo: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Aviso {
    Conectado,
    Desconectado,
    Contrato,
    Papeles,
    Modos,
    Pantalla,
    Cambio,
    Fallo(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Novedad {
    /// Desde 0.
    pub puerto: u8,
    pub aviso: Aviso,
}

pub trait ControladorUsbc: Comun {
    fn puertos(&self) -> u8;
    fn capacidad(&self, puerto: u8) -> Option<CapacidadPuerto>;
    /// Lo último que se supo; no espera al aparato.
    fn estado(&self, puerto: u8) -> Option<EstadoPuerto>;
    /// Llegó el aviso `numero` de este controlador.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad>;
    /// Instante monotónico (ns) en que hay que llamar a `vencer`.
    fn proximo_plazo(&self) -> Option<i64> {
        None
    }
    fn vencer(&mut self) -> Vec<Novedad> {
        Vec::new()
    }
    /// Hace o empieza `orden`. Lo que tarde se cuenta con novedades.
    fn ordenar(&mut self, puerto: u8, orden: Orden) -> Result<Vec<Novedad>, Fallo>;
}
