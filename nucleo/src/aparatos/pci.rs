//! Funciones PCI: dirección, registros de la cabecera, capacidades y BAR.
//!
//! Una `Funcion` es lo que la enumeración encontró de una función PCI: sus
//! identificadores, BAR, capacidades, ruta de INTx, grupo de aislamiento y
//! la IOMMU que la traduce. Lo estático no cambia después de publicarla; lo
//! que cambia (buses de un puente, BAR, si se fue) se lee sin esperar, y lo de
//! la entrega vive en `estado` (ver `aparato`).
//!
//! Las escrituras de leer-modificar-escribir sobre registros que comparten el
//! núcleo y el dueño (comando, controles de MSI y MSI-X, la tabla MSI-X) pasan
//! por el candado `acceso`, que también se toma desde las interrupciones.

use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use alloc::boxed::Box;

use comun::llamadas::Error;

use super::aparato::{ConfigGuardada, EstadoFuncion};
use super::ecam;
use super::msi::TablaMsix;
use crate::sinc::Candado;

/// Registros de la cabecera de configuración.
pub mod reg {
    pub const FABRICANTE: u16 = 0x00;
    pub const APARATO: u16 = 0x02;
    pub const COMANDO: u16 = 0x04;
    pub const ESTADO: u16 = 0x06;
    pub const REVISION: u16 = 0x08;
    pub const INTERFAZ: u16 = 0x09;
    pub const SUBCLASE: u16 = 0x0A;
    pub const CLASE: u16 = 0x0B;
    pub const LINEA_CACHE: u16 = 0x0C;
    pub const TIPO_CABECERA: u16 = 0x0E;
    pub const BAR0: u16 = 0x10;
    pub const SUBSISTEMA_FABRICANTE: u16 = 0x2C;
    pub const SUBSISTEMA: u16 = 0x2E;
    pub const ROM: u16 = 0x30;
    pub const CAPACIDADES: u16 = 0x34;
    pub const LINEA_INTERRUPCION: u16 = 0x3C;
    pub const PIN_INTERRUPCION: u16 = 0x3D;
    // Tipo 1 (puente PCI a PCI).
    pub const BUS_PRIMARIO: u16 = 0x18;
    pub const BUS_SECUNDARIO: u16 = 0x19;
    pub const BUS_SUBORDINADO: u16 = 0x1A;
    pub const ES_BASE: u16 = 0x1C;
    pub const ES_LIMITE: u16 = 0x1D;
    pub const MEMORIA_BASE: u16 = 0x20;
    pub const MEMORIA_LIMITE: u16 = 0x22;
    pub const PRECARGABLE_BASE: u16 = 0x24;
    pub const PRECARGABLE_LIMITE: u16 = 0x26;
    pub const PRECARGABLE_BASE_ALTA: u16 = 0x28;
    pub const PRECARGABLE_LIMITE_ALTO: u16 = 0x2C;
    pub const ES_BASE_ALTA: u16 = 0x30;
    pub const ES_LIMITE_ALTO: u16 = 0x32;
    pub const ROM_PUENTE: u16 = 0x38;
    pub const CONTROL_PUENTE: u16 = 0x3E;
}

/// Bits del registro de comando.
pub mod comando {
    pub const ES: u16 = 1 << 0;
    pub const MEMORIA: u16 = 1 << 1;
    pub const BUS_MAESTRO: u16 = 1 << 2;
    /// Apaga el INTx de la función (no afecta a MSI).
    pub const SIN_INTX: u16 = 1 << 10;
    /// Bits que maneja solo el núcleo.
    pub const DEL_NUCLEO: u16 = ES | MEMORIA | BUS_MAESTRO | SIN_INTX;
}

/// Bits del registro de estado.
pub mod estado {
    /// La función tiene su INTx activo.
    pub const INTX: u16 = 1 << 3;
    pub const CAPACIDADES: u16 = 1 << 4;
}

/// Bits del control de un puente.
pub mod control_puente {
    /// Reinicio del bus secundario.
    pub const REINICIO_SECUNDARIO: u16 = 1 << 6;
}

/// Identificadores de capacidades clásicas.
pub mod cap {
    pub const PM: u8 = 0x01;
    pub const MSI: u8 = 0x05;
    /// Secure Device: la IOMMU de AMD.
    pub const DISPOSITIVO_SEGURO: u8 = 0x0F;
    pub const PCIE: u8 = 0x10;
    pub const MSIX: u8 = 0x11;
}

