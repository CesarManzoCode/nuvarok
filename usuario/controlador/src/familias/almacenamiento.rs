//! Controladores de almacenamiento: AHCI y otras SATA, IDE, NVMe, RAID y SAS por
//! hardware, lectores de tarjetas SD y eMMC, UFS, USB masivo, ópticas y cintas.
//! Los usa el servicio `disco`: un hilo por controlador, el único que lo llama.
//!
//! Un controlador anuncia **unidades** (un disco, un espacio de nombres NVMe, un
//! volumen RAID, una lectora) y ejecuta **órdenes** sobre ellas. Las unidades
//! aparecen y se van cuando quieran: también las del arranque llegan como
//! `CambioUnidad::Nueva`.
//!
//! # El camino de una orden
//! 1. El servicio llama a `encolar`. Si no hay lugar, la orden vuelve en el
//!    `Err` tal cual y se intenta de nuevo cuando termine otra.
//! 2. Tras una tanda llama a `empujar`: ahí se toca el timbre del aparato.
//! 3. Llegan avisos (`atender`) o pasa el tiempo (`revisar`).
//! 4. `novedades` entrega las `Terminada`. **Toda orden aceptada termina una vez
//!    y solo una**, en el orden que sea, también si la unidad se fue (`Ausente`).
//!
//! Un controlador que trabaja de a una puede hacerla entera dentro de `encolar`:
//! el servicio pide las `novedades` después de cada llamada.
//!
//! # La memoria
//! `Datos::Dma` trae tramos fijados en el dominio que dio `dma`. Siguen fijados
//! hasta que la orden termina: **no se da por terminada una orden, tampoco una
//! cancelada o vencida, mientras el aparato pueda tocar su memoria**. Si no hay
//! otra forma de asegurarlo, se reinicia el aparato. Los tramos cumplen los
//! límites de `InfoUnidad::limites`. Un controlador sin DMA propio (USB masivo)
//! contesta `None` en `dma` y recibe `Datos::Bytes`.
//!
//! # Los errores
//! El controlador se recupera solo: reintenta lo que tiene sentido reintentar,
//! reinicia lo que se colgó y repite las órdenes que se llevó el reinicio. Al
//! servicio le llega un `FalloOrden` cuando ya no hay más que hacer, con todo lo
//! que dijo el aparato.
//!
//! # Dormir
//! `suspender` deja en el medio lo que la unidad tenga en su caché. Al hibernar,
//! el servicio sigue escribiendo la imagen después de eso: antes de encolar con
//! el controlador suspendido llama a `reanudar`, y vuelve a suspender cuando no
//! queda nada en curso. Al que dice `atiende_suspendido` le encola directamente.
//!
//! Los que hacen falta para llegar al medio de arranque no pueden depender de un
//! firmware que esté en él: piden el suyo con `Firmware::leer_ya`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use biblioteca::interfaz::{ModoInterrupcion, Paquete};

use crate::fallo::{Causa, Fallo};
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
pub use crate::familias::buses::{CambioBus, Ofrecido};
use crate::modulo::Familia;
use crate::pci::Dma;
pub use crate::pci::dma::Tramo;

/// La familia, para `modulo!`.
pub struct Almacenamiento;

impl Familia for Almacenamiento {
    const NOMBRE: &'static str = "almacenamiento";
    type Controlador = Box<dyn ControladorAlmacenamiento>;
}

/// El número que el controlador le pone a una unidad. No se repite mientras viva
/// el controlador: el mismo disco enchufado otra vez es otra unidad.
pub type IdUnidad = u32;

// ---------------------------------------------------------------------------
// Unidades
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipoUnidad {
    /// Lee y escribe sectores.
    #[default]
    Disco,
    /// CD, DVD o Blu-ray: lee sectores y lo demás va por órdenes crudas SCSI.
    Optica,
    /// Secuencial: solo órdenes crudas SCSI.
    Cinta,
    /// Otro tipo de aparato SCSI (cambiador, escáner, caja de discos), con su
    /// número de INQUIRY: solo órdenes crudas.
    Otra(u8),
}

