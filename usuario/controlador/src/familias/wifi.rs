//! Controladores de Wi-Fi, por PCIe, USB o SDIO. Los usa el servicio `wifi`.
//!
//! Aparte de `red` porque además de tramas buscan redes, se asocian y manejan
//! claves. Hay dos repartos del trabajo (`Reparto`):
//!
//! - **`Equipo`**: el servicio arma y entiende las tramas 802.11 (autenticación,
//!   asociación, acción) y lleva el estado de la conexión; el controlador
//!   configura el chip y mueve tramas. Realtek, ath9k, Ralink, MediaTek, y también
//!   iwlwifi y ath10k/11k/12k, cuyo firmware hace por su cuenta parte del trabajo:
//!   eso se anuncia en `descarga` y el servicio deja de hacerlo.
//! - **`Firmware`** (FullMAC, Broadcom): el servicio dice a qué red conectarse y el
//!   firmware hace la asociación. Las tramas de datos cruzan como Ethernet.
//!
//! **Lo mínimo de uno de `Equipo`**: `capacidades`, `mac`, `encender`, `apagar`,
//! `poner_interfaz`, `quitar_interfaz`, `poner_contexto`, `quitar_contexto`,
//! `ligar_contexto`, `configurar_enlace`, `estacion`, `quitar_estacion`,
//! `transmitir` y `atender`. Sin `buscar` propio, el servicio busca cambiando de
//! canal; sin `poner_clave`, cifra él; sin `agregacion`, no se agrega.
//!
//! **Lo mínimo de uno de `Firmware`**: `capacidades`, `mac`, `encender`, `apagar`,
//! `poner_interfaz`, `quitar_interfaz`, `buscar`, `conectar`, `desconectar`,
//! `poner_clave`, `transmitir` y `atender`.
//!
//! Orden con que el servicio llama en una conexión de `Equipo`: `poner_contexto`,
//! `ligar_contexto`, `configurar_enlace` (con el BSSID, sin asociar), `estacion`
//! (`Nueva`), `proteger`, autenticación por `transmitir`, `estacion`
//! (`Autenticada`), asociación, `estacion` (`Asociada`, ya con lo que el punto
//! sabe hacer), `configurar_enlace` (asociado, con su AID), `poner_clave` y
//! `estacion` (`Autorizada`). Al desconectar, al revés.
//!
//! Un solo hilo lo llama. Ninguna función espera al aire: lo que tarda contesta
//! con un `Evento`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Wifi;

impl Familia for Wifi {
    const NOMBRE: &'static str = "wifi";
    type Controlador = Box<dyn ControladorWifi>;
}

/// Una dirección MAC.
pub type Mac = [u8; 6];

/// Enlaces que puede tener una conexión de varios (802.11be numera de 0 a 14).
pub const MAX_ENLACES: usize = 15;

// --- El aire: bandas, canales y tasas --------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Banda {
    #[default]
    G2,
    G5,
    G6,
}

impl Banda {
    pub const TODAS: [Banda; 3] = [Banda::G2, Banda::G5, Banda::G6];

    /// La de una frecuencia central en MHz.
    pub fn de_mhz(mhz: u16) -> Option<Banda> {
        match mhz {
            2412..=2484 => Some(Banda::G2),
            5000..=5895 => Some(Banda::G5),
            5925..=7125 => Some(Banda::G6),
            _ => None,
        }
    }

    pub fn texto(self) -> &'static str {
        match self {
            Banda::G2 => "2.4 GHz",
            Banda::G5 => "5 GHz",
            Banda::G6 => "6 GHz",
        }
    }
}

/// El número de canal de 20 MHz de una frecuencia central en MHz.
pub fn numero_de(mhz: u16) -> Option<u8> {
    let n = match mhz {
        2484 => 14,
        2412..=2472 if (mhz - 2407) % 5 == 0 => (mhz - 2407) / 5,
        5005..=5895 if mhz % 5 == 0 => (mhz - 5000) / 5,
        5935 => 2,
        5955..=7115 if (mhz - 5950) % 5 == 0 => (mhz - 5950) / 5,
        _ => return None,
    };
    u8::try_from(n).ok()
}

/// La frecuencia central en MHz de un número de canal.
pub fn mhz_de(banda: Banda, numero: u8) -> Option<u16> {
    let n = u16::from(numero);
    match (banda, numero) {
        (Banda::G2, 14) => Some(2484),
        (Banda::G2, 1..=13) => Some(2407 + 5 * n),
        (Banda::G5, 1..=179) => Some(5000 + 5 * n),
        (Banda::G6, 2) => Some(5935),
        (Banda::G6, 1..=233) => Some(5950 + 5 * n),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ancho {
    /// 20 MHz sin HT (802.11a/b/g).
    #[default]
    M20SinHt,
    M20,
    M40,
    M80,
    /// Dos trozos de 80 MHz separados.
    M80Mas80,
    M160,
    M320,
}

impl Ancho {
    pub fn mhz(self) -> u16 {
        match self {
            Ancho::M20SinHt | Ancho::M20 => 20,
            Ancho::M40 => 40,
            Ancho::M80 => 80,
            Ancho::M80Mas80 | Ancho::M160 => 160,
            Ancho::M320 => 320,
        }
    }
}

/// Un canal con su ancho: por dónde se transmite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Canal {
    pub banda: Banda,
    /// Centro del canal primario de 20 MHz.
    pub primario: u16,
    pub ancho: Ancho,
    /// Centro de todo el ancho (el del primer trozo en `M80Mas80`).
    pub centro: u16,
    /// Centro del segundo trozo en `M80Mas80`; 0 si no.
    pub centro2: u16,
    /// Subcanales de 20 MHz que no se usan, un bit por cada uno desde el más bajo
    /// (802.11be).
    pub perforado: u16,
}

impl Canal {
    /// Uno de 20 MHz.
    pub fn de_20(mhz: u16) -> Option<Canal> {
        let banda = Banda::de_mhz(mhz)?;
        Some(Canal { banda, primario: mhz, ancho: Ancho::M20, centro: mhz, centro2: 0, perforado: 0 })
    }

    pub fn numero(&self) -> u8 {
        numero_de(self.primario).unwrap_or(0)
    }

    /// Los bordes de lo que ocupa, en MHz (sin el segundo trozo de `M80Mas80`).
    pub fn bordes(&self) -> (u16, u16) {
        let medio = if self.ancho == Ancho::M80Mas80 { 40 } else { self.ancho.mhz() / 2 };
        (self.centro.saturating_sub(medio), self.centro.saturating_add(medio))
    }

    /// Los centros de sus canales de 20 MHz, sin los perforados.
    pub fn de_20_mhz(&self) -> Vec<u16> {
        let mut lista = Vec::new();
        let (bajo, alto) = self.bordes();
        let mut c = bajo.saturating_add(10);
        let mut bit = 0u32;
        while c < alto {
            if u32::from(self.perforado) & (1 << bit.min(15)) == 0 {
                lista.push(c);
            }
            c = c.saturating_add(20);
            bit += 1;
        }
        if self.ancho == Ancho::M80Mas80 && self.centro2 >= 40 {
            lista.extend([self.centro2 - 30, self.centro2 - 10, self.centro2 + 10, self.centro2 + 30]);
        }
        lista
    }

    /// En 40 MHz o más, si el secundario de 20 está por encima del primario.
    pub fn secundario_arriba(&self) -> bool {
        let (bajo, _) = self.bordes();
        // Dentro de cada pareja de 40 MHz, el primario es el de abajo.
        self.ancho.mhz() >= 40 && self.primario.saturating_sub(bajo) % 40 < 20
    }

    pub fn texto(&self) -> String {
        alloc::format!("canal {} de {} ({} MHz, ancho {} MHz)", self.numero(), self.banda.texto(), self.primario, self.ancho.mhz())
    }
}

/// Un canal de 20 MHz que el chip sabe usar, con lo que su memoria o su firmware
/// digan de él. El servicio le suma la regla del país.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanalChip {
    pub mhz: u16,
    /// Lo más que transmite el chip, en dBm.
    pub potencia_max: i8,
    /// Bits de `limite`.
    pub limites: u16,
}

