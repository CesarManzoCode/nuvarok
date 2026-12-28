//! El núcleo 802.11 de los chips de Broadcom (la MAC «d11»): sus registros, la
//! memoria que comparte con su microcódigo, los reinicios, la carga del
//! microcódigo y de los valores iniciales, y la forma de detenerlo y soltarlo.

use alloc::format;
use alloc::vec::Vec;
use core::cell::Cell;

use broadcom_bus::{Chip, Nucleo};
use controlador::{Fallo, espera};

use crate::placa::{self, Tarjeta};

// Registros del núcleo.
pub const MOTIVO_DMA: [usize; 6] = [0x20, 0x28, 0x30, 0x38, 0x40, 0x48];
pub const MASCARA_DMA: [usize; 6] = [0x24, 0x2C, 0x34, 0x3C, 0x44, 0x4C];
pub const MACCTL: usize = 0x120;
pub const MACCMD: usize = 0x124;
pub const MOTIVO_IRQ: usize = 0x128;
pub const MASCARA_IRQ: usize = 0x12C;
const RAM_CONTROL: usize = 0x130;
const RAM_DATO: usize = 0x134;
const RADIO_INTERRUPTOR: usize = 0x158;
const CAPACIDAD_MAC: usize = 0x15C;
const SHM_CONTROL: usize = 0x160;
const SHM_DATO: usize = 0x164;
const SHM_DATO_DESFASADO: usize = 0x166;
pub const ESTADO_ENVIO_0: usize = 0x170;
pub const ESTADO_ENVIO_1: usize = 0x174;
const TSF_BAJO: usize = 0x180;
const TSF_ALTO: usize = 0x184;
const CFP_REPETICION: usize = 0x188;
const CFP_INICIO: usize = 0x18C;
pub const VERSION_FISICA: usize = 0x3E0;
pub const FISICA_0: usize = 0x3E6;
pub const ANTENA: usize = 0x3E8;
pub const CANAL: usize = 0x3F0;
pub const CANAL_EXT: usize = 0x3F4;
/// La parte de la capa física que gobierna el microcódigo (reloj forzado).
pub const PARAMETRO_DE_CABECERA: usize = 0x492;
pub const RADIO_CONTROL: usize = 0x3F6;
pub const RADIO_ALTO: usize = 0x3F8;
pub const RADIO_BAJO: usize = 0x3FA;
pub const FISICA_CONTROL: usize = 0x3FC;
pub const FISICA_DATO: usize = 0x3FE;
const FILTRO_CONTROL: usize = 0x420;
const FILTRO_DATO: usize = 0x422;
pub const RCMTA_CUANTAS: usize = 0x43C;
pub const GPIO_CONTROL: usize = 0x49C;
pub const GPIO_MASCARA: usize = 0x49E;
const CFP_PRETBTT: usize = 0x612;
pub const AZAR: usize = 0x65A;
const RANURA: usize = 0x684;
pub const IFS_CONTROL: usize = 0x688;
pub const IFS_USAR_EDCF: u16 = 0x0004;
const RETARDO_ENCENDIDO: usize = 0x6A8;

// MACCTL.
pub const MAC_HABILITADA: u32 = 0x0000_0001;
pub const MAC_PSM_CORRE: u32 = 0x0000_0002;
pub const MAC_PSM_A_CERO: u32 = 0x0000_0004;
pub const MAC_SHM: u32 = 0x0000_0100;
pub const MAC_IHR: u32 = 0x0000_0400;
const MAC_GPOUT: u32 = 0x0000_C000;
pub const MAC_BIG_ENDIAN: u32 = 0x0001_0000;
pub const MAC_INFRA: u32 = 0x0002_0000;
pub const MAC_PUNTO: u32 = 0x0004_0000;
const MAC_CANDADO_RADIO: u32 = 0x0008_0000;
pub const MAC_BALIZAS_AJENAS: u32 = 0x0010_0000;
pub const MAC_GUARDAR_PLCP_MAL: u32 = 0x0020_0000;
pub const MAC_GUARDAR_CONTROL: u32 = 0x0040_0000;
pub const MAC_GUARDAR_MALAS: u32 = 0x0080_0000;
pub const MAC_PROMISCUA: u32 = 0x0100_0000;
const MAC_AHORRO_PROPIO: u32 = 0x0200_0000;
const MAC_DESPIERTA: u32 = 0x0400_0000;
pub const MAC_DETENER_TBTT: u32 = 0x1000_0000;
pub const MAC_DESCARTAR_PMQ: u32 = 0x4000_0000;
pub const MAC_MODO_G: u32 = 0x8000_0000;

// Causas de `MOTIVO_IRQ`.
pub mod irq {
    pub const MAC_DETENIDA: u32 = 0x0000_0001;
    pub const BALIZA: u32 = 0x0000_0002;
    pub const TBTT: u32 = 0x0000_0004;
    pub const ATIM: u32 = 0x0000_0020;
    pub const PMQ: u32 = 0x0000_0040;
    pub const ERROR_MAC: u32 = 0x0000_0200;
    pub const ERROR_FISICA: u32 = 0x0000_0800;
    pub const DMA: u32 = 0x0000_8000;
    pub const COLA_VACIADA: u32 = 0x0001_0000;
    pub const RUIDO_LISTO: u32 = 0x0004_0000;
    pub const DEPURAR: u32 = 0x0800_0000;
    pub const INTERRUPTOR: u32 = 0x1000_0000;
    pub const ENVIADA: u32 = 0x2000_0000;
    /// Las que se piden al chip.
    pub const PEDIDAS: u32 =
        TBTT | ATIM | PMQ | ERROR_MAC | ERROR_FISICA | DMA | COLA_VACIADA | RUIDO_LISTO | DEPURAR | INTERRUPTOR | ENVIADA;
}

// Encaminamientos de la memoria compartida.
pub const SHM_MICROCODIGO: u16 = 0;
pub const SHM_COMPARTIDA: u16 = 1;
pub const SHM_BORRADOR: u16 = 2;
const SHM_HW: u16 = 3;
pub const SHM_RCMTA: u16 = 4;
const SHM_AUTOINC_ESCRIBIR: u16 = 0x0100;

