//! El receptor CSI-2 de los procesadores Intel de sexta y séptima generación
//! móviles (IPU3, el CIO2). Lleva a memoria los cuadros crudos del sensor; la
//! imagen la arma el servicio. El procesador de imagen del mismo bloque (ImgU)
//! no se usa.

#![no_std]
#![no_main]

extern crate alloc;

mod cio2;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::camara::{
    Abierto, Bufer, Camara, ControladorCamara, Empaquetado, Formato, ModoSensor, Receptor, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Dma, Registros, Vectores};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

use cio2::{Cio2, Llenado};

const AVISO_IRQ: u32 = 1;
/// Sin ningún cuadro en este tiempo, la captura se da por fallida.
const SIN_CUADROS_NS: i64 = 4_000_000_000;

controlador::modulo! {
    nombre: "ctl-camara-ipu3",
    familia: Camara,
    reglas: &[Regla::pci(0x8086, 0x9d32)],
    firmware: &[],
    iniciar: iniciar,
}

struct Ipu3 {
    aparato: biblioteca::Aparato,
    vectores: Vectores,
    cio2: Cio2,
    diario: Diario,
    /// Plazo del próximo cuadro mientras se captura.
    plazo: Option<i64>,
    comienzo_ns: i64,
    cuadros: u64,
    errores_vistos: u32,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let regs = Registros::bar(&aparato, 0, 0x1800)?;
    let dma = Dma::nuevo(&aparato, 39)?;
    let cio2 = Cio2::nuevo(regs, dma)?;
    let vectores = Vectores::pedir(&aparato, &avisos, AVISO_IRQ, 1, 1)?;
    diario.anotar(format!("receptor CSI-2 del IPU3 listo, interrupción {}", vectores.nombre()));
    Ok(Box::new(Ipu3 { aparato, vectores, cio2, diario, plazo: None, comienzo_ns: 0, cuadros: 0, errores_vistos: 0 }))
}

impl Ipu3 {
    fn total_errores(&self) -> u32 {
        let e = &self.cio2.errores;
        e.cabecera_o_suma.saturating_add(e.receptor).saturating_add(e.dma)
    }

    fn resumen_errores(&self) -> String {
        let e = &self.cio2.errores;
        format!(
            "{} de cabecera o suma, {} del receptor, {} del DMA, {} cuadros sin búfer, último estado {:#x}",
            e.cabecera_o_suma, e.receptor, e.dma, e.sin_bufer, e.ultimo
        )
    }

    fn parar(&mut self) {
        self.plazo = None;
        if let Err(f) = self.cio2.detener() {
            self.diario.avisar(format!("al detener la captura: {f}"));
        }
    }
}

impl Comun for Ipu3 {
    fn describir(&self) -> String {
        let estado = match self.cio2.puerto() {
            Some(p) => format!("capturando del puerto CSI-2 {p}"),
            None => String::from("en reposo"),
        };
        format!("receptor CSI-2 IPU3 (8086:9d32), {}; {} cuadros; errores: {}", estado, self.cuadros, self.resumen_errores())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        self.cio2.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let capturaba = self.cio2.puerto().is_some();
        self.parar();
        self.cio2.dormir();
        if capturaba { alloc::vec![String::from("captura detenida")] } else { Vec::new() }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.cio2.despertar();
        if self.cio2.ausente() {
            return Err(Fallo::ausente("el receptor CSI-2"));
        }
        self.cio2.dormir();
        // Cada captura programa el receptor entero: no hay nada que rehacer.
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl Receptor for Ipu3 {
    fn puertos(&self) -> u8 {
        cio2::PUERTOS
    }

    fn preparar(&mut self, puerto: u8, modo: &ModoSensor) -> Result<Abierto, Fallo> {
        if puerto >= cio2::PUERTOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto CSI-2 {puerto}")));
        }
        if modo.bits != 10 || !(1..=4).contains(&modo.carriles) {
            return Err(Fallo::no_soportado(&format!("{} bits por {} carriles", modo.bits, modo.carriles)));
        }
        if modo.ancho == 0 || modo.alto == 0 || modo.ancho > cio2::ANCHO_MAXIMO || modo.alto > cio2::ALTO_MAXIMO {
            return Err(Fallo::no_soportado(&format!("un cuadro de {}x{}", modo.ancho, modo.alto)));
        }
        let linea = cio2::linea(modo.ancho);
        Ok(Abierto {
            formato: Formato::Bayer { orden: modo.orden, bits: 10, empaquetado: Empaquetado::Ipu3 },
            ancho: modo.ancho,
            alto: modo.alto,
            intervalo: modo.intervalo,
            linea,
            largo: (linea as usize).saturating_mul(modo.alto as usize),
        })
    }

    fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        self.cio2.iniciar(puerto, modo, buferes)?;
        let ahora = monotonico();
        self.comienzo_ns = ahora;
        self.errores_vistos = 0;
        self.plazo = Some(ahora.saturating_add(SIN_CUADROS_NS));
        Ok(())
    }

    fn devolver(&mut self, puerto: u8, indice: u32) {
        if self.cio2.puerto() == Some(puerto) {
            self.cio2.devolver(indice);
        }
    }

    fn detener(&mut self, puerto: u8) {
        if self.cio2.puerto() == Some(puerto) {
            self.parar();
        }
    }
}

impl ControladorCamara for Ipu3 {
    fn como_receptor(&mut self) -> Option<&mut dyn Receptor> {
        Some(self)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let mut llenos: Vec<Llenado> = Vec::new();
        let empezo = self.cio2.atender(&mut llenos);
        let ahora = monotonico();
        let mut sucesos = Vec::new();
        if let Some(puerto) = self.cio2.puerto() {
            for l in llenos {
                let errores = self.total_errores();
                sucesos.push(Suceso::Cuadro {
                    camara: puerto,
                    indice: l.indice,
                    largo: l.largo,
                    marca_ns: self.comienzo_ns,
                    secuencia: l.secuencia,
                    defectuoso: errores != self.errores_vistos,
                });
                self.errores_vistos = errores;
                self.cuadros = self.cuadros.saturating_add(1);
                self.plazo = Some(ahora.saturating_add(SIN_CUADROS_NS));
            }
        }
        // El comienzo que se avisó ahora es del cuadro que se está llenando.
        if empezo {
            self.comienzo_ns = ahora;
        }
        if let Err(f) = self.vectores.confirmar(0) {
            self.diario.avisar(format!("la interrupción del CIO2: {f}"));
        }
        sucesos
    }

    fn proximo_plazo(&self) -> Option<i64> {
        self.plazo
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let Some(puerto) = self.cio2.puerto() else {
            self.plazo = None;
            return Vec::new();
        };
        if self.plazo.is_none_or(|p| monotonico() < p) {
            return Vec::new();
        }
        self.plazo = None;
        let texto = format!("el puerto CSI-2 {} no entrega cuadros; errores: {}", puerto, self.resumen_errores());
        self.diario.avisar(texto.clone());
        alloc::vec![Suceso::Fallo { camara: puerto, texto }]
    }
}
