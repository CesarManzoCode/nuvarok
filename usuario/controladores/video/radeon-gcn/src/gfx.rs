//! La cola gráfica: el RLC y el procesador de órdenes (PFP, ME y CE) de GCN 1 a
//! 4 (`gfx_v6_0.c`, `gfx_v7_0.c`, `gfx_v8_0.c`). Por ella va el dibujo, el del
//! sistema y el de los programas. En Southern y Sea Islands el microcódigo se
//! carga por registros; en Volcanic Islands y Polaris lo carga antes el SMU. Lo
//! de fábrica (`fabrica`) se pone antes de encenderla.
//!
//! No se gobierna el ahorro de energía del bloque.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware, espera};

use crate::anillo::{self, Anillo};
use crate::chip::{Chip, Familia};
use crate::fabrica;
use crate::fabrica_datos;
use crate::memoria::Gmc;
use crate::microcodigo::Microcodigo;
use crate::pm4::{self, poner};

const GRBM_SOFT_RESET: u32 = 0x2008;
/// CP, lo gráfico y, de Sea Islands en adelante, CPF, CPC y CPG.
const REINICIO_SI: u32 = 1 | 1 << 16;
const REINICIO_CI: u32 = 1 | 1 << 16 | 1 << 17 | 1 << 18 | 1 << 19;
const REINICIO_RLC: u32 = 1 << 2;
const CP_ME_CNTL: u32 = 0x21b6;
/// CE, PFP y ME detenidos.
const CP_DETENIDO: u32 = 1 << 24 | 1 << 26 | 1 << 28;
const CP_RB0_BASE: u32 = 0x3040;
const CP_RB0_CNTL: u32 = 0x3041;
const CP_RB0_RPTR_ADDR: u32 = 0x3043;
const CP_RB0_RPTR_ADDR_HI: u32 = 0x3044;
const CP_RB0_WPTR: u32 = 0x3045;
const CP_RB0_BASE_HI: u32 = 0x30b1;
const CP_DEVICE_ID: u32 = 0x304b;
const CP_ENDIAN_SWAP: u32 = 0x3050;
const CP_RB_VMID: u32 = 0x3051;
const CP_MAX_CONTEXT: u32 = 0x30ae;
const CP_RB_WPTR_DELAY: u32 = 0x21c1;
const RB_RPTR_WR_ENA: u32 = 1 << 31;
/// Sin caché (`MTYPE` 3) en el anillo de Volcanic Islands, y su mínimo de
/// órdenes por delante.
const RB_DE_VI: u32 = 3 << 15 | 1 << 22;
const CP_PFP_UCODE_ADDR: u32 = 0x3054;
const CP_PFP_UCODE_DATA: u32 = 0x3055;
const CP_ME_RAM_WADDR: u32 = 0x3057;
const CP_ME_RAM_DATA: u32 = 0x3058;
const CP_CE_UCODE_ADDR: u32 = 0x305a;
const CP_CE_UCODE_DATA: u32 = 0x305b;
const RLC_ENCENDIDO: u32 = 1;

/// El microcódigo que se carga por registros (Southern y Sea Islands).
struct PorRegistros {
    rlc: Microcodigo,
    pfp: Microcodigo,
    ce: Microcodigo,
    me: Microcodigo,
}

pub struct Grafica {
    chip: Chip,
    anillo: Anillo,
    propio: Option<PorRegistros>,
}

impl Grafica {
    pub fn nueva(gmc: &mut Gmc, firmware: &Firmware, chip: Chip) -> Result<Grafica, Fallo> {
        let familia = chip.familia();
        let propio = if familia == Familia::Vi {
            None
        } else {
            Some(PorRegistros {
                rlc: Microcodigo::leer(firmware, chip, "rlc")?,
                pfp: Microcodigo::leer(firmware, chip, "pfp")?,
                ce: Microcodigo::leer(firmware, chip, "ce")?,
                me: Microcodigo::leer(firmware, chip, "me")?,
            })
        };
        Ok(Grafica { chip, anillo: Anillo::nuevo(gmc, familia)?, propio })
    }

    fn familia(&self) -> Familia {
        self.chip.familia()
    }

    /// `RLC_CNTL` se mudó en Volcanic Islands.
    fn rlc_cntl(&self) -> u32 {
        if self.familia() == Familia::Vi { 0xec00 } else { 0x30c0 }
    }

