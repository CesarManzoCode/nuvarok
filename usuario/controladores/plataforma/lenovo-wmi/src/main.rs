//! Las Lenovo Legion, LOQ y Yoga por WMI: perfiles (`GameZone`), ventiladores y
//! límite de carga (`Other Mode`), postura de las Yoga y las teclas que llegan
//! por sucesos. Lenovo reparte sus bloques en varios aparatos: cada uno ofrece
//! lo que declara. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, codigo_de, fuera, giro, no_admite, palabras, perfiles, suceso};
use wmi::Wmi;

const ZONA_DE_JUEGO: &str = "887B54E3-DDDC-4B2C-8B88-68A26A8835D0";
const OTRO_MODO: &str = "DC2A8805-3A8C-41BA-A6F7-092E0089CD3B";
const SUCESO_PERFIL: &str = "D320289E-8FEA-41E0-86F9-911D83151B5F";
const SUCESO_POSTURA: &str = "06129D99-6083-4164-81AD-F092F9D773A6";
const POSTURA: &str = "09B0EE6E-C3FD-4243-8DA1-7911FF80BB8C";
const TECLAS_FN: &str = "8FC0DE0C-B4E4-43FD-B0F3-8871711C1294";
const ESC_YOGA_3: &str = "26CAB2E5-5CF1-46AE-AAC3-4A12B6BA50E6";
const ESC_YOGA_700: &str = "56322276-8493-4CE8-A783-98C991274F5E";

controlador::modulo! {
    nombre: "ctl-plataforma-lenovo-wmi",
    familia: Plataforma,
    reglas: &[
        Regla::otro("wmi", ZONA_DE_JUEGO),
        Regla::otro("wmi", OTRO_MODO),
        Regla::otro("wmi", SUCESO_PERFIL),
        Regla::otro("wmi", SUCESO_POSTURA),
        Regla::otro("wmi", TECLAS_FN),
        Regla::otro("wmi", ESC_YOGA_3),
        Regla::otro("wmi", ESC_YOGA_700),
    ],
    firmware: &[],
    iniciar: iniciar,
}

// Métodos de `GameZone`.
const HAY_PERFILES: u32 = 43;
const FIJAR_PERFIL: u32 = 44;
const LEER_PERFIL: u32 = 45;
// Métodos de `Other Mode`: leer y fijar un atributo.
// La gráfica y la pantalla de las Legion, también en la zona de juego (I-116).
const HAY_SOLO_DEDICADA: u32 = 40;
const LEER_SOLO_DEDICADA: u32 = 41;
const FIJAR_SOLO_DEDICADA: u32 = 42;
const HAY_SOBREMARCHA: u32 = 49;
const LEER_SOBREMARCHA: u32 = 50;
const FIJAR_SOBREMARCHA: u32 = 51;
const HAY_MODO_INTEGRADA: u32 = 63;
const LEER_MODO_INTEGRADA: u32 = 64;
const FIJAR_MODO_INTEGRADA: u32 = 65;
const SOLO_INTEGRADA: u8 = 1;
const LEER_ATRIBUTO: u32 = 17;
const FIJAR_ATRIBUTO: u32 = 18;
/// Un atributo: aparato << 24 | función << 16 | modo << 8 | tipo.
const fn atributo(aparato: u32, funcion: u32, tipo: u32) -> u32 {
    (aparato << 24) | (funcion << 16) | tipo
}
/// El giro del ventilador `n` (desde 0).
const fn giro_de(n: u32) -> u32 {
    atributo(4, 3, n + 1)
}
/// El tipo de carga con corriente: 0 normal, 1 larga vida.
const TIPO_DE_CARGA: u32 = atributo(3, 1, 1);
/// El porcentaje con que se nombra la larga vida; el real lo fija el firmware.
const LARGA_VIDA: u8 = 80;

/// Los perfiles que se pueden pedir; el personalizado solo se muestra.
const DE_PERFIL: [(Perfil, u32); 3] = [(Perfil::Silencioso, 1), (Perfil::Equilibrado, 2), (Perfil::Rendimiento, 3)];

#[derive(Clone, Copy)]
enum Clave {
    Sobremarcha,
    SoloDedicada,
    DedicadaApagada,
    Teclas,
    Perfil,
    Giro(u32),
    Limite,
}

struct Lenovo {
    wmi: Wmi,
    partes: Partes<Clave>,
}

