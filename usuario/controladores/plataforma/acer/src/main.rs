//! Las Acer por WMI: teclas por sucesos; en Predator y Nitro, perfiles,
//! ventiladores y temperaturas por el bloque «de juego»; y el límite de carga
//! por el bloque de la batería; en las anteriores, las radios (`antiguo`). El
//! mando de ventiladores, el sobrevoltaje y las luces no se ofrecen. I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod antiguo;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, bytes, codigo_de, fuera, giro, le16, no_admite, perfiles, suceso, temperatura_c};
use wmi::Wmi;

const JUEGO: &str = "7A4DDFE7-5B5D-40B4-8595-4408E0CC7F56";
const SUCESOS: &str = "676AA15E-6A47-4D9F-A2CC-1E6D18D14026";
const BATERIA: &str = "79772EC5-04B1-4BFD-843C-61E7F77B6CC9";

controlador::modulo! {
    nombre: "ctl-plataforma-acer",
    familia: Plataforma,
    reglas: &[
        Regla::otro("wmi", JUEGO),
        Regla::otro("wmi", SUCESOS),
        Regla::otro("wmi", BATERIA),
        // Con la concesión, la identidad del aparato es solo esta.
        Regla::otro("acpi-concedido", JUEGO),
        Regla::otro("acpi-concedido", SUCESOS),
        Regla::otro("acpi-concedido", BATERIA),
        Regla::otro("acpi-concedido", antiguo::AMW0),
        Regla::otro("acpi-concedido", antiguo::WMID),
        Regla::otro("acpi-concedido", antiguo::WMID_3),
    ],
    firmware: &[],
    iniciar: iniciar,
}

// Métodos del bloque de juego.
const INFORMACION: u32 = 5;
const FIJAR_AJUSTE: u32 = 22;
const LEER_AJUSTE: u32 = 23;
const SENSORES_QUE_HAY: u64 = 0;
const LEER_SENSOR: u64 = 1;
const PERFILES_QUE_HAY: u8 = 0x0a;
const PERFIL_ACTUAL: u8 = 0x0b;
// Métodos del bloque de la batería.
const LEER_CARGA: u32 = 20;
const FIJAR_CARGA: u32 = 21;
/// El tope del «modo de salud».
const SALUD: u8 = 80;

const DE_PERFIL: [(Perfil, u32); 5] = [
    (Perfil::Silencioso, 0),
    (Perfil::Equilibrado, 1),
    (Perfil::EquilibradoRendimiento, 4),
    (Perfil::Rendimiento, 5),
    (Perfil::BajoConsumo, 6),
];

/// Los sensores: número, si es un giro, y nombre.
const SENSORES: [(u8, bool, &str); 5] = [
    (0x01, false, "temperatura del procesador"),
    (0x02, true, "ventilador del procesador"),
    (0x03, false, "temperatura externa"),
    (0x06, true, "ventilador de la gráfica"),
    (0x0a, false, "temperatura de la gráfica"),
];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Perfil,
    Sensor(u8, bool),
    Limite,
    Radio(u8),
}

struct Acer {
    wmi: Wmi,
    partes: Partes<Clave>,
    tabla: Vec<(Perfil, u32)>,
    radios: Option<antiguo::Radios>,
}

impl Acer {
    /// Una llamada al bloque de juego: entra un entero de 64 bits y el primer
    /// byte de la respuesta es el resultado (0, bien).
    fn juego(&self, metodo: u32, entrada: u64) -> Result<u64, Fallo> {
        let v = marcas::entero(&self.wmi.llamar(JUEGO, 0, metodo, &entrada.to_le_bytes())?)?;
        if v & 0xff != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el método {} contestó {:#x}", metodo, v & 0xff)));
        }
        Ok(v)
    }

    fn ajuste(&self, cual: u8) -> Result<u8, Fallo> {
        Ok((self.juego(LEER_AJUSTE, u64::from(cual))? >> 8) as u8)
    }

    fn en_salud(&self) -> Result<bool, Fallo> {
        // Batería 1, consulta 1.
        let r = bytes(self.wmi.llamar(BATERIA, 0, LEER_CARGA, &[1, 1, 0, 0])?)?;
        match (r.first(), r.get(3)) {
            (Some(hay), Some(estado)) if hay & 1 != 0 => Ok(*estado != 0),
            _ => Err(Fallo::no_soportado("la batería no tiene modo de salud")),
        }
    }

