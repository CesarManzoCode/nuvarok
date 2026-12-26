//! Un aparato de audio (A2DP, HFP, HSP o LE Audio) visto por el módulo de
//! `sonido`. El servicio de Bluetooth codifica y decodifica; aquí solo va PCM.

/// El servicio de sonido lo entrega como `AparatoModulo::Otro` con este bus.
pub const BUS: &str = "bluetooth";
/// El identificador con que se publica: `Regla::otro(BUS, ID)`.
pub const ID: &str = "audio";

/// Del servicio al módulo.
pub mod aviso {
    /// La lista entera de puntos: cuántos (`u8`) y cada uno como `Punto`.
    pub const PUNTOS: u32 = 1;
    /// Flujo (`u32`), bytes de PCM que ya salieron (`u64`) y vacíos (`u64`).
    pub const POSICION: u32 = 2;
    /// Flujo (`u32`) y PCM capturado.
    pub const CAPTURA: u32 = 3;
    /// Flujo (`u32`) y por qué dejó de servir.
    pub const AVERIA: u32 = 4;
}

/// Del módulo al servicio.
pub mod pedido {
    /// Flujo (`u32`), punto (`u32`), frecuencia (`u32`), bits (`u8`) y canales
    /// (`u8`) → adelanto y latencia en µs (`u32`).
    pub const ABRIR: u32 = 1;
    /// Flujo (`u32`) y PCM (sin respuesta).
    pub const DATOS: u32 = 2;
    pub const INICIAR: u32 = 3;
    pub const DETENER: u32 = 4;
    pub const CERRAR: u32 = 5;
    /// Punto (`u32`), volumen 0..=100 (`u8`) y silencio (`u8`) → 1 si lo aplica
    /// el aparato.
    pub const VOLUMEN: u32 = 6;
    pub const SUSPENDER: u32 = 7;
    pub const REANUDAR: u32 = 8;
}

/// Qué es un punto.
pub mod clase {
    pub const AURICULARES: u8 = 1;
    pub const ALTAVOZ: u8 = 2;
    pub const MICROFONO: u8 = 3;
    pub const LINEA: u8 = 4;
}

/// Lo que el anillo del módulo guarda como mucho, en µs de audio.
pub const ANILLO_US: u64 = 200_000;

/// Un punto de salida o de entrada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Punto {
    pub id: u32,
    pub entrada: bool,
    /// `clase::*`.
    pub clase: u8,
    pub nombre: alloc::string::String,
    /// Frecuencia y canales del códec en uso: es lo único que se admite.
    pub frecuencia: u32,
    pub canales: u8,
    pub latencia_us: u32,
    /// El aparato tiene su propio volumen.
    pub volumen_propio: bool,
    /// Para mostrar: el códec y el perfil.
    pub detalle: alloc::string::String,
}

impl Punto {
    pub fn escribir(&self, m: crate::Mensaje) -> crate::Mensaje {
        m.u32(self.id)
            .u8(u8::from(self.entrada))
            .u8(self.clase)
            .texto(&self.nombre)
            .u32(self.frecuencia)
            .u8(self.canales)
            .u32(self.latencia_us)
            .u8(u8::from(self.volumen_propio))
            .texto(&self.detalle)
    }

    pub fn leer(l: &mut crate::Lector) -> Option<Punto> {
        Some(Punto {
            id: l.u32()?,
            entrada: l.u8()? != 0,
            clase: l.u8()?,
            nombre: crate::texto(l)?,
            frecuencia: l.u32()?,
            canales: l.u8()?,
            latencia_us: l.u32()?,
            volumen_propio: l.u8()? != 0,
            detalle: crate::texto(l)?,
        })
    }
}