    pub fn detener(&mut self, gmc: &Gmc) {
        gmc.mmio.escribir(CP_ME_CNTL, CP_DETENIDO);
        gmc.mmio.escribir(self.rlc_cntl(), 0);
        espera::pausa_us(50);
    }

    pub fn pulsar_reinicio(gmc: &Gmc, bits: u32) {
        let m = &gmc.mmio;
        m.cambiar(GRBM_SOFT_RESET, 0, bits);
        let _ = m.leer(GRBM_SOFT_RESET);
        espera::pausa_us(50);
        m.cambiar(GRBM_SOFT_RESET, bits, 0);
        let _ = m.leer(GRBM_SOFT_RESET);
        espera::pausa_us(50);
    }

    fn cargar_por_registros(&self, gmc: &Gmc) {
        let Some(u) = &self.propio else { return };
        let m = &gmc.mmio;
        let si = self.familia() == Familia::Si;
        // El RLC de Sea Islands cambió de puerto de carga.
        let (direccion, dato, version) = if si { (0x30cb, 0x30cc, 0) } else { (0x30e2, 0x30e3, u.rlc.version) };
        m.escribir(direccion, 0);
        for (n, palabra) in u.rlc.palabras().enumerate() {
            if si {
                m.escribir(direccion, n as u32);
            }
            m.escribir(dato, palabra);
        }
        m.escribir(direccion, version);
        for (ucode, direccion, dato) in [
            (&u.pfp, CP_PFP_UCODE_ADDR, CP_PFP_UCODE_DATA),
            (&u.ce, CP_CE_UCODE_ADDR, CP_CE_UCODE_DATA),
            (&u.me, CP_ME_RAM_WADDR, CP_ME_RAM_DATA),
        ] {
            m.escribir(direccion, 0);
            for palabra in ucode.palabras() {
                m.escribir(dato, palabra);
            }
            m.escribir(direccion, if si { 0 } else { ucode.version });
        }
    }

    /// El estado de contexto de partida, que `CLEAR_STATE` recupera después.
    fn estado_inicial(&self, gmc: &Gmc, v: &mut Vec<u32>) {
        let familia = self.familia();
        poner(v, pm4::PREAMBULO, &[pm4::PREAMBULO_EMPIEZA]);
        if familia != Familia::Si {
            poner(v, pm4::CONTROL_DE_CONTEXTO, &[0x8000_0000, 0x8000_0000]);
        }
        for &(registro, valores) in fabrica_datos::estado_limpio(familia) {
            v.push(pm4::paquete(pm4::PONER_CONTEXTO, valores.len() + 1));
            v.push(registro - pm4::BASE_DE_CONTEXTO);
            v.extend_from_slice(valores);
        }
        if familia != Familia::Si {
            let (reparto, reparto_1) = fabrica::reparto(gmc, self.chip);
            let en = fabrica::PA_SC_RASTER_CONFIG - pm4::BASE_DE_CONTEXTO;
            poner(v, pm4::PONER_CONTEXTO, &[en, reparto, reparto_1]);
        }
        poner(v, pm4::PREAMBULO, &[pm4::PREAMBULO_TERMINA]);
        poner(v, pm4::ESTADO_LIMPIO, &[0]);
        // VGT_VERTEX_REUSE_BLOCK_CNTL y VGT_OUT_DEALLOC_CNTL.
        poner(v, pm4::PONER_CONTEXTO, &[0x316, 14, 16]);
    }

