//! virtio-net: una cola de recepción, una de envío y la de control (filtro de
//! recepción y dirección). Sin descargas de sumas ni segmentación: el
//! invitado entrega y recibe tramas completas.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use red::trama::Mac;

use crate::interfaz::MemoriaInvitado;

use super::cola::{Cadena, Cola};
use super::enlace::{Enlace, Receptor};
use super::transporte::{Colas, Modelo, Pendiente, Transporte};
use super::Falla;

pub mod caracteristica {
    pub const MTU: u64 = 1 << 3;
    pub const MAC: u64 = 1 << 5;
    pub const UNIR_BUFERES: u64 = 1 << 15;
    pub const ESTADO: u64 = 1 << 16;
    pub const COLA_DE_CONTROL: u64 = 1 << 17;
    pub const FILTRO: u64 = 1 << 18;
    pub const DIRECCION_POR_CONTROL: u64 = 1 << 23;
}

/// La cabecera de cada trama en las colas (con `VERSION_1`, 12 bytes).
pub const LARGO_CABECERA: usize = 12;
const MINIMO_TRAMA: usize = 14;
const MAXIMO_TRAMA: usize = 65535;
/// Tramas recibidas que esperan búferes.
const MAXIMO_EN_ESPERA: usize = 256;
const MAXIMO_FILTRADAS: usize = 64;

const COLA_RECIBIR: u16 = 0;
const COLA_ENVIAR: u16 = 1;
const COLA_CONTROL: u16 = 2;

/// Contadores del aparato.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cuentas {
    pub enviadas: u64,
    pub recibidas: u64,
    /// Descartadas por el filtro, por no caber o por falta de búferes.
    pub descartadas: u64,
}

pub struct Red {
    enlace: Arc<dyn Enlace>,
    mac_de_fabrica: Mac,
    mac: Mac,
    mtu: u16,
    promiscuo: bool,
    todas_de_grupo: bool,
    filtradas: Vec<Mac>,
    en_espera: VecDeque<Vec<u8>>,
    por_enviar: Vec<Vec<u8>>,
    pub cuentas: Cuentas,
}

impl Red {
    pub fn nueva(enlace: Arc<dyn Enlace>, mac: Mac, mtu: u16) -> Red {
        Red {
            enlace,
            mac_de_fabrica: mac,
            mac,
            mtu,
            promiscuo: true,
            todas_de_grupo: false,
            filtradas: Vec::new(),
            en_espera: VecDeque::new(),
            por_enviar: Vec::new(),
            cuentas: Cuentas::default(),
        }
    }

    pub fn mac(&self) -> Mac {
        self.mac
    }

    /// Las características empiezan sin promiscuo si el conductor puede
    /// pedirlo; sin cola de control todo pasa.
    fn acepta(&self, trama: &[u8]) -> bool {
        let destino = &trama[0..6];
        if self.promiscuo || destino == [0xFF; 6] {
            return true;
        }
        if destino[0] & 1 != 0 && self.todas_de_grupo {
            return true;
        }
        destino == self.mac || self.filtradas.iter().any(|m| m[..] == *destino)
    }

    /// Pasa a la cola de recepción las tramas que esperan.
    fn entregar(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let memoria = colas.memoria;
        let unir = colas.caracteristicas & caracteristica::UNIR_BUFERES != 0;
        let Some(cola) = colas.cola(COLA_RECIBIR) else { return Ok(()) };
        cola.silenciar(memoria, true)?;
        while let Some(trama) = self.en_espera.front() {
            match poner_trama(cola, memoria, trama, unir)? {
                Puesta::Entregada => {
                    self.cuentas.recibidas += 1;
                    self.en_espera.pop_front();
                }
                Puesta::NoCabe => {
                    self.cuentas.descartadas += 1;
                    self.en_espera.pop_front();
                }
                Puesta::FaltanBuferes => {
                    if !cola.esperar_mas(memoria)? {
                        return Ok(());
                    }
                }
            }
        }
        cola.silenciar(memoria, false)?;
        Ok(())
    }

    fn enviar(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let maximo = usize::from(self.mtu) + 18;
        colas.vaciar_cola(COLA_ENVIAR, |m, c| {
            let mut cabecera = [0u8; LARGO_CABECERA];
            c.leer_exacto(m, 0, &mut cabecera)?;
            if cabecera[1] != 0 {
                return Err(Falla::nueva(format!("pidió segmentación (tipo {}) sin haberla negociado", cabecera[1])));
            }
            let largo = c.largo_lectura() - LARGO_CABECERA as u64;
            if largo < MINIMO_TRAMA as u64 || largo > maximo as u64 {
                self.cuentas.descartadas += 1;
                return Ok(0);
            }
            let mut trama = vec![0u8; largo as usize];
            c.leer_exacto(m, LARGO_CABECERA as u64, &mut trama)?;
            self.por_enviar.push(trama);
            self.cuentas.enviadas += 1;
            Ok(0)
        })
    }

