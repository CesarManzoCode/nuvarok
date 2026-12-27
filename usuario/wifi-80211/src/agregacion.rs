//! Cuándo se negocia el acuse por bloques de envío con cada estación y TID.

/// Tramas en un segundo que lo justifican.
const TRAMAS: u32 = 10;
const SEGUNDO: i64 = 1_000_000_000;
/// Lo que se espera la respuesta a un `ADDBA`.
const PLAZO: i64 = SEGUNDO;
/// Intentos seguidos sin éxito antes de esperar más.
const INTENTOS: u8 = 3;
const DESCANSO: i64 = 15 * SEGUNDO;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Estado {
    #[default]
    Nada,
    /// Se mandó el `ADDBA`.
    Pedido { dialogo: u8, plazo: i64 },
    Activo { ventana: u16, amsdu: bool },
}

/// La sesión de envío de un TID.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sesion {
    estado: Estado,
    desde: i64,
    cuantas: u32,
    fallos: u8,
    descansa: i64,
}

impl Sesion {
    /// Salió una trama. `true`: conviene negociar.
    pub fn trama(&mut self, ahora: i64) -> bool {
        if ahora.saturating_sub(self.desde) > SEGUNDO {
            self.desde = ahora;
            self.cuantas = 0;
        }
        self.cuantas = self.cuantas.saturating_add(1);
        self.estado == Estado::Nada && self.cuantas >= TRAMAS && ahora >= self.descansa
    }

    pub fn pedir(&mut self, dialogo: u8, ahora: i64) {
        self.estado = Estado::Pedido { dialogo, plazo: ahora.saturating_add(PLAZO) };
    }

    /// Contestó. `Some`: quedó activa, con esa ventana.
    pub fn respuesta(&mut self, dialogo: u8, estado: u16, ventana: u16, amsdu: bool, mia: u16, ahora: i64) -> Option<(u16, bool)> {
        match self.estado {
            Estado::Pedido { dialogo: d, .. } if d == dialogo => {}
            _ => return None,
        }
        if estado != 0 {
            self.fallo(ahora);
            return None;
        }
        // Una ventana de 0 deja elegir a quien envía.
        let v = if ventana == 0 { mia } else { ventana.min(mia) };
        self.estado = Estado::Activo { ventana: v, amsdu };
        self.fallos = 0;
        Some((v, amsdu))
    }

    /// `true` si se venció la espera: hay que deshacer lo preparado en el chip.
    pub fn vencer(&mut self, ahora: i64) -> bool {
        let vencida = matches!(self.estado, Estado::Pedido { plazo, .. } if ahora >= plazo);
        if vencida {
            self.fallo(ahora);
        }
        vencida
    }

    pub fn fallo(&mut self, ahora: i64) {
        self.estado = Estado::Nada;
        self.fallos = self.fallos.saturating_add(1);
        self.descansa = ahora.saturating_add(if self.fallos >= INTENTOS { DESCANSO } else { PLAZO });
    }

    pub fn terminar(&mut self) {
        self.estado = Estado::Nada;
    }

    pub fn activa(&self) -> bool {
        matches!(self.estado, Estado::Activo { .. })
    }

    pub fn amsdu(&self) -> bool {
        matches!(self.estado, Estado::Activo { amsdu: true, .. })
    }

    pub fn empezada(&self) -> bool {
        self.estado != Estado::Nada
    }

    /// El firmware la abrió por su cuenta.
    pub fn abierta(&mut self, ventana: u16) {
        self.estado = Estado::Activo { ventana, amsdu: false };
    }
}