/// Lo que no se puede hacer en un canal (`CanalChip::limites`, `CanalPermitido::limites`).
pub mod limite {
    pub const APAGADO: u16 = 1 << 0;
    /// No se puede transmitir primero: ni sondas ni punto de acceso, solo contestar
    /// a una red que ya está ahí.
    pub const SOLO_ESCUCHAR: u16 = 1 << 1;
    /// Hay que comprobar que no haya radares.
    pub const RADAR: u16 = 1 << 2;
    pub const SIN_40_ARRIBA: u16 = 1 << 3;
    pub const SIN_40_ABAJO: u16 = 1 << 4;
    pub const SIN_80: u16 = 1 << 5;
    pub const SIN_160: u16 = 1 << 6;
    pub const SIN_320: u16 = 1 << 7;
    pub const SOLO_INTERIORES: u16 = 1 << 8;
    pub const SIN_HE: u16 = 1 << 9;
    pub const SIN_EHT: u16 = 1 << 10;
}

/// Un canal como queda tras la regla del país; se le da al controlador con
/// `fijar_region`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanalPermitido {
    pub mhz: u16,
    /// dBm (EIRP).
    pub potencia_max: i8,
    pub limites: u16,
}

/// La regla que rige: el país (`*b"00"` si no se sabe) y sus canales.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub pais: [u8; 2],
    /// 0 ninguna, 1 FCC, 2 ETSI, 3 Japón: qué radares se buscan.
    pub radar: u8,
    pub canales: Vec<CanalPermitido>,
}

/// Con qué modulación va una trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tasa {
    /// 802.11b (10, 20, 55 y 110) y a/g (60 a 540), en unidades de 100 kbit/s.
    Legado { x100k: u16, preambulo_corto: bool },
    /// MCS de 0 a 31 (los flujos van en el MCS).
    Ht { mcs: u8, ancho: Ancho, gi_corto: bool },
    Vht { mcs: u8, flujos: u8, ancho: Ancho, gi_corto: bool },
    /// `gi`: 0 = 0.8 µs, 1 = 1.6 µs, 2 = 3.2 µs.
    He { mcs: u8, flujos: u8, ancho: Ancho, gi: u8, dcm: bool },
    Eht { mcs: u8, flujos: u8, ancho: Ancho, gi: u8 },
}

impl Default for Tasa {
    fn default() -> Tasa {
        Tasa::Legado { x100k: 10, preambulo_corto: false }
    }
}

impl Tasa {
    /// Bits por símbolo y subportadora de cada MCS de VHT, HE y EHT, por 12 (para
    /// que la fracción del código sea entera). Los 14 y 15 de EHT son los de BPSK
    /// con DCM.
    const BITS_X12: [u32; 16] = [6, 12, 18, 24, 36, 48, 54, 60, 72, 80, 90, 100, 108, 120, 3, 3];

    /// Cuánto rinde, en unidades de 100 kbit/s; 0 si la combinación no existe.
    pub fn x100k(&self) -> u32 {
        // Subportadoras de datos por ancho: OFDM de HT y VHT, y la de HE y EHT.
        let datos = |ancho: Ancho, he: bool| -> u64 {
            match (ancho, he) {
                (Ancho::M20 | Ancho::M20SinHt, false) => 52,
                (Ancho::M40, false) => 108,
                (Ancho::M80, false) => 234,
                (_, false) => 468,
                (Ancho::M20 | Ancho::M20SinHt, true) => 234,
                (Ancho::M40, true) => 468,
                (Ancho::M80, true) => 980,
                (Ancho::M80Mas80 | Ancho::M160, true) => 1960,
                (Ancho::M320, true) => 3920,
            }
        };
        // `simbolo` en décimas de µs.
        let rinde = |mcs: u8, flujos: u8, portadoras: u64, simbolo: u64| -> u32 {
            let bits = u64::from(Self::BITS_X12.get(usize::from(mcs)).copied().unwrap_or(0));
            (bits * portadoras * u64::from(flujos) * 100 / 12 / simbolo) as u32
        };
        let corto = |gi: bool| if gi { 36 } else { 40 };
        let largo = |gi: u8| [136u64, 144, 160][usize::from(gi.min(2))];
        match *self {
            Tasa::Legado { x100k, .. } => u32::from(x100k),
            Tasa::Ht { mcs, .. } if mcs > 31 => 0,
            Tasa::Ht { mcs, ancho, gi_corto } => rinde(mcs % 8, mcs / 8 + 1, datos(ancho, false), corto(gi_corto)),
            Tasa::Vht { mcs, flujos, ancho, gi_corto } => rinde(mcs, flujos, datos(ancho, false), corto(gi_corto)),
            Tasa::He { mcs, flujos, ancho, gi, dcm } => rinde(mcs, flujos, datos(ancho, true), largo(gi)) / if dcm { 2 } else { 1 },
            // El 14 además repite todo en las dos mitades del ancho.
            Tasa::Eht { mcs, flujos, ancho, gi } => rinde(mcs, flujos, datos(ancho, true), largo(gi)) / if mcs == 14 { 2 } else { 1 },
        }
    }

    pub fn mbps(&self) -> u32 {
        self.x100k() / 10
    }

    pub fn texto(&self) -> String {
        let t = self.x100k();
        let v = alloc::format!("{}.{} Mbit/s", t / 10, t % 10);
        match *self {
            Tasa::Legado { .. } => v,
            Tasa::Ht { mcs, ancho, .. } => alloc::format!("{} (HT MCS {}, {} MHz)", v, mcs, ancho.mhz()),
            Tasa::Vht { mcs, flujos, ancho, .. } => alloc::format!("{} (VHT MCS {}, {} flujos, {} MHz)", v, mcs, flujos, ancho.mhz()),
            Tasa::He { mcs, flujos, ancho, .. } => alloc::format!("{} (HE MCS {}, {} flujos, {} MHz)", v, mcs, flujos, ancho.mhz()),
            Tasa::Eht { mcs, flujos, ancho, .. } => alloc::format!("{} (EHT MCS {}, {} flujos, {} MHz)", v, mcs, flujos, ancho.mhz()),
        }
    }
}

/// Las tasas legadas en el orden de los bits de todo mapa de tasas de aquí
/// (unidades de 100 kbit/s): bits 0 a 3 las de 802.11b, 4 a 11 las OFDM.
pub const TASAS_LEGADAS: [u16; 12] = [10, 20, 55, 110, 60, 90, 120, 180, 240, 360, 480, 540];

// --- Capacidades -------------------------------------------------------------------------------

/// Quién lleva la parte alta del MAC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reparto {
    #[default]
    Equipo,
    Firmware,
}

/// Lo que el chip o su firmware hacen solos y el servicio deja de hacer
/// (`Capacidades::descarga`).
pub mod descarga {
    /// `buscar` recorre los canales por su cuenta.
    pub const BUSQUEDA: u64 = 1 << 0;
    /// Elige la tasa de cada trama; si no, el servicio la manda en `Envio::tasas`.
    pub const TASA: u64 = 1 << 1;
    /// Entrega en orden las tramas de una agregación y contesta los `BlockAckReq`.
    pub const REORDENA: u64 = 1 << 2;
    /// Negocia solo los `BlockAck`, de envío y de recepción: el servicio ni manda
    /// ni contesta los `ADDBA`.
    pub const NEGOCIA_BA: u64 = 1 << 3;
    /// Junta A-MSDU al enviar.
    pub const AMSDU_TX: u64 = 1 << 4;
    /// Lleva el ahorro de energía con el punto: el servicio solo dice si se quiere
    /// (`ahorro`), sin mandar tramas nulas ni `PS-Poll`.
    pub const AHORRO: u64 = 1 << 5;
    /// Manda las balizas solo, con el TIM que le dé `fijar_tim`.
    pub const BALIZA: u64 = 1 << 6;
    /// Vigila que lleguen balizas y avisa con `Evento::SinBalizas`.
    pub const VIGILA_BALIZAS: u64 = 1 << 7;
    /// Hace el saludo de 4 vías con la PMK de `Conectar::pmk` y renueva el de grupo.
    pub const CUATRO_VIAS: u64 = 1 << 8;
    /// Hace SAE con la contraseña de `Conectar::contrasena`.
    pub const SAE: u64 = 1 << 9;
    /// Se cambia solo de punto de acceso dentro de la misma red.
    pub const ITINERANCIA: u64 = 1 << 10;
    /// Recibe tramas Ethernet en `transmitir` y las convierte.
    pub const ETHERNET_TX: u64 = 1 << 11;
    /// Entrega las de datos como Ethernet.
    pub const ETHERNET_RX: u64 = 1 << 12;
    /// Numera las tramas; si no, lo hace el servicio.
    pub const NUMERA: u64 = 1 << 13;
    /// Comprueba el número de paquete contra repeticiones.
    pub const REPETIDAS: u64 = 1 << 14;
    /// Busca radares y avisa con `Evento::Radar`.
    pub const RADAR: u64 = 1 << 15;
    /// Contesta por el equipo al renovarse la clave de grupo mientras duerme.
    pub const GRUPO_DORMIDO: u64 = 1 << 16;
    /// Descarta las repetidas por reintento.
    pub const DUPLICADAS: u64 = 1 << 17;
    /// Conserva los TWT: `twt` basta, sin mandar las tramas de acción.
    pub const TWT: u64 = 1 << 18;
}

