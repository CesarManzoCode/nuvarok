//! Por USB: ROME, WCN685x y WCN785x reciben parche y ajustes por control y
//! bulk; los AR3012 y AR3011 se programan como un aparato de actualización y
//! se vuelven a presentar.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{Adaptador, Preparado, leer_direccion, reiniciar_y_leer_version, texto_direccion};
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::espera::pausa_ms;
use controlador::familias::bluetooth::ControladorBluetooth;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware};

/// Los pedidos de fabricante.
const BAJAR: u8 = 0x01;
const ESTADO: u8 = 0x05;
const MODO_NORMAL: u8 = 0x07;
const VERSION: u8 = 0x09;
const CAMBIAR_PRODUCTO: u8 = 0x0a;
/// El punto bulk por donde entra el cuerpo del firmware.
const PUNTO_BAJADA: u8 = 0x02;
const TROZO: usize = 4096;
const PLAZO_MS: u32 = 3000;

/// Bits del estado.
const CON_PARCHE: u8 = 0x80;
const CON_AJUSTES: u8 = 0x40;

fn pedido(pedido: u8) -> Pedido {
    Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido, valor: 0, indice: 0 }
}

fn preguntar<const N: usize>(aparato: &dyn AparatoUsb, que: u8) -> Result<[u8; N], Fallo> {
    let mut b = [0u8; N];
    let n = aparato.control_entrada(pedido(que), &mut b, PLAZO_MS)?;
    if n < N {
        return Err(Fallo::protocolo(format!("el pedido {que:#04x} devolvió {n} bytes de {N}")));
    }
    Ok(b)
}

fn le32(d: &[u8], en: usize) -> Option<u32> {
    let b = d.get(en..en.checked_add(4)?)?;
    Some(u32::from_le_bytes([*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?]))
}

fn le16(d: &[u8], en: usize) -> Option<u16> {
    let b = d.get(en..en.checked_add(2)?)?;
    Some(u16::from_le_bytes([*b.first()?, *b.get(1)?]))
}

/// La cabecera por control y el resto por bulk.
fn bajar(aparato: &dyn AparatoUsb, datos: &[u8], cabecera: usize) -> Result<(), Fallo> {
    let (cabeza, cuerpo) = datos.split_at(cabecera.min(datos.len()));
    aparato.control_salida(pedido(BAJAR), cabeza, PLAZO_MS).map_err(|f| f.en("mandar la cabecera"))?;
    // El punto tarda en pasar de datos a actualización.
    pausa_ms(20);
    for (i, trozo) in cuerpo.chunks(TROZO).enumerate() {
        aparato
            .escribir(PUNTO_BAJADA, trozo, PLAZO_MS)
            .map_err(|f| f.en(&format!("mandar el trozo {i} del firmware")))?;
    }
    Ok(())
}

/// Lo que dice de sí un ROME o posterior.
struct Rome {
    rom: u32,
    parche: u32,
    ram: u32,
    chip: u8,
    plataforma: u8,
    marca: u16,
}

fn version_rome(aparato: &dyn AparatoUsb) -> Result<Rome, Fallo> {
    let v: [u8; 20] = preguntar(aparato, VERSION).map_err(|f| f.en("leer la versión"))?;
    Ok(Rome {
        rom: le32(&v, 0).unwrap_or(0),
        parche: le32(&v, 4).unwrap_or(0),
        ram: le32(&v, 8).unwrap_or(0),
        chip: v[12],
        plataforma: v[13],
        marca: le16(&v, 14).unwrap_or(0),
    })
}

/// Largo de las cabeceras del parche y de los ajustes, y dónde dice el parche
/// su versión, según la ROM.
fn medidas(rom: u32) -> Option<(usize, usize, usize)> {
    match rom {
        0x100 | 0x101 => Some((20, 4, 8)),
        0x200 | 0x201 | 0x300 | 0x302 => Some((28, 4, 16)),
        0x0013_0100 | 0x0013_0200 | 0x0013_0201 | 0x0019_0200 => Some((40, 4, 16)),
        _ => None,
    }
}

