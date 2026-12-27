//! Por UART H4: QCA2066 y QCA6390. Se le bajan el parche y los ajustes en
//! trozos con órdenes de fabricante, con la línea ya a la velocidad alta.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::h4::H4;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{
    Adaptador, Preparado, leer_direccion, mandar, orden, reiniciar_y_leer_version, texto_direccion,
};
use controlador::buses::serie::PuertoSerie;
use controlador::espera::pausa_ms;
use controlador::familias::bluetooth::ControladorBluetooth;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};

/// La orden de fabricante y sus subórdenes.
const EDL: u16 = 0xfc00;
const BAJAR: u8 = 0x1e;
const VERSION: u8 = 0x19;
const PLACA: u8 = 0x23;
const BAUDIOS: u16 = 0xfc48;
const REGISTRO_PROPIO: u16 = 0xfc17;
/// Datos que caben en una orden de bajada.
const TROZO: usize = 243;
const RAPIDA: u32 = 3_000_000;
/// El código de 3 Mbaud, para la orden y para los ajustes.
const CODIGO_RAPIDA: u8 = 14;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Qca2066,
    Qca6390,
}

struct Soc {
    /// El número de ROM que llevan los nombres de archivo.
    rom: u8,
    soc: u32,
}

fn version(e: &mut Vigilado<H4>) -> Result<Soc, Fallo> {
    // Vuelve: suborden, un byte, producto, parche, ROM y SoC.
    let r = orden(e, EDL, &[VERSION], 2000).map_err(|f| f.en("leer la versión"))?;
    let [VERSION, _, _, _, _, _, _, _, r0, r1, s0, s1, s2, s3, ..] = r.as_slice() else {
        return Err(Fallo::protocolo(format!("la versión llegó como {r:02x?}")));
    };
    let soc = u32::from_le_bytes([*s0, *s1, *s2, *s3]);
    let junto = (soc << 16) | u32::from(u16::from_le_bytes([*r0, *r1]));
    let rom = (((junto & 0x0f00) >> 4) | (junto & 0x000f)) as u8;
    Ok(Soc { rom, soc })
}

fn placa(e: &mut Vigilado<H4>) -> Result<u16, Fallo> {
    let r = orden(e, EDL, &[PLACA], 2000).map_err(|f| f.en("leer la placa"))?;
    match r.as_slice() {
        [PLACA, _, alto, bajo, ..] => Ok((u16::from(*alto) << 8) | u16::from(*bajo)),
        _ => Err(Fallo::protocolo(format!("la placa llegó como {r:02x?}"))),
    }
}

/// Baja un archivo. `modo` 1 y 3 dicen que el chip no contesta los trozos
/// intermedios.
fn bajar(e: &mut Vigilado<H4>, datos: &[u8], modo: u8) -> Result<(), Fallo> {
    let trozos = datos.chunks(TROZO).count();
    for (i, trozo) in datos.chunks(TROZO).enumerate() {
        let mut p = Vec::with_capacity(2 + trozo.len());
        p.extend_from_slice(&[BAJAR, u8::try_from(trozo.len()).unwrap_or(0)]);
        p.extend_from_slice(trozo);
        let ultimo = i + 1 == trozos;
        if !ultimo && matches!(modo, 1 | 3) {
            mandar(e, EDL, &p)?;
        } else {
            orden(e, EDL, &p, 3000).map_err(|f| f.en(&format!("el trozo {i} de {trozos}")))?;
        }
    }
    Ok(())
}

/// Si el parche dice que no contesta cada trozo (byte de modo de su cabecera).
fn modo_de_parche(datos: &[u8]) -> u8 {
    // Cabecera TLV de 4 bytes y, dentro, dos largos, formato y firma.
    match datos {
        [1, ..] => datos.get(14).copied().unwrap_or(0),
        _ => 0,
    }
}

/// Deja los ajustes como los usa este equipo: la velocidad de la línea, y sin
/// el sueño en banda ni el sueño profundo, que el transporte H4 no lleva.
fn ajustar(datos: &mut [u8]) {
    let Some(tipo) = datos.first().copied() else { return };
    let inicio = if tipo == 4 { 4 } else { 0 };
    let Some(&[t, l0, l1, l2]) = datos.get(inicio..inicio + 4) else { return };
    if t != 2 {
        return;
    }
    let largo = usize::from(l0) | (usize::from(l1) << 8) | (usize::from(l2) << 16);
    let fin = datos.len().min((inicio + 4).saturating_add(largo));
    let mut en = inicio + 4;
    // Cada etiqueta: número, largo, ocho bytes reservados y datos.
    while let Some(&[e0, e1, n0, n1]) = datos.get(en..en + 4) {
        let etiqueta = u16::from_le_bytes([e0, e1]);
        let cuanto = usize::from(u16::from_le_bytes([n0, n1]));
        let desde = en + 12;
        let Some(hasta) = desde.checked_add(cuanto).filter(|&h| h <= fin) else { return };
        let Some(valor) = datos.get_mut(desde..hasta) else { return };
        match (etiqueta, valor) {
            (17, [primero, velocidad, ..]) => {
                *primero &= !0x80;
                *velocidad = CODIGO_RAPIDA;
            }
            (27, [primero, ..]) => *primero &= !0x01,
            _ => {}
        }
        en = hasta;
    }
}

