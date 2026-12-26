//! Controlador AHCI (Serial ATA AHCI 1.3.1) y sus puertos.
//!
//! Todo lo que toca registros o memoria de DMA está aquí y en sus submódulos;
//! `unidades.rs` lo presenta como `ControladorAlmacenamiento`.
//! - `atapi`: las órdenes PACKET de una óptica o una cinta.
//! - `multiplicador`: varios aparatos detrás de un puerto.
//! - `sueltas`: descarte, SMART, órdenes crudas y ahorro del enlace.
//! - `caliente`: aparatos que llegan y se van.
//!
//! # Orden de puesta en marcha (`Controlador::abrir`)
//! 1. Dominio DMA del aparato y mapeo de ABAR (BAR 5), `GHC.AE` = 1.
//! 2. Traspaso del firmware (BIOS/OS handoff, `CAP2.BOH` y `BOHC`).
//! 3. Reinicio del controlador (`GHC.HR`) y `GHC.AE` otra vez.
//! 4. Interrupción: MSI-X, MSI o línea, la primera que el aparato dé.
//! 5. A los puertos implementados (`PI`): detenerlos y `COMRESET`, todos antes
//!    de esperar a ninguno (con arranque escalonado, de uno en uno). Después,
//!    puerto por puerto: esperar el enlace (`SSTS.DET` = 3), esperar que el
//!    aparato salga de ocupado y leer su firma. Si es un disco ATA: reservar
//!    su memoria de DMA (lista de comandos, FIS recibidos, tablas de comandos y un búfer), fijarla en el
//!    dominio, encender el bus maestro, arrancar el puerto e identificar el
//!    disco.
//! 6. `GHC.IE` = 1.
//!
//! # Reanudar (`Controlador::reanudar`)
//! Después de dormir (S3), de restaurar una hibernación (S4) o de que se
//! cancele cualquiera de las dos, el firmware pudo dejar el controlador
//! reiniciado o en el estado con que él lo usó. `reanudar` vuelve a poner el
//! bus maestro, comprueba que el controlador y cada puerto conservan lo que se
//! les programó (`GHC.AE` e `IE`, `CLB` y `FB` de la memoria de DMA propia,
//! `ST` y `FRE`) y, si no, vuelve a tomarlo con los mismos pasos de `abrir`
//! (traspaso, reinicio, puertos con su lista de comandos y sus FIS recibidos
//! en la memoria de DMA que ya tenían fijada, interrupciones) y comprueba con
//! `IDENTIFY` que el disco de cada puerto es el mismo. La interrupción se pide
//! de nuevo siempre: el aparato pierde su configuración MSI con el reinicio.
//! Una orden que estaba en curso cuando se perdió la configuración no se da
//! por buena: `correr` compara `CLB` y `GHC.AE` con lo suyo, devuelve error y la
//! recuperación vuelve a dar la configuración y repite la orden.
//!
//! # Órdenes
//! Una orden ocupa una ranura de la lista de comandos. Con NCQ (el disco y el
//! controlador la admiten) se mandan hasta `profundidad` órdenes
//! `READ/WRITE FPDMA QUEUED` a la vez; sin NCQ, de a una con
//! `READ/WRITE DMA EXT`. El servicio espera cada tanda por interrupción y,
//! mientras tanto, mira los registros cada 2 ms: una interrupción perdida
//! solo cuesta tiempo.
//!
//! # Errores
//! Un error fatal del puerto (`PxIS`: TFES, HBFS, HBDS, IFS u OFS) o un plazo
//! vencido se muestra completo (registros, FIS D2H, la orden) y el puerto se
//! recupera: se detiene, se limpian sus estados y se manda `COMRESET`. Lo que
//! estaba en vuelo se repite de a una orden, sin cola; si vuelve a fallar, el
//! error llega al cliente (`Error::Hardware`).

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::ptr;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use ata::orden;
use controlador::familias::almacenamiento::Ahorro;
use nv::interfaz::{ModoInterrupcion, mapeo};
use nv::manija::Interrupcion;
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, DominioDma, Error, Fijacion, Memoria, eprintln};

use crate::rarezas::{self, Rarezas};

pub mod atapi;
pub mod caliente;
pub mod multiplicador;
pub mod sueltas;

/// Lo que hay en un puerto.
pub mod tipo_disco {
    pub const ATA: u32 = 1;
    pub const ATAPI: u32 = 2;
    pub const OTRO: u32 = 3;
    pub const MULTIPLICADOR: u32 = 4;
}

/// Cómo avisa el controlador.
pub mod modo_irq {
    pub const SONDEO: u32 = 0;
    pub const LINEA: u32 = 1;
    pub const MSI: u32 = 2;
    pub const MSIX: u32 = 3;
}

// --- Registros -----------------------------------------------------------------------------

/// Registros generales del controlador (desplazamientos desde ABAR).
mod reg {
    pub const CAP: usize = 0x00;
    pub const GHC: usize = 0x04;
    pub const IS: usize = 0x08;
    pub const PI: usize = 0x0C;
    pub const VS: usize = 0x10;
    pub const CAP2: usize = 0x24;
    pub const BOHC: usize = 0x28;
    /// Primer registro de puerto y su separación.
    pub const PUERTO0: usize = 0x100;
    pub const PUERTO_PASO: usize = 0x80;
}

mod cap {
    pub const NP_MASCARA: u32 = 0x1F;
    pub const NCS_DESPLAZAMIENTO: u32 = 8;
    pub const SPM: u32 = 1 << 17;
    pub const SCLO: u32 = 1 << 24;
    pub const SALP: u32 = 1 << 26;
    pub const SSS: u32 = 1 << 27;
    pub const SNCQ: u32 = 1 << 30;
    pub const S64A: u32 = 1 << 31;
}

mod ghc {
    pub const HR: u32 = 1 << 0;
    pub const IE: u32 = 1 << 1;
    pub const AE: u32 = 1 << 31;
}

mod cap2 {
    /// Sabe usar DevSleep, y lo maneja solo.
    pub const SDS: u32 = 1 << 3;
    pub const SADM: u32 = 1 << 4;
}

mod bohc {
    /// El firmware tiene el controlador.
    pub const BOS: u32 = 1 << 0;
    /// El sistema operativo lo pide.
    pub const OOS: u32 = 1 << 1;
    /// El firmware está ocupado.
    pub const BB: u32 = 1 << 4;
}

/// Registros de un puerto (desplazamientos desde el comienzo del puerto).
mod preg {
    pub const CLB: usize = 0x00;
    pub const CLBU: usize = 0x04;
    pub const FB: usize = 0x08;
    pub const FBU: usize = 0x0C;
    pub const IS: usize = 0x10;
    pub const IE: usize = 0x14;
    pub const CMD: usize = 0x18;
    pub const TFD: usize = 0x20;
    pub const SIG: usize = 0x24;
    pub const SSTS: usize = 0x28;
    pub const SCTL: usize = 0x2C;
    pub const SERR: usize = 0x30;
    pub const SACT: usize = 0x34;
    pub const CI: usize = 0x38;
    pub const DEVSLP: usize = 0x44;
}

mod cmd {
    pub const ST: u32 = 1 << 0;
    pub const SUD: u32 = 1 << 1;
    pub const CLO: u32 = 1 << 3;
    pub const FRE: u32 = 1 << 4;
    pub const FR: u32 = 1 << 14;
    pub const CR: u32 = 1 << 15;
    /// Hay un multiplicador de puertos.
    pub const PMA: u32 = 1 << 17;
    /// El puerto sale del equipo (eSATA).
    pub const ESP: u32 = 1 << 21;
    /// El aparato es ATAPI.
    pub const ATAPI: u32 = 1 << 24;
    /// Baja el enlace solo, y hasta «slumber».
    pub const ALPE: u32 = 1 << 26;
    pub const ASP: u32 = 1 << 27;
}

/// Bits de `PxIS`.
mod is {
    pub const DHRS: u32 = 1 << 0;
    pub const SDBS: u32 = 1 << 3;
    pub const UFS: u32 = 1 << 4;
    pub const PCS: u32 = 1 << 6;
    pub const PRCS: u32 = 1 << 22;
    pub const OFS: u32 = 1 << 24;
    pub const INFS: u32 = 1 << 26;
    pub const IFS: u32 = 1 << 27;
    pub const HBDS: u32 = 1 << 28;
    pub const HBFS: u32 = 1 << 29;
    pub const TFES: u32 = 1 << 30;
    /// Los que paran el puerto o dañan los datos.
    pub const FATALES: u32 = TFES | HBFS | HBDS | IFS | OFS;
    /// Los que se piden como interrupción.
    pub const ACTIVOS: u32 = DHRS | SDBS | UFS | PCS | PRCS | OFS | INFS | FATALES;
}

/// `PxTFD`: estado en los 8 bits bajos.
const TFD_ERR: u32 = 1 << 0;
const TFD_DRQ: u32 = 1 << 3;
const TFD_BSY: u32 = 1 << 7;

/// Firmas de `PxSIG`.
const FIRMA_ATA: u32 = 0x0000_0101;
const FIRMA_ATAPI: u32 = 0xEB14_0101;
const FIRMA_MULTIPLICADOR: u32 = 0x9669_0101;

/// `PxSCTL`: sin transiciones de ahorro de energía del enlace (IPM = 3), sin
/// límite de velocidad.
const SCTL_SIN_AHORRO: u32 = 3 << 8;

// --- Memoria de DMA por puerto ------------------------------------------------------------

