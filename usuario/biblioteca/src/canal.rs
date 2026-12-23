//! Mensajes por canales: bytes y manijas, llamadas con respuesta y excepciones.
//!
//! # Manijas en los mensajes
//! - `escribir_duplicando` envía copias de manijas que el emisor conserva.
//! - `escribir_moviendo` entrega manijas que dejan de ser del emisor: si el
//!   envío falla, el error las devuelve.
//! - Al leer, cada manija recibida llega como `ManijaRecibida` con su dueño,
//!   su tipo y sus derechos.
//!
//! # Llamadas con respuesta
//! Los primeros 4 bytes de cada mensaje de `CanalLlamar` son el identificador
//! de transacción: el núcleo lo pone en la petición, y quien responde debe
//! copiarlo a su respuesta. Esta capa lo maneja sola: `llamar` agrega y quita
//! esos 4 bytes; el servidor recibe una `Peticion` con su `id` y responde con
//! `responder`.

use alloc::vec;
use alloc::vec::Vec;
use core::mem;
use core::ptr;

use comun::llamadas::{
    self as interfaz, Instante, MANIJA_DUPLICAR, MANIJA_MOVER, MAX_BYTES_MENSAJE,
    MAX_MANIJAS_MENSAJE, ManijaEnMensaje, MensajeExcepcion, TipoObjeto, senales,
};

use crate::llamada::{self, Error};
use crate::manija::{Canal, Excepcion, Hilo, Manija, tipo_desde_u32};
use crate::medir;

/// Bytes de respuesta que `llamar` está dispuesto a recibir.
pub const CAPACIDAD_RESPUESTA: usize = 16 * 1024;
/// Manijas de respuesta que `llamar` está dispuesto a recibir.
pub const MANIJAS_RESPUESTA: usize = 16;

/// Una manija recibida en un mensaje.
#[derive(Debug)]
pub struct ManijaRecibida {
    /// La manija, con dueño.
    pub manija: Manija,
    /// Tipo del objeto (`None` si el núcleo mandó un tipo desconocido).
    pub tipo: Option<TipoObjeto>,
    /// Derechos con los que llegó.
    pub derechos: u32,
}

/// Un mensaje recibido: bytes y manijas.
#[derive(Debug)]
pub struct Mensaje {
    pub datos: Vec<u8>,
    pub manijas: Vec<ManijaRecibida>,
}

/// Una petición recibida por un servidor de `CanalLlamar`.
#[derive(Debug)]
pub struct Peticion {
    /// Identificador de transacción: va en la respuesta (`responder`).
    pub id: u32,
    /// Bytes de la petición, sin el identificador.
    pub datos: Vec<u8>,
    pub manijas: Vec<ManijaRecibida>,
}

/// Manija que se envía conservándola (una copia viaja con los derechos dados).
#[derive(Clone, Copy, Debug)]
pub struct Adjunto<'a> {
    pub manija: &'a Manija,
    /// Derechos de la copia (`derechos::MISMOS` = los mismos; nunca más de los que tiene).
    pub derechos: u32,
}

