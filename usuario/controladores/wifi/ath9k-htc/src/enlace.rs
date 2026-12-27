//! Lo que hay entre el controlador y el firmware del chip: la subida del
//! firmware, los mensajes HTC sobre los puntos de USB y las órdenes WMI, entre
//! ellas las lecturas y escrituras de registros que usa el HAL.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use atheros_hal::acceso::Bus;
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::{AparatoUsb, Pedido, Transferencia, tipo};
use controlador::{Avisos, Causa, Con, Fallo, espera};

/// Puntos del aparato.
const PUNTO_DATOS_SALIDA: u8 = 0x01;
const PUNTO_DATOS_ENTRADA: u8 = 0x82;
const PUNTO_REG_ENTRADA: u8 = 0x83;
const PUNTO_REG_SALIDA: u8 = 0x04;

pub const AVISO_REG: u32 = 1;
pub const AVISO_RX: u32 = 2;
pub const AVISO_TX: u32 = 3;

const CARGA: u8 = 0x30;
const CARGA_LISTA: u8 = 0x31;
const DIRECCION_CARGA: u32 = 0x0050_1000;
const TEXTO_9271: u32 = 0x0090_3000;
const TEXTO_7010: u32 = 0x0090_6000;

const MARCA_ENTRADA: u16 = 0x4e00;
const MARCA_SALIDA: u16 = 0x697e;
const CON_COLA: u8 = 1 << 1;
const LARGO_RX: usize = 16384;
const LARGO_REG: usize = 64;
const EN_VUELO_REG: usize = 4;
const EN_VUELO_RX: usize = 4;
const EN_VUELO_TX: usize = 4;
/// Tramas que se juntan en una transferencia cuando las anteriores no salieron.
const JUNTAS: usize = 16;
const PLAZO_USB_MS: u32 = 1000;
const PLAZO_ORDEN_MS: u64 = 1000;
/// Escrituras de registros en una sola orden.
const ESCRITURAS: usize = 62;

mod mensaje {
    pub const LISTO: u16 = 1;
    pub const CONECTAR: u16 = 2;
    pub const CONECTADO: u16 = 3;
    pub const PUESTO_EN_MARCHA: u16 = 4;
    pub const CREDITOS: u16 = 5;
}

pub mod orden {
    pub const VERSION: u16 = 3;
    pub const SIN_INTERRUPCIONES: u16 = 4;
    pub const CON_INTERRUPCIONES: u16 = 5;
    pub const INICIAR: u16 = 6;
    pub const VACIAR_COLAS: u16 = 11;
    pub const RECIBIR: u16 = 12;
    pub const NO_RECIBIR: u16 = 13;
    pub const DESCARTAR_RECIBIDO: u16 = 14;
    pub const MODO: u16 = 15;
    pub const NODO_PONER: u16 = 16;
    pub const NODO_QUITAR: u16 = 17;
    pub const VAP_QUITAR: u16 = 18;
    pub const VAP_PONER: u16 = 19;
    pub const LEER_REGISTRO: u16 = 20;
    pub const ESCRIBIR_REGISTRO: u16 = 21;
    pub const TASAS: u16 = 23;
    pub const CAPACIDAD: u16 = 24;
    pub const AGREGAR: u16 = 25;
}

/// Los servicios del firmware, en el orden en que se conectan.
const SERVICIOS: [u16; 9] = [0x0100, 0x0101, 0x0102, 0x0103, 0x0104, 0x0107, 0x0108, 0x0106, 0x0105];

/// Los puntos de HTC que el firmware dio a cada servicio.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extremos {
    pub ordenes: u8,
    pub baliza: u8,
    pub cab: u8,
    pub uapsd: u8,
    pub gestion: u8,
    pub be: u8,
    pub bk: u8,
    pub vi: u8,
    pub vo: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct EstadoTx {
    pub cookie: u8,
    pub punto: u8,
    pub tasa: u8,
    pub banderas: u8,
}

