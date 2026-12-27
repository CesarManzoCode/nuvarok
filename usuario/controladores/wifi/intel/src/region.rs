//! Qué canales se pueden usar y cómo. Desde 2015 lo lleva el firmware (LAR): se le
//! pregunta por el país y contesta con las marcas de cada canal; en los anteriores
//! valen las grabadas.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Banda, CanalChip, Evento, limite, mhz_de};
use intel_wifi::{Arma, Paq, en8, en16, en32};

use crate::chip::Chip;
use crate::modelos::FormaNvm;

/// Las marcas de un canal en la NVM y en la respuesta de la región.
const VALIDO: u32 = 1 << 0;
const ACTIVO: u32 = 1 << 3;
const RADAR: u32 = 1 << 4;
const INTERIORES: u32 = 1 << 5;
const A40: u32 = 1 << 9;
const A80: u32 = 1 << 10;
const A160: u32 = 1 << 11;
const A320: u32 = 1 << 12;

/// Lo más que emiten estos chips, en dBm; el firmware recorta por canal.
pub const POTENCIA: i8 = 22;

/// Lo dijo una red cercana.
const DE_LA_RED: u8 = 5;
/// Para preguntar por el que ya rige (con `ZZ`).
pub const EL_QUE_RIGE: u8 = 0x10;

/// Lo que un país no permite en ninguno de sus canales de 5 y 6 GHz.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tope {
    pub sin_40: bool,
    pub sin_80: bool,
    pub sin_160: bool,
    pub sin_320: bool,
    pub sin_he: bool,
    pub sin_eht: bool,
}

impl Tope {
    /// Lo entiende según la versión de la respuesta: sus bits cambiaron tres veces.
    fn de(cap: u32, version: u8) -> Tope {
        let no = |b: u32| cap & 1 << b == 0;
        let si = |b: u32| cap & 1 << b != 0;
        match version {
            8.. => Tope { sin_40: false, sin_80: no(4), sin_160: no(3), sin_320: no(16), sin_he: si(13), sin_eht: si(8) },
            6 | 7 => Tope { sin_40: no(8), sin_80: no(4), sin_160: no(3), sin_320: true, sin_he: si(10), sin_eht: true },
            _ => Tope { sin_40: si(7), sin_80: no(3), sin_160: no(2), sin_320: true, sin_he: si(10), sin_eht: true },
        }
    }
}

/// Los números de canal en el orden de la NVM: 14 de 2.4 GHz, los de 5 y los de 6.
fn numeros(forma: FormaNvm) -> Vec<(Banda, u8)> {
    let mut v: Vec<(Banda, u8)> = (1..=14).map(|n| (Banda::G2, n)).collect();
    if forma == FormaNvm::Extendida {
        v.extend((36..=144).step_by(4).chain((149..=181).step_by(4)).map(|n| (Banda::G5, n)));
        v.extend((1..=233).step_by(4).map(|n| (Banda::G6, n)));
    } else {
        v.extend((36..=64).step_by(4).chain((100..=144).step_by(4)).chain((149..=165).step_by(4)).map(|n| (Banda::G5, n)));
    }
    v
}