impl<'a> Adjunto<'a> {
    /// Envía una copia con los mismos derechos.
    pub fn igual(manija: &'a Manija) -> Adjunto<'a> {
        Adjunto {
            manija,
            derechos: interfaz::derechos::MISMOS,
        }
    }
}

/// Error de un envío que movía manijas: las devuelve a su dueño.
#[derive(Debug)]
pub struct ErrorEnvio {
    pub error: Error,
    pub manijas: Vec<Manija>,
}

/// Una excepción de un hilo, tal como llega por un canal de excepciones.
#[derive(Debug)]
pub struct EventoExcepcion {
    pub mensaje: MensajeExcepcion,
    /// El hilo detenido por la excepción.
    pub hilo: Hilo,
    /// El hilo sigue detenido hasta soltar esta manija; antes se puede marcar
    /// resuelta (`Excepcion::resolver`) tras corregir su estado.
    pub excepcion: Excepcion,
}

/// Convierte lo recibido por el núcleo en un `Mensaje`.
fn construir(mut datos: Vec<u8>, bytes: usize, recibidas: &[ManijaEnMensaje]) -> Mensaje {
    datos.truncate(bytes);
    let manijas = recibidas
        .iter()
        .map(|m| ManijaRecibida {
            // SEGURIDAD: el núcleo acaba de crear esta manija en este proceso
            // para este mensaje y nadie más la conoce.
            manija: unsafe { Manija::desde_bruto(m.manija) },
            tipo: tipo_desde_u32(m.tipo),
            derechos: m.derechos,
        })
        .collect();
    Mensaje { datos, manijas }
}

/// Entradas de envío para manijas que se duplican.
fn entradas_duplicar(adjuntas: &[Adjunto<'_>]) -> Vec<ManijaEnMensaje> {
    adjuntas
        .iter()
        .map(|a| ManijaEnMensaje {
            manija: a.manija.en_bruto(),
            operacion: MANIJA_DUPLICAR,
            derechos: a.derechos,
            tipo: 0,
        })
        .collect()
}

/// Entradas de envío para manijas que se mueven.
fn entradas_mover(manijas: &[Manija]) -> Vec<ManijaEnMensaje> {
    manijas
        .iter()
        .map(|m| ManijaEnMensaje {
            manija: m.en_bruto(),
            operacion: MANIJA_MOVER,
            derechos: interfaz::derechos::MISMOS,
            tipo: 0,
        })
        .collect()
}

impl Canal {
    /// Envía bytes.
    pub fn escribir(&self, datos: &[u8]) -> Result<(), Error> {
        llamada::canal_escribir(self.en_bruto(), datos, &[])
    }

    /// Envía bytes y copias de manijas; el emisor conserva las suyas.
    pub fn escribir_duplicando(&self, datos: &[u8], adjuntas: &[Adjunto<'_>]) -> Result<(), Error> {
        llamada::canal_escribir(self.en_bruto(), datos, &entradas_duplicar(adjuntas))
    }

    /// Envía bytes y entrega las manijas: dejan de ser de este proceso. Si el
    /// envío falla, las devuelve en el error.
    pub fn escribir_moviendo(&self, datos: &[u8], manijas: Vec<Manija>) -> Result<(), ErrorEnvio> {
        let entradas = entradas_mover(&manijas);
        match llamada::canal_escribir(self.en_bruto(), datos, &entradas) {
            Ok(()) => {
                // Las manijas ya salieron de este proceso: soltarlas sin cerrarlas.
                for manija in manijas {
                    let _ = manija.soltar_sin_cerrar();
                }
                Ok(())
            }
            Err(error) => Err(ErrorEnvio { error, manijas }),
        }
    }

    /// Lee un mensaje sin esperar. `DebeEsperar` si no hay ninguno.
    pub fn leer(&self) -> Result<Mensaje, Error> {
        let mut bytes = vec![0u8; 256];
        let mut manijas = vec![ManijaEnMensaje::default(); 4];
        loop {
            match llamada::canal_leer(self.en_bruto(), &mut bytes, &mut manijas) {
                Ok((n_bytes, n_manijas)) => {
                    let recibidas = manijas.get(..n_manijas).ok_or(Error::Interno)?;
                    return Ok(construir(bytes, n_bytes, recibidas));
                }
                Err(e) if e.es_bufer_chico() => {
                    let (necesarios, necesarias) = (e.bytes_canal(), e.manijas_canal());
                    if necesarios > MAX_BYTES_MENSAJE || necesarias > MAX_MANIJAS_MENSAJE {
                        return Err(Error::Interno);
                    }
                    if necesarios <= bytes.len() && necesarias <= manijas.len() {
                        // El núcleo dice que no cabe pero lo ofrecido alcanza: no se repite.
                        return Err(Error::BuferChico);
                    }
                    bytes.resize(necesarios.max(bytes.len()), 0);
                    manijas.resize(necesarias.max(manijas.len()), ManijaEnMensaje::default());
                }
                Err(e) => return Err(e.error),
            }
        }
    }

    /// Espera un mensaje hasta el plazo (instante monotónico absoluto).
    /// `ParCerrado` si el otro extremo se cerró sin dejar mensajes.
    pub fn esperar_mensaje(&self, plazo: Instante) -> Result<Mensaje, Error> {
        loop {
            match self.leer() {
                Err(Error::DebeEsperar) => {
                    let observadas =
                        self.esperar(senales::LEGIBLE | senales::PAR_CERRADO, plazo)?;
                    if observadas & senales::LEGIBLE == 0 && observadas & senales::PAR_CERRADO != 0
                    {
                        return Err(Error::ParCerrado);
                    }
                }
                otro => return otro,
            }
        }
    }

    /// Envía una petición y espera su respuesta. La respuesta debe caber en
    /// `CAPACIDAD_RESPUESTA` bytes y `MANIJAS_RESPUESTA` manijas.
    pub fn llamar(&self, datos: &[u8], plazo: Instante) -> Result<Mensaje, Error> {
        self.llamar_con_capacidad(datos, &[], CAPACIDAD_RESPUESTA, MANIJAS_RESPUESTA, plazo)
    }

    /// Como `llamar`, enviando también copias de manijas.
    pub fn llamar_con_manijas(
        &self,
        datos: &[u8],
        adjuntas: &[Adjunto<'_>],
        plazo: Instante,
    ) -> Result<Mensaje, Error> {
        self.llamar_con_capacidad(
            datos,
            adjuntas,
            CAPACIDAD_RESPUESTA,
            MANIJAS_RESPUESTA,
            plazo,
        )
    }

    /// Como `llamar`, con la capacidad de respuesta que se pida.
    pub fn llamar_con_capacidad(
        &self,
        datos: &[u8],
        adjuntas: &[Adjunto<'_>],
        capacidad_bytes: usize,
        capacidad_manijas: usize,
        plazo: Instante,
    ) -> Result<Mensaje, Error> {
        let mut envio = Vec::with_capacity(4 + datos.len());
        envio.extend_from_slice(&[0u8; 4]);
        envio.extend_from_slice(datos);
        let entradas = entradas_duplicar(adjuntas);
        let mut recibo = vec![0u8; capacidad_bytes.saturating_add(4)];
        let mut manijas = vec![ManijaEnMensaje::default(); capacidad_manijas];
        let (n_bytes, n_manijas) = llamada::canal_llamar(
            self.en_bruto(),
            &envio,
            &entradas,
            &mut recibo,
            &mut manijas,
            plazo,
        )?;
        let recibidas = manijas.get(..n_manijas).ok_or(Error::Interno)?;
        let mut mensaje = construir(recibo, n_bytes, recibidas);
        if mensaje.datos.len() < 4 {
            return Err(Error::FormatoInvalido);
        }
        mensaje.datos.drain(..4);
        Ok(mensaje)
    }

    /// Lee una petición de `CanalLlamar` sin esperar.
    pub fn leer_peticion(&self) -> Result<Peticion, Error> {
        let mensaje = self.leer()?;
        self.recibida(separar_peticion(mensaje)?)
    }

    /// Espera una petición de `CanalLlamar` hasta el plazo.
    pub fn esperar_peticion(&self, plazo: Instante) -> Result<Peticion, Error> {
        let mensaje = self.esperar_mensaje(plazo)?;
        self.recibida(separar_peticion(mensaje)?)
    }

    /// Todos los protocolos empiezan por la operación (`u32`): con ella se mide
    /// cuánto tarda cada una hasta su respuesta.
    fn recibida(&self, p: Peticion) -> Result<Peticion, Error> {
        if medir::activa() {
            let operacion = p.datos.first_chunk::<4>().map_or(0, |b| u32::from_le_bytes(*b));
            medir::peticion(self.en_bruto(), p.id, operacion);
        }
        Ok(p)
    }

    /// Responde una petición con el mismo identificador de transacción.
    pub fn responder(&self, id: u32, datos: &[u8]) -> Result<(), Error> {
        medir::respuesta(self.en_bruto(), id);
        self.escribir(&con_identificador(id, datos))
    }

    /// Responde una petición entregando manijas; si falla, las devuelve.
    pub fn responder_con_manijas(
        &self,
        id: u32,
        datos: &[u8],
        manijas: Vec<Manija>,
    ) -> Result<(), ErrorEnvio> {
        medir::respuesta(self.en_bruto(), id);
        self.escribir_moviendo(&con_identificador(id, datos), manijas)
    }

    /// Espera una excepción de un canal de excepciones (de un hilo, proceso o grupo).
    pub fn esperar_excepcion(&self, plazo: Instante) -> Result<EventoExcepcion, Error> {
        let mensaje = self.esperar_mensaje(plazo)?;
        if mensaje.datos.len() < mem::size_of::<MensajeExcepcion>() {
            return Err(Error::FormatoInvalido);
        }
        // SEGURIDAD: se comprobó que hay bytes de sobra; `MensajeExcepcion` es
        // `repr(C)` y solo tiene enteros, así que cualquier contenido es válido;
        // la lectura no exige alineación.
        let datos =
            unsafe { ptr::read_unaligned(mensaje.datos.as_ptr() as *const MensajeExcepcion) };
        let mut manijas = mensaje.manijas.into_iter();
        let (Some(hilo), Some(excepcion)) = (manijas.next(), manijas.next()) else {
            return Err(Error::FormatoInvalido);
        };
        if hilo.tipo != Some(TipoObjeto::Hilo) || excepcion.tipo != Some(TipoObjeto::Excepcion) {
            return Err(Error::TipoIncorrecto);
        }
        Ok(EventoExcepcion {
            mensaje: datos,
            hilo: Hilo::desde_manija(hilo.manija),
            excepcion: Excepcion::desde_manija(excepcion.manija),
        })
    }
}

/// Antepone el identificador de transacción a los bytes de una respuesta.
fn con_identificador(id: u32, datos: &[u8]) -> Vec<u8> {
    let mut mensaje = Vec::with_capacity(4 + datos.len());
    mensaje.extend_from_slice(&id.to_ne_bytes());
    mensaje.extend_from_slice(datos);
    mensaje
}

/// Separa el identificador de transacción de una petición.
fn separar_peticion(mut mensaje: Mensaje) -> Result<Peticion, Error> {
    let Some(cabecera) = mensaje.datos.get(..4) else {
        return Err(Error::FormatoInvalido);
    };
    let id = u32::from_ne_bytes([cabecera[0], cabecera[1], cabecera[2], cabecera[3]]);
    mensaje.datos.drain(..4);
    Ok(Peticion {
        id,
        datos: mensaje.datos,
        manijas: mensaje.manijas,
    })
}