#[derive(Debug)]
pub enum Aviso {
    Baliza { pendiente: u8 },
    Fatal,
    Envios(Vec<EstadoTx>),
}

pub struct Transporte {
    pub usb: Box<dyn AparatoUsb>,
    avisos: Avisos,
    pub extremos: Extremos,
    secuencia: u16,
    reg: VecDeque<u64>,
    rx: VecDeque<u64>,
    tx: VecDeque<u64>,
    /// Tramas que esperan una transferencia libre, ya con sus marcas.
    lote: Vec<u8>,
    juntas: usize,
    resto: Vec<u8>,
    pub eventos: VecDeque<Aviso>,
    /// Respuestas de HTC (mensajes del punto 0).
    control: VecDeque<Vec<u8>>,
    respuesta: Option<(u16, Vec<u8>)>,
    esperada: Option<u16>,
    agrupando: bool,
    escrituras: Vec<(u32, u32)>,
    fallo: Option<Fallo>,
    pub ausente: bool,
    pub errores_usb: u64,
}

impl Transporte {
    pub fn nuevo(usb: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Transporte, Fallo> {
        let interfaz = usb.interfaces().into_iter().next().ok_or_else(|| Fallo::protocolo("el aparato no tiene interfaz"))?;
        for p in [PUNTO_DATOS_SALIDA, PUNTO_DATOS_ENTRADA, PUNTO_REG_ENTRADA, PUNTO_REG_SALIDA] {
            if !interfaz.puntos.iter().any(|x| x.direccion == p) {
                return Err(Fallo::protocolo(format!("el aparato no tiene el punto {:#04x} que usa ath9k_htc", p)));
            }
        }
        Ok(Transporte {
            usb,
            avisos,
            extremos: Extremos::default(),
            secuencia: 0,
            reg: VecDeque::new(),
            rx: VecDeque::new(),
            tx: VecDeque::new(),
            lote: Vec::new(),
            juntas: 0,
            resto: Vec::new(),
            eventos: VecDeque::new(),
            control: VecDeque::new(),
            respuesta: None,
            esperada: None,
            agrupando: false,
            escrituras: Vec::new(),
            fallo: None,
            ausente: false,
            errores_usb: 0,
        })
    }

    /// Sube el firmware a la memoria del chip y lo pone a correr.
    pub fn subir(&mut self, firmware: &[u8], ar7010: bool) -> Result<(), Fallo> {
        let mut direccion = DIRECCION_CARGA;
        for trozo in firmware.chunks(4096) {
            let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: CARGA, valor: (direccion >> 8) as u16, indice: 0 };
            self.usb.control_salida(p, trozo, PLAZO_USB_MS).con("subir el firmware")?;
            direccion = direccion.saturating_add(trozo.len() as u32);
        }
        let texto = if ar7010 { TEXTO_7010 } else { TEXTO_9271 };
        let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: CARGA_LISTA, valor: (texto >> 8) as u16, indice: 0 };
        self.usb.control_salida(p, &[], PLAZO_USB_MS).con("arrancar el firmware")
    }

    /// Saluda al firmware recién arrancado y conecta sus servicios.
    pub fn conectar(&mut self, ar7010: bool) -> Result<(), Fallo> {
        self.control.clear();
        self.eventos.clear();
        self.resto.clear();
        self.lote.clear();
        self.juntas = 0;
        self.llenar()?;
        // El firmware avisa que está listo (tarda hasta unos 50 ms).
        self.esperar_control(mensaje::LISTO).con("esperar a que el firmware esté listo")?;
        let mut puntos = [0u8; 9];
        for (servicio, punto) in SERVICIOS.iter().zip(puntos.iter_mut()) {
            let ordenes = *servicio == 0x0100;
            let mut m = Vec::with_capacity(10);
            m.extend_from_slice(&mensaje::CONECTAR.to_be_bytes());
            m.extend_from_slice(&servicio.to_be_bytes());
            m.extend_from_slice(&[0, 0]);
            // Por dónde baja y sube cada servicio (los números de los puntos).
            m.push(if ordenes { 3 } else { 2 });
            m.push(if ordenes { 4 } else { 1 });
            m.extend_from_slice(&[0, 0]);
            self.mandar_control(&m)?;
            let r = self.esperar_control(mensaje::CONECTADO)?;
            match (r.get(2..4), r.get(4), r.get(5)) {
                (Some(s), Some(0), Some(&ep)) if s == servicio.to_be_bytes() && ep > 0 && ep < 16 => *punto = ep,
                (_, estado, _) => {
                    return Err(Fallo::protocolo(format!(
                        "el firmware no aceptó el servicio {:#06x} (estado {:?})",
                        servicio, estado
                    )));
                }
            }
        }
        let [ordenes, baliza, cab, uapsd, gestion, be, bk, vi, vo] = puntos;
        self.extremos = Extremos { ordenes, baliza, cab, uapsd, gestion, be, bk, vi, vo };
        // Cuántos buffers del firmware son del envío.
        let creditos = if ar7010 { 45 } else { 33 };
        let mut m = Vec::from(mensaje::CREDITOS.to_be_bytes());
        m.extend_from_slice(&[1, creditos]);
        self.mandar_control(&m)?;
        self.mandar_control(&mensaje::PUESTO_EN_MARCHA.to_be_bytes())?;
        Ok(())
    }

    /// Deja en vuelo las lecturas que falten.
    pub fn llenar(&mut self) -> Result<(), Fallo> {
        while self.reg.len() < EN_VUELO_REG {
            let id = self.usb.encolar(PUNTO_REG_ENTRADA, Transferencia::Leer(LARGO_REG), &self.avisos, AVISO_REG)?;
            self.reg.push_back(id);
        }
        while self.rx.len() < EN_VUELO_RX {
            let id = self.usb.encolar(PUNTO_DATOS_ENTRADA, Transferencia::Leer(LARGO_RX), &self.avisos, AVISO_RX)?;
            self.rx.push_back(id);
        }
        Ok(())
    }

    fn marcar(&mut self, f: &Fallo) {
        if f.causa == Causa::Ausente {
            self.ausente = true;
        }
    }

    fn htc(punto: u8, carga: &[u8]) -> Vec<u8> {
        let mut m = Vec::with_capacity(8 + carga.len());
        m.push(punto);
        m.push(0);
        m.extend_from_slice(&(carga.len() as u16).to_be_bytes());
        m.extend_from_slice(&[0; 4]);
        m.extend_from_slice(carga);
        m
    }

    fn mandar_control(&mut self, carga: &[u8]) -> Result<(), Fallo> {
        let m = Self::htc(0, carga);
        self.usb.escribir(PUNTO_REG_SALIDA, &m, PLAZO_USB_MS).con("mandar un mensaje de control al firmware")
    }

    /// Un mensaje que llegó por el punto de registros.
    fn repartir(&mut self, d: &[u8]) {
        let Some(&[punto, banderas, l0, l1, c0, ..]) = d.get(..8) else { return };
        let mut largo = usize::from(u16::from_be_bytes([l0, l1])).min(d.len() - 8);
        if punto == 0x99 {
            // El firmware se cayó: los datos dicen dónde.
            let p = d.get(8..).unwrap_or(&[]);
            self.fallo = Some(Fallo::protocolo(format!("el firmware del chip se cayó: {:02x?}", &p[..p.len().min(16)])));
            self.eventos.push_back(Aviso::Fatal);
            return;
        }
        if banderas & CON_COLA != 0 {
            largo = largo.saturating_sub(usize::from(c0));
        }
        let Some(carga) = d.get(8..8 + largo) else { return };
        if punto == 0 {
            if self.control.len() < 16 {
                self.control.push_back(carga.to_vec());
            }
            return;
        }
        if punto != self.extremos.ordenes {
            return;
        }
        let Some(&[o0, o1, s0, s1]) = carga.get(..4) else { return };
        let (numero, secuencia) = (u16::from_be_bytes([o0, o1]), u16::from_be_bytes([s0, s1]));
        let datos = &carga[4..];
        if numero & 0x1000 == 0 {
            if self.esperada == Some(secuencia) {
                self.respuesta = Some((numero, datos.to_vec()));
            }
            return;
        }
        if self.eventos.len() >= 512 {
            return;
        }
        match numero {
            // TSF (8 bytes) y cuántas balizas quedaron sin salir.
            0x1002 => self.eventos.push_back(Aviso::Baliza { pendiente: datos.get(8).copied().unwrap_or(0) }),
            0x1003 => self.eventos.push_back(Aviso::Fatal),
            0x1007 => {
                let cuantos = usize::from(datos.first().copied().unwrap_or(0)).min(12);
                let estados = datos
                    .get(1..)
                    .unwrap_or(&[])
                    .chunks_exact(3)
                    .take(cuantos)
                    .map(|e| EstadoTx { cookie: e[0], punto: e[1] >> 4, tasa: e[1] & 0x0f, banderas: e[2] })
                    .collect();
                self.eventos.push_back(Aviso::Envios(estados));
            }
            _ => {}
        }
    }

    /// Recoge lo que haya llegado por el punto de registros, sin esperar.
    pub fn atender_reg(&mut self) {
        for _ in 0..64 {
            let Some(&id) = self.reg.front() else { break };
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(t) => {
                    self.reg.pop_front();
                    let d = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]).to_vec();
                    self.repartir(&d);
                }
                Err(f) => {
                    self.reg.pop_front();
                    self.marcar(&f);
                    if f.causa != Causa::Suspendido {
                        self.errores_usb = self.errores_usb.wrapping_add(1);
                        if f.causa == Causa::Rechazado {
                            let _ = self.usb.despejar(PUNTO_REG_ENTRADA);
                        }
                    }
                }
            }
            if !self.ausente
                && self.reg.len() < EN_VUELO_REG
                && let Ok(n) = self.usb.encolar(PUNTO_REG_ENTRADA, Transferencia::Leer(LARGO_REG), &self.avisos, AVISO_REG)
            {
                self.reg.push_back(n);
            }
        }
    }

    fn esperar_control(&mut self, id: u16) -> Result<Vec<u8>, Fallo> {
        let desde = Instante::ahora();
        loop {
            self.atender_reg();
            while let Some(m) = self.control.pop_front() {
                if m.get(..2) == Some(&id.to_be_bytes()[..]) {
                    return Ok(m);
                }
            }
            if self.ausente {
                return Err(Fallo::ausente("el adaptador"));
            }
            if desde.transcurrido().como_ms() > PLAZO_ORDEN_MS {
                return Err(Fallo::plazo("el mensaje del firmware"));
            }
            espera::pausa_us(100);
        }
    }

    /// Una orden WMI y su respuesta.
    pub fn wmi(&mut self, numero: u16, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("el adaptador"));
        }
        self.secuencia = self.secuencia.wrapping_add(1).max(1);
        let secuencia = self.secuencia;
        let mut carga = Vec::with_capacity(4 + datos.len());
        carga.extend_from_slice(&numero.to_be_bytes());
        carga.extend_from_slice(&secuencia.to_be_bytes());
        carga.extend_from_slice(datos);
        let m = Self::htc(self.extremos.ordenes, &carga);
        self.esperada = Some(secuencia);
        self.respuesta = None;
        if let Err(f) = self.usb.escribir(PUNTO_REG_SALIDA, &m, PLAZO_USB_MS) {
            self.marcar(&f);
            return Err(f).con("mandar una orden al firmware");
        }
        let desde = Instante::ahora();
        let limite = Duracion::desde_ms(PLAZO_ORDEN_MS).como_ms();
        loop {
            self.atender_reg();
            if let Some((o, d)) = self.respuesta.take() {
                self.esperada = None;
                return if o == numero {
                    Ok(d)
                } else {
                    Err(Fallo::protocolo(format!("a la orden {} contestó la {}", numero, o)))
                };
            }
            if self.ausente {
                return Err(Fallo::ausente("el adaptador"));
            }
            if desde.transcurrido().como_ms() > limite {
                self.esperada = None;
                return Err(Fallo::plazo(&format!("la orden WMI {}", numero)));
            }
            espera::pausa_us(30);
        }
    }

    fn vaciar_escrituras(&mut self) {
        if self.escrituras.is_empty() {
            return;
        }
        let mut d = Vec::with_capacity(8 * self.escrituras.len());
        for (r, v) in self.escrituras.drain(..) {
            d.extend_from_slice(&r.to_be_bytes());
            d.extend_from_slice(&v.to_be_bytes());
        }
        if let Err(f) = self.wmi(orden::ESCRIBIR_REGISTRO, &d) {
            self.fallo.get_or_insert(f);
        }
    }

    /// Pone una trama HTC en la tubería de datos.
    pub fn enviar(&mut self, punto: u8, carga: &[u8]) -> Result<(), Fallo> {
        let m = Self::htc(punto, carga);
        // Cada paquete del flujo: largo, marca, datos y relleno a 4.
        self.lote.extend_from_slice(&(m.len() as u16).to_le_bytes());
        self.lote.extend_from_slice(&MARCA_SALIDA.to_le_bytes());
        self.lote.extend_from_slice(&m);
        while self.lote.len() % 4 != 0 {
            self.lote.push(0);
        }
        self.juntas += 1;
        self.lanzar_tx(false)
    }

    /// Cuántas tramas más admite la tubería sin crecer.
    pub fn hay_lugar(&self) -> bool {
        self.juntas < JUNTAS
    }

    fn lanzar_tx(&mut self, liberada: bool) -> Result<(), Fallo> {
        if self.lote.is_empty() || (self.tx.len() >= EN_VUELO_TX && self.juntas < JUNTAS && !liberada) {
            return Ok(());
        }
        let b = core::mem::take(&mut self.lote);
        self.juntas = 0;
        match self.usb.encolar(PUNTO_DATOS_SALIDA, Transferencia::Escribir(b, false), &self.avisos, AVISO_TX) {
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
        let mut libres = false;
        while let Some(&id) = self.tx.front() {
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(_) => {}
                Err(f) => {
                    self.marcar(&f);
                    if f.causa == Causa::Rechazado {
                        let _ = self.usb.despejar(PUNTO_DATOS_SALIDA);
                    }
                    if f.causa != Causa::Suspendido {
                        self.errores_usb = self.errores_usb.wrapping_add(1);
                    }
                }
            }
            self.tx.pop_front();
            libres = true;
        }
        if libres && !self.ausente && self.lanzar_tx(true).is_err() {
            self.errores_usb = self.errores_usb.wrapping_add(1);
        }
    }

    /// Las cargas HTC que llegaron por la tubería de datos.
    pub fn atender_rx(&mut self) -> Vec<Vec<u8>> {
        let mut salida = Vec::new();
        for _ in 0..EN_VUELO_RX * 2 {
            let Some(&id) = self.rx.front() else { break };
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => break,
                Ok(t) => {
                    self.rx.pop_front();
                    let d = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]);
                    self.partir(d, &mut salida);
                }
                Err(f) => {
                    self.rx.pop_front();
                    self.resto.clear();
                    self.marcar(&f);
                    if f.causa != Causa::Suspendido {
                        self.errores_usb = self.errores_usb.wrapping_add(1);
                        if f.causa == Causa::Rechazado {
                            let _ = self.usb.despejar(PUNTO_DATOS_ENTRADA);
                        }
                    }
                }
            }
            if !self.ausente
                && let Ok(n) = self.usb.encolar(PUNTO_DATOS_ENTRADA, Transferencia::Leer(LARGO_RX), &self.avisos, AVISO_RX)
            {
                self.rx.push_back(n);
            }
        }
        salida
    }

    /// Separa los paquetes de una transferencia; uno puede seguir en la próxima.
    fn partir(&mut self, datos: &[u8], salida: &mut Vec<Vec<u8>>) {
        let llena = datos.len() == LARGO_RX;
        let mut todo = core::mem::take(&mut self.resto);
        todo.extend_from_slice(datos);
        let mut i = 0;
        while let Some(&[l0, l1, m0, m1]) = todo.get(i..i + 4) {
            let largo = usize::from(u16::from_le_bytes([l0, l1]));
            if u16::from_le_bytes([m0, m1]) != MARCA_ENTRADA || largo > 2 * LARGO_RX {
                self.errores_usb = self.errores_usb.wrapping_add(1);
                return;
            }
            let Some(paquete) = todo.get(i + 4..i + 4 + largo) else {
                if llena {
                    self.resto = todo[i..].to_vec();
                }
                return;
            };
            if let Some(&[punto, banderas, h0, h1, c0, ..]) = paquete.get(..8)
                && punto != 0
            {
                let mut n = usize::from(u16::from_be_bytes([h0, h1])).min(paquete.len() - 8);
                if banderas & CON_COLA != 0 {
                    n = n.saturating_sub(usize::from(c0));
                }
                salida.push(paquete[8..8 + n].to_vec());
            }
            i += 4 + largo.div_ceil(4) * 4;
        }
        if llena && i < todo.len() {
            self.resto = todo[i..].to_vec();
        }
    }

    /// Cancela lo que está en vuelo y recoge lo que ya terminó.
    pub fn parar(&mut self) {
        for p in [PUNTO_DATOS_SALIDA, PUNTO_DATOS_ENTRADA, PUNTO_REG_ENTRADA] {
            if let Err(f) = self.usb.cancelar(p) {
                self.marcar(&f);
            }
        }
        for id in self.reg.drain(..).chain(self.rx.drain(..)).chain(self.tx.drain(..)) {
            let _ = self.usb.recoger(id);
        }
        self.lote.clear();
        self.juntas = 0;
        self.resto.clear();
    }

    /// Devuelve el chip a su cargador, como recién enchufado.
    pub fn reiniciar_chip(&mut self) {
        if !self.ausente {
            let _ = self.usb.escribir(PUNTO_REG_SALIDA, &[0xff; 4], PLAZO_USB_MS);
        }
    }

    pub fn tomar_fallo(&mut self) -> Option<Fallo> {
        self.fallo.take()
    }
}

