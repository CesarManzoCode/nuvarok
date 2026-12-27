//! El canal AUX de DisplayPort y eDP: una transacción (`pantalla::canal_aux::Aux`).
//! Los reintentos y los trozos los pone `pantalla`. Quien llama deja encendido
//! antes lo que el puerto necesite (pozo de energía, VDD del panel).

use alloc::format;

use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use pantalla::canal_aux::{Aux, Contestacion};

/// Lo que miden los datos del canal: 5 registros.
const DATOS: usize = 20;

const ENVIANDO: u32 = 1 << 31;
const HECHO: u32 = 1 << 30;
const ERROR_PLAZO: u32 = 1 << 28;
const ERROR_RECIBIDO: u32 = 1 << 25;
const LARGO_DESPLAZA: u32 = 20;
const LARGO_MASCARA: u32 = 0x1f << LARGO_DESPLAZA;
/// Desde Meteor Lake, el pedido de energía del canal: se conserva (en los
/// anteriores de generación 9 en adelante ese bit no se usa).
const PEDIDO_ENERGIA: u32 = 1 << 19;

/// Dirección del registro de control del canal `canal` (0 = A) en los chips sin
/// PCH aparte de gen 4 (G4x) y en Skylake y siguientes.
pub fn ctl_ddi(canal: u8) -> usize {
    0x6_4010 + 0x100 * usize::from(canal)
}

/// En Valleyview y Cherryview (los canales B, C y D).
pub fn ctl_vlv(canal: u8) -> usize {
    0x18_0000 + ctl_ddi(canal)
}

/// Con PCH (Ironlake a Broadwell): el A está en el procesador y los demás en el PCH.
pub fn ctl_pch(canal: u8) -> usize {
    if canal == 0 { ctl_ddi(0) } else { 0xe_4110 + 0x100 * usize::from(canal - 1) }
}

/// Cómo se programa el registro de control según la generación.
#[derive(Clone, Copy, Debug)]
pub enum RelojAux {
    /// Generaciones 4 a 8: el divisor deja el bit a 2 MHz (el reloj de
    /// referencia del canal en kHz entre 2000). `segundo` es el que se prueba si
    /// el primero no contesta (PCH LynxPoint-H); 0 si no hay. `plazo_600` usa
    /// 600 µs en vez de 400 (Broadwell).
    Divisor { primero: u32, segundo: u32, plazo_600: bool },
    /// Generación 9 y siguientes: el reloj lo saca el hardware.
    Sincronia {
        /// Puerto USB-C en modo Thunderbolt.
        tbt: bool,
    },
}

/// Un canal AUX.
pub struct CanalAux<'a> {
    pub regs: &'a Registros,
    /// Registro de control; los 5 de datos van detrás.
    pub ctl: usize,
    pub reloj: RelojAux,
}

