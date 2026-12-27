//! HID por Bluetooth: el aparato lo publica quien maneja el perfil HID y aquí
//! se habla con él por el canal que entrega el administrador.
//!
//! Se publica con el bus `Bluetooth` y la identidad
//! `Identidad::otro("bluetooth", ["hid:VVVV:PPPP", "hid"])` (fabricante y
//! producto en hexadecimal en minúsculas). Cada mensaje empieza con un byte de
//! orden; los enteros van little-endian:
//!
//! | Orden | Del módulo | Del publicador |
//! |---|---|---|
//! | `PRESENTAR` | — | fabricante, producto y versión (u16), largo y nombre, largo (u16) y descriptor de informes |
//! | `ENTRADA` | | un informe de entrada con su número, cuando llega |
//! | `PEDIR` | tipo, número, largo (u16) | estado (0 bien) y el informe con su número |
//! | `PONER` | tipo, número y el informe con su número | estado |
//!
//! El cierre del canal es la desconexión.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::tiempo::{Duracion, plazo_en};
use biblioteca::{Canal, Error};
use controlador::familias::entrada::{Conexion, Reanudacion};
use controlador::{Avisos, Fallo};

use crate::controlador_hid::{Llegada, Transporte};
use crate::descriptor::TipoInforme;
use crate::interprete::Datos;

pub const PRESENTAR: u8 = 1;
pub const ENTRADA: u8 = 2;
pub const PEDIR: u8 = 3;
pub const PONER: u8 = 4;

const AVISO_CANAL: u32 = 1;
const PLAZO: Duracion = Duracion::desde_s(3);
/// Informes que se guardan mientras se espera una respuesta, y mensajes que se
/// leen por aviso.
const MAX_PENDIENTES: usize = 64;

pub struct Bluetooth {
    canal: Canal,
    avisos: Avisos,
    datos: Datos,
    descriptor: Vec<u8>,
    pendientes: Vec<Vec<u8>>,
    cerrado: bool,
}

impl Bluetooth {
    pub fn abrir(canal: Canal, avisos: Avisos) -> Result<Bluetooth, Fallo> {
        let mut b = Bluetooth { canal, avisos, datos: Datos::default(), descriptor: Vec::new(), pendientes: Vec::new(), cerrado: false };
        let r = b.pedir_orden(PRESENTAR, &[])?;
        let corto = || Fallo::protocolo("la presentación del aparato Bluetooth está incompleta");
        let u16_en = |p: usize| r.get(p..p + 2).map(|v| u16::from_le_bytes([v[0], v[1]])).ok_or_else(corto);
        let (fabricante, producto, version) = (u16_en(0)?, u16_en(2)?, u16_en(4)?);
        let largo = usize::from(*r.get(6).ok_or_else(corto)?);
        let nombre = String::from_utf8_lossy(r.get(7..7 + largo).ok_or_else(corto)?).into_owned();
        let desde = 7 + largo;
        let cuanto = usize::from(u16_en(desde)?);
        b.descriptor = r.get(desde + 2..desde + 2 + cuanto).ok_or_else(corto)?.to_vec();
        let ruta = format!("bluetooth:{:04x}:{:04x}", fabricante, producto);
        b.datos = Datos { nombre, fabricante, producto, version, conexion: Conexion::Bluetooth, ruta, ..Datos::default() };
        Ok(b)
    }

    pub fn datos(&self) -> Datos {
        self.datos.clone()
    }

    pub fn descriptor_de_informes(&self) -> &[u8] {
        &self.descriptor
    }

    fn enviar(&mut self, orden: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        let mut m = Vec::with_capacity(cuerpo.len() + 1);
        m.push(orden);
        m.extend_from_slice(cuerpo);
        self.canal.escribir(&m).map_err(|e| Fallo::sistema("escribir en el canal Bluetooth", e))
    }

    /// Manda una orden y espera su respuesta, guardando lo que llegue antes.
    fn pedir_orden(&mut self, orden: u8, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.enviar(orden, cuerpo)?;
        let plazo = plazo_en(PLAZO);
        loop {
            let m = self.canal.esperar_mensaje(plazo).map_err(|e| Fallo::sistema("esperar al aparato Bluetooth", e))?;
            match m.datos.split_first() {
                Some((&o, resto)) if o == orden => return Ok(resto.to_vec()),
                Some((&ENTRADA, resto)) if self.pendientes.len() < MAX_PENDIENTES => self.pendientes.push(resto.to_vec()),
                _ => {}
            }
        }
    }

    fn observar(&self) -> Result<(), Fallo> {
        self.avisos.observar(AVISO_CANAL, &self.canal, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
    }
}

impl Transporte for Bluetooth {
    fn describir(&self) -> String {
        format!("HID por Bluetooth: {} ({:04x}:{:04x})", self.datos.nombre, self.datos.fabricante, self.datos.producto)
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let [a, b] = (largo.min(usize::from(u16::MAX)) as u16).to_le_bytes();
        let r = self.pedir_orden(PEDIR, &[tipo as u8, id, a, b])?;
        match r.split_first() {
            Some((0, informe)) => Ok(informe.to_vec()),
            _ => Err(Fallo::protocolo(format!("el aparato no dio el informe {:#04x}", id))),
        }
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut c = Vec::with_capacity(datos.len() + 2);
        c.extend_from_slice(&[tipo as u8, id]);
        c.extend_from_slice(datos);
        // Las salidas van sin esperar (vibración); las características, con respuesta.
        if tipo == TipoInforme::Salida {
            return self.enviar(PONER, &c);
        }
        match self.pedir_orden(PONER, &c)?.first() {
            Some(0) => Ok(()),
            _ => Err(Fallo::protocolo(format!("el aparato rechazó el informe {:#04x}", id))),
        }
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        self.observar()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        let mut llegada = Llegada { informes: core::mem::take(&mut self.pendientes), ..Llegada::default() };
        if numero != AVISO_CANAL {
            return llegada;
        }
        for _ in 0..MAX_PENDIENTES {
            match self.canal.leer() {
                Ok(m) => {
                    if let Some((&ENTRADA, resto)) = m.datos.split_first() {
                        llegada.informes.push(resto.to_vec());
                    }
                }
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    if e != Error::ParCerrado {
                        llegada.notas.push(format!("canal Bluetooth: {} ({:?})", e.nombre(), e));
                    }
                    self.cerrado = true;
                    self.avisos.cancelar(AVISO_CANAL);
                    break;
                }
            }
        }
        llegada
    }

    fn ausente(&self) -> bool {
        self.cerrado
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion::default())
    }
}
