//! El transporte USB de 8187 y 8187B: los registros viajan por el punto de
//! control (pedido 0x05 del fabricante, con la página en el índice) y las tramas
//! por puntos bulk. El 8187 lleva la información de cada trama recibida al final
//! de su lectura; el 8187B además avisa por otro punto cómo le fue a cada envío.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::interfaz::Paquete;
use controlador::Avisos;
use controlador::buses::usb::{AparatoUsb, Pedido as Control, TipoPunto, Transferencia, tipo};
use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::ErrorTx;

use crate::bus::{Acuse, Clase, Pedido, Recibida, Tarjeta};
use crate::regs as r;

pub const AVISO_RX: u32 = 1;
pub const AVISO_TX: u32 = 2;
pub const AVISO_RETIRO: u32 = 3;
pub const AVISO_ESTADO: u32 = 4;

/// El pedido del fabricante que lee y escribe registros.
const PEDIDO_REGISTRO: u8 = 0x05;
/// Índice del pedido que manda un dato a la radio por el 8051.
const INDICE_RADIO: u16 = 0x8225;
/// Donde empieza el mapa del MAC.
const BASE: u16 = 0xff00;
const PLAZO_MS: u32 = 500;
const LECTURAS: usize = 16;
const TAMANO_LECTURA: usize = 2500;
const TOPE_ENVIOS: usize = 24;
/// Envíos del 8187B que esperan su informe antes de darlos por perdidos.
const TOPE_SIN_INFORME: usize = 8;
const INTENTOS_MAXIMOS: u8 = 8;

struct Envio {
    id: u64,
    punto: u8,
    secuencia: u16,
    pedido: Pedido,
}

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    clase: Clase,
    entrada: u8,
    /// Dirección y paquete mayor de cada punto bulk de salida.
    salidas: Vec<(u8, usize)>,
    lecturas: Vec<u64>,
    lectura_estado: Option<u64>,
    envios: Vec<Envio>,
    sin_informe: Vec<(u16, Pedido)>,
    /// Reintentos por trama que viene contando el 8187.
    reintentos: u8,
    cuenta_anterior: u16,
    enviadas: u16,
    error: RefCell<Option<Fallo>>,
    lleno: bool,
    libre: bool,
    parado: bool,
    /// Acuses recogidos al vaciar, que todavía no se entregaron.
    pendientes: Vec<Acuse>,
    errores_rx: AtomicU64,
    errores_tx: AtomicU64,
}

impl Usb {
    pub fn nuevo(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let Some(i) = interfaces
            .iter()
            .find(|i| i.alternativa == 0 && i.punto(TipoPunto::Bulk, true).is_some() && i.punto(TipoPunto::Bulk, false).is_some())
        else {
            return Err(Fallo::protocolo("el aparato no tiene una interfaz con puntos bulk de entrada y salida"));
        };
        let numero = i.numero;
        let salidas = i
            .puntos
            .iter()
            .filter(|p| p.tipo == TipoPunto::Bulk && !p.es_entrada())
            .map(|p| (p.direccion, usize::from(p.paquete_maximo).max(8)))
            .collect();
        aparato.tomar_interfaz(numero)?;
        aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
        Ok(Usb {
            aparato,
            avisos,
            clase: Clase::R8187,
            entrada: 0x81,
            salidas,
            lecturas: Vec::new(),
            lectura_estado: None,
            envios: Vec::new(),
            sin_informe: Vec::new(),
            reintentos: 0,
            cuenta_anterior: 0,
            enviadas: 0,
            error: RefCell::new(None),
            lleno: false,
            libre: false,
            parado: true,
            pendientes: Vec::new(),
            errores_rx: AtomicU64::new(0),
            errores_tx: AtomicU64::new(0),
        })
    }

    fn anotar(&self, f: Fallo) {
        let mut e = self.error.borrow_mut();
        if e.is_none() {
            *e = Some(f);
        }
    }