/// Lo que el chip sabe hacer, por si el servicio lo pide (`Capacidades::sabe`).
pub mod sabe {
    pub const PUNTO_ACCESO: u64 = 1 << 0;
    pub const MONITOR: u64 = 1 << 1;
    /// Inyecta tramas cualesquiera en monitor.
    pub const INYECTAR: u64 = 1 << 2;
    /// `proteger` y `Envio::fuera_de_canal`.
    pub const FUERA_DE_CANAL: u64 = 1 << 3;
    /// Conexiones de varios enlaces (802.11be).
    pub const MULTIENLACE: u64 = 1 << 4;
    /// U-APSD como estación.
    pub const UAPSD: u64 = 1 << 5;
    pub const TWT: u64 = 1 << 6;
    /// Tramas de gestión protegidas (802.11w).
    pub const GESTION_PROTEGIDA: u64 = 1 << 7;
    /// Protege también las balizas.
    pub const BALIZA_PROTEGIDA: u64 = 1 << 8;
    /// Cambia de canal con la red en marcha (CSA).
    pub const CAMBIO_CANAL: u64 = 1 << 9;
    /// En `Reparto::Firmware`: el servicio hace SAE cuando llega
    /// `Evento::PideAutenticar`.
    pub const SAE_EXTERNA: u64 = 1 << 10;
    /// Entrega la medida de lo ocupado que está cada canal (`ocupacion`).
    pub const OCUPACION: u64 = 1 << 11;
    pub const DESPERTAR: u64 = 1 << 12;
    /// Los datos admiten A-MSDU dentro de A-MPDU al recibir.
    pub const AMSDU_EN_AMPDU: u64 = 1 << 13;
    /// En `Reparto::Firmware`: OWE y SAE los admite el firmware en la asociación.
    pub const OWE: u64 = 1 << 14;
    /// En `Reparto::Firmware`: el servicio autentica con FT (las tramas van por
    /// `transmitir`) y `conectar` reasocia con los elementos del cambio rápido.
    pub const AUTENTICA_FT: u64 = 1 << 15;
}

/// Las capacidades de una banda, en los bytes con que van en sus elementos: el
/// servicio las recorta y las anuncia.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapacidadesBanda {
    pub banda: Banda,
    pub canales: Vec<CanalChip>,
    /// Bits en el orden de `TASAS_LEGADAS`.
    pub tasas: u16,
    /// El cuerpo del elemento `HT Capabilities` (26 bytes).
    pub ht: Option<[u8; 26]>,
    /// El del `VHT Capabilities` (12 bytes).
    pub vht: Option<[u8; 12]>,
    /// El del `HE Capabilities`, tras la extensión: MAC (6), PHY (11), los mapas de
    /// MCS y los umbrales de PPE.
    pub he: Option<Vec<u8>>,
    /// Los dos bytes del `HE 6 GHz Band Capabilities`.
    pub he_6ghz: Option<u16>,
    /// El del `EHT Capabilities`: MAC (2), PHY (9), MCS y PPE.
    pub eht: Option<Vec<u8>>,
}

/// Cuántas interfaces de cada modo admite a la vez, en cuántos canales.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Combinacion {
    pub estaciones: u8,
    pub puntos: u8,
    pub total: u8,
    pub canales: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capacidades {
    pub reparto: Reparto,
    /// Bits de `descarga` y de `sabe`.
    pub descarga: u64,
    pub sabe: u64,
    pub bandas: Vec<CapacidadesBanda>,
    /// Los cifrados que hace el chip; los demás los hace el servicio.
    pub cifrados: Vec<Cifrado>,
    pub combinaciones: Vec<Combinacion>,
    /// Antenas, un bit por cada una.
    pub antenas_tx: u8,
    pub antenas_rx: u8,
    /// Redes por nombre que admite una sola búsqueda y bytes extra de sus sondas.
    pub nombres_por_busqueda: u8,
    pub extra_busqueda: u16,
    /// Bytes que hay que dejar libres antes de cada trama en `Envio::datos`; el
    /// controlador recibe la trama con ese hueco delante. Suele ser 0.
    pub hueco: u16,
    /// Tramas de una agregación que recibe y que manda como mucho (0: 64).
    pub ventana_rx: u16,
    pub ventana_tx: u16,
    /// Tasas distintas por trama que admite `Envio::tasas` (0 si `descarga::TASA`).
    pub intentos_tasa: u8,
    pub mtu_maximo: u16,
    /// Estaciones como punto de acceso.
    pub max_estaciones: u16,
    /// Enlaces a la vez de una conexión de varios (0 o 1: uno solo).
    pub enlaces: u8,
    /// Capacidades EML y MLD del elemento `Multi-Link`, si `sabe::MULTIENLACE`.
    pub eml: u16,
    pub mld: u16,
    /// La región que trae grabada el chip, si trae.
    pub pais: Option<[u8; 2]>,
    /// El chip lleva su propia regla y no se le puede ampliar.
    pub region_propia: bool,
    /// El canal más ancho en que sabe buscar radares.
    pub radar_ancho_max: Option<Ancho>,
}

// --- Interfaces, enlaces y estaciones ----------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modo {
    #[default]
    Estacion,
    PuntoAcceso,
    Monitor,
}

/// Una interfaz virtual del chip; la numera el servicio desde 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interfaz {
    pub id: u8,
    pub modo: Modo,
    /// La propia: con varios enlaces, la del MLD.
    pub mac: Mac,
    pub multienlace: bool,
}

/// Una categoría de acceso de WMM, de menor a mayor prioridad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Acceso {
    Fondo = 0,
    #[default]
    Normal = 1,
    Video = 2,
    Voz = 3,
}

impl Acceso {
    pub const TODOS: [Acceso; 4] = [Acceso::Fondo, Acceso::Normal, Acceso::Video, Acceso::Voz];

    /// La de una prioridad de 802.1D (0 a 7).
    pub fn de_tid(tid: u8) -> Acceso {
        match tid & 7 {
            1 | 2 => Acceso::Fondo,
            0 | 3 => Acceso::Normal,
            4 | 5 => Acceso::Video,
            _ => Acceso::Voz,
        }
    }
}

/// Los parámetros EDCA de una categoría.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edca {
    pub aifsn: u8,
    /// CWmin y CWmax ya elevados (2^n - 1).
    pub cw_min: u16,
    pub cw_max: u16,
    /// En unidades de 32 µs.
    pub txop: u16,
    pub admision: bool,
    pub uapsd: bool,
}

impl Edca {
    /// Los que usa una estación mientras el punto no diga otros, por `Acceso`.
    pub const POR_OMISION: [Edca; 4] = [
        Edca { aifsn: 7, cw_min: 15, cw_max: 1023, txop: 0, admision: false, uapsd: false },
        Edca { aifsn: 3, cw_min: 15, cw_max: 1023, txop: 0, admision: false, uapsd: false },
        Edca { aifsn: 2, cw_min: 7, cw_max: 15, txop: 94, admision: false, uapsd: false },
        Edca { aifsn: 2, cw_min: 3, cw_max: 7, txop: 47, admision: false, uapsd: false },
    ];
}

