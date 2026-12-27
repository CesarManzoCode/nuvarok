//! Las ventanas de registros del MediaTek T7xx: BAR 0 (el MAC PCIe: traducción
//! de direcciones, interrupciones, estado del arranque) y BAR 2 (una ventana a
//! los registros del chip a partir de `0x1000_0000`). Ficha I-106.

use controlador::pci::Registros;
use controlador::{Fallo, espera};

/// Dirección del chip que se ve al comienzo de la ventana, y su medida.
const VENTANA: u32 = 0x1000_0000;
/// Hasta dónde llega el último registro que se usa (los de DPMAIF).
const VENTANA_MINIMA: usize = 0x23_0000;

const INFRACFG: u32 = 0x1000_1000;
const MHCCIF: u32 = 0x1002_4000;

// BAR 0.
const ATR: usize = 0x600;
const ATR_TRSL: usize = 0x608;
const ATR_TRSL_PARAM: usize = 0x610;
const ISTAT_CTRL: usize = 0x1ac;
const MSIX_CFG: usize = 0x3ec;
const ESTADO_EQUIPO: usize = 0x0d1c;
const AHORRO_NO: usize = 0x0e50;
const MSIX_ISTAT: usize = 0x0f00;
const IMASK_PONER: usize = 0x3000;
const IMASK_QUITAR: usize = 0x3080;

// MHCCIF.
const H2D_OCUPADO: usize = 0x04;
const H2D_CANAL: usize = 0x0c;
const D2H_ESTADO: usize = 0x10;
const D2H_ACUSE: usize = 0x14;
const D2H_MASCARA_QUITAR: usize = 0x40;

pub mod d2h {
    pub const DORMIDO: u32 = 1 << 11;
    pub const DESPIERTO: u32 = 1 << 12;
    pub const DORMIDO_AP: u32 = 1 << 13;
    pub const DESPIERTO_AP: u32 = 1 << 14;
    pub const SALUDO_AP: u32 = 1 << 15;
    pub const SALUDO_MD: u32 = 1 << 16;
    pub const EXCEPCION: u32 = 1 << 1;
    /// Los tres pasos del saludo de excepción.
    pub const EX_INICIADA: u32 = 1 << 2;
    pub const EX_COLAS: u32 = 1 << 3;
    pub const EX_TODO: u32 = 1 << 4;
}

pub mod h2d {
    pub const EX_RECIBIDA: u32 = 1;
    pub const EX_COLAS_LIMPIAS: u32 = 2;
    pub const DORMIR: u32 = 9;
    pub const DESPERTAR: u32 = 10;
    pub const DORMIR_AP: u32 = 11;
    pub const DESPERTAR_AP: u32 = 12;
}

/// Las causas de interrupción, que son también el número de vector MSI-X.
pub mod causa {
    pub const DATOS: u32 = 0;
    pub const CLDMA_AP: u32 = 1;
    pub const CLDMA_MD: u32 = 2;
    pub const MHCCIF: u32 = 4;
    /// El módem pide que se reinicie el aparato.
    pub const REINICIO: u32 = 6;
    pub const VECTORES: u32 = 8;
    const PRIMERA: u32 = 24;
    pub fn bit(c: u32) -> u32 {
        1 << (PRIMERA + c)
    }
}

/// Etapa en la que corre el sistema del módem.
const ETAPA_SISTEMA: u32 = 4;
/// Qué reinicio pide el módem, en el registro de estado del equipo.
const REINICIO_ENTERO: u32 = 1 << 26;
const REINICIO_FUNCION: u32 = 1 << 27;
/// El aviso de reinicio pendiente, que se apaga reescribiéndolo.
const AVISO_REINICIO: u32 = 0x1000_790c;

pub struct Chip {
    mac: Registros,
    ventana: Registros,
}

fn escribir64(r: &Registros, d: usize, v: u64) {
    r.escribir32(d, v as u32);
    r.escribir32(d + 4, (v >> 32) as u32);
}

impl Chip {
    /// `bar2`: la dirección física del BAR 2, leída de la configuración PCI.
    pub fn nuevo(mac: Registros, ventana: Registros, bar2: u64) -> Result<Chip, Fallo> {
        let chip = Chip { mac, ventana };
        chip.traducir(bar2)?;
        Ok(chip)
    }

    /// Las tablas de traducción: la ventana del equipo a los registros y, del
    /// chip hacia la memoria del equipo, sin traducir.
    pub fn traducir(&self, bar2: u64) -> Result<(), Fallo> {
        let tabla = |puerto: usize, n: usize| 0x100 * puerto + 0x20 * n;
        for puerto in 0..6 {
            for n in 0..8 {
                escribir64(&self.mac, ATR + tabla(puerto, n), 0);
            }
        }
        // La ventana (puerto 0) hacia el bus interno (4). El tamaño es 2^22.
        escribir64(&self.mac, ATR_TRSL, u64::from(VENTANA));
        self.mac.escribir32(ATR_TRSL_PARAM, 4);
        escribir64(&self.mac, ATR, (bar2 & !0xfff) | (21 << 1) | 1);
        // Los tres puertos de DMA del chip hacia el PCIe (0), transparentes.
        for puerto in 2..5 {
            escribir64(&self.mac, ATR_TRSL + tabla(puerto, 0), 0);
            self.mac.escribir32(ATR_TRSL_PARAM + tabla(puerto, 0), 0);
            escribir64(&self.mac, ATR + tabla(puerto, 0), (0x3f << 1) | 1);
        }
        let _ = self.mac.leer32(ATR);
        if self.ventana.largo() < VENTANA_MINIMA {
            return Err(Fallo::protocolo("el BAR 2 del módem es más chico que sus registros"));
        }
        Ok(())
    }

