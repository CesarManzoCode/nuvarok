//! A2DP 1.4 con SBC, como fuente (hacia auriculares y altavoces) y como
//! receptor (lo que manda un teléfono). Una máquina de estados de AVDTP por
//! aparato: un extremo propio cada vez.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::Direccion;
use bluetooth_pila::l2cap::{IdCanal, Modo, Nivel, Opciones};

use super::avdtp::{self, Armador, Mensaje, error, senal, tipo};
use crate::codecs::sbc::{Codificador, Decodificador, Parametros};
use crate::perfil::Contexto;

pub const PSM: u16 = 0x0019;
/// Extremos propios.
const FUENTE: u8 = 1;
const RECEPTOR: u8 = 2;
const PLAZO: i64 = 4_000_000_000;
/// Cuánto audio se deja ir por delante del reloj hacia el aparato.
const ADELANTO: i64 = 60_000_000;
const REINTENTO: i64 = 5_000_000;
/// PCM que se guarda sin codificar como mucho, en muestras.
const MAX_PCM: usize = 48_000;

pub fn opciones() -> Opciones {
    Opciones { mtu: 1024, modo: Modo::Basico, nivel: Nivel::Cifrado }
}

/// Lo que cambió y el dueño tiene que saber.
pub enum Novedad {
    /// Cambiaron los puntos disponibles.
    Puntos,
    /// PCM recibido (modo receptor) con su frecuencia y canales.
    Recibido(Vec<i16>, u32, u8),
    /// La reproducción ya no sirve.
    Averia(String),
}

#[derive(Default)]
pub struct A2dp {
    senal: Option<IdCanal>,
    medios: Option<IdCanal>,
    armador: Armador,
    etiqueta: u8,
    pendiente: Option<(u8, u8, i64)>,
    /// Extremos receptores del otro que faltan por mirar y el que se mira.
    por_mirar: Vec<u8>,
    remoto: u8,
    /// El extremo propio configurado, o 0.
    local: u8,
    config: Option<[u8; 4]>,
    esperando_medios: bool,
    pub corriendo: bool,
    /// Alguien quiere reproducir.
    queremos: bool,
    pub retardo_us: u32,
    // Fuente.
    codificador: Option<Codificador>,
    pcm: VecDeque<i16>,
    reloj: i64,
    /// No volver a intentar antes de esto (faltaban datos o créditos).
    reintento: i64,
    /// Muestras por canal ya mandadas desde que se empezó.
    mandadas: u64,
    secuencia: u16,
    marca: u32,
    pub consumidas: u64,
    pub vacios: u64,
    // Receptor.
    decodificador: Option<Decodificador>,
}

impl A2dp {
    /// Parámetros si hay un camino de audio abierto hacia un receptor suyo.
    pub fn salida(&self) -> Option<Parametros> {
        (self.local == FUENTE && self.medios.is_some()).then(|| self.config.and_then(avdtp::parametros)).flatten()
    }

    /// Parámetros si el otro es la fuente.
    pub fn entrada(&self) -> Option<Parametros> {
        (self.local == RECEPTOR && self.medios.is_some()).then(|| self.config.and_then(avdtp::parametros)).flatten()
    }

    pub fn canal_de(&self, id: IdCanal) -> bool {
        self.senal == Some(id) || self.medios == Some(id)
    }

    pub fn conectado(&self) -> bool {
        self.senal.is_some()
    }

    /// Abre la señalización hacia el aparato (él es un receptor).
    pub fn abrir(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.senal.is_none()
            && let Err(t) = ctx.pila.abrir_canal(d, PSM, opciones(), ctx.ahora)
        {
            ctx.avisos.push(format!("{d}: no se abrió el audio (AVDTP): {t}"));
        }
    }

    fn orden(&mut self, ctx: &mut Contexto, s: u8, cuerpo: &[u8]) {
        let Some(c) = self.senal else { return };
        self.etiqueta = (self.etiqueta + 1) & 0x0f;
        if ctx.pila.enviar(c, &Mensaje::bytes(self.etiqueta, tipo::ORDEN, s, cuerpo), ctx.ahora).is_ok() {
            self.pendiente = Some((self.etiqueta, s, ctx.ahora.saturating_add(PLAZO)));
        }
    }

    fn responder(&self, ctx: &mut Contexto, m: &Mensaje, t: u8, cuerpo: &[u8]) {
        if let Some(c) = self.senal {
            let _ = ctx.pila.enviar(c, &Mensaje::bytes(m.etiqueta, t, m.senal, cuerpo), ctx.ahora);
        }
    }

