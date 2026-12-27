//! Por USB la respuesta WMT se pide por control, y los registros del chip se
//! leen con pedidos de fabricante.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{Adaptador, Preparado, mandar, reiniciar_y_leer_version};
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::espera::{self, pausa_ms};
use controlador::familias::bluetooth::ControladorBluetooth;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};

use crate::wmt::{self, Canal};

const PLAZO_MS: u32 = 1000;

/// Registros que dicen qué chip es.
const ID_76: u32 = 0x8000_0008;
const ID_79: u32 = 0x7001_0200;
const VERSION: u32 = 0x8002_1004;
const SABOR: u32 = 0x7001_0020;

/// Registros del reinicio del subsistema.
const MISC: u32 = 0x7000_2510;
const REINICIO_HECHO: u32 = 0x100;
const REINICIO: u32 = 0x7000_2610;
const REINICIO_CONNV3: u32 = 0x7002_8610;
const PUNTOS: u32 = 0x7401_1890;
const PUNTOS_AMBOS: u32 = 0x0001_0001;
const IRQ_UDMA: u32 = 0x7400_0024;
const IRQ_UDMA_1: u32 = 0x7400_0308;
const GUARDIAN: u32 = 0x7400_03a0;

/// El tipo de pedido de los registros de atrás.
const DE_ATRAS: u8 = 0x5e;

impl Canal for Vigilado<Usb> {
    fn wmt(&mut self, parametros: &[u8]) -> Result<Vec<u8>, Fallo> {
        mandar(self, wmt::ORDEN, parametros)?;
        let mut b = [0u8; 64];
        let pedido = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido: 1, valor: 48, indice: 0 };
        let mut largo = 0;
        let mut fallo = None;
        // Hasta que esté, el chip contesta vacío.
        let listo = espera::hasta(5_000_000, || match self.enlace().aparato().control_entrada(pedido, &mut b, PLAZO_MS)
        {
            Ok(n) => {
                largo = n;
                n > 0
            }
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f.en("leer la respuesta WMT"));
        }
        if !listo {
            return Err(Fallo::plazo("la respuesta WMT"));
        }
        Ok(b.get(..largo).unwrap_or_default().to_vec())
    }
}

fn partido(registro: u32) -> (u16, u16) {
    ((registro >> 16) as u16, registro as u16)
}

fn leer(a: &dyn AparatoUsb, tipo_pedido: u8, que: u8, registro: u32) -> Result<u32, Fallo> {
    let (valor, indice) = partido(registro);
    let mut b = [0u8; 4];
    let n = a
        .control_entrada(Pedido { tipo: tipo_pedido, pedido: que, valor, indice }, &mut b, PLAZO_MS)
        .map_err(|f| f.en(&format!("leer el registro {registro:#010x}")))?;
    if n < 4 {
        return Err(Fallo::protocolo(format!("el registro {registro:#010x} devolvió {n} bytes")));
    }
    Ok(u32::from_le_bytes(b))
}

fn id(a: &dyn AparatoUsb, registro: u32) -> Result<u32, Fallo> {
    leer(a, tipo::FABRICANTE, 0x63, registro)
}

fn atras(a: &dyn AparatoUsb, registro: u32) -> Result<u32, Fallo> {
    leer(a, DE_ATRAS, 0x01, registro)
}

fn escribir(a: &dyn AparatoUsb, registro: u32, v: u32) -> Result<(), Fallo> {
    let (valor, indice) = partido(registro);
    a.control_salida(Pedido { tipo: DE_ATRAS, pedido: 0x02, valor, indice }, &v.to_le_bytes(), PLAZO_MS)
        .map_err(|f| f.en(&format!("escribir el registro {registro:#010x}")))
}

fn cambiar(a: &dyn AparatoUsb, registro: u32, f: impl FnOnce(u32) -> u32) -> Result<(), Fallo> {
    let v = atras(a, registro)?;
    escribir(a, registro, f(v))
}