/// Por dónde habla la unidad con su controlador.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transporte {
    #[default]
    Desconocido,
    Sata,
    Ide,
    Sas,
    /// SCSI paralelo o canal de fibra.
    Scsi,
    Nvme,
    Usb,
    Sd,
    Mmc,
    Ufs,
    /// Un volumen que arma un controlador RAID.
    Raid,
    Disquete,
    Virtual,
}

impl Transporte {
    pub fn nombre(self) -> &'static str {
        match self {
            Transporte::Desconocido => "transporte desconocido",
            Transporte::Sata => "SATA",
            Transporte::Ide => "IDE",
            Transporte::Sas => "SAS",
            Transporte::Scsi => "SCSI",
            Transporte::Nvme => "NVMe",
            Transporte::Usb => "USB",
            Transporte::Sd => "SD",
            Transporte::Mmc => "eMMC",
            Transporte::Ufs => "UFS",
            Transporte::Raid => "RAID",
            Transporte::Disquete => "disquete",
            Transporte::Virtual => "virtual",
        }
    }
}

/// Cómo avisa el controlador que algo terminó.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Aviso {
    /// No avisa: se miran sus registros.
    #[default]
    Sondeo,
    Linea,
    Msi,
    MsiX,
}

impl From<ModoInterrupcion> for Aviso {
    fn from(modo: ModoInterrupcion) -> Aviso {
        match modo {
            ModoInterrupcion::Linea => Aviso::Linea,
            ModoInterrupcion::Msi => Aviso::Msi,
            ModoInterrupcion::MsiX => Aviso::MsiX,
        }
    }
}

/// Dónde está dentro del controlador.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lugar {
    /// Puerto, canal o ranura; en NVMe, el identificador del controlador.
    pub puerto: u32,
    /// Lo que hay detrás del puerto: el objetivo SCSI, el lugar en un
    /// multiplicador SATA, esclavo o maestro en IDE.
    pub objetivo: u32,
    /// LUN, o identificador del espacio de nombres.
    pub unidad: u64,
}

/// Capacidades de una unidad (`InfoUnidad::sabe`).
pub mod sabe {
    /// Escritura forzada al medio (`Que::Escribir::fua`). Sin él, el servicio
    /// escribe y después vacía.
    pub const FUA: u32 = 1 << 0;
    /// Tiene caché de escritura que hay que vaciar (`Que::Vaciar`).
    pub const VACIAR: u32 = 1 << 1;
    pub const DESCARTAR: u32 = 1 << 2;
    /// Tras descartar, lo descartado se lee en ceros.
    pub const DESCARTE_EN_CEROS: u32 = 1 << 3;
    /// Escribe ceros sin mandar los datos (`Que::Ceros`).
    pub const CEROS: u32 = 1 << 4;
    /// `Que::Salud`.
    pub const SALUD: u32 = 1 << 5;
    /// El medio se puede cambiar: puede no haber ninguno.
    pub const REMOVIBLE: u32 = 1 << 6;
    /// `Que::Medio`.
    pub const EXPULSAR: u32 = 1 << 7;
    /// La unidad entera se puede desenchufar en marcha.
    pub const ENCHUFABLE: u32 = 1 << 8;
    /// Órdenes crudas que admite `Que::Cruda`.
    pub const CRUDA_ATA: u32 = 1 << 9;
    pub const CRUDA_SCSI: u32 = 1 << 10;
    pub const CRUDA_NVME: u32 = 1 << 11;
    /// Encola órdenes en el aparato (NCQ, colas etiquetadas).
    pub const COLA: u32 = 1 << 12;
}

/// Lo que se cumple ahora en una unidad (`InfoUnidad::estado`).
pub mod estado {
    /// Protegida contra escritura, por un interruptor o por el aparato.
    pub const SOLO_LECTURA: u32 = 1 << 0;
    /// Removible sin medio puesto; `sectores` es 0.
    pub const SIN_MEDIO: u32 = 1 << 1;
    pub const CACHE_ESCRITURA: u32 = 1 << 2;
    pub const CACHE_LECTURA: u32 = 1 << 3;
    /// Bloqueada por contraseña: no se puede leer.
    pub const BLOQUEADA: u32 = 1 << 4;
    /// Está, pero no trabaja (se agotó la recuperación).
    pub const CAIDA: u32 = 1 << 5;
    /// Un volumen RAID sin toda su redundancia.
    pub const DEGRADADA: u32 = 1 << 6;
    /// Tiene el formato con metadatos de protección en uso.
    pub const PROTECCION: u32 = 1 << 7;
}

