//! Pantallas táctiles Silead (GSL1680, GSL3670 y compañía) por I²C. El chip no
//! guarda su programa: se le carga el firmware del equipo en cada arranque.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::i2c::AparatoI2c;
use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Firmware, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-silead",
    familia: Entrada,
    reglas: &[
        Regla::acpi("GSL1680").dato(0), Regla::acpi("GSL1688").dato(1), Regla::acpi("GSL3670").dato(2),
        Regla::acpi("GSL3675").dato(3), Regla::acpi("GSL3692").dato(4), Regla::acpi("MSSL1680").dato(5),
        Regla::acpi("MSSL0001").dato(6), Regla::acpi("MSSL0002").dato(7), Regla::acpi("MSSL0017").dato(8),
    ],
    firmware: &["silead/*.fw"],
    iniciar: iniciar,
}

/// El firmware genérico de cada identificador, en el orden de las reglas.
const FIRMWARES: [&str; 9] = [
    "silead/gsl1680.fw", "silead/gsl1688.fw", "silead/gsl3670.fw", "silead/gsl3675.fw", "silead/gsl3692.fw",
    "silead/mssl1680.fw", "silead/mssl0001.fw", "silead/mssl0002.fw", "silead/mssl0017.fw",
];

const PLAZO_MS: u32 = 100;
const DATOS: u8 = 0x80;
const REINICIO: u8 = 0xe0;
const RELOJ: u8 = 0xe4;
const ENERGIA: u8 = 0xbc;
const ESTADO: u8 = 0xb0;
const IDENTIDAD: u8 = 0xfc;
const BIEN: u32 = 0x5a5a_5a5a;
const DEDOS: usize = 10;

struct Silead {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    firmware: Firmware,
    nombre_firmware: &'static str,
    chip: u32,
    dedos: Dedos,
    inicio: bool,
}

impl Silead {
    fn poner(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.aparato.escribir(&[registro, valor], PLAZO_MS)?;
        espera::pausa_ms(10);
        Ok(())
    }

    fn palabra(&self, registro: u8) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.aparato.pedir(&[registro], &mut r, PLAZO_MS)?;
        Ok(u32::from_le_bytes(r))
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.poner(REINICIO, 0x88)?;
        self.poner(RELOJ, 0x04)?;
        self.poner(ENERGIA, 0x00)
    }

    fn arrancar_programa(&self) -> Result<(), Fallo> {
        self.aparato.escribir(&[REINICIO, 0x00], PLAZO_MS)?;
        espera::pausa_ms(30);
        let estado = self.palabra(ESTADO)?;
        if estado != BIEN {
            return Err(Fallo::protocolo(format!(
                "el Silead no arranca con «{}»: estado {:#010x}",
                self.nombre_firmware, estado
            )));
        }
        Ok(())
    }

    /// Pares de 32 bits: registro y valor.
    fn cargar(&self) -> Result<(), Fallo> {
        let bytes = self.firmware.leer(self.nombre_firmware)?;
        if bytes.is_empty() || bytes.len() % 8 != 0 {
            return Err(Fallo::protocolo(format!("el firmware «{}» mide {} bytes", self.nombre_firmware, bytes.len())));
        }
        for r in bytes.chunks_exact(8) {
            self.aparato.escribir(&[r[0], r[4], r[5], r[6], r[7]], PLAZO_MS)?;
        }
        Ok(())
    }
}

impl Tactil for Silead {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::I2c
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let ficha = Ficha {
            id: 1,
            clase: clase::PANTALLA,
            nombre: "pantalla táctil Silead",
            // La medida depende del firmware; las coordenadas son de 12 bits.
            medida: Medida { x_max: 4095, y_max: 4095, x_res: 0, y_res: 0 },
            contactos: DEDOS as u8,
            botones: &[boton::GENERICO],
            ..Ficha::default()
        };
        vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.inicio = false;
        self.chip = self.palabra(IDENTIDAD)?;
        self.poner(REINICIO, 0x88)?;
        self.poner(DATOS, DEDOS as u8)?;
        self.poner(RELOJ, 0x04)?;
        self.poner(REINICIO, 0x00)?;
        self.reiniciar()?;
        self.cargar()?;
        self.arrancar_programa()?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut b = [0u8; 4 + DEDOS * 4];
        self.aparato.pedir(&[DATOS], &mut b, PLAZO_MS)?;
        let mut inicio = false;
        let mut lista = Vec::new();
        for p in b[4..].chunks_exact(4).take(usize::from(b[0]).min(DEDOS)) {
            // El medio byte alto de Y marca las teclas dibujadas en el marco.
            if p[1] >> 4 != 0 {
                inicio |= p[1] >> 4 == 1;
                continue;
            }
            let x = i32::from(u16::from_le_bytes([p[2], p[3]]) & 0x0fff);
            let y = i32::from(u16::from_le_bytes([p[0], p[1]]) & 0x0fff);
            lista.push(contacto(u32::from(p[3] >> 4), x, y, 0, 0));
        }
        if inicio != self.inicio {
            self.inicio = inicio;
            salida.push((1, Suceso::Boton { codigo: boton::GENERICO, presionado: inicio }));
        }
        self.dedos.informar(1, lista, salida);
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        // Sin mando de su línea de alimentación solo se para el programa.
        self.poner(REINICIO, 0x88)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.reiniciar()?;
        // Si conservó el programa basta con arrancarlo.
        if self.arrancar_programa().is_ok() { Ok(()) } else { self.iniciar(diario) }
    }

    fn describir(&self) -> String {
        format!("Silead {:#010x} con «{}»", self.chip, self.nombre_firmware)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, firmware, dato, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let nombre_firmware = usize::try_from(dato).ok().and_then(|i| FIRMWARES.get(i).copied()).unwrap_or(FIRMWARES[0]);
    let chip = Silead { aparato, ruta, firmware, nombre_firmware, chip: 0, dedos: Dedos::default(), inicio: false };
    Montado::arrancar(chip, avisos, diario)
}