/// Qué cambió en `configurar_enlace`.
pub mod cambio {
    pub const BSSID: u32 = 1 << 0;
    pub const ASOCIADO: u32 = 1 << 1;
    pub const TASAS: u32 = 1 << 2;
    pub const ERP: u32 = 1 << 3;
    pub const EDCA: u32 = 1 << 4;
    pub const HT: u32 = 1 << 5;
    pub const BALIZA: u32 = 1 << 6;
    pub const HE: u32 = 1 << 7;
    pub const EHT: u32 = 1 << 8;
    pub const POTENCIA: u32 = 1 << 9;
    pub const SSID: u32 = 1 << 10;
    pub const TODO: u32 = u32::MAX;
}

/// Cómo opera un enlace de una interfaz (el único, si no hay varios).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enlace {
    /// Su número; 0 si no hay varios.
    pub id: u8,
    /// La dirección propia en este enlace (la de la interfaz si no hay varios).
    pub mac: Mac,
    /// La del punto; como punto de acceso, la propia.
    pub bssid: Mac,
    pub ssid: Vec<u8>,
    pub ssid_oculto: bool,
    pub asociado: bool,
    /// Sin los dos bits altos; 0 si no se asoció.
    pub aid: u16,
    /// Entre balizas, en unidades de 1024 µs, y cada cuántas va el DTIM.
    pub intervalo: u16,
    pub dtim: u8,
    /// La marca de tiempo de la última baliza y cuándo le toca el DTIM (en balizas).
    pub tsf_baliza: u64,
    pub dtim_en: u8,
    /// Tasas obligatorias de la red, bits de `TASAS_LEGADAS`.
    pub tasas_basicas: u16,
    pub preambulo_corto: bool,
    pub ranura_corta: bool,
    /// Hay estaciones 802.11b: proteger las tramas OFDM (ERP).
    pub proteger_erp: bool,
    /// El campo `HT Operation Mode` (protección HT).
    pub modo_ht: u16,
    pub wmm: bool,
    pub edca: [Edca; 4],
    /// El color de la red en HE (0 apagado) y la duración del `TXOP` para RTS.
    pub color: u8,
    pub rts_he: u16,
    /// El cuerpo de `HE Operation` y de `EHT Operation`, si los hay.
    pub operacion_he: Vec<u8>,
    pub operacion_eht: Vec<u8>,
    /// Índice y total de la red dentro de un conjunto de varios BSSID; 0 si no.
    pub bssid_indice: u8,
    pub bssid_total: u8,
    pub bssid_transmisor: Mac,
    /// Límite de potencia, en dBm.
    pub potencia: i8,
}

impl Default for Enlace {
    fn default() -> Enlace {
        Enlace {
            id: 0,
            mac: [0; 6],
            bssid: [0; 6],
            ssid: Vec::new(),
            ssid_oculto: false,
            asociado: false,
            aid: 0,
            intervalo: 100,
            dtim: 1,
            tsf_baliza: 0,
            dtim_en: 0,
            tasas_basicas: 0,
            preambulo_corto: false,
            ranura_corta: true,
            proteger_erp: false,
            modo_ht: 0,
            wmm: false,
            edca: Edca::POR_OMISION,
            color: 0,
            rts_he: 0,
            operacion_he: Vec::new(),
            operacion_eht: Vec::new(),
            bssid_indice: 0,
            bssid_total: 0,
            bssid_transmisor: [0; 6],
            potencia: 20,
        }
    }
}

/// Hasta dónde llegó una estación; se sube y se baja de a uno.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum EstadoEstacion {
    #[default]
    Nueva,
    Autenticada,
    Asociada,
    /// Tiene sus claves: pasan sus datos.
    Autorizada,
}

/// Lo que sabe hacer una estación en un enlace, ya cruzado con lo del chip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnlaceEstacion {
    pub enlace: u8,
    /// Su dirección en este enlace.
    pub mac: Mac,
    pub ancho: Ancho,
    /// Flujos que recibe.
    pub flujos: u8,
    /// Bits de `TASAS_LEGADAS`.
    pub tasas: u16,
    pub ht: Option<[u8; 26]>,
    pub vht: Option<[u8; 12]>,
    pub he: Option<Vec<u8>>,
    pub he_6ghz: Option<u16>,
    pub eht: Option<Vec<u8>>,
}

/// Otra estación: el punto de acceso al que se está unido, o un cliente del propio.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Estacion {
    /// La numera el servicio, desde 0 y sin repetir entre interfaces.
    pub id: u16,
    pub interfaz: u8,
    /// Con varios enlaces, la del MLD.
    pub mac: Mac,
    pub multienlace: bool,
    pub aid: u16,
    pub wmm: bool,
    /// Protege sus tramas de gestión.
    pub gestion_protegida: bool,
    /// Categorías con U-APSD (bit 0 voz, 1 video, 2 fondo, 3 normal, como en el
    /// aire) y tramas por periodo de servicio (0 = todas).
    pub uapsd: u8,
    pub por_servicio: u8,
    /// Balizas que puede dormir.
    pub escucha: u16,
    pub enlaces: Vec<EnlaceEstacion>,
}

// --- Claves --------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cifrado {
    Wep40,
    Wep104,
    Tkip,
    Ccmp128,
    Ccmp256,
    Gcmp128,
    Gcmp256,
    /// Los de integridad de la gestión de grupo.
    BipCmac128,
    BipCmac256,
    BipGmac128,
    BipGmac256,
}

impl Cifrado {
    /// Su selector (`00-0f-ac:n`) en los elementos.
    pub fn selector(self) -> u32 {
        let n = match self {
            Cifrado::Wep40 => 1,
            Cifrado::Tkip => 2,
            Cifrado::Ccmp128 => 4,
            Cifrado::Wep104 => 5,
            Cifrado::BipCmac128 => 6,
            Cifrado::Gcmp128 => 8,
            Cifrado::Gcmp256 => 9,
            Cifrado::Ccmp256 => 10,
            Cifrado::BipGmac128 => 11,
            Cifrado::BipGmac256 => 12,
            Cifrado::BipCmac256 => 13,
        };
        0x000f_ac00 | n
    }

    pub fn de_selector(selector: u32) -> Option<Cifrado> {
        [
            Cifrado::Wep40,
            Cifrado::Wep104,
            Cifrado::Tkip,
            Cifrado::Ccmp128,
            Cifrado::Ccmp256,
            Cifrado::Gcmp128,
            Cifrado::Gcmp256,
            Cifrado::BipCmac128,
            Cifrado::BipCmac256,
            Cifrado::BipGmac128,
            Cifrado::BipGmac256,
        ]
        .into_iter()
        .find(|c| c.selector() == selector)
    }

    /// Bytes de su clave (en TKIP, la clave y las dos de Michael).
    pub fn largo_clave(self) -> usize {
        match self {
            Cifrado::Wep40 => 5,
            Cifrado::Wep104 => 13,
            Cifrado::Tkip | Cifrado::Ccmp256 | Cifrado::Gcmp256 | Cifrado::BipCmac256 | Cifrado::BipGmac256 => 32,
            _ => 16,
        }
    }

    /// Bytes que agrega antes de los datos y después de ellos (sin el MIC de TKIP).
    pub fn agregados(self) -> (usize, usize) {
        match self {
            Cifrado::Wep40 | Cifrado::Wep104 => (4, 4),
            Cifrado::Tkip => (8, 4),
            Cifrado::Ccmp128 => (8, 8),
            Cifrado::Ccmp256 | Cifrado::Gcmp128 | Cifrado::Gcmp256 => (8, 16),
            // El elemento MMIC entero.
            Cifrado::BipCmac128 => (0, 18),
            _ => (0, 26),
        }
    }

    pub fn es_de_integridad(self) -> bool {
        matches!(self, Cifrado::BipCmac128 | Cifrado::BipCmac256 | Cifrado::BipGmac128 | Cifrado::BipGmac256)
    }
}

