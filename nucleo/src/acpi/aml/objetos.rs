//! Objetos del intérprete: los datos con que se calcula (`Dato`), las
//! referencias, y lo que cuelga de cada nodo del espacio de nombres (`Objeto`).
//!
//! Los búferes, las cadenas y los paquetes se comparten con `Rc<RefCell<…>>`
//! porque AML los modifica a través de referencias (`Index`, `CreateField`,
//! argumentos). Nada de esto sale del intérprete: hacia afuera se entrega un
//! `Valor` copiado.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell, RefMut};

use super::analisis::Codigo;
use super::espacio::IdNodo;
use super::interprete::Interprete;
use super::nombres::NombreAml;
use super::{ErrorAml, MAX_ANIDAMIENTO};

pub(super) type Bytes = Rc<RefCell<Vec<u8>>>;
pub(super) type Elementos = Rc<RefCell<Vec<Dato>>>;
pub(super) type Celda = Rc<RefCell<Dato>>;

/// Valor con que trabaja el intérprete.
#[derive(Clone)]
pub(super) enum Dato {
    /// Sin iniciar (local o argumento vacío, elemento de paquete sin valor).
    Ninguno,
    Entero(u64),
    /// Cadena ASCII sin el cero final.
    Cadena(Bytes),
    Bufer(Bytes),
    Paquete(Elementos),
    Referencia(Referencia),
    /// Nombre dentro de un paquete, que se resuelve cuando se usa.
    Nombre { nombre: NombreAml, ambito: IdNodo },
    /// Manija de una tabla cargada con `Load` o `LoadTable` (DDBHandle).
    Tabla(u16),
}

/// Referencia a un objeto (`RefOf`, `Index`, `CondRefOf`).
#[derive(Clone)]
pub(super) enum Referencia {
    /// Un objeto con nombre.
    Nodo(IdNodo),
    /// Un local o un argumento.
    Celda(Celda),
    /// Un byte de un búfer.
    Bufer(Bytes, usize),
    /// Un carácter de una cadena.
    Cadena(Bytes, usize),
    /// Un elemento de un paquete.
    Paquete(Elementos, usize),
}

/// Toma prestado para leer; dos préstamos incompatibles a la vez serían un
/// error del propio intérprete, nunca un pánico.
pub(super) fn prestar<T>(celda: &RefCell<T>) -> Result<Ref<'_, T>, ErrorAml> {
    celda
        .try_borrow()
        .map_err(|_| fallo!(Interno, "un objeto AML se usó mientras se modificaba"))
}

/// Toma prestado para modificar.
pub(super) fn prestar_mut<T>(celda: &RefCell<T>) -> Result<RefMut<'_, T>, ErrorAml> {
    celda
        .try_borrow_mut()
        .map_err(|_| fallo!(Interno, "un objeto AML se modificó mientras se usaba"))
}

impl Dato {
    pub(super) fn cadena(bytes: Vec<u8>) -> Dato {
        Dato::Cadena(Rc::new(RefCell::new(bytes)))
    }

    pub(super) fn bufer(bytes: Vec<u8>) -> Dato {
        Dato::Bufer(Rc::new(RefCell::new(bytes)))
    }

    pub(super) fn paquete(elementos: Vec<Dato>) -> Dato {
        Dato::Paquete(Rc::new(RefCell::new(elementos)))
    }

    pub(super) fn celda(dato: Dato) -> Celda {
        Rc::new(RefCell::new(dato))
    }

    /// Nombre del tipo, para los mensajes.
    pub(super) fn nombre_tipo(&self) -> &'static str {
        match self {
            Dato::Ninguno => "sin iniciar",
            Dato::Entero(_) => "entero",
            Dato::Cadena(_) => "cadena",
            Dato::Bufer(_) => "búfer",
            Dato::Paquete(_) => "paquete",
            Dato::Referencia(_) => "referencia",
            Dato::Nombre { .. } => "nombre",
            Dato::Tabla(_) => "tabla cargada",
        }
    }

    /// Copia independiente: los búferes, las cadenas y los paquetes se
    /// duplican; las referencias se copian como referencias.
    pub(super) fn copia_profunda(&self, profundidad: usize) -> Result<Dato, ErrorAml> {
        if profundidad > MAX_ANIDAMIENTO {
            return Err(fallo!(Limite, "paquetes anidados a más de {} niveles", MAX_ANIDAMIENTO));
        }
        Ok(match self {
            Dato::Cadena(b) => Dato::cadena(prestar(b)?.clone()),
            Dato::Bufer(b) => Dato::bufer(prestar(b)?.clone()),
            Dato::Paquete(p) => {
                let originales = prestar(p)?;
                let mut copia = Vec::new();
                copia
                    .try_reserve_exact(originales.len())
                    .map_err(|_| fallo!(SinMemoria, "no hay memoria para copiar un paquete"))?;
                for elemento in originales.iter() {
                    copia.push(elemento.copia_profunda(profundidad + 1)?);
                }
                Dato::paquete(copia)
            }
            otro => otro.clone(),
        })
    }
}

