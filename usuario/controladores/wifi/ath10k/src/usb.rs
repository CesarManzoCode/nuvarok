//! QCA9377 por USB: el BMI y la memoria del chip van por pedidos de control del
//! fabricante; HTC, por puntos bulk (control y WMI en uno, el HTT en otro).

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::fallo::Causa;
use controlador::{Avisos, Fallo, espera};
use qualcomm_wifi::bmi::CanalBmi;
use qualcomm_wifi::le::Armado;

use crate::bus::{Cola, Mensajes};

pub const AVISO_RETIRO: u32 = 2;
const AVISO_ESCRITA: u32 = 3;
const AVISO_LEIDA: u32 = 8;

const PEDIDO_BMI_ENVIAR: u8 = 1;
const PEDIDO_BMI_RECIBIR: u8 = 2;
const PEDIDO_DIAG: u8 = 3;
const PEDIDO_DIAG_RESPUESTA: u8 = 4;
const DIAG_LEER: u32 = 0;

const SALIDA_CONTROL: u8 = 0x01;
const SALIDA_DATOS: u8 = 0x02;
const ENTRADA_CONTROL: u8 = 0x81;
const ENTRADA_DATOS: u8 = 0x82;

const LARGO_RX: usize = 4096;
/// Lecturas en vuelo: 2 de control y 6 de datos.
const LECTURAS: usize = 8;
const LECTURAS_CONTROL: usize = 2;
const MAX_ESCRITURAS: usize = 32;

pub struct Usb {
    usb: Box<dyn AparatoUsb>,
    avisos: Avisos,
    lecturas: [Option<u64>; LECTURAS],
    escrituras: Vec<(u64, u8)>,
    usado: bool,
}

fn punto_de(hueco: usize) -> u8 {
    if hueco < LECTURAS_CONTROL { ENTRADA_CONTROL } else { ENTRADA_DATOS }
}

fn pedido(n: u8) -> Pedido {
    Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: n, valor: 0, indice: 0 }
}

impl Usb {
    pub fn nuevo(mut usb: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaz = usb.interfaces().into_iter().next().ok_or_else(|| Fallo::protocolo("el aparato USB no tiene interfaces"))?;
        for p in [SALIDA_CONTROL, SALIDA_DATOS, ENTRADA_CONTROL, ENTRADA_DATOS] {
            if !interfaz.puntos.iter().any(|q| q.direccion == p && q.tipo == TipoPunto::Bulk) {
                return Err(Fallo::protocolo(format!("falta el punto bulk {:#04x}", p)));
            }
        }
        usb.alternar(interfaz.numero, 0)?;
        usb.avisar_retiro(&avisos, AVISO_RETIRO)?;
        Ok(Usb { usb, avisos, lecturas: [None; LECTURAS], escrituras: Vec::new(), usado: false })
    }

    fn encolar_lectura(&mut self, hueco: usize) -> Result<(), Fallo> {
        let id = self.usb.encolar(punto_de(hueco), Transferencia::Leer(LARGO_RX), &self.avisos, AVISO_LEIDA + hueco as u32)?;
        if let Some(l) = self.lecturas.get_mut(hueco) {
            *l = Some(id);
        }
        Ok(())
    }

    /// Recoge las escrituras que terminaron.
    fn segar(&mut self) -> Result<(), Fallo> {
        let mut i = 0;
        while let Some(&(id, punto)) = self.escrituras.get(i) {
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => {
                    i += 1;
                    continue;
                }
                Err(f) if f.causa == Causa::Ausente => return Err(f),
                Err(f) if f.causa != Causa::Suspendido => self.usb.despejar(punto)?,
                _ => {}
            }
            self.escrituras.swap_remove(i);
        }
        Ok(())
    }
}

