//! Los botones de encendido, inicio y volumen de las Surface. En las Pro 3 y 4
//! y la Book, el aparato `VGBI` avisa por `Notify`; en las Pro (2017) y Book 2,
//! que dicen una revisión de plataforma distinta de 0, son líneas GPIO que van a
//! tierra. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::familias::plataforma::{Boton, Clase, ControladorPlataforma, Lectura, Novedad, Plataforma, Suceso};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-surface-botones",
    familia: Plataforma,
    reglas: &[Regla::acpi("MSHW0028"), Regla::acpi("MSHW0040")],
    firmware: &[],
    iniciar: iniciar,
}

/// El `_DSM` que dice la revisión de la plataforma, en el orden del ACPI.
const DSM: [u8; 16] = [0x69, 0x5c, 0xd0, 0x6f, 0xe3, 0xcd, 0xf4, 0x49, 0x95, 0xed, 0xab, 0x16, 0x65, 0x49, 0x80, 0x35];
const AVISO_LINEA: u32 = 16;
const REBOTE_NS: i64 = 30_000_000;

/// Cada botón con su posición entre los recursos GPIO.
const LINEAS: [(usize, Boton, &str); 3] =
    [(0, Boton::Encendido, "encendido"), (2, Boton::SubirVolumen, "subir volumen"), (4, Boton::BajarVolumen, "bajar volumen")];

struct Linea {
    irq: Interrupcion,
    gpio: Option<Box<dyn LineaGpio>>,
    pulsado: bool,
    ultimo: i64,
}

struct Botones {
    partes: Partes<Boton>,
    /// En el orden de sus partes; vacío si avisa por `Notify`.
    lineas: Vec<Linea>,
}

impl Equipo for Botones {
    type Clave = Boton;

    fn partes(&self) -> &Partes<Boton> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("botones de Surface por {}\n", if self.lineas.is_empty() { "avisos" } else { "GPIO" })
    }

    fn leer(&mut self, _boton: Boton) -> Result<Lectura, Fallo> {
        Ok(Lectura::Nada)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        let mut v = Vec::new();
        if numero == AVISO && self.lineas.is_empty() {
            // Pares pulsado (par) y soltado (impar).
            let n = aviso(paquete);
            let boton = match n & !1 {
                0xc0 => Boton::SubirVolumen,
                0xc2 => Boton::BajarVolumen,
                0xc4 => Boton::Inicio,
                0xc6 => Boton::Encendido,
                _ => return v,
            };
            let parte = (0..4).find(|i| self.partes.clave(*i) == Some(boton));
            v.extend(parte.map(|p| suceso(p, Novedad::Boton { boton, pulsado: n & 1 == 0 })));
            return v;
        }
        let Some(i) = numero.checked_sub(AVISO_LINEA) else { return v };
        let Some(boton) = self.partes.clave(i as u16) else { return v };
        let Some(l) = self.lineas.get_mut(i as usize) else { return v };
        // Se lee antes de abrirla otra vez. Van a tierra: pulsado es bajo.
        let nivel = l.gpio.as_ref().and_then(|g| g.leer().ok()).map(|alto| !alto);
        if let Err(e) = l.irq.confirmar() {
            diario.avisar(format!("interrupción de un botón: {:?}", e));
        }
        let ahora = monotonico();
        let pulsado = match nivel {
            Some(p) if p == l.pulsado => return v,
            Some(p) => p,
            None if ahora.saturating_sub(l.ultimo) < REBOTE_NS => return v,
            None => true,
        };
        l.ultimo = ahora;
        l.pulsado = pulsado && l.gpio.is_some();
        v.push(suceso(i as u16, Novedad::Boton { boton, pulsado }));
        v
    }
}

/// La revisión de la plataforma; 0 si no la dice.
fn revision(acpi: &dyn AparatoAcpi) -> u64 {
    match acpi.dsm(DSM, 1, 2, Valor::Paquete(Vec::new())) {
        Ok(Valor::Entero(n)) => n,
        _ => 0,
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let mut b = Botones { partes: Partes::default(), lineas: Vec::new() };
    if acpi.hid() == "MSHW0040" && revision(acpi.as_ref()) != 0 {
        let gpios: Vec<usize> = acpi
            .recursos()?
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Recurso::InterrupcionGpio { .. } | Recurso::Gpio { .. }))
            .map(|(n, _)| n)
            .collect();
        for (indice, boton, nombre) in LINEAS {
            let Some(&n) = gpios.get(indice) else { continue };
            let numero = AVISO_LINEA + b.lineas.len() as u32;
            match acpi.interrupcion(n).and_then(|irq| avisos.vincular(numero, &irq).map(|()| irq)) {
                Ok(irq) => {
                    b.partes.agregar(Clase::Boton, nombre, boton);
                    b.lineas.push(Linea { irq, gpio: acpi.gpio(n, 0).ok(), pulsado: false, ultimo: 0 });
                }
                Err(f) => diario.avisar(format!("botón «{}»: {}", nombre, f)),
            }
        }
    } else {
        acpi.avisar_notificaciones(&avisos, AVISO)?;
        for (boton, nombre) in [
            (Boton::Encendido, "encendido"),
            (Boton::Inicio, "inicio"),
            (Boton::SubirVolumen, "subir volumen"),
            (Boton::BajarVolumen, "bajar volumen"),
        ] {
            b.partes.agregar(Clase::Boton, nombre, boton);
        }
    }
    marcas::controlador(b, diario)
}
