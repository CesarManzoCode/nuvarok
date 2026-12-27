//! Portátiles MSI por su controlador embebido: modo de energía, límite de carga,
//! cámara, intercambio de la tecla Windows, ventiladores a tope, luz del
//! teclado, temperaturas y giros. Dónde está cada cosa depende de la versión del
//! firmware del controlador: uno que no esté en la tabla no se escribe (I-116).

#![no_std]
#![no_main]

extern crate alloc;

mod tabla;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::concesion::Embebido;
use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, LimiteCarga, Orden, Perfil, Plataforma, Respuesta};
use controlador::{Contexto, Fallo, Regla};
use marcas::{Equipo, Partes, codigo_de, fuera, giro, niveles, no_admite, perfiles, temperatura_c};

controlador::modulo! {
    nombre: "ctl-plataforma-msi-ec",
    familia: Plataforma,
    reglas: &[Regla::otro("equipo", "Micro-Star*"), Regla::otro("equipo", "MICRO-STAR*")],
    firmware: &[],
    iniciar: iniciar,
}

#[derive(Clone, Copy)]
pub enum Modo {
    Eco,
    Comfort,
    Sport,
    Turbo,
}

pub struct Modelo {
    /// Versiones de firmware sin su última cifra.
    pub firmware: &'static [&'static str],
    /// Bit 7 y el porcentaje en que deja de cargar.
    pub carga: Option<u8>,
    /// Registro y bit: puesto, encendida.
    pub camara: Option<(u8, u8)>,
    /// Registro y bit: puesto, la tecla Windows a la izquierda.
    pub tecla_windows: Option<(u8, u8)>,
    pub al_reves: bool,
    pub ventilador_a_tope: Option<(u8, u8)>,
    pub modo: Option<u8>,
    pub modos: &'static [(Modo, u8)],
    /// Procesador y gráfica.
    pub temperaturas: [Option<u8>; 2],
    /// Dos bytes, mayor primero: 480000 entre ellos son las vueltas por minuto.
    pub giros: [Option<u8>; 2],
    /// Registro, valor base y nivel máximo.
    pub luz: Option<(u8, u8, u8)>,
}

const VERSION: u8 = 0xa0;
const LARGO_VERSION: u8 = 12;
const COMPARADOS: usize = 10;
const DE_QUIEN: [&str; 2] = ["procesador", "gráfica"];

#[derive(Clone, Copy)]
enum Clave {
    Perfil,
    Limite,
    Camara,
    TeclaWindows,
    ATope,
    Luz,
    Temperatura(u8),
    Giro(u8),
}

struct Msi {
    ec: Box<dyn Embebido>,
    modelo: &'static Modelo,
    version: String,
    partes: Partes<Clave>,
}

/// Perfil y código de cada modo del modelo.
fn tabla_de(modelo: &Modelo) -> Vec<(Perfil, u32)> {
    modelo
        .modos
        .iter()
        .map(|(m, codigo)| {
            let perfil = match m {
                Modo::Eco => Perfil::BajoConsumo,
                Modo::Comfort => Perfil::Equilibrado,
                Modo::Sport => Perfil::EquilibradoRendimiento,
                Modo::Turbo => Perfil::Rendimiento,
            };
            (perfil, u32::from(*codigo))
        })
        .collect()
}

impl Msi {
    fn bit(&self, donde: Option<(u8, u8)>) -> Result<bool, Fallo> {
        let (r, b) = donde.ok_or_else(|| fuera("parte"))?;
        Ok(self.ec.leer(r)? & (1 << b) != 0)
    }

    fn poner_bit(&self, donde: Option<(u8, u8)>, si: bool) -> Result<(), Fallo> {
        let (r, b) = donde.ok_or_else(|| fuera("parte"))?;
        self.ec.cambiar(r, 1 << b, if si { 1 << b } else { 0 })
    }

    fn leer_giro(&self, i: u8) -> Result<u64, Fallo> {
        let r = self.modelo.giros.get(usize::from(i)).copied().flatten().ok_or_else(|| fuera("ventilador"))?;
        let v = u64::from(u16::from_be_bytes([self.ec.leer(r)?, self.ec.leer(r.wrapping_add(1))?]));
        Ok(480_000u64.checked_div(v).unwrap_or(0))
    }
}

