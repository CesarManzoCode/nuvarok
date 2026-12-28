//! Toma el aparato. Los 8852A, 8852B, 8852BT y 8851B ofrecen interfaz (estación,
//! punto de acceso o monitor). Los demás ax se encienden, se cargan y se preparan para
//! comprobarlos, y se vuelven a apagar diciendo hasta dónde llegaron.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::familias::wifi::ControladorWifi;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Firmware};
use realtek_wifi::{Regs, Via};

use crate::archivo::{Archivo, Imagen};
use crate::chip::{Chip, Parametros};
use crate::transporte::{self, Bus};
use crate::ordenes::Ordenes;
use crate::efuse::Fabrica;
use crate::radio::Radio;
use crate::{banda_base, descarga, efuse, encendido, mac};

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

struct Visto {
    version: String,
    mac: [u8; 6],
    rfe: u8,
    pais: [u8; 2],
    corte: u8,
    arranque_seguro: bool,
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

/// Lee la memoria de fábrica con el MAC encendido y lo deja apagado.
fn leer_fabrica(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<Fabrica, Fallo> {
    let chip = par.chip;
    let resultado = encendido::encender(r, chip, corte, None)
        .con("encender el MAC")
        .and_then(|()| efuse::leer(r, par, corte));
    let apagado = encendido::apagar(r, chip, corte);
    let fabrica = resultado?;
    apagado?;
    Ok(fabrica)
}

/// Para los chips sin interfaz de red: enciende, lee, carga y prepara, y deja el
/// chip apagado salga como salga.
fn reconocer(r: &mut Regs<Bus>, par: &Parametros, archivo: &Archivo, corte: u8, imagen: &Imagen) -> Result<Visto, Fallo> {
    let chip = par.chip;
    let resultado = (|| -> Result<Visto, Fallo> {
        encendido::encender(r, chip, corte, None).con("encender el MAC")?;
        // La memoria de fábrica se lee antes de cargar: no necesita firmware.
        let fabrica = efuse::leer(r, par, corte)?;
        descarga::cargar(r, par, corte, imagen).con("cargar el firmware")?;
        mac::iniciar(r, chip, corte).con("preparar el MAC")?;
        let mut ordenes = Ordenes::default();
        ordenes.ajustar_descarga(r, par)?;
        banda_base::encender(r, par, archivo, &mut ordenes, fabrica.rfe, corte).con("encender la radio")?;
        Ok(Visto {
            version: imagen.version.clone(),
            mac: fabrica.mac,
            rfe: fabrica.rfe,
            pais: fabrica.pais,
            corte,
            arranque_seguro: fabrica.arranque_seguro,
        })
    })();
    Bus::parar(r, chip);
    let apagado = encendido::apagar(r, chip, corte);
    let visto = resultado?;
    apagado?;
    Ok(visto)
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware: archivos, mut diario, .. } = contexto;
    let chip = Chip::de_dato(dato).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "regla sin chip"))?;
    let par = chip.parametros();
    if chip.es_be() {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("{}: el aparato se reconoce, pero el encendido y la carga de los chips 802.11be no están escritos", par.nombre),
        ));
    }
    let archivo = pedir_firmware(&archivos, par)?;
    let bus = match aparato {
        AparatoModulo::Pci(a) => transporte::pcie(a, chip, &avisos)?,
        AparatoModulo::Usb(a) => transporte::usb(a, avisos)?,
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("{} no llega por el bus {}", par.nombre, otro.bus()))),
    };
    let via = if bus.via() == Via::Usb { "USB" } else { "PCIe" };
    let mut regs = Regs::nuevo(Box::new(bus));
    let corte = leer_corte(&mut regs, chip)?;
    let imagen = imagen_de(&archivo, chip, corte)?;

    // Los que se saben sintonizar ofrecen la interfaz.
    if matches!(chip, Chip::R8852a | Chip::R8852b | Chip::R8852bt | Chip::R8851b) {
        let fabrica = leer_fabrica(&mut regs, par, corte)?;
        let m = fabrica.mac;
        diario.anotar(format!(
            "{} corte {} por {}, placa {:#04x}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, firmware {}",
            par.nombre, corte, via, fabrica.rfe, m[0], m[1], m[2], m[3], m[4], m[5], imagen.version,
        ));
        return Ok(Box::new(Radio::nueva(regs, par, archivo, imagen, fabrica, corte, diario.lineas().to_vec())));
    }

    let v = reconocer(&mut regs, par, &archivo, corte, &imagen)?;
    let m = v.mac;
    let resumen = format!(
        "{} corte {} por {}, placa {:#04x}, país {}{}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, arranque {}: el firmware {} arrancó, el MAC quedó preparado y las tablas de radio cargadas",
        par.nombre,
        v.corte,
        via,
        v.rfe,
        char::from(v.pais[0]).escape_default(),
        char::from(v.pais[1]).escape_default(),
        m[0],
        m[1],
        m[2],
        m[3],
        m[4],
        m[5],
        if v.arranque_seguro { "seguro" } else { "normal" },
        v.version,
    );
    diario.anotar(resumen.clone());
    Err(Fallo::nuevo(
        Causa::NoSoportado,
        format!("{resumen}; la sintonía de canales y el envío y la recepción de este chip no están escritos"),
    ))
}