/// Identificadores de capacidades extendidas.
pub mod cap_ext {
    pub const AER: u16 = 0x0001;
    /// Número de serie del aparato.
    pub const SERIE: u16 = 0x0003;
    pub const ACS: u16 = 0x000D;
    pub const ARI: u16 = 0x000E;
    pub const ATS: u16 = 0x000F;
    pub const SRIOV: u16 = 0x0010;
    pub const PRI: u16 = 0x0013;
    pub const BAR_REDIMENSIONABLE: u16 = 0x0015;
    pub const PASID: u16 = 0x001B;
    /// Contención en el puerto de bajada (DPC).
    pub const DPC: u16 = 0x001D;
}

/// Bits de ACS (capacidad +4, control +6).
pub mod acs {
    /// Validación de origen.
    pub const SV: u16 = 1 << 0;
    /// Redirección de solicitudes entre pares.
    pub const RR: u16 = 1 << 2;
    /// Redirección de terminaciones.
    pub const CR: u16 = 1 << 3;
    /// Reenvío ascendente.
    pub const UF: u16 = 1 << 4;
    /// Los que hacen falta para que la IOMMU vea todo lo que pasa.
    pub const AISLAMIENTO: u16 = SV | RR | CR | UF;
}

/// Desplazamientos dentro de la capacidad PCIe.
pub mod pcie {
    pub const CAPACIDADES: u16 = 0x02;
    pub const CAP_APARATO: u16 = 0x04;
    pub const CONTROL_APARATO: u16 = 0x08;
    pub const ESTADO_APARATO: u16 = 0x0A;
    pub const CONTROL_ENLACE: u16 = 0x10;
    pub const CONTROL_APARATO_2: u16 = 0x28;
    pub const CAP_ENLACE: u16 = 0x0C;
    pub const ESTADO_ENLACE: u16 = 0x12;
    pub const CAP_APARATO_2: u16 = 0x24;
    /// Capacidades del aparato: admite reinicio de función.
    pub const ADMITE_FLR: u32 = 1 << 28;
    /// Control del aparato: inicia el reinicio de función.
    pub const INICIAR_FLR: u16 = 1 << 15;
    /// Estado del aparato: transacciones pendientes.
    pub const PENDIENTES: u16 = 1 << 5;
}

/// Desplazamientos dentro de la capacidad PM.
pub mod pm {
    pub const CONTROL: u16 = 0x04;
    pub const ESTADO_ENERGIA: u16 = 0b11;
    pub const D0: u16 = 0;
    pub const D3_CALIENTE: u16 = 3;
    /// El paso de D3 a D0 no reinicia la función.
    pub const SIN_REINICIO_SUAVE: u16 = 1 << 3;
    /// PME_En: la función puede pedir que se despierte al equipo.
    pub const PME_HABILITADA: u16 = 1 << 8;
}

/// Dirección de una función PCI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Direccion {
    pub segmento: u16,
    pub bus: u8,
    pub dispositivo: u8,
    pub funcion: u8,
}

impl Direccion {
    pub const fn nueva(segmento: u16, bus: u8, dispositivo: u8, funcion: u8) -> Direccion {
        Direccion { segmento, bus, dispositivo, funcion }
    }

    /// `bus << 8 | dispositivo << 3 | función`: el DeviceID de la IOMMU.
    pub const fn id_aparato(self) -> u16 {
        ((self.bus as u16) << 8) | ((self.dispositivo as u16) << 3) | self.funcion as u16
    }

    /// `segmento << 16 | id_aparato`, como en `InfoAparato::direccion`.
    pub const fn empacada(self) -> u32 {
        ((self.segmento as u32) << 16) | self.id_aparato() as u32
    }

    /// La dirección empacada que da un programa.
    pub fn desde_empacada(valor: u64) -> Result<Direccion, Error> {
        let valor = u32::try_from(valor).map_err(|_| Error::ArgumentoInvalido)?;
        Ok(Direccion::desde_id((valor >> 16) as u16, valor as u16))
    }

    /// La dirección de un DeviceID en un segmento.
    pub const fn desde_id(segmento: u16, id: u16) -> Direccion {
        Direccion { segmento, bus: (id >> 8) as u8, dispositivo: ((id >> 3) & 0x1F) as u8, funcion: (id & 7) as u8 }
    }
}

impl fmt::Display for Direccion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:02x}:{:02x}.{}", self.segmento, self.bus, self.dispositivo, self.funcion)
    }
}

