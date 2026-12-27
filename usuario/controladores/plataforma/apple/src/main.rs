//! El SMC de las Mac con Intel (`APP0001`): un diccionario de claves de cuatro
//! letras que se lee y se escribe por dos puertos. Temperaturas, ventiladores y
//! luz del teclado. Para mandar en un ventilador solo se sube su **mínimo**, que
//! nunca baja del que tenía: si el módulo cae, a lo sumo gira de más.
//! Las Mac con chip T2 usan otra interfaz (en memoria). Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, Mando, Orden, Plataforma, Respuesta, Ventilador,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla, espera};
use marcas::{Equipo, Partes, fuera, no_admite, niveles, temperatura_c};

controlador::modulo! {
    nombre: "ctl-plataforma-apple",
    familia: Plataforma,
    reglas: &[Regla::acpi("APP0001")],
    firmware: &[],
    iniciar: iniciar,
}

const DATOS: u16 = 0;
const ORDEN: u16 = 4;
// Estado.
const HAY_DATOS: u8 = 1 << 0;
const ENTRADA_CERRADA: u8 = 1 << 1;
const OCUPADO: u8 = 1 << 2;
// Órdenes.
const LEER: u8 = 0x10;
const ESCRIBIR: u8 = 0x11;
const CLAVE_POR_NUMERO: u8 = 0x12;
const TIPO_DE_CLAVE: u8 = 0x13;

const SENSORES: usize = 64;

struct Smc {
    puertos: Box<dyn PuertosEs>,
}

impl Smc {
    fn esperar(&self, valor: u8, mascara: u8) -> Result<(), Fallo> {
        let mut pausa = 8;
        for i in 0..24 {
            if self.puertos.leer8(ORDEN)? & mascara == valor {
                return Ok(());
            }
            espera::pausa_us(pausa);
            if i > 9 {
                pausa *= 2;
            }
        }
        Err(Fallo::plazo("el SMC no está listo"))
    }

    fn mandar_orden(&self, orden: u8) -> Result<(), Fallo> {
        self.esperar(0, ENTRADA_CERRADA)?;
        self.puertos.escribir8(ORDEN, orden)
    }

    fn mandar(&self, byte: u8) -> Result<(), Fallo> {
        self.esperar(0, ENTRADA_CERRADA)?;
        // Aparte: el bit de ocupado hay que verlo después de que se abra.
        self.esperar(OCUPADO, OCUPADO)?;
        self.puertos.escribir8(DATOS, byte)
    }

    /// Deja al SMC sin una orden a medias.
    fn sanear(&self) -> Result<(), Fallo> {
        if self.esperar(0, OCUPADO).is_ok() {
            return Ok(());
        }
        self.mandar_orden(LEER)?;
        self.esperar(0, OCUPADO)
    }

    fn empezar(&self, orden: u8, clave: [u8; 4], largo: usize) -> Result<(), Fallo> {
        self.sanear()?;
        self.mandar_orden(orden)?;
        for b in clave {
            self.mandar(b)?;
        }
        self.mandar(largo.min(32) as u8)
    }

    fn pedir(&self, orden: u8, clave: [u8; 4], destino: &mut [u8]) -> Result<(), Fallo> {
        self.empezar(orden, clave, destino.len())?;
        for b in destino.iter_mut() {
            self.esperar(HAY_DATOS | OCUPADO, HAY_DATOS | OCUPADO)?;
            *b = self.puertos.leer8(DATOS)?;
        }
        // Lo que sobre se descarta.
        for _ in 0..16 {
            espera::pausa_us(8);
            if self.puertos.leer8(ORDEN)? & HAY_DATOS == 0 {
                break;
            }
            self.puertos.leer8(DATOS)?;
        }
        self.esperar(0, OCUPADO)
    }

    fn leer<const N: usize>(&self, clave: [u8; 4]) -> Result<[u8; N], Fallo> {
        let mut b = [0; N];
        self.pedir(LEER, clave, &mut b)?;
        Ok(b)
    }

    fn escribir(&self, clave: [u8; 4], datos: &[u8]) -> Result<(), Fallo> {
        self.empezar(ESCRIBIR, clave, datos.len())?;
        for &b in datos {
            self.mandar(b)?;
        }
        self.esperar(0, OCUPADO)
    }

    /// Un giro, en el formato `fpe2`: 14 bits enteros y 2 de fracción.
    fn giro(&self, ventilador: u8, cual: &[u8; 2]) -> Result<u32, Fallo> {
        let b: [u8; 2] = self.leer([b'F', b'0' + ventilador.min(9), cual[0], cual[1]])?;
        Ok(u32::from(u16::from_be_bytes(b) >> 2))
    }

    fn fijar_minimo(&self, ventilador: u8, rpm: u32) -> Result<(), Fallo> {
        let v = (rpm.min(0x3fff) as u16) << 2;
        self.escribir([b'F', b'0' + ventilador.min(9), b'M', b'n'], &v.to_be_bytes())
    }

