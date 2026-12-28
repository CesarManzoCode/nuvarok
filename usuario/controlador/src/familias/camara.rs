//! Cámaras, capturadoras y sintonizadores de TV.
//!
//! La usa el servicio `camara`, desde un solo hilo. Hay cuatro formas de ser un
//! controlador de esta familia, y uno puede ser varias:
//! - **Cámara completa** (UVC): `camaras`, controles y flujo, con los métodos de
//!   `ControladorCamara`.
//! - **Piezas de una cámara** (portátiles con procesador de imagen): el
//!   receptor CSI-2 (`como_receptor`), el sensor por I²C (`como_sensor`), su
//!   motor de enfoque (`como_motor`) y quien le da energía (`como_energia`) son
//!   aparatos distintos. El servicio los junta por lo que dice el ACPI y los
//!   presenta como una cámara más.
//! - **Sintonizador de TV** (`sintonizador`).
//!
//! # El flujo
//! `preparar` elige el modo y dice cuánto mide un cuadro; el servicio reserva
//! los búferes (`Bufer`) y llama a `iniciar`. El controlador los llena y cada
//! uno sale con un `Suceso::Cuadro`: desde ahí es del servicio, hasta que
//! `devolver` lo entrega otra vez. `detener` los suelta todos.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr;

use biblioteca as nv;
use biblioteca::Memoria;
use biblioteca::interfaz::{Paquete, mapeo};

use crate::fallo::{Con, Fallo};
use crate::familias::Comun;
use crate::modulo::Familia;
use crate::smbios::Equipo;

/// La familia, para `modulo!`.
pub struct Camara;

impl Familia for Camara {
    const NOMBRE: &'static str = "camara";
    type Controlador = Box<dyn ControladorCamara>;
}

// --- Formatos -------------------------------------------------------------------------------

/// El color del primer píxel de la primera línea y del que le sigue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdenBayer {
    Rggb,
    Grbg,
    Gbrg,
    Bggr,
    /// Un sensor sin filtro de color (infrarrojo).
    Mono,
}

/// Cómo van en memoria las muestras de un sensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Empaquetado {
    /// 8 bits en un byte; más, en 16 bits little-endian, en los bits bajos.
    Suelto,
    /// Como en CSI-2: de 10 bits, cuatro píxeles en cinco bytes; de 12, dos en tres.
    Mipi,
    /// El CIO2 de Intel: 25 píxeles de 10 bits en 32 bytes.
    Ipu3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Yuy2,
    Uyvy,
    /// Un plano de brillo y otro de color intercalado, a la mitad en los dos sentidos.
    Nv12,
    /// Como `Nv12` con el color en orden V, U.
    Nv21,
    I420,
    /// Como `I420` con V antes que U.
    Yv12,
    Rgb24,
    Bgr24,
    /// B, G, R y un byte sin uso: el de la pantalla.
    Bgrx32,
    Gris8,
    /// 16 bits little-endian con la muestra en los bits altos o bajos según `bits`.
    Gris16 { bits: u8 },
    /// Distancia en milímetros, 16 bits.
    Profundidad16,
    Mjpeg,
    H264,
    H265,
    Bayer { orden: OrdenBayer, bits: u8, empaquetado: Empaquetado },
    /// Uno que se pasa tal cual, por su código de cuatro letras.
    Otro(u32),
}

impl Formato {
    pub fn comprimido(self) -> bool {
        matches!(self, Formato::Mjpeg | Formato::H264 | Formato::H265)
    }

    /// Bytes de una línea del primer plano sin relleno; `None` si es comprimido
    /// o no se conoce.
    pub fn linea(self, ancho: u32) -> Option<usize> {
        let a = usize::try_from(ancho).ok()?;
        match self {
            Formato::Yuy2 | Formato::Uyvy | Formato::Gris16 { .. } | Formato::Profundidad16 => a.checked_mul(2),
            Formato::Nv12 | Formato::Nv21 | Formato::I420 | Formato::Yv12 | Formato::Gris8 => Some(a),
            Formato::Rgb24 | Formato::Bgr24 => a.checked_mul(3),
            Formato::Bgrx32 => a.checked_mul(4),
            Formato::Bayer { bits, empaquetado, .. } => match empaquetado {
                Empaquetado::Suelto if bits <= 8 => Some(a),
                Empaquetado::Suelto => a.checked_mul(2),
                Empaquetado::Mipi => a.checked_mul(usize::from(bits)).map(|b| b.div_ceil(8)),
                Empaquetado::Ipu3 => a.div_ceil(25).checked_mul(32),
            },
            Formato::Mjpeg | Formato::H264 | Formato::H265 | Formato::Otro(_) => None,
        }
    }

