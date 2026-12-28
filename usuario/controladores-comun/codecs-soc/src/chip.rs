//! Lo que cada chip sabe hacer. Lo común (volumen pedido, enlaces abiertos,
//! suspensión, informe) lo pone `motor::Codec`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::sonido::{Enlace, EnlaceDigital, EnlaceI2s, Sentido, TipoPunto};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};

use crate::acceso::Acceso;
use crate::maquina::Maquina;

/// Lo que el chip recibe además de sus registros.
pub struct Entorno {
    pub firmware: Firmware,
    pub diario: Diario,
    /// Los nombres ACPI del aparato, o «soundwire/FFFF:PPPP».
    pub ids: Vec<String>,
    /// Cuál es entre los iguales: la dirección I²C o el número único SoundWire.
    pub indice: u8,
    pub maquina: Maquina,
}

/// Una salida o entrada de un chip.
#[derive(Clone, Copy, Debug)]
pub struct DefPunto {
    pub sentido: Sentido,
    pub tipo: TipoPunto,
    pub nombre: &'static str,
    pub canales: u8,
    /// El puerto de datos SoundWire por el que van sus muestras; 0 fuera de SoundWire.
    pub puerto_sdw: u8,
}

impl DefPunto {
    pub const fn salida(tipo: TipoPunto, nombre: &'static str, canales: u8, puerto_sdw: u8) -> DefPunto {
        DefPunto { sentido: Sentido::Salida, tipo, nombre, canales, puerto_sdw }
    }

    pub const fn entrada(tipo: TipoPunto, nombre: &'static str, canales: u8, puerto_sdw: u8) -> DefPunto {
        DefPunto { sentido: Sentido::Entrada, tipo, nombre, canales, puerto_sdw }
    }
}

/// Lo que dice la detección de la clavija.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clavija {
    pub auriculares: bool,
    pub microfono: bool,
}

/// Las frecuencias y profundidades que acepta, como en `Modo`.
#[derive(Clone, Copy, Debug)]
pub struct Admite {
    pub frecuencias: &'static [u32],
    pub profundidades: &'static [u32],
}

pub const A_48K: Admite = Admite { frecuencias: &[48_000], profundidades: &[16, 24] };
pub const CORRIENTES: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };

pub trait Chip: Send {
    fn nombre(&self) -> String;

    fn puntos(&self) -> &[DefPunto];

    /// `true` si es un amplificador suelto.
    fn es_amplificador(&self) -> bool {
        false
    }

    fn admite(&self) -> Admite {
        CORRIENTES
    }

    /// Si sus puertos SoundWire tienen máquina de preparación.
    fn prepara_puertos(&self) -> bool {
        true
    }

    /// Identifica el chip, lo reinicia, lo deja en su estado de trabajo (con su
    /// firmware y calibración) y todo apagado. Se llama también al reanudar.
    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo>;

    /// Relojes, formato y ranuras para el enlace por el que va a sonar un punto.
    fn configurar(&mut self, a: &Acceso, punto: usize, enlace: &Enlace, e: &mut Entorno) -> Result<(), Fallo>;

    /// Enciende o apaga el camino de un punto.
    fn activar(&mut self, a: &Acceso, punto: usize, si: bool, e: &mut Entorno) -> Result<(), Fallo>;

    /// Si quedó algo para más tarde (un encendido que espera a que corran los
    /// relojes del enlace): dentro de cuántos milisegundos volver a intentarlo.
    fn pendiente(&self) -> Option<u64> {
        None
    }

    /// Lo intenta otra vez. Un error es que ya no se va a intentar más.
    fn reintentar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        let _ = (a, e);
        Ok(())
    }

    /// Volumen (0..=100) y silencio; devuelve las décimas de decibelio.
    fn volumen(&mut self, a: &Acceso, punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo>;

    /// La detección de clavija, en los que la tienen.
    fn clavija(&mut self, a: &Acceso) -> Result<Option<Clavija>, Fallo> {
        let _ = a;
        Ok(None)
    }

    /// Lo pendiente de su interrupción: la borra.
    fn atender_interrupcion(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        let _ = (a, e);
        Ok(())
    }

    /// Consumo mínimo antes de dormir.
    fn apagar(&mut self, a: &Acceso) -> Result<(), Fallo> {
        let _ = a;
        Ok(())
    }

    /// Registros que se muestran en el informe.
    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        &[]
    }
}

/// El enlace I²S de un flujo, o un fallo si el chip recibió otro.
pub fn i2s(enlace: &Enlace) -> Result<&EnlaceI2s, Fallo> {
    match &enlace.digital {
        EnlaceDigital::I2s(x) => Ok(x),
        otro => Err(Fallo::protocolo(format!("el códec esperaba un enlace I²S y recibió {:?}", otro))),
    }
}

/// El fallo de una combinación de reloj y formato que el chip no puede hacer.
pub fn sin_reloj(chip: &str, enlace: &EnlaceI2s, frecuencia: u32) -> Fallo {
    Fallo::no_soportado(&format!(
        "en el {}: {} Hz con reloj maestro de {} Hz y de bit de {} Hz",
        chip, frecuencia, enlace.reloj_maestro_hz, enlace.reloj_bit_hz
    ))
}

// --- Volumen ------------------------------------------------------------------------------------

/// Cómo cuenta los decibelios un campo de volumen.
#[derive(Clone, Copy, Debug)]
pub struct Escala {
    /// Valor del registro a 0 dB.
    pub cero: i32,
    /// Valor del registro más bajo que se usa.
    pub minimo: i32,
    /// Centésimas de dB por unidad del registro (negativo si atenúa al subir).
    pub paso: i32,
}

/// Cuánto baja como mucho el volumen antes del silencio, en centésimas de dB.
const RECORRIDO: i32 = 6400;

impl Escala {
    /// El valor de registro y las décimas de dB para un volumen de 0 a 100, sin
    /// pasar de 0 dB.
    pub fn crudo(&self, volumen: u32) -> (u32, i32) {
        if self.paso == 0 {
            return (self.cero.max(0) as u32, 0);
        }
        let desde_minimo = (self.cero - self.minimo).saturating_mul(self.paso).abs();
        let recorrido = desde_minimo.min(RECORRIDO);
        let pasos = recorrido / self.paso.abs();
        let v = volumen.min(100) as i32;
        // Pasos por debajo de 0 dB.
        let abajo = (pasos * (100 - v) + 50) / 100;
        let crudo = if self.paso > 0 { self.cero - abajo } else { self.cero + abajo };
        (crudo.max(0) as u32, -(abajo * self.paso.abs()) / 10)
    }
}