/// Clase de un BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TipoBar {
    #[default]
    Ninguno,
    Memoria32,
    Memoria64,
    Es,
    /// Mitad alta de un BAR de 64 bits (el índice anterior).
    Superior,
}

/// Un BAR tal como quedó tras la enumeración.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bar {
    pub tipo: TipoBar,
    /// 0 si el firmware no lo asignó y no hubo lugar.
    pub direccion: u64,
    pub tamano: u64,
    pub precargable: bool,
}

impl Bar {
    pub fn es_memoria(&self) -> bool {
        matches!(self.tipo, TipoBar::Memoria32 | TipoBar::Memoria64)
    }

    /// Existe y tiene dirección.
    pub fn asignado(&self) -> bool {
        matches!(self.tipo, TipoBar::Memoria32 | TipoBar::Memoria64 | TipoBar::Es) && self.tamano != 0 && self.direccion != 0
    }

    /// Número de `InfoBar::tipo`.
    pub fn tipo_interfaz(&self) -> u8 {
        match self.tipo {
            TipoBar::Memoria32 => 1,
            TipoBar::Memoria64 => 2,
            TipoBar::Es => 3,
            TipoBar::Ninguno | TipoBar::Superior => 0,
        }
    }
}

/// Línea del IOAPIC de un INTx: GSI, disparo y polaridad ya resueltos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineaIntx {
    pub gsi: u32,
    pub nivel: bool,
    pub baja: bool,
}

/// Capacidades que le importan al núcleo (desplazamientos en la configuración).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capacidades {
    pub msi: Option<u16>,
    pub msi_vectores: u16,
    pub msi_64: bool,
    pub msi_mascara: bool,
    pub msix: Option<u16>,
    pub msix_vectores: u16,
    /// BAR y desplazamiento de la tabla MSI-X.
    pub msix_tabla: (u8, u32),
    /// BAR y desplazamiento del arreglo de pendientes.
    pub msix_pba: (u8, u32),
    pub pcie: Option<u16>,
    /// Tipo de puerto PCIe (bits 7:4 de las capacidades PCIe).
    pub tipo_puerto: u8,
    pub flr: bool,
    pub pm: Option<u16>,
    pub pm_sin_reinicio_suave: bool,
    /// Tiene la capacidad de la IOMMU de AMD.
    pub iommu: bool,
    pub acs: Option<u16>,
    pub aer: Option<u16>,
    pub ats: Option<u16>,
    pub sriov: Option<u16>,
    pub pri: Option<u16>,
    pub pasid: Option<u16>,
    pub bar_redimensionable: Option<u16>,
    pub dpc: Option<u16>,
}

/// Lo que distingue a un aparato de otro en el mismo lugar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Identidad {
    /// Fabricante | aparato << 16.
    pub ids: u32,
    /// Revisión y clase (el registro 0x08 entero).
    pub clase: u32,
    /// Subsistema (0 en un puente).
    pub subsistema: u32,
    /// Número de serie, si tiene la capacidad.
    pub serie: Option<u64>,
}

impl Identidad {
    pub(super) fn leer(d: Direccion) -> Identidad {
        let mut serie = None;
        if buscar_capacidad(d, cap::PCIE).is_some() {
            recorrer_extendidas(d, |id, o| {
                if id == cap_ext::SERIE && serie.is_none() {
                    serie = Some(u64::from(ecam::leer32(d, o + 4)) | (u64::from(ecam::leer32(d, o + 8)) << 32));
                }
            });
        }
        let subsistema = if ecam::leer8(d, reg::TIPO_CABECERA) & 0x7F == 0 { ecam::leer32(d, reg::SUBSISTEMA_FABRICANTE) } else { 0 };
        Identidad { ids: ecam::leer32(d, reg::FABRICANTE), clase: ecam::leer32(d, reg::REVISION), subsistema, serie }
    }
}

