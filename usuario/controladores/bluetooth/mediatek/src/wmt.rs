//! Las órdenes WMT (van en la orden de fabricante 0xfc6f y vuelven en el
//! suceso 0xe4) y la bajada del firmware, iguales en todos los transportes.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::vigilado::{Vigia, Vigilia};
use bluetooth_transporte::{Enlace, esperar_paquete, leer_direccion, mandar, orden, texto_direccion};
use controlador::espera::pausa_ms;
use controlador::familias::bluetooth::TipoHci;
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};

pub const ORDEN: u16 = 0xfc6f;
pub const SUCESO: u8 = 0xe4;

const PARCHE: u8 = 0x01;
const DESPERTAR: u8 = 0x03;
const FUNCION: u8 = 0x06;
pub const REGISTRO: u8 = 0x08;
const SEMAFORO: u8 = 0x17;
const BAJO_CONSUMO: u16 = 0xfc7a;

/// Posición de un trozo de parche en su serie.
const PRIMERO: u8 = 1;
const SIGUIENTE: u8 = 2;
const ULTIMO: u8 = 3;
/// Datos que caben en un trozo.
const TROZO: usize = 250;

/// Un enlace que sabe traer la respuesta de una orden WMT.
pub trait Canal: Enlace {
    /// Manda la orden y devuelve el suceso entero (código, largo y cuerpo).
    fn wmt(&mut self, parametros: &[u8]) -> Result<Vec<u8>, Fallo>;
}

/// Los parámetros: sentido, operación, largo, bandera y datos.
fn parametros(operacion: u8, bandera: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    let largo = u16::try_from(datos.len().saturating_add(1))
        .ok()
        .filter(|_| datos.len() <= TROZO)
        .ok_or_else(|| Fallo::protocolo("una orden WMT demasiado larga"))?;
    let mut p = Vec::with_capacity(5 + datos.len());
    p.extend_from_slice(&[1, operacion]);
    p.extend_from_slice(&largo.to_le_bytes());
    p.push(bandera);
    p.extend_from_slice(datos);
    Ok(p)
}

/// Manda una orden WMT y comprueba que la respuesta sea suya.
pub fn pedir<C: Canal>(c: &mut C, operacion: u8, bandera: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    let suceso = c.wmt(&parametros(operacion, bandera, datos)?)?;
    match suceso.as_slice() {
        [SUCESO, _, _, o, _, _, _, ..] if *o == operacion => Ok(suceso),
        _ => Err(Fallo::protocolo(format!("a la orden WMT {operacion:#04x} contestó {suceso:02x?}"))),
    }
}

/// La bandera de la respuesta, que en las bajadas dice cómo va.
fn bandera(suceso: &[u8]) -> u8 {
    suceso.get(6).copied().unwrap_or(0)
}

#[derive(PartialEq, Eq)]
enum Funcion {
    Encendida,
    Encendiendose,
    Apagada,
}

fn funcion(suceso: &[u8]) -> Funcion {
    match suceso.get(7..9) {
        Some([0x04, 0x04]) => Funcion::Encendida,
        Some([0x04, 0x20]) => Funcion::Encendiendose,
        Some(_) => Funcion::Apagada,
        // Sin estado aparte, lo dice la bandera.
        None if bandera(suceso) == 0 => Funcion::Encendida,
        None => Funcion::Apagada,
    }
}

pub fn encender<C: Canal>(c: &mut C) -> Result<(), Fallo> {
    pedir(c, FUNCION, 0, &[1]).map(|_| ()).map_err(|f| f.en("encender el Bluetooth"))
}

fn u32_en(d: &[u8], en: usize) -> Option<u32> {
    let b = d.get(en..en.checked_add(4)?)?;
    Some(u32::from_le_bytes([*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?]))
}

fn trozos<C: Canal>(c: &mut C, datos: &[u8]) -> Result<(), Fallo> {
    let cuantos = datos.chunks(TROZO).count();
    for (i, trozo) in datos.chunks(TROZO).enumerate() {
        let lugar = if i == 0 {
            PRIMERO
        } else if i + 1 == cuantos {
            ULTIMO
        } else {
            SIGUIENTE
        };
        let r = pedir(c, PARCHE, lugar, trozo).map_err(|f| f.en(&format!("el trozo {i} de {cuantos}")))?;
        if bandera(&r) == 1 {
            return Err(Fallo::protocolo(format!("el chip dice que otro está bajando el firmware (trozo {i})")));
        }
    }
    Ok(())
}