/// Reinicia el subsistema Bluetooth de un chip de la serie 79 que quedó mal.
fn reiniciar_subsistema(a: &dyn AparatoUsb, chip: u32) -> Result<(), Fallo> {
    match chip {
        0x7922 => {
            cambiar(a, REINICIO, |v| v | 0x2020)?;
            escribir(a, PUNTOS, PUNTOS_AMBOS)?;
            cambiar(a, REINICIO, |v| v | 1)?;
            pausa_ms(100);
        }
        0x7925 | 0x6639 => {
            cambiar(a, REINICIO_CONNV3, |v| v | (1 << 5))?;
            cambiar(a, REINICIO_CONNV3, |v| (v & 0xffff_00ff) | (1 << 13))?;
            escribir(a, PUNTOS, PUNTOS_AMBOS)?;
            cambiar(a, REINICIO_CONNV3, |v| v | 1)?;
            escribir(a, IRQ_UDMA, 0xff)?;
            atras(a, IRQ_UDMA)?;
            escribir(a, IRQ_UDMA_1, 0xff)?;
            atras(a, IRQ_UDMA_1)?;
            pausa_ms(100);
        }
        _ => {
            escribir(a, PUNTOS, PUNTOS_AMBOS)?;
            atras(a, GUARDIAN)?;
            escribir(a, REINICIO, 1)?;
            escribir(a, IRQ_UDMA, 0xff)?;
            atras(a, IRQ_UDMA)?;
            escribir(a, IRQ_UDMA_1, 0xff)?;
            atras(a, IRQ_UDMA_1)?;
            pausa_ms(20);
            escribir(a, REINICIO, 0)?;
            atras(a, REINICIO)?;
        }
    }
    let listo = espera::hasta(1_000_000, || atras(a, MISC).is_ok_and(|v| v & REINICIO_HECHO != 0));
    if chip == 0x7922 {
        escribir(a, IRQ_UDMA, 0xff)?;
    }
    if !listo {
        return Err(Fallo::plazo("el reinicio del subsistema Bluetooth"));
    }
    Ok(())
}

fn preparar(
    e: &mut Vigilado<Usb>,
    diario: &mut Diario,
    firmware: &Firmware,
    otra_vez: bool,
) -> Result<Preparado, Fallo> {
    let a: &dyn AparatoUsb = e.enlace().aparato();
    let mut chip = id(a, ID_76)?;
    let (mut version, mut sabor) = (0, false);
    if chip != 0x7663 {
        chip = id(a, ID_79)?;
        version = id(a, VERSION)?;
        sabor = id(a, SABOR)? & 0x80 != 0;
    }
    diario.anotar(format!("chip MT{chip:04x}, versión {version:#x}"));
    let nombre = match chip {
        0x7663 | 0x7668 => {
            wmt::preparar_76(e, diario, firmware, chip)?;
            format!("MediaTek MT{chip:04x}")
        }
        0x7902 | 0x7920 | 0x7922 | 0x7925 | 0x7961 | 0x6639 => {
            if otra_vez {
                reiniciar_subsistema(e.enlace().aparato(), chip)?;
            }
            let nombre = wmt::nombre_79(chip, version, sabor);
            wmt::bajar_79(e, firmware, &nombre, chip)?;
            escribir(e.enlace().aparato(), PUNTOS, PUNTOS_AMBOS)?;
            wmt::encender(e)?;
            diario.anotar(nombre);
            format!("MediaTek MT{chip:04x}")
        }
        _ => return Err(Fallo::no_soportado(&format!("un chip MediaTek {chip:#x}"))),
    };
    terminar(e, diario, nombre)
}

fn terminar(e: &mut Vigilado<Usb>, diario: &mut Diario, chip: String) -> Result<Preparado, Fallo> {
    let v = reiniciar_y_leer_version(e)?;
    wmt::anotar_direccion(e, diario);
    Ok(Preparado { chip: format!("{chip} (Bluetooth {})", v.bluetooth()), ajustes: Vec::new() })
}

pub fn abrir(
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let enlace = Vigilado::nuevo(Usb::abrir(aparato, avisos)?, wmt::vigia());
    let mut otra_vez = false;
    let adaptador = Adaptador::nuevo(
        enlace,
        diario,
        Box::new(move |e: &mut Vigilado<Usb>, d: &mut Diario| {
            let r = preparar(e, d, &firmware, otra_vez);
            otra_vez = true;
            r
        }),
    )?;
    Ok(Box::new(adaptador))
}
