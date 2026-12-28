//! Los tipos que cruzan entre el servicio `video` y sus módulos: modos,
//! formatos, conectores, memoria, cambios de pantalla y sucesos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;

use crate::fallo::Fallo;

// --- Modos y formatos ---------------------------------------------------------------------

/// Un modo de pantalla con sus tiempos exactos, en píxeles y líneas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modo {
    pub ancho: u32,
    pub alto: u32,
    /// Reloj de píxel en kHz.
    pub reloj_khz: u32,
    pub h_total: u32,
    pub h_sinc_inicio: u32,
    pub h_sinc_fin: u32,
    pub v_total: u32,
    pub v_sinc_inicio: u32,
    pub v_sinc_fin: u32,
    pub h_positivo: bool,
    pub v_positivo: bool,
    pub entrelazado: bool,
    /// Código CEA-861 (VIC), o 0.
    pub vic: u8,
    pub preferido: bool,
}

impl Modo {
    /// Cuadros por segundo, en milésimas.
    pub fn milihertz(&self) -> u32 {
        let total = u64::from(self.h_total) * u64::from(self.v_total);
        if total == 0 { 0 } else { (u64::from(self.reloj_khz) * 1_000_000 / total) as u32 }
    }
}

/// Formato de los píxeles de una superficie de 32 bits: lo que entienden las
/// operaciones 2D y el dibujo. Los demás están en `Formato`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatoPixel {
    /// 32 bits: azul en el byte 0, verde, rojo, sin uso.
    Xrgb8888,
    /// Igual, con alfa premultiplicado en el byte 3.
    Argb8888,
    /// 32 bits, 10 por color.
    Xrgb2101010,
}

/// Una superficie lineal en memoria de la gráfica.
#[derive(Clone, Copy, Debug)]
pub struct Superficie {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    /// Bytes de una línea a la siguiente (múltiplo de 256).
    pub paso: u32,
    pub formato: FormatoPixel,
}

/// Todo formato que puede tener un plano, una textura o un cuadro de video. El
/// nombre va del bit más alto al más bajo de un número en little endian; los
/// de varios planos, en el orden de la memoria.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    C8,
    Rgb565,
    Rgb888,
    Xrgb8888,
    Argb8888,
    Xbgr8888,
    Abgr8888,
    Xrgb2101010,
    Argb2101010,
    Xbgr2101010,
    Abgr2101010,
    /// Coma flotante de 16 bits por color, rojo primero en la memoria.
    Abgr16161616F,
    Xbgr16161616F,
    /// 4:2:2 en un plano: Y0 U Y1 V.
    Yuyv,
    Uyvy,
    /// 4:2:0 de 8 bits: Y y detrás los pares UV.
    Nv12,
    /// 4:2:0 de 10 bits en los altos de 16.
    P010,
    P012,
    P016,
}

impl From<FormatoPixel> for Formato {
    fn from(f: FormatoPixel) -> Formato {
        match f {
            FormatoPixel::Xrgb8888 => Formato::Xrgb8888,
            FormatoPixel::Argb8888 => Formato::Argb8888,
            FormatoPixel::Xrgb2101010 => Formato::Xrgb2101010,
        }
    }
}

impl Formato {
    /// El de las operaciones 2D y el dibujo, si es uno de ellos.
    pub fn pixel(self) -> Option<FormatoPixel> {
        match self {
            Formato::Xrgb8888 => Some(FormatoPixel::Xrgb8888),
            Formato::Argb8888 => Some(FormatoPixel::Argb8888),
            Formato::Xrgb2101010 => Some(FormatoPixel::Xrgb2101010),
            _ => None,
        }
    }

    /// Bytes de un píxel en el primer plano de memoria.
    pub fn bytes(self) -> u32 {
        match self {
            Formato::C8 | Formato::Nv12 => 1,
            Formato::Rgb565 | Formato::Yuyv | Formato::Uyvy | Formato::P010 | Formato::P012 | Formato::P016 => 2,
            Formato::Rgb888 => 3,
            Formato::Abgr16161616F | Formato::Xbgr16161616F => 8,
            _ => 4,
        }
    }

    /// Lleva un segundo plano con la crominancia a la mitad de alto.
    pub fn con_croma(self) -> bool {
        matches!(self, Formato::Nv12 | Formato::P010 | Formato::P012 | Formato::P016)
    }

