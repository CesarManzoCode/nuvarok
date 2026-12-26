//! Los Bluetooth de Realtek (8723, 8761, 8821, 8822, 8851, 8852 y 8922): arrancan
//! con lo que traen en ROM y hay que subirles el parche de `rtl_bt` y su
//! configuración. Por USB, por UART de tres hilos y por SDIO.

#![no_std]
#![no_main]

extern crate alloc;

mod chips;
mod firmware;
mod reglas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::sdio::Sdio;
use bluetooth_transporte::tres_hilos::{TresHilos, Variante};
use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::vigilado::{Vigia, Vigilado, Vigilia};
use bluetooth_transporte::{Adaptador, Enlace, Preparado, leer_direccion, orden, reiniciar_y_leer_version, texto_direccion};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::serie::PuertoSerie;
use controlador::espera::pausa_ms;
use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth, TipoHci};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Contexto, Fallo, Firmware};

use crate::chips::{CHIPS, Chip, Via};

controlador::modulo! {
    nombre: "ctl-bluetooth-realtek",
    familia: Bluetooth,
    reglas: crate::reglas::LISTA,
    firmware: &["rtl_bt/*.bin"],
    iniciar: iniciar,
}

/// Las órdenes propias de Realtek.
const LEER_REGISTRO: u16 = 0xfc61;
const BAUDIOS: u16 = 0xfc17;
const BAJAR: u16 = 0xfc20;
const SOLTAR_FIRMWARE: u16 = 0xfc66;
const VERSION_ROM: u16 = 0xfc6d;
/// El suceso de fabricante con que el chip manda su volcado.
const SUCESO_VOLCADO: u8 = 0x34;
/// Datos que caben en una orden de bajada.
const TROZO: usize = 252;

fn vigia() -> Vigia {
    Box::new(|p| match (p.tipo, p.datos.as_slice()) {
        (TipoHci::Evento, [0xff, _, SUCESO_VOLCADO, ..]) => {
            Vigilia::Averia(format!("el chip Realtek mandó un volcado: {:02x?}", p.datos))
        }
        _ => Vigilia::Pasa,
    })
}

/// Las líneas que el ACPI le da a un chip por serie: despertarlo y encenderlo.
struct Lineas {
    despertar: Box<dyn LineaGpio>,
    encender: Box<dyn LineaGpio>,
}

impl Lineas {
    fn de(puerto: &dyn PuertoSerie) -> Option<Lineas> {
        let acpi = puerto.acpi()?;
        Some(Lineas { despertar: acpi.gpio(0, 0).ok()?, encender: acpi.gpio(1, 0).ok()? })
    }

    /// Apaga y enciende: el chip vuelve a 115200 sin firmware.
    fn reencender(&self) -> Result<(), Fallo> {
        self.encender.escribir(false)?;
        self.despertar.escribir(false)?;
        pausa_ms(100);
        self.encender.escribir(true)?;
        self.despertar.escribir(true)?;
        pausa_ms(500);
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, .. } = contexto;
    match aparato {
        AparatoModulo::Usb(aparato) => {
            let enlace = Vigilado::nuevo(Usb::abrir(aparato, avisos)?, vigia());
            let adaptador = Adaptador::nuevo(
                enlace,
                diario,
                Box::new(move |e: &mut Vigilado<Usb>, d: &mut Diario| preparar(e, d, &firmware, Via::Usb, None)),
            )?;
            Ok(Box::new(adaptador))
        }
        AparatoModulo::Serie(puerto) => {
            let lineas = Lineas::de(puerto.as_ref());
            let variante = puerto.acpi().and_then(|a| match a.hid().as_str() {
                "OBDA0623" => Some("-OBDA0623"),
                "OBDA8723" => Some("-OBDA8723"),
                _ => None,
            });
            let enlace = Vigilado::nuevo(TresHilos::abrir(Variante::H5, puerto, avisos, 115_200)?, vigia());
            let adaptador = Adaptador::nuevo(
                enlace,
                diario,
                Box::new(move |e: &mut Vigilado<TresHilos>, d: &mut Diario| {
                    preparar_serie(e, d, &firmware, lineas.as_ref(), variante)
                }),
            )?;
            Ok(Box::new(adaptador))
        }
        AparatoModulo::Sdio(tarjeta) => {
            let enlace = Vigilado::nuevo(Sdio::abrir(tarjeta, avisos)?, vigia());
            let adaptador = Adaptador::nuevo(
                enlace,
                diario,
                Box::new(move |e: &mut Vigilado<Sdio>, d: &mut Diario| preparar(e, d, &firmware, Via::Serie, None)),
            )?;
            Ok(Box::new(adaptador))
        }
        otro => Err(Fallo::no_soportado(&format!("un Realtek colgado de {}", otro.bus()))),
    }
}