/// Lo que admite una orden de lectura o escritura de la unidad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limites {
    /// Sectores lógicos por orden.
    pub sectores: u32,
    /// Tramos por orden y bytes por tramo.
    pub tramos: u32,
    pub bytes_tramo: u32,
    /// A cuántos bytes tiene que empezar y medir cada tramo (potencia de dos).
    pub alineacion: u32,
    /// Ningún tramo cruza un múltiplo de esto; 0 = da igual.
    pub frontera: u64,
    /// Solo el primer tramo puede empezar a mitad de un múltiplo de esto y solo
    /// el último acabar ahí (las páginas de PRP de NVMe); 0 = da igual.
    pub sin_huecos: u32,
    /// Órdenes a la vez en la unidad.
    pub profundidad: u32,
}

impl Default for Limites {
    /// Lo que cumple cualquiera: 128 KiB en tramos de una página, de a una.
    fn default() -> Limites {
        Limites { sectores: 256, tramos: 32, bytes_tramo: 4096, alineacion: 512, frontera: 0, sin_huecos: 4096, profundidad: 1 }
    }
}

/// Límites del descarte y de la escritura de ceros.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LimitesDescarte {
    /// Rangos por orden (0 si no descarta) y sectores por rango.
    pub rangos: u32,
    pub sectores: u32,
    /// Granularidad con la que de verdad libera, y desde dónde se cuenta.
    pub granularidad: u32,
    pub alineacion: u32,
    /// Sectores por orden de ceros (0 si no la tiene).
    pub ceros: u32,
}

/// Todo lo que se sabe de una unidad.
#[derive(Clone, Debug, Default)]
pub struct InfoUnidad {
    pub tipo: TipoUnidad,
    pub transporte: Transporte,
    pub lugar: Lugar,
    pub fabricante: String,
    pub modelo: String,
    pub serie: String,
    pub firmware: String,
    /// Identificador único mundial (WWN, EUI-64, NGUID); vacío si no tiene.
    pub identificador: Vec<u8>,
    /// Sectores lógicos; 0 si no hay medio o no es de sectores.
    pub sectores: u64,
    /// Bytes de un sector lógico y de uno físico.
    pub tamano_sector: u32,
    pub tamano_fisico: u32,
    /// En qué sector lógico empieza el primer físico entero.
    pub alineacion: u32,
    /// Sectores en que conviene pedir, y su múltiplo; 0 si no lo dice.
    pub optimo: u32,
    /// Bytes de metadatos por sector lógico; el servicio no los ve.
    pub metadatos: u32,
    pub limites: Limites,
    pub descarte: LimitesDescarte,
    /// Bits de `sabe`.
    pub sabe: u32,
    /// Bits de `estado`.
    pub estado: u32,
    /// 0 no lo dice, 1 no rota, otro: vueltas por minuto.
    pub rotacion: u32,
    /// Velocidad del enlace en Mbit/s; 0 si no se sabe.
    pub velocidad: u32,
    pub aviso: Aviso,
    /// Órdenes que encola el aparato mismo; 0 o 1 si va de a una. Puede ser más
    /// que `limites.profundidad` si el controlador llena la cola con cada orden.
    pub cola: u32,
    /// Lo que contestó al identificarse, tal cual: 512 bytes de IDENTIFY en ATA,
    /// el INQUIRY en SCSI, el IDENTIFY del espacio de nombres en NVMe.
    pub identificacion: Vec<u8>,
    /// Lo demás que convenga mostrar, en líneas.
    pub notas: Vec<String>,
}

impl InfoUnidad {
    pub fn sabe(&self, bits: u32) -> bool {
        self.sabe & bits == bits
    }

    pub fn esta(&self, bits: u32) -> bool {
        self.estado & bits == bits
    }