/// Los registros del chip por órdenes WMI.
pub struct Registros(pub Arc<Mutex<Transporte>>);

impl Bus for Registros {
    fn leer(&mut self, reg: u32) -> u32 {
        let mut t = self.0.tomar();
        t.vaciar_escrituras();
        match t.wmi(orden::LEER_REGISTRO, &reg.to_be_bytes()) {
            Ok(d) => match d.get(..4) {
                Some(&[a, b, c, e]) => u32::from_be_bytes([a, b, c, e]),
                _ => {
                    t.fallo.get_or_insert(Fallo::protocolo(format!("leer el registro {:#x} devolvió poco", reg)));
                    u32::MAX
                }
            },
            Err(f) => {
                t.fallo.get_or_insert(f);
                u32::MAX
            }
        }
    }

    fn escribir(&mut self, reg: u32, valor: u32) {
        let mut t = self.0.tomar();
        t.escrituras.push((reg, valor));
        if !t.agrupando || t.escrituras.len() >= ESCRITURAS {
            t.vaciar_escrituras();
        }
    }

    fn agrupar(&mut self) {
        self.0.tomar().agrupando = true;
    }

    fn soltar(&mut self) {
        let mut t = self.0.tomar();
        t.agrupando = false;
        t.vaciar_escrituras();
    }

    fn fallo(&mut self) -> Option<Fallo> {
        self.0.tomar().tomar_fallo()
    }
}
