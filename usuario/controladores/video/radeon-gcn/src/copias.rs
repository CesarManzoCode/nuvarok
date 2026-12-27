//! El motor de copias: el DMA de Southern Islands, que anda sin microcódigo, y
//! SDMA desde Sea Islands, que hay que cargarle: por registros en Sea Islands y
//! por el SMU en Volcanic Islands y Polaris. Copia y rellena memoria de video y
//! del sistema; cada tanda termina escribiendo su número en la memoria, y así
//! se sabe cuál llegó.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, Firmware, espera};

use crate::chip::{Chip, Familia};
use crate::memoria::{Bloque, Gmc};
use crate::microcodigo::Microcodigo;
use crate::reg;
use crate::smu::Smu;

/// Palabras del anillo (potencia de dos).
const ANILLO: u32 = 4096;
/// Donde se escriben los números de las tandas: en la página de detrás.
const VALLA: usize = ANILLO as usize * 4;
/// Las tandas van en bloques de esta cantidad de palabras.
const BLOQUE: usize = 16;
/// Cuántos paquetes de copia o relleno van en una tanda.
const PAQUETES: usize = 96;
const PLAZO_US: u64 = 2_000_000;

/// DMA de Southern Islands.
const DMA_RB_CNTL: u32 = 0x3400;
const DMA_RB_BASE: u32 = 0x3401;
const DMA_RB_RPTR: u32 = 0x3402;
const DMA_RB_WPTR: u32 = 0x3403;
const DMA_IB_CNTL: u32 = 0x3409;
const DMA_SEM_INCOMPLETE_TIMER_CNTL: u32 = 0x3411;
const DMA_SEM_WAIT_FAIL_TIMER_CNTL: u32 = 0x3412;
/// SDMA0 de Sea Islands.
const SDMA0_UCODE_ADDR: u32 = 0x3400;
const SDMA0_UCODE_DATA: u32 = 0x3401;
const SDMA0_SEM_WAIT_FAIL_TIMER_CNTL: u32 = 0x3409;
const SDMA0_F32_CNTL: u32 = 0x3412;
const SDMA0_GFX_RB_CNTL: u32 = 0x3480;
const SDMA0_GFX_RB_BASE: u32 = 0x3481;
const SDMA0_GFX_RB_BASE_HI: u32 = 0x3482;
const SDMA0_GFX_RB_RPTR: u32 = 0x3483;
const SDMA0_GFX_RB_WPTR: u32 = 0x3484;
const SDMA0_GFX_IB_CNTL: u32 = 0x348a;
/// Solo de Volcanic Islands en adelante.
const SDMA0_GFX_RB_WPTR_POLL_CNTL: u32 = 0x3485;
const SDMA0_GFX_DOORBELL: u32 = 0x3492;
const F32_DETENIDO: u32 = 1;
const RB_ENCENDIDO: u32 = 1;
/// `SRBM_SOFT_RESET`: los dos motores.
const REINICIO_DMA: u32 = 1 << 20;
const REINICIO_DMA1: u32 = 1 << 6;

/// Los paquetes de cada motor. `true` es SDMA.
fn nop(sdma: bool) -> u32 {
    if sdma { 0 } else { 0xf << 28 }
}

/// Lo más que mueve un paquete, en bytes (múltiplo de 4).
fn tope(sdma: bool) -> u64 {
    if sdma { 0x1f_fffc } else { 0xf_fffc }
}

fn paquete_copia(sdma: bool, p: &mut Vec<u32>, origen: u64, destino: u64, bytes: u32) {
    let (ob, oa) = (origen as u32, (origen >> 32) as u32);
    let (db, da) = (destino as u32, (destino >> 32) as u32);
    if sdma {
        p.extend_from_slice(&[1, bytes, 0, ob, oa, db, da]);
    } else {
        // Copia por bytes (bit 26).
        p.extend_from_slice(&[3 << 28 | 1 << 26 | bytes, db, ob, da & 0xff, oa & 0xff]);
    }
}

