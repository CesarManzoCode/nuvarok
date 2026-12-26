//! Paneles Elan por I²C y por SMBus (los que no hablan HID): órdenes de 16 bits
//! en I²C, bloques en SMBus, informes absolutos de cinco dedos y la palanca que
//! algunos llevan.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

/// Los `_HID` de los paneles de este protocolo. Los que además declaran HID
/// sobre I²C se los queda `hid-i2c`, que tiene más preferencia.
const fn elan(id: &str) -> Regla {
    Regla::acpi(id).preferencia(-1)
}

controlador::modulo! {
    nombre: "ctl-entrada-elan-i2c",
    familia: Entrada,
    reglas: &[
        elan("ELAN0000"), elan("ELAN0100"), elan("ELAN0600"), elan("ELAN0601"), elan("ELAN0602"),
        elan("ELAN0603"), elan("ELAN0604"), elan("ELAN0605"), elan("ELAN0606"), elan("ELAN0607"),
        elan("ELAN0608"), elan("ELAN0609"), elan("ELAN060B"), elan("ELAN060C"), elan("ELAN060F"),
        elan("ELAN0610"), elan("ELAN0611"), elan("ELAN0612"), elan("ELAN0615"), elan("ELAN0616"),
        elan("ELAN0617"), elan("ELAN0618"), elan("ELAN0619"), elan("ELAN061A"), elan("ELAN061B"),
        elan("ELAN061C"), elan("ELAN061D"), elan("ELAN061E"), elan("ELAN061F"), elan("ELAN0620"),
        elan("ELAN0621"), elan("ELAN0622"), elan("ELAN0623"), elan("ELAN0624"), elan("ELAN0625"),
        elan("ELAN0626"), elan("ELAN0627"), elan("ELAN0628"), elan("ELAN0629"), elan("ELAN062A"),
        elan("ELAN062B"), elan("ELAN062C"), elan("ELAN062D"), elan("ELAN062E"), elan("ELAN062F"),
        elan("ELAN0631"), elan("ELAN0632"), elan("ELAN0633"), elan("ELAN0634"), elan("ELAN0635"),
        elan("ELAN0636"), elan("ELAN0637"), elan("ELAN1000"),
        Regla::acpi("elan,ekth3000"),
        // El que publique quien maneja el SMBus (dirección 0x15).
        Regla::otro("i2c", "elan-smbus").dato(1),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;

// Órdenes por I²C.
const DESCRIPTOR: u16 = 0x0001;
const DESCRIPTOR_INFORMES: u16 = 0x0002;
const ORDEN: u16 = 0x0005;
const PATRON: u16 = 0x0100;
const PRODUCTO: u16 = 0x0101;
const VERSION: u16 = 0x0102;
const VERSION_SM_ANTIGUA: u16 = 0x0103;
const VERSION_SM: u16 = 0x0104;
const TRAZAS: u16 = 0x0105;
const MAXIMO_X: u16 = 0x0106;
const MAXIMO_Y: u16 = 0x0107;
const RESOLUCION: u16 = 0x0108;
const PRESION: u16 = 0x010a;
const MODO: u16 = 0x0300;
const REINICIAR: u16 = 0x0100;
const DESPERTAR: u16 = 0x0800;
const DORMIR: u16 = 0x0801;

// Órdenes por SMBus.
const SMB_MODO: u8 = 0x00;
const SMB_ENCENDER: u8 = 0x20;
const SMB_DORMIR: u8 = 0x21;
const SMB_RANGO: u8 = 0xa0;
const SMB_VERSION: u8 = 0xa1;
const SMB_TRAZAS: u8 = 0xa2;
const SMB_PRODUCTO: u8 = 0xa3;
const SMB_RESOLUCION: u8 = 0xa4;
const SMB_SALUDO: u8 = 0xa7;
const SMB_PAQUETE: u8 = 0xa8;

const ABSOLUTO: u16 = 0x0001;
const INFORME: u8 = 0x5d;
const INFORME_PALANCA: u8 = 0x5e;
const INFORME_PALANCA_2: u8 = 0x5f;
/// Alta precisión: coordenadas de 16 bits.
const INFORME_ALTO: u8 = 0x60;
const DEDOS: usize = 5;
const PANEL: u16 = 1;
const PALANCA: u16 = 2;

struct Elan {
    aparato: Box<dyn AparatoI2c>,
    smbus: bool,
    ruta: String,
    patron: u8,
    producto: u16,
    version: u8,
    medida: Medida,
    /// Ancho de una traza en cuentas, menos el margen del firmware.
    traza: (i32, i32),
    clickpad: bool,
    ajuste_presion: u16,
    dedos: Dedos,
    botones: u8,
    palanca: u8,
    hay_palanca: bool,
    nuevo: bool,
}

impl Elan {
    fn escribir(&self, registro: u16, valor: u16) -> Result<(), Fallo> {
        let [a, b] = registro.to_le_bytes();
        let [c, d] = valor.to_le_bytes();
        self.aparato.escribir(&[a, b, c, d], PLAZO_MS)
    }

    fn leer_en(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.aparato.pedir(&registro.to_le_bytes(), destino, PLAZO_MS)
    }

    fn pedir(&self, registro: u16) -> Result<[u8; 2], Fallo> {
        let mut r = [0u8; 2];
        self.leer_en(registro, &mut r).map_err(|f| f.en(&format!("el registro {:#06x} del panel Elan", registro)))?;
        Ok(r)
    }

    fn bloque(&self, orden: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let v = self.aparato.leer_bloque(orden, PLAZO_MS)?;
        if v.len() < largo {
            return Err(Fallo::protocolo(format!("el bloque {:#04x} del panel Elan trae {} bytes", orden, v.len())));
        }
        Ok(v)
    }

    /// Cuentas por milímetro de lo que dice el firmware.
    fn resolucion(&self, v: u8) -> i32 {
        let v = i32::from(v as i8);
        let ppp = if self.patron <= 1 { v * 10 + 790 } else { (v + 3) * 100 };
        (ppp * 10 / 254).max(0)
    }

    fn preguntar_i2c(&mut self) -> Result<(), Fallo> {
        self.escribir(ORDEN, REINICIAR)?;
        espera::pausa_ms(100);
        // La confirmación del reinicio y los dos descriptores, que hay que leer.
        let mut r = [0u8; 2];
        self.aparato.transferir(&mut [Tramo::Leer(&mut r)], PLAZO_MS)?;
        self.leer_en(DESCRIPTOR, &mut [0u8; 30])?;
        self.leer_en(DESCRIPTOR_INFORMES, &mut [0u8; 158])?;
        // Los que no contestan esta pregunta dan 0xffff: patrón 0.
        let p = self.pedir(PATRON)?;
        self.patron = if p == [0xff, 0xff] { 0 } else { p[1] };
        self.producto = u16::from_le_bytes(self.pedir(PRODUCTO)?);
        self.version = self.pedir(VERSION)?[0];
        let clickpad = if self.patron >= 1 { self.pedir(VERSION_SM)?[0] } else {
            self.pedir(VERSION_SM_ANTIGUA)?;
            self.pedir(VERSION_SM)?[0]
        };
        self.clickpad = clickpad & 0x10 != 0;
        self.ajuste_presion = if self.pedir(PRESION)?[0] & 0x10 != 0 { 0 } else { 25 };
        let max_x = i32::from(u16::from_le_bytes(self.pedir(MAXIMO_X)?));
        let max_y = i32::from(u16::from_le_bytes(self.pedir(MAXIMO_Y)?));
        let res = self.pedir(RESOLUCION)?;
        self.medida = Medida { x_max: max_x, y_max: max_y, x_res: self.resolucion(res[0]), y_res: self.resolucion(res[1]) };
        let trazas = self.pedir(TRAZAS)?;
        self.fijar_trazas(trazas[0], trazas[1]);
        self.escribir(MODO, ABSOLUTO)?;
        self.escribir(ORDEN, DESPERTAR)
    }

    fn preguntar_smbus(&mut self) -> Result<(), Fallo> {
        let saludo = self.bloque(SMB_SALUDO, 5)?;
        if saludo[..5] != [0x55; 5] {
            return Err(Fallo::protocolo(format!("el panel Elan por SMBus no saluda: {:02x?}", saludo)));
        }
        self.aparato.escribir(&[SMB_ENCENDER], PLAZO_MS)?;
        // Bloque de cuatro: 00 07 00 modo.
        self.aparato.escribir(&[SMB_MODO, 4, 0x00, 0x07, 0x00, ABSOLUTO as u8], PLAZO_MS)?;
        let p = self.bloque(SMB_PRODUCTO, 2)?;
        self.producto = u16::from_be_bytes([p[0], p[1]]);
        self.clickpad = p[0] & 0x10 != 0;
        self.patron = 0;
        self.version = self.bloque(SMB_VERSION, 3)?[2];
        let m = self.bloque(SMB_RANGO, 3)?;
        let res = self.bloque(SMB_RESOLUCION, 3)?;
        self.medida = Medida {
            x_max: i32::from(m[0] & 0x0f) << 8 | i32::from(m[1]),
            y_max: i32::from(m[0] & 0xf0) << 4 | i32::from(m[2]),
            x_res: self.resolucion(res[1] & 0x0f),
            y_res: self.resolucion(res[1] >> 4),
        };
        let t = self.bloque(SMB_TRAZAS, 3)?;
        self.fijar_trazas(t[1], t[2]);
        self.ajuste_presion = 25;
        Ok(())
    }

    fn fijar_trazas(&mut self, x: u8, y: u8) {
        let ancho = |maximo: i32, n: u8| if n == 0 { 0 } else { (maximo / i32::from(n) - 90).max(0) };
        self.traza = (ancho(self.medida.x_max, x), ancho(self.medida.y_max, y));
    }

    fn botones(salida: &mut Salida, id: u16, antes: &mut u8, ahora: u8) {
        for (bit, codigo) in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO].into_iter().enumerate() {
            if (*antes ^ ahora) & 1 << bit != 0 {
                salida.push((id, Suceso::Boton { codigo, presionado: ahora & 1 << bit != 0 }));
            }
        }
        *antes = ahora;
    }

    /// `informe` empieza dos bytes antes del identificador, como lo da I²C.
    fn interpretar(&mut self, informe: &[u8; 39], salida: &mut Salida) -> Result<(), Fallo> {
        match informe[2] {
            INFORME | INFORME_ALTO => {
                let alto = informe[2] == INFORME_ALTO;
                let toque = informe[3];
                let mut posicion = 4;
                let mut lista = Vec::new();
                for i in 0..DEDOS {
                    if toque & 1 << (3 + i) == 0 {
                        continue;
                    }
                    let Some(&[a, b, c, d, z]) = informe.get(posicion..posicion + 5) else { break };
                    posicion += 5;
                    let (x, y) = if alto {
                        (i32::from(u16::from_be_bytes([a, b])), i32::from(u16::from_be_bytes([c, d])))
                    } else {
                        (i32::from(a & 0xf0) << 4 | i32::from(b), i32::from(a & 0x0f) << 8 | i32::from(c))
                    };
                    if x > self.medida.x_max || y > self.medida.y_max {
                        continue;
                    }
                    let presion = (u16::from(z) + self.ajuste_presion).min(255) * 257;
                    // Trazas que abarca; el panel cuenta desde abajo.
                    let mk = if alto { informe.get(33 + i).copied().unwrap_or(0) } else { d };
                    let ancho = (i32::from(mk & 0x0f) * self.traza.0).max(i32::from(mk >> 4) * self.traza.1);
                    lista.push(contacto(i as u32, x, self.medida.y_max - y, presion, if alto && self.smbus { 0 } else { ancho }));
                }
                Self::botones(salida, PANEL, &mut self.botones, toque & 0x07);
                self.dedos.informar(PANEL, lista, salida);
                Ok(())
            }
            INFORME_PALANCA | INFORME_PALANCA_2 => {
                let p = &informe[3..9];
                self.nuevo |= !self.hay_palanca;
                self.hay_palanca = true;
                Self::botones(salida, PALANCA, &mut self.palanca, p[0] & 0x07);
                if p[3] & 0x0f == 0x06 {
                    let dx = i32::from(p[4]) - (i32::from(p[1] ^ 0x80) << 1);
                    let dy = (i32::from(p[2] ^ 0x80) << 1) - i32::from(p[5]);
                    if dx != 0 || dy != 0 {
                        salida.push((PALANCA, Suceso::Movimiento { dx, dy }));
                    }
                }
                Ok(())
            }
            otro => Err(Fallo::protocolo(format!("el panel Elan mandó el informe {:#04x}", otro))),
        }
    }
}

impl Tactil for Elan {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        if self.smbus { Conexion::Smbus } else { Conexion::I2c }
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let nombre = if self.clickpad { "panel Elan (clickpad)" } else { "panel Elan" };
        let ficha = Ficha {
            id: PANEL,
            clase: clase::PANEL,
            nombre,
            fabricante: 0x04f3,
            producto: self.producto,
            version: u16::from(self.version),
            medida: self.medida,
            contactos: DEDOS as u8,
            clickpad: self.clickpad,
            presion: true,
            tamano: true,
            botones: &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO],
        };
        let mut lista = alloc::vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)];
        // La palanca solo se conoce cuando manda su primer informe.
        if self.hay_palanca {
            let palanca = Ficha {
                id: PALANCA,
                clase: clase::RATON,
                nombre: "palanca Elan",
                fabricante: 0x04f3,
                producto: self.producto,
                botones: &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO],
                ..Ficha::default()
            };
            lista.push(tactil::aparato(&palanca, self.conexion(), &self.ruta));
        }
        lista
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        (self.botones, self.palanca) = (0, 0);
        if self.smbus { self.preguntar_smbus()? } else { self.preguntar_i2c()? }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut informe = [0u8; 39];
        if self.smbus {
            let v = self.aparato.leer_bloque(SMB_PAQUETE, PLAZO_MS)?;
            for (d, o) in informe.iter_mut().skip(2).zip(&v) {
                *d = *o;
            }
        } else {
            let largo = if self.patron <= 1 { 34 } else { 39 };
            let destino = &mut informe[..largo];
            self.aparato.transferir(&mut [Tramo::Leer(destino)], PLAZO_MS)?;
        }
        self.interpretar(&informe, salida)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        if self.smbus {
            self.aparato.escribir(&[SMB_DORMIR], PLAZO_MS)
        } else {
            self.escribir(ORDEN, DORMIR)
        }
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.nuevo)
    }

    fn describir(&self) -> String {
        format!(
            "Elan producto {:#06x}, firmware {}, patrón {}, {}x{}",
            self.producto, self.version, self.patron, self.medida.x_max, self.medida.y_max
        )
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let elan = Elan {
        aparato,
        smbus: dato == 1,
        ruta,
        patron: 0,
        producto: 0,
        version: 0,
        medida: Medida::default(),
        traza: (0, 0),
        clickpad: false,
        ajuste_presion: 25,
        dedos: Dedos::default(),
        botones: 0,
        palanca: 0,
        hay_palanca: false,
        nuevo: false,
    };
    Montado::arrancar(elan, avisos, diario)
}