impl CanalAux<'_> {
    fn datos(&self, n: usize) -> usize {
        self.ctl + 4 + 4 * n
    }

    fn control(&self, largo: usize, divisor: u32) -> u32 {
        let largo = (largo as u32) << LARGO_DESPLAZA;
        let comun = ENVIANDO | HECHO | ERROR_PLAZO | ERROR_RECIBIDO | largo;
        match self.reloj {
            RelojAux::Divisor { plazo_600, .. } => {
                // Precarga: 3 unidades de 2 µs sobre el mínimo del hardware.
                let plazo = if plazo_600 { 1 << 26 } else { 0 };
                comun | plazo | 3 << 16 | divisor & 0x7ff
            }
            RelojAux::Sincronia { tbt } => {
                // Plazo máximo; sincronía de 32 pulsos y de 18 en el despertar rápido.
                let energia = self.regs.leer32(self.ctl) & PEDIDO_ENERGIA;
                comun | energia | 3 << 26 | u32::from(tbt) << 11 | (18 - 1) << 5 | (32 - 1)
            }
        }
    }

    /// Manda `mensaje` y deja lo contestado en `respuesta`; da sus bytes.
    fn mandar(&self, mensaje: &[u8], respuesta: &mut [u8; DATOS], divisor: u32) -> Result<usize, Fallo> {
        if !espera::hasta(3_000, || self.regs.leer32(self.ctl) & ENVIANDO == 0) {
            let v = self.regs.leer32(self.ctl);
            return Err(Fallo::nuevo(Causa::Lleno, format!("canal AUX {:#x} ocupado: {:#010x}", self.ctl, v)));
        }
        for (n, trozo) in mensaje.chunks(4).enumerate() {
            let mut palabra = [0u8; 4];
            palabra[..trozo.len()].copy_from_slice(trozo);
            // El primer byte va en los 8 bits altos.
            self.regs.escribir32(self.datos(n), u32::from_be_bytes(palabra));
        }
        self.regs.escribir32(self.ctl, self.control(mensaje.len(), divisor));
        let termino = espera::hasta(10_000, || self.regs.leer32(self.ctl) & ENVIANDO == 0);
        let estado = self.regs.leer32(self.ctl);
        if estado == u32::MAX {
            return Err(Fallo::ausente("el canal AUX"));
        }
        // Los bits de estado se borran escribiéndolos.
        self.regs.escribir32(self.ctl, estado & !ENVIANDO | HECHO | ERROR_PLAZO | ERROR_RECIBIDO);
        if !termino {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el canal AUX {:#x} no terminó: {:#010x}", self.ctl, estado)));
        }
        if estado & ERROR_PLAZO != 0 {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("canal AUX {:#x}: el monitor no contesta ({:#010x})", self.ctl, estado)));
        }
        if estado & ERROR_RECIBIDO != 0 {
            return Err(Fallo::protocolo(format!("canal AUX {:#x}: error al recibir ({:#010x})", self.ctl, estado)));
        }
        if estado & HECHO == 0 {
            return Err(Fallo::protocolo(format!("canal AUX {:#x}: sin marca de hecho ({:#010x})", self.ctl, estado)));
        }
        let largo = ((estado & LARGO_MASCARA) >> LARGO_DESPLAZA) as usize;
        if largo == 0 || largo > DATOS {
            return Err(Fallo::protocolo(format!("canal AUX {:#x}: contestó {} bytes ({:#010x})", self.ctl, largo, estado)));
        }
        for (n, trozo) in respuesta[..largo].chunks_mut(4).enumerate() {
            let palabra = self.regs.leer32(self.datos(n)).to_be_bytes();
            let l = trozo.len();
            trozo.copy_from_slice(&palabra[..l]);
        }
        Ok(largo)
    }
}

impl Aux for CanalAux<'_> {
    fn transaccion(&mut self, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        if escribir.len() > 16 || leer.len() > 16 {
            return Err(Fallo::nuevo(Causa::Argumento, "una transacción AUX lleva 16 bytes como mucho"));
        }
        let mut mensaje = [0u8; DATOS];
        mensaje[0] = orden << 4 | (direccion >> 16) as u8 & 0xf;
        mensaje[1] = (direccion >> 8) as u8;
        mensaje[2] = direccion as u8;
        let datos = escribir.len().max(leer.len());
        let largo = if datos == 0 {
            // Solo la dirección.
            3
        } else {
            mensaje[3] = (datos - 1) as u8;
            mensaje[4..4 + escribir.len()].copy_from_slice(escribir);
            4 + escribir.len()
        };
        let (primero, segundo) = match self.reloj {
            RelojAux::Divisor { primero, segundo, .. } => (primero, segundo),
            RelojAux::Sincronia { .. } => (0, 0),
        };
        let mut respuesta = [0u8; DATOS];
        let mut hecho = self.mandar(&mensaje[..largo], &mut respuesta, primero);
        if segundo != 0 && hecho.as_ref().is_err_and(|f| f.causa == Causa::PlazoVencido) {
            hecho = self.mandar(&mensaje[..largo], &mut respuesta, segundo);
        }
        let n = hecho?;
        let codigo = respuesta[0] >> 4;
        let bytes = if !leer.is_empty() {
            let llegaron = (n - 1).min(leer.len());
            leer[..llegaron].copy_from_slice(&respuesta[1..1 + llegaron]);
            llegaron
        } else if codigo & 3 == 0 && n > 1 {
            // Escritura a medias: el segundo byte dice cuántos aceptó.
            usize::from(respuesta[1]).min(escribir.len())
        } else if codigo & 3 == 0 {
            escribir.len()
        } else {
            0
        };
        Ok(Contestacion { codigo, bytes })
    }
}
