//! El transporte de los mensajes SOF por las puertas de Intel: se manda uno, se
//! espera su respuesta con plazo y entretanto se atiende lo que el DSP avisa.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::Causa;
use controlador::Fallo;
use nv::tiempo::{Duracion, Instante};
use sof::buzon::{Buzon, Respuesta4};
use sof::{ipc3, ipc4};

use crate::puerta::Puerta;

/// `SOF_IPC_PANIC_MAGIC`: el firmware IPC 3 se cayó.
const PANICO_MAGIA: u32 = 0x0dea_d000;
const PANICO_MASCARA: u32 = 0x0fff_f000;
/// Guardar el contexto y apagar el reloj no dejan respuesta en el buzón.
const PM_GUARDAR: u32 = 0x4000_0000 | 0x0001_0000;
const PM_PUERTA: u32 = 0x4000_0000 | 0x0008_0000;
/// Lo más largo que puede medir un mensaje IPC 3.
const LARGO_MAXIMO: usize = 4096;
const PLAZO_MS: u64 = 500;

/// Lo que el DSP ha dicho por su cuenta.
pub enum Novedad {
    /// El firmware IPC 3 está listo: su mensaje entero, con los datos añadidos.
    Listo3(Vec<u8>),
    Listo4,
    Xrun(u32),
    Recurso(u32, u32),
    /// El firmware se cayó: hay que reiniciar el DSP.
    Caido(String),
}

pub struct Canal {
    pub puerta: Puerta,
    pub ipc4: bool,
    pub novedades: Vec<Novedad>,
    /// El firmware dejó de responder o avisó que se cayó.
    pub caido: bool,
    pub mensajes: u64,
}

