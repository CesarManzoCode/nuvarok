//! Módulo de las Wi-Fi de Broadcom con la radio gobernada por el equipo
//! (SoftMAC): el núcleo 802.11 «d11» con su microcódigo y las capas físicas G
//! con la radio 2050 (BCM4306, 4311, 4318, 4320 y parientes), LP de
//! revisiones 0 y 1 con la radio 2062 (BCM4312), N de revisiones 1 y 2 con la
//! radio 2055 (BCM4321) y de 3 a 6 con la
//! radio 2056 (BCM43224, 43225 y parientes), LCN con la radio 2064 (BCM4313) y
//! HT con la radio 2059 (BCM4331).
//!
//! Los chips con otra capa física (B, N desde la revisión 7 o LP desde la 2) se
//! reconocen y se rechazan diciendo cuál llevan: esas capas no están escritas.

#![no_std]
#![no_main]

extern crate alloc;

mod agregacion;
mod arranque;
mod broadcom;
mod claves;
mod d11;
mod dma;
mod firmware;
mod fisica;
mod pio;
mod placa;
mod punto;
mod sprom;
mod trafico;
mod trama;

use alloc::boxed::Box;
use alloc::format;

use biblioteca::interfaz::ModoInterrupcion;
use broadcom_bus::{Chip, nucleo};
use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::pci::Vectores;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

use crate::broadcom::Broadcom;
use crate::d11::{D11, VERSION_FISICA};
use crate::firmware::{Imagenes, TIPO_G, TIPO_HT, TIPO_LCN, TIPO_LP, TIPO_N};
use crate::trama::Radio;
use crate::fisica::Placa;
use crate::fisica::g::PlacaG;
use crate::fisica::ht::PlacaHt;
use crate::fisica::lcn::PlacaLcn;
use crate::fisica::lp::PlacaLp;
use crate::fisica::n::PlacaN;
use crate::placa::Tarjeta;

const BRCM: u16 = 0x14e4;
/// Fabricante y modelo de la placa, en la configuración PCI.
const CFG_SUBSISTEMA: u32 = 0x2C;

controlador::modulo! {
    nombre: "ctl-wifi-broadcom-smac",
    familia: Wifi,
    reglas: &[
        Regla::pci(BRCM, 0x4301),
        Regla::pci(BRCM, 0x4306),
        Regla::pci(BRCM, 0x4307),
        Regla::pci(BRCM, 0x4311),
        Regla::pci(BRCM, 0x4312),
        Regla::pci(BRCM, 0x4313),
        Regla::pci(BRCM, 0x4315),
        Regla::pci(BRCM, 0x4318),
        Regla::pci(BRCM, 0x4319),
        Regla::pci(BRCM, 0x4320),
        Regla::pci(BRCM, 0x4321),
        Regla::pci(BRCM, 0x4322),
        Regla::pci(BRCM, 0x4324),
        Regla::pci(BRCM, 0x4325),
        Regla::pci(BRCM, 0x4328),
        Regla::pci(BRCM, 0x4329),
        Regla::pci(BRCM, 0x432b),
        Regla::pci(BRCM, 0x432c),
        Regla::pci(BRCM, 0x4331),
        Regla::pci(BRCM, 0x4350),
        Regla::pci(BRCM, 0x4351),
        Regla::pci(BRCM, 0x4353),
        Regla::pci(BRCM, 0x4357),
        Regla::pci(BRCM, 0x4727),
        Regla::pci(BRCM, 0x0576),
        Regla::pci(BRCM, 43222),
        Regla::pci(BRCM, 43224),
    ],
    firmware: &["brcm/bcm43xx-0.fw", "brcm/bcm43xx_hdr-0.fw", "b43/*.fw"],
    iniciar: iniciar,
}

