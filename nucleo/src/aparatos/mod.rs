//! Aparatos: PCI Express, IOMMU, interrupciones, DMA, puertos de E/S y
//! pantalla del firmware, para entregarlos a manejadores de modo usuario.
//!
//! La base no maneja aparatos: los reparte. Enumera el árbol PCI, lo aísla
//! con la IOMMU (todo bloqueado hasta que se entregue), y entrega a quien
//! tenga el recurso `Aparatos` cada función con su configuración, sus BAR
//! como memoria física, sus interrupciones como objetos y un dominio de DMA
//! propio. Los aparatos que solo describe ACPI se entregan en `acpi`. Lo que se
//! conecta después del arranque entra al registro igual que
//! lo demás (`caliente`). Ver `docs/declaraciones/aparatos.md`.

pub mod acpi;
pub mod aparato;
pub mod aspm;
pub mod caliente;
pub mod clases;
pub mod dma;
pub mod ecam;
pub mod despertar;
mod enumeracion;
pub mod errores_pcie;
mod firmware;
pub mod grupos;
pub mod interrupcion;
pub mod iommu;
pub mod msi;
pub mod pantalla;
pub mod pci;
pub mod presencia;
pub mod puertos;
mod ranuras;
pub mod redimension;
mod registro;
mod reparto;
pub mod virtuales;

use alloc::vec::Vec;

use comun::llamadas::{Error, InfoAparato, InfoBar, SIN_PADRE};

pub use acpi::AparatoAcpi;
pub use aparato::Aparato;
pub use dma::{DominioDma, FijacionDma};
pub use interrupcion::InterrupcionUsuario;

use grupos::Grupo;
use pci::{Direccion, Funcion, Tamano, TipoBar};
use crate::sinc::Una;

/// Se puso cuando la enumeración del arranque quedó publicada.
static INICIADO: Una<()> = Una::new();

/// Las funciones presentes o retiradas, en orden de índice (cada puente antes
/// de lo que cuelga de él). Sin las idas (ver `registro`). No toma candados.
pub fn funciones() -> impl Iterator<Item = &'static Funcion> + Clone {
    registro::todas().filter(|f| !f.ida())
}

/// La función de índice `indice`, que es suyo para siempre (aunque se vaya).
pub fn funcion(indice: usize) -> Option<&'static Funcion> {
    registro::funcion(indice)
}

/// Índice de la función con esa dirección.
pub fn buscar(d: Direccion) -> Option<usize> {
    registro::en(d).map(|f| f.indice)
}

/// La función con DeviceID `id` del segmento. Se puede llamar desde una
/// interrupción (no toma candados).
pub fn funcion_por_id(segmento: u16, id: u16) -> Option<&'static Funcion> {
    registro::en(Direccion::desde_id(segmento, id))
}

/// El grupo de aislamiento `numero`.
pub fn grupo(numero: u32) -> Option<&'static Grupo> {
    registro::grupo(numero)
}

/// Inicia la pieza. Va después de ACPI (tablas, AML y `\_PIC(1)`), la
/// memoria, la IDT, el APIC, los IOAPIC, el reloj, las tareas y las CPU
/// secundarias, y antes del primer programa. No duerme. Lo que falla en el
/// hardware se registra y se sigue con lo que haya: sin MCFG no hay aparatos
/// PCI; sin IVRS ni DMAR, los aparatos hacen DMA sin aislamiento. Solo falla si ya
/// se había iniciado.
pub fn iniciar() -> Result<(), Error> {
    if INICIADO.esta_iniciada() {
        return Err(Error::EstadoIncorrecto);
    }
    let regiones = ecam::iniciar();
    let mut lista = if regiones == 0 {
        crate::aviso!("aparatos: la MCFG no tiene regiones ECAM; no hay aparatos PCI");
        Vec::new()
    } else {
        enumeracion::enumerar()
    };
    aspm::iniciar(&lista.iter().collect::<Vec<_>>());
    grupos::habilitar_acs(&lista);
    for f in lista.iter_mut() {
        f.del_sistema = es_del_sistema(f);
    }
    firmware::quitar_controladores(&lista);
    let preparacion = iommu::preparar(&mut lista);
    let calculados = match grupos::calcular(&mut lista) {
        Ok(cantidad) => cantidad,
        Err(e) => {
            crate::error!("aparatos: no se pudieron calcular los grupos de aislamiento ({:?}); no se entrega ningún aparato", e);
            for f in lista.iter_mut() {
                f.del_sistema = true;
            }
            0
        }
    };
    for _ in 0..calculados {
        registro::grupo_nuevo()?;
    }
    for f in lista {
        if registro::en(f.direccion).is_some() {
            crate::error!("aparatos: la función {} apareció dos veces en la enumeración", f.direccion);
        }
        registro::publicar(f)?;
    }
    if INICIADO.iniciar(()).is_err() {
        return Err(Error::EstadoIncorrecto);
    }
    if let Some(p) = preparacion {
        iommu::iniciar(p);
    }
    let vectores = interrupcion::iniciar();
    puertos::iniciar();
    for f in funciones() {
        registrar(f);
        // La configuración con la que vuelve si se va y regresa.
        f.guardar_config();
    }
    if let Err(e) = caliente::iniciar() {
        crate::error!("aparatos: sin vigilancia de presencia ({:?}): no se verá lo que aparezca o desaparezca", e);
    }
    crate::info!(
        "aparatos: {} funciones PCI en {} grupos; {} vectores para interrupciones de programas",
        funciones().count(),
        registro::cantidad_grupos(),
        vectores
    );
    Ok(())
}

