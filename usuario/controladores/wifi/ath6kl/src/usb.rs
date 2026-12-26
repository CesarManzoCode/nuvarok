//! USB: el BMI va por pedidos de control del fabricante y HTC por puntos bulk,
//! uno de control y tres de datos hacia el aparato y dos hacia el equipo.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use qualcomm_wifi::le::Armado;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::fallo::Causa;
use controlador::{Avisos, Fallo};
use qualcomm_wifi::bmi::CanalBmi;
use qualcomm_wifi::htc;

use crate::chip::{AVISO_RETIRO, AVISO_USB_BASE, Transporte};

const PEDIDO_BMI_ENVIAR: u8 = 1;
const PEDIDO_DIAG: u8 = 3;
const DIAG_ESCRIBIR: u32 = 1;
const PEDIDO_BMI_RECIBIR: u8 = 2;

const SALIDA_CONTROL: u8 = 0x01;
const SALIDA_DATOS_BAJA: u8 = 0x02;
const SALIDA_DATOS_MEDIA: u8 = 0x03;
const ENTRADA_CONTROL: u8 = 0x81;
const ENTRADA_DATOS: u8 = 0x82;

const LARGO_RX: usize = 4096;
/// Lecturas en vuelo por punto.
const EN_VUELO: usize = 4;

pub struct Usb {
    usb: Box<dyn AparatoUsb>,
    avisos: Avisos,
    /// El punto de cada lectura encolada, por aviso.
    encoladas: [Option<(u64, u8)>; EN_VUELO * 2],
}

impl Usb {
    pub fn nuevo(mut usb: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaz = usb
            .interfaces()
            .into_iter()
            .next()
            .ok_or_else(|| Fallo::protocolo("el AR600x no tiene interfaces"))?;
        for p in [SALIDA_CONTROL, ENTRADA_CONTROL, ENTRADA_DATOS] {
            if !interfaz.puntos.iter().any(|q| q.direccion == p && q.tipo == TipoPunto::Bulk) {
                return Err(Fallo::protocolo(format!("falta el punto bulk {:#04x} del AR600x", p)));
            }
        }
        usb.alternar(interfaz.numero, 0)?;
        usb.avisar_retiro(&avisos, AVISO_RETIRO)?;
        Ok(Usb { usb, avisos, encoladas: [None; EN_VUELO * 2] })
    }

    fn encolar(&mut self, hueco: usize, punto: u8) -> Result<(), Fallo> {
        let id = self.usb.encolar(punto, Transferencia::Leer(LARGO_RX), &self.avisos, AVISO_USB_BASE + hueco as u32)?;
        self.encoladas[hueco] = Some((id, punto));
        Ok(())
    }
}

impl CanalBmi for Usb {
    fn intercambiar(&mut self, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
        let p = |n| Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: n, valor: 0, indice: 0 };
        self.usb.control_salida(p(PEDIDO_BMI_ENVIAR), pedido, 1000)?;
        if respuesta.is_empty() {
            return Ok(0);
        }
        self.usb.control_entrada(p(PEDIDO_BMI_RECIBIR), respuesta, 2000)
    }
}

impl Transporte for Usb {
    fn bus(&self) -> &'static str {
        "USB"
    }

    fn preparar_htc(&mut self) -> Result<(), Fallo> {
        for i in 0..EN_VUELO * 2 {
            let punto = if i < EN_VUELO { ENTRADA_CONTROL } else { ENTRADA_DATOS };
            self.encolar(i, punto)?;
        }
        Ok(())
    }

    fn enviar(&mut self, servicio: u16, mensaje: &[u8]) -> Result<(), Fallo> {
        let tiene = |d: u8| {
            self.usb.interfaces().first().is_some_and(|i| i.puntos.iter().any(|p| p.direccion == d))
        };
        let punto = match servicio {
            htc::SERVICIO_WMI_DATOS_BE | htc::SERVICIO_WMI_DATOS_BK => SALIDA_DATOS_BAJA,
            htc::SERVICIO_WMI_DATOS_VI | htc::SERVICIO_WMI_DATOS_VO if tiene(SALIDA_DATOS_MEDIA) => SALIDA_DATOS_MEDIA,
            htc::SERVICIO_WMI_DATOS_VI | htc::SERVICIO_WMI_DATOS_VO => SALIDA_DATOS_BAJA,
            _ => SALIDA_CONTROL,
        };
        self.usb.escribir(punto, mensaje, 2000)
    }

    fn recibir(&mut self, numero: u32, id: u64) -> Result<Vec<Vec<u8>>, Fallo> {
        let hueco = numero.wrapping_sub(AVISO_USB_BASE) as usize;
        let Some(&Some((esperado, punto))) = self.encoladas.get(hueco) else { return Ok(Vec::new()) };
        if esperado != id {
            return Ok(Vec::new());
        }
        let terminada = self.usb.recoger(id);
        if matches!(&terminada, Err(f) if f.causa == Causa::Lleno) {
            return Ok(Vec::new());
        }
        self.encoladas[hueco] = None;
        let mensajes = match terminada {
            Ok(t) => {
                let mut d = t.datos;
                d.truncate(t.largo);
                if d.is_empty() { Vec::new() } else { alloc::vec![d] }
            }
            Err(f) if f.causa == Causa::Ausente || f.causa == Causa::Suspendido => return Err(f),
            Err(_) => {
                self.usb.despejar(punto)?;
                Vec::new()
            }
        };
        self.encolar(hueco, punto)?;
        Ok(mensajes)
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Vec<Vec<u8>>, Fallo> {
        // Durante el arranque las contestaciones se recogen preguntando por cada
        // lectura encolada; la primera que terminó gana.
        let mut mensajes = Vec::new();
        controlador::espera::hasta(u64::from(plazo_ms) * 1000, || {
            for hueco in 0..EN_VUELO * 2 {
                let Some((id, _)) = self.encoladas[hueco] else { continue };
                match self.recibir(AVISO_USB_BASE + hueco as u32, id) {
                    Ok(m) => mensajes.extend(m),
                    Err(_) => continue,
                }
            }
            !mensajes.is_empty()
        });
        if mensajes.is_empty() {
            return Err(Fallo::plazo("un mensaje del AR600x por USB"));
        }
        Ok(mensajes)
    }

    fn escribir_diag(&mut self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        let mut m = Armado::nuevo();
        m.u32(DIAG_ESCRIBIR).u32(direccion).u32(valor).u32(0);
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: PEDIDO_DIAG, valor: 0, indice: 0 };
        self.usb.control_salida(pedido, &m.0, 1000)
    }

    fn detener(&mut self) {
        for punto in [ENTRADA_CONTROL, ENTRADA_DATOS] {
            let _ = self.usb.cancelar(punto);
        }
        self.encoladas = [None; EN_VUELO * 2];
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }
}
