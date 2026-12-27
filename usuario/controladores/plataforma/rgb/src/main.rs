//! Luces de colores: ASUS Aura (USB y SMBus/ENE), Gigabyte RGB Fusion 2, MSI
//! Mystic Light, accesorios Razer y ratones y teclados Corsair. Las luces de los
//! ratones Logitech y de los teclados y ratones Razer las pone `entrada`, que
//! tiene su interfaz (`hid::luces`).
//!
//! Las luces no se pueden leer: se recuerda lo último puesto, que se repone al
//! despertar. Solo se toman interfaces que no sean de teclas ni de puntero.

#![no_std]
#![no_main]

extern crate alloc;

mod aparatos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, EstadoZona, IdParte, Lectura, Luces, Orden, OrdenLuces, Parte, Plataforma, Respuesta,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::buses::concesion::UsbConEquipo;
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Causa, Contexto, Fallo, Regla};

use aparatos::{EFECTOS, Luz};

const AURA: u64 = 1;
const FUSION: u64 = 2;
const MYSTIC: u64 = 3;
const RAZER: u64 = 4;
const CORSAIR: u64 = 5;
const ENE: u64 = 7;
const CORSAIR_TECLADO: u64 = 8;

const fn teclado(producto: u16) -> Regla {
    Regla::usb(0x1b1c, producto).numero_interfaz(1).dato(CORSAIR_TECLADO)
}

const fn asus(producto: u16) -> Regla {
    Regla::usb(0x0b05, producto).dato(AURA)
}

const fn giga(producto: u16) -> Regla {
    Regla::usb(0x048d, producto).dato(FUSION)
}

const fn alfombra(producto: u16) -> Regla {
    Regla::usb(0x1532, producto).numero_interfaz(0).dato(RAZER)
}

const fn raton(producto: u16) -> Regla {
    Regla::usb(0x1b1c, producto).numero_interfaz(1).dato(CORSAIR)
}

controlador::modulo! {
    nombre: "ctl-plataforma-rgb",
    familia: Plataforma,
    reglas: &[
        asus(0x18f3), asus(0x1939), asus(0x19af), asus(0x1aa6), asus(0x1bed),
        giga(0x8297), giga(0x8950), giga(0x5702), giga(0x5711),
        Regla::usb_fabricante(0x1462).interfaz_usb(3, 0, 0).dato(MYSTIC),
        alfombra(0x0c00), alfombra(0x0c01), alfombra(0x0c02), alfombra(0x0c04), alfombra(0x0c05), alfombra(0x0c06),
        alfombra(0x0c08), alfombra(0x0f08),
        raton(0x1b34), raton(0x1b74), raton(0x1b3c), raton(0x1b75), raton(0x1b5d), raton(0x1b12), raton(0x1b2e),
        raton(0x1b5a), raton(0x1b5c), raton(0x1b1e), raton(0x1b3e), raton(0x1b8b), raton(0x1b2f), raton(0x1b32),
        teclado(0x1b13), teclado(0x1b33), teclado(0x1b38), teclado(0x1b17), teclado(0x1b37), teclado(0x1b39),
        teclado(0x1b11), teclado(0x1b20), teclado(0x1b44),
        teclado(0x1b3d), teclado(0x1b4f), teclado(0x1b49), teclado(0x1b6b), teclado(0x1b55), teclado(0x1b2d), teclado(0x1b82),
        Regla::usb(0x0db0, 0x0076).interfaz_usb(3, 0, 0).dato(MYSTIC),
        Regla::otro("i2c", "ene-rgb").dato(ENE),
    ],
    firmware: &[],
    iniciar: iniciar,
}

struct Rgb {
    luz: Box<dyn Luz>,
    estado: Vec<EstadoZona>,
    /// Las zonas que el usuario puso, las que se reponen.
    puestas: Vec<bool>,
    diario: Diario,
}

impl Rgb {
    fn aplicar(&mut self, zona: usize, e: EstadoZona) -> Result<(), Fallo> {
        // El brillo, de 0 a 100, escala el color.
        let color = e.color.map(|c| (u16::from(c) * u16::from(e.brillo.min(100)) / 100) as u8);
        self.luz.poner(zona, e.efecto, color)
    }
}

impl Comun for Rgb {
    fn describir(&self) -> String {
        format!("luces {}: {} zonas\n", self.luz.nombre(), self.estado.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        !self.luz.presente()
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        for zona in 0..self.estado.len() {
            if self.puestas[zona] {
                self.aplicar(zona, self.estado[zona])?;
            }
        }
        if self.puestas.contains(&true) {
            self.luz.enviar()?;
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorPlataforma for Rgb {
    fn partes(&self) -> Vec<Parte> {
        alloc::vec![Parte { id: 0, clase: Clase::Luces, nombre: String::from(self.luz.nombre()), ruta: String::new() }]
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        Ok(Lectura::Luces(Luces {
            zonas: self.luz.zonas(),
            efectos: EFECTOS.iter().take(self.luz.efectos()).map(|e| String::from(*e)).collect(),
            estado: self.estado.clone(),
        }))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::Luces(OrdenLuces { zona, estado }) = orden else {
            return Err(Fallo::no_soportado("esa orden en unas luces"));
        };
        if parte != 0 || usize::from(estado.efecto) >= self.luz.efectos() {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte o ese efecto no existen"));
        }
        let zonas = match zona {
            Some(z) if usize::from(z) < self.estado.len() => usize::from(z)..usize::from(z) + 1,
            Some(_) => return Err(Fallo::nuevo(Causa::Argumento, "esa zona no existe")),
            None => 0..self.estado.len(),
        };
        for z in zonas {
            self.aplicar(z, estado)?;
            self.estado[z] = estado;
            self.puestas[z] = true;
        }
        self.luz.enviar()?;
        Ok(Respuesta::Hecho)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, dato, identidad, diario, .. } = contexto;
    // A los de MSI el servicio les agrega el modelo de la placa.
    let (aparato, placa) = match aparato {
        AparatoModulo::Otro { bus, conexion } if dato == MYSTIC => {
            let c = conexion.downcast::<UsbConEquipo>().map_err(|_| Fallo::nuevo(Causa::Argumento, format!("unas luces no llegan por {}", bus)))?;
            (AparatoModulo::Usb(c.usb), c.equipo.placa)
        }
        a => (a, String::new()),
    };
    let luz = match aparato {
        AparatoModulo::I2c(bus) if dato == ENE => aparatos::ene(bus)?,
        AparatoModulo::Usb(usb) => match dato {
            AURA => aparatos::aura(usb)?,
            FUSION => aparatos::fusion(usb)?,
            // El número de interfaz va en el quinto campo de la identidad.
            MYSTIC => aparatos::mystic(usb, identidad.valores.get(4).map_or(0, |&n| n as u8), &placa)?,
            RAZER => aparatos::razer(usb)?,
            CORSAIR => aparatos::corsair(usb)?,
            CORSAIR_TECLADO => aparatos::corsair_teclado(usb)?,
            _ => return Err(Fallo::nuevo(Causa::Argumento, "regla sin aparato")),
        },
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("unas luces no llegan por {}", otro.bus()))),
    };
    let zonas = luz.zonas().len();
    Ok(Box::new(Rgb { luz, estado: alloc::vec![EstadoZona::default(); zonas], puestas: alloc::vec![false; zonas], diario }))
}
