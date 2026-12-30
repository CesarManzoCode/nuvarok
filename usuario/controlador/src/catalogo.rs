//! El protocolo del servicio `catalogo` y su cliente.
//!
//! El catálogo sabe qué módulo le toca a cada aparato y entrega módulos y
//! firmware. Se le habla por un canal con `CanalLlamar`:
//!
//! ```text
//! petición  | operación u32 | opciones u32 | cuerpo … |
//! respuesta | estado i32    | valor u32    | cuerpo … |   (estado = 0 o -(Error))
//! ```
//!
//! | Operación | Cuerpo | Respuesta |
//! |---|---|---|
//! | `CONSULTAR` | `Identidad` | `valor` candidatos, el mejor primero |
//! | `MODULO` | nombre | su `.so` en una memoria de solo lectura |
//! | `FIRMWARE` | nombre | el contenido, en una memoria de solo lectura, y su largo (u64) |
//! | `CONECTAR` | un canal | ese canal queda como otra conexión |
//! | `ABRIR` | GUID de la partición de arranque (16, o ceros) y un canal | queda como fuente de discos |
//! | `FIN` | — | no habrá más fuentes que las dadas |
//! | `ESTADO` | — | texto con todo lo que sabe |
//!
//! Con un fallo, el cuerpo es su texto completo. `CONSULTAR`, `CONECTAR` y
//! `ESTADO` se contestan enseguida. `MODULO` y `FIRMWARE` de algo que está en el
//! paquete que falta por abrir esperan a que se abra o se sepa que no se puede;
//! con `opcion::SIN_ESPERA` fallan. `ABRIR` y `FIN` son solo de la primera
//! conexión.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::{Adjunto, Mensaje};
use nv::interfaz::{Instante, PLAZO_INFINITO, TipoObjeto, resultado};
use nv::sinc::Mutex;
use nv::{Canal, Error, Memoria};
use paquete_controladores::indice::Candidato;

use crate::fallo::{Causa, Con, Fallo};
use crate::firmware::FuenteFirmware;
use crate::reglas::Identidad;

/// Nombre del canal del servicio (`papel::CANAL`), también en el mensaje inicial
/// de quien recibe una conexión con él.
pub const NOMBRE_CANAL: &str = "catalogo";
/// El archivo del servicio en el paquete de arranque.
pub const ARCHIVO: &str = "catalogo.elf";

pub mod operacion {
    pub const CONSULTAR: u32 = 1;
    pub const MODULO: u32 = 2;
    pub const FIRMWARE: u32 = 3;
    pub const CONECTAR: u32 = 4;
    pub const ABRIR: u32 = 5;
    pub const FIN: u32 = 6;
    pub const ESTADO: u32 = 7;
}

pub mod opcion {
    /// En `MODULO` y `FIRMWARE`: fallar en vez de esperar a un paquete.
    pub const SIN_ESPERA: u32 = 1;
    /// En `ABRIR`: el canal es del servicio `disco` o del servicio `usb`.
    pub const DE_DISCO: u32 = 1;
    pub const DE_USB: u32 = 2;
}

/// Bytes de la cabecera de una petición y de una respuesta.
pub const LARGO_CABECERA: usize = 8;
/// Candidatos que se contestan como mucho.
pub const MAX_CANDIDATOS: usize = 32;
/// Cuánto se espera lo que se contesta enseguida.
const PLAZO_S: u64 = 10;

/// De dónde se leen los paquetes que no vienen en el mensaje inicial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fuente {
    Disco,
    Usb,
}

/// Arma una petición o una respuesta.
pub fn armar(primero: u32, segundo: u32, cuerpo: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(LARGO_CABECERA + cuerpo.len());
    b.extend_from_slice(&primero.to_le_bytes());
    b.extend_from_slice(&segundo.to_le_bytes());
    b.extend_from_slice(cuerpo);
    b
}

/// Deshace `armar`.
pub fn partir(bytes: &[u8]) -> Option<(u32, u32, &[u8])> {
    let (cabecera, cuerpo) = bytes.split_at_checked(LARGO_CABECERA)?;
    let (a, b) = cabecera.split_at(4);
    Some((u32::from_le_bytes(a.try_into().ok()?), u32::from_le_bytes(b.try_into().ok()?), cuerpo))
}

