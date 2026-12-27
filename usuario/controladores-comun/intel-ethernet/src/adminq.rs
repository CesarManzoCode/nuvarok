//! Las colas de administración de la serie 700, la 800 y sus funciones
//! virtuales: dos anillos de descriptores de 32 bytes, uno para mandar órdenes
//! al firmware (o a la función física) y otro donde llegan sus avisos. La forma
//! es la misma en las tres; cambian los registros.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Causa, Fallo, espera};

/// Dónde están los registros de las dos colas. El bit 31 del largo las enciende.
#[derive(Clone, Copy, Debug)]
pub struct RegistrosAq {
    pub atq_bajo: usize,
    pub atq_alto: usize,
    pub atq_largo: usize,
    pub atq_cabeza: usize,
    pub atq_cola: usize,
    pub arq_bajo: usize,
    pub arq_alto: usize,
    pub arq_largo: usize,
    pub arq_cabeza: usize,
    pub arq_cola: usize,
}

const ENCENDIDA: u32 = 1 << 31;
const ENTRADAS: usize = 32;
/// Bytes de cada búfer: lo más que admite una orden.
pub const BUFER_AQ: usize = 4096;
const PLAZO_US: u64 = 2_000_000;

pub const AQ_DD: u16 = 1 << 0;
pub const AQ_CMP: u16 = 1 << 1;
pub const AQ_ERR: u16 = 1 << 2;
pub const AQ_LB: u16 = 1 << 9;
/// El búfer lo lee el firmware.
pub const AQ_RD: u16 = 1 << 10;
pub const AQ_BUF: u16 = 1 << 12;
pub const AQ_SI: u16 = 1 << 13;

/// Un descriptor, sin las direcciones del búfer (las pone la cola).
#[derive(Clone, Copy, Debug, Default)]
pub struct Orden {
    pub banderas: u16,
    pub codigo: u16,
    pub largo: u16,
    pub resultado: u16,
    pub galleta_alta: u32,
    pub galleta_baja: u32,
    pub parametros: [u32; 4],
}

impl Orden {
    pub fn nueva(codigo: u16) -> Orden {
        Orden { codigo, banderas: AQ_SI, ..Orden::default() }
    }

    pub fn con(mut self, parametros: [u32; 4]) -> Orden {
        self.parametros = parametros;
        self
    }

    /// Los 16 bytes de parámetros como bytes, para leerlos por campo.
    pub fn bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        for (i, p) in self.parametros.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&p.to_le_bytes());
        }
        b
    }
}

/// Los parámetros desde sus 16 bytes.
pub fn parametros(b: &[u8; 16]) -> [u32; 4] {
    let mut p = [0u32; 4];
    for (i, v) in p.iter_mut().enumerate() {
        *v = u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    }
    p
}

struct Anillos {
    desc: Coherente,
    bufers: Vec<Coherente>,
}

impl Anillos {
    fn nuevos(dma: &Dma) -> Result<Anillos, Fallo> {
        let mut bufers = Vec::with_capacity(ENTRADAS);
        for _ in 0..ENTRADAS {
            bufers.push(dma.coherente(BUFER_AQ)?);
        }
        Ok(Anillos { desc: dma.coherente(ENTRADAS * 32)?, bufers })
    }

    fn escribir(&self, i: usize, o: &Orden) {
        let d = i * 32;
        let dir = self.bufers[i].bus();
        let con_bufer = o.banderas & AQ_BUF != 0;
        self.desc.escribir(d + 8, o.galleta_alta);
        self.desc.escribir(d + 12, o.galleta_baja);
        self.desc.escribir(d + 16, o.parametros[0]);
        self.desc.escribir(d + 20, o.parametros[1]);
        // Con búfer, los parámetros 2 y 3 son su dirección.
        self.desc.escribir(d + 24, if con_bufer { (dir >> 32) as u32 } else { o.parametros[2] });
        self.desc.escribir(d + 28, if con_bufer { dir as u32 } else { o.parametros[3] });
        publicar();
        self.desc.escribir(d, u32::from(o.banderas) | u32::from(o.codigo) << 16);
        self.desc.escribir(d + 4, u32::from(o.largo) | u32::from(o.resultado) << 16);
    }

