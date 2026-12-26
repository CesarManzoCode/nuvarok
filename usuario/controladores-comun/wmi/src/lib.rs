//! El mapeador ACPI-WMI (`PNP0C14`), según «Windows Instrumentation: WMI and
//! ACPI» de Microsoft. Un aparato declara en `_WDG` sus bloques; cada uno es un
//! GUID y un objeto de dos letras `xx`:
//!
//! - de datos: `WQxx` lo lee, `WSxx` lo escribe y, si es caro, `WCxx` activa la
//!   recolección;
//! - de métodos: `WMxx (instancia, método, entrada)`;
//! - de sucesos: `WExx` los activa y, con cada `Notify`, `_WED` da sus datos.
//!
//! El bloque `05901221-…` es el esquema de los demás en MOF binario (`mof`).
//! Lo usan el módulo genérico `ctl-plataforma-wmi` y los de cada marca:
//! `Wmi::nuevo` con el aparato y, por GUID, `consultar`, `fijar` y `llamar`.

#![no_std]

extern crate alloc;

mod descomprimir;
pub mod mof;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::avisos::Avisos;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::{Causa, Fallo};

/// El esquema MOF binario.
pub const GUIA_MOF: &str = "05901221-D566-11D1-B2F0-00A0C9062910";

/// Banderas de un bloque.
pub const CARO: u8 = 1;
pub const METODO: u8 = 2;
pub const CADENA: u8 = 4;
pub const SUCESO: u8 = 8;

/// Una entrada de `_WDG`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bloque {
    /// En mayúsculas y sin llaves.
    pub guia: String,
    /// Las dos letras de sus métodos. En un suceso, el primero es el número de
    /// `Notify`.
    pub objeto: [u8; 2],
    pub instancias: u8,
    pub banderas: u8,
}

impl Bloque {
    pub fn es_suceso(&self) -> bool {
        self.banderas & SUCESO != 0
    }

    pub fn es_metodo(&self) -> bool {
        self.banderas & METODO != 0
    }

    pub fn es_datos(&self) -> bool {
        self.banderas & (SUCESO | METODO) == 0
    }

    /// El número de `Notify`, si es un suceso.
    pub fn aviso(&self) -> Option<u8> {
        self.es_suceso().then_some(self.objeto[0])
    }
}