/// Vuelve a quitarle al firmware los controladores USB (traspaso de
/// BIOS a sistema operativo). Para el núcleo restaurado desde una imagen de
/// hibernación: el firmware que arrancó antes de restaurarlo los tomó otra vez.
pub fn quitar_controladores_del_firmware() {
    firmware::quitar_controladores(funciones());
}

/// Revisa, después de restaurar una imagen de hibernación, que el firmware
/// del arranque que la restauró dejó cada función como la conocía el
/// núcleo: los números de bus de cada puente y la dirección de cada BAR
/// asignado. Un BAR distinto se vuelve a escribir con la dirección conocida
/// (los programas tienen mapeada esa); un puente con otros buses no se puede
/// arreglar sin mover todo lo de abajo y se informa como error. Devuelve
/// (BAR reescritos, puentes distintos).
/// También vuelve a encender la decodificación de memoria y de puertos que
/// corresponde a sus BAR (`Funcion::decodificacion_necesaria`, bits del
/// núcleo en el registro de comando): sin ella el programa que maneja el
/// aparato lee todo unos en su BAR aunque la dirección sea la de siempre.
pub fn revisar_tras_restaurar() -> (usize, usize) {
    // Lo que repartió el núcleo no lo conoce el firmware: antes que nada.
    caliente::reponer_tardias();
    let mut reescritos = 0;
    let mut puentes = 0;
    for f in funciones() {
        if f.ausente() || f.virtual_de.is_some() {
            continue;
        }
        if f.leer16(pci::reg::FABRICANTE) == 0xFFFF {
            crate::error!("aparatos: {} no responde después de restaurar la imagen", f.direccion);
            continue;
        }
        if let Some((secundario, subordinado)) = f.buses_puente() {
            let s = f.leer8(pci::reg::BUS_SECUNDARIO);
            let u = f.leer8(pci::reg::BUS_SUBORDINADO);
            if (s, u) != (secundario, subordinado) {
                crate::error!(
                    "aparatos: el puente {} quedó con buses {}..{} y el núcleo lo conocía con {}..{}; lo de abajo puede no responder",
                    f.direccion,
                    s,
                    u,
                    secundario,
                    subordinado
                );
                puentes += 1;
            }
        }
        for (k, b) in f.bars()[..f.cantidad_bars()].iter().enumerate() {
            if !b.asignado() {
                continue;
            }
            let registro = Funcion::registro_bar(k);
            let bajo = u64::from(f.leer32(registro));
            let actual = match b.tipo {
                TipoBar::Es => bajo & !0b11,
                TipoBar::Memoria32 => bajo & !0xF,
                TipoBar::Memoria64 => (bajo & !0xF) | (u64::from(f.leer32(registro + 4)) << 32),
                TipoBar::Ninguno | TipoBar::Superior => continue,
            };
            if actual != b.direccion {
                crate::aviso!(
                    "aparatos: {} BAR{} quedó en {:#x}; se vuelve a {:#x}",
                    f.direccion,
                    k,
                    actual,
                    b.direccion
                );
                pci::escribir_bar(f.direccion, k, b);
                reescritos += 1;
            }
        }
        // La decodificación va después de los BAR: encenderla con un BAR
        // distinto pondría el aparato en una dirección que no es la suya.
        let necesaria = f.decodificacion_necesaria();
        let comando_actual = f.leer16(pci::reg::COMANDO);
        if comando_actual & necesaria != necesaria {
            crate::aviso!(
                "aparatos: {} quedó con el comando {:#06x} y sus BAR piden {:#06x}; se vuelve a encender la decodificación",
                f.direccion,
                comando_actual,
                necesaria
            );
            f.modificar16(pci::reg::COMANDO, 0, necesaria);
        }
    }
    (reescritos, puentes)
}

