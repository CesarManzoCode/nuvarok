//! Las órdenes de IPTS al motor y la memoria que comparten: dieciséis búferes
//! de datos, sus dieciséis de vuelta y uno para mandarle informes HID.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::pci::dma::recoger;
use controlador::pci::{Coherente, Dma};
use controlador::{Fallo, espera};

use crate::mei::Mei;

/// El cliente de IPTS en el motor.
const UUID: [u8; 16] = [0x70, 0x08, 0x8d, 0x3e, 0x1a, 0x27, 0x08, 0x42, 0x8e, 0xb5, 0x9a, 0xcb, 0x94, 0x02, 0xae, 0x04];

const DATOS_DEL_APARATO: u32 = 0x01;
const PONER_MODO: u32 = 0x02;
const PONER_MEMORIA: u32 = 0x03;
const AQUIETAR: u32 = 0x04;
const LISTO_PARA_DATOS: u32 = 0x05;
const DEVOLVER: u32 = 0x06;
const AVISAR_LISTO: u32 = 0x08;
const PEDIR_DESCRIPTOR: u32 = 0x0f;
const DEL_MOTOR: u32 = 1 << 31;

const BIEN: u32 = 0;
const PARAMETROS_MALOS: u32 = 1;
const SENSOR_APAGADO: u32 = 0x09;
/// Fallos que el motor da y no impiden seguir.
const PASABLES: [u32; 3] = [0x0a, 0x11, 0x12];

/// Sin avisos: cada orden de datos se pide y el motor contesta.
pub const POR_AVISO: u32 = 0;
/// El motor llena los búferes solo y cuenta en el timbre.
pub const POR_TIMBRE: u32 = 1;

pub const DATOS_CUADRO: u32 = 0;
pub const DATOS_HID: u32 = 3;
pub const DATOS_CARACTERISTICA: u32 = 4;
const DATOS_DESCRIPTOR: u32 = 5;
/// La cabecera de un búfer de datos o de vuelta.
const CABECERA: usize = 64;

const BUFERES: usize = 16;
const HID_AL_MOTOR: u8 = 16;
const PLAZO_MS: u64 = 2000;

struct Memoria {
    datos: Vec<Coherente>,
    vuelta: Vec<Coherente>,
    timbre: Coherente,
    cola: Coherente,
    hid: Coherente,
    descriptor: Coherente,
    largo_datos: usize,
    largo_hid: usize,
}

pub struct Sensor {
    pub mei: Mei,
    dma: Dma,
    memoria: Option<Memoria>,
    pub modo: u32,
    /// La revisión de la interfaz: la 1 no da descriptor ni mapas envueltos.
    pub revision: u8,
    pub fabricante: u16,
    pub producto: u16,
    /// Cuántos búferes se han leído.
    leidos: u32,
}