    /// Bytes de un cuadro con líneas de `linea` bytes (0 = sin relleno).
    pub fn largo(self, ancho: u32, alto: u32, linea: u32) -> Option<usize> {
        let natural = self.linea(ancho)?;
        let linea = if linea == 0 { natural } else { usize::try_from(linea).ok()?.max(natural) };
        let alto = usize::try_from(alto).ok()?;
        let principal = linea.checked_mul(alto)?;
        match self {
            Formato::Nv12 | Formato::Nv21 => principal.checked_add(linea.checked_mul(alto.div_ceil(2))?),
            Formato::I420 | Formato::Yv12 => principal.checked_add(linea.div_ceil(2).checked_mul(alto.div_ceil(2))?.checked_mul(2)?),
            _ => Some(principal),
        }
    }

    pub fn nombre(self) -> String {
        match self {
            Formato::Yuy2 => "YUY2".into(),
            Formato::Uyvy => "UYVY".into(),
            Formato::Nv12 => "NV12".into(),
            Formato::Nv21 => "NV21".into(),
            Formato::I420 => "I420".into(),
            Formato::Yv12 => "YV12".into(),
            Formato::Rgb24 => "RGB24".into(),
            Formato::Bgr24 => "BGR24".into(),
            Formato::Bgrx32 => "BGRX".into(),
            Formato::Gris8 => "gris de 8 bits".into(),
            Formato::Gris16 { bits } => format!("gris de {} bits", bits),
            Formato::Profundidad16 => "profundidad de 16 bits".into(),
            Formato::Mjpeg => "MJPEG".into(),
            Formato::H264 => "H.264".into(),
            Formato::H265 => "H.265".into(),
            Formato::Bayer { orden, bits, empaquetado } => {
                format!("Bayer {:?} de {} bits{}", orden, bits, match empaquetado {
                    Empaquetado::Suelto => "",
                    Empaquetado::Mipi => " empaquetado CSI-2",
                    Empaquetado::Ipu3 => " empaquetado IPU3",
                })
            }
            Formato::Otro(c) => {
                let letras: String = c.to_le_bytes().iter().map(|&b| if b.is_ascii_graphic() { b as char } else { '.' }).collect();
                format!("«{}» ({:#010x})", letras, c)
            }
        }
    }
}

/// Unidades de 100 ns de un segundo: los intervalos entre cuadros van en ellas.
pub const SEGUNDO_100NS: u32 = 10_000_000;

/// Cada cuánto puede dar un cuadro un modo, en unidades de 100 ns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intervalos {
    Lista(Vec<u32>),
    Continuo { minimo: u32, maximo: u32, paso: u32 },
}

