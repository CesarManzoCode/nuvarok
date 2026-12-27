//! Paneles y pantallas táctiles Synaptics que hablan RMI4, por I²C, por SMBus
//! y por HID sobre USB.

#![no_std]
#![no_main]

extern crate alloc;

mod rmi;
mod transporte;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use ps2::panel::relativo;
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

use rmi::{Botones, Superficie, Tabla};
use transporte::{Bus, Usb, ruta_i2c};

controlador::modulo! {
    nombre: "ctl-entrada-synaptics-rmi",
    familia: Entrada,
    reglas: &[
        Regla::acpi("syna,rmi4-i2c").dato(1),
        // El que publique quien maneja el SMBus (dirección 0x2c).
        Regla::otro("i2c", "synaptics-smbus").dato(2),
        Regla::usb(0x1532, 0x011d),
        Regla::usb(0x17ef, 0x6085),
        Regla::usb(0x0461, 0x4e72),
        Regla::usb(0x06cb, 0x81a7),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PANEL: u16 = 1;
const PALANCA: u16 = 2;
const CONFIGURADO: u8 = 0x80;
const SIN_DORMITAR: u8 = 0x04;
const REPOSO: u8 = 0x01;
/// Tamaño de un objeto de F12.
const OBJETO: usize = 8;

struct Synaptics {
    bus: Bus,
    ruta: String,
    producto: String,
    tabla: Tabla,
    superficie: Superficie,
    /// Bytes de dedos que se leen y, en F12, dónde empiezan los objetos.
    largo: usize,
    objetos: usize,
    botones: Option<Botones>,
    estado_botones: ps2::panel::Botones,
    dedos: Dedos,
    /// El byte de control de F01 en marcha.
    control: u8,
    /// Paquete a medias de la palanca.
    palanca: Vec<u8>,
    botones_palanca: ps2::panel::Botones,
    /// Bytes de la cola de F03; 0 si no hay palanca.
    cola_palanca: usize,
}

impl Synaptics {
    /// El código de la línea `i`: con palanca, las de la 3 a la 5 son sus teclas.
    fn codigo(&self, i: usize, orden: usize) -> u16 {
        const TRES: [u16; 3] = [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO];
        if self.cola_palanca > 0 && (3..6).contains(&i) { TRES[i - 3] } else { TRES[orden.min(2)] }
    }

    fn clickpad(&self) -> bool {
        let propios = self.botones.as_ref().map_or(0, |b| {
            b.validos.iter().filter(|&&i| self.cola_palanca == 0 || !(3..6).contains(&i)).count()
        });
        self.superficie.clickpad || propios == 1
    }

    fn leer_dedos(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut b = vec![0u8; self.largo];
        let invertir = !matches!(self.bus, Bus::I2c(_));
        let y_de = |y: i32, maximo: i32| if invertir { maximo - y } else { y };
        let mut lista = Vec::new();
        if let Some(f) = self.tabla.f12 {
            self.bus.leer(f.datos, &mut b)?;
            let desde = b.get(self.objetos..).unwrap_or(&[]);
            for (i, o) in desde.chunks_exact(OBJETO).take(self.superficie.dedos).enumerate() {
                // 1 dedo, 2 y 0x0b lápiz, 3 palma, 4 sin clasificar, 6 guante.
                if !matches!(o[0], 1 | 2 | 3 | 4 | 6 | 0x0b) {
                    continue;
                }
                let x = i32::from(u16::from_le_bytes([o[1], o[2]]));
                let y = i32::from(u16::from_le_bytes([o[3], o[4]]));
                let ancho = i32::from(o[6].max(o[7]));
                let mut c = contacto(i as u32, x, y_de(y, self.superficie.y_max), u16::from(o[5]) * 257, ancho);
                c.confianza = o[0] != 3;
                lista.push(c);
            }
        } else if let Some(f) = self.tabla.f11 {
            self.bus.leer(f.datos, &mut b)?;
            let estados = self.superficie.dedos.div_ceil(4);
            for i in 0..self.superficie.dedos {
                // Dos bits por dedo: 1 presente.
                if (b[i / 4] >> ((i % 4) * 2)) & 0x03 != 1 {
                    continue;
                }
                let p = &b[estados + i * 5..estados + i * 5 + 5];
                let x = i32::from(p[0]) << 4 | i32::from(p[2] & 0x0f);
                let y = i32::from(p[1]) << 4 | i32::from(p[2] >> 4);
                let ancho = i32::from((p[3] & 0x0f).max(p[3] >> 4));
                lista.push(contacto(i as u32, x, y_de(y, self.superficie.y_max), u16::from(p[4]) * 257, ancho));
            }
        }
        self.dedos.informar(PANEL, lista, salida);
        Ok(())
    }

    fn leer_botones(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let Some(b) = &self.botones else { return Ok(()) };
        if b.validos.is_empty() {
            return Ok(());
        }
        let mut d = vec![0u8; b.bytes];
        let (donde, validos) = (b.datos, b.validos.clone());
        self.bus.leer(donde, &mut d)?;
        for (orden, &i) in validos.iter().enumerate() {
            // Activos en bajo.
            let apretado = d[i / 8] & 1 << (i % 8) == 0;
            let codigo = self.codigo(i, orden);
            self.estado_botones.poner(PANEL, i as u32, codigo, apretado, salida);
        }
        Ok(())
    }

    /// Lo que la palanca dejó en la cola de F03: paquetes PS/2 de tres bytes.
    fn leer_palanca(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let Some(f) = self.tabla.f03.filter(|_| self.cola_palanca > 0) else { return Ok(()) };
        let mut cola = vec![0u8; self.cola_palanca];
        self.bus.leer(f.datos.wrapping_add(2), &mut cola)?;
        for par in cola.chunks_exact(2) {
            // Bit 0: hay byte; 6 y 7: error de plazo o de paridad.
            if par[0] & 1 == 0 {
                continue;
            }
            if par[0] & 0xc0 != 0 {
                self.palanca.clear();
                continue;
            }
            // El primer byte lleva el bit 3; el 0xfa es la confirmación.
            if self.palanca.is_empty() && (par[1] == 0xfa || par[1] & 0x08 == 0) {
                continue;
            }
            self.palanca.push(par[1]);
            if let [a, b, c] = self.palanca[..] {
                relativo(PALANCA, [a, b, c], &mut self.botones_palanca, 0, salida);
                self.palanca.clear();
            }
        }
        Ok(())
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        self.bus.olvidar();
        if let Bus::Usb(u) = &self.bus {
            u.poner_modo()?;
        }
        let tabla = Tabla::recorrer(&mut self.bus)?;
        let Some(f01) = tabla.f01 else { return Err(Fallo::protocolo(String::from("RMI sin F01"))) };
        let mut consulta = [0u8; 21];
        self.bus.leer(f01.consulta, &mut consulta)?;
        self.producto = consulta[11..].iter().filter(|c| c.is_ascii_graphic()).map(|&c| c as char).collect();

        self.botones = match (tabla.f30, tabla.f3a) {
            (Some(f), _) => Some(rmi::f30(&mut self.bus, f)?),
            (None, Some(f)) => Some(rmi::f3a(&mut self.bus, f)?),
            _ => None,
        };
        if let Some(f) = tabla.f12 {
            (self.superficie, self.largo, self.objetos) = rmi::f12(&mut self.bus, f)?;
        } else if let Some(f) = tabla.f11 {
            (self.superficie, self.largo) = rmi::f11(&mut self.bus, f)?;
        }
        if self.superficie.x_max == 0 || self.superficie.y_max == 0 {
            return Err(Fallo::protocolo(String::from("el chip RMI dice una superficie vacía")));
        }

        self.cola_palanca = 0;
        self.palanca.clear();
        if let Some(f) = tabla.f03 {
            let mut q = [0u8; 2];
            self.bus.leer(f.consulta, &mut q)?;
            // Sin segundo grupo de consultas la cola es de siete.
            let n = if (q[0] & 0x07) == 0 || (q[0] >> 4) & 0x07 == 0 { 7 } else { q[1] & 0x0f };
            self.cola_palanca = usize::from(n) * 2;
        }

        // Configurado, despierto, y solo las interrupciones que se atienden.
        let mut c = [0u8; 1];
        self.bus.leer(f01.control, &mut c)?;
        self.control = (c[0] & !0x03) | CONFIGURADO | SIN_DORMITAR;
        self.bus.escribir(f01.control, &[self.control])?;
        self.bus.escribir(f01.control.wrapping_add(1), &tabla.mascara())?;
        if let Some(f) = tabla.f03.filter(|_| self.cola_palanca > 0) {
            // La palanca arranca callada: se le manda «empezar a informar».
            self.bus.escribir(f.datos, &[0xf4])?;
            espera::pausa_ms(20);
        }
        self.tabla = tabla;
        Ok(())
    }
}

impl Tactil for Synaptics {
    fn linea(&self) -> &dyn Linea {
        &self.bus
    }

    fn conexion(&self) -> Conexion {
        match self.bus {
            Bus::I2c(_) => Conexion::I2c,
            Bus::Smbus(_) => Conexion::Smbus,
            Bus::Usb(_) => Conexion::Usb,
        }
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let s = self.superficie;
        let nombre = format!("Synaptics {}", self.producto);
        let botones: &[u16] = if self.botones.as_ref().is_some_and(|b| !b.validos.is_empty()) {
            &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO]
        } else {
            &[]
        };
        let ficha = Ficha {
            id: PANEL,
            clase: if s.pantalla { clase::PANTALLA } else { clase::PANEL },
            nombre: &nombre,
            fabricante: 0x06cb,
            medida: Medida {
                x_max: s.x_max,
                y_max: s.y_max,
                x_res: s.x_max.checked_div(s.x_mm).unwrap_or(0),
                y_res: s.y_max.checked_div(s.y_mm).unwrap_or(0),
            },
            contactos: s.dedos.min(32) as u8,
            clickpad: self.clickpad(),
            presion: true,
            tamano: true,
            botones,
            ..Ficha::default()
        };
        let mut lista = vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)];
        if self.cola_palanca > 0 {
            let ficha = Ficha {
                id: PALANCA,
                clase: clase::RATON,
                nombre: "palanca del panel Synaptics",
                fabricante: 0x06cb,
                botones: &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO],
                ..Ficha::default()
            };
            lista.push(tactil::aparato(&ficha, self.conexion(), &self.ruta));
        }
        lista
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.estado_botones.olvidar();
        self.botones_palanca.olvidar();
        self.preparar()?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if let Bus::Usb(u) = &mut self.bus {
            if !u.atencion()? {
                return if u.ausente() { Err(Fallo::ausente("USB")) } else { Ok(()) };
            }
        }
        let Some(f01) = self.tabla.f01 else { return Ok(()) };
        // El estado y las interrupciones pendientes; leerlos las da por atendidas.
        let mut e = vec![0u8; 1 + self.tabla.mascara().len()];
        self.bus.leer(f01.datos, &mut e)?;
        // Sin configurar: el chip se reinició solo.
        if e[0] & 0x80 != 0 {
            return self.preparar();
        }
        self.leer_dedos(salida)?;
        self.leer_botones(salida)?;
        self.leer_palanca(salida)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        let Some(f01) = self.tabla.f01 else { return Ok(()) };
        let r = self.bus.escribir(f01.control, &[(self.control & !(0x03 | SIN_DORMITAR)) | REPOSO]);
        if let Bus::Usb(u) = &mut self.bus {
            u.dormir()?;
        }
        r
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if let Bus::Usb(u) = &mut self.bus {
            u.despertar()?;
        }
        // El chip pudo perder la alimentación: se prepara de nuevo.
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!(
            "Synaptics RMI4 «{}», {}x{}, {} dedos, por F{}",
            self.producto,
            self.superficie.x_max,
            self.superficie.y_max,
            self.superficie.dedos,
            if self.tabla.f12.is_some() { "12" } else { "11" }
        )
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, dato, .. } = contexto;
    let (bus, ruta) = match aparato {
        AparatoModulo::Usb(u) => {
            let u = Usb::abrir(u)?;
            let ruta = u.ruta();
            (Bus::Usb(u), ruta)
        }
        otro => {
            let a = match otro {
                AparatoModulo::I2c(a) => a,
                otro => otro.i2c()?,
            };
            let ruta = ruta_i2c(&*a, nombre);
            (if dato == 2 { Bus::smbus(a) } else { Bus::i2c(a) }, ruta)
        }
    };
    let chip = Synaptics {
        bus,
        ruta,
        producto: String::new(),
        tabla: Tabla::default(),
        superficie: Superficie::default(),
        largo: 0,
        objetos: 0,
        botones: None,
        estado_botones: Default::default(),
        dedos: Dedos::default(),
        control: CONFIGURADO,
        palanca: Vec::new(),
        botones_palanca: Default::default(),
        cola_palanca: 0,
    };
    Montado::arrancar(chip, avisos, diario)
}