/// Una función PCI enumerada.
pub struct Funcion {
    pub direccion: Direccion,
    /// Su índice en el registro.
    pub indice: usize,
    /// Otra función de la misma cubeta (ver `registro`).
    pub(super) siguiente: AtomicPtr<Funcion>,
    /// Otro aparato ocupó su lugar, o se deshizo: no vuelve.
    ida: AtomicBool,
    pub identidad: Identidad,
    pub fabricante: u16,
    pub aparato: u16,
    pub clase: u8,
    pub subclase: u8,
    pub interfaz: u8,
    pub revision: u8,
    pub subsistema_fabricante: u16,
    pub subsistema: u16,
    /// Bits 6:0 del tipo de cabecera (0 aparato, 1 puente, 2 CardBus).
    pub tipo_cabecera: u8,
    pub multifuncion: bool,
    /// Índice (en la lista de funciones) del puente del que cuelga.
    pub padre: Option<usize>,
    /// Función física de la que esta es una función virtual (SR-IOV).
    pub virtual_de: Option<usize>,
    /// Bus secundario y subordinado de un puente recorrido:
    /// `secundario << 8 | subordinado` (0 = sin números).
    buses: AtomicU32,
    /// Hoja en el orden de candados: no se toma otro con este tomado.
    medidos: Candado<[Bar; 6]>,
    pub caps: Capacidades,
    /// Pin INTx (1 = INTA … 4 = INTD; 0 = no usa).
    pub pin: u8,
    /// Línea del IOAPIC a la que llega su INTx, según `_PRT`.
    pub intx: Option<LineaIntx>,
    /// Grupo de aislamiento (desde 1).
    pub grupo: u32,
    /// IOMMU que la traduce (índice en `iommu`).
    pub unidad_iommu: Option<usize>,
    /// Identificador con el que la IOMMU ve sus pedidos (el propio o un alias).
    pub id_solicitante: u16,
    /// Otra función usa el mismo DeviceID ante la IOMMU.
    comparte: AtomicBool,
    /// Infraestructura que nunca se entrega (puentes del anfitrión, IOMMU,
    /// puentes ISA).
    pub del_sistema: bool,
    /// El núcleo le repartió recursos (o buses) después del arranque: el
    /// firmware no la repone al despertar de S3.
    pub(super) tardia: AtomicBool,
    /// Su tamaño de lectura no puede subir: el camino carga más que ella.
    pub(super) lectura_limitada: AtomicBool,
    /// Configuración con la que se repone (la del arranque o la del reparto).
    pub(super) guardada: Candado<Option<ConfigGuardada>>,
    /// Fallos de DMA del segundo en curso: `segundo << 32 | cantidad`.
    pub(super) fallos_dma: AtomicU64,
    /// Interrupciones que esta función disparó desde el arranque (MSI, MSI-X
    /// e INTx), recibidas aunque nadie las atendiera. Las lee `estadisticas`.
    pub(super) interrupciones: AtomicU64,
    /// Fallos de DMA que la IOMMU le atribuyó desde el arranque, cuente o no
    /// el registro del núcleo cada uno. Los lee `estadisticas`.
    pub(super) fallos_dma_total: AtomicU64,
    /// Tabla MSI-X mapeada (se mapea al primer uso y queda hasta que se mueva
    /// su BAR).
    tabla_msix: AtomicPtr<TablaMsix>,
    /// Candado de leer-modificar-escribir de registros compartidos.
    pub(super) acceso: Candado<()>,
    /// Estado de entrega.
    pub(super) estado: Candado<EstadoFuncion>,
}

impl Funcion {
    /// Función recién encontrada, sin nada interpretado.
    pub(super) fn nueva(direccion: Direccion) -> Funcion {
        Funcion {
            direccion,
            indice: 0,
            siguiente: AtomicPtr::new(ptr::null_mut()),
            ida: AtomicBool::new(false),
            identidad: Identidad::default(),
            fabricante: 0,
            aparato: 0,
            clase: 0,
            subclase: 0,
            interfaz: 0,
            revision: 0,
            subsistema_fabricante: 0,
            subsistema: 0,
            tipo_cabecera: 0,
            multifuncion: false,
            padre: None,
            virtual_de: None,
            buses: AtomicU32::new(0),
            medidos: Candado::new([Bar::default(); 6]),
            caps: Capacidades::default(),
            pin: 0,
            intx: None,
            grupo: 0,
            unidad_iommu: None,
            id_solicitante: direccion.id_aparato(),
            comparte: AtomicBool::new(false),
            del_sistema: false,
            tardia: AtomicBool::new(false),
            lectura_limitada: AtomicBool::new(false),
            guardada: Candado::new(None),
            fallos_dma: AtomicU64::new(0),
            interrupciones: AtomicU64::new(0),
            fallos_dma_total: AtomicU64::new(0),
            tabla_msix: AtomicPtr::new(ptr::null_mut()),
            acceso: Candado::new(()),
            estado: Candado::new(EstadoFuncion::nuevo()),
        }
    }

