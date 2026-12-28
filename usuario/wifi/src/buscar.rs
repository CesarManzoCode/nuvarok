//! Las búsquedas: las hace el chip o, si no sabe, el servicio cambiando de canal.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Buscar, Canal, Mac, descarga, limite, numero_de};
use wifi_80211::ahorro::Avisar;
use wifi_80211::asociar::sonda;
use wifi_80211::capacidades::Propias;
use wifi_80211::red::ssid_corto;
use wifi_80211::trama::DIFUSION;
use wifi_seguridad::azar;

use crate::protocolo::aviso;
use crate::radio::{ESTACION, MS, Radio, SEGUNDO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motivo {
    /// La pidió un cliente.
    Pedida,
    /// Para conectarse sola.
    Sola,
    /// Para cambiarse a un punto mejor.
    Mudanza,
}

pub struct Busqueda {
    pub motivo: Motivo,
    /// El servicio está en otro canal: los datos esperan.
    pub fuera: bool,
    pub hasta: i64,
    /// La hace el chip.
    del_chip: bool,
    lista: Vec<(u16, bool)>,
    siguiente: usize,
    nombres: Vec<Vec<u8>>,
    /// Ya es la segunda vuelta, por los puntos de 6 GHz de que avisaron otros.
    segunda: bool,
}

/// Milisegundos por canal.
const ACTIVA_MS: u16 = 50;
const PASIVA_MS: u16 = 120;
/// Cuánto se vuelve al canal propio entre dos ajenos, con una conexión en marcha.
const EN_CASA: i64 = 100 * MS;
/// Lo más que se espera al chip.
const PACIENCIA: i64 = 30 * SEGUNDO;
/// Lo que se recuerda una red sin volver a oírla.
const MEMORIA: i64 = 45 * SEGUNDO;

/// Uno de los canales de 6 GHz en que conviene preguntar: 5, 21, 37… (IEEE 802.11ax
/// 26.17.2.3.3).
fn preferido(mhz: u16) -> bool {
    numero_de(mhz).is_some_and(|n| n % 16 == 5)
}

impl Radio {
    /// Los canales de una búsqueda completa. Un `true` pregunta; los demás se oyen.
    fn canales_por_buscar(&self) -> Vec<(u16, bool)> {
        let vecinos: Vec<u16> = self.tabla.vecinos_6ghz.iter().map(|v| v.0).collect();
        self.region
            .canales
            .iter()
            .filter(|c| c.limites & limite::APAGADO == 0)
            .filter(|c| Banda::de_mhz(c.mhz) != Some(Banda::G6) || preferido(c.mhz) || vecinos.contains(&c.mhz))
            .map(|c| (c.mhz, c.limites & (limite::SOLO_ESCUCHAR | limite::RADAR) == 0))
            .collect()
    }

    /// Los nombres por los que hay que preguntar porque no se anuncian.
    fn ocultas(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = Vec::new();
        if let crate::conexion::Meta::Una { perfil, .. } = &self.meta
            && perfil.oculta
        {
            v.push(perfil.ssid.clone());
        }
        for g in &self.guardadas.borrow().redes {
            if g.perfil.oculta && g.perfil.automatica && !v.contains(&g.perfil.ssid) {
                v.push(g.perfil.ssid.clone());
            }
        }
        v
    }

    /// Deja los nombres que caben en una búsqueda del chip: siempre el que pregunta
    /// por todas y el de la red que se quiere; los demás se turnan entre búsquedas.
    fn turnar(&mut self, nombres: &mut Vec<Vec<u8>>) {
        let caben = usize::from(self.caps.nombres_por_busqueda.max(1));
        if nombres.len() <= caben {
            return;
        }
        let pedida = matches!(&self.meta, crate::conexion::Meta::Una { perfil, .. } if perfil.oculta);
        let fijos = (1 + usize::from(pedida)).min(caben);
        let mut resto = nombres.split_off(fijos);
        let turno = self.turno_ocultas % resto.len();
        resto.rotate_left(turno);
        resto.truncate(caben - fijos);
        self.turno_ocultas = turno + resto.len();
        nombres.append(&mut resto);
    }

    pub fn buscar(&mut self, motivo: Motivo, solo: Option<Vec<u16>>, ahora: i64) -> Result<(), String> {
        if !self.encendida {
            return Err(String::from("la radio está apagada"));
        }
        if self.monitor.as_ref().is_some_and(|m| m.solo) {
            return Err(String::from("la tarjeta está en modo monitor"));
        }
        if let Some(b) = &mut self.busqueda {
            if motivo == Motivo::Pedida {
                b.motivo = motivo;
            }
            return Ok(());
        }
        let del_chip = self.hace(descarga::BUSQUEDA);
        if !del_chip && self.punto.is_some() {
            return Err(String::from("esta tarjeta no puede buscar mientras es punto de acceso"));
        }
        if self.union.as_ref().is_some_and(|u| !u.conectada()) {
            // Conectándose: la búsqueda la sacaría del canal.
            return Err(String::from("se está conectando; se puede buscar al terminar"));
        }
        self.asegurar_estacion()?;
        let mut lista = self.canales_por_buscar();
        if let Some(s) = solo {
            lista.retain(|c| s.contains(&c.0));
        }
        self.recorrer(motivo, lista, false, ahora)
    }

    fn recorrer(&mut self, motivo: Motivo, lista: Vec<(u16, bool)>, segunda: bool, ahora: i64) -> Result<(), String> {
        if lista.is_empty() {
            return Err(String::from("la región no deja usar ningún canal de los que tiene la tarjeta"));
        }
        let mut nombres = alloc::vec![Vec::new()];
        nombres.extend(self.ocultas());
        let del_chip = self.hace(descarga::BUSQUEDA);
        let mut b = Busqueda { motivo, fuera: false, hasta: ahora + PACIENCIA, del_chip, lista, siguiente: 0, nombres, segunda };
        if del_chip {
            self.turnar(&mut b.nombres);
            // Sin conexión se pregunta con una dirección al azar: no deja rastro.
            let mac = match azar::<6>() {
                Some(mut m) if self.union.is_none() => {
                    m[0] = (m[0] & 0xfc) | 2;
                    m
                }
                _ => self.mac_de(ESTACION),
            };
            let mut extra: [Vec<u8>; 3] = Default::default();
            for (n, banda) in Banda::TODAS.into_iter().enumerate() {
                let mhz = b.lista.iter().map(|c| c.0).find(|m| Banda::de_mhz(*m) == Some(banda));
                if let (Some(canal), Some(caps)) = (mhz.and_then(Canal::de_20), self.banda(banda)) {
                    Propias::de(caps, &canal, true).poner(&mut extra[n]);
                    if extra[n].len() > usize::from(self.caps.extra_busqueda) {
                        extra[n].clear();
                    }
                }
            }
            let que = Buscar {
                interfaz: ESTACION,
                canales: b.lista.clone(),
                nombres: b.nombres.clone(),
                bssid: DIFUSION,
                mac,
                extra,
                activa_ms: ACTIVA_MS,
                pasiva_ms: PASIVA_MS,
                vecinos_6ghz: self.tabla.vecinos_6ghz.clone(),
                suave: self.union.is_some() || self.punto.is_some(),
            };
            self.chip.buscar(&que).map_err(|f| format!("empezar a buscar: {}", f))?;
            self.busqueda = Some(b);
            return Ok(());
        }
        self.chip.recorriendo(ESTACION, true);
        b.hasta = ahora;
        self.busqueda = Some(b);
        self.revisar_busqueda(ahora);
        Ok(())
    }

    /// Venció el tiempo del canal, o la paciencia con el chip.
    pub fn revisar_busqueda(&mut self, ahora: i64) {
        let Some(b) = &mut self.busqueda else { return };
        if ahora < b.hasta {
            return;
        }
        if b.del_chip {
            let _ = self.chip.cancelar_busqueda(ESTACION);
            self.anotar(String::from("el chip no terminó de buscar en 30 s: se da por terminada"));
            return self.fin_busqueda(true, ahora);
        }
        let casa = self.union.as_ref().map(|u| u.enlaces[0].canal);
        if b.fuera
            && let Some(casa) = casa
        {
            b.fuera = false;
            b.hasta = ahora + EN_CASA;
            if let Err(f) = self.chip.poner_contexto(0, &casa) {
                self.quejarse("volver al canal de la conexión", f);
            }
            self.hacer_siesta(Some(Avisar::Despierto));
            return self.vaciar_colas(ahora);
        }
        let Some(&(mhz, activa)) = b.lista.get(b.siguiente) else { return self.fin_busqueda(false, ahora) };
        b.siguiente += 1;
        b.fuera = true;
        b.hasta = ahora + i64::from(if activa { ACTIVA_MS } else { PASIVA_MS }) * MS;
        let nombres = if activa { b.nombres.clone() } else { Vec::new() };
        if casa.is_some() {
            // El punto guarda lo que llegue mientras tanto.
            self.hacer_siesta(Some(Avisar::Duermo));
            self.chip.vaciar(ESTACION, false);
        }
        let Some(canal) = Canal::de_20(mhz) else { return };
        let mut r = self.chip.poner_contexto(0, &canal);
        if r.is_ok() && casa.is_none() {
            r = self.chip.ligar_contexto(ESTACION, 0, Some(0));
        }
        if let Err(f) = r {
            self.quejarse("cambiar de canal para buscar", f);
            return self.fin_busqueda(true, ahora);
        }
        let Some(propias) = self.banda(canal.banda).map(|c| Propias::de(c, &canal, true)) else { return };
        let propia = self.mac_de(ESTACION);
        for n in nombres {
            self.mandar_gestion(ESTACION, sonda(&propia, &DIFUSION, &n, &propias, &canal, &[]), None, None);
        }
    }

    pub fn fin_busqueda(&mut self, cancelada: bool, ahora: i64) {
        let Some(b) = self.busqueda.take() else { return };
        if !b.del_chip {
            self.chip.recorriendo(ESTACION, false);
            match self.union.as_ref().map(|u| u.enlaces[0].canal) {
                Some(casa) if b.fuera => {
                    if let Err(f) = self.chip.poner_contexto(0, &casa) {
                        self.quejarse("volver al canal de la conexión", f);
                    }
                    self.hacer_siesta(Some(Avisar::Despierto));
                }
                Some(_) => {}
                None => {
                    let _ = self.chip.ligar_contexto(ESTACION, 0, None);
                    let _ = self.chip.quitar_contexto(0);
                }
            }
        }
        if let Some(u) = &mut self.union {
            // Fuera del canal no se oyen las balizas propias.
            u.oida = ahora;
        }
        self.vaciar_colas(ahora);
        // Los puntos de 6 GHz de que avisaron otros y que esta vuelta no recorrió.
        if !cancelada && !b.segunda {
            let cortos: Vec<u32> = self.ocultas().iter().map(|n| ssid_corto(n)).collect();
            let faltan: Vec<(u16, bool)> = self
                .canales_por_buscar()
                .into_iter()
                .filter(|c| Banda::de_mhz(c.0) == Some(Banda::G6) && !b.lista.iter().any(|l| l.0 == c.0))
                .filter(|c| self.tabla.vecinos_6ghz.iter().any(|v| v.0 == c.0 && self.interesa(v.1, v.2, &cortos)))
                .collect();
            if !faltan.is_empty() && self.recorrer(b.motivo, faltan, true, ahora).is_ok() {
                return;
            }
        }
        let actual: Option<Mac> = self.union.as_ref().map(|u| u.enlaces[0].red.bssid);
        self.tabla.olvidar(ahora - MEMORIA, actual.as_ref());
        self.poner_region();
        self.avisar(aviso::REDES, self.tabla.redes.len() as u32);
        if b.motivo == Motivo::Sola {
            // Cada vez más espaciadas: de 5 a 60 s.
            self.espera_busqueda = (self.espera_busqueda * 2).clamp(5 * SEGUNDO, 60 * SEGUNDO);
        }
        self.proxima_busqueda = ahora + self.espera_busqueda.max(5 * SEGUNDO);
        if self.union.as_ref().is_some_and(|u| u.conectada()) {
            self.valorar_mudanza(ahora);
        } else {
            self.proximo_intento = ahora;
        }
    }

    /// Si vale la pena ir a oír a un vecino de 6 GHz: uno sin nombre, o el de una red
    /// que ya se oye o que se busca.
    fn interesa(&self, bssid: Mac, corto: Option<u32>, cortos: &[u32]) -> bool {
        let Some(corto) = corto else { return true };
        self.tabla.de(&bssid).is_none() && (cortos.contains(&corto) || self.tabla.redes.iter().any(|r| !r.ssid.is_empty() && ssid_corto(&r.ssid) == corto))
    }
}