    /// Bits por color.
    pub fn bits(self) -> u8 {
        match self {
            Formato::Rgb565 => 5,
            Formato::Xrgb2101010 | Formato::Argb2101010 | Formato::Xbgr2101010 | Formato::Abgr2101010 | Formato::P010 => 10,
            Formato::P012 => 12,
            Formato::P016 | Formato::Abgr16161616F | Formato::Xbgr16161616F => 16,
            _ => 8,
        }
    }
}

/// Un rectángulo dentro de una superficie.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Zona2d {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// Un rectángulo en la pantalla: puede salirse, y se recorta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnPantalla {
    pub x: i32,
    pub y: i32,
    pub ancho: u32,
    pub alto: u32,
}

// --- Conectores ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoConector {
    Hdmi,
    DisplayPort,
    /// DisplayPort por un USB-C.
    UsbC,
    /// Paneles de portátil.
    Edp,
    Lvds,
    Dsi,
    Dvi,
    Vga,
    /// La pantalla de una máquina virtual o la que dejó el firmware.
    Virtual,
    Otro,
}

impl TipoConector {
    /// Panel fijo de la máquina.
    pub fn interno(self) -> bool {
        matches!(self, TipoConector::Edp | TipoConector::Lvds | TipoConector::Dsi)
    }
}

/// Un lugar donde puede haber un monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstadoConector {
    /// Con qué número se lo nombra en todo lo demás. No cambia mientras exista;
    /// el de uno que se fue no se da a otro.
    pub id: u32,
    pub tipo: TipoConector,
    /// Hay algo enchufado.
    pub conectado: bool,
    /// Rama de un DisplayPort MST: el conector del que cuelga y los puertos
    /// por los que se llega. Aparecen y se van con el concentrador.
    pub rama: Option<(u32, Vec<u8>)>,
    /// Tiene brillo propio (`fijar_brillo`).
    pub brillo: bool,
}

/// Qué señal sale por un conector. La DVI no lleva sonido ni paquetes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoSenal {
    Dvi,
    Hdmi,
    DisplayPort,
    Panel,
    Analogica,
    /// Sin señal física.
    Virtual,
}

impl TipoSenal {
    pub fn lleva_sonido(self) -> bool {
        matches!(self, TipoSenal::Hdmi | TipoSenal::DisplayPort)
    }
}

/// Lo que se sabe del audio de un monitor (del EDID).
#[derive(Clone, Debug, Default)]
pub struct AudioMonitor {
    /// Descriptores cortos de audio de CEA-861, 3 bytes cada uno.
    pub descriptores: Vec<[u8; 3]>,
    /// Asignación de altavoces de CEA-861.
    pub altavoces: u8,
    pub nombre: String,
    pub fabricante: u16,
    pub producto: u16,
    /// Retraso de video y de audio en el formato de HDMI, si el EDID lo trae.
    pub retraso: Option<(u8, u8)>,
}

/// Una pantalla que muestra algo ahora, la haya encendido el firmware o el módulo.
#[derive(Clone, Debug)]
pub struct Encendida {
    pub conector: u32,
    pub modo: Modo,
    pub senal: TipoSenal,
    /// Reloj de píxel que sale por el cable, en kHz.
    pub reloj_khz: u32,
    /// La imagen principal, si se sabe describir.
    pub superficie: Option<Superficie>,
}

// --- Cambios de pantalla ------------------------------------------------------------------

/// Lo que cambia en la pantalla de un conector. Lo que va en `None` (o no está
/// en `planos`) queda como está.
#[derive(Clone, Debug, Default)]
pub struct CambioPantalla {
    pub conector: u32,
    pub senal: Option<Senal>,
    pub planos: Vec<CambioPlano>,
    /// `Some(None)` quita el puntero.
    pub cursor: Option<Option<FormaCursor>>,
    /// `Some(None)` es la identidad.
    pub gama: Option<Option<Gama>>,
    /// Matriz de color de 3×3 por filas, en coma fija con 32 bits de fracción,
    /// antes de la gama. `Some(None)` es la identidad.
    pub matriz: Option<Option<[i64; 9]>>,
    /// Frecuencia variable (FreeSync, Adaptive-Sync, HDMI VRR).
    pub variable: Option<bool>,
}

impl CambioPantalla {
    /// Sin ningún cambio todavía.
    pub fn de(conector: u32) -> CambioPantalla {
        CambioPantalla { conector, ..CambioPantalla::default() }
    }

