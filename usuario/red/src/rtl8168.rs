//! Manejador del Ethernet Realtek RTL8168/8111 Gigabit (`10ec:8168`, familia
//! RTL8168/8111: 8168E, F, G, H y EP) en modo usuario.
//!
//! Escrito con la hoja pública del chip y mirando cómo se comportan otros
//! manejadores (sin copiar código, D-011): registros por MMIO (BAR2 en PCIe),
//! anillos de descriptores de 16 bytes por DMA con la IOMMU (cada dirección
//! que el chip usa sale de `DominioFijar`), una interrupción MSI-X, MSI o de
//! línea, el PHY interno por el registro `PHYAR` y el estado del enlace por
//! `PHYstatus`.
//!
//! # Qué hace al arrancar (`Rtl8168::iniciar`)
//! 1. Elige y mapea el BAR de memoria que tiene los registros (el 2; si no,
//!    el primero de memoria con al menos 256 bytes) y lee `TxConfig`.
//! 2. Identifica la versión del chip con `TxConfig` (`identificar`).
//! 3. Detiene la recepción, reinicia el chip y espera a que termine.
//! 4. Lee la dirección MAC de `IDR0..5`.
//! 5. Pide la interrupción (MSI-X, MSI y, si no, de línea) y la vincula al
//!    puerto del servicio.
//! 6. Obtiene el dominio DMA del aparato, reserva memoria contigua para los
//!    dos anillos y los búferes, la mapea y la fija.
//! 7. Enciende el bus maestro, programa los anillos y la configuración de
//!    recepción y envío, y enciende el transmisor y el receptor.
//! 8. Inicia el PHY: lo despierta, anuncia 10/100/1000 con control de flujo
//!    y reinicia la autonegociación.
//! 9. Lee el estado del enlace y habilita las interrupciones.
//!
//! # Dormir, hibernar y reanudar
//! `suspender` deja el chip quieto antes de dormir (interrupciones fuera, los
//! envíos en curso terminados o contados, bus maestro apagado: ningún DMA) y
//! mientras dura no toca ningún registro (`suspendido`). `reanudar` vuelve a
//! encender el bus maestro y comprueba que el chip conserva lo que se le
//! programó (ChipCmd con transmisor y receptor, las direcciones de los dos
//! anillos, la MAC y el modo C+). Si lo conserva, solo pide de nuevo la
//! interrupción (el aparato pierde su MSI al reiniciarse) y habilita los avisos.
//! Si no, lo vuelve a tomar con los mismos pasos de `iniciar` sobre la memoria
//! de DMA que ya tenía fijada: reinicio, MAC, interrupción nueva, anillos
//! armados otra vez (los envíos que estaban en la cola se pierden y se cuentan:
//! una trama en vuelo no se da por enviada), registros de operación y PHY con la
//! autonegociación otra vez; el enlace queda como «sin enlace» hasta que el PHY
//! lo vuelva a ver, y así la pila descarta su dirección y pide otra por DHCP.
//!
//! Arranca igual sin cable: el enlace queda en «sin enlace» y se atiende
//! cuando aparece, por la interrupción de cambio de enlace (`LinkChg`) y por
//! una lectura de `PHYstatus` cada segundo que hace el servicio por si esa
//! interrupción no llega.
//!
//! # Lo que no hace
//! No configura nada que sea propio de una versión del chip más allá de lo
//! anterior: ni ahorro de energía (ASPM, EEE), ni los parches del PHY que
//! Linux carga como firmware, ni las ventanas ERI/OCP de las versiones G y H,
//! ni sumas de comprobación por hardware, ni VLAN, ni tramas grandes, ni
//! Wake-on-LAN. Recibe y envía tramas de hasta 1514 bytes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use nv::interfaz::{FIJAR_CONTIGUO, ModoInterrupcion, mapeo};
use nv::tiempo;
use nv::manija::Interrupcion;
use nv::{Aparato, DominioDma, Fijacion, Memoria, Puerto};

/// Fabricante y dispositivo que maneja.
pub const FABRICANTE: u16 = 0x10ec;
pub const DISPOSITIVO: u16 = 0x8168;

/// Descriptores de recepción y de envío, y tamaño de cada búfer.
pub const ANILLO_RX: usize = 64;
pub const ANILLO_TX: usize = 32;
pub const BUFER: usize = 2048;
/// Lo más largo que se envía: una trama Ethernet sin CRC.
pub const MAX_TRAMA_TX: usize = 1514;

// --- Registros (hoja del RTL8168) -----------------------------------------------------------

/// Dirección MAC, 6 bytes.
const IDR0: usize = 0x00;
/// Multidifusión, 8 bytes.
const MAR0: usize = 0x08;
/// Dirección de bus del anillo de envío (bajo y alto).
const TNPDS_BAJO: usize = 0x20;
const TNPDS_ALTO: usize = 0x24;
/// Orden al chip (8 bits).
const CHIP_CMD: usize = 0x37;
const CMD_REINICIO: u8 = 0x10;
const CMD_RX: u8 = 0x08;
const CMD_TX: u8 = 0x04;
/// Pedir al chip que revise la cola de envío normal.
const TX_POLL: usize = 0x38;
const TX_POLL_NPQ: u8 = 0x40;
/// Máscara y estado de interrupciones (16 bits; el estado se borra escribiendo unos).
const INTR_MASK: usize = 0x3c;
const INTR_STATUS: usize = 0x3e;
const INT_RX_OK: u16 = 0x0001;
const INT_RX_ERR: u16 = 0x0002;
const INT_TX_OK: u16 = 0x0004;
const INT_TX_ERR: u16 = 0x0008;
const INT_RX_OVERFLOW: u16 = 0x0010;
const INT_LINK_CHG: u16 = 0x0020;
const INT_RX_FIFO_OVER: u16 = 0x0040;
const INT_SYS_ERR: u16 = 0x8000;
/// Lo que se habilita.
const INTR_HABILITADAS: u16 =
    INT_RX_OK | INT_RX_ERR | INT_TX_OK | INT_TX_ERR | INT_RX_OVERFLOW | INT_LINK_CHG | INT_RX_FIFO_OVER | INT_SYS_ERR;