/// Posiciones en la memoria compartida (en bytes).
pub mod shm {
    pub const REV_MICRO: u16 = 0x0000;
    pub const PARCHE_MICRO: u16 = 0x0002;
    pub const FECHA_MICRO: u16 = 0x0004;
    pub const HORA_MICRO: u16 = 0x0006;
    pub const REV_NUCLEO: u16 = 0x0016;
    /// Tramas que caben en una ráfaga y veces antes de probar la otra antena.
    pub const RAFAGA: u16 = 0x0080;
    pub const CAMBIO_DE_ANTENA: u16 = 0x005C;
    /// Cuántos bloques tiene cada cola de envío.
    pub const TAMANO_COLAS: u16 = 0x0098;
    /// Las banderas de anfitrión que no caben en las tres primeras palabras.
    pub const ANFITRION_4: u16 = 0x0078;
    pub const ANFITRION_5: u16 = 0x00D4;
    /// Lo que el microcódigo lee de la potencia de envío.
    pub const POTENCIA_TRAMAS: u16 = 0x0024;
    pub const POTENCIA_OBJETIVO: u16 = 0x0026;
    pub const POTENCIA_MAXIMA: u16 = 0x0028;
    pub const DESPLAZAMIENTO_OFDM: u16 = 0x004E;
    /// El contador de tramas enviadas que lleva el microcódigo.
    pub const TRAMAS_ENVIADAS: u16 = 0x00E0;
    /// La duración que anuncian los CTS a sí mismo.
    pub const DURACION_CTS: u16 = 0x00B8;
    pub const DTIM: u16 = 0x0012;
    pub const LARGO_BALIZA_0: u16 = 0x0018;
    pub const LARGO_BALIZA_1: u16 = 0x001A;
    pub const POSICION_TIM: u16 = 0x001E;
    pub const FISICA_ACK: u16 = 0x0022;
    pub const RELLENO_RX: u16 = 0x0034;
    pub const ESTADO_MICRO: u16 = 0x0040;
    pub const LIMITE_RESPALDO_CORTO: u16 = 0x0044;
    pub const LIMITE_RESPALDO_LARGO: u16 = 0x0046;
    pub const VERSION_FISICA: u16 = 0x0050;
    pub const TIPO_FISICA: u16 = 0x0052;
    pub const FISICA_BALIZA: u16 = 0x0054;
    pub const PUNTERO_CLAVES: u16 = 0x0056;
    pub const TSSI_CCK: u16 = 0x0058;
    pub const ANFITRION_1: u16 = 0x005E;
    pub const ANFITRION_2: u16 = 0x0060;
    pub const ANFITRION_3: u16 = 0x0062;
    pub const ATENUACION_RF: u16 = 0x0064;
    pub const RADAR: u16 = 0x0066;
    pub const PLANTILLA_BALIZA_0: u16 = 0x0068;
    pub const TSSI_OFDM_G: u16 = 0x0070;
    pub const ESPERA_SONDA: u16 = 0x0074;
    pub const CANAL: u16 = 0x00A0;
    pub const COOKIE_GRUPO: u16 = 0x00A8;
    pub const CAPACIDAD_BAJA: u16 = 0x00C0;
    pub const CAPACIDAD_ALTA: u16 = 0x00C2;
    pub const FISICA_SONDA: u16 = 0x0188;
    pub const DESPERTAR_SINTETIZADOR: u16 = 0x0094;
    pub const PRE_TBTT: u16 = 0x0096;
    pub const COLAS_QOS: u16 = 0x0240;
    pub const PLANTILLA_BALIZA_1: u16 = 0x0468;
    pub const OFDM_DIRECTAS: u16 = 0x01C0;
    pub const OFDM_BASICAS: u16 = 0x01E0;
    pub const CCK_DIRECTAS: u16 = 0x0200;
    pub const CCK_BASICAS: u16 = 0x0220;
    pub const BLOQUE_CLAVES: u16 = 0x05D4;
}

// En el borrador.
pub mod borrador {
    pub const CW_MINIMA: u16 = 0x0003;
    pub const CW_MAXIMA: u16 = 0x0004;
    pub const REINTENTOS_CORTOS: u16 = 0x0006;
    pub const REINTENTOS_LARGOS: u16 = 0x0007;
}

/// Banderas que el equipo le da al microcódigo (48 bits).
pub mod anfitrion {
    pub const AYUDA_ANTENAS: u64 = 0x0000_0001;
    pub const SIM_G: u64 = 0x0000_0002;
    pub const SUBIR_CCK: u64 = 0x0000_0008;
    pub const BLUETOOTH: u64 = 0x0000_0010;
    pub const FILTRO_DC_G: u64 = 0x0000_0020;
    pub const SUBIR_OFDM: u64 = 0x0000_0040;
    pub const ACPR: u64 = 0x0000_0080;
    pub const EDCF: u64 = 0x0000_0100;
    pub const SIN_RELOJ_LENTO: u64 = 0x0000_0400;
    pub const INTERFERENCIA: u64 = 0x0000_0800;
    pub const CLAVES_POR_OMISION: u64 = 0x0000_4000;
    pub const RECALCULAR_VCO: u64 = 0x0004_0000;
    pub const RELOJ_LENTO_PCI: u64 = 0x0008_0000;
    pub const TSSI_4318: u64 = 0x0020_0000;
    pub const BLUETOOTH_ALT: u64 = 0x0100_0000;
    pub const SIN_CFP: u64 = 0x0400_0000;
}

// Bits del TMSLOW de un núcleo 802.11 SB.
const TMS_RESET: u32 = 0x0000_0001;
const TMS_RELOJ: u32 = 0x0001_0000;
const TMS_FORZAR: u32 = 0x0002_0000;
const TMS_RELOJ_FISICA: u32 = 0x0004_0000;
const TMS_RESET_FISICA: u32 = 0x0008_0000;
/// El ancho del reloj de la capa física (bits 6 y 7).
pub const TMS_ANCHO: u32 = 0x00C0_0000;
pub const TMS_ANCHO_20: u32 = 0x0040_0000;
pub const TMS_ANCHO_40: u32 = 0x0080_0000;