/// Ranuras de la lista de comandos.
const RANURAS: usize = 32;
/// Lista de comandos (32 × 32 bytes, alineada a 1 KiB).
const OFS_LISTA: usize = 0;
/// FIS recibidos (256 bytes, alineados a 256).
const OFS_FIS: usize = 0x400;
/// Tablas de comandos (una por ranura).
const OFS_TABLAS: usize = 0x1000;
const BYTES_TABLA: usize = 0x2000;
/// Entradas de la tabla de descripción de datos (PRDT) que se usan por orden.
pub const MAX_PRD: usize = 256;
/// Búfer propio para los pedidos por mensaje y para IDENTIFY.
const OFS_BUFER: usize = OFS_TABLAS + RANURAS * BYTES_TABLA;
pub const BYTES_BUFER: usize = 64 * 1024;
const BYTES_MOTOR: usize = OFS_BUFER + BYTES_BUFER;
/// Lo más que cubre una entrada de la PRDT.
const MAX_BYTES_PRD: u64 = 4 << 20;
/// Sectores como mucho en una orden.
const MAX_SECTORES_ORDEN: u64 = 2048;

/// Cuánto se espera una orden de datos o un vaciado.
const LIMITE_ORDEN: Duracion = Duracion::desde_s(30);
const LIMITE_IDENTIFICAR: Duracion = Duracion::desde_s(5);
const LIMITE_VACIAR: Duracion = Duracion::desde_s(60);

/// Una falla: qué paso, con el detalle completo, y el error del núcleo que la
/// causó (o `Hardware`).
#[derive(Debug)]
pub struct Fallo {
    pub que: String,
    pub error: Error,
}

impl Fallo {
    pub fn nuevo(que: impl Into<String>, error: Error) -> Fallo {
        Fallo { que: que.into(), error }
    }

    pub fn hardware(que: impl Into<String>) -> Fallo {
        Fallo::nuevo(que, Error::Hardware)
    }
}

impl fmt::Display for Fallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} ({:?})", self.que, self.error.nombre(), self.error)
    }
}

/// Mapeo de un objeto de memoria en este proceso; se desmapea al soltarlo.
struct Mapa {
    direccion: usize,
    largo: usize,
}

impl Mapa {
    fn nuevo(memoria: &Memoria, largo: usize) -> Result<Mapa, Error> {
        let direccion = nv::memoria::mapear(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Mapa { direccion, largo })
    }
}

impl Drop for Mapa {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y nada lo usa después de soltarlo.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Registros de ABAR: lecturas y escrituras de 32 bits, voladizas. Un
/// desplazamiento fuera del mapeo lee todo unos y no escribe.
#[derive(Clone, Copy)]
struct Mmio {
    base: usize,
    largo: usize,
}

impl Mmio {
    fn leer(&self, desplazamiento: usize) -> u32 {
        if desplazamiento + 4 > self.largo {
            return u32::MAX;
        }
        // SEGURIDAD: la dirección está dentro del mapeo de ABAR, alineada a 4.
        unsafe { ptr::read_volatile((self.base + desplazamiento) as *const u32) }
    }

    fn escribir(&self, desplazamiento: usize, valor: u32) {
        if desplazamiento + 4 > self.largo {
            return;
        }
        // SEGURIDAD: ver `leer`.
        unsafe { ptr::write_volatile((self.base + desplazamiento) as *mut u32, valor) }
    }

    fn modificar(&self, desplazamiento: usize, quitar: u32, poner: u32) {
        let v = self.leer(desplazamiento);
        self.escribir(desplazamiento, (v & !quitar) | poner);
    }
}

fn pausa(d: Duracion) {
    nv::hilo::dormir(d);
}

/// Espera a que `listo()` sea cierto, mirando cada `paso`. `true` si lo fue
/// antes del plazo.
fn esperar_hasta(limite: Duracion, paso: Duracion, mut listo: impl FnMut() -> bool) -> bool {
    let fin = Instante::ahora().mas(limite);
    loop {
        if listo() {
            return true;
        }
        if fin.vencido() {
            return listo();
        }
        pausa(paso);
    }
}

/// Lo que comparten el controlador y sus puertos.
pub struct Compartido {
    /// Dirección PCI del controlador.
    pub direccion: u32,
    pub nombre: String,
    mmio: Mmio,
    /// El aparato (se devuelve al núcleo al soltarlo).
    aparato: Aparato,
    dominio: DominioDma,
    interrupcion: RefCell<Option<Interrupcion>>,
    pub modo_interrupcion: Cell<u32>,
    pub s64a: bool,
    pub sncq: bool,
    pub ranuras: usize,
    sclo: bool,
    /// `CAP` y `CAP2`, sin lo que las rarezas dicen que no anda.
    cap: u32,
    cap2: u32,
    pub rarezas: Rarezas,
    /// Los bits de `PxIS` que cuentan como error fatal.
    fatales: u32,
    bus_maestro: Cell<bool>,
    /// Bits de `PxIS` ya leídos y limpiados de cada puerto, que su dueño aún
    /// no vio.
    pendiente: [Cell<u32>; 32],
    _mapa: Mapa,
    _bar: Memoria,
}

impl Compartido {
    /// Lee y limpia `IS` del controlador y el `PxIS` de cada puerto que lo
    /// pide, guardando los bits para su dueño. Con la interrupción por nivel
    /// o por mensaje, esto es lo que la apaga en su origen.
    fn atender_is(&self) {
        let global = self.mmio.leer(reg::IS);
        if global == 0 || global == u32::MAX {
            return;
        }
        for n in 0..32usize {
            if global & (1 << n) == 0 {
                continue;
            }
            let base = reg::PUERTO0 + reg::PUERTO_PASO * n;
            let pis = self.mmio.leer(base + preg::IS);
            self.mmio.escribir(base + preg::IS, pis);
            self.pendiente[n].set(self.pendiente[n].get() | pis);
        }
        self.mmio.escribir(reg::IS, global);
    }

    /// Espera un instante a que llegue la interrupción (o duerme un poco si
    /// no hay) y la confirma.
    fn esperar_aviso(&self) {
        match &*self.interrupcion.borrow() {
            Some(i) => match i.esperar_disparo(nv::tiempo::plazo_en(Duracion::desde_ms(2))) {
                Ok(_) => {
                    let _ = i.confirmar();
                }
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                // Revocada u otro error: ya no hay interrupción en la que confiar.
                Err(_) => pausa(Duracion::desde_us(100)),
            },
            None => pausa(Duracion::desde_us(100)),
        }
    }

    /// Suelta la interrupción que tenía (el aparato la perdió) y pide otra: MSI-X,
    /// MSI o línea, la primera que el aparato dé.
    fn renovar_interrupcion(&self, notas: &mut Vec<String>) {
        *self.interrupcion.borrow_mut() = None;
        let (interrupcion, modo) = elegir_interrupcion(&self.aparato, &self.rarezas, notas);
        *self.interrupcion.borrow_mut() = interrupcion;
        self.modo_interrupcion.set(modo);
    }

    fn encender_bus_maestro(&self) -> Result<(), Fallo> {
        if self.bus_maestro.get() {
            return Ok(());
        }
        self.aparato
            .bus_maestro(true)
            .map_err(|e| Fallo::nuevo(format!("{}: AparatoBusMaestro(true)", self.nombre), e))?;
        self.bus_maestro.set(true);
        Ok(())
    }
}

/// La mejor interrupción que dé el aparato (MSI-X, MSI o línea) y su código
/// (`interrupcion::*`); sin ninguna, `None` y sondeo. Lo que intentó y dijo cada
/// intento va a `notas`.
fn elegir_interrupcion(aparato: &Aparato, rarezas: &Rarezas, notas: &mut Vec<String>) -> (Option<Interrupcion>, u32) {
    let mut interrupcion = None;
    let mut modo_interrupcion = modo_irq::SONDEO;
    for (modo, valor, nombre_modo) in [
        (ModoInterrupcion::MsiX, modo_irq::MSIX, "MSI-X"),
        (ModoInterrupcion::Msi, modo_irq::MSI, "MSI"),
        (ModoInterrupcion::Linea, modo_irq::LINEA, "línea"),
    ] {
        if rarezas.sin_msi && modo != ModoInterrupcion::Linea {
            continue;
        }
        match aparato.capacidad_interrupciones(modo) {
            Ok(0) => {}
            Ok(_) => match aparato.interrupcion(modo, 0) {
                Ok(i) => {
                    interrupcion = Some(i);
                    modo_interrupcion = valor;
                    notas.push(format!("interrupción {}", nombre_modo));
                    break;
                }
                Err(e) => notas.push(format!("AparatoInterrupcion({}) falló: {} ({:?})", nombre_modo, e.nombre(), e)),
            },
            Err(e) => notas.push(format!("AparatoCapacidadInterrupciones({}) falló: {} ({:?})", nombre_modo, e.nombre(), e)),
        }
    }
    if interrupcion.is_none() {
        notas.push(String::from("sin interrupción: se sondean los registros"));
    }
    (interrupcion, modo_interrupcion)
}

/// Un tramo contiguo en el bus del aparato.
#[derive(Clone, Copy, Debug)]
pub struct Tramo {
    pub bus: u64,
    pub largo: u64,
}

/// Una orden lista para ponerse en una ranura.
struct Orden {
    fis: [u8; ata::LARGO_FIS],
    escribir: bool,
    /// Entradas de la PRDT: dirección de bus y bytes.
    prd: Vec<(u64, u32)>,
    lba: u64,
    sectores: u32,
    /// El CDB de una orden PACKET.
    cdb: Option<[u8; 16]>,
}

/// Memoria de DMA de un puerto y su mapeo en este proceso.
struct Motor {
    mapa: Mapa,
    _memoria: Memoria,
    _fijacion: Fijacion,
    /// Dirección de bus del comienzo.
    bus: u64,
}

/// Un puerto del controlador con un aparato presente.
pub struct PuertoSata {
    comp: Rc<Compartido>,
    pub numero: u32,
    pub tipo: u32,
    /// La comparten los aparatos detrás de un mismo multiplicador.
    motor: Option<Rc<Motor>>,
    id: Option<ata::Identificacion>,
    crudo: Vec<u8>,
    /// Velocidad negociada en Mb/s (de `SSTS.SPD`).
    velocidad_enlace: u32,
    /// Su lugar en el multiplicador, si está detrás de uno.
    pub pmp: Option<u8>,
    /// Lo que dijo IDENTIFY PACKET DEVICE.
    atapi: Option<ata::mas::Atapi>,
    /// Lo que no sabe hacer bien este modelo.
    pub rareza: rarezas::Modelo,
    ahorro: Ahorro,
    ncq: bool,
    profundidad: usize,
    pub caido: bool,
    /// Se escribió desde el último vaciado de la caché del disco.
    pub sucio: bool,
    pub comandos: u64,
    pub errores: u64,
    pub recuperaciones: u64,
    pub sectores_leidos: u64,
    pub sectores_escritos: u64,
    /// Lo que pasó con este puerto, del más viejo al más nuevo (acotado).
    pub registro: Vec<String>,
}

const MAX_REGISTRO: usize = 16;

impl PuertoSata {
    fn base(&self) -> usize {
        reg::PUERTO0 + reg::PUERTO_PASO * self.numero as usize
    }

