//! El transporte USB: los registros viajan por el punto de control (pedido 0x05
//! del fabricante), las tramas salen por los puntos bulk de salida con su
//! descriptor delante y entran por el de entrada, con varias lecturas puestas a
//! la vez para no perder nada entre una y otra.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, Velocidad, tipo};
use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::ErrorTx;
use controlador::Avisos;
use realtek_wifi_n::{Bus, Cola, Recibido, TipoBus};

pub const AVISO_RX: u32 = 1;
pub const AVISO_TX: u32 = 2;
pub const AVISO_RETIRO: u32 = 3;

/// El pedido del fabricante que lee y escribe registros.
const PEDIDO_REGISTRO: u8 = 0x05;
const PLAZO_MS: u32 = 500;
/// Lecturas puestas y su tamaño (la A-MSDU mayor cabe de sobra).
const LECTURAS: usize = 8;
const TAMANO_LECTURA: usize = 16384;
/// Envíos a la vez en cada salida antes de pedir que se espere.
const TOPE_ENVIOS: usize = 32;
/// Trozo del bloque de firmware por pedido de control.
const TROZO: usize = 128;

struct Salida {
    punto: u8,
    paquete: usize,
    pendientes: Vec<u64>,
}

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    entrada: u8,
    salidas: Vec<Salida>,
    lecturas: Vec<u64>,
    error: RefCell<Option<Fallo>>,
    lleno: bool,
    libre: bool,
    parado: bool,
    errores_rx: AtomicU64,
    errores_tx: AtomicU64,
}

impl Usb {
    /// Toma la interfaz del WiFi y localiza sus puntos bulk.
    pub fn nuevo(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let Some(i) = interfaces.iter().find(|i| {
            i.alternativa == 0 && i.punto(TipoPunto::Bulk, true).is_some() && i.punto(TipoPunto::Bulk, false).is_some()
        }) else {
            return Err(Fallo::protocolo("el aparato no tiene una interfaz con puntos bulk de entrada y salida"));
        };
        let numero = i.numero;
        let entrada = i.punto(TipoPunto::Bulk, true).map(|p| p.direccion);
        let salidas: Vec<Salida> = i
            .puntos
            .iter()
            .filter(|p| p.tipo == TipoPunto::Bulk && !p.es_entrada())
            .take(3)
            .map(|p| Salida { punto: p.direccion, paquete: usize::from(p.paquete_maximo).max(8), pendientes: Vec::new() })
            .collect();
        let Some(entrada) = entrada else {
            return Err(Fallo::protocolo("el aparato no tiene punto bulk de entrada"));
        };
        aparato.tomar_interfaz(numero)?;
        aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
        Ok(Usb {
            aparato,
            avisos,
            entrada,
            salidas,
            lecturas: Vec::new(),
            error: RefCell::new(None),
            lleno: false,
            libre: false,
            parado: true,
            errores_rx: AtomicU64::new(0),
            errores_tx: AtomicU64::new(0),
        })
    }

    /// Para el diagnóstico: a qué velocidad quedó.
    pub fn velocidad(&self) -> Velocidad {
        self.aparato.velocidad()
    }

    fn anotar(&self, f: Fallo) {
        let mut e = self.error.borrow_mut();
        if e.is_none() {
            *e = Some(f);
        }
    }

    fn leer<const N: usize>(&self, r: u16) -> [u8; N] {
        let mut b = [0u8; N];
        let pedido = Pedido {
            tipo: tipo::HACIA_EL_EQUIPO | tipo::FABRICANTE | tipo::APARATO,
            pedido: PEDIDO_REGISTRO,
            valor: r,
            indice: 0,
        };
        match self.aparato.control_entrada(pedido, &mut b, PLAZO_MS) {
            Ok(n) if n == N => {}
            Ok(n) => self.anotar(Fallo::protocolo(alloc::format!("leer el registro {:#06x}: llegaron {} de {} bytes", r, n, N))),
            Err(f) => self.anotar(f.en(&alloc::format!("leer el registro {:#06x}", r))),
        }
        b
    }