/// El nombre del archivo de un chip de la serie 79.
pub fn nombre_79(chip: u32, version: u32, sabor: bool) -> String {
    let v = (version & 0xff) + 1;
    match chip {
        0x6639 => format!("mediatek/mt7927/BT_RAM_CODE_MT6639_2_{v:x}_hdr.bin"),
        0x7925 => format!("mediatek/mt7925/BT_RAM_CODE_MT7925_1_{v:x}_hdr.bin"),
        0x7961 if sabor => format!("mediatek/BT_RAM_CODE_MT7961_1a_{v:x}_hdr.bin"),
        _ => format!("mediatek/BT_RAM_CODE_MT{chip:04x}_1_{v:x}_hdr.bin"),
    }
}

/// Firmware por secciones de la serie 79: cabecera de 32 bytes, descriptor de
/// 64 y un mapa de 64 por sección.
pub fn bajar_79<C: Canal>(c: &mut C, firmware: &Firmware, nombre: &str, chip: u32) -> Result<(), Fallo> {
    let datos = firmware.leer(nombre)?;
    let roto = |que: &str| Fallo::protocolo(format!("{nombre} está mal formado: {que}"));
    let cuantas = u32_en(&datos, 32 + 12).filter(|&n| n > 0).ok_or_else(|| roto("sin secciones"))?;
    for i in 0..cuantas {
        let mapa = usize::try_from(i)
            .ok()
            .and_then(|i| i.checked_mul(64))
            .and_then(|d| d.checked_add(96))
            .and_then(|d| datos.get(d..d.checked_add(64)?))
            .ok_or_else(|| roto("el mapa de secciones está cortado"))?;
        let (Some(donde), Some(largo), Some(tipo)) = (u32_en(mapa, 4), u32_en(mapa, 16), u32_en(mapa, 32)) else {
            return Err(roto("una sección sin medidas"));
        };
        // El MT6639 solo admite las de ese modo de bajada.
        if largo == 0 || (chip == 0x6639 && tipo & 0xff != 0x01) {
            continue;
        }
        let cuerpo = usize::try_from(donde)
            .ok()
            .zip(usize::try_from(largo).ok())
            .and_then(|(d, l)| datos.get(d..d.checked_add(l)?))
            .ok_or_else(|| roto("una sección se sale del archivo"))?;
        // La cabecera de la sección: modo clásico y 52 bytes de su mapa.
        let mut cabecera = Vec::with_capacity(53);
        cabecera.push(0);
        cabecera.extend_from_slice(mapa.get(12..).unwrap_or_default());
        let mut intentos = 20;
        loop {
            let r = pedir(c, PARCHE, 0, &cabecera).map_err(|f| f.en(&format!("anunciar la sección {i}")))?;
            match bandera(&r) {
                // Ya la tiene.
                2 => break,
                1 if intentos > 0 => {
                    intentos -= 1;
                    pausa_ms(100);
                }
                1 => return Err(Fallo::plazo("la sección que otro está bajando")),
                _ => {
                    trozos(c, cuerpo).map_err(|f| f.en(&format!("{nombre}, sección {i}")))?;
                    break;
                }
            }
        }
    }
    // Un momento para que arranque lo bajado.
    pausa_ms(110);
    Ok(())
}

