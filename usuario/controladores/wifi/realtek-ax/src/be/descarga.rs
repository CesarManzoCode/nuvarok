//! La preparación mínima del MAC de los 802.11be y la carga del firmware: la
//! imagen del procesador del MAC y, detrás, la del microcontrolador de banda
//! base, cada una con su cabecera por la cola de órdenes y sus secciones.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::archivo::Imagen;
use crate::chip::Parametros;
use crate::ordenes::con_descriptor;
use crate::transporte::Bus;

const PLATAFORMA: u32 = 0x0088;
const CONTROL: u32 = 0x01e0;
/// El registro del interruptor de la banda base.
const REINICIOS: u32 = 0x0084;
/// Donde están los registros del microcontrolador de banda base.
const BB_MCU: u32 = 0x3_0000;

/// Los registros que dejan listo el microcontrolador de banda base.
const AJUSTE_BB_MCU: [(u32, u32); 10] = [
    (0x6990, 0x0000_0000),
    (0x6994, 0x0000_0000),
    (0x6998, 0x0000_0000),
    (0x6820, 0xffff_fffe),
    (0x6800, 0xc000_0ffe),
    (0x6808, 0x7654_3210),
    (0x6814, 0xbfbf_b000),
    (0x6818, 0x0478_c009),
    (0x6800, 0xc000_0fff),
    (0x6820, 0xffff_ffff),
];

/// Antes de arrancar el microcontrolador de la banda base: su reinicio y su
/// reloj.
fn preparar_banda_base(r: &mut Regs<Bus>) {
    r.poner_campo32(0x842c, 0x0000_ffff, 0x7ff9);
    r.quitar32(REINICIOS, 0x2);
    r.quitar32(REINICIOS, 0x1);
    r.poner32(REINICIOS, 0x2);
    r.quitar32(REINICIOS, 0x4);
    r.quitar32(0x00d0, 1 << 17);
    espera::pausa_us(1);
    for (d, v) in AJUSTE_BB_MCU {
        r.e32(BB_MCU + d, v);
    }
}

/// La memoria de paquetes solo para cargar firmware: toda la memoria de envío
/// sin enlazar, 2928 páginas de recepción de 128 bytes a partir de los 208 KB y
/// las cuotas de las órdenes.
fn memoria_de_carga(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    const DLE: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, DLE);
    r.poner32(0x8404, DLE);
    // Páginas de 64 bytes, sin ninguna enlazada.
    let v = r.l32(0x8c08);
    r.e32(0x8c08, v & !(0x3 | 0x7f00 | 0x1fff_0000));
    let v = r.l32(0x9008);
    r.e32(0x9008, (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | 0x1 | 26 << 8 | 2928 << 16);

    // Cuotas: el procesador (6 páginas de envío) y, en recepción, los avisos
    // del firmware (32), las órdenes (256) y la entrada/salida del procesador.
    r.e32(0x8c40, 0);
    r.e32(0x8c44, 6 | 6 << 16);
    for i in 2..=4 {
        r.e32(0x8c40 + 4 * i, 0);
    }
    for i in 0..13u32 {
        let v: u32 = match i {
            2 => 32,
            3 => 256,
            10 => 1,
            _ => 0,
        };
        r.e32(0x9040 + 4 * i, v | v << 16);
    }
    r.poner32(0x8400, DLE);
    r.esperar32("preparar la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    r.esperar32("preparar la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)?;

    // Control de flujo solo para las órdenes. Su reparto pide 256 páginas por
    // delante, que no caben en los seis bits del campo: queda a cero.
    r.quitar32(0xb700, 0x9);
    r.e32(0xb704, 0);
    r.poner32(0xb700, 0x8);
    r.comprobar("preparar el control de flujo de las órdenes")
}

/// Deja el MAC recién encendido listo para recibir el firmware por la cola de
/// órdenes.
pub fn preparar_mac(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<(), Fallo> {
    r.poner32(0x7880, 0x3);
    preparar_banda_base(r);
    // Las funciones del motor: sin procesador de datos (o por USB, que además
    // lo pone en marcha), todos los canales abiertos y las tablas del MAC por
    // dirección.
    if r.via() == Via::Usb {
        r.poner_campo32(0xb000, 0x700, 4);
        r.quitar32(0xb000, 1 << 7);
        r.poner32(0xb000, 1 << 4 | 1 << 5);
    } else {
        r.poner_campo32(0xb000, 0x700, 0);
    }
    r.quitar32(0xb010, 0x7fff);
    r.poner32(0x8420, 1 << 12);
    r.comprobar("encender el motor de envío")?;
    memoria_de_carga(r)?;
    Bus::preparar(r, par.chip, corte)
}

/// Para el procesador del chip.
fn parar_procesador(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    r.quitar32(PLATAFORMA, 1 << 1);
    r.poner32(PLATAFORMA, 1 << 11);
    r.poner32(PLATAFORMA, 1 << 1);
    let v = r.l32(CONTROL);
    r.e32(CONTROL, v & 0xc000_0000);
    r.poner32(0x0888, 1);
    r.e32(0x01f0, 0);
    r.e32(0x016c, 0);
    r.e32(0x01f8, 0);
    r.comprobar("parar el procesador del chip")
}

/// Arranca el procesador a la espera de las imágenes del MAC y de la banda
/// base.
fn esperar_imagen(r: &mut Regs<Bus>, corte: u8) -> Result<(), Fallo> {
    r.poner32(CONTROL, 1 << 9 | 1 << 11);
    for d in [0x01f4, 0x01f8, 0x78f0, 0x0168, 0x016c, 0x0160, 0x0164] {
        r.e32(d, 0);
    }
    r.l32(0x01a4);
    r.e32(0x01a4, 1 << 21);
    r.poner32(0x0008, 1 << 14);
    r.quitar32(0x0170, 1 << 10 | 1 << 9);
    r.quitar32(CONTROL, 1 << 17 | 1 << 8);
    r.e32(0x0184, 0);
    r.quitar32(0x0040, 1 << 19);
    r.poner_campo32(CONTROL, 0xf0, u32::from(corte) + 1);
    let razon = r.l16(0x01e6);
    r.e16(0x01e6, razon & !0x7);
    r.quitar32(PLATAFORMA, 1 << 1);
    r.quitar32(PLATAFORMA, 1 << 11);
    r.poner32(PLATAFORMA, 1 << 1);
    r.comprobar("pedir al chip que espere el firmware")
}

fn motivo(estado: u32) -> &'static str {
    match estado {
        4 => "la suma de comprobación no cuadra",
        5 | 6 => "el chip rechazó la firma",
        7 => "la imagen no es para este corte del chip",
        _ => "el procesador no terminó de arrancar",
    }
}