    fn leer(&self, i: usize) -> Orden {
        let d = i * 32;
        let a = self.desc.leer32(d);
        recoger();
        let b = self.desc.leer32(d + 4);
        Orden {
            banderas: a as u16,
            codigo: (a >> 16) as u16,
            largo: b as u16,
            resultado: (b >> 16) as u16,
            galleta_alta: self.desc.leer32(d + 8),
            galleta_baja: self.desc.leer32(d + 12),
            parametros: [self.desc.leer32(d + 16), self.desc.leer32(d + 20), self.desc.leer32(d + 24), self.desc.leer32(d + 28)],
        }
    }
}

/// Un aviso llegado por la cola de recepción.
pub struct Evento {
    pub orden: Orden,
    pub datos: Vec<u8>,
}

pub struct ColaAdmin {
    regs: RegistrosAq,
    envio: Anillos,
    recibo: Anillos,
    siguiente_envio: usize,
    siguiente_recibo: usize,
    encendida: bool,
    /// Avisos que llegaron mientras se esperaba otra cosa.
    pendientes: Vec<Evento>,
}

impl ColaAdmin {
    pub fn nueva(dma: &Dma, regs: RegistrosAq) -> Result<ColaAdmin, Fallo> {
        Ok(ColaAdmin {
            regs,
            envio: Anillos::nuevos(dma)?,
            recibo: Anillos::nuevos(dma)?,
            siguiente_envio: 0,
            siguiente_recibo: 0,
            encendida: false,
            pendientes: Vec::new(),
        })
    }

    /// Un descriptor de recepción libre.
    fn vacia() -> Orden {
        Orden { banderas: AQ_BUF | if BUFER_AQ > 512 { AQ_LB } else { 0 }, largo: BUFER_AQ as u16, ..Orden::default() }
    }

    /// Programa los dos anillos. El bus maestro tiene que estar encendido.
    pub fn encender(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.apagar(r);
        let g = self.regs;
        self.envio.desc.poner_cero(0, ENTRADAS * 32);
        self.recibo.desc.poner_cero(0, ENTRADAS * 32);
        for i in 0..ENTRADAS {
            self.recibo.escribir(i, &ColaAdmin::vacia());
        }
        publicar();
        (self.siguiente_envio, self.siguiente_recibo) = (0, 0);
        self.pendientes.clear();
        r.escribir32(g.atq_cabeza, 0);
        r.escribir32(g.atq_cola, 0);
        r.escribir32(g.atq_bajo, self.envio.desc.bus() as u32);
        r.escribir32(g.atq_alto, (self.envio.desc.bus() >> 32) as u32);
        r.escribir32(g.atq_largo, ENTRADAS as u32 | ENCENDIDA);
        r.escribir32(g.arq_cabeza, 0);
        r.escribir32(g.arq_cola, 0);
        r.escribir32(g.arq_bajo, self.recibo.desc.bus() as u32);
        r.escribir32(g.arq_alto, (self.recibo.desc.bus() >> 32) as u32);
        r.escribir32(g.arq_largo, ENTRADAS as u32 | ENCENDIDA);
        r.escribir32(g.arq_cola, (ENTRADAS - 1) as u32);
        let leido = r.leer32(g.atq_bajo);
        if leido != self.envio.desc.bus() as u32 {
            return Err(Fallo::protocolo(format!(
                "la cola de administración no se programó: ATQBAL quedó en {leido:#x} (el PF puede no estar listo)"
            )));
        }
        self.encendida = true;
        Ok(())
    }

    pub fn apagar(&mut self, r: &Registros) {
        let g = self.regs;
        r.escribir32(g.atq_largo, 0);
        r.escribir32(g.arq_largo, 0);
        r.escribir32(g.atq_cabeza, 0);
        r.escribir32(g.atq_cola, 0);
        r.escribir32(g.arq_cabeza, 0);
        r.escribir32(g.arq_cola, 0);
        r.escribir32(g.atq_bajo, 0);
        r.escribir32(g.atq_alto, 0);
        r.escribir32(g.arq_bajo, 0);
        r.escribir32(g.arq_alto, 0);
        self.encendida = false;
    }

    pub fn encendida(&self) -> bool {
        self.encendida
    }