/// Los 7663 y 7668: un parche entero tras una cabecera de 30 bytes, si no lo
/// tiene ya; después se enciende la función y se ajusta el sueño.
pub fn preparar_76<C: Canal>(c: &mut C, diario: &mut Diario, firmware: &Firmware, chip: u32) -> Result<(), Fallo> {
    let r = pedir(c, SEMAFORO, 1, &[]).map_err(|f| f.en("preguntar por el firmware"))?;
    if bandera(&r) == 2 {
        let nombre = format!("mediatek/mt{chip:04x}pr2h.bin");
        let datos = firmware.leer(&nombre)?;
        let cuerpo =
            datos.get(30..).filter(|d| !d.is_empty()).ok_or_else(|| Fallo::protocolo("firmware demasiado corto"))?;
        // Enciende la memoria de datos que usa el firmware.
        pedir(c, FUNCION, 3, &[1]).map_err(|f| f.en("encender la memoria de datos"))?;
        trozos(c, cuerpo).map_err(|f| f.en(&nombre))?;
        diario.anotar(nombre);
    } else {
        diario.anotar("el firmware ya estaba puesto");
    }
    let mut vueltas = 0;
    let estado = loop {
        let r = pedir(c, FUNCION, 4, &[0]).map_err(|f| f.en("preguntar por la función"))?;
        let estado = funcion(&r);
        if estado != Funcion::Encendiendose {
            break estado;
        }
        vueltas += 1;
        if vueltas > 2500 {
            return Err(Fallo::plazo("que termine de encenderse"));
        }
        pausa_ms(2);
    };
    if estado != Funcion::Encendida {
        encender(c)?;
    }
    // Sueño del chip: modo 5 y esperas de 0x640.
    orden(c, BAJO_CONSUMO, &[0x05, 0x40, 0x06, 0x40, 0x06, 0x00, 0x00], 2000)
        .map_err(|f| f.en("ajustar el bajo consumo"))?;
    Ok(())
}

/// Despierta el procesador de los que van por serie.
pub fn despertar_mcu<C: Canal>(c: &mut C) -> Result<(), Fallo> {
    pedir(c, DESPERTAR, 3, &[]).map(|_| ()).map_err(|f| f.en("despertar el chip"))
}

/// Anota la dirección, que estos chips llevan grabada.
pub fn anotar_direccion<E: Enlace>(e: &mut E, diario: &mut Diario) {
    match leer_direccion(e) {
        Ok([0, 0, 0, 0, 0, 0]) => diario.avisar("el chip no tiene dirección propia grabada"),
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
}

/// Los volcados y los registros del firmware llegan como ACL con manejadores
/// reservados, y no son de ninguna conexión.
pub fn vigia() -> Vigia {
    let mut bytes = 0usize;
    Box::new(move |p| {
        match (p.tipo, p.datos.as_slice()) {
            (TipoHci::Acl, [0x6f, 0xfc, _, _, resto @ ..]) => {
                bytes = bytes.saturating_add(resto.len());
                if resto.windows(12).any(|v| v == b"coredump end") {
                    let texto = format!("el chip MediaTek se colgó y mandó un volcado de {bytes} bytes");
                    bytes = 0;
                    return Vigilia::Averia(texto);
                }
                Vigilia::Consumir
            }
            (TipoHci::Acl, [0xff | 0xfe, 0x05, ..] | [0xfd, 0x2e, ..]) => Vigilia::Consumir,
            _ => Vigilia::Pasa,
        }
    })
}

/// La respuesta de los transportes donde llega como un suceso más.
pub fn por_suceso<E: Enlace>(e: &mut E, parametros: &[u8]) -> Result<Vec<u8>, Fallo> {
    mandar(e, ORDEN, parametros)?;
    esperar_paquete(e, "la respuesta WMT", 5000, |p| {
        let es = p.tipo == TipoHci::Evento && p.datos.first() == Some(&SUCESO);
        es.then(|| p.datos.clone())
    })
}

/// Lee un registro del chip con una orden WMT.
pub fn leer_registro<C: Canal>(c: &mut C, direccion: u32) -> Result<u32, Fallo> {
    // Clase 1, un reservado, un registro y su dirección.
    let mut datos = [1u8, 0, 1, 0, 0, 0, 0];
    datos[3..].copy_from_slice(&direccion.to_le_bytes());
    let r = pedir(c, REGISTRO, 2, &datos).map_err(|f| f.en(&format!("leer el registro {direccion:#010x}")))?;
    // Tras la cabecera: dos reservados, cuántos, la dirección y el valor.
    u32_en(&r, 14).ok_or_else(|| Fallo::protocolo(format!("el registro {direccion:#010x} llegó como {r:02x?}")))
}
