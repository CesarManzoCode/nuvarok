//! AVRCP 1.6 sobre AVCTP (PSM 0x0017): las teclas del aparato (reproducir,
//! pausa, saltar…) y el volumen absoluto, en los dos sentidos.

use alloc::format;
use alloc::vec::Vec;

use bluetooth_pila::datos::Direccion;
use bluetooth_pila::l2cap::{IdCanal, Modo, Nivel, Opciones};

use crate::perfil::Contexto;

pub const PSM: u16 = 0x0017;
/// Identificador de perfil de AVCTP: A/V Remote Control.
const PERFIL: u16 = 0x110e;
const EMPRESA: [u8; 3] = [0x00, 0x19, 0x58];
const PLAZO: i64 = 3_000_000_000;

/// Tipos y códigos de AV/C.
const CONTROL: u8 = 0x0;
const ESTADO: u8 = 0x1;
const NOTIFICAR: u8 = 0x3;
const NO_IMPLEMENTADO: u8 = 0x8;
const ACEPTADO: u8 = 0x9;
const RECHAZADO: u8 = 0xa;
const ESTABLE: u8 = 0xc;
const CAMBIADO: u8 = 0xd;
const PROVISIONAL: u8 = 0xf;
const DEPENDIENTE: u8 = 0x00;
const UNIDAD: u8 = 0x30;
const SUBUNIDAD: u8 = 0x31;
const TECLA: u8 = 0x7c;
/// Subunidad panel.
const PANEL: u8 = 0x48;

const CAPACIDADES: u8 = 0x10;
const REGISTRAR: u8 = 0x31;
const ESTADO_REPRODUCCION: u8 = 0x30;
const VOLUMEN_ABSOLUTO: u8 = 0x50;
const EVENTO_ESTADO: u8 = 0x01;
const EVENTO_VOLUMEN: u8 = 0x0d;

/// Las teclas que se entienden (operation_id de AV/C) y el bit de cada una en
/// el informe HID que se publica.
pub const TECLAS: [u8; 10] = [0x44, 0x45, 0x46, 0x4b, 0x4c, 0x49, 0x48, 0x41, 0x42, 0x43];

pub enum Novedad {
    /// Bits de las teclas apretadas, en el orden de `TECLAS`.
    Teclas(u16),
    /// El volumen que puso el otro (0..=127): el teléfono, si somos receptores.
    Volumen(u8),
}

pub fn opciones() -> Opciones {
    Opciones { mtu: 672, modo: Modo::Basico, nivel: Nivel::Cifrado }
}

#[derive(Default)]
pub struct Avrcp {
    pub canal: Option<IdCanal>,
    etiqueta: u8,
    apretadas: u16,
    /// El otro tiene volumen absoluto (contestó a nuestro registro).
    pub volumen_absoluto: bool,
    /// El volumen que se le quiere poner, si todavía no se mandó.
    por_poner: Option<u8>,
    volumen: u8,
    /// Etiqueta con la que registró el aviso de volumen (somos receptores).
    registro_volumen: Option<u8>,
    esperando: Option<i64>,
    pub reproduciendo: bool,
    registro_estado: Option<u8>,
}

impl Avrcp {
    pub fn abrir(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.canal.is_none()
            && let Err(t) = ctx.pila.abrir_canal(d, PSM, opciones(), ctx.ahora)
        {
            ctx.avisos.push(format!("{d}: no se abrió el control remoto (AVCTP): {t}"));
        }
    }

    /// `true` si el canal se toma (si ya había uno, se cierra el nuevo).
    pub fn canal_abierto(&mut self, ctx: &mut Contexto, id: IdCanal, entrante: bool) {
        if self.canal.is_some() {
            ctx.pila.cerrar(id, ctx.ahora);
            return;
        }
        self.canal = Some(id);
        if !entrante {
            self.preguntar_volumen(ctx);
        }
    }

    pub fn cerrado(&mut self) {
        *self = Avrcp::default();
    }

    fn enviar(&self, ctx: &mut Contexto, etiqueta: u8, respuesta: bool, avc: &[u8]) {
        let Some(c) = self.canal else { return };
        let mut v = Vec::from([etiqueta << 4 | u8::from(respuesta) << 1]);
        v.extend_from_slice(&PERFIL.to_be_bytes());
        v.extend_from_slice(avc);
        let _ = ctx.pila.enviar(c, &v, ctx.ahora);
    }

