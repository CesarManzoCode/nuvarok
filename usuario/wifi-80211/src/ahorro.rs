//! Ahorro de energía: el TIM, cuándo dormir y despertar, U-APSD y los acuerdos TWT.

use alloc::vec::Vec;

use controlador::familias::wifi::{Acceso, Ahorro, Twt};

use crate::accion::categoria;
use crate::elementos::{id, poner_elemento};
use crate::u16le;

/// Lo que dice el TIM de una baliza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tim {
    /// Balizas que faltan para el DTIM y cada cuántas va.
    pub cuenta: u8,
    pub periodo: u8,
    /// Hay tramas de grupo tras esta baliza.
    pub grupo: bool,
    /// Hay para este equipo.
    pub mio: bool,
}

pub fn leer_tim(cuerpo: &[u8], aid: u16) -> Option<Tim> {
    let &[cuenta, periodo, control, ref mapa @ ..] = cuerpo else { return None };
    // El mapa es parcial: empieza en el byte que dice el control, siempre par.
    let desde = usize::from(control & 0xfe);
    let byte = usize::from(aid / 8);
    let mio = aid != 0 && byte.checked_sub(desde).and_then(|n| mapa.get(n)).is_some_and(|b| b >> (aid % 8) & 1 != 0);
    Some(Tim { cuenta, periodo, grupo: control & 1 != 0, mio })
}

/// El TIM de un punto propio: `hay` son los AID con tramas guardadas.
pub fn escribir_tim(cuenta: u8, periodo: u8, grupo: bool, hay: &[u16]) -> Vec<u8> {
    let mut mapa = [0u8; 251];
    for a in hay {
        if let Some(b) = mapa.get_mut(usize::from(a / 8)) {
            *b |= 1 << (a % 8);
        }
    }
    let primero = mapa.iter().position(|b| *b != 0).unwrap_or(0) & !1;
    let ultimo = mapa.iter().rposition(|b| *b != 0).unwrap_or(primero);
    let mut c = alloc::vec![cuenta, periodo, primero as u8 | u8::from(grupo)];
    c.extend_from_slice(&mapa[primero..=ultimo.max(primero)]);
    let mut r = Vec::new();
    poner_elemento(&mut r, id::TIM, &c);
    r
}

/// Lo que hay que mandarle al punto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Avisar {
    /// Una nula que dice que se duerme.
    Duermo,
    /// Una nula que dice que se despertó: el punto suelta todo lo guardado.
    Despierto,
    /// Pedir la siguiente guardada.
    Poll,
    /// Una nula de QoS que abre un periodo de servicio en estas categorías.
    Disparo(Acceso),
}

/// Cuándo duerme una estación cuyo chip no lo lleva solo.
#[derive(Debug, Default)]
pub struct Siesta {
    como: Ahorro,
    duerme: bool,
    /// El último tráfico de datos (ns).
    ultimo: i64,
}

impl Siesta {
    /// Contesta lo que hay que mandar si con esto deja de dormir.
    pub fn configurar(&mut self, como: Ahorro, ahora: i64) -> Option<Avisar> {
        self.como = como;
        self.ultimo = ahora;
        (!como.activo && core::mem::take(&mut self.duerme)).then_some(Avisar::Despierto)
    }

    pub fn duerme(&self) -> bool {
        self.duerme
    }

    /// Hubo tráfico. Con U-APSD en su categoría, lo enviado ya dispara el periodo y
    /// se sigue durmiendo.
    pub fn trafico(&mut self, ahora: i64, enviado: Option<Acceso>) -> Option<Avisar> {
        self.ultimo = ahora;
        let entregable = enviado.is_some_and(|a| self.como.uapsd & bit_uapsd(a) != 0);
        if entregable {
            return None;
        }
        (enviado.is_some() && core::mem::take(&mut self.duerme)).then_some(Avisar::Despierto)
    }

    /// Llegó una baliza.
    pub fn baliza(&mut self, tim: &Tim) -> Option<Avisar> {
        if !(self.duerme && tim.mio) {
            return None;
        }
        // Con todas las categorías en U-APSD el TIM habla de ellas: basta un disparo.
        if self.como.uapsd & 0xf == 0xf {
            return Some(Avisar::Disparo(Acceso::Voz));
        }
        self.duerme = false;
        Some(Avisar::Despierto)
    }

    /// Al recibir una con el bit de más datos estando dormida.
    pub fn quedan_mas(&self) -> Option<Avisar> {
        self.duerme.then_some(Avisar::Poll)
    }