/// El registro de relojes del núcleo (bus AI) y sus bits.
const RELOJ_ESTADO: usize = 0x1E0;
const CCS_FORCEHT: u32 = 0x0000_0002;
const CCS_PIDE_HT: u32 = 0x0000_0010;
const CCS_PIDE_PLL_NUCLEO: u32 = 0x0000_0100;
const CCS_PIDE_PLL_FISICA: u32 = 0x0000_0200;
const CCS_HTAVAIL: u32 = 0x0002_0000;
const CCS_HAY_PLL_NUCLEO: u32 = 0x0100_0000;
const CCS_HAY_PLL_FISICA: u32 = 0x0200_0000;
const RADIO_MODERNA: usize = 0x3D8;
const RADIO_MODERNA_DATO: usize = 0x3DA;
const ENVIO_CONTROL: usize = 0x500;
const ENVIO_AUX: usize = 0x502;
const ENVIO_MARCA_0: usize = 0x508;
const ENVIO_MARCA_1: usize = 0x50A;
const ENVIO_FISICA: usize = 0x50C;
const ENVIO_ESTADO: usize = 0x50E;
const ENVIO_FISICA_1: usize = 0x514;
const ENVIO_PUNTERO: usize = 0x54C;
const ENVIO_SELECCION: usize = 0x568;
const ENVIO_CUENTA: usize = 0x56A;
const ENVIO_WEP: usize = 0x7C0;
const ESTADO_DE_ESPACIOS: usize = 0x690;
const TSF_FRACCION_BAJA: usize = 0x62E;
const TSF_FRACCION_ALTA: usize = 0x630;
const COLA_DEFINICION: usize = 0x520;
const COLA_DEFINICION_ALTA: usize = 0x52C;
const ORDEN_DE_COLA: usize = 0x540;
const CC_CHIPCTL_DIRECCION: u32 = 0x650;
const CC_CHIPCTL_DATO: u32 = 0x654;
const TIPO_N: u16 = crate::firmware::TIPO_N;
pub const TMS_RELOJ_MAC_FISICA: u32 = 0x0010_0000;
pub const TMS_MODO_G: u32 = 0x2000_0000;
const SB_IMSTATE: u32 = 0xF90;
const IMSTATE_ERRORES: u32 = 0x0006_0000;

/// Cuántas escrituras a la capa física o a la radio se encadenan antes de leer
/// algo para que el puente no las pierda.
const SEGUIDAS: u8 = 24;

pub struct D11 {
    pub t: Tarjeta,
    pub chip: Chip,
    pub radio: Nucleo,
    /// Veces que se pidió detener la MAC sin soltarla.
    detenida: Cell<u32>,
    seguidas: Cell<u8>,
    /// Se vio que el chip ya no está en el bus.
    pub perdido: Cell<bool>,
    /// La capa física que lleva y su revisión, desde que se miran.
    pub tipo_fisica: Cell<u16>,
    pub rev_fisica: Cell<u16>,
    /// El bit con que se pide leer un registro de la radio (cambia con ella).
    pub lectura_radio: Cell<u16>,
}

impl D11 {
    pub fn nuevo(t: Tarjeta, chip: Chip, radio: Nucleo) -> D11 {
        D11 { t, chip, radio, detenida: Cell::new(0), seguidas: Cell::new(0), perdido: Cell::new(false), tipo_fisica: Cell::new(0), rev_fisica: Cell::new(0), lectura_radio: Cell::new(0x80) }
    }

    pub fn rev(&self) -> u8 {
        self.radio.rev
    }

    // --- Registros ---

    pub fn r16(&self, d: usize) -> u16 {
        self.t.regs.leer16(d)
    }

    pub fn w16(&self, d: usize, v: u16) {
        self.t.regs.escribir16(d, v);
    }

    pub fn r32(&self, d: usize) -> u32 {
        self.t.regs.leer32(d)
    }

    pub fn w32(&self, d: usize, v: u32) {
        self.t.regs.escribir32(d, v);
    }

    /// Quita los bits que no estén en `deja` y pone `pone`.
    pub fn ms16(&self, d: usize, deja: u16, pone: u16) {
        self.w16(d, (self.r16(d) & deja) | pone);
    }

    pub fn ms32(&self, d: usize, deja: u32, pone: u32) {
        self.w32(d, (self.r32(d) & deja) | pone);
    }

    /// El chip ya no contesta: la tarjeta se quitó o su enlace cayó.
    pub fn ausente(&self) -> bool {
        if !self.perdido.get() && self.r32(MACCTL) == u32::MAX {
            self.perdido.set(true);
        }
        self.perdido.get()
    }

    // --- Memoria compartida ---

    fn apuntar(&self, donde: u16, d: u16) {
        self.w32(SHM_CONTROL, u32::from(donde) << 16 | u32::from(d));
    }

    pub fn shm16(&self, donde: u16, d: u16) -> u16 {
        let mut d = d;
        if donde == SHM_COMPARTIDA {
            if d & 2 != 0 {
                self.apuntar(donde, d >> 2);
                return self.r16(SHM_DATO_DESFASADO);
            }
            d >>= 2;
        }
        self.apuntar(donde, d);
        self.r16(SHM_DATO)
    }

    pub fn shm32(&self, donde: u16, d: u16) -> u32 {
        let mut d = d;
        if donde == SHM_COMPARTIDA {
            if d & 2 != 0 {
                self.apuntar(donde, d >> 2);
                let bajo = self.r16(SHM_DATO_DESFASADO);
                self.apuntar(donde, (d >> 2).wrapping_add(1));
                return u32::from(bajo) | u32::from(self.r16(SHM_DATO)) << 16;
            }
            d >>= 2;
        }
        self.apuntar(donde, d);
        self.r32(SHM_DATO)
    }

    pub fn poner_shm16(&self, donde: u16, d: u16, v: u16) {
        let mut d = d;
        if donde == SHM_COMPARTIDA {
            if d & 2 != 0 {
                self.apuntar(donde, d >> 2);
                self.w16(SHM_DATO_DESFASADO, v);
                return;
            }
            d >>= 2;
        }
        self.apuntar(donde, d);
        self.w16(SHM_DATO, v);
    }

