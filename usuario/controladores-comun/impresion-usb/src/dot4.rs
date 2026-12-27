//! IEEE 1284.4: el transporte por paquetes y créditos de las impresoras con varias
//! funciones (protocolo 3 de la clase). Aquí solo está el protocolo, sin entrada ni
//! salida: se le da lo que llegó y deja en una cola lo que hay que mandar. Se usa
//! un solo canal, el de imprimir («PRINT»).
//!
//! Cabecera de 6 bytes: enchufe primario y secundario, largo total (alto primero),
//! crédito y control. El canal 0/0 lleva las órdenes; la respuesta es la orden con
//! el bit 7. Formatos cotejados con `io/hpmud/dot4.c` y `dot4.h` de HPLIP (ver I-108).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};

const CABECERA: usize = 6;
/// El paquete mayor que se ofrece en cada sentido.
const PAQUETE: u16 = 4096;
/// Créditos que se le dan al aparato de cada vez.
const CONCEDIDOS: u16 = 8;
const REVISION: u8 = 0x20;
/// Lo que se espera una respuesta antes de darla por perdida.
const PLAZO_ORDEN: Duracion = Duracion::desde_s(5);
/// Cada cuánto, como mucho, se le pide crédito.
const ENTRE_PEDIDOS: Duracion = Duracion::desde_ms(100);

const INICIAR: u8 = 0;
const ABRIR: u8 = 1;
const CERRAR: u8 = 2;
const CREDITO: u8 = 3;
const PEDIR_CREDITO: u8 = 4;
const BUSCAR_ENCHUFE: u8 = 9;
const ERROR: u8 = 0x7F;
const RESPUESTA: u8 = 0x80;

fn paquete(primario: u8, secundario: u8, credito: u8, datos: &[u8]) -> Vec<u8> {
    let largo = CABECERA.saturating_add(datos.len()).min(usize::from(u16::MAX)) as u16;
    let [alto, bajo] = largo.to_be_bytes();
    let mut v = Vec::with_capacity(usize::from(largo));
    v.extend_from_slice(&[primario, secundario, alto, bajo, credito, 0]);
    v.extend_from_slice(datos);
    v
}

/// Una orden: con un crédito de transacción para su respuesta.
fn orden(datos: &[u8]) -> Vec<u8> {
    paquete(0, 0, 1, datos)
}

fn corto(d: &[u8], en: usize) -> u16 {
    d.get(en..en.saturating_add(2)).and_then(|b| b.try_into().ok()).map_or(0, u16::from_be_bytes)
}

#[derive(Default)]
pub struct Dot4 {
    /// Lo que llegó y todavía no completa un paquete.
    entrada: Vec<u8>,
    /// Paquetes de órdenes que hay que mandar.
    pub salida: VecDeque<Vec<u8>>,
    enchufe: u8,
    listo: bool,
    /// Datos que caben en un paquete hacia el aparato.
    cabida: usize,
    /// Paquetes de datos que se pueden mandar y que el aparato puede mandar.
    credito_ida: u32,
    credito_vuelta: u32,
    /// La orden propia sin respuesta (solo puede haber una) y cuándo salió.
    esperando: Option<(u8, Instante)>,
    pedido: Option<Instante>,
    fallo: Option<String>,
}

impl Dot4 {
    /// Con el `Init` ya encolado.
    pub fn nuevo() -> Dot4 {
        let mut d = Dot4::default();
        d.pedir(INICIAR, &[INICIAR, REVISION]);
        d
    }

    fn pedir(&mut self, cual: u8, datos: &[u8]) {
        self.esperando = Some((cual, Instante::ahora().mas(PLAZO_ORDEN)));
        self.salida.push_back(orden(datos));
    }

    pub fn listo(&self) -> bool {
        self.listo
    }

    pub fn fallo(&self) -> Option<&str> {
        self.fallo.as_deref()
    }

    pub fn describir(&self) -> String {
        format!(
            "1284.4: enchufe {}, paquetes de {} bytes, créditos {} de ida y {} de vuelta",
            self.enchufe, self.cabida, self.credito_ida, self.credito_vuelta
        )
    }

    /// Cuántos paquetes de datos se pueden mandar y cuánto cabe en cada uno.
    pub fn puede(&self) -> (u32, usize) {
        if self.listo { (self.credito_ida, self.cabida) } else { (0, 0) }
    }

    /// Un paquete de datos, gastando un crédito.
    pub fn datos(&mut self, datos: &[u8]) -> Vec<u8> {
        self.credito_ida = self.credito_ida.saturating_sub(1);
        paquete(self.enchufe, self.enchufe, 0, datos)
    }

    fn libre(&self) -> bool {
        self.esperando.is_none_or(|(_, limite)| limite.vencido())
    }

    /// Sin crédito de ida y sin nada en curso: conviene pedirlo.
    pub fn puede_pedir_credito(&self) -> bool {
        self.listo && self.credito_ida == 0 && self.libre() && self.pedido.is_none_or(|p| p.vencido())
    }

