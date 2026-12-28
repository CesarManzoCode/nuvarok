//! El USB del AR9170: la subida del firmware, las órdenes y sus respuestas, los
//! avisos del chip y las tuberías de tramas (I-096).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::buses::usb::{AparatoUsb, Pedido, Transferencia, tipo};
use controlador::{Avisos, Causa, Con, Fallo, espera};

use crate::firmware::{Ficha, puede};

const PUNTO_TX: u8 = 0x01;
const PUNTO_RX: u8 = 0x82;
const PUNTO_AVISOS: u8 = 0x83;
const PUNTO_ORDENES: u8 = 0x04;

pub const AVISO_RX: u32 = 1;
pub const AVISO_CHIP: u32 = 2;
pub const AVISO_TX: u32 = 3;

const CARGA: u8 = 0x30;
const CARGA_LISTA: u8 = 0x31;
const MARCA_SALIDA: u16 = 0x697e;
const MARCA_ENTRADA: u16 = 0x4e00;
const LARGO_AVISOS: usize = 64;
const EN_VUELO_RX: usize = 8;
const EN_VUELO_AVISOS: usize = 2;
const PLAZO_USB_MS: u32 = 1000;
const PLAZO_ORDEN_MS: u64 = 1000;
/// Lo que cabe en una orden después de su cabecera.
pub const CARGA_MAXIMA: usize = 60;

pub mod orden {
    pub const LEER: u8 = 0x00;
    pub const ESCRIBIR: u8 = 0x01;
    pub const ECO: u8 = 0x02;
    pub const REINICIAR_MAC: u8 = 0x03;
    pub const REARRANCAR: u8 = 0x04 | ASINCRONA;
    pub const BALIZA: u8 = 0x05 | ASINCRONA;
    pub const TSF: u8 = 0x06;
    pub const FILTRO: u8 = 0x07;
    pub const CUENTAS: u8 = 0x09;
    pub const AHORRO: u8 = 0x24 | ASINCRONA;
    pub const PONER_CLAVE: u8 = 0x10;
    pub const QUITAR_CLAVE: u8 = 0x11;
    pub const INICIAR_RADIO: u8 = 0x21;
    pub const EMPEZAR_FRECUENCIA: u8 = 0x23;
    /// Sin respuesta.
    pub const ASINCRONA: u8 = 0x40;
}

/// Lo que el chip manda por su cuenta.
pub mod suceso {
    pub const PRETBTT: u8 = 0xc0;
    pub const ENVIOS: u8 = 0xc1;
    pub const PERRO: u8 = 0xc6;
    pub const TEXTO: u8 = 0xca;
    pub const RADAR: u8 = 0xcd;
    pub const ARRANCADO: u8 = 0xcf;
}

/// Un aviso: su código, el byte extra de la cabecera y sus datos.
pub struct Suceso {
    pub codigo: u8,
    pub extra: u8,
    pub datos: Vec<u8>,
}

pub struct Transporte {
    pub usb: Box<dyn AparatoUsb>,
    avisos: Avisos,
    flujo_bajada: bool,
    flujo_subida: bool,
    largo_rx: usize,
    rx: VecDeque<u64>,
    chip: VecDeque<u64>,
    tx: VecDeque<u64>,
    /// Lo que quedó de un flujo cortado.
    resto: Vec<u8>,
    pub sucesos: VecDeque<Suceso>,
    /// Las tramas recibidas, con su estado, sin abrir.
    pub tramas: VecDeque<Vec<u8>>,
    respuesta: Option<(u8, Vec<u8>)>,
    esperada: Option<u8>,
    pub ausente: bool,
    pub errores_usb: u64,
}

