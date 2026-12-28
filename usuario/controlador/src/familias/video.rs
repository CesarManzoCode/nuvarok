//! Controladores de gráficas: los usa el servicio `video`, un módulo por
//! aparato. El servicio atiende al escritorio y a los programas y decide de
//! quién es la pantalla; el módulo solo mueve su gráfica. Un solo hilo lo llama.
//!
//! **Lo mínimo**, con el que ya hay escritorio: `grafica`, `capacidades`,
//! `conectores`, `edid`, `encendidas`, `crear_bufer`, `destruir_bufer`,
//! `comprobar`, `aplicar`, `terminar_cambio`, `esperar_vsync`, `atender` y
//! `restaurar`. Sin aceleración el escritorio dibuja con el procesador en los
//! búferes. Lo demás es opcional: se anuncia en `Capacidades` y el servicio
//! solo lo usa si está.
//!
//! Lo que todo módulo cumple:
//! - Al arrancar **no apaga ni cambia lo que se ve**: lee lo que dejó el
//!   firmware y lo dice en `encendidas`. Los búferes nunca caen sobre esa
//!   imagen: mientras nadie sea dueño de la pantalla, el núcleo escribe en ella.
//! - Una pantalla se nombra por su conector. Qué tubería, reloj y codificador
//!   usa cada una lo elige el módulo, y lo que no se puede a la vez lo dice
//!   `comprobar`.
//! - Un cambio entra entero o no entra: si `aplicar` falla, vuelve a lo que
//!   había.
//! - Una valla o un trabajo que se perdió por un cuelgue termina con fallo:
//!   nunca se queda esperando ni se da por hecho.
//!
//! Sobre `Comun`, en esta familia:
//!
//! - `suspender`: el servicio ya apagó el sonido y dejó de pedir vsync. Una línea
//!   que empieza con «FALLO» se muestra.
//! - `reanudar`: `retomado` es que se perdió la memoria de video, y con ella los
//!   espacios de los clientes; los búferes siguen existiendo con su número, sin
//!   su contenido. Una nota que empieza con «FALLO» es una parte que no volvió: el
//!   resto sigue andando. La imagen la repone el servicio con `aplicar`, o con
//!   `restaurar` si no había dueño.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::interfaz::{InfoPantalla, Paquete};

use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::familias::camara::PuertaIsp;
use crate::remoto::acpi::FuenteGpio;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

pub mod codec;
pub mod cuadro;
pub mod tipos;

pub use codec::{CapacidadCodec, Codificado, Codificar, Decodificar, Norma, PedidoCodec, Tasa};
pub use cuadro::Cuadro;
pub use tipos::*;

/// La familia, para `modulo!`.
pub struct Video;

impl Familia for Video {
    const NOMBRE: &'static str = "video";
    type Controlador = Box<dyn ControladorVideo>;
}

/// Una salida que la gráfica tiene encendida con sonido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SalidaConSonido {
    pub conector: u32,
    pub displayport: bool,
    /// El ELD puesto en la gráfica: monitor, altavoces y formatos.
    pub eld: Vec<u8>,
}

/// Cómo quedó la alimentación del audio al pedirla.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CorrienteAudio {
    /// Reloj de la pantalla (CDCLK) en kHz, del que sale el BCLK del HD Audio
    /// de Haswell y Broadwell; 0: no se sabe o no importa.
    pub reloj_pantalla_khz: u32,
}

/// Las gráficas cuyo códec de HDMI/DisplayPort necesita que ellas enciendan su
/// parte del audio (Intel desde Haswell).
pub trait SonidoGrafica {
    fn salidas(&self) -> Vec<SalidaConSonido>;
    /// Enciende lo del audio y lo deja así hasta `soltar_corriente` o
    /// `suspender`.
    fn pedir_corriente(&mut self) -> Result<CorrienteAudio, Fallo>;
    fn soltar_corriente(&mut self);
    /// Mientras esté puesto, el códec pide que el controlador de HD Audio lo
    /// vuelva a enumerar: se pone antes de reiniciarlo y se quita después.
    fn despertar_codec(&mut self, _si: bool) -> Result<(), Fallo> {
        Ok(())
    }
}