    /// Solo pone otra imagen en el plano principal.
    pub fn mostrar(conector: u32, bufer: u32) -> CambioPantalla {
        CambioPantalla { planos: alloc::vec![CambioPlano::imagen(bufer)], ..CambioPantalla::de(conector) }
    }
}

#[derive(Clone, Debug)]
pub enum Senal {
    Apagar,
    /// Va con un plano `Primario` en `planos`, salvo que ya lo tuviera.
    Encender(Box<Encender>),
}

/// Con qué señal se enciende una pantalla.
#[derive(Clone, Debug, Default)]
pub struct Encender {
    pub modo: Modo,
    /// El EDID o el DisplayID del monitor si quien pide ya lo leyó; sin él lo
    /// lee el módulo, que por I²C tarda decenas de milisegundos.
    pub monitor: Option<Vec<u8>>,
    /// Bits por color en el cable; 0, los que convenga.
    pub bits: u8,
    pub codificacion: Codificacion,
    pub colorimetria: Colorimetria,
    /// `None`: rango normal.
    pub hdr: Option<MetadatosHdr>,
}

/// Cómo van los píxeles por el cable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Codificacion {
    /// RGB, y si no cabe lo que el monitor admita.
    #[default]
    Automatica,
    Rgb,
    Ycc444,
    Ycc422,
    Ycc420,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colorimetria {
    /// sRGB o la del modo.
    #[default]
    Normal,
    Bt601,
    Bt709,
    Bt2020,
    DciP3,
}

/// Qué curva llevan los valores en HDR (CTA-861.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transferencia {
    /// SMPTE ST 2084.
    Pq,
    Hlg,
}

/// Los metadatos estáticos de HDR (CTA-861.3, tipo 1), en sus unidades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetadatosHdr {
    pub transferencia: Transferencia,
    /// (x, y) de cada primario en unidades de 0,00002.
    pub primarios: [(u16, u16); 3],
    pub blanco: (u16, u16),
    /// En cd/m².
    pub luminancia_maxima: u16,
    /// En 0,0001 cd/m².
    pub luminancia_minima: u16,
    /// Lo más claro de un punto y de un cuadro entero, en cd/m²; 0 si no se sabe.
    pub maximo_contenido: u16,
    pub maximo_promedio: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClasePlano {
    /// La imagen de fondo.
    Primario,
    /// Encima del primario, de 0 hacia arriba.
    Superpuesto(u8),
}

#[derive(Clone, Debug)]
pub struct CambioPlano {
    pub plano: ClasePlano,
    /// `None` lo apaga.
    pub estado: Option<EstadoPlano>,
}

impl CambioPlano {
    /// El plano principal con la superficie entera en toda la pantalla.
    pub fn imagen(bufer: u32) -> CambioPlano {
        CambioPlano { plano: ClasePlano::Primario, estado: Some(EstadoPlano::entero(bufer)) }
    }
}

/// Lo que muestra un plano.
#[derive(Clone, Copy, Debug)]
pub struct EstadoPlano {
    pub bufer: u32,
    /// Qué parte de la superficie; `None`, entera (en el primario, la que
    /// mide el modo).
    pub origen: Option<Zona2d>,
    /// Dónde va; `None`, toda la pantalla. Si mide distinto que el origen, se
    /// escala.
    pub destino: Option<EnPantalla>,
    /// Opacidad de todo el plano.
    pub alfa: u8,
    pub mezcla: MezclaPlano,
    pub giro: Giro,
    /// Para los YCbCr.
    pub colorimetria: Colorimetria,
    pub rango_completo: bool,
}

impl EstadoPlano {
    pub fn entero(bufer: u32) -> EstadoPlano {
        EstadoPlano {
            bufer,
            origen: None,
            destino: None,
            alfa: 255,
            mezcla: MezclaPlano::Premultiplicada,
            giro: Giro::Ninguno,
            colorimetria: Colorimetria::Normal,
            rango_completo: false,
        }
    }
}

/// Qué se hace con el alfa de los píxeles de un plano, si su formato lo tiene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MezclaPlano {
    Ignorar,
    Premultiplicada,
    Recta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Giro {
    Ninguno,
    Grados90,
    Grados180,
    Grados270,
}

/// La imagen del puntero (ARGB premultiplicado) y el punto que señala.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormaCursor {
    pub bufer: u32,
    pub punta: (u32, u32),
}

/// Una curva por color, de 0 a 65535, con las mismas entradas en las tres.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gama {
    pub rojo: Vec<u16>,
    pub verde: Vec<u16>,
    pub azul: Vec<u16>,
}