impl Intervalos {
    /// El admitido más cercano a `pedido`; con 0, el más corto.
    pub fn elegir(&self, pedido: u32) -> u32 {
        match self {
            Intervalos::Lista(l) => {
                if pedido == 0 {
                    l.iter().copied().min().unwrap_or(0)
                } else {
                    l.iter().copied().min_by_key(|v| v.abs_diff(pedido)).unwrap_or(0)
                }
            }
            &Intervalos::Continuo { minimo, maximo, paso } => {
                let v = pedido.clamp(minimo, maximo.max(minimo));
                match paso {
                    0 => v,
                    p => minimo.saturating_add((v - minimo) / p * p),
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modo {
    pub formato: Formato,
    pub ancho: u32,
    pub alto: u32,
    pub intervalos: Intervalos,
}

// --- Las cámaras ----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Posicion {
    #[default]
    Desconocida,
    Frontal,
    Trasera,
    Externa,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClaseSensor {
    #[default]
    Color,
    Infrarrojo,
    Profundidad,
}

#[derive(Clone, Debug, Default)]
pub struct InfoCamara {
    pub nombre: String,
    pub posicion: Posicion,
    pub clase: ClaseSensor,
    pub modos: Vec<Modo>,
    /// Modos de foto fija que no son de flujo.
    pub fotos: Vec<Modo>,
    /// Tiene un botón para disparar.
    pub disparador: bool,
    /// Tiene una luz que se enciende mientras captura.
    pub luz: bool,
    /// Avisa cuando su obturador o interruptor de privacidad la tapa.
    pub obturador: bool,
    /// Grados que hay que girar la imagen para verla derecha.
    pub rotacion: u16,
}

// --- Controles ------------------------------------------------------------------------------

/// Lo que se puede ajustar. Los que no dicen unidad usan la del aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Brillo,
    Contraste,
    ContrasteAutomatico,
    Saturacion,
    Tono,
    TonoAutomatico,
    Nitidez,
    Gamma,
    /// Sensores: 256 = ×1.
    Ganancia,
    GananciaAutomatica,
    Contraluz,
    /// 0 sin filtro, 1 a 50 Hz, 2 a 60 Hz, 3 automático.
    FrecuenciaRed,
    /// Temperatura de color en kelvin.
    BalanceBlancos,
    BalanceAzul,
    BalanceRojo,
    BalanceAutomatico,
    /// 1 manual, 2 automática, 4 prioridad de obturador, 8 de apertura.
    ModoExposicion,
    /// La cadencia puede bajar para exponer más.
    PrioridadExposicion,
    /// En unidades de 100 µs.
    Exposicion,
    ExposicionRelativa,
    Enfoque,
    EnfoqueRelativo,
    EnfoqueAutomatico,
    Iris,
    Zoom,
    ZoomContinuo,
    Panoramica,
    Inclinacion,
    Giro,
    MultiplicadorDigital,
    /// El interruptor de privacidad (solo lectura).
    Privacidad,
    /// El emisor de infrarrojo de un sensor IR.
    IluminadorInfrarrojo,
    /// La luz indicadora, si el aparato deja gobernarla: 0 apagada, 1 encendida,
    /// 2 parpadea, 3 automática.
    Luz,
}

impl Control {
    pub const TODOS: [Control; 33] = [
        Control::Brillo,
        Control::Contraste,
        Control::ContrasteAutomatico,
        Control::Saturacion,
        Control::Tono,
        Control::TonoAutomatico,
        Control::Nitidez,
        Control::Gamma,
        Control::Ganancia,
        Control::GananciaAutomatica,
        Control::Contraluz,
        Control::FrecuenciaRed,
        Control::BalanceBlancos,
        Control::BalanceAzul,
        Control::BalanceRojo,
        Control::BalanceAutomatico,
        Control::ModoExposicion,
        Control::PrioridadExposicion,
        Control::Exposicion,
        Control::ExposicionRelativa,
        Control::Enfoque,
        Control::EnfoqueRelativo,
        Control::EnfoqueAutomatico,
        Control::Iris,
        Control::Zoom,
        Control::ZoomContinuo,
        Control::Panoramica,
        Control::Inclinacion,
        Control::Giro,
        Control::MultiplicadorDigital,
        Control::Privacidad,
        Control::IluminadorInfrarrojo,
        Control::Luz,
    ];

    /// El número con que viaja en el protocolo: su lugar en `TODOS`.
    pub fn numero(self) -> u32 {
        Control::TODOS.iter().position(|c| *c == self).map_or(u32::MAX, |n| n as u32)
    }

    pub fn de_numero(n: u32) -> Option<Control> {
        Control::TODOS.get(n as usize).copied()
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Control::Brillo => "brillo",
            Control::Contraste => "contraste",
            Control::ContrasteAutomatico => "contraste-automatico",
            Control::Saturacion => "saturacion",
            Control::Tono => "tono",
            Control::TonoAutomatico => "tono-automatico",
            Control::Nitidez => "nitidez",
            Control::Gamma => "gamma",
            Control::Ganancia => "ganancia",
            Control::GananciaAutomatica => "ganancia-automatica",
            Control::Contraluz => "contraluz",
            Control::FrecuenciaRed => "frecuencia-red",
            Control::BalanceBlancos => "balance",
            Control::BalanceAzul => "balance-azul",
            Control::BalanceRojo => "balance-rojo",
            Control::BalanceAutomatico => "balance-automatico",
            Control::ModoExposicion => "modo-exposicion",
            Control::PrioridadExposicion => "prioridad-exposicion",
            Control::Exposicion => "exposicion",
            Control::ExposicionRelativa => "exposicion-relativa",
            Control::Enfoque => "enfoque",
            Control::EnfoqueRelativo => "enfoque-relativo",
            Control::EnfoqueAutomatico => "enfoque-automatico",
            Control::Iris => "iris",
            Control::Zoom => "zoom",
            Control::ZoomContinuo => "zoom-continuo",
            Control::Panoramica => "panoramica",
            Control::Inclinacion => "inclinacion",
            Control::Giro => "giro",
            Control::MultiplicadorDigital => "multiplicador-digital",
            Control::Privacidad => "privacidad",
            Control::IluminadorInfrarrojo => "infrarrojo",
            Control::Luz => "luz",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipoControl {
    #[default]
    Entero,
    Logico,
    /// Solo valen los de `InfoControl::opciones`.
    Menu,
}

#[derive(Clone, Debug)]
pub struct InfoControl {
    pub control: Control,
    pub tipo: TipoControl,
    pub minimo: i64,
    pub maximo: i64,
    pub paso: i64,
    pub defecto: i64,
    pub solo_lectura: bool,
    /// Los valores de un `Menu`.
    pub opciones: Vec<i64>,
}

impl InfoControl {
    pub fn entero(control: Control, minimo: i64, maximo: i64, paso: i64, defecto: i64) -> InfoControl {
        InfoControl { control, tipo: TipoControl::Entero, minimo, maximo, paso, defecto, solo_lectura: false, opciones: Vec::new() }
    }

    pub fn logico(control: Control, defecto: bool) -> InfoControl {
        InfoControl { tipo: TipoControl::Logico, ..InfoControl::entero(control, 0, 1, 1, i64::from(defecto)) }
    }

    /// El valor dentro del rango y en un paso.
    pub fn ajustar(&self, valor: i64) -> i64 {
        if self.tipo == TipoControl::Menu {
            return self.opciones.iter().copied().min_by_key(|o| o.abs_diff(valor)).unwrap_or(self.defecto);
        }
        let v = valor.clamp(self.minimo, self.maximo.max(self.minimo));
        if self.paso <= 1 {
            return v;
        }
        let pasos = v.saturating_sub(self.minimo).saturating_add(self.paso / 2) / self.paso;
        self.minimo.saturating_add(pasos.saturating_mul(self.paso)).min(self.maximo)
    }
}

/// Una unidad de extensión (controles que define el fabricante).
#[derive(Clone, Debug)]
pub struct Extension {
    pub unidad: u8,
    /// En el orden de bytes del aparato.
    pub guid: [u8; 16],
    /// Los selectores que anuncia.
    pub selectores: Vec<u8>,
}

/// Qué se le pregunta a un control de extensión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consulta {
    Actual,
    Minimo,
    Maximo,
    Paso,
    Defecto,
    Largo,
    Capacidades,
}

// --- El flujo -------------------------------------------------------------------------------

/// Memoria que el controlador llena (por programa o por DMA) y el servicio lee.
/// Quién la usa en cada momento lo dice el protocolo del flujo.
pub struct Bufer {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

// SEGURIDAD: es memoria mapeada propia; todo acceso es por copias con límites
// comprobados.
unsafe impl Send for Bufer {}
// SEGURIDAD: igual; el orden entre escribir y leer lo da el paso de dueño.
unsafe impl Sync for Bufer {}

impl Bufer {
    pub fn nuevo(largo: usize) -> Result<Arc<Bufer>, Fallo> {
        let largo = largo.max(1).checked_next_multiple_of(4096).ok_or_else(|| Fallo::protocolo(format!("un búfer de {} bytes", largo)))?;
        let memoria = Memoria::crear(largo as u64).con(&format!("MemoriaCrear({} bytes) de un búfer de imagen", largo))?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de un búfer de imagen")?;
        Ok(Arc::new(Bufer { memoria, direccion, largo }))
    }

    /// El objeto de memoria: para fijarlo en el dominio DMA o compartirlo.
    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    /// Copia lo que quepa de `datos` desde el byte `desde`; devuelve cuánto copió.
    pub fn escribir(&self, desde: usize, datos: &[u8]) -> usize {
        let n = datos.len().min(self.largo.saturating_sub(desde));
        if n != 0 {
            // SEGURIDAD: `desde + n <= largo`, dentro del mapeo propio; `datos`
            // es otra memoria.
            unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), (self.direccion + desde) as *mut u8, n) };
        }
        n
    }

    /// Copia al destino lo que haya desde `desde`; devuelve cuánto copió.
    pub fn leer(&self, desde: usize, destino: &mut [u8]) -> usize {
        let n = destino.len().min(self.largo.saturating_sub(desde));
        if n != 0 {
            // SEGURIDAD: como en `escribir`.
            unsafe { ptr::copy_nonoverlapping((self.direccion + desde) as *const u8, destino.as_mut_ptr(), n) };
        }
        n
    }
}

impl Drop for Bufer {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es propio y ya nadie tiene su dirección.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Lo que se pide capturar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pedido {
    pub formato: Formato,
    pub ancho: u32,
    pub alto: u32,
    /// En unidades de 100 ns; 0 = el más corto.
    pub intervalo: u32,
}

/// Lo que el controlador va a entregar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abierto {
    pub formato: Formato,
    pub ancho: u32,
    pub alto: u32,
    pub intervalo: u32,
    /// Bytes de una línea (0 en los comprimidos).
    pub linea: u32,
    /// Bytes de un cuadro como mucho: lo que tiene que medir cada búfer.
    pub largo: usize,
}

/// Lo que un controlador cuenta.
pub enum Suceso {
    /// Un búfer se llenó. `marca_ns` es monotónica, del comienzo del cuadro.
    Cuadro { camara: u8, indice: u32, largo: usize, marca_ns: i64, secuencia: u32, defectuoso: bool },
    /// Una foto pedida con `tomar_foto`.
    Foto { camara: u8, datos: Vec<u8>, abierto: Abierto },
    /// Un control cambió solo.
    Control { camara: u8, control: Control, valor: i64 },
    /// El obturador o el interruptor de privacidad.
    Obturador { camara: u8, cerrado: bool },
    /// El botón de la cámara.
    Disparador { camara: u8, apretado: bool },
    /// El flujo de una cámara o de un frontal se detuvo por un fallo.
    Fallo { camara: u8, texto: String },
    /// Paquetes de transporte de TV, de 188 bytes, seguidos.
    Ts { frontal: u8, datos: Vec<u8> },
    /// Cambió la lista de cámaras o de frontales.
    Cambio,
    /// Una tecla del mando a distancia, por su uso de HID.
    Tecla { pagina: u16, uso: u16, presionada: bool },
}

pub trait ControladorCamara: Comun {
    /// Las cámaras que ofrece, en el orden en que se las nombra (0, 1…). Un
    /// controlador que es solo pieza o sintonizador da ninguna.
    fn camaras(&self) -> Vec<InfoCamara> {
        Vec::new()
    }

    fn controles(&mut self, _camara: u8) -> Vec<InfoControl> {
        Vec::new()
    }

    fn leer_control(&mut self, _camara: u8, control: Control) -> Result<i64, Fallo> {
        Err(Fallo::no_soportado(&format!("leer el control {}", control.nombre())))
    }

    fn fijar_control(&mut self, _camara: u8, control: Control, _valor: i64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado(&format!("fijar el control {}", control.nombre())))
    }

    fn extensiones(&mut self, _camara: u8) -> Vec<Extension> {
        Vec::new()
    }

    fn consultar_extension(&mut self, _camara: u8, _unidad: u8, _selector: u8, _consulta: Consulta) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("unidades de extensión"))
    }