    pub fn poner_shm32(&self, donde: u16, d: u16, v: u32) {
        let mut d = d;
        if donde == SHM_COMPARTIDA {
            if d & 2 != 0 {
                self.apuntar(donde, d >> 2);
                self.w16(SHM_DATO_DESFASADO, v as u16);
                self.apuntar(donde, (d >> 2).wrapping_add(1));
                self.w16(SHM_DATO, (v >> 16) as u16);
                return;
            }
            d >>= 2;
        }
        self.apuntar(donde, d);
        self.w32(SHM_DATO, v);
    }

    pub fn leer_compartida(&self, d: u16) -> u16 {
        self.shm16(SHM_COMPARTIDA, d)
    }

    pub fn escribir_compartida(&self, d: u16, v: u16) {
        self.poner_shm16(SHM_COMPARTIDA, d, v);
    }

    pub fn banderas(&self) -> u64 {
        u64::from(self.leer_compartida(shm::ANFITRION_3)) << 32
            | u64::from(self.leer_compartida(shm::ANFITRION_2)) << 16
            | u64::from(self.leer_compartida(shm::ANFITRION_1))
    }

    pub fn poner_banderas(&self, v: u64) {
        self.escribir_compartida(shm::ANFITRION_1, v as u16);
        self.escribir_compartida(shm::ANFITRION_2, (v >> 16) as u16);
        self.escribir_compartida(shm::ANFITRION_3, (v >> 32) as u16);
    }

    pub fn bandera(&self, bit: u64, si: bool) {
        let v = self.banderas();
        self.poner_banderas(if si { v | bit } else { v & !bit });
    }

    /// La memoria de plantillas (balizas y direcciones propias).
    pub fn plantilla(&self, d: u16, mut v: u32) {
        if self.r32(MACCTL) & MAC_BIG_ENDIAN != 0 {
            v = v.swap_bytes();
        }
        self.w32(RAM_CONTROL, u32::from(d));
        self.w32(RAM_DATO, v);
    }

    /// Una entrada del filtro de direcciones: 0 la propia, 3 la del punto.
    pub fn filtro(&self, entrada: u16, mac: &[u8; 6]) {
        self.w16(FILTRO_CONTROL, entrada | 0x20);
        for par in mac.chunks_exact(2) {
            self.w16(FILTRO_DATO, u16::from_le_bytes([par[0], par[1]]));
        }
    }

