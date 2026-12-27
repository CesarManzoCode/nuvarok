//! El motor UVD (decodificación; en Polaris y VegaM también codifica HEVC):
//! su microcódigo en memoria de video, el arranque de cada generación (3.1 en
//! Southern Islands, 4.2 en Sea Islands, 5.0 en Tonga, 6 en el resto de
//! Volcanic Islands), sus anillos, el reinicio y lo que se guarda al dormir.
//! Cada entrega se espera aquí mismo: nunca hay más de una en vuelo.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use controlador::{Causa, Firmware, espera};

use super::memoria::{Anillo, Valla, Zona};
use crate::chip::Chip;
use crate::memoria::Gmc;
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;

const SRBM_SOFT_RESET: u32 = 0x398;
const SRBM_UVD: u32 = 0x4_0000;
const GB_ADDR_CONFIG: u32 = 0x263e;

const UDEC_ADDR_CONFIG: u32 = 0x3bd3;
const UDEC_DB_ADDR_CONFIG: u32 = 0x3bd4;
const UDEC_DBW_ADDR_CONFIG: u32 = 0x3bd5;
const GPCOM_CMD: u32 = 0x3bc3;
const GPCOM_DATA0: u32 = 0x3bc4;
const GPCOM_DATA1: u32 = 0x3bc5;
const ENGINE_CNTL: u32 = 0x3bc6;
const NO_OP: u32 = 0x3bff;
const ENC_BASE_LO: u32 = 0x3c26;
const ENC_BASE_HI: u32 = 0x3c27;
const ENC_SIZE: u32 = 0x3c28;
const ENC_RPTR: u32 = 0x3c29;
const ENC_WPTR: u32 = 0x3c2a;
const RBC_IB_64BIT_HIGH: u32 = 0x3c66;
const RBC_IB_64BIT_LOW: u32 = 0x3c67;
const RBC_RB_64BIT_HIGH: u32 = 0x3c68;
const RBC_RB_64BIT_LOW: u32 = 0x3c69;
const VCPU_64BIT_HIGH: u32 = 0x3c5e;
const VCPU_64BIT_LOW: u32 = 0x3c5f;
const SEMA_CNTL: u32 = 0x3d00;
const EXT40_ADDR: u32 = 0x3d26;
const CTX_INDEX: u32 = 0x3d28;
const CTX_DATA: u32 = 0x3d29;
const CGC_GATE: u32 = 0x3d2a;
const CGC_CTRL: u32 = 0x3d2c;
const GP_SCRATCH4: u32 = 0x3d38;
const LMI_CTRL2: u32 = 0x3d3d;
const MASTINT_EN: u32 = 0x3d40;
const FW_START: u32 = 0x3d47;
const FW_STATUS: u32 = 0x3d57;
const LMI_ADDR_EXT: u32 = 0x3d65;
const LMI_CTRL: u32 = 0x3d66;
const LMI_STATUS: u32 = 0x3d67;
const LMI_SWAP_CNTL: u32 = 0x3d6d;
const MP_SWAP_CNTL: u32 = 0x3d6f;
const MPC_CNTL: u32 = 0x3d77;
const MPC_SET_MUXA0: u32 = 0x3d79;
const MPC_SET_MUXA1: u32 = 0x3d7a;
const MPC_SET_MUXB0: u32 = 0x3d7b;
const MPC_SET_MUXB1: u32 = 0x3d7c;
const MPC_SET_MUX: u32 = 0x3d7d;
const MPC_SET_ALU: u32 = 0x3d7e;
const VCPU_CACHE_OFFSET0: u32 = 0x3d82;
const VCPU_CNTL: u32 = 0x3d98;
const SOFT_RESET: u32 = 0x3da0;
/// En UVD 3 y 4 es la dirección de la tanda; en UVD 6, su VMID.
const RBC_IB_BASE: u32 = 0x3da1;
const RBC_IB_SIZE: u32 = 0x3da2;
const RBC_RB_BASE: u32 = 0x3da3;
const RBC_RB_RPTR: u32 = 0x3da4;
const RBC_RB_WPTR: u32 = 0x3da5;
const RBC_RB_WPTR_CNTL: u32 = 0x3da6;
const RBC_RB_CNTL: u32 = 0x3da9;
const RBC_RB_RPTR_ADDR: u32 = 0x3daa;
const STATUS: u32 = 0x3daf;
const SEMA_TIMEOUT_STATUS: u32 = 0x3db0;
const SEMA_ESPERA_INCOMPLETA: u32 = 0x3db1;
const SEMA_ESPERA_FALLO: u32 = 0x3db2;
const SEMA_SENAL_INCOMPLETA: u32 = 0x3db3;
const CONTEXT_ID: u32 = 0x3dbd;
/// `POWER_STATUS`: la compuerta de energía del bloque.
const POWER_STATUS_V3: u32 = 0x38fc;
const POWER_STATUS_V5: u32 = 0x38c4;
/// Índices del bus interno de contexto.
const IX_LMI_CACHE_CTRL: u32 = 0x9b;
const IX_CGC_MEM_CTRL: u32 = 0xc0;
const IX_CGC_CTRL2: u32 = 0xc1;

