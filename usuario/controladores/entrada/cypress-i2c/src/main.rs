//! Paneles Cypress (APA) por I²C: los de la generación 3, por registros, y los
//! de las generaciones 5 y 6, con el protocolo de informes PIP.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-cypress-i2c",
    familia: Entrada,
    reglas: &[
        Regla::acpi("CYAP0000").dato(3),
        Regla::acpi("CYAP0001").dato(5),
        Regla::acpi("CYAP0002").dato(6),
        Regla::acpi("cypress,cyapa").dato(0),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;

// Generación 3: registros.
const DATOS: u8 = 0x00;
const ENERGIA: u8 = 0x29;
const CONSULTA: u8 = 0x2a;
const CARGADOR_EN_MARCHA: u8 = 0x10;
const CARGADOR_OCUPADO: u8 = 0x80;
const CARGADOR_ACTIVO: u8 = 0x20;
const ENERGIA_PLENA: u8 = 0x3f << 2;
const ENERGIA_REPOSO: u8 = 0x05 << 2;
/// El cargador obedece a estas órdenes con su clave fija (00…07).
const SALIR_DEL_CARGADOR: [u8; 12] = [0x00, 0x00, 0xff, 0xa5, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
const DESACTIVAR_CARGADOR: [u8; 12] = [0x00, 0x00, 0xff, 0x3b, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];

// Generaciones 5 y 6: PIP.
const DESCRIPTOR_APLICACION: u8 = 0xf7;
const DESCRIPTOR_CARGADOR: u8 = 0xff;
const RESPUESTA: u8 = 0x1f;
const INFORME_DEDOS: u8 = 0x01;
const INFORME_BOTONES: u8 = 0x03;
const INFORME_BOTONES_VIEJO: u8 = 0x05;
const INFORME_PULSADOR: u8 = 0x06;
const SALIDA_DEL_CARGADOR_PIP: [u8; 13] = [0x04, 0x00, 0x0b, 0x00, 0x40, 0x00, 0x01, 0x3b, 0x00, 0x00, 0x20, 0xc7, 0x17];
const DATOS_DEL_SISTEMA: [u8; 7] = [0x04, 0x00, 0x05, 0x00, 0x2f, 0x00, 0x02];
const LARGO_DATOS_DEL_SISTEMA: usize = 71;
const MAXIMO: usize = 127;

struct Cypress {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    /// 3, 5 o 6; 0: se averigua.
    generacion: u8,
    producto: String,
    version: (u8, u8),
    medida: Medida,
    /// Bit 0 izquierdo, 1 derecho, 2 medio.
    botones_presentes: u8,
    invertido: (bool, bool),
    botones: u8,
    dedos: Dedos,
}

impl Cypress {
    fn registros(&self, desde: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        self.aparato.pedir(&[desde], destino, PLAZO_MS)
    }

    fn botones(&mut self, ahora: u8, salida: &mut Salida) {
        for (bit, codigo) in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO].into_iter().enumerate() {
            if (self.botones ^ ahora) & self.botones_presentes & 1 << bit != 0 {
                salida.push((1, Suceso::Boton { codigo, presionado: ahora & 1 << bit != 0 }));
            }
        }
        self.botones = ahora;
    }

    /// Saca a la generación 3 de su cargador y lee lo que es.
    fn preparar_3(&mut self) -> Result<(), Fallo> {
        let mut listo = false;
        for _ in 0..40 {
            let mut e = [0u8; 3];
            self.registros(DATOS, &mut e)?;
            if e[0] == 0 && e[1] & (CARGADOR_EN_MARCHA | CARGADOR_OCUPADO) != 0 {
                if e[1] & CARGADOR_OCUPADO == 0 {
                    if e[2] & CARGADOR_ACTIVO != 0 {
                        self.aparato.escribir(&DESACTIVAR_CARGADOR, PLAZO_MS)?;
                    } else {
                        self.aparato.escribir(&SALIR_DEL_CARGADOR, PLAZO_MS)?;
                    }
                }
            } else if e[0] & 0x80 != 0 {
                listo = true;
                break;
            }
            espera::pausa_ms(100);
        }
        if !listo {
            return Err(Fallo::plazo("que el panel Cypress salga de su cargador"));
        }
        let mut c = [0u8; 27];
        self.registros(CONSULTA, &mut c)?;
        if c[20] & 0x0f != 3 {
            return Err(Fallo::protocolo(format!("el panel Cypress dice ser de la generación {}", c[20] & 0x0f)));
        }
        self.producto = texto(&c[..13]);
        self.version = (c[15], c[16]);
        self.botones_presentes = (c[19] >> 3) & 0x07;
        let x = i32::from(c[21] & 0xf0) << 4 | i32::from(c[22]);
        let y = i32::from(c[21] & 0x0f) << 8 | i32::from(c[23]);
        let mm_x = i32::from(c[24] & 0xf0) << 4 | i32::from(c[25]);
        let mm_y = i32::from(c[24] & 0x0f) << 8 | i32::from(c[26]);
        self.medida = Medida { x_max: x, y_max: y, x_res: x.checked_div(mm_x).unwrap_or(0), y_res: y.checked_div(mm_y).unwrap_or(0) };
        self.energia_3(ENERGIA_PLENA)
    }

    fn energia_3(&self, modo: u8) -> Result<(), Fallo> {
        let mut r = [0u8; 1];
        self.registros(ENERGIA, &mut r)?;
        self.aparato.escribir(&[ENERGIA, (r[0] & !0xfc) | modo], PLAZO_MS)
    }

    fn informe_pip(&self, b: &mut [u8]) -> Result<usize, Fallo> {
        self.aparato.transferir(&mut [Tramo::Leer(b)], PLAZO_MS)?;
        Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }

    /// Manda una orden y espera su respuesta, descartando otros informes.
    fn respuesta_pip(&self, orden: &[u8], que: &str, es: impl Fn(&[u8]) -> bool) -> Result<[u8; MAXIMO], Fallo> {
        self.aparato.escribir(orden, PLAZO_MS)?;
        let mut b = [0u8; MAXIMO];
        for _ in 0..200 {
            espera::pausa_ms(10);
            let n = self.informe_pip(&mut b)?;
            if (5..=MAXIMO).contains(&n) && es(&b) {
                return Ok(b);
            }
        }
        Err(Fallo::plazo(que))
    }

    fn preparar_pip(&mut self) -> Result<(), Fallo> {
        let mut d = [0u8; 32];
        self.aparato.pedir(&[0x01, 0x00], &mut d, PLAZO_MS)?;
        match d[2] {
            DESCRIPTOR_APLICACION => {}
            DESCRIPTOR_CARGADOR => {
                self.aparato.escribir(&SALIDA_DEL_CARGADOR_PIP, PLAZO_MS)?;
                espera::pausa_ms(500);
                self.aparato.pedir(&[0x01, 0x00], &mut d, PLAZO_MS)?;
                if d[2] != DESCRIPTOR_APLICACION {
                    return Err(Fallo::protocolo(String::from("el panel Cypress no sale de su cargador: le falta el firmware")));
                }
            }
            otro => return Err(Fallo::protocolo(format!("el descriptor del panel Cypress es el {:#04x}", otro))),
        }
        let r = self.respuesta_pip(&DATOS_DEL_SISTEMA, "los datos del panel Cypress", |b| {
            b[2] == RESPUESTA && b[3] == 0 && b[4] & 0x7f == 0x02
        })?;
        if usize::from(u16::from_le_bytes([r[0], r[1]])) < LARGO_DATOS_DEL_SISTEMA {
            return Err(Fallo::protocolo(String::from("los datos del panel Cypress vienen cortos")));
        }
        let par = |i: usize| i32::from(u16::from_le_bytes([r[i], r[i + 1]]));
        if par(7) & 0xf000 != 0x1000 {
            return Err(Fallo::protocolo(format!("el aparato Cypress no es un panel: familia {:#06x}", par(7))));
        }
        // Dónde está cada dato cambia entre las dos generaciones.
        let (mm, maximo, origen, producto, version) = if self.generacion == 6 {
            (35, 39, 45, 51, 9)
        } else {
            let antiguo = (r[49] >> 4) < 2;
            (54, 58, 64, 33, if antiguo { 15 } else { 9 })
        };
        let (mm_x, mm_y) = (par(mm) / 100, par(mm + 2) / 100);
        let (x, y) = (par(maximo), par(maximo + 2));
        if x == 0 || y == 0 {
            return Err(Fallo::protocolo(String::from("el panel Cypress dice una superficie vacía")));
        }
        self.medida = Medida { x_max: x, y_max: y, x_res: x.checked_div(mm_x).unwrap_or(0), y_res: y.checked_div(mm_y).unwrap_or(0) };
        self.invertido = (r[origen] & 1 != 0, r[origen + 1] & 1 != 0);
        self.botones_presentes = r[70] & 0x07;
        self.producto = texto(&r[producto..producto + 13]);
        self.version = (r[version], r[version + 1]);
        Ok(())
    }

    /// Deja o quita el reposo profundo (la orden de energía de HID por I²C).
    fn energia_pip(&self, dormir: bool) -> Result<(), Fallo> {
        self.aparato.escribir(&[0x05, 0x00, u8::from(dormir), 0x08], PLAZO_MS)
    }

    fn leer_3(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut d = [0u8; 27];
        self.registros(DATOS, &mut d)?;
        if d[0] & 0x83 != 0x83 || d[1] & 0x08 == 0 {
            return Err(Fallo::protocolo(format!("estado del panel Cypress: {:02x} {:02x}", d[0], d[1])));
        }
        let lista = d[2..]
            .chunks_exact(5)
            .take(usize::from(d[1] >> 4))
            .map(|t| {
                let x = i32::from(t[0] & 0xf0) << 4 | i32::from(t[1]);
                let y = i32::from(t[0] & 0x0f) << 8 | i32::from(t[2]);
                contacto(u32::from(t[4]), x, y, u16::from(t[3]) * 257, 0)
            })
            .collect();
        self.botones(d[1] & 0x07, salida);
        self.dedos.informar(1, lista, salida);
        Ok(())
    }

    fn leer_pip(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut b = [0u8; MAXIMO];
        let n = self.informe_pip(&mut b)?;
        // Dos bytes son un aviso vacío.
        if n <= 2 {
            return Ok(());
        }
        if n > MAXIMO {
            return Err(Fallo::protocolo(format!("el panel Cypress anuncia un informe de {} bytes", n)));
        }
        match b[2] {
            INFORME_DEDOS if n >= 7 => {
                let mut lista = Vec::new();
                for t in b[7..n.max(7)].chunks_exact(12).take(usize::from(b[5] & 0x1f)) {
                    // Suceso 3: se levantó.
                    if (t[1] >> 5) & 0x03 == 3 {
                        continue;
                    }
                    let mut x = i32::from(u16::from_le_bytes([t[2], t[3]]));
                    let mut y = i32::from(u16::from_le_bytes([t[4], t[5]]));
                    if self.invertido.0 {
                        x = self.medida.x_max - x;
                    }
                    if self.invertido.1 {
                        y = self.medida.y_max - y;
                    }
                    let mut c = contacto(u32::from(t[1] & 0x1f), x, y, u16::from(t[6]) * 257, i32::from(t[7]));
                    c.alto = i32::from(t[8]);
                    lista.push(c);
                }
                self.dedos.informar(1, lista, salida);
            }
            INFORME_BOTONES | INFORME_BOTONES_VIEJO | INFORME_PULSADOR if n >= 6 => self.botones(b[5] & 0x07, salida),
            _ => {}
        }
        Ok(())
    }
}

fn texto(b: &[u8]) -> String {
    b.iter().filter(|c| c.is_ascii_graphic()).map(|&c| c as char).collect()
}

impl Tactil for Cypress {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::I2c
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let presentes: Vec<u16> = [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO]
            .into_iter()
            .enumerate()
            .filter(|(bit, _)| self.botones_presentes & 1 << bit != 0)
            .map(|(_, c)| c)
            .collect();
        let ficha = Ficha {
            id: 1,
            clase: clase::PANEL,
            nombre: "panel Cypress",
            fabricante: 0x04b4,
            version: u16::from(self.version.0) << 8 | u16::from(self.version.1),
            medida: self.medida,
            contactos: if self.generacion == 3 { 5 } else { 10 },
            clickpad: presentes.len() == 1,
            presion: true,
            tamano: self.generacion != 3,
            botones: &presentes,
            ..Ficha::default()
        };
        vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.botones = 0;
        if self.generacion == 0 {
            // Los dos de PIP contestan su descriptor; el otro, no.
            let mut d = [0u8; 32];
            let pip = self.aparato.pedir(&[0x01, 0x00], &mut d, PLAZO_MS).is_ok()
                && d[0] == 32
                && matches!(d[2], DESCRIPTOR_APLICACION | DESCRIPTOR_CARGADOR);
            if pip {
                return Err(Fallo::no_soportado("un panel Cypress PIP sin saber su generación (5 o 6)"));
            }
            self.generacion = 3;
        }
        if self.generacion == 3 { self.preparar_3()? } else { self.preparar_pip()? }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.generacion == 3 { self.leer_3(salida) } else { self.leer_pip(salida) }
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        if self.generacion == 3 { self.energia_3(ENERGIA_REPOSO) } else { self.energia_pip(true) }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        let r = if self.generacion == 3 { self.energia_3(ENERGIA_PLENA) } else { self.energia_pip(false) };
        if r.is_err() { self.iniciar(diario) } else { Ok(()) }
    }

    fn describir(&self) -> String {
        format!(
            "Cypress generación {} «{}», firmware {}.{}, {}x{}",
            self.generacion, self.producto, self.version.0, self.version.1, self.medida.x_max, self.medida.y_max
        )
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, dato, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let chip = Cypress {
        aparato,
        ruta,
        generacion: dato as u8,
        producto: String::new(),
        version: (0, 0),
        medida: Medida::default(),
        botones_presentes: 0,
        invertido: (false, false),
        botones: 0,
        dedos: Dedos::default(),
    };
    Montado::arrancar(chip, avisos, diario)
}
