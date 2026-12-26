//! El brillo de la pantalla por las extensiones de vídeo del ACPI (ACPI 6.5,
//! apéndice B): `_BCL` da los niveles, `_BCM` lo cambia y `_BQC` lo dice. Las
//! teclas de brillo llegan como `Notify` sobre la salida de vídeo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Brillo, Clase, ControladorPlataforma, IdParte, Lectura, Novedad, Orden, Parte, Plataforma, Respuesta, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-plataforma-brillo-acpi",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-ambito", "salida-de-video")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO: u32 = 0;

struct Controlador {
    acpi: Box<dyn AparatoAcpi>,
    brillo: Brillo,
    diario: Diario,
}

impl Controlador {
    /// El nivel que dice `_BQC`, si es uno de los declarados.
    fn actual(&self) -> Option<u32> {
        match self.acpi.evaluar("_BQC", &[]) {
            Ok(Valor::Entero(n)) => u32::try_from(n).ok().filter(|n| self.brillo.niveles.contains(n)),
            _ => None,
        }
    }

    fn poner(&mut self, valor: u32) -> Result<(), Fallo> {
        if !self.brillo.niveles.contains(&valor) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} no es un nivel de brillo de {}", valor, self.acpi.ruta())));
        }
        self.acpi.evaluar("_BCM", &[Valor::Entero(u64::from(valor))]).map_err(|f| f.en("_BCM"))?;
        self.brillo.actual = valor;
        Ok(())
    }
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        format!("brillo por ACPI en {}: {} niveles, en {}", self.acpi.ruta(), self.brillo.niveles.len(), self.brillo.actual)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El servicio repone el nivel que había.
        Ok(Reanudacion::default())
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        vec![Parte { id: 0, clase: Clase::BrilloPantalla, nombre: String::from("brillo de la pantalla"), ruta: self.acpi.ruta() }]
    }

    fn leer(&mut self, _parte: IdParte) -> Result<Lectura, Fallo> {
        if let Some(n) = self.actual() {
            self.brillo.actual = n;
        }
        Ok(Lectura::Brillo(self.brillo.clone()))
    }

    fn ordenar(&mut self, _parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        match orden {
            Orden::Brillo(v) => self.poner(v).map(|()| Respuesta::Hecho),
            _ => Err(Fallo::no_soportado("esa orden en el brillo")),
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let que = match paquete.datos[0] & 0xff {
            0x85 => Novedad::CiclarBrillo,
            0x86 => Novedad::SubirBrillo,
            0x87 => Novedad::BajarBrillo,
            0x88 => Novedad::BrilloMinimo,
            0x89 => Novedad::ApagarPantalla,
            _ => return Vec::new(),
        };
        vec![Suceso { parte: 0, que }]
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let Valor::Paquete(bcl) = acpi.evaluar("_BCL", &[]).map_err(|f| f.en("_BCL"))? else {
        return Err(Fallo::protocolo("_BCL no es un paquete"));
    };
    let enteros: Vec<u32> = bcl
        .iter()
        .filter_map(|v| match v {
            Valor::Entero(n) => u32::try_from(*n).ok(),
            _ => None,
        })
        .collect();
    // Los dos primeros son el nivel con corriente y el de batería.
    let mut niveles = enteros.get(2..).unwrap_or(&[]).to_vec();
    niveles.sort_unstable();
    niveles.dedup();
    if niveles.len() < 2 {
        return Err(Fallo::protocolo(format!("_BCL no trae niveles: {:?}", enteros)));
    }
    if !acpi.tiene("_BCM") {
        return Err(Fallo::no_soportado("una salida con _BCL y sin _BCM"));
    }
    let brillo = Brillo {
        actual: enteros[0],
        niveles,
        con_corriente: Some(enteros[0]),
        con_bateria: Some(enteros[1]),
    };
    if let Err(f) = acpi.avisar_notificaciones(&avisos, AVISO) {
        diario.avisar(format!("sin avisos de las teclas de brillo: {}", f));
    }
    let mut c = Controlador { acpi, brillo, diario };
    match c.actual() {
        Some(n) => c.brillo.actual = n,
        None => c.diario.anotar("sin un _BQC que sirva: se toma el nivel de con corriente hasta que se cambie"),
    }
    Ok(Box::new(c))
}
