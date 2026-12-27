//! La cola de cómputo. En Southern Islands es el segundo anillo del procesador
//! de órdenes (`gfx_v6_0.c`). De Sea Islands en adelante es la primera cola del
//! MEC, con sus registros puestos a mano y su timbre (`gfx_v7_0.c`,
//! `gfx_v8_0.c`): no se usa KIQ.
//!
//! El microcódigo del MEC se carga por registros en Sea Islands, lo carga el SMU
//! en las tarjetas Volcanic Islands y Polaris y, en Carrizo y Stoney, el MEC lo
//! lee de memoria.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, Firmware, espera, pci::dma};

use crate::anillo::{self, Anillo};
use crate::chip::{Chip, Familia};
use crate::gfx::Grafica;
use crate::memoria::{Bloque, Gmc};
use crate::microcodigo::Microcodigo;
use crate::mmio::Mmio;
use crate::pm4::{self, poner};

// Segundo anillo del CP (Southern Islands).
const CP_RB1_BASE: u32 = 0x3060;
const CP_RB1_CNTL: u32 = 0x3061;
const CP_RB1_RPTR_ADDR: u32 = 0x3062;
const CP_RB1_RPTR_ADDR_HI: u32 = 0x3063;
const CP_RB1_WPTR: u32 = 0x3064;
const RB_RPTR_WR_ENA: u32 = 1 << 31;

const SRBM_GFX_CNTL: u32 = 0x0391;
/// Motor 1 (el primer MEC), tubería 0, cola 0.
const PRIMERA_COLA: u32 = 1 << 2;
const CP_MEC_CNTL: u32 = 0x208d;
const MEC_DETENIDO: u32 = 1 << 28 | 1 << 30;
const CP_MEC_ME1_UCODE_ADDR: u32 = 0x305c;
const CP_MEC_ME2_UCODE_ADDR: u32 = 0x305e;
const CP_CPC_IC_BASE_LO: u32 = 0x30b9;
const CP_CPC_IC_BASE_HI: u32 = 0x30ba;
const CP_CPC_IC_BASE_CNTL: u32 = 0x30bb;
// Timbres.
const CP_MEC_DOORBELL_RANGE_LOWER: u32 = 0x305c;
const CP_MEC_DOORBELL_RANGE_UPPER: u32 = 0x305d;
const CP_PQ_STATUS: u32 = 0x30b8;
const DOORBELL_ENABLE: u32 = 1 << 1;
const BIF_DOORBELL_APER_EN: u32 = 0x1501;
const CP_PQ_WPTR_POLL_CNTL: u32 = 0x3083;
/// El timbre de la primera cola del MEC (`AMDGPU_DOORBELL_MEC_RING0`), y el
/// último de la reserva del MEC.
const TIMBRE: u32 = 0x10;
const ULTIMO_TIMBRE: u32 = 0x17;
const TIMBRE_ENCENDIDO: u32 = 1 << 30;
// Fines de tubería de Sea Islands, por tubería.
const CP_HPD_EOP_BASE_ADDR: u32 = 0x3241;
const CP_HPD_EOP_BASE_ADDR_HI: u32 = 0x3242;
const CP_HPD_EOP_VMID: u32 = 0x3243;
const CP_HPD_EOP_CONTROL: u32 = 0x3244;
// La cola elegida.
const CP_MQD_BASE_ADDR: u32 = 0x3245;
const CP_MQD_BASE_ADDR_HI: u32 = 0x3246;
const CP_HQD_ACTIVE: u32 = 0x3247;
const CP_HQD_VMID: u32 = 0x3248;
const CP_HQD_PERSISTENT_STATE: u32 = 0x3249;
const CP_HQD_PQ_BASE: u32 = 0x324d;
const CP_HQD_PQ_BASE_HI: u32 = 0x324e;
const CP_HQD_PQ_RPTR: u32 = 0x324f;
const CP_HQD_PQ_RPTR_REPORT_ADDR: u32 = 0x3250;
const CP_HQD_PQ_RPTR_REPORT_ADDR_HI: u32 = 0x3251;
const CP_HQD_PQ_DOORBELL_CONTROL: u32 = 0x3254;
const CP_HQD_PQ_WPTR: u32 = 0x3255;
const CP_HQD_PQ_CONTROL: u32 = 0x3256;
const CP_HQD_IB_CONTROL: u32 = 0x325a;
const CP_HQD_IQ_TIMER: u32 = 0x325b;
const CP_HQD_DEQUEUE_REQUEST: u32 = 0x325d;
const CP_MQD_CONTROL: u32 = 0x3267;
const CP_HQD_EOP_BASE_ADDR: u32 = 0x326a;
const CP_HQD_EOP_BASE_ADDR_HI: u32 = 0x326b;
const CP_HQD_EOP_CONTROL: u32 = 0x326c;
const CP_HQD_CTX_SAVE_CONTROL: u32 = 0x3272;
/// El bit del MEC en `GRBM_SOFT_RESET`.
const REINICIO_CPC: u32 = 1 << 18;
/// `PRIV_STATE` y `KMD_QUEUE`.
const COLA_DEL_SISTEMA: u32 = 1 << 30 | 1 << 31;

