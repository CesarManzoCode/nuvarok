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

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::arch::asm;
use core::mem::{self, MaybeUninit};
use core::ptr;

use comun::llamadas::{
    self as interfaz, Instante, MANIJA_DUPLICAR, MANIJA_MOVER, MAX_BYTES_MENSAJE,
    MAX_MANIJAS_MENSAJE, ManijaEnMensaje, MensajeExcepcion, TipoObjeto, modo_espera, senales,
};

use crate::llamada::{self, Error};
use crate::manija::{Canal, Excepcion, Hilo, Manija, Puerto, tipo_desde_u32};
use crate::medir;

/// Bytes de respuesta que `llamar` está dispuesto a recibir.
pub const CAPACIDAD_RESPUESTA: usize = 16 * 1024;
/// Manijas de respuesta que `llamar` está dispuesto a recibir.
pub const MANIJAS_RESPUESTA: usize = 16;

/// Bytes de un mensaje, con su identificador, que se envían y se reciben por la
/// pila sin reservar memoria.
const EN_PILA: usize = 1024;

/// Lugar en la pila, sin iniciar, para lo que se recibe.
type Pila = [MaybeUninit<u8>; EN_PILA];
type PilaManijas = [MaybeUninit<ManijaEnMensaje>; MAX_MANIJAS_MENSAJE];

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

/// Deja en cero lo que se recibió, ya copiado a su `Vec`. Un mensaje puede traer
/// una clave, y el servicio que la borra solo ve ese `Vec`.
fn borrar_copia(copia: &mut [MaybeUninit<u8>]) {
    let inicio = copia.as_mut_ptr();
    // SEGURIDAD: escribe solo dentro de `copia`, que admite cualquier byte. El
    // ensamblador vacío puede leer esa memoria, así el compilador no quita la
    // escritura aunque nadie más la lea.
    unsafe {
        ptr::write_bytes(inicio, 0, copia.len());
        asm!("/* {} */", in(reg) inicio, options(nostack, preserves_flags));
    }
}

