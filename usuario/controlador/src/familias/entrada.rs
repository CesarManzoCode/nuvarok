//! Controladores de entrada: los usa el servicio `entrada`. Teclados, ratones,
//! paneles y pantallas táctiles, lápices, tabletas, mandos, volantes y
//! receptores, por USB, I²C, SMBus, SPI, PS/2 o Bluetooth.
//!
//! Un controlador toma **un aparato del bus** (una interfaz HID, un teclado
//! PS/2 con su controlador, un panel en I²C) y ofrece uno o varios **aparatos de
//! entrada** (`InfoAparato`): un receptor con teclado y ratón son dos. Cada uno
//! tiene un número que no cambia mientras siga ahí.
//!
//! El controlador traduce lo que su aparato dice a `Suceso` y nada más: los
//! gestos, la aceleración, la repetición de teclas, las mayúsculas y el reparto
//! a los programas son del servicio. Un solo hilo lo llama.
//!
//! **Lo mínimo**: `aparatos`, `atender` y lo de `Comun`. Todo lo demás es
//! opcional: se anuncia en las `Capacidades` y el servicio solo lo usa si está.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::Instante;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Entrada;

impl Familia for Entrada {
    const NOMBRE: &'static str = "entrada";
    type Controlador = Box<dyn ControladorEntrada>;
}

/// Qué es un aparato de entrada. Puede ser varias cosas a la vez.
pub mod clase {
    pub const TECLADO: u32 = 1 << 0;
    pub const RATON: u32 = 1 << 1;
    /// Panel táctil: se mueve el puntero con los dedos, sin pantalla debajo.
    pub const PANEL: u32 = 1 << 2;
    /// Pantalla táctil: se toca lo que se ve.
    pub const PANTALLA: u32 = 1 << 3;
    pub const LAPIZ: u32 = 1 << 4;
    pub const TABLETA: u32 = 1 << 5;
    pub const MANDO: u32 = 1 << 6;
    pub const VOLANTE: u32 = 1 << 7;
    /// Palanca de vuelo u otro aparato de juego con ejes.
    pub const PALANCA: u32 = 1 << 8;
    /// Teclas de multimedia y de sistema sueltas.
    pub const MULTIMEDIA: u32 = 1 << 9;
    /// Tapa, modo tableta y otros interruptores.
    pub const INTERRUPTORES: u32 = 1 << 10;
    /// Un receptor inalámbrico: no da sucesos, pero se le empareja.
    pub const RECEPTOR: u32 = 1 << 11;
}

/// Por dónde está conectado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Conexion {
    #[default]
    Otra = 0,
    Usb = 1,
    I2c = 2,
    Smbus = 3,
    Spi = 4,
    Ps2 = 5,
    Bluetooth = 6,
}

/// Códigos de botón. Los de ratón son el número de la página de botones de HID.
pub mod boton {
    pub const IZQUIERDO: u16 = 1;
    pub const DERECHO: u16 = 2;
    pub const MEDIO: u16 = 3;
    pub const ATRAS: u16 = 4;
    pub const ADELANTE: u16 = 5;

    /// Los de mando, por el sitio que ocupan y no por el letrero.
    pub const SUR: u16 = 0x100;
    pub const ESTE: u16 = 0x101;
    pub const OESTE: u16 = 0x102;
    pub const NORTE: u16 = 0x103;
    pub const L1: u16 = 0x104;
    pub const R1: u16 = 0x105;
    /// Gatillos, cuando además de su eje dan pulsación.
    pub const L2: u16 = 0x106;
    pub const R2: u16 = 0x107;
    pub const SELECCION: u16 = 0x108;
    pub const INICIO: u16 = 0x109;
    pub const GUIA: u16 = 0x10a;
    pub const L3: u16 = 0x10b;
    pub const R3: u16 = 0x10c;
    /// El botón `n` de un aparato sin disposición conocida: `GENERICO + n`.
    pub const GENERICO: u16 = 0x200;
}

/// Códigos de eje.
pub mod eje {
    pub const X: u16 = 1;
    pub const Y: u16 = 2;
    pub const Z: u16 = 3;
    pub const RX: u16 = 4;
    pub const RY: u16 = 5;
    pub const RZ: u16 = 6;
    pub const DESLIZADOR: u16 = 7;
    pub const DIAL: u16 = 8;
    pub const RUEDA: u16 = 9;
    /// El giro de un volante.
    pub const DIRECCION: u16 = 10;
    pub const ACELERADOR: u16 = 11;
    pub const FRENO: u16 = 12;
    pub const EMBRAGUE: u16 = 13;
    pub const TIMON: u16 = 14;
    pub const GATILLO_IZQUIERDO: u16 = 15;
    pub const GATILLO_DERECHO: u16 = 16;
    /// La cruz, como dos ejes de -1, 0 y 1.
    pub const CRUZ_X: u16 = 17;
    pub const CRUZ_Y: u16 = 18;
    pub const ACEL_X: u16 = 19;
    pub const ACEL_Y: u16 = 20;
    pub const ACEL_Z: u16 = 21;
    pub const GIRO_X: u16 = 22;
    pub const GIRO_Y: u16 = 23;
    pub const GIRO_Z: u16 = 24;
    /// El eje `n` sin nombre conocido: `GENERICO + n`.
    pub const GENERICO: u16 = 0x100;
}