/// El descriptor de la cola y, detrás, sus fines de tubería.
const DESCRIPTOR: u64 = 4096;
const FINES: u64 = 4096;
const PLAZO_DE_BAJA_US: u64 = 200_000;

/// El microcódigo que se carga por registros (Sea Islands). Kaveri tiene dos
/// MEC.
struct PorRegistros {
    mec: Microcodigo,
    mec2: Option<Microcodigo>,
}

pub struct Computo {
    chip: Chip,
    anillo: Anillo,
    propio: Option<PorRegistros>,
    /// Descriptor y fines de tubería (Sea Islands en adelante).
    bloques: Option<Bloque>,
}

impl Computo {
    pub fn nuevo(gmc: &mut Gmc, firmware: &Firmware, chip: Chip) -> Result<Computo, Fallo> {
        let familia = chip.familia();
        let propio = if familia == Familia::Ci {
            let mec2 = if chip == Chip::Kaveri { Some(Microcodigo::leer(firmware, chip, "mec2")?) } else { None };
            Some(PorRegistros { mec: Microcodigo::leer(firmware, chip, "mec")?, mec2 })
        } else {
            None
        };
        let bloques = if familia == Familia::Si { None } else { Some(gmc.reservar_sistema(DESCRIPTOR + FINES)?) };
        Ok(Computo { chip, anillo: Anillo::nuevo(gmc, familia)?, propio, bloques })
    }

    fn familia(&self) -> Familia {
        self.chip.familia()
    }

    /// Da de baja la cola si estaba activa. Con la cola ya elegida.
    fn bajar(m: &Mmio) {
        if m.leer(CP_HQD_ACTIVE) & 1 != 0 {
            m.escribir(CP_HQD_DEQUEUE_REQUEST, 1);
            // Si no la suelta (cola colgada) se apaga a la fuerza.
            let _ = espera::hasta(PLAZO_DE_BAJA_US, || m.leer(CP_HQD_ACTIVE) & 1 == 0);
            m.escribir(CP_HQD_ACTIVE, 0);
        }
    }

    pub fn detener(&self, gmc: &Gmc) {
        let m = &gmc.mmio;
        if self.familia() == Familia::Si {
            // Comparte procesador con la cola gráfica, que es quien lo detiene.
            return;
        }
        m.escribir(SRBM_GFX_CNTL, PRIMERA_COLA);
        Computo::bajar(m);
        m.escribir(SRBM_GFX_CNTL, 0);
        m.escribir(CP_MEC_CNTL, MEC_DETENIDO);
        espera::pausa_us(50);
    }

    /// Vuelve a encender la cola colgada. En Southern Islands el que la llama ya
    /// reinició el procesador de órdenes.
    pub fn reiniciar(&mut self, gmc: &Gmc, imagen: Option<u64>) -> Result<(), Fallo> {
        if self.familia() != Familia::Si {
            self.detener(gmc);
            Grafica::pulsar_reinicio(gmc, REINICIO_CPC);
        }
        self.encender(gmc, imagen)
    }

    fn cargar_mec(&self, m: &Mmio, imagen: Option<u64>) -> Result<(), Fallo> {
        if let Some(u) = &self.propio {
            let motores = [(Some(&u.mec), CP_MEC_ME1_UCODE_ADDR), (u.mec2.as_ref(), CP_MEC_ME2_UCODE_ADDR)];
            for (ucode, direccion) in motores {
                let Some(ucode) = ucode else { continue };
                m.escribir(direccion, 0);
                for palabra in ucode.palabras() {
                    m.escribir(direccion + 1, palabra);
                }
                m.escribir(direccion, 0);
            }
        } else if self.chip.integrada() && self.familia() == Familia::Vi {
            let Some(imagen) = imagen else {
                return Err(Fallo::protocolo("no hay imagen del MEC en memoria"));
            };
            // Contexto 0, sin traducción del procesador y sin caché (`MTYPE` 1).
            m.cambiar(CP_CPC_IC_BASE_CNTL, 0xf | 1 << 23 | 1 << 24 | 3 << 27, 1 << 27);
            m.escribir(CP_CPC_IC_BASE_LO, imagen as u32 & 0xffff_f000);
            m.escribir(CP_CPC_IC_BASE_HI, (imagen >> 32) as u32 & 0xffff);
        }
        Ok(())
    }

