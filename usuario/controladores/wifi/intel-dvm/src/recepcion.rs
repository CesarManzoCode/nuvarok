//! Lo que manda el firmware: las tramas recibidas y los avisos de lo que pasa. El
//! firmware dice en un aviso cómo llegó algo por la radio y en los siguientes
//! entrega las tramas.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::wifi::{Banda, Modo, Trama, mhz_de, recibida};
use intel_wifi::tasas::{Escrita, del_chip};
use intel_wifi::{Paq, en8, en16, en32, en64};

use crate::chip::{BSS, Chip};
use crate::envio::Cabeza;

/// Lo que se usa del aviso de la radio.
const LARGO_FISICA: usize = 56;
const FCS: usize = 4;
/// Lo que separa la medida del chip de los dBm.
const RESTO_DBM: i16 = 44;

/// Marcas de cómo llegó.
mod marca {
    pub const DE_2_4: u16 = 1 << 0;
    pub const AGREGADA: u16 = 1 << 7;
}

/// El estado de una trama.
mod estado {
    pub const FCS_BIEN: u32 = 1 << 0;
    pub const SIN_DESBORDE: u32 = 1 << 1;
    pub const MIC_BIEN: u32 = 1 << 6;
    pub const CIFRADO: u32 = 7 << 8;
    pub const CCM: u32 = 2 << 8;
    /// Terminó de descifrarla.
    pub const HECHO: u32 = 1 << 11;
}

impl Chip {
    /// Reparte lo recibido, hasta unas `max` tramas. Dice si quedó algo.
    pub fn recoger_todo(&mut self, max: usize) -> bool {
        while self.aire.tramas.len() < max {
            let Some(p) = self.t.recoger() else { return false };
            self.repartir(p);
        }
        self.t.hay_recibidos()
    }

    pub fn repartir(&mut self, p: Paq) {
        let d = &p.datos;
        match p.orden {
            0xc0 => {
                self.fisica = p.datos;
                self.ampdu = self.ampdu.wrapping_add(1).max(1);
            }
            0xc1 => self.trama(&p),
            0x1c => self.aviso_envio(&p),
            0xc5 => self.aviso_lote(&p),
            0x84 => self.fin_busqueda(&p),
            0x90 => self.aviso_baliza_enviada(&p),
            0x9c => self.aviso_estadisticas(&p, true),
            0x9d => self.aviso_estadisticas(&p, false),
            0xa1 => self.aviso_tarjeta(&p),
            0xa2 => self.aviso_balizas(&p),
            0xce => self.aviso_bluetooth(&p),
            0x02 => self.diario.avisar(format!(
                "el firmware no entendió la orden {:#04x}: error {:#x}, dato {:#x}",
                en8(d, 4),
                en32(d, 0),
                en32(d, 8)
            )),
            // El paso por cada canal de una búsqueda y medidas que no se pidieron.
            _ => {}
        }
    }

    // --- Tramas ---------------------------------------------------------------------------

    /// La energía por antena: el chip la da antes de la ganancia que aplicó.
    fn energias(f: &[u8]) -> [i8; 3] {
        let ganancia = (en32(f, 24) >> 9 & 0x7f) as i16;
        let ab = en32(f, 28);
        let cruda = [ab & 0xff, ab >> 16 & 0xff, en32(f, 32) & 0xff];
        cruda.map(|v| if v == 0 { 0 } else { (v as i16 - ganancia - RESTO_DBM).clamp(-127, -1) as i8 })
    }