/// Las luces de un aparato, como bits.
pub mod luz {
    pub const BLOQ_NUM: u32 = 1 << 0;
    pub const BLOQ_MAYUS: u32 = 1 << 1;
    pub const BLOQ_DESPL: u32 = 1 << 2;
    pub const COMPOSICION: u32 = 1 << 3;
    pub const KANA: u32 = 1 << 4;
    /// Las de número de jugador de un mando.
    pub const JUGADOR_1: u32 = 1 << 8;
    pub const JUGADOR_2: u32 = 1 << 9;
    pub const JUGADOR_3: u32 = 1 << 10;
    pub const JUGADOR_4: u32 = 1 << 11;
}

/// Los tipos de efecto de fuerza que un aparato sabe hacer, como bits.
pub mod efecto {
    pub const CONSTANTE: u32 = 1 << 0;
    pub const RAMPA: u32 = 1 << 1;
    pub const CUADRADA: u32 = 1 << 2;
    pub const SENOIDE: u32 = 1 << 3;
    pub const TRIANGULAR: u32 = 1 << 4;
    pub const SIERRA_SUBE: u32 = 1 << 5;
    pub const SIERRA_BAJA: u32 = 1 << 6;
    pub const RESORTE: u32 = 1 << 7;
    pub const AMORTIGUADOR: u32 = 1 << 8;
    pub const INERCIA: u32 = 1 << 9;
    pub const FRICCION: u32 = 1 << 10;
}

/// El rango de un eje.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoEje {
    /// `eje::*`.
    pub eje: u16,
    pub minimo: i32,
    pub maximo: i32,
    /// Alrededor del centro, lo que se toma como quieto.
    pub zona_muerta: i32,
    /// Unidades por milímetro en una posición, por g en una aceleración y por
    /// grado/s en un giro; 0 si no se sabe.
    pub resolucion: i32,
}

/// La superficie de un panel, pantalla, tableta o puntero absoluto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Superficie {
    pub x: InfoEje,
    pub y: InfoEje,
}

#[derive(Clone, Debug, Default)]
pub struct Capacidades {
    /// Botones que tiene (`boton::*`).
    pub botones: Vec<u16>,
    /// Ejes de mando, volante o palanca.
    pub ejes: Vec<InfoEje>,
    pub superficie: Option<Superficie>,
    /// Dedos que sigue a la vez; 0 si no es táctil.
    pub contactos: u8,
    /// Un solo botón bajo toda la superficie: izquierdo, derecho y medio se
    /// deciden por dónde o con cuántos dedos.
    pub clickpad: bool,
    pub presion: bool,
    /// Ancho y alto de cada contacto.
    pub tamano: bool,
    pub inclinacion: bool,
    /// `luz::*`.
    pub luces: u32,
    /// Motores de vibración.
    pub motores: u8,
    /// `efecto::*`, y cuántos efectos guarda a la vez.
    pub efectos: u32,
    pub ranuras_efecto: u16,
    pub bateria: bool,
    /// Puede despertar al equipo.
    pub despierta: bool,
}

/// Un aparato de entrada que ofrece un controlador.
#[derive(Clone, Debug, Default)]
pub struct InfoAparato {
    /// El número con el que llegan sus sucesos; del controlador.
    pub id: u16,
    /// `clase::*`.
    pub clase: u32,
    pub nombre: String,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub conexion: Conexion,
    /// Dónde está: la ruta del bus o del espacio de nombres.
    pub ruta: String,
    pub capacidades: Capacidades,
}

/// Un dedo (o palma) sobre una superficie, en las unidades de `Superficie`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contacto {
    /// El mismo mientras el dedo no se levante.
    pub id: u32,
    pub x: i32,
    pub y: i32,
    /// De 0 a 65535; 0 si no la da.
    pub presion: u16,
    /// 0 si no lo da.
    pub ancho: i32,
    pub alto: i32,
    /// Falso si está encima sin tocar.
    pub tocando: bool,
    /// Falso si el aparato cree que no es un dedo (palma, borde).
    pub confianza: bool,
}