    pub fn canal_abierto(&mut self, ctx: &mut Contexto, id: IdCanal, entrante: bool) -> Vec<Novedad> {
        if self.senal.is_none() {
            self.senal = Some(id);
            if !entrante {
                self.orden(ctx, senal::DESCUBRIR, &[]);
            }
            return Vec::new();
        }
        // El de medios: el que se pidió tras ABRIR, o el que abre quien configuró.
        let de_medios = (self.esperando_medios && !entrante) || (entrante && self.local != 0);
        if self.medios.is_none() && de_medios {
            self.medios = Some(id);
            self.esperando_medios = false;
            if self.queremos {
                self.empezar(ctx);
            }
            return Vec::from([Novedad::Puntos]);
        }
        // Los dos abrieron la señalización a la vez: sobra.
        ctx.pila.cerrar(id, ctx.ahora);
        Vec::new()
    }

    pub fn canal_cerrado(&mut self, id: IdCanal) -> Vec<Novedad> {
        if self.senal == Some(id) {
            let habia = self.medios.is_some();
            *self = A2dp { consumidas: self.consumidas, vacios: self.vacios, ..A2dp::default() };
            return if habia { Vec::from([Novedad::Puntos]) } else { Vec::new() };
        }
        self.medios = None;
        self.corriendo = false;
        Vec::from([Novedad::Puntos])
    }

    fn soltar(&mut self) -> Vec<Novedad> {
        self.local = 0;
        self.config = None;
        self.corriendo = false;
        self.codificador = None;
        self.decodificador = None;
        self.pcm.clear();
        Vec::from([Novedad::Puntos])
    }

    fn configurado(&mut self, local: u8, c: [u8; 4]) -> bool {
        let Some(p) = avdtp::parametros(c) else { return false };
        self.local = local;
        self.config = Some(c);
        if local == FUENTE {
            self.codificador = Codificador::nuevo(p);
        } else {
            self.decodificador = Some(Decodificador::nuevo(false));
        }
        true
    }

    pub fn datos(&mut self, ctx: &mut Contexto, d: Direccion, id: IdCanal, datos: &[u8]) -> Vec<Novedad> {
        if self.medios == Some(id) {
            return self.medio_recibido(datos);
        }
        let Some(m) = self.armador.recibir(datos) else { return Vec::new() };
        if m.tipo == tipo::ORDEN { self.pedido(ctx, &m) } else { self.respuesta(ctx, d, &m) }
    }

