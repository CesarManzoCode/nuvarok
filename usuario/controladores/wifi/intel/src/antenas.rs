//! El ahorro por antenas como estación (SM PS): se le avisa al punto y, cuando lo
//! acusa, el chip escucha con una sola y abre las demás al recibir. Los firmware
//! con RLC versión 3 lo negocian solos; aquí se hace con los anteriores.

use alloc::vec::Vec;

use controlador::familias::wifi::{Acceso, Ancho, Banda, Envio, EstadoEstacion, Formato, Modo};

use crate::chip::{CAMBIAR, Chip};

/// La marca de las tramas que manda el módulo; no llega al servicio.
pub const MARCA: u32 = u32::MAX;

/// Cuánto se espera el acuse antes de repetir.
const REPETIR: i64 = 2_000_000_000;

/// Cómo escucha: el byte de control de la trama que lo avisa.
const TODAS: u8 = 0;
const UNA: u8 = 1;
/// Una en reposo; se abren con un RTS.
const DINAMICO: u8 = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Antenas {
    /// El punto al que se le avisó.
    de: Option<u16>,
    /// Lo que él sabe.
    dicho: u8,
    /// Lo que está puesto en el chip.
    puesto: u8,
    /// Lo que se le mandó y cuándo; todavía sin acuse.
    pide: Option<(u8, i64)>,
    /// El firmware pidió, por calor, recibir con una sola en 160 MHz.
    calor: bool,
    secuencia: u16,
}

impl Antenas {
    pub fn olvidar_punto(&mut self, id: u16) {
        if self.de == Some(id) {
            (self.de, self.dicho, self.pide) = (None, TODAS, None);
        }
    }
}

impl Chip {
    /// Las antenas en reposo y recibiendo, de las que hay.
    pub fn cuantas_antenas(&self) -> (u32, u32) {
        let n = self.antenas_rx.count_ones().clamp(1, 3);
        match self.antenas.puesto {
            UNA => (1, 1),
            DINAMICO => (1, n),
            _ => (n, n),
        }
    }

    /// `THERMAL_DUAL_CHAIN_REQUEST`: el firmware pide dejar o volver a usar dos.
    pub fn aviso_antenas(&mut self, dato: u32) {
        self.antenas.calor = dato == 1;
        self.revisar_antenas();
    }

    /// Lleva el ahorro por antenas a lo que toca ahora.
    pub fn revisar_antenas(&mut self) {
        if !self.corre || self.siete() || self.v(5, 0x08, 0) >= 3 || self.antenas_rx.count_ones() < 2 {
            return;
        }
        let ahora = biblioteca::tiempo::monotonico();
        let punto = self.quiere_antenas();
        let (id, quiere) = punto.map_or((None, TODAS), |(id, q)| (Some(id), q));
        if self.antenas.de != id {
            // Uno nuevo cree lo que se anunció al unirse: todas despiertas.
            self.antenas = Antenas { de: id, puesto: self.antenas.puesto, calor: self.antenas.calor, secuencia: self.antenas.secuencia, ..Antenas::default() };
        }
        // Se cierran solo cuando el punto ya lo sabe; se abren sin esperarlo.
        let poner = if self.antenas.dicho == quiere { quiere } else { TODAS };
        if poner != self.antenas.puesto {
            self.antenas.puesto = poner;
            for r in 0..self.contextos.len() {
                if let Some(canal) = self.contextos[r].puesto
                    && let Err(f) = self.mandar_contexto(r, &canal, CAMBIAR)
                {
                    self.diario.avisar(alloc::format!("cambiar con cuántas antenas se escucha: {}", f));
                }
            }
        }
        let esperando = self.antenas.pide.is_some_and(|(_, desde)| ahora.saturating_sub(desde) < REPETIR);
        if let Some(id) = id
            && self.antenas.dicho != quiere
            && !esperando
        {
            self.avisar_antenas(id, quiere, ahora);
        }
    }

    /// El punto al que se está unido y cómo conviene escucharlo.
    fn quiere_antenas(&self) -> Option<(u16, u8)> {
        // Un punto propio o un monitor necesitan todas.
        if self.interfaces.iter().any(|x| x.i.modo != Modo::Estacion && x.enlaces.iter().any(|l| l.contexto.is_some())) {
            return None;
        }
        self.interfaces.iter().enumerate().find_map(|(i, x)| {
            let k = self.punto_de(x.i.id).filter(|_| self.unida(i))?;
            let s = &self.estaciones[k];
            if s.estado != EstadoEstacion::Autorizada {
                return None;
            }
            let l = s.e.enlaces.first()?;
            let canal = self.canal_de(i, x.enlaces.iter().position(|e| e.activo)?)?;
            // La trama es de HT, que en 6 GHz no existe.
            if l.ht.is_none() || canal.banda == Banda::G6 {
                return None;
            }
            let quiere = if self.antenas.calor && l.he.is_some() && canal.ancho == Ancho::M160 {
                UNA
            } else if x.ahorro.activo {
                DINAMICO
            } else {
                TODAS
            };
            Some((s.e.id, quiere))
        })
    }

    /// La trama de acción de HT que lo dice. No es de las que se protegen.
    fn avisar_antenas(&mut self, id: u16, modo: u8, ahora: i64) {
        let Ok(k) = self.esta(id) else { return };
        let (punto, interfaz) = (self.estaciones[k].e.mac, self.estaciones[k].e.interfaz);
        let Ok(i) = self.inter(interfaz) else { return };
        let propia = self.interfaces[i].i.mac;
        self.antenas.secuencia = self.antenas.secuencia.wrapping_add(1) & 0xfff;
        let mut t = Vec::from([0xd0u8, 0, 0, 0]);
        for m in [&punto, &propia, &punto] {
            t.extend_from_slice(m);
        }
        t.extend_from_slice(&(self.antenas.secuencia << 4).to_le_bytes());
        t.extend_from_slice(&[7, 1, modo]);
        let mut e = Envio::nuevo(&t, Formato::Dot11, interfaz);
        e.estacion = Some(id);
        e.acceso = Acceso::Voz;
        e.marca = MARCA;
        // Si no hubo lugar, se intenta en la próxima revisión.
        if self.enviar(&e).is_ok() {
            self.antenas.pide = Some((modo, ahora));
        }
    }

    /// Terminó la trama que lo avisaba.
    pub fn antenas_dichas(&mut self, acusada: bool) {
        let Some((modo, _)) = self.antenas.pide.take() else { return };
        if acusada {
            self.antenas.dicho = modo;
        }
    }
}