    /// El desplazamiento en la ventana de un registro del chip.
    fn en(&self, direccion: u32) -> Option<usize> {
        let d = direccion.checked_sub(VENTANA)? as usize;
        (d + 4 <= self.ventana.largo()).then_some(d)
    }

    pub fn leer(&self, direccion: u32) -> u32 {
        self.en(direccion).map_or(u32::MAX, |d| self.ventana.leer32(d))
    }

    pub fn escribir(&self, direccion: u32, v: u32) {
        if let Some(d) = self.en(direccion) {
            self.ventana.escribir32(d, v);
        }
    }

    pub fn escribir64(&self, direccion: u32, v: u64) {
        self.escribir(direccion, v as u32);
        self.escribir(direccion + 4, (v >> 32) as u32);
    }

    pub fn leer64(&self, direccion: u32) -> u64 {
        u64::from(self.leer(direccion)) | u64::from(self.leer(direccion + 4)) << 32
    }

    pub fn ausente(&self) -> bool {
        self.mac.ausente(ESTADO_EQUIPO)
    }

    pub fn estado_equipo(&self) -> u32 {
        self.mac.leer32(ESTADO_EQUIPO)
    }

    pub fn sistema_listo(&self) -> bool {
        !self.ausente() && self.estado_equipo() & 7 == ETAPA_SISTEMA
    }

    /// El método de ACPI que hace el reinicio pedido por el módem, si pide uno.
    pub fn reinicio_pedido(&self) -> Option<&'static str> {
        let v = self.estado_equipo();
        if v == u32::MAX {
            None
        } else if v & REINICIO_ENTERO != 0 {
            Some("MRST._RST")
        } else if v & REINICIO_FUNCION != 0 {
            Some("_RST")
        } else {
            None
        }
    }

    pub fn apagar_aviso_reinicio(&self) {
        let v = self.leer(AVISO_REINICIO);
        self.escribir(AVISO_REINICIO, v);
    }

    pub fn preparar_interrupciones(&self) {
        // Sin que el enlace se duerma a media conversación.
        self.mac.escribir32(AHORRO_NO, 1 << 5 | 1 << 6 | 1 << 7);
        // Ocho vectores, uno por causa.
        self.mac.escribir32(MSIX_CFG, causa::VECTORES.trailing_zeros() * 2 + 1);
        let v = self.mac.leer32(ISTAT_CTRL);
        self.mac.escribir32(ISTAT_CTRL, v & !1);
        for c in [causa::DATOS, causa::CLDMA_AP, causa::CLDMA_MD, causa::MHCCIF, causa::REINICIO] {
            self.habilitar_causa(c);
        }
        self.escribir(MHCCIF + D2H_MASCARA_QUITAR as u32, 0x1_f83f);
    }

    pub fn habilitar_causa(&self, c: u32) {
        self.mac.escribir32(IMASK_PONER, causa::bit(c));
    }

    pub fn atendida(&self, c: u32) {
        self.mac.escribir32(IMASK_QUITAR, causa::bit(c));
        self.mac.escribir32(MSIX_ISTAT, causa::bit(c));
    }

    pub fn callar(&self) {
        for c in 0..causa::VECTORES {
            self.mac.escribir32(IMASK_QUITAR, causa::bit(c));
        }
    }

    /// Los avisos pendientes del módem.
    pub fn avisos(&self) -> u32 {
        let v = self.leer(MHCCIF + D2H_ESTADO as u32);
        if v == u32::MAX { 0 } else { v }
    }

    pub fn acusar(&self, bits: u32) {
        self.escribir(MHCCIF + D2H_ACUSE as u32, bits);
    }

    pub fn avisar(&self, canal: u32) {
        self.escribir(MHCCIF + H2D_OCUPADO as u32, 1 << canal);
        self.escribir(MHCCIF + H2D_CANAL as u32, canal);
    }

    /// Reinicio de la parte CLDMA del chip (infracfg).
    pub fn reiniciar_cldma(&self) {
        let poner = |d: u32, bit: u32| {
            let v = self.leer(INFRACFG + d);
            self.escribir(INFRACFG + d, v | bit);
        };
        poner(0x140, 1 << 18);
        poner(0x730, 1 << 20);
        espera::pausa_us(1);
        poner(0x734, 1 << 20);
        poner(0x144, 1 << 18);
    }
}