    pub fn es_puente(&self) -> bool {
        self.tipo_cabecera == 1
    }

    /// Otro aparato ocupó su lugar: sus accesos ya no llegan al bus.
    pub fn ida(&self) -> bool {
        self.ida.load(Ordering::Acquire)
    }

    pub(super) fn marcar_ida(&self, ida: bool) {
        // Con el candado de acceso: ninguna escritura de dos pasos queda a medias.
        let _acceso = self.acceso.lock();
        self.ida.store(ida, Ordering::Release);
    }

    /// Entregada, en reinicio o con algún BAR todavía mapeado por alguien.
    pub(super) fn en_uso(&self) -> bool {
        let est = self.estado.lock();
        est.entregado || est.reiniciando || est.bar_viva()
    }

    /// Dejó de responder o se fue.
    pub fn ausente(&self) -> bool {
        self.ida() || self.estado.try_lock().is_some_and(|e| e.retirado)
    }

    /// Igual a `otra` en todo lo que no cambia después de publicar, sin mirar
    /// el grupo.
    pub(super) fn mismo_molde(&self, otra: &Funcion) -> bool {
        let tipos = |f: &Funcion| f.bars().map(|b| (b.tipo, b.precargable));
        self.identidad == otra.identidad
            && self.padre == otra.padre
            && self.virtual_de == otra.virtual_de
            && self.tipo_cabecera == otra.tipo_cabecera
            && self.multifuncion == otra.multifuncion
            && self.caps == otra.caps
            && self.pin == otra.pin
            && self.intx == otra.intx
            && self.unidad_iommu == otra.unidad_iommu
            && self.id_solicitante == otra.id_solicitante
            && self.del_sistema == otra.del_sistema
            && tipos(self) == tipos(otra)
    }

    /// Bus secundario y subordinado de un puente recorrido.
    pub fn buses_puente(&self) -> Option<(u8, u8)> {
        match self.buses.load(Ordering::Acquire) {
            0 => None,
            b => Some(((b >> 8) as u8, b as u8)),
        }
    }

    pub(super) fn fijar_buses(&self, buses: Option<(u8, u8)>) {
        self.buses.store(buses.map_or(0, |(s, u)| (u32::from(s) << 8) | u32::from(u)), Ordering::Release);
    }

    /// Los BAR como están ahora (sin asignar los que su cabecera no tiene).
    pub fn bars(&self) -> [Bar; 6] {
        *self.medidos.lock()
    }

    /// Como `bars`, sin esperar: `None` si su candado está tomado.
    pub fn bars_sin_esperar(&self) -> Option<[Bar; 6]> {
        self.medidos.try_lock().map(|b| *b)
    }

    pub(super) fn fijar_bars(&self, bars: [Bar; 6]) {
        *self.medidos.lock() = bars;
    }

    pub(super) fn fijar_direccion_bar(&self, k: usize, direccion: u64) {
        if let Some(b) = self.medidos.lock().get_mut(k) {
            b.direccion = direccion;
        }
    }

    /// Otra función usa el mismo DeviceID ante la IOMMU.
    pub fn comparte_solicitante(&self) -> bool {
        self.comparte.load(Ordering::Acquire)
    }

    pub(super) fn fijar_comparte(&self, comparte: bool) {
        self.comparte.store(comparte, Ordering::Release);
    }