/// Lo que hay que bajarle a un chip.
struct Carga {
    chip: &'static Chip,
    imagen: Vec<u8>,
    config: Vec<u8>,
}

fn preparar_serie(
    e: &mut Vigilado<TresHilos>,
    diario: &mut Diario,
    firmware: &Firmware,
    lineas: Option<&Lineas>,
    variante: Option<&'static str>,
) -> Result<Preparado, Fallo> {
    if let Some(l) = lineas {
        l.reencender().map_err(|f| f.en("encender el chip por GPIO"))?;
    }
    e.enlace().fijar_baudios(115_200)?;
    e.enlace().enlazar(3000).map_err(|f| f.en("sincronizar H5"))?;
    let carga = elegir(e, diario, firmware, Via::Serie, variante)?;
    if let Some(carga) = &carga
        && let Some(s) = crate::firmware::serie(&carga.config)
    {
        orden(e, BAUDIOS, &s.codigo.to_le_bytes(), 2000).map_err(|f| f.en("cambiar la velocidad del chip"))?;
        pausa_ms(20);
        let puerto = e.enlace().puerto();
        let mut modo = puerto.modo();
        modo.baudios = s.baudios;
        modo.flujo = s.flujo;
        puerto.fijar_modo(modo)?;
        diario.anotar(format!("línea a {} baudios", s.baudios));
    }
    terminar(e, diario, carga)
}

fn preparar<E: Enlace>(
    e: &mut E,
    diario: &mut Diario,
    firmware: &Firmware,
    via: Via,
    variante: Option<&'static str>,
) -> Result<Preparado, Fallo> {
    let carga = elegir(e, diario, firmware, via, variante)?;
    terminar(e, diario, carga)
}

fn registro<E: Enlace>(e: &mut E, parametros: [u8; 5]) -> Result<Vec<u8>, Fallo> {
    orden(e, LEER_REGISTRO, &parametros, 2000)
}

/// El chip sin firmware que coincide con lo que contesta, si hay alguno.
fn reconocer<E: Enlace>(e: &mut E, via: Via) -> Result<(Option<&'static Chip>, String), Fallo> {
    let v = reiniciar_y_leer_version(e)?;
    let dicho = format!("LMP subversión {:#06x}, HCI {} revisión {:#06x}", v.subversion, v.hci, v.revision);
    // El registro de tipo solo lo tienen los 8703B.
    let tipo = if v.subversion == 0x8703 {
        registro(e, [0x00, 0x94, 0xa0, 0x00, 0xb0]).ok().and_then(|r| r.first().map(|t| t & 0x0f))
    } else {
        None
    };
    let chip = CHIPS.iter().find(|c| {
        c.lmp == v.subversion
            && c.revision == v.revision
            && c.hci.is_none_or(|h| h == v.hci)
            && c.via == via
            && c.tipo.is_none_or(|t| Some(t) == tipo)
    });
    Ok((chip, dicho))
}