    fn orden(&mut self, clase: u8, orden: u8, datos: &[u8], caracteristicas: u64) -> bool {
        match (clase, orden) {
            // Filtro: promiscuo y todas las de grupo.
            (0, 0 | 1) if caracteristicas & caracteristica::FILTRO != 0 => match datos {
                [v @ (0 | 1)] => {
                    if orden == 0 {
                        self.promiscuo = *v == 1;
                    } else {
                        self.todas_de_grupo = *v == 1;
                    }
                    true
                }
                _ => false,
            },
            // Tabla de direcciones: dos listas (únicas y de grupo), cada una con su cantidad.
            (1, 0) if caracteristicas & caracteristica::FILTRO != 0 => {
                let mut resto = datos;
                let mut nuevas = Vec::new();
                for _ in 0..2 {
                    let Some(n) = resto.get(0..4) else { return false };
                    let n = u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize;
                    if n > MAXIMO_FILTRADAS {
                        return false;
                    }
                    let Some(lista) = resto.get(4..4 + n * 6) else { return false };
                    for m in lista.chunks_exact(6) {
                        let mut mac = [0u8; 6];
                        mac.copy_from_slice(m);
                        nuevas.push(mac);
                    }
                    resto = &resto[4 + n * 6..];
                }
                self.filtradas = nuevas;
                true
            }
            (1, 1) if caracteristicas & caracteristica::DIRECCION_POR_CONTROL != 0 => match <Mac>::try_from(datos) {
                Ok(mac) if mac[0] & 1 == 0 => {
                    self.mac = mac;
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn control(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let caracteristicas = colas.caracteristicas;
        colas.vaciar_cola(COLA_CONTROL, |m, c| {
            let largo = c.largo_lectura();
            if largo < 2 || c.largo_escritura() == 0 {
                return Err(Falla::nueva("una orden de control sin cabecera o sin lugar para la respuesta"));
            }
            // Lo más largo válido son dos listas llenas.
            let maximo = 2 + 2 * (4 + 6 * MAXIMO_FILTRADAS);
            let mut datos = vec![0u8; (largo as usize).min(maximo)];
            c.leer_exacto(m, 0, &mut datos)?;
            let bien = largo <= maximo as u64 && self.orden(datos[0], datos[1], &datos[2..], caracteristicas);
            c.escribir(m, 0, &[u8::from(!bien)])?;
            Ok(1)
        })
    }
}

enum Puesta {
    Entregada,
    NoCabe,
    FaltanBuferes,
}

fn poner_trama(cola: &mut Cola, memoria: &dyn MemoriaInvitado, trama: &[u8], unir: bool) -> Result<Puesta, Falla> {
    let total = LARGO_CABECERA + trama.len();
    let mut tomadas: Vec<Cadena> = Vec::new();
    let mut capacidad = 0u64;
    while capacidad < total as u64 {
        let Some(cadena) = cola.sacar(memoria)? else {
            while let Some(c) = tomadas.pop() {
                cola.devolver(c);
            }
            return Ok(Puesta::FaltanBuferes);
        };
        if cadena.largo_escritura() < LARGO_CABECERA as u64 {
            return Err(Falla::nueva(format!("un búfer de recepción de {} bytes", cadena.largo_escritura())));
        }
        capacidad += cadena.largo_escritura();
        tomadas.push(cadena);
        if !unir && capacidad < total as u64 {
            while let Some(c) = tomadas.pop() {
                cola.devolver(c);
            }
            return Ok(Puesta::NoCabe);
        }
    }
    let mut paquete = vec![0u8; LARGO_CABECERA];
    paquete[10..12].copy_from_slice(&(tomadas.len() as u16).to_le_bytes());
    paquete.extend_from_slice(trama);
    let mut hecho = 0usize;
    for cadena in tomadas {
        let n = cadena.escribir(memoria, 0, &paquete[hecho..])?;
        hecho += n;
        cola.completar(memoria, cadena, n as u32)?;
    }
    Ok(Puesta::Entregada)
}

impl Receptor for Transporte<Red> {
    fn recibir(&self, trama: &[u8]) {
        self.intervenir(|r, colas| {
            if trama.len() < MINIMO_TRAMA || trama.len() > MAXIMO_TRAMA {
                r.cuentas.descartadas += 1;
                return Ok(());
            }
            if !colas.activo() || !r.acepta(trama) || r.en_espera.len() >= MAXIMO_EN_ESPERA {
                r.cuentas.descartadas += 1;
                return Ok(());
            }
            r.en_espera.push_back(trama.to_vec());
            r.entregar(colas)
        });
    }
}

impl Modelo for Red {
    fn tipo(&self) -> u16 {
        1
    }

    fn nombre(&self) -> &'static str {
        "virtio-net"
    }

    fn clase(&self) -> u32 {
        0x02_00_00
    }

    fn caracteristicas(&self) -> u64 {
        use caracteristica::*;
        MTU | MAC | UNIR_BUFERES | ESTADO | COLA_DE_CONTROL | FILTRO | DIRECCION_POR_CONTROL
    }

    fn numero_colas(&self) -> u16 {
        3
    }

    fn configuracion(&self) -> Vec<u8> {
        let mut c = vec![0u8; 12];
        c[0..6].copy_from_slice(&self.mac);
        c[6..8].copy_from_slice(&u16::from(self.enlace.arriba()).to_le_bytes());
        c[8..10].copy_from_slice(&1u16.to_le_bytes());
        c[10..12].copy_from_slice(&self.mtu.to_le_bytes());
        c
    }

    fn activar(&mut self, caracteristicas: u64) {
        // Con filtro, el conductor empieza sin promiscuo y pide lo que quiere.
        self.promiscuo = caracteristicas & caracteristica::FILTRO == 0;
    }

    fn reiniciar(&mut self) {
        self.mac = self.mac_de_fabrica;
        self.promiscuo = true;
        self.todas_de_grupo = false;
        self.filtradas.clear();
        self.en_espera.clear();
        self.por_enviar.clear();
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        match cola {
            COLA_RECIBIR => self.entregar(colas),
            COLA_ENVIAR => self.enviar(colas),
            _ => self.control(colas),
        }
    }

    fn pendiente(&mut self) -> Option<Pendiente> {
        if self.por_enviar.is_empty() {
            return None;
        }
        let enlace = self.enlace.clone();
        let tramas = core::mem::take(&mut self.por_enviar);
        Some(Box::new(move || {
            for t in tramas {
                enlace.enviar(&t);
            }
        }))
    }
}
