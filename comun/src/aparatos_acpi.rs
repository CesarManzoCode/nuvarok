//! Interfaz de los aparatos que solo describe ACPI: las llamadas 278 a 284.
//!
//! Un controlador enumera los aparatos (`AcpiAparatoInfo`), toma el suyo en
//! exclusiva (`AcpiAparatoAbrir`, objeto `AparatoAcpi`) y con esa manija
//! evalúa sus métodos, usa lo que declara su `_CRS` (memoria, puertos,
//! interrupciones, pines), cambia su energía y oye sus `Notify`. El que
//! maneja un bus atiende los accesos que hace el AML por ese bus
//! (`AcpiEspacioAtender`), y el de unos pines dispara sus interrupciones
//! (`orden::GPIO_*`).
//!
//! Los recursos se leen con `recursos_acpi::recursos`; los valores de AML
//! viajan en el formato de `llamadas::valor_acpi`.

/// Bytes de la ruta de un aparato en `InfoAparatoAcpi`.
pub const MAX_RUTA: usize = 256;
/// Bytes de un identificador (`_HID` o un elemento de `_CID`).
pub const MAX_ID: usize = 16;
/// Identificadores compatibles (`_CID`) que caben en `InfoAparatoAcpi`.
pub const MAX_COMPATIBLES: usize = 8;
/// Bytes de un `_UID` escrito como texto.
pub const MAX_UID: usize = 64;
/// Bytes del resultado serializado de un método.
pub const MAX_RESULTADO: usize = 1 << 20;
/// Plazo de una evaluación si se pide 0, en ns.
pub const PLAZO_EVALUAR_NS: u64 = 10_000_000_000;
/// Plazo más largo que se admite para una evaluación, en ns.
pub const PLAZO_EVALUAR_MAXIMO_NS: u64 = 60_000_000_000;
/// Cuánto espera el AML la respuesta de quien atiende un espacio, en ns.
pub const PLAZO_ESPACIO_NS: u64 = 3_000_000_000;

/// Lo que un aparato tiene (bits de `InfoAparatoAcpi::tiene`).
pub mod tiene {
    pub const HID: u32 = 1 << 0;
    pub const CID: u32 = 1 << 1;
    pub const UID: u32 = 1 << 2;
    pub const ADR: u32 = 1 << 3;
    /// Tiene `_STA` propio (sin él, `estado` es 0x0F).
    pub const STA: u32 = 1 << 4;
    pub const CRS: u32 = 1 << 5;
    pub const PRS: u32 = 1 << 6;
    pub const SRS: u32 = 1 << 7;
    pub const DIS: u32 = 1 << 8;
    pub const DEP: u32 = 1 << 9;
    pub const DSD: u32 = 1 << 10;
    pub const DSM: u32 = 1 << 11;
    pub const PRW: u32 = 1 << 12;
    /// Se le puede cambiar la energía (`_PSx` o `_PRx`).
    pub const ENERGIA: u32 = 1 << 13;
    /// `funcion_pci` es válida.
    pub const PCI: u32 = 1 << 14;
    /// Lo tiene abierto un controlador.
    pub const ENTREGADO: u32 = 1 << 15;
    /// Lo atiende el núcleo (controlador embebido, GED): no se entrega.
    pub const DEL_NUCLEO: u32 = 1 << 16;
    /// Tiene mecanismo de WMI (`_WDG`).
    pub const WMI: u32 = 1 << 17;
    /// Algún `_CID` no cupo en `compatibles`.
    pub const CID_CORTADO: u32 = 1 << 18;
}