    /// Tabla MSI-X mapeada, si ya se usó.
    pub(super) fn tabla_msix(&self) -> Option<&'static TablaMsix> {
        // SEGURIDAD: nula o de `fijar_tabla_msix`, que la deja para siempre.
        unsafe { self.tabla_msix.load(Ordering::Acquire).as_ref() }
    }

    /// Guarda la tabla recién mapeada (si otra CPU ganó, vale la de esa).
    pub(super) fn fijar_tabla_msix(&self, tabla: TablaMsix) {
        let p = Box::into_raw(Box::new(tabla));
        if self.tabla_msix.compare_exchange(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Acquire).is_err() {
            // SEGURIDAD: `p` salió de `Box::into_raw` arriba y no se publicó.
            drop(unsafe { Box::from_raw(p) });
        }
    }

    /// Su BAR se movió: la próxima vez se mapea de nuevo. Solo con la función
    /// sin entregar (nadie usa sus interrupciones).
    pub(super) fn olvidar_tabla_msix(&self) {
        self.tabla_msix.store(ptr::null_mut(), Ordering::Release);
    }

    /// Toma nota de la configuración actual como la que se repone.
    pub(super) fn guardar_config(&self) {
        let copia = ConfigGuardada::de(self);
        *self.guardada.lock() = Some(copia);
    }

    /// Escribe la configuración guardada con el bus maestro apagado.
    /// `false` si no hay copia.
    pub(super) fn reponer_config(&self) -> bool {
        let guardada = self.guardada.lock();
        match guardada.as_ref() {
            Some(c) => {
                self.apagar_bus_maestro();
                c.restaurar(self);
                true
            }
            None => false,
        }
    }

    /// Las ventanas del puente son las de su configuración guardada.
    pub(super) fn misma_ventana(&self) -> bool {
        self.guardada.lock().as_ref().is_none_or(|c| c.misma_ventana(self))
    }

    /// Interrupciones que disparó desde el arranque. No toma candados.
    pub fn interrupciones_disparadas(&self) -> u64 {
        self.interrupciones.load(Ordering::Relaxed)
    }

    /// `(entregado, retirado)` de la función, sin esperar: `None` si el
    /// candado de su estado está tomado en este instante.
    pub fn entrega_sin_esperar(&self) -> Option<(bool, bool)> {
        let estado = self.estado.try_lock()?;
        Some((estado.entregado, estado.retirado))
    }

    /// Fallos de DMA que la IOMMU le atribuyó desde el arranque. No toma candados.
    pub fn fallos_dma_contados(&self) -> u64 {
        self.fallos_dma_total.load(Ordering::Relaxed)
    }

    /// Cuántos BAR tiene su cabecera.
    pub fn cantidad_bars(&self) -> usize {
        match self.tipo_cabecera {
            0 => 6,
            1 => 2,
            _ => 0,
        }
    }

    pub fn leer8(&self, registro: u16) -> u8 {
        if self.ida() { u8::MAX } else { ecam::leer8(self.direccion, registro) }
    }

    pub fn leer16(&self, registro: u16) -> u16 {
        if self.ida() { u16::MAX } else { ecam::leer16(self.direccion, registro) }
    }

    pub fn leer32(&self, registro: u16) -> u32 {
        if self.ida() { u32::MAX } else { ecam::leer32(self.direccion, registro) }
    }

    pub fn escribir8(&self, registro: u16, valor: u8) {
        if !self.ida() {
            ecam::escribir8(self.direccion, registro, valor);
        }
    }

    pub fn escribir16(&self, registro: u16, valor: u16) {
        if !self.ida() {
            ecam::escribir16(self.direccion, registro, valor);
        }
    }

    pub fn escribir32(&self, registro: u16, valor: u32) {
        if !self.ida() {
            ecam::escribir32(self.direccion, registro, valor);
        }
    }

    /// Limpia y pone bits de un registro de 16 bits con el candado de acceso.
    /// Devuelve el valor nuevo. Se puede llamar desde una interrupción.
    pub fn modificar16(&self, registro: u16, limpiar: u16, poner: u16) -> u16 {
        let _acceso = self.acceso.lock();
        let viejo = self.leer16(registro);
        let nuevo = (viejo & !limpiar) | poner;
        if nuevo != viejo {
            self.escribir16(registro, nuevo);
        }
        nuevo
    }

    /// Si el INTx de la función está activo y no estaba apagado, lo apaga con
    /// el bit del comando y devuelve `true`. Para el manejador de una línea
    /// compartida.
    pub fn tomar_intx(&self) -> bool {
        let _acceso = self.acceso.lock();
        if self.leer16(reg::ESTADO) & estado::INTX == 0 {
            return false;
        }
        let comando = self.leer16(reg::COMANDO);
        if comando & comando::SIN_INTX != 0 {
            return false;
        }
        self.escribir16(reg::COMANDO, comando | comando::SIN_INTX);
        true
    }

    /// Apaga el bus maestro (corta el DMA de la función).
    pub fn apagar_bus_maestro(&self) {
        self.modificar16(reg::COMANDO, comando::BUS_MAESTRO, 0);
    }

    /// Bits de decodificación que corresponden a sus BAR asignados.
    pub fn decodificacion_necesaria(&self) -> u16 {
        let mut bits = 0;
        for bar in &self.bars()[..self.cantidad_bars()] {
            if bar.asignado() {
                bits |= if bar.tipo == TipoBar::Es { comando::ES } else { comando::MEMORIA };
            }
        }
        bits
    }

    /// Nombre legible de su clase.
    pub fn nombre_clase(&self) -> &'static str {
        super::clases::nombre(self.clase, self.subclase, self.interfaz)
    }

    /// Registro del BAR `indice`.
    pub const fn registro_bar(indice: usize) -> u16 {
        reg::BAR0 + 4 * indice as u16
    }
}