fn nombre_ajustes(chip: Chip, soc: &Soc, placa: u16) -> String {
    let rom = soc.rom;
    match chip {
        Chip::Qca6390 => format!("qca/htnv{rom:02x}.bin"),
        Chip::Qca2066 => {
            // Los fabricados por GlobalFoundries llevan una g.
            let g = if soc.soc & 0xff00 == 0x1200 { "g" } else { "" };
            if placa == 0 || placa == 0xffff {
                format!("qca/hpnv{rom:02x}{g}.bin")
            } else {
                format!("qca/hpnv{rom:02x}{g}.{placa:02x}")
            }
        }
    }
}

fn velocidad(e: &mut Vigilado<H4>, baudios: u32) -> Result<(), Fallo> {
    e.enlace().fijar_baudios(baudios)
}

fn preparar(
    e: &mut Vigilado<H4>,
    diario: &mut Diario,
    firmware: &Firmware,
    chip: Chip,
) -> Result<Preparado, Fallo> {
    velocidad(e, 115_200)?;
    // Recién encendido habla a 115200; si ya se preparó, sigue rápido.
    let mut lento = true;
    let soc = match version(e) {
        Ok(v) => v,
        Err(primero) => {
            velocidad(e, RAPIDA)?;
            lento = false;
            version(e).map_err(|_| primero)?
        }
    };
    diario.anotar(format!("SoC {:#x}, ROM {:#04x}", soc.soc, soc.rom));
    if lento {
        mandar(e, BAUDIOS, &[CODIGO_RAPIDA])?;
        pausa_ms(if chip == Chip::Qca2066 { 20 } else { 300 });
        velocidad(e, RAPIDA)?;
    }
    let raiz = match chip {
        Chip::Qca2066 => "hpbtfw",
        Chip::Qca6390 => "htbtfw",
    };
    let nombre = format!("qca/{raiz}{:02x}.tlv", soc.rom);
    let parche = firmware.leer(&nombre)?;
    bajar(e, &parche, modo_de_parche(&parche)).map_err(|f| f.en(&nombre))?;
    diario.anotar(nombre);
    pausa_ms(10);

    let placa = if chip == Chip::Qca2066 { placa(e)? } else { 0 };
    let nombre = nombre_ajustes(chip, &soc, placa);
    // Sin archivo propio de la placa vale el general.
    let general = match nombre.rsplit_once('.') {
        Some((raiz, _)) => format!("{raiz}.bin"),
        None => nombre.clone(),
    };
    let (usado, mut ajustes) = firmware.primero(&[&nombre, &general])?;
    ajustar(&mut ajustes);
    bajar(e, &ajustes, 0).map_err(|f| f.en(usado))?;
    diario.anotar(String::from(usado));
    // El registro propio del chip manda sucesos que nadie lee.
    orden(e, REGISTRO_PROPIO, &[0x14, 0x00], 2000).map_err(|f| f.en("apagar el registro del chip"))?;
    let v = reiniciar_y_leer_version(e).map_err(|f| f.en("después de bajar el firmware"))?;
    match leer_direccion(e) {
        Ok([0, 0, 0, 0, 0, 0]) => diario.avisar("el chip no tiene dirección propia grabada"),
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
    let nombre = match chip {
        Chip::Qca2066 => "QCA2066",
        Chip::Qca6390 => "QCA6390",
    };
    Ok(Preparado { chip: format!("Qualcomm {nombre} (Bluetooth {})", v.bluetooth()), ajustes: Vec::new() })
}

pub fn abrir(
    puerto: Box<dyn PuertoSerie>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
    chip: Chip,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let enlace = Vigilado::nuevo(H4::abrir(puerto, avisos, 115_200)?, crate::volcado::vigia());
    let adaptador = Adaptador::nuevo(
        enlace,
        diario,
        Box::new(move |e: &mut Vigilado<H4>, d: &mut Diario| preparar(e, d, &firmware, chip)),
    )?;
    Ok(Box::new(adaptador))
}