/// `AcpiAparatoInfo`. Los textos van rellenos con ceros.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoAparatoAcpi {
    /// Bits de `tiene`.
    pub tiene: u32,
    /// `_STA`: 0 presente, 1 habilitado, 2 visible, 3 funciona, 4 batería puesta.
    pub estado: u32,
    /// Índice del padre en la misma lista (`SIN_PADRE_ACPI` si no hay).
    pub padre: u32,
    pub cantidad_compatibles: u32,
    pub direccion: u64,
    /// Función PCI que describe, empacada como en `AparatoObtener`.
    pub funcion_pci: u64,
    pub ruta: [u8; MAX_RUTA],
    pub hid: [u8; MAX_ID],
    pub compatibles: [[u8; MAX_ID]; MAX_COMPATIBLES],
    /// `_UID` como texto (un entero, en decimal).
    pub uid: [u8; MAX_UID],
}

/// El aparato no tiene padre en la lista.
pub const SIN_PADRE_ACPI: u32 = u32::MAX;

impl InfoAparatoAcpi {
    pub const VACIA: InfoAparatoAcpi = InfoAparatoAcpi {
        tiene: 0,
        estado: 0,
        padre: SIN_PADRE_ACPI,
        cantidad_compatibles: 0,
        direccion: 0,
        funcion_pci: 0,
        ruta: [0; MAX_RUTA],
        hid: [0; MAX_ID],
        compatibles: [[0; MAX_ID]; MAX_COMPATIBLES],
        uid: [0; MAX_UID],
    };

    pub fn ruta(&self) -> &str {
        texto(&self.ruta)
    }

    pub fn hid(&self) -> &str {
        texto(&self.hid)
    }

    pub fn uid(&self) -> &str {
        texto(&self.uid)
    }

    pub fn compatibles(&self) -> impl Iterator<Item = &str> {
        self.compatibles.iter().take(self.cantidad_compatibles as usize).map(|c| texto(c))
    }

    /// `true` si `_HID` o algún `_CID` es `id`.
    pub fn es(&self, id: &str) -> bool {
        self.hid() == id || self.compatibles().any(|c| c == id)
    }
}

/// El texto de un arreglo relleno con ceros (vacío si no es UTF-8).
pub fn texto(bytes: &[u8]) -> &str {
    let fin = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..fin]).unwrap_or("")
}

/// Pedido de `AcpiAparatoEvaluar`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PedidoEvaluar {
    /// Nombre relativo al aparato (`_BST`, `WMAA`, `HIDD.GPIO`), UTF-8.
    pub nombre: u64,
    pub largo_nombre: u64,
    /// Argumentos en el formato de `valor_acpi`, o 0.
    pub argumentos: u64,
    pub resultado: u64,
    pub largo_resultado: u64,
    /// Duración máxima en ns (0 = `PLAZO_EVALUAR_NS`).
    pub plazo_ns: u64,
}

/// Qué se pide con `AcpiAparatoRecurso` (el índice cuenta solo los de su clase,
/// en el orden de `_CRS`).
pub mod clase_recurso {
    /// Bytes de `_CRS` tal como los da el firmware. (*buf, largo) -> bytes.
    pub const PLANTILLA: u32 = 0;
    /// -> manija de memoria; `rdx` = desplazamiento del recurso en ella
    /// (bits 0–15) y su largo (desde el bit 16). La memoria cubre las páginas enteras.
    pub const MEMORIA: u32 = 1;
    /// Habilita los puertos al proceso. -> primero; `rdx` = cantidad.
    pub const PUERTOS: u32 = 2;
    /// -> manija de interrupción. Cuenta cada línea de Irq y de Extended Interrupt.
    pub const INTERRUPCION: u32 = 3;
    /// -> manija de interrupción de un pin. Cuenta cada pin de GpioInt.
    /// `DebeEsperar` si el controlador de esos pines todavía no se registró.
    pub const INTERRUPCION_GPIO: u32 = 4;
}

