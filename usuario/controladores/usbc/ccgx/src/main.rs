//! UCSI por I²C de los Cypress/Infineon CCGx: registros de 16 bits; la zona de
//! datos de UCSI está a partir de `0xF000`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::{Contexto, Fallo, Regla, espera};
use ucsi::datos::{CONTROL, MENSAJE_ENTRADA, V2_0, VERSION};
use ucsi::{Transporte, Ucsi};

controlador::modulo! {
    nombre: "ctl-usbc-ccgx",
    familia: Usbc,
    reglas: &[Regla::otro("i2c", "ccgx-ucsi"), Regla::acpi("cypress,cypd4226")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_IRQ: u32 = 0;
const PLAZO_MS: u32 = 100;

const MODO: u16 = 0x0000;
const INTERRUPCION: u16 = 0x0006;
const CONTROL_UCSI: u16 = 0x0039;
const ZONA: u16 = 0xf000;
const EMPEZAR: u8 = 1 << 0;
const PARAR: u8 = 1 << 1;
/// Bit de `INTERRUPCION` de una respuesta a una orden propia del chip.
const RESPUESTA_PROPIA: u8 = 1 << 0;

struct PorI2c {
    i2c: Box<dyn AparatoI2c>,
    con_interrupcion: bool,
}

impl PorI2c {
    fn leer_en(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.i2c.pedir(&registro.to_le_bytes(), destino, PLAZO_MS).map_err(|f| f.en(&format!("leer {:#06x} del CCGx", registro)))
    }

    fn escribir_en(&self, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        let mut b = Vec::with_capacity(datos.len() + 2);
        b.extend_from_slice(&registro.to_le_bytes());
        b.extend_from_slice(datos);
        self.i2c.escribir(&b, PLAZO_MS).map_err(|f| f.en(&format!("escribir {:#06x} del CCGx", registro)))
    }

    fn zona(&self, desplazamiento: usize) -> Result<u16, Fallo> {
        u16::try_from(desplazamiento)
            .ok()
            .filter(|&d| d < 0x1000)
            .map(|d| ZONA + d)
            .ok_or_else(|| Fallo::protocolo("desplazamiento fuera de la zona de UCSI"))
    }

    /// Lee y limpia las interrupciones pendientes.
    fn limpiar(&self) -> Result<u8, Fallo> {
        let mut b = [0u8];
        self.leer_en(INTERRUPCION, &mut b)?;
        if b[0] != 0 {
            self.escribir_en(INTERRUPCION, &b)?;
        }
        Ok(b[0])
    }

    fn arrancar_ucsi(&self) -> Result<(), Fallo> {
        self.escribir_en(CONTROL_UCSI, &[PARAR])?;
        self.escribir_en(CONTROL_UCSI, &[EMPEZAR])?;
        // Esa orden deja una respuesta en cola: se vacía.
        let mut fallo = None;
        let vacia = espera::hasta(200_000, || match self.limpiar() {
            Ok(v) => v & RESPUESTA_PROPIA == 0,
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        match fallo {
            Some(f) => Err(f),
            None if vacia => Ok(()),
            None => Err(Fallo::plazo("vaciar las respuestas del CCGx")),
        }
    }
}

impl Transporte for PorI2c {
    fn leer(&mut self, desplazamiento: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        // El mensaje de 256 bytes se lee de a trozos.
        for (i, trozo) in destino.chunks_mut(32).enumerate() {
            self.leer_en(self.zona(desplazamiento + i * 32)?, trozo)?;
        }
        Ok(())
    }

    fn mandar(&mut self, orden: u64, salida: &[u8]) -> Result<(), Fallo> {
        if !salida.is_empty() {
            let mut v = [0u8; 2];
            self.leer_en(self.zona(VERSION)?, &mut v)?;
            let en = MENSAJE_ENTRADA + if u16::from_le_bytes(v) < V2_0 { 16 } else { 256 };
            self.escribir_en(self.zona(en)?, salida)?;
        }
        self.escribir_en(self.zona(CONTROL)?, &orden.to_le_bytes())
    }

    fn refrescar(&mut self) -> Result<(), Fallo> {
        self.limpiar().map(drop)
    }

    fn avisado(&mut self, numero: u32, _paquete: &Paquete) {
        if numero == AVISO_IRQ && self.con_interrupcion {
            let _ = self.limpiar();
            let _ = self.i2c.confirmar_interrupcion();
        }
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.arrancar_ucsi()
    }

    fn describir(&self) -> String {
        let mut b = [0u8];
        let modo = self.leer_en(MODO, &mut b).map(|()| b[0]);
        format!("CCGx por I²C en {:#x}, modo {:?}, interrupción {}", self.i2c.direccion(), modo, self.con_interrupcion)
    }
}

impl Drop for PorI2c {
    fn drop(&mut self) {
        let _ = self.escribir_en(CONTROL_UCSI, &[PARAR]);
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let i2c = aparato.i2c()?;
    let mut chip = PorI2c { i2c, con_interrupcion: false };
    let mut modo = [0u8];
    chip.leer_en(MODO, &mut modo)?;
    // Bits 1:0: 0 es el cargador de arranque, sin firmware que atienda.
    if modo[0] & 3 == 0 {
        return Err(Fallo::no_soportado("CCGx en su cargador de arranque: actualizarle el firmware"));
    }
    diario.anotar(format!("CCGx en modo {:#04x}", modo[0]));
    chip.con_interrupcion = match chip.i2c.vincular_interrupcion(&avisos, AVISO_IRQ) {
        Ok(()) => true,
        Err(f) => {
            diario.avisar(format!("sin interrupción, los cambios solo se ven al consultar: {}", f));
            false
        }
    };
    chip.arrancar_ucsi()?;
    Ok(Box::new(Ucsi::iniciar(chip, diario)?))
}