    /// Las claves de temperatura: las que empiezan por `T` y son `sp78`.
    fn temperaturas(&self) -> Result<Vec<[u8; 4]>, Fallo> {
        let total = u32::from_be_bytes(self.leer(*b"#KEY")?);
        let mut v = Vec::new();
        for i in 0..total.min(1024) {
            let mut clave = [0u8; 4];
            self.pedir(CLAVE_POR_NUMERO, i.to_be_bytes(), &mut clave)?;
            if clave[0] != b'T' {
                continue;
            }
            let mut tipo = [0u8; 6];
            self.pedir(TIPO_DE_CLAVE, clave, &mut tipo)?;
            if tipo[0] == 2 && tipo.get(1..5) == Some(b"sp78") {
                v.push(clave);
                if v.len() == SENSORES {
                    break;
                }
            }
        }
        Ok(v)
    }
}

#[derive(Clone, Copy)]
enum Clave {
    Temperatura([u8; 4]),
    /// Número, mínimo que tenía y máximo.
    Ventilador(u8, u32, u32),
    LuzTeclado,
}

struct Apple {
    smc: Smc,
    partes: Partes<Clave>,
    /// Los mínimos subidos: ventilador, el que tenía y el puesto.
    subidos: Vec<(u8, u32, u32)>,
    /// La luz del teclado solo se escribe.
    luz: Option<u8>,
}

impl Apple {
    fn mandar_ventilador(&mut self, n: u8, original: u32, maximo: u32, mando: &Mando) -> Result<(), Fallo> {
        let rpm = match mando {
            Mando::Firmware => original,
            Mando::Fijo(p) => original + maximo.saturating_sub(original) * u32::from((*p).min(100)) / 100,
        };
        self.smc.fijar_minimo(n, rpm)?;
        self.subidos.retain(|s| s.0 != n);
        if rpm != original {
            self.subidos.push((n, original, rpm));
        }
        Ok(())
    }
}

impl Equipo for Apple {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "SMC de Apple\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Temperatura(c) => {
                // `sp78`: grados en punto fijo con signo, en 1/256.
                let v = i64::from(i16::from_be_bytes(self.smc.leer(c)?));
                temperatura_c(v / 256)
            }
            Clave::Ventilador(n, original, maximo) => {
                let rpm = self.smc.giro(n, b"Ac")?;
                let puesto = self.subidos.iter().find(|s| s.0 == n).map(|s| s.2);
                let porciento = puesto.map(|p| {
                    (p.saturating_sub(original) * 100).checked_div(maximo.saturating_sub(original)).unwrap_or(0).min(100) as u8
                });
                Lectura::Ventilador(Ventilador {
                    rpm: Some(rpm),
                    porciento,
                    encendido: rpm != 0,
                    manual: puesto.is_some(),
                    niveles: Vec::new(),
                })
            }
            Clave::LuzTeclado => match self.luz {
                Some(v) => niveles(u32::from(v), 255),
                None => return Err(Fallo::no_soportado("la luz del teclado no se puede leer antes de fijarla")),
            },
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Ventilador(n, original, maximo), Orden::Ventilador(m)) => self.mandar_ventilador(n, original, maximo, m)?,
            (Clave::LuzTeclado, Orden::Brillo(v)) => {
                let v = u8::try_from(*v).map_err(|_| fuera("brillo del teclado"))?;
                self.smc.escribir(*b"LKSB", &[v, 0])?;
                self.luz = Some(v);
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for &(n, original, _) in &self.subidos {
            if let Err(f) = self.smc.fijar_minimo(n, original) {
                diario.avisar(format!("ventilador {}: {}", n + 1, f));
            }
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        for &(n, _, puesto) in &self.subidos {
            if let Err(f) = self.smc.fijar_minimo(n, puesto) {
                diario.avisar(format!("ventilador {}: {}", n + 1, f));
            }
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let puertos = aparato.acpi()?.puertos(0)?;
    if puertos.largo() <= ORDEN {
        return Err(Fallo::no_soportado("los puertos del SMC no llegan al de órdenes"));
    }
    let mut a = Apple { smc: Smc { puertos }, partes: Partes::default(), subidos: vec![], luz: None };
    let [ventiladores] = a.smc.leer(*b"FNum")?;
    for n in 0..ventiladores.min(10) {
        match a.smc.giro(n, b"Mn").and_then(|min| Ok((min, a.smc.giro(n, b"Mx")?))) {
            Ok((min, max)) if max > min => {
                a.partes.agregar(Clase::Ventilador, format!("ventilador {}", n + 1), Clave::Ventilador(n, min, max));
            }
            Ok((min, max)) => diario.anotar(format!("ventilador {}: mínimo {} y máximo {}", n + 1, min, max)),
            Err(f) => diario.avisar(format!("ventilador {}: {}", n + 1, f)),
        }
    }
    match a.smc.temperaturas() {
        Ok(claves) => {
            for c in claves {
                let nombre = String::from_utf8_lossy(&c).into_owned();
                a.partes.agregar(Clase::Sensor, nombre, Clave::Temperatura(c));
            }
        }
        Err(f) => diario.avisar(format!("temperaturas: {}", f)),
    }
    // Las que tienen luz de teclado dejan preguntar el tipo de su clave.
    let mut tipo = [0u8; 6];
    if a.smc.pedir(TIPO_DE_CLAVE, *b"LKSB", &mut tipo).is_ok() && tipo[0] == 2 {
        a.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
    }
    marcas::controlador(a, diario)
}
