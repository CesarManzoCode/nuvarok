//! Lo que ofrece cualquiera de los tres protocolos, y por dónde habla.

use alloc::string::String;
use alloc::vec::Vec;

use crate::fcc::Metodo;
use crate::tipos::*;

/// El canal de control: mensajes en MBIM y QMI, trozos de texto en AT. Lo pone
/// quien tiene el hardware.
pub trait Canal {
    fn enviar(&mut self, datos: &[u8]) -> R<()>;
    /// Lo siguiente que llegó, esperando como mucho `plazo_ms`; `None` si nada.
    fn recibir(&mut self, plazo_ms: u32) -> R<Option<Vec<u8>>>;
    /// Cuánto cabe en un mensaje hacia el módem.
    fn maximo(&self) -> usize {
        4096
    }
}

/// Las operaciones. Todas esperan su respuesta con un plazo; lo que llegue de
/// paso queda para `eventos`.
pub trait Protocolo: Send {
    fn nombre(&self) -> &'static str;
    /// Abre la sesión con el módem y pide que avise de sus cambios.
    fn iniciar(&mut self) -> R<()>;
    /// La cierra, dejando al módem como estaba.
    fn cerrar(&mut self);
    fn identidad(&mut self) -> R<Identidad>;
    fn sim(&mut self) -> R<EstadoSim>;
    fn pin(&mut self, op: &OpPin) -> R<()>;
    /// `(interruptor físico, encendida por orden)`; con `Some` la cambia antes.
    fn radio(&mut self, encender: Option<bool>) -> R<(bool, bool)>;
    fn registro(&mut self) -> R<InfoRegistro>;
    /// `None`: que elija solo.
    fn registrar(&mut self, operador: Option<&str>) -> R<()>;
    fn buscar_redes(&mut self) -> R<Vec<RedVisible>>;
    fn senal(&mut self) -> R<Senal>;
    fn preferir(&mut self, _p: &Preferencia) -> R<()> {
        Err(ErrorModem::no_soportado("elegir tecnologías o bandas con este protocolo"))
    }
    /// Las bandas que está usando, en texto.
    fn bandas(&mut self) -> R<String> {
        Err(ErrorModem::no_soportado("informar las bandas con este protocolo"))
    }
    /// Acuerda cómo viajan los datos (QMAP o IP desnuda). Devuelve lo que aceptó.
    fn preparar_datos(&mut self, f: &FormatoDatos) -> R<FormatoDatos> {
        Ok(FormatoDatos { qmap: 0, ..*f })
    }
    /// Adjunta el servicio de paquetes y activa el contexto en `sesion`.
    fn conectar(&mut self, sesion: u8, apn: &Apn) -> R<ConfigIp>;
    fn desconectar(&mut self, sesion: u8) -> R<()>;
    fn configuracion(&mut self, sesion: u8) -> R<ConfigIp>;
    fn trafico(&mut self, sesion: u8) -> R<Trafico>;
    fn sms_listar(&mut self) -> R<Vec<SmsGuardado>>;
    /// `pdu` con la dirección del centro (un 0 = el guardado) delante.
    fn sms_enviar(&mut self, pdu: &[u8]) -> R<()>;
    fn sms_borrar(&mut self, indice: u32) -> R<()>;
    /// Abre un canal lógico hacia la aplicación `aid` de la tarjeta.
    fn canal_abrir(&mut self, aid: &[u8]) -> R<u8>;
    /// Manda una APDU por el canal; devuelve los datos seguidos de SW1 SW2.
    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> R<Vec<u8>>;
    fn canal_cerrar(&mut self, canal: u8) -> R<()>;
    /// Quita el bloqueo de radio de fábrica (`fcc`).
    fn desbloquear(&mut self, _metodo: &Metodo) -> R<()> {
        Err(ErrorModem::no_soportado("el desbloqueo FCC de este equipo con este protocolo"))
    }
    /// Procesa lo que haya llegado sin pedirlo y lo devuelve.
    fn eventos(&mut self) -> Vec<Evento>;
    /// Antes de dormir: que el módem no despierte al equipo por avisos, salvo
    /// SMS si `despertar`.
    fn suspender(&mut self, _despertar: bool) -> R<()> {
        Ok(())
    }
    fn reanudar(&mut self) -> R<()> {
        Ok(())
    }
}
