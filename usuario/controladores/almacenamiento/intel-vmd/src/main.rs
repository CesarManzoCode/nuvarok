//! Intel VMD: un aparato PCI que esconde un bus entero con sus NVMe detrás.
//! Aquí se recorre ese bus y cada NVMe se maneja con la biblioteca común.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, Almacenamiento, Contadores, ControladorAlmacenamiento, IdUnidad, Novedades, Orden, Reanudacion,
};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Vectores};
use controlador::{AparatoModulo, Avisos, Con, Contexto, Fallo, Regla};
use nvme::{Nvme, Rarezas};
use nvme_oculto::Grupo;

mod dominio;
mod enlace;

controlador::modulo! {
    nombre: "ctl-almacenamiento-intel-vmd",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci(0x8086, 0x201d), Regla::pci(0x8086, 0x28c0), Regla::pci(0x8086, 0x28c1),
        Regla::pci(0x8086, 0x467f), Regla::pci(0x8086, 0x4c3d), Regla::pci(0x8086, 0xa77f),
        Regla::pci(0x8086, 0x7d0b), Regla::pci(0x8086, 0xad0b), Regla::pci(0x8086, 0x9a0b),
        Regla::pci(0x8086, 0xb60b), Regla::pci(0x8086, 0xb06f), Regla::pci(0x8086, 0xb07f),
        Regla::pci(0x8086, 0xd70b), Regla::pci(0x8086, 0xd73b),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// El grupo de NVMe más lo del propio VMD, que hay que reponer al despertar.
struct Vmd {
    grupo: Grupo,
    aparato: Aparato,
    guardado: Vec<dominio::Guardado>,
    diario: Diario,
}

fn iniciar(c: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = c;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("se esperaba un aparato PCI"));
    };
    let primero = dominio::preparar(&aparato)?;
    let (funciones, guardado) = dominio::recorrer(&aparato, primero)?;
    diario.anotar(format!("VMD: {} NVMe desde el bus {:#04x}", funciones.len(), primero));
    let dma = Dma::nuevo(&aparato, 48)?;
    let (vectores, cuantos) = vectores(&aparato, &avisos, funciones.len(), &mut diario);
    let mut grupo = Grupo::nuevo(vectores);
    for (i, &d) in funciones.iter().enumerate() {
        // El vector 0 del VMD no se usa; si faltan, se comparten.
        let vector = if cuantos > 1 { 1 + (i as u32 % (cuantos - 1)) } else { 0 };
        let abierto = enlace::EnlaceVmd::nuevo(&aparato, d, dma.clone(), vector).and_then(|e| {
            let ids = dominio::Funcion::abrir(&aparato, d)?.leer32(0);
            Nvme::abrir(Box::new(e), Rarezas::de(ids as u16, (ids >> 16) as u16), Diario::nuevo("vmd-nvme"))
        });
        match abierto {
            Ok(n) => grupo.sumar(n, (vector != 0).then_some(vector)),
            Err(f) => diario.avisar(format!("NVMe en {:#x}: {}", d, f)),
        }
    }
    if grupo.vacio() {
        return Err(Fallo::protocolo(format!("VMD: ningún NVMe se pudo abrir: {}", diario.lineas().join("; "))));
    }
    Ok(Box::new(Vmd { grupo, aparato, guardado, diario }))
}

/// Los vectores del VMD (solo tiene MSI-X). Sin ellos se sondea.
fn vectores(aparato: &Aparato, avisos: &Avisos, hijos: usize, diario: &mut Diario) -> (Option<Vectores>, u32) {
    match Vectores::pedir_de(aparato, avisos, 0, hijos as u32 + 1, 2, &[ModoInterrupcion::MsiX]) {
        Ok(v) => {
            let n = v.cantidad();
            (Some(v), n)
        }
        Err(f) => {
            diario.avisar(format!("sin interrupciones, se sondea: {}", f));
            (None, 0)
        }
    }
}

impl Comun for Vmd {
    fn describir(&self) -> String {
        format!("Intel VMD: {}", self.grupo.describir())
    }

    fn diario(&self) -> Vec<String> {
        let mut l = self.diario.lineas().to_vec();
        l.extend(self.grupo.diario());
        l
    }

    fn ausente(&self) -> bool {
        self.aparato.config_leer(0, 4).is_ok_and(|v| v as u32 == u32::MAX)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.grupo.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        dominio::preparar(&self.aparato)?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        // El firmware no tiene por qué volver a configurar los puentes.
        for g in &self.guardado {
            g.reponer();
        }
        self.grupo.reanudar()
    }
}

impl ControladorAlmacenamiento for Vmd {
    fn dma(&self) -> Option<Dma> {
        self.grupo.dma()
    }
    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        self.grupo.encolar(orden)
    }
    fn empujar(&mut self) {
        self.grupo.empujar();
    }
    fn atender(&mut self, numero: u32, paquete: &Paquete) {
        self.grupo.atender(numero, paquete);
    }
    fn revisar(&mut self) {
        self.grupo.revisar();
    }
    fn espera_ms(&self) -> u32 {
        self.grupo.espera_ms()
    }
    fn novedades(&mut self) -> Novedades {
        self.grupo.novedades()
    }
    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        self.grupo.cancelar(id)
    }
    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        self.grupo.reiniciar_unidad(id)
    }
    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        self.grupo.ahorrar(id, cuanto)
    }
    fn buscar(&mut self) -> Result<(), Fallo> {
        self.grupo.buscar()
    }
    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.grupo.contadores(id)
    }
    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.grupo.registro(id)
    }
}