    fn encender_anillo_si(&self, m: &Mmio) {
        let control = (anillo::PALABRAS / 2).trailing_zeros() | (4096u32 / 8).trailing_zeros() << 8;
        m.escribir(CP_RB1_CNTL, control);
        m.escribir(CP_RB1_CNTL, control | RB_RPTR_WR_ENA);
        m.escribir(CP_RB1_WPTR, 0);
        let lectura = self.anillo.lectura();
        m.escribir(CP_RB1_RPTR_ADDR, lectura as u32);
        m.escribir(CP_RB1_RPTR_ADDR_HI, (lectura >> 32) as u32 & 0xff);
        espera::pausa_ms(1);
        m.escribir(CP_RB1_CNTL, control);
        m.escribir(CP_RB1_BASE, (self.anillo.base() >> 8) as u32);
    }

    /// Los timbres: la ventana del bus (Volcanic Islands) y qué timbres son del
    /// MEC.
    fn abrir_timbres(&self, m: &Mmio) {
        if self.familia() != Familia::Vi {
            return;
        }
        m.cambiar(BIF_DOORBELL_APER_EN, 0, 1);
        if !matches!(self.chip, Chip::Topaz | Chip::Tonga) {
            m.escribir(CP_MEC_DOORBELL_RANGE_LOWER, 0);
            m.escribir(CP_MEC_DOORBELL_RANGE_UPPER, ULTIMO_TIMBRE << 2);
        }
        m.cambiar(CP_PQ_STATUS, 0, DOORBELL_ENABLE);
    }

    /// Pone la primera cola del MEC, que tiene que estar elegida.
    fn poner_cola(&self, m: &Mmio, bloques: u64) {
        let vi = self.familia() == Familia::Vi;
        let fines = bloques + DESCRIPTOR;
        Computo::bajar(m);
        m.cambiar(CP_PQ_WPTR_POLL_CNTL, 1 << 31, 0);
        if !vi {
            m.escribir(CP_HPD_EOP_BASE_ADDR, (fines >> 8) as u32);
            m.escribir(CP_HPD_EOP_BASE_ADDR_HI, (fines >> 40) as u32);
            m.escribir(CP_HPD_EOP_VMID, 0);
            // 2^(n+1) palabras: 2048 bytes.
            m.cambiar(CP_HPD_EOP_CONTROL, 0x3f, 8);
        }
        m.escribir(CP_HQD_VMID, 0);
        m.escribir(CP_HQD_PQ_BASE, (self.anillo.base() >> 8) as u32);
        m.escribir(CP_HQD_PQ_BASE_HI, (self.anillo.base() >> 40) as u32);
        // Tamaño del anillo (2^(n+1) palabras) y cada cuánto escribe su lectura.
        let largo = anillo::PALABRAS.trailing_zeros() - 1;
        m.escribir(CP_HQD_PQ_CONTROL, largo | 9 << 8 | COLA_DEL_SISTEMA);
        let lectura = self.anillo.lectura();
        m.escribir(CP_HQD_PQ_RPTR_REPORT_ADDR, lectura as u32 & !3);
        m.escribir(CP_HQD_PQ_RPTR_REPORT_ADDR_HI, (lectura >> 32) as u32 & 0xffff);
        m.escribir(CP_HQD_PQ_RPTR, 0);
        m.escribir(CP_HQD_PQ_WPTR, 0);
        m.escribir(CP_HQD_PQ_DOORBELL_CONTROL, TIMBRE << 2 | TIMBRE_ENCENDIDO);
        if vi {
            // Carga previa de 0x53, y sin caché para órdenes, temporizador y
            // contexto.
            m.cambiar(CP_HQD_PERSISTENT_STATE, 0x3_ff00, 0x53 << 8);
            m.cambiar(CP_HQD_IB_CONTROL, 3 << 20 | 3 << 27, 3 << 20 | 3 << 27);
            m.cambiar(CP_HQD_IQ_TIMER, 3 << 27, 3 << 27);
            m.cambiar(CP_HQD_CTX_SAVE_CONTROL, 3 << 1, 3 << 1);
            let base = fines >> 8;
            m.escribir(CP_HQD_EOP_BASE_ADDR, base as u32);
            m.escribir(CP_HQD_EOP_BASE_ADDR_HI, (base >> 32) as u32);
            // 2^(n+1) palabras: 4096 bytes.
            m.cambiar(CP_HQD_EOP_CONTROL, 0x3f, 9);
        }
        m.cambiar(CP_MQD_CONTROL, 0xf, 0);
        m.escribir(CP_MQD_BASE_ADDR, bloques as u32 & !3);
        m.escribir(CP_MQD_BASE_ADDR_HI, (bloques >> 32) as u32);
        m.escribir(CP_HQD_ACTIVE, 1);
    }

