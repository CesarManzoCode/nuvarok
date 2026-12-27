//! Lo que llega del firmware: respuestas, avisos y tramas, todo por un anillo.
//!
//! Los buffers son de una página y no salen de aquí: cada paquete se copia y su
//! buffer vuelve enseguida al anillo, así el chip nunca se queda sin lugar por
//! lo que tarde quien los procesa.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Tramos};
use controlador::Fallo;

use crate::chip::{Familia, Mac};
use crate::reg::*;
use crate::transporte::Transporte;

const BUFFER: usize = 4096;
/// Los que se dejan sin entregar, para que el anillo lleno no parezca vacío; el
/// índice se escribe de a 8.
const MARGEN: usize = 8;
/// El fin de los paquetes de un buffer.
const NADA: u32 = 0x5555_0000;
const LARGO: u32 = 0x3fff;
/// Lo más que ocupa un paquete.
const PARTES: usize = 6;

/// Un paquete del firmware.
#[derive(Clone, Debug, Default)]
pub struct Paq {
    pub orden: u8,
    /// El grupo; el bit 6 dice que la orden falló.
    pub grupo: u8,
    pub secuencia: u16,
    pub datos: Vec<u8>,
}

impl Paq {
    pub fn es(&self, grupo: u8, orden: u8) -> bool {
        self.orden == orden && (self.grupo == grupo || self.grupo <= 1 && grupo <= 1)
    }

    /// Lo manda el firmware por su cuenta y no contesta nada.
    pub fn suelto(&self) -> bool {
        self.secuencia & 0x8000 != 0
    }

    pub fn cola(&self) -> usize {
        usize::from(self.secuencia >> 8 & 0x1f)
    }

    pub fn indice(&self) -> usize {
        usize::from(self.secuencia & 0xff)
    }
}

pub(crate) struct AnilloRx {
    n: usize,
    libres: Coherente,
    usados: Option<Coherente>,
    estado: Coherente,
    buffers: Tramos,
    lee: usize,
    escribe: usize,
}

impl AnilloRx {
    pub(crate) fn nuevo(dma: &Dma, mac: &Mac) -> Result<AnilloRx, Fallo> {
        let n = mac.buffers;
        let ax210 = mac.familia >= Familia::Ax210;
        let entrada = if ax210 {
            16
        } else if mac.rfh() {
            8
        } else {
            4
        };
        let usado = match mac.familia {
            f if f >= Familia::Bz => 4,
            Familia::Ax210 => 32,
            _ => 4,
        };
        Ok(AnilloRx {
            n,
            libres: dma.coherente(n * entrada)?,
            usados: if mac.rfh() { Some(dma.coherente(n * usado)?) } else { None },
            estado: dma.coherente(4096)?,
            buffers: dma.tramos(n * BUFFER)?,
            lee: 0,
            escribe: 0,
        })
    }

    fn bus(&self, buffer: usize) -> Result<u64, Fallo> {
        self.buffers.bus_en(buffer * BUFFER).ok_or_else(|| Fallo::protocolo("buffer de recepción sin dirección de bus"))
    }

    /// Pone el buffer en la siguiente entrada libre.
    fn entregar(&mut self, mac: &Mac, buffer: usize) -> Result<(), Fallo> {
        let bus = self.bus(buffer)?;
        let en = self.escribe;
        if mac.familia >= Familia::Ax210 {
            self.libres.escribir::<u64>(en * 16, buffer as u64 + 1);
            self.libres.escribir::<u64>(en * 16 + 8, bus);
        } else if mac.rfh() {
            self.libres.escribir::<u64>(en * 8, bus | (buffer as u64 + 1));
        } else {
            self.libres.escribir::<u32>(en * 4, (bus >> 8) as u32);
        }
        self.escribe = (en + 1) % self.n;
        Ok(())
    }

    fn reiniciar(&mut self, mac: &Mac) -> Result<(), Fallo> {
        self.lee = 0;
        self.escribe = 0;
        self.estado.poner_cero(0, self.estado.largo());
        if let Some(u) = &self.usados {
            u.poner_cero(0, u.largo());
        }
        for buffer in 0..self.n - MARGEN {
            self.entregar(mac, buffer)?;
        }
        Ok(())
    }

    fn cerrados(&self, mac: &Mac) -> usize {
        // SEGURIDAD: cualquier contenido es un `u16`.
        let v: u16 = unsafe { self.estado.leer(0) };
        let v = if mac.familia >= Familia::Ax210 { v } else { v & 0xfff };
        usize::from(v) % self.n
    }

    /// El buffer de la entrada `en` y si el paquete sigue en la siguiente.
    fn usado(&self, mac: &Mac, en: usize) -> Option<(usize, bool)> {
        let Some(usados) = &self.usados else {
            return Some((en, false));
        };
        let (numero, sigue) = match mac.familia {
            f if f >= Familia::Bz => {
                let v = usados.leer32(en * 4);
                (v & 0xffff, v >> 16 & 1 == 1)
            }
            Familia::Ax210 => {
                let v = usados.leer32(en * 32 + 4);
                (v & 0xffff, v >> 16 & 1 == 1)
            }
            _ => (usados.leer32(en * 4) & 0xfff, false),
        };
        let buffer = (numero as usize).checked_sub(1).filter(|b| *b < self.n)?;
        Some((buffer, sigue))
    }

