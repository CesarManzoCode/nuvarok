//! Toma el aparato. Los chips 802.11ax y el 8922A ofrecen la interfaz
//! (estación, punto de acceso o monitor); el 8922D se reconoce y no se anuncia
//! como radio.

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::ControladorWifi;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Firmware};
use realtek_wifi::{Regs, Via};

use crate::archivo::{Archivo, Imagen};
use crate::chip::{Chip, Parametros};
use crate::transporte::{self, Bus};
use crate::efuse::Fabrica;
use crate::radio::Radio;
use crate::{be, efuse, encendido};

/// El archivo de firmware más nuevo que esté instalado.
fn pedir_firmware(archivos: &Firmware, par: &Parametros) -> Result<Archivo, Fallo> {
    let mut ultimo = Fallo::nuevo(Causa::Ausente, "el chip no tiene firmware");
    for nombre in par.firmware {
        match archivos.leer(nombre) {
            Ok(datos) => return Archivo::nuevo(datos),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}

/// El corte del chip (la revisión del silicio).
fn leer_corte(r: &mut Regs<Bus>, chip: Chip) -> Result<u8, Fallo> {
    let version = r.l32(0x00f0);
    r.comprobar("leer la versión del chip")?;
    if version == u32::MAX {
        return Err(Fallo::nuevo(Causa::Ausente, "el chip no responde"));
    }
    let mut corte = ((version >> 12) & 0x0f) as u8;
    // En el 8852A los primeros cortes se distinguen por un registro que el
    // primero no tiene.
    if chip == Chip::R8852a && corte <= 1 {
        corte = if r.l32(0x02d0) == 0xdead_beef { 0 } else { 1 };
    }
    Ok(corte)
}

fn imagen_de(archivo: &Archivo, chip: Chip, corte: u8) -> Result<Imagen, Fallo> {
    archivo.elegir(corte, matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b))
}

/// Lee la memoria de fábrica con el MAC encendido y lo deja apagado. Contesta
/// además el corte del silicio, que en los 802.11be manda el de la memoria.
fn leer_fabrica(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<(Fabrica, u8), Fallo> {
    let chip = par.chip;
    let resultado = encendido::encender(r, chip, corte, None).con("encender el MAC").and_then(|()| {
        if chip.es_be() {
            be::efuse::leer(r, par, corte).map(|(f, escrito)| (f, escrito.unwrap_or(corte)))
        } else {
            efuse::leer(r, par, corte).map(|f| (f, corte))
        }
    });
    let apagado = encendido::apagar(r, chip, corte);
    let fabrica = resultado?;
    apagado?;
    Ok(fabrica)
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware: archivos, mut diario, .. } = contexto;
    let chip = Chip::de_dato(dato).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "regla sin chip"))?;
    let par = chip.parametros();
    if chip == Chip::R8922d {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("{}: el aparato se reconoce, pero el controlador de este chip no está escrito", par.nombre),
        ));
    }
    let archivo = pedir_firmware(&archivos, par)?;
    let bus = match aparato {
        AparatoModulo::Pci(a) => transporte::pcie(a, chip, &avisos)?,
        AparatoModulo::Usb(a) => transporte::usb(a, avisos)?,
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("{} no llega por el bus {}", par.nombre, otro.bus()))),
    };
    if chip.es_be() && bus.via() == Via::Usb {
        return Err(Fallo::no_soportado("el 8922A por USB"));
    }
    let via = if bus.via() == Via::Usb { "USB" } else { "PCIe" };
    let mut regs = Regs::nuevo(Box::new(bus));
    let corte = leer_corte(&mut regs, chip)?;
    let (fabrica, corte) = leer_fabrica(&mut regs, par, corte)?;
    let imagen = imagen_de(&archivo, chip, corte)?;
    let m = fabrica.mac;
    diario.anotar(format!(
        "{} corte {} por {}, placa {:#04x}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, firmware {}",
        par.nombre, corte, via, fabrica.rfe, m[0], m[1], m[2], m[3], m[4], m[5], imagen.version,
    ));
    let mut radio = Radio::nueva(regs, par, archivo, imagen, fabrica, corte, diario.lineas().to_vec());
    radio.preguntar_alcance();
    Ok(Box::new(radio))
}