/// Cuándo entra un cambio y cuándo vuelve quien lo pide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cuando {
    /// Ya: el módulo elige si entra en el acto o en el blanqueo que viene, y no
    /// espera a que se vea.
    Ahora,
    /// En el blanqueo, y vuelve cuando ya está a la vista.
    EnVsync,
    /// En el blanqueo, sin esperar: `Suceso::Entro` con esta marca lo dice.
    /// Solo con `Capacidades::cambio_con_aviso`.
    ConAviso(u64),
    /// En el acto aunque se corte el cuadro. Solo con `Capacidades::inmediato`.
    Inmediato,
}

// --- Memoria ------------------------------------------------------------------------------

/// Dónde se quiere un búfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Donde {
    /// En la memoria que la pantalla puede leer: la de video y, en una gráfica
    /// que no tiene, donde el módulo diga.
    Video,
    /// En memoria del sistema: barata de leer con el procesador. Solo se puede
    /// mostrar con `Capacidades::muestra_sistema`.
    Sistema,
}

/// Un búfer con forma de imagen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forma {
    pub ancho: u32,
    pub alto: u32,
    pub formato: Formato,
}

#[derive(Clone, Copy, Debug)]
pub struct PedidoBufer {
    pub donde: Donde,
    /// `None`: bytes sin forma, para órdenes, sombreadores y datos.
    pub forma: Option<Forma>,
    /// Al menos tantos. Con `forma` no se usa: los calcula el módulo.
    pub bytes: u64,
}

/// Un búfer que ya existe en el módulo.
#[derive(Debug)]
pub struct BuferCreado {
    /// Lo elige el módulo. Nunca 0, y no se repite mientras viva.
    pub id: u32,
    /// Bytes de una línea a la siguiente (0 sin forma).
    pub paso: u32,
    /// Lo que mide de verdad, en páginas enteras.
    pub bytes: u64,
    /// En el espacio de direcciones de la gráfica (0 si no tiene).
    pub direccion: u64,
    /// Solo su parte: se le entrega al programa que lo pidió, que la mapea.
    pub memoria: Memoria,
}

/// Memoria de otra gráfica o de otro programa que se quiere usar en esta.
#[derive(Debug)]
pub struct PedidoImportar<'a> {
    pub memoria: &'a Memoria,
    pub desde: u64,
    pub bytes: u64,
    pub paso: u32,
    pub forma: Forma,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoMemoria {
    /// La de video entera y la que ve el procesador.
    pub video: u64,
    pub visible: u64,
    pub video_libre: u64,
    /// La del sistema que tiene tomada.
    pub sistema: u64,
}

// --- Órdenes ------------------------------------------------------------------------------

/// Qué motor atiende un anillo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motor {
    /// Gráficos: dibujo y también cómputo.
    Graficos,
    Computo,
    /// Copias y rellenos.
    Copias,
}

/// Bits de `Capacidades::operaciones`.
pub mod operaciones {
    pub const LLENAR: u32 = 1 << 0;
    pub const COPIAR: u32 = 1 << 1;
    pub const MEZCLAR: u32 = 1 << 2;
    pub const ESCALAR: u32 = 1 << 3;
    pub const CONVERTIR: u32 = 1 << 4;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Que2d {
    /// `color`, en el formato del destino. No usa el origen.
    Llenar { color: u32 },
    /// Lo mismo, a (`x`, `y`) de `hasta`.
    Copiar,
    /// Encima de lo que haya, con una opacidad global.
    Mezclar { alfa: u8 },
    /// Hasta llenar `hasta`.
    Escalar { bilineal: bool },
    /// Copia pasando al formato del destino.
    Convertir,
}

/// Una operación 2D entre dos búferes con forma.
#[derive(Clone, Copy, Debug)]
pub struct Operacion2d {
    pub que: Que2d,
    pub origen: u32,
    pub destino: u32,
    pub desde: Zona2d,
    pub hasta: Zona2d,
}

/// Cómo va un trabajo de un espacio de cliente.
#[derive(Clone, Debug)]
pub enum EstadoTrabajo {
    EnCurso,
    Terminado,
    Fallido(Fallo),
}

/// Las direcciones que un cliente puede usar en su espacio de la gráfica. Lo de
/// abajo es del módulo.
pub const INICIO_CLIENTE: u64 = 0x1000_0000;
pub const FIN_CLIENTE: u64 = 1 << 47;

// --- Sucesos ------------------------------------------------------------------------------

/// Algo que pasó en la gráfica.
#[derive(Clone, Debug)]
pub enum Suceso {
    /// Puede haber cambiado lo enchufado: el servicio vuelve a pedir `conectores`.
    Conectores,
    /// Empezó un blanqueo en una pantalla con `avisar_vsync`.
    Vsync { conector: u32, instante: i64 },
    /// Un cambio pedido con `Cuando::ConAviso` ya está a la vista.
    Entro { conector: u32, marca: u64, instante: i64 },
    /// La gráfica se colgó y volvió. Si se perdió su memoria, los búferes, los
    /// espacios y el modo ya no están.
    Recuperado { perdio_memoria: bool },
    /// Algo que hay que contar completo (D-035).
    Aviso(String),
}

/// Lo que se le puede preguntar a `ControladorVideo::medidas`. Lo que no mida queda vacío.
#[derive(Clone, Debug, Default)]
pub struct Medidas {
    /// Nombre y milésimas de grado.
    pub temperaturas: Vec<(String, i32)>,
    /// Nombre y kHz.
    pub relojes: Vec<(String, u32)>,
    /// Nombre y vueltas por minuto.
    pub ventiladores: Vec<(String, u32)>,
    pub potencia_mw: Option<u32>,
    /// Uso de cada motor, en milésimas.
    pub uso: Vec<(String, u32)>,
}

/// Cuánto debe rendir la gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perfil {
    Ahorro,
    /// Ella sola sube y baja.
    Automatico,
    Rendimiento,
}