/// Los candidatos como cuerpo de la respuesta a `CONSULTAR`.
pub fn escribir_candidatos(lista: &[Candidato]) -> Vec<u8> {
    let mut b = Vec::new();
    for c in lista {
        b.extend_from_slice(&c.puntos.to_le_bytes());
        b.extend_from_slice(&c.preferencia.to_le_bytes());
        b.extend_from_slice(&c.dato.to_le_bytes());
        for t in [&c.familia, &c.modulo] {
            // Los dos caben en su ficha: menos de 256 bytes.
            b.push(t.len().min(255) as u8);
            b.extend_from_slice(&t.as_bytes()[..t.len().min(255)]);
        }
    }
    b
}

fn leer_candidatos(cantidad: u32, mut b: &[u8]) -> Option<Vec<Candidato>> {
    fn tomar<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (este, resto) = b.split_at_checked(n)?;
        *b = resto;
        Some(este)
    }
    fn texto(b: &mut &[u8]) -> Option<String> {
        let largo = usize::from(*tomar(b, 1)?.first()?);
        Some(String::from(core::str::from_utf8(tomar(b, largo)?).ok()?))
    }
    let mut lista = Vec::new();
    for _ in 0..cantidad {
        lista.push(Candidato {
            puntos: u32::from_le_bytes(tomar(&mut b, 4)?.try_into().ok()?),
            preferencia: i16::from_le_bytes(tomar(&mut b, 2)?.try_into().ok()?),
            dato: u64::from_le_bytes(tomar(&mut b, 8)?.try_into().ok()?),
            familia: texto(&mut b)?,
            modulo: texto(&mut b)?,
        });
    }
    Some(lista)
}

/// Una conexión con el servicio. La pueden usar varios hilos a la vez.
pub struct Cliente {
    canal: Canal,
    /// Lo ya contestado de cada aparato: el índice, una vez puesto, no cambia, y cada
    /// aparato que aparece hace mirar otra vez toda la lista.
    sabidos: Mutex<BTreeMap<Vec<u8>, Vec<Candidato>>>,
}

impl core::fmt::Debug for Cliente {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Cliente").field("canal", &self.canal).finish_non_exhaustive()
    }
}

