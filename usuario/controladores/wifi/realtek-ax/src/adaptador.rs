//! Toma el aparato: lo identifica, lee su memoria de fábrica y ofrece la
//! interfaz (estación, punto de acceso o monitor).

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::usb::Velocidad;
use controlador::familias::wifi::ControladorWifi;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Firmware};
use realtek_wifi::{Camino, Regs, Via};

use crate::archivo::{Archivo, Imagen};
use crate::chip::{Chip, DATO_8922DS, DATO_8922VS, Parametros};
use crate::transporte::{self, Bus};
use crate::efuse::Fabrica;
use crate::radio::Radio;
use crate::{be, efuse, encendido};

/// El archivo de firmware más nuevo que esté instalado.
fn pedir_firmware(archivos: &Firmware, nombres: &[&str]) -> Result<Archivo, Fallo> {
    let mut ultimo = Fallo::nuevo(Causa::Ausente, "el chip no tiene firmware");
    for nombre in nombres {
        match archivos.leer(nombre) {
            Ok(datos) => return Archivo::nuevo(datos),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}

/// El corte del chip (la revisión del silicio).
fn leer_corte(r: &mut Regs<Bus>, chip: Chip) -> Result<u8, Fallo> {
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
    Ok(corte)
}

fn imagen_de(archivo: &Archivo, chip: Chip, corte: u8) -> Result<Imagen, Fallo> {
    archivo.elegir(corte, matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b))
}

/// Un adaptador USB 3 puede presentarse como USB 2: se le pide cambiar y vuelve a
/// aparecer. Se anota en el chip que ya se intentó, para no repetirlo en un
/// puerto que solo es USB 2. `true` si se pidió.
fn pasar_a_usb3(r: &mut Regs<Bus>, chip: Chip) -> bool {
    // No se conoce ningún aparato USB 3 con el 8851B.
    if r.via() != Via::Usb || chip == Chip::R8851b || r.bus.velocidad().is_none_or(|v| v >= Velocidad::Super) {
        return false;
    }
    const INTENTADO: u32 = 0xf << 8;
    let v = r.l32(0x00c4);
    if v == u32::MAX || v & 0xff00 == INTENTADO {
        return false;
    }
    let v = v & !0xff00 | INTENTADO;
    let nuevo = if chip.es_be() {
        (v | 1 << 31 | 1 << 28 | 1 << 17 | 1 << 16) & !(0x1f << 21 | 1 << 29 | 1 << 30)
    } else {
        (v & !(0xf << 20 | 0x3 << 18)) | 0x2 << 18 | 1 << 17 | 1 << 16
    };
    // El aparato puede irse antes de contestar: no se comprueba.
    r.e32(0x00c4, nuevo);
    let _ = r.comprobar("pedir el paso a USB 3");
    true
}

/// Lee la memoria de fábrica con el MAC encendido y lo deja apagado. Contesta
/// además el corte del silicio, que en los 802.11be manda el de la memoria.
fn leer_fabrica(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<(Fabrica, u8), Fallo> {
    let chip = par.chip;
    let resultado = encendido::encender(r, chip, corte, None).con("encender el MAC").and_then(|()| {
        r.bus.energia(true);
        if chip.es_be() {
            be::efuse::leer(r, par, corte).map(|(f, escrito)| (f, escrito.unwrap_or(corte)))
        } else {
            efuse::leer(r, par, corte).map(|f| (f, corte))
        }
    });
    r.bus.energia(false);
    let apagado = encendido::apagar(r, chip, corte);
    let fabrica = resultado?;
    apagado?;
    Ok(fabrica)
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware: archivos, mut diario, .. } = contexto;
    let chip = Chip::de_dato(dato).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "regla sin chip"))?;
    let par = chip.parametros();
    let vs = dato == DATO_8922DS;
    let mut archivo = pedir_firmware(&archivos, if vs { be::d::FIRMWARE_VS } else { par.firmware })?;
    let bus = match aparato {
        AparatoModulo::Pci(a) => transporte::pcie(a, chip, &avisos)?,
        AparatoModulo::Usb(a) => transporte::usb(a, avisos)?,
        AparatoModulo::Sdio(a) => transporte::sdio(a, avisos)?,
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("{} no llega por el bus {}", par.nombre, otro.bus()))),
    };
    if chip == Chip::R8922d && bus.via() == Via::Usb {
        return Err(Fallo::no_soportado("el 8922D por USB"));
    }
    let via = bus.via().texto();
    let mut regs = Regs::nuevo(Box::new(bus));
    if pasar_a_usb3(&mut regs, chip) {
        return Err(Fallo::nuevo(
            Causa::Ausente,
            "el adaptador USB 3 se presentó como USB 2: se le pidió volver a conectarse como USB 3",
        ));
    }
    let corte = leer_corte(&mut regs, chip)?;
    let (fabrica, corte) = leer_fabrica(&mut regs, par, corte)?;
    // En el 8922D la variante analógica decide la imagen y las tablas.
    let silicio = if chip == Chip::R8922d { Some(be::d::silicio(&mut regs, vs)?) } else { None };
    let imagen = match silicio {
        Some(s) => {
            archivo.elegir_variante(s.aid);
            be::d::imagen(&archivo, s, corte)?
        }
        None => imagen_de(&archivo, chip, corte)?,
    };
    // La variante VS pide al menos el firmware 0.35.54.
    if dato == DATO_8922VS && imagen.numero < 0x0023_3600 {
        return Err(Fallo::nuevo(
            Causa::FaltaFirmware,
            format!("el 8922AE-VS pide el firmware 0.35.54 o posterior y el archivo trae {}", imagen.version),
        ));
    }
    let m = fabrica.mac;
    diario.anotar(format!(
        "{} corte {} por {}, placa {:#04x}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, firmware {}",
        par.nombre, corte, via, fabrica.rfe, m[0], m[1], m[2], m[3], m[4], m[5], imagen.version,
    ));
    let mut radio = Radio::nueva(regs, par, archivo, imagen, fabrica, corte, diario.lineas().to_vec());
    if let Some(s) = silicio {
        radio.anotar(format!(
            "variante {:#04x}, parte analógica {:#06x} corte {}{}",
            s.cid, s.aid, s.acv, if s.vs { ", de una sola palabra" } else { "" },
        ));
        radio.silicio = Some(s);
    }
    radio.preguntar_alcance();
    if dato == DATO_8922VS {
        radio.sin_4096();
    }
    Ok(Box::new(radio))
}