    /// Los datos para el contexto de arranque.
    pub(crate) fn direcciones(&self) -> (u64, u64, u64) {
        (self.libres.bus(), self.usados.as_ref().map_or(0, |u| u.bus()), self.estado.bus())
    }
}

impl Transporte {
    /// Prepara el anillo y, en la primera generación, se lo da al chip. En la
    /// segunda lo configura el firmware con lo que dice el contexto.
    pub(crate) fn preparar_rx(&mut self) -> Result<(), Fallo> {
        let mac = self.mac;
        self.rx.reiniciar(&mac)?;
        self.recibidos.clear();
        self.r.escribir8(INT_COALESCING, COALESCE_NORMAL);
        if mac.gen2() {
            return Ok(());
        }
        let (libres, usados, estado) = self.rx.direcciones();
        if mac.rfh() {
            self.con_nic(|t| {
                t.poner_prph(RFH_DMA_CFG, 0);
                t.poner_prph(RFH_RXQ_ACTIVE, 0);
                for (d, v) in [(RFH_FRBDCB_BA, libres), (RFH_URBDCB_BA, usados), (RFH_STTS_WPTR, estado)] {
                    t.poner_prph(d, v as u32);
                    t.poner_prph(d + 4, (v >> 32) as u32);
                }
                t.poner_prph(RFH_FRBDCB_WIDX, 0);
                t.poner_prph(RFH_FRBDCB_RIDX, 0);
                t.poner_prph(RFH_URBDCB_WIDX, 0);
                // DMA encendido, buffers de 4 KiB, 512 entradas, tramas grandes
                // fuera y mínimo de 4 a 8 buffers.
                t.poner_prph(RFH_DMA_CFG, RFH_DMA_IDLE | 0x4 << 16 | 0x9 << 20 | 3 << 24 | 1 << 26);
                // Con snoop; los integrados mueven de a 64 bytes y los otros de a 128.
                t.poner_prph(RFH_GEN_CFG, 1 << 1 | 1 << 0 | u32::from(!mac.integrado) << 4);
                t.poner_prph(RFH_RXQ_ACTIVE, 1 << 16 | 1);
            })?;
        } else {
            self.con_nic(|t| {
                t.r.escribir32(FH_RCSR_CONFIG, 0);
                t.r.escribir32(FH_RCSR_RBDCB_WPTR, 0);
                t.r.escribir32(FH_RCSR_FLUSH, 0);
                t.r.escribir32(FH_RX_RDPTR, 0);
                t.r.escribir32(FH_RX_WPTR, 0);
                t.r.escribir32(FH_RX_RBDCB_BASE, (libres >> 8) as u32);
                t.r.escribir32(FH_RX_STTS_WPTR, (estado >> 4) as u32);
                // Encendido, 256 entradas, avisa al equipo a los 0x11 × 32 µs y
                // no se fía de que la cola interna diga estar vacía.
                t.r.escribir32(FH_RCSR_CONFIG, 1 << 31 | 1 << 2 | 1 << 12 | 0x11 << 4 | 8 << 20);
            })?;
            if mac.modo_agrupar {
                self.r.cambiar32(INT_COALESCING, 0, COALESCE_OPER_MODE);
            }
        }
        self.reponer_rx();
        Ok(())
    }

    /// Le dice al chip hasta dónde hay buffers.
    pub(crate) fn reponer_rx(&mut self) {
        publicar();
        let hasta = (self.rx.escribe & !7) as u32;
        if !self.mac.rfh() {
            // Sin registros sombra la escritura se pierde con el chip dormido.
            if self.mac.sombra {
                self.r.escribir32(FH_RX_WPTR, hasta);
            } else {
                let _ = self.con_nic(|t| t.r.escribir32(FH_RX_WPTR, hasta));
            }
        } else if self.mac.familia >= Familia::Bz {
            self.r.escribir32(HBUS_WRPTR, hasta | 512 << 16);
        } else {
            self.r.escribir32(RFH_WIDX_TRG, hasta);
        }
    }

    pub(crate) fn parar_rx(&mut self) {
        let familia = self.mac.familia;
        let quieto = self.con_nic(|t| {
            if familia >= Familia::Ax210 {
                t.poner_umac(RFH_DMA_CFG_AX210, 0);
                espera::hasta(1000, || t.umac(RFH_GEN_STATUS_AX210) & RFH_DMA_IDLE != 0)
            } else if t.mac.rfh() {
                t.poner_prph(RFH_DMA_CFG, 0);
                espera::hasta(1000, || t.prph(RFH_GEN_STATUS) & RFH_DMA_IDLE != 0)
            } else {
                t.r.escribir32(FH_RCSR_CONFIG, 0);
                espera::hasta(1000, || t.r.leer32(FH_RSSR_STATUS) & FH_RX_IDLE != 0)
            }
        });
        if let Ok(false) = quieto {
            self.nota(String::from("la recepción no se detuvo en 1 ms"));
        }
    }