impl Lenovo {
    fn llamar(&self, guia: &str, metodo: u32, datos: &[u32]) -> Result<u32, Fallo> {
        let v = self.wmi.llamar(guia, 0, metodo, &palabras(datos))?;
        Ok(marcas::entero(&v)? as u32)
    }

    /// Las órdenes de la gráfica y la pantalla llevan un solo byte.
    fn de_un_byte(&self, metodo: u32, valor: u8) -> Result<(), Fallo> {
        self.wmi.llamar(ZONA_DE_JUEGO, 0, metodo, &[valor])?;
        Ok(())
    }

    fn modo_integrada(&self) -> Option<u32> {
        self.llamar(ZONA_DE_JUEGO, LEER_MODO_INTEGRADA, &[]).ok()
    }

    /// La postura de una Yoga: si está como tableta (tableta, caballete o tienda).
    fn como_tableta(&self) -> Result<bool, Fallo> {
        let p = self.llamar(POSTURA, 1, &[0])? & 0xffff;
        match p {
            1 => Ok(false),
            2..=4 => Ok(true),
            otra => Err(Fallo::protocolo(format!("postura desconocida: {}", otra))),
        }
    }

    fn suceso_de(&mut self, guia: &str, dato: Option<u64>, diario: &mut Diario) -> Vec<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let que = if guia == SUCESO_PERFIL {
            return self.partes.primera(Clase::Perfil).map(|p| suceso(p, Novedad::Cambio)).into_iter().collect();
        } else if guia == SUCESO_POSTURA {
            let tableta = match self.como_tableta() {
                Ok(t) => t,
                // Sin el bloque de consulta en este aparato, la postura viene en el suceso.
                Err(f) => match dato.map(|d| d & 0xffff) {
                    Some(1) => false,
                    Some(2..=4) => true,
                    _ => {
                        diario.avisar(format!("postura: {}", f));
                        return Vec::new();
                    }
                },
            };
            Novedad::Tecla(Tecla::ModoTableta(tableta))
        } else if guia == TECLAS_FN {
            match dato {
                // Esc, el bloqueo de Fn y sus avisos.
                Some(0x02 | 0x03 | 0x19 | 0x1a | 0x21) | None => return Vec::new(),
                Some(0x3e) => Novedad::Tecla(Tecla::SilencioMicrofono),
                Some(0x3f) => Novedad::Tecla(Tecla::ModoAvion),
                Some(0x29) => Novedad::Tecla(Tecla::PanelTactil),
                Some(0x2a) => Novedad::Tecla(Tecla::Ajustes),
                Some(c) => Novedad::Tecla(Tecla::Otra(c as u32)),
            }
        } else {
            // Las teclas Esc de las Yoga ya llegan por el teclado.
            return Vec::new();
        };
        alloc::vec![suceso(teclas, que)]
    }
}

