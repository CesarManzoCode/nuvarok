//! Pantallas táctiles Elan (eKTH3500 y compatibles) por I²C, las que no hablan
//! HID: órdenes de cuatro bytes, «hola» al arrancar y informes de hasta diez
//! dedos en colas de uno a tres.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, clase};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-elants",
    familia: Entrada,
    reglas: &[Regla::acpi("ELAN0001"), Regla::acpi("elan,ekth3500")],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;
const DEDOS: usize = 10;
const PAQUETE: usize = 55;
const CABECERA: usize = 4;
const MAXIMO: usize = 169;

const COLA_UNO: u8 = 0x62;
const COLA_VARIOS: u8 = 0x63;
const COLA_ESPERA: u8 = 0x64;
const LEER: u8 = 0x53;
const ESCRIBIR: u8 = 0x54;
const LEER_SEIS: u8 = 0x5b;
const RESPUESTA: u8 = 0x52;
const RESPUESTA_SEIS: u8 = 0x9b;
const HOLA: [u8; 4] = [0x55; 4];
const HOLA_RECUPERACION: [u8; 4] = [0x55, 0x55, 0x80, 0x80];

struct Elants {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    version: u16,
    medida: Medida,
    dedos: Dedos,
    /// Se vio la cola de espera: lo siguiente válido es la cola normal.
    esperando: bool,
}

impl Elants {
    fn orden<const N: usize>(&self, orden: &[u8], respuesta: u8) -> Result<[u8; N], Fallo> {
        let mut r = [0u8; N];
        let mut ultimo = Fallo::plazo("una orden del Elan");
        for _ in 0..3 {
            match self.aparato.pedir(orden, &mut r, PLAZO_MS) {
                Ok(()) if r[0] == respuesta => return Ok(r),
                Ok(()) => ultimo = Fallo::protocolo(format!("a la orden {:02x?} contestó {:02x?}", orden, &r[..4.min(N)])),
                Err(f) => ultimo = f,
            }
        }
        Err(ultimo)
    }

    fn informar(&mut self, b: &[u8], salida: &mut Salida) -> Result<(), Fallo> {
        let suma = b.iter().take(34).fold(0u8, |a, &x| a.wrapping_add(x));
        if b.len() < PAQUETE || suma != b[34] {
            return Err(Fallo::protocolo(String::from("paquete del Elan con suma errónea")));
        }
        if b[0] != COLA_UNO {
            return Err(Fallo::protocolo(format!("paquete del Elan de tipo {:#04x}", b[0])));
        }
        let mut quedan = b[2] & 0x0f;
        let mascara = u16::from(b[2] & 0x30) << 4 | u16::from(b[1]);
        let palma = b[33] & 1 == 0;
        let mut lista = Vec::new();
        for i in 0..DEDOS {
            if quedan == 0 {
                break;
            }
            if mascara & 1 << i == 0 {
                continue;
            }
            let p = &b[3 + i * 3..6 + i * 3];
            let x = i32::from(p[0] & 0xf0) << 4 | i32::from(p[1]);
            let y = i32::from(p[0] & 0x0f) << 8 | i32::from(p[2]);
            let mut c = contacto(i as u32, x, y, u16::from(b[45 + i]) * 257, i32::from(b[35 + i]));
            c.confianza = !palma;
            lista.push(c);
            quedan -= 1;
        }
        self.dedos.informar(1, lista, salida);
        Ok(())
    }
}