    /// Saca del anillo todo lo que haya: las respuestas van a su orden y lo demás
    /// a `recibidos`.
    pub(crate) fn leer_anillo(&mut self) {
        if self.ausente || !self.encendido {
            return;
        }
        let mac = self.mac;
        let hasta = self.rx.cerrados(&mac);
        recoger();
        let (n, inicio) = (self.rx.n, self.rx.lee);
        while self.rx.lee != hasta {
            let mut partes: Vec<usize> = Vec::with_capacity(1);
            let mut en = self.rx.lee;
            let mut entero = false;
            let mut malo = false;
            loop {
                match self.rx.usado(&mac, en) {
                    Some((b, sigue)) => {
                        partes.push(b);
                        entero = !sigue;
                    }
                    None => malo = true,
                }
                en = (en + 1) % n;
                if entero || malo || en == hasta || partes.len() == PARTES {
                    break;
                }
            }
            if malo {
                self.nota(format!("la entrada {} de recepción trae un número de buffer que no existe", self.rx.lee));
                self.caido = true;
                let _ = self.forzar_nmi();
                return;
            }
            if !entero && partes.len() < PARTES {
                // Todavía no llega el resto.
                break;
            }
            if entero {
                self.desarmar(&partes);
            } else {
                self.nota(format!("un paquete ocupa más de {} buffers; se descarta", PARTES));
            }
            self.rx.lee = en;
            for b in partes {
                // Sin aparato nuevo que medir, la dirección ya se comprobó.
                let _ = self.rx.entregar(&mac, b);
            }
        }
        if self.rx.lee != inicio {
            self.reponer_rx();
        }
    }

    fn desarmar(&mut self, partes: &[usize]) {
        let base = partes[0] * BUFFER;
        let mut en = 0usize;
        while en + 8 <= BUFFER {
            let marca = self.rx.buffers.leer32(base + en);
            if marca == NADA {
                break;
            }
            let largo = (marca & LARGO) as usize + 4;
            if largo < 8 || en + largo > partes.len() * BUFFER {
                break;
            }
            let mut bytes = Vec::new();
            bytes.resize(largo - 4, 0u8);
            // El paquete sigue al comienzo del próximo buffer.
            let mut puesto = 0;
            let mut desde = en + 4;
            while puesto < bytes.len() {
                let Some(b) = partes.get(desde / BUFFER) else { break };
                let aqui = (BUFFER - desde % BUFFER).min(bytes.len() - puesto);
                self.rx.buffers.copiar_de(b * BUFFER + desde % BUFFER, &mut bytes[puesto..puesto + aqui]);
                puesto += aqui;
                desde += aqui;
            }
            let cabeza = [bytes[0], bytes[1], bytes[2], bytes[3]];
            bytes.drain(..4);
            let paq = Paq { orden: cabeza[0], grupo: cabeza[1], secuencia: u16::from_le_bytes([cabeza[2], cabeza[3]]), datos: bytes };
            if let Some(p) = self.contestar(paq) {
                self.recibidos.push_back(p);
            }
            if self.mac.familia >= Familia::Ax210 {
                break;
            }
            en += (largo + 0x3f) & !0x3f;
        }
    }

    /// El siguiente paquete sin atender.
    pub fn recoger(&mut self) -> Option<Paq> {
        self.recibidos.pop_front()
    }

    pub fn hay_recibidos(&self) -> bool {
        !self.recibidos.is_empty()
    }

    /// Mira causas y anillo sin esperar la interrupción.
    pub fn girar(&mut self) {
        self.mirar();
        self.leer_anillo();
    }

    /// Espera un aviso del firmware. Lo demás que llegue queda para `recoger`, en
    /// su orden.
    pub fn esperar_aviso(&mut self, grupo: u8, orden: u8, plazo_us: u64) -> Result<Paq, Fallo> {
        self.esperar_uno(&format!("el aviso {:#04x}/{:#04x} del firmware", grupo, orden), plazo_us, |p| p.es(grupo, orden))
    }

    pub fn esperar_uno(&mut self, que: &str, plazo_us: u64, sirve: impl Fn(&Paq) -> bool) -> Result<Paq, Fallo> {
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            self.girar();
            hallado = self.recibidos.iter().position(&sirve);
            hallado.is_some() || self.vistas.error() || self.ausente
        });
        if let Some(p) = hallado.and_then(|n| self.recibidos.remove(n)) {
            return Ok(p);
        }
        self.comprobar_presencia()?;
        if self.vistas.error() {
            self.caido = true;
            return Err(Fallo::protocolo(format!("el firmware falló mientras se esperaba {}", que)));
        }
        Err(Fallo::plazo(&format!("esperar {}", que)))
    }
}