const RESET_RBC: u32 = 0x1;
const RESET_LBSI: u32 = 0x2;
const RESET_LMI: u32 = 0x4;
const RESET_VCPU: u32 = 0x8;
const RESET_CSM: u32 = 0x20;
const RESET_CXW: u32 = 0x40;
const RESET_TAP: u32 = 0x80;
const RESET_LMI_UMC: u32 = 0x2000;
const ATASCAR_UMC: u32 = 1 << 8;
const VCPU_RELOJ: u32 = 1 << 9;
const INT_VCPU: u32 = 1 << 1;
const INT_SISTEMA: u32 = 1 << 2;
const INFORMA_VCPU: u32 = 1 << 1;
const OCUPADO: u32 = 1 << 2;
const RBC_QUIETO: u32 = 0x1101_0101;
const CGC_DINAMICO: u32 = 1;
const CGC_RETARDOS: u32 = 0x7c0 | 0x3c;
const CGC_MODOS: u32 = 0x7fff_f800;
const FW_OCUPADO: u32 = 0x1;
const FW_HECHO: u32 = 0x100;
const FW_PASA: u32 = 0x1_0000;

const HEVC_NADA: u32 = 0;
const HEVC_FIN: u32 = 1;
const HEVC_VALLA: u32 = 3;
const HEVC_AVISO: u32 = 4;
const HEVC_TANDA_VM: u32 = 0x102;

const PILA: u64 = 200 * 1024;
const MONTON: u64 = 256 * 1024;
const POR_SESION: u64 = 50 * 1024;
/// Las sesiones que se le reservan al microcódigo.
pub const SESIONES: u32 = 10;
/// Donde empieza el código dentro de su zona.
const SALTO: u64 = 256;
const PALABRAS_ANILLO: u32 = 1024;
const TANDA: u64 = 16 * 1024;
const PLAZO_US: u64 = 2_000_000;
/// Antes de UVD 5 todo va con direcciones de 28 bits dentro de un segmento.
const SEGMENTO: u64 = 256 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Generacion {
    V3,
    V4,
    V5,
    V6,
}

/// La generación de UVD del chip, o `None` si no lo tiene.
pub fn generacion(chip: Chip) -> Option<Generacion> {
    match chip {
        Chip::Tahiti | Chip::Pitcairn | Chip::Verde | Chip::Oland => Some(Generacion::V3),
        Chip::Bonaire | Chip::Hawaii | Chip::Kaveri | Chip::Kabini | Chip::Mullins => Some(Generacion::V4),
        Chip::Tonga => Some(Generacion::V5),
        Chip::Fiji | Chip::Carrizo | Chip::Stoney => Some(Generacion::V6),
        Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM => Some(Generacion::V6),
        _ => None,
    }
}

/// Si es Polaris o VegaM (UVD 6.3).
pub fn es_polaris(chip: Chip) -> bool {
    matches!(chip, Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM)
}

/// Las órdenes que UVD ejecuta: escrituras de registros.
#[derive(Default)]
pub struct Tanda {
    palabras: Vec<u32>,
}

impl Tanda {
    fn registro(&mut self, registro: u32, valor: u32) {
        self.palabras.extend_from_slice(&[registro & 0xffff, valor]);
    }

    /// Le da al motor un búfer con su papel.
    pub fn bufer(&mut self, papel: u32, direccion: u64) {
        self.registro(GPCOM_DATA0, direccion as u32);
        self.registro(GPCOM_DATA1, (direccion >> 32) as u32);
        self.registro(GPCOM_CMD, papel << 1);
    }

