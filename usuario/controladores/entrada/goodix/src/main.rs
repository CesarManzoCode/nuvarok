//! Pantallas y paneles táctiles Goodix (GT9xx y GT1x) por I²C: registros de 16
//! bits, hasta diez dedos, teclas y lápiz.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::AparatoI2c;
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Lapiz, Salida, Suceso, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-goodix",
    familia: Entrada,
    reglas: &[
        Regla::acpi("GDIX1001"), Regla::acpi("GDIX1002"), Regla::acpi("GDIX1003"), Regla::acpi("GDX9110"),
        Regla::acpi("goodix,gt1151"), Regla::acpi("goodix,gt911"), Regla::acpi("goodix,gt9110"),
        Regla::acpi("goodix,gt912"), Regla::acpi("goodix,gt9147"), Regla::acpi("goodix,gt927"),
        Regla::acpi("goodix,gt9271"), Regla::acpi("goodix,gt928"), Regla::acpi("goodix,gt967"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;
const CONFIGURACION_GT9X: u16 = 0x8047;
const CONFIGURACION_GT1X: u16 = 0x8050;
const IDENTIDAD: u16 = 0x8140;
const COORDENADAS: u16 = 0x814e;
const LISTO: u8 = 0x80;
const HAY_TECLAS: u8 = 0x10;
const DEDOS: usize = 10;
const CONTACTO: usize = 8;
const PANTALLA: u16 = 1;
const LAPIZ: u16 = 2;
/// Los chips con la configuración de GT1x.
const GT1X: [&str; 6] = ["1151", "1158", "5663", "5688", "917S", "9286"];

struct Goodix {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    chip: String,
    version: u16,
    medida: Medida,
    contactos: u8,
    dedos: Dedos,
    teclas: u8,
    lapiz: Option<Lapiz>,
    hay_lapiz: bool,
    nuevo: bool,
}

impl Goodix {
    fn pedir(&self, registro: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.aparato
            .pedir(&registro.to_be_bytes(), destino, PLAZO_MS)
            .map_err(|f| f.en(&format!("el registro {:#06x} del Goodix", registro)))
    }

    fn teclas(&mut self, ahora: u8, salida: &mut Salida) {
        for i in 0..7u16 {
            if (self.teclas ^ ahora) & 1 << i != 0 {
                let codigo = boton::GENERICO.saturating_add(i);
                salida.push((PANTALLA, Suceso::Boton { codigo, presionado: ahora & 1 << i != 0 }));
            }
        }
        self.teclas = ahora;
    }

    fn levantar_lapiz(&mut self, salida: &mut Salida) {
        if let Some(l) = self.lapiz.take() {
            salida.push((LAPIZ, Suceso::Lapiz(Lapiz { presion: 0, cerca: false, tocando: false, botones: 0, ..l })));
        }
    }

    fn informe(&mut self, estado: u8, salida: &mut Salida) -> Result<(), Fallo> {
        let n = usize::from(estado & 0x0f);
        if n > DEDOS {
            return Err(Fallo::protocolo(format!("el Goodix dice {} contactos", n)));
        }
        let mut datos = [0u8; DEDOS * CONTACTO + 1];
        let largo = n * CONTACTO + usize::from(estado & HAY_TECLAS != 0);
        if largo > 0 {
            self.pedir(COORDENADAS + 1, &mut datos[..largo])?;
        }
        let teclas = if estado & HAY_TECLAS != 0 { datos[n * CONTACTO] } else { 0 };
        let le = |c: &[u8], i: usize| i32::from(u16::from_le_bytes([c[i], c[i + 1]]));
        // Un solo contacto con el bit alto del identificador es el lápiz.
        if n == 1 && datos[0] & 0x80 != 0 {
            let (x, y, p) = (le(&datos, 1), le(&datos, 3), le(&datos, 5));
            let lapiz = Lapiz {
                x,
                y,
                presion: (p.min(255) * 257) as u16,
                cerca: true,
                tocando: true,
                botones: (teclas >> 4) & 0x03,
                ..Lapiz::default()
            };
            self.nuevo |= !self.hay_lapiz;
            self.hay_lapiz = true;
            self.lapiz = Some(lapiz);
            self.dedos.informar(PANTALLA, Vec::new(), salida);
            salida.push((LAPIZ, Suceso::Lapiz(lapiz)));
            return Ok(());
        }
        self.levantar_lapiz(salida);
        self.teclas(teclas & 0x7f, salida);
        let lista = datos
            .chunks_exact(CONTACTO)
            .take(n)
            .map(|c| {
                let ancho = le(c, 5);
                contacto(u32::from(c[0] & 0x0f), le(c, 1), le(c, 3), 0, ancho)
            })
            .collect();
        self.dedos.informar(PANTALLA, lista, salida);
        Ok(())
    }
}

impl Tactil for Goodix {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::I2c
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let nombre = format!("pantalla táctil Goodix GT{}", self.chip);
        let ficha = Ficha {
            id: PANTALLA,
            clase: clase::PANTALLA,
            nombre: &nombre,
            fabricante: 0x0416,
            version: self.version,
            medida: self.medida,
            contactos: self.contactos,
            tamano: true,
            ..Ficha::default()
        };
        let mut lista = alloc::vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)];
        // El lápiz solo se conoce cuando se usa.
        if self.hay_lapiz {
            let ficha = Ficha { id: LAPIZ, clase: clase::LAPIZ, nombre: "lápiz Goodix", presion: true, medida: self.medida, ..Ficha::default() };
            lista.push(tactil::aparato(&ficha, self.conexion(), &self.ruta));
        }
        lista
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        (self.teclas, self.lapiz) = (0, None);
        let mut id = [0u8; 6];
        self.pedir(IDENTIDAD, &mut id)?;
        self.chip = id[..4].iter().take_while(|&&b| b.is_ascii_graphic()).map(|&b| b as char).collect();
        if self.chip.is_empty() {
            return Err(Fallo::protocolo(format!("lo que hay en el bus no se identifica como Goodix: {:02x?}", id)));
        }
        self.version = u16::from_le_bytes([id[4], id[5]]);
        let donde = if GT1X.contains(&self.chip.as_str()) { CONFIGURACION_GT1X } else { CONFIGURACION_GT9X };
        let mut c = [0u8; 7];
        self.pedir(donde, &mut c)?;
        let (x, y) = (u16::from_le_bytes([c[1], c[2]]), u16::from_le_bytes([c[3], c[4]]));
        if x == 0 || y == 0 {
            return Err(Fallo::protocolo(String::from("el Goodix no tiene configuración de fábrica (resolución 0)")));
        }
        self.medida = Medida { x_max: i32::from(x) - 1, y_max: i32::from(y) - 1, x_res: 0, y_res: 0 };
        self.contactos = (c[5] & 0x0f).min(DEDOS as u8);
        // Se descarta lo que hubiera quedado sin leer.
        self.aparato.escribir(&[0x81, 0x4e, 0], PLAZO_MS)?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut estado = [0u8];
        self.pedir(COORDENADAS, &mut estado)?;
        if estado[0] & LISTO == 0 {
            return Ok(());
        }
        let r = self.informe(estado[0], salida);
        // Pase lo que pase hay que decirle que ya se leyó.
        self.aparato.escribir(&[0x81, 0x4e, 0], PLAZO_MS)?;
        r
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        // Exige bajar la línea de interrupción como salida, y este módulo no la
        // maneja.
        Err(Fallo::no_soportado("el reposo del Goodix sin manejar su línea de interrupción"))
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.nuevo)
    }

    fn describir(&self) -> String {
        format!(
            "Goodix GT{} firmware {:#06x}, {}x{}, {} contactos",
            self.chip, self.version, self.medida.x_max, self.medida.y_max, self.contactos
        )
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::I2c(a) => a,
        otro => otro.i2c()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let chip = Goodix {
        aparato,
        ruta,
        chip: String::new(),
        version: 0,
        medida: Medida::default(),
        contactos: 0,
        dedos: Dedos::default(),
        teclas: 0,
        lapiz: None,
        hay_lapiz: false,
        nuevo: false,
    };
    Montado::arrancar(chip, avisos, diario)
}