    fn leer_en<const N: usize>(&self, direccion: u16, indice: u16) -> [u8; N] {
        let mut b = [0u8; N];
        let pedido = Control {
            tipo: tipo::HACIA_EL_EQUIPO | tipo::FABRICANTE | tipo::APARATO,
            pedido: PEDIDO_REGISTRO,
            valor: direccion,
            indice,
        };
        match self.aparato.control_entrada(pedido, &mut b, PLAZO_MS) {
            Ok(n) if n == N => {}
            Ok(n) => self.anotar(Fallo::protocolo(alloc::format!("leer el registro {:#06x}: llegaron {} de {} bytes", direccion, n, N))),
            Err(f) => self.anotar(f.en(&alloc::format!("leer el registro {:#06x}", direccion))),
        }
        b
    }

    fn escribir_en(&self, direccion: u16, indice: u16, datos: &[u8]) {
        let pedido = Control { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: PEDIDO_REGISTRO, valor: direccion, indice };
        if let Err(f) = self.aparato.control_salida(pedido, datos, PLAZO_MS) {
            self.anotar(f.en(&alloc::format!("escribir el registro {:#06x}", direccion)));
        }
    }

    fn poner_lectura(&mut self) {
        match self.aparato.encolar(self.entrada, Transferencia::Leer(TAMANO_LECTURA), &self.avisos, AVISO_RX) {
            Ok(id) => self.lecturas.push(id),
            Err(f) => self.anotar(f.en("poner una lectura")),
        }
    }

    fn poner_lectura_estado(&mut self) {
        match self.aparato.encolar(0x89, Transferencia::Leer(8), &self.avisos, AVISO_ESTADO) {
            Ok(id) => self.lectura_estado = Some(id),
            Err(f) => self.anotar(f.en("poner la lectura de informes")),
        }
    }

    /// Separa la trama de la información que el chip deja al final.
    fn partir(&self, mut datos: Vec<u8>) -> Option<Recibida> {
        let cola = if self.clase == Clase::R8187B { 20 } else { 16 };
        let donde = datos.len().checked_sub(cola)?;
        let h = datos.get(donde..)?;
        let marcas = u32::from_le_bytes(h.get(..4)?.try_into().ok()?);
        let (agc, tsf) = if self.clase == Clase::R8187B {
            (h[14], u64::from_le_bytes(h.get(4..12)?.try_into().ok()?))
        } else {
            (h[6], u64::from_le_bytes(h.get(8..16)?.try_into().ok()?))
        };
        let largo = (marcas & 0x0fff) as usize;
        if largo > donde {
            return None;
        }
        datos.truncate(largo);
        Some(Recibida {
            datos,
            tasa: ((marcas >> 20) & 0xf) as u8,
            agc,
            sq: 0,
            fcs_mal: marcas & r::RXD_FCS_MAL != 0,
            preambulo_corto: marcas & r::RXD_PREAMBULO_CORTO != 0,
            tsf,
        })
    }