    /// Arranca el trabajo con lo entregado.
    pub fn arrancar(&mut self) {
        self.registro(ENGINE_CNTL, 1);
    }
}

struct Codificador {
    anillo: Anillo,
    valla: Valla,
    tanda: Zona,
}

pub struct Uvd {
    chip: Chip,
    generacion: Generacion,
    /// Código, montón, pila y sesiones del procesador de UVD.
    vcpu: Zona,
    codigo: Vec<u8>,
    /// Lo que ocupa el código en el mapa del procesador.
    largo_codigo: u64,
    clave: u32,
    /// Mayor, menor y familia de la versión del microcódigo.
    version: (u32, u32, u32),
    anillo: Anillo,
    valla: Valla,
    tanda: Zona,
    codificador: Option<Codificador>,
    en_marcha: bool,
    guardado: Option<Vec<u8>>,
}

impl Uvd {
    /// Carga el microcódigo y reserva su memoria; no enciende nada.
    pub fn preparar(gmc: &mut Gmc, chip: Chip, firmware: &Firmware) -> Result<Uvd, Fallo> {
        let generacion = generacion(chip).ok_or_else(|| Fallo::no_soportado("este chip no tiene UVD"))?;
        let micro = Microcodigo::leer(firmware, chip, "uvd")?;
        let codigo: Vec<u8> = micro.palabras().flat_map(|p| p.to_le_bytes()).collect();
        // Mayor, menor y familia, como los numera AMD.
        let version = (micro.version >> 24, (micro.version >> 8) & 0xff, micro.version & 0xff);
        if matches!(chip, Chip::Polaris10 | Chip::Polaris11) && (version.0, version.1) < (1, 66) {
            return Err(Fallo::no_soportado("el microcódigo de UVD de Polaris 10 y 11 tiene que ser 1.66 o más nuevo"));
        }
        let entero = (codigo.len() as u64 + 8).next_multiple_of(4096);
        let largo_codigo = entero - SALTO;
        let bytes = entero + PILA + MONTON + POR_SESION * u64::from(SESIONES);
        // La comprobación de Southern Islands lee su clave de la propia imagen.
        let clave = if generacion == Generacion::V3 { clave_de_firma(&codigo)? } else { 0 };
        let vcpu = Zona::nueva(gmc, bytes, 4096)?;
        if generacion < Generacion::V5 && vcpu.direccion() / SEGMENTO != (vcpu.direccion() + bytes - 1) / SEGMENTO {
            vcpu.soltar(gmc)?;
            return Err(Fallo::no_soportado("la memoria de UVD quedó a caballo de dos segmentos de 256 MiB"));
        }
        vcpu.escribir(gmc, 0, &codigo).con("copiando el microcódigo de UVD")?;
        let codificador = if es_polaris(chip) && version >= (1, 130, 16) {
            Some(Codificador {
                anillo: Anillo::nuevo(gmc, PALABRAS_ANILLO)?,
                valla: Valla::nueva(gmc)?,
                tanda: Zona::nueva(gmc, TANDA, 4096)?,
            })
        } else {
            None
        };
        Ok(Uvd {
            chip,
            generacion,
            vcpu,
            codigo,
            largo_codigo,
            clave,
            version,
            anillo: Anillo::nuevo(gmc, PALABRAS_ANILLO)?,
            valla: Valla::nueva(gmc)?,
            tanda: Zona::nueva(gmc, TANDA, 4096)?,
            codificador,
            en_marcha: false,
            guardado: None,
        })
    }

    pub fn generacion(&self) -> Generacion {
        self.generacion
    }

    pub fn en_marcha(&self) -> bool {
        self.en_marcha
    }

    pub fn codifica(&self) -> bool {
        self.codificador.is_some()
    }

    pub fn version(&self) -> (u32, u32, u32) {
        self.version
    }

    /// Si la decodificación de H.264 lleva su contexto en un búfer aparte.
    pub fn contexto_aparte(&self) -> bool {
        es_polaris(self.chip)
    }

