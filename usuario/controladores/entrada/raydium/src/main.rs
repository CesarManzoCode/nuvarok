//! Pantallas táctiles Raydium por I²C: direcciones de 32 bits por bancos y un
//! informe con todos los contactos y su suma.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, clase};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-raydium",
    familia: Entrada,
    reglas: &[Regla::acpi("RAYD0001"), Regla::acpi("raydium,rm32380")],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;
/// Más de esto no se lee de una vez.
const TROZO: usize = 56;
const BANCO: u8 = 0xaa;
const DATOS_DEL_BANCO: u32 = 0x4d;
const CONSULTA: u32 = 0x2b;
const ARRANQUE: u32 = 0x44;
const DORMIR: u32 = 0x4e;
const DIRECCION_REINICIO: u32 = 0x4000_0004;
const EN_CARGADOR: u8 = 0x62;
const EN_FIRMWARE: u8 = 0x66;
const CONTACTO_MINIMO: usize = 8;
const DEDOS: usize = 10;

struct Raydium {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    /// Dónde están los informes.
    informes: u32,
    /// Largo del informe con su suma, y de cada contacto.
    largo: usize,
    contacto: usize,
    version: u16,
    medida: Medida,
    dedos: Dedos,
}

impl Raydium {
    /// Las direcciones de más de un byte van precedidas del cambio de banco.
    fn banco(&self, direccion: u32) -> Result<(), Fallo> {
        if direccion <= 0xff {
            return Ok(());
        }
        let [a, b, c, d] = direccion.to_be_bytes();
        self.aparato.escribir(&[BANCO, a, b, c, d], PLAZO_MS)
    }

    fn leer_en(&self, mut direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        for trozo in destino.chunks_mut(TROZO) {
            self.banco(direccion)?;
            self.aparato.transferir(&mut [Tramo::Escribir(&[direccion as u8]), Tramo::Leer(trozo)], PLAZO_MS)?;
            direccion = direccion.wrapping_add(TROZO as u32);
        }
        Ok(())
    }

    fn escribir_en(&self, direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut t = Vec::with_capacity(datos.len() + 1);
        t.push(direccion as u8);
        t.extend_from_slice(datos);
        let mut r = Ok(());
        for _ in 0..3 {
            r = self.banco(direccion).and_then(|()| self.aparato.escribir(&t, PLAZO_MS));
            if r.is_ok() {
                break;
            }
            espera::pausa_ms(20);
        }
        r
    }

    fn preguntar(&mut self) -> Result<(), Fallo> {
        let mut estado = [0u8; 4];
        self.leer_en(ARRANQUE, &mut estado)?;
        match estado[0] {
            EN_FIRMWARE => {}
            EN_CARGADOR => {
                return Err(Fallo::protocolo(String::from("el Raydium está en su cargador: le falta el firmware")));
            }
            _ => return Err(Fallo::protocolo(format!("estado de arranque del Raydium: {:02x?}", estado))),
        }
        let mut d = [0u8; 6];
        self.leer_en(DATOS_DEL_BANCO, &mut d)?;
        self.informes = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        self.largo = usize::from(d[4]);
        self.contacto = usize::from(d[5]);
        let util = self.largo.saturating_sub(2);
        if self.contacto < CONTACTO_MINIMO || self.contacto > util || util / self.contacto > DEDOS {
            return Err(Fallo::protocolo(format!("el Raydium dice informes de {} y contactos de {}", self.largo, self.contacto)));
        }
        let mut donde = [0u8; 4];
        self.leer_en(CONSULTA, &mut donde)?;
        let mut i = [0u8; 16];
        self.leer_en(u32::from_le_bytes(donde), &mut i)?;
        self.version = u16::from(i[4]) << 8 | u16::from(i[5]);
        self.medida = Medida {
            x_max: i32::from(u16::from_le_bytes([i[10], i[11]])),
            y_max: i32::from(u16::from_le_bytes([i[12], i[13]])),
            x_res: i32::from(i[14]),
            y_res: i32::from(i[15]),
        };
        Ok(())
    }
}

impl Tactil for Raydium {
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
            nombre: "pantalla táctil Raydium",
            version: self.version,
            medida: self.medida,
            contactos: (self.largo.saturating_sub(2) / self.contacto.max(1)) as u8,
            presion: true,
            tamano: true,
            ..Ficha::default()
        };
        vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        let mut r = Err(Fallo::plazo("el arranque del Raydium"));
        for _ in 0..3 {
            espera::pausa_ms(100);
            r = self.preguntar();
            if r.is_ok() {
                break;
            }
        }
        r?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut b = vec![0u8; self.largo];
        self.leer_en(self.informes, &mut b)?;
        let util = self.largo.saturating_sub(2);
        let suma = b.iter().take(util).fold(0u16, |a, &x| a.wrapping_add(u16::from(x)));
        if b.get(util..util + 2) != Some(&suma.to_le_bytes()[..]) {
            return Err(Fallo::protocolo(String::from("informe del Raydium con suma errónea")));
        }
        let lista = b[..util]
            .chunks_exact(self.contacto.max(CONTACTO_MINIMO))
            .enumerate()
            .filter(|(_, c)| c[0] != 0)
            .map(|(i, c)| {
                let x = i32::from(u16::from_le_bytes([c[1], c[2]]));
                let y = i32::from(u16::from_le_bytes([c[3], c[4]]));
                let mut d = contacto(i as u32, x, y, u16::from(c[5]) * 257, i32::from(c[6]));
                d.alto = i32::from(c[7]);
                d
            })
            .collect();
        self.dedos.informar(1, lista, salida);
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.escribir_en(DORMIR, &[0x5a, 0xff, 0x00, 0x0f])
    }

    /// Del reposo sale con un reinicio por programa.
    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.escribir_en(DIRECCION_REINICIO, &[0x01])?;
        espera::pausa_ms(50);
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!("Raydium firmware {:#06x}, {}x{}", self.version, self.medida.x_max, self.medida.y_max)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let chip = Raydium {
        aparato,
        ruta,
        informes: 0,
        largo: 0,
        contacto: 0,
        version: 0,
        medida: Medida::default(),
        dedos: Dedos::default(),
    };
    Montado::arrancar(chip, avisos, diario)
}