/// Un método definido en una tabla.
#[derive(Clone)]
pub(super) struct Metodo {
    pub(super) codigo: Codigo,
    /// Índice de la tabla en `Interprete::tablas`.
    pub(super) tabla: u16,
    /// Desplazamiento del primer término del cuerpo.
    pub(super) inicio: usize,
    /// Desplazamiento del final del cuerpo.
    pub(super) fin: usize,
    pub(super) argumentos: u8,
}

/// Un método escrito en Rust (`\_OSI`).
#[derive(Clone, Copy)]
pub(super) struct Nativo {
    pub(super) argumentos: u8,
    pub(super) funcion: fn(&mut Interprete, &[Dato]) -> Result<Dato, ErrorAml>,
}

/// Dirección de configuración PCI de un aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirPci {
    pub(super) segmento: u16,
    pub(super) bus: u8,
    pub(super) dispositivo: u8,
    pub(super) funcion: u8,
}

/// Estado de la dirección PCI de una región PCI_Config.
#[derive(Clone, Copy)]
pub(super) enum EstadoPci {
    SinResolver,
    /// Se está calculando: si el cálculo vuelve a esta región es un ciclo.
    Resolviendo,
    Resuelta(DirPci),
}

/// Región de operación (`OperationRegion` o `DataTableRegion`).
pub(super) struct Region {
    pub(super) espacio: u8,
    pub(super) base: u64,
    pub(super) largo: u64,
    pub(super) pci: EstadoPci,
    /// Bytes de la tabla, solo para `DataTableRegion`.
    pub(super) datos: Option<&'static [u8]>,
}

/// A qué está atado un campo.
#[derive(Clone)]
pub(super) enum ClaseCampo {
    /// `Field`: directo sobre una región.
    Region(IdNodo),
    /// `IndexField`: se escribe el desplazamiento en `indice` y se lee o escribe `datos`.
    Indice { indice: IdNodo, datos: IdNodo },
    /// `BankField`: se escribe `valor` en `banco` y se accede a la región.
    Banco { region: IdNodo, banco: IdNodo, valor: u64 },
}

/// Un campo de una región (FieldUnit).
#[derive(Clone)]
pub(super) struct Campo {
    pub(super) clase: ClaseCampo,
    pub(super) bit_inicio: u64,
    pub(super) bits: u64,
    /// AccessType: 0 Any, 1 Byte, 2 Word, 3 DWord, 4 QWord, 5 Buffer.
    pub(super) acceso: u8,
    /// LockRule: tomar el candado global del firmware durante el acceso.
    pub(super) bloqueo: bool,
    /// UpdateRule: 0 Preserve, 1 WriteAsOnes, 2 WriteAsZeros.
    pub(super) actualizacion: u8,
    /// AccessAttrib (SMBus, GenericSerialBus).
    pub(super) atributo: u8,
    /// AccessLength de ExtendedAccessField.
    pub(super) largo_acceso: u8,
    /// Descriptor de conexión (`Connection`), para GPIO y GenericSerialBus.
    pub(super) conexion: Option<Rc<Vec<u8>>>,
    /// Primer pin del campo dentro de los de su conexión (GPIO): los bits de
    /// los campos con nombre desde la última `Connection`.
    pub(super) pin_conexion: u64,
}

/// Un campo de un búfer (`CreateField` y sus variantes).
#[derive(Clone)]
pub(super) struct CampoBufer {
    pub(super) bufer: Bytes,
    pub(super) bit_inicio: u64,
    pub(super) bits: u64,
}

/// Un mutex de AML. El nivel de sincronización no se guarda: esperar un mutex
/// de otra evaluación tiene plazo, así que un orden malo no congela nada.
pub(super) struct MutexAml {
    /// Veces que su dueña lo tomó. La dueña es la evaluación que lo tiene en
    /// su lista de tomados (`Interprete::mutex_tomados`).
    pub(super) cuenta: u32,
    /// `\_GL`: además del mutex se toma el candado global del firmware.
    pub(super) global: bool,
}

/// Lo que cuelga de un nodo del espacio de nombres.
pub(super) enum Objeto {
    /// Solo un ámbito (`\`, `\_GPE`, `\_PR`, o un `Scope` a un nombre que no existía).
    Ambito,
    Dato(Dato),
    Metodo(Metodo),
    Nativo(Nativo),
    Dispositivo,
    /// `Processor` (obsoleto, lo sigue usando el firmware de AMD) con su ProcessorID.
    Procesador { id: u8 },
    /// `PowerResource`: SystemLevel (el estado S más hondo en que debe seguir
    /// encendido) y ResourceOrder (se encienden en orden creciente).
    RecursoEnergia { nivel: u8, orden: u16 },
    ZonaTermica,
    Region(Region),
    Campo(Campo),
    CampoBufer(CampoBufer),
    Mutex(MutexAml),
    /// Evento con su cuenta de señales pendientes.
    Evento(u64),
    Alias(IdNodo),
}

