//! La retransmisión mejorada (ERTM) y el modo de flujo continuo de L2CAP
//! (volumen 3, parte A, 8): tramas numeradas módulo 64 con campo de control de
//! 16 bits. Aquí no se arman cabeceras ni CRC: solo control y carga.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::datos::juntar;

const RETRANSMISION_NS: i64 = 2_000_000_000;
const MONITOR_NS: i64 = 12_000_000_000;
/// Segmentos que esperan turno: más es que el otro no recibe.
const MAX_PENDIENTES: usize = 256;

const SIN_PARTIR: u16 = 0;
const INICIO: u16 = 1;
const FIN: u16 = 2;
const SIGUE: u16 = 3;

/// Funciones de las tramas de supervisión.
const RR: u16 = 0;
const REJ: u16 = 1;
const RNR: u16 = 2;
const SREJ: u16 = 3;

const SUPERVISION: u16 = 0x0001;
const POLL: u16 = 0x0010;
const FINAL: u16 = 0x0080;

/// Una trama por mandar: campo de control y lo que lleva detrás.
pub type Trama = (u16, Vec<u8>);

struct Enviada {
    numero: u8,
    sar: u16,
    carga: Vec<u8>,
    intentos: u8,
}

pub struct Ertm {
    continuo: bool,
    /// Lo que admite el otro.
    ventana: usize,
    max_envios: u8,
    mps: usize,
    proximo: u8,
    pendientes: VecDeque<(u16, Vec<u8>)>,
    sin_acuse: VecDeque<Enviada>,
    otro_ocupado: bool,
    esperado: u8,
    rechazo_enviado: bool,
    sdu: Vec<u8>,
    largo_sdu: usize,
    mtu: usize,
    reenviar_en: Option<i64>,
    /// Esperando la respuesta a un sondeo.
    sondeando: Option<i64>,
    sondeos: u8,
}

/// Lo que dejó una trama recibida.
#[derive(Default)]
pub struct Recibido {
    pub sdu: Option<Vec<u8>>,
    pub tramas: Vec<Trama>,
    /// El enlace no se sostiene: hay que cerrar el canal.
    pub roto: bool,
}

fn numero_de_supervision(funcion: u16, pedido: u8) -> u16 {
    SUPERVISION | funcion << 2 | u16::from(pedido) << 8
}

impl Ertm {
    pub fn nuevo(continuo: bool, ventana: u8, max_envios: u8, mps: u16, mtu: u16) -> Ertm {
        Ertm {
            continuo,
            ventana: usize::from(ventana.clamp(1, 63)),
            max_envios,
            mps: usize::from(mps.max(48)),
            proximo: 0,
            pendientes: VecDeque::new(),
            sin_acuse: VecDeque::new(),
            otro_ocupado: false,
            esperado: 0,
            rechazo_enviado: false,
            sdu: Vec::new(),
            largo_sdu: 0,
            mtu: usize::from(mtu),
            reenviar_en: None,
            sondeando: None,
            sondeos: 0,
        }
    }

    /// Parte una SDU y la pone en turno; `false` si la cola está llena.
    pub fn agregar(&mut self, sdu: &[u8]) -> bool {
        if self.pendientes.len() >= MAX_PENDIENTES {
            return false;
        }
        if sdu.len() <= self.mps {
            self.pendientes.push_back((SIN_PARTIR, sdu.to_vec()));
            return true;
        }
        let primero = self.mps.saturating_sub(2);
        let (inicio, resto) = sdu.split_at(primero);
        self.pendientes.push_back((INICIO, juntar(&[&(sdu.len() as u16).to_le_bytes(), inicio])));
        let n = resto.chunks(self.mps).count();
        for (i, trozo) in resto.chunks(self.mps).enumerate() {
            self.pendientes.push_back((if i + 1 == n { FIN } else { SIGUE }, trozo.to_vec()));
        }
        true
    }

    fn trama_i(&self, numero: u8, sar: u16, carga: &[u8]) -> Trama {
        let control = u16::from(numero) << 1 | u16::from(self.esperado) << 8 | sar << 14;
        (control, carga.to_vec())
    }

    /// Lo que se puede mandar ya.
    pub fn salida(&mut self, ahora: i64) -> Vec<Trama> {
        let mut tramas = Vec::new();
        if self.continuo {
            while let Some((sar, carga)) = self.pendientes.pop_front() {
                let numero = self.proximo;
                self.proximo = (self.proximo + 1) & 63;
                let control = u16::from(numero) << 1 | sar << 14;
                tramas.push((control, carga));
            }
            return tramas;
        }
        while !self.otro_ocupado && self.sondeando.is_none() && self.sin_acuse.len() < self.ventana {
            let Some((sar, carga)) = self.pendientes.pop_front() else { break };
            let numero = self.proximo;
            self.proximo = (self.proximo + 1) & 63;
            tramas.push(self.trama_i(numero, sar, &carga));
            self.sin_acuse.push_back(Enviada { numero, sar, carga, intentos: 1 });
            if self.reenviar_en.is_none() {
                self.reenviar_en = Some(ahora.saturating_add(RETRANSMISION_NS));
            }
        }
        tramas
    }

