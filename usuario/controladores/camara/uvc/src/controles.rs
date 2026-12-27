//! Los controles de la cámara: cuál es cada bit de las unidades (UVC 1.5,
//! 3.7.2), cómo se pregunta por su rango y cómo se cambia. El emisor de
//! infrarrojo es el de la extensión de Microsoft.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::familias::camara::{Consulta, Control, Extension, InfoControl, TipoControl};
use controlador::{Causa, fallo::Con};

use crate::descriptores::{Clase, Control as Vc, ITT_CAMERA};

pub const SET_CUR: u8 = 0x01;
pub const GET_CUR: u8 = 0x81;
pub const GET_MIN: u8 = 0x82;
pub const GET_MAX: u8 = 0x83;
pub const GET_RES: u8 = 0x84;
pub const GET_LEN: u8 = 0x85;
pub const GET_INFO: u8 = 0x86;
pub const GET_DEF: u8 = 0x87;

const PLAZO_MS: u32 = 1000;
/// `VC_REQUEST_ERROR_CODE_CONTROL`.
const CODIGO_DE_ERROR: u8 = 0x02;

/// GUID de la extensión de cámara de Microsoft (UVC 1.5).
const EXTENSION_MS: [u8; 16] =
    [0xdc, 0x95, 0x3f, 0x0f, 0x32, 0x26, 0x4e, 0x4c, 0x92, 0xc9, 0xa0, 0x47, 0x82, 0xf4, 0x3b, 0xc8];
const MS_ANTORCHA: u8 = 0x0a;
const MS_ANTORCHA_BIT: u32 = 9;

/// Las peticiones de la clase: a una unidad de la interfaz de control
/// (`unidad` 0 es la interfaz) o a una de flujo.
pub struct Peticiones<'a> {
    pub aparato: &'a dyn AparatoUsb,
    /// La interfaz a la que van.
    pub interfaz: u8,
}

fn explicar(codigo: u8) -> &'static str {
    match codigo {
        1 => "la cámara no está lista",
        2 => "estado equivocado",
        3 => "sin energía suficiente",
        4 => "fuera de rango",
        5 => "unidad inexistente",
        6 => "control inexistente",
        7 => "petición no válida",
        8 => "valor no válido",
        _ => "sin explicación",
    }
}