    pub fn direcciones(&self, mac: &[u8; 6], bssid: &[u8; 6]) {
        self.filtro(3, bssid);
        let mut juntas = [0u8; 12];
        juntas[..6].copy_from_slice(mac);
        juntas[6..].copy_from_slice(bssid);
        for (i, p) in juntas.chunks_exact(4).enumerate() {
            self.plantilla(0x20 + 4 * i as u16, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        }
        self.filtro(0, mac);
    }

    // --- Capa física y radio ---

    fn contar_escritura(&self, leer: usize) {
        let n = self.seguidas.get().saturating_add(1);
        if n > SEGUIDAS {
            let _ = self.r16(leer);
            self.seguidas.set(1);
        } else {
            self.seguidas.set(n);
        }
    }

    pub fn fis(&self, reg: u16) -> u16 {
        self.seguidas.set(0);
        self.w16(FISICA_CONTROL, reg);
        self.r16(FISICA_DATO)
    }

    pub fn pon_fis(&self, reg: u16, v: u16) {
        self.contar_escritura(VERSION_FISICA);
        self.w16(FISICA_CONTROL, reg);
        self.w16(FISICA_DATO, v);
    }

    pub fn fis_ms(&self, reg: u16, deja: u16, pone: u16) {
        let v = self.fis(reg);
        self.pon_fis(reg, (v & deja) | pone);
    }

    pub fn fis_y(&self, reg: u16, deja: u16) {
        self.fis_ms(reg, deja, 0);
    }

    pub fn fis_o(&self, reg: u16, pone: u16) {
        self.fis_ms(reg, 0xFFFF, pone);
    }

    /// Por dónde se llega a la radio: los núcleos 22 y desde el 24 tienen sus
    /// propios registros.
    fn puerta_de_la_radio(&self) -> (usize, usize) {
        if self.rev() >= 24 || self.rev() == 22 { (RADIO_MODERNA, RADIO_MODERNA_DATO) } else { (RADIO_CONTROL, RADIO_BAJO) }
    }

    pub fn rad(&self, reg: u16) -> u16 {
        self.seguidas.set(0);
        let (control, dato) = self.puerta_de_la_radio();
        self.w16(control, reg | self.lectura_radio.get());
        self.r16(dato)
    }

    pub fn pon_rad(&self, reg: u16, v: u16) {
        self.contar_escritura(VERSION_FISICA);
        let (control, dato) = self.puerta_de_la_radio();
        self.w16(control, reg);
        self.w16(dato, v);
    }

    /// El identificador de la radio: modelo en los bits 12 a 27 y revisión en
    /// los cuatro altos.
    pub fn id_de_radio(&self) -> u32 {
        if self.rev() >= 24 {
            let mut b = [0u32; 3];
            for (i, v) in b.iter_mut().enumerate() {
                self.w16(RADIO_MODERNA, i as u16);
                *v = u32::from(self.r16(RADIO_MODERNA_DATO));
            }
            (b[0] & 0xF) << 28 | (b[2] << 8 | b[1]) << 12 | (b[0] >> 4) & 0xF
        } else {
            self.w16(RADIO_CONTROL, 1);
            let bajo = self.r16(RADIO_BAJO);
            self.w16(RADIO_CONTROL, 1);
            u32::from(bajo) | u32::from(self.r16(RADIO_ALTO)) << 16
        }
    }

    /// Manda al aire una trama de relleno desde la memoria de plantillas, para
    /// que los detectores de la capa física tengan qué medir. `fisica1` es la
    /// segunda palabra de capa física (capas N y LCN) y `aux` el modo de envío.
    pub fn trama_de_prueba(&self, ofdm: bool, fisica1: Option<u16>, aux: u16) {
        let primera: u32 = if ofdm { 0x0002_01CC } else { 0x000B_846E };
        for (i, v) in [primera, 0x00D4_0000, 0, 0x0100_0000, 0].into_iter().enumerate() {
            self.plantilla(i as u16 * 4, v);
        }
        self.w16(ENVIO_SELECCION, 0);
        self.w16(ENVIO_WEP, 0x0100);
        self.w16(ENVIO_FISICA, u16::from(ofdm) | 0x0040);
        if let Some(v) = fisica1 {
            self.w16(ENVIO_FISICA_1, v);
        }
        self.w16(ENVIO_MARCA_0, 0);
        self.w16(ENVIO_MARCA_1, 0);
        self.w16(ENVIO_PUNTERO, 0);
        self.w16(ENVIO_CUENTA, 20);
        self.w16(ENVIO_SELECCION, 0x0826);
        self.w16(ENVIO_CONTROL, 0);
        self.w16(ENVIO_AUX, aux);
        let _ = self.r16(ENVIO_AUX);
        espera::hasta(2_500, || self.r16(ENVIO_ESTADO) & 0x0080 == 0);
        espera::hasta(100, || self.r16(ENVIO_ESTADO) & 0x0400 != 0);
        espera::hasta(100, || self.r16(ESTADO_DE_ESPACIOS) & 0x0100 == 0);
    }

    /// Una tabla de la capa física por sus tres registros: dirección, palabra
    /// alta y palabra baja.
    pub fn apuntar_tabla(&self, puerta: (u16, u16, u16), id: u16, desde: u16) {
        self.pon_fis(puerta.0, id << 10 | desde);
    }

    pub fn poner_tabla16(&self, puerta: (u16, u16, u16), id: u16, desde: u16, datos: &[u16]) {
        self.apuntar_tabla(puerta, id, desde);
        for &v in datos {
            self.pon_fis(puerta.2, v);
        }
    }

    pub fn poner_tabla8(&self, puerta: (u16, u16, u16), id: u16, desde: u16, datos: &[u8]) {
        self.apuntar_tabla(puerta, id, desde);
        for &v in datos {
            self.pon_fis(puerta.2, u16::from(v));
        }
    }

    pub fn poner_tabla32(&self, puerta: (u16, u16, u16), id: u16, desde: u16, datos: &[u32]) {
        self.apuntar_tabla(puerta, id, desde);
        for &v in datos {
            self.pon_fis(puerta.1, (v >> 16) as u16);
            self.pon_fis(puerta.2, v as u16);
        }
    }

    pub fn leer_tabla16(&self, puerta: (u16, u16, u16), id: u16, desde: u16, datos: &mut [u16]) {
        self.apuntar_tabla(puerta, id, desde);
        for v in datos {
            *v = self.fis(puerta.2);
        }
    }

    pub fn leer_tabla32(&self, puerta: (u16, u16, u16), id: u16, desde: u16, datos: &mut [u32]) {
        self.apuntar_tabla(puerta, id, desde);
        for v in datos {
            let bajo = self.fis(puerta.2);
            *v = u32::from(bajo) | u32::from(self.fis(puerta.1)) << 16;
        }
    }

    /// Modifica un registro indirecto de ChipCommon (control del chip,
    /// reguladores o PLL), por su pareja de dirección y dato.
    pub fn cc_indirecto(&self, direccion: u32, indice: u32, deja: u32, pone: u32) -> Result<(), Fallo> {
        let Some(cc) = self.chip.nucleo(broadcom_bus::nucleo::COMUN) else { return Ok(()) };
        self.t.a_nucleo(cc, direccion, indice)?;
        self.t.de_nucleo(cc, direccion)?;
        let v = self.t.de_nucleo(cc, direccion + 4)?;
        self.t.a_nucleo(cc, direccion + 4, (v & deja) | pone)
    }

    /// El encapsulado, del registro de identificación del chip.
    pub fn paquete_del_chip(&self) -> Result<u32, Fallo> {
        let Some(cc) = self.chip.nucleo(broadcom_bus::nucleo::COMUN) else { return Ok(0) };
        Ok((self.t.de_nucleo(cc, 0)? >> 20) & 0xF)
    }

    /// Un registro directo de ChipCommon.
    pub fn cc_marcar(&self, donde: u32, bits: u32) -> Result<(), Fallo> {
        let Some(cc) = self.chip.nucleo(broadcom_bus::nucleo::COMUN) else { return Ok(()) };
        let v = self.t.de_nucleo(cc, donde)?;
        self.t.a_nucleo(cc, donde, v | bits)
    }

    /// Como `cc_marcar`, pero dejando solo los bits de `deja`.
    pub fn cc_ms(&self, donde: u32, deja: u32, pone: u32) -> Result<(), Fallo> {
        let Some(cc) = self.chip.nucleo(broadcom_bus::nucleo::COMUN) else { return Ok(()) };
        let v = self.t.de_nucleo(cc, donde)?;
        self.t.a_nucleo(cc, donde, (v & deja) | pone)
    }

    /// El divisor del reloj de la red, que cambia con el reloj de la MAC.
    pub fn frecuencia_de_la_mac(&self, divisor: u32) {
        self.w16(TSF_FRACCION_BAJA, divisor as u16);
        self.w16(TSF_FRACCION_ALTA, (divisor >> 16) as u16);
    }

    pub fn rad_ms(&self, reg: u16, deja: u16, pone: u16) {
        let v = self.rad(reg);
        self.pon_rad(reg, (v & deja) | pone);
    }

    pub fn rad_y(&self, reg: u16, deja: u16) {
        self.rad_ms(reg, deja, 0);
    }

    pub fn rad_o(&self, reg: u16, pone: u16) {
        self.rad_ms(reg, 0xFFFF, pone);
    }

    /// Mientras se toca la radio, el microcódigo no la mueve.
    pub fn candado_radio(&self, si: bool) {
        if si {
            self.ms32(MACCTL, !0, MAC_CANDADO_RADIO);
            let _ = self.r32(MACCTL);
            espera::pausa_us(10);
        } else {
            let _ = self.r16(VERSION_FISICA);
            self.ms32(MACCTL, !MAC_CANDADO_RADIO, 0);
        }
    }

    // --- El reloj de la red ---

    pub fn tsf(&self) -> u64 {
        // La baja primero: el chip congela la alta.
        let bajo = self.r32(TSF_BAJO);
        u64::from(self.r32(TSF_ALTO)) << 32 | u64::from(bajo)
    }

    pub fn poner_intervalo(&self, intervalo: u16) {
        self.ms32(MACCTL, !0, MAC_DETENER_TBTT);
        let _ = self.r32(MACCTL);
        self.w32(CFP_REPETICION, u32::from(intervalo) << 16);
        self.w32(CFP_INICIO, u32::from(intervalo) << 10);
        self.ms32(MACCTL, !MAC_DETENER_TBTT, 0);
        let _ = self.r32(MACCTL);
    }

    pub fn pre_tbtt(&self, us: u16) {
        self.escribir_compartida(shm::PRE_TBTT, us);
        self.w16(CFP_PRETBTT, us);
    }

    pub fn adelanto_cfp(&self, us: u16) {
        self.w16(CFP_PRETBTT, us);
    }

    /// El tiempo de ranura, en µs: 9 corta, 20 larga.
    pub fn ranura(&self, us: u16) {
        self.w16(RANURA, 510u16.saturating_add(us));
    }

    pub fn retardo_de_encendido(&self, us: u16) {
        self.w16(RETARDO_ENCENDIDO, us);
    }

    /// La tecla o el interruptor de la radio.
    pub fn radio_apagada_por_interruptor(&self) -> bool {
        self.r32(RADIO_INTERRUPTOR) & (1 << 16) != 0
    }

    pub fn capacidad_mac(&self) -> u32 {
        self.r32(CAPACIDAD_MAC)
    }

    // --- Detener y soltar la MAC ---

    /// El microcódigo termina lo que está haciendo y se queda quieto. Se
    /// encadena: hace falta un `soltar` por cada `detener`.
    pub fn detener(&self) -> Result<(), Fallo> {
        let veces = self.detenida.get();
        self.detenida.set(veces.saturating_add(1));
        if veces != 0 {
            return Ok(());
        }
        self.despierta();
        self.ms32(MACCTL, !MAC_HABILITADA, 0);
        let _ = self.r32(MACCTL);
        if !espera::hasta(40_000, || self.r32(MOTIVO_IRQ) & irq::MAC_DETENIDA != 0) {
            if self.ausente() {
                return Err(Fallo::ausente("la tarjeta Broadcom"));
            }
            return Err(Fallo::plazo(&format!("la MAC no se detuvo (estado del microcódigo {})", self.leer_compartida(shm::ESTADO_MICRO))));
        }
        Ok(())
    }

    pub fn soltar(&self) {
        let veces = self.detenida.get().saturating_sub(1);
        self.detenida.set(veces);
        if veces == 0 {
            self.ms32(MACCTL, !0, MAC_HABILITADA);
            self.w32(MOTIVO_IRQ, irq::MAC_DETENIDA);
            let _ = self.r32(MACCTL);
            let _ = self.r32(MOTIVO_IRQ);
            self.despierta();
        }
    }

    /// Con la MAC detenida hace `f`.
    pub fn quieta<T>(&self, f: impl FnOnce() -> T) -> Result<T, Fallo> {
        let detenida = self.detener();
        let r = f();
        self.soltar();
        detenida.map(|()| r)
    }

    /// El chip queda despierto: el ahorro se hace con tramas, no apagándolo.
    pub fn despierta(&self) {
        let v = (self.r32(MACCTL) & !MAC_AHORRO_PROPIO) | MAC_DESPIERTA;
        self.w32(MACCTL, v);
        let _ = self.r32(MACCTL);
        // Que el microcódigo salga de su sueño.
        espera::hasta(1_000, || self.leer_compartida(shm::ESTADO_MICRO) != 4);
    }

    // --- Reinicios ---

    // Los bits propios del núcleo se nombran como en TMSLOW; en el bus AI son
    // los mismos en IOCTL, sin desplazar, y el reset va aparte.
    fn tmslow(&self) -> Result<u32, Fallo> {
        if self.chip.sb {
            return self.t.de_nucleo(self.radio, placa::SB_TMSLOW);
        }
        let v = self.chip.marcas(&self.t, self.radio);
        self.t.volver()?;
        Ok(v? << 16)
    }

    fn poner_tmslow(&self, v: u32) -> Result<(), Fallo> {
        if self.chip.sb {
            self.t.a_nucleo(self.radio, placa::SB_TMSLOW, v)?;
            return self.tmslow().map(drop);
        }
        let r = self.chip.poner_marcas(&self.t, self.radio, v >> 16);
        self.t.volver()?;
        r
    }

    pub fn marcas_del_nucleo(&self, deja: u32, pone: u32) -> Result<(), Fallo> {
        let v = self.tmslow()?;
        self.poner_tmslow((v & deja) | pone)
    }

    pub fn tmshigh(&self) -> Result<u32, Fallo> {
        if self.chip.sb {
            return self.t.de_nucleo(self.radio, placa::SB_TMSHIGH);
        }
        let v = self.chip.estado(&self.t, self.radio);
        self.t.volver()?;
        Ok(v? << 16)
    }

    /// Pide (o suelta) el reloj rápido por el registro de relojes del núcleo, en
    /// los chips con gestor de energía del bus AI.
    pub fn reloj_del_nucleo(&self, rapido: bool) -> Result<(), Fallo> {
        if self.chip.sb {
            return Ok(());
        }
        if !rapido {
            self.ms32(RELOJ_ESTADO, !CCS_FORCEHT, 0);
            return Ok(());
        }
        self.ms32(RELOJ_ESTADO, !0, CCS_FORCEHT);
        espera::pausa_us(64);
        if !espera::hasta(15_000, || self.r32(RELOJ_ESTADO) & CCS_HTAVAIL != 0) {
            return Err(Fallo::plazo(&alloc::format!(
                "el reloj rápido del núcleo 802.11 no llega (clk_ctl_st {:#010x})",
                self.r32(RELOJ_ESTADO)
            )));
        }
        Ok(())
    }

    /// Pide los PLL del núcleo y de la capa física (bus AI).
    fn pll_de_la_fisica(&self) -> Result<(), Fallo> {
        let (pide, hay) = if self.chip.id == 0x4313 {
            (CCS_PIDE_HT | CCS_PIDE_PLL_NUCLEO | CCS_PIDE_PLL_FISICA, CCS_HTAVAIL)
        } else {
            (CCS_PIDE_PLL_NUCLEO | CCS_PIDE_PLL_FISICA, CCS_HAY_PLL_NUCLEO | CCS_HAY_PLL_FISICA)
        };
        self.ms32(RELOJ_ESTADO, !0, pide);
        if !espera::hasta(100_000, || self.r32(RELOJ_ESTADO) & hay == hay) {
            return Err(Fallo::plazo(&alloc::format!(
                "los PLL de la capa física no arrancan (clk_ctl_st {:#010x})",
                self.r32(RELOJ_ESTADO)
            )));
        }
        Ok(())
    }

    /// Apaga el núcleo entero.
    pub fn apagar_nucleo(&self) -> Result<(), Fallo> {
        let r = self.chip.apagar(&self.t, self.radio, 0, 0);
        self.t.volver()?;
        r
    }

    /// Reinicia el núcleo con la capa física en reset y la saca de él.
    pub fn reiniciar_nucleo(&self, modo_g: bool) -> Result<(), Fallo> {
        // Tras un reinicio la MAC está detenida: detenerla no espera a nadie
        // hasta que quien la puso en marcha la suelte.
        self.detenida.set(1);
        if !self.chip.sb {
            return self.reiniciar_nucleo_ai(modo_g);
        }
        self.apagar_nucleo()?;
        let mut marcas = TMS_RELOJ_FISICA | TMS_RESET_FISICA | if modo_g { TMS_MODO_G } else { 0 };
        if self.tipo_fisica.get() == TIPO_N {
            marcas |= TMS_ANCHO_20;
        }
        self.poner_tmslow(TMS_RESET | TMS_RELOJ | TMS_FORZAR | marcas)?;
        if self.tmshigh()? & 1 != 0 {
            self.t.a_nucleo(self.radio, placa::SB_TMSHIGH, 0)?;
        }
        let estado = self.t.de_nucleo(self.radio, SB_IMSTATE)?;
        if estado & IMSTATE_ERRORES != 0 {
            self.t.a_nucleo(self.radio, SB_IMSTATE, estado & !IMSTATE_ERRORES)?;
        }
        self.poner_tmslow(TMS_RELOJ | TMS_FORZAR | marcas)?;
        self.poner_tmslow(TMS_RELOJ | marcas)?;
        // El PLL tarda en arrancar.
        espera::pausa_ms(2);
        let v = (self.tmslow()? & !(TMS_RESET_FISICA | TMS_RELOJ_FISICA)) | TMS_FORZAR;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        let v = (self.tmslow()? & !TMS_FORZAR) | TMS_RELOJ_FISICA;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        if self.ausente() {
            return Err(Fallo::ausente("la tarjeta Broadcom"));
        }
        // La parte analógica queda encendida.
        self.w16(FISICA_0, 0);
        let v = (self.r32(MACCTL) & !MAC_MODO_G) | if modo_g { MAC_MODO_G } else { 0 } | MAC_IHR;
        self.w32(MACCTL, v);
        Ok(())
    }

    /// El reinicio en el bus AI: la envoltura del núcleo, el reset de la capa
    /// física y los PLL.
    fn reiniciar_nucleo_ai(&self, modo_g: bool) -> Result<(), Fallo> {
        let activo = self.chip.activo(&self.t, self.radio);
        self.t.volver()?;
        if activo? {
            self.reloj_del_nucleo(true)?;
        }
        let marcas = (TMS_RELOJ_FISICA | if modo_g { TMS_MODO_G } else { 0 }) >> 16;
        let r = self.chip.reiniciar(&self.t, self.radio, marcas, marcas, marcas);
        self.t.volver()?;
        r?;
        if self.ausente() {
            return Err(Fallo::ausente("la tarjeta Broadcom"));
        }
        self.w32(MACCTL, MAC_IHR | MAC_DESPIERTA);
        self.reloj_del_nucleo(true)?;
        // La secuencia de reset de la capa física; las N de revisión 3 y 4
        // reinician además su PLL.
        if self.tipo_fisica.get() == TIPO_N && matches!(self.rev_fisica.get(), 3 | 4) {
            self.marcas_del_nucleo(!TMS_ANCHO, TMS_ANCHO_20)?;
            espera::pausa_us(1);
            self.reiniciar_pll_de_la_fisica()?;
            self.marcas_del_nucleo(!0, TMS_RESET_FISICA | TMS_RELOJ_FISICA)?;
        } else {
            self.marcas_del_nucleo(!TMS_ANCHO, TMS_RESET_FISICA | TMS_RELOJ_FISICA | TMS_ANCHO_20)?;
        }
        espera::pausa_us(2);
        self.marcas_del_nucleo(!TMS_RESET_FISICA, TMS_FORZAR)?;
        espera::pausa_us(1);
        self.marcas_del_nucleo(!TMS_FORZAR, 0)?;
        espera::pausa_us(1);
        self.pll_de_la_fisica()?;
        let v = (self.r32(MACCTL) & !MAC_MODO_G) | if modo_g { MAC_MODO_G } else { 0 } | MAC_IHR;
        self.w32(MACCTL, v);
        Ok(())
    }

    /// El PLL de la capa física, por el registro de control del chip.
    fn reiniciar_pll_de_la_fisica(&self) -> Result<(), Fallo> {
        let Some(cc) = self.chip.nucleo(broadcom_bus::nucleo::COMUN) else { return Ok(()) };
        self.t.a_nucleo(cc, CC_CHIPCTL_DIRECCION, 0)?;
        for v in [0, 4, 0] {
            let antes = self.t.de_nucleo(cc, CC_CHIPCTL_DATO)? & !4;
            self.t.a_nucleo(cc, CC_CHIPCTL_DATO, antes | v)?;
            espera::pausa_us(1);
        }
        Ok(())
    }

    pub fn analogica(&self, encendida: bool) {
        self.w16(FISICA_0, if encendida { 0 } else { 0xF4 });
    }

    /// La capa física vuelve a reset (con la radio apagada) y sale.
    pub fn reiniciar_fisica(&self) -> Result<(), Fallo> {
        let v = (self.tmslow()? & !TMS_MODO_G) | TMS_RESET_FISICA | TMS_FORZAR;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        let v = self.tmslow()? & !TMS_FORZAR;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        let v = (self.tmslow()? & !(TMS_RESET_FISICA | TMS_RELOJ_FISICA)) | TMS_FORZAR;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        let v = (self.tmslow()? & !TMS_FORZAR) | TMS_RELOJ_FISICA;
        self.poner_tmslow(v)?;
        espera::pausa_ms(1);
        Ok(())
    }

    // --- Microcódigo y valores iniciales ---

    /// Borra la memoria, carga el microcódigo (y el del cifrado) y lo arranca.
    /// Contesta su versión, parche, fecha y hora.
    pub fn cargar_microcodigo(&self, micro: &[u8], al_reves: bool, pcm: Option<&[u8]>) -> Result<[u16; 4], Fallo> {
        self.ms32(MACCTL, !0, MAC_PSM_A_CERO);
        for d in 0..64 {
            self.poner_shm16(SHM_BORRADOR, d, 0);
        }
        for d in (0..4096).step_by(2) {
            self.escribir_compartida(d, 0);
        }
        self.apuntar(SHM_MICROCODIGO | SHM_AUTOINC_ESCRIBIR, 0);
        for p in micro.chunks_exact(4) {
            let p = [p[0], p[1], p[2], p[3]];
            self.w32(SHM_DATO, if al_reves { u32::from_le_bytes(p) } else { u32::from_be_bytes(p) });
            espera::pausa_us(10);
        }
        if let Some(pcm) = pcm {
            // El motor de cifrado tiene su memoria en la región de registros.
            self.apuntar(SHM_HW, 0x01EA);
            self.w32(SHM_DATO, 0x0000_4000);
            self.apuntar(SHM_HW, 0x01EB);
            for p in pcm.chunks_exact(4) {
                self.w32(SHM_DATO, u32::from_be_bytes([p[0], p[1], p[2], p[3]]));
                espera::pausa_us(10);
            }
        }
        self.w32(MOTIVO_IRQ, !0);
        self.ms32(MACCTL, !MAC_PSM_A_CERO, MAC_PSM_CORRE);
        // El microcódigo avisa que arrancó quedando detenido.
        if !espera::hasta(1_000_000, || self.r32(MOTIVO_IRQ) == irq::MAC_DETENIDA) {
            self.ms32(MACCTL, !MAC_PSM_CORRE, 0);
            return Err(Fallo::plazo(&format!("el microcódigo no arrancó (causas {:#010x})", self.r32(MOTIVO_IRQ))));
        }
        let _ = self.r32(MOTIVO_IRQ);
        Ok([
            self.leer_compartida(shm::REV_MICRO),
            self.leer_compartida(shm::PARCHE_MICRO),
            self.leer_compartida(shm::FECHA_MICRO),
            self.leer_compartida(shm::HORA_MICRO),
        ])
    }

    /// Escribe una tabla de valores iniciales: registros con su valor de 16 o
    /// 32 bits.
    /// Reparte la memoria de envío entre las colas como lo espera el
    /// microcódigo de `brcm/`, y se lo dice.
    pub fn repartir_colas(&self) {
        // Bloques de 256 bytes por cola: fondo, normal, video, voz, grupo y ATIM.
        let bloques: [u16; 6] = if self.rev() == 24 { [9, 58, 22, 14, 14, 5] } else { [20, 192, 192, 21, 17, 5] };
        let mut inicio = 6u16;
        for (cola, &n) in bloques.iter().enumerate() {
            let ultimo = inicio + n - 1;
            let orden = 0x8000 | (cola as u16) << 8;
            self.w16(ORDEN_DE_COLA, orden);
            self.w16(COLA_DEFINICION, (inicio & 0xFF) | (ultimo & 0xFF) << 8);
            self.w16(COLA_DEFINICION_ALTA, (inicio >> 8 & 1) | (ultimo >> 8 & 1) << 8);
            self.w16(ORDEN_DE_COLA, orden);
            inicio += n;
        }
        let [fondo, normal, video, voz, grupo, atim] = bloques;
        for (i, v) in [normal, video, voz << 8 | fondo, atim << 8 | grupo].into_iter().enumerate() {
            self.escribir_compartida(shm::TAMANO_COLAS + 2 * i as u16, v);
        }
    }

    pub fn valores_iniciales(&self, tabla: &[(u16, u32, bool)]) {
        for &(d, v, ancho32) in tabla {
            if ancho32 {
                self.w32(usize::from(d), v);
            } else {
                self.w16(usize::from(d), v as u16);
            }
        }
    }

    // --- Patillas ---

    pub fn patillas_al_microcodigo(&self, amplificador_por_gpio: bool) -> Result<(), Fallo> {
        self.ms32(MACCTL, !MAC_GPOUT, 0);
        self.ms16(GPIO_MASCARA, !0, 0x000F);
        let (mut mascara, mut valor) = (0x1Fu32, 0x0Fu32);
        if self.chip.id == 0x4301 {
            mascara |= 0x60;
            valor |= 0x60;
        }
        if amplificador_por_gpio {
            // El amplificador lo maneja el microcódigo por la patilla 9.
            self.ms16(GPIO_MASCARA, !0, 0x0200);
            mascara |= 0x0200;
            valor |= 0x0200;
        }
        placa::patillas(&self.t, &self.chip, mascara, valor)
    }

    pub fn soltar_patillas(&self) -> Result<(), Fallo> {
        placa::patillas(&self.t, &self.chip, !0, 0)
    }

    /// Los bytes en la memoria compartida, de a dos.
    pub fn a_compartida(&self, d: u16, datos: &[u8]) {
        for (i, p) in datos.chunks(2).enumerate() {
            let v = u16::from_le_bytes([p[0], p.get(1).copied().unwrap_or(0)]);
            self.escribir_compartida(d.wrapping_add(2 * i as u16), v);
        }
    }

    /// Lee varios registros seguidos para el diario.
    pub fn estado(&self) -> Vec<u32> {
        [MACCTL, MOTIVO_IRQ, MASCARA_IRQ].iter().map(|&d| self.r32(d)).collect()
    }
}