    /// Da por recibidas las anteriores a `pedido`.
    fn acusar(&mut self, pedido: u8, ahora: i64) {
        let Some(primera) = self.sin_acuse.front() else { return };
        let n = usize::from(pedido.wrapping_sub(primera.numero) & 63);
        if n == 0 || n > self.sin_acuse.len() {
            return;
        }
        self.sin_acuse.drain(..n);
        self.reenviar_en = (!self.sin_acuse.is_empty()).then(|| ahora.saturating_add(RETRANSMISION_NS));
    }

    /// Vuelve a mandar todo lo que no tiene acuse.
    fn reenviar(&mut self, solo: Option<u8>, ahora: i64, r: &mut Recibido) {
        let mut tramas = Vec::new();
        for i in 0..self.sin_acuse.len() {
            let Some(e) = self.sin_acuse.get(i) else { break };
            if solo.is_some_and(|n| n != e.numero) {
                continue;
            }
            if self.max_envios != 0 && e.intentos >= self.max_envios.saturating_add(1) {
                r.roto = true;
                return;
            }
            tramas.push(self.trama_i(e.numero, e.sar, &e.carga));
            if let Some(e) = self.sin_acuse.get_mut(i) {
                e.intentos = e.intentos.saturating_add(1);
            }
        }
        if !tramas.is_empty() {
            self.reenviar_en = Some(ahora.saturating_add(RETRANSMISION_NS));
            r.tramas.extend(tramas);
        }
    }

    pub fn recibir(&mut self, control: u16, carga: &[u8], ahora: i64) -> Recibido {
        let mut r = Recibido::default();
        if control & SUPERVISION == 0 {
            let numero = (control >> 1) as u8 & 63;
            if self.continuo {
                // Un hueco tira la SDU a medias y se sigue.
                if numero != self.esperado {
                    self.sdu.clear();
                    self.largo_sdu = 0;
                }
                self.esperado = (numero + 1) & 63;
                self.juntar(control >> 14, carga, &mut r);
                return r;
            }
            self.acusar((control >> 8) as u8 & 63, ahora);
            if numero == self.esperado {
                self.esperado = (self.esperado + 1) & 63;
                self.rechazo_enviado = false;
                self.juntar(control >> 14, carga, &mut r);
                r.tramas = self.salida(ahora);
                // Sin datos propios que lleven el acuse, va solo.
                if r.tramas.is_empty() {
                    r.tramas.push((numero_de_supervision(RR, self.esperado), Vec::new()));
                }
            } else if !self.rechazo_enviado {
                self.rechazo_enviado = true;
                r.tramas.push((numero_de_supervision(REJ, self.esperado), Vec::new()));
            }
            return r;
        }
        if self.continuo {
            return r;
        }
        let pedido = (control >> 8) as u8 & 63;
        let funcion = (control >> 2) & 3;
        self.otro_ocupado = funcion == RNR;
        if funcion != SREJ {
            self.acusar(pedido, ahora);
        }
        if control & FINAL != 0 && self.sondeando.is_some() {
            self.sondeando = None;
            self.sondeos = 0;
            self.reenviar(None, ahora, &mut r);
        } else if funcion == REJ {
            self.reenviar(None, ahora, &mut r);
        } else if funcion == SREJ {
            self.reenviar(Some(pedido), ahora, &mut r);
        }
        if control & POLL != 0 {
            r.tramas.push((numero_de_supervision(RR, self.esperado) | FINAL, Vec::new()));
        }
        r.tramas.extend(self.salida(ahora));
        r
    }

    fn juntar(&mut self, sar: u16, carga: &[u8], r: &mut Recibido) {
        match sar {
            SIN_PARTIR => r.sdu = Some(carga.to_vec()),
            INICIO => {
                let Some((largo, resto)) = carga.split_first_chunk::<2>() else { return };
                self.largo_sdu = usize::from(u16::from_le_bytes(*largo));
                self.sdu = resto.to_vec();
                if self.largo_sdu > self.mtu {
                    r.roto = true;
                }
            }
            _ => {
                if self.largo_sdu == 0 {
                    return;
                }
                self.sdu.extend_from_slice(carga);
                if self.sdu.len() > self.largo_sdu {
                    r.roto = true;
                } else if sar == FIN {
                    if self.sdu.len() == self.largo_sdu {
                        r.sdu = Some(core::mem::take(&mut self.sdu));
                    }
                    self.largo_sdu = 0;
                }
            }
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.sondeando.or(self.reenviar_en)
    }

    pub fn tic(&mut self, ahora: i64) -> Recibido {
        let mut r = Recibido::default();
        let vencio = self.plazo().is_some_and(|p| ahora >= p);
        if !vencio {
            return r;
        }
        // Se pregunta al otro por dónde va antes de repetir.
        self.sondeos = self.sondeos.saturating_add(1);
        if self.max_envios != 0 && self.sondeos > self.max_envios {
            r.roto = true;
            return r;
        }
        self.reenviar_en = None;
        self.sondeando = Some(ahora.saturating_add(MONITOR_NS));
        r.tramas.push((numero_de_supervision(RR, self.esperado) | POLL, Vec::new()));
        r
    }
}

/// El FCS de L2CAP: CRC-16 con polinomio x^16+x^15+x^2+1, desde cero.
pub fn fcs(partes: &[&[u8]]) -> u16 {
    let mut c = 0u16;
    for &b in partes.iter().flat_map(|p| p.iter()) {
        c ^= u16::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xa001 } else { c >> 1 };
        }
    }
    c
}
