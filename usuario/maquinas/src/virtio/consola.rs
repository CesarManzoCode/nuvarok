//! virtio-console de un puerto: lo que el invitado escribe lo recoge el
//! anfitrión, lo que el anfitrión teclea llega al invitado, con el tamaño de
//! la ventana y la escritura de emergencia (un carácter por configuración,
//! antes de que haya conductor).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use super::transporte::{Colas, Modelo, Transporte};
use super::Falla;

pub mod caracteristica {
    pub const TAMANO: u64 = 1 << 0;
    pub const EMERGENCIA: u64 = 1 << 2;
}

/// Lo más que se guarda en cada sentido; la salida vieja se pierde y se cuenta.
const MAXIMO_GUARDADO: usize = 1 << 20;

#[derive(Default)]
pub struct Consola {
    salida: VecDeque<u8>,
    entrada: VecDeque<u8>,
    columnas: u16,
    filas: u16,
    perdidos: u64,
}

impl Consola {
    pub fn nueva(columnas: u16, filas: u16) -> Consola {
        Consola { columnas, filas, ..Consola::default() }
    }

    /// Bytes de salida que se perdieron porque nadie los recogió.
    pub fn perdidos(&self) -> u64 {
        self.perdidos
    }

    fn guardar(&mut self, datos: &[u8]) {
        self.salida.extend(datos);
        while self.salida.len() > MAXIMO_GUARDADO {
            self.salida.pop_front();
            self.perdidos += 1;
        }
    }

    fn recibir(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let memoria = colas.memoria;
        let Some(cola) = colas.cola(0) else { return Ok(()) };
        while !self.entrada.is_empty() {
            let Some(cadena) = cola.sacar(memoria)? else {
                // Faltan búferes: que avise con el próximo que ponga.
                if cola.esperar_mas(memoria)? {
                    continue;
                }
                return Ok(());
            };
            let n = (cadena.largo_escritura() as usize).min(self.entrada.len());
            let datos: Vec<u8> = self.entrada.drain(..n).collect();
            cadena.escribir(memoria, 0, &datos)?;
            cola.completar(memoria, cadena, n as u32)?;
        }
        cola.silenciar(memoria, false)
    }
}

impl Transporte<Consola> {
    /// Lo que el invitado escribió desde la última vez.
    pub fn tomar_salida(&self) -> Vec<u8> {
        self.intervenir(|c, _| Ok(c.salida.drain(..).collect())).unwrap_or_default()
    }

    /// Manda bytes al invitado; devuelve cuántos se aceptaron.
    pub fn teclear(&self, datos: &[u8]) -> usize {
        self.intervenir(|c, colas| {
            let n = datos.len().min(MAXIMO_GUARDADO - c.entrada.len());
            c.entrada.extend(&datos[..n]);
            c.recibir(colas)?;
            Ok(n)
        })
        .unwrap_or(0)
    }

    /// Cambia el tamaño de la ventana y le avisa al invitado.
    pub fn cambiar_tamano(&self, columnas: u16, filas: u16) {
        self.intervenir(|c, colas| {
            (c.columnas, c.filas) = (columnas, filas);
            colas.avisar_configuracion();
            Ok(())
        });
    }
}

impl Modelo for Consola {
    fn tipo(&self) -> u16 {
        3
    }

    fn nombre(&self) -> &'static str {
        "virtio-console"
    }

    fn clase(&self) -> u32 {
        0x07_80_00
    }

    fn caracteristicas(&self) -> u64 {
        caracteristica::TAMANO | caracteristica::EMERGENCIA
    }

    fn numero_colas(&self) -> u16 {
        2
    }

    fn configuracion(&self) -> Vec<u8> {
        let mut c = vec![0u8; 12];
        c[0..2].copy_from_slice(&self.columnas.to_le_bytes());
        c[2..4].copy_from_slice(&self.filas.to_le_bytes());
        c[4..8].copy_from_slice(&1u32.to_le_bytes());
        c
    }

    fn escribir_configuracion(&mut self, desde: usize, datos: &[u8]) {
        if desde == 8 {
            if let Some(&c) = datos.first() {
                self.guardar(&[c]);
            }
        }
    }

    fn reiniciar(&mut self) {
        // La salida sigue: la recoge el anfitrión, no el conductor.
        self.entrada.clear();
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        match cola {
            0 => self.recibir(colas),
            _ => colas.vaciar_cola(cola, |m, c| {
                let mut trozo = [0u8; 512];
                let mut desde = 0u64;
                // Un búfer más largo que lo que se guarda solo deja su final.
                let largo = c.largo_lectura();
                if largo > MAXIMO_GUARDADO as u64 {
                    desde = largo - MAXIMO_GUARDADO as u64;
                    self.perdidos += desde;
                }
                while desde < largo {
                    let n = c.leer(m, desde, &mut trozo)?;
                    self.guardar(&trozo[..n]);
                    desde += n as u64;
                }
                Ok(0)
            }),
        }
    }
}