/// Órdenes de `AcpiAparatoOperar`.
pub mod orden {
    /// (estado) Lleva el aparato a D0–D3 (`energia::*`), con sus recursos de energía.
    pub const ENERGIA: u32 = 0;
    /// () -> estado de energía: el de `_PSC` o el último que se pidió.
    pub const ENERGIA_LEER: u32 = 1;
    /// (*plantilla, largo) `_SRS` con esa plantilla y vuelve a leer `_CRS`.
    pub const ASIGNAR: u32 = 2;
    /// () `_DIS`.
    pub const DESACTIVAR: u32 = 3;
    /// (puerto, clave) Cada `Notify` sobre el aparato encola un paquete
    /// `NOTIFICACION_ACPI` en el puerto. Puerto 0: dejar de oír.
    pub const NOTIFICACIONES: u32 = 4;
    /// (activo) Arma o desarma el despertar del sistema por su `_PRW`.
    pub const DESPERTAR: u32 = 5;
    /// (puerto, clave, pines) Declara que maneja `pines` pines. Cuando hay
    /// cambios que hacer llega un paquete `GPIO` y se sacan con `GPIO_CAMBIO`.
    pub const GPIO_REGISTRAR: u32 = 6;
    /// (*CambioGpio) -> 1 si había un cambio, 0 si no queda ninguno.
    pub const GPIO_CAMBIO: u32 = 7;
    /// (pin) Entrega la interrupción del pin. Si es por nivel, antes hay que
    /// enmascararla: se vuelve a abrir cuando llega el cambio `ABRIR`.
    pub const GPIO_DISPARAR: u32 = 8;
    /// () Vuelve a leer `_CRS`.
    pub const RELEER_RECURSOS: u32 = 9;
    /// (*nombre, largo) -> 0 si el aparato no tiene ese método u objeto; si lo
    /// tiene, 1 más los argumentos que toma (1 si no es un método).
    /// No lo evalúa.
    pub const EXISTE: u32 = 10;
}

/// Operaciones de `AcpiEc` sobre un byte del controlador embebido.
pub mod operacion_ec {
    pub const LEER: u32 = 0;
    pub const ESCRIBIR: u32 = 1;
    /// Cambia solo los bits de la máscara, sin que nada entre en medio.
    pub const CAMBIAR: u32 = 2;
}

/// Operaciones de `AcpiPuertosConEc`, de cuatro bytes cada una: puerto (u16),
/// clase y valor. Las lecturas dejan lo leído en el valor.
pub mod operacion_puerto {
    pub const LEER: u8 = 0;
    pub const ESCRIBIR: u8 = 1;
    /// Las que caben en una llamada.
    pub const MAXIMO: usize = 256;
    pub const BYTES: usize = 4;
}

/// Estados de energía de un aparato.
pub mod energia {
    pub const D0: u32 = 0;
    pub const D1: u32 = 1;
    pub const D2: u32 = 2;
    pub const D3_CALIENTE: u32 = 3;
    pub const D3_FRIO: u32 = 4;
}

/// Un cambio que debe hacer el controlador de pines (`orden::GPIO_CAMBIO`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CambioGpio {
    pub pin: u32,
    /// `cambio_gpio::*`.
    pub cambio: u32,
    /// Bit 0 por flanco; bits 2:1 polaridad (0 alta, 1 baja, 2 ambas); bit 3
    /// debe poder despertar al sistema.
    pub modo: u32,
    /// Ver `recursos_acpi::resistencia`.
    pub resistencia: u32,
    /// Filtro de rebote en centésimas de ms.
    pub rebote_cms: u32,
    pub reservado: u32,
}

pub mod cambio_gpio {
    /// Configurar el pin como interrupción y abrirla.
    pub const ARMAR: u32 = 1;
    /// Nadie la quiere ya: cerrarla.
    pub const DESARMAR: u32 = 2;
    /// La interrupción por nivel ya se atendió: volver a abrirla.
    pub const ABRIR: u32 = 3;
}