    /// Pone la cola y comprueba que conteste. La cola gráfica ya tiene que estar
    /// encendida (en Southern Islands comparten procesador), y en Volcanic
    /// Islands el SMU ya tiene que haber puesto el microcódigo. `imagen` es
    /// dónde quedó el del MEC en las gráficas integradas.
    pub fn encender(&mut self, gmc: &Gmc, imagen: Option<u64>) -> Result<(), Fallo> {
        let m = &gmc.mmio;
        if self.familia() == Familia::Si {
            self.anillo.limpiar()?;
            self.encender_anillo_si(m);
        } else {
            if !m.hay_timbres() {
                return Err(Fallo::no_soportado("la cola de cómputo sin el BAR de timbres"));
            }
            self.detener(gmc);
            let Some(bloques) = &self.bloques else {
                return Err(Fallo::protocolo("la cola de cómputo no tiene memoria para su descriptor"));
            };
            let Some(tramos) = bloques.tramos() else {
                return Err(Fallo::protocolo("el descriptor de la cola no está en memoria del sistema"));
            };
            tramos.poner_cero(0, (DESCRIPTOR + FINES) as usize);
            let bloques = bloques.direccion;
            dma::publicar();
            self.anillo.limpiar()?;
            self.cargar_mec(m, imagen)?;
            self.abrir_timbres(m);
            m.escribir(CP_MEC_CNTL, 0);
            espera::pausa_us(50);
            m.escribir(SRBM_GFX_CNTL, PRIMERA_COLA);
            self.poner_cola(m, bloques);
            m.escribir(SRBM_GFX_CNTL, 0);
        }
        let prueba = self.mandar(gmc, Vec::new())?;
        self.esperar(gmc, prueba, anillo::PLAZO_US).map_err(|f| {
            Fallo::nuevo(f.causa, format!("la cola de cómputo no contesta después de encenderla: {}", f.texto))
        })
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

    /// Manda paquetes a la cola, cierra la tanda y da su número.
    pub fn mandar(&mut self, gmc: &Gmc, mut paquetes: Vec<u32>) -> Result<u32, Fallo> {
        let familia = self.familia();
        let numero = self.anillo.siguiente();
        if familia == Familia::Si {
            pm4::fin_grafico(familia, &mut paquetes, self.anillo.valla(), numero);
        } else {
            pm4::fin_de_computo(familia, &mut paquetes, self.anillo.valla(), numero);
        }
        let escritura = self.anillo.meter(gmc, paquetes)?;
        if familia == Familia::Si {
            gmc.mmio.escribir(CP_RB1_WPTR, escritura);
            let _ = gmc.mmio.leer(CP_RB1_WPTR);
        } else if !gmc.mmio.timbre(TIMBRE, escritura) {
            return Err(Fallo::nuevo(Causa::NoSoportado, "no se pudo tocar el timbre de la cola de cómputo"));
        }
        Ok(numero)
    }

    /// Lanza las órdenes de un programa: `palabras` palabras en `direccion` del
    /// espacio del contexto `vmid`.
    pub fn ordenar(&mut self, gmc: &Gmc, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        let mut v = Vec::new();
        let (baja, alta) = (direccion as u32 & !3, (direccion >> 32) as u32 & 0xffff);
        if self.familia() == Familia::Si {
            poner(&mut v, pm4::SINCRONIZAR, &[pm4::INVALIDAR, u32::MAX, 0, 10]);
            poner(&mut v, pm4::CORRER_IB, &[baja, alta, palabras | vmid << 24]);
        } else {
            poner(&mut v, pm4::ADQUIRIR_MEMORIA, &[pm4::INVALIDAR, u32::MAX, 0xff, 0, 0, 10]);
            poner(&mut v, pm4::CORRER_IB, &[baja, alta, pm4::IB_VALIDO | palabras | vmid << 24]);
        }
        self.mandar(gmc, v)
    }
}