fn le32(b: &[u8], p: usize) -> u32 {
    b.get(p..p + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

fn poner32(b: &mut [u8], p: usize, v: u32) {
    if let Some(d) = b.get_mut(p..p + 4) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

/// La dirección en dos mitades.
fn poner_direccion(b: &mut [u8], baja: usize, alta: usize, bus: u64) {
    poner32(b, baja, bus as u32);
    poner32(b, alta, (bus >> 32) as u32);
}

impl Sensor {
    pub fn nuevo(aparato: &Aparato) -> Result<Sensor, Fallo> {
        let mei = Mei::nuevo(aparato)?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
        let dma = Dma::nuevo(aparato, 64)?;
        Ok(Sensor { mei, dma, memoria: None, modo: POR_AVISO, revision: 0, fabricante: 0, producto: 0, leidos: 0 })
    }

    pub fn ordenar(&mut self, orden: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut m = orden.to_le_bytes().to_vec();
        m.extend_from_slice(datos);
        self.mei.mandar(&m)
    }

    /// La respuesta a `orden` ya llegada, si la hay: (estado, contenido).
    pub fn llegada(&mut self, orden: u32) -> Option<(u32, Vec<u8>)> {
        let p = self.mei.llegados.iter().position(|m| le32(m, 0) == orden | DEL_MOTOR)?;
        let m = self.mei.llegados.remove(p)?;
        Some((le32(&m, 4), m.get(8..).unwrap_or(&[]).to_vec()))
    }

    fn esperar(&mut self, orden: u32) -> Result<(u32, Vec<u8>), Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            self.mei.bombear()?;
            if let Some(r) = self.llegada(orden) {
                return Ok(r);
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo(format!("IPTS no contestó a la orden {:#x}", orden)));
            }
            espera::pausa_ms(1);
        }
    }

    /// Manda, espera y exige que vaya bien.
    fn pedir(&mut self, orden: u32, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.ordenar(orden, datos)?;
        let (estado, r) = self.esperar(orden)?;
        if estado != BIEN && !PASABLES.contains(&estado) {
            return Err(Fallo::protocolo(format!("IPTS rechazó la orden {:#x} con estado {:#x}", orden, estado)));
        }
        Ok(r)
    }

    /// Conecta, reserva la memoria y deja el sensor entregando en `modo` (o por
    /// timbre si la interfaz es nueva).
    pub fn iniciar(&mut self, modo: u32, anotar: &mut dyn FnMut(String)) -> Result<(), Fallo> {
        self.mei.conectar(&UUID)?;
        self.pedir(AVISAR_LISTO, &[])?;
        let d = self.pedir(DATOS_DEL_APARATO, &[])?;
        if d.len() < 35 {
            return Err(Fallo::protocolo(format!("IPTS dio {} bytes de datos del aparato", d.len())));
        }
        self.fabricante = u16::from_le_bytes([d[0], d[1]]);
        self.producto = u16::from_le_bytes([d[2], d[3]]);
        let (largo_datos, largo_vuelta) = (le32(&d, 12) as usize, le32(&d, 16) as usize);
        self.revision = d[32].min(d[33]);
        self.modo = if self.revision > 1 { POR_TIMBRE } else { modo };
        anotar(format!(
            "IPTS {:04x}:{:04x}, interfaz {}, búferes de {} bytes",
            self.fabricante, self.producto, self.revision, largo_datos
        ));
        if !(CABECERA..=0x10_0000).contains(&largo_datos) || !(CABECERA..=0x10_0000).contains(&largo_vuelta) {
            return Err(Fallo::protocolo("IPTS pide búferes de un tamaño imposible"));
        }
        // La memoria se conserva entre reinicios si sigue sirviendo.
        if self.memoria.as_ref().is_none_or(|m| m.largo_datos < largo_datos) {
            let largo_hid = largo_vuelta.min(1024);
            let mut datos = Vec::new();
            let mut vuelta = Vec::new();
            for _ in 0..BUFERES {
                datos.push(self.dma.coherente(largo_datos)?);
                vuelta.push(self.dma.coherente(largo_vuelta)?);
            }
            self.memoria = Some(Memoria {
                datos,
                vuelta,
                timbre: self.dma.coherente(4)?,
                cola: self.dma.coherente(4)?,
                hid: self.dma.coherente(largo_hid)?,
                descriptor: self.dma.coherente(largo_datos + 8)?,
                largo_datos,
                largo_hid,
            });
        }
        let Some(m) = &self.memoria else { return Err(Fallo::protocolo("IPTS sin memoria")) };
        m.timbre.poner_cero(0, 4);
        let timbre = self.modo == POR_TIMBRE;
        let mut ventana = [0u8; 320];
        for i in 0..if timbre { BUFERES } else { 1 } {
            poner_direccion(&mut ventana, 4 * i, 64 + 4 * i, m.datos[i].bus());
            poner_direccion(&mut ventana, 144 + 4 * i, 208 + 4 * i, m.vuelta[i].bus());
        }
        if timbre {
            poner_direccion(&mut ventana, 128, 132, m.cola.bus());
            poner_direccion(&mut ventana, 136, 140, m.timbre.bus());
            ventana[285] = 16;
            ventana[286..288].copy_from_slice(&8192u16.to_le_bytes());
        }
        poner_direccion(&mut ventana, 272, 276, m.hid.bus());
        poner32(&mut ventana, 280, m.largo_hid as u32);
        let mut descriptor = [0u8; 24];
        poner_direccion(&mut descriptor, 0, 4, m.descriptor.bus());
        poner32(&mut descriptor, 8, 8);
        m.descriptor.poner_cero(0, CABECERA);
        self.leidos = 0;
        if self.revision > 1 {
            self.pedir(PEDIR_DESCRIPTOR, &descriptor)?;
        }
        let mut modo = [0u8; 16];
        poner32(&mut modo, 0, self.modo);
        self.pedir(PONER_MODO, &modo)?;
        self.pedir(PONER_MEMORIA, &ventana)?;
        self.ordenar(LISTO_PARA_DATOS, &[])
    }

    /// El descriptor HID que dio el aparato (revisión 2 en adelante).
    pub fn descriptor(&self) -> Result<Vec<u8>, Fallo> {
        let falta = || Fallo::protocolo("IPTS no dejó su descriptor HID");
        let m = self.memoria.as_ref().ok_or_else(falta)?;
        recoger();
        if m.descriptor.leer32(0) != DATOS_DESCRIPTOR {
            return Err(falta());
        }
        // Ocho bytes propios delante del descriptor.
        let largo = (m.descriptor.leer32(4) as usize).checked_sub(8).filter(|&n| n <= m.largo_datos - CABECERA);
        let mut d = alloc::vec![0u8; largo.ok_or_else(falta)?];
        m.descriptor.copiar_de(CABECERA + 8, &mut d);
        Ok(d)
    }

    /// Copia el búfer `i` como (clase, contenido) y lo devuelve al motor.
    fn leer_bufer(&mut self, i: usize) -> Result<(u32, Vec<u8>), Fallo> {
        let Some(m) = &self.memoria else { return Err(Fallo::protocolo("IPTS sin memoria")) };
        let (Some(b), Some(v)) = (m.datos.get(i), m.vuelta.get(i)) else {
            return Err(Fallo::protocolo(format!("el búfer {} no existe", i)));
        };
        recoger();
        let (clase, largo, total, protocolo, transaccion) =
            (b.leer32(0), b.leer32(4) as usize, b.leer32(8), b.leer32(12), b.leer32(32));
        let mut datos = alloc::vec![0u8; largo.min(m.largo_datos - CABECERA)];
        b.copiar_de(CABECERA, &mut datos);
        v.poner_cero(0, CABECERA);
        // Solo la interfaz vieja quiere la vuelta rellena; la nueva la rechaza
        // rellena y con ceros devuelve igual el búfer.
        if self.revision == 1 {
            v.escribir(8, total);
            v.escribir(12, protocolo);
        }
        let mut orden = [0u8; 16];
        orden[0] = i as u8;
        poner32(&mut orden, 4, transaccion);
        self.ordenar(DEVOLVER, &orden)?;
        let (estado, _) = self.esperar(DEVOLVER)?;
        if estado != BIEN && !(self.revision > 1 && estado == PARAMETROS_MALOS) {
            return Err(Fallo::protocolo(format!("IPTS no aceptó de vuelta un búfer: {:#x}", estado)));
        }
        Ok((clase, datos))
    }

    /// Lo llegado desde la última vez.
    pub fn recibir(&mut self) -> Result<Vec<(u32, Vec<u8>)>, Fallo> {
        self.mei.bombear()?;
        let mut llegado = Vec::new();
        if self.modo == POR_TIMBRE {
            let Some(siguiente) = self.memoria.as_ref().map(|m| m.timbre.leer32(0)) else { return Ok(llegado) };
            for _ in 0..BUFERES * 2 {
                if self.leidos == siguiente {
                    break;
                }
                llegado.push(self.leer_bufer(self.leidos as usize % BUFERES)?);
                self.leidos = self.leidos.wrapping_add(1);
            }
        } else {
            while let Some((estado, r)) = self.llegada(LISTO_PARA_DATOS) {
                if estado == BIEN {
                    // El largo y en qué búfer.
                    llegado.push(self.leer_bufer(r.get(4).map_or(0, |&i| usize::from(i)))?);
                } else if estado == SENSOR_APAGADO {
                    break;
                }
                self.ordenar(LISTO_PARA_DATOS, &[])?;
            }
        }
        Ok(llegado)
    }

    /// Manda un informe HID (característica o salida) por el búfer de vuelta
    /// propio; `clase`: 1 poner, 2 pedir, 3 salida.
    pub fn al_aparato(&mut self, clase: u32, datos: &[u8]) -> Result<(), Fallo> {
        let Some(m) = &self.memoria else { return Err(Fallo::protocolo("IPTS sin memoria")) };
        if CABECERA + datos.len() > m.largo_hid {
            return Err(Fallo::protocolo("un informe de salida demasiado largo"));
        }
        m.hid.poner_cero(0, m.largo_hid);
        m.hid.escribir(4, datos.len() as u32);
        m.hid.escribir(8, u32::from(HID_AL_MOTOR));
        m.hid.escribir(16, clase);
        m.hid.copiar_a(CABECERA, datos);
        let mut orden = [0u8; 16];
        orden[0] = HID_AL_MOTOR;
        self.pedir(DEVOLVER, &orden)?;
        Ok(())
    }

    /// Para la entrega, dando tiempo a que se vacíe.
    pub fn parar(&mut self) -> Result<(), Fallo> {
        self.ordenar(AQUIETAR, &[0; 12])?;
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            // Para aquietarse quiere que se recoja lo pendiente.
            if self.modo == POR_TIMBRE {
                self.recibir()?;
            } else {
                self.mei.bombear()?;
            }
            if self.llegada(AQUIETAR).is_some() {
                let _ = self.llegada(LISTO_PARA_DATOS);
                return Ok(());
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo("IPTS no se aquietó"));
            }
            espera::pausa_ms(1);
        }
    }
}
