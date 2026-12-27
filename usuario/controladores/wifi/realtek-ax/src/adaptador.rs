//! Toma el aparato. Hoy llega hasta aquí: enciende el chip, lee la memoria de
//! fábrica, carga el firmware, prepara el MAC, carga las tablas de la banda base
//! y la radio, sintoniza un canal (8852B y 8852BT) y lo vuelve a apagar. El
//! camino de datos no está escrito, así que no ofrece interfaz de red y dice
//! hasta dónde llegó.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::familias::wifi::{Ancho, Banda, Canal, ControladorWifi};
use controlador::fallo::{Causa, Con, Fallo};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Firmware};
use realtek_wifi::{Regs, Via};

use crate::archivo::Archivo;
use crate::chip::{Chip, Parametros};
use crate::transporte::{self, Bus};
use crate::ordenes::Ordenes;
use crate::sintonia::{Ajuste, Sintonia, Sintonizador};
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
    sintonizado: bool,
}

/// Enciende, lee, carga y prepara. Deja el chip apagado salga como salga.
fn reconocer(r: &mut Regs<Bus>, par: &Parametros, archivo: &Archivo) -> Result<Visto, Fallo> {
    let chip = par.chip;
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
    let imagen = archivo.elegir(corte, matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b))?;

    let resultado = (|| -> Result<Visto, Fallo> {
        encendido::encender(r, chip, corte, None).con("encender el MAC")?;
        // La memoria de fábrica se lee antes de cargar: no necesita firmware.
        let fabrica = efuse::leer(r, par, corte)?;
        descarga::cargar(r, par, corte, &imagen).con("cargar el firmware")?;
        mac::iniciar(r, chip, corte).con("preparar el MAC")?;
        let mut ordenes = Ordenes::default();
        ordenes.ajustar_descarga(r, par)?;
        banda_base::encender(r, par, archivo, &mut ordenes, fabrica.rfe, corte).con("encender la radio")?;
        let sintonizado = matches!(chip, Chip::R8852b | Chip::R8852bt);
        if sintonizado {
            let capacidades = |d: u32| {
                let i = (d as usize).checked_sub(par.phycap_dir);
                i.and_then(|i| fabrica.capacidades.get(i)).copied().unwrap_or(0xff)
            };
            let ajuste = Ajuste::nuevo(fabrica.ganancia_rx, capacidades);
            let sintonizador = Sintonizador::nuevo(r, archivo, ajuste, fabrica.rfe, corte)?;
            let primero = Canal { banda: Banda::G2, primario: 2412, ancho: Ancho::M20, centro: 2412, ..Canal::default() };
            sintonizador.sintonizar(r, chip, &Sintonia::de(&primero)?, &mut ordenes, false).con("sintonizar el canal 1")?;
        }
        Ok(Visto {
            sintonizado,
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
        AparatoModulo::Pci(a) => transporte::pcie(a, chip)?,
        AparatoModulo::Usb(a) => transporte::usb(a, avisos)?,
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("{} no llega por el bus {}", par.nombre, otro.bus()))),
    };
    let via = bus.via();
    let mut regs = Regs::nuevo(Box::new(bus));
    let v = reconocer(&mut regs, par, &archivo)?;
    let m = v.mac;
    let resumen = format!(
        "{} corte {} por {}, placa {:#04x}, país {}{}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, arranque {}: el firmware {} arrancó, el MAC quedó preparado y las tablas de radio cargadas",
        par.nombre,
        v.corte,
        if via == Via::Usb { "USB" } else { "PCIe" },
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
    let falta = if v.sintonizado {
        "se sintonizó el canal 1; las calibraciones de la radio y el envío y la recepción de este chip no están escritos"
    } else {
        "la sintonía de canales y el envío y la recepción de este chip no están escritos"
    };
    Err(Fallo::nuevo(Causa::NoSoportado, format!("{resumen}; {falta}")))
}
