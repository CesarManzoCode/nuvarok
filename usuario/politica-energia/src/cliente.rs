//! Cliente del servicio `politica-energia`: cada orden del protocolo como una
//! función, sobre un canal con el servicio.

use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::interfaz::Instante;
use nv::tiempo::Duracion;
use nv::{Canal, Error, ParEventos};

use crate::protocolo::{self, Aviso, Estado, accion, clave, orden};

/// Cuánto espera el cliente una respuesta. El servicio responde al momento;
/// solo tarda si está ejecutando una suspensión.
pub const ESPERA_RESPUESTA: Duracion = Duracion::desde_s(30);

/// Un canal con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
}

/// Una inhibición viva: dura mientras exista este valor.
#[derive(Debug)]
pub struct Inhibicion {
    /// Identificador que le dio el servicio.
    pub id: u64,
    /// Lo que impide (`inhibe::*`).
    pub que: u32,
    /// El extremo que conserva quien inhibe; al soltarlo, el servicio quita
    /// la inhibición.
    _extremo: ParEventos,
}

/// Una suscripción a los avisos del servicio.
#[derive(Debug)]
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    /// Espera el próximo aviso hasta el plazo (instante monotónico absoluto).
    pub fn esperar(&self, plazo: Instante) -> Result<Aviso, Error> {
        let mensaje = self.canal.esperar_mensaje(plazo)?;
        Aviso::leer(&mensaje.datos).ok_or(Error::FormatoInvalido)
    }

    /// El próximo aviso si ya llegó.
    pub fn leer(&self) -> Result<Aviso, Error> {
        let mensaje = self.canal.leer()?;
        Aviso::leer(&mensaje.datos).ok_or(Error::FormatoInvalido)
    }

    /// El canal de la suscripción (para esperarlo junto con otras cosas).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

impl Cliente {
    /// Un cliente sobre un canal ya conectado al servicio.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    /// El canal con el servicio.
    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Envía una orden y devuelve el valor y los bytes extra de la respuesta.
    fn llamar(&self, orden: u32, a: u32, b: u64, adjuntas: &[Adjunto<'_>]) -> Result<(u64, Vec<u8>), Error> {
        let peticion = protocolo::peticion(orden, a, b);
        let plazo = nv::tiempo::plazo_en(ESPERA_RESPUESTA);
        let respuesta = self.canal.llamar_con_manijas(&peticion, adjuntas, plazo)?;
        let (valor, extra) = protocolo::leer_respuesta(&respuesta.datos)?;
        Ok((valor, Vec::from(extra)))
    }

    /// Configuración y estado del servicio.
    pub fn estado(&self) -> Result<Estado, Error> {
        let (_, extra) = self.llamar(orden::ESTADO, 0, 0, &[])?;
        Estado::leer(&extra).ok_or(Error::FormatoInvalido)
    }

    /// Cambia una clave (`clave::*`). Las que tocan la frecuencia se aplican
    /// al momento; si el núcleo las rechaza, nada cambia y vuelve su error.
    pub fn fijar(&self, clave: u32, valor: u64) -> Result<(), Error> {
        self.llamar(orden::FIJAR, clave, valor, &[]).map(|_| ())
    }

    /// Valor de una clave.
    pub fn leer(&self, clave: u32) -> Result<u64, Error> {
        self.llamar(orden::LEER, clave, 0, &[]).map(|(valor, _)| valor)
    }

    /// Elige el perfil (`perfil::*`).
    pub fn perfil(&self, perfil: u64) -> Result<(), Error> {
        self.fijar(clave::PERFIL, perfil)
    }

    /// Avisa que el usuario hizo algo (teclado, ratón…): reinicia la cuenta de inactividad.
    pub fn actividad(&self) -> Result<(), Error> {
        self.llamar(orden::ACTIVIDAD, 0, 0, &[]).map(|_| ())
    }

    /// Ejecuta una acción (`accion::*`) ya. Con `forzar` no mira las
    /// inhibiciones; sin él, una inhibida devuelve `Ocupado`. `APAGAR` y
    /// `REINICIAR` solo vuelven si fallan; `SUSPENDER` vuelve al despertar.
    pub fn accion(&self, accion: u64, forzar: bool) -> Result<(), Error> {
        let a = u32::try_from(accion).map_err(|_| Error::FueraDeRango)?;
        self.llamar(orden::ACCION, a, u64::from(forzar), &[]).map(|_| ())
    }

    /// Bloquea la sesión: avisa a los suscritos. Atajo de `accion(BLOQUEAR)`.
    pub fn bloquear(&self) -> Result<(), Error> {
        self.accion(accion::BLOQUEAR, false)
    }

    /// Impide lo que diga `que` (`inhibe::*`) mientras viva la `Inhibicion`.
    pub fn inhibir(&self, que: u32) -> Result<Inhibicion, Error> {
        let (propio, para_servicio) = ParEventos::crear()?;
        let (id, _) = self.llamar(orden::INHIBIR, que, 0, &[Adjunto::igual(&para_servicio)])?;
        drop(para_servicio);
        Ok(Inhibicion { id, que, _extremo: propio })
    }

    /// Recibe los avisos del servicio (perfil, bloquear, acciones, reanudado).
    pub fn suscribir(&self) -> Result<Suscripcion, Error> {
        let (propio, para_servicio) = Canal::crear()?;
        self.llamar(orden::SUSCRIBIR, 0, 0, &[Adjunto::igual(&para_servicio)])?;
        drop(para_servicio);
        Ok(Suscripcion { canal: propio })
    }

    /// Le da al servicio la conexión con el servicio `hibernar` (el extremo
    /// `canal`, que se entrega): con `ESTADO_SUSPENSION` = 4, suspender hiberna
    /// por ella.
    pub fn hibernador(&self, canal: Canal) -> Result<(), Error> {
        self.llamar(orden::HIBERNADOR, 0, 0, &[Adjunto::igual(&canal)])?;
        drop(canal);
        Ok(())
    }

    /// Abre otro canal con el servicio, para dárselo a otro programa.
    pub fn conectar(&self) -> Result<Cliente, Error> {
        let (propio, para_servicio) = Canal::crear()?;
        self.llamar(orden::CONECTAR, 0, 0, &[Adjunto::igual(&para_servicio)])?;
        drop(para_servicio);
        Ok(Cliente { canal: propio })
    }
}