    fn escribir(&self, r: u16, datos: &[u8]) {
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: PEDIDO_REGISTRO, valor: r, indice: 0 };
        if let Err(f) = self.aparato.control_salida(pedido, datos, PLAZO_MS) {
            self.anotar(f.en(&alloc::format!("escribir el registro {:#06x}", r)));
        }
    }

    /// Qué salida lleva cada cola según cuántas haya.
    fn salida(&self, cola: Cola) -> usize {
        match (self.salidas.len(), cola) {
            (3, Cola::Vo | Cola::Vi) => 1,
            (3, Cola::Be | Cola::Bk) => 2,
            (2, Cola::Be | Cola::Bk) => 1,
            _ => 0,
        }
    }

    fn poner_lectura(&mut self) {
        match self.aparato.encolar(self.entrada, Transferencia::Leer(TAMANO_LECTURA), &self.avisos, AVISO_RX) {
            Ok(id) => self.lecturas.push(id),
            Err(f) => self.anotar(f.en("poner una lectura")),
        }
    }

    fn recoger_rx(&mut self, id: u64, rx: &mut Vec<Recibido>) {
        let Some(i) = self.lecturas.iter().position(|l| *l == id) else { return };
        match self.aparato.recoger(id) {
            Ok(t) => {
                self.lecturas.swap_remove(i);
                let mut datos = t.datos;
                datos.truncate(t.largo);
                if !datos.is_empty() {
                    rx.push(Recibido::Bloque(datos));
                }
                if !self.parado {
                    self.poner_lectura();
                }
            }
            Err(f) if f.causa == Causa::Lleno => {}
            Err(f) => {
                self.lecturas.swap_remove(i);
                self.errores_rx.fetch_add(1, Ordering::Relaxed);
                if !self.aparato.ausente() && !self.parado {
                    // Un punto detenido no vuelve solo: se despeja antes de seguir.
                    if let Err(d) = self.aparato.despejar(self.entrada) {
                        self.anotar(d.en("despejar la entrada"));
                    }
                    self.poner_lectura();
                }
                let _ = f;
            }
        }
    }

    fn recoger_tx(&mut self, id: u64) {
        for s in &mut self.salidas {
            let Some(i) = s.pendientes.iter().position(|p| *p == id) else { continue };
            match self.aparato.recoger(id) {
                Ok(_) => {
                    s.pendientes.swap_remove(i);
                }
                Err(f) if f.causa == Causa::Lleno => return,
                Err(_) => {
                    s.pendientes.swap_remove(i);
                    self.errores_tx.fetch_add(1, Ordering::Relaxed);
                    let _ = self.aparato.despejar(s.punto);
                }
            }
            if self.lleno && s.pendientes.len() < TOPE_ENVIOS / 2 {
                self.lleno = false;
                self.libre = true;
            }
            return;
        }
    }
}

impl Bus for Usb {
    fn tipo(&self) -> TipoBus {
        TipoBus::Usb
    }

    fn leer8(&self, r: u16) -> u8 {
        self.leer::<1>(r)[0]
    }

    fn leer16(&self, r: u16) -> u16 {
        u16::from_le_bytes(self.leer(r))
    }

    fn leer32(&self, r: u16) -> u32 {
        u32::from_le_bytes(self.leer(r))
    }

    fn escribir8(&self, r: u16, v: u8) {
        self.escribir(r, &[v]);
    }

    fn escribir16(&self, r: u16, v: u16) {
        self.escribir(r, &v.to_le_bytes());
    }

    fn escribir32(&self, r: u16, v: u32) {
        self.escribir(r, &v.to_le_bytes());
    }

