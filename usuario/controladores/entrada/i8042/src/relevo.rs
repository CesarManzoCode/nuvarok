//! El relevo de PS/2 a SMBus. Cuando `buses` halla por el SMBus del chipset el
//! panel que también está en el puerto auxiliar, lo publica dos veces: una para
//! el controlador que lo leerá por ahí y otra para esta parte, que comprueba
//! que contesta y hace callar al puerto PS/2. Mientras esta parte viva, el panel
//! es del otro; si no contesta o se va, el puerto sigue o vuelve por PS/2.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use biblioteca::interfaz::Paquete;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::Comun;
use controlador::familias::entrada::{Cambios, ControladorEntrada, InfoAparato, Reanudacion, Salida};
use controlador::Fallo;

use crate::irq12;

/// Con este número llega al controlador principal.
pub const AVISO_RELEVO: u32 = 4;
/// Los números de las reglas, que son también los bits de `MARCAS`.
pub const SYNAPTICS: usize = 1;
pub const ELAN: usize = 2;
/// El de la regla por la que llega el nombre del equipo.
pub const EQUIPO: u64 = 3;

/// Qué paneles están tomados por el SMBus.
pub static MARCAS: AtomicUsize = AtomicUsize::new(0);

const PLAZO_MS: u32 = 200;
/// Synaptics: la versión del protocolo RMI por SMBus.
const VERSION_RMI: u8 = 0xfd;
/// Elan: el saludo, un bloque de cinco 0x55.
const SALUDO_ELAN: u8 = 0xa7;

/// Si ese puntero PS/2 es de una de las marcas tomadas.
pub fn tomado(nombre: &str) -> bool {
    let marcas = MARCAS.load(Ordering::Relaxed);
    (marcas & SYNAPTICS != 0 && nombre.contains("Synaptics")) || (marcas & ELAN != 0 && nombre.contains("Elan"))
}

struct Relevo {
    aparato: Box<dyn AparatoI2c>,
    marca: usize,
}

fn comprobar(aparato: &dyn AparatoI2c, marca: usize) -> Result<(), Fallo> {
    if marca == SYNAPTICS {
        aparato.leer_registro(VERSION_RMI, PLAZO_MS)?;
    } else {
        let saludo = aparato.leer_bloque(SALUDO_ELAN, PLAZO_MS)?;
        if saludo.as_slice() != [0x55; 5] {
            return Err(Fallo::protocolo(format!("el panel Elan por SMBus no saluda: {:02x?}", saludo)));
        }
    }
    Ok(())
}

fn avisar() {
    if let Some(principal) = irq12::PRINCIPAL.tomar().as_ref() {
        // Si el aviso se pierde, el principal lo ve en su siguiente consulta.
        let _ = principal.avisar(AVISO_RELEVO, [0; 4]);
    }
}

pub fn iniciar(aparato: Box<dyn AparatoI2c>, marca: u64) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let marca = if marca == SYNAPTICS as u64 { SYNAPTICS } else { ELAN };
    comprobar(&*aparato, marca)?;
    MARCAS.fetch_or(marca, Ordering::Relaxed);
    avisar();
    Ok(Box::new(Relevo { aparato, marca }))
}

/// `textos`: los de su identidad, que tras el primero llevan fabricante y nombre.
pub fn iniciar_equipo(aparato: Box<dyn AparatoI2c>, textos: &[String]) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let texto = |n: usize| textos.get(n).and_then(|t| t.strip_prefix("i2c/")).map(String::from).unwrap_or_default();
    *irq12::EQUIPO.tomar() = Some((texto(1), texto(2)));
    if let Some(principal) = irq12::PRINCIPAL.tomar().as_ref()
        && let Err(f) = principal.avisar(irq12::AVISO_IDENTIFICADORES, [0; 4])
    {
        return Err(f);
    }
    Ok(Box::new(Relevo { aparato, marca: 0 }))
}

impl Comun for Relevo {
    fn describir(&self) -> String {
        match irq12::EQUIPO.tomar().as_ref() {
            Some((fabricante, producto)) if self.marca == 0 => format!("equipo del 8042: {} {}", fabricante, producto),
            _ => format!("relevo de PS/2 a SMBus del panel en {:#04x}", self.aparato.direccion()),
        }
    }

    fn diario(&self) -> Vec<String> {
        Vec::new()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion::default())
    }
}

impl ControladorEntrada for Relevo {
    fn aparatos(&self) -> Vec<InfoAparato> {
        Vec::new()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, _salida: &mut Salida) -> Cambios {
        Cambios::default()
    }
}

impl Drop for Relevo {
    fn drop(&mut self) {
        if self.marca != 0 {
            MARCAS.fetch_and(!self.marca, Ordering::Relaxed);
            avisar();
        }
    }
}