/// Recorre la lista de capacidades clásicas: `f(identificador, desplazamiento)`.
/// Como mucho 48 entradas (una lista con ciclo no cuelga al núcleo).
pub fn recorrer_capacidades(d: Direccion, mut f: impl FnMut(u8, u16)) {
    if ecam::leer16(d, reg::ESTADO) & estado::CAPACIDADES == 0 {
        return;
    }
    let mut desplazamiento = u16::from(ecam::leer8(d, reg::CAPACIDADES) & 0xFC);
    for _ in 0..48 {
        if !(0x40..=0xFC).contains(&desplazamiento) {
            return;
        }
        let id = ecam::leer8(d, desplazamiento);
        if id == 0xFF {
            return;
        }
        f(id, desplazamiento);
        desplazamiento = u16::from(ecam::leer8(d, desplazamiento + 1) & 0xFC);
    }
}

/// Recorre las capacidades extendidas (desde 0x100): `f(identificador, desplazamiento)`.
pub fn recorrer_extendidas(d: Direccion, mut f: impl FnMut(u16, u16)) {
    let mut desplazamiento: u16 = 0x100;
    for _ in 0..((ecam::BYTES_POR_FUNCION - 0x100) / 4) {
        let cabecera = ecam::leer32(d, desplazamiento);
        if cabecera == 0 || cabecera == u32::MAX {
            return;
        }
        f(cabecera as u16, desplazamiento);
        let siguiente = ((cabecera >> 20) & 0xFFC) as u16;
        if siguiente < 0x100 || siguiente <= desplazamiento {
            return;
        }
        desplazamiento = siguiente;
    }
}

/// Primer desplazamiento de la capacidad clásica `id`.
pub fn buscar_capacidad(d: Direccion, id: u8) -> Option<u16> {
    let mut encontrada = None;
    recorrer_capacidades(d, |i, desplazamiento| {
        if i == id && encontrada.is_none() {
            encontrada = Some(desplazamiento);
        }
    });
    encontrada
}

/// Lee las capacidades de una función.
pub(super) fn leer_capacidades(d: Direccion) -> Capacidades {
    let mut c = Capacidades::default();
    recorrer_capacidades(d, |id, o| match id {
        cap::PM if c.pm.is_none() => {
            c.pm = Some(o);
            c.pm_sin_reinicio_suave = ecam::leer16(d, o + pm::CONTROL) & pm::SIN_REINICIO_SUAVE != 0;
        }
        cap::MSI if c.msi.is_none() => {
            let control = ecam::leer16(d, o + 2);
            c.msi = Some(o);
            c.msi_vectores = 1 << ((control >> 1) & 0b111).min(5);
            c.msi_64 = control & (1 << 7) != 0;
            c.msi_mascara = control & (1 << 8) != 0;
        }
        cap::MSIX if c.msix.is_none() => {
            let control = ecam::leer16(d, o + 2);
            let tabla = ecam::leer32(d, o + 4);
            let pba = ecam::leer32(d, o + 8);
            c.msix = Some(o);
            c.msix_vectores = (control & 0x7FF) + 1;
            c.msix_tabla = ((tabla & 0b111) as u8, tabla & !0b111);
            c.msix_pba = ((pba & 0b111) as u8, pba & !0b111);
        }
        cap::PCIE if c.pcie.is_none() => {
            c.pcie = Some(o);
            c.tipo_puerto = ((ecam::leer16(d, o + pcie::CAPACIDADES) >> 4) & 0xF) as u8;
            c.flr = ecam::leer32(d, o + pcie::CAP_APARATO) & pcie::ADMITE_FLR != 0;
        }
        cap::DISPOSITIVO_SEGURO => c.iommu = true,
        _ => {}
    });
    if c.pcie.is_some() {
        recorrer_extendidas(d, |id, o| {
            let ranura = match id {
                cap_ext::AER => &mut c.aer,
                cap_ext::ACS => &mut c.acs,
                cap_ext::ATS => &mut c.ats,
                cap_ext::SRIOV => &mut c.sriov,
                cap_ext::PRI => &mut c.pri,
                cap_ext::PASID => &mut c.pasid,
                cap_ext::BAR_REDIMENSIONABLE => &mut c.bar_redimensionable,
                cap_ext::DPC => &mut c.dpc,
                _ => return,
            };
            if ranura.is_none() {
                *ranura = Some(o);
            }
        });
    }
    c
}