    /// Arranca el RLC y el CP, pone el anillo y el estado de partida y
    /// comprueba que conteste. En Volcanic Islands el SMU ya tiene que haber
    /// cargado el microcódigo.
    pub fn encender(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        let si = self.familia() == Familia::Si;
        self.detener(gmc);
        Grafica::pulsar_reinicio(gmc, REINICIO_RLC);
        self.cargar_por_registros(gmc);
        let m = &gmc.mmio;
        m.escribir(self.rlc_cntl(), RLC_ENCENDIDO);
        espera::pausa_us(50);

        self.anillo.limpiar()?;
        // Semáforos sin plazo.
        m.escribir(if si { 0x216f } else { 0xc06f }, 0);
        m.escribir(CP_RB_WPTR_DELAY, 0);
        m.escribir(CP_RB_VMID, 0);
        // Sin copia en memoria de los registros de borrador.
        m.escribir(if si { 0x2150 } else { 0xc050 }, 0);
        if !si {
            m.escribir(CP_MAX_CONTEXT, 7);
            m.escribir(CP_ENDIAN_SWAP, 0);
            m.escribir(CP_DEVICE_ID, 1);
        }
        // Tamaño del anillo y de cada cuánto escribe su lectura, en 8 bytes.
        let largo = (anillo::PALABRAS / 2).trailing_zeros();
        let control = match self.familia() {
            Familia::Vi => largo | (largo - 2) << 8 | RB_DE_VI,
            _ => largo | (4096u32 / 8).trailing_zeros() << 8,
        };
        m.escribir(CP_RB0_CNTL, control);
        m.escribir(CP_RB0_CNTL, control | RB_RPTR_WR_ENA);
        m.escribir(CP_RB0_WPTR, 0);
        let lectura = self.anillo.lectura();
        m.escribir(CP_RB0_RPTR_ADDR, lectura as u32);
        m.escribir(CP_RB0_RPTR_ADDR_HI, (lectura >> 32) as u32 & 0xff);
        espera::pausa_ms(1);
        m.escribir(CP_RB0_CNTL, control);
        m.escribir(CP_RB0_BASE, (self.anillo.base() >> 8) as u32);
        if !si {
            m.escribir(CP_RB0_BASE_HI, (self.anillo.base() >> 40) as u32);
        }
        m.escribir(CP_ME_CNTL, 0);
        espera::pausa_us(50);

        let mut primero = Vec::new();
        if si {
            // Ocho contextos de estado y el aparato 1.
            poner(&mut primero, pm4::ARRANCAR_ME, &[1, 0, 7, 1 << 16, 0, 0]);
        }
        // Reparto de la memoria del motor de constantes.
        let particiones = if si { [0xc000, 0xe000] } else { [0x8000, 0x8000] };
        poner(&mut primero, pm4::BASE_DE_TABLA, &[3, particiones[0], particiones[1]]);
        self.estado_inicial(gmc, &mut primero);
        let prueba = self.mandar(gmc, primero)?;
        self.esperar(gmc, prueba, anillo::PLAZO_US).map_err(|f| {
            Fallo::nuevo(f.causa, format!("el procesador de órdenes no contesta después de encenderlo: {}", f.texto))
        })
    }

    /// Reinicia la parte gráfica colgada y la vuelve a encender. Lo que estaba en
    /// los anillos se pierde, también el de cómputo.
    pub fn reiniciar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(gmc);
        Grafica::pulsar_reinicio(gmc, if self.familia() == Familia::Si { REINICIO_SI } else { REINICIO_CI });
        self.encender(gmc)
    }

    pub fn hecha(&self, numero: u32) -> bool {
        self.anillo.hecha(numero)
    }

    pub fn ultima(&self) -> u32 {
        self.anillo.ultima()
    }

    pub fn esperar(&self, gmc: &Gmc, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        self.anillo.esperar(gmc, numero, plazo_us)
    }

    /// Manda paquetes al anillo, cierra la tanda y da su número.
    pub fn mandar(&mut self, gmc: &Gmc, mut paquetes: Vec<u32>) -> Result<u32, Fallo> {
        let numero = self.anillo.siguiente();
        pm4::fin_grafico(self.familia(), &mut paquetes, self.anillo.valla(), numero);
        let escritura = self.anillo.meter(gmc, paquetes)?;
        gmc.mmio.escribir(CP_RB0_WPTR, escritura);
        Ok(numero)
    }

    /// Lanza las órdenes de un programa: `palabras` palabras en `direccion` del
    /// espacio del contexto `vmid`.
    pub fn ordenar(&mut self, gmc: &Gmc, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        let mut v = Vec::new();
        // El contexto de cada trabajo empieza en el estado limpio.
        poner(&mut v, pm4::CONTROL_DE_CONTEXTO, &[0x8000_0000, 0x8000_0000]);
        poner(&mut v, pm4::ESTADO_LIMPIO, &[0]);
        // Lo que el procesador escribió desde el trabajo anterior.
        poner(&mut v, pm4::SINCRONIZAR, &[pm4::INVALIDAR, u32::MAX, 0, 10]);
        poner(&mut v, pm4::CORRER_IB, &[direccion as u32 & !3, (direccion >> 32) as u32 & 0xffff, palabras | vmid << 24]);
        self.mandar(gmc, v)
    }
}