    fn fijar_extension(&mut self, _camara: u8, _unidad: u8, _selector: u8, _datos: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("unidades de extensión"))
    }

    /// Elige lo más parecido a `pedido` que la cámara da. No empieza nada.
    fn preparar(&mut self, _camara: u8, _pedido: &Pedido) -> Result<Abierto, Fallo> {
        Err(Fallo::no_soportado("capturar de esta cámara"))
    }

    /// Empieza lo preparado, llenando `buferes` (al menos dos, de `Abierto::largo`).
    fn iniciar(&mut self, _camara: u8, _buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("capturar de esta cámara"))
    }

    /// El búfer `indice`, entregado antes en un `Cuadro`, se puede volver a llenar.
    fn devolver(&mut self, _camara: u8, _indice: u32) {}

    /// Detiene la captura y suelta los búferes: al volver, el aparato ya no los toca.
    fn detener(&mut self, _camara: u8) {}

    /// Pide una foto en uno de los modos de `InfoCamara::fotos` (o del flujo);
    /// llega como `Suceso::Foto`.
    fn tomar_foto(&mut self, _camara: u8, _pedido: &Pedido) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la foto fija del aparato"))
    }

    /// Llegó el aviso `numero` de este controlador.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }

    /// Instante monotónico (ns) en que hay que llamar a `vencer`.
    fn proximo_plazo(&self) -> Option<i64> {
        None
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        Vec::new()
    }

    fn como_sensor(&mut self) -> Option<&mut dyn Sensor> {
        None
    }

    fn como_receptor(&mut self) -> Option<&mut dyn Receptor> {
        None
    }

    fn como_energia(&mut self) -> Option<&mut dyn EnergiaSensor> {
        None
    }

    fn como_motor(&mut self) -> Option<&mut dyn MotorEnfoque> {
        None
    }

    /// Si da sucesos `Tecla`.
    fn tiene_teclas(&self) -> bool {
        false
    }

    /// Si sus cámaras van detrás de la gráfica (ISP4) y esperan su puerta.
    fn quiere_puerta_isp(&self) -> bool {
        false
    }

    /// La puerta al ISP, que llega después de arrancar el módulo; una nueva
    /// reemplaza a la anterior.
    fn dar_puerta_isp(&mut self, _puerta: Box<dyn PuertaIsp + Send>) {}

    fn sintonizador(&mut self) -> Option<&mut dyn Sintonizador> {
        None
    }
}