impl Objeto {
    pub(super) fn tipo(&self) -> TipoObjeto {
        match self {
            Objeto::Ambito => TipoObjeto::Ambito,
            Objeto::Dato(d) => match d {
                Dato::Ninguno => TipoObjeto::SinIniciar,
                Dato::Entero(_) => TipoObjeto::Entero,
                Dato::Cadena(_) => TipoObjeto::Cadena,
                Dato::Bufer(_) => TipoObjeto::Bufer,
                Dato::Paquete(_) => TipoObjeto::Paquete,
                Dato::Tabla(_) => TipoObjeto::TablaCargada,
                Dato::Referencia(_) | Dato::Nombre { .. } => TipoObjeto::Referencia,
            },
            Objeto::Metodo(_) | Objeto::Nativo(_) => TipoObjeto::Metodo,
            Objeto::Dispositivo => TipoObjeto::Dispositivo,
            Objeto::Procesador { .. } => TipoObjeto::Procesador,
            Objeto::RecursoEnergia { .. } => TipoObjeto::RecursoEnergia,
            Objeto::ZonaTermica => TipoObjeto::ZonaTermica,
            Objeto::Region(_) => TipoObjeto::Region,
            Objeto::Campo(_) => TipoObjeto::CampoUnidad,
            Objeto::CampoBufer(_) => TipoObjeto::CampoBufer,
            Objeto::Mutex(_) => TipoObjeto::Mutex,
            Objeto::Evento(_) => TipoObjeto::Evento,
            Objeto::Alias(_) => TipoObjeto::Alias,
        }
    }

    /// `true` si el objeto tiene un valor que se lee al nombrarlo.
    pub(super) fn tiene_valor(&self) -> bool {
        matches!(self, Objeto::Dato(_) | Objeto::Campo(_) | Objeto::CampoBufer(_))
    }

    /// `true` si puede contener otros objetos (para `_INI` y `_STA`).
    pub(super) fn es_aparato(&self) -> bool {
        matches!(
            self,
            Objeto::Dispositivo | Objeto::Procesador { .. } | Objeto::ZonaTermica
        )
    }
}

/// Tipo de un objeto del espacio de nombres. Los números de `codigo()` son los
/// de `ObjectType` (ACPI 6.x, 19.6.97).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoObjeto {
    SinIniciar,
    Entero,
    Cadena,
    Bufer,
    Paquete,
    CampoUnidad,
    Dispositivo,
    Evento,
    Metodo,
    Mutex,
    Region,
    RecursoEnergia,
    Procesador,
    ZonaTermica,
    CampoBufer,
    TablaCargada,
    Depuracion,
    /// Un nombre que solo es ámbito (`\_GPE`, `\_PR`).
    Ambito,
    /// Un objeto que guarda una referencia a otro.
    Referencia,
    /// Un alias a otro objeto (`Alias`).
    Alias,
}

impl TipoObjeto {
    /// El número que devuelve `ObjectType`.
    pub const fn codigo(self) -> u64 {
        match self {
            TipoObjeto::SinIniciar | TipoObjeto::Ambito | TipoObjeto::Referencia | TipoObjeto::Alias => 0,
            TipoObjeto::Entero => 1,
            TipoObjeto::Cadena => 2,
            TipoObjeto::Bufer => 3,
            TipoObjeto::Paquete => 4,
            TipoObjeto::CampoUnidad => 5,
            TipoObjeto::Dispositivo => 6,
            TipoObjeto::Evento => 7,
            TipoObjeto::Metodo => 8,
            TipoObjeto::Mutex => 9,
            TipoObjeto::Region => 10,
            TipoObjeto::RecursoEnergia => 11,
            TipoObjeto::Procesador => 12,
            TipoObjeto::ZonaTermica => 13,
            TipoObjeto::CampoBufer => 14,
            TipoObjeto::TablaCargada => 15,
            TipoObjeto::Depuracion => 16,
        }
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            TipoObjeto::SinIniciar => "sin iniciar",
            TipoObjeto::Entero => "entero",
            TipoObjeto::Cadena => "cadena",
            TipoObjeto::Bufer => "búfer",
            TipoObjeto::Paquete => "paquete",
            TipoObjeto::CampoUnidad => "campo",
            TipoObjeto::Dispositivo => "dispositivo",
            TipoObjeto::Evento => "evento",
            TipoObjeto::Metodo => "método",
            TipoObjeto::Mutex => "mutex",
            TipoObjeto::Region => "región",
            TipoObjeto::RecursoEnergia => "recurso de energía",
            TipoObjeto::Procesador => "procesador",
            TipoObjeto::ZonaTermica => "zona térmica",
            TipoObjeto::CampoBufer => "campo de búfer",
            TipoObjeto::TablaCargada => "tabla cargada",
            TipoObjeto::Depuracion => "depuración",
            TipoObjeto::Ambito => "ámbito",
            TipoObjeto::Referencia => "referencia",
            TipoObjeto::Alias => "alias",
        }
    }
}
