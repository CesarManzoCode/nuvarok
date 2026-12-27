//! Paneles y pantallas táctiles Atmel maXTouch por I²C: el chip se describe con
//! una tabla de objetos y manda mensajes numerados (T9 o T100 para los dedos,
//! T19 para el botón del panel, T15 para las teclas).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::i2c::AparatoI2c;
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-atmel-mxt",
    familia: Entrada,
    reglas: &[
        Regla::acpi("ATML0000").dato(1),
        Regla::acpi("ATML0001"),
        Regla::acpi("atmel,maxtouch"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;
const TABLA: u16 = 7;
const SIN_MENSAJE: u8 = 0xff;
const DEDOS: usize = 16;

const T5_MENSAJES: u8 = 5;
const T6_ORDENES: u8 = 6;
const T7_ENERGIA: u8 = 7;
const T9_DEDOS: u8 = 9;
const T15_TECLAS: u8 = 15;
const T19_GPIO: u8 = 19;
const T44_CUENTA: u8 = 44;
const T100_DEDOS: u8 = 100;

/// Un objeto de la tabla: dónde está y qué identificadores de informe tiene.
#[derive(Clone, Copy, Default)]
struct Objeto {
    donde: u16,
    largo: u16,
    primero: u16,
    informes: u16,
}

impl Objeto {
    /// El índice del informe `id` dentro del objeto.
    fn indice(&self, id: u8) -> Option<usize> {
        let id = u16::from(id);
        (self.informes > 0 && id >= self.primero && id - self.primero < self.informes).then(|| usize::from(id - self.primero))
    }
}

#[derive(Clone, Copy, Default)]
struct Objetos {
    mensajes: Objeto,
    ordenes: Objeto,
    energia: Objeto,
    t9: Objeto,
    t15: Objeto,
    t19: Objeto,
    cuenta: Objeto,
    t100: Objeto,
    /// Identificadores de informe en total.
    informes: u16,
}

#[derive(Clone, Copy, Default)]
struct Dedo {
    x: i32,
    y: i32,
    presion: u16,
    ancho: i32,
}

struct Mxt {
    aparato: Box<dyn AparatoI2c>,
    ruta: String,
    es_panel: bool,
    familia: u8,
    variante: u8,
    version: u8,
    objetos: Objetos,
    largo_mensaje: usize,
    medida: Medida,
    contactos: u8,
    /// En T100: dónde vienen la presión y el área dentro del mensaje.
    aux_presion: usize,
    aux_area: usize,
    energia: [u8; 2],
    dedos: [Option<Dedo>; DEDOS],
    habia: bool,
    boton: bool,
    teclas: u32,
}

/// El CRC de 24 bits con que el chip firma su tabla.
fn crc24(datos: &[u8]) -> u32 {
    let mut crc = 0u32;
    for par in datos.chunks(2) {
        let palabra = u32::from(par[0]) | u32::from(par.get(1).copied().unwrap_or(0)) << 8;
        crc = (crc << 1) ^ palabra;
        if crc & 0x0100_0000 != 0 {
            crc ^= 0x0080_001b;
        }
    }
    crc & 0x00ff_ffff
}

impl Mxt {
    fn leer_en(&self, donde: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        let r = donde.to_le_bytes();
        // Dormido puede no contestar al primer intento: se insiste una vez.
        if self.aparato.pedir(&r, destino, PLAZO_MS).is_ok() {
            return Ok(());
        }
        espera::pausa_ms(25);
        self.aparato.pedir(&r, destino, PLAZO_MS).map_err(|f| f.en(&format!("el registro {:#06x} del maXTouch", donde)))
    }

    fn escribir_en(&self, donde: u16, datos: &[u8]) -> Result<(), Fallo> {
        let mut t = Vec::from(donde.to_le_bytes());
        t.extend_from_slice(datos);
        if self.aparato.escribir(&t, PLAZO_MS).is_ok() {
            return Ok(());
        }
        espera::pausa_ms(25);
        self.aparato.escribir(&t, PLAZO_MS)
    }

    fn leer_tabla(&mut self) -> Result<(), Fallo> {
        let mut id = [0u8; 7];
        self.leer_en(0, &mut id)?;
        (self.familia, self.variante, self.version) = (id[0], id[1], id[2]);
        let n = usize::from(id[6]);
        let mut bloque = vec![0u8; 7 + n * 6 + 3];
        bloque[..7].copy_from_slice(&id);
        self.leer_en(TABLA, &mut bloque[7..])?;
        let fin = 7 + n * 6;
        let dicho = u32::from(bloque[fin]) | u32::from(bloque[fin + 1]) << 8 | u32::from(bloque[fin + 2]) << 16;
        if n == 0 || dicho == 0 || dicho != crc24(&bloque[..fin]) {
            return Err(Fallo::protocolo(format!("la tabla de objetos del maXTouch no cuadra ({} objetos)", n)));
        }
        let mut objetos = Objetos::default();
        let mut siguiente = 1u16;
        for o in bloque[7..fin].chunks_exact(6) {
            let instancias = u16::from(o[4]).saturating_add(1);
            let informes = u16::from(o[5]).saturating_mul(instancias);
            let objeto = Objeto {
                donde: u16::from_le_bytes([o[1], o[2]]),
                largo: u16::from(o[3]) + 1,
                primero: siguiente,
                informes,
            };
            siguiente = siguiente.saturating_add(informes);
            match o[0] {
                T5_MENSAJES => objetos.mensajes = objeto,
                T6_ORDENES => objetos.ordenes = objeto,
                T7_ENERGIA => objetos.energia = objeto,
                T9_DEDOS => objetos.t9 = Objeto { informes: u16::from(o[5]), ..objeto },
                T15_TECLAS => objetos.t15 = objeto,
                T19_GPIO => objetos.t19 = objeto,
                T44_CUENTA => objetos.cuenta = objeto,
                T100_DEDOS => objetos.t100 = objeto,
                _ => {}
            }
        }
        objetos.informes = siguiente;
        // El último byte del mensaje es su suma, que no se pide (salvo en los
        // firmwares antiguos de la familia 0x80).
        let largo = if self.familia == 0x80 && self.version < 0x20 {
            objetos.mensajes.largo
        } else {
            objetos.mensajes.largo.saturating_sub(1)
        };
        if objetos.mensajes.donde == 0 || largo < 7 {
            return Err(Fallo::protocolo(String::from("el maXTouch no declara su cola de mensajes")));
        }
        if objetos.cuenta.donde != 0 && objetos.cuenta.donde.checked_add(1) != Some(objetos.mensajes.donde) {
            return Err(Fallo::protocolo(String::from("el maXTouch declara la cuenta lejos de sus mensajes")));
        }
        self.largo_mensaje = usize::from(largo);
        self.objetos = objetos;
        Ok(())
    }

    fn leer_medida(&mut self) -> Result<(), Fallo> {
        let par = |m: &Mxt, donde: u16| -> Result<i32, Fallo> {
            let mut r = [0u8; 2];
            m.leer_en(donde, &mut r)?;
            Ok(i32::from(u16::from_le_bytes(r)))
        };
        let uno = |m: &Mxt, donde: u16| -> Result<u8, Fallo> {
            let mut r = [0u8; 1];
            m.leer_en(donde, &mut r)?;
            Ok(r[0])
        };
        let (mut x, mut y, cambiados);
        if self.objetos.t100.informes > 2 {
            let base = self.objetos.t100.donde;
            x = par(self, base.saturating_add(13))?;
            y = par(self, base.saturating_add(24))?;
            cambiados = uno(self, base.saturating_add(1))? & 0x20 != 0;
            // Qué bytes de más trae cada mensaje: dirección, presión y área.
            let aux = uno(self, base.saturating_add(3))?;
            let mut sitio = 6;
            if aux & 0x01 != 0 {
                sitio += 1;
            }
            if aux & 0x02 != 0 {
                self.aux_presion = sitio;
                sitio += 1;
            }
            if aux & 0x04 != 0 {
                self.aux_area = sitio;
            }
            self.contactos = self.objetos.t100.informes.saturating_sub(2).min(DEDOS as u16) as u8;
        } else if self.objetos.t9.informes > 0 {
            let base = self.objetos.t9.donde;
            x = par(self, base.saturating_add(18))?;
            y = par(self, base.saturating_add(20))?;
            cambiados = uno(self, base.saturating_add(9))? & 0x01 != 0;
            if x == 0 {
                x = 1023;
            }
            if y == 0 {
                y = 1023;
            }
            self.contactos = self.objetos.t9.informes.min(DEDOS as u16) as u8;
        } else {
            return Err(Fallo::protocolo(String::from("el maXTouch no declara ningún objeto táctil")));
        }
        if cambiados {
            core::mem::swap(&mut x, &mut y);
        }
        self.medida = Medida { x_max: x, y_max: y, x_res: 0, y_res: 0 };
        Ok(())
    }

    fn mensaje(&mut self, m: &[u8], salida: &mut Salida) {
        let id = m[0];
        if let Some(i) = self.objetos.t100.indice(id) {
            // Los dos primeros informes son del conjunto, no de un dedo.
            let Some(sitio) = i.checked_sub(2).and_then(|i| self.dedos.get_mut(i)) else { return };
            let tipo = (m[1] >> 4) & 0x07;
            // Dedo, lápiz pasivo y guante; no el que flota ni el toque grande.
            *sitio = (m[1] & 0x80 != 0 && matches!(tipo, 1 | 2 | 5)).then(|| Dedo {
                x: i32::from(u16::from_le_bytes([m[2], m[3]])),
                y: i32::from(u16::from_le_bytes([m[4], m[5]])),
                presion: m.get(self.aux_presion).filter(|_| self.aux_presion > 0).map_or(0, |&p| u16::from(p) * 257),
                ancho: m.get(self.aux_area).filter(|_| self.aux_area > 0).map_or(0, |&a| i32::from(a)),
            });
        } else if let Some(i) = self.objetos.t9.indice(id) {
            let Some(sitio) = self.dedos.get_mut(i) else { return };
            let mut x = i32::from(m[2]) << 4 | i32::from(m[4] >> 4);
            let mut y = i32::from(m[3]) << 4 | i32::from(m[4] & 0x0f);
            if self.medida.x_max < 1024 {
                x >>= 2;
            }
            if self.medida.y_max < 1024 {
                y >>= 2;
            }
            let toca = m[1] & 0x80 != 0;
            *sitio = toca.then(|| Dedo { x, y, presion: u16::from(m[6]) * 257, ancho: i32::from(m[5]) });
        } else if self.objetos.t19.indice(id).is_some() {
            // El clic del panel es la cuarta línea, activa en bajo.
            let apretado = m[1] & 0x08 == 0;
            if self.es_panel && apretado != self.boton {
                self.boton = apretado;
                salida.push((1, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: apretado }));
            }
        } else if self.objetos.t15.indice(id).is_some() {
            let ahora = u32::from_le_bytes([m[2], m[3], m[4], m[5]]);
            for i in 0..32u16 {
                if (self.teclas ^ ahora) & 1 << i != 0 {
                    let codigo = boton::GENERICO.saturating_add(i);
                    salida.push((1, Suceso::Boton { codigo, presionado: ahora & 1 << i != 0 }));
                }
            }
            self.teclas = ahora;
        }
    }

    /// Lee los mensajes pendientes; devuelve cuántos trataron algo.
    fn vaciar(&mut self, salida: &mut Salida) -> Result<usize, Fallo> {
        let largo = self.largo_mensaje;
        let tope = usize::from(self.objetos.informes).clamp(1, 64);
        let mut tratados = 0;
        if self.objetos.cuenta.donde != 0 {
            let mut primero = vec![0u8; largo + 1];
            self.leer_en(self.objetos.cuenta.donde, &mut primero)?;
            let n = usize::from(primero[0]).min(tope);
            if n == 0 {
                return Ok(0);
            }
            self.mensaje(&primero[1..], salida);
            tratados = n;
            if n > 1 {
                let mut resto = vec![0u8; largo * (n - 1)];
                self.leer_en(self.objetos.mensajes.donde, &mut resto)?;
                for m in resto.chunks_exact(largo) {
                    if m[0] != SIN_MENSAJE {
                        self.mensaje(m, salida);
                    }
                }
            }
        } else {
            let mut m = vec![0u8; largo];
            while tratados < tope {
                self.leer_en(self.objetos.mensajes.donde, &mut m)?;
                if m[0] == SIN_MENSAJE {
                    break;
                }
                self.mensaje(&m, salida);
                tratados += 1;
            }
        }
        Ok(tratados)
    }
}

impl Tactil for Mxt {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::I2c
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let ficha = Ficha {
            id: 1,
            clase: if self.es_panel { clase::PANEL } else { clase::PANTALLA },
            nombre: if self.es_panel { "panel Atmel maXTouch" } else { "pantalla táctil Atmel maXTouch" },
            fabricante: 0x03eb,
            producto: u16::from(self.familia) << 8 | u16::from(self.variante),
            version: u16::from(self.version),
            medida: self.medida,
            contactos: self.contactos,
            clickpad: self.es_panel && self.objetos.t19.informes > 0,
            presion: true,
            tamano: true,
            botones: if self.es_panel { &[boton::IZQUIERDO] } else { &[] },
        };
        vec![tactil::aparato(&ficha, self.conexion(), &self.ruta)]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos = [None; DEDOS];
        (self.habia, self.boton, self.teclas) = (false, false, 0);
        self.leer_tabla()?;
        self.leer_medida()?;
        if self.objetos.energia.donde != 0 {
            let mut e = [0u8; 2];
            self.leer_en(self.objetos.energia.donde, &mut e)?;
            // Ceros son el reposo profundo: se ponen los ciclos de siempre.
            self.energia = if e[0] == 0 || e[1] == 0 { [20, 100] } else { e };
            self.escribir_en(self.objetos.energia.donde, &self.energia)?;
        }
        // Lo atrasado se descarta.
        self.vaciar(&mut Salida::new())?;
        self.dedos = [None; DEDOS];
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.vaciar(salida)? == 0 {
            return Ok(());
        }
        let lista: Vec<_> = self
            .dedos
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.map(|d| contacto(i as u32, d.x, d.y, d.presion, d.ancho)))
            .collect();
        if !lista.is_empty() || self.habia {
            self.habia = !lista.is_empty();
            salida.push((1, Suceso::Contactos { dedos: lista, reloj_us: None }));
        }
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        if self.objetos.energia.donde == 0 {
            return Err(Fallo::no_soportado("el reposo en un maXTouch sin objeto de energía"));
        }
        self.escribir_en(self.objetos.energia.donde, &[0, 0])
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if self.objetos.energia.donde == 0 || self.escribir_en(self.objetos.energia.donde, &self.energia).is_err() {
            return self.iniciar(diario);
        }
        self.dedos = [None; DEDOS];
        // Se recalibra: la superficie pudo cambiar mientras dormía.
        match self.objetos.ordenes.donde {
            0 => Ok(()),
            t6 => self.escribir_en(t6.saturating_add(2), &[1]),
        }
    }

    fn describir(&self) -> String {
        format!(
            "maXTouch familia {}, variante {}, firmware {}.{}, {}x{}, {} contactos",
            self.familia,
            self.variante,
            self.version >> 4,
            self.version & 0x0f,
            self.medida.x_max,
            self.medida.y_max,
            self.contactos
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
    let chip = Mxt {
        aparato,
        ruta,
        es_panel: dato == 1,
        familia: 0,
        variante: 0,
        version: 0,
        objetos: Objetos::default(),
        largo_mensaje: 0,
        medida: Medida::default(),
        contactos: 0,
        aux_presion: 0,
        aux_area: 0,
        energia: [20, 100],
        dedos: [None; DEDOS],
        habia: false,
        boton: false,
        teclas: 0,
    };
    Montado::arrancar(chip, avisos, diario)
}