fn paquete_relleno(sdma: bool, p: &mut Vec<u32>, destino: u64, valor: u32, bytes: u32) {
    let (db, da) = (destino as u32, (destino >> 32) as u32);
    if sdma {
        p.extend_from_slice(&[11, db, da, valor, bytes]);
    } else {
        p.extend_from_slice(&[0xd << 28 | bytes / 4, db, valor, da << 16]);
    }
}

/// Un tramo que hay que copiar o rellenar.
#[derive(Clone, Copy)]
pub enum Tarea {
    Copiar { origen: u64, destino: u64, bytes: u64 },
    Rellenar { destino: u64, valor: u32, bytes: u64 },
}

pub struct Copias {
    bloque: Bloque,
    sdma: bool,
    /// El microcódigo de SDMA, leído una vez: al volver de dormir el disco
    /// puede no estar todavía.
    ucode: Option<Microcodigo>,
    /// En Volcanic Islands y Polaris lo carga el SMU.
    smu: Option<Smu>,
    /// Próxima palabra del anillo.
    escritura: u32,
    /// Palabras puestas desde la última vez que el motor quedó sin nada.
    ocupadas: u32,
    /// Número de la última tanda.
    emitida: u32,
}

impl Copias {
    /// `identificador` y `revision` son los del aparato PCI: con ellos se elige
    /// el firmware del SMU.
    pub fn nueva(gmc: &mut Gmc, firmware: &Firmware, chip: Chip, identificador: u32, revision: u32) -> Result<Copias, Fallo> {
        let sdma = chip.familia() != Familia::Si;
        let ucode = if chip.familia() == Familia::Ci { Some(Microcodigo::leer(firmware, chip, "sdma")?) } else { None };
        let smu =
            if chip.familia() == Familia::Vi { Some(Smu::nuevo(gmc, firmware, chip, identificador, revision)?) } else { None };
        Ok(Copias {
            bloque: gmc.reservar_sistema(u64::from(ANILLO) * 4 + 4096)?,
            sdma,
            ucode,
            smu,
            escritura: 0,
            ocupadas: 0,
            emitida: 0,
        })
    }