    pub fn bytes(&self) -> u64 {
        self.sectores.saturating_mul(u64::from(self.tamano_sector))
    }
}

/// Algo que pasó con las unidades.
#[derive(Clone, Debug)]
pub enum CambioUnidad {
    Nueva { id: IdUnidad, info: Box<InfoUnidad> },
    /// Cambió el medio, el tamaño o el estado: trae la información entera.
    Cambio { id: IdUnidad, info: Box<InfoUnidad> },
    /// Ya no está. Antes o a la vez terminan sus órdenes con `Ausente`.
    Retirada { id: IdUnidad, motivo: String },
}

// ---------------------------------------------------------------------------
// Órdenes
// ---------------------------------------------------------------------------

/// Hacia dónde van los datos de una orden cruda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sentido {
    #[default]
    Ninguno,
    DelAparato,
    AlAparato,
}

/// Los datos de una orden.
#[derive(Clone, Debug, Default)]
pub enum Datos {
    #[default]
    Ninguno,
    /// Memoria fijada en el dominio de `ControladorAlmacenamiento::dma`.
    Dma(Vec<Tramo>),
    /// Para el controlador sin DMA propio. Al leer trae el largo pedido y vuelve
    /// lleno en `Terminada::datos`.
    Bytes(Vec<u8>),
}

impl Datos {
    pub fn largo(&self) -> usize {
        match self {
            Datos::Ninguno => 0,
            Datos::Dma(tramos) => tramos.iter().fold(0, |n, t| n.saturating_add(t.largo)),
            Datos::Bytes(b) => b.len(),
        }
    }
}

/// Un rango de sectores lógicos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rango {
    pub lba: u64,
    pub sectores: u64,
}

/// Los registros de una orden ATA, o los que dejó al terminar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegistrosAta {
    /// Orden al pedir, estado al terminar.
    pub orden: u8,
    /// Al terminar, el registro de error.
    pub caracteristicas: u16,
    pub cuenta: u16,
    /// 48 bits; en una orden de 28 van los 24 bajos y el resto en `aparato`.
    pub lba: u64,
    pub aparato: u8,
    pub auxiliar: u32,
}

/// Con qué protocolo viaja una orden ATA cruda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProtocoloAta {
    #[default]
    SinDatos,
    /// PIO, con los sectores por interrupción que use el controlador.
    Pio,
    Dma,
}

/// Una orden con el formato del aparato.
#[derive(Clone, Debug)]
pub enum Cruda {
    Ata { registros: RegistrosAta, protocolo: ProtocoloAta, sentido: Sentido, extendida: bool },
    /// El CDB, de 6 a 32 bytes.
    Scsi { cdb: Vec<u8>, sentido: Sentido },
    /// A la cola de administración o a la de E/S. El controlador pone el
    /// identificador, los punteros a los datos y, en las de E/S, el espacio de
    /// nombres de la unidad.
    Nvme { administracion: bool, codigo: u8, espacio: u32, cdw2: u32, cdw3: u32, cdw10_15: [u32; 6], sentido: Sentido },
}

impl Cruda {
    pub fn sentido(&self) -> Sentido {
        match self {
            Cruda::Ata { sentido, .. } | Cruda::Scsi { sentido, .. } | Cruda::Nvme { sentido, .. } => *sentido,
        }
    }
}

/// Lo que se hace con el medio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medio {
    Expulsar,
    Cargar,
    /// Impide o permite que lo saquen con el botón.
    Bloquear(bool),
}

#[derive(Clone, Debug)]
pub enum Que {
    Leer { lba: u64, sectores: u32 },
    /// `fua`: termina cuando está en el medio. Solo si anuncia `sabe::FUA`.
    Escribir { lba: u64, sectores: u32, fua: bool },
    /// Todo lo terminado antes queda en el medio.
    Vaciar,
    Descartar(Vec<Rango>),
    /// `liberar`: puede además soltar los bloques.
    Ceros { lba: u64, sectores: u32, liberar: bool },
    Cruda(Cruda),
    Medio(Medio),
    Salud,
}