/// Un GUID en el orden de Microsoft: los tres primeros campos, al revés.
pub fn guia(b: &[u8; 16]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Los bloques de un `_WDG`: entradas de 20 bytes.
pub fn bloques(wdg: &[u8]) -> Vec<Bloque> {
    wdg.chunks_exact(20)
        .filter_map(|e| {
            let id: &[u8; 16] = e.get(..16)?.try_into().ok()?;
            let b = Bloque { guia: guia(id), objeto: [*e.get(16)?, *e.get(17)?], instancias: *e.get(18)?, banderas: *e.get(19)? };
            (b.instancias != 0).then_some(b)
        })
        .collect()
}

/// Los GUID de un `_WDG`, para elegir controlador.
pub fn guias(wdg: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for b in bloques(wdg) {
        if !v.contains(&b.guia) {
            v.push(b.guia);
        }
    }
    v
}

/// Un `Notify` que corresponde a un bloque de sucesos.
pub struct Suceso {
    pub guia: String,
    pub aviso: u8,
    /// Lo que da `_WED`; `None` si el aparato no lo tiene o falló.
    pub datos: Option<Valor>,
    pub fallo: Option<Fallo>,
}

/// Un aparato WMI.
pub struct Wmi {
    acpi: Box<dyn AparatoAcpi>,
    bloques: Vec<Bloque>,
}

impl Wmi {
    pub fn nuevo(acpi: Box<dyn AparatoAcpi>) -> Result<Wmi, Fallo> {
        let bloques = match acpi.evaluar("_WDG", &[]).map_err(|f| f.en("_WDG"))? {
            Valor::Bytes(b) => bloques(&b),
            otro => return Err(Fallo::protocolo(format!("_WDG no es un búfer: {:?}", otro))),
        };
        Ok(Wmi { acpi, bloques })
    }

    pub fn acpi(&self) -> &dyn AparatoAcpi {
        self.acpi.as_ref()
    }

    pub fn bloques(&self) -> &[Bloque] {
        &self.bloques
    }

    /// El primer bloque con ese GUID.
    pub fn bloque(&self, guia: &str) -> Result<&Bloque, Fallo> {
        self.bloques
            .iter()
            .find(|b| b.guia.eq_ignore_ascii_case(guia))
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("el aparato no declara el bloque {}", guia)))
    }

    pub fn tiene(&self, guia: &str) -> bool {
        self.bloque(guia).is_ok()
    }

    pub fn instancias(&self, guia: &str) -> u8 {
        self.bloque(guia).map_or(0, |b| b.instancias)
    }

    /// El nombre `W?xx` de un bloque.
    fn nombre(b: &Bloque, clase: char) -> Result<String, Fallo> {
        if !b.objeto.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_') {
            return Err(Fallo::protocolo(format!("el objeto del bloque {} no es un nombre del ACPI: {:02x?}", b.guia, b.objeto)));
        }
        Ok(format!("W{}{}{}", clase, char::from(b.objeto[0]), char::from(b.objeto[1])))
    }

    fn evaluar(&self, nombre: &str, argumentos: &[Valor]) -> Result<Valor, Fallo> {
        self.acpi.evaluar(nombre, argumentos).map_err(|f| f.en(nombre))
    }

    fn comprobar(b: &Bloque, instancia: u8) -> Result<(), Fallo> {
        if instancia >= b.instancias {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el bloque {} tiene {} instancias", b.guia, b.instancias)));
        }
        Ok(())
    }

    fn entrada(b: &Bloque, datos: &[u8]) -> Valor {
        if b.banderas & CADENA != 0 {
            Valor::Texto(String::from_utf8_lossy(datos).into_owned())
        } else {
            Valor::Bytes(datos.to_vec())
        }
    }

    fn datos_de(&self, guia: &str) -> Result<&Bloque, Fallo> {
        let b = self.bloque(guia)?;
        if !b.es_datos() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el bloque {} no es de datos", b.guia)));
        }
        Ok(b)
    }

    /// Lee un bloque de datos.
    pub fn consultar(&self, guia: &str, instancia: u8) -> Result<Valor, Fallo> {
        let b = self.datos_de(guia)?;
        Self::comprobar(b, instancia)?;
        // No todos los que se declaran caros traen `WCxx`: como Windows, sin él.
        let recoleccion = if b.banderas & CARO != 0 { Self::nombre(b, 'C').ok().filter(|n| self.acpi.tiene(n)) } else { None };
        if let Some(n) = &recoleccion {
            self.evaluar(n, &[Valor::Entero(1)])?;
        }
        let nombre = Self::nombre(b, 'Q')?;
        let mut r = self.evaluar(&nombre, &[Valor::Entero(u64::from(instancia))]);
        // Con una sola instancia el método puede no tomar argumentos, o ser un
        // objeto de datos.
        if r.is_err() && instancia == 0 {
            r = self.evaluar(&nombre, &[]).or(r);
        }
        if let Some(n) = &recoleccion {
            let apagar = self.evaluar(n, &[Valor::Entero(0)]);
            if r.is_ok() {
                apagar?;
            }
        }
        r
    }

    /// Escribe un bloque de datos.
    pub fn fijar(&self, guia: &str, instancia: u8, datos: &[u8]) -> Result<(), Fallo> {
        let b = self.datos_de(guia)?;
        Self::comprobar(b, instancia)?;
        let nombre = Self::nombre(b, 'S')?;
        self.evaluar(&nombre, &[Valor::Entero(u64::from(instancia)), Self::entrada(b, datos)]).map(drop)
    }

    /// Llama a un método de un bloque de métodos.
    pub fn llamar(&self, guia: &str, instancia: u8, metodo: u32, datos: &[u8]) -> Result<Valor, Fallo> {
        let b = self.bloque(guia)?;
        if !b.es_metodo() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el bloque {} no es de métodos", b.guia)));
        }
        Self::comprobar(b, instancia)?;
        let nombre = Self::nombre(b, 'M')?;
        self.evaluar(&nombre, &[Valor::Entero(u64::from(instancia)), Valor::Entero(u64::from(metodo)), Self::entrada(b, datos)])
    }

    /// Activa o desactiva los sucesos de un bloque.
    pub fn activar(&self, guia: &str, si: bool) -> Result<(), Fallo> {
        let b = self.bloque(guia)?;
        let Some(aviso) = b.aviso() else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el bloque {} no es de sucesos", b.guia)));
        };
        let nombre = format!("WE{:02X}", aviso);
        if !self.acpi.tiene(&nombre) {
            return Ok(());
        }
        self.evaluar(&nombre, &[Valor::Entero(u64::from(si))]).map(drop)
    }

    /// Activa todos los sucesos. Devuelve lo que falló.
    pub fn activar_todos(&self, si: bool) -> Vec<Fallo> {
        self.bloques.iter().filter(|b| b.es_suceso()).filter_map(|b| self.activar(&b.guia, si).err()).collect()
    }

    /// Pide los `Notify` del aparato en `avisos` con ese número.
    pub fn avisar(&self, avisos: &Avisos, numero: u32) -> Result<(), Fallo> {
        self.acpi.avisar_notificaciones(avisos, numero)
    }

    /// Atiende un `Notify`: `None` si no es de ningún bloque. `_WED` se evalúa
    /// siempre: hay firmware que encola y se llena si no.
    pub fn suceso(&self, paquete: &Paquete) -> Option<Suceso> {
        let aviso = paquete.datos[0] as u8;
        let b = self.bloques.iter().find(|b| b.aviso() == Some(aviso))?;
        let (mut datos, mut fallo) = (None, None);
        if self.acpi.tiene("_WED") {
            match self.evaluar("_WED", &[Valor::Entero(u64::from(aviso))]) {
                Ok(v) => datos = Some(v),
                Err(f) => fallo = Some(f),
            }
        }
        Some(Suceso { guia: b.guia.clone(), aviso, datos, fallo })
    }

    /// Las clases del esquema MOF, si el aparato lo trae.
    pub fn esquema(&self) -> Result<Vec<mof::Clase>, Fallo> {
        match self.consultar(GUIA_MOF, 0)? {
            Valor::Bytes(b) => mof::leer(&b),
            otro => Err(Fallo::protocolo(format!("el bloque del esquema no es un búfer: {:?}", otro))),
        }
    }
}
