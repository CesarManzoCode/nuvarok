//! Lo que un controlador de tarjetas tiene que saber hacer. El protocolo entero
//! de SD, eMMC y SDIO está en este crate y solo habla con la ranura por aquí:
//! SDHCI, los lectores Realtek y Alcor implementan `Anfitrion` y nada más.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::pci::{Dma, Tramo};

/// Ventanas de voltaje de alimentación, como bits del OCR.
pub mod ocr {
    /// 1,65 a 1,95 V (alimentación de eMMC).
    pub const BAJO: u32 = 1 << 7;
    /// 2,9 a 3,0 V.
    pub const V300: u32 = (1 << 17) | (1 << 18);
    /// 3,2 a 3,4 V.
    pub const V330: u32 = (1 << 20) | (1 << 21);
    /// Todo el intervalo alto, 2,7 a 3,6 V.
    pub const ALTO: u32 = 0x00FF_8000;
}

/// Modos UHS-I que la ranura admite; el bit es el número de función de CMD6.
pub mod uhs {
    pub const SDR12: u32 = 1 << 0;
    pub const SDR25: u32 = 1 << 1;
    pub const SDR50: u32 = 1 << 2;
    pub const SDR104: u32 = 1 << 3;
    pub const DDR50: u32 = 1 << 4;
}

/// Tipos de tarjeta que puede haber en la ranura.
pub mod tipos {
    pub const SD: u8 = 1 << 0;
    pub const MMC: u8 = 1 << 1;
    pub const SDIO: u8 = 1 << 2;
}

/// Líneas de datos en uso.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ancho {
    #[default]
    Uno,
    Cuatro,
    Ocho,
}

impl Ancho {
    pub fn lineas(self) -> u32 {
        match self {
            Ancho::Uno => 1,
            Ancho::Cuatro => 4,
            Ancho::Ocho => 8,
        }
    }
}

/// Temporización del bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modo {
    #[default]
    Antiguo,
    SdAlta,
    MmcAlta,
    Sdr12,
    Sdr25,
    Sdr50,
    Sdr104,
    Ddr50,
    Ddr52,
    Hs200,
    Hs400,
    /// HS400 con la tarjeta dando el estrobo también para las respuestas.
    Hs400Es,
}

impl Modo {
    pub fn nombre(self) -> &'static str {
        match self {
            Modo::Antiguo => "velocidad inicial",
            Modo::SdAlta => "SD alta velocidad",
            Modo::MmcAlta => "eMMC alta velocidad",
            Modo::Sdr12 => "UHS-I SDR12",
            Modo::Sdr25 => "UHS-I SDR25",
            Modo::Sdr50 => "UHS-I SDR50",
            Modo::Sdr104 => "UHS-I SDR104",
            Modo::Ddr50 => "UHS-I DDR50",
            Modo::Ddr52 => "DDR52",
            Modo::Hs200 => "HS200",
            Modo::Hs400 => "HS400",
            Modo::Hs400Es => "HS400 con estrobo mejorado",
        }
    }

    /// Datos en los dos flancos del reloj.
    pub fn doble(self) -> bool {
        matches!(self, Modo::Ddr50 | Modo::Ddr52 | Modo::Hs400 | Modo::Hs400Es)
    }
}

/// Voltaje de las señales.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Senal {
    #[default]
    V330,
    V180,
    V120,
}

