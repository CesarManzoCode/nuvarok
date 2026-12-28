//! Los paneles que además de por PS/2 se leen por el SMBus del chipset, donde dan
//! más dedos y más informes. El ACPI no los nombra ahí: se los reconoce por los
//! identificadores de su puntero PS/2 y por lo que contestan en su dirección.
//! Solo se lee; el paso de PS/2 a SMBus lo hace el controlador del 8042.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Recurso;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::remoto::Compuerta;
use controlador::{Causa, Fallo};

const PLAZO_MS: u32 = 100;
const VELOCIDAD: u32 = 100_000;

/// Los nombres del ACPI de un puntero PS/2.
const PUNTEROS_PS2: [&str; 8] = ["PNP0F03", "PNP0F0B", "PNP0F0E", "PNP0F12", "PNP0F13", "PNP0F19", "PNP0F1C", "SYN0801"];

/// Los Synaptics que se sabe que atienden RMI4 por SMBus. Fuera queda LEN0036,
/// que en una revisión de placa lo anuncia y no funciona.
const SYNAPTICS: &[&str] = &[
    "LEN0017", "LEN0018", "LEN0019", "LEN0023", "LEN002A", "LEN002B", "LEN002C", "LEN002D", "LEN002E", "LEN0033",
    "LEN0034", "LEN0035", "LEN0037", "LEN0038", "LEN0039", "LEN0041", "LEN0042", "LEN0045", "LEN0046", "LEN0047",
    "LEN0048", "LEN0049", "LEN004a", "LEN005b", "LEN005e", "LEN006c", "LEN007a", "LEN0071", "LEN0072", "LEN0073",
    "LEN0091", "LEN0092", "LEN0093", "LEN0096", "LEN0097", "LEN0099", "LEN009b", "LEN0402", "LEN040f", "LEN0411",
    "LEN2000", "LEN2001", "LEN2002", "LEN2003", "LEN2004", "LEN2005", "LEN2006", "LEN2007", "LEN2008", "LEN2009",
    "LEN200A", "LEN200B", "LEN200f", "LEN2044", "LEN2054", "LEN2055", "LEN2058", "LEN2068", "LEN205b", "DLL0597",
    "DLL060d", "SYN1221", "SYN3003", "SYN3015", "SYN3052", "SYN3221", "SYN323d", "SYN3257", "TOS01f6", "TOS0213",
];

/// Un panel hallado: su dirección y con qué nombres se publican él y su relevo.
pub(crate) struct Panel {
    pub direccion: u16,
    pub nombre: &'static str,
    pub relevo: &'static str,
}

/// El fabricante y el nombre del equipo según su SMBIOS, para las
/// particularidades de cada modelo. Los Lifebook B-2130 solo se nombran por su
/// placa.
pub(crate) fn equipo(recursos: &[(String, Recurso)]) -> Option<(String, String)> {
    let recurso = &recursos.iter().find(|(n, _)| n == crate::thunderbolt::RECURSO_ACPI)?.1;
    let e = controlador::smbios::leer(&recurso.smbios().ok()?);
    let producto = if e.placa == "ZEPHYR" { e.placa } else { e.producto };
    (!producto.is_empty()).then_some((e.fabricante, producto))
}

/// Con lo que se publica el nombre del equipo: no lleva a ningún aparato.
pub(crate) struct SinBus;

impl BusI2c for SinBus {
    fn nombre(&self) -> String {
        String::from("equipo")
    }

    fn velocidad_maxima(&self) -> u32 {
        VELOCIDAD
    }

    fn tramo_maximo(&self) -> usize {
        0
    }

    fn transferir(&self, _: u16, _: bool, _: u32, _: &mut [Tramo<'_>], _: u32) -> Result<(), Fallo> {
        Err(Fallo::nuevo(Causa::NoSoportado, "el nombre del equipo no tiene aparato detrás"))
    }

    fn recuperar(&self) -> Result<(), Fallo> {
        Ok(())
    }
}

fn leer(bus: &dyn BusI2c, compuerta: &Compuerta, direccion: u16, registro: u8, destino: &mut [u8]) -> bool {
    compuerta.pasar().is_ok()
        && bus.transferir(direccion, false, VELOCIDAD, &mut [Tramo::Escribir(&[registro]), Tramo::Leer(destino)], PLAZO_MS).is_ok()
}

/// Si esos identificadores son de un puntero PS/2.
pub(crate) fn es_puntero(ids: &[String]) -> bool {
    ids.iter().any(|i| PUNTEROS_PS2.iter().any(|p| i.eq_ignore_ascii_case(p)))
}

/// El panel que contesta en ese SMBus para el puntero con esos identificadores.
/// `ocupadas`: las direcciones que el ACPI declara de otro.
pub(crate) fn hallar(bus: &dyn BusI2c, compuerta: &Compuerta, punteros: &[Vec<String>], ocupadas: &[u16]) -> Option<Panel> {
    let synaptics = punteros.iter().flatten().any(|i| SYNAPTICS.iter().any(|s| i.eq_ignore_ascii_case(s)));
    if synaptics {
        // La versión de su protocolo RMI por SMBus.
        let mut version = [0u8];
        return (!ocupadas.contains(&0x2c) && leer(bus, compuerta, 0x2c, 0xfd, &mut version))
            .then_some(Panel { direccion: 0x2c, nombre: "synaptics-smbus", relevo: "ps2-relevo-synaptics" });
    }
    if punteros.is_empty() || ocupadas.contains(&0x15) {
        return None;
    }
    // Un Elan se delata solo: su saludo es un bloque de cinco 0x55.
    let mut saludo = [0u8; 6];
    (leer(bus, compuerta, 0x15, 0xa7, &mut saludo) && saludo == [5, 0x55, 0x55, 0x55, 0x55, 0x55])
        .then_some(Panel { direccion: 0x15, nombre: "elan-smbus", relevo: "ps2-relevo-elan" })
}
