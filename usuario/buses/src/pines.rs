//! Un controlador de GPIO como fuente de interrupciones: el núcleo dice qué pines
//! armar (los `GpioInt` que toman los controladores y los de `_AEI`), y este hilo
//! los arma con el controlador y le pasa cada disparo.
//!
//! Cada controlador tiene su hilo y su puerto: un pin no espera a lo que esté
//! haciendo el resto del servicio.

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::{Avisos, POR_APARATO};
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::{Causa, Con, Fallo};
use nv::acpi::recursos::resistencia;
use nv::acpi::{AparatoAcpi, CambioGpio, cambio_gpio};
use nv::interfaz::PLAZO_INFINITO;
use nv::{Error, Puerto, eprintln};

use crate::lineas::{LineaComun, Tomadas};

const PILA: usize = 256 * 1024;
const CAMBIOS: u64 = 0;
const SALIR: u64 = 1;
/// Desde aquí, un aviso por pin armado.
const PINES: u64 = POR_APARATO as u64;
/// Los que admite el núcleo por controlador.
const MAX_PINES: u32 = 4096;

/// Al soltarlo, el hilo termina y sus pines dejan de interrumpir.
pub(crate) struct Pines {
    puerto: Puerto,
}

impl Drop for Pines {
    fn drop(&mut self) {
        let _ = self.puerto.encolar_usuario(SALIR, [0; 4]);
    }
}

struct Armado {
    pin: u32,
    linea: LineaComun,
    nivel: bool,
}

struct Hilo {
    puerto: Puerto,
    aparato: AparatoAcpi,
    lineas: Arc<Tomadas>,
    /// El lugar de cada uno es el número de su aviso.
    armados: Vec<Option<Armado>>,
}

pub(crate) fn empezar(aparato: AparatoAcpi, lineas: Arc<Tomadas>) -> Result<Pines, Fallo> {
    let puerto = Puerto::crear().con("PuertoCrear")?;
    let copia = Puerto::desde_manija(puerto.duplicar_igual().con("ManijaDuplicar del puerto de los pines")?);
    let cantidad = lineas.gpio.cantidad().min(MAX_PINES);
    aparato.registrar_pines(&puerto, CAMBIOS, cantidad).con("AcpiAparatoOperar (registrar los pines)")?;
    let nombre = format!("pines {}", lineas.gpio.nombre());
    let mut hilo = Hilo { puerto, aparato, lineas, armados: Vec::new() };
    nv::hilo::crear(&nombre, PILA, Box::new(move || hilo.correr())).map(nv::hilo::HiloUnido::desprender).con("HiloCrear para los pines")?;
    Ok(Pines { puerto: copia })
}