fn u32_en(b: &[u8], en: usize) -> u32 {
    b.get(en..en + 4).map_or(0, |t| u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
}

impl Canal {
    pub fn nuevo(puerta: Puerta, ipc4: bool) -> Canal {
        Canal { puerta, ipc4, novedades: Vec::new(), caido: false, mensajes: 0 }
    }

    /// Lee del buzón de subida el mensaje IPC 3 que haya, entero.
    fn leer3(&self, desde: usize) -> Vec<u8> {
        let cabecera = self.puerta.ventana.leer_bytes(desde, 8);
        let largo = (u32_en(&cabecera, 0) as usize).clamp(8, LARGO_MAXIMO);
        self.puerta.ventana.leer_bytes(desde, largo)
    }

    fn caer(&mut self, por: String) {
        self.caido = true;
        self.novedades.push(Novedad::Caido(por));
    }

    /// Trata un mensaje entrante que no es la respuesta esperada.
    fn avisado(&mut self, primario: u32, extension: u32) {
        if self.ipc4 {
            match ipc4::clasificar(primario) {
                ipc4::Entrante::FwListo => self.novedades.push(Novedad::Listo4),
                ipc4::Entrante::Recurso => self.novedades.push(Novedad::Recurso(primario, extension)),
                ipc4::Entrante::Excepcion => self.caer(format!("el firmware avisa una excepción ({primario:#010x} {extension:#010x})")),
                ipc4::Entrante::Respuesta | ipc4::Entrante::Otro(_) => {}
            }
        } else if primario & PANICO_MASCARA == PANICO_MAGIA {
            self.caer(format!("pánico del firmware: código {primario:#010x}, contexto en {extension:#x}"));
        } else {
            let m = self.leer3(self.puerta.subida);
            if u32_en(&m, 4) == ipc3::GLB_FW_LISTO {
                // Los datos añadidos siguen al mensaje, hasta 4 KiB.
                self.novedades.push(Novedad::Listo3(self.puerta.ventana.leer_bytes(self.puerta.subida, LARGO_MAXIMO)));
            } else if let ipc3::Aviso::Xrun { comp_id } = ipc3::leer_aviso(&m) {
                self.novedades.push(Novedad::Xrun(comp_id));
            }
        }
    }

    /// Lo que haya llegado sin que se preguntara nada.
    pub fn atender(&mut self) {
        // Una tanda acotada: un DSP que no deja de avisar no detiene al módulo.
        for _ in 0..16 {
            self.puerta.hecho();
            let Some((primario, extension)) = self.puerta.entrante() else { break };
            self.avisado(primario, extension);
            self.puerta.reconocer();
        }
    }

    /// Espera a que el firmware diga que está listo.
    pub fn esperar_listo(&mut self, plazo_ms: u64) -> Result<(), Fallo> {
        let fin = Instante::ahora().mas(Duracion::desde_ms(plazo_ms));
        loop {
            self.atender();
            if self.novedades.iter().any(|n| matches!(n, Novedad::Listo3(_) | Novedad::Listo4)) {
                return Ok(());
            }
            if let Some(Novedad::Caido(t)) = self.novedades.iter().find(|n| matches!(n, Novedad::Caido(_))) {
                return Err(Fallo::protocolo(t.clone()));
            }
            if fin.vencido() {
                let (estado, error) = self.puerta.estado_rom();
                return Err(Fallo::plazo(&format!("FW_READY (estado {estado:#010x}, error {error:#010x})")));
            }
            nv::hilo::dormir(Duracion::desde_ms(1));
        }
    }

    fn exigir_vivo(&self) -> Result<(), Fallo> {
        if self.caido {
            return Err(Fallo::nuevo(Causa::Protocolo, "el firmware del DSP está caído"));
        }
        Ok(())
    }
}

impl Buzon for Canal {
    fn pedir3(&mut self, mensaje: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.exigir_vivo()?;
        self.atender();
        let cmd = u32_en(mensaje, 4);
        self.puerta.ventana.escribir_bytes(self.puerta.bajada, mensaje);
        self.puerta.tocar(0, 0);
        self.mensajes += 1;
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            if let Some((primario, extension)) = self.puerta.entrante() {
                self.avisado(primario, extension);
                self.puerta.reconocer();
                self.exigir_vivo()?;
            }
            if self.puerta.hecho() {
                if cmd & 0xffff_0000 == PM_GUARDAR || cmd & 0xffff_0000 == PM_PUERTA {
                    let mut r = Vec::with_capacity(12);
                    for v in [12u32, cmd, 0] {
                        r.extend_from_slice(&v.to_le_bytes());
                    }
                    return Ok(r);
                }
                return Ok(self.leer3(self.puerta.bajada));
            }
            if fin.vencido() {
                self.caer(format!("el DSP no contesta a {}", ipc3::nombre(cmd)));
                return Err(Fallo::plazo(&format!("la respuesta a {}", ipc3::nombre(cmd))));
            }
            nv::hilo::dormir(Duracion::desde_us(50));
        }
    }

    fn pedir4(&mut self, primario: u32, extension: u32, datos: &[u8], respuesta_max: usize) -> Result<Respuesta4, Fallo> {
        self.exigir_vivo()?;
        self.atender();
        if !datos.is_empty() {
            self.puerta.ventana.escribir_bytes(self.puerta.bajada, datos);
        }
        self.puerta.tocar(primario, extension);
        self.mensajes += 1;
        let fin = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            self.puerta.hecho();
            if let Some((pri, ext)) = self.puerta.entrante() {
                if matches!(ipc4::clasificar(pri), ipc4::Entrante::Respuesta) {
                    let datos = self.puerta.ventana.leer_bytes(self.puerta.subida, respuesta_max.min(LARGO_MAXIMO));
                    self.puerta.reconocer();
                    return Ok(Respuesta4 { primario: pri, extension: ext, datos });
                }
                self.avisado(pri, ext);
                self.puerta.reconocer();
                self.exigir_vivo()?;
            }
            if fin.vencido() {
                self.caer(format!("el DSP no contesta a {primario:#010x}"));
                return Err(Fallo::plazo(&format!("la respuesta a {primario:#010x} {extension:#010x}")));
            }
            nv::hilo::dormir(Duracion::desde_us(50));
        }
    }
}