/// El estado entero de un lápiz en un instante.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lapiz {
    pub x: i32,
    pub y: i32,
    /// De 0 a 65535.
    pub presion: u16,
    /// Centésimas de grado desde la vertical, hacia +x y hacia +y.
    pub inclinacion_x: i16,
    pub inclinacion_y: i16,
    /// Centésimas de grado sobre su eje, de 0 a 35999.
    pub giro: u16,
    /// Se detecta, toque o no.
    pub cerca: bool,
    pub tocando: bool,
    /// Se usa el extremo de borrar.
    pub borrador: bool,
    /// Botones del cuerpo: bit 0 el primero, bit 1 el segundo.
    pub botones: u8,
    /// Para distinguir lápices; 0 si no se sabe.
    pub serie: u64,
}

/// Interruptores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Interruptor {
    /// Activo con la tapa cerrada.
    Tapa = 1,
    ModoTableta = 2,
}

/// Pasos de un diente de rueda en `Suceso::Rueda`; las ruedas finas dan menos.
pub const PASOS_RUEDA: i32 = 120;

/// Algo que hizo un aparato. Un controlador manda cambios y **nunca
/// repeticiones**: las pone el servicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suceso {
    /// Una tecla por su uso de HID (página 7 teclado, 0x0C consumidor, 1
    /// sistema), venga del bus que venga.
    Tecla { pagina: u16, uso: u16, presionada: bool },
    /// Puntero relativo, en las cuentas del aparato y sin acelerar; y hacia abajo.
    Movimiento { dx: i32, dy: i32 },
    /// En `PASOS_RUEDA` por diente; positivo hacia arriba y hacia la derecha.
    Rueda { vertical: i32, horizontal: i32 },
    /// Puntero absoluto, en las unidades de `Superficie`.
    Posicion { x: i32, y: i32 },
    Boton { codigo: u16, presionado: bool },
    Eje { eje: u16, valor: i32 },
    /// **Todos** los contactos de un instante: el que falta se levantó.
    /// `reloj_us` es el del aparato, si lo da, para medir velocidades.
    Contactos { dedos: Vec<Contacto>, reloj_us: Option<u32> },
    Lapiz(Lapiz),
    Interruptor { cual: Interruptor, activo: bool },
    Bateria { porcentaje: Option<u8>, cargando: Option<bool> },
    /// Se perdieron sucesos: el servicio suelta todo lo que tenía pulsado y el
    /// controlador vuelve a decir lo que siga así.
    Perdidos,
}

/// Las teclas que un servicio tiene pero cuyo aparato no es suyo de `entrada` (el
/// mando a distancia de un sintonizador, que maneja `camara`): publica en el
/// administrador un aparato de este bus y manda un mensaje por cambio a quien lo
/// toma.
pub mod publicada {
    /// Nombre del bus y del aparato en su identidad.
    pub const BUS: &str = "teclas-remotas";
    pub const APARATO: &str = "teclas";

    pub fn mensaje(pagina: u16, uso: u16, presionada: bool) -> [u8; 5] {
        let ([a, b], [c, d]) = (pagina.to_le_bytes(), uso.to_le_bytes());
        [a, b, c, d, u8::from(presionada)]
    }

    pub fn leer(datos: &[u8]) -> Option<(u16, u16, bool)> {
        let &[a, b, c, d, p] = datos else { return None };
        Some((u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]), p != 0))
    }
}

/// Lo que juntan `atender` y `vencer`: cada suceso con el `id` de su aparato.
pub type Salida = Vec<(u16, Suceso)>;

/// Lo que además de sucesos pasó al atender.
#[derive(Clone, Debug, Default)]
pub struct Cambios {
    /// La lista de `aparatos` cambió (se enlazó o se fue uno de un receptor).
    pub aparatos: bool,
    /// Lo que el servicio tiene que mostrar: fallos y recuperaciones (D-035).
    pub notas: Vec<String>,
}

/// Vibración simple: fuerza de cada motor, de 0 a 65535.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vibracion {
    /// El motor de baja frecuencia.
    pub fuerte: u16,
    /// El de alta.
    pub debil: u16,
    pub gatillo_izquierdo: u16,
    pub gatillo_derecho: u16,
    /// Se para sola; con todo en 0 se para ya.
    pub duracion_ms: u32,
}

/// Cómo una fuerza sube al empezar y baja al terminar (niveles de 0 a 32767).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Envolvente {
    pub ataque_nivel: u16,
    pub ataque_ms: u16,
    pub caida_nivel: u16,
    pub caida_ms: u16,
}