    /// Se llama de vez en cuando.
    pub fn revisar(&mut self, ahora: i64) -> Option<Avisar> {
        let espera = i64::from(self.como.espera_ms.max(20)) * 1_000_000;
        if !self.como.activo || self.duerme || ahora.saturating_sub(self.ultimo) < espera {
            return None;
        }
        self.duerme = true;
        Some(Avisar::Duermo)
    }

    /// La que decía que se dormía no llegó: el punto lo cree despierto.
    pub fn no_llego(&mut self, ahora: i64) {
        self.duerme = false;
        self.ultimo = ahora;
    }
}

/// El bit de una categoría en los campos de U-APSD del aire.
pub fn bit_uapsd(a: Acceso) -> u8 {
    match a {
        Acceso::Voz => 1,
        Acceso::Video => 2,
        Acceso::Fondo => 4,
        Acceso::Normal => 8,
    }
}

// --- TWT -------------------------------------------------------------------------------------------

/// Órdenes de una negociación.
pub mod orden_twt {
    pub const PIDE: u8 = 0;
    pub const SUGIERE: u8 = 1;
    pub const EXIGE: u8 = 2;
    pub const ACEPTA: u8 = 4;
    pub const OTRO: u8 = 5;
    pub const DICTA: u8 = 6;
    pub const RECHAZA: u8 = 7;
}

/// Un acuerdo individual: orden y parámetros. `None` si es de difusión o cortado.
pub fn leer_twt(c: &[u8]) -> Option<(u8, Twt)> {
    let control = *c.first()?;
    // Bit 3: de difusión. Bit 5: la duración va en unidades de 1024 µs.
    if control & 0x08 != 0 || c.len() < 15 {
        return None;
    }
    let tipo = u16le(c, 1)?;
    let mut duracion = u16::from(c[11]);
    if control & 0x20 != 0 {
        duracion *= 4;
    }
    let t = Twt {
        flujo: (tipo >> 7 & 7) as u8,
        anunciado: tipo & 0x40 == 0,
        con_disparo: tipo & 0x10 != 0,
        inicio: u64::from_le_bytes(c.get(3..11)?.try_into().ok()?),
        mantisa: u16le(c, 12)?,
        exponente: (tipo >> 10 & 0x1f) as u8,
        duracion: duracion.min(255) as u8,
        canal: c[14],
    };
    Some(((tipo >> 1 & 7) as u8, t))
}

/// La trama (desde la categoría) que pide o contesta un acuerdo.
pub fn poner_twt(dialogo: u8, pide: bool, orden: u8, t: &Twt) -> Vec<u8> {
    let tipo = u16::from(pide)
        | u16::from(orden & 7) << 1
        | u16::from(t.con_disparo) << 4
        // Implícito: los siguientes se calculan con el intervalo.
        | 1 << 5
        | u16::from(!t.anunciado) << 6
        | u16::from(t.flujo & 7) << 7
        | u16::from(t.exponente & 0x1f) << 10;
    let mut e = alloc::vec![0u8];
    e.extend_from_slice(&tipo.to_le_bytes());
    e.extend_from_slice(&t.inicio.to_le_bytes());
    e.push(t.duracion);
    e.extend_from_slice(&t.mantisa.to_le_bytes());
    e.push(t.canal);
    let mut c = alloc::vec![categoria::TWT, 6, dialogo];
    poner_elemento(&mut c, id::TWT, &e);
    c
}

pub fn quitar_twt(flujo: u8) -> Vec<u8> {
    alloc::vec![categoria::TWT, 7, flujo & 7]
}

/// Un acuerdo con ese intervalo y ese tiempo despierto, en µs.
pub fn acuerdo(flujo: u8, intervalo_us: u64, despierto_us: u32) -> Twt {
    let mut exponente = 0u8;
    let mut m = intervalo_us.max(1);
    while m > 0xffff && exponente < 31 {
        m >>= 1;
        exponente += 1;
    }
    Twt {
        flujo,
        anunciado: false,
        con_disparo: true,
        inicio: 0,
        mantisa: m.min(0xffff) as u16,
        exponente,
        duracion: despierto_us.div_ceil(256).clamp(1, 255) as u8,
        canal: 0,
    }
}

/// Si el punto admite acuerdos: el bit de quien responde en `HE Capabilities`.
pub fn responde_twt(he: &[u8]) -> bool {
    he.first().is_some_and(|b| b & 0x04 != 0)
}

/// Si el chip los pide.
pub fn pide_twt(he: &[u8]) -> bool {
    he.first().is_some_and(|b| b & 0x02 != 0)
}