impl Hilo {
    fn correr(&mut self) -> i64 {
        loop {
            let paquetes = match self.puerto.esperar_varios(64, PLAZO_INFINITO) {
                Ok(p) => p,
                Err(Error::Interrumpido) => continue,
                Err(e) => {
                    eprintln!("buses: {}: PuertoEsperar falló: {} ({:?}); sus pines dejan de interrumpir", self.lineas.gpio.nombre(), e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in &paquetes {
                match p.clave {
                    SALIR => return 0,
                    CAMBIOS => self.cambios(),
                    clave => self.disparo(clave.wrapping_sub(PINES)),
                }
            }
        }
    }

    fn disparo(&mut self, lugar: u64) {
        let armado = usize::try_from(lugar).ok().and_then(|l| self.armados.get(l)).and_then(Option::as_ref);
        // Uno que se desarmó con el disparo en camino.
        let Some(a) = armado else { return };
        match self.aparato.disparar_pin(a.pin) {
            // Por nivel, se abre cuando quien la recibe confirma (`ABRIR`).
            Ok(()) | Err(Error::NoEncontrado) => {}
            Err(e) => eprintln!("buses: no se pudo entregar la interrupción del pin {} de {}: {} ({:?})", a.pin, self.lineas.gpio.nombre(), e.nombre(), e),
        }
    }

    fn cambios(&mut self) {
        loop {
            let cambio = match self.aparato.siguiente_cambio() {
                Ok(Some(c)) => c,
                Ok(None) => return,
                Err(e) => {
                    eprintln!("buses: no se pudo leer qué pines armar de {}: {} ({:?})", self.lineas.gpio.nombre(), e.nombre(), e);
                    return;
                }
            };
            if let Err(f) = self.aplicar(&cambio) {
                eprintln!("buses: el pin {} de {} (cambio {}): {}", cambio.pin, self.lineas.gpio.nombre(), cambio.cambio, f);
            }
        }
    }

    fn lugar(&self, pin: u32) -> Option<usize> {
        self.armados.iter().position(|a| a.as_ref().is_some_and(|a| a.pin == pin))
    }

    fn aplicar(&mut self, c: &CambioGpio) -> Result<(), Fallo> {
        match c.cambio {
            cambio_gpio::ARMAR => {
                self.desarmar(c.pin);
                let r = self.armar(c);
                if r.is_err() {
                    self.lineas.devolver(c.pin);
                }
                r
            }
            cambio_gpio::DESARMAR => {
                self.desarmar(c.pin);
                Ok(())
            }
            cambio_gpio::ABRIR => match self.lugar(c.pin).and_then(|l| self.armados[l].as_ref()) {
                Some(a) if a.nivel => a.linea.tomar().confirmar(),
                _ => Ok(()),
            },
            _ => Err(Fallo::protocolo("un cambio que no se conoce")),
        }
    }

    fn desarmar(&mut self, pin: u32) {
        if let Some(l) = self.lugar(pin) {
            // Se suelta antes de devolverla: así no cuenta como usada.
            self.armados[l] = None;
            self.lineas.devolver(pin);
        }
    }

    fn armar(&mut self, c: &CambioGpio) -> Result<(), Fallo> {
        let nivel = c.modo & 1 == 0;
        let disparo = match (nivel, (c.modo >> 1) & 3) {
            (_, 2) => Disparo::AmbosFlancos,
            (false, 0) => Disparo::FlancoSubida,
            (false, 1) => Disparo::FlancoBajada,
            (true, 0) => Disparo::NivelAlto,
            (true, 1) => Disparo::NivelBajo,
            _ => return Err(Fallo::protocolo(format!("el modo {:#x} de un pin", c.modo))),
        };
        let tiro = match u8::try_from(c.resistencia) {
            Ok(resistencia::ARRIBA) => Tiro::Arriba,
            Ok(resistencia::ABAJO) => Tiro::Abajo,
            Ok(resistencia::NINGUNA) => Tiro::Ninguno,
            _ => Tiro::Igual,
        };
        let (linea, _) = self.lineas.linea(c.pin)?;
        let lugar = match self.armados.iter().position(Option::is_none) {
            Some(l) => l,
            None => {
                self.armados.push(None);
                self.armados.len() - 1
            }
        };
        let numero = (lugar % POR_APARATO as usize) as u32;
        let avisos = Avisos::nuevos(&self.puerto, PINES + (lugar as u64 - u64::from(numero)))?;
        {
            let l = linea.tomar();
            l.entrada(tiro)?;
            if c.rebote_cms != 0 {
                // Centésimas de ms. El que no tiene filtro interrumpe de más, nada peor.
                match l.fijar_rebote(c.rebote_cms.saturating_mul(10)) {
                    Err(f) if f.causa != Causa::NoSoportado => return Err(f),
                    _ => {}
                }
            }
            l.vincular(disparo, &avisos, numero)?;
        }
        self.armados[lugar] = Some(Armado { pin: c.pin, linea, nivel: nivel && disparo != Disparo::AmbosFlancos });
        Ok(())
    }
}