    /// Antes de UVD 5 cada búfer tiene que caber en un segmento de 256 MiB, y
    /// el mensaje en el mismo que el microcódigo.
    pub fn comprobar(&self, direccion: u64, largo: u64, con_el_codigo: bool, que: &str) -> Result<(), Fallo> {
        if self.generacion >= Generacion::V5 {
            return Ok(());
        }
        let fin = direccion.saturating_add(largo.max(1) - 1);
        if direccion / SEGMENTO != fin / SEGMENTO {
            return Err(Fallo::no_soportado(&format!("UVD: {que} cruza un límite de 256 MiB ({direccion:#x})")));
        }
        if con_el_codigo && direccion / SEGMENTO != self.vcpu.direccion() / SEGMENTO {
            return Err(Fallo::no_soportado(&format!(
                "UVD: {que} ({direccion:#x}) no está en el segmento de 256 MiB del microcódigo"
            )));
        }
        Ok(())
    }

    fn ctx_leer(mmio: &Mmio, indice: u32) -> u32 {
        mmio.escribir(CTX_INDEX, indice);
        mmio.leer(CTX_DATA)
    }

    fn ctx_escribir(mmio: &Mmio, indice: u32, valor: u32) {
        mmio.escribir(CTX_INDEX, indice);
        mmio.escribir(CTX_DATA, valor);
    }

    /// Dice al procesador de UVD dónde están su código, montón, pila y
    /// sesiones.
    fn memoria_del_procesador(&self, mmio: &Mmio) {
        let base = self.vcpu.direccion();
        let pila = PILA + POR_SESION * u64::from(SESIONES);
        if self.generacion < Generacion::V5 {
            let mut desde = (base + SALTO) >> 3;
            for (n, largo) in [self.largo_codigo >> 3, MONTON >> 3, pila >> 3].into_iter().enumerate() {
                mmio.escribir(VCPU_CACHE_OFFSET0 + 2 * n as u32, desde as u32);
                mmio.escribir(VCPU_CACHE_OFFSET0 + 2 * n as u32 + 1, largo as u32);
                desde += largo;
            }
            let altos = ((base >> 28) & 0xf) as u32;
            mmio.escribir(LMI_ADDR_EXT, (altos << 12) | altos);
            mmio.escribir(EXT40_ADDR, ((base >> 32) & 0xff) as u32 | (0x9 << 16) | (1 << 31));
        } else {
            mmio.escribir(VCPU_64BIT_LOW, base as u32);
            mmio.escribir(VCPU_64BIT_HIGH, (base >> 32) as u32);
            let mut desde = SALTO;
            for (n, largo) in [self.largo_codigo, MONTON, pila].into_iter().enumerate() {
                mmio.escribir(VCPU_CACHE_OFFSET0 + 2 * n as u32, (desde >> 3) as u32);
                mmio.escribir(VCPU_CACHE_OFFSET0 + 2 * n as u32 + 1, largo as u32);
                desde += largo;
            }
        }
        let mosaico = mmio.leer(GB_ADDR_CONFIG);
        mmio.escribir(UDEC_ADDR_CONFIG, mosaico);
        mmio.escribir(UDEC_DB_ADDR_CONFIG, mosaico);
        mmio.escribir(UDEC_DBW_ADDR_CONFIG, mosaico);
        if self.generacion == Generacion::V6 {
            mmio.escribir(GP_SCRATCH4, SESIONES);
        }
    }

    /// Southern Islands: el hardware comprueba la firma del microcódigo.
    fn comprobar_firma(&self, mmio: &Mmio) -> Result<(), Fallo> {
        mmio.escribir(FW_START, self.clave);
        if !espera::hasta(200_000, || mmio.leer(FW_STATUS) & FW_HECHO != 0) {
            return Err(Fallo::plazo("UVD no terminó de comprobar la firma de su microcódigo"));
        }
        if mmio.leer(FW_STATUS) & FW_PASA == 0 {
            return Err(Fallo::protocolo("UVD rechazó la firma de su microcódigo"));
        }
        if !espera::hasta(200_000, || mmio.leer(FW_STATUS) & FW_OCUPADO == 0) {
            return Err(Fallo::plazo("UVD quedó ocupado tras comprobar la firma"));
        }
        Ok(())
    }

    /// Compuertas de reloj de los bloques de UVD 3 y 4.
    fn compuertas(mmio: &Mmio, por_programa: bool) {
        mmio.cambiar(CGC_GATE, 1 << 3, 0);
        let mut control = mmio.leer(CGC_CTRL) & !CGC_RETARDOS;
        control |= CGC_DINAMICO | (1 << 2) | (4 << 6);
        let segundo = if por_programa {
            control &= !CGC_MODOS;
            1 | 2 | (7 << 2)
        } else {
            control |= CGC_MODOS;
            0
        };
        mmio.escribir(CGC_CTRL, control);
        Uvd::ctx_escribir(mmio, IX_CGC_CTRL2, segundo);
    }