    fn trama(&mut self, p: &Paq) {
        let d = &p.datos;
        let largo = usize::from(en16(d, 0));
        let (Some(cruda), Some(_)) = (d.get(4..4 + largo), d.get(4 + largo..8 + largo)) else {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            return self.diario.anotar(format!("trama de {} bytes en un paquete de {}", largo, d.len()));
        };
        // Más de 20 datos de la radio es un aviso roto.
        if self.fisica.len() < LARGO_FISICA || en8(&self.fisica, 1) > 20 {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            return self.diario.anotar("trama sin un aviso bueno de cómo llegó");
        }
        let f = &self.fisica;
        let (como, estado) = (en16(f, 16), en32(d, 4 + largo));
        let energias = Self::energias(f);
        let tsf = en64(f, 4);
        let banda = if como & marca::DE_2_4 != 0 { Banda::G2 } else { Banda::G5 };
        let mhz = mhz_de(banda, en16(f, 18) as u8).unwrap_or(0);
        let tasa = del_chip(en32(f, 52), Escrita::V1);

        let mut marcas = 0;
        if estado & (estado::FCS_BIEN | estado::SIN_DESBORDE) != estado::FCS_BIEN | estado::SIN_DESBORDE {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            if !(self.filtro.fcs_mal && self.hay_monitor()) {
                return;
            }
            marcas |= recibida::FCS_MAL;
        }
        let buena = marcas == 0;
        // El FCS solo viene en un monitor.
        let Some(datos) = cruda.get(..if self.hay_monitor() { largo.saturating_sub(FCS) } else { largo }) else { return };
        let Some(c) = Cabeza::de(datos) else { return };
        // La que no pudo abrir se entrega cerrada: la abre el servicio, o la tira.
        let abierta = estado::HECHO | estado::MIC_BIEN;
        if buena && c.control & 0x4000 != 0 && estado & estado::CIFRADO == estado::CCM && estado & abierta == abierta {
            marcas |= recibida::DESCIFRADA;
        }
        let agregada = como & marca::AGREGADA != 0;
        if agregada {
            marcas |= recibida::EN_AMPDU;
        }
        let senal = energias.into_iter().filter(|s| *s != 0).max().unwrap_or(0);
        let de = datos.get(10..16);
        let k = de.and_then(|de| self.estaciones.iter().position(|s| s.e.mac == *de));
        if let Some(k) = k.filter(|_| buena) {
            let s = &mut self.estaciones[k];
            s.ultima = monotonico();
            if senal != 0 {
                // Un octavo de cada nueva: sigue los cambios sin saltar.
                s.m.senal = if s.m.senal == 0 { senal } else { ((i16::from(s.m.senal) * 7 + i16::from(senal)) / 8) as i8 };
            }
            if c.datos() {
                s.m.tasa_rx = tasa;
            }
            self.mirar_sueno(k, c);
        }
        if buena && c.gestion() && matches!(c.subtipo(), 5 | 8) {
            for r in 0..self.hay_redes() {
                let red = &mut self.redes[r];
                let suya = red.modo() == Some(Modo::Estacion) && red.datos.as_ref().is_some_and(|x| de == Some(&x.bssid[..]));
                if !suya {
                    continue;
                }
                if c.subtipo() == 8 {
                    red.senal = senal;
                }
                // Se oyó a su punto: ya se puede transmitir en ese canal.
                self.despertar_colas(r);
            }
        }
        if self.busca.is_some() && self.canal_de(BSS).or_else(|| self.canal_de(1)).is_none_or(|c| c.primario != mhz) {
            marcas |= recibida::EN_BUSQUEDA;
        }
        let red = k.map(|k| self.estaciones[k].red);
        self.cuenta.rx_tramas = self.cuenta.rx_tramas.wrapping_add(1);
        self.cuenta.rx_bytes = self.cuenta.rx_bytes.wrapping_add(datos.len() as u64);
        let t = Trama {
            datos: Vec::from(datos),
            interfaz: red.map(|r| self.redes[r].id()),
            enlace: red.map(|r| self.redes[r].enlace()),
            estacion: k.map(|k| self.estaciones[k].e.id),
            mhz,
            senal,
            senal_antena: [energias[0], energias[1], energias[2], 0],
            ruido: self.ruido,
            tasa,
            marcas,
            tsf,
            ampdu: if agregada { self.ampdu } else { 0 },
            ..Trama::default()
        };
        self.aire.tramas.push(t);
    }
}
