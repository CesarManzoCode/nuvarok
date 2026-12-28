//! Módulo de los controladores IDE (PATA, y SATA presentado como IDE): canales
//! en modo compatible o nativo, DMA de bus maestro, PIO, ATAPI y los tiempos de
//! los chips de Intel, AMD, NVIDIA, VIA, SiS, ALi y ATI.

#![no_std]
#![no_main]

extern crate alloc;

mod ajuste;
mod ali;
mod amd;
mod ati;
mod chip;
mod intel;
mod sis;
mod tiempos;
mod via;

use alloc::boxed::Box;
use alloc::format;

use biblioteca::Aparato;
use controlador::buses::concesion::{Concesion, PciConcedido};
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::{AparatoModulo, Con, Contexto, Fallo, Regla};
use disco_ata::{Reparto, Servidor};
use disco_ata::sff::{Puertos, Sff};

use ajuste::Cfg;
use chip::Ide;

controlador::modulo! {
    nombre: "ctl-almacenamiento-ide",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci_subclase(0x01, 0x01),
        // Con los puertos fijos del modo compatible concedidos por el servicio.
        Regla::otro("pci-puertos", "8086:*"),
        Regla::otro("pci-puertos", "1022:*"),
        Regla::otro("pci-puertos", "1002:*"),
        Regla::otro("pci-puertos", "10de:*"),
        Regla::otro("pci-puertos", "1106:*"),
        Regla::otro("pci-puertos", "1039:*"),
        Regla::otro("pci-puertos", "10b9:*"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// El aviso con que el hilo de un canal dice que terminó algo.
const AVISO_CANAL: u32 = 0;

/// Puertos de órdenes y de control de cada canal en modo compatible.
const COMPATIBLE: [(u16, u16); 2] = [(0x1f0, 0x3f6), (0x170, 0x376)];

fn abrir(
    aparato: &Aparato,
    concesion: Option<&dyn Concesion>,
    canal: usize,
    nativo: bool,
    diario: &mut Diario,
) -> Result<Puertos, Fallo> {
    let (ordenes, control, desfase_control) = if nativo {
        let n = 2 * canal as u32;
        (comun_buses::puertos::de_bar(aparato, n, 8)?, comun_buses::puertos::de_bar(aparato, n + 1, 4)?, 2)
    } else {
        let Some(c) = concesion else {
            return Err(Fallo::no_soportado("el canal en modo compatible sin que el servicio conceda sus puertos (pci-puertos)"));
        };
        let (o, k) = COMPATIBLE[canal & 1];
        (c.puertos(o, 8)?, c.puertos(k, 1)?, 0)
    };
    let motor = match comun_buses::puertos::de_bar(aparato, 4, 16) {
        Ok(m) => Some(m),
        Err(f) => {
            diario.avisar(format!("canal {}: sin DMA de bus maestro, va por PIO: {}", canal, f));
            None
        }
    };
    Ok(Puertos { ordenes, control, desfase_control, motor, desfase_motor: 8 * canal as u16 })
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let (aparato, concesion) = match aparato {
        AparatoModulo::Otro { conexion, .. } => {
            let Ok(c) = conexion.downcast::<PciConcedido>() else {
                return Err(Fallo::protocolo("la concesión de puertos no trae su aparato PCI"));
            };
            let PciConcedido { aparato, concesion } = *c;
            (aparato, Some(concesion))
        }
        otro => (otro.pci()?, None),
    };
    let cfg = Cfg(&aparato);
    let (fabricante, id, interfaz) = (cfg.r16(0)?, cfg.r16(2)?, cfg.r8(0x09)?);
    let mut ajuste = ajuste::para(&cfg, fabricante, id, concesion.as_deref())?;
    ajuste.iniciar(&cfg)?;
    diario.anotar(format!("{:04x}:{:04x}, interfaz {:#04x}: {}", fabricante, id, interfaz, ajuste.nombre()));
    let dma = Dma::nuevo(&aparato, 32)?;
    let mut canales: [Option<Sff<Puertos>>; 2] = [None, None];
    for (c, lugar) in canales.iter_mut().enumerate() {
        let nativo = interfaz & 1 << (2 * c) != 0;
        // En modo nativo de un SATA los bits de habilitación no cuentan.
        if !ajuste.habilitado(&cfg, c)? {
            diario.anotar(format!("canal {}: deshabilitado por el firmware", c));
            continue;
        }
        match abrir(&aparato, concesion.as_deref(), c, nativo, &mut diario) {
            Ok(p) => *lugar = Some(Sff::nuevo(p, Some(&dma))?),
            Err(f) => diario.avisar(format!("canal {}: {}", c, f)),
        }
    }
    if canales.iter().all(|c| c.is_none()) {
        return Err(Fallo::no_soportado("ningún canal IDE se puede usar (ver el diario)"));
    }
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let sata = intel::es_sata(id) && fabricante == 0x8086;
    let chips = Ide::canales(aparato, canales, ajuste, sata, concesion);
    let mut diario = Some(diario);
    let crear = |_, chip: Ide, primera, paso| {
        // Lo anotado hasta aquí queda con el primer canal.
        let suyo = diario.take().unwrap_or_else(|| Diario::nuevo(&format!("{} canal {}", nombre, chip.canal())));
        Servidor::numerado(chip, suyo, primera, paso)
    };
    Ok(Box::new(Reparto::nuevo(&nombre, chips, &avisos, AVISO_CANAL, crear)?))
}