    /// Lo que arranca el procesador de UVD y espera a que responda.
    fn esperar_procesador(mmio: &Mmio) -> Result<(), Fallo> {
        for _ in 0..10 {
            if espera::hasta(1_000_000, || mmio.leer(STATUS) & INFORMA_VCPU != 0) {
                return Ok(());
            }
            mmio.cambiar(SOFT_RESET, 0, RESET_VCPU);
            espera::pausa_us(10_000);
            mmio.cambiar(SOFT_RESET, RESET_VCPU, 0);
            espera::pausa_us(10_000);
        }
        Err(Fallo::plazo(&format!("el procesador de UVD no respondió (estado {:#x})", mmio.leer(STATUS))))
    }

    fn mezclas(mmio: &Mmio) {
        mmio.cambiar(MPC_CNTL, 0, 0x10);
        mmio.escribir(MPC_SET_MUXA0, 0x040c_2040);
        mmio.escribir(MPC_SET_MUXA1, 0);
        mmio.escribir(MPC_SET_MUXB0, 0x040c_2040);
        mmio.escribir(MPC_SET_MUXB1, 0);
        mmio.escribir(MPC_SET_ALU, 0);
        mmio.escribir(MPC_SET_MUX, 0x88);
    }

    /// El arranque de UVD 3.1 y 4.2.
    fn arrancar_v3(&self, mmio: &Mmio) -> Result<(), Fallo> {
        mmio.cambiar(STATUS, 0, OCUPADO);
        Uvd::compuertas(mmio, true);
        mmio.escribir(CGC_GATE, 0);
        mmio.cambiar(SRBM_SOFT_RESET, SRBM_UVD, 0);
        espera::pausa_us(5_000);
        mmio.escribir(VCPU_CNTL, VCPU_RELOJ);
        mmio.cambiar(MASTINT_EN, INT_VCPU, 0);
        mmio.escribir(LMI_SWAP_CNTL, 0);
        mmio.escribir(MP_SWAP_CNTL, 0);
        let lmi = if self.generacion == Generacion::V4 {
            0x0020_3108
        } else {
            0x40 | (1 << 8) | (1 << 9) | (1 << 13) | (1 << 20) | (1 << 21)
        };
        mmio.escribir(LMI_CTRL, lmi);
        Uvd::mezclas(mmio);
        if self.generacion == Generacion::V4 {
            self.memoria_del_procesador(mmio);
        }
        let cache = Uvd::ctx_leer(mmio, IX_LMI_CACHE_CTRL);
        Uvd::ctx_escribir(mmio, IX_LMI_CACHE_CTRL, cache & !0x10);
        mmio.cambiar(LMI_CTRL2, ATASCAR_UMC, 0);
        mmio.cambiar(SOFT_RESET, RESET_LMI, 0);
        mmio.cambiar(SOFT_RESET, RESET_LMI_UMC, 0);
        mmio.cambiar(SOFT_RESET, RESET_VCPU, 0);
        espera::pausa_us(10_000);
        Uvd::esperar_procesador(mmio)?;
        mmio.cambiar(MASTINT_EN, 0, INT_VCPU | INT_SISTEMA);
        mmio.cambiar(STATUS, OCUPADO, 0);
        mmio.escribir(RBC_RB_CNTL, RBC_QUIETO);
        mmio.escribir(RBC_RB_WPTR_CNTL, 0);
        let anillo = self.anillo.direccion();
        mmio.escribir(EXT40_ADDR, (anillo >> 32) as u32 | (0x7 << 16) | (1 << 31));
        mmio.escribir(RBC_RB_RPTR, 0);
        mmio.escribir(RBC_RB_WPTR, 0);
        mmio.escribir(RBC_RB_BASE, anillo as u32);
        mmio.cambiar(RBC_RB_CNTL, 0x11f1f, tamano_de_anillo(self.anillo.palabras()) | (1 << 8));
        Ok(())
    }