impl Transporte {
    pub fn nuevo(usb: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Transporte, Fallo> {
        let interfaz = usb.interfaces().into_iter().next().ok_or_else(|| Fallo::protocolo("el aparato no tiene interfaz"))?;
        for p in [PUNTO_TX, PUNTO_RX, PUNTO_AVISOS, PUNTO_ORDENES] {
            if !interfaz.puntos.iter().any(|x| x.direccion == p) {
                return Err(Fallo::protocolo(format!("el aparato no tiene el punto {:#04x} que usa carl9170", p)));
            }
        }
        Ok(Transporte {
            usb,
            avisos,
            flujo_bajada: false,
            flujo_subida: false,
            largo_rx: 8192,
            rx: VecDeque::new(),
            chip: VecDeque::new(),
            tx: VecDeque::new(),
            resto: Vec::new(),
            sucesos: VecDeque::new(),
            tramas: VecDeque::new(),
            respuesta: None,
            esperada: None,
            ausente: false,
            errores_usb: 0,
        })
    }

    fn marcar(&mut self, f: &Fallo) {
        if f.causa == Causa::Ausente {
            self.ausente = true;
        }
    }

    /// Deja en vuelo las lecturas que falten.
    pub fn llenar(&mut self) -> Result<(), Fallo> {
        while self.chip.len() < EN_VUELO_AVISOS {
            let id = self.usb.encolar(PUNTO_AVISOS, Transferencia::Leer(LARGO_AVISOS), &self.avisos, AVISO_CHIP)?;
            self.chip.push_back(id);
        }
        while self.rx.len() < EN_VUELO_RX {
            let id = self.usb.encolar(PUNTO_RX, Transferencia::Leer(self.largo_rx), &self.avisos, AVISO_RX)?;
            self.rx.push_back(id);
        }
        Ok(())
    }

    /// Sube el firmware, espera que arranque y comprueba que conteste.
    pub fn subir(&mut self, firmware: &[u8], ficha: &Ficha) -> Result<(), Fallo> {
        self.parar();
        self.flujo_bajada = ficha.capacidades & puede::FLUJO_BAJADA != 0;
        self.flujo_subida = ficha.capacidades & puede::FLUJO_SUBIDA != 0;
        self.largo_rx = ficha.largo_rx;
        self.sucesos.clear();
        self.tramas.clear();
        self.llenar()?;
        let mut direccion = ficha.direccion;
        for trozo in firmware.get(ficha.salto..).unwrap_or(&[]).chunks(4096) {
            let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: CARGA, valor: (direccion >> 8) as u16, indice: 0 };
            self.usb.control_salida(p, trozo, PLAZO_USB_MS).con("subir el firmware")?;
            direccion = direccion.saturating_add(trozo.len() as u32);
        }
        let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: CARGA_LISTA, valor: 0, indice: 0 };
        self.usb.control_salida(p, &[], PLAZO_USB_MS).con("arrancar el firmware")?;
        let desde = Instante::ahora();
        while !self.sucesos.iter().any(|s| s.codigo == suceso::ARRANCADO) {
            self.atender_rx();
            self.atender_chip();
            if self.ausente {
                return Err(Fallo::ausente("el adaptador"));
            }
            if desde.transcurrido().como_ms() > PLAZO_ORDEN_MS {
                return Err(Fallo::plazo("el arranque del firmware"));
            }
            espera::pausa_us(100);
        }
        self.sucesos.clear();
        let marca = 0x4a11_0123u32.to_le_bytes();
        if self.ordenar(orden::ECO, &marca, 4)? != marca {
            return Err(Fallo::protocolo("el firmware no devolvió el eco"));
        }
        Ok(())
    }

    /// Manda una orden y, si no es asíncrona, espera su respuesta de `salida`
    /// bytes.
    pub fn ordenar(&mut self, codigo: u8, datos: &[u8], salida: usize) -> Result<Vec<u8>, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("el adaptador"));
        }
        if datos.len() > CARGA_MAXIMA {
            return Err(Fallo::nuevo(Causa::Argumento, "la orden es demasiado larga"));
        }
        let mut m = Vec::with_capacity(4 + datos.len());
        m.extend_from_slice(&[datos.len() as u8, codigo, 0, 0]);
        m.extend_from_slice(datos);
        let espera_respuesta = codigo & orden::ASINCRONA == 0;
        self.esperada = espera_respuesta.then_some(codigo);
        self.respuesta = None;
        if let Err(f) = self.usb.escribir(PUNTO_ORDENES, &m, PLAZO_USB_MS) {
            self.marcar(&f);
            return Err(f).con("mandar una orden al firmware");
        }
        if !espera_respuesta {
            return Ok(Vec::new());
        }
        let desde = Instante::ahora();
        loop {
            self.atender_rx();
            self.atender_chip();
            if let Some((_, d)) = self.respuesta.take() {
                self.esperada = None;
                return if d.len() == salida {
                    Ok(d)
                } else {
                    Err(Fallo::protocolo(format!("la orden {:#04x} devolvió {} bytes y son {}", codigo, d.len(), salida)))
                };
            }
            if self.ausente {
                return Err(Fallo::ausente("el adaptador"));
            }
            if desde.transcurrido().como_ms() > PLAZO_ORDEN_MS {
                self.esperada = None;
                return Err(Fallo::plazo(&format!("la orden {:#04x} del firmware", codigo)));
            }
            espera::pausa_us(50);
        }
    }

    /// Escribe varios registros, en las órdenes que hagan falta.
    pub fn escribir(&mut self, pares: &[(u32, u32)]) -> Result<(), Fallo> {
        for grupo in pares.chunks(CARGA_MAXIMA / 8) {
            let mut d = Vec::with_capacity(8 * grupo.len());
            for (r, v) in grupo {
                d.extend_from_slice(&r.to_le_bytes());
                d.extend_from_slice(&v.to_le_bytes());
            }
            self.ordenar(orden::ESCRIBIR, &d, 0)?;
        }
        Ok(())
    }

    pub fn leer(&mut self, registros: &[u32]) -> Result<Vec<u32>, Fallo> {
        let mut valores = Vec::with_capacity(registros.len());
        for grupo in registros.chunks(CARGA_MAXIMA / 4) {
            let mut d = Vec::with_capacity(4 * grupo.len());
            for r in grupo {
                d.extend_from_slice(&r.to_le_bytes());
            }
            let v = self.ordenar(orden::LEER, &d, 4 * grupo.len())?;
            valores.extend(v.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])));
        }
        Ok(valores)
    }

    /// Las respuestas y avisos de un paquete: uno detrás de otro.
    fn repartir_ordenes(&mut self, mut d: &[u8]) {
        while let Some(&[largo, codigo, _, extra]) = d.get(..4) {
            let Some(datos) = d.get(4..4 + usize::from(largo)) else {
                self.errores_usb = self.errores_usb.wrapping_add(1);
                return;
            };
            if codigo & 0xc0 != 0xc0 {
                if self.esperada == Some(codigo) {
                    self.respuesta = Some((codigo, datos.to_vec()));
                }
            } else if self.sucesos.len() < 512 {
                self.sucesos.push_back(Suceso { codigo, extra, datos: datos.to_vec() });
            }
            d = d.get(4 + usize::from(largo)..).unwrap_or(&[]);
        }
    }

    /// Un paquete del flujo: órdenes si empieza con doce `0xff`, trama si no.
    fn paquete(&mut self, mut d: &[u8]) {
        let mut marca = 0;
        while d.len() > 2 && marca < 12 && d.starts_with(&[0xff, 0xff]) {
            marca += 2;
            d = &d[2..];
        }
        if d.len() < 4 {
            return;
        }
        if marca == 12 {
            self.repartir_ordenes(d);
        } else if self.tramas.len() < 1024 {
            self.tramas.push_back(d.to_vec());
        }
    }

    /// Separa el flujo de subida: largo, marca, datos y relleno a 4.
    fn partir(&mut self, datos: &[u8]) {
        if !self.flujo_subida {
            self.paquete(datos);
            return;
        }
        let mut todo = core::mem::take(&mut self.resto);
        let habia = !todo.is_empty();
        todo.extend_from_slice(datos);
        // Si lo guardado ya no encaja, se descarta y vale la transferencia sola.
        if habia && todo.get(2..4) != Some(&MARCA_ENTRADA.to_le_bytes()[..]) {
            todo = datos.to_vec();
        }
        let mut i = 0;
        while let Some(&[l0, l1, m0, m1]) = todo.get(i..i + 4) {
            let largo = usize::from(u16::from_le_bytes([l0, l1]));
            if u16::from_le_bytes([m0, m1]) != MARCA_ENTRADA {
                self.errores_usb = self.errores_usb.wrapping_add(1);
                return;
            }
            let Some(p) = todo.get(i + 4..i + 4 + largo) else {
                if todo.len() - i <= 0x10004 {
                    self.resto = todo[i..].to_vec();
                }
                return;
            };
            self.paquete(p);
            i += 4 + largo.div_ceil(4) * 4;
        }
    }

    pub fn atender_rx(&mut self) {
        for _ in 0..EN_VUELO_RX * 2 {
            let Some(&id) = self.rx.front() else { break };
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(t) => {
                    self.rx.pop_front();
                    let d = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]).to_vec();
                    self.partir(&d);
                }
                Err(f) => {
                    self.rx.pop_front();
                    self.resto.clear();
                    self.fallo_de_lectura(&f, PUNTO_RX);
                }
            }
            if !self.ausente
                && let Ok(n) = self.usb.encolar(PUNTO_RX, Transferencia::Leer(self.largo_rx), &self.avisos, AVISO_RX)
            {
                self.rx.push_back(n);
            }
        }
    }

    pub fn atender_chip(&mut self) {
        for _ in 0..EN_VUELO_AVISOS * 4 {
            let Some(&id) = self.chip.front() else { break };
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(t) => {
                    self.chip.pop_front();
                    // El cargador contesta por aquí si el firmware se cayó.
                    let d = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]).to_vec();
                    self.repartir_ordenes(&d);
                }
                Err(f) => {
                    self.chip.pop_front();
                    self.fallo_de_lectura(&f, PUNTO_AVISOS);
                }
            }
            if !self.ausente
                && let Ok(n) = self.usb.encolar(PUNTO_AVISOS, Transferencia::Leer(LARGO_AVISOS), &self.avisos, AVISO_CHIP)
            {
                self.chip.push_back(n);
            }
        }
    }

    fn fallo_de_lectura(&mut self, f: &Fallo, punto: u8) {
        self.marcar(f);
        if f.causa != Causa::Suspendido {
            self.errores_usb = self.errores_usb.wrapping_add(1);
            if f.causa == Causa::Rechazado {
                let _ = self.usb.despejar(punto);
            }
        }
    }

    /// Manda una trama ya armada (descriptor incluido).
    pub fn enviar(&mut self, trama: &[u8]) -> Result<(), Fallo> {
        let b = if self.flujo_bajada {
            let mut b = Vec::with_capacity(4 + trama.len());
            b.extend_from_slice(&((trama.len() + 4) as u16).to_le_bytes());
            b.extend_from_slice(&MARCA_SALIDA.to_le_bytes());
            b.extend_from_slice(trama);
            b
        } else {
            trama.to_vec()
        };
        match self.usb.encolar(PUNTO_TX, Transferencia::Escribir(b, true), &self.avisos, AVISO_TX) {
            Ok(id) => {
                self.tx.push_back(id);
                Ok(())
            }
            Err(f) => {
                self.marcar(&f);
                Err(f)
            }
        }
    }

    pub fn atender_tx(&mut self) {
        while let Some(&id) = self.tx.front() {
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(_) => {}
                Err(f) => self.fallo_de_lectura(&f, PUNTO_TX),
            }
            self.tx.pop_front();
        }
    }

    /// Cancela lo que está en vuelo y recoge lo que ya terminó.
    pub fn parar(&mut self) {
        for p in [PUNTO_TX, PUNTO_RX, PUNTO_AVISOS] {
            if let Err(f) = self.usb.cancelar(p) {
                self.marcar(&f);
            }
        }
        for id in self.rx.drain(..).chain(self.chip.drain(..)).chain(self.tx.drain(..)) {
            let _ = self.usb.recoger(id);
        }
        self.resto.clear();
    }

    /// Devuelve el chip a su cargador, como recién enchufado.
    pub fn rearrancar_chip(&mut self) {
        if !self.ausente {
            let _ = self.ordenar(orden::REARRANCAR, &[], 0);
        }
    }
}