    fn recoger_rx(&mut self, id: u64, rx: &mut Vec<Recibida>) {
        let Some(i) = self.lecturas.iter().position(|l| *l == id) else { return };
        match self.aparato.recoger(id) {
            Ok(t) => {
                self.lecturas.swap_remove(i);
                let mut datos = t.datos;
                datos.truncate(t.largo);
                match self.partir(datos) {
                    Some(recibida) => rx.push(recibida),
                    None => {
                        self.errores_rx.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if !self.parado {
                    self.poner_lectura();
                }
            }
            Err(f) if f.causa == Causa::Lleno => {}
            Err(_) => {
                self.lecturas.swap_remove(i);
                self.errores_rx.fetch_add(1, Ordering::Relaxed);
                if !self.aparato.ausente() && !self.parado {
                    // Un punto detenido no vuelve solo: se despeja antes de seguir.
                    if let Err(d) = self.aparato.despejar(self.entrada) {
                        self.anotar(d.en("despejar la entrada"));
                    }
                    self.poner_lectura();
                }
            }
        }
    }

    fn acuse(pedido: &Pedido, acusada: bool, intentos: u8) -> Acuse {
        Acuse { marca: pedido.marca, estacion: pedido.estacion, tasa: pedido.tasa_pedida, acusada, intentos }
    }

    fn recoger_tx(&mut self, id: u64, acuses: &mut Vec<Acuse>) {
        let Some(i) = self.envios.iter().position(|e| e.id == id) else { return };
        let bien = match self.aparato.recoger(id) {
            Ok(_) => true,
            Err(f) if f.causa == Causa::Lleno => return,
            Err(_) => {
                self.errores_tx.fetch_add(1, Ordering::Relaxed);
                false
            }
        };
        let e = self.envios.remove(i);
        if !bien {
            let _ = self.aparato.despejar(e.punto);
        }
        if !e.pedido.sin_acuse {
            if !bien {
                acuses.push(Usb::acuse(&e.pedido, false, 1));
            } else if self.clase == Clase::R8187B {
                self.sin_informe.push((e.secuencia, e.pedido));
                if self.sin_informe.len() > TOPE_SIN_INFORME {
                    let (_, viejo) = self.sin_informe.remove(0);
                    acuses.push(Usb::acuse(&viejo, false, 1));
                }
            } else {
                self.enviadas = self.enviadas.saturating_add(1);
                let intentos = self.reintentos.saturating_add(1);
                acuses.push(Usb::acuse(&e.pedido, intentos < INTENTOS_MAXIMOS, intentos.min(INTENTOS_MAXIMOS)));
            }
        }
        if self.lleno && self.envios.len() < TOPE_ENVIOS / 2 {
            self.lleno = false;
            self.libre = true;
        }
    }

    /// El informe de envío del 8187B: 8 bytes.
    fn recoger_estado(&mut self, id: u64, acuses: &mut Vec<Acuse>) {
        if self.lectura_estado != Some(id) {
            return;
        }
        match self.aparato.recoger(id) {
            Ok(t) => {
                self.lectura_estado = None;
                if t.largo >= 8
                    && let Some(b) = t.datos.get(..8)
                {
                    let v = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                    if (v >> 30) & 0x3 == 1 {
                        let secuencia = ((v >> 16) & 0xfff) as u16;
                        if let Some(i) = self.sin_informe.iter().rposition(|(s, _)| *s == secuencia) {
                            let (_, p) = self.sin_informe.remove(i);
                            acuses.push(Usb::acuse(&p, v & (1 << 15) != 0, (v as u8).saturating_add(1)));
                        }
                    }
                }
                if !self.parado {
                    self.poner_lectura_estado();
                }
            }
            Err(f) if f.causa == Causa::Lleno => {}
            Err(_) => {
                self.lectura_estado = None;
                if !self.aparato.ausente() && !self.parado {
                    let _ = self.aparato.despejar(0x89);
                    self.poner_lectura_estado();
                }
            }
        }
    }
}

impl Tarjeta for Usb {
    fn es_pci(&self) -> bool {
        false
    }

    fn leer8(&self, registro: u16) -> u8 {
        self.leer_en::<1>(BASE | registro, 0)[0]
    }

    fn leer16(&self, registro: u16) -> u16 {
        u16::from_le_bytes(self.leer_en(BASE | registro, 0))
    }

    fn leer32(&self, registro: u16) -> u32 {
        u32::from_le_bytes(self.leer_en(BASE | registro, 0))
    }

    fn escribir8(&self, registro: u16, v: u8) {
        self.escribir_en(BASE | registro, 0, &[v]);
    }

    fn escribir16(&self, registro: u16, v: u16) {
        self.escribir_en(BASE | registro, 0, &v.to_le_bytes());
    }

    fn escribir32(&self, registro: u16, v: u32) {
        self.escribir_en(BASE | registro, 0, &v.to_le_bytes());
    }

    fn escribir8_pagina(&self, registro: u16, pagina: u8, v: u8) {
        self.escribir_en(BASE | registro, u16::from(pagina & 3), &[v]);
    }

    fn escribir16_pagina(&self, registro: u16, pagina: u8, v: u16) {
        self.escribir_en(BASE | registro, u16::from(pagina & 3), &v.to_le_bytes());
    }

    fn escribir32_pagina(&self, registro: u16, pagina: u8, v: u32) {
        self.escribir_en(BASE | registro, u16::from(pagina & 3), &v.to_le_bytes());
    }

    fn leer8_usb(&self, direccion: u16) -> u8 {
        self.leer_en::<1>(direccion, 0)[0]
    }

    fn escribir8_usb(&self, direccion: u16, v: u8) {
        self.escribir_en(direccion, 0, &[v]);
    }

    fn radio_8051(&self, registro: u8, dato: u16) {
        self.escribir_en(u16::from(registro), INDICE_RADIO, &dato.to_le_bytes());
    }

    fn escribir_phy(&self, direccion: u8, dato: u32) {
        let v = (dato << 8) | u32::from(direccion) | 0x80;
        let b = v.to_le_bytes();
        for i in (0..4).rev() {
            self.escribir8(r::PHY + i, b[usize::from(i)]);
        }
    }

    fn tomar_error(&self) -> Option<Fallo> {
        self.error.borrow_mut().take()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn arrancar(&mut self, clase: Clase) -> Result<(), Fallo> {
        self.clase = clase;
        self.entrada = if clase == Clase::R8187B { 0x83 } else { 0x81 };
        self.parado = false;
        while self.lecturas.len() < LECTURAS {
            let antes = self.lecturas.len();
            self.poner_lectura();
            if self.lecturas.len() == antes {
                return Err(self.tomar_error().unwrap_or_else(|| Fallo::protocolo("no se pudo poner una lectura")));
            }
        }
        if clase == Clase::R8187B && self.lectura_estado.is_none() {
            self.poner_lectura_estado();
            if let Some(f) = self.tomar_error() {
                return Err(f);
            }
        }
        Ok(())
    }

    fn parar(&mut self) {
        self.parado = true;
        let _ = self.aparato.cancelar(self.entrada);
        if self.lectura_estado.is_some() {
            let _ = self.aparato.cancelar(0x89);
        }
        for e in &self.envios {
            let _ = self.aparato.cancelar(e.punto);
        }
        // Las canceladas ya no se esperan; sus avisos no encontrarán a nadie.
        for id in self.lecturas.drain(..) {
            let _ = self.aparato.recoger(id);
        }
        if let Some(id) = self.lectura_estado.take() {
            let _ = self.aparato.recoger(id);
        }
        for e in self.envios.drain(..) {
            let _ = self.aparato.recoger(e.id);
        }
        self.sin_informe.clear();
        self.pendientes.clear();
        self.lleno = false;
    }

    fn enviar(&mut self, p: &Pedido, trama: &[u8]) -> Result<(), ErrorTx> {
        if self.parado {
            return Err(ErrorTx::Suspendido);
        }
        if self.aparato.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if self.envios.len() >= TOPE_ENVIOS {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        if trama.len() > 0x0fff {
            return Err(ErrorTx::Medida);
        }
        let mut marcas = trama.len() as u32 | r::TXD_SIN_CIFRAR | (u32::from(p.tasa) << 24);
        if p.mas_fragmentos {
            marcas |= r::TXD_MAS_FRAGMENTOS;
        }
        if let Some(t) = p.rts {
            marcas |= r::TXD_RTS | (u32::from(t) << 19);
            if p.cts_propio {
                marcas |= r::TXD_CTS;
            }
        }
        let reintentos = u32::from(p.reintentos) << 8;
        let (punto, largo_cabecera) = if self.clase == Clase::R8187B {
            // Gestión por su punto; los datos, según la cola.
            let punto = if p.gestion { 0x0c } else { [0x06, 0x07, 0x05, 0x04][usize::from(p.cola.min(3))] };
            (punto, 32)
        } else {
            (0x02, 12)
        };
        let mut b = Vec::new();
        b.reserve_exact(largo_cabecera + trama.len());
        b.extend_from_slice(&marcas.to_le_bytes());
        b.extend_from_slice(&p.duracion_rts.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        if self.clase == Clase::R8187B {
            b.extend_from_slice(&[0; 6]);
            b.extend_from_slice(&p.duracion.to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&reintentos.to_le_bytes());
            b.extend_from_slice(&[0; 8]);
        } else {
            b.extend_from_slice(&reintentos.to_le_bytes());
        }
        b.extend_from_slice(trama);
        let secuencia = trama.get(22..24).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) & 0x0fff);
        let Some(&(_, paquete)) = self.salidas.iter().find(|(d, _)| *d == punto) else {
            self.anotar(Fallo::protocolo(alloc::format!("el aparato no tiene el punto de salida {:#04x}", punto)));
            return Err(ErrorTx::Ausente);
        };
        // Un largo múltiplo del paquete pide terminar con uno vacío.
        let cero = b.len() % paquete == 0;
        match self.aparato.encolar(punto, Transferencia::Escribir(b, cero), &self.avisos, AVISO_TX) {
            Ok(id) => {
                self.envios.push(Envio { id, punto, secuencia, pedido: *p });
                Ok(())
            }
            Err(f) if f.causa == Causa::Lleno => {
                self.lleno = true;
                Err(ErrorTx::ColaLlena)
            }
            Err(f) => {
                self.errores_tx.fetch_add(1, Ordering::Relaxed);
                self.anotar(f.en("enviar una trama"));
                Err(ErrorTx::Ausente)
            }
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>) {
        acuses.append(&mut self.pendientes);
        match numero {
            AVISO_RX => self.recoger_rx(paquete.datos[0], rx),
            AVISO_TX => self.recoger_tx(paquete.datos[0], acuses),
            AVISO_ESTADO => self.recoger_estado(paquete.datos[0], acuses),
            _ => {}
        }
    }

    fn revisar(&mut self, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>) {
        if self.parado {
            return;
        }
        acuses.append(&mut self.pendientes);
        // Un aviso perdido dejaría una lectura o un envío sin recoger.
        for id in self.lecturas.clone() {
            self.recoger_rx(id, rx);
        }
        let envios: Vec<u64> = self.envios.iter().map(|e| e.id).collect();
        for id in envios {
            self.recoger_tx(id, acuses);
        }
        if let Some(id) = self.lectura_estado {
            self.recoger_estado(id, acuses);
        }
        while !self.aparato.ausente() && self.lecturas.len() < LECTURAS {
            let antes = self.lecturas.len();
            self.poner_lectura();
            if self.lecturas.len() == antes {
                break;
            }
        }
        // El 8187 solo cuenta reintentos en total: se reparten entre lo enviado.
        if self.clase == Clase::R8187 {
            let cuenta = self.leer16(r::REINTENTOS);
            let nuevos = cuenta.saturating_sub(self.cuenta_anterior);
            self.reintentos = (nuevos / self.enviadas.max(1)).min(u16::from(INTENTOS_MAXIMOS)) as u8;
            self.cuenta_anterior = cuenta;
            self.enviadas = 0;
        }
    }

    fn hay_lugar(&mut self) -> bool {
        core::mem::take(&mut self.libre)
    }

    fn en_vuelo(&mut self) -> bool {
        let mut acuses = core::mem::take(&mut self.pendientes);
        let envios: Vec<u64> = self.envios.iter().map(|e| e.id).collect();
        for id in envios {
            self.recoger_tx(id, &mut acuses);
        }
        self.pendientes = acuses;
        !self.envios.is_empty()
    }

    fn errores(&self) -> (u64, u64) {
        (self.errores_rx.load(Ordering::Relaxed), self.errores_tx.load(Ordering::Relaxed))
    }
}
