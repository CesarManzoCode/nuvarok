//! La baliza del punto de acceso: el equipo la arma en cada aviso previo al
//! TBTT, con su TIM, y la cuenta del cambio de canal.

use alloc::vec::Vec;

use atheros_hal::ath9::desc::{self, Serie};
use atheros_hal::ath9::{Ath9, mac};
use controlador::Fallo;
use controlador::familias::wifi::Baliza;
use controlador::pci::{Coherente, Dma, publicar};

const PAGINA: usize = 4096;
const DATOS: usize = 128;
/// El mapa de AID del TIM (hasta 2007).
const MAPA: usize = 251;

pub struct Balizas {
    memoria: Coherente,
    puesta: Option<Baliza>,
    mapa: [u8; MAPA],
    grupo_pendiente: bool,
    cuenta_dtim: u8,
    secuencia: u16,
    /// Balizas que faltan para cambiar de canal.
    cambio: Option<u8>,
    /// Se perdieron porque la anterior no había salido.
    pub perdidas: u64,
}

/// Lo que pasó al mandar una.
#[derive(Default)]
pub struct Tanda {
    /// Es la baliza DTIM: ahora salen los grupos guardados.
    pub dtim: bool,
    /// La cuenta del cambio de canal llegó a cero.
    pub cambiar: bool,
}

impl Balizas {
    pub fn nuevas(dma: &Dma) -> Result<Balizas, Fallo> {
        Ok(Balizas {
            memoria: dma.coherente(PAGINA)?,
            puesta: None,
            mapa: [0; MAPA],
            grupo_pendiente: false,
            cuenta_dtim: 0,
            secuencia: 0,
            cambio: None,
            perdidas: 0,
        })
    }

    pub fn activa(&self) -> Option<&Baliza> {
        self.puesta.as_ref()
    }

    /// Pone o quita la baliza; contesta si hay que volver a programar los
    /// relojes (es nueva o cambió el intervalo).
    pub fn fijar(&mut self, baliza: Option<&Baliza>) -> bool {
        let antes = self.puesta.as_ref().map(|b| b.intervalo);
        self.puesta = baliza.cloned();
        if baliza.is_none() {
            self.mapa = [0; MAPA];
            self.grupo_pendiente = false;
            self.cambio = None;
        }
        baliza.map(|b| b.intervalo) != antes
    }

    pub fn tim(&mut self, aid: u16, hay: bool) {
        if aid == 0 {
            self.grupo_pendiente = hay;
            return;
        }
        if let Some(octeto) = self.mapa.get_mut(usize::from(aid / 8)) {
            if hay {
                *octeto |= 1 << (aid % 8);
            } else {
                *octeto &= !(1 << (aid % 8));
            }
        }
    }

    pub fn contar_cambio(&mut self, cuenta: u8) {
        self.cambio = Some(cuenta.max(1));
    }

    fn elemento_tim(&self, periodo: u8, hay_grupo: bool, t: &mut Vec<u8>) {
        let primero = self.mapa.iter().position(|&o| o != 0).map_or(0, |i| i & !1);
        let ultimo = self.mapa.iter().rposition(|&o| o != 0).unwrap_or(0).max(primero);
        let parcial = &self.mapa[primero..=ultimo];
        t.push(5);
        t.push(3 + parcial.len() as u8);
        t.push(self.cuenta_dtim);
        t.push(periodo);
        // El bit 0 anuncia grupos; los otros, desde qué octeto va el mapa.
        t.push(primero as u8 | u8::from(hay_grupo));
        t.extend_from_slice(parcial);
    }

    /// Arma la baliza de este TBTT y la da al chip. `grupos`: hay tramas de grupo
    /// esperando.
    pub fn mandar(&mut self, ah: &mut Ath9, grupos: bool, es_5g: bool) -> Tanda {
        let mut tanda = Tanda::default();
        let Some(b) = &self.puesta else { return tanda };
        let periodo = b.dtim.max(1);
        if self.cuenta_dtim == 0 {
            self.cuenta_dtim = periodo;
        }
        self.cuenta_dtim -= 1;
        tanda.dtim = self.cuenta_dtim == 0;
        let hay_grupo = tanda.dtim && (grupos || self.grupo_pendiente);
        let mut t = Vec::with_capacity(b.cabeza.len() + b.cola.len() + 8 + MAPA);
        t.extend_from_slice(&b.cabeza);
        self.elemento_tim(periodo, hay_grupo, &mut t);
        let cola_en = t.len();
        t.extend_from_slice(&b.cola);
        if t.len() < 24 || t.len() > PAGINA - DATOS {
            return tanda;
        }
        t[22..24].copy_from_slice(&(self.secuencia << 4).to_le_bytes());
        self.secuencia = (self.secuencia + 1) & 0xfff;
        if let (Some(cuenta), Some(donde)) = (self.cambio, b.cuenta_cambio) {
            let resta = cuenta.saturating_sub(1);
            if let Some(o) = t.get_mut(cola_en + usize::from(donde)) {
                *o = resta;
            }
            tanda.cambiar = resta == 0;
            self.cambio = (resta > 0).then_some(resta);
        }
        // La anterior no salió: se quita para que no se acumulen.
        if ah.pendientes(mac::COLA_BALIZA) != 0 {
            ah.parar_cola(mac::COLA_BALIZA);
            self.perdidas = self.perdidas.wrapping_add(1);
        }
        let tasa = if es_5g { 0x0b } else { 0x1b };
        let mut series = [Serie::default(); 4];
        series[0] = Serie { tasa, intentos: 1, cadenas: ah.caps.tx, ..Serie::default() };
        series[0].duracion_us = desc::duracion(tasa, t.len() + 4, false, false);
        let d = desc::Envio {
            buffer: self.memoria.bus() as u32 + DATOS as u32,
            largo_buffer: t.len() as u16,
            largo_trama: t.len() as u16 + 4,
            tipo: desc::trama::BALIZA,
            series,
            sin_acuse: true,
            duracion_del_chip: true,
            potencia: 63,
            cola: mac::COLA_BALIZA as u8,
            ..desc::Envio::default()
        };
        self.memoria.copiar_a(DATOS, &t);
        if ah.v.es_9003() {
            let mut palabras = d.para_9003();
            if ah.v.es_9462() || ah.v.es_9565() {
                desc::Envio::alargar(&mut palabras);
            }
            for (k, w) in palabras.iter().enumerate() {
                self.memoria.escribir::<u32>(4 * k, *w);
            }
        } else {
            for (k, w) in d.para_9002().iter().enumerate() {
                self.memoria.escribir::<u32>(4 * k, *w);
            }
        }
        publicar();
        ah.poner_inicio_de_cola(mac::COLA_BALIZA, self.memoria.bus() as u32);
        if !ah.v.es_9003() {
            ah.arrancar_cola(mac::COLA_BALIZA);
        }
        tanda
    }
}