    /// Una orden dependiente del fabricante (Bluetooth SIG) en un solo paquete.
    fn pdu(&self, ctx: &mut Contexto, etiqueta: u8, respuesta: bool, ctype: u8, pdu: u8, datos: &[u8]) {
        let mut v = Vec::from([ctype, PANEL, DEPENDIENTE]);
        v.extend_from_slice(&EMPRESA);
        v.extend_from_slice(&[pdu, 0]);
        v.extend_from_slice(&(datos.len() as u16).to_be_bytes());
        v.extend_from_slice(datos);
        self.enviar(ctx, etiqueta, respuesta, &v);
    }

    fn nueva_etiqueta(&mut self) -> u8 {
        self.etiqueta = (self.etiqueta + 1) & 0x0f;
        self.etiqueta
    }

    /// Pide que avise de sus cambios de volumen; de paso se sabe si lo tiene.
    fn preguntar_volumen(&mut self, ctx: &mut Contexto) {
        let e = self.nueva_etiqueta();
        self.pdu(ctx, e, false, NOTIFICAR, REGISTRAR, &[EVENTO_VOLUMEN, 0, 0, 0, 0]);
    }

    /// Pone el volumen del aparato (0..=127).
    pub fn poner_volumen(&mut self, ctx: &mut Contexto, volumen: u8) {
        self.por_poner = Some(volumen.min(127));
        self.volcar_volumen(ctx);
    }

