//! Lo que la placa declara del conector en ACPI (`_DSD`, con los nombres del
//! enlace de `usb-connector`), convertido en la configuración de la máquina de
//! políticas. Lo que no está declarado se toma por lo más seguro: solo
//! sumidero, 5 V y 500 mA.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Valor};
use usb_pd::pdo::{self, Pdo, Perfil};
use usb_pd::{Config, Rp, vdm};

fn texto(acpi: &dyn AparatoAcpi, nombre: &str) -> Option<String> {
    match acpi.propiedad(nombre) {
        Ok(Some(Valor::Texto(t))) => Some(t),
        _ => None,
    }
}

fn enteros(acpi: &dyn AparatoAcpi, nombre: &str) -> Vec<u32> {
    match acpi.propiedad(nombre) {
        Ok(Some(Valor::Paquete(p))) => {
            p.iter().take(11).filter_map(|v| if let Valor::Entero(n) = v { u32::try_from(*n).ok() } else { None }).collect()
        }
        Ok(Some(Valor::Entero(n))) => u32::try_from(n).ok().into_iter().collect(),
        _ => Vec::new(),
    }
}

fn perfil_de(pdos: &[u32], necesarios_uw: u32) -> Perfil {
    let mut p = Perfil::seguro();
    let mut escalones = [(0u32, 0u32); 11];
    let (mut mv_max, mut ma_max, mut mw_max, mut programable, mut i) = (5_000, 0, 0, false, 0);
    for &crudo in pdos {
        let clase = Pdo::leer(crudo);
        let Some((_, mv, ma, mw)) = clase.margen() else { continue };
        if mv > 48_000 || ma == 0 || i >= escalones.len() {
            continue;
        }
        let ma = ma.min(5_000);
        escalones[i] = (mv, ma);
        i += 1;
        mv_max = mv_max.max(mv);
        ma_max = ma_max.max(ma);
        mw_max = mw_max.max(mw.min(240_000));
        programable |= clase.programable();
    }
    if i != 0 {
        p = Perfil { mv_max, ma_max, mw_max, mw_necesarios: necesarios_uw / 1000, programable, comunica_usb: true, escalones };
    }
    p
}

/// La configuración de un puerto. `puede_fuente`: el chip sabe encender VBUS.
/// Devuelve además lo que se encontró, para el diario.
pub fn configuracion(acpi: Option<&dyn AparatoAcpi>, puede_fuente: bool) -> (Config, String) {
    let mut conf = Config {
        perfil: Perfil::seguro(),
        fuente: Vec::new(),
        rp_fuente: Rp::Usb,
        doble_energia: false,
        doble_datos: true,
        // Sin conmutador de video en el chip, DisplayPort solo si se pide.
        dp_pines: vdm::pines::C | vdm::pines::D,
        dp_automatico: false,
        tbt: false,
        usb4: false,
    };
    let Some(acpi) = acpi else {
        return (conf, String::from("sin aparato de ACPI: solo sumidero a 5 V y 500 mA"));
    };
    let sumidero = enteros(acpi, "sink-pdos");
    let necesarios = enteros(acpi, "op-sink-microwatt").first().copied().unwrap_or(0);
    conf.perfil = perfil_de(&sumidero, necesarios);
    let rol = texto(acpi, "power-role");
    let declarados = enteros(acpi, "source-pdos");
    // Como fuente solo 5 V: ningún controlador de aquí sabe subir VBUS.
    let mut ma = declarados
        .iter()
        .filter_map(|&v| match Pdo::leer(v) {
            Pdo::Fija { mv: 5_000, ma, .. } => Some(ma.min(3_000)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    if ma == 0 && matches!(rol.as_deref(), Some("source" | "dual")) {
        ma = pdo::SEGURO_MA;
    }
    if puede_fuente && ma != 0 && rol.as_deref() != Some("sink") {
        conf.doble_energia = rol.as_deref() != Some("source");
        conf.rp_fuente = match ma {
            3_000.. => Rp::Amp30,
            1_500.. => Rp::Amp15,
            _ => Rp::Usb,
        };
        let mut banderas = pdo::bandera::COMUNICA_USB | pdo::bandera::DOBLE_DATOS;
        if conf.doble_energia {
            banderas |= pdo::bandera::DOBLE_ENERGIA;
        }
        conf.fuente = alloc::vec![Pdo::fija(5_000, ma, banderas)];
    }
    conf.doble_datos = !matches!(texto(acpi, "data-role").as_deref(), Some("host" | "device"));
    let resumen = alloc::format!(
        "declarado: sumidero hasta {} mV, {} mA y {} mW{}; fuente {}; doble papel de energía {}",
        conf.perfil.mv_max,
        conf.perfil.ma_max,
        conf.perfil.mw_max,
        if sumidero.is_empty() { " (sin sink-pdos: lo seguro)" } else { "" },
        if conf.fuente.is_empty() { String::from("no") } else { alloc::format!("5 V y {} mA", ma) },
        if conf.doble_energia { "sí" } else { "no" },
    );
    (conf, resumen)
}