    fn fijar_salud(&self, si: bool) -> Result<(), Fallo> {
        let r = bytes(self.wmi.llamar(BATERIA, 0, FIJAR_CARGA, &[1, 1, u8::from(si), 0, 0, 0, 0, 0])?)?;
        match le16(&r, 0) {
            Some(0) => Ok(()),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("la batería contestó {:?}", otro))),
        }
    }

    fn suceso_de(&self, datos: &[u8]) -> Option<Suceso> {
        let (&funcion, &tecla) = (datos.first()?, datos.get(1)?);
        let que = match (funcion, tecla) {
            (1, 0x01 | 0x03 | 0x04 | 0x86) => Tecla::ModoAvion,
            (1, 0x82 | 0x85) => Tecla::PanelTactil,
            (1, 0x64) => Tecla::CambiarPantalla,
            (1, 0x12 | 0x21..=0x24 | 0x27 | 0x29 | 0x87) => Tecla::Otra(u32::from(tecla)),
            // La tecla de modo o turbo.
            (7, 0x04 | 0x05) => Tecla::Perfil,
            _ => return None,
        };
        Some(suceso(self.partes.primera(Clase::Teclas)?, Novedad::Tecla(que)))
    }
}

impl Equipo for Acer {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Acer por WMI\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Radio(i) => {
                let radios = self.radios.as_ref().ok_or_else(|| fuera("radio"))?;
                Lectura::Interruptor(radios.leer(&self.wmi, i)?)
            }
            Clave::Perfil => perfiles(&self.tabla, u32::from(self.ajuste(PERFIL_ACTUAL)?)),
            Clave::Sensor(id, es_giro) => {
                let v = (self.juego(INFORMACION, LEER_SENSOR | (u64::from(id) << 8))? >> 8) & 0xffff;
                if es_giro { giro(v) } else { temperatura_c(v as i64) }
            }
            Clave::Limite => {
                let fin = Some(if self.en_salud()? { SALUD } else { 100 });
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: alloc::vec![SALUD, 100] })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Radio(i), Orden::Interruptor(si)) => {
                let radios = self.radios.as_ref().ok_or_else(|| fuera("radio"))?;
                radios.fijar(&self.wmi, i, *si)?;
            }
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&self.tabla, *p)?;
                self.juego(FIJAR_AJUSTE, u64::from(PERFIL_ACTUAL) | (u64::from(codigo) << 8))?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if *f == SALUD || *f == 100 => {
                self.fijar_salud(*f == SALUD)?;
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (80 o 100)")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        match s.datos.map(bytes) {
            Some(Ok(d)) => self.suceso_de(&d).into_iter().collect(),
            Some(Err(f)) => {
                diario.avisar(format!("datos del suceso: {}", f));
                Vec::new()
            }
            None => Vec::new(),
        }
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for f in self.wmi.activar_todos(false) {
            diario.avisar(format!("sucesos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        for f in self.wmi.activar_todos(true) {
            diario.avisar(format!("sucesos: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let concedido = marcas::concedido(aparato)?;
    let mut a = Acer { wmi: Wmi::nuevo(concedido.aparato)?, partes: Partes::default(), tabla: Vec::new(), radios: None };
    match antiguo::Radios::buscar(&a.wmi, concedido.concesion.as_ref()) {
        Ok(Some(r)) => {
            for (i, nombre) in r.hay() {
                a.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(i));
            }
            a.radios = Some(r);
        }
        Ok(None) => {}
        Err(f) => diario.anotar(format!("radios: {}", f)),
    }
    if a.wmi.tiene(SUCESOS) {
        match a.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                a.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
                a.despertar(&mut diario)?;
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if a.wmi.tiene(JUEGO) {
        match a.ajuste(PERFILES_QUE_HAY) {
            Ok(hay) => {
                // Un bit por cada número de perfil.
                a.tabla = DE_PERFIL.iter().copied().filter(|p| hay & (1u8 << (p.1 & 7)) != 0).collect();
                if !a.tabla.is_empty() {
                    a.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
                }
            }
            Err(f) => diario.anotar(format!("perfiles: {}", f)),
        }
        match a.juego(INFORMACION, SENSORES_QUE_HAY) {
            Ok(v) => {
                let hay = (v >> 24) & 0xffff;
                for (id, es_giro, nombre) in SENSORES {
                    if hay & (1 << (id - 1)) != 0 {
                        a.partes.agregar(Clase::Sensor, nombre, Clave::Sensor(id, es_giro));
                    }
                }
            }
            Err(f) => diario.anotar(format!("sensores: {}", f)),
        }
    }
    if a.wmi.tiene(BATERIA) {
        match a.en_salud() {
            Ok(_) => {
                a.partes.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
            }
            Err(f) => diario.anotar(format!("límite de carga: {}", f)),
        }
    }
    marcas::controlador(a, diario)
}
