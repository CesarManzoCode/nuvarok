//! Lo que comparten las partes del módulo: acceso a los registros
//! por bloque de la gráfica, memoria que ve la gráfica, y los errores. La base
//! (`base`) implementa `Registros` y `MemoriaVideo`; las demás solo usan estos
//! tipos. El modo, las superficies y los errores son los de la familia `video`.

use alloc::string::String;
use alloc::vec::Vec;

pub use controlador::familias::video::{AudioMonitor, FormatoPixel, Modo, Motor, Superficie};
pub use atom::Registros as RegistrosAbsolutos;
pub use pantalla::{Falla, R};

use crate::dcn::generacion::{self, Generacion};

/// Los bloques de la gráfica con registros propios. Las bases de cada segmento
/// salen de la tabla de descubrimiento de la propia gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bloque {
    /// Gráficos y cómputo (GC 9.3).
    Gc,
    /// Concentrador de memoria (MMHUB 1.5).
    Mmhub,
    Athub,
    Hdp,
    /// Manejador de interrupciones (OSSSYS 4.3).
    Osssys,
    Sdma0,
    /// Procesador de seguridad (PSP, MP0 12.0.1).
    Mp0,
    /// Procesador de energía (SMU, MP1 12.0.1).
    Mp1,
    /// Pantalla (DCN 2.1).
    Dmu,
    Nbif,
    Clka,
    Clkb,
    Thm,
    Smuio,
    Df,
    Fuse,
    /// Video comprimido (VCN), con el JPEG.
    Vcn,
}

/// Lo que se espera girando antes de dormir: despertar cuesta parecido.
const GIRO_US: u64 = 30;
/// Cada cuánto se mira lo que tarda más.
const SIESTA_US: u64 = 60;

/// Registros de la gráfica. `segmento` es el índice de base del registro
/// (`BASE_IDX`) y `registro`, su desplazamiento en palabras de 32 bits dentro
/// del segmento. Lo que no cabe en el BAR va por el índice indirecto.
pub trait Registros: RegistrosAbsolutos {
    fn leer(&self, bloque: Bloque, segmento: usize, registro: u32) -> u32;
    fn escribir(&self, bloque: Bloque, segmento: usize, registro: u32, valor: u32);
    /// Campana (doorbell) de 32 y de 64 bits, por índice en palabras de 32 bits.
    fn campana32(&self, indice: u32, valor: u32);
    fn campana64(&self, indice: u32, valor: u64);
    /// Duerme sin gastar procesador; puede volver algo tarde.
    fn dormir_us(&self, us: u64);
    /// Reloj monotónico en nanosegundos, para calcular cuánto falta.
    fn ahora_ns(&self) -> u64;

    /// Con qué motor de pantalla se habla.
    fn generacion(&self) -> &Generacion {
        &generacion::CEZANNE
    }

    /// Cambia solo los bits de `mascara` (el valor ya desplazado).
    fn cambiar(&self, bloque: Bloque, segmento: usize, registro: u32, mascara: u32, valor: u32) {
        let v = self.leer(bloque, segmento, registro);
        self.escribir(bloque, segmento, registro, (v & !mascara) | (valor & mascara));
    }

    /// Espera a que `registro & mascara == valor`; al vencer el plazo, el error
    /// dice qué se esperaba y lo último leído.
    fn esperar(&self, que: &str, bloque: Bloque, segmento: usize, registro: u32, mascara: u32, valor: u32, plazo_us: u64) -> R<u32> {
        let desde = self.ahora_ns();
        loop {
            let pasado = (self.ahora_ns() - desde) / 1000;
            let v = self.leer(bloque, segmento, registro);
            if v & mascara == valor {
                return Ok(v);
            }
            if pasado >= plazo_us {
                return Err(Falla::nueva(alloc::format!(
                    "{}: {:?}[{}]+{:#x} & {:#x} no llegó a {:#x} en {} us; quedó en {:#x}",
                    que, bloque, segmento, registro, mascara, valor, plazo_us, v
                )));
            }
            self.descansar(pasado);
        }
    }