/// Lo que sabe hacer la ranura.
#[derive(Clone, Copy, Debug)]
pub struct Capacidades {
    /// Ventanas de alimentación (`ocr`).
    pub ocr: u32,
    pub reloj_min: u32,
    pub reloj_max: u32,
    pub cuatro: bool,
    pub ocho: bool,
    /// Alta velocidad de SD (50 MHz) y de eMMC (52 MHz).
    pub alta: bool,
    /// Modos `uhs`.
    pub uhs: u32,
    pub ddr52: bool,
    pub hs200: bool,
    pub hs400: bool,
    pub hs400es: bool,
    pub senal_180: bool,
    pub senal_120: bool,
    /// Corriente que da a 1,8 V, en mA.
    pub corriente_180: u32,
    /// Bloques de 512 bytes por orden de datos, como mucho.
    pub bloques: u32,
    /// Límites de una lista DMA; con `tramos` en 0 no hay DMA.
    pub tramos: u32,
    pub bytes_tramo: u32,
    pub alineacion: u32,
    pub frontera: u64,
    /// Envía CMD12 por sí mismo tras el último bloque.
    pub cmd12: bool,
    /// Admite transferencias precedidas por CMD23.
    pub cmd23: bool,
    /// La tarjeta se puede sacar.
    pub extraible: bool,
    /// Puede pasar una SD Express a PCIe.
    pub express: bool,
    /// Tiene motor de cola de órdenes (CQHCI).
    pub cola: bool,
    /// El motor de cola usa direcciones de 64 bits.
    pub cola_larga: bool,
    /// Sus descriptores de datos miden 12 bytes y no 16.
    pub cola_corta: bool,
    /// `tipos` que admite la ranura.
    pub tipos: u8,
}

impl Default for Capacidades {
    fn default() -> Capacidades {
        Capacidades {
            ocr: ocr::V330,
            reloj_min: 400_000,
            reloj_max: 25_000_000,
            cuatro: false,
            ocho: false,
            alta: false,
            uhs: 0,
            ddr52: false,
            hs200: false,
            hs400: false,
            hs400es: false,
            senal_180: false,
            senal_120: false,
            corriente_180: 0,
            bloques: 128,
            tramos: 0,
            bytes_tramo: 4096,
            alineacion: 512,
            frontera: 0,
            cmd12: false,
            cmd23: true,
            extraible: true,
            express: false,
            cola: false,
            cola_larga: false,
            cola_corta: false,
            tipos: tipos::SD | tipos::MMC | tipos::SDIO,
        }
    }
}

/// Forma de la respuesta a una orden.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Formato {
    #[default]
    Nada,
    R1,
    /// R1 y la tarjeta mantiene DAT0 bajo mientras trabaja.
    R1b,
    /// 136 bits: CID o CSD.
    R2,
    /// OCR, sin CRC.
    R3,
    /// OCR de SDIO, sin CRC.
    R4,
    R5,
    R6,
    R7,
}

/// Una orden del bus.
#[derive(Clone, Copy, Debug, Default)]
pub struct Comando {
    pub indice: u8,
    pub argumento: u32,
    pub formato: Formato,
    /// Bytes por bloque; 0 si no mueve datos.
    pub bloque: u16,
    pub bloques: u32,
    /// El anfitrión envía CMD12 al terminar los datos (solo si `cmd12`).
    pub detener: bool,
    /// Plazo de la respuesta y de los datos o de la espera ocupada.
    pub plazo_ms: u32,
}

/// Los datos de una orden.
pub enum Carga<'a> {
    Nada,
    Leer(&'a mut [u8]),
    Escribir(&'a [u8]),
    /// Directo a la memoria; solo si la ranura tiene DMA.
    LeerDma(&'a [Tramo]),
    EscribirDma(&'a [Tramo]),
}

impl Carga<'_> {
    pub fn lee(&self) -> bool {
        matches!(self, Carga::Leer(_) | Carga::LeerDma(_))
    }
}

/// Por qué falló una orden en el bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// La tarjeta no contestó la orden.
    SinRespuesta,
    /// CRC, bit final o índice de la respuesta equivocados.
    Respuesta,
    /// CRC o bit final de los datos.
    Datos,
    /// Los datos no llegaron o la tarjeta siguió ocupada.
    Plazo,
    Dma,
    SinTarjeta,
    /// El controlador no hizo lo suyo.
    Anfitrion,
}

#[derive(Clone, Debug)]
pub struct ErrorBus {
    pub clase: Clase,
    /// Orden, registro y valor con que falló.
    pub texto: String,
}

impl ErrorBus {
    pub fn nuevo(clase: Clase, texto: impl Into<String>) -> ErrorBus {
        ErrorBus { clase, texto: texto.into() }
    }

    /// Vale la pena repetir la orden tras recuperar el bus.
    pub fn pasajero(&self) -> bool {
        matches!(self.clase, Clase::Respuesta | Clase::Datos | Clase::Plazo | Clase::SinRespuesta | Clase::Dma)
    }

    /// Indica ruido en el bus: tras varios seguidos conviene ir más despacio.
    pub fn de_senal(&self) -> bool {
        matches!(self.clase, Clase::Respuesta | Clase::Datos)
    }
}

/// Lo que la ranura notó al atender un aviso o al revisarla.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sucesos {
    pub cambio_tarjeta: bool,
    /// La tarjeta SDIO pide atención. El anfitrión la deja enmascarada.
    pub tarjeta_pide: bool,
    /// El motor de cola tiene algo.
    pub cola: bool,
    /// Errores del bus mientras trabajaba la cola.
    pub error_cola: bool,
    pub interrupciones: u32,
}