    fn rd(&self, r: usize) -> u32 {
        self.comp.mmio.leer(self.base() + r)
    }

    fn wr(&self, r: usize, v: u32) {
        self.comp.mmio.escribir(self.base() + r, v);
    }

    fn anotar(&mut self, texto: String) {
        if self.registro.len() >= MAX_REGISTRO {
            self.registro.remove(0);
        }
        self.registro.push(texto);
    }

    /// Anota en el registro del puerto, sin mostrar nada (quien llama decide si
    /// además lo escribe en pantalla).
    pub fn anotar_externo(&mut self, texto: String) {
        self.anotar(texto);
    }

    /// Anota y muestra en pantalla, completo (D-035).
    fn fallo_completo(&mut self, texto: String) {
        eprintln!("disco: {}: {}", self.nombre(), texto);
        self.anotar(texto);
    }

    pub fn nombre(&self) -> String {
        format!("{} puerto {}", self.comp.nombre, self.numero)
    }

    pub fn identificacion(&self) -> Option<&ata::Identificacion> {
        self.id.as_ref()
    }

    pub fn crudo(&self) -> &[u8] {
        &self.crudo
    }

    pub fn tamano_sector(&self) -> u32 {
        self.id.as_ref().map_or(512, |i| i.tamano_logico)
    }

    pub fn sectores(&self) -> u64 {
        self.id.as_ref().map_or(0, |i| i.sectores)
    }

    pub fn usable(&self) -> bool {
        self.tipo == tipo_disco::ATA && self.motor.is_some() && self.id.is_some()
    }

    pub fn direccion_controlador(&self) -> u32 {
        self.comp.direccion
    }

    pub fn interrupcion(&self) -> u32 {
        self.comp.modo_interrupcion.get()
    }

    pub fn s64a(&self) -> bool {
        self.comp.s64a
    }

    pub fn dominio(&self) -> &DominioDma {
        &self.comp.dominio
    }

    pub fn resumen_controlador(&self) -> &str {
        &self.comp.nombre
    }

    pub fn velocidad(&self) -> u32 {
        self.velocidad_enlace
    }

    /// Órdenes que se mandan a la vez; 1 sin NCQ.
    pub fn cola(&self) -> usize {
        if self.ncq { self.profundidad } else { 1 }
    }

    // --- Detener y arrancar -----------------------------------------------------------------