    pub fn pedir_credito(&mut self) {
        if self.puede_pedir_credito() {
            self.pedido = Some(Instante::ahora().mas(ENTRE_PEDIDOS));
            let e = self.enchufe;
            self.pedir(PEDIR_CREDITO, &[PEDIR_CREDITO, e, e, 0xFF, 0xFF]);
        }
    }

    /// Le da crédito para contestar cuando le queda poco.
    fn conceder(&mut self) {
        if self.listo && self.credito_vuelta < 2 && self.libre() {
            let e = self.enchufe;
            let [alto, bajo] = CONCEDIDOS.to_be_bytes();
            self.pedir(CREDITO, &[CREDITO, e, e, alto, bajo]);
        }
    }

    /// Bytes recién llegados; los datos del canal van a `destino`.
    pub fn recibir(&mut self, datos: &[u8], destino: &mut VecDeque<u8>) {
        if self.fallo.is_some() {
            return;
        }
        self.entrada.extend_from_slice(datos);
        loop {
            let Some(&[primario, secundario, a, b, credito, _]) = self.entrada.get(..CABECERA) else { break };
            let largo = usize::from(u16::from_be_bytes([a, b]));
            if largo < CABECERA || largo > usize::from(u16::MAX) {
                self.fallo = Some(format!("un paquete 1284.4 de {} bytes", largo));
                self.entrada.clear();
                return;
            }
            if self.entrada.len() < largo {
                break;
            }
            let cuerpo: Vec<u8> = self.entrada.drain(..largo).skip(CABECERA).collect();
            if primario == 0 && secundario == 0 {
                self.atender(&cuerpo);
            } else if primario == self.enchufe && secundario == self.enchufe && self.listo {
                destino.extend(cuerpo);
                // El crédito que viene a cuestas es para mandar.
                self.credito_ida = self.credito_ida.saturating_add(u32::from(credito));
                self.credito_vuelta = self.credito_vuelta.saturating_sub(1);
                self.conceder();
            }
        }
    }

    fn atender(&mut self, c: &[u8]) {
        let Some(&cual) = c.first() else { return };
        let (p, s) = (c.get(1).copied().unwrap_or(0), c.get(2).copied().unwrap_or(0));
        if cual & RESPUESTA == 0 {
            match cual {
                CREDITO => {
                    self.credito_ida = self.credito_ida.saturating_add(u32::from(corto(c, 3)));
                    self.salida.push_back(orden(&[CREDITO | RESPUESTA, 0, p, s]));
                }
                PEDIR_CREDITO => self.salida.push_back(orden(&[PEDIR_CREDITO | RESPUESTA, 0, p, s, 0, 0])),
                CERRAR => {
                    self.salida.push_back(orden(&[CERRAR | RESPUESTA, 0, p, s]));
                    self.listo = false;
                    self.fallo = Some(String::from("la impresora cerró el canal 1284.4"));
                }
                ERROR => {
                    let motivo = c.get(3).copied().unwrap_or(0);
                    self.fallo = Some(format!("la impresora dio el error 1284.4 {:#04x}", motivo));
                }
                _ => self.salida.push_back(orden(&[cual | RESPUESTA, 1])),
            }
            return;
        }
        let cual = cual & !RESPUESTA;
        if self.esperando.map(|(x, _)| x) != Some(cual) {
            return;
        }
        self.esperando = None;
        let resultado = c.get(1).copied().unwrap_or(0xFF);
        if resultado != 0 {
            // Un rechazo de crédito no rompe el canal.
            if cual != PEDIR_CREDITO {
                self.fallo = Some(format!("la impresora rechazó la orden 1284.4 {} con {:#04x}", cual, resultado));
            }
            return;
        }
        match cual {
            INICIAR => {
                let mut pide = alloc::vec![BUSCAR_ENCHUFE];
                pide.extend_from_slice(b"PRINT");
                self.pedir(BUSCAR_ENCHUFE, &pide);
            }
            BUSCAR_ENCHUFE => {
                self.enchufe = c.get(2).copied().unwrap_or(0);
                if self.enchufe == 0 {
                    self.fallo = Some(String::from("la impresora no tiene canal de imprimir en 1284.4"));
                    return;
                }
                let [alto, bajo] = PAQUETE.to_be_bytes();
                let e = self.enchufe;
                self.pedir(ABRIR, &[ABRIR, e, e, alto, bajo, alto, bajo, 0xFF, 0xFF]);
            }
            ABRIR => {
                // resultado, enchufes, tamaños (ida y vuelta), crédito máximo y crédito.
                let ida = usize::from(corto(c, 4).min(PAQUETE));
                if ida <= CABECERA {
                    self.fallo = Some(String::from("la impresora no da tamaño de paquete en 1284.4"));
                    return;
                }
                self.cabida = ida.saturating_sub(CABECERA);
                self.credito_ida = u32::from(corto(c, 10));
                self.listo = true;
                self.conceder();
            }
            CREDITO => self.credito_vuelta = self.credito_vuelta.saturating_add(u32::from(CONCEDIDOS)),
            PEDIR_CREDITO => self.credito_ida = self.credito_ida.saturating_add(u32::from(corto(c, 4))),
            _ => {}
        }
    }
}