// --- Piezas de una cámara con procesador de imagen ------------------------------------------

/// Un modo de un sensor crudo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModoSensor {
    pub ancho: u32,
    pub alto: u32,
    pub orden: OrdenBayer,
    pub bits: u8,
    pub intervalo: u32,
    /// Frecuencia del reloj del enlace CSI-2 (la mitad de los bits por segundo de un carril).
    pub enlace_hz: u64,
    pub carriles: u8,
}

/// Lo que se sabe de un sensor antes de encenderlo, casi todo del ACPI.
#[derive(Clone, Debug, Default)]
pub struct InfoSensor {
    pub nombre: String,
    /// Su ruta en el ACPI.
    pub ruta: String,
    /// Las rutas de su `_DEP`: de ahí sale quién le da energía.
    pub depende: Vec<String>,
    /// El puerto CSI-2 del receptor al que está cableado.
    pub puerto: u8,
    pub carriles: u8,
    pub posicion: Posicion,
    pub rotacion: u16,
    /// Frecuencia del reloj que hay que darle, en Hz.
    pub reloj_hz: u32,
    /// Su `_HID`: quien le da energía puede necesitar saber a quién alimenta.
    pub hid: String,
    pub clase: ClaseSensor,
    pub modos: Vec<ModoSensor>,
}

