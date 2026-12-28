//! El chip por USB: registros con el pedido de fabricante de Realtek, envíos
//! bulk encolados por punto de salida y lecturas bulk siempre puestas.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::Avisos;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::fallo::{Causa, Fallo};

/// `bRequest` de Realtek para sus registros.
const PEDIDO_REGISTRO: u8 = 0x05;
const PLAZO_CONTROL_MS: u32 = 500;
/// Registro donde hay que repetir un byte tras tocar la zona siempre encendida.
const SECCION_ENCENDIDA: u16 = 0x04e0;
/// Lecturas puestas a la vez y bytes de cada una (lo más que agrega el chip).
const LECTURAS: usize = 8;
const BYTES_LECTURA: usize = 32 * 1024;
/// Envíos en vuelo como mucho por punto de salida.
const EN_VUELO: usize = 32;

pub struct Usb {
    pub aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    aviso_rx: u32,
    aviso_tx: u32,
    /// Puntos bulk de salida, en el orden en que los lista el aparato.
    pub salidas: Vec<u8>,
    entrada: u8,
    lecturas: Vec<u64>,
    /// (transferencia, punto).
    envios: Vec<(u64, u8)>,
    /// Repetir en `0x4e0` (8822B, 8822C y 8821C).
    pub repetir_seccion: bool,
    pub errores_rx: u64,
    pub errores_tx: u64,
}