impl Equipo for Msi {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("MSI con el firmware {} en su controlador embebido\n", self.version)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Perfil => {
                let r = self.modelo.modo.ok_or_else(|| fuera("perfil"))?;
                perfiles(&tabla_de(self.modelo), u32::from(self.ec.leer(r)?))
            }
            Clave::Limite => {
                let r = self.modelo.carga.ok_or_else(|| fuera("límite"))?;
                let v = self.ec.leer(r)? & 0x7f;
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin: (10..=100).contains(&v).then_some(v), finales: Vec::new() })
            }
            Clave::Camara => Lectura::Interruptor(self.bit(self.modelo.camara)?),
            Clave::TeclaWindows => Lectura::Interruptor(self.bit(self.modelo.tecla_windows)? != self.modelo.al_reves),
            Clave::ATope => Lectura::Interruptor(self.bit(self.modelo.ventilador_a_tope)?),
            Clave::Luz => {
                let (r, _, maximo) = self.modelo.luz.ok_or_else(|| fuera("luz"))?;
                niveles(u32::from(self.ec.leer(r)? & 3), u32::from(maximo))
            }
            Clave::Temperatura(i) => {
                let r = self.modelo.temperaturas.get(usize::from(i)).copied().flatten().ok_or_else(|| fuera("sensor"))?;
                temperatura_c(i64::from(self.ec.leer(r)?))
            }
            Clave::Giro(i) => giro(self.leer_giro(i)?),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Perfil, Orden::Perfil(p)) => {
                let r = self.modelo.modo.ok_or_else(|| fuera("perfil"))?;
                let codigo = codigo_de(&tabla_de(self.modelo), *p)?;
                self.ec.escribir(r, codigo as u8)?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(fin) }) if (10..=100).contains(fin) => {
                let r = self.modelo.carga.ok_or_else(|| fuera("límite"))?;
                self.ec.escribir(r, fin | 0x80)?;
            }
            (Clave::Camara, Orden::Interruptor(si)) => self.poner_bit(self.modelo.camara, *si)?,
            (Clave::TeclaWindows, Orden::Interruptor(si)) => {
                self.poner_bit(self.modelo.tecla_windows, *si != self.modelo.al_reves)?;
            }
            (Clave::ATope, Orden::Interruptor(si)) => self.poner_bit(self.modelo.ventilador_a_tope, *si)?,
            (Clave::Luz, Orden::Brillo(n)) => {
                let (r, base, maximo) = self.modelo.luz.ok_or_else(|| fuera("luz"))?;
                if *n > u32::from(maximo) {
                    return Err(fuera("nivel"));
                }
                self.ec.escribir(r, base | *n as u8)?;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, diario, .. } = contexto;
    let concedido = marcas::del_equipo(aparato)?;
    let fabricante = marcas::equipo_smbios(concedido.concesion.as_ref())?.fabricante;
    if !fabricante.starts_with("Micro-Star") && !fabricante.starts_with("MICRO-STAR") {
        return Err(Fallo::no_soportado(&format!("un equipo de «{}»", fabricante)));
    }
    let ec = concedido.concesion.embebido()?;
    let mut bytes = Vec::new();
    for i in 0..LARGO_VERSION {
        bytes.push(ec.leer(VERSION + i)?);
    }
    let version = String::from(String::from_utf8_lossy(&bytes).trim_end_matches('\0'));
    let principio = bytes.get(..COMPARADOS).unwrap_or(&[]);
    let modelo = tabla::MODELOS
        .iter()
        .find(|m| m.firmware.iter().any(|f| f.as_bytes() == principio))
        .ok_or_else(|| Fallo::no_soportado(&format!("el firmware «{}» del controlador embebido", version)))?;
    let mut t = Msi { ec, modelo, version, partes: Partes::default() };
    let p = &mut t.partes;
    if modelo.modo.is_some() {
        p.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
    }
    if modelo.carga.is_some() {
        p.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
    }
    for (hay, nombre, clave) in [
        (modelo.camara.is_some(), "cámara", Clave::Camara),
        (modelo.tecla_windows.is_some(), "tecla Windows a la izquierda", Clave::TeclaWindows),
        (modelo.ventilador_a_tope.is_some(), "ventiladores a tope", Clave::ATope),
    ] {
        if hay {
            p.agregar(Clase::Interruptor, nombre, clave);
        }
    }
    if modelo.luz.is_some() {
        p.agregar(Clase::LuzTeclado, "luz del teclado", Clave::Luz);
    }
    for (i, de) in DE_QUIEN.iter().enumerate() {
        if modelo.temperaturas.get(i).copied().flatten().is_some() {
            p.agregar(Clase::Sensor, format!("temperatura de {}", de), Clave::Temperatura(i as u8));
        }
        if modelo.giros.get(i).copied().flatten().is_some() {
            p.agregar(Clase::Sensor, format!("ventilador de {}", de), Clave::Giro(i as u8));
        }
    }
    marcas::controlador(t, diario)
}