/// Reconoce el chip y arma lo que hay que bajarle.
fn elegir<E: Enlace>(
    e: &mut E,
    diario: &mut Diario,
    firmware: &Firmware,
    via: Via,
    variante: Option<&'static str>,
) -> Result<Option<Carga>, Fallo> {
    let (mut chip, mut dicho) = reconocer(e, via)?;
    if chip.is_none() {
        // Puede llevar un firmware de un arranque anterior: se le pide soltarlo.
        bluetooth_transporte::mandar(e, SOLTAR_FIRMWARE, &[])?;
        pausa_ms(200);
        (chip, dicho) = reconocer(e, via)?;
    }
    let Some(chip) = chip else {
        return Err(Fallo::no_soportado(&format!("un chip Realtek con {dicho}")));
    };
    diario.anotar(format!("{}: {dicho}", chip.nombre));
    let postfijo = variante.unwrap_or("");
    let config = if chip.config.is_empty() {
        Vec::new()
    } else {
        let nombre = format!("rtl_bt/{}{postfijo}.bin", chip.config);
        match firmware.leer(&nombre) {
            Ok(c) => c,
            Err(f) if chip.exige_config => return Err(f.en("la configuración que este chip exige")),
            Err(f) => {
                diario.anotar(format!("sin {nombre}: {f}"));
                Vec::new()
            }
        }
    };
    let normal = format!("rtl_bt/{}_fw.bin", chip.firmware);
    // La revisión 0x0c de los 8852 prefiere el formato nuevo.
    let nuevo = format!("rtl_bt/{}_fw_v2.bin", chip.firmware);
    let nombres: &[&str] =
        if chip.lmp == 0x8852 && chip.revision == 0x000c { &[&nuevo, &normal] } else { &[&normal] };
    let (nombre, archivo) = firmware.primero(nombres)?;
    // El 8723A no tiene versión de ROM ni formato: se baja el archivo entero.
    if chip.lmp == 0x1200 {
        if archivo.starts_with(b"Realtech") {
            return Err(Fallo::protocolo(format!("{nombre} tiene un formato que el RTL8723A no admite")));
        }
        return Ok(Some(Carga { chip, imagen: archivo, config: Vec::new() }));
    }
    let rom = orden(e, VERSION_ROM, &[], 2000)
        .map_err(|f| f.en("leer la versión de la ROM"))?
        .first()
        .copied()
        .ok_or_else(|| Fallo::protocolo("la versión de la ROM llegó vacía"))?;
    let llave = registro(e, [0x10, 0xa4, 0xad, 0x00, 0xb0]).ok().and_then(|r| r.first().copied()).unwrap_or(0);
    let mut imagen = crate::firmware::parches(&archivo, chip.lmp, rom, llave).map_err(|f| f.en(nombre))?;
    // Con llave de fábrica la configuración no se manda.
    if llave == 0 {
        imagen.extend_from_slice(&config);
    }
    diario.anotar(format!("{nombre}, ROM {rom}, llave {llave}"));
    Ok(Some(Carga { chip, imagen, config }))
}

/// Baja la imagen en trozos numerados; el último lleva el bit alto.
fn bajar<E: Enlace>(e: &mut E, imagen: &[u8]) -> Result<(), Fallo> {
    let trozos = imagen.len() / TROZO + 1;
    let mut indice = 0u8;
    for i in 0..trozos {
        let desde = i * TROZO;
        let datos = imagen.get(desde..imagen.len().min(desde + TROZO)).unwrap_or_default();
        let mut parametros = Vec::with_capacity(1 + datos.len());
        parametros.push(if i + 1 == trozos { indice | 0x80 } else { indice });
        parametros.extend_from_slice(datos);
        orden(e, BAJAR, &parametros, 5000).map_err(|f| f.en(&format!("bajar el trozo {i} de {trozos}")))?;
        // Tras 0x7f la cuenta vuelve a 1.
        indice = if indice >= 0x7f { 1 } else { indice + 1 };
    }
    Ok(())
}

fn terminar<E: Enlace>(e: &mut E, diario: &mut Diario, carga: Option<Carga>) -> Result<Preparado, Fallo> {
    let Some(carga) = carga else {
        return Err(Fallo::protocolo("no quedó nada que bajar"));
    };
    bajar(e, &carga.imagen)?;
    let v = reiniciar_y_leer_version(e).map_err(|f| f.en("después de bajar el firmware"))?;
    match leer_direccion(e) {
        Ok([0, 0, 0, 0, 0, 0]) => diario.avisar("el chip no tiene dirección propia grabada"),
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
    Ok(Preparado {
        chip: format!(
            "Realtek {} (Bluetooth {}, firmware {:#06x}{:04x})",
            carga.chip.nombre,
            v.bluetooth(),
            v.revision,
            v.subversion
        ),
        ajustes: Vec::new(),
    })
}
