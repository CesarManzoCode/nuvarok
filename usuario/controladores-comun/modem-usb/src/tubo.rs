//! Las transferencias bulk de una interfaz.

use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Transferencia};
use controlador::{Avisos, Causa, Fallo, espera};

/// Lecturas en vuelo.
const LECTURAS: usize = 4;
/// Escrituras en vuelo como mucho.
const EN_VUELO: usize = 16;
/// Errores seguidos antes de dejar de insistir.
const ERRORES: u32 = 8;

pub struct Tubo {
    pub entrada: u8,
    pub salida: u8,
    /// Bytes de cada lectura.
    pub largo: usize,
    lecturas: Vec<u64>,
    envios: Vec<u64>,
    errores: u32,
    leyendo: bool,
}

impl Tubo {
    pub fn nuevo(entrada: u8, salida: u8, largo: usize) -> Tubo {
        Tubo { entrada, salida, largo, lecturas: Vec::new(), envios: Vec::new(), errores: 0, leyendo: false }
    }

    pub fn averiado(&self) -> bool {
        self.errores >= ERRORES
    }

    /// Empieza (o sigue) leyendo.
    pub fn leer(&mut self, ap: &dyn AparatoUsb, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.leyendo = true;
        while self.lecturas.len() < LECTURAS && !self.averiado() {
            self.lecturas.push(ap.encolar(self.entrada, Transferencia::Leer(self.largo), avisos, aviso)?);
        }
        Ok(())
    }

    /// Lo leído por la transferencia `id`, si era de aquí; vuelve a pedir otra.
    pub fn recibido(&mut self, ap: &dyn AparatoUsb, avisos: &Avisos, aviso: u32, id: u64) -> Option<Vec<u8>> {
        let lugar = self.lecturas.iter().position(|&x| x == id)?;
        self.lecturas.remove(lugar);
        let r = match ap.recoger(id) {
            Ok(mut t) => {
                self.errores = 0;
                t.datos.truncate(t.largo);
                Some(t.datos)
            }
            Err(e) => {
                if e.causa == Causa::Rechazado {
                    let _ = ap.despejar(self.entrada);
                }
                self.errores = self.errores.saturating_add(1);
                None
            }
        };
        if self.leyendo && !ap.ausente() {
            // Sin poder reponerla, se cuenta como otro error.
            if self.leer(ap, avisos, aviso).is_err() {
                self.errores = self.errores.saturating_add(1);
            }
        }
        r
    }

    pub fn hay_lugar(&self) -> bool {
        self.envios.len() < EN_VUELO
    }

    /// `false` si no hay lugar ahora.
    pub fn escribir(&mut self, ap: &dyn AparatoUsb, avisos: &Avisos, aviso: u32, datos: Vec<u8>, corto: bool) -> Result<bool, Fallo> {
        if !self.hay_lugar() {
            return Ok(false);
        }
        self.envios.push(ap.encolar(self.salida, Transferencia::Escribir(datos, corto), avisos, aviso)?);
        Ok(true)
    }

    /// Si `id` era una escritura de aquí, la recoge.
    pub fn enviado(&mut self, ap: &dyn AparatoUsb, id: u64) -> bool {
        let Some(lugar) = self.envios.iter().position(|&x| x == id) else { return false };
        self.envios.remove(lugar);
        if ap.recoger(id).is_err_and(|e| e.causa == Causa::Rechazado) {
            let _ = ap.despejar(self.salida);
        }
        true
    }

    /// Cancela y recoge todo; devuelve cuántas escrituras se perdieron.
    pub fn soltar(&mut self, ap: &dyn AparatoUsb) -> usize {
        self.leyendo = false;
        self.errores = 0;
        let perdidas = self.envios.len();
        for (punto, ids) in [(self.entrada, core::mem::take(&mut self.lecturas)), (self.salida, core::mem::take(&mut self.envios))] {
            if ids.is_empty() {
                continue;
            }
            let _ = ap.cancelar(punto);
            for id in ids {
                // Un aparato quitado no las termina: se espera poco.
                let _ = espera::hasta(100_000, || !matches!(ap.recoger(id), Err(e) if e.causa == Causa::Lleno));
            }
        }
        perdidas
    }
}