impl Tactil for Elants {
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
            nombre: "pantalla táctil Elan",
            fabricante: 0x04f3,
            version: self.version,
            medida: self.medida,
            contactos: DEDOS as u8,
            presion: true,
            tamano: true,
            ..Ficha::default()
        };
        alloc::vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.esperando = false;
        let mut fallo = Fallo::plazo("el saludo del Elan");
        let mut saludo = false;
        for _ in 0..3 {
            let paso = (|| -> Result<[u8; CABECERA], Fallo> {
                // Reinicio por programa y arranque del firmware («Main»).
                self.aparato.escribir(&[0x77; 4], PLAZO_MS)?;
                espera::pausa_ms(30);
                self.aparato.escribir(&[0x4d, 0x61, 0x69, 0x6e], PLAZO_MS)?;
                espera::pausa_ms(50);
                let mut b = [0u8; CABECERA];
                self.aparato.transferir(&mut [Tramo::Leer(&mut b)], PLAZO_MS)?;
                Ok(b)
            })();
            match paso {
                Ok(HOLA) => {
                    saludo = true;
                    break;
                }
                Ok(HOLA_RECUPERACION) => {
                    return Err(Fallo::protocolo(String::from("el Elan está en modo de recuperación: su firmware no arranca")));
                }
                Ok(b) => fallo = Fallo::protocolo(format!("el saludo del Elan fue {:02x?}", b)),
                Err(f) => fallo = f,
            }
        }
        if !saludo {
            return Err(fallo);
        }
        let v: [u8; 4] = self.orden(&[LEER, 0x00, 0x00, 0x01], RESPUESTA)?;
        self.version = u16::from(v[1] & 0x0f) << 12 | u16::from(v[2]) << 4 | u16::from(v[3] >> 4);
        // Filas y columnas, muestras por traza y medida física.
        let r: [u8; 17] = self.orden(&[LEER_SEIS, 0, 0, 0, 0, 0], RESPUESTA_SEIS)?;
        let filas = i32::from(r[2]) + i32::from(r[6]) + i32::from(r[10]);
        let columnas = i32::from(r[3]) + i32::from(r[7]) + i32::from(r[11]);
        let osr: [u8; 17] = self.orden(&[LEER, 0xd6, 0x00, 0x01], RESPUESTA)?;
        let osr = i32::from(osr[3]);
        let fx: [u8; 17] = self.orden(&[LEER, 0xd7, 0x00, 0x01], RESPUESTA)?;
        let fy: [u8; 17] = self.orden(&[LEER, 0xd8, 0x00, 0x01], RESPUESTA)?;
        let (mm_x, mm_y) = (i32::from(u16::from_be_bytes([fx[2], fx[3]])), i32::from(u16::from_be_bytes([fy[2], fy[3]])));
        if filas == 0 || columnas == 0 || osr == 0 {
            return Err(Fallo::protocolo(format!("el Elan dice {} filas, {} columnas y {} muestras", filas, columnas, osr)));
        }
        let (x_max, y_max) = ((filas - 1) * osr, (columnas - 1) * osr);
        let res = |m: i32, mm: i32| if mm == 0 { 0 } else { (m + mm / 2) / mm };
        self.medida = Medida { x_max, y_max, x_res: res(x_max, mm_x), y_res: res(y_max, mm_y) };
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut b = [0u8; MAXIMO];
        self.aparato.transferir(&mut [Tramo::Leer(&mut b)], PLAZO_MS)?;
        if self.esperando && b[0] != COLA_VARIOS {
            return Ok(());
        }
        self.esperando = false;
        match b[0] {
            // Saludos y respuestas sueltas.
            0x55 | RESPUESTA => Ok(()),
            COLA_ESPERA => {
                self.esperando = b[..CABECERA] == [COLA_ESPERA; 4];
                Ok(())
            }
            COLA_UNO => {
                let largo = usize::from(b[2]).min(MAXIMO - CABECERA);
                self.informar(&b[CABECERA..CABECERA + largo], salida)
            }
            COLA_VARIOS => {
                let n = usize::from(b[1]);
                if !(1..=3).contains(&n) || usize::from(b[2]) / n != PAQUETE || CABECERA + n * PAQUETE > MAXIMO {
                    return Err(Fallo::protocolo(format!("cola del Elan incoherente: {:02x?}", &b[..CABECERA])));
                }
                for trozo in b[CABECERA..].chunks_exact(PAQUETE).take(n) {
                    self.informar(trozo, salida)?;
                }
                Ok(())
            }
            otro => Err(Fallo::protocolo(format!("el Elan mandó la cabecera {:#04x}", otro))),
        }
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.aparato.escribir(&[ESCRIBIR, 0x50, 0x00, 0x01], PLAZO_MS)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.esperando = false;
        if self.aparato.escribir(&[ESCRIBIR, 0x58, 0x00, 0x01], PLAZO_MS).is_ok() { Ok(()) } else { self.iniciar(diario) }
    }

    fn describir(&self) -> String {
        format!("Elan táctil firmware {:#06x}, {}x{}", self.version, self.medida.x_max, self.medida.y_max)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let chip = Elants { aparato, ruta, version: 0, medida: Medida::default(), dedos: Dedos::default(), esperando: false };
    Montado::arrancar(chip, avisos, diario)
}