    /// El arranque de UVD 5 y 6.
    fn arrancar_v5(&self, mmio: &Mmio) -> Result<(), Fallo> {
        self.memoria_del_procesador(mmio);
        mmio.cambiar(MASTINT_EN, INT_VCPU, 0);
        mmio.cambiar(LMI_CTRL2, 0, ATASCAR_UMC);
        espera::pausa_us(1_000);
        mmio.escribir(
            SOFT_RESET,
            RESET_LMI | RESET_VCPU | RESET_LBSI | RESET_RBC | RESET_CSM | RESET_CXW | RESET_TAP | RESET_LMI_UMC,
        );
        espera::pausa_us(5_000);
        mmio.cambiar(SRBM_SOFT_RESET, SRBM_UVD, 0);
        espera::pausa_us(5_000);
        mmio.escribir(LMI_CTRL, 0x40 | (1 << 8) | (1 << 9) | (1 << 13) | (1 << 20) | (1 << 21));
        mmio.escribir(LMI_SWAP_CNTL, 0);
        mmio.escribir(MP_SWAP_CNTL, 0);
        Uvd::mezclas(mmio);
        mmio.escribir(SOFT_RESET, RESET_VCPU);
        espera::pausa_us(5_000);
        mmio.escribir(VCPU_CNTL, VCPU_RELOJ);
        mmio.cambiar(LMI_CTRL2, ATASCAR_UMC, 0);
        mmio.escribir(SOFT_RESET, 0);
        espera::pausa_us(10_000);
        Uvd::esperar_procesador(mmio)?;
        mmio.cambiar(MASTINT_EN, 0, INT_VCPU | INT_SISTEMA);
        mmio.cambiar(STATUS, INFORMA_VCPU << 1, 0);
        // Sin lectura de órdenes mientras se programa el anillo.
        let sin_leer = 1 << 16;
        let control = tamano_de_anillo(self.anillo.palabras()) | (1 << 8) | sin_leer | (1 << 24) | (1 << 28);
        mmio.escribir(RBC_RB_CNTL, control);
        mmio.escribir(RBC_RB_WPTR_CNTL, 0);
        let anillo = self.anillo.direccion();
        mmio.escribir(RBC_RB_RPTR_ADDR, (anillo >> 32) as u32 >> 2);
        mmio.escribir(RBC_RB_64BIT_LOW, anillo as u32);
        mmio.escribir(RBC_RB_64BIT_HIGH, (anillo >> 32) as u32);
        mmio.escribir(RBC_RB_RPTR, 0);
        mmio.escribir(RBC_RB_WPTR, 0);
        mmio.cambiar(RBC_RB_CNTL, sin_leer, 0);
        if let Some(c) = &self.codificador {
            let base = c.anillo.direccion();
            mmio.escribir(ENC_RPTR, 0);
            mmio.escribir(ENC_WPTR, 0);
            mmio.escribir(ENC_BASE_LO, base as u32);
            mmio.escribir(ENC_BASE_HI, (base >> 32) as u32);
            mmio.escribir(ENC_SIZE, c.anillo.palabras());
        }
        Ok(())
    }