    /// Entre dos miradas a algo que se espera desde hace `pasado` µs: gira si acaba de
    /// empezar y después duerme, que lo largo no ocupe un hilo.
    fn descansar(&self, pasado: u64) {
        if pasado < GIRO_US { self.pausa_us(5) } else { self.dormir_us(SIESTA_US) }
    }
}

/// Dónde vive un bloque de memoria de la gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// Memoria reservada para la gráfica (la única que lee la pantalla).
    Video,
    /// Memoria del sistema fijada en el dominio de DMA y mapeada por la GART.
    Sistema,
}

/// Memoria que ven la gráfica y el procesador. Se suelta al soltarla.
pub trait Bufer {
    fn clase(&self) -> Clase;
    fn largo(&self) -> usize;
    /// Dirección en el espacio de la gráfica (MC), lo que se pone en registros,
    /// anillos y superficies.
    fn direccion(&self) -> u64;
    /// Dirección de bus (sin GART) de la primera página, si es de sistema y contigua.
    fn direccion_bus(&self) -> Option<u64>;
    /// Dónde la ve este proceso.
    fn puntero(&self) -> *mut u8;
}

/// De dónde sale la memoria de la gráfica.
pub trait MemoriaVideo {
    /// Memoria en cero, alineada a `alineacion` (potencia de dos, al menos 4096).
    fn reservar(&self, clase: Clase, largo: usize, alineacion: usize) -> R<alloc::boxed::Box<dyn Bufer>>;
    /// Lleva a la memoria lo que el procesador escribió y descarta lo que la
    /// gráfica tenga leído de antes (HDP). Antes de tocar una campana.
    fn vaciar_hdp(&self);
    /// Base y largo de la memoria de video en el espacio de la gráfica.
    fn rango_video(&self) -> (u64, u64);
}

/// Un archivo de microcódigo.
#[derive(Clone, Debug)]
pub struct Microcodigo {
    /// Nombre sin el del chip ni extensión: `asd`, `ce`, `dmcub`, `me`, `mec`, `pfp`, `rlc`, `sdma`, `ta`.
    pub nombre: String,
    pub datos: Vec<u8>,
}

/// Un trabajo enviado a un anillo: termina cuando la gráfica escribe este
/// número (o uno mayor) en la valla del anillo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Valla(pub u64);

/// Un anillo de órdenes en marcha. `gpu` lo implementa; `aceleracion` y
/// `dibujo` arman los paquetes de cada motor y los mandan por aquí.
pub trait Anillo {
    fn motor(&self) -> Motor;
    /// Manda un búfer de órdenes (IB) de `palabras` palabras de 32 bits en la
    /// dirección `ib` del espacio `vmid` (0 = el del manejador). El anillo pone
    /// lo que va alrededor: vaciados de caché, cambio de espacio, la valla y la
    /// campana. El IB cumple el relleno que pide el motor.
    fn enviar(&self, ib: u64, palabras: u32, vmid: u32) -> R<Valla>;
    fn terminada(&self, valla: Valla) -> bool;
    /// Espera la valla; al vencer el plazo, el error trae el estado del motor
    /// (punteros del anillo, registros de estado y fallo de memoria si hubo).
    fn esperar(&self, valla: Valla, plazo_us: u64) -> R<()>;
}

/// Un espacio de direcciones propio de un cliente en la gráfica (un VMID con
/// sus tablas): lo que un programa manda solo alcanza lo que se le mapeó.
pub trait EspacioGpu {
    fn vmid(&self) -> u32;
    /// Mapea `bufer` entero en `direccion` (alineada a 4096).
    fn mapear(&self, direccion: u64, bufer: &dyn Bufer, escribir: bool, ejecutar: bool) -> R<()>;
    fn desmapear(&self, direccion: u64, largo: u64) -> R<()>;
}