/// Una clave por instalar. En TKIP, `clave` son la temporal (16), la de Michael del
/// autenticador (8) y la del suplicante (8), en ese orden.
#[derive(Clone, PartialEq, Eq)]
pub struct Clave {
    pub interfaz: u8,
    /// `Some` si es de una sola estación; `None` si es de grupo.
    pub estacion: Option<u16>,
    /// Con varios enlaces, las de grupo son de uno.
    pub enlace: u8,
    pub cifrado: Cifrado,
    /// De 0 a 3; las de gestión, 4 y 5; las de baliza, 6 y 7.
    pub indice: u8,
    pub clave: Vec<u8>,
    /// El último número de paquete visto con ella.
    pub rsc: u64,
    /// Con ella se envía (en WEP y como punto de acceso, la de grupo en uso).
    pub para_enviar: bool,
}

impl core::fmt::Debug for Clave {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Clave({:?} índice {}, interfaz {}, estación {:?}, enlace {})", self.cifrado, self.indice, self.interfaz, self.estacion, self.enlace)
    }
}

impl Drop for Clave {
    fn drop(&mut self) {
        self.clave.fill(0);
        // Que el compilador no quite el borrado.
        core::hint::black_box(&self.clave);
    }
}

/// Quién escribe la cabecera del cifrado (IV o número de paquete) al enviar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CabeceraClave {
    /// La mete el chip: el servicio manda la trama sin ella.
    #[default]
    Chip,
    /// El servicio deja el hueco en su lugar, en ceros, y el chip lo llena.
    Hueco,
    /// La escribe el servicio, que lleva la cuenta.
    Equipo,
}

/// Qué hace el chip con una clave que aceptó.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsoClave {
    pub cabecera: CabeceraClave,
    /// El servicio agrega al final, en ceros, el lugar del ICV o del MIC.
    pub hueco_final: bool,
    /// En TKIP, el MIC de Michael lo pone el servicio.
    pub michael_equipo: bool,
    /// Con esta clave el servicio cifra las tramas de gestión: el chip no sabe.
    /// Exige `CabeceraClave::Equipo`, para que las dos partes no repitan números.
    pub gestion_equipo: bool,
}

// --- Tramas ----------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Formato {
    /// Cabecera 802.11 completa, sin FCS.
    #[default]
    Dot11,
    /// Ethernet: destino, origen, tipo y datos.
    Ethernet,
}

/// Una tasa y cuántas veces intentarla.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Intento {
    pub tasa: Tasa,
    pub veces: u8,
    /// Con RTS/CTS, o solo CTS a sí mismo, delante.
    pub rts: bool,
    pub cts: bool,
}

/// Una trama por enviar. El controlador copia los datos y vuelve enseguida.
#[derive(Clone, Copy, Debug)]
pub struct Envio<'a> {
    /// Con `Capacidades::hueco` bytes libres delante.
    pub datos: &'a [u8],
    pub formato: Formato,
    pub interfaz: u8,
    /// Por cuál enlace; `None` deja elegir al chip (varios enlaces): la trama lleva
    /// las direcciones de los MLD y él las cambia por las del enlace.
    pub enlace: Option<u8>,
    /// A quién; `None` si es de grupo o de alguien que no es una estación puesta.
    pub estacion: Option<u16>,
    pub acceso: Acceso,
    /// El de una trama con QoS.
    pub tid: Option<u8>,
    /// Con cuál clave de las instaladas la cifra el chip: su índice y si es la de
    /// la estación. `None`: va en claro o ya cifrada.
    pub clave: Option<(u8, bool)>,
    /// Puede ir en una agregación (hay un `BlockAck` en marcha para su TID).
    pub agregable: bool,
    /// Vacío: la elige el chip (`descarga::TASA`), o la más baja si es de gestión.
    pub tasas: &'a [Intento],
    pub sin_acuse: bool,
    /// Tras el DTIM (la de grupo de un punto de acceso con estaciones dormidas).
    pub tras_dtim: bool,
    /// Le contesta a una estación dormida: sale aunque su cola esté detenida, y
    /// si es la última de su periodo.
    pub a_dormida: bool,
    pub fin_de_servicio: bool,
    /// Sale por esta frecuencia (MHz) aunque no sea la del enlace.
    pub fuera_de_canal: Option<u16>,
    /// Distinta de 0: al terminar se avisa con `Enviada`.
    pub marca: u32,
}

impl<'a> Envio<'a> {
    pub fn nuevo(datos: &'a [u8], formato: Formato, interfaz: u8) -> Envio<'a> {
        Envio {
            datos,
            formato,
            interfaz,
            enlace: Some(0),
            estacion: None,
            acceso: Acceso::Normal,
            tid: None,
            clave: None,
            agregable: false,
            tasas: &[],
            sin_acuse: false,
            tras_dtim: false,
            a_dormida: false,
            fin_de_servicio: false,
            fuera_de_canal: None,
            marca: 0,
        }
    }
}

/// Por qué no se pudo poner una trama en la cola.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorTx {
    Medida,
    Ausente,
    /// La cola de esa categoría está llena: se avisa con `Novedades::hay_lugar`.
    ColaLlena,
    Suspendido,
    NoSoportado,
    /// La estación, la clave o la interfaz no están puestas.
    Desconocida,
}

impl ErrorTx {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorTx::Medida => "la trama no tiene una medida que el chip admita",
            ErrorTx::Ausente => "el chip no responde",
            ErrorTx::ColaLlena => "la cola de envío del chip está llena",
            ErrorTx::Suspendido => "el chip está quieto por una suspensión",
            ErrorTx::NoSoportado => "el chip no sabe enviarla como se le pidió",
            ErrorTx::Desconocida => "la interfaz, la estación o la clave no están en el chip",
        }
    }
}

/// Bits de `Trama::marcas`.
pub mod recibida {
    /// El chip la descifró y comprobó su MIC.
    pub const DESCIFRADA: u32 = 1 << 0;
    /// Le quitó la cabecera del cifrado; el número va en `Trama::pn` si se sabe.
    pub const SIN_CABECERA: u32 = 1 << 1;
    /// Le quitó el ICV o el MIC del final.
    pub const SIN_FINAL: u32 = 1 << 2;
    /// El MIC de Michael (TKIP) está mal.
    pub const MICHAEL_MAL: u32 = 1 << 3;
    /// Comprobó y quitó el MIC de Michael.
    pub const MICHAEL_BIEN: u32 = 1 << 4;
    /// Llegó mal (monitor): se entrega igual.
    pub const FCS_MAL: u32 = 1 << 5;
    /// Ya va en orden: no pasa por el reordenamiento.
    pub const ORDENADA: u32 = 1 << 6;
    /// Es una parte de un A-MSDU que el chip separó, y no es la última: las demás
    /// llegan seguidas y todas con su cabecera 802.11.
    pub const PARTE_AMSDU: u32 = 1 << 7;
    /// Iba en un A-MPDU.
    pub const EN_AMPDU: u32 = 1 << 8;
    /// La red es de este chip pero la trama la oyó durante una búsqueda.
    pub const EN_BUSQUEDA: u32 = 1 << 9;
    /// Su relleno a 4 bytes tras la cabecera (dos bytes) sigue ahí.
    pub const CON_RELLENO: u32 = 1 << 10;
}

/// Una trama recibida, sin FCS.
#[derive(Clone, Debug, Default)]
pub struct Trama {
    pub datos: Vec<u8>,
    pub formato: Formato,
    /// La interfaz, el enlace y la estación, si el chip lo sabe.
    pub interfaz: Option<u8>,
    pub enlace: Option<u8>,
    pub estacion: Option<u16>,
    pub mhz: u16,
    /// dBm; 0 si no se sabe.
    pub senal: i8,
    /// Por antena, las que haya; 0 si no.
    pub senal_antena: [i8; 4],
    pub ruido: i8,
    pub tasa: Option<Tasa>,
    /// Bits de `recibida`.
    pub marcas: u32,
    /// El número de paquete del cifrado.
    pub pn: Option<u64>,
    /// Con cuál clave la descifró.
    pub indice_clave: Option<u8>,
    /// El TID, si es Ethernet.
    pub tid: Option<u8>,
    /// Reloj del chip al llegar, en µs; 0 si no se sabe.
    pub tsf: u64,
    /// Todas las de un mismo A-MPDU tienen el mismo.
    pub ampdu: u32,
}

