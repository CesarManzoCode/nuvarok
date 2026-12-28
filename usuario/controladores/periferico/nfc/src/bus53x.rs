//! Un PN532 soldado a la placa, por I²C o SPI: las mismas tramas que por serie,
//! precedidas de un byte que dice si el chip tiene algo (I²C) o de la orden de
//! transferencia (SPI, con el bit bajo primero).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::i2c::{AparatoI2c, Tramo as TramoI2c};
use controlador::buses::spi::{AparatoSpi, ModoSpi, Tramo as TramoSpi};
use controlador::{Causa, Fallo};
use nfc::pn53x::{self, Enlace53x, Trama};

use crate::pn533::Energia53x;

const PLAZO_BUS_MS: u32 = 100;
/// En cuánto debe llegar el ACK.
const ACK_MS: u64 = 500;
/// La trama extendida más larga, con su preámbulo.
const MAX_TRAMA: usize = 280;

/// La orden de SPI que precede a cada transferencia.
const SPI_MANDAR: u8 = 0x01;
const SPI_ESTADO: u8 = 0x02;
const SPI_RECIBIR: u8 = 0x03;
/// El bit del byte de estado que dice que hay una trama.
const LISTO: u8 = 0x01;
const SPI_HZ: u32 = 1_000_000;

fn pausa(ms: u32) {
    controlador::espera::pausa_ms(u64::from(ms));
}

/// Cómo viaja una trama por el bus.
pub trait Cable: Send {
    fn despertar(&mut self) -> Result<(), Fallo>;
    fn mandar(&mut self, trama: &[u8]) -> Result<(), Fallo>;
    /// Lo que el chip tenga para entregar; `None` si todavía no tiene nada.
    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo>;
}

pub struct PorI2c(pub Box<dyn AparatoI2c>);

impl Cable for PorI2c {
    fn despertar(&mut self) -> Result<(), Fallo> {
        // El chip sujeta el reloj mientras despierta; basta la primera orden.
        Ok(())
    }

    fn mandar(&mut self, trama: &[u8]) -> Result<(), Fallo> {
        if self.0.escribir(trama, PLAZO_BUS_MS).is_ok() {
            return Ok(());
        }
        // Estaba en reposo: no contesta la primera vez.
        pausa(10);
        self.0.escribir(trama, PLAZO_BUS_MS)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        // Estado y trama salen de una sola lectura.
        let mut b = alloc::vec![0u8; MAX_TRAMA + 1];
        match self.0.transferir(&mut [TramoI2c::Leer(&mut b)], PLAZO_BUS_MS) {
            Ok(()) => {}
            // Ocupado: no reconoce su dirección.
            Err(f) if f.causa == Causa::Rechazado => return Ok(None),
            Err(f) => return Err(f),
        }
        if b.first().is_some_and(|e| e & LISTO != 0) {
            b.remove(0);
            Ok(Some(b))
        } else {
            Ok(None)
        }
    }
}

pub struct PorSpi {
    aparato: Box<dyn AparatoSpi>,
}

impl PorSpi {
    pub fn nuevo(mut aparato: Box<dyn AparatoSpi>) -> Result<PorSpi, Fallo> {
        // El chip habla con el bit bajo primero: se invierte aquí, que sirve con
        // cualquier controlador de SPI.
        let modo = ModoSpi { velocidad: SPI_HZ, polaridad: false, fase: false, bits_por_palabra: 8, primero_bajo: false, ..aparato.modo() };
        aparato.fijar_modo(modo)?;
        if aparato.maximo() <= MAX_TRAMA {
            return Err(Fallo::no_soportado("un PN532 en un SPI que no lleva una trama entera de una vez"));
        }
        Ok(PorSpi { aparato })
    }
}

fn invertidos(datos: &[u8]) -> Vec<u8> {
    datos.iter().map(|b| b.reverse_bits()).collect()
}

impl Cable for PorSpi {
    fn despertar(&mut self) -> Result<(), Fallo> {
        // La selección activa unos milisegundos.
        self.aparato.transferir(&mut [TramoSpi::Escribir(&[0]), TramoSpi::Pausa(2_000)], PLAZO_BUS_MS)
    }

    fn mandar(&mut self, trama: &[u8]) -> Result<(), Fallo> {
        let mut b = alloc::vec![SPI_MANDAR];
        b.extend_from_slice(trama);
        let b = invertidos(&b);
        self.aparato.transferir(&mut [TramoSpi::Escribir(&b)], PLAZO_BUS_MS)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let mut estado = [0u8; 1];
        let pregunta = [SPI_ESTADO.reverse_bits()];
        self.aparato.transferir(&mut [TramoSpi::Escribir(&pregunta), TramoSpi::Leer(&mut estado)], PLAZO_BUS_MS)?;
        // Sin chip la línea queda en unos o en ceros.
        if estado[0].reverse_bits() != LISTO {
            return Ok(None);
        }
        let mut b = alloc::vec![0u8; MAX_TRAMA];
        let orden = [SPI_RECIBIR.reverse_bits()];
        self.aparato.transferir(&mut [TramoSpi::Escribir(&orden), TramoSpi::Leer(&mut b)], PLAZO_BUS_MS)?;
        Ok(Some(invertidos(&b)))
    }
}

pub struct Bus53x<C: Cable> {
    cable: Mutex<C>,
}

fn esperar<C: Cable>(cable: &mut C, limite: Instante) -> Result<Trama, Fallo> {
    loop {
        if let Some(b) = cable.recoger()? {
            match pn53x::leer_trama(&b).0 {
                Some(Ok(t)) => return Ok(t),
                _ => return Err(Fallo::protocolo("llegó una trama rota del PN532")),
            }
        }
        if limite.vencido() {
            return Err(Fallo::plazo("que el PN532 conteste"));
        }
        pausa(2);
    }
}

impl<C: Cable> Bus53x<C> {
    pub fn nuevo(mut cable: C) -> Result<Bus53x<C>, Fallo> {
        cable.despertar()?;
        Ok(Bus53x { cable: Mutex::new(cable) })
    }
}

impl<C: Cable> Enlace53x for Bus53x<C> {
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut cable = self.cable.tomar();
        cable.mandar(&pn53x::trama(codigo, datos))?;
        let limite = Instante::ahora() + Duracion::desde_ms(ACK_MS);
        if esperar(&mut *cable, limite)? != Trama::Ack {
            return Err(Fallo::protocolo("el PN532 no confirmó la orden"));
        }
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        match esperar(&mut *cable, limite) {
            Ok(Trama::Datos(d)) => pn53x::respuesta(codigo, d),
            Ok(_) => Err(Fallo::protocolo("el PN532 no entendió la orden")),
            Err(f) => {
                // Un ACK abandona la orden en curso.
                let _ = cable.mandar(&pn53x::ACK);
                Err(f)
            }
        }
    }
}

impl<C: Cable> Energia53x for Bus53x<C> {
    fn suspender(&self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&self) -> Result<(), Fallo> {
        self.cable.tomar().despertar()
    }

    fn retirar(&self) {}

    fn ausente(&self) -> bool {
        false
    }
}
