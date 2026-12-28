//! El puntero sintético de Hyper-V: un aparato HID que entrega su descriptor de
//! informes por un canal de VMBus. Los datos del protocolo, en I-084.
//! Declaración: `docs/declaraciones/ctl-entrada-hv-raton.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::vmbus::CanalVmbus;
use controlador::familias::entrada::{ControladorEntrada, Entrada, Reanudacion};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};
use hid::{ControladorHid, Datos, Llegada, TipoInforme, Transporte};

/// cfa8b69e-5b4a-4cc0-b98b-8ba1a1f3f95a, en el orden de memoria.
const RATON: [u8; 16] = [0x9e, 0xb6, 0xa8, 0xcf, 0x4a, 0x5b, 0xc0, 0x4c, 0xb9, 0x8b, 0x8b, 0xa1, 0xa1, 0xf3, 0xf9, 0x5a];

const AVISO: u32 = 0;
const ANILLO: usize = 36 * 1024;
const COMPLETADO: u16 = 0xB;
/// Mensaje de la tubería con datos.
const DATOS_DE_TUBERIA: u32 = 1;
const PIDE_PROTOCOLO: u32 = 0;
const RESPUESTA_DE_PROTOCOLO: u32 = 1;
const INFORMACION: u32 = 2;
const ACUSE: u32 = 3;
const INFORME: u32 = 4;
/// Versión 2.0.
const VERSION: u32 = 2 << 16;
/// Donde empieza el descriptor HID dentro de la información inicial.
const DESCRIPTOR_HID: usize = 40;

controlador::modulo! {
    nombre: "ctl-entrada-hv-raton",
    familia: Entrada,
    reglas: &[Regla::vmbus(RATON)],
    firmware: &[],
    iniciar: iniciar,
}

fn u16_en(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}

fn u32_en(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

/// El mensaje de HID dentro de un paquete de la tubería.
fn mensaje(datos: &[u8]) -> Option<&[u8]> {
    if u32_en(datos, 0) != DATOS_DE_TUBERIA {
        return None;
    }
    let largo = u32_en(datos, 4) as usize;
    datos.get(8..8usize.checked_add(largo)?).filter(|m| m.len() >= 8)
}

struct Puntero {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    abierto: bool,
    ausente: bool,
}

/// Lo que dice el aparato de sí mismo al conectar.
struct Informacion {
    fabricante: u16,
    producto: u16,
    version: u16,
    descriptor: Vec<u8>,
}

impl Puntero {
    fn mandar(&self, mensaje: &[u8]) -> Result<(), Fallo> {
        let mut p = Vec::with_capacity(8 + mensaje.len());
        p.extend_from_slice(&DATOS_DE_TUBERIA.to_le_bytes());
        p.extend_from_slice(&(mensaje.len() as u32).to_le_bytes());
        p.extend_from_slice(mensaje);
        self.canal.enviar(1, &p, true)
    }

    fn esperar(&self, tipo: u32) -> Result<Vec<u8>, Fallo> {
        let mut hallado = None;
        espera::hasta(5_000_000, || {
            while let Ok(Some(p)) = self.canal.recibir() {
                if p.tipo != COMPLETADO
                    && let Some(m) = mensaje(&p.datos)
                    && u32_en(m, 0) == tipo
                {
                    hallado = Some(m.to_vec());
                    return true;
                }
            }
            false
        });
        hallado.ok_or_else(|| Fallo::nuevo(Causa::PlazoVencido, format!("el puntero de Hyper-V no mandó el mensaje {}", tipo)))
    }

    fn conectar(&mut self) -> Result<Informacion, Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO).con("al abrir el canal del puntero")?;
        self.abierto = true;
        let mut pedido = [0u8; 12];
        pedido[0..4].copy_from_slice(&PIDE_PROTOCOLO.to_le_bytes());
        pedido[4..8].copy_from_slice(&4u32.to_le_bytes());
        pedido[8..12].copy_from_slice(&VERSION.to_le_bytes());
        self.mandar(&pedido)?;
        let r = self.esperar(RESPUESTA_DE_PROTOCOLO)?;
        if r.get(12).is_none_or(|&a| a == 0) {
            return Err(Fallo::no_soportado("Hyper-V no aprobó el protocolo del puntero"));
        }
        let m = self.esperar(INFORMACION)?;
        let mal = || Fallo::protocolo("la información del puntero de Hyper-V no tiene sentido");
        let hid = m.get(DESCRIPTOR_HID..).filter(|h| h.len() >= 9).ok_or_else(mal)?;
        let largo_hid = usize::from(hid[0]);
        let largo = usize::from(u16_en(hid, 7));
        if largo_hid < 9 || largo == 0 {
            return Err(mal());
        }
        let descriptor = hid.get(largo_hid..largo_hid + largo).ok_or_else(mal)?.to_vec();
        let mut acuse = [0u8; 9];
        acuse[0..4].copy_from_slice(&ACUSE.to_le_bytes());
        acuse[4..8].copy_from_slice(&1u32.to_le_bytes());
        self.mandar(&acuse)?;
        Ok(Informacion { fabricante: u16_en(&m, 12), producto: u16_en(&m, 14), version: u16_en(&m, 16), descriptor })
    }
}

impl Transporte for Puntero {
    fn describir(&self) -> String {
        String::from("Puntero sintético de Hyper-V (HID sobre VMBus)")
    }

    fn pedir(&mut self, _tipo: TipoInforme, _id: u8, _largo: usize) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("el puntero de Hyper-V no contesta pedidos de informes"))
    }

    fn poner(&mut self, _tipo: TipoInforme, _id: u8, _datos: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el puntero de Hyper-V no recibe informes"))
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Llegada {
        let mut llegada = Llegada::default();
        for _ in 0..256 {
            match self.canal.recibir() {
                Ok(Some(p)) => {
                    if p.tipo != COMPLETADO
                        && let Some(m) = mensaje(&p.datos)
                        && u32_en(m, 0) == INFORME
                    {
                        let largo = u32_en(m, 4) as usize;
                        if let Some(informe) = m.get(8..8usize.saturating_add(largo)) {
                            llegada.informes.push(informe.to_vec());
                        }
                    }
                }
                Ok(None) => break,
                Err(f) => {
                    llegada.notas.push(format!("puntero de Hyper-V: {}", f));
                    self.ausente = self.canal.retirado();
                    break;
                }
            }
        }
        llegada
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        if self.abierto {
            if let Err(f) = self.canal.cerrar() {
                return alloc::vec![format!("no se cerró el canal: {}", f)];
            }
            self.abierto = false;
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.conectar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl Drop for Puntero {
    fn drop(&mut self) {
        self.suspender(false);
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut puntero = Puntero { canal: aparato.vmbus()?, avisos, abierto: false, ausente: false };
    let info = puntero.conectar()?;
    let datos = Datos {
        nombre: String::from("Puntero de Hyper-V"),
        fabricante: info.fabricante,
        producto: info.producto,
        version: info.version,
        ..Datos::default()
    };
    ControladorHid::arrancar(puntero, &info.descriptor, datos, diario)
}