/// Cómo terminó un envío con `marca` o, sin ella, para el control de tasa.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Enviada {
    pub marca: u32,
    pub estacion: Option<u16>,
    /// El otro extremo la acusó.
    pub acusada: bool,
    /// Se perdió porque dormía: hay que guardarla (punto de acceso).
    pub dormia: bool,
    /// La tasa con que salió la última vez y cuántas veces salió en total.
    pub tasa: Option<Tasa>,
    pub intentos: u8,
    /// En una agregación: cuántas tramas cuenta este aviso y cuántas se acusaron.
    pub tramas: u16,
    pub acusadas: u16,
}

// --- Buscar --------------------------------------------------------------------------------------

/// Una búsqueda.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Buscar {
    pub interfaz: u8,
    /// Frecuencias en MHz, cada una con `true` si se puede sondear en ella.
    pub canales: Vec<(u16, bool)>,
    /// Los nombres por los que se pregunta; uno vacío pregunta por todas. Sin
    /// ninguno, solo se escucha.
    pub nombres: Vec<Vec<u8>>,
    /// Solo a este punto (difusión si es de unos).
    pub bssid: Mac,
    /// La dirección con que se pregunta (al azar si no se está asociado).
    pub mac: Mac,
    /// Elementos que agrega el servicio a la sonda de cada banda, por `Banda`; los
    /// de tasas los pone quien arme la sonda si `descarga::BUSQUEDA`.
    pub extra: [Vec<u8>; 3],
    /// Milisegundos por canal al sondear y al escuchar.
    pub activa_ms: u16,
    pub pasiva_ms: u16,
    /// Direcciones de puntos de 6 GHz oídas en otras bandas (RNR): frecuencia,
    /// BSSID y el SSID corto.
    pub vecinos_6ghz: Vec<(u16, Mac, Option<u32>)>,
    /// Que estorbe poco a la conexión en marcha.
    pub suave: bool,
}

// --- Punto de acceso -----------------------------------------------------------------------------

/// La baliza de un enlace. El TIM va entre `cabeza` y `cola`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Baliza {
    pub interfaz: u8,
    pub enlace: u8,
    /// Desde la cabecera 802.11 hasta antes del TIM, y lo que va después.
    pub cabeza: Vec<u8>,
    pub cola: Vec<u8>,
    /// La respuesta a las sondas, para el chip que contesta solo.
    pub respuesta_sonda: Vec<u8>,
    pub intervalo: u16,
    pub dtim: u8,
    /// Dónde está en `cola` la cuenta del cambio de canal, si se anuncia uno.
    pub cuenta_cambio: Option<u16>,
}

/// Lo que pide el servicio para un punto de acceso de `Reparto::Firmware`.
#[derive(Clone, Debug, Default)]
pub struct PuntoFirmware {
    pub baliza: Baliza,
    pub ssid: Vec<u8>,
    pub oculto: bool,
    pub canal: Canal,
    pub seguridad: Seguridad,
    /// La PMK, con `descarga::CUATRO_VIAS`, y la contraseña, con `descarga::SAE`.
    pub pmk: Vec<u8>,
    pub contrasena: Vec<u8>,
}

// --- Conectar con el firmware ------------------------------------------------------------------------

/// Los métodos de autenticación y manejo de claves (AKM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Akm {
    Dot1x,
    Psk,
    FtDot1x,
    FtPsk,
    Dot1xSha256,
    PskSha256,
    Sae,
    FtSae,
    /// Suite B de 192 bits.
    SuiteB192,
    FtDot1xSha384,
    Owe,
    /// SAE con el resumen según el grupo (802.11be).
    SaeExt,
    FtSaeExt,
    /// WPA de la primera versión: sus selectores son `00-50-f2`.
    WpaDot1x,
    WpaPsk,
}

impl Akm {
    pub fn selector(self) -> u32 {
        match self {
            Akm::Dot1x => 0x000f_ac01,
            Akm::Psk => 0x000f_ac02,
            Akm::FtDot1x => 0x000f_ac03,
            Akm::FtPsk => 0x000f_ac04,
            Akm::Dot1xSha256 => 0x000f_ac05,
            Akm::PskSha256 => 0x000f_ac06,
            Akm::Sae => 0x000f_ac08,
            Akm::FtSae => 0x000f_ac09,
            Akm::SuiteB192 => 0x000f_ac0c,
            Akm::FtDot1xSha384 => 0x000f_ac0d,
            Akm::Owe => 0x000f_ac12,
            Akm::SaeExt => 0x000f_ac18,
            Akm::FtSaeExt => 0x000f_ac19,
            Akm::WpaDot1x => 0x0050_f201,
            Akm::WpaPsk => 0x0050_f202,
        }
    }

    pub fn de_selector(selector: u32) -> Option<Akm> {
        [
            Akm::Dot1x,
            Akm::Psk,
            Akm::FtDot1x,
            Akm::FtPsk,
            Akm::Dot1xSha256,
            Akm::PskSha256,
            Akm::Sae,
            Akm::FtSae,
            Akm::SuiteB192,
            Akm::FtDot1xSha384,
            Akm::Owe,
            Akm::SaeExt,
            Akm::FtSaeExt,
            Akm::WpaDot1x,
            Akm::WpaPsk,
        ]
        .into_iter()
        .find(|a| a.selector() == selector)
    }

    pub fn es_sae(self) -> bool {
        matches!(self, Akm::Sae | Akm::FtSae | Akm::SaeExt | Akm::FtSaeExt)
    }

    pub fn es_dot1x(self) -> bool {
        matches!(self, Akm::Dot1x | Akm::FtDot1x | Akm::Dot1xSha256 | Akm::SuiteB192 | Akm::FtDot1xSha384 | Akm::WpaDot1x)
    }

    pub fn es_ft(self) -> bool {
        matches!(self, Akm::FtDot1x | Akm::FtPsk | Akm::FtSae | Akm::FtDot1xSha384 | Akm::FtSaeExt)
    }
}

/// La seguridad de una red, ya elegida.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seguridad {
    /// `None`: abierta (o WEP, si hay cifrados).
    pub akm: Option<Akm>,
    pub pareja: Option<Cifrado>,
    pub grupo: Option<Cifrado>,
    pub gestion_grupo: Option<Cifrado>,
    /// WPA de la primera versión: el elemento es el de Microsoft, no el RSN.
    pub wpa1: bool,
    pub gestion_protegida: bool,
    pub gestion_exigida: bool,
}

/// Una conexión que hace el firmware.
#[derive(Clone, Debug, Default)]
pub struct Conectar {
    pub interfaz: u8,
    pub ssid: Vec<u8>,
    /// Ceros: que elija el firmware.
    pub bssid: Mac,
    /// 0: la que tenga el BSSID.
    pub mhz: u16,
    /// El punto del que se viene, si es una reasociación.
    pub anterior: Option<Mac>,
    pub seguridad: Seguridad,
    /// Autenticación 802.11 de clave compartida (WEP).
    pub clave_compartida: bool,
    /// Los elementos de la petición de asociación: RSN, OWE, FT y los demás.
    pub elementos: Vec<u8>,
    /// La clave de WEP y su índice.
    pub wep: Option<(u8, Vec<u8>)>,
    /// La PMK, con `descarga::CUATRO_VIAS`, y la contraseña, con `descarga::SAE`.
    pub pmk: Vec<u8>,
    pub contrasena: Vec<u8>,
    /// La PMKSA que se quiere usar.
    pub pmkid: Option<[u8; 16]>,
}

// --- Bloques de acuse, energía y medidas ------------------------------------------------------------

/// Lo que se hace con el acuse por bloques de una estación y un TID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccionBa {
    /// Recibir: desde esta secuencia, con esta ventana.
    RecibirDesde { secuencia: u16, ventana: u16, amsdu: bool },
    DejarDeRecibir,
    /// Preparar el envío, antes de mandar el `ADDBA`. Contesta la secuencia con que
    /// empieza si el chip numera (`descarga::NUMERA`).
    PrepararEnvio,
    /// El otro aceptó.
    Enviar { ventana: u16, amsdu: bool },
    DejarDeEnviar,
}

