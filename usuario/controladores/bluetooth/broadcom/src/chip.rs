//! La preparación: identificar, parchear y ajustar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::h4::H4;
use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::{
    Enlace, Preparado, Version, leer_direccion, orden, reiniciar_y_leer_version, texto_direccion,
};
use controlador::buses::gpio::LineaGpio;
use controlador::espera::pausa_ms;
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};

pub const LENTA: u32 = 115_200;
const RAPIDA: u32 = 3_000_000;

const CARGADOR: u16 = 0xfc2e;
const PRODUCTO_USB: u16 = 0xfc5a;
const BAUDIOS: u16 = 0xfc18;
const FIJAR_DIRECCION: u16 = 0xfc01;
const LEER_PCM: u16 = 0xfc1d;
const ESCRIBIR_PCM: u16 = 0xfc1c;
/// El destino de la voz que la lleva por HCI.
const VOZ_POR_HCI: u8 = 1;

/// Los nombres de los chips por `lmp_subver`, según por dónde cuelgan.
const POR_USB: &[(u16, &str)] = &[
    (0x2105, "BCM20703A1"), (0x210b, "BCM43142A0"), (0x2112, "BCM4314A0"), (0x2118, "BCM20702A0"),
    (0x2126, "BCM4335A0"), (0x220e, "BCM20702A1"), (0x230f, "BCM4356A2"), (0x4106, "BCM4335B0"),
    (0x410e, "BCM20702B0"), (0x6109, "BCM4335C0"), (0x610c, "BCM4354"), (0x6607, "BCM4350C5"),
];
const POR_SERIE: &[(u16, &str)] = &[
    (0x1111, "BCM4362A2"), (0x2119, "BCM4373A0"), (0x2122, "BCM4343A0"), (0x2128, "BCM4384A0"),
    (0x2209, "BCM43430A1"), (0x220e, "BCM20702A1"), (0x230f, "BCM4356A2"), (0x2310, "BCM4343A2"),
    (0x2409, "BCM4356A3"), (0x3032, "BCM4364B3"), (0x305b, "BCM4364B3"), (0x4103, "BCM4330B1"),
    (0x4106, "BCM4335A0"), (0x410c, "BCM43430B0"), (0x410d, "BCM4334B0"), (0x410e, "BCM43341B0"),
    (0x4119, "BCM4384B0"), (0x4204, "BCM2076B1"), (0x420d, "BCM4349B1"), (0x420e, "BCM4349B1"),
    (0x4217, "BCM4329B1"), (0x4406, "BCM4324B3"), (0x4606, "BCM4324B5"), (0x6106, "BCM4359C0"),
    (0x6109, "BCM4335C0"), (0x610c, "BCM4354"), (0x6119, "BCM4345C0"), (0x6606, "BCM4345C5"),
];

/// Las direcciones de fábrica de chips a los que no se les grabó la suya, con el
/// byte menos significativo primero.
const SIN_DIRECCION: [[u8; 6]; 12] = [
    [0x00, 0xa0, 0x02, 0x70, 0x20, 0x00],
    [0x00, 0x00, 0xa0, 0x02, 0x70, 0x20],
    [0x79, 0x56, 0x00, 0xa0, 0x76, 0x20],
    [0x00, 0x00, 0x00, 0xb3, 0x24, 0x43],
    [0x00, 0x00, 0x00, 0xb1, 0x30, 0x43],
    [0x00, 0x00, 0x00, 0xb0, 0x34, 0x43],
    [0xac, 0x1f, 0x00, 0xc0, 0x45, 0x43],
    [0xac, 0x1f, 0x00, 0xc5, 0x45, 0x43],
    [0xac, 0x1f, 0x12, 0xa0, 0x43, 0x43],
    [0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa],
    [0xac, 0x1f, 0x00, 0x1b, 0x34, 0x43],
    [0x93, 0x76, 0x00, 0xb0, 0x84, 0x43],
];

/// Apaga y enciende el chip: vuelve a 115200 sin parche.
pub fn reencender(despertar: &dyn LineaGpio, encender: &dyn LineaGpio) -> Result<(), Fallo> {
    encender.escribir(false)?;
    despertar.escribir(false)?;
    pausa_ms(120);
    encender.escribir(true)?;
    despertar.escribir(true)?;
    pausa_ms(120);
    Ok(())
}

fn identificar<E: Enlace>(e: &mut E) -> Result<Version, Fallo> {
    let v = reiniciar_y_leer_version(e)?;
    // El reinicio tarda en completarse por dentro.
    pausa_ms(100);
    Ok(v)
}