impl Usb {
    pub fn nuevo(aparato: Box<dyn AparatoUsb>, avisos: Avisos, aviso_rx: u32, aviso_tx: u32) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let interfaz = interfaces.first().ok_or_else(|| Fallo::protocolo("el aparato USB no tiene interfaces"))?;
        let salidas: Vec<u8> =
            interfaz.puntos.iter().filter(|p| p.tipo == TipoPunto::Bulk && !p.es_entrada()).map(|p| p.direccion).collect();
        let entrada = interfaz
            .puntos
            .iter()
            .find(|p| p.tipo == TipoPunto::Bulk && p.es_entrada())
            .map(|p| p.direccion)
            .ok_or_else(|| Fallo::protocolo("el aparato USB no tiene un punto bulk de entrada"))?;
        if salidas.is_empty() || salidas.len() > 7 {
            return Err(Fallo::protocolo(alloc::format!("{} puntos bulk de salida; se esperaban de 1 a 7", salidas.len())));
        }
        Ok(Usb {
            aparato,
            avisos,
            aviso_rx,
            aviso_tx,
            salidas,
            entrada,
            lecturas: Vec::new(),
            envios: Vec::new(),
            repetir_seccion: false,
            errores_rx: 0,
            errores_tx: 0,
        })
    }

    fn repetir(&self, dir: u32, valor: u32) -> Result<(), Fallo> {
        if !self.repetir_seccion || !(dir <= 0xff || (0x1000..=0x10ff).contains(&dir)) {
            return Ok(());
        }
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: PEDIDO_REGISTRO, valor: SECCION_ENCENDIDA, indice: 0 };
        self.aparato.control_salida(pedido, &[valor as u8], PLAZO_CONTROL_MS)
    }

    fn pedido(dir: u32) -> Pedido {
        Pedido {
            tipo: tipo::FABRICANTE | tipo::APARATO,
            pedido: PEDIDO_REGISTRO,
            valor: dir as u16,
            indice: (dir >> 16) as u16,
        }
    }

    pub fn leer(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let mut b = [0u8; 4];
        let n = ancho.min(4);
        let leido = self.aparato.control_entrada(Usb::pedido(dir), &mut b[..n], PLAZO_CONTROL_MS)?;
        if leido != n {
            return Err(Fallo::protocolo(alloc::format!("contestó {} bytes de {}", leido, n)));
        }
        let v = u32::from_le_bytes(b);
        self.repetir(dir, v)?;
        Ok(v)
    }

    pub fn escribir(&self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        let b = valor.to_le_bytes();
        self.aparato.control_salida(Usb::pedido(dir), &b[..ancho.min(4)], PLAZO_CONTROL_MS)?;
        self.repetir(dir, valor)
    }

    /// Pone las lecturas que falten. Se llama al encender y tras cada recogida.
    pub fn alimentar(&mut self) -> Result<(), Fallo> {
        while self.lecturas.len() < LECTURAS {
            let id = self.aparato.encolar(self.entrada, Transferencia::Leer(BYTES_LECTURA), &self.avisos, self.aviso_rx)?;
            self.lecturas.push(id);
        }
        Ok(())
    }

    /// Encola un envío por el punto `n` (0 el primero).
    pub fn enviar(&mut self, n: usize, datos: Vec<u8>) -> Result<(), Fallo> {
        let punto = *self
            .salidas
            .get(n)
            .or(self.salidas.last())
            .ok_or_else(|| Fallo::protocolo("sin puntos de salida"))?;
        if self.envios.iter().filter(|(_, p)| *p == punto).count() >= EN_VUELO {
            return Err(Fallo::nuevo(Causa::Lleno, "la cola USB de envío está llena"));
        }
        let id = self.aparato.encolar(punto, Transferencia::Escribir(datos, true), &self.avisos, self.aviso_tx)?;
        self.envios.push((id, punto));
        Ok(())
    }

    /// Recoge la transferencia `id` del aviso `numero`: si es una lectura,
    /// entrega lo leído; si es un envío, contesta `true`.
    pub fn atender(&mut self, numero: u32, id: u64, entregar: &mut dyn FnMut(&[u8])) -> bool {
        if numero == self.aviso_tx {
            let Some(i) = self.envios.iter().position(|(e, _)| *e == id) else { return false };
            self.envios.swap_remove(i);
            match self.aparato.recoger(id) {
                Ok(_) => {}
                Err(_) => self.errores_tx = self.errores_tx.saturating_add(1),
            }
            return true;
        }
        if numero == self.aviso_rx {
            let Some(i) = self.lecturas.iter().position(|e| *e == id) else { return false };
            self.lecturas.swap_remove(i);
            match self.aparato.recoger(id) {
                Ok(t) => entregar(t.datos.get(..t.largo).unwrap_or(&t.datos)),
                Err(_) => self.errores_rx = self.errores_rx.saturating_add(1),
            }
            if !self.aparato.ausente() && self.alimentar().is_err() {
                self.errores_rx = self.errores_rx.saturating_add(1);
            }
        }
        false
    }

    /// Recoge las lecturas ya terminadas sin esperar sus avisos, para quien
    /// espera una contestación dentro de su propia llamada; cuando esos avisos
    /// lleguen no encontrarán nada.
    pub fn recoger_lecturas(&mut self, entregar: &mut dyn FnMut(&[u8])) {
        let mut i = 0;
        while let Some(&id) = self.lecturas.get(i) {
            match self.aparato.recoger(id) {
                Err(ref f) if f.causa == Causa::Lleno => {
                    i += 1;
                    continue;
                }
                Ok(t) => entregar(t.datos.get(..t.largo).unwrap_or(&t.datos)),
                Err(_) => self.errores_rx = self.errores_rx.saturating_add(1),
            }
            self.lecturas.remove(i);
        }
        if !self.aparato.ausente() && self.alimentar().is_err() {
            self.errores_rx = self.errores_rx.saturating_add(1);
        }
    }

    /// Recoge los envíos ya terminados sin esperar sus avisos.
    pub fn recoger_envios(&mut self) {
        let Usb { aparato, envios, errores_tx, .. } = self;
        envios.retain(|&(id, _)| match aparato.recoger(id) {
            Err(ref f) if f.causa == Causa::Lleno => true,
            Ok(_) => false,
            Err(_) => {
                *errores_tx = errores_tx.saturating_add(1);
                false
            }
        });
    }

    /// Envíos sin terminar.
    pub fn pendientes(&self) -> usize {
        self.envios.len()
    }

    /// Cancela todo lo encolado y lo recoge, para soltar o suspender.
    pub fn parar(&mut self) {
        let _ = self.aparato.cancelar(self.entrada);
        for p in &self.salidas {
            let _ = self.aparato.cancelar(*p);
        }
        for id in self.lecturas.drain(..).chain(self.envios.drain(..).map(|(id, _)| id)) {
            let listo = controlador::espera::hasta(100_000, || {
                !matches!(self.aparato.recoger(id), Err(ref f) if f.causa == Causa::Lleno)
            });
            if !listo {
                self.errores_rx = self.errores_rx.saturating_add(1);
            }
        }
    }
}