/// Cómo ahorrar energía estando conectado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ahorro {
    pub activo: bool,
    /// Balizas que puede saltarse (0 o 1: despierta en cada DTIM).
    pub dormir_dtims: u8,
    /// Milisegundos sin tráfico antes de dormir.
    pub espera_ms: u16,
    /// Categorías con U-APSD, bits como en `Estacion::uapsd`.
    pub uapsd: u8,
}

/// Un acuerdo TWT individual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Twt {
    pub flujo: u8,
    /// Al anunciado se le avisa que se despertó; el no anunciado se da por despierto.
    pub anunciado: bool,
    pub con_disparo: bool,
    /// Cuándo es el primero, en el TSF.
    pub inicio: u64,
    /// El intervalo es `mantisa * 2^exponente` µs.
    pub mantisa: u16,
    pub exponente: u8,
    /// Lo que está despierto, en unidades de 256 µs.
    pub duracion: u8,
    pub canal: u8,
}

/// Con qué despertar al equipo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Despertar {
    pub magico: bool,
    pub desconexion: bool,
    pub cuatro_vias: bool,
    /// Tramas que contengan estos bytes (con su máscara de bytes, un bit por cada
    /// uno) desde ese desplazamiento.
    pub patrones: Vec<(u16, Vec<u8>, Vec<u8>)>,
    /// Para `descarga::GRUPO_DORMIDO`: KEK, KCK y el contador de repetición.
    pub grupo: Option<(Vec<u8>, Vec<u8>, u64)>,
    /// Las de datos en uso, para que el chip no acepte repetidas ni repita números.
    pub pareja: Option<ClaveDormida>,
    /// Las de grupo que valen, de todos los enlaces; la última de cada uno es la más
    /// nueva.
    pub grupos: Vec<ClaveDormida>,
    /// Con qué se firman la gestión de grupo y las balizas, si se protegen.
    pub gestion: Option<Cifrado>,
    pub balizas: Option<Cifrado>,
    /// El selector de la autenticación (`Akm::selector`).
    pub akm: u32,
    /// La dirección IPv4 propia, para contestar ARP.
    pub direccion: Option<[u8; 4]>,
}

/// Por dónde va una clave de datos cuando el equipo se duerme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaveDormida {
    /// De qué enlace es, si es de grupo.
    pub enlace: u8,
    pub cifrado: Cifrado,
    pub indice: u8,
    /// El último número mandado.
    pub enviado: u64,
    /// El último recibido por TID.
    pub vistos: [u64; 16],
}

/// Lo ocupado que se vio un canal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ocupacion {
    pub mhz: u16,
    pub ruido: i8,
    /// Milisegundos escuchados, ocupados, recibiendo y transmitiendo.
    pub activo_ms: u64,
    pub ocupado_ms: u64,
    pub rx_ms: u64,
    pub tx_ms: u64,
}

/// Lo que sabe el chip de una estación; lo que no sepa queda en cero o `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MedidasEstacion {
    /// dBm promedio.
    pub senal: i8,
    pub tasa_tx: Option<Tasa>,
    pub tasa_rx: Option<Tasa>,
    pub tx_reintentos: u64,
    pub tx_fallidas: u64,
    pub sin_actividad_ms: u32,
}

/// Contadores del chip o del controlador.
#[derive(Clone, Debug, Default)]
pub struct Contadores {
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub rx_errores: u64,
    pub rx_perdidas: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub tx_errores: u64,
    pub interrupciones: u64,
    pub otros: Vec<(String, u64)>,
}

/// Qué recibir además de lo propio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filtro {
    pub todos_los_grupos: bool,
    /// Balizas y respuestas a sondas de otras redes.
    pub otras_balizas: bool,
    pub sondas: bool,
    pub control: bool,
    /// Las que no van a este equipo.
    pub ajenas: bool,
    pub fcs_mal: bool,
}

/// El interruptor de radio, de tecla o del fabricante.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interruptor {
    pub apagada: bool,
}

// --- Avisos --------------------------------------------------------------------------------------------

/// Lo que cuenta el chip fuera de las tramas.
#[derive(Clone, Debug)]
pub enum Evento {
    /// Terminó `buscar`. Lo encontrado llega antes, como tramas.
    FinBusqueda { interfaz: u8, cancelada: bool },
    /// El chip ya está en el canal que pidió `proteger`, o terminó su tiempo.
    Protegido { interfaz: u8 },
    FinProteccion { interfaz: u8 },
    /// Dejó de oír las balizas del punto.
    SinBalizas { interfaz: u8, enlace: u8 },
    /// El firmware se cansó de reintentar con esta estación.
    EstacionPerdida { estacion: u16 },
    /// Una clave de TKIP falló su MIC.
    FalloMichael { interfaz: u8, mac: Mac, grupo: bool },
    /// Pide cambiar algo de la agregación: que el servicio la negocie o la quite.
    PideAgregar { estacion: u16, tid: u8, empezar: bool },
    /// El firmware ya envía o recibe agregado sin que el servicio lo pidiera.
    Agrega { estacion: u16, tid: u8, ventana: u16 },
    /// Hasta cuántos bytes conviene juntar en un A-MSDU hacia una estación y en qué
    /// TID (un bit por cada uno); 0: no juntar. Vale hasta el siguiente. De un chip
    /// que nunca lo manda se juntan en los `BlockAck` que lo acordaron.
    JuntaHasta { estacion: u16, tids: u8, largo: u16 },
    /// Una estación del punto de acceso se durmió o despertó.
    Durmio { estacion: u16, dormida: bool },
    /// Mandó un `PS-Poll` o una trama que abre un periodo de U-APSD.
    PideGuardadas { estacion: u16, uapsd: bool, tid: u8 },
    /// Hay que rehacer la baliza: terminó la cuenta de un cambio de canal.
    CuentaCumplida { interfaz: u8, enlace: u8 },
    Radar { mhz: u16 },
    /// El canal se oyó el tiempo pedido sin ver ningún radar.
    CanalLibre { mhz: u16 },
    Interruptor(Interruptor),
    /// El chip cambió de región (la dijo su firmware).
    Region { pais: [u8; 2] },
    /// El firmware se cayó y el controlador ya lo volvió a arrancar: se perdió todo
    /// lo puesto y el servicio lo pone de nuevo.
    Rearrancado { motivo: String },

    // De `Reparto::Firmware`.
    /// Respuesta de `conectar`, o cambio de punto por su cuenta. `estado` es el
    /// código de 802.11 (0 bien).
    Conectada {
        interfaz: u8,
        estado: u16,
        bssid: Mac,
        mhz: u16,
        /// Los elementos de la petición y de la respuesta.
        pedidos: Vec<u8>,
        respuesta: Vec<u8>,
        /// Ya hizo también el saludo de claves.
        autorizada: bool,
        itinerancia: bool,
    },
    Desconectada { interfaz: u8, motivo: u16, del_punto: bool, elementos: Vec<u8> },
    /// Que el servicio haga SAE con este punto; sus tramas van por `transmitir`.
    PideAutenticar { interfaz: u8, bssid: Mac, ssid: Vec<u8>, akm: Akm },
    /// Una estación entró al punto de acceso del firmware o salió de él.
    EstacionEntra { interfaz: u8, mac: Mac, elementos: Vec<u8> },
    EstacionSale { interfaz: u8, mac: Mac, motivo: u16 },
}

/// Lo que deja un aviso atendido.
#[derive(Debug, Default)]
pub struct Novedades {
    /// En el orden en que llegaron.
    pub tramas: Vec<Trama>,
    pub enviadas: Vec<Enviada>,
    pub eventos: Vec<Evento>,
    /// Categorías que volvieron a tener lugar, un bit por `Acceso`.
    pub hay_lugar: u8,
}

// --- El trait --------------------------------------------------------------------------------------------

