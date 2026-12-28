//! El sueño de la radio de una estación. El protocolo (las nulas y los
//! PS-Poll) lo lleva el servicio; aquí solo se apaga la radio cuando el punto ya
//! sabe que dormimos, y el firmware la enciende solo antes de cada baliza.

use controlador::Fallo;
use controlador::familias::wifi::{Ahorro, Mac, Modo};

use super::Modulo;
use crate::enlace::orden;
use crate::firmware::puede;
use crate::mac;

/// La orden al firmware: dormir hasta el próximo TBTT, o despertar ya.
const DORMIR: u32 = 0x1000 | 1;
const DESPERTAR: u32 = 1;
/// El elemento TIM de una baliza y dónde empiezan los elementos.
const TIM: u8 = 5;
const ELEMENTOS: usize = 36;

#[derive(Default)]
pub struct Siesta {
    /// El servicio pide ahorrar.
    pedido: bool,
    /// El punto acusó una trama con el bit de ahorro puesto.
    anunciado: bool,
    /// Se ordenó dormir y el firmware no ha despertado.
    dormida: bool,
    /// Buscando en otros canales.
    fuera: bool,
    aid: u16,
    intervalo: u16,
    dtim: u8,
    /// Ya están puestos los relojes de baliza de estación.
    relojes: bool,
}

/// Lo que el TIM de una baliza dice: si hay tramas para este AID o de grupo.
fn hay_algo(baliza: &[u8], aid: u16) -> bool {
    let mut resto = baliza.get(ELEMENTOS..).unwrap_or(&[]);
    while let [id, largo, cola @ ..] = resto {
        let Some(cuerpo) = cola.get(..usize::from(*largo)) else { break };
        if *id == TIM {
            let [_, _, control, mapa @ ..] = cuerpo else { return true };
            let desde = usize::from(control & 0xfe);
            let mio = usize::from(aid / 8)
                .checked_sub(desde)
                .and_then(|n| mapa.get(n))
                .is_some_and(|b| b >> (aid % 8) & 1 != 0);
            return mio || control & 1 != 0;
        }
        resto = cola.get(usize::from(*largo)..).unwrap_or(&[]);
    }
    // Sin TIM no se sabe: mejor despierta.
    true
}

impl Siesta {
    pub fn enlace(&mut self, asociado: bool, aid: u16, intervalo: u16, dtim: u8) {
        self.aid = if asociado { aid } else { 0 };
        self.intervalo = intervalo;
        self.dtim = dtim;
    }

    /// El firmware avisa antes de cada TBTT en qué estado está.
    pub fn estado_del_firmware(&mut self, datos: &[u8]) {
        if let Some(&[a, b, _, _]) = datos.get(..4) {
            self.dormida = u16::from_le_bytes([a, b]) & 0x0fff != 0;
        }
    }

    /// El chip se volvió a arrancar: no queda nada puesto.
    pub fn olvidar(&mut self) {
        self.anunciado = false;
        self.dormida = false;
        self.relojes = false;
    }
}

impl Modulo {
    fn sabe_dormir(&self) -> bool {
        let necesarias = puede::AHORRO | puede::AHORRO_5G;
        self.ficha.capacidades & necesarias == necesarias
    }

    /// La única interfaz es una estación asociada.
    fn estacion_sola(&self) -> Option<Mac> {
        match self.interfaces.as_slice() {
            [p] if p.interfaz.modo == Modo::Estacion && self.siesta.aid != 0 => Some(self.bssid),
            _ => None,
        }
    }

    fn mandar_sueno(&mut self, dormir: bool) -> Result<(), Fallo> {
        if self.siesta.dormida == dormir {
            return Ok(());
        }
        let estado = if dormir { DORMIR } else { DESPERTAR };
        self.t.ordenar(orden::AHORRO, &estado.to_le_bytes(), 0)?;
        self.siesta.dormida = dormir;
        Ok(())
    }

    fn dormir_si_se_puede(&mut self) {
        let se_puede = self.siesta.pedido
            && self.siesta.anunciado
            && !self.siesta.fuera
            && self.encendida
            && self.estacion_sola().is_some()
            && self.envios.quieto();
        if se_puede {
            let r = self.mandar_sueno(true);
            self.anotar_si_falla("dormir la radio", r);
        }
    }

    /// Algo necesita la radio; hasta el próximo anuncio no se vuelve a dormir.
    pub(super) fn radio_despierta(&mut self) {
        self.siesta.anunciado = false;
        let r = self.mandar_sueno(false);
        self.anotar_si_falla("despertar la radio", r);
    }

    pub(super) fn configurar_ahorro(&mut self, como: &Ahorro) -> Result<(), Fallo> {
        if como.activo && !self.sabe_dormir() {
            return Err(Fallo::no_soportado("el ahorro de energía con este firmware"));
        }
        self.siesta.pedido = como.activo;
        if !como.activo {
            self.radio_despierta();
        }
        self.relojes_de_sueno()
    }

    /// Los relojes de baliza de una estación: con ellos el firmware sabe cuándo
    /// despertar. Los del punto de acceso tienen preferencia.
    pub(super) fn relojes_de_sueno(&mut self) -> Result<(), Fallo> {
        if !self.encendida || self.balizas.activa().is_some() {
            self.siesta.relojes = false;
            return Ok(());
        }
        let quiere = self.siesta.pedido && self.siesta.intervalo >= 15 && self.estacion_sola().is_some();
        if quiere {
            mac::balizas_de_estacion(&mut self.t, self.siesta.intervalo, self.siesta.dtim)?;
        } else if self.siesta.relojes {
            mac::balizas(&mut self.t, None)?;
        }
        self.siesta.relojes = quiere;
        Ok(())
    }

    /// Antes de mandar cualquier trama.
    pub(super) fn despertar_para_enviar(&mut self) {
        let r = self.mandar_sueno(false);
        self.anotar_si_falla("despertar la radio", r);
    }

    /// Tras los estados de envío: el anuncio de sueño llegó o no, y una trama sin
    /// el bit deshace el anuncio.
    pub(super) fn tras_los_envios(&mut self) {
        if let Some(anunciado) = self.envios.sueno.take() {
            self.siesta.anunciado = anunciado;
        }
        self.dormir_si_se_puede();
    }

    /// Cada baliza del punto: si no hay nada para este equipo, a dormir.
    pub(super) fn ver_baliza(&mut self, trama: &[u8]) {
        let Some(bssid) = self.estacion_sola() else { return };
        if trama.first() != Some(&0x80) || trama.get(10..16) != Some(&bssid[..]) || !self.siesta.pedido {
            return;
        }
        if hay_algo(trama, self.siesta.aid) {
            let r = self.mandar_sueno(false);
            self.anotar_si_falla("despertar la radio", r);
        } else {
            self.dormir_si_se_puede();
        }
    }

    pub(super) fn radio_fuera(&mut self, fuera: bool) {
        self.siesta.fuera = fuera;
        if fuera {
            self.radio_despierta();
        }
    }
}