    fn volcar_volumen(&mut self, ctx: &mut Contexto) {
        if self.esperando.is_none()
            && let Some(v) = self.por_poner.take()
        {
            let e = self.nueva_etiqueta();
            self.pdu(ctx, e, false, CONTROL, VOLUMEN_ABSOLUTO, &[v]);
            self.esperando = Some(ctx.ahora.saturating_add(PLAZO));
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.esperando
    }

    pub fn tic(&mut self, ctx: &mut Contexto) {
        if self.esperando.is_some_and(|t| ctx.ahora >= t) {
            self.esperando = None;
            self.volcar_volumen(ctx);
        }
    }

    /// Cambió si algo suena: se avisa a quien lo pidió.
    pub fn reproduccion(&mut self, ctx: &mut Contexto, si: bool) {
        if self.reproduciendo == si {
            return;
        }
        self.reproduciendo = si;
        if let Some(e) = self.registro_estado.take() {
            self.pdu(ctx, e, true, CAMBIADO, REGISTRAR, &[EVENTO_ESTADO, if si { 1 } else { 2 }]);
        }
    }

    pub fn datos(&mut self, ctx: &mut Contexto, datos: &[u8]) -> Option<Novedad> {
        let [cabeza, alto, bajo, avc @ ..] = datos else { return None };
        let (etiqueta, paquete, es_respuesta) = (cabeza >> 4, cabeza >> 2 & 3, cabeza & 2 != 0);
        // Solo mensajes enteros: lo que aquí se habla no se parte.
        if paquete != 0 || u16::from_be_bytes([*alto, *bajo]) != PERFIL {
            return None;
        }
        let [ctype, subunidad, codigo, resto @ ..] = avc else { return None };
        match *codigo {
            TECLA if !es_respuesta => {
                let &op = resto.first()?;
                let soltada = op & 0x80 != 0;
                let Some(bit) = TECLAS.iter().position(|&t| t == op & 0x7f) else {
                    self.enviar(ctx, etiqueta, true, &[&[NO_IMPLEMENTADO, *subunidad, TECLA], resto].concat());
                    return None;
                };
                self.enviar(ctx, etiqueta, true, &[&[ACEPTADO, *subunidad, TECLA], resto].concat());
                let antes = self.apretadas;
                if soltada {
                    self.apretadas &= !(1 << bit);
                } else {
                    self.apretadas |= 1 << bit;
                }
                (antes != self.apretadas).then_some(Novedad::Teclas(self.apretadas))
            }
            UNIDAD if !es_respuesta => {
                // Unidad de tipo panel, fabricante Bluetooth SIG.
                self.enviar(ctx, etiqueta, true, &[ESTABLE, 0xff, UNIDAD, 0x07, PANEL, EMPRESA[0], EMPRESA[1], EMPRESA[2]]);
                None
            }
            SUBUNIDAD if !es_respuesta => {
                let pagina = resto.first().copied().unwrap_or(0x07);
                self.enviar(ctx, etiqueta, true, &[ESTABLE, 0xff, SUBUNIDAD, pagina, PANEL, 0xff, 0xff, 0xff]);
                None
            }
            DEPENDIENTE => {
                let [a, b, c, pdu, _, l1, l2, params @ ..] = resto else { return None };
                if [*a, *b, *c] != EMPRESA {
                    return None;
                }
                let params = params.get(..usize::from(u16::from_be_bytes([*l1, *l2])))?;
                self.dependiente(ctx, etiqueta, es_respuesta, *ctype, *pdu, params)
            }
            _ => {
                if !es_respuesta {
                    self.enviar(ctx, etiqueta, true, &[&[NO_IMPLEMENTADO, *subunidad, *codigo], resto].concat());
                }
                None
            }
        }
    }

    fn dependiente(&mut self, ctx: &mut Contexto, etiqueta: u8, es_respuesta: bool, ctype: u8, pdu: u8, p: &[u8]) -> Option<Novedad> {
        if es_respuesta {
            match (pdu, ctype) {
                (REGISTRAR, PROVISIONAL | CAMBIADO) => {
                    let [EVENTO_VOLUMEN, v] = p else { return None };
                    self.volumen_absoluto = true;
                    self.volumen = v & 0x7f;
                    if ctype == CAMBIADO {
                        self.preguntar_volumen(ctx);
                    }
                    return Some(Novedad::Volumen(self.volumen));
                }
                (VOLUMEN_ABSOLUTO, _) => {
                    if ctype == ACEPTADO {
                        self.volumen_absoluto = true;
                        self.volumen = p.first().map_or(self.volumen, |v| v & 0x7f);
                    }
                    self.esperando = None;
                    self.volcar_volumen(ctx);
                }
                _ => {}
            }
            return None;
        }
        match (pdu, ctype) {
            (CAPACIDADES, ESTADO) => match p.first() {
                // Empresas: solo la de Bluetooth SIG.
                Some(2) => self.pdu(ctx, etiqueta, true, ESTABLE, pdu, &[2, 1, EMPRESA[0], EMPRESA[1], EMPRESA[2]]),
                Some(3) => self.pdu(ctx, etiqueta, true, ESTABLE, pdu, &[3, 2, EVENTO_ESTADO, EVENTO_VOLUMEN]),
                _ => self.pdu(ctx, etiqueta, true, RECHAZADO, pdu, &[0x01]),
            },
            (REGISTRAR, NOTIFICAR) => match p.first() {
                Some(&EVENTO_ESTADO) => {
                    self.registro_estado = Some(etiqueta);
                    let e = if self.reproduciendo { 1 } else { 2 };
                    self.pdu(ctx, etiqueta, true, PROVISIONAL, pdu, &[EVENTO_ESTADO, e]);
                }
                Some(&EVENTO_VOLUMEN) => {
                    self.registro_volumen = Some(etiqueta);
                    self.pdu(ctx, etiqueta, true, PROVISIONAL, pdu, &[EVENTO_VOLUMEN, self.volumen]);
                }
                // Parámetro inválido.
                _ => self.pdu(ctx, etiqueta, true, RECHAZADO, pdu, &[0x01]),
            },
            (VOLUMEN_ABSOLUTO, CONTROL) => {
                let v = p.first()? & 0x7f;
                self.volumen = v;
                self.pdu(ctx, etiqueta, true, ACEPTADO, pdu, &[v]);
                return Some(Novedad::Volumen(v));
            }
            (ESTADO_REPRODUCCION, ESTADO) => {
                // Largo y posición desconocidos (todo unos) y si suena.
                let mut r = [0xffu8; 9];
                r[8] = if self.reproduciendo { 1 } else { 2 };
                self.pdu(ctx, etiqueta, true, ESTABLE, pdu, &r);
            }
            // Orden inválida.
            _ => self.pdu(ctx, etiqueta, true, RECHAZADO, pdu, &[0x00]),
        }
        None
    }
}