impl Equipo for Lenovo {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = format!("Lenovo por WMI en {}\n", self.wmi.acpi().ruta());
        if self.wmi.tiene(ZONA_DE_JUEGO)
            && let Ok(v) = self.llamar(ZONA_DE_JUEGO, HAY_PERFILES, &[])
        {
            t.push_str(&format!("versión de los perfiles: {}\n", v));
        }
        if let Ok(si) = self.como_tableta() {
            t.push_str(&format!("modo tableta: {}\n", if si { "sí" } else { "no" }));
        }
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Sobremarcha => Lectura::Interruptor(self.llamar(ZONA_DE_JUEGO, LEER_SOBREMARCHA, &[])? != 0),
            Clave::SoloDedicada => Lectura::Interruptor(self.llamar(ZONA_DE_JUEGO, LEER_SOLO_DEDICADA, &[])? != 0),
            Clave::DedicadaApagada => {
                Lectura::Interruptor(self.llamar(ZONA_DE_JUEGO, LEER_MODO_INTEGRADA, &[])? == u32::from(SOLO_INTEGRADA))
            }
            Clave::Perfil => perfiles(&DE_PERFIL, self.llamar(ZONA_DE_JUEGO, LEER_PERFIL, &[])?),
            Clave::Giro(n) => giro(u64::from(self.llamar(OTRO_MODO, LEER_ATRIBUTO, &[giro_de(n)])?)),
            Clave::Limite => {
                let larga = self.llamar(OTRO_MODO, LEER_ATRIBUTO, &[TIPO_DE_CARGA])? & 1 != 0;
                let fin = Some(if larga { LARGA_VIDA } else { 100 });
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: alloc::vec![LARGA_VIDA, 100] })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&DE_PERFIL, *p)?;
                self.wmi.llamar(ZONA_DE_JUEGO, 0, FIJAR_PERFIL, &palabras(&[codigo]))?;
            }
            (Clave::Sobremarcha, Orden::Interruptor(si)) => self.de_un_byte(FIJAR_SOBREMARCHA, u8::from(*si))?,
            (Clave::SoloDedicada, Orden::Interruptor(si)) => {
                // Sin la integrada no se puede tener también apagada la dedicada.
                if *si && self.modo_integrada() == Some(u32::from(SOLO_INTEGRADA)) {
                    return Err(Fallo::no_soportado("la pantalla solo en la dedicada estando la dedicada apagada"));
                }
                self.de_un_byte(FIJAR_SOLO_DEDICADA, u8::from(*si))?;
            }
            (Clave::DedicadaApagada, Orden::Interruptor(si)) => {
                if *si && self.llamar(ZONA_DE_JUEGO, LEER_SOLO_DEDICADA, &[]).is_ok_and(|v| v != 0) {
                    return Err(Fallo::no_soportado("apagar la gráfica dedicada mientras ella sola lleva la pantalla"));
                }
                self.de_un_byte(FIJAR_MODO_INTEGRADA, if *si { SOLO_INTEGRADA } else { 0 })?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if *f == LARGA_VIDA || *f == 100 => {
                self.wmi.llamar(OTRO_MODO, 0, FIJAR_ATRIBUTO, &palabras(&[TIPO_DE_CARGA, u32::from(*f == LARGA_VIDA)]))?;
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (larga vida o 100)")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        if let Some(f) = &s.fallo {
            diario.avisar(format!("suceso {:#04x}: {}", s.aviso, f));
        }
        let dato = s.datos.as_ref().and_then(|d| marcas::entero(d).ok()).map(|d| d & 0xffff_ffff);
        self.suceso_de(&s.guia, dato, diario)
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
    let mut l = Lenovo { wmi: Wmi::nuevo(aparato.acpi()?)?, partes: Partes::default() };
    if l.wmi.bloques().iter().any(|b| b.es_suceso()) {
        match l.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                l.partes.agregar(Clase::Teclas, "sucesos del fabricante", Clave::Teclas);
            }
            Err(f) => diario.avisar(format!("sin avisos de sus sucesos: {}", f)),
        }
        l.despertar(&mut diario)?;
    }
    if l.wmi.tiene(ZONA_DE_JUEGO) {
        match l.llamar(ZONA_DE_JUEGO, HAY_PERFILES, &[]) {
            Ok(v) if v > 0 => {
                l.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
            }
            Ok(_) => diario.anotar("el firmware dice no tener perfiles"),
            Err(f) => diario.avisar(format!("perfiles: {}", f)),
        }
        // Un equipo sin la función contesta 0 o falla: entonces no se ofrece.
        for (hay, clave, nombre) in [
            (HAY_SOBREMARCHA, Clave::Sobremarcha, "sobremarcha del panel"),
            (HAY_SOLO_DEDICADA, Clave::SoloDedicada, "pantalla solo en la gráfica dedicada (rige al reiniciar)"),
            (HAY_MODO_INTEGRADA, Clave::DedicadaApagada, "gráfica dedicada apagada"),
        ] {
            if l.llamar(ZONA_DE_JUEGO, hay, &[]).is_ok_and(|v| v != 0) {
                l.partes.agregar(Clase::Interruptor, nombre, clave);
            }
        }
    }
    if l.wmi.tiene(OTRO_MODO) {
        for n in 0..4 {
            // Un ventilador que no existe contesta 0 o falla.
            if l.llamar(OTRO_MODO, LEER_ATRIBUTO, &[giro_de(n)]).is_ok_and(|v| v != 0) {
                l.partes.agregar(Clase::Sensor, format!("ventilador {}", n + 1), Clave::Giro(n));
            }
        }
        if l.llamar(OTRO_MODO, LEER_ATRIBUTO, &[TIPO_DE_CARGA]).is_ok_and(|v| v <= 1) {
            l.partes.agregar(Clase::LimiteCarga, "carga de larga vida", Clave::Limite);
        }
    }
    marcas::controlador(l, diario)
}
