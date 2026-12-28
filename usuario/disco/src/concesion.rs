//! Los puertos fijos y las interrupciones ISA de un canal IDE en modo compatible,
//! que no están en ningún BAR. Se conceden esos y ninguno más, a un módulo que el catálogo también tiene
//! como `pci-puertos` (`controlador::buses::concesion`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato};
use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::{Concesion, PciConcedido};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::almacenamiento::Almacenamiento;
use controlador::modulo::Familia;
use controlador::remoto::acpi::Puertos;
use controlador::{AparatoModulo, Causa, Con, Fallo, Identidad};
use nv::interfaz::PlataformaInterrupcion;
use nv::manija::Interrupcion;
use nv::sinc::Mutex;
use nv::{Aparato, Memoria, Recurso, eprintln};

use crate::{RECURSO_ACPI, RECURSO_INTERRUPCIONES, RECURSO_PUERTOS};

const BUS: &str = "pci-puertos";
/// Clase y subclase de un controlador IDE.
const IDE: (u8, u8) = (0x01, 0x01);
/// Los registros de órdenes y el de control de cada canal.
const COMPATIBLE: [(u16, u16); 4] = [(0x1f0, 8), (0x3f6, 1), (0x170, 8), (0x376, 1)];

/// La interrupción ISA de cada canal.
const IRQ: [u8; 2] = [14, 15];

pub struct Concesionario {
    puertos: Recurso,
    interrupciones: Option<Recurso>,
    /// La línea a la que va cada una de `IRQ`.
    lineas: [u32; IRQ.len()],
    administrador: Administrador,
    /// Cuántos usan cada rango de `COMPATIBLE`: el núcleo no lleva la cuenta.
    usos: Mutex<[u32; COMPATIBLE.len()]>,
}

impl Concesionario {
    /// `None` si no hay con qué conceder los puertos.
    pub fn nuevo(mut recursos: Vec<(String, Recurso)>, administrador: impl FnOnce() -> Option<Administrador>) -> Option<Arc<Concesionario>> {
        let mut sacar = |nombre: &str| recursos.iter().position(|(n, _)| n == nombre).map(|i| recursos.swap_remove(i).1);
        let puertos = sacar(RECURSO_PUERTOS)?;
        let interrupciones = sacar(RECURSO_INTERRUPCIONES);
        // Este recurso se cierra aquí: solo hacía falta la tabla.
        let lineas = lineas(sacar(RECURSO_ACPI).as_ref());
        Some(Arc::new(Concesionario { puertos, interrupciones, lineas, administrador: administrador()?, usos: Mutex::new([0; COMPATIBLE.len()]) }))
    }

    /// Si a esa función hay que darle los puertos: el `modulo` que le toca los
    /// sabe recibir.
    pub fn toca(catalogo: &Catalogo, e: &EntradaAparato, modulo: &str) -> Result<bool, Fallo> {
        if (e.clase, e.subclase) != IDE {
            return Ok(false);
        }
        let id = Identidad::otro(BUS, &[&format!("{:04x}:{:04x}", e.fabricante, e.aparato)]);
        Ok(catalogo.candidatos(&id)?.iter().any(|c| c.familia == Almacenamiento::NOMBRE && c.modulo == modulo))
    }

    /// La función con quien le concede sus puertos, como la recibe el módulo.
    pub fn unir(self: Arc<Self>, aparato: Aparato) -> AparatoModulo {
        let conexion = PciConcedido { aparato, concesion: Box::new(Puerta(self)) };
        AparatoModulo::Otro { bus: String::from(BUS), conexion: Box::new(conexion) }
    }
}

/// A qué línea del IOAPIC va cada IRQ ISA: la de su mismo número salvo que la
/// tabla MADT diga otra (ACPI 6.5, 5.2.12.5).
fn lineas(acpi: Option<&Recurso>) -> [u32; IRQ.len()] {
    let mut l = IRQ.map(u32::from);
    let tabla = match acpi.map(|a| a.acpi_tabla(b"APIC", 0)) {
        Some(Ok(t)) => t,
        Some(Err(e)) => {
            eprintln!("disco: no se pudo leer la tabla MADT: {} ({:?}); las interrupciones de los IDE se toman por su número", e.nombre(), e);
            return l;
        }
        None => return l,
    };
    // Tras el encabezado (36), la dirección del APIC local y las banderas.
    let mut resto = tabla.get(44..).unwrap_or(&[]);
    while let [tipo, largo, ..] = *resto {
        let Some(entrada) = resto.get(..usize::from(largo)).filter(|e| e.len() >= 2) else { break };
        if let (2, [_, _, 0, irq, a, b, c, d, ..]) = (tipo, entrada)
            && let Some(k) = IRQ.iter().position(|i| i == irq)
        {
            l[k] = u32::from_le_bytes([*a, *b, *c, *d]);
        }
        resto = &resto[entrada.len()..];
    }
    l
}

struct Puerta(Arc<Concesionario>);

/// Un rango en uso; al soltarse el último se deshabilita.
struct Uso {
    de: Arc<Concesionario>,
    cual: usize,
}

impl Drop for Uso {
    fn drop(&mut self) {
        let mut usos = self.de.usos.tomar();
        usos[self.cual] = usos[self.cual].saturating_sub(1);
        if usos[self.cual] == 0 {
            let (base, cantidad) = COMPATIBLE[self.cual];
            let _ = self.de.puertos.puertos_es(base, u32::from(cantidad), false);
        }
    }
}

impl Concesion for Puerta {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        let cual = COMPATIBLE.iter().position(|r| *r == (base, cantidad)).ok_or_else(|| {
            Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: no son los de un canal IDE compatible", cantidad, base))
        })?;
        {
            let mut usos = self.0.usos.tomar();
            if usos[cual] == 0 {
                self.0.puertos.puertos_es(base, u32::from(cantidad), true).con("PuertosEs")?;
            }
            usos[cual] = usos[cual].saturating_add(1);
        }
        let uso = Uso { de: Arc::clone(&self.0), cual };
        // SEGURIDAD: quedaron habilitados y `uso` los mantiene así.
        Ok(Box::new(unsafe { Puertos::habilitados(base, cantidad, Box::new(uso)) }))
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes de memoria desde {:#x}: a un IDE no se le concede memoria", largo, base)))
    }

    fn interrupcion_isa(&self, irq: u8) -> Result<Interrupcion, Fallo> {
        let Some(k) = IRQ.iter().position(|i| *i == irq) else {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("la interrupción ISA {} no es la de un canal IDE compatible", irq)));
        };
        let Some(recurso) = self.0.interrupciones.as_ref() else {
            return Err(Fallo::no_soportado("conceder interrupciones sin su recurso"));
        };
        // Disparo y polaridad en cero: los que diga el firmware.
        let pedido = PlataformaInterrupcion { tipo: 0, numero: self.0.lineas[k], ..PlataformaInterrupcion::default() };
        Interrupcion::plataforma(recurso, &pedido).con(&format!("InterrupcionPlataforma({})", pedido.numero))
    }

    fn hay_pci(&self, fabricante: u16, aparato: u16) -> Result<bool, Fallo> {
        let (lista, _): (Vec<EntradaAparato>, u64) = self.0.administrador.listar().con("administrador: LISTAR")?;
        Ok(lista.iter().any(|e| e.es_pci() && (e.fabricante, e.aparato) == (fabricante, aparato)))
    }
}