fn parche(aparato: &dyn AparatoUsb, firmware: &Firmware, v: &Rome, largo: usize, donde: usize) -> Result<String, Fallo> {
    let nombre = format!("qca/rampatch_usb_{:08x}.bin", v.rom);
    let datos = firmware.leer(&nombre)?;
    let (Some(alta), Some(baja), Some(numero)) =
        (le16(&datos, donde), le16(&datos, donde + 2), le16(&datos, donde + 4))
    else {
        return Err(Fallo::protocolo(format!("{nombre} es demasiado corto")));
    };
    let para = if v.rom > 0xffff { (u32::from(alta) << 16) | u32::from(baja) } else { u32::from(baja) };
    if para != v.rom || u32::from(numero) <= v.parche {
        return Err(Fallo::protocolo(format!(
            "{nombre} es para la ROM {para:#x} parche {numero}; el chip es ROM {:#x} parche {}",
            v.rom, v.parche
        )));
    }
    bajar(aparato, &datos, largo).map_err(|f| f.en(&nombre))?;
    Ok(nombre)
}

fn nombre_ajustes(v: &Rome) -> String {
    let rom = v.rom;
    // Con varias tarjetas posibles, el archivo lleva la placa.
    if v.marca >> 8 != 0x80 {
        return format!("qca/nvm_usb_{rom:08x}.bin");
    }
    let fundicion = if matches!(v.ram, 0x400c_1200 | 0x400c_1211) { "_gf" } else { "" };
    let placa = (u16::from(v.chip) << 8).wrapping_add(u16::from(v.plataforma));
    if placa == 0 {
        format!("qca/nvm_usb_{rom:08x}{fundicion}.bin")
    } else {
        format!("qca/nvm_usb_{rom:08x}{fundicion}_{placa:04x}.bin")
    }
}

fn preparar_rome(e: &mut Vigilado<Usb>, diario: &mut Diario, firmware: &Firmware) -> Result<Preparado, Fallo> {
    let aparato: &dyn AparatoUsb = e.enlace().aparato();
    let mut v = version_rome(aparato)?;
    diario.anotar(format!("ROM {:#x}, parche {}", v.rom, v.parche));
    match medidas(v.rom) {
        Some((cabecera_parche, cabecera_ajustes, donde)) => {
            let [estado]: [u8; 1] = preguntar(aparato, ESTADO).map_err(|f| f.en("leer el estado"))?;
            if estado & CON_PARCHE == 0 {
                let nombre = parche(aparato, firmware, &v, cabecera_parche, donde)?;
                diario.anotar(nombre);
            }
            v = version_rome(aparato)?;
            if estado & CON_AJUSTES == 0 {
                let nombre = nombre_ajustes(&v);
                let datos = firmware.leer(&nombre)?;
                bajar(aparato, &datos, cabecera_ajustes).map_err(|f| f.en(&nombre))?;
                diario.anotar(nombre);
                // Desde WCN6855 2.1 el chip se reinicia para aplicarlos.
                if v.rom >= 0x0013_0201 {
                    pausa_ms(100);
                }
            }
        }
        // Las ROM nuevas que no están en la tabla traen todo puesto.
        None if v.rom > 0xffff => diario.anotar("esta ROM no necesita firmware"),
        None => return Err(Fallo::no_soportado(&format!("un chip de Qualcomm con la ROM {:#x}", v.rom))),
    }
    terminar(e, diario, format!("Qualcomm ROM {:#x} parche {}", v.rom, v.parche))
}

