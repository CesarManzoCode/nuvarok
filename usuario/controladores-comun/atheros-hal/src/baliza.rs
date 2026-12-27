//! La baliza del punto de acceso: la trama que manda el servicio más el TIM, el
//! número de secuencia y la cuenta del cambio de canal, que se ponen en cada TBTT.

use alloc::vec::Vec;

use controlador::familias::wifi::Baliza;

/// El mapa de AID del TIM (hasta 2007).
const MAPA: usize = 251;

pub struct Armado {
    puesta: Option<Baliza>,
    mapa: [u8; MAPA],
    grupo_pendiente: bool,
    cuenta_dtim: u8,
    secuencia: u16,
    /// Balizas que faltan para cambiar de canal.
    cambio: Option<u8>,
}

impl Default for Armado {
    fn default() -> Armado {
        Armado { puesta: None, mapa: [0; MAPA], grupo_pendiente: false, cuenta_dtim: 0, secuencia: 0, cambio: None }
    }
}

/// Una baliza lista para salir.
pub struct Lista {
    pub trama: Vec<u8>,
    /// Es la baliza DTIM: detrás salen los grupos guardados.
    pub dtim: bool,
    /// La cuenta del cambio de canal llegó a cero.
    pub cambiar: bool,
}

impl Armado {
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
        // El mapa va desde un octeto par hasta el último con algo.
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

    /// Arma la de este TBTT. `grupos`: hay tramas de grupo esperando.
    pub fn siguiente(&mut self, grupos: bool) -> Option<Lista> {
        let b = self.puesta.as_ref()?;
        let periodo = b.dtim.max(1);
        if self.cuenta_dtim == 0 {
            self.cuenta_dtim = periodo;
        }
        self.cuenta_dtim -= 1;
        let dtim = self.cuenta_dtim == 0;
        let hay_grupo = dtim && (grupos || self.grupo_pendiente);
        let mut t = Vec::with_capacity(b.cabeza.len() + b.cola.len() + 8 + MAPA);
        t.extend_from_slice(&b.cabeza);
        self.elemento_tim(periodo, hay_grupo, &mut t);
        let cola_en = t.len();
        t.extend_from_slice(&b.cola);
        if t.len() < 24 {
            return None;
        }
        t[22..24].copy_from_slice(&(self.secuencia << 4).to_le_bytes());
        self.secuencia = (self.secuencia + 1) & 0xfff;
        let mut cambiar = false;
        if let (Some(cuenta), Some(donde)) = (self.cambio, b.cuenta_cambio) {
            let resta = cuenta.saturating_sub(1);
            if let Some(o) = t.get_mut(cola_en + usize::from(donde)) {
                *o = resta;
            }
            cambiar = resta == 0;
            self.cambio = (resta > 0).then_some(resta);
        }
        Some(Lista { trama: t, dtim, cambiar })
    }
}