impl CanalBmi for Usb {
    fn intercambiar(&mut self, datos: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
        if !datos.is_empty() {
            self.usb.control_salida(pedido(PEDIDO_BMI_ENVIAR), datos, 1000)?;
        }
        if respuesta.is_empty() {
            return Ok(0);
        }
        self.usb.control_entrada(pedido(PEDIDO_BMI_RECIBIR), respuesta, 2000)
    }
}

impl Mensajes for Usb {
    fn nombre(&self) -> &'static str {
        "USB"
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        // Recién enchufado está en su ROM; después hay que reiniciar el puerto.
        if self.usado {
            self.usb.reiniciar().map_err(|e| e.en("al reiniciar el puerto USB"))?;
        }
        self.usado = true;
        Ok(())
    }

    fn arrancado(&mut self) -> Result<(), Fallo> {
        for i in 0..LECTURAS {
            self.encolar_lectura(i)?;
        }
        Ok(())
    }

    fn enviar(&mut self, cola: Cola, mensaje: &[u8]) -> Result<(), Fallo> {
        let punto = match cola {
            Cola::Htt => SALIDA_DATOS,
            Cola::Control | Cola::Wmi => SALIDA_CONTROL,
        };
        // Con paquete vacío al final si el largo es múltiplo del paquete.
        let id = self.usb.encolar(punto, Transferencia::Escribir(mensaje.to_vec(), true), &self.avisos, AVISO_ESCRITA)?;
        self.escrituras.push((id, punto));
        Ok(())
    }

    fn lugar(&mut self) -> usize {
        // Un fallo aquí lo vuelve a ver `recibir`.
        let _ = self.segar();
        MAX_ESCRITURAS.saturating_sub(self.escrituras.len())
    }

    fn recibir(&mut self) -> Result<Vec<Vec<u8>>, Fallo> {
        self.segar()?;
        let mut mensajes = Vec::new();
        for hueco in 0..LECTURAS {
            let Some(Some(id)) = self.lecturas.get(hueco).copied() else { continue };
            let terminada = self.usb.recoger(id);
            if matches!(&terminada, Err(f) if f.causa == Causa::Lleno) {
                continue;
            }
            if let Some(l) = self.lecturas.get_mut(hueco) {
                *l = None;
            }
            match terminada {
                Ok(t) => {
                    let mut d = t.datos;
                    d.truncate(t.largo);
                    if !d.is_empty() {
                        mensajes.push(d);
                    }
                }
                Err(f) if f.causa == Causa::Ausente || f.causa == Causa::Suspendido => return Err(f),
                Err(_) => self.usb.despejar(punto_de(hueco))?,
            }
            self.encolar_lectura(hueco)?;
        }
        Ok(mensajes)
    }

    fn leer_diag(&mut self, direccion: u32) -> Result<u32, Fallo> {
        let mut m = Armado::nuevo();
        m.u32(DIAG_LEER).u32(direccion);
        self.usb.control_salida(pedido(PEDIDO_DIAG), &m.0, 1000)?;
        let mut r = [0u8; 4];
        let n = self.usb.control_entrada(pedido(PEDIDO_DIAG_RESPUESTA), &mut r, 2000)?;
        if n != 4 {
            return Err(Fallo::protocolo(format!("el chip contestó {} bytes al leer {:#010x}", n, direccion)));
        }
        Ok(u32::from_le_bytes(r))
    }

    fn detener(&mut self) {
        for punto in [ENTRADA_CONTROL, ENTRADA_DATOS, SALIDA_CONTROL, SALIDA_DATOS] {
            let _ = self.usb.cancelar(punto);
        }
        // Las canceladas también hay que recogerlas.
        let pendientes: Vec<u64> = self.lecturas.iter().flatten().copied().chain(self.escrituras.iter().map(|e| e.0)).collect();
        for id in pendientes {
            espera::hasta(100_000, || !matches!(self.usb.recoger(id), Err(f) if f.causa == Causa::Lleno));
        }
        self.lecturas = [None; LECTURAS];
        self.escrituras.clear();
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }
}