/// Cómo se gobierna el ventilador de una gráfica.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Ventilacion {
    /// Lo gobierna la gráfica, o su módulo, por la temperatura.
    #[default]
    Automatica,
    /// Siempre a este tanto por ciento.
    Fija { porciento: u8 },
    /// Puntos de temperatura (milésimas de grado) y tanto por ciento, de menor
    /// a mayor temperatura. Entre dos puntos se interpola; sobre el último va
    /// al 100.
    Curva(Vec<(i32, u8)>),
}

/// Un reloj al que se le pueden poner topes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reloj {
    Graficos,
    Memoria,
}

/// El consumo que se le deja a una gráfica, en W.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitePotencia {
    pub puesto: u32,
    /// Con el que arrancó, si se sabe.
    pub fabrica: Option<u32>,
}

/// Lo que sabe hacer un módulo con su gráfica. Lo que no esté aquí no se le pide.
#[derive(Clone, Debug, Default)]
pub struct Capacidades {
    /// Pantallas distintas a la vez.
    pub pantallas: u32,
    /// Planos superpuestos en cada una.
    pub superpuestos: u32,
    /// Lado máximo del puntero, o `None` si lo dibuja el escritorio.
    pub cursor: Option<(u32, u32)>,
    /// Lado máximo de una superficie.
    pub lado_maximo: u32,
    /// Formatos que muestra el plano principal.
    pub formatos: Vec<Formato>,
    /// Hay interrupción de blanqueo; si no, se sondea.
    pub vsync: bool,
    pub cambio_con_aviso: bool,
    pub inmediato: bool,
    /// Entradas de la gama por color; 0 si no tiene.
    pub gama: u32,
    pub matriz: bool,
    pub variable: bool,
    pub hdr: bool,
    /// Bits por color que salen por el cable.
    pub bits: u8,
    pub sonido: bool,
    pub mst: bool,
    pub muestra_sistema: bool,
    /// Usa memoria ajena (`importar`): para mostrar lo que dibujó otra gráfica.
    pub importa: bool,
    /// `operaciones::*`.
    pub operaciones: u32,
    /// Los motores que aceptan órdenes de un cliente (`ordenar`).
    pub motores: Vec<Motor>,
    /// Dibuja un `Cuadro`.
    pub dibuja: bool,
    /// Para quién son los sombreadores y las órdenes de un cliente
    /// (`"gfx90c"`); vacío si no acepta.
    pub arquitectura: String,
    pub codecs: Vec<super::codec::CapacidadCodec>,
}

/// Las partes de una gráfica que se pueden comprobar por separado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parte {
    /// Las tablas de su BIOS.
    Bios,
    Pantalla,
    Motores,
    Aceleracion,
    Dibujo,
}

/// El resultado de una comprobación propia (`probar`).
#[derive(Clone, Debug)]
pub struct Comprobacion {
    pub parte: String,
    pub nombre: String,
    pub resultado: Result<String, Fallo>,
}