/// Configuración de envío (32 bits); de ella sale la versión del chip.
const TX_CONFIG: usize = 0x40;
const TXCFG_VACIO: u32 = 1 << 11;
const TX_DMA_RAFAGA_SIN_LIMITE: u32 = 7 << 8;
const TX_ESPACIO_ENTRE_TRAMAS: u32 = 3 << 24;
/// Configuración de recepción (32 bits).
const RX_CONFIG: usize = 0x44;
const RX_ACEPTA_MIA: u32 = 0x02;
/// Acepta toda multidifusión (la pila de IPv6 filtra por los grupos a los que
/// se unió: el filtro de 64 bits del chip no sirve para NDP y MLD sin
/// reprogramarse con cada grupo).
const RX_ACEPTA_MULTI: u32 = 0x04;
const RX_ACEPTA_DIFUSION: u32 = 0x08;
const RX_DMA_RAFAGA_SIN_LIMITE: u32 = 7 << 8;
const RX_UMBRAL_FIFO_NINGUNO: u32 = 7 << 13;
/// Candado de los registros de configuración (8 bits).
const CFG9346: usize = 0x50;
const CFG9346_ABRIR: u8 = 0xc0;
const CFG9346_CERRAR: u8 = 0x00;
/// Acceso al PHY (32 bits).
const PHYAR: usize = 0x60;
const PHYAR_BANDERA: u32 = 1 << 31;
/// Estado del PHY (8 bits).
const PHY_STATUS: usize = 0x6c;
const PHY_DUPLEX_COMPLETO: u8 = 0x01;
const PHY_ENLACE: u8 = 0x02;
const PHY_10: u8 = 0x04;
const PHY_100: u8 = 0x08;
const PHY_1000: u8 = 0x10;
/// Control de la reserva de energía del PHY (8 bits).
const PMCH: usize = 0x6f;
/// Tamaño máximo de lo que se recibe (16 bits).
const RX_MAX_SIZE: usize = 0xda;
/// Modo C+ (16 bits).
const C_PLUS_CMD: usize = 0xe0;
const CPLUS_DIRECCIONES_64: u16 = 1 << 4;
const CPLUS_ESCRITURA_MULTIPLE: u16 = 1 << 3;
/// Dirección de bus del anillo de recepción (bajo y alto).
const RDSAR_BAJO: usize = 0xe4;
const RDSAR_ALTO: usize = 0xe8;
/// Tamaño máximo de un envío, en unidades de 128 bytes (8 bits).
const MAX_TX_PACKET_SIZE: usize = 0xec;
/// Estado del microcontrolador: vaciado de las colas (8 bits).
const MCU: usize = 0xd3;
const MCU_COLAS_VACIAS: u8 = 0x03;
/// Varios (32 bits): la compuerta que corta la recepción mientras se reinicia.
const MISC: usize = 0xf0;
const MISC_COMPUERTA_RX: u32 = 1 << 19;

// --- Descriptores -------------------------------------------------------------------------

const DESC_PROPIO: u32 = 1 << 31;
const DESC_FIN_ANILLO: u32 = 1 << 30;
const DESC_PRIMERO: u32 = 1 << 29;
const DESC_ULTIMO: u32 = 1 << 28;
/// Resumen de error en una recepción.
const RX_ERROR: u32 = 1 << 21;
const RX_CRC: u32 = 1 << 19;
const RX_MUY_CORTA: u32 = 1 << 20;
const RX_MUY_LARGA: u32 = 1 << 22;
const RX_FIFO_DESBORDADO: u32 = 1 << 23;
const DESC_LARGO: u32 = 0x3fff;
const BYTES_DESC: usize = 16;

// --- MII (registros del PHY) ---------------------------------------------------------------

const MII_BMCR: u8 = 0;
const MII_BMSR: u8 = 1;
const MII_ID1: u8 = 2;
const MII_ID2: u8 = 3;
const MII_ANAR: u8 = 4;
const MII_ANLPAR: u8 = 5;
const MII_GBCR: u8 = 9;
const MII_GBSR: u8 = 10;
const MII_PAGINA: u8 = 0x1f;
const BMCR_APAGADO: u16 = 1 << 11;
const BMCR_AUTONEGOCIAR: u16 = 1 << 12;
const BMCR_REINICIAR_AUTONEGOCIACION: u16 = 1 << 9;
/// 10/100 medio y completo, control de flujo simétrico, selector 802.3.
const ANAR_TODO: u16 = 0x01e1 | 0x0400;
/// 1000 completo y medio.
const GBCR_TODO: u16 = 0x0300;

/// Por qué no se pudo poner una trama en la cola de envío.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorTx {
    /// Mide menos que una cabecera Ethernet o más de `MAX_TRAMA_TX`.
    Medida,
    /// El chip dejó de responder.
    Ausente,
    /// La cola de envío del chip está llena.
    ColaLlena,
    /// El sistema está durmiendo o acaba de despertar y el chip no se ha
    /// vuelto a tomar.
    Suspendido,
}

impl ErrorTx {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorTx::Medida => "la trama mide menos que una cabecera Ethernet o más de 1514 bytes",
            ErrorTx::Ausente => "el chip no responde",
            ErrorTx::ColaLlena => "la cola de envío del chip está llena",
            ErrorTx::Suspendido => "el chip está quieto por una suspensión",
        }
    }
}

/// Cómo está el enlace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoEnlace {
    pub arriba: bool,
    /// Mbit/s (0 si no hay enlace).
    pub velocidad: u16,
    /// 0 no se sabe, 1 medio, 2 completo.
    pub duplex: u8,
}

/// Cómo llegan las interrupciones del chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoIrq {
    MsiX,
    Msi,
    Linea,
}

impl ModoIrq {
    pub fn nombre(&self) -> &'static str {
        match self {
            ModoIrq::MsiX => "MSI-X",
            ModoIrq::Msi => "MSI",
            ModoIrq::Linea => "línea (INTx)",
        }
    }
}

/// Lo que pasó al reanudar el chip.
#[derive(Clone, Debug)]
pub struct Reanudacion {
    /// Hubo que volver a tomarlo (reinicio, anillos y PHY otra vez).
    pub retomado: bool,
    /// Envíos que estaban en la cola y se perdieron al volver a tomarlo.
    pub perdidas: usize,
    /// Lo que se comprobó y lo que se hizo.
    pub notas: Vec<String>,
}

/// Lo que se sabe de la versión del chip.
#[derive(Clone, Copy, Debug)]
pub struct Version {
    /// `TxConfig` tal como se leyó.
    pub tx_config: u32,
    /// Bits de versión de `TxConfig`: `(TxConfig >> 20) & 0xfcf`.
    pub xid: u32,
    /// Nombre comercial, o «desconocida».
    pub nombre: &'static str,
    /// `true` si la versión está en la tabla (ver `identificar`).
    pub conocida: bool,
    /// Versiones G y posteriores: la recepción se corta con una compuerta
    /// (`MISC`) mientras se reinicia y se vacían las colas antes.
    pub con_compuerta: bool,
}

/// Identifica el chip por los bits de versión de `TxConfig`.
///
/// La tabla sale de la hoja pública y de lo que anuncian otros manejadores
/// para estos mismos bits; solo la entrada del RTL8168h/8111h (la de la
/// máquina de César) se espera ver en la práctica. Una versión que no está
/// aquí no detiene el arranque: se sigue con lo común a la familia y la
/// versión desconocida queda dicha en el detalle.
pub fn identificar(tx_config: u32) -> Version {
    let xid = (tx_config >> 20) & 0xfcf;
    let (nombre, conocida, con_compuerta) = match xid & 0x7cf {
        0x541 => ("RTL8168h/8111h", true, true),
        0x540 => ("RTL8168h/8111h (revisión anterior)", true, true),
        0x502 | 0x501 | 0x500 => ("RTL8168ep/8111ep", true, true),
        0x5c8 => ("RTL8411b", true, true),
        0x509 => ("RTL8168gu/8111gu", true, true),
        0x4c1 | 0x4c0 => ("RTL8168g/8111g", true, true),
        0x488 => ("RTL8411", true, false),
        0x481 | 0x480 => ("RTL8168f/8111f", true, false),
        0x2c8 => ("RTL8168evl/8111evl", true, false),
        0x2c1 => ("RTL8168e/8111e", true, false),
        otro => ("desconocida", false, otro >= 0x4c0),
    };
    Version { tx_config, xid, nombre, conocida, con_compuerta }
}

