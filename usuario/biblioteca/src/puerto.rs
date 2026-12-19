//! Puertos: colas de paquetes para esperar muchas cosas con un solo hilo.
//!
//! Un puerto recibe paquetes de varias fuentes: esperas asíncronas sobre
//! objetos (`Manija::esperar_asincrono`, `Puerto::observar`), interrupciones
//! vinculadas (`Interrupcion::vincular`), paginadores, trampas de máquinas
//! virtuales y paquetes que los propios programas encolan. Cada paquete trae la
//! `clave` con la que su fuente se registró.

use alloc::vec;
use alloc::vec::Vec;

use comun::llamadas::{Instante, Paquete, paquete};

use crate::llamada::{self, Error};
use crate::manija::{Manija, Puerto};

impl Puerto {
    /// Crea un puerto.
    pub fn crear() -> Result<Puerto, Error> {
        let bruta = llamada::puerto_crear(0)?;
        // SEGURIDAD: la manija la acaba de crear el núcleo para este proceso y
        // nadie más la conoce ni la cerrará.
        Ok(unsafe { Puerto::desde_bruto(bruta) })
    }

    /// Espera paquetes hasta el plazo (instante monotónico absoluto). Llena el
    /// comienzo de `paquetes` y devuelve cuántos llegaron (al menos 1).
    pub fn esperar_paquetes(
        &self,
        paquetes: &mut [Paquete],
        plazo: Instante,
    ) -> Result<usize, Error> {
        llamada::puerto_esperar(self.en_bruto(), paquetes, plazo)
    }

    /// Espera un paquete.
    pub fn esperar_uno(&self, plazo: Instante) -> Result<Paquete, Error> {
        let mut paquete = [Paquete::default()];
        self.esperar_paquetes(&mut paquete, plazo)?;
        Ok(paquete[0])
    }

    /// Espera hasta `maximo` paquetes (al menos uno) y los devuelve.
    pub fn esperar_varios(&self, maximo: usize, plazo: Instante) -> Result<Vec<Paquete>, Error> {
        let mut paquetes = vec![Paquete::default(); maximo.max(1)];
        let n = self.esperar_paquetes(&mut paquetes, plazo)?;
        paquetes.truncate(n);
        Ok(paquetes)
    }

    /// Encola un paquete.
    pub fn encolar(&self, paquete: &Paquete) -> Result<(), Error> {
        llamada::puerto_encolar(self.en_bruto(), paquete)
    }

    /// Encola un paquete de usuario (`paquete::USUARIO`) con una clave y cuatro datos.
    pub fn encolar_usuario(&self, clave: u64, datos: [u64; 4]) -> Result<(), Error> {
        self.encolar(&Paquete {
            clave,
            tipo: paquete::USUARIO,
            estado: 0,
            datos,
        })
    }

    /// Pide que, al cumplirse alguna de las señales de `objeto`, se encole un
    /// paquete con esta `clave` (ver `modo_espera`).
    pub fn observar(
        &self,
        objeto: &Manija,
        clave: u64,
        senales: u32,
        modo: u32,
    ) -> Result<(), Error> {
        objeto.esperar_asincrono(self, clave, senales, modo)
    }

    /// Cancela las esperas asíncronas registradas con esa clave.
    pub fn cancelar_espera(&self, clave: u64) -> Result<(), Error> {
        llamada::objeto_cancelar_espera(self.en_bruto(), clave)
    }
}
