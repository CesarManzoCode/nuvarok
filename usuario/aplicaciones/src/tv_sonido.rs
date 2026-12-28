//! El sonido de la televisión: los PES del audio elegido, decodificados por
//! `camara::audio` y tocados al compás de la imagen. Sin imagen (la radio)
//! lleva su propio reloj.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use camara::audio::{Decodificador, Norma, Pcm};
use camara::ts::{Cortador, Elemental, PAQUETE};
use sonido::{Cliente, FlujoPropio, FormatoPcm, PREDETERMINADA};

use crate::tv::{Armador, desde, partes_pes};

/// Lo que se tiene entregado por delante, como mucho y como se busca.
const ADELANTE_NS: i64 = 300_000_000;
/// Cuánto se deja adelantarse o atrasarse el sonido antes de corregir.
const HOLGURA_NS: i64 = 100_000_000;
/// Lo que se retrasa la radio para no quedarse sin nada.
const COLCHON_NS: i64 = 500_000_000;
/// Lo más que se guarda sin tocar: unos tres segundos.
const TOPE_COLA: usize = 3 * 48_000 * 4;

struct Bloque {
    /// Del primer cuadro que queda, en 90 kHz.
    marca: u64,
    /// PCM de 16 bits estéreo.
    bytes: Vec<u8>,
    desde: usize,
}

pub struct Sonido {
    /// De la que se saca una conexión por flujo.
    servicio: Cliente,
    flujo: Option<FlujoPropio>,
    frecuencia: u32,
    cortador: Cortador,
    armador: Armador,
    deco: Decodificador,
    pcm: Pcm,
    cola: VecDeque<Bloque>,
    en_cola: usize,
    /// La marca que sigue a lo último decodificado.
    siguiente: u64,
    propio: Option<(u64, i64)>,
    /// El último fallo, para mostrarlo.
    pub fallo: String,
}

/// El audio de un programa que se sabe tocar.
pub fn elegir(flujos: &[Elemental]) -> Option<(Norma, u16)> {
    flujos.iter().find_map(|f| Norma::de_flujo(f.tipo, &f.descriptores).map(|n| (n, f.pid)))
}

impl Sonido {
    pub fn nuevo(servicio: Cliente, norma: Norma, pid: u16) -> Sonido {
        Sonido {
            servicio,
            flujo: None,
            frecuencia: 0,
            cortador: Cortador::default(),
            armador: Armador::nuevo(pid),
            deco: Decodificador::nuevo(norma),
            pcm: Pcm::default(),
            cola: VecDeque::new(),
            en_cola: 0,
            siguiente: 0,
            propio: None,
            fallo: String::new(),
        }
    }

    /// Paquetes de transporte tal como llegan.
    pub fn alimentar(&mut self, datos: &[u8]) {
        let mut enteros = Vec::new();
        let armador = &mut self.armador;
        self.cortador.paquetes(datos, |p: &[u8; PAQUETE]| enteros.extend(armador.paquete(p).0));
        for pes in enteros {
            self.paquete(&pes);
        }
    }

    fn paquete(&mut self, pes: &[u8]) {
        // 0xbd: el AC-3, como flujo privado.
        let Some((id, marca, carga)) = partes_pes(pes) else { return };
        if !(0xc0..=0xdf).contains(&id) && id != 0xbd {
            return;
        }
        self.deco.alimentar(carga, &mut self.pcm);
        if let Some(f) = self.deco.fallo.take() {
            self.fallo = String::from(f);
        }
        if self.pcm.muestras.is_empty() || self.pcm.frecuencia == 0 {
            return;
        }
        let muestras = core::mem::take(&mut self.pcm.muestras);
        let marca = marca.unwrap_or(self.siguiente);
        self.siguiente = marca + (muestras.len() / 2) as u64 * 90_000 / u64::from(self.pcm.frecuencia);
        let bytes: Vec<u8> = muestras.iter().flat_map(|m| m.to_le_bytes()).collect();
        self.en_cola += bytes.len();
        self.cola.push_back(Bloque { marca, bytes, desde: 0 });
        while self.en_cola > TOPE_COLA {
            let Some(b) = self.cola.pop_front() else { break };
            self.en_cola -= b.bytes.len() - b.desde;
        }
    }

    /// Hay algo esperando su momento.
    pub fn esperando(&self) -> bool {
        !self.cola.is_empty()
    }

    /// El flujo de salida a la frecuencia de lo que se está decodificando.
    fn abrir(&mut self) -> bool {
        if self.flujo.is_some() && self.frecuencia == self.pcm.frecuencia {
            return true;
        }
        self.flujo = None;
        let formato = FormatoPcm { frecuencia: self.pcm.frecuencia, bits: 16, canales: 2 };
        let abierto = self.servicio.conectar_para_tocar().and_then(|c| FlujoPropio::abrir(c, PREDETERMINADA, formato));
        match abierto {
            Ok(f) => {
                (self.flujo, self.frecuencia) = (Some(f), formato.frecuencia);
                true
            }
            Err(e) => {
                self.fallo = format!("sin sonido: {}", e);
                self.cola.clear();
                self.en_cola = 0;
                false
            }
        }
    }

    /// Entrega lo que ya toca. `reloj` es el de la imagen: qué marca y en qué
    /// momento.
    pub fn sonar(&mut self, ahora: i64, reloj: Option<(u64, i64)>) {
        let Some(primero) = self.cola.front() else { return };
        let (marca, momento) = match reloj {
            Some(r) => r,
            None => *self.propio.get_or_insert((primero.marca, ahora + COLCHON_NS)),
        };
        if !self.abrir() {
            return;
        }
        let Some(flujo) = &self.flujo else { return };
        let flujo = flujo.flujo();
        let por_segundo = i64::from(self.frecuencia) * 4;
        let posicion = match flujo.posicion() {
            Ok(p) => p,
            Err(e) => {
                self.fallo = format!("el sonido: {}", e);
                return;
            }
        };
        let mut entregado = flujo.bytes_bufer().saturating_sub(u64::from(posicion.libres)) as i64;
        while let Some(b) = self.cola.front_mut() {
            // Cuándo sonaría lo que se escriba ahora, y cuándo le toca.
            let sale = ahora + entregado * 1_000_000_000 / por_segundo;
            let toca = momento + desde(b.marca, marca) * 100_000 / 9;
            if toca - sale > HOLGURA_NS || sale - ahora > ADELANTE_NS {
                break;
            }
            let resto = &b.bytes[b.desde..];
            // Un salto de las marcas (cambio de programa o corte): se vuelve a contar.
            if (sale - toca).abs() > 10_000_000_000 {
                self.propio = None;
            }
            let n = if sale - toca > HOLGURA_NS {
                // Atrasado: se tira.
                resto.len()
            } else {
                match flujo.escribir(resto) {
                    Ok(n) => {
                        entregado += n as i64;
                        n.min(resto.len())
                    }
                    Err(e) => {
                        self.fallo = format!("el sonido: {}", e);
                        break;
                    }
                }
            };
            if n == 0 {
                break;
            }
            b.desde += n;
            b.marca += (n / 4) as u64 * 90_000 / u64::from(self.frecuencia);
            self.en_cola -= n;
            if b.desde >= b.bytes.len() {
                self.cola.pop_front();
            }
        }
    }
}