/// Los registros mapeados.
struct Mmio {
    base: usize,
    largo: usize,
    /// Mantiene viva la memoria del BAR.
    _memoria: Memoria,
}

impl Mmio {
    fn comprobar(&self, registro: usize, ancho: usize) {
        assert!(registro + ancho <= self.largo, "rtl8168: registro {:#x} fuera del BAR de {:#x} bytes", registro, self.largo);
    }

    fn l8(&self, r: usize) -> u8 {
        self.comprobar(r, 1);
        // SEGURIDAD: dentro del BAR mapeado, que vive mientras viva `self`.
        unsafe { read_volatile((self.base + r) as *const u8) }
    }

    fn l16(&self, r: usize) -> u16 {
        self.comprobar(r, 2);
        // SEGURIDAD: ver `l8`; registros alineados a su ancho.
        unsafe { read_volatile((self.base + r) as *const u16) }
    }

    fn l32(&self, r: usize) -> u32 {
        self.comprobar(r, 4);
        // SEGURIDAD: ver `l8`.
        unsafe { read_volatile((self.base + r) as *const u32) }
    }

    fn e8(&self, r: usize, v: u8) {
        self.comprobar(r, 1);
        // SEGURIDAD: ver `l8`.
        unsafe { write_volatile((self.base + r) as *mut u8, v) }
    }

    fn e16(&self, r: usize, v: u16) {
        self.comprobar(r, 2);
        // SEGURIDAD: ver `l8`.
        unsafe { write_volatile((self.base + r) as *mut u16, v) }
    }

    fn e32(&self, r: usize, v: u32) {
        self.comprobar(r, 4);
        // SEGURIDAD: ver `l8`.
        unsafe { write_volatile((self.base + r) as *mut u32, v) }
    }
}

impl Drop for Mmio {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y nadie conserva punteros a él.
        let _ = unsafe { nv::memoria::desmapear(self.base, self.largo) };
    }
}

/// La memoria de DMA: un solo bloque contiguo mapeado en el proceso y fijado
/// para el chip.
struct Dma {
    /// Dirección en este proceso.
    base: usize,
    largo: usize,
    /// Dirección de bus (la que usa el chip) del comienzo.
    bus: u64,
    _fijacion: Fijacion,
    _memoria: Memoria,
}

impl Drop for Dma {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y nadie conserva punteros a él;
        // el chip ya está detenido (lo hace `Rtl8168::drop` antes de soltar esto).
        let _ = unsafe { nv::memoria::desmapear(self.base, self.largo) };
    }
}

const DESPL_RX_DESC: usize = 0;
const DESPL_TX_DESC: usize = 1024;
const DESPL_RX_BUFERES: usize = 4096;
const DESPL_TX_BUFERES: usize = DESPL_RX_BUFERES + ANILLO_RX * BUFER;
const LARGO_DMA: usize = DESPL_TX_BUFERES + ANILLO_TX * BUFER;
const _: () = assert!(ANILLO_RX * BYTES_DESC <= DESPL_TX_DESC);
const _: () = assert!(DESPL_TX_DESC + ANILLO_TX * BYTES_DESC <= DESPL_RX_BUFERES);
const _: () = assert!(LARGO_DMA % 4096 == 0);

/// Contadores propios del manejador.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contadores {
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub rx_errores: u32,
    pub rx_crc: u32,
    pub rx_cortas: u32,
    pub rx_largas: u32,
    pub rx_fifo: u32,
    pub rx_fragmentadas: u32,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub tx_llenos: u32,
    pub interrupciones: u64,
    pub cambios_enlace: u32,
    pub errores_sistema: u32,
}

/// El manejador de un RTL8168.
pub struct Rtl8168 {
    mmio: Mmio,
    dma: Dma,
    /// `None` solo mientras `reanudar` pide la interrupción nueva.
    irq: Option<Interrupcion>,
    /// La clave del puerto con que se vincula la interrupción.
    clave_irq: u64,
    /// El chip está quieto por una suspensión: no se toca ningún registro.
    suspendido: bool,
    pub modo_irq: ModoIrq,
    pub version: Version,
    pub mac: [u8; 6],
    pub enlace: EstadoEnlace,
    pub contadores: Contadores,
    /// Lo que se hizo al arrancar, paso por paso.
    pub diario: Vec<String>,
    rx_actual: usize,
    tx_actual: usize,
    tx_sucio: usize,
    /// `true` si el chip dejó de responder (lecturas de todo unos).
    pub ausente: bool,
    /// Se mantienen vivos mientras viva el manejador.
    aparato: Aparato,
    _dominio: DominioDma,
}

/// Espera hasta `limite_us` microsegundos a que `listo()` sea cierto: sondea
/// sin dormir al principio y después duerme un poco entre sondeos.
fn esperar(limite_us: u64, mut listo: impl FnMut() -> bool) -> bool {
    let inicio = tiempo::monotonico();
    loop {
        if listo() {
            return true;
        }
        let pasado = (tiempo::monotonico() - inicio).max(0) as u64 / 1000;
        if pasado >= limite_us {
            return false;
        }
        if pasado < 200 {
            core::hint::spin_loop();
        } else {
            nv::hilo::dormir_ns(100_000);
        }
    }
}

fn pausa_us(us: u64) {
    esperar(us, || false);
}

impl Rtl8168 {
    /// Arranca el chip. Devuelve el manejador o, si algo falla, un texto con
    /// todo lo que se hizo hasta ahí y el error exacto.
    pub fn iniciar(aparato: Aparato, puerto: &Puerto, clave_irq: u64) -> Result<Rtl8168, String> {
        let mut diario: Vec<String> = Vec::new();
        match Self::arrancar(aparato, puerto, clave_irq, &mut diario) {
            Ok(mut r) => {
                r.diario = diario;
                Ok(r)
            }
            Err(e) => {
                let mut texto = String::new();
                for linea in &diario {
                    texto.push_str(linea);
                    texto.push('\n');
                }
                texto.push_str(&e);
                Err(texto)
            }
        }
    }

    fn arrancar(aparato: Aparato, puerto: &Puerto, clave_irq: u64, diario: &mut Vec<String>) -> Result<Rtl8168, String> {
        // 1. Registros.
        let ids = aparato.config_leer(0, 4).map_err(|e| format!("AparatoConfigLeer(ids): {} ({:?})", e.nombre(), e))?;
        let orden = aparato.config_leer(4, 2).map_err(|e| format!("AparatoConfigLeer(orden): {} ({:?})", e.nombre(), e))?;
        let revision = aparato.config_leer(8, 1).map_err(|e| format!("AparatoConfigLeer(revisión): {} ({:?})", e.nombre(), e))?;
        diario.push(format!(
            "PCI: ids {:04x}:{:04x}, revisión {:#04x}, registro de orden {:#06x}",
            ids & 0xffff,
            ids >> 16,
            revision,
            orden
        ));
        let mmio = Self::mapear_registros(&aparato, diario)?;

        // 2. Versión.
        let tx_config = mmio.l32(TX_CONFIG);
        if tx_config == 0xffff_ffff {
            return Err(String::from("TxConfig leyó todo unos: el chip no responde por el BAR (¿fuera del bus o en D3?)"));
        }
        let version = identificar(tx_config);
        diario.push(format!(
            "versión: TxConfig {:#010x} → XID {:#05x}: {}{}",
            tx_config,
            version.xid,
            version.nombre,
            if version.conocida { "" } else { " (no está en la tabla: se sigue con lo común a la familia)" }
        ));

        // 3. Reinicio.
        Self::reiniciar_chip(&mmio, &version, diario)?;

        // 4. MAC.
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = mmio.l8(IDR0 + i);
        }
        diario.push(format!(
            "MAC leída de IDR0..5: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
        ));
        if mac == [0; 6] || mac == [0xff; 6] || mac[0] & 1 != 0 {
            return Err(format!(
                "{}\nla MAC leída no es una dirección de equipo válida ({:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}); no se inventa otra",
                "IDR0..5 no tiene la MAC del chip",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
            ));
        }