pub trait ControladorVideo: Comun {
    /// El nombre de la gráfica, para mostrarlo.
    fn grafica(&self) -> String;
    /// No cambian mientras el controlador viva, salvo tras `reanudar` o un
    /// `Suceso::Recuperado`.
    fn capacidades(&self) -> Capacidades;

    // --- Monitores ------------------------------------------------------------------------

    /// Todos los conectores con su estado de ahora, siempre en el mismo orden. Se
    /// llama cada medio segundo: mira la presencia, no lee monitores.
    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo>;
    /// El EDID entero del monitor, con sus extensiones, leído ahora. Una
    /// pantalla sin EDID da uno armado con lo que se sepa de ella, o
    /// `NoSoportado` si contesta `modos`.
    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo>;
    /// Los modos de una pantalla que no los dice por EDID (un panel fijo, una
    /// máquina virtual). Con `None`, el servicio los saca del EDID.
    fn modos(&mut self, _conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Ok(None)
    }
    /// Lo que está encendido ahora, la principal primero. Sin tocar el monitor.
    fn encendidas(&self) -> Vec<Encendida>;
    /// Habla con el monitor por su I²C (DDC/CI y lo que cuelgue de él): escribe
    /// y después lee, si hay algo de cada cosa. `direccion` es de 7 bits.
    fn i2c_monitor(&mut self, _conector: u32, _direccion: u8, _escribir: &[u8], _leer: &mut [u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("hablar con el monitor por I²C"))
    }

    // --- Memoria --------------------------------------------------------------------------

    /// Memoria en cero. Sin lugar, `Causa::Sistema(Error::SinMemoria)`.
    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo>;
    /// Lo que todavía lo esté usando (un espacio de cliente) lo conserva hasta
    /// soltarlo. El servicio llama antes a `terminar` y `terminar_cambio`.
    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo>;
    /// Usa aquí memoria de otro lado: lo que dibujó otra gráfica, para mostrarlo
    /// en esta.
    fn importar(&mut self, _pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        Err(Fallo::no_soportado("usar memoria de otra gráfica"))
    }
    /// Dónde está un búfer dentro de la memoria de un BAR, si el núcleo puede
    /// dibujar en él tal cual (`PantallaCambiar`): así la pantalla de fallo se ve
    /// aunque la gráfica esté tomada.
    fn imagen_nucleo(&self, _bufer: u32) -> Option<(&Memoria, u64)> {
        None
    }
    fn memoria(&self) -> EstadoMemoria {
        EstadoMemoria::default()
    }

    // --- Pantalla -------------------------------------------------------------------------

    /// Alguien pasa a ser dueño de la pantalla: `firmware` es la imagen que
    /// dejó el firmware, donde el núcleo dejó de dibujar.
    fn tomar_pantalla(&mut self, _firmware: &Memoria, _info: &InfoPantalla) -> Result<(), Fallo> {
        Ok(())
    }
    /// Si `aplicar` con estos mismos cambios podría hacerse, sin tocar nada: que
    /// los modos los declare el monitor (o sean el que dejó el firmware), y que
    /// alcancen los relojes, el ancho de banda, los planos y la memoria.
    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo>;
    /// Hace todos los cambios juntos; los que caen en el mismo blanqueo de una
    /// pantalla entran en el mismo cuadro. Antes se asegura de que lo que el
    /// procesador escribió en los búferes ya esté a la vista de la gráfica.
    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo>;
    /// Vuelve cuando la pantalla ya no lee ningún búfer que se le haya quitado,
    /// en dos cuadros como mucho.
    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo>;
    /// Mueve el puntero en el acto; puede quedar en parte fuera.
    fn mover_cursor(&mut self, _conector: u32, _x: i32, _y: i32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el puntero de la gráfica"))
    }
    /// Espera el próximo blanqueo, 100 ms como mucho, y dice cuándo fue
    /// (`Instante::como_ns`).
    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo>;
    /// Empieza o deja de dar `Suceso::Vsync`. `Ok(false)`: no hay interrupción
    /// que lo diga y hay que llamar a `esperar_vsync`.
    fn avisar_vsync(&mut self, _conector: u32, _si: bool) -> Result<bool, Fallo> {
        Ok(false)
    }
    /// Mira lo que de verdad sale por el conector: si `bufer` tiene algo que
    /// mostrar y sale negro, lo arregla y dice qué hizo; si no puede, falla con
    /// el estado de la pantalla.
    fn comprobar_imagen(&mut self, _conector: u32, _bufer: u32) -> Result<Option<String>, Fallo> {
        Ok(None)
    }
    /// Quita planos y puntero y vuelve a lo que dejó el firmware. Se llama antes
    /// de devolverle la pantalla al núcleo; un fallo no impide lo demás, y los
    /// dice todos.
    fn restaurar(&mut self) -> Vec<Fallo>;
    /// Con la consola del núcleo ya dibujada en la imagen del firmware: si no
    /// se ve, la enciende de nuevo y dice qué hizo.
    fn asegurar_imagen(&mut self) -> Result<Option<String>, Fallo> {
        Ok(None)
    }