    /// Una orden del otro extremo.
    fn pedido(&mut self, ctx: &mut Contexto, m: &Mensaje) -> Vec<Novedad> {
        let seid = m.cuerpo.first().map_or(0, |b| b >> 2);
        let propio = seid == FUENTE || seid == RECEPTOR;
        match m.senal {
            senal::DESCUBRIR => {
                // SEID, en uso; tipo de medio (audio) y si es fuente o receptor.
                let uso = |s: u8| u8::from(self.local == s) << 1;
                let r = [FUENTE << 2 | uso(FUENTE), 0, RECEPTOR << 2 | uso(RECEPTOR), 1 << 3];
                self.responder(ctx, m, tipo::ACEPTADA, &r);
            }
            senal::CAPACIDADES | senal::TODAS_LAS_CAPACIDADES if propio => {
                let todas = m.senal == senal::TODAS_LAS_CAPACIDADES;
                self.responder(ctx, m, tipo::ACEPTADA, &avdtp::grupo(avdtp::PROPIAS, todas && seid == RECEPTOR));
            }
            senal::CONFIGURAR if propio => {
                if self.local != 0 {
                    self.responder(ctx, m, tipo::RECHAZADA, &[0, error::EN_USO]);
                    return Vec::new();
                }
                let elegido = m.cuerpo.get(2..).and_then(avdtp::capacidades).filter(|c| self.configurado(seid, c.sbc));
                if elegido.is_none() {
                    self.responder(ctx, m, tipo::RECHAZADA, &[7, error::NO_SOPORTADO]);
                    return Vec::new();
                }
                self.remoto = m.cuerpo.get(1).map_or(0, |b| b >> 2);
                self.responder(ctx, m, tipo::ACEPTADA, &[]);
            }
            senal::RECONFIGURAR if propio && seid == self.local => {
                let elegido = m.cuerpo.get(1..).and_then(avdtp::capacidades).filter(|c| !self.corriendo && self.configurado(seid, c.sbc));
                match elegido {
                    Some(_) => {
                        self.responder(ctx, m, tipo::ACEPTADA, &[]);
                        return Vec::from([Novedad::Puntos]);
                    }
                    None => self.responder(ctx, m, tipo::RECHAZADA, &[7, error::NO_SOPORTADO]),
                }
            }
            senal::CONFIGURACION if propio && seid == self.local => {
                let r = self.config.map(|c| avdtp::grupo(c, false)).unwrap_or_default();
                self.responder(ctx, m, tipo::ACEPTADA, &r);
            }
            senal::ABRIR if propio && seid == self.local => self.responder(ctx, m, tipo::ACEPTADA, &[]),
            senal::EMPEZAR | senal::SUSPENDER if propio => {
                let empezar = m.senal == senal::EMPEZAR;
                if seid != self.local || self.medios.is_none() {
                    self.responder(ctx, m, tipo::RECHAZADA, &[seid << 2, error::ESTADO]);
                } else {
                    self.corriendo = empezar;
                    self.reiniciar_reloj(ctx.ahora);
                    self.responder(ctx, m, tipo::ACEPTADA, &[]);
                }
            }
            senal::CERRAR if propio && seid == self.local => {
                self.responder(ctx, m, tipo::ACEPTADA, &[]);
                if let Some(c) = self.medios.take() {
                    ctx.pila.cerrar(c, ctx.ahora);
                }
                return self.soltar();
            }
            senal::ABORTAR => {
                self.responder(ctx, m, tipo::ACEPTADA, &[]);
                if let Some(c) = self.medios.take() {
                    ctx.pila.cerrar(c, ctx.ahora);
                }
                return self.soltar();
            }
            senal::RETARDO if propio => {
                // En décimas de milisegundo.
                if let Some([a, b]) = m.cuerpo.get(1..3) {
                    self.retardo_us = u32::from(u16::from_be_bytes([*a, *b])) * 100;
                }
                self.responder(ctx, m, tipo::ACEPTADA, &[]);
                return Vec::from([Novedad::Puntos]);
            }
            senal::CAPACIDADES | senal::TODAS_LAS_CAPACIDADES => self.responder(ctx, m, tipo::RECHAZADA, &[error::SEID_MALO]),
            senal::CONFIGURAR => self.responder(ctx, m, tipo::RECHAZADA, &[0, error::SEID_MALO]),
            senal::RECONFIGURAR => self.responder(ctx, m, tipo::RECHAZADA, &[0, error::SIN_USAR]),
            senal::CONFIGURACION | senal::ABRIR | senal::CERRAR => self.responder(ctx, m, tipo::RECHAZADA, &[error::ESTADO]),
            senal::EMPEZAR | senal::SUSPENDER | senal::RETARDO => self.responder(ctx, m, tipo::RECHAZADA, &[seid << 2, error::FORMATO]),
            _ => self.responder(ctx, m, tipo::RECHAZO_GENERAL, &[]),
        }
        Vec::new()
    }