    /// Detiene el motor de órdenes (`ST` = 0) y, con `completo`, también la
    /// recepción de FIS (`FRE` = 0). `true` si quedaron en reposo a tiempo.
    fn detener(&self, completo: bool) -> bool {
        self.comp.mmio.modificar(self.base() + preg::CMD, cmd::ST, 0);
        let mut bien = esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || self.rd(preg::CMD) & cmd::CR == 0);
        if completo {
            self.comp.mmio.modificar(self.base() + preg::CMD, cmd::FRE, 0);
            bien &= esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || self.rd(preg::CMD) & cmd::FR == 0);
        }
        bien
    }

    fn limpiar_estados(&self) {
        self.wr(preg::SERR, u32::MAX);
        self.wr(preg::IS, u32::MAX);
        self.comp.pendiente[self.numero as usize].set(0);
        self.comp.mmio.escribir(reg::IS, 1 << self.numero);
    }

    fn arrancar(&self) {
        self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::FRE);
        self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::ST);
    }

    /// `COMRESET` y espera del enlace y de que el aparato salga de ocupado.
    /// Devuelve la descripción de lo que falló, si falló.
    fn reiniciar_enlace(&self) -> Result<(), String> {
        self.wr(preg::SCTL, 1 | SCTL_SIN_AHORRO);
        pausa(Duracion::desde_ms(2));
        self.wr(preg::SCTL, SCTL_SIN_AHORRO);
        let enlace = esperar_hasta(Duracion::desde_s(1), Duracion::desde_ms(5), || self.rd(preg::SSTS) & 0xF == 3);
        if !enlace {
            return Err(format!("sin enlace tras COMRESET: SSTS={:#010x}", self.rd(preg::SSTS)));
        }
        let libre = esperar_hasta(Duracion::desde_s(10), Duracion::desde_ms(5), || self.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) == 0);
        if !libre {
            return Err(format!("el aparato sigue ocupado tras COMRESET: TFD={:#010x}", self.rd(preg::TFD)));
        }
        Ok(())
    }

    // --- Configuración que el hardware pudo perder ---------------------------------------------

    /// Direcciones de bus de la lista de comandos y de los FIS recibidos, las
    /// que se le programaron al puerto.
    fn direcciones_programadas(&self) -> Option<(u64, u64)> {
        self.motor.as_ref().map(|m| (m.bus + OFS_LISTA as u64, m.bus + OFS_FIS as u64))
    }

    /// Si el controlador o el puerto ya no tienen lo que se les programó
    /// (`GHC.AE`, `CLB` o `FB`: lo que un reinicio del firmware o del propio
    /// controlador borra), dice qué falta. Solo lee.
    fn configuracion_perdida(&self) -> Option<String> {
        let (lista, fis) = self.direcciones_programadas()?;
        let global = self.comp.mmio.leer(reg::GHC);
        if global == u32::MAX {
            return Some(String::from("ABAR no responde"));
        }
        if global & ghc::AE == 0 {
            return Some(format!("GHC.AE apagado (GHC={:#010x})", global));
        }
        let leida_lista = u64::from(self.rd(preg::CLB)) | (u64::from(self.rd(preg::CLBU)) << 32);
        let leida_fis = u64::from(self.rd(preg::FB)) | (u64::from(self.rd(preg::FBU)) << 32);
        if leida_lista != lista || leida_fis != fis {
            return Some(format!(
                "CLB {:#x} (era {:#x}), FB {:#x} (era {:#x})",
                leida_lista, lista, leida_fis, fis
            ));
        }
        None
    }

    /// Si `configuracion_perdida` dice que algo falta, detiene el puerto y le
    /// vuelve a dar lo suyo (AHCI encendido, bus maestro, lista de comandos,
    /// FIS recibidos y avisos). Devuelve lo que hizo, si hizo algo. No arranca
    /// el puerto: lo hace quien llama.
    fn reasegurar_configuracion(&self) -> Option<String> {
        let perdida = self.configuracion_perdida()?;
        let (lista, fis) = self.direcciones_programadas()?;
        self.comp.mmio.modificar(reg::GHC, 0, ghc::AE);
        let quieto = self.detener(true);
        self.comp.bus_maestro.set(false);
        let bus = match self.comp.encender_bus_maestro() {
            Ok(()) => String::new(),
            Err(f) => format!("; {}", f),
        };
        self.wr(preg::CLB, lista as u32);
        self.wr(preg::CLBU, (lista >> 32) as u32);
        self.wr(preg::FB, fis as u32);
        self.wr(preg::FBU, (fis >> 32) as u32);
        self.limpiar_estados();
        self.wr(preg::IE, is::ACTIVOS);
        self.comp.mmio.modificar(reg::GHC, 0, ghc::IE);
        Some(format!(
            "el controlador había perdido su configuración ({}); se le volvió a dar la lista de comandos y los FIS recibidos{}{}",
            perdida,
            if quieto { "" } else { "; el puerto no se detuvo a tiempo" },
            bus
        ))
    }

    // --- Órdenes ------------------------------------------------------------------------------

    fn motor(&self) -> Result<&Motor, Fallo> {
        self.motor.as_deref().ok_or_else(|| Fallo::nuevo(format!("{}: el puerto no tiene memoria de DMA", self.nombre()), Error::EstadoIncorrecto))
    }

    /// Escribe la orden en la ranura `ranura` (tabla de comandos, PRDT y
    /// cabecera de la lista).
    fn poner_orden(&self, ranura: usize, o: &Orden) -> Result<(), Fallo> {
        let m = self.motor()?;
        let tabla = OFS_TABLAS + ranura * BYTES_TABLA;
        let base = m.mapa.direccion;
        // SEGURIDAD: todo cae dentro del mapeo de `BYTES_MOTOR` bytes (la
        // ranura es menor que `RANURAS` y la PRDT tiene a lo más `MAX_PRD`
        // entradas de 16 bytes tras los 128 de la tabla); las direcciones son
        // de este proceso y están alineadas a 4.
        unsafe {
            ptr::write_bytes((base + tabla) as *mut u8, 0, 0x80);
            ptr::copy_nonoverlapping(o.fis.as_ptr(), (base + tabla) as *mut u8, o.fis.len());
            if let Some(pmp) = self.pmp {
                ptr::write((base + tabla + 1) as *mut u8, o.fis[1] | pmp);
            }
            if let Some(cdb) = &o.cdb {
                ptr::copy_nonoverlapping(cdb.as_ptr(), (base + tabla + 0x40) as *mut u8, cdb.len());
            }
            for (k, &(bus, largo)) in o.prd.iter().enumerate() {
                let e = (base + tabla + 0x80 + 16 * k) as *mut u32;
                ptr::write_volatile(e, bus as u32);
                ptr::write_volatile(e.add(1), (bus >> 32) as u32);
                ptr::write_volatile(e.add(2), 0);
                ptr::write_volatile(e.add(3), largo - 1);
            }
            let cabecera = (base + OFS_LISTA + ranura * 32) as *mut u32;
            let sentido: u32 = if o.escribir { 1 << 6 } else { 0 };
            let dw0 = (ata::LARGO_FIS as u32 / 4) | sentido | ((o.prd.len() as u32) << 16) | u32::from(self.pmp.unwrap_or(0)) << 12 | u32::from(o.cdb.is_some()) << 5;
            let tabla_bus = m.bus + tabla as u64;
            ptr::write_volatile(cabecera, dw0);
            ptr::write_volatile(cabecera.add(1), 0);
            ptr::write_volatile(cabecera.add(2), tabla_bus as u32);
            ptr::write_volatile(cabecera.add(3), (tabla_bus >> 32) as u32);
            for k in 4..8 {
                ptr::write_volatile(cabecera.add(k), 0);
            }
        }
        Ok(())
    }

    fn detalle_registros(&self) -> String {
        let tfd = self.rd(preg::TFD);
        let fis = self.fis_d2h();
        format!(
            "IS pendiente={:#010x} IS={:#010x} SERR={:#010x} TFD={:#010x} (estado {:#04x}, error {:#04x}) CI={:#010x} SACT={:#010x} CMD={:#010x} SSTS={:#010x} SCTL={:#010x}; último FIS D2H {:02x?}",
            self.comp.pendiente[self.numero as usize].get(),
            self.rd(preg::IS),
            self.rd(preg::SERR),
            tfd,
            tfd & 0xFF,
            (tfd >> 8) & 0xFF,
            self.rd(preg::CI),
            self.rd(preg::SACT),
            self.rd(preg::CMD),
            self.rd(preg::SSTS),
            self.rd(preg::SCTL),
            fis
        )
    }

    /// El último FIS de registro de dispositivo a anfitrión que recibió el
    /// puerto (los 20 bytes en 0x40 del área de FIS recibidos).
    fn fis_d2h(&self) -> [u8; 20] {
        let mut f = [0u8; 20];
        if let Some(m) = &self.motor {
            // SEGURIDAD: dentro del mapeo (OFS_FIS + 0x40 + 20 < BYTES_MOTOR).
            unsafe { ptr::copy_nonoverlapping((m.mapa.direccion + OFS_FIS + 0x40) as *const u8, f.as_mut_ptr(), 20) };
        }
        f
    }

    /// Pone las órdenes en las primeras ranuras, las lanza juntas y espera a
    /// que terminen todas. Con `ncq`, las ranuras son las etiquetas.
    fn correr(&mut self, ordenes: &[Orden], ncq: bool, limite: Duracion) -> Result<(), String> {
        let n = self.numero as usize;
        if ordenes.is_empty() || ordenes.len() > RANURAS.min(self.comp.ranuras) || (!ncq && ordenes.len() != 1) {
            return Err(format!("{} órdenes juntas no caben (ranuras {}, cola {})", ordenes.len(), self.comp.ranuras, ncq));
        }
        if let Some(que) = self.configuracion_perdida() {
            return Err(format!("el controlador perdió su configuración antes de la orden ({}): {}", que, self.detalle_registros()));
        }
        self.comp.atender_is();
        self.comp.pendiente[n].set(0);
        let tfd = self.rd(preg::TFD);
        if tfd & (TFD_BSY | TFD_DRQ) != 0 {
            return Err(format!("el aparato está ocupado antes de la orden: {}", self.detalle_registros()));
        }
        if self.rd(preg::CMD) & cmd::ST == 0 {
            return Err(format!("el puerto está detenido antes de la orden: {}", self.detalle_registros()));
        }
        for (k, o) in ordenes.iter().enumerate() {
            self.poner_orden(k, o).map_err(|f| f.que)?;
        }
        fence(Ordering::SeqCst);
        let mascara = if ordenes.len() == 32 { u32::MAX } else { (1u32 << ordenes.len()) - 1 };
        if ncq {
            self.wr(preg::SACT, mascara);
        }
        self.wr(preg::CI, mascara);
        let primera = &ordenes[0];
        let descripcion = format!(
            "{} orden(es), la primera {:#04x} lba {} sectores {}",
            ordenes.len(),
            primera.fis[2],
            primera.lba,
            primera.sectores
        );
        let fin = Instante::ahora().mas(limite);
        loop {
            self.comp.atender_is();
            let vistos = self.comp.pendiente[n].get();
            let tfd = self.rd(preg::TFD);
            // Un controlador que se reinició (dormir, hibernar) deja `CI` en 0:
            // sin esta comprobación la orden en curso pasaría por terminada.
            if let Some(que) = self.configuracion_perdida() {
                return Err(format!(
                    "el controlador perdió su configuración con la orden en curso ({}) en {}: {}",
                    que,
                    descripcion,
                    self.detalle_registros()
                ));
            }
            if vistos & self.comp.fatales != 0 || self.rd(preg::CMD) & cmd::ST == 0 {
                return Err(format!("error del puerto (IS {:#010x}) en {}: {}", vistos, descripcion, self.detalle_registros()));
            }
            let pendientes = self.rd(preg::CI) | if ncq { self.rd(preg::SACT) } else { 0 };
            if pendientes & mascara == 0 {
                if tfd & TFD_ERR != 0 {
                    return Err(format!("el aparato terminó con error en {}: {}", descripcion, self.detalle_registros()));
                }
                fence(Ordering::SeqCst);
                return Ok(());
            }
            if fin.vencido() {
                return Err(format!("plazo vencido ({}) en {}: {}", limite, descripcion, self.detalle_registros()));
            }
            self.comp.esperar_aviso();
        }
    }

    /// Recupera el puerto tras un error: lo detiene, limpia sus estados,
    /// manda `COMRESET` y lo vuelve a arrancar.
    fn recuperar(&mut self, motivo: &str) -> Result<(), Fallo> {
        self.recuperaciones += 1;
        let mut notas = String::new();
        if !self.detener(false) {
            notas.push_str("; el motor no se detuvo a tiempo (CR sigue en 1)");
        }
        if let Some(que) = self.reasegurar_configuracion() {
            notas.push_str("; ");
            notas.push_str(&que);
        }
        if self.comp.sclo && self.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) != 0 {
            self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::CLO);
            esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || self.rd(preg::CMD) & cmd::CLO == 0);
        }
        self.limpiar_estados();
        let resultado = if self.pmp.is_some() { self.reiniciar_tras_multiplicador() } else { self.reiniciar_enlace() };
        self.limpiar_estados();
        match resultado {
            Ok(()) => {
                self.arrancar();
                self.caido = false;
                self.reponer_ahorro();
                self.anotar(format!("recuperado con COMRESET tras: {}{}", motivo, notas));
                Ok(())
            }
            Err(e) => {
                self.caido = true;
                let texto = format!("la recuperación con COMRESET falló: {}{}", e, notas);
                self.fallo_completo(texto.clone());
                Err(Fallo::hardware(format!("{}: {}", self.nombre(), texto)))
            }
        }
    }

    /// Corre una orden simple (de a una, sin cola) y la repite una vez tras
    /// recuperar el puerto si falla.
    fn orden_simple(&mut self, o: Orden, limite: Duracion) -> Result<(), Fallo> {
        let primera = self.correr(core::slice::from_ref(&o), false, limite);
        let Err(detalle) = primera else {
            self.comandos += 1;
            return Ok(());
        };
        self.errores += 1;
        self.fallo_completo(detalle.clone());
        self.recuperar(&detalle)?;
        match self.correr(core::slice::from_ref(&o), false, limite) {
            Ok(()) => {
                self.comandos += 1;
                Ok(())
            }
            Err(otra) => {
                self.errores += 1;
                self.fallo_completo(format!("falló otra vez tras recuperar: {}", otra));
                let _ = self.recuperar(&otra);
                Err(Fallo::hardware(format!("{}: {}", self.nombre(), otra)))
            }
        }
    }

    /// Trozos de `tramos` que cubren `[desde, desde + largo)` en bytes, como
    /// entradas de la PRDT (a lo más `MAX_PRD`, cada una hasta 4 MiB).
    /// Devuelve las entradas y los bytes que cubren.
    fn armar_prd(tramos: &[Tramo], desde: u64, largo: u64) -> (Vec<(u64, u32)>, u64) {
        let mut prd = Vec::new();
        let mut cubierto = 0u64;
        let mut salto = desde;
        for t in tramos {
            if salto >= t.largo {
                salto -= t.largo;
                continue;
            }
            let mut bus = t.bus + salto;
            let mut resto = t.largo - salto;
            salto = 0;
            while resto > 0 && cubierto < largo {
                if prd.len() == MAX_PRD {
                    return (prd, cubierto);
                }
                let n = resto.min(MAX_BYTES_PRD).min(largo - cubierto);
                prd.push((bus, n as u32));
                bus += n;
                resto -= n;
                cubierto += n;
            }
            if cubierto >= largo {
                break;
            }
        }
        (prd, cubierto)
    }

    /// Transfiere `sectores` sectores desde `lba` entre el disco y los
    /// `tramos` (que juntos cubren al menos `sectores * tamano_sector`
    /// bytes). Con NCQ lanza varias órdenes juntas; si una tanda falla,
    /// recupera el puerto y la repite orden por orden sin cola.
    pub fn transferir(&mut self, escribir: bool, lba: u64, sectores: u64, tramos: &[Tramo], forzar: bool) -> Result<(), Fallo> {
        if !self.usable() {
            return Err(Fallo::nuevo(format!("{}: no es un disco ATA en condiciones", self.nombre()), Error::EstadoIncorrecto));
        }
        if self.caido {
            self.recuperar("el puerto estaba caído antes del pedido")?;
        }
        let tam = u64::from(self.tamano_sector());
        let total = self.sectores();
        if sectores == 0 || lba.checked_add(sectores).is_none_or(|f| f > total) {
            return Err(Fallo::nuevo(
                format!("{}: pedido fuera del disco: lba {} sectores {} de {}", self.nombre(), lba, sectores, total),
                Error::FueraDeRango,
            ));
        }
        if !self.comp.s64a && tramos.iter().any(|t| t.bus + t.largo > 1 << 32) {
            return Err(Fallo::nuevo(
                format!("{}: el controlador no admite direcciones de 64 bits (CAP.S64A = 0) y el búfer está sobre 4 GiB", self.nombre()),
                Error::NoSoportado,
            ));
        }
        let ncq = self.ncq;
        let por_tanda = if ncq { self.profundidad.min(RANURAS).min(self.comp.ranuras) } else { 1 };
        let mut hecho = 0u64;
        while hecho < sectores {
            let mut tanda: Vec<Orden> = Vec::new();
            let mut en_tanda = 0u64;
            while tanda.len() < por_tanda && hecho + en_tanda < sectores {
                let quedan = sectores - hecho - en_tanda;
                let (prd, bytes) = Self::armar_prd(tramos, (hecho + en_tanda) * tam, quedan.min(self.maximo_por_orden()) * tam);
                let s = bytes / tam;
                if s == 0 {
                    return Err(Fallo::nuevo(format!("{}: los tramos de DMA no cubren el pedido", self.nombre()), Error::Interno));
                }
                tanda.push(self.orden_de_datos(escribir, lba + hecho + en_tanda, s as u32, prd, tanda.len(), forzar));
                en_tanda += s;
            }
            let primera = self.correr(&tanda, ncq, LIMITE_ORDEN);
            if let Err(detalle) = primera {
                self.errores += 1;
                self.fallo_completo(detalle.clone());
                self.recuperar(&detalle)?;
                // Se repite orden por orden, sin cola.
                for o in &tanda {
                    let sola = Orden { fis: self.fis_sin_cola(escribir, o.lba, o.sectores, forzar), escribir, prd: o.prd.clone(), lba: o.lba, sectores: o.sectores, cdb: None };
                    if let Err(otra) = self.correr(core::slice::from_ref(&sola), false, LIMITE_ORDEN) {
                        self.errores += 1;
                        self.fallo_completo(format!("falló otra vez, sin cola: {}", otra));
                        let _ = self.recuperar(&otra);
                        return Err(Fallo::hardware(format!("{}: {}", self.nombre(), otra)));
                    }
                    self.comandos += 1;
                }
            } else {
                self.comandos += tanda.len() as u64;
            }
            hecho += en_tanda;
        }
        if escribir {
            self.sectores_escritos += sectores;
            self.sucio = true;
        } else {
            self.sectores_leidos += sectores;
        }
        Ok(())
    }

    fn lba48(&self) -> bool {
        self.id.as_ref().is_none_or(|i| i.lba48)
    }

    /// Sectores en una orden: los de siempre, salvo que el modelo, el
    /// controlador o las direcciones de 28 bits pidan menos.
    fn maximo_por_orden(&self) -> u64 {
        let pide = |n: u32| if n == 0 { MAX_SECTORES_ORDEN } else { u64::from(n) };
        let maximo = MAX_SECTORES_ORDEN.min(pide(self.rareza.maximo_sectores)).min(pide(self.comp.rarezas.maximo_sectores));
        if self.lba48() { maximo } else { maximo.min(256) }
    }

    fn fis_sin_cola(&self, escribir: bool, lba: u64, sectores: u32, forzar: bool) -> [u8; ata::LARGO_FIS] {
        if !self.lba48() {
            // `transferir` ya comprobó que cabe en el disco, que mide menos de 2^28.
            let o = if escribir { orden::ESCRIBIR_DMA } else { orden::LEER_DMA };
            return ata::mas::fis_registro28(o, lba as u32, sectores);
        }
        let o = match (escribir, forzar) {
            (false, _) => orden::LEER_DMA_EXT,
            (true, false) => orden::ESCRIBIR_DMA_EXT,
            (true, true) => orden::ESCRIBIR_DMA_FUA_EXT,
        };
        ata::fis_registro(o, lba, sectores, false, 0, false)
    }

    fn orden_de_datos(&self, escribir: bool, lba: u64, sectores: u32, prd: Vec<(u64, u32)>, etiqueta: usize, forzar: bool) -> Orden {
        let fis = if self.ncq {
            let o = if escribir { orden::ESCRIBIR_FPDMA } else { orden::LEER_FPDMA };
            ata::fis_registro(o, lba, sectores, true, etiqueta as u8, forzar && escribir)
        } else {
            self.fis_sin_cola(escribir, lba, sectores, forzar)
        };
        Orden { fis, escribir, prd, lba, sectores, cdb: None }
    }

    /// Lleva la caché de escritura del disco al medio (FLUSH CACHE EXT).
    pub fn vaciar(&mut self) -> Result<(), Fallo> {
        if !self.usable() {
            return Err(Fallo::nuevo(format!("{}: no es un disco ATA en condiciones", self.nombre()), Error::EstadoIncorrecto));
        }
        if self.caido {
            self.recuperar("el puerto estaba caído antes del vaciado")?;
        }
        let vaciar = if self.lba48() { orden::VACIAR_CACHE_EXT } else { orden::VACIAR_CACHE };
        let o = Orden { fis: ata::fis_sin_datos(vaciar), escribir: false, prd: Vec::new(), lba: 0, sectores: 0, cdb: None };
        self.orden_simple(o, LIMITE_VACIAR)?;
        self.sucio = false;
        Ok(())
    }

    // --- Búfer propio ---------------------------------------------------------------------------

    /// El búfer propio como tramo de DMA.
    pub fn tramo_bufer(&self, largo: usize) -> Result<Tramo, Fallo> {
        let m = self.motor()?;
        Ok(Tramo { bus: m.bus + OFS_BUFER as u64, largo: largo as u64 })
    }

    /// Dirección en este proceso del búfer propio.
    fn direccion_bufer(&self) -> Result<usize, Fallo> {
        Ok(self.motor()?.mapa.direccion + OFS_BUFER)
    }

    /// Lee `sectores` sectores desde `lba` al búfer propio y los copia a un
    /// vector. A lo más lo que cabe en el búfer.
    pub fn leer_con_bufer(&mut self, lba: u64, sectores: u64) -> Result<Vec<u8>, Fallo> {
        let bytes = sectores * u64::from(self.tamano_sector());
        if bytes == 0 || bytes > BYTES_BUFER as u64 {
            return Err(Fallo::nuevo(format!("{}: {} bytes no caben en el búfer de {}", self.nombre(), bytes, BYTES_BUFER), Error::ArgumentoInvalido));
        }
        let tramo = self.tramo_bufer(bytes as usize)?;
        self.transferir(false, lba, sectores, &[tramo], false)?;
        let origen = self.direccion_bufer()?;
        let mut salida = vec![0u8; bytes as usize];
        // SEGURIDAD: el búfer propio mide `BYTES_BUFER` bytes y `bytes` no
        // los pasa; el DMA ya terminó (la orden volvió) y `salida` es nueva.
        unsafe { ptr::copy_nonoverlapping(origen as *const u8, salida.as_mut_ptr(), bytes as usize) };
        Ok(salida)
    }

    /// Copia `datos` al búfer propio y los escribe desde `lba`.
    pub fn escribir_con_bufer(&mut self, lba: u64, datos: &[u8], forzar: bool) -> Result<(), Fallo> {
        let tam = u64::from(self.tamano_sector());
        if datos.is_empty() || datos.len() > BYTES_BUFER || datos.len() as u64 % tam != 0 {
            return Err(Fallo::nuevo(format!("{}: {} bytes no sirven para el búfer", self.nombre(), datos.len()), Error::ArgumentoInvalido));
        }
        let destino = self.direccion_bufer()?;
        // SEGURIDAD: ver `leer_con_bufer`; ninguna orden usa el búfer ahora.
        unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), destino as *mut u8, datos.len()) };
        fence(Ordering::SeqCst);
        let tramo = self.tramo_bufer(datos.len())?;
        self.transferir(true, lba, datos.len() as u64 / tam, &[tramo], forzar)
    }

    // --- Identificar ----------------------------------------------------------------------------

    fn identificar(&mut self) -> Result<(), Fallo> {
        let tramo = self.tramo_bufer(ata::LARGO_IDENTIFICAR)?;
        let o = Orden {
            fis: ata::fis_sin_datos(orden::IDENTIFICAR),
            escribir: false,
            prd: vec![(tramo.bus, ata::LARGO_IDENTIFICAR as u32)],
            lba: 0,
            sectores: 0,
            cdb: None,
        };
        self.orden_simple(o, LIMITE_IDENTIFICAR)?;
        let origen = self.direccion_bufer()?;
        let mut crudo = vec![0u8; ata::LARGO_IDENTIFICAR];
        // SEGURIDAD: el búfer propio mide 64 KiB; el DMA terminó.
        unsafe { ptr::copy_nonoverlapping(origen as *const u8, crudo.as_mut_ptr(), crudo.len()) };
        let id = ata::interpretar_cualquiera(&crudo).map_err(|e| {
            Fallo::hardware(format!("{}: IDENTIFY DEVICE no sirve ({:?}); primeros bytes {:02x?}", self.nombre(), e, &crudo[..32]))
        })?;
        self.rareza = rarezas::modelo(&id, &self.comp.rarezas);
        self.ncq = self.comp.sncq && id.ncq && id.lba48 && !self.rareza.sin_ncq;
        self.profundidad = if self.ncq { (id.profundidad as usize).min(self.comp.ranuras).clamp(1, RANURAS) } else { 1 };
        self.crudo = crudo;
        self.id = Some(id);
        Ok(())
    }
}

