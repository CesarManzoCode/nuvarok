//! El canal HWRM: se escribe la petición en la ventana del BAR 0 y el firmware
//! contesta en memoria del equipo.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Dma, Registros};
use controlador::{Con, Fallo, espera};

use crate::regs::*;

const BLOQUE: usize = 4096;

/// Una petición: la cabecera la pone `enviar`.
pub struct Peticion {
    pub codigo: u16,
    pub datos: Vec<u8>,
}

impl Peticion {
    pub fn nueva(codigo: u16, largo: usize) -> Peticion {
        Peticion { codigo, datos: alloc::vec![0; largo] }
    }

    pub fn bytes(&mut self, d: usize, v: &[u8]) -> &mut Peticion {
        if let Some(t) = self.datos.get_mut(d..d + v.len()) {
            t.copy_from_slice(v);
        }
        self
    }

    pub fn u8(&mut self, d: usize, v: u8) -> &mut Peticion {
        self.bytes(d, &[v])
    }

    pub fn u16(&mut self, d: usize, v: u16) -> &mut Peticion {
        self.bytes(d, &v.to_le_bytes())
    }

    pub fn u32(&mut self, d: usize, v: u32) -> &mut Peticion {
        self.bytes(d, &v.to_le_bytes())
    }

    pub fn u64(&mut self, d: usize, v: u64) -> &mut Peticion {
        self.bytes(d, &v.to_le_bytes())
    }
}

/// La respuesta, copiada; lo que no llegó se lee como 0.
pub struct Respuesta(Vec<u8>);

impl Respuesta {
    pub fn u8(&self, d: usize) -> u8 {
        self.0.get(d).copied().unwrap_or(0)
    }

    pub fn u16(&self, d: usize) -> u16 {
        u16::from(self.u8(d)) | u16::from(self.u8(d + 1)) << 8
    }

    pub fn u32(&self, d: usize) -> u32 {
        u32::from(self.u16(d)) | u32::from(self.u16(d + 2)) << 16
    }

    pub fn u64(&self, d: usize) -> u64 {
        u64::from(self.u32(d)) | u64::from(self.u32(d + 4)) << 32
    }
}

pub struct Hwrm {
    pub regs: Registros,
    respuesta: Coherente,
    /// Para las peticiones que no caben en la ventana.
    larga: Coherente,
    secuencia: u16,
    pub plazo_ms: u32,
    pub siempre_corta: bool,
    /// El firmware dejó de contestar.
    pub mudo: bool,
}

impl Hwrm {
    pub fn nuevo(regs: Registros, dma: &Dma) -> Result<Hwrm, Fallo> {
        Ok(Hwrm {
            regs,
            respuesta: dma.coherente(BLOQUE).con("la respuesta de HWRM")?,
            larga: dma.coherente(BLOQUE).con("la petición larga de HWRM")?,
            secuencia: 0,
            plazo_ms: 5000,
            siempre_corta: false,
            mudo: false,
        })
    }

    pub fn enviar(&mut self, mut p: Peticion) -> Result<Respuesta, Fallo> {
        self.secuencia = self.secuencia.wrapping_add(1);
        let secuencia = self.secuencia;
        let codigo = p.codigo;
        p.u16(0, codigo).u16(2, 0xffff).u16(4, secuencia).u16(6, 0xffff).u64(8, self.respuesta.bus());
        if p.datos.len() > BLOQUE {
            return Err(Fallo::protocolo("petición HWRM demasiado larga"));
        }
        self.respuesta.poner_cero(0, BLOQUE);
        let mut ventana = [0u8; CANAL_LARGO];
        if self.siempre_corta || p.datos.len() > CANAL_LARGO {
            self.larga.poner_cero(0, BLOQUE);
            self.larga.copiar_a(0, &p.datos);
            let mut corta = Peticion::nueva(codigo, 16);
            corta.u16(0, codigo).u16(2, FIRMA_CORTA).u16(6, p.datos.len() as u16).u64(8, self.larga.bus());
            ventana[..16].copy_from_slice(&corta.datos);
        } else {
            ventana[..p.datos.len()].copy_from_slice(&p.datos);
        }
        dma::publicar();
        for (i, t) in ventana.chunks_exact(4).enumerate() {
            self.regs.escribir32(CANAL + i * 4, u32::from_le_bytes([t[0], t[1], t[2], t[3]]));
        }
        self.regs.escribir32(CANAL_AVISO, 1);
        let r = &self.respuesta;
        let mut largo = 0;
        let llego = espera::hasta(u64::from(self.plazo_ms) * 1000, || {
            let w = r.leer32(4);
            let n = (w >> 16) as usize;
            if w as u16 != secuencia || !(8..=BLOQUE).contains(&n) {
                return false;
            }
            largo = n;
            // El último byte se escribe al final.
            (r.leer32((n - 1) & !3) >> (8 * ((n - 1) % 4))) & 0xff == 1
        });
        if !llego {
            self.mudo = true;
            return Err(Fallo::plazo(&format!("la orden HWRM {:#x}", codigo)));
        }
        dma::recoger();
        let mut datos = alloc::vec![0u8; largo];
        self.respuesta.copiar_de(0, &mut datos);
        let respuesta = Respuesta(datos);
        match respuesta.u16(0) {
            0 => Ok(respuesta),
            e => Err(Fallo::protocolo(format!("el firmware rechazó la orden HWRM {:#x} con el error {:#x}", codigo, e))),
        }
    }
}