/// Convierte lo recibido por el núcleo en un `Mensaje`.
fn construir(datos: &[u8], recibidas: &[ManijaEnMensaje]) -> Mensaje {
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
    Mensaje { datos: datos.to_vec(), manijas }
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

    /// Como `escribir`, pero con el canal lleno espera lugar hasta `plazo`.
    pub fn escribir_esperando(&self, datos: &[u8], plazo: Instante) -> Result<(), Error> {
        loop {
            match self.escribir(datos) {
                Err(Error::DebeEsperar) => match self.esperar(senales::ESCRIBIBLE | senales::PAR_CERRADO, plazo) {
                    Ok(_) | Err(Error::Interrumpido) => {}
                    Err(e) => return Err(e),
                },
                otro => return otro,
            }
        }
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
        self.recibir(construir)
    }

    /// Lee un mensaje sin esperar y lo entrega a `armar` desde el búfer en que
    /// llegó: la pila, o memoria a su medida si no cabe en ella.
    #[inline(never)]
    fn recibir<R>(&self, armar: fn(&[u8], &[ManijaEnMensaje]) -> R) -> Result<R, Error> {
        let mut pila: Pila = [const { MaybeUninit::uninit() }; EN_PILA];
        let mut manijas: PilaManijas = [const { MaybeUninit::uninit() }; MAX_MANIJAS_MENSAJE];
        let mut grande: Vec<u8> = Vec::new();
        loop {
            let bytes = if grande.capacity() == 0 {
                &mut pila[..]
            } else {
                grande.spare_capacity_mut()
            };
            let capacidad = bytes.len();
            match llamada::canal_leer_en(self.en_bruto(), bytes, &mut manijas) {
                Ok((datos, recibidas)) => {
                    let largo = datos.len();
                    let armado = armar(datos, recibidas);
                    let copia = if grande.capacity() == 0 {
                        &mut pila[..largo]
                    } else {
                        &mut grande.spare_capacity_mut()[..largo]
                    };
                    borrar_copia(copia);
                    return Ok(armado);
                }
                Err(e) if e.es_bufer_chico() => {
                    let necesarios = e.bytes_canal();
                    if necesarios > MAX_BYTES_MENSAJE || e.manijas_canal() > MAX_MANIJAS_MENSAJE {
                        return Err(Error::Interno);
                    }
                    if necesarios <= capacidad {
                        // El núcleo dice que no cabe pero lo ofrecido alcanza: no se repite.
                        return Err(Error::BuferChico);
                    }
                    grande = Vec::with_capacity(necesarios);
                }
                Err(e) => return Err(e.error),
            }
        }
    }

    /// Espera un mensaje hasta el plazo (instante monotónico absoluto).
    /// `ParCerrado` si el otro extremo se cerró sin dejar mensajes.
    pub fn esperar_mensaje(&self, plazo: Instante) -> Result<Mensaje, Error> {
        self.esperar_con(plazo, Canal::leer)
    }

    /// Repite `leer` hasta que haya un mensaje o venza el plazo.
    fn esperar_con<R>(&self, plazo: Instante, leer: fn(&Canal) -> Result<R, Error>) -> Result<R, Error> {
        loop {
            match leer(self) {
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
        let entradas = entradas_duplicar(adjuntas);
        let capacidad = capacidad_bytes.saturating_add(4);
        let mut pila: Pila = [const { MaybeUninit::uninit() }; EN_PILA];
        let mut grande: Vec<u8> = Vec::new();
        let recibo = if capacidad <= EN_PILA {
            &mut pila[..capacidad]
        } else {
            grande.reserve_exact(capacidad);
            &mut grande.spare_capacity_mut()[..capacidad]
        };
        let mut manijas: PilaManijas = [const { MaybeUninit::uninit() }; MAX_MANIJAS_MENSAJE];
        let manijas = &mut manijas[..capacidad_manijas.min(MAX_MANIJAS_MENSAJE)];
        let (bytes, recibidas) = con_identificador(0, datos, move |envio| {
            llamada::canal_llamar_en(self.en_bruto(), envio, &entradas, recibo, manijas, plazo)
        })?;
        let respuesta = separar_peticion(bytes, recibidas)?;
        Ok(Mensaje {
            datos: respuesta.datos,
            manijas: respuesta.manijas,
        })
    }

    /// Lee una petición de `CanalLlamar` sin esperar.
    pub fn leer_peticion(&self) -> Result<Peticion, Error> {
        self.recibida(self.recibir(separar_peticion)??)
    }

    /// Espera una petición de `CanalLlamar` hasta el plazo.
    pub fn esperar_peticion(&self, plazo: Instante) -> Result<Peticion, Error> {
        self.esperar_con(plazo, Canal::leer_peticion)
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

    /// Manda una petición que nadie va a esperar: quien la atiende no la contesta
    /// (`SIN_RESPUESTA`). `DebeEsperar` si el canal está lleno.
    pub fn pedir_sin_respuesta(&self, datos: &[u8]) -> Result<(), Error> {
        con_identificador(SIN_RESPUESTA, datos, |mensaje| self.escribir(mensaje))
    }

    /// Se atendió una petición que no se contesta.
    pub fn atendida_sin_respuesta(&self, id: u32) {
        medir::respuesta(self.en_bruto(), id);
    }

    /// Responde una petición con el mismo identificador de transacción.
    pub fn responder(&self, id: u32, datos: &[u8]) -> Result<(), Error> {
        medir::respuesta(self.en_bruto(), id);
        con_identificador(id, datos, |mensaje| self.escribir(mensaje))
    }

    /// Responde una petición entregando manijas; si falla, las devuelve.
    pub fn responder_con_manijas(
        &self,
        id: u32,
        datos: &[u8],
        manijas: Vec<Manija>,
    ) -> Result<(), ErrorEnvio> {
        medir::respuesta(self.en_bruto(), id);
        con_identificador(id, datos, |mensaje| self.escribir_moviendo(mensaje, manijas))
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

/// Mensajes que un `Buzon` guarda como mucho: quien lleva tantos sin leer no lee.
const TOPE_BUZON: usize = 4096;

/// Un canal al que se le manda sin esperar: lo que no cabe queda aquí, en
/// orden. Quien lo tiene llama a `vaciar_buzones` antes de dormir.
#[derive(Debug)]
pub struct Buzon {
    pub canal: Canal,
    cola: VecDeque<Vec<u8>>,
}

impl Buzon {
    pub fn nuevo(canal: Canal) -> Buzon {
        Buzon { canal, cola: VecDeque::new() }
    }

    /// Manda o guarda. `ParCerrado` si ya no hay quien lo reciba y
    /// `DebeEsperar` si el buzón está en su tope y el mensaje se pierde.
    pub fn enviar(&mut self, datos: &[u8]) -> Result<(), Error> {
        self.vaciar()?;
        if self.cola.is_empty() {
            match self.canal.escribir(datos) {
                Err(Error::DebeEsperar) => {}
                otro => return otro,
            }
        }
        if self.cola.len() >= TOPE_BUZON {
            return Err(Error::DebeEsperar);
        }
        self.cola.push_back(datos.to_vec());
        Ok(())
    }

    /// Manda en orden lo que quepa. `ParCerrado` suelta lo pendiente.
    pub fn vaciar(&mut self) -> Result<(), Error> {
        while let Some(m) = self.cola.front() {
            match self.canal.escribir(m) {
                Err(Error::DebeEsperar) => break,
                Err(Error::ParCerrado) => {
                    self.cola.clear();
                    return Err(Error::ParCerrado);
                }
                // Entregado, o un mensaje que nunca se podrá mandar.
                _ => drop(self.cola.pop_front()),
            }
        }
        Ok(())
    }

    pub fn pendiente(&self) -> bool {
        !self.cola.is_empty()
    }
}

/// Vacía lo que quepa y pide que `puerto` despierte con `clave` cuando alguno de
/// los que quedan con algo admita más. La clave es solo para esto.
pub fn vaciar_buzones<'a>(puerto: &Puerto, clave: u64, buzones: impl Iterator<Item = &'a mut Buzon>) {
    let mut cancelado = false;
    for b in buzones {
        if b.vaciar().is_ok() && b.pendiente() {
            if !cancelado {
                let _ = puerto.cancelar_espera(clave);
                cancelado = true;
            }
            let _ = puerto.observar(&b.canal, clave, senales::ESCRIBIBLE | senales::PAR_CERRADO, modo_espera::UNA_VEZ);
        }
    }
}

/// Llama a `enviar` con el identificador de transacción seguido de los bytes.
/// Identificador de una petición que no espera respuesta; el núcleo no lo da a ninguna.
pub const SIN_RESPUESTA: u32 = 0;

fn con_identificador<R>(id: u32, datos: &[u8], enviar: impl FnOnce(&[u8]) -> R) -> R {
    let id = id.to_ne_bytes();
    let largo = id.len() + datos.len();
    if largo <= EN_PILA {
        let mut pila: Pila = [const { MaybeUninit::uninit() }; EN_PILA];
        let (cabeza, resto) = pila[..largo].split_at_mut(id.len());
        cabeza.write_copy_of_slice(&id);
        resto.write_copy_of_slice(datos);
        // SEGURIDAD: se acaban de escribir los `largo` primeros bytes de `pila`.
        return enviar(unsafe { core::slice::from_raw_parts(pila.as_ptr().cast::<u8>(), largo) });
    }
    let mut mensaje = Vec::with_capacity(largo);
    mensaje.extend_from_slice(&id);
    mensaje.extend_from_slice(datos);
    enviar(&mensaje)
}

/// Separa el identificador de transacción de lo recibido.
fn separar_peticion(bytes: &[u8], recibidas: &[ManijaEnMensaje]) -> Result<Peticion, Error> {
    let Some((id, datos)) = bytes.split_first_chunk::<4>() else {
        // Las manijas ya son de este proceso: se cierran al soltar el mensaje.
        drop(construir(bytes, recibidas));
        return Err(Error::FormatoInvalido);
    };
    let Mensaje { datos, manijas } = construir(datos, recibidas);
    Ok(Peticion {
        id: u32::from_ne_bytes(*id),
        datos,
        manijas,
    })
}