/// Espera a que el registro de control cumpla `listo`; si no, dice en qué
/// estado quedó.
pub(crate) fn esperar_estado(r: &mut Regs<Bus>, que: &str, listo: impl Fn(u32) -> bool) -> Result<(), Fallo> {
    let mut v = 0;
    let bien = espera::hasta(400_000, || {
        v = r.l32(CONTROL);
        let estado = (v >> 26) & 0xf;
        listo(v) || matches!(estado, 4..=7)
    });
    r.comprobar(que)?;
    if bien && listo(v) {
        return Ok(());
    }
    let estado = (v >> 26) & 0xf;
    Err(Fallo::nuevo(
        Causa::PlazoVencido,
        format!("no se pudo {}: {} (estado {}, control {:#x}, arranque {:#x})", que, motivo(estado), estado, v, r.l32(0x01e4)),
    ))
}

pub(crate) fn mandar_imagen(r: &mut Regs<Bus>, par: &Parametros, imagen: &Imagen) -> Result<(), Fallo> {
    r.esperar32("esperar la cola de órdenes del firmware", 1_000_000, CONTROL, 0x2, 0x2)?;

    // Cabecera de orden: categoría MAC, clase de carga, función «cabecera».
    let mut orden = Vec::with_capacity(8 + imagen.cabecera.len());
    orden.extend_from_slice(&(1u32 | 3 << 2).to_le_bytes());
    orden.extend_from_slice(&((imagen.cabecera.len() + 8) as u32 & 0x3fff).to_le_bytes());
    orden.extend_from_slice(&imagen.cabecera);
    let paquete = con_descriptor(r, par, &orden, false);
    r.bus.mandar(paquete)?;

    r.esperar32("esperar a que el chip admita la imagen", 1_000_000, CONTROL, 0x1, 0x1)?;
    r.e32(0x0160, 0);
    r.e32(0x0164, 0);

    for (i, s) in imagen.secciones.iter().enumerate() {
        let datos = imagen.seccion(s).ok_or_else(|| Fallo::protocolo("una sección del firmware se sale del archivo"))?;
        for parte in datos.chunks(imagen.parte.max(1)) {
            let paquete = con_descriptor(r, par, parte, true);
            r.bus.mandar(paquete).map_err(|f| f.en(&format!("mandar la sección {} del firmware", i)))?;
        }
    }
    r.comprobar("mandar el firmware")
}

fn intento(r: &mut Regs<Bus>, par: &Parametros, corte: u8, mac: &Imagen, banda_base: &Imagen) -> Result<(), Fallo> {
    parar_procesador(r)?;
    esperar_imagen(r, corte)?;
    // La dirección de la memoria que el arranque seguro del 8922A reserva.
    r.e32(0x0184, 0x2024_8000);
    mandar_imagen(r, par, mac)?;
    esperar_estado(r, "cargar la imagen del MAC", |v| v & (1 << 9) == 0)?;
    mandar_imagen(r, par, banda_base)?;
    esperar_estado(r, "cargar la imagen de la banda base", |v| v & (1 << 11) == 0)?;
    espera::pausa_ms(5);
    esperar_estado(r, "arrancar el firmware", |v| (v >> 26) & 0xf == 3)
}

/// Cambia el firmware de un chip que ya está en marcha, sin tocar la memoria de
/// paquetes ni el enlace.
pub fn cambiar(r: &mut Regs<Bus>, par: &Parametros, corte: u8, mac: &Imagen, banda_base: &Imagen) -> Result<(), Fallo> {
    let mut ultimo = Fallo::protocolo("sin intentos");
    for _ in 0..5 {
        match intento(r, par, corte, mac, banda_base) {
            Ok(()) => return Ok(()),
            Err(f) if f.causa == Causa::Ausente => return Err(f),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}

/// Carga las dos imágenes en el chip preparado. Como el fabricante, se intenta
/// hasta cinco veces.
pub fn cargar(r: &mut Regs<Bus>, par: &Parametros, corte: u8, mac: &Imagen, banda_base: &Imagen) -> Result<(), Fallo> {
    preparar_mac(r, par, corte)?;
    let mut ultimo = Fallo::protocolo("sin intentos");
    for _ in 0..5 {
        match intento(r, par, corte, mac, banda_base) {
            Ok(()) => return Ok(()),
            Err(f) if f.causa == Causa::Ausente => return Err(f),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}