/// Lo que se hace con un puerto implementado, tras reiniciarlo.
enum Hallazgo {
    /// Nada conectado.
    Vacio,
    /// Hay un aparato y el puerto quedó listo (o con su falla anotada).
    Puerto(PuertoSata),
}

/// Lo que pasó al reanudar un controlador.
pub struct Reanudacion {
    /// Hubo que volver a tomarlo (traspaso, reinicio y puertos otra vez).
    pub retomado: bool,
    /// Lo que se comprobó y lo que se hizo.
    pub notas: Vec<String>,
    /// Puertos que no volvieron (cada uno con su falla completa); los demás sí.
    pub fallos: Vec<String>,
}

/// Un controlador AHCI abierto.
pub struct Controlador {
    pub comp: Rc<Compartido>,
    pub puertos: Vec<PuertoSata>,
    /// Una línea con lo que se sabe del controlador (para los errores y la
    /// lista).
    pub descripcion: String,
    /// Lo que pasó al abrirlo: traspaso, reinicio, puertos vacíos o fallidos.
    pub notas: Vec<String>,
}

impl Controlador {
    /// Pone en marcha el controlador `aparato` (ver el comienzo del archivo).
    pub fn abrir(aparato: Aparato, direccion: u32, nombre: &str, rarezas: Rarezas) -> Result<Controlador, Fallo> {
        let paso = |que: &str, e: Error| Fallo::nuevo(format!("{}: {}", nombre, que), e);
        let dominio = aparato.dominio_dma().map_err(|e| paso("AparatoDominioDma", e))?;
        let (bar, _) = aparato.bar(5).map_err(|e| paso("AparatoBar(5)", e))?;
        let bar = bar.ok_or_else(|| paso("AparatoBar(5): el BAR 5 no es de memoria", Error::TipoIncorrecto))?;
        let largo = bar.tamano().map_err(|e| paso("MemoriaTamano(ABAR)", e))? as usize;
        let mapa = Mapa::nuevo(&bar, largo).map_err(|e| paso("EspacioMapear(ABAR)", e))?;
        let mmio = Mmio { base: mapa.direccion, largo };
        let mut notas: Vec<String> = Vec::new();

        // 1. AHCI encendido.
        mmio.modificar(reg::GHC, 0, ghc::AE);
        let cap = mmio.leer(reg::CAP);
        let version = mmio.leer(reg::VS);
        let cap2 = mmio.leer(reg::CAP2);
        let pi = mmio.leer(reg::PI);
        if cap == u32::MAX || version == u32::MAX {
            return Err(paso(&format!("ABAR no responde (CAP={:#010x}, VS={:#010x})", cap, version), Error::Hardware));
        }

        // 2. Traspaso del firmware.
        if cap2 & 1 != 0 {
            mmio.modificar(reg::BOHC, 0, bohc::OOS);
            let entregado = esperar_hasta(Duracion::desde_ms(25), Duracion::desde_ms(1), || mmio.leer(reg::BOHC) & bohc::BOS == 0);
            if !entregado || mmio.leer(reg::BOHC) & bohc::BB != 0 {
                // El firmware dijo que está ocupado: se le da hasta 2 s.
                esperar_hasta(Duracion::desde_s(2), Duracion::desde_ms(10), || {
                    let b = mmio.leer(reg::BOHC);
                    b & bohc::BOS == 0 && b & bohc::BB == 0
                });
            }
            let b = mmio.leer(reg::BOHC);
            if b & bohc::BOS != 0 {
                notas.push(format!("el firmware no soltó el controlador (BOHC={:#010x}); se sigue con el reinicio", b));
            } else {
                notas.push(String::from("traspaso del firmware hecho (BOHC.BOS = 0)"));
            }
        } else {
            notas.push(String::from("el controlador no declara traspaso (CAP2.BOH = 0)"));
        }

        // 3. Reinicio del controlador.
        mmio.modificar(reg::GHC, 0, ghc::HR);
        let reiniciado = esperar_hasta(Duracion::desde_s(1), Duracion::desde_ms(1), || mmio.leer(reg::GHC) & ghc::HR == 0);
        if !reiniciado {
            return Err(paso(&format!("el reinicio no terminó en 1 s (GHC={:#010x})", mmio.leer(reg::GHC)), Error::Hardware));
        }
        mmio.modificar(reg::GHC, 0, ghc::AE);
        notas.push(String::from("controlador reiniciado (GHC.HR)"));
        let cap = rarezas.corregir_cap(mmio.leer(reg::CAP));
        let pi = if pi == 0 { mmio.leer(reg::PI) } else { pi } & rarezas.puertos();
        rarezas.habilitar_puertos(&aparato, pi, &mut notas);

        // 4. Interrupción.
        let (interrupcion, modo_interrupcion) = elegir_interrupcion(&aparato, &rarezas, &mut notas);

        let ranuras = (((cap >> cap::NCS_DESPLAZAMIENTO) & 0x1F) + 1) as usize;
        let comp = Rc::new(Compartido {
            direccion,
            nombre: String::from(nombre),
            mmio,
            aparato,
            dominio,
            interrupcion: RefCell::new(interrupcion),
            modo_interrupcion: Cell::new(modo_interrupcion),
            s64a: cap & cap::S64A != 0,
            sncq: cap & cap::SNCQ != 0,
            ranuras,
            sclo: cap & cap::SCLO != 0,
            cap,
            cap2,
            fatales: if rarezas.ignorar_ifs { is::FATALES & !is::IFS } else { is::FATALES },
            rarezas,
            bus_maestro: Cell::new(false),
            pendiente: [const { Cell::new(0) }; 32],
            _mapa: mapa,
            _bar: bar,
        });
        let descripcion = format!(
            "{} ({:04x}:{:02x}:{:02x}.{}): AHCI {:x}.{:x}.{:x}, {} puertos declarados (PI={:#010x}), {} ranuras, {}{}{}, ABAR de {} bytes",
            nombre,
            direccion >> 16,
            (direccion >> 8) & 0xFF,
            (direccion >> 3) & 0x1F,
            direccion & 7,
            version >> 16,
            (version >> 8) & 0xFF,
            version & 0xFF,
            (cap & cap::NP_MASCARA) + 1,
            pi,
            ranuras,
            if cap & cap::SNCQ != 0 { "NCQ" } else { "sin NCQ" },
            if cap & cap::S64A != 0 { ", 64 bits" } else { ", solo 32 bits" },
            if cap & cap::SSS != 0 { ", arranque escalonado" } else { "" },
            largo
        );

        // 5. Puertos. Se reinician todos antes de esperar a ninguno: el plazo de
        // los puertos vacíos corre a la vez. Con arranque escalonado van de uno
        // en uno, que es para no encender todos los discos juntos.
        let escalonado = cap & cap::SSS != 0;
        let declarados = (0..32usize).filter(|&n| pi & (1 << n) != 0);
        let cabe = |n: usize| reg::PUERTO0 + reg::PUERTO_PASO * (n + 1) <= largo;
        let juntos: Vec<_> = if escalonado {
            Vec::new()
        } else {
            declarados.clone().filter(|&n| cabe(n)).map(|n| Self::reiniciar_puerto(&comp, n as u32, false)).collect()
        };
        let mut juntos = juntos.into_iter();
        let mut puertos = Vec::new();
        for n in declarados {
            if !cabe(n) {
                notas.push(format!("puerto {} fuera del BAR ({} bytes): no se usa", n, largo));
                continue;
            }
            let (p, inicio) = juntos.next().unwrap_or_else(|| Self::reiniciar_puerto(&comp, n as u32, escalonado));
            match Self::preparar_puerto(p, inicio) {
                Hallazgo::Vacio => notas.push(format!("puerto {}: sin aparato", n)),
                Hallazgo::Puerto(p) => multiplicador::abrir(p, &mut puertos, &mut notas),
            }
        }

        // 6. Interrupciones del controlador.
        comp.mmio.escribir(reg::IS, u32::MAX);
        comp.mmio.modificar(reg::GHC, 0, ghc::IE);
        Ok(Controlador { comp, puertos, descripcion, notas })
    }