fn terminar(e: &mut Vigilado<Usb>, diario: &mut Diario, chip: String) -> Result<Preparado, Fallo> {
    let v = reiniciar_y_leer_version(e)?;
    match leer_direccion(e) {
        Ok([0, 0, 0, 0, 0, 0]) => diario.avisar("el chip no tiene dirección propia grabada"),
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
    Ok(Preparado { chip: format!("{chip} (Bluetooth {})", v.bluetooth()), ajustes: Vec::new() })
}

fn controlador(
    enlace: Usb,
    diario: Diario,
    firmware: Firmware,
    con_firmware: bool,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let enlace = Vigilado::nuevo(enlace, crate::volcado::vigia());
    let adaptador = Adaptador::nuevo(
        enlace,
        diario,
        Box::new(move |e: &mut Vigilado<Usb>, d: &mut Diario| {
            if con_firmware {
                preparar_rome(e, d, &firmware)
            } else {
                terminar(e, d, String::from("Atheros AR3012"))
            }
        }),
    )?;
    Ok(Box::new(adaptador))
}

pub fn rome(
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    controlador(Usb::abrir(aparato, avisos)?, diario, firmware, true)
}

/// El final de una programación: el aparato se va y vuelve como otro.
fn se_va(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Ausente, format!("{que}: firmware puesto; el aparato se vuelve a presentar"))
}

fn archivo_ar3k(aparato: &dyn AparatoUsb, datos: &[u8], nombre: &str) -> Result<(), Fallo> {
    bajar(aparato, datos, 20).map_err(|f| f.en(nombre))
}

/// Lo que dice un AR3012 antes de programarlo: ROM, versión y reloj.
fn version_ar3012(aparato: &dyn AparatoUsb) -> Result<(u32, u32, u8), Fallo> {
    let v: [u8; 20] = preguntar(aparato, VERSION).map_err(|f| f.en("leer la versión"))?;
    Ok((le32(&v, 0).unwrap_or(0), le32(&v, 4).unwrap_or(0), v[12]))
}

pub fn ar3012(
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    // Con la versión de aparato mayor que 1 ya está programado.
    if aparato.version() > 0x0001 {
        return controlador(Usb::abrir(aparato, avisos)?, diario, firmware, false);
    }
    let a = aparato.as_ref();
    let [estado]: [u8; 1] = preguntar(a, ESTADO).map_err(|f| f.en("leer el estado"))?;
    let (rom, version, reloj) = version_ar3012(a)?;
    if estado & CON_PARCHE == 0 {
        let nombre = format!("ar3k/AthrBT_0x{rom:08x}.dfu");
        let datos = firmware.leer(&nombre)?;
        // Los ocho últimos bytes dicen para qué ROM es y qué versión trae.
        let cola = datos.len().saturating_sub(8);
        if le32(&datos, cola) != Some(rom) || le32(&datos, cola + 4).is_none_or(|v| v <= version) {
            return Err(Fallo::protocolo(format!("{nombre} no sirve para la ROM {rom:#x} versión {version}")));
        }
        archivo_ar3k(a, &datos, &nombre)?;
    }
    let megahercios = match reloj {
        0 => 26,
        1 => 40,
        2 => 19,
        _ => 0,
    };
    let nombre = format!("ar3k/ramps_0x{rom:08x}_{megahercios}.dfu");
    let datos = firmware.leer(&nombre)?;
    archivo_ar3k(a, &datos, &nombre)?;
    let [estado]: [u8; 1] = preguntar(a, ESTADO)?;
    if estado & 0x3f != 0x0e {
        a.control_salida(pedido(MODO_NORMAL), &[], PLAZO_MS).map_err(|f| f.en("pasar a modo normal"))?;
    }
    // El aparato se va al recibirlo: la respuesta puede no llegar.
    let _ = a.control_salida(pedido(CAMBIAR_PRODUCTO), &[], PLAZO_MS);
    Err(se_va("AR3012"))
}

pub fn ar3011(aparato: Box<dyn AparatoUsb>, firmware: Firmware) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let datos = firmware.leer("ath3k-1.fw")?;
    archivo_ar3k(aparato.as_ref(), &datos, "ath3k-1.fw")?;
    Err(se_va("AR3011"))
}