/// La respuesta de una condición (resorte, amortiguador…) en un eje, en
/// fracciones de 32767.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Condicion {
    pub centro: i16,
    pub zona_muerta: u16,
    pub coef_positivo: i16,
    pub coef_negativo: i16,
    pub tope_positivo: u16,
    pub tope_negativo: u16,
}

/// La forma de un efecto de fuerza. Niveles en fracciones de 32767.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forma {
    Constante { nivel: i16 },
    Rampa { inicio: i16, fin: i16 },
    /// `onda` es `efecto::CUADRADA`, `SENOIDE`, `TRIANGULAR` o `SIERRA_*`; la
    /// fase, en centésimas de grado.
    Periodica { onda: u32, magnitud: i16, desplazamiento: i16, fase: u16, periodo_ms: u16 },
    /// `tipo` es `efecto::RESORTE`, `AMORTIGUADOR`, `INERCIA` o `FRICCION`.
    Condicion { tipo: u32, ejes: [Condicion; 2] },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Efecto {
    pub forma: Forma,
    /// Centésimas de grado, de 0 a 35999.
    pub direccion: u16,
    /// 0 es sin fin.
    pub duracion_ms: u16,
    pub retardo_ms: u16,
    pub envolvente: Envolvente,
}

/// Lo que se le puede cambiar a un aparato mientras funciona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ajuste {
    /// Informes por segundo.
    Frecuencia(u16),
    /// Cuentas por pulgada de un puntero.
    Resolucion(u16),
    /// Apagar o encender la superficie táctil.
    Superficie(bool),
    /// Apagar o encender los botones de un panel.
    Botones(bool),
    /// En un receptor: esperar un aparato nuevo estos segundos (0, dejar de
    /// esperar). Lo que pase sale en las notas.
    Emparejar(u16),
    /// Olvidar este aparato del receptor que lo tiene.
    Desemparejar,
    /// Grados que gira un volante de tope a tope.
    Giro(u16),
    /// Rueda que se suelta sola (SmartShift): 0 siempre libre, 255 siempre con
    /// muescas y entre medias, la velocidad a la que se suelta.
    Embrague(u16),
}

pub trait ControladorEntrada: Comun {
    /// Los aparatos de entrada que hay ahora.
    fn aparatos(&self) -> Vec<InfoAparato>;

    /// Llegó el aviso `numero` (una interrupción, una transferencia): lee lo
    /// que haya, deja el aparato listo para el siguiente y pone los sucesos en
    /// `salida`. No espera a que llegue más.
    fn atender(&mut self, numero: u32, paquete: &Paquete, salida: &mut Salida) -> Cambios;

    /// Cuándo quiere que se llame a `vencer` (un plazo, una consulta a un
    /// aparato sin interrupción). `None` si no espera nada.
    fn proximo_plazo(&self) -> Option<Instante> {
        None
    }

    fn vencer(&mut self, _ahora: Instante, _salida: &mut Salida) -> Cambios {
        Cambios::default()
    }

    /// Las zonas de color que tiene el aparato. Sus informes van por la
    /// interfaz que este módulo ya atiende: nadie más la toma.
    fn zonas_de_color(&self, _aparato: u16) -> Vec<String> {
        Vec::new()
    }

    /// Pone de ese color una zona de `zonas_de_color`, sin guardarlo en el
    /// aparato; se repone al despertar.
    fn fijar_color(&mut self, _aparato: u16, _zona: u8, _color: [u8; 3]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las luces de color de este aparato"))
    }

    /// Enciende las luces de `luz::*` que estén en `luces` y apaga las demás.
    fn fijar_luces(&mut self, _aparato: u16, _luces: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las luces de este aparato"))
    }

    fn vibrar(&mut self, _aparato: u16, _vibracion: &Vibracion) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la vibración en este aparato"))
    }

    /// Guarda un efecto en el aparato y devuelve su número. Con `ranura`,
    /// cambia uno ya guardado sin pararlo.
    fn cargar_efecto(&mut self, _aparato: u16, _efecto: &Efecto, _ranura: Option<u16>) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }

    /// Lo repite `veces` (0 lo para).
    fn reproducir_efecto(&mut self, _aparato: u16, _ranura: u16, _veces: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }

    fn borrar_efecto(&mut self, _aparato: u16, _ranura: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }

    /// Fuerza total de los efectos, de 0 a 65535.
    fn fijar_ganancia(&mut self, _aparato: u16, _ganancia: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la ganancia de fuerza en este aparato"))
    }

    fn ajustar(&mut self, _aparato: u16, _ajuste: Ajuste) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ese ajuste en este aparato"))
    }

    /// Antes de `suspender`: si el aparato podrá despertar al equipo.
    fn permitir_despertar(&mut self, _si: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo con este aparato"))
    }
}
