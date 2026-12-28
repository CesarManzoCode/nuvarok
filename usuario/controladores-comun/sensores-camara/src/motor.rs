//! Los motores de enfoque de bobina de Dongwoon: DW9714, DW9719 y DW9761. Van
//! en otra dirección de I²C que el sensor y comen de su misma energía.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::Fallo;
use controlador::buses::i2c::AparatoI2c;
use controlador::espera;
use controlador::familias::camara::MotorEnfoque;

const PLAZO_MS: u32 = 200;
const MAXIMO: u32 = 1023;
/// Cuánto baja la lente de una vez al apagar, con 1 ms entre pasos.
const PASO_DE_REPOSO: u32 = 16;

// DW9719 y DW9761.
const INFO: u8 = 0x00;
const CONTROL: u8 = 0x02;
const CORRIENTE: u8 = 0x03;
const MODO: u8 = 0x06;
const FRECUENCIA: u8 = 0x07;
const PRECARGA: u8 = 0x08;
const DESPIERTO: u8 = 0x00;
const DORMIDO: u8 = 0x01;
const SIN_REBOTE: u8 = 0x02;

/// El que declara `SSDB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoMotor {
    Dw9714,
    /// También el DW9761: se distinguen por su identidad.
    Dw9719,
}

impl TipoMotor {
    /// El número de `vcmtype` de `SSDB`; `None` para los que no se saben mover.
    pub fn de_ssdb(n: u8) -> Option<TipoMotor> {
        match n {
            2 => Some(TipoMotor::Dw9714),
            4 => Some(TipoMotor::Dw9719),
            _ => None,
        }
    }
}

pub struct Vcm {
    bus: Box<dyn AparatoI2c>,
    tipo: TipoMotor,
    ruta: String,
    posicion: u32,
    encendido: bool,
}

impl Vcm {
    /// No toca el aparato: todavía puede estar sin energía.
    pub fn nuevo(bus: Box<dyn AparatoI2c>, tipo: TipoMotor, ruta: String) -> Vcm {
        Vcm { bus, tipo, ruta, posicion: 0, encendido: false }
    }

    pub fn describir(&self) -> String {
        format!(
            "motor de enfoque {:?} de {}: {}, posición {}",
            self.tipo,
            self.ruta,
            if self.encendido { "encendido" } else { "apagado" },
            self.posicion
        )
    }

    fn escribir(&self, datos: &[u8]) -> Result<(), Fallo> {
        self.bus.escribir(datos, PLAZO_MS).map_err(|e| e.en(&format!("el motor de enfoque de {}", self.ruta)))
    }

    fn corriente(&self, posicion: u32) -> Result<(), Fallo> {
        let p = posicion.min(MAXIMO) as u16;
        match self.tipo {
            // El valor en los 10 bits altos; la pendiente, sin usar.
            TipoMotor::Dw9714 => self.escribir(&(p << 4).to_be_bytes()),
            TipoMotor::Dw9719 => {
                let [alto, bajo] = p.to_be_bytes();
                self.escribir(&[CORRIENTE, alto, bajo])
            }
        }
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        match self.tipo {
            TipoMotor::Dw9714 => {
                espera::pausa_ms(12);
                Ok(())
            }
            TipoMotor::Dw9719 => {
                // La primera escritura lo despierta y puede no contestarse.
                let _ = self.escribir(&[CONTROL, DESPIERTO]);
                espera::pausa_us(200);
                self.escribir(&[CONTROL, DESPIERTO])?;
                let mut identidad = [0u8];
                self.bus
                    .pedir(&[INFO], &mut identidad, PLAZO_MS)
                    .map_err(|e| e.en(&format!("la identidad del motor de enfoque de {}", self.ruta)))?;
                // Modo de control de la resonancia y su frecuencia.
                let (modo, frecuencia) = match identidad[0] {
                    0xf1 => (0x40, 0x60),
                    0xf4 => {
                        self.escribir(&[PRECARGA, 0x73])?;
                        (0x61, 0x3e)
                    }
                    otro => return Err(Fallo::protocolo(format!("motor de enfoque de {}: identidad {otro:#04x}", self.ruta))),
                };
                self.escribir(&[CONTROL, SIN_REBOTE])?;
                self.escribir(&[MODO, modo])?;
                self.escribir(&[FRECUENCIA, frecuencia])
            }
        }
    }
}

impl MotorEnfoque for Vcm {
    fn ruta(&self) -> String {
        self.ruta.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.preparar()?;
        self.encendido = true;
        self.posicion = 0;
        self.corriente(0)
    }

    fn maximo(&self) -> u32 {
        MAXIMO
    }

    fn posicion(&self) -> u32 {
        self.posicion
    }

    fn mover(&mut self, posicion: u32) -> Result<(), Fallo> {
        let p = posicion.min(MAXIMO);
        if self.encendido {
            self.corriente(p)?;
        }
        self.posicion = p;
        Ok(())
    }

    fn apagar(&mut self) {
        if !self.encendido {
            return;
        }
        let mut p = self.posicion;
        while p > 0 {
            p = p.saturating_sub(PASO_DE_REPOSO);
            // Si no contesta, ya no tiene energía que mover.
            if self.corriente(p).is_err() {
                break;
            }
            espera::pausa_ms(1);
        }
        if self.tipo == TipoMotor::Dw9719 {
            let _ = self.escribir(&[CONTROL, DORMIDO]);
        }
        self.encendido = false;
        self.posicion = 0;
    }
}