/// Mide los BAR de una función con la decodificación apagada: guarda,
/// escribe unos, lee la máscara y restaura. Un BAR de 64 bits consume dos
/// índices. Devuelve los BAR con la dirección que dejó el firmware.
pub(super) fn medir_bars(d: Direccion, cantidad: usize) -> [Bar; 6] {
    let mut bars = [Bar::default(); 6];
    let comando = ecam::leer16(d, reg::COMANDO);
    ecam::escribir16(d, reg::COMANDO, comando & !(comando::ES | comando::MEMORIA));
    let mut i = 0;
    while i < cantidad {
        let registro = Funcion::registro_bar(i);
        let original = ecam::leer32(d, registro);
        ecam::escribir32(d, registro, u32::MAX);
        let mascara = ecam::leer32(d, registro);
        ecam::escribir32(d, registro, original);
        if mascara == 0 || mascara == u32::MAX {
            i += 1;
            continue;
        }
        if original & 1 == 1 {
            let mut m = mascara & !0b11;
            if m & 0xFFFF_0000 == 0 {
                // Decodificación de 16 bits: los bits altos no existen.
                m |= 0xFFFF_0000;
            }
            let tamano = u64::from((!m).wrapping_add(1));
            if tamano != 0 {
                bars[i] = Bar { tipo: TipoBar::Es, direccion: u64::from(original & !0b11), tamano, precargable: false };
            }
            i += 1;
            continue;
        }
        let es_64 = (original >> 1) & 0b11 == 0b10;
        let precargable = original & (1 << 3) != 0;
        if es_64 && i + 1 < cantidad {
            let registro_alto = Funcion::registro_bar(i + 1);
            let original_alto = ecam::leer32(d, registro_alto);
            ecam::escribir32(d, registro_alto, u32::MAX);
            let mascara_alta = ecam::leer32(d, registro_alto);
            ecam::escribir32(d, registro_alto, original_alto);
            let m = (u64::from(mascara_alta) << 32) | u64::from(mascara & !0xF);
            let tamano = (!m).wrapping_add(1);
            if tamano != 0 {
                bars[i] = Bar {
                    tipo: TipoBar::Memoria64,
                    direccion: (u64::from(original_alto) << 32) | u64::from(original & !0xF),
                    tamano,
                    precargable,
                };
                bars[i + 1].tipo = TipoBar::Superior;
            }
            i += 2;
        } else {
            let m = 0xFFFF_FFFF_0000_0000 | u64::from(mascara & !0xF);
            let tamano = (!m).wrapping_add(1);
            if tamano != 0 {
                bars[i] = Bar { tipo: TipoBar::Memoria32, direccion: u64::from(original & !0xF), tamano, precargable };
            }
            i += 1;
        }
    }
    ecam::escribir16(d, reg::COMANDO, comando);
    bars
}

/// Escribe la dirección de un BAR (y su mitad alta si es de 64 bits).
pub(super) fn escribir_bar(d: Direccion, indice: usize, bar: &Bar) {
    let registro = Funcion::registro_bar(indice);
    let bajo = ecam::leer32(d, registro);
    match bar.tipo {
        TipoBar::Es => ecam::escribir32(d, registro, (bar.direccion as u32 & !0b11) | (bajo & 0b11)),
        TipoBar::Memoria32 => ecam::escribir32(d, registro, (bar.direccion as u32 & !0xF) | (bajo & 0xF)),
        TipoBar::Memoria64 => {
            ecam::escribir32(d, registro, (bar.direccion as u32 & !0xF) | (bajo & 0xF));
            ecam::escribir32(d, registro + 4, (bar.direccion >> 32) as u32);
        }
        TipoBar::Ninguno | TipoBar::Superior => {}
    }
}

/// Tamaño legible (B, KiB, MiB, GiB).
pub struct Tamano(pub u64);

impl fmt::Display for Tamano {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNIDADES: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
        let mut valor = self.0;
        let mut unidad = 0;
        while valor >= 1024 && valor % 1024 == 0 && unidad + 1 < UNIDADES.len() {
            valor /= 1024;
            unidad += 1;
        }
        write!(f, "{} {}", valor, UNIDADES[unidad])
    }
}