pub trait Sensor: Send {
    fn info(&self) -> InfoSensor;
    /// Con la energía ya puesta: comprueba su identificador y lo deja listo.
    fn encender(&mut self) -> Result<(), Fallo>;
    /// Antes de cortarle la energía.
    fn apagar(&mut self);
    /// Programa el modo `modo` de `InfoSensor::modos`, sin transmitir todavía.
    fn configurar(&mut self, modo: usize) -> Result<(), Fallo>;
    fn transmitir(&mut self, si: bool) -> Result<(), Fallo>;
    /// Exposición, ganancia, enfoque… según el modo configurado.
    fn controles(&mut self) -> Vec<InfoControl>;
    fn leer_control(&mut self, control: Control) -> Result<i64, Fallo>;
    fn fijar_control(&mut self, control: Control, valor: i64) -> Result<(), Fallo>;
}

/// El receptor CSI-2 de un procesador de imagen. Sus sucesos usan como
/// `camara` el número de puerto.
pub trait Receptor: Send {
    fn puertos(&self) -> u8;
    /// Qué entrega al recibir ese modo.
    fn preparar(&mut self, puerto: u8, modo: &ModoSensor) -> Result<Abierto, Fallo>;
    /// Arma la recepción; después el sensor empieza a transmitir.
    fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo>;
    fn devolver(&mut self, puerto: u8, indice: u32);
    /// Con el sensor ya callado.
    fn detener(&mut self, puerto: u8);
}