        // 5. Interrupción.
        let (irq, modo_irq) = Self::pedir_interrupcion(&aparato, puerto, clave_irq, diario)?;

        // 6. DMA.
        let dominio = aparato.dominio_dma().map_err(|e| format!("AparatoDominioDma: {} ({:?})", e.nombre(), e))?;
        let dma = Self::reservar_dma(&dominio, diario)?;

        let mut r = Rtl8168 {
            mmio,
            dma,
            irq: Some(irq),
            clave_irq,
            suspendido: false,
            modo_irq,
            version,
            mac,
            enlace: EstadoEnlace::default(),
            contadores: Contadores::default(),
            diario: Vec::new(),
            rx_actual: 0,
            tx_actual: 0,
            tx_sucio: 0,
            ausente: false,
            aparato,
            _dominio: dominio,
        };
        r.preparar_anillos();

        // 7. Bus maestro y registros de operación.
        r.aparato.bus_maestro(true).map_err(|e| format!("AparatoBusMaestro(true): {} ({:?})", e.nombre(), e))?;
        diario.push(String::from("bus maestro encendido (después del dominio DMA)"));
        r.programar(diario);

        // 8. PHY.
        r.iniciar_phy(diario);

        // 9. Enlace e interrupciones.
        r.enlace = r.leer_enlace();
        diario.push(format!("enlace al arrancar: {}", r.texto_enlace()));
        r.mmio.e16(INTR_STATUS, 0xffff);
        r.mmio.e16(INTR_MASK, INTR_HABILITADAS);
        diario.push(format!("interrupciones habilitadas: máscara {:#06x}", INTR_HABILITADAS));
        Ok(r)
    }

    fn mapear_registros(aparato: &Aparato, diario: &mut Vec<String>) -> Result<Mmio, String> {
        let mut notas = String::new();
        for n in [2u32, 4, 1, 3, 5, 0] {
            match aparato.bar(n) {
                Ok((Some(memoria), tamano)) if tamano >= 0x100 => {
                    let largo = (tamano as usize).min(4096);
                    let base = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)
                        .map_err(|e| format!("EspacioMapear(BAR{}, {} bytes): {} ({:?})", n, largo, e.nombre(), e))?;
                    diario.push(format!("registros: BAR{} de {} bytes, mapeado en {:#x} ({} bytes)", n, tamano, base, largo));
                    return Ok(Mmio { base, largo, _memoria: memoria });
                }
                Ok((Some(_), tamano)) => notas.push_str(&format!(" BAR{}: memoria de solo {} bytes;", n, tamano)),
                Ok((None, tamano)) => notas.push_str(&format!(" BAR{}: puertos de E/S ({} bytes);", n, tamano)),
                Err(e) => notas.push_str(&format!(" BAR{}: {} ({:?});", n, e.nombre(), e)),
            }
        }
        Err(format!("ningún BAR de memoria con los registros del chip (al menos 256 bytes):{}", notas))
    }

    /// Reinicio de la recepción y del chip. En las versiones G y posteriores
    /// primero se cierra la compuerta de recepción y se vacían las colas.
    fn reiniciar_chip(mmio: &Mmio, version: &Version, diario: &mut Vec<String>) -> Result<(), String> {
        mmio.e16(INTR_MASK, 0);
        if version.con_compuerta {
            mmio.e32(MISC, mmio.l32(MISC) | MISC_COMPUERTA_RX);
            pausa_us(2000);
            let vacias = esperar(10_000, || mmio.l32(TX_CONFIG) & TXCFG_VACIO != 0 && mmio.l8(MCU) & MCU_COLAS_VACIAS == MCU_COLAS_VACIAS);
            diario.push(format!(
                "compuerta de recepción cerrada; colas {} (TxConfig {:#010x}, MCU {:#04x})",
                if vacias { "vacías" } else { "NO vacías tras 10 ms (se reinicia igual)" },
                mmio.l32(TX_CONFIG),
                mmio.l8(MCU)
            ));
        }
        mmio.e8(CHIP_CMD, CMD_REINICIO);
        let terminado = esperar(100_000, || mmio.l8(CHIP_CMD) & CMD_REINICIO == 0);
        if !terminado {
            return Err(format!(
                "el reinicio del chip no terminó en 100 ms: ChipCmd = {:#04x} (el bit de reinicio sigue en 1)",
                mmio.l8(CHIP_CMD)
            ));
        }
        diario.push(format!("chip reiniciado (ChipCmd = {:#04x})", mmio.l8(CHIP_CMD)));
        Ok(())
    }

    fn pedir_interrupcion(
        aparato: &Aparato,
        puerto: &Puerto,
        clave: u64,
        diario: &mut Vec<String>,
    ) -> Result<(Interrupcion, ModoIrq), String> {
        let mut intentos = String::new();
        for (modo, nombre) in [(ModoInterrupcion::MsiX, ModoIrq::MsiX), (ModoInterrupcion::Msi, ModoIrq::Msi), (ModoInterrupcion::Linea, ModoIrq::Linea)] {
            let capacidad = match aparato.capacidad_interrupciones(modo) {
                Ok(c) => c,
                Err(e) => {
                    intentos.push_str(&format!("\n  {}: capacidad: {} ({:?})", nombre.nombre(), e.nombre(), e));
                    continue;
                }
            };
            if capacidad == 0 {
                intentos.push_str(&format!("\n  {}: sin vectores", nombre.nombre()));
                continue;
            }
            let irq = match aparato.interrupcion(modo, 0) {
                Ok(i) => i,
                Err(e) => {
                    intentos.push_str(&format!("\n  {}: AparatoInterrupcion(0): {} ({:?})", nombre.nombre(), e.nombre(), e));
                    continue;
                }
            };
            if let Err(e) = irq.vincular(puerto, clave) {
                intentos.push_str(&format!("\n  {}: InterrupcionVincular: {} ({:?})", nombre.nombre(), e.nombre(), e));
                continue;
            }
            diario.push(format!("interrupción: {} (vector 0 de {}) vinculada al puerto del servicio", nombre.nombre(), capacidad));
            if !intentos.is_empty() {
                diario.push(format!("antes se intentó:{}", intentos));
            }
            return Ok((irq, nombre));
        }
        Err(format!("ningún modo de interrupción sirvió:{}", intentos))
    }

    fn reservar_dma(dominio: &DominioDma, diario: &mut Vec<String>) -> Result<Dma, String> {
        let memoria = Memoria::contigua(dominio, LARGO_DMA as u64, 0)
            .map_err(|e| format!("MemoriaContigua({} bytes): {} ({:?})", LARGO_DMA, e.nombre(), e))?;
        let base = nv::memoria::mapear(&memoria, 0, LARGO_DMA, mapeo::LEER | mapeo::ESCRIBIR)
            .map_err(|e| format!("EspacioMapear(DMA, {} bytes): {} ({:?})", LARGO_DMA, e.nombre(), e))?;
        let mut direcciones = [0u64; 1];
        let fijacion = match dominio.fijar(
            &memoria,
            0,
            LARGO_DMA as u64,
            mapeo::LEER | mapeo::ESCRIBIR,
            FIJAR_CONTIGUO,
            &mut direcciones,
        ) {
            Ok(f) => f,
            Err(e) => {
                // SEGURIDAD: se acaba de mapear y nadie lo usa.
                let _ = unsafe { nv::memoria::desmapear(base, LARGO_DMA) };
                return Err(format!("DominioFijar({} bytes contiguos): {} ({:?})", LARGO_DMA, e.nombre(), e));
            }
        };
        let bus = direcciones[0];
        diario.push(format!(
            "DMA: {} KiB contiguos, en este proceso {:#x}, dirección de bus {:#x} ({} descriptores de recepción, {} de envío, búferes de {} bytes)",
            LARGO_DMA / 1024,
            base,
            bus,
            ANILLO_RX,
            ANILLO_TX,
            BUFER
        ));
        if bus == 0 {
            // Con IOMMU la dirección de bus nunca es 0; sin ella sería la física.
            diario.push(String::from("aviso: la dirección de bus del bloque es 0"));
        }
        Ok(Dma { base, largo: LARGO_DMA, bus, _fijacion: fijacion, _memoria: memoria })
    }

    // --- Dormir y reanudar --------------------------------------------------------------------

    /// Deja el chip quieto antes de dormir: avisos fuera, los envíos que estaban
    /// en la cola terminados (hasta 50 ms) o contados como perdidos, y el bus
    /// maestro apagado, así que no hay DMA. Hasta `reanudar` no se toca ningún
    /// registro. Devuelve lo que hizo, para el diario de la interfaz.
    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.suspendido {
            notas.push(String::from("ya estaba quieto"));
            return notas;
        }
        if self.ausente {
            self.suspendido = true;
            notas.push(String::from("el chip ya no respondía: nada que dejar quieto"));
            return notas;
        }
        self.mmio.e16(INTR_MASK, 0);
        let vaciada = esperar(50_000, || {
            self.reclamar_envios();
            self.tx_actual == self.tx_sucio
        });
        let en_cola = self.tx_actual.wrapping_sub(self.tx_sucio);
        notas.push(if vaciada {
            String::from("avisos fuera; cola de envío vacía")
        } else {
            format!("avisos fuera; {} envíos siguen en la cola tras 50 ms (se pierden si el chip no los conserva)", en_cola)
        });
        self.suspendido = true;
        match self.aparato.bus_maestro(false) {
            Ok(()) => notas.push(String::from("bus maestro apagado: sin DMA mientras duerme")),
            Err(e) => notas.push(format!("AparatoBusMaestro(false) falló: {} ({:?}); el chip puede seguir con DMA", e.nombre(), e)),
        }
        notas
    }

    /// Después de dormir, de restaurar una hibernación o de cancelar una u otra:
    /// vuelve a encender el bus maestro y comprueba que el chip conserva lo que
    /// se le programó; si no, lo vuelve a tomar (ver el comienzo del archivo). Un
    /// `Err` trae el texto completo de lo que falló: quien llama suelta el
    /// manejador y vuelve a pedir el aparato.
    pub fn reanudar(&mut self, puerto: &Puerto) -> Result<Reanudacion, String> {
        let mut notas: Vec<String> = Vec::new();
        self.suspendido = false;
        if self.ausente {
            return Err(String::from("el chip ya no respondía antes de dormir"));
        }
        self.aparato.bus_maestro(true).map_err(|e| format!("AparatoBusMaestro(true) al reanudar: {} ({:?})", e.nombre(), e))?;
        let tx_config = self.mmio.l32(TX_CONFIG);
        if tx_config == 0xffff_ffff {
            self.ausente = true;
            return Err(String::from(
                "TxConfig leyó todo unos al reanudar: el chip no responde por el BAR (¿sin decodificación de memoria, en D3 o fuera del bus?)",
            ));
        }
        // ¿Conserva lo que se le programó?
        let rx = self.dma.bus + DESPL_RX_DESC as u64;
        let tx = self.dma.bus + DESPL_TX_DESC as u64;
        let m = &self.mmio;
        let rx_leido = (u64::from(m.l32(RDSAR_ALTO)) << 32) | u64::from(m.l32(RDSAR_BAJO));
        let tx_leido = (u64::from(m.l32(TNPDS_ALTO)) << 32) | u64::from(m.l32(TNPDS_BAJO));
        let mut razones: Vec<String> = Vec::new();
        if m.l8(CHIP_CMD) & (CMD_TX | CMD_RX) != (CMD_TX | CMD_RX) {
            razones.push(format!("ChipCmd {:#04x} sin transmisor y receptor", m.l8(CHIP_CMD)));
        }
        if rx_leido != rx || tx_leido != tx {
            razones.push(format!("anillos en {:#x}/{:#x} (eran {:#x}/{:#x})", rx_leido, tx_leido, rx, tx));
        }
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = m.l8(IDR0 + i);
        }
        if mac != self.mac {
            razones.push(format!(
                "MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} (era {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], self.mac[0], self.mac[1], self.mac[2], self.mac[3], self.mac[4], self.mac[5]
            ));
        }
        if m.l16(C_PLUS_CMD) & CPLUS_ESCRITURA_MULTIPLE == 0 {
            razones.push(format!("C+ {:#06x} sin escritura múltiple", m.l16(C_PLUS_CMD)));
        }
        let xid = (tx_config >> 20) & 0xfcf;
        if xid != self.version.xid {
            razones.push(format!("XID {:#05x} (era {:#05x})", xid, self.version.xid));
        }
        let retomado = !razones.is_empty();
        let mut perdidas = 0usize;
        if !retomado {
            notas.push(String::from("conserva su configuración (ChipCmd, anillos, MAC y C+ como se le programaron): no se reinicia"));
            self.pedir_interrupcion_nueva(puerto, &mut notas)?;
        } else {
            notas.push(format!("no conserva su configuración: {}", razones.join("; ")));
            perdidas = self.tx_actual.wrapping_sub(self.tx_sucio);
            if perdidas > 0 {
                notas.push(format!("{} envíos que estaban en la cola no se dan por enviados: se pierden", perdidas));
            }
            let version = self.version;
            Self::reiniciar_chip(&self.mmio, &version, &mut notas)?;
            if mac != self.mac {
                // La MAC es la que se leyó al arrancar; si el chip la perdió se le devuelve.
                let m = &self.mmio;
                m.e8(CFG9346, CFG9346_ABRIR);
                m.e32(IDR0, u32::from_le_bytes([self.mac[0], self.mac[1], self.mac[2], self.mac[3]]));
                m.e32(IDR0 + 4, u32::from(self.mac[4]) | (u32::from(self.mac[5]) << 8));
                m.e8(CFG9346, CFG9346_CERRAR);
                notas.push(String::from("MAC devuelta a IDR0..5"));
            }
            self.pedir_interrupcion_nueva(puerto, &mut notas)?;
            self.preparar_anillos();
            self.programar(&mut notas);
            self.iniciar_phy(&mut notas);
            // Hasta que el PHY vuelva a ver el enlace, cuenta como sin enlace:
            // la pila descarta su dirección y pide otra (DHCP).
            self.enlace = EstadoEnlace::default();
            notas.push(String::from("anillos armados otra vez, PHY con la autonegociación pedida; enlace «sin enlace» hasta que vuelva"));
            self.contadores.cambios_enlace += 1;
        }
        self.mmio.e16(INTR_STATUS, 0xffff);
        self.mmio.e16(INTR_MASK, INTR_HABILITADAS);
        notas.push(format!("interrupciones habilitadas: máscara {:#06x}", INTR_HABILITADAS));
        Ok(Reanudacion { retomado, perdidas, notas })
    }

    /// Suelta la interrupción que tenía (el aparato perdió su MSI) y pide otra.
    fn pedir_interrupcion_nueva(&mut self, puerto: &Puerto, notas: &mut Vec<String>) -> Result<(), String> {
        self.irq = None;
        let (irq, modo) = Self::pedir_interrupcion(&self.aparato, puerto, self.clave_irq, notas)?;
        self.irq = Some(irq);
        self.modo_irq = modo;
        Ok(())
    }

    // --- Descriptores -----------------------------------------------------------------------

    fn desc(&self, despl: usize, i: usize) -> usize {
        self.dma.base + despl + i * BYTES_DESC
    }

    fn leer_opts1(&self, despl: usize, i: usize) -> u32 {
        // SEGURIDAD: dentro del bloque DMA mapeado, alineado a 16.
        unsafe { read_volatile(self.desc(despl, i) as *const u32) }
    }

    fn escribir_desc(&self, despl: usize, i: usize, opts1: u32, direccion_bus: u64) {
        let d = self.desc(despl, i);
        // SEGURIDAD: dentro del bloque DMA mapeado, alineado a 16. Primero
        // todo menos `opts1`, después una barrera y por último `opts1` (que
        // trae el bit de dueño): el chip nunca ve un descriptor a medias.
        unsafe {
            write_volatile((d + 4) as *mut u32, 0);
            write_volatile((d + 8) as *mut u32, direccion_bus as u32);
            write_volatile((d + 12) as *mut u32, (direccion_bus >> 32) as u32);
        }
        fence(Ordering::SeqCst);
        // SEGURIDAD: ver arriba.
        unsafe { write_volatile(d as *mut u32, opts1) };
        fence(Ordering::SeqCst);
    }

    fn bus_rx_bufer(&self, i: usize) -> u64 {
        self.dma.bus + (DESPL_RX_BUFERES + i * BUFER) as u64
    }

    fn bus_tx_bufer(&self, i: usize) -> u64 {
        self.dma.bus + (DESPL_TX_BUFERES + i * BUFER) as u64
    }

    fn armar_rx(&self, i: usize) {
        let fin = if i == ANILLO_RX - 1 { DESC_FIN_ANILLO } else { 0 };
        self.escribir_desc(DESPL_RX_DESC, i, DESC_PROPIO | fin | BUFER as u32, self.bus_rx_bufer(i));
    }

    fn preparar_anillos(&mut self) {
        for i in 0..ANILLO_RX {
            self.armar_rx(i);
        }
        for i in 0..ANILLO_TX {
            let fin = if i == ANILLO_TX - 1 { DESC_FIN_ANILLO } else { 0 };
            // Sin dueño: el chip no envía nada hasta que se le entregue.
            self.escribir_desc(DESPL_TX_DESC, i, fin, self.bus_tx_bufer(i));
        }
        self.rx_actual = 0;
        self.tx_actual = 0;
        self.tx_sucio = 0;
    }

    // --- Registros de operación ---------------------------------------------------------------

    fn programar(&mut self, diario: &mut Vec<String>) {
        let m = &self.mmio;
        m.e8(CFG9346, CFG9346_ABRIR);
        // Modo C+: escritura múltiple y, si algún búfer queda arriba de 4 GiB,
        // direcciones de 64 bits.
        let arriba_de_4g = self.dma.bus.saturating_add(LARGO_DMA as u64) > (1u64 << 32);
        let mut c_plus = m.l16(C_PLUS_CMD) | CPLUS_ESCRITURA_MULTIPLE;
        if arriba_de_4g {
            c_plus |= CPLUS_DIRECCIONES_64;
        }
        m.e16(C_PLUS_CMD, c_plus);
        m.e16(RX_MAX_SIZE, (BUFER - 1) as u16);
        m.e8(MAX_TX_PACKET_SIZE, 0x3f);
        // Los anillos: primero la parte alta, como piden las hojas de datos.
        let rx = self.dma.bus + DESPL_RX_DESC as u64;
        let tx = self.dma.bus + DESPL_TX_DESC as u64;
        m.e32(RDSAR_ALTO, (rx >> 32) as u32);
        m.e32(RDSAR_BAJO, rx as u32);
        m.e32(TNPDS_ALTO, (tx >> 32) as u32);
        m.e32(TNPDS_BAJO, tx as u32);
        // Transmisor y receptor antes de TxConfig y RxConfig.
        m.e8(CHIP_CMD, CMD_TX | CMD_RX);
        m.e32(TX_CONFIG, TX_DMA_RAFAGA_SIN_LIMITE | TX_ESPACIO_ENTRE_TRAMAS);
        m.e32(
            RX_CONFIG,
            RX_UMBRAL_FIFO_NINGUNO | RX_DMA_RAFAGA_SIN_LIMITE | RX_ACEPTA_MULTI | RX_ACEPTA_DIFUSION | RX_ACEPTA_MIA,
        );
        // Toda la multidifusión pasa el filtro del chip (IPv6 la necesita para
        // NDP y MLD); el filtro de 64 bits queda abierto.
        m.e32(MAR0, 0xffff_ffff);
        m.e32(MAR0 + 4, 0xffff_ffff);
        if self.version.con_compuerta {
            // Se abre la compuerta de recepción que cerró el reinicio.
            m.e32(MISC, m.l32(MISC) & !MISC_COMPUERTA_RX);
        }
        m.e8(CFG9346, CFG9346_CERRAR);
        diario.push(format!(
            "programado: anillo de recepción en el bus {:#x}, de envío en {:#x}; C+ {:#06x}{}; RxMaxSize {}; RxConfig {:#010x}; TxConfig {:#010x}; ChipCmd {:#04x}",
            rx,
            tx,
            m.l16(C_PLUS_CMD),
            if arriba_de_4g { " (direcciones de 64 bits)" } else { "" },
            m.l16(RX_MAX_SIZE),
            m.l32(RX_CONFIG),
            m.l32(TX_CONFIG),
            m.l8(CHIP_CMD)
        ));
    }

    // --- PHY ----------------------------------------------------------------------------------

    /// Lee un registro MII del PHY interno.
    pub fn phy_leer(&self, registro: u8) -> Option<u16> {
        self.mmio.e32(PHYAR, u32::from(registro & 0x1f) << 16);
        let mut valor = 0u16;
        let listo = esperar(2_000, || {
            let v = self.mmio.l32(PHYAR);
            valor = v as u16;
            v & PHYAR_BANDERA != 0
        });
        if listo { Some(valor) } else { None }
    }

    /// Escribe un registro MII del PHY interno; `false` si el chip no terminó.
    pub fn phy_escribir(&self, registro: u8, valor: u16) -> bool {
        self.mmio.e32(PHYAR, PHYAR_BANDERA | (u32::from(registro & 0x1f) << 16) | u32::from(valor));
        esperar(2_000, || self.mmio.l32(PHYAR) & PHYAR_BANDERA == 0)
    }

    fn iniciar_phy(&mut self, diario: &mut Vec<String>) {
        // La reserva de energía del PHY no lo apaga al dormir (versiones G y
        // posteriores).
        if self.version.con_compuerta {
            self.mmio.e8(PMCH, self.mmio.l8(PMCH) | 0xc0);
        }
        let mut fallos = 0;
        let mut ordenes: [(u8, u16, &str); 5] = [
            (MII_PAGINA, 0x0000, "página 0"),
            (MII_ANAR, ANAR_TODO, "anuncio 10/100 con control de flujo"),
            (MII_GBCR, GBCR_TODO, "anuncio 1000"),
            (MII_BMCR, 0, "autonegociación"),
            (MII_BMCR, 0, "reinicio de la autonegociación"),
        ];
        // El BMCR se lee antes para respetar lo que el PHY ya tenga y quitar
        // el apagado.
        let bmcr = self.phy_leer(MII_BMCR);
        let base = bmcr.unwrap_or(0) & !BMCR_APAGADO;
        ordenes[3].1 = base | BMCR_AUTONEGOCIAR;
        ordenes[4].1 = base | BMCR_AUTONEGOCIAR | BMCR_REINICIAR_AUTONEGOCIACION;
        diario.push(match bmcr {
            Some(v) => format!("PHY: BMCR antes = {:#06x}", v),
            None => String::from("PHY: BMCR no se pudo leer (PHYAR no terminó en 2 ms)"),
        });
        for (reg, valor, que) in ordenes {
            if !self.phy_escribir(reg, valor) {
                fallos += 1;
                diario.push(format!("PHY: escribir {} (registro {}, {:#06x}) no terminó en 2 ms", que, reg, valor));
            }
        }
        let id1 = self.phy_leer(MII_ID1);
        let id2 = self.phy_leer(MII_ID2);
        diario.push(format!(
            "PHY: identificador {:?}:{:?}; autonegociación pedida{}",
            id1.map(|v| format!("{:#06x}", v)),
            id2.map(|v| format!("{:#06x}", v)),
            if fallos == 0 { "" } else { " (con fallos)" }
        ));
    }

    // --- Enlace -------------------------------------------------------------------------------

    /// El estado del enlace según `PHYstatus`.
    pub fn leer_enlace(&self) -> EstadoEnlace {
        let s = self.mmio.l8(PHY_STATUS);
        if s == 0xff || s & PHY_ENLACE == 0 {
            return EstadoEnlace::default();
        }
        let velocidad = if s & PHY_1000 != 0 {
            1000
        } else if s & PHY_100 != 0 {
            100
        } else if s & PHY_10 != 0 {
            10
        } else {
            0
        };
        EstadoEnlace { arriba: true, velocidad, duplex: if s & PHY_DUPLEX_COMPLETO != 0 { 2 } else { 1 } }
    }

    pub fn texto_enlace(&self) -> String {
        texto_enlace(&self.enlace)
    }

    /// Vuelve a leer el enlace. Devuelve el nuevo estado si cambió.
    pub fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        let nuevo = self.leer_enlace();
        if nuevo == self.enlace {
            return None;
        }
        self.enlace = nuevo;
        self.contadores.cambios_enlace += 1;
        Some(nuevo)
    }

    // --- Interrupciones, recepción y envío -------------------------------------------------------

    /// Atiende una interrupción: lee y borra el estado, recoge las tramas
    /// recibidas, libera los envíos terminados y vuelve a habilitar la
    /// interrupción. Devuelve las tramas y si cambió el enlace.
    pub fn atender_interrupcion(&mut self) -> (Vec<Vec<u8>>, Option<EstadoEnlace>) {
        self.contadores.interrupciones += 1;
        if self.suspendido {
            // Sin registros mientras duerme; se confirma para no dejarla cerrada.
            if let Some(i) = &self.irq {
                let _ = i.confirmar();
            }
            return (Vec::new(), None);
        }
        let estado = self.mmio.l16(INTR_STATUS);
        let mut tramas = Vec::new();
        let mut enlace = None;
        if estado == 0xffff {
            // El chip no responde: salió del bus.
            self.ausente = true;
        } else {
            if estado != 0 {
                self.mmio.e16(INTR_STATUS, estado);
            }
            if estado & INT_SYS_ERR != 0 {
                self.contadores.errores_sistema += 1;
            }
            tramas = self.recoger_tramas();
            self.reclamar_envios();
            if estado & INT_LINK_CHG != 0 {
                enlace = self.revisar_enlace();
            }
        }
        // Lo que es por nivel queda cerrado hasta confirmar.
        if let Some(i) = &self.irq {
            let _ = i.confirmar();
        }
        (tramas, enlace)
    }

    /// Recoge las tramas recibidas y rearma sus descriptores.
    pub fn recoger_tramas(&mut self) -> Vec<Vec<u8>> {
        let mut tramas = Vec::new();
        for _ in 0..ANILLO_RX {
            let i = self.rx_actual % ANILLO_RX;
            let opts1 = self.leer_opts1(DESPL_RX_DESC, i);
            if opts1 & DESC_PROPIO != 0 {
                break;
            }
            fence(Ordering::SeqCst);
            let largo = (opts1 & DESC_LARGO) as usize;
            if opts1 & (DESC_PRIMERO | DESC_ULTIMO) != (DESC_PRIMERO | DESC_ULTIMO) {
                self.contadores.rx_fragmentadas += 1;
            } else if opts1 & RX_ERROR != 0 {
                self.contadores.rx_errores += 1;
                if opts1 & RX_CRC != 0 {
                    self.contadores.rx_crc += 1;
                }
                if opts1 & RX_MUY_CORTA != 0 {
                    self.contadores.rx_cortas += 1;
                }
                if opts1 & RX_MUY_LARGA != 0 {
                    self.contadores.rx_largas += 1;
                }
                if opts1 & RX_FIFO_DESBORDADO != 0 {
                    self.contadores.rx_fifo += 1;
                }
            } else if largo < 4 + 14 || largo - 4 > BUFER {
                self.contadores.rx_cortas += 1;
            } else {
                let util = largo - 4; // sin el CRC
                let mut trama = alloc::vec![0u8; util];
                let origen = self.dma.base + DESPL_RX_BUFERES + i * BUFER;
                // SEGURIDAD: el búfer `i` está dentro del bloque DMA mapeado y
                // `util` ≤ BUFER; el chip ya lo entregó (el descriptor no tiene
                // el bit de dueño) y no lo toca hasta que se rearme.
                unsafe { core::ptr::copy_nonoverlapping(origen as *const u8, trama.as_mut_ptr(), util) };
                self.contadores.rx_tramas += 1;
                self.contadores.rx_bytes += util as u64;
                tramas.push(trama);
            }
            self.armar_rx(i);
            self.rx_actual = self.rx_actual.wrapping_add(1);
        }
        tramas
    }

    /// Cuenta como terminados los envíos que el chip ya soltó.
    pub fn reclamar_envios(&mut self) {
        while self.tx_sucio != self.tx_actual {
            let i = self.tx_sucio % ANILLO_TX;
            if self.leer_opts1(DESPL_TX_DESC, i) & DESC_PROPIO != 0 {
                break;
            }
            self.tx_sucio = self.tx_sucio.wrapping_add(1);
        }
    }

    /// Pone una trama Ethernet (sin CRC) en la cola de envío. `Err` con el
    /// motivo si no cabe o si la cola está llena.
    pub fn enviar(&mut self, trama: &[u8]) -> Result<(), ErrorTx> {
        if trama.len() < 14 || trama.len() > MAX_TRAMA_TX {
            return Err(ErrorTx::Medida);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        self.reclamar_envios();
        if self.tx_actual.wrapping_sub(self.tx_sucio) >= ANILLO_TX {
            self.contadores.tx_llenos += 1;
            return Err(ErrorTx::ColaLlena);
        }
        let i = self.tx_actual % ANILLO_TX;
        let largo = trama.len().max(60);
        let destino = self.dma.base + DESPL_TX_BUFERES + i * BUFER;
        // SEGURIDAD: el búfer `i` está dentro del bloque DMA mapeado, mide
        // `BUFER` ≥ `largo`, y el chip no lo lee mientras el descriptor no
        // tenga el bit de dueño (se reclamó arriba).
        unsafe {
            core::ptr::copy_nonoverlapping(trama.as_ptr(), destino as *mut u8, trama.len());
            if largo > trama.len() {
                core::ptr::write_bytes((destino + trama.len()) as *mut u8, 0, largo - trama.len());
            }
        }
        let fin = if i == ANILLO_TX - 1 { DESC_FIN_ANILLO } else { 0 };
        self.escribir_desc(DESPL_TX_DESC, i, DESC_PROPIO | fin | DESC_PRIMERO | DESC_ULTIMO | largo as u32, self.bus_tx_bufer(i));
        self.tx_actual = self.tx_actual.wrapping_add(1);
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += trama.len() as u64;
        self.mmio.e8(TX_POLL, TX_POLL_NPQ);
        Ok(())
    }

    /// El aparato (para vigilar su señal de retiro).
    pub fn aparato(&self) -> &Aparato {
        &self.aparato
    }

    // --- Detalle ----------------------------------------------------------------------------------

    /// Todo lo que se sabe del chip, para el detalle de la interfaz.
    pub fn describir(&self) -> String {
        let m = &self.mmio;
        let mut t = String::new();
        t.push_str(&format!(
            "chip: {} (XID {:#05x}, TxConfig {:#010x}{})\n",
            self.version.nombre,
            self.version.xid,
            self.version.tx_config,
            if self.version.conocida { "" } else { ", versión fuera de la tabla" }
        ));
        t.push_str(&format!("MAC: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n", self.mac[0], self.mac[1], self.mac[2], self.mac[3], self.mac[4], self.mac[5]));
        t.push_str(&format!("interrupción: {}\n", self.modo_irq.nombre()));
        t.push_str(&format!("enlace: {}\n", self.texto_enlace()));
        if self.ausente {
            t.push_str("el chip dejó de responder (lecturas de todo unos)\n");
            return t;
        }
        if self.suspendido {
            t.push_str("el chip está quieto por una suspensión: no se leen sus registros\n");
            return t;
        }
        t.push_str(&format!(
            "registros: ChipCmd {:#04x}, IntrMask {:#06x}, IntrStatus {:#06x}, TxConfig {:#010x}, RxConfig {:#010x}, PHYstatus {:#04x}, C+ {:#06x}, MISC {:#010x}\n",
            m.l8(CHIP_CMD),
            m.l16(INTR_MASK),
            m.l16(INTR_STATUS),
            m.l32(TX_CONFIG),
            m.l32(RX_CONFIG),
            m.l8(PHY_STATUS),
            m.l16(C_PLUS_CMD),
            m.l32(MISC)
        ));
        let mii = |n: u8| match self.phy_leer(n) {
            Some(v) => format!("{:#06x}", v),
            None => String::from("sin respuesta"),
        };
        t.push_str(&format!(
            "PHY: BMCR {}, BMSR {}, ANAR {}, ANLPAR {}, GBCR {}, GBSR {}, id {}:{}\n",
            mii(MII_BMCR),
            mii(MII_BMSR),
            mii(MII_ANAR),
            mii(MII_ANLPAR),
            mii(MII_GBCR),
            mii(MII_GBSR),
            mii(MII_ID1),
            mii(MII_ID2)
        ));
        t.push_str(&format!(
            "anillos: recepción {} descriptores (actual {}), envío {} descriptores (en curso {}, sucios {}), bus {:#x}\n",
            ANILLO_RX,
            self.rx_actual % ANILLO_RX,
            ANILLO_TX,
            self.tx_actual.wrapping_sub(self.tx_sucio),
            self.tx_sucio % ANILLO_TX,
            self.dma.bus
        ));
        let c = &self.contadores;
        t.push_str(&format!(
            "contadores: recibidas {} ({} bytes), enviadas {} ({} bytes), interrupciones {}, cambios de enlace {}\n",
            c.rx_tramas, c.rx_bytes, c.tx_tramas, c.tx_bytes, c.interrupciones, c.cambios_enlace
        ));
        t.push_str(&format!(
            "errores: recepción {} (CRC {}, cortas {}, largas {}, FIFO {}, fragmentadas {}), cola de envío llena {}, de sistema {}\n",
            c.rx_errores, c.rx_crc, c.rx_cortas, c.rx_largas, c.rx_fifo, c.rx_fragmentadas, c.tx_llenos, c.errores_sistema
        ));
        t
    }
}

/// Un estado de enlace en una frase.
pub fn texto_enlace(e: &EstadoEnlace) -> String {
    if !e.arriba {
        return String::from("sin enlace");
    }
    format!(
        "con enlace a {} Mbit/s, {}",
        e.velocidad,
        match e.duplex {
            2 => "dúplex completo",
            1 => "dúplex medio",
            _ => "dúplex desconocido",
        }
    )
}

impl Drop for Rtl8168 {
    fn drop(&mut self) {
        // Primero el chip deja de usar la memoria: interrupciones fuera,
        // recepción y envío apagados, reinicio y bus maestro apagado. Después
        // se sueltan la fijación y el mapeo (en el orden de los campos).
        if !self.ausente {
            self.mmio.e16(INTR_MASK, 0);
            self.mmio.e8(CHIP_CMD, CMD_REINICIO);
            esperar(100_000, || self.mmio.l8(CHIP_CMD) & CMD_REINICIO == 0);
        }
        let _ = self.aparato.bus_maestro(false);
    }
}