pub trait ControladorWifi: Comun {
    /// El nombre comercial del chip, con su versión y la de su firmware.
    fn chip(&self) -> String;
    /// La dirección de fábrica.
    fn mac(&self) -> Mac;
    /// No cambian mientras esté tomado.
    fn capacidades(&self) -> Capacidades;
    /// Enciende la radio. Hasta entonces no hay interfaces ni tráfico.
    fn encender(&mut self) -> Result<(), Fallo>;
    /// Quita todo lo puesto y apaga la radio.
    fn apagar(&mut self) -> Result<(), Fallo>;
    /// Llegó el aviso `numero` de los suyos (también el 0, sin nada, tras
    /// `reanudar`): recoge lo que haya. Si queda más de lo que conviene entregar
    /// de una vez (unas 256 tramas), se avisa a sí mismo y sigue luego.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades;
    /// Cada segundo: para notar un firmware colgado o un aparato que ya no está.
    fn revisar(&mut self) -> Novedades {
        Novedades::default()
    }
    /// Pone una trama en la cola de su categoría y vuelve enseguida.
    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx>;

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo>;
    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo>;

    // --- Canales ---

    /// Un canal en uso, numerado por el servicio desde 0; llamarla con uno que ya
    /// está lo cambia (otro ancho). Dos pueden llevar el mismo canal (el del punto
    /// propio es siempre el 15): con un chip de un solo canal valen si coinciden.
    fn poner_contexto(&mut self, _id: u8, _canal: &Canal) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir el canal"))
    }
    fn quitar_contexto(&mut self, _id: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir el canal"))
    }
    /// El enlace de una interfaz usa ese contexto; `None` lo suelta.
    fn ligar_contexto(&mut self, _interfaz: u8, _enlace: u8, _contexto: Option<u8>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ligar un enlace a un canal"))
    }
    /// Se queda en el canal del enlace (o en `mhz`) estos milisegundos aunque tenga
    /// otras cosas que hacer: para autenticarse o esperar una respuesta. Contesta
    /// con `Evento::Protegido` y `FinProteccion`. Sin ella, el servicio transmite
    /// de una vez.
    fn proteger(&mut self, _interfaz: u8, _enlace: u8, _mhz: Option<u16>, _ms: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reservar tiempo de canal"))
    }
    fn fijar_region(&mut self, _region: &Region) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("fijar la región"))
    }
    fn fijar_potencia(&mut self, _interfaz: u8, _dbm: i8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("fijar la potencia"))
    }
    fn fijar_antenas(&mut self, _tx: u8, _rx: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir las antenas"))
    }
    /// Umbral de RTS y de fragmentación, en bytes (`None`: apagado).
    fn fijar_umbrales(&mut self, _rts: Option<u16>, _fragmentar: Option<u16>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los umbrales de RTS y fragmentación"))
    }
    /// Escucha radares en un canal estos milisegundos; contesta `CanalLibre` o `Radar`.
    fn buscar_radar(&mut self, _interfaz: u8, _canal: &Canal, _ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("buscar radares"))
    }
    fn ocupacion(&mut self) -> Vec<Ocupacion> {
        Vec::new()
    }
    /// El reloj de la red (TSF) de una interfaz.
    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        None
    }

    // --- Buscar ---

    /// Empieza a buscar; lo encontrado llega como tramas y al final `FinBusqueda`.
    fn buscar(&mut self, _que: &Buscar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("buscar por su cuenta"))
    }
    /// Aun así llega `FinBusqueda`.
    fn cancelar_busqueda(&mut self, _interfaz: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("buscar por su cuenta"))
    }
    /// El servicio va a recorrer canales (`true`) o ya terminó: calibrar menos,
    /// dejar pasar balizas ajenas. Solo sin `descarga::BUSQUEDA`.
    fn recorriendo(&mut self, _interfaz: u8, _si: bool) {}

    // --- Enlaces y estaciones ---

    /// `cambios`: bits de `cambio`.
    fn configurar_enlace(&mut self, _interfaz: u8, _enlace: &Enlace, _cambios: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("configurar un enlace"))
    }
    /// Pone una estación o le cambia el estado o lo que sabe hacer.
    fn estacion(&mut self, _estacion: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("llevar estaciones"))
    }
    /// Descarta también lo que tenga en cola para ella.
    fn quitar_estacion(&mut self, _id: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("llevar estaciones"))
    }
    /// Los enlaces que se usan de una conexión de varios, un bit por cada uno.
    fn activar_enlaces(&mut self, _interfaz: u8, _enlaces: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("varios enlaces"))
    }
    /// `NoSoportado`: esa clave la usa el servicio.
    fn poner_clave(&mut self, _clave: &Clave) -> Result<UsoClave, Fallo> {
        Err(Fallo::no_soportado("cifrar en el chip"))
    }
    fn quitar_clave(&mut self, _interfaz: u8, _estacion: Option<u16>, _enlace: u8, _indice: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cifrar en el chip"))
    }
    /// Contesta la secuencia inicial en `PrepararEnvio`; 0 en las demás.
    fn agregacion(&mut self, _estacion: u16, _tid: u8, _que: AccionBa) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("agregar tramas"))
    }
    fn ahorro(&mut self, _interfaz: u8, _como: &Ahorro) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ahorrar energía"))
    }
    /// Pone (`Some`) o quita un acuerdo TWT.
    fn twt(&mut self, _estacion: u16, _flujo: u8, _acuerdo: Option<&Twt>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los TWT"))
    }
    fn medidas(&mut self, _estacion: u16) -> Option<MedidasEstacion> {
        None
    }
    /// Espera a que salga lo encolado (`tirar`: lo descarta). Hasta 200 ms.
    fn vaciar(&mut self, _interfaz: u8, _tirar: bool) {}

    // --- Punto de acceso ---

    /// Pone o cambia la baliza; `None` la quita.
    fn fijar_baliza(&mut self, _interfaz: u8, _enlace: u8, _baliza: Option<&Baliza>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ser punto de acceso"))
    }
    /// Hay tramas guardadas para esta estación (AID; 0 las de grupo).
    fn fijar_tim(&mut self, _interfaz: u8, _aid: u16, _hay: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ser punto de acceso"))
    }
    /// Cambia de canal cuando la cuenta de la baliza llegue a 0.
    fn cambiar_canal(&mut self, _interfaz: u8, _enlace: u8, _canal: &Canal, _cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar de canal con la red en marcha"))
    }

    // --- Monitor ---

    fn filtrar(&mut self, _filtro: &Filtro) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir qué tramas recibir"))
    }

    // --- `Reparto::Firmware` ---

    /// Contesta con `Evento::Conectada`.
    fn conectar(&mut self, _que: &Conectar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("conectarse por su cuenta"))
    }
    fn desconectar(&mut self, _interfaz: u8, _motivo: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("conectarse por su cuenta"))
    }
    /// El saludo de claves terminó: pasan los datos.
    fn autorizar(&mut self, _interfaz: u8, _mac: Mac, _si: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("conectarse por su cuenta"))
    }
    /// Cómo terminó el SAE de `PideAutenticar`: el código de 802.11 y la PMKID.
    fn autenticada(&mut self, _interfaz: u8, _bssid: Mac, _estado: u16, _pmkid: Option<[u8; 16]>, _pmk: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("autenticar desde el servicio"))
    }
    /// Guarda una PMKSA para que se cambie de punto sin volver a autenticar;
    /// `None` la quita.
    fn pmksa(&mut self, _interfaz: u8, _bssid: Mac, _pmkid: [u8; 16], _pmk: Option<&[u8]>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("guardar PMKSA"))
    }
    fn punto_firmware(&mut self, _interfaz: u8, _que: Option<&PuntoFirmware>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ser punto de acceso"))
    }
    fn expulsar(&mut self, _interfaz: u8, _mac: Mac, _motivo: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ser punto de acceso"))
    }

    // --- Todo lo demás ---

    fn contadores(&self) -> Contadores {
        Contadores::default()
    }
    fn interruptor(&mut self) -> Interruptor {
        Interruptor::default()
    }
    /// Queda preparado para despertar al equipo desde el próximo `suspender`.
    fn despertar_con(&mut self, _que: &Despertar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo"))
    }
}
