//! Temperaturas y ventiladores de las ThinkPad en su controlador embebido. Qué
//! registros son lo dice el principio de la versión de la BIOS (I-116).

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::concesion::{Concesion, Embebido};
use controlador::familias::plataforma::{Lectura, Magnitud, Mando, Rescate, Ventilador};
use controlador::{Causa, Fallo};
use marcas::sensor;

/// Estado y mando: nivel 0 a 7, 0x40 a tope, 0x80 el firmware.
const ESTADO: u8 = 0x2f;
/// Bit 0: a cuál de los dos ventiladores se refieren los demás registros.
const CUAL: u8 = 0x31;
/// Giro, 16 bits, menor primero; el bajo se lee antes.
const GIRO: u8 = 0x84;
const TOPE: u8 = 0x40;
const AUTO: u8 = 0x80;
/// Temperaturas en grados con signo: 0 a 7 y 8 a 15.
const TEMPERATURAS: [u8; 2] = [0x78, 0xc0];
/// Las de los que usan otros registros (12 en dos tramos).
const TEMPERATURAS_OTRAS: [u8; 2] = [0xa8, 0xb8];
const SIN_DATO: i8 = -128;

/// Principios de versión de BIOS con registros de ventilador distintos: no se
/// tocan.
const OTROS_REGISTROS: [&str; 11] = ["R1F", "N2U", "R0R", "R15", "R10", "N2L", "R0T", "R1D", "R0V", "H3", "J4"];
/// Sin ventilador, o con el giro contado de otra manera.
const SIN_GIRO: [&str; 3] = ["N1O", "R0Q", "8F"];
/// Con dos ventiladores.
const DOS: [&str; 12] = ["N1", "N2C", "N2N", "N2E", "N2O", "N30", "N37", "N1D", "N1E", "N1T", "N1U", "7M"];

pub struct Ec {
    ec: Box<dyn Embebido>,
    otros: bool,
    ventiladores: u8,
    manda: bool,
}

impl Ec {
    pub fn nuevo(concesion: &dyn Concesion) -> Result<Ec, Fallo> {
        let equipo = marcas::equipo_smbios(concesion)?;
        let marca = equipo.fabricante.starts_with("LENOVO") || equipo.fabricante.starts_with("IBM");
        if !marca || !equipo.version.starts_with("ThinkPad") {
            return Err(Fallo::no_soportado(&format!("el modelo «{} {}»", equipo.fabricante, equipo.version)));
        }
        let ec = concesion.embebido()?;
        let empieza = |lista: &[&str]| lista.iter().any(|p| equipo.version_bios.starts_with(p));
        let otros = empieza(&OTROS_REGISTROS);
        let hay_giro = !otros && !empieza(&SIN_GIRO) && !equipo.version_bios.is_empty();
        let ventiladores = if !hay_giro { 0 } else if empieza(&DOS) { 2 } else { 1 };
        // Se manda solo si el registro dice algo que se entiende.
        let manda = ventiladores > 0 && ec.leer(ESTADO).is_ok_and(|e| e & (AUTO | TOPE) != 0 || e <= 7);
        Ok(Ec { ec, otros, ventiladores, manda })
    }

    fn direccion(&self, i: u8) -> u8 {
        let tramos = if self.otros { TEMPERATURAS_OTRAS } else { TEMPERATURAS };
        if i < 8 { tramos[0] + i } else { tramos[1] + (i - 8).min(7) }
    }

    /// Los sensores que dan dato al arrancar.
    pub fn sensores(&self) -> Vec<u8> {
        let cuantos = if self.otros { 12 } else { 16 };
        (0..cuantos)
            .filter(|i| self.ec.leer(self.direccion(*i)).is_ok_and(|v| v != 0 && v as i8 != SIN_DATO && v < 128))
            .collect()
    }

    pub fn ventiladores(&self) -> u8 {
        self.ventiladores
    }

    pub fn manda(&self) -> bool {
        self.manda
    }

    pub fn temperatura(&self, i: u8) -> Result<Lectura, Fallo> {
        let v = self.ec.leer(self.direccion(i))? as i8;
        if v == SIN_DATO {
            return Err(Fallo::nuevo(Causa::NoSoportado, "el sensor no da dato ahora"));
        }
        Ok(sensor(Magnitud::Temperatura, i64::from(v) * 1000))
    }

    fn elegir(&self, i: u8) -> Result<(), Fallo> {
        if self.ventiladores < 2 { Ok(()) } else { self.ec.cambiar(CUAL, 1, i) }
    }

    pub fn ventilador(&self, i: u8) -> Result<Lectura, Fallo> {
        self.elegir(i)?;
        let bajo = self.ec.leer(GIRO);
        let alto = self.ec.leer(GIRO + 1);
        self.elegir(0)?;
        let rpm = u32::from(u16::from_le_bytes([bajo?, alto?]));
        if !self.manda {
            return Ok(sensor(Magnitud::Giro, i64::from(rpm)));
        }
        let estado = self.ec.leer(ESTADO)?;
        let porciento = if estado & TOPE != 0 { 100 } else { (u16::from(estado & 7) * 100 / 7) as u8 };
        Ok(Lectura::Ventilador(Ventilador {
            rpm: Some(rpm),
            porciento: (estado & AUTO == 0).then_some(porciento),
            encendido: Some(rpm > 0),
            manual: estado & AUTO == 0,
            ..Ventilador::default()
        }))
    }

    /// El mismo mando vale para los dos.
    pub fn mandar(&mut self, mando: Mando) -> Result<(), Fallo> {
        let valor = match mando {
            // Con el nivel 4 por si el equipo no entiende el bit del firmware.
            Mando::Firmware => AUTO | 4,
            Mando::Fijo(p) if p >= 100 => TOPE | 7,
            // Hacia arriba: pedir algo nunca lo para.
            Mando::Fijo(p) => (u16::from(p) * 7).div_ceil(100) as u8,
        };
        if !self.manda {
            return Err(Fallo::no_soportado("mandar en el ventilador de este modelo"));
        }
        let mut resultado = Ok(());
        for i in (0..self.ventiladores).rev() {
            self.elegir(i)?;
            resultado = resultado.and(self.ec.escribir(ESTADO, valor));
        }
        self.elegir(0)?;
        resultado
    }

    pub fn rescate(&self) -> Vec<Rescate> {
        if self.manda {
            alloc::vec![Rescate::Embebido { direccion: ESTADO, valor: AUTO | 4 }]
        } else {
            Vec::new()
        }
    }
}