    pub fn nombre(&self) -> &'static str {
        if self.sdma { "SDMA" } else { "DMA" }
    }

    pub fn detener(&mut self, gmc: &Gmc) {
        let m = &gmc.mmio;
        if self.sdma {
            m.cambiar(SDMA0_GFX_RB_CNTL, RB_ENCENDIDO, 0);
            m.escribir(SDMA0_GFX_IB_CNTL, 0);
            m.cambiar(SDMA0_F32_CNTL, 0, F32_DETENIDO);
        } else {
            m.cambiar(DMA_RB_CNTL, RB_ENCENDIDO, 0);
        }
    }

    /// Carga el microcódigo si lo pide, pone el anillo y comprueba que el motor
    /// conteste.
    pub fn encender(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(gmc);
        let m = &gmc.mmio;
        if let Some(ucode) = &self.ucode {
            m.escribir(SDMA0_UCODE_ADDR, 0);
            for palabra in ucode.palabras() {
                m.escribir(SDMA0_UCODE_DATA, palabra);
            }
            m.escribir(SDMA0_UCODE_ADDR, ucode.version);
        }
        if let Some(smu) = &mut self.smu {
            smu.cargar(gmc)?;
        }
        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo de copias no está en memoria del sistema"));
        };
        t.poner_cero(0, VALLA + 4);
        self.escritura = 0;
        self.ocupadas = 0;
        self.emitida = 0;
        // El registro de control lleva el logaritmo del tamaño en palabras.
        let control = ANILLO.trailing_zeros() << 1;
        let base = self.bloque.direccion;
        if self.sdma {
            m.escribir(SDMA0_SEM_WAIT_FAIL_TIMER_CNTL, 0);
            if self.smu.is_some() {
                m.escribir(SDMA0_GFX_DOORBELL, 0);
                m.escribir(SDMA0_GFX_RB_WPTR_POLL_CNTL, 0);
            }
            m.escribir(SDMA0_GFX_RB_CNTL, control);
            m.escribir(SDMA0_GFX_RB_RPTR, 0);
            m.escribir(SDMA0_GFX_RB_WPTR, 0);
            m.escribir(SDMA0_GFX_RB_BASE, (base >> 8) as u32);
            m.escribir(SDMA0_GFX_RB_BASE_HI, (base >> 40) as u32);
            m.escribir(SDMA0_GFX_RB_CNTL, control | RB_ENCENDIDO);
            m.escribir(SDMA0_GFX_IB_CNTL, 1);
            m.cambiar(SDMA0_F32_CNTL, F32_DETENIDO, 0);
        } else {
            m.escribir(DMA_SEM_INCOMPLETE_TIMER_CNTL, 0);
            m.escribir(DMA_SEM_WAIT_FAIL_TIMER_CNTL, 0);
            m.escribir(DMA_RB_CNTL, control);
            m.escribir(DMA_RB_RPTR, 0);
            m.escribir(DMA_RB_WPTR, 0);
            m.escribir(DMA_RB_BASE, (base >> 8) as u32);
            m.escribir(DMA_IB_CNTL, 1);
            m.escribir(DMA_RB_CNTL, control | RB_ENCENDIDO);
        }
        let prueba = self.mandar(gmc, &[])?;
        self.esperar(gmc, prueba, PLAZO_US).map_err(|f| {
            Fallo::nuevo(f.causa, format!("el motor de copias {} no contesta después de encenderlo: {}", self.nombre(), f.texto))
        })
    }

    /// Reinicia el motor colgado y lo vuelve a encender. Lo que estaba en el
    /// anillo se pierde.
    pub fn reiniciar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(gmc);
        let m = &gmc.mmio;
        let bits = REINICIO_DMA | REINICIO_DMA1;
        m.cambiar(reg::SRBM_SOFT_RESET, 0, bits);
        let _ = m.leer(reg::SRBM_SOFT_RESET);
        espera::pausa_us(50);
        m.cambiar(reg::SRBM_SOFT_RESET, bits, 0);
        let _ = m.leer(reg::SRBM_SOFT_RESET);
        espera::pausa_us(50);
        self.encender(gmc)
    }

    fn leida(&self) -> u32 {
        self.bloque.tramos().map_or(0, |t| t.leer32(VALLA))
    }

    pub fn hecha(&self, numero: u32) -> bool {
        // Los números dan la vuelta.
        self.leida().wrapping_sub(numero) < 1 << 31
    }

    /// El número de la última tanda mandada.
    pub fn ultima(&self) -> u32 {
        self.emitida
    }

    pub fn esperar(&self, gmc: &Gmc, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        if !espera::hasta(plazo_us, || self.hecha(numero)) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("el motor de copias {} no llegó a la tanda {numero} (va por la {})", self.nombre(), self.leida()),
            ));
        }
        controlador::pci::dma::recoger();
        gmc.invalidar_hdp();
        Ok(())
    }

    /// Pone los paquetes en el anillo, detrás la marca de fin, y los lanza.
    fn mandar(&mut self, gmc: &Gmc, paquetes: &[u32]) -> Result<u32, Fallo> {
        let numero = self.emitida.wrapping_add(1);
        let valla = self.bloque.direccion + VALLA as u64;
        let mut palabras = Vec::from(paquetes);
        if self.sdma {
            palabras.extend_from_slice(&[5, valla as u32, (valla >> 32) as u32, numero]);
        } else {
            palabras.extend_from_slice(&[6 << 28, valla as u32 & !3, (valla >> 32) as u32 & 0xff, numero]);
        }
        palabras.resize(palabras.len().next_multiple_of(BLOQUE), nop(self.sdma));
        let cuantas = palabras.len() as u32;
        if cuantas > ANILLO / 2 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una tanda de {cuantas} palabras no cabe en el anillo")));
        }
        if self.hecha(self.emitida) {
            self.ocupadas = 0;
        } else if self.ocupadas + cuantas > ANILLO - BLOQUE as u32 {
            self.esperar(gmc, self.emitida, PLAZO_US)?;
            self.ocupadas = 0;
        }
        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo de copias no está en memoria del sistema"));
        };
        for &palabra in &palabras {
            t.escribir32(self.escritura as usize * 4, palabra);
            self.escritura = (self.escritura + 1) % ANILLO;
        }
        self.ocupadas += cuantas;
        self.emitida = numero;
        controlador::pci::dma::publicar();
        gmc.vaciar_hdp();
        let registro = if self.sdma { SDMA0_GFX_RB_WPTR } else { DMA_RB_WPTR };
        gmc.mmio.escribir(registro, self.escritura * 4);
        Ok(numero)
    }

    /// Lanza las órdenes de un programa: `palabras` palabras (múltiplo de 8) en
    /// `direccion` (múltiplo de 32) del espacio del contexto `vmid`.
    pub fn ordenar(&mut self, gmc: &Gmc, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        // El paquete tiene que terminar en un múltiplo de 8 del anillo: empieza
        // en la palabra `en` de cada ocho.
        let vi = self.smu.is_some();
        let en = match (self.sdma, vi) {
            (false, _) => 5,
            (true, false) => 4,
            (true, true) => 2,
        };
        let mut paquete = alloc::vec![nop(self.sdma); ((en + 8 - self.escritura % 8) % 8) as usize];
        let (baja, alta) = (direccion as u32 & !31, (direccion >> 32) as u32);
        if self.sdma {
            paquete.extend_from_slice(&[4 | vmid << 16, baja, alta, palabras]);
        } else {
            paquete.extend_from_slice(&[4 << 28 | vmid << 20, baja, palabras << 12 | alta & 0xff]);
        }
        if vi {
            // La zona de guardado del contexto, sin usar.
            paquete.extend_from_slice(&[0, 0]);
        }
        self.mandar(gmc, &paquete)
    }

    /// Hace las tareas en orden y da el número de la última tanda.
    pub fn hacer(&mut self, gmc: &Gmc, tareas: impl IntoIterator<Item = Tarea>) -> Result<u32, Fallo> {
        let tope = tope(self.sdma);
        let mut paquetes = Vec::new();
        let mut cuantos = 0usize;
        for tarea in tareas {
            let (mut origen, mut destino, mut bytes, relleno) = match tarea {
                Tarea::Copiar { origen, destino, bytes } => (origen, destino, bytes, None),
                Tarea::Rellenar { destino, valor, bytes } => (0, destino, bytes, Some(valor)),
            };
            if relleno.is_some() && (destino % 4 != 0 || bytes % 4 != 0) {
                return Err(Fallo::nuevo(Causa::Argumento, "se rellena de a 4 bytes alineados"));
            }
            while bytes > 0 {
                let ahora = bytes.min(tope);
                match relleno {
                    Some(valor) => paquete_relleno(self.sdma, &mut paquetes, destino, valor, ahora as u32),
                    None => paquete_copia(self.sdma, &mut paquetes, origen, destino, ahora as u32),
                }
                origen += ahora;
                destino += ahora;
                bytes -= ahora;
                cuantos += 1;
                if cuantos == PAQUETES {
                    self.mandar(gmc, &paquetes)?;
                    paquetes.clear();
                    cuantos = 0;
                }
            }
        }
        if cuantos > 0 {
            self.mandar(gmc, &paquetes)?;
        }
        Ok(self.emitida)
    }
}