/// Una ranura para tarjeta, o el zócalo de una eMMC soldada.
pub trait Anfitrion: Send {
    /// Chip y ranura, para mostrar.
    fn nombre(&self) -> String;
    fn capacidades(&self) -> Capacidades;
    /// Registros y contadores, para mostrar. No espera.
    fn describir(&self) -> Vec<String>;
    /// Dominio DMA del aparato, si la ranura mueve datos así.
    fn dma(&self) -> Option<Dma> {
        None
    }

    /// Alimenta la tarjeta con una de las ventanas de `ventanas`, con señales a
    /// 3,3 V (o 1,8 V si no puede otra cosa), reloj parado, una línea y
    /// temporización antigua.
    fn encender(&mut self, ventanas: u32) -> Result<(), Fallo>;
    fn apagar(&mut self) -> Result<(), Fallo>;
    /// Pone el reloj en `hz` como mucho y devuelve el que quedó; 0 lo para.
    fn reloj(&mut self, hz: u32) -> Result<u32, Fallo>;
    fn ancho(&mut self, ancho: Ancho) -> Result<(), Fallo>;
    fn modo(&mut self, modo: Modo) -> Result<(), Fallo>;
    fn senal(&mut self, senal: Senal) -> Result<(), Fallo>;
    /// Intensidad de salida de la ranura que acompaña a la de la tarjeta (tipo
    /// B = 0, A = 1, C = 2, D = 3).
    fn fuerza(&mut self, _tipo: u8) {}
    /// `Some(true)` mientras la tarjeta mantiene DAT0 bajo; `None` si la ranura
    /// no lo puede ver.
    fn ocupada(&mut self) -> Option<bool> {
        None
    }

    fn ejecutar(&mut self, comando: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus>;
    /// Busca el punto de muestreo con la orden `orden` (CMD19 o CMD21).
    fn afinar(&mut self, orden: u8, modo: Modo, ancho: Ancho) -> Result<(), ErrorBus>;
    /// Deja el controlador listo para otra orden tras un error.
    fn recuperar(&mut self) -> Result<(), Fallo>;

    /// Hay tarjeta en la ranura.
    fn presente(&mut self) -> bool;
    /// El seguro de escritura de la tarjeta está puesto.
    fn protegida(&mut self) -> bool {
        false
    }
    /// Deja pasar o calla la interrupción que pide la tarjeta.
    fn interrupcion_tarjeta(&mut self, _si: bool) {}
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Sucesos;
    fn revisar(&mut self) -> Sucesos;

    /// Pasa a PCIe una tarjeta SD Express; `true` si la ranura quedó cedida.
    fn express(&mut self, _senal_120: bool) -> Result<bool, Fallo> {
        Ok(false)
    }

    /// Registros del motor de cola (CQHCI), desplazados desde su base.
    fn cola_leer(&mut self, _d: usize) -> u32 {
        0
    }
    fn cola_escribir(&mut self, _d: usize, _valor: u32) {}
    /// Prepara el controlador para que el motor de cola mueva los datos, o lo
    /// devuelve a las órdenes sueltas.
    fn modo_cola(&mut self, _si: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la cola de órdenes en esta ranura"))
    }

    fn suspender(&mut self) -> Vec<String>;
    /// Vuelve a programar el controlador; la tarjeta queda por identificar.
    fn reanudar(&mut self) -> Result<Vec<String>, Fallo>;
    /// Para el reloj o la alimentación interna cuando no hay trabajo.
    fn reposar(&mut self, _si: bool) {}
    /// El controlador dejó de responder.
    fn ausente(&self) -> bool;
}