    /// Prepara el sonido por el cable de una pantalla encendida; el códec de
    /// sonido es del servicio `sonido`.
    fn encender_audio(&mut self, _conector: u32, _monitor: &AudioMonitor) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el sonido por la salida de video"))
    }
    fn apagar_audio(&mut self, _conector: u32) {}
    /// Lo que el códec de sonido necesita de esta gráfica por un canal con el
    /// servicio `sonido`; `None`: no necesita nada (lee todo del códec).
    fn sonido_grafica(&mut self) -> Option<&mut dyn SonidoGrafica> {
        None
    }

    /// Brillo de un panel propio, de 0 a 65535.
    fn brillo(&mut self, _conector: u32) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("el brillo"))
    }
    fn fijar_brillo(&mut self, _conector: u32, _brillo: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el brillo"))
    }

    // --- El procesador de imagen de la cámara ----------------------------------------------

    /// Si necesita tomar líneas GPIO que no son suyas (la del módulo del sensor
    /// de la cámara).
    fn quiere_gpio(&self) -> bool {
        false
    }

    fn dar_gpio(&mut self, _gpio: Arc<dyn FuenteGpio>) {}

    /// Usa la puerta al ISP de cámara de esta gráfica (ISP4), si lo tiene y el
    /// módulo lo maneja; si no, no llama a `usar` y da `false`. La puerta vale
    /// lo que dura la llamada.
    fn con_puerta_isp(&mut self, _usar: &mut dyn FnMut(&mut dyn PuertaIsp)) -> bool {
        false
    }

    // --- Operaciones 2D del servicio ------------------------------------------------------

    /// La manda y vuelve; da su valla. Las vallas de `operar` solo crecen.
    fn operar(&mut self, _operacion: &Operacion2d) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("las operaciones 2D"))
    }
    /// Espera una valla de `operar` (`motor` `None`) o de un motor.
    fn esperar_valla(&mut self, _motor: Option<Motor>, _valla: u64, _plazo_us: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las operaciones 2D"))
    }
    /// Espera todo lo mandado por `operar`, con el plazo del módulo.
    fn terminar(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    // --- Espacios y trabajos de los programas ---------------------------------------------

    /// Un espacio de direcciones propio: lo que se mande con él solo alcanza lo
    /// que se le mapeó. Un programa que cuelga su parte no afecta a otro.
    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("los trabajos de los programas"))
    }
    /// Termina o anula sus trabajos y suelta sus mapas.
    fn cerrar_cliente(&mut self, _cliente: u32) -> Result<(), Fallo> {
        Ok(())
    }
    /// Pone el búfer entero en `direccion`, entre `INICIO_CLIENTE` y `FIN_CLIENTE`.
    fn mapear(&mut self, _cliente: u32, _bufer: u32, _direccion: u64, _escribir: bool, _ejecutar: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los trabajos de los programas"))
    }
    fn desmapear(&mut self, _cliente: u32, _direccion: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los trabajos de los programas"))
    }
    /// Órdenes en el lenguaje de `Capacidades::arquitectura`. El módulo revisa
    /// que no salgan del espacio del cliente ni toquen lo que es de todos. Da
    /// el número del trabajo, único en el módulo.
    fn ordenar(&mut self, _cliente: u32, _motor: Motor, _palabras: &[u32]) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("las órdenes de los programas"))
    }
    fn dibujar(&mut self, _cliente: u32, _cuadro: &Cuadro) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("el dibujo"))
    }
    fn estado_trabajo(&mut self, _trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        Err(Fallo::no_soportado("los trabajos de los programas"))
    }
    /// Con el plazo del módulo; si vence, recupera el motor y el trabajo falla.
    fn esperar_trabajo(&mut self, _trabajo: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los trabajos de los programas"))
    }

    // --- Video ----------------------------------------------------------------------------

    /// Abre un códec de un cliente; se cierra solo con él.
    fn abrir_codec(&mut self, _cliente: u32, _pedido: &PedidoCodec) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("el video comprimido"))
    }
    fn cerrar_codec(&mut self, _codec: u32) -> Result<(), Fallo> {
        Ok(())
    }
    /// Da el número del trabajo, como `ordenar`.
    fn decodificar(&mut self, _codec: u32, _cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("decodificar video"))
    }
    fn codificar(&mut self, _codec: u32, _cuadro: &Codificar) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("codificar video"))
    }
    /// Lo que salió de un `codificar` ya terminado; se entrega una vez.
    fn tomar_codificado(&mut self, _codec: u32, _trabajo: u64) -> Result<Codificado, Fallo> {
        Err(Fallo::no_soportado("codificar video"))
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    /// Llegó el aviso `numero` de los suyos (puede llegar alguno de más): recoge
    /// lo que pasó y vuelve a habilitar la interrupción.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso>;
    /// Se llama cada medio segundo: nota si un motor dejó de avanzar y lo
    /// recupera, y si el aparato ya no está (`ausente`).
    fn vigilar(&mut self) -> Vec<Suceso> {
        Vec::new()
    }
    /// Reinicia la gráfica entera por orden de quien usa la máquina.
    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        Err(Fallo::no_soportado("reiniciar la gráfica"))
    }
    fn medidas(&mut self) -> Medidas {
        Medidas::default()
    }
    fn fijar_perfil(&mut self, _perfil: Perfil) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir cuánto rinde la gráfica"))
    }

    // --- Lo que se le fija -----------------------------------------------------------------
    //
    // El servicio lo vuelve a poner tras un reinicio y al despertar. Si el
    // módulo deja de atender o muere, el ventilador vuelve a su automático.

    fn fijar_ventilador(&mut self, _como: &Ventilacion) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("gobernar el ventilador de la gráfica"))
    }
    fn limite_potencia(&mut self) -> Result<LimitePotencia, Fallo> {
        Err(Fallo::no_soportado("el límite de consumo de la gráfica"))
    }
    fn fijar_limite_potencia(&mut self, _vatios: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el límite de consumo de la gráfica"))
    }
    /// Lo mínimo y lo máximo que admite un reloj, en MHz.
    fn rango_reloj(&mut self, _reloj: Reloj) -> Result<(u32, u32), Fallo> {
        Err(Fallo::no_soportado("poner topes a los relojes de la gráfica"))
    }
    /// Topes de un reloj, en MHz.
    fn fijar_reloj(&mut self, _reloj: Reloj, _minimo: u32, _maximo: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("poner topes a los relojes de la gráfica"))
    }
    /// Las comprobaciones que trae de una parte. `Parte::Pantalla` puede apagar
    /// la imagen unos segundos y termina en `restaurar`; el servicio repone lo
    /// que hubiera.
    fn probar(&mut self, _parte: Parte) -> Vec<Comprobacion> {
        Vec::new()
    }
}
