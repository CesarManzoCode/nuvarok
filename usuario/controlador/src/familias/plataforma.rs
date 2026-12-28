//! La familia `plataforma`: lo que es del equipo y no de un bus ni de un
//! periférico. Batería, cargador, tapa y botones, brillo, luces, sensores,
//! ventiladores, perfiles, límites de carga, teclas especiales, vigilantes, TPM,
//! IPMI, huella y aceleradores. La aloja el servicio `buses`, cada controlador en
//! su hilo.
//!
//! Un controlador tiene **partes** (`partes`), cada una de una clase. Cada parte
//! se lee (`leer`), y la que admite órdenes las recibe (`ordenar`). Lo que pasa
//! solo llega como `Suceso`. Un aparato nuevo es un módulo más: no hace falta
//! cambiar este trait mientras sus partes sean de estas clases.
//!
//! La política (curvas de ventiladores, avisos de batería, qué hacen las teclas
//! de brillo) es del servicio; el controlador solo mueve el aparato.
//!
//! **Lo mínimo**: `partes` y `leer`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::interfaz::Paquete;

use crate::remoto::hid::PedidoHid;
use crate::buses::acpi::Valor;
use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!` y para el servicio.
pub struct Plataforma;

impl Familia for Plataforma {
    const NOMBRE: &'static str = "plataforma";
    type Controlador = Box<dyn ControladorPlataforma>;
}

/// El número de una parte dentro de su controlador.
pub type IdParte = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Bateria,
    /// La alimentación externa: cargador o adaptador.
    Fuente,
    Tapa,
    Boton,
    Teclas,
    BrilloPantalla,
    LuzTeclado,
    /// Luces de color (RGB).
    Luces,
    Sensor,
    Ventilador,
    /// Zona térmica: temperatura, límites y ventiladores que pide.
    Zona,
    Perfil,
    LimiteCarga,
    Vigilante,
    Tpm,
    Ipmi,
    Huella,
    Acelerador,
    /// Algo que se enciende y se apaga (cámara, sobremarcha del panel,
    /// conmutador de gráfica, un radio, bloqueo de Fn). Qué es lo dice su nombre.
    Interruptor,
}

/// Una parte de un controlador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parte {
    pub id: IdParte,
    pub clase: Clase,
    pub nombre: String,
    /// Su ruta del ACPI, si la tiene: con ella una zona nombra sus ventiladores.
    pub ruta: String,
}

// --- Batería y alimentación -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EstadoCarga {
    #[default]
    Desconocido,
    Cargando,
    Descargando,
    Llena,
    /// Conectada a la corriente y sin cargar ni descargar.
    Quieta,
}

/// En qué se cuentan las cargas de una batería (y sus tasas: mW o mA).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnidadCarga {
    #[default]
    MiliVatioHora,
    MiliAmperioHora,
}

/// `None` es «la batería no lo dice».
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bateria {
    pub presente: bool,
    pub estado: EstadoCarga,
    /// La batería dice que está en nivel crítico.
    pub critica: bool,
    pub unidad: UnidadCarga,
    /// La capacidad de fábrica.
    pub diseno: Option<u32>,
    /// La de la última carga completa.
    pub llena: Option<u32>,
    pub restante: Option<u32>,
    pub tasa: Option<u32>,
    pub tension_mv: Option<u32>,
    pub tension_diseno_mv: Option<u32>,
    /// Los niveles de aviso y de bajo que trae la batería.
    pub aviso: Option<u32>,
    pub bajo: Option<u32>,
    pub ciclos: Option<u32>,
    pub temperatura_mc: Option<i32>,
    pub fabricante: String,
    pub modelo: String,
    pub serie: String,
    pub quimica: String,
}

impl Bateria {
    /// De 0 a 100, sobre la última carga completa (o la de fábrica).
    pub fn porcentaje(&self) -> Option<u8> {
        let base = self.llena.or(self.diseno).filter(|c| *c != 0)?;
        let p = u64::from(self.restante?).saturating_mul(100) / u64::from(base);
        Some(p.min(100) as u8)
    }
}

// --- Brillo y luces ----------------------------------------------------------------------------

/// El brillo de la pantalla o de la luz del teclado.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Brillo {
    pub actual: u32,
    /// Los valores que admite, de menor a mayor. En la pantalla del ACPI son
    /// porcentajes; en un teclado, de 0 al máximo.
    pub niveles: Vec<u32>,
    /// El que el fabricante prefiere con y sin corriente.
    pub con_corriente: Option<u32>,
    pub con_bateria: Option<u32>,
}

impl Brillo {
    /// El nivel admitido más cercano.
    pub fn cercano(&self, valor: u32) -> Option<u32> {
        self.niveles.iter().copied().min_by_key(|n| n.abs_diff(valor))
    }

    /// El siguiente hacia arriba o hacia abajo desde el actual; el extremo si ya
    /// está en él.
    pub fn paso(&self, subir: bool) -> Option<u32> {
        let siguiente = if subir {
            self.niveles.iter().copied().filter(|n| *n > self.actual).min()
        } else {
            self.niveles.iter().copied().filter(|n| *n < self.actual).max()
        };
        siguiente.or_else(|| if subir { self.niveles.iter().copied().max() } else { self.niveles.iter().copied().min() })
    }
}

/// Lo que muestra una zona de luces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoZona {
    /// Posición en `Luces::efectos`.
    pub efecto: u8,
    /// Rojo, verde y azul.
    pub color: [u8; 3],
    pub brillo: u8,
    pub velocidad: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Luces {
    pub zonas: Vec<String>,
    pub efectos: Vec<String>,
    /// Uno por zona.
    pub estado: Vec<EstadoZona>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrdenLuces {
    /// `None`: todas.
    pub zona: Option<u8>,
    pub estado: EstadoZona,
}

// --- Sensores, ventiladores y zonas ------------------------------------------------------------

/// Qué mide un sensor; la unidad va con cada una.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Magnitud {
    /// Milésimas de °C.
    #[default]
    Temperatura,
    /// mV.
    Tension,
    /// mA.
    Corriente,
    /// mW.
    Potencia,
    /// mWh.
    Energia,
    /// Revoluciones por minuto.
    Giro,
    /// Milésimas de %.
    Porcentaje,
    /// Milésimas de % de humedad relativa.
    Humedad,
    /// Milésimas de lux.
    Iluminancia,
    /// mm hasta lo que se acerca; 0 si solo dice que hay algo cerca.
    Proximidad,
    /// mm/s² por eje.
    Aceleracion,
    /// Milirradianes por segundo por eje.
    VelocidadAngular,
    /// nT por eje.
    CampoMagnetico,
    /// Milésimas de grado.
    Angulo,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sensor {
    pub magnitud: Magnitud,
    pub valor: Option<i64>,
    pub minimo: Option<i64>,
    pub maximo: Option<i64>,
    pub critico: Option<i64>,
    pub alarma: bool,
}

/// Una lectura de tres ejes (x, y, z).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vector {
    pub magnitud: Magnitud,
    pub ejes: [i64; 3],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ventilador {
    pub rpm: Option<u32>,
    /// Lo que se le pide, de 0 a 100.
    pub porciento: Option<u8>,
    pub encendido: bool,
    /// Lo manda el sistema y no el firmware.
    pub manual: bool,
    /// Los porcentajes que admite; vacío si admite cualquiera.
    pub niveles: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mando {
    /// Lo decide el firmware (o queda como lo dejó, si el aparato no tiene modo
    /// automático propio).
    Firmware,
    /// De 0 a 100; el controlador usa el nivel admitido que no quede por debajo.
    Fijo(u8),
}

/// Un punto de enfriamiento activo de una zona.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NivelActivo {
    pub temperatura_mc: i32,
    /// Rutas del ACPI de los ventiladores que hay que encender desde ahí.
    pub ventiladores: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Zona {
    pub temperatura_mc: Option<i32>,
    pub critica_mc: Option<i32>,
    pub caliente_mc: Option<i32>,
    pub pasiva_mc: Option<i32>,
    /// Del más caliente al menos.
    pub activas: Vec<NivelActivo>,
    /// Cada cuánto pide el firmware que se mire; 0 si no dice.
    pub periodo_ms: u32,
}

// --- Perfiles, límites de carga y vigilantes ----------------------------------------------------

/// Cómo equilibra el firmware potencia, calor y ruido.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Perfil {
    BajoConsumo,
    Fresco,
    Silencioso,
    #[default]
    Equilibrado,
    EquilibradoRendimiento,
    Rendimiento,
    Personalizado,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Perfiles {
    pub disponibles: Vec<Perfil>,
    pub actual: Perfil,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimiteCarga {
    /// Desde qué porcentaje vuelve a cargar; `None` si no se puede elegir.
    pub inicio: Option<u8>,
    /// Hasta cuál carga.
    pub fin: Option<u8>,
    /// Los finales que admite; vacío si admite cualquiera.
    pub finales: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vigilante {
    pub activo: bool,
    pub plazo_s: u32,
    pub queda_s: Option<u32>,
    pub minimo_s: u32,
    pub maximo_s: u32,
    /// El último reinicio lo hizo él.
    pub reinicio_el: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdenVigilante {
    /// Lo enciende con ese plazo en segundos, o le cambia el plazo.
    Armar(u32),
    Latir,
    Parar,
}

// --- TPM e IPMI ---------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VersionTpm {
    V12,
    #[default]
    V20,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoTpm {
    pub version: VersionTpm,
    /// Por dónde se le habla: «CRB», «TIS por MMIO», «TIS por SPI»…
    pub interfaz: String,
    /// El identificador de fabricante del TCG, sus cuatro letras.
    pub fabricante: u32,
    pub firmware: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoIpmi {
    /// En BCD: 0x20 es 2.0.
    pub version: u8,
    pub fabricante: u32,
    pub producto: u16,
}

// --- Huella -------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoHuella {
    pub nombre: String,
    pub guardadas: u16,
    /// 0 si no dice.
    pub capacidad: u16,
    /// Hay una inscripción o una comparación en curso.
    pub ocupado: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plantilla {
    pub id: u32,
    pub nombre: String,
}

/// Las que esperan el dedo contestan `Hecho` enseguida y siguen con sucesos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrdenHuella {
    Listar,
    Inscribir { nombre: String },
    Verificar { id: u32 },
    Identificar,
    Cancelar,
    Borrar { id: u32 },
    BorrarTodas,
    /// Contesta `Bytes`: la huella en la forma en que se guarda fuera del
    /// controlador (lo que identifica a la del lector, o la plantilla si se
    /// compara en el equipo).
    Exportar { id: u32 },
    /// Vuelve a dar a conocer una huella exportada y contesta `Id`. Falla si el
    /// lector ya no la tiene.
    Importar { nombre: String, datos: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SucesoHuella {
    PonerDedo,
    QuitarDedo,
    Progreso { hechas: u8, total: u8 },
    Inscrita { id: u32 },
    Coincide { id: u32 },
    NoCoincide,
    /// La toma no sirvió: con qué hay que repetirla.
    Repetir(String),
    Fallo(String),
}

// --- Aceleradores -------------------------------------------------------------------------------

/// Un acelerador (NPU) se usa por contextos: cada uno con su memoria y sus colas,
/// aislados entre sí. Lo que se ejecuta es un búfer de órdenes del propio
/// acelerador, puesto en su memoria.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoAcelerador {
    pub nombre: String,
    /// La arquitectura para la que hay que compilar los programas.
    pub arquitectura: String,
    pub firmware: String,
    pub memoria_total: u64,
    pub memoria_libre: u64,
    pub contextos_maximos: u32,
    pub colas_por_contexto: u32,
}

/// Dónde tiene que quedar, en las direcciones del acelerador, un búfer. Quien
/// compiló el programa sabe cuál pide cada cosa; la que un acelerador no
/// distingue vale como `General`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZonaAcelerador {
    General,
    /// La que alcanzan también los núcleos de direcciones cortas (SHAVE).
    Baja,
    /// La del motor de copia (DMA).
    Alta,
    /// La de instrucciones y configuración que lee el propio acelerador.
    Programa,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdenAcelerador {
    /// Contesta `Id`.
    CrearContexto,
    /// Con él se van sus colas y su memoria.
    DestruirContexto { contexto: u32 },
    /// Contesta `Memoria`.
    Reservar { contexto: u32, bytes: u64 },
    /// Como `Reservar`, en la zona de direcciones que el programa necesite.
    ReservarEn { contexto: u32, bytes: u64, zona: ZonaAcelerador },
    Liberar { contexto: u32, bufer: u32 },
    /// Contesta `Id`. Mayor `prioridad`, antes.
    CrearCola { contexto: u32, prioridad: u8 },
    DestruirCola { contexto: u32, cola: u32 },
    /// Contesta `Secuencia`; al terminar llega un suceso con ella.
    Enviar { contexto: u32, cola: u32, bufer: u32, desplazamiento: u64, largo: u64 },
    /// Aborta lo que la cola tiene en curso.
    Cancelar { contexto: u32, cola: u32 },
    /// Como `CrearContexto`, con ese número de columnas de cómputo en los
    /// aceleradores que se reparten por columnas. Contesta `Id`.
    CrearContextoColumnas { columnas: u32 },
    /// Declara una unidad de cómputo del contexto: dónde está su configuración
    /// (dirección que dio `Memoria`, en la zona `Programa`) y qué función hace.
    /// Todas antes del primer `Ejecutar`.
    ConfigurarUnidad { contexto: u32, unidad: u32, configuracion: u64, funcion: u8 },
    /// Ejecuta en una unidad el programa de `instrucciones` (dirección en la
    /// zona `Programa`) con `palabras` de argumentos tomadas del principio del
    /// búfer `argumentos` (ninguno si `palabras` es 0). Contesta `Secuencia`.
    Ejecutar { contexto: u32, cola: u32, unidad: u32, instrucciones: u64, bytes: u32, argumentos: u32, palabras: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SucesoAcelerador {
    pub contexto: u32,
    pub cola: u32,
    pub secuencia: u64,
    /// `None` si terminó bien.
    pub error: Option<String>,
}

// --- Teclas y botones ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boton {
    Encendido,
    Reposo,
    Inicio,
    SubirVolumen,
    BajarVolumen,
    BloqueoRotacion,
    Otro(u32),
}

/// Teclas y conmutadores que no llegan por el teclado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tecla {
    Silencio,
    SubirVolumen,
    BajarVolumen,
    SilencioMicrofono,
    Camara,
    ModoAvion,
    PanelTactil,
    LuzTeclado,
    Perfil,
    Buscar,
    Ajustes,
    CambiarPantalla,
    Bloquear,
    Suspender,
    ModoTableta(bool),
    /// El código del fabricante, sin significado conocido.
    Otra(u32),
}

// --- Leer, ordenar y avisar ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lectura {
    /// La parte no tiene nada que leer (un botón).
    Nada,
    Bateria(Bateria),
    /// Si hay alimentación externa.
    Fuente(bool),
    /// Si está abierta.
    Tapa(bool),
    /// De la pantalla o de la luz del teclado.
    Brillo(Brillo),
    Luces(Luces),
    Sensor(Sensor),
    Vector(Vector),
    Ventilador(Ventilador),
    Zona(Zona),
    Perfiles(Perfiles),
    LimiteCarga(LimiteCarga),
    Vigilante(Vigilante),
    Tpm(InfoTpm),
    Ipmi(InfoIpmi),
    Huella(InfoHuella),
    Acelerador(InfoAcelerador),
    /// Si está encendido.
    Interruptor(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Orden {
    /// Pantalla o teclado: un valor de `Brillo::niveles`.
    Brillo(u32),
    Luces(OrdenLuces),
    Ventilador(Mando),
    Perfil(Perfil),
    LimiteCarga { inicio: Option<u8>, fin: Option<u8> },
    /// Que la batería avise al cruzar esta carga, en su unidad.
    AvisoBateria(u32),
    Vigilante(OrdenVigilante),
    /// Una orden entera del TPM, con su cabecera; contesta `Bytes` con la
    /// respuesta entera.
    Tpm(Vec<u8>),
    /// Contesta `Bytes`: el código de terminación y los datos.
    Ipmi { funcion: u8, orden: u8, datos: Vec<u8> },
    Huella(OrdenHuella),
    Acelerador(OrdenAcelerador),
    /// Encender o apagar un `Interruptor`.
    Interruptor(bool),
    /// La respuesta a `Novedad::PideSoltar`: lo que sigue en uso, o nada si ya
    /// está todo suelto.
    Soltado(Vec<String>),
}

pub enum Respuesta {
    Hecho,
    Bytes(Vec<u8>),
    Id(u32),
    Secuencia(u64),
    Plantillas(Vec<Plantilla>),
    /// Un búfer del acelerador, para mapearlo quien lo pidió.
    Memoria { bufer: u32, direccion: u64, memoria: Memoria },
}

/// Algo que pasó en una parte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suceso {
    pub parte: IdParte,
    pub que: Novedad,
}

/// Qué hay que soltar o comprobar en el resto del sistema antes de que una
/// parte haga algo. Quien pueda (`sistema`) contesta con `Orden::Soltado`; sin
/// respuesta, no se hace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Soltar {
    /// Lo que vive en la base que se va a separar: discos y monitores de su
    /// gráfica.
    Base,
    /// La pantalla va a quedar en la gráfica integrada o en la dedicada: que
    /// esa esté en marcha y la otra no lleve monitores.
    Grafica { integrada: bool },
    /// Tras el cambio: que la pantalla interna tenga imagen en esa gráfica.
    Imagen { integrada: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Novedad {
    /// Pide soltar o comprobar algo (ver `Soltar`).
    PideSoltar(Soltar),
    /// Cambió lo que se lee de ella: hay que volver a leerla.
    Cambio,
    Tapa {
        abierta: bool,
    },
    /// `pulsado` es `false` al soltarlo; los que no lo dicen mandan solo `true`.
    Boton {
        boton: Boton,
        pulsado: bool,
    },
    Tecla(Tecla),
    /// Las teclas de brillo de la pantalla, según el firmware.
    SubirBrillo,
    BajarBrillo,
    CiclarBrillo,
    BrilloMinimo,
    ApagarPantalla,
    Huella(SucesoHuella),
    Acelerador(SucesoAcelerador),
    Fallo(String),
}

/// Lo que hay que hacer si el proceso muere con algo en manos del sistema (un
/// ventilador en manual): se ejecuta desde el manejador de pánico, sin memoria.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rescate {
    /// Un método del propio aparato del ACPI del controlador.
    Acpi { metodo: String, argumentos: Vec<Valor> },
    /// Un byte en un puerto que el controlador tiene habilitado.
    Puerto { puerto: u16, valor: u8 },
    /// Un byte del controlador embebido, para el que lo tiene concedido.
    Embebido { direccion: u8, valor: u8 },
}

/// Un aparato que un controlador de plataforma publica para que lo tome otro
/// servicio por un canal (hoy, HID para `entrada`: ver `remoto::hid`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hijo {
    /// Con qué lo distingue su controlador; no cambia mientras exista.
    pub id: u16,
    /// El bus con que se publica.
    pub bus: &'static str,
    /// Con qué lo elige el catálogo en ese bus, y su nombre.
    pub nombre: &'static str,
}

/// Un controlador de plataforma. Lo llama un solo hilo, el suyo.
pub trait ControladorPlataforma: Comun {
    fn partes(&self) -> Vec<Parte>;

    /// Lee una parte. Puede esperar al aparato, con su plazo.
    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo>;

    fn ordenar(&mut self, _parte: IdParte, _orden: Orden) -> Result<Respuesta, Fallo> {
        Err(Fallo::no_soportado("esa orden en este aparato"))
    }

    /// Llegó el aviso `numero` que pidió (interrupción o `Notify`).
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }

    /// Cuándo hay que llamar a `vencer` (monotónico, ns).
    fn proximo_plazo(&self) -> i64 {
        i64::MAX
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        Vec::new()
    }

    /// Los aparatos que este publica para otros servicios. Se vuelve a preguntar
    /// tras cada aviso: lo que ya no está se retira.
    fn hijos(&mut self) -> Vec<Hijo> {
        Vec::new()
    }

    /// Un pedido de quien tomó el hijo `hijo`.
    fn hijo_pedir(&mut self, _hijo: u16, _pedido: &PedidoHid) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("este aparato no publica otros"))
    }

    /// Los informes de entrada llegados a los hijos, cada uno con el suyo.
    fn hijo_informes(&mut self) -> Vec<(u16, Vec<u8>)> {
        Vec::new()
    }

    /// Lo que devuelve el control al firmware si el proceso muere.
    fn rescate(&self) -> Vec<Rescate> {
        Vec::new()
    }
}