    /// La respuesta a una orden propia.
    fn respuesta(&mut self, ctx: &mut Contexto, d: Direccion, m: &Mensaje) -> Vec<Novedad> {
        let Some((etiqueta, s, _)) = self.pendiente else { return Vec::new() };
        if m.etiqueta != etiqueta {
            return Vec::new();
        }
        self.pendiente = None;
        let bien = m.tipo == tipo::ACEPTADA;
        match s {
            senal::DESCUBRIR if bien => {
                // Extremos de audio libres que sean receptores.
                self.por_mirar = m
                    .cuerpo
                    .chunks_exact(2)
                    .filter(|x| x[0] & 2 == 0 && x[1] >> 4 == 0 && x[1] & 0x08 != 0)
                    .map(|x| x[0] >> 2)
                    .collect();
                self.mirar(ctx, senal::TODAS_LAS_CAPACIDADES);
            }
            senal::TODAS_LAS_CAPACIDADES if !bien => {
                // Uno anterior a AVDTP 1.3.
                let r = self.remoto;
                self.orden(ctx, senal::CAPACIDADES, &[r << 2]);
            }
            senal::CAPACIDADES | senal::TODAS_LAS_CAPACIDADES => {
                let elegido = bien
                    .then(|| avdtp::capacidades(&m.cuerpo))
                    .flatten()
                    .and_then(|c| avdtp::elegir(c.sbc).map(|e| (e, c.retardo)));
                match elegido {
                    Some((c, retardo)) if self.local == 0 => {
                        if self.configurado(FUENTE, c) {
                            let mut cuerpo = Vec::from([self.remoto << 2, FUENTE << 2]);
                            cuerpo.extend(avdtp::grupo(c, retardo));
                            self.orden(ctx, senal::CONFIGURAR, &cuerpo);
                        }
                    }
                    Some(_) => {}
                    None => self.mirar(ctx, senal::TODAS_LAS_CAPACIDADES),
                }
            }
            senal::CONFIGURAR if bien => {
                let r = self.remoto;
                self.orden(ctx, senal::ABRIR, &[r << 2]);
            }
            senal::ABRIR if bien => {
                self.esperando_medios = true;
                if let Err(t) = ctx.pila.abrir_canal(d, PSM, opciones(), ctx.ahora) {
                    ctx.avisos.push(format!("{d}: no se abrió el canal de audio: {t}"));
                    return self.soltar();
                }
            }
            senal::EMPEZAR => {
                if bien {
                    self.corriendo = true;
                    self.reiniciar_reloj(ctx.ahora);
                    if !self.queremos {
                        self.parar(ctx);
                    }
                } else {
                    return Vec::from([Novedad::Averia(String::from("el aparato no quiso empezar el audio"))]);
                }
            }
            senal::SUSPENDER => {
                self.corriendo = false;
                if self.queremos {
                    self.empezar(ctx);
                }
            }
            senal::CONFIGURAR | senal::ABRIR | senal::DESCUBRIR => {
                ctx.avisos.push(format!("{d}: el aparato rechazó preparar el audio"));
                return self.soltar();
            }
            _ => {}
        }
        Vec::new()
    }

    fn mirar(&mut self, ctx: &mut Contexto, s: u8) {
        if let Some(seid) = self.por_mirar.pop() {
            self.remoto = seid;
            self.orden(ctx, s, &[seid << 2]);
        }
    }

    fn reiniciar_reloj(&mut self, ahora: i64) {
        self.reloj = ahora;
        self.mandadas = 0;
    }

    /// Echa a andar la reproducción hacia el aparato.
    pub fn empezar(&mut self, ctx: &mut Contexto) {
        self.queremos = true;
        if self.local == FUENTE && self.medios.is_some() && !self.corriendo && self.pendiente.is_none() {
            let r = self.remoto;
            self.orden(ctx, senal::EMPEZAR, &[r << 2]);
        }
    }

    pub fn parar(&mut self, ctx: &mut Contexto) {
        self.queremos = false;
        self.pcm.clear();
        if self.local == FUENTE && self.corriendo && self.pendiente.is_none() {
            let r = self.remoto;
            self.orden(ctx, senal::SUSPENDER, &[r << 2]);
        }
    }

    /// PCM para mandar al aparato (intercalado).
    pub fn escribir(&mut self, pcm: impl Iterator<Item = i16>) {
        let canales = self.salida().map_or(2, |p| p.canales());
        for m in pcm {
            if self.pcm.len() >= MAX_PCM * canales {
                break;
            }
            self.pcm.push_back(m);
        }
    }

    /// Cuándo toca mandar el siguiente paquete.
    pub fn plazo(&self) -> Option<i64> {
        let p = self.pendiente.map(|(_, _, t)| t);
        let envio = (self.corriendo && self.queremos && self.local == FUENTE)
            .then(|| self.codificador.as_ref().map(Codificador::parametros))
            .flatten()
            .map(|c| {
                let ns = (self.mandadas as i64).saturating_mul(1_000_000_000) / i64::from(c.frecuencia);
                self.reloj.saturating_add(ns).saturating_sub(ADELANTO).max(self.reintento)
            });
        p.into_iter().chain(envio).min()
    }