    /// Enciende el motor y comprueba que su anillo ejecuta. El reloj ya está
    /// puesto.
    pub fn arrancar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = gmc.mmio.clone();
        let energia = if self.generacion < Generacion::V5 { POWER_STATUS_V3 } else { POWER_STATUS_V5 };
        mmio.cambiar(energia, 1 << 2, 0);
        self.anillo.reiniciar();
        self.valla.limpiar(gmc)?;
        if let Some(c) = &self.codificador {
            c.valla.limpiar(gmc)?;
        }
        if let Some(c) = self.codificador.as_mut() {
            c.anillo.reiniciar();
        }
        if self.generacion == Generacion::V3 {
            self.memoria_del_procesador(&mmio);
            self.comprobar_firma(&mmio)?;
        }
        if self.generacion < Generacion::V5 {
            self.arrancar_v3(&mmio)?;
        } else {
            self.arrancar_v5(&mmio)?;
        }
        self.en_marcha = true;
        if let Err(f) = self.probar(gmc) {
            self.detener(&mmio);
            return Err(f);
        }
        // Compuertas de reloj de la memoria interna: ahorro con el motor libre.
        let memoria = Uvd::ctx_leer(&mmio, IX_CGC_MEM_CTRL);
        let bits = if self.generacion == Generacion::V3 { 0x3fff } else { 0xfff };
        Uvd::ctx_escribir(&mmio, IX_CGC_MEM_CTRL, memoria | bits);
        mmio.cambiar(CGC_CTRL, 0, CGC_DINAMICO);
        Ok(())
    }

    /// Una escritura de registro por el anillo, y los semáforos configurados.
    fn probar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = gmc.mmio.clone();
        mmio.escribir(CONTEXT_ID, 0xcafe_dead);
        let mut ordenes = Tanda::default();
        for (registro, valor) in [
            (SEMA_ESPERA_FALLO, 0xf_ffff),
            (SEMA_ESPERA_INCOMPLETA, 0xf_ffff),
            (SEMA_SENAL_INCOMPLETA, 0xf_ffff),
            (SEMA_TIMEOUT_STATUS, 0x8),
            (SEMA_CNTL, 3),
            (CONTEXT_ID, 0xdead_beef),
        ] {
            ordenes.registro(registro, valor);
        }
        let wptr = self.anillo.meter(gmc, &ordenes.palabras, &[NO_OP, 0])?;
        mmio.escribir(RBC_RB_WPTR, wptr);
        if !espera::hasta(PLAZO_US, || mmio.leer(CONTEXT_ID) == 0xdead_beef) {
            return Err(Fallo::plazo("el anillo de UVD no ejecuta"));
        }
        Ok(())
    }

    /// Para el motor y le corta el reloj.
    pub fn detener(&mut self, mmio: &Mmio) {
        self.en_marcha = false;
        mmio.escribir(RBC_RB_CNTL, RBC_QUIETO);
        if self.generacion < Generacion::V5 {
            espera::hasta(100_000, || mmio.leer(STATUS) & INFORMA_VCPU != 0);
            espera::hasta(100_000, || mmio.leer(LMI_STATUS) & 0xf != 0);
            mmio.cambiar(LMI_CTRL2, 0, ATASCAR_UMC);
            espera::hasta(100_000, || mmio.leer(LMI_STATUS) & 0x240 != 0);
            mmio.cambiar(0x3d49, 1 << 2, 0);
            mmio.cambiar(VCPU_CNTL, VCPU_RELOJ, 0);
            mmio.escribir(SOFT_RESET, RESET_LMI | RESET_VCPU | RESET_LMI_UMC);
            mmio.escribir(STATUS, 0);
            Uvd::compuertas(mmio, false);
        } else {
            mmio.cambiar(LMI_CTRL2, 0, ATASCAR_UMC);
            espera::pausa_us(1_000);
            mmio.escribir(SOFT_RESET, RESET_VCPU);
            espera::pausa_us(5_000);
            mmio.escribir(VCPU_CNTL, 0);
            mmio.cambiar(LMI_CTRL2, ATASCAR_UMC, 0);
            mmio.escribir(STATUS, 0);
        }
    }

    /// Tras un cuelgue: reinicio del bloque entero y arranque de nuevo.
    pub fn reiniciar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let mmio = gmc.mmio.clone();
        self.detener(&mmio);
        mmio.cambiar(SRBM_SOFT_RESET, 0, SRBM_UVD);
        espera::pausa_us(5_000);
        mmio.cambiar(SRBM_SOFT_RESET, SRBM_UVD, 0);
        self.arrancar(gmc)
    }

    /// Ejecuta una tanda de decodificación y espera a que termine.
    pub fn entregar(&mut self, gmc: &Gmc, tanda: &Tanda) -> Result<(), Fallo> {
        if !self.en_marcha {
            return Err(Fallo::nuevo(Causa::Protocolo, "UVD está apagado"));
        }
        let mut ib = tanda.palabras.clone();
        while ib.len() % 16 != 0 {
            ib.extend_from_slice(&[NO_OP, 0]);
        }
        if ib.len() as u64 * 4 > self.tanda.largo() {
            return Err(Fallo::nuevo(Causa::Argumento, "la tanda de UVD no cabe"));
        }
        self.tanda.palabras(gmc, 0, &ib)?;
        let (direccion, largo) = (self.tanda.direccion(), ib.len() as u32);
        let numero = self.valla.siguiente();
        let valla = self.valla.direccion();
        let mut anillo = Tanda::default();
        if self.generacion < Generacion::V5 {
            anillo.registro(RBC_IB_BASE, direccion as u32);
        } else {
            if self.generacion == Generacion::V6 {
                anillo.registro(RBC_IB_BASE, 0);
            }
            anillo.registro(RBC_IB_64BIT_LOW, direccion as u32);
            anillo.registro(RBC_IB_64BIT_HIGH, (direccion >> 32) as u32);
        }
        anillo.registro(RBC_IB_SIZE, largo);
        anillo.registro(CONTEXT_ID, numero);
        anillo.registro(GPCOM_DATA0, valla as u32);
        anillo.registro(GPCOM_DATA1, ((valla >> 32) & 0xff) as u32);
        anillo.registro(GPCOM_CMD, 0);
        anillo.registro(GPCOM_DATA0, 0);
        anillo.registro(GPCOM_DATA1, 0);
        anillo.registro(GPCOM_CMD, 2);
        gmc.vaciar_hdp();
        let wptr = self.anillo.meter(gmc, &anillo.palabras, &[NO_OP, 0])?;
        gmc.mmio.escribir(RBC_RB_WPTR, wptr);
        self.valla.esperar(gmc, PLAZO_US, "UVD")
    }

    /// Ejecuta una tanda del codificador HEVC (Polaris y VegaM).
    pub fn entregar_codificacion(&mut self, gmc: &Gmc, ordenes: &[u32]) -> Result<(), Fallo> {
        if !self.en_marcha {
            return Err(Fallo::nuevo(Causa::Protocolo, "UVD está apagado"));
        }
        let Some(c) = self.codificador.as_mut() else {
            return Err(Fallo::no_soportado("este UVD no codifica"));
        };
        if ordenes.len() as u64 * 4 > c.tanda.largo() {
            return Err(Fallo::nuevo(Causa::Argumento, "la tanda del codificador no cabe"));
        }
        c.tanda.palabras(gmc, 0, ordenes)?;
        let direccion = c.tanda.direccion();
        let numero = c.valla.siguiente();
        let valla = c.valla.direccion();
        let anillo = [
            HEVC_TANDA_VM,
            0,
            direccion as u32,
            (direccion >> 32) as u32,
            ordenes.len() as u32,
            HEVC_VALLA,
            valla as u32,
            (valla >> 32) as u32,
            numero,
            HEVC_AVISO,
            HEVC_FIN,
        ];
        gmc.vaciar_hdp();
        let wptr = c.anillo.meter(gmc, &anillo, &[HEVC_NADA])?;
        gmc.mmio.escribir(ENC_WPTR, wptr);
        c.valla.esperar(gmc, PLAZO_US, "el codificador de UVD")
    }

    /// Guarda la memoria del procesador, que la suspensión puede perder.
    pub fn dormir(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        if self.en_marcha {
            self.detener(&gmc.mmio.clone());
        }
        let mut copia = alloc::vec![0u8; self.vcpu.largo() as usize];
        self.vcpu.leer(gmc, 0, &mut copia)?;
        self.guardado = Some(copia);
        Ok(())
    }

    /// Devuelve la memoria del procesador; el motor queda por arrancar.
    pub fn despertar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        match self.guardado.take() {
            Some(copia) => self.vcpu.escribir(gmc, 0, &copia),
            None => self.vcpu.escribir(gmc, 0, &self.codigo),
        }
    }

    pub fn soltar(mut self, gmc: &mut Gmc) -> Result<(), Fallo> {
        if self.en_marcha {
            self.detener(&gmc.mmio.clone());
        }
        if let Some(c) = self.codificador.take() {
            c.anillo.soltar(gmc)?;
            c.valla.soltar(gmc)?;
            c.tanda.soltar(gmc)?;
        }
        self.anillo.soltar(gmc)?;
        self.valla.soltar(gmc)?;
        self.tanda.soltar(gmc)?;
        self.vcpu.soltar(gmc)
    }
}

/// El logaritmo del tamaño del anillo, como lo pide el registro.
fn tamano_de_anillo(palabras: u32) -> u32 {
    (palabras.saturating_mul(4)).trailing_zeros()
}

/// La clave con que Southern Islands comprueba la imagen: está tras el
/// código, cuyo largo dice la propia imagen.
fn clave_de_firma(codigo: &[u8]) -> Result<u32, Fallo> {
    let palabra = |en: usize| {
        codigo
            .get(en..en.saturating_add(4))
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| Fallo::protocolo("el microcódigo de UVD es más corto que su firma"))
    };
    let largo = palabra(208)? as usize;
    palabra(largo.saturating_add(208))
}