    /// Manda una orden y espera su respuesta. `datos`, si los hay, van en el
    /// búfer (`AQ_RD` si los lee el firmware) y vuelven con lo que escribió. Un
    /// código de retorno distinto de 0 es un fallo que lo dice.
    pub fn mandar(&mut self, r: &Registros, orden: Orden, datos: Option<&mut [u8]>) -> Result<Orden, Fallo> {
        let (o, resultado) = self.mandar_crudo(r, orden, datos)?;
        if resultado != 0 {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("la orden de administración {:#06x} fue rechazada con el código {}", orden.codigo, resultado),
            ));
        }
        Ok(o)
    }

    /// Como `mandar`, devolviendo el código de retorno en vez de fallar.
    pub fn mandar_crudo(&mut self, r: &Registros, mut orden: Orden, datos: Option<&mut [u8]>) -> Result<(Orden, u16), Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la cola de administración está apagada"));
        }
        let g = self.regs;
        let i = self.siguiente_envio;
        let largo = datos.as_ref().map_or(0, |d| d.len());
        if largo > BUFER_AQ {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{largo} bytes en una orden de administración")));
        }
        if let Some(d) = datos.as_ref() {
            self.envio.bufers[i].poner_cero(0, BUFER_AQ);
            self.envio.bufers[i].copiar_a(0, d);
            orden.banderas |= AQ_BUF | if largo > 512 { AQ_LB } else { 0 };
            orden.largo = largo as u16;
        }
        self.envio.escribir(i, &orden);
        publicar();
        self.siguiente_envio = (i + 1) % ENTRADAS;
        r.escribir32(g.atq_cola, self.siguiente_envio as u32);
        let meta = self.siguiente_envio as u32;
        if !espera::hasta(PLAZO_US, || r.leer32(g.atq_cabeza) & 0x3ff == meta) {
            return Err(Fallo::plazo(&format!(
                "la orden de administración {:#06x} (cabeza {:#x}, cola {:#x}, largo {:#x})",
                orden.codigo,
                r.leer32(g.atq_cabeza),
                r.leer32(g.atq_cola),
                r.leer32(g.atq_largo)
            )));
        }
        let resp = self.envio.leer(i);
        if resp.banderas & AQ_DD == 0 {
            return Err(Fallo::protocolo(format!("la orden {:#06x} avanzó la cabeza sin marcar DD", orden.codigo)));
        }
        if let Some(d) = datos {
            self.envio.bufers[i].copiar_de(0, d);
        }
        Ok((resp, resp.resultado))
    }

    /// El siguiente aviso llegado, si lo hay.
    pub fn evento(&mut self, r: &Registros) -> Option<Evento> {
        if !self.pendientes.is_empty() {
            return Some(self.pendientes.remove(0));
        }
        self.evento_nuevo(r)
    }

    fn evento_nuevo(&mut self, r: &Registros) -> Option<Evento> {
        if !self.encendida {
            return None;
        }
        let g = self.regs;
        let cabeza = (r.leer32(g.arq_cabeza) & 0x3ff) as usize;
        let i = self.siguiente_recibo;
        if cabeza == i || cabeza >= ENTRADAS {
            return None;
        }
        let orden = self.recibo.leer(i);
        let largo = usize::from(orden.largo).min(BUFER_AQ);
        let mut datos = alloc::vec![0u8; largo];
        self.recibo.bufers[i].copiar_de(0, &mut datos);
        self.recibo.escribir(i, &ColaAdmin::vacia());
        publicar();
        r.escribir32(g.arq_cola, i as u32);
        self.siguiente_recibo = (i + 1) % ENTRADAS;
        Some(Evento { orden, datos })
    }

    /// Espera un aviso que cumpla `quiere`; los demás quedan para `evento`.
    pub fn esperar_evento(
        &mut self,
        r: &Registros,
        plazo_us: u64,
        mut quiere: impl FnMut(&Orden) -> bool,
    ) -> Result<Evento, Fallo> {
        if let Some(p) = self.pendientes.iter().position(|e| quiere(&e.orden)) {
            return Ok(self.pendientes.remove(p));
        }
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            while let Some(e) = self.evento_nuevo(r) {
                if quiere(&e.orden) {
                    hallado = Some(e);
                    return true;
                }
                if self.pendientes.len() < 64 {
                    self.pendientes.push(e);
                }
            }
            false
        });
        hallado.ok_or_else(|| Fallo::plazo("la respuesta por la cola de recepción de administración"))
    }
}