    /// Manda lo que ya toca.
    pub fn tic(&mut self, ctx: &mut Contexto, d: Direccion) -> Vec<Novedad> {
        if self.pendiente.is_some_and(|(_, _, t)| ctx.ahora >= t) {
            self.pendiente = None;
            ctx.avisos.push(format!("{d}: el aparato no contestó (AVDTP)"));
            return Vec::from([Novedad::Averia(String::from("el aparato no contesta"))]);
        }
        let (Some(c), true) = (self.medios, self.corriendo && self.queremos && self.local == FUENTE) else {
            return Vec::new();
        };
        let Some(p) = self.codificador.as_ref().map(|x| *x.parametros()) else { return Vec::new() };
        let (por_trama, largo, canales) = (p.muestras(), p.bytes_trama(), p.canales());
        let tramas = (usize::from(ctx.pila.mtu(c)).saturating_sub(13) / largo).clamp(1, 15);
        let debidas = |reloj: i64, ahora: i64| {
            (ahora.saturating_add(ADELANTO).saturating_sub(reloj).max(0) as u64).saturating_mul(u64::from(p.frecuencia)) / 1_000_000_000
        };
        // Muy atrasado (se durmió o se trabó): se empieza de nuevo desde ahora.
        if debidas(self.reloj, ctx.ahora).saturating_sub(self.mandadas) > u64::from(p.frecuencia) {
            self.reiniciar_reloj(ctx.ahora);
        }
        for _ in 0..8 {
            let vence = debidas(self.reloj, ctx.ahora);
            if self.mandadas >= vence {
                break;
            }
            if !ctx.pila.libre(c) {
                self.reintento = ctx.ahora.saturating_add(REINTENTO);
                break;
            }
            let muestras = por_trama * tramas;
            if self.pcm.len() < muestras * canales {
                if self.pcm.is_empty() {
                    // Nada que mandar: el reloj avanza y se cuenta el vacío.
                    self.vacios = self.vacios.saturating_add(1);
                    self.mandadas = self.mandadas.saturating_add(muestras as u64);
                    break;
                }
                // Se espera al resto; si no llega (el final), se rellena.
                if vence - self.mandadas < 2 * muestras as u64 {
                    self.reintento = ctx.ahora.saturating_add(REINTENTO);
                    break;
                }
            }
            let reales = (self.pcm.len() / canales).min(muestras);
            let tramas = reales.div_ceil(por_trama).max(1);
            let muestras = por_trama * tramas;
            // RTP (versión 2, carga dinámica 96) y la cabecera de SBC con la cuenta.
            let mut paquete = Vec::with_capacity(13 + tramas * largo);
            paquete.extend_from_slice(&[0x80, 0x60]);
            paquete.extend_from_slice(&self.secuencia.to_be_bytes());
            paquete.extend_from_slice(&self.marca.to_be_bytes());
            paquete.extend_from_slice(&1u32.to_be_bytes());
            paquete.push(tramas as u8);
            let mut trama = Vec::with_capacity(por_trama * canales);
            for _ in 0..tramas {
                trama.clear();
                let hay = self.pcm.len().min(por_trama * canales);
                trama.extend(self.pcm.drain(..hay));
                trama.resize(por_trama * canales, 0);
                if let Some(cod) = &mut self.codificador {
                    cod.codificar(&trama, &mut paquete);
                }
            }
            self.secuencia = self.secuencia.wrapping_add(1);
            self.marca = self.marca.wrapping_add(muestras as u32);
            self.mandadas = self.mandadas.saturating_add(muestras as u64);
            self.consumidas = self.consumidas.saturating_add(reales as u64);
            if let Err(t) = ctx.pila.enviar(c, &paquete, ctx.ahora) {
                return Vec::from([Novedad::Averia(format!("no se pudo mandar audio: {t}"))]);
            }
        }
        Vec::new()
    }

    fn medio_recibido(&mut self, datos: &[u8]) -> Vec<Novedad> {
        let Some(dec) = &mut self.decodificador else { return Vec::new() };
        // Cabecera RTP, sus CSRC y la de SBC.
        let Some(&primero) = datos.first() else { return Vec::new() };
        let inicio = 12 + usize::from(primero & 0x0f) * 4;
        let Some((&sbc, mut tramas)) = datos.get(inicio..).and_then(<[u8]>::split_first) else { return Vec::new() };
        // Las tramas partidas solo se usan con MTU menor que una trama.
        if sbc & 0x80 != 0 {
            return Vec::new();
        }
        let mut pcm = Vec::new();
        let mut formato = None;
        for _ in 0..(sbc & 0x0f) {
            match dec.decodificar(tramas, &mut pcm) {
                Ok((n, p)) => {
                    formato = Some((p.frecuencia, p.canales() as u8));
                    tramas = tramas.get(n..).unwrap_or_default();
                }
                Err(_) => break,
            }
        }
        match formato {
            Some((f, c)) if self.corriendo => Vec::from([Novedad::Recibido(pcm, f, c)]),
            _ => Vec::new(),
        }
    }
}