    /// Después de dormir, de restaurar una hibernación o de cancelar una u otra:
    /// vuelve a poner el bus maestro y la interrupción, y comprueba que el
    /// controlador y cada puerto conservan lo que se les programó; si no, vuelve
    /// a tomarlo (traspaso, reinicio, puertos con la memoria de DMA que ya
    /// tenían, `IDENTIFY` para comprobar que es el mismo disco). Ver el
    /// comienzo del archivo. Un error es de todo el controlador: sus puertos
    /// quedan caídos y el detalle completo viaja en el `Fallo`.
    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let comp = self.comp.clone();
        let paso = |que: &str, e: Error| Fallo::nuevo(format!("{}: {}", comp.nombre, que), e);
        let mut notas: Vec<String> = Vec::new();
        // 1. El aparato: bus maestro. La decodificación de memoria es del núcleo.
        comp.bus_maestro.set(false);
        if let Err(f) = comp.encender_bus_maestro() {
            notas.push(format!("{}", f));
        }
        let comando = comp.aparato.config_leer(0x04, 2).unwrap_or(u64::MAX);
        let cap = comp.mmio.leer(reg::CAP);
        let version = comp.mmio.leer(reg::VS);
        if cap == u32::MAX || version == u32::MAX {
            self.marcar_caidos("ABAR no responde al reanudar");
            return Err(paso(
                &format!(
                    "ABAR no responde al reanudar (CAP={:#010x}, VS={:#010x}, COMANDO PCI={:#06x}): el controlador no decodifica memoria o no está",
                    cap, version, comando
                ),
                Error::Hardware,
            ));
        }
        // 2. ¿Conserva lo que se le programó?
        let ghc_actual = comp.mmio.leer(reg::GHC);
        let mut razones: Vec<String> = Vec::new();
        if ghc_actual & ghc::AE == 0 {
            razones.push(format!("GHC.AE apagado (GHC={:#010x})", ghc_actual));
        } else if ghc_actual & ghc::IE == 0 {
            razones.push(format!("GHC.IE apagado (GHC={:#010x})", ghc_actual));
        }
        let en_marcha = cmd::ST | cmd::FRE | cmd::CR | cmd::FR;
        for p in self.puertos.iter().filter(|p| p.motor.is_some() && !p.caido) {
            if let Some(que) = p.configuracion_perdida() {
                razones.push(format!("puerto {}: {}", p.numero, que));
            } else {
                let c = p.rd(preg::CMD);
                if c & en_marcha != en_marcha {
                    razones.push(format!("puerto {}: CMD={:#010x} sin ST, FRE, CR y FR", p.numero, c));
                }
            }
        }
        // 3. La interrupción se pide de nuevo siempre: el aparato pierde su MSI.
        let mut fallos: Vec<String> = Vec::new();
        let retomar = !razones.is_empty() || self.puertos.iter().any(|p| p.caido && p.motor.is_some());
        if retomar {
            if razones.is_empty() {
                razones.push(String::from("había puertos caídos"));
            }
            notas.push(format!("no conserva su configuración: {}", razones.join("; ")));
            match self.retomar_controlador(&mut notas) {
                Ok(f) => fallos = f,
                Err(f) => {
                    self.marcar_caidos(&format!("no se pudo volver a tomar al reanudar: {}", f));
                    return Err(f);
                }
            }
        } else {
            notas.push(String::from("conserva su configuración (GHC y los puertos como se les programó): no se reinicia"));
        }
        comp.renovar_interrupcion(&mut notas);
        if retomar {
            // Las interrupciones del controlador, ya con la nueva.
            comp.mmio.escribir(reg::IS, u32::MAX);
            comp.mmio.modificar(reg::GHC, 0, ghc::IE);
        }
        Ok(Reanudacion { retomado: retomar, notas, fallos })
    }

    /// Los puertos de este controlador quedan caídos, con `motivo` en su registro.
    fn marcar_caidos(&mut self, motivo: &str) {
        for p in &mut self.puertos {
            p.caido = true;
            p.anotar(String::from(motivo));
        }
    }

    /// Los pasos 2, 3 y 5 de `abrir` sobre un controlador ya abierto: traspaso
    /// del firmware, reinicio del controlador y cada puerto otra vez (con la
    /// memoria de DMA que ya tiene fijada).
    /// `Err` es del controlador entero (el reinicio no terminó); los puertos que
    /// no vuelven quedan caídos y vuelven en la lista.
    fn retomar_controlador(&mut self, notas: &mut Vec<String>) -> Result<Vec<String>, Fallo> {
        let comp = self.comp.clone();
        let mmio = comp.mmio;
        let paso = |que: &str, e: Error| Fallo::nuevo(format!("{}: {}", comp.nombre, que), e);
        // Nada del controlador puede hacer DMA mientras se reconfigura: los
        // puertos se detienen y el controlador deja de interrumpir.
        mmio.modificar(reg::GHC, ghc::IE, ghc::AE);
        for p in &self.puertos {
            if p.motor.is_some() && !p.detener(true) {
                notas.push(format!("puerto {}: no quedó en reposo antes del reinicio (CMD={:#010x})", p.numero, p.rd(preg::CMD)));
            }
        }
        // Traspaso del firmware: tras reiniciar el equipo pudo volver a tomarlo.
        let cap2 = mmio.leer(reg::CAP2);
        if cap2 & 1 != 0 {
            mmio.modificar(reg::BOHC, 0, bohc::OOS);
            let entregado = esperar_hasta(Duracion::desde_ms(25), Duracion::desde_ms(1), || mmio.leer(reg::BOHC) & bohc::BOS == 0);
            if !entregado || mmio.leer(reg::BOHC) & bohc::BB != 0 {
                esperar_hasta(Duracion::desde_s(2), Duracion::desde_ms(10), || {
                    let b = mmio.leer(reg::BOHC);
                    b & bohc::BOS == 0 && b & bohc::BB == 0
                });
            }
            let b = mmio.leer(reg::BOHC);
            if b & bohc::BOS != 0 {
                notas.push(format!("el firmware no soltó el controlador (BOHC={:#010x}); se sigue con el reinicio", b));
            } else {
                notas.push(String::from("traspaso del firmware hecho (BOHC.BOS = 0)"));
            }
        }
        mmio.modificar(reg::GHC, 0, ghc::HR);
        let reiniciado = esperar_hasta(Duracion::desde_s(1), Duracion::desde_ms(1), || mmio.leer(reg::GHC) & ghc::HR == 0);
        if !reiniciado {
            return Err(paso(&format!("el reinicio no terminó en 1 s (GHC={:#010x})", mmio.leer(reg::GHC)), Error::Hardware));
        }
        mmio.modificar(reg::GHC, 0, ghc::AE);
        notas.push(String::from("controlador reiniciado (GHC.HR)"));
        let escalonado = mmio.leer(reg::CAP) & cap::SSS != 0;
        let mut fallos: Vec<String> = Vec::new();
        for p in &mut self.puertos {
            if p.motor.is_none() || p.pmp.is_some() {
                // Un puerto que nunca tuvo memoria (no era un disco ATA) no se
                // toca; los de un multiplicador van juntos, abajo.
                continue;
            }
            match Self::reanudar_puerto(p, escalonado) {
                Ok(nota) => notas.push(format!("puerto {}: {}", p.numero, nota)),
                Err(f) => {
                    p.caido = true;
                    p.fallo_completo(format!("{}", f));
                    notas.push(format!("puerto {}: {}", p.numero, f));
                    fallos.push(format!("{}", f));
                }
            }
        }
        multiplicador::reanudar(&mut self.puertos, notas, &mut fallos);
        Ok(fallos)
    }

    /// Un puerto con memoria de DMA propia, otra vez: `COMRESET`, enlace,
    /// lista de comandos y FIS recibidos en lo que ya tenía, arranque e
    /// `IDENTIFY`; comprueba que sigue siendo el mismo disco.
    fn reanudar_puerto(p: &mut PuertoSata, escalonado: bool) -> Result<String, Fallo> {
        let antes = p.id.clone();
        let (lista, fis) = p.direcciones_programadas().ok_or_else(|| Fallo::nuevo(format!("{}: sin memoria de DMA", p.nombre()), Error::EstadoIncorrecto))?;
        p.detener(true);
        if escalonado {
            p.comp.mmio.modificar(p.base() + preg::CMD, 0, cmd::SUD);
        }
        p.wr(preg::SCTL, 1 | SCTL_SIN_AHORRO);
        pausa(Duracion::desde_ms(2));
        p.wr(preg::SCTL, SCTL_SIN_AHORRO);
        let enlace = esperar_hasta(Duracion::desde_s(2), Duracion::desde_ms(5), || p.rd(preg::SSTS) & 0xF == 3);
        if !enlace {
            return Err(Fallo::hardware(format!("{}: sin enlace al reanudar: SSTS={:#010x}", p.nombre(), p.rd(preg::SSTS))));
        }
        let ssts = p.rd(preg::SSTS);
        p.velocidad_enlace = match (ssts >> 4) & 0xF {
            1 => 1500,
            2 => 3000,
            3 => 6000,
            _ => 0,
        };
        p.limpiar_estados();
        let libre = esperar_hasta(Duracion::desde_s(10), Duracion::desde_ms(5), || p.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) == 0);
        if !libre {
            return Err(Fallo::hardware(format!("{}: el aparato no sale de ocupado en 10 s al reanudar: {}", p.nombre(), p.detalle_registros())));
        }
        let firma = p.rd(preg::SIG);
        let esperada = if p.tipo == tipo_disco::ATAPI { FIRMA_ATAPI } else { FIRMA_ATA };
        if firma != esperada {
            return Err(Fallo::hardware(format!("{}: la firma al reanudar es {:#010x} y era {:#010x}", p.nombre(), firma, esperada)));
        }
        p.comp.bus_maestro.set(false);
        p.comp.encender_bus_maestro()?;
        p.wr(preg::CLB, lista as u32);
        p.wr(preg::CLBU, (lista >> 32) as u32);
        p.wr(preg::FB, fis as u32);
        p.wr(preg::FBU, (fis >> 32) as u32);
        p.limpiar_estados();
        p.wr(preg::IE, is::ACTIVOS);
        p.arrancar();
        let corriendo = esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || {
            let c = p.rd(preg::CMD);
            c & cmd::FR != 0 && c & cmd::CR != 0
        });
        if !corriendo {
            return Err(Fallo::hardware(format!("{}: el puerto no arrancó al reanudar (CMD={:#010x})", p.nombre(), p.rd(preg::CMD))));
        }
        if p.tipo == tipo_disco::ATAPI {
            p.identificar_paquete()?;
        } else {
            p.identificar()?;
        }
        let ahora = p.id.clone();
        if let (Some(a), Some(d)) = (&antes, &ahora) {
            if a.modelo != d.modelo || a.serie != d.serie || a.sectores != d.sectores {
                let texto = format!(
                    "{}: el disco de este puerto cambió mientras no se miraba: era «{}» serie «{}» de {} sectores y ahora es «{}» serie «{}» de {} sectores; no se usa",
                    p.nombre(),
                    a.modelo,
                    a.serie,
                    a.sectores,
                    d.modelo,
                    d.serie,
                    d.sectores
                );
                p.id = antes.clone();
                return Err(Fallo::nuevo(texto, Error::Hardware));
            }
        }
        p.caido = false;
        p.reponer_ahorro();
        p.recuperaciones += 1;
        let nota = String::from("vuelto a tomar al reanudar (COMRESET, lista de comandos y FIS recibidos, IDENTIFY igual)");
        p.anotar(nota.clone());
        Ok(nota)
    }

    /// Detiene un puerto y le lanza el `COMRESET`. Devuelve desde cuándo se
    /// cuenta la espera del enlace.
    fn reiniciar_puerto(comp: &Rc<Compartido>, numero: u32, escalonado: bool) -> (PuertoSata, Instante) {
        let mut p = PuertoSata {
            comp: comp.clone(),
            numero,
            tipo: tipo_disco::OTRO,
            motor: None,
            id: None,
            crudo: Vec::new(),
            velocidad_enlace: 0,
            pmp: None,
            atapi: None,
            rareza: rarezas::Modelo::default(),
            ahorro: Ahorro::ComoEstaba,
            ncq: false,
            profundidad: 1,
            caido: false,
            sucio: false,
            comandos: 0,
            errores: 0,
            recuperaciones: 0,
            sectores_leidos: 0,
            sectores_escritos: 0,
            registro: Vec::new(),
        };
        if !p.detener(true) {
            p.anotar(String::from("el puerto no quedó en reposo (CR o FR siguen en 1)"));
        }
        if escalonado {
            comp.mmio.modificar(p.base() + preg::CMD, 0, cmd::SUD);
        }
        p.wr(preg::SCTL, 1 | SCTL_SIN_AHORRO);
        pausa(Duracion::desde_ms(2));
        p.wr(preg::SCTL, SCTL_SIN_AHORRO);
        (p, Instante::ahora())
    }

    /// Espera el enlace de un puerto recién reiniciado y, si hay un disco ATA,
    /// lo deja identificado.
    fn preparar_puerto(mut p: PuertoSata, inicio: Instante) -> Hallazgo {
        // Sin aparato, DET se queda en 0.
        let mut det;
        loop {
            det = p.rd(preg::SSTS) & 0xF;
            if det == 3 {
                break;
            }
            let t = inicio.transcurrido();
            if (det == 0 && t >= Duracion::desde_ms(400)) || t >= Duracion::desde_ms(2000) {
                break;
            }
            pausa(Duracion::desde_ms(5));
        }
        if det == 0 {
            return Hallazgo::Vacio;
        }
        p.tipo = tipo_disco::ATA;
        if det != 3 {
            p.caido = true;
            let t = format!("el aparato se detecta pero el enlace no sube: SSTS={:#010x}", p.rd(preg::SSTS));
            p.fallo_completo(t);
            return Hallazgo::Puerto(p);
        }
        let ssts = p.rd(preg::SSTS);
        p.velocidad_enlace = match (ssts >> 4) & 0xF {
            1 => 1500,
            2 => 3000,
            3 => 6000,
            _ => 0,
        };
        p.limpiar_estados();
        let libre = esperar_hasta(Duracion::desde_s(10), Duracion::desde_ms(5), || p.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) == 0);
        if !libre {
            p.caido = true;
            let t = format!("el aparato no sale de ocupado en 10 s: {}", p.detalle_registros());
            p.fallo_completo(t);
            return Hallazgo::Puerto(p);
        }
        let firma = p.rd(preg::SIG);
        p.tipo = match firma {
            FIRMA_ATA => tipo_disco::ATA,
            FIRMA_ATAPI => tipo_disco::ATAPI,
            FIRMA_MULTIPLICADOR => tipo_disco::MULTIPLICADOR,
            _ => tipo_disco::OTRO,
        };
        if p.tipo == tipo_disco::OTRO {
            p.anotar(format!("firma {:#010x}: no es un disco ATA, solo se lista", firma));
            return Hallazgo::Puerto(p);
        }
        if let Err(f) = Self::dar_memoria_y_arrancar(&mut p) {
            p.caido = true;
            p.fallo_completo(format!("{}", f));
            return Hallazgo::Puerto(p);
        }
        let identificado = match p.tipo {
            tipo_disco::ATAPI => p.identificar_paquete(),
            // Sus aparatos los busca `multiplicador::abrir`.
            tipo_disco::MULTIPLICADOR => Ok(()),
            _ => p.identificar(),
        };
        if let Err(f) = identificado {
            p.caido = true;
            p.fallo_completo(format!("{}", f));
        }
        Hallazgo::Puerto(p)
    }

    /// Reserva la memoria de DMA del puerto, la fija en el dominio del
    /// aparato, enciende el bus maestro y arranca el puerto.
    fn dar_memoria_y_arrancar(p: &mut PuertoSata) -> Result<(), Fallo> {
        let comp = p.comp.clone();
        let nombre = p.nombre();
        let paso = |que: &str, e: Error| Fallo::nuevo(format!("{}: {}", nombre, que), e);
        let memoria = Memoria::contigua(&comp.dominio, BYTES_MOTOR as u64, 0).map_err(|e| paso("MemoriaContigua", e))?;
        let mut direcciones = [0u64; 1];
        let fijacion = comp
            .dominio
            .fijar(&memoria, 0, BYTES_MOTOR as u64, mapeo::LEER | mapeo::ESCRIBIR, nv::interfaz::FIJAR_CONTIGUO, &mut direcciones)
            .map_err(|e| paso("DominioFijar", e))?;
        let bus = direcciones[0];
        if !comp.s64a && bus + BYTES_MOTOR as u64 > 1 << 32 {
            return Err(paso(
                &format!("el controlador no admite 64 bits (CAP.S64A = 0) y la memoria de DMA quedó en {:#x}", bus),
                Error::NoSoportado,
            ));
        }
        let mapa = Mapa::nuevo(&memoria, BYTES_MOTOR).map_err(|e| paso("EspacioMapear(DMA)", e))?;
        p.motor = Some(Rc::new(Motor { mapa, _memoria: memoria, _fijacion: fijacion, bus }));
        comp.encender_bus_maestro()?;
        // Lista de comandos y FIS recibidos.
        let lista = bus + OFS_LISTA as u64;
        let fis = bus + OFS_FIS as u64;
        p.wr(preg::CLB, lista as u32);
        p.wr(preg::CLBU, (lista >> 32) as u32);
        p.wr(preg::FB, fis as u32);
        p.wr(preg::FBU, (fis >> 32) as u32);
        p.limpiar_estados();
        p.wr(preg::IE, is::ACTIVOS);
        p.arrancar();
        let corriendo = esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || {
            let c = p.rd(preg::CMD);
            c & cmd::FR != 0 && c & cmd::CR != 0
        });
        if !corriendo {
            return Err(Fallo::hardware(format!("{}: el puerto no arrancó (CMD={:#010x})", p.nombre(), p.rd(preg::CMD))));
        }
        Ok(())
    }
}