impl Peticiones<'_> {
    fn pedido(&self, unidad: u8, selector: u8, peticion: u8) -> Pedido {
        Pedido {
            tipo: tipo::CLASE | tipo::INTERFAZ,
            pedido: peticion,
            valor: u16::from(selector) << 8,
            indice: u16::from(unidad) << 8 | u16::from(self.interfaz),
        }
    }

    /// Agrega a un rechazo el código de error que la cámara guarda.
    fn con_codigo(&self, e: Fallo) -> Fallo {
        if e.causa != Causa::Rechazado {
            return e;
        }
        let mut codigo = [0u8; 1];
        let pedido = self.pedido(0, CODIGO_DE_ERROR, GET_CUR);
        match self.aparato.control_entrada(pedido, &mut codigo, PLAZO_MS) {
            Ok(1) => Fallo::nuevo(e.causa, format!("{} (error {}: {})", e.texto, codigo[0], explicar(codigo[0]))),
            _ => e,
        }
    }

    /// Lee un control. Una respuesta corta se completa con ceros: hay cámaras
    /// que no mandan los bytes altos.
    pub fn leer(&self, unidad: u8, selector: u8, peticion: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        destino.fill(0);
        let n = self
            .aparato
            .control_entrada(self.pedido(unidad, selector, peticion), destino, PLAZO_MS)
            .map_err(|e| self.con_codigo(e))
            .con(&format!("petición {peticion:#04x} del control {selector:#04x} de la unidad {unidad}"))?;
        if n == 0 {
            return Err(Fallo::protocolo(format!("el control {selector:#04x} de la unidad {unidad} no contestó nada")));
        }
        Ok(n)
    }

    pub fn fijar(&self, unidad: u8, selector: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.aparato
            .control_salida(self.pedido(unidad, selector, SET_CUR), datos, PLAZO_MS)
            .map_err(|e| self.con_codigo(e))
            .con(&format!("fijar el control {selector:#04x} de la unidad {unidad}"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Forma {
    Entero,
    Logico,
    ModoExposicion,
    Frecuencia,
    /// Sentido en el byte 0 y velocidad en el que dice.
    Relativo(u8),
    /// Sentido en un solo byte: -1, 0, 1.
    Paso,
    Antorcha,
}

/// `(bit del mapa, selector, control, bytes, desde, ancho, con signo, forma)`.
type Fila = (u32, u8, Control, u8, u8, u8, bool, Forma);

const PROCESO: &[Fila] = &[
    (0, 0x02, Control::Brillo, 2, 0, 2, true, Forma::Entero),
    (1, 0x03, Control::Contraste, 2, 0, 2, false, Forma::Entero),
    (2, 0x06, Control::Tono, 2, 0, 2, true, Forma::Entero),
    (3, 0x07, Control::Saturacion, 2, 0, 2, false, Forma::Entero),
    (4, 0x08, Control::Nitidez, 2, 0, 2, false, Forma::Entero),
    (5, 0x09, Control::Gamma, 2, 0, 2, false, Forma::Entero),
    (6, 0x0a, Control::BalanceBlancos, 2, 0, 2, false, Forma::Entero),
    (7, 0x0c, Control::BalanceAzul, 4, 0, 2, true, Forma::Entero),
    (7, 0x0c, Control::BalanceRojo, 4, 2, 2, true, Forma::Entero),
    (8, 0x01, Control::Contraluz, 2, 0, 2, false, Forma::Entero),
    (9, 0x04, Control::Ganancia, 2, 0, 2, false, Forma::Entero),
    (10, 0x05, Control::FrecuenciaRed, 1, 0, 1, false, Forma::Frecuencia),
    (11, 0x10, Control::TonoAutomatico, 1, 0, 1, false, Forma::Logico),
    (12, 0x0b, Control::BalanceAutomatico, 1, 0, 1, false, Forma::Logico),
    (13, 0x0d, Control::BalanceAutomatico, 1, 0, 1, false, Forma::Logico),
    (14, 0x0e, Control::MultiplicadorDigital, 2, 0, 2, false, Forma::Entero),
];

const CAMARA: &[Fila] = &[
    (1, 0x02, Control::ModoExposicion, 1, 0, 1, false, Forma::ModoExposicion),
    (2, 0x03, Control::PrioridadExposicion, 1, 0, 1, false, Forma::Logico),
    (3, 0x04, Control::Exposicion, 4, 0, 4, false, Forma::Entero),
    (4, 0x05, Control::ExposicionRelativa, 1, 0, 1, true, Forma::Paso),
    (5, 0x06, Control::Enfoque, 2, 0, 2, false, Forma::Entero),
    (6, 0x07, Control::EnfoqueRelativo, 2, 0, 1, true, Forma::Relativo(1)),
    (7, 0x09, Control::Iris, 2, 0, 2, false, Forma::Entero),
    (9, 0x0b, Control::Zoom, 2, 0, 2, false, Forma::Entero),
    (10, 0x0c, Control::ZoomContinuo, 3, 0, 1, true, Forma::Relativo(2)),
    (11, 0x0d, Control::Panoramica, 8, 0, 4, true, Forma::Entero),
    (11, 0x0d, Control::Inclinacion, 8, 4, 4, true, Forma::Entero),
    (13, 0x0f, Control::Giro, 2, 0, 2, true, Forma::Entero),
    (17, 0x08, Control::EnfoqueAutomatico, 1, 0, 1, false, Forma::Logico),
    (18, 0x11, Control::Privacidad, 1, 0, 1, false, Forma::Logico),
];

/// Un control de una cámara.
pub struct Mando {
    pub unidad: u8,
    fila: Fila,
    info: Option<InfoControl>,
    /// Lo último que un programa fijó, para reponerlo.
    pub fijado: Option<i64>,
}

impl Mando {
    pub fn control(&self) -> Control {
        self.fila.2
    }

    pub fn selector(&self) -> u8 {
        self.fila.1
    }

    /// El aparato avisó que cambió su rango o sus capacidades.
    pub fn olvidar(&mut self) {
        self.info = None;
    }

    fn largo(&self) -> usize {
        usize::from(self.fila.3)
    }

    /// El campo de este control dentro de los bytes del selector.
    pub fn campo(&self, bloque: &[u8]) -> Option<i64> {
        let (desde, ancho, signo) = (usize::from(self.fila.4), usize::from(self.fila.5), self.fila.6);
        let b = bloque.get(desde..desde + ancho)?;
        let mut v = 0u64;
        for (i, &x) in b.iter().enumerate().take(8) {
            v |= u64::from(x) << (8 * i);
        }
        let bits = 8 * ancho.min(8) as u32;
        Some(if signo && bits < 64 && v & 1 << (bits - 1) != 0 { (v | u64::MAX << bits) as i64 } else { v as i64 })
    }

    fn pedir(&self, p: &Peticiones<'_>, peticion: u8) -> Result<[u8; 8], Fallo> {
        let mut b = [0u8; 8];
        p.leer(self.unidad, self.selector(), peticion, &mut b[..self.largo().min(8)])?;
        Ok(b)
    }

    fn valor(&self, p: &Peticiones<'_>, peticion: u8) -> Result<i64, Fallo> {
        let b = self.pedir(p, peticion)?;
        self.campo(&b).ok_or_else(|| Fallo::protocolo("un control más corto de lo que debe"))
    }

    fn preguntar(&self, p: &Peticiones<'_>, version: u16) -> Result<InfoControl, Fallo> {
        let control = self.control();
        let mut capacidad = [0u8; 1];
        p.leer(self.unidad, self.selector(), GET_INFO, &mut capacidad)?;
        let solo_lectura = capacidad[0] & 2 == 0 || control == Control::Privacidad;
        let mut info = match self.fila.7 {
            Forma::Entero => {
                let paso = self.valor(p, GET_RES).map(i64::abs).unwrap_or(1).max(1);
                InfoControl::entero(control, self.valor(p, GET_MIN)?, self.valor(p, GET_MAX)?, paso, self.valor(p, GET_DEF).unwrap_or(0))
            }
            Forma::Logico => InfoControl::logico(control, self.valor(p, GET_DEF).is_ok_and(|v| v != 0)),
            Forma::ModoExposicion => {
                // `GET_RES` es el mapa de los modos que admite.
                let admite = self.valor(p, GET_RES)?;
                let mut i = InfoControl::entero(control, 1, 8, 1, self.valor(p, GET_DEF).unwrap_or(2));
                i.tipo = TipoControl::Menu;
                i.opciones = [1, 2, 4, 8].into_iter().filter(|m| admite & m != 0).collect();
                i
            }
            Forma::Frecuencia => {
                let tope = if version >= 0x0150 { 3 } else { 2 };
                let maximo = self.valor(p, GET_MAX).unwrap_or(tope).clamp(0, 3);
                let minimo = self.valor(p, GET_MIN).unwrap_or(0).clamp(0, maximo);
                let mut i = InfoControl::entero(control, minimo, maximo, 1, self.valor(p, GET_DEF).unwrap_or(minimo));
                i.tipo = TipoControl::Menu;
                i.opciones = (minimo..=maximo).collect();
                i
            }
            Forma::Relativo(velocidad) => {
                let b = self.pedir(p, GET_MAX)?;
                let maximo = i64::from(b.get(usize::from(velocidad)).copied().unwrap_or(1).max(1));
                InfoControl::entero(control, -maximo, maximo, 1, 0)
            }
            Forma::Paso => InfoControl::entero(control, -1, 1, 1, 0),
            Forma::Antorcha => {
                // 4 bytes de modo (1 apagada, 2 encendida, 4 alternando) y 4 de potencia.
                let maximo = self.pedir(p, GET_MAX)?;
                let admite = i64::from(maximo[0]);
                let mut i = InfoControl::entero(control, 1, 4, 1, i64::from(self.pedir(p, GET_DEF)?[0]));
                i.tipo = TipoControl::Menu;
                i.opciones = [1, 2, 4].into_iter().filter(|m| admite & m != 0).collect();
                i
            }
        };
        info.solo_lectura = solo_lectura;
        Ok(info)
    }

    pub fn info(&mut self, p: &Peticiones<'_>, version: u16) -> Result<InfoControl, Fallo> {
        if self.info.is_none() {
            self.info = Some(self.preguntar(p, version)?);
        }
        self.info.clone().ok_or_else(|| Fallo::protocolo("sin información del control"))
    }

    pub fn leer(&self, p: &Peticiones<'_>) -> Result<i64, Fallo> {
        let b = self.pedir(p, GET_CUR)?;
        match self.fila.7 {
            Forma::Relativo(velocidad) => {
                let v = i64::from(b.get(usize::from(velocidad)).copied().unwrap_or(0));
                Ok(v * self.campo(&b).unwrap_or(0).signum())
            }
            Forma::Antorcha => Ok(i64::from(b[0])),
            _ => self.campo(&b).ok_or_else(|| Fallo::protocolo("un control más corto de lo que debe")),
        }
    }

    pub fn fijar(&mut self, p: &Peticiones<'_>, version: u16, valor: i64) -> Result<(), Fallo> {
        let info = self.info(p, version)?;
        if info.solo_lectura {
            return Err(Fallo::no_soportado(&format!("cambiar {}: es de solo lectura", self.control().nombre())));
        }
        let valor = info.ajustar(valor);
        let largo = self.largo().min(8);
        let mut b = [0u8; 8];
        match self.fila.7 {
            Forma::Relativo(velocidad) => {
                b[0] = match valor.signum() {
                    1 => 1,
                    -1 => 0xff,
                    _ => 0,
                };
                if let Some(v) = b.get_mut(usize::from(velocidad)) {
                    *v = valor.unsigned_abs().min(255) as u8;
                }
            }
            Forma::Antorcha => {
                // La potencia normal es la que dice el máximo.
                let maximo = self.pedir(p, GET_MAX)?;
                b[0] = valor as u8;
                b[4..8].copy_from_slice(&maximo[4..8]);
            }
            _ => {
                let (desde, ancho) = (usize::from(self.fila.4), usize::from(self.fila.5));
                // Los otros campos del mismo selector se conservan.
                if ancho != largo {
                    b = self.pedir(p, GET_CUR)?;
                }
                for (i, x) in b.iter_mut().skip(desde).take(ancho).enumerate() {
                    *x = (valor >> (8 * i)) as u8;
                }
            }
        }
        p.fijar(self.unidad, self.selector(), &b[..largo])?;
        self.fijado = (!matches!(self.fila.7, Forma::Relativo(_) | Forma::Paso)).then_some(valor);
        Ok(())
    }
}

/// Los controles que anuncian las unidades de una cadena.
pub fn de_cadena(vc: &Vc, cadena: &[u8]) -> Vec<Mando> {
    let mut mandos: Vec<Mando> = Vec::new();
    let mut agregar = |unidad: u8, mapa: u32, tabla: &[Fila]| {
        for &fila in tabla {
            if mapa & 1 << fila.0 != 0 && !mandos.iter().any(|m| m.control() == fila.2) {
                mandos.push(Mando { unidad, fila, info: None, fijado: None });
            }
        }
    };
    for &id in cadena {
        match vc.entidad(id).map(|e| &e.clase) {
            Some(Clase::Entrada { tipo: ITT_CAMERA, controles }) => agregar(id, *controles, CAMARA),
            Some(Clase::Proceso { controles }) => agregar(id, *controles, PROCESO),
            Some(Clase::Extension { guid, controles }) if *guid == EXTENSION_MS => {
                let fila = (MS_ANTORCHA_BIT, MS_ANTORCHA, Control::IluminadorInfrarrojo, 8, 0, 1, false, Forma::Antorcha);
                agregar(id, *controles, &[fila]);
            }
            _ => {}
        }
    }
    mandos
}

/// Las unidades de extensión de una cadena.
pub fn extensiones(vc: &Vc, cadena: &[u8]) -> Vec<Extension> {
    cadena
        .iter()
        .filter_map(|&id| match vc.entidad(id).map(|e| &e.clase) {
            Some(Clase::Extension { guid, controles }) => Some(Extension {
                unidad: id,
                guid: *guid,
                selectores: (0..32u8).filter(|&b| *controles & (1u32 << b) != 0).map(|b| b + 1).collect(),
            }),
            _ => None,
        })
        .collect()
}

/// Una pregunta a un control de extensión: primero su largo.
pub fn consultar(p: &Peticiones<'_>, unidad: u8, selector: u8, consulta: Consulta) -> Result<Vec<u8>, Fallo> {
    let mut largo = [0u8; 2];
    let peticion = match consulta {
        Consulta::Capacidades => {
            let mut b = alloc::vec![0u8; 1];
            p.leer(unidad, selector, GET_INFO, &mut b)?;
            return Ok(b);
        }
        Consulta::Actual => Some(GET_CUR),
        Consulta::Minimo => Some(GET_MIN),
        Consulta::Maximo => Some(GET_MAX),
        Consulta::Paso => Some(GET_RES),
        Consulta::Defecto => Some(GET_DEF),
        Consulta::Largo => None,
    };
    p.leer(unidad, selector, GET_LEN, &mut largo)?;
    let Some(peticion) = peticion else { return Ok(largo.to_vec()) };
    let mut b = alloc::vec![0u8; usize::from(u16::from_le_bytes(largo)).clamp(1, 4096)];
    p.leer(unidad, selector, peticion, &mut b)?;
    Ok(b)
}