fn nombre_de(tabla: &[(u16, &'static str)], subversion: u16) -> Option<&'static str> {
    tabla.iter().find(|(s, _)| *s == subversion).map(|(_, n)| *n)
}

/// El parche: órdenes HCI una tras otra (código, largo y parámetros).
fn parchear<E: Enlace>(e: &mut E, datos: &[u8]) -> Result<(), Fallo> {
    orden(e, CARGADOR, &[], 2000).map_err(|f| f.en("entrar al cargador"))?;
    pausa_ms(50);
    let mut resto = datos;
    while let [c0, c1, largo, tras @ ..] = resto {
        let codigo = u16::from_le_bytes([*c0, *c1]);
        let Some(parametros) = tras.get(..usize::from(*largo)) else {
            return Err(Fallo::protocolo(format!("el parche está cortado en la orden {codigo:#06x}")));
        };
        orden(e, codigo, parametros, 3000).map_err(|f| f.en("parchear"))?;
        resto = tras.get(parametros.len()..).unwrap_or_default();
    }
    // La última orden lanza lo cargado.
    pausa_ms(250);
    Ok(())
}

/// Busca el parche entre `nombres` y lo sube. Sin archivo, el chip sigue con lo
/// de su ROM y se dice qué faltó.
fn cargar<E: Enlace>(e: &mut E, diario: &mut Diario, firmware: &Firmware, nombres: &[String]) -> Result<bool, Fallo> {
    let nombres: Vec<&str> = nombres.iter().map(String::as_str).collect();
    match firmware.primero(&nombres) {
        Ok((nombre, datos)) => {
            parchear(e, &datos).map_err(|f| f.en(nombre))?;
            diario.anotar(format!("parche {nombre}"));
            Ok(true)
        }
        Err(f) => {
            diario.avisar(format!("el chip sigue sin parche: {f}"));
            Ok(false)
        }
    }
}

fn terminar<E: Enlace>(
    e: &mut E,
    diario: &mut Diario,
    chip: &str,
    parchado: bool,
    direccion: Option<[u8; 6]>,
) -> Result<Preparado, Fallo> {
    let v = if parchado { identificar(e).map_err(|f| f.en("después del parche"))? } else { identificar(e)? };
    if let Some(d) = direccion {
        orden(e, FIJAR_DIRECCION, &d, 2000).map_err(|f| f.en("fijar la dirección"))?;
    }
    match leer_direccion(e) {
        Ok(d) if d == [0; 6] || SIN_DIRECCION.contains(&d) => {
            diario.avisar(format!("el chip no tiene dirección propia: usa la de fábrica {}", texto_direccion(d)));
        }
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
    Ok(Preparado {
        chip: format!("Broadcom {chip} (Bluetooth {}, parche {})", v.bluetooth(), v.revision & 0x0fff),
        ajustes: Vec::new(),
    })
}

pub fn sin_parche(e: &mut Usb, diario: &mut Diario) -> Result<Preparado, Fallo> {
    terminar(e, diario, "de Apple", false, None)
}

pub fn usb(e: &mut Usb, diario: &mut Diario, firmware: &Firmware) -> Result<Preparado, Fallo> {
    let v = identificar(e)?;
    let chip = nombre_de(POR_USB, v.subversion);
    let p = orden(e, PRODUCTO_USB, &[], 2000).map_err(|f| f.en("leer el producto"))?;
    let [v0, v1, p0, p1, ..] = p.as_slice() else {
        return Err(Fallo::protocolo(format!("el producto llegó como {p:02x?}")));
    };
    let (vid, pid) = (u16::from_le_bytes([*v0, *v1]), u16::from_le_bytes([*p0, *p1]));
    let mut nombres = Vec::new();
    if let Some(chip) = chip {
        nombres.push(format!("brcm/{chip}-{vid:04x}-{pid:04x}.hcd"));
    }
    nombres.push(format!("brcm/BCM-{vid:04x}-{pid:04x}.hcd"));
    let parchado = cargar(e, diario, firmware, &nombres)?;
    terminar(e, diario, chip.unwrap_or("sin nombre conocido"), parchado, None)
}

pub fn serie(
    e: &mut H4,
    diario: &mut Diario,
    firmware: &Firmware,
    direccion: Option<[u8; 6]>,
) -> Result<Preparado, Fallo> {
    e.fijar_baudios(LENTA)?;
    // Sin líneas para reencenderlo puede seguir rápido de la vez anterior.
    let v = match identificar(e) {
        Ok(v) => v,
        Err(primero) => {
            e.fijar_baudios(RAPIDA)?;
            identificar(e).map_err(|_| primero)?
        }
    };
    let chip = nombre_de(POR_SERIE, v.subversion);
    let mut nombres = Vec::new();
    if let Some(chip) = chip {
        nombres.push(format!("brcm/{chip}.hcd"));
    }
    nombres.push(String::from("brcm/BCM.hcd"));
    let parchado = cargar(e, diario, firmware, &nombres)?;
    if parchado {
        // Lo lanzado vuelve a la velocidad inicial.
        e.fijar_baudios(LENTA)?;
        identificar(e).map_err(|f| f.en("después del parche"))?;
    }
    // Dos ceros y la velocidad.
    let mut p = [0u8; 6];
    p[2..].copy_from_slice(&RAPIDA.to_le_bytes());
    orden(e, BAUDIOS, &p, 2000).map_err(|f| f.en("cambiar la velocidad del chip"))?;
    e.fijar_baudios(RAPIDA)?;
    // La voz sale de fábrica por las patas de audio: se trae a HCI.
    let pcm = orden(e, LEER_PCM, &[], 2000).and_then(|r| match r.as_slice() {
        [_, a, b, c, d, ..] => orden(e, ESCRIBIR_PCM, &[VOZ_POR_HCI, *a, *b, *c, *d], 2000),
        _ => Err(Fallo::protocolo("los parámetros de la voz llegaron cortos")),
    });
    if let Err(f) = pcm {
        diario.avisar(format!("la voz queda por las patas de audio del chip: {f}"));
    }
    terminar(e, diario, chip.unwrap_or("sin nombre conocido"), parchado, direccion)
}