impl Que {
    /// Hacia dónde van sus datos.
    pub fn sentido(&self) -> Sentido {
        match self {
            Que::Leer { .. } => Sentido::DelAparato,
            Que::Escribir { .. } => Sentido::AlAparato,
            Que::Cruda(c) => c.sentido(),
            _ => Sentido::Ninguno,
        }
    }

    pub fn nombre(&self) -> &'static str {
        match self {
            Que::Leer { .. } => "leer",
            Que::Escribir { fua: false, .. } => "escribir",
            Que::Escribir { fua: true, .. } => "escribir al medio",
            Que::Vaciar => "vaciar la caché",
            Que::Descartar(_) => "descartar",
            Que::Ceros { .. } => "escribir ceros",
            Que::Cruda(Cruda::Ata { .. }) => "orden ATA",
            Que::Cruda(Cruda::Scsi { .. }) => "orden SCSI",
            Que::Cruda(Cruda::Nvme { .. }) => "orden NVMe",
            Que::Medio(Medio::Expulsar) => "expulsar",
            Que::Medio(Medio::Cargar) => "cargar el medio",
            Que::Medio(Medio::Bloquear(_)) => "bloquear el medio",
            Que::Salud => "leer la salud",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Orden {
    /// La pone el servicio; no se repite entre las que están en curso.
    pub id: u64,
    pub unidad: IdUnidad,
    pub que: Que,
    pub datos: Datos,
    /// Cuánto puede tardar en el aparato; 0 = lo que use el controlador.
    pub plazo_ms: u32,
}

// ---------------------------------------------------------------------------
// Resultados
// ---------------------------------------------------------------------------

/// La salud de una unidad; `None` es que no lo dice.
#[derive(Clone, Debug, Default)]
pub struct Salud {
    /// El veredicto del propio aparato.
    pub bien: Option<bool>,
    /// En décimas de grado Celsius.
    pub temperatura: Option<i32>,
    pub temperatura_critica: Option<i32>,
    /// Desgaste estimado en porcentaje: puede pasar de 100.
    pub desgaste: Option<u8>,
    /// Bloques de repuesto que quedan, en porcentaje, y el mínimo aceptable.
    pub repuesto: Option<u8>,
    pub repuesto_minimo: Option<u8>,
    pub horas: Option<u64>,
    pub encendidos: Option<u64>,
    pub apagones: Option<u64>,
    pub bytes_leidos: Option<u128>,
    pub bytes_escritos: Option<u128>,
    /// Errores del medio sin corregir y sectores cambiados por otros.
    pub errores_medio: Option<u64>,
    pub reasignados: Option<u64>,
    /// Lo que está mal, en frases.
    pub avisos: Vec<String>,
    /// Lo propio de este aparato, con su nombre y su valor en texto.
    pub otros: Vec<(String, String)>,
}

/// Lo que contestó el aparato a una orden, tal cual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RespuestaCruda {
    Ata(RegistrosAta),
    /// Byte de estado, datos de sentido y bytes que no se transfirieron.
    Scsi { estado: u8, sentido: Vec<u8>, resto: u32 },
    /// Las dos primeras palabras de la terminación y el estado sin el bit de fase
    /// (bits 0-7 código, 8-10 tipo, 11-12 CRD, 13 más, 14 no reintentar).
    Nvme { resultado: u64, estado: u16 },
}

#[derive(Clone, Debug, Default)]
pub enum Respuesta {
    #[default]
    Nada,
    /// Bytes movidos.
    Movidos(u64),
    Salud(Box<Salud>),
    /// Una orden cruda terminó bien, con lo que se movió.
    Cruda { respuesta: RespuestaCruda, movidos: u64 },
}

/// Qué clase de fallo fue: es lo que decide qué hacer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaseFallo {
    /// El medio no se puede leer o escribir en ese lugar.
    Medio,
    /// No coinciden los datos con su protección de extremo a extremo.
    Proteccion,
    SoloLectura,
    SinMedio,
    /// Se cambió el medio o la unidad se reinició: lo sabido ya no vale.
    MedioCambiado,
    NoSoportado,
    Argumento,
    FueraDeRango,
    /// Otro equipo la tiene reservada.
    Reservada,
    /// Sin bloques libres en un aparato que los asigna al escribir.
    SinEspacio,
    /// La unidad todavía se está preparando.
    NoLista,
    Plazo,
    Cancelada,
    /// Se perdió algo en el cable o en el bus.
    Enlace,
    /// El aparato dice que falló él.
    Aparato,
    Ausente,
    Suspendido,
    /// Una marca, el fin de los datos o un bloque de otro tamaño (cintas).
    Secuencial,
}