/// Espacios de dirección que se pueden atender (`AcpiEspacioAtender`). Los
/// del fabricante son de 0x80 a 0xFF.
pub mod espacio {
    pub const SMBUS: u8 = 0x04;
    pub const IPMI: u8 = 0x07;
    pub const GPIO: u8 = 0x08;
    pub const BUS_SERIE: u8 = 0x09;
    pub const PRIMERO_FABRICANTE: u8 = 0x80;
}

/// Encabezado de un pedido del AML a quien atiende un espacio. Llega por el
/// canal de `AcpiEspacioAtender`; le siguen, pegados, la conexión
/// (`largo_conexion` bytes, un descriptor de recursos), la ruta del aparato
/// que hace el acceso (`largo_ruta`) y los datos (`largo_datos`).
///
/// La respuesta es un mensaje con un `RespuestaEspacio` del mismo `txid` y
/// los datos detrás.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PedidoEspacio {
    pub txid: u32,
    pub espacio: u32,
    /// `operacion_espacio::*`.
    pub operacion: u32,
    /// AccessAttrib del campo: el protocolo en SMBus y GenericSerialBus.
    pub atributo: u32,
    /// AccessLength (AttribBytes, AttribRawBytes, AttribRawProcessBytes).
    pub largo_acceso: u32,
    /// Bits del acceso; en GPIO, cuántos pines.
    pub bits: u32,
    /// Dirección en la región (el registro o la orden del bus). En GPIO, el
    /// primer pin dentro de los de la conexión.
    pub direccion: u64,
    /// Lo que se escribe en un acceso de bits.
    pub valor: u64,
    pub largo_conexion: u32,
    pub largo_ruta: u32,
    pub largo_datos: u32,
    pub reservado: u32,
}

pub mod operacion_espacio {
    /// Leer `bits` bits: vuelven en `valor`.
    pub const LEER: u32 = 0;
    /// Escribir `valor`.
    pub const ESCRIBIR: u32 = 1;
    /// Transacción de lectura con búfer: vuelve el búfer (estado, largo, datos).
    pub const RECIBIR: u32 = 2;
    /// Transacción con el búfer del AML (estado, largo, datos): vuelve el
    /// búfer con el resultado.
    pub const TRANSFERIR: u32 = 3;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RespuestaEspacio {
    pub txid: u32,
    /// 0, o un código de `llamadas::Error` (negativo).
    pub estado: i32,
    pub valor: u64,
    pub largo_datos: u32,
    pub reservado: u32,
}

/// Datos de un pedido o una respuesta como mucho, en bytes.
pub const MAX_DATOS_ESPACIO: usize = 4096;

/// `estado` de `llamadas::Suspension` que no es S1–S4.
pub mod suspension {
    /// Reposo activo (S0 de baja energía): el sistema sigue en S0.
    pub const REPOSO_ACTIVO: u32 = 0;
    /// El que prefiere la máquina: reposo activo si la FADT lo anuncia, S3 si no.
    pub const AUTOMATICA: u32 = 0xFF;
}

/// `AcpiReposoInfo`: el reposo activo de la máquina.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoReposoActivo {
    /// La FADT dice que S0 de baja energía ahorra tanto o más que S3.
    pub preferido: u32,
    /// Aparato que coordina: 0 ninguno, 1 Intel, 2 AMD, 3 solo el general de Microsoft.
    pub coordinador: u32,
    /// Funciones de `_DSM` que ofrece: del fabricante y de Microsoft (bits).
    pub funciones_fabricante: u32,
    pub funciones_generales: u32,
    /// Estados de la tabla LPIT con contador.
    pub contadores: u32,
    pub reservado: u32,
    /// Veces que se entró y tiempo total, en ns.
    pub entradas: u64,
    pub ns_total: u64,
    /// Lo mismo de la última vez.
    pub ns_ultima: u64,
    /// Cuánto avanzó en la última vez el contador del estado más hondo, en ns
    /// (0 si no hay contador): tiempo que la plataforma estuvo de verdad quieta.
    pub ns_hondo_ultima: u64,
    pub ns_hondo_total: u64,
}
