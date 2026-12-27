//! El digitalizador de lápiz EMR de Wacom por I²C sin HID: una pregunta dice sus
//! medidas y cada lectura trae un informe.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{Conexion, ControladorEntrada, InfoAparato, Lapiz, Salida, Suceso, clase};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};
use tactil::{Ficha, Linea, Medida, Montado, Tactil};

use crate::formatos::LAPIZ;

const PLAZO_MS: u32 = 100;
/// Pedir el informe de característica 3.
const PREGUNTA: [u8; 6] = [0x04, 0x00, 0x33, 0x02, 0x05, 0x00];
const LARGO: usize = 19;

struct Emr {
    aparato: Box<dyn AparatoI2c>,
    medida: Medida,
    presion: i32,
    lapiz: Lapiz,
}

pub fn iniciar(aparato: Box<dyn AparatoI2c>, avisos: Avisos, diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    Montado::arrancar(Emr { aparato, medida: Medida::default(), presion: 1, lapiz: Lapiz::default() }, avisos, diario)
}

impl Tactil for Emr {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::I2c
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let ficha = Ficha {
            id: LAPIZ,
            clase: clase::LAPIZ,
            nombre: "digitalizador Wacom",
            fabricante: 0x056a,
            medida: self.medida,
            presion: true,
            ..Ficha::default()
        };
        alloc::vec![tactil::aparato(&ficha, Conexion::I2c, "")]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.lapiz = Lapiz::default();
        let mut r = [0u8; LARGO];
        self.aparato.transferir(&mut [Tramo::Escribir(&PREGUNTA), Tramo::Leer(&mut r)], PLAZO_MS)?;
        let le = |i: usize| i32::from(u16::from_le_bytes([r[i], r[i + 1]]));
        let (x_max, y_max) = (le(3), le(5));
        if x_max == 0 || y_max == 0 {
            return Err(Fallo::protocolo(format!("el digitalizador Wacom dice medir {} por {}", x_max, y_max)));
        }
        self.medida = Medida { x_max, y_max, x_res: 0, y_res: 0 };
        self.presion = le(11).max(1);
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut r = [0u8; LARGO];
        self.aparato.transferir(&mut [Tramo::Leer(&mut r)], PLAZO_MS)?;
        let le = |i: usize| i32::from(u16::from_le_bytes([r[i], r[i + 1]]));
        // Punta, botón, goma, invertido, segundo botón y en alcance.
        let estado = r[3];
        let cerca = estado & 0x20 != 0;
        if !cerca && !self.lapiz.cerca {
            return Ok(());
        }
        let maxima = i64::from(self.presion);
        self.lapiz = Lapiz {
            x: le(4).min(self.medida.x_max),
            y: le(6).min(self.medida.y_max),
            presion: if cerca { (i64::from(le(8)).min(maxima) * 65535 / maxima) as u16 } else { 0 },
            cerca,
            tocando: cerca && estado & 0x05 != 0,
            botones: u8::from(estado & 0x02 != 0) | u8::from(estado & 0x10 != 0) << 1,
            borrador: estado & 0x0c != 0,
            ..Lapiz::default()
        };
        salida.push((LAPIZ, Suceso::Lapiz(self.lapiz)));
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn describir(&self) -> String {
        format!("digitalizador Wacom por I²C, {}x{} y {} niveles de presión", self.medida.x_max, self.medida.y_max, self.presion)
    }
}