impl ClaseFallo {
    pub fn nombre(self) -> &'static str {
        match self {
            ClaseFallo::Medio => "error del medio",
            ClaseFallo::Proteccion => "la protección de los datos no coincide",
            ClaseFallo::SoloLectura => "protegida contra escritura",
            ClaseFallo::SinMedio => "sin medio",
            ClaseFallo::MedioCambiado => "cambió el medio o se reinició",
            ClaseFallo::NoSoportado => "no soportado",
            ClaseFallo::Argumento => "pedido inválido",
            ClaseFallo::FueraDeRango => "fuera de la unidad",
            ClaseFallo::Reservada => "reservada por otro",
            ClaseFallo::SinEspacio => "sin espacio en el aparato",
            ClaseFallo::NoLista => "no está lista",
            ClaseFallo::Plazo => "no terminó a tiempo",
            ClaseFallo::Cancelada => "cancelada",
            ClaseFallo::Enlace => "error en el enlace",
            ClaseFallo::Aparato => "falló el aparato",
            ClaseFallo::Ausente => "la unidad ya no está",
            ClaseFallo::Suspendido => "el controlador está suspendido",
            ClaseFallo::Secuencial => "marca o fin de la cinta",
        }
    }
}

/// Por qué falló una orden, con todo lo que dijo el aparato.
#[derive(Clone, Debug)]
pub struct FalloOrden {
    pub clase: ClaseFallo,
    pub texto: String,
    /// El primer sector malo, si el aparato lo dijo.
    pub lba: Option<u64>,
    pub respuesta: Option<RespuestaCruda>,
}

impl FalloOrden {
    pub fn nuevo(clase: ClaseFallo, texto: impl Into<String>) -> FalloOrden {
        FalloOrden { clase, texto: texto.into(), lba: None, respuesta: None }
    }

    pub fn no_soportado(que: &str) -> FalloOrden {
        FalloOrden::nuevo(ClaseFallo::NoSoportado, format!("{}: no está soportado", que))
    }

    pub fn con_respuesta(mut self, respuesta: RespuestaCruda) -> FalloOrden {
        self.respuesta = Some(respuesta);
        self
    }

    pub fn en_lba(mut self, lba: Option<u64>) -> FalloOrden {
        self.lba = lba;
        self
    }

    /// Antepone dónde pasó.
    pub fn en(mut self, donde: &str) -> FalloOrden {
        self.texto = format!("{}: {}", donde, self.texto);
        self
    }
}

impl fmt::Display for FalloOrden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.clase.nombre(), self.texto)?;
        if let Some(lba) = self.lba {
            write!(f, " (sector {})", lba)?;
        }
        Ok(())
    }
}

impl From<Fallo> for FalloOrden {
    fn from(f: Fallo) -> FalloOrden {
        let clase = match f.causa {
            Causa::NoSoportado | Causa::NoEsSuyo => ClaseFallo::NoSoportado,
            Causa::Ausente => ClaseFallo::Ausente,
            Causa::PlazoVencido => ClaseFallo::Plazo,
            Causa::Suspendido => ClaseFallo::Suspendido,
            Causa::Argumento => ClaseFallo::Argumento,
            Causa::Protocolo | Causa::Rechazado | Causa::Lleno | Causa::FaltaFirmware | Causa::Sistema(_) => ClaseFallo::Aparato,
        };
        FalloOrden::nuevo(clase, f.texto)
    }
}

/// Una orden que acabó.
#[derive(Clone, Debug)]
pub struct Terminada {
    pub id: u64,
    pub resultado: Result<Respuesta, FalloOrden>,
    /// Los mismos datos que trajo la orden.
    pub datos: Datos,
}