/// Cuántos aparatos distintos se recuerdan.
const MAX_SABIDOS: usize = 1024;

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, sabidos: Mutex::new(BTreeMap::new()) }
    }

    fn llamar(&self, op: u32, opciones: u32, cuerpo: &[u8], canal: Option<&Canal>, plazo: Instante) -> Result<(u32, Vec<u8>, Mensaje), Fallo> {
        let peticion = armar(op, opciones, cuerpo);
        let adjuntas: Vec<Adjunto<'_>> = canal.iter().map(|c| Adjunto::igual(c.manija())).collect();
        let mut mensaje = self
            .canal
            .llamar_con_manijas(&peticion, &adjuntas, plazo)
            .con("preguntarle al catálogo de controladores (CanalLlamar)")?;
        let datos = core::mem::take(&mut mensaje.datos);
        let (estado, valor, cuerpo) =
            partir(&datos).ok_or_else(|| Fallo::protocolo("el catálogo de controladores contestó menos que una cabecera"))?;
        let estado = estado as i32;
        if estado != 0 {
            let error = match resultado(i64::from(estado)) {
                Err(e) => e,
                Ok(_) => Error::FormatoInvalido,
            };
            let causa = if op == operacion::FIRMWARE && error == Error::NoEncontrado { Causa::FaltaFirmware } else { Causa::Sistema(error) };
            return Err(Fallo::nuevo(causa, String::from_utf8_lossy(cuerpo)));
        }
        Ok((valor, cuerpo.to_vec(), mensaje))
    }

    fn enseguida() -> Instante {
        nv::tiempo::plazo_en(nv::tiempo::Duracion::desde_s(PLAZO_S))
    }

    /// Los módulos que sirven para un aparato, el mejor primero.
    pub fn candidatos(&self, id: &Identidad) -> Result<Vec<Candidato>, Fallo> {
        let clave = id.a_bytes();
        if let Some(c) = self.sabidos.tomar().get(&clave[..]) {
            return Ok(c.clone());
        }
        let (cantidad, cuerpo, _) = self.llamar(operacion::CONSULTAR, 0, &clave, None, Self::enseguida())?;
        let lista = leer_candidatos(cantidad, &cuerpo)
            .ok_or_else(|| Fallo::protocolo("la lista de candidatos del catálogo está mal formada"))?;
        let mut sabidos = self.sabidos.tomar();
        if sabidos.len() < MAX_SABIDOS {
            sabidos.insert(clave.to_vec(), lista.clone());
        }
        Ok(lista)
    }

    fn contenido(&self, op: u32, nombre: &str, esperar: bool) -> Result<(Memoria, Vec<u8>), Fallo> {
        let (opciones, plazo) = if esperar { (0, PLAZO_INFINITO) } else { (opcion::SIN_ESPERA, Self::enseguida()) };
        let (_, cuerpo, mut mensaje) = self.llamar(op, opciones, nombre.as_bytes(), None, plazo)?;
        match mensaje.manijas.pop() {
            Some(m) if m.tipo == Some(TipoObjeto::Memoria) => Ok((Memoria::desde_manija(m.manija), cuerpo)),
            _ => Err(Fallo::protocolo(format!("el catálogo contestó «{}» sin su contenido", nombre))),
        }
    }

    /// El archivo de un módulo.
    pub fn modulo(&self, nombre: &str, esperar: bool) -> Result<Memoria, Fallo> {
        self.contenido(operacion::MODULO, nombre, esperar).map(|(m, _)| m)
    }

    /// Un firmware en una memoria de solo lectura, y cuántos bytes mide.
    pub fn firmware(&self, nombre: &str, esperar: bool) -> Result<(Memoria, u64), Fallo> {
        let (memoria, cuerpo) = self.contenido(operacion::FIRMWARE, nombre, esperar)?;
        let largo = cuerpo.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
        match largo {
            Some(l) => Ok((memoria, l)),
            None => Err(Fallo::protocolo(format!("el catálogo no dijo cuánto mide «{}»", nombre))),
        }
    }

    /// Abre otra conexión, para dársela a otro programa.
    pub fn conectar_canal(&self) -> Result<Canal, Fallo> {
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        self.llamar(operacion::CONECTAR, 0, &[], Some(&suyo), Self::enseguida())?;
        Ok(nuestro)
    }

    /// Le da un servicio donde buscar el paquete con todo. `particion`: el GUID
    /// de la partición de la que se arrancó, si se sabe.
    pub fn abrir(&self, fuente: Fuente, canal: &Canal, particion: Option<[u8; 16]>) -> Result<(), Fallo> {
        let de = match fuente {
            Fuente::Disco => opcion::DE_DISCO,
            Fuente::Usb => opcion::DE_USB,
        };
        self.llamar(operacion::ABRIR, de, &particion.unwrap_or([0; 16]), Some(canal), Self::enseguida()).map(|_| ())
    }

    /// No se le darán más fuentes: lo que no aparezca en estas, no está.
    pub fn fin(&self) -> Result<(), Fallo> {
        self.llamar(operacion::FIN, 0, &[], None, Self::enseguida()).map(|_| ())
    }

    /// Todo lo que sabe, en texto; y si ya abrió el paquete con todo.
    pub fn estado(&self) -> Result<(bool, String), Fallo> {
        let (abierto, cuerpo, _) = self.llamar(operacion::ESTADO, 0, &[], None, Self::enseguida())?;
        Ok((abierto != 0, String::from(String::from_utf8_lossy(&cuerpo))))
    }
}

impl FuenteFirmware for Cliente {
    fn leer(&self, nombre: &str, esperar: bool) -> Result<Vec<u8>, Fallo> {
        let (memoria, largo) = self.firmware(nombre, esperar)?;
        let que = format!("leer el firmware «{}»", nombre);
        let largo = usize::try_from(largo).map_err(|_| Fallo::sistema(&que, Error::FueraDeRango))?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(largo).map_err(|_| Fallo::sistema(&que, Error::SinMemoria))?;
        bytes.resize(largo, 0);
        memoria.leer(0, &mut bytes).con(&que)?;
        Ok(bytes)
    }
}
