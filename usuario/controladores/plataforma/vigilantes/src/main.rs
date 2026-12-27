//! Vigilantes de la placa: el del Intel 6300ESB, el TCO de los AMD (SP5100,
//! SB800, FCH y Zen), el TCO de Intel (versiones 1, 2, 3 y 6) y el que describa
//! la tabla WDAT del ACPI. Los de los Super I/O van en el módulo de cada uno.
//!
//! Ninguno se arma solo: lo pide el usuario y lo mantiene el latido del
//! servicio. Al suspender se para y al volver se arma como estaba; al soltarlo
//! se para.

#![no_std]
#![no_main]

extern crate alloc;

mod amd;
mod intel;
mod wdat;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::concesion::AcpiConcedido;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Orden, OrdenVigilante, Parte, Plataforma, Respuesta, Vigilante,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::pci::Registros;
use controlador::{Causa, Con, Contexto, Fallo, Regla};

const I6300ESB: u64 = 1;
const EFCH: u64 = 2;
const TCO6: u64 = 3;
const TCO_ANTIGUO: u64 = 4;
const WDAT: u64 = 5;

controlador::modulo! {
    nombre: "ctl-plataforma-vigilantes",
    familia: Plataforma,
    reglas: &[
        Regla::pci(0x8086, 0x25ab).dato(I6300ESB),
        Regla::otro("acpi-concedido", "sp5100-tco").dato(EFCH),
        Regla::otro("acpi-concedido", "itco-v6").dato(TCO6),
        Regla::otro("acpi-concedido", "itco").dato(TCO_ANTIGUO),
        Regla::otro("acpi-concedido", "wdat").dato(WDAT),
    ],
    firmware: &[],
    iniciar: iniciar,
}

trait Perro: Send {
    fn nombre(&self) -> &'static str;
    fn limites(&self) -> (u32, u32);
    fn armar(&mut self, s: u32) -> Result<(), Fallo>;
    fn latir(&mut self) -> Result<(), Fallo>;
    fn parar(&mut self) -> Result<(), Fallo>;
    /// Si cuenta, y los segundos que le quedan si se saben.
    fn estado(&self) -> Result<(bool, Option<u32>), Fallo>;
}

// --- Intel 6300ESB ---------------------------------------------------------------------------------

/// En la configuración: opciones del temporizador y cerrojo/encendido.
const ESB_CONFIG: u32 = 0x60;
const ESB_CERROJO: u32 = 0x68;
/// Memoria: los dos tramos y la recarga.
const ESB_TRAMO1: usize = 0x00;
const ESB_TRAMO2: usize = 0x04;
const ESB_RECARGA: usize = 0x0c;
const ESB_ENCENDIDO: u64 = 0x02;
const ESB_CERRADO: u64 = 0x01;
const ESB_RECARGAR: u16 = 0x100;
const ESB_VENCIO: u16 = 0x200;

struct Esb {
    aparato: Aparato,
    registros: Registros,
}

impl Esb {
    /// Cada escritura en los registros va precedida de estas dos.
    fn abrir(&self) {
        self.registros.escribir16(ESB_RECARGA, 0x80);
        self.registros.escribir16(ESB_RECARGA, 0x86);
    }

    fn cerrojo(&self) -> Result<u64, Fallo> {
        self.aparato.config_leer(ESB_CERROJO, 1).con("al leer el registro 0x68 del 6300ESB")
    }

    fn poner_cerrojo(&self, v: u64) -> Result<(), Fallo> {
        self.aparato.config_escribir(ESB_CERROJO, 1, v).con("al escribir el registro 0x68 del 6300ESB")
    }

    fn nuevo(aparato: Aparato) -> Result<(Esb, bool), Fallo> {
        let registros = Registros::bar(&aparato, 0, 0x10)?;
        let e = Esb { aparato, registros };
        // Reinicia al vencer, a 1 kHz y sin interrupción.
        e.aparato.config_escribir(ESB_CONFIG, 2, 0x0003).con("al configurar el 6300ESB")?;
        e.abrir();
        let v = e.registros.leer16(ESB_RECARGA);
        let fue = v != 0xffff && v & ESB_VENCIO != 0;
        if fue {
            e.abrir();
            e.registros.escribir16(ESB_RECARGA, ESB_VENCIO | ESB_RECARGAR);
        }
        Ok((e, fue))
    }
}