/// Los canales que valen, de sus marcas.
pub fn canales(marcas: &[u32], tope: Tope, forma: FormaNvm) -> Vec<(Banda, CanalChip)> {
    let mut lista = Vec::new();
    for (n, ((banda, numero), m)) in numeros(forma).into_iter().zip(marcas.iter().copied()).enumerate() {
        // El 181 y otros del final no tienen frecuencia aceptada en ningún lado.
        let Some(mhz) = mhz_de(banda, numero) else { continue };
        if m & VALIDO == 0 {
            continue;
        }
        let mut l = 0;
        let poner = |l: &mut u16, si: bool, b: u16| {
            if si {
                *l |= b;
            }
        };
        let alto = banda != Banda::G2;
        let (sin_arriba, sin_abajo) = match banda {
            Banda::G2 => (numero > 9, numero < 5),
            // Van de a parejas, contando desde el 36.
            Banda::G5 => (n % 2 == 1, n % 2 == 0),
            Banda::G6 => (false, false),
        };
        let sin_40 = m & A40 == 0 || alto && tope.sin_40;
        poner(&mut l, sin_40 || sin_arriba, limite::SIN_40_ARRIBA);
        poner(&mut l, sin_40 || sin_abajo, limite::SIN_40_ABAJO);
        poner(&mut l, !alto || m & A80 == 0 || tope.sin_80, limite::SIN_80);
        poner(&mut l, !alto || m & A160 == 0 || tope.sin_160, limite::SIN_160);
        poner(&mut l, banda != Banda::G6 || m & A320 == 0 || tope.sin_320, limite::SIN_320);
        poner(&mut l, m & ACTIVO == 0, limite::SOLO_ESCUCHAR);
        poner(&mut l, m & RADAR != 0, limite::RADAR);
        poner(&mut l, m & INTERIORES != 0, limite::SOLO_INTERIORES);
        poner(&mut l, tope.sin_he, limite::SIN_HE);
        poner(&mut l, tope.sin_eht, limite::SIN_EHT);
        lista.push((banda, CanalChip { mhz, potencia_max: POTENCIA, limites: l }));
    }
    lista
}

impl Chip {
    /// El firmware lleva la regla y no se le puede ampliar.
    pub fn region_propia(&self) -> bool {
        self.u.capa(1) && (self.m.nvm != FormaNvm::Extendida || self.nvm.lar)
    }

    /// Le dice al firmware el país (`ZZ`: ninguno) y toma los canales que contesta.
    /// Devuelve si cambiaron.
    pub fn pedir_pais(&mut self, pais: [u8; 2], fuente: u8) -> Result<bool, Fallo> {
        let mut a = Arma::nueva();
        a.h(u16::from(pais[0]) << 8 | u16::from(pais[1])).b(fuente).b(0).ceros(24);
        let r = self.orden(0, 0xc8, &a)?;
        let version = self.u.version_aviso(1, 0xc8, 3);
        let (cap, de, cuantos) = match version {
            8.. => (en32(&r, 8), en8(&r, 16), 20),
            4..=7 => (u32::from(en16(&r, 6)), en8(&r, 12), 16),
            _ => (u32::from(en8(&r, 6)), en8(&r, 7), 12),
        };
        if r.len() < cuantos + 4 {
            return Err(Fallo::protocolo(format!("la región contestó {} bytes (versión {})", r.len(), version)));
        }
        let (estado, rige) = (en32(&r, 0), en16(&r, 4).to_be_bytes());
        let n = (en32(&r, cuantos) as usize).min((r.len() - cuantos - 4) / 4);
        if n == 0 {
            return Err(Fallo::protocolo(format!("el firmware no dio canales para el país {:02x?} (estado {})", pais, estado)));
        }
        let marcas: Vec<u32> = (0..n).map(|i| en32(&r, cuantos + 4 + 4 * i)).collect();
        // 0: canales nuevos; 4: el país pedido no se admite y rige otro.
        let cambio = matches!(estado, 0 | 4) || self.pais != rige;
        self.pais = rige;
        self.fuente_pais = de;
        self.diario.anotar(format!(
            "región {}{} (fuente {}, estado {}): {} canales",
            char::from(rige[0]),
            char::from(rige[1]),
            de,
            estado,
            marcas.iter().filter(|m| **m & VALIDO != 0).count()
        ));
        let lista = canales(&marcas, Tope::de(cap, version), self.m.nvm);
        self.poner_canales(lista);
        Ok(cambio)
    }

    /// El firmware oyó un país (en una baliza o por la red móvil) y pide que se le
    /// confirme.
    pub fn aviso_pais(&mut self, p: &Paq) {
        let pais = en16(&p.datos, 0).to_be_bytes();
        let fuente = en8(&p.datos, 2);
        if p.datos.len() < 3 || fuente == DE_LA_RED && self.interfaces.iter().any(|i| i.asociada()) {
            return;
        }
        match self.pedir_pais(pais, fuente) {
            Ok(true) => {
                let pais = self.pais;
                self.evento(Evento::Region { pais });
            }
            Ok(false) => {}
            Err(f) => self.diario.avisar(format!("cambiar de región: {}", f)),
        }
    }
}