fn nombre_de_la_capa(tipo: u16) -> &'static str {
    match tipo {
        0 => "A",
        1 => "B",
        4 => "N",
        5 => "LP",
        7 => "HT",
        8 => "LCN",
        _ => "desconocida",
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("Broadcom SoftMAC solo va por PCI y PCIe"));
    };
    let t = Tarjeta::nueva(aparato)?;
    // Las de plano de fondo antiguo no contestan con el cristal apagado; en las
    // de bus AI las patillas del cristal no existen.
    let chip = match Chip::reconocer(&t) {
        Ok(chip) => chip,
        Err(_) => {
            t.cristal(true)?;
            Chip::reconocer(&t)?
        }
    };
    if chip.sb {
        t.cristal(true)?;
    } else {
        t.es_ai();
    }
    let nombre = format!("Broadcom {}", chip.nombre());
    diario.anotar(format!("{nombre} rev {}, bus {}", chip.rev, if chip.sb { "SB" } else { "AI" }));
    let Some(radio) = chip.nucleo(nucleo::RADIO) else {
        return Err(Fallo::protocolo(format!("{nombre}: no tiene núcleo 802.11")));
    };
    placa::iniciar_pmu(&t, &chip)?;
    t.poner_casa(radio.base)?;
    let encapsulado = match chip.nucleo(nucleo::COMUN) {
        Some(cc) => ((t.de_nucleo(cc, 0)? >> 20) & 0x0F) as u8,
        None => 0,
    };
    let comun = placa::Comun::nuevo(&t, &chip)?;
    let subsistema = t.configuracion(CFG_SUBSISTEMA)?;
    let d = D11::nuevo(t, chip, radio);

    // La capa física se mira primero: de ella depende todo lo demás.
    d.reiniciar_nucleo(true)?;
    let version = d.r16(VERSION_FISICA);
    let tipo = (version >> 8) & 0x0F;
    d.tipo_fisica.set(tipo);
    d.rev_fisica.set(version & 0xFF);
    let sprom = if d.chip.sb { sprom::leer(&d.t)? } else { sprom::del_chip(&d.t, &d.chip)? };
    if sprom.mac == [0; 6] || sprom.mac[0] & 1 != 0 {
        return Err(Fallo::protocolo(format!("{nombre}: la SPROM no trae una dirección válida")));
    }
    let datos = match tipo {
        TIPO_G => Placa::G(PlacaG {
            fabricante: subsistema as u16,
            modelo: (subsistema >> 16) as u16,
            revision: sprom.revision_de_placa,
            chip: d.chip.id,
            encapsulado,
            banderas: sprom.banderas,
            japon: sprom.pais == 5,
            pa: sprom.pa,
            tssi_reposo: sprom.tssi_reposo,
            potencia_maxima: sprom.potencia_maxima,
        }),
        TIPO_HT => Placa::Ht(PlacaHt::de(&sprom)?),
        TIPO_LCN => Placa::Lcn(PlacaLcn::de(&sprom)?),
        TIPO_LP => Placa::Lp(PlacaLp::de(&sprom, (subsistema >> 16) as u16)?),
        TIPO_N => Placa::N(PlacaN::de(&sprom, (subsistema >> 16) as u16)?),
        _ => {
            let _ = d.apagar_nucleo();
            return Err(Fallo::no_soportado(&format!(
                "{nombre}: lleva la capa física {} (núcleo 802.11 rev {}), que no está escrita",
                nombre_de_la_capa(tipo),
                d.rev()
            )));
        }
    };
    // Comprueba la revisión de la capa y la radio antes de pedir nada más.
    let fisica = datos.crear(&d)?;
    diario.anotar(fisica.describir());
    let radio_de_envio = Radio {
        n: fisica.es_n(),
        segunda: fisica.segunda_palabra(),
        lcn: fisica.es_lcn(),
        cadenas: fisica.cadenas(),
        antena: trama::FISICA_ANTENA_AUTO,
    };
    d.apagar_nucleo()?;
    d.t.cristal(false)?;

    let imagenes = Imagenes::leer(&firmware, d.rev(), tipo)?;
    diario.anotar(format!("firmware: {}", imagenes.nombres.join(", ")));
    let vectores = Vectores::pedir_de(&d.t.aparato, &avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])?;
    diario.anotar(format!("interrupciones: {}", vectores.nombre()));
    Ok(Box::new(Broadcom::nuevo(d, comun, datos, sprom, imagenes, vectores, avisos, diario, radio_de_envio)))
}