    fn escribir_bloque(&self, r: u16, datos: &[u8]) -> Result<(), Fallo> {
        for (i, trozo) in datos.chunks(TROZO).enumerate() {
            let donde = r.saturating_add(u16::try_from(i.saturating_mul(TROZO)).unwrap_or(u16::MAX));
            self.escribir(donde, trozo);
        }
        match self.tomar_error() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    fn tomar_error(&self) -> Option<Fallo> {
        self.error.borrow_mut().take()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn salidas(&self) -> u8 {
        self.salidas.len() as u8
    }

    fn renacer(&mut self) -> Result<(), Fallo> {
        self.aparato.reiniciar()
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.parado = false;
        while self.lecturas.len() < LECTURAS {
            let antes = self.lecturas.len();
            self.poner_lectura();
            if self.lecturas.len() == antes {
                return Err(self.tomar_error().unwrap_or_else(|| Fallo::protocolo("no se pudo poner una lectura")));
            }
        }
        Ok(())
    }

    fn parar(&mut self) {
        self.parado = true;
        let _ = self.aparato.cancelar(self.entrada);
        for s in &mut self.salidas {
            let _ = self.aparato.cancelar(s.punto);
        }
        // Las canceladas ya no se esperan; sus avisos no encontrarán a nadie.
        for id in self.lecturas.drain(..) {
            let _ = self.aparato.recoger(id);
        }
        for s in &mut self.salidas {
            for id in s.pendientes.drain(..) {
                let _ = self.aparato.recoger(id);
            }
        }
        self.lleno = false;
    }

    fn enviar(&mut self, cola: Cola, desc: &[u32], trama: &[u8]) -> Result<(), ErrorTx> {
        if self.parado {
            return Err(ErrorTx::Suspendido);
        }
        if self.aparato.ausente() {
            return Err(ErrorTx::Ausente);
        }
        let n = self.salida(cola);
        let Some(s) = self.salidas.get_mut(n) else { return Err(ErrorTx::Ausente) };
        if s.pendientes.len() >= TOPE_ENVIOS {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        let largo = desc.len().saturating_mul(4).saturating_add(trama.len());
        let mut b = vec![0u8; 0];
        b.reserve_exact(largo);
        for p in desc {
            b.extend_from_slice(&p.to_le_bytes());
        }
        b.extend_from_slice(trama);
        let cero = largo % s.paquete == 0;
        match self.aparato.encolar(s.punto, Transferencia::Escribir(b, cero), &self.avisos, AVISO_TX) {
            Ok(id) => {
                s.pendientes.push(id);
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

    fn atender(&mut self, numero: u32, paquete: &Paquete, rx: &mut Vec<Recibido>) {
        match numero {
            AVISO_RX => self.recoger_rx(paquete.datos[0], rx),
            AVISO_TX => self.recoger_tx(paquete.datos[0]),
            _ => {}
        }
    }

    fn en_vuelo(&mut self) -> bool {
        let envios: Vec<u64> = self.salidas.iter().flat_map(|s| s.pendientes.iter().copied()).collect();
        for id in envios {
            self.recoger_tx(id);
        }
        self.salidas.iter().any(|s| !s.pendientes.is_empty())
    }

    fn hay_lugar(&mut self) -> bool {
        core::mem::take(&mut self.libre)
    }

    fn revisar(&mut self, rx: &mut Vec<Recibido>) {
        // Un aviso perdido dejaría una lectura o un envío sin recoger.
        for id in self.lecturas.clone() {
            self.recoger_rx(id, rx);
        }
        let envios: Vec<u64> = self.salidas.iter().flat_map(|s| s.pendientes.iter().copied()).collect();
        for id in envios {
            self.recoger_tx(id);
        }
        while !self.parado && !self.aparato.ausente() && self.lecturas.len() < LECTURAS {
            let antes = self.lecturas.len();
            self.poner_lectura();
            if self.lecturas.len() == antes {
                break;
            }
        }
    }

    fn errores(&self) -> (u64, u64) {
        (self.errores_rx.load(Ordering::Relaxed), self.errores_tx.load(Ordering::Relaxed))
    }
}