impl Perro for Esb {
    fn nombre(&self) -> &'static str {
        "6300ESB"
    }

    fn limites(&self) -> (u32, u32) {
        (1, 2046)
    }

    fn armar(&mut self, s: u32) -> Result<(), Fallo> {
        // La mitad en cada tramo, en pasos de 1/1024 s.
        for tramo in [ESB_TRAMO1, ESB_TRAMO2] {
            self.abrir();
            self.registros.escribir32(tramo, s << 9);
        }
        self.latir()?;
        self.poner_cerrojo(ESB_ENCENDIDO)?;
        if self.cerrojo()? & ESB_ENCENDIDO == 0 {
            return Err(Fallo::protocolo("el 6300ESB no quedó encendido"));
        }
        Ok(())
    }

    fn latir(&mut self) -> Result<(), Fallo> {
        self.abrir();
        self.registros.escribir16(ESB_RECARGA, ESB_RECARGAR);
        Ok(())
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        self.latir()?;
        self.poner_cerrojo(0)?;
        let v = self.cerrojo()?;
        if v & ESB_ENCENDIDO != 0 {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                if v & ESB_CERRADO != 0 { "el firmware lo dejó con cerrojo: no se puede parar" } else { "no se paró" },
            ));
        }
        Ok(())
    }

    fn estado(&self) -> Result<(bool, Option<u32>), Fallo> {
        Ok((self.cerrojo()? & ESB_ENCENDIDO != 0, None))
    }
}

// --- Común -----------------------------------------------------------------------------------------

struct Controlador {
    perro: Box<dyn Perro>,
    plazo: u32,
    /// Armado por este controlador.
    armado: bool,
    reinicio_suyo: bool,
    ausente: bool,
    diario: Diario,
}

impl Drop for Controlador {
    fn drop(&mut self) {
        if self.armado
            && let Err(f) = self.perro.parar()
        {
            self.diario.avisar(format!("el vigilante sigue armado: {}", f));
        }
    }
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        format!(
            "vigilante {}: {}\n",
            self.perro.nombre(),
            if self.armado { format!("armado a {} s", self.plazo) } else { String::from("sin armar") }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        match if self.armado { self.perro.parar() } else { Ok(()) } {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("el vigilante sigue armado durante el sueño: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        if self.armado {
            self.perro.armar(self.plazo)?;
            notas.push(format!("vigilante armado otra vez a {} s", self.plazo));
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        alloc::vec![Parte { id: 0, clase: Clase::Vigilante, nombre: String::from(self.perro.nombre()), ruta: String::new() }]
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        let estado = self.perro.estado();
        self.ausente = estado.as_ref().is_err_and(|f| f.causa == Causa::Ausente);
        let (activo, queda_s) = estado?;
        let (minimo_s, maximo_s) = self.perro.limites();
        Ok(Lectura::Vigilante(Vigilante {
            activo,
            plazo_s: self.plazo,
            queda_s,
            minimo_s,
            maximo_s,
            reinicio_el: self.reinicio_suyo,
        }))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::Vigilante(orden) = orden else { return Err(Fallo::no_soportado("esa orden en un vigilante")) };
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        match orden {
            OrdenVigilante::Armar(s) => {
                let (minimo, maximo) = self.perro.limites();
                let s = s.clamp(minimo, maximo);
                self.perro.armar(s)?;
                self.plazo = s;
                self.armado = true;
            }
            OrdenVigilante::Latir if self.armado => self.perro.latir()?,
            OrdenVigilante::Latir => return Err(Fallo::nuevo(Causa::Argumento, "el vigilante no está armado")),
            OrdenVigilante::Parar => {
                self.perro.parar()?;
                self.armado = false;
            }
        }
        Ok(Respuesta::Hecho)
    }
}

/// El número de `clave=0x…` en la identidad que puso quien publica.
fn dato_de(textos: &[String], clave: &str) -> Option<u64> {
    textos.iter().find_map(|t| {
        let t = t.strip_prefix("acpi-concedido/")?.strip_prefix(clave)?.strip_prefix('=')?;
        match t.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => t.parse().ok(),
        }
    })
}

/// Saca el `AcpiConcedido` de lo que publicó el servicio.
fn concedido(aparato: AparatoModulo) -> Result<Box<AcpiConcedido>, Fallo> {
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este vigilante llega como «acpi-concedido»"));
    };
    conexion.downcast::<AcpiConcedido>().map_err(|_| Fallo::nuevo(Causa::Argumento, "falta el aparato concedido"))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, dato, identidad, mut diario, .. } = contexto;
    let (perro, reinicio_suyo): (Box<dyn Perro>, bool) = match dato {
        I6300ESB => {
            let (e, fue) = Esb::nuevo(aparato.pci()?)?;
            (Box::new(e), fue)
        }
        EFCH => {
            let (e, fue) = amd::Fch::nuevo(&*concedido(aparato)?, &identidad.textos)?;
            (Box::new(e), fue)
        }
        TCO6 | TCO_ANTIGUO => (Box::new(intel::Tco::nuevo(&*concedido(aparato)?, &identidad.textos)?), false),
        WDAT => {
            let (w, fue) = wdat::Wdat::nuevo(*concedido(aparato)?)?;
            (Box::new(w), fue)
        }
        _ => return Err(Fallo::nuevo(Causa::Argumento, "regla sin vigilante")),
    };
    if reinicio_suyo {
        diario.avisar("el último arranque lo causó este vigilante");
    }
    if perro.estado().is_ok_and(|e| e.0) {
        diario.avisar("el firmware lo dejó contando y no se toca hasta que se pida");
    }
    Ok(Box::new(Controlador { perro, plazo: 0, armado: false, reinicio_suyo, ausente: false, diario }))
}