/// El motor de enfoque de un módulo de cámara: la bobina que mueve la lente.
/// Otra pieza del mismo aparato del ACPI que el sensor, con su propia dirección.
pub trait MotorEnfoque: Send {
    /// La ruta en el ACPI de su sensor.
    fn ruta(&self) -> String;
    /// Con la energía del sensor ya puesta.
    fn encender(&mut self) -> Result<(), Fallo>;
    /// Posiciones de 0 (reposo) a `maximo`.
    fn maximo(&self) -> u32;
    fn posicion(&self) -> u32;
    fn mover(&mut self, posicion: u32) -> Result<(), Fallo>;
    /// Devuelve la lente al reposo sin golpes, antes de cortar la energía.
    fn apagar(&mut self);
}

/// Quien gobierna la energía, el reloj y la luz de un sensor.
pub trait EnergiaSensor: Send {
    /// Su ruta en el ACPI: la que un sensor nombra en `_DEP`.
    fn ruta(&self) -> String;
    /// Enciende reloj, alimentaciones y suelta el reinicio del sensor `hid`, en orden.
    fn encender(&mut self, hid: &str, reloj_hz: u32) -> Result<(), Fallo>;
    /// Apaga lo del sensor `hid`; lo que otro sensor encendido comparte, queda.
    fn apagar(&mut self, hid: &str);
    /// La luz indicadora de cámara en uso, si la tiene.
    fn luz(&mut self, si: bool);
    /// La placa del equipo, antes del primer `encender`: de ella sale el cableado
    /// que el ACPI no dice.
    fn equipo(&mut self, _equipo: &Equipo) {}
    /// Si por el cableado de la placa alimenta a `hid` aunque su `_DEP` no la nombre.
    fn alimenta(&self, _hid: &str) -> bool {
        false
    }
}

// --- Sintonizadores de TV -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sistema {
    DvbT,
    DvbT2,
    /// Cable europeo (anexo A de J.83).
    DvbC,
    /// Cable de América (anexo B de J.83).
    ClearQam,
    DvbS,
    DvbS2,
    Atsc,
    IsdbT,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modulacion {
    #[default]
    Auto,
    Qpsk,
    Psk8,
    Apsk16,
    Apsk32,
    Qam16,
    Qam32,
    Qam64,
    Qam128,
    Qam256,
    Vsb8,
}

/// Tasa de código.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fec {
    #[default]
    Auto,
    F1_2,
    F2_3,
    F3_4,
    F3_5,
    F4_5,
    F5_6,
    F7_8,
    F8_9,
    F9_10,
}