/// Lo que hay para recoger.
#[derive(Default)]
pub struct Novedades {
    pub terminadas: Vec<Terminada>,
    /// En el orden en que pasaron.
    pub cambios: Vec<CambioUnidad>,
    /// Funciones de otro bus que cuelgan de este controlador (SDIO en un lector
    /// de tarjetas): el servicio las publica como aparatos.
    pub ofrecidos: Vec<CambioBus>,
}

impl Novedades {
    pub fn vacias(&self) -> bool {
        self.terminadas.is_empty() && self.cambios.is_empty() && self.ofrecidos.is_empty()
    }
}

/// Cuánto ahorrar mientras no se usa una unidad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ahorro {
    /// Lo que dejó el firmware del equipo.
    #[default]
    ComoEstaba,
    /// Nada: la menor espera posible.
    Ninguno,
    /// Lo que no se note.
    Medio,
    /// Todo lo que admita el aparato, aunque tarde en despertar.
    Maximo,
    /// Detener el motor o dormirla ya; despierta con la próxima orden.
    DormirYa,
}

/// Cuentas de una unidad desde que apareció.
#[derive(Clone, Debug, Default)]
pub struct Contadores {
    pub ordenes: u64,
    pub errores: u64,
    /// Veces que hubo que reintentar, y reinicios para recuperarse.
    pub reintentos: u64,
    pub recuperaciones: u64,
    pub sectores_leidos: u64,
    pub sectores_escritos: u64,
    pub interrupciones: u64,
    pub otros: Vec<(String, u64)>,
}

pub trait ControladorAlmacenamiento: Comun {
    /// El dominio en que se fija la memoria de las órdenes; `None` si quiere los
    /// datos en `Datos::Bytes`. No cambia mientras viva el controlador.
    fn dma(&self) -> Option<Dma>;

    /// Toma una orden y vuelve enseguida, o la devuelve si ahora no hay lugar.
    /// Una que está mal o que no se sabe hacer se acepta y termina con su fallo.
    fn encolar(&mut self, orden: Orden) -> Result<(), Orden>;

    /// Terminó una tanda de `encolar`.
    fn empujar(&mut self) {}

    /// Llegó el aviso `numero` de los suyos: recoge lo terminado y vuelve a
    /// habilitar la interrupción. Puede llegar alguno de más.
    fn atender(&mut self, numero: u32, paquete: &Paquete);

    /// Pasó `espera_ms` sin nada: mira los plazos, lo que se colgó, el medio que
    /// no avisa y las interrupciones que no llegaron.
    fn revisar(&mut self);

    /// Cada cuánto quiere que se llame a `revisar`. Se pregunta en cada vuelta:
    /// con algo en marcha puede pedir menos.
    fn espera_ms(&self) -> u32 {
        1000
    }

    /// Lo que pasó desde la última vez. Se pide después de cada otra llamada.
    fn novedades(&mut self) -> Novedades;

    /// Después de `suspender` igual atiende órdenes, porque solo vacía las cachés
    /// y no apaga nada: el servicio no lo reanuda para escribir la hibernación.
    fn atiende_suspendido(&self) -> bool {
        false
    }

    /// Intenta sacar una orden en curso. Igual termina, con `Cancelada` o con lo
    /// que haya alcanzado a pasar.
    fn cancelar(&mut self, _id: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cancelar una orden"))
    }

    /// Reinicia una unidad que no responde. Lo que tenía en curso se repite o
    /// termina con su fallo.
    fn reiniciar_unidad(&mut self, _id: IdUnidad) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reiniciar la unidad"))
    }

    fn ahorrar(&mut self, _id: IdUnidad, _cuanto: Ahorro) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir el ahorro de energía"))
    }

    /// Busca otra vez unidades en un bus que no avisa.
    fn buscar(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("buscar unidades de nuevo"))
    }

    fn contadores(&self, _id: IdUnidad) -> Contadores {
        Contadores::default()
    }

    /// Los últimos fallos de la unidad, enteros y en orden (D-035).
    fn registro(&self, _id: IdUnidad) -> Vec<String> {
        Vec::new()
    }
}