/// Infraestructura que nunca se entrega: puentes (del anfitrión, ISA, PCI a
/// PCI, CardBus) y la IOMMU.
fn es_del_sistema(f: &Funcion) -> bool {
    f.tipo_cabecera != 0
        || (f.clase == 0x06 && matches!(f.subclase, 0x00 | 0x01))
        || (f.clase == 0x08 && f.subclase == 0x06)
        || f.caps.iommu
}

/// Escribe en el registro del núcleo lo que se sabe de una función.
fn registrar(f: &Funcion) {
    crate::info!(
        "pci {} {:04x}:{:04x} {} ({:02x}:{:02x}:{:02x}) rev {:02x}, grupo {}{}{}",
        f.direccion,
        f.fabricante,
        f.aparato,
        f.nombre_clase(),
        f.clase,
        f.subclase,
        f.interfaz,
        f.revision,
        f.grupo,
        match f.unidad_iommu.and_then(iommu::unidad) {
            Some(u) => alloc::format!(", IOMMU {}", u + 1),
            None => alloc::string::String::from(", sin IOMMU"),
        },
        if f.del_sistema { ", del sistema" } else { "" }
    );
    for (k, b) in f.bars()[..f.cantidad_bars()].iter().enumerate() {
        let tipo = match b.tipo {
            TipoBar::Memoria32 => "memoria 32",
            TipoBar::Memoria64 => "memoria 64",
            TipoBar::Es => "E/S",
            TipoBar::Ninguno | TipoBar::Superior => continue,
        };
        crate::info!(
            "    BAR{} {}{} en {:#x} ({}){}",
            k,
            tipo,
            if b.precargable { " precargable" } else { "" },
            b.direccion,
            Tamano(b.tamano),
            if b.direccion == 0 { ", sin asignar" } else { "" }
        );
    }
    let mut interrupciones = alloc::string::String::new();
    if f.pin != 0 {
        let pin = match f.pin {
            1..=4 => char::from(b'A' + f.pin - 1),
            _ => '?',
        };
        match f.intx {
            Some(l) => interrupciones.push_str(&alloc::format!(
                " INT{} → GSI {} ({}, activa {})",
                pin,
                l.gsi,
                if l.nivel { "nivel" } else { "flanco" },
                if l.baja { "baja" } else { "alta" }
            )),
            None => interrupciones.push_str(&alloc::format!(" INT{} sin ruta", pin)),
        }
    }
    if f.caps.msi.is_some() {
        interrupciones.push_str(&alloc::format!(" MSI ×{}", f.caps.msi_vectores));
    }
    if f.caps.msix.is_some() {
        interrupciones.push_str(&alloc::format!(" MSI-X ×{}", f.caps.msix_vectores));
    }
    if !interrupciones.is_empty() {
        crate::info!("    interrupciones:{}", interrupciones);
    }
    if f.id_solicitante != f.direccion.id_aparato() {
        crate::info!(
            "    la IOMMU lo ve como {}",
            Direccion::desde_id(f.direccion.segmento, f.id_solicitante)
        );
    }
}

/// `InfoAparato` de la función que está en el lugar `posicion` de `funciones`.
pub fn info(posicion: usize) -> Option<InfoAparato> {
    let f = funciones().nth(posicion)?;
    let mut bars = [InfoBar::default(); 6];
    for (k, b) in f.bars()[..f.cantidad_bars()].iter().enumerate() {
        bars[k] = InfoBar {
            direccion: b.direccion,
            tamano: b.tamano,
            tipo: b.tipo_interfaz(),
            precargable: u8::from(b.precargable),
            _relleno: [0; 6],
        };
    }
    let (entregado, retirado) = {
        let est = f.estado.lock();
        (est.entregado, est.retirado)
    };
    Some(InfoAparato {
        direccion: f.direccion.empacada(),
        fabricante: f.fabricante,
        aparato: f.aparato,
        clase: f.clase,
        subclase: f.subclase,
        interfaz: f.interfaz,
        revision: f.revision,
        subsistema_fabricante: f.subsistema_fabricante,
        subsistema: f.subsistema,
        bars,
        vectores_msi: if f.caps.msi.is_some() { f.caps.msi_vectores } else { 0 },
        vectores_msix: if f.caps.msix.is_some() { f.caps.msix_vectores } else { 0 },
        entregado: u8::from(entregado),
        pin_interrupcion: f.pin,
        retirado: u8::from(retirado),
        _relleno: 0,
        iommu: f.unidad_iommu.and_then(iommu::unidad).map_or(0, |u| u as u32 + 1),
        grupo: f.grupo,
        padre: f.padre.and_then(funcion).map_or(SIN_PADRE, |p| p.direccion.empacada()),
    })
}