/// La alimentación y las órdenes a la antena parabólica.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lnb {
    /// 0 apagado, 13 (vertical) o 18 (horizontal).
    pub voltios: u8,
    /// Tono de 22 kHz (banda alta).
    pub tono: bool,
    /// Órdenes DiSEqC, en orden.
    pub diseqc: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parametros {
    pub sistema: Sistema,
    /// Del canal, en Hz (en satélite, la frecuencia intermedia que sale del LNB).
    pub frecuencia_hz: u64,
    /// Ancho del canal en Hz; 0 si el sistema no lo usa.
    pub ancho_hz: u32,
    /// Símbolos por segundo (cable y satélite).
    pub simbolos: u32,
    pub modulacion: Modulacion,
    pub fec: Fec,
    /// Capa física de DVB-T2 (PLP) o flujo de DVB-S2.
    pub flujo: Option<u8>,
    pub lnb: Option<Lnb>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoSenal {
    pub senal: bool,
    pub portadora: bool,
    pub sincronia: bool,
    /// Llegan paquetes correctos.
    pub bloqueo: bool,
    /// Potencia en milésimas de dBm.
    pub potencia_mdbm: Option<i32>,
    /// Relación señal/ruido en milésimas de dB.
    pub ruido_mdb: Option<i32>,
    /// Bits mal de cada mil millones.
    pub errores_bit: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct InfoFrontal {
    pub nombre: String,
    pub sistemas: Vec<Sistema>,
    pub frecuencia_min_hz: u64,
    pub frecuencia_max_hz: u64,
}

/// La parte de televisión de un controlador.
pub trait Sintonizador: Send {
    fn frontales(&self) -> Vec<InfoFrontal>;
    /// Sintoniza y arranca el demodulador; el enganche se ve con `estado`.
    fn sintonizar(&mut self, frontal: u8, parametros: &Parametros) -> Result<(), Fallo>;
    fn estado(&mut self, frontal: u8) -> Result<EstadoSenal, Fallo>;
    /// Deja pasar solo esos identificadores de paquete (`None`: todos). `false`
    /// si el aparato no filtra y entrega todo.
    fn filtrar(&mut self, _frontal: u8, _pids: Option<&[u16]>) -> Result<bool, Fallo> {
        Ok(false)
    }
    /// Empieza a entregar el transporte en `Suceso::Ts`.
    fn empezar_ts(&mut self, frontal: u8) -> Result<(), Fallo>;
    fn parar_ts(&mut self, frontal: u8);
}

// --- La cámara detrás de la gráfica AMD -----------------------------------------------------

/// Los registros del ISP4 que se pueden tocar por `PuertaIsp`, como
/// desplazamientos en bytes dentro de la BAR de registros de la gráfica.
pub const REGISTROS_ISP: core::ops::RangeInclusive<u32> = 0x6_0000..=0x6_29a4;

/// Lo que la gráfica AMD ofrece para la cámara de su ISP4. El ISP no es un
/// aparato PCI: está dentro de la gráfica, que es la dueña de sus registros, de
/// su corriente, de su memoria y de la carga de su firmware. El sensor y el PHY
/// los maneja el propio firmware del ISP. La cámara vive en otro servicio y la
/// usa por un canal (`remoto::isp`).
pub trait PuertaIsp {
    /// Un registro de `REGISTROS_ISP`, con el ISP encendido.
    fn leer(&self, registro: u32) -> Result<u32, Fallo>;
    /// Varios de una vez: por un canal es una sola vuelta.
    fn leer_varios(&self, registros: &[u32], valores: &mut [u32]) -> Result<(), Fallo> {
        for (r, v) in registros.iter().zip(valores) {
            *v = self.leer(*r)?;
        }
        Ok(())
    }
    fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo>;
    /// Pone los primeros `largo` bytes de la memoria en la GTT, coherentes con
    /// el procesador, y da la dirección con que los ve el ISP, alineada a 32 KiB.
    fn mapear(&mut self, memoria: &Memoria, largo: usize) -> Result<u64, Fallo>;
    fn desmapear(&mut self, direccion: u64);
    /// Deja el ISP listo para arrancar su firmware: `amdgpu/isp_4_1_1.bin`
    /// cargado por el PSP, el ISP con corriente y sus relojes a 788 MHz, y el
    /// módulo del sensor encendido (GPIO 85 de `AMDI0030:00`).
    fn encender(&mut self) -> Result<(), Fallo>;
    /// Detiene el procesador del ISP y deshace `encender`. Tras apagar el módulo
    /// del sensor pasan 20 ms antes de encenderlo otra vez.
    fn apagar(&mut self) -> Result<(), Fallo>;
    /// La gráfica va a dormir: lo que tuviera cargado se pierde.
    fn olvidar(&mut self) {}
}
